param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Output
)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -and !$env:SHELL_TEST_DISPOSABLE_VM) {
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

$clock=[Diagnostics.Stopwatch]::StartNew()
$proc=Start-Process -FilePath $Exe -ArgumentList '--launcher-only' -PassThru
try {
    $trigger=Wait-OwnedWindow $proc 30 180
    $triggerTime=$clock.ElapsedMilliseconds
    Start-Sleep -Milliseconds 400
    Take-Window $trigger 'trigger'
    $proc.Refresh(); $cpu0=$proc.CPU; $idle=[Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds 6
    $proc.Refresh()
    $idleOneCore=100.0*($proc.CPU-$cpu0)/$idle.Elapsed.TotalSeconds
    $idleMb=[math]::Round($proc.WorkingSet64/1MB,1)
    $idlePrivate=[math]::Round($proc.PrivateMemorySize64/1MB,1)
    $clock.Restart()
    Click-OwnedWindow $trigger $proc
    $start=Wait-OwnedWindow $proc 390 2600
    $startTime=$clock.ElapsedMilliseconds
    Start-Sleep -Seconds 2
    Take-Window $start 'start'
    $proc.Refresh(); $panelCpu0=$proc.CPU; $panelIdle=[Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds 6
    $proc.Refresh()
    $panelIdleOneCore=100.0*($proc.CPU-$panelCpu0)/$panelIdle.Elapsed.TotalSeconds
    Assert-Explorer
    [pscustomobject]@{
        BinarySHA256=(Get-FileHash -LiteralPath $Exe -Algorithm SHA256).Hash
        TriggerWindowMs=$triggerTime
        StartWindowAfterClickMs=$startTime
        WorkingSetMiBIdle=$idleMb
        PrivateBytesMiBIdle=$idlePrivate
        IdleCpuPercentOfOneCore=[math]::Round($idleOneCore,2)
        OpenPanelWorkingSetMiB=[math]::Round($proc.WorkingSet64/1MB,1)
        OpenPanelPrivateMiB=[math]::Round($proc.PrivateMemorySize64/1MB,1)
        OpenPanelCpuPercentOfOneCore=[math]::Round($panelIdleOneCore,2)
        HostOS=[Environment]::OSVersion.VersionString
        ExplorerPid=$stockPid
    } | ConvertTo-Json | Set-Content (Join-Path $Output 'metrics.json')
} finally {
    # Ask only this test process's windows to close. Never kill Explorer nor an
    # arbitrary process, and don't alter any Windows setting or application.
    if (!$proc.HasExited) {
        foreach ($hwnd in [ShellProbe]::Windows($proc.Id)) {
            [void][ShellProbe]::PostMessageW($hwnd,0x0010,[IntPtr]::Zero,[IntPtr]::Zero)
        }
    }
    Assert-Explorer
}
if (!$proc.WaitForExit(6000)) { throw 'Shell did not exit after its windows closed.' }
