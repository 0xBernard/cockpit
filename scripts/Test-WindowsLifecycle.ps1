# Run only in a fresh Windows Sandbox or disposable Windows VM with WebView2.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PreviousInstaller,
    [Parameter(Mandatory)][string]$CandidateInstaller,
    [Parameter(Mandatory)][switch]$DisposableMachine
)
$ErrorActionPreference = 'Stop'
if (!$DisposableMachine) { throw 'Use a disposable machine.' }
$previous = (Resolve-Path -LiteralPath $PreviousInstaller).Path
$candidate = (Resolve-Path -LiteralPath $CandidateInstaller).Path
if ((Get-FileHash -LiteralPath $previous).Hash -eq (Get-FileHash -LiteralPath $candidate).Hash) {
    throw 'Provide different previous and candidate builds.'
}
$target = Join-Path $env:LOCALAPPDATA ('Cockpit-Lifecycle-' + [guid]::NewGuid().ToString('N'))
if (Test-Path -LiteralPath $target) { throw 'Target already exists.' }
function Invoke-CockpitInstaller([string]$Path, [string]$Arguments) {
    $process = Start-Process -FilePath $Path -ArgumentList $Arguments -WindowStyle Hidden -PassThru
    if (!$process.WaitForExit(180000)) { throw 'Installer timed out.' }
    if ($process.ExitCode -ne 0) { throw "Exit code $($process.ExitCode)" }
}
foreach ($package in @($previous, $candidate)) {
    Invoke-CockpitInstaller $package "/S /D=$target"
    foreach ($file in @('cockpit-desktop.exe','cockpitd.exe','config.example.toml','consult.mjs','uninstall.exe')) {
        $item = Get-Item -LiteralPath (Join-Path $target $file)
        if ($item.Length -eq 0) { throw "Empty file $file" }
    }
    if ($package -eq $candidate) {
        $helper = Get-Item -LiteralPath (Join-Path $target 'model-policy.mjs')
        if ($helper.Length -eq 0) { throw 'Empty model policy helper' }
    }
    Get-FileHash -LiteralPath (Join-Path $target 'cockpitd.exe'),(Join-Path $target 'cockpit-desktop.exe')
    Write-Output "Installed $package"
}
Invoke-CockpitInstaller (Join-Path $target 'uninstall.exe') '/S'
$deadline = (Get-Date).AddSeconds(60)
while ((Test-Path -LiteralPath (Join-Path $target 'cockpit-desktop.exe')) -and (Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 500
}
foreach ($file in @('cockpit-desktop.exe','cockpitd.exe','consult.mjs','model-policy.mjs','uninstall.exe')) {
    if (Test-Path -LiteralPath (Join-Path $target $file)) { throw "Uninstall left $file" }
}
Write-Output 'Clean install, upgrade and uninstall file checks passed.'
