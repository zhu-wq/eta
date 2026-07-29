//! 端到端测试：上下文压缩集成
//!
//! 验证 eta-agent(compression) + eta-llm + eta-core 的跨 crate 协作：
//! 生成大量消息 → 判断需要压缩 → LLM 生成摘要 → 验证压缩结果

use futures_core::future::BoxFuture;
use eta_agent::compression::{CompressedContext, CompressionConfig, ContextCompressor};
use eta_core::{Message, Role, TokenUsage};
use eta_llm::{CompletionRequest, CompletionResponse, LlmClient, LlmError};
use tokio::sync::mpsc;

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
                model: "summary-mock".to_string(),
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

struct FailLlm;

impl LlmClient for FailLlm {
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
                Message::user(format!("User question number {} about topic {}", i, i % 5))
            } else {
                Message::assistant(format!("Assistant answer {} with detailed explanation", i))
            }
        })
        .collect()
}

#[tokio::test]
async fn test_compression_reduces_message_count() {
    let compressor = ContextCompressor::with_defaults();
    let messages = make_messages(60);
    let llm = SummaryMock {
        summary: "Summary: User asked about topics 0-4, assistant provided explanations."
            .to_string(),
    };

    let result = compressor
        .compress(&messages, &llm, "test-model")
        .await
        .unwrap();

    assert!(result.compression_ok);
    assert!(!result.summary.is_empty());
    assert_eq!(result.before_count, 60);
    // first_n(3) + summary(1) + last_n(20) = 24
    assert_eq!(result.after_count, 24);
    assert!(result.after_count < result.before_count);
}

#[tokio::test]
async fn test_compression_preserves_recent_messages() {
    let compressor = ContextCompressor::with_defaults();
    let messages = make_messages(50);
    let llm = SummaryMock {
        summary: "Summary text".to_string(),
    };

    let compressed = compressor.compress(&messages, &llm, "test").await.unwrap();
    let result = compressor.apply_compression(&messages, &compressed);

    // 最后一条消息应保留
    let last_original = messages.last().unwrap();
    let last_compressed = result.last().unwrap();
    assert_eq!(
        last_original.content.as_ref().unwrap().as_str(),
        last_compressed.content.as_ref().unwrap().as_str()
    );
}

#[tokio::test]
async fn test_compression_fallback_on_llm_failure() {
    let compressor = ContextCompressor::with_defaults();
    let messages = make_messages(50);
    let llm = FailLlm;

    let result = compressor.compress(&messages, &llm, "test").await.unwrap();

    assert!(!result.compression_ok);
    assert_eq!(result.after_count, 50); // 未压缩，返回原始消息数

    // apply_compression 应返回原始消息
    let applied = compressor.apply_compression(&messages, &result);
    assert_eq!(applied.len(), 50);
}

#[tokio::test]
async fn test_compression_not_triggered_for_short_history() {
    let compressor = ContextCompressor::with_defaults();
    let messages = make_messages(10); // 少于 protect_first + protect_last
    let llm = SummaryMock {
        summary: "should not be used".to_string(),
    };

    let result = compressor.compress(&messages, &llm, "test").await.unwrap();
    assert!(!result.compression_ok);
    assert_eq!(result.after_count, 10);
}

#[tokio::test]
async fn test_should_compress_threshold() {
    let compressor = ContextCompressor::with_defaults();
    let short = make_messages(10);
    let long = make_messages(200);

    // 短历史不需要压缩
    assert!(!compressor.should_compress(&short, 8000));

    // 长历史需要压缩（200 条消息估算 token 远超 50% 阈值）
    assert!(compressor.should_compress(&long, 2000));
}

#[tokio::test]
async fn test_compression_summary_injected_between_protected() {
    let config = CompressionConfig {
        protect_first_n: 2,
        protect_last_n: 3,
        ..Default::default()
    };
    let compressor = ContextCompressor::new(config);
    let messages = make_messages(30);
    let llm = SummaryMock {
        summary: "INJECTED_SUMMARY".to_string(),
    };

    let compressed = compressor.compress(&messages, &llm, "test").await.unwrap();
    let result = compressor.apply_compression(&messages, &compressed);

    // first_n(2) + summary(1) + last_n(3) = 6
    assert_eq!(result.len(), 6);

    // 第 3 条（index 2）应该是摘要
    let summary_msg = &result[2];
    assert!(summary_msg
        .content
        .as_ref()
        .unwrap()
        .as_str()
        .contains("INJECTED_SUMMARY"));
}

#[tokio::test]
async fn test_compression_empty_summary_fallback() {
    let compressor = ContextCompressor::with_defaults();
    let messages = make_messages(50);
    let llm = SummaryMock {
        summary: String::new(), // 空摘要
    };

    let result = compressor.compress(&messages, &llm, "test").await.unwrap();
    assert!(!result.compression_ok);
}
