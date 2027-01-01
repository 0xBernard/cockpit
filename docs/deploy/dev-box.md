# Cockpit on a Linux dev box

Run the projects, Git worktrees, provider CLIs, SQLite database and workflows
on one always-on Linux account. Windows runs the desktop and an SSH tunnel.
The server continues an accepted turn if you close the client or lose Wi-Fi.
A new connection reads the same database. Only submitted work lives on the
server. Drafts and local attachments do not follow you.

## 1. Install on the server

Use a regular Linux development account with a systemd user manager, Git,
a current stable Rust toolchain, a C build toolchain, curl and OpenSSL.
Keep the server awake on AC power, including with its lid closed. Configure
SSH key access over your private network. The examples use an SSH alias
named devbox. Replace it with your own alias or user@host.

From the extracted Windows kit, copy the source archive to the server.

```powershell
scp .\cockpit-source.tar.gz devbox:
ssh devbox
```

Run the following in the Linux shell. Use a new directory for the source.

```sh
mkdir -p ~/src
tar -xzf ~/cockpit-source.tar.gz -C ~/src
cd ~/src/cockpit-devbox
sh scripts/install-devbox.sh
sudo loginctl enable-linger "$(id -un)"
systemctl --user status cockpit-devbox.service
```

The installer creates a separate service, configuration and data directory.
It refuses to replace an existing installation. Linger keeps your user
service running after logout and starts it at boot. The service listens on
127.0.0.1:7420. Leave that port private. If another daemon already uses
it, resolve that conflict before installing.

Install and sign in to the provider CLIs on the Linux machine under the
same account. For example, run `codex login` there if using Codex CLI.
Direct ChatGPT browser sign-in remains Windows-only. Use the server's CLI
providers or configured API providers for remote work. Clone your projects
on the server and configure Git there.

| Location on the server | Purpose |
| --- | --- |
| ~/.config/cockpit/devbox.toml | Provider settings and service key location |
| ~/.config/cockpit/devbox.env | Optional systemd environment file for PATH or provider variables |
| ~/.config/cockpit/devbox.key | Private service access key, separate from the local desktop daemon |
| ~/.local/share/cockpit-devbox | Database, discovery and run state |
| ~/.config/systemd/user/cockpit-devbox.service | Service definition |

The service does not source interactive shell startup files. Add the absolute
directory of any missing CLI to PATH in devbox.env using a full PATH value.
Restrict this file to the account owner. Restart only between jobs.

## 2. Connect from Windows

Use Windows OpenSSH and WebView2. First verify the server's host key through
a trusted channel and confirm `ssh -o BatchMode=yes devbox true` works.
From the extracted kit in PowerShell, run

```powershell
.\Connect-Cockpit.ps1 -Server devbox
```

Leave the launcher running while using the desktop. It opens a loopback-only
tunnel on port 17420, checks which process owns the listener, and reads
the dedicated service key over SSH into the client process environment.
It does not save the key in the kit or change your local Cockpit settings.
The key grants access to the development account's Cockpit API. Use trusted
clients only. The launcher retries the tunnel after network loss. To use a
different local port, add `-Port 17421`. To use a second Windows machine,
configure its own trusted SSH access and run the same launcher there.

Look for **Remote** and your host name. Add an absolute Linux project path
such as `/home/operator/projects/example`. Paths refer to the server. Opening
the EXE directly follows the normal desktop config instead of using this
launcher. An existing HTTPS deployment can also use the remote settings in
config.example.toml.

## 3. Verify mobility

1. In a disposable project, try `/swarm --read-only Review the project structure and summarize the test setup`. Provider quota may be used.
2. Wait until the Board shows active workers. Close the client. Do not stop the run.
3. Connect again or launch from another machine. Select the same session and check the Board and final reply. Refresh sessions if another client added work.
4. If connection drops during submission, check the session before resending. The client never automatically replays a turn.

A sleeping or rebooting server cannot keep running a model process. Interrupted
work needs review after daemon restart. Do not repeat side effects blindly.
The live transcript may show only new text until the final reply is saved.
Editing swarms retain their worktrees on the server for manual review.
Closing the desktop does not stop the server. Simultaneous editing of the
same chat from two clients is not coordinated.

## Maintenance

Use `journalctl --user -u cockpit-devbox.service -n 50` on Linux for startup
problems. Confirm the daemon responds with `curl -fsS http://127.0.0.1:7420/api/health`.
If the key changes, close the client and relaunch it. Never publish service
keys or discovery files. Back up the data directory while the service is stopped.

To update, build from a fresh source directory with `cargo build --release --locked -p cockpitd`.
After jobs finish, stop the service, back up the data directory and replace
the binary with `install -m 700 "${CARGO_TARGET_DIR:-target}/release/cockpitd" ~/.local/bin/cockpitd-devbox`.
Then run `systemctl --user start cockpit-devbox.service`. Use the matching
desktop version. To disable the service, run
`systemctl --user disable --now cockpit-devbox.service`. This retains data.

## Validation scope

This kit includes an unsigned Windows debug build and Linux server source.
The reconnect tests use local fixtures. Linux service startup, live SSH
network changes and provider login still need an on-device test.
