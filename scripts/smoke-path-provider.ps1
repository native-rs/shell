# Byte-pinned public installer; run only after the no-Path window smoke.
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or !$env:RUNNER_TEMP) {
    throw 'The verified fixture is for a clean, disposable GitHub-hosted Windows runner only.'
}
$root = Join-Path $env:LOCALAPPDATA 'Programs\native Path Rebuilt Preview'
$exe = Join-Path $root 'current\Path.exe'
$uninstall = Join-Path $root 'Uninstall.exe'
$marker = Join-Path $env:LOCALAPPDATA 'native\components\native.path.path'
$disabled = Join-Path $env:LOCALAPPDATA 'native\components\native.path.off'
$arp = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\native.Path.Rebuilt.Preview_is1'
if ((Test-Path -LiteralPath $root) -or (Test-Path -LiteralPath $arp) -or
    (Test-Path -LiteralPath $marker) -or (Test-Path -LiteralPath $disabled)) {
    throw 'The test requires a clean profile without a registered Path.'
}

function Get-WindowsRoutes {
    $subkeys = @(
        'Software\Classes\Folder\shell\open\command',
        'Software\Classes\Folder\shell\explore\command',
        'Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command',
        'Software\Classes\CLSID\{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}\InprocServer32',
        'Software\Classes\CLSID\{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}\InprocServer32'
    )
    $snapshot = foreach ($view in 'Registry64', 'Registry32') {
        $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey('CurrentUser', $view)
        try {
            foreach ($key in $subkeys) {
                $reg = $base.OpenSubKey($key)
                try {
                    # PowerShell 5.1 does not accept a bare if statement as
                    # the value of a hashtable entry. Snapshot the same values.
                    $command = $delegate = $threading = $null
                    if ($null -ne $reg) {
                        $command = $reg.GetValue('', $null, 'DoNotExpandEnvironmentNames')
                        $delegate = $reg.GetValue('DelegateExecute', $null, 'DoNotExpandEnvironmentNames')
                        $threading = $reg.GetValue('ThreadingModel', $null, 'DoNotExpandEnvironmentNames')
                    }
                    [pscustomobject]@{
                        View = $view
                        Key = $key
                        Exists = ($null -ne $reg)
                        Command = $command
                        Delegate = $delegate
                        Threading = $threading
                    }
                } finally { if ($reg) { $reg.Dispose() } }
            }
        } finally { $base.Dispose() }
    }
    $snapshot | ConvertTo-Json -Compress
}

function Invoke-ProviderProbe([string]$expect) {
    $env:NATIVE_SHELL_PATH_FIXTURE = $expect
    $report = @(& cargo test --locked platform::windows::published_path_fixture -- --exact --ignored)
    $code = $LASTEXITCODE
    $report | Write-Host
    if ($code -ne 0 -or ($report -join [Environment]::NewLine) -notmatch '(?m)^test result: ok\. 1 passed; 0 failed;') {
        throw "Expected one successful Path provider probe: $expect"
    }
}

$setup = Join-Path $env:RUNNER_TEMP ('shell-path-0.3.72-' + [guid]::NewGuid().ToString('N') + '.exe')
$url = 'https://github.com/native-rs/path/releases/download/v0.3.72/Path-Rebuilt-Preview-Setup-0.3.72.exe'
$baseline = Get-WindowsRoutes
Invoke-ProviderProbe 'absent'
try {
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $setup
    $expected = 'bdd295adab2d2acebcce05e1d7655b0455e60ba69df5150e0c7a6501e6990e5b'
    if ((Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash -ine $expected) {
        throw 'Public Path installer no longer matches the verified fixture.'
    }
    $installed = Start-Process -FilePath $setup -ArgumentList '/silent' -PassThru -Wait
    if ($installed.ExitCode -ne 0 -or (Get-ItemProperty -LiteralPath $arp).DisplayVersion -cne '0.3.72') {
        throw 'The verified full setup did not install.'
    }
    if ((Get-WindowsRoutes) -cne $baseline) { throw 'Fixture setup changed Windows routes.' }
    Invoke-ProviderProbe $exe
    if ((Get-WindowsRoutes) -cne $baseline) { throw 'Shell changed Windows routes during detection.' }
} finally {
    if (Test-Path -LiteralPath $uninstall -PathType Leaf) {
        $removed = Start-Process -FilePath $uninstall -ArgumentList '/silent' -PassThru -Wait
        if ($removed.ExitCode -ne 0) { throw 'Could not remove the isolated fixture.' }
    }
    if (Test-Path -LiteralPath $setup -PathType Leaf) {
        Remove-Item -LiteralPath $setup
    }
    Remove-Item Env:\NATIVE_SHELL_PATH_FIXTURE -ErrorAction SilentlyContinue
}
if ((Test-Path -LiteralPath $arp) -or (Test-Path -LiteralPath $exe) -or (Get-WindowsRoutes) -cne $baseline) {
    throw 'The fixture left its installer registration, executable, or changed Windows routes.'
}
Invoke-ProviderProbe 'absent'
Remove-Item Env:\NATIVE_SHELL_PATH_FIXTURE -ErrorAction SilentlyContinue
