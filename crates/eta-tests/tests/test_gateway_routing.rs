//! 端到端测试：Gateway 消息路由 + 会话管理
//!
//! 验证 eta-gateway + eta-agent + eta-llm + eta-tools 的跨 crate 协作：
//! 入站消息 → Gateway 路由到 Agent → 执行对话 → 通过平台适配器回复

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use futures_core::future::BoxFuture;
use eta_core::TokenUsage;
use eta_gateway::{CliAdapter, Gateway, IncomingMessage, PlatformAdapter};
use eta_llm::{CompletionRequest, CompletionResponse, LlmClient, LlmError};
use eta_skills::SkillSet;
use eta_tools::ToolRegistry;
use tokio::sync::mpsc;

struct CountingMockLlm {
    content: String,
    call_count: Arc<AtomicUsize>,
}

impl CountingMockLlm {
    fn new(content: &str) -> Self {
        Self {
            content: content.to_string(),
            call_count: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl LlmClient for CountingMockLlm {
    fn complete(
        &self,
        _req: &CompletionRequest,
    ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        let content = self.content.clone();
        Box::pin(async move {
            Ok(CompletionResponse {
                content: Some(content),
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
        let content = self.content.clone();
        Box::pin(async move {
            let _ = tx
                .send(eta_core::StreamDelta::Text(content.clone()))
                .await;
            let _ = tx.send(eta_core::StreamDelta::Done).await;
            Ok(CompletionResponse {
                content: Some(content),
                tool_calls: None,
                usage: TokenUsage::default(),
                model: "mock".to_string(),
                fallback_event: None,
            })
        })
    }
}

fn make_gateway(content: &str) -> (Gateway, Arc<AtomicUsize>) {
    let config = Arc::new(eta_config::EtaConfig::default());
    let llm: Arc<dyn LlmClient> = Arc::new(CountingMockLlm::new(content));
    let registry = Arc::new(ToolRegistry::new());
    let skills = Arc::new(SkillSet::new());
    let call_count = Arc::new(AtomicUsize::new(0));
    // We can't easily extract the call_count from the Arc<CountingMockLlm>,
    // so let's just create a simpler version
    (Gateway::new(config, llm, registry, skills), call_count)
}

#[tokio::test]
async fn test_gateway_routes_message_to_agent() {
    let (gateway, _) = make_gateway("Gateway reply!");

    let msg = IncomingMessage {
        platform: "test".to_string(),
        session_id: "session-1".to_string(),
        sender: "user".to_string(),
        content: "Hello gateway".to_string(),
        reply_target: "".to_string(),
    };

    let reply = gateway.handle_message(msg).await.unwrap();
    assert_eq!(reply, "Gateway reply!");
    assert_eq!(gateway.session_count().await, 1);
}

#[tokio::test]
async fn test_gateway_session_reuse() {
    let (gateway, _) = make_gateway("Same session reply");

    // 同一 session_id 的两条消息应路由到同一 Agent
    for i in 0..3 {
        let msg = IncomingMessage {
            platform: "test".to_string(),
            session_id: "persistent-session".to_string(),
            sender: "user".to_string(),
            content: format!("Message {}", i),
            reply_target: "".to_string(),
        };
        gateway.handle_message(msg).await.unwrap();
    }

    // 只应创建 1 个会话
    assert_eq!(gateway.session_count().await, 1);
}

#[tokio::test]
async fn test_gateway_multiple_sessions() {
    let (gateway, _) = make_gateway("Multi session reply");

    for i in 0..5 {
        let msg = IncomingMessage {
            platform: "test".to_string(),
            session_id: format!("session-{}", i),
            sender: "user".to_string(),
            content: "Hello".to_string(),
            reply_target: "".to_string(),
        };
        gateway.handle_message(msg).await.unwrap();
    }

    assert_eq!(gateway.session_count().await, 5);
}

#[tokio::test]
async fn test_gateway_cli_adapter_reply() {
    let (gateway, _) = make_gateway("CLI reply via gateway");

    gateway
        .register_adapter("cli", Box::new(CliAdapter::new()))
        .await;

    let msg = IncomingMessage {
        platform: "cli".to_string(),
        session_id: "cli-session".to_string(),
        sender: "user".to_string(),
        content: "Hello from CLI".to_string(),
        reply_target: "".to_string(),
    };

    // handle_and_reply 应成功并通过 CliAdapter 打印
    let result = gateway.handle_and_reply(msg).await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn test_gateway_remove_session() {
    let (gateway, _) = make_gateway("temp session");

    let msg = IncomingMessage {
        platform: "test".to_string(),
        session_id: "temp".to_string(),
        sender: "user".to_string(),
        content: "Hello".to_string(),
        reply_target: "".to_string(),
    };
    gateway.handle_message(msg).await.unwrap();
    assert_eq!(gateway.session_count().await, 1);

    gateway.remove_session("temp").await;
    assert_eq!(gateway.session_count().await, 0);

    // 删除后重新发送应创建新会话
    let msg2 = IncomingMessage {
        platform: "test".to_string(),
        session_id: "temp".to_string(),
        sender: "user".to_string(),
        content: "Hello again".to_string(),
        reply_target: "".to_string(),
    };
    gateway.handle_message(msg2).await.unwrap();
    assert_eq!(gateway.session_count().await, 1);
}

#[tokio::test]
async fn test_gateway_no_adapter_graceful() {
    let (gateway, _) = make_gateway("no adapter reply");

    let msg = IncomingMessage {
        platform: "nonexistent".to_string(),
        session_id: "s1".to_string(),
        sender: "user".to_string(),
        content: "Hello".to_string(),
        reply_target: "".to_string(),
    };

    // 没有注册适配器，handle_and_reply 应仍成功（只是 reply 丢失）
    let result = gateway.handle_and_reply(msg).await;
    assert!(result.is_ok());
}
