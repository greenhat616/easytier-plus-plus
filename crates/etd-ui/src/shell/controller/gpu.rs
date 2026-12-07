//! Lets the platform release its GPU device while no window is open.
//!
//! Closing the last window leaves only the tray, yet GPUI keeps its DirectX
//! device, the graphics driver and the driver's threads, which wake the
//! process dozens of times a second (topic#143). Once no window is left the
//! controller asks GPUI to go headless, and it asks for windowing again just
//! before a window opens. Upstream `gpui-fast-windows` 0.1.22 lets go
//! of the device on that switch.
//!
//! Windows only. On macOS headless means the accessory activation policy, which
//! would hide the Dock icon whenever the window is closed; on Linux the saving
//! has not been measured. Both keep their windowing as before.

use super::UiController;
use crate::i18n::t;
use gpui_kit::App;

impl UiController {
    /// Releases the GPU once no window is left. Called after a window closed;
    /// does nothing while another window is open or the app is exiting.
    pub(super) fn release_gpu_when_idle(&self, cx: &mut App) {
        if self.gpu_released.get()
            || !cx.windows().is_empty()
            || self.pending_window.get().is_some()
            || self.pending_members.get().is_some()
            || self.window_tray.borrow().is_exiting()
        {
            return;
        }
        if let Some(result) = imp::go_headless(cx) {
            match result {
                Ok(()) => self.gpu_released.set(true),
                Err(error) => tracing::info!(%error, "kept the GPU device"),
            }
        }
    }

    /// Brings the GPU back if [`Self::release_gpu_when_idle`] released it.
    /// Every window opens through this first: a headless platform cannot draw.
    pub(super) fn ensure_windowed(&self, cx: &mut App) -> anyhow::Result<()> {
        if !self.gpu_released.get() {
            return Ok(());
        }
        match imp::go_windowed(cx) {
            Some(Ok(())) => {
                self.gpu_released.set(false);
                Ok(())
            }
            Some(Err(error)) => {
                self.report_window_unavailable(&error, cx);
                Err(error.context("could not bring the GPU back"))
            }
            None => Err(anyhow::anyhow!(
                "the platform did not finish switching back to windowed"
            )),
        }
    }

    /// Only the tray is left, so a failed reopen is reported as a desktop
    /// notification rather than in a window.
    pub(super) fn report_window_unavailable(&self, error: &anyhow::Error, cx: &mut App) {
        let body = t!("UI3-tray.window_unavailable", error = format!("{error:#}"));
        let adapter = self.desktop_platform.borrow().clone();
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = adapter.show_toast("Easytier++", &body) {
                    tracing::warn!(error = %error.summary, "could not report the window failure");
                }
            })
            .detach();
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::{
        future::Future as _,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    use gpui_kit::{App, GraphicalEnvironment, Task, WindowingRequest};

    pub(super) fn go_headless(cx: &mut App) -> Option<anyhow::Result<()>> {
        now(cx.request_windowing(WindowingRequest::Headless))
    }

    pub(super) fn go_windowed(cx: &mut App) -> Option<anyhow::Result<()>> {
        now(cx.request_windowing(WindowingRequest::Windowed(GraphicalEnvironment::detect())))
    }

    /// The Windows platform switches before `request_windowing` returns and
    /// hands back a ready task; read it without waiting. `None` if it was not
    /// ready, which this platform never does.
    fn now<T: 'static>(task: Task<T>) -> Option<T> {
        let mut task = pin!(task);
        match task.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(value) => Some(value),
            Poll::Pending => None,
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use gpui_kit::App;

    pub(super) fn go_headless(_: &mut App) -> Option<anyhow::Result<()>> {
        None
    }

    pub(super) fn go_windowed(_: &mut App) -> Option<anyhow::Result<()>> {
        Some(Ok(()))
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::UiController;
    use crate::{
        i18n::Diagnostic,
        shell::platform::{DesktopFeature, DesktopPlatform},
    };
    use etd_app::window_tray::{Visibility, WindowAction, WindowInput};
    use gpui_kit::TestAppContext;
    use std::{
        path::Path,
        sync::{Arc, Mutex},
    };

    struct NoTray;

    impl etd_app::TrayBackend for NoTray {
        fn install(&mut self, _: &str, _: &etd_app::TrayMenu) -> Result<(), etd_app::TrayError> {
            Ok(())
        }
        fn set_menu(&mut self, _: &etd_app::TrayMenu) -> Result<(), etd_app::TrayError> {
            Ok(())
        }
        fn set_indicator(
            &mut self,
            _: etd_app::TrayIndicator,
            _: &str,
        ) -> Result<(), etd_app::TrayError> {
            Ok(())
        }
        fn try_next_event(&mut self) -> Option<etd_app::TrayEvent> {
            None
        }
        fn remove(&mut self) {}
    }

    struct NoService;

    impl crate::composition::ServiceInstaller for NoService {
        fn install(&self) -> Result<(), Diagnostic> {
            unreachable!()
        }
        fn uninstall(&self) -> Result<(), Diagnostic> {
            unreachable!()
        }
    }

    #[derive(Default)]
    struct Toasts(Mutex<Vec<String>>);

    impl DesktopPlatform for Toasts {
        fn supports(&self, _: DesktopFeature) -> bool {
            true
        }
        fn show_toast(&self, _: &str, body: &str) -> Result<(), Diagnostic> {
            self.0.lock().unwrap().push(body.to_owned());
            Ok(())
        }
        fn launch_at_login(&self) -> Result<bool, Diagnostic> {
            Ok(false)
        }
        fn set_launch_at_login(&self, _: bool) -> Result<(), Diagnostic> {
            unreachable!()
        }
        fn reveal_folder(&self, _: &Path) -> Result<(), Diagnostic> {
            unreachable!()
        }
    }

    #[gpui_kit::test]
    fn pending_main_and_members_opens_cancel_and_do_not_duplicate(cx: &mut TestAppContext) {
        let ctrl = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            let (commands, _) = async_channel::unbounded();
            let (_, states) = async_channel::bounded(1);
            let ctrl = UiController::new_for_window(
                etd_app::AppBridge { commands, states },
                None,
                Box::new(NoTray),
                Arc::new(NoService),
                false,
                std::rc::Rc::new(|_| {}),
                cx,
            );
            ctrl.model
                .update(cx, |m, _| m.mode = Some(etd_app::ui_prefs::UiMode::Simple));
            let generation = ctrl.window_tray_snapshot().generation();
            ctrl.handle_window_input(WindowInput::WindowGone { generation }, cx);
            ctrl.handle_window_input(WindowInput::ShowRequested, cx);
            assert!(ctrl.pending_window.get().is_some());
            assert!(cx.windows().is_empty());
            ctrl.handle_window_input(WindowInput::CloseRequested, cx);
            assert!(ctrl.pending_window.get().is_none());
            ctrl.handle_window_input(WindowInput::ShowRequested, cx);
            ctrl.handle_window_input(WindowInput::ShowRequested, cx);
            let invitation = etd_app::simple::encode_share_link(&etd_app::simple::RoomShare {
                room_name: "Pending room".into(),
                password: etd_app::Secret::new(String::new()),
                servers: vec!["tcp://sample.invalid:11010".into()],
                subnet: None,
            })
            .unwrap();
            ctrl.open_invitation(&[invitation], cx);
            assert!(ctrl.pending_invitation.borrow().is_some());
            ctrl
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(cx.windows().len(), 1);
            assert!(ctrl.pending_window.get().is_none());
            assert_eq!(
                ctrl.active_window.borrow().unwrap().0,
                ctrl.window_tray_snapshot().generation()
            );
            assert!(ctrl.pending_invitation.borrow().is_none());
            let handle = ctrl.active_window.borrow().unwrap().1;
            handle
                .update(cx, |root, _, cx| {
                    let root = root.downcast::<gpui_kit::base::Root>().unwrap();
                    let view = root
                        .read(cx)
                        .view()
                        .clone()
                        .downcast::<crate::MainView>()
                        .unwrap();
                    assert_eq!(
                        view.read(cx).simple_form.room.read(cx).value().as_str(),
                        "Pending room"
                    );
                })
                .unwrap();
            ctrl.open_members(cx);
            assert!(ctrl.pending_members.get().is_some());
            ctrl.close_members(cx);
            assert!(ctrl.pending_members.get().is_none());
            ctrl.open_members(cx);
            ctrl.open_members(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(cx.windows().len(), 2);
            assert!(ctrl.pending_members.get().is_none());
            assert!(ctrl.members_window().is_some());
            ctrl.close_members(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(cx.windows().len(), 1));
    }

    // The test platform refuses every windowing request, standing in for a GPU
    // that cannot be brought back.
    #[gpui_kit::test]
    fn a_failed_reopen_is_reported_and_left_to_the_next_click(cx: &mut TestAppContext) {
        let toasts = Arc::new(Toasts::default());
        let ctrl = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_palette(cx);
            let (commands, _) = async_channel::unbounded();
            let (_, states) = async_channel::bounded(1);
            let ctrl = UiController::new_for_window(
                etd_app::AppBridge { commands, states },
                None,
                Box::new(NoTray),
                Arc::new(NoService),
                false,
                std::rc::Rc::new(|_| {}),
                cx,
            );
            ctrl.set_desktop_platform(toasts.clone(), cx);
            let generation = ctrl.window_tray_snapshot().generation();
            ctrl.handle_window_input(WindowInput::WindowGone { generation }, cx);
            ctrl.gpu_released.set(true);
            ctrl
        });

        let action = cx.update(|cx| ctrl.handle_window_input(WindowInput::ShowRequested, cx));
        assert!(matches!(action, Some(WindowAction::OpenWindow { .. })));
        cx.run_until_parked();
        cx.update(|cx| assert!(cx.windows().is_empty()));
        assert!(ctrl.gpu_released.get());
        assert_eq!(
            ctrl.window_tray_snapshot().visibility(),
            Visibility::HiddenToTray
        );
        assert_eq!(toasts.0.lock().unwrap().len(), 1);

        let retry = cx.update(|cx| ctrl.handle_window_input(WindowInput::ShowRequested, cx));
        assert!(matches!(retry, Some(WindowAction::OpenWindow { .. })));
    }
}
