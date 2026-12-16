//! Test-only observation of the interactive stock desktop. Never starts a shell.
#[cfg(not(windows))]
fn main() -> Result<(), &'static str> {
    Err("desktop_probe requires an interactive Windows test profile")
}

#[cfg(windows)]
fn main() -> Result<(), &'static str> {
    if !std::env::args_os().skip(1).eq(["--observe-stock"]) {
        return Err("use the dedicated test-profile script with --observe-stock");
    }
    probe::observe()
}

#[cfg(windows)]
mod probe {
    use serde::Serialize;
    use std::{
        mem::size_of,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        ptr::{null, null_mut},
    };
    use windows_sys::{
        Win32::{
            Foundation::{FILETIME, HANDLE, HWND, LPARAM, RECT},
            Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO},
            Security::{
                GetTokenInformation, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TOKEN_STATISTICS,
                TokenElevationType, TokenElevationTypeDefault, TokenStatistics,
            },
            System::{
                SystemInformation::GetWindowsDirectoryW,
                Threading::{
                    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
                    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
                },
            },
            UI::{
                HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
                WindowsAndMessaging::{
                    FindWindowW, GetShellWindow, GetWindowThreadProcessId, IsWindowVisible,
                    MONITORINFOF_PRIMARY, SMTO_ABORTIFHUNG, SMTO_ERRORONEXIT, SendMessageTimeoutW,
                    WM_NULL,
                },
            },
        },
        core::w,
    };

    type Check<T> = Result<T, &'static str>;

    #[derive(PartialEq, Eq)]
    struct Identity {
        logon: (i32, u32),
        unsplit: bool,
    }

    fn identity(process: HANDLE) -> Check<Identity> {
        let mut token = null_mut();
        // SAFETY: the OS supplies an owned token on success; buffers are typed and live throughout.
        unsafe {
            if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
                return Err("cannot identify process token");
            }
            let token = OwnedHandle::from_raw_handle(token);
            // Detect both full and filtered split-token administrators.
            let mut elevation: TOKEN_ELEVATION_TYPE = 0;
            let mut bytes = 0;
            let len = size_of::<TOKEN_ELEVATION_TYPE>() as u32;
            if GetTokenInformation(
                token.as_raw_handle(),
                TokenElevationType,
                (&raw mut elevation).cast(),
                len,
                &mut bytes,
            ) == 0
                || bytes != len
            {
                return Err("token elevation class unavailable");
            }
            let mut stats = TOKEN_STATISTICS::default();
            let size = size_of::<TOKEN_STATISTICS>() as u32;
            let mut used = 0;
            if GetTokenInformation(
                token.as_raw_handle(),
                TokenStatistics,
                (&raw mut stats).cast(),
                size,
                &mut used,
            ) == 0
                || used != size
            {
                return Err("cannot identify logon");
            }
            Ok(Identity {
                logon: (
                    stats.AuthenticationId.HighPart,
                    stats.AuthenticationId.LowPart,
                ),
                unsplit: elevation == TokenElevationTypeDefault,
            })
        }
    }

    fn explorer(pid: u32) -> Check<(OwnedHandle, u64, Identity)> {
        // SAFETY: all output lengths are in UTF-16 code units; the process stays open
        // through the subsequent window recheck, without termination or write access.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return Err("desktop owner unavailable");
            }
            let process = OwnedHandle::from_raw_handle(process);
            let handle = process.as_raw_handle();
            let mut dir = vec![0u16; 32768];
            let used = GetWindowsDirectoryW(dir.as_mut_ptr(), dir.len() as u32) as usize;
            if used == 0 || used >= dir.len() {
                return Err("cannot identify Windows directory");
            }
            let mut image = vec![0u16; 32768];
            let mut n = image.len() as u32;
            if QueryFullProcessImageNameW(handle, 0, image.as_mut_ptr(), &mut n) == 0 {
                return Err("cannot identify desktop image");
            }
            let expected = String::from_utf16(&dir[..used]).map_err(|_| "invalid system path")?
                + "\\explorer.exe";
            if !String::from_utf16(&image[..n as usize])
                .map_err(|_| "invalid image path")?
                .eq_ignore_ascii_case(&expected)
            {
                return Err("non-system desktop owner");
            }
            let mut created = FILETIME::default();
            if GetProcessTimes(
                handle,
                &mut created,
                &mut FILETIME::default(),
                &mut FILETIME::default(),
                &mut FILETIME::default(),
            ) == 0
            {
                return Err("cannot verify Explorer creation time");
            }
            Ok((
                process,
                (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
                identity(handle)?,
            ))
        }
    }

    #[derive(Serialize, Eq, Ord, PartialEq, PartialOrd)]
    struct Display {
        primary: bool,
        screen: [i32; 4],
        work: [i32; 4],
    }

    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        context: LPARAM,
    ) -> i32 {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: synchronous enumeration supplies the live monitor and caller-owned vector.
        let displays = unsafe { &mut *(context as *mut Vec<Display>) };
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return 0;
        }
        let m = info.rcMonitor;
        let w = info.rcWork;
        if w.left < m.left
            || w.top < m.top
            || w.right > m.right
            || w.bottom > m.bottom
            || w.left >= w.right
            || w.top >= w.bottom
        {
            return 0;
        }
        displays.push(Display {
            primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            screen: [m.left, m.top, m.right, m.bottom],
            work: [w.left, w.top, w.right, w.bottom],
        });
        1
    }

    fn owners() -> Check<(HWND, HWND, u32)> {
        // SAFETY: all class literals are terminated UTF-16. WM_NULL has no payload;
        // fail on a hung or destroyed window rather than waiting indefinitely.
        unsafe {
            if !FindWindowW(w!("NativeShellRunningWindowsPreview01"), null()).is_null() {
                return Err("native panel still present");
            }
            let desktop = GetShellWindow();
            let tray = FindWindowW(w!("Shell_TrayWnd"), null());
            let mut pid = 0;
            let mut tray_pid = 0;
            if desktop.is_null()
                || tray.is_null()
                || IsWindowVisible(tray) == 0
                || GetWindowThreadProcessId(desktop, &mut pid) == 0
                || GetWindowThreadProcessId(tray, &mut tray_pid) == 0
                || pid == 0
                || pid != tray_pid
            {
                return Err("desktop and visible taskbar have no common owner");
            }
            for hwnd in [desktop, tray] {
                if SendMessageTimeoutW(
                    hwnd,
                    WM_NULL,
                    0,
                    0,
                    SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                    1000,
                    null_mut(),
                ) == 0
                {
                    return Err("Explorer desktop or taskbar unresponsive");
                }
            }
            Ok((desktop, tray, pid))
        }
    }

    #[derive(PartialEq, Eq)]
    struct Desktop {
        pid: u32,
        created: u64,
        owner: Identity,
        displays: Vec<Display>,
    }

    fn sample() -> Check<Desktop> {
        // Only this short-lived thread switches to physical pixels.
        if unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
            .is_null()
        {
            return Err("per-monitor DPI unavailable");
        }
        let before = owners()?;
        let (_process, created, owner) = explorer(before.2)?;
        let mut displays: Vec<Display> = Vec::new();
        // SAFETY: the callback borrows the vector only during this synchronous call.
        if unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(collect),
                (&raw mut displays) as LPARAM,
            )
        } == 0
            || displays.iter().filter(|d| d.primary).count() != 1
        {
            return Err("cannot capture every work area");
        }
        displays.sort();
        if before != owners()? {
            return Err("Explorer changed during sampling");
        }
        Ok(Desktop {
            pid: before.2,
            created,
            owner,
            displays,
        })
    }

    pub fn observe() -> Check<()> {
        // SAFETY: pseudo-handle is valid for this process and is never closed.
        let caller = identity(unsafe { GetCurrentProcess() })?;
        if !caller.unsplit {
            return Err("ordinary non-admin profile required");
        }
        let desktop = sample()?;
        if caller != desktop.owner {
            return Err("desktop belongs to another logon");
        }
        println!(
            "{}",
            serde_json::json!({
                "logon": caller.logon, "pid": desktop.pid,
                "created": desktop.created.to_string(), "displays": desktop.displays,
            })
        );
        Ok(())
    }

    #[test]
    #[ignore = "read-only smoke on the dedicated disposable Windows Server branch"]
    fn hosted_stock_desktop() {
        for (key, value) in [
            ("RUNNER_ENVIRONMENT", "github-hosted"),
            ("GITHUB_REPOSITORY", "native-rs/shell"),
            ("GITHUB_REF", "refs/heads/qa/stock-desktop-probe"),
            ("GITHUB_EVENT_NAME", "push"),
        ] {
            assert_eq!(std::env::var(key).as_deref(), Ok(value));
        }
        let first = sample().expect("existing responsive stock Explorer");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let second = sample().expect("second observation of stock Explorer");
        assert!(
            first == second,
            "desktop identity, tray or work areas changed"
        );
        println!(
            "PASS: responsive system Explorer, visible taskbar and {} stable work area(s); same logon, no replacement proven",
            first.displays.len()
        );
    }
}
