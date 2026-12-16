use crate::{
    apps_folder,
    catalog::{self, Entry},
    platform,
    prefs::{self, Preferences},
    start_history::History,
    start_model::{self, CATEGORIES, Category, PIN_COLS, RECENT_VISIBLE},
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
    collections::{HashMap, VecDeque},
    sync::Arc,
};

const MARK: &[u8] = include_bytes!("../assets/native-mark.svg");
const TRIGGER: f32 = 52.;
const PANEL_W: f32 = 830.;
const PANEL_H: f32 = 854.;
const ICON_CACHE_SIZE: usize = 64;
const ICONS_PER_BATCH: usize = 24;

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
            init(Profile::DEFAULT, cx);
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

/// Explicit preview hosted in one real GPUI window. Does not create a dock,
/// start ShellGuard, change Explorer, or alter Windows sign-in.
pub fn run_start_preview() -> std::process::ExitCode {
    let ready = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = ready.clone();
    gpui_platform::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            init(Profile::DEFAULT, cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = cx
                .primary_display()
                .map(|display| {
                    let work = display.visible_bounds();
                    let width = px(PANEL_W).min((work.size.width - px(16.)).max(px(1.)));
                    let height = px(PANEL_H).min((work.size.height - px(16.)).max(px(1.)));
                    Bounds::new(
                        point(
                            work.origin.x + (work.size.width - width) / 2.,
                            work.origin.y + (work.size.height - height) / 2.,
                        ),
                        size(width, height),
                    )
                })
                .unwrap_or_else(|| Bounds::centered(None, size(px(PANEL_W), px(PANEL_H)), cx));
            let mut options = window_options(bounds, cx);
            options.kind = WindowKind::Normal;
            options.titlebar = Some(TitlebarOptions {
                title: Some("native. / Пуск V5".into()),
                ..Default::default()
            });
            let window = cx.open_window(options, |w, cx| {
                follow_theme(w);
                cx.new(|cx| StartPanel::new(w, cx))
            });
            cx.spawn(async move |cx| match window.await {
                Ok(handle) => {
                    observed.set(true);
                    let _ = cx.update(|app| {
                        handle.update(app, |p, w, cx| {
                            w.activate_window();
                            p.query.update(cx, |input, cx| input.focus(w, cx));
                        })
                    });
                }
                Err(_) => cx.update(|app| app.quit()),
            })
            .detach();
        });
    if ready.get() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

pub fn run() {
    gpui_platform::application().run(|cx| {
        init(Profile::DEFAULT, cx);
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

#[derive(Clone, Copy)]
enum Cmd {
    Launch(usize),
    Pin(usize),
    Home,
    Hub,
    ToggleProvider,
    Close,
    Quit,
}

struct Scan {
    categories: Vec<(Category, Vec<usize>)>,
    recent_ids: Vec<String>,
    apps: Vec<Entry>,
    prefs_file: Option<std::path::PathBuf>,
    prefs: Preferences,
    issue: Option<String>,
    path_available: bool,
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
        let apps = apps_folder::discover();
        let mut prefs = prefs;
        if prefs_file
            .as_ref()
            .is_some_and(|p| matches!(p.try_exists(), Ok(false)))
        {
            prefs.pins = apps_folder::suggested_pins(&apps);
        }
        let recent_ids = prefs_file
            .as_ref()
            .and_then(|path| History::read(&path.with_file_name("recent.v1.json")).ok())
            .map(|history| history.ids)
            .unwrap_or_default();
        let mut categories: Vec<_> = CATEGORIES.iter().map(|&c| (c, Vec::new())).collect();
        for (i, app) in apps.iter().enumerate() {
            let category = Category::from_entry(app);
            if let Some((_, group)) = categories.iter_mut().find(|(cat, _)| *cat == category) {
                group.push(i);
            }
        }
        Self {
            apps,
            categories,
            recent_ids,
            prefs_file,
            prefs,
            issue: config_error,
            path_available: platform::path_available(),
            hub_available: platform::hub_available(),
        }
    }
}

#[derive(PartialEq, Eq)]
struct IconKey {
    id: String,
    pixels: i32,
}
type CachedIcon = (IconKey, Option<Arc<RenderImage>>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum View {
    Home,
    All,
    Category(Category),
}

struct StartPanel {
    view: View,
    recent_expanded: bool,
    hub_open: bool,
    tile_focus: HashMap<(&'static str, usize), FocusHandle>,
    data: Option<Scan>,
    query: Entity<InputState>,
    query_text: String,
    matches: Vec<usize>,
    selection: Option<usize>,
    scroll: UniformListScrollHandle,
    list_focus: FocusHandle,
    root_focus: FocusHandle,
    doing: bool,
    issue: Option<String>,
    icons: VecDeque<CachedIcon>,
    loading_icons: bool,
    _subscription: Subscription,
}

impl StartPanel {
    fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let v = Self::empty(w, cx);
        let task = cx.background_spawn(async { Scan::run() });
        cx.spawn_in(w, async move |entity, cx| {
            let data = task.await;
            let _ = entity.update_in(cx, |this, _, cx| {
                this.receive(data);
                cx.notify();
            });
        })
        .detach();
        v
    }

    fn empty(w: &mut Window, cx: &mut Context<Self>) -> Self {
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
        Self {
            view: View::Home,
            recent_expanded: false,
            hub_open: false,
            tile_focus: HashMap::new(),
            data: None,
            query,
            query_text: String::new(),
            matches: Vec::new(),
            selection: None,
            scroll: UniformListScrollHandle::new(),
            list_focus: cx.focus_handle().tab_stop(true),
            root_focus: cx.focus_handle(),
            doing: false,
            issue: None,
            icons: VecDeque::new(),
            loading_icons: false,
            _subscription: subscription,
        }
    }

    fn receive(&mut self, mut data: Scan) {
        self.issue = data.issue.take();
        self.data = Some(data);
        self.filter();
    }

    fn filter(&mut self) {
        self.matches = self
            .data
            .as_ref()
            .map(|d| {
                if self.query_text.trim().is_empty()
                    && let View::Category(category) = self.view
                {
                    return d
                        .categories
                        .iter()
                        .find(|(c, _)| *c == category)
                        .map(|(_, ids)| ids.clone())
                        .unwrap_or_default();
                }
                catalog::matching(&d.apps, &self.query_text)
            })
            .unwrap_or_default();
        self.selection =
            (!self.matches.is_empty() && !self.query_text.trim().is_empty()).then_some(0);
        self.scroll = UniformListScrollHandle::new();
    }

    fn set_view(&mut self, view: View, w: &mut Window, cx: &mut Context<Self>) {
        self.view = view;
        self.filter();
        if view != View::Home && !self.matches.is_empty() {
            self.selection = Some(0);
            self.list_focus.focus(w, cx);
        } else {
            self.query.update(cx, |f, cx| f.focus(w, cx));
        }
        cx.notify();
    }

    fn pinned(&self) -> Vec<usize> {
        self.data
            .as_ref()
            .map(|d| start_model::indices_for_ids(&d.apps, &d.prefs.pins))
            .unwrap_or_default()
    }

    fn recent(&self) -> Vec<usize> {
        let mut result = self
            .data
            .as_ref()
            .map(|d| start_model::indices_for_ids(&d.apps, &d.recent_ids))
            .unwrap_or_default();
        if !self.recent_expanded {
            result.truncate(RECENT_VISIBLE);
        }
        result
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
            let existing = |key: &IconKey| key.pixels == pixels && key.id == app.id;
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
                    id: app.id.clone(),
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

    fn launch_selected(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.selection.and_then(|i| self.matches.get(i)).copied() {
            self.act(Cmd::Launch(i), w, cx);
        }
    }

    fn act(&mut self, cmd: Cmd, w: &mut Window, cx: &mut Context<Self>) {
        match cmd {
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
        // Keep both launching and persistence off the window's input thread.
        let mut settings = d.prefs.clone();
        let store = d.prefs_file.clone();
        let target = match cmd {
            Cmd::Launch(i) => d.apps.get(i).map(|a| a.target.clone()),
            _ => None,
        };
        let recent_id = match cmd {
            Cmd::Launch(i) => d.apps.get(i).map(|app| app.id.clone()),
            _ => None,
        };
        match cmd {
            Cmd::Pin(i) => {
                let Some(entry) = d.apps.get(i) else { return };
                if settings.pins.iter().any(|id| entry.matches_pin(id)) {
                    settings.pins.retain(|id| !entry.matches_pin(id));
                } else if !settings.toggle_pin(&entry.id) {
                    self.issue = Some("Можно закрепить до 12 приложений.".into());
                    cx.notify();
                    return;
                }
            }
            Cmd::ToggleProvider if d.path_available || settings.use_path => {
                settings.use_path = !settings.use_path
            }
            Cmd::ToggleProvider => return,
            Cmd::Hub if !d.hub_available => return,
            _ => {}
        }
        self.doing = true;
        self.issue = None;
        let task = cx.background_spawn(async move {
            use std::io;
            match cmd {
                Cmd::Launch(_) => {
                    apps_folder::launch(target.as_ref().ok_or(io::ErrorKind::NotFound)?)?;
                    if let (Some(store), Some(id)) = (store, recent_id) {
                        let _ = History::record(&store.with_file_name("recent.v1.json"), &id);
                    }
                    Ok(None)
                }
                Cmd::Home => platform::open_home(settings.use_path).map(|_| None),
                Cmd::Hub => platform::launch_hub().map(|_| None),
                Cmd::Pin(_) | Cmd::ToggleProvider => {
                    let store = store.ok_or_else(|| {
                        io::Error::other("Файл настроек недоступен. Он не был изменён.")
                    })?;
                    settings.save(&store).map(|_| Some(settings))
                }
                _ => unreachable!(),
            }
        });
        cx.spawn_in(w, async move |window, cx| {
            let result = task.await;
            let _ = window.update_in(cx, |this, w, cx| {
                this.doing = false;
                match result {
                    Ok(None) => w.remove_window(),
                    Ok(Some(prefs)) => {
                        if let Some(d) = &mut this.data {
                            d.prefs = prefs;
                        }
                    }
                    Err(err) => this.issue = Some(format!("Не удалось выполнить действие. {err}")),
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
            if !self.query_text.is_empty() {
                self.query
                    .update(cx, |field, cx| field.set_value("", w, cx));
                self.query_text.clear();
                self.filter();
                cx.notify();
            } else if self.hub_open {
                self.hub_open = false;
                cx.notify();
            } else if self.view != View::Home {
                self.set_view(View::Home, w, cx);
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
        } else if modifiers.alt && k == "a" && self.query_text.trim().is_empty() {
            let view = if self.view == View::Home {
                View::All
            } else {
                View::Home
            };
            self.set_view(view, w, cx);
            cx.stop_propagation();
        } else if modifiers.alt && k == "h" && self.data.as_ref().is_some_and(|d| d.hub_available) {
            self.hub_open = !self.hub_open;
            cx.notify();
            cx.stop_propagation();
        } else if modifiers.control && k == "f" {
            self.query.update(cx, |field, cx| {
                field.focus(w, cx);
                field.select_all(w, cx);
            });
            cx.stop_propagation();
        } else if (self.view != View::Home || !self.query_text.trim().is_empty())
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
        } else if k == "enter" && self.list_focus.is_focused(w) {
            self.launch_selected(w, cx);
            cx.stop_propagation();
        } else if modifiers.control
            && k == "p"
            && let Some(i) = self.selection.and_then(|i| self.matches.get(i)).copied()
        {
            self.act(Cmd::Pin(i), w, cx);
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
            .find(|(key, _)| key.pixels == pixels && app.id == key.id);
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
            .on_click(cx.listener(move |this, _, w, cx| this.act(cmd, w, cx)))
    }

    fn rows(
        &mut self,
        range: std::ops::Range<usize>,
        w: &Window,
        cx: &Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let visible: Vec<_> = range
            .clone()
            .filter_map(|i| self.matches.get(i).copied())
            .collect();
        self.request_icons(visible, w, cx);
        let pixels = Self::icon_size(w);
        let c = NativeTheme::get(cx).tokens.colors;
        let Some(data) = &self.data else {
            return Vec::new();
        };
        range
            .filter_map(|row_index| {
                let i = *self.matches.get(row_index)?;
                let app = data.apps.get(i)?;
                let pinned = data.prefs.pins.iter().any(|id| app.matches_pin(id));
                Some(
                    row()
                        .id(("app", i))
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
                                ("pin", i),
                                if pinned { Icon::PinOff } else { Icon::Pin },
                                if pinned {
                                    "Открепить"
                                } else {
                                    "Закрепить"
                                },
                            )
                            .selected(pinned)
                            .disabled(self.doing)
                            .on_click(cx.listener(
                                move |this, _, w, cx| {
                                    cx.stop_propagation();
                                    this.act(Cmd::Pin(i), w, cx);
                                },
                            )),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.selection = Some(row_index);
                            this.act(Cmd::Launch(i), w, cx);
                        })),
                )
            })
            .collect()
    }

    fn tile_focus(&mut self, kind: &'static str, index: usize, cx: &Context<Self>) -> FocusHandle {
        self.tile_focus
            .entry((kind, index))
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    fn pins(&mut self, pixels: i32, w: &Window, cx: &Context<Self>) -> Div {
        let c = NativeTheme::get(cx).tokens.colors;
        let pins = self.pinned();
        let mut grid = stack().w_full().gap(px(2.));
        for entries in pins.chunks(PIN_COLS) {
            let mut line = row().w_full().h(px(73.));
            for &i in entries {
                let app = self.data.as_ref().unwrap().apps[i].clone();
                let focus = self.tile_focus("pinned", i, cx);
                let focused = focus.is_focused(w);
                let tile = stack()
                    .w(relative(1. / PIN_COLS as f32))
                    .h_full()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .gap(px(6.))
                    .px(px(4.))
                    .when(focused, |d| d.border_1().border_color(gpui_rgb(c.focus)))
                    .id(("pinned-app", i))
                    .track_focus(&focus)
                    .cursor_pointer()
                    .hover(move |d| d.bg(gpui_rgb(c.hover)))
                    .child(self.app_icon(&app, 32., pixels, c.ink, cx))
                    .child(
                        div()
                            .max_w_full()
                            .text_size(px(12.))
                            .truncate()
                            .child(app.name),
                    )
                    .on_key_down(cx.listener(move |this, e: &KeyDownEvent, w, cx| {
                        if !e.is_held && matches!(e.keystroke.key.as_str(), "enter" | "space") {
                            this.act(Cmd::Launch(i), w, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, w, cx| this.act(Cmd::Launch(i), w, cx)));
                line = line.child(tile);
            }
            grid = grid.child(line);
        }
        if pins.is_empty() {
            grid = grid.child(
                div()
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(gpui_rgb(c.muted))
                    .child("Нет закреплений. Значок булавки есть в списке приложений."),
            );
        }
        stack()
            .pt(px(16.))
            .pb(px(14.))
            .gap(px(8.))
            .child(Self::title("Закреплено", 14.))
            .child(grid)
    }

    fn recommendations(&mut self, pixels: i32, w: &Window, cx: &Context<Self>) -> Div {
        let c = NativeTheme::get(cx).tokens.colors;
        let ids = self.recent();
        let has_more = self.data.as_ref().is_some_and(|d| {
            start_model::indices_for_ids(&d.apps, &d.recent_ids).len() > RECENT_VISIBLE
        });
        let mut header = row()
            .justify_between()
            .child(Self::title("Рекомендуем", 14.));
        if has_more {
            header = header.child(
                Button::new(
                    "expand-recommended",
                    if self.recent_expanded {
                        "Свернуть"
                    } else {
                        "Показать все"
                    },
                )
                .kind(ButtonKind::Toolbar)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.recent_expanded = !this.recent_expanded;
                    cx.notify();
                })),
            );
        }
        let mut content = stack().gap(px(2.));
        if ids.is_empty() {
            content = content.child(
                div()
                    .text_size(px(12.))
                    .text_color(gpui_rgb(c.muted))
                    .py(px(9.))
                    .child("После запуска из «Пуска» приложение появится здесь."),
            );
        }
        for chunk in ids.chunks(3) {
            let mut line = row().w_full().h(px(52.)).gap(px(6.));
            for &i in chunk {
                let app = self.data.as_ref().unwrap().apps[i].clone();
                let focus = self.tile_focus("recent", i, cx);
                let tile = row()
                    .w(relative(0.32))
                    .h_full()
                    .gap(px(9.))
                    .rounded(px(6.))
                    .px(px(4.))
                    .when(focus.is_focused(w), |d| {
                        d.border_1().border_color(gpui_rgb(c.focus))
                    })
                    .id(("recent-app", i))
                    .track_focus(&focus)
                    .cursor_pointer()
                    .hover(move |d| d.bg(gpui_rgb(c.hover)))
                    .child(self.app_icon(&app, 27., pixels, c.ink, cx))
                    .child(
                        stack()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(app.name))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(gpui_rgb(c.muted))
                                    .truncate()
                                    .child("Запущено из Shell"),
                            ),
                    )
                    .on_key_down(cx.listener(move |this, e: &KeyDownEvent, w, cx| {
                        if !e.is_held && matches!(e.keystroke.key.as_str(), "enter" | "space") {
                            this.act(Cmd::Launch(i), w, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, w, cx| this.act(Cmd::Launch(i), w, cx)));
                line = line.child(tile);
            }
            content = content.child(line);
        }
        stack()
            .pt(px(13.))
            .pb(px(16.))
            .gap(px(7.))
            .border_t_1()
            .border_color(gpui_rgb(c.rule))
            .child(header)
            .child(content)
    }

    fn all_categories(&mut self, pixels: i32, w: &Window, cx: &Context<Self>) -> Div {
        let c = NativeTheme::get(cx).tokens.colors;
        let groups: Vec<_> = self
            .data
            .as_ref()
            .unwrap()
            .categories
            .iter()
            .enumerate()
            .filter(|(_, (_, items))| !items.is_empty())
            .map(|(i, (cat, items))| {
                (
                    i,
                    *cat,
                    items.len(),
                    items.iter().take(4).copied().collect::<Vec<_>>(),
                )
            })
            .collect();
        let mut section = stack()
            .pt(px(12.))
            .pb(px(14.))
            .gap(px(8.))
            .border_t_1()
            .border_color(gpui_rgb(c.rule))
            .child(
                row()
                    .justify_between()
                    .child(Self::title("Все", 14.))
                    .child(
                        Button::new("switch-list", "Вид: Категории  ·  Список")
                            .kind(ButtonKind::Toolbar)
                            .on_click(
                                cx.listener(|this, _, w, cx| this.set_view(View::All, w, cx)),
                            ),
                    ),
            );
        if groups.is_empty() {
            section = section.child(
                div()
                    .text_color(gpui_rgb(c.muted))
                    .py(px(9.))
                    .child("Приложения Windows не найдены."),
            );
        }
        let columns = if w.viewport_size().width < px(595.) {
            2
        } else {
            4
        };
        for group in groups.chunks(columns) {
            let mut line = row().items_start().gap(px(12.)).w_full();
            for (index, cat, count, icons) in group {
                let cat = *cat;
                let focus = self.tile_focus("category", *index, cx);
                let mut plate = stack()
                    .h(px(132.))
                    .w_full()
                    .gap(px(2.))
                    .justify_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(gpui_rgb(if focus.is_focused(w) { c.focus } else { c.rule }))
                    .bg(gpui_rgb(c.raised));
                for icon_row in icons.chunks(2) {
                    let mut line = row().w_full().h(px(48.)).gap(px(4.)).justify_center();
                    for &app in icon_row {
                        let data = &self.data.as_ref().unwrap().apps[app];
                        line = line.child(
                            row()
                                .w(relative(0.42))
                                .justify_center()
                                .child(self.app_icon(data, 25., pixels, c.ink, cx)),
                        );
                    }
                    plate = plate.child(line);
                }
                line = line.child(
                    stack()
                        .w(relative(if columns == 4 { 0.236 } else { 0.485 }))
                        .min_w_0()
                        .gap(px(7.))
                        .id(("all-category", *index))
                        .track_focus(&focus)
                        .cursor_pointer()
                        .child(plate)
                        .child(
                            stack()
                                .items_center()
                                .child(
                                    div()
                                        .max_w_full()
                                        .text_size(px(12.))
                                        .truncate()
                                        .child(cat.title()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(gpui_rgb(c.muted))
                                        .child(count.to_string()),
                                ),
                        )
                        .on_key_down(cx.listener(move |this, e: &KeyDownEvent, w, cx| {
                            if !e.is_held && matches!(e.keystroke.key.as_str(), "enter" | "space") {
                                this.set_view(View::Category(cat), w, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.set_view(View::Category(cat), w, cx)
                        })),
                );
            }
            section = section.child(line);
        }
        section
    }

    fn hub_sheet(&self, cx: &Context<Self>) -> Div {
        let c = NativeTheme::get(cx).tokens.colors;
        stack()
            .absolute()
            .top(px(61.))
            .right(px(24.))
            .w(px(250.))
            .rounded(px(8.))
            .bg(gpui_rgb(c.raised))
            .border_1()
            .border_color(gpui_rgb(c.rule))
            .gap(px(7.))
            .p(px(12.))
            .child(
                row()
                    .justify_between()
                    .child(Self::title("Hub", 15.))
                    .child(
                        IconButton::new("close-hub-side", Icon::Dismiss, "Скрыть панель Hub")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(gpui_rgb(c.muted))
                    .child("Установлен на этом ПК"),
            )
            .child(self.action(
                "open-hub-local",
                "Открыть Hub",
                Icon::ArrowRight,
                Cmd::Hub,
                cx,
            ))
    }
}

impl Render for StartPanel {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = !self.query_text.trim().is_empty();
        let home = !searching && self.view == View::Home;
        let loaded = self.data.is_some();
        let hub = self.data.as_ref().is_some_and(|d| d.hub_available);
        if home && loaded {
            let mut ids = self.pinned();
            ids.extend(self.recent());
            ids.extend(
                self.data
                    .as_ref()
                    .unwrap()
                    .categories
                    .iter()
                    .flat_map(|(_, items)| items.iter().take(4).copied()),
            );
            self.request_icons(ids, w, cx);
        }
        let theme = NativeTheme::get(cx);
        let c = theme.tokens.colors;
        let pixels = Self::icon_size(w);
        let narrow = w.viewport_size().width < px(520.);
        let gutter = px(if narrow { 16. } else { 32. });
        let header = row()
            .gap(px(8.))
            .px(gutter)
            .pt(px(14.))
            .pb(px(10.))
            .flex_shrink_0()
            .child(
                div().flex_1().min_w_0().child(
                    TextField::new(&self.query)
                        .icon(Icon::Search)
                        .clearable("Очистить поиск"),
                ),
            )
            .when(hub, |h| {
                h.child(
                    IconButton::new("hub-panel", Icon::AppsAddIn, "Панель Hub")
                        .selected(self.hub_open)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub_open = !this.hub_open;
                            cx.notify();
                        })),
                )
            })
            .child(
                IconButton::new("close-start", Icon::Dismiss, "Закрыть «Пуск»")
                    .on_click(cx.listener(|this, _, w, cx| this.act(Cmd::Close, w, cx))),
            );
        let body = if home && loaded {
            stack()
                .flex_1()
                .min_h_0()
                .px(gutter)
                .id("start-v5-home")
                .overflow_y_scroll()
                .child(self.pins(pixels, w, cx))
                .child(self.recommendations(pixels, w, cx))
                .child(self.all_categories(pixels, w, cx))
                .into_any_element()
        } else {
            let mut head = row()
                .h(px(39.))
                .gap(px(8.))
                .px(gutter)
                .flex_shrink_0()
                .justify_between()
                .child(Self::title(
                    if searching {
                        "Результаты"
                    } else {
                        match self.view {
                            View::Category(cat) => cat.title(),
                            _ => "Все приложения",
                        }
                    },
                    14.,
                ));
            if !home && !searching {
                head = head.child(
                    Button::new("back-categories", "Все категории")
                        .kind(ButtonKind::Toolbar)
                        .on_click(cx.listener(|this, _, w, cx| this.set_view(View::Home, w, cx))),
                );
            }
            let mut body = stack().flex_1().min_h_0().child(head);
            if !loaded || self.matches.is_empty() {
                body = body.child(
                    div()
                        .px(gutter)
                        .py(px(12.))
                        .text_color(gpui_rgb(c.muted))
                        .child(if !loaded {
                            "Ищем приложения Windows…"
                        } else if searching {
                            "Ничего не найдено"
                        } else {
                            "Приложения Windows не найдены"
                        }),
                );
            } else {
                body = body.child(
                    stack()
                        .mx(gutter)
                        .flex_1()
                        .min_h_0()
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
            body.into_any_element()
        };
        let d = self.data.as_ref();
        let footer = row()
            .h(px(55.))
            .flex_shrink_0()
            .px(gutter)
            .gap(px(5.))
            .border_t_1()
            .border_color(gpui_rgb(c.rule))
            .bg(gpui_rgb(c.canvas))
            .when(loaded, |f| {
                f.child(self.action("documents", "Документы", Icon::FolderOpen, Cmd::Home, cx))
            })
            .when(
                d.is_some_and(|d| d.path_available || d.prefs.use_path),
                |f| {
                    let label = if d.is_some_and(|d| d.path_available && d.prefs.use_path) {
                        "Вернуть Проводник"
                    } else if d.is_some_and(|d| d.prefs.use_path) {
                        "Забыть выбор Path"
                    } else {
                        "Открывать в Path"
                    };
                    f.child(self.action(
                        "folder-provider",
                        label,
                        Icon::ArrowSwap,
                        Cmd::ToggleProvider,
                        cx,
                    ))
                },
            )
            .child(div().flex_1())
            .child(self.action("exit-shell", "Выход из Shell", Icon::Dismiss, Cmd::Quit, cx));
        stack()
            .size_full()
            .relative()
            .rounded(px(8.))
            .border_1()
            .border_color(gpui_rgb(c.rule))
            .bg(gpui_rgb(c.canvas))
            .text_color(gpui_rgb(c.ink))
            .text_size(px(13.))
            .font_family(theme.tokens.typography.family)
            .overflow_hidden()
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(|this, e, w, cx| this.keys(e, w, cx)))
            .child(header)
            .child(body)
            .when_some(self.issue.as_ref(), |el, issue| {
                el.child(
                    div()
                        .px(gutter)
                        .py(px(5.))
                        .text_size(px(12.))
                        .text_color(gpui_rgb(c.danger))
                        .child(issue.clone()),
                )
            })
            .child(footer)
            .when(self.hub_open && hub, |el| el.child(self.hub_sheet(cx)))
    }
}
