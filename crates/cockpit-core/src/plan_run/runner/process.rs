//! Workers run on a blocking thread. Never block it on stdin or a pipe held
//! open by a background command after the original process exited.
use super::Control;
use std::{
    io::{self, Read},
    os::unix::{io::AsRawFd, process::CommandExt},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) struct Output {
    pub status: ExitStatus,
    pub bytes: Vec<u8>,
}

struct Group(Child);
impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: process_group(0) creates a private group with the child's PID.
        // The group may already have exited. Kill any remaining descendants too.
        unsafe { libc::killpg(self.0.id() as libc::pid_t, libc::SIGKILL) };
        let _ = self.0.wait();
    }
}

pub(super) fn run(
    mut cmd: Command,
    stdin: Stdio,
    control: &Control<'_>,
    timeout: Duration,
) -> Result<Output, String> {
    let io_error = |_| "Local process I/O failed";
    let (mut reader, writer) = io::pipe().map_err(io_error)?;
    // SAFETY: reader owns this descriptor for the duration of the call.
    if unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
        return Err("Cannot supervise process output".into());
    }
    cmd.process_group(0)
        .stdin(stdin)
        .stdout(writer.try_clone().map_err(io_error)?)
        .stderr(writer);
    control.check()?;
    let start = Instant::now();
    let mut group = Group(
        cmd.spawn()
            .map_err(|_| "Cannot launch the configured Codex executable")?,
    );
    drop(cmd);
    let mut bytes = Vec::new();
    let mut status = None;
    let mut buf = [0; 16384];
    loop {
        control.check()?;
        if start.elapsed() >= timeout {
            return Err("Local process timed out".into());
        }
        match reader.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => {
                if bytes.len() + n > 8 * 1024 * 1024 {
                    return Err("Local process exceeded its output limit".into());
                }
                bytes.extend_from_slice(&buf[..n]);
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("Cannot read local process output".into()),
        }
        if let Some(status) = status {
            return Ok(Output { status, bytes });
        }
        status = group.0.try_wait().map_err(io_error)?;
        if status.is_none() {
            thread::sleep(Duration::from_millis(25));
        }
        // Drain remaining output after try_wait, including fast-exiting tools.
    }
}
