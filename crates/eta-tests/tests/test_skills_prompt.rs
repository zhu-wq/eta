//! 端到端测试：技能加载 + 系统提示词构建
//!
//! 验证 eta-skills + eta-agent(prompt) 的跨 crate 协作：
//! 从临时目录加载 SKILL.md → 注入 SystemPromptBuilder → 验证技能索引出现在 prompt 中

use std::path::PathBuf;

use eta_agent::prompt::{default_stable_prompt, SystemPromptBuilder};
use eta_skills::{SkillLoader, SkillSet};

fn make_skill_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("eta_e2e_skills");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 创建两个技能子目录
    let skill_a = dir.join("skill-a");
    std::fs::create_dir_all(&skill_a).unwrap();
    std::fs::write(
        skill_a.join("SKILL.md"),
        "---\nname: skill-a\ndescription: Alpha skill for testing\n---\n\n# Alpha\n\nDoes alpha things.",
    )
    .unwrap();

    let skill_b = dir.join("skill-b");
    std::fs::create_dir_all(&skill_b).unwrap();
    std::fs::write(
        skill_b.join("SKILL.md"),
        "---\nname: skill-b\ndescription: Beta skill for testing\nversion: 2.0.0\n---\n\n# Beta\n\nDoes beta things.",
    )
    .unwrap();

    dir
}

#[test]
fn test_skills_loaded_into_prompt() {
    let skill_dir = make_skill_dir();

    // 从目录加载技能
    let mut loader = SkillLoader::new();
    loader.add_dir(&skill_dir);
    let skills = SkillSet::from_loader(&loader);

    assert_eq!(skills.len(), 2);
    assert!(skills.get("skill-a").is_some());
    assert!(skills.get("skill-b").is_some());

    // 构建系统提示词
    let prompt = SystemPromptBuilder::new()
        .stable(default_stable_prompt())
        .with_skills(&skills)
        .with_default_volatile()
        .build();

    // 验证技能索引出现在 prompt 中
    assert!(prompt.contains("skill-a"), "prompt should contain skill-a");
    assert!(prompt.contains("Alpha skill for testing"));
    assert!(prompt.contains("skill-b"));
    assert!(prompt.contains("Beta skill for testing"));
    assert!(prompt.contains("(v2.0.0)"), "version should appear");

    // 验证 stable 层存在
    assert!(prompt.contains("Eta"));

    // 验证 volatile 层存在
    assert!(prompt.contains("Current Context"));
    assert!(prompt.contains("Working directory:"));

    // 清理
    let _ = std::fs::remove_dir_all(&skill_dir);
}

#[test]
fn test_skill_full_content_retrieval() {
    let skill_dir = make_skill_dir();

    let mut loader = SkillLoader::new();
    loader.add_dir(&skill_dir);
    let skills = SkillSet::from_loader(&loader);

    let content = skills.full_content_for("skill-a").unwrap();
    assert!(content.contains("# Skill: skill-a"));
    assert!(content.contains("Does alpha things"));

    let _ = std::fs::remove_dir_all(&skill_dir);
}

#[test]
fn test_prompt_token_budget_truncation() {
    let skills = SkillSet::from_skills(vec![]);

    let long_stable = "A".repeat(500);
    let long_context = "B".repeat(500);

    let prompt = SystemPromptBuilder::new()
        .stable(long_stable)
        .context(long_context)
        .build_with_budget(50);

    // 应被截断
    assert!(prompt.len() < 1000);
}

#[test]
fn test_disabled_skill_filtered() {
    let dir = std::env::temp_dir().join("eta_e2e_disabled");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let sub = dir.join("disabled");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(
        sub.join("SKILL.md"),
        "---\nname: disabled\ndescription: should be filtered\ndisable: true\n---\n\nBody",
    )
    .unwrap();

    let mut loader = SkillLoader::new();
    loader.add_dir(&dir);
    let skills = SkillSet::from_loader(&loader);

    assert_eq!(skills.len(), 0, "disabled skill should be filtered");

    let _ = std::fs::remove_dir_all(&dir);
}
