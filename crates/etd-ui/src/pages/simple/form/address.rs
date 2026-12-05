//! The collapsed advanced IPv4 section of the simple room form.
use etd_app::simple::address::{AddressError, AddressMode, RoomAddress};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    component::input::{InputEvent, InputState},
    div,
};

use crate::{
    i18n::t,
    kit::{
        controls::fluent_radio_group,
        field::{FieldState, field},
        ui::text_field,
    },
    shell::MainView,
};

use super::RoomForm;

/// The same local input state and controls are used in the host-free gallery.
pub(crate) struct AddressForm {
    mode: AddressMode,
    ip: Entity<InputState>,
    subnet: Entity<InputState>,
}

impl AddressForm {
    pub(crate) fn new<T: 'static>(window: &mut Window, cx: &mut Context<T>) -> Self {
        let default = RoomAddress::default();
        let mut field = |value: &str| {
            let field = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_value(value.to_owned(), window, cx);
                input
            });
            cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            field
        };
        Self {
            mode: default.mode(),
            ip: field(default.fixed_ip()),
            subnet: field(&default.subnet()),
        }
    }

    pub(crate) fn select_mode(&mut self, index: usize) {
        if let Some(mode) = MODES.get(index) {
            self.mode = *mode;
        }
    }

    pub(super) fn matches(&self, baseline: &RoomAddress, cx: &App) -> bool {
        self.mode == baseline.mode()
            && (self.mode != AddressMode::Fixed
                || self.ip.read(cx).value().as_ref() == baseline.fixed_ip())
            && (self.mode == AddressMode::Disabled
                || self.subnet.read(cx).value().as_ref() == baseline.subnet())
    }

    pub(super) fn value(
        &self,
        baseline: &RoomAddress,
        cx: &App,
    ) -> Result<RoomAddress, AddressError> {
        // Preserve exact absent/default presence and professional-only values
        // until the user actually edits the address fields.
        if self.matches(baseline, cx) {
            return Ok(baseline.clone());
        }
        RoomAddress::configure(
            self.mode,
            &self.ip.read(cx).value(),
            &self.subnet.read(cx).value(),
        )
    }

    pub(super) fn load(&mut self, address: &RoomAddress, window: &mut Window, cx: &mut App) {
        self.mode = address.mode();
        self.ip.update(cx, |input, cx| {
            input.set_value(address.fixed_ip().to_owned(), window, cx)
        });
        self.subnet.update(cx, |input, cx| {
            input.set_value(address.subnet(), window, cx)
        });
    }
}

fn error_message(error: AddressError) -> &'static str {
    match error {
        AddressError::InvalidSubnet => t!("UI2-lobby.invalid_subnet"),
        AddressError::UnsupportedSubnet => t!("UI2-lobby.unsupported_subnet"),
        AddressError::InvalidIp => t!("UI2-lobby.invalid_fixed_ip"),
        AddressError::OutsideSubnet => t!("UI2-lobby.ip_outside_subnet"),
        AddressError::ReservedAddress => t!("UI2-lobby.ip_reserved"),
    }
}

/// Use the same inline validation field as the editor and gallery. The
/// connecting form keeps the existing disabled text box instead.
#[inline(never)]
fn address_field(
    id: &'static str,
    label: &'static str,
    help: Option<&'static str>,
    input: &Entity<InputState>,
    error: Option<AddressError>,
    disabled: bool,
    cx: &App,
) -> AnyElement {
    if disabled {
        return text_field(label, id, label, input, true, cx);
    }
    let status = error.map_or(FieldState::Editable, |error| {
        FieldState::Invalid(error_message(error).into())
    });
    let field = field(id, label, help.map(Into::into), input, status, cx);
    if error.is_some() {
        div()
            .id("simple-address-validation")
            .test_support()
            .child(field)
            .into_any_element()
    } else {
        field
    }
}

pub(super) fn mode_label(draft: &AddressForm) -> &'static str {
    crate::pages::simple::address_mode_label(draft.mode)
}

/// Show a supported seed even while Advanced is collapsed, before Connect.
pub(super) fn summary(form: &RoomForm, cx: &App) -> Option<AnyElement> {
    let address = form.address.value(&form.baseline.address, cx).ok()?;
    if address.mode() == AddressMode::Disabled {
        return None;
    }
    let subnet = address.subnet();
    RoomAddress::configure(AddressMode::Automatic, "", &subnet).ok()?;
    Some(
        div()
            .id("simple-subnet-summary")
            .test_support()
            .aria_label(subnet.clone())
            .text_xs()
            .child(subnet)
            .into_any_element(),
    )
}

#[inline(never)]
pub(super) fn render(form: &RoomForm, disabled: bool, cx: &mut Context<MainView>) -> AnyElement {
    address_controls(
        &form.address,
        &form.baseline.address,
        disabled,
        cx.listener(|view, index, _, cx| {
            view.simple_form.address.select_mode(*index);
            cx.notify();
        }),
        cx,
    )
}

const MODES: [AddressMode; 3] = [
    AddressMode::Automatic,
    AddressMode::Fixed,
    AddressMode::Disabled,
];

/// The shared advanced-form field group. The caller owns the input state and
/// supplies the mode callback; rendering does not submit or mutate a room.
#[inline(never)]
pub(crate) fn address_controls(
    draft: &AddressForm,
    baseline: &RoomAddress,
    disabled: bool,
    on_select: impl Fn(&usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let labels = [
        t!("UI2-lobby.ip_auto"),
        t!("UI2-lobby.ip_fixed"),
        t!("UI2-lobby.ip_disabled"),
    ];
    let count = if baseline.mode() == AddressMode::Disabled || draft.mode == AddressMode::Disabled {
        3
    } else {
        2
    };
    let selected = MODES
        .iter()
        .position(|mode| *mode == draft.mode)
        .unwrap_or(0);
    let error = draft.value(baseline, cx).err();
    let subnet_error = error.filter(|error| {
        matches!(
            error,
            AddressError::InvalidSubnet | AddressError::UnsupportedSubnet
        )
    });
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .child(fluent_radio_group(
            "simple-ip-mode",
            t!("UI2-lobby.virtual_ip"),
            &labels[..count],
            selected,
            disabled,
            on_select,
            cx,
        ))
        .children((draft.mode == AddressMode::Fixed).then(|| {
            address_field(
                "simple-fixed-ip",
                t!("UI2-lobby.fixed_ip"),
                None,
                &draft.ip,
                error.filter(|error| Some(*error) != subnet_error),
                disabled,
                cx,
            )
        }))
        .children((draft.mode != AddressMode::Disabled).then(|| {
            address_field(
                "simple-subnet",
                t!("UI2-lobby.virtual_subnet"),
                Some(if draft.mode == AddressMode::Automatic {
                    t!("UI2-lobby.subnet_hint")
                } else {
                    t!("UI2-lobby.subnet_local_hint")
                }),
                &draft.subnet,
                subnet_error,
                disabled,
                cx,
            )
        }))
        .into_any_element()
}
