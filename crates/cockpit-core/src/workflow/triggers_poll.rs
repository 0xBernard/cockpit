use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TriggerPoll {
    pub reason: String,
    pub contacted_upstream: bool,
    #[serde(default)]
    pub route: Option<String>,
    #[serde(default)]
    pub schedule_expires_at: Option<String>,
    #[serde(default)]
    pub next_eligible_at: Option<String>,
}

impl Default for TriggerPoll {
    fn default() -> Self {
        Self {
            reason: "unknown".into(),
            contacted_upstream: false,
            route: None,
            schedule_expires_at: None,
            next_eligible_at: None,
        }
    }
}

impl TriggerPoll {
    // Treat script output as untrusted. Only the typed, bounded subset leaves the runner.
    pub(super) fn read(stdout: &str) -> Self {
        #[derive(Deserialize)]
        struct Envelope {
            poll_v1: TriggerPoll,
        }
        let Ok(Envelope { mut poll_v1 }) = serde_json::from_str(stdout) else {
            return Self::default();
        };
        if !matches!(
            poll_v1.reason.as_str(),
            "claimed"
                | "no_compatible_route"
                | "storage_unavailable"
                | "outside_active_hours"
                | "daily_cap_reached"
                | "subscription_headroom_low"
                | "build_slice_provider_unavailable"
                | "build_slots_full"
                | "build_window_full"
                | "expedition_cap_reached"
                | "nothing_due"
                | "unknown"
                | "invalid_claim"
                | "awaiting_ack"
                | "window_ended"
                | "custom_schedule_unverified"
                | "route_unavailable"
                | "plan_exists_use_refresh"
                | "plan_not_approved"
                | "no_plan"
                | "plan_complete"
                | "plan_expired"
                | "schedule_expired"
                | "empty_queue"
        ) {
            poll_v1.reason = "unknown".into();
        }
        poll_v1.route = poll_v1.route.filter(|slug| {
            let parts: Vec<_> = slug.split('/').collect();
            (1..=2).contains(&parts.len())
                && parts.iter().all(|s| {
                    !s.is_empty()
                        && s.len() <= 100
                        && !s.starts_with('.')
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                })
        });
        let valid = |s: &String| {
            s.is_ascii() && s.len() == 20 && crate::store::parse_rfc3339_unix_secs(s).is_some()
        };
        poll_v1.next_eligible_at = poll_v1.next_eligible_at.filter(valid);
        poll_v1.schedule_expires_at = poll_v1.schedule_expires_at.filter(valid);
        poll_v1
    }
}

// Durably claimed events with a supplied but malformed cutoff must never
// be treated as undated. Legacy events can omit the deadline entirely.
pub(super) fn claim_deadline(envelope: &Value) -> Option<u64> {
    match &envelope["poll_v1"]["schedule_expires_at"] {
        Value::Null => None,
        Value::String(s) if s.len() == 20 && s.is_ascii() => {
            Some(crate::store::parse_rfc3339_unix_secs(s).unwrap_or(0))
        }
        _ => Some(0),
    }
}

pub(super) fn digest(def: &ResolvedTriggerDef) -> String {
    sha256_hex(
        &serde_json::to_vec(&(&def.trigger_id, &def.default_workflow_id, &def.trigger))
            .expect("serializable trigger"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn storage_blocker_is_visible_without_host_details() {
        let poll = TriggerPoll::read(
            r#"{"fire":false,"poll_v1":{"reason":"storage_unavailable","contacted_upstream":true,"directory":"/private"}}"#,
        );
        assert_eq!(poll.reason, "storage_unavailable");
        assert!(!serde_json::to_string(&poll).unwrap().contains("private"));
    }

    #[test]
    fn poll_redaction() {
        assert_eq!(TriggerPoll::read(r#"{"fire":false}"#).reason, "unknown");
        let poll = TriggerPoll::read(
            r#"{"fire":false,"poll_v1":{"reason":"window_ended","contacted_upstream":true,"route":"alice/science","schedule_expires_at":"2026-01-01T00:00:00Z","secret":"private","next_eligible_at":"private"}}"#,
        );
        assert!(poll.contacted_upstream);
        assert_eq!(poll.route.as_deref(), Some("alice/science"));
        assert_eq!(poll.reason, "window_ended");
        assert!(poll.schedule_expires_at.is_some());
        assert!(!serde_json::to_string(&poll).unwrap().contains("private"));
    }
}
