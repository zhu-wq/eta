# Eta

[![Rust](https://img.shields.io/badge/rust-2021-edition?style=flat-square&logo=rust)](https://www.rust-lang.org)
[![License](https://img.shields.io/badge/license-MIT-blue?style=flat-square)](LICENSE)
[![English](https://img.shields.io/badge/lang-English-blue?style=flat-square)](README.md)

> Eta 是一个基于 Rust 的终端 AI 代理。它将 LLM、工具和技能整合到一个统一的代理循环中——一个轻量级、可定制的 AI 代理框架。

## 组件列表

| Crate | 说明 |
|-------|------|
| **eta-core** | 核心类型：消息、工具调用、流式输出、Token 用量 |
| **eta-config** | YAML 配置加载，支持环境变量解析 |
| **eta-llm** | 统一的多供应商 LLM 客户端，带故障回退链 |
| **eta-skills** | SKILL.md 加载、解析，注入到系统提示词 |
| **eta-tools** | 内置工具（终端、文件、网页、搜索）+ 工具注册表 |
| **eta-agent** | 代理循环：对话管理、工具执行、上下文压缩 |
| **eta-state** | 基于 SQLite 的会话持久化，支持全文搜索 |
| **eta-mcp** | MCP（模型上下文协议）客户端与服务器管理 |
| **eta-gateway** | 网关服务：飞书 Webhook、定时任务、多平台适配 |
| **eta-cli** | CLI 二进制入口：交互式 REPL、单次 Prompt、网关模式 |

## 快速开始

```bash
# 从源码构建
cargo build --release

# 启动交互式对话
cargo run -- chat

# 单次对话
cargo run -- prompt "your question here"

# 查看配置
cargo run -- config
```

## 配置

Eta 从 `~/.eta/config.yaml` 加载配置，配置文件支持：

- **模型供应商** — OpenAI 兼容的 API 端点（DeepSeek、Sensenova 等）
- **故障回退** — 遇到限流或错误时自动切换供应商
- **代理参数** — 最大轮次、流式输出、工具调用策略
- **工具** — 终端、浏览器、网页搜索等
- **技能** — 外部技能目录，用于注入自定义提示词

完整示例见 `config.yaml`。

## 开发

```bash
# 构建整个工作空间
cargo build --workspace

# 运行全部测试
cargo test --workspace

# 跳过依赖 LLM 的测试
cargo test --workspace -- --skip test_from_env

# 代码检查
cargo clippy --workspace -- -D warnings

# 代码格式化
cargo fmt --all
```

## 许可证

MIT