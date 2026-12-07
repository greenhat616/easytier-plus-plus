//! Joining or creating a room edits only the in-memory form. Connecting is
//! always a separate, explicit action after the player reviews the fields.
use std::rc::Rc;

use crate::{
    i18n::t,
    kit::{
        navigation::selector_bar,
        ui::{BtnStyle, action_button},
    },
    shell::MainView,
};
use etd_app::simple::vm::SimpleAction;
use gpui_kit::{
    AnyElement, Context,
    component::{Size, button::ButtonVariant},
};

fn editable(view: &MainView, cx: &gpui_kit::App) -> bool {
    view.controller.model.read(cx).simple_vm().action == SimpleAction::Connect
}

/// The Join / Create [`selector_bar`] above the room form.
pub(crate) fn render(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let creating = view.simple_form.creating;
    let entity = cx.entity().downgrade();
    selector_bar(
        "simple-room-tabs",
        &[t!("UI2-lobby.join_tab"), t!("UI2-lobby.create_tab")],
        usize::from(creating),
        Rc::new(move |index, window, cx| {
            let _ = entity.update(cx, |view, cx| {
                if editable(view, cx) {
                    view.simple_form.set_creating(index == 1, window, cx);
                    cx.notify();
                }
            });
        }),
        cx,
    )
}

/// The secondary action for the Join (`creating == false`) or Create
/// (`creating == true`) tab, rendered inside the lobby's sliding tab frame.
pub(crate) fn action(view: &MainView, creating: bool, cx: &mut Context<MainView>) -> AnyElement {
    let disabled = !editable(view, cx);
    let label = if creating {
        t!("UI2-lobby.regenerate")
    } else {
        t!("UI2-lobby.paste_invite")
    };
    action_button(
        if creating {
            "simple-generate-room"
        } else {
            "simple-paste-invite"
        },
        label,
        BtnStyle::new(ButtonVariant::Default, Size::Small)
            .outline()
            .disabled(disabled),
        cx.listener(move |view, _, window, cx| {
            if view.simple_form.creating != creating || !editable(view, cx) {
                return;
            }
            if creating {
                view.simple_form.regenerate(window, cx);
            } else {
                view.simple_form.paste_invitation(window, cx);
            }
            cx.notify();
        }),
    )
}
