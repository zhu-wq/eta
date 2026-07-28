# Eta-RS API 文档

> 版本：0.1.0
> 生成日期：2026-07-28

本文档覆盖 Eta-RS 全部 11 个 crate 的公开 API。

---

## 目录

1. [eta-core](#eta-core)
2. [eta-config](#eta-config)
3. [eta-llm](#eta-llm)
4. [eta-skills](#eta-skills)
5. [eta-tools](#eta-tools)
6. [eta-agent](#eta-agent)
7. [eta-state](#eta-state)
8. [eta-mcp](#eta-mcp)
9. [eta-gateway](#eta-gateway)
10. [eta-cli](#eta-cli)

---

## eta-core

核心共享类型层，被所有其他 crate 依赖。

### Message

```rust
pub struct Message {
    pub role: Role,
    pub content: Option<MessageContent>,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub tool_call_id: Option<String>,
    pub name: Option<String>,
}
```

构造方法：
- `Message::system(content)` — 系统消息
- `Message::user(content)` — 用户消息
- `Message::assistant(content)` — 助手消息
- `Message::tool(result: ToolResult)` — 工具结果消息

### Role

```rust
pub enum Role { System, User, Assistant, Tool }
```

### MessageContent

```rust
pub enum MessageContent {
    Text(String),
    Refusal(String),
}
```

- `as_str()` → `&str` — 获取文本内容
- 实现 `From<String>` 和 `From<&str>`

### ToolCall / ToolFunction / ToolResult

```rust
pub struct ToolCall {
    pub id: String,
    pub r#type: String,      // 固定 "function"
    pub function: ToolFunction,
}

pub struct ToolFunction {
    pub name: String,
    pub arguments: String,   // JSON 字符串
}

pub struct ToolResult {
    pub tool_call_id: String,
    pub content: String,
}
```

### StreamDelta

```rust
pub enum StreamDelta {
    Text(String),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
    Done,
}
```

### TokenUsage

```rust
pub struct TokenUsage {
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub total_tokens: u32,
}
```

实现 `Default`（全零）。

### ToolSchema / ToolFunctionSchema

```rust
pub struct ToolSchema {
    pub r#type: String,             // "function"
    pub function: ToolFunctionSchema,
}

pub struct ToolFunctionSchema {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,  // JSON Schema
}
```

### AgentTracer trait

```rust
pub trait AgentTracer: Send + Sync {
    fn record_llm_call(&self, model: &str, tokens_in: u32, tokens_out: u32, latency_ms: u64);
    fn record_tool_call(&self, tool: &str, success: bool, latency_ms: u64);
    fn record_turn(&self, turn_count: u32, message_count: usize);
    fn record_context_compression(&self, before: usize, after: usize);
}
```

### TracingTracer

默认实现，将指标输出到 `tracing` 日志。

- `TracingTracer::new()` → `Self`
- `default_tracer()` → `Arc<dyn AgentTracer>`

---

## eta-config

配置解析层，依赖 eta-core。

### EtaConfig

```rust
pub struct EtaConfig {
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
    pub fallback_providers: Vec<FallbackProviderConfig>,
    pub skills: SkillsConfig,
    pub feishu: Option<FeishuConfig>,
}
```

主要方法：
- `validate()` → `Result<(), Vec<ConfigError>>` — 验证配置语义
- `merge(other: EtaConfig)` — 合并覆盖配置

### ModelConfig

```rust
pub struct ModelConfig {
    pub provider: String,        // "deepseek" / "custom" / ...
    pub default: String,         // 模型名，如 "deepseek-chat"
    pub temperature: Option<f64>,
    pub max_tokens: Option<u32>,
    pub base_url: Option<String>,
    pub api_key: Option<String>, // 支持 ${ENV_VAR} 引用
}
```

### AgentConfig

```rust
pub struct AgentConfig {
    pub max_turns: u32,                   // 默认 50
    pub max_tool_calls_per_turn: Option<u32>,
    pub system_prompt: Option<String>,
}
```

### McpServerConfig

```rust
pub struct McpServerConfig {
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub transport: McpTransportType,  // Stdio | Http
}
```

### FallbackProviderConfig

```rust
pub struct FallbackProviderConfig {
    pub provider: String,
    pub base_url: String,
    pub key_env: Option<String>,
    pub api_key: Option<String>,
    pub model: String,
    pub retry_on: Vec<String>,          // ["429", "503", "timeout", ...]
    pub retry_delay_seconds: u64,
}
```

### FeishuConfig

```rust
pub struct FeishuConfig {
    pub app_id: String,
    pub app_secret: String,
    pub verification_token: String,
    pub encrypt_key: Option<String>,
    pub webhook_port: u16,             // 默认 9806
    pub api_base: String,              // 默认 "https://open.feishu.cn/open-apis"
}
```

### SkillsConfig

```rust
pub struct SkillsConfig {
    pub external_dirs: Vec<String>,
    pub template_vars: bool,
}
```

### CronConfig / CronJobConfig

```rust
pub struct CronConfig {
    pub enabled: bool,
    pub jobs: Vec<CronJobConfig>,
}

pub struct CronJobConfig {
    pub name: String,
    pub schedule: String,     // cron 表达式，6 段：秒 分 时 日 月 周
    pub prompt: String,
    pub skills: Vec<String>,
    pub enabled: bool,
}
```

### ConfigLoader

```rust
pub struct ConfigLoader { /* ... */ }

impl ConfigLoader {
    pub fn new() -> Self;                              // 默认从 ~/.eta/ 加载
    pub fn with_home(home: PathBuf) -> Self;
    pub fn with_profile(self, profile: String) -> Self;
    pub fn load(&self) -> Result<EtaConfig, ConfigError>;
    pub fn load_with_overrides(&self, project_dir: &Path) -> Result<EtaConfig, ConfigError>;
}
```

### ConfigError

```rust
pub enum ConfigError {
    Io { path: String, source: std::io::Error },
    Parse { path: String, source: serde_yaml::Error },
    InvalidValue { field: String, message: String },
    MissingField(String),
    MissingEnvVar(String),
}
```

---

## eta-llm

LLM 客户端层，依赖 eta-core。

### LlmClient trait

```rust
pub trait LlmClient: Send + Sync {
    fn complete(&self, req: &CompletionRequest)
        -> BoxFuture<'_, Result<CompletionResponse, LlmError>>;
    fn stream(&self, req: &CompletionRequest, tx: mpsc::Sender<StreamDelta>)
        -> BoxFuture<'_, Result<CompletionResponse, LlmError>>;
}
```

### CompletionRequest / CompletionResponse

```rust
pub struct CompletionRequest {
    pub model: String,
    pub messages: Vec<Message>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<u32>,
    pub tools: Option<Vec<ToolSchema>>,
    pub stream: bool,
}

pub struct CompletionResponse {
    pub content: Option<String>,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub usage: TokenUsage,
    pub model: String,
}
```

### OpenAiClient

OpenAI 兼容客户端（DeepSeek/SenseNova 等均兼容）。

```rust
pub struct OpenAiClient { /* ... */ }

impl OpenAiClient {
    pub fn new(base_url: String, api_key: String, model: String) -> Self;
    pub fn from_env() -> Result<Self, LlmError>;
    // 从 DEEPSEEK_API_KEY / LLM_API_KEY / SENSENOVA_API_KEY 读取
    // 从 LLM_BASE_URL / LLM_MODEL 读取（有默认值）
}
```

### FallbackLlmClient

多 provider 重试/切换链。

```rust
pub struct FallbackLlmClient { /* ... */ }

impl FallbackLlmClient {
    pub fn single(primary: Box<dyn LlmClient>) -> Self;           // 无 fallback
    pub fn new(primary: Box<dyn LlmClient>) -> Self;
    pub fn add_fallback(self, client: Box<dyn LlmClient>,
        name: impl Into<String>,
        retry_on: Vec<String>,       // ["429","503","timeout"]，空=总是切换
        retry_delay_secs: u64) -> Self;
    pub fn has_fallbacks(&self) -> bool;
}
```

### LlmError

```rust
pub enum LlmError {
    Http(reqwest::Error),
    Api { code: String, message: String },
    Stream(String),
    Serde(serde_json::Error),
    MissingApiKey,
}
```

---

## eta-skills

SKILL.md 解析与技能加载，依赖 eta-core。

### Skill

```rust
pub struct Skill {
    pub name: String,
    pub description: String,
    pub version: Option<String>,
    pub allowed_tools: Vec<String>,
    pub disabled: bool,
    pub agent_created: bool,
    pub body: String,              // markdown 正文
    pub source_path: PathBuf,
    pub dir: PathBuf,              // 技能目录（定位 scripts/references/assets）
}
```

方法：
- `summary()` → `String` — 索引摘要（`- **name**: description (v1.0)`）
- `full_content()` → `String` — 完整内容（`# Skill: name\n\n> desc\n\nbody`）
- `resource_path(sub: &str)` → `PathBuf` — 获取资源子目录路径
- `has_scripts()` / `has_references()` → `bool`

### SkillLoader

```rust
pub struct SkillLoader { /* ... */ }

impl SkillLoader {
    pub fn new() -> Self;
    pub fn add_dir(&mut self, dir: impl Into<PathBuf>) -> &mut Self;
    pub fn load_all(&self) -> Vec<Skill>;           // 自动过滤 disabled
    pub fn load_from_dir(&self, dir: &Path) -> Result<Vec<Skill>, SkillError>;
    pub fn parse_skill_file(&self, path: &Path) -> Result<Skill, SkillError>;
}
```

支持两种目录布局：
1. 目录下直接有 `SKILL.md`
2. 目录下有多个子目录，每个含 `SKILL.md`

### SkillSet

```rust
pub struct SkillSet { /* ... */ }

impl SkillSet {
    pub fn new() -> Self;
    pub fn from_skills(skills: Vec<Skill>) -> Self;
    pub fn from_loader(loader: &SkillLoader) -> Self;
    pub fn skills(&self) -> &[Skill];
    pub fn get(&self, name: &str) -> Option<&Skill>;
    pub fn is_empty(&self) -> bool;
    pub fn len(&self) -> usize;
    pub fn index_summary(&self) -> String;          // 技能索引摘要
    pub fn full_content_for(&self, name: &str) -> Option<String>;
}
```

### SKILL.md 格式

```yaml
---
name: my-skill                    # 必填
description: What this skill does # 必填
version: 1.0.0                    # 可选
allowed-tools:                    # 可选（YAML 用连字符）
  - Read
  - Bash
disable: false                    # 可选，true 则不加载
agent_created: false              # 可选
---
# Markdown 正文

技能指令内容...
```

### SkillError

```rust
pub enum SkillError {
    Io { path: String, source: std::io::Error },
    Frontmatter { path: String, source: serde_yaml::Error },
    NoFrontmatter { path: String },
    MissingField { path: String, field: String },
}
```

---

## eta-tools

工具注册表与内置工具，依赖 eta-core、eta-skills。

### ToolRegistry

```rust
pub struct ToolRegistry { /* ... */ }

impl ToolRegistry {
    pub fn new() -> Self;
    pub async fn register(&self, tool: RegisteredTool);
    pub async fn dispatch(&self, name: &str, args: Value, ctx: ToolContext)
        -> Result<String, ToolError>;
    pub async fn get_schemas(&self) -> Vec<ToolSchema>;
}
```

### ToolHandler trait

```rust
pub trait ToolHandler: Send + Sync {
    fn execute(&self, args: serde_json::Value, ctx: ToolContext)
        -> BoxFuture<'_, Result<String, ToolError>>;
}
```

### ToolContext

```rust
pub struct ToolContext {
    pub session_id: String,
    pub work_dir: String,
}
```

### RegisteredTool

```rust
pub struct RegisteredTool {
    pub name: String,
    pub description: String,
    pub schema: ToolSchema,
    pub handler: Arc<dyn ToolHandler>,
}
```

### 内置工具

| 工具名 | 结构体 | 功能 |
|--------|--------|------|
| `terminal` | `TerminalTool` | 执行 shell 命令（async + 超时） |
| `read_file` | `FileReadTool` | 读取本地文件（100KB 限制） |
| `write_file` | `FileWriteTool` | 写入文件（自动创建父目录） |
| `web_fetch` | `WebFetchTool` | 抓取 URL 内容（30s 超时 + 100KB 截断） |
| `memory` | `MemoryTool` | 会话记忆 save/read/list/delete |
| `clarify` | `ClarifyTool` | 向用户提问澄清 |
| `list_skills` | `SkillsTool` | 列出/查询可用技能 |

### 便利函数

```rust
pub async fn default_registry() -> Arc<ToolRegistry>;
// 注册 terminal + read_file + write_file + web_fetch + memory + clarify

pub async fn default_registry_with_skills(skills: Arc<SkillSet>) -> Arc<ToolRegistry>;
// 上述 + list_skills（仅当 skills 非空时）
```

### TerminalBackend

```rust
pub struct TerminalBackend { /* ... */ }

impl TerminalBackend {
    pub fn new(timeout_secs: u64, max_output_bytes: usize) -> Self;
    pub async fn execute(&self, command: &str) -> Result<ExecResult, TerminalError>;
}

pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub duration: Duration,
    pub truncated: bool,
    pub command: String,
}
```

### ToolError

```rust
pub enum ToolError {
    NotFound(String),
    Execution(String),
    InvalidArgs(String),
}
```

---

## eta-agent

Agent 核心循环 + 系统提示词 + 上下文压缩。

### Agent

```rust
pub struct Agent { /* ... */ }

impl Agent {
    pub fn new(
        llm: Box<dyn LlmClient>,
        registry: Arc<ToolRegistry>,
        config: Arc<EtaConfig>,
        session_id: String,
    ) -> Self;

    pub fn with_tracer(
        llm: Box<dyn LlmClient>,
        registry: Arc<ToolRegistry>,
        config: Arc<EtaConfig>,
        session_id: String,
        tracer: Arc<dyn AgentTracer>,
    ) -> Self;

    pub fn state(&self) -> &AgentState;

    pub async fn run_conversation(&mut self, input: &str)
        -> Result<AgentResponse, AgentError>;

    pub async fn run_conversation_stream(
        &mut self, input: &str, tx: mpsc::Sender<StreamDelta>
    ) -> Result<AgentResponse, AgentError>;
}
```

### AgentState / AgentResponse

```rust
pub struct AgentState {
    pub session_id: String,
    pub messages: Vec<Message>,
    pub turn_count: u32,
    pub usage: TokenUsage,
}

pub struct AgentResponse {
    pub content: Option<String>,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub usage: TokenUsage,
    pub turn_count: u32,
}
```

### AgentError

```rust
pub enum AgentError {
    Llm(LlmError),
    ToolExecution(String),
    MaxTurnsReached(u32),
    Internal(String),
}
```

### SystemPromptBuilder

三层系统提示词构建器。

```rust
pub struct SystemPromptBuilder { /* ... */ }

impl SystemPromptBuilder {
    pub fn new() -> Self;
    pub fn stable(self, content: impl Into<String>) -> Self;     // 身份/约束层
    pub fn context(self, content: impl Into<String>) -> Self;    // 上下文层
    pub fn volatile(self, content: impl Into<String>) -> Self;   // 易变层
    pub fn with_skills(self, skills: &SkillSet) -> Self;         // 注入技能索引
    pub fn with_default_volatile(self) -> Self;                  // 自动填充时间/cwd
    pub fn build(&self) -> String;
    pub fn build_with_budget(&self, max_tokens: u32) -> String;  // token 预算截断
}

pub fn default_stable_prompt() -> String;  // Eta 默认身份
pub fn estimate_tokens(s: &str) -> usize; // token 估算（ASCII/CJK 区分）
```

### ContextCompressor

LLM 驱动的消息历史压缩。

```rust
pub struct CompressionConfig {
    pub threshold: f64,           // 触发阈值（占上下文窗口比例），默认 0.5
    pub target_ratio: f64,        // 目标压缩比，默认 0.2
    pub protect_last_n: usize,    // 保护最近 N 条，默认 20
    pub protect_first_n: usize,   // 保护最前 N 条，默认 3
}

pub struct ContextCompressor { /* ... */ }

impl ContextCompressor {
    pub fn new(config: CompressionConfig) -> Self;
    pub fn with_defaults() -> Self;
    pub fn should_compress(&self, messages: &[Message], model_context_window: usize) -> bool;
    pub async fn compress(&self, messages: &[Message], llm: &dyn LlmClient, model: &str)
        -> Result<CompressedContext, CompressionError>;
    pub fn apply_compression(&self, messages: &[Message], compressed: &CompressedContext)
        -> Vec<Message>;
}

pub struct CompressedContext {
    pub summary: String,
    pub raw_fallback: Vec<Message>,   // 原始消息（fallback）
    pub compression_ok: bool,
    pub before_count: usize,
    pub after_count: usize,
}
```

---

## eta-state

SQLite 会话持久化，依赖 eta-core。

### SessionStore

```rust
pub struct SessionStore { /* ... */ }

impl SessionStore {
    pub fn open(path: &Path) -> Result<Self, StateError>;      // 文件数据库
    pub fn in_memory() -> Result<Self, StateError>;             // 内存数据库（测试用）

    pub fn create_session(&self, id: &str, model: &str) -> Result<(), StateError>;
    pub fn save_message(&self, session_id: &str, seq: usize, msg: &Message) -> Result<(), StateError>;
    pub fn save_messages(&self, session_id: &str, messages: &[Message]) -> Result<(), StateError>;
    pub fn load_messages(&self, session_id: &str) -> Result<Vec<Message>, StateError>;
    pub fn update_session_stats(&self, session_id: &str, turn_count: u32, usage: &TokenUsage) -> Result<(), StateError>;
    pub fn get_session(&self, session_id: &str) -> Result<SessionRecord, StateError>;
    pub fn list_sessions(&self, limit: usize) -> Result<Vec<SessionRecord>, StateError>;
    pub fn search_messages(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, StateError>;
    pub fn delete_session(&self, session_id: &str) -> Result<(), StateError>;
}
```

### SessionRecord / SearchResult

```rust
pub struct SessionRecord {
    pub id: String,
    pub created_at: String,
    pub updated_at: String,
    pub title: Option<String>,
    pub model: Option<String>,
    pub turn_count: u32,
    pub input_tokens: u32,
    pub output_tokens: u32,
}

pub struct SearchResult {
    pub session_id: String,
    pub role: String,
    pub content: String,
    pub created_at: String,
    pub score: f64,        // BM25 相关度分数
}
```

### StateError

```rust
pub enum StateError {
    Db(rusqlite::Error),
    Open { path: String, source: rusqlite::Error },
    Serde(serde_json::Error),
    SessionNotFound(String),
    LockPoisoned,
}
```

---

## eta-mcp

MCP 协议客户端，依赖 eta-core、eta-config、eta-tools。

### McpClient

通过 stdio 连接 MCP 服务器。

```rust
pub struct McpClient { /* ... */ }

impl McpClient {
    pub async fn connect(name: &str, config: &McpServerConfig) -> Result<Self, McpError>;
    pub async fn list_tools(&self) -> Result<Vec<McpTool>, McpError>;
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<String, McpError>;
    pub fn name(&self) -> &str;
    pub async fn shutdown(&mut self);
}
```

### McpManager

管理多服务器，自动注册工具到 ToolRegistry。

```rust
pub struct McpManager { /* ... */ }

impl McpManager {
    pub fn new(registry: Arc<ToolRegistry>) -> Self;
    pub async fn load_from_config(&self, config: &HashMap<String, McpServerConfig>)
        -> Result<(), Vec<(String, McpError)>>;
    pub async fn add_server(&self, name: &str, config: &McpServerConfig) -> Result<(), McpError>;
    pub async fn shutdown_all(&self);
    pub async fn server_count(&self) -> usize;
    pub async fn has_server(&self, name: &str) -> bool;
}
```

工具命名规则：`mcp__{server_name}__{tool_name}`

### McpTool / McpToolResult

```rust
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,   // JSON Schema
}

pub struct McpToolResult {
    pub content: Vec<McpContent>,
    pub is_error: bool,
}
```

### JSON-RPC 类型

```rust
pub struct JsonRpcRequest { pub jsonrpc: String, pub id: u64, pub method: String, pub params: Option<Value> }
pub struct JsonRpcResponse { pub jsonrpc: String, pub id: u64, pub result: Option<Value>, pub error: Option<JsonRpcError> }
pub struct JsonRpcError { pub code: i32, pub message: String, pub data: Option<Value> }
pub struct JsonRpcNotification { pub jsonrpc: String, pub method: String, pub params: Option<Value> }
```

### McpError

```rust
pub enum McpError {
    Spawn(String, std::io::Error),
    Communication(String, String),
    JsonRpc { server: String, code: i32, message: String },
    ServerNotFound(String),
    ToolNotFound { server: String, tool: String },
    Serde(serde_json::Error),
    Io(std::io::Error),
}
```

---

## eta-gateway

Gateway 网关 + 飞书适配器 + Cron 调度器。

### Gateway

```rust
pub struct Gateway { /* ... */ }

impl Gateway {
    pub fn new(
        config: Arc<EtaConfig>,
        llm: Arc<dyn LlmClient>,
        registry: Arc<ToolRegistry>,
        skills: Arc<SkillSet>,
    ) -> Self;

    pub async fn register_adapter(&self, name: &str, adapter: Box<dyn PlatformAdapter>);
    pub async fn platforms(&self) -> Vec<String>;
    pub async fn handle_message(&self, msg: IncomingMessage) -> Result<String, GatewayError>;
    pub async fn handle_and_reply(&self, msg: IncomingMessage) -> Result<(), GatewayError>;
    pub async fn session_count(&self) -> usize;
    pub async fn remove_session(&self, session_id: &str);
    pub fn skills(&self) -> &SkillSet;
    pub fn config(&self) -> &EtaConfig;
}
```

### PlatformAdapter trait

```rust
pub trait PlatformAdapter: Send + Sync {
    fn name(&self) -> &str;
    fn send_message(&self, target: &str, content: &str)
        -> BoxFuture<'_, Result<(), GatewayError>>;
}
```

### IncomingMessage

```rust
pub struct IncomingMessage {
    pub platform: String,        // "cli" / "feishu"
    pub session_id: String,      // 会话路由键
    pub sender: String,
    pub content: String,
    pub reply_target: String,    // CLI 忽略，飞书用 chat_id
}
```

### CliAdapter

```rust
pub struct CliAdapter;
impl CliAdapter { pub fn new() -> Self; }
// 实现 PlatformAdapter，send_message 打印到 stdout
```

### FeishuAdapter

```rust
pub struct FeishuAdapter { /* ... */ }

impl FeishuAdapter {
    pub fn new(config: FeishuConfig) -> Self;
    pub fn parse_event(body: &str, verification_token: &str) -> Result<FeishuEvent, FeishuError>;
    pub async fn start_webhook(config: FeishuConfig, gateway: Arc<Gateway>) -> Result<(), FeishuError>;
}
// 实现 PlatformAdapter，通过飞书 API 发送消息
```

### FeishuEvent

```rust
pub enum FeishuEvent {
    UrlVerification { challenge: String },
    Message { chat_id: String, sender_id: String, text: String },
    Other,
}
```

### CronScheduler / CronJob

```rust
pub struct CronJob {
    pub name: String,
    pub schedule: String,       // 6 段 cron 表达式
    pub prompt: String,
    pub skills: Vec<String>,
    pub enabled: bool,
    pub platform: String,
    pub session_id: String,
    pub reply_target: String,
}

pub struct CronScheduler { /* ... */ }

impl CronScheduler {
    pub fn new() -> Self;
    pub async fn load_from_config(&self, config: &CronConfig) -> Result<(), Vec<(String, CronError)>>;
    pub async fn add_job(&self, job: CronJob);
    pub async fn list_jobs(&self) -> Vec<CronJob>;
    pub async fn job_count(&self) -> usize;
    pub async fn start(self: Arc<Self>, gateway: Arc<Gateway>) -> Result<(), CronError>;
    pub async fn stop(&self);
    pub async fn is_running(&self) -> bool;
}
```

Cron 表达式格式（6 段）：`秒 分 时 日 月 周`
- `0 9 * * * *` — 每天 9:00
- `0 */2 * * * *` — 每 2 小时
- `0 0 * * 1 *` — 每周一 0:00

### GatewayError

```rust
pub enum GatewayError {
    PlatformNotFound(String),
    Agent(AgentError),
    Llm(LlmError),
    Send(String),
    Internal(String),
}
```

---

## eta-cli

二进制入口，依赖全部 crate。

### CLI 命令

```
eta chat          # 交互式对话（7 工具 + 技能 + MCP + fallback + 流式）
eta config        # 显示当前配置
eta prompt "Hi"   # 单次提示
eta gateway       # 启动 Gateway（飞书 webhook + cron 调度器）
eta feishu        # 仅启动飞书 webhook 服务器
eta cron          # 列出配置的 cron 任务
```

### REPL 命令（chat 模式下）

```
/help, /h        — 显示帮助
/quit, /q        — 退出
/clear, /c       — 清屏
/stats, /s       — 显示会话统计
/stream on       — 启用流式输出
/stream off      — 禁用流式输出
```
