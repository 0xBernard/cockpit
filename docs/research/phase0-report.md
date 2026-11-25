# Phase 0 report — 2026-11-25

Phase 0 adds the Cargo workspace, typed backend contracts, fixture normalization,
SQLite migrations, configuration loader, and a Tauri v2 / Svelte 5 static shell.
The desktop command streams mock events only. No real backend adapters, memory
assembly, broker, usage dashboard, services, or CI were implemented.

The architecture remains unchanged. Detailed commands, raw shapes, help output,
and the complete architecture `VERIFY:` matrix are in
[phase0-cli-probes.md](phase0-cli-probes.md). Raw stdout, stderr, and command/exit
metadata are committed under `fixtures/`; the repeatable harness is
`scripts/probe/probe.py`.

## Verification results

| Check | Result |
| --- | --- |
| Rust core tests and fixture parsers | Passed: 4 core unit tests and 8 fixture integration tests. `cargo check -p cockpit-core` also passed. |
| Svelte type check | Passed: zero errors and zero warnings. |
| Static UI build | Passed: adapter-static produced `ui/build/index.html` and assets (generated files ignored by Git). |
| Desktop `cargo check` | Blocked by missing `pkg-config` during `glib-sys v0.18.1` build. |
| Desktop launch and incremental IPC rendering | Not exercised: desktop build blocked. Source implements the mock producer, listener-before-invoke ordering, incremental append, and listener cleanup. |
| Windows WebView2, Wayland/NVIDIA, macOS | Not exercised on this Linux host. Windows remains the ratified desktop target. |
| agy final JSON and NDJSON | Captured successful `OK` turns; session ID, text deltas, final response, input/output/thinking/cache-read fields observed. |
| agy native subagent | Captured `ACTIVE` and `ERROR` updates with `subagent_info`; subagent completion blocked by persistent-state write isolation. |
| Codex | Version 0.163.0 and exact exec/resume help captured. Baseline app-server initialization failed under isolation; supplemental ephemeral turn timed out without JSONL. Successful session/tool/usage schema remains unverified. |
| OpenCode | Version 2.2.6 and help captured. Baseline and standalone turns emitted a structured startup error; successful text/session/usage shapes remain unverified. |
| Local Ollama | `/api/tags` connection failed on localhost:11434. No server started; streaming/usage unverified. |
| Keyed Ollama and future Gemini surface | No endpoint details/credentials inspected and no announced future protocol assumed. Remain unverified. |

The fixture tests exercise captured agy success/subagent shapes and the captured
Codex/OpenCode failures. They do **not** establish successful Codex/OpenCode
normalization or implement their future adapters. Help/model-list text remains
reference evidence rather than assistant-turn protocol input. Unknown token fields
stay nullable; agy's repeated final response and usage are not double-counted.

## Exact validation commands

From `/srv/workspaces/cockpit`, with build caches kept in the workspace:

```sh
python3 scripts/probe/probe.py
CARGO_HOME=/srv/workspaces/cockpit/.cargo-home CARGO_TARGET_DIR=/srv/workspaces/cockpit/target cargo test
CARGO_HOME=/srv/workspaces/cockpit/.cargo-home CARGO_TARGET_DIR=/srv/workspaces/cockpit/target cargo check -p cockpit-core
CARGO_HOME=/srv/workspaces/cockpit/.cache/cargo cargo check -p cockpit-desktop
cargo fmt --all
rustfmt --edition 2021 src-tauri/src/main.rs src-tauri/build.rs
git diff --check
```

From `/srv/workspaces/cockpit/ui`:

```sh
npm_config_cache=/srv/workspaces/cockpit/.cache/npm npm install
npm_config_cache=/srv/workspaces/cockpit/.cache/npm npm run check
npm_config_cache=/srv/workspaces/cockpit/.cache/npm npm run build
```

`rustfmt` was unavailable in the installed stable toolchain; it was not installed.
The probe report and individual `*.meta.json` files contain exact CLI argv,
scratch directories, exit status, timeout status, and timings. Supplemental probes
are labeled separately from the required baseline commands.

The desktop dependency failure was:

```text
warning: glib-sys@0.18.1: Could not run `PKG_CONFIG_ALLOW_SYSTEM_CFLAGS=1 pkg-config --libs --cflags glib-2.0 'glib-2.0 >= 2.70'`
error: failed to run custom build command for `glib-sys v0.18.1`
The pkg-config command could not be found.
```

This stops before detecting GTK or WebKitGTK. Their actual installation status is
unknown; the exact confirmed missing dependency is `pkg-config`. No system package
installation or sudo operation was attempted. Build logs are retained locally in
ignored `.cache/`; key results are recorded here so they remain reviewable in Git.

## Boundaries and discrepancies

- The probe harness passes only literal minimal prompts from scratch directories;
  it does not attach or transmit repository contents. Linux Landlock blocks
  filesystem mutations outside each probe scratch directory. Native CLIs use their
  own authentication internally; credentials were not opened, copied, or edited by
  the harness.
- An initial run inherited a `TMPDIR` under `~/.hermes/cache/scratch` through
  Python's default temporary-directory selection. This violated the intended temp
  location boundary. It was stopped, and the harness now explicitly creates its
  scratch directory under `/tmp`. Final committed captures were rerun under `/tmp`;
  initial captures were superseded. No manual inspection of that home directory
  was performed. Landlock blocked persistent writes outside the scratch directory
  during both runs.
- Read-only isolation prevents the CLIs from persisting sessions/logs in home
  directories. Resulting errors are environmental probe limits, not evidence that
  the corresponding supported CLI feature is absent.
- agy is 1.5.17 on this host, within the specified 1.5.x family. Its successful
  stream uses `event` and nested `step_update` / `result` objects. Subagent error
  updates did not establish successful child conversation/log/workspace fields.
- A read-only Codex sandbox restricts writes; the help does not prove it suppresses
  built-in tools. Strict Chat tool suppression and ephemeral MCP injection remain
  unverified across the CLIs. No unsupported configuration was promoted into an
  adapter implementation.
- The design itself contains an older repo-local memory description in §4 and a
  ratified app-storage decision in §11. Phase 0 implements neither memory path and
  leaves the design untouched. Future direct Gemini access remains deferred as
  specified in §8.

## Final validation

The final integrated `cargo test` passed all 12 tests, and
`cargo check -p cockpit-core` passed. `git diff --check` passed. The Svelte check
and static build passed. All four verbatim help blocks in the probe report were
compared with their raw stdout fixtures and match exactly. The architecture file
has no diff. Work is committed locally on the existing `phase-0` branch; no branch
was created or merged, Git configuration was not modified, and nothing was pushed.

The remaining acceptance limitation is runtime desktop verification, blocked by
the confirmed host dependency failure. Successful Codex/OpenCode protocol shapes
and the other explicitly marked `VERIFY:` questions remain future probe work;
the report does not treat error-only fixture tests as success-schema verification.
