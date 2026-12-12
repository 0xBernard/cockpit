# Launch the Windows client through a trusted, key-authenticated SSH host.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[a-zA-Z0-9_][a-zA-Z0-9_.@-]*$')][string]$Server,
    [ValidateRange(1024,65535)][int]$Port = 17420,
    [string]$Desktop = (Join-Path $PSScriptRoot 'cockpit-desktop.exe')
)
$ErrorActionPreference = 'Stop'
$Desktop = (Resolve-Path -LiteralPath $Desktop).Path
$ssh = (Get-Command ssh.exe -CommandType Application | Select-Object -First 1).Source
$options = @('-T', '-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes', '-o', 'ConnectTimeout=8')
$forward = $options + @('-N', '-o', 'ExitOnForwardFailure=yes', '-o', 'ServerAliveInterval=10',
    '-o', 'ServerAliveCountMax=3', '-L', "127.0.0.1:${Port}:127.0.0.1:7420", $Server)
function Start-CockpitForward {
    $proc = Start-Process -FilePath $ssh -ArgumentList $forward -WindowStyle Hidden -PassThru
    try {
        for ($attempt = 0; $attempt -lt 50; $attempt++) {
            if ($proc.HasExited) { throw 'SSH failed. Check the host, key, and local port.' }
            $listener = Get-NetTCPConnection -LocalAddress 127.0.0.1 -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
            if ($listener -and $listener.OwningProcess -eq $proc.Id) { return $proc }
            Start-Sleep -Milliseconds 200
        }
        throw 'SSH did not open the tunnel.'
    } catch {
        if (!$proc.HasExited) { Stop-Process -InputObject $proc }
        throw
    }
}
$tunnel = Start-CockpitForward
try {
    # This is the service-specific key, never the local daemon or provider credentials.
    $key = & $ssh @options $Server 'cat .config/cockpit/devbox.key'
    if ($LASTEXITCODE -ne 0 -or $key -isnot [string] -or $key -notmatch '^[a-f0-9]{64}$') {
        throw 'Cannot load the dev box connection key. Check the installation and SSH host.'
    }
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $Desktop
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.EnvironmentVariables['COCKPIT_REMOTE_URL'] = "http://127.0.0.1:$Port"
    $info.EnvironmentVariables['COCKPIT_REMOTE_LABEL'] = $Server
    $info.EnvironmentVariables['COCKPIT_REMOTE_TOKEN'] = $key
    $app = [System.Diagnostics.Process]::Start($info)
    $info.EnvironmentVariables.Remove('COCKPIT_REMOTE_TOKEN')
    $key = $null
    while (!$app.WaitForExit(1000)) {
        if ($tunnel.HasExited) {
            try { $tunnel = Start-CockpitForward }
            catch { Write-Warning 'Dev box unavailable. Retrying in five seconds.'; Start-Sleep -Seconds 5 }
        }
    }
    if ($app.ExitCode -ne 0) { throw "Cockpit exited with code $($app.ExitCode)." }
} finally {
    if (!$tunnel.HasExited) { Stop-Process -InputObject $tunnel }
}
