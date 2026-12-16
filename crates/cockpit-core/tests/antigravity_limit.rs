//! Separate test process so the daemon-wide pause cannot affect unrelated tests.
use cockpit_core::{
    adapters::{agy_acp::AgyAcpAdapter, spawn_streaming_cli},
    parsers::Cli,
    Backend, TurnEvent,
};
use std::{collections::BTreeMap, fs, path::PathBuf};

#[tokio::test]
async fn acp_and_cli_share_a_pause_and_block_new_processes() {
    let dir = std::env::temp_dir().join(format!("cockpit-limit-{}", cockpit_core::store::new_id()));
    fs::create_dir(&dir).unwrap();
    #[cfg(windows)]
    let (script, body) = (
        dir.join("agent.cmd"),
        "@echo off\r\nset /p request=\r\necho {\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32603,\"data\":{\"code\":429}}}\r\n",
    );
    #[cfg(unix)]
    let (script, body) = (
        dir.join("agent"),
        "#!/bin/sh\nread request\necho '{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32603,\"data\":{\"code\":429}}}'\n",
    );
    fs::write(&script, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let acp = AgyAcpAdapter::new("gemini".into(), script.clone(), None);
    let first = acp.health_check().await.unwrap();
    assert_eq!(
        first.message.as_deref(),
        Some("Antigravity returned HTTP 429 (Too Many Requests).")
    );

    #[cfg(windows)]
    let (bin, args) = (
        PathBuf::from("cmd.exe"),
        vec!["/D".into(), "/C".into(), "echo HTTP 429".into()],
    );
    #[cfg(unix)]
    let (bin, args) = (
        PathBuf::from("sh"),
        vec!["-c".into(), "echo HTTP 429 >&2; exit 1".into()],
    );
    let run =
        |cli, bin, args| spawn_streaming_cli(cli, bin, args, dir.clone(), None, BTreeMap::new());
    let warning =
        "Antigravity is issuing 429's, please switch to a different provider or take a break.";
    let mut handle = run(Cli::Agy, bin, args);
    assert!(
        matches!(handle.events.recv().await, Some(TurnEvent::TurnError{message,retryable:false,..}) if message == warning)
    );
    let missing = dir.join("must-not-run");
    let mut blocked = run(Cli::Agy, missing.clone(), vec![]);
    assert!(
        matches!(blocked.events.recv().await, Some(TurnEvent::TurnError{message,retryable:false,..}) if message == warning)
    );
    let fresh = AgyAcpAdapter::new("different-id".into(), missing.clone(), None);
    assert_eq!(
        fresh.health_check().await.unwrap().message.as_deref(),
        Some(warning)
    );
    assert!(fresh.list_models().await.is_err());
    let mut other = run(Cli::Codex, missing, vec![]);
    assert!(
        matches!(other.events.recv().await, Some(TurnEvent::TurnError{message,..}) if message != warning)
    );
    fs::remove_file(script).unwrap();
    fs::remove_dir(dir).unwrap();
}
