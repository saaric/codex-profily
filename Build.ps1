$ErrorActionPreference = 'Stop'

$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$target = Join-Path $PSScriptRoot 'target'
$icon = Join-Path $PSScriptRoot 'assets\work.ico'
if (!(Test-Path -LiteralPath $icon -PathType Leaf)) { throw 'Missing assets\work.ico.' }

cargo build --locked --release --manifest-path $manifest --target-dir $target
if ($LASTEXITCODE -ne 0) { throw "Cargo build failed ($LASTEXITCODE)." }

$output = Join-Path $PSScriptRoot 'outputs'
$outputIcons = Join-Path $output 'Icons'
New-Item -ItemType Directory -Force -Path $outputIcons | Out-Null
Copy-Item -LiteralPath $icon -Destination (Join-Path $outputIcons 'work.ico') -Force
Copy-Item -LiteralPath (Join-Path $target 'release\CodexProfily.exe') -Destination (Join-Path $output 'CodexProfily.exe') -Force
