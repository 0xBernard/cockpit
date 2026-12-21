use crate::{BackendHealth, TurnEvent};
use regex::Regex;
use serde_json::Value;
use std::sync::{Mutex, OnceLock};

// Seed the provider conversation once. ACP and the print CLI retain this on resume.
pub(super) fn prompt(text: String, fresh: bool) -> String {
    let rules = include_str!("GEMINI.md").trim();
    if fresh && !text.contains(rules) {
        format!("{rules}\n\n{text}")
    } else {
        text
    }
}

// Both transports share one account. Rebuilding the registry must not reset it.
pub(crate) static LIMIT: Limit = Limit(Mutex::new(0));
pub(super) const PAUSED: &str =
    "Antigravity is issuing 429's, please switch to a different provider or take a break.";
const FIRST: &str = "Antigravity returned HTTP 429 (Too Many Requests).";

pub(crate) struct Limit(Mutex<u8>);

impl Limit {
    pub(crate) fn check(&self) -> Result<(), &'static str> {
        if *self.0.lock().unwrap() >= 2 {
            Err(PAUSED)
        } else {
            Ok(())
        }
    }

    pub(super) fn hit(&self) -> &'static str {
        let mut strikes = self.0.lock().unwrap();
        if *strikes == 0 {
            *strikes = 1;
            FIRST
        } else {
            *strikes = 2;
            PAUSED
        }
    }

    pub(super) fn success(&self) {
        // An older in-flight request must never reopen a paused provider.
        let mut strikes = self.0.lock().unwrap();
        if *strikes == 1 {
            *strikes = 0;
        }
    }
}

pub(super) fn paused_health() -> BackendHealth {
    BackendHealth {
        reachable: false,
        authenticated: None,
        version: None,
        message: Some(PAUSED.into()),
    }
}

pub(super) fn limited(message: &str) -> bool {
    matches!(message, FIRST | PAUSED)
}

pub(super) fn error(message: &str) -> TurnEvent {
    TurnEvent::TurnError {
        code: if message == PAUSED {
            "antigravity_paused"
        } else {
            "rate_limited"
        }
        .into(),
        message: message.into(),
        retryable: false,
    }
}

// Only inspect provider diagnostics, never assistant output, prompts or usage counts.
pub(super) fn diagnostic(text: &str) -> bool {
    static HTTP_429: OnceLock<Regex> = OnceLock::new();
    HTTP_429.get_or_init(|| Regex::new(
        r"(?im)(?:^\s*429\b|\b(?:http(?:/\d(?:\.\d)?)?|status(?:\s*code)?|code|error|response)[\s:=]+\b429\b|\b429\D{1,8}(?:too many requests|resource_exhausted)\b)"
    ).unwrap()).is_match(text)
}

pub(crate) fn is_429(value: &Value) -> bool {
    match value {
        Value::String(s) => diagnostic(s),
        Value::Number(n) => n.as_u64() == Some(429),
        Value::Array(items) => items.iter().any(is_429),
        Value::Object(obj) => [
            "code",
            "status",
            "statusCode",
            "status_code",
            "httpStatus",
            "http_status",
            "message",
            "error",
            "errors",
            "data",
            "details",
            "cause",
        ]
        .iter()
        .any(|k| obj.get(*k).is_some_and(is_429)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fresh_conversations_get_one_copy_of_the_efficiency_rule() {
        let text = "project instructions\n\ncurrent request";
        let first = prompt(text.into(), true);
        assert!(first.starts_with("# Work Efficiently"));
        assert!(first.ends_with(text));
        assert_eq!(prompt(first.clone(), true), first);
        assert_eq!(prompt(text.into(), false), text);
    }

    #[test]
    fn success_clears_one_strike_but_cannot_reopen_after_two() {
        let limit = Limit(Mutex::new(0));
        assert_eq!(limit.hit(), FIRST);
        assert!(limit.check().is_ok());
        limit.success();
        assert_eq!(limit.hit(), FIRST);
        assert_eq!(limit.hit(), PAUSED);
        limit.success();
        assert_eq!(limit.check(), Err(PAUSED));
        assert!(
            matches!(error(PAUSED), TurnEvent::TurnError { retryable:false, ref message, .. } if message == PAUSED)
        );
    }

    #[test]
    fn cli_distinguishes_output_from_a_rate_limit() {
        use crate::parsers::{Cli, StreamParser};
        let mut parser = StreamParser::new(Cli::Agy);
        let events = parser
            .feed_line(
                r#"{"result":{"status":"SUCCESS","response":"HTTP 429","usage":{"tokens":429}}}"#,
            )
            .unwrap();
        assert!(matches!(
            events.last(),
            Some(TurnEvent::TurnComplete { .. })
        ));
        for line in [
            r#"{"result":{"status":"ERROR","response":"HTTP 429"}}"#,
            r#"{"error":{"code":429}}"#,
            r#"{"code":"429"}"#,
        ] {
            let events = parser.feed_line(line).unwrap();
            assert!(
                matches!(events.as_slice(), [TurnEvent::TurnError { code, .. }] if code == "agy_http_429")
            );
        }
    }

    #[test]
    fn recognizes_provider_errors_only() {
        assert!(is_429(
            &json!({"code":-32603, "data":{"error":{"statusCode":429}}})
        ));
        assert!(is_429(
            &json!({"message":"upstream HTTP/1.1 429 Too Many Requests"})
        ));
        assert!(diagnostic("status code: 429"));
        assert!(!diagnostic("HTTP 4290"));
        assert!(!is_429(
            &json!({"usage":{"tokens":429},"response":"HTTP 429","message":"line 429"})
        ));
    }
}
