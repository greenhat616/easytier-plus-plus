//! Release the GPU in tray-only mode. Windows detaches D3D11 immediately,
//! while Linux drops the wgpu context and display connection between event
//! loop iterations. On macOS headless mode would also hide the Dock icon.

use super::UiController;
use crate::i18n::t;
use gpui_kit::{App, AsyncApp, GraphicalEnvironment, Task, WindowingRequest};
use std::cell::Cell;

#[derive(Clone, Default)]
pub(super) enum Gpu {
    #[default]
    Windowed,
    Releasing(async_channel::Receiver<()>),
    Headless,
    Restoring(async_channel::Receiver<()>),
}

impl UiController {
    pub(super) fn release_gpu_when_idle(&self, cx: &mut App) {
        if !cfg!(any(target_os = "windows", target_os = "linux"))
            || !matches!(*self.gpu.borrow(), Gpu::Windowed)
            || !cx.windows().is_empty()
            || self.pending_window.get().is_some()
            || self.pending_members.get().is_some()
            || self.window_tray.borrow().is_exiting()
        {
            return;
        }
        self.release_gpu(cx.request_windowing(WindowingRequest::Headless), cx);
    }

    fn release_gpu(&self, task: Task<anyhow::Result<()>>, cx: &mut App) {
        let (done, wait) = async_channel::bounded(1);
        *self.gpu.borrow_mut() = Gpu::Releasing(wait);
        let gpu = self.gpu.clone();
        cx.spawn(async move |_| {
            *gpu.borrow_mut() = match task.await {
                Ok(()) => Gpu::Headless,
                Err(error) => {
                    tracing::info!(%error, "kept the GPU device");
                    Gpu::Windowed
                }
            };
            done.close();
        })
        .detach();
    }

    /// Both windows wait on the same switch. Closing the channel wakes all
    /// waiters, including an open requested while release was still pending.
    pub(super) async fn ensure_windowed(
        &self,
        pending: &Cell<Option<u64>>,
        generation: u64,
        cx: &AsyncApp,
    ) -> bool {
        while pending.get() == Some(generation) {
            let gpu = self.gpu.borrow().clone();
            match gpu {
                Gpu::Windowed => return true,
                Gpu::Releasing(wait) => {
                    let _ = wait.recv().await;
                }
                Gpu::Restoring(wait) => {
                    let _ = wait.recv().await;
                    return matches!(*self.gpu.borrow(), Gpu::Windowed);
                }
                Gpu::Headless => cx.update(|cx| {
                    let request = WindowingRequest::Windowed(GraphicalEnvironment::detect());
                    self.restore_gpu(cx.request_windowing(request), cx);
                }),
            }
        }
        false
    }

    fn restore_gpu(&self, task: Task<anyhow::Result<()>>, cx: &mut App) {
        let (done, wait) = async_channel::bounded(1);
        *self.gpu.borrow_mut() = Gpu::Restoring(wait);
        let ctrl = self.clone();
        cx.spawn(async move |cx| {
            let result = task.await;
            cx.update(|cx| {
                match result {
                    Ok(()) => {
                        *ctrl.gpu.borrow_mut() = Gpu::Windowed;
                        // Every opener could have been cancelled during the switch.
                        ctrl.release_gpu_when_idle(cx);
                    }
                    Err(error) => {
                        *ctrl.gpu.borrow_mut() = Gpu::Headless;
                        if ctrl.pending_window.get().is_some()
                            || ctrl.pending_members.get().is_some()
                        {
                            ctrl.report_window_unavailable(&error, cx);
                        }
                    }
                }
                done.close();
            });
        })
        .detach();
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

#[cfg(all(test, any(target_os = "windows", target_os = "linux")))]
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

    fn hidden_controller(cx: &mut gpui_kit::App) -> UiController {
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
        ctrl
    }

    #[gpui_kit::test]
    fn open_during_release_waits_and_cancelled_generations_stay_closed(cx: &mut TestAppContext) {
        let (finish, wait) = async_channel::bounded(1);
        let ctrl = cx.update(|cx| {
            let ctrl = hidden_controller(cx);
            let task = cx.spawn(async move |_| wait.recv().await.unwrap());
            ctrl.release_gpu(task, cx);
            ctrl.handle_window_input(WindowInput::ShowRequested, cx);
            ctrl.open_members(cx);
            ctrl
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(cx.windows().is_empty());
            ctrl.handle_window_input(WindowInput::CloseRequested, cx);
            ctrl.close_members(cx);
            assert!(matches!(*ctrl.gpu.borrow(), super::Gpu::Releasing(_)));
            ctrl.handle_window_input(WindowInput::ShowRequested, cx);
        });
        finish
            .try_send(Err(anyhow::anyhow!("release refused")))
            .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(cx.windows().len(), 1);
            assert!(ctrl.members_window().is_none());
            assert_eq!(
                ctrl.active_window.borrow().unwrap().0,
                ctrl.window_tray_snapshot().generation()
            );
        });
    }

    #[gpui_kit::test]
    fn both_windows_wait_for_restore_and_exit_cancels_both(cx: &mut TestAppContext) {
        let (finish, wait) = async_channel::bounded(1);
        let ctrl = cx.update(|cx| {
            let ctrl = hidden_controller(cx);
            let task = cx.spawn(async move |_| wait.recv().await.unwrap());
            ctrl.restore_gpu(task, cx);
            ctrl.handle_window_input(WindowInput::ShowRequested, cx);
            ctrl.open_members(cx);
            ctrl
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(cx.windows().is_empty());
            assert!(ctrl.pending_window.get().is_some());
            assert!(ctrl.pending_members.get().is_some());
            ctrl.next_window_action(
                WindowInput::ExitRequested(etd_app::window_tray::ExitReason::AppMenu),
                cx,
            );
            ctrl.release_gpu_when_idle(cx);
            assert!(matches!(*ctrl.gpu.borrow(), super::Gpu::Restoring(_)));
        });
        finish.try_send(Ok(())).unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(cx.windows().is_empty());
            assert!(ctrl.pending_window.get().is_none());
            assert!(ctrl.pending_members.get().is_none());
            assert!(matches!(*ctrl.gpu.borrow(), super::Gpu::Windowed));
        });
    }

    #[gpui_kit::test]
    fn losing_the_tray_during_a_failed_restore_does_not_loop(cx: &mut TestAppContext) {
        let ctrl = cx.update(|cx| {
            let ctrl = hidden_controller(cx);
            ctrl.set_desktop_platform(Arc::new(Toasts::default()), cx);
            *ctrl.gpu.borrow_mut() = super::Gpu::Headless;
            ctrl.handle_window_input(WindowInput::TrayAvailability(false), cx);
            ctrl
        });
        cx.run_until_parked();
        assert!(ctrl.window_tray_snapshot().is_exiting());
        assert!(ctrl.pending_window.get().is_none());
    }

    #[gpui_kit::test]
    fn pending_main_and_members_opens_cancel_and_do_not_duplicate(cx: &mut TestAppContext) {
        let (finish, wait) = async_channel::bounded(1);
        let ctrl = cx.update(|cx| {
            let ctrl = hidden_controller(cx);
            let task = cx.spawn(async move |_| wait.recv().await.unwrap());
            ctrl.restore_gpu(task, cx);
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
        cx.update(|cx| assert!(cx.windows().is_empty()));
        finish.try_send(Ok(())).unwrap();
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
            let ctrl = hidden_controller(cx);
            ctrl.set_desktop_platform(toasts.clone(), cx);
            *ctrl.gpu.borrow_mut() = super::Gpu::Headless;
            ctrl
        });

        let action = cx.update(|cx| ctrl.handle_window_input(WindowInput::ShowRequested, cx));
        assert!(matches!(action, Some(WindowAction::OpenWindow { .. })));
        cx.run_until_parked();
        cx.update(|cx| assert!(cx.windows().is_empty()));
        assert!(matches!(*ctrl.gpu.borrow(), super::Gpu::Headless));
        assert_eq!(
            ctrl.window_tray_snapshot().visibility(),
            Visibility::HiddenToTray
        );
        assert_eq!(toasts.0.lock().unwrap().len(), 1);

        let retry = cx.update(|cx| ctrl.handle_window_input(WindowInput::ShowRequested, cx));
        assert!(matches!(retry, Some(WindowAction::OpenWindow { .. })));
    }
}
