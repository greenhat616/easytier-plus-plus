//! Read-only label/value pairs and overview statistics.
use crate::theme;
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    component::{ActiveTheme as _, StyledExt as _},
    div, px,
};

/// Compact Windows 11 Settings property list: fixed-width label column
/// (`168px`, wrapping cleanly on narrow widths) beside the value column,
/// without per-row horizontal grid lines.
pub fn description_list(
    id: &'static str,
    fields: impl IntoIterator<Item = (SharedString, SharedString)>,
    cx: &App,
) -> AnyElement {
    let mut list = div()
        .id(id)
        .test_support()
        .role(Role::List)
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.));
    for (ix, (label, value)) in fields.into_iter().enumerate() {
        list = list.child(
            div()
                .id((id, ix))
                .role(Role::ListItem)
                .w_full()
                .min_w_0()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .gap_x(px(16.))
                .gap_y(px(2.))
                .py(px(3.))
                .text_size(px(14.))
                .line_height(px(20.))
                .child(
                    div()
                        .id(("field-label", ix))
                        .test_support()
                        .w(px(168.))
                        .flex_shrink_0()
                        .text_color(theme::text_secondary(cx))
                        .child(label),
                )
                .child(div().flex_1().min_w(px(140.)).child(value)),
        );
    }
    list.into_any_element()
}

/// One row of a [`property_list`], optionally rendered in monospace for
/// network addresses, listeners, or identifiers.
pub(crate) struct PropertyRow {
    pub label: SharedString,
    pub value: SharedString,
    pub mono: bool,
}

/// A compact Windows 11 Settings property list with per-row monospace control.
pub(crate) fn property_list(
    id: &'static str,
    fields: impl IntoIterator<Item = PropertyRow>,
    cx: &App,
) -> AnyElement {
    let mono = cx.theme().mono_font_family.clone();
    let mut list = div()
        .id(id)
        .test_support()
        .role(Role::List)
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.));
    for (ix, row) in fields.into_iter().enumerate() {
        let mut value_el = div().flex_1().min_w(px(140.));
        if row.mono {
            value_el = value_el.font_family(mono.clone());
        }
        list = list.child(
            div()
                .id((id, ix))
                .role(Role::ListItem)
                .w_full()
                .min_w_0()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .gap_x(px(16.))
                .gap_y(px(2.))
                .py(px(3.))
                .text_size(px(14.))
                .line_height(px(20.))
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-label-{ix}")))
                        .test_support()
                        .w(px(168.))
                        .flex_shrink_0()
                        .text_color(theme::text_secondary(cx))
                        .child(row.label),
                )
                .child(value_el.child(row.value)),
        );
    }
    list.into_any_element()
}

pub fn stat_card(
    id: &'static str,
    label: SharedString,
    value: SharedString,
    cx: &App,
) -> AnyElement {
    stat_card_with_note(id, label, value, None, cx)
}

pub(crate) fn stat_card_with_note(
    id: &'static str,
    label: SharedString,
    value: SharedString,
    note: Option<SharedString>,
    cx: &App,
) -> AnyElement {
    let summary = match &note {
        Some(note) => format!("{label} · {value} · {note}"),
        None => format!("{label} · {value}"),
    };
    let content = div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_size(px(28.)).font_semibold().child(value))
        .children(note.map(|note| {
            div()
                .text_xs()
                .text_color(theme::text_secondary(cx))
                .child(note)
        }));
    stat_card_content(id, label, summary, content, cx)
}

pub(crate) fn stat_card_content(
    id: &'static str,
    label: SharedString,
    summary: String,
    content: impl IntoElement,
    cx: &App,
) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .aria_label(summary)
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(px(140.))
        .min_w_0()
        .max_w_full()
        .flex()
        .flex_col()
        .gap_1()
        .p_4()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::card_stroke(cx))
        .bg(theme::card_fill(cx))
        .child(
            div()
                .text_sm()
                .text_color(theme::text_secondary(cx))
                .child(label),
        )
        .child(content)
        .into_any_element()
}
