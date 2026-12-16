# Run one task or a list locally

Open **Workflow runs → New run**. Choose a project, type a brief and select **Preview run**. Reading the preview spends no model sessions. **Run now** or **Schedule once** submits the exact settings shown.

This first version uses the native daemon and a configured Codex CLI on macOS or Linux. It requires no controller script, connected tracker, remote Git repository or CI. The selected provider may process your text and source. Local runs never publish, merge or deploy a change. Use a project whose committed files are suitable for that provider.

## First trial

1. Try a **Read-only report** with a short pasted brief. In a Git project, the agent can read a copy of committed files. In a folder without Git, supply the full task as text. The agent sees only that text and an empty working directory.
2. For a small change, use a disposable repository with a committed `notes.md`. Select **Linked changes**, enter “Change the title in notes.md to Welcome” and add the trusted check `grep -q Welcome notes.md`. Review the model, effort, branch and limits. This example needs no downloaded dependencies.
3. In **Local runs**, open the result. Confirm the check passed, review the summary and try only the actions listed under **What to test**. The output branch is local. The original checkout, staged files and untracked files stay in place.

Keep the daemon running for scheduled work. For a first installation, try a separate daemon data directory. Opening an existing database applies migration 12. To roll back, stop the daemon and restore a complete pre-upgrade backup before starting the older version.

## Adapt it to your work

| Choice | Behavior |
| --- | --- |
| Read-only report | One analysis session per item. No writes, project commands or branches. |
| Linked changes | Each item starts at the previous verified tip. A failed prerequisite holds the rest. |
| Independent changes | Each branch starts at the previewed commit. Other items can proceed after an unsuccessful review or check. A launch or isolation failure stops the run. |

Paste text, import UTF-8 files or copy material from the current Board. The run snapshots the text. Later source edits do not update an existing run. Choose whole inputs, headings, unchecked boxes or a literal separator. Keep sections as steps within an item or give them separate outcomes. Check the split before submitting.

A personal preset remembers the input format, execution mode, model choices, effort, limits and edit preferences on this device. Enter trusted check commands separately for each run. Presets exclude the project, briefs, commands, schedule and credentials. These local modes use a dedicated isolated executor. Existing workflow files, skills and approval gates keep their own launch paths.

**Editing defaults to the whole isolated project.** A task can touch implementation, tests and documentation together. Enable **Limit edits to selected paths** to restrict which files can enter a checkpoint. The restriction applies to changes, not reading the committed source. Use literal project-relative file or directory names. Invalid selections block the run.

The daemon exports committed files without Git metadata. It rejects symlinks, submodules, common credential filenames, new binary content, deletions, renames and executable-mode changes. The filename checks cannot detect secrets embedded in ordinary files. Current limits include 10,000 files, 8 MiB per file, 64 MiB total and a 1 MiB review diff. Use a smaller clean project if a limit blocks the run.

## Checks, models and timing

- Select explicit models and reasoning effort for the writer and reviewer. Before the first paid session, the daemon checks the configured executable, login, a sandboxed launch of the resolved helper, file isolation and basic availability of check commands. Unsupported hosts stop. Tool permissions do not expand automatically.
- Enter trusted checks one per line. Each runs offline in a separate fresh export. Combine dependent commands on one line with `&&`. User caches, ignored dependencies, credentials and the previous command's output files are absent. Projects that need those inputs require an appropriate offline fixture. A successful launch check cannot prove a project will build.
- Each completed writing step creates a local commit. After all steps in an item, checks and a separate read-only review run against that commit. One optional repair adds a commit and repeats verification. Each edit item can use one session per step plus one review and up to two additional sessions if repair is enabled. Sessions are separate from requests, tokens and credits.
- A schedule fires once. Local dates resolve to fixed instants at preview. The time limit starts at the planned start, including time asleep or waiting for capacity. The latest start limits new items. A hard stop ends outstanding work and keeps saved checkpoints. Missed work never rolls into the next night.
- Set `local_run_capacity` under `[daemon]` to control local runs across projects. The default is two, with a maximum of 32. Zero suspends new starts. One local run at a time may use a Git repository, including linked worktrees. This limit covers this daemon's local runs. Do not point another scheduler at the same work.

## Recovery

**Pause** takes effect at the next safe checkpoint. **Resume** verifies the snapshot, repository and branch tips again. **Stop** cancels outstanding work and preserves existing commits. An interrupted agent session with an unknown outcome is marked **uncertain** and cannot be replayed automatically. Inspect the saved branch before starting any replacement. Use a different branch prefix for a fresh attempt if the previous branch exists.

Local history lives in the daemon's SQLite database. It includes the submitted task, commands and outcomes. Keep the data directory private and avoid entering secrets. The API returns summaries, manual checks and local commit references. It does not collect screenshots automatically.

## Authenticated API

Use the existing daemon bearer token. The preview body follows `LocalRunRequest` in [the transport types](../ui/src/lib/types/localRuns.ts). For changes, send `allowed: ["."]` to cover the isolated project or a list of literal paths for a restricted run. A missing or empty change scope never grants broader access. Read-only mode uses empty checks and paths, with zero repairs.

| Operation | Request |
| --- | --- |
| Preview | `POST /api/local-runs/preview` with the settings |
| Submit | `POST /api/local-runs` with the returned `request`, its `digest` and a unique `key` |
| Retrieve | `GET /api/local-runs` or `GET /api/local-runs/{id}` |
| Control | Empty `POST /api/local-runs/{id}/pause`, `/resume` or `/stop` |

Reuse the same key and exact submission after a lost acknowledgement. A different body with the same key conflicts. Changes to the workspace base or provider invalidate a stale preview. An accepted submission is separate from a verified result.
