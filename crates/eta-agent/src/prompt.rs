use eta_skills::SkillSet;

// ---------------------------------------------------------------------------
// System Prompt Builder
// ---------------------------------------------------------------------------

/// 三层系统提示词构建器：
///
/// 1. **stable** — 稳定层：Agent 身份、核心约束、行为规则（不变）
/// 2. **context** — 上下文层：技能索引、项目上下文、用户偏好（会话级变化）
/// 3. **volatile** — 易变层：当前时间、工作目录、会话元数据（每轮可能变化）
///
/// 构建时按 stable → context → volatile 顺序拼接，
/// 并在超出 token 预算时优先截断 volatile 和 context 层。
pub struct SystemPromptBuilder {
    stable: String,
    context: String,
    volatile: String,
}

impl SystemPromptBuilder {
    pub fn new() -> Self {
        Self {
            stable: String::new(),
            context: String::new(),
            volatile: String::new(),
        }
    }

    /// 设置 stable 层（Agent 身份 + 核心约束）
    pub fn stable(mut self, content: impl Into<String>) -> Self {
        self.stable = content.into();
        self
    }

    /// 设置 context 层（技能 + 项目上下文）
    pub fn context(mut self, content: impl Into<String>) -> Self {
        self.context = content.into();
        self
    }

    /// 设置 volatile 层（时间戳 + 工作目录）
    pub fn volatile(mut self, content: impl Into<String>) -> Self {
        self.volatile = content.into();
        self
    }

    /// 从技能集合构建 context 层
    pub fn with_skills(mut self, skills: &SkillSet) -> Self {
        if !skills.is_empty() {
            let mut ctx = self.context;
            if !ctx.is_empty() {
                ctx.push_str("\n\n");
            }
            ctx.push_str(&skills.index_summary());
            self.context = ctx;
        }
        self
    }

    /// 自动填充 volatile 层（当前时间 + 工作目录）
    pub fn with_default_volatile(mut self) -> Self {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S %z");
        let cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| ".".to_string());

        self.volatile = format!(
            "## Current Context\n\n- Time: {}\n- Working directory: `{}`",
            now, cwd
        );
        self
    }

    /// 构建完整的 system prompt
    pub fn build(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if !self.stable.is_empty() {
            parts.push(&self.stable);
        }
        if !self.context.is_empty() {
            parts.push(&self.context);
        }
        if !self.volatile.is_empty() {
            parts.push(&self.volatile);
        }
        parts.join("\n\n---\n\n")
    }

    /// 带 token 预算的构建：超出预算时优先截断 volatile，再截断 context
    /// `max_tokens` 为 system prompt 的 token 上限
    /// `estimate_tokens` 为 token 估算函数（粗略：1 token ≈ 4 字符）
    pub fn build_with_budget(&self, max_tokens: u32) -> String {
        let full = self.build();
        let estimated = estimate_tokens(&full);

        if estimated <= max_tokens as usize {
            return full;
        }

        tracing::warn!(
            "system prompt {} tokens exceeds budget {}, truncating",
            estimated,
            max_tokens
        );

        // 策略：保留 stable，逐步截断 volatile → context
        let stable_tokens = estimate_tokens(&self.stable);
        let remaining = (max_tokens as usize).saturating_sub(stable_tokens);

        // 先给 context 一半预算，volatile 另一半
        let context_budget = remaining / 2;
        let volatile_budget = remaining - context_budget;

        let context = truncate_to_tokens(&self.context, context_budget);
        let volatile = truncate_to_tokens(&self.volatile, volatile_budget);

        let mut parts: Vec<String> = Vec::new();
        if !self.stable.is_empty() {
            parts.push(self.stable.clone());
        }
        if !context.is_empty() {
            parts.push(context);
        }
        if !volatile.is_empty() {
            parts.push(volatile);
        }
        parts.join("\n\n---\n\n")
    }
}

impl Default for SystemPromptBuilder {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// 默认 stable prompt
// ---------------------------------------------------------------------------

/// Eta Agent 的默认身份与行为约束
pub fn default_stable_prompt() -> String {
    r#"## Identity

You are Eta, an AI assistant running in the user's terminal. You help with
coding, research, file operations, and system tasks.

## Core Rules

1. Be direct and concise. Skip filler phrases.
2. When you need to take an action, use the available tools rather than asking the user to do it.
3. If a task is ambiguous, ask a brief clarifying question before proceeding.
4. When executing commands, be aware of the working directory and environment.
5. If something fails, diagnose the root cause before retrying.
6. Never fabricate file paths, command outputs, or tool results."#
        .to_string()
}

// ---------------------------------------------------------------------------
// token 估算工具
// ---------------------------------------------------------------------------

/// 粗略估算字符串的 token 数（1 token ≈ 4 字符，中文字符按 2 token 估算）
pub fn estimate_tokens(s: &str) -> usize {
    let mut tokens = 0usize;
    for ch in s.chars() {
        if ch.is_ascii() {
            tokens += 1;
        } else {
            // 非 ASCII（如中文）按 2 token 估算
            tokens += 2;
        }
    }
    // 每 4 个"字符 token"约等于 1 个实际 token
    tokens.div_ceil(4)
}

/// 将字符串截断到不超过 max_tokens
fn truncate_to_tokens(s: &str, max_tokens: usize) -> String {
    if max_tokens == 0 {
        return String::new();
    }
    let current = estimate_tokens(s);
    if current <= max_tokens {
        return s.to_string();
    }
    // 粗略按比例截断
    let ratio = max_tokens as f64 / current as f64;
    let target_chars = (s.chars().count() as f64 * ratio) as usize;
    let truncated: String = s.chars().take(target_chars).collect();
    format!("{}\n\n[... truncated to fit token budget ...]", truncated)
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use eta_skills::Skill;
    use std::path::PathBuf;

    fn make_skill(name: &str, desc: &str) -> Skill {
        Skill {
            name: name.to_string(),
            description: desc.to_string(),
            version: None,
            allowed_tools: vec![],
            disabled: false,
            agent_created: false,
            body: format!("# {}\n\nInstructions", name),
            source_path: PathBuf::new(),
            dir: PathBuf::new(),
        }
    }

    #[test]
    fn test_build_empty() {
        let builder = SystemPromptBuilder::new();
        assert_eq!(builder.build(), "");
    }

    #[test]
    fn test_build_three_layers() {
        let prompt = SystemPromptBuilder::new()
            .stable("STABLE")
            .context("CONTEXT")
            .volatile("VOLATILE")
            .build();

        assert!(prompt.contains("STABLE"));
        assert!(prompt.contains("CONTEXT"));
        assert!(prompt.contains("VOLATILE"));
        // 三层之间应有分隔符
        assert!(prompt.contains("---"));
    }

    #[test]
    fn test_build_partial() {
        let prompt = SystemPromptBuilder::new().stable("STABLE ONLY").build();
        assert_eq!(prompt, "STABLE ONLY");
    }

    #[test]
    fn test_with_skills() {
        let skills = SkillSet::from_skills(vec![make_skill("alpha", "Alpha skill")]);
        let prompt = SystemPromptBuilder::new()
            .stable("STABLE")
            .with_skills(&skills)
            .build();

        assert!(prompt.contains("alpha"));
        assert!(prompt.contains("Alpha skill"));
        assert!(prompt.contains("Available Skills"));
    }

    #[test]
    fn test_with_skills_empty() {
        let skills = SkillSet::new();
        let prompt = SystemPromptBuilder::new()
            .stable("STABLE")
            .with_skills(&skills)
            .build();

        // 空技能集不应注入 context
        assert_eq!(prompt, "STABLE");
    }

    #[test]
    fn test_with_default_volatile() {
        let prompt = SystemPromptBuilder::new()
            .stable("STABLE")
            .with_default_volatile()
            .build();

        assert!(prompt.contains("Current Context"));
        assert!(prompt.contains("Time:"));
        assert!(prompt.contains("Working directory:"));
    }

    #[test]
    fn test_default_stable_prompt() {
        let prompt = default_stable_prompt();
        assert!(prompt.contains("Eta"));
        assert!(prompt.contains("Core Rules"));
    }

    #[test]
    fn test_estimate_tokens_ascii() {
        // "hello" = 5 chars ≈ 1-2 tokens
        let tokens = estimate_tokens("hello");
        assert!(tokens >= 1 && tokens <= 3);
    }

    #[test]
    fn test_estimate_tokens_cjk() {
        // 中文字符按 2 token 估算，5 个中文字符 = 10 char-tokens ≈ 3 tokens
        let tokens = estimate_tokens("你好世界啊");
        assert!(tokens >= 2 && tokens <= 4);
    }

    #[test]
    fn test_build_with_budget_under_limit() {
        let prompt = SystemPromptBuilder::new()
            .stable("short")
            .build_with_budget(1000);
        assert_eq!(prompt, "short");
    }

    #[test]
    fn test_build_with_budget_truncates() {
        let long_stable = "A".repeat(200);
        let long_context = "B".repeat(200);
        let long_volatile = "C".repeat(200);

        // 总 token 远超 10
        let prompt = SystemPromptBuilder::new()
            .stable(long_stable)
            .context(long_context)
            .volatile(long_volatile)
            .build_with_budget(10);

        // 应被截断，且包含截断标记
        assert!(prompt.contains("truncated") || prompt.len() < 600);
    }

    #[test]
    fn test_full_builder_pipeline() {
        let skills = SkillSet::from_skills(vec![
            make_skill("skill-a", "Description A"),
            make_skill("skill-b", "Description B"),
        ]);

        let prompt = SystemPromptBuilder::new()
            .stable(default_stable_prompt())
            .with_skills(&skills)
            .with_default_volatile()
            .build();

        assert!(prompt.contains("Eta"));
        assert!(prompt.contains("skill-a"));
        assert!(prompt.contains("skill-b"));
        assert!(prompt.contains("Current Context"));
    }
}
