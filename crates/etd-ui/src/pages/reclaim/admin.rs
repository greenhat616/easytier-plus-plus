//! Windows-only administrator confirmation. No primary-window IPC, profile
//! files, tray, host launch, or decisions supplied on the command line.
use super::{ReportPage, ReportView};
use crate::{
    UiModel,
    composition::{LocalGrpcClientFactory, WindowsElevationStarter},
    i18n::t,
    kit::ui::{FluentInfoBar, InfoSeverity},
    model::Section,
};
use etd_app::{
    AppRuntime, AppServices, HostLauncher, HostTarget, LaunchError, OperationKind, OperationStatus,
    Profile, ProfileError, ProfileStore, UserCommand,
    launcher_session::{ElevatedSessionConfig, ElevationStarter, StartError},
    launcher_user::ServiceHostConfig,
    ui_prefs::UiMode,
};
use etd_contract::{HostMode, Role};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    TitlebarOptions, Window, WindowOptions,
};
use std::{rc::Rc, sync::Arc};

const SWITCH: &str = "--confirm-cleanup";

fn valid_stream(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn request(mode: HostMode, stream: &str) -> Result<(), StartError> {
    let mode = match mode {
        HostMode::Service => "service",
        HostMode::ElevatedSession => "session",
        _ => return Err(StartError::Cancelled),
    };
    let exe = std::env::current_exe().map_err(StartError::Failed)?;
    WindowsElevationStarter
        .start_with_consent(&exe, &[SWITCH, mode, stream])
        .map(|_| ())
}

impl ReportView {
    pub(super) fn prompt(&mut self, mode: HostMode, cx: &mut Context<Self>) {
        let m = self.page.model.read(cx);
        let Some(n) = m.store.negotiated.as_ref() else {
            return;
        };
        if self.prompting
            || m.is_elevated
            || !self.page.active(m, cx)
            || mode != n.host_mode
            || !valid_stream(&n.stream_id)
            || m.store.unverified_host.is_some()
        {
            return;
        }
        let stream = n.stream_id.clone();
        self.prompting = true;
        self.elevation_error = None;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { request(mode, &stream) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.prompting = false;
                this.elevation_error = result.err().map(|e| match e {
                    StartError::Cancelled => t!("UI3-reclaim.reclaim.declined"),
                    _ => t!("UI3-reclaim.reclaim.failed"),
                });
                cx.notify();
            });
        })
        .detach();
    }
}

struct Existing(HostTarget);
#[async_trait::async_trait]
impl HostLauncher for Existing {
    async fn probe(&self) -> Result<Option<HostTarget>, LaunchError> {
        Ok(Some(self.0.clone()))
    }
    async fn ensure(&self, want: HostMode) -> Result<HostTarget, LaunchError> {
        if want == self.0.mode {
            Ok(self.0.clone())
        } else {
            Err(LaunchError::Unsupported(want))
        }
    }
}
impl ProfileStore for Existing {
    fn load(&self) -> Result<Vec<Profile>, ProfileError> {
        Ok(vec![])
    }
    fn save(&self, _: &[Profile]) -> Result<(), ProfileError> {
        Err(ProfileError::Io("read-only cleanup window".into()))
    }
}

fn target(mode: &str) -> Option<HostTarget> {
    match mode {
        "service" => {
            let cfg = ServiceHostConfig::standard(crate::composition::installed_service_binary()?);
            Some(HostTarget {
                mode: HostMode::Service,
                endpoint: cfg.endpoint,
                expectation: cfg.expectation,
            })
        }
        "session" => Some(
            ElevatedSessionConfig::standard(crate::composition::sibling_host_binary()?)
                .ok()?
                .target(),
        ),
        _ => None,
    }
}

/// Consume even malformed helper invocations before the invitation handler.
/// Only the verified host with the original event stream can enable decisions.
pub fn run_if_requested() -> bool {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args.first().is_some_and(|a| a == SWITCH) {
        return false;
    }
    let [_, mode, stream] = args.as_slice() else {
        return true;
    };
    let Some(stream) = stream
        .to_str()
        .filter(|s| valid_stream(s))
        .map(str::to_owned)
    else {
        return true;
    };
    if !crate::is_process_elevated() {
        return true;
    }
    let Some(target) = mode.to_str().and_then(target) else {
        return true;
    };
    let mode = target.mode;
    let existing = Arc::new(Existing(target));
    let services = AppServices {
        launcher: existing.clone(),
        profiles: existing,
        clients: Arc::new(LocalGrpcClientFactory::default()),
    };
    let Ok((bridge, runtime)) = AppRuntime::start(services, Default::default()) else {
        return true;
    };
    crate::i18n::init(None);
    gpui_kit::application()
        .with_assets(crate::assets::FluentAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            crate::theme::init_gallery(crate::preferences::ThemePreference::FollowSystem, cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(t!("UI3-reclaim.reclaim.admin_title").into()),
                    ..Default::default()
                }),
                show: true,
                focus: true,
                ..Default::default()
            };
            let open = gpui_kit::open_window(options, cx, move |window, cx| {
                crate::theme::bind_window(window, cx);
                window.on_window_should_close(cx, |_, cx| {
                    cx.quit();
                    true
                });
                let model = cx.new(|_| {
                    let mut m = UiModel::new(true);
                    m.mode = Some(UiMode::Pro);
                    m
                });
                let _ = bridge.commands.try_send(UserCommand::AutoConnect);
                let states = bridge.states;
                let commands = bridge.commands;
                cx.new(move |cx: &mut Context<Cleanup>| {
                    cx.spawn(async move |this, cx| {
                        while let Ok(store) = states.recv().await {
                            let accepted = store.operations.iter().any(|op| {
                                op.kind == OperationKind::ResolveCandidates
                                    && matches!(op.status, OperationStatus::Accepted(_))
                            });
                            if this
                                .update(cx, |this, cx| {
                                    if accepted {
                                        cx.quit();
                                        return;
                                    }
                                    this.model.update(cx, |m, cx| {
                                        m.apply_store(store);
                                        m.active_section = if authorized(m, this.mode, &this.stream)
                                        {
                                            Section::Reclaim
                                        } else {
                                            Section::Instances
                                        };
                                        cx.notify()
                                    });
                                    cx.notify();
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                    Cleanup {
                        model,
                        mode,
                        stream,
                        commands,
                        _runtime: runtime,
                    }
                })
            });
            cx.spawn(async move |cx| {
                if open.await.is_err() {
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
    true
}

fn authorized(m: &UiModel, mode: HostMode, stream: &str) -> bool {
    m.store
        .negotiated
        .as_ref()
        .is_some_and(|n| n.host_mode == mode && n.stream_id == stream && n.role == Role::Admin)
        && m.can_resolve_candidates()
}

struct Cleanup {
    model: Entity<UiModel>,
    mode: HostMode,
    stream: String,
    commands: async_channel::Sender<UserCommand>,
    _runtime: AppRuntime,
}

impl Render for Cleanup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let store = &m.store;
        let bg = crate::theme::chrome_fill(
            cx,
            gpui_kit::component::ActiveTheme::theme(&**cx).background,
        );
        let mut root = crate::i18n::root().size_full().flex().flex_col().bg(bg);
        if !authorized(m, self.mode, &self.stream) {
            if store.negotiated.is_none()
                && matches!(
                    store.link,
                    etd_app::HostLink::Connecting | etd_app::HostLink::Idle
                )
            {
                return root
                    .p_4()
                    .child(crate::kit::progress::loading_state(
                        "admin-state",
                        t!("UI3-reclaim.reclaim.waiting"),
                        cx,
                    ))
                    .into_any_element();
            }
            return root
                .p_4()
                .child(
                    FluentInfoBar::new(
                        "admin-state",
                        InfoSeverity::Error,
                        t!("UI3-reclaim.reclaim.host_changed"),
                    )
                    .render(cx),
                )
                .into_any_element();
        }
        if let Some(op) = store
            .operations
            .iter()
            .rev()
            .find(|op| op.kind == OperationKind::ResolveCandidates)
        {
            if matches!(
                op.status,
                OperationStatus::Queued | OperationStatus::Sending
            ) {
                return root
                    .p_4()
                    .child(crate::kit::progress::loading_state(
                        "admin-submitting",
                        t!("UI3-reclaim.reclaim.submitting"),
                        cx,
                    ))
                    .into_any_element();
            }
            root = root.child(
                gpui_kit::div().px_4().pt_4().child(
                    FluentInfoBar::new(
                        "admin-failed",
                        InfoSeverity::Error,
                        t!("UI3-reclaim.reclaim.submit_failed"),
                    )
                    .render(cx),
                ),
            );
        }
        let tx = self.commands.clone();
        root.child(ReportPage {
            model: self.model.clone(),
            send: Rc::new(move |cmd| {
                matches!(
                    cmd,
                    UserCommand::Refresh | UserCommand::ResolveCandidates { .. }
                ) && tx.try_send(cmd).is_ok()
            }),
            restricted: true,
            parent_scroll: None,
            compact: false,
            diagnosis: None,
        })
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use etd_contract::{HostPhase, Negotiated, capability};

    #[test]
    fn only_the_original_admin_stream_can_review() {
        let stream = "12345678-1234-1234-1234-123456789abc";
        assert!(valid_stream(stream));
        assert!(!valid_stream(&format!("{stream} --delete")));
        let mut m = UiModel::new(true);
        m.store = etd_app::StateStore {
            link: etd_app::HostLink::Connected,
            sync: etd_app::SyncState::Synced,
            phase: HostPhase::Serving,
            connection_generation: Some(1),
            cursor: Some(etd_contract::EventCursor {
                stream_id: stream.into(),
                ..Default::default()
            }),
            negotiated: Some(Negotiated {
                major: etd_contract::VERSION_MAJOR,
                minor: etd_contract::VERSION_MINOR,
                capabilities: vec![
                    capability::INSTANCES.into(),
                    capability::RECLAIM.into(),
                    capability::RECLAIM_CANDIDATES.into(),
                ],
                role: Role::Admin,
                host_mode: HostMode::Service,
                host_phase: HostPhase::Serving,
                host_build: "test".into(),
                stream_id: stream.into(),
            }),
            ..Default::default()
        };
        assert!(authorized(&m, HostMode::Service, stream));
        assert!(!authorized(&m, HostMode::ElevatedSession, stream));
        assert!(!authorized(&m, HostMode::Service, "another"));
        m.store.negotiated.as_mut().unwrap().role = Role::Control;
        assert!(!authorized(&m, HostMode::Service, stream));
    }
}
