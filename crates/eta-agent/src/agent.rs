use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc;
use tracing::Instrument;

use eta_config::EtaConfig;
use eta_core::{default_tracer, AgentTracer};
use eta_core::{FallbackEvent, Message, StreamDelta, TokenUsage, ToolCall};
use eta_llm::{CompletionRequest, LlmClient};
use eta_tools::{ToolContext, ToolRegistry};

// ---------------------------------------------------------------------------
// Agent 状态
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AgentState {
    pub session_id: String,
    pub messages: Vec<Message>,
    pub turn_count: u32,
    pub usage: TokenUsage,
    /// 本会话中发生过的 fallback 切换事件
    pub fallback_events: Vec<FallbackEvent>,
}

impl AgentState {
    pub fn new(session_id: String) -> Self {
        Self {
            session_id,
            messages: Vec::new(),
            turn_count: 0,
            usage: TokenUsage::default(),
            fallback_events: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Agent 响应
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AgentResponse {
    pub content: Option<String>,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub usage: TokenUsage,
    pub turn_count: u32,
    /// 本轮产生的用户可见通知（如 fallback 切换、主模型恢复）
    pub notices: Vec<String>,
}

// ---------------------------------------------------------------------------
// Agent 错误
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("LLM error: {0}")]
    Llm(#[from] eta_llm::LlmError),

    #[error("tool execution error: {0}")]
    ToolExecution(String),

    #[error("max turns ({0}) reached")]
    MaxTurnsReached(u32),

    #[error("internal error: {0}")]
    Internal(String),
}

// ---------------------------------------------------------------------------
// 核心 Agent
// ---------------------------------------------------------------------------

pub struct Agent {
    llm: Box<dyn LlmClient>,
    registry: Arc<ToolRegistry>,
    config: Arc<EtaConfig>,
    tracer: Arc<dyn AgentTracer>,
    state: AgentState,
}

impl Agent {
    pub fn new(
        llm: Box<dyn LlmClient>,
        registry: Arc<ToolRegistry>,
        config: Arc<EtaConfig>,
        session_id: String,
    ) -> Self {
        Self::with_tracer(llm, registry, config, session_id, default_tracer())
    }

    /// 用自定义 tracer 构造 Agent（便于测试注入 mock tracer）
    pub fn with_tracer(
        llm: Box<dyn LlmClient>,
        registry: Arc<ToolRegistry>,
        config: Arc<EtaConfig>,
        session_id: String,
        tracer: Arc<dyn AgentTracer>,
    ) -> Self {
        let mut state = AgentState::new(session_id);

        // 如果有系统提示词，以第一条消息加入
        if let Some(system_prompt) = &config.agent.system_prompt {
            state.messages.push(Message::system(system_prompt.as_str()));
        }

        Self {
            llm,
            registry,
            config,
            tracer,
            state,
        }
    }

    pub fn state(&self) -> &AgentState {
        &self.state
    }

    /// 开始新轮次：恢复主模型、重置 LLM 熔断器。
    /// 若上一轮激活了 fallback，返回恢复通知供调用方展示。
    fn start_new_turn(&mut self) -> Option<String> {
        let was_active = self.llm.fallback_active();
        self.llm.start_new_turn();
        if was_active {
            Some("✓ 已恢复主模型".to_string())
        } else {
            None
        }
    }

    /// 构建 LLM 请求（从 registry 获取工具 schemas）
    async fn build_request(&self) -> CompletionRequest {
        let max_tokens = self.config.model.max_tokens;
        let temperature = self.config.model.temperature;

        let schemas = self.registry.get_schemas().await;
        let tools = if schemas.is_empty() {
            None
        } else {
            Some(schemas)
        };

        CompletionRequest {
            model: self.config.model.default.clone(),
            messages: self.state.messages.clone(),
            temperature,
            max_tokens,
            tools,
            stream: false,
        }
    }

    /// 非流式对话（支持工具调用循环）
    pub async fn run_conversation(&mut self, input: &str) -> Result<AgentResponse, AgentError> {
        let span = tracing::info_span!(
            "agent_run",
            session_id = %self.state.session_id,
            turn = %self.state.turn_count
        );
        async {
            // 每轮开始：恢复主模型、重置熔断器
            let mut notices = Vec::new();
            if let Some(n) = self.start_new_turn() {
                notices.push(n);
            }

            self.state.messages.push(Message::user(input));

            loop {
                if self.state.turn_count >= self.config.agent.max_turns {
                    return Err(AgentError::MaxTurnsReached(self.config.agent.max_turns));
                }

                let req = self.build_request().await;
                let llm_start = Instant::now();
                let response = self.llm.complete(&req).await?;
                let llm_latency = llm_start.elapsed().as_millis() as u64;

                self.state.turn_count += 1;
                self.state.usage.input_tokens += response.usage.input_tokens;
                self.state.usage.output_tokens += response.usage.output_tokens;
                self.state.usage.total_tokens += response.usage.total_tokens;

                self.tracer.record_llm_call(
                    &response.model,
                    response.usage.input_tokens,
                    response.usage.output_tokens,
                    llm_latency,
                );

                // 感知 fallback 切换：记录事件 + 产生通知
                if let Some(event) = &response.fallback_event {
                    self.state.fallback_events.push(event.clone());
                    notices.push(format!(
                        "⚠ 模型切换: {} → {}（{}）",
                        event.from_model, event.to_model, event.to_provider
                    ));
                    tracing::info!(
                        target: "eta.agent",
                        from = %event.from_model,
                        to = %event.to_model,
                        provider = %event.to_provider,
                        "fallback activated"
                    );
                }

                // 有 tool_calls → 执行工具，然后继续循环
                if let Some(tool_calls) = response.tool_calls {
                    if !tool_calls.is_empty() {
                        self.state.messages.push(Message::assistant(
                            response.content.unwrap_or_default().as_str(),
                        ));

                        for tc in &tool_calls {
                            let args: serde_json::Value =
                                serde_json::from_str(&tc.function.arguments)
                                    .unwrap_or(serde_json::json!({}));
                            let ctx = ToolContext {
                                session_id: self.state.session_id.clone(),
                                work_dir: std::env::current_dir()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .to_string(),
                            };

                            let tool_start = Instant::now();
                            let result = self
                                .registry
                                .dispatch(&tc.function.name, args, ctx)
                                .await
                                .unwrap_or_else(|e| format!("Error: {}", e));
                            let tool_latency = tool_start.elapsed().as_millis() as u64;

                            self.tracer.record_tool_call(
                                &tc.function.name,
                                !result.starts_with("Error:"),
                                tool_latency,
                            );

                            self.state
                                .messages
                                .push(Message::tool(eta_core::ToolResult {
                                    tool_call_id: tc.id.clone(),
                                    content: result,
                                }));
                        }
                        // 工具执行完毕，继续循环让 LLM 处理结果
                        continue;
                    }
                }

                // 纯文本回复 → 返回
                if let Some(content) = &response.content {
                    self.state
                        .messages
                        .push(Message::assistant(content.as_str()));
                    self.tracer
                        .record_turn(self.state.turn_count, self.state.messages.len());
                    return Ok(AgentResponse {
                        content: Some(content.clone()),
                        tool_calls: None,
                        usage: self.state.usage.clone(),
                        turn_count: self.state.turn_count,
                        notices,
                    });
                }

                // 空响应，重试
                tracing::warn!("empty response from LLM, retrying");
            }
        }
        .instrument(span)
        .await
    }

    /// 流式对话（支持工具调用循环）
    pub async fn run_conversation_stream(
        &mut self,
        input: &str,
        tx: mpsc::Sender<StreamDelta>,
    ) -> Result<AgentResponse, AgentError> {
        let span = tracing::info_span!(
            "agent_stream",
            session_id = %self.state.session_id,
            turn = %self.state.turn_count
        );
        async {
            // 每轮开始：恢复主模型、重置熔断器
            let mut notices = Vec::new();
            if let Some(n) = self.start_new_turn() {
                notices.push(n);
            }

            self.state.messages.push(Message::user(input));

            loop {
                if self.state.turn_count >= self.config.agent.max_turns {
                    return Err(AgentError::MaxTurnsReached(self.config.agent.max_turns));
                }

                let req = self.build_request().await;
                let llm_start = Instant::now();
                let response = self.llm.stream(&req, tx.clone()).await?;
                let llm_latency = llm_start.elapsed().as_millis() as u64;

                self.state.turn_count += 1;
                self.state.usage.input_tokens += response.usage.input_tokens;
                self.state.usage.output_tokens += response.usage.output_tokens;
                self.state.usage.total_tokens += response.usage.total_tokens;

                self.tracer.record_llm_call(
                    &response.model,
                    response.usage.input_tokens,
                    response.usage.output_tokens,
                    llm_latency,
                );

                // 感知 fallback 切换：记录事件 + 产生通知
                if let Some(event) = &response.fallback_event {
                    self.state.fallback_events.push(event.clone());
                    notices.push(format!(
                        "⚠ 模型切换: {} → {}（{}）",
                        event.from_model, event.to_model, event.to_provider
                    ));
                    tracing::info!(
                        target: "eta.agent",
                        from = %event.from_model,
                        to = %event.to_model,
                        provider = %event.to_provider,
                        "fallback activated"
                    );
                }

                // 有 tool_calls → 执行工具，然后继续循环
                if let Some(tool_calls) = response.tool_calls {
                    if !tool_calls.is_empty() {
                        self.state.messages.push(Message::assistant(
                            response.content.unwrap_or_default().as_str(),
                        ));

                        for tc in &tool_calls {
                            let args: serde_json::Value =
                                serde_json::from_str(&tc.function.arguments)
                                    .unwrap_or(serde_json::json!({}));
                            let ctx = ToolContext {
                                session_id: self.state.session_id.clone(),
                                work_dir: std::env::current_dir()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .to_string(),
                            };

                            let tool_start = Instant::now();
                            let result = self
                                .registry
                                .dispatch(&tc.function.name, args, ctx)
                                .await
                                .unwrap_or_else(|e| format!("Error: {}", e));
                            let tool_latency = tool_start.elapsed().as_millis() as u64;

                            self.tracer.record_tool_call(
                                &tc.function.name,
                                !result.starts_with("Error:"),
                                tool_latency,
                            );

                            let _ = tx
                                .send(StreamDelta::ToolResult(eta_core::ToolResult {
                                    tool_call_id: tc.id.clone(),
                                    content: result.clone(),
                                }))
                                .await;

                            self.state
                                .messages
                                .push(Message::tool(eta_core::ToolResult {
                                    tool_call_id: tc.id.clone(),
                                    content: result,
                                }));
                        }
                        // 工具执行完毕，继续循环让 LLM 处理结果
                        continue;
                    }
                }

                // 纯文本回复 → 返回
                if let Some(content) = &response.content {
                    self.state
                        .messages
                        .push(Message::assistant(content.as_str()));
                    let _ = tx.send(StreamDelta::Done).await;
                    self.tracer
                        .record_turn(self.state.turn_count, self.state.messages.len());
                    return Ok(AgentResponse {
                        content: Some(content.clone()),
                        tool_calls: None,
                        usage: self.state.usage.clone(),
                        turn_count: self.state.turn_count,
                        notices,
                    });
                }

                let _ = tx.send(StreamDelta::Done).await;
                self.tracer
                    .record_turn(self.state.turn_count, self.state.messages.len());
                return Ok(AgentResponse {
                    content: None,
                    tool_calls: None,
                    usage: self.state.usage.clone(),
                    turn_count: self.state.turn_count,
                    notices,
                });
            }
        }
        .instrument(span)
        .await
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use futures_core::future::BoxFuture;
    use eta_core::MessageContent;
    use eta_llm::{CompletionRequest, CompletionResponse, LlmError};
    use eta_tools::RegisteredTool;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 按调用次数返回不同响应的 Mock LLM — 用于测试工具调用循环
    struct ScriptedMockLlm {
        responses: Vec<CompletionResponse>,
        call_count: Arc<AtomicUsize>,
    }

    impl ScriptedMockLlm {
        fn new(responses: Vec<CompletionResponse>) -> Self {
            Self {
                responses,
                call_count: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl LlmClient for ScriptedMockLlm {
        fn complete(
            &self,
            _req: &CompletionRequest,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let idx = self.call_count.fetch_add(1, Ordering::SeqCst);
            let resp = self
                .responses
                .get(idx)
                .cloned()
                .unwrap_or_else(|| self.responses.last().cloned().unwrap());
            Box::pin(async move { Ok(resp) })
        }

        fn stream(
            &self,
            _req: &CompletionRequest,
            tx: mpsc::Sender<StreamDelta>,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let idx = self.call_count.fetch_add(1, Ordering::SeqCst);
            let resp = self
                .responses
                .get(idx)
                .cloned()
                .unwrap_or_else(|| self.responses.last().cloned().unwrap());
            Box::pin(async move {
                if let Some(content) = &resp.content {
                    let _ = tx.send(StreamDelta::Text(content.clone())).await;
                }
                let _ = tx.send(StreamDelta::Done).await;
                Ok(resp)
            })
        }
    }

    /// 单次固定响应的 Mock LLM（用于简单测试）
    struct MockLlm {
        response: CompletionResponse,
    }

    impl MockLlm {
        fn new(content: &str) -> Self {
            Self {
                response: CompletionResponse {
                    content: Some(content.to_string()),
                    tool_calls: None,
                    usage: TokenUsage {
                        input_tokens: 10,
                        output_tokens: 20,
                        total_tokens: 30,
                    },
                    model: "mock".to_string(),
                    fallback_event: None,
                },
            }
        }
    }

    impl LlmClient for MockLlm {
        fn complete(
            &self,
            _req: &CompletionRequest,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let resp = self.response.clone();
            Box::pin(async move { Ok(resp) })
        }

        fn stream(
            &self,
            _req: &CompletionRequest,
            tx: mpsc::Sender<StreamDelta>,
        ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let resp = self.response.clone();
            Box::pin(async move {
                if let Some(content) = &resp.content {
                    let _ = tx.send(StreamDelta::Text(content.clone())).await;
                }
                let _ = tx.send(StreamDelta::Done).await;
                Ok(resp)
            })
        }
    }

    fn make_config() -> Arc<EtaConfig> {
        Arc::new(EtaConfig::default())
    }

    fn make_registry() -> Arc<ToolRegistry> {
        Arc::new(ToolRegistry::new())
    }

    #[tokio::test]
    async fn test_agent_creation() {
        let llm = Box::new(MockLlm::new("Hello!"));
        let config = make_config();
        let registry = make_registry();
        let agent = Agent::new(llm, registry, config, "test-session".into());
        assert_eq!(agent.state().session_id, "test-session");
        assert_eq!(agent.state().turn_count, 0);
    }

    #[tokio::test]
    async fn test_agent_run_conversation() {
        let llm = Box::new(MockLlm::new("Hello, world!"));
        let config = make_config();
        let registry = make_registry();
        let mut agent = Agent::new(llm, registry, config, "test-session".into());

        let response = agent.run_conversation("Hi").await.unwrap();
        assert_eq!(response.content.unwrap(), "Hello, world!");
        assert_eq!(response.turn_count, 1);
        assert_eq!(response.usage.total_tokens, 30);
    }

    #[tokio::test]
    async fn test_agent_conversation_history() {
        let llm = Box::new(MockLlm::new("Hi there!"));
        let config = make_config();
        let registry = make_registry();
        let mut agent = Agent::new(llm, registry, config, "test-session".into());

        let _ = agent.run_conversation("Hello").await.unwrap();
        let _ = agent.run_conversation("How are you?").await.unwrap();

        // 应该有 4 条消息：user + assistant + user + assistant
        assert_eq!(agent.state().messages.len(), 4);
        assert_eq!(agent.state().turn_count, 2);
    }

    #[tokio::test]
    async fn test_agent_max_turns() {
        let llm = Box::new(MockLlm::new("Hello"));
        let mut cfg = EtaConfig::default();
        cfg.agent.max_turns = 2;
        let config = Arc::new(cfg);
        let registry = make_registry();

        let mut agent = Agent::new(llm, registry, config, "test-session".into());
        let _ = agent.run_conversation("Turn 1").await.unwrap();
        let _ = agent.run_conversation("Turn 2").await.unwrap();
        let result = agent.run_conversation("Turn 3").await;
        assert!(matches!(result, Err(AgentError::MaxTurnsReached(2))));
    }

    #[tokio::test]
    async fn test_agent_system_prompt() {
        let llm = Box::new(MockLlm::new("Understood."));
        let mut cfg = EtaConfig::default();
        cfg.agent.system_prompt = Some("You are a helpful assistant.".to_string());
        let config = Arc::new(cfg);
        let registry = make_registry();

        let mut agent = Agent::new(llm, registry, config, "test-session".into());

        // 第一条消息应该是系统提示词
        assert_eq!(agent.state().messages.len(), 1);
        match &agent.state().messages[0].content {
            Some(MessageContent::Text(s)) => assert_eq!(s, "You are a helpful assistant."),
            _ => panic!("expected system prompt"),
        }

        let response = agent.run_conversation("Hello").await.unwrap();
        assert_eq!(response.content.unwrap(), "Understood.");
    }

    #[tokio::test]
    async fn test_agent_stream() {
        let llm = Box::new(MockLlm::new("Streaming response"));
        let config = make_config();
        let registry = make_registry();
        let mut agent = Agent::new(llm, registry, config, "test-session".into());

        let (tx, mut rx) = mpsc::channel(16);
        let response = agent.run_conversation_stream("Hi", tx).await.unwrap();

        // 收集流式消息
        let mut deltas = Vec::new();
        while let Some(delta) = rx.recv().await {
            deltas.push(delta);
        }

        assert_eq!(response.content.unwrap(), "Streaming response");
        assert!(deltas.len() >= 2); // 至少 Text + Done
        assert!(deltas.iter().any(|d| matches!(d, StreamDelta::Done)));
    }

    #[tokio::test]
    async fn test_agent_tool_call_execution() {
        use eta_core::ToolFunction;
        use eta_tools::TerminalBackend;
        use eta_tools::TerminalTool;

        // ScriptedMockLlm: 第 1 次返回 tool_call，第 2 次返回文本
        let llm = Box::new(ScriptedMockLlm::new(vec![
            CompletionResponse {
                content: None,
                tool_calls: Some(vec![ToolCall {
                    id: "call_1".to_string(),
                    r#type: "function".to_string(),
                    function: ToolFunction {
                        name: "terminal".to_string(),
                        arguments: r#"{"command": "echo hello"}"#.to_string(),
                    },
                }]),
                usage: TokenUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    total_tokens: 15,
                },
                model: "mock".to_string(),
                fallback_event: None,
            },
            CompletionResponse {
                content: Some("Command executed successfully: hello".to_string()),
                tool_calls: None,
                usage: TokenUsage {
                    input_tokens: 20,
                    output_tokens: 10,
                    total_tokens: 30,
                },
                model: "mock".to_string(),
                fallback_event: None,
            },
        ]));

        let config = make_config();
        let registry = make_registry();

        // 注册 terminal 工具
        let backend = TerminalBackend::default();
        let tool = TerminalTool::new(backend);
        let schema = eta_core::ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "terminal".to_string(),
                description: "Execute a shell command".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" }
                    },
                    "required": ["command"]
                }),
            },
        };
        let handler = std::sync::Arc::new(tool);
        registry
            .register(RegisteredTool {
                name: "terminal".to_string(),
                description: "Execute a shell command".to_string(),
                schema,
                handler,
            })
            .await;

        let mut agent = Agent::new(llm, registry, config, "test-session".into());
        let response = agent.run_conversation("Run echo hello").await.unwrap();

        // 第 1 轮：LLM 返回 tool_call → 执行 terminal → echo hello
        // 第 2 轮：LLM 返回文本 → 返回给用户
        assert_eq!(
            response.content.unwrap(),
            "Command executed successfully: hello"
        );
        assert_eq!(response.turn_count, 2);

        // 验证消息历史：user + assistant(tool_call) + tool(result) + assistant(text)
        assert_eq!(agent.state().messages.len(), 4);
    }

    #[tokio::test]
    async fn test_agent_tracer_records_metrics() {
        /// 记录所有调用的测试 tracer
        struct RecordingTracer {
            llm_calls: Arc<AtomicUsize>,
            tool_calls: Arc<AtomicUsize>,
            turns: Arc<AtomicUsize>,
        }
        impl AgentTracer for RecordingTracer {
            fn record_llm_call(&self, _: &str, _: u32, _: u32, _: u64) {
                self.llm_calls.fetch_add(1, Ordering::SeqCst);
            }
            fn record_tool_call(&self, _: &str, _: bool, _: u64) {
                self.tool_calls.fetch_add(1, Ordering::SeqCst);
            }
            fn record_turn(&self, _: u32, _: usize) {
                self.turns.fetch_add(1, Ordering::SeqCst);
            }
            fn record_context_compression(&self, _: usize, _: usize) {}
        }

        let llm_calls = Arc::new(AtomicUsize::new(0));
        let tool_calls = Arc::new(AtomicUsize::new(0));
        let turns = Arc::new(AtomicUsize::new(0));
        let tracer = Arc::new(RecordingTracer {
            llm_calls: llm_calls.clone(),
            tool_calls: tool_calls.clone(),
            turns: turns.clone(),
        });

        let llm = Box::new(MockLlm::new("Hello"));
        let config = make_config();
        let registry = make_registry();
        let mut agent = Agent::with_tracer(llm, registry, config, "test".into(), tracer);

        agent.run_conversation("Hi").await.unwrap();

        assert_eq!(llm_calls.load(Ordering::SeqCst), 1, "应记录 1 次 LLM 调用");
        assert_eq!(turns.load(Ordering::SeqCst), 1, "应记录 1 次 turn");
        assert_eq!(tool_calls.load(Ordering::SeqCst), 0, "无工具调用");
    }
}
