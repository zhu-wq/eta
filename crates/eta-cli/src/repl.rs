use std::sync::Arc;

use tokio::sync::mpsc;
use tracing::Instrument;

use eta_agent::prompt::{default_stable_prompt, SystemPromptBuilder};
use eta_agent::Agent;
use eta_config::EtaConfig;
use eta_core::StreamDelta;
use eta_llm::{FallbackLlmClient, OpenAiClient};
use eta_skills::{SkillLoader, SkillSet};
use eta_tools::default_registry_with_skills;

// ---------------------------------------------------------------------------
// REPL 错误
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum ReplError {
    #[error("LLM client error: {0}")]
    Llm(#[from] eta_llm::LlmError),

    #[error("Agent error: {0}")]
    Agent(#[from] eta_agent::AgentError),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

// ---------------------------------------------------------------------------
// REPL 循环
// ---------------------------------------------------------------------------

pub struct Repl {
    agent: Agent,
    config: Arc<EtaConfig>,
}

impl Repl {
    pub fn new(agent: Agent, config: Arc<EtaConfig>) -> Self {
        Self { agent, config }
    }

    /// 启动 REPL 对话循环
    pub async fn run(&mut self) -> Result<(), ReplError> {
        println!(
            "Eta Agent v{} — Interactive mode",
            env!("CARGO_PKG_VERSION")
        );
        println!("Type '/help' for commands, '/quit' to exit.");
        println!();

        loop {
            let input = self.read_line()?;

            match input.trim() {
                "/quit" | "/exit" | "/q" => {
                    println!("Goodbye!");
                    break;
                }
                "/help" | "/h" => {
                    self.print_help();
                    continue;
                }
                "/clear" | "/c" => {
                    // 清屏（ANSI 转义序列）
                    print!("\x1B[2J\x1B[1;1H");
                    continue;
                }
                "/stats" | "/s" => {
                    self.print_stats();
                    continue;
                }
                "/stream" | "/stream on" => {
                    let mut cfg = (*self.config).clone();
                    cfg.display.stream = true;
                    self.config = Arc::new(cfg);
                    println!("Streaming enabled.");
                    continue;
                }
                "/stream off" => {
                    let mut cfg = (*self.config).clone();
                    cfg.display.stream = false;
                    self.config = Arc::new(cfg);
                    println!("Streaming disabled.");
                    continue;
                }
                "" => continue,
                _ => {}
            }

            let use_stream = self.config.display.stream;
            if use_stream {
                self.handle_stream_input(&input).await?;
            } else {
                self.handle_input(&input).await?;
            }
        }

        Ok(())
    }

    async fn handle_input(&mut self, input: &str) -> Result<(), ReplError> {
        let span = tracing::info_span!("repl_turn");
        async {
            let response = self.agent.run_conversation(input).await?;

            // fallback 切换 / 主模型恢复等通知
            for notice in &response.notices {
                println!("{}", notice);
            }

            if let Some(content) = &response.content {
                println!("\n{}", content);
            }

            if let Some(tool_calls) = &response.tool_calls {
                for tc in tool_calls {
                    println!(
                        "\n[Tool: {} (args: {})]",
                        tc.function.name, tc.function.arguments
                    );
                }
            }

            println!();
            Ok(())
        }
        .instrument(span)
        .await
    }

    /// 流式输出：实时打印 LLM 返回的 delta
    async fn handle_stream_input(&mut self, input: &str) -> Result<(), ReplError> {
        let span = tracing::info_span!("repl_stream_turn");
        async {
            let (tx, mut rx) = mpsc::channel::<StreamDelta>(64);

            // 在后台运行 agent 流式对话
            let agent_run = self.agent.run_conversation_stream(input, tx);

            tokio::pin!(agent_run);

            // 实时打印流式输出
            println!();
            loop {
                tokio::select! {
                    // 接收 delta 并打印
                    delta = rx.recv() => {
                        match delta {
                            Some(StreamDelta::Text(text)) => {
                                print!("{}", text);
                                use std::io::Write;
                                let _ = std::io::stdout().flush();
                            }
                            Some(StreamDelta::ToolCall(tc)) => {
                                println!("\n[Tool call: {} (args: {})]", tc.function.name, tc.function.arguments);
                            }
                            Some(StreamDelta::ToolResult(result)) => {
                                println!("\n[Tool result: {}]", result.content);
                            }
                            Some(StreamDelta::Done) | None => {
                                break;
                            }
                        }
                    }
                    // agent 完成
                    result = &mut agent_run => {
                        // 排空剩余 delta
                        while let Some(delta) = rx.recv().await {
                            match delta {
                                StreamDelta::Text(text) => {
                                    print!("{}", text);
                                    use std::io::Write;
                                    let _ = std::io::stdout().flush();
                                }
                                StreamDelta::ToolCall(tc) => {
                                    println!("\n[Tool call: {} (args: {})]", tc.function.name, tc.function.arguments);
                                }
                                StreamDelta::ToolResult(r) => {
                                    println!("\n[Tool result: {}]", r.content);
                                }
                                StreamDelta::Done => {}
                            }
                        }
                        match result {
                            Ok(response) => {
                                // fallback 切换 / 主模型恢复等通知
                                for notice in &response.notices {
                                    println!("{}", notice);
                                }
                                if response.content.is_none() {
                                    println!();
                                }
                                println!();
                            }
                            Err(e) => return Err(ReplError::Agent(e)),
                        }
                        break;
                    }
                }
            }

            println!();
            Ok(())
        }
        .instrument(span)
        .await
    }

    fn read_line(&self) -> Result<String, ReplError> {
        let mut input = String::new();
        print!("> ");
        use std::io::Write;
        std::io::stdout().flush()?;
        std::io::stdin().read_line(&mut input)?;
        Ok(input.trim().to_string())
    }

    fn print_help(&self) {
        println!();
        println!("Commands:");
        println!("  /help, /h        — Show this help");
        println!("  /quit, /q        — Exit REPL");
        println!("  /clear, /c       — Clear screen");
        println!("  /stats, /s       — Show session stats");
        println!("  /stream on       — Enable streaming output");
        println!("  /stream off      — Disable streaming output");
        println!();
        println!("Anything else is sent to the LLM as a message.");
    }

    fn print_stats(&self) {
        let state = self.agent.state();
        println!();
        println!("Session: {}", state.session_id);
        println!("Turns: {}", state.turn_count);
        println!("Messages: {}", state.messages.len());
        println!(
            "Tokens: {} in / {} out / {} total",
            state.usage.input_tokens, state.usage.output_tokens, state.usage.total_tokens
        );
        if !state.fallback_events.is_empty() {
            println!("Fallbacks: {}", state.fallback_events.len());
        }
        println!("Streaming: {}", self.config.display.stream);
    }
}

// ---------------------------------------------------------------------------
// 便利函数：从配置 + 环境变量构建并启动 REPL
// ---------------------------------------------------------------------------

pub async fn run_chat() -> Result<(), ReplError> {
    let config = load_config().await;

    // 加载技能
    let skills = load_skills(&config);
    if !skills.is_empty() {
        println!("Loaded {} skills.", skills.len());
    }
    let skills = Arc::new(skills);

    // 构建 LLM 客户端（主 + fallback 链）
    let client = build_llm_client(&config)?;

    // 构建 system prompt
    let system_prompt = SystemPromptBuilder::new()
        .stable(default_stable_prompt())
        .with_skills(&skills)
        .with_default_volatile()
        .build();

    // 覆盖 config 中的 system_prompt
    let mut config_with_prompt = (*config).clone();
    config_with_prompt.agent.system_prompt = Some(system_prompt);
    let config = Arc::new(config_with_prompt);

    // 注册内置工具 + skills 工具
    let registry = default_registry_with_skills(skills.clone()).await;

    // 加载 MCP 服务器并注册其工具到 registry
    if !config.mcp_servers.is_empty() {
        let mcp_manager = eta_mcp::McpManager::new(registry.clone());
        match mcp_manager.load_from_config(&config.mcp_servers).await {
            Ok(()) => {
                let count = mcp_manager.server_count().await;
                println!("Connected to {} MCP server(s).", count);
            }
            Err(errors) => {
                for (name, e) in &errors {
                    println!("⚠ MCP server '{}' failed: {}", name, e);
                }
            }
        }
    }

    let agent = Agent::new(client, registry, config.clone(), uuid());

    let mut repl = Repl::new(agent, config);
    repl.run().await
}

/// 加载技能：从 config.skills.external_dirs + 内置目录
fn load_skills(config: &EtaConfig) -> SkillSet {
    let mut loader = SkillLoader::new();

    // 从 config 添加外部技能目录
    for dir in &config.skills.external_dirs {
        let expanded = expand_tilde(dir);
        loader.add_dir(std::path::PathBuf::from(expanded));
    }

    // 内置技能目录（~/.eta/skills）
    if let Ok(home) = std::env::var("HOME") {
        loader.add_dir(
            std::path::PathBuf::from(home)
                .join(".eta")
                .join("skills"),
        );
    }

    SkillSet::from_loader(&loader)
}

/// 构建 LLM 客户端：主客户端 + fallback 链
fn build_llm_client(config: &EtaConfig) -> Result<Box<dyn eta_llm::LlmClient>, ReplError> {
    // 主客户端
    let primary: OpenAiClient = build_client_from_config(config)
        .or_else(|_| OpenAiClient::from_env())
        .map_err(ReplError::Llm)?;

    if config.fallback_providers.is_empty() {
        return Ok(Box::new(FallbackLlmClient::single(Box::new(primary))));
    }

    // 构建 fallback 链
    let mut chain = FallbackLlmClient::new(Box::new(primary));
    for fb in &config.fallback_providers {
        let api_key = if let Some(key) = &fb.api_key {
            resolve_env_var(key)
        } else if let Some(env_var) = &fb.key_env {
            std::env::var(env_var).unwrap_or_default()
        } else {
            tracing::warn!(target: "eta.llm", fallback = %fb.provider, "fallback provider has no api_key, skipping");
            continue;
        };

        if api_key.is_empty() {
            tracing::warn!(target: "eta.llm", fallback = %fb.provider, "fallback provider api_key is empty, skipping");
            continue;
        }

        let base_url = if fb.base_url.is_empty() {
            "https://api.deepseek.com".to_string()
        } else {
            fb.base_url.clone()
        };

        let model = if fb.model.is_empty() {
            config.model.default.clone()
        } else {
            fb.model.clone()
        };

        let client = OpenAiClient::new(base_url, api_key, model);
        chain = chain.add_fallback(
            Box::new(client),
            fb.provider.clone(),
            fb.model.clone(),
            fb.retry_on.clone(),
            fb.retry_delay_seconds,
        );
    }

    Ok(Box::new(chain))
}

/// 从配置中提取 API key 和 base_url 构建 LLM 客户端
fn build_client_from_config(config: &EtaConfig) -> Result<OpenAiClient, eta_llm::LlmError> {
    let provider = &config.model.provider;

    // 1. 检查 model.api_key（YAML 中 model.api_key 直接配置）
    if let Some(api_key) = &config.model.api_key {
        let resolved = resolve_env_var(api_key);
        let base_url = config
            .model
            .base_url
            .clone()
            .unwrap_or_else(|| "https://api.deepseek.com".to_string());
        return Ok(OpenAiClient::new(
            base_url,
            resolved,
            config.model.default.clone(),
        ));
    }

    // 2. 查找自定义 provider 配置
    if let Some(custom) = config.custom_providers.get(provider) {
        if let Some(api_key) = &custom.api_key {
            let resolved = resolve_env_var(api_key);
            let base_url = if custom.base_url.is_empty() {
                "https://api.deepseek.com".to_string()
            } else {
                custom.base_url.clone()
            };
            return Ok(OpenAiClient::new(
                base_url,
                resolved,
                config.model.default.clone(),
            ));
        }
    }

    // 回退到环境变量
    Err(eta_llm::LlmError::MissingApiKey)
}

/// 解析环境变量引用（${VAR_NAME} → 环境变量值，否则原样返回）
fn resolve_env_var(val: &str) -> String {
    if val.starts_with("${") && val.ends_with('}') {
        let var_name = &val[2..val.len() - 1];
        std::env::var(var_name).unwrap_or_else(|_| {
            tracing::warn!("Environment variable {} not set", var_name);
            val.to_string()
        })
    } else {
        val.to_string()
    }
}

async fn load_config() -> Arc<EtaConfig> {
    let loader = eta_config::ConfigLoader::new();
    match loader.load() {
        Ok(cfg) => {
            if let Err(errors) = cfg.validate() {
                for e in &errors {
                    tracing::warn!("Config warning: {}", e);
                }
            }
            Arc::new(cfg)
        }
        Err(e) => {
            tracing::info!("No config file, using defaults: {}", e);
            Arc::new(EtaConfig::default())
        }
    }
}

/// 展开 ~ 为 HOME 目录
fn expand_tilde(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return format!("{}/{}", home, rest);
        }
    }
    if path == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return home;
        }
    }
    path.to_string()
}

fn uuid() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("session-{}", nanos)
}
