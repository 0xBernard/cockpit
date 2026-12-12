# Cockpit handoff · December 11, 2026

**Start here on the next machine.** Check out `main` and run the local tests
below. The next priority is a real Windows ChatGPT sign-in and a small
read-only swarm. Use a disposable project for the first editing run.

## December 12 remote development

- See [the dev box setup](../deploy/dev-box.md). The Windows SSH launcher
  selects a per-process remote profile. The server is a persistent Linux
  user service. Remote direct ChatGPT registration remains unavailable.
- Tested offline startup recovery, first connection after an outage, event
  reconnection, dropped client during a running turn, repeated bootstrap,
  invalid service credentials and the existing parallel swarm fixture.
  117 Rust tests passed with one live test ignored. Three Node tests passed.
- Next, validate the launcher and service across actual machines. Confirm
  SSH reconnection after laptop sleep. An interrupted daemon does not resume
  in-flight worker writes. Durable coordinator recovery is still pending.

## December 12 local update

- Context warns when the replay limits omit eligible messages. A long live
  cross-provider session still needs manual validation.
- The original verifier now rechecks successful corrections once, read-only.
  Only explicit, in-scope verdicts count. No second correction cycle runs.
  Work swarms now isolate edits in retained Git worktrees. Board metadata
  records the path, branch and base. Use /swarm --read-only for inspection.
- File tools now resolve missing paths from the accessible workspace root.
- Windows checks passed across 114 Rust tests and two Node loopback tests
  with the debug daemon. The live Codex test was ignored. UI checks and the
  production build passed using the Vite runner config loader locally.
  The matching debug desktop and daemon compiled. The Windows sandbox
  opened the desktop window but did not produce daemon.json within 30 seconds.
  The standalone daemon passed the loopback suites. Verify automatic startup
  and shutdown under the interactive Windows account before live sign-in.
  No live ChatGPT login, provider calls or release packaging were tested.

## Recreate the development environment

Use Git, Node.js 22+ with npm, and a native Rust toolchain. For the Windows
desktop, use x64 Windows with WebView2. From the repository root in PowerShell

```powershell
git pull --ff-only
npm --prefix ui ci
npm --prefix ui run check
npm --prefix ui run build
cargo test --locked -p cockpit-core -p cockpitd
cargo build --locked -p cockpitd
cargo build --locked --release -p cockpitd -p cockpit-desktop
node --test scripts/consult.test.mjs scripts/swarm.test.mjs
.\target\release\cockpit-desktop.exe
```

The consultation test uses the debug daemon. The swarm test uses release
by default and accepts `COCKPIT_TEST_DAEMON` for a packaged binary. Both use
loopback fixtures. Run `.\scripts\build-windows.ps1` for the installer, portable
ZIP and checksums in `target/release/bundle`. Local builds are unsigned.

Git carries source and these notes. Chat history, memory, role assignments,
local config and credentials stay on the original computer. Set up providers
again on the new machine. Never copy the daemon token or Windows DPAPI file.
Use `config.example.toml` as a reference for `~/.config/cockpit/config.toml`.
Back up existing data with the daemon stopped before upgrading. Migrations
006–008 advance SQLite to version 8. Older builds reject newer databases.

## Current behavior and decisions

- The user or driver selects models. No background model routing or silent
  fallback to paid API usage. The harness may decide how to reuse an already
  chosen adviser's context. A resumed session never guarantees a cache hit.
- Normal consultations can continue an adviser thread. A new `/swarm`
  starts fresh workers, defaults to the driver model and can reuse a Board
  role for multiple workers. The driver chooses 2–16 workers and 1–8 verifiers.
  Each verifier checks up to four workers. One correction pass can resume
  the original worker. Use `/swarm board` to inspect the run.
- Editing swarms require a clean Git root. Stop preserves worker changes.
  Integration is manual. Read-only reviewers see baseline files and reports. Chat mode
  gives workers no project tools. The coordinator stays busy until synthesis.
- Harness and project wiki pages are explicitly curated. Keep the local wiki
  and visible sharing controls. No Honcho dependency. Benchmarking is low priority.
- Ordinary direct ChatGPT and OpenAI-compatible drivers can use
  `consult_role`. CLI drivers still use the MCP bridge outside swarms.
  See the [README](../../README.md) for usage and context limits.

## Next work, in order

1. **Validate direct ChatGPT on Windows.** In Providers choose Continue with
   ChatGPT. Confirm consent, catalog, a short streamed reply, reported usage,
   a file read and a role call. Verify restart, token renewal, denied consent,
   quota exhaustion and sign-out. Keep secrets out of logs. Live eligibility
   and billing behavior remain unverified. The current implementation supports
   one registration and text input. Check [OpenAI's current contract](https://developers.openai.com/siwc/token-sharing-open-source)
   before broader distribution. Leave the repository private pending a
   separate licensing, history and secret review.
2. **Make swarm edits safer.** Add reviewed integration and explicit
   checkpoints. Give verifiers read-only views of pending changes. Two workers
   editing the same file and cancelled correction retention are tested.
   Keep the existing no-automatic-merge behavior.
3. **Keep the coordinator available.** Persist run, worker and assignment
   state. Add a shared chronological board with mentions, targeted wake-ups,
   individual stop and pause on quota errors. Recover after daemon restart
   without repeating writes. Use [Antigravity Swarm](https://antigravity.google/docs/swarm/)
   as the reference. Add explicit per-run worker and token budgets.
4. **Improve continuity.** Verify cross-provider handoff on long chats and
   surface truncation. Add session branches, reusable team presets, memory
   proposals with provenance and Markdown export. Keep model choice explicit.
5. **Distribution.** Test clean install, upgrade and uninstall on a second
   Windows machine before signing releases or adding updates.

## Implementation map and evidence

- `crates/cockpit-core/src/team.rs` handles plans, parallel work and review.
  `crates/cockpitd/src/routes.rs` resolves roles and starts child turns.
- `crates/cockpit-core/src/adapters/chatgpt.rs` and `chatgpt/auth.rs` implement
  Responses streaming and Windows login. Shared tools live in `src/tools.rs`
  in the same crate. Session policy and wiki storage live under `src/store/`.
- In `ui/src/lib/components/`, start with `Composer.svelte`, `SwarmStatus.svelte`,
  `Whiteboard.svelte`, `ContextPreview.svelte` and `ChatGptAccount.svelte`.
- Last Windows run passed 110 Rust tests, both Node integration tests and
  UI check/build. One live Codex test was ignored. The extracted installer
  launched and shut down its daemon cleanly. A local fixture measured eight
  concurrent workers and two independent verifiers on the packaged daemon.
  No real provider login or full installer lifecycle was tested.
