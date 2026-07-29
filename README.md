# Eta

[![Rust](https://img.shields.io/badge/rust-2021-edition?style=flat-square&logo=rust)](https://www.rust-lang.org)
[![License](https://img.shields.io/badge/license-MIT-blue?style=flat-square)](LICENSE)
[![中文](https://img.shields.io/badge/lang-中文-red?style=flat-square)](README_CN.md)

> Eta is a Rust-based AI agent that runs in your terminal. It connects LLMs, tools, and skills together in a unified agent loop — think of it as a lightweight, hackable framework for building and running AI agents.

## Crates

| Crate | Description |
|-------|-------------|
| **eta-core** | Core types: messages, tool calls, streaming, token usage |
| **eta-config** | YAML config loading with env var resolution |
| **eta-llm** | Unified multi-provider LLM client with fallback chain |
| **eta-skills** | SKILL.md loading, parsing, and injection into system prompts |
| **eta-tools** | Built-in tools (terminal, file, web, search) + tool registry |
| **eta-agent** | Agent loop: conversation, tool execution, context compression |
| **eta-state** | SQLite session persistence with FTS5 full-text search |
| **eta-mcp** | MCP (Model Context Protocol) client and server management |
| **eta-gateway** | Gateway server: Feishu webhook, cron scheduler, multi-platform adapters |
| **eta-cli** | CLI binary entry point: interactive REPL, single prompt, gateway mode |

## Quick Start

```bash
# Build from source
cargo build --release

# Run interactive chat
cargo run -- chat

# Single prompt
cargo run -- prompt "your question here"

# Show config
cargo run -- config
```

## Configuration

Eta loads configuration from `~/.eta/config.yaml`. The config file defines:

- **Model provider** — OpenAI-compatible API endpoint (DeepSeek, Sensenova, etc.)
- **Fallback providers** — automatic failover on rate limits or errors
- **Agent settings** — max turns, streaming, tool enforcement
- **Tools** — terminal, browser, web search, and more
- **Skills** — external skill directories for prompt injection

See `config.yaml` for a full example.

## Development

```bash
# Build workspace
cargo build --workspace

# Run all tests
cargo test --workspace

# Run tests excluding LLM-dependent ones
cargo test --workspace -- --skip test_from_env

# Lint
cargo clippy --workspace -- -D warnings

# Format
cargo fmt --all
```

## License

MIT