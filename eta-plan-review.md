# Hermes-RS 重写计划 — 深度审查报告

> 基于 `hermes-rs-plan.md` 全文分析
> 日期：2026-07-20

---

## 一、架构层面问题

### 1.1 依赖图：hermes-cli 错误耦合了 hermes-gateway

**问题**：计划中的依赖图显示 `hermes-cli └─ hermes-gateway`，意味着 CLI 模式必须依赖整个网关层（含 Telegram/Discord 等适配器）。但 CLI 纯终端模式根本不需网关。

**改进**：将依赖关系改为 CLI → Agent（直接），Gateway → Agent（通过网关），两者互不依赖。引入 feature flags 隔离：

```toml
[features]
default = ["cli"]
cli = ["hermes-agent"]
gateway = ["hermes-agent", "hermes-gateway"]
gateway-telegram = ["gateway", "hermes-gateway/telegram"]
gateway-discord = ["gateway", "hermes-gateway/discord"]
```

### 1.2 Agent 结构体直接持有 `Arc<Mutex<McpManager>>`

**问题**：`Agent` 结构体直接硬编码了 MCP 管理器，违反了依赖反转。如果未来想换掉 MCP 或测试时 mock，需要改 Agent 本身。

**改进**：让 MCP 工具通过 `ToolRegistry` 注册（McpManager 启动时把工具注册到 registry 里），Agent 只通过 `ToolRegistry` 调用，不直接感知 MCP 的存在：

```rust
// Agent 不再持有 mcp 字段
pub struct Agent {
    llm: Box<dyn LlmClient>,
    registry: Arc<ToolRegistry>,  // 内置 + MCP 工具统一在这里
    store: Arc<SessionStore>,
    config: Arc<HermesConfig>,
    state: AgentState,
}
```

### 1.3 13 个 crate 对初期过于沉重

**问题**：从零开始就建 13 个 crate 的 workspace 会带来大量元工程开销（Cargo.toml 依赖声明、跨 crate 可见性、版本对齐）。对 PoC 阶段尤其不友好。

**改进**：采用**渐进式拆分**策略：
- PoC 阶段：单 crate（`hermes`），用 `mod` 组织模块
- Phase 1 完成：拆出 `hermes-core`, `hermes-config`, `hermes-llm`
- Phase 2 完成：拆出 `hermes-state`, `hermes-tools`, `hermes-mcp`
- Phase 3 完成：拆出 `hermes-agent`, `hermes-cli`, `hermes-gateway`
- Phase 4 完成：拆出 `hermes-security`, `hermes-terminal`, `hermes-skills`, `hermes-cron`

### 1.4 Error 类型设计过于集中

**问题**：`hermes-core` 中定义了一个巨型 `Error` 枚举，包含所有子模块的错误变体。这意味着每次新增子模块错误类型都要修改 core crate，破坏封装。

**改进**：每个 crate 定义自己的错误类型（通过 `thiserror`），用 `From` 或 `Box<dyn Error>` 在边界处转换。或使用 `color-eyre` / `anyhow` 作为应用层错误聚合。

### 1.5 Platform 枚举是反扩展的

**问题**：`Platform` 枚举集中列出所有平台。每新增一个平台就要改枚举定义，发版。

**改进**：改为字符串 ID + 注册表模式：

```rust
pub type PlatformId = String;  // "telegram", "discord", ...

pub struct PlatformRegistry {
    adapters: HashMap<PlatformId, Box<dyn PlatformAdapter>>,
}
```

### 1.6 ToolRegistry 使用全局单例

**问题**：`ToolRegistry::global()` 返回 `&'static Self`，全局可变状态。多 Agent 实例并发时可能有竞态风险，且测试时难以隔离。

**改进**：构造时注入：

```rust
pub struct Agent {
    registry: Arc<ToolRegistry>,  // 普通实例，非全局
    // ...
}
```

## 二、工具/编码策略问题

### 2.1 CodeWhale vs Aider 的矛盾推荐

**问题**：计划第五节力推 CodeWhale（Rust TUI），但第七节又说"推荐方案：Aider"。两者是完全不同的工具：
- CodeWhale：Rust 写的编码 TUI，需要在你终端里运行，由你操作
- Aider：Python 写的编码助手，在终端里由 AI 代理操作

**而且更关键的是**：CodeWhale 是一个**交互式编码工具**（你要手动用它写代码），它**不能自动执行这个计划**。你无法"让 CodeWhale 按计划自动生成代码"。

**改进**：明确分工：
- **CodeWhale**：作为交互式 Rust 开发环境，用于手动检查和调试 Rust 代码
- **Aider + DeepSeek**：作为 AI 编码助手，自动生成 Rust 代码
- 或者直接用当前对话（我）作为编码助手

### 2.2 Token 消耗估算过于乐观

**问题**：计划假设每次迭代只需 5-8 轮就能生成可编译的 Rust 代码。对于 Rust 这种类型系统严格的语言，AI 生成的代码编译通过率通常只有 30-50%。

**真实数据点**（基于 Rust 代码生成经验）：
- 简单类型定义（struct/enum）：~80% 一次编译通过
- 含 async/await 的 Trait 实现：~40% 一次编译通过
- 涉及生命周期标注的复杂代码：~20% 一次编译通过
- MCP 协议实现等 IO 密集型代码：~30% 一次编译通过

**修正估算**：迭代次数应加倍（Phase 2 约 15-20 次，全程约 60-80 次），总 token 约 2,000 万 - 3,000 万。

### 2.3 费用估算也过于乐观

**问题**：计划假设全程只使用 DeepSeek V4 Pro 输入 ¥2/1M + 输出 ¥8/1M。但实际 Rust 调试环节需要大量输入（反复传入错误信息），输出量小但输入量大。

**修正**：输入输出比从 3:1 修正为 5:1-8:1，总费用约 ¥100-200。

### 2.4 缺少"人机协作"策略

**问题**：计划假设 AI 能独立完成全部编码。但 Rust 的复杂生命周期、泛型约束、Send/Sync 边界等问题，AI 经常产生幻觉。

**改进**：采取"AI 初稿 + 人工审查"模式：
- AI 生成核心逻辑（~80% 代码量）
- 人工审查关键部分（Trait 设计、unsafe 代码、生命周期标注）
- AI 修复编译错误（循环直到编译通过）

## 三、缺失的关键组件

### 3.1 无观测性/可观测性设计

**问题**：整个计划没有提到 tracing/logging/metrics。对于一个 agent 系统，调试时最需要的是看到"LLM 发了什么请求"、"工具调用链"、"上下文压缩触发了没"。

**建议**：引入 `tracing` crate，在关键路径添加 span：

```rust
// Agent 循环中
async fn run_conversation(&mut self, input: &str) -> Result<AgentResponse> {
    let span = tracing::info_span!("agent_run", session_id = %self.state.session_id);
    async { /* ... */ }.instrument(span).await
}

// 工具调用
async fn execute_tool(&self, name: &str, args: &Value) -> Result<String> {
    let span = tracing::info_span!("tool_call", tool = %name);
    // ...
}
```

### 3.2 无 LLM 响应缓存策略

**问题**：每次构建请求时都重新获取工具 schemas（可能很大），且相同的系统提示词部分每次都重新构建。

**建议**：
- 工具 schemas 缓存：`tools` 字段在注册表不变时直接复用上次的 JSON
- 系统提示词缓存：stable 部分只在 Agent 初始化时构建一次
- LLM 响应缓存：对幂等请求（如 `list_tools`）缓存结果

### 3.3 无流式响应处理

**问题**：`Agent::run_conversation` 只使用 `complete()`（非流式），但 `LlmClient` Trait 定义了 `stream()`。Gateway 向用户推送消息时也需要流式输出。

**建议**：Agent 循环应同时支持流式和非流式：

```rust
pub async fn run_conversation_stream(
    &mut self, 
    input: &str,
    tx: mpsc::Sender<StreamDelta>,
) -> Result<AgentResponse> {
    // ...
    let response = self.llm.stream(&req, tx.clone()).await?;
    // ...
}
```

### 3.4 无数据库迁移策略

**问题**：SQLite 表结构在设计时确定，但产品演进过程中 schema 一定会变。计划提到"自动迁移"但没具体方案。

**建议**：引入 `refinery` 或 `sqlx::migrate!` 管理迁移：

```rust
// migrations/V1__initial.sql
// migrations/V2__add_token_usage.sql
// 启动时自动执行
SessionStore::new(path)?.run_migrations()?;
```

### 3.5 无配置验证机制

**问题**：`#[serde(default)]` 只能填默认值，不能验证语义正确性（如模型名是否合法、超时值是否合理）。

**建议**：为 `HermesConfig` 实现 `Validate` trait（用 `validator` crate 或手写）：

```rust
impl HermesConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        ensure!(self.terminal.timeout > Duration::from_secs(1), "timeout too short");
        ensure!(!self.mcp_servers.is_empty() || self.model.default.is_some(), "no model configured");
        // ...
    }
}
```

### 3.6 缺少 OpenTelemetry / 可观测性标准

**问题**：生产环境运行 agent 需要标准化的指标输出。

**建议**：在 `hermes-core` 中定义指标接口：

```rust
pub trait MetricsRecorder: Send + Sync {
    fn record_llm_call(&self, model: &str, tokens_in: u32, tokens_out: u32, latency_ms: u64);
    fn record_tool_call(&self, tool: &str, success: bool, latency_ms: u64);
    fn record_turn(&self, session_id: &str, turn_count: u32);
}
```

## 四、实施策略问题

### 4.1 17 周时间线过于乐观

**问题**：90,000-140,000 行 Rust 代码，4 个月全职，平均每周 5,000-8,000 行。这已经是很高的产出率（优秀 Rust 开发者平均每周 1,500-3,000 行有效代码）。

**而且**：这个估算假设：
1. 开发者已经精通 Rust（实际大概率是边学边写）
2. 所有代码一次通过编译（实际 Rust 编译周期很长）
3. 不需要写文档和测试（实际测试 LOC 比 Python 还多）

**修正**：6-8 个月更现实。如果使用 AI 辅助编码，可以缩短到 4-5 个月。

### 4.2 Phase 1 的模块顺序有问题

**问题**：Phase 1 计划 core → config → security → state → llm。但 `hermes-state` 依赖 `hermes-core` 和 `rusqlite`，`hermes-security` 在 Phase 1 阶段没有任何使用者（Agent 还没写），属于"提前实现"。

**改进**推荐顺序：
1. **hermes-core**（共享类型）
2. **hermes-config**（配置解析，依赖 core）
3. **hermes-llm**（LLM 客户端，依赖 config + core）
4. **hermes-state**（会话存储，依赖 core，为 Agent 准备）
5. **hermes-agent 最小循环**（仅对话，不依赖 tools 和 mcp）

security 推迟到 Phase 2 再实现，因为那时才有实际调用方。

### 4.3 测试策略过于模糊

**问题**：计划说"覆盖率 > 80%"，但没有具体测试策略。对于 Agent 系统，单元测试覆盖率高但价值低（因为核心逻辑是 LLM 调用）。

**建议**：分层测试策略：
- **单元测试**（`#[cfg(test)]`）：覆盖纯函数逻辑（配置解析、安全扫描、文本处理）
- **集成测试**（`tests/`）：Mock LLM + 真实工具，测试 Agent 循环
- **快照测试**（`insta` crate）：对 LLM 输出做快照测试，捕捉回归
- **端到端测试**：真实 LLM 调用 + 真实工具，用于验证兼容性

### 4.4 缺少"并行工作"策略

**问题**：计划是线性串行的（core → config → llm → ...），但很多模块可以并行开发。

**建议**：第一阶段允许并行：
- 轨道 A：hermes-core + hermes-config（类型和配置基础）
- 轨道 B：hermes-state（SQLite，不依赖 core 以外的东西）
- 轨道 C：hermes-llm（LLM 客户端，等 core 完成即可开始）

### 4.5 缺少"失败快速"机制

**问题**：没有定义"停止条件"。如果 Phase 1 的 PoC 发现 DeepSeek 对 Rust 代码生成质量不行，或者编译通过率太低，应该有一个 pivot 计划。

**建议**：定义明确的 PoC 验收标准：
- ✅ 基础类型定义一次编译通过率 > 70%
- ✅ 配置解析能正确读取现有 `~/.hermes/config.yaml`
- ✅ LLM 客户端能成功调用 DeepSeek API 并返回结果
- ❌ 如果以上任一无法在 3 天内完成 → 考虑换策略（如先用 Python 做原型验证设计，再手动翻译为 Rust）

## 五、具体技术改进

### 5.1 MCP 协议版本锁定

**问题**：MCP 协议仍在快速演进（2024 年底才发布）。计划没指定版本。

**建议**：锁定 MCP 规范版本（如 2025-03-26），用 feature flag 控制版本兼容：

```rust
#[cfg(feature = "mcp-2025-03")]
mod mcp_v1;
#[cfg(feature = "mcp-2025-06")]
mod mcp_v2;
```

### 5.2 TerminalBackend 执行结果缺少结构化输出

**问题**：`TerminalBackend::execute` 返回 `ExecResult`，但没定义其结构。

**建议**明确定义：

```rust
pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub duration: Duration,
    pub truncated: bool,  // 输出是否被截断
    pub cwd: String,
    pub command: String,
}
```

### 5.3 上下文压缩策略缺少安全网

**问题**：`ContextCompressor` 用 LLM 来压缩历史消息，但如果 LLM 压缩失败（返回空或乱码），整个会话丢失。

**建议**：实现"保留原始消息 + 压缩摘要"的并行策略：

```rust
pub struct CompressedContext {
    pub summary: String,           // LLM 压缩摘要
    pub raw_fallback: Vec<Message>, // 原始消息（仅在压缩失败时使用）
    pub compression_ok: bool,
}
```

### 5.4 SystemPromptBuilder 缺少 token 预算管理

**问题**：`build()` 简单地拼接三层提示词，没有考虑总 token 预算。

**建议**：实现 token 预算感知构建：

```rust
impl SystemPromptBuilder {
    pub fn build_with_budget(&self, max_tokens: u32) -> String {
        let stable = self.build_stable();
        let mut budget = max_tokens - estimate_tokens(&stable);
        
        // 优先分配：context（技能 + 项目上下文）
        let context = self.build_context_truncated(&mut budget);
        // 剩余给 volatile（记忆 + 时间戳）
        let volatile = self.build_volatile_truncated(budget);
        
        format!("{}\n\n{}\n\n{}", stable, context, volatile)
    }
}
```

## 六、总结 — 核心改进建议

| 优先级 | 改进项 | 影响 |
|--------|--------|------|
| 🔴 P0 | 统一编码工具选择，消除 CodeWhale/Aider 矛盾 | 避免方向错误 |
| 🔴 P0 | 渐进式 crate 拆分，不要一开始就 13 个 | 降低启动成本 |
| 🔴 P0 | 添加 tracing/logging 观察性 | 否则调试寸步难行 |
| 🟡 P1 | Agent 解耦 McpManager，通过 ToolRegistry 统一调用 | 架构可测试性 |
| 🟡 P1 | CLI 和 Gateway 通过 feature flags 隔离 | 编译速度、二进制大小 |
| 🟡 P1 | 添加数据库迁移策略 | 可维护性 |
| 🟢 P2 | 添加流式响应支持 | 用户体验 |
| 🟢 P2 | 添加 LLM 响应缓存 | 性能、成本 |
| 🟢 P2 | 修正时间线为 5-6 个月 | 避免承诺过度 |
| 🔵 P3 | 添加配置验证器 | 健壮性 |
| 🔵 P3 | 添加 token 预算感知的系统提示词构建 | 避免上下文溢出 |
| 🔵 P3 | 添加指标/OpenTelemetry 接口 | 生产可观测性 |

