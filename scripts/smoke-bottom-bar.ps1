param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Output,
    [switch]$Session,
    [string]$PackageLauncher,
    [ValidateSet("EndSession","GuardLoss")][string]$OwnershipCase,
    [string]$GuardExe,
    [string]$FallbackFixture
)
$ErrorActionPreference = 'Stop'
$supervised = $GuardExe -or $FallbackFixture
$kitBranch = $env:GITHUB_REF -ceq 'refs/heads/qa/windows-11-preview-kit'
$repaintBranch = $env:GITHUB_REF -ceq 'refs/heads/qa/taskbar-repaint-062'
$installBranch = ($repaintBranch -or $env:GITHUB_REF -cin @('refs/heads/main','refs/heads/release/shell-0.1.0')) -and $Session -and !$supervised -and !$PackageLauncher
$ownerBranch = $env:GITHUB_REF -ceq 'refs/heads/qa/shell-session-ownership'
if ($OwnershipCase -and (!$ownerBranch -or !$Session -or !$supervised -or $PackageLauncher)) {
    throw 'Only the disposable ownership smoke may send session messages or close its own guard.'
}
$guardBranch = $ownerBranch -or $kitBranch -or $env:GITHUB_REF -ceq 'refs/heads/qa/supervised-session-ui'
if ($PackageLauncher -and (!$kitBranch -or !$Session -or $supervised)) {
    throw 'Only the packaged side-by-side smoke may launch through the distributed cmd.'
}
if ($supervised -and (!$Session -or !$GuardExe -or !$FallbackFixture -or !$guardBranch)) {
    throw 'Supervised test needs both fixture binaries and the exact hosted QA branch.'
}
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:GITHUB_REPOSITORY -cne 'native-rs/shell' -or $env:GITHUB_ACTIONS -cne 'true' -or
    (!$guardBranch -and !$installBranch -and $env:GITHUB_REF -cne 'refs/heads/qa/session-preview' -and
     ($env:GITHUB_REF -cne 'refs/heads/qa/bottom-bar-preview' -or $Session)) -or
    $env:GITHUB_EVENT_NAME -cne 'push' -or
    [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    throw 'Only the disposable hosted Windows bottom-bar preview branch may run this smoke.'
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
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool IsWindowEnabled(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hwnd);
    [StructLayout(LayoutKind.Sequential)] struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct MonitorInfo { public uint Size; public Rect Full, Work; public uint Flags; }
    [StructLayout(LayoutKind.Sequential)] struct Mouse { public int X, Y; public uint Data, Flags, Time; public UIntPtr Extra; }
    [StructLayout(LayoutKind.Sequential)] struct Input { public uint Type; public Mouse Event; }
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint flags);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern bool GetMonitorInfo(IntPtr display, ref MonitorInfo info);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern bool GetCursorPos(out Point pos);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] static extern uint SendInput(uint count, Input[] input, int size);
    [DllImport("user32.dll")] public static extern uint GetDoubleClickTime();
    static IntPtr LastClicked;
    static long LastClickTick;
    public static long LastSameButtonGapMs { get; private set; }

    static Point SeenCursor;
    static bool SavedCursor;
    public static void RestoreCursor() {
        if (SavedCursor) SetCursorPos(SeenCursor.X,SeenCursor.Y);
        SavedCursor=false;
    }
    public static Rect Work(IntPtr hwnd) {
        var info = new MonitorInfo(); info.Size = (uint)Marshal.SizeOf(typeof(MonitorInfo));
        if (!GetMonitorInfo(MonitorFromWindow(hwnd, 2),ref info)) throw new InvalidOperationException("No real monitor work boundary");
        return info.Work;
    }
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
    public static bool Responsive(IntPtr h) {
        UIntPtr result;
        return IsWindowVisible(h) && SendMessageTimeoutW(h,0,UIntPtr.Zero,IntPtr.Zero,2,1000,out result)!=IntPtr.Zero;
    }
    public static IntPtr OpenPanel(uint pid, IntPtr bar) {
        int count=0; IntPtr found=IntPtr.Zero;
        Rect dock;
        if(!GetWindowRect(bar,out dock) || Owner(bar)!=pid) return IntPtr.Zero;
        EnumWindows((h,p)=> {
            Rect r;
            if(h!=bar && Owner(h)==pid && IsWindowVisible(h) && GetWindowRect(h,out r)
              && r.Right-r.Left>=300 && r.Bottom-r.Top>=230 && r.Bottom<=dock.Top) {
                ++count; found=h;
            }
            return true;
        },IntPtr.Zero);
        return count==1 ? found : IntPtr.Zero;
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
    public static IntPtr Button(IntPtr parent, uint process, string tag) {
        IntPtr found=IntPtr.Zero; int count=0;
        // Never inspect or click any control outside the exact test process.
        if(Owner(parent)!=process || Class(parent)!=PreviewClass) return found;
        EnumChildWindows(parent,(h,p)=>{
            if(Owner(h)==process && IsWindowVisible(h) && Class(h).Equals("Button",StringComparison.OrdinalIgnoreCase)) {
                string text=ButtonText(h);
                if(text!=null && text.EndsWith(tag,StringComparison.Ordinal)) { ++count; found=h; }
            }
            return true;
        },IntPtr.Zero);
        return count==1 ? found : IntPtr.Zero;
    }
    public static string Caption(IntPtr parent,uint process,string tag) {
        IntPtr h=Button(parent,process,tag);
        return h==IntPtr.Zero ? null : ButtonText(h);
    }
    public static bool ClickButton(IntPtr parent,uint process,string tag) {
        if (Owner(parent)!=process || Class(parent)!=PreviewClass) return false;
        IntPtr h=Button(parent,process,tag);
        Rect bounds;
        if (h==IntPtr.Zero || !IsWindowEnabled(h)) return false;
        // These are deliberate separate actions, not a double-click on BS_OWNERDRAW.
        // On repeated clicks wait outside the OS window for WM_LBUTTONDBLCLK, then recheck the owned HWND.
        if (h==LastClicked) {
            long remaining=GetDoubleClickTime()+75L-(Environment.TickCount64-LastClickTick);
            if (remaining>0) System.Threading.Thread.Sleep(checked((int)remaining));
        }
        if (Button(parent,process,tag)!=h || !IsWindowEnabled(h) || !GetWindowRect(h,out bounds)) return false;
        if (!SavedCursor) SavedCursor=GetCursorPos(out SeenCursor);
        var point=new Point { X=(bounds.Left+bounds.Right)/2, Y=(bounds.Top+bounds.Bottom)/2 };
        if (!SetCursorPos(point.X,point.Y) || WindowFromPoint(point)!=h || Button(parent,process,tag)!=h) return false;
        var input=new Input[2];
        input[0].Event.Flags=0x0002; // real mouse down and up, only on the owned synthetic surface
        input[1].Event.Flags=0x0004;
        long beforeInput=Environment.TickCount64;
        if (SendInput(2,input,Marshal.SizeOf(typeof(Input)))!=2) return false;
        LastSameButtonGapMs=h==LastClicked ? beforeInput-LastClickTick : -1;
        LastClickTick=beforeInput;
        LastClicked=h;
        return true;
    }
    public static bool OwnedSessionMessage(IntPtr hwnd,uint process,bool query,bool confirmed) {
        if (Owner(hwnd)!=process || Class(hwnd)!=PreviewClass) return false;
        // The confirmation may destroy hwnd before SendMessageTimeout returns.
        if (!query && confirmed) return PostMessage(hwnd,0x0016,new UIntPtr(1),IntPtr.Zero);
        UIntPtr result;
        uint message=query ? 0x0011U : 0x0016U; // only WM_QUERYENDSESSION / WM_ENDSESSION
        return SendMessageTimeoutW(hwnd,message,confirmed ? new UIntPtr(1) : UIntPtr.Zero,
            IntPtr.Zero,34,2000,out result) != IntPtr.Zero && (!query || result.ToUInt64()==1);
    }
    public static bool EscapeOwnedPanel(IntPtr panel,IntPtr bar,uint pid) {
        return panel!=IntPtr.Zero && panel==OpenPanel(pid,bar) && Owner(panel)==pid &&
            GetForegroundWindow()==panel && PostMessage(panel,0x0100,new UIntPtr(0x1B),new IntPtr(0x10001)) &&
            PostMessage(panel,0x0101,new UIntPtr(0x1B),new IntPtr(unchecked((int)0xC0010001)));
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
    $work=if ($bar -ne [IntPtr]::Zero) { [TaskbarSmoke]::Work($bar) } else { $null }
    [ordered]@{
        stock_work_bounds=if ($work) { "$($work.Left),$($work.Top),$($work.Right),$($work.Bottom)" } else { $null }
        taskbar_responsive=[TaskbarSmoke]::Responsive($bar)
        shell_hwnd=$shell.ToInt64(); shell_pid=[TaskbarSmoke]::Owner($shell)
        taskbar_hwnd=$bar.ToInt64(); taskbar_pid=[TaskbarSmoke]::Owner($bar)
        shell_image=if ($shell -ne [IntPtr]::Zero) { (Get-Process -Id ([TaskbarSmoke]::Owner($shell)) -ErrorAction SilentlyContinue).ProcessName } else { $null }
        taskbar_image=if ($bar -ne [IntPtr]::Zero) { (Get-Process -Id ([TaskbarSmoke]::Owner($bar)) -ErrorAction SilentlyContinue).ProcessName } else { $null }
    }
}
function Page([string]$Label) {
    $button=[TaskbarSmoke]::Button($hwnd,$preview.Id,$Label)
    if ($button -eq [IntPtr]::Zero -or ![TaskbarSmoke]::IsWindowEnabled($button)) { return $false }
    if (![TaskbarSmoke]::ClickButton($hwnd,$preview.Id,$Label)) { throw "Cannot click enabled owned paging control: $Label" }
    Start-Sleep -Milliseconds 100
    return $true
}
function Find-Task([string]$Title) {
    # Never use the real Windows taskbar to locate a test button.
    for ($i=0; $i -lt 128; ++$i) {
        if (!(Page 'Предыдущая страница')) { break }
    }
    for ($i=0; $i -lt 128; ++$i) {
        if ([TaskbarSmoke]::Button($hwnd,$preview.Id,$Title) -ne [IntPtr]::Zero) { return $true }
        if (!(Page 'Следующая страница')) { return $false }
    }
    throw 'Task pages did not terminate.'
}
function Capture-Preview([IntPtr]$H,[string]$Image='shell-bottom-bar') {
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
        $bitmap.Save((Join-Path $out "$Image.png"),[Drawing.Imaging.ImageFormat]::Png)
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
$otherFixture=$null
$preview=$null
$monitor=$null
$entry=$null
$peer=$null
$journal=$null
$fallbackLog=$null
$hwnd=[IntPtr]::Zero
function Owned-PreviewChild([Diagnostics.Process]$Parent) {
    $children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($Parent.Id) AND Name='Shell.exe'" |
        Where-Object {
            $path = $_.ExecutablePath
            if ($path -and $path.StartsWith('\\?\')) { $path = $path.Substring(4) }
            $path -ieq $binary
        })
    if ($children.Count -eq 1) {
        Get-Process -Id $children[0].ProcessId -ErrorAction SilentlyContinue
    }
}
try {
    if (!$proof.receipt_before.taskbar_responsive -or !$proof.receipt_before.shell_hwnd -or !$proof.receipt_before.shell_pid -or
        !$proof.receipt_before.taskbar_hwnd -or !$proof.receipt_before.taskbar_pid -or
        $proof.receipt_before.shell_image -ine 'explorer' -or $proof.receipt_before.taskbar_image -ine 'explorer') {
        throw 'No real stock Shell and taskbar on this hosted interactive desktop'
    }
    $fixture=[Windows.Forms.Form]::new()
    $tag=[Guid]::NewGuid().ToString('N').Substring(0,8)
    $title="Редактор $tag"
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

    $mode=if ($installBranch) {'--enable'} elseif ($Session) {'--session-preview'} else {'--running-windows-preview'}
    if ($supervised) { $mode='--supervised-session-preview' }
    $proof['mode']=$mode
    if ($supervised) {
        $guard = (Resolve-Path -LiteralPath $GuardExe).Path
        $fallback = (Resolve-Path -LiteralPath $FallbackFixture).Path
        if ([IO.Path]::GetFileName($guard) -cne 'ShellGuard.exe' -or
            [IO.Path]::GetFileName($fallback) -cnotmatch '^owned_lifecycle-[a-f0-9]+\.exe$') {
            throw 'Refusing non-test fallback or wrong watchdog binary.'
        }
        $journal = Join-Path $out 'owned-journal.json'
        $fallbackLog = Join-Path $out 'fallback-sentinel.txt'
        $config = Join-Path $out 'owned-config.json'
        if ((Test-Path -LiteralPath $journal) -or (Test-Path -LiteralPath $fallbackLog)) {
            throw 'Expected an unused disposable fixture directory.'
        }
        [ordered]@{
            native=[ordered]@{executable=$binary;arguments=@($mode)}
            stock=[ordered]@{executable=$fallback;arguments=@('--owned-child-fixture','stock',$fallbackLog)}
            journal=$journal
        } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $config -Encoding UTF8NoBOM
        $proof['guard_sha256']=(Get-FileHash -LiteralPath $guard -Algorithm SHA256).Hash.ToLowerInvariant()
        $proof['fallback_fixture_sha256']=(Get-FileHash -LiteralPath $fallback -Algorithm SHA256).Hash.ToLowerInvariant()
        $monitor=Start-Process -FilePath $guard -ArgumentList @('--config',('"{0}"' -f $config)) -NoNewWindow -PassThru `
            -RedirectStandardOutput (Join-Path $out 'guard-outcome.json')
        $preview=Wait-For 'exactly one explicitly owned Shell child' {
            if ($monitor.HasExited) { throw "Watchdog exited before showing Shell ($($monitor.ExitCode))" }
            Owned-PreviewChild $monitor
        }
        $proof['guard_pid']=$monitor.Id
    } elseif ($PackageLauncher) {
        $launcher = (Resolve-Path -LiteralPath $PackageLauncher).Path
        if ([IO.Path]::GetFileName($launcher) -cne 'Start-Shell.cmd' -or
            (Split-Path -Parent $launcher) -ine (Split-Path -Parent $binary)) {
            throw 'Launcher must be precisely the cmd in the assembled package.'
        }
        $entry = Start-Process -FilePath "$env:SystemRoot\System32\cmd.exe" -NoNewWindow -PassThru `
            -ArgumentList @('/D','/S','/C',('""{0}""' -f $launcher))
        $preview = Wait-For 'launcher starts exactly the packaged Shell' {
            if ($entry.HasExited) { throw "Packaged launcher closed before showing Shell ($($entry.ExitCode))" }
            Owned-PreviewChild $entry
        }
        $proof['launcher_sha256']=(Get-FileHash -LiteralPath $launcher).Hash.ToLowerInvariant()
    } else {
        $preview=Start-Process -FilePath $binary -ArgumentList $mode -NoNewWindow -PassThru
    }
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
    $null=Wait-For 'exactly one task button for its own synthetic fixture' { Find-Task $title }
    if ($repaintBranch) {
        $oldTitle=$title
        $title="Переименовано $tag"
        $fixture.Text=$title
        $null=Wait-For 'owned window rename updates button without leaving old caption' {
            ([TaskbarSmoke]::Button($hwnd,$preview.Id,$title) -ne [IntPtr]::Zero) -and
            ([TaskbarSmoke]::Button($hwnd,$preview.Id,$oldTitle) -eq [IntPtr]::Zero)
        }
        $proof['renamed_fixture_updated']=$true
    }
    $proof['window_list_proved']=$true
    $proof['preview_rect']=Capture-Preview $hwnd
    $otherFixture=[Windows.Forms.Form]::new()
    $otherFixture.Text="Таблица $tag"
    $otherFixture.StartPosition=[Windows.Forms.FormStartPosition]::CenterScreen
    $otherFixture.Size=[Drawing.Size]::new(340,160)

    $dpi=[int][TaskbarSmoke]::GetDpiForWindow($hwnd)
    $work=[TaskbarSmoke]::Work($hwnd)
    $rect=$proof.preview_rect
    $proof['dpi']=$dpi
    $proof['work']=[ordered]@{left=$work.Left; top=$work.Top; right=$work.Right; bottom=$work.Bottom}
    if ($dpi -lt 48 -or [Math]::Abs($rect.height - 42*$dpi/96.0) -gt 1 -or
        [Math]::Abs($rect.y+$rect.height+8*$dpi/96.0-$work.Bottom) -gt 1 -or
        [Math]::Abs($rect.x*2+$rect.width-$work.Left-$work.Right) -gt 1 -or
        $rect.x -lt $work.Left -or $rect.x+$rect.width -gt $work.Right) {
        throw 'Not a centered single row completely above the untouched Windows work-area boundary.'
    }
    if (![TaskbarSmoke]::ClickButton($hwnd,$preview.Id,$title)) { throw 'Could not click the owned task button.' }
    $null=Wait-For 'actual active fixture becomes minimized from a button click' { [TaskbarSmoke]::IsIconic($fixtureHwnd) }
    $proof['real_click_minimized']=$true
    $null=Wait-For 'owned minimized task button still exists' { Find-Task $title }
    if (![TaskbarSmoke]::ClickButton($hwnd,$preview.Id,$title)) { throw 'Could not click the owned minimized task.' }
    $proof['windows_double_click_time_ms']=[TaskbarSmoke]::GetDoubleClickTime()
    $proof['restore_same_button_gap_ms']=[TaskbarSmoke]::LastSameButtonGapMs
    if ($proof.restore_same_button_gap_ms -ge 0 -and $proof.restore_same_button_gap_ms -le $proof.windows_double_click_time_ms) {
        throw 'Restore input was not a separate click by the Windows double-click interval.'
    }
    try {
        $null=Wait-For 'actual fixture restores from a button click' { ![TaskbarSmoke]::IsIconic($fixtureHwnd) }
    } finally {
        $proof['restore_target_iconic']=[TaskbarSmoke]::IsIconic($fixtureHwnd)
        $proof['restore_task_caption']=[TaskbarSmoke]::Caption($hwnd,$preview.Id,$title)
        $proof['foreground_after_restore_click']=[TaskbarSmoke]::GetForegroundWindow().ToInt64()
    }
    $proof['real_click_restored']=$true
    # Foreground approval is OS policy. Never simulate focus workarounds in the product.
    $proof['windows_granted_foreground_on_restore']=([TaskbarSmoke]::GetForegroundWindow() -eq $fixtureHwnd)
    if ([TaskbarSmoke]::GetForegroundWindow() -eq $hwnd) { throw 'The preview captured foreground focus.' }

    $otherFixture.Show()
    $otherFixture.Activate()
    $otherHwnd=$otherFixture.Handle
    if ([TaskbarSmoke]::Owner($otherHwnd) -ne $PID) { throw 'Second synthetic fixture has the wrong owner.' }
    $null=Wait-For 'second synthetic fixture is the actual foreground' { [TaskbarSmoke]::GetForegroundWindow() -eq $otherHwnd }
    $null=Wait-For 'second synthetic task gets its real button' { Find-Task $otherFixture.Text }
    $proof['second_task_preview_rect']=Capture-Preview $hwnd 'shell-bottom-bar-two-tasks'
    $null=Wait-For 'first inactive task still identified' { Find-Task $title }
    if (![TaskbarSmoke]::ClickButton($hwnd,$preview.Id,$title)) { throw 'Could not click the inactive owned task.' }
    $reply=Wait-For 'Windows either activates the inactive task or the preview exposes real policy denial' {
        if ([TaskbarSmoke]::GetForegroundWindow() -eq $fixtureHwnd) { return 'activated' }
        $caption=[TaskbarSmoke]::Caption($hwnd,$preview.Id,$title)
        if ($caption -and $caption.StartsWith('Windows не разрешила вывести окно на передний план',[StringComparison]::Ordinal)) {
            return 'windows-denied'
        }
        return $false
    }
    $proof['inactive_click_result']=$reply

    $fixture.Close()
    if ([TaskbarSmoke]::IsWindow($fixtureHwnd)) { throw 'Own fixture HWND was not destroyed' }
    $null=Wait-For 'destroyed/invalid fixture HWND disappears from the open preview via WinEvent' {
        !(Find-Task $title)
    }
    if ($preview.HasExited -or [TaskbarSmoke]::Preview($preview.Id) -ne $hwnd) {
        throw 'Preview disappeared rather than dropping the destroyed fixture'
    }
    $proof['invalid_hwnd_removed']=$true
    if ($Session) {
        $mark = 'Пуск · Shell'
        if ([TaskbarSmoke]::OpenPanel($preview.Id, $hwnd) -ne [IntPtr]::Zero) {
            throw 'Unexpected open panel before clicking the native mark.'
        }
        $opens = @()
        for ($cycle=0; $cycle -lt 2; $cycle++) {
            if (![TaskbarSmoke]::ClickButton($hwnd,$preview.Id,$mark)) { throw 'No clickable Start mark on the owned bar.' }
            $panel = Wait-For 'a single Start panel above the same bar' { [TaskbarSmoke]::OpenPanel($preview.Id,$hwnd) }
            if (![TaskbarSmoke]::Responsive($panel) -or [TaskbarSmoke]::Preview($preview.Id) -ne $hwnd) {
                throw 'Start not responding or original taskbar disappeared'
            }
            $opens += $panel.ToInt64()
            if ($repaintBranch -and $cycle -eq 1) {
                $null=Wait-For 'focused owned panel can receive Escape' { [TaskbarSmoke]::GetForegroundWindow() -eq $panel }
                if (![TaskbarSmoke]::EscapeOwnedPanel($panel,$hwnd,$preview.Id)) { throw 'Cannot route Escape to owned popup' }
            } elseif (![TaskbarSmoke]::ClickButton($hwnd,$preview.Id,$mark)) { throw 'Cannot toggle Start closed.' }
            $null=Wait-For 'Start closed without terminating the host' { ![TaskbarSmoke]::IsWindow($panel) }
            if ($preview.HasExited -or [TaskbarSmoke]::Preview($preview.Id) -ne $hwnd -or ![TaskbarSmoke]::Responsive($hwnd)) {
                throw 'Closing Start terminated or replaced the host'
            }
        }
        $proof['same_pid_start_open_twice']=$opens
        if ($repaintBranch) { $proof['escape_closed_start_only']=$true }
        $null=Wait-For 'other task still listed after Start closed twice' { Find-Task $otherFixture.Text }
        $duplicate=Start-Process -FilePath $binary -ArgumentList $mode -NoNewWindow -PassThru
        try {
            if (!$duplicate.WaitForExit(6000) -or $duplicate.ExitCode -ne 2 -or [TaskbarSmoke]::Preview($preview.Id) -ne $hwnd) {
                throw 'A duplicate preview did not decline the occupied session'
            }
            $proof['duplicate_exit_code']=$duplicate.ExitCode
        } finally { $duplicate.Dispose() }
    }
    if ($OwnershipCase -eq 'EndSession') {
        if (![TaskbarSmoke]::OwnedSessionMessage($hwnd,$preview.Id,$true,$false) -or
            ![TaskbarSmoke]::OwnedSessionMessage($hwnd,$preview.Id,$false,$false)) {
            throw 'Query must allow shutdown; cancel must be delivered to the owned HWND.'
        }
        $proof['query_allowed_cancelled']= $true
    }
    if ($supervised) {
        $watch = [Diagnostics.Stopwatch]::StartNew()
        # If R/H do not actually reach ShellGuard, its own 15s deadline
        # necessarily kills or replaces this exact child during the interval.
        Start-Sleep -Milliseconds 17000
        $sameChild=Owned-PreviewChild $monitor
        if ($monitor.HasExited -or $preview.HasExited -or !$sameChild -or $sameChild.Id -ne $preview.Id -or
            [TaskbarSmoke]::Preview($preview.Id) -ne $hwnd -or ![TaskbarSmoke]::Responsive($hwnd)) {
            throw 'Owned UI did not survive the watchdog heartbeat deadline.'
        }
        $proof['same_child_beyond_watchdog_deadline_ms']=$watch.ElapsedMilliseconds
    }
    $proof.receipt_after=Stock-Receipt
    foreach($key in $proof.receipt_before.Keys) {
        if ($proof.receipt_after[$key] -ne $proof.receipt_before[$key]) { throw "Stock Windows changed: $key" }
    }
    if ($OwnershipCase -eq 'EndSession') {
        # Second query and targeted confirmation to the exact owned window;
        # never call a system logoff API, never broadcast the synthetic messages.
        if (![TaskbarSmoke]::OwnedSessionMessage($hwnd,$preview.Id,$true,$false) -or
            ![TaskbarSmoke]::OwnedSessionMessage($hwnd,$preview.Id,$false,$true)) {
            throw 'Confirmed session ending was not dispatched to the owned HWND.'
        }
        if (!$preview.WaitForExit(6000) -or !$monitor.WaitForExit(6000) -or $monitor.ExitCode -ne 0) {
            throw 'Owned guard and preview did not exit after confirmed session end.'
        }
        $record=Get-Content -Raw -LiteralPath $journal | ConvertFrom-Json
        $result=Get-Content -Raw -LiteralPath (Join-Path $out 'guard-outcome.json') | ConvertFrom-Json
        if ($record.stage -cne 'session_ending' -or $result.status -cne 'session_ending' -or
            $result.forced -or $record.attempts -ne 1 -or @($record.failures).Count -ne 0 -or
            (Test-Path -LiteralPath $fallbackLog)) { throw 'Session end triggered a retry, fallback or force.' }
        $proof['preview_exited_on_close']=$true
        $proof['confirmed_session_ending_no_retry_no_fallback']=$true
        Write-Host 'PASS: targeted query and cancellation kept the child beyond 15s; targeted confirmation stopped both without restart/fallback.'
    } elseif ($OwnershipCase -eq 'GuardLoss') {
        # Keep a process handle alive so exit code cannot be misattributed after PID reuse.
        $null=$preview.Handle
        $peer=Start-Process -FilePath (Join-Path $PSHOME 'pwsh.exe') -NoNewWindow -PassThru `
            -ArgumentList @('-NoProfile','-NonInteractive','-Command','"Start-Sleep -Seconds 30"')
        $when=[Diagnostics.Stopwatch]::StartNew()
        $monitor.Kill() # This is the exact process returned by Start-Process.
        if (!$monitor.WaitForExit(3000) -or !$preview.WaitForExit(3500) -or
            $preview.ExitCode -ne 74 -or $peer.HasExited -or (Test-Path -LiteralPath $fallbackLog)) {
            throw 'Only the exact owned Shell should self-exit when the guard pipe is lost.'
        }
        $record=Get-Content -Raw -LiteralPath $journal | ConvertFrom-Json
        if ($record.stage -cne 'native_pending' -or $record.attempts -ne 1) {
            throw 'Guard loss did not leave the interrupted attempt explicitly unresolved.'
        }
        $proof['preview_exited_on_close']=$true
        $proof['closed_owned_child_ms']=$when.ElapsedMilliseconds
        $proof['exact_owned_child_exit_code']=$preview.ExitCode
        $proof['other_process_and_explorer_unchanged']=$true
        Write-Host "PASS: terminated only the owned guard; its exact UI child self-exited 74 in $($when.ElapsedMilliseconds) ms; independent process stayed alive; no fallback."
    } else {
        if (![TaskbarSmoke]::ClickButton($hwnd,$preview.Id,'Закрыть панель')) { throw 'Could not click the real owned close control.' }
        $proof['preview_exited_on_close']=$preview.WaitForExit(6000)
        if (!$proof.preview_exited_on_close) { throw 'Close button did not exit the preview.' }
        if (!$supervised) {
            if ($entry) {
                if (!$entry.WaitForExit(6000)) { throw 'Packaged launcher did not exit with Shell' }
                $proof['exit_code']=$entry.ExitCode
            } else {
                $proof['exit_code']=$preview.ExitCode
            }
            if ($proof.exit_code -ne 0) { throw 'Unexpected exit code after a requested close' }
        } else {
            # ShellGuard owns that child handle. Our CIM-derived Process can prove
            # termination but cannot retrieve its exit code after the handle closes.
            # The guard reports requested_exit only after observing Q and status 0.
            if (!$monitor.WaitForExit(6000) -or $monitor.ExitCode -ne 0) {
                throw 'The real close button did not complete ShellGuard protocol.'
            }
            $record=Get-Content -Raw -LiteralPath $journal | ConvertFrom-Json
            $result=Get-Content -Raw -LiteralPath (Join-Path $out 'guard-outcome.json') | ConvertFrom-Json
            if ($record.stage -cne 'requested_exit' -or $result.status -cne 'requested_exit' -or
                $record.attempts -ne 1 -or @($record.failures).Count -ne 0 -or (Test-Path -LiteralPath $fallbackLog)) {
                throw 'Requested exit must use one native attempt with no fallback; see journal.'
            }
            $proof['guard_exit_code']=$monitor.ExitCode
            $proof['native_success_confirmed_by_guard']=$true
            $proof['watchdog_requested_exit_single_attempt']=$true
            Write-Host "Verified owned UI PID $($proof.preview_pid) beyond watchdog deadline for $($proof.same_child_beyond_watchdog_deadline_ms) ms, then Q and exit 0; one attempt, no fallback fixture."
            $proof['fallback_fixture_not_launched']=$true
        }
    }
    $proof.status='preview-observed'
} catch {
    $proof.status='unverified'
    $proof['reason']=$_.Exception.Message
    throw
} finally {
    [TaskbarSmoke]::RestoreCursor()
    if ($peer) {
        if (!$peer.HasExited) { $peer.Kill() }
        $peer.Dispose()
    }
    if ($fixture) { $fixture.Dispose() }
    if ($otherFixture) { $otherFixture.Dispose() }
    if ($monitor -and !$monitor.HasExited) {
        # Handle for the test-created watchdog only, never Explorer or a PID by name.
        $stillOwned = Owned-PreviewChild $monitor
        $monitor.Kill()
        [void]$monitor.WaitForExit(3000)
        if (!$preview) { $preview=$stillOwned }
        elseif ($stillOwned -and $stillOwned.Id -ne $preview.Id) {
            $ownedHwnd=[TaskbarSmoke]::Preview($stillOwned.Id)
            if ($ownedHwnd -ne [IntPtr]::Zero) {
                [void][TaskbarSmoke]::CloseOwned($ownedHwnd,$stillOwned.Id)
            }
            $stillOwned.Dispose()
        }
    }
    if ($monitor) { $monitor.Dispose() }
    if ($entry) {
        if (!$preview -and !$entry.HasExited) { $preview=Owned-PreviewChild $entry }
        $entry.Dispose()
    }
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
Write-Host 'Real bottom row above unchanged Explorer work area; actual UI click minimized/restored owned task and closed only preview. Foreground approval recorded separately.'
