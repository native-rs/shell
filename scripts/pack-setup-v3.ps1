param(
    [Parameter(Mandatory)][string]$NativeSetup,
    [Parameter(Mandatory)][string]$Shell,
    [Parameter(Mandatory)][string]$Output
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Use the shared V3 Windows build for this pilot.' }
$NativeSetup = (Resolve-Path -LiteralPath $NativeSetup).Path
$Shell = (Resolve-Path -LiteralPath $Shell).Path
$repo = Split-Path $PSScriptRoot
$manifest = Join-Path $repo 'setup.json'
$m = Get-Content -LiteralPath $manifest -Raw -Encoding UTF8 | ConvertFrom-Json
$properties = @('id','name','version','summary','exe','dir','arp','display','aumid','patient','register','unregister')
$declared = @($m.PSObject.Properties.Name | Sort-Object)
if (($declared -join '|') -cne (($properties | Sort-Object) -join '|') -or
    $m.id -cne 'native.shell' -or $m.exe -cne 'Shell.exe' -or $m.dir -cne 'native\Shell' -or
    $m.arp -cne 'native.Shell_is1' -or $m.aumid -cne 'native.Shell' -or $m.display -cne 'Shell' -or
    $m.patient -ne $true -or ($m.register -join '|') -cne '--native-register' -or ($m.unregister -join '|') -cne '--native-unregister') {
    throw 'Invalid Shell per-user package.'
}
$version = (& cargo metadata --manifest-path (Join-Path $repo 'Cargo.toml') --locked --format-version 1 --no-deps | ConvertFrom-Json).packages.Where({ $_.name -ceq 'native-shell' })[0].version
if ($LASTEXITCODE -ne 0 -or $m.version -cne $version -or $version -notmatch '^\d+\.\d+\.\d+$') {
    throw 'Manifest version mismatch.'
}
if ([IO.Path]::GetFileName($Shell) -cne 'Shell.exe') { throw 'Wrong application binary.' }

$folder = New-Item -ItemType Directory -Force $Output
$stage = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ('shell-v3-stage-' + [guid]::NewGuid()))
try {
    Copy-Item -LiteralPath $Shell -Destination (Join-Path $stage.FullName 'Shell.exe')
    Copy-Item -LiteralPath (Join-Path $repo 'THIRD_PARTY_NOTICES.md') -Destination $stage.FullName
    foreach ($rel in 'assets/gpui-apache.txt','vendor/native-ui/src/gpui_kit/INPUT-LICENSE','vendor/native-ui/icons/LICENSE','vendor/native-ui/assets/fonts/OFL.txt') {
        $dest = Join-Path $stage.FullName (Split-Path $rel -Parent)
        [void](New-Item -ItemType Directory -Force -Path $dest)
        Copy-Item -LiteralPath (Join-Path $repo $rel) -Destination $dest
    }
    $asset = Join-Path $folder.FullName "ShellSetup-$version-x64.exe"
    if (Test-Path -LiteralPath $asset) { throw 'Choose a clean output directory.' }
    # native-setup is a GUI-subsystem PE on Windows. Do not rely on the
    # PowerShell caller to wait for it: the finally block owns its input files.
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $NativeSetup
    $start.WorkingDirectory = $folder.FullName
    $start.UseShellExecute = $false
    foreach ($arg in @('pack','--manifest',$manifest,'--payload',$stage.FullName,'--out',$asset,'--program',$NativeSetup)) {
        $start.ArgumentList.Add($arg)
    }
    $process = [Diagnostics.Process]::Start($start)
    try {
        $process.WaitForExit()
        $exitCode = $process.ExitCode
    } finally {
        $process.Dispose()
    }
    if ($exitCode -ne 0 -or !(Test-Path -LiteralPath $asset -PathType Leaf) -or
        (Get-Item -LiteralPath $asset).Length -eq 0) {
        throw "Shared V3 packing failed (exit $exitCode; expected $asset)."
    }
    $name = [IO.Path]::GetFileName($asset)
    $hash = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath (Join-Path $folder.FullName 'SHA256SUMS.txt') -Encoding ASCII -Value "$hash  $name"
    Write-Output $asset
} finally {
    Remove-Item -LiteralPath $stage.FullName -Recurse -Force
}
