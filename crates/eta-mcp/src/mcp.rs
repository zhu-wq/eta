use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{Mutex, RwLock};

use eta_config::McpServerConfig;
use eta_core::ToolSchema;
use eta_tools::{RegisteredTool, ToolContext, ToolError, ToolHandler, ToolRegistry};

// ---------------------------------------------------------------------------
// JSON-RPC 2.0 消息类型
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

// ---------------------------------------------------------------------------
// MCP 工具类型
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, rename = "inputSchema")]
    pub input_schema: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolResult {
    #[serde(default)]
    pub content: Vec<McpContent>,
    #[serde(default)]
    pub is_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpContent {
    #[serde(rename = "type")]
    pub content_type: String,
    #[serde(default)]
    pub text: String,
}

// ---------------------------------------------------------------------------
// MCP 错误
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("failed to spawn MCP server '{0}': {1}")]
    Spawn(String, std::io::Error),

    #[error("MCP server '{0}' communication error: {1}")]
    Communication(String, String),

    #[error("JSON-RPC error from '{server}' (code {code}): {message}")]
    JsonRpc {
        server: String,
        code: i32,
        message: String,
    },

    #[error("MCP server '{0}' not found")]
    ServerNotFound(String),

    #[error("tool '{tool}' not found on server '{server}'")]
    ToolNotFound { server: String, tool: String },

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

// ---------------------------------------------------------------------------
// MCP 客户端（单个服务器连接）
// ---------------------------------------------------------------------------

pub struct McpClient {
    server_name: String,
    child: Child,
    stdin: Mutex<ChildStdin>,
    stdout: Mutex<BufReader<ChildStdout>>,
    next_id: Mutex<u64>,
    initialized: bool,
}

impl McpClient {
    /// 启动并连接 MCP 服务器
    pub async fn connect(name: &str, config: &McpServerConfig) -> Result<Self, McpError> {
        let mut child = tokio::process::Command::new(&config.command)
            .args(&config.args)
            .envs(&config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| McpError::Spawn(name.to_string(), e))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpError::Communication(name.to_string(), "no stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpError::Communication(name.to_string(), "no stdout".into()))?;

        let client = Self {
            server_name: name.to_string(),
            child,
            stdin: Mutex::new(stdin),
            stdout: Mutex::new(BufReader::new(stdout)),
            next_id: Mutex::new(1),
            initialized: false,
        };

        // 执行 initialize 握手
        client.initialize().await?;

        Ok(client)
    }

    /// MCP initialize 握手
    async fn initialize(&self) -> Result<(), McpError> {
        let params = serde_json::json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {
                "name": "eta",
                "version": env!("CARGO_PKG_VERSION")
            }
        });

        let response = self.request("initialize", Some(params)).await?;

        tracing::info!(
            target: "eta.mcp",
            server = %self.server_name,
            "MCP server initialized: {:?}",
            response
        );

        // 发送 initialized 通知
        self.notify("notifications/initialized", None).await?;

        Ok(())
    }

    /// 发送 JSON-RPC 请求并等待响应
    async fn request(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, McpError> {
        let id = {
            let mut next = self.next_id.lock().await;
            let current = *next;
            *next += 1;
            current
        };

        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.to_string(),
            params,
        };

        let line = serde_json::to_string(&req)? + "\n";

        {
            let mut stdin = self.stdin.lock().await;
            stdin
                .write_all(line.as_bytes())
                .await
                .map_err(|e| McpError::Communication(self.server_name.clone(), e.to_string()))?;
            stdin
                .flush()
                .await
                .map_err(|e| McpError::Communication(self.server_name.clone(), e.to_string()))?;
        }

        // 读取响应行
        let response_line = {
            let mut stdout = self.stdout.lock().await;
            let mut buf = String::new();
            let n = stdout
                .read_line(&mut buf)
                .await
                .map_err(|e| McpError::Communication(self.server_name.clone(), e.to_string()))?;
            if n == 0 {
                return Err(McpError::Communication(
                    self.server_name.clone(),
                    "server closed connection".into(),
                ));
            }
            buf
        };

        let response: JsonRpcResponse = serde_json::from_str(response_line.trim())?;

        if let Some(error) = response.error {
            return Err(McpError::JsonRpc {
                server: self.server_name.clone(),
                code: error.code,
                message: error.message,
            });
        }

        response.result.ok_or_else(|| {
            McpError::Communication(self.server_name.clone(), "response has no result".into())
        })
    }

    /// 发送 JSON-RPC 通知（不等待响应）
    async fn notify(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<(), McpError> {
        let notification = JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: method.to_string(),
            params,
        };

        let line = serde_json::to_string(&notification)? + "\n";
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| McpError::Communication(self.server_name.clone(), e.to_string()))?;
        stdin
            .flush()
            .await
            .map_err(|e| McpError::Communication(self.server_name.clone(), e.to_string()))?;

        Ok(())
    }

    /// 列出服务器提供的工具
    pub async fn list_tools(&self) -> Result<Vec<McpTool>, McpError> {
        let result = self.request("tools/list", None).await?;
        let tools_value = &result["tools"];
        let tools: Vec<McpTool> = serde_json::from_value(tools_value.clone()).unwrap_or_default();
        Ok(tools)
    }

    /// 调用工具
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<String, McpError> {
        let params = serde_json::json!({
            "name": name,
            "arguments": arguments
        });

        let result = self.request("tools/call", Some(params)).await?;
        let tool_result: McpToolResult = serde_json::from_value(result).unwrap_or(McpToolResult {
            content: vec![],
            is_error: true,
        });

        // 拼接所有 text 内容
        let output: String = tool_result
            .content
            .iter()
            .filter(|c| c.content_type == "text")
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        if tool_result.is_error {
            Err(McpError::JsonRpc {
                server: self.server_name.clone(),
                code: -1,
                message: output,
            })
        } else {
            Ok(output)
        }
    }

    /// 服务器名称
    pub fn name(&self) -> &str {
        &self.server_name
    }

    /// 关闭连接（杀子进程）
    pub async fn shutdown(&mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

// ---------------------------------------------------------------------------
// MCP 工具 Handler（适配 ToolRegistry）
// ---------------------------------------------------------------------------

/// 将单个 MCP 工具适配为 ToolHandler
struct McpToolHandler {
    server_name: String,
    tool_name: String,
    client: Arc<McpClient>,
}

impl ToolHandler for McpToolHandler {
    fn execute(
        &self,
        args: serde_json::Value,
        _ctx: ToolContext,
    ) -> futures_core::future::BoxFuture<'_, Result<String, ToolError>> {
        let client = self.client.clone();
        let tool_name = self.tool_name.clone();
        let server_name = self.server_name.clone();

        Box::pin(async move {
            client
                .call_tool(&tool_name, args)
                .await
                .map_err(|e| ToolError::Execution(format!("MCP[{}]: {}", server_name, e)))
        })
    }
}

// ---------------------------------------------------------------------------
// MCP 管理器（多服务器）
// ---------------------------------------------------------------------------

pub struct McpManager {
    clients: RwLock<HashMap<String, Arc<McpClient>>>,
    registry: Arc<ToolRegistry>,
}

impl McpManager {
    pub fn new(registry: Arc<ToolRegistry>) -> Self {
        Self {
            clients: RwLock::new(HashMap::new()),
            registry,
        }
    }

    /// 从配置加载所有 MCP 服务器
    pub async fn load_from_config(
        &self,
        config: &HashMap<String, McpServerConfig>,
    ) -> Result<(), Vec<(String, McpError)>> {
        let mut errors = Vec::new();
        for (name, cfg) in config {
            if let Err(e) = self.add_server(name, cfg).await {
                errors.push((name.clone(), e));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// 添加并连接一个 MCP 服务器，自动注册其工具到 ToolRegistry
    pub async fn add_server(&self, name: &str, config: &McpServerConfig) -> Result<(), McpError> {
        tracing::info!(target: "eta.mcp", server = name, "connecting to MCP server");

        let client = Arc::new(McpClient::connect(name, config).await?);

        // 列出工具并注册到 registry
        let tools = client.list_tools().await?;
        tracing::info!(
            target: "eta.mcp",
            server = name,
            tool_count = tools.len(),
            "MCP server tools listed"
        );

        for tool in tools {
            let registered_name = format!("mcp__{}__{}", name, tool.name);
            let schema = ToolSchema {
                r#type: "function".to_string(),
                function: eta_core::ToolFunctionSchema {
                    name: registered_name.clone(),
                    description: if tool.description.is_empty() {
                        format!("MCP tool: {}", tool.name)
                    } else {
                        tool.description
                    },
                    parameters: if tool.input_schema.is_null() {
                        serde_json::json!({"type": "object", "properties": {}})
                    } else {
                        tool.input_schema
                    },
                },
            };

            let handler = Arc::new(McpToolHandler {
                server_name: name.to_string(),
                tool_name: tool.name,
                client: client.clone(),
            });

            self.registry
                .register(RegisteredTool {
                    name: registered_name.clone(),
                    description: format!("MCP[{}]", name),
                    schema,
                    handler,
                })
                .await;

            tracing::debug!(
                target: "eta.mcp",
                server = name,
                tool = %registered_name,
                "registered MCP tool"
            );
        }

        self.clients.write().await.insert(name.to_string(), client);
        Ok(())
    }

    /// 关闭所有服务器
    pub async fn shutdown_all(&self) {
        let mut clients = self.clients.write().await;
        for (_, client) in clients.drain() {
            // Arc 不能直接 get mut，这里 best-effort 关闭
            // 实际关闭由 kill_on_drop 处理
            tracing::info!(target: "eta.mcp", server = %client.name(), "shutting down");
        }
    }

    /// 已连接的服务器数量
    pub async fn server_count(&self) -> usize {
        self.clients.read().await.len()
    }

    /// 是否已连接指定服务器
    pub async fn has_server(&self, name: &str) -> bool {
        self.clients.read().await.contains_key(name)
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_jsonrpc_request_serialization() {
        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: 1,
            method: "tools/list".to_string(),
            params: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"method\":\"tools/list\""));
        assert!(json.contains("\"id\":1"));

        let deserialized: JsonRpcRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.method, "tools/list");
    }

    #[test]
    fn test_jsonrpc_request_with_params() {
        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: 2,
            method: "tools/call".to_string(),
            params: Some(serde_json::json!({"name": "echo", "arguments": {"msg": "hi"}})),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("echo"));
    }

    #[test]
    fn test_jsonrpc_response_success() {
        let json = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#;
        let resp: JsonRpcResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.id, 1);
        assert!(resp.result.is_some());
        assert!(resp.error.is_none());
    }

    #[test]
    fn test_jsonrpc_response_error() {
        let json =
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"Method not found"}}"#;
        let resp: JsonRpcResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.id, 2);
        assert!(resp.result.is_none());
        let error = resp.error.unwrap();
        assert_eq!(error.code, -32601);
        assert_eq!(error.message, "Method not found");
    }

    #[test]
    fn test_jsonrpc_notification() {
        let notif = JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "notifications/initialized".to_string(),
            params: None,
        };
        let json = serde_json::to_string(&notif).unwrap();
        // 通知不应有 id 字段
        assert!(!json.contains("\"id\""));
        assert!(json.contains("notifications/initialized"));
    }

    #[test]
    fn test_mcp_tool_deserialization() {
        let json = r#"{"name":"read_file","description":"Read a file","inputSchema":{"type":"object","properties":{"path":{"type":"string"}}}}"#;
        let tool: McpTool = serde_json::from_str(json).unwrap();
        assert_eq!(tool.name, "read_file");
        assert_eq!(tool.description, "Read a file");
        assert!(tool.input_schema.is_object());
    }

    #[test]
    fn test_mcp_tool_result_deserialization() {
        let json = r#"{"content":[{"type":"text","text":"hello world"}],"is_error":false}"#;
        let result: McpToolResult = serde_json::from_str(json).unwrap();
        assert_eq!(result.content.len(), 1);
        assert_eq!(result.content[0].text, "hello world");
        assert!(!result.is_error);
    }

    #[test]
    fn test_mcp_tool_result_error() {
        let json = r#"{"content":[{"type":"text","text":"tool failed"}],"is_error":true}"#;
        let result: McpToolResult = serde_json::from_str(json).unwrap();
        assert!(result.is_error);
    }

    #[test]
    fn test_mcp_content_text_extraction() {
        let content = vec![
            McpContent {
                content_type: "text".to_string(),
                text: "line1".to_string(),
            },
            McpContent {
                content_type: "text".to_string(),
                text: "line2".to_string(),
            },
            McpContent {
                content_type: "image".to_string(),
                text: String::new(),
            },
        ];
        let text: String = content
            .iter()
            .filter(|c| c.content_type == "text")
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(text, "line1\nline2");
    }

    #[tokio::test]
    async fn test_mcp_manager_creation() {
        let registry = Arc::new(ToolRegistry::new());
        let manager = McpManager::new(registry);
        assert_eq!(manager.server_count().await, 0);
        assert!(!manager.has_server("test").await);
    }

    #[test]
    fn test_tool_naming_convention() {
        // MCP 工具在 registry 中的命名：mcp__{server}__{tool}
        let name = format!("mcp__{}__{}", "filesystem", "read_file");
        assert_eq!(name, "mcp__filesystem__read_file");
    }
}
