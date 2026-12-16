//! CLI fixtures exercise process and permission contracts without provider calls.
use super::*;
use std::{
    os::unix::fs::{symlink, PermissionsExt},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

struct Fixture {
    root: PathBuf,
    dir: PathBuf,
    runner: CodexRunner,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn fixture() -> Fixture {
    let root = env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("runner-{}", uuid::Uuid::now_v7()));
    let dir = root.join("sample work");
    fs::create_dir_all(&dir).unwrap();
    let bin = root.join("native-codex");
    fs::write(
        &bin,
        r#"#!/bin/sh
set -eu
test -z "${SSH_AUTH_SOCK-}${CARGO_HOME-}${GITHUB_TOKEN-}"
case "$1:$2" in
exec:--help) echo '--ignore-user-config --ignore-rules --ephemeral --output-schema' ;;
login:status) exit 0 ;;
sandbox:-P)
    printf '%s\n' "$*" >> ../sandbox.args
    while test "$1" != "/bin/sh"; do shift; done
    case "$2" in
    -n) exec "$@" ;;
    -c)
        if test "${4-}" = check-availability; then exec "$@"; fi
        if test "${4-}" = probe; then
            test "$5" = "$0"
            test -f "$7"
            test "$8" != write || test ! -f ../deny-helper || exit 1
            test "$8" != write || echo edited > "$6"
            echo probe-ok
        else
            echo 'token=private-value'
            echo '/private/path'
            echo 'Expected a nonempty title'
            exit 7
        fi ;;
    esac ;;
exec:--ignore-user-config)
    printf '%s\n' "$@" > ../model.args
    while test "$1" != --output-last-message; do shift; done
    test "$(/bin/cat)" = 'prompt'
    echo '{"approved":true,"summary":"Added a title","issues":[],"manual_checks":[]}' > "$2" ;;
*) exit 8 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let alias = root.join("codex");
    symlink(bin, &alias).unwrap();
    Fixture {
        root,
        dir,
        runner: CodexRunner::new(alias),
    }
}

fn control() -> Control<'static> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &CANCEL,
        deadline: Instant::now() + Duration::from_secs(10),
    }
}

#[test]
fn preflight_checks_resolved_helper_both_modes_and_never_invokes_writer_or_check() {
    let f = fixture();
    let checks = ["echo bad > ../ran".to_owned()];
    f.runner
        .preflight(&f.dir, true, &checks, &control())
        .unwrap();
    assert!(!f.root.join("model.args").exists());
    assert!(!f.root.join("ran").exists());
    let probes = fs::read_to_string(f.root.join("sandbox.args")).unwrap();
    assert_eq!(probes.matches("\"$1\" --version").count(), 2);
    assert!(probes.contains(" read\n") && probes.contains(" write\n"));
    let call = Invocation::new(&f.runner.binary, &f.dir).unwrap();
    for write in [true, false] {
        let settings: toml::Value = toml::from_str(&call.permissions(write)).unwrap();
        let profile = &settings["permissions"]["local_run"];
        assert_eq!(profile["network"]["enabled"].as_bool(), Some(false));
        let roots = profile["filesystem"].as_table().unwrap();
        assert_eq!(roots.len(), 3);
        assert_eq!(
            roots[f.root.join("native-codex").to_str().unwrap()].as_str(),
            Some("read")
        );
        assert_eq!(
            roots[f.dir.to_str().unwrap()].as_str(),
            Some(if write { "write" } else { "read" })
        );
    }
}

#[test]
fn missing_tool_and_malformed_checks_stop_before_spending() {
    let f = fixture();
    for check in ["missing-tool-38834 run", "echo '"] {
        let result = f
            .runner
            .preflight(&f.dir, true, &[check.to_string()], &control());
        assert!(result.unwrap_err().contains("check 1"));
    }
    assert!(!f.root.join("model.args").exists());
}

#[test]
fn blocked_writer_is_reported_before_any_session() {
    let f = fixture();
    fs::write(f.root.join("deny-helper"), "yes").unwrap();
    let err = f
        .runner
        .preflight(&f.dir, true, &[], &control())
        .unwrap_err();
    assert!(err.contains("helper launch") && err.contains("No model started"));
    assert!(!f.root.join("model.args").exists());
    assert_eq!(fs::read_dir(&f.dir).unwrap().count(), 0);
    f.runner.preflight(&f.dir, false, &[], &control()).unwrap();
}

#[test]
fn fresh_review_uses_explicit_settings_and_keeps_runtime_files_out_of_source() {
    let f = fixture();
    let agent = Agent {
        model: "example".into(),
        effort: "high".into(),
    };
    let report = f
        .runner
        .agent(&f.dir, &agent, false, "prompt", &control())
        .unwrap();
    assert!(report.approved);
    let args = fs::read_to_string(f.root.join("model.args")).unwrap();
    assert!(args.contains("--ephemeral") && args.contains("-m\nexample\n"));
    assert!(args.contains("model_reasoning_effort=\"high\"") && !args.contains("write"));
    assert!(!args.contains("prompt"));
    assert_eq!(fs::read_dir(&f.dir).unwrap().count(), 0);
    assert!(fs::read_dir(&f.root).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".call-")));
}

#[test]
fn check_diagnostics_omit_paths_and_private_values() {
    let f = fixture();
    let err = f
        .runner
        .check(&f.dir, "test -f title", &control())
        .unwrap_err();
    assert!(err.contains("Expected a nonempty title") && !err.contains("private"));
}

#[test]
fn killing_a_cancelled_command_also_ends_the_child_holding_the_pipe() {
    let f = fixture();
    let mut cmd = Command::new("/bin/sh");
    cmd.current_dir(&f.dir)
        .arg("-c")
        .arg("(sleep 0.5; echo leaked > stray) & wait");
    let cancel = AtomicBool::new(false);
    let control = Control {
        cancel: &cancel,
        ..control()
    };
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(75));
            cancel.store(true, Ordering::Release);
        });
        assert_eq!(
            run(cmd, Stdio::null(), &control, Duration::from_secs(3))
                .err()
                .as_deref(),
            Some("Run stopped")
        );
    });
    std::thread::sleep(Duration::from_millis(550));
    assert!(!f.dir.join("stray").exists());
}
