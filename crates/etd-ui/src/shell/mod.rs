//! Root GPUI view (`MainView`) and sub-views bound strictly to [`etd_app::StateStore`].

use crate::i18n::t;

pub mod banners;
pub mod controller;
mod navigation;
pub mod platform;

use crate::pages::{pro, reclaim, simple};
use etd_app::UserCommand;
use etd_app::ui_prefs::UiMode;
use etd_contract::{Desired, InstanceId, NetworkSpec, capability};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, Global, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
    component::{ActiveTheme as _, StyledExt as _},
    div, px,
};

use crate::{
    controller::UiController,
    editor::{NetworkEditorState, render_editor},
    kit::{
        layout::{ScrollSize, scroll_handle, scroll_viewer_area},
        page_transition::{PageTransition, page_frame},
    },
    model::Section,
};

// The deterministic GPUI test scheduler may display a picker backed by fake
// state publications. The real actor still consults only its fixed SOURCE.
struct PublicNodesFixture;
impl Global for PublicNodesFixture {}
/// Navigation originating outside the main view (for example, from the tray).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ProNavRequest {
    ShowOnly,
    Section(Section),
    Instance(InstanceId),
}

/// Reveal the selected page when navigation originates outside the window.
pub(crate) struct ShowProDetail(pub(crate) ProNavRequest);
impl gpui_kit::EventEmitter<ShowProDetail> for crate::model::UiModel {}

/// Destination queued behind the unsaved-changes confirmation dialog while
/// the network editor holds unapplied edits.
#[derive(Clone, PartialEq)]
pub(crate) enum EditorLeaveTarget {
    Cancel,
    Section(Section),
    Instance(InstanceId),
    NewNetwork,
}

/// Main desktop window view.
pub struct MainView {
    pub controller: UiController,
    pub editor: NetworkEditorState,
    pub(crate) transfer: pro::editor::transfer::TransferState,
    pub(crate) simple_form: simple::lobby::RoomForm,
    pub(crate) diagnosis: simple::diagnose::DiagnosisState,
    pub(crate) core_confirmation: Option<pro::cores::Confirmation>,
    pub(crate) core_error: Option<&'static str>,
    pub(crate) wireguard: pro::wireguard::WireGuardPageState,
    pub(crate) purge_review: Option<pro::settings::PurgeReview>,
    pub(crate) agents_cli_expanded: Option<bool>,
    pub(crate) agents_confirm_replace: Option<crate::pages::agents::ForeignLinkConfirm>,
    pub(crate) network_confirm: Option<pro::network::ConfirmAction>,
    pub(crate) editor_leave_confirm: Option<EditorLeaveTarget>,
    /// The pro shell's NavigationView: its pane state and open overlay.
    nav: Entity<crate::kit::navigation_view::NavigationState>,
    pub(crate) host_status_open: bool,
    /// The selected network's "More" commands are open.
    pub(crate) network_more_open: bool,
    last_page: Option<(Section, Option<InstanceId>)>,
    pub(crate) last_simple_page: Option<usize>,
    page_generation: usize,
    pub(crate) last_detail_tab: crate::model::DetailTab,
    nav_indicator: Option<navigation::Indicator>,
}

/// The pro pane's open width (NavigationView OpenPaneLength): the app's
/// own, narrower than WinUI's 320 px default.
const PANE_LENGTH: f32 = 248.;

impl MainView {
    /// Integration tests and gallery only: enable the picker against a fake bridge.
    #[doc(hidden)]
    pub fn enable_public_nodes_fixture(cx: &mut App) {
        assert!(
            cx.is_test(),
            "public server fixtures require the test scheduler"
        );
        cx.set_global(PublicNodesFixture);
    }

    pub(crate) fn public_nodes_available(cx: &App) -> bool {
        etd_app::simple::public_nodes::public_nodes_available()
            || (cx.is_test() && cx.has_global::<PublicNodesFixture>())
    }

    pub fn new(controller: UiController, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&controller.model, |view, model, cx| {
            let model = model.read(cx);
            if let Some(review) = &mut view.purge_review {
                review.observe(model);
            }
            if view
                .network_confirm
                .as_ref()
                .is_some_and(|pending| !pending.matches_current(model))
            {
                view.network_confirm = None;
            }
            view.wireguard.reconcile(
                model,
                view.controller.pro_page_visible(Section::Instances, cx),
            );
            pro::editor::transfer::reconcile(view, cx);
            cx.notify();
        })
        .detach();
        cx.subscribe_in(
            &controller.model,
            window,
            |view, _, req: &ShowProDetail, window, cx| {
                view.close_nav_overlay(cx);
                match &req.0 {
                    ProNavRequest::ShowOnly => {}
                    ProNavRequest::Section(section) => {
                        view.request_leave_editor(EditorLeaveTarget::Section(*section), window, cx);
                    }
                    ProNavRequest::Instance(id) => {
                        view.request_leave_editor(
                            EditorLeaveTarget::Instance(id.clone()),
                            window,
                            cx,
                        );
                    }
                }
                cx.notify();
            },
        )
        .detach();
        cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                return;
            }
            let (refresh_desktop, agents_open) = {
                let model = view.controller.model.read(cx);
                let agents_open = (model.mode == Some(UiMode::Pro)
                    && !model.simple_settings
                    && model.active_section == Section::Agents)
                    || (model.mode == Some(UiMode::Simple)
                        && model.simple_settings
                        && model.settings_page == crate::model::SettingsPage::Agents);
                (model.simple_settings, agents_open)
            };
            if refresh_desktop {
                view.controller.refresh_desktop(cx);
            }
            if agents_open {
                view.controller.refresh_agents(cx);
            }
        })
        .detach();
        cx.observe_window_bounds(window, |view, w, cx| {
            let m = view.controller.model.read(cx);
            let viewport = w.viewport_size();
            if (m.mode != Some(UiMode::Pro) || m.choosing_privilege) && viewport.width != px(360.) {
                w.resize(gpui_kit::size(px(360.), viewport.height));
            }
        })
        .detach();
        let editor = NetworkEditorState::new(window, cx);
        for scope in [&editor.form_focus, &editor.composer_focus] {
            cx.on_focus_in(scope, window, |v, _, cx| v.resume_editor_input(cx))
                .detach();
        }
        Self {
            controller,
            editor,
            transfer: Default::default(),
            simple_form: simple::lobby::RoomForm::new(window, cx),
            diagnosis: Default::default(),
            core_confirmation: None,
            core_error: None,
            purge_review: None,
            agents_cli_expanded: None,
            agents_confirm_replace: None,
            network_confirm: None,
            editor_leave_confirm: None,
            wireguard: Default::default(),
            nav: cx.new(|_| Default::default()),
            host_status_open: false,
            network_more_open: false,
            last_page: None,
            last_simple_page: None,
            page_generation: 0,
            last_detail_tab: Default::default(),
            nav_indicator: None,
        }
    }

    /// A page opened from outside the pane closes an overlay pane over it.
    pub(crate) fn close_nav_overlay(&self, cx: &mut App) {
        self.nav.update(cx, |s, _| s.close_overlay());
    }

    pub fn open_new_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_editor(cx) {
            return;
        }
        self.close_nav_overlay(cx);
        let tun_available = self
            .controller
            .model
            .read(cx)
            .store
            .has_capability(capability::TUN);
        self.editor.load_new(tun_available, window, cx);
        self.controller.model.update(cx, |m, cx| {
            m.clear_new_editor();
            m.new_editor_id = Some(self.editor.new_draft_id.clone());
            cx.notify();
        });
        self.controller.select_section(Section::Editor, cx);
        cx.notify();
    }

    pub fn open_edit_editor(
        &mut self,
        instance_id: InstanceId,
        spec: &NetworkSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open_editor(cx) {
            return;
        }
        self.close_nav_overlay(cx);
        let host_backed = {
            let model = self.controller.model.read(cx);
            model.store.link == etd_app::HostLink::Connected
                && model.store.sync == etd_app::SyncState::Synced
                && model
                    .store
                    .instance(&instance_id)
                    .and_then(|entry| entry.desired.as_ref())
                    .and_then(|desired| desired.spec.as_ref())
                    .is_some()
        };
        self.controller
            .model
            .update(cx, |m, _| m.clear_new_editor());
        self.editor
            .load_existing(instance_id, spec, host_backed, window, cx);
        self.controller.select_section(Section::Editor, cx);
        cx.notify();
    }

    // An offline draft is editable locally. Applying it needs a current writable host.
    fn can_open_editor(&self, cx: &gpui_kit::App) -> bool {
        let model = self.controller.model.read(cx);
        model.can_apply_editor(None) || model.can_save_local_profile(None)
    }

    pub fn cancel_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor_leave_confirm = None;
        self.cancel_live_review();
        self.editor.clear_secret(window, cx);
        self.editor.validation_error = None;
        self.controller.select_section(Section::Instances, cx);
        cx.notify();
    }

    /// Leave the network editor immediately when clean, or ask for confirmation
    /// via a ContentDialog when the draft has unsaved changes.
    pub(crate) fn request_leave_editor(
        &mut self,
        target: EditorLeaveTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editor_is_current(cx) && self.editor.has_unsaved_leave_changes(cx) {
            self.editor_leave_confirm = Some(target);
            cx.notify();
        } else {
            self.perform_leave_editor(target, window, cx);
        }
    }

    pub(crate) fn leave_target_valid(
        &self,
        target: &EditorLeaveTarget,
        cx: &gpui_kit::App,
    ) -> bool {
        let model = self.controller.model.read(cx);
        match target {
            EditorLeaveTarget::Cancel => true,
            EditorLeaveTarget::Section(section) => section.available(&model.pro_vm()),
            EditorLeaveTarget::Instance(id) => model.has_network(id),
            EditorLeaveTarget::NewNetwork => self.can_open_editor(cx),
        }
    }

    pub(crate) fn perform_leave_editor(
        &mut self,
        target: EditorLeaveTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor_leave_confirm = None;
        if !self.leave_target_valid(&target, cx) {
            cx.notify();
            return;
        }
        match target {
            EditorLeaveTarget::Cancel => self.cancel_editor(window, cx),
            EditorLeaveTarget::Section(section) => {
                self.cancel_live_review();
                self.editor.clear_secret(window, cx);
                self.editor.validation_error = None;
                self.controller.select_section(section, cx);
                cx.notify();
            }
            EditorLeaveTarget::Instance(id) => {
                self.cancel_live_review();
                self.editor.clear_secret(window, cx);
                self.editor.validation_error = None;
                self.controller.select_instance(Some(id), cx);
                cx.notify();
            }
            EditorLeaveTarget::NewNetwork => {
                self.cancel_live_review();
                self.editor.clear_secret(window, cx);
                self.editor.validation_error = None;
                self.open_new_editor(window, cx);
            }
        }
    }

    pub(crate) fn editor_is_current(&self, cx: &gpui_kit::App) -> bool {
        let m = self.controller.model.read(cx);
        m.mode == Some(UiMode::Pro)
            && !m.choosing_privilege
            && !m.simple_settings
            && m.active_section == Section::Editor
    }

    pub fn submit_editor(&mut self, desired: Desired, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editor_is_current(cx) {
            self.editor.clear_secret(window, cx);
            return;
        }
        let model = self.controller.model.read(cx);
        if !model.can_apply_editor(self.editor.editing_instance.as_ref()) {
            return;
        }
        self.cancel_live_review();
        let host_spec = self
            .editor
            .editing_instance
            .as_ref()
            .and_then(|id| model.store.instance(id))
            .and_then(|entry| entry.desired.as_ref())
            .and_then(|desired| desired.spec.clone());
        let tun_available = model.store.has_capability(capability::TUN);
        match self
            .editor
            .collect_draft(desired, host_spec.as_ref(), tun_available, cx)
        {
            Ok(draft) => {
                let id = draft.instance_id.clone();
                if !self
                    .controller
                    .try_send_command(UserCommand::Apply(Box::new(draft)))
                {
                    // Terminal command-channel closure is explained by the shared shell banner.
                    cx.notify();
                    return;
                }
                self.editor.validation_error = None;
                self.controller.model.update(cx, |m, cx| {
                    m.new_editor_id = Some(id.clone());
                    m.new_editor_previous = m
                        .store
                        .operations
                        .iter()
                        .rev()
                        .find(|op| {
                            op.instance.as_ref() == Some(&id)
                                && op.kind == etd_app::OperationKind::Apply
                        })
                        .map(|op| op.request_id.clone());
                    m.new_editor_pending = true;
                    m.new_editor_observed = None;
                    m.apply_field_rejections.remove(&id);
                    cx.notify();
                });
            }
            Err(error) => {
                self.editor.validation_error = Some(error);
                self.editor.reveal_groups();
                cx.notify();
            }
        }
    }

    /// Commit the user-selected local save. A new connection requires the user
    /// to click the newly rendered host action before the draft may be applied.
    pub(crate) fn save_local_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editor_is_current(cx) {
            self.editor.clear_secret(window, cx);
            return;
        }
        let model = self.controller.model.read(cx);
        let editing = self.editor.editing_instance.as_ref();
        if !model.can_save_local_profile(editing) {
            return;
        }
        let existing = editing
            .and_then(|id| model.store.profiles.iter().find(|p| &p.instance_id == id))
            .map(|p| &p.spec);
        match self.editor.profile_spec(existing, cx) {
            Ok((instance_id, spec)) => {
                let request_id = etd_client::new_request_id();
                if !self.controller.try_send_command(UserCommand::SaveProfile {
                    request_id: request_id.clone(),
                    instance_id,
                    spec,
                }) {
                    self.editor.validation_error = Some(t!("UI3-shell.save_local_failed").into());
                    cx.notify();
                    return;
                }
                self.editor.track_local_save(request_id, cx);
                self.editor.validation_error = None;
                cx.notify();
            }
            Err(error) => {
                self.editor.validation_error = Some(error);
                self.editor.reveal_groups();
                cx.notify();
            }
        }
    }
}

#[inline(never)]
fn section_body(
    view: &mut MainView,
    section: Section,
    window: &mut Window,
    cx: &mut Context<MainView>,
) -> AnyElement {
    match section {
        Section::Instances => pro::network::render(view, window, cx),
        Section::Reclaim => reclaim::render_reclaim_view(view, cx),
        Section::Editor => render_editor(view, window, cx),
        Section::Agents => {
            let page = crate::kit::layout::page_column(window)
                .gap_3()
                .child(
                    div()
                        .id("pro-agents-title")
                        .role(gpui_kit::Role::Heading)
                        .text_size(px(20.))
                        .line_height(px(28.))
                        .font_semibold()
                        .child(t!("agents.nav_title")),
                )
                .child(crate::pages::agents::render(view, cx));
            let handle = scroll_handle("pro-agents-page", window, cx);
            scroll_viewer_area("pro-agents-page", ScrollSize::Full, &handle, page, cx)
                .into_any_element()
        }
        Section::Settings => {
            let page = crate::kit::layout::page_column(window)
                .gap_3()
                .child(
                    div()
                        .id("pro-settings-title")
                        .role(gpui_kit::Role::Heading)
                        .text_size(px(20.))
                        .line_height(px(28.))
                        .font_semibold()
                        .child(t!("UI2-settings.settings")),
                )
                .child(pro::settings::render(view, cx));
            let handle = scroll_handle("pro-settings-page", window, cx);
            scroll_viewer_area("pro-settings-page", ScrollSize::Full, &handle, page, cx)
                .into_any_element()
        }
        Section::HostLogs => {
            let inset = crate::kit::layout::page_insets(window);
            let body = div()
                .id("pro-host-logs-page")
                .test_support()
                .size_full()
                .min_h_0()
                .px(inset.side)
                .pb(inset.bottom)
                .flex()
                .flex_col()
                .child(pro::host_logs::render(view, cx))
                .into_any_element();
            system_page(t!("UI3-shell.host_logs"), body, window)
        }
        Section::Cores => {
            let page = pro::cores::render(view, window, cx);
            system_page(t!("UI3-shell.cores"), page, window)
        }
        Section::Access => system_page(
            t!("UI3-shell.access"),
            pro::access::render(view, cx),
            window,
        ),
    }
}

/// A system page: its title at the page inset ([`crate::kit::layout::page_insets`]),
/// over `inner`, which insets its own content with the same margins.
fn system_page(title: &'static str, inner: AnyElement, window: &Window) -> AnyElement {
    let inset = crate::kit::layout::page_insets(window);
    div()
        .id("pro-system-page")
        .test_support()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .min_w_0()
        .child(
            div()
                .id("pro-system-page-title")
                .role(gpui_kit::Role::Heading)
                .flex_shrink_0()
                .px(inset.side)
                .pt(inset.top)
                .pb_3()
                .text_size(px(20.))
                .line_height(px(28.))
                .font_semibold()
                .child(title),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(inner),
        )
        .into_any_element()
}

impl MainView {
    fn professional_content(
        &mut self,
        section: Section,
        side: gpui_kit::Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.controller.model.read(cx);
        let selected = (section == Section::Instances)
            .then(|| m.selected_instance.clone())
            .flatten();
        let route = (section, selected);
        let entering = self.last_page.is_none();
        let back = self.last_page.as_ref().is_some_and(|(previous, _)| {
            *previous == Section::Editor && section != Section::Editor
        });
        if self.last_page.as_ref() != Some(&route) {
            self.last_page = Some(route);
            self.page_generation = self.page_generation.wrapping_add(1);
        }
        let generation = self.page_generation;
        let entity = cx.entity();
        let transition = if entering {
            PageTransition::Suppress
        } else {
            // DrillIn fades in immediately; the old route has no mounted controls.
            PageTransition::DrillIn
        };
        let frame = page_frame(
            "pro-frame",
            generation,
            transition,
            back,
            move |page, window, cx| {
                // A departed network can disappear or lose permission during the transition.
                // Only mount interactive controls for the currently selected destination.
                if page == generation {
                    entity.update(cx, |view, cx| section_body(view, section, window, cx))
                } else {
                    div().into_any_element()
                }
            },
        );
        // Windows 11 Settings pattern: card-based pages sit directly on the
        // seamless Mica / SolidBackgroundFillColorBase surface without an extra
        // grey content-layer box, keeping cards as one crisp elevation step.
        div()
            .id("page-content")
            .test_support()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(banners::render_banners(self, side, cx))
            .child(div().flex_1().min_h_0().min_w_0().child(frame))
            .into_any_element()
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.editor_is_current(cx) {
            self.transfer.clear();
            self.editor_leave_confirm = None;
            self.editor.stop_observing_draft();
        } else {
            if self
                .editor_leave_confirm
                .as_ref()
                .is_some_and(|target| !self.leave_target_valid(target, cx))
            {
                self.editor_leave_confirm = None;
            }
            self.editor.observe_draft_changes(cx);
            pro::editor::wireguard::observe_host_issue(self, cx);
            pro::editor::transfer::reconcile(self, cx);
            if self.transfer.take_submitted() {
                self.cancel_editor(window, cx);
            }
        }
        self.editor.wide_toc = window.viewport_size().width >= px(1000.);
        if self
            .last_page
            .as_ref()
            .is_some_and(|(page, _)| *page == Section::Editor)
            && !self.editor_is_current(cx)
        {
            self.cancel_live_review();
            self.editor.clear_secret(window, cx);
            self.controller
                .model
                .update(cx, |m, _| m.clear_new_editor());
        }
        let model = self.controller.model.read(cx);
        self.editor.finish_local_save(&model.store);
        self.wireguard.reconcile(
            model,
            self.controller.pro_page_visible(Section::Instances, cx),
        );
        if model.mode != Some(UiMode::Pro) || model.choosing_privilege {
            self.last_page = None;
            self.core_confirmation = None;
            self.core_error = None;
            self.purge_review = None;
            self.nav_indicator = None;
            self.host_status_open = false;
            return simple::frame(self, cx);
        }
        self.last_simple_page = None;
        let section = if model.simple_settings {
            Section::Settings
        } else {
            model.active_section
        };
        // Every NavigationView mode keeps the page visible beside or under
        // the pane.
        self.controller.set_pro_content_visible(true, cx);
        if !self.controller.pro_page_visible(Section::Cores, cx) {
            self.core_confirmation = None;
            self.core_error = None;
        } else if self
            .core_confirmation
            .as_ref()
            .is_some_and(|choice| !choice.current(self, cx))
        {
            self.core_confirmation = None;
            self.core_error = Some(t!("UI3-admin.session_changed"));
        }
        if !self.controller.pro_page_visible(Section::Settings, cx) {
            self.purge_review = None;
        }
        if !self.controller.pro_page_visible(Section::Agents, cx) {
            self.agents_confirm_replace = None;
        }
        if !self.controller.pro_page_visible(Section::Instances, cx)
            || self
                .network_confirm
                .as_ref()
                .is_some_and(|pending| !pending.matches_current(self.controller.model.read(cx)))
        {
            self.network_confirm = None;
        }
        let background = crate::theme::chrome_fill(cx, cx.theme().background);
        let foreground = cx.theme().foreground;
        let header = banners::render_header(self, window.viewport_size().width, cx);
        let root = crate::i18n::root()
            .id("etd-main-root")
            .test_support()
            .size_full()
            .flex()
            .bg(background)
            .text_color(foreground)
            .overflow_hidden();
        let side = crate::kit::layout::page_insets(window).side;
        let content = self.professional_content(section, side, cx);
        let column = div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(content)
            .into_any_element();
        let pane = navigation::pane(self, section, cx);
        let nav = self.nav.clone();
        root.child(crate::kit::navigation_view::navigation_view(
            "pro-nav",
            &nav,
            crate::kit::navigation_view::PaneDisplayMode::Auto,
            window.viewport_size().width,
            PANE_LENGTH,
            t!("shell.title").into(),
            pane,
            column,
            window,
            cx,
        ))
        .into_any_element()
    }
}
