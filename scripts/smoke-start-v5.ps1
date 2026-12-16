param([Parameter(Mandatory)][string]$Candidate,[Parameter(Mandatory)][string]$Fixtures)
$ErrorActionPreference='Stop'
if (!$IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Disposable hosted Windows only.'
}
Add-Type -AssemblyName System.Drawing,System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Text;
using System.Runtime.InteropServices;
public static class ProbeStart {
    public struct Rect { public int Left, Top, Right, Bottom; }
    delegate bool Callback(IntPtr h, IntPtr data);
    [DllImport("user32")] static extern bool EnumWindows(Callback callback, IntPtr arg);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32")] public static extern bool GetWindowRect(IntPtr h, out Rect r);
    [DllImport("user32")] public static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int max);
    [DllImport("user32")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32")] public static extern void mouse_event(uint flags,uint a,uint b,uint c,UIntPtr d);
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string klass, string name);
    public static IntPtr Tray() { return FindWindow("Shell_TrayWnd",null); }
    public static string Text(IntPtr h) { var s=new StringBuilder(240); GetWindowText(h,s,s.Capacity);return s.ToString(); }
    public static double Width(IntPtr h) { Rect r; if(!GetWindowRect(h,out r))return 0;return (r.Right-r.Left)*96.0/GetDpiForWindow(h); }
    public static IntPtr[] Of(int requested) {
        var list=new List<IntPtr>();
        EnumWindows((h,arg)=>{
            uint pid;GetWindowThreadProcessId(h,out pid);
            if(pid==requested&&IsWindowVisible(h)&&Width(h)>10)list.Add(h);
            return true;
        },IntPtr.Zero);
        return list.ToArray();
    }
}
'@
$Candidate=(Resolve-Path -LiteralPath $Candidate).Path
$base=(Resolve-Path -LiteralPath $Fixtures).Path
$old=Join-Path $base 'old\Shell.exe'
$hub=Join-Path $base 'hub\Hub.exe'
if ((Get-FileHash $old).Hash -ne '9e0df09e8dcc8a6f2a4a750aa69bd18d0f138da426f5cffd2ef2722710aeec2c' -or
    (Get-FileHash $hub).Hash -ne '170a987237ef2be4fcfdfe0df46a28fca1416b913c3364edf06c342c2ec0eefb') { throw 'Wrong exact fixture digest' }
$out=(New-Item -ItemType Directory 'v5-evidence').FullName
$candidateHash=(Get-FileHash $Candidate).Hash.ToLowerInvariant()
Set-Content (Join-Path $out 'Shell.exe.sha256') "$candidateHash  Shell.exe"
$tray=[ProbeStart]::Tray()
if ($tray -eq 0) { throw 'Expected existing Explorer taskbar' }
$sh=New-Object -ComObject WScript.Shell
function Wait-Until($check,$failure) {
    for ($i=0;$i -lt 100;$i++) { if (& $check){return}; Start-Sleep -Milliseconds 250 }
    throw $failure
}
function Foreground($p,[IntPtr]$h) {
    $null=$sh.AppActivate($p.Id)
    $null=[ProbeStart]::SetForegroundWindow($h)
    Wait-Until { [ProbeStart]::GetForegroundWindow() -eq $h } 'Cannot focus the requested Start window'
}
function Snapshot([IntPtr]$h,[string]$name) {
    $bounds=New-Object ProbeStart+Rect
    if (![ProbeStart]::GetWindowRect($h,[ref]$bounds)) { throw 'No window bounds' }
    $image=[Drawing.Bitmap]::new($bounds.Right-$bounds.Left,$bounds.Bottom-$bounds.Top)
    $g=[Drawing.Graphics]::FromImage($image)
    try{
       $g.CopyFromScreen($bounds.Left,$bounds.Top,0,0,$image.Size)
       $file=Join-Path $out "$name.png"
       $image.Save($file,[Drawing.Imaging.ImageFormat]::Png)
       return (Get-FileHash $file).Hash
    } finally { $g.Dispose();$image.Dispose() }
}
function DifferentArea([string]$first,[string]$next,[string]$area) {
    $left=[Drawing.Bitmap]::new((Join-Path $out "$first.png"))
    $right=[Drawing.Bitmap]::new((Join-Path $out "$next.png"))
    try {
        if ($left.Size -ne $right.Size) { throw 'Preview unexpectedly moved or changed size' }
        $x0=10; $x1=$left.Width-10; $y0=115; $y1=$left.Height-62
        if ($area -eq 'hub') { $x0=$left.Width-280; $y0=72; $y1=[Math]::Min(240,$left.Height-60) }
        $changed=0; $samples=0
        for($y=$y0;$y -lt $y1;$y+=5) {
            for($x=$x0;$x -lt $x1;$x+=5) {
                if ($left.GetPixel($x,$y).ToArgb() -ne $right.GetPixel($x,$y).ToArgb()) {$changed++}
                $samples++
            }
        }
        if ($samples -lt 500 -or ($changed / $samples) -lt 0.02) {
            throw "$area changed too little ($changed/$samples); don't confuse a caret or focus with a new section"
        }
    } finally { $left.Dispose(); $right.Dispose() }
}
function Send($p,[IntPtr]$h,[string]$keys) {
    Foreground $p $h
    $sh.SendKeys($keys)
    Start-Sleep -Milliseconds 500
}
function ClickMiddle([IntPtr]$h) {
    $bounds=New-Object ProbeStart+Rect
    if (![ProbeStart]::GetWindowRect($h,[ref]$bounds)) { throw 'No launcher bounds' }
    [void][ProbeStart]::SetCursorPos([int](($bounds.Right+$bounds.Left)/2),[int](($bounds.Bottom+$bounds.Top)/2))
    [ProbeStart]::mouse_event(2,0,0,0,[UIntPtr]::Zero)
    [ProbeStart]::mouse_event(4,0,0,0,[UIntPtr]::Zero)
}
$original=$env:LOCALAPPDATA
$env:LOCALAPPDATA=(New-Item -ItemType Directory -Path (Join-Path $env:RUNNER_TEMP 'native-v5-disposable-profile')).FullName
$shortcut=Join-Path ([Environment]::GetFolderPath('Programs')) 'Native QAV5Notepad.lnk'
if (Test-Path -LiteralPath $shortcut) { throw 'Test shortcut must not overwrite an existing one' }
$priorNotepad=@(Get-Process Notepad -ErrorAction Ignore | Select-Object -ExpandProperty Id)
$marker=Join-Path $env:LOCALAPPDATA 'native\components\native.hub.path'
try {
    # Old binary must reject standalone V5 AND demonstrate the earlier narrow
    # list visually. Testing a new flag alone is insufficient comparison.
    $bad=Start-Process $old -ArgumentList '--start-v5-preview' -PassThru
    if (!$bad.WaitForExit(8000) -or $bad.ExitCode -eq 0) { throw 'Old release unexpectedly passed explicit Start V5 mode' }
    $baseline=Start-Process $old -ArgumentList '--launcher-only' -PassThru
    Wait-Until { ([ProbeStart]::Of($baseline.Id)).Count -eq 1 } 'Old launcher did not appear'
    $trigger=([ProbeStart]::Of($baseline.Id))[0]
    Foreground $baseline $trigger
    ClickMiddle $trigger
    Wait-Until { @([ProbeStart]::Of($baseline.Id)|Where-Object{[ProbeStart]::Width($_)-gt 350}).Count -eq 1 } 'Old Start did not open'
    $oldStart=([ProbeStart]::Of($baseline.Id)|Where-Object{[ProbeStart]::Width($_)-gt 350})
    Foreground $baseline $oldStart
    Start-Sleep -Milliseconds 650
    $oldWidth=[ProbeStart]::Width($oldStart)
    if ($oldWidth -ge 730) { throw 'Did not identify the original compact-list window' }
    $null=Snapshot $oldStart 'old-010-basic'
    Send $baseline $oldStart '{ESC}'
    Send $baseline $trigger '{ESC}'
    if (!$baseline.WaitForExit(10000)) { throw 'Original process did not close normally' }

    $lnk=$sh.CreateShortcut($shortcut)
    $lnk.TargetPath=Join-Path $env:WINDIR 'System32\notepad.exe'
    $lnk.Save()
    function OpenV5 {
        $p=Start-Process $Candidate -ArgumentList '--start-v5-preview' -PassThru
        Wait-Until { @([ProbeStart]::Of($p.Id)|Where-Object{[ProbeStart]::Text($_) -eq 'native. / Пуск V5'}).Count -eq 1 } 'Candidate Start V5 did not appear'
        $h=([ProbeStart]::Of($p.Id)|Where-Object{[ProbeStart]::Text($_) -eq 'native. / Пуск V5'})
        if (([ProbeStart]::Of($p.Id)).Count -ne 1 -or [ProbeStart]::Tray() -ne $tray) { throw 'Explicit Start preview created a second window or touched the system taskbar' }
        Foreground $p $h
        Start-Sleep -Milliseconds 1300
        if ([ProbeStart]::Width($h) -lt 755) { throw 'Candidate did not open the V5-width surface' }
        return $p,$h
    }
    $p,$h=OpenV5
    $null=Snapshot $h 'v5-pins-categories-no-hub'
    Send $p $h '%a'
    $null=Snapshot $h 'v5-all-list'
    DifferentArea 'v5-pins-categories-no-hub' 'v5-all-list' 'list'
    Send $p $h '^f'
    Send $p $h 'QAV5Notepad'
    $null=Snapshot $h 'v5-search'
    Send $p $h '{ENTER}'
    Wait-Until { @(Get-Process Notepad -ErrorAction Ignore|Where-Object{$_.Id -notin $priorNotepad}).Count -gt 0 } 'Enter did not launch the real selected Notepad fixture'
    if (!$p.WaitForExit(10000)) { throw 'Start did not close after launching a selection' }
    $history=Join-Path $env:LOCALAPPDATA 'native\Shell\recent.v1.json'
    if (!(Test-Path $history) -or !(Get-Content $history -Raw | ConvertFrom-Json).ids.Count) { throw 'No actual recent app from the successful launch' }

    $installedHub=Join-Path $env:LOCALAPPDATA 'Programs\native\Hub\Hub.exe'
    $null=New-Item -ItemType Directory -Force (Split-Path $installedHub)
    $null=New-Item -ItemType Directory -Force (Split-Path $marker)
    Copy-Item -LiteralPath $hub -Destination $installedHub
    [IO.File]::WriteAllText($marker,$installedHub)
    $p,$h=OpenV5
    $null=Snapshot $h 'v5-recent-app'
    $dpi=[ProbeStart]::GetDpiForWindow($h)
    Send $p $h '%h'
    $null=Snapshot $h 'v5-optional-hub'
    DifferentArea 'v5-recent-app' 'v5-optional-hub' 'hub'
    Send $p $h '{ESC}'
    Send $p $h '{ESC}'
    if (!$p.WaitForExit(10000) -or [ProbeStart]::Tray() -ne $tray) { throw 'Explicit preview did not close cleanly with Explorer intact' }
    [ordered]@{
       Baseline='Shell 0.1.0'; BaselineExe=(Get-FileHash $old).Hash; BaselineWidthDip=$oldWidth
       CandidateExe=$candidateHash; WindowsDpi=$dpi
       StandaloneOneWindow=$true; ListToggle=$true; KeyboardLaunch=$true; RecordedActualRecent=$true
       HubPanePresent=$true; PhysicalWindows11_100_150='not_run'
    }|ConvertTo-Json|Set-Content (Join-Path $out 'result.json')
} finally {
    $env:LOCALAPPDATA=$original
    if (Test-Path -LiteralPath $shortcut) { Remove-Item -LiteralPath $shortcut }
    foreach($app in @(Get-Process Notepad -ErrorAction Ignore|Where-Object{$_.Id -notin $priorNotepad})) { $null=$app.CloseMainWindow() }
}
