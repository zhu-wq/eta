use std::path::Path;
use std::sync::Mutex;

use eta_core::{Message, Role, TokenUsage};

// ---------------------------------------------------------------------------
// 会话记录
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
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

// ---------------------------------------------------------------------------
// 状态错误
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("failed to open database {path}: {source}")]
    Open {
        path: String,
        source: rusqlite::Error,
    },

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("session '{0}' not found")]
    SessionNotFound(String),

    #[error("lock poisoned")]
    LockPoisoned,
}

// ---------------------------------------------------------------------------
// 会话存储
// ---------------------------------------------------------------------------

pub struct SessionStore {
    conn: Mutex<rusqlite::Connection>,
}

impl SessionStore {
    /// 打开或创建数据库
    pub fn open(path: &Path) -> Result<Self, StateError> {
        let conn = rusqlite::Connection::open(path).map_err(|e| StateError::Open {
            path: path.display().to_string(),
            source: e,
        })?;

        // 性能优化
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;",
        )?;

        let store = Self {
            conn: Mutex::new(conn),
        };
        store.run_migrations()?;
        Ok(store)
    }

    /// 内存数据库（用于测试）
    pub fn in_memory() -> Result<Self, StateError> {
        let conn = rusqlite::Connection::open_in_memory()?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.run_migrations()?;
        Ok(store)
    }

    /// 运行数据库迁移
    fn run_migrations(&self) -> Result<(), StateError> {
        let conn = self.conn.lock().map_err(|_| StateError::LockPoisoned)?;

        // 创建 migrations 表
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS _migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )?;

        // 获取当前版本
        let current_version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM _migrations",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);

        // 按版本顺序执行迁移
        let migrations = get_migrations();
        for (version, sql) in migrations.iter().enumerate() {
            let v = (version + 1) as i64;
            if v > current_version {
                tracing::info!(target: "eta.state", version = v, "applying migration");
                conn.execute_batch(sql)?;
                conn.execute(
                    "INSERT INTO _migrations (version, applied_at) VALUES (?1, ?2)",
                    rusqlite::params![v, chrono::Utc::now().to_rfc3339()],
                )?;
            }
        }

        Ok(())
    }

    /// 创建新会话
    pub fn create_session(&self, id: &str, model: &str) -> Result<(), StateError> {
        let conn = self.conn.lock().map_err(|_| StateError::LockPoisoned)?;
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO sessions (id, created_at, updated_at, model, turn_count, input_tokens, output_tokens)
             VALUES (?1, ?2, ?3, ?4, 0, 0, 0)",
            rusqlite::params![id, now, now, model],
        )?;
        Ok(())
    }

    /// 保存消息到会话
    pub fn save_message(
        &self,
        session_id: &str,
        seq: usize,
        msg: &Message,
    ) -> Result<(), StateError> {
        let conn = self.conn.lock().map_err(|_| StateError::LockPoisoned)?;
        let now = chrono::Utc::now().to_rfc3339();

        let role = match msg.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };

        let content = msg.content.as_ref().map(|c| c.as_str().to_string());
        let tool_calls = msg
            .tool_calls
            .as_ref()
            .map(|tc| serde_json::to_string(tc).unwrap_or_default());

        conn.execute(
            "INSERT INTO messages (session_id, seq, role, content, tool_calls, tool_call_id, name, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                session_id,
                seq as i64,
                role,
                content,
                tool_calls,
                msg.tool_call_id,
                msg.name,
                now,
            ],
        )?;

        // 更新会话的 updated_at
        conn.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            rusqlite::params![now, session_id],
        )?;

        Ok(())
    }

    /// 批量保存消息
    pub fn save_messages(&self, session_id: &str, messages: &[Message]) -> Result<(), StateError> {
        for (seq, msg) in messages.iter().enumerate() {
            self.save_message(session_id, seq, msg)?;
        }
        Ok(())
    }

    /// 加载会话的所有消息
    pub fn load_messages(&self, session_id: &str) -> Result<Vec<Message>, StateError> {
        let conn = self.conn.lock().map_err(|_| StateError::LockPoisoned)?;
        let mut stmt = conn.prepare(
            "SELECT role, content, tool_calls, tool_call_id, name
             FROM messages
             WHERE session_id = ?1
             ORDER BY seq ASC",
        )?;

        let messages = stmt
            .query_map(rusqlite::params![session_id], |row| {
                let role_str: String = row.get(0)?;
                let content: Option<String> = row.get(1)?;
                let tool_calls_str: Option<String> = row.get(2)?;
                let tool_call_id: Option<String> = row.get(3)?;
                let name: Option<String> = row.get(4)?;

                let role = match role_str.as_str() {
                    "system" => Role::System,
                    "user" => Role::User,
                    "assistant" => Role::Assistant,
                    "tool" => Role::Tool,
                    _ => Role::User,
                };

                let content = content.map(eta_core::MessageContent::Text);
                let tool_calls: Option<Vec<eta_core::ToolCall>> = tool_calls_str
                    .as_ref()
                    .and_then(|s| serde_json::from_str(s).ok());

                Ok(Message {
                    role,
                    content,
                    tool_calls,
                    tool_call_id,
                    name,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(messages)
    }

    /// 更新会话统计
    pub fn update_session_stats(
        &self,
        session_id: &str,
        turn_count: u32,
        usage: &TokenUsage,
    ) -> Result<(), StateError> {
        let conn = self.conn.lock().map_err(|_| StateError::LockPoisoned)?;
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE sessions
             SET updated_at = ?1, turn_count = ?2, input_tokens = ?3, output_tokens = ?4
             WHERE id = ?5",
            rusqlite::params![
                now,
                turn_count,
                usage.input_tokens,
                usage.output_tokens,
                session_id
            ],
        )?;
        Ok(())
    }

    /// 获取会话记录
    pub fn get_session(&self, session_id: &str) -> Result<SessionRecord, StateError> {
        let conn = self.conn.lock().map_err(|_| StateError::LockPoisoned)?;
        let record = conn
            .query_row(
                "SELECT id, created_at, updated_at, title, model, turn_count, input_tokens, output_tokens
                 FROM sessions WHERE id = ?1",
                rusqlite::params![session_id],
                |row| {
                    Ok(SessionRecord {
                        id: row.get(0)?,
                        created_at: row.get(1)?,
                        updated_at: row.get(2)?,
                        title: row.get(3)?,
                        model: row.get(4)?,
                        turn_count: row.get(5)?,
                        input_tokens: row.get(6)?,
                        output_tokens: row.get(7)?,
                    })
                },
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => {
                    StateError::SessionNotFound(session_id.to_string())
                }
                other => StateError::Db(other),
            })?;
        Ok(record)
    }

    /// 列出最近的会话
    pub fn list_sessions(&self, limit: usize) -> Result<Vec<SessionRecord>, StateError> {
        let conn = self.conn.lock().map_err(|_| StateError::LockPoisoned)?;
        let mut stmt = conn.prepare(
            "SELECT id, created_at, updated_at, title, model, turn_count, input_tokens, output_tokens
             FROM sessions
             ORDER BY updated_at DESC
             LIMIT ?1",
        )?;

        let sessions = stmt
            .query_map(rusqlite::params![limit as i64], |row| {
                Ok(SessionRecord {
                    id: row.get(0)?,
                    created_at: row.get(1)?,
                    updated_at: row.get(2)?,
                    title: row.get(3)?,
                    model: row.get(4)?,
                    turn_count: row.get(5)?,
                    input_tokens: row.get(6)?,
                    output_tokens: row.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(sessions)
    }

    /// 全文搜索消息（FTS5）
    pub fn search_messages(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchResult>, StateError> {
        let conn = self.conn.lock().map_err(|_| StateError::LockPoisoned)?;
        let mut stmt = conn.prepare(
            "SELECT m.session_id, m.role, m.content, m.created_at, bm25(messages_fts) as score
             FROM messages_fts
             JOIN messages m ON m.id = messages_fts.rowid
             WHERE messages_fts MATCH ?1
             ORDER BY score
             LIMIT ?2",
        )?;

        let results = stmt
            .query_map(rusqlite::params![query, limit as i64], |row| {
                Ok(SearchResult {
                    session_id: row.get(0)?,
                    role: row.get(1)?,
                    content: row.get(2).unwrap_or_default(),
                    created_at: row.get(3)?,
                    score: row.get(4).unwrap_or(0.0),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(results)
    }

    /// 删除会话及其消息
    pub fn delete_session(&self, session_id: &str) -> Result<(), StateError> {
        let conn = self.conn.lock().map_err(|_| StateError::LockPoisoned)?;
        conn.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            rusqlite::params![session_id],
        )?;
        conn.execute(
            "DELETE FROM sessions WHERE id = ?1",
            rusqlite::params![session_id],
        )?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 搜索结果
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub session_id: String,
    pub role: String,
    pub content: String,
    pub created_at: String,
    pub score: f64,
}

// ---------------------------------------------------------------------------
// 迁移脚本
// ---------------------------------------------------------------------------

fn get_migrations() -> Vec<&'static str> {
    vec![
        // V1: 初始 schema
        r#"
        CREATE TABLE sessions (
            id TEXT PRIMARY KEY,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            title TEXT,
            model TEXT,
            turn_count INTEGER DEFAULT 0,
            input_tokens INTEGER DEFAULT 0,
            output_tokens INTEGER DEFAULT 0
        );

        CREATE TABLE messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            seq INTEGER NOT NULL,
            role TEXT NOT NULL,
            content TEXT,
            tool_calls TEXT,
            tool_call_id TEXT,
            name TEXT,
            created_at TEXT NOT NULL,
            FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        );

        CREATE INDEX idx_messages_session ON messages(session_id);
        CREATE INDEX idx_messages_seq ON messages(session_id, seq);

        CREATE VIRTUAL TABLE messages_fts USING fts5(
            content,
            content='messages',
            content_rowid='id'
        );

        CREATE TRIGGER messages_ai AFTER INSERT ON messages BEGIN
            INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
        END;

        CREATE TRIGGER messages_ad AFTER DELETE ON messages BEGIN
            INSERT INTO messages_fts(messages_fts, rowid, content) VALUES('delete', old.id, old.content);
        END;

        CREATE TRIGGER messages_au AFTER UPDATE ON messages BEGIN
            INSERT INTO messages_fts(messages_fts, rowid, content) VALUES('delete', old.id, old.content);
            INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
        END;
        "#,
    ]
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use eta_core::{MessageContent, ToolCall, ToolFunction};

    fn make_store() -> SessionStore {
        SessionStore::in_memory().unwrap()
    }

    #[test]
    fn test_open_in_memory() {
        let store = make_store();
        // 迁移应已运行
        let count: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM _migrations", [], |row| row.get(0))
            .unwrap();
        assert!(count >= 1);
    }

    #[test]
    fn test_create_and_get_session() {
        let store = make_store();
        store.create_session("s1", "deepseek-chat").unwrap();

        let record = store.get_session("s1").unwrap();
        assert_eq!(record.id, "s1");
        assert_eq!(record.model, Some("deepseek-chat".to_string()));
        assert_eq!(record.turn_count, 0);
    }

    #[test]
    fn test_get_session_not_found() {
        let store = make_store();
        let result = store.get_session("nonexistent");
        assert!(matches!(result, Err(StateError::SessionNotFound(_))));
    }

    #[test]
    fn test_save_and_load_messages() {
        let store = make_store();
        store.create_session("s1", "test").unwrap();

        let messages = vec![
            Message::system("You are helpful."),
            Message::user("Hello"),
            Message::assistant("Hi there!"),
        ];

        store.save_messages("s1", &messages).unwrap();

        let loaded = store.load_messages("s1").unwrap();
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].role, Role::System);
        assert_eq!(loaded[1].role, Role::User);
        assert_eq!(loaded[2].role, Role::Assistant);
    }

    #[test]
    fn test_save_message_with_tool_calls() {
        let store = make_store();
        store.create_session("s1", "test").unwrap();

        let msg = Message {
            role: Role::Assistant,
            content: Some(MessageContent::Text("Let me check.".into())),
            tool_calls: Some(vec![ToolCall {
                id: "call_1".to_string(),
                r#type: "function".to_string(),
                function: ToolFunction {
                    name: "read_file".to_string(),
                    arguments: r#"{"path":"test.txt"}"#.to_string(),
                },
            }]),
            tool_call_id: None,
            name: None,
        };

        store.save_message("s1", 0, &msg).unwrap();

        let loaded = store.load_messages("s1").unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].tool_calls.is_some());
        let tc = loaded[0].tool_calls.clone().unwrap();
        assert_eq!(tc[0].function.name, "read_file");
    }

    #[test]
    fn test_update_session_stats() {
        let store = make_store();
        store.create_session("s1", "test").unwrap();

        let usage = TokenUsage {
            input_tokens: 100,
            output_tokens: 50,
            total_tokens: 150,
        };
        store.update_session_stats("s1", 5, &usage).unwrap();

        let record = store.get_session("s1").unwrap();
        assert_eq!(record.turn_count, 5);
        assert_eq!(record.input_tokens, 100);
        assert_eq!(record.output_tokens, 50);
    }

    #[test]
    fn test_list_sessions() {
        let store = make_store();
        store.create_session("s1", "test").unwrap();
        store.create_session("s2", "test").unwrap();

        let sessions = store.list_sessions(10).unwrap();
        assert_eq!(sessions.len(), 2);
    }

    #[test]
    fn test_list_sessions_limit() {
        let store = make_store();
        store.create_session("s1", "test").unwrap();
        store.create_session("s2", "test").unwrap();
        store.create_session("s3", "test").unwrap();

        let sessions = store.list_sessions(2).unwrap();
        assert_eq!(sessions.len(), 2);
    }

    #[test]
    fn test_delete_session() {
        let store = make_store();
        store.create_session("s1", "test").unwrap();
        store.save_message("s1", 0, &Message::user("hi")).unwrap();

        store.delete_session("s1").unwrap();

        assert!(store.get_session("s1").is_err());
        let messages = store.load_messages("s1").unwrap();
        assert_eq!(messages.len(), 0);
    }

    #[test]
    fn test_search_messages() {
        let store = make_store();
        store.create_session("s1", "test").unwrap();

        store
            .save_message("s1", 0, &Message::user("Tell me about Rust programming"))
            .unwrap();
        store
            .save_message("s1", 1, &Message::assistant("Rust is a systems language"))
            .unwrap();
        store
            .save_message("s1", 2, &Message::user("What about Python?"))
            .unwrap();

        let results = store.search_messages("Rust", 10).unwrap();
        assert!(!results.is_empty(), "应搜索到包含 'Rust' 的消息");
        assert!(results.iter().any(|r| r.content.contains("Rust")));
    }

    #[test]
    fn test_search_messages_no_match() {
        let store = make_store();
        store.create_session("s1", "test").unwrap();
        store
            .save_message("s1", 0, &Message::user("hello world"))
            .unwrap();

        let results = store.search_messages("nonexistent_xyz", 10).unwrap();
        assert_eq!(results.len(), 0);
    }

    #[test]
    fn test_migration_idempotent() {
        let store = make_store();
        // 再次运行迁移应无副作用
        store.run_migrations().unwrap();

        let count: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM _migrations", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1, "迁移不应重复执行");
    }
}
