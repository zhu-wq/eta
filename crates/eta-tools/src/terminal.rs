use std::time::{Duration, Instant};

use tokio::process::Command;

// ---------------------------------------------------------------------------
// 执行结果
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub duration: Duration,
    pub truncated: bool,
    pub command: String,
}

// ---------------------------------------------------------------------------
// 错误类型
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    #[error("failed to execute command: {0}")]
    Io(#[from] std::io::Error),

    #[error("command timed out after {0}s")]
    Timeout(u64),

    #[error("command rejected: {0}")]
    Rejected(String),
}

// ---------------------------------------------------------------------------
// 终端后端
// ---------------------------------------------------------------------------

pub struct TerminalBackend {
    timeout_secs: u64,
    max_output_bytes: usize,
}

impl Default for TerminalBackend {
    fn default() -> Self {
        Self {
            timeout_secs: 30,
            max_output_bytes: 100_000, // ~100KB
        }
    }
}

impl TerminalBackend {
    pub fn new(timeout_secs: u64, max_output_bytes: usize) -> Self {
        Self {
            timeout_secs,
            max_output_bytes,
        }
    }

    pub fn timeout_secs(&self) -> u64 {
        self.timeout_secs
    }

    /// 异步执行 shell 命令，带超时控制
    pub async fn execute(&self, command: &str) -> Result<ExecResult, TerminalError> {
        let start = Instant::now();

        let child = Command::new("sh")
            .arg("-c")
            .arg(command)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true) // 超时时子进程被自动 kill
            .spawn()
            .map_err(TerminalError::Io)?;

        let timeout = Duration::from_secs(self.timeout_secs);

        // wait_with_output 消费 child；超时时 future 被 drop，
        // kill_on_drop 确保 child 进程被终止
        let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Ok(result) => result.map_err(TerminalError::Io)?,
            Err(_) => return Err(TerminalError::Timeout(self.timeout_secs)),
        };

        let duration = start.elapsed();

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let exit_code = output.status.code().unwrap_or(-1);

        let truncated = stdout.len() > self.max_output_bytes;
        let stdout = if truncated {
            format!(
                "{}...\n[output truncated at {} bytes]",
                &stdout[..self.max_output_bytes.min(stdout.len())],
                self.max_output_bytes
            )
        } else {
            stdout
        };

        Ok(ExecResult {
            stdout,
            stderr,
            exit_code,
            duration,
            truncated,
            command: command.to_string(),
        })
    }

    /// 检查命令是否在允许路径中
    pub fn is_path_allowed(&self, _path: &str) -> bool {
        // Phase 1: 允许所有路径
        true
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_execute_echo() {
        let backend = TerminalBackend::default();
        let result = backend.execute("echo hello").await.unwrap();
        assert_eq!(result.stdout.trim(), "hello");
        assert_eq!(result.exit_code, 0);
    }

    #[tokio::test]
    async fn test_execute_failure() {
        let backend = TerminalBackend::default();
        let result = backend.execute("exit 42").await.unwrap();
        assert_eq!(result.exit_code, 42);
    }

    #[tokio::test]
    async fn test_execute_stderr() {
        let backend = TerminalBackend::default();
        let result = backend.execute("echo error >&2").await.unwrap();
        assert_eq!(result.stderr.trim(), "error");
    }

    #[tokio::test]
    async fn test_execute_not_found() {
        let backend = TerminalBackend::default();
        let result = backend.execute("nonexistent_command_xyz123").await.unwrap();
        assert_eq!(result.exit_code, 127);
    }

    #[tokio::test]
    async fn test_timeout_config() {
        let backend = TerminalBackend::new(10, 5000);
        let result = backend.execute("echo fast").await.unwrap();
        assert_eq!(result.stdout.trim(), "fast");
    }

    #[tokio::test]
    async fn test_output_truncation() {
        let backend = TerminalBackend::new(30, 10);
        let result = backend.execute("echo 1234567890abcdef").await.unwrap();
        assert!(result.truncated);
        assert!(result.stdout.contains("truncated"));
    }

    #[tokio::test]
    async fn test_timeout_actually_triggers() {
        // 1 秒超时，sleep 10 秒的命令应该被杀掉
        let backend = TerminalBackend::new(1, 100_000);
        let result = backend.execute("sleep 10").await;
        assert!(matches!(result, Err(TerminalError::Timeout(1))));
    }
}
