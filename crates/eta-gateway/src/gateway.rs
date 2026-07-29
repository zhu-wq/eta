use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{Mutex, RwLock};

use eta_agent::Agent;
use eta_config::EtaConfig;
use eta_llm::LlmClient;
use eta_skills::SkillSet;
use eta_tools::ToolRegistry;

// ---------------------------------------------------------------------------
// Gateway 错误
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error("platform '{0}' not found")]
    PlatformNotFound(String),

    #[error("agent error: {0}")]
    Agent(#[from] eta_agent::AgentError),

    #[error("LLM error: {0}")]
    Llm(#[from] eta_llm::LlmError),

    #[error("platform send error: {0}")]
    Send(String),

    #[error("gateway error: {0}")]
    Internal(String),
}

// ---------------------------------------------------------------------------
// 平台适配器 trait
// ---------------------------------------------------------------------------

/// 平台适配器：负责向特定平台发送消息。
/// 接收消息由各平台自行处理（CLI 读 stdin，飞书收 webhook），然后调用 Gateway::handle_message。
pub trait PlatformAdapter: Send + Sync {
    /// 平台名称（如 "cli"、"feishu"）
    fn name(&self) -> &str;

    /// 向指定目标发送消息
    /// `target` 是平台特定的标识（CLI 忽略，飞书用 chat_id）
    fn send_message(
        &self,
        target: &str,
        content: &str,
    ) -> futures_core::future::BoxFuture<'_, Result<(), GatewayError>>;
}

// ---------------------------------------------------------------------------
// 入站消息
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct IncomingMessage {
    /// 来源平台名称
    pub platform: String,
    /// 会话 ID（用于路由到同一 Agent 实例）
    pub session_id: String,
    /// 发送者标识
    pub sender: String,
    /// 消息内容
    pub content: String,
    /// 回复目标（平台特定：CLI 忽略，飞书用 chat_id）
    pub reply_target: String,
}

// ---------------------------------------------------------------------------
// Gateway 核心
// ---------------------------------------------------------------------------

pub struct Gateway {
    config: Arc<EtaConfig>,
    llm: Arc<dyn LlmClient>,
    registry: Arc<ToolRegistry>,
    skills: Arc<SkillSet>,
    sessions: RwLock<HashMap<String, Arc<Mutex<Agent>>>>,
    adapters: RwLock<HashMap<String, Box<dyn PlatformAdapter>>>,
}

impl Gateway {
    pub fn new(
        config: Arc<EtaConfig>,
        llm: Arc<dyn LlmClient>,
        registry: Arc<ToolRegistry>,
        skills: Arc<SkillSet>,
    ) -> Self {
        Self {
            config,
            llm,
            registry,
            skills,
            sessions: RwLock::new(HashMap::new()),
            adapters: RwLock::new(HashMap::new()),
        }
    }

    /// 注册平台适配器
    pub async fn register_adapter(&self, name: &str, adapter: Box<dyn PlatformAdapter>) {
        tracing::info!(target: "eta.gateway", platform = name, "registered platform adapter");
        self.adapters
            .write()
            .await
            .insert(name.to_string(), adapter);
    }

    /// 获取已注册的平台名称列表
    pub async fn platforms(&self) -> Vec<String> {
        self.adapters.read().await.keys().cloned().collect()
    }

    /// 处理入站消息：路由到对应会话的 Agent，返回回复内容
    pub async fn handle_message(&self, msg: IncomingMessage) -> Result<String, GatewayError> {
        let session_id = msg.session_id.clone();
        tracing::info!(
            target: "eta.gateway",
            platform = %msg.platform,
            session = %session_id,
            sender = %msg.sender,
            "handling incoming message"
        );

        // 获取或创建 Agent 会话
        let agent = self.get_or_create_session(&session_id).await;

        // 执行对话
        let response = {
            let mut agent_guard = agent.lock().await;
            agent_guard.run_conversation(&msg.content).await?
        };

        tracing::info!(
            target: "eta.gateway",
            session = %session_id,
            turns = response.turn_count,
            "message handled"
        );

        Ok(response.content.unwrap_or_default())
    }

    /// 处理入站消息并通过平台适配器发送回复
    pub async fn handle_and_reply(&self, msg: IncomingMessage) -> Result<(), GatewayError> {
        let platform = msg.platform.clone();
        let reply_target = msg.reply_target.clone();

        let reply = self.handle_message(msg).await?;

        // 通过平台适配器发送回复
        let adapters = self.adapters.read().await;
        if let Some(adapter) = adapters.get(&platform) {
            adapter.send_message(&reply_target, &reply).await?;
        } else {
            tracing::warn!(target: "eta.gateway", platform = %platform, "no adapter for platform, reply lost");
        }

        Ok(())
    }

    /// 获取或创建会话的 Agent 实例
    async fn get_or_create_session(&self, session_id: &str) -> Arc<Mutex<Agent>> {
        // 先尝试读锁
        {
            let sessions = self.sessions.read().await;
            if let Some(agent) = sessions.get(session_id) {
                return agent.clone();
            }
        }

        // 创建新会话
        let mut sessions = self.sessions.write().await;
        // 双重检查
        if let Some(agent) = sessions.get(session_id) {
            return agent.clone();
        }

        tracing::info!(target: "eta.gateway", session = session_id, "creating new agent session");

        let agent = Agent::new(
            // 注意：这里需要克隆 LLM client。由于 LlmClient 是 trait object，
            // 我们通过 Arc 共享而非克隆。
            // Agent::new 接受 Box<dyn LlmClient>，我们需要一个 Arc 包装器。
            Box::new(ArcLlmClient(self.llm.clone())),
            self.registry.clone(),
            self.config.clone(),
            session_id.to_string(),
        );

        let agent = Arc::new(Mutex::new(agent));
        sessions.insert(session_id.to_string(), agent.clone());
        agent
    }

    /// 获取活跃会话数
    pub async fn session_count(&self) -> usize {
        self.sessions.read().await.len()
    }

    /// 清理会话
    pub async fn remove_session(&self, session_id: &str) {
        self.sessions.write().await.remove(session_id);
    }

    /// 获取技能集合
    pub fn skills(&self) -> &SkillSet {
        &self.skills
    }

    /// 获取配置
    pub fn config(&self) -> &EtaConfig {
        &self.config
    }
}

// ---------------------------------------------------------------------------
// ArcLlmClient — 将 Arc<dyn LlmClient> 适配为 Box<dyn LlmClient>
// ---------------------------------------------------------------------------

struct ArcLlmClient(Arc<dyn LlmClient>);

impl LlmClient for ArcLlmClient {
    fn complete(
        &self,
        req: &eta_llm::CompletionRequest,
    ) -> futures_core::future::BoxFuture<
        '_,
        Result<eta_llm::CompletionResponse, eta_llm::LlmError>,
    > {
        self.0.complete(req)
    }

    fn stream(
        &self,
        req: &eta_llm::CompletionRequest,
        tx: tokio::sync::mpsc::Sender<eta_core::StreamDelta>,
    ) -> futures_core::future::BoxFuture<
        '_,
        Result<eta_llm::CompletionResponse, eta_llm::LlmError>,
    > {
        self.0.stream(req, tx)
    }
}

// ---------------------------------------------------------------------------
// CLI 平台适配器
// ---------------------------------------------------------------------------

/// CLI 平台适配器：将消息打印到 stdout
pub struct CliAdapter;

impl CliAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for CliAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformAdapter for CliAdapter {
    fn name(&self) -> &str {
        "cli"
    }

    fn send_message(
        &self,
        _target: &str,
        content: &str,
    ) -> futures_core::future::BoxFuture<'_, Result<(), GatewayError>> {
        let content = content.to_string();
        Box::pin(async move {
            println!("\n{}", content);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use eta_core::TokenUsage;
    use eta_llm::{CompletionRequest, CompletionResponse, LlmError};
    use tokio::sync::mpsc;
    struct MockLlm {
        content: String,
    }

    impl LlmClient for MockLlm {
        fn complete(
            &self,
            _req: &CompletionRequest,
        ) -> futures_core::future::BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let content = self.content.clone();
            Box::pin(async move {
                Ok(CompletionResponse {
                    content: Some(content),
                    tool_calls: None,
                    usage: TokenUsage::default(),
                    model: "mock".to_string(),
                    fallback_event: None,
                })
            })
        }

        fn stream(
            &self,
            _req: &CompletionRequest,
            tx: mpsc::Sender<eta_core::StreamDelta>,
        ) -> futures_core::future::BoxFuture<'_, Result<CompletionResponse, LlmError>> {
            let content = self.content.clone();
            Box::pin(async move {
                let _ = tx
                    .send(eta_core::StreamDelta::Text(content.clone()))
                    .await;
                let _ = tx.send(eta_core::StreamDelta::Done).await;
                Ok(CompletionResponse {
                    content: Some(content),
                    tool_calls: None,
                    usage: TokenUsage::default(),
                    model: "mock".to_string(),
                    fallback_event: None,
                })
            })
        }
    }

    fn make_gateway() -> Gateway {
        let config = Arc::new(EtaConfig::default());
        let llm: Arc<dyn LlmClient> = Arc::new(MockLlm {
            content: "Gateway reply".to_string(),
        });
        let registry = Arc::new(ToolRegistry::new());
        let skills = Arc::new(SkillSet::new());
        Gateway::new(config, llm, registry, skills)
    }

    #[tokio::test]
    async fn test_gateway_creation() {
        let gw = make_gateway();
        assert_eq!(gw.session_count().await, 0);
        assert!(gw.platforms().await.is_empty());
    }

    #[tokio::test]
    async fn test_register_adapter() {
        let gw = make_gateway();
        gw.register_adapter("cli", Box::new(CliAdapter::new()))
            .await;
        let platforms = gw.platforms().await;
        assert!(platforms.contains(&"cli".to_string()));
    }

    #[tokio::test]
    async fn test_handle_message_creates_session() {
        let gw = make_gateway();
        let msg = IncomingMessage {
            platform: "test".to_string(),
            session_id: "s1".to_string(),
            sender: "user".to_string(),
            content: "Hello".to_string(),
            reply_target: "".to_string(),
        };

        let reply = gw.handle_message(msg).await.unwrap();
        assert_eq!(reply, "Gateway reply");
        assert_eq!(gw.session_count().await, 1);
    }

    #[tokio::test]
    async fn test_handle_message_reuses_session() {
        let gw = make_gateway();

        let msg1 = IncomingMessage {
            platform: "test".to_string(),
            session_id: "s1".to_string(),
            sender: "user".to_string(),
            content: "Hello".to_string(),
            reply_target: "".to_string(),
        };
        gw.handle_message(msg1).await.unwrap();

        let msg2 = IncomingMessage {
            platform: "test".to_string(),
            session_id: "s1".to_string(),
            sender: "user".to_string(),
            content: "How are you?".to_string(),
            reply_target: "".to_string(),
        };
        gw.handle_message(msg2).await.unwrap();

        // 同一 session_id 应复用 Agent
        assert_eq!(gw.session_count().await, 1);
    }

    #[tokio::test]
    async fn test_handle_message_different_sessions() {
        let gw = make_gateway();

        for i in 0..3 {
            let msg = IncomingMessage {
                platform: "test".to_string(),
                session_id: format!("s{}", i),
                sender: "user".to_string(),
                content: "Hello".to_string(),
                reply_target: "".to_string(),
            };
            gw.handle_message(msg).await.unwrap();
        }

        assert_eq!(gw.session_count().await, 3);
    }

    #[tokio::test]
    async fn test_remove_session() {
        let gw = make_gateway();
        let msg = IncomingMessage {
            platform: "test".to_string(),
            session_id: "s1".to_string(),
            sender: "user".to_string(),
            content: "Hello".to_string(),
            reply_target: "".to_string(),
        };
        gw.handle_message(msg).await.unwrap();
        assert_eq!(gw.session_count().await, 1);

        gw.remove_session("s1").await;
        assert_eq!(gw.session_count().await, 0);
    }

    #[tokio::test]
    async fn test_cli_adapter_send() {
        let adapter = CliAdapter::new();
        assert_eq!(adapter.name(), "cli");
        // send_message 应成功（打印到 stdout）
        adapter.send_message("", "test message").await.unwrap();
    }

    #[tokio::test]
    async fn test_handle_and_reply_no_adapter() {
        let gw = make_gateway();
        let msg = IncomingMessage {
            platform: "nonexistent".to_string(),
            session_id: "s1".to_string(),
            sender: "user".to_string(),
            content: "Hello".to_string(),
            reply_target: "".to_string(),
        };
        // 没有注册适配器，但 handle_message 仍应成功
        // handle_and_reply 会 warn 但不报错
        let result = gw.handle_and_reply(msg).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_handle_and_reply_with_cli_adapter() {
        let gw = make_gateway();
        gw.register_adapter("cli", Box::new(CliAdapter::new()))
            .await;

        let msg = IncomingMessage {
            platform: "cli".to_string(),
            session_id: "s1".to_string(),
            sender: "user".to_string(),
            content: "Hello".to_string(),
            reply_target: "".to_string(),
        };

        let result = gw.handle_and_reply(msg).await;
        assert!(result.is_ok());
    }
}
