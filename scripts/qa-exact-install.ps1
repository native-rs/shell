param(
    [Parameter(Mandatory)][string]$Setup,
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$Evidence
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    ($env:GITHUB_REF -cne 'refs/heads/qa/start-exact-and-owned-lifecycle-062' -or $env:GITHUB_ACTIONS -cne 'true' -or $env:GITHUB_EVENT_NAME -cne 'push') -or $env:GITHUB_REPOSITORY -cne 'native-rs/shell') {
    throw 'Only the disposable hosted Windows Shell job may run this smoke.'
}
$Setup = (Resolve-Path -LiteralPath $Setup).Path
$Binary = (Resolve-Path -LiteralPath $Binary).Path
$out = (New-Item -ItemType Directory -Force $Evidence).FullName
$name = [IO.Path]::GetFileName($Setup)
if ($name -cnotmatch '^ShellSetup-(\d+\.\d+\.\d+)-x64\.exe$') { throw 'Unexpected setup payload.' }
$version = $Matches[1]
$sha = (Get-FileHash -LiteralPath $Setup -Algorithm SHA256).Hash.ToLowerInvariant()
if ((Get-Content -LiteralPath (Join-Path (Split-Path $Setup) 'SHA256SUMS.txt') -Raw).Trim() -cne "$sha  $name") {
    throw 'V3 setup did not match its checksum.'
}
$folder = Join-Path $env:LOCALAPPDATA 'Programs/native/Shell'
$exe = Join-Path $folder 'Shell.exe'
$uninstall = Join-Path $folder 'Uninstall.exe'
$shortcut = Join-Path $env:APPDATA 'Microsoft/Windows/Start Menu/Programs/native./Shell.lnk'
$arp = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\native.Shell_is1'
$prefs = Join-Path $env:LOCALAPPDATA 'native/Shell/settings.json'
$marker = Join-Path $env:LOCALAPPDATA 'native/components/native.shell.path'
$pathMarker = Join-Path $env:LOCALAPPDATA 'native/components/native.path.path'
$pathArp = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\native.Path.Rebuilt.Preview_is1'
$wsh = New-Object -ComObject WScript.Shell
foreach ($p in @($folder,$shortcut,$arp,$marker,$prefs,$pathMarker,$pathArp)) {
    if (Test-Path -LiteralPath $p) { throw "Non-pristine Shell/Path fixture: $p" }
}
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class SetupObservation {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    private delegate bool EnumCallback(IntPtr hwnd, IntPtr param);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumCallback callback, IntPtr param);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] public static extern IntPtr GetShellWindow();
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hwnd,uint msg,IntPtr wp,IntPtr lp);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("shell32.dll",CharSet=CharSet.Unicode)] private static extern uint ExtractIconEx(string file,int index,IntPtr large,IntPtr small,uint count);
    public static uint IconCount(string file) { return ExtractIconEx(file,-1,IntPtr.Zero,IntPtr.Zero,0); }
    public static uint Owner(IntPtr hwnd) { uint id; GetWindowThreadProcessId(hwnd, out id); return id; }
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] private static extern IntPtr FindWindow(string cls,string title);
    public static bool Panel(uint pid) {
        IntPtr h=FindWindow("NativeShellRunningWindowsPreview01",null);
        return h!=IntPtr.Zero && Owner(h)==pid && IsWindowVisible(h);
    }
    public static IntPtr Find(uint pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h,_)=>{
            Rect r;
            if(Owner(h)==pid && IsWindowVisible(h) && GetWindowRect(h,out r) && r.Right-r.Left>300) {
                found=h; return false;
            }
            return true;
        },IntPtr.Zero);
        return found;
    }
}
'@
[void][SetupObservation]::SetProcessDPIAware()
$stock = [SetupObservation]::GetShellWindow()
$stockPid = [SetupObservation]::Owner($stock)
if ($stock -eq [IntPtr]::Zero -or $stockPid -eq 0 -or (Get-Process -Id $stockPid).ProcessName -ne 'explorer') {
    throw 'Expected real Explorer to own this disposable desktop.'
}

function Snapshot-Windows {
    $keys = @(
        'Software\Microsoft\Windows\CurrentVersion\Run',
        'Software\Microsoft\Windows\CurrentVersion\RunOnce',
        'Software\Microsoft\Windows NT\CurrentVersion\Winlogon',
        'Software\Microsoft\Windows\CurrentVersion\Policies\System',
        'Software\Classes\Folder\shell\open\command',
        'Software\Classes\Folder\shell\explore\command',
        'Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command',
        'Software\Classes\CLSID\{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}\InprocServer32',
        'Software\Classes\CLSID\{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}\InprocServer32'
    )
    $values = foreach ($hive in 'CurrentUser','LocalMachine') {
        foreach ($view in 'Registry64','Registry32') {
            $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey($hive,$view)
            try {
                foreach ($name in $keys) {
                    $key = $base.OpenSubKey($name)
                    try {
                        if (!$key) { continue }
                        foreach ($value in ($key.GetValueNames() | Sort-Object)) {
                            [pscustomobject]@{
                                Scope = "$hive/$view/$name"; Name = $value
                                Data = $key.GetValue($value,$null,'DoNotExpandEnvironmentNames')
                            }
                        }
                    } finally { if ($key) { $key.Dispose() } }
                }
            } finally { $base.Dispose() }
        }
    }
    $logonFiles = foreach ($which in @([Environment+SpecialFolder]::Startup,[Environment+SpecialFolder]::CommonStartup)) {
        $startup = [Environment]::GetFolderPath($which)
        if ($startup -and (Test-Path -LiteralPath $startup)) {
            Get-ChildItem -LiteralPath $startup -Force -File | Sort-Object Name | ForEach-Object {
                [pscustomobject]@{ Folder = $which.ToString(); Name = $_.Name; Hash = (Get-FileHash -LiteralPath $_.FullName).Hash }
            }
        }
    }
    [pscustomobject]@{ Values = @($values); Startup = @($logonFiles) } | ConvertTo-Json -Depth 7 -Compress
}

$baseline = Snapshot-Windows
function Assert-Stock([string]$stage) {
    if ([SetupObservation]::GetShellWindow() -ne $stock -or [SetupObservation]::Owner($stock) -ne $stockPid -or
        (Snapshot-Windows) -cne $baseline) {
        throw "Unexpected Windows shell, startup or folder/dialog route change: $stage"
    }
}

function Assert-OwnPackageAbsent([switch]$PreservePreferences) {
    $ownedPaths = @($exe,$shortcut,$arp,$marker)
    if (!$PreservePreferences) { $ownedPaths += $prefs }
    foreach ($file in $ownedPaths) {
        if (Test-Path -LiteralPath $file) { throw "Unexpected Shell install or preferences left at $file" }
    }
}

function Save-SetupWindow($p) {
    $hwnd = [IntPtr]::Zero
    for ($i=0; $i -lt 120; $i++) {
        $p.Refresh()
        if ($p.HasExited) { throw "V3 setup GUI exited before display: $($p.ExitCode)" }
        $hwnd = [SetupObservation]::Find($p.Id)
        if ($hwnd -ne [IntPtr]::Zero) { break }
        Start-Sleep -Milliseconds 100
    }
    if ($hwnd -eq [IntPtr]::Zero) { throw 'Expected V3 setup window.' }
    try {
        Start-Sleep -Milliseconds 450
        $r = [SetupObservation+Rect]::new()
        if (![SetupObservation]::GetWindowRect($hwnd,[ref]$r)) { throw 'Could not read the V3 setup dimensions.' }
        $bmp = [Drawing.Bitmap]::new(($r.Right-$r.Left),($r.Bottom-$r.Top))
        $graphics=[Drawing.Graphics]::FromImage($bmp)
        try {
            $graphics.CopyFromScreen($r.Left,$r.Top,0,0,$bmp.Size)
            $bmp.Save((Join-Path $out 'shell-setup-v3.png'),[Drawing.Imaging.ImageFormat]::Png)
        } finally { $graphics.Dispose(); $bmp.Dispose() }
    } finally {
        if ([SetupObservation]::Owner($hwnd) -eq $p.Id) {
            [void][SetupObservation]::PostMessageW($hwnd,0x0010,[IntPtr]::Zero,[IntPtr]::Zero)
        }
    }
    if (!$p.WaitForExit(6000)) { throw 'V3 setup did not cancel before installation.' }
}

$installed = $false
try {
    $wizard = Start-Process -FilePath $Setup -PassThru
    Save-SetupWindow $wizard
    Assert-OwnPackageAbsent
    Assert-Stock 'cancel'

    $p = Start-Process -FilePath $Setup -ArgumentList '/silent' -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw "Silent V3 install failed: $($p.ExitCode)" }
    $installed = $true
    if (!(Test-Path -LiteralPath $exe -PathType Leaf) -or !(Test-Path -LiteralPath $uninstall -PathType Leaf) -or
        !(Test-Path -LiteralPath $shortcut -PathType Leaf)) { throw 'Setup failed to lay down the files and Start shortcut.' }
    $info = Get-ItemProperty -LiteralPath $arp
    if ($info.DisplayVersion -cne $version -or $info.Publisher -cne 'native.' -or $info.InstallLocation -ine $folder) {
        throw 'Incorrect Shell ARP registration.'
    }
    $expectedBinary = (Get-FileHash -LiteralPath $Binary).Hash
    if ((Get-FileHash -LiteralPath $exe).Hash -cne $expectedBinary) { throw 'Installed Shell differs from the verified release build.' }
    if ([SetupObservation]::IconCount($exe) -lt 1) { throw 'The packaged Shell executable is missing its embedded mark.' }
    $link = $wsh.CreateShortcut($shortcut)
    if ($link.TargetPath -ine $exe -or $link.Arguments) { throw 'Start shortcut did not point to manual standalone launch.' }
    if (@(Get-Process -Name Shell -ErrorAction SilentlyContinue | Where-Object { $_.Path -ieq $exe }).Count -ne 0) {
        throw 'Silent Shell install unexpectedly launched the launcher.'
    }
    Assert-Stock 'install'

    if ((Get-Content -LiteralPath $marker -Raw).Trim() -ine $exe) { throw 'Invalid Hub marker' }
    function Check-Code($file,$arg,$expected) {
        $cli=Start-Process -FilePath $file -ArgumentList $arg -PassThru
        if (!$cli.WaitForExit(6000) -or $cli.ExitCode -ne $expected) {
            throw "$arg expected $expected, received $($cli.ExitCode) from $file"
        }
    }
    function Await-Bar($instance) {
        for ($i=0;$i -lt 160;$i++) {
            if ($instance.HasExited) { throw "Shell exited: $($instance.ExitCode)" }
            if ([SetupObservation]::Panel($instance.Id)) {
                Check-Code $exe '--status' 0
                return
            }
            Start-Sleep -Milliseconds 100
        }
        throw 'Missing Shell panel'
    }
    # Synthetic existing choices; neither session control nor uninstall should remove them.
    $settingsDir = [IO.Path]::GetDirectoryName($prefs)
    [void][IO.Directory]::CreateDirectory($settingsDir)
    [IO.File]::WriteAllText($prefs, '{"use_path":false,"pins":["fixture:закреплённое приложение"]}')
    $prefsHash=(Get-FileHash -LiteralPath $prefs).Hash
    Check-Code $exe '--status' 3
    Check-Code $exe '--disable' 0
    & pwsh -NoLogo -NoProfile -STA -File (Join-Path $PSScriptRoot 'qa-exact-bottom-bar.ps1') -Session -Exe $exe -Output (Join-Path $out 'installed')
    if ($LASTEXITCODE) { throw 'Installed taskbar/Start smoke failed' }
    Check-Code $exe '--status' 3
    Assert-Stock 'installed launch'
    $panel=Start-Process -FilePath $link.TargetPath -PassThru
    Await-Bar $panel
    Check-Code $Binary '--status' 3
    Check-Code $Binary '--disable' 0
    if ($panel.HasExited) { throw 'Copy of Shell stopped installed program' }
    Check-Code $exe '--status' 0
    Check-Code $exe '--disable' 0
    if (!$panel.WaitForExit(5000) -or $panel.ExitCode -ne 0) { throw 'Panel refused disable' }
    Check-Code $exe '--status' 3
    Check-Code $exe '--disable' 0
    Assert-Stock 'disable'
    $again=Start-Process -FilePath $exe -ArgumentList '--enable' -PassThru
    Await-Bar $again
    Assert-Stock 'reopen'
} finally {
    if ($installed -or (Test-Path -LiteralPath $uninstall -PathType Leaf)) {
        $p = Start-Process -FilePath $uninstall -ArgumentList '/silent' -Wait -PassThru
        if ($p.ExitCode -ne 0) { throw "V3 uninstall failed: $($p.ExitCode)" }
    }
}
for ($i=0; $i -lt 60 -and (Test-Path -LiteralPath $uninstall); $i++) {
    Start-Sleep -Milliseconds 150
}
Assert-OwnPackageAbsent -PreservePreferences
if ((Get-FileHash -LiteralPath $prefs).Hash -cne $prefsHash) { throw 'Existing Shell settings did not survive.' }
Assert-Stock 'uninstall'
if (!$again.WaitForExit(5000) -or $again.ExitCode -ne 0) { throw 'Uninstall did not close the active panel cleanly' }
if (Test-Path -LiteralPath $uninstall) { throw 'V3 uninstaller left its own executable.' }
[pscustomobject]@{
    SourceSHA = 'bd819443d293d78ab720c8cf6d2dc0edb92ded77'
    PreferencesByteIdentical = $true
    SetupSHA256 = $sha
    Version = $version
    ExplorerPid = $stockPid
    CancelDidNotInstall = $true
    InstalledBinaryMatchedBuild = $true
    EmbeddedNativeMark = $true
    InstalledBinarySHA256 = $expectedBinary
    Commit = $env:GITHUB_SHA
    HubMarkerMatched = $true
    CopiedBinaryIsolated = $true
    DisableAndReopen = $true
    UninstallClosedOwnPanel = $true
    StartupAndRoutesUnchanged = $true
    Uninstalled = $true
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $out 'setup-v3.json') -Encoding UTF8
