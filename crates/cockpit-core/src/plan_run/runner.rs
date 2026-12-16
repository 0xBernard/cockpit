//! Dedicated local provider. A generic interactive CLI launch would inherit the
//! daemon environment and grant tools broader access than a local plan permits.
use super::{Agent, Control, Executor, Report};
use std::path::{Path, PathBuf};

pub struct CodexRunner {
    binary: PathBuf,
}

impl CodexRunner {
    pub fn new(binary: PathBuf) -> Self {
        Self { binary }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod isolated;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod process;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl Executor for CodexRunner {
    fn preflight(&self, _: &Path, _: bool, _: &[String], _: &Control<'_>) -> Result<(), String> {
        Err("Isolated local runs require macOS or Linux with Codex sandbox support.".into())
    }
    fn agent(
        &self,
        _: &Path,
        _: &Agent,
        _: bool,
        _: &str,
        _: &Control<'_>,
    ) -> Result<Report, String> {
        Err("Isolated agent unavailable on this platform.".into())
    }
    fn check(&self, _: &Path, _: &str, _: &Control<'_>) -> Result<(), String> {
        Err("Isolated checks unavailable on this platform.".into())
    }
}
