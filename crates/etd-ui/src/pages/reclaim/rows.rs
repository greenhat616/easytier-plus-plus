//! Report rows and their presentation after the host publishes a new report.
use super::ReportView;
use crate::{
    UiModel,
    i18n::{host, t},
    kit::{
        controls::{DecisionCard, settings_card_text, settings_expander, settings_section},
        description::stat_card_with_note,
        feedback::{Status, copy_button, status_badge},
        progress::{ProgressState, progress_bar},
        theme_transition::{self, DELETE_FADE, Move, RepositionOrigin, leaving_opacity},
        ui::{BtnStyle, FluentInfoBar, InfoSeverity, action_button},
    },
    theme,
};
use etd_app::{HostLink, StateStore};
use etd_contract::{
    HostMode, InstanceId,
    v1::{
        Candidate, CandidateAction, CandidateOrigin, Conflict, InstanceReclaim, Notice,
        NoticeLevel, ReclaimStatus,
    },
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    component::{Size, StyledExt as _, button::ButtonVariant},
    div,
};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct CandidateRows {
    pub(super) rows: Vec<(Candidate, Option<Instant>)>,
    session: Option<(HostMode, String, Option<u64>)>,
    closing_gap_until: Option<Instant>,
    generation: u64,
}

impl CandidateRows {
    pub(super) fn sync(&mut self, store: &StateStore, window: &mut Window, cx: &App) {
        let now = cx.background_executor().now();
        let session = store.negotiated.as_ref().map(|n| {
            (
                n.host_mode,
                n.stream_id.clone(),
                store.connection_generation,
            )
        });
        let previous_ids: Vec<String> = self
            .rows
            .iter()
            .map(|(row, _)| row.candidate_id.clone())
            .collect();
        let mut next: Vec<_> = store
            .reclaim
            .candidates
            .iter()
            .cloned()
            .map(|c| (c, None))
            .collect();
        self.closing_gap_until = self.closing_gap_until.filter(|until| *until > now);
        if session.is_some()
            && self.session == session
            && !cx.reduce_motion()
            && store.link == HostLink::Connected
            && store.unverified_host.is_none()
        {
            for (index, (old, since)) in self.rows.drain(..).enumerate() {
                if next
                    .iter()
                    .any(|(row, _)| row.candidate_id == old.candidate_id)
                {
                    continue;
                }
                let since = since.unwrap_or_else(|| {
                    let movement = Move::close_gap();
                    self.closing_gap_until = Some(
                        now + DELETE_FADE
                            + Duration::from_secs_f32(
                                (movement.delay_ms + movement.duration_ms) / 1000.,
                            ),
                    );
                    now
                });
                if now.saturating_duration_since(since) < DELETE_FADE {
                    next.insert(index.min(next.len()), (old, Some(since)));
                    window.request_animation_frame();
                }
            }
            if previous_ids.len() != next.len()
                || previous_ids
                    .iter()
                    .zip(&next)
                    .any(|(prev, (row, _))| prev != &row.candidate_id)
            {
                self.generation = self.generation.wrapping_add(1);
            }
        } else {
            self.closing_gap_until = None;
        }
        self.session = session;
        self.rows = next;
    }
}

fn kind(code: &str) -> &'static str {
    match code {
        "win.tun" | "linux.tun" | "macos.utun" | "tun.interface" => t!("UI3-reclaim.kind.adapter"),
        "route" => t!("UI3-reclaim.kind.route"),
        "win.firewall_rule"
        | "win.program_firewall_rule"
        | "win.fence_filter"
        | "linux.fence_rule"
        | "macos.fence_rule" => t!("UI3-reclaim.kind.firewall"),
        "win.nrpt_rule"
        | "linux.resolved_link"
        | "win.magic_dns_recovery"
        | "macos.resolver_file" => t!("UI3-reclaim.kind.dns"),
        "upnp_mapping" => t!("UI3-reclaim.kind.port"),
        "run_dir" => t!("UI3-reclaim.kind.folder"),
        "process" => t!("UI3-reclaim.kind.process"),
        "driver" => t!("UI3-reclaim.kind.driver"),
        "win.registry_value" => t!("UI3-reclaim.kind.registry"),
        "win.network_profile" => t!("UI3-reclaim.kind.profile"),
        "service_registration" => t!("UI3-reclaim.kind.service"),
        _ => t!("UI3-reclaim.kind.other"),
    }
}

fn reason(c: &Candidate) -> &'static str {
    match c.origin() {
        CandidateOrigin::NoCredential => t!("UI3-reclaim.reclaim.no_creation_credential"),
        CandidateOrigin::LedgerLost => t!("UI3-reclaim.reclaim.ledger_lost_repair_index"),
        CandidateOrigin::PrefixMatch => t!("UI3-reclaim.reclaim.prefix_match_only"),
        _ => t!("UI3-reclaim.reclaim.unknown_origin"),
    }
}

fn network(m: &UiModel, id: &str, epoch: u64) -> String {
    if id.is_empty() {
        return t!("UI3-reclaim.reclaim.unknown_network").into();
    }
    let id = InstanceId(id.to_owned());
    let name = m
        .store
        .instance(&id)
        .map(|e| e.display_name())
        .or_else(|| {
            let p = m.store.profiles.iter().find(|p| p.instance_id == id)?;
            [&p.spec.display_name, &p.spec.network_name]
                .into_iter()
                .find(|s| !s.is_empty())
                .map(String::as_str)
        })
        .unwrap_or(id.as_str());
    if epoch == 0 {
        name.into()
    } else {
        t!("UI3-reclaim.reclaim.generation", name = name, epoch = epoch)
    }
}

impl ReportView {
    pub(super) fn review_line(
        &self,
        m: &UiModel,
        id: &str,
        action: CandidateAction,
    ) -> Option<String> {
        let report = &m.store.reclaim;
        let object = if let Some(row) = report.candidates.iter().find(|c| c.candidate_id == id) {
            let mut object = format!("{} · {}", kind(&row.kind), row.identity);
            if !self.page.compact {
                object.push_str(" · ");
                object.push_str(&network(m, &row.instance_id, row.epoch));
            }
            object
        } else {
            let row = report.conflicts.iter().find(|c| c.conflict_id == id)?;
            t!(
                "UI3-reclaim.reclaim.review_conflict",
                kind = kind(&row.kind),
                object = row.identity
            )
        };
        Some(if action == CandidateAction::Delete {
            t!("UI3-reclaim.reclaim.review_delete", object = object)
        } else {
            t!("UI3-reclaim.reclaim.review_keep", object = object)
        })
    }

    #[inline(never)]
    pub(super) fn candidate_cards(
        &self,
        m: &UiModel,
        enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let heading = t!(
            "UI3-reclaim.reclaim.candidate_heading",
            count = m.store.reclaim.candidates.len()
        );

        let now = cx.background_executor().now();
        let origin = RepositionOrigin::new();
        let mut rows = Vec::with_capacity(self.candidates.rows.len());
        for (candidate, since) in &self.candidates.rows {
            let row = self.candidate_row(candidate, m, enabled && since.is_none(), cx);
            let key = SharedString::from(format!("cleanup-placement-{}", candidate.candidate_id));
            let row = if let Some(since) = since {
                let opacity = leaving_opacity(now.saturating_duration_since(*since), DELETE_FADE)
                    .unwrap_or(0.);
                div().opacity(opacity).child(row).into_any_element()
            } else {
                row
            };
            // Start recording positions during the fade. Scrolling and entering
            // the page do not by themselves move rows relative to one another.
            rows.push(if self.candidates.closing_gap_until.is_some() {
                theme_transition::reposition(
                    key,
                    Move::close_gap(),
                    &origin,
                    self.candidates.generation,
                    row,
                )
            } else {
                row
            });
        }
        let section = div()
            .id("reclaim-candidates-section")
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_semibold().child(heading.clone()))
            .child(
                div()
                    .text_sm()
                    .child(t!("UI3-reclaim.reclaim.candidate_help")),
            );
        section
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(origin.probe())
                    .children(rows),
            )
            .into_any_element()
    }

    fn context(&self, id: &str, epoch: u64, cx: &App) -> Option<AnyElement> {
        (epoch > 0).then(|| {
            status_badge(
                SharedString::from(format!("run-{id}")),
                Status::Neutral,
                t!("UI3-reclaim.reclaim.run", epoch = epoch),
                cx,
            )
        })
    }

    fn expand(&self, id: String, cx: &Context<Self>) -> AnyElement {
        let open = self.expanded.contains(&id);
        action_button(
            SharedString::from(format!("expand-{id}")),
            if open {
                t!("UI3-reclaim.reclaim.collapse")
            } else {
                t!("UI3-reclaim.reclaim.expand")
            },
            BtnStyle::new(ButtonVariant::Default, Size::Small)
                .icon(if open {
                    "fluent/chevron-up.svg"
                } else {
                    "fluent/chevron-down.svg"
                })
                .icon_only(),
            cx.listener(move |this, _, _, cx| {
                if !this.expanded.remove(&id) {
                    this.expanded.insert(id.clone());
                }
                cx.notify();
            }),
        )
    }

    #[inline(never)]
    fn candidate_row(
        &self,
        c: &Candidate,
        m: &UiModel,
        enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = &c.candidate_id;
        let mut badges = vec![status_badge(
            SharedString::from(format!("type-{id}")),
            Status::Neutral,
            kind(&c.kind),
            cx,
        )];
        if !c.instance_id.is_empty() {
            badges.push(status_badge(
                SharedString::from(format!("candidate-network-{id}")),
                Status::Informational,
                t!(
                    "UI3-reclaim.reclaim.from",
                    name = network(m, &c.instance_id, 0)
                ),
                cx,
            ));
        }
        let mut details = vec![];
        if self.expanded.contains(id) {
            details.push(technical(
                id,
                format!("[{}] {}\n{}", c.kind, c.identity, c.detail),
                cx,
            ));
        }
        let anchor = m
            .store
            .reclaim
            .candidates
            .iter()
            .find(|item| item.instance_id == c.instance_id && item.epoch == c.epoch)
            .filter(|item| item.candidate_id == *id)
            .and_then(|_| self.anchors.get(&(c.instance_id.clone(), c.epoch)))
            .cloned();
        div()
            .id(SharedString::from(format!("candidate-row-{id}")))
            .test_support()
            .aria_label(t!(
                "UI3-reclaim.reclaim.candidate_summary",
                kind = kind(&c.kind),
                identity = c.identity,
                origin = reason(c)
            ))
            .anchor_scroll(anchor)
            .child(
                DecisionCard {
                    icon: "fluent/broom.svg",
                    title: c.identity.clone().into(),
                    badges,
                    context: self.context(id, c.epoch, cx),
                    description: reason(c).into(),
                    actions: vec![
                        self.choices(id, false, enabled, cx),
                        self.expand(id.clone(), cx),
                    ],
                    details,
                }
                .render(self.narrow, cx),
            )
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn conflict_row(
        &self,
        c: &Conflict,
        enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = &c.conflict_id;
        let mut details = vec![];
        if self.expanded.contains(id) {
            for (label, value) in [
                (t!("UI3-reclaim.reclaim.expected"), &c.expected),
                (t!("UI3-reclaim.reclaim.found"), &c.found),
            ] {
                let value = if value.is_empty() {
                    t!("UI3-reclaim.reclaim.unspecified")
                } else {
                    value.as_str()
                };
                details.push(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().font_semibold().child(label))
                        .child(value.to_owned())
                        .into_any_element(),
                );
            }
            details.push(technical(id, format!("[{}] {}", c.kind, c.identity), cx));
        }
        div()
            .id(SharedString::from(format!("conflict-row-{id}")))
            .test_support()
            .aria_label(c.identity.clone())
            .child(
                DecisionCard {
                    icon: "fluent/warning.svg",
                    title: c.identity.clone().into(),
                    badges: vec![status_badge(
                        SharedString::from(format!("type-{id}")),
                        Status::Caution,
                        kind(&c.kind),
                        cx,
                    )],
                    context: None,
                    description: t!("UI3-reclaim.reclaim.conflict_reason").into(),
                    actions: vec![
                        self.choices(id, true, enabled, cx),
                        self.expand(id.clone(), cx),
                    ],
                    details,
                }
                .render(self.narrow, cx),
            )
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn instance_row(
        &self,
        i: &InstanceReclaim,
        m: &UiModel,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (status, badge) = match i.status() {
            ReclaimStatus::Clean => (t!("UI3-reclaim.reclaim.clean"), Status::Success),
            ReclaimStatus::InProgress => {
                (t!("UI3-reclaim.reclaim.in_progress"), Status::Informational)
            }
            ReclaimStatus::Quarantined => (t!("UI3-reclaim.reclaim.quarantined"), Status::Caution),
            ReclaimStatus::AwaitingConfirmation => (
                t!("UI3-reclaim.reclaim.awaiting_confirmation"),
                Status::Caution,
            ),
            _ => (t!("UI3-detail.network.unspecified"), Status::Neutral),
        };
        let id = format!("reclaim-instance-{}-{}", i.instance_id, i.epoch);
        let count = m
            .store
            .reclaim
            .candidates
            .iter()
            .filter(|c| c.instance_id == i.instance_id && c.epoch == i.epoch)
            .count();
        let mut actions = vec![];
        let mut details = vec![];
        let description = if count > 0 {
            if let Some(anchor) = self.anchors.get(&(i.instance_id.clone(), i.epoch)).cloned() {
                actions.push(action_button(
                    SharedString::from(format!("locate-{id}")),
                    t!("UI3-reclaim.reclaim.locate", count = count),
                    BtnStyle::new(ButtonVariant::Default, Size::Small),
                    move |_, window, cx| anchor.scroll_to(window, cx),
                ));
            }
            t!("UI3-reclaim.reclaim.pending", count = count)
        } else if i.status() == ReclaimStatus::InProgress {
            details.push(progress_bar(
                format!("progress-{id}"),
                status,
                None,
                ProgressState::Running,
                cx,
            ));
            t!("UI3-reclaim.reclaim.progress").to_string()
        } else if i.status() == ReclaimStatus::Clean {
            t!("UI3-reclaim.reclaim.clean_detail").to_string()
        } else {
            t!("UI3-reclaim.reclaim.paused").to_string()
        };
        if !self.page.restricted
            && matches!(
                i.status(),
                ReclaimStatus::Quarantined | ReclaimStatus::AwaitingConfirmation
            )
        {
            actions.push(self.retry(&i.instance_id, i.epoch, cx));
        }
        if !i.residues.is_empty() || !i.reason.is_empty() {
            actions.push(self.expand(id.clone(), cx));
            if self.expanded.contains(&id) {
                let mut lines = vec![i.reason.clone()];
                for r in &i.residues {
                    lines.push(t!(
                        "UI3-reclaim.reclaim.residue",
                        kind = kind(&r.kind),
                        identity = r.identity,
                        failures = r.failures
                    ));
                    if !r.last_error.is_empty() {
                        lines.push(r.last_error.clone());
                    }
                }
                details.push(technical(&id, lines.join("\n"), cx));
            }
        }
        let name = network(m, &i.instance_id, 0);
        div()
            .id(SharedString::from(id.clone()))
            .test_support()
            .aria_label(format!(
                "{} · {status}",
                network(m, &i.instance_id, i.epoch)
            ))
            .child(
                DecisionCard {
                    icon: "fluent/network-check.svg",
                    title: name.into(),
                    badges: vec![status_badge(
                        SharedString::from(format!("reclaim-status-{}-{}", i.instance_id, i.epoch)),
                        badge,
                        status,
                        cx,
                    )],
                    context: self.context(&id, i.epoch, cx),
                    description: description.into(),
                    actions,
                    details,
                }
                .render(self.narrow, cx),
            )
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn summary(
        &self,
        m: &UiModel,
        total: usize,
        drivers: usize,
        cx: &App,
    ) -> AnyElement {
        let report = &m.store.reclaim;
        let mut bar = div().flex().flex_wrap().gap_2();
        for (id, label, value, note) in [
            (
                "cleanup-networks",
                t!("UI3-reclaim.reclaim.instances"),
                report.instances.len(),
                t!("UI3-reclaim.reclaim.network_note"),
            ),
            (
                "cleanup-decisions",
                t!("UI3-reclaim.reclaim.decision"),
                total,
                t!("UI3-reclaim.reclaim.decision_note"),
            ),
            (
                "cleanup-protected",
                t!("UI3-reclaim.reclaim.protected"),
                drivers,
                t!("UI3-reclaim.reclaim.protected_note"),
            ),
        ] {
            bar = bar.child(if self.narrow {
                status_badge(id, Status::Neutral, format!("{label} · {value}"), cx)
            } else {
                stat_card_with_note(
                    id,
                    label.into(),
                    value.to_string().into(),
                    Some(note.into()),
                    cx,
                )
            });
        }
        bar.into_any_element()
    }

    #[inline(never)]
    pub(super) fn notes(
        &self,
        drivers: &[&Conflict],
        notes: &[Notice],
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut section = div()
            .id("reclaim-notes-section")
            .test_support()
            .flex()
            .flex_col()
            .gap_2();
        if !drivers.is_empty() {
            let names = drivers
                .iter()
                .map(|d| d.identity.strip_prefix("service ").unwrap_or(&d.identity))
                .collect::<Vec<_>>()
                .join(", ");
            section = section.child(settings_card_text(
                "cleanup-shared-drivers",
                Some("fluent/shield.svg"),
                t!("UI3-reclaim.reclaim.shared", names = names),
                Some(t!("UI3-reclaim.reclaim.shared_detail").into()),
                None,
                None,
                cx,
            ));
        }
        let mut items = vec![];
        let mut mappings = 0;
        let mut rules = 0;
        for (ix, n) in notes.iter().enumerate() {
            let diagnostic = host::notice(n);
            if warning(n) || n.code != "reclaim.note" {
                let severity = if warning(n) {
                    InfoSeverity::Warning
                } else {
                    InfoSeverity::Informational
                };
                let message = if n.code == "reclaim.unavailable" {
                    t!("UI3-reclaim.reclaim.unavailable").to_string()
                } else {
                    diagnostic.summary
                };
                section = section.child(
                    FluentInfoBar::new(("reclaim-note", ix), severity, message)
                        .details(diagnostic.details)
                        .status()
                        .render(cx),
                );
                continue;
            }
            let title =
                if n.message.starts_with("upnp_mapping ") && n.message.contains("expires 300s") {
                    mappings += 1;
                    t!("UI3-reclaim.reclaim.upnp").to_string()
                } else if n.message.starts_with("core binary ")
                    && n.message.contains("(win.program_firewall_rule ")
                    && n.message.ends_with("still open: Applied")
                {
                    rules += 1;
                    t!("UI3-reclaim.reclaim.firewall").to_string()
                } else {
                    diagnostic.summary
                };
            let id = format!("cleanup-note-{ix}");
            let mut line = div().flex().flex_col().gap_1().child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(title))
                    .child(self.expand(id.clone(), cx)),
            );
            if self.expanded.contains(&id) {
                line = line.child(technical(&id, n.message.clone(), cx));
            }
            items.push(line.into_any_element());
        }
        if !items.is_empty() {
            let expanded = self.expanded.contains("notes");
            section = section.child(settings_expander(
                "cleanup-notes",
                Some("fluent/document-text.svg"),
                t!("UI3-reclaim.reclaim.notes_count", count = items.len()),
                Some(
                    t!(
                        "UI3-reclaim.reclaim.notes_summary",
                        mappings = mappings,
                        rules = rules,
                        other = items.len() - rules - mappings
                    )
                    .into(),
                ),
                None,
                expanded,
                std::rc::Rc::new(cx.listener(|this, _, _, cx| {
                    if !this.expanded.remove("notes") {
                        this.expanded.insert("notes".into());
                    }
                    cx.notify();
                })),
                items,
                cx,
            ));
        }
        settings_section(
            t!("UI3-reclaim.reclaim.notes"),
            section.into_any_element(),
            cx,
        )
    }
}

fn technical(id: &str, text: String, cx: &App) -> AnyElement {
    div()
        .flex()
        .gap_2()
        .items_center()
        .border_t_1()
        .border_color(theme::card_stroke(cx))
        .pt_2()
        .child(div().flex_1().min_w_0().text_xs().child(text.clone()))
        .child(copy_button(
            format!("copy-{id}"),
            t!("UI3-reclaim.reclaim.copy"),
            t!("UI3-reclaim.reclaim.copied"),
            text,
        ))
        .into_any_element()
}

pub(super) fn warning(n: &Notice) -> bool {
    n.code == "reclaim.unavailable"
        || host::failed_sweep(n).is_some()
        || matches!(n.level(), NoticeLevel::Warning | NoticeLevel::Error)
}

pub(super) fn protected(c: &Conflict) -> bool {
    c.kind == "driver"
        && c.identity.strip_prefix("service ").is_some_and(|name| {
            name.eq_ignore_ascii_case("wintun") || name.eq_ignore_ascii_case("WinDivert")
        })
        && ((c.expected.is_empty() && c.found.is_empty())
            || (c.expected == "service absent before kernel start"
                && c.found == "shared driver service already present before kernel start"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_preexisting_driver_records_are_protected() {
        let mut c = Conflict {
            kind: "driver".into(),
            identity: "service wintun".into(),
            ..Default::default()
        };
        assert!(protected(&c));
        c.identity = "service WinDivert".into();
        c.expected = "service absent before kernel start".into();
        c.found = "shared driver service already present before kernel start".into();
        assert!(protected(&c));
        c.found = "changed service".into();
        assert!(!protected(&c));
        c.identity = "service other".into();
        c.expected.clear();
        c.found.clear();
        assert!(!protected(&c));
    }
}
