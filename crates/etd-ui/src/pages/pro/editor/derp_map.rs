//! One-shot DERP map preview. Closing the editor drops the pending reply.
use super::{can_edit, endpoint_row};
use crate::{
    i18n::t,
    kit::{
        code_box::{TextStyle, code_box},
        progress::loading_state,
        ui::{BtnStyle, FluentInfoBar, InfoSeverity, action_button},
    },
    shell::MainView,
};
use etd_app::{
    UserCommand,
    simple::derp_map::{self, Error, Import},
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, IntoElement as _, ParentElement as _,
    Styled as _, Task,
    component::{Size, button::ButtonVariant, input::TextareaState},
    div,
};

pub(super) struct Panel {
    source: Entity<TextareaState>,
    task: Option<Task<()>>,
    result: Option<Result<Vec<String>, Error>>,
}

fn message(error: Error) -> &'static str {
    match error {
        Error::Source => t!("UI3-editor.map_source"),
        Error::Download => t!("UI3-editor.map_download"),
        Error::Timeout => t!("UI3-editor.map_timeout"),
        Error::Size => t!("UI3-editor.map_size"),
        Error::Invalid => t!("UI3-editor.map_invalid"),
        Error::NoNodes => t!("UI3-editor.map_empty"),
        Error::TooMany => t!("UI3-editor.map_limit"),
    }
}

fn preview(view: &mut MainView, cx: &mut Context<MainView>) {
    if !can_edit(view, cx) {
        return;
    }
    let Some(panel) = &mut view.editor.derp_map else {
        return;
    };
    if panel.task.is_some() {
        return;
    }
    let (request, reply) = Import::new(panel.source.read(cx).value().to_string());
    panel.result = None;
    if !view
        .controller
        .try_send_command(UserCommand::ImportDerpMap(request))
    {
        panel.result = Some(Err(Error::Download));
    } else {
        panel.task = Some(cx.spawn(async move |this, cx| {
            let result = reply.recv().await.unwrap_or(Err(Error::Download));
            let _ = this.update(cx, |view, cx| {
                if let Some(panel) = &mut view.editor.derp_map {
                    panel.result = Some(result);
                    panel.task = None;
                    cx.notify();
                }
            });
        }));
    }
    cx.notify();
}

fn additions(view: &MainView, peers: &[String], cx: &gpui_kit::App) -> Result<Vec<String>, Error> {
    let current: Vec<_> = view
        .editor
        .peers
        .iter()
        .map(|row| row.value.read(cx).value())
        .collect();
    derp_map::additions(current.iter().map(|s| s.as_ref()), peers)
}

pub(super) fn render(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let secondary = || BtnStyle::new(ButtonVariant::Secondary, Size::Small);
    let Some(panel) = &view.editor.derp_map else {
        return action_button(
            "derp-map-open",
            t!("UI3-editor.map_open"),
            secondary(),
            cx.listener(|view, _, window, cx| {
                if can_edit(view, cx) {
                    view.editor.derp_map = Some(Panel {
                        source: cx.new(|cx| TextareaState::new(window, cx).rows(4)),
                        task: None,
                        result: None,
                    });
                    cx.notify();
                }
            }),
        )
        .into_any_element();
    };
    let mut content = div().flex().flex_col().gap_2();
    match &panel.result {
        Some(Ok(peers)) => match additions(view, peers, cx) {
            Ok(new) => {
                content = content.child(t!("UI3-editor.map_count", count = new.len()));
                for peer in new.iter().take(3) {
                    content = content.child(peer.clone());
                }
                content = content.child(action_button(
                    "derp-map-add",
                    t!("UI3-editor.map_add"),
                    BtnStyle::new(ButtonVariant::Primary, Size::Small).disabled(new.is_empty()),
                    cx.listener(|view, _, window, cx| {
                        if !can_edit(view, cx) {
                            return;
                        }
                        let Some(Ok(peers)) = view
                            .editor
                            .derp_map
                            .as_ref()
                            .and_then(|panel| panel.result.as_ref())
                        else {
                            return;
                        };
                        if let Ok(new) = additions(view, peers, cx) {
                            for peer in new {
                                view.editor
                                    .peers
                                    .push(endpoint_row(&peer, false, true, window, cx));
                            }
                            view.editor.derp_map = None;
                        }
                        cx.notify();
                    }),
                ));
            }
            Err(error) => {
                content = content.child(
                    FluentInfoBar::new("derp-map-error", InfoSeverity::Error, message(error))
                        .render(cx),
                )
            }
        },
        _ => {
            if let Some(Err(error)) = panel.result {
                content = content.child(
                    FluentInfoBar::new("derp-map-error", InfoSeverity::Error, message(error))
                        .render(cx),
                );
            }
            if panel.task.is_some() {
                content = content.child(loading_state(
                    "derp-map-loading",
                    t!("UI3-editor.map_loading"),
                    cx,
                ));
            } else {
                content = content
                    .child(t!("UI3-editor.map_source"))
                    .child(code_box(
                        "derp-map-source",
                        t!("UI3-editor.map_source"),
                        &panel.source,
                        TextStyle::Code,
                        cx,
                    ))
                    .child(action_button(
                        "derp-map-preview",
                        t!("UI3-editor.map_preview"),
                        secondary(),
                        cx.listener(|view, _, _, cx| preview(view, cx)),
                    ));
            }
        }
    }
    content
        .child(action_button(
            "derp-map-close",
            t!("UI3-editor.map_close"),
            secondary(),
            cx.listener(|view, _, _, cx| {
                view.editor.derp_map = None;
                cx.notify();
            }),
        ))
        .into_any_element()
}
