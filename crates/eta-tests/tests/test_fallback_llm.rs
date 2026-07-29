//! 端到端测试：Fallback LLM 客户端重试/切换
//!
//! 验证 eta-llm 的 FallbackLlmClient 跨 provider 重试逻辑

use futures_core::future::BoxFuture;
use eta_core::TokenUsage;
use eta_core::{Message, StreamDelta};
use eta_llm::{CompletionRequest, CompletionResponse, FallbackLlmClient, LlmClient, LlmError};
use tokio::sync::mpsc;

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
                model: "ok".to_string(),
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
                model: "ok".to_string(),
                fallback_event: None,
            })
        })
    }
}

struct FailMock {
    code: String,
}

impl LlmClient for FailMock {
    fn complete(
        &self,
        _req: &CompletionRequest,
    ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
        let code = self.code.clone();
        Box::pin(async move {
            Err(LlmError::Api {
                code,
                message: "mock failure".to_string(),
            })
        })
    }

    fn stream(
        &self,
        _req: &CompletionRequest,
        _tx: mpsc::Sender<StreamDelta>,
    ) -> BoxFuture<'_, Result<CompletionResponse, LlmError>> {
        let code = self.code.clone();
        Box::pin(async move {
            Err(LlmError::Api {
                code,
                message: "mock failure".to_string(),
            })
        })
    }
}

fn make_req() -> CompletionRequest {
    CompletionRequest {
        model: "test".to_string(),
        messages: vec![Message::user("hello")],
        temperature: None,
        max_tokens: None,
        tools: None,
        stream: false,
    }
}

#[tokio::test]
async fn test_primary_succeeds_no_fallback() {
    let client = FallbackLlmClient::single(Box::new(OkMock {
        content: "primary ok".to_string(),
    }));
    let resp = client.complete(&make_req()).await.unwrap();
    assert_eq!(resp.content.unwrap(), "primary ok");
}

#[tokio::test]
async fn test_fallback_on_429() {
    let client = FallbackLlmClient::new(Box::new(FailMock {
        code: "429".to_string(),
    }))
    .add_fallback(
        Box::new(OkMock {
            content: "fallback ok".to_string(),
        }),
        "fallback-provider",
        "fb-model".to_string(),
        vec!["429".to_string()],
        0,
    );

    let resp = client.complete(&make_req()).await.unwrap();
    assert_eq!(resp.content.unwrap(), "fallback ok");
}

#[tokio::test]
async fn test_fallback_on_503() {
    let client = FallbackLlmClient::new(Box::new(FailMock {
        code: "503".to_string(),
    }))
    .add_fallback(
        Box::new(OkMock {
            content: "503 fallback".to_string(),
        }),
        "fb",
        "fb-model".to_string(),
        vec!["503".to_string()],
        0,
    );

    let resp = client.complete(&make_req()).await.unwrap();
    assert_eq!(resp.content.unwrap(), "503 fallback");
}

#[tokio::test]
async fn test_no_fallback_when_error_not_matched() {
    let client = FallbackLlmClient::new(Box::new(FailMock {
        code: "429".to_string(),
    }))
    .add_fallback(
        Box::new(OkMock {
            content: "should not reach".to_string(),
        }),
        "fb",
        "fb-model".to_string(),
        vec!["503".to_string()], // 只匹配 503，不匹配 429
        0,
    );

    let result = client.complete(&make_req()).await;
    assert!(
        result.is_err(),
        "should not switch to fallback on unmatched error"
    );
}

#[tokio::test]
async fn test_empty_retry_on_always_switches() {
    let client = FallbackLlmClient::new(Box::new(FailMock {
        code: "500".to_string(),
    }))
    .add_fallback(
        Box::new(OkMock {
            content: "always switch".to_string(),
        }),
        "fb",
        "fb-model".to_string(),
        vec![], // 空表示总是切换
        0,
    );

    let resp = client.complete(&make_req()).await.unwrap();
    assert_eq!(resp.content.unwrap(), "always switch");
}

#[tokio::test]
async fn test_all_failures_return_primary_error() {
    let client = FallbackLlmClient::new(Box::new(FailMock {
        code: "429".to_string(),
    }))
    .add_fallback(
        Box::new(FailMock {
            code: "503".to_string(),
        }),
        "fb1",
        "fb-model".to_string(),
        vec!["429".to_string()],
        0,
    )
    .add_fallback(
        Box::new(FailMock {
            code: "500".to_string(),
        }),
        "fb2",
        "fb-model".to_string(),
        vec!["429".to_string(), "503".to_string()],
        0,
    );

    let result = client.complete(&make_req()).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn test_fallback_chain_three_providers() {
    // 主 → 429 → fb1 → 503 → fb2 → 成功
    let client = FallbackLlmClient::new(Box::new(FailMock {
        code: "429".to_string(),
    }))
    .add_fallback(
        Box::new(FailMock {
            code: "503".to_string(),
        }),
        "fb1",
        "fb-model".to_string(),
        vec!["429".to_string()],
        0,
    )
    .add_fallback(
        Box::new(OkMock {
            content: "third provider ok".to_string(),
        }),
        "fb2",
        "fb-model".to_string(),
        vec!["429".to_string(), "503".to_string()],
        0,
    );

    let resp = client.complete(&make_req()).await.unwrap();
    assert_eq!(resp.content.unwrap(), "third provider ok");
}

#[tokio::test]
async fn test_fallback_stream() {
    let client = FallbackLlmClient::new(Box::new(FailMock {
        code: "429".to_string(),
    }))
    .add_fallback(
        Box::new(OkMock {
            content: "stream fallback".to_string(),
        }),
        "fb",
        "fb-model".to_string(),
        vec!["429".to_string()],
        0,
    );

    let (tx, mut rx) = mpsc::channel(16);
    let resp = client.stream(&make_req(), tx).await.unwrap();
    assert_eq!(resp.content.unwrap(), "stream fallback");

    let mut got_text = false;
    while let Some(delta) = rx.recv().await {
        if matches!(delta, StreamDelta::Text(_)) {
            got_text = true;
        }
    }
    assert!(got_text);
}
