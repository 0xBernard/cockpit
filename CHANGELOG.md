# Cockpit changelog

## Streaming Markdown · 2026-12-17

- Fix a freeze when a heading arrives before its text or a code fence includes extra backticks, punctuation or file metadata. Longer fences now preserve nested code examples.

## Manual approvals in AGY Work mode — 2026-12-16

- Let AGY consult assigned Board roles when enabled for the chat. Other actions requiring permission now wait for a decision above the composer.
- Allow an action once, remember the exact inputs in this chat, or deny it. Clear saved approvals under Settings → Work approval. Pending requests survive a desktop reconnect and expire with the turn.

## Context efficiency and verification · 2026-12-15

- Send scoped assignments to swarm workers and verifiers. Use exact repeat references for large successful tool outputs within a single direct HTTP turn. Preserve the original result in the replay and full outputs in Cockpit events.
- Reject stale Board roles before claiming a task. Require available patch evidence before accepting a verifier's confirmation of a Work correction.
- Consolidate workflow validation, editor fields, CLI prompt assembly and daemon assignment handling. Include each declared workflow input once per attempt.
- Document the background usage threshold and add reproducible [measurements and invariant checks](docs/research/efficiency.md).

## Swarm role selection · 2026-12-15

- Pick Board roles for workers and verifiers from the `/swarm` composer or background swarm form. Repeat `--worker` and `--verifier` to select multiple roles. Unselected columns stay automatic.
- Reject unknown roles before planning and reject plans that substitute or omit selected roles before dispatch. Show the actual provider and model for each dispatched assignment on the Board.

## Board plans and handoffs · 2026-12-15

- Turn notes into editable tasks, assign roles and link prerequisites. Approving an output unlocks downstream work. Each new consultation requires a user action.
- Review Markdown drafts, request revisions, save edits and hand off specific versions. The Board records authorship and keeps earlier versions available for export.
- Reject dependency cycles, duplicate dispatches and stale approvals. Preserve the previous draft if a revision is interrupted.
- Database version 11 imports existing artifacts as version 1. Update the desktop and daemon together. Older builds cannot open the upgraded database.

## Whiteboard roles and artifacts · 2026-12-15

- Assign models to roles on the Board. The first instruction line describes when the driver should ask each adviser. Direct drivers use the short roster and the selected adviser gets full instructions.
- Opt in to experimental AGY delegation per chat. A turn-scoped MCP relay offers only `consult_role` over a local pipe. The driver can ask up to three assigned roles. It cannot select an arbitrary model through this tool.
- Save Board notes or completed replies as named Markdown snapshots with attribution. Preview or export them even after the source card leaves the recent list. Saving does not publish to the wiki.
- The Board pauses polling when hidden and checks less frequently when idle.
- Database version 10 requires an updated daemon. Older builds refuse to open the upgraded database.

## Provider setup and usage · 2026-12-15

- Set up Ollama Cloud and OpenCode Go in Providers. Local Windows users can save keys in Credential Manager or verify and move an existing key file. The migration removes the matching plaintext file only after confirming the connection.
- See subscription windows, reset times, purchased balances and credit units separately. Usage filters apply to local activity. Missing account data no longer produces sample balances.
- While active, Cockpit checks account usage every minute in Usage and every five minutes elsewhere. Automatic checks pause when hidden, offline or idle for five minutes. The daemon shares results across clients and honors HTTP retry delays, including for manual requests.
- The chat status now reflects provider health and model availability. Type `/swarm` in the composer to run the command.
- Install this release from **Settings → Check for updates → Install and restart** after the Windows release workflow publishes the setup executable.

## Unreleased · 2026-12-12

This update adds remote development, background teams and reviewed Git integration. It covers the changes since `763eaf1` on `feat/remote-dev-box`.

### Keep work running on a dev box

The Linux daemon owns the repositories, provider processes, worktrees and session database. Connect from Windows with [Connect-Cockpit.ps1](scripts/Connect-Cockpit.ps1) over SSH. After the daemon accepts a turn, closing the client or switching networks leaves that turn running. Reconnecting reloads server state without resending the prompt.

- Follow the [dev-box setup guide](docs/deploy/dev-box.md) to install the systemd user service, configure SSH and test reconnects.
- Keep the server awake and enable user lingering for unattended sessions. Unsent drafts and local attachments stay on the client.
- After a daemon restart, interrupted assignments require a new instruction. Check the retained worktree before resuming a task that could have changed files.

### Run a team alongside the main conversation

Open **Board → Run a background swarm** from an idle conversation. The new linked conversation starts read-only by default. You can continue chatting in the original session. Inline `/swarm` still runs in the current conversation.

- Track assignments and reported token use by run. Stop one worker, prepare an @mention from the timeline or send a new instruction to a specific worker. Quota errors pause the affected worker.
- Set a worker limit and a reported-token threshold. Reviewers are separate from the worker count. The threshold gates further assignments using completed worker and reviewer calls. Concurrent calls can exceed it. Driver calls and unreported usage are excluded.
- Save a role lineup as a local preset and reuse its instructions, providers and models in another conversation.

### Review changes before integrating

Writable workers start in separate Git worktrees. Read-only verifiers receive bounded text diffs for their assignments and recheck corrections once. Choose trusted review providers because these diffs can include project source.

1. Open a worker checkout on the linked board. Inspect the proposed diff and the destination branch.
2. Approve integration explicitly. The destination must be clean. Changes to the worker snapshot, target branch or target commit invalidate approval. Conflicts leave the destination untouched.
3. Use **Revert integration** while the integration is still at HEAD to restore the previous tree in a new commit. The worker checkout and Git checkpoint remain available.

Ignored files stay outside the snapshot. Binary, submodule and oversized changes require manual Git review. Use `/swarm --read-only` for analysis without writable worktrees.

### Conversation continuity and fixes

- Branch an idle conversation with its transcript, selected model, roles and recall settings. Provider bindings, tool records, reasoning, attachments and usage records stay with the original. Branching from an isolated checkout is disabled.
- Review a memory draft with its source session and board card before saving. Export the conversation and up to 100 recent board cards as Markdown.
- Context previews now flag omitted history at both the character and message limits during provider handoff.
- Workspace tools resolve missing paths from the accessible project root.

### Upgrade and validation

Back up the stopped daemon's data directory before upgrading. Use matching desktop and daemon builds. [Migration 009](crates/cockpit-core/migrations/009_collaboration.sql) adds branches, assignments and team presets. Older builds reject newer database versions. Restore the backup if you roll back the binaries.

The Windows development build passed 120 Rust tests and 3 Node tests. Svelte reported zero errors or warnings and the production UI build passed. One live Codex test was skipped.

Live ChatGPT consent and renewal, SSH reconnect after laptop sleep, desktop launch and a second-machine installer lifecycle remain unverified. The [Windows lifecycle script](scripts/Test-WindowsLifecycle.ps1) checks installation, upgrade and removal in a disposable environment. This build is unsigned.
