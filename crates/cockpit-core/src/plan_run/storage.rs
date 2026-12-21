//! Local admission only. Check each destination independently. A successful
//! check does not reserve space or authorize replay of an interrupted workflow.
use super::{git, Controller, Request};
use std::{io, path::Path};

// A new worktree need not exist yet. Walk only missing components, so a
// broken symlink, non-directory or inaccessible mount cannot pass silently.
fn available(path: &Path) -> io::Result<u64> {
    let mut dir = std::path::absolute(path)?;
    loop {
        match dir.symlink_metadata() {
            Ok(_) if dir.metadata()?.is_dir() => return fs2::available_space(dir),
            Ok(_) => return Err(io::ErrorKind::NotADirectory.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound && dir.pop() => continue,
            Err(e) => return Err(e),
        }
    }
}

fn unavailable(location: &str) -> String {
    format!("Storage check failed. Cannot measure available space for {location}. Check the directory and its permissions.")
}

impl Controller {
    pub(super) fn check_storage(
        &self,
        root: &Path,
        request: &Request,
        uses_worktree: bool,
    ) -> Result<(), String> {
        let required = request.min_free_bytes;
        if required == 0 {
            return Ok(());
        }
        let check = |location: &str, path: &Path| {
            let bytes = available(path).map_err(|_| unavailable(location))?;
            if bytes < required {
                return Err(format!(
                    "Storage check failed. {location} has {bytes} bytes available. Free enough space for at least {required} bytes."
                ));
            }
            Ok(())
        };
        check("Workspace", root)?;
        check("Daemon data", self.workflows.data_dir())?;
        check(
            "Workflow artifacts",
            &self.workflows.data_dir().join("runs"),
        )?;
        if uses_worktree {
            // A linked checkout may keep its Git objects on another volume.
            let common = git::repo_key(root).map_err(|_| unavailable("Git storage"))?;
            check("Git storage", Path::new(&common))?;
            let dir = self
                .workflows
                .local_worktree_dir(&request.workspace_id)
                .ok_or_else(|| unavailable("Workflow worktrees"))?;
            check("Workflow worktrees", &dir)?;
        }
        Ok(())
    }
}
