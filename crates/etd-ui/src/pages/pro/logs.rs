//! Network log tab. The professional shell owns the stream subscription.
use crate::{
    MainView, UiModel,
    i18n::{host, t},
    kit::{
        controls::combo_box,
        feedback::{Status, status_badge},
        layout::{ScrollSize, scroll_handle, scroll_viewer_area},
        log_view::LogView,
        navigation::keyed_selector_bar,
        progress::{empty_state, loading_state},
        ui::{FluentInfoBar, InfoSeverity},
    },
    theme,
};
use etd_app::{
    HostLink,
    pro::telemetry::{LOG_LIMIT, LogTarget},
};
use etd_contract::{capability, v1::LogSource};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, RenderOnce, Role, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, component::ActiveTheme as _, div, px,
};
use std::rc::Rc;

pub(crate) fn render(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let model = &view.controller.model;
    let Some(id) = model.read(cx).selected_instance.clone() else {
        return div().into_any_element();
    };
    LogPage::new(model.clone(), LogTarget::Instance(id)).into_any_element()
}

pub(super) fn level_options() -> [&'static str; 7] {
    [
        t!("CD-ui.default"),
        t!("CD-ui.off"),
        t!("CD-ui.error"),
        t!("CD-ui.warn"),
        t!("CD-ui.info"),
        t!("CD-ui.debug"),
        t!("CD-ui.trace"),
    ]
}

pub(super) fn level_label(raw: Option<i32>) -> &'static str {
    let Some(raw) = raw else {
        return t!("CD-ui.default");
    };
    if raw <= 0 {
        return t!("CD-ui.unknown");
    }
    level_options()
        .get(raw as usize)
        .copied()
        .unwrap_or(t!("CD-ui.unknown"))
}
fn level_chip(label: &'static str, value: &'static str, cx: &App) -> AnyElement {
    div()
        .h(px(24.))
        .px(px(8.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::divider_stroke(cx))
        .bg(theme::card_fill_secondary(cx))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .text_size(px(12.))
        .line_height(px(16.))
        .child(div().text_color(theme::text_secondary(cx)).child(label))
        .child(div().text_color(cx.theme().foreground).child(value))
        .into_any_element()
}

fn levels(target: &LogTarget, store: &etd_app::StateStore, cx: &App) -> Option<AnyElement> {
    let LogTarget::Instance(id) = target else {
        return None;
    };
    let state = etd_app::pro::runtime::console_log_levels(store, id)?;
    let saved_value = level_label(state.saved.map(|v| v as i32));
    let current_value = state
        .effective
        .map_or(t!("CD-ui.unknown"), |v| level_label(Some(v as i32)));
    let (aria_label, mut chips) = if !state.next_start_differs && state.effective.is_some() {
        let aria = format!("{}: {current_value}", t!("CD-ui.log_level"));
        let chips = vec![level_chip(t!("CD-ui.log_level"), current_value, cx)];
        (aria, chips)
    } else {
        let mut parts = vec![
            format!("{}: {current_value}", t!("CD-ui.effective")),
            format!("{}: {saved_value}", t!("CD-ui.saved")),
        ];
        let mut chips = vec![
            level_chip(t!("CD-ui.effective"), current_value, cx),
            level_chip(t!("CD-ui.saved"), saved_value, cx),
        ];
        if state.next_start_differs {
            parts.push(t!("CD-ui.next").to_owned());
            chips.push(status_badge(
                "logs-level-next",
                Status::Caution,
                t!("CD-ui.next"),
                cx,
            ));
        }
        (parts.join(" · "), chips)
    };
    let mut row = div()
        .id("logs-console-levels")
        .test_support()
        .role(Role::Note)
        .aria_label(aria_label)
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2();
    for chip in chips.drain(..) {
        row = row.child(chip);
    }
    Some(row.into_any_element())
}

/// A read-only binding to the log buffer and events for the visible target.
#[derive(IntoElement)]
pub struct LogPage {
    model: Entity<UiModel>,
    target: LogTarget,
}

impl LogPage {
    pub fn new(model: Entity<UiModel>, target: LogTarget) -> Self {
        Self { model, target }
    }
}

impl RenderOnce for LogPage {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key = match &self.target {
            LogTarget::Host => "host-logs".to_owned(),
            LogTarget::Instance(id) => format!("network-logs-{}", id.0),
        };
        window.use_keyed_state(gpui_kit::SharedString::from(key), cx, |window, cx| {
            cx.observe(&self.model, |_, _, cx| cx.notify()).detach();
            LivePage {
                page: self,
                logs: cx.new(|cx| LogView::new_fill(window, cx)),
                source: None,
                menu_open: false,
                events_open: false,
            }
        })
    }
}

struct LivePage {
    page: LogPage,
    logs: Entity<LogView>,
    source: Option<LogSource>,
    menu_open: bool,
    events_open: bool,
}

impl LivePage {
    fn source_filter(&self, cx: &mut Context<Self>) -> AnyElement {
        const SOURCES: [Option<LogSource>; 4] = [
            None,
            Some(LogSource::Host),
            Some(LogSource::CoreStdout),
            Some(LogSource::CoreStderr),
        ];
        combo_box(
            "logs-source",
            Some(t!("UI3-logs.source")),
            &[
                t!("UI3-logs.all_sources"),
                t!("kit.log_host"),
                t!("UI3-logs.stdout"),
                t!("UI3-logs.stderr"),
            ],
            SOURCES
                .iter()
                .position(|source| *source == self.source)
                .unwrap_or(0),
            self.menu_open,
            180.,
            cx.listener(|this, _, _, cx| {
                this.menu_open = !this.menu_open;
                cx.notify();
            }),
            {
                let page = cx.entity();
                move |index, _, cx| {
                    page.update(cx, |this, cx| {
                        this.source = SOURCES[index];
                        this.menu_open = false;
                        cx.notify();
                    })
                }
            },
            {
                let page = cx.entity();
                move |_, cx| {
                    page.update(cx, |this, cx| {
                        this.menu_open = false;
                        cx.notify();
                    })
                }
            },
            cx,
        )
    }
}

impl Render for LivePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = self.source;
        let model = &self.page.model;
        let target = &self.page.target;
        let events = if self.events_open { 1 } else { 0 };
        let count = super::host_logs::event_count(&model.read(cx).store, target);
        let page = cx.entity().downgrade();
        let toggle = keyed_selector_bar(
            "logs-view",
            vec![
                ("logs-view-logs".into(), t!("UI3-logs.logs").into()),
                (
                    "logs-events".into(),
                    t!("UI3-logs.events", count = count).into(),
                ),
            ],
            events,
            Rc::new(move |index, _, cx| {
                let _ = page.update(cx, |this, cx| {
                    this.events_open = index == 1;
                    this.menu_open = false;
                    cx.notify();
                });
            }),
            cx,
        );
        if self.events_open {
            let scroll = crate::kit::list::virtual_list_handle("session-events", window, cx);
            let store = &model.read(cx).store;
            return div()
                .size_full()
                .min_h_0()
                .flex()
                .flex_col()
                .gap_3()
                .child(div().flex_shrink_0().child(toggle))
                .child(super::host_logs::events(store, target, &scroll, cx))
                .into_any_element();
        }
        let key_network = target.has_saved_key_rows(&model.read(cx).store);
        let kernel_source = matches!(source, Some(LogSource::CoreStdout | LogSource::CoreStderr));
        let vp = window.viewport_size();
        let narrow = vp.width < gpui_kit::px(640.);
        let min_fill_height = match target {
            LogTarget::Host => {
                if narrow {
                    gpui_kit::px(420.)
                } else {
                    gpui_kit::px(380.)
                }
            }
            LogTarget::Instance(_) => {
                if narrow {
                    gpui_kit::px(580.)
                } else {
                    gpui_kit::px(500.)
                }
            }
        };
        let compact_scroll = vp.height < min_fill_height;
        let compact_log_h = (f32::from(vp.height) * 0.35).clamp(120., 220.);
        let (err, empty) = self.logs.update(cx, |view, cx| {
            let mut changed = view.set_height_mode(!compact_scroll, compact_log_h);
            let store = &model.read(cx).store;
            let buffer = store.logs.as_ref().filter(|logs| &logs.target == target);
            let lines = buffer
                .into_iter()
                .flat_map(|b| b.lines.iter())
                .filter(|l| source.is_none_or(|s| l.source() == s));
            let err = buffer.and_then(|b| b.error.as_ref()).map(host::failure);
            // The label, and whether the stream is still expected to arrive.
            let empty = if buffer.is_none() {
                Some(if store.unverified_host.is_some() {
                    (t!("host.unverified_endpoint"), false)
                } else if store.link != HostLink::Connected {
                    (t!("UI3-logs.disconnected"), false)
                } else if !store.has_capability(capability::LOGS) {
                    (t!("UI3-logs.unsupported"), false)
                } else {
                    (t!("UI3-logs.waiting"), true)
                })
            } else if lines.clone().next().is_none() && err.is_none() {
                Some(if key_network && kernel_source {
                    (t!("UI3-logs.key_source_empty"), false)
                } else if source.is_some() {
                    (t!("UI3-logs.no_matches"), false)
                } else {
                    (t!("UI3-logs.empty"), false)
                })
            } else {
                None
            };
            if view.sync_lines(lines) {
                changed = true;
            }
            if changed {
                cx.notify();
            }
            (err, empty)
        });
        let column = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().flex_shrink_0().child(toggle))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap_3()
                    .child(self.source_filter(cx))
                    .children(levels(
                        &self.page.target,
                        &self.page.model.read(cx).store,
                        cx,
                    ))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme::text_secondary(cx))
                            .child(t!("UI3-logs.limit", limit = LOG_LIMIT)),
                    ),
            )
            .children((key_network && !kernel_source).then(|| {
                FluentInfoBar::new(
                    "logs-key-network",
                    InfoSeverity::Informational,
                    t!("POLISH.key_logs"),
                )
                .status()
                .render(cx)
            }))
            .children(err.map(|diag| {
                FluentInfoBar::new("logs-error", InfoSeverity::Error, diag.summary)
                    .title(t!("UI3-logs.error"))
                    .details(diag.details)
                    .render(cx)
            }))
            .children(empty.map(|(label, waiting)| {
                if waiting {
                    loading_state("logs-empty", label, cx)
                } else {
                    empty_state(
                        "logs-empty",
                        "fluent/document-text.svg",
                        label,
                        "",
                        None,
                        cx,
                    )
                }
            }));
        if compact_scroll {
            let handle = scroll_handle("logs-compact-scroll", window, cx);
            return scroll_viewer_area(
                "logs-compact-scroll",
                ScrollSize::Full,
                &handle,
                column.child(self.logs.clone()),
                cx,
            )
            .into_any_element();
        }
        column
            .size_full()
            .min_h_0()
            .child(div().flex_1().min_h_0().w_full().child(self.logs.clone()))
            .into_any_element()
    }
}
