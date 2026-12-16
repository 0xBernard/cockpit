use super::{
    process::{run, Output},
    Agent, CodexRunner, Control, Executor, Path, PathBuf, Report,
};
use crate::adapters::resolve_binary;
use std::{
    env, fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    process::{Command, Stdio},
    time::Duration,
};

const PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
const PROBE_TIMEOUT: Duration = Duration::from_secs(25);
const SCHEMA: &str = r#"{
    "type":"object","additionalProperties":false,
    "required":["approved","summary","issues","manual_checks"],
    "properties":{
        "approved":{"type":"boolean"},
        "summary":{"type":"string"},
        "issues":{"type":"array","items":{"type":"string"}},
        "manual_checks":{"type":"array","items":{"type":"string"}}
    }
}"#;

type Result<T> = std::result::Result<T, String>;

/// The private sibling contains the prompt, schema and response. Nothing in it
/// may be read or written by the project's commands or the model's tools.
struct Invocation {
    binary: PathBuf,
    dir: PathBuf,
    scratch: PathBuf,
}

impl Drop for Invocation {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

fn path_str(path: &Path) -> Result<&str> {
    let s = path.to_str().ok_or("Local runs require Unicode paths")?;
    if !path.is_absolute()
        || s.contains(['*', '?', '[', ']', '{', '}'])
        || s.chars().any(char::is_control)
    {
        return Err("Local runs require literal absolute paths".into());
    }
    Ok(s)
}

impl Invocation {
    fn new(configured: &Path, dir: &Path) -> Result<Self> {
        let binary = resolve_binary(configured)
            .and_then(|p| p.canonicalize().ok())
            .ok_or("Codex executable unavailable. Check its path in Providers.")?;
        let dir = dir
            .canonicalize()
            .map_err(|_| "Local run folder unavailable")?;
        path_str(&binary)?;
        path_str(&dir)?;
        if binary.starts_with(&dir)
            || !dir.is_dir()
            || [".git", ".codex"]
                .iter()
                .any(|entry| dir.join(entry).symlink_metadata().is_ok())
        {
            return Err(
                "Expected an isolated export without Git metadata or local Codex configuration"
                    .into(),
            );
        }
        let scratch = dir
            .parent()
            .ok_or("Invalid run directory")?
            .join(format!(".call-{}", uuid::Uuid::now_v7()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&scratch)
            .map_err(|_| "Cannot create private local run folder")?;
        Ok(Self {
            binary,
            dir,
            scratch,
        })
    }

    // Only the outer provider can use the configured local CLI login. Never
    // inherit ambient tokens, agent sockets, proxy settings or project env.
    fn command(&self, provider: bool) -> Result<Command> {
        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.dir)
            .env_clear()
            .env("PATH", PATH)
            .env("LANG", "en_US.UTF-8")
            .env("NO_COLOR", "1");
        if provider {
            cmd.env(
                "HOME",
                env::var_os("HOME").ok_or("Missing daemon home folder")?,
            );
            if let Some(home) = env::var_os("CODEX_HOME") {
                cmd.env("CODEX_HOME", home);
            }
        } else {
            cmd.env("HOME", &self.scratch)
                .env("CODEX_HOME", &self.scratch);
        }
        Ok(cmd)
    }

    fn permissions(&self, write: bool) -> String {
        // The provider starts its own filesystem helper inside its sandbox.
        // Include the resolved executable itself, never a whole package tree.
        let mut roots = toml::Table::new();
        roots.insert(":minimal".into(), "read".into());
        roots.insert(self.binary.to_str().unwrap().into(), "read".into());
        roots.insert(
            self.dir.to_str().unwrap().into(),
            if write { "write" } else { "read" }.into(),
        );
        format!(
            "permissions={{local_run={{filesystem={},network={{enabled=false}}}}}}",
            toml::Value::Table(roots)
        )
    }

    fn sandbox(&self, write: bool) -> Result<Command> {
        let mut cmd = self.command(false)?;
        cmd.args([
            "sandbox",
            "-P",
            "local_run",
            "-c",
            &self.permissions(write),
            "--",
        ])
        .args([
            "/usr/bin/env",
            "-i",
            &format!("PATH={PATH}"),
            &format!("HOME={}", self.dir.display()),
            "LANG=en_US.UTF-8",
            "GIT_CONFIG_NOSYSTEM=1",
            "GIT_CONFIG_GLOBAL=/dev/null",
            "GIT_ALLOW_PROTOCOL=",
            "GIT_TERMINAL_PROMPT=0",
            "npm_config_offline=true",
            "CARGO_NET_OFFLINE=true",
        ]);
        Ok(cmd)
    }

    fn probe(&self, write: bool, control: &Control<'_>) -> Result<()> {
        const SCRIPT: &str = r#"
            set -eu
            "$1" --version
            test "$(/bin/cat "$2")" = inside
            if /bin/cat "$3" 2>/dev/null; then exit 2; fi
            if (echo outside > "$3") 2>/dev/null; then exit 3; fi
            if (echo edited > "$2") 2>/dev/null; then test "$4" = write; else test "$4" = read; fi
            echo "probe-ok"
        "#;
        let marker = self.dir.join(format!(".probe-{}", uuid::Uuid::now_v7()));
        let guard = self.scratch.join("guard");
        let mut cmd = self.sandbox(write)?;
        let mode = if write { "write" } else { "read" };
        cmd.args(["/bin/sh", "-c", SCRIPT, "probe"])
            .arg(&self.binary)
            .arg(&marker)
            .arg(&guard)
            .arg(mode);
        fs::write(&guard, "outside")
            .and_then(|_| fs::write(&marker, "inside"))
            .map_err(|_| "Cannot prepare sandbox probe")?;
        let output = run(cmd, Stdio::null(), control, PROBE_TIMEOUT);
        let inside = fs::read_to_string(&marker).ok();
        fs::remove_file(marker).map_err(|_| "Cannot finish sandbox probe")?;
        let output = output?;
        if !output.status.success()
            || !String::from_utf8_lossy(&output.bytes)
                .lines()
                .any(|l| l == "probe-ok")
            || inside.as_deref() != Some(if write { "edited\n" } else { "inside" })
            || fs::read_to_string(guard).as_deref().ok() != Some("outside")
        {
            return Err(format!("Codex {mode} sandbox could not verify helper launch and file isolation under this account. No model started. Check the native Codex installation and sandbox support."));
        }
        Ok(())
    }
}

impl Executor for CodexRunner {
    fn preflight(
        &self,
        dir: &Path,
        write: bool,
        checks: &[String],
        control: &Control<'_>,
    ) -> Result<()> {
        control.check()?;
        let call = Invocation::new(&self.binary, dir)?;
        let mut help = call.command(true)?;
        help.args(["exec", "--help"]);
        let out = run(help, Stdio::null(), control, PROBE_TIMEOUT)?;
        let text = String::from_utf8_lossy(&out.bytes);
        if !out.status.success()
            || [
                "--ignore-user-config",
                "--ignore-rules",
                "--output-schema",
                "--ephemeral",
            ]
            .iter()
            .any(|flag| !text.contains(flag))
        {
            return Err(
                "Update Codex to a version supporting isolated, ephemeral execution.".into(),
            );
        }
        let mut login = call.command(true)?;
        login.args(["login", "status"]);
        if !run(login, Stdio::null(), control, PROBE_TIMEOUT)?
            .status
            .success()
        {
            return Err("Codex login unavailable for the daemon account.".into());
        }
        call.probe(false, control)?;
        if write {
            call.probe(true, control)?;
        }
        // Parse only; never source or evaluate a check during preview. Look up
        // simple first words without guessing about shell syntax or local files.
        for (index, check) in checks.iter().enumerate() {
            let first = check.split_whitespace().next().ok_or("Empty check")?;
            let tool = if first.as_bytes()[0].is_ascii_alphanumeric()
                && first
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_+.-".contains(&c))
            {
                first
            } else {
                ""
            };
            let mut syntax = call.sandbox(true)?;
            syntax.args([
                "/bin/sh",
                "-c",
                r#"
                /bin/sh -n -c "$1" || exit 1
                if test -n "$2"; then command -v "$2" >/dev/null || exit 2; fi
            "#,
                "check-availability",
                check,
                tool,
            ]);
            let status = run(syntax, Stdio::null(), control, PROBE_TIMEOUT)?.status;
            if status.code() == Some(2) && !tool.is_empty() {
                return Err(format!(
                    "Tool {tool} unavailable inside the sandbox for check {}.",
                    index + 1
                ));
            }
            if !status.success() {
                return Err(format!(
                    "Cannot validate check {} in the local sandbox.",
                    index + 1
                ));
            }
        }
        Ok(())
    }

    fn agent(
        &self,
        dir: &Path,
        agent: &Agent,
        write: bool,
        prompt: &str,
        control: &Control<'_>,
    ) -> Result<Report> {
        control.check()?;
        let call = Invocation::new(&self.binary, dir)?;
        let schema = call.scratch.join("schema.json");
        let output = call.scratch.join("report.json");
        let input = call.scratch.join("input");
        let stdin = fs::write(&schema, SCHEMA)
            .and_then(|_| fs::write(&input, prompt))
            .and_then(|_| fs::File::open(input))
            .map_err(|_| "Cannot prepare private agent input")?;
        let shell = format!("shell_environment_policy={{inherit=\"none\",set={{PATH=\"{PATH}\",HOME={},LANG=\"en_US.UTF-8\"}}}}",
            toml::Value::String(path_str(&call.dir)?.into()));
        let effort = format!(
            "model_reasoning_effort={}",
            toml::Value::String(agent.effort.clone())
        );
        let mut cmd = call.command(true)?;
        cmd.args([
            "exec",
            "--ignore-user-config",
            "--ignore-rules",
            "--ephemeral",
            "--skip-git-repo-check",
            "--disable",
            "shell_snapshot",
            "-m",
            &agent.model,
            "-c",
            &effort,
            "-c",
            &call.permissions(write),
            "-c",
            "default_permissions=\"local_run\"",
            "-c",
            "approval_policy=\"never\"",
            "-c",
            "web_search=\"disabled\"",
            "-c",
            "allow_login_shell=false",
            "-c",
            &shell,
            "--output-schema",
        ])
        .arg(schema)
        .arg("--output-last-message")
        .arg(&output)
        .arg("-");
        let out = run(cmd, stdin.into(), control, Duration::from_secs(3600))?;
        if !out.status.success() {
            let e = String::from_utf8_lossy(&out.bytes).to_lowercase();
            let reason = if e.contains("sandbox")
                && (e.contains("helper") || e.contains("operation not permitted"))
            {
                "Codex sandbox helper failed. Check the local CLI installation."
            } else if e.contains("rate limit") || e.contains("usage limit") || e.contains("quota") {
                "Codex usage limit reached. No provider switch."
            } else {
                "Codex stopped before returning a verified result."
            };
            return Err(reason.into());
        }
        let meta = output
            .symlink_metadata()
            .map_err(|_| "Missing Codex report")?;
        if !meta.is_file() || meta.nlink() != 1 || meta.len() > 32768 {
            return Err("Unexpected Codex report".into());
        }
        let bytes = fs::read(output).map_err(|_| "Unreadable Codex report")?;
        let report: Report =
            serde_json::from_slice(&bytes).map_err(|_| "Malformed Codex report")?;
        if report.summary.trim().is_empty() {
            return Err("Missing Codex summary".into());
        }
        Ok(report)
    }

    fn check(&self, dir: &Path, command: &str, control: &Control<'_>) -> Result<()> {
        control.check()?;
        let call = Invocation::new(&self.binary, dir)?;
        let mut cmd = call.sandbox(true)?;
        cmd.args(["/bin/sh", "-c", command]);
        let out = run(cmd, Stdio::null(), control, Duration::from_secs(1800))?;
        if !out.status.success() {
            return Err(check_error(out));
        }
        Ok(())
    }
}

fn check_error(out: Output) -> String {
    // The check has a clean environment. Never forward command echoes with
    // host paths, credentials or control sequences into the repair prompt.
    let text = String::from_utf8_lossy(&out.bytes);
    let mut tail: Vec<_> = text
        .lines()
        .rev()
        .filter(|line| {
            let s = line.to_ascii_lowercase();
            !s.is_empty()
                && s.len() <= 180
                && !s.chars().any(char::is_control)
                && !s.contains(['/', '\\', '~', '='])
                && ![
                    "token",
                    "secret",
                    "password",
                    "auth",
                    "key",
                    "cookie",
                    "bearer",
                    "credential",
                ]
                .iter()
                .any(|k| s.contains(k))
                && s.split_whitespace().all(|w| w.len() < 40)
        })
        .take(6)
        .collect();
    tail.reverse();
    format!("Isolated check failed ({}) {}", out.status, tail.join("\n"))
}

#[cfg(test)]
mod tests;
