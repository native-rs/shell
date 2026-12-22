param([Parameter(Mandatory)][string]$Base,[Parameter(Mandatory)][string]$Candidate,[Parameter(Mandatory)][string]$Output)
$ErrorActionPreference='Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or
    $env:GITHUB_REF -cne 'refs/heads/qa/start-current-integration' -or
    [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') { throw 'Disposable hosted QA branch only.' }
# Use the same physical mouse probe used for the previous immutable snapshot benchmark.
$smoke=Get-Content -LiteralPath 'scripts/smoke-bottom-bar.ps1' -Raw
$part=[regex]::Match($smoke,"(?s)Add-Type -TypeDefinition @'\r?\n(.+?)\r?\n'@")
if (!$part.Success -or $part.Groups[1].Value -notmatch 'class TaskbarSmoke') { throw 'Cannot load owned HWND test probe.' }
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -TypeDefinition $part.Groups[1].Value
[void][TaskbarSmoke]::SetProcessDPIAware()
$stock=[TaskbarSmoke]::GetShellWindow()
$explorer=[TaskbarSmoke]::Owner($stock)
if ((Get-Process -Id $explorer).Name -ne 'explorer') { throw 'Stock Windows desktop missing.' }
$out=(New-Item -ItemType Directory -Force -Path $Output).FullName
$mark='Пуск · Shell'
$settings=Join-Path $env:LOCALAPPDATA 'native/Shell/settings.json'
if (Test-Path -LiteralPath $settings) { throw 'Expected a fresh Shell profile.' }
$results=[ordered]@{os=[Environment]::OSVersion.VersionString; app_windows=@(); mutation=[ordered]@{}; explorer_pid=$explorer}

function Wait-For([string]$What,[scriptblock]$Test,[int]$Seconds=10) {
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do {
        [Windows.Forms.Application]::DoEvents()
        $value=& $Test
        if (($value -is [IntPtr] -and $value -ne [IntPtr]::Zero) -or ($value -isnot [IntPtr] -and $value)) { return $value }
        Start-Sleep -Milliseconds 15
    } while ($clock.Elapsed.TotalSeconds -lt $Seconds)
    throw "Timeout: $What"
}
function Screenshot([IntPtr]$H,[string]$File) {
    $rect=[TaskbarSmoke+Rect]::new()
    if (![TaskbarSmoke]::GetWindowRect($H,[ref]$rect)) { throw 'Missing real window rectangle.' }
    $img=[Drawing.Bitmap]::new($rect.Right-$rect.Left,$rect.Bottom-$rect.Top)
    $dc=[Drawing.Graphics]::FromImage($img)
    try { $dc.CopyFromScreen($rect.Left,$rect.Top,0,0,$img.Size); $img.Save($File,[Drawing.Imaging.ImageFormat]::Png) }
    finally { $dc.Dispose(); $img.Dispose() }
}
function Read-Report([string]$Dir,[int]$N,[string]$Mode) {
    $file=Join-Path $Dir "$N-$Mode.json"
    Wait-For "$N $Mode frame" {
        if (Test-Path -LiteralPath $file) {
            try { Get-Content -LiteralPath $file -Raw | ConvertFrom-Json -ErrorAction Stop } catch { $false }
        }
    }
}
function Start-Test([string]$Exe,[string]$Name) {
    $dir=(New-Item -ItemType Directory -Force -Path (Join-Path $out $Name)).FullName
    $env:NATIVE_SHELL_QA_VIS=$dir
    $proc=Start-Process -FilePath $Exe -ArgumentList '--enable' -PassThru
    $bar=Wait-For 'exactly one owned Shell bar' { if ($proc.HasExited) { throw "Shell exited: $($proc.ExitCode)" }; [TaskbarSmoke]::Preview($proc.Id) }
    [pscustomobject]@{ Proc=$proc; Bar=$bar; Dir=$dir }
}
function Open-Panel($T) {
    if (![TaskbarSmoke]::ClickButton($T.Bar,$T.Proc.Id,$mark)) { throw 'Cannot click owned Start mark.' }
    $panel=Wait-For 'owned Start panel' { [TaskbarSmoke]::OpenPanel($T.Proc.Id,$T.Bar) }
    if (![TaskbarSmoke]::Responsive($panel)) { throw 'Closed or unresponsive popup.' }
    $panel
}
function Close-Panel($T,[IntPtr]$H) {
    if (![TaskbarSmoke]::ClickButton($T.Bar,$T.Proc.Id,$mark)) { throw 'Cannot close owned panel.' }
    $null=Wait-For 'popup closed' { ![TaskbarSmoke]::IsWindow($H) }
}
function Stop-Test($T) {
    if (!$T.Proc.HasExited -and ![TaskbarSmoke]::CloseOwned($T.Bar,$T.Proc.Id)) { throw 'Cannot close exact owned bar.' }
    if (!$T.Proc.WaitForExit(6000)) { throw 'Owned Shell process did not finish normally.' }
    if ([TaskbarSmoke]::GetShellWindow() -ne $stock -or [TaskbarSmoke]::Owner($stock) -ne $explorer) { throw 'Explorer changed.' }
}
function Send-Text([IntPtr]$H,[string]$Text) {
    $null=Wait-For 'owned popup is foreground for real keypress' { [TaskbarSmoke]::GetForegroundWindow() -eq $H }
    [Windows.Forms.SendKeys]::SendWait($Text)
}

$plan=@($Base,$Candidate,$Candidate,$Base)
$allNames=$null
for ($group=0; $group -lt $plan.Length; $group++) {
    $candidateMode=$group -in @(1,2)
    $test=Start-Test $plan[$group] "abba-$group"
    try {
        $samples=@()
        for ($i=0; $i -lt 7; $i++) {
            $h=Open-Panel $test
            $first=Read-Report $test.Dir $i 'first'
            $live=if ($candidateMode) { Read-Report $test.Dir $i 'live' } else { $first }
            $names=($live.apps | ConvertTo-Json -Compress -Depth 4)
            if (!$live.apps.Count -or (($first.apps | ConvertTo-Json -Compress -Depth 4) -cne $names)) { throw 'Cold/warm display differs from current catalogue without inputs.' }
            if (!$allNames) { $allNames=$names }
            elseif ($allNames -cne $names) { throw 'Comparison invalid: fixture catalogue drifted.' }
            if ($i -eq 6) { Screenshot $h (Join-Path $test.Dir 'last-visible.png') }
            $samples += [ordered]@{ cycle=$i; first_us=$first.us; fresh_us=$live.us; apps=$first.apps.Count }
            Close-Panel $test $h
        }
        $test.Proc.Refresh(); $cpu0=$test.Proc.CPU
        $clock=[Diagnostics.Stopwatch]::StartNew()
        Start-Sleep -Seconds 6
        $test.Proc.Refresh()
        $results.app_windows += [ordered]@{group=$group; candidate=$candidateMode; samples=$samples; idle_cpu_ms=[math]::Round(($test.Proc.CPU-$cpu0)*1000,3); idle_elapsed_ms=$clock.Elapsed.TotalMilliseconds; closed_private_bytes=$test.Proc.PrivateMemorySize64; dpi=[TaskbarSmoke]::GetDpiForWindow($test.Bar)}
    } finally { Stop-Test $test }
    $results | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath (Join-Path $out 'results.json') -Encoding utf8
}

$wsh=New-Object -ComObject WScript.Shell
$programs=[Environment]::GetFolderPath([Environment+SpecialFolder]::Programs)
$fixture=Join-Path $programs ('Native QA Reopen ' + [guid]::NewGuid().ToString('N'))
$null=New-Item -ItemType Directory -Path $fixture
$shellTest=$null
function Shortcut([string]$Title,[string]$Marker) {
    $dest=Join-Path $fixture "$Title.lnk"
    $shortcut=$wsh.CreateShortcut($dest)
    $shortcut.TargetPath=$env:ComSpec
    $shortcut.Arguments='/d /c echo test>"' + $Marker + '"'
    $shortcut.WindowStyle=7
    $shortcut.Save()
    $dest
}
try {
    $badMarker=Join-Path $out 'wrong-launch.txt'
    $goodMarker=Join-Path $out 'new-launch.txt'
    $gone=Shortcut 'NativeQAGone' $badMarker
    $null=Shortcut 'NativeQAGone Helper' $badMarker
    $edit=Shortcut 'NativeQAEdit' $badMarker
    $shellTest=Start-Test $Candidate 'mutation'
    $h=Open-Panel $shellTest
    $old=Read-Report $shellTest.Dir 0 'live'
    $goneRow=@($old.apps | Where-Object { $_[0] -ceq 'NativeQAGone' })
    if ($goneRow.Count -ne 1 -or $old.pins.Count) { throw 'Missing synthetic starting state.' }
    Close-Panel $shellTest $h

    Remove-Item -LiteralPath $gone, $edit
    $null=Shortcut 'NativeQAEdit' ($badMarker + '.changed-target')
    $null=Shortcut 'NativeQAAdded' $goodMarker
    $null=New-Item -ItemType Directory -Force -Path (Split-Path $settings)
    '{"use_path":false,"pins":[]}' | Set-Content -LiteralPath $settings -Encoding ascii
    $hold=Join-Path $shellTest.Dir 'hold-refresh'
    New-Item -ItemType File -Path $hold | Out-Null
    # Reopen twice with the previous discovery worker still held. Only the
    # last popup should apply the fresh scan after the gate is released.
    foreach($cycle in @(1,2)) {
        $h=Open-Panel $shellTest
        $null=Read-Report $shellTest.Dir $cycle 'first'
        Close-Panel $shellTest $h
    }
    $h=Open-Panel $shellTest
    $paint=Read-Report $shellTest.Dir 3 'first' 
    if (@($paint.apps | Where-Object { $_[0] -ceq 'NativeQAGone' }).Count -ne 1) { throw 'Old pinned identity not present in first frame.' }
    Send-Text $h 'NativeQAGone{ENTER}'
    Start-Sleep -Milliseconds 250
    if (![TaskbarSmoke]::IsWindow($h) -or (Test-Path -LiteralPath $badMarker)) { throw 'Removed item launched a program.' }
    Send-Text $h '{ESC}NativeQAEdit{ENTER}'
    Start-Sleep -Milliseconds 250
    if (![TaskbarSmoke]::IsWindow($h) -or (Test-Path -LiteralPath ($badMarker + '.changed-target'))) { throw 'Changed shortcut ran from stale row.' }
    $addedPlaceholder=@($old.apps | Where-Object { $_[0] -ceq 'NativeQAGone Helper' })
    if ($addedPlaceholder.Count -ne 1) { throw 'Missing pinned helper.' }
    @{use_path=$false; pins=@($addedPlaceholder[0][1])} | ConvertTo-Json -Compress | Set-Content -LiteralPath $settings -Encoding ascii
    Remove-Item -LiteralPath $hold
    $latest=Read-Report $shellTest.Dir 3 'live'
    if (@($latest.apps | Where-Object { $_[0] -ceq 'NativeQAGone' }).Count -ne 0 -or
        @($latest.apps | Where-Object { $_[0] -ceq 'NativeQAAdded' }).Count -ne 1 -or
        $latest.pins.Count -ne 1 -or $latest.pins[0] -cne $addedPlaceholder[0][1]) { throw 'Same popup missed add/remove or refreshed pins.' }
    Send-Text $h '{ESC}'
    Start-Sleep -Milliseconds 120
    Screenshot $h (Join-Path $shellTest.Dir 'updated-pins.png')
    Send-Text $h 'NativeQAAdded{ENTER}'
    $null=Wait-For 'new actual shortcut launched' { Test-Path -LiteralPath $goodMarker }
    $null=Wait-For 'popup closes when launching new app' { ![TaskbarSmoke]::IsWindow($h) }
    if (Test-Path -LiteralPath $badMarker) { throw 'Unwanted shortcut ran.' }
    $results.mutation=[ordered]@{rapid_reopens=2; removed_not_launched=$true; rewritten_not_launched=$true; new_real_launch=$true; external_pin_visible=$true; installed_apps_before=$old.apps.Count; installed_apps_after=$latest.apps.Count}
} finally {
    if ($shellTest) { Stop-Test $shellTest }
    if (Test-Path -LiteralPath $settings) { Remove-Item -LiteralPath $settings }
    Remove-Item -LiteralPath $fixture -Recurse -Force
    [TaskbarSmoke]::RestoreCursor()
}
$results | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath (Join-Path $out 'results.json') -Encoding utf8
$results | ConvertTo-Json -Depth 7
