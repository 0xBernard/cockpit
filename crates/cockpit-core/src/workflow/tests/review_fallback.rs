use super::*;

const REVIEW: &str = r#"
id = "review-check"
title = "Review"
[review_fallback]
provider = "codex"
tier = "medium"
[[steps]]
kind = "skill"
id = "review"
title = "Review"
sandbox = "read_only"
fresh_context = true
provider = "gemini"
provider_role = "reviewer"
tier = "medium"
prompt = "Review this supplied patch"
output = {file = "findings.json", schema = "findings"}
"#;
const CLEAN: &str = r#"{"items":[]}"#;
const BLOCKED: &str = r#"{"items":[{"id":"1","title":"Incorrect limit","severity":"MAJOR"}]}"#;

#[derive(Clone, Copy)]
enum ResultKind {
    Reply(&'static str),
    Error(&'static str),
    PolicyRefusal,
    Cancel,
}

type Calls = Arc<Mutex<Vec<TurnRequest>>>;

fn reviewer(result: ResultKind) -> (Arc<ScriptedBackend>, Calls) {
    ScriptedBackend::new("gemini", move |_, _| {
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(4);
            let terminal = match result {
                ResultKind::Reply(text) => {
                    tx.send(TurnEvent::SessionBound {
                        provider_session_id: "gemini-only".into(),
                    })
                    .await
                    .unwrap();
                    tx.send(TurnEvent::TextDelta { text: text.into() })
                        .await
                        .unwrap();
                    TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    }
                }
                ResultKind::Error(code) => TurnEvent::TurnError {
                    code: code.into(),
                    message: "test provider error".into(),
                    retryable: false,
                },
                ResultKind::PolicyRefusal => return Err("model_policy: denied".into()),
                ResultKind::Cancel => TurnEvent::TurnComplete {
                    stop_reason: Some("cancelled".into()),
                },
            };
            tx.send(terminal).await.unwrap();
            Ok(handle)
        })
    })
}

#[test]
fn invalid_reviewer_and_fallback_pins_are_refused_even_under_a_lock() {
    let (primary, first) = reviewer(ResultKind::Reply(CLEAN));
    let (backup, second) = correctness::recording_backend(&[]);
    let (db, _, runner, _, ws, sid) = setup_harness_with_guard(primary, None, Some(backup));
    for source in [
        REVIEW.replace("gemini", "claude"),
        REVIEW.replace("codex", "claude"),
        REVIEW.replacen("tier = \"medium\"", "model = \"claude-opus-5-5\"", 1),
        REVIEW.replacen("tier = \"medium\"", "model = \"retired-catalog-alias\"", 1),
    ] {
        let def: WorkflowDefinition = toml::from_str(&source).unwrap();
        let mut req = correctness::request(&sid, "review-check");
        req.lock_provider = true;
        assert!(matches!(runner.start_custom_definition(def, req),
            Err(WorkflowError::InvalidDefinition(ref error)) if error.starts_with("model_policy:")));
    }
    assert_eq!(db.get_session_meta(&sid).unwrap().unwrap().message_count, 0);
    assert!(first.lock().unwrap().is_empty() && second.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn review_fallback_gets_one_fresh_turn_or_stops_safely() {
    use ResultKind::*;
    for (result, reply, expected, count) in [
        (Reply(""), CLEAN, "completed", 1),
        (Reply("invalid"), CLEAN, "completed", 1),
        (Error("rate_limited"), CLEAN, "completed", 1),
        (Error("acp_session_error"), CLEAN, "completed", 1),
        (Reply(""), "wrong", "awaiting_decision", 1),
        (Reply(CLEAN), "wrong", "completed", 0),
        (Reply(BLOCKED), CLEAN, "completed", 0),
        (Reply("MAJOR: bad patch"), CLEAN, "awaiting_decision", 0),
        (Error("stream_closed"), CLEAN, "interrupted", 0),
        (Error("model_policy"), CLEAN, "interrupted", 0),
        (PolicyRefusal, CLEAN, "interrupted", 0),
        (Error("persistence_error"), CLEAN, "interrupted", 0),
        (Cancel, CLEAN, "aborted", 0),
    ] {
        let (primary, primary_calls) = reviewer(result);
        let replies: &'static [&'static str] = if reply == CLEAN { &[CLEAN] } else { &["wrong"] };
        let (backup, calls) = correctness::recording_backend(replies);
        let (db, _, runner, sink, ws, sid) = setup_harness_with_guard(primary, None, Some(backup));
        let def = WorkflowDefinition::parse_toml(REVIEW).unwrap();
        let run = runner
            .start_custom_definition(def, correctness::request(&sid, "review-check"))
            .unwrap();
        let run = wait_for_run_status(&db, &sink, &run.id, expected).await;
        let saved: WorkflowDefinition = serde_json::from_str(&run.definition_json).unwrap();
        let defaults = Config::default_providers();
        let model = defaults.providers["codex"].tiers.resolve("medium").unwrap();
        assert_eq!(saved.review_fallback.unwrap().model.as_deref(), Some(model));
        let first = primary_calls.lock().unwrap();
        assert_eq!(first.len(), 1);
        assert!(first[0].user_text.contains("Do not use tools"));
        let second = calls.lock().unwrap();
        assert_eq!(second.len(), count);
        if let Some(req) = second.first() {
            assert!(req.provider_session_id.is_none());
            assert_eq!(req.model_id, model);
            assert_eq!(req.sandbox_policy, Some(SandboxPolicy::ReadOnly));
            assert!(req.user_text.contains("Do not use tools"));
            assert_eq!(run.steps[0].status, "failed");
            assert_eq!(run.steps[1].attempt, 2);
        }
        let _ = std::fs::remove_dir_all(ws.parent().unwrap());
    }
}

#[tokio::test]
async fn review_fallback_respects_provider_locks_overrides_and_repair_cap() {
    for case in ["lock", "role", "cap"] {
        let (primary, gemini) = reviewer(ResultKind::Reply(""));
        let (backup, codex) = correctness::recording_backend(&[CLEAN]);
        let (db, _, runner, sink, ws, sid) = setup_harness_with_guard(primary, None, Some(backup));
        let mut def = WorkflowDefinition::parse_toml(REVIEW).unwrap();
        let mut req = correctness::request(&sid, "review-check");
        match case {
            "lock" => req.lock_provider = true,
            "role" => {
                req.provider_roles
                    .insert("reviewer".into(), "gemini".into());
            }
            _ => def.max_auto_repairs = Some(0),
        }
        let run = runner.start_custom_definition(def, req).unwrap();
        let status = if case == "lock" {
            "completed"
        } else {
            "awaiting_decision"
        };
        let run = wait_for_run_status(&db, &sink, &run.id, status).await;
        let saved: WorkflowDefinition = serde_json::from_str(&run.definition_json).unwrap();
        assert_eq!(saved.review_fallback.is_some(), case == "cap");
        assert_eq!(
            gemini.lock().unwrap().len(),
            match case {
                "lock" => 0,
                "role" => 2,
                _ => 1,
            }
        );
        assert_eq!(codex.lock().unwrap().len(), usize::from(case == "lock"));
        let _ = std::fs::remove_dir_all(ws.parent().unwrap());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn review_fallback_obeys_guard_stop_and_reserves_a_second_attempt() {
    use std::os::unix::fs::PermissionsExt;
    for stop in [true, false] {
        let (primary, _) = reviewer(ResultKind::Reply(""));
        let (backup, codex) = correctness::recording_backend(&[CLEAN]);
        let root = std::env::temp_dir().join(new_id());
        std::fs::create_dir_all(&root).unwrap();
        let guard = root.join("guard");
        std::fs::write(
            &guard,
            r#"#!/usr/bin/env python3
import json, pathlib, sys
e = json.load(sys.stdin)
key = e["attempt_id"]
with pathlib.Path(__file__).with_name("calls").open("a") as f:
    print(e["phase"], key, file=f)
if e["phase"] == "reserve":
    action = "allow"
else:
    action = "stop" if e["trigger"]["stop"] else "continue"
print(json.dumps(dict(action=action, attempt_id=key)))
"#,
        )
        .unwrap();
        std::fs::set_permissions(&guard, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (db, _, runner, sink, ws, sid) =
            setup_harness_with_guard(primary, Some(&guard), Some(backup));
        let mut req = correctness::request(&sid, "review-check");
        req.trigger_payload_json = Some(serde_json::json!({"stop":stop}).to_string());
        let def = WorkflowDefinition::parse_toml(REVIEW).unwrap();
        let run = runner.start_custom_definition(def, req).unwrap();
        let status = if stop { "aborted" } else { "completed" };
        wait_for_run_status(&db, &sink, &run.id, status).await;
        let log = std::fs::read_to_string(root.join("calls")).unwrap();
        let events: Vec<_> = log.lines().map(|l| l.split_once(' ').unwrap()).collect();
        assert_eq!(events.len(), if stop { 2 } else { 4 });
        assert_eq!(codex.lock().unwrap().len(), usize::from(!stop));
        for pair in events.chunks_exact(2) {
            assert_eq!(pair[0], ("reserve", pair[1].1));
            assert_eq!(pair[1].0, "report");
        }
        if !stop {
            assert_ne!(events[0].1, events[2].1);
        }
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(ws.parent().unwrap());
    }
}
