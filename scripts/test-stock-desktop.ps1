#requires -Version 7.4
# QA-only, read-only OS observation. Writes only create-new evidence files.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Baseline','AfterReturn','NextLogin')][string]$Phase,
    [Parameter(Mandatory)][string]$ExpectedSid,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ProbeSha256,
    [Parameter(Mandatory)][guid]$Run,
    [switch]$IsolatedVmWithSnapshotAndRecoveryAdmin
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Hash-Text([string]$Text) {
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($Text)))
}

function Assert-Progress($Current, $Earlier) {
    foreach ($previous in $Earlier) {
        foreach ($field in 'schema','run','lab','build','probe','layout','policy') {
            if (!$previous.$field -or $previous.$field -cne $Current.$field) {
                throw "Mismatch in $field. Check the VM, profile, build, desktop and work areas."
            }
        }
        if (!$previous.logon -or $previous.logon -ceq $Current.logon) {
            throw 'Not a different sign-in. Unlock, reconnect and Explorer restart do not count.'
        }
        if ([long]$previous.created -le 0 -or [long]$previous.created -ge [long]$Current.created) {
            throw 'No fresh Explorer instance after the earlier observation.'
        }
    }
}

function Read-StockPolicy {
    # Query the standard Winlogon locations only, without invoking an installer.
    $values = foreach ($path in @(
        'HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Policies\System',
        'HKEY_CURRENT_USER\Software\Microsoft\Windows NT\CurrentVersion\Winlogon',
        'HKEY_LOCAL_MACHINE\Software\Microsoft\Windows NT\CurrentVersion\Winlogon'
    )) {
        $value = [Microsoft.Win32.Registry]::GetValue($path, 'Shell', $null)
        if ($null -eq $value) {
            if ($path.StartsWith('HKEY_LOCAL_MACHINE')) { throw 'Missing machine shell.' }
            '<absent>'
        } elseif ($value -is [string] -and $value -ieq 'explorer.exe') {
            $value
        } else {
            throw 'Unexpected shell setting. Stop; consult the independent recovery operator.'
        }
    }
    Hash-Text ($values -join '|')
}

if (!$IsWindows -or ![Environment]::Is64BitProcess -or ![Environment]::UserInteractive) {
    throw 'Interactive Windows 11 x64 lab only.'
}
if (!$IsolatedVmWithSnapshotAndRecoveryAdmin -or $Run -eq [guid]::Empty) {
    throw 'Require isolated VM, snapshot, independent admin/console and a non-empty run ID.'
}
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if ($identity.User.Value -cne $ExpectedSid -or $ExpectedSid -notmatch '^S-1-5-21-' -or
    $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Not the designated ordinary test profile.'
}
$os = Get-CimInstance Win32_OperatingSystem -Property ProductType,BuildNumber
$edition = [Microsoft.Win32.Registry]::GetValue('HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion','EditionID','')
if ($os.ProductType -ne 1 -or [int]$os.BuildNumber -lt 22000 -or
    $edition -notin 'Professional','Enterprise','Education','IoTEnterprise') {
    throw 'Unsupported Windows client build/edition. Server and Home do not qualify.'
}
$machine = [Microsoft.Win32.Registry]::GetValue('HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Cryptography','MachineGuid','')
if (!$machine) { throw 'VM identity unavailable.' }
$probe = Join-Path $PSScriptRoot 'desktop_probe.exe'
$probeHash = (Get-FileHash -LiteralPath $probe -Algorithm SHA256).Hash
if ($probeHash -ine $ProbeSha256) { throw 'Probe does not match the independently recorded build hash.' }
$policy = Read-StockPolicy
$session = [Diagnostics.Process]::GetCurrentProcess().SessionId
if ($session -eq 0) { throw 'Refusing a service session.' }

function Sample-Desktop {
    $outcome = & $probe --observe-stock
    if ($LASTEXITCODE -ne 0 -or !$outcome) { throw 'Stock desktop not verified.' }
    $sample = $outcome | ConvertFrom-Json
    $owner = [Diagnostics.Process]::GetProcessById([int]$sample.pid)
    try {
        if ($owner.SessionId -ne $session -or $owner.StartTime.ToFileTimeUtc() -ne [long]$sample.created -or
            $owner.HasExited -or $sample.displays.Count -lt 1 -or $sample.logon.Count -ne 2) {
            throw 'Explorer identity or desktop changed.'
        }
    } finally { $owner.Dispose() }
    $sample
}

$first = Sample-Desktop
Start-Sleep -Milliseconds 1500
$last = Sample-Desktop
if (($first | ConvertTo-Json -Compress -Depth 8) -cne ($last | ConvertTo-Json -Compress -Depth 8) -or
    $policy -cne (Read-StockPolicy)) {
    throw 'Unstable observation; record no pass.'
}

$root = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) "native-shell-lab\$Run"
$record = [ordered]@{
    schema = 1; run = $Run.ToString(); phase = $Phase; utc = [DateTime]::UtcNow.ToString('o')
    lab = Hash-Text "$Run|$machine|$ExpectedSid"
    build = "$edition/$($os.BuildNumber)"; probe = $probeHash; policy = $policy
    logon = Hash-Text "$Run|$($last.logon -join ':')"
    created = $last.created; layout = ConvertTo-Json -InputObject $last.displays -Compress -Depth 6
}
$earlier = @()
foreach ($step in 'Baseline','AfterReturn','NextLogin') {
    if ($step -eq $Phase) { break }
    $file = Join-Path $root "$step.json"
    $receipt = Get-Content -LiteralPath $file -Raw | ConvertFrom-Json
    if ($receipt.phase -ine $step) { throw 'Wrong previous receipt.' }
    Assert-Progress $receipt $earlier
    $earlier += $receipt
}
Assert-Progress $record $earlier
if ($Phase -eq 'Baseline') {
    if ([IO.Directory]::Exists($root)) { throw 'Run ID in use. Choose a new run ID.' }
    [void][IO.Directory]::CreateDirectory($root)
}
$dest = Join-Path $root "$Phase.json"
$stream = [IO.File]::Open($dest, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
try {
    $bytes = [Text.Encoding]::UTF8.GetBytes(($record | ConvertTo-Json))
    $stream.Write($bytes, 0, $bytes.Length)
    $stream.Flush($true)
} finally { $stream.Dispose() }
"Observed stock desktop ($Phase); NOT proof of shell replacement. Receipt: $dest"
