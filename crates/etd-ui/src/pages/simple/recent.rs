//! Recent rooms contain names only. Choosing one fills the form; it never
//! launches a host or reuses a password left in the previous room's input.
use crate::{
    i18n::t,
    kit::{
        connected::{ConnectedConfig, connected, prepare},
        list::{InvokeItem, invoke_list},
    },
    shell::MainView,
};
use etd_app::simple::vm::SimpleAction;
use gpui_kit::{
    AnyElement, Context, IntoElement as _, ParentElement as _, SharedString, Styled as _,
    component::ActiveTheme as _, div, px,
};
use std::rc::Rc;

pub(super) fn key(index: usize) -> SharedString {
    format!("simple-recent-label-{index}").into()
}

pub(crate) fn render(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let model = view.controller.model.read(cx);
    if model.recent_rooms.is_empty()
        || view.simple_form.creating
        || model.simple_vm().action != SimpleAction::Connect
    {
        return div().into_any_element();
    }
    let mut rows = Vec::new();
    let weak = cx.entity().downgrade();
    for (index, name) in model.recent_rooms.iter().enumerate() {
        if view.simple_form.recent_index == Some(index)
            && view.simple_form.room.read(cx).value().as_ref() == name
        {
            continue;
        }
        let name = name.clone();
        let visual = name.clone();
        let label = connected(key(index), move |_, _| {
            div().text_sm().child(visual.clone()).into_any_element()
        });
        let weak = weak.clone();
        let chosen = name.clone();
        rows.push(InvokeItem {
            id: SharedString::from(format!("simple-recent-{index}")).into(),
            label: name.into(),
            content: div().w_full().h(px(20.)).child(label).into_any_element(),
            on_invoke: Rc::new(move |window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    let model = view.controller.model.read(cx);
                    if model.simple_vm().action != SimpleAction::Connect
                        || model.recent_rooms.get(index) != Some(&chosen)
                    {
                        return;
                    }
                    prepare(key(index), ConnectedConfig::Direct, cx);
                    view.simple_form.select_recent(index, &chosen, window, cx);
                    cx.notify();
                });
            }),
        });
    }
    if rows.is_empty() {
        return div().into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t!("UI2-lobby.recent_rooms")),
        )
        .child(invoke_list(
            "simple-recent",
            t!("UI2-lobby.recent_rooms"),
            rows,
        ))
        .into_any_element()
}
