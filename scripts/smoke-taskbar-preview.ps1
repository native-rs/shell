param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Output
)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or $env:GITHUB_ACTIONS -cne 'true' -or
    $env:GITHUB_REF -cne 'refs/heads/qa/running-windows-preview' -or
    $env:GITHUB_EVENT_NAME -cne 'push' -or
    [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    throw 'Only the disposable hosted Windows running-windows preview branch may run this smoke.'
}
$binary = (Resolve-Path -LiteralPath $Exe).Path
$out = (New-Item -ItemType Directory -Force -Path $Output).FullName
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class TaskbarSmoke {
    const string PreviewClass = "NativeShellRunningWindowsPreview01";
    delegate bool Callback(IntPtr window, IntPtr param);
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] static extern bool EnumWindows(Callback callback, IntPtr param);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, Callback callback, IntPtr param);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr hwnd, StringBuilder data, int length);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string className, string title);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern IntPtr SendMessageTimeoutW(IntPtr hwnd, uint message, UIntPtr w, IntPtr l, uint flags, uint ms, out UIntPtr result);
    [DllImport("user32.dll", EntryPoint="GetWindowLongPtrW")] static extern IntPtr GetWindowLongPtr(IntPtr hwnd, int index);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] public static extern IntPtr GetShellWindow();
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out Rect bounds);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr hwnd, uint message, UIntPtr w, IntPtr l);

    public static uint Owner(IntPtr hwnd) { uint pid; GetWindowThreadProcessId(hwnd,out pid); return pid; }
    public static IntPtr StockTaskbar() { return FindWindow("Shell_TrayWnd",null); }
    static string Class(IntPtr hwnd) { var s=new StringBuilder(128); GetClassName(hwnd,s,s.Capacity); return s.ToString(); }

    public static IntPtr Preview(uint process) {
        IntPtr found=IntPtr.Zero;
        int count=0;
        EnumWindows((h,p)=> {
            if(Owner(h)==process && IsWindowVisible(h) && Class(h)==PreviewClass) { ++count; found=h; }
            return true;
        },IntPtr.Zero);
        return count==1 ? found : IntPtr.Zero;
    }
    public static bool NoActivateTool(IntPtr h) {
        const long flags=0x08000000|0x80; // WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
        return (GetWindowLongPtr(h,-20).ToInt64()&flags)==flags;
    }
    static string ButtonText(IntPtr hwnd) {
        var memory=Marshal.AllocHGlobal(1024);
        try {
            UIntPtr length;
            if(SendMessageTimeoutW(hwnd,0x000D,(UIntPtr)512,memory,2,500,out length)==IntPtr.Zero ||
                length.ToUInt64()>511) return null;
            return Marshal.PtrToStringUni(memory,(int)length.ToUInt64());
        } finally { Marshal.FreeHGlobal(memory); }
    }
    public static int MatchingButtons(IntPtr parent, uint process, string tag) {
        int count=0;
        // Read controls of the exact newly started test candidate only.
        if(Owner(parent)!=process || Class(parent)!=PreviewClass) return 0;
        EnumChildWindows(parent,(h,p)=>{
            if(Owner(h)==process && IsWindowVisible(h) && Class(h).Equals("Button",StringComparison.OrdinalIgnoreCase)) {
                string text=ButtonText(h);
                if(text!=null && text.EndsWith(tag,StringComparison.Ordinal)) ++count;
            }
            return true;
        },IntPtr.Zero);
        return count;
    }
    public static bool CloseOwned(IntPtr hwnd,uint process) {
        return Owner(hwnd)==process && Class(hwnd)==PreviewClass && PostMessage(hwnd,0x0010,UIntPtr.Zero,IntPtr.Zero);
    }
}
'@
[void][TaskbarSmoke]::SetProcessDPIAware()
function Wait-For([string]$What,[scriptblock]$Test,[int]$Seconds=12) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        [Windows.Forms.Application]::DoEvents()
        $result = & $Test
        if ($result -is [IntPtr]) {
            if ($result -ne [IntPtr]::Zero) { return $result }
        } elseif ($result) { return $result }
        Start-Sleep -Milliseconds 40
    } while ($clock.Elapsed.TotalSeconds -lt $Seconds)
    throw "Timeout: $What"
}
function Stock-Receipt {
    $shell = [TaskbarSmoke]::GetShellWindow()
    $bar = [TaskbarSmoke]::StockTaskbar()
    [ordered]@{
        shell_hwnd=$shell.ToInt64(); shell_pid=[TaskbarSmoke]::Owner($shell)
        taskbar_hwnd=$bar.ToInt64(); taskbar_pid=[TaskbarSmoke]::Owner($bar)
        shell_image=if ($shell -ne [IntPtr]::Zero) { (Get-Process -Id ([TaskbarSmoke]::Owner($shell)) -ErrorAction SilentlyContinue).ProcessName } else { $null }
        taskbar_image=if ($bar -ne [IntPtr]::Zero) { (Get-Process -Id ([TaskbarSmoke]::Owner($bar)) -ErrorAction SilentlyContinue).ProcessName } else { $null }
    }
}
function Capture-Preview([IntPtr]$H) {
    $rect=[TaskbarSmoke+Rect]::new()
    if (![TaskbarSmoke]::GetWindowRect($H,[ref]$rect)) { throw 'Preview rectangle unavailable' }
    $width=$rect.Right-$rect.Left; $height=$rect.Bottom-$rect.Top
    if ($width -lt 100 -or $height -lt 20 -or $width -gt 2000 -or $height -gt 400) {
        throw 'Unexpected preview capture bounds'
    }
    $bitmap=[Drawing.Bitmap]::new($width,$height)
    $graphics=[Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.CopyFromScreen($rect.Left,$rect.Top,0,0,$bitmap.Size)
        $bitmap.Save((Join-Path $out 'running-windows-preview.png'),[Drawing.Imaging.ImageFormat]::Png)
    } finally { $graphics.Dispose(); $bitmap.Dispose() }
    [ordered]@{ x=$rect.Left; y=$rect.Top; width=$width; height=$height }
}
$proof=[ordered]@{
    executable_sha256=(Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant()
    os=[Environment]::OSVersion.Version.ToString()
    started_utc=[DateTime]::UtcNow.ToString('o')
    receipt_before=(Stock-Receipt)
    status='unverified'
}
$fixture=$null
$preview=$null
$hwnd=[IntPtr]::Zero
try {
    if (!$proof.receipt_before.shell_hwnd -or !$proof.receipt_before.shell_pid -or
        !$proof.receipt_before.taskbar_hwnd -or !$proof.receipt_before.taskbar_pid -or
        $proof.receipt_before.shell_image -ine 'explorer' -or $proof.receipt_before.taskbar_image -ine 'explorer') {
        throw 'No real stock Shell and taskbar on this hosted interactive desktop'
    }
    $fixture=[Windows.Forms.Form]::new()
    $tag=[Guid]::NewGuid().ToString('N').Substring(0,8)
    $title="Shell QA owned fixture $tag"
    $fixture.Text=$title
    $fixture.StartPosition=[Windows.Forms.FormStartPosition]::CenterScreen
    $fixture.Size=[Drawing.Size]::new(340,160)
    $fixture.Show()
    $fixture.Activate()
    $fixtureHwnd=$fixture.Handle
    $null=Wait-For 'its own fixture becomes the actual foreground window' { [TaskbarSmoke]::GetForegroundWindow() -eq $fixtureHwnd }
    $proof['fixture_hwnd']=$fixtureHwnd.ToInt64()
    $proof['fixture_pid']=[TaskbarSmoke]::Owner($fixtureHwnd)
    if ($proof.fixture_pid -ne $PID) { throw 'Synthetic fixture is not owned by the smoke process' }

    $preview=Start-Process -FilePath $binary -ArgumentList '--running-windows-preview' -NoNewWindow -PassThru
    $hwnd=Wait-For 'one exact preview HWND of the launched process' {
        if ($preview.HasExited) { throw "Preview exited before opening ($($preview.ExitCode))" }
        [TaskbarSmoke]::Preview($preview.Id)
    }
    $proof['preview_hwnd']=$hwnd.ToInt64()
    $proof['preview_pid']=$preview.Id
    $proof['no_activate_tool']=[TaskbarSmoke]::NoActivateTool($hwnd)
    $proof['fixture_still_foreground']=([TaskbarSmoke]::GetForegroundWindow() -eq $fixtureHwnd)
    if (!$proof.no_activate_tool -or !$proof.fixture_still_foreground) {
        throw 'Preview is not a non-activating tool beside the stock desktop'
    }
    $null=Wait-For 'exactly one visible task button for its own synthetic fixture' {
        [TaskbarSmoke]::MatchingButtons($hwnd,$preview.Id,$title) -eq 1
    }
    $proof['window_list_proved']=$true
    $proof['preview_rect']=Capture-Preview $hwnd

    $fixture.Close()
    if ([TaskbarSmoke]::IsWindow($fixtureHwnd)) { throw 'Own fixture HWND was not destroyed' }
    $null=Wait-For 'destroyed/invalid fixture HWND disappears from the open preview via WinEvent' {
        [TaskbarSmoke]::MatchingButtons($hwnd,$preview.Id,$title) -eq 0
    }
    if ($preview.HasExited -or [TaskbarSmoke]::Preview($preview.Id) -ne $hwnd) {
        throw 'Preview disappeared rather than dropping the destroyed fixture'
    }
    $proof['invalid_hwnd_removed']=$true
    $proof.receipt_after=Stock-Receipt
    foreach($key in $proof.receipt_before.Keys) {
        if ($proof.receipt_after[$key] -ne $proof.receipt_before[$key]) { throw "Stock Windows changed: $key" }
    }
    $proof.status='preview-observed'
} catch {
    $proof['reason']=$_.Exception.Message
    throw
} finally {
    if ($fixture) { $fixture.Dispose() }
    if ($preview) {
        if (!$preview.HasExited) {
            $ownedHwnd=[TaskbarSmoke]::Preview($preview.Id)
            if ($ownedHwnd -ne [IntPtr]::Zero -and [TaskbarSmoke]::CloseOwned($ownedHwnd,$preview.Id)) {
                $proof['preview_exited_on_close']=$preview.WaitForExit(6000)
            }
        }
        $preview.Dispose()
    }
    $proof['receipt_after_close']=Stock-Receipt
    if ($proof.status -eq 'preview-observed') {
        $proof.status='verified'
        if (!$proof.preview_exited_on_close) {
            $proof.status='unverified'
            $proof['reason']='Owned preview did not exit after its normal close'
        }
        foreach($key in $proof.receipt_before.Keys) {
            if ($proof.receipt_after_close[$key] -ne $proof.receipt_before[$key]) {
                $proof.status='unverified'
                $proof['reason']="Stock Windows changed on close: $key"
            }
        }
    }
    $proof['finished_utc']=[DateTime]::UtcNow.ToString('o')
    $proof | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $out 'preview-proof.json') -Encoding UTF8
}
if (!$proof.preview_exited_on_close) { throw 'Owned preview did not exit after its normal close' }
foreach($key in $proof.receipt_before.Keys) {
    if ($proof.receipt_after_close[$key] -ne $proof.receipt_before[$key]) { throw "Stock Windows changed on close: $key" }
}
Write-Host 'Real preview visible beside unchanged stock Shell; owned fixture listed and invalid HWND removed; closed preview normally.'
