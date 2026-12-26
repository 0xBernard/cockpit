use super::*;

pub(super) fn recording_backend(
    replies: &'static [&'static str],
) -> (Arc<ScriptedBackend>, Arc<Mutex<Vec<TurnRequest>>>) {
    ScriptedBackend::new("codex", move |idx, _| {
        let text = replies.get(idx).copied().unwrap_or("Done");
        Box::pin(async move {
            let (handle, tx, _cancel) = TurnHandle::channel(4);
            tokio::spawn(async move {
                let _ = tx
                    .send(TurnEvent::SessionBound {
                        provider_session_id: format!("thread-{idx}"),
                    })
                    .await;
                let _ = tx.send(TurnEvent::TextDelta { text: text.into() }).await;
                let _ = tx
                    .send(TurnEvent::TurnComplete {
                        stop_reason: Some("end_turn".into()),
                    })
                    .await;
            });
            Ok(handle)
        })
    })
}

pub(super) fn request(session_id: &str, workflow_id: &str) -> StartWorkflowRequest {
    StartWorkflowRequest {
        session_id: session_id.into(),
        workflow_id: workflow_id.into(),
        provider_id: "codex".into(),
        model_id: "run-model".into(),
        user_goal: "Prepare an update".into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn shared_write_session_delivers_each_steps_instructions_and_current_plan() {
    let (backend, seen) = recording_backend(&[]);
    let (db, _turns, runner, sink, ws, sid) = setup_harness(backend);
    let raw = r#"
id = "digest"
title = "Digest"
[[steps]]
kind = "skill"
id = "sort"
title = "Sort"
sandbox = "workspace_write"
prompt = "Sort records by date."
[[steps]]
kind = "skill"
id = "summarize"
title = "Summarize"
sandbox = "workspace_write"
prompt = "Include only the last seven days."
[[steps]]
kind = "skill"
id = "attach"
title = "Use skill"
sandbox = "workspace_write"
skill = "implement"
instructions = "Keep all dates in UTC."
prompt = "Fallback only."
"#;
    let def = WorkflowDefinition::parse_toml(raw).unwrap();
    assert_eq!(
        WorkflowDefinition::parse_toml(&def.to_pretty_toml().unwrap()).unwrap(),
        def
    );
    let first = runner
        .start_custom_definition(def, request(&sid, "digest"))
        .unwrap();
    wait_for_run_status(&db, &sink, &first.id, "completed").await;

    let mut req = request(&sid, "monthly");
    req.approved_plan_md = Some("Approved monthly plan".into());
    let next = WorkflowDefinition::parse_toml(
        &raw.replace("digest", "monthly")
            .replace("Sort records by date.", "Select the current month.")
            .replace("\"implement\"", "\"absent\""),
    )
    .unwrap();
    let second = runner.start_custom_definition(next, req).unwrap();
    wait_for_run_status(&db, &sink, &second.id, "completed").await;

    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 6);
    assert_eq!(calls[1].provider_session_id.as_deref(), Some("thread-0"));
    let delta = |i: usize| calls[i].context_delta.as_deref().unwrap();
    assert!(delta(1).contains("Include only the last seven days."));
    assert!(delta(2).contains("Implement the approved plan."));
    assert!(delta(2).contains("Keep all dates in UTC."));
    assert!(!delta(2).contains("Fallback only."));
    assert_eq!(calls[3].provider_session_id.as_deref(), Some("thread-2"));
    assert!(delta(3).contains("Select the current month."));
    assert!(delta(3).contains("Approved monthly plan"));
    assert!(delta(5).contains("Fallback only.") && delta(5).contains("Keep all dates in UTC."));
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn tier_uses_effective_provider_and_respects_explicit_model() {
    let (backend, seen) = recording_backend(&[]);
    let (db, _turns, runner, sink, ws, sid) = setup_harness(backend);
    let def = WorkflowDefinition::parse_toml(
        r#"
id="choices"
title="Model choices"
[[steps]]
kind="skill"
id="a"
title="Inherited"
sandbox="read_only"
tier="light"
prompt="Sort"
[[steps]]
kind="skill"
id="b"
title="Explicit"
provider="codex"
tier="light"
sandbox="read_only"
prompt="Summarize"
[[steps]]
kind="skill"
id="c"
title="Pinned"
provider="codex"
model="pinned"
tier="light"
sandbox="read_only"
prompt="Review"
[[steps]]
kind="gate"
id="pause"
title="Pause"
[[steps]]
kind="skill"
id="d"
title="Another provider"
provider="gemini"
tier="light"
fresh_context=true
sandbox="read_only"
prompt="Rewrite"
"#,
    )
    .unwrap();
    let run = runner
        .start_custom_definition(def, request(&sid, "choices"))
        .unwrap();
    let gated = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    let cfg = Config::default_providers();
    let light = cfg.providers["codex"].tiers.resolve("light").unwrap();
    let snapshot: serde_json::Value = serde_json::from_str(&gated.definition_json).unwrap();
    assert_eq!(
        snapshot["steps"][4]["model"],
        cfg.providers["gemini"].tiers.resolve("light").unwrap()
    );
    let calls = seen.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .map(|r| r.model_id.as_str())
            .collect::<Vec<_>>(),
        vec![light, light, "pinned"]
    );
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn findings_accept_only_severities_that_count_filters_can_match_exactly() {
    use serde_json::json;
    let finding =
        |severity: &str| json!({"items":[{"id":"1","title":"Review","severity":severity}]});
    assert!(validate_json_schema(&json!({"items":[]}), OutputSchema::Findings).is_ok());
    for severity in ["CRITICAL", "MAJOR", "MINOR", "NIT"] {
        validate_json_schema(&finding(severity), OutputSchema::Findings).unwrap();
    }
    for severity in ["critical", "HIGH", " CRITICAL ", "MAJOR\n"] {
        assert!(validate_json_schema(&finding(severity), OutputSchema::Findings).is_err());
        assert!(validate_json_schema(&finding(severity), OutputSchema::JsonObject).is_ok());
    }
}

#[tokio::test]
async fn count_review_retries_selected_findings_and_rechecks_the_result() {
    let (backend, seen) = recording_backend(&[
        "Initial",
        r#"{"items":[{"id":"initial","title":"Try first","severity":"CRITICAL"}]}"#,
        "Drafted",
        r#"{"items":[{"id":"a","title":"Critical typo","severity":"CRITICAL"},{"id":"b","title":"Major typo","severity":"MAJOR"},{"id":"c","title":"Minor typo","severity":"MINOR"}]}"#,
        "Corrected",
        r#"{"items":[{"id":"b","title":"Major typo","severity":"MAJOR"}]}"#,
    ]);
    let (db, _turns, runner, sink, ws, sid) = setup_harness(backend);
    let def = WorkflowDefinition::parse_toml(
        r#"
id="review"
title="Review"
[[steps]]
kind="skill"
id="draft"
title="Draft"
sandbox="workspace_write"
fresh_context=true
prompt="Write a draft"
[[steps]]
kind="skill"
id="inspect"
title="Inspect"
sandbox="read_only"
prompt="Inspect"
output={file="review.json",schema="findings"}
[[steps]]
kind="count"
id="quality"
title="Quality"
source_step="inspect"
file="review.json"
filter={field="severity",in=["critical","high"]}
max_auto_fix_attempts=1
fix_step="draft"
"#,
    )
    .unwrap();
    // Only the findings contract has severity aliases. A custom JSON field
    // with the same name must retain the exact filter the author supplied.
    let mut custom = def.clone();
    let WorkflowStepDef::Skill {
        output: Some(output),
        ..
    } = &mut custom.steps[1]
    else {
        unreachable!()
    };
    output.schema = OutputSchema::JsonObject;
    let saved = custom.clone();
    custom.normalize_finding_filters();
    assert_eq!(custom, saved);
    let run = runner
        .start_custom_definition(def, request(&sid, "review"))
        .unwrap();
    let gated = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    let gate = gated.steps.last().unwrap();
    let payload: GatePayload =
        serde_json::from_str(gate.gate_payload_json.as_ref().unwrap()).unwrap();
    assert_eq!(payload.items.len(), 2);
    let revised = runner
        .decide_gate_with_answer(
            &run.id,
            &gate.id,
            gate.gate_revision,
            GateAnswer {
                action: "approve".into(),
                note: None,
                choice: None,
                drafts: None,
                items: Some(vec![
                    GateTriageAnswer {
                        id: "a".into(),
                        choice: "fix".into(),
                        note: Some("Use UK spelling.".into()),
                    },
                    GateTriageAnswer {
                        id: "b".into(),
                        choice: "ignore".into(),
                        note: None,
                    },
                ]),
            },
        )
        .unwrap();
    assert_eq!(revised.current_step_idx, 0);
    assert_eq!(
        revised.steps.last().unwrap().decision.as_deref(),
        Some("revise")
    );
    // Rechecking must not give the automatic fixer a new budget for ignored items.
    let rechecked = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    let again = rechecked.steps.last().unwrap();
    assert_ne!(gate.id, again.id);
    assert_eq!(again.gate_form.as_deref(), Some("triage_list"));
    let record = std::fs::read_to_string(
        PathBuf::from(rechecked.run_dir.unwrap())
            .join("steps/quality_escalation/latest/decision.json"),
    )
    .unwrap();
    assert!(record.contains("ignore") && record.contains("Use UK spelling."));
    let done = runner
        .decide_gate_with_answer(
            &run.id,
            &again.id,
            again.gate_revision,
            GateAnswer {
                action: "approve".into(),
                choice: None,
                note: None,
                drafts: None,
                items: Some(vec![GateTriageAnswer {
                    id: "b".into(),
                    choice: "ignore".into(),
                    note: None,
                }]),
            },
        )
        .unwrap();
    assert_eq!(done.status, "completed");
    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 6);
    // Both the automatic repair and the later human revision start fresh.
    for call in [&calls[2], &calls[4]] {
        assert!(call.provider_session_id.is_none());
        assert_eq!(call.cli_prompt().matches("Prepare an update").count(), 1);
    }
    assert!(calls[2].cli_prompt().contains("Try first"));
    let feedback = calls[4].context_delta.as_ref().unwrap();
    assert!(feedback.contains("Critical typo") && feedback.contains("Use UK spelling."));
    assert!(!feedback.contains("Major typo"));
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn unknown_fields_fail_before_a_local_override_can_run_or_fall_back_to_global() {
    let (backend, seen) = recording_backend(&[]);
    let (db, _turns, runner, _sink, ws, sid) = setup_harness(backend);
    let script = r#"
id = "test"
title = "Report"
[[steps]]
id = "collect"
kind = "script"
title = "Collect"
command = "echo data"
"#;
    for setting in [
        "when = false",
        "timeout_sec = 15",
        "output = { file = 'report', schema = 'markdown', unexpected = true }",
    ] {
        let invalid = format!("{script}\n{setting}");
        assert!(WorkflowDefinition::parse_toml_unexpanded(&invalid)
            .unwrap_err()
            .contains("unknown field"));
    }
    assert!(WorkflowDefinition::parse_toml(&format!(
        "parameters = ['name']\n{TEST_QUICK_CHANGE_TOML}"
    ))
    .is_err());
    let dir = workspace_workflows_dir(&ws);
    std::fs::create_dir_all(&dir).unwrap();
    let raw = TEST_QUICK_CHANGE_TOML.replace("skill = \"plan\"", "skill = \"plan\"\nwhen = false");
    std::fs::write(dir.join("override.toml"), raw).unwrap();
    let err = runner.start_run(request(&sid, "quick-change")).unwrap_err();
    assert!(
        matches!(err, WorkflowError::InvalidDefinition(ref message) if message.contains("when"))
    );
    assert!(db.list_workflow_runs().unwrap().is_empty());
    assert!(seen.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn launcher_lists_expanded_steps_and_requested_access_without_prompt_text() {
    let def = WorkflowDefinition::parse_toml(
        r#"
id = "demo"
title = "Demo"
[[steps]]
kind = "skill"
id = "plan"
title = "Plan"
prompt = "Private prompt"
sandbox = "read_only"
network = true
[[steps]]
kind = "skill"
id = "edit"
title = "Edit"
skill = "implement"
instructions = "Private instructions"
sandbox = "workspace_write"
network = true
verify = "auto"
[[steps]]
kind = "check"
id = "lint"
title = "Lint"
command = "npm run lint"
skipped = true
fix_step = "edit"
"#,
    )
    .unwrap();
    let summary = serde_json::to_value(def.to_workspace_summary("demo.toml", "project")).unwrap();
    let steps = &summary["steps"];
    assert_eq!(steps[0]["sandbox"], "read_only");
    assert!(steps[0].get("network").is_none());
    assert_eq!(steps[1]["skill"], "implement");
    assert_eq!(steps[1]["sandbox"], "workspace_write");
    assert_eq!(steps[1]["network"], true);
    assert_eq!(steps[2]["id"], "edit_verify");
    assert_eq!(steps[2]["default_command"], "auto");
    assert_eq!(steps[3]["skipped"], true);
    assert!(!summary.to_string().contains("Private"));
}

#[tokio::test]
async fn missing_trigger_input_blocks_launch_before_any_step_executes() {
    let (backend, seen) = recording_backend(&[]);
    let (db, _turns, runner, sink, ws, sid) = setup_harness(backend);
    let def = WorkflowDefinition::parse_toml(
        r#"
id="report"
title="Report"
[[steps]]
kind="skill"
id="draft"
title="Draft"
sandbox="read_only"
prompt="Write"
[[steps]]
kind="skill"
id="format"
title="Format"
sandbox="read_only"
prompt="Format"
inputs=["trigger.json"]
"#,
    )
    .unwrap();
    assert_eq!(
        def.to_summary("test").trigger_input_step.as_deref(),
        Some("format")
    );
    let mut req = request(&sid, "report");
    let err = runner
        .start_custom_definition(def.clone(), req.clone())
        .unwrap_err();
    assert!(err.to_string().contains("trigger.json"));
    assert!(db.list_workflow_runs().unwrap().is_empty());
    req.trigger_payload_json = Some(r#"{"audience":"volunteers"}"#.into());
    let run = runner.start_custom_definition(def, req).unwrap();
    wait_for_run_status(&db, &sink, &run.id, "completed").await;
    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls[1]
        .context_delta
        .as_ref()
        .unwrap()
        .contains("volunteers"));
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn script_only_checks_need_neither_a_provider_nor_a_writer_when_auto_fix_is_off() {
    let (backend, seen) = recording_backend(&[]);
    let (db, _turns, runner, sink, ws, sid) = setup_harness(backend);
    let command = write_test_script(
        &ws,
        "list",
        r#"echo {"items":[1]}"#,
        r#"echo '{"items":[1]}'"#,
    );
    let raw = format!(
        r#"
id="report"
title="Report"
[[steps]]
kind="script"
id="fetch"
title="Get data"
command={command}
capture_stdout_as="items.json"
output={{file="items.json",schema="json_object"}}
[[steps]]
kind="check"
id="verify"
title="Verify"
command="echo OK"
max_auto_fix_attempts=0
[[steps]]
kind="count"
id="count"
title="Review remaining items"
source_step="fetch"
file="items.json"
max_auto_fix_attempts=0
"#,
        command = serde_json::to_string(&command).unwrap()
    );
    let def = WorkflowDefinition::parse_toml(&raw).unwrap();
    assert!(def.validate_all(None).is_empty());
    let bad = WorkflowDefinition::parse_toml(&raw.replace("attempts=0", "attempts=1")).unwrap();
    assert!(bad.validate(None).is_err());
    let req = StartWorkflowRequest {
        session_id: sid.clone(),
        workflow_id: def.id.clone(),
        user_goal: "Report".into(),
        ..Default::default()
    };
    let run = runner.start_custom_definition(def, req).unwrap();
    let pending = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    let gate = pending.steps.last().unwrap();
    assert_eq!(gate.gate_form.as_deref(), Some("approve"));
    assert_eq!(gate.revise_to_step_id, None);
    assert_eq!(
        db.get_session_meta(&sid)
            .unwrap()
            .unwrap()
            .active_provider
            .as_deref(),
        Some("codex")
    );
    assert!(seen.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn post_poll_caps_return_only_new_claims_and_surface_callback_failures() {
    for (capacity, cap, fail) in [(1, "cap_concurrent", false), (2, "cap_window", true)] {
        let (backend, calls) = recording_backend(&[]);
        let (db, _, runner, _, ws, sid) = setup_harness(backend);
        let root = ws.parent().unwrap();
        let definitions = root.join("workflows");
        let triggers = definitions.join("triggers");
        std::fs::create_dir_all(&triggers).unwrap();
        let workspace = db.list_workspaces().unwrap().pop().unwrap();
        let claimed = |key: &str| {
            serde_json::json!({
                "workflow_id": "quick-change", "dedupe_key": key,
                "user_goal": "synthetic", "payload": {"claim": key}
            })
        };
        let mut events = serde_json::json!({"events": [
            claimed("existing"), claimed(" existing "), claimed("new"), claimed(" new "),
            {"workflow_id":"quick-change", "dedupe_key":"notification", "user_goal":"notify"}
        ]});
        if capacity == 1 {
            let mut active = claimed(" existing ");
            active["watermark"] = serde_json::json!("later");
            events["events"].as_array_mut().unwrap().push(active);
        }
        std::fs::write(ws.join("events"), events.to_string()).unwrap();
        #[cfg(unix)]
        let callback = if fail {
            "echo private-output; exit 9"
        } else {
            "exit 0"
        };
        #[cfg(unix)]
        let poll = "echo tick >> polled; until test -f release; do sleep 0.02; done; cat events";
        #[cfg(unix)]
        let handback = format!(r#"cat "$COCKPIT_TRIGGER_JSON" >> receipts; {callback}"#);
        #[cfg(windows)]
        let poll = write_test_script(
            &ws,
            "poll",
            "echo tick>>polled\r\n:wait\r\nif not exist release goto wait\r\ntype events",
            "",
        );
        #[cfg(windows)]
        let handback = write_test_script(
            &ws,
            "handback",
            &format!(
                "type \"%COCKPIT_TRIGGER_JSON%\" >> receipts\r\necho private-output\r\nexit /b {}",
                if fail { 9 } else { 0 }
            ),
            "",
        );
        std::fs::write(
            triggers.join("pull.toml"),
            format!(
                r#"
id = "pull"
title = "Test pull"
[trigger]
kind = "script"
command = '{poll}'
timeout_secs = 8
every_minutes = 30
workspace_id = "{}"
provider = "codex"
model = "unused"
allowed_workflows = ["quick-change"]
max_concurrent_runs = {capacity}
max_runs_per_window = 1
window_hours = 4
[trigger.on_start_failure]
command = '{handback}'
timeout_secs = 5
"#,
                workspace.id
            ),
        )
        .unwrap();
        // Deterministically occupy the last slot after preflight but before
        // the trigger returns its payload. A previously admitted key is replayed.
        let occupy = async {
            while !ws.join("polled").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let old_key = format!(
                "trigger:pull:quick-change:existing:{}",
                crate::store::sha256_hex(b"")
            );
            let overlap = runner.tick_trigger("pull").await.unwrap();
            assert_eq!(overlap.skipped_reasons, ["poll_in_progress"]);
            let existing = db
                .create_workflow_run_with_meta(
                    None,
                    &sid,
                    &workspace.id,
                    "quick-change",
                    "Test",
                    "{}",
                    "sha",
                    "Existing",
                    None,
                    Some(&old_key),
                    None,
                    None,
                    Some("existing"),
                    None,
                )
                .unwrap();
            if capacity == 2 {
                // A completed replay still counts in the window, but is no
                // longer protected by active-run deduplication.
                db.set_workflow_run_state(&existing.id, "completed", 1, None, None)
                    .unwrap();
            }
            std::fs::write(ws.join("release"), "go").unwrap();
        };
        let (tick, occupied) = tokio::join!(
            runner.tick_trigger("pull"),
            tokio::time::timeout(Duration::from_secs(5), occupy)
        );
        occupied.unwrap();
        let tick = tick.unwrap();
        assert!(tick.fired_run_ids.is_empty());
        assert!(
            tick.skipped_reasons.iter().any(|s| s.starts_with(cap)),
            "{tick:?}"
        );
        assert_eq!(tick.error.is_some(), fail);
        assert!(!format!("{tick:?}").contains("private-output"));
        let receipt = std::fs::read_to_string(ws.join("receipts")).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&receipt).unwrap(),
            serde_json::json!({"claim":"new"})
        );
        assert!(db
            .list_trigger_states(Some("pull"))
            .unwrap()
            .iter()
            .all(|row| row.watermark_json.is_none() && row.dedupe_key != "new"));
        assert_eq!(
            runner
                .list_trigger_summaries()
                .into_iter()
                .find(|t| t.trigger_id == "pull")
                .unwrap()
                .last_error,
            tick.error
        );
        // Already full at preflight: no new poll, failure notification or turn.
        let next = runner.tick_trigger("pull").await.unwrap();
        assert!(next.fired_run_ids.is_empty());
        assert_eq!(
            std::fs::read_to_string(ws.join("polled"))
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["tick"]
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("receipts")).unwrap(),
            receipt
        );
        assert!(calls.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}

#[tokio::test]
async fn fresh_output_retry_still_reviews_the_original_goal() {
    let (backend, seen) = recording_backend(&[
        "I'll read both files.",
        "```json\n{\"items\":[{\"id\":\"a\",\"severity\":\"MAJOR\",\"title\":\"Missing test\"}]}\n```",
    ]);
    let (db, _, runner, sink, ws, sid) = setup_harness(backend);
    let def = WorkflowDefinition::parse_toml(
        r#"
id="independent"
title="Independent review"
[[steps]]
kind="skill"
id="review"
title="Review"
sandbox="read_only"
fresh_context=true
prompt="Review the code and tests against the goal."
output={file="findings.json",schema="findings"}
[[steps]]
kind="count"
id="clean"
title="No remaining issues"
source_step="review"
file="findings.json"
max_count=0
max_auto_fix_attempts=0
"#,
    )
    .unwrap();
    let mut req = request(&sid, "independent");
    req.user_goal = "Handle multi-digit checked items".into();
    let run = runner.start_custom_definition(def, req).unwrap();
    let held = wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;
    assert_eq!(held.steps[0].status, "failed");
    assert_eq!(held.steps[1].status, "completed");
    assert_eq!(held.steps[2].step_id, "clean");
    assert_eq!(held.steps[2].check_exit_code, Some(1));
    assert_eq!(held.steps[3].step_id, "clean_escalation");
    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls[1]
        .cli_prompt()
        .contains("output_schema_validation_failed"));
    for call in calls.iter() {
        assert!(call.provider_session_id.is_none());
        assert_eq!(call.sandbox_policy, Some(SandboxPolicy::ReadOnly));
        let prompt = call.cli_prompt();
        assert!(call.structured_output);
        assert_eq!(
            prompt.matches("Handle multi-digit checked items").count(),
            1
        );
        assert!(prompt.contains("Do not send progress messages"));
    }
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn check_and_artifact_retries_restore_the_goal_only_for_a_new_thread() {
    let check = r#"
[[steps]]
kind="check"
id="verify"
title="Verify"
command="echo missing-section && exit 1"
fix_step="write"
max_auto_fix_attempts=1
"#;
    for (requirement, marker) in [
        (check, "verification_check_failed"),
        (
            r#"required_artifacts=["report.md"]"#,
            "required_artifacts_missing",
        ),
    ] {
        for fresh in [true, false] {
            let (backend, seen) = recording_backend(&[]);
            let (db, _turns, runner, sink, ws, sid) = setup_harness(backend);
            let def = WorkflowDefinition::parse_toml(&format!(
                r#"
id="report"
title="Report"
[[steps]]
kind="skill"
id="write"
title="Write"
sandbox="workspace_write"
prompt="Follow the approved plan."
fresh_context={fresh}
{requirement}
"#
            ))
            .unwrap();
            let mut req = request(&sid, "report");
            req.approved_plan_md = Some("Include a change log".into());
            let run = runner.start_custom_definition(def, req).unwrap();
            wait_for_run_status(&db, &sink, &run.id, "awaiting_decision").await;

            let calls = seen.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(
                calls[1].provider_session_id.as_deref(),
                (!fresh).then_some("thread-0")
            );
            let retry = calls[1].cli_prompt();
            assert!(retry.contains(marker));
            assert!(retry.contains("Include a change log"));
            assert_eq!(
                retry.matches("Prepare an update").count(),
                usize::from(fresh)
            );
            let _ = std::fs::remove_dir_all(ws.parent().unwrap());
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn fresh_claim_behind_gate_is_returned_once_across_polls_and_restart() {
    for success in [true, false] {
        let (backend, calls) = recording_backend(&[]);
        let (_, _, _, _, ws, _) = setup_harness(backend.clone());
        let root = ws.parent().unwrap();
        let definitions = root.join("workflows");
        let triggers = definitions.join("triggers");
        std::fs::create_dir_all(&triggers).unwrap();
        let open = || {
            let db = Arc::new(CockpitDb::open(&root.join("db.sqlite")).unwrap());
            let mut reg = BackendRegistry::new();
            reg.register(backend.clone());
            let runner = PipelineRunner::new(
                db.clone(),
                Arc::new(TurnExecutor::new(db.clone())),
                Arc::new(RwLock::new(Config::default_providers())),
                Arc::new(RwLock::new(reg)),
                root.to_owned(),
                Some(definitions.clone()),
            );
            (db, runner)
        };
        let (db, runner) = open();
        let workspace = db
            .upsert_workspace("demo", ws.to_str().unwrap(), None, None)
            .unwrap();
        let session = db
            .create_session(Some(&workspace.id), Mode::Work, "fixture", None, None)
            .unwrap();
        std::fs::write(triggers.join("lease.toml"),format!(r#"
id="lease"
title="Lease test"
[trigger]
kind="script"
command='cp "$COCKPIT_TRIGGER_ACK_FILE" ack; cat events'
every_minutes=1
workspace_id="{}"
provider="codex"
model="fake"
allowed_workflows=["quick-change"]
[trigger.on_start_failure]
command='test -f "$COCKPIT_TRIGGER_ACK_FILE" && cat "$COCKPIT_TRIGGER_JSON" >> receipts; echo secret >&2; exit {}'
"#,workspace.id,if success{0}else{9})).unwrap();
        let key = format!(
            "trigger:lease:quick-change:logical:{}",
            crate::store::sha256_hex(br#""A""#)
        );
        db.stage_trigger_launch(&key, "lease", "quick-change", "logical", r#""A""#)
            .unwrap();
        assert!(db.trigger_acks("lease").unwrap().is_empty());
        let a = db
            .create_workflow_run_with_meta(
                None,
                &session.id,
                &workspace.id,
                "quick-change",
                "Test",
                "{}",
                "sha",
                "A",
                None,
                Some(&key),
                None,
                None,
                Some("logical"),
                Some(r#"{"run_id":"A"}"#),
            )
            .unwrap();
        assert_eq!(db.trigger_acks("lease").unwrap()["logical"], "A");
        db.set_workflow_run_state(&a.id, "awaiting_decision", 0, None, None)
            .unwrap();
        let event = |id: &str| serde_json::json!({"claim_v1":true,"dedupe_key":"logical","workflow_id":"quick-change","watermark":id,"payload":{"run_id":id},"user_goal":id});
        std::fs::write(ws.join("events"),serde_json::json!({"events":[event("A"),event("B"),event("B")],"poll_v1":{"reason":"claimed","contacted_upstream":true}}).to_string()).unwrap();
        let tick = runner.tick_trigger("lease").await.unwrap();
        assert!(tick.fired_run_ids.is_empty());
        assert_eq!(tick.error.is_none(), success, "{tick:?}");
        assert!(!format!("{tick:?}").contains("secret"));
        let first = runner
            .list_trigger_summaries()
            .into_iter()
            .find(|s| s.trigger_id == "lease")
            .unwrap();
        assert!(first.last_upstream_at.is_some());
        assert_eq!(first.pending_handbacks, Some(usize::from(!success)));
        drop(runner);
        drop(db);
        let (db, runner) = open();
        db.recover_interrupted_workflow_runs().unwrap();
        let tick = runner.tick_trigger("lease").await.unwrap();
        assert!(tick.fired_run_ids.is_empty());
        assert_eq!(tick.error.is_none(), success);
        assert!(db
            .list_trigger_states(Some("lease"))
            .unwrap()
            .iter()
            .all(|s| s.watermark_json.is_none()));
        assert_eq!(
            db.get_workflow_run(&a.id).unwrap().unwrap().status,
            "awaiting_decision"
        );
        db.set_workflow_run_state(&a.id, "completed", 1, None, None)
            .unwrap();
        assert!(runner
            .tick_trigger("lease")
            .await
            .unwrap()
            .fired_run_ids
            .is_empty());
        let read_json = |file: &str| {
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(ws.join(file)).unwrap())
                .unwrap()
        };
        assert_eq!(read_json("receipts"), serde_json::json!({"run_id":"B"}));
        assert_eq!(read_json("ack"), serde_json::json!({"logical":"A"}));
        // The two intervening polls both contacted upstream. Compare the
        // offline tick with its immediate predecessor, even across seconds.
        let before_cutoff = runner
            .list_trigger_summaries()
            .into_iter()
            .find(|s| s.trigger_id == "lease")
            .unwrap()
            .last_upstream_at;
        assert!(before_cutoff.is_some());
        std::fs::write(
            ws.join("events"),
            r#"{"fire":false,"poll_v1":{"reason":"window_ended","contacted_upstream":false}}"#,
        )
        .unwrap();
        assert_eq!(
            runner.tick_trigger("lease").await.unwrap().poll_v1.reason,
            "window_ended"
        );
        let last = runner
            .list_trigger_summaries()
            .into_iter()
            .find(|s| s.trigger_id == "lease")
            .unwrap();
        assert_eq!(last.last_upstream_at, before_cutoff);
        assert_eq!(last.poll_v1.reason, "window_ended");
        assert!(calls.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn revoked_trigger_rejects_stale_output_and_blocks_next_turn() {
    let (backend, calls) = recording_backend(&[]);
    let (db, turns, _, sink, ws, sid) = setup_harness(backend.clone());
    let root = ws.parent().unwrap();
    let mut reg = BackendRegistry::new();
    reg.register(backend);
    let mut cfg = Config::default_providers();
    cfg.trigger_resume_checks.insert(
        "owned".into(),
        r#"test ! -f "$COCKPIT_RUN_DIR/revoked""#.into(),
    );
    let runner = PipelineRunner::new(
        db.clone(),
        turns,
        Arc::new(RwLock::new(cfg)),
        Arc::new(RwLock::new(reg)),
        root.to_owned(),
        None,
    )
    .with_event_sink(sink.clone());
    let def = WorkflowDefinition::parse_toml(
        r#"
id="owned"
title="Test ownership"
[[steps]]
kind="script"
id="first"
title="Revoke"
command='touch "$COCKPIT_RUN_DIR/revoked"'
[[steps]]
kind="skill"
id="next"
title="Charge"
sandbox="workspace_write"
prompt="Never launch"
"#,
    )
    .unwrap();
    let run = runner
        .start_custom_definition(
            def,
            StartWorkflowRequest {
                trigger_dedupe_key: Some("lease".into()),
                trigger_payload_json: Some("{}".into()),
                ..request(&sid, "owned")
            },
        )
        .unwrap();
    let unknown = wait_for_run_status(&db, &sink, &run.id, "unknown").await;
    assert_eq!(unknown.steps.len(), 1);
    assert_eq!(unknown.steps[0].status, "unknown");
    assert!(runner.resume_run(&run.id, true).is_err());
    assert!(calls.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn independent_read_only_reviews_can_share_a_checkout() {
    let (backend, calls) = recording_backend(&[]);
    let (db, _, runner, sink, ws, sid) = setup_harness(backend);
    init_temp_git_repo(&ws);
    let project = db.list_workspaces().unwrap().pop().unwrap();
    let other = db
        .create_session(Some(&project.id), Mode::Work, "Second", Some("codex"), None)
        .unwrap();
    let review = WorkflowDefinition::parse_toml(
        r#"
id="inspect"
title="Inspect"
[[steps]]
kind="skill"
id="review"
title="Read changes"
sandbox="read_only"
prompt="Review"
[[steps]]
kind="gate"
id="confirm"
title="Confirm"
"#,
    )
    .unwrap();
    let first = runner
        .start_custom_definition(review.clone(), request(&sid, "inspect"))
        .unwrap();
    wait_for_run_status(&db, &sink, &first.id, "awaiting_decision").await;
    let second = runner
        .start_custom_definition(review, request(&other.id, "inspect"))
        .unwrap();
    wait_for_run_status(&db, &sink, &second.id, "awaiting_decision").await;
    assert_eq!(calls.lock().unwrap().len(), 2);
    runner.abort_run(&first.id, None).unwrap();
    runner.abort_run(&second.id, None).unwrap();
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn parked_writer_protects_its_actual_checkout_across_recovery() {
    let (backend, calls) = recording_backend(&[]);
    let (db, _, runner, sink, ws, sid) = setup_harness(backend);
    init_temp_git_repo(&ws);
    let other = ws.parent().unwrap().join("linked");
    assert!(std::process::Command::new("git")
        .current_dir(&ws)
        .args(["worktree", "add", "-b", "other"])
        .arg(&other)
        .status()
        .unwrap()
        .success());
    let project = db.list_workspaces().unwrap().pop().unwrap();
    let linked = db
        .upsert_workspace("linked", other.to_str().unwrap(), None, None)
        .unwrap();
    let linked_session = db
        .create_session(Some(&linked.id), Mode::Work, "Linked", Some("codex"), None)
        .unwrap();
    let candidate = WorkflowDefinition::parse_toml(
        r#"
id="test"
title="Test"
[[steps]]
kind="script"
id="write"
title="Write"
command="echo example"
"#,
    )
    .unwrap();
    // The saved workflow belongs to the original workspace but actually
    // edits the linked checkout. An alias for that checkout must also wait.
    let run = db
        .create_workflow_run(
            &sid,
            &project.id,
            "test",
            "Test",
            &serde_json::to_string(&candidate).unwrap(),
            "sha",
            "go",
        )
        .unwrap();
    db.set_workflow_run_worktree(
        &run.id,
        other.to_str().unwrap(),
        Some("other"),
        "HEAD",
        "keep",
        24,
        "active",
    )
    .unwrap();
    db.set_workflow_run_state(&run.id, "awaiting_decision", 0, None, None)
        .unwrap();
    runner.recover_writer_reservations().unwrap();
    let on_linked =
        || runner.start_custom_definition(candidate.clone(), request(&linked_session.id, "test"));
    assert!(matches!(on_linked(), Err(WorkflowError::SessionBusy(_))));
    // Even a forced second checkout of the same branch cannot bypass the lock.
    let duplicate = ws.parent().unwrap().join("forced");
    assert!(std::process::Command::new("git")
        .current_dir(&ws)
        .args(["worktree", "add", "--force"])
        .arg(&duplicate)
        .arg("other")
        .status()
        .unwrap()
        .success());
    let alias = db
        .upsert_workspace("forced", duplicate.to_str().unwrap(), None, None)
        .unwrap();
    let aliased = db
        .create_session(Some(&alias.id), Mode::Work, "Forced", Some("codex"), None)
        .unwrap();
    assert!(matches!(
        runner.start_custom_definition(candidate.clone(), request(&aliased.id, "test")),
        Err(WorkflowError::SessionBusy(_))
    ));
    let separate = db
        .create_session(
            Some(&project.id),
            Mode::Work,
            "Separate",
            Some("codex"),
            None,
        )
        .unwrap();
    let live = runner
        .start_custom_definition(candidate.clone(), request(&separate.id, "test"))
        .unwrap();
    wait_for_run_status(&db, &sink, &live.id, "completed").await;
    db.set_workflow_run_state(&run.id, "unknown", 0, None, None)
        .unwrap();
    assert!(matches!(on_linked(), Err(WorkflowError::SessionBusy(_))));
    db.set_workflow_run_state(&run.id, "aborted", 0, None, None)
        .unwrap();
    let after = on_linked().unwrap();
    wait_for_run_status(&db, &sink, &after.id, "completed").await;
    assert!(calls.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[tokio::test]
async fn malformed_output_and_findings_share_a_repair_limit_only_when_configured() {
    for (setting, step_limit, calls, status) in [
        ("", 1, 5, "completed"),
        ("", 0, 3, "awaiting_decision"),
        ("max_auto_repairs = 0", 1, 2, "awaiting_decision"),
        ("max_auto_repairs = 1", 1, 3, "awaiting_decision"),
        ("max_auto_repairs = 2", 1, 5, "completed"),
    ] {
        let (backend, seen) = recording_backend(&[
            "implementation",
            "invalid review",
            r#"{"items":[{"id":"a","title":"bug","severity":"MAJOR"}]}"#,
            "fix",
            r#"{"items":[]}"#,
        ]);
        let (db, _turns, runner, sink, ws, sid) = setup_harness(backend);
        let raw = r#"
id = "mixed"
title = "Mixed failures"
SETTING
[[steps]]
kind = "skill"
id = "fix"
title = "Write"
sandbox = "workspace_write"
prompt = "Fix issues."
[[steps]]
kind = "skill"
id = "review"
title = "Review"
sandbox = "read_only"
fresh_context = true
prompt = "Review the changes."
output = { file = "findings.json", schema = "findings" }
[[steps]]
kind = "count"
id = "clean"
title = "No issues"
source_step = "review"
file = "findings.json"
items_field = "items"
max_count = 0
max_auto_fix_attempts = STEP_LIMIT
fix_step = "fix"
"#;
        let source = raw
            .replace("SETTING", setting)
            .replace("STEP_LIMIT", &step_limit.to_string());
        let def = WorkflowDefinition::parse_toml(&source).unwrap();
        assert_eq!(
            WorkflowDefinition::parse_toml(&def.to_pretty_toml().unwrap()).unwrap(),
            def
        );
        let run = runner
            .start_custom_definition(def, request(&sid, "mixed"))
            .unwrap();
        let result = wait_for_run_status(&db, &sink, &run.id, status).await;
        assert_eq!(seen.lock().unwrap().len(), calls, "{source}");
        if calls == 3 {
            assert_eq!(
                result.steps.last().unwrap().gate_form.as_deref(),
                Some("triage_list")
            );
        }
        let _ = std::fs::remove_dir_all(ws);
    }
}

#[test]
fn a_delayed_resume_cannot_replace_a_new_failure_or_gate() {
    let (backend, _) = recording_backend(&[]);
    let (db, _turns, _runner, _sink, ws, sid) = setup_harness(backend);
    let workspace = db.list_workspaces().unwrap().pop().unwrap();
    let run = db
        .create_workflow_run(&sid, &workspace.id, "resume", "Resume", "{}", "sha", "Work")
        .unwrap();
    db.set_workflow_run_state(&run.id, "interrupted", 0, None, None)
        .unwrap();
    let original = db.get_workflow_run(&run.id).unwrap().unwrap();
    assert!(db.claim_workflow_resume(&original).unwrap());
    assert!(!db.claim_workflow_resume(&original).unwrap());
    // Same step and status, different attempt.
    db.set_workflow_run_state(&run.id, "interrupted", 0, None, None)
        .unwrap();
    assert!(!db.claim_workflow_resume(&original).unwrap());
    let second = db.get_workflow_run(&run.id).unwrap().unwrap();
    assert!(second.revision > original.revision);
    assert!(db.claim_workflow_resume(&second).unwrap());
    db.set_workflow_run_state(&run.id, "awaiting_decision", 1, None, None)
        .unwrap();
    assert!(!db.claim_workflow_resume(&second).unwrap());
    let gate = db.get_workflow_run(&run.id).unwrap().unwrap();
    assert_eq!(gate.status, "awaiting_decision");
    assert_eq!(gate.current_step_idx, 1);
    let _ = std::fs::remove_dir_all(ws);
}

#[cfg(unix)]
mod managed;

mod repair_context;
