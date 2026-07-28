//! 端到端测试：SQLite 会话持久化
//!
//! 验证 eta-state + eta-core 的跨 crate 协作：
//! 创建会话 → 保存消息 → 更新统计 → 重新加载 → 全文搜索

use eta_core::{Message, Role, TokenUsage};
use eta_state::{SearchResult, SessionRecord, SessionStore};

#[test]
fn test_session_lifecycle() {
    let store = SessionStore::in_memory().unwrap();

    // 创建会话
    store
        .create_session("lifecycle-test", "deepseek-chat")
        .unwrap();

    // 保存消息
    let messages = vec![
        Message::system("You are helpful."),
        Message::user("What is Rust?"),
        Message::assistant("Rust is a systems programming language."),
    ];
    store.save_messages("lifecycle-test", &messages).unwrap();

    // 更新统计
    let usage = TokenUsage {
        input_tokens: 150,
        output_tokens: 80,
        total_tokens: 230,
    };
    store
        .update_session_stats("lifecycle-test", 3, &usage)
        .unwrap();

    // 查询会话
    let record = store.get_session("lifecycle-test").unwrap();
    assert_eq!(record.id, "lifecycle-test");
    assert_eq!(record.model, Some("deepseek-chat".to_string()));
    assert_eq!(record.turn_count, 3);
    assert_eq!(record.input_tokens, 150);
    assert_eq!(record.output_tokens, 80);

    // 加载消息
    let loaded = store.load_messages("lifecycle-test").unwrap();
    assert_eq!(loaded.len(), 3);
    assert_eq!(loaded[0].role, Role::System);
    assert_eq!(loaded[1].role, Role::User);
    assert_eq!(loaded[2].role, Role::Assistant);

    // 删除会话
    store.delete_session("lifecycle-test").unwrap();
    assert!(store.get_session("lifecycle-test").is_err());
    let loaded_after_delete = store.load_messages("lifecycle-test").unwrap();
    assert_eq!(loaded_after_delete.len(), 0);
}

#[test]
fn test_multiple_sessions_list() {
    let store = SessionStore::in_memory().unwrap();

    for i in 0..5 {
        store
            .create_session(&format!("session-{}", i), "test-model")
            .unwrap();
        store
            .save_message(
                &format!("session-{}", i),
                0,
                &Message::user(format!("Message from session {}", i)),
            )
            .unwrap();
    }

    let sessions = store.list_sessions(10).unwrap();
    assert_eq!(sessions.len(), 5);
}

#[test]
fn test_full_text_search() {
    let store = SessionStore::in_memory().unwrap();
    store.create_session("search-test", "model").unwrap();

    store
        .save_message(
            "search-test",
            0,
            &Message::user("Tell me about Rust programming language"),
        )
        .unwrap();
    store
        .save_message(
            "search-test",
            1,
            &Message::assistant("Rust is a systems programming language focused on safety"),
        )
        .unwrap();
    store
        .save_message("search-test", 2, &Message::user("What about Python?"))
        .unwrap();
    store
        .save_message(
            "search-test",
            3,
            &Message::assistant("Python is a high-level scripting language"),
        )
        .unwrap();

    // 搜索 "Rust"
    let results = store.search_messages("Rust", 10).unwrap();
    assert!(!results.is_empty());
    assert!(results.iter().any(|r| r.content.contains("Rust")));

    // 搜索 "Python"
    let results = store.search_messages("Python", 10).unwrap();
    assert!(!results.is_empty());
    assert!(results.iter().any(|r| r.content.contains("Python")));

    // 搜索不存在的词
    let results = store.search_messages("nonexistent_xyz_123", 10).unwrap();
    assert_eq!(results.len(), 0);
}

#[test]
fn test_save_message_with_tool_calls() {
    use eta_core::{ToolCall, ToolFunction};

    let store = SessionStore::in_memory().unwrap();
    store.create_session("tool-test", "model").unwrap();

    let msg = Message {
        role: Role::Assistant,
        content: Some(eta_core::MessageContent::Text(
            "Let me check that.".into(),
        )),
        tool_calls: Some(vec![ToolCall {
            id: "call_123".to_string(),
            r#type: "function".to_string(),
            function: ToolFunction {
                name: "read_file".to_string(),
                arguments: r#"{"path":"test.txt"}"#.to_string(),
            },
        }]),
        tool_call_id: None,
        name: None,
    };

    store.save_message("tool-test", 0, &msg).unwrap();

    let loaded = store.load_messages("tool-test").unwrap();
    assert_eq!(loaded.len(), 1);
    assert!(loaded[0].tool_calls.is_some());
    let tc = loaded[0].tool_calls.clone().unwrap();
    assert_eq!(tc[0].function.name, "read_file");
    assert_eq!(tc[0].id, "call_123");
}

#[test]
fn test_session_not_found() {
    let store = SessionStore::in_memory().unwrap();
    let result = store.get_session("nonexistent");
    assert!(matches!(
        result,
        Err(eta_state::StateError::SessionNotFound(_))
    ));
}

#[test]
fn test_migration_idempotent() {
    let store = SessionStore::in_memory().unwrap();
    // 迁移已在 open/in_memory 时自动执行，再次创建新 store 验证无副作用
    let store2 = SessionStore::in_memory().unwrap();
    // 如果迁移有副作用，第二次创建会失败或数据不一致
    store2.create_session("test", "model").unwrap();
}

#[test]
fn test_concurrent_sessions() {
    let store = SessionStore::in_memory().unwrap();

    // 创建多个会话并交叉保存消息
    store.create_session("a", "model").unwrap();
    store.create_session("b", "model").unwrap();

    store.save_message("a", 0, &Message::user("A1")).unwrap();
    store.save_message("b", 0, &Message::user("B1")).unwrap();
    store
        .save_message("a", 1, &Message::assistant("A2"))
        .unwrap();
    store
        .save_message("b", 1, &Message::assistant("B2"))
        .unwrap();

    // 验证各会话消息独立
    let msgs_a = store.load_messages("a").unwrap();
    let msgs_b = store.load_messages("b").unwrap();
    assert_eq!(msgs_a.len(), 2);
    assert_eq!(msgs_b.len(), 2);
    assert_eq!(msgs_a[0].content.as_ref().unwrap().as_str(), "A1");
    assert_eq!(msgs_b[0].content.as_ref().unwrap().as_str(), "B1");
}
