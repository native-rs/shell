use crate::{
    apps_folder,
    catalog::{self, Entry, Matches, Target},
    platform,
    prefs::{self, Preferences, Routes, RunChoice},
    supervised::Protocol,
};
use gpui::{prelude::*, *};
use native_ui::{
    ButtonKind, Icon, Profile,
    gpui_kit::{
        Button, IconButton, InputEvent, InputState, NativeTheme, TextField, gpui_rgb, icon_in, init,
    },
};

use std::{
    collections::VecDeque,
    io,
    sync::Arc,
    time::{Duration, Instant},
};

const MARK: &[u8] = include_bytes!("../assets/native-mark.svg");
const TRIGGER: f32 = 52.;
const PANEL_W: f32 = 640.;
const PANEL_H: f32 = 594.;
const PIN_COLS: usize = 6;
const ICON_CACHE_SIZE: usize = 64;
const ICONS_PER_BATCH: usize = 24;
const SNAPSHOT_MAX_AGE: Duration = Duration::from_secs(120);
const SNAPSHOT_MAX_APPS: usize = 4_096;
const SNAPSHOT_MAX_TEXT_BYTES: usize = 2 * 1_024 * 1_024;

/// Same short component id Hub uses in the shared look; no Hub or startup service required.
pub(crate) fn shell_profile() -> Profile {
    Profile::from_stored_for(&native_ui::look(), "shell")
}

fn install_start_catalog(cx: &mut App) {
    let catalog = cx.new(|_| StartCatalog::default());
    cx.set_global(StartCatalogHandle(catalog));
}

fn row() -> Div {
    div().flex().min_w_0().items_center()
}
fn stack() -> Div {
    div().flex().min_w_0().flex_col()
}

fn window_options(bounds: Bounds<Pixels>, cx: &App) -> WindowOptions {
    let theme = NativeTheme::get(cx);
    WindowOptions {
        kind: WindowKind::PopUp,
        titlebar: None,
        is_resizable: false,
        is_minimizable: false,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_background: theme.window_background(),
        ..Default::default()
    }
}

fn follow_theme(w: &mut Window) {
    w.observe_window_appearance(|w, cx| NativeTheme::system_changed(w.appearance(), cx))
        .detach();
}

/// One message pump, one visible taskbar and one lazily opened Start panel.
/// No Explorer replacement, sign-in or system hotkey registration.
pub fn run_session(supervised: bool) -> std::process::ExitCode {
    let protocol = if supervised {
        match Protocol::connect() {
            Ok(protocol) => Some(protocol),
            Err(error) => {
                eprintln!("Не удалось открыть канал ShellGuard: {error}");
                return std::process::ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    let (_event, stop) = if !supervised {
        match crate::session_control::listen() {
            Ok((event, rx)) => (Some(event), Some(rx)),
            Err(_) => return std::process::ExitCode::FAILURE,
        }
    } else {
        (None, None)
    };
    let session_protocol = protocol.clone();
    let ready = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = ready.clone();
    gpui_platform::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            init(shell_profile(), cx);
            install_start_catalog(cx);
            let (tx, rx) = async_channel::bounded(1);
            if let Some(protocol) = session_protocol.as_ref() {
                cx.set_global(protocol.clone());
            }
            let mut bar = match crate::taskbar_win::open_bar(Some(tx), session_protocol) {
                Ok(bar) => Some(bar),
                Err(error) => {
                    eprintln!("Не удалось открыть сеанс Shell: {error}");
                    cx.quit();
                    return;
                }
            };
            let healthy = observed.clone();
            healthy.set(true);
            if let Some(rx) = stop {
                cx.spawn(async move |cx| {
                    if rx.recv().await.is_ok() {
                        cx.update(|app| app.quit());
                    }
                })
                .detach();
            }
            cx.on_app_quit(move |_| {
                if bar.as_ref().is_some_and(|b| b.unhealthy()) {
                    observed.set(false);
                }
                drop(bar.take());
                std::future::ready(())
            })
            .detach();
            cx.spawn(async move |cx| {
                let mut start: Option<WindowHandle<StartPanel>> = None;
                while rx.recv().await.is_ok() {
                    if let Some(handle) = start.take()
                        && cx
                            .update(|app| handle.update(app, |_, w, _| w.remove_window()))
                            .is_ok()
                    {
                        continue;
                    }
                    let options = cx.update(|app| {
                        let work = app.primary_display()?.visible_bounds();
                        let width = px(PANEL_W).min(work.size.width);
                        let height = px(PANEL_H).min(work.size.height - px(58.));
                        if width < px(320.) || height < px(260.) {
                            return None;
                        }
                        Some(window_options(
                            Bounds::new(
                                point(
                                    work.origin.x + (work.size.width - width) / 2.,
                                    work.origin.y + work.size.height - px(58.) - height,
                                ),
                                size(width, height),
                            ),
                            app,
                        ))
                    });
                    let Some(options) = options else {
                        eprintln!("Недостаточно места для открытия «Пуска»");
                        healthy.set(false);
                        cx.update(|app| app.quit());
                        break;
                    };
                    match cx
                        .open_window(options, |w, cx| {
                            follow_theme(w);
                            cx.new(|cx| StartPanel::new(w, cx))
                        })
                        .await
                    {
                        Ok(handle) => {
                            let _ = cx.update(|app| {
                                handle.update(app, |panel, w, cx| {
                                    w.activate_window();
                                    panel.query.update(cx, |input, cx| input.focus(w, cx));
                                })
                            });
                            start = Some(handle);
                        }
                        Err(error) => {
                            eprintln!("Не удалось открыть «Пуск»: {error:#}");
                            healthy.set(false);
                            cx.update(|app| app.quit());
                            break;
                        }
                    }
                }
            })
            .detach();
        });
    if ready.get() && protocol.is_none_or(|p| p.finish().is_ok()) {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

pub fn run() {
    gpui_platform::application().run(|cx| {
        init(shell_profile(), cx);
        install_start_catalog(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let size = size(px(TRIGGER), px(TRIGGER));
        let bounds = cx
            .primary_display()
            .map(|d| {
                let b = d.visible_bounds();
                Bounds::new(
                    point(
                        b.origin.x + (b.size.width - size.width) / 2.,
                        b.origin.y + (b.size.height - size.height - px(12.)).max(px(0.)),
                    ),
                    size,
                )
            })
            .unwrap_or_else(|| Bounds::centered(None, size, cx));
        let mut options = window_options(bounds, cx);
        options.window_background = WindowBackgroundAppearance::Transparent;
        let opened = cx.open_window(options, |w, cx| {
            follow_theme(w);
            cx.new(|cx| Launcher::new(w, cx))
        });
        cx.spawn(async move |cx| {
            if let Err(e) = opened.await {
                eprintln!("Не удалось открыть Shell: {e:#}");
                cx.update(|app| app.quit());
            }
        })
        .detach();
    });
}

struct Launcher {
    start: Option<WindowHandle<StartPanel>>,
    opening: bool,
    focus: FocusHandle,
}
impl Launcher {
    fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let v = Self {
            start: None,
            opening: false,
            focus: cx.focus_handle().tab_stop(true),
        };
        v.focus.focus(w, cx);
        v
    }

    fn toggle(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.opening {
            return;
        }
        if let Some(window) = self.start.take()
            && window.update(cx, |_, w, _| w.remove_window()).is_ok()
        {
            return;
        }
        self.opening = true;
        let display = w.display(cx).or_else(|| cx.primary_display());
        let anchor = w.bounds();
        let bounds = display
            .map(|d| {
                let work = d.visible_bounds();
                let width = px(PANEL_W).min(work.size.width);
                let height = px(PANEL_H).min((work.size.height - px(70.)).max(px(260.)));
                Bounds::new(
                    point(
                        (anchor.origin.x + (anchor.size.width - width) / 2.)
                            .max(work.origin.x)
                            .min(work.origin.x + work.size.width - width),
                        (anchor.origin.y - height - px(8.)).max(work.origin.y),
                    ),
                    size(width, height),
                )
            })
            .unwrap_or_else(|| Bounds::centered(None, size(px(PANEL_W), px(PANEL_H)), cx));
        let options = window_options(bounds, cx);
        let opened = cx.open_window(options, |w, cx| {
            follow_theme(w);
            cx.new(|cx| StartPanel::new(w, cx))
        });
        cx.spawn_in(w, async move |entity, cx| {
            let result = opened.await;
            let _ = entity.update_in(cx, |this, _, cx| {
                this.opening = false;
                match result {
                    Ok(handle) => {
                        this.start = Some(handle);
                        let _ = handle.update(cx, |panel, w, cx| {
                            w.activate_window();
                            panel.query.update(cx, |input, cx| input.focus(w, cx));
                        });
                    }
                    Err(e) => eprintln!("Не удалось открыть «Пуск»: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Launcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = NativeTheme::get(cx);
        let c = theme.tokens.colors;
        row()
            .id("shell-launcher")
            .size_full()
            .justify_center()
            .text_color(gpui_rgb(c.ink))
            .cursor_pointer()
            .track_focus(&self.focus)
            .child(svg().data(MARK).size(px(25.)).text_color(gpui_rgb(c.ink)))
            .tooltip(|_, cx| cx.new(|_| LauncherHint).into())
            .on_click(cx.listener(|this, _, w, cx| this.toggle(w, cx)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                match e.keystroke.key.as_str() {
                    "escape" => cx.quit(),
                    "enter" | "space" if !e.is_held => this.toggle(w, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
    }
}

struct LauncherHint;
impl Render for LauncherHint {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = NativeTheme::get(cx).tokens.colors;
        div()
            .rounded(px(6.))
            .px(px(8.))
            .py(px(4.))
            .bg(gpui_rgb(c.raised))
            .text_color(gpui_rgb(c.ink))
            .text_size(px(12.))
            .child("Пуск · Shell")
    }
}

#[derive(Clone)]
enum Cmd {
    Launch(Target),
    Pin(Entry),
    Home,
    Hub,
    SelectPath(bool),
    SelectRun(RunChoice),
    Run,
    WindowsRun,
    RouteSettings,
    Close,
    Quit,
}

#[derive(Clone)]
struct Scan {
    apps: Arc<[Entry]>,
    prefs_file: Option<std::path::PathBuf>,
    prefs: Preferences,
    routes_file: Option<std::path::PathBuf>,
    routes: Routes,
    issue: Option<String>,
    path_available: bool,
    run_available: bool,
    hub_available: bool,
}
impl Scan {
    fn run() -> Self {
        let issue = |error| Some(format!("Не удалось прочитать настройки Shell: {error}"));
        let (prefs_file, prefs, config_error) = match prefs::path() {
            Ok(path) => match Preferences::load(&path) {
                Ok(prefs) => (Some(path), prefs, None),
                Err(e) => (None, Preferences::default(), issue(e)),
            },
            Err(e) => (None, Preferences::default(), issue(e)),
        };
        let (routes_file, routes, route_error) = match prefs::routes_path() {
            Ok(path) => match Routes::load(&path) {
                Ok(routes) => (Some(path), routes, None),
                Err(e) => (None, Routes::default(), issue(e)),
            },
            Err(e) => (None, Routes::default(), issue(e)),
        };
        Self {
            apps: apps_folder::discover().into(),
            prefs_file,
            prefs,
            routes_file,
            routes,
            issue: config_error.or(route_error),
            path_available: platform::path_available(),
            run_available: platform::run_available(),
            hub_available: platform::hub_available(),
        }
    }
}

struct StartCatalogHandle(Entity<StartCatalog>);
impl Global for StartCatalogHandle {}

#[derive(Default)]
struct StartCatalog {
    snapshot: Option<(Instant, Arc<Scan>)>,
    refreshing: bool,
    writing: bool,
    refresh_again: bool,
}

#[derive(Clone)]
enum SavedSettings {
    General(Preferences),
    Routes(Routes),
}
impl SavedSettings {
    fn apply(&self, scan: &mut Scan) {
        match self {
            Self::General(prefs) => scan.prefs = prefs.clone(),
            Self::Routes(routes) => scan.routes = routes.clone(),
        }
    }
}

enum CatalogEvent {
    Refreshed(Arc<Scan>),
    Saved(Result<SavedSettings, String>),
}
impl EventEmitter<CatalogEvent> for StartCatalog {}

impl StartCatalog {
    fn warm(&mut self) -> Option<Arc<Scan>> {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() >= SNAPSHOT_MAX_AGE)
        {
            self.snapshot = None;
        }
        self.snapshot.as_ref().map(|(_, scan)| scan.clone())
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.writing || self.refreshing {
            self.refresh_again = true;
            return;
        }
        self.refreshing = true;
        let task = cx.background_spawn(async {
            let data = Arc::new(Scan::run());
            let bounded = data.apps.len() <= SNAPSHOT_MAX_APPS
                && data
                    .apps
                    .iter()
                    .map(|entry| {
                        let target_len = match &entry.target {
                            Target::Shortcut { path, .. } => path.as_os_str().len(),
                            Target::Packaged(id) => id.len(),
                        };
                        entry.id.len()
                            + entry.name.len()
                            + target_len
                            + entry.aliases.iter().map(String::len).sum::<usize>()
                    })
                    .sum::<usize>()
                    <= SNAPSHOT_MAX_TEXT_BYTES;
            (data, bounded)
        });
        cx.spawn(async move |entity, cx| {
            let (data, bounded) = task.await;
            let _ = entity.update(cx, |this, cx| {
                this.refreshing = false;
                // A new popup appeared after this scan began. Publish only the
                // result of the coalesced, newer scan, not this stale one.
                if std::mem::take(&mut this.refresh_again) {
                    this.refresh(cx);
                    return;
                }
                this.snapshot = bounded.then(|| (Instant::now(), data.clone()));
                cx.emit(CatalogEvent::Refreshed(data));
            });
        })
        .detach();
    }

    fn write(
        &mut self,
        edit: impl FnOnce() -> io::Result<SavedSettings> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.refreshing || self.writing {
            return false;
        }
        self.writing = true;
        let task = cx.background_spawn(async move { edit() });
        cx.spawn(async move |entity, cx| {
            let result = task.await.map_err(|error| error.to_string());
            let _ = entity.update(cx, |this, cx| {
                this.writing = false;
                if let Ok(prefs) = &result
                    && let Some((_, data)) = &mut this.snapshot
                {
                    prefs.apply(Arc::make_mut(data));
                }
                cx.emit(CatalogEvent::Saved(result));
                if std::mem::take(&mut this.refresh_again) {
                    this.refresh(cx);
                }
            });
        })
        .detach();
        true
    }
}

#[derive(PartialEq, Eq)]
struct IconKey {
    target: Target,
    pixels: i32,
}
type CachedIcon = (IconKey, Option<Arc<RenderImage>>);

struct StartPanel {
    data: Option<Arc<Scan>>,
    catalog: Entity<StartCatalog>,
    fresh_settings: bool,
    query: Entity<InputState>,
    query_text: String,
    matches: Matches,
    selection: Option<usize>,
    scroll: UniformListScrollHandle,
    list_focus: FocusHandle,
    root_focus: FocusHandle,
    doing: bool,
    show_routes: bool,
    saving: bool,
    issue: Option<String>,
    icons: VecDeque<CachedIcon>,
    loading_icons: bool,
    _subscription: Subscription,
    _catalog_subscription: Subscription,
}

impl StartPanel {
    fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let catalog = cx.global::<StartCatalogHandle>().0.clone();
        let catalog_subscription =
            cx.subscribe_in(&catalog, w, |this: &mut Self, _, event, _, cx| {
                match event {
                    CatalogEvent::Refreshed(data) => {
                        this.fresh_settings = true;
                        this.receive(data.clone());
                    }
                    CatalogEvent::Saved(result) => {
                        let waiting = std::mem::take(&mut this.saving);
                        if waiting {
                            this.doing = false;
                        }
                        match result {
                            Ok(prefs) => {
                                if let Some(data) = &mut this.data {
                                    prefs.apply(Arc::make_mut(data));
                                }
                            }
                            Err(err) if waiting => {
                                this.issue = Some(format!("Не удалось сохранить настройки. {err}"));
                            }
                            Err(_) => {}
                        }
                    }
                }
                cx.notify();
            });
        let cached = catalog.update(cx, |store, cx| {
            let cached = store.warm();
            store.refresh(cx);
            cached
        });
        let query = cx.new(|cx| InputState::new("Поиск приложений", cx));
        let subscription = cx.subscribe_in(
            &query,
            w,
            |this: &mut Self, q, e: &InputEvent, w, cx| match e {
                InputEvent::Change => {
                    this.query_text = q.read(cx).value().to_string();
                    this.filter();
                    cx.notify();
                }
                InputEvent::Submit => this.launch_selected(w, cx),
            },
        );
        query.update(cx, |input, cx| input.focus(w, cx));
        let mut panel = Self {
            data: None,
            catalog,
            fresh_settings: false,
            query,
            query_text: String::new(),
            matches: Matches::default(),
            selection: None,
            scroll: UniformListScrollHandle::new(),
            list_focus: cx.focus_handle().tab_stop(true),
            root_focus: cx.focus_handle(),
            doing: false,
            show_routes: false,
            saving: false,
            issue: None,
            icons: VecDeque::new(),
            loading_icons: false,
            _subscription: subscription,
            _catalog_subscription: catalog_subscription,
        };
        if let Some(data) = cached {
            panel.receive(data);
        }
        panel
    }

    fn receive(&mut self, data: Arc<Scan>) {
        // Refresh can complete between mouse-down and click. Keep the old row's
        // identity and target; never let a newly inserted row take its place.
        let previous = self.data.replace(data.clone());
        if let Some(issue) = &data.issue {
            self.issue = Some(issue.clone());
        }
        let Some(previous) = previous else {
            self.filter();
            return;
        };
        if previous.apps == data.apps {
            return;
        }
        let selected = self
            .selection
            .and_then(|row| self.matches.get(row))
            .and_then(|index| previous.apps.get(index));
        let was_empty = self.matches.is_empty();
        self.matches = catalog::matching(&data.apps, &self.query_text);
        self.selection = match selected {
            Some(selected) => self.matches.row_for(&data.apps, selected),
            None if was_empty && !self.matches.is_empty() && !self.query_text.trim().is_empty() => {
                Some(0)
            }
            None => None,
        };
        if let Some(new_row) = self.selection {
            self.scroll.scroll_to_item(new_row, ScrollStrategy::Nearest);
        }
    }

    fn filter(&mut self) {
        self.matches = self
            .data
            .as_ref()
            .map(|d| catalog::matching(&d.apps, &self.query_text))
            .unwrap_or_default();
        self.selection =
            (!self.matches.is_empty() && !self.query_text.trim().is_empty()).then_some(0);
        self.scroll = UniformListScrollHandle::new();
    }

    fn pinned(&self) -> Vec<usize> {
        let Some(data) = &self.data else {
            return Vec::new();
        };
        let mut pins = Vec::new();
        for id in &data.prefs.pins {
            if let Some(i) = data.apps.iter().position(|a| a.matches_pin(id))
                && !pins.contains(&i)
            {
                pins.push(i);
            }
        }
        pins
    }

    fn icon_size(w: &Window) -> i32 {
        (32.0 * w.scale_factor()).round().clamp(16.0, 96.0) as i32
    }

    fn request_icons(
        &mut self,
        apps: impl IntoIterator<Item = usize>,
        w: &Window,
        cx: &Context<Self>,
    ) {
        if self.loading_icons {
            return;
        }
        let Some(data) = &self.data else { return };
        let pixels = Self::icon_size(w);
        let mut requests = Vec::new();
        for app in apps.into_iter().filter_map(|i| data.apps.get(i)) {
            let existing = |key: &IconKey| key.pixels == pixels && key.target == app.target;
            if let Some(index) = self.icons.iter().position(|(key, _)| existing(key)) {
                if let Some(cached) = self.icons.remove(index) {
                    self.icons.push_back(cached);
                }
                continue;
            }
            if requests.iter().any(|(key, _)| existing(key)) {
                continue;
            }
            requests.push((
                IconKey {
                    target: app.target.clone(),
                    pixels,
                },
                app.target.clone(),
            ));
            if requests.len() == ICONS_PER_BATCH {
                break;
            }
        }
        if requests.is_empty() {
            return;
        }
        self.loading_icons = true;
        let task = cx.background_spawn(async move { apps_folder::icons(requests, pixels) });
        cx.spawn_in(w, async move |entity, cx| {
            let result = task.await;
            let _ = entity.update_in(cx, |panel, w, cx| {
                panel.loading_icons = false;
                for icon in result {
                    panel.icons.push_back(icon);
                    while panel.icons.len() > ICON_CACHE_SIZE {
                        if let Some((_, Some(image))) = panel.icons.pop_front() {
                            cx.drop_image(image, Some(w));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn selected(&self) -> Option<&Entry> {
        let index = self.matches.get(self.selection?)?;
        self.data.as_ref()?.apps.get(index)
    }

    fn launch_selected(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(app) = self.selected() {
            self.act(Cmd::Launch(app.target.clone()), w, cx);
        }
    }

    fn act(&mut self, cmd: Cmd, w: &mut Window, cx: &mut Context<Self>) {
        match &cmd {
            Cmd::RouteSettings => {
                self.show_routes = !self.show_routes;
                if self.show_routes {
                    self.root_focus.focus(w, cx);
                } else {
                    self.query.update(cx, |input, cx| input.focus(w, cx));
                }
                cx.notify();
                return;
            }
            Cmd::Close => {
                w.remove_window();
                return;
            }
            Cmd::Quit => {
                if let Some(protocol) = cx.try_global::<Protocol>() {
                    protocol.request_quit();
                }
                cx.quit();
                return;
            }
            _ => {}
        }
        let Some(d) = self.data.as_ref() else { return };
        if self.doing {
            return;
        }
        if matches!(&cmd, Cmd::Pin(_) | Cmd::SelectPath(_) | Cmd::SelectRun(_)) {
            if !self.fresh_settings {
                return;
            }
            if matches!(&cmd, Cmd::SelectPath(true)) && !d.path_available {
                return;
            }
            if matches!(&cmd, Cmd::SelectRun(RunChoice::Native)) && !d.run_available {
                return;
            }
            let pinned = if let Cmd::Pin(app) = &cmd {
                if !d
                    .apps
                    .iter()
                    .any(|entry| entry.id == app.id && entry.target == app.target)
                {
                    return;
                }
                d.prefs.pins.iter().any(|id| app.matches_pin(id))
            } else {
                false
            };
            let path = d.prefs_file.clone();
            let routes = d.routes_file.clone();
            self.doing = self.catalog.update(cx, |store, cx| {
                store.write(
                    move || {
                        if let Cmd::SelectRun(run) = cmd {
                            let file = routes
                                .ok_or_else(|| io::Error::other("Файл маршрутов недоступен."))?;
                            if run == RunChoice::Native && !platform::run_available() {
                                return Err(io::Error::other("Run больше недоступен."));
                            }
                            let routes = Routes { run };
                            routes.save(&file)?;
                            return Ok(SavedSettings::Routes(routes));
                        }
                        let file =
                            path.ok_or_else(|| io::Error::other("Файл настроек недоступен."))?;
                        let mut prefs = Preferences::load(&file)?;
                        match cmd {
                            Cmd::Pin(app) if pinned => prefs.pins.retain(|id| !app.matches_pin(id)),
                            Cmd::Pin(app) => {
                                if !prefs.pins.iter().any(|id| app.matches_pin(id))
                                    && !prefs.toggle_pin(&app.id)
                                {
                                    return Err(io::Error::other(
                                        "Можно закрепить до 12 приложений.",
                                    ));
                                }
                            }
                            Cmd::SelectPath(enabled) => prefs.use_path = enabled,
                            _ => unreachable!(),
                        }
                        prefs.save(&file)?;
                        Ok(SavedSettings::General(prefs))
                    },
                    cx,
                )
            });
            self.saving = self.doing;
            if self.doing {
                self.issue = None;
                cx.notify();
            }
            return;
        }
        if matches!(&cmd, Cmd::Hub) && !d.hub_available {
            return;
        }
        // A refresh can replace a row between its last paint and an input event.
        // Reject it if the exact target in that row is no longer in the list.
        if let Cmd::Launch(target) = &cmd
            && !d.apps.iter().any(|app| app.target == *target)
        {
            return;
        }
        let prefs_file = d.prefs_file.clone();
        let route_store = d.routes_file.clone();
        self.doing = true;
        self.issue = None;
        let launching = matches!(cmd, Cmd::Launch(_));
        let task = cx.background_spawn(async move {
            match cmd {
                Cmd::Launch(target) => apps_folder::launch(&target),
                Cmd::Home => {
                    let prefer_path = prefs_file
                        .and_then(|file| Preferences::load(&file).ok())
                        .is_some_and(|prefs| prefs.use_path);
                    platform::open_home(prefer_path).map(|_| ())
                }
                Cmd::Run | Cmd::WindowsRun => {
                    let choice = if matches!(cmd, Cmd::WindowsRun) {
                        RunChoice::Windows
                    } else {
                        route_store
                            .and_then(|path| Routes::load(&path).ok())
                            .unwrap_or_default()
                            .run
                    };
                    platform::open_run(choice).map(|_| ())
                }
                Cmd::Hub => platform::launch_hub(),
                _ => unreachable!(),
            }
        });
        cx.spawn_in(w, async move |window, cx| {
            let result = task.await;
            let _ = window.update_in(cx, |this, w, cx| {
                this.doing = false;
                match result {
                    Ok(()) => w.remove_window(),
                    Err(err) => {
                        this.issue = Some(format!("Не удалось выполнить действие. {err}"));
                        if launching && err.kind() == io::ErrorKind::NotFound {
                            this.selection = None;
                            this.fresh_settings = false;
                            this.catalog.update(cx, |store, cx| store.refresh(cx));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn keys(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let k = e.keystroke.key.as_str();
        let modifiers = e.keystroke.modifiers;
        if k == "escape" {
            if self.show_routes {
                self.act(Cmd::RouteSettings, w, cx);
            } else if !self.query_text.is_empty() {
                self.query
                    .update(cx, |field, cx| field.set_value("", w, cx));
                self.query_text.clear();
                self.filter();
                cx.notify();
            } else {
                w.remove_window();
            }
            cx.stop_propagation();
        } else if k == "tab" {
            if modifiers.shift {
                w.focus_prev(cx)
            } else {
                w.focus_next(cx)
            }
            cx.stop_propagation();
        } else if !self.show_routes && modifiers.control && k == "f" {
            self.query.update(cx, |field, cx| {
                field.focus(w, cx);
                field.select_all(w, cx);
            });
            cx.stop_propagation();
        } else if !self.show_routes
            && (self.query.read(cx).is_focused(w) || self.list_focus.is_focused(w))
            && matches!(k, "up" | "down" | "home" | "end")
            && !self.matches.is_empty()
        {
            let last = self.matches.len() - 1;
            let index = match k {
                "up" => self.selection.map_or(last, |i| i.saturating_sub(1)),
                "home" => 0,
                "end" => last,
                _ => self.selection.map_or(0, |i| (i + 1).min(last)),
            };
            self.selection = Some(index);
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            cx.stop_propagation();
            cx.notify();
        } else if !self.show_routes && k == "enter" && self.list_focus.is_focused(w) {
            self.launch_selected(w, cx);
            cx.stop_propagation();
        } else if !self.show_routes
            && modifiers.control
            && k == "p"
            && let Some(app) = self.selected().cloned()
        {
            self.act(Cmd::Pin(app), w, cx);
            cx.stop_propagation();
        }
    }

    fn title(label: impl Into<SharedString>, size: f32) -> Div {
        div()
            .text_size(px(size))
            .font_weight(FontWeight::SEMIBOLD)
            .child(label.into())
    }

    fn app_icon(
        &self,
        app: &Entry,
        dip: f32,
        pixels: i32,
        c: native_ui::Rgb,
        cx: &App,
    ) -> AnyElement {
        let found = self
            .icons
            .iter()
            .find(|(key, _)| key.pixels == pixels && app.target == key.target);
        let mut frame = row().size(px(dip)).flex_shrink_0().justify_center();
        if let Some((_, Some(image))) = found {
            frame = frame.child(
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );
        } else {
            // The Windows icon can be absent, unreadable, or still loading.
            // One neutral glyph, never fake app-specific artwork.
            frame = frame.child(icon_in(Icon::AppsAddIn, c, cx));
        }
        frame.into_any_element()
    }

    fn action(
        &self,
        id: &'static str,
        text: &'static str,
        icon: Icon,
        cmd: Cmd,
        cx: &Context<Self>,
    ) -> Button {
        Button::new(id, text)
            .kind(ButtonKind::Toolbar)
            .icon(icon)
            .disabled(self.doing)
            .on_click(cx.listener(move |this, _, w, cx| this.act(cmd.clone(), w, cx)))
    }

    fn provider_choice(
        &self,
        id: &'static str,
        label: &'static str,
        cmd: Cmd,
        state: (bool, bool),
        cx: &Context<Self>,
    ) -> Button {
        let (selected, available) = state;
        Button::new(id, label)
            .kind(ButtonKind::Quiet)
            .selected(selected)
            .disabled(self.doing || !self.fresh_settings || !available)
            .on_click(cx.listener(move |this, _, w, cx| {
                if !selected {
                    this.act(cmd.clone(), w, cx);
                }
            }))
    }

    fn routes(&self, cx: &Context<Self>) -> Div {
        let c = NativeTheme::get(cx).tokens.colors;
        let page = stack()
            .flex_1()
            .min_h_0()
            .px(px(24.))
            .py(px(12.))
            .gap(px(10.))
            .id("shell-actions-page")
            .overflow_y_scroll();
        let wrap = |page| {
            stack()
                .h(px(290.))
                .max_h(relative(0.55))
                .min_h_0()
                .flex_shrink_0()
                .border_t_1()
                .border_color(gpui_rgb(c.rule))
                .child(page)
        };
        let Some(d) = &self.data else {
            return wrap(page.child("Читаем параметры…"));
        };
        let quiet = |label: &str| {
            div()
                .text_size(px(12.))
                .text_color(gpui_rgb(c.muted))
                .child(label.to_owned())
        };
        let pair = || row().flex_wrap().gap(px(8.));
        wrap(page.child(quiet("Выбор действует в Shell. Системные сочетания клавиш не меняются."))
            .child(stack().gap(px(6.))
                .child(Self::title("Открытие папок", 15.))
                .child(quiet(if d.prefs.use_path && !d.path_available {
                    "Path недоступен. Откроется Проводник."
                } else { "Кнопка «Документы» в Пуске Shell." }))
                .child(pair().child(self.provider_choice("folders-windows", "Проводник", Cmd::SelectPath(false), (!d.prefs.use_path, d.prefs_file.is_some()), cx))
                            .child(self.provider_choice("folders-path", "Path", Cmd::SelectPath(true), (d.prefs.use_path, d.path_available && d.prefs_file.is_some()), cx))))
            .child(stack().gap(px(6.)).pt(px(14.)).border_t_1().border_color(gpui_rgb(c.rule))
                .child(Self::title("Выполнить", 15.))
                .child(quiet(if d.routes.run == RunChoice::Native && !d.run_available {
                    "Run недоступен. Откроется штатное окно Windows."
                } else { "Run ищет приложения и команды native. Для произвольных команд есть окно Windows." }))
                .child(pair().child(self.provider_choice("run-windows", "Windows", Cmd::SelectRun(RunChoice::Windows), (d.routes.run == RunChoice::Windows, d.routes_file.is_some()), cx))
                            .child(self.provider_choice("run-native", "Run", Cmd::SelectRun(RunChoice::Native), (d.routes.run == RunChoice::Native, d.run_available && d.routes_file.is_some()), cx)))
                .child(row().child(self.action("open-windows-run", "Открыть окно Windows", Icon::Open, Cmd::WindowsRun, cx)))))
    }

    fn rows(
        &mut self,
        range: std::ops::Range<usize>,
        w: &Window,
        cx: &Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let visible: Vec<_> = range.clone().filter_map(|i| self.matches.get(i)).collect();
        self.request_icons(visible, w, cx);
        let pixels = Self::icon_size(w);
        let c = NativeTheme::get(cx).tokens.colors;
        let Some(data) = &self.data else {
            return Vec::new();
        };
        range
            .filter_map(|row_index| {
                let i = self.matches.get(row_index)?;
                let app = data.apps.get(i)?;
                let pinned = data.prefs.pins.iter().any(|id| app.matches_pin(id));
                let target = app.target.clone();
                let pin_app = app.clone();
                Some(
                    row()
                        .id(SharedString::from(format!("app:{}", app.id)))
                        .w_full()
                        .h(px(36.))
                        .gap(px(9.))
                        .px(px(8.))
                        .rounded(px(5.))
                        .when(self.selection == Some(row_index), |d| {
                            d.bg(gpui_rgb(c.selected))
                        })
                        .hover(move |d| d.bg(gpui_rgb(c.hover)))
                        .cursor_pointer()
                        .child(self.app_icon(app, 20., pixels, c.muted, cx))
                        .child(div().min_w_0().flex_1().truncate().child(app.name.clone()))
                        .child(
                            IconButton::new(
                                SharedString::from(format!("pin:{}", app.id)),
                                if pinned { Icon::PinOff } else { Icon::Pin },
                                if pinned {
                                    "Открепить"
                                } else {
                                    "Закрепить"
                                },
                            )
                            .selected(pinned)
                            .disabled(self.doing || !self.fresh_settings)
                            .on_click(cx.listener(
                                move |this, _, w, cx| {
                                    cx.stop_propagation();
                                    this.act(Cmd::Pin(pin_app.clone()), w, cx);
                                },
                            )),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.act(Cmd::Launch(target.clone()), w, cx);
                        })),
                )
            })
            .collect()
    }

    fn pins(&self, pins: &[usize], pixels: i32, cx: &Context<Self>) -> Div {
        let c = NativeTheme::get(cx).tokens.colors;
        let mut grid = stack().w_full().gap(px(2.));
        if let Some(data) = &self.data {
            for entries in pins.chunks(PIN_COLS) {
                let mut line = row().w_full().h(px(67.));
                for &i in entries {
                    let app = &data.apps[i];
                    let target = app.target.clone();
                    line = line.child(
                        stack()
                            .w(relative(1.0 / PIN_COLS as f32))
                            .h_full()
                            .items_center()
                            .justify_center()
                            .id(SharedString::from(format!("pinned-app:{}", app.id)))
                            .rounded(px(6.))
                            .gap(px(6.))
                            .px(px(4.))
                            .cursor_pointer()
                            .hover(move |d| d.bg(gpui_rgb(c.hover)))
                            .child(self.app_icon(app, 30., pixels, c.ink, cx))
                            .child(
                                div()
                                    .max_w_full()
                                    .text_size(px(11.))
                                    .truncate()
                                    .child(app.name.clone()),
                            )
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.act(Cmd::Launch(target.clone()), w, cx)
                            })),
                    );
                }
                grid = grid.child(line);
            }
        }
        stack()
            .px(px(24.))
            .pt(px(14.))
            .pb(px(10.))
            .flex_shrink_0()
            .child(Self::title("Закреплено", 15.))
            .child(grid)
    }
}

impl Render for StartPanel {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let search_active = !self.query_text.trim().is_empty();
        let pins = if search_active {
            Vec::new()
        } else {
            self.pinned()
        };
        if !pins.is_empty() {
            self.request_icons(pins.iter().copied(), w, cx);
        }
        let pixels = Self::icon_size(w);
        let theme = NativeTheme::get(cx);
        let c = theme.tokens.colors;
        let d = self.data.as_ref();
        let mut header = row()
            .pt(px(18.))
            .pb(px(3.))
            .px(px(20.))
            .gap(px(10.))
            .flex_shrink_0()
            .when(self.show_routes, |bar| {
                bar.child(
                    IconButton::new("back-from-routes", Icon::Back, "Назад").on_click(
                        cx.listener(|this, _, w, cx| this.act(Cmd::RouteSettings, w, cx)),
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Self::title("Действия Shell", 16.)),
                )
            })
            .when(!self.show_routes, |bar| {
                bar.child(
                    div().flex_1().min_w_0().child(
                        TextField::new(&self.query)
                            .icon(Icon::Search)
                            .clearable("Очистить поиск"),
                    ),
                )
            });
        if !self.show_routes && d.is_some_and(|d| d.hub_available) {
            header = header.child(
                IconButton::new("hub", Icon::Home, "Открыть Hub")
                    .disabled(self.doing)
                    .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Hub, w, cx))),
            );
        }
        header = header
            .when(!self.show_routes, |bar| {
                bar.child(
                    IconButton::new("route-settings", Icon::Settings, "Действия Shell").on_click(
                        cx.listener(|this, _, w, cx| this.act(Cmd::RouteSettings, w, cx)),
                    ),
                )
            })
            .child(
                IconButton::new("close-start", Icon::Dismiss, "Закрыть «Пуск»")
                    .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Close, w, cx))),
            );
        let mut body = stack()
            .flex_1()
            .min_h_0()
            .when(!pins.is_empty(), |b| b.child(self.pins(&pins, pixels, cx)));
        body = body.child(
            row()
                .h(px(35.))
                .px(px(24.))
                .flex_shrink_0()
                .border_t_1()
                .border_color(gpui_rgb(c.rule))
                .justify_between()
                .child(Self::title(
                    if search_active {
                        "Результаты"
                    } else {
                        "Все приложения"
                    },
                    15.,
                ))
                .when(d.is_some(), |b| {
                    b.child(
                        div()
                            .text_size(px(11.))
                            .text_color(gpui_rgb(c.muted))
                            .child(self.matches.len().to_string()),
                    )
                }),
        );
        if d.is_none() || self.matches.is_empty() {
            body = body.child(
                row()
                    .flex_1()
                    .px(px(24.))
                    .items_start()
                    .pt(px(14.))
                    .text_color(gpui_rgb(c.muted))
                    .child(if d.is_none() {
                        "Ищем приложения Windows…"
                    } else if search_active {
                        "Ничего не найдено"
                    } else {
                        "Установленные приложения не найдены"
                    }),
            );
        } else {
            body = body.child(
                stack()
                    .flex_1()
                    .min_h_0()
                    .mx(px(16.))
                    .track_focus(&self.list_focus)
                    .child(
                        uniform_list(
                            "shell-apps",
                            self.matches.len(),
                            cx.processor(|this, range, w, cx| this.rows(range, w, cx)),
                        )
                        .w_full()
                        .flex_1()
                        .track_scroll(&self.scroll),
                    ),
            );
        }
        let footer = row()
            .h(px(44.))
            .flex_shrink_0()
            .px(px(17.))
            .gap(px(4.))
            .border_t_1()
            .border_color(gpui_rgb(c.rule))
            .bg(gpui_rgb(c.canvas))
            .when(d.is_some(), |b| {
                b.child(self.action("documents", "Документы", Icon::FolderOpen, Cmd::Home, cx))
            })
            .when(d.is_some(), |b| {
                b.child(self.action("open-run", "Выполнить", Icon::WindowConsole, Cmd::Run, cx))
            })
            .child(div().flex_1())
            .child(
                IconButton::new("exit-shell", Icon::SignOut, "Выход из Shell")
                    .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Quit, w, cx))),
            );
        stack()
            .size_full()
            .rounded(px(8.))
            .border_1()
            .border_color(gpui_rgb(c.edge))
            .bg(gpui_rgb(c.paper))
            .text_color(gpui_rgb(c.ink))
            .text_size(px(13.))
            .font_family(theme.tokens.typography.family)
            .overflow_hidden()
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(|this, e, w, cx| this.keys(e, w, cx)))
            .child(header)
            .child(body)
            .when(self.show_routes, |d| d.child(self.routes(cx)))
            .when_some(self.issue.as_ref(), |el, issue| {
                el.child(
                    div()
                        .px(px(24.))
                        .py(px(5.))
                        .text_size(px(12.))
                        .text_color(gpui_rgb(c.danger))
                        .child(issue.clone()),
                )
            })
            .child(footer)
    }
}
