param([Parameter(Mandatory)][string]$Shell,[Parameter(Mandatory)][string]$Guard,[Parameter(Mandatory)][string]$Fallback,[Parameter(Mandatory)][string]$Output)
$ErrorActionPreference='Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or
    $env:GITHUB_REF -cne 'refs/heads/qa/workspace-owned-reset' -or
    [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') { throw 'Disposable hosted workspace lab only.' }
$Shell=(Resolve-Path -LiteralPath $Shell).Path; $Guard=(Resolve-Path -LiteralPath $Guard).Path; $Fallback=(Resolve-Path -LiteralPath $Fallback).Path
if ([IO.Path]::GetFileName($Shell) -cne 'Shell.exe' -or [IO.Path]::GetFileName($Guard) -cne 'ShellGuard.exe' -or
    [IO.Path]::GetFileName($Fallback) -cnotmatch '^owned_lifecycle-[a-f0-9]+\.exe$') { throw 'Refusing to run any non-fixture program.' }
$part=[regex]::Match((Get-Content 'scripts/smoke-bottom-bar.ps1' -Raw),"(?s)Add-Type -TypeDefinition @'\r?\n(.+?)\r?\n'@")
if (!$part.Success -or $part.Groups[1].Value -notmatch 'class TaskbarSmoke') { throw 'Cannot load owned HWND test probe.' }
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -TypeDefinition $part.Groups[1].Value
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class WorkspaceSmoke {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string cls,string title);
    public static IntPtr FindTitle(string title) { return FindWindow(null,title); }
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
}
'@
[void][TaskbarSmoke]::SetProcessDPIAware()
$out=(New-Item -ItemType Directory -Force -Path $Output).FullName
function Wait-For([string]$What,[scriptblock]$Test,[int]$Seconds=10) {
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do {
        [Windows.Forms.Application]::DoEvents()
        $value=& $Test
        if (($value -is [IntPtr] -and $value -ne [IntPtr]::Zero) -or ($value -isnot [IntPtr] -and $value)) { return $value }
        Start-Sleep -Milliseconds 35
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
    $desktop=[TaskbarSmoke]::GetShellWindow(); $taskbar=[TaskbarSmoke]::StockTaskbar()
    if ($desktop -eq [IntPtr]::Zero -or $taskbar -eq [IntPtr]::Zero -or ![TaskbarSmoke]::Responsive($taskbar)) { throw 'Stock Windows shell is not responding.' }
    $p=[TaskbarSmoke]::Owner($desktop); $b=[TaskbarSmoke]::Owner($taskbar)
    if ((Get-Process -Id $p).Name -ne 'explorer' -or (Get-Process -Id $b).Name -ne 'explorer') { throw 'Expected stock Explorer for both desktop and taskbar.' }
    $win=[TaskbarSmoke]::Work($taskbar)
    $hk='Software\Microsoft\Windows NT\CurrentVersion\Winlogon'
    [ordered]@{
        desktop=$desktop.ToInt64();taskbar=$taskbar.ToInt64();explorer_pid=$p;taskbar_pid=$b
        work=@($win.Left,$win.Top,$win.Right,$win.Bottom)
        machine_shell=[Microsoft.Win32.Registry]::GetValue("HKEY_LOCAL_MACHINE\$hk",'Shell',$null)
        user_shell=[Microsoft.Win32.Registry]::GetValue("HKEY_CURRENT_USER\$hk",'Shell',$null)
    }
}
$before=Stock-Receipt
$proof=[ordered]@{os=[Environment]::OSVersion.VersionString; shell_sha256=(Get-FileHash $Shell).Hash; guard_sha256=(Get-FileHash $Guard).Hash; baseline=$before; reset_cycles=@()}
$stdin=Join-Path $env:RUNNER_TEMP 'native-workspace-test-stdin.txt'
$stdout=Join-Path $env:RUNNER_TEMP 'native-workspace-test-stdout.txt'
'Not a lifetime pipe' | Set-Content -LiteralPath $stdin -Encoding ascii
$bare=Start-Process -FilePath $Shell -ArgumentList '--supervised-workspace-preview' -RedirectStandardInput $stdin -RedirectStandardOutput $stdout -PassThru
if (!$bare.WaitForExit(6000) -or $bare.ExitCode -ne 1) { throw 'Unowned preview unexpectedly ran without its guard.' }
$proof.raw_entry_rejected=$true
$proof | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'workspace-proof.json') -Encoding utf8
Write-Host 'PASS: standalone call with disk handles was rejected'
for ($i=1; $i -le 2; $i++) {
    $journal=Join-Path $env:RUNNER_TEMP "native-workspace-journal-$i.json"
    $sentinel=Join-Path $env:RUNNER_TEMP "native-workspace-stock-sentinel-$i.txt"
    $config=Join-Path $env:RUNNER_TEMP "native-workspace-config-$i.json"
    if ((Test-Path -LiteralPath $journal) -or (Test-Path -LiteralPath $sentinel)) { throw 'Use an unused fixture path.' }
    [ordered]@{
        native=[ordered]@{executable=$Shell;arguments=@('--supervised-workspace-preview')}
        stock=[ordered]@{executable=$Fallback;arguments=@('--owned-child-fixture','stock',$sentinel)}
        journal=$journal
    } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $config -Encoding UTF8NoBOM
    $monitor=Start-Process -FilePath $Guard -ArgumentList @('--config',('"{0}"' -f $config)) -PassThru
    $owned=$null
    try {
        $owned=Wait-For 'actual Shell.exe parented by this test guard' {
            if ($monitor.HasExited) { throw "Guard exited: $($monitor.ExitCode)" }
            $processes=@(Get-CimInstance -ClassName Win32_Process -Filter "Name='Shell.exe' AND ParentProcessId=$($monitor.Id)" | Where-Object { $_.ExecutablePath -ieq $Shell })
            if ($processes.Count -eq 1) { Get-Process -Id $processes[0].ProcessId }
        }
        $bar=Wait-For 'owned panel' { [TaskbarSmoke]::Preview($owned.Id) }
        $workspace=Wait-For 'owned independent workspace window' {
            $h=[WorkspaceSmoke]::FindTitle('native. / Shell Workspace Lab')
            if ($h -ne [IntPtr]::Zero -and [WorkspaceSmoke]::IsWindowVisible($h) -and [TaskbarSmoke]::Owner($h) -eq $owned.Id) { return $h }
        }
        if (!$bar -or $workspace -eq $bar -or ![TaskbarSmoke]::Responsive($bar) -or ![TaskbarSmoke]::Responsive($workspace)) { throw 'Expected two distinct responsive owned surfaces.' }
        if ((Stock-Receipt | ConvertTo-Json -Compress) -cne ($before | ConvertTo-Json -Compress)) { throw 'Stock Windows changed during workspace start.' }
        Start-Sleep -Milliseconds 200
        Screenshot $workspace "workspace-$i"
        Write-Host "PASS: cycle $i owns a real workspace and panel with untouched stock Explorer"
        if (![TaskbarSmoke]::ClickButton($bar,$owned.Id,'Пуск · Shell')) { throw 'No physical interaction with the owned panel.' }
        $popup=Wait-For 'real Start opened from the workspace panel' {
            $current=[TaskbarSmoke]::GetForegroundWindow()
            if ($current -eq $bar -or $current -eq $workspace -or [TaskbarSmoke]::Owner($current) -ne $owned.Id) { return $false }
            $r=[TaskbarSmoke+Rect]::new()
            if ([TaskbarSmoke]::GetWindowRect($current,[ref]$r) -and ($r.Right-$r.Left) -ge 300 -and ($r.Bottom-$r.Top) -ge 230) { return $current }
        }
        Screenshot $popup "workspace-start-$i"
        Write-Host "PASS: cycle $i opened its own Start by real click"
        # External reset: only the Process object created as $monitor above; not a
        # name/PID search, no signalling the Shell UI, no unrelated process kill.
        if ($monitor.HasExited -or $monitor.Path -ine $Guard) { throw 'Not our still-running guard.' }
        # Hold the exact child's process handle before stopping Guard. A Process
        # resolved by PID can otherwise lose the exit-code handle if the child
        # exits between the stop and WaitForExit calls.
        if ($owned.HasExited -or $owned.Path -ine $Shell -or $owned.Handle -eq [IntPtr]::Zero) {
            throw 'Cannot retain the exact owned child process handle before reset.'
        }
        $clock=[Diagnostics.Stopwatch]::StartNew()
        $monitor.Kill()
        $monitorExited=$monitor.WaitForExit(3000)
        $childExited=$owned.WaitForExit(6000)
        $exitCode=if ($childExited) { $owned.ExitCode } else { $null }
        $ms=$clock.ElapsedMilliseconds
        $proof.last_reset_checkpoint=[ordered]@{
            cycle=$i; guard_exited=$monitorExited; child_exited=$childExited;
            child_exit=$exitCode; elapsed_ms=$ms;
            any_owned_window_left=([TaskbarSmoke]::IsWindow($bar) -or [TaskbarSmoke]::IsWindow($workspace) -or [TaskbarSmoke]::IsWindow($popup))
        }
        $proof | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'workspace-proof.json') -Encoding utf8
        Write-Host ('RESET: '+($proof.last_reset_checkpoint | ConvertTo-Json -Compress))
        if (!$monitorExited -or !$childExited -or $exitCode -ne 74) {
            throw 'External reset did not close the exact owned Shell with lifetime-pipe exit.'
        }
        foreach ($h in $bar,$workspace,$popup) { if ([TaskbarSmoke]::IsWindow($h)) { throw 'An owned window survived reset.' } }
        if ((Test-Path -LiteralPath $sentinel) -or (Stock-Receipt | ConvertTo-Json -Compress) -cne ($before | ConvertTo-Json -Compress)) { throw 'Stock Explorer changed or the synthetic fallback erroneously ran.' }
        $proof.reset_cycles += [ordered]@{cycle=$i;owned_pid=$owned.Id;owned_workspace=$workspace.ToInt64();owned_panel=$bar.ToInt64();owned_start=$popup.ToInt64();external_reset_ms=$ms;child_exit=$owned.ExitCode;stock_unchanged=$true;fallback_not_started=$true}
        $proof | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'workspace-proof.json') -Encoding utf8
        Write-Host "PASS: cycle $i external reset took $ms ms and left stock Windows unchanged"
    } finally {
        if (!$monitor.HasExited -and $monitor.Path -ieq $Guard) { $monitor.Kill(); $null=$monitor.WaitForExit(3000) }
        if ($null -ne $owned) { $owned.Dispose() }
        $monitor.Dispose()
    }
}
[TaskbarSmoke]::RestoreCursor()
$proof | ConvertTo-Json -Depth 6
