use crate::adapters::kill_process_tree;
use std::{collections::BTreeMap, path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, sync::watch};

const MAX_CHECK_OUTPUT_HEAD_BYTES: usize = 2 * 1024;
const MAX_CHECK_OUTPUT_TAIL_BYTES: usize = 14 * 1024;

/// Autodetects a default verification shell command from common workspace manifests.
pub fn detect_workspace_check_command(workspace_root: &Path) -> Option<String> {
    if workspace_root.join("Cargo.toml").is_file() {
        return Some("cargo test".into());
    }
    if workspace_root.join("package.json").is_file() {
        return Some("npm test".into());
    }
    if workspace_root.join("pyproject.toml").is_file()
        || workspace_root.join("pytest.ini").is_file()
    {
        return Some("pytest".into());
    }
    if workspace_root.join("go.mod").is_file() {
        return Some("go test ./...".into());
    }
    if let Ok(entries) = std::fs::read_dir(workspace_root) {
        let has_dotnet = entries.flatten().any(|e| {
            let p = e.path();
            p.is_file()
                && matches!(
                    p.extension().and_then(|s| s.to_str()),
                    Some("sln" | "slnx" | "csproj" | "fsproj")
                )
        });
        if has_dotnet {
            return Some("dotnet test".into());
        }
    }
    None
}

pub(crate) struct ShellCheckResult {
    pub exit_code: Option<i32>,
    pub output: String,
    pub raw_stdout: Vec<u8>,
    pub timed_out: bool,
    pub cancelled: bool,
}

pub(crate) async fn run_shell_check(
    workspace_root: &Path,
    command: &str,
    timeout: Duration,
    envs: &BTreeMap<String, String>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> ShellCheckResult {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let mut std_cmd = std::process::Command::new("cmd.exe");
        // `/S` strips exactly one outer pair of quotes and executes `command` verbatim,
        // avoiding Rust's default `\"` escaping which cmd.exe does not unescape.
        std_cmd
            .arg("/D")
            .arg("/S")
            .arg("/C")
            .raw_arg(format!("\"{command}\""))
            .creation_flags(CREATE_NO_WINDOW);
        Command::from(std_cmd)
    };

    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        #[cfg(unix)]
        {
            // Isolate check/script subprocesses in their own process group so timeouts/aborts
            // terminate spawned child binaries as well as the shell wrapper.
            c.process_group(0);
        }
        c
    };

    cmd.current_dir(workspace_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in envs {
        cmd.env(k, v);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return ShellCheckResult {
                exit_code: Some(-1),
                output: format!("Failed to spawn command '{command}': {err}"),
                raw_stdout: Vec::new(),
                timed_out: false,
                cancelled: false,
            };
        }
    };

    let child_pid = child.id();
    let stdout_task = child.stdout.take().map(|mut out| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf).await;
            buf
        })
    });
    let stderr_task = child.stderr.take().map(|mut err| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = err.read_to_end(&mut buf).await;
            buf
        })
    });

    enum WaitOutcome {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let wait_outcome = tokio::select! {
        status = child.wait() => WaitOutcome::Exited(status),
        _ = tokio::time::sleep(timeout) => WaitOutcome::TimedOut,
        _ = wait_cancelled(cancel_rx) => WaitOutcome::Cancelled,
    };

    match wait_outcome {
        WaitOutcome::Cancelled => {
            kill_process_tree(&mut child, child_pid).await;
            ShellCheckResult {
                exit_code: None,
                output: "Command cancelled.".into(),
                raw_stdout: Vec::new(),
                timed_out: false,
                cancelled: true,
            }
        }
        WaitOutcome::TimedOut => {
            kill_process_tree(&mut child, child_pid).await;
            let (raw_stdout, combined) = join_check_streams(stdout_task, stderr_task).await;
            let body = tail_biased_truncate(
                &combined,
                MAX_CHECK_OUTPUT_HEAD_BYTES,
                MAX_CHECK_OUTPUT_TAIL_BYTES,
            );
            ShellCheckResult {
                exit_code: None,
                output: format!("[Command timed out after {}s]\n{}", timeout.as_secs(), body),
                raw_stdout,
                timed_out: true,
                cancelled: false,
            }
        }
        WaitOutcome::Exited(status_res) => {
            let code = status_res.ok().and_then(|s| s.code()).or(Some(-1));
            let (raw_stdout, combined) = join_check_streams(stdout_task, stderr_task).await;
            let output = tail_biased_truncate(
                &combined,
                MAX_CHECK_OUTPUT_HEAD_BYTES,
                MAX_CHECK_OUTPUT_TAIL_BYTES,
            );
            ShellCheckResult {
                exit_code: code,
                output,
                raw_stdout,
                timed_out: false,
                cancelled: false,
            }
        }
    }
}

async fn join_check_streams(
    stdout_task: Option<tokio::task::JoinHandle<Vec<u8>>>,
    stderr_task: Option<tokio::task::JoinHandle<Vec<u8>>>,
) -> (Vec<u8>, String) {
    let stdout_bytes = match stdout_task {
        Some(h) => tokio::time::timeout(Duration::from_millis(500), h)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let stderr_bytes = match stderr_task {
        Some(h) => tokio::time::timeout(Duration::from_millis(500), h)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(),
        None => Vec::new(),
    };

    let out_str = String::from_utf8_lossy(&stdout_bytes);
    let err_str = String::from_utf8_lossy(&stderr_bytes);
    let combined = match (out_str.trim().is_empty(), err_str.trim().is_empty()) {
        (true, true) => "(no output)".into(),
        (false, true) => out_str.into_owned(),
        (true, false) => err_str.into_owned(),
        (false, false) => format!(
            "{}\n--- stderr ---\n{}",
            out_str.trim_end(),
            err_str.trim_end()
        ),
    };
    (stdout_bytes, combined)
}

pub fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n...[truncated]...", &s[..end])
}

/// Preserves both the leading context (`head_bytes`) and the trailing failure summary (`tail_bytes`).
pub fn tail_biased_truncate(s: &str, head_bytes: usize, tail_bytes: usize) -> String {
    let max_total = head_bytes.saturating_add(tail_bytes);
    if s.len() <= max_total {
        return s.to_string();
    }
    let mut head_end = head_bytes.min(s.len());
    while head_end > 0 && !s.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = s.len().saturating_sub(tail_bytes);
    while tail_start < s.len() && !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if head_end >= tail_start {
        return s.to_string();
    }
    let omitted = tail_start - head_end;
    format!(
        "{}\n\n...[omitted {omitted} bytes]...\n\n{}",
        &s[..head_end],
        &s[tail_start..]
    )
}

pub(crate) async fn wait_cancelled(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    while cancel_rx.changed().await.is_ok() {
        if *cancel_rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}
