//! Test fixture for `.github/workflows/tray-hover-wakes.yml` (topic#143): a
//! headless GPUI app with one `tray-icon` icon and nothing else, so its only
//! wake-ups come from the tray. It prints its icon's screen rectangle and every
//! tray event on stdout, one line each:
//!
//! ```text
//! rect <x> <y> <width> <height>
//! event Enter|Move|Leave|...
//! ```
//!
//! The workflow hovers the icon with real input, moves away and counts the
//! process's context switches. Windows only.

#[cfg(target_os = "windows")]
fn main() {
    use std::time::Duration;

    use gpui_kit::{Global, QuitMode, WindowingRequest};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

    struct ProbeTray(TrayIcon);
    impl Global for ProbeTray {}

    TrayIconEvent::set_event_handler(Some(|event: TrayIconEvent| {
        let name = match event {
            TrayIconEvent::Click { .. } => "Click",
            TrayIconEvent::DoubleClick { .. } => "DoubleClick",
            TrayIconEvent::Enter { .. } => "Enter",
            TrayIconEvent::Move { .. } => "Move",
            TrayIconEvent::Leave { .. } => "Leave",
            _ => "Other",
        };
        println!("event {name}");
    }));

    gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .with_windowing(WindowingRequest::Headless)
        .run(|cx| {
            let icon = Icon::from_rgba([0x30, 0x80, 0xd0, 0xff].repeat(32 * 32), 32, 32)
                .expect("a 32x32 RGBA icon");
            // The app owns the icon. A detached task awaiting pending() with
            // no waker is not an owner: async-task 4.8 fixes that task's leak.
            cx.set_global(ProbeTray(
                TrayIconBuilder::new()
                    .with_icon(icon)
                    .with_tooltip("tray hover probe")
                    .build()
                    .expect("a tray icon"),
            ));
            cx.spawn(async move |cx| {
                // The shell places the icon shortly after it is added.
                for _ in 0..40 {
                    if let Some(rect) = cx.update(|cx| cx.global::<ProbeTray>().0.rect()) {
                        println!(
                            "rect {} {} {} {}",
                            rect.position.x as i32,
                            rect.position.y as i32,
                            rect.size.width,
                            rect.size.height
                        );
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                }
            })
            .detach();
        });
}

#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("tray_hover_probe runs on Windows only");
}
