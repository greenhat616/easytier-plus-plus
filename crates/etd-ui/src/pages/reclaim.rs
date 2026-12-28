//! Cleanup report shared by the professional workspace and simple settings.
#[cfg(windows)]
pub mod admin;
mod rows;

use crate::{
    MainView, UiModel,
    i18n::t,
    kit::{
        controls::{fluent_checkbox, settings_section, toggle_button},
        dialogs::{DialogButtons, DialogResult, content_dialog},
        layout::{ScrollSize, scroll_handle, scroll_viewer_area},
        progress::empty_state,
        ui::{BtnStyle, FluentInfoBar, InfoSeverity, action_button},
    },
    model::{ReclaimNotice, Section, SettingsPage},
    theme,
};
use etd_app::{
    UserCommand,
    pro::{
        reclaim::{ReclaimGuard, decision_allowed},
        vm::read_only_reason,
    },
    ui_prefs::UiMode,
};
use etd_contract::{
    InstanceId, capability,
    v1::{CandidateAction, CandidateDecision, ReclaimStatus},
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    Window,
    base::CheckboxState,
    component::{Size, StyledExt as _, button::ButtonVariant},
    div,
};
use std::{collections::BTreeMap, rc::Rc};

pub(crate) use render_reclaim_view as render;

pub fn render_reclaim_view(view: &MainView, _: &mut Context<MainView>) -> AnyElement {
    ReportPage {
        model: view.controller.model.clone(),
        send: {
            let controller = view.controller.clone();
            Rc::new(move |cmd| controller.queue_command(cmd))
        },
        restricted: false,
        parent_scroll: None,
        compact: false,
        diagnosis: None,
    }
    .into_any_element()
}

pub(super) fn render_compact(
    view: &MainView,
    scroll: gpui_kit::ScrollHandle,
    diagnosis: Option<gpui_kit::WeakEntity<MainView>>,
) -> AnyElement {
    ReportPage {
        model: view.controller.model.clone(),
        send: {
            let controller = view.controller.clone();
            Rc::new(move |cmd| controller.queue_command(cmd))
        },
        restricted: false,
        parent_scroll: Some(scroll),
        compact: true,
        diagnosis,
    }
    .into_any_element()
}

#[derive(IntoElement)]
struct ReportPage {
    model: gpui_kit::Entity<UiModel>,
    send: Rc<dyn Fn(UserCommand) -> bool>,
    restricted: bool,
    parent_scroll: Option<gpui_kit::ScrollHandle>,
    compact: bool,
    diagnosis: Option<gpui_kit::WeakEntity<MainView>>,
}

impl RenderOnce for ReportPage {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = if self.diagnosis.is_some() {
            "diagnosis-cleanup"
        } else if self.compact {
            "simple-cleanup"
        } else {
            "professional-cleanup"
        };
        window.use_keyed_state(id, cx, |_, cx| {
            cx.observe(&self.model, |_, _, cx| cx.notify()).detach();
            ReportView {
                page: self,
                review: None,
                candidates: Default::default(),
                expanded: Default::default(),
                anchors: Default::default(),
                narrow: false,
                #[cfg(windows)]
                prompting: false,
                #[cfg(windows)]
                elevation_error: None,
            }
        })
    }
}

struct ReportView {
    page: ReportPage,
    review: Option<Review>,
    candidates: rows::CandidateRows,
    expanded: std::collections::BTreeSet<String>,
    anchors: BTreeMap<(String, u64), gpui_kit::ScrollAnchor>,
    narrow: bool,
    #[cfg(windows)]
    prompting: bool,
    #[cfg(windows)]
    elevation_error: Option<&'static str>,
}

#[derive(Clone, PartialEq)]
struct Review {
    guard: Option<ReclaimGuard>,
    generation: u64,
    choices: BTreeMap<String, CandidateAction>,
}

impl ReportPage {
    fn active(&self, m: &UiModel, cx: &App) -> bool {
        !m.choosing_privilege
            && if self.compact {
                m.mode == Some(UiMode::Simple)
                    && match &self.diagnosis {
                        Some(view) => {
                            !m.simple_settings
                                && view.upgrade().is_some_and(|v| {
                                    v.read(cx).diagnosis.route
                                        == super::simple::diagnose::Route::Cleanup
                                })
                        }
                        None => m.simple_settings && m.settings_page == SettingsPage::Cleanup,
                    }
            } else {
                m.mode == Some(UiMode::Pro) && m.active_section == Section::Reclaim
            }
    }

    fn writable(&self, m: &UiModel, cx: &App) -> bool {
        self.active(m, cx)
            && !m.store.session_host_exited
            && read_only_reason(&m.store).is_none()
            && m.store.has_capability(capability::RECLAIM)
    }
}

impl ReportView {
    fn permission(
        &self,
        m: &UiModel,
        mode: etd_contract::HostMode,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut actions = Vec::new();
        if mode == etd_contract::HostMode::User
            && m.session_form_available()
            && !m.service_installed
        {
            actions.push(action_button(
                "cleanup-switch",
                t!("UI3-reclaim.reclaim.switch"),
                BtnStyle::new(ButtonVariant::Default, Size::Small).icon("fluent/shield.svg"),
                cx.listener(|this, _, _, cx| {
                    let m = this.page.model.read(cx);
                    if this.page.active(m, cx)
                        && m.session_form_available()
                        && !m.service_installed
                        && m.store
                            .negotiated
                            .as_ref()
                            .is_some_and(|n| n.host_mode == etd_contract::HostMode::User)
                    {
                        (this.page.send)(UserCommand::Connect(
                            etd_contract::HostMode::ElevatedSession,
                        ));
                    }
                }),
            ));
        }
        #[cfg(windows)]
        if matches!(
            mode,
            etd_contract::HostMode::Service | etd_contract::HostMode::ElevatedSession
        ) && !m.is_elevated
        {
            actions.push(action_button(
                "cleanup-elevate",
                t!("UI3-reclaim.reclaim.elevate"),
                BtnStyle::new(ButtonVariant::Default, Size::Small)
                    .icon("fluent/shield.svg")
                    .disabled(
                        self.prompting
                            || m.store.link != etd_app::HostLink::Connected
                            || m.store.unverified_host.is_some(),
                    ),
                cx.listener(move |this, _, _, cx| this.prompt(mode, cx)),
            ));
        }
        let message = t!("UI3-reclaim.reclaim.readonly");
        #[cfg(windows)]
        let message = self.elevation_error.unwrap_or(message);
        FluentInfoBar::new("cleanup-permission-hint", InfoSeverity::Warning, message)
            .title(t!("UI3-reclaim.reclaim.admin_required"))
            .actions(actions)
            .render(cx)
    }

    fn can_review(&self, m: &UiModel, review: &Review, cx: &App) -> bool {
        self.page.active(m, cx)
            && review.guard.is_some()
            && review.guard == ReclaimGuard::capture(&m.store)
            && m.reclaim_generation == review.generation
            && !review.choices.is_empty()
            && review.choices == m.candidate_decisions
            && review
                .choices
                .iter()
                .all(|(id, action)| decision_allowed(&m.store.reclaim, id, *action))
    }

    #[inline(never)]
    fn choices(&self, id: &str, conflict: bool, enabled: bool, cx: &Context<Self>) -> AnyElement {
        let m = self.page.model.read(cx);
        let generation = m.reclaim_generation;
        let selected = m.candidate_decisions.get(id).copied();
        let choose = |action| {
            let id = id.to_owned();
            cx.listener(move |this, _: &(), _, cx| {
                let page = &this.page;
                page.model.update(cx, |m, cx| {
                    if enabled
                        && page.active(m, cx)
                        && m.can_resolve_candidates()
                        && generation == m.reclaim_generation
                        && decision_allowed(&m.store.reclaim, &id, action)
                    {
                        m.set_candidate_decision(id.clone(), action);
                        cx.notify();
                    }
                });
            })
        };
        let disabled = |action| !enabled || !decision_allowed(&m.store.reclaim, id, action);
        if conflict {
            let keep = choose(CandidateAction::Keep);
            return fluent_checkbox(
                SharedString::from(format!("conflict-keep-{id}")),
                t!("UI3-reclaim.reclaim.confirm_keep"),
                if selected == Some(CandidateAction::Keep) {
                    CheckboxState::Checked
                } else {
                    CheckboxState::Unchecked
                },
                disabled(CandidateAction::Keep),
                move |_, w, cx| keep(&(), w, cx),
                cx,
            );
        }
        let mut pair = div().flex().flex_wrap().gap_1().justify_end();
        for (action, verb, label) in [
            (
                CandidateAction::Delete,
                "delete",
                t!("UI3-reclaim.reclaim.delete_ours"),
            ),
            (
                CandidateAction::Keep,
                "keep",
                t!("UI3-reclaim.reclaim.keep_not_ours"),
            ),
        ] {
            let select = choose(action);
            pair = pair.child(toggle_button(
                format!("candidate-{verb}-{id}"),
                label,
                selected == Some(action),
                disabled(action),
                move |_, w, cx| select(&(), w, cx),
            ));
        }
        pair.into_any_element()
    }

    fn confirm(&mut self, shown: &Review, cx: &mut Context<Self>) {
        if self.review.as_ref() != Some(shown) {
            return;
        }
        self.review = None;
        if let Some(guard) = shown.guard.clone()
            && self.can_review(self.page.model.read(cx), shown, cx)
        {
            let decisions = shown
                .choices
                .iter()
                .map(|(id, action)| CandidateDecision {
                    candidate_id: id.clone(),
                    action: *action as i32,
                })
                .collect();
            let result = (self.page.send)(UserCommand::ResolveCandidates { guard, decisions });
            self.page.model.update(cx, |m, cx| {
                if result {
                    m.candidate_decisions.clear();
                    m.reclaim_notice = None;
                }
                cx.notify();
            });
        }
        cx.notify();
    }

    #[inline(never)]
    fn review_controls(
        &self,
        m: &UiModel,
        total: usize,
        scroll: &gpui_kit::ScrollHandle,
        cx: &Context<Self>,
    ) -> AnyElement {
        let shown = Review {
            guard: ReclaimGuard::capture(&m.store),
            generation: m.reclaim_generation,
            choices: m.candidate_decisions.clone(),
        };
        let open = self.review.as_ref() == Some(&shown) && self.can_review(m, &shown, cx);
        let mut body = div().flex().flex_col().gap_2();
        if open {
            for (id, action) in &shown.choices {
                if let Some(line) = self.review_line(m, id, *action) {
                    body = body.child(
                        div()
                            .id(SharedString::from(format!("cleanup-review-{id}")))
                            .test_support()
                            .aria_label(line.clone())
                            .child(line),
                    );
                }
            }
        }
        let weak = cx.weak_entity();
        let reviewed = shown.clone();
        let dialog = content_dialog(
            "cleanup-confirm",
            open,
            t!("UI3-reclaim.reclaim.confirm_title"),
            scroll_viewer_area(
                "cleanup-review-items",
                ScrollSize::Fit(Some(220.)),
                scroll,
                body,
                cx,
            )
            .into_any_element(),
            DialogButtons {
                primary: Some(t!("UI3-reclaim.reclaim.apply")),
                secondary: None,
                close: t!("UI3-reclaim.reclaim.cancel"),
                default: DialogResult::None,
            },
            Rc::new(move |answer, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if answer == DialogResult::Primary {
                        this.confirm(&reviewed, cx);
                    } else {
                        this.review = None;
                        cx.notify();
                    }
                });
            }),
        );
        let generation = m.reclaim_generation;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_secondary(cx))
                    .child(t!(
                        "UI3-reclaim.reclaim.selected",
                        decided = shown.choices.len(),
                        total = total
                    )),
            )
            .children((!shown.choices.is_empty()).then(|| {
                action_button(
                    "cleanup-clear",
                    t!("UI3-reclaim.reclaim.clear"),
                    BtnStyle::new(ButtonVariant::Default, Size::Small),
                    cx.listener(move |this, _, _, cx| {
                        this.page.model.update(cx, |m, cx| {
                            if generation == m.reclaim_generation && this.page.active(m, cx) {
                                m.candidate_decisions.clear();
                                cx.notify();
                            }
                        })
                    }),
                )
            }))
            .child(action_button(
                "btn-submit-candidate-decisions",
                t!(
                    "UI3-reclaim.reclaim.apply_count",
                    decided_count = shown.choices.len()
                ),
                BtnStyle::new(ButtonVariant::Primary, Size::Small)
                    .disabled(!self.can_review(m, &shown, cx)),
                cx.listener(move |this, _, _, cx| {
                    if this.can_review(this.page.model.read(cx), &shown, cx) {
                        this.review = Some(shown.clone());
                        cx.notify();
                    }
                }),
            ))
            .child(dialog)
            .into_any_element()
    }

    fn retry(&self, id: &str, epoch: u64, cx: &Context<Self>) -> AnyElement {
        let m = self.page.model.read(cx);
        let generation = m.reclaim_generation;
        let id = InstanceId(id.to_owned());
        action_button(
            SharedString::from(format!("btn-reclaim-retry-{id}")),
            t!("UI3-reclaim.reclaim.retry_reclaim"),
            BtnStyle::new(ButtonVariant::Secondary, Size::Small)
                .disabled(!self.page.writable(m, cx) || id.0.is_empty()),
            cx.listener(move |this, _, _, cx| {
                let m = this.page.model.read(cx);
                if this.page.writable(m, cx)
                    && m.reclaim_generation == generation
                    && !id.0.is_empty()
                    && m.store.reclaim.instances.iter().any(|i| {
                        i.instance_id == id.0
                            && i.epoch == epoch
                            && matches!(
                                i.status(),
                                ReclaimStatus::Quarantined | ReclaimStatus::AwaitingConfirmation
                            )
                    })
                {
                    (this.page.send)(UserCommand::RetryReclaim(id.clone()));
                }
            }),
        )
    }
}

impl Render for ReportView {
    #[inline(never)]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page_scroll =
            (!self.page.compact).then(|| scroll_handle("reclaim-report-view", window, cx));
        let scroll = self
            .page
            .parent_scroll
            .as_ref()
            .or(page_scroll.as_ref())
            .expect("compact pages inherit the outer scroll handle");
        let review_scroll = scroll_handle("cleanup-review-items", window, cx);
        let m = self.page.model.read(cx);
        let report = &m.store.reclaim;
        if self
            .review
            .as_ref()
            .is_some_and(|r| !self.can_review(m, r, cx))
        {
            self.review = None;
        }
        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_lg()
                    .font_semibold()
                    .child(t!("UI3-reclaim.reclaim.title")),
            )
            .child(action_button(
                "btn-reclaim-refresh",
                t!("UI3-reclaim.reclaim.refresh_snapshot"),
                BtnStyle::new(ButtonVariant::Default, Size::Small),
                cx.listener(|this, _, _, cx| {
                    if this.page.active(this.page.model.read(cx), cx) {
                        (this.page.send)(UserCommand::Refresh);
                    }
                }),
            ));
        let mut page = div().flex().flex_col().gap_3().w_full().min_w_0().text_sm();
        if let Some((generation, notice)) = m.reclaim_notice
            && generation == m.store.reclaim_generation
        {
            let (id, message) = match notice {
                ReclaimNotice::Changed => {
                    ("cleanup-report-changed", t!("UI3-reclaim.reclaim.changed"))
                }
                ReclaimNotice::Disconnected => (
                    "cleanup-disconnected",
                    t!("UI3-reclaim.reclaim.disconnected"),
                ),
            };
            page = page.child(FluentInfoBar::new(id, InfoSeverity::Warning, message).render(cx));
        }
        if report.generated_unix_ms > 0
            && let Ok(stamp) = jiff::Timestamp::from_millisecond(report.generated_unix_ms)
        {
            page = page.child(
                div()
                    .text_xs()
                    .text_color(theme::text_secondary(cx))
                    .child(t!(
                        "UI3-reclaim.reclaim.generated",
                        time = jiff::ZonedDateTime::new(stamp, jiff::tz::TimeZone::system())
                            .strftime("%F %T %:z")
                    )),
            );
        }
        let active = self.page.active(m, cx);
        let can_resolve = active && m.can_resolve_candidates();
        let (protected, conflicts): (Vec<_>, Vec<_>) =
            report.conflicts.iter().partition(|c| rows::protected(c));
        let total = report.candidates.len() + conflicts.len();
        let width = scroll.bounds().size.width;
        self.narrow = self.page.compact
            || (if width > gpui_kit::px(0.) {
                width
            } else {
                window.viewport_size().width
            }) < gpui_kit::px(640.);
        if total > 0
            && let Some(n) = &m.store.negotiated
        {
            if !m.store.has_capability(capability::RECLAIM_CANDIDATES)
                || !m.store.has_capability(capability::RECLAIM)
            {
                page = page.child(
                    FluentInfoBar::new(
                        "cleanup-permission-hint",
                        InfoSeverity::Warning,
                        t!("UI3-reclaim.reclaim.capability_required"),
                    )
                    .render(cx),
                );
            } else if n.role != etd_contract::Role::Admin {
                page = page.child(self.permission(m, n.host_mode, cx));
            }
        }
        self.candidates.sync(&m.store, window, cx);
        self.anchors = report
            .instances
            .iter()
            .map(|i| {
                (
                    (i.instance_id.clone(), i.epoch),
                    gpui_kit::ScrollAnchor::for_handle(scroll.clone()),
                )
            })
            .collect();
        if total > 0 || !report.instances.is_empty() {
            page = page.child(self.summary(m, total, protected.len(), cx));
        } else if !report.notes.iter().any(rows::warning) {
            let label = if m.store.sync == etd_app::SyncState::Synced
                && m.store.link == etd_app::HostLink::Connected
            {
                t!("UI3-reclaim.reclaim.clean_detail")
            } else {
                t!("UI3-reclaim.reclaim.waiting")
            };
            page = page.child(empty_state(
                "reclaim-clean",
                "fluent/broom.svg",
                label,
                "",
                None,
                cx,
            ));
        }
        if !report.instances.is_empty() {
            page = page.child(settings_section(
                t!("UI3-reclaim.reclaim.instances"),
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(report.instances.iter().map(|i| self.instance_row(i, m, cx)))
                    .into_any_element(),
                cx,
            ));
        }
        if !self.candidates.rows.is_empty() {
            page = page.child(self.candidate_cards(m, can_resolve, cx));
        }
        if !conflicts.is_empty() {
            page = page.child(settings_section(
                t!("UI3-reclaim.reclaim.conflicts_heading"),
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(
                        conflicts
                            .into_iter()
                            .map(|c| self.conflict_row(c, can_resolve, cx)),
                    )
                    .into_any_element(),
                cx,
            ));
        }
        if total > 0 {
            page = page.child(self.review_controls(m, total, &review_scroll, cx));
        }
        if !protected.is_empty() || !report.notes.is_empty() {
            page = page.child(self.notes(&protected, &report.notes, cx));
        }
        match page_scroll {
            Some(handle) => {
                let content = crate::kit::layout::page_body(window).child(page);
                let body = scroll_viewer_area(
                    "reclaim-report-view",
                    ScrollSize::Full,
                    &handle,
                    content,
                    cx,
                )
                .aria_label(t!("shell.reclaim_report"))
                .into_any_element();
                crate::kit::layout::page_header_layout(
                    "cleanup-page",
                    header.pb_2().into_any_element(),
                    body,
                    window,
                )
                .into_any_element()
            }
            None => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(header)
                .child(page)
                .id("reclaim-report-view")
                .test_support()
                .aria_label(t!("shell.reclaim_report"))
                .into_any_element(),
        }
    }
}
