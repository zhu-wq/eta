use std::sync::Arc;

// ---------------------------------------------------------------------------
// Agent 追踪器 trait — 所有可观测性数据通过此接口
// ---------------------------------------------------------------------------

/// Agent 可观测性接口。所有 LLM/工具调用的指标都通过此 trait 记录。
///
/// 默认实现 [`TracingTracer`] 将指标输出到 `tracing` 日志。
/// 生产环境可替换为 OpenTelemetry / Prometheus 等实现。
pub trait AgentTracer: Send + Sync {
    fn record_llm_call(&self, model: &str, tokens_in: u32, tokens_out: u32, latency_ms: u64);
    fn record_tool_call(&self, tool: &str, success: bool, latency_ms: u64);
    fn record_turn(&self, turn_count: u32, message_count: usize);
    fn record_context_compression(&self, before: usize, after: usize);
}

// ---------------------------------------------------------------------------
// 默认实现：tracing 日志 + stdout 指标
// ---------------------------------------------------------------------------

pub struct TracingTracer;

impl TracingTracer {
    pub fn new() -> Self {
        Self
    }
}

impl Default for TracingTracer {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentTracer for TracingTracer {
    fn record_llm_call(&self, model: &str, tokens_in: u32, tokens_out: u32, latency_ms: u64) {
        tracing::info!(
            target: "eta.llm",
            model, tokens_in, tokens_out, latency_ms,
            "LLM call completed"
        );
    }

    fn record_tool_call(&self, tool: &str, success: bool, latency_ms: u64) {
        tracing::info!(
            target: "eta.tool",
            tool, success, latency_ms,
            "tool call completed"
        );
    }

    fn record_turn(&self, turn_count: u32, message_count: usize) {
        tracing::info!(
            target: "eta.agent",
            turn_count, message_count,
            "agent turn completed"
        );
    }

    fn record_context_compression(&self, before: usize, after: usize) {
        tracing::info!(
            target: "eta.compression",
            before, after,
            "context compressed"
        );
    }
}

/// 便利构造函数
pub fn default_tracer() -> Arc<dyn AgentTracer> {
    Arc::new(TracingTracer::new())
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tracer_does_not_panic() {
        let tracer = TracingTracer::new();
        // 所有方法应可正常调用且不 panic
        tracer.record_llm_call("deepseek-chat", 100, 50, 1200);
        tracer.record_tool_call("terminal", true, 30);
        tracer.record_turn(1, 4);
        tracer.record_context_compression(10000, 2000);
    }

    #[test]
    fn test_default_tracer_returns_arc() {
        let tracer = default_tracer();
        tracer.record_llm_call("test", 1, 1, 1);
    }
}
