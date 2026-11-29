# Step 0 Probe — Codex Sandbox & Resume Behavior (Supervised Skill Chains v1)

- **Date:** 2026-11-29
- **Host:** macOS (`codex-cli 0.169.0`)
- **Goal:** De-risk `codex exec` and `codex exec resume` sandbox enforcement, working-directory inheritance, non-interactive approvals, and prompt-cache behavior before building `PipelineRunner`.

## Probes Executed

1. **Fresh `read-only` turn inside a git workspace**
   - Command: `codex exec --json -C /tmp/cockpit-step0-probe -s read-only -`
   - Prompt: read `note.txt` and attempt `echo mutated > should_not_exist.txt`.
   - Result: Exit `0`. `note.txt` read succeeded; write blocked by sandbox (`git status --short` empty, `should_not_exist.txt` absent). Emitted `thread.started`, `item.started`/`item.completed`, and `turn.completed` with `usage` (`input_tokens: 58621`, `cached_input_tokens: 38912`).

2. **Resume on `read-only` thread**
   - Command (`cwd = /tmp/cockpit-step0-probe`): `codex exec resume <ro_thread_id> - --json`
   - Prompt: run `sh -c 'echo resumed_write > resumed_ro.txt'` and report exit code + stderr.
   - Result: Exit `0`. Shell exited `1` with `sh: resumed_ro.txt: Operation not permitted`. `git status --short` remained empty. Cache hit: `cached_input_tokens: 83712 / 109078` (`76.7%`).

3. **Fresh `workspace-write` turn (non-interactive)**
   - Command: `codex exec --json -C /tmp/cockpit-step0-write -s workspace-write -`
   - Prompt: write `one` to `step1.txt`.
   - Result: Exit `0`, no interactive prompt hang, `step1.txt` written (`one`).

4. **Resume on `workspace-write` thread — bare vs `-c` overrides**
   - **Bare (`codex exec resume <rw_thread_id> - --json`):** `codex exec resume` does not accept `-s` or `-C` flags (`codex exec resume --help`), and without `-c` overrides Codex injected a read-only environment notice (`"The directory is read-only, so I'll request write access..."`) before falling back to escalation.
   - **With explicit config overrides (`codex exec resume <rw_thread_id> - --json -c 'sandbox_mode="workspace-write"' -c 'approval_policy="never"'`):** Exit `0`. Model immediately recognized `workspace-write` without requesting escalation (`"I'll write three to step3.txt"`), never blocked on approval, wrote `step3.txt`, and hit prompt cache (`cached_input_tokens: 122240 / 147749` = `82.7%`).

## Adapter Requirements Derived for `CodexCliAdapter`

1. **Decouple `SandboxPolicy` from `Mode`:** `Mode::Work` must always run with `cwd` / `-C` set to `workspace_root`, while `SandboxPolicy::{ReadOnly, WorkspaceWrite}` selects `read-only` vs `workspace-write`.
2. **Always pass `-c approval_policy="never"` on non-interactive `codex exec` / `codex exec resume`:** Guarantees non-interactive runs never hang waiting for terminal approval and prevents `read-only` turns from requesting sandbox escalation.
3. **Pass `-c sandbox_mode="<read-only|workspace-write>"` on `codex exec resume`:** Because `resume` lacks `-s`, `-c sandbox_mode=...` explicitly preserves the caller's sandbox policy across resumed turns while keeping `80%+` prompt-cache hit rates.
4. **Surface `~/.codex/config.toml` `model` first in `CodexCliAdapter::list_models()`:** ChatGPT-authenticated Codex accounts reject API-only model IDs (e.g. `gpt-5.3-codex`) if `~/.codex/config.toml` specifies an account-supported model such as `gpt-6.2-astra`.

## End-to-End Live Verification & Baseline Comparison (`live_codex_workflow.rs`)

Command:
```sh
cargo test -p cockpit-core --test live_codex_workflow -- --ignored --nocapture
```

Task on identical scratch Python git repos (`calc.py`, `test_calc.py`, `gpt-6.2-astra`):
> Add `clamp(value: int, low: int, high: int) -> int` in `calc.py` (raising `ValueError` if `low > high`) and unit assertions in `test_calc.py`.

| Metric | `AGENTS.md` Prompt-Only Baseline | `PipelineRunner` (`feature-delivery`) |
|---|---|---|
| Pre-approval write prevention | Advisory only (`gpt-6.2-astra` obeyed on this run: `git status` empty, but ran inside `workspace-write` with no OS block) | Enforced by `-s read-only` (`diff_after_plan = ""`) |
| Mid-gate crash/restart durability | None (ordinary idle chat message) | Verified: dropped `PipelineRunner`/`TurnExecutor`/`CockpitDb` at Gate 1, reopened `cockpit.db` from disk, `awaiting_decision` intact |
| Verification truth source | None (model prose only) | Shell `check` command (`python3 test_calc.py && ...`) exited `0` (`check_exit_code = Some(0)`) |
| Fresh-context diff review | Not possible in single thread | `review` + `pr_description` ran with `fresh_context = true` & `ReadOnly` while preserving `implement`'s `WorkspaceWrite` `session_bindings` (`01a22904-7e08-7e40-ac41-b1b469693607`) |
| Human touches | 1 initial prompt (+ manual follow-ups required) | Initial start + 2 declared gates (`approve_plan`, `approve_ship`) |
| `usage_events` totals | 1 turn · `23,362` in / `7,296` cached (`31.2%`) / `116` out | 4 skill turns · `259,104` in / `209,408` cached (**`80.8%`**) / `1,171` out |

