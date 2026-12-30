//! The meeting window: an ordinary window that shows one meeting. Closing it
//! only hides it; a recording goes on.

use super::types::MeetingWindowShow;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_specta::Event;

pub const LABEL: &str = "meeting";
const PAGE: &str = "src/meeting-window/index.html";
const SIZE: (f64, f64) = (520.0, 760.0);
const MIN_SIZE: (f64, f64) = (320.0, 480.0);

/// Kept here because asking the window waits for the main thread.
static OPEN: AtomicBool = AtomicBool::new(false);

pub fn is_open() -> bool {
    OPEN.load(Ordering::SeqCst)
}

/// Creates the window or brings it to the front, and has it show `id`. Never
/// blocks.
pub fn show(app: &AppHandle, id: &str) {
    OPEN.store(true, Ordering::SeqCst);
    let (handle, id) = (app.clone(), id.to_string());
    let shown = app.run_on_main_thread(move || {
        if let Err(e) = show_on_main(&handle, id) {
            OPEN.store(false, Ordering::SeqCst);
            log::error!("Could not show the meeting window: {e}");
        }
    });
    if let Err(e) = shown {
        OPEN.store(false, Ordering::SeqCst);
        log::warn!("Could not show the meeting window: {e}");
    }
}

fn show_on_main(app: &AppHandle, id: String) -> tauri::Result<()> {
    let window = match app.get_webview_window(LABEL) {
        Some(window) => window,
        // The page asks which meeting to show when it is ready.
        None => create(app)?,
    };
    window.unminimize()?;
    window.show()?;
    window.set_focus()?;
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Regular)?;
    MeetingWindowShow { id }.emit(app)
}

fn create(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let mut builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(PAGE.into()))
        .title("Popizdim")
        .inner_size(SIZE.0, SIZE.1)
        .min_inner_size(MIN_SIZE.0, MIN_SIZE.1)
        .resizable(true)
        .visible(false);
    #[cfg(target_os = "macos")]
    {
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true);
    }
    if let Some(data_dir) = crate::portable::data_dir() {
        builder = builder.data_directory(data_dir.join("webview"));
    }
    builder.build()
}

/// Hides the window, as the close button does.
pub fn hide(app: &AppHandle) {
    let handle = app.clone();
    let hidden = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window(LABEL) {
            let _ = window.close();
        }
    });
    if let Err(e) = hidden {
        log::warn!("Could not hide the meeting window: {e}");
    }
}

/// The user closed one of the app's windows.
pub fn on_closed(app: &AppHandle, label: &str) {
    if label == LABEL {
        super::cancel_question(app);
        OPEN.store(false, Ordering::SeqCst);
    }
}
