use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const LOCK_FILENAME: &str = "cockpitd.lock";
pub const DISCOVERY_FILENAME: &str = "daemon.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonDiscovery {
    pub pid: u32,
    pub base_url: String,
    pub version: String,
    pub started_at: String,
}

/// Exclusive single-writer OS file lock on `<data_dir>/cockpitd.lock`.
/// Released automatically when dropped or when the process exits.
pub struct DaemonLock {
    file: File,
    path: PathBuf,
}

impl DaemonLock {
    pub fn acquire(data_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(data_dir).map_err(|e| {
            format!(
                "Failed to create data directory '{}': {e}",
                data_dir.display()
            )
        })?;
        let lock_path = data_dir.join(LOCK_FILENAME);
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("Failed to open lock file '{}': {e}", lock_path.display()))?;

        if let Err(err) = file.try_lock_exclusive() {
            let discovery_path = data_dir.join(DISCOVERY_FILENAME);
            return Err(format!(
                "Another cockpitd instance already holds '{}': {err}. Check '{}' for the running daemon's URL and PID.",
                lock_path.display(),
                discovery_path.display()
            ));
        }

        let _ = file.set_len(0);
        let _ = writeln!(file, "pid={}", std::process::id());
        let _ = file.flush();

        Ok(Self {
            file,
            path: lock_path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DaemonLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Guard that writes `<data_dir>/daemon.json` atomically and removes it on drop.
pub struct DiscoveryGuard {
    path: PathBuf,
}

impl DiscoveryGuard {
    pub fn write(data_dir: &Path, discovery: &DaemonDiscovery) -> Result<Self, String> {
        fs::create_dir_all(data_dir).map_err(|e| {
            format!(
                "Failed to create data directory '{}': {e}",
                data_dir.display()
            )
        })?;
        let path = data_dir.join(DISCOVERY_FILENAME);
        let tmp_path = data_dir.join(format!("{DISCOVERY_FILENAME}.tmp.{}", std::process::id()));
        let json = serde_json::to_string_pretty(discovery)
            .map_err(|e| format!("Failed to serialize daemon discovery: {e}"))?;
        fs::write(&tmp_path, json)
            .map_err(|e| format!("Failed to write '{}': {e}", tmp_path.display()))?;
        fs::rename(&tmp_path, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!(
                "Failed to atomically move '{}' to '{}': {e}",
                tmp_path.display(),
                path.display()
            )
        })?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DiscoveryGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn now_iso_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}
