use std::sync::Arc;

use futures_core::future::BoxFuture;
use tokio::sync::RwLock;

use crate::terminal::TerminalBackend;
use eta_core::ToolSchema;
use eta_skills::SkillSet;

// ---------------------------------------------------------------------------
// 工具上下文
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ToolContext {
    pub session_id: String,
    pub work_dir: String,
}

// ---------------------------------------------------------------------------
// 工具 Handler trait
// ---------------------------------------------------------------------------

pub trait ToolHandler: Send + Sync {
    fn execute(
        &self,
        args: serde_json::Value,
        ctx: ToolContext,
    ) -> BoxFuture<'_, Result<String, ToolError>>;
}

// ---------------------------------------------------------------------------
// 注册的工具
// ---------------------------------------------------------------------------

pub struct RegisteredTool {
    pub name: String,
    pub description: String,
    pub schema: ToolSchema,
    pub handler: Arc<dyn ToolHandler>,
}

// ---------------------------------------------------------------------------
// 工具错误
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("tool '{0}' not found")]
    NotFound(String),

    #[error("tool execution failed: {0}")]
    Execution(String),

    #[error("invalid arguments: {0}")]
    InvalidArgs(String),
}

// ---------------------------------------------------------------------------
// 工具注册表
// ---------------------------------------------------------------------------

pub struct ToolRegistry {
    tools: RwLock<Vec<RegisteredTool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            tools: RwLock::new(Vec::new()),
        }
    }

    /// 注册工具
    pub async fn register(&self, tool: RegisteredTool) {
        let mut tools = self.tools.write().await;
        // 替换同名工具
        if let Some(pos) = tools.iter().position(|t| t.name == tool.name) {
            tools[pos] = tool;
        } else {
            tools.push(tool);
        }
    }

    /// 执行工具
    pub async fn dispatch(
        &self,
        name: &str,
        args: serde_json::Value,
        ctx: ToolContext,
    ) -> Result<String, ToolError> {
        let tools = self.tools.read().await;
        let tool = tools
            .iter()
            .find(|t| t.name == name)
            .ok_or_else(|| ToolError::NotFound(name.to_string()))?;

        tool.handler.execute(args, ctx).await
    }

    /// 获取所有工具的 schemas
    pub async fn get_schemas(&self) -> Vec<ToolSchema> {
        let tools = self.tools.read().await;
        tools.iter().map(|t| t.schema.clone()).collect()
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// 内置工具：terminal（执行 shell 命令）
// ---------------------------------------------------------------------------

pub struct TerminalTool {
    backend: TerminalBackend,
}

impl TerminalTool {
    pub fn new(backend: TerminalBackend) -> Self {
        Self { backend }
    }

    pub async fn register(self, registry: Arc<ToolRegistry>) {
        let schema = ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "terminal".to_string(),
                description: "Execute a shell command on the local machine".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string",
                            "description": "The shell command to execute"
                        }
                    },
                    "required": ["command"]
                }),
            },
        };

        let handler = Arc::new(self);
        let tool = RegisteredTool {
            name: "terminal".to_string(),
            description: "Execute a shell command on the local machine".to_string(),
            schema,
            handler,
        };

        registry.register(tool).await;
    }
}

impl ToolHandler for TerminalTool {
    fn execute(
        &self,
        args: serde_json::Value,
        _ctx: ToolContext,
    ) -> BoxFuture<'_, Result<String, ToolError>> {
        let command = args["command"]
            .as_str()
            .map(|s| s.to_string())
            .unwrap_or_default();

        Box::pin(async move {
            if command.is_empty() {
                return Err(ToolError::InvalidArgs(
                    "missing 'command' argument".to_string(),
                ));
            }

            let result = self
                .backend
                .execute(&command)
                .await
                .map_err(|e| ToolError::Execution(e.to_string()))?;

            let output = serde_json::json!({
                "stdout": result.stdout,
                "stderr": result.stderr,
                "exit_code": result.exit_code,
                "duration_ms": result.duration.as_millis(),
            });

            serde_json::to_string(&output).map_err(|e| ToolError::Execution(e.to_string()))
        })
    }
}

// ---------------------------------------------------------------------------
// 内置工具：read_file（读取本地文件内容）
// ---------------------------------------------------------------------------

pub struct FileReadTool {
    max_bytes: usize,
}

impl FileReadTool {
    pub fn new() -> Self {
        Self {
            max_bytes: 100_000, // ~100KB，与 file_read_max_chars 默认值对齐
        }
    }

    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self { max_bytes }
    }

    pub async fn register(self, registry: Arc<ToolRegistry>) {
        let schema = ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "read_file".to_string(),
                description: "Read the contents of a local file.".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Absolute or relative path to the file to read"
                        }
                    },
                    "required": ["path"]
                }),
            },
        };

        let handler = Arc::new(self);
        let tool = RegisteredTool {
            name: "read_file".to_string(),
            description: "Read the contents of a local file.".to_string(),
            schema,
            handler,
        };

        registry.register(tool).await;
    }
}

impl Default for FileReadTool {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolHandler for FileReadTool {
    fn execute(
        &self,
        args: serde_json::Value,
        _ctx: ToolContext,
    ) -> BoxFuture<'_, Result<String, ToolError>> {
        let path = args["path"]
            .as_str()
            .map(|s| s.to_string())
            .unwrap_or_default();

        Box::pin(async move {
            if path.is_empty() {
                return Err(ToolError::InvalidArgs(
                    "missing 'path' argument".to_string(),
                ));
            }

            let metadata = tokio::fs::metadata(&path)
                .await
                .map_err(|e| ToolError::Execution(format!("failed to stat {}: {}", path, e)))?;

            if metadata.len() as usize > self.max_bytes {
                return Err(ToolError::Execution(format!(
                    "file too large: {} bytes (max {})",
                    metadata.len(),
                    self.max_bytes
                )));
            }

            let content = tokio::fs::read_to_string(&path)
                .await
                .map_err(|e| ToolError::Execution(format!("failed to read {}: {}", path, e)))?;

            Ok(content)
        })
    }
}

// ---------------------------------------------------------------------------
// 内置工具：write_file（写入本地文件）
// ---------------------------------------------------------------------------

pub struct FileWriteTool;

impl FileWriteTool {
    pub fn new() -> Self {
        Self
    }

    pub async fn register(self, registry: Arc<ToolRegistry>) {
        let schema = ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "write_file".to_string(),
                description: "Write content to a local file. Creates the file if it does not exist, overwrites if it does.".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Absolute or relative path to the file to write"
                        },
                        "content": {
                            "type": "string",
                            "description": "The content to write to the file"
                        }
                    },
                    "required": ["path", "content"]
                }),
            },
        };

        let handler = Arc::new(self);
        registry
            .register(RegisteredTool {
                name: "write_file".to_string(),
                description: "Write content to a local file.".to_string(),
                schema,
                handler,
            })
            .await;
    }
}

impl Default for FileWriteTool {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolHandler for FileWriteTool {
    fn execute(
        &self,
        args: serde_json::Value,
        _ctx: ToolContext,
    ) -> BoxFuture<'_, Result<String, ToolError>> {
        let path = args["path"]
            .as_str()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let content = args["content"]
            .as_str()
            .map(|s| s.to_string())
            .unwrap_or_default();

        Box::pin(async move {
            if path.is_empty() {
                return Err(ToolError::InvalidArgs(
                    "missing 'path' argument".to_string(),
                ));
            }

            // 如果父目录不存在，创建之
            if let Some(parent) = std::path::Path::new(&path).parent() {
                if !parent.as_os_str().is_empty() && !parent.exists() {
                    tokio::fs::create_dir_all(parent).await.map_err(|e| {
                        ToolError::Execution(format!("failed to create dirs: {}", e))
                    })?;
                }
            }

            let bytes_written = content.len();
            tokio::fs::write(&path, &content)
                .await
                .map_err(|e| ToolError::Execution(format!("failed to write {}: {}", path, e)))?;

            Ok(format!("wrote {} bytes to {}", bytes_written, path))
        })
    }
}

// ---------------------------------------------------------------------------
// 内置工具：web_fetch（抓取 URL 内容）
// ---------------------------------------------------------------------------

pub struct WebFetchTool {
    client: reqwest::Client,
    max_bytes: usize,
}

impl WebFetchTool {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("valid reqwest client");
        Self {
            client,
            max_bytes: 100_000, // ~100KB
        }
    }

    pub async fn register(self, registry: Arc<ToolRegistry>) {
        let schema = ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "web_fetch".to_string(),
                description:
                    "Fetch the content of a URL (HTTP/HTTPS). Returns the response body as text."
                        .to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "url": {
                            "type": "string",
                            "description": "The URL to fetch"
                        }
                    },
                    "required": ["url"]
                }),
            },
        };

        let handler = Arc::new(self);
        registry
            .register(RegisteredTool {
                name: "web_fetch".to_string(),
                description: "Fetch URL content.".to_string(),
                schema,
                handler,
            })
            .await;
    }
}

impl Default for WebFetchTool {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolHandler for WebFetchTool {
    fn execute(
        &self,
        args: serde_json::Value,
        _ctx: ToolContext,
    ) -> BoxFuture<'_, Result<String, ToolError>> {
        let url = args["url"]
            .as_str()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let client = self.client.clone();
        let max_bytes = self.max_bytes;

        Box::pin(async move {
            if url.is_empty() {
                return Err(ToolError::InvalidArgs("missing 'url' argument".to_string()));
            }

            let response = client
                .get(&url)
                .send()
                .await
                .map_err(|e| ToolError::Execution(format!("request failed: {}", e)))?;

            let status = response.status();
            if !status.is_success() {
                return Err(ToolError::Execution(format!("HTTP {} for {}", status, url)));
            }

            let text = response
                .text()
                .await
                .map_err(|e| ToolError::Execution(format!("failed to read body: {}", e)))?;

            if text.len() > max_bytes {
                Ok(format!(
                    "{}...\n\n[output truncated at {} bytes]",
                    &text[..max_bytes],
                    max_bytes
                ))
            } else {
                Ok(text)
            }
        })
    }
}

// ---------------------------------------------------------------------------
// 内置工具：list_skills（列出可用技能）
// ---------------------------------------------------------------------------

pub struct SkillsTool {
    skills: Arc<SkillSet>,
}

impl SkillsTool {
    pub fn new(skills: Arc<SkillSet>) -> Self {
        Self { skills }
    }

    pub async fn register(self, registry: Arc<ToolRegistry>) {
        let schema = ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "list_skills".to_string(),
                description: "List all available skills with their names and descriptions. Optionally get full content of a specific skill by providing its name.".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "name": {
                            "type": "string",
                            "description": "Optional: get the full content of a specific skill by name"
                        }
                    }
                }),
            },
        };

        let handler = Arc::new(self);
        registry
            .register(RegisteredTool {
                name: "list_skills".to_string(),
                description: "List or query available skills.".to_string(),
                schema,
                handler,
            })
            .await;
    }
}

impl ToolHandler for SkillsTool {
    fn execute(
        &self,
        args: serde_json::Value,
        _ctx: ToolContext,
    ) -> BoxFuture<'_, Result<String, ToolError>> {
        let skills = self.skills.clone();
        let name = args["name"].as_str().map(|s| s.to_string());

        Box::pin(async move {
            if let Some(name) = name {
                // 返回指定技能的完整内容
                match skills.full_content_for(&name) {
                    Some(content) => Ok(content),
                    None => Err(ToolError::Execution(format!(
                        "skill '{}' not found. Available: {}",
                        name,
                        skills
                            .skills()
                            .iter()
                            .map(|s| s.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))),
                }
            } else {
                // 返回所有技能的索引
                if skills.is_empty() {
                    Ok("No skills available.".to_string())
                } else {
                    Ok(skills.index_summary())
                }
            }
        })
    }
}

// ---------------------------------------------------------------------------
// 内置工具：memory（会话记忆读写）
// ---------------------------------------------------------------------------

use std::collections::HashMap;

pub struct MemoryTool {
    store: Arc<RwLock<HashMap<String, String>>>,
}

impl MemoryTool {
    pub fn new() -> Self {
        Self {
            store: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn register(self, registry: Arc<ToolRegistry>) {
        let schema = ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "memory".to_string(),
                description: "Store and retrieve key-value memories for the current session. Use action 'save' to store, 'read' to retrieve, 'list' to list all keys, 'delete' to remove.".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["save", "read", "list", "delete"],
                            "description": "The action to perform"
                        },
                        "key": {
                            "type": "string",
                            "description": "The memory key (required for save/read/delete)"
                        },
                        "value": {
                            "type": "string",
                            "description": "The value to store (required for save)"
                        }
                    },
                    "required": ["action"]
                }),
            },
        };

        let handler = Arc::new(self);
        registry
            .register(RegisteredTool {
                name: "memory".to_string(),
                description: "Session memory read/write.".to_string(),
                schema,
                handler,
            })
            .await;
    }
}

impl Default for MemoryTool {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolHandler for MemoryTool {
    fn execute(
        &self,
        args: serde_json::Value,
        _ctx: ToolContext,
    ) -> BoxFuture<'_, Result<String, ToolError>> {
        let action = args["action"].as_str().unwrap_or("").to_string();
        let key = args["key"].as_str().unwrap_or("").to_string();
        let value = args["value"].as_str().unwrap_or("").to_string();
        let store = self.store.clone();

        Box::pin(async move {
            match action.as_str() {
                "save" => {
                    if key.is_empty() {
                        return Err(ToolError::InvalidArgs("missing 'key'".into()));
                    }
                    store.write().await.insert(key.clone(), value.clone());
                    Ok(format!("Saved memory '{}': {} chars", key, value.len()))
                }
                "read" => {
                    if key.is_empty() {
                        return Err(ToolError::InvalidArgs("missing 'key'".into()));
                    }
                    let store = store.read().await;
                    match store.get(&key) {
                        Some(v) => Ok(v.clone()),
                        None => Ok(format!("(no memory for key '{}')", key)),
                    }
                }
                "list" => {
                    let store = store.read().await;
                    if store.is_empty() {
                        Ok("(no memories stored)".to_string())
                    } else {
                        let keys: Vec<&str> = store.keys().map(|s| s.as_str()).collect();
                        Ok(format!("Memories: {}", keys.join(", ")))
                    }
                }
                "delete" => {
                    if key.is_empty() {
                        return Err(ToolError::InvalidArgs("missing 'key'".into()));
                    }
                    let mut store = store.write().await;
                    match store.remove(&key) {
                        Some(_) => Ok(format!("Deleted memory '{}'", key)),
                        None => Ok(format!("(no memory for key '{}')", key)),
                    }
                }
                other => Err(ToolError::InvalidArgs(format!(
                    "unknown action '{}', expected save/read/list/delete",
                    other
                ))),
            }
        })
    }
}

// ---------------------------------------------------------------------------
// 内置工具：clarify（向用户提问澄清）
// ---------------------------------------------------------------------------

pub struct ClarifyTool;

impl ClarifyTool {
    pub fn new() -> Self {
        Self
    }

    pub async fn register(self, registry: Arc<ToolRegistry>) {
        let schema = ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "clarify".to_string(),
                description: "Ask the user a clarifying question when the request is ambiguous. The question will be presented to the user.".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "question": {
                            "type": "string",
                            "description": "The clarifying question to ask the user"
                        }
                    },
                    "required": ["question"]
                }),
            },
        };

        let handler = Arc::new(self);
        registry
            .register(RegisteredTool {
                name: "clarify".to_string(),
                description: "Ask user a clarifying question.".to_string(),
                schema,
                handler,
            })
            .await;
    }
}

impl Default for ClarifyTool {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolHandler for ClarifyTool {
    fn execute(
        &self,
        args: serde_json::Value,
        _ctx: ToolContext,
    ) -> BoxFuture<'_, Result<String, ToolError>> {
        let question = args["question"].as_str().unwrap_or("").to_string();

        Box::pin(async move {
            if question.is_empty() {
                return Err(ToolError::InvalidArgs("missing 'question'".into()));
            }
            // Phase 2: 返回问题作为工具结果，agent 会将其包含在回复中
            Ok(format!("[CLARIFY] {}", question))
        })
    }
}

// ---------------------------------------------------------------------------
// 便利函数：构建默认工具注册表（内置工具自动注册）
// ---------------------------------------------------------------------------

/// 构建并注册 Phase 2 的全部内置工具：terminal + read_file + write_file + web_fetch
/// 如有技能集合，额外注册 list_skills 工具
pub async fn default_registry() -> Arc<ToolRegistry> {
    default_registry_with_skills(Arc::new(SkillSet::new())).await
}

/// 带技能集合的默认注册表
pub async fn default_registry_with_skills(skills: Arc<SkillSet>) -> Arc<ToolRegistry> {
    let registry = Arc::new(ToolRegistry::new());

    // 注册 terminal 工具
    TerminalTool::new(TerminalBackend::default())
        .register(registry.clone())
        .await;

    // 注册 read_file 工具
    FileReadTool::new().register(registry.clone()).await;

    // 注册 write_file 工具
    FileWriteTool::new().register(registry.clone()).await;

    // 注册 web_fetch 工具
    WebFetchTool::new().register(registry.clone()).await;

    // 注册 memory 工具
    MemoryTool::new().register(registry.clone()).await;

    // 注册 clarify 工具
    ClarifyTool::new().register(registry.clone()).await;

    // 如果有技能，注册 list_skills 工具
    if !skills.is_empty() {
        SkillsTool::new(skills).register(registry.clone()).await;
    }

    registry
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_registry_register_and_dispatch() {
        let registry = ToolRegistry::new();
        let backend = TerminalBackend::default();
        let tool = TerminalTool::new(backend);

        let schema = ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "terminal".to_string(),
                description: "test".to_string(),
                parameters: serde_json::json!({}),
            },
        };

        let handler = Arc::new(tool);
        let registered = RegisteredTool {
            name: "terminal".to_string(),
            description: "test".to_string(),
            schema,
            handler,
        };

        registry.register(registered).await;

        let schemas = registry.get_schemas().await;
        assert_eq!(schemas.len(), 1);
        assert_eq!(schemas[0].function.name, "terminal");
    }

    #[tokio::test]
    async fn test_dispatch_not_found() {
        let registry = ToolRegistry::new();
        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch("nonexistent", serde_json::json!({}), ctx)
            .await;
        assert!(matches!(result, Err(ToolError::NotFound(_))));
    }

    #[tokio::test]
    async fn test_terminal_tool() {
        let registry = ToolRegistry::new();
        let backend = TerminalBackend::default();
        let tool = TerminalTool::new(backend);

        let schema = ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "terminal".to_string(),
                description: "test".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string"
                        }
                    },
                    "required": ["command"]
                }),
            },
        };

        let handler = Arc::new(tool);
        let registered = RegisteredTool {
            name: "terminal".to_string(),
            description: "test".to_string(),
            schema,
            handler,
        };

        registry.register(registered).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch(
                "terminal",
                serde_json::json!({"command": "echo hello world"}),
                ctx,
            )
            .await
            .unwrap();

        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(parsed["stdout"].as_str().unwrap().trim(), "hello world");
        assert_eq!(parsed["exit_code"], 0);
    }

    #[tokio::test]
    async fn test_terminal_tool_missing_args() {
        let registry = ToolRegistry::new();
        let backend = TerminalBackend::default();
        let tool = TerminalTool::new(backend);

        let schema = ToolSchema {
            r#type: "function".to_string(),
            function: eta_core::ToolFunctionSchema {
                name: "terminal".to_string(),
                description: "test".to_string(),
                parameters: serde_json::json!({}),
            },
        };

        let handler = Arc::new(tool);
        let registered = RegisteredTool {
            name: "terminal".to_string(),
            description: "test".to_string(),
            schema,
            handler,
        };

        registry.register(registered).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch("terminal", serde_json::json!({}), ctx)
            .await;

        assert!(matches!(result, Err(ToolError::InvalidArgs(_))));
    }

    #[tokio::test]
    async fn test_read_file_tool() {
        // 写一个临时文件然后读取
        let dir = std::env::temp_dir();
        let path = dir.join("eta_test_read_file.txt");
        tokio::fs::write(&path, "hello from file").await.unwrap();

        let registry = Arc::new(ToolRegistry::new());
        FileReadTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch(
                "read_file",
                serde_json::json!({"path": path.to_string_lossy()}),
                ctx,
            )
            .await
            .unwrap();

        assert_eq!(result, "hello from file");

        let _ = tokio::fs::remove_file(&path).await;
    }

    #[tokio::test]
    async fn test_read_file_missing_path() {
        let registry = Arc::new(ToolRegistry::new());
        FileReadTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch("read_file", serde_json::json!({}), ctx)
            .await;
        assert!(matches!(result, Err(ToolError::InvalidArgs(_))));
    }

    #[tokio::test]
    async fn test_read_file_nonexistent() {
        let registry = Arc::new(ToolRegistry::new());
        FileReadTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch(
                "read_file",
                serde_json::json!({"path": "/nonexistent/path/xyz123.txt"}),
                ctx,
            )
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_default_registry_has_all_tools() {
        let registry = default_registry().await;
        let schemas = registry.get_schemas().await;
        assert!(
            schemas.len() >= 6,
            "default_registry 应注册 terminal + read_file + write_file + web_fetch + memory + clarify"
        );
        let names: Vec<&str> = schemas.iter().map(|s| s.function.name.as_str()).collect();
        assert!(names.contains(&"terminal"));
        assert!(names.contains(&"read_file"));
        assert!(names.contains(&"write_file"));
        assert!(names.contains(&"web_fetch"));
        assert!(names.contains(&"memory"));
        assert!(names.contains(&"clarify"));
    }

    #[tokio::test]
    async fn test_memory_tool_save_and_read() {
        let registry = Arc::new(ToolRegistry::new());
        MemoryTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        // 保存
        let result = registry
            .dispatch(
                "memory",
                serde_json::json!({"action": "save", "key": "user_name", "value": "Alice"}),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert!(result.contains("Saved"));

        // 读取
        let result = registry
            .dispatch(
                "memory",
                serde_json::json!({"action": "read", "key": "user_name"}),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert_eq!(result, "Alice");
    }

    #[tokio::test]
    async fn test_memory_tool_list() {
        let registry = Arc::new(ToolRegistry::new());
        MemoryTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        // 空列表
        let result = registry
            .dispatch("memory", serde_json::json!({"action": "list"}), ctx.clone())
            .await
            .unwrap();
        assert!(result.contains("no memories"));

        // 存两条
        registry
            .dispatch(
                "memory",
                serde_json::json!({"action": "save", "key": "a", "value": "1"}),
                ctx.clone(),
            )
            .await
            .unwrap();
        registry
            .dispatch(
                "memory",
                serde_json::json!({"action": "save", "key": "b", "value": "2"}),
                ctx.clone(),
            )
            .await
            .unwrap();

        let result = registry
            .dispatch("memory", serde_json::json!({"action": "list"}), ctx)
            .await
            .unwrap();
        assert!(result.contains("a"));
        assert!(result.contains("b"));
    }

    #[tokio::test]
    async fn test_memory_tool_delete() {
        let registry = Arc::new(ToolRegistry::new());
        MemoryTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        registry
            .dispatch(
                "memory",
                serde_json::json!({"action": "save", "key": "temp", "value": "data"}),
                ctx.clone(),
            )
            .await
            .unwrap();

        let result = registry
            .dispatch(
                "memory",
                serde_json::json!({"action": "delete", "key": "temp"}),
                ctx,
            )
            .await
            .unwrap();
        assert!(result.contains("Deleted"));
    }

    #[tokio::test]
    async fn test_clarify_tool() {
        let registry = Arc::new(ToolRegistry::new());
        ClarifyTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch(
                "clarify",
                serde_json::json!({"question": "Which file do you want me to read?"}),
                ctx,
            )
            .await
            .unwrap();

        assert!(result.contains("[CLARIFY]"));
        assert!(result.contains("Which file"));
    }

    #[tokio::test]
    async fn test_clarify_missing_question() {
        let registry = Arc::new(ToolRegistry::new());
        ClarifyTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch("clarify", serde_json::json!({}), ctx)
            .await;
        assert!(matches!(result, Err(ToolError::InvalidArgs(_))));
    }

    #[tokio::test]
    async fn test_write_file_tool() {
        let path = std::env::temp_dir().join("eta_test_write_file.txt");

        let registry = Arc::new(ToolRegistry::new());
        FileWriteTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch(
                "write_file",
                serde_json::json!({"path": path.to_string_lossy(), "content": "written by eta"}),
                ctx,
            )
            .await
            .unwrap();

        assert!(result.contains("wrote"));
        assert!(result.contains("bytes"));

        // 验证文件内容
        let content = tokio::fs::read_to_string(&path).await.unwrap();
        assert_eq!(content, "written by eta");

        let _ = tokio::fs::remove_file(&path).await;
    }

    #[tokio::test]
    async fn test_write_file_missing_args() {
        let registry = Arc::new(ToolRegistry::new());
        FileWriteTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch("write_file", serde_json::json!({}), ctx)
            .await;
        assert!(matches!(result, Err(ToolError::InvalidArgs(_))));
    }

    #[tokio::test]
    async fn test_write_file_creates_parent_dirs() {
        let dir = std::env::temp_dir().join("eta_test_write_dirs");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("sub").join("deep").join("file.txt");

        let registry = Arc::new(ToolRegistry::new());
        FileWriteTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch(
                "write_file",
                serde_json::json!({"path": path.to_string_lossy(), "content": "nested"}),
                ctx,
            )
            .await;

        assert!(result.is_ok());
        assert!(path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_web_fetch_missing_url() {
        let registry = Arc::new(ToolRegistry::new());
        WebFetchTool::new().register(registry.clone()).await;

        let ctx = ToolContext {
            session_id: "test".into(),
            work_dir: "/tmp".into(),
        };

        let result = registry
            .dispatch("web_fetch", serde_json::json!({}), ctx)
            .await;
        assert!(matches!(result, Err(ToolError::InvalidArgs(_))));
    }
}
