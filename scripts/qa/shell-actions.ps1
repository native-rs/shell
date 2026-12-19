param([Parameter(Mandatory)][string]$Exe,[Parameter(Mandatory)][string]$Output)
$ErrorActionPreference='Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or
    $env:GITHUB_REF -cne 'refs/heads/qa/shell-action-providers' -or
    [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') { throw 'Disposable hosted QA branch only.' }
$part=[regex]::Match((Get-Content 'scripts/smoke-bottom-bar.ps1' -Raw),"(?s)Add-Type -TypeDefinition @'\r?\n(.+?)\r?\n'@")
if (!$part.Success -or $part.Groups[1].Value -notmatch 'class TaskbarSmoke') { throw 'Cannot load owned HWND test probe.' }
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -TypeDefinition $part.Groups[1].Value
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class ActionSmoke {
    delegate bool Callback(IntPtr window, IntPtr param);
    [StructLayout(LayoutKind.Sequential)] struct Point {public int X,Y; public Point(int x,int y){X=x;Y=y;}}
    [StructLayout(LayoutKind.Sequential)] struct Mouse { public int X,Y; public uint Data,Flags,Time; public UIntPtr Extra; }
    [StructLayout(LayoutKind.Sequential)] struct Input {public uint Type; public Mouse Event;}
    [DllImport("user32.dll")] static extern bool EnumWindows(Callback callback, IntPtr param);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr hwnd, ref Point p);
    [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr hwnd,uint kind);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point p);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x,int y);
    [DllImport("user32.dll")] static extern uint SendInput(uint count,Input[] input,int size);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd,out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr hwnd,StringBuilder s,int n);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd,StringBuilder s,int n);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern bool PostMessage(IntPtr hwnd,uint msg,UIntPtr a,IntPtr b);
    public static uint Owner(IntPtr hwnd){uint pid; GetWindowThreadProcessId(hwnd,out pid);return pid;}
    public static string Class(IntPtr hwnd){var s=new StringBuilder(128);GetClassName(hwnd,s,s.Capacity);return s.ToString();}
    public static string Title(IntPtr hwnd){var s=new StringBuilder(128);GetWindowText(hwnd,s,s.Capacity);return s.ToString();}
    public static IntPtr ActualWindow(uint pid,string clazz,string title){
        IntPtr found=IntPtr.Zero;int count=0;
        EnumWindows((h,p)=>{if(Owner(h)==pid && IsWindowVisible(h) &&
            (clazz==null || Class(h)==clazz) && (title==null || Title(h)==title)) {++count;found=h;} return true;},IntPtr.Zero);
        return count==1?found:IntPtr.Zero;
    }
    public static bool Click(IntPtr hwnd,uint process,int x,int y){
        var p=new Point(x,y);
        if(Owner(hwnd)!=process || !ClientToScreen(hwnd,ref p) || !SetCursorPos(p.X,p.Y) || GetAncestor(WindowFromPoint(p),2)!=hwnd) return false;
        var input=new Input[2];input[0].Event.Flags=2;input[1].Event.Flags=4;
        return SendInput(2,input,Marshal.SizeOf(typeof(Input)))==2;
    }
}
'@
[void][TaskbarSmoke]::SetProcessDPIAware()
$stock=[TaskbarSmoke]::GetShellWindow()
$tray=[TaskbarSmoke]::StockTaskbar()
$explorer=[TaskbarSmoke]::Owner($stock)
if ((Get-Process -Id $explorer).Name -ne 'explorer' -or $tray -eq [IntPtr]::Zero) { throw 'Stock Windows desktop missing.' }
$exe=(Resolve-Path -LiteralPath $Exe).Path
$out=(New-Item -ItemType Directory -Force -Path $Output).FullName
$bounds=(New-Item -ItemType Directory -Force -Path (Join-Path $out 'bounds')).FullName
$env:NATIVE_SHELL_ACTION_QA=$bounds
$arp='HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\native.Run.Preview_is1'
$root=Join-Path $env:LOCALAPPDATA 'Programs/native/Run Preview'
$runExe=Join-Path $root 'Run.exe'
$uninstaller=Join-Path $root 'Uninstall.exe'
$catalog=Join-Path $env:LOCALAPPDATA 'native/components'
$marker=Join-Path $catalog 'native.run.path'
$disabled=Join-Path $catalog 'native.run.off'
$settings=Join-Path $env:LOCALAPPDATA 'native/Shell/settings.json'
$routes=Join-Path $env:LOCALAPPDATA 'native/Shell/routes.json'
foreach ($owned in $arp,$root,$marker,$disabled,$settings,$routes) { if (Test-Path -LiteralPath $owned) { throw "Expected empty fixture: $owned" } }
$results=[ordered]@{os=[Environment]::OSVersion.VersionString; shell_sha256=(Get-FileHash $exe).Hash; checks=[ordered]@{}}
$proc=$null
function Wait-For([string]$What,[scriptblock]$Test,[int]$Seconds=15) {
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do {
        [Windows.Forms.Application]::DoEvents()
        $value=& $Test
        if (($value -is [IntPtr] -and $value -ne [IntPtr]::Zero) -or ($value -isnot [IntPtr] -and $value)) { return $value }
        Start-Sleep -Milliseconds 25
    } while ($clock.Elapsed.TotalSeconds -lt $Seconds)
    throw "Timeout: $What"
}
function Screenshot([IntPtr]$H,[string]$File) {
    $r=[TaskbarSmoke+Rect]::new()
    if (![TaskbarSmoke]::GetWindowRect($H,[ref]$r)) { throw 'Expected actual window rectangle.' }
    $bm=[Drawing.Bitmap]::new($r.Right-$r.Left,$r.Bottom-$r.Top)
    $dc=[Drawing.Graphics]::FromImage($bm)
    try { $dc.CopyFromScreen($r.Left,$r.Top,0,0,$bm.Size); $bm.Save((Join-Path $out "$File.png"),[Drawing.Imaging.ImageFormat]::Png) }
    finally { $dc.Dispose(); $bm.Dispose() }
}
function Stock-Receipt {
    $keys=@('HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon','HKCU:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon',
        'HKCU:\Software\Classes\Folder\shell\open\command','HKCU:\Software\Classes\Folder\shell\explore\command',
        'HKCU:\Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command')
    $rows=foreach($key in $keys){
        $r=Get-Item -LiteralPath $key -ErrorAction SilentlyContinue
        if ($r) { [ordered]@{ key=$key; shell=$r.GetValue('Shell'); default=$r.GetValue(''); delegate=$r.GetValue('DelegateExecute') } }
        else { [ordered]@{key=$key; absent=$true} }
    }
    $rows | ConvertTo-Json -Compress
}
function Checkpoint([string]$Name) {
    $results.checks[$Name]=$true
    $results | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'routes-proof.json') -Encoding utf8
    Write-Host "PASS: $Name"
}
function Frame([string]$Name) {
    $file=Join-Path $bounds "$Name.bounds"
    Wait-For "$Name control bound" {
        if (Test-Path -LiteralPath $file) {
            $v=(Get-Content -LiteralPath $file -Raw).Trim() -split ' '
            if ($v.Length -eq 3) { return [pscustomobject]@{x=[int]$v[0];y=[int]$v[1];enabled=[bool]::Parse($v[2])} }
        }
    }
}
function Open-Panel {
    Get-ChildItem -LiteralPath $bounds -Filter '*.bounds' | Remove-Item -Force
    if (![TaskbarSmoke]::ClickButton($bar,$proc.Id,'Пуск · Shell')) { throw 'Could not click own Start button.' }
    $panel=Wait-For 'single live owned Start popup' { [TaskbarSmoke]::OpenPanel($proc.Id,$bar) }
    if (![TaskbarSmoke]::Responsive($panel)) { throw 'Unresponsive popup.' }
    $panel
}
function Click-Control([IntPtr]$Panel,[string]$Id) {
    $p=Frame $Id
    if (!$p.enabled -or ![ActionSmoke]::Click($Panel,$proc.Id,$p.x,$p.y)) { throw "Missing enabled physical target: $Id" }
}
function Close-Window([IntPtr]$H,[int]$Owner) {
    if ([ActionSmoke]::Owner($H) -ne $Owner -or ![ActionSmoke]::PostMessage($H,0x0010,[UIntPtr]::Zero,[IntPtr]::Zero)) { throw 'Refusing to close an unrelated window.' }
    $null=Wait-For 'exact fixture window closes' { ![TaskbarSmoke]::IsWindow($H) }
}
function Windows-Run([IntPtr]$Panel,[string]$Id,[string]$Name) {
    Click-Control $Panel $Id
    $h=Wait-For 'real Windows Run dialog (#32770, Run)' {
        $owned=[ActionSmoke]::ActualWindow($explorer,'#32770','Run')
        if ($owned -ne [IntPtr]::Zero) { return $owned }
        [ActionSmoke]::ActualWindow($proc.Id,'#32770','Run')
    }
    if (Get-Process -Name Run -ErrorAction SilentlyContinue) { throw 'Native Run launched when Windows was expected.' }
    Screenshot $h $Name
    Close-Window $h ([ActionSmoke]::Owner($h))
    $null=Wait-For 'Shell closes its own popup after routing' { ![TaskbarSmoke]::IsWindow($Panel) }
}
function Native-Run([IntPtr]$Panel,[string]$Name) {
    Click-Control $Panel 'open-run'
    $run=Wait-For 'actual installed Run process' {
        $list=@(Get-Process -Name Run -ErrorAction SilentlyContinue | Where-Object { $_.Path -ieq $runExe })
        if ($list.Count -eq 1) { return $list[0] }
    }
    $win=Wait-For 'actual installed Run window' { [ActionSmoke]::ActualWindow($run.Id,$null,$null) }
    if ([ActionSmoke]::ActualWindow($explorer,'#32770','Run') -ne [IntPtr]::Zero -or
        [ActionSmoke]::ActualWindow($proc.Id,'#32770','Run') -ne [IntPtr]::Zero) { throw 'Both handlers opened.' }
    Screenshot $win $Name
    Close-Window $win $run.Id
    if (!$run.WaitForExit(6000)) { throw 'Run did not exit after its window closed.' }
    $null=Wait-For 'Shell closes its own popup after routing' { ![TaskbarSmoke]::IsWindow($Panel) }
}
$before=Stock-Receipt
$fixture=Join-Path $env:RUNNER_TEMP 'native-run-0.2.2-exact.exe'
try {
    $proc=Start-Process -FilePath $exe -PassThru
    $bar=Wait-For 'actual Shell bar' { if ($proc.HasExited) { throw "Shell exited: $($proc.ExitCode)" }; [TaskbarSmoke]::Preview($proc.Id) }
    $results.dpi=[TaskbarSmoke]::GetDpiForWindow($bar)
    $panel=Open-Panel
    Windows-Run $panel 'open-run' '01-stock-clean'
    if (Test-Path -LiteralPath $routes) { throw 'Default click unexpectedly saved a preference.' }
    Checkpoint 'clean_opened_stock_windows'

    Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/native-rs/run/releases/download/v0.2.2/Run-Preview-Setup-0.2.2-x64.exe' -OutFile $fixture
    $results.run_setup_sha256=(Get-FileHash -LiteralPath $fixture -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($results.run_setup_sha256 -cne '6412a5b3210c00f9046cfc91754559aa6a344f5c9182357fa7a588e05611d038') { throw 'Unexpected Run release bytes.' }
    $i=Start-Process -FilePath $fixture -ArgumentList '/silent' -PassThru -Wait
    if ($i.ExitCode -ne 0 -or (Get-ItemProperty -LiteralPath $arp).DisplayVersion -cne '0.2.2' -or
        (Get-Content -LiteralPath $marker -Raw).Trim() -ine $runExe) { throw 'Real Run setup did not register the exact app.' }
    $panel=Open-Panel
    Windows-Run $panel 'open-run' '02-installed-not-opted'
    Checkpoint 'installed_alone_does_not_change_default'

    $panel=Open-Panel
    Click-Control $panel 'route-settings'
    $null=Frame 'run-native'
    Screenshot $panel '03-real-settings-before-choice'
    Click-Control $panel 'run-native'
    $null=Wait-For 'explicit opt-in persisted' { (Test-Path -LiteralPath $routes) -and (Get-Content -LiteralPath $routes -Raw | ConvertFrom-Json).run -ceq 'native' }
    Start-Sleep -Milliseconds 140
    Screenshot $panel '04-real-settings-after-choice'
    Click-Control $panel 'back-from-routes'
    Native-Run $panel '05-real-installed-run'
    Checkpoint 'opted_in_really_opened_run_without_windows_duplicate'

    $panel=Open-Panel
    Click-Control $panel 'route-settings'
    Windows-Run $panel 'open-windows-run' '06-explicit-stock-option'
    Checkpoint 'windows_remains_accessible_while_native_is_selected'

    $panel=Open-Panel
    $null=Frame 'open-run'
    New-Item -ItemType File -Path $disabled | Out-Null
    Windows-Run $panel 'open-run' '07-disabled-while-menu-open'
    Checkpoint 'disabled_after_popup_open_falls_back_to_windows'
    Remove-Item -LiteralPath $disabled

    $panel=Open-Panel
    Native-Run $panel '08-reenabled-run'
    Checkpoint 'reenabled_uses_same_saved_native_choice'

    $u=Start-Process -FilePath $uninstaller -ArgumentList '/silent' -PassThru -Wait
    if ($u.ExitCode -ne 0) { throw 'Could not remove installed Run fixture.' }
    $null=Wait-For 'actual Run uninstall cleanup' { !(Test-Path -LiteralPath $arp) -and !(Test-Path -LiteralPath $marker) -and !(Test-Path -LiteralPath $uninstaller) }
    $panel=Open-Panel
    Windows-Run $panel 'open-run' '09-removed-run-falls-back'
    if ((Get-Content -LiteralPath $routes -Raw | ConvertFrom-Json).run -cne 'native' -or (Test-Path -LiteralPath $settings)) { throw 'Unexpected state changes when removing the provider.' }
    Checkpoint 'removed_run_falls_back_and_old_settings_are_not_modified'

    if ([TaskbarSmoke]::GetShellWindow() -ne $stock -or [TaskbarSmoke]::StockTaskbar() -ne $tray -or
        [TaskbarSmoke]::Owner($stock) -ne $explorer -or (Stock-Receipt) -cne $before) { throw 'Explorer or stock Windows routes changed.' }
    Checkpoint 'stock_explorer_taskbar_logon_and_folders_untouched'
} finally {
    if ($proc -and !$proc.HasExited -and $bar -and [TaskbarSmoke]::Preview($proc.Id) -eq $bar) {
        [void][TaskbarSmoke]::CloseOwned($bar,$proc.Id)
        if (!$proc.WaitForExit(6000)) { throw 'Owned Shell process did not finish normally.' }
    }
    if (Test-Path -LiteralPath $disabled) { Remove-Item -LiteralPath $disabled }
    if (Test-Path -LiteralPath $uninstaller) { Start-Process -FilePath $uninstaller -ArgumentList '/silent' -Wait }
    [TaskbarSmoke]::RestoreCursor()
}
$results | ConvertTo-Json -Depth 6
