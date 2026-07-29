# Eta — 跨供应商上下文回放 & Fallback 改进方案

## 背景

Eta 的 fallback 机制目前存在两个问题：

1. **Bug：fallback 用了主 provider 的模型名** — `OpenAiClient` 的 `complete()` 和 `stream()` 始终使用 `req.model`（来自 `CompletionRequest`），但 fallback 切换后需要用自己的模型名
2. **Agent 不感知 fallback** — fallback 发生在 LLM 层，Agent 不知道发生了切换，无法正确处理上下文

---

## 参考分析：Hermes vs Pi

### Hermes（Python）三层容错

```
凭证池（同一供应商多 API Key 轮换）
  → 主模型 fallback（不同供应商）
  → 辅助任务 fallback（vision/compression 等独立降级）
```

| 设计 | 说明 |
|------|------|
| **按轮次，不按会话** | 每轮用户消息开始时恢复主模型。fallback 只在当前轮生效，下一轮自动切回 |
| **原地替换** | fallback 触发时，在 AIAgent 内部原地替换 model/provider/client，不重建 Agent |
| **上下文保留** | 替换后直接用已有对话历史继续，不丢上下文 |
| **触发条件分级** | 429/503 → 重试耗尽后触发；401/403/404 → 立即触发，不重试 |
| **熔断器** | 防止所有 provider 都失败时的死循环 |
| **单轮最多触发一次** | fallback 也失败就走正常错误处理，不再继续回溯 |

### Pi（TypeScript）多供应商 LLM API

```
多供应商 LLM API（pi-ai）
  → 自动模型目录生成
  → 供应商兼容层（max_tokens vs max_completion_tokens）
  → 跨供应商上下文回放（cross-provider-handoff.test.ts）
```

Pi 侧重**供应商适配层**——不同供应商的 API 格式差异、模型能力探测、自动路由。跨供应商回放能力是它独有的，但 fallback 链本身不是核心焦点。

### 三家对比

| 维度 | Hermes | Pi | Eta 现状 |
|------|--------|----|---------|
| 触发粒度 | 轮次级，每轮恢复主模型 | 请求级 | 无（只有简单重试） |
| 上下文保留 | 原地替换，不丢 | 跨供应商重放 | 上下文在 Agent 层，fallback 不感知 |
| 模型名切换 | 替换时自动切换 | 自动探测 | ❌ bug：fallback 用主模型名 |
| 多级 fallback | 支持列表链 | 单备选 | 支持列表链 |
| 熔断 | 有（防止死循环） | 无 | 无 |
| 触发条件 | 分级（429 重试后 / 401 立即） | 未知 | 有分类但没熔断 |
| 供应商适配 | 内置 ~30+ 供应商 | 自动目录生成 | 仅 OpenAI 兼容 |

---

## 改动方案（四阶段）

### Phase 1：修 Bug — FallbackNode 用自己的模型名

**目标**：`FallbackNode` 调用 `client.complete()` 前，替换 `req.model` 为 fallback 自己的模型名。

**涉及文件**：
- `crates/eta-llm/src/llm.rs`

**改动**：

```rust
// FallbackNode 新增 model 字段
struct FallbackNode {
    client: Box<dyn LlmClient>,
    name: String,
    model: String,           // ← 新增
    retry_on: Vec<String>,
    retry_delay: Duration,
}

// add_fallback 方法接收 model 参数
pub fn add_fallback(
    mut self,
    client: Box<dyn LlmClient>,
    name: impl Into<String>,
    model: String,           // ← 新增参数
    retry_on: Vec<String>,
    retry_delay_secs: u64,
) -> Self { ... }

// complete_with_fallback / stream_with_fallback — 调用前替换模型名
let mut fb_req = req.clone();
fb_req.model = node.model.clone();
match node.client.complete(&fb_req).await { ... }
```

**调用方改动**（`crates/eta-cli/src/repl.rs`）：

```rust
// build_llm_client 中构建 fallback 时传入模型名
let client = OpenAiClient::new(base_url, api_key, model.clone());
chain = chain.add_fallback(
    Box::new(client),
    fb.provider.clone(),
    fb.model.clone(),     // ← 传入 fallback 自己的模型名
    fb.retry_on.clone(),
    fb.retry_delay_seconds,
);
```

**工作量**：半天

---

### Phase 2：Agent 层感知 Fallback

**目标**：Agent 知道 LLM 发生了 fallback 切换，能正确处理上下文和通知用户。

**涉及文件**：
- `crates/eta-llm/src/llm.rs`
- `crates/eta-agent/src/agent.rs`
- `crates/eta-core/src/core.rs`（新增事件类型）

**改动**：

```rust
// core.rs — 新增 FallbackEvent 类型
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FallbackEvent {
    pub from_provider: String,
    pub from_model: String,
    pub to_provider: String,
    pub to_model: String,
    pub reason: String,
}

// llm.rs — CompletionResponse 新增 fallback_event 字段
pub struct CompletionResponse {
    pub content: Option<String>,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub usage: TokenUsage,
    pub model: String,
    pub fallback_event: Option<FallbackEvent>,  // ← 新增
}

// FallbackLlmClient 新增熔断器
pub struct FallbackLlmClient {
    primary: Box<dyn LlmClient>,
    fallbacks: Vec<FallbackNode>,
    fallback_activated_this_turn: bool,  // ← 熔断器
    active_fallback_event: Option<FallbackEvent>,  // ← 当前活跃的 fallback 事件
}
```

**熔断逻辑**：

```rust
async fn complete_with_fallback(&self, req: &CompletionRequest) -> ... {
    // 熔断：当前轮次已触发 fallback，不再尝试
    if self.fallback_activated_this_turn {
        return self.primary.complete(req).await;
    }

    match self.primary.complete(req).await {
        Ok(resp) => Ok(resp),
        Err(primary_err) => {
            // 遍历 fallback 链（同现有逻辑）
            for node in &self.fallbacks {
                // ... 匹配条件 ...
                let mut fb_req = req.clone();
                fb_req.model = node.model.clone();
                match node.client.complete(&fb_req).await {
                    Ok(resp) => {
                        let event = FallbackEvent { ... };
                        self.fallback_activated_this_turn = true;
                        self.active_fallback_event = Some(event.clone());
                        // 将事件附加到响应中
                        let mut resp = resp;
                        resp.fallback_event = Some(event);
                        return Ok(resp);
                    }
                    Err(_) => continue,
                }
            }
            Err(primary_err)
        }
    }
}
```

**Agent 处理**：

```rust
// agent.rs — Agent 处理 fallback 事件
pub async fn run_conversation(&mut self, input: &str) -> ... {
    // ... 构建请求 ...
    let response = self.llm.complete(&req).await?;

    // 检查是否有 fallback 事件
    if let Some(event) = &response.fallback_event {
        self.emit_notice(&format!(
            "⚠ 模型切换: {} → {}",
            event.from_model, event.to_model
        ));
        // 记录到会话状态
        self.state.fallback_events.push(event.clone());
    }

    // ... 继续处理响应 ...
}
```

**工作量**：1-2 天

---

### Phase 3：Hermes 式"按轮次恢复主模型"

**目标**：每轮用户消息开始时，自动恢复主模型。fallback 只在当前轮生效。

**涉及文件**：
- `crates/eta-agent/src/agent.rs`
- `crates/eta-cli/src/repl.rs`

**改动**：

```rust
// agent.rs — Agent 新增按轮次恢复机制
impl Agent {
    /// 开始新轮次：恢复主模型、重置熔断器
    pub fn start_new_turn(&mut self) {
        if self.llm.has_fallback_activated() {
            self.llm.restore_primary();
            self.emit_notice("✓ 已恢复主模型");
        }
        self.llm.reset_turn_state();
    }

    /// 覆盖现有 run_conversation，在每次用户消息前调用 start_new_turn
    pub async fn run_conversation(&mut self, input: &str) -> Result<...> {
        self.start_new_turn();  // ← 每轮开始前恢复
        // ... 现有逻辑 ...
    }
}

// llm.rs — FallbackLlmClient 新增恢复方法
impl FallbackLlmClient {
    pub fn has_fallback_activated(&self) -> bool {
        self.fallback_activated_this_turn
    }

    pub fn restore_primary(&mut self) {
        // 无操作——主 client 始终存在，恢复只是重置熔断器
        self.active_fallback_event = None;
    }

    pub fn reset_turn_state(&mut self) {
        self.fallback_activated_this_turn = false;
    }
}
```

**恢复主模型时的注意事项**：
- Hermes 文档提到：恢复主模型后，prompt cache 会失效，首轮请求按全价计费
- 这是不可避免的成本——为了保持服务可用性而付出的代价

**熔断器减少不必要的重试**：

```rust
// 当主模型在上一轮失败后，如果 fallback 成功，本轮恢复主模型时
// 先发一个轻量探针（如简短 token 请求）检查主模型是否恢复
// 若探针失败，可以跳过本轮的重试直接走 fallback
```

**工作量**：2-3 天

---

### Phase 4（可选）：Pi 式供应商适配层

**目标**：支持非 OpenAI 兼容格式的供应商（Anthropic、Google 等）

**涉及文件**：
- `crates/eta-llm/src/` 新增 `adapters/` 目录

**改动**：

```rust
// 新增 ProviderAdapter trait
pub trait ProviderAdapter: Send + Sync {
    /// 供应商名称
    fn name(&self) -> &str;

    /// 格式化消息到供应商的 API 格式
    fn format_messages(&self, messages: &[Message]) -> Vec<serde_json::Value>;

    /// 格式化系统提示词
    fn format_system_prompt(&self, prompt: &str) -> serde_json::Value;

    /// API 请求中的模型参数字段名（"model" / "model_id" / "model_name"）
    fn model_param_name(&self) -> &str;

    /// max_tokens 参数字段名（"max_tokens" / "max_completion_tokens"）
    fn max_tokens_param(&self) -> &str;

    /// 是否支持 system prompt 作为独立字段
    fn supports_separate_system_prompt(&self) -> bool;

    /// 请求超时（秒）
    fn timeout_secs(&self) -> u64;
}

// 预置适配器
pub struct OpenAIAdapter;     // OpenAI 兼容格式（默认）
pub struct AnthropicAdapter;  // Anthropic Messages API
pub struct GeminiAdapter;    // Google Gemini API
```

**工作量**：3-5 天

---

## 建议优先级

| 阶段 | 内容 | 工作量 | 建议 |
|------|------|--------|------|
| **Phase 1** | 修 bug：fallback 用自己模型名 | 半天 | **立即做** |
| **Phase 2** | Agent 感知 fallback + 熔断器 | 1-2 天 | 第二优先 |
| **Phase 3** | 按轮次恢复主模型 | 2-3 天 | 第三优先 |
| **Phase 4** | 供应商适配层 | 3-5 天 | 后续，当前只有 OpenAI 兼容供应商 |

---

## 附：Eta 当前配置参考

从 `config.yaml` 中提取的 fallback 相关配置：

```yaml
model:
  default: deepseek-v4-flash
  provider: custom
  base_url: https://token.sensenova.cn/v1
  api_key: ${SENSENOVA_API_KEY}

fallback_providers:
  - provider: custom
    base_url: https://token.sensenova.cn/v1
    key_env: SENSENOVA_API_KEY
    model: sensenova-6.7-flash-lite
    retry_on:
      - timeout
      - 429
      - 503
      - 529
    retry_delay_seconds: 3
```

当前 `repl.rs` 的 `build_llm_client` 已经正确解析了 `fallback_providers` 列表，但 `build_client_from_config` 中的 `config.model.api_key` 检查逻辑和 `custom_providers` 查找逻辑需要配合 Phase 1 的改动一起调整。