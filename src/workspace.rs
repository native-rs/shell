//! A user-session workspace window for laboratory testing only, not a desktop hook.
use crate::{platform, prefs};
use gpui::{prelude::*, *};
use native_ui::{
    ButtonKind, Icon,
    gpui_kit::{Button, NativeTheme, gpui_rgb},
};
use std::{cell::Cell, rc::Rc};

const TITLE: &str = "native. / Shell Workspace Lab";

pub(crate) fn open(cx: &mut App, healthy: Rc<Cell<bool>>) {
    let mut options = WindowOptions {
        kind: WindowKind::Normal,
        titlebar: Some(TitlebarOptions {
            title: Some(TITLE.into()),
            ..Default::default()
        }),
        focus: false,
        window_background: NativeTheme::get(cx).window_background(),
        ..Default::default()
    };
    if let Some(display) = cx.primary_display() {
        let work = display.visible_bounds();
        let width = px(720.).min(work.size.width);
        let height = px(430.).min(work.size.height);
        options.window_bounds = Some(WindowBounds::Windowed(Bounds::new(
            point(
                work.origin.x + (work.size.width - width) / 2.,
                work.origin.y + (work.size.height - height) / 3.,
            ),
            size(width, height),
        )));
    }
    let opened = cx.open_window(options, |w, cx| {
        w.observe_window_appearance(|w, cx| NativeTheme::system_changed(w.appearance(), cx))
            .detach();
        cx.new(|_| Workspace::default())
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opened.await {
            eprintln!("Не удалось открыть пробный рабочий стол Shell: {error:#}");
            healthy.set(false);
            cx.update(|app| app.quit());
        }
    })
    .detach();
}

#[derive(Default)]
struct Workspace {
    issue: Option<String>,
    pending: bool,
}
impl Workspace {
    fn documents(&mut self, w: &Window, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.pending = true;
        self.issue = None;
        let work = cx.background_spawn(async {
            let prefer = prefs::path()
                .ok()
                .and_then(|path| prefs::Preferences::load(&path).ok())
                .is_some_and(|p| p.use_path);
            platform::open_home(prefer)
        });
        cx.spawn_in(w, async move |entity, cx| {
            let result = work.await;
            let _ = entity.update_in(cx, |this, _, cx| {
                this.pending = false;
                this.issue = result
                    .err()
                    .map(|e| format!("Не удалось открыть «Документы»: {e}"));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = NativeTheme::get(cx).tokens;
        div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(28.))
            .gap(px(14.))
            .font_family(theme.typography.family)
            .bg(gpui_rgb(theme.colors.canvas))
            .text_color(gpui_rgb(theme.colors.ink))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Рабочий стол Shell"),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(gpui_rgb(theme.colors.muted))
                    .child("Пробный режим. Рабочий стол и панель Windows не изменены."),
            )
            .child(
                div().flex().items_start().child(
                    Button::new("workspace-documents", "Документы")
                        .kind(ButtonKind::Quiet)
                        .icon(Icon::FolderOpen)
                        .busy(self.pending)
                        .on_click(cx.listener(|this, _, w, cx| this.documents(w, cx))),
                ),
            )
            .when_some(self.issue.as_ref(), |d, issue| {
                d.child(
                    div()
                        .text_color(gpui_rgb(theme.colors.danger))
                        .child(issue.clone()),
                )
            })
    }
}
