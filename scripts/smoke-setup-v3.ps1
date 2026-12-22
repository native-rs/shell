param(
    [Parameter(Mandatory)][string]$Setup,
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$Evidence,
    [string]$PreviousSetup
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:GITHUB_REF -cnotin @('refs/heads/main','refs/heads/release/shell-0.1.4') -or $env:GITHUB_REPOSITORY -cne 'native-rs/shell') {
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
$routes = Join-Path $env:LOCALAPPDATA 'native/Shell/routes.json'
$marker = Join-Path $env:LOCALAPPDATA 'native/components/native.shell.path'
$linkOff = Join-Path $env:LOCALAPPDATA 'native/components/native.shell.off'
$pathMarker = Join-Path $env:LOCALAPPDATA 'native/components/native.path.path'
$pathArp = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\native.Path.Rebuilt.Preview_is1'
$wsh = New-Object -ComObject WScript.Shell
foreach ($p in @($folder,$shortcut,$arp,$marker,$linkOff,$prefs,$routes,$pathMarker,$pathArp)) {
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

function Assert-OwnPackageAbsent {
    $absent=@($exe,$shortcut,$arp,$marker,$routes)
    if (!$seedHash) { $absent += $prefs }
    foreach ($file in $absent) {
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
$seedHash = $null
$oldSha = $null
$previousVersion = $null
$priorExe = $null
$offHash = $null
$preservedOff = $false
function Get-InstalledSnapshot {
    $fileRows=@(Get-ChildItem -Force -Recurse -LiteralPath $folder | Sort-Object FullName | ForEach-Object {
        $rel=[IO.Path]::GetRelativePath($folder, $_.FullName)
        if ($_.PSIsContainer) { "$rel/"; return }
        "$rel $((Get-FileHash -LiteralPath $_.FullName).Hash)"
    })
    $key=Get-Item -LiteralPath $arp
    $values=@($key.GetValueNames() | Sort-Object | ForEach-Object {
        [pscustomobject]@{Name=$_;Kind=[string]$key.GetValueKind($_);Value=$key.GetValue($_)}
    })
    $userFiles=@($prefs,$shortcut,$marker,$linkOff | ForEach-Object { "$_ $((Get-FileHash -LiteralPath $_).Hash)" })
    [ordered]@{Payload=$fileRows; Registration=$values; UserFiles=$userFiles} | ConvertTo-Json -Depth 6 -Compress
}

function Assert-Preserved {
    if (Test-Path -LiteralPath $routes) { throw 'Shell created a route preference without an explicit user choice.' }
    if ($offHash -and (!(Test-Path -LiteralPath $linkOff) -or (Get-FileHash -LiteralPath $linkOff).Hash -cne $offHash)) {
        throw 'Installer unexpectedly re-enabled the Shell link in Hub.'
    }
    if ($seedHash -and (!(Test-Path -LiteralPath $prefs) -or (Get-FileHash -LiteralPath $prefs).Hash -cne $seedHash)) {
        throw 'Existing pins/provider preferences changed.'
    }
}
try {
    $wizard = Start-Process -FilePath $Setup -PassThru
    Save-SetupWindow $wizard
    Assert-OwnPackageAbsent
    Assert-Stock 'cancel'
    if ($PreviousSetup) {
        $previous=(Resolve-Path -LiteralPath $PreviousSetup).Path
        $oldSha=(Get-FileHash -LiteralPath $previous).Hash.ToLowerInvariant()
        $previousVersion = switch -CaseSensitive ([IO.Path]::GetFileName($previous)) {
            'ShellSetup-0.1.1-x64.exe' { if ($oldSha -cne '6102c4114b7ee195bb6d6196c4691385fc98384d76cc0cf211238c82dbcdec6c') { throw 'Incorrect public 0.1.1 setup.' }; '0.1.1' }
            'ShellSetup-0.1.2-x64.exe' { if ($oldSha -cne '6a051008861aea057ac462405972177c6a20c005dada747bd500ba88d009e317') { throw 'Incorrect public 0.1.2 setup.' }; '0.1.2' }
            'ShellSetup-0.1.0-x64.exe' { if ($oldSha -cne '2a0283861c95badc1ba7d92d8f134afc6272521c3b3c73f2fd8f10ff31d81ebc') { throw 'Incorrect public 0.1.0 setup.' }; '0.1.0' }
            'ShellSetup-0.1.3-x64.exe' { if ($oldSha -cne '878f5e252be783297125fec84094a4b4862001da010711129cd636696e06f6be') { throw 'Incorrect public 0.1.3 setup.' }; '0.1.3' }
            default { throw 'Unsupported upgrade fixture.' }
        }
        if ([version]$previousVersion -ge [version]$version) { throw 'Expected an older public installer.' }
        $old=Start-Process -FilePath $previous -ArgumentList '/silent' -Wait -PassThru
        if ($old.ExitCode -ne 0) { throw 'Legacy installer failed' }
        $installed=$true
        $oldArp=Get-ItemProperty -LiteralPath $arp
        if ($oldArp.DisplayVersion -cne $previousVersion -or $oldArp.InstallLocation -ine $folder -or (Get-Content -LiteralPath $marker -Raw).Trim() -ine $exe) {
            throw "Genuine $previousVersion was not registered at the original location."
        }
        $priorExe=(Get-FileHash -LiteralPath $exe).Hash
        [void](New-Item -ItemType Directory -Force -Path (Split-Path -Parent $prefs))
        [IO.File]::WriteAllText($prefs, '{"use_path":true,"pins":["user:Sample/ShellUserPin.lnk"]}', [Text.UTF8Encoding]::new($false))
        $seedHash=(Get-FileHash -LiteralPath $prefs).Hash
        # A running old panel must stay alive if an installer is opened over it.
        $oldPanel=Start-Process -FilePath $exe -PassThru
        for ($i=0;$i -lt 100 -and !$oldPanel.HasExited -and ![SetupObservation]::Panel($oldPanel.Id);$i++) { Start-Sleep -Milliseconds 100 }
        if ($oldPanel.HasExited -or ![SetupObservation]::Panel($oldPanel.Id)) { throw "Public $previousVersion did not open its panel." }
        $blocked=Start-Process -FilePath $Setup -ArgumentList '/silent' -PassThru
        if (!$blocked.WaitForExit(20000) -or $blocked.ExitCode -eq 0 -or $oldPanel.HasExited -or
            (Get-FileHash -LiteralPath $exe).Hash -cne $priorExe -or (Get-ItemProperty -LiteralPath $arp).DisplayVersion -cne $previousVersion) {
            throw "Upgrade did not fail cleanly with active $previousVersion."
        }
        Assert-Preserved
        $stop=Start-Process -FilePath $exe -ArgumentList '--disable' -Wait -PassThru
        if ($stop.ExitCode -ne 0 -or !$oldPanel.WaitForExit(7000)) {throw 'Failed to turn off the legacy panel cleanly.'}
        Assert-Stock 'legacy release and rejected active upgrade'
        [IO.File]::WriteAllBytes($linkOff, [byte[]]::new(0))
        $offHash=(Get-FileHash -LiteralPath $linkOff).Hash
        # Replacing a busy uninstaller used to leave a new payload registered as the old version.
        # Allow reads for manifest discovery, deny writes/deletion only, then retry the SAME setup.
        $before=Get-InstalledSnapshot
        $held=[IO.File]::Open($uninstall,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
        try {
            $refused=Start-Process -FilePath $Setup -ArgumentList '/silent' -PassThru
            if (!$refused.WaitForExit(30000) -or $refused.ExitCode -eq 0) { throw "Expected refusal on locked $previousVersion uninstaller." }
        } finally { $held.Dispose() }
        if ((Get-InstalledSnapshot) -cne $before) { throw 'Rejected upgrade changed the old install tree, registration, settings, marker or shortcut.' }
        Assert-Stock 'rejected upgrade with locked uninstaller'
    }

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
    if ($PreviousSetup) {
        Assert-Preserved
        $preservedOff=$true
        # Further checks exercise direct local launch. Remove the test-only opt-out.
        Remove-Item -LiteralPath $linkOff
        $offHash=$null
        if ($expectedBinary -ceq $priorExe) { throw 'Expected a different application binary after upgrade.' }
        $entries=@(Get-ChildItem 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall' | ForEach-Object {Get-ItemProperty -LiteralPath $_.PSPath} | Where-Object {
            $_.Publisher -eq 'native.' -and ($_.DisplayName -eq 'Shell' -or $_.InstallLocation -eq $folder)
        })
        if ($entries.Count -ne 1 -or $entries[0].PSChildName -ine 'native.Shell_is1') {throw 'Duplicated or missing installed Shell registration.'}
        # The SDK requests Programs\native. whereas Windows may return the physical
        # directory as "native". Compare the leaf only AFTER enumerating this exact
        # parent and keeping only links to the installed EXE. Never deduplicate
        # by name or discard alternate entries targeting the same program.
        $linkParent=Split-Path -Parent $shortcut
        $expectedLeaf=[IO.Path]::GetFileName($shortcut)
        $links=@(Get-ChildItem -LiteralPath $linkParent -Force -File -Filter '*.lnk' | ForEach-Object {
            $candidate=$wsh.CreateShortcut($_.FullName)
            [pscustomobject]@{Name=$_.Name; FullName=$_.FullName; Target=$candidate.TargetPath; Arguments=$candidate.Arguments}
        })
        $shellLinks=@($links | Where-Object { $_.Target -ieq $exe })
        [pscustomobject]@{Requested=$shortcut; ExpectedTarget=$exe; Entries=$links} |
            ConvertTo-Json -Depth 4 | Tee-Object -FilePath (Join-Path $out 'start-entries.json') | Write-Host
        if ($shellLinks.Count -ne 1 -or $shellLinks[0].Name -ine $expectedLeaf -or $shellLinks[0].Arguments) {
            throw 'Expected one Shell.lnk without arguments targeting the installed Shell.exe in the native Start group.'
        }
    }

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
    Check-Code $exe '--status' 3
    Check-Code $exe '--disable' 0
    if ($previousVersion -in @('0.1.0','0.1.2','0.1.3')) {
        & pwsh -NoLogo -NoProfile -STA -File (Join-Path $PSScriptRoot 'qa/installed-start-search.ps1') -Exe $exe -Output (Join-Path $out 'start-enter') -PreferencesSHA $seedHash
        if ($LASTEXITCODE) {throw 'Actual Enter did not launch the expected shortcut after update.'}
        Assert-Preserved
        Assert-Stock 'search via actual installed Start'
    }
    & pwsh -NoLogo -NoProfile -STA -File (Join-Path $PSScriptRoot 'smoke-bottom-bar.ps1') -Session -Exe $exe -Output (Join-Path $out 'installed')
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
Assert-OwnPackageAbsent
Assert-Stock 'uninstall'
Assert-Preserved
if (!$again.WaitForExit(5000) -or $again.ExitCode -ne 0) { throw 'Uninstall did not close the active panel cleanly' }
if (Test-Path -LiteralPath $uninstall) { throw 'V3 uninstaller left its own executable.' }
[pscustomobject]@{
    PreviousOfficialVersion = $previousVersion
    PreviousOfficialSetupSHA256 = $oldSha
    RejectedWhileOldPanelRunning = [bool]$PreviousSetup
    LockedOldUninstallerRolledBack = [bool]$PreviousSetup
    InPlaceSingleStartEntry = [bool]$PreviousSetup
    InPlaceSingleRegistration = [bool]$PreviousSetup
    PreservedUserSettingsSHA256 = $seedHash
    NoImplicitRoutePreferences = $true
    PreservedLinkDisabled = $preservedOff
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
