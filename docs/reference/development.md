# Building, Testing & Releases

This reference covers the repository layout, local development commands, test suites, Windows packaging, and release automation for Cockpit (`origin/main` `b9273c8`).

---

## 1. Workspace & Repository Layout

```text
Cockpit/
├── Cargo.toml                  # Workspace members: cockpit-core, cockpitd, src-tauri
├── config.example.toml         # Annotated example ~/.config/cockpit/config.toml
├── crates/
│   ├── cockpit-core/           # SQLite store (migrations 001–011), config, adapters,
│   │                           # turns, tools, memory, consultations, swarms, review,
│   │                           # worktrees, quotas, and workflow engine
│   └── cockpitd/               # Axum HTTP/SSE daemon, auth, lock, webhooks, TOML editor
├── src-tauri/                  # Tauri v2 desktop shell (cockpit-desktop), Windows
│                               # CLI installer, GitHub release updater, NSIS config
├── ui/                         # SvelteKit 5 + Tailwind v4 + TypeScript frontend
├── scripts/
│   ├── consult.mjs             # Node 22+ stdio MCP server & --ask CLI bridge
│   ├── Connect-Cockpit.ps1     # Windows SSH tunnel launcher for Linux dev box
│   ├── install-devbox.sh       # Linux systemd user-service installer
│   ├── build-windows.ps1       # Full Windows x64 portable ZIP + NSIS build script
│   └── Test-WindowsLifecycle.ps1 # Disposable-VM install/upgrade/uninstall smoke test
├── fixtures/                   # Captured CLI & API probe fixtures for offline tests
└── docs/
    ├── deploy/                 # Dev-box and Windows background daemon guides
    ├── design/                 # Architecture & UI design records
    ├── guide/                  # User guides
    ├── reference/              # Technical reference docs
    ├── research/               # CLI probe logs & reports
    └── tasks/                  # Historical task specs & handoffs
```

`Cargo.toml` sets `default-members = ["crates/cockpit-core", "crates/cockpitd"]`, so `cargo test` runs cleanly on headless machines without Tauri's desktop WebView libraries.

---

## 2. Local Development & Testing

### Prerequisites
- **Rust**: Current stable toolchain (`cargo`, `rustc`)
- **Node.js**: 22+ with `npm`
- **Linux desktop builds only**: Tauri v2 GTK / WebKitGTK development packages and `pkg-config`

### Core & Daemon Tests (Rust)
```sh
# Offline Rust test suite (cockpit-core + cockpitd)
cargo test --workspace

# Optional live Codex workflow E2E test (requires authenticated `codex` CLI)
cargo test -p cockpit-core --test live_codex_workflow -- --ignored --nocapture
```

### Frontend Typecheck, Build & Tests (`ui/`)
```sh
cd ui
npm ci
npm run check          # svelte-kit sync + svelte-check
npm run build          # Static production bundle embedded by cockpit-desktop
npm test               # UI unit tests (ui/tests/*.test.mjs)
cd ..

# Remote network-switch / reconnect fixture test
node --test ui/remote.test.mjs
```

### Bridge & Swarm Tests (`scripts/`)
```sh
cargo build -p cockpitd
node --test scripts/consult.test.mjs
node --test scripts/swarm.test.mjs
```

### Running the Desktop Shell in Development
Build the UI or let Tauri's `beforeDevCommand` (`npm --prefix ../ui run dev` on `http://127.0.0.1:1420`) serve it:
```sh
# Production single-window desktop binary (embeds ui/build via custom-protocol)
cargo build --release -p cockpitd -p cockpit-desktop
./target/release/cockpit-desktop
```

To point the standalone Vite dev server at an already-running `cockpitd`, set `VITE_COCKPITD_URL` and `VITE_COCKPITD_TOKEN` before running `npm --prefix ui run dev`.

---

## 3. Windows Packaging & Lifecycle Verification

### Local Windows x64 Build (`scripts/build-windows.ps1`)
From PowerShell on Windows x64:
```powershell
./scripts/build-windows.ps1
```
The script executes:
1. `npm --prefix ui ci`, `npm --prefix ui run check`, and `npm --prefix ui run build`.
2. `cargo build --locked --release -p cockpitd -p cockpit-desktop`.
3. `git archive` of `HEAD` into `target/release/bundle/cockpit-source.tar.gz` (for Linux dev-box deployment).
4. Packages `target/release/bundle/Cockpit_<version>_x64-portable.zip` containing `cockpit-desktop.exe`, `cockpitd.exe`, `consult.mjs`, `Connect-Cockpit.ps1`, `dev-box.md`, `config.example.toml`, `cockpit-source.tar.gz`, and optional `WebView2Loader.dll`.
5. Invokes `@tauri-apps/cli@2.13.0` with `src-tauri/installer.json` (`--bundles nsis`) to produce `target/release/bundle/nsis/Cockpit_<version>_x64-setup.exe`.
6. Generates `target/release/bundle/SHA256SUMS.txt` covering both the setup EXE and portable ZIP.

> Local and CI Windows builds are **unsigned** unless code signing is separately configured.

### Disposable VM Installer Smoke Test (`scripts/Test-WindowsLifecycle.ps1`)
Tests silent install → upgrade → uninstall in a unique `%LOCALAPPDATA%\Cockpit-Lifecycle-<guid>` directory (requires the `-DisposableMachine` safety switch):

```powershell
.\scripts\Test-WindowsLifecycle.ps1 `
  -PreviousInstaller .\Cockpit_0.1.1_x64-setup.exe `
  -CandidateInstaller .\Cockpit_0.1.2_x64-setup.exe `
  -DisposableMachine
```

---

## 4. CI Releases & Desktop Auto-Updates

### GitHub Actions Release Workflow (`.github/workflows/windows.yml`)
- Triggered on every push to `main` (and manual `workflow_dispatch` on `main`), running on `windows-latest` with Node 22 and `contents: write` permission.
- Stamps `src-tauri/tauri.conf.json` `version` to `0.1.<GITHUB_RUN_NUMBER>`, runs `./scripts/build-windows.ps1`, and creates GitHub release `v0.1.<GITHUB_RUN_NUMBER>` attaching:
  - `Cockpit_<version>_x64-setup.exe`
  - `Cockpit_<version>_x64-portable.zip`
  - `SHA256SUMS.txt`

### Desktop Auto-Updater Verification Model (`src-tauri/src/updates.rs`)
1. Queries `https://api.github.com/repos/0xBernard/cockpit/releases/latest` over HTTPS (no login required), ignoring drafts and prereleases, and requires a strict `vX.Y.Z` semver tag greater than the installed binary version.
2. Requires asset `Cockpit_<version>_x64-setup.exe` (`1..=256 MiB`) with a GitHub `sha256:` digest.
3. On **Install and restart**, rechecks the latest release, reuses a matching file in the user's Downloads folder only if both size and SHA-256 match (symlink-safe), otherwise downloads and verifies the bytes in native memory.
4. Writes the verified installer atomically to `<app_cache_dir>/updates/Cockpit-update.exe`, re-verifies the staged bytes under a read-shared handle, runs `Cockpit-update.exe /P /UPDATE /R`, and exits the desktop process.
