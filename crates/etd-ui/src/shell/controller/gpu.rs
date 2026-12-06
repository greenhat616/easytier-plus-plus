//! Lets the platform release its GPU device while no window is open.
//!
//! Closing the last window leaves only the tray, yet GPUI keeps its DirectX
//! device, the graphics driver and the driver's threads, which wake the
//! process dozens of times a second (topic#143). Once no window is left the
//! controller asks GPUI to go headless, and it asks for windowing again just
//! before a window opens. The patched `gpui-fast-windows` (`vendor/`) lets go
//! of the device on that switch.
//!
//! Windows only. On macOS headless means the accessory activation policy, which
//! would hide the Dock icon whenever the window is closed; on Linux the saving
//! has not been measured. Both keep their windowing as before.

use super::UiController;
use gpui_kit::App;

impl UiController {
    /// Releases the GPU once no window is left. Called after a window closed;
    /// does nothing while another window is open or the app is exiting.
    pub(super) fn release_gpu_when_idle(&self, cx: &mut App) {
        if self.gpu_released.get()
            || !cx.windows().is_empty()
            || self.window_tray.borrow().is_exiting()
        {
            return;
        }
        if let Some(result) = imp::go_headless(cx) {
            match result {
                Ok(()) => self.gpu_released.set(true),
                Err(error) => tracing::debug!(%error, "kept the GPU device"),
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
            Some(Err(error)) => Err(error.context("could not bring the GPU back")),
            None => Err(anyhow::anyhow!(
                "the platform did not finish switching back to windowed"
            )),
        }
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
