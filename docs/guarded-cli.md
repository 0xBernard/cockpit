# File access for Claude and Codex workflows on macOS

Use this setting when a workflow needs to read or edit project files under Cockpit’s permission profile and the host has a signed-in Claude or Codex CLI. Cockpit checks the requested file operations and executes them on the host. Each CLI receives text on standard input in a fresh, empty directory with native tools disabled.

## Configure the host

In the host’s Cockpit configuration, list exact workflow IDs under the workspace ID shown by the daemon. Set each enabled provider’s `binary` to the absolute path of its trusted CLI. Adjust these example paths for the host.

```toml
[workspaces."WORKSPACE-ID"]
guarded_cli_workflows = ["document-change", "check-release"]

[providers.claude]
enabled = true
transport = "claude_cli"
binary = "/opt/homebrew/bin/claude"

[providers.codex]
enabled = true
transport = "codex_cli"
binary = "/opt/homebrew/bin/codex"
```

Use the executable directly. Wrappers that depend on the checkout, `COCKPIT_BASE_REPO_ROOT` or other workspace environment variables will not work. Sign in as the daemon user and check that the installed CLIs support the restriction flags used by the adapters. Restart the daemon between runs. Remove the list and restart to restore ordinary CLI behavior.

The list defaults to empty. It applies to matching workflows’ `claude_cli` and `codex_cli` steps, including triggered runs. Other workflows, transports and ordinary chats retain their configured behavior. An opted-in CLI step requires macOS, an absolute binary path and a workflow that does not request network access for that step.

## What is enforced

Cockpit checks each requested file operation against the permission profile, read-only flag, protected paths, task write scope and any explicit CI file grants. A model can request reads, searches when allowed and edits on writable steps. It gets no shell, Git, MCP or web tools. Checks and scripts configured by the workflow still run separately under their existing rules. This adapter does not issue guarded failure-isolation receipts.

Each model call starts a fresh process without resuming a provider session. Multiple file operations can require several model calls and consume extra tokens. The usage report totals the replies. The [guarded workflow tool budget](guarded-workflows.md) counts each operation in a batch separately.

The vendor CLI still uses the account’s login and contacts its model service. Cockpit controls the tools available to the model and adds no OS sandbox around that trusted executable. An unsupported flag, unexpected native tool event or invalid response stops the turn.

## Test without provider logins

Run `cargo test -p cockpit-core --lib guarded_cli` on macOS. The fixtures exercise preflight and dispatch, direct binary invocation without workspace variables, file permissions, symlinks, write scope, tool limits and invalid model replies.
