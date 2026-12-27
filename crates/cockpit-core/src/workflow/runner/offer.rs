//! A voluntary worker lends one trigger slot until a deadline. Offers live in
//! memory, so a restart always requires a fresh opt-in.

use super::PipelineRunner;
use crate::store::now_unix_secs;
use serde::Serialize;
use std::sync::Mutex;

pub(super) struct Offer {
    power_ok: fn() -> bool,
    window: Mutex<Window>,
}

#[derive(Default, Clone, Copy, PartialEq)]
pub(in crate::workflow) struct Window {
    generation: u64,
    pub(in crate::workflow) until: Option<u64>,
}

#[derive(Serialize)]
pub struct WorkerOffer {
    managed: bool,
    until: Option<u64>,
    accepting: bool,
    reason: &'static str,
}

impl PipelineRunner {
    pub fn with_worker_offer(mut self, power_ok: Option<fn() -> bool>) -> Self {
        self.worker_offer = power_ok.map(|power_ok| Offer {
            power_ok,
            window: Mutex::default(),
        });
        self
    }

    pub fn trigger_only(&self) -> bool {
        self.worker_offer.is_some()
    }

    pub fn set_worker_offer(&self, until: Option<u64>) -> Result<(), &'static str> {
        let offer = self.worker_offer.as_ref().ok_or("unmanaged")?;
        let mut window = offer.window.lock().unwrap();
        let now = now_unix_secs();
        if until.is_some_and(|end| end <= now || end > now.saturating_add(86400)) {
            return Err("invalid_expiry");
        }
        if window.until != until {
            window.generation = window.generation.wrapping_add(1);
            window.until = until;
        }
        Ok(())
    }

    pub fn worker_offer(&self) -> WorkerOffer {
        let (until, reason) = match &self.worker_offer {
            None => (None, "unmanaged"),
            Some(offer) => {
                let window = offer.window.lock().unwrap();
                let reason = match self.check_window(offer, *window) {
                    Err(reason) => reason,
                    Ok(()) if !self.polling.lock().unwrap().is_empty() => "busy",
                    Ok(()) => "open",
                };
                (window.until, reason)
            }
        };
        WorkerOffer {
            managed: self.trigger_only(),
            until,
            accepting: matches!(reason, "open" | "unmanaged"),
            reason,
        }
    }

    fn check_window(&self, offer: &Offer, window: Window) -> Result<(), &'static str> {
        let end = window.until.ok_or("closed")?;
        if end <= now_unix_secs() {
            return Err("expired");
        }
        if !(offer.power_ok)() {
            return Err("power");
        }
        if self.db.has_open_workflow().unwrap_or(true) {
            return Err("busy");
        }
        Ok(())
    }

    pub(in crate::workflow) fn poll_window(&self) -> Result<Window, &'static str> {
        let Some(offer) = &self.worker_offer else {
            return Ok(Window::default());
        };
        let window = *offer.window.lock().unwrap();
        self.check_window(offer, window)?;
        Ok(window)
    }

    // A close and immediate reopen must not admit a poll from the old offer.
    // Serialize only final admission with updates, never the external poll.
    pub(in crate::workflow) fn admit_poll<T>(
        &self,
        expected: Window,
        start: impl FnOnce() -> T,
    ) -> Result<T, &'static str> {
        let Some(offer) = &self.worker_offer else {
            return Ok(start());
        };
        let window = offer.window.lock().unwrap();
        if *window != expected {
            return Err("worker_offer_changed");
        }
        self.check_window(offer, *window)?;
        Ok(start())
    }
}
