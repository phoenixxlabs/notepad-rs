# Run in a fresh Windows PowerShell process after scripts/make-setup.ps1.
# Only the newly created portable profile receives input or window commands.
$tested = Join-Path $PSScriptRoot '..\target\x86_64-win7-windows-msvc\release\notepad-rs.exe'
$ErrorActionPreference='Stop'
if (!(Test-Path -LiteralPath $tested)) { throw 'Build the release first' }
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class EditorProbe {
[DllImport("user32.dll")] public static extern bool EnableWindow(IntPtr h, bool enabled);
[DllImport("user32.dll",CharSet=CharSet.Unicode,EntryPoint="SendMessageW")] static extern IntPtr ReadMessage(IntPtr h,int m,int w,System.Text.StringBuilder buf);
public static string Text(IntPtr edit) {
 var buffer=new System.Text.StringBuilder(1024);
 ReadMessage(edit,13,1024,buffer);
 return buffer.ToString();
}
public static IntPtr Edit(IntPtr h) {return FindWindowEx(h,IntPtr.Zero,"Edit",null);}
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h,IntPtr a,int x,int y,int w,int ht,uint flags);
[DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr p, IntPtr after, string cls, string name);
[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h,out uint id);
[DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern IntPtr SendMessage(IntPtr h,int m,int w,int l);
public static IntPtr Window(int pid) {IntPtr h=IntPtr.Zero;uint id;while((h=FindWindowEx(IntPtr.Zero,h,"NotepadRs",null))!=IntPtr.Zero){GetWindowThreadProcessId(h,out id); if(id==pid)return h;}return IntPtr.Zero;}
public static bool Has(IntPtr h,string cls) {return FindWindowEx(h,IntPtr.Zero,cls,null)!=IntPtr.Zero;}
}
'@
$root=Join-Path $env:TEMP ("NotepadProbe-"+[guid]::NewGuid())
New-Item -ItemType Directory -Path $root | Out-Null
$binary=Join-Path $root 'notepad-rs.exe'
Copy-Item -LiteralPath $tested -Destination $binary
New-Item -ItemType File -Path "$root\notepad-rs.portable" | Out-Null
$p=Start-Process -FilePath $binary -WorkingDirectory $root -WindowStyle Hidden -PassThru
[void]$p.WaitForInputIdle(8000)
Start-Sleep -Milliseconds 400
$h=[EditorProbe]::Window($p.Id)
if(!$h.ToInt64()){throw 'No test window'}
function Assert-SessionText($stage) {
 $files=Get-ChildItem -Path $root -Filter '*.nrs' -Recurse
 "Saved tabs: $($files.Count)"
 if($files.Count -ne 16){throw 'Expected 16 test files'}
 $notes = foreach ($file in $files) {
    $bytes = [IO.File]::ReadAllBytes($file.FullName)
    if (($bytes[6] -band 3) -ne 3) { throw 'Missing unsaved text' }
    $start = 32 + 2 * [BitConverter]::ToUInt32($bytes,28)
    [Text.Encoding]::Unicode.GetString($bytes,$start+4,2*[BitConverter]::ToUInt32($bytes,$start))
 }
 if (@($notes | Where-Object { $_ -ceq 'small note' }).Count -ne 15 -or
     $notes -cnotcontains "package testing.core;`r`npublic class main extends JavaPlugin {}") {throw "Unexpected text $stage (lengths $($notes.Length), Java $(@($notes | Where-Object { $_.StartsWith('package') }).Length) matches)"}
}
function Measure-EditorStage($label) {
 $p.Refresh()
 $find = [EditorProbe]::Has($h,'NpFindBar')
 $hasHome = [EditorProbe]::Has($h,'NpHome')
 if ($label -eq 'Controls' -and (!$find -or !$hasHome)) { throw 'Missing controls' }
 if ($label -eq 'Blank' -and ($find -or $hasHome)) { throw 'Controls created during startup' }
 $c=Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$($p.Id)"
 [PSCustomObject]@{Stage=$label;CommitKiB=$p.PrivateMemorySize64/1024;ResidentKiB=$p.WorkingSet64/1024;PrivateResidentKiB=$c.WorkingSetPrivate/1024;Threads=$p.Threads.Count;Find=$find;Home=$hasHome}
}
try {
 # Keep desktop keystrokes away from this test window.
 [void][EditorProbe]::EnableWindow($h,$false)
 # SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW
 [void][EditorProbe]::SetWindowPos($h,[IntPtr]::Zero,-8000,-8000,980,700,84)
 Start-Sleep -Milliseconds 3700
 Measure-EditorStage Blank
 $edit=[EditorProbe]::Edit($h)
 if ($edit -eq [IntPtr]::Zero){throw 'Missing editor'}
 foreach ($ch in ("package testing.core;`rpublic class main extends JavaPlugin {}").ToCharArray()){[void][EditorProbe]::SendMessage($edit,258,[int]$ch,1)}
 Start-Sleep -Milliseconds 1800
 Measure-EditorStage Java
 if ([EditorProbe]::Text($edit) -cne "package testing.core;`r`npublic class main extends JavaPlugin {}") {throw 'Unexpected live Java text'}
 $files=Get-ChildItem -Path $root -Filter '*.nrs' -Recurse
 if(!($files | Where-Object {$_.Length -gt 110})){throw 'Missing snapshot'}
 foreach ($i in 1..15){
 [void][EditorProbe]::SendMessage($h,273,100,0)
 foreach($ch in 'small note'.ToCharArray()){[void][EditorProbe]::SendMessage($edit,258,[int]$ch,1)}
 }
 Start-Sleep -Milliseconds 1600
 Measure-EditorStage Notes
 # Find next, Replace, Escape and two Home toggles
 foreach($id in 206,208,502,404,404){ [void][EditorProbe]::SendMessage($h,273,$id,0) }
 Measure-EditorStage Controls
 Assert-SessionText "before close"
}finally{[void][EditorProbe]::SendMessage($h,16,0,0); if(!$p.WaitForExit(5000)){throw 'Test close pending'}}

Assert-SessionText "at close"
$p=Start-Process -FilePath $binary -WorkingDirectory $root -WindowStyle Hidden -PassThru
[void]$p.WaitForInputIdle(8000)
Start-Sleep -Milliseconds 500
$h=[EditorProbe]::Window($p.Id)
if(!$h.ToInt64()){throw 'No reopened test window'}
try {
 # Keep desktop keystrokes away from this test window.
 [void][EditorProbe]::EnableWindow($h,$false)
 # SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW
 [void][EditorProbe]::SetWindowPos($h,[IntPtr]::Zero,-8000,-8000,980,700,84)
 Start-Sleep -Milliseconds 3600
 Measure-EditorStage Reopened
 Assert-SessionText "after reopen"
}finally{[void][EditorProbe]::SendMessage($h,16,0,0); if(!$p.WaitForExit(5000)){throw 'Test close pending'}}

# Only remove this run's disposable directory after both processes have exited.
$resolved = (Resolve-Path -LiteralPath $root).Path
if ($p.HasExited -and $resolved -eq $root -and
    (Split-Path -Parent $resolved) -eq [IO.Path]::GetFullPath($env:TEMP).TrimEnd('\') -and
    (Split-Path -Leaf $resolved) -match '^NotepadProbe-[0-9a-f-]{36}$') {
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
