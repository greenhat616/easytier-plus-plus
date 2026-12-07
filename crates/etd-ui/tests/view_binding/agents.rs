//! Fake-backend view-binding tests and offscreen captures for the AI Agents page.

use super::harness::{FakeInstaller, FakeTray, TestHarness, connected_store};
use etd_contract::{HostMode, capability};
use etd_ui::pages::agents::{
    AgentEntry, AgentKind, AgentSkillState, AgentsBackend, AgentsSnapshot, CliPathInfo,
};
use gpui_kit::{AppContext as _, TestAppContext, px, test::TestWindowExt as _};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct FakeAgentsBackend {
    state: Arc<Mutex<FakeState>>,
}

struct FakeState {
    next_load: Result<AgentsSnapshot, String>,
    installs: Vec<(AgentKind, bool)>,
}

impl FakeAgentsBackend {
    fn new(snapshot: AgentsSnapshot) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                next_load: Ok(snapshot),
                installs: Vec::new(),
            })),
        }
    }

    fn failing(reason: &str) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                next_load: Err(reason.to_owned()),
                installs: Vec::new(),
            })),
        }
    }

    fn set_result(&self, result: Result<AgentsSnapshot, String>) {
        self.state.lock().unwrap().next_load = result;
    }

    fn installs(&self) -> Vec<(AgentKind, bool)> {
        self.state.lock().unwrap().installs.clone()
    }
}

impl AgentsBackend for FakeAgentsBackend {
    fn load(&self) -> Result<AgentsSnapshot, String> {
        self.state.lock().unwrap().next_load.clone()
    }

    fn install(&self, agent: AgentKind, force: bool) -> Result<AgentsSnapshot, String> {
        let mut guard = self.state.lock().unwrap();
        guard.installs.push((agent, force));
        if let Ok(snapshot) = &mut guard.next_load {
            let source = snapshot.source.clone();
            if let Some(entry) = snapshot.agents.iter_mut().find(|a| a.agent == agent) {
                entry.state = AgentSkillState::Linked;
                entry.target = Some(source);
            }
        }
        guard.next_load.clone()
    }
}

fn windows_snapshot(on_path: bool, states: [AgentSkillState; 3]) -> AgentsSnapshot {
    let source = r"C:\Program Files\Easytier++\skills\edpp-ctl".to_owned();
    let entry = |agent: AgentKind, dir: &str, state: AgentSkillState| AgentEntry {
        agent,
        skills_dir: dir.to_owned(),
        link_path: format!(r"{dir}\edpp-ctl"),
        state,
        target: match state {
            AgentSkillState::Linked => Some(source.clone()),
            AgentSkillState::BrokenLink => Some(r"C:\Old\Easytier++\skills\edpp-ctl".to_owned()),
            AgentSkillState::ForeignLink => Some(r"D:\custom\skills\edpp-ctl".to_owned()),
            _ => None,
        },
    };
    AgentsSnapshot {
        cli: CliPathInfo {
            on_path,
            executable: r"C:\Program Files\Easytier++\edpp-ctl.exe".to_owned(),
            install_dir: r"C:\Program Files\Easytier++".to_owned(),
            resolved: on_path.then(|| r"C:\Program Files\Easytier++\edpp-ctl.exe".to_owned()),
        },
        source: source.clone(),
        agents: vec![
            entry(
                AgentKind::Claude,
                r"C:\Users\alex\.claude\skills",
                states[0],
            ),
            entry(AgentKind::Codex, r"C:\Users\alex\.codex\skills", states[1]),
            entry(
                AgentKind::Agents,
                r"C:\Users\alex\.agents\skills",
                states[2],
            ),
        ],
    }
}

#[gpui_kit::test]
fn pro_footer_nav_places_agents_above_settings_and_renders_cli_guidance(cx: &mut TestAppContext) {
    let (tray, _, _) = FakeTray::available();
    let (installer, _) = FakeInstaller::ok();
    let harness = TestHarness::new(cx, Box::new(tray), installer, false);
    harness.push_store(connected_store(&[capability::INSTANCES]), cx);
    let backend = Arc::new(FakeAgentsBackend::new(windows_snapshot(
        false,
        [
            AgentSkillState::Linked,
            AgentSkillState::NotInstalled,
            AgentSkillState::CopyOutdated,
        ],
    )));
    cx.update(|cx| harness.controller.set_agents_backend(backend.clone(), cx));
    cx.run_until_parked();

    cx.simulate_window_resize(harness.window, gpui_kit::size(px(1200.), px(860.)));
    cx.update_window(harness.window, |_, window, cx| {
        window.render_frame(cx);
        let agents_nav = window.find("nav-agents").bounds();
        let settings_nav = window.find("pro-settings").bounds();
        assert!(
            agents_nav.bottom() <= settings_nav.top(),
            "AI Agents footer item must sit above Settings: agents={agents_nav:?} settings={settings_nav:?}"
        );

        window.click("nav-agents", cx);
        window.render_frame(cx);
        assert!(window.find("agents-page").visible());
        assert_eq!(window.find("nav-agents").selected(), Some(true));

        // Not on PATH: expander opens automatically with system way first, PowerShell second.
        let system_row = window.find("agents-path-system").bounds();
        let ps_row = window.find("agents-path-powershell").bounds();
        let try_row = window.find("agents-path-try").bounds();
        assert!(system_row.bottom() <= ps_row.top());
        assert!(ps_row.bottom() <= try_row.top());

        // Copy system install dir into clipboard.
        window.click("agents-copy-install-dir", cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()),
            Some(r"C:\Program Files\Easytier++".to_owned())
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn simple_settings_root_shows_agents_first_and_navigates_with_back(cx: &mut TestAppContext) {
    let harness = super::simple::harness(cx);
    let backend = Arc::new(FakeAgentsBackend::new(windows_snapshot(
        true,
        [
            AgentSkillState::Linked,
            AgentSkillState::CopyCurrent,
            AgentSkillState::ConflictDir,
        ],
    )));
    cx.update(|cx| harness.controller.set_agents_backend(backend, cx));
    cx.run_until_parked();

    cx.update_window(harness.window, |_, window, cx| {
        window.click("simple-settings", cx);
        window.render_frame(cx);
        let agents_card = window.find("settings-agents").bounds();
        let name_card = window.find("settings-name").bounds();
        assert!(
            agents_card.bottom() <= name_card.top(),
            "AI Agents card must come before Identity on Simple Settings root"
        );

        window.click("settings-agents", cx);
        window.render_frame(cx);
        assert!(window.find("agents-page").visible());
        // On PATH: CLI expander is collapsed by default.
        assert!(window.try_find("agents-path-system").is_none());
        // ConflictDir never renders an install/repair button.
        assert!(window.try_find("agents-action-agents").is_none());
        // Linked and CopyCurrent both render the installed badge.
        assert!(window.find("agents-installed-claude").visible());
        assert!(window.find("agents-installed-codex").visible());

        window.click("simple-settings-back", cx);
        window.render_frame(cx);
        assert!(window.find("settings-agents").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn agent_actions_cover_install_refresh_repair_and_foreign_link_confirmation(
    cx: &mut TestAppContext,
) {
    let (tray, _, _) = FakeTray::available();
    let (installer, _) = FakeInstaller::ok();
    let harness = TestHarness::new(cx, Box::new(tray), installer, false);
    let mut store = connected_store(&[capability::INSTANCES]);
    store.negotiated.as_mut().unwrap().host_mode = HostMode::User;
    harness.push_store(store, cx);

    let backend = Arc::new(FakeAgentsBackend::new(windows_snapshot(
        true,
        [
            AgentSkillState::NotInstalled,
            AgentSkillState::BrokenLink,
            AgentSkillState::ForeignLink,
        ],
    )));
    cx.update(|cx| harness.controller.set_agents_backend(backend.clone(), cx));
    cx.run_until_parked();

    cx.simulate_window_resize(harness.window, gpui_kit::size(px(1200.), px(900.)));
    cx.update_window(harness.window, |_, window, cx| {
        window.click("nav-agents", cx);
        window.render_frame(cx);

        // Install NotInstalled directly without force.
        window.click("agents-action-claude", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(backend.installs(), [(AgentKind::Claude, false)]);

    // Repair BrokenLink directly without force.
    cx.update_window(harness.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("agents-installed-claude").visible());
        window.click("agents-action-codex", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        backend.installs(),
        [(AgentKind::Claude, false), (AgentKind::Codex, false)]
    );

    // Repair ForeignLink must open confirmation dialog first and NOT call install yet.
    cx.update_window(harness.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("agents-action-agents", cx);
        window.render_frame(cx);
        assert!(window.find("agents-replace-confirm").visible());
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(backend.installs().len(), 2);

    // Confirming replaces the link with force = true.
    cx.update_window(harness.window, |_, window, cx| {
        window.click("agents-replace-confirm-primary", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        backend.installs(),
        [
            (AgentKind::Claude, false),
            (AgentKind::Codex, false),
            (AgentKind::Agents, true),
        ]
    );
    cx.update_window(harness.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("agents-installed-agents").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn load_failure_shows_error_bar_and_recovers_on_retry(cx: &mut TestAppContext) {
    let (tray, _, _) = FakeTray::available();
    let (installer, _) = FakeInstaller::ok();
    let harness = TestHarness::new(cx, Box::new(tray), installer, false);
    harness.push_store(connected_store(&[capability::INSTANCES]), cx);

    let backend = Arc::new(FakeAgentsBackend::failing("edpp-ctl binary missing"));
    cx.update(|cx| harness.controller.set_agents_backend(backend.clone(), cx));
    cx.run_until_parked();

    cx.simulate_window_resize(harness.window, gpui_kit::size(px(1200.), px(860.)));
    cx.update_window(harness.window, |_, window, cx| {
        window.click("nav-agents", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(harness.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("agents-load-error").visible());
        assert!(window.find("agents-cli-retry").visible());
    })
    .unwrap();

    backend.set_result(Ok(windows_snapshot(
        true,
        [
            AgentSkillState::Linked,
            AgentSkillState::NotInstalled,
            AgentSkillState::NotInstalled,
        ],
    )));
    cx.update_window(harness.window, |_, window, cx| {
        window.click("agents-cli-retry", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(harness.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("agents-load-error").is_none());
        assert!(window.find("agents-installed-claude").visible());
    })
    .unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn capture_agents_screenshots() {
    use etd_app::{AppBridge, ui_prefs::UiMode};
    use etd_ui::{MainView, UiController};
    use gpui_kit::{
        AppContext as _, Bounds, HeadlessAppContext, WindowBounds, WindowOptions,
        component::{Theme, ThemeMode},
        platform::{current_headless_renderer, current_platform},
        size,
    };
    use std::path::PathBuf;

    let output =
        PathBuf::from(std::env::var_os("GALLERY_SCREENSHOT_DIR").expect("GALLERY_SCREENSHOT_DIR"));
    std::fs::create_dir_all(&output).unwrap();

    for locale in ["en", "zh-CN"] {
        etd_ui::i18n::init(Some(locale));
        for (theme_name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            // Pro mode captures (1200x900).
            let mut cx = HeadlessAppContext::with_platform(
                current_platform(true).text_system(),
                Arc::new(etd_ui::assets::FluentAssets),
                current_headless_renderer,
            );
            let (cmd_tx, _cmd_rx) = async_channel::unbounded();
            let (_state_tx, state_rx) = async_channel::bounded(1);
            let bridge = AppBridge {
                commands: cmd_tx,
                states: state_rx,
            };
            let (tray, _, _) = FakeTray::available();
            let (installer, _) = FakeInstaller::ok();
            let backend = Arc::new(FakeAgentsBackend::new(windows_snapshot(
                false,
                [
                    AgentSkillState::Linked,
                    AgentSkillState::NotInstalled,
                    AgentSkillState::CopyOutdated,
                ],
            )));
            let (open, controller) = cx.update(|cx| {
                gpui_kit::init(cx);
                etd_ui::theme::install_palette(cx);
                Theme::change(mode, None, cx);
                let controller = UiController::new_for_window(
                    bridge,
                    None,
                    Box::new(tray),
                    installer,
                    false,
                    std::rc::Rc::new(|_| {}),
                    cx,
                );
                controller.apply_store(connected_store(&[capability::INSTANCES]), cx);
                controller.set_agents_backend(backend.clone(), cx);
                cx.set_reduce_motion(true);
                let view_controller = controller.clone();
                let open = gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Default::default(),
                            size: size(px(1200.), px(900.)),
                        })),
                        focus: false,
                        show: false,
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| MainView::new(view_controller, window, cx)),
                );
                (open, controller)
            });
            let (handle, _) = cx.foreground_executor().block_test(open).unwrap();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.click("nav-agents", cx);
                window.render_frame(cx);
                assert!(window.find("agents-page").visible());
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.capture_screenshot(handle)
                .unwrap()
                .save(output.join(format!("agents-pro-not-on-path-{locale}-{theme_name}.png")))
                .unwrap();

            // On PATH + User host warning + Broken/Foreign/Conflict states.
            let mut user_store = connected_store(&[capability::INSTANCES]);
            user_store.negotiated.as_mut().unwrap().host_mode = HostMode::User;
            backend.set_result(Ok(windows_snapshot(
                true,
                [
                    AgentSkillState::BrokenLink,
                    AgentSkillState::ForeignLink,
                    AgentSkillState::ConflictDir,
                ],
            )));
            cx.update(|cx| {
                controller.apply_store(user_store, cx);
                controller.refresh_agents(cx);
            });
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.capture_screenshot(handle)
                .unwrap()
                .save(output.join(format!("agents-pro-on-path-{locale}-{theme_name}.png")))
                .unwrap();

            // Foreign link confirmation dialog.
            cx.update_window(handle, |_, window, cx| {
                window.click("agents-action-codex", cx);
                window.render_frame(cx);
                assert!(window.find("agents-replace-confirm").visible());
            })
            .unwrap();
            cx.capture_screenshot(handle)
                .unwrap()
                .save(output.join(format!("agents-pro-confirm-{locale}-{theme_name}.png")))
                .unwrap();

            // Simple mode captures (360x720).
            let mut simple_cx = HeadlessAppContext::with_platform(
                current_platform(true).text_system(),
                Arc::new(etd_ui::assets::FluentAssets),
                current_headless_renderer,
            );
            let (cmd_tx, _cmd_rx) = async_channel::unbounded();
            let (_state_tx, state_rx) = async_channel::bounded(1);
            let bridge = AppBridge {
                commands: cmd_tx,
                states: state_rx,
            };
            let (tray, _, _) = FakeTray::available();
            let (installer, _) = FakeInstaller::ok();
            let simple_backend = Arc::new(FakeAgentsBackend::new(windows_snapshot(
                true,
                [
                    AgentSkillState::Linked,
                    AgentSkillState::NotInstalled,
                    AgentSkillState::CopyOutdated,
                ],
            )));
            let simple_open = simple_cx.update(|cx| {
                gpui_kit::init(cx);
                etd_ui::theme::install_palette(cx);
                Theme::change(mode, None, cx);
                let controller = UiController::new_for_window(
                    bridge,
                    None,
                    Box::new(tray),
                    installer,
                    false,
                    std::rc::Rc::new(|_| {}),
                    cx,
                );
                controller.model.update(cx, |m, _| {
                    m.mode = Some(UiMode::Simple);
                    m.simple_settings = true;
                });
                controller.apply_store(connected_store(&[capability::INSTANCES]), cx);
                controller.set_agents_backend(simple_backend, cx);
                cx.set_reduce_motion(true);
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Default::default(),
                            size: size(px(360.), px(720.)),
                        })),
                        focus: false,
                        show: false,
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| MainView::new(controller, window, cx)),
                )
            });
            let (simple_handle, _) = simple_cx
                .foreground_executor()
                .block_test(simple_open)
                .unwrap();
            simple_cx.run_until_parked();
            simple_cx
                .update_window(simple_handle, |_, window, cx| {
                    window.render_frame(cx);
                    assert!(window.find("settings-agents").visible());
                })
                .unwrap();
            simple_cx
                .capture_screenshot(simple_handle)
                .unwrap()
                .save(output.join(format!("agents-simple-root-{locale}-{theme_name}.png")))
                .unwrap();

            simple_cx
                .update_window(simple_handle, |_, window, cx| {
                    window.click("settings-agents", cx);
                    window.render_frame(cx);
                })
                .unwrap();
            simple_cx.run_until_parked();
            simple_cx
                .update_window(simple_handle, |_, window, cx| {
                    window.render_frame(cx);
                    assert!(window.find("agents-page").visible());
                })
                .unwrap();
            simple_cx
                .capture_screenshot(simple_handle)
                .unwrap()
                .save(output.join(format!("agents-simple-page-{locale}-{theme_name}.png")))
                .unwrap();
        }
    }
    etd_ui::i18n::init(Some("en"));
}
