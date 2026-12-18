//! A queue belongs to one interactive turn. Only exact grants survive it.
use super::{new_id, now_iso, sha256_hex, CockpitDb};
use crate::{permissions::PermissionOverride, timeouts::ActivityWatchdog, TurnEvent};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPermissionOverrideRecord {
    pub session_id: String,
    pub profile_name: Option<String>,
    pub overrides: PermissionOverride,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ToolApproval {
    pub id: String,
    pub session_id: String,
    pub action: Value,
    pub can_remember: bool,
    pub pending_since: String,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Deny,
    Once,
    Always,
}

struct Pending {
    request: ToolApproval,
    hash: String,
    answer: oneshot::Sender<bool>,
}

struct ApprovalWaitGuard {
    watchdog: Option<Arc<ActivityWatchdog>>,
    total_wait_ms: Arc<AtomicU64>,
    requests: Arc<Mutex<BTreeMap<String, Pending>>>,
    request_id: String,
    started_at: Instant,
    completed: bool,
}

impl ApprovalWaitGuard {
    fn new(
        watchdog: Option<Arc<ActivityWatchdog>>,
        total_wait_ms: Arc<AtomicU64>,
        requests: Arc<Mutex<BTreeMap<String, Pending>>>,
        request_id: String,
    ) -> Self {
        if let Some(wd) = &watchdog {
            wd.pause_inactivity();
        }
        Self {
            watchdog,
            total_wait_ms,
            requests,
            request_id,
            started_at: Instant::now(),
            completed: false,
        }
    }

    fn mark_completed(&mut self) {
        self.completed = true;
    }
}

impl Drop for ApprovalWaitGuard {
    fn drop(&mut self) {
        let elapsed_ms = self.started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.total_wait_ms.fetch_add(elapsed_ms, Ordering::Relaxed);
        if let Some(wd) = &self.watchdog {
            wd.resume_inactivity();
        }
        if !self.completed {
            if let Ok(mut map) = self.requests.lock() {
                map.remove(&self.request_id);
            }
        }
    }
}

#[derive(Clone)]
pub struct ApprovalQueue {
    db: Arc<CockpitDb>,
    session: String,
    requests: Arc<Mutex<BTreeMap<String, Pending>>>,
    total_approval_wait_ms: Arc<AtomicU64>,
}

impl std::fmt::Debug for ApprovalQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApprovalQueue")
    }
}

impl ApprovalQueue {
    pub(crate) fn new(db: Arc<CockpitDb>, session: String) -> Self {
        Self {
            db,
            session,
            requests: Default::default(),
            total_approval_wait_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn total_approval_wait_ms(&self) -> u64 {
        self.total_approval_wait_ms.load(Ordering::Relaxed)
    }

    pub(crate) fn pending(&self) -> Vec<ToolApproval> {
        self.requests
            .lock()
            .unwrap()
            .values()
            .filter(|p| !p.answer.is_closed())
            .map(|p| p.request.clone())
            .collect()
    }

    #[allow(dead_code)]
    pub(crate) async fn ask(
        &self,
        scope: &str,
        action: Value,
        can_remember: bool,
        events: &mpsc::Sender<TurnEvent>,
    ) -> bool {
        self.ask_with_watchdog(scope, action, can_remember, events, None)
            .await
    }

    pub(crate) async fn ask_with_watchdog(
        &self,
        scope: &str,
        action: Value,
        can_remember: bool,
        events: &mpsc::Sender<TurnEvent>,
        watchdog: Option<&Arc<ActivityWatchdog>>,
    ) -> bool {
        let hash = sha256_hex(json!([scope, action]).to_string().as_bytes());
        if can_remember
            && self
                .db
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM tool_approvals WHERE session_id=?1 AND action_hash=?2)",
                    [&self.session, &hash],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap_or(false)
        {
            return true;
        }
        let id = new_id();
        let request = ToolApproval {
            id: id.clone(),
            session_id: self.session.clone(),
            action,
            can_remember,
            pending_since: now_iso(),
        };
        let (answer, rx) = oneshot::channel();
        self.requests.lock().unwrap().insert(
            id.clone(),
            Pending {
                request,
                hash,
                answer,
            },
        );
        if events.send(TurnEvent::ToolApprovalsChanged).await.is_err() {
            self.requests.lock().unwrap().remove(&id);
            return false;
        }

        let allowed = {
            let mut wait_guard = ApprovalWaitGuard::new(
                watchdog.cloned(),
                self.total_approval_wait_ms.clone(),
                self.requests.clone(),
                id,
            );
            let allowed = rx.await.unwrap_or(false);
            wait_guard.mark_completed();
            allowed
        };
        let _ = events.send(TurnEvent::ToolApprovalsChanged).await;
        allowed
    }

    pub(crate) fn answer(&self, id: &str, decision: Decision) -> Result<bool, String> {
        let mut requests = self.requests.lock().unwrap();
        let Some(p) = requests.get(id).filter(|p| !p.answer.is_closed()) else {
            return Ok(false);
        };
        if decision == Decision::Always {
            if !p.request.can_remember {
                return Err("This request can only be approved once.".into());
            }
            self.db
                .conn
                .lock()
                .unwrap()
                .execute(
                    "INSERT OR IGNORE INTO tool_approvals(session_id, action_hash) VALUES (?1, ?2)",
                    [&self.session, &p.hash],
                )
                .map_err(|_| "Could not save approval")?;
        }
        let pending = requests.remove(id).unwrap();
        Ok(pending.answer.send(decision != Decision::Deny).is_ok())
    }
}

impl CockpitDb {
    pub fn clear_tool_approvals(&self, session: &str) -> rusqlite::Result<usize> {
        self.conn
            .lock()
            .unwrap()
            .execute("DELETE FROM tool_approvals WHERE session_id=?1", [session])
    }

    pub fn get_session_permission_override(
        &self,
        session_id: &str,
    ) -> rusqlite::Result<Option<(Option<String>, PermissionOverride)>> {
        Ok(self
            .get_session_permission_override_record(session_id)?
            .map(|r| (r.profile_name, r.overrides)))
    }

    pub fn get_session_permission_override_record(
        &self,
        session_id: &str,
    ) -> rusqlite::Result<Option<SessionPermissionOverrideRecord>> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(Option<String>, String, String)> = conn
            .query_row(
                "SELECT profile_name, overrides_json, updated_at
                 FROM session_permission_overrides
                 WHERE session_id = ?1",
                params![session_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((profile_name, overrides_json, updated_at)) = row else {
            return Ok(None);
        };
        let overrides = serde_json::from_str::<PermissionOverride>(&overrides_json)
            .unwrap_or_default();
        Ok(Some(SessionPermissionOverrideRecord {
            session_id: session_id.to_string(),
            profile_name,
            overrides,
            updated_at,
        }))
    }

    pub fn set_session_permission_override(
        &self,
        session_id: &str,
        profile_name: Option<&str>,
        overrides: &PermissionOverride,
    ) -> rusqlite::Result<()> {
        let overrides_json = serde_json::to_string(overrides).unwrap_or_else(|_| "{}".into());
        let now = now_iso();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO session_permission_overrides (session_id, profile_name, overrides_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(session_id) DO UPDATE SET
                 profile_name = excluded.profile_name,
                 overrides_json = excluded.overrides_json,
                 updated_at = excluded.updated_at",
            params![session_id, profile_name, overrides_json, now],
        )?;
        Ok(())
    }

    pub fn clear_session_permission_override(&self, session_id: &str) -> rusqlite::Result<usize> {
        self.conn.lock().unwrap().execute(
            "DELETE FROM session_permission_overrides WHERE session_id = ?1",
            params![session_id],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{permissions::PolicyAction, Mode};
    use std::time::Duration;

    #[test]
    fn session_permission_override_crud_persists_updates_and_clears() {
        let db = CockpitDb::open_in_memory().unwrap();
        let sess = db
            .create_session(None, Mode::Work, "Perm test", None, None)
            .unwrap();

        assert!(db
            .get_session_permission_override(&sess.id)
            .unwrap()
            .is_none());

        let ovr1 = PermissionOverride {
            shell: Some(PolicyAction::Allow),
            extra_allowed_commands: vec!["just test".into()],
            ..Default::default()
        };
        db.set_session_permission_override(&sess.id, Some("workspace_edit_supervised"), &ovr1)
            .unwrap();

        let (prof, loaded1) = db
            .get_session_permission_override(&sess.id)
            .unwrap()
            .expect("override should exist");
        assert_eq!(prof.as_deref(), Some("workspace_edit_supervised"));
        assert_eq!(loaded1, ovr1);

        let ovr2 = PermissionOverride {
            network: Some(PolicyAction::Deny),
            extra_protected_paths: vec!["secrets/**".into()],
            ..Default::default()
        };
        db.set_session_permission_override(&sess.id, None, &ovr2)
            .unwrap();
        let record = db
            .get_session_permission_override_record(&sess.id)
            .unwrap()
            .unwrap();
        assert_eq!(record.profile_name, None);
        assert_eq!(record.overrides, ovr2);

        assert_eq!(db.clear_session_permission_override(&sess.id).unwrap(), 1);
        assert!(db
            .get_session_permission_override(&sess.id)
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn approval_wait_pauses_watchdog_and_resumes_even_on_cancellation() {
        let db = Arc::new(CockpitDb::open_in_memory().unwrap());
        let sess = db
            .create_session(None, Mode::Work, "Approval wait", None, None)
            .unwrap();
        let queue = ApprovalQueue::new(db, sess.id);
        let wd = Arc::new(ActivityWatchdog::new(
            Some(Duration::from_millis(80)),
            Some(Duration::from_secs(2)),
        ));
        let (tx, mut rx) = mpsc::channel(8);

        let q_clone = queue.clone();
        let wd_clone = wd.clone();
        let tx_clone = tx.clone();
        let ask_task = tokio::spawn(async move {
            q_clone
                .ask_with_watchdog(
                    "scope",
                    json!({"title": "Run shell"}),
                    false,
                    &tx_clone,
                    Some(&wd_clone),
                )
                .await
        });

        // Wait for ToolApprovalsChanged notification that request is queued.
        let ev = rx.recv().await.unwrap();
        assert!(matches!(ev, TurnEvent::ToolApprovalsChanged));
        assert!(wd.is_inactivity_paused());
        assert_eq!(queue.pending().len(), 1);

        // Sleep longer than inactivity_limit while waiting for human decision.
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(wd.is_inactivity_paused());

        // Answer approval; watchdog must resume and wait time must be recorded.
        let id = queue.pending()[0].id.clone();
        assert!(queue.answer(&id, Decision::Once).unwrap());
        assert!(ask_task.await.unwrap());
        assert!(!wd.is_inactivity_paused());
        assert!(queue.total_approval_wait_ms() >= 100);

        // Drain any leftover ToolApprovalsChanged from the first ask before starting the second.
        while rx.try_recv().is_ok() {}

        // Now test dropping/cancelling the ask future mid-wait resumes watchdog cleanly.
        {
            let q_clone2 = queue.clone();
            let wd_clone2 = wd.clone();
            let ask_fut = q_clone2.ask_with_watchdog(
                "scope",
                json!({"title": "Delete file"}),
                false,
                &tx,
                Some(&wd_clone2),
            );
            tokio::pin!(ask_fut);
            loop {
                tokio::select! {
                    _ = &mut ask_fut => panic!("ask should still be pending"),
                    ev = rx.recv() => {
                        assert!(matches!(ev, Some(TurnEvent::ToolApprovalsChanged)));
                        if !queue.pending().is_empty() {
                            break;
                        }
                    }
                }
            }
            assert!(wd.is_inactivity_paused());
        }
        // After ask_fut exits scope and drops, guard Drop must resume inactivity and remove pending entry.
        assert!(!wd.is_inactivity_paused());
        assert!(queue.pending().is_empty());
    }
}
