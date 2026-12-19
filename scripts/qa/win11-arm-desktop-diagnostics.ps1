# Windows desktop capability diagnostic only. No shell registration, registry
# set, feature enable, elevation, account changes, or component installation.
param()
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_ARCH -ne 'ARM64' -or $env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or
    $env:GITHUB_REF -cne 'refs/heads/qa/win11-arm-desktop-diagnostics') {
    throw 'Only the disposable standard Windows 11 ARM64 GitHub lab may run this probe.'
}
if ([Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') { throw 'Expected STA.' }
$os=Get-CimInstance Win32_OperatingSystem
$cv=Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
$featureResult=[ordered]@{name='Client-EmbeddedShellLauncher'; state='not-observed'; error_code=$null; wesl_class_visible=$false}
try {
    $feature=Get-WindowsOptionalFeature -Online -FeatureName 'Client-EmbeddedShellLauncher' -ErrorAction Stop
    if ($feature) { $featureResult.state=[string]$feature.State }
} catch {
    $featureResult.error_code=$_.FullyQualifiedErrorId
}
try {
    $featureResult.wesl_class_visible=[bool](Get-CimClass -Namespace root/standardcimv2/embedded -ClassName WESL_UserSetting -ErrorAction Stop)
} catch {}

Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class OwnWindowDiag
{
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("kernel32.dll")] public static extern uint WTSGetActiveConsoleSessionId();
    [DllImport("user32.dll")] public static extern IntPtr GetProcessWindowStation();
    [DllImport("user32.dll")] public static extern IntPtr GetThreadDesktop(uint id);
    [DllImport("user32.dll",SetLastError=true)] public static extern IntPtr OpenInputDesktop(uint f, bool i, uint desired);
    [DllImport("user32.dll")] public static extern bool CloseDesktop(IntPtr desk);
    [DllImport("user32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    static extern bool GetUserObjectInformation(IntPtr handle,int index,StringBuilder buffer,int bytes,out uint needed);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern IntPtr GetFocus();
    [DllImport("user32.dll")] public static extern IntPtr GetShellWindow();
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls,string name);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr handle,out uint pid);
    [DllImport("user32.dll",SetLastError=true)] static extern uint SendInput(uint count,INPUT[] input,int size);
    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT {public int x,y;public uint data,flags,time;public UIntPtr extra;}
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT {public ushort vk,scan;public uint flags,time; public UIntPtr extra;}
    [StructLayout(LayoutKind.Explicit)] struct UNION
    {
        [FieldOffset(0)] public MOUSEINPUT m;
        [FieldOffset(0)] public KEYBDINPUT k;
    }
    [StructLayout(LayoutKind.Sequential)] struct INPUT {public uint type;public UNION value;}
    public static string Name(IntPtr handle) {
        if (handle==IntPtr.Zero) return null;
        var b=new StringBuilder(128); uint size;
        return GetUserObjectInformation(handle,2,b,b.Capacity*2,out size) ? b.ToString() : null;
    }
    public static uint Owner(IntPtr handle) {
        if (handle==IntPtr.Zero) return 0;
        uint p; GetWindowThreadProcessId(handle,out p); return p;
    }
    public static int ProbeOwnFocusedForm(IntPtr ours) {
        // Never send keys to a foreign HWND or to a different input desktop.
        if (ours==IntPtr.Zero || GetForegroundWindow()!=ours || GetFocus()!=ours) return -1;
        var pair=new INPUT[2];
        pair[0].type=pair[1].type=1; // keyboard
        pair[0].value.k.vk=pair[1].value.k.vk=0x87; // F24, no text
        pair[1].value.k.flags=2; // key up
        return (int)SendInput(2,pair,Marshal.SizeOf(typeof(INPUT)));
    }
}
'@
function Test-ExplorerOwner([IntPtr]$Hwnd) {
    $owner=[OwnWindowDiag]::Owner($Hwnd)
    if ($owner -eq 0) { return $false }
    $process=Get-Process -Id $owner -ErrorAction SilentlyContinue
    return ($null -ne $process -and $process.ProcessName -ieq 'explorer')
}

$current=[OwnWindowDiag]::GetThreadDesktop([OwnWindowDiag]::GetCurrentThreadId())
$station=[OwnWindowDiag]::Name([OwnWindowDiag]::GetProcessWindowStation())
$threadDesktop=[OwnWindowDiag]::Name($current)
$inputHandle=[OwnWindowDiag]::OpenInputDesktop(0,$false,1)
$inputOpenError=if ($inputHandle -eq [IntPtr]::Zero) { [Runtime.InteropServices.Marshal]::GetLastWin32Error() } else { $null }
$inputDesktop=$null
if ($inputHandle -ne [IntPtr]::Zero) {
    try { $inputDesktop=[OwnWindowDiag]::Name($inputHandle) } finally { [void][OwnWindowDiag]::CloseDesktop($inputHandle) }
}
$beforeShell=[OwnWindowDiag]::GetShellWindow()
$beforeBar=[OwnWindowDiag]::FindWindow('Shell_TrayWnd',$null)
$inputProof=[ordered]@{visible=$false; exact_foreground=$false; exact_focus=$false; f24_send_count=-1; f24_received=$false; probe_run=$false}
if ($station -ieq 'WinSta0' -and $inputDesktop -and $inputDesktop -ceq $threadDesktop -and $inputDesktop -ieq 'Default') {
    $inputProof.probe_run=$true
    $form=[Windows.Forms.Form]::new()
    $form.Text='Disposable Shell input diagnostic'
    $form.StartPosition='CenterScreen'
    $form.ClientSize=[Drawing.Size]::new(280,100)
    $form.ShowInTaskbar=$false
    $form.KeyPreview=$true
    $script:probeReceived=$false
    $form.Add_KeyDown({
        if ($_.KeyCode -eq [Windows.Forms.Keys]::F24) { $script:probeReceived=$true; $_.Handled=$true }
    })
    try {
        $form.Show()
        $form.Activate()
        $deadline=[DateTime]::UtcNow.AddSeconds(2)
        do {
            [Windows.Forms.Application]::DoEvents()
            if ([OwnWindowDiag]::GetForegroundWindow() -eq $form.Handle -and
                [OwnWindowDiag]::GetFocus() -eq $form.Handle) { break }
            Start-Sleep -Milliseconds 25
        } while ([DateTime]::UtcNow -lt $deadline)
        $inputProof.visible=$form.Visible
        $inputProof.exact_foreground=([OwnWindowDiag]::GetForegroundWindow() -eq $form.Handle)
        $inputProof.exact_focus=([OwnWindowDiag]::GetFocus() -eq $form.Handle)
        if ($inputProof.exact_foreground -and $inputProof.exact_focus) {
            $inputProof.f24_send_count=[OwnWindowDiag]::ProbeOwnFocusedForm($form.Handle)
            $deadline=[DateTime]::UtcNow.AddSeconds(1)
            do {
                [Windows.Forms.Application]::DoEvents()
                if ($script:probeReceived) { break }
                Start-Sleep -Milliseconds 25
            } while ([DateTime]::UtcNow -lt $deadline)
            $inputProof.f24_received=$script:probeReceived
        }
    } finally { $form.Close(); $form.Dispose() }
}
$result=[ordered]@{
    scope='read-only ARM64 hosted capability probe; pass does not mean login replacement'
    os_caption=$os.Caption; windows_build="$($os.BuildNumber).$($cv.UBR)"; product_type=$os.ProductType; edition=$cv.EditionID
    os_architecture=[string][Runtime.InteropServices.RuntimeInformation]::OSArchitecture
    process_architecture=[string][Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture
    process_session=(Get-Process -Id $PID).SessionId
    active_console_session=[OwnWindowDiag]::WTSGetActiveConsoleSessionId()
    window_station=$station; thread_desktop=$threadDesktop; input_desktop=$inputDesktop; input_open_error=$inputOpenError
    explorer_owns_shell_window=(Test-ExplorerOwner $beforeShell)
    explorer_owns_taskbar=(Test-ExplorerOwner $beforeBar)
    stock_shell_handle_unchanged=([OwnWindowDiag]::GetShellWindow() -eq $beforeShell)
    stock_taskbar_handle_unchanged=([OwnWindowDiag]::FindWindow('Shell_TrayWnd',$null) -eq $beforeBar)
    input_probe=$inputProof; optional_feature=$featureResult
}
$out=Join-Path $env:RUNNER_TEMP 'native-win11-arm-desktop.json'
$json=$result | ConvertTo-Json -Depth 5
$json | Set-Content -LiteralPath $out -Encoding utf8NoBOM
Write-Host $json
