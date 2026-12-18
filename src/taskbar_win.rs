//! Optional, side-by-side running-windows preview. No hooks into Explorer or input.
use crate::taskbar_model::{
    self, Facts, Identity, Intent, MAX_WINDOWS, Model, Observation, Ticket,
};
use crate::{supervised::Protocol, taskbar_layout::Layout};
use native_ui::{Rgb, Theme};
use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{
    HCF_HIGHCONTRASTON, HIGHCONTRASTW, HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent,
};
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_SELECTED};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::w;

const WAKE: u32 = WM_APP + 31;
const RESCAN_TIMER: usize = 1;
const SUPERVISOR_TIMER: usize = 2;
const SUPERVISOR_READY: u32 = WM_APP + 32;
const SUPERVISOR_TICK_MS: u32 = 2_000;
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

fn perform_pending(model: &mut Model, flush: bool) -> bool {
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
    model.invalidate(&destroyed, overflow)
}

struct Tile {
    button: HWND,
    ticket: Ticket,
    // At most the visible row holds a private copy. Never keep a borrowed
    // application's HICON alive after that application's window has gone.
    icon: HICON,
    caption: String,
}

impl Drop for Tile {
    fn drop(&mut self) {
        if !self.icon.is_null() {
            unsafe { DestroyIcon(self.icon) };
        }
    }
}

fn class_icon(ticket: Ticket) -> HICON {
    let source = ticket.id.handle as HWND;
    if identity(source) != Some(ticket.id) {
        return null_mut();
    }
    for field in [GCLP_HICONSM, GCLP_HICON] {
        let icon = unsafe { GetClassLongPtrW(source, field) } as HICON;
        if !icon.is_null() {
            let owned = unsafe { CopyIcon(icon) };
            if !owned.is_null() {
                return owned;
            }
        }
    }
    null_mut()
}

#[derive(Clone, Copy)]
struct Paint {
    frame: u32,
    edge: u32,
    ink: u32,
    dim: u32,
    press: u32,
    active: u32,
}

impl Paint {
    fn read() -> Self {
        let mut contrast = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let high = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                (&mut contrast as *mut HIGHCONTRASTW).cast(),
                0,
            ) != 0
                && contrast.dwFlags & HCF_HIGHCONTRASTON != 0
        };
        if high {
            return unsafe {
                Self {
                    frame: GetSysColor(COLOR_WINDOW),
                    edge: GetSysColor(COLOR_WINDOWTEXT),
                    ink: GetSysColor(COLOR_WINDOWTEXT),
                    dim: GetSysColor(COLOR_WINDOWTEXT),
                    press: GetSysColor(COLOR_WINDOW),
                    active: GetSysColor(COLOR_HIGHLIGHT),
                }
            };
        }
        let bg = unsafe { GetSysColor(COLOR_WINDOW) };
        let dark = (bg & 0xFF) + ((bg >> 8) & 0xFF) + ((bg >> 16) & 0xFF) < 384;
        let theme = if dark { Theme::DARK } else { Theme::LIGHT };
        let c = theme.colors;
        let rgb = |color: Rgb| {
            u32::from(color.0) | (u32::from(color.1) << 8) | (u32::from(color.2) << 16)
        };
        Self {
            frame: rgb(c.canvas),
            edge: rgb(c.edge),
            ink: rgb(c.ink),
            dim: rgb(c.muted),
            press: rgb(c.pressed),
            active: rgb(c.action),
        }
    }
}

struct Preview {
    unhealthy: bool,
    supervisor: Option<Protocol>,
    model: Model,
    page: usize,
    controls: [HWND; 3],
    start: Option<(HWND, async_channel::Sender<()>)>,
    tiles: Vec<Tile>,
    layout: Layout,
    paint: Paint,
    font: HFONT,
    notice: Option<(Ticket, &'static str)>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        if !self.font.is_null() {
            unsafe { DeleteObject(self.font) };
        }
    }
}

impl Preview {
    fn refresh(&mut self, hwnd: HWND, first: bool) {
        let lost = perform_pending(&mut self.model, true);
        let changed = self.model.update(snapshot(std::process::id()));
        let notice = self.notice.filter(|(ticket, _)| self.model.has(*ticket));
        // Explicit page/theme/DPI changes use repaint directly. Initial empty
        // layouts and a failed child creation still need their normal retry.
        if !first
            && !lost
            && !changed
            && self.notice == notice
            && self.tiles.len() == self.layout.visible
        {
            return;
        }
        self.notice = notice;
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

    fn set_layout(&mut self, hwnd: HWND, layout: Layout) {
        let changed = self.layout.rect != layout.rect;
        if self.layout.dpi != layout.dpi || self.font.is_null() {
            let font = unsafe {
                CreateFontW(
                    -layout.px(13),
                    0,
                    0,
                    0,
                    FW_NORMAL as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.into(),
                    OUT_DEFAULT_PRECIS.into(),
                    CLIP_DEFAULT_PRECIS.into(),
                    CLEARTYPE_QUALITY.into(),
                    DEFAULT_PITCH.into(),
                    w!("Segoe UI"),
                )
            };
            if !font.is_null() {
                if !self.font.is_null() {
                    unsafe { DeleteObject(self.font) };
                }
                self.font = font;
            }
        }
        let [x, y, width, height] = layout.rect;
        if changed {
            unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        }
        if changed || self.layout.dpi != layout.dpi {
            let round = layout.px(16);
            let region = unsafe { CreateRoundRectRgn(0, 0, width + 1, height + 1, round, round) };
            if !region.is_null() && unsafe { SetWindowRgn(hwnd, region, 1) } == 0 {
                unsafe { DeleteObject(region) };
            }
        }
        self.layout = layout;
    }

    fn repaint(&mut self, hwnd: HWND) {
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(48);
        let Some(layout) = primary_work().and_then(|work| {
            Layout::with_mark(
                work,
                dpi,
                self.model.tasks.len(),
                self.page,
                self.start.is_some(),
            )
        }) else {
            self.unhealthy = true;
            // If Windows removes the work area or makes it too small, close this
            // optional surface instead of covering controls outside the new area.
            unsafe { DestroyWindow(hwnd) };
            return;
        };
        self.set_layout(hwnd, layout);
        self.page = layout.page;
        let first = layout.page * layout.capacity;
        let count = layout.visible;
        let task_keys = self
            .model
            .tasks
            .iter()
            .skip(first)
            .take(count)
            .map(|t| t.ticket);
        if !self.tiles.iter().map(|t| t.ticket).eq(task_keys) {
            let old = std::mem::take(&mut self.tiles);
            // Retain the identity and owned icon of unchanged visible slots; when
            // replacing a ticket, create a new HWND so a queued click cannot be
            // repurposed for a different task on the new page.
            let mut old = old.into_iter().map(Some).collect::<Vec<_>>();
            for (index, task) in self.model.tasks.iter().skip(first).take(count).enumerate() {
                let prior = old
                    .iter_mut()
                    .find(|t| t.as_ref().is_some_and(|t| t.ticket == task.ticket));
                if let Some(prior) = prior {
                    self.tiles
                        .push(prior.take().expect("verified visible ticket"));
                } else {
                    let button = child(hwnd, &task.title, layout.task(index));
                    if !button.is_null() {
                        self.tiles.push(Tile {
                            button,
                            ticket: task.ticket,
                            icon: class_icon(task.ticket),
                            caption: task.title.clone(),
                        });
                    }
                }
            }
            for tile in old.into_iter().flatten() {
                unsafe { DestroyWindow(tile.button) };
            }
        }
        for (index, tile) in self.tiles.iter_mut().enumerate() {
            position(tile.button, layout.task(index));
            if let Some(task) = self
                .model
                .tasks
                .iter()
                .skip(first)
                .take(count)
                .find(|task| task.ticket == tile.ticket)
            {
                let caption = self
                    .notice
                    .filter(|(ticket, _)| *ticket == task.ticket)
                    .map_or_else(
                        || task.title.clone(),
                        |(_, msg)| format!("{} · {}", msg, task.title),
                    );
                if tile.caption != caption {
                    unsafe { SetWindowTextW(tile.button, wide(&caption).as_ptr()) };
                    tile.caption = caption;
                }
            }
            unsafe { InvalidateRect(tile.button, null(), 0) };
        }
        if let Some((button, _)) = &self.start {
            position(*button, layout.mark());
            unsafe { InvalidateRect(*button, null(), 0) };
        }
        for (index, control) in self.controls.into_iter().enumerate() {
            position(control, layout.control(index));
            unsafe {
                EnableWindow(
                    control,
                    i32::from(
                        index == 2
                            || if index == 0 {
                                self.page > 0
                            } else {
                                self.page + 1 < self.layout.pages
                            },
                    ),
                );
                ShowWindow(
                    control,
                    if index == 2 || layout.pages > 1 {
                        SW_SHOWNOACTIVATE
                    } else {
                        SW_HIDE
                    },
                );
                InvalidateRect(control, null(), 0);
            };
        }
        unsafe { InvalidateRect(hwnd, null(), 1) };
    }

    fn erase(&self, hwnd: HWND, dc: HDC) {
        let mut r = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut r) } == 0 {
            return;
        }
        fill(dc, &r, self.paint.frame, false);
        fill(dc, &r, self.paint.edge, true);
        if self.tiles.is_empty() {
            r.left += self.layout.mark_width + self.layout.px(12);
            r.right -= self.layout.px(36);
            self.draw_text(dc, &mut r, "Нет открытых окон", self.paint.dim, DT_LEFT);
        }
    }

    fn draw_text(
        &self,
        dc: HDC,
        area: &mut RECT,
        value: &str,
        color: u32,
        flags: DRAW_TEXT_FORMAT,
    ) {
        let value = wide(value);
        let old_font = (!self.font.is_null()).then(|| unsafe { SelectObject(dc, self.font) });
        unsafe {
            let old_mode = SetBkMode(dc, TRANSPARENT as i32);
            let old_color = SetTextColor(dc, color);
            DrawTextW(
                dc,
                value.as_ptr(),
                -1,
                area,
                flags | DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
            SetTextColor(dc, old_color);
            SetBkMode(dc, old_mode);
            if let Some(old) = old_font {
                SelectObject(dc, old);
            }
        }
    }

    fn draw(&self, item: &DRAWITEMSTRUCT) -> bool {
        let mut r = item.rcItem;
        let dc = item.hDC;
        let pressed = item.itemState & ODS_SELECTED != 0;
        fill(
            dc,
            &r,
            if pressed {
                self.paint.press
            } else {
                self.paint.frame
            },
            false,
        );
        if self
            .start
            .as_ref()
            .is_some_and(|(button, _)| *button == item.hwndItem)
        {
            // Same two strokes and dot as assets/native-mark.svg. No backing tile.
            let d = self.layout.px(24);
            let x = (r.left + r.right - d) / 2;
            let y = (r.top + r.bottom - d) / 2;
            let units = |tenths: i32| (tenths * d + 120) / 240;
            for (l, t, rr, b, diameter) in [
                (30, 52, 160, 108, 56),
                (80, 132, 210, 188, 56),
                (22, 138, 66, 182, 44),
            ] {
                unsafe {
                    let region = CreateRoundRectRgn(
                        x + units(l),
                        y + units(t),
                        x + units(rr) + 1,
                        y + units(b) + 1,
                        units(diameter),
                        units(diameter),
                    );
                    if !region.is_null() {
                        let brush = CreateSolidBrush(self.paint.ink);
                        if !brush.is_null() {
                            FillRgn(dc, region, brush);
                            DeleteObject(brush);
                        }
                        DeleteObject(region);
                    }
                }
            }
            return true;
        }
        if let Some(index) = self
            .controls
            .iter()
            .position(|&button| button == item.hwndItem)
        {
            let text = ["‹", "›", "×"][index];
            self.draw_text(
                dc,
                &mut r,
                text,
                if item.itemState & ODS_DISABLED != 0 {
                    self.paint.dim
                } else {
                    self.paint.ink
                },
                DT_CENTER,
            );
            return true;
        }
        let Some(tile) = self.tiles.iter().find(|t| t.button == item.hwndItem) else {
            return false;
        };
        let Some(task) = self.model.tasks.iter().find(|t| t.ticket == tile.ticket) else {
            return false;
        };
        let (size, inset, y_mid) = (
            self.layout.px(16),
            self.layout.px(8),
            (r.top + r.bottom) / 2,
        );
        let icon = if tile.icon.is_null() {
            unsafe { LoadIconW(null_mut(), IDI_APPLICATION) }
        } else {
            tile.icon
        };
        let bottom = r.bottom;
        if !icon.is_null() {
            unsafe {
                DrawIconEx(
                    dc,
                    r.left + inset,
                    y_mid - size / 2,
                    icon,
                    size,
                    size,
                    0,
                    null_mut(),
                    DI_NORMAL,
                )
            };
        }
        let mid = (r.left + r.right) / 2;
        r.left += inset + size + self.layout.px(7);
        r.right -= inset;
        self.draw_text(dc, &mut r, &tile.caption, self.paint.ink, DT_LEFT);
        // No app-logo backplates: only a small neutral bar beneath the active task.
        let half = self.layout.px(if task.active {
            10
        } else if task.minimized {
            2
        } else {
            4
        });
        let indicator = RECT {
            left: mid - half,
            top: bottom - self.layout.px(3),
            right: mid + half,
            bottom,
        };
        fill(
            dc,
            &indicator,
            if task.active {
                self.paint.active
            } else {
                self.paint.dim
            },
            false,
        );
        true
    }
}

fn fill(dc: HDC, bounds: &RECT, color: u32, border: bool) {
    let brush = unsafe { CreateSolidBrush(color) };
    if !brush.is_null() {
        unsafe {
            if border {
                FrameRect(dc, bounds, brush)
            } else {
                FillRect(dc, bounds, brush)
            };
            DeleteObject(brush);
        }
    }
}

fn primary_work() -> Option<[i32; 4]> {
    let display = unsafe { MonitorFromWindow(null_mut(), MONITOR_DEFAULTTOPRIMARY) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    (unsafe { GetMonitorInfoW(display, &mut info) } != 0).then_some([
        info.rcWork.left,
        info.rcWork.top,
        info.rcWork.right,
        info.rcWork.bottom,
    ])
}

fn position(hwnd: HWND, [x, y, width, height]: [i32; 4]) {
    unsafe {
        SetWindowPos(
            hwnd,
            null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

fn child(hwnd: HWND, title: &str, [x, y, width, height]: [i32; 4]) -> HWND {
    unsafe {
        CreateWindowExW(
            0,
            w!("BUTTON"),
            wide(title).as_ptr(),
            WS_CHILD | WS_VISIBLE | BS_OWNERDRAW as u32,
            x,
            y,
            width,
            height,
            hwnd,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_QUERYENDSESSION {
        // Do not tear down anything until Windows confirms the session ends.
        return 1;
    }
    if msg == WM_ENDSESSION && wp == 0 {
        return 0;
    }
    if msg == WM_MOUSEACTIVATE {
        // Keep the real foreground app active when clicking a task button.
        return MA_NOACTIVATE as LRESULT;
    }
    if msg == WM_NCDESTROY {
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
    if msg == WM_DESTROY {
        unsafe {
            KillTimer(hwnd, RESCAN_TIMER);
            KillTimer(hwnd, SUPERVISOR_TIMER);
            PostQuitMessage(0);
        }
        return 0;
    }
    let state =
        unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Preview>).as_ref() };
    if let Some(state) = state {
        if msg == WM_DRAWITEM
            && let Ok(state) = state.try_borrow()
            && let Some(item) = unsafe { (lp as *const DRAWITEMSTRUCT).as_ref() }
            && state.draw(item)
        {
            return 1;
        }
        if msg == WM_ERASEBKGND
            && let Ok(state) = state.try_borrow()
        {
            state.erase(hwnd, wp as HDC);
            return 1;
        }
        if msg == WM_ENDSESSION
            && let Ok(state) = state.try_borrow()
        {
            if let Some(supervisor) = &state.supervisor {
                let _ = supervisor.session_ending();
            }
            drop(state);
            // Destroy only the owned top-level window; do not log off.
            unsafe { DestroyWindow(hwnd) };
            return 0;
        }
        if let Ok(mut state) = state.try_borrow_mut() {
            if msg == SUPERVISOR_READY || (msg == WM_TIMER && wp == SUPERVISOR_TIMER) {
                if let Some(supervisor) = &state.supervisor
                    && (unsafe { IsWindowVisible(hwnd) } == 0 || supervisor.dispatch().is_err())
                {
                    state.unhealthy = true;
                    unsafe { DestroyWindow(hwnd) };
                }
                return 0;
            }
            if msg == WAKE || (msg == WM_TIMER && wp == RESCAN_TIMER) {
                unsafe { KillTimer(hwnd, RESCAN_TIMER) };
                state.refresh(hwnd, false);
                return 0;
            }
            if matches!(
                msg,
                WM_DISPLAYCHANGE
                    | WM_DPICHANGED
                    | WM_SETTINGCHANGE
                    | WM_SYSCOLORCHANGE
                    | WM_THEMECHANGED
            ) {
                // Relayout only, not a second enumeration or timer.
                state.paint = Paint::read();
                state.repaint(hwnd);
                return 0;
            }
            if msg == WM_COMMAND && (wp >> 16) as u16 == BN_CLICKED as u16 {
                let command = lp as HWND;
                if !command.is_null() {
                    if let Some((button, tx)) = &state.start
                        && command == *button
                    {
                        // Never re-enter GPUI while inside the native window callback.
                        let _ = tx.try_send(());
                    } else if command == state.controls[2] {
                        if let Some(supervisor) = &state.supervisor {
                            supervisor.request_quit();
                        }
                        unsafe { DestroyWindow(hwnd) };
                    } else if command == state.controls[1] {
                        state.page = (state.page + 1).min(state.layout.pages - 1);
                        state.repaint(hwnd);
                    } else if command == state.controls[0] {
                        state.page = state.page.saturating_sub(1);
                        state.repaint(hwnd);
                    } else if let Some(ticket) = state
                        .tiles
                        .iter()
                        .find(|item| item.button == command)
                        .map(|item| item.ticket)
                    {
                        perform_pending(&mut state.model, false);
                        let status = perform(ticket, &state.model, std::process::id());
                        state.notice = (!status.ends_with("запрос принят Windows"))
                            .then_some((ticket, status));
                        state.repaint(hwnd);
                    }
                    return 0;
                }
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

pub fn show_preview() -> io::Result<()> {
    // Opt-in process only; never change the normal GPUI launcher's DPI setup.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let _bar = open_bar(None, None)?;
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
}

// One owner on the GPUI thread. The heap address in GWLP_USERDATA stays stable
// as this value moves, and is disconnected before dropping the model or HWND.
pub(crate) struct Bar {
    hwnd: HWND,
    model: Box<RefCell<Preview>>,
    hooks: Option<Hooks>,
}

impl Bar {
    pub(crate) fn unhealthy(&self) -> bool {
        self.model.borrow().unhealthy
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        drop(self.hooks.take());
        PENDING.with(|slot| *slot.borrow_mut() = Pending::default());
        unsafe {
            if GetWindowLongPtrW(self.hwnd, GWLP_USERDATA)
                == self.model.as_ref() as *const _ as isize
            {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                DestroyWindow(self.hwnd);
            }
        }
    }
}

pub(crate) fn open_bar(
    start: Option<async_channel::Sender<()>>,
    supervisor: Option<Protocol>,
) -> io::Result<Bar> {
    let class = w!("NativeShellRunningWindowsPreview01");
    let instance = unsafe { GetModuleHandleW(null()) };
    let registered = WNDCLASSW {
        lpfnWndProc: Some(procedure),
        hInstance: instance,
        lpszClassName: class,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&registered) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let work = primary_work().ok_or_else(io::Error::last_os_error)?;
    let dpi = unsafe { GetDpiForSystem() }.max(48);
    let initial = if start.is_some() {
        Layout::with_mark(work, dpi, 0, 0, true)
    } else {
        Layout::new(work, dpi, 0, 0)
    }
    .ok_or_else(|| io::Error::other("Рабочая область слишком мала для панели окон"))?;
    let [x, y, width, height] = initial.rect;
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class,
            w!("native. · Панель окон Shell"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(io::Error::last_os_error());
    }
    let is_supervised = supervisor.is_some();
    let model = Box::new(RefCell::new(Preview {
        unhealthy: false,
        supervisor,
        model: Model::default(),
        page: 0,
        tiles: Vec::new(),
        layout: initial,
        paint: Paint::read(),
        font: null_mut(),
        notice: None,
        start: start.map(|tx| (child(hwnd, "Пуск · Shell", initial.mark()), tx)),
        controls: [
            child(hwnd, "Предыдущая страница", initial.control(0)),
            child(hwnd, "Следующая страница", initial.control(1)),
            child(hwnd, "Закрыть панель", initial.control(2)),
        ],
    }));
    let edge = initial.px(16);
    let region = unsafe { CreateRoundRectRgn(0, 0, width + 1, height + 1, edge, edge) };
    if !region.is_null() && unsafe { SetWindowRgn(hwnd, region, 0) } == 0 {
        unsafe { DeleteObject(region) };
    }
    if model
        .borrow()
        .controls
        .iter()
        .any(|handle| handle.is_null())
        || model
            .borrow()
            .start
            .as_ref()
            .is_some_and(|(h, _)| h.is_null())
    {
        unsafe { DestroyWindow(hwnd) };
        return Err(io::Error::other("Не удалось создать кнопки списка окон"));
    }
    let mut bar = Bar {
        hwnd,
        model,
        hooks: None,
    };
    let ptr = bar.model.as_ref() as *const RefCell<Preview> as isize;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) != ptr {
            DestroyWindow(hwnd);
            return Err(io::Error::other("Не удалось привязать состояние панели"));
        }
    }
    PENDING.with(|slot| slot.borrow_mut().host = hwnd);
    bar.hooks = Some(Hooks::new(true)?);
    bar.model.borrow_mut().refresh(hwnd, true);
    if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } != ptr {
        return Err(io::Error::other("Панель закрылась при запуске"));
    }
    unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    if is_supervised
        && (unsafe { SetTimer(hwnd, SUPERVISOR_TIMER, SUPERVISOR_TICK_MS, None) } == 0
            || unsafe { PostMessageW(hwnd, SUPERVISOR_READY, 0, 0) } == 0)
    {
        return Err(io::Error::last_os_error());
    }
    Ok(bar)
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
    fn session_bar_repeated_snapshot_does_not_invalidate_children() {
        // This is the actual --enable bar with its Start channel, WndProc and
        // window controls, not a second implementation for tests.
        let (tx, rx) = async_channel::bounded(1);
        let bar = open_bar(Some(tx), None).expect("open side-by-side session bar");
        let hwnd = bar.hwnd;
        let (start, close) = {
            let state = bar.model.borrow();
            (state.start.as_ref().unwrap().0, state.controls[2])
        };
        let observed = [hwnd, start, close];
        let dirty = |h| unsafe { GetUpdateRect(h, null_mut(), 0) != 0 };
        let clean = || {
            for h in observed {
                assert_ne!(unsafe { ValidateRect(h, null()) }, 0);
                assert!(!dirty(h));
            }
        };
        // Refresh once after opening so the snapshot has the final desktop state.
        unsafe { SendMessageW(hwnd, WAKE, 0, 0) };
        clean();
        for _ in 0..20 {
            unsafe { SendMessageW(hwnd, WAKE, 0, 0) };
            assert!(
                observed.iter().all(|&h| !dirty(h)),
                "redundant invalidation"
            );
        }
        // Positive control: the previous policy repainted after every snapshot.
        // On this same HWND, every forced refresh must dirty the native Start button.
        for _ in 0..20 {
            clean();
            bar.model.borrow_mut().refresh(hwnd, true);
            assert!(dirty(start), "positive control failed to invalidate Start");
        }
        clean();
        // External appearance changes must still repaint even with the same tasks.
        unsafe { SendMessageW(hwnd, WM_THEMECHANGED, 0, 0) };
        assert!(dirty(start), "same-task theme change was lost");
        // Use the real native Start button after the skipped repaints.
        unsafe { SendMessageW(start, BM_CLICK, 0, 0) };
        assert_eq!(rx.try_recv(), Ok(()));
        eprintln!(
            "20 identical snapshots: 0 redundant invalidations; forced refresh positive control: 20/20; theme repaint and Start command OK."
        );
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
