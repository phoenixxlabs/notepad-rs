# Make notepad-rs the system Notepad (and undo it with -Undo).
#
#  * IFEO redirect: every launch of notepad.exe (the classic stub *and* the
#    Store app's Notepad.exe, which .txt files open with) starts notepad-rs
#    instead. Needs admin (HKLM) - the script re-launches itself elevated.
#  * Per-user "Open with" registration for text files (no admin).
#
# The installed exe is deliberately NOT called notepad.exe, or the redirect
# would loop. Escape hatch: run this script with -Undo.
param([switch]$Undo, [switch]$Elevated)
$ErrorActionPreference = "Stop"

$exe  = Join-Path $env:LOCALAPPDATA "Programs\notepad-rs\notepad-rs.exe"
$ifeo = "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\notepad.exe"
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

if (-not $isAdmin) {
    # per-user part first, then elevate for the machine-wide redirect
    $cls = "HKCU:\Software\Classes"
    # Win+R resolves "notepad" through App Paths before PATH; the Store app
    # registers a per-user entry pointing at its packaged exe (which IFEO
    # can't intercept). Point it at notepad-rs, keeping the original.
    $ap = "HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\notepad.exe"
    $bak = "HKCU:\Software\notepad-rs\AppPathsBackup"
    if ($Undo) {
        if (Test-Path $bak) {
            $o = Get-ItemProperty $bak
            New-Item $ap -Force | Out-Null
            Set-ItemProperty $ap -Name "(default)" -Value $o.Default
            if ($o.Path) { Set-ItemProperty $ap -Name "Path" -Value $o.Path }
            Remove-Item $bak -Force
        }
    } else {
        if ((Test-Path $ap) -and -not (Test-Path $bak)) {
            $o = Get-ItemProperty $ap
            New-Item $bak -Force | Out-Null
            Set-ItemProperty $bak -Name "Default" -Value $o.'(default)'
            if ($o.Path) { Set-ItemProperty $bak -Name "Path" -Value $o.Path }
        }
        New-Item $ap -Force | Out-Null
        Set-ItemProperty $ap -Name "(default)" -Value $exe
        Set-ItemProperty $ap -Name "Path" -Value (Split-Path $exe)
    }
    if ($Undo) {
        Remove-Item "$cls\Applications\notepad-rs.exe" -Recurse -Force -ErrorAction SilentlyContinue
        Remove-Item "$cls\NotepadRs.Text" -Recurse -Force -ErrorAction SilentlyContinue
        foreach ($ext in ".txt", ".log", ".ini", ".md") {
            Remove-ItemProperty "$cls\$ext\OpenWithProgids" -Name "NotepadRs.Text" -ErrorAction SilentlyContinue
        }
    } else {
        if (-not (Test-Path $exe)) { throw "notepad-rs is not installed at $exe" }
        $cmd = "`"$exe`" `"%1`""
        New-Item "$cls\Applications\notepad-rs.exe\shell\open\command" -Force | Out-Null
        Set-ItemProperty "$cls\Applications\notepad-rs.exe\shell\open\command" -Name "(default)" -Value $cmd
        Set-ItemProperty "$cls\Applications\notepad-rs.exe" -Name "FriendlyAppName" -Value "Notepad (Rust)"
        New-Item "$cls\Applications\notepad-rs.exe\SupportedTypes" -Force | Out-Null
        New-Item "$cls\NotepadRs.Text\shell\open\command" -Force | Out-Null
        Set-ItemProperty "$cls\NotepadRs.Text" -Name "(default)" -Value "Text Document"
        Set-ItemProperty "$cls\NotepadRs.Text\shell\open\command" -Name "(default)" -Value $cmd
        New-Item "$cls\NotepadRs.Text\DefaultIcon" -Force | Out-Null
        Set-ItemProperty "$cls\NotepadRs.Text\DefaultIcon" -Name "(default)" -Value "`"$exe`",0"
        foreach ($ext in ".txt", ".log", ".ini", ".md") {
            New-ItemProperty "$cls\Applications\notepad-rs.exe\SupportedTypes" -Name $ext -Value "" -PropertyType String -Force | Out-Null
            New-Item "$cls\$ext\OpenWithProgids" -Force | Out-Null
            New-ItemProperty "$cls\$ext\OpenWithProgids" -Name "NotepadRs.Text" -Value ([byte[]]@()) -PropertyType None -Force | Out-Null
        }
    }
    $args2 = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"", "-Elevated")
    if ($Undo) { $args2 += "-Undo" }
    $p = Start-Process powershell -Verb RunAs -ArgumentList $args2 -WindowStyle Hidden -PassThru -Wait
    "elevated step exit code: $($p.ExitCode)"
    exit $p.ExitCode
}

# --- elevated part: the IFEO redirect
if ($Undo) {
    if (Test-Path $ifeo) { Remove-ItemProperty $ifeo -Name "Debugger" -ErrorAction SilentlyContinue }
} else {
    if (-not (Test-Path $exe)) { exit 2 }
    New-Item $ifeo -Force | Out-Null
    Set-ItemProperty $ifeo -Name "Debugger" -Value "`"$exe`""
}
exit 0
