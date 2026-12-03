# Running `cockpitd` in the Background on Windows

By default, double-clicking `cockpit-desktop.exe` auto-spawns a local `cockpitd.exe` and stops it when you close the window. If you want workflows and the HTTP/SSE API to stay alive after closing the Cockpit window, you have two options:

## Option 1: Keep the auto-spawned daemon running (`persist_on_close = true`)

In `%USERPROFILE%\.config\cockpit\config.toml`:

```toml
[daemon]
bind = "127.0.0.1:7420"
persist_on_close = true
```

The next time you launch `cockpit-desktop.exe`, it will start `cockpitd.exe` if needed and leave it running when you close the window. Subsequent launches attach automatically (`local_attached`).

## Option 2: Start `cockpitd.exe` automatically on Windows login (Task Scheduler)

1. Build both release binaries so they sit in the same folder:
   ```powershell
   cargo build --release -p cockpitd -p cockpit-desktop
   ```
2. Register a per-user logon task (no admin required):
   ```powershell
   $exe = (Resolve-Path ".\target\release\cockpitd.exe").Path
   $action = New-ScheduledTaskAction -Execute $exe -Argument "--bind 127.0.0.1:7420"
   $trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
   $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds 0)
   Register-ScheduledTask -TaskName "CockpitDaemon" -Action $action -Trigger $trigger -Settings $settings -Force
   Start-ScheduledTask -TaskName "CockpitDaemon"
   ```
3. Verify it is healthy and locate your Bearer token file:
   ```powershell
   Invoke-RestMethod http://127.0.0.1:7420/api/health
   & $exe --print-token
   ```

When `cockpitd.exe` is already running, `cockpit-desktop.exe` detects `%APPDATA%\com.cockpit.desktop\daemon.json`, attaches automatically, and never stops the background daemon when you close the window.
