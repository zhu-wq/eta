use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// 技能元数据（YAML frontmatter）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillFrontmatter {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default, alias = "allowed-tools")]
    pub allowed_tools: Vec<String>,
    #[serde(default, alias = "disable")]
    pub disabled: bool,
    #[serde(default)]
    pub agent_created: bool,
    #[serde(default)]
    pub license: Option<String>,
}

// ---------------------------------------------------------------------------
// 技能
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub version: Option<String>,
    pub allowed_tools: Vec<String>,
    pub disabled: bool,
    pub agent_created: bool,
    /// SKILL.md 的 markdown 正文（去掉 frontmatter 后的内容）
    pub body: String,
    /// SKILL.md 文件路径
    pub source_path: PathBuf,
    /// 技能所在目录（用于定位 scripts/references/assets 等捆绑资源）
    pub dir: PathBuf,
}

impl Skill {
    /// 技能的摘要（用于注入 system prompt 的技能索引）
    pub fn summary(&self) -> String {
        let mut s = format!("- **{}**: {}", self.name, self.description);
        if let Some(v) = &self.version {
            s.push_str(&format!(" (v{})", v));
        }
        s
    }

    /// 技能的完整内容（用于注入 system prompt 的技能详情）
    pub fn full_content(&self) -> String {
        format!(
            "# Skill: {}\n\n> {}\n\n{}",
            self.name, self.description, self.body
        )
    }

    /// 获取技能目录下的捆绑资源路径
    pub fn resource_path(&self, sub: &str) -> PathBuf {
        self.dir.join(sub)
    }

    /// 是否包含 scripts/ 目录
    pub fn has_scripts(&self) -> bool {
        self.resource_path("scripts").is_dir()
    }

    /// 是否包含 references/ 目录
    pub fn has_references(&self) -> bool {
        self.resource_path("references").is_dir()
    }
}

// ---------------------------------------------------------------------------
// 技能加载错误
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    #[error("failed to read skill file {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },

    #[error("failed to parse frontmatter in {path}: {source}")]
    Frontmatter {
        path: String,
        source: serde_yaml::Error,
    },

    #[error("skill {path} has no frontmatter (missing opening ---)")]
    NoFrontmatter { path: String },

    #[error("skill {path} is missing required field: {field}")]
    MissingField { path: String, field: String },
}

// ---------------------------------------------------------------------------
// 技能加载器
// ---------------------------------------------------------------------------

pub struct SkillLoader {
    search_dirs: Vec<PathBuf>,
}

impl SkillLoader {
    pub fn new() -> Self {
        Self {
            search_dirs: Vec::new(),
        }
    }

    /// 添加技能搜索目录
    pub fn add_dir(&mut self, dir: impl Into<PathBuf>) -> &mut Self {
        self.search_dirs.push(dir.into());
        self
    }

    /// 从所有搜索目录加载技能
    pub fn load_all(&self) -> Vec<Skill> {
        let mut skills = Vec::new();
        for dir in &self.search_dirs {
            if !dir.is_dir() {
                continue;
            }
            match self.load_from_dir(dir) {
                Ok(mut found) => skills.append(&mut found),
                Err(e) => tracing::warn!("failed to load skills from {}: {}", dir.display(), e),
            }
        }
        // 按名称去重（后加载的覆盖先加载的）
        skills.dedup_by(|a, b| a.name == b.name);
        // 过滤掉 disabled 的技能
        skills.retain(|s| !s.disabled);
        tracing::info!(
            "loaded {} skills from {} dirs",
            skills.len(),
            self.search_dirs.len()
        );
        skills
    }

    /// 从单个目录加载技能
    /// 支持两种布局：
    /// 1. 目录下直接有 SKILL.md
    /// 2. 目录下有多个子目录，每个子目录含 SKILL.md
    pub fn load_from_dir(&self, dir: &Path) -> Result<Vec<Skill>, SkillError> {
        let mut skills = Vec::new();

        // 情况 1：目录下直接有 SKILL.md
        let direct_skill = dir.join("SKILL.md");
        if direct_skill.is_file() {
            if let Ok(skill) = self.parse_skill_file(&direct_skill) {
                skills.push(skill);
            }
        }

        // 情况 2：扫描子目录
        let entries = std::fs::read_dir(dir).map_err(|e| SkillError::Io {
            path: dir.display().to_string(),
            source: e,
        })?;

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let skill_md = path.join("SKILL.md");
            if skill_md.is_file() {
                match self.parse_skill_file(&skill_md) {
                    Ok(skill) => skills.push(skill),
                    Err(e) => tracing::warn!("skipping skill {}: {}", skill_md.display(), e),
                }
            }
        }

        Ok(skills)
    }

    /// 解析单个 SKILL.md 文件
    pub fn parse_skill_file(&self, path: &Path) -> Result<Skill, SkillError> {
        let content = std::fs::read_to_string(path).map_err(|e| SkillError::Io {
            path: path.display().to_string(),
            source: e,
        })?;

        let (frontmatter, body) = split_frontmatter(&content, path)?;

        let fm: SkillFrontmatter =
            serde_yaml::from_str(&frontmatter).map_err(|e| SkillError::Frontmatter {
                path: path.display().to_string(),
                source: e,
            })?;

        if fm.name.is_empty() {
            return Err(SkillError::MissingField {
                path: path.display().to_string(),
                field: "name".to_string(),
            });
        }
        if fm.description.is_empty() {
            return Err(SkillError::MissingField {
                path: path.display().to_string(),
                field: "description".to_string(),
            });
        }

        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();

        Ok(Skill {
            name: fm.name,
            description: fm.description,
            version: fm.version,
            allowed_tools: fm.allowed_tools,
            disabled: fm.disabled,
            agent_created: fm.agent_created,
            body: body.trim().to_string(),
            source_path: path.to_path_buf(),
            dir,
        })
    }
}

impl Default for SkillLoader {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// frontmatter 分割
// ---------------------------------------------------------------------------

/// 将 SKILL.md 内容分割为 (frontmatter_yaml, markdown_body)
/// frontmatter 以 `---` 开头和结尾
fn split_frontmatter(content: &str, path: &Path) -> Result<(String, String), SkillError> {
    let content = content.trim_start_matches('\u{feff}'); // 去 BOM
    if !content.starts_with("---") {
        return Err(SkillError::NoFrontmatter {
            path: path.display().to_string(),
        });
    }

    // 跳过开头的 ---
    let after_open = &content[3..];
    // 找到结束的 ---
    let rest = after_open.strip_prefix('\n').unwrap_or(after_open);

    if let Some(end_pos) = rest.find("\n---") {
        let frontmatter = &rest[..end_pos];
        // 跳过 \n--- 和后续的所有前导换行
        let body_start = end_pos + 4; // "\n---"
        let body = rest.get(body_start..).unwrap_or("");
        let body = body.trim_start_matches('\n');
        Ok((frontmatter.to_string(), body.to_string()))
    } else {
        Err(SkillError::NoFrontmatter {
            path: path.display().to_string(),
        })
    }
}

// ---------------------------------------------------------------------------
// 技能集合
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct SkillSet {
    skills: Vec<Skill>,
}

impl SkillSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// 从技能列表构造（用于测试和手动组装）
    pub fn from_skills(skills: Vec<Skill>) -> Self {
        Self { skills }
    }

    pub fn from_loader(loader: &SkillLoader) -> Self {
        Self {
            skills: loader.load_all(),
        }
    }

    pub fn skills(&self) -> &[Skill] {
        &self.skills
    }

    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    pub fn len(&self) -> usize {
        self.skills.len()
    }

    /// 按名称查找技能
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|s| s.name == name)
    }

    /// 生成技能索引摘要（用于 system prompt）
    pub fn index_summary(&self) -> String {
        if self.skills.is_empty() {
            return String::new();
        }
        let mut out = String::from("## Available Skills\n\n");
        for skill in &self.skills {
            out.push_str(&skill.summary());
            out.push('\n');
        }
        out
    }

    /// 获取指定技能的完整内容
    pub fn full_content_for(&self, name: &str) -> Option<String> {
        self.get(name).map(|s| s.full_content())
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn make_skill_md(name: &str, desc: &str, body: &str) -> String {
        format!(
            "---\nname: {}\ndescription: {}\n---\n\n{}",
            name, desc, body
        )
    }

    #[test]
    fn test_split_frontmatter_basic() {
        let content = "---\nname: test\ndescription: A test skill\n---\n\n# Test\n\nBody text.";
        let (fm, body) = split_frontmatter(content, Path::new("test.md")).unwrap();
        assert!(fm.contains("name: test"));
        assert!(fm.contains("description: A test skill"));
        assert!(body.starts_with("# Test"));
    }

    #[test]
    fn test_split_frontmatter_missing() {
        let content = "# No frontmatter here";
        let result = split_frontmatter(content, Path::new("test.md"));
        assert!(matches!(result, Err(SkillError::NoFrontmatter { .. })));
    }

    #[test]
    fn test_split_frontmatter_with_extra_fields() {
        let content = "---\nname: test\ndescription: test\nversion: 1.0.0\nallowed-tools:\n  - Read\n  - Bash\ndisable: false\n---\n\nBody";
        let (fm, body) = split_frontmatter(content, Path::new("test.md")).unwrap();
        let parsed: SkillFrontmatter = serde_yaml::from_str(&fm).unwrap();
        assert_eq!(parsed.name, "test");
        assert_eq!(parsed.version, Some("1.0.0".to_string()));
        assert_eq!(parsed.allowed_tools, vec!["Read", "Bash"]);
        assert!(!parsed.disabled);
        assert_eq!(body, "Body");
    }

    #[test]
    fn test_parse_skill_file() {
        let dir = std::env::temp_dir().join("eta_skill_test_parse");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let skill_path = dir.join("SKILL.md");
        std::fs::write(
            &skill_path,
            make_skill_md(
                "my-skill",
                "A test skill",
                "# My Skill\n\nInstructions here.",
            ),
        )
        .unwrap();

        let loader = SkillLoader::new();
        let skill = loader.parse_skill_file(&skill_path).unwrap();

        assert_eq!(skill.name, "my-skill");
        assert_eq!(skill.description, "A test skill");
        assert!(skill.body.contains("# My Skill"));
        assert!(!skill.disabled);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_skill_missing_name() {
        let dir = std::env::temp_dir().join("eta_skill_test_missing_name");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let skill_path = dir.join("SKILL.md");
        std::fs::write(&skill_path, "---\ndescription: no name\n---\n\nBody").unwrap();

        let loader = SkillLoader::new();
        let result = loader.parse_skill_file(&skill_path);
        assert!(matches!(result, Err(SkillError::MissingField { .. })));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_from_dir_with_subdirs() {
        let root = std::env::temp_dir().join("eta_skill_test_subdirs");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // 子目录 1
        let sub1 = root.join("skill-a");
        std::fs::create_dir_all(&sub1).unwrap();
        std::fs::write(
            sub1.join("SKILL.md"),
            make_skill_md("skill-a", "Skill A", "# A"),
        )
        .unwrap();

        // 子目录 2
        let sub2 = root.join("skill-b");
        std::fs::create_dir_all(&sub2).unwrap();
        std::fs::write(
            sub2.join("SKILL.md"),
            make_skill_md("skill-b", "Skill B", "# B"),
        )
        .unwrap();

        let loader = SkillLoader::new();
        let skills = loader.load_from_dir(&root).unwrap();
        assert_eq!(skills.len(), 2);

        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"skill-a"));
        assert!(names.contains(&"skill-b"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_load_filters_disabled() {
        let root = std::env::temp_dir().join("eta_skill_test_disabled");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let sub = root.join("disabled-skill");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("SKILL.md"),
            "---\nname: disabled\ndescription: test\ndisable: true\n---\n\nBody",
        )
        .unwrap();

        let mut loader = SkillLoader::new();
        loader.add_dir(&root);
        let skills = loader.load_all();
        assert_eq!(skills.len(), 0, "disabled skills should be filtered");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_skill_set_index_summary() {
        let mut skills = Vec::new();
        skills.push(Skill {
            name: "alpha".to_string(),
            description: "Alpha skill".to_string(),
            version: Some("1.0".to_string()),
            allowed_tools: vec![],
            disabled: false,
            agent_created: false,
            body: "body".to_string(),
            source_path: PathBuf::new(),
            dir: PathBuf::new(),
        });
        skills.push(Skill {
            name: "beta".to_string(),
            description: "Beta skill".to_string(),
            version: None,
            allowed_tools: vec![],
            disabled: false,
            agent_created: false,
            body: "body".to_string(),
            source_path: PathBuf::new(),
            dir: PathBuf::new(),
        });

        let set = SkillSet::from_skills(skills);
        let summary = set.index_summary();
        assert!(summary.contains("alpha"));
        assert!(summary.contains("Alpha skill"));
        assert!(summary.contains("(v1.0)"));
        assert!(summary.contains("beta"));
    }

    #[test]
    fn test_skill_set_get() {
        let skills = vec![Skill {
            name: "find-me".to_string(),
            description: "test".to_string(),
            version: None,
            allowed_tools: vec![],
            disabled: false,
            agent_created: false,
            body: "body".to_string(),
            source_path: PathBuf::new(),
            dir: PathBuf::new(),
        }];
        let set = SkillSet::from_skills(skills);
        assert!(set.get("find-me").is_some());
        assert!(set.get("nope").is_none());
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn test_skill_full_content() {
        let skill = Skill {
            name: "test".to_string(),
            description: "A test".to_string(),
            version: None,
            allowed_tools: vec![],
            disabled: false,
            agent_created: false,
            body: "## Instructions\n\nDo the thing.".to_string(),
            source_path: PathBuf::new(),
            dir: PathBuf::new(),
        };
        let content = skill.full_content();
        assert!(content.contains("# Skill: test"));
        assert!(content.contains("## Instructions"));
    }
}
