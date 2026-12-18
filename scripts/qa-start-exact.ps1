param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Output
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or $env:GITHUB_ACTIONS -cne 'true' -or $env:GITHUB_EVENT_NAME -cne 'push' -or $env:GITHUB_REF -cne 'refs/heads/qa/start-exact-and-owned-lifecycle-062' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or ![Environment]::UserInteractive) {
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


Add-Type -AssemblyName System.Windows.Forms
$tag='NativeShellQa'+[Guid]::NewGuid().ToString('N')
$programs=[Environment]::GetFolderPath([Environment+SpecialFolder]::Programs)
$fixtureRoot=Join-Path $env:RUNNER_TEMP $tag
$fixture=Join-Path $fixtureRoot 'Fixture.exe'
$source=Join-Path $fixtureRoot 'Fixture.cs'
$receipt=Join-Path $fixtureRoot 'launched.txt'
$linkPath=Join-Path $programs ($tag+'.lnk')
$otherLinks=@((Join-Path $programs ('000 Helper '+$tag+'.lnk')), (Join-Path $programs ($tag+' Plus.lnk')))
if (@($otherLinks | Where-Object { Test-Path -LiteralPath $_ }).Count) { throw 'Fixture name collision.' }
$prefs=Join-Path $env:LOCALAPPDATA 'native/Shell/settings.json'
if ((Test-Path -LiteralPath $fixtureRoot) -or (Test-Path -LiteralPath $linkPath) -or (Test-Path -LiteralPath $prefs)) { throw 'Expected a pristine user and unique synthetic fixture.' }
[void](New-Item -ItemType Directory -Path $fixtureRoot)
Set-Content -LiteralPath $source -Encoding Ascii -Value 'using System; using System.IO; class Fixture { [STAThread] static void Main(string[] args) { File.AppendAllText(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "launched.txt"), (args.Length==0 ? "once" : args[0])+"\n"); } }'
$csc=Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
& $csc /nologo /target:winexe "/out:$fixture" $source
if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $fixture -PathType Leaf)) { throw 'Owned local fixture did not build.' }
$ws=New-Object -ComObject WScript.Shell
$lo=$ws.CreateShortcut($linkPath)
$lo.TargetPath=$fixture
$lo.WorkingDirectory=$fixtureRoot
$lo.Save()
foreach ($path in $otherLinks) {
    $alt=$ws.CreateShortcut($path); $alt.TargetPath=$fixture; $alt.Arguments='wrong'; $alt.WorkingDirectory=$fixtureRoot; $alt.Save()
}
function Send-Owned([string]$keys) {
    if ([ShellProbe]::GetForegroundWindow() -ne $panel.Handle -or [ShellProbe]::Pid($panel.Handle) -ne $proc.Id) { throw 'Input target is not the foreground Shell panel.' }
    [Windows.Forms.SendKeys]::SendWait($keys)
    Start-Sleep -Milliseconds 180
}
function Require-Pin([bool]$present) {
    for ($i=0; $i -lt 50; $i++) {
        if (Test-Path -LiteralPath $prefs -PathType Leaf) {
            $pins=@((Get-Content -LiteralPath $prefs -Raw | ConvertFrom-Json).pins)
            if ($present -and $pins.Count -eq 1 -and $pins[0].EndsWith($tag+'.lnk', [StringComparison]::OrdinalIgnoreCase)) { return }
            if (!$present -and $pins.Count -eq 0) { return }
        }
        Start-Sleep -Milliseconds 100
    }
    throw "Pin change not confirmed for the unique app: $present"
}
function Require-Idle {
    if (Test-Path -LiteralPath $receipt) { throw 'Selection or a pin command launched the fixture.' }
    Assert-Explorer
}
$proc=$null
try {
    $proc=Start-Process -FilePath $Exe -ArgumentList '--launcher-only' -PassThru
    $trigger=Wait-OwnedWindow $proc 30 180
    Start-Sleep -Milliseconds 500
    Click-OwnedWindow $trigger $proc
    $panel=Wait-OwnedWindow $proc 390 2600
    Start-Sleep -Seconds 5
    Take-Window $panel '01-clean'
    Send-Owned '^f'
    Send-Owned $tag
    Start-Sleep -Milliseconds 700
    Send-Owned '^p'
    Require-Pin $true
    Require-Idle
    Send-Owned '{ESC}'
    Start-Sleep -Milliseconds 250
    Take-Window $panel '02-one-pin'
    Send-Owned '^f'
    Send-Owned $tag
    Send-Owned '^p'
    Require-Pin $false
    Require-Idle
    Send-Owned '{ESC}'
    Take-Window $panel '03-last-unpinned'
    Send-Owned '^f'
    Send-Owned $tag
    Send-Owned '^p'
    Require-Pin $true
    Require-Idle
    Take-Window $panel '04-exact-query'
    Send-Owned '{ENTER}'
    for ($i=0;$i -lt 70 -and !(Test-Path -LiteralPath $receipt);$i++) { Start-Sleep -Milliseconds 100 }
    Start-Sleep -Milliseconds 500
    if (@(Get-Content -LiteralPath $receipt).Count -ne 1 -or (Get-Content -LiteralPath $receipt -Raw).Trim() -cne 'once') { throw 'Expected exactly one explicit fixture launch.' }
    if ([ShellProbe]::IsWindowVisible($panel.Handle)) { throw 'Expected Start popup to close after successful launch.' }
    Assert-Explorer
    [pscustomobject]@{
        BinarySHA256=(Get-FileHash -LiteralPath $Exe).Hash.ToLowerInvariant(); HostOS=[Environment]::OSVersion.VersionString;
        ExactFixturePinPreservedIdentity=$true; UnpinnedLastItem=$true; NoLaunchOnPinOrEsc=$true; ExplicitEnterLaunches=1; ExactWonAgainstEarlierSubstringAndPrefix=$true; ExplorerPid=$stockPid
    } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Output 'start-exact.json') -Encoding utf8
} finally {
    if ($proc -and !$proc.HasExited) { foreach ($h in [ShellProbe]::Windows($proc.Id)) { [void][ShellProbe]::PostMessageW($h,0x0010,[IntPtr]::Zero,[IntPtr]::Zero) } }
    $lo2=$ws.CreateShortcut($linkPath)
    if ($lo2.TargetPath -ieq $fixture) { Remove-Item -LiteralPath $linkPath }
    foreach ($path in $otherLinks) { if ((Test-Path -LiteralPath $path) -and $ws.CreateShortcut($path).TargetPath -ieq $fixture) { Remove-Item -LiteralPath $path } }
    Assert-Explorer
}
if (!$proc.WaitForExit(6000)) { throw 'Owned Shell launcher did not close.' }
