param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Output
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or $env:GITHUB_ACTIONS -cne 'true' -or $env:GITHUB_EVENT_NAME -cne 'push' -or $env:GITHUB_REF -cne 'refs/heads/qa/documents-provider-wire-062' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or ![Environment]::UserInteractive) {
    throw 'Use an isolated Windows runner or explicitly marked disposable VM.'
}
$Exe = (Resolve-Path -LiteralPath $Exe).Path
New-Item -ItemType Directory -Force $Output | Out-Null
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class ShellProbe {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left,Top,Right,Bottom; }
    private delegate bool EnumCallback(IntPtr hwnd, IntPtr param);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumCallback callback, IntPtr param);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern IntPtr GetShellWindow();
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr hwnd, uint flag);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags,uint x,uint y,uint data,UIntPtr extra);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hwnd,uint msg,IntPtr wp,IntPtr lp);
    [StructLayout(LayoutKind.Sequential)] public struct Point {public int X,Y; public Point(int x,int y){X=x;Y=y;}}
    public static uint Pid(IntPtr window) { uint id; GetWindowThreadProcessId(window, out id); return id; }
    public static IntPtr[] Windows(uint id) {
        var found = new List<IntPtr>();
        EnumWindows((h,_)=>{ if(Pid(h)==id && IsWindowVisible(h)) found.Add(h); return true; }, IntPtr.Zero);
        return found.ToArray();
    }
}
'@
[void][ShellProbe]::SetProcessDPIAware()
$stock = [ShellProbe]::GetShellWindow()
if ($stock -eq [IntPtr]::Zero) { throw 'No stock desktop available for a side-by-side smoke.' }
$stockPid = [ShellProbe]::Pid($stock)
if ((Get-Process -Id $stockPid).ProcessName -ne 'explorer') { throw 'Expected an Explorer-owned Windows session.' }

function Wait-OwnedWindow($proc, [int]$minWidth, [int]$maxWidth) {
    for ($i=0; $i -lt 200; $i++) {
        $proc.Refresh()
        if ($proc.HasExited) { throw "Shell exited: $($proc.ExitCode)" }
        foreach ($hwnd in [ShellProbe]::Windows($proc.Id)) {
            $r = New-Object ShellProbe+Rect
            if ([ShellProbe]::GetWindowRect($hwnd,[ref]$r)) {
                $width = $r.Right - $r.Left
                if ($width -ge $minWidth -and $width -le $maxWidth) {
                    return [pscustomobject]@{ Handle=$hwnd; Rect=$r }
                }
            }
        }
        Start-Sleep -Milliseconds 60
    }
    throw "No owned window with width $minWidth..$maxWidth."
}
function Take-Window($window, [string]$name) {
    $b=$window.Rect
    $bitmap=New-Object Drawing.Bitmap ($b.Right-$b.Left),($b.Bottom-$b.Top)
    $graphics=[Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.CopyFromScreen($b.Left,$b.Top,0,0,$bitmap.Size)
        $bitmap.Save((Join-Path $Output "$name.png"),[Drawing.Imaging.ImageFormat]::Png)
    } finally { $graphics.Dispose(); $bitmap.Dispose() }
}
function Click-OwnedWindow($window,$proc) {
    $b=$window.Rect
    $x=[int](($b.Left+$b.Right)/2)
    # Hit the upper stroke of the mark, not the transparent gap between strokes.
    $y=[int]($b.Top+($b.Bottom-$b.Top)*0.42)
    $hit=[ShellProbe]::GetAncestor([ShellProbe]::WindowFromPoint((New-Object ShellProbe+Point $x,$y)),2)
    if ($hit -ne $window.Handle -or [ShellProbe]::Pid($hit) -ne $proc.Id) { throw 'Owned trigger is not clear to click.' }
    [void][ShellProbe]::SetCursorPos($x,$y)
    [ShellProbe]::mouse_event(2,0,0,0,[UIntPtr]::Zero)
    [ShellProbe]::mouse_event(4,0,0,0,[UIntPtr]::Zero)
}
function Assert-Explorer {
    if ([ShellProbe]::GetShellWindow() -ne $stock -or [ShellProbe]::Pid($stock) -ne $stockPid) {
        throw 'Stock Windows shell changed during the side-by-side test.'
    }
}


function Get-WindowsRoutes {
    $subkeys = @(
        'Software\Classes\Folder\shell\open\command',
        'Software\Classes\Folder\shell\explore\command',
        'Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command',
        'Software\Classes\CLSID\{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}\InprocServer32',
        'Software\Classes\CLSID\{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}\InprocServer32'
    )
    $snapshot = foreach ($view in 'Registry64', 'Registry32') {
        $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey('CurrentUser', $view)
        try {
            foreach ($key in $subkeys) {
                $reg = $base.OpenSubKey($key)
                try {
                    # PowerShell 5.1 does not accept a bare if statement as
                    # the value of a hashtable entry. Snapshot the same values.
                    $command = $delegate = $threading = $null
                    if ($null -ne $reg) {
                        $command = $reg.GetValue('', $null, 'DoNotExpandEnvironmentNames')
                        $delegate = $reg.GetValue('DelegateExecute', $null, 'DoNotExpandEnvironmentNames')
                        $threading = $reg.GetValue('ThreadingModel', $null, 'DoNotExpandEnvironmentNames')
                    }
                    [pscustomobject]@{
                        View = $view
                        Key = $key
                        Exists = ($null -ne $reg)
                        Command = $command
                        Delegate = $delegate
                        Threading = $threading
                    }
                } finally { if ($reg) { $reg.Dispose() } }
            }
        } finally { $base.Dispose() }
    }
    $snapshot | ConvertTo-Json -Compress
}


$base = Get-WindowsRoutes
$root = Join-Path $env:LOCALAPPDATA 'Programs\native Path Rebuilt Preview'
$pathExe = Join-Path $root 'current\Path.exe'
$uninstall = Join-Path $root 'Uninstall.exe'
$marker = Join-Path $env:LOCALAPPDATA 'native\components\native.path.path'
$pathArp = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\native.Path.Rebuilt.Preview_is1'
$prefs=Join-Path $env:LOCALAPPDATA 'native\Shell\settings.json'
$docs=[Environment]::GetFolderPath([Environment+SpecialFolder]::MyDocuments)
if (!$docs -or !(Test-Path -LiteralPath $docs -PathType Container)) {throw 'Expected real Documents known folder in the pristine profile.'}
$tag='native-shell-route-'+[Guid]::NewGuid().ToString('N')+'.txt'
$fixture=Join-Path $docs $tag
foreach ($p in @($root,$pathArp,$prefs,$marker,$fixture)) { if (Test-Path -LiteralPath $p) {throw "Non-pristine fixture: $p"} }
Set-Content -LiteralPath $fixture -Encoding ascii -Value fixture
$env:RUSTYFILES_MULTI_INSTANCE='1'
$env:PATH_CONFIG_DIR=Join-Path $env:RUNNER_TEMP 'native-shell-routing-profile'
$env:RUSTYFILES_CONFIG_DIR=$env:PATH_CONFIG_DIR
$shellApp=New-Object -ComObject Shell.Application
$pathSetup=Join-Path $env:RUNNER_TEMP ('verified-path-'+[Guid]::NewGuid()+'.exe')
$proof=[ordered]@{ShellSHA256=(Get-FileHash -LiteralPath $Exe).Hash.ToLowerInvariant(); HostOS=[Environment]::OSVersion.VersionString; ExplorerPid=$stockPid}
function Check-Stock { Assert-Explorer; if ((Get-WindowsRoutes) -cne $base) {throw 'Folder/dialog routes changed'} }
function ExplorerDocs {
    foreach ($win in @($shellApp.Windows())) {
        try {
            if (!$win -or ![IO.Path]::GetFileName($win.FullName).Equals('explorer.exe',[StringComparison]::OrdinalIgnoreCase)) {continue}
            $h=[IntPtr]([Int64]$win.HWND)
            if ($h -eq [IntPtr]::Zero -or $h -eq $stock -or ![ShellProbe]::IsWindowVisible($h)) {continue}
            if ([IO.Path]::GetFullPath($win.Document.Folder.Self.Path).TrimEnd('\') -ieq [IO.Path]::GetFullPath($docs).TrimEnd('\')) { $win }
        } catch { }
    }
}
function Open-OwnedPanel {
    $tr=Wait-OwnedWindow $proc 30 180
    [void][ShellProbe]::SetForegroundWindow($tr.Handle)
    Start-Sleep -Milliseconds 250
    Click-OwnedWindow $tr $proc
    $panel=Wait-OwnedWindow $proc 390 2600
    Start-Sleep -Milliseconds 2000
    if ([ShellProbe]::GetForegroundWindow() -ne $panel.Handle) {throw 'Shell popup is not in the foreground'}
    $panel
}
function Click-Footer($panel,[int]$x) {
    $b=$panel.Rect; $xc=$b.Left+$x; $yc=$b.Bottom-29
    $hit=[ShellProbe]::GetAncestor([ShellProbe]::WindowFromPoint((New-Object ShellProbe+Point $xc,$yc)),2)
    if ($hit -ne $panel.Handle -or [ShellProbe]::Pid($hit) -ne $proc.Id) {throw 'Refusing click outside the exact Shell popup'}
    [void][ShellProbe]::SetCursorPos($xc,$yc)
    [ShellProbe]::mouse_event(2,0,0,0,[UIntPtr]::Zero); [ShellProbe]::mouse_event(4,0,0,0,[UIntPtr]::Zero)
}
function Expect-Explorer([string]$stage) {
    if (@(ExplorerDocs).Count) {throw "Already an Explorer Documents window before $stage"}
    $panel=Open-OwnedPanel
    Take-Window $panel $stage
    Click-Footer $panel 65
    $wins=@()
    for ($i=0;$i -lt 100;$i++) {$wins=@(ExplorerDocs); if ($wins.Count -gt 0){break}; Start-Sleep -Milliseconds 100}
    if ($wins.Count -ne 1 -or [ShellProbe]::IsWindowVisible($panel.Handle)) {throw "Expected exactly one Explorer Documents window and closed Shell popup in $stage, found $($wins.Count)"}
    $h=[IntPtr]([Int64]$wins[0].HWND)
    if ($h -eq $stock -or (Get-Process -Id ([ShellProbe]::Pid($h))).ProcessName -cne 'explorer') {throw 'Wrong Explorer identity'}
    if (@(Get-Process -Name Path -ErrorAction SilentlyContinue | Where-Object Path -ieq $pathExe).Count) {throw 'Path also launched during fallback.'}
    $wins[0].Quit()
    for($i=0;$i -lt 60 -and @(ExplorerDocs).Count;$i++) {Start-Sleep -Milliseconds 100}
    if (@(ExplorerDocs).Count) {throw 'Owned fixture Explorer Documents window did not close'}
    Check-Stock
    $proof[$stage]='Explorer opened the exact Documents known folder'
    Save-Proof
}
function Install-VerifiedPath {
    $i=Start-Process -FilePath $pathSetup -ArgumentList '/silent' -PassThru
    if (!$i.WaitForExit(45000) -or $i.ExitCode -ne 0 -or (Get-ItemProperty -LiteralPath $pathArp).DisplayVersion -cne '0.3.72' -or !(Test-Path -LiteralPath $pathExe -PathType Leaf)) {throw 'Verified Path 0.3.72 install failed'}
    Check-Stock
}
function Save-Proof { $proof | ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $Output 'actual-routing.json'); $proof | ConvertTo-Json -Compress | Write-Host }
function Remove-VerifiedPath {
    if (!(Test-Path -LiteralPath $uninstall -PathType Leaf)) {return}
    if ((Get-ItemProperty -LiteralPath $pathArp).DisplayVersion -cne '0.3.72') {throw 'Unexpected installed Path version'}
    $u=Start-Process -FilePath $uninstall -ArgumentList '/silent' -PassThru
    if (!$u.WaitForExit(20000) -or $u.ExitCode -ne 0) {throw 'Verified fixture uninstall failed'}
    if ((Test-Path -LiteralPath $pathExe) -or (Test-Path -LiteralPath $pathArp)) {throw 'Path fixture was not removed'}
    Check-Stock
}
$proc=$null
$pathProc=$null
try {
    $proc=Start-Process -FilePath $Exe -ArgumentList '--launcher-only' -PassThru
    Expect-Explorer '01-absent'
    Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/native-rs/path/releases/download/v0.3.72/Path-Rebuilt-Preview-Setup-0.3.72.exe' -OutFile $pathSetup
    if ((Get-FileHash -LiteralPath $pathSetup -Algorithm SHA256).Hash -ine 'bdd295adab2d2acebcce05e1d7655b0455e60ba69df5150e0c7a6501e6990e5b') {throw 'Path fixture hash mismatch'}
    Install-VerifiedPath
    Expect-Explorer '02-installed-default'
    $panel=Open-OwnedPanel
    Click-Footer $panel 174
    $chosen=$false
    for ($i=0;$i -lt 60;$i++){if ((Test-Path -LiteralPath $prefs) -and (Get-Content -LiteralPath $prefs -Raw|ConvertFrom-Json).use_path -eq $true) {$chosen=$true;break}; Start-Sleep -Milliseconds 100}
    if (!$chosen -or [ShellProbe]::GetForegroundWindow() -ne $panel.Handle) {throw 'Shell Path preference was not set by clicking its own toggle'}
    Take-Window $panel '03-path-chosen'
    # Verify an explicit off actually persists, rather than treating clean-profile default as a toggle test.
    Click-Footer $panel 174
    $off=$false
    for ($i=0;$i -lt 60;$i++){if ((Get-Content -LiteralPath $prefs -Raw|ConvertFrom-Json).use_path -eq $false) {$off=$true;break}; Start-Sleep -Milliseconds 100}
    if (!$off -or [ShellProbe]::GetForegroundWindow() -ne $panel.Handle) {throw 'Could not turn Path back off'}
    Add-Type -AssemblyName System.Windows.Forms
    [System.Windows.Forms.SendKeys]::SendWait('{ESC}')
    Start-Sleep -Milliseconds 500
    Expect-Explorer '03-explicitly-disabled'
    $panel=Open-OwnedPanel
    Click-Footer $panel 174
    $chosen=$false
    for ($i=0;$i -lt 60;$i++){if ((Get-Content -LiteralPath $prefs -Raw|ConvertFrom-Json).use_path -eq $true) {$chosen=$true;break}; Start-Sleep -Milliseconds 100}
    if (!$chosen -or [ShellProbe]::GetForegroundWindow() -ne $panel.Handle) {throw 'Could not re-enable Path provider'}
    [System.Windows.Forms.SendKeys]::SendWait('{ESC}')
    for ($i=0;$i -lt 100 -and [ShellProbe]::IsWindowVisible($panel.Handle);$i++){ Start-Sleep -Milliseconds 100 }
    if ([ShellProbe]::IsWindowVisible($panel.Handle)) {throw 'Owned Shell popup remains open'}
    Remove-VerifiedPath
    if ((Get-Content -LiteralPath $prefs -Raw|ConvertFrom-Json).use_path -ne $true) {throw 'Uninstall changed preferred provider'}
    Expect-Explorer '04-preferred-but-uninstalled'
    Install-VerifiedPath
    $panel=Open-OwnedPanel
    Take-Window $panel '05-preferred-reinstalled'
    Click-Footer $panel 65
    for ($i=0;$i -lt 120;$i++) {
        $p=@(Get-Process -Name Path -ErrorAction SilentlyContinue | Where-Object Path -ieq $pathExe)
        if ($p.Count -gt 1) {throw 'More than one full Path instance'}
        if ($p.Count -eq 1) {$p[0].Refresh(); if($p[0].MainWindowHandle -ne [IntPtr]::Zero){$pathProc=$p[0];break}}
        Start-Sleep -Milliseconds 100
    }
    if (!$pathProc -or [ShellProbe]::IsWindowVisible($panel.Handle) -or @(ExplorerDocs).Count) {throw 'Single foreground Path window not confirmed'}
    $w=Get-CimInstance Win32_Process -Filter ('ProcessId='+$pathProc.Id)
    if ($w.ExecutablePath -ine $pathExe -or $w.CommandLine.IndexOf($docs,[StringComparison]::OrdinalIgnoreCase) -lt 0) {throw 'Path did not receive the Documents path'}
    $proof['05-selected']='Exact installed Path.exe and Documents argument, real window, no second Explorer folder window'
    Save-Proof
    Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes,WindowsBase
    $rootEl=[Windows.Automation.AutomationElement]::FromHandle($pathProc.MainWindowHandle)
    $nameTest=[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty,$tag)
    $visible=$false
    for($i=0;$i -lt 25;$i++) {
        $el=$rootEl.FindFirst([Windows.Automation.TreeScope]::Descendants,$nameTest)
        if ($el -and !$el.Current.IsOffscreen) {$visible=$true;break}
        Start-Sleep -Milliseconds 150
    }
    $proof['PathDisplayedUniqueDocument']=$visible
    Save-Proof
    # Path intentionally stays resident after closing its last folder. Do not equate window close with process exit.
    $pathH=$pathProc.MainWindowHandle
    $pathBounds=New-Object 'ShellProbe+Rect'
    if ([ShellProbe]::GetWindowRect($pathH,[ref]$pathBounds)) {Take-Window ([pscustomobject]@{Handle=$pathH;Rect=$pathBounds}) '06-path-documents'}
    Check-Stock
    $proof['StockDesktopAndRoutesUnchanged']=$true
    $proof | ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $Output 'actual-routing.json')
    $proof | ConvertTo-Json
} finally {
    if ($proc -and !$proc.HasExited) {foreach($h in [ShellProbe]::Windows($proc.Id)){[void][ShellProbe]::PostMessageW($h,0x0010,[IntPtr]::Zero,[IntPtr]::Zero)}}
    if ($pathProc -and !$pathProc.HasExited -and $pathProc.Path -ieq $pathExe) {[void]$pathProc.CloseMainWindow(); [void]$pathProc.WaitForExit(6000)}
    if (!(Get-Process -Name Path -ErrorAction SilentlyContinue | Where-Object Path -ieq $pathExe)) {Remove-VerifiedPath}
    if (Test-Path -LiteralPath $fixture -PathType Leaf){Remove-Item -LiteralPath $fixture}
    if (Test-Path -LiteralPath $pathSetup -PathType Leaf){Remove-Item -LiteralPath $pathSetup}
    Check-Stock
}
