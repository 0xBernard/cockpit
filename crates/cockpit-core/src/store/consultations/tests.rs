use super::*;
use crate::Mode;

fn seed() -> (CockpitDb, Thread, String) {
    let db = CockpitDb::open_in_memory().unwrap();
    let thread = Thread {
        key: "thread".into(),
        profile: "model".into(),
        driver_id: None,
        transport: "openai_compat".into(),
        model: "m".into(),
        provider: "p".into(),
    };
    let s = db
        .create_session(None, Mode::Chat, "test", Some("p"), Some("m"))
        .unwrap();
    db.append_message(&s.id, "user", None, None, "Original aim", "[]")
        .unwrap();
    (db, thread, s.id)
}

fn observe(
    db: &CockpitDb,
    thread: &Thread,
    session: &str,
    idle: u64,
    size: u64,
    cached: Option<u64>,
) {
    let mut msg = db
        .append_message(session, "assistant", Some("p"), Some("m"), "answer", "[]")
        .unwrap();
    msg.usage = Some(
        db.record_usage_event(
            session,
            Some(&msg.id),
            None,
            "p",
            "m",
            "subagent",
            Mode::Chat,
            Some(size),
            Some(0),
            cached,
            None,
            None,
            Some(10),
            "exact",
            None,
        )
        .unwrap(),
    );
    let decision = Decision {
        policy: Policy::Continue,
        action: "resume",
        reason: "test",
        previous_session_id: Some(session.to_owned()),
        idle_secs: Some(idle),
        context_tokens: size,
        forecast: Forecast::default(),
        resume_equivalent_tokens: None,
        compact_tokens: None,
    };
    db.save_consult(thread, &decision, &msg, Some(7), true)
        .unwrap();
}

#[test]
fn learns_partial_hits_without_treating_unknowns_as_misses() {
    let (db, t, s) = seed();
    observe(&db, &t, &s, 50, 10000, None);
    observe(&db, &t, &s, 50, 10000, Some(8000));
    observe(&db, &t, &s, 50, 10000, Some(0));
    observe(&db, &t, &s, 9999, 10000, Some(10000));
    observe(&db, &t, &s, 50, 300, Some(200));
    let sparse = db.forecast("model", 5, 10000).unwrap();
    assert_eq!(sparse.samples, 2);
    assert_eq!(sparse.hit_percent, None);
    assert_eq!(db.forecast("other", 5, 10000).unwrap().samples, 0);
    observe(&db, &t, &s, 50, 10000, Some(7000));
    let f = db.forecast("model", 5, 10000).unwrap();
    assert_eq!(f.hit_percent, Some(66));
    assert_eq!(f.expected_cached_tokens, Some(5000));
    let tuning = Tuning {
        cached_input_ratio: Some(0.1),
        max_context_tokens: None,
    };
    let plan = db
        .plan_consult(&t, Policy::Continue, "next", &tuning)
        .unwrap();
    assert_eq!(plan.decision.resume_equivalent_tokens, Some(5501));
    assert_eq!(plan.decision.action, "resume");
    assert!(plan.decision.reason.contains("Compact"));
    assert_eq!(
        db.plan_consult(&t, Policy::Continue, "next", &tuning)
            .unwrap()
            .decision
            .action,
        "resume"
    );
    assert_eq!(
        db.plan_consult(&t, Policy::Fresh, "next", &tuning)
            .unwrap()
            .prompt,
        "next"
    );
}

#[test]
fn compaction_is_bounded_and_never_includes_hidden_reasoning() {
    let (db, mut t, s) = seed();
    let msg = db
        .append_message(&s, "assistant", None, None, "", "[]")
        .unwrap();
    db.update_assistant_message(&msg.id, &"🌌".repeat(12000), Some("private"), Some("done"))
        .unwrap();
    observe(&db, &t, &s, 1, 30000, None);
    let plan = db
        .plan_consult(&t, Policy::Compact, "continue", &Tuning::default())
        .unwrap();
    assert_eq!(plan.decision.action, "compact");
    assert!(plan.prompt.contains("Original aim") && plan.prompt.ends_with("continue"));
    assert!(!plan.prompt.contains("private"));
    assert!(plan.prompt.chars().count() < 1000);
    assert_eq!(
        db.plan_consult(&t, Policy::Resume, "next", &Tuning::default())
            .unwrap()
            .decision
            .action,
        "resume"
    );
    t.transport = "codex_cli".into();
    assert!(db
        .plan_consult(&t, Policy::Resume, "next", &Tuning::default())
        .is_err());
    db.append_message(&s, "user", None, None, "unrelated", "[]")
        .unwrap();
    let plan = db
        .plan_consult(&t, Policy::Fresh, "new", &Tuning::default())
        .unwrap();
    assert_eq!(plan.decision.action, "fresh");
    assert_eq!(plan.prompt, "new");
}

#[test]
fn cache_misses_never_switch_sessions() {
    let (db, t, s) = seed();
    for _ in 0..3 {
        observe(&db, &t, &s, 1, 1000, Some(0));
    }
    assert_eq!(
        db.plan_consult(&t, Policy::Continue, "next", &Tuning::default())
            .unwrap()
            .decision
            .action,
        "resume"
    );
    for _ in 0..3 {
        observe(&db, &t, &s, 1, 7000, Some(0));
    }
    assert_eq!(
        db.plan_consult(&t, Policy::Continue, "next", &Tuning::default())
            .unwrap()
            .decision
            .action,
        "resume"
    );
}
