//! Optional, side-by-side running-windows preview. No hooks into Explorer or input.
use crate::taskbar_model::{
    self, Facts, Identity, Intent, MAX_WINDOWS, Model, Observation, Ticket,
};
use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    COLOR_3DFACE, GetMonitorInfoW, HBRUSH, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::w;

const WAKE: u32 = WM_APP + 31;
const RESCAN_TIMER: usize = 1;
const TILES: usize = 5;
const MAX_EVENT_LOSSES: usize = MAX_WINDOWS * 2;
const MAX_ENUMERATED: usize = 2048;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn identity(hwnd: HWND) -> Option<Identity> {
    let mut process = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut process) };
    (thread != 0 && process != 0).then_some(Identity {
        handle: hwnd as usize,
        process,
        thread,
    })
}

fn window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let length = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) }.max(0);
    String::from_utf16_lossy(&buf[..length as usize])
}

fn title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // For another process GetWindowText reads the top-level caption, not an
    // unbounded SendMessage to whatever UI thread happens to own the window.
    let length = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) }.max(0);
    String::from_utf16_lossy(&buf[..length as usize])
        .chars()
        .filter(|ch| !ch.is_control())
        .take(96)
        .collect()
}

fn uncloaked(hwnd: HWND) -> bool {
    let mut flags = 0u32;
    let status = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&mut flags as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    status >= 0 && flags == 0
}

fn eligible(hwnd: HWND, id: Identity, excluded_pid: u32, shell: HWND, desktop: HWND) -> bool {
    let (root, visible, style, extra, owner) = unsafe {
        (
            GetAncestor(hwnd, GA_ROOT) == hwnd,
            IsWindowVisible(hwnd) != 0,
            GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
            GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
            GetWindow(hwnd, GW_OWNER),
        )
    };
    if !root || !visible || id.process == excluded_pid || hwnd == shell || hwnd == desktop {
        return false;
    }
    let class = window_class(hwnd);
    let shell_surface = [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "TaskListThumbnailWnd",
        "Shell_InputSwitchTopLevelWindow",
    ]
    .iter()
    .any(|value| class.eq_ignore_ascii_case(value));
    Facts {
        root,
        visible,
        uncloaked: !shell_surface && uncloaked(hwnd),
        ours: false,
        shell_surface,
        child: style & WS_CHILD != 0,
        tool: extra & WS_EX_TOOLWINDOW != 0,
        no_activate: extra & WS_EX_NOACTIVATE != 0,
        owned: !owner.is_null(),
        explicit_app: extra & WS_EX_APPWINDOW != 0,
    }
    .eligible()
}

fn owned_by(mut window: HWND, root: HWND) -> bool {
    if root.is_null() {
        return false;
    }
    for _ in 0..32 {
        if window == root {
            return true;
        }
        if window.is_null() {
            return false;
        }
        window = unsafe { GetWindow(window, GW_OWNER) };
    }
    false
}

fn ownership_chain(mut window: HWND) -> Vec<usize> {
    let mut result = Vec::new();
    for _ in 0..32 {
        if window.is_null() || result.contains(&(window as usize)) {
            break;
        }
        result.push(window as usize);
        window = unsafe { GetWindow(window, GW_OWNER) };
    }
    result
}

struct Snapshot {
    excluded_pid: u32,
    shell: HWND,
    desktop: HWND,
    scanned: usize,
    entries: Vec<Observation>,
}

unsafe extern "system" fn collect(hwnd: HWND, raw: LPARAM) -> i32 {
    // EnumWindows invokes synchronously while Snapshot is alive on this thread.
    let snapshot = unsafe { &mut *(raw as *mut Snapshot) };
    snapshot.scanned += 1;
    if snapshot.scanned > MAX_ENUMERATED || snapshot.entries.len() >= MAX_WINDOWS {
        return 0;
    }
    let Some(id) = identity(hwnd) else { return 1 };
    if eligible(
        hwnd,
        id,
        snapshot.excluded_pid,
        snapshot.shell,
        snapshot.desktop,
    ) {
        let title = title(hwnd);
        if !title.trim().is_empty() && identity(hwnd) == Some(id) {
            snapshot.entries.push(Observation {
                id,
                title,
                active: false,
                minimized: unsafe { IsIconic(hwnd) } != 0,
            });
        }
    }
    1
}

fn snapshot(excluded_pid: u32) -> Vec<Observation> {
    let mut state = Snapshot {
        excluded_pid,
        shell: unsafe { GetShellWindow() },
        desktop: unsafe { GetDesktopWindow() },
        scanned: 0,
        entries: Vec::new(),
    };
    unsafe { EnumWindows(Some(collect), (&mut state as *mut Snapshot) as LPARAM) };
    let chain = ownership_chain(unsafe { GetForegroundWindow() });
    let active = taskbar_model::visible_owner(&chain, |hwnd| {
        state.entries.iter().any(|e| e.id.handle == hwnd)
    });
    for e in &mut state.entries {
        e.active = active == Some(e.id.handle);
    }
    state.entries
}

fn perform(ticket: Ticket, model: &Model, excluded_pid: u32) -> &'static str {
    let hwnd = ticket.id.handle as HWND;
    let (shell, desktop) = unsafe { (GetShellWindow(), GetDesktopWindow()) };
    if !model.has(ticket)
        || identity(hwnd) != Some(ticket.id)
        || !eligible(hwnd, ticket.id, excluded_pid, shell, desktop)
        || title(hwnd).trim().is_empty()
    {
        return "Окно уже изменилось или закрыто";
    }
    let foreground = unsafe { GetForegroundWindow() };
    let minimized = unsafe { IsIconic(hwnd) } != 0;
    let chain = ownership_chain(foreground);
    let active = taskbar_model::visible_owner(&chain, |handle| {
        model.tasks.iter().any(|t| t.ticket.id.handle == handle)
    });
    match taskbar_model::intent(minimized, active == Some(ticket.id.handle)) {
        Intent::Minimize => {
            if unsafe { ShowWindowAsync(hwnd, SW_MINIMIZE) } != 0 {
                "Свернуть: запрос принят Windows"
            } else {
                "Windows не приняла запрос на сворачивание"
            }
        }
        action => {
            if action == Intent::RestoreAndActivate
                && unsafe { ShowWindowAsync(hwnd, SW_RESTORE) } == 0
            {
                return "Windows не приняла запрос на восстановление";
            }
            let mut target = hwnd;
            if unsafe { IsWindowEnabled(hwnd) } == 0 {
                let popup = unsafe { GetLastActivePopup(hwnd) };
                if popup != hwnd
                    && owned_by(popup, hwnd)
                    && identity(popup).is_some_and(|id| id.process == ticket.id.process)
                    && unsafe { IsWindowVisible(popup) != 0 && IsWindowEnabled(popup) != 0 }
                    && uncloaked(popup)
                {
                    target = popup;
                }
            }
            // No AttachThreadInput, simulated keys or other focus workarounds.
            if unsafe { SetForegroundWindow(target) } == 0 {
                "Windows не разрешила вывести окно на передний план"
            } else {
                "Вывести окно: запрос принят Windows"
            }
        }
    }
}

#[derive(Default)]
struct Pending {
    host: HWND,
    queued: bool,
    destroyed: HashSet<usize>,
    known: HashSet<usize>,
    overflow: bool,
}

thread_local! {
    static PENDING: RefCell<Pending> = RefCell::new(Pending::default());
}

unsafe extern "system" fn changed(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if hwnd.is_null()
        || object != OBJID_WINDOW
        || child != 0
        || !matches!(
            event,
            EVENT_SYSTEM_FOREGROUND
                | EVENT_SYSTEM_MINIMIZESTART
                | EVENT_SYSTEM_MINIMIZEEND
                | EVENT_OBJECT_CREATE
                | EVENT_OBJECT_DESTROY
                | EVENT_OBJECT_SHOW
                | EVENT_OBJECT_HIDE
                | EVENT_OBJECT_STATECHANGE
                | EVENT_OBJECT_NAMECHANGE
                | EVENT_OBJECT_PARENTCHANGE
                | EVENT_OBJECT_CLOAKED
                | EVENT_OBJECT_UNCLOAKED
        )
    {
        return;
    }
    let observed = PENDING.with(|slot| slot.borrow().known.contains(&(hwnd as usize)));
    // A window-object event may still refer to a child HWND. Ignore those
    // except when a previously tracked task changes parent/dies.
    if !observed && (event == EVENT_OBJECT_DESTROY || unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd)
    {
        return;
    }
    let host = PENDING.with(|slot| {
        let mut pending = slot.borrow_mut();
        if pending.host.is_null() {
            return null_mut();
        }
        if event == EVENT_OBJECT_DESTROY {
            if pending.destroyed.len() < MAX_EVENT_LOSSES {
                pending.destroyed.insert(hwnd as usize);
            } else {
                pending.overflow = true;
            }
        }
        if pending.queued {
            null_mut()
        } else {
            pending.queued = true;
            pending.host
        }
    });
    if !host.is_null() {
        // One shot per burst. Idle means a blocked message loop, no scans.
        if unsafe { SetTimer(host, RESCAN_TIMER, 34, None) } == 0
            && unsafe { PostMessageW(host, WAKE, 0, 0) } == 0
        {
            PENDING.with(|slot| slot.borrow_mut().queued = false);
        }
    }
}

struct Hooks(Vec<HWINEVENTHOOK>);
impl Hooks {
    fn new(skip_self: bool) -> io::Result<Self> {
        let mut hooks = Self(Vec::new());
        for (min, max) in [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_UNCLOAKED),
        ] {
            let flags = WINEVENT_OUTOFCONTEXT
                | if skip_self {
                    WINEVENT_SKIPOWNPROCESS
                } else {
                    0
                };
            let handle =
                unsafe { SetWinEventHook(min, max, null_mut(), Some(changed), 0, 0, flags) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            hooks.0.push(handle);
        }
        Ok(hooks)
    }
}
impl Drop for Hooks {
    fn drop(&mut self) {
        for hook in self.0.drain(..) {
            unsafe { UnhookWinEvent(hook) };
        }
    }
}

fn perform_pending(model: &mut Model, flush: bool) {
    let (destroyed, overflow) = PENDING.with(|slot| {
        let mut pending = slot.borrow_mut();
        if flush {
            pending.queued = false;
        }
        (
            std::mem::take(&mut pending.destroyed),
            std::mem::take(&mut pending.overflow),
        )
    });
    model.invalidate(&destroyed, overflow);
}

struct Preview {
    model: Model,
    page: usize,
    fixed: [HWND; 3],
    tiles: Vec<(HWND, Ticket)>,
    width: i32,
}
impl Preview {
    fn refresh(&mut self, hwnd: HWND) {
        perform_pending(&mut self.model, true);
        self.model.update(snapshot(std::process::id()));
        PENDING.with(|slot| {
            slot.borrow_mut().known = self
                .model
                .tasks
                .iter()
                .map(|task| task.ticket.id.handle)
                .collect();
        });
        self.repaint(hwnd);
    }

    fn repaint(&mut self, hwnd: HWND) {
        let pages = self.model.tasks.len().div_ceil(TILES).max(1);
        self.page = self.page.min(pages - 1);
        let tasks: Vec<_> = self
            .model
            .tasks
            .iter()
            .skip(self.page * TILES)
            .take(TILES)
            .collect();
        if !self
            .tiles
            .iter()
            .map(|(_, key)| *key)
            .eq(tasks.iter().map(|t| t.ticket))
        {
            for (tile, _) in self.tiles.drain(..) {
                unsafe { DestroyWindow(tile) };
            }
            let cell = (self.width - 16) / TILES as i32;
            for (index, task) in tasks.iter().enumerate() {
                let tile = child(
                    hwnd,
                    w!("BUTTON"),
                    "",
                    [8 + index as i32 * cell, 33, cell - 4, 25],
                );
                if !tile.is_null() {
                    self.tiles.push((tile, task.ticket));
                }
            }
        }
        for (tile, key) in &self.tiles {
            if let Some(task) = tasks.iter().find(|task| task.ticket == *key) {
                let state = if task.active {
                    "● "
                } else if task.minimized {
                    "– "
                } else {
                    ""
                };
                unsafe { SetWindowTextW(*tile, wide(&format!("{state}{}", task.title)).as_ptr()) };
            }
        }
        let status = format!(
            "Окна · {} · страница {} из {}",
            self.model.tasks.len(),
            self.page + 1,
            pages
        );
        unsafe { SetWindowTextW(self.fixed[0], wide(&status).as_ptr()) };
    }
}

fn child(hwnd: HWND, class: *const u16, title: &str, position: [i32; 4]) -> HWND {
    unsafe {
        CreateWindowExW(
            0,
            class,
            wide(title).as_ptr(),
            WS_CHILD | WS_VISIBLE,
            position[0],
            position[1],
            position[2],
            position[3],
            hwnd,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        // Keep the real foreground app active when clicking a task button.
        return MA_NOACTIVATE as LRESULT;
    }
    if msg == WM_DESTROY {
        unsafe {
            KillTimer(hwnd, RESCAN_TIMER);
            PostQuitMessage(0);
        }
        return 0;
    }
    let state =
        unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Preview>).as_ref() };
    if let Some(state) = state
        && let Ok(mut state) = state.try_borrow_mut()
    {
        if msg == WAKE || (msg == WM_TIMER && wp == RESCAN_TIMER) {
            unsafe { KillTimer(hwnd, RESCAN_TIMER) };
            state.refresh(hwnd);
            return 0;
        }
        if msg == WM_COMMAND && (wp >> 16) as u16 == BN_CLICKED as u16 {
            let command = lp as HWND;
            if !command.is_null() {
                if command == state.fixed[2] {
                    unsafe { DestroyWindow(hwnd) };
                } else if command == state.fixed[1] {
                    state.page = (state.page + 1) % state.model.tasks.len().div_ceil(TILES).max(1);
                    state.repaint(hwnd);
                } else if let Some(ticket) = state
                    .tiles
                    .iter()
                    .find(|(h, _)| *h == command)
                    .map(|(_, t)| *t)
                {
                    perform_pending(&mut state.model, false);
                    let status = perform(ticket, &state.model, std::process::id());
                    unsafe { SetWindowTextW(state.fixed[0], wide(status).as_ptr()) };
                }
                return 0;
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

pub fn show_preview() -> io::Result<()> {
    let class = w!("NativeShellRunningWindowsPreview01");
    let instance = unsafe { GetModuleHandleW(null()) };
    let registered = WNDCLASSW {
        lpfnWndProc: Some(procedure),
        hInstance: instance,
        hbrBackground: (COLOR_3DFACE + 1) as HBRUSH,
        lpszClassName: class,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&registered) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let display = unsafe { MonitorFromWindow(null_mut(), MONITOR_DEFAULTTOPRIMARY) };
    if unsafe { GetMonitorInfoW(display, &mut monitor) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let RECT {
        left,
        top,
        right,
        bottom,
    } = monitor.rcWork;
    let width = (right - left - 12).min(750);
    if width < 410 || bottom - top < 92 {
        return Err(io::Error::other(
            "Рабочая область слишком мала для списка окон",
        ));
    }
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class,
            w!("native. · Окна (пробный запуск)"),
            WS_POPUP | WS_BORDER,
            left + (right - left - width) / 2,
            bottom - 73,
            width,
            64,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(io::Error::last_os_error());
    }
    let model = RefCell::new(Preview {
        model: Model::default(),
        page: 0,
        tiles: Vec::new(),
        width: width - 2,
        fixed: [
            child(
                hwnd,
                w!("STATIC"),
                "Окна · пробный запуск",
                [8, 8, width - 191, 20],
            ),
            child(hwnd, w!("BUTTON"), "Дальше", [width - 171, 4, 77, 24]),
            child(hwnd, w!("BUTTON"), "Закрыть", [width - 88, 4, 77, 24]),
        ],
    });
    if model.borrow().fixed.iter().any(|handle| handle.is_null()) {
        unsafe { DestroyWindow(hwnd) };
        return Err(io::Error::other("Не удалось создать кнопки списка окон"));
    }
    // The RefCell remains at this address until all window messages and hooks end.
    unsafe {
        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            (&model as *const RefCell<Preview>) as isize,
        )
    };
    PENDING.with(|slot| slot.borrow_mut().host = hwnd);
    let result = (|| {
        let _hooks = Hooks::new(true)?;
        model.borrow_mut().refresh(hwnd);
        unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        let mut message = MSG::default();
        loop {
            match unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } {
                -1 => return Err(io::Error::last_os_error()),
                0 => return Ok(()),
                _ => unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                },
            }
        }
    })();
    PENDING.with(|slot| *slot.borrow_mut() = Pending::default());
    unsafe {
        if IsWindow(hwnd) != 0 {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DestroyWindow(hwnd);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    struct OwnedWindow(HWND);
    impl OwnedWindow {
        fn new(text: &str, extra: u32, style: u32, owner: HWND) -> Self {
            let hwnd = unsafe {
                CreateWindowExW(
                    extra,
                    w!("STATIC"),
                    wide(text).as_ptr(),
                    style,
                    40,
                    40,
                    150,
                    100,
                    owner,
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                )
            };
            assert!(!hwnd.is_null(), "fixture window creation failed");
            Self(hwnd)
        }
    }
    impl Drop for OwnedWindow {
        fn drop(&mut self) {
            if unsafe { IsWindow(self.0) } != 0 {
                unsafe { DestroyWindow(self.0) };
            }
        }
    }

    fn settle(mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut message = MSG::default();
        while Instant::now() < deadline {
            while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            if condition() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(12));
        }
        false
    }

    #[test]
    #[ignore = "requires an interactive disposable Windows desktop"]
    fn real_fixture_windows() {
        let shell = unsafe { GetShellWindow() };
        let foreground_before = unsafe { GetForegroundWindow() };
        let normal = OwnedWindow::new(
            "native taskbar QA root",
            0,
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            null_mut(),
        );
        let target = normal.0;
        let tool = OwnedWindow::new(
            "native taskbar QA tool",
            WS_EX_TOOLWINDOW,
            WS_POPUP | WS_VISIBLE,
            null_mut(),
        );
        let owned = OwnedWindow::new("native taskbar QA owned", 0, WS_POPUP | WS_VISIBLE, target);
        let explicit = OwnedWindow::new(
            "native taskbar QA separate",
            WS_EX_APPWINDOW,
            WS_POPUP | WS_VISIBLE,
            target,
        );
        let child = OwnedWindow::new("native taskbar QA child", 0, WS_CHILD | WS_VISIBLE, target);
        let hidden = OwnedWindow::new(
            "native taskbar QA hidden",
            0,
            WS_OVERLAPPEDWINDOW,
            null_mut(),
        );
        let host = OwnedWindow::new(
            "native taskbar QA event host",
            WS_EX_TOOLWINDOW,
            WS_POPUP,
            null_mut(),
        );

        // The fixture uses one process and passes 0; production always excludes
        // its PID and installs the out-of-context hooks with SKIPOWNPROCESS.
        let observed = |hwnd: HWND, pid| {
            snapshot(pid)
                .into_iter()
                .any(|e| e.id.handle == hwnd as usize)
        };
        assert!(settle(|| observed(target, 0) && observed(explicit.0, 0)));
        assert!(!observed(target, std::process::id()));
        for hwnd in [tool.0, owned.0, child.0, hidden.0, shell, unsafe {
            GetDesktopWindow()
        }] {
            assert!(!observed(hwnd, 0));
        }

        PENDING.with(|slot| {
            let mut slot = slot.borrow_mut();
            slot.host = host.0;
            slot.known.insert(target as usize);
        });
        let hooks = Hooks::new(false).expect("install the real fixture hooks");
        let mut model = Model::default();
        model.update(snapshot(0));
        let ticket = model
            .tasks
            .iter()
            .find(|t| t.ticket.id.handle == target as usize)
            .unwrap()
            .ticket;

        // Only act on the owned synthetic fixture, never the existing foreground app.
        assert!(
            unsafe { SetForegroundWindow(target) } != 0,
            "disposable desktop disallowed foreground"
        );
        assert!(settle(|| unsafe { GetForegroundWindow() } == target));
        assert_eq!(
            perform(ticket, &model, 0),
            "Свернуть: запрос принят Windows"
        );
        assert!(settle(|| unsafe { IsIconic(target) } != 0));
        assert!(
            snapshot(0)
                .iter()
                .any(|w| w.id.handle == target as usize && w.minimized)
        );
        assert!(settle(|| PENDING.with(|slot| slot.borrow().queued)));
        perform_pending(&mut model, true);
        let _ = perform(ticket, &model, 0); // foreground rights may be withheld; restore is still requested.
        assert!(settle(|| unsafe { IsIconic(target) } == 0));

        drop(normal);
        assert!(settle(|| PENDING.with(|slot| slot
            .borrow()
            .destroyed
            .contains(&(target as usize)))));
        perform_pending(&mut model, true);
        assert!(!model.has(ticket));
        assert_eq!(
            perform(ticket, &model, 0),
            "Окно уже изменилось или закрыто"
        );
        assert_eq!(unsafe { GetShellWindow() }, shell);
        // No focus manipulations on the user's pre-existing foreground window.
        eprintln!(
            "Windows controlled fixture: active/minimized/restored/destroyed; original foreground recorded: {foreground_before:p}"
        );
        drop(hooks);
        unsafe { KillTimer(host.0, RESCAN_TIMER) };
        PENDING.with(|slot| *slot.borrow_mut() = Pending::default());
    }
}
