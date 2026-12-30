//! The small window under the tray icon. The page draws itself from the
//! `meeting-status` event; this only creates, places and hides the window.

use tauri::tray::TrayIcon;
use tauri::{AppHandle, Manager, WebviewUrl};

const LABEL: &str = "meeting_popup";
const PAGE: &str = "src/meeting-popup/index.html";
/// Logical size, with room for the page's own shadow. The page may resize it.
const WIDTH: f64 = 360.0;
const HEIGHT: f64 = 230.0;

#[cfg(target_os = "macos")]
use tauri_nspanel::{tauri_panel, CollectionBehavior, PanelBuilder, PanelLevel, StyleMask};

#[cfg(target_os = "macos")]
tauri_panel! {
    panel!(MeetingPopupPanel {
        config: {
            // Buttons can be reached with the keyboard after a click.
            can_become_key_window: true,
            is_floating_panel: true
        }
    })
}

/// Shows or hides the window. Runs on the main thread, never blocks.
pub fn set_visible(app: &AppHandle, visible: bool) {
    let handle = app.clone();
    let result = app.run_on_main_thread(move || {
        if visible {
            show(&handle);
        } else if let Some(window) = handle.get_webview_window(LABEL) {
            let _ = window.hide();
        }
    });
    if let Err(e) = result {
        log::warn!("Could not update the meeting window: {e}");
    }
}

fn show(app: &AppHandle) {
    if app.get_webview_window(LABEL).is_none() {
        if let Err(e) = create(app) {
            log::error!("Could not create the meeting window: {e}");
            return;
        }
    }
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    if window.is_visible().unwrap_or(false) {
        return;
    }
    move_under_icon(app, &window);
    let _ = window.show();
}

fn move_under_icon(app: &AppHandle, window: &tauri::WebviewWindow) {
    if let Some(position) = position(app, window) {
        let _ = window.set_position(position);
    }
}

/// The page has fitted the window to its text: keep it centred.
pub fn on_resized(app: &AppHandle, label: &str) {
    if label == LABEL {
        if let Some(window) = app.get_webview_window(LABEL) {
            move_under_icon(app, &window);
        }
    }
}

#[cfg(target_os = "macos")]
fn create(app: &AppHandle) -> tauri::Result<()> {
    let panel = PanelBuilder::<_, MeetingPopupPanel>::new(app, LABEL)
        .url(WebviewUrl::App(PAGE.into()))
        .title("Popizdim")
        .level(PanelLevel::Status)
        .size(tauri::Size::Logical(tauri::LogicalSize::new(WIDTH, HEIGHT)))
        .has_shadow(false)
        .transparent(true)
        .no_activate(true)
        .corner_radius(0.0)
        .style_mask(StyleMask::empty().borderless().nonactivating_panel())
        .with_window(|w| {
            w.decorations(false)
                .transparent(true)
                .accept_first_mouse(true)
                .skip_taskbar(true)
                .visible(false)
        })
        .collection_behavior(
            CollectionBehavior::new()
                .can_join_all_spaces()
                .full_screen_auxiliary(),
        )
        .build()?;
    panel.hide();
    Ok(())
}

/// Meetings are recorded on macOS only; this keeps other platforms building.
#[cfg(not(target_os = "macos"))]
fn create(app: &AppHandle) -> tauri::Result<()> {
    tauri::WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(PAGE.into()))
        .inner_size(WIDTH, HEIGHT)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .build()
        .map(drop)
}

/// Centred under the tray icon and inside its screen; the top right corner
/// when the icon is hidden.
fn position(
    app: &AppHandle,
    window: &tauri::WebviewWindow,
) -> Option<tauri::PhysicalPosition<f64>> {
    let size = window.outer_size().ok()?;
    let icon = app
        .try_state::<TrayIcon>()
        .filter(|_| crate::settings::get_settings(app).show_tray_icon)
        .and_then(|tray| tray.rect().ok().flatten())
        .map(|rect| {
            let at = rect.position.to_physical::<f64>(1.0);
            let size = rect.size.to_physical::<f64>(1.0);
            (at.x, at.y, size.width, size.height)
        })
        .filter(|(_, _, width, _)| *width > 0.0);
    let monitors = app.available_monitors().ok()?;
    let bounds = |m: &tauri::Monitor| {
        let (at, size) = (m.position(), m.size());
        (
            f64::from(at.x),
            f64::from(at.y),
            f64::from(size.width),
            f64::from(size.height),
        )
    };
    let screen = icon
        .and_then(|(x, y, width, _)| {
            monitors.iter().map(bounds).find(|(left, top, w, h)| {
                let middle = x + width / 2.0;
                (*left..left + w).contains(&middle) && (*top..top + h).contains(&y)
            })
        })
        .or_else(|| app.primary_monitor().ok().flatten().map(|m| bounds(&m)))?;
    let (x, y) = place(icon, screen, f64::from(size.width));
    Some(tauri::PhysicalPosition::new(x, y))
}

/// Left and top edge of a window `width` wide. Rectangles are
/// `(left, top, width, height)`.
fn place(
    icon: Option<(f64, f64, f64, f64)>,
    screen: (f64, f64, f64, f64),
    width: f64,
) -> (f64, f64) {
    let right = screen.0 + screen.2 - width;
    match icon {
        Some((x, y, icon_width, icon_height)) => (
            (x + icon_width / 2.0 - width / 2.0).clamp(screen.0, right.max(screen.0)),
            y + icon_height,
        ),
        // Below the menu bar.
        None => (right.max(screen.0), screen.1 + 76.0),
    }
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn the_window_hangs_under_the_icon_and_stays_on_its_screen() {
        let screen = (0.0, 0.0, 3000.0, 2000.0);
        assert_eq!(
            place(Some((2000.0, 0.0, 60.0, 66.0)), screen, 720.0),
            (1670.0, 66.0)
        );
        assert_eq!(
            place(Some((2900.0, 0.0, 60.0, 66.0)), screen, 720.0).0,
            2280.0
        );
        let left = (-3000.0, 0.0, 3000.0, 2000.0);
        assert_eq!(
            place(Some((-2990.0, 0.0, 60.0, 66.0)), left, 720.0).0,
            -3000.0
        );
        assert_eq!(place(None, screen, 720.0), (2280.0, 76.0));
    }
}
