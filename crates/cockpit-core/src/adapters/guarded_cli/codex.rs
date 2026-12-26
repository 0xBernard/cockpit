//! Single-turn JSONL inference in the caller's private, empty working directory.
//! Use the signed-in CLI without loading user config or custom tools.
use serde_json::Value;
use tokio::process::Command;

// Keep explicit disables even where the pinned CLI defaults to off. Unsupported
// options must fail the invocation rather than retry with fewer restrictions.
const DISABLED: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "shell_snapshot",
    "code_mode",
    "hooks",
    "multi_agent",
    "browser_use",
    "apps",
    "computer_use",
    "plugins",
    "image_generation",
    "view_image",
    "memories",
    "in_app_local_automation",
    "browser_use_external",
    "browser_use_full_cdp_access",
    "in_app_browser",
];

pub(super) fn configure(
    cmd: &mut Command,
    model: &str,
    effort: Option<&str>,
    service_tier: Option<&str>,
) {
    cmd.args([
        "exec",
        "--json",
        "--ephemeral",
        "--skip-git-repo-check",
        "--ignore-user-config",
        "--ignore-rules",
        "--strict-config",
        "--no-subagents",
        "--sandbox",
        "read-only",
        "-c",
        r#"approval_policy="never""#,
        "-c",
        r#"web_search="disabled""#,
        "-c",
        "mcp_servers={}",
        "-c",
        "project_doc_max_bytes=0",
    ]);
    for feature in DISABLED {
        cmd.args(["--disable", feature]);
    }
    cmd.arg(format!("--model={model}"));
    if let Some(level) = effort.map(str::trim).filter(|s| !s.is_empty()) {
        let value = toml::Value::String(level.to_owned());
        cmd.arg("-c").arg(format!("model_reasoning_effort={value}"));
    }
    // Each invocation starts a fresh ephemeral thread. Leave the default
    // untouched when the workflow did not request a speed override.
    if let Some(tier) = service_tier {
        cmd.arg("-c").arg(format!(r#"service_tier="{tier}""#));
    }
    cmd.arg("-");
}

fn successful(value: &Value) -> bool {
    value["error"].is_null() && (value["status"].is_null() || value["status"] == "completed")
}

/// Inspect *every* event, including in-progress items. A later answer cannot
/// legitimize an unexpected native tool call or a partially failed turn.
pub(super) fn parse(stdout: &str) -> Result<(String, Option<Value>), String> {
    let mut answer = None;
    let mut complete = false;
    let mut usage = None;
    for line in stdout.lines().filter(|s| !s.trim().is_empty()) {
        if complete {
            return Err("Unexpected Codex output after turn completion".into());
        }
        let event: Value = serde_json::from_str(line).map_err(|_| "Invalid Codex JSONL")?;
        if !event["error"].is_null() {
            return Err("Codex reported an error".into());
        }
        match event["type"].as_str() {
            Some("thread.started" | "turn.started") if answer.is_none() => {}
            Some(kind @ ("item.started" | "item.updated" | "item.delta" | "item.completed")) => {
                let item = &event["item"];
                if !matches!(item["type"].as_str(), Some("reasoning" | "agent_message")) {
                    return Err("Codex emitted a native tool or unsupported item".into());
                }
                if !item["error"].is_null() {
                    return Err("Codex reported a failed item".into());
                }
                if kind != "item.completed" {
                    continue;
                }
                if !successful(item) || !successful(&event) {
                    return Err("Codex did not complete an item".into());
                }
                if item["type"] == "reasoning" || item["phase"] == "commentary" {
                    continue;
                }
                if answer.is_some() || !(item["phase"].is_null() || item["phase"] == "final_answer")
                {
                    return Err("Ambiguous Codex answer".into());
                }
                let text = item["text"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Missing Codex answer")?;
                answer = Some(text.to_owned());
            }
            Some("turn.completed") if successful(&event) => {
                usage = event["usage"].as_object().cloned().map(Value::Object);
                complete = true;
            }
            _ => return Err("Unexpected or unsuccessful Codex event".into()),
        }
    }
    if !complete {
        return Err("Missing Codex turn completion".into());
    }
    Ok((answer.ok_or("Missing Codex answer")?, usage))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPLY: &str = r#"{"type":"item.completed","item":{"type":"agent_message","text":"OK"}}"#;
    const END: &str = r#"{"type":"turn.completed","usage":{"input_tokens":12}}"#;

    #[test]
    fn fresh_restricted_stdin_command() {
        let mut cmd = Command::new("codex");
        configure(&mut cmd, "gpt-test", Some("high"), None);
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect();
        assert_eq!(args.first(), Some(&"exec"));
        assert_eq!(args.last(), Some(&"-"));
        for arg in [
            "--model=gpt-test",
            "--json",
            "--ephemeral",
            "--ignore-user-config",
            "--ignore-rules",
            "--strict-config",
            "--no-subagents",
            r#"approval_policy="never""#,
            r#"web_search="disabled""#,
            "mcp_servers={}",
            r#"model_reasoning_effort="high""#,
        ] {
            assert!(args.contains(&arg), "missing {arg}");
        }
        assert!(args.windows(2).any(|a| a == ["--sandbox", "read-only"]));
        for feature in DISABLED {
            assert!(args.windows(2).any(|a| a == ["--disable", *feature]));
        }
        assert!(!args.contains(&"--enable"));
        assert!(!args.iter().any(|arg| arg.starts_with("service_tier=")));
    }

    #[test]
    fn returns_only_final_message_and_usage() {
        let events = [
            r#"{"type":"thread.started","thread_id":"id"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"type":"reasoning","text":"other"}}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","phase":"commentary","text":"wait"}}"#,
            REPLY,
            END,
        ];
        let (text, usage) = parse(&events.join("\n")).unwrap();
        assert_eq!(text, "OK");
        assert_eq!(usage.unwrap()["input_tokens"], 12);
    }

    #[test]
    fn rejects_native_tools_even_if_a_final_answer_follows() {
        for kind in [
            "command_execution",
            "mcp_tool_call",
            "file_change",
            "web_search",
            "unknown",
        ] {
            for stage in ["started", "updated", "delta", "completed"] {
                let event =
                    serde_json::json!({"type":format!("item.{stage}"),"item":{"type":kind}});
                assert!(parse(&format!("{event}\n{REPLY}\n{END}")).is_err());
            }
        }
    }

    #[test]
    fn rejects_missing_failed_and_ambiguous_results_without_echoing_output() {
        for stream in [
            String::new(),
            REPLY.into(),
            END.into(),
            format!("{REPLY}\n{REPLY}\n{END}"),
            format!("{REPLY}\n{END}\n{END}"),
            format!("bad input\n{REPLY}\n{END}"),
            format!("{}\n{END}", REPLY.replace("OK", "  ")),
            format!(
                "{REPLY}\n{}",
                r#"{"type":"turn.completed","status":"failed"}"#
            ),
            format!("{REPLY}\n{}", r#"{"type":"error","message":"private"}"#),
        ] {
            assert!(!parse(&stream).unwrap_err().contains("private"));
        }
    }
}
