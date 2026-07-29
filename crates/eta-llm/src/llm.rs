use futures_core::future::BoxFuture;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::mpsc;

use eta_core::{FallbackEvent, Message, StreamDelta, TokenUsage, ToolCall, ToolSchema};

// ---------------------------------------------------------------------------
// 请求 / 响应类型
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionRequest {
    pub model: String,
    pub messages: Vec<Message>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<ToolSchema>>,
    #[serde(skip_serializing)]
    pub stream: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CompletionResponse {
    pub content: Option<String>,
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default)]
    pub usage: TokenUsage,
    pub model: String,
    /// 若本次完成由 fallback 切换产生，携带切换事件（供 Agent 感知）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_event: Option<FallbackEvent>,
}

// ---------------------------------------------------------------------------
// LLM 客户端 trait
// ---------------------------------------------------------------------------

pub trait LlmClient: Send + Sync {
    fn complete(
        &self,
        req: &CompletionRequest,
    ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>>;
    fn stream(
        &self,
        req: &CompletionRequest,
        tx: mpsc::Sender<StreamDelta>,
    ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>>;

    /// 每轮用户消息开始时调用：恢复主模型、重置熔断器。
    /// 默认无操作（仅 FallbackLlmClient 有实际行为）。
    fn start_new_turn(&self) {}

    /// 当前轮次是否已激活 fallback（即已切换到备用 provider）。
    fn fallback_active(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// OpenAI 兼容客户端（DeepSeek 也兼容此协议）
// ---------------------------------------------------------------------------

pub struct OpenAiClient {
    base_url: String,
    api_key: String,
    model: String,
    http_client: reqwest::Client,
}

impl OpenAiClient {
    pub fn new(base_url: String, api_key: String, model: String) -> Self {
        Self {
            base_url,
            api_key,
            model,
            http_client: reqwest::Client::builder()
                .timeout(Duration::from_secs(120))
                .build()
                .expect("valid reqwest client"),
        }
    }

    /// 从环境变量构建（DEEPSEEK_API_KEY / LLM_API_KEY / SENSENOVA_API_KEY）
    pub fn from_env() -> Result<Self, LlmError> {
        let api_key = std::env::var("DEEPSEEK_API_KEY")
            .or_else(|_| std::env::var("LLM_API_KEY"))
            .or_else(|_| std::env::var("SENSENOVA_API_KEY"))
            .map_err(|_| LlmError::MissingApiKey)?;

        let base_url = std::env::var("LLM_BASE_URL")
            .unwrap_or_else(|_| "https://api.deepseek.com".to_string());

        let model = std::env::var("LLM_MODEL").unwrap_or_else(|_| "deepseek-chat".to_string());

        Ok(Self::new(base_url, api_key, model))
    }

    /// 从配置参数构建（base_url, api_key, model）
    pub fn from_config(
        base_url: &str,
        api_key: &str,
        model: &str,
    ) -> Result<Self, LlmError> {
        if api_key.is_empty() || api_key.starts_with("${") {
            return Err(LlmError::MissingApiKey);
        }
        Ok(Self::new(
            base_url.to_string(),
            api_key.to_string(),
            model.to_string(),
        ))
    }

    fn chat_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{}/chat/completions", base)
        } else {
            format!("{}/v1/chat/completions", base)
        }
    }

    fn build_request_body(&self, req: &CompletionRequest) -> serde_json::Value {
        let mut body = serde_json::json!({
            "model": req.model,
            "messages": req.messages,
        });

        if let Some(temp) = req.temperature {
            body["temperature"] = serde_json::json!(temp);
        }
        if let Some(mt) = req.max_tokens {
            body["max_tokens"] = serde_json::json!(mt);
        }
        if let Some(tools) = &req.tools {
            body["tools"] = serde_json::to_value(tools).unwrap_or(serde_json::Value::Null);
        }

        body
    }

    fn parse_response(&self, body: serde_json::Value) -> Result<CompletionResponse, LlmError> {
        let choice = body["choices"][0]
            .as_object()
            .ok_or_else(|| LlmError::Api {
                code: "no_choices".into(),
                message: "response has no choices".into(),
            })?;

        let message = choice["message"].as_object();
        let content = message
            .and_then(|m| m.get("content"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let tool_calls = message
            .and_then(|m| m.get("tool_calls"))
            .and_then(|v| serde_json::from_value(v.clone()).ok());

        let model = body["model"].as_str().unwrap_or("unknown").to_string();

        let usage =
            serde_json::from_value(body.get("usage").cloned().unwrap_or(serde_json::json!({})))
                .unwrap_or_default();

        Ok(CompletionResponse {
            content,
            tool_calls,
            usage,
            model,
            fallback_event: None,
        })
    }
}

impl LlmClient for OpenAiClient {
    fn complete(
        &self,
        req: &CompletionRequest,
    ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
        let body = self.build_request_body(req);
        let url = self.chat_url();
        let api_key = self.api_key.clone();
        let http_client = self.http_client.clone();
        let model = req.model.clone();

        Box::pin(async move {
            let span = tracing::info_span!("llm_complete", model = %model);
            let _guard = span.enter();

            let mut body = body;
            body["stream"] = serde_json::json!(false);

            let response = http_client
                .post(&url)
                .header("Authorization", format!("Bearer {}", api_key))
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .await
                .map_err(LlmError::Http)?;

            let status = response.status();
            if !status.is_success() {
                let error_body = response.text().await.unwrap_or_default();
                return Err(LlmError::Api {
                    code: status.to_string(),
                    message: error_body,
                });
            }

            let json: serde_json::Value = response.json().await.map_err(LlmError::Http)?;

            let choice = json["choices"][0]
                .as_object()
                .ok_or_else(|| LlmError::Api {
                    code: "no_choices".into(),
                    message: "response has no choices".into(),
                })?;

            let message = choice["message"].as_object();
            let content = message
                .and_then(|m| m.get("content"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());

            let tool_calls = message
                .and_then(|m| m.get("tool_calls"))
                .and_then(|v| serde_json::from_value(v.clone()).ok());

            let model = json["model"].as_str().unwrap_or("unknown").to_string();

            let usage =
                serde_json::from_value(json.get("usage").cloned().unwrap_or(serde_json::json!({})))
                    .unwrap_or_default();

            Ok(CompletionResponse {
                content,
                tool_calls,
                usage,
                model,
                fallback_event: None,
            })
        })
    }

    fn stream(
        &self,
        req: &CompletionRequest,
        tx: mpsc::Sender<StreamDelta>,
    ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
        let body = self.build_request_body(req);
        let url = self.chat_url();
        let api_key = self.api_key.clone();
        let http_client = self.http_client.clone();
        let model = req.model.clone();

        Box::pin(async move {
            let span = tracing::info_span!("llm_stream", model = %model);
            let _guard = span.enter();
            let mut body = body;
            body["stream"] = serde_json::json!(true);

            let response = http_client
                .post(&url)
                .header("Authorization", format!("Bearer {}", api_key))
                .header("Content-Type", "application/json")
                .header("Accept", "text/event-stream")
                .json(&body)
                .send()
                .await
                .map_err(LlmError::Http)?;

            let status = response.status();
            if !status.is_success() {
                let error_body = response.text().await.unwrap_or_default();
                return Err(LlmError::Api {
                    code: status.to_string(),
                    message: error_body,
                });
            }

            let mut collected_content = String::new();
            let mut collected_tool_calls: Option<Vec<ToolCall>> = None;
            let mut model = String::new();
            let mut usage = TokenUsage::default();

            let mut stream = response.bytes_stream();
            let mut buffer = String::new();

            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(LlmError::Http)?;
                buffer.push_str(&String::from_utf8_lossy(&chunk));

                while let Some(line_end) = buffer.find('\n') {
                    let line = buffer[..line_end].trim_end_matches('\r').to_string();
                    buffer = buffer[line_end + 1..].to_string();

                    if line.is_empty() {
                        continue;
                    }

                    if let Some(data) = line.strip_prefix("data: ") {
                        let data = data.trim();
                        if data == "[DONE]" {
                            break;
                        }

                        match serde_json::from_str::<serde_json::Value>(data) {
                            Ok(event) => {
                                if model.is_empty() {
                                    model = event["model"].as_str().unwrap_or("").to_string();
                                }

                                if let Some(u) = event.get("usage") {
                                    if let Ok(u_parsed) =
                                        serde_json::from_value::<TokenUsage>(u.clone())
                                    {
                                        usage = u_parsed;
                                    }
                                }

                                if let Some(choices) = event["choices"].as_array() {
                                    for choice in choices {
                                        let delta = &choice["delta"];
                                        let finish_reason = choice["finish_reason"].as_str();

                                        if let Some(text) = delta["content"].as_str() {
                                            if !text.is_empty() {
                                                collected_content.push_str(text);
                                                let _ = tx
                                                    .send(StreamDelta::Text(text.to_string()))
                                                    .await;
                                            }
                                        }

                                        if let Some(tc_delta) = delta["tool_calls"].as_array() {
                                            for tc in tc_delta {
                                                let index =
                                                    tc["index"].as_u64().unwrap_or(0) as usize;
                                                let id = tc["id"].as_str().unwrap_or("");
                                                let name =
                                                    tc["function"]["name"].as_str().unwrap_or("");
                                                let args = tc["function"]["arguments"]
                                                    .as_str()
                                                    .unwrap_or("");

                                                let tool_calls = collected_tool_calls
                                                    .get_or_insert_with(Vec::new);

                                                if index >= tool_calls.len() {
                                                    tool_calls.push(ToolCall {
                                                        id: id.to_string(),
                                                        r#type: "function".to_string(),
                                                        function: eta_core::ToolFunction {
                                                            name: name.to_string(),
                                                            arguments: args.to_string(),
                                                        },
                                                    });
                                                    let tc_snapshot = tool_calls[index].clone();
                                                    let _ = tx
                                                        .send(StreamDelta::ToolCall(tc_snapshot))
                                                        .await;
                                                } else {
                                                    let existing = &mut tool_calls[index];
                                                    if !id.is_empty() {
                                                        existing.id = id.to_string();
                                                    }
                                                    if !name.is_empty() {
                                                        existing.function.name = name.to_string();
                                                    }
                                                    existing.function.arguments.push_str(args);
                                                    let tc_snapshot = existing.clone();
                                                    let _ = tx
                                                        .send(StreamDelta::ToolCall(tc_snapshot))
                                                        .await;
                                                }
                                            }
                                        }

                                        if let Some(reason) = finish_reason {
                                            if reason != "null" && !reason.is_empty() {
                                                let _ = tx.send(StreamDelta::Done).await;
                                            }
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                tracing::warn!("failed to parse SSE event: {e}, raw: {data}");
                            }
                        }
                    }
                }
            }

            let _ = tx.send(StreamDelta::Done).await;

            let content = if collected_content.is_empty() {
                None
            } else {
                Some(collected_content)
            };

            let tool_calls = collected_tool_calls.filter(|tc| !tc.is_empty());

            Ok(CompletionResponse {
                content,
                tool_calls,
                usage,
                model,
                fallback_event: None,
            })
        })
    }
}

// ---------------------------------------------------------------------------
// Fallback 客户端 — 多 provider 重试/切换
// ---------------------------------------------------------------------------

/// 重试触发条件
#[derive(Debug, Clone, PartialEq)]
pub enum RetryCondition {
    Timeout,
    Http429,
    Http503,
    Http529,
    Http5xx,
    ConnectionError,
}

impl RetryCondition {
    /// 从 LlmError 判断是否匹配某个重试条件
    pub fn matches_error(err: &LlmError, conditions: &[String]) -> bool {
        for cond in conditions {
            let c = cond.to_lowercase();
            let matched = match c.as_str() {
                "timeout" => matches!(err, LlmError::Http(ref e) if e.is_timeout()),
                "429" => matches!(err, LlmError::Api { code, .. } if code.contains("429")),
                "503" => matches!(err, LlmError::Api { code, .. } if code.contains("503")),
                "529" => matches!(err, LlmError::Api { code, .. } if code.contains("529")),
                "5xx" | "5xx_error" => {
                    matches!(err, LlmError::Api { code, .. } if code.contains("5"))
                }
                "connection" | "connection_error" => {
                    matches!(err, LlmError::Http(ref e) if e.is_connect())
                }
                _ => false,
            };
            if matched {
                return true;
            }
        }
        false
    }
}

/// 一个 fallback 链节点：客户端 + 模型名 + 重试条件 + 重试延迟
struct FallbackNode {
    client: Box<dyn LlmClient>,
    name: String,
    /// 此 fallback 使用的模型名（替换主请求中的 model 字段）
    model: String,
    retry_on: Vec<String>,
    retry_delay: std::time::Duration,
}

/// Fallback 客户端：按顺序尝试多个 provider，遇到匹配的重试条件时切换到下一个。
///
/// 熔断器（per-turn）：一旦本轮已切换到某个 fallback，后续同一轮的请求直接路由到
/// 该已激活的 fallback（Hermes 式"原地替换"），不再重新走主客户端→fallback 链选择逻辑，
/// 避免重复触发与在工具调用循环中持续命中已失败的主模型。
/// 每轮用户消息开始时由 Agent 调用 `start_new_turn()` 重置状态，恢复主模型。
pub struct FallbackLlmClient {
    primary: Box<dyn LlmClient>,
    fallbacks: Vec<FallbackNode>,
    /// 本轮已激活的 fallback：`(索引, 模型名)`。None 表示仍在使用主模型。
    active_fallback: Mutex<Option<(usize, String)>>,
}

impl FallbackLlmClient {
    /// 创建一个只有主客户端的 fallback 链（无 fallback）
    pub fn single(primary: Box<dyn LlmClient>) -> Self {
        Self {
            primary,
            fallbacks: Vec::new(),
            active_fallback: Mutex::new(None),
        }
    }

    /// 创建带 fallback 的客户端
    pub fn new(primary: Box<dyn LlmClient>) -> Self {
        Self {
            primary,
            fallbacks: Vec::new(),
            active_fallback: Mutex::new(None),
        }
    }

    /// 添加一个 fallback provider
    pub fn add_fallback(
        mut self,
        client: Box<dyn LlmClient>,
        name: impl Into<String>,
        model: String,
        retry_on: Vec<String>,
        retry_delay_secs: u64,
    ) -> Self {
        self.fallbacks.push(FallbackNode {
            client,
            name: name.into(),
            model,
            retry_on,
            retry_delay: std::time::Duration::from_secs(retry_delay_secs),
        });
        self
    }

    /// 是否有 fallback provider
    pub fn has_fallbacks(&self) -> bool {
        !self.fallbacks.is_empty()
    }

    /// 读取本轮已激活的 fallback（索引, 模型名），不持有锁跨 await
    fn active_fallback(&self) -> Option<(usize, String)> {
        self.active_fallback
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|(i, m)| (*i, m.clone())))
    }

    /// 标记本轮已激活某个 fallback
    fn set_active_fallback(&self, idx: usize, model: String) {
        if let Ok(mut g) = self.active_fallback.lock() {
            *g = Some((idx, model));
        }
    }

    /// 尝试 complete，遇错误时按 fallback 链切换
    async fn complete_with_fallback(
        &self,
        req: &CompletionRequest,
    ) -> Result<CompletionResponse, LlmError> {
        // 1. 熔断器：本轮已激活 fallback → 原地路由到该 fallback，不再走主客户端
        if let Some((idx, model)) = self.active_fallback() {
            let node = &self.fallbacks[idx];
            let mut fb_req = req.clone();
            fb_req.model = model.clone();
            tracing::debug!(
                target: "eta.llm",
                fallback = %node.name,
                "routing to active fallback (in-place) this turn"
            );
            return node.client.complete(&fb_req).await;
        }

        // 2. 试主客户端
        match self.primary.complete(req).await {
            Ok(resp) => Ok(resp),
            Err(primary_err) => {
                tracing::warn!(target: "eta.llm", error = %primary_err, "primary LLM failed");

                if self.fallbacks.is_empty() {
                    return Err(primary_err);
                }

                // 遍历 fallback 链
                for (i, node) in self.fallbacks.iter().enumerate() {
                    // 检查主客户端的错误是否匹配此 fallback 的重试条件
                    if !node.retry_on.is_empty()
                        && !RetryCondition::matches_error(&primary_err, &node.retry_on)
                    {
                        tracing::debug!(
                            target: "eta.llm",
                            fallback = %node.name,
                            "skipping fallback (error does not match retry_on)"
                        );
                        continue;
                    }

                    tracing::info!(
                        target: "eta.llm",
                        fallback = %node.name,
                        index = i,
                        "trying fallback provider"
                    );

                    // 等待重试延迟
                    if !node.retry_delay.is_zero() {
                        tokio::time::sleep(node.retry_delay).await;
                    }

                    // 替换为 fallback 自己的模型名（修复：原先误用主模型名）
                    let mut fb_req = req.clone();
                    fb_req.model = node.model.clone();

                    match node.client.complete(&fb_req).await {
                        Ok(mut resp) => {
                            tracing::info!(
                                target: "eta.llm",
                                fallback = %node.name,
                                "fallback provider succeeded"
                            );
                            // 附加切换事件，供 Agent 感知
                            resp.fallback_event = Some(FallbackEvent {
                                from_model: req.model.clone(),
                                to_model: node.model.clone(),
                                to_provider: node.name.clone(),
                                reason: format!("{primary_err}"),
                            });
                            // 标记本轮已激活此 fallback（原地路由后续请求）
                            self.set_active_fallback(i, node.model.clone());
                            return Ok(resp);
                        }
                        Err(fb_err) => {
                            tracing::warn!(
                                target: "eta.llm",
                                fallback = %node.name,
                                error = %fb_err,
                                "fallback provider failed, trying next"
                            );
                            continue;
                        }
                    }
                }

                // 所有 fallback 都失败，返回主客户端的错误
                Err(primary_err)
            }
        }
    }

    /// 尝试 stream，遇错误时按 fallback 链切换
    async fn stream_with_fallback(
        &self,
        req: &CompletionRequest,
        tx: mpsc::Sender<StreamDelta>,
    ) -> Result<CompletionResponse, LlmError> {
        // 1. 熔断器：本轮已激活 fallback → 原地路由
        if let Some((idx, model)) = self.active_fallback() {
            let node = &self.fallbacks[idx];
            let mut fb_req = req.clone();
            fb_req.model = model.clone();
            tracing::debug!(
                target: "eta.llm",
                fallback = %node.name,
                "routing stream to active fallback (in-place) this turn"
            );
            return node.client.stream(&fb_req, tx).await;
        }

        // 2. 试主客户端
        match self.primary.stream(req, tx.clone()).await {
            Ok(resp) => Ok(resp),
            Err(primary_err) => {
                tracing::warn!(target: "eta.llm", error = %primary_err, "primary LLM stream failed");

                if self.fallbacks.is_empty() {
                    return Err(primary_err);
                }

                for (i, node) in self.fallbacks.iter().enumerate() {
                    if !node.retry_on.is_empty()
                        && !RetryCondition::matches_error(&primary_err, &node.retry_on)
                    {
                        continue;
                    }

                    if !node.retry_delay.is_zero() {
                        tokio::time::sleep(node.retry_delay).await;
                    }

                    // 替换为 fallback 自己的模型名
                    let mut fb_req = req.clone();
                    fb_req.model = node.model.clone();

                    match node.client.stream(&fb_req, tx.clone()).await {
                        Ok(mut resp) => {
                            resp.fallback_event = Some(FallbackEvent {
                                from_model: req.model.clone(),
                                to_model: node.model.clone(),
                                to_provider: node.name.clone(),
                                reason: format!("{primary_err}"),
                            });
                            self.set_active_fallback(i, node.model.clone());
                            return Ok(resp);
                        }
                        Err(_) => continue,
                    }
                }

                Err(primary_err)
            }
        }
    }
}

impl LlmClient for FallbackLlmClient {
    fn complete(
        &self,
        req: &CompletionRequest,
    ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
        let req = req.clone();
        Box::pin(async move { self.complete_with_fallback(&req).await })
    }

    fn stream(
        &self,
        req: &CompletionRequest,
        tx: mpsc::Sender<StreamDelta>,
    ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
        let req = req.clone();
        Box::pin(async move { self.stream_with_fallback(&req, tx).await })
    }

    fn start_new_turn(&self) {
        if let Ok(mut g) = self.active_fallback.lock() {
            *g = None;
        }
    }

    fn fallback_active(&self) -> bool {
        self.active_fallback
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// 错误类型
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),

    #[error("API error ({code}): {message}")]
    Api { code: String, message: String },

    #[error("stream error: {0}")]
    Stream(String),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("No API key found. Set DEEPSEEK_API_KEY, LLM_API_KEY, or SENSENOVA_API_KEY in your environment.")]
    MissingApiKey,
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn test_build_request_body() {
        let client = OpenAiClient::new(
            "https://api.deepseek.com".into(),
            "sk-test".into(),
            "deepseek-chat".into(),
        );

        let req = CompletionRequest {
            model: "deepseek-chat".into(),
            messages: vec![Message::user("hello")],
            temperature: Some(0.7),
            max_tokens: Some(1024),
            tools: None,
            stream: false,
        };

        let body = client.build_request_body(&req);
        assert_eq!(body["model"], "deepseek-chat");
        assert_eq!(body["temperature"], 0.7);
        assert_eq!(body["max_tokens"], 1024);
        assert!(body.get("stream").is_none());
    }

    #[test]
    fn test_parse_response_text() {
        let client = OpenAiClient::new(
            "https://api.deepseek.com".into(),
            "sk-test".into(),
            "deepseek-chat".into(),
        );

        let json = serde_json::json!({
            "id": "chatcmpl-123",
            "model": "deepseek-chat",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "Hello, world!"
                },
                "finish_reason": "stop"
            }],
            "usage": {
                "input_tokens": 10,
                "output_tokens": 20,
                "total_tokens": 30
            }
        });

        let response = client.parse_response(json).unwrap();
        assert_eq!(response.content.unwrap(), "Hello, world!");
        assert_eq!(response.model, "deepseek-chat");
        assert_eq!(response.usage.input_tokens, 10);
        assert_eq!(response.usage.output_tokens, 20);
    }

    #[test]
    fn test_parse_response_tool_calls() {
        let client = OpenAiClient::new(
            "https://api.deepseek.com".into(),
            "sk-test".into(),
            "deepseek-chat".into(),
        );

        let json = serde_json::json!({
            "id": "chatcmpl-456",
            "model": "deepseek-chat",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "read_file",
                            "arguments": "{\"path\": \"test.txt\"}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {
                "input_tokens": 10,
                "output_tokens": 5,
                "total_tokens": 15
            }
        });

        let response = client.parse_response(json).unwrap();
        assert!(response.content.is_none());
        let calls = response.tool_calls.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].function.name, "read_file");
    }

    #[test]
    fn test_parse_response_error() {
        let client = OpenAiClient::new(
            "https://api.deepseek.com".into(),
            "sk-test".into(),
            "deepseek-chat".into(),
        );

        let json = serde_json::json!({
            "error": {
                "message": "Insufficient quota",
                "code": "insufficient_quota"
            }
        });

        let result = client.parse_response(json);
        assert!(result.is_err());
        match result {
            Err(LlmError::Api {
                code: _,
                message: _,
            }) => {} // expected
            _ => panic!("expected Api error"),
        }
    }

    #[test]
    fn test_from_env_missing_key() {
        std::env::remove_var("DEEPSEEK_API_KEY");
        std::env::remove_var("LLM_API_KEY");
        let result = OpenAiClient::from_env();
        assert!(matches!(result, Err(LlmError::MissingApiKey)));
    }

    #[test]
    fn test_completion_request_serialization() {
        let req = CompletionRequest {
            model: "deepseek-chat".into(),
            messages: vec![
                Message::system("You are a helpful assistant."),
                Message::user("Hello!"),
            ],
            temperature: None,
            max_tokens: None,
            tools: Some(vec![ToolSchema {
                r#type: "function".into(),
                function: eta_core::ToolFunctionSchema {
                    name: "test".into(),
                    description: "A test tool".into(),
                    parameters: serde_json::json!({
                        "type": "object",
                        "properties": {
                            "input": {"type": "string"}
                        }
                    }),
                },
            }]),
            stream: false,
        };

        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["model"], "deepseek-chat");
        assert_eq!(json["messages"].as_array().unwrap().len(), 2);
        assert!(json["tools"].is_array());
        assert!(json.get("stream").is_none());
    }

    // --- FallbackLlmClient 测试 ---

    /// 总是成功的 mock
    struct OkMock {
        content: String,
    }
    impl LlmClient for OkMock {
        fn complete(
            &self,
            _req: &CompletionRequest,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let content = self.content.clone();
            Box::pin(async move {
                Ok(CompletionResponse {
                    content: Some(content),
                    tool_calls: None,
                    usage: TokenUsage::default(),
                    model: "ok-mock".to_string(),
                    fallback_event: None,
                })
            })
        }
        fn stream(
            &self,
            _req: &CompletionRequest,
            tx: mpsc::Sender<StreamDelta>,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let content = self.content.clone();
            Box::pin(async move {
                let _ = tx.send(StreamDelta::Text(content.clone())).await;
                let _ = tx.send(StreamDelta::Done).await;
                Ok(CompletionResponse {
                    content: Some(content),
                    tool_calls: None,
                    usage: TokenUsage::default(),
                    model: "ok-mock".to_string(),
                    fallback_event: None,
                })
            })
        }
    }

    /// 总是失败的 mock（返回指定错误）
    struct FailMock {
        error: LlmError,
    }
    impl LlmClient for FailMock {
        fn complete(
            &self,
            _req: &CompletionRequest,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let err = format!("{:?}", self.error);
            Box::pin(async move {
                Err(LlmError::Api {
                    code: err,
                    message: "mock failure".to_string(),
                })
            })
        }
        fn stream(
            &self,
            _req: &CompletionRequest,
            _tx: mpsc::Sender<StreamDelta>,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let err = format!("{:?}", self.error);
            Box::pin(async move {
                Err(LlmError::Api {
                    code: err,
                    message: "mock failure".to_string(),
                })
            })
        }
    }

    fn make_req() -> CompletionRequest {
        CompletionRequest {
            model: "test".to_string(),
            messages: vec![Message::user("hi")],
            temperature: None,
            max_tokens: None,
            tools: None,
            stream: false,
        }
    }

    #[tokio::test]
    async fn test_fallback_primary_succeeds() {
        let client = FallbackLlmClient::single(Box::new(OkMock {
            content: "primary ok".to_string(),
        }));
        let resp = client.complete(&make_req()).await.unwrap();
        assert_eq!(resp.content.unwrap(), "primary ok");
    }

    #[tokio::test]
    async fn test_fallback_switches_on_error() {
        // 主客户端失败（429），fallback 匹配 429 条件，应切换
        let primary = Box::new(FailMock {
            error: LlmError::Api {
                code: "429".to_string(),
                message: "rate limited".to_string(),
            },
        });
        let fallback = Box::new(OkMock {
            content: "fallback ok".to_string(),
        });

        let client = FallbackLlmClient::new(primary).add_fallback(
            fallback,
            "fallback-1",
            "fb-model".to_string(),
            vec!["429".to_string()],
            0, // 不等待
        );

        let resp = client.complete(&make_req()).await.unwrap();
        assert_eq!(resp.content.unwrap(), "fallback ok");
        // 切换后应携带 fallback 事件
        assert!(resp.fallback_event.is_some());
        let ev = resp.fallback_event.unwrap();
        assert_eq!(ev.from_model, "test");
        assert_eq!(ev.to_model, "fb-model");
        assert_eq!(ev.to_provider, "fallback-1");
    }

    #[tokio::test]
    async fn test_fallback_no_match_returns_primary_error() {
        // 主客户端失败（429），但 fallback 只匹配 503，不切换
        let primary = Box::new(FailMock {
            error: LlmError::Api {
                code: "429".to_string(),
                message: "rate limited".to_string(),
            },
        });
        let fallback = Box::new(OkMock {
            content: "should not reach".to_string(),
        });

        let client = FallbackLlmClient::new(primary).add_fallback(
            fallback,
            "fallback-1",
            "fb-model".to_string(),
            vec!["503".to_string()],
            0,
        );

        let result = client.complete(&make_req()).await;
        assert!(result.is_err(), "应返回主客户端错误，不切换到 fallback");
    }

    #[tokio::test]
    async fn test_fallback_empty_retry_on_always_switches() {
        // retry_on 为空表示总是切换
        let primary = Box::new(FailMock {
            error: LlmError::Api {
                code: "500".to_string(),
                message: "server error".to_string(),
            },
        });
        let fallback = Box::new(OkMock {
            content: "always fallback".to_string(),
        });

        let client = FallbackLlmClient::new(primary).add_fallback(
            fallback,
            "fb",
            "fb-model".to_string(),
            vec![],
            0,
        );

        let resp = client.complete(&make_req()).await.unwrap();
        assert_eq!(resp.content.unwrap(), "always fallback");
    }

    #[tokio::test]
    async fn test_fallback_all_fail_returns_primary_error() {
        let primary = Box::new(FailMock {
            error: LlmError::Api {
                code: "429".to_string(),
                message: "rate limited".to_string(),
            },
        });
        let fb1 = Box::new(FailMock {
            error: LlmError::Api {
                code: "503".to_string(),
                message: "down".to_string(),
            },
        });

        let client = FallbackLlmClient::new(primary)
            .add_fallback(fb1, "fb1", "fb-model".to_string(), vec!["429".to_string()], 0);

        let result = client.complete(&make_req()).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_fallback_has_fallbacks() {
        let single = FallbackLlmClient::single(Box::new(OkMock {
            content: "x".to_string(),
        }));
        assert!(!single.has_fallbacks());

        let with_fb = FallbackLlmClient::new(Box::new(OkMock {
            content: "x".to_string(),
        }))
        .add_fallback(
            Box::new(OkMock {
                content: "y".to_string(),
            }),
            "fb",
            "fb-model".to_string(),
            vec![],
            0,
        );
        assert!(with_fb.has_fallbacks());
    }

    #[tokio::test]
    async fn test_fallback_stream_switches() {
        let primary = Box::new(FailMock {
            error: LlmError::Api {
                code: "429".to_string(),
                message: "rate limited".to_string(),
            },
        });
        let fallback = Box::new(OkMock {
            content: "stream fallback".to_string(),
        });

        let client = FallbackLlmClient::new(primary).add_fallback(
            fallback,
            "fb",
            "fb-model".to_string(),
            vec!["429".to_string()],
            0,
        );

        let (tx, mut rx) = mpsc::channel(16);
        let resp = client.stream(&make_req(), tx).await.unwrap();
        assert_eq!(resp.content.unwrap(), "stream fallback");

        // 应收到 delta
        let mut got_text = false;
        while let Some(delta) = rx.recv().await {
            if matches!(delta, StreamDelta::Text(_)) {
                got_text = true;
            }
        }
        assert!(got_text);
    }

    /// 记录每次请求中 model 字段的 mock（用于验证模型名替换）
    struct RecordingMock {
        content: String,
        seen_models: Arc<Mutex<Vec<String>>>,
    }
    impl LlmClient for RecordingMock {
        fn complete(
            &self,
            req: &CompletionRequest,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            if let Ok(mut g) = self.seen_models.lock() {
                g.push(req.model.clone());
            }
            let content = self.content.clone();
            Box::pin(async move {
                Ok(CompletionResponse {
                    content: Some(content),
                    tool_calls: None,
                    usage: TokenUsage::default(),
                    model: "rec-mock".to_string(),
                    fallback_event: None,
                })
            })
        }
        fn stream(
            &self,
            req: &CompletionRequest,
            tx: mpsc::Sender<StreamDelta>,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            if let Ok(mut g) = self.seen_models.lock() {
                g.push(req.model.clone());
            }
            let content = self.content.clone();
            Box::pin(async move {
                let _ = tx.send(StreamDelta::Text(content.clone())).await;
                let _ = tx.send(StreamDelta::Done).await;
                Ok(CompletionResponse {
                    content: Some(content),
                    tool_calls: None,
                    usage: TokenUsage::default(),
                    model: "rec-mock".to_string(),
                    fallback_event: None,
                })
            })
        }
    }

    #[tokio::test]
    async fn test_fallback_uses_own_model_name() {
        // 主客户端失败（429），fallback 应收到自己的模型名而非主模型名
        let primary = Box::new(FailMock {
            error: LlmError::Api {
                code: "429".to_string(),
                message: "rate limited".to_string(),
            },
        });
        let seen = Arc::new(Mutex::new(Vec::new()));
        let fallback = Box::new(RecordingMock {
            content: "ok".to_string(),
            seen_models: seen.clone(),
        });

        let client = FallbackLlmClient::new(primary).add_fallback(
            fallback,
            "fb",
            "fb-model".to_string(),
            vec!["429".to_string()],
            0,
        );

        let req = make_req(); // req.model == "test"
        let resp = client.complete(&req).await.unwrap();
        assert_eq!(resp.content.unwrap(), "ok");

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        // 关键断言：fallback 收到的是它自己的模型名，不是主请求的 "test"
        assert_eq!(seen[0], "fb-model");
    }

    #[tokio::test]
    async fn test_in_place_routing_within_turn() {
        // fallback 触发后，本轮后续请求应原地路由到 fallback（不再走主客户端）
        let primary = Box::new(FailMock {
            error: LlmError::Api {
                code: "429".to_string(),
                message: "rate limited".to_string(),
            },
        });
        let seen = Arc::new(Mutex::new(Vec::new()));
        let fallback = Box::new(RecordingMock {
            content: "ok".to_string(),
            seen_models: seen.clone(),
        });

        let client = FallbackLlmClient::new(primary).add_fallback(
            fallback,
            "fb",
            "fb-model".to_string(),
            vec!["429".to_string()],
            0,
        );

        // 第一次：主失败 → 切换到 fallback
        let _ = client.complete(&make_req()).await.unwrap();
        assert!(client.fallback_active(), "fallback 应已激活");

        // 第二次：原地路由到 fallback（不再尝试主客户端）
        let _ = client.complete(&make_req()).await.unwrap();

        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.len(),
            2,
            "fallback 应被调用两次（一次切换 + 一次原地路由）"
        );
        assert_eq!(seen[0], "fb-model");
        assert_eq!(seen[1], "fb-model");
    }

    #[tokio::test]
    async fn test_start_new_turn_restores_primary() {
        // 激活 fallback 后，start_new_turn 应恢复主模型状态
        let primary_fail = Box::new(FailMock {
            error: LlmError::Api {
                code: "429".to_string(),
                message: "rate limited".to_string(),
            },
        });
        let fb_ok = Box::new(OkMock {
            content: "fallback ok".to_string(),
        });
        let client = FallbackLlmClient::new(primary_fail).add_fallback(
            fb_ok,
            "fb",
            "fb-model".to_string(),
            vec!["429".to_string()],
            0,
        );

        assert!(!client.fallback_active(), "初始状态不应激活 fallback");
        let _ = client.complete(&make_req()).await.unwrap();
        assert!(client.fallback_active(), "fallback 应已激活");

        client.start_new_turn();
        assert!(
            !client.fallback_active(),
            "start_new_turn 后应恢复主模型状态"
        );
    }
}
