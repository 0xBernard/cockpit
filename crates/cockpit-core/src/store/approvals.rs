//! A queue belongs to one interactive turn. Only exact grants survive it.
use super::{new_id, sha256_hex, CockpitDb};
use crate::TurnEvent;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Debug, Serialize)]
pub struct ToolApproval {
    pub id: String,
    pub session_id: String,
    pub action: Value,
    pub can_remember: bool,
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

#[derive(Clone)]
pub struct ApprovalQueue {
    db: Arc<CockpitDb>,
    session: String,
    requests: Arc<Mutex<BTreeMap<String, Pending>>>,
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
        }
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

    pub(crate) async fn ask(
        &self,
        scope: &str,
        action: Value,
        can_remember: bool,
        events: &mpsc::Sender<TurnEvent>,
    ) -> bool {
        let hash = sha256_hex(json!([scope, action]).to_string().as_bytes());
        if can_remember && self.db.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM tool_approvals WHERE session_id=?1 AND action_hash=?2)",
            [&self.session, &hash], |row| row.get::<_, bool>(0)
        ).unwrap_or(false) {
            return true;
        }
        let id = new_id();
        let request = ToolApproval {
            id: id.clone(),
            session_id: self.session.clone(),
            action,
            can_remember,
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
        let allowed = rx.await.unwrap_or(false);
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
}
