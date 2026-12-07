//! The 3-group, 9-option "More options" expander for Simple mode (doc#74).
use std::rc::Rc;

use etd_app::simple::{
    address::{AddressMode, DEFAULT_SUBNET},
    options::{DataCompression, DirectProtocol, SimplePort, TcpAcceleration},
};
use gpui_kit::{
    AnyElement, App, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    component::{ActiveTheme as _, Size, button::ButtonVariant},
    div, px,
};

use crate::{
    i18n::t,
    kit::{
        controls::{
            Segment, combo_box, combo_box_disabled, fluent_radio_group, segmented_control,
            settings_expander, settings_expander_item,
        },
        field::{FieldState, number_field},
        ui::{BtnStyle, action_button, settings_card_switch},
    },
    shell::MainView,
    theme,
};

use super::{OpenCombo, RoomForm, address};

/// Build the collapsed header summary line ("Default · Automatic IP" or
/// "N changed: ...").
pub(super) fn header_summary(form: &RoomForm, cx: &App) -> SharedString {
    let mut changes: Vec<String> = Vec::new();
    match form.current_port_for_summary(cx) {
        SimplePort::Auto => {}
        SimplePort::Fixed(port) => {
            changes.push(t!("UI2-lobby.summary_fixed_port", port = port));
        }
        SimplePort::None => changes.push(t!("UI2-lobby.summary_no_listener").to_owned()),
        SimplePort::Pro => changes.push(t!("UI2-lobby.summary_pro_port").to_owned()),
    }
    if form.disable_p2p {
        changes.push(t!("UI2-lobby.relay_only").to_owned());
    }
    match form.direct_protocol {
        DirectProtocol::Tcp => {}
        DirectProtocol::Udp => changes.push(t!("UI2-lobby.summary_udp_direct").to_owned()),
        DirectProtocol::Pro => changes.push(t!("UI2-lobby.summary_pro_protocol").to_owned()),
    }
    if form.latency_first {
        changes.push(t!("UI2-lobby.latency_first").to_owned());
    }
    match form.tcp_acceleration {
        TcpAcceleration::Kcp => {}
        TcpAcceleration::Quic => changes.push(t!("UI2-lobby.summary_quic_accel").to_owned()),
        TcpAcceleration::Off => changes.push(t!("UI2-lobby.summary_no_accel").to_owned()),
        TcpAcceleration::Pro => changes.push(t!("UI2-lobby.summary_pro_accel").to_owned()),
    }
    match form.compression {
        DataCompression::None => {}
        DataCompression::Zstd => changes.push(t!("UI2-lobby.summary_zstd").to_owned()),
        DataCompression::Pro => changes.push(t!("UI2-lobby.summary_pro_compression").to_owned()),
    }
    match form.address.mode() {
        AddressMode::Automatic => {
            let subnet = form.address.subnet_text(cx);
            if subnet.trim() != DEFAULT_SUBNET && !subnet.trim().is_empty() {
                changes.push(subnet.trim().to_owned());
            }
        }
        AddressMode::Fixed => changes.push(t!("UI2-lobby.ip_fixed").to_owned()),
        AddressMode::Disabled => changes.push(t!("UI2-lobby.ip_disabled").to_owned()),
    }
    if form.private_mode {
        changes.push(t!("UI3-editor.private_mode").to_owned());
    }
    if form.supports_broadcast_relay && !form.enable_udp_broadcast_relay {
        changes.push(t!("UI2-lobby.summary_broadcast_off").to_owned());
    }
    if changes.is_empty() {
        SharedString::from(t!("UI2-lobby.options_default"))
    } else {
        let count = changes.len();
        let summary = changes.join(" · ");
        SharedString::from(t!(
            "UI2-lobby.options_changed",
            count = count,
            summary = summary
        ))
    }
}

/// True when any simple-editable option differs from its default (Pro-classified
/// options are never reset here).
fn has_editable_changes(form: &RoomForm, cx: &App) -> bool {
    let port_changed = match form.port_mode {
        SimplePort::Auto | SimplePort::Pro => false,
        SimplePort::Fixed(_) | SimplePort::None => true,
    };
    let protocol_changed = form.direct_protocol == DirectProtocol::Udp;
    let accel_changed = matches!(
        form.tcp_acceleration,
        TcpAcceleration::Quic | TcpAcceleration::Off
    );
    let compression_changed = form.compression == DataCompression::Zstd;
    let address_changed = match form.address.mode() {
        AddressMode::Disabled => false,
        AddressMode::Fixed => true,
        AddressMode::Automatic => form.address.subnet_text(cx).trim() != DEFAULT_SUBNET,
    };
    port_changed
        || form.disable_p2p
        || protocol_changed
        || form.latency_first
        || accel_changed
        || compression_changed
        || address_changed
        || form.private_mode
        || (form.supports_broadcast_relay && !form.enable_udp_broadcast_relay)
}

/// Section subheading inside the expander, matching `settings_section` typography.
fn group_heading(id: &'static str, title: &'static str, cx: &App) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Heading)
        .aria_label(title)
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().foreground)
        .child(title)
        .into_any_element()
}

struct SwitchSpec {
    id: &'static str,
    row: &'static str,
    label: SharedString,
    hint: &'static str,
    checked: bool,
    disabled: bool,
}

fn switch_row(
    spec: SwitchSpec,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    settings_expander_item(
        spec.row,
        spec.label.clone(),
        Some(spec.hint),
        Some(settings_card_switch(
            spec.id,
            spec.label,
            spec.checked,
            spec.disabled,
            on_change,
        )),
        cx,
    )
}

#[inline(never)]
fn local_port_row(form: &RoomForm, disabled: bool, cx: &mut Context<MainView>) -> AnyElement {
    if form.port_mode.is_pro() {
        return div()
            .flex()
            .flex_col()
            .gap_2()
            .child(settings_expander_item(
                "simple-local-port-row",
                t!("UI2-lobby.local_port"),
                Some(t!("UI2-lobby.local_port_hint")),
                None,
                cx,
            ))
            .child(combo_box_disabled(
                "simple-port-pro",
                None,
                SharedString::from(t!("UI2-lobby.pro_unchanged")),
                220.,
                cx,
            ))
            .into_any_element();
    }
    let labels = [
        t!("UI2-lobby.port_auto"),
        t!("UI2-lobby.port_fixed"),
        t!("UI2-lobby.port_none"),
    ];
    let selected = match form.port_mode {
        SimplePort::Auto => 0,
        SimplePort::Fixed(_) => 1,
        SimplePort::None => 2,
        SimplePort::Pro => 0,
    };
    let port_error = matches!(form.port_mode, SimplePort::Fixed(_))
        && SimplePort::parse_fixed_port(&form.fixed_port.read(cx).value()).is_none();
    let number_status = if disabled {
        FieldState::ReadOnly
    } else if port_error {
        FieldState::Invalid(t!("UI2-lobby.invalid_port").into())
    } else {
        FieldState::Editable
    };
    let fixed_input = matches!(form.port_mode, SimplePort::Fixed(_)).then(|| {
        let field = number_field(
            "simple-fixed-port",
            t!("UI2-lobby.port_number"),
            None,
            &form.fixed_port,
            number_status,
            (1.0, 65535.0),
            cx,
        );
        if port_error {
            div()
                .id("simple-port-validation")
                .test_support()
                .child(field)
                .into_any_element()
        } else {
            field
        }
    });
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(settings_expander_item(
            "simple-local-port-row",
            t!("UI2-lobby.local_port"),
            Some(t!("UI2-lobby.local_port_hint")),
            None,
            cx,
        ))
        .child(fluent_radio_group(
            "simple-port-mode",
            "",
            &labels,
            selected,
            disabled,
            cx.listener(|view, index, window, cx| {
                view.simple_form.select_port_mode(*index, window, cx);
                cx.notify();
            }),
            cx,
        ))
        .children(fixed_input)
        .into_any_element()
}

#[inline(never)]
fn direct_protocol_row(form: &RoomForm, disabled: bool, cx: &mut Context<MainView>) -> AnyElement {
    if form.direct_protocol.is_pro() {
        return div()
            .flex()
            .flex_col()
            .gap_2()
            .child(settings_expander_item(
                "simple-direct-protocol-row",
                t!("UI2-lobby.direct_protocol"),
                Some(t!("UI2-lobby.direct_protocol_hint")),
                None,
                cx,
            ))
            .child(combo_box_disabled(
                "simple-direct-protocol",
                None,
                SharedString::from(t!("UI2-lobby.pro_unchanged")),
                220.,
                cx,
            ))
            .into_any_element();
    }
    let options = ["TCP", "UDP"];
    let selected = usize::from(form.direct_protocol == DirectProtocol::Udp);
    let control = if disabled {
        combo_box_disabled(
            "simple-direct-protocol",
            None,
            SharedString::from(options[selected]),
            96.,
            cx,
        )
    } else {
        let on_select_entity = cx.entity();
        let on_dismiss_entity = cx.entity();
        combo_box(
            "simple-direct-protocol",
            None,
            &options,
            selected,
            form.open_combo == Some(OpenCombo::DirectProtocol),
            96.,
            cx.listener(|view, _, _, cx| {
                view.simple_form.toggle_combo(OpenCombo::DirectProtocol);
                cx.notify();
            }),
            move |index, _, cx| {
                on_select_entity.update(cx, |view, cx| {
                    view.simple_form.direct_protocol = if index == 1 {
                        DirectProtocol::Udp
                    } else {
                        DirectProtocol::Tcp
                    };
                    view.simple_form.open_combo = None;
                    cx.notify();
                });
            },
            move |_, cx| {
                on_dismiss_entity.update(cx, |view, cx| {
                    if view.simple_form.open_combo == Some(OpenCombo::DirectProtocol) {
                        view.simple_form.open_combo = None;
                        cx.notify();
                    }
                });
            },
            cx,
        )
    };
    settings_expander_item(
        "simple-direct-protocol-row",
        t!("UI2-lobby.direct_protocol"),
        Some(t!("UI2-lobby.direct_protocol_hint")),
        Some(control),
        cx,
    )
}

#[inline(never)]
fn tcp_accel_row(form: &RoomForm, disabled: bool, cx: &mut Context<MainView>) -> AnyElement {
    let pro = form.tcp_acceleration.is_pro();
    let seg_disabled = disabled || pro;
    let segments = vec![
        Segment::new("simple-tcp-accel-kcp", "KCP").disabled(seg_disabled),
        Segment::new("simple-tcp-accel-quic", "QUIC").disabled(seg_disabled),
        Segment::new("simple-tcp-accel-off", t!("UI2-lobby.tcp_accel_off")).disabled(seg_disabled),
    ];
    let selected = match form.tcp_acceleration {
        TcpAcceleration::Kcp => Some(0),
        TcpAcceleration::Quic => Some(1),
        TcpAcceleration::Off => Some(2),
        TcpAcceleration::Pro => None,
    };
    let entity = cx.entity();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(settings_expander_item(
            "simple-tcp-accel-row",
            t!("UI2-lobby.tcp_accel"),
            Some(t!("UI2-lobby.tcp_accel_hint")),
            None,
            cx,
        ))
        .children(pro.then(|| {
            div()
                .id("simple-tcp-accel-pro")
                .test_support()
                .aria_label(t!("UI2-lobby.pro_unchanged"))
                .text_xs()
                .text_color(theme::text_disabled(cx))
                .child(t!("UI2-lobby.pro_unchanged"))
        }))
        .child(segmented_control(
            "simple-tcp-accel",
            t!("UI2-lobby.tcp_accel"),
            segments,
            selected,
            Rc::new(move |index, _, cx| {
                entity.update(cx, |view, cx| {
                    if view.simple_form.tcp_acceleration.is_pro() {
                        return;
                    }
                    view.simple_form.tcp_acceleration = match index {
                        0 => TcpAcceleration::Kcp,
                        1 => TcpAcceleration::Quic,
                        _ => TcpAcceleration::Off,
                    };
                    cx.notify();
                });
            }),
            cx,
        ))
        .into_any_element()
}

#[inline(never)]
fn compression_row(form: &RoomForm, disabled: bool, cx: &mut Context<MainView>) -> AnyElement {
    if form.compression.is_pro() {
        return div()
            .flex()
            .flex_col()
            .gap_2()
            .child(settings_expander_item(
                "simple-compression-row",
                t!("UI2-lobby.compression"),
                Some(t!("UI2-lobby.compression_hint")),
                None,
                cx,
            ))
            .child(combo_box_disabled(
                "simple-compression",
                None,
                SharedString::from(t!("UI2-lobby.pro_unchanged")),
                220.,
                cx,
            ))
            .into_any_element();
    }
    let options = [t!("UI2-lobby.compression_none"), "zstd"];
    let selected = usize::from(form.compression == DataCompression::Zstd);
    let control = if disabled {
        combo_box_disabled(
            "simple-compression",
            None,
            SharedString::from(options[selected]),
            104.,
            cx,
        )
    } else {
        let on_select_entity = cx.entity();
        let on_dismiss_entity = cx.entity();
        combo_box(
            "simple-compression",
            None,
            &options,
            selected,
            form.open_combo == Some(OpenCombo::Compression),
            104.,
            cx.listener(|view, _, _, cx| {
                view.simple_form.toggle_combo(OpenCombo::Compression);
                cx.notify();
            }),
            move |index, _, cx| {
                on_select_entity.update(cx, |view, cx| {
                    view.simple_form.compression = if index == 1 {
                        DataCompression::Zstd
                    } else {
                        DataCompression::None
                    };
                    view.simple_form.open_combo = None;
                    cx.notify();
                });
            },
            move |_, cx| {
                on_dismiss_entity.update(cx, |view, cx| {
                    if view.simple_form.open_combo == Some(OpenCombo::Compression) {
                        view.simple_form.open_combo = None;
                        cx.notify();
                    }
                });
            },
            cx,
        )
    };
    settings_expander_item(
        "simple-compression-row",
        t!("UI2-lobby.compression"),
        Some(t!("UI2-lobby.compression_hint")),
        Some(control),
        cx,
    )
}

#[inline(never)]
fn footer_row(form: &RoomForm, disabled: bool, cx: &mut Context<MainView>) -> AnyElement {
    let can_reset = !disabled && has_editable_changes(form, cx);
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap_1()
        .child(action_button(
            "simple-reset-defaults",
            t!("UI2-lobby.reset_defaults"),
            BtnStyle::new(ButtonVariant::Link, Size::Small).disabled(!can_reset),
            cx.listener(|view, _, window, cx| {
                view.simple_form.reset_options_to_defaults(window, cx);
                cx.notify();
            }),
        ))
        .child(
            div()
                .id("simple-pro-footer-hint")
                .text_xs()
                .text_color(theme::text_secondary(cx))
                .child(t!("UI2-lobby.pro_footer_hint")),
        )
        .into_any_element()
}

#[inline(never)]
pub(super) fn render(form: &RoomForm, disabled: bool, cx: &mut Context<MainView>) -> AnyElement {
    let mut items = vec![
        // Group 1: Connection
        group_heading(
            "simple-group-connection",
            t!("UI2-lobby.group_connection"),
            cx,
        ),
        local_port_row(form, disabled, cx),
        switch_row(
            SwitchSpec {
                id: "simple-disable-p2p",
                row: "simple-disable-p2p-row",
                label: t!("UI2-lobby.relay_only").into(),
                hint: t!("UI2-lobby.relay_only_hint"),
                checked: form.disable_p2p,
                disabled,
            },
            cx.listener(|view, value, _, cx| {
                view.simple_form.disable_p2p = *value;
                cx.notify();
            }),
            cx,
        ),
        direct_protocol_row(form, disabled, cx),
        // Group 2: Performance
        group_heading(
            "simple-group-performance",
            t!("UI2-lobby.group_performance"),
            cx,
        ),
        switch_row(
            SwitchSpec {
                id: "simple-latency-first",
                row: "simple-latency-first-row",
                label: t!("UI2-lobby.latency_first").into(),
                hint: t!("UI2-lobby.latency_first_hint"),
                checked: form.latency_first,
                disabled,
            },
            cx.listener(|view, value, _, cx| {
                view.simple_form.latency_first = *value;
                cx.notify();
            }),
            cx,
        ),
        tcp_accel_row(form, disabled, cx),
        compression_row(form, disabled, cx),
        // Group 3: Network and privacy
        group_heading(
            "simple-group-network-privacy",
            t!("UI2-lobby.group_network_privacy"),
            cx,
        ),
        address::render(form, disabled, cx),
        switch_row(
            SwitchSpec {
                id: "simple-private-mode",
                row: "simple-private-mode-row",
                label: t!("UI3-editor.private_mode").into(),
                hint: t!("UI2-lobby.private_mode_hint"),
                checked: form.private_mode,
                disabled,
            },
            cx.listener(|view, value, _, cx| {
                view.simple_form.private_mode = *value;
                cx.notify();
            }),
            cx,
        ),
    ];
    if form.supports_broadcast_relay {
        items.push(switch_row(
            SwitchSpec {
                id: "simple-broadcast-relay",
                row: "simple-broadcast-relay-row",
                label: t!("UI2-lobby.broadcast_relay").into(),
                hint: t!("UI2-lobby.broadcast_relay_hint"),
                checked: form.enable_udp_broadcast_relay,
                disabled,
            },
            cx.listener(|view, value, _, cx| {
                view.simple_form.enable_udp_broadcast_relay = *value;
                cx.notify();
            }),
            cx,
        ));
    }
    items.push(footer_row(form, disabled, cx));
    settings_expander(
        "simple-more",
        None,
        t!("UI2-lobby.more"),
        Some(header_summary(form, cx)),
        address::summary(form, cx),
        form.expanded,
        Rc::new(cx.listener(|view, _, _, cx| {
            view.simple_form.expanded = !view.simple_form.expanded;
            if !view.simple_form.expanded {
                view.simple_form.close_all_combos();
            }
            cx.notify();
        })),
        items,
        cx,
    )
}
