# Exercise the packaged WPF click handlers without opening a desktop window.
# Run in Windows PowerShell so the test uses the same .NET Framework as setup.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$box = $env:LOCALAPPDATA
$id = $env:NOTEPAD_RS_PROFILE
if ($id -notmatch '^setup[0-9a-f]{32}$' -or $box -ne (Join-Path (Split-Path $Setup) $id)) {
    throw 'Expected a fresh installer rehearsal directory.'
}
Add-Type -AssemblyName PresentationFramework
$asm = [Reflection.Assembly]::LoadFrom($Setup)
$type = $asm.GetType('SetupWindow', $true)
$exe = Join-Path $box "Programs\notepad-rs-$id\notepad-rs.exe"
$probe = Join-Path $box 'probe.exe'
# Stand in for the installed editor only after setup has finished copying it.
Add-Type -OutputAssembly $probe -OutputType WindowsApplication -TypeDefinition @'
using System;
using System.IO;
public class LaunchProbe {
    public static void Main(string[] args) {
        string name = args.Length == 0 ? "editor" : String.Join("_", args);
        File.WriteAllText(Path.Combine(Environment.GetEnvironmentVariable("TEMP"),
            "launch-" + Guid.NewGuid().ToString("N")), name);
    }
}
'@
function Invoke-SetupClick($button) {
    $button.RaiseEvent([Windows.RoutedEventArgs]::new([Windows.Controls.Button]::ClickEvent))
}
function Assert-Launch([string]$Expected) {
    $limit = [DateTime]::UtcNow.AddSeconds(10)
    do {
        Start-Sleep -Milliseconds 100
        $calls = @(Get-ChildItem -LiteralPath $box -Filter 'launch-*')
    } while ($Expected -and !$calls.Count -and [DateTime]::UtcNow -lt $limit)
    Start-Sleep -Milliseconds 400
    $calls = @(Get-ChildItem -LiteralPath $box -Filter 'launch-*')
    if ($calls.Count -ne [int][bool]$Expected -or ($Expected -and (Get-Content $calls[0].FullName -Raw) -ne $Expected)) {
        throw "Unexpected process launch. Expected '$Expected'."
    }
    foreach ($call in $calls) { Remove-Item -LiteralPath $call.FullName }
}
foreach ($launch in $false,$true) {
    $ui = [Activator]::CreateInstance($type, [object[]]@($false))
    $window = $type.GetField('window','Instance,NonPublic').GetValue($ui)
    $primary = $window.FindName('Primary')
    if ($primary.Content -ne 'Update or repair') { throw 'Not in maintenance mode' }
    $window.FindName('Launch').IsChecked = $launch
    Invoke-SetupClick $primary
    $timeout = [DateTime]::UtcNow.AddSeconds(30)
    while (!$primary.IsEnabled -and [DateTime]::UtcNow -lt $timeout) {
        $window.Dispatcher.Invoke([action]{}, [Windows.Threading.DispatcherPriority]::Background)
        Start-Sleep -Milliseconds 40
    }
    if ($primary.Content -ne 'Finish' -or $window.FindName('WindowsOptions').Visibility -ne 'Visible') {
        throw $window.FindName('Message').Text
    }
    Copy-Item -LiteralPath $probe -Destination $exe -Force
    if (!$launch) {
        Invoke-SetupClick ($window.FindName('Types'))
        Assert-Launch '--default-apps'
        Invoke-SetupClick ($window.FindName('WindowsNotepad'))
        Assert-Launch '--windows-notepad'
    }
    Invoke-SetupClick $primary
    if ($launch) { Assert-Launch 'editor' } else { Assert-Launch '' }
}
Write-Output 'Repair and Finish exercised with editor launch off and on.'
