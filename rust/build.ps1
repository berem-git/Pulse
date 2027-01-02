# Builds Pulse and puts everything it needs into rust\target\Pulse, ready to be copied over the installed folder.
$ErrorActionPreference = 'Stop'
$cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe"
if (-not (Test-Path $cargo)) { $cargo = 'cargo' }
$project = Split-Path $PSScriptRoot
$release = "$PSScriptRoot\target\release"
$out = "$PSScriptRoot\target\Pulse"

# Without this the exe carries the name of the Windows user in the paths of its crates.
$env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~"
Push-Location $PSScriptRoot
try {
    & $cargo build --release --locked --quiet --bin Pulse --example resources
    if ($LASTEXITCODE) { throw 'cargo build' }
} finally { Pop-Location }

if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory "$out\pawnio" | Out-Null
Copy-Item "$release\Pulse.exe", "$project\app.ico" $out
Copy-Item "$project\pawnio\COPYING" "$out\pawnio"
Copy-Item "$project\wwwroot" $out -Recurse
Remove-Item "$out\wwwroot\weather\*.jpg", "$out\wwwroot\weather\animals.html", "$out\wwwroot\scenes\*-day.png" # the originals of the pictures
# Unpacked by the build of webview2-com-sys.
$loader = Get-ChildItem "$release\build\webview2-com-sys*" -Recurse -Filter WebView2Loader.dll | Where-Object { $_.Directory.Name -eq 'x64' } |
    Sort-Object LastWriteTime | Select-Object -Last 1
Copy-Item $loader.FullName $out
& "$release\examples\resources.exe" "$out\Pulse.exe" "$project\app.ico" "$project\app.manifest" '2.20.0'
if ($LASTEXITCODE) { throw 'resources' }
Write-Output $out
