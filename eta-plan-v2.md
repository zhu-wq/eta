# Hermes Agent Rust 重写 — 执行计划 v2

> 基于 v1 计划审查后的修正版
> 编码工具：CodeWhale（统一，不再推荐 Aider）
> 驱动模型：DeepSeek V4 Pro
> 目标：兼容现有 SKILL.md + MCP 协议 + ~/.hermes/config.yaml

---

## 一、核心架构修正

### 1.1 修正后的依赖关系图

```
hermes-cli
  └─ hermes-agent ── [feature-gated: "gateway"]
       ├─ hermes-llm ──── hermes-config ──── hermes-core
       ├─ hermes-tools ── hermes-terminal
       │    └─ (MCP 工具通过 ToolRegistry 注册，Agent 不感知)
       └─ hermes-skills
  └─ hermes-gateway (feature-gated, 可选)
  └─ hermes-cron (feature-gated, 可选)
```

**关键变化**：
- CLI 直接依赖 Agent，不依赖 Gateway
- Gateway 通过 feature flag 可选编译
- MCP 工具注册到 ToolRegistry，Agent 不持有 McpManager
- hermes-security 内联到各模块，不作为独立 crate（Phase 1）
- hermes-state 推迟到 Phase 2（Agent 需要时才实现）

### 1.2 渐进式 crate 拆分（非一次性 13 个）

```
Phase 1 (PoC): 单 crate "hermes" + mod 组织
Phase 2:       hermes-core, hermes-config, hermes-llm
Phase 3:       hermes-agent, hermes-tools, hermes-cli
Phase 4:       按需拆出 hermes-gateway, hermes-mcp, hermes-state, hermes-cron
```

### 1.3 Agent 结构体（修正版）

```rust
// Agent 不持有 McpManager，所有工具通过 ToolRegistry 统一调度
pub struct Agent {
    llm: Box<dyn LlmClient>,
    registry: Arc<ToolRegistry>,   // 内置工具 + MCP 工具统一注册
    store: Option<Arc<SessionStore>>,  // 可选，CLI 模式可不依赖
    config: Arc<HermesConfig>,
    tracer: Arc<dyn AgentTracer>,    // 可观测性
    state: AgentState,
}
```

### 1.4 Feature flags 设计

```toml
[features]
default = ["cli"]
cli = ["dep:clap", "dep:rustyline"]
gateway = ["dep:tokio", "dep:reqwest"]
gateway-telegram = ["gateway"]
gateway-discord = ["gateway"]
mcp = ["dep:tokio", "dep:reqwest"]
state = ["dep:rusqlite"]
cron = ["dep:cron"]
full = ["cli", "gateway-telegram", "gateway-discord", "mcp", "state", "cron"]
```

---

## 二、阶段化实施计划（修正版）

### Phase 0: 环境搭建 + PoC（3 天）

**目标**：验证 CodeWhale + DeepSeek V4 Pro 对 Rust 代码生成的质量

| 天 | 任务 | 检查点 |
|----|------|--------|
| Day 1 | 安装 CodeWhale，配置 DeepSeek V4 Pro | `codewhale --version` 正常 |
| Day 1 | 创建 hermes-rs 仓库，单 crate 结构 | `cargo init` + `cargo build` 通过 |
| Day 2 | 用 CodeWhale 生成 core 类型定义 + 编译 | `cargo build` 通过 |
| Day 3 | 用 CodeWhale 生成 config 解析 + 读取现有 ~/.hermes/config.yaml | 配置正确解析 |

**验收标准**：
- ✅ CodeWhale 能正常调用 DeepSeek V4 Pro
- ✅ 基础类型定义一次编译通过率 > 70%
- ✅ 配置解析能正确读取现有 `~/.hermes/config.yaml`
- ❌ 以上任一不通过 → 换模型（Claude Sonnet 4 或 GPT-4o）重试 PoC

### Phase 1: 核心运行时（3-4 周）

**目标**：可运行的 Agent 对话循环（CLI 模式，无工具，无持久化）

**单 crate 结构（`src/` 下用 mod 组织）**：

```
src/
├── main.rs           # CLI 入口
├── core.rs           # 共享类型（Message, Role, ToolCall, Error）
├── config.rs         # 配置解析 + 验证
├── llm.rs            # LLM 客户端（OpenAI 兼容 + SSE 流式）
├── agent.rs          # 核心 Agent 循环
├── tools.rs          # 工具注册表（最小：仅 terminal_tool）
├── terminal.rs       # 本地命令执行
├── prompt.rs         # 系统提示词构建
├── tracing.rs        # 日志/观测性初始化
└── repl.rs           # 交互式 REPL
```

| 周 | 模块 | 产出 | 代码行估算 |
|----|------|------|-----------|
| 第1周 | core + config + tracing | 共享类型、YAML 配置、tracing 初始化 | ~800 |
| 第2周 | llm + terminal | OpenAI 兼容客户端 + SSE 流式 + 命令执行 | ~1,500 |
| 第3周 | agent 核心循环 | 对话编排、系统提示词、工具调用循环 | ~2,000 |
| 第4周 | repl + 集成测试 | 交互式 CLI、Phase 1 集成测试 | ~1,000 |

**里程碑**：`hermes chat` 能进行对话，能执行 `read_file` 等基本工具

**总代码量**：~5,300 行

### Phase 2: 工具 + 技能 + MCP（4-5 周）

**目标**：拆出独立 crate，支持技能系统、MCP 工具、SQLite 持久化

**首次拆分**：`hermes-core`, `hermes-config`, `hermes-llm` 独立 crate

```
crates/
├── hermes-core/        # 共享类型（独立，零依赖 or 仅 serde）
├── hermes-config/      # 配置解析（依赖 hermes-core）
├── hermes-llm/         # LLM 客户端（依赖 hermes-core, hermes-config）
├── hermes-agent/       # Agent 循环（依赖上述所有）
├── hermes-tools/       # 工具注册表（依赖 hermes-core, hermes-terminal）
├── hermes-terminal/    # 命令执行（依赖 hermes-core）
├── hermes-skills/      # SKILL.md 解析（依赖 hermes-core）
├── hermes-mcp/         # MCP 协议（依赖 hermes-core, hermes-config）
├── hermes-state/       # SQLite 会话（依赖 hermes-core）
└── hermes-cli/         # CLI 入口（依赖 hermes-agent）
```

| 周 | 模块 | 产出 | 代码行估算 |
|----|------|------|-----------|
| 第5周 | crate 拆分 + 工程重构 | 9 个独立 crate 编译通过 | ~500（重构） |
| 第5周 | hermes-skills | SKILL.md 解析、YAML frontmatter、技能加载 | ~1,000 |
| 第6周 | hermes-tools（核心 6 个） | file_tools, web_tools, memory_tool, skills_tool, clarify_tool, terminal_tool | ~3,000 |
| 第7周 | hermes-mcp | JSON-RPC 2.0、stdio/HTTP 传输、工具动态注册 | ~2,500 |
| 第8周 | hermes-state | SQLite 会话存储、FTS5 全文搜索、schema 迁移 | ~1,500 |
| 第8周 | Agent 集成 | 技能注入、MCP 工具注册、会话持久化 | ~1,000 |

**里程碑**：`hermes -s my_skill chat` 加载技能，`hermes mcp add` 连接 MCP 服务器

**总代码量**：~9,500 行（累计 ~14,800）

### Phase 3: 网关 + 多平台 + 定时任务（4-5 周）

**目标**：支持多消息平台、定时任务调度

| 周 | 模块 | 产出 | 代码行估算 |
|----|------|------|-----------|
| 第9周 | hermes-gateway | 消息路由、会话管理、Agent 工厂 | ~3,000 |
| 第10周 | 平台适配器 x3 | Telegram（teloxide）、Discord（serenity）、CLI | ~4,000 |
| 第11周 | hermes-cron | cron 表达式解析、定时调度、Agent 任务 | ~2,000 |
| 第12周 | 集成 + 压力测试 | 多平台端到端测试、性能基准 | ~2,000 |

**里程碑**：Telegram 和 Discord 上能运行完整对话

**累计代码量**：~25,800 行

### Phase 4: 完善 + 更多工具 + 测试（5-6 周）

**目标**：功能完整，覆盖面达到 Python 版本的 80%

| 周 | 模块 | 产出 |
|----|------|------|
| 第13-14周 | 扩展工具集 | 浏览器、视觉、图像生成、computer_use |
| 第15周 | 更多平台适配器 | WhatsApp、Slack、Matrix |
| 第16周 | 上下文压缩 | LLM 驱动的历史摘要、token 预算管理 |
| 第17-18周 | 测试 + 文档 | 集成测试套件、API 文档、用户手册 |

**累计代码量**：~40,000-50,000 行（精简版，非 90,000-140,000）

### 总计：~18 周（4.5 个月）

---

## 三、CodeWhale 使用策略

### 3.1 为什么只用 CodeWhale（不用 Aider）

CodeWhale 是 Rust 原生的编码 TUI，与 Hermes-RS 共享 Rust 生态。
Aider 是 Python 写的，增加了一层依赖。

**使用方式**：
```bash
# 安装
npm install -g codewhale

# 配置 DeepSeek V4 Pro
export DEEPSEEK_API_KEY=sk-xxx
codewhale auth set --provider deepseek

# 交互式开发
cd /path/to/hermes-rs
codewhale

# 或脚本模式执行特定任务
codewhale exec "在 src/core.rs 中定义 Message 结构体，包含 role、content、tool_calls 字段"
```

### 3.2 CodeWhale 的关键能力利用

| 功能 | 用途 |
|------|------|
| MCP 双向支持 | 直接用 CodeWhale 连接 MCP 服务器调试 |
| 技能系统 | CodeWhale 的 Skills 与 Hermes 的 SKILL.md 互通 |
| Git 快照 `/restore` | 每次 AI 生成后自动快照，失败时回滚 |
| Fleet 多 worker | 并行处理多个模块的生成任务 |
| Workflow 流水线 | 将 Phase 2 的 9 个 crate 规划为可恢复的 lanes |

### 3.3 CodeWhale 模式选择

```
简单任务（单个结构体/函数）:
  codewhale exec "..."

复杂任务（跨多个文件）:
  codewhale   # 进入 TUI 交互模式

批量任务生成:
  codewhale exec --plan phase1_plan.json  # 多步骤流水线
```

### 3.4 修正后的 Token 估算

| 阶段 | 输入 Token | 输出 Token | 迭代次数 | 总 Token |
|------|-----------|-----------|---------|---------|
| Phase 0: PoC | 10,000 | 5,000 | 3-5 | 45,000-75,000 |
| Phase 1: 核心 | 80,000 | 40,000 | 8-12 | 960,000-1,440,000 |
| Phase 2: 工具+技能 | 200,000 | 100,000 | 12-18 | 3,600,000-5,400,000 |
| Phase 3: 网关 | 150,000 | 80,000 | 10-15 | 2,300,000-3,450,000 |
| Phase 4: 完善 | 100,000 | 120,000 | 10-15 | 2,200,000-3,300,000 |
| 编译修复 + 调试 | 250,000 | 100,000 | 20-30 | 7,000,000-10,500,000 |
| **合计** | **790,000** | **445,000** | **63-95** | **~16,000,000-24,000,000** |

**费用**（DeepSeek V4 Pro 官方定价 ¥2 输入 / ¥8 输出）：
- 输入：790k × ¥2/1M = ¥1.58
- 输出：445k × ¥8/1M = ¥3.56
- 迭代/调试：16M-24M token × 加权平均 ¥3/1M = ¥48-72
- **总计约 ¥60-100（$8-14）**

---

## 四、各模块详细设计（修正版）

### 4.1 hermes-core（共享类型层）

**变化**：不再包含巨型 Error 枚举，改为轻量基础类型

```rust
// 核心消息类型
pub struct Message {
    pub role: Role,
    pub content: MessageContent,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
    pub name: Option<String>,
}

pub enum Role { System, User, Assistant, Tool }

// 工具调用
pub struct ToolCall {
    pub id: String,
    pub r#type: String,
    pub function: ToolFunction,
}

// 流式 Delta
pub enum StreamDelta {
    Text(String),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
    Done,
}

// 轻型错误（仅 core 自身的）
#[derive(thiserror::Error, Debug)]
pub enum CoreError {
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}
```

**依赖**：serde, serde_json, thiserror

### 4.2 hermes-config（配置解析层）

**新增**：配置验证 + 环境变量引用解析

```rust
pub struct HermesConfig {
    pub model: ModelConfig,
    pub agent: AgentConfig,
    pub terminal: TerminalConfig,
    pub compression: CompressionConfig,
    pub display: DisplayConfig,
    pub memory: MemoryConfig,
    pub security: SecurityConfig,
    pub delegation: DelegationConfig,
    pub checkpoints: CheckpointsConfig,
    pub mcp_servers: HashMap<String, McpServerConfig>,
    pub cron: CronConfig,
    pub curator: CuratorConfig,
    pub custom_providers: HashMap<String, CustomProviderConfig>,
}

impl HermesConfig {
    /// 验证配置语义正确性
    pub fn validate(&self) -> Result<(), Vec<ConfigError>> {
        let mut errors = Vec::new();
        if self.terminal.timeout < Duration::from_secs(1) {
            errors.push(ConfigError::InvalidValue("terminal.timeout", "must be >= 1s"));
        }
        if self.model.default.is_empty() && self.mcp_servers.is_empty() {
            errors.push(ConfigError::MissingField("model.default or mcp_servers"));
        }
        // ...
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }
}
```

### 4.3 hermes-llm（LLM 客户端层）

**新增**：流式支持 + 可观测性 + 响应缓存

```rust
#[async_trait]
pub trait LlmClient: Send + Sync {
    async fn complete(&self, req: &CompletionRequest) -> Result<CompletionResponse, LlmError>;
    async fn stream(
        &self, 
        req: &CompletionRequest, 
        tx: mpsc::Sender<StreamDelta>,
    ) -> Result<CompletionResponse, LlmError>;
}

// 内置客户端
pub struct OpenAiClient {
    base_url: String,
    api_key: String,
    client: reqwest::Client,
    tracer: Arc<dyn AgentTracer>,  // 可观测性
}

// 缓存层（可选，通过 feature flag 启用）
#[cfg(feature = "cache")]
pub struct CachedLlmClient {
    inner: Box<dyn LlmClient>,
    cache: HashMap<String, CompletionResponse>,
}
```

### 4.4 hermes-agent（核心 Agent 循环层）

**修正**：不持有 McpManager，支持流式输出

```rust
pub struct Agent {
    llm: Box<dyn LlmClient>,
    registry: Arc<ToolRegistry>,
    store: Option<Arc<SessionStore>>,
    config: Arc<HermesConfig>,
    tracer: Arc<dyn AgentTracer>,
    state: AgentState,
}

impl Agent {
    pub async fn run_conversation(
        &mut self,
        input: &str,
    ) -> Result<AgentResponse, AgentError> {
        let span = tracing::info_span!("agent_run", session_id = %self.state.session_id);
        async {
            self.state.messages.push(Message::user(input));
            
            loop {
                let req = self.build_request().instrument(tracing::info_span!("build_request")).await?;
                
                let response = self.llm.complete(&req)
                    .instrument(tracing::info_span!("llm_complete"))
                    .await?;
                
                self.tracer.record_llm_call(&req.model, response.usage.input_tokens, response.usage.output_tokens);
                
                if !response.tool_calls.is_empty() {
                    self.state.messages.push(Message::assistant(response));
                    for tool_call in &response.tool_calls {
                        let result = self.execute_tool(tool_call)
                            .instrument(tracing::info_span!("tool_exec", tool = %tool_call.function.name))
                            .await?;
                        self.state.messages.push(Message::tool(result));
                    }
                    continue;
                }
                
                self.state.messages.push(Message::assistant(response));
                return Ok(AgentResponse { content: response.content });
            }
        }.instrument(span).await
    }
    
    // 流式版本
    pub async fn run_conversation_stream(
        &mut self,
        input: &str,
        tx: mpsc::Sender<StreamDelta>,
    ) -> Result<AgentResponse, AgentError> {
        // 同上，但使用 llm.stream() 并通过 tx 发送 delta
    }
}
```

### 4.5 hermes-tools（工具注册表）

**修正**：MCP 工具通过注册表统一调度，Agent 不感知

```rust
pub struct ToolRegistry {
    tools: RwLock<HashMap<String, RegisteredTool>>,
}

impl ToolRegistry {
    pub fn new() -> Self;
    pub fn register(&self, tool: RegisteredTool);
    pub fn dispatch(&self, name: &str, args: Value, ctx: &ToolContext) -> Result<String>;
    pub fn get_schemas(&self, toolsets: &[String]) -> Vec<ToolSchema>;
    
    /// 批量注册 MCP 工具（由 McpManager 调用）
    pub fn register_mcp_tools(&self, server: &str, tools: Vec<McpTool>) {
        for tool in tools {
            let name = format!("mcp__{}__{}", server, tool.name);
            self.register(RegisteredTool {
                name,
                handler: Box::new(McpToolHandler { server: server.to_string(), tool }),
                ..,
            });
        }
    }
}
```

### 4.6 hermes-mcp（MCP 协议客户端）

**修正**：MCP 工具注册到 ToolRegistry 而非 Agent 直接持有

```rust
pub struct McpManager {
    servers: HashMap<String, McpClient>,
    registry: Arc<ToolRegistry>,  // 注册到外部 registry
}

impl McpManager {
    pub async fn load_from_config(
        config: &HashMap<String, McpServerConfig>,
        registry: Arc<ToolRegistry>,
    ) -> Result<Self> {
        let mut mgr = Self { servers: HashMap::new(), registry };
        for (name, cfg) in config {
            mgr.add_server(name, cfg).await?;
        }
        Ok(mgr)
    }
    
    pub async fn add_server(&mut self, name: &str, config: &McpServerConfig) -> Result<()> {
        let client = McpClient::connect(config).await?;
        let tools = client.list_tools().await?;
        // 自动注册到 ToolRegistry
        self.registry.register_mcp_tools(name, tools);
        self.servers.insert(name.to_string(), client);
        Ok(())
    }
}
```

### 4.7 hermes-state（会话存储）

**新增**：数据库迁移支持

```rust
pub struct SessionStore {
    conn: rusqlite::Connection,
}

impl SessionStore {
    pub fn new(path: &Path) -> Result<Self> {
        let conn = rusqlite::Connection::open(path)?;
        let store = Self { conn };
        store.run_migrations()?;
        Ok(store)
    }
    
    fn run_migrations(&self) -> Result<()> {
        // 用 refinery 或手写版本号迁移
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS _migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );"
        )?;
        // 按版本顺序执行迁移
        Ok(())
    }
}
```

### 4.8 可观测性层（新增）

```rust
/// Agent 追踪器 trait — 所有可观测性数据通过此接口
pub trait AgentTracer: Send + Sync {
    fn record_llm_call(&self, model: &str, tokens_in: u32, tokens_out: u32, latency_ms: u64);
    fn record_tool_call(&self, tool: &str, success: bool, latency_ms: u64);
    fn record_turn(&self, turn_count: u32, message_count: usize);
    fn record_context_compression(&self, before: usize, after: usize);
}

/// 默认实现：tracing 日志 + stdout 指标
pub struct TracingTracer;

impl AgentTracer for TracingTracer {
    fn record_llm_call(&self, model: &str, tokens_in: u32, tokens_out: u32, latency_ms: u64) {
        tracing::info!(
            target: "hermes.llm",
            model, tokens_in, tokens_out, latency_ms,
            "LLM call completed"
        );
    }
    // ...
}
```

---

## 五、质量控制策略

### 5.1 测试金字塔

```
         ╱╲
        ╱  ╲          E2E 测试（真实 LLM 调用）
       ╱    ╲         ── 每个 Phase 完成时运行，CI 每日
      ╱──────╲
     ╱        ╲      集成测试（Mock LLM + 真实工具）
    ╱          ╲      ── 每个模块完成时运行，CI 每次提交
   ╱────────────╲
  ╱              ╲   单元测试（纯函数逻辑）
 ╱                ╲   ── 每次提交运行，覆盖率 > 80%
╱──────────────────╲
```

### 5.2 测试工具

```bash
# 单元测试
cargo test --lib

# 集成测试（mock LLM）
cargo test --test integration -- --nocapture

# 快照测试（insta 捕捉 LLM 输出变化）
cargo insta review

# 端到端（需要 DEEPSEEK_API_KEY）
cargo test --test e2e -- --ignored --nocapture
```

### 5.3 编译检查 CI

```yaml
# .github/workflows/ci.yml
steps:
  - run: cargo check --workspace
  - run: cargo clippy --workspace -- -D warnings
  - run: cargo fmt -- --check
  - run: cargo test --workspace
  - run: cargo audit  # 安全依赖检查
```

### 5.4 回滚策略（CodeWhale 原生支持）

```bash
# 每次 CodeWhale 生成后自动创建 git 快照
# 如果编译失败，回滚
codewhale exec "修复编译错误"  # 在已有代码上修改
# 或
git checkout -- . && codewhale exec "重新生成"  # 完全回滚后重试
```

---

## 六、风险矩阵（修正版）

| 风险 | 概率 | 影响 | 缓解措施 |
|------|------|------|---------|
| DeepSeek V4 Pro 对 Rust 代码生成质量差 | 中 | 高 | Phase 0 PoC 验证；备选模型：Claude Sonnet 4、GPT-4o |
| Rust 编译周期长拖慢迭代 | 高 | 中 | 用 `cargo check` 代替 `cargo build`；`sccache` 缓存编译产物 |
| CodeWhale 对复杂 Rust 项目支持不够 | 中 | 中 | 关键 Trait 定义手动编写，CodeWhale 只生成实现 |
| MCP 协议版本不兼容 | 中 | 高 | 锁定 MCP 规范版本，用 feature flag 控制 |
| 上下文压缩导致信息丢失 | 中 | 高 | 保留原始消息作为 fallback |
| 时间超出预期 | 高 | 中 | 每个 Phase 独立可交付；Phase 1 完成即有可用产品 |

---

## 七、项目结构

```
hermes-rs/
├── Cargo.toml                    # workspace 根（Phase 2 开始多 crate）
├── Phase 1 (单 crate):
│   ├── src/
│   │   ├── main.rs
│   │   ├── core.rs
│   │   ├── config.rs
│   │   ├── llm.rs
│   │   ├── agent.rs
│   │   ├── tools.rs
│   │   ├── terminal.rs
│   │   ├── prompt.rs
│   │   ├── tracing.rs
│   │   └── repl.rs
│   └── tests/
│       └── integration.rs
├── Phase 2+ (多 crate):
│   ├── crates/
│   │   ├── hermes-core/
│   │   ├── hermes-config/
│   │   ├── hermes-llm/
│   │   ├── hermes-agent/
│   │   ├── hermes-tools/
│   │   ├── hermes-terminal/
│   │   ├── hermes-skills/
│   │   ├── hermes-mcp/
│   │   ├── hermes-state/
│   │   └── hermes-cli/
│   ├── tests/                    # 集成测试
│   └── scripts/                  # 构建/测试脚本
├── docs/
│   ├── ARCHITECTURE.md
│   └── MIGRATION_GUIDE.md
└── README.md
```

---

## 八、Phase 1 执行清单（立即开始）

### 第1步：环境搭建

```bash
# 安装 CodeWhale
npm install -g codewhale

# 配置 DeepSeek
export DEEPSEEK_API_KEY=sk-xxx
codewhale auth set --provider deepseek

# 创建项目
cd /Users/zwq/agent-ws
cargo init hermes-rs
cd hermes-rs
```

### 第2步：生成 core.rs

```bash
codewhale exec "
在 src/core.rs 中定义以下类型，使用 serde 序列化：
1. enum Role { System, User, Assistant, Tool }
2. struct Message { role: Role, content: MessageContent, tool_calls: Vec<ToolCall>, ... }
3. struct ToolCall { id: String, r#type: String, function: ToolFunction }
4. struct ToolFunction { name: String, arguments: String }
5. enum MessageContent { Text(String), Refusal(String), ... }
6. enum StreamDelta { Text(String), ToolCall(ToolCall), ToolResult(ToolResult), Done }
要求：所有类型实现 Serialize + Deserialize，Message 实现 Debug + Clone
"
```

### 第3步：生成 config.rs

```bash
codewhale exec "
在 src/config.rs 中实现配置解析：
1. 定义 HermesConfig 结构体，包含 model, agent, terminal 等配置
2. 使用 serde_yaml 从 ~/.hermes/config.yaml 读取
3. 支持环境变量引用 \${VAR_NAME}
4. 实现 ConfigLoader { load(), load_with_overrides(), load_env() }
5. 实现 HermesConfig::validate() 验证配置语义
"
```

### 第4步：验证

```bash
cargo check
cargo clippy
cargo test
```

### 第5步：继续后续模块

按 Phase 1 计划逐周推进：llm → agent → terminal → tools → repl

---

## 九、总结

v2 计划修正了 v1 的以下核心问题：

| 问题 | v1 | v2 |
|------|-----|-----|
| 编码工具矛盾 | 同时推荐 CodeWhale 和 Aider | 统一 CodeWhale |
| crate 拆分 | 一开始 13 个 | 渐进式：单 crate → 多 crate |
| 依赖图 | CLI 依赖 Gateway | feature flags 隔离 |
| Agent 耦合 McpManager | 硬编码持有 | 通过 ToolRegistry 注册 |
| 缺少观测性 | 无 | tracing + AgentTracer trait |
| 缺少流式 | 仅 complete() | complete() + stream() 双支持 |
| 缺少迁移 | 无 | 版本号迁移 |
| 缺少配置验证 | 仅 serde(default) | validate() 方法 |
| 时间线 | 17 周（4 个月） | 18 周（4.5 个月） |
| Token 估算 | 1,200-1,700 万 | 1,600-2,400 万 |
| Security 位置 | Phase 1 独立 crate | 推迟到 Phase 2+，内联 |

**立即开始：Phase 0 PoC（3 天）→ Phase 1（4 周）→ 之后逐阶段交付**
