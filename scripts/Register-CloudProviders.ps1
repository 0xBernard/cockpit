# Run once as the Windows user who runs Cockpit. No keys are passed to this script.
[CmdletBinding()]
param([string]$ConfigDirectory = (Join-Path $HOME '.config\cockpit'))

$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath($ConfigDirectory)
$keys = Join-Path $root 'keys'
$config = Join-Path $root 'config.toml'
$utf8 = [Text.UTF8Encoding]::new($false)
$profiles = @(
    @{ Id = 'ollama-cloud'; Name = 'Ollama Cloud'; Url = 'https://ollama.com/v1' },
    @{ Id = 'opencode-go'; Name = 'OpenCode Go API'; Url = 'https://opencode.ai/inference/go/v1' }
)
$existing = if ([IO.File]::Exists($config)) { [IO.File]::ReadAllText($config) } else { '' }
$blocks = foreach ($profile in $profiles) {
    $id = $profile.Id
    $path = Join-Path $keys "$id.key"
    $literal = ConvertTo-Json -Compress -InputObject $path
    $block = @"
[providers.$id]
enabled = true
display_name = "$($profile.Name)"
transport = "openai_compat"
base_url = "$($profile.Url)"
api_key_file = $literal
billing_mode = "subscription"
"@
    if ($existing -match "(?m)^\s*\[\s*providers\s*\.\s*['`"]?$id['`"]?\s*\]") {
        if (!$existing.Replace("`r`n", "`n").Contains($block.Replace("`r`n", "`n"))) {
            throw "Existing profile $id differs. Review $config before making changes."
        }
    } else {
        $block
    }
}
[void][IO.Directory]::CreateDirectory($keys)
if ($blocks) {
    [IO.File]::AppendAllText($config, "`r`n" + ($blocks -join "`r`n`r`n") + "`r`n", $utf8)
}
foreach ($profile in $profiles) {
    $path = Join-Path $keys ($profile.Id + '.key')
    if (![IO.File]::Exists($path)) { [IO.File]::Open($path, 'CreateNew').Dispose() }
    Write-Output $path
}
Write-Output 'Place one raw key in each file as UTF-8 without BOM. Restart Cockpit and its daemon.'
