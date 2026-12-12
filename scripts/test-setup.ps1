# Run only against a new isolated Notepad rehearsal profile.
$ErrorActionPreference = 'Stop'
$dist = Join-Path (Split-Path $PSScriptRoot) 'dist'
$setup = Join-Path $dist 'notepad-rs-setup.exe'
$hash = (Get-FileHash (Join-Path $dist 'notepad-rs.exe')).Hash
$id = 'setup' + [guid]::NewGuid().ToString('N')
$box = Join-Path $dist $id
$name = "notepad-rs-$id"
$exe = Join-Path $box "Programs\$name\notepad-rs.exe"
$link = Join-Path $box "Microsoft\Windows\Start Menu\Programs\$name.lnk"
$key = "HKCU:\Software\$name"
$old = $env:LOCALAPPDATA, $env:APPDATA, $env:NOTEPAD_RS_PROFILE, $env:TEMP, $env:TMP
function Invoke-SetupTest([string]$Options, [int]$Expected = 0) {
    $process = Start-Process -FilePath $setup -ArgumentList $Options -WindowStyle Hidden -PassThru -Wait
    if ($process.ExitCode -ne $Expected) { throw "$Options returned $($process.ExitCode)" }
}
New-Item -ItemType Directory -Path $box | Out-Null
try {
    $env:LOCALAPPDATA = $env:APPDATA = $env:TEMP = $env:TMP = $box
    $env:NOTEPAD_RS_PROFILE = $id
    $note = Join-Path $box "$name\session\sample.nrs"
    New-Item -ItemType File -Path $note -Force -Value 'keep' | Out-Null
    Invoke-SetupTest ('--preview "{0}\install.png"' -f $box)
    Invoke-SetupTest '--quiet --invalid' 2
    Invoke-SetupTest '--install --quiet'
    if (!(Test-Path $link) -or !(Test-Path $key)) { throw 'Missing shortcut or registration' }
    if ((Get-FileHash $exe).Hash -ne $hash) { throw 'Install mismatch' }
    Invoke-SetupTest ('--preview "{0}\manage.png"' -f $box)
    & powershell.exe -NoProfile -NonInteractive -STA -File "$PSScriptRoot\test-setup-window.ps1" -Setup $setup
    if ($LASTEXITCODE) { throw 'Setup window test failed' }
    Set-Content -LiteralPath $exe -Value 'repair'
    Invoke-SetupTest '--quiet'
    if ((Get-FileHash $exe).Hash -ne $hash) { throw 'Repair mismatch' }
    Invoke-SetupTest '--uninstall --quiet'
    if ((Test-Path $exe) -or (Test-Path $link)) { throw 'Removal incomplete' }
    if ((Get-Content $note -Raw) -ne 'keep') { throw 'Session changed' }
    Write-Output 'Setup preview, installation, repair, removal and note preservation succeeded.'
} finally {
    $env:LOCALAPPDATA, $env:APPDATA, $env:NOTEPAD_RS_PROFILE, $env:TEMP, $env:TMP = $old
    $resolved = (Resolve-Path -LiteralPath $box).Path
    if ($id -match '^setup[0-9a-f]{32}$' -and $resolved -eq (Join-Path $dist $id)) {
        if (Test-Path -LiteralPath $key) { Remove-Item -LiteralPath $key -Recurse -Force }
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
