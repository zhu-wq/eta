use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// 子配置结构体
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    #[serde(default = "default_model_provider")]
    pub provider: String,
    #[serde(default = "default_model_name")]
    pub default: String,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
}

fn default_model_provider() -> String {
    "deepseek".to_string()
}
fn default_model_name() -> String {
    "deepseek-chat".to_string()
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            provider: default_model_provider(),
            default: default_model_name(),
            temperature: None,
            max_tokens: None,
            base_url: None,
            api_key: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    #[serde(default = "default_max_turns")]
    pub max_turns: u32,
    #[serde(default)]
    pub max_tool_calls_per_turn: Option<u32>,
    #[serde(default)]
    pub system_prompt: Option<String>,
}

fn default_max_turns() -> u32 {
    50
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_turns: default_max_turns(),
            max_tool_calls_per_turn: None,
            system_prompt: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalConfig {
    #[serde(default = "default_terminal_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub allowed_paths: Option<Vec<String>>,
    #[serde(default)]
    pub denied_commands: Option<Vec<String>>,
}

fn default_terminal_timeout_secs() -> u64 {
    30
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            timeout_secs: default_terminal_timeout_secs(),
            allowed_paths: None,
            denied_commands: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompressionConfig {
    #[serde(default = "default_compression_threshold")]
    pub threshold: f64,
    #[serde(default = "default_compression_target")]
    pub target_ratio: f64,
}

fn default_compression_threshold() -> f64 {
    0.50
}
fn default_compression_target() -> f64 {
    0.20
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            threshold: default_compression_threshold(),
            target_ratio: default_compression_target(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayConfig {
    #[serde(default = "default_display_theme")]
    pub theme: String,
    #[serde(default = "default_display_stream")]
    pub stream: bool,
    #[serde(default)]
    pub show_usage: bool,
}

fn default_display_theme() -> String {
    "dark".to_string()
}
fn default_display_stream() -> bool {
    true
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            theme: default_display_theme(),
            stream: default_display_stream(),
            show_usage: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryConfig {
    #[serde(default)]
    pub memory_enabled: bool,
    #[serde(default)]
    pub user_profile_enabled: bool,
    #[serde(default = "default_memory_char_limit")]
    pub memory_char_limit: usize,
    #[serde(default = "default_user_char_limit")]
    pub user_char_limit: usize,
}

fn default_memory_char_limit() -> usize {
    2200
}
fn default_user_char_limit() -> usize {
    1375
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            memory_enabled: false,
            user_profile_enabled: false,
            memory_char_limit: default_memory_char_limit(),
            user_char_limit: default_user_char_limit(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityConfig {
    #[serde(default = "default_security_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub prompt_injection_check: bool,
    #[serde(default)]
    pub allowlist: Vec<String>,
}

fn default_security_enabled() -> bool {
    true
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            enabled: default_security_enabled(),
            prompt_injection_check: true,
            allowlist: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegationConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_delegation_model")]
    pub model: String,
}

fn default_delegation_model() -> String {
    "deepseek-chat".to_string()
}

impl Default for DelegationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model: default_delegation_model(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointsConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_checkpoint_dir")]
    pub dir: String,
    #[serde(default = "default_checkpoint_interval")]
    pub interval: u32,
}

fn default_checkpoint_dir() -> String {
    "~/.eta/checkpoints".to_string()
}
fn default_checkpoint_interval() -> u32 {
    5
}

impl Default for CheckpointsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            dir: default_checkpoint_dir(),
            interval: default_checkpoint_interval(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FallbackProviderConfig {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub key_env: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default, deserialize_with = "deserialize_retry_on")]
    pub retry_on: Vec<String>,
    #[serde(default = "default_retry_delay_seconds")]
    pub retry_delay_seconds: u64,
}

/// 兼容 Python 版配置：retry_on 可以是整数或字符串
fn deserialize_retry_on<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let values = Vec::<serde_yaml::Value>::deserialize(deserializer)?;
    Ok(values
        .into_iter()
        .filter_map(|v| match v {
            serde_yaml::Value::String(s) => Some(s),
            serde_yaml::Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .collect())
}

/// 兼容 Python 版配置：custom_providers 可以是列表或 HashMap
/// Python 版: [{ name: "xxx", base_url: "...", ... }, ...]
/// Rust 版:   { "xxx": { base_url: "...", ... }, ... }
fn deserialize_custom_providers<'de, D>(
    deserializer: D,
) -> Result<HashMap<String, CustomProviderConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;

    // 先尝试解析为 serde_yaml::Value，然后根据类型分发
    let value = Option::<serde_yaml::Value>::deserialize(deserializer)?;

    let value = match value {
        Some(v) => v,
        None => return Ok(HashMap::new()),
    };

    match value {
        // 空值
        serde_yaml::Value::Null => Ok(HashMap::new()),

        // 列表格式 (Python 版): [{ name: "xxx", ... }, ...]
        serde_yaml::Value::Sequence(list) => {
            let mut map = HashMap::new();
            for item in list {
                if let Some(name) = item.get("name").and_then(|n| n.as_str()) {
                    let model_str = item
                        .get("model")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let provider = CustomProviderConfig {
                        base_url: item
                            .get("base_url")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        api_key: item
                            .get("api_key")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                        models: if model_str.is_empty() {
                            Vec::new()
                        } else {
                            vec![model_str]
                        },
                    };
                    map.insert(name.to_string(), provider);
                }
            }
            Ok(map)
        }

        // HashMap 格式 (Rust 版): { "xxx": { base_url: "...", ... }, ... }
        serde_yaml::Value::Mapping(map) => {
            let mut result = HashMap::new();
            for (key, val) in map {
                if let (Some(name), Some(provider_val)) = (key.as_str(), val.as_mapping()) {
                    let provider = CustomProviderConfig {
                        base_url: provider_val
                            .get("base_url")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        api_key: provider_val
                            .get("api_key")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                        models: provider_val
                            .get("models")
                            .and_then(|v| {
                                v.as_sequence()
                                    .map(|s| s.iter().filter_map(|i| i.as_str().map(String::from)).collect())
                            })
                            .unwrap_or_default(),
                    };
                    result.insert(name.to_string(), provider);
                }
            }
            Ok(result)
        }

        _ => Ok(HashMap::new()),
    }
}

fn default_retry_delay_seconds() -> u64 {
    3
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillsConfig {
    #[serde(default)]
    pub external_dirs: Vec<String>,
    #[serde(default)]
    pub template_vars: bool,
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
            external_dirs: Vec::new(),
            template_vars: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub transport: McpTransportType,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub enum McpTransportType {
    #[serde(rename = "stdio")]
    #[default]
    Stdio,
    #[serde(rename = "http")]
    Http,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CronConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub jobs: Vec<CronJobConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CronJobConfig {
    pub name: String,
    pub schedule: String,
    pub prompt: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CuratorConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub consolidate: bool,
    #[serde(default = "default_stale_after_days")]
    pub stale_after_days: u32,
    #[serde(default = "default_archive_after_days")]
    pub archive_after_days: u32,
}

fn default_stale_after_days() -> u32 {
    30
}
fn default_archive_after_days() -> u32 {
    90
}

impl Default for CuratorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            consolidate: false,
            stale_after_days: default_stale_after_days(),
            archive_after_days: default_archive_after_days(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomProviderConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
}

// ---------------------------------------------------------------------------
// 主配置结构体
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EtaConfig {
    #[serde(default)]
    pub model: ModelConfig,
    #[serde(default)]
    pub agent: AgentConfig,
    #[serde(default)]
    pub terminal: TerminalConfig,
    #[serde(default)]
    pub compression: CompressionConfig,
    #[serde(default)]
    pub display: DisplayConfig,
    #[serde(default)]
    pub memory: MemoryConfig,
    #[serde(default)]
    pub security: SecurityConfig,
    #[serde(default)]
    pub delegation: DelegationConfig,
    #[serde(default)]
    pub checkpoints: CheckpointsConfig,
    #[serde(default)]
    pub mcp_servers: HashMap<String, McpServerConfig>,
    #[serde(default)]
    pub cron: CronConfig,
    #[serde(default)]
    pub curator: CuratorConfig,
    #[serde(default, deserialize_with = "deserialize_custom_providers")]
    pub custom_providers: HashMap<String, CustomProviderConfig>,
    #[serde(default)]
    pub fallback_providers: Vec<FallbackProviderConfig>,
    #[serde(default)]
    pub skills: SkillsConfig,
    #[serde(default)]
    pub feishu: Option<FeishuConfig>,
}

// ---------------------------------------------------------------------------
// 配置错误
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("failed to parse config file {path}: {source}")]
    Parse {
        path: String,
        source: serde_yaml::Error,
    },
    #[error("invalid config value at {field}: {message}")]
    InvalidValue { field: String, message: String },
    #[error("missing required config field: {0}")]
    MissingField(String),
    #[error("environment variable {0} not set")]
    MissingEnvVar(String),
}

// ---------------------------------------------------------------------------
// 环境变量解析
// ---------------------------------------------------------------------------

/// 将字符串中的 `${VAR_NAME}` 替换为环境变量值
/// 宽容模式：env var 缺失时保留 `${VAR_NAME}` 原文，不报错
fn resolve_env_vars(s: &str) -> Result<String, ConfigError> {
    let mut result = String::new();
    let mut rest = s;

    while let Some(start) = rest.find("${") {
        // 添加 ${ 之前的部分
        result.push_str(&rest[..start]);
        rest = &rest[start + 2..];

        // 查找匹配的 }
        if let Some(end) = rest.find('}') {
            let var_name = &rest[..end];
            match std::env::var(var_name) {
                Ok(value) => result.push_str(&value),
                Err(_) => {
                    // env var 未设置，保留 ${VAR_NAME} 原文
                    result.push_str("${");
                    result.push_str(var_name);
                    result.push('}');
                }
            }
            rest = &rest[end + 1..];
        } else {
            result.push_str("${");
            break;
        }
    }

    result.push_str(rest);
    Ok(result)
}

/// 递归解析 YAML 值中的环境变量引用
fn resolve_env_in_value(value: &mut serde_yaml::Value) -> Result<(), ConfigError> {
    match value {
        serde_yaml::Value::String(s) => {
            if s.contains("${") {
                *s = resolve_env_vars(s)?;
            }
            Ok(())
        }
        serde_yaml::Value::Mapping(map) => {
            for (_, v) in map.iter_mut() {
                resolve_env_in_value(v)?;
            }
            Ok(())
        }
        serde_yaml::Value::Sequence(seq) => {
            for v in seq.iter_mut() {
                resolve_env_in_value(v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// 配置加载器
// ---------------------------------------------------------------------------

pub struct ConfigLoader {
    eta_home: PathBuf,
    profile: Option<String>,
}

impl ConfigLoader {
    pub fn new() -> Self {
        let home = dirs_home().unwrap_or_else(|| PathBuf::from("."));
        Self {
            eta_home: home.join(".eta"),
            profile: None,
        }
    }

    pub fn with_home(home: PathBuf) -> Self {
        Self {
            eta_home: home,
            profile: None,
        }
    }

    pub fn with_profile(mut self, profile: String) -> Self {
        self.profile = Some(profile);
        self
    }

    pub fn load(&self) -> Result<EtaConfig, ConfigError> {
        // 1. 当前目录下的 config.yaml
        if let Ok(cwd) = std::env::current_dir() {
            let cwd_config = cwd.join("config.yaml");
            if cwd_config.exists() {
                return self.load_from_path(&cwd_config);
            }
        }
        // 2. 可执行文件同目录下的 config.yaml
        if let Ok(exe) = std::env::current_exe() {
            if let Some(exe_dir) = exe.parent() {
                let exe_config = exe_dir.join("config.yaml");
                if exe_config.exists() {
                    return self.load_from_path(&exe_config);
                }
            }
        }
        // 3. ~/.eta/config.yaml
        let config_path = self.config_path();
        self.load_from_path(&config_path)
    }

    pub fn load_with_overrides(&self, project_dir: &Path) -> Result<EtaConfig, ConfigError> {
        let mut config = self.load()?;
        let project_config_path = project_dir.join(".eta").join("config.yaml");
        if project_config_path.exists() {
            let project_raw = self.load_raw_yaml(&project_config_path)?;
            let resolved = self.resolve_env_yaml(project_raw)?;
            let project_config: EtaConfig =
                serde_yaml::from_value(resolved).map_err(|e| ConfigError::Parse {
                    path: project_config_path.display().to_string(),
                    source: e,
                })?;
            config.merge(project_config);
        }
        Ok(config)
    }

    pub fn load_env() -> HashMap<String, String> {
        std::env::vars().collect()
    }

    fn config_path(&self) -> PathBuf {
        if let Some(ref profile) = self.profile {
            self.eta_home
                .join("profiles")
                .join(profile)
                .join("config.yaml")
        } else {
            self.eta_home.join("config.yaml")
        }
    }

    fn load_from_path(&self, path: &Path) -> Result<EtaConfig, ConfigError> {
        if !path.exists() {
            return Ok(EtaConfig::default());
        }
        let raw = self.load_raw_yaml(path)?;
        let resolved = self.resolve_env_yaml(raw)?;
        let config: EtaConfig =
            serde_yaml::from_value(resolved).map_err(|e| ConfigError::Parse {
                path: path.display().to_string(),
                source: e,
            })?;
        Ok(config)
    }

    fn load_raw_yaml(&self, path: &Path) -> Result<serde_yaml::Value, ConfigError> {
        let content = std::fs::read_to_string(path).map_err(|e| ConfigError::Io {
            path: path.display().to_string(),
            source: e,
        })?;
        serde_yaml::from_str(&content).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            source: e,
        })
    }

    fn resolve_env_yaml(
        &self,
        mut value: serde_yaml::Value,
    ) -> Result<serde_yaml::Value, ConfigError> {
        resolve_env_in_value(&mut value)?;
        Ok(value)
    }
}

impl Default for ConfigLoader {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// 配置验证
// ---------------------------------------------------------------------------

impl EtaConfig {
    pub fn validate(&self) -> Result<(), Vec<ConfigError>> {
        let mut errors = Vec::new();

        if self.terminal.timeout_secs < 1 {
            errors.push(ConfigError::InvalidValue {
                field: "terminal.timeout_secs".to_string(),
                message: "must be >= 1".to_string(),
            });
        }

        if self.model.default.is_empty() && self.mcp_servers.is_empty() {
            errors.push(ConfigError::MissingField(
                "model.default or mcp_servers".to_string(),
            ));
        }

        if !(0.0..=1.0).contains(&self.compression.threshold) {
            errors.push(ConfigError::InvalidValue {
                field: "compression.threshold".to_string(),
                message: "must be between 0.0 and 1.0".to_string(),
            });
        }
        if !(0.0..=1.0).contains(&self.compression.target_ratio) {
            errors.push(ConfigError::InvalidValue {
                field: "compression.target_ratio".to_string(),
                message: "must be between 0.0 and 1.0".to_string(),
            });
        }

        if self.agent.max_turns == 0 {
            errors.push(ConfigError::InvalidValue {
                field: "agent.max_turns".to_string(),
                message: "must be > 0".to_string(),
            });
        }

        for (name, server) in &self.mcp_servers {
            if server.command.is_empty() {
                errors.push(ConfigError::InvalidValue {
                    field: format!("mcp_servers.{}.command", name),
                    message: "must not be empty".to_string(),
                });
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

// ---------------------------------------------------------------------------
// 配置合并
// ---------------------------------------------------------------------------

impl EtaConfig {
    pub fn merge(&mut self, other: EtaConfig) {
        if other.model.default != default_model_name() {
            self.model = other.model;
        }
        if other.agent.max_turns != default_max_turns() {
            self.agent = other.agent;
        }
        if other.terminal.timeout_secs != default_terminal_timeout_secs() {
            self.terminal = other.terminal;
        }
        if !other.mcp_servers.is_empty() {
            self.mcp_servers.extend(other.mcp_servers);
        }
        if !other.custom_providers.is_empty() {
            self.custom_providers.extend(other.custom_providers);
        }
        self.compression = other.compression;
        self.display = other.display;
        self.memory = other.memory;
        self.security = other.security;
        self.delegation = other.delegation;
        self.checkpoints = other.checkpoints;
        self.cron = other.cron;
        self.curator = other.curator;
    }
}

// ---------------------------------------------------------------------------
// 辅助函数
// ---------------------------------------------------------------------------

fn dirs_home() -> Option<PathBuf> {
    std::env::var("HOME").ok().map(PathBuf::from)
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = EtaConfig::default();
        assert_eq!(config.model.provider, "deepseek");
        assert_eq!(config.model.default, "deepseek-chat");
        assert_eq!(config.terminal.timeout_secs, 30);
        assert!(config.mcp_servers.is_empty());
    }

    #[test]
    fn test_config_parse() {
        let yaml = r#"
model:
  provider: openai
  default: gpt-4o
terminal:
  timeout_secs: 60
mcp_servers:
  filesystem:
    command: npx
    args: ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
"#;
        let config: EtaConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.model.provider, "openai");
        assert_eq!(config.model.default, "gpt-4o");
        assert_eq!(config.terminal.timeout_secs, 60);
        assert!(config.mcp_servers.contains_key("filesystem"));
    }

    #[test]
    fn test_config_validation() {
        let mut config = EtaConfig::default();
        config.model.default = String::new();
        config.mcp_servers = HashMap::new();
        let result = config.validate();
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors
            .iter()
            .any(|e| matches!(e, ConfigError::MissingField(_))));
    }

    #[test]
    fn test_config_merge() {
        let mut base = EtaConfig::default();
        let mut override_config = EtaConfig::default();
        override_config.model.default = "gpt-4o".to_string();
        base.merge(override_config);
        assert_eq!(base.model.default, "gpt-4o");
    }

    #[test]
    fn test_env_var_resolution() {
        std::env::set_var("TEST_API_KEY", "sk-test123");
        let result = resolve_env_vars("${TEST_API_KEY}").unwrap();
        assert_eq!(result, "sk-test123");
        std::env::remove_var("TEST_API_KEY");
    }

    #[test]
    fn test_env_var_missing() {
        let result = resolve_env_vars("${NONEXISTENT_VAR_12345}").unwrap();
        assert_eq!(result, "${NONEXISTENT_VAR_12345}");
    }

    #[test]
    fn test_env_var_in_yaml() {
        std::env::set_var("TEST_MODEL", "deepseek-chat");
        let yaml = r#"
model:
  default: "${TEST_MODEL}"
"#;
        let mut value: serde_yaml::Value = serde_yaml::from_str(yaml).unwrap();
        resolve_env_in_value(&mut value).unwrap();
        let config: EtaConfig = serde_yaml::from_value(value).unwrap();
        assert_eq!(config.model.default, "deepseek-chat");
        std::env::remove_var("TEST_MODEL");
    }

    #[test]
    fn test_loader_default_path() {
        let loader = ConfigLoader::new();
        let path = loader.config_path();
        assert!(path.to_string_lossy().contains(".eta/config.yaml"));
    }

    #[test]
    fn test_loader_with_profile() {
        let loader = ConfigLoader::new().with_profile("work".to_string());
        let path = loader.config_path();
        assert!(path.to_string_lossy().contains("profiles/work/config.yaml"));
    }

    #[test]
    fn test_config_serialize_roundtrip() {
        let config = EtaConfig::default();
        let yaml = serde_yaml::to_string(&config).unwrap();
        let deserialized: EtaConfig = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(deserialized.model.provider, config.model.provider);
        assert_eq!(deserialized.model.default, config.model.default);
    }
}

// ---------------------------------------------------------------------------
// 飞书配置（从 eta-gateway 移入，避免循环依赖）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FeishuConfig {
    pub app_id: String,
    pub app_secret: String,
    #[serde(default)]
    pub verification_token: String,
    #[serde(default)]
    pub encrypt_key: Option<String>,
    #[serde(default = "default_feishu_webhook_port")]
    pub webhook_port: u16,
    #[serde(default = "default_feishu_api_base")]
    pub api_base: String,
}

fn default_feishu_webhook_port() -> u16 {
    9806
}

fn default_feishu_api_base() -> String {
    "https://open.feishu.cn/open-apis".to_string()
}
