# Build the standalone Windows installer with the native editor embedded.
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
# Generate the manual update feed from this binary's embedded version.
$manifest = (& $exe --helper update-manifest | Out-String).Trim()
$release = $manifest | ConvertFrom-Json
$version = $release.version
if ($LASTEXITCODE -ne 0 -or $version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?$' -or
    $release.url -cne "https://cdn.phoenixxlabs.com/notepad-rs/$version/notepad-rs-setup.exe") {
    throw "The update manifest does not match the CDN layout"
}
$net = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'
$src = Join-Path $repo 'installer'
$icon = Get-ChildItem (Join-Path (Split-Path $exe) 'build') -Filter notepad.ico -File -Recurse |
    Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
if (!$icon) { throw 'Rebuild the editor to generate notepad.ico.' }
$versionSource = Join-Path $dist 'SetupVersion.cs'
@"
[assembly: System.Reflection.AssemblyVersion("$($version.Split('-')[0].Split('+')[0]).0")]
[assembly: System.Reflection.AssemblyInformationalVersion("$version")]
"@ | Set-Content -LiteralPath $versionSource -Encoding ascii
$opts = @('/nologo','/target:winexe','/platform:x64','/optimize+','/utf8output',
    "/out:$setup","/win32icon:$($icon.FullName)","/resource:$($icon.FullName),notepad.ico",
    "/resource:$src\Setup.xaml,Setup.xaml","/resource:$exe,notepad-rs.exe",
    "/resource:$repo\LICENSE,LICENSE","/resource:$repo\COMMERCIAL-LICENSE.md,COMMERCIAL-LICENSE.md",
    "/win32manifest:$repo\notepad.manifest",'/r:System.Xaml.dll')
foreach ($lib in 'WindowsBase','PresentationCore','PresentationFramework') {
    $opts += "/r:$net\WPF\$lib.dll"
}
& "$net\csc.exe" @opts "$src\Setup.cs" "$src\Install.cs" $versionSource
if ($LASTEXITCODE) { throw 'Installer build failed.' }
$hash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
"{0}  ({1:N0} bytes)" -f $setup, (Get-Item $setup).Length
"sha256 $hash"
Copy-Item -LiteralPath $exe -Destination (Join-Path $dist 'notepad-rs.exe') -Force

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
