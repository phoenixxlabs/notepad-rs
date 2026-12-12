# Make dist\notepad-rs-setup.exe from the release build.
#
# The setup program is notepad-rs itself: a copy with "setup" in its name opens the setup window
# (Install, Replace Windows Notepad, Uninstall) instead of the editor. Nothing is packed or added.
param([switch]$NoBuild)
$ErrorActionPreference = "Stop"
$repo = Split-Path $PSScriptRoot
if (-not $NoBuild) {
    Push-Location $repo
    try { cargo +nightly build --locked --release -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc; if ($LASTEXITCODE -ne 0) { throw "the build failed" } } finally { Pop-Location }
}
$exe = Join-Path $repo "target\x86_64-win7-windows-msvc\release\notepad-rs.exe"
if (-not (Test-Path $exe)) { throw "there is no $exe" }
$dist = Join-Path $repo "dist"
New-Item -ItemType Directory -Force $dist | Out-Null
$setup = Join-Path $dist "notepad-rs-setup.exe"
Copy-Item -Force $exe $setup
$hash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
"{0}  ({1:N0} bytes)" -f $setup, (Get-Item $setup).Length
"sha256 $hash"

# Generate the manual update feed from this binary's embedded version.
$manifest = (& $exe --helper update-manifest | Out-String).Trim()
$release = $manifest | ConvertFrom-Json
$version = $release.version
if ($LASTEXITCODE -ne 0 -or $version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?$' -or
    $release.url -cne "https://cdn.phoenixxlabs.com/notepad-rs/$version/notepad-rs-setup.exe") {
    throw "The update manifest does not match the CDN layout"
}
$feed = Join-Path $dist "latest.json"
[IO.File]::WriteAllText($feed, $manifest, [Text.UTF8Encoding]::new($false))
"Local manifest: $feed"

# Mirror the exact public paths. Upload the contents of dist\cdn to the
# CDN root, with the versioned setup first and the feed last.
$product = Join-Path $dist 'cdn\notepad-rs'
$versionDir = Join-Path $product $version
New-Item -ItemType Directory -Force -Path $versionDir | Out-Null
$download = Join-Path $versionDir 'notepad-rs-setup.exe'
Copy-Item -LiteralPath $setup -Destination $download -Force
if ((Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash -ne $hash) {
    throw 'The staged CDN download does not match the installer'
}
Copy-Item -LiteralPath $feed -Destination (Join-Path $product 'latest.json') -Force
"Local CDN files: $product"
