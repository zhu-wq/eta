# Eta-RS 用户手册

> 版本：0.1.0
> 更新日期：2026-07-28

Eta-RS 是一个 Rust 实现的 AI Agent 框架，支持终端对话、飞书机器人、定时任务、MCP 工具协议和技能系统。

---

## 目录

1. [安装](#安装)
2. [快速开始](#快速开始)
3. [配置文件](#配置文件)
4. [CLI 命令](#cli-命令)
5. [飞书机器人接入](#飞书机器人接入)
6. [Cron 定时任务](#cron-定时任务)
7. [编写技能](#编写技能)
8. [MCP 服务器配置](#mcp-服务器配置)
9. [环境变量](#环境变量)
10. [FAQ](#faq)

---

## 安装

### 前置要求

- Rust 1.75+（推荐 rustup 安装的最新 stable）
- 系统已安装 `sh`（macOS/Linux 自带）

### 从源码构建

```bash
git clone <repo-url> eta-rs
cd eta-rs
cargo build --release
```

构建产物：`target/release/eta`

### 验证安装

```bash
./target/release/eta --version
./target/release/eta --help
```

---

## 快速开始

### 1. 设置 API Key

```bash
export DEEPSEEK_API_KEY="sk-your-api-key"
# 或
export SENSENOVA_API_KEY="sk-your-api-key"
```

### 2. 启动对话

```bash
./target/release/eta chat
```

输入消息开始对话。Agent 会自动加载 `~/.eta/skills/` 下的技能和 `~/.eta/config.yaml` 中的配置。

### 3. 单次提示

```bash
./target/release/eta prompt "用 Rust 写一个 hello world"
```

---

## 配置文件

配置文件路径：`~/.eta/config.yaml`

### 完整配置示例

```yaml
# ── 模型配置 ──
model:
  provider: custom                           # provider 名称
  default: deepseek-v4-flash                 # 默认模型
  base_url: https://api.example.com/v1       # API base URL
  api_key: ${MY_API_KEY}                     # 支持环境变量引用
  temperature: 0.7                           # 可选
  max_tokens: 4096                           # 可选

# ── Agent 配置 ──
agent:
  max_turns: 50                              # 最大对话轮次
  system_prompt: "You are a helpful assistant"  # 可选，自定义系统提示词

# ── 终端配置 ──
terminal:
  timeout_secs: 30                           # 命令执行超时（秒）

# ── 显示配置 ──
display:
  stream: true                               # 是否启用流式输出
  show_usage: false                          # 是否显示 token 用量

# ── 技能配置 ──
skills:
  external_dirs:                             # 额外技能搜索目录
    - ~/my-skills
  template_vars: true                        # 是否启用模板变量

# ── Fallback Provider ──
fallback_providers:
  - provider: custom
    base_url: https://fallback.example.com/v1
    api_key: ${FALLBACK_API_KEY}
    model: fallback-model
    retry_on:                                # 触发切换的错误类型
      - 429                                  # 速率限制
      - 503                                  # 服务不可用
      - 529                                  # 过载
    retry_delay_seconds: 3                   # 切换前等待

# ── MCP 服务器 ──
mcp_servers:
  filesystem:
    command: npx
    args: ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
    transport: stdio                         # stdio | http

# ── Cron 定时任务 ──
cron:
  enabled: true
  jobs:
    - name: morning-report
      schedule: "0 9 * * * *"                # 每天 9:00（6 段：秒 分 时 日 月 周）
      prompt: "生成今日工作摘要"
      enabled: true

# ── 飞书机器人 ──
feishu:
  app_id: cli_xxxx
  app_secret: yyyy
  verification_token: zzzz
  webhook_port: 9806                         # webhook 监听端口
```

### 配置验证

```bash
./target/release/eta config
```

会显示当前配置和验证警告。

---

## CLI 命令

### `eta chat`

启动交互式对话。

- 自动加载 `~/.eta/config.yaml` 配置
- 自动加载 `~/.eta/skills/` 下的技能
- 自动连接 `config.mcp_servers` 中的 MCP 服务器
- 自动构建 fallback LLM 客户端链

REPL 内置命令：

| 命令 | 说明 |
|------|------|
| `/help` `/h` | 显示帮助 |
| `/quit` `/q` | 退出 |
| `/clear` `/c` | 清屏 |
| `/stats` `/s` | 显示会话统计（轮次、token 用量） |
| `/stream on` | 启用流式输出 |
| `/stream off` | 禁用流式输出 |

### `eta config`

显示当前配置信息。

### `eta prompt "文本"`

单次提示，非交互模式。适合脚本调用。

```bash
eta prompt "解释 Rust 的所有权机制" | tee output.md
```

### `eta gateway`

启动完整网关：
- 飞书 webhook 服务器（如配置了 feishu）
- Cron 调度器（如配置了 cron）
- Ctrl+C 停止

### `eta feishu`

仅启动飞书 webhook 服务器。需要在配置中设置 `feishu` 字段。

### `eta cron`

列出配置的 cron 任务及其状态。

---

## 飞书机器人接入

### 1. 创建飞书应用

1. 访问 [飞书开放平台](https://open.feishu.cn/) 创建企业自建应用
2. 添加「机器人」能力
3. 在「权限管理」中开通：`im:message`（接收和发送消息）
4. 在「事件订阅」中：
   - 请求地址填写：`http://你的服务器IP:9806/webhook`
   - 订阅事件：`im.message.receive_v1`（接收消息）

### 2. 获取凭证

从应用基本信息页面获取：
- **App ID**：`cli_xxxx`
- **App Secret**：从应用密钥页面获取
- **Verification Token**：从事件订阅页面获取

### 3. 配置 config.yaml

```yaml
feishu:
  app_id: "cli_xxxx"
  app_secret: "your-app-secret"
  verification_token: "your-verification-token"
  webhook_port: 9806
```

### 4. 启动机器人

```bash
./target/release/eta feishu
```

或通过 gateway 启动（同时运行飞书 + cron）：

```bash
./target/release/eta gateway
```

### 5. 测试

在飞书中向机器人发送消息，机器人应回复。

> **注意**：服务器需要公网 IP 或通过内网穿透工具（如 frp）暴露 webhook 端口。

---

## Cron 定时任务

Cron 表达式为 6 段格式：`秒 分 时 日 月 周`

### 配置示例

```yaml
cron:
  enabled: true
  jobs:
    # 每天 9:00 发送早安问候
    - name: morning-greeting
      schedule: "0 9 * * * *"
      prompt: "早安！今天有什么需要注意的事项？"
      enabled: true

    # 每周一 9:00 生成周报
    - name: weekly-report
      schedule: "0 0 9 * * 1"
      prompt: "生成本周工作周报"
      enabled: true

    # 每 2 小时检查一次
    - name: periodic-check
      schedule: "0 */2 * * * *"
      prompt: "检查系统状态"
      enabled: false                           # 暂时禁用
```

### 查看任务

```bash
./target/release/eta cron
```

输出：
```
✓ morning-greeting — schedule: "0 9 * * * *", prompt: "早安！..."
✓ weekly-report — schedule: "0 0 9 * * 1", prompt: "生成本周工作周报"
✗ periodic-check — schedule: "0 */2 * * * *", prompt: "检查系统状态"
```

### Cron 表达式参考

| 表达式 | 含义 |
|--------|------|
| `0 9 * * * *` | 每天 9:00 |
| `0 */2 * * * *` | 每 2 小时 |
| `0 0 * * 1 *` | 每周一 0:00 |
| `0 0 9 * * 1-5` | 工作日 9:00 |
| `*/30 * * * * *` | 每 30 秒 |

---

## 编写技能

技能是 `SKILL.md` 文件，放在技能目录中。默认搜索路径：
1. `~/.eta/skills/`（内置目录）
2. `config.yaml` 中 `skills.external_dirs` 指定的目录

### 目录结构

```
~/.eta/skills/
├── my-skill/
│   ├── SKILL.md          # 必需
│   ├── scripts/          # 可选：脚本资源
│   ├── references/       # 可选：参考文档
│   └── assets/           # 可选：输出资源
└── another-skill/
    └── SKILL.md
```

### SKILL.md 格式

```markdown
---
name: code-reviewer
description: This skill helps review Rust code for common issues and best practices.
version: 1.0.0
allowed-tools:
  - read_file
  - terminal
disable: false
---

# Code Reviewer

## 使用场景

当用户请求代码审查时，按以下步骤执行：

1. 读取目标文件
2. 检查常见问题（unwrap、panic、unsafe）
3. 检查命名规范
4. 输出审查报告

## 审查标准

- **错误处理**：禁止裸 unwrap()，使用 ? 或 match
- **命名**：snake_case 函数名，CamelCase 类型名
- **文档**：pub 函数必须有文档注释
```

### 字段说明

| 字段 | 必填 | 说明 |
|------|------|------|
| `name` | 是 | 技能唯一标识 |
| `description` | 是 | 技能描述，决定何时使用 |
| `version` | 否 | 版本号 |
| `allowed-tools` | 否 | 允许使用的工具列表 |
| `disable` | 否 | `true` 则不加载该技能 |
| `agent_created` | 否 | 标记为 AI 创建的技能 |

### 技能加载机制

- 启动时自动扫描所有技能目录
- 解析 YAML frontmatter + markdown body
- `disable: true` 的技能自动过滤
- 同名技能按加载顺序去重（后加载覆盖先加载）
- 技能索引自动注入到系统提示词的 context 层

### 技能使用

Agent 可以通过 `list_skills` 工具查看可用技能，或通过 `list_skills` + `name` 参数获取技能的完整内容。

---

## MCP 服务器配置

MCP（Model Context Protocol）允许连接外部工具服务器。

### 配置示例

```yaml
mcp_servers:
  # 文件系统 MCP 服务器
  filesystem:
    command: npx
    args: ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
    transport: stdio

  # 自定义 MCP 服务器
  my-server:
    command: node
    args: ["./my-mcp-server.js"]
    env:
      API_KEY: "xxx"
    transport: stdio
```

### 启动时自动连接

`eta chat` 和 `eta gateway` 启动时会自动：
1. 连接所有配置的 MCP 服务器
2. 获取每个服务器的工具列表
3. 注册到工具注册表（命名：`mcp__{server}__{tool}`）
4. Agent 可直接调用这些工具

### 字段说明

| 字段 | 说明 |
|------|------|
| `command` | 启动命令（如 `npx`、`node`、`python3`） |
| `args` | 命令参数列表 |
| `env` | 环境变量 |
| `transport` | 传输方式：`stdio`（默认）或 `http` |

---

## 环境变量

### LLM 相关

| 变量 | 说明 | 默认值 |
|------|------|--------|
| `DEEPSEEK_API_KEY` | DeepSeek API Key | — |
| `LLM_API_KEY` | 通用 LLM API Key | — |
| `SENSENOVA_API_KEY` | SenseNova API Key | — |
| `LLM_BASE_URL` | LLM API base URL | `https://api.deepseek.com` |
| `LLM_MODEL` | 默认模型名 | `deepseek-chat` |

优先级：`DEEPSEEK_API_KEY` > `LLM_API_KEY` > `SENSENOVA_API_KEY`

> 配置文件中的 `api_key` 字段如果配置了，优先于环境变量。

### 日志

| 变量 | 说明 | 默认值 |
|------|------|--------|
| `RUST_LOG` | 日志级别 | `info` |

```bash
RUST_LOG=debug ./target/release/eta chat     # 调试日志
RUST_LOG=eta=trace ./target/release/eta chat  # 仅 eta 模块 trace
```

### 配置文件中的环境变量引用

任何配置值都可以用 `${VAR_NAME}` 引用环境变量：

```yaml
model:
  api_key: ${MY_API_KEY}
  base_url: ${LLM_BASE_URL:-https://api.deepseek.com}  # 不支持默认值语法
```

---

## FAQ

### Q: 如何切换 LLM provider？

在 `config.yaml` 中修改 `model` 配置：

```yaml
model:
  provider: custom
  default: gpt-4o
  base_url: https://api.openai.com/v1
  api_key: ${OPENAI_API_KEY}
```

### Q: 如何启用 fallback？

配置 `fallback_providers`。主 provider 遇到 `retry_on` 中列出的错误时自动切换：

```yaml
fallback_providers:
  - provider: custom
    base_url: https://backup.example.com/v1
    api_key: ${BACKUP_KEY}
    model: backup-model
    retry_on: ["429", "503", "529"]
    retry_delay_seconds: 3
```

### Q: 工具调用不生效？

1. 确认 `eta config` 显示的配置正确
2. 用 `/stats` 检查是否有工具调用记录
3. 启用调试日志：`RUST_LOG=eta=debug eta chat`
4. 确认工具已注册（日志中会有 "registered" 消息）

### Q: 飞书收不到消息？

1. 确认服务器端口已开放（默认 9806）
2. 确认飞书事件订阅地址正确：`http://IP:9806/webhook`
3. 检查 `verification_token` 是否匹配
4. 查看日志：`RUST_LOG=eta=debug eta feishu`

### Q: 如何持久化对话历史？

SQLite 会话持久化已实现（`eta-state`），但 CLI 模式尚未自动启用。可通过 API 集成：

```rust
use eta_state::SessionStore;

let store = SessionStore::open(&PathBuf::from("~/.eta/sessions.db"))?;
store.create_session("my-session", "deepseek-chat")?;
store.save_messages("my-session", &messages)?;
```

### Q: 如何添加自定义工具？

实现 `ToolHandler` trait 并注册：

```rust
use eta_tools::{ToolHandler, ToolContext, ToolError, RegisteredTool, ToolSchema};
use futures_core::future::BoxFuture;

struct MyTool;

impl ToolHandler for MyTool {
    fn execute(&self, args: serde_json::Value, _ctx: ToolContext)
        -> BoxFuture<'_, Result<String, ToolError>> {
        Box::pin(async move {
            // 工具逻辑
            Ok("result".to_string())
        })
    }
}
```

### Q: Cron 任务不触发？

1. 确认 `cron.enabled: true`
2. 确认任务 `enabled: true`
3. 用 `eta cron` 查看任务列表
4. 检查 cron 表达式格式（6 段：秒 分 时 日 月 周）
5. 调度器每 60 秒检查一次，可能有最多 1 分钟延迟
