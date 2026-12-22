param([ValidateSet('0.6.14')][string]$HubVersion='0.6.14')
$ExpectedShellHash = '11cb30c80b983dcaf3318acfcd00273b39366cc15daa73d57445d12dc38b924f'
$Live = $true
$Case = 'shell'
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or
    $env:GITHUB_REF -cne 'refs/heads/qa/live-hub-614-shell-014') { throw 'Disposable hosted GUI QA only.' }
# Verify the real anonymous GitHub feed before any fixture install.
$latest = Invoke-RestMethod 'https://api.github.com/repos/native-rs/shell/releases/latest'
if ($latest.tag_name -cne 'v0.1.4' -or $latest.target_commitish -cne 'cc065ae6d811bfa2f9545b80ab51b34936209be3' -or $latest.draft -or $latest.prerelease) {
    throw 'Expected a released stable Shell 0.1.4 on the actual public feed.'
}
$publicExe = @($latest.assets | Where-Object name -CEQ 'ShellSetup-0.1.4-x64.exe')
if ($publicExe.Count -ne 1 -or $publicExe[0].digest -cne "sha256:$ExpectedShellHash") {
    throw 'The real stable release is missing the exact approved installer asset.'
}
foreach($name in 'GH_TOKEN','GITHUB_TOKEN','NATIVE_GITHUB_TOKEN'){if([Environment]::GetEnvironmentVariable($name)){throw 'Only anonymous public updates may be tested'}}
$out = (New-Item -ItemType Directory -Force 'hub-gui-evidence').FullName
$work = (New-Item -ItemType Directory (Join-Path $env:RUNNER_TEMP ('hub-gui-'+$Case))).FullName
$uninstall = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
$native = Join-Path $env:LOCALAPPDATA 'native'
if (Test-Path -LiteralPath $native) { throw 'Expected no native profile on the clean hosted runner.' }
function Run-Setup([string]$Exe,[string[]]$Options) {
    $info = [Diagnostics.ProcessStartInfo]::new($Exe)
    $info.UseShellExecute = $false
    foreach ($arg in $Options) { $info.ArgumentList.Add($arg) }
    $p=[Diagnostics.Process]::Start($info)
    try {
        if (!$p.WaitForExit(90000)) { $p.Kill(); throw "Timed out: $Exe" }
        if ($p.ExitCode -ne 0) { throw "Setup exit $($p.ExitCode): $Exe" }
    } finally { $p.Dispose() }
}

function Fetch-Verified($Url,$File,$Sha) {
    Invoke-WebRequest -Uri $Url -OutFile $File
    if ((Get-FileHash -LiteralPath $File).Hash -ine $Sha) { throw "Wrong public fixture at $Url" }
}
$expectedHub = @{
    '0.6.14' = 'c68feae343dc6d381279f12a2d7200580669a47f94325c2743d0ca117d7014e2'
}
$hubSetupName = "Hub-Setup-$HubVersion-x64.exe"
$hubSetup=Join-Path $work $hubSetupName
Fetch-Verified "https://github.com/native-rs/hub/releases/download/v$HubVersion/$hubSetupName" $hubSetup $expectedHub[$HubVersion]
Run-Setup $hubSetup @('/VERYSILENT','/NORESTART','/SUPPRESSMSGBOXES')
$hubKey = Get-ItemProperty -LiteralPath "$uninstall\native.Hub_is1"
$hubExe = Join-Path $hubKey.InstallLocation 'Hub.exe'
if ($hubKey.DisplayVersion -ne $HubVersion -or !(Test-Path $hubExe)) { throw "Expected shipping stable Hub $HubVersion." }
$key="$uninstall\native.Shell_is1"
$exe = Join-Path $env:LOCALAPPDATA 'Programs/native/Shell/Shell.exe'
$marker=Join-Path $native 'components/native.shell.path'
$prefs=Join-Path $native 'native.hub/catalog.json'
$null=New-Item -ItemType Directory -Force (Split-Path $prefs)
'{"automatic":false,"alphabetical":false,"list":true,"theme":"light"}' | Set-Content -LiteralPath $prefs -Encoding utf8NoBOM
if ((Test-Path $key) -or (Test-Path $marker) -or (Test-Path $exe)) { throw 'Expected no Shell' }
$fixture=Join-Path $work 'ShellSetup-0.1.3-x64.exe'
Fetch-Verified 'https://github.com/native-rs/shell/releases/download/v0.1.3/ShellSetup-0.1.3-x64.exe' $fixture '878f5e252be783297125fec84094a4b4862001da010711129cd636696e06f6be'
Run-Setup $fixture @('/silent')
if ((Get-ItemProperty $key).DisplayVersion -cne '0.1.3') { throw 'Expected official stable 0.1.3' }
$oldShell=(Get-FileHash -LiteralPath $exe).Hash
$shellLinks=@(Get-ChildItem -LiteralPath ([Environment]::GetFolderPath('Programs')) -Filter 'Shell.lnk' -File -Recurse)
if ($shellLinks.Count -ne 1) {throw 'Expected one prior Shell shortcut.'}
$shellLink=$shellLinks[0].FullName
$beforeInstallLocation=(Get-ItemProperty $key).InstallLocation

$userSettings=Join-Path $native 'Shell/settings.json'
[void](New-Item -ItemType Directory -Force (Split-Path $userSettings))
[IO.File]::WriteAllText($userSettings,'{"use_path":true,"pins":["user:Sample/ShellUserPin.lnk"]}',[Text.UTF8Encoding]::new($false))
$settingsHash=(Get-FileHash -LiteralPath $userSettings).Hash
Add-Type -AssemblyName System.Drawing,System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class HubUi {
  [StructLayout(LayoutKind.Sequential)] public struct Point {public int X; public int Y;}
  [StructLayout(LayoutKind.Sequential)] public struct Rect {public int Left; public int Top; public int Right; public int Bottom;}
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern IntPtr GetShellWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd,out uint pid);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hwnd,int cmd);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags,uint x,uint y,uint data,UIntPtr extra);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hwnd, out Rect r);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hwnd, ref Point p);
}
'@
[void][HubUi]::SetProcessDPIAware()
$start=[Environment]::GetFolderPath('Programs')
$link = @(Get-ChildItem -LiteralPath $start -Filter 'Hub.lnk' -File -Recurse)
$shell=New-Object -ComObject WScript.Shell
if ($link.Count -ne 1 -or $shell.CreateShortcut($link[0].FullName).TargetPath -ne $hubExe) { throw 'Unexpected Start menu Hub entry.' }
Start-Process -FilePath $link[0].FullName
$app=$null
$end=[DateTime]::UtcNow.AddSeconds(35)
do {
    Start-Sleep -Milliseconds 500
    $apps=@(Get-Process Hub -ErrorAction SilentlyContinue | Where-Object {
        $_.Path -eq $hubExe -and $_.MainWindowHandle -and $_.MainWindowTitle -eq 'native. / Hub' -and $_.Responding
    })
    if ($apps.Count -eq 1) { $app=$apps[0]; break }
} until([DateTime]::UtcNow -gt $end)
if (!$app) { throw 'Hub did not launch into its actual UI.' }
$hwnd=$app.MainWindowHandle
[void][HubUi]::ShowWindow($hwnd,3)
function Focus-Hub {
    [void]$shell.AppActivate($app.Id); [void][HubUi]::SetForegroundWindow($hwnd)
    Start-Sleep -Milliseconds 400
    if ([HubUi]::GetForegroundWindow() -ne $hwnd) { throw 'Hub is not in the foreground.' }
}
function Screenshot([string]$Name) {
    $r=New-Object HubUi+Rect; $origin=New-Object HubUi+Point
    if (![HubUi]::GetClientRect($hwnd,[ref]$r) -or ![HubUi]::ClientToScreen($hwnd,[ref]$origin) -or $r.Right -lt 400) {
        throw 'Hub client area is not available.'
    }
    $bitmap=[Drawing.Bitmap]::new($r.Right,$r.Bottom)
    $g=[Drawing.Graphics]::FromImage($bitmap)
    try {
        $g.CopyFromScreen($origin.X,$origin.Y,0,0,$bitmap.Size)
        $bitmap.Save((Join-Path $out "$Name.png"),[Drawing.Imaging.ImageFormat]::Png)
    } finally { $g.Dispose(); $bitmap.Dispose() }
}
function Click-Action([int]$X=908,[int]$Y=229) {
    Focus-Hub
    $rect=New-Object HubUi+Rect; $origin=New-Object HubUi+Point
    if (![HubUi]::GetClientRect($hwnd,[ref]$rect) -or ![HubUi]::ClientToScreen($hwnd,[ref]$origin) -or
        $rect.Right -ne 1024 -or $rect.Bottom -ne 720) { throw 'Cannot locate the witnessed Shell row safely.' }
    [void][HubUi]::SetCursorPos($origin.X+$X,$origin.Y+$Y)
    Start-Sleep -Milliseconds 180
    [HubUi]::mouse_event(2,0,0,0,[UIntPtr]::Zero)
    [HubUi]::mouse_event(4,0,0,0,[UIntPtr]::Zero)
}

function Stock {
    $desktop=[HubUi]::GetShellWindow()
    [uint32]$owner=0
    [void][HubUi]::GetWindowThreadProcessId($desktop,[ref]$owner)
    if (!$owner -or (Get-Process -Id $owner).ProcessName -ne 'explorer') { throw 'Expected Explorer on hosted Windows' }
    return "$desktop/$owner"
}
# Test the real stock keyboard route, not a COM launch or an Explorer process count.
# Only this clean GitHub VM receives the chord. Never change associations or the login shell.
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class StockFolderRoute {
 [DllImport("user32.dll")] static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder cls, int size);
 public static void OpenFolder() {keybd_event(0x5B,0,0,UIntPtr.Zero);keybd_event(0x45,0,0,UIntPtr.Zero);keybd_event(0x45,0,2,UIntPtr.Zero);keybd_event(0x5B,0,2,UIntPtr.Zero);}
 public static string ClassName(IntPtr h) {var s=new StringBuilder(160);GetClassName(h,s,s.Capacity);return s.ToString();}
}
'@
function Test-StockFileRoute {
    Focus-Hub
    if([HubUi]::GetForegroundWindow() -ne $hwnd -or (Stock) -ne $original){throw 'Stock fallback requires known focused Hub and Explorer owner'}
    [StockFolderRoute]::OpenFolder()
    $end=[DateTime]::UtcNow.AddSeconds(12)
    do {
        Start-Sleep -Milliseconds 175
        $front=[HubUi]::GetForegroundWindow(); $class=[StockFolderRoute]::ClassName($front)
        $owner=[uint32]0; [void][HubUi]::GetWindowThreadProcessId($front,[ref]$owner)
        $foreground=if($owner){Get-Process -Id $owner -ErrorAction SilentlyContinue}
        if($class -in @('CabinetWClass','ExploreWClass') -and $foreground -and $foreground.ProcessName -ieq 'explorer' -and $foreground.SessionId -eq $app.SessionId){
            Screenshot '08-shell-off-stock-win-e'
            return @{route='Win+E';class=$class;process=$foreground.ProcessName;session=$foreground.SessionId}
        }
    } until ([DateTime]::UtcNow -gt $end)
    throw 'Physical Win+E after Shell off did not foreground a stock Explorer folder (no fallback claim)'
}
function Assert-Session([int]$Expected) {
    $end=[DateTime]::UtcNow.AddSeconds(12)
    do {
        Start-Sleep -Milliseconds 600
        $probe=Start-Process $exe -ArgumentList '--status' -PassThru
        if (!$probe.WaitForExit(6000)) {throw 'Shell status timeout'}
        if ($probe.ExitCode -eq $Expected) {
            if ((Stock) -ne $original) {throw 'Desktop owner changed'}
            return
        }
    } until ([DateTime]::UtcNow -gt $end)
    throw "Expected Shell status $Expected, got $($probe.ExitCode)"
}
function Hub-Key([string]$Key) {
    if ([HubUi]::GetForegroundWindow() -ne $hwnd) { throw 'Hub lost focus' }
    $shell.SendKeys($Key); Start-Sleep -Milliseconds 600
}
$original=Stock
try {
    Focus-Hub
    if ($Live) { Hub-Key '{F5}' }
    Hub-Key '^f'
    Hub-Key 'shell'
    Screenshot '00-shell-filter'
    if ($Live) {
        Start-Sleep -Seconds 30
        Screenshot '01-shell-offered'
        Click-Action
        $downloads=Join-Path $native 'native.hub/updates'
        $end=[DateTime]::UtcNow.AddSeconds(60)
        $staged=$false
        do {
            Start-Sleep -Seconds 1
            $asset=@(Get-ChildItem -LiteralPath $downloads -Recurse -Filter 'ShellSetup-0.1.4-x64.exe' -ErrorAction SilentlyContinue)
            if ($asset.Count -eq 1) {
                try { $staged=(Get-FileHash -LiteralPath $asset[0].FullName).Hash -ieq $ExpectedShellHash } catch {}
            }
        } until($staged -or [DateTime]::UtcNow -gt $end)
        if (!$staged) { throw 'Hub did not stage the approved stable Shell' }
        Start-Sleep -Seconds 1
        Screenshot '02-shell-verified'
        Click-Action
        Start-Sleep -Milliseconds 700
        Screenshot '03-shell-confirm'
        Hub-Key '{ENTER}'
        $end=[DateTime]::UtcNow.AddSeconds(20)
        do {
            Start-Sleep -Milliseconds 500
            $wizard=Get-Process -Name 'ShellSetup-0.1.4-x64' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $asset[0].FullName -and $_.MainWindowHandle }
        } until ($wizard -or [DateTime]::UtcNow -gt $end)
        if (!$wizard) { throw 'No Shell wizard' }
        [void]$shell.AppActivate($wizard.Id)
        Start-Sleep -Milliseconds 600
        if ([HubUi]::GetForegroundWindow() -ne $wizard.MainWindowHandle) { throw 'Wrong foreground setup.' }
        Screenshot '04-wizard'
        $r=New-Object HubUi+Rect
        $pos=New-Object HubUi+Point
        if (![HubUi]::GetClientRect($wizard.MainWindowHandle,[ref]$r) -or
            ![HubUi]::ClientToScreen($wizard.MainWindowHandle,[ref]$pos) -or
            [HubUi]::GetForegroundWindow() -ne $wizard.MainWindowHandle -or
            $r.Right -ne 568 -or $r.Bottom -ne 284) {
            throw 'Expected the inspected V3 setup window'
        }
        [void][HubUi]::SetCursorPos($pos.X+$r.Right-80,$pos.Y+$r.Bottom-32)
        Start-Sleep -Milliseconds 180
        [HubUi]::mouse_event(2,0,0,0,[UIntPtr]::Zero)
        [HubUi]::mouse_event(4,0,0,0,[UIntPtr]::Zero)
        $end=[DateTime]::UtcNow.AddSeconds(30)
        while ((Get-ItemProperty $key).DisplayVersion -ne '0.1.4' -and [DateTime]::UtcNow -lt $end) {Start-Sleep -Milliseconds 300}
        Start-Sleep -Seconds 2
        Screenshot '05-done'
        if (!$wizard.HasExited -and [HubUi]::GetForegroundWindow() -eq $wizard.MainWindowHandle) { $shell.SendKeys('{ESC}') }
        if (!$wizard.WaitForExit(6000) -or $wizard.ExitCode) { throw 'Wizard did not finish normally' }
        Start-Sleep -Seconds 2
    }
    if ((Get-ItemProperty $key).DisplayVersion -ne '0.1.4' -or (Get-Content $marker -Raw).Trim() -ne $exe) { throw 'Missing real registration' }
    if ((Get-FileHash -LiteralPath $exe).Hash -ine '385e32b93bff9093f69931eb09b0e67aa106085e03c81d3b6fbd7b462259a6a8' -or (Get-FileHash -LiteralPath $exe).Hash -eq $oldShell -or (Get-FileHash -LiteralPath $userSettings).Hash -ne $settingsHash) { throw 'Wrong updated EXE or changed previous settings.' }
    $shellLinksAfter=@(Get-ChildItem -LiteralPath $start -Filter 'Shell.lnk' -File -Recurse)
    $matchingArp=@(Get-ChildItem -LiteralPath $uninstall | Where-Object {
        (Get-ItemProperty -LiteralPath $_.PSPath -Name DisplayName -ErrorAction SilentlyContinue).DisplayName -eq 'Shell' -or
                $_.PSChildName -like 'native.Shell*'
    })
    if ($shellLinksAfter.Count -ne 1 -or $shellLinksAfter[0].FullName -ne $shellLink -or
        $shell.CreateShortcut($shellLink).TargetPath -ne $exe -or $matchingArp.Count -ne 1 -or
        (Get-ItemProperty $key).InstallLocation -ne $beforeInstallLocation) {
        throw 'Hub update changed original Shell location, shortcut or uninstall entry.'
    }
    Assert-Session 3
    Focus-Hub; Screenshot '06-off'
    Click-Action; Assert-Session 0
    Start-Sleep -Seconds 2
    Focus-Hub; Screenshot '07-on'
    Click-Action; Assert-Session 3
    Start-Sleep -Seconds 2
    $stockRoute=Test-StockFileRoute
    Focus-Hub; Screenshot '08-off-again'
    Click-Action; Assert-Session 0
    Start-Sleep -Seconds 2
    Click-Action 979 229
    Start-Sleep -Milliseconds 800
    Hub-Key '{END}'; Screenshot '09-menu'
    Hub-Key '{ENTER}'; Screenshot '10-uninstall'
    Hub-Key '{TAB}'
    Hub-Key '{ENTER}'
    $end=[DateTime]::UtcNow.AddSeconds(25)
    while (((Test-Path $exe) -or (Test-Path $key) -or (Test-Path $marker)) -and [DateTime]::UtcNow -lt $end) { Start-Sleep -Milliseconds 400 }
    Start-Sleep -Seconds 2
    Screenshot '11-removed'
    if ((Test-Path $exe) -or (Test-Path $key) -or (Test-Path $marker) -or (Stock) -ne $original -or
        (Get-Process -Name Shell -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })) {
        throw 'Session or installation survived removal, or Explorer changed.'
    }
    @{shell=$ExpectedShellHash;hub=(Get-FileHash $hubExe).Hash;hub_version=$HubVersion;live=[bool]$Live;states=@(3,0,3,0);stock_route=$stockRoute;removed=$true;one_registration=$true;same_shortcut=$true;same_settings=$true;same_install_root=$true;explorer=$original} |
        ConvertTo-Json | Set-Content (Join-Path $out 'proof.json')
} catch {
    Screenshot 'failure'; throw
} finally {
    if (!$app.HasExited) { [void]$app.CloseMainWindow() }
}
