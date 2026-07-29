// Phase 1 是单 crate 二进制，部分 pub API 供 Phase 2+ 拆分 crate 后使用，
// 在此阶段暂无调用方，统一放行 dead_code 警告。
#![allow(dead_code)]

// agent in eta-agent
// compression in eta-agent
// config in eta-config
// core in eta-core
// cron in eta-gateway
// feishu in eta-gateway
// gateway in eta-gateway
// llm in eta-llm
// mcp in eta-mcp
// prompt in eta-agent
mod repl;
// skills in eta-skills
// state in eta-state
// terminal in eta-tools
// tools in eta-tools
// tracing in eta-core

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "eta",
    version,
    about = "Eta Agent — AI assistant for your terminal"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Start an interactive chat session
    Chat,
    /// Show current configuration
    Config,
    /// Run a single prompt (non-interactive)
    Prompt {
        /// The prompt text
        prompt: String,
    },
    /// Start the gateway server (Feishu webhook + cron scheduler)
    Gateway,
    /// Start only the Feishu webhook server
    Feishu,
    /// List configured cron jobs
    Cron,
}

#[tokio::main]
async fn main() {
    // 初始化 tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cli = Cli::parse();

    match cli.command.unwrap_or(Commands::Chat) {
        Commands::Chat => {
            if let Err(e) = repl::run_chat().await {
                eprintln!("Error: {}", e);
                std::process::exit(1);
            }
        }
        Commands::Config => {
            show_config().await;
        }
        Commands::Prompt { prompt } => {
            run_prompt(&prompt).await;
        }
        Commands::Gateway => {
            run_gateway().await;
        }
        Commands::Feishu => {
            run_feishu().await;
        }
        Commands::Cron => {
            list_cron_jobs().await;
        }
    }
}

async fn show_config() {
    let loader = eta_config::ConfigLoader::new();
    match loader.load() {
        Ok(cfg) => {
            println!("Model: {}/{}", cfg.model.provider, cfg.model.default);
            println!("Max turns: {}", cfg.agent.max_turns);
            println!("Streaming: {}", cfg.display.stream);
            println!("Terminal timeout: {}s", cfg.terminal.timeout_secs);
            if let Err(errors) = cfg.validate() {
                for e in &errors {
                    println!("  ⚠ {}", e);
                }
            }
        }
        Err(e) => {
            println!("No config file found: {}", e);
            println!("Using defaults.");
        }
    }
}

async fn run_prompt(prompt: &str) {
    let loader = eta_config::ConfigLoader::new();
    let config = match loader.load() {
        Ok(cfg) => std::sync::Arc::new(cfg),
        Err(e) => {
            eprintln!("Config load error: {}, using defaults", e);
            std::sync::Arc::new(eta_config::EtaConfig::default())
        }
    };

    // 从 config 创建 LLM 客户端，fallback 到 from_env()
    let client: Box<dyn eta_llm::LlmClient> = {
        let base_url = config.model.base_url.as_deref().unwrap_or("https://api.deepseek.com");
        let api_key = config.model.api_key.as_deref().unwrap_or("");
        let model = &config.model.default;

        match eta_llm::OpenAiClient::from_config(base_url, api_key, model) {
            Ok(c) => Box::new(c),
            Err(_) => {
                // config 无有效 key，fallback 到 env
                match eta_llm::OpenAiClient::from_env() {
                    Ok(c) => Box::new(c),
                    Err(e) => {
                        eprintln!("Error: {}. Set API key in config.yaml or DEEPSEEK_API_KEY env var.", e);
                        std::process::exit(1);
                    }
                }
            }
        }
    };

    let registry = eta_tools::default_registry().await;
    let mut agent =
        eta_agent::Agent::new(client, registry, config, "prompt".into());
    match agent.run_conversation(prompt).await {
        Ok(response) => {
            if let Some(content) = response.content {
                println!("{}", content);
            }
        }
        Err(e) => {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    }
}

/// 构建 Gateway 所需的共享资源（config + LLM + registry + skills）
async fn build_gateway_resources() -> (
    std::sync::Arc<eta_config::EtaConfig>,
    std::sync::Arc<dyn eta_llm::LlmClient>,
    std::sync::Arc<eta_tools::ToolRegistry>,
    std::sync::Arc<eta_skills::SkillSet>,
) {
    let config = std::sync::Arc::new(
        eta_config::ConfigLoader::new()
            .load()
            .unwrap_or_default(),
    );

    // 加载技能
    let mut skill_loader = eta_skills::SkillLoader::new();
    if let Ok(home) = std::env::var("HOME") {
        skill_loader.add_dir(
            std::path::PathBuf::from(home)
                .join(".eta")
                .join("skills"),
        );
    }
    let skills = std::sync::Arc::new(eta_skills::SkillSet::from_loader(&skill_loader));

    // 构建 LLM 客户端 — 从 config model 设置创建，支持 fallback providers
    let llm: std::sync::Arc<dyn eta_llm::LlmClient> = {
        let base_url = config.model.base_url.as_deref().unwrap_or("https://api.deepseek.com");
        let api_key = config.model.api_key.as_deref().unwrap_or("");
        let model = &config.model.default;

        let primary = match eta_llm::OpenAiClient::from_config(base_url, api_key, model) {
            Ok(c) => c,
            Err(_) => {
                // config 无有效 key，fallback 到 env
                match eta_llm::OpenAiClient::from_env() {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("Warning: no LLM API key configured: {}", e);
                        std::process::exit(1);
                    }
                }
            }
        };

        let mut fallback_chain = eta_llm::FallbackLlmClient::new(Box::new(primary));

        // 添加 fallback providers
        for fb in &config.fallback_providers {
            let fb_key = if let Some(key) = &fb.api_key {
                if !key.is_empty() && !key.starts_with("${") { key.clone() } else { String::new() }
            } else if let Some(env_var) = &fb.key_env {
                std::env::var(env_var).unwrap_or_default()
            } else {
                String::new()
            };

            if fb_key.is_empty() {
                continue;
            }

            let fb_base = if fb.base_url.is_empty() {
                "https://api.deepseek.com".to_string()
            } else {
                fb.base_url.clone()
            };

            if let Ok(fb_client) = eta_llm::OpenAiClient::from_config(
                &fb_base,
                &fb_key,
                &fb.model,
            ) {
                fallback_chain = fallback_chain.add_fallback(
                    Box::new(fb_client),
                    fb.provider.clone(),
                    fb.model.clone(),
                    fb.retry_on.clone(),
                    fb.retry_delay_seconds,
                );
            }
        }

        std::sync::Arc::new(fallback_chain)
    };

    // 构建工具注册表
    let registry = eta_tools::default_registry_with_skills(skills.clone()).await;

    (config, llm, registry, skills)
}

/// 启动 Gateway（Feishu webhook + cron 调度器）
async fn run_gateway() {
    let (config, llm, registry, skills) = build_gateway_resources().await;

    let gateway = std::sync::Arc::new(eta_gateway::Gateway::new(
        config.clone(),
        llm,
        registry,
        skills,
    ));

    // 注册 CLI 适配器
    gateway
        .register_adapter("cli", Box::new(eta_gateway::CliAdapter::new()))
        .await;

    // 如果配置了飞书，启动 webhook
    if let Some(feishu_cfg) = &config.feishu {
        println!(
            "Starting Feishu webhook on port {}...",
            feishu_cfg.webhook_port
        );
        let feishu_adapter = eta_gateway::feishu::FeishuAdapter::new(feishu_cfg.clone());
        gateway
            .register_adapter("feishu", Box::new(feishu_adapter))
            .await;
        let gw_clone = gateway.clone();
        let cfg_clone = feishu_cfg.clone();
        tokio::spawn(async move {
            if let Err(e) =
                eta_gateway::feishu::FeishuAdapter::start_webhook(cfg_clone, gw_clone).await
            {
                eprintln!("Feishu webhook error: {}", e);
            }
        });
    }

    // 如果配置了 cron，启动调度器
    if config.cron.enabled && !config.cron.jobs.is_empty() {
        let scheduler = std::sync::Arc::new(eta_gateway::cron::CronScheduler::new());
        if let Err(errors) = scheduler.load_from_config(&config.cron).await {
            for (name, e) in &errors {
                eprintln!("⚠ Cron job '{}' failed to load: {}", name, e);
            }
        } else {
            let job_count = scheduler.job_count().await;
            println!("Loaded {} cron job(s).", job_count);
            let scheduler_clone = scheduler.clone();
            let gw_clone = gateway.clone();
            tokio::spawn(async move {
                if let Err(e) = scheduler_clone.start(gw_clone).await {
                    eprintln!("Cron scheduler error: {}", e);
                }
            });
        }
    }

    println!("Gateway running. Press Ctrl+C to stop.");

    // 保持主线程运行
    tokio::signal::ctrl_c().await.unwrap_or(());
    println!("\nShutting down...");
}

/// 仅启动飞书 webhook 服务器
async fn run_feishu() {
    let (config, llm, registry, skills) = build_gateway_resources().await;

    let feishu_cfg = match &config.feishu {
        Some(cfg) => cfg.clone(),
        None => {
            eprintln!("No Feishu configuration found in config.yaml.");
            eprintln!("Add a 'feishu:' section with app_id, app_secret, and verification_token.");
            std::process::exit(1);
        }
    };

    let gateway = std::sync::Arc::new(eta_gateway::Gateway::new(
        config.clone(),
        llm,
        registry,
        skills,
    ));

    let feishu_adapter = eta_gateway::feishu::FeishuAdapter::new(feishu_cfg.clone());
    gateway
        .register_adapter("feishu", Box::new(feishu_adapter))
        .await;

    println!(
        "Starting Feishu webhook on port {}...",
        feishu_cfg.webhook_port
    );
    println!(
        "Webhook URL: http://0.0.0.0:{}/webhook",
        feishu_cfg.webhook_port
    );
    println!("Press Ctrl+C to stop.");

    if let Err(e) = eta_gateway::feishu::FeishuAdapter::start_webhook(feishu_cfg, gateway).await
    {
        eprintln!("Feishu webhook error: {}", e);
        std::process::exit(1);
    }
}

/// 列出配置的 cron 任务
async fn list_cron_jobs() {
    let config = eta_config::ConfigLoader::new()
        .load()
        .unwrap_or_default();

    if !config.cron.enabled {
        println!("Cron is disabled in config.");
        return;
    }

    if config.cron.jobs.is_empty() {
        println!("No cron jobs configured.");
        return;
    }

    println!("Configured cron jobs ({}):", config.cron.jobs.len());
    for job in &config.cron.jobs {
        let status = if job.enabled { "✓" } else { "✗" };
        println!(
            "  {} {} — schedule: \"{}\", prompt: \"{}\"",
            status, job.name, job.schedule, job.prompt
        );
    }
}
