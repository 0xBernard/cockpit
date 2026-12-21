# Guarded workflows

Guarded failure isolation is optional. It lets an external coordinator tell when
a failed turn has ended and its partial edits are confined to a detached checkout.
The coordinator chooses whether to start a fresh attempt. Cockpit never switches
the selected provider, account or model to recover a failed turn.

## Choose providers

Check `GET /api/capabilities` before preview. With `guarded_failure_isolation_v1`
and `step_failure_isolation_v1`, the preview lists eligible skill IDs in
`isolation_steps`. At least one skill must qualify. A guarded writer and an
ordinary read-only reviewer can share a workflow. Check
`providers[provider_id].supports_guarded_failure_isolation` for each provider
whose failures need automatic recovery. Older daemons require support from
every selected provider. Preview does not check login, quota or model availability.

Provider IDs are user-defined. Select a base `provider_id` in the request.
Pin each model in its step or use a configured tier. Steps on the base provider
can use the request’s `model_id`. A fresh reviewer may use another capable
provider. Preview resolves each step and rejects incompatible choices.

An adapter must explicitly implement `Backend::guarded_transport`, match its
enabled configuration and support strict read-only and scoped file access.
The adapter must mediate file calls, prohibit network access from the workspace
and confirm isolation before reporting a terminal error or a pre-turn refusal. Native tools, external
MCP and attachments are incompatible. A sandbox declaration alone cannot
establish that a failed process has stopped.

The built-in implementation is currently `codex_guarded` on Unix.
Its login requirements apply only to that adapter. Regular CLI and API
transports remain available for ordinary workflows.

## Guarded files

Guarded tools allow `.env.example`, `.env.sample` and `.env.template` as
templates. Keep real credentials out of templates. Real environment files
remain protected. An explicit protected-path rule still wins.

A host can authorize individual YAML files under `.github/workflows/` using
the [workspace settings](reference/configuration.md#trusted-workflow-settings).
A grant applies only inside the approved task paths on a writable step.
A directory, glob or whole-project scope alone grants no CI access.

## Check the local build

Run from the Cockpit checkout. The fixture uses a stub app-server, a fake
login and a loopback-only daemon. It deliberately tries an out-of-scope
write. It checks for a successful edit, exact file bytes, a new reviewer
session, a local commit, an unchanged main branch and one run after restart.

```sh
cargo build --locked -p cockpitd
python3 scripts/guarded-canary.py --fixture --daemon target/debug/cockpitd
```

To exercise a failed turn after a scoped edit, run the following check.

```sh
python3 scripts/guarded-canary.py --fixture --fail-once --daemon target/debug/cockpitd
```

To exercise an expired login with the local fixture, run the following check.
It simulates a typed HTTP 401, a fresh login and a new attempt on a separate
branch. It does not access a real account.

```sh
python3 scripts/guarded-canary.py --fixture --auth-once --daemon target/debug/cockpitd
```

A single linked local item can request `isolate_guarded_failure`. The server
requires at least one eligible skill and disallows hooks and script steps.
Only a live receipt for the specific eligible step can establish a provider
failure. An ordinary step that fails stays uncertain, even if it reports the
same error code. Host review limits remain independent. A run can
return `blocked` with `isolated_failure` after a matching failed turn, or
after a confirmed authentication or quota denial before turn submission.
Cockpit checks process cleanup, writer ownership, Git references and the
detached checkout. The partial edit stays available for inspection.

An `auth` result calls for operator sign-in and a fresh access check. A
`quota` result calls for inspecting available usage. Neither authorizes an
automatic retry. A coordinator can submit a new attempt on a fresh branch
when access has been restored and the original policy still allows it.
Reuse the original key to recover a lost reply. A timeout, ambiguous
post-submission error, lost writer or restart without the original receipt
cannot establish isolation. Raw provider messages are never proof.

## Codex adapter setup

For a real subscription test, set `MODEL_ID` to a model available to the account. This
example uses one implementation turn and a separate review if the exact
check succeeds. It consumes account quota. The disposable repo has no
remote. The script removes the fixture and its local commit on exit.

```sh
python3 scripts/guarded-canary.py --subscription --model "$MODEL_ID" --daemon target/debug/cockpitd
```

Use a compatible Codex CLI with file-backed ChatGPT login. This integration
uses the experimental app-server protocol and was exercised on macOS with
Codex 0.177.3. Run the fixture and subscription check after CLI upgrades.
Use a trusted absolute executable path in the dedicated daemon's config.

```toml
[providers.local_writer]
enabled = true
transport = "codex_guarded"
binary = "/opt/homebrew/bin/codex"
```

Guarded workflow steps have a separate tool budget. The default is 128 calls
per step. Set `guarded_workflow_max_rounds` under `[tool_limits]` or
`tool_limits.max_rounds` in the provider section to choose another value.
The normal step timeout and any managed deadline still apply. The tool count
does not measure cost.

The adapter warns as the budget approaches. Set `on_limit` in `[tool_limits]`
or `tool_limits.on_limit` in a provider section to choose how it responds.

- `final_synthesis` (default) asks the agent to finish in the same turn. It
  refuses the first excess call with a reminder and stops if the agent repeats
  it. No additional tool executes or review starts.
- `fail` stops at the first excess call.
- `warn_only` signals the threshold and allows more calls within the deadline.

Each model turn gets a private home with access to the login and an empty
working directory. Cockpit checks the account, provider, model, directory,
read-only sandbox and disabled sandbox network. Native environments are
disabled. A read step can offer Read, Grep and Glob. A permitted write
step can also offer Edit and Write. Cockpit checks resolved paths, user
restrictions, protected files and any literal stack or managed write scope.
A missing login or an incompatible response stops the turn. There is no
API key fallback. Avoid attachments, MCP tools, shell requests and
workflows that require the model to write outside the checkout.

Keep secrets and private data out of inputs, project files, diffs and
logs. The provider sees the submitted context and tool results. Host
scripts, verification commands, hooks and Git configuration remain trusted
host code. Use a dedicated checkout and a separate offline verifier for
unattended tests. A preview resolves configuration and policy. Only a
successful model call establishes that the account can run the chosen model.

## Optional checks for read-only reviewers

Set workspace checks in the trusted daemon config. For example,

```toml
[workspaces."workspace-id".review_checks]
unit = ["/usr/bin/make", "test"]
build = ["/usr/bin/make", "build"]
```

Only a guarded Codex review step with read permission gets `Verify`.
The model selects a name such as `unit`. It cannot add flags, supply a command
or choose a directory. Use an absolute executable, trusted arguments and no
secrets. Review steps are identified by the review skill or ID, the findings
schema, or the host's `WORKFLOW_REVIEW_STEP_IDS` setting.

Each call runs offline on a fresh copy of current files, including pending
edits. Git metadata, ignored files, symlinks and protected paths are excluded.
Use self-contained checks that work with system tools and an empty home.
macOS uses `sandbox-exec` and Linux requires `/usr/bin/bwrap`. A missing
sandbox or failed copy yields no successful check. There is no unsandboxed
fallback. Checks share the step deadline and tool budget. Each call has a
120-second ceiling, a 512 MiB input limit and a 100,000-entry limit.
The reviewer sees exit status and up to 16 KiB per output stream, marked
as untrusted. Keep mandatory checks in the workflow. A reviewer may choose
to skip an optional check.

## Managed queue contract

Set `managed_poll_seconds` on a dedicated global script trigger to opt in.
The allowed range is 2–60 seconds. The trigger needs `allowed_workflows`
and `on_start_failure`. It polls on startup and at the requested interval
while enabled. Use a single durable claim per poll and a single worker per
credential. Other triggers retain their normal minute-based cadence.

The claim carries `claim_v1`, an immutable attempt watermark and a payload
with `cockpit_deadline_v1` in UTC (YYYY-MM-DDTHH:MM:SSZ). Set
`cockpit_allowed_paths` to the same literal paths used in local stacks.
Use `["."]` for the whole isolated project. `["src"]` and `["src/"]` both
select that directory. An omitted, empty or malformed managed scope permits
no writes. Whole-project permission cannot be mixed with other entries.
A managed deadline cannot exceed the upstream poll cutoff. Configure a
nonempty `[trigger_resume_checks]` entry for the global workflow. It must
verify the exact attempt and return success only while authorized.
Configure a local worktree with cleanup set to `keep`, no fetch and an
`on_failure` hook that can safely report one terminal failure.

Ownership is checked before dispatch, during active work at roughly
eight-second intervals, and before accepting results. The fixed UTC
cutoff also runs locally. Expiry ends running processes and closes parked
gates. By default, escalation gates stay open for a decision until the cutoff.
Set `cockpit_stop_on_escalation` to true in the managed payload to end the
run on escalation. Explicit owner decisions remain open until answered or expired.
A lost lease during execution can leave an unknown result. Inspect the
runner, worktree, claim and external result before resolving it. Preserve
the journal and reuse the same identity on restart.
