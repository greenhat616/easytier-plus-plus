//! Sortable columns and virtualized, variable-height row details, and a
//! short table whose cells are elements.
use crate::{
    kit::{
        feedback::{Status, TOOLTIP_SHOW_DELAY, copy_button, fluent_tooltip, status_badge},
        layout::{one_axis, scroll_viewer_horizontal},
        theme_transition::{self, DELETE_FADE, Move, RepositionOrigin},
        ui::{focus_visual, keyboard_focus_inset},
    },
    theme,
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, KeyDownEvent, ListAlignment,
    ListSizingBehavior, ListState, ParentElement as _, Pixels, Render, RenderOnce, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    Window, canvas, component::ActiveTheme as _, div, list, point, px,
};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Instant,
};

pub(crate) fn table_header(
    id: impl Into<gpui_kit::ElementId>,
    cx: &gpui_kit::App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .role(Role::Row)
        .w_full()
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(gpui_kit::FontWeight::NORMAL)
        .text_color(theme::text_secondary(cx))
        .border_b_1()
        .border_color(theme::divider_stroke(cx))
        .flex()
        .flex_row()
}

/// WinUI TableView Standard density (`TableView_themeresources.xaml:194-213`):
/// row min height 32 px, cell padding 12,6; trailing 16 px sort indicator
/// with space reserved (`SortIndicator_themeresources.xaml:18-21`).
const CELL_PADDING_X: Pixels = px(12.);
const CELL_PADDING_Y: Pixels = px(6.);
const ROW_MIN_HEIGHT: Pixels = px(32.);
/// Covers the tallest height limit a page passes (nodes: 430 px), so a
/// table whose limit grows after it was created still lays out every row.
const MIN_OVERDRAW: Pixels = px(480.);
const SORT_GLYPH: Pixels = px(16.);
const SORT_GAP: Pixels = px(6.);

/// Sentinel height for tables embedded inside a vertically scrolling Flow tab
/// (`Overview`, `Traffic`, `Nodes` connections): rows expand to their full
/// natural height with no inner vertical scrolling.
pub(crate) const FLOW_HEIGHT: Pixels = px(1_000_000.);

/// Splits a formatted socket endpoint into `(host, port_suffix)` so that the
/// host segment can truncate cleanly while the `:port` (or IPv6 `]:port`)
/// suffix is never clipped.
pub(crate) fn split_endpoint(addr: &str) -> (&str, &str) {
    if let Some(bracket_end) = addr.rfind("]:") {
        let port = &addr[bracket_end + 2..];
        if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
            return (&addr[..bracket_end], &addr[bracket_end..]);
        }
    } else if let Some(colon) = addr.rfind(':') {
        let host = &addr[..colon];
        let port = &addr[colon + 1..];
        if !host.is_empty()
            && !host.contains(':')
            && !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
        {
            return (host, &addr[colon..]);
        }
    }
    (addr, "")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColumnFormat {
    Plain,
    Mono,
    Numeric,
    Protocol,
    Endpoint,
    Status,
}

fn format_for_column(slug: Option<&str>) -> ColumnFormat {
    match slug {
        Some("protocol") => ColumnFormat::Protocol,
        Some("local" | "remote") => ColumnFormat::Endpoint,
        Some(
            "latency" | "loss" | "rx" | "tx" | "received" | "sent" | "cost" | "id" | "packets"
            | "bytes" | "priority",
        ) => ColumnFormat::Numeric,
        Some("ipv4" | "ipv6" | "proxy" | "next-hop" | "virtual_address") => ColumnFormat::Mono,
        Some("conn-state") => ColumnFormat::Status,
        _ => ColumnFormat::Plain,
    }
}

fn is_copyable_network_value(value: &str) -> bool {
    value.parse::<std::net::SocketAddr>().is_ok()
        || value.parse::<std::net::IpAddr>().is_ok()
        || (value.contains('/')
            && value
                .split_once('/')
                .is_some_and(|(ip, _)| ip.parse::<std::net::IpAddr>().is_ok()))
}

/// Include both cell insets and leave room for layout rounding. Cells are
/// in the windows' Body text ([`crate::i18n::BODY_TEXT`]).
pub(crate) fn padded_text_width(text: &SharedString, window: &Window) -> Pixels {
    let run = window.text_style().to_run(text.len());
    let line =
        window
            .text_system()
            .shape_line(text.clone(), px(crate::i18n::BODY_TEXT), &[run], None);
    line.width.ceil() + CELL_PADDING_X * 2. + px(1.)
}

#[derive(PartialEq)]
pub struct Column {
    pub label: SharedString,
    pub width: Pixels,
}

#[derive(PartialEq)]
pub struct Row {
    pub cells: Vec<SharedString>,
    /// The fields an expanded row shows, one per line as label and value; a
    /// field with an empty label is a note across the line. Empty: the row
    /// does not expand.
    pub details: Vec<(SharedString, SharedString)>,
}

/// Details pane for the currently selected TableView row, matching
/// `TableView-spec.md` ("Selecting rows"). Renders on `CardBackgroundFillColorDefault`
/// with a 1 px `CardStrokeColorDefault` border, 8 px corners, a header bar with
/// the row title and a dismiss button, and one key/value field per line.
fn details_pane(
    id: SharedString,
    title: SharedString,
    tag: Option<&SharedString>,
    fields: &[(SharedString, SharedString)],
    reveal: Option<(ScrollHandle, Rc<Cell<bool>>)>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let stroke = theme::divider_stroke(cx);
    let header = div()
        .min_h(px(40.))
        .px(px(16.))
        .py(px(8.))
        .border_b_1()
        .border_color(stroke)
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(title),
                )
                .children(tag.map(|tag| {
                    div()
                        .flex_shrink_0()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(theme::subtle_fill_secondary(cx))
                        .border_1()
                        .border_color(stroke)
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(theme::text_secondary(cx))
                        .child(tag.clone())
                })),
        )
        .child(crate::kit::ui::action_button(
            SharedString::from(format!("{id}-close")),
            crate::i18n::t!("control.close"),
            crate::kit::ui::BtnStyle::new(
                gpui_kit::component::button::ButtonVariant::Ghost,
                gpui_kit::component::Size::Small,
            )
            .icon("fluent/dismiss.svg")
            .icon_only(),
            move |_, window, cx| on_close(window, cx),
        ));
    let mut fields_list = div()
        .id(SharedString::from(format!("{id}-fields")))
        .role(Role::List)
        .w_full()
        .flex()
        .flex_col();
    for (ix, (label, value)) in fields.iter().enumerate() {
        let mut item = div()
            .id(gpui_kit::ElementId::NamedInteger(id.clone(), ix as u64))
            .test_support()
            .role(Role::ListItem)
            .min_h(px(36.))
            .px(px(16.))
            .py(px(8.))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(16.))
            .text_size(px(14.))
            .line_height(px(20.));
        if ix > 0 {
            item = item.border_t_1().border_color(stroke);
        }
        item = if label.is_empty() {
            item.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(theme::text_secondary(cx))
                    .child(value.clone()),
            )
        } else {
            let copyable = is_copyable_network_value(value.as_ref());
            let mut value_div = div().flex_1().min_w_0();
            if copyable {
                value_div = value_div.font_family(cx.theme().mono_font_family.clone());
            }
            let copy_el = copyable.then(|| {
                copy_button(
                    SharedString::from(format!("{id}-copy-{ix}")),
                    crate::i18n::t!("kit.copy_value"),
                    crate::i18n::t!("kit.log_copied"),
                    value.clone(),
                )
            });
            item.aria_label(SharedString::from(format!("{label}: {value}")))
                .items_center()
                .child(
                    div()
                        .w(px(160.))
                        .flex_shrink_0()
                        .text_color(theme::text_secondary(cx))
                        .child(label.clone()),
                )
                .child(value_div.child(value.clone()))
                .children(copy_el)
        };
        fields_list = fields_list.child(item);
    }
    let reveal_el = reveal.map(|(scroll, pending)| {
        canvas(
            |_, _, _| {},
            move |pane_bounds, _, window, _| {
                if !pending.replace(false) {
                    return;
                }
                let view_bounds = scroll.bounds();
                if view_bounds.size.height <= px(0.) {
                    return;
                }
                // Bring the details pane's header and leading fields into view
                // when it opens below the fold, without scrolling the table off
                // the top of the viewport.
                let target_bottom = pane_bounds.bottom().min(pane_bounds.top() + px(160.));
                let max_shift = (pane_bounds.top() - view_bounds.top()).max(px(0.));
                let shift = (target_bottom - view_bounds.bottom() + px(16.)).min(max_shift);
                if shift > px(0.) {
                    let current = scroll.offset();
                    let max_y = f32::from(scroll.max_offset().y).max(0.);
                    let next_y = (f32::from(current.y) - f32::from(shift)).clamp(-max_y, 0.);
                    if (next_y - f32::from(current.y)).abs() > 0.5 {
                        scroll.set_offset(point(current.x, px(next_y)));
                        window.refresh();
                    }
                }
            },
        )
        .absolute()
        .inset_0()
    });
    div()
        .id(id)
        .test_support()
        .relative()
        .w_full()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::card_stroke(cx))
        .bg(theme::card_fill(cx))
        .flex()
        .flex_col()
        .children(reveal_el)
        .child(header)
        .child(fields_list)
        .into_any_element()
}

/// Optional metadata for a live table with responsive columns and changing peers.
/// Stable column names keep sorting attached to the same field across resizes.
#[derive(PartialEq)]
pub(crate) struct Presentation {
    pub columns: Vec<&'static str>,
    pub rows: Vec<RowStyle>,
    pub movement: Move,
}

#[derive(PartialEq)]
pub(crate) struct RowStyle {
    /// Optional neutral tag rendered inside the first cell (e.g. own-node
    /// marker) instead of tinting the whole row.
    pub tag: Option<SharedString>,
    pub leaving: Option<Instant>,
    pub numeric: Vec<Option<u64>>,
}

pub(crate) type RowSelected = Rc<dyn Fn(usize, &mut App)>;

pub struct DataTable {
    on_select: Option<RowSelected>,
    id: &'static str,
    columns: Vec<Column>,
    rows: Vec<Row>,
    row_ids: Vec<SharedString>,
    added_at: HashMap<SharedString, Instant>,
    presentation: Option<Presentation>,
    order: Vec<usize>,
    sort: Option<(usize, bool)>,
    selected: Option<usize>,
    /// Tracks the last external `selected_id` applied from `LiveTable` so
    /// programmatic selection changes sync the table without re-opening a
    /// row the user manually collapsed or looping `on_select`.
    last_external_selection: Option<Option<SharedString>>,
    hovered: Option<usize>,
    list: ListState,
    /// The horizontal ScrollViewer around the header and body.
    columns_scroll: ScrollHandle,
    /// Optional ancestor page scroller used to reveal the details pane on selection.
    reveal_scroll: Option<ScrollHandle>,
    reveal_pending: Rc<Cell<bool>>,
    /// Increments only when visible row order or membership changes, so
    /// page transitions and scrolling never trigger row reposition slides.
    layout_generation: u64,
    /// The most the body may grow to; it is as tall as its rows up to this,
    /// and scrolls beyond it, like WinUI's TableView with a MaxHeight.
    height: Pixels,
}

impl DataTable {
    pub fn new(id: &'static str, columns: Vec<Column>, rows: Vec<Row>, height: Pixels) -> Self {
        Self {
            id,
            columns,
            order: (0..rows.len()).collect(),
            sort: None,
            selected: None,
            last_external_selection: None,
            on_select: None,
            hovered: None,
            // The body is as tall as the rows the list has laid out. On the
            // first frame the list lays out only as far as its overdraw, so
            // an overdraw of at least the height limit shows every row that
            // fits from the frame the table appears in.
            list: ListState::new(
                rows.len(),
                ListAlignment::Top,
                height.min(px(1000.)).max(MIN_OVERDRAW),
            )
            .measure_all(),
            columns_scroll: ScrollHandle::new(),
            reveal_scroll: None,
            reveal_pending: Rc::new(Cell::new(false)),
            rows,
            row_ids: vec![],
            added_at: HashMap::new(),
            presentation: None,
            layout_generation: 0,
            height,
        }
    }

    pub fn with_reveal_scroll(mut self, handle: ScrollHandle) -> Self {
        self.reveal_scroll = Some(handle);
        self
    }

    // Track insertion in the data set, independently of row virtualization.
    // The first snapshot and reduced-motion updates carry no arrival times.
    fn update_arrivals(&mut self, ids: &[SharedString], now: Instant, reduced: bool) {
        if self.presentation.is_none() || reduced {
            self.added_at.clear();
            return;
        }
        if ids == self.row_ids {
            return;
        }
        let previous: HashSet<_> = self.row_ids.iter().collect();
        self.added_at = ids
            .iter()
            .filter_map(|id| {
                let added_at = self
                    .added_at
                    .get(id)
                    .copied()
                    .or_else(|| (!previous.contains(id)).then_some(now))?;
                Some((id.clone(), added_at))
            })
            .collect();
    }

    fn sort_column(&mut self, col: usize) {
        let previous = self.order.clone();
        let descending = self.sort == Some((col, false));
        self.sort = Some((col, descending));
        self.apply_sort();
        if self.order != previous {
            self.layout_generation = self.layout_generation.wrapping_add(1);
        }
        self.list.remeasure();
        if let Some(pos) = self.order.iter().position(|ix| Some(*ix) == self.selected) {
            self.list.scroll_to_reveal_item(pos);
        }
    }

    fn apply_sort(&mut self) {
        let Some((col, descending)) = self.sort else {
            return;
        };
        self.order.sort_by(|&left, &right| {
            let number = |row: usize| {
                self.presentation
                    .as_ref()?
                    .rows
                    .get(row)?
                    .numeric
                    .get(col)?
                    .as_ref()
                    .copied()
            };
            let cmp = match (number(left), number(right)) {
                (Some(a), Some(b)) => a.cmp(&b),
                _ => self.rows[left]
                    .cells
                    .get(col)
                    .cmp(&self.rows[right].cells.get(col)),
            };
            if descending { cmp.reverse() } else { cmp }
        });
    }

    // A click may belong to a frame rendered before the latest host poll.
    fn current_row(&self, index: usize, key: Option<&SharedString>) -> Option<usize> {
        match key {
            Some(key) if self.row_ids.get(index) != Some(key) => {
                self.row_ids.iter().position(|current| current == key)
            }
            _ => (index < self.rows.len()).then_some(index),
        }
    }

    fn select_or_clear(&mut self, row: usize) {
        if self.selected == Some(row) {
            self.selected = None;
            self.reveal_pending.set(false);
        } else {
            self.selected = Some(row);
            self.reveal_pending.set(true);
        }
    }

    fn key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.order.is_empty() {
            return;
        }
        if ev.keystroke.key.as_str() == "escape" {
            if self.selected.take().is_some() {
                self.reveal_pending.set(false);
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        let last = self.order.len() - 1;
        let current = self
            .selected
            .and_then(|sel| self.order.iter().position(|&ix| ix == sel));
        let next = match (current, ev.keystroke.key.as_str()) {
            (None, "down" | "home" | "enter" | "space") => 0,
            (None, "up" | "end") => last,
            (Some(pos), "up") => pos.saturating_sub(1),
            (Some(pos), "down") => (pos + 1).min(last),
            (Some(_), "home") => 0,
            (Some(_), "end") => last,
            // Enter and Space select/open only; clearing is left to Escape or
            // the pane close button.
            (Some(pos), "enter" | "space") => pos,
            _ => return,
        };
        self.selected = Some(self.order[next]);
        if let Some(select) = &self.on_select {
            select(self.order[next], cx);
        }
        self.reveal_pending.set(true);
        self.list.scroll_to_reveal_item(next);
        cx.stop_propagation();
        cx.notify();
    }

    fn row(
        &self,
        row: usize,
        widths: &[Pixels],
        focus: &gpui_kit::FocusHandle,
        origin: &RepositionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let data = &self.rows[row];
        let selected = self.selected == Some(row);
        let style = self.presentation.as_ref().and_then(|p| p.rows.get(row));
        let key = self.row_ids.get(row).cloned();
        let tag = style.and_then(|r| r.tag.as_ref());
        let mut cells = div().flex().flex_row().items_center().min_h(ROW_MIN_HEIGHT);
        for (ix, width) in widths.iter().copied().enumerate() {
            let cell = div()
                .w(width)
                .min_h(ROW_MIN_HEIGHT)
                .flex_shrink_0()
                .px(CELL_PADDING_X)
                .py(CELL_PADDING_Y)
                .flex()
                .flex_row()
                .gap_2()
                .items_center();
            let col_slug = self
                .presentation
                .as_ref()
                .and_then(|p| p.columns.get(ix))
                .copied();
            let format = format_for_column(col_slug);
            let cell_id = col_slug
                .zip(key.as_ref())
                .map(|(column, key)| gpui_kit::ElementId::from(format!("{key}-{column}")))
                .unwrap_or_else(|| ("cell", ix).into());
            let value = data.cells.get(ix).cloned().unwrap_or_default();
            let cell_label = if ix == 0
                && let Some(tag) = tag
            {
                SharedString::from(format!("{value} ({tag})"))
            } else {
                value.clone()
            };
            let mono = cx.theme().mono_font_family.clone();
            let mut cell = cell
                .id(cell_id)
                .test_support()
                .role(Role::Cell)
                .aria_label(cell_label);
            cell = match format {
                ColumnFormat::Protocol => cell.child(
                    div()
                        .flex_shrink_0()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme::divider_stroke(cx))
                        .bg(theme::card_fill_secondary(cx))
                        .font_family(mono)
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(cx.theme().foreground)
                        .child(value.to_ascii_uppercase()),
                ),
                ColumnFormat::Endpoint => {
                    let (host, suffix) = split_endpoint(value.as_ref());
                    let host = SharedString::from(host.to_owned());
                    let suffix = SharedString::from(suffix.to_owned());
                    cell.tooltip(fluent_tooltip(value.clone()))
                        .tooltip_show_delay(TOOLTIP_SHOW_DELAY)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_row()
                                .items_baseline()
                                .font_family(mono)
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .child(div().min_w_0().truncate().child(host))
                                .children((!suffix.is_empty()).then(|| {
                                    div()
                                        .flex_shrink_0()
                                        .text_color(theme::text_secondary(cx))
                                        .child(suffix)
                                })),
                        )
                }
                ColumnFormat::Numeric => cell
                    .justify_end()
                    .child(div().min_w_0().truncate().font_family(mono).child(value)),
                ColumnFormat::Mono => {
                    cell.child(div().min_w_0().truncate().font_family(mono).child(value))
                }
                ColumnFormat::Status => {
                    let active = value.as_ref() == crate::i18n::t!("CC-ui.connected");
                    let badge_id = SharedString::from(format!(
                        "{}-status-{ix}",
                        key.as_deref().unwrap_or(self.id)
                    ));
                    cell.child(status_badge(
                        badge_id,
                        if active {
                            Status::Success
                        } else {
                            Status::Neutral
                        },
                        value,
                        cx,
                    ))
                }
                ColumnFormat::Plain => cell.child(div().min_w_0().truncate().child(value)),
            };
            if ix == 0
                && let Some(tag) = tag
            {
                cell = cell.child(
                    div()
                        .id(SharedString::from(format!(
                            "{}-tag",
                            key.as_deref().unwrap_or(self.id)
                        )))
                        .test_support()
                        .flex_shrink_0()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(theme::subtle_fill_secondary(cx))
                        .border_1()
                        .border_color(theme::divider_stroke(cx))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(theme::text_secondary(cx))
                        .child(tag.clone()),
                );
            }
            cells = cells.child(cell);
        }
        let handle = focus.clone();
        // WinUI TableView row states (TableView_themeresources.xaml:11-118):
        // rest transparent, hover/selected SubtleFillColorSecondary,
        // selected+hover and pressed SubtleFillColorTertiary; discrete (no
        // colour animation).
        let hovered = self.hovered == Some(row);
        let fill = match (selected, hovered) {
            (true, true) => theme::subtle_fill_tertiary(cx),
            (true, false) | (false, true) => theme::subtle_fill_secondary(cx),
            (false, false) => gpui_kit::transparent_black(),
        };
        let pressed = theme::subtle_fill_tertiary(cx);
        let mut row_bar = div()
            .id(SharedString::from(format!("{}-bar-{row}", self.id)))
            .relative()
            .w_full()
            .min_h(ROW_MIN_HEIGHT)
            .bg(fill)
            .active(move |s| s.bg(pressed))
            .child(cells);
        if selected {
            // `PART_SelectionIndicator` (TableView.xaml:561, margin :8):
            // 1 px accent outline, 4 px corners, inset 3,2.
            row_bar = row_bar.child(
                div()
                    .id(SharedString::from(format!("{}-selection", self.id)))
                    .test_support()
                    .absolute()
                    .top(px(2.))
                    .bottom(px(2.))
                    .left(px(3.))
                    .right(px(3.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(theme::accent_fill(theme::ControlState::Rest, cx)),
            );
        }
        let id = self
            .row_ids
            .get(row)
            .cloned()
            .map(gpui_kit::ElementId::from)
            .unwrap_or_else(|| (self.id, row).into());
        let click_key = key.clone();
        let hover_key = key.clone();
        let mut item = div()
            .id(id)
            .test_support()
            .role(Role::Row)
            .aria_selected(selected)
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let Some(row) = this.current_row(row, hover_key.as_ref()) else {
                    return;
                };
                if *hovered {
                    this.hovered = Some(row);
                } else if this.hovered == Some(row) {
                    this.hovered = None;
                }
                cx.notify();
            }))
            .border_b_1()
            .border_color(theme::divider_stroke(cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                let Some(row) = this.current_row(row, click_key.as_ref()) else {
                    return;
                };
                handle.focus(window, cx);
                this.select_or_clear(row);
                if let (Some(selected), Some(select)) = (this.selected, &this.on_select) {
                    select(selected, cx);
                }
                cx.notify();
            }))
            .child(row_bar);
        if !self.row_ids.is_empty() {
            item = item.aria_label(
                data.cells
                    .iter()
                    .enumerate()
                    .map(|(ix, s)| {
                        if ix == 0
                            && let Some(tag) = tag
                        {
                            format!("{s} ({tag})")
                        } else {
                            s.to_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" · "),
            );
        }
        if let (Some(key), Some(presentation), Some(style)) = (key, &self.presentation, style) {
            let item = item.into_any_element();
            if cx.reduce_motion() {
                return item;
            }
            let (item, added_at) = if let Some(left) = style.leaving {
                window.request_animation_frame();
                let age = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(left);
                let fading = div()
                    .opacity(theme_transition::leaving_opacity(age, DELETE_FADE).unwrap_or(0.))
                    .child(item);
                (fading.into_any_element(), None)
            } else {
                (item, self.added_at.get(&key).copied())
            };
            return theme_transition::reposition_row(
                key,
                presentation.movement,
                origin,
                self.layout_generation,
                item,
                added_at,
            );
        }
        item.into_any_element()
    }
}

/// A column of an [`element_table`]: a fixed `width`, or `None` to share
/// what the fixed columns leave.
pub(crate) struct ElementColumn {
    pub label: SharedString,
    pub width: Option<Pixels>,
}

/// A table whose cells are elements, such as a pick-one decision, for a
/// short list that needs no virtualization, sorting or row selection. It
/// draws like [`DataTable`] (the WinUI Community Toolkit DataGrid look:
/// a `TextFillColorSecondary` header row, 8 px cell insets and
/// `CardStrokeColorDefault` separators under each row) and sits in a
/// horizontal ScrollViewer once its column is narrower than `min_width`.
/// The frame is `id` with the Table role; `rows` are [`element_table_row`]s,
/// which the caller may wrap (to fade one out, say). Controls in the cells
/// keep their own Tab stops in reading order.
#[inline(never)]
pub(crate) fn element_table(
    id: &str,
    label: impl Into<SharedString>,
    columns: &[ElementColumn],
    min_width: Pixels,
    rows: Vec<AnyElement>,
    handle: &ScrollHandle,
    cx: &App,
) -> AnyElement {
    let mut header = table_header(SharedString::from(format!("{id}-header")), cx).min_w(min_width);
    for (ix, column) in columns.iter().enumerate() {
        header = header.child(element_cell(
            SharedString::from(format!("{id}-column-{ix}")),
            Role::ColumnHeader,
            column.width,
            column.label.clone().into_any_element(),
        ));
    }
    scroll_viewer_horizontal(
        id.to_owned(),
        handle,
        div().child(header).children(rows),
        cx,
    )
    .role(Role::Table)
    .aria_label(label)
    .rounded(px(4.))
    .border_1()
    .border_color(theme::divider_stroke(cx))
    .overflow_hidden()
    .into_any_element()
}

/// One row of an [`element_table`], `cells` in `columns` order.
#[inline(never)]
pub(crate) fn element_table_row(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<SharedString>,
    columns: &[ElementColumn],
    min_width: Pixels,
    cells: Vec<AnyElement>,
    cx: &App,
) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    div()
        .id(id)
        .test_support()
        .role(Role::Row)
        .aria_label(label)
        .min_w(min_width)
        .min_h(ROW_MIN_HEIGHT)
        .flex()
        .flex_row()
        .items_center()
        .border_b_1()
        .border_color(theme::divider_stroke(cx))
        .children(
            columns
                .iter()
                .zip(cells)
                .enumerate()
                .map(|(ix, (column, cell))| {
                    element_cell(("cell", ix), Role::Cell, column.width, cell)
                }),
        )
}

fn element_cell(
    id: impl Into<gpui_kit::ElementId>,
    role: Role,
    width: Option<Pixels>,
    content: AnyElement,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let cell = div()
        .id(id)
        .role(role)
        .px(CELL_PADDING_X)
        .py(CELL_PADDING_Y)
        .min_w_0()
        .child(content);
    match width {
        Some(width) => cell.w(width).flex_shrink_0(),
        None => cell.flex_1(),
    }
}

/// A polled table retains its sorting and selected row across data updates.
/// Each scope identifies a distinct data set, such as a network's routes.
#[derive(IntoElement)]
pub(crate) struct LiveTable {
    pub on_select: Option<RowSelected>,
    /// Optional stable row key controlled externally (e.g. syncing `NodeTable`
    /// with the lower `ConnectionsCard` peer `ComboBox`).
    pub selected_id: Option<SharedString>,
    pub id: &'static str,
    pub scope: SharedString,
    pub columns: Vec<Column>,
    pub rows: Vec<(SharedString, Row)>,
    pub height: Pixels,
    pub presentation: Presentation,
    pub reveal_scroll: Option<ScrollHandle>,
}

impl RenderOnce for LiveTable {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let presentation = Some(self.presentation);
        let table = window.use_keyed_state(format!("{}-{}", self.id, self.scope), cx, |_, _| {
            DataTable::new(self.id, vec![], vec![], self.height)
        });
        table.update(cx, |t, _| t.on_select = self.on_select);
        let reveal_scroll = self.reveal_scroll;
        let external_selection = self.selected_id;
        let (ids, rows): (Vec<_>, Vec<_>) = self.rows.into_iter().unzip();
        let old = table.read(cx);
        let reduced = cx.reduce_motion();
        let scroll_changed = old.reveal_scroll.is_some() != reveal_scroll.is_some();
        let external_changed = old.last_external_selection.as_ref() != Some(&external_selection);
        if scroll_changed
            || external_changed
            || (reduced && !old.added_at.is_empty())
            || old.rows != rows
            || old.row_ids != ids
            || old.columns != self.columns
            || old.presentation != presentation
            || old.height != self.height
        {
            table.update(cx, |t, cx| {
                t.reveal_scroll = reveal_scroll;
                let remap = |current: Option<usize>| {
                    current
                        .and_then(|i| t.row_ids.get(i))
                        .and_then(|id| ids.iter().position(|next| next == id))
                };
                let selected = remap(t.selected);
                let hovered = remap(t.hovered);
                t.selected = selected;
                t.hovered = hovered;
                let mut scroll_to_external = false;
                if external_changed {
                    if let Some(target) = &external_selection {
                        let next = ids.iter().position(|id| id == target);
                        if next != t.selected {
                            t.selected = next;
                            t.reveal_pending.set(false);
                            scroll_to_external = t.selected.is_some();
                        }
                    } else if let Some(Some(prev)) = &t.last_external_selection
                        && t.selected.and_then(|i| ids.get(i)) == Some(prev)
                    {
                        t.selected = None;
                        t.reveal_pending.set(false);
                    }
                    t.last_external_selection = Some(external_selection);
                }
                if let (Some(old), Some(next)) = (&t.presentation, &presentation) {
                    t.sort = t.sort.and_then(|(index, descending)| {
                        let key = old.columns.get(index)?;
                        next.columns
                            .iter()
                            .position(|c| c == key)
                            .map(|col| (col, descending))
                    });
                }
                let had_presentation = t.presentation.is_some();
                let previous_order: Vec<SharedString> = if had_presentation {
                    t.order
                        .iter()
                        .filter_map(|&i| t.row_ids.get(i).cloned())
                        .collect()
                } else {
                    Vec::new()
                };
                t.update_arrivals(&ids, cx.background_executor().now(), reduced);
                t.presentation = presentation;
                if t.rows.len() != rows.len() {
                    t.list.reset(rows.len());
                } else {
                    t.list.remeasure();
                }
                t.height = self.height;
                t.columns = self.columns;
                t.order = (0..rows.len()).collect();
                t.rows = rows;
                t.row_ids = ids;
                t.apply_sort();
                if scroll_to_external
                    && let Some(sel) = t.selected
                    && let Some(pos) = t.order.iter().position(|&ix| ix == sel)
                {
                    t.list.scroll_to_reveal_item(pos);
                }
                if had_presentation {
                    let next_order: Vec<&SharedString> =
                        t.order.iter().filter_map(|&i| t.row_ids.get(i)).collect();
                    if previous_order.len() != next_order.len()
                        || previous_order
                            .iter()
                            .zip(next_order)
                            .any(|(prev, next)| prev != next)
                    {
                        t.layout_generation = t.layout_generation.wrapping_add(1);
                    }
                }
                cx.notify();
            });
        }
        table
    }
}

/// Runs before GPUI's `list` listener in the reverse-paint Bubble phase so:
/// - `Ctrl+wheel` never moves the list vertically (horizontal viewer already
///   handled it in Capture);
/// - horizontal-dominant wheel events (including diagonal swipes where
///   `|delta.x| > |delta.y|`) scroll only the table's horizontal `ScrollViewer`
///   and never leak into `list`'s Y-only scroll handler.
fn table_list_wheel_guard(columns_scroll: ScrollHandle) -> impl IntoElement {
    use gpui_kit::{DispatchPhase, HitboxBehavior, ScrollEvent};
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
                    return;
                }
                if event.modifiers.control {
                    cx.stop_propagation();
                    return;
                }
                let delta = event.delta.pixel_delta(window.line_height());
                if delta.x != px(0.) && delta.x.abs() > delta.y.abs() {
                    let max_x = columns_scroll.max_offset().x;
                    if max_x > px(0.) {
                        let offset = columns_scroll.offset();
                        let next_x = (offset.x + delta.x).clamp(-max_x, px(0.));
                        if next_x != offset.x {
                            columns_scroll.set_offset(point(next_x, offset.y));
                            window.refresh();
                        }
                    }
                    cx.stop_propagation();
                }
            })
        },
    )
    .absolute()
    .inset_0()
}

#[derive(IntoElement)]
struct FlowRows {
    view: gpui_kit::Entity<DataTable>,
    widths: Vec<Pixels>,
    focus: gpui_kit::FocusHandle,
    origin: RepositionOrigin,
    count: usize,
}

impl RenderOnce for FlowRows {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut col = div().w_full().flex().flex_col();
        for pos in 0..self.count {
            let row_el = self.view.update(cx, |this, cx| {
                this.row(
                    this.order[pos],
                    &self.widths,
                    &self.focus,
                    &self.origin,
                    window,
                    cx,
                )
            });
            col = col.child(row_el);
        }
        col
    }
}

impl Render for DataTable {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.id;
        let mut header = table_header((gpui_kit::ElementId::from(id), "header"), cx);
        // Size the header and virtualized body from one set of widths. The
        // sorted header reserves the glyph even before the first click.
        let widths = self
            .columns
            .iter()
            .map(|col| {
                col.width
                    .max(padded_text_width(&col.label, window) + SORT_GLYPH + SORT_GAP)
            })
            .collect::<Vec<_>>();
        let total_width = widths
            .iter()
            .copied()
            .fold(px(0.), |sum, width| sum + width);
        for (ix, (col, &width)) in self.columns.iter().zip(&widths).enumerate() {
            let key = self
                .presentation
                .as_ref()
                .and_then(|p| p.columns.get(ix))
                .map(|slug| SharedString::from(format!("{id}-header-{slug}")))
                .unwrap_or_else(|| SharedString::from(format!("{id}-column-{ix}")));
            let sort_indicator = div()
                .size(SORT_GLYPH)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .children(self.sort.filter(|&(sort_col, _)| sort_col == ix).map(
                    |(_, descending)| {
                        let angle = if descending {
                            -std::f32::consts::FRAC_PI_2
                        } else {
                            std::f32::consts::FRAC_PI_2
                        };
                        gpui_kit::svg()
                            .path("fluent/arrow-left.svg")
                            .size(SORT_GLYPH)
                            .text_color(theme::text_secondary(cx))
                            .with_transformation(gpui_kit::Transformation::rotate(
                                gpui_kit::radians(angle),
                            ))
                    },
                ));
            let button = div()
                .id(key.clone())
                .test_support()
                .role(Role::ColumnHeader)
                .aria_label(col.label.clone())
                .flex()
                .flex_row()
                .items_center()
                .gap(SORT_GAP)
                .px(CELL_PADDING_X)
                .py(CELL_PADDING_Y)
                .min_h(ROW_MIN_HEIGHT)
                .w(width)
                .flex_shrink_0()
                .whitespace_nowrap()
                .child(div().flex_1().min_w_0().truncate().child(col.label.clone()))
                .child(sort_indicator)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sort_column(ix);
                    cx.notify();
                }));
            header = header.child(keyboard_focus_inset(key, move |f| {
                button.track_focus(f).into_any_element()
            }));
        }
        let view = cx.entity();
        let state = self.list.clone();
        let columns_scroll = self.columns_scroll.clone();
        let height = self.height;
        let flow_mode = height >= FLOW_HEIGHT;
        let origin = RepositionOrigin::new();
        let row_origin = origin.clone();
        let key_down = cx.listener(Self::key_down);
        let order_len = self.order.len();
        let body_focus = window
            .use_keyed_state(
                (gpui_kit::ElementId::from(id), "fluent-tab-focus"),
                cx,
                |_, cx| cx.focus_handle().tab_stop(true),
            )
            .read(cx)
            .clone();
        let body_focused = body_focus.is_focused(window);
        let mut body = div()
            .id(id)
            .test_support()
            .relative()
            .w_full()
            .min_w(total_width)
            .track_focus(&body_focus)
            .on_key_down(key_down)
            .child(origin.probe());
        if flow_mode {
            body = body.child(FlowRows {
                view,
                widths,
                focus: body_focus,
                origin: row_origin,
                count: order_len,
            });
        } else {
            let fence_state = state.clone();
            body = body
                .on_scroll(move |event, window, cx| {
                    if event.modifiers.control || fence_state.max_offset_for_scrollbar().y <= px(0.)
                    {
                        return;
                    }
                    let delta = event.delta.pixel_delta(window.line_height());
                    if delta.y != px(0.) && delta.y.abs() >= delta.x.abs() {
                        cx.stop_propagation();
                    }
                })
                .child(one_axis(
                    list(state, move |pos, window, cx| {
                        let row_origin = row_origin.clone();
                        view.update(cx, |this, cx| {
                            this.row(
                                this.order[pos],
                                &widths,
                                &body_focus,
                                &row_origin,
                                window,
                                cx,
                            )
                        })
                    })
                    .with_sizing_behavior(ListSizingBehavior::Infer)
                    .w_full()
                    .max_h(height),
                ))
                .child(table_list_wheel_guard(columns_scroll));
        }
        let table = div()
            .relative()
            .w_full()
            .child(
                scroll_viewer_horizontal(
                    format!("{id}-scroll"),
                    &self.columns_scroll,
                    div()
                        .child(header.rounded_t(px(4.)).min_w(total_width))
                        .child(body),
                    cx,
                )
                .role(Role::Table)
                .rounded(px(4.))
                .border_1()
                .border_color(theme::divider_stroke(cx)),
            )
            .children(focus_visual(body_focused, window, cx));
        let details = self.selected.and_then(|row| {
            let data = self.rows.get(row)?;
            if data.details.is_empty() {
                return None;
            }
            let details_id = self
                .row_ids
                .get(row)
                .map(|key| SharedString::from(format!("{key}-details")))
                .unwrap_or_else(|| SharedString::from(format!("{id}-{row}-details")));
            let title = data.cells.first().cloned().unwrap_or_default();
            let tag = self
                .presentation
                .as_ref()
                .and_then(|p| p.rows.get(row))
                .and_then(|s| s.tag.as_ref());
            let close_view = cx.entity().downgrade();
            let reveal = self
                .reveal_scroll
                .clone()
                .map(|scroll| (scroll, self.reveal_pending.clone()));
            Some(details_pane(
                details_id,
                title,
                tag,
                &data.details,
                reveal,
                move |_, cx| {
                    let _ = close_view.update(cx, |this, cx| {
                        this.selected = None;
                        this.reveal_pending.set(false);
                        cx.notify();
                    });
                },
                cx,
            ))
        });
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(table)
            .children(details)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext as _, TestAppContext, WindowOptions, test::TestWindowExt as _};
    use std::time::Duration;

    #[gpui_kit::test]
    fn table_view_selection_outline_and_row_metrics(cx: &mut TestAppContext) {
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| {
                    DataTable::new(
                        "tv2",
                        vec![
                            Column {
                                label: "Name".into(),
                                width: px(160.),
                            },
                            Column {
                                label: "IP".into(),
                                width: px(160.),
                            },
                        ],
                        vec![
                            Row {
                                cells: vec!["alpha".into(), "10.0.0.1".into()],
                                details: vec![],
                            },
                            Row {
                                cells: vec!["beta".into(), "10.0.0.2".into()],
                                details: vec![],
                            },
                        ],
                        px(120.),
                    )
                })
            })
        });
        let (handle, _) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            // WinUI TableView starts with no row selected (SelectedIndex -1).
            assert!(w.try_find("tv2-selection").is_none());
            // Tab to the table body (after the two column headers) and press Down.
            for _ in 0..8 {
                w.press("tab", cx);
                w.render_frame(cx);
                if w.find("tv2").focused() == Some(true) {
                    break;
                }
            }
            assert_eq!(w.find("tv2").focused(), Some(true));
            w.press("down", cx);
            w.render_frame(cx);
            let row0 = w.find(("tv2", 0usize)).bounds();
            let sel = w.find("tv2-selection").bounds();
            assert!(row0.size.height >= ROW_MIN_HEIGHT);
            assert_eq!(sel.left(), row0.left() + px(3.));
            assert_eq!(sel.right(), row0.right() - px(3.));
            assert_eq!(sel.top(), row0.top() + px(2.));
            // Row includes its 1 px bottom divider line.
            assert_eq!(sel.bottom(), row0.bottom() - px(3.));
            w.click(("tv2", 1usize), cx);
            w.render_frame(cx);
            let row1 = w.find(("tv2", 1usize)).bounds();
            let sel1 = w.find("tv2-selection").bounds();
            assert_eq!(sel1.top(), row1.top() + px(2.));
            // Sorting does not shift the header bounds because the 16 px sort
            // arrow slot is reserved on the trailing edge.
            let hdr_before = w.find("tv2-column-0").bounds();
            w.click("tv2-column-0", cx);
            w.render_frame(cx);
            assert_eq!(w.find("tv2-column-0").bounds(), hdr_before);
        })
        .unwrap();
    }

    fn sized_table(
        cx: &mut TestAppContext,
        id: &'static str,
        rows: usize,
        height: f32,
    ) -> gpui_kit::AnyWindowHandle {
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| {
                cx.new(move |_| {
                    DataTable::new(
                        id,
                        vec![Column {
                            label: "Name".into(),
                            width: px(160.),
                        }],
                        (0..rows)
                            .map(|ix| Row {
                                cells: vec![SharedString::from(format!("node-{ix}"))],
                                details: vec![],
                            })
                            .collect(),
                        px(height),
                    )
                })
            })
        });
        cx.foreground_executor().block_test(open).unwrap().0
    }

    /// Like WinUI's TableView, the body ends at its last row: the height a
    /// page passes is a limit, not a size, so no blank band follows the rows.
    #[gpui_kit::test]
    fn body_ends_at_the_last_row_below_its_height_limit(cx: &mut TestAppContext) {
        let handle = sized_table(cx, "tail", 4, 430.);
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let body = w.find("tail").bounds();
            let last = w.find(("tail", 3usize)).bounds();
            assert_eq!(body.bottom(), last.bottom());
            assert!(body.size.height < px(430.));
        })
        .unwrap();
    }

    /// A polled table gets its rows after it is created, as the nodes page
    /// does, and appears when its tab is opened. The very frame it appears in
    /// already shows every row, and the body ends at the last one.
    #[gpui_kit::test]
    fn live_table_body_ends_at_its_last_row(cx: &mut TestAppContext) {
        use crate::kit::layout::{ScrollSize, scroll_viewer_area};
        struct Page(ScrollHandle, bool);
        impl Render for Page {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                if !self.1 {
                    return div().id("tab-other").child("Overview").into_any_element();
                }
                let rows = (0..4usize)
                    .map(|ix| {
                        (
                            SharedString::from(format!("peer-{ix}")),
                            Row {
                                cells: vec![
                                    SharedString::from(format!("node-{ix}")),
                                    SharedString::from(format!("10.144.144.{}/24", ix + 2)),
                                ],
                                details: vec![],
                            },
                        )
                    })
                    .collect();
                let styles = (0..4usize)
                    .map(|ix| RowStyle {
                        tag: (ix == 0).then(|| SharedString::from("self")),
                        leaving: None,
                        numeric: vec![None, None],
                    })
                    .collect();
                let table = LiveTable {
                    on_select: None,
                    selected_id: None,
                    id: "live-tail",
                    scope: "room".into(),
                    columns: vec![
                        Column {
                            label: "Name".into(),
                            width: px(200.),
                        },
                        Column {
                            label: "Virtual IPv4".into(),
                            width: px(160.),
                        },
                    ],
                    rows,
                    height: px(430.),
                    presentation: Presentation {
                        columns: vec!["name", "ipv4"],
                        rows: styles,
                        movement: Move::reposition(0),
                    },
                    reveal_scroll: None,
                };
                scroll_viewer_area(
                    "tail-page",
                    ScrollSize::Full,
                    &self.0,
                    div()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .child(div().flex_shrink_0().child(table))
                        .child(div().flex_shrink_0().h(px(100.))),
                    cx,
                )
                .into_any_element()
            }
        }
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Page(ScrollHandle::new(), false))
            })
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, w, cx| w.render_frame(cx))
            .unwrap();
        cx.update(|cx| {
            view.update(cx, |page, cx| {
                page.1 = true;
                cx.notify();
            })
        });
        cx.update_window(handle, |_, w, cx| {
            for frame in 0..3 {
                w.render_frame(cx);
                let body = w.find("live-tail").bounds();
                let last = w.find("peer-3").bounds();
                assert_eq!(body.bottom(), last.bottom(), "frame {frame}");
            }
        })
        .unwrap();
    }

    /// More rows than fit: the body stops at the limit and scrolls.
    #[gpui_kit::test]
    fn body_stops_at_its_height_limit_when_rows_overflow(cx: &mut TestAppContext) {
        let handle = sized_table(cx, "full", 30, 120.);
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.find("full").bounds().size.height, px(120.));
        })
        .unwrap();
    }

    /// Selecting a row fills the separate details pane; reselecting the row or
    /// pressing Escape clears both the selection and the details pane.
    #[gpui_kit::test]
    fn details_pane_follows_selection_and_clears_on_reselect_or_escape(cx: &mut TestAppContext) {
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| {
                    DataTable::new(
                        "dt",
                        vec![
                            Column {
                                label: "Name".into(),
                                width: px(160.),
                            },
                            Column {
                                label: "IP".into(),
                                width: px(160.),
                            },
                        ],
                        vec![
                            Row {
                                cells: vec!["alpha".into(), "10.0.0.1".into()],
                                details: vec![("IP".into(), "10.0.0.1".into())],
                            },
                            Row {
                                cells: vec!["beta".into(), "10.0.0.2".into()],
                                details: vec![("IP".into(), "10.0.0.2".into())],
                            },
                        ],
                        px(100.),
                    )
                })
            })
        });
        let (handle, _) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("dt-selection").is_none());
            assert!(w.try_find("dt-0-details").is_none());
            w.click(("dt", 0usize), cx);
            w.render_frame(cx);
            assert!(w.find("dt-0-details").visible());
            assert!(w.find("dt-0-details").bounds().top() >= w.find("dt").bounds().bottom());
            // Selecting another row switches the pane.
            w.click(("dt", 1usize), cx);
            w.render_frame(cx);
            assert!(w.try_find("dt-0-details").is_none());
            assert!(w.find("dt-1-details").visible());
            // Reselecting clears both selection and pane.
            w.click(("dt", 1usize), cx);
            w.render_frame(cx);
            assert!(w.try_find("dt-selection").is_none());
            assert!(w.try_find("dt-1-details").is_none());
            // Enter and Space on a selected row keep the selection and pane open.
            w.click(("dt", 0usize), cx);
            w.render_frame(cx);
            assert!(w.find("dt-0-details").visible());
            w.press("enter", cx);
            w.render_frame(cx);
            assert!(w.find("dt-0-details").visible());
            w.press("space", cx);
            w.render_frame(cx);
            assert!(w.find("dt-0-details").visible());
            // Escape clears both selection and pane.
            w.press("escape", cx);
            w.render_frame(cx);
            assert!(w.try_find("dt-selection").is_none());
            assert!(w.try_find("dt-0-details").is_none());
            // Close button clears both too.
            w.click(("dt", 1usize), cx);
            w.render_frame(cx);
            assert!(w.find("dt-1-details").visible());
            w.click("dt-1-details-close", cx);
            w.render_frame(cx);
            assert!(w.try_find("dt-selection").is_none());
            assert!(w.try_find("dt-1-details").is_none());
        })
        .unwrap();
    }

    /// Selecting a row when the details pane opens below a short scroll
    /// viewport scrolls the ancestor scroller so the pane comes into view.
    #[gpui_kit::test]
    fn selecting_row_scrolls_details_pane_into_view(cx: &mut TestAppContext) {
        use crate::kit::layout::{ScrollSize, scroll_viewer_area};
        use gpui_kit::{Bounds, WindowBounds, size};

        struct ScrollHost {
            scroll: ScrollHandle,
            table: gpui_kit::Entity<DataTable>,
        }
        impl Render for ScrollHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                scroll_viewer_area(
                    "host-scroll",
                    ScrollSize::Full,
                    &self.scroll,
                    div().p_2().child(self.table.clone()),
                    cx,
                )
            }
        }

        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(480.), px(220.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    let scroll = ScrollHandle::new();
                    let table = cx.new(|_| {
                        DataTable::new(
                            "rev",
                            vec![Column {
                                label: "Name".into(),
                                width: px(200.),
                            }],
                            vec![Row {
                                cells: vec!["alpha".into()],
                                details: vec![
                                    ("IPv4".into(), "10.0.0.1".into()),
                                    ("IPv6".into(), "2001:db8::1".into()),
                                    ("Tunnel".into(), "udp".into()),
                                ],
                            }],
                            px(160.),
                        )
                        .with_reveal_scroll(scroll.clone())
                    });
                    cx.new(|_| ScrollHost { scroll, table })
                },
            )
        });
        let (handle, host) = cx.foreground_executor().block_test(open).unwrap();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.click(("rev", 0usize), cx);
            w.render_frame(cx);
            w.render_frame(cx);
            assert!(w.find("rev-0-details").visible());
        })
        .unwrap();
        let offset_y = host.read_with(cx, |h, _| h.scroll.offset().y);
        assert!(
            offset_y < px(0.),
            "expected ancestor scroller to scroll details pane into view, offset_y={offset_y:?}"
        );
    }

    #[test]
    fn arrivals_follow_inserted_ids_across_polls_and_reordering() {
        let mut table = DataTable::new("table", vec![], vec![], px(100.));
        let first = Instant::now();
        let later = first + Duration::from_secs(1);
        let mut snapshot = |ids: &[&'static str], at, reduced| {
            let ids: Vec<SharedString> = ids.iter().copied().map(Into::into).collect();
            table.update_arrivals(&ids, at, reduced);
            table.presentation.get_or_insert_with(|| Presentation {
                columns: vec![],
                rows: vec![],
                movement: Move::make_room(),
            });
            table.row_ids = ids;
            table.added_at.clone()
        };
        assert!(snapshot(&["a", "b"], first, false).is_empty());
        assert!(snapshot(&["b", "a"], first, false).is_empty());
        let inserted = HashMap::from([(SharedString::from("c"), first)]);
        assert_eq!(snapshot(&["c", "b", "a"], first, false), inserted);
        assert_eq!(snapshot(&["b", "a", "c"], later, false), inserted);
        assert!(snapshot(&["b"], later, false).is_empty());
        assert_eq!(
            snapshot(&["b", "c"], later, false).get(&SharedString::from("c")),
            Some(&later)
        );
        assert!(snapshot(&["b", "c", "d"], later, true).is_empty());
        assert!(snapshot(&["b", "c", "d"], later, false).is_empty());
        assert!(snapshot(&[], later, false).is_empty());
        assert_eq!(
            snapshot(&["a"], later, false).get(&SharedString::from("a")),
            Some(&later)
        );
    }

    #[gpui_kit::test]
    fn scrolling_and_reentering_page_start_no_row_reposition_animation(cx: &mut TestAppContext) {
        use crate::kit::{
            layout::{ScrollSize, scroll_viewer_area},
            page_transition::{PageTransition, page_frame},
        };
        use gpui_kit::{
            Bounds, InputEvent as _, Modifiers, MouseMoveEvent, ScrollDelta, ScrollEvent,
            WindowBounds, size,
        };

        struct TablePage {
            page: usize,
            scroll: ScrollHandle,
            rows: Vec<(SharedString, Row)>,
            styles: Vec<RowStyle>,
        }
        impl TablePage {
            fn new() -> Self {
                let mut rows = Vec::new();
                let mut styles = Vec::new();
                for ix in 0..8usize {
                    rows.push((
                        SharedString::from(format!("live-row-{ix}")),
                        Row {
                            cells: vec![
                                SharedString::from(format!("node-{ix:02}")),
                                SharedString::from(format!("10.0.0.{}", ix + 1)),
                                SharedString::from("UDP"),
                            ],
                            details: vec![],
                        },
                    ));
                    styles.push(RowStyle {
                        tag: None,
                        leaving: None,
                        numeric: vec![None, None, None],
                    });
                }
                Self {
                    page: 0,
                    scroll: ScrollHandle::new(),
                    rows,
                    styles,
                }
            }
        }
        impl Render for TablePage {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let entity = cx.entity();
                page_frame(
                    "test-table-page-frame",
                    self.page,
                    PageTransition::SlideFromRight,
                    false,
                    move |page, _, cx| {
                        if page != 0 {
                            return div()
                                .id("other-page")
                                .test_support()
                                .size_full()
                                .child("Other")
                                .into_any_element();
                        }
                        let this = entity.read(cx);
                        let rows = this
                            .rows
                            .iter()
                            .map(|(id, row)| {
                                (
                                    id.clone(),
                                    Row {
                                        cells: row.cells.clone(),
                                        details: row.details.clone(),
                                    },
                                )
                            })
                            .collect();
                        let styles = this
                            .styles
                            .iter()
                            .map(|s| RowStyle {
                                tag: s.tag.clone(),
                                leaving: s.leaving,
                                numeric: s.numeric.clone(),
                            })
                            .collect();
                        let table = LiveTable {
                            on_select: None,
                            selected_id: None,
                            id: "live-nodes",
                            scope: "room-a".into(),
                            columns: vec![
                                Column {
                                    label: "Name".into(),
                                    width: px(220.),
                                },
                                Column {
                                    label: "IP".into(),
                                    width: px(220.),
                                },
                                Column {
                                    label: "Protocol".into(),
                                    width: px(220.),
                                },
                            ],
                            rows,
                            height: px(160.),
                            presentation: Presentation {
                                columns: vec!["name", "ip", "protocol"],
                                rows: styles,
                                movement: Move::reposition(0),
                            },
                            reveal_scroll: None,
                        };
                        scroll_viewer_area(
                            "outer-page-scroll",
                            ScrollSize::Full,
                            &this.scroll,
                            div()
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(div().flex_shrink_0().child(table))
                                .child(div().flex_shrink_0().h(px(400.))),
                            cx,
                        )
                        .into_any_element()
                    },
                )
            }
        }

        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(false);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(480.), px(320.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| TablePage::new()),
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();

        let wheel = |w: &mut Window,
                     id: &'static str,
                     delta: gpui_kit::Point<f32>,
                     control: bool,
                     cx: &mut App| {
            let pos = w.find(id).bounds().center();
            let _ = w.dispatch_event(
                MouseMoveEvent {
                    position: pos,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            let _ = w.dispatch_event(
                ScrollEvent {
                    position: pos,
                    delta: ScrollDelta::Lines(delta),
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
        };

        // Initial settle.
        let (rest_gap_y, rest_row_pitch) = cx
            .update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                w.render_frame(cx);
                let hdr = w.find("live-nodes-header-name").bounds();
                let r0 = w.find("live-row-0").bounds();
                let r1 = w.find("live-row-1").bounds();
                assert!((r0.left() - hdr.left()).abs() < px(1.));
                (r0.top() - hdr.bottom(), r1.top() - r0.top())
            })
            .unwrap();

        // 1. Leave page -> re-enter via SlideFromRight: rows stay locked to header on every frame.
        cx.update(|cx| {
            view.update(cx, |v, cx| {
                v.page = 1;
                cx.notify();
            });
        });
        for _ in 0..10 {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            cx.update_window(handle, |_, w, cx| w.render_frame(cx))
                .unwrap();
        }
        cx.update(|cx| {
            view.update(cx, |v, cx| {
                v.page = 0;
                cx.notify();
            });
        });
        cx.update_window(handle, |_, w, cx| w.render_frame(cx))
            .unwrap();
        for step_ix in 1..=25 {
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
            cx.update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                if let (Some(hdr), Some(r0)) = (
                    w.try_find("live-nodes-header-name"),
                    w.try_find("live-row-0"),
                ) {
                    let dx = (r0.bounds().left() - hdr.bounds().left()).abs();
                    let dy = ((r0.bounds().top() - hdr.bounds().bottom()) - rest_gap_y).abs();
                    assert!(
                        dx < px(1.) && dy < px(1.),
                        "page re-entry frame {step_ix}: row drifted from header (dx={dx:?}, dy={dy:?})"
                    );
                }
            })
            .unwrap();
        }

        // 2. Outer page vertical wheel scroll: rows stay locked to header, no lag/slide.
        // Dispatch at the bottom of the outer scroller (below the 160 px table)
        // so the outer page scrolls rather than the inner table list.
        let hdr_top_before_outer = cx
            .update_window(handle, |_, w, _| {
                w.find("live-nodes-header-name").bounds().top()
            })
            .unwrap();
        cx.update_window(handle, |_, w, cx| {
            let bounds = w.find("outer-page-scroll").bounds();
            let pos = point(bounds.center().x, bounds.bottom() - px(12.));
            let _ = w.dispatch_event(
                MouseMoveEvent {
                    position: pos,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            let _ = w.dispatch_event(
                ScrollEvent {
                    position: pos,
                    delta: ScrollDelta::Lines(point(0., -3.)),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            w.render_frame(cx);
        })
        .unwrap();
        let hdr_top_after_outer = cx
            .update_window(handle, |_, w, _| {
                w.find("live-nodes-header-name").bounds().top()
            })
            .unwrap();
        assert!(
            hdr_top_after_outer < hdr_top_before_outer,
            "outer page scroll should move table upward: {hdr_top_before_outer:?} -> {hdr_top_after_outer:?}"
        );
        for step_ix in 1..=6 {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            cx.update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                let hdr = w.find("live-nodes-header-name").bounds();
                let r0 = w.find("live-row-0").bounds();
                let dy = ((r0.top() - hdr.bottom()) - rest_gap_y).abs();
                assert!(
                    dy < px(1.),
                    "outer page scroll frame {step_ix}: row drifted from header (dy={dy:?})"
                );
            })
            .unwrap();
        }
        // Scroll outer page back to top so the header stays in view for the next checks.
        cx.update(|cx| {
            view.read(cx).scroll.set_offset(point(px(0.), px(0.)));
        });
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.render_frame(cx);
        })
        .unwrap();

        // 3. Horizontal table Ctrl+wheel scroll: rows stay locked horizontally to header.
        let hdr_left_before_h = cx
            .update_window(handle, |_, w, _| {
                w.find("live-nodes-header-name").bounds().left()
            })
            .unwrap();
        cx.update_window(handle, |_, w, cx| {
            wheel(w, "live-nodes", point(0., -3.), true, cx);
        })
        .unwrap();
        let hdr_left_after_h = cx
            .update_window(handle, |_, w, _| {
                w.find("live-nodes-header-name").bounds().left()
            })
            .unwrap();
        assert!(
            hdr_left_after_h < hdr_left_before_h,
            "Ctrl+wheel should scroll table horizontally: {hdr_left_before_h:?} -> {hdr_left_after_h:?}"
        );
        for step_ix in 1..=6 {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            cx.update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                let hdr = w.find("live-nodes-header-name").bounds();
                let r0 = w.find("live-row-0").bounds();
                let dx = (r0.left() - hdr.left()).abs();
                assert!(
                    dx < px(1.),
                    "horizontal scroll frame {step_ix}: row drifted from header (dx={dx:?})"
                );
            })
            .unwrap();
        }
        // Scroll horizontally back to 0 so the first column header is clickable.
        cx.update_window(handle, |_, w, cx| {
            wheel(w, "live-nodes", point(0., 6.), true, cx);
        })
        .unwrap();

        // 4. Vertical table wheel scroll: rows settle immediately with no post-scroll drift.
        let (top_before_v, top_after_scroll) = cx
            .update_window(handle, |_, w, cx| {
                let before = w.find("live-row-2").bounds().top();
                wheel(w, "live-nodes", point(0., -2.), false, cx);
                (before, w.find("live-row-2").bounds().top())
            })
            .unwrap();
        assert!(
            top_after_scroll < top_before_v,
            "plain wheel on table should scroll vertically: {top_before_v:?} -> {top_after_scroll:?}"
        );
        for step_ix in 1..=6 {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            cx.update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                let cur = w.find("live-row-2").bounds().top();
                let dy = (cur - top_after_scroll).abs();
                assert!(
                    dy < px(1.),
                    "vertical table scroll frame {step_ix}: row drifted after scroll (dy={dy:?})"
                );
            })
            .unwrap();
        }
        // Scroll table back to top before testing a real structural sort.
        cx.update_window(handle, |_, w, cx| {
            wheel(w, "live-nodes", point(0., 4.), false, cx);
            w.render_frame(cx);
        })
        .unwrap();

        // 5. Real structural change (sorting reverse) DOES animate rows smoothly.
        let r2_before = cx
            .update_window(handle, |_, w, cx| {
                w.click("live-nodes-header-name", cx);
                w.render_frame(cx);
                let top = w.find("live-row-2").bounds().top();
                // Second click reverses order (row 2 moves from slot 2 to slot 5).
                w.click("live-nodes-header-name", cx);
                w.render_frame(cx);
                top
            })
            .unwrap();
        cx.executor().advance_clock(Duration::from_millis(60));
        cx.run_until_parked();
        let mid_sort = cx
            .update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                w.try_find("live-row-4").map(|n| n.bounds().top())
            })
            .unwrap();
        cx.executor().advance_clock(Duration::from_millis(450));
        cx.run_until_parked();
        let settled_sort = cx
            .update_window(handle, |_, w, cx| {
                w.render_frame(cx);
                w.find("live-row-4").bounds().top()
            })
            .unwrap();
        assert!(
            rest_row_pitch > px(20.),
            "sanity: row pitch={rest_row_pitch:?}"
        );
        // Row 4 moved upward from slot 4 to slot 3 on descending sort.
        if let Some(mid) = mid_sort {
            assert!(
                mid > settled_sort,
                "expected real sort to animate row-4 upward: mid={mid:?} settled={settled_sort:?} r2_before={r2_before:?}"
            );
        }
    }

    #[test]
    fn split_endpoint_preserves_port_for_ipv4_and_ipv6() {
        assert_eq!(
            split_endpoint("192.168.1.10:11010"),
            ("192.168.1.10", ":11010")
        );
        assert_eq!(
            split_endpoint("[240e:390:48a1:b2c0:94d2:31ff:fe44:8812]:11010"),
            ("[240e:390:48a1:b2c0:94d2:31ff:fe44:8812", "]:11010")
        );
        assert_eq!(split_endpoint("—"), ("—", ""));
        assert_eq!(split_endpoint("2001:db8::1"), ("2001:db8::1", ""));
        assert_eq!(split_endpoint("example.com:443"), ("example.com", ":443"));
    }

    #[gpui_kit::test]
    fn bounded_table_isolates_boundary_overflow_diagonal_and_ctrl_wheel(cx: &mut TestAppContext) {
        use crate::kit::layout::{ScrollSize, scroll_viewer_area};
        use gpui_kit::{
            Bounds, InputEvent as _, Modifiers, MouseMoveEvent, ScrollDelta, ScrollEvent,
            WindowBounds, size,
        };

        struct NestedTable {
            outer: ScrollHandle,
            row_count: usize,
        }

        impl Render for NestedTable {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let rows = (0..self.row_count)
                    .map(|i| {
                        (
                            SharedString::from(format!("b-row-{i}")),
                            Row {
                                cells: vec![
                                    format!("node-{i:02}").into(),
                                    format!("10.126.126.{i}").into(),
                                    "tcp".into(),
                                ],
                                details: vec![],
                            },
                        )
                    })
                    .collect();
                let styles = (0..self.row_count)
                    .map(|_| RowStyle {
                        tag: None,
                        leaving: None,
                        numeric: vec![None, None, None],
                    })
                    .collect();
                let table = LiveTable {
                    on_select: None,
                    selected_id: None,
                    id: "boundary-table",
                    scope: "room".into(),
                    columns: vec![
                        Column {
                            label: "Name".into(),
                            width: px(240.),
                        },
                        Column {
                            label: "IP".into(),
                            width: px(240.),
                        },
                        Column {
                            label: "Proto".into(),
                            width: px(240.),
                        },
                    ],
                    rows,
                    height: px(420.),
                    presentation: Presentation {
                        columns: vec!["name", "ip", "proto"],
                        rows: styles,
                        movement: Move::reposition(0),
                    },
                    reveal_scroll: None,
                };
                scroll_viewer_area(
                    "outer-table-page",
                    ScrollSize::Full,
                    &self.outer,
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_2()
                        .child(table)
                        .children((0..20).map(|_| div().flex_shrink_0().h(px(40.)).w_full())),
                    cx,
                )
            }
        }

        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(true);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(480.), px(540.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    cx.new(|_| NestedTable {
                        outer: ScrollHandle::new(),
                        // 13 rows × ~33px (32px min_h + 1px border) = 429px > 420px
                        row_count: 13,
                    })
                },
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();
        let dispatch_wheel = |w: &mut Window,
                              id: &'static str,
                              delta: gpui_kit::Point<gpui_kit::Pixels>,
                              control: bool,
                              cx: &mut App| {
            let pos = w.find(id).bounds().center();
            let _ = w.dispatch_event(
                MouseMoveEvent {
                    position: pos,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            let _ = w.dispatch_event(
                ScrollEvent {
                    position: pos,
                    delta: ScrollDelta::Pixels(delta),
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
        };

        // 1. Boundary 13-row overflow: plain vertical wheel scrolls ONLY inner table.
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let row0_before = w.find("b-row-0").bounds().top();
            let hdr_left_before = w.find("boundary-table-header-name").bounds().left();
            dispatch_wheel(w, "boundary-table", point(px(0.), px(-24.)), false, cx);
            let row0_after = w.find("b-row-0").bounds().top();
            let hdr_left_after = w.find("boundary-table-header-name").bounds().left();
            assert!(
                row0_after < row0_before,
                "13-row table should scroll vertically: {row0_before:?} -> {row0_after:?}"
            );
            assert_eq!(
                hdr_left_after, hdr_left_before,
                "plain vertical wheel must not scroll X"
            );
        })
        .unwrap();
        assert_eq!(
            view.read_with(cx, |v, _| v.outer.offset().y),
            px(0.),
            "outer page must not scroll when 13-row table actually overflows vertically"
        );

        // 2. Horizontal-dominant diagonal wheel: scrolls ONLY X, neither inner Y nor outer Y.
        cx.update_window(handle, |_, w, cx| {
            let row1_before = w.find("b-row-1").bounds().top();
            let hdr_left_before = w.find("boundary-table-header-name").bounds().left();
            dispatch_wheel(w, "boundary-table", point(px(-48.), px(-12.)), false, cx);
            let row1_after = w.find("b-row-1").bounds().top();
            let hdr_left_after = w.find("boundary-table-header-name").bounds().left();
            assert!(
                hdr_left_after < hdr_left_before,
                "diagonal X-dominant wheel should scroll horizontally: {hdr_left_before:?} -> {hdr_left_after:?}"
            );
            assert_eq!(
                row1_after, row1_before,
                "diagonal X-dominant wheel must not move inner list vertically"
            );
        })
        .unwrap();
        assert_eq!(
            view.read_with(cx, |v, _| v.outer.offset().y),
            px(0.),
            "diagonal X-dominant wheel must not move outer page"
        );

        // 3. Ctrl+wheel: scrolls ONLY X, never inner Y or outer Y.
        cx.update_window(handle, |_, w, cx| {
            let row1_before = w.find("b-row-1").bounds().top();
            let hdr_left_before = w.find("boundary-table-header-name").bounds().left();
            dispatch_wheel(w, "boundary-table", point(px(0.), px(-40.)), true, cx);
            let row1_after = w.find("b-row-1").bounds().top();
            let hdr_left_after = w.find("boundary-table-header-name").bounds().left();
            assert!(
                hdr_left_after < hdr_left_before,
                "Ctrl+wheel should scroll horizontally: {hdr_left_before:?} -> {hdr_left_after:?}"
            );
            assert_eq!(
                row1_after, row1_before,
                "Ctrl+wheel must not move inner list Y"
            );
        })
        .unwrap();
        assert_eq!(view.read_with(cx, |v, _| v.outer.offset().y), px(0.));

        // 4. Non-overflowing 4-row table: plain vertical wheel bubbles to outer page.
        view.update(cx, |v, cx| {
            v.row_count = 4;
            cx.notify();
        });
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            dispatch_wheel(w, "boundary-table", point(px(0.), px(-40.)), false, cx);
        })
        .unwrap();
        assert!(
            view.read_with(cx, |v, _| v.outer.offset().y) < px(0.),
            "outer page should scroll when table does not overflow vertically"
        );
    }

    #[gpui_kit::test]
    fn table_focus_rings_stay_unclipped_on_headers_and_body_across_scroll(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{Bounds, WindowBounds, WindowOptions, size, test::TestWindowExt as _};

        struct Host {
            narrow: gpui_kit::Entity<DataTable>,
            wide: gpui_kit::Entity<DataTable>,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .p(px(16.))
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .child(self.narrow.clone())
                    .child(self.wide.clone())
            }
        }

        let narrow_cols = vec![
            Column {
                label: "Name".into(),
                width: px(160.),
            },
            Column {
                label: "Status".into(),
                width: px(120.),
            },
        ];
        let wide_cols = vec![
            Column {
                label: "First".into(),
                width: px(180.),
            },
            Column {
                label: "Middle".into(),
                width: px(220.),
            },
            Column {
                label: "Extra".into(),
                width: px(220.),
            },
            Column {
                label: "Last".into(),
                width: px(180.),
            },
        ];
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            cx.set_reduce_motion(true);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(460.), px(520.)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    let narrow = cx.new(|_| {
                        DataTable::new(
                            "narrow-tbl",
                            narrow_cols,
                            vec![Row {
                                cells: vec!["alpha".into(), "up".into()],
                                details: vec![],
                            }],
                            px(120.),
                        )
                    });
                    let wide = cx.new(|_| {
                        DataTable::new(
                            "wide-tbl",
                            wide_cols,
                            vec![Row {
                                cells: vec!["a".into(), "b".into(), "c".into(), "d".into()],
                                details: vec![],
                            }],
                            px(120.),
                        )
                    });
                    cx.new(|_| Host { narrow, wide })
                },
            )
        });
        let (handle, view) = cx.foreground_executor().block_test(open).unwrap();

        let assert_inside = |label: &str, inner: Bounds<Pixels>, outer: Bounds<Pixels>| {
            assert!(
                inner.left() >= outer.left()
                    && inner.right() <= outer.right()
                    && inner.top() >= outer.top()
                    && inner.bottom() <= outer.bottom(),
                "{label}: focus ring {inner:?} exceeds container {outer:?}"
            );
        };
        let assert_outset_3px = |label: &str, ring: Bounds<Pixels>, frame: Bounds<Pixels>| {
            let eps = px(1.);
            assert!(
                (ring.left() - (frame.left() - px(3.))).abs() <= eps
                    && (ring.right() - (frame.right() + px(3.))).abs() <= eps
                    && (ring.top() - (frame.top() - px(3.))).abs() <= eps
                    && (ring.bottom() - (frame.bottom() + px(3.))).abs() <= eps,
                "{label}: body focus ring {ring:?} must frame viewport {frame:?} at -3px outset"
            );
        };

        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.render_frame(cx);
        })
        .unwrap();

        // Confirm narrow has no horizontal overflow and wide does overflow.
        let (narrow_max_x, wide_max_x) = view.read_with(cx, |h, cx| {
            (
                h.narrow.read(cx).columns_scroll.max_offset().x,
                h.wide.read(cx).columns_scroll.max_offset().x,
            )
        });
        assert_eq!(narrow_max_x, px(0.), "narrow table must not overflow X");
        assert!(
            wide_max_x > px(100.),
            "wide table must overflow X: {wide_max_x:?}"
        );

        // Tab through narrow table: header 0, header 1, body.
        cx.update_window(handle, |_, w, cx| {
            w.press("tab", cx);
            let ring = w.find("fluent-focus-visual").bounds();
            assert_inside(
                "narrow first header",
                ring,
                w.find("narrow-tbl-column-0").bounds(),
            );
            assert_inside(
                "narrow first header in scroll",
                ring,
                w.find("narrow-tbl-scroll").bounds(),
            );

            w.press("tab", cx);
            let ring = w.find("fluent-focus-visual").bounds();
            assert_inside(
                "narrow last header",
                ring,
                w.find("narrow-tbl-column-1").bounds(),
            );
            assert_inside(
                "narrow last header in scroll",
                ring,
                w.find("narrow-tbl-scroll").bounds(),
            );

            w.press("tab", cx);
            let ring = w.find("fluent-focus-visual").bounds();
            assert_outset_3px("narrow body", ring, w.find("narrow-tbl-scroll").bounds());

            // Next Tab enters wide table's first header (at scroll x = 0).
            w.press("tab", cx);
            let ring = w.find("fluent-focus-visual").bounds();
            assert_inside(
                "wide first header",
                ring,
                w.find("wide-tbl-column-0").bounds(),
            );
            assert_inside(
                "wide first header in scroll",
                ring,
                w.find("wide-tbl-scroll").bounds(),
            );

            // Advance 3 Tabs to wide table's last header and scroll right end into view.
            w.press("tab", cx);
            w.press("tab", cx);
            w.press("tab", cx);
        })
        .unwrap();

        view.update(cx, |h, cx| {
            h.wide.update(cx, |t, _| {
                t.columns_scroll.set_offset(point(-wide_max_x, px(0.)));
            });
            cx.notify();
        });
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            let ring = w.find("fluent-focus-visual").bounds();
            assert_inside(
                "wide last header",
                ring,
                w.find("wide-tbl-column-3").bounds(),
            );
            assert_inside(
                "wide last header in scroll",
                ring,
                w.find("wide-tbl-scroll").bounds(),
            );
        })
        .unwrap();

        // Scroll horizontally to the middle, then Tab into wide table's body:
        // its focus ring must stay pinned to the outer viewport frame (not scrolled off-screen).
        view.update(cx, |h, cx| {
            h.wide.update(cx, |t, _| {
                t.columns_scroll.set_offset(point(-wide_max_x / 2., px(0.)));
            });
            cx.notify();
        });
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            w.press("tab", cx);
            let ring = w.find("fluent-focus-visual").bounds();
            assert_outset_3px(
                "wide scrolled body",
                ring,
                w.find("wide-tbl-scroll").bounds(),
            );
        })
        .unwrap();
    }
}
