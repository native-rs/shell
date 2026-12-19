# Read-only fixture check. This script never modifies a Windows feature,
# user account, launcher assignment, registry entry, or VM checkpoint.
param(
    [Parameter(Mandatory=$true)]
    [ValidatePattern('^[a-zA-Z0-9._-]{3,80}$')]
    [string]$SnapshotId
)
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'The launcher fixture must be a Windows 11 Enterprise guest.'
}
if ($env:GITHUB_ACTIONS -or $env:RUNNER_ENVIRONMENT) {
    throw 'Hosted actions are not the approved interactive VM.'
}
$os=Get-CimInstance Win32_OperatingSystem
$computer=Get-CimInstance Win32_ComputerSystem
$nt=Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
$cpu=@(Get-CimInstance Win32_Processor)
if ($os.ProductType -ne 1 -or [int]$os.BuildNumber -lt 22000 -or
    $nt.EditionID -cnotmatch '^Enterprise(N|S|SN|Eval|NEval|SEval)?$' -or
    $cpu.Count -eq 0 -or @($cpu | Where-Object Architecture -NE 9).Count -ne 0) {
    throw 'Wrong OS edition/build or CPU: expected Windows 11 Enterprise x64 guest.'
}
if ($computer.PartOfDomain) { throw 'Refusing a domain-joined fixture.' }
if (("{0} {1}" -f $computer.Manufacturer,$computer.Model) -notmatch 'Virtual Machine|VMware|VirtualBox|QEMU|KVM|Parallels') {
    throw 'No ordinary virtual machine model observed. No approved guest confirmed.'
}
if (-not [Environment]::UserInteractive -or $env:SESSIONNAME -ne 'Console') {
    throw 'Use the authenticated guest display on the console, not this remote/noninteractive session.'
}
if ((Get-Process -Id $PID).SessionId -eq 0) { throw 'Session 0 is not a desktop fixture.' }
$launcherFeature = Get-WindowsOptionalFeature -Online -FeatureName Client-EmbeddedShellLauncher
if ($launcherFeature.State -ne 'Disabled') {
    throw "Expected a clean baseline with the optional feature disabled, got $($launcherFeature.State)."
}
# The checkpoint ID is a record supplied by the operator. Its real existence
# and restorability have to be verified at the hypervisor, never inferred here.
[ordered]@{
    ok = $true
    scope = 'read-only preflight; no approval or proof of checkpoint restoration'
    edition = $nt.EditionID
    windows_build = "$($os.BuildNumber).$($nt.UBR)"
    virtual_model = $computer.Model
    console = $env:SESSIONNAME
    optional_feature_state = [string]$launcherFeature.State
    supplied_checkpoint = $SnapshotId
} | ConvertTo-Json -Compress
