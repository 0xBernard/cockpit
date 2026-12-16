//! Local run controller. Providers receive an isolated view and no Git authority.
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

pub mod git;
pub mod runner;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub model: String,
    pub effort: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub approved: bool,
    pub summary: String,
    pub issues: Vec<String>,
    pub manual_checks: Vec<String>,
}

pub struct Control<'a> {
    pub cancel: &'a AtomicBool,
    pub deadline: Instant,
}
impl Control<'_> {
    pub fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Acquire) {
            Err("Run stopped".into())
        } else if Instant::now() >= self.deadline {
            Err("Time limit reached".into())
        } else {
            Ok(())
        }
    }
}

pub trait Executor: Send + Sync {
    fn preflight(
        &self,
        dir: &Path,
        write: bool,
        checks: &[String],
        control: &Control<'_>,
    ) -> Result<(), String>;
    fn agent(
        &self,
        dir: &Path,
        agent: &Agent,
        write: bool,
        prompt: &str,
        control: &Control<'_>,
    ) -> Result<Report, String>;
    fn check(&self, dir: &Path, command: &str, control: &Control<'_>) -> Result<(), String>;
}

mod controller;
mod definition;
mod execute;
pub use controller::Controller;
pub(crate) use definition::Journal;
pub use definition::{Item, ItemResult, Mode, Preview, Request, Run, Submission};

#[cfg(test)]
mod tests;
