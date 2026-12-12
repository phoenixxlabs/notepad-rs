# Run from a clean main checkout. Without -Publish this only checks readiness.
[CmdletBinding()]
param(
    [switch]$Publish,
    [string]$Publisher = (Join-Path $env:LOCALAPPDATA 'notepad-rs\release\publish-cdn.ps1')
)
$ErrorActionPreference = 'Stop'
$repo = 'phoenixxlabs/notepad-rs'
$remote = "https://github.com/$repo.git"
$cdn = 'https://cdn.phoenixxlabs.com/notepad-rs'
function Invoke-Checked([string]$Command, [string[]]$Arguments) {
    $result = & $Command @Arguments
    if ($LASTEXITCODE) { throw "$Command failed ($LASTEXITCODE)" }
    $result
}
function Get-RemoteRef([string]$Ref) {
    $line = Invoke-Checked git @('ls-remote', '--refs', $remote, $Ref)
    if ($line) { ($line -split '\s+')[0] }
}
function Read-Api([string]$Path) {
    Invoke-Checked gh @('api', "repos/$repo/$Path") | ConvertFrom-Json
}
function Assert-Main {
    if ((Get-RemoteRef 'refs/heads/main') -cne $sha) { throw 'Local HEAD must match GitHub main.' }
}
Push-Location (Split-Path $PSScriptRoot)
try {
    $sha = Invoke-Checked git @('rev-parse','HEAD')
    if ((Invoke-Checked git @('branch','--show-current')) -cne 'main' -or
        (Invoke-Checked git @('status','--porcelain'))) { throw 'Start with a clean main checkout.' }
    Assert-Main
    $metadata = Invoke-Checked cargo @('metadata','--no-deps','--locked','--format-version','1') | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -eq 'notepad-rs').version
    if ($version -cnotmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') { throw 'Unexpected Cargo version.' }
    $tag = "v$version"
    $ref = "refs/tags/$tag"
    $existing = Get-RemoteRef $ref
    if ($existing -and $existing -cne $sha) { throw 'Version already used. Bump Cargo.toml and Cargo.lock.' }
    $ci = Read-Api "actions/workflows/ci.yml/runs?branch=main&event=push&head_sha=$sha"
    $run = $ci.workflow_runs | Select-Object -First 1
    if ($run.head_sha -cne $sha -or $run.conclusion -ne 'success') { throw 'Wait for CI on this exact main commit to pass.' }
    Write-Host "$tag from $sha"
    if (!$Publish) { Write-Host 'Readiness check only. No tag or upload.'; return }
    if (!(Test-Path -LiteralPath $Publisher -PathType Leaf)) { throw 'Configure a local CDN publisher first.' }
    $publisherPath = (Resolve-Path -LiteralPath $Publisher).Path
    if (!$existing) {
        Invoke-Checked git @('-c','push.followTags=false','push',$remote,"${sha}:$ref")
    }
    if ((Get-RemoteRef $ref) -cne $sha) { throw 'Release tag mismatch.' }
    $deadline = (Get-Date).AddMinutes(30)
    do {
        $runs = Read-Api "actions/workflows/release.yml/runs?head_sha=$sha&event=push"
        $build = $runs.workflow_runs | Where-Object { $_.head_branch -ceq $tag } | Select-Object -First 1
        if ($build.status -eq 'completed') {
            if ($build.conclusion -ne 'success') { throw "Check $($build.html_url) before retrying." }
            break
        }
        if ((Get-Date) -gt $deadline) { throw 'Release timed out. Check GitHub Actions and retry.' }
        Start-Sleep -Seconds 15
    } while ($true)
    $release = Read-Api "releases/tags/$tag"
    if ($release.draft -or $release.tag_name -cne $tag) { throw 'Release is not published.' }
    $dir = (New-Item -ItemType Directory -Path "dist\verified-$tag-$([guid]::NewGuid().ToString('N'))" -Force).FullName
    Invoke-Checked gh @('release','download',$tag,'--repo',$repo,'--dir',$dir,'--pattern','notepad-rs-setup.exe','--pattern','latest.json')
    foreach ($name in 'latest.json','notepad-rs-setup.exe') {
        $asset = $release.assets | Where-Object name -eq $name
        $hash = (Get-FileHash -LiteralPath (Join-Path $dir $name) -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($asset.digest -cne "sha256:$hash") { throw "Unexpected release digest for $name" }
    }
    $manifest = Get-Content (Join-Path $dir 'latest.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $url = "$cdn/$version/notepad-rs-setup.exe"
    if ($manifest.version -cne $version -or $manifest.url -cne $url) { throw 'Incorrect update manifest.' }
    Assert-Main
    if ((Get-RemoteRef $ref) -cne $sha) { throw 'Tag moved during packaging.' }
    & $publisherPath -Directory $dir -Version $version -Sha256 $hash
    if ($LASTEXITCODE) { throw 'Publisher failed.' }
    foreach ($feed in "$cdn/latest.json",'https://phoenixxlabs.com/latest.json') {
        $live = Invoke-RestMethod -Uri $feed -MaximumRedirection 0 -TimeoutSec 30 -Headers @{'Cache-Control'='no-cache'}
        if ($live.version -cne $version -or $live.url -cne $url) { throw "Unexpected live version at $feed" }
    }
    $copy = Join-Path $dir 'cdn.bin'
    Invoke-WebRequest -Uri $url -UseBasicParsing -MaximumRedirection 0 -TimeoutSec 90 -OutFile $copy
    if ((Get-FileHash $copy).Hash -ne $hash) { throw 'CDN installer digest mismatch.' }
    Write-Host "Verified $tag on GitHub, the CDN and the fallback. Installer SHA256 $hash"
} finally { Pop-Location }
