//! A virtualized view of display-ready log lines from one host or instance stream.
use std::ops::Range;

use crate::{
    i18n::t,
    kit::{
        feedback::{Status, copy_button_with, fluent_tooltip, status_colors},
        search::search_box,
        ui::{BtnStyle, action_button, fluent_switch, keyboard_focus, keyboard_focus_fill},
    },
    theme,
};
use etd_contract::v1::{LogLine, LogSource};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, HighlightStyle, InteractiveElement as _,
    IntoElement, ListHorizontalSizingBehavior, ParentElement as _, Render, Role, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledText, TestSupportExt as _,
    UniformListScrollHandle, Window,
    component::{
        ActiveTheme as _, Size,
        button::ButtonVariant,
        input::{InputEvent, InputState},
    },
    div, point, px, uniform_list,
};

const ROW_HEIGHT: f32 = 30.;
const VISIBLE_ROWS: usize = 12;
const HORIZONTAL_KEY_STEP: f32 = 48.;

#[derive(Clone, Copy)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}
impl LogLevel {
    fn label(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
    fn color(self, cx: &App) -> gpui_kit::Hsla {
        match self {
            Self::Trace | Self::Debug => theme::text_secondary(cx),
            Self::Info => status_colors(Status::Informational, cx).0,
            Self::Warn => status_colors(Status::Caution, cx).0,
            Self::Error => status_colors(Status::Critical, cx).0,
        }
    }
}

enum Row {
    Generation(u64),
    Line(Option<LogLevel>, LogLine),
}

fn source_name(source: LogSource) -> &'static str {
    match source {
        LogSource::Host => t!("kit.log_host"),
        LogSource::CoreStdout => "stdout",
        LogSource::CoreStderr => "stderr",
        LogSource::Unspecified => t!("kit.unknown_source"),
    }
}

fn time(ms: i64) -> String {
    let sec = ms.div_euclid(1000).rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", sec / 3600, sec / 60 % 60, sec % 60)
}

fn formatted_line(timestamp: &str, level: Option<LogLevel>, source: &str, message: &str) -> String {
    match level {
        Some(level) => format!("{timestamp} UTC  {}  {source}  {message}", level.label()),
        None => format!("{timestamp} UTC  {source}  {message}"),
    }
}

// ASCII case folding preserves UTF-8 byte offsets; other scripts match literally.
fn highlights(text: &str, folded_query: &str) -> Vec<Range<usize>> {
    if folded_query.is_empty() {
        return Vec::new();
    }
    text.to_ascii_lowercase()
        .match_indices(folded_query)
        .map(|(start, hit)| start..start + hit.len())
        .collect()
}

fn row_columns(row: &Row) -> usize {
    match row {
        Row::Generation(_) => 24,
        Row::Line(level, line) => {
            let prefix = 10 + if level.is_some() { 7 } else { 0 } + 10;
            let text_cols: usize = line
                .text
                .chars()
                .map(|c| if c.is_ascii() { 1 } else { 2 })
                .sum();
            prefix + text_cols
        }
    }
}

pub struct LogView {
    rows: Vec<Row>,
    search: Entity<InputState>,
    query: String,
    hits: Vec<usize>,
    current_hit: Option<usize>,
    follow: bool,
    scroll: UniformListScrollHandle,
    widest_row: Option<usize>,
    widest_cols: usize,
    last_scroll_y: Option<f32>,
    fill_height: bool,
    fixed_height: f32,
}

impl LogView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_height(false, ROW_HEIGHT * VISIBLE_ROWS as f32, window, cx)
    }

    /// A `LogView` that stretches to fill its parent flex column (`flex_1().min_h_0()`)
    /// so full-height log tabs own the pane's single vertical scrollbar.
    pub(crate) fn new_fill(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_height(true, ROW_HEIGHT * VISIBLE_ROWS as f32, window, cx)
    }

    /// Switches between filling the remaining viewport height and a compact
    /// fixed height when an outer scroller owns a short window.
    pub(crate) fn set_height_mode(&mut self, fill_height: bool, fixed_height: f32) -> bool {
        if self.fill_height == fill_height && (self.fixed_height - fixed_height).abs() < 0.5 {
            return false;
        }
        self.fill_height = fill_height;
        self.fixed_height = fixed_height;
        true
    }

    fn with_height(
        fill_height: bool,
        fixed_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("kit.search_logs")));
        cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            match event {
                InputEvent::Change => {
                    let query = input.read(cx).value().to_ascii_lowercase();
                    if query == this.query {
                        return;
                    }
                    this.query = query;
                    this.hits = this
                        .rows
                        .iter()
                        .enumerate()
                        .filter_map(|(i, row)| this.matches(row).then_some(i))
                        .collect();
                    this.current_hit = None;
                }
                InputEvent::PressEnter { .. } => this.next_match(),
                _ => return,
            }
            cx.notify();
        })
        .detach();
        Self {
            rows: Vec::new(),
            search,
            query: String::new(),
            hits: Vec::new(),
            current_hit: None,
            follow: true,
            scroll: UniformListScrollHandle::new(),
            widest_row: None,
            widest_cols: 0,
            last_scroll_y: None,
            fill_height,
            fixed_height,
        }
    }

    fn matches(&self, row: &Row) -> bool {
        !self.query.is_empty()
            && matches!(row, Row::Line(_,line) if line.text.to_ascii_lowercase().contains(&self.query))
    }

    /// Append a chronological batch. A stream without generation information uses epoch zero.
    pub fn append(
        &mut self,
        lines: impl IntoIterator<Item = (LogLevel, LogLine)>,
        cx: &mut Context<Self>,
    ) {
        let previous_len = self.rows.len();
        for (level, line) in lines {
            self.push(Some(level), line);
        }
        if self.rows.len() != previous_len {
            self.follow_tail();
            cx.notify();
        }
    }

    /// Synchronize a rolling window of wire log lines, which carry no severity.
    /// Keep the controls and scroll handle when a filter changes or old lines expire.
    pub(crate) fn sync_lines<'a>(
        &mut self,
        lines: impl Iterator<Item = &'a LogLine> + Clone,
    ) -> bool {
        let mut remaining = lines.clone();
        let prefix_matches = self.rows.iter().all(|row| match row {
            Row::Generation(_) => true,
            Row::Line(None, old) => remaining.next() == Some(old),
            Row::Line(Some(_), _) => false,
        });
        if prefix_matches && remaining.clone().next().is_none() {
            return false;
        }
        if !prefix_matches {
            self.rows.clear();
            self.hits.clear();
            self.current_hit = None;
            self.widest_row = None;
            self.widest_cols = 0;
            remaining = lines;
        }
        for line in remaining {
            self.push(None, line.clone());
        }
        self.follow_tail();
        true
    }

    fn push(&mut self, level: Option<LogLevel>, line: LogLine) {
        let same_generation =
            matches!(self.rows.last(), Some(Row::Line(_, last)) if last.epoch == line.epoch);
        if line.epoch != 0 && !same_generation {
            self.rows.push(Row::Generation(line.epoch));
        }
        let row = Row::Line(level, line);
        if self.matches(&row) {
            self.hits.push(self.rows.len());
        }
        let cols = row_columns(&row);
        let idx = self.rows.len();
        if cols > self.widest_cols {
            self.widest_cols = cols;
            self.widest_row = Some(idx);
        }
        self.rows.push(row);
    }

    fn follow_tail(&self) {
        if self.follow && !self.rows.is_empty() {
            self.scroll.scroll_to_bottom();
        }
    }

    fn next_match(&mut self) {
        if self.hits.is_empty() {
            return;
        }
        let hit = self.current_hit.map_or(0, |i| (i + 1) % self.hits.len());
        self.current_hit = Some(hit);
        self.follow = false;
        self.scroll
            .scroll_to_item_strict(self.hits[hit], ScrollStrategy::Center);
    }

    fn copy_text(&self) -> Option<SharedString> {
        (!self.rows.is_empty()).then(|| {
            self.rows
                .iter()
                .map(|row| match row {
                    Row::Generation(epoch) => t!("kit.log_generation", epoch = epoch),
                    Row::Line(level, line) => formatted_line(
                        &time(line.at_unix_ms),
                        *level,
                        source_name(line.source()),
                        &line.text,
                    ),
                })
                .collect::<Vec<_>>()
                .join("\n")
                .into()
        })
    }

    fn row(&self, index: usize, cx: &App) -> AnyElement {
        let base = div()
            .id(("log-row", index))
            .test_support()
            .h(px(ROW_HEIGHT))
            .min_w_full()
            .pl_3()
            .pr_6()
            .flex()
            .items_center()
            .gap_3()
            .whitespace_nowrap();
        match &self.rows[index] {
            Row::Generation(epoch) => {
                let label = t!("kit.log_generation", epoch = epoch);
                base.role(Role::Heading)
                    .aria_label(label.clone())
                    .bg(theme::card_fill_secondary(cx))
                    .text_color(theme::text_secondary(cx))
                    .child(label)
                    .into_any_element()
            }
            Row::Line(level, line) => {
                let src = line.source();
                let timestamp = time(line.at_unix_ms);
                let source = source_name(src);
                let summary = formatted_line(&timestamp, *level, source, &line.text);
                let style = HighlightStyle {
                    background_color: Some(cx.theme().selection),
                    ..Default::default()
                };
                let text = StyledText::new(line.text.clone()).with_highlights(
                    highlights(&line.text, &self.query)
                        .into_iter()
                        .map(|r| (r, style)),
                );
                let mut row = base
                    .role(Role::ListItem)
                    .tooltip(fluent_tooltip(summary.clone()))
                    .tooltip_show_delay(crate::kit::feedback::TOOLTIP_SHOW_DELAY)
                    .aria_label(summary)
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_sm();
                if self.current_hit.is_some_and(|i| self.hits[i] == index) {
                    row = row.bg(theme::subtle_fill_secondary(cx));
                }
                let color = match src {
                    LogSource::Host => cx.theme().chart_3,
                    LogSource::CoreStdout => cx.theme().chart_2,
                    LogSource::CoreStderr => cx.theme().chart_4,
                    LogSource::Unspecified => theme::text_secondary(cx),
                };
                row.child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme::text_secondary(cx))
                        .child(format!("{timestamp}Z")),
                )
                .children(level.map(|level| {
                    div()
                        .min_w(px(52.))
                        .flex_shrink_0()
                        .text_color(level.color(cx))
                        .child(level.label())
                }))
                .child(
                    div()
                        .min_w(px(72.))
                        .flex_shrink_0()
                        .text_color(color)
                        .child(source),
                )
                .child(div().flex_shrink_0().child(text))
                .into_any_element()
            }
        }
    }
}

impl Render for LogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base_handle = self.scroll.0.borrow().base_handle.clone();
        // Scrolling up via wheel or scrollbar drag/arrow pauses follow-tail so
        // incoming lines do not snap the viewport back to the bottom.
        let cur_y = f32::from(base_handle.offset().y);
        let has_deferred = self.scroll.0.borrow().deferred_scroll_to_item.is_some();
        if self.follow
            && !has_deferred
            && let Some(prev_y) = self.last_scroll_y
            && cur_y > prev_y + 0.5
            && self.scroll.is_scrolled_to_end() == Some(false)
        {
            self.follow = false;
        }
        self.last_scroll_y = Some(cur_y);

        let view = cx.entity();
        let list = uniform_list("log-list", self.rows.len(), move |range, _, cx| {
            let view = view.read(cx);
            range.map(|i| view.row(i, cx)).collect()
        })
        .track_scroll(&self.scroll)
        .with_width_from_item(self.widest_row)
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .size_full();
        let list = crate::kit::layout::one_axis(list);
        let owner = cx.weak_entity();
        let mut tools = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(div().flex_1().min_w(px(180.)).child(search_box(
                "log-query",
                t!("kit.search_logs"),
                &self.search,
            )))
            .child(action_button(
                "log-next",
                t!("kit.next_match"),
                BtnStyle::new(ButtonVariant::Default, Size::Small).disabled(self.hits.is_empty()),
                cx.listener(|this, _, _, cx| {
                    this.next_match();
                    cx.notify();
                }),
            ))
            .child(fluent_switch(
                "log-follow",
                t!("kit.follow_tail"),
                self.follow,
                false,
                cx.listener(|this, follow, _, cx| {
                    this.follow = *follow;
                    if *follow && !this.rows.is_empty() {
                        this.scroll.scroll_to_bottom();
                    }
                    cx.notify();
                }),
            ))
            .child(copy_button_with(
                "log-copy",
                t!("kit.copy_log"),
                t!("kit.log_copied"),
                move |cx| owner.upgrade()?.read(cx).copy_text(),
            ));
        if !self.query.is_empty() {
            let count = t!("kit.matching_lines", count = self.hits.len());
            tools = tools.child(
                div()
                    .id("log-matches")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(count.clone())
                    .text_sm()
                    .child(count),
            );
        }
        let scroll_keys = cx.listener(|this, event: &gpui_kit::KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "left" | "right") {
                let handle = this.scroll.0.borrow().base_handle.clone();
                let max_x = handle.max_offset().x;
                if max_x > px(0.) {
                    let delta = if event.keystroke.key == "left" {
                        px(HORIZONTAL_KEY_STEP)
                    } else {
                        px(-HORIZONTAL_KEY_STEP)
                    };
                    let offset = handle.offset();
                    let next_x = (offset.x + delta).clamp(-max_x, px(0.));
                    if next_x != offset.x {
                        handle.set_offset(point(next_x, offset.y));
                        cx.notify();
                    }
                }
                cx.stop_propagation();
                return;
            }
            let Some(last) = this.rows.len().checked_sub(1) else {
                return;
            };
            let offset = this.scroll.0.borrow().base_handle.offset().y;
            let top = (-offset / px(ROW_HEIGHT)).floor() as usize;
            let index = match event.keystroke.key.as_str() {
                "home" => 0,
                "end" => last,
                "up" => top.saturating_sub(1),
                "down" => (top + 1).min(last),
                "pageup" => top.saturating_sub(VISIBLE_ROWS),
                "pagedown" => (top + VISIBLE_ROWS).min(last),
                _ => return,
            };
            this.follow = event.keystroke.key == "end";
            this.scroll
                .scroll_to_item_strict(index, ScrollStrategy::Top);
            cx.stop_propagation();
            cx.notify();
        });
        let wheel_sync = cx.listener(|this, event: &gpui_kit::ScrollEvent, window, cx| {
            if event.modifiers.control {
                return;
            }
            let delta = event.delta.pixel_delta(window.line_height());
            let handle = this.scroll.0.borrow().base_handle.clone();
            if delta.y != px(0.) && delta.y.abs() >= delta.x.abs() {
                if delta.y > px(0.)
                    && this.follow
                    && this.scroll.is_scrolled_to_end() == Some(false)
                {
                    this.follow = false;
                    cx.notify();
                }
                if handle.max_offset().y > px(0.) {
                    cx.stop_propagation();
                }
            } else if delta.x != px(0.)
                && delta.x.abs() > delta.y.abs()
                && handle.max_offset().x > px(0.)
            {
                cx.stop_propagation();
            }
        });
        let fill = theme::card_fill(cx);
        let stroke = theme::card_stroke(cx);
        let h_handle = base_handle.clone();
        let v_id = SharedString::from("log-v");
        let h_id = SharedString::from("log-h");
        let v_bar = crate::kit::scroll_bar::vertical_uniform_paired(&v_id, &h_id, &self.scroll);
        let h_bar = crate::kit::scroll_bar::horizontal_paired(&h_id, &v_id, &base_handle);
        let fill_height = self.fill_height;
        let fixed_height = self.fixed_height;
        let build_viewport = move |focus: &gpui_kit::FocusHandle| {
            let base = div()
                .id("log-viewport")
                .test_support()
                .role(Role::Log)
                .aria_label(t!("kit.logs_utc"))
                .track_focus(focus)
                .on_key_down(scroll_keys)
                .on_scroll(wheel_sync)
                .w_full()
                .overflow_hidden()
                .bg(fill)
                .rounded(px(4.))
                .border_1()
                .border_color(stroke)
                .relative()
                .child(list)
                .child(crate::kit::layout::wheel_rule(
                    crate::kit::layout::WheelAxis::Horizontal(h_handle),
                ))
                .child(crate::kit::layout::wheel_rule(
                    crate::kit::layout::WheelAxis::Vertical,
                ))
                .child(v_bar)
                .child(h_bar);
            if fill_height {
                base.size_full().min_h_0().into_any_element()
            } else {
                base.h(px(fixed_height)).into_any_element()
            }
        };
        let viewport = if fill_height {
            keyboard_focus_fill("log-viewport", build_viewport)
        } else {
            keyboard_focus("log-viewport", build_viewport)
        };
        let mut root = div().flex().flex_col().gap_3().child(tools.flex_shrink_0());
        if fill_height {
            root = root
                .size_full()
                .min_h_0()
                .child(div().flex_1().min_h_0().w_full().child(viewport));
        } else {
            root = root.child(viewport);
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_stay_on_utf8_boundaries() {
        let text = "路由 Peer 与 PEER";
        let found = highlights(text, "peer")
            .into_iter()
            .map(|r| &text[r])
            .collect::<Vec<_>>();
        assert_eq!(found, ["Peer", "PEER"]);
        assert_eq!(
            highlights(text, "路由").as_slice(),
            std::slice::from_ref(&(0..6))
        );
        assert!(highlights(text, "").is_empty());
    }

    fn dispatch_wheel(
        w: &mut Window,
        id: &'static str,
        lines: gpui_kit::Point<f32>,
        control: bool,
        cx: &mut App,
    ) {
        use gpui_kit::{
            InputEvent as _, Modifiers, MouseMoveEvent, ScrollDelta, ScrollEvent,
            test::TestWindowExt as _,
        };
        let position = w.find(id).bounds().center();
        let _ = w.dispatch_event(
            MouseMoveEvent {
                position,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        let _ = w.dispatch_event(
            ScrollEvent {
                position,
                delta: ScrollDelta::Lines(lines),
                modifiers: Modifiers {
                    control,
                    ..Default::default()
                },
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        w.render_frame(cx);
    }

    #[gpui_kit::test]
    fn log_view_scrolls_both_axes_obeys_wheel_rule_and_pauses_follow_on_scroll_up(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{Bounds, WindowBounds, WindowOptions, size, test::TestWindowExt as _};

        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(true);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(520.), px(520.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        let mut logs = LogView::new(window, cx);
                        let lines = (0..30).map(|i| {
                            let text = if i == 25 {
                                format!(
                                    "peer=10.126.126.25 route=192.168.100.0/24 tunnel=wireguard://relay-east.example.net:11010/session-alpha-beta-gamma-delta-epsilon-zeta-eta-theta-end-{i}"
                                )
                            } else {
                                format!("log entry {i}")
                            };
                            (
                                LogLevel::Info,
                                LogLine {
                                    instance_id: "net".into(),
                                    epoch: 1,
                                    at_unix_ms: 1_700_000_000_000 + i * 1000,
                                    source: LogSource::CoreStdout as i32,
                                    text,
                                },
                            )
                        });
                        logs.append(lines, cx);
                        logs
                    })
                },
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();

        let offsets = |cx: &mut gpui_kit::TestAppContext| {
            view.read_with(cx, |v, _| {
                let h = v.scroll.0.borrow().base_handle.clone();
                (h.offset(), h.max_offset(), v.follow)
            })
        };

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.render_frame(cx);
            assert!(w.find("log-v-bar").visible());
            assert!(w.find("log-h-bar").visible());
        })
        .unwrap();

        let (off0, max0, follow0) = offsets(cx);
        assert!(follow0, "starts following tail");
        assert!(max0.y > px(0.), "vertical overflow expected: {max0:?}");
        assert!(max0.x > px(0.), "horizontal overflow expected: {max0:?}");
        assert!(off0.y < px(0.), "starts scrolled to bottom: {off0:?}");
        assert_eq!(off0.x, px(0.));

        // 1. Plain vertical wheel UP: moves only Y, never X, and pauses follow-tail.
        cx.update_window(handle, |_, w, cx| {
            dispatch_wheel(w, "log-viewport", point(0., 4.), false, cx);
        })
        .unwrap();
        let (off1, _, follow1) = offsets(cx);
        assert!(
            off1.y > off0.y,
            "plain wheel up scrolls Y: {off0:?} -> {off1:?}"
        );
        assert_eq!(off1.x, px(0.), "plain wheel does not move X");
        assert!(!follow1, "scrolling up pauses follow-tail");

        // Appending a new line while paused does not jump back to the bottom.
        view.update(cx, |v, cx| {
            v.append(
                [(
                    LogLevel::Info,
                    LogLine {
                        instance_id: "net".into(),
                        epoch: 1,
                        at_unix_ms: 1_700_000_100_000,
                        source: LogSource::CoreStdout as i32,
                        text: "appended while paused".into(),
                    },
                )],
                cx,
            );
        });
        cx.update_window(handle, |_, w, cx| w.render_frame(cx))
            .unwrap();
        let (off_paused, _, follow_paused) = offsets(cx);
        assert!(!follow_paused);
        assert_eq!(off_paused.y, off1.y, "paused follow keeps scroll position");

        // 2. Horizontal wheel/tilt: moves only X, never Y.
        cx.update_window(handle, |_, w, cx| {
            dispatch_wheel(w, "log-viewport", point(-4., 0.), false, cx);
        })
        .unwrap();
        let (off2, _, _) = offsets(cx);
        assert!(off2.x < px(0.), "horizontal tilt scrolls X: {off2:?}");
        assert_eq!(off2.y, off1.y, "horizontal tilt does not move Y");

        // 3. Ctrl+wheel: moves only X, never Y.
        cx.update_window(handle, |_, w, cx| {
            dispatch_wheel(w, "log-viewport", point(0., -4.), true, cx);
        })
        .unwrap();
        let (off3, _, _) = offsets(cx);
        assert!(
            off3.x < off2.x,
            "Ctrl+wheel scrolls X: {off2:?} -> {off3:?}"
        );
        assert_eq!(off3.y, off2.y, "Ctrl+wheel does not move Y");

        // 4. Diagonal wheel: only the dominant axis moves (never both in one event).
        cx.update_window(handle, |_, w, cx| {
            dispatch_wheel(w, "log-viewport", point(-5., -1.), false, cx);
        })
        .unwrap();
        let (off4, _, _) = offsets(cx);
        assert!(off4.x < off3.x, "dominant X moves");
        assert_eq!(off4.y, off3.y, "minor Y does not move on same event");

        // 5. Re-enabling Follow tail snaps back to bottom and follows new lines.
        cx.update_window(handle, |_, w, cx| {
            w.click("log-follow", cx);
            w.render_frame(cx);
            assert_eq!(w.find("log-follow").checked(), Some(true));
        })
        .unwrap();
        let (off5, max5, follow5) = offsets(cx);
        assert!(follow5);
        assert!(
            (off5.y + max5.y).abs() < px(1.),
            "re-enabled follow reaches bottom: {off5:?} {max5:?}"
        );
    }

    #[gpui_kit::test]
    fn ctrl_wheel_never_scrolls_vertically_when_lines_fit_horizontally(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{Bounds, WindowBounds, WindowOptions, size, test::TestWindowExt as _};

        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(true);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(800.), px(520.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        let mut logs = LogView::new(window, cx);
                        logs.append(
                            (0..30).map(|i| {
                                (
                                    LogLevel::Info,
                                    LogLine {
                                        instance_id: "net".into(),
                                        epoch: 1,
                                        at_unix_ms: 1_700_000_000_000 + i * 1000,
                                        source: LogSource::Host as i32,
                                        text: format!("short {i}"),
                                    },
                                )
                            }),
                            cx,
                        );
                        logs
                    })
                },
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.render_frame(cx);
        })
        .unwrap();
        let before = view.read_with(cx, |v, _| {
            let h = v.scroll.0.borrow().base_handle.clone();
            (h.offset(), h.max_offset())
        });
        assert_eq!(
            before.1.x,
            px(0.),
            "short lines have no horizontal overflow"
        );
        cx.update_window(handle, |_, w, cx| {
            dispatch_wheel(w, "log-viewport", point(0., 4.), true, cx);
        })
        .unwrap();
        let after = view.read_with(cx, |v, _| v.scroll.0.borrow().base_handle.offset());
        assert_eq!(after, before.0, "Ctrl+wheel must not move vertical offset");
    }

    #[gpui_kit::test]
    fn search_clear_button_resets_matches_and_keeps_focus(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{
            Bounds, ElementId, WindowBounds, WindowOptions, size, test::TestWindowExt as _,
        };

        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(true);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(800.), px(520.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        let mut logs = LogView::new(window, cx);
                        logs.append(
                            ["alpha-1", "beta-1", "alpha-2", "beta-2"]
                                .into_iter()
                                .enumerate()
                                .map(|(i, text)| {
                                    (
                                        LogLevel::Info,
                                        LogLine {
                                            instance_id: "net".into(),
                                            epoch: 1,
                                            at_unix_ms: 1_700_000_000_000 + i as i64 * 1000,
                                            source: LogSource::Host as i32,
                                            text: text.into(),
                                        },
                                    )
                                }),
                            cx,
                        );
                        logs
                    })
                },
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.click("log-query", cx);
            w.input("alpha", cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(
                w.try_find("log-matches").is_some(),
                "match count should appear after typing query"
            );
            assert_ne!(w.find("log-next").disabled(), Some(true));
        })
        .unwrap();
        assert_eq!(view.read_with(cx, |v, _| v.hits.len()), 2);

        // Click the Fluent clear button directly: matches vanish, Next disables,
        // and the input retains focus so typing continues without re-clicking.
        cx.update_window(handle, |_, w, cx| {
            w.click((ElementId::from("log-query"), "clear"), cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(
                w.try_find("log-matches").is_none(),
                "match count must disappear after clicking clear"
            );
            assert_eq!(
                w.find("log-next").disabled(),
                Some(true),
                "Next match button must disable after clearing query"
            );
        })
        .unwrap();
        let cleared = view.read_with(cx, |v, cx| {
            (
                v.query.clone(),
                v.hits.len(),
                v.current_hit,
                v.search.read(cx).value(),
            )
        });
        assert_eq!(cleared, (String::new(), 0, None, SharedString::default()));

        cx.update_window(handle, |_, w, cx| {
            w.input("beta", cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(
                w.try_find("log-matches").is_some(),
                "typing immediately after clear should still reach the focused input"
            );
            assert_ne!(w.find("log-next").disabled(), Some(true));
        })
        .unwrap();
        assert_eq!(
            view.read_with(cx, |v, _| (v.query.clone(), v.hits.len())),
            (String::from("beta"), 2)
        );
    }
}
