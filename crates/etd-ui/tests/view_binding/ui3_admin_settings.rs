//! The professional S4/F6 surface uses fake desktop ports and a verified host snapshot.
use super::harness::{FakeInstaller, FakeTray, TestHarness, click_scrolled, connected_store};
use etd_app::UserCommand;
use etd_contract::{EventCursor, HostPhase, Role, capability};
use etd_ui::Section;
use gpui_kit::{AppContext as _, TestAppContext, test::TestWindowExt as _};
use std::sync::atomic::Ordering;

#[gpui_kit::test]
fn settings_preserves_log_navigation_and_locks_changes_after_a_permission_change(
    cx: &mut TestAppContext,
) {
    let (tray, _, _) = FakeTray::available();
    let (installer, installs) = FakeInstaller::ok();
    let h = TestHarness::new(cx, Box::new(tray), installer, false);
    cx.update(|cx| cx.set_reduce_motion(true));
    let mut store = connected_store(&[
        capability::INSTANCES,
        capability::LOGS,
        capability::ADMIN_PURGE,
    ]);
    store.cursor = Some(EventCursor {
        stream_id: "stream-1".into(),
        seq: 1,
    });
    store.connection_generation = Some(1);
    h.push_store(store.clone(), cx);
    cx.update_window(h.window, |_, w, cx| {
        w.click("pro-settings", cx);
        assert!(w.find("pro-admin-settings").visible());
        for id in [
            "settings-launch-at-login",
            "settings-member-notifications",
            "pro-settings-close-to-tray",
            "settings-about-build",
        ] {
            assert!(w.try_find(id).is_some(), "{id}");
        }
        assert_ne!(w.find("theme-1").disabled(), Some(true));
        assert_ne!(w.find("pro-purge-data").disabled(), Some(true));
        click_scrolled(w, "pro-settings-page", "pro-purge-data", cx);
        w.click("pro-purge-confirm-close", cx);
        click_scrolled(w, "pro-settings-page", "pro-purge-data", cx);
        w.click("pro-purge-confirm-primary", cx);
        click_scrolled(w, "pro-settings-page", "settings-uninstall-service", cx);
        assert!(w.try_find("settings-uninstall-dialog-primary").is_some());
        // The confirmation is a ContentDialog now: it holds the page until answered.
        w.click("settings-uninstall-dialog-close", cx);
    })
    .unwrap();
    let expected = etd_app::pro::vm::AdminGuard::capture(&store)
        .unwrap()
        .confirm_purge();
    let purges: Vec<_> = h
        .drain_commands()
        .into_iter()
        .filter_map(|c| match c {
            UserCommand::PurgeAllData { confirmation } => Some(confirmation),
            _ => None,
        })
        .collect();
    assert_eq!(purges, vec![expected]);
    cx.update_window(h.window, |_, w, cx| {
        click_scrolled(w, "pro-settings-page", "pro-purge-data", cx);
    })
    .unwrap();
    store.negotiated.as_mut().unwrap().role = Role::Viewer;
    h.push_store(store.clone(), cx);
    // Restoring the role in the same session must not revive an earlier confirmation.
    store.negotiated.as_mut().unwrap().role = Role::Admin;
    h.push_store(store.clone(), cx);
    cx.update_window(h.window, |_, w, cx| {
        assert!(w.try_find("pro-purge-confirm-primary").is_none());
        w.click("pro-purge-confirm-close", cx);
    })
    .unwrap();
    for (role, phase, banner) in [
        (Role::Viewer, HostPhase::Serving, "pro-view-only"),
        (Role::Admin, HostPhase::DiagnosticOnly, "pro-diagnostic"),
    ] {
        store.negotiated.as_mut().unwrap().role = role;
        store.phase = phase;
        h.push_store(store.clone(), cx);
        cx.update_window(h.window, |_, w, cx| {
            assert!(w.find(banner).visible());
            assert!(w.try_find("settings-uninstall-dialog-primary").is_none());
            for id in ["settings-uninstall-service", "pro-purge-data"] {
                assert_eq!(w.find(id).disabled(), Some(true), "{id}");
            }
            for id in ["theme-2", "simple-language-2", "pro-simple-mode"] {
                assert_ne!(w.find(id).disabled(), Some(true), "{id}");
            }
            click_scrolled(w, "pro-settings-page", "theme-1", cx);
            assert!(!gpui_kit::component::Theme::global(cx).is_dark());
            click_scrolled(w, "pro-settings-page", "theme-2", cx);
            assert!(gpui_kit::component::Theme::global(cx).is_dark());
            click_scrolled(w, "pro-settings-page", "settings-uninstall-service", cx);
            assert!(w.try_find("settings-uninstall-dialog-primary").is_none());
        })
        .unwrap();
        cx.update(|cx| h.controller.request_service_install(cx));
    }
    cx.update_window(h.window, |_, w, cx| {
        click_scrolled(w, "pro-settings-page", "pro-settings-host-logs", cx);
        assert_eq!(
            h.controller.model.read(cx).active_section,
            Section::HostLogs
        );
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(installs.load(Ordering::SeqCst), 0);
    assert!(
        !h.drain_commands()
            .iter()
            .any(|cmd| matches!(cmd, UserCommand::PurgeAllData { .. }))
    );
}

#[gpui_kit::test]
fn access_and_cores_pages_scroll_to_last_row_in_short_window(cx: &mut TestAppContext) {
    use etd_app::pro::telemetry::LoadState;
    use etd_contract::{
        AllowEntry, HostMode, OsPrincipal,
        v1::{CoreEntry, CoreSupport, GetAllowListResponse, ListCoresResponse, os_principal::Id},
    };
    use gpui_kit::{ScrollDelta, point, px};

    let (tray, _, _) = FakeTray::available();
    let (installer, _) = FakeInstaller::ok();
    let h = TestHarness::with_size(cx, Box::new(tray), installer, false, 960., 380.);
    cx.update(|cx| cx.set_reduce_motion(true));

    let mut store = connected_store(&[
        capability::INSTANCES,
        capability::ADMIN_ALLOW_LIST,
        capability::ADMIN_CORES,
    ]);
    store.negotiated.as_mut().unwrap().host_mode = HostMode::Service;
    store.negotiated.as_mut().unwrap().role = Role::Admin;
    store.cursor = Some(EventCursor {
        stream_id: "stream-1".into(),
        seq: 1,
    });
    store.connection_generation = Some(1);
    store.allow_list = LoadState::Loaded(GetAllowListResponse {
        entries: (0..18)
            .map(|i| AllowEntry {
                principal: Some(OsPrincipal {
                    id: Some(Id::WindowsUserSid(format!("S-1-5-21-1000-{i}"))),
                }),
                role: Role::Control as i32,
                display_name: format!("Member {i:02}"),
            })
            .collect(),
        revision: store.revision,
    });
    store.cores = LoadState::Loaded(ListCoresResponse {
        cores: (0..14)
            .map(|i| CoreEntry {
                version: format!("2.7.{i}"),
                support: CoreSupport::Profiled as i32,
                ..Default::default()
            })
            .collect(),
        default_version: "2.7.0".into(),
    });
    h.push_store(store, cx);

    // 1. Access page in a 380px window: bounded scroller reaches the last entry.
    cx.update(|cx| h.controller.select_section(Section::Access, cx));
    cx.update_window(h.window, |_, w, cx| {
        w.render_frame(cx);
        let viewer = w.find("page-access").bounds();
        assert!(
            viewer.bottom() <= px(381.),
            "page-access must stay bounded inside window: {viewer:?}"
        );
        let last_before = w.find("access-row-17").bounds();
        assert!(
            last_before.bottom() > viewer.bottom(),
            "18 allow entries should overflow a 380px window"
        );
        for _ in 0..16 {
            w.scroll(
                "page-access",
                ScrollDelta::Pixels(point(px(0.), px(-240.))),
                cx,
            );
            w.render_frame(cx);
        }
        let last_after = w.find("access-row-17").bounds();
        assert!(
            last_after.bottom() <= viewer.bottom() + px(1.),
            "last allow-list row must scroll into view: {last_after:?} vs {viewer:?}"
        );
    })
    .unwrap();

    // 2. Cores page in a 380px window: bounded scroller reaches the last core.
    cx.update(|cx| h.controller.select_section(Section::Cores, cx));
    cx.update_window(h.window, |_, w, cx| {
        w.render_frame(cx);
        let viewer = w.find("admin-cores").bounds();
        assert!(
            viewer.bottom() <= px(381.),
            "admin-cores must stay bounded inside window: {viewer:?}"
        );
        let last_before = w.find("core-row-2.7.13").bounds();
        assert!(
            last_before.bottom() > viewer.bottom(),
            "14 cores should overflow a 380px window"
        );
        for _ in 0..16 {
            w.scroll(
                "admin-cores",
                ScrollDelta::Pixels(point(px(0.), px(-240.))),
                cx,
            );
            w.render_frame(cx);
        }
        let last_after = w.find("core-row-2.7.13").bounds();
        assert!(
            last_after.bottom() <= viewer.bottom() + px(1.),
            "last core row must scroll into view: {last_after:?} vs {viewer:?}"
        );
    })
    .unwrap();
}
