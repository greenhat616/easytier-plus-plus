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
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use gpui_kit::{QuitMode, WindowingRequest};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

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
            let tray: Rc<RefCell<TrayIcon>> = Rc::new(RefCell::new(
                TrayIconBuilder::new()
                    .with_icon(icon)
                    .with_tooltip("tray hover probe")
                    .build()
                    .expect("a tray icon"),
            ));
            cx.spawn(async move |cx| {
                // The shell places the icon shortly after it is added.
                for _ in 0..40 {
                    if let Some(rect) = tray.borrow().rect() {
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
                // Keep the icon for the life of the process.
                std::future::pending::<()>().await;
                drop(tray);
            })
            .detach();
        });
}

#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("tray_hover_probe runs on Windows only");
}
