# Phase 0 — Spike & Skeleton

Dispatch: Codex CLI. Repo: this repo (`cockpit`). Read `docs/design/001-architecture.md`
first — it is the source of truth for architecture. 0xBernard ratified it 2026-11-25.
Do NOT redesign it; Phase 0 exists to de-risk the `VERIFY:` items and lay the skeleton.

## Deliverables

### A. CLI probe harness + fixtures (`xtask/` or `scripts/probe/`)
Write a small script/binary that invokes each real CLI with minimal prompts and captures
raw stdout/stderr to `fixtures/<cli>/*.jsonl` (or `.txt` where applicable). Probe, at minimum:

1. **agy** (`~/.local/bin/agy`, v1.5.x):
   - `agy -p "Reply with exactly OK" --output-format json`
   - `agy -p "Reply with exactly OK" --output-format stream-json`
   - `agy -p "Invoke the 'research' subagent once with Role 'Echo' and Prompt 'Reply with exactly SUBAGENT_OK'. Then reply DONE." --output-format stream-json` (captures subagent step_update events)
   - `agy models`
   - `agy -p "/config" --output-format json` (settings keys, for reference)
2. **codex** (`/opt/node-v22/bin/codex`, codex-cli 0.163.0):
   - `codex exec --json --skip-git-repo-check -C <tmp dir> "Reply with exactly OK"` — capture exact event schema
   - `codex exec resume --help` and `codex exec --help` — capture flags verbatim into the report
   - note thread/session id field name, usage/cache fields, tool event shapes
3. **opencode** (`~/.opencode/bin/opencode`, v2.2.6):
   - `opencode models`
   - `opencode run --format json --help` (or `--help` output) — capture exact flags
   - one minimal `opencode run --format json` turn if it works non-interactively
4. **ollama**: `curl -s localhost:11434/api/tags` and note whether `/v1/chat/completions` streams; if no local server is running, record that and move on.

Rules: redact nothing that matters; these are local dev tools. Do NOT send repo contents
anywhere external. Probes must be read-only w.r.t. the system (temp dirs only).
Write findings into `docs/research/phase0-cli-probes.md`: exact command, verbatim key
output shapes, and a table mapping each `VERIFY:` item in the design doc to its answer
(or "still unverified" with why).

### B. Cargo workspace scaffold
- `crates/cockpit-core/` — lib crate. Define (stubs with real types, not full impl):
  `Backend` trait, `BackendCapabilities`, `TurnRequest`, `TurnHandle`, `TurnEvent` enum
  (per design §2), `SessionId`/`WorkspaceId` types, SQLite migration runner
  (`rusqlite`, migrations for the §3 schema: `workspaces`, `sessions`,
  `session_bindings`, `messages`, `tool_invocations`, `usage_events`).
- Fixture-driven unit tests: at least one parser test per CLI fixture proving the
  `TurnEvent` normalization direction (fixture JSONL -> `Vec<TurnEvent>`), even if the
  parser itself stays a stub behind `todo!()` for Phase 1 — NO: parsers for the observed
  shapes must actually work for the captured fixtures. That's the point of Phase 0.
- `src-tauri/` + `ui/` — Tauri v2 + Svelte 5 (adapter-static) skeleton: empty 3-pane
  layout (sidebar / conversation placeholder / right drawer placeholder), one Tauri
  command that streams a mock `TurnEvent` sequence to the UI over the event channel,
  UI renders the streamed text incrementally. If system WebView deps are missing on this
  Linux box, get as far as `cargo check` on `cockpit-core` and document the exact missing
  deps in the report; do not thrash on installing system packages.
- `config.toml` loader stub (`~/.config/cockpit/config.toml`, serde + toml).
- CI is out of scope. No network services, no daemons.

## Hard constraints
- Phase 0 ONLY. No real backend adapters wired end-to-end beyond what probes require.
  No memory assembly, no subagent broker, no usage dashboard.
- Do NOT run `git push`, do NOT modify git config, do NOT touch `docs/design/001-architecture.md`.
- Commit your work locally on a branch `phase-0` in logical commits. Do not merge to main.
- No new dependencies beyond what the above needs; keep the tree minimal.
- If a probe fails or a CLI behaves differently than the design assumed, record it in
  `docs/research/phase0-cli-probes.md` and keep going — do not redesign.

## Definition of done
1. `cargo test` passes (fixture parser tests green).
2. `ui/` builds (`npm run build`) — static assets produced.
3. `docs/research/phase0-cli-probes.md` covers every `VERIFY:` item in the design doc.
4. Final report file `docs/research/phase0-report.md` listing: what was verified, what
   wasn't and why, exact commands run, and anything that contradicts the design doc.
