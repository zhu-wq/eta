use crate::prompt::estimate_tokens;
use eta_core::{Message, Role};
use eta_llm::{CompletionRequest, LlmClient};

// ---------------------------------------------------------------------------
// 压缩结果
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CompressedContext {
    /// LLM 生成的摘要
    pub summary: String,
    /// 原始消息（仅在压缩失败时作为 fallback）
    pub raw_fallback: Vec<Message>,
    /// 压缩是否成功
    pub compression_ok: bool,
    /// 压缩前的消息数
    pub before_count: usize,
    /// 压缩后的消息数
    pub after_count: usize,
}

// ---------------------------------------------------------------------------
// 压缩配置
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CompressionConfig {
    /// 触发压缩的 token 阈值比例（占模型上下文窗口的比例）
    pub threshold: f64,
    /// 压缩目标比例（压缩后消息占原始 token 的比例）
    pub target_ratio: f64,
    /// 保护最近 N 条消息不被压缩
    pub protect_last_n: usize,
    /// 保护最前 N 条消息（通常是 system prompt）不被压缩
    pub protect_first_n: usize,
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            threshold: 0.5,
            target_ratio: 0.2,
            protect_last_n: 20,
            protect_first_n: 3,
        }
    }
}

// ---------------------------------------------------------------------------
// 上下文压缩器
// ---------------------------------------------------------------------------

pub struct ContextCompressor {
    config: CompressionConfig,
}

impl ContextCompressor {
    pub fn new(config: CompressionConfig) -> Self {
        Self { config }
    }

    pub fn with_defaults() -> Self {
        Self::new(CompressionConfig::default())
    }

    /// 判断是否需要压缩
    /// `total_tokens` 当前消息历史的 token 估算
    /// `model_context_window` 模型的上下文窗口大小
    pub fn should_compress(&self, messages: &[Message], model_context_window: usize) -> bool {
        if messages.len() < self.config.protect_first_n + self.config.protect_last_n + 5 {
            return false;
        }

        let estimated_tokens: usize = messages.iter().map(estimate_message_tokens).sum();
        let threshold = (model_context_window as f64 * self.config.threshold) as usize;

        estimated_tokens > threshold
    }

    /// 压缩消息历史
    /// 保留前 N 条和后 M 条，中间用 LLM 摘要替代
    pub async fn compress(
        &self,
        messages: &[Message],
        llm: &dyn LlmClient,
        model: &str,
    ) -> Result<CompressedContext, CompressionError> {
        if messages.len() <= self.config.protect_first_n + self.config.protect_last_n {
            return Ok(CompressedContext {
                summary: String::new(),
                raw_fallback: messages.to_vec(),
                compression_ok: false,
                before_count: messages.len(),
                after_count: messages.len(),
            });
        }

        let first_n = messages[..self.config.protect_first_n].to_vec();
        let last_n = messages[messages.len() - self.config.protect_last_n..].to_vec();
        let middle =
            &messages[self.config.protect_first_n..messages.len() - self.config.protect_last_n];

        let before_count = messages.len();
        let before_tokens: usize = middle.iter().map(estimate_message_tokens).sum();

        tracing::info!(
            target: "eta.compression",
            middle_messages = middle.len(),
            before_tokens,
            "compressing context"
        );

        // 构建压缩请求
        let summary_prompt = build_summary_prompt(middle);
        let req = CompletionRequest {
            model: model.to_string(),
            messages: vec![
                Message::system(
                    "You are a conversation summarizer. Summarize the conversation history concisely, \
                     preserving key facts, decisions, and context. Output only the summary."
                ),
                Message::user(summary_prompt),
            ],
            temperature: Some(0.3),
            max_tokens: Some(2000),
            tools: None,
            stream: false,
        };

        match llm.complete(&req).await {
            Ok(response) => {
                let summary = response.content.unwrap_or_default();
                if summary.is_empty() {
                    tracing::warn!(target: "eta.compression", "LLM returned empty summary, using fallback");
                    return Ok(CompressedContext {
                        summary: String::new(),
                        raw_fallback: messages.to_vec(),
                        compression_ok: false,
                        before_count,
                        after_count: messages.len(),
                    });
                }

                let _summary_message = Message::system(format!(
                    "[Conversation Summary]\n\n{}\n[End of Summary]",
                    summary
                ));

                let after_count = first_n.len() + 1 + last_n.len();

                tracing::info!(
                    target: "eta.compression",
                    before = before_count,
                    after = after_count,
                    "context compressed"
                );

                Ok(CompressedContext {
                    summary,
                    raw_fallback: messages.to_vec(),
                    compression_ok: true,
                    before_count,
                    after_count,
                })
            }
            Err(e) => {
                tracing::warn!(target: "eta.compression", error = %e, "LLM summarization failed, using fallback");
                Ok(CompressedContext {
                    summary: String::new(),
                    raw_fallback: messages.to_vec(),
                    compression_ok: false,
                    before_count,
                    after_count: messages.len(),
                })
            }
        }
    }

    /// 用压缩结果替换消息历史
    /// 如果压缩成功：first_n + summary_message + last_n
    /// 如果压缩失败：返回原始消息
    pub fn apply_compression(
        &self,
        messages: &[Message],
        compressed: &CompressedContext,
    ) -> Vec<Message> {
        if !compressed.compression_ok || compressed.summary.is_empty() {
            return compressed.raw_fallback.clone();
        }

        let first_n = &messages[..self.config.protect_first_n.min(messages.len())];
        let last_n_start = messages.len().saturating_sub(self.config.protect_last_n);
        let last_n = &messages[last_n_start..];

        let mut result = Vec::with_capacity(first_n.len() + 1 + last_n.len());
        result.extend_from_slice(first_n);
        result.push(Message::system(format!(
            "[Conversation Summary]\n\n{}\n[End of Summary]",
            compressed.summary
        )));
        result.extend_from_slice(last_n);

        result
    }
}

// ---------------------------------------------------------------------------
// 压缩错误
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum CompressionError {
    #[error("LLM error during compression: {0}")]
    Llm(String),
}

// ---------------------------------------------------------------------------
// 辅助函数
// ---------------------------------------------------------------------------

/// 估算单条消息的 token 数
fn estimate_message_tokens(msg: &Message) -> usize {
    let mut tokens = 10; // 角色和元数据开销
    if let Some(content) = &msg.content {
        tokens += estimate_tokens(content.as_str());
    }
    if let Some(tool_calls) = &msg.tool_calls {
        for tc in tool_calls {
            tokens += estimate_tokens(&tc.function.name);
            tokens += estimate_tokens(&tc.function.arguments);
        }
    }
    tokens
}

/// 构建压缩用的 summary prompt
fn build_summary_prompt(messages: &[Message]) -> String {
    let mut prompt = String::from(
        "Summarize the following conversation history. \
         Preserve all important facts, decisions, file paths, code snippets, and context.\n\n",
    );

    for msg in messages {
        let role = match msg.role {
            Role::System => "System",
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::Tool => "Tool",
        };
        if let Some(content) = &msg.content {
            prompt.push_str(&format!("{}: {}\n", role, content.as_str()));
        }
        if let Some(tool_calls) = &msg.tool_calls {
            for tc in tool_calls {
                prompt.push_str(&format!(
                    "{} called tool: {} ({})\n",
                    role, tc.function.name, tc.function.arguments
                ));
            }
        }
    }

    prompt.push_str("\n\nSummary:");
    prompt
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use futures_core::future::BoxFuture;
    use eta_core::TokenUsage;
    use eta_core::{MessageContent, ToolCall, ToolFunction};
    use eta_llm::{CompletionResponse, LlmError};
    use tokio::sync::mpsc;

    /// 总是返回固定摘要的 mock LLM
    struct SummaryMock {
        summary: String,
    }

    impl LlmClient for SummaryMock {
        fn complete(
            &self,
            _req: &CompletionRequest,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let summary = self.summary.clone();
            Box::pin(async move {
                Ok(CompletionResponse {
                    content: Some(summary),
                    tool_calls: None,
                    usage: TokenUsage::default(),
                    model: "mock".to_string(),
                    fallback_event: None,
                })
            })
        }

        fn stream(
            &self,
            _req: &CompletionRequest,
            tx: mpsc::Sender<eta_core::StreamDelta>,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            Box::pin(async move {
                let _ = tx.send(eta_core::StreamDelta::Done).await;
                Ok(CompletionResponse {
                    content: Some("mock".to_string()),
                    tool_calls: None,
                    usage: TokenUsage::default(),
                    model: "mock".to_string(),
                    fallback_event: None,
                })
            })
        }
    }

    /// 总是失败的 mock LLM
    struct FailMock;

    impl LlmClient for FailMock {
        fn complete(
            &self,
            _req: &CompletionRequest,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            Box::pin(async move {
                Err(LlmError::Api {
                    code: "500".to_string(),
                    message: "mock failure".to_string(),
                })
            })
        }

        fn stream(
            &self,
            _req: &CompletionRequest,
            _tx: mpsc::Sender<eta_core::StreamDelta>,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            Box::pin(async move {
                Err(LlmError::Api {
                    code: "500".to_string(),
                    message: "mock failure".to_string(),
                })
            })
        }
    }

    fn make_messages(n: usize) -> Vec<Message> {
        (0..n)
            .map(|i| {
                if i % 2 == 0 {
                    Message::user(format!("User message number {}", i))
                } else {
                    Message::assistant(format!("Assistant response number {}", i))
                }
            })
            .collect()
    }

    #[test]
    fn test_should_compress_short_history() {
        let compressor = ContextCompressor::with_defaults();
        let messages = make_messages(10);
        assert!(!compressor.should_compress(&messages, 8000));
    }

    #[test]
    fn test_should_compress_long_history() {
        let compressor = ContextCompressor::with_defaults();
        let messages = make_messages(100);
        // 100 条消息估算约 1500 tokens，用 2000 窗口时阈值为 1000，应触发
        assert!(compressor.should_compress(&messages, 2000));
    }

    #[test]
    fn test_should_compress_respects_protection() {
        let mut config = CompressionConfig::default();
        config.protect_first_n = 5;
        config.protect_last_n = 5;
        let compressor = ContextCompressor::new(config);

        // 11 条消息刚好够保护 + 1 条中间，不够压缩
        let messages = make_messages(11);
        assert!(!compressor.should_compress(&messages, 8000));
    }

    #[tokio::test]
    async fn test_compress_success() {
        let compressor = ContextCompressor::with_defaults();
        let messages = make_messages(50);
        let llm = SummaryMock {
            summary: "This is a summary of the conversation.".to_string(),
        };

        let result = compressor
            .compress(&messages, &llm, "test-model")
            .await
            .unwrap();

        assert!(result.compression_ok);
        assert!(!result.summary.is_empty());
        assert_eq!(result.before_count, 50);
        // first_n(3) + summary(1) + last_n(20) = 24
        assert_eq!(result.after_count, 24);
    }

    #[tokio::test]
    async fn test_compress_llm_failure_fallback() {
        let compressor = ContextCompressor::with_defaults();
        let messages = make_messages(50);
        let llm = FailMock;

        let result = compressor
            .compress(&messages, &llm, "test-model")
            .await
            .unwrap();

        assert!(!result.compression_ok);
        assert_eq!(result.after_count, 50); // 未压缩
    }

    #[tokio::test]
    async fn test_compress_empty_summary_fallback() {
        let compressor = ContextCompressor::with_defaults();
        let messages = make_messages(50);
        let llm = SummaryMock {
            summary: String::new(),
        };

        let result = compressor
            .compress(&messages, &llm, "test-model")
            .await
            .unwrap();

        assert!(!result.compression_ok);
    }

    #[tokio::test]
    async fn test_apply_compression_success() {
        let compressor = ContextCompressor::with_defaults();
        let messages = make_messages(50);
        let llm = SummaryMock {
            summary: "Summary text".to_string(),
        };

        let compressed = compressor.compress(&messages, &llm, "test").await.unwrap();
        let result = compressor.apply_compression(&messages, &compressed);

        // first_n(3) + summary(1) + last_n(20) = 24
        assert_eq!(result.len(), 24);
        // 第 4 条应该是 summary
        assert!(
            matches!(result[3].content, Some(MessageContent::Text(ref t)) if t.contains("Summary"))
        );
    }

    #[tokio::test]
    async fn test_apply_compression_fallback() {
        let compressor = ContextCompressor::with_defaults();
        let messages = make_messages(50);
        let llm = FailMock;

        let compressed = compressor.compress(&messages, &llm, "test").await.unwrap();
        let result = compressor.apply_compression(&messages, &compressed);

        // 失败时返回原始消息
        assert_eq!(result.len(), 50);
    }

    #[tokio::test]
    async fn test_compress_too_few_messages() {
        let compressor = ContextCompressor::with_defaults();
        let messages = make_messages(10); // 少于 protect_first + protect_last
        let llm = SummaryMock {
            summary: "summary".to_string(),
        };

        let result = compressor.compress(&messages, &llm, "test").await.unwrap();
        assert!(!result.compression_ok);
        assert_eq!(result.after_count, 10);
    }

    #[test]
    fn test_estimate_message_tokens() {
        let msg = Message::user("Hello, this is a test message.");
        let tokens = estimate_message_tokens(&msg);
        assert!(tokens > 10);
    }

    #[test]
    fn test_estimate_message_tokens_with_tool_calls() {
        let msg = Message {
            role: Role::Assistant,
            content: Some(MessageContent::Text("Let me check.".into())),
            tool_calls: Some(vec![ToolCall {
                id: "call_1".to_string(),
                r#type: "function".to_string(),
                function: ToolFunction {
                    name: "read_file".to_string(),
                    arguments: r#"{"path":"test.txt"}"#.to_string(),
                },
            }]),
            tool_call_id: None,
            name: None,
        };
        let tokens = estimate_message_tokens(&msg);
        assert!(tokens > 15);
    }

    #[test]
    fn test_build_summary_prompt() {
        let messages = vec![Message::user("Hello"), Message::assistant("Hi there!")];
        let prompt = build_summary_prompt(&messages);
        assert!(prompt.contains("User: Hello"));
        assert!(prompt.contains("Assistant: Hi there!"));
        assert!(prompt.contains("Summary:"));
    }
}
