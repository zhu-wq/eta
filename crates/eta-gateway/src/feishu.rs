use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::RwLock;

use eta_config::FeishuConfig;

use crate::gateway::{Gateway, GatewayError, IncomingMessage, PlatformAdapter};

// ---------------------------------------------------------------------------
// 飞书错误
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum FeishuError {
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("API error (code {code}): {msg}")]
    Api { code: i32, msg: String },

    #[error("token not available, authentication may have failed")]
    NoToken,

    #[error("invalid event format: {0}")]
    InvalidEvent(String),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

// ---------------------------------------------------------------------------
// Token 管理器
// ---------------------------------------------------------------------------

struct TokenManager {
    app_id: String,
    app_secret: String,
    api_base: String,
    http: reqwest::Client,
    token: RwLock<Option<(String, Instant)>>, // (token, expires_at)
}

impl TokenManager {
    fn new(app_id: &str, app_secret: &str, api_base: &str) -> Self {
        Self {
            app_id: app_id.to_string(),
            app_secret: app_secret.to_string(),
            api_base: api_base.to_string(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .expect("valid reqwest client"),
            token: RwLock::new(None),
        }
    }

    /// 获取有效的 tenant_access_token，必要时刷新
    async fn get_token(&self) -> Result<String, FeishuError> {
        {
            let token = self.token.read().await;
            if let Some((t, expires_at)) = &*token {
                // 提前 5 分钟刷新
                if Instant::now() < *expires_at {
                    return Ok(t.clone());
                }
            }
        }

        // 刷新 token
        let url = format!("{}/auth/v3/tenant_access_token/internal", self.api_base);
        let body = serde_json::json!({
            "app_id": self.app_id,
            "app_secret": self.app_secret,
        });

        let resp: serde_json::Value = self
            .http
            .post(&url)
            .json(&body)
            .send()
            .await?
            .json()
            .await?;
        let code = resp["code"].as_i64().unwrap_or(-1);
        if code != 0 {
            return Err(FeishuError::Api {
                code: code as i32,
                msg: resp["msg"].as_str().unwrap_or("unknown").to_string(),
            });
        }

        let token_str = resp["tenant_access_token"]
            .as_str()
            .ok_or(FeishuError::NoToken)?
            .to_string();
        let expire = resp["expire"].as_i64().unwrap_or(7200) as u64;
        let expires_at = Instant::now() + Duration::from_secs(expire.saturating_sub(300));

        let mut token = self.token.write().await;
        *token = Some((token_str.clone(), expires_at));

        Ok(token_str)
    }
}

// ---------------------------------------------------------------------------
// 飞书平台适配器
// ---------------------------------------------------------------------------

pub struct FeishuAdapter {
    config: FeishuConfig,
    token_manager: TokenManager,
    http: reqwest::Client,
}

impl FeishuAdapter {
    pub fn new(config: FeishuConfig) -> Self {
        let api_base = config.api_base.clone();
        let token_manager = TokenManager::new(&config.app_id, &config.app_secret, &api_base);
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("valid reqwest client");
        Self {
            config,
            token_manager,
            http,
        }
    }

    /// 发送文本消息到指定 chat_id
    async fn send_text(&self, chat_id: &str, text: &str) -> Result<(), FeishuError> {
        let token = self.token_manager.get_token().await?;

        let url = format!(
            "{}/im/v1/messages?receive_id_type=chat_id",
            self.config.api_base
        );
        let content = serde_json::json!({"text": text}).to_string();

        let body = serde_json::json!({
            "receive_id": chat_id,
            "msg_type": "text",
            "content": content,
        });

        let resp = self
            .http
            .post(&url)
            .header("Authorization", format!("Bearer {}", token))
            .json(&body)
            .send()
            .await?;

        let resp_json: serde_json::Value = resp.json().await?;
        let code = resp_json["code"].as_i64().unwrap_or(-1);
        if code != 0 {
            tracing::error!(target: "eta.feishu", code = code, msg = %resp_json["msg"], "send message failed");
            return Err(FeishuError::Api {
                code: code as i32,
                msg: resp_json["msg"].as_str().unwrap_or("unknown").to_string(),
            });
        }

        Ok(())
    }

    /// 解析飞书事件回调
    pub fn parse_event(body: &str, verification_token: &str) -> Result<FeishuEvent, FeishuError> {
        let value: serde_json::Value = serde_json::from_str(body)?;

        // 事件验证（对所有事件类型都检查 token）
        if let Some(token) = value["token"].as_str() {
            if !verification_token.is_empty() && token != verification_token {
                return Err(FeishuError::InvalidEvent("token mismatch".into()));
            }
        }

        // URL 验证挑战
        if value["type"].as_str() == Some("url_verification") {
            let challenge = value["challenge"]
                .as_str()
                .ok_or(FeishuError::InvalidEvent("missing challenge".into()))?
                .to_string();
            return Ok(FeishuEvent::UrlVerification { challenge });
        }

        // 消息事件
        let event = &value["event"];
        if event.is_object() {
            let message = &event["message"];
            let sender = &event["sender"];

            let chat_id = message["chat_id"].as_str().unwrap_or("").to_string();

            let sender_id = sender["sender_id"]["open_id"]
                .as_str()
                .or_else(|| sender["sender_id"]["union_id"].as_str())
                .unwrap_or("unknown")
                .to_string();

            // 解析消息内容（飞书消息 content 是 JSON 字符串）
            let content_str = message["content"].as_str().unwrap_or("{}");

            let text = parse_message_content(content_str);

            // 消息类型
            let msg_type = message["message_type"]
                .as_str()
                .unwrap_or("text")
                .to_string();

            if msg_type == "text" && !text.is_empty() {
                return Ok(FeishuEvent::Message {
                    chat_id,
                    sender_id,
                    text,
                });
            }
        }

        Ok(FeishuEvent::Other)
    }

    /// 启动 webhook 服务器接收飞书事件
    pub async fn start_webhook(
        config: FeishuConfig,
        gateway: Arc<Gateway>,
    ) -> Result<(), FeishuError> {
        use axum::routing::post;

        let port = config.webhook_port;
        let state = Arc::new((config, gateway));

        let app = axum::Router::new()
            .route("/webhook", post(webhook_handler))
            .with_state(state);

        tracing::info!(target: "eta.feishu", port = port, "starting Feishu webhook server");

        let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{}", port))
            .await
            .map_err(|e| FeishuError::InvalidEvent(format!("bind failed: {}", e)))?;

        axum::serve(listener, app)
            .await
            .map_err(|e| FeishuError::InvalidEvent(format!("server error: {}", e)))?;

        Ok(())
    }
}

/// Axum webhook handler
async fn webhook_handler(
    axum::extract::State(state): axum::extract::State<Arc<(FeishuConfig, Arc<Gateway>)>>,
    body: String,
) -> Result<(axum::http::StatusCode, axum::Json<serde_json::Value>), (axum::http::StatusCode, String)>
{
    let (config, gateway) = &*state;

    tracing::debug!(target: "eta.feishu", body_len = body.len(), "received webhook event");

    match FeishuAdapter::parse_event(&body, &config.verification_token) {
        Ok(FeishuEvent::UrlVerification { challenge }) => {
            // 返回 challenge 完成验证
            Ok((
                axum::http::StatusCode::OK,
                axum::Json(serde_json::json!({"challenge": challenge})),
            ))
        }
        Ok(FeishuEvent::Message {
            chat_id,
            sender_id,
            text,
        }) => {
            tracing::info!(
                target: "eta.feishu",
                chat_id = %chat_id,
                sender = %sender_id,
                text_len = text.len(),
                "received message event"
            );

            // 异步处理消息（不阻塞 webhook 响应）
            let gateway = gateway.clone();
            let chat_id_reply = chat_id.clone();
            tokio::spawn(async move {
                let msg = IncomingMessage {
                    platform: "feishu".to_string(),
                    session_id: format!("feishu:{}", chat_id_reply),
                    sender: sender_id,
                    content: text,
                    reply_target: chat_id_reply,
                };

                if let Err(e) = gateway.handle_and_reply(msg).await {
                    tracing::error!(target: "eta.feishu", error = %e, "failed to handle message");
                }
            });

            Ok((
                axum::http::StatusCode::OK,
                axum::Json(serde_json::json!({"code": 0})),
            ))
        }
        Ok(FeishuEvent::Other) => Ok((
            axum::http::StatusCode::OK,
            axum::Json(serde_json::json!({"code": 0})),
        )),
        Err(e) => {
            tracing::warn!(target: "eta.feishu", error = %e, "failed to parse event");
            Ok((
                axum::http::StatusCode::OK,
                axum::Json(serde_json::json!({"code": 0})),
            ))
        }
    }
}

impl PlatformAdapter for FeishuAdapter {
    fn name(&self) -> &str {
        "feishu"
    }

    fn send_message(
        &self,
        target: &str,
        content: &str,
    ) -> futures_core::future::BoxFuture<'_, Result<(), GatewayError>> {
        let target = target.to_string();
        let content = content.to_string();
        Box::pin(async move {
            self.send_text(&target, &content)
                .await
                .map_err(|e| GatewayError::Send(e.to_string()))
        })
    }
}

// ---------------------------------------------------------------------------
// 飞书事件类型
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum FeishuEvent {
    /// URL 验证挑战
    UrlVerification { challenge: String },
    /// 文本消息
    Message {
        chat_id: String,
        sender_id: String,
        text: String,
    },
    /// 其他事件（忽略）
    Other,
}

// ---------------------------------------------------------------------------
// 辅助函数
// ---------------------------------------------------------------------------

/// 解析飞书消息 content（JSON 字符串）中的文本
fn parse_message_content(content_str: &str) -> String {
    if let Ok(content) = serde_json::from_str::<serde_json::Value>(content_str) {
        if let Some(text) = content["text"].as_str() {
            // 去掉 @机器人 的 mentions 前缀
            return text.trim().to_string();
        }
    }
    // 如果不是 JSON，直接返回
    content_str.to_string()
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_url_verification() {
        let body = r#"{"challenge":"ajls384kdjx98XX","token":"xxxxxx","type":"url_verification"}"#;
        let event = FeishuAdapter::parse_event(body, "xxxxxx").unwrap();
        match event {
            FeishuEvent::UrlVerification { challenge } => {
                assert_eq!(challenge, "ajls384kdjx98XX");
            }
            _ => panic!("expected UrlVerification"),
        }
    }

    #[test]
    fn test_parse_url_verification_token_mismatch() {
        let body = r#"{"challenge":"abc","token":"wrong","type":"url_verification"}"#;
        let result = FeishuAdapter::parse_event(body, "correct_token");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_message_event() {
        let body = r#"{
            "token": "xxxxxx",
            "event": {
                "sender": {
                    "sender_id": {
                        "open_id": "ou_xxxx"
                    }
                },
                "message": {
                    "chat_id": "oc_xxxx",
                    "message_type": "text",
                    "content": "{\"text\":\"Hello eta\"}"
                }
            }
        }"#;

        let event = FeishuAdapter::parse_event(body, "xxxxxx").unwrap();
        match event {
            FeishuEvent::Message {
                chat_id,
                sender_id,
                text,
            } => {
                assert_eq!(chat_id, "oc_xxxx");
                assert_eq!(sender_id, "ou_xxxx");
                assert_eq!(text, "Hello eta");
            }
            _ => panic!("expected Message event"),
        }
    }

    #[test]
    fn test_parse_message_event_no_token_check() {
        // verification_token 为空时跳过验证
        let body = r#"{
            "event": {
                "sender": {
                    "sender_id": {"open_id": "ou_test"}
                },
                "message": {
                    "chat_id": "oc_test",
                    "message_type": "text",
                    "content": "{\"text\":\"hi\"}"
                }
            }
        }"#;

        let event = FeishuAdapter::parse_event(body, "").unwrap();
        assert!(matches!(event, FeishuEvent::Message { .. }));
    }

    #[test]
    fn test_parse_non_text_message_ignored() {
        let body = r#"{
            "token": "xxx",
            "event": {
                "sender": {"sender_id": {"open_id": "ou_x"}},
                "message": {
                    "chat_id": "oc_x",
                    "message_type": "image",
                    "content": "{\"image_key\":\"img_xxx\"}"
                }
            }
        }"#;

        let event = FeishuAdapter::parse_event(body, "xxx").unwrap();
        assert!(matches!(event, FeishuEvent::Other));
    }

    #[test]
    fn test_parse_invalid_json() {
        let result = FeishuAdapter::parse_event("not json", "");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_message_content() {
        let text = parse_message_content(r#"{"text":"Hello world"}"#);
        assert_eq!(text, "Hello world");
    }

    #[test]
    fn test_parse_message_content_with_mention() {
        let text = parse_message_content(r#"{"text":"@_user_1 do something"}"#);
        assert_eq!(text, "@_user_1 do something");
    }

    #[test]
    fn test_parse_message_content_plain_string() {
        let text = parse_message_content("just text");
        assert_eq!(text, "just text");
    }

    #[test]
    fn test_feishu_config_default_port() {
        let yaml = r#"
app_id: test
app_secret: secret
"#;
        let config: FeishuConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.webhook_port, 9806);
        assert_eq!(config.api_base, "https://open.feishu.cn/open-apis");
    }

    #[test]
    fn test_feishu_config_custom_port() {
        let yaml = r#"
app_id: test
app_secret: secret
webhook_port: 8080
"#;
        let config: FeishuConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.webhook_port, 8080);
    }

    #[test]
    fn test_feishu_adapter_name() {
        let config = FeishuConfig {
            app_id: "test".to_string(),
            app_secret: "secret".to_string(),
            verification_token: String::new(),
            encrypt_key: None,
            webhook_port: 9806,
            api_base: "https://open.feishu.cn/open-apis".to_string(),
        };
        let adapter = FeishuAdapter::new(config);
        assert_eq!(adapter.name(), "feishu");
    }
}
