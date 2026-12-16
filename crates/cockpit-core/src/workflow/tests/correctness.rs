use super::*;

fn recording_backend(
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

fn request(session_id: &str, workflow_id: &str) -> StartWorkflowRequest {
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
