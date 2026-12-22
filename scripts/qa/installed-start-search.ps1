param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Output,
    [Parameter(Mandatory)][ValidatePattern("^[0-9a-fA-F]{64}$")][string]$PreferencesSHA
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or $env:GITHUB_ACTIONS -cne 'true' -or $env:GITHUB_EVENT_NAME -cne 'push' -or $env:GITHUB_REF -cnotin @('refs/heads/main','refs/heads/release/shell-0.1.4') -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or ![Environment]::UserInteractive) {
    throw 'Disposable hosted Windows Shell setup fixture required.'
}
$Mode='candidate'
$Exe = (Resolve-Path -LiteralPath $Exe).Path
if ($Exe -ine [IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA 'Programs/native/Shell/Shell.exe'))) { throw 'Expected the installed Shell.exe.' }
New-Item -ItemType Directory -Force $Output | Out-Null
$part=[regex]::Match((Get-Content 'scripts/smoke-bottom-bar.ps1' -Raw),"(?s)Add-Type -TypeDefinition @'\r?\n(.+?)\r?\n'@")
if (!$part.Success -or $part.Groups[1].Value -notmatch 'class TaskbarSmoke') { throw 'Cannot load owned HWND test probe.' }
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -TypeDefinition $part.Groups[1].Value
[void][TaskbarSmoke]::SetProcessDPIAware()
$stock=[TaskbarSmoke]::GetShellWindow()
$stockPid=[TaskbarSmoke]::Owner($stock)
if($stock -eq [IntPtr]::Zero -or (Get-Process -Id $stockPid).ProcessName -ne 'explorer'){throw 'Stock desktop missing.'}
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

$out=(Resolve-Path -LiteralPath $Output).Path
function Assert-Explorer {
    if ([TaskbarSmoke]::GetShellWindow() -ne $stock -or [TaskbarSmoke]::Owner($stock) -ne $stockPid) {
        throw 'Stock Windows shell changed during the side-by-side test.'
    }
}


Add-Type -AssemblyName System.Windows.Forms
$tag='NativeOrder'+[Guid]::NewGuid().ToString('N')
$label=$tag+' Notes'
$programs=[Environment]::GetFolderPath([Environment+SpecialFolder]::Programs)
$fixtureRoot=Join-Path $env:RUNNER_TEMP $tag
$fixture=Join-Path $fixtureRoot 'Fixture.exe'
$source=Join-Path $fixtureRoot 'Fixture.cs'
$receipt=Join-Path $fixtureRoot 'launched.txt'
$linkPath=Join-Path $programs ($label+'.lnk')
$otherLinks=@((Join-Path $programs ('000 Helper '+$label+'.lnk')), (Join-Path $programs ($label+' Plus.lnk')))
if (@($otherLinks | Where-Object { Test-Path -LiteralPath $_ }).Count) { throw 'Fixture name collision.' }
$prefs=Join-Path $env:LOCALAPPDATA 'native/Shell/settings.json'
if ((Test-Path -LiteralPath $fixtureRoot) -or (Test-Path -LiteralPath $linkPath) -or !(Test-Path -LiteralPath $prefs -PathType Leaf) -or (Get-FileHash -LiteralPath $prefs).Hash -ine $PreferencesSHA) { throw 'Expected the seeded user preferences and a unique fixture.' }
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
    $alt=$ws.CreateShortcut($path); $alt.TargetPath=$fixture; $alt.Arguments=if($path -ceq $otherLinks[0]) { 'substring' } else { 'prefix' }; $alt.WorkingDirectory=$fixtureRoot; $alt.Save()
}
function Send-Owned([string]$keys) {
    if ([TaskbarSmoke]::GetForegroundWindow() -ne $panel -or [TaskbarSmoke]::Owner($panel) -ne $proc.Id) { throw 'Input target is not the foreground Shell panel.' }
    [Windows.Forms.SendKeys]::SendWait($keys)
    Start-Sleep -Milliseconds 180
}

$proc=$null
$rows=@()
try {
    # This disposable profile has no existing shared choice; an unrelated application's
    # choice must never recolor Shell. No Hub process or install is needed.
    $look=Join-Path $env:LOCALAPPDATA 'native/core/look.v1.txt'
    if (Test-Path -LiteralPath $look) { throw 'Refusing to overwrite an existing shared look.' }
    $null=New-Item -ItemType Directory -Force (Split-Path -Parent $look)
    $fixtureLook="theme=light`naccent.shell=rose`naccent.run=green`n"
    [IO.File]::WriteAllText($look,$fixtureLook,[Text.UTF8Encoding]::new($false))
    $proc=Start-Process -FilePath $Exe -PassThru
    $bar=Wait-For 'actual Shell bar' { if ($proc.HasExited) { throw 'Shell quit early.' }; [TaskbarSmoke]::Preview($proc.Id) }
    foreach ($case in @('literal','two-spaces','prefix','reverse')) {
        Start-Sleep -Milliseconds 500
        if (![TaskbarSmoke]::ClickButton($bar,$proc.Id,'Пуск · Shell')) { throw 'Could not click own Start button.' }
        $panel=Wait-For 'single live owned Start popup' { [TaskbarSmoke]::OpenPanel($proc.Id,$bar) }
        Start-Sleep -Seconds 3
        $typed=switch ($case) {
            'literal' { $label }
            'two-spaces' { $tag+'  Notes' }
            'prefix' { $tag+'  Not' }
            'reverse' { 'notes '+$tag }
        }
        $expected=if($case -eq 'literal') {'once'} elseif ($case -eq 'reverse') {'substring'} else {'once'}
        Send-Owned '^f'
        Send-Owned $typed
        Screenshot $panel $case
        if ($case -eq 'literal') {
            # Selected row in current Design light: #DADADA mixed at .13 with Rose #A3324A.
            # Check enough physical pixels that an icon or antialiased glyph cannot pass.
            $shot=[Drawing.Bitmap]::new((Join-Path $out 'literal.png'))
            try {
                $hits=0
                for ($y=0; $y -lt $shot.Height; $y+=4) {
                    for ($x=0; $x -lt $shot.Width; $x+=4) {
                        $px=$shot.GetPixel($x,$y)
                        if ([math]::Abs($px.R-211) -le 1 -and [math]::Abs($px.G-196) -le 1 -and [math]::Abs($px.B-199) -le 1) { $hits++ }
                    }
                }
                if ($hits -lt 100) { throw "Installed Start did not paint selected row with the saved Shell accent ($hits samples)." }
            } finally { $shot.Dispose() }
        }
        $before=if(Test-Path -LiteralPath $receipt){@(Get-Content -LiteralPath $receipt).Count}else{0}
        Send-Owned '{ENTER}'
        $null=Wait-For 'exactly one new fixture receipt' {
            if(Test-Path -LiteralPath $receipt){@(Get-Content -LiteralPath $receipt).Count -eq $before+1}
        }
        $null=Wait-For 'Start closed after launch' { ![TaskbarSmoke]::IsWindow($panel) }
        $line=@(Get-Content -LiteralPath $receipt)[-1]
        if($line -cne $expected) { throw "Case $case on $Mode opened $line (expected $expected)." }
        $rows+=[pscustomobject]@{case=$case;typed=$typed;actual=$line;expected=$expected}
        Assert-Explorer
        Write-Host "$Mode : $case -> $line"
    }
    if (@(Get-Content -LiteralPath $receipt).Count -ne 4) {throw 'Expected four launches total.'}
    [pscustomobject]@{ cases=$rows;mode=$Mode; exe_sha=(Get-FileHash $Exe).Hash.ToLowerInvariant(); os=[Environment]::OSVersion.VersionString;
        stock_desktop_unchanged=$true; launches=4; dpi=[TaskbarSmoke]::GetDpiForWindow($bar) } |
        ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $Output 'actual.json') -Encoding utf8
} finally {
    if($proc -and !$proc.HasExited){
        $disable=Start-Process $Exe -ArgumentList '--disable' -Wait -PassThru
        if ($disable.ExitCode -ne 0 -or !$proc.WaitForExit(6000)) {throw 'Could not close the owned Shell.'}
    }
    if ($fixtureLook -and (Test-Path -LiteralPath $look)) {
        if ([IO.File]::ReadAllText($look) -cne $fixtureLook) { throw 'Shell rewrote the shared preferences.' }
        Remove-Item -LiteralPath $look
    }
    foreach ($path in @($linkPath)+$otherLinks) {
        if ((Test-Path -LiteralPath $path) -and $ws.CreateShortcut($path).TargetPath -ieq $fixture) { Remove-Item -LiteralPath $path }
    }
    Assert-Explorer
}
