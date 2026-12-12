# Build an offline documentation bundle from a completed make-setup.ps1 run.
[CmdletBinding()]
param([string]$Tag)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$dist = Join-Path $root 'dist'
$version = (Get-Content -Raw -LiteralPath (Join-Path $dist 'latest.json') | ConvertFrom-Json).version
if (!$Tag) { $Tag = "v$version" }
if ($Tag -cne "v$version" -or $Tag -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?$') {
    throw 'The release tag must match the built version.'
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = Join-Path $dist "notepad-rs-$Tag-x64.zip"
$stage = Join-Path $dist ([guid]::NewGuid().ToString('N') + '.zip')
$archive = [IO.Compression.ZipFile]::Open($stage, 'Create')
function Add-ReleaseEntry([string]$Source, [string]$Name) {
    [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $Source, $Name)
}
try {
    # Setup and the editor are identical. The filename selects the launch mode.
    Add-ReleaseEntry (Join-Path $dist 'notepad-rs-setup.exe') 'notepad-rs.exe'
    foreach ($name in 'README.md','LICENSE','COMMERCIAL-LICENSE.md','CHANGELOG.md','CONTRIBUTING.md','SECURITY.md') {
        Add-ReleaseEntry (Join-Path $root $name) $name
    }
    Add-ReleaseEntry (Join-Path $root 'scripts\replace-notepad.ps1') 'replace-notepad.ps1'
    $docs = git -C $root ls-files -- docs
    if ($LASTEXITCODE -or !$docs) { throw 'Expected the documentation in a Git checkout.' }
    foreach ($name in $docs) {
        $file = Get-Item -LiteralPath (Join-Path $root $name)
        if ($name -in 'docs/ARCHITECTURE.md','docs/WINDOWS.md') {
            $body = [IO.File]::ReadAllText($file.FullName)
            $body = $body.Replace('](../src/', "](https://github.com/phoenixxlabs/rust-notepad/blob/$Tag/src/")
            $body = $body.Replace('](../scripts/replace-notepad.ps1)', '](../replace-notepad.ps1)')
            $writer = [IO.StreamWriter]::new($archive.CreateEntry($name).Open(), [Text.UTF8Encoding]::new($false))
            try { $writer.Write($body) } finally { $writer.Dispose() }
        } else {
            Add-ReleaseEntry $file.FullName $name
        }
    }
} finally {
    $archive.Dispose()
}
Move-Item -LiteralPath $stage -Destination $zip -Force
[IO.File]::WriteAllText("$zip.sha256", (Get-FileHash -LiteralPath $zip).Hash, [Text.Encoding]::ASCII)
Write-Output $zip
