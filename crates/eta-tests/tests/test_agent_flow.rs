//! 端到端测试：Agent + 工具调用完整流程
//!
//! 验证 eta-agent + eta-tools + eta-core + eta-llm 的跨 crate 协作：
//! ScriptedMockLlm 返回 tool_call → 真实工具执行 → LLM 返回文本 → 验证响应

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use futures_core::future::BoxFuture;
use eta_agent::Agent;
use eta_core::{Message, Role, StreamDelta, TokenUsage, ToolCall, ToolFunction};
use eta_llm::{CompletionRequest, CompletionResponse, LlmClient, LlmError};
use eta_tools::{default_registry, ToolRegistry};
use tokio::sync::mpsc;

/// 按调用次数返回不同响应的 Mock LLM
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

fn make_config() -> Arc<eta_config::EtaConfig> {
    Arc::new(eta_config::EtaConfig::default())
}

#[tokio::test]
async fn test_agent_tool_call_e2e() {
    // LLM 脚本：第 1 次返回 write_file 工具调用，第 2 次返回文本
    let llm = Box::new(ScriptedMockLlm::new(vec![
        CompletionResponse {
            content: None,
            tool_calls: Some(vec![ToolCall {
                id: "call_1".to_string(),
                r#type: "function".to_string(),
                function: ToolFunction {
                    name: "write_file".to_string(),
                    arguments:
                        r#"{"path":"/tmp/eta_e2e_test.txt","content":"e2e test content"}"#
                            .to_string(),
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
            content: Some("File written successfully!".to_string()),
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
    let registry = default_registry().await;

    let mut agent = Agent::new(llm, registry, config, "e2e-session".into());
    let response = agent.run_conversation("Write a test file").await.unwrap();

    // 验证最终响应
    assert_eq!(response.content.unwrap(), "File written successfully!");
    assert_eq!(response.turn_count, 2);

    // 验证文件确实被写入了
    let content = tokio::fs::read_to_string("/tmp/eta_e2e_test.txt")
        .await
        .unwrap();
    assert_eq!(content, "e2e test content");

    // 清理
    let _ = tokio::fs::remove_file("/tmp/eta_e2e_test.txt").await;
}

#[tokio::test]
async fn test_agent_multi_turn_conversation() {
    let llm = Box::new(ScriptedMockLlm::new(vec![
        CompletionResponse {
            content: Some("Hello!".to_string()),
            tool_calls: None,
            usage: TokenUsage {
                input_tokens: 5,
                output_tokens: 5,
                total_tokens: 10,
            },
            model: "mock".to_string(),
            fallback_event: None,
        },
        CompletionResponse {
            content: Some("How can I help?".to_string()),
            tool_calls: None,
            usage: TokenUsage {
                input_tokens: 10,
                output_tokens: 8,
                total_tokens: 18,
            },
            model: "mock".to_string(),
            fallback_event: None,
        },
    ]));

    let config = make_config();
    let registry = Arc::new(ToolRegistry::new());
    let mut agent = Agent::new(llm, registry, config, "multi-turn".into());

    let r1 = agent.run_conversation("Hi").await.unwrap();
    assert_eq!(r1.content.unwrap(), "Hello!");

    let r2 = agent.run_conversation("Help me").await.unwrap();
    assert_eq!(r2.content.unwrap(), "How can I help?");

    // 验证消息历史：system(无) + user + assistant + user + assistant = 4
    assert_eq!(agent.state().messages.len(), 4);
    assert_eq!(agent.state().turn_count, 2);
}

#[tokio::test]
async fn test_agent_streaming_e2e() {
    let llm = Box::new(ScriptedMockLlm::new(vec![CompletionResponse {
        content: Some("Streaming response".to_string()),
        tool_calls: None,
        usage: TokenUsage::default(),
        model: "mock".to_string(),
        fallback_event: None,
    }]));

    let config = make_config();
    let registry = Arc::new(ToolRegistry::new());
    let mut agent = Agent::new(llm, registry, config, "stream-session".into());

    let (tx, mut rx) = mpsc::channel(16);
    let response = agent.run_conversation_stream("Hello", tx).await.unwrap();

    assert_eq!(response.content.unwrap(), "Streaming response");

    let mut deltas = Vec::new();
    while let Some(delta) = rx.recv().await {
        deltas.push(delta);
    }
    assert!(deltas.iter().any(|d| matches!(d, StreamDelta::Text(_))));
    assert!(deltas.iter().any(|d| matches!(d, StreamDelta::Done)));
}

#[tokio::test]
async fn test_agent_max_turns_protection() {
    let llm = Box::new(ScriptedMockLlm::new(vec![CompletionResponse {
        content: Some("reply".to_string()),
        tool_calls: None,
        usage: TokenUsage::default(),
        model: "mock".to_string(),
        fallback_event: None,
    }]));

    let mut cfg = eta_config::EtaConfig::default();
    cfg.agent.max_turns = 1;
    let config = Arc::new(cfg);
    let registry = Arc::new(ToolRegistry::new());

    let mut agent = Agent::new(llm, registry, config, "max-turns".into());
    agent.run_conversation("turn 1").await.unwrap();

    // 第二次应触发 max_turns
    let result = agent.run_conversation("turn 2").await;
    assert!(result.is_err());
}
