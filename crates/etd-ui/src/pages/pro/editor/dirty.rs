//! Compare the whole draft to its loaded baseline before a portable import or
//! navigation can discard the editor. Public controls and secret choice metadata
//! enter `draft_baseline`; write-only replacement input entities are observed
//! and checked only for non-emptiness without copying or retaining their values.
use super::NetworkEditorState;
use crate::{
    kit::{date_picker::DatePicker, token_input::TokenInput},
    shell::MainView,
};
use gpui_kit::{
    App, Context, Entity, EntityId, SharedString, Subscription, component::input::InputState,
};
use std::fmt::Debug;

#[derive(Default)]
pub(super) struct DraftScan {
    values: Vec<SharedString>,
    inputs: Vec<Entity<InputState>>,
    tokens: Vec<Entity<TokenInput>>,
    dates: Vec<Entity<DatePicker>>,
    /// True if any write-only secret replacement input currently contains
    /// unsubmitted text. Never copies or stores secret text into baselines.
    has_secret_input: bool,
}

impl DraftScan {
    pub(super) fn scalar(&mut self, value: impl Debug) {
        // Only flags, choices, counts, dates and public identity metadata.
        self.values.push(format!("{value:?}").into());
    }

    pub(super) fn input(&mut self, entity: &Entity<InputState>, cx: &App) {
        self.values.push(entity.read(cx).value());
        self.inputs.push(entity.clone());
    }

    pub(super) fn secret_input(&mut self, entity: Option<&Entity<InputState>>, cx: &App) {
        if let Some(entity) = entity {
            if !entity.read(cx).value().is_empty() {
                self.has_secret_input = true;
            }
            self.inputs.push(entity.clone());
        }
    }

    pub(super) fn tokens(&mut self, entity: &Entity<TokenInput>, cx: &App) {
        let tokens = entity.read(cx);
        self.scalar(tokens.values().len());
        self.values.extend(tokens.values().iter().cloned());
        self.input(tokens.draft_input(), cx);
        self.tokens.push(entity.clone());
    }

    pub(super) fn date(&mut self, entity: &Entity<DatePicker>, cx: &App) {
        self.scalar(entity.read(cx).value());
        self.dates.push(entity.clone());
    }
}

#[derive(Default)]
pub(super) struct DraftObservers {
    ids: Vec<EntityId>,
    subscriptions: Vec<Subscription>,
}

impl DraftObservers {
    fn refresh(&mut self, scan: DraftScan, cx: &mut Context<MainView>) {
        let ids = scan
            .inputs
            .iter()
            .map(Entity::entity_id)
            .chain(scan.tokens.iter().map(Entity::entity_id))
            .chain(scan.dates.iter().map(Entity::entity_id))
            .collect::<Vec<_>>();
        if self.ids == ids {
            return;
        }
        self.ids = ids;
        self.subscriptions.clear();
        // Observing entities rather than only Enter/submission also catches
        // invalid or still-pending text, while focus changes don't alter the stamp.
        for entity in &scan.inputs {
            self.subscriptions
                .push(cx.observe(entity, |_, _, cx| cx.notify()));
        }
        for entity in &scan.tokens {
            self.subscriptions
                .push(cx.observe(entity, |_, _, cx| cx.notify()));
        }
        for entity in &scan.dates {
            self.subscriptions
                .push(cx.observe(entity, |_, _, cx| cx.notify()));
        }
    }
}

pub(super) struct LocalSave {
    request: etd_contract::RequestId,
    baseline: Vec<SharedString>,
}

impl NetworkEditorState {
    pub(crate) fn track_local_save(&mut self, request: etd_contract::RequestId, cx: &App) {
        self.local_saved = false;
        self.local_save = Some(LocalSave {
            request,
            baseline: self.scan_draft(cx).values,
        });
    }

    pub(crate) fn finish_local_save(&mut self, store: &etd_app::StateStore) {
        if let Some(save) = &mut self.local_save
            && store.saved_profile_request.as_ref() == Some(&save.request)
        {
            // Preserve later edits and all write-only input for a subsequent Apply.
            self.draft_baseline = std::mem::take(&mut save.baseline);
            self.local_save = None;
            self.local_saved = true;
        }
    }

    fn scan_draft(&self, cx: &App) -> DraftScan {
        let mut scan = DraftScan::default();
        scan.scalar(self.secret.mode());
        scan.secret_input(self.secret.replacement(), cx);
        scan.scalar(self.text.len());
        for (key, input) in &self.text {
            scan.scalar(key);
            scan.input(input, cx);
        }
        scan.scalar(&self.toggles);
        scan.scalar(self.compression);
        scan.scalar(self.log_level.unwrap_or(self.original.console_log_level));
        for endpoints in [&self.peers, &self.listeners] {
            scan.scalar(endpoints.len());
            for row in endpoints {
                scan.scalar(&row.original);
                scan.scalar(row.clear);
                scan.input(&row.value, cx);
            }
        }
        scan.scalar(self.forwards.len());
        for row in &self.forwards {
            scan.scalar(row.protocol);
            scan.input(&row.bind, cx);
            scan.input(&row.destination, cx);
            scan.input(&row.comment, cx);
        }
        scan.tokens(&self.proxy_cidrs, cx);
        scan.tokens(&self.exit_nodes, cx);
        // The composer holds an unfinished endpoint until Add or Cancel.
        scan.scalar(self.show_peer_composer);
        self.extended.scan_draft(&mut scan, cx);
        self.dns.scan_draft(&mut scan, cx);
        self.acl.scan_draft(&mut scan, cx);
        self.wireguard.scan_draft(&mut scan, cx);
        scan
    }

    pub(super) fn capture_draft_baseline(&mut self, cx: &App) {
        self.draft_baseline = self.scan_draft(cx).values;
        self.draft_observers = DraftObservers::default();
    }

    pub(super) fn has_unsaved_changes(&self, cx: &App) -> bool {
        self.scan_draft(cx).values != self.draft_baseline
    }

    /// True when leaving the editor would discard either unsaved public edits
    /// or unsubmitted write-only secret input (including after a local save,
    /// which omits secrets).
    pub(crate) fn has_unsaved_leave_changes(&self, cx: &App) -> bool {
        let scan = self.scan_draft(cx);
        scan.has_secret_input || scan.values != self.draft_baseline
    }

    pub(crate) fn observe_draft_changes(&mut self, cx: &mut Context<MainView>) {
        let scan = self.scan_draft(cx);
        self.draft_observers.refresh(scan, cx);
    }

    pub(crate) fn stop_observing_draft(&mut self) {
        self.draft_observers = DraftObservers::default();
    }
}
