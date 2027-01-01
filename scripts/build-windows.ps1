# Build from a Windows x64 shell with Node.js, npm and a native Rust toolchain.
$ErrorActionPreference = 'Stop'
function Invoke-BuildStep([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed ($LASTEXITCODE)" }
}

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    Invoke-BuildStep npm.cmd @('--prefix','ui','ci')
    Invoke-BuildStep npm.cmd @('--prefix','ui','run','check')
    Invoke-BuildStep npm.cmd @('--prefix','ui','run','build')
    Invoke-BuildStep cargo @('build','--locked','--release','-p','cockpitd','-p','cockpit-desktop')
    $version = (Get-Content src-tauri/tauri.conf.json -Raw | ConvertFrom-Json).version
    $release = (Resolve-Path target/release).Path
    $base = "Cockpit_$($version)_x64"
    $installer = "$release\bundle\nsis\$base-setup.exe"
    $portable = "$release\bundle\$base-portable.zip"
    $files = @("$release\cockpit-desktop.exe", "$release\cockpitd.exe", 'scripts\consult.mjs', 'scripts\model-policy.mjs', 'scripts\Connect-Cockpit.ps1', 'docs\deploy\dev-box.md', 'config.example.toml')
    if (Test-Path "$release\WebView2Loader.dll") { $files += "$release\WebView2Loader.dll" }
    New-Item -ItemType Directory -Force "$release\bundle" | Out-Null
    $guide = Join-Path $release 'bundle\START-HERE.txt'
    Copy-Item -LiteralPath 'docs\START-HERE.md' -Destination $guide -Force
    $files += $guide
    $source = Join-Path $release 'bundle\cockpit-source.tar.gz'
    Invoke-BuildStep git @('archive','--format=tar.gz','--prefix=cockpit-devbox/',"--output=$source",'HEAD')
    $files += $source
    # Bundle the unpatched binary before Tauri marks the installed copy as NSIS.
    Compress-Archive -LiteralPath $files -DestinationPath $portable -Force
    Push-Location src-tauri
    try {
        Invoke-BuildStep npx.cmd @('--yes','--package=@tauri-apps/cli@2.13.0','tauri','bundle','--ci','--bundles','nsis','--config','installer.json')
    } finally { Pop-Location }
    $hashes = Get-FileHash -Algorithm SHA256 -LiteralPath $installer,$portable
    $hashes | ForEach-Object { "$($_.Hash)  $([IO.Path]::GetFileName($_.Path))" } |
        Set-Content "$release\bundle\SHA256SUMS.txt" -Encoding ascii
    $hashes | Format-List Path,Hash
} finally { Pop-Location }
