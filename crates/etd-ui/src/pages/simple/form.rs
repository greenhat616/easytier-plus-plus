//! The simple room form stays in the window. Only the separate one-shot
//! password goes to the command, never into a model, spec or preference.
#[path = "form/address.rs"]
pub(crate) mod address;

use std::rc::Rc;

use etd_app::{
    Secret,
    simple::{ShareError, SimpleView, address::RoomAddress, room::RoomDraft},
};
use etd_contract::InstanceId;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _,
    SharedString, Styled as _, Window,
    component::input::{InputEvent, InputState},
    div,
};

use crate::{
    i18n::t,
    kit::{
        controls::{settings_expander, settings_expander_item},
        theme_transition::{Arrival, arrive},
        ui::{password_field, settings_card_switch, text_field},
    },
    shell::MainView,
};

/// Non-secret fields come from the selected instance or the new-room preset.
/// Keep the last projection so an unrelated snapshot cannot erase active edits.
pub(crate) struct RoomForm {
    pub(crate) room: Entity<InputState>,
    pub(crate) password: Entity<InputState>,
    pub(crate) hostname: Entity<InputState>,
    address: address::AddressForm,
    /// Server URIs in the host's representation; entries come from a host
    /// snapshot, an invitation, the public directory or the server dialog.
    pub(crate) servers: Vec<String>,
    pub(in crate::pages::simple) server_dialog: Option<super::super::server_list::ServerDialog>,
    pub(in crate::pages::simple) server_menu: Option<usize>,
    latency_first: bool,
    disable_p2p: bool,
    private_mode: bool,
    expanded: bool,
    editing_identity: bool,
    pub(in crate::pages::simple) public_nodes_open: bool,
    pub(in crate::pages::simple) public_nodes_returning: bool,
    pub(in crate::pages::simple) public_nodes_from_settings: bool,
    pub(super) selected: Option<InstanceId>,
    pub(super) acl_prompt: Option<(InstanceId, Option<u64>, String)>,
    pub(super) stop_plan: Option<etd_app::simple::vm::StopOtherNetworks>,
    baseline: SimpleView,
    pub(crate) creating: bool,
    pub(crate) tab_changed: Option<std::time::Instant>,
    pub(crate) recent_index: Option<usize>,
    pub(crate) invite: super::super::invite::InviteState,
    /// Distinguish an imported or generated empty password from an untouched
    /// password field on an existing host profile.
    blank_password: BlankPassword,
    user_draft: bool,
    last_join: Option<SimpleView>,
    join_fields: Option<(SimpleView, BlankPassword)>,
    pub(super) error: Option<RoomError>,
    pub(super) was_connected: bool,
    pub(super) timer_pending: bool,
    pub(super) dismissed_notice: Option<etd_app::NoticeEntry>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlankPassword {
    Keep,
    ExplicitEmpty,
    Reenter,
}

pub(super) enum RoomError {
    PasswordNeeded,
    EmptyRoom,
    NoInvitation,
    Invitation(ShareError),
}

impl RoomError {
    pub(super) fn message(&self) -> String {
        match self {
            Self::NoInvitation => t!("UI2-lobby.no_clipboard_invite").to_owned(),
            Self::Invitation(ShareError::Invalid) => t!("UI2-lobby.invalid_invite").to_owned(),
            Self::Invitation(ShareError::TooLarge) => t!("UI2-lobby.invite_too_large").to_owned(),
            Self::PasswordNeeded => t!("UI2-lobby.reenter_before_join").to_owned(),
            Self::EmptyRoom => t!("UI2-lobby.room_required").to_owned(),
        }
    }
}

impl RoomForm {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let defaults = fresh_room();
        let field = |value: &str, masked: bool, window: &mut Window, cx: &mut Context<MainView>| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx).masked(masked);
                input.set_value(value.to_owned(), window, cx);
                input
            })
        };
        let password = field("", true, window, cx);
        cx.subscribe(&password, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            room: field("", false, window, cx),
            password,
            hostname: field(&defaults.hostname, false, window, cx),
            address: address::AddressForm::new(window, cx),
            servers: defaults.servers.clone(),
            server_dialog: None,
            server_menu: None,
            latency_first: false,
            disable_p2p: false,
            private_mode: false,
            expanded: false,
            editing_identity: false,
            public_nodes_open: false,
            public_nodes_returning: false,
            public_nodes_from_settings: false,
            selected: None,
            acl_prompt: None,
            stop_plan: None,
            baseline: defaults,
            creating: false,
            tab_changed: None,
            recent_index: None,
            invite: Default::default(),
            blank_password: BlankPassword::Keep,
            user_draft: false,
            last_join: None,
            join_fields: None,
            error: None,
            was_connected: false,
            timer_pending: false,
            dismissed_notice: None,
        }
    }

    pub(crate) fn clear_password(&mut self, window: &mut Window, cx: &mut App) {
        self.acl_prompt = None;
        self.invite = Default::default();
        self.error = None;
        self.blank_password = BlankPassword::Keep;
        self.user_draft = false;
        self.last_join = None;
        self.creating = false;
        self.join_fields = None;
        self.recent_index = None;
        self.tab_changed = None;
        self.password
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    pub(super) fn sync(
        &mut self,
        id: Option<InstanceId>,
        snapshot: Option<&SimpleView>,
        identity_refused: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let switched = self.selected != id;
        let leaving_room = self.selected.is_some() && switched;
        if switched {
            self.clear_password(window, cx);
            self.error = None;
            self.stop_plan = None;
            self.dismissed_notice = None;
            self.expanded = false;
            self.editing_identity = false;
            self.selected = id.clone();
        }
        if self.user_draft && !switched {
            // A racing host snapshot must not replace an explicitly chosen room.
            return;
        }
        // A new id is selected as soon as Connect is pressed, before Apply
        // has produced a snapshot. Keep the join fields in the meantime.
        let fallback = (snapshot.is_none() && leaving_room).then(fresh_room);
        // The live snapshot can arrive before an offline join is refused.
        // Restore the attempted fields for the separate confirmation click.
        let refused_join = if identity_refused {
            self.last_join.take()
        } else {
            None
        };
        self.user_draft = refused_join.is_some();
        let Some(next) = refused_join.as_ref().or(snapshot).or(fallback.as_ref()) else {
            return;
        };
        if !switched && *next == self.baseline {
            return;
        }
        fn sync_field(
            field: &Entity<InputState>,
            previous: &str,
            next: &str,
            switched: bool,
            window: &mut Window,
            cx: &mut App,
        ) {
            if switched || field.read(cx).value().as_ref() == previous {
                field.update(cx, |input, cx| input.set_value(next.to_owned(), window, cx));
            }
        }
        sync_field(
            &self.room,
            &self.baseline.room_name,
            &next.room_name,
            switched,
            window,
            cx,
        );
        sync_field(
            &self.hostname,
            &self.baseline.hostname,
            &next.hostname,
            switched,
            window,
            cx,
        );
        if switched || self.servers == self.baseline.servers {
            self.servers = next.servers.clone();
            self.server_dialog = None;
            self.server_menu = None;
        }
        if switched || self.latency_first == self.baseline.latency_first {
            self.latency_first = next.latency_first;
        }
        if switched || self.disable_p2p == self.baseline.disable_p2p {
            self.disable_p2p = next.disable_p2p;
        }
        if switched || self.private_mode == self.baseline.private_mode {
            self.private_mode = next.private_mode;
        }
        if switched || self.address.matches(&self.baseline.address, cx) {
            self.address.load(&next.address, window, cx);
        }
        self.baseline = next.clone();
    }

    fn current_view(&mut self, cx: &App) -> Option<SimpleView> {
        let room_name = self.room.read(cx).value();
        let hostname = self.hostname.read(cx).value();
        // Keep the exact names from a host snapshot when these fields were
        // untouched; the room name is also its network identity.
        let visible_name = |value: &str, baseline: &str| {
            if value == baseline {
                baseline.to_owned()
            } else {
                value.trim().to_owned()
            }
        };
        let address = match self.address.value(&self.baseline.address, cx) {
            Ok(address) => address,
            Err(_) => {
                self.expanded = true;
                return None;
            }
        };
        let fields = SimpleView {
            room_name: visible_name(&room_name, &self.baseline.room_name),
            hostname: visible_name(&hostname, &self.baseline.hostname),
            servers: self.servers.clone(),
            latency_first: self.latency_first,
            disable_p2p: self.disable_p2p,
            private_mode: self.private_mode,
            address,
        };
        Some(fields)
    }

    pub(super) fn submit(&mut self, cx: &App) -> Option<(SimpleView, Option<Secret>)> {
        let fields = self.current_view(cx)?;
        if fields.room_name.trim().is_empty() {
            self.error = Some(RoomError::EmptyRoom);
            return None;
        }
        let value = self.password.read(cx).value();
        if value.is_empty()
            && self.blank_password == BlankPassword::Reenter
            && self.baseline.room_name == fields.room_name
        {
            self.error = Some(RoomError::PasswordNeeded);
            return None;
        }
        let password = (self.blank_password == BlankPassword::ExplicitEmpty || !value.is_empty())
            .then(|| Secret::new(value.to_string()));
        self.error = None;
        self.user_draft |= fields.room_name != self.baseline.room_name
            || fields.servers != self.baseline.servers
            || password.is_some();
        self.last_join = Some(fields.clone());
        self.recent_index = None;
        Some((fields, password))
    }

    fn load_draft(&mut self, draft: &RoomDraft, window: &mut Window, cx: &mut App) {
        self.load_fields(&draft.view, window, cx);
        self.password.update(cx, |input, cx| {
            input.set_value(draft.password_text().to_owned(), window, cx)
        });
        self.blank_password = BlankPassword::ExplicitEmpty;
        self.recent_index = None;
    }

    fn load_fields(&mut self, fields: &SimpleView, window: &mut Window, cx: &mut App) {
        self.acl_prompt = None;
        self.last_join = None;
        for (field, value) in [
            (&self.room, fields.room_name.clone()),
            (&self.hostname, fields.hostname.clone()),
        ] {
            field.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.servers = fields.servers.clone();
        self.server_dialog = None;
        self.server_menu = None;
        self.latency_first = fields.latency_first;
        self.disable_p2p = fields.disable_p2p;
        self.private_mode = fields.private_mode;
        self.address.load(&fields.address, window, cx);
        self.baseline = fields.clone();
        self.error = None;
        self.user_draft = true;
        self.invite = Default::default();
    }

    pub(crate) fn set_creating(&mut self, creating: bool, window: &mut Window, cx: &mut App) {
        if self.creating == creating {
            return;
        }
        if creating {
            let Some(mut current) = self.current_view(cx) else {
                return;
            };
            let blank = if self.password.read(cx).value().is_empty() {
                self.blank_password
            } else {
                BlankPassword::Reenter
            };
            self.join_fields = Some((current.clone(), blank));
            current.address = RoomAddress::default();
            self.load_draft(&RoomDraft::generate(&current), window, cx);
        } else if let Some((fields, explicit)) = self.join_fields.take() {
            self.load_fields(&fields, window, cx);
            // Preserve the prior non-secret join fields, never a hidden password.
            self.password
                .update(cx, |p, cx| p.set_value("", window, cx));
            self.blank_password = explicit;
        }
        self.creating = creating;
        self.tab_changed = Some(cx.background_executor().now());
    }

    pub(crate) fn regenerate(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(current) = self.current_view(cx) {
            self.load_draft(&RoomDraft::generate(&current), window, cx);
        }
    }

    pub(crate) fn paste_invitation(&mut self, window: &mut Window, cx: &mut App) {
        let Some(text) = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .filter(|s| !s.trim().is_empty())
        else {
            self.error = Some(RoomError::NoInvitation);
            return;
        };
        self.import_invitation(&text, window, cx);
    }

    /// Fills the join form from a share link or code (pasted, or handed over
    /// by a second launch). Room, servers and subnet change; the sender's
    /// device address is never copied.
    pub(crate) fn import_invitation(&mut self, text: &str, window: &mut Window, cx: &mut App) {
        // An invitation replaces the room and servers, so malformed old
        // server text must not prevent importing a usable invitation.
        let current = SimpleView {
            hostname: self.hostname.read(cx).value().to_string(),
            latency_first: self.latency_first,
            disable_p2p: self.disable_p2p,
            private_mode: self.private_mode,
            ..self.baseline.clone()
        };
        match RoomDraft::import(text.trim(), &current) {
            Ok(draft) => self.load_draft(&draft, window, cx),
            Err(reason) => self.error = Some(RoomError::Invitation(reason)),
        }
    }

    pub(crate) fn select_recent(
        &mut self,
        index: usize,
        name: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.room
            .update(cx, |input, cx| input.set_value(name.to_owned(), window, cx));
        self.password
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.invite = Default::default();
        self.user_draft = true;
        self.blank_password = BlankPassword::Keep;
        self.recent_index = Some(index);
        if self.baseline.room_name != name {
            self.baseline.address = RoomAddress::default();
            self.address.load(&self.baseline.address, window, cx);
        }
        self.baseline.room_name = name.to_owned();
        self.error = None;
    }

    pub(super) fn preserving_password(&self, snapshot: Option<&SimpleView>, cx: &App) -> bool {
        self.blank_password == BlankPassword::Keep
            && snapshot.is_some_and(|spec| {
                self.room.read(cx).value().as_ref() == spec.room_name
                    && self.servers == spec.servers
            })
    }
}

fn fresh_room() -> SimpleView {
    // Desktop session environment, never used on the privileged host.
    let hostname = ["COMPUTERNAME", "HOSTNAME"]
        .into_iter()
        .find_map(|key| {
            std::env::var(key)
                .ok()
                .filter(|name| !name.trim().is_empty())
        })
        .unwrap_or_default();
    SimpleView::new_room(String::new(), hostname)
}

#[inline(never)]
pub(super) fn fields(
    view: &MainView,
    disabled: bool,
    password_hint: Option<&'static str>,
    cx: &mut Context<MainView>,
) -> AnyElement {
    let form = &view.simple_form;
    let inputs = div()
        .flex()
        .flex_col()
        .gap_3()
        .child(text_field(
            t!("UI2-lobby.room"),
            "simple-room",
            t!("UI2-lobby.room"),
            &form.room,
            disabled,
            cx,
        ))
        .child(password_field(
            t!("UI2-lobby.password"),
            "simple-password",
            t!("UI2-lobby.password"),
            &form.password,
            disabled,
            password_hint.map(|hint| ("simple-password-hint", hint.into())),
            cx,
        ))
        .into_any_element();
    let inputs = if form.tab_changed.is_some() {
        arrive(
            if form.creating {
                "simple-create-fields"
            } else {
                "simple-join-fields"
            },
            Arrival::Content,
            inputs,
        )
    } else {
        inputs
    };
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(inputs)
        .child(options(form, disabled, cx))
        .into_any_element()
}

/// Computer identity and relays stay accessible below Connect without
/// crowding the two fields most players need.
#[inline(never)]
pub(super) fn identity(form: &RoomForm, disabled: bool, cx: &mut Context<MainView>) -> AnyElement {
    let name = form.hostname.read(cx).value();
    let name = if name.is_empty() {
        t!("UI2-lobby.computer_name")
    } else {
        name.as_ref()
    };
    let summary = if form.servers == [etd_app::simple::DEFAULT_SERVER] {
        t!("UI2-lobby.default_identity", name = name)
    } else {
        t!(
            "UI2-lobby.custom_identity",
            name = name,
            count = form.servers.len()
        )
    };
    let fields = [
        text_field(
            t!("UI2-lobby.my_name"),
            "simple-hostname",
            t!("UI2-lobby.my_name"),
            &form.hostname,
            disabled,
            cx,
        ),
        crate::kit::ui::labeled(
            t!("UI2-lobby.servers"),
            crate::pages::simple::server_list::render(form, disabled, cx),
            cx,
        ),
    ];
    settings_expander(
        "simple-identity",
        None,
        summary,
        None,
        None,
        form.editing_identity,
        Rc::new(cx.listener(|view, _, _, cx| {
            view.simple_form.editing_identity = !view.simple_form.editing_identity;
            cx.notify();
        })),
        vec![
            div()
                .flex()
                .flex_col()
                .gap_2()
                .children(fields)
                .into_any_element(),
        ],
        cx,
    )
}

/// A switch as a SettingsExpander item: its name at the start, the switch
/// at the end.
fn option(
    disabled: bool,
    id: &'static str,
    row: &'static str,
    label: SharedString,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    settings_expander_item(
        row,
        label.clone(),
        None,
        Some(settings_card_switch(
            id, label, checked, disabled, on_change,
        )),
        cx,
    )
}

#[inline(never)]
fn options(form: &RoomForm, disabled: bool, cx: &mut Context<MainView>) -> AnyElement {
    let options = [
        option(
            disabled,
            "simple-latency-first",
            "simple-latency-first-row",
            t!("UI2-lobby.latency_first").into(),
            form.latency_first,
            cx.listener(|view, value, _, cx| {
                view.simple_form.latency_first = *value;
                cx.notify();
            }),
            cx,
        ),
        option(
            disabled,
            "simple-disable-p2p",
            "simple-disable-p2p-row",
            t!("UI2-lobby.relay_only").into(),
            form.disable_p2p,
            cx.listener(|view, value, _, cx| {
                view.simple_form.disable_p2p = *value;
                cx.notify();
            }),
            cx,
        ),
        option(
            disabled,
            "simple-private-mode",
            "simple-private-mode-row",
            t!("UI3-editor.private_mode").into(),
            form.private_mode,
            cx.listener(|view, value, _, cx| {
                view.simple_form.private_mode = *value;
                cx.notify();
            }),
            cx,
        ),
    ];
    settings_expander(
        "simple-more",
        None,
        t!("UI2-lobby.more"),
        Some(address::mode_label(&form.address)),
        address::summary(form, cx),
        form.expanded,
        Rc::new(cx.listener(|view, _, _, cx| {
            view.simple_form.expanded = !view.simple_form.expanded;
            cx.notify();
        })),
        options
            .into_iter()
            .chain([address::render(form, disabled, cx)])
            .collect(),
        cx,
    )
}
