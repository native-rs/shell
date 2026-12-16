param([string]$Baseline,[string]$Candidate,[string]$Shell)
$ErrorActionPreference='Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or
    $env:GITHUB_REF -cnotin @('refs/heads/qa/shell-setup-desktop-mark','refs/heads/qa/shell-setup-desktop-input')) { throw 'Disposable hosted Shell only' }
$baseline=(Resolve-Path $Baseline).Path
$candidate=(Resolve-Path $Candidate).Path
$shell=(Resolve-Path $Shell).Path
if ((Get-FileHash $baseline).Hash -ine '2a0283861c95badc1ba7d92d8f134afc6272521c3b3c73f2fd8f10ff31d81ebc') {
    throw 'Baseline must be the published Shell setup'
}
$out=(New-Item evidence -Type Directory -Force).FullName
$box=Join-Path $env:LOCALAPPDATA 'Programs/native/Shell'
$arp='HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\native.Shell_is1'
$marker=Join-Path $env:LOCALAPPDATA 'native/components/native.shell.path'
if ((Test-Path $box) -or (Test-Path $arp) -or (Test-Path $marker)) { throw 'Non-pristine Shell fixture' }
Add-Type -AssemblyName System.Drawing,System.Windows.Forms,UIAutomationClient,UIAutomationTypes
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ShellSetupQa {
  [StructLayout(LayoutKind.Sequential)] public struct Rect { public int L,T,R,B; }
  [StructLayout(LayoutKind.Sequential)] public struct Point { public int X,Y; }
  [StructLayout(LayoutKind.Sequential)] public struct ThreadGui {
    public uint size, flags; public IntPtr active, focus, capture, menu, moveSize, caret;
    public Rect caretRect;
  }
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetShellWindow();
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr h,int id);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h,out Rect r);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h,out Rect r);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h,ref Point p);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags,uint x,uint y,uint data,UIntPtr info);
  [DllImport("user32.dll")] public static extern bool GetGUIThreadInfo(uint tid,ref ThreadGui info);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h,out uint pid);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr h,uint msg,UIntPtr wp,IntPtr lp);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h,uint attr,out int value,int sz);
  public static IntPtr Focus(IntPtr h, uint owner) {
      uint pid; uint tid=GetWindowThreadProcessId(h,out pid);
      if (pid != owner) throw new InvalidOperationException("Wizard ownership changed");
      var info = new ThreadGui { size=(uint)Marshal.SizeOf(typeof(ThreadGui)) };
      return GetGUIThreadInfo(tid,ref info) ? info.focus : IntPtr.Zero;
  }
}
'@
[void][ShellSetupQa]::SetProcessDPIAware()
$osShell=[ShellSetupQa]::GetShellWindow()
if ($osShell -eq [IntPtr]::Zero) { throw 'Missing Windows Explorer desktop' }
$wsh=New-Object -ComObject WScript.Shell
function Wait-For([scriptblock]$Test,[string]$Why) {
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do { if (& $Test) { return }; Start-Sleep -Milliseconds 100 } while ($clock.ElapsedMilliseconds -lt 8000)
    throw $Why
}
function Open-Owned($file) {
    $proc=Start-Process -FilePath $file -PassThru
    Wait-For {
        $proc.Refresh()
        if ($proc.HasExited) { throw "Wizard exited ($($proc.ExitCode))" }
        $proc.MainWindowHandle -ne [IntPtr]::Zero
    } 'Missing wizard'
    [void]$wsh.AppActivate($proc.Id)
    Wait-For { [ShellSetupQa]::GetForegroundWindow() -eq $proc.MainWindowHandle } 'Wizard not foreground'
    return $proc
}
function Snapshot($proc,[string]$n,[bool]$checkboxExpected=$true) {
    $h=$proc.MainWindowHandle
    $client = [ShellSetupQa+Rect]::new()
    $rect = [ShellSetupQa+Rect]::new()
    $origin=[ShellSetupQa+Point]::new()
    if (![ShellSetupQa]::GetClientRect($h,[ref]$client) -or
        ![ShellSetupQa]::GetWindowRect($h,[ref]$rect) -or
        ![ShellSetupQa]::ClientToScreen($h,[ref]$origin)) { throw 'Failed to read wizard bounds' }
    $img=[Drawing.Bitmap]::new($rect.R-$rect.L,$rect.B-$rect.T)
    $canvas=[Drawing.Graphics]::FromImage($img)
    try {
        $canvas.CopyFromScreen($rect.L,$rect.T,0,0,$img.Size)
        $img.Save((Join-Path $out "$n.png"))
        $dpi=[ShellSetupQa]::GetDpiForWindow($h)
        $size=[int][Math]::Round(52*$dpi/96.0)
        $asset=Join-Path $pwd "installer/shell-identity/shell-$size.mask"
        if (!(Test-Path -LiteralPath $asset)) { throw "No exact-size mask for runner DPI $dpi" }
        $mask=[IO.File]::ReadAllBytes($asset)
        $x0=$origin.X-$rect.L+$client.R-[int][Math]::Round(79*$dpi/96.0)
        $y0=$origin.Y-$rect.T+[int][Math]::Round(17*$dpi/96.0)
        $bg=$img.GetPixel(($x0+1),($y0+1)).R
        $inter=0; $union=0
        for ($y=0; $y -lt $size; $y++) {
            for ($x=0; $x -lt $size; $x++) {
                $known=$mask[$y*$size+$x] -gt 125
                $painted=[Math]::Abs($img.GetPixel(($x0+$x),($y0+$y)).R-$bg) -gt 85
                if ($known -and $painted) { $inter++ }
                if ($known -or $painted) { $union++ }
            }
        }
        if (!$checkboxExpected) { return @{ dpi=$dpi; image=$n; glyph=[Math]::Round($inter/[Math]::Max(1,$union),3) } }
        $check=[ShellSetupQa]::GetDlgItem($h,101)
        $cr=[ShellSetupQa+Rect]::new()
        if (![ShellSetupQa]::GetWindowRect($check,[ref]$cr)) { throw 'Missing checkbox bounds' }
        $sx=$cr.L-$rect.L; $sy=$cr.T-$rect.T
        $look=[int][Math]::Round(19*$dpi/96.0)
        $edgeBg=$img.GetPixel($sx,($sy+1)).R
        $span=0
        for ($i=0; $i -lt $look; $i++) {
            $paint=$false
            for ($j=1; $j -lt $cr.B-$cr.T-1; $j++) {
                if ([Math]::Abs($img.GetPixel(($sx+$i),($sy+$j)).R-$edgeBg)-gt 14) { $paint=$true; break }
            }
            if ($paint) { $span++ }
            elseif ($span) { break }
        }
        if (!$span) { throw 'Checkbox did not paint in capture' }
        return @{ dpi=$dpi; image=$n; glyph=[Math]::Round($inter/[Math]::Max(1,$union),3); boxSpan=$span }
    } finally { $canvas.Dispose(); $img.Dispose() }
}
function Tab-To($p,$h) {
    for ($i=0;$i -lt 5;$i++) {
        if ([ShellSetupQa]::Focus($p.MainWindowHandle,$p.Id) -eq $h) { return }
        $wsh.SendKeys('{TAB}')
        Start-Sleep -Milliseconds 230
    }
    throw 'Tab did not reach expected native control'
}
function Uia-Control($hwnd,$kind) {
    $el=[Windows.Automation.AutomationElement]::FromHandle($hwnd)
    $pattern=$null
    if ($el.TryGetCurrentPattern($kind,[ref]$pattern)) { return $pattern }
    # Some hosted environments do not supply UIA proxy patterns for this
    # HWND. Compare the shipped baseline rather than call it accessible.
    return $null
}
function Require-Toggle($hwnd,$count,$pattern=$null) {
    Wait-For {
        (!$pattern -or [int]$pattern.Current.ToggleState -eq $count) -and
        [ShellSetupQa]::SendMessageW($hwnd,0xf0,[UIntPtr]::Zero,[IntPtr]::Zero).ToInt64() -eq $count
    } "Native checkbox did not reach $count"
}
$p=$null
$old=$null
try {
    $old=Open-Owned $baseline
    Start-Sleep -Milliseconds 450
    $before=Snapshot $old '01-published-generic'
    $oldCheck=[bool](Uia-Control ([ShellSetupQa]::GetDlgItem($old.MainWindowHandle,101)) ([Windows.Automation.TogglePattern]::Pattern))
    $oldInstall=[bool](Uia-Control ([ShellSetupQa]::GetDlgItem($old.MainWindowHandle,1)) ([Windows.Automation.InvokePattern]::Pattern))
    if ($before.glyph -ge .65 -or $before.boxSpan -ge [Math]::Round(16*$before.dpi/96.0)) {
        throw 'Regression fixture did not detect the old mark and native XP-style checkbox'
    }
    [void]$old.CloseMainWindow()
    if (!$old.WaitForExit(6000)) { throw 'Baseline did not cancel' }

    $p=Open-Owned $candidate
    Start-Sleep -Milliseconds 450
    $correct=Snapshot $p '02-desktop-unchecked'
    if ($correct.glyph -lt .88 -or $correct.boxSpan -lt [Math]::Round(16*$correct.dpi/96.0)) {
        throw "Shell mark/new checkbox pixel match failed: $($correct|ConvertTo-Json -Compress)"
    }
    $h=$p.MainWindowHandle
    $pref=0
    $border=0
    $cornerRc=[ShellSetupQa]::DwmGetWindowAttribute($h,33,[ref]$pref,4)
    $borderRc=[ShellSetupQa]::DwmGetWindowAttribute($h,34,[ref]$border,4)
    if ($cornerRc -ne 0 -or $pref -ne 2) {
        throw "Shared Path DWM corner preference mismatched: corner=$pref HRESULT=$cornerRc"
    }
    # Microsoft documents DWMWA_BORDER_COLOR for DwmSetWindowAttribute only.
    # A rejected read here says nothing about whether Windows painted a border.
    Write-Host "Corner round preference confirmed; optional border read HRESULT=$borderRc"
    $check=[ShellSetupQa]::GetDlgItem($h,101)
    $install=[ShellSetupQa]::GetDlgItem($h,1)
    $toggle=Uia-Control $check ([Windows.Automation.TogglePattern]::Pattern)
    $invoke=Uia-Control $install ([Windows.Automation.InvokePattern]::Pattern)
    Write-Host "UIA patterns: released toggle=$oldCheck invoke=$oldInstall; candidate toggle=$([bool]$toggle) invoke=$([bool]$invoke)"
    Require-Toggle $check 0 $toggle
    Tab-To $p $check
    $wsh.SendKeys(' ')
    Require-Toggle $check 1 $toggle
    Write-Host 'Tab and Space changed the real native checkbox'
    $checked=Snapshot $p '03-desktop-checked-focused'
    if ($toggle) {
        $toggle.Toggle()
        Write-Host 'UIA TogglePattern unchecked the same native control'
    } else {
        $wsh.SendKeys(' ')
    }
    Require-Toggle $check 0 $toggle
    $cr=[ShellSetupQa+Rect]::new()
    if (![ShellSetupQa]::GetWindowRect($check,[ref]$cr) -or [ShellSetupQa]::GetForegroundWindow() -ne $h) { throw 'Cannot click owned checkbox' }
    [void][ShellSetupQa]::SetCursorPos(($cr.L+8),([int](($cr.T+$cr.B)/2)))
    [ShellSetupQa]::mouse_event(2,0,0,0,[UIntPtr]::Zero)
    [ShellSetupQa]::mouse_event(4,0,0,0,[UIntPtr]::Zero)
    Require-Toggle $check 1 $toggle
    $wsh.SendKeys(' ')
    Require-Toggle $check 0 $toggle
    Write-Host 'A real click checked, then Space unchecked the native control'
    Tab-To $p $install
    if ((Test-Path $box) -or (Test-Path $arp) -or (Test-Path $marker)) { throw 'Wizard installed before explicit Enter' }
    $wsh.SendKeys('{ENTER}')
    Wait-For { (Test-Path $arp) -and (Test-Path $marker) -and (Test-Path (Join-Path $box 'Shell.exe')) } 'Keyboard install never completed'
    $actual=(Get-FileHash (Join-Path $box 'Shell.exe')).Hash
    if ($actual -cne (Get-FileHash $shell).Hash) { throw 'Wrong installed Shell binary' }
    if ($p.HasExited) { throw 'Unchecked wizard auto-launched or disappeared' }
    Start-Sleep -Milliseconds 450
    $done=Snapshot $p '04-installed-not-launched' $false
    if (@(Get-Process Shell -ErrorAction SilentlyContinue).Count) { throw 'Unchecked wizard launched Shell' }
    [void]$p.CloseMainWindow()
    if (!$p.WaitForExit(6000) -or $p.ExitCode) { throw 'Completed setup did not close normally' }

    $un=Start-Process (Join-Path $box 'Uninstall.exe') -ArgumentList '/silent' -PassThru -Wait
    if ($un.ExitCode) { throw 'Owned uninstall failed' }
    if ((Test-Path $arp) -or (Test-Path $marker) -or [ShellSetupQa]::GetShellWindow() -ne $osShell) { throw 'Registry marker left or Explorer changed' }
    @{
        baselineSha=(Get-FileHash $baseline).Hash; baseline=$before
        setupSha=(Get-FileHash $candidate).Hash; shellSha=$actual
        unchecked=$correct; checked=$checked; done=$done; framePreference=$pref; frameBorderReadHresult=$borderRc
        explicitKeyboardInstall=$true; tabSpacePointerChecked=$true; noAutolaunch=$true; explorerUnchanged=$true
        uiaOldToggle=$oldCheck; uiaOldInvoke=$oldInstall; uiaNewToggle=[bool]$toggle; uiaNewInvoke=[bool]$invoke
    } | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $out 'proof.json')
    if (($oldCheck -and !$toggle) -or ($oldInstall -and !$invoke)) { throw 'Accessibility pattern regression against the released wizard' }
} finally {
    foreach ($own in $old,$p) {
        if ($own -and !$own.HasExited) { [void]$own.CloseMainWindow(); [void]$own.WaitForExit(6000) }
    }
}
