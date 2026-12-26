use crate::lock::now_iso_utc;
use cockpit_core::{
    config::{Config, WebhookConfig},
    delegation::DelegationRecord,
    store::{new_id, OpenGateRecord, WorkflowRunRecord, WorkflowStepRunRecord},
    CockpitDb, GateEditDraft, GateImage, GateLink, GatePayload, GatePickOption, GateTriageItem,
    TurnEventEnvelope, WorkflowEvent, WorkflowEventSink,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::sync::broadcast;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationKind {
    Completion,
    Failure,
    ApprovalRequest,
    BudgetWarning,
    BudgetExhausted,
}

impl NotificationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completion => "completion",
            Self::Failure => "failure",
            Self::ApprovalRequest => "approval_request",
            Self::BudgetWarning => "budget_warning",
            Self::BudgetExhausted => "budget_exhausted",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotificationEvent {
    pub id: String,
    pub kind: NotificationKind,
    pub severity: NotificationSeverity,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone_id: Option<String>,
    pub timestamp: String,
}

impl NotificationEvent {
    pub fn new(
        kind: NotificationKind,
        severity: NotificationSeverity,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            id: new_id(),
            kind,
            severity,
            title: title.into(),
            body: body.into(),
            session_id: None,
            delegation_id: None,
            milestone_id: None,
            timestamp: now_iso_utc(),
        }
    }

    pub fn with_context(
        mut self,
        session_id: Option<String>,
        delegation_id: Option<String>,
        milestone_id: Option<String>,
    ) -> Self {
        self.session_id = session_id;
        self.delegation_id = delegation_id;
        self.milestone_id = milestone_id;
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DelegationEvent {
    pub action: String,
    pub delegation: DelegationRecord,
    pub timestamp: String,
}

#[derive(Clone, Debug)]
pub enum DaemonBroadcastEvent {
    ProvidersRefreshed,
    TurnEvent(TurnEventEnvelope),
    WorkflowEvent(WorkflowEvent),
    DelegationEvent(DelegationEvent),
    NotificationEvent(NotificationEvent),
}

#[derive(Clone, Debug, Serialize)]
pub struct GateWorkflowRef {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct GateWorkspaceRef {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct GateAnswerTarget {
    pub method: String,
    pub path: String,
}

/// Forward-compatible gate envelope across all four Slice 3 gate forms
/// (`approve`, `pick_one`, `edit_text`, `triage_list`).
#[derive(Clone, Debug, Serialize)]
pub struct OpenGateEnvelope {
    pub gate_id: String,
    pub gate_revision: i64,
    pub run_id: String,
    pub workflow: GateWorkflowRef,
    pub workspace: GateWorkspaceRef,
    pub form: String,
    pub title: String,
    pub summary: String,
    pub is_escalation: bool,
    pub can_revise: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<GateLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<GateImage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<GatePickOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drafts: Vec<GateEditDraft>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<GateTriageItem>,
    pub answer: GateAnswerTarget,
}

pub fn build_gate_summary(run: &WorkflowRunRecord, gate: &WorkflowStepRunRecord) -> String {
    if gate.is_escalation {
        let cmd = gate
            .check_command
            .as_deref()
            .unwrap_or("verification check");
        let code = gate
            .check_exit_code
            .map(|c| format!(" (exit code {c})"))
            .unwrap_or_default();
        if let Some(out) = gate
            .check_output
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let snippet = truncate_chars(out, 280);
            return format!("Escalation after `{cmd}` failed{code}: {snippet}");
        }
        return format!("Escalation after `{cmd}` failed{code}.");
    }

    // Prefer the most recent preceding skill step's Markdown output when available.
    if let Some(prev) = run.steps.iter().rev().find(|s| {
        s.id != gate.id
            && s.assistant_output_md
                .as_deref()
                .is_some_and(|m| !m.trim().is_empty())
    }) {
        if let Some(md) = prev.assistant_output_md.as_deref() {
            return truncate_chars(md.trim(), 400);
        }
    }

    if !run.user_goal.trim().is_empty() {
        return truncate_chars(run.user_goal.trim(), 280);
    }

    gate.step_title.clone()
}

pub fn open_gate_envelope_from_run(
    run: &WorkflowRunRecord,
    gate: &WorkflowStepRunRecord,
    workspace_name: String,
) -> OpenGateEnvelope {
    let payload: GatePayload = gate
        .gate_payload_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let form = gate
        .gate_form
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("approve")
        .to_string();
    let summary = payload
        .summary
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| build_gate_summary(run, gate));

    OpenGateEnvelope {
        gate_id: gate.id.clone(),
        gate_revision: gate.gate_revision,
        run_id: run.id.clone(),
        workflow: GateWorkflowRef {
            id: run.workflow_id.clone(),
            title: run.workflow_title.clone(),
        },
        workspace: GateWorkspaceRef {
            id: run.workspace_id.clone(),
            name: workspace_name,
        },
        form,
        title: gate.step_title.clone(),
        summary,
        is_escalation: gate.is_escalation,
        can_revise: gate.revise_to_step_id.is_some(),
        links: payload.links,
        images: payload.images,
        options: payload.options,
        default: payload.default,
        drafts: payload.drafts,
        choices: payload.choices,
        items: payload.items,
        answer: GateAnswerTarget {
            method: "POST".into(),
            path: format!("/api/runs/{}/gates/{}", run.id, gate.id),
        },
    }
}

pub fn open_gate_envelope_from_record(rec: &OpenGateRecord) -> OpenGateEnvelope {
    let payload: GatePayload = rec
        .gate_payload_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let form = rec
        .gate_form
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("approve")
        .to_string();
    let summary = payload
        .summary
        .filter(|s| !s.trim().is_empty())
        .or_else(|| rec.check_output.clone())
        .unwrap_or_else(|| rec.step_title.clone());

    OpenGateEnvelope {
        gate_id: rec.gate_id.clone(),
        gate_revision: rec.gate_revision,
        run_id: rec.run_id.clone(),
        workflow: GateWorkflowRef {
            id: rec.workflow_id.clone(),
            title: rec.workflow_title.clone(),
        },
        workspace: GateWorkspaceRef {
            id: rec.workspace_id.clone(),
            name: rec.workspace_name.clone(),
        },
        form,
        title: rec.step_title.clone(),
        summary,
        is_escalation: rec.is_escalation,
        can_revise: rec.revise_to_step_id.is_some(),
        links: payload.links,
        images: payload.images,
        options: payload.options,
        default: payload.default,
        drafts: payload.drafts,
        choices: payload.choices,
        items: payload.items,
        answer: GateAnswerTarget {
            method: "POST".into(),
            path: format!("/api/runs/{}/gates/{}", rec.run_id, rec.gate_id),
        },
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

pub struct DaemonEventSink {
    db: Arc<CockpitDb>,
    config: Arc<RwLock<Config>>,
    events_tx: broadcast::Sender<DaemonBroadcastEvent>,
    http_client: reqwest::Client,
    notified_finished_runs: Mutex<HashSet<String>>,
}

impl DaemonEventSink {
    pub fn new(
        db: Arc<CockpitDb>,
        config: Arc<RwLock<Config>>,
        events_tx: broadcast::Sender<DaemonBroadcastEvent>,
    ) -> Self {
        Self {
            db,
            config,
            events_tx,
            http_client: reqwest::Client::new(),
            notified_finished_runs: Mutex::new(HashSet::new()),
        }
    }

    fn dispatch_webhooks_tagged(
        &self,
        event_name: &'static str,
        extra_match: Option<&'static str>,
        payload: Value,
    ) {
        let webhooks: Vec<WebhookConfig> = self
            .config
            .read()
            .unwrap()
            .daemon
            .webhooks
            .iter()
            .filter(|w| {
                !w.url.trim().is_empty()
                    && ((w.events.is_empty() && event_name != "run_started")
                        || w.events
                            .iter()
                            .any(|e| e == event_name || extra_match.is_some_and(|m| e == m)))
            })
            .cloned()
            .collect();

        if webhooks.is_empty() {
            return;
        }

        let client = self.http_client.clone();
        for hook in webhooks {
            let body = payload.clone();
            let client = client.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    deliver_webhook_with_retries(client, hook, event_name, body).await;
                });
            }
        }
    }

    fn dispatch_webhooks(&self, event_name: &'static str, payload: Value) {
        self.dispatch_webhooks_tagged(event_name, None, payload);
    }

    pub fn emit_delegation(&self, action: impl Into<String>, delegation: DelegationRecord) {
        let event = DelegationEvent {
            action: action.into(),
            delegation,
            timestamp: now_iso_utc(),
        };
        let _ = self
            .events_tx
            .send(DaemonBroadcastEvent::DelegationEvent(event.clone()));
        let payload = json!({
            "event": "delegation",
            "timestamp": event.timestamp,
            "action": event.action,
            "delegation": event.delegation,
        });
        self.dispatch_webhooks("delegation", payload);
    }

    pub fn emit_notification(&self, event: NotificationEvent) {
        let _ = self
            .events_tx
            .send(DaemonBroadcastEvent::NotificationEvent(event.clone()));
        let kind_tag = event.kind.as_str();
        let payload = json!({
            "event": "notification",
            "timestamp": event.timestamp,
            "notification": event,
        });
        self.dispatch_webhooks_tagged("notification", Some(kind_tag), payload);
    }
}

impl WorkflowEventSink for DaemonEventSink {
    fn on_workflow_event(&self, event: WorkflowEvent) {
        let _ = self
            .events_tx
            .send(DaemonBroadcastEvent::WorkflowEvent(event.clone()));

        match event {
            WorkflowEvent::GateAwaitingDecision { run, gate } => {
                let ws_name = self
                    .db
                    .get_workspace(&run.workspace_id)
                    .ok()
                    .flatten()
                    .map(|w| w.name)
                    .unwrap_or_else(|| run.workspace_id.clone());
                let envelope = open_gate_envelope_from_run(&run, &gate, ws_name);
                let notif = NotificationEvent::new(
                    NotificationKind::ApprovalRequest,
                    NotificationSeverity::Warning,
                    format!("Gate awaiting decision: {}", gate.step_title),
                    envelope.summary.clone(),
                )
                .with_context(Some(run.session_id.clone()), None, None);
                self.emit_notification(notif);

                let payload = json!({
                    "event": "gate_waiting",
                    "timestamp": now_iso_utc(),
                    "run_id": run.id,
                    "workflow_id": run.workflow_id,
                    "workflow_title": run.workflow_title,
                    "workspace_id": run.workspace_id,
                    "gate": envelope,
                });
                self.dispatch_webhooks("gate_waiting", payload);
            }
            // Opt-in launch receipt. The receiver must fetch identity from the
            // authenticated host, not trust an event or a trigger payload alone.
            WorkflowEvent::RunUpdated { run }
                if run.status == "running" && run.steps.is_empty() =>
            {
                self.dispatch_webhooks(
                    "run_started",
                    json!({
                        "event":"run_started",
                        "timestamp": now_iso_utc(),
                        "run_id":run.id,
                        "workflow_id":run.workflow_id,
                        "triggered":run.trigger_dedupe_key.is_some()
                    }),
                );
            }
            WorkflowEvent::RunUpdated { run }
                if matches!(run.status.as_str(), "completed" | "aborted" | "interrupted") =>
            {
                let key = format!("{}:{}", run.id, run.status);
                let should_notify_notif = self
                    .notified_finished_runs
                    .lock()
                    .map(|mut set| set.insert(key))
                    .unwrap_or(false);
                if should_notify_notif {
                    let (kind, severity) = if run.status == "completed" {
                        (NotificationKind::Completion, NotificationSeverity::Info)
                    } else {
                        (NotificationKind::Failure, NotificationSeverity::Error)
                    };
                    let notif = NotificationEvent::new(
                        kind,
                        severity,
                        format!("Workflow '{}' {}", run.workflow_title, run.status),
                        truncate_chars(run.user_goal.trim(), 240),
                    )
                    .with_context(Some(run.session_id.clone()), None, None);
                    self.emit_notification(notif);
                }

                if matches!(run.status.as_str(), "completed" | "aborted") {
                    let should_notify = self
                        .notified_finished_runs
                        .lock()
                        .map(|mut set| set.insert(run.id.clone()))
                        .unwrap_or(false);
                    if should_notify {
                        let payload = json!({
                            "event": "run_finished",
                            "timestamp": now_iso_utc(),
                            "run_id": run.id,
                            "workflow_id": run.workflow_id,
                            "workflow_title": run.workflow_title,
                            "workspace_id": run.workspace_id,
                            "status": run.status,
                            "completed_at": run.completed_at,
                        });
                        self.dispatch_webhooks("run_finished", payload);
                    }
                }
            }
            _ => {}
        }
    }

    fn on_turn_event(&self, envelope: TurnEventEnvelope) {
        let _ = self
            .events_tx
            .send(DaemonBroadcastEvent::TurnEvent(envelope));
    }
}

async fn deliver_webhook_with_retries(
    client: reqwest::Client,
    hook: WebhookConfig,
    event_name: &str,
    payload: Value,
) {
    let timeout = Duration::from_secs(hook.timeout_secs.max(1));
    let secret = hook
        .secret_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|var| std::env::var(var).ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());

    let backoffs = [Duration::from_millis(250), Duration::from_millis(750)];
    let max_attempts = backoffs.len() + 1;

    for attempt in 0..max_attempts {
        let mut req = client
            .post(&hook.url)
            .timeout(timeout)
            .header("X-Cockpit-Event", event_name)
            .json(&payload);
        if let Some(ref sec) = secret {
            req = req.header("X-Cockpit-Webhook-Secret", sec);
        }

        match req.send().await {
            Ok(resp) if resp.status().is_success() => return,
            Ok(resp) if !resp.status().is_server_error() => {
                eprintln!(
                    "cockpitd: webhook '{}' for '{}' rejected with HTTP {}",
                    hook.url,
                    event_name,
                    resp.status()
                );
                return;
            }
            Ok(resp) => {
                if attempt + 1 >= max_attempts {
                    eprintln!(
                        "cockpitd: webhook '{}' for '{}' failed after {} attempts (last HTTP {})",
                        hook.url,
                        event_name,
                        max_attempts,
                        resp.status()
                    );
                    return;
                }
            }
            Err(err) => {
                if attempt + 1 >= max_attempts {
                    eprintln!(
                        "cockpitd: webhook '{}' for '{}' failed after {} attempts: {err}",
                        hook.url, event_name, max_attempts
                    );
                    return;
                }
            }
        }

        tokio::time::sleep(backoffs[attempt]).await;
    }
}
