//! One text-only Claude turn. The host supplies the prompt on stdin and owns
//! the isolated working directory, process lifetime and all workspace tools.
use serde::Deserialize;
use serde_json::Value;
use tokio::process::Command;

pub(super) fn configure(cmd: &mut Command, model: &str, effort: Option<&str>) {
    cmd.args([
        "-p",
        "--output-format",
        "json",
        "--tools",
        "",
        "--permission-mode",
        "dontAsk",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--safe-mode",
        "--restricted",
        "--no-chrome",
        "--disable-slash-commands",
        "--settings",
        r#"{"disableAllHooks":true}"#,
        "--max-turns",
        "1",
    ]);
    // Bind values to their flags so even a leading '-' cannot add an option.
    let model = model.trim();
    if !model.is_empty() && model != "default" {
        cmd.arg(format!("--model={model}"));
    }
    if let Some(effort) = effort.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg(format!("--effort={effort}"));
    }
}

#[derive(Deserialize)]
struct Response {
    #[serde(rename = "type")]
    kind: String,
    subtype: String,
    is_error: bool,
    error: Option<Value>,
    #[serde(default)]
    errors: Vec<Value>,
    #[serde(default)]
    permission_denials: Vec<Value>,
    num_turns: Option<u64>,
    stop_reason: Option<String>,
    result: String,
    usage: Option<Value>,
}

pub(super) fn parse(stdout: &str) -> Result<(String, Option<Value>), String> {
    let response: Response = serde_json::from_str(stdout)
        .map_err(|_| "Claude returned an invalid JSON result.".to_string())?;
    if response.kind != "result"
        || response.subtype != "success"
        || response.is_error
        || response.error.is_some()
        || !response.errors.is_empty()
        || !response.permission_denials.is_empty()
        || response.num_turns.is_some_and(|n| n != 1)
        || response
            .stop_reason
            .as_deref()
            .is_some_and(|r| r != "end_turn")
        || response.result.trim().is_empty()
    {
        return Err("Claude did not complete a single text-only turn.".into());
    }
    Ok((response.result, response.usage))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn isolated_text_only_invocation() {
        let mut cmd = Command::new("claude");
        configure(&mut cmd, "claude-test", Some("high"));
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect();
        assert!(args.windows(2).any(|pair| pair == ["--tools", ""]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--permission-mode", "dontAsk"]));
        for arg in [
            "--strict-mcp-config",
            "--no-session-persistence",
            "--safe-mode",
            "--restricted",
            "--no-chrome",
            "--disable-slash-commands",
            r#"{"disableAllHooks":true}"#,
            "--model=claude-test",
            "--effort=high",
        ] {
            assert!(args.contains(&arg), "missing {arg}");
        }
    }

    fn success() -> Value {
        json!({"type":"result","subtype":"success","is_error":false,"result":"answer",
            "num_turns":1,"permission_denials":[],"stop_reason":"end_turn",
            "usage":{"input_tokens":4,"output_tokens":2}})
    }

    #[test]
    fn returns_one_answer_with_raw_usage() {
        let result = success();
        let (text, usage) = parse(&result.to_string()).unwrap();
        assert_eq!(text, "answer");
        assert_eq!(usage.as_ref(), Some(&result["usage"]));
    }

    #[test]
    fn rejects_denied_incomplete_or_ambiguous_results() {
        for (field, value) in [
            ("permission_denials", json!([{"tool_name":"Bash"}])),
            ("permission_denials", Value::Null),
            ("is_error", json!(true)),
            ("errors", json!(["failed"])),
            ("subtype", json!("error_max_turns")),
            ("num_turns", json!(2)),
            ("stop_reason", json!("tool_use")),
            ("stop_reason", json!("max_tokens")),
            ("result", json!(" ")),
        ] {
            let mut result = success();
            result[field] = value;
            assert!(parse(&result.to_string()).is_err(), "{field}");
        }
        assert!(parse(&format!("{}\n{}", success(), success())).is_err());
    }
}
