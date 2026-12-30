//! System tray icon and menu.
//!
//! The tray is driven by a single *desired state* snapshot ([`TrayDesired`])
//! that callers update through [`set_tray_state`], [`refresh_tray_icon`] and
//! [`update_tray_menu`]. Every such call just records intent and schedules a
//! single applier on the main thread, which diffs the desired snapshot against
//! what is currently displayed and touches the native tray only for the parts
//! that actually changed. Requests that arrive while an apply is pending are
//! coalesced into it, so bursts of state changes never queue up native work.
//!
//! Why: native tray updates are the lever we control for the macOS tray
//! disappearance bug (tauri-apps/tauri#12060, Handy #1948). Before this, every
//! recording cycle rebuilt the full menu 3-6 times from several threads, and
//! concurrent rebuilds could interleave and leave a stale menu behind.
//!
//! Exception: [`set_tray_visibility`] and [`recreate_tray_icon`] call the tray
//! directly. Visibility is a separate attribute that never participates in the
//! icon/menu diff, both are rare and user-initiated, and Tauri marshals them
//! onto the main thread so they serialize with the applier anyway. Re-showing
//! a hidden tray relies on tray-icon recreating it from the last applied
//! icon/menu/tooltip, so those must only ever be set through the applier.

use crate::managers::history::{HistoryEntry, HistoryManager};
use crate::managers::model::ModelManager;
use crate::managers::transcription::TranscriptionManager;
use crate::meeting::{strings::Lang, Dot};
use crate::settings;
use crate::tray_i18n::{get_tray_translations, TrayStrings};
use log::{debug, error, info, trace, warn};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIcon;
use tauri::{AppHandle, Manager, Theme};
use tauri_plugin_clipboard_manager::ClipboardExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayIconState {
    Idle,
    Recording,
    Transcribing,
}

impl TrayIconState {
    /// Recording and Transcribing share the same menu ("Cancel" instead of the
    /// model submenu), so only the idle/busy distinction matters for the menu.
    fn is_busy(self) -> bool {
        self != TrayIconState::Idle
    }
}

/// Progress of a picked file being processed, shown as text next to the tray
/// icon (macOS menu bar) and in the tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayProgress {
    /// Working, but the total is unknown.
    Indeterminate,
    /// 0-100.
    Percent(u8),
}

impl TrayProgress {
    fn label(self) -> String {
        match self {
            TrayProgress::Indeterminate => "…".to_string(),
            TrayProgress::Percent(p) => format!("{}%", p.min(100)),
        }
    }
}

/// What the tray shows about meeting recording.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayMeeting {
    /// The main switch; without it the tray says nothing about meetings.
    pub enabled: bool,
    pub recording: bool,
    pub processing: bool,
    pub can_upload_last: bool,
    /// `(id, title)` of the last meetings, newest first.
    pub recent: Vec<(String, String)>,
    pub dot: Option<Dot>,
    /// Length of the running recording.
    pub minutes: Option<u32>,
}

/// The meeting lines of the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MeetingMenu {
    recording: bool,
    processing: bool,
    can_upload_last: bool,
    recent: Vec<(String, String)>,
    accelerator: Option<String>,
}

/// Everything the tray *menu* (and tooltip) depends on. When two snapshots
/// compare equal the menu is not rebuilt.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MenuInputs {
    busy: bool,
    warning: bool,
    model_loaded: bool,
    selected_model: String,
    /// `(id, name)` of downloaded models, sorted by name.
    downloaded_models: Vec<(String, String)>,
    locale: String,
    update_checks_enabled: bool,
    /// The speak-selection shortcut as a menu accelerator, shown in grey next
    /// to "Speak Text"; `None` when it can't be expressed as one.
    speak_accelerator: Option<String>,
    post_process_enabled: bool,
    /// `(id, name)` of the post-processing prompts, in settings order.
    post_process_prompts: Vec<(String, String)>,
    post_process_selected_prompt_id: Option<String>,
    /// `None` while meeting recording is off.
    meeting: Option<MeetingMenu>,
}

/// Complete description of what the tray should look like.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TrayDesired {
    icon_path: &'static str,
    menu: MenuInputs,
    /// Kept out of [`MenuInputs`] so progress ticks never rebuild the menu.
    progress: Option<TrayProgress>,
    dot: Option<Dot>,
    /// Length of the meeting being recorded, shown when there is no progress.
    meeting_minutes: Option<u32>,
}

impl TrayDesired {
    /// Text next to the icon.
    fn title(&self) -> String {
        match (self.progress, self.meeting_minutes) {
            (Some(progress), _) => progress.label(),
            (None, Some(minutes)) => format!("{}:{:02}", minutes / 60, minutes % 60),
            (None, None) => String::new(),
        }
    }
}

/// An icon as displayed: the file and, for a coloured dot, whether the menu
/// bar is dark.
type ShownIcon = (&'static str, Option<(Dot, bool)>);

struct TrayInner {
    /// Intent set by [`set_tray_state`].
    icon_state: TrayIconState,
    /// Intent set by [`set_tray_progress`].
    progress: Option<TrayProgress>,
    /// Intent set by [`set_meeting`].
    meeting: TrayMeeting,
    /// Latest computed snapshot, waiting to be (or just) applied.
    desired: Option<TrayDesired>,
    /// Icon the native tray currently shows. Only updated when `set_icon`
    /// succeeds, so a failed update is retried on the next sync.
    applied_icon: Option<ShownIcon>,
    /// Inputs the native menu was last successfully built from. The tooltip
    /// is derived from the same inputs and set best-effort alongside the menu;
    /// it is not tracked separately.
    applied_menu: Option<MenuInputs>,
    /// Progress the native tooltip currently shows.
    applied_progress: Option<TrayProgress>,
    /// Text next to the icon.
    applied_title: String,
    /// An apply is scheduled on the main thread.
    pending: bool,
    /// Decoded icons by resource path so the main thread never touches disk.
    icons: HashMap<&'static str, Image<'static>>,
    /// Handed out to each sync request in trigger order, so a slow request
    /// can't overwrite the snapshot of one that was triggered after it.
    next_seq: u64,
    /// Sequence number of the request that produced `desired`.
    desired_seq: u64,
}

/// Tauri managed state owning the tray's desired/applied snapshots.
pub struct TrayState(Mutex<TrayInner>);

impl TrayState {
    pub fn new() -> Self {
        Self(Mutex::new(TrayInner {
            icon_state: TrayIconState::Idle,
            progress: None,
            meeting: TrayMeeting::default(),
            desired: None,
            applied_icon: None,
            applied_menu: None,
            applied_progress: None,
            applied_title: String::new(),
            pending: false,
            icons: HashMap::new(),
            next_seq: 0,
            desired_seq: 0,
        }))
    }

    fn lock(&self) -> MutexGuard<'_, TrayInner> {
        self.0.lock().unwrap_or_else(|poisoned| {
            warn!("Tray state mutex was poisoned, recovering");
            poisoned.into_inner()
        })
    }
}

impl Default for TrayState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum AppTheme {
    Dark,
    Light,
    Colored, // Pink/colored theme for Linux
}

/// Gets the current app theme, with Linux defaulting to Colored theme
pub fn get_current_theme(app: &AppHandle) -> AppTheme {
    if cfg!(target_os = "linux") {
        // On Linux, always use the colored theme
        AppTheme::Colored
    } else {
        // On Windows the tray icon sits on the taskbar, which follows the
        // *system* theme (SystemUsesLightTheme), not the app theme. With the
        // "Custom" personalization mode the two can differ (e.g. dark taskbar
        // + light apps), and the window theme would pick an icon that is
        // invisible against the taskbar.
        #[cfg(target_os = "windows")]
        if let Some(theme) = windows_taskbar_theme() {
            return theme;
        }

        // On other platforms, map system theme to our app theme
        if let Some(main_window) = app.get_webview_window("main") {
            match main_window.theme().unwrap_or(Theme::Dark) {
                Theme::Light => AppTheme::Light,
                Theme::Dark => AppTheme::Dark,
                _ => AppTheme::Dark, // Default fallback
            }
        } else {
            AppTheme::Dark
        }
    }
}

/// Reads the Windows taskbar theme from the registry.
///
/// Returns None if the value is missing (older Windows 10 builds default to a
/// dark taskbar there, but falling back to the window theme is safer than
/// guessing).
#[cfg(target_os = "windows")]
fn windows_taskbar_theme() -> Option<AppTheme> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let personalize = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize")
        .ok()?;
    let system_uses_light: u32 = personalize.get_value("SystemUsesLightTheme").ok()?;
    Some(if system_uses_light == 1 {
        AppTheme::Light
    } else {
        AppTheme::Dark
    })
}

/// Gets the appropriate icon path for the given theme and state.
///
/// `warning` overlays a badge on the idle icon while keyboard shortcuts are
/// blocked (macOS Secure Input); recording/transcribing states keep their
/// normal icons so in-flight activity stays recognizable.
pub fn get_icon_path(theme: AppTheme, state: TrayIconState, warning: bool) -> &'static str {
    if warning && state == TrayIconState::Idle {
        return match theme {
            AppTheme::Dark => "resources/tray_idle_warning.png",
            AppTheme::Light => "resources/tray_idle_warning_dark.png",
            // Linux never sets the warning flag (Secure Input is macOS-only),
            // but fall back to the normal icon just in case.
            AppTheme::Colored => "resources/tray_colored_idle.png",
        };
    }
    match (theme, state) {
        // Dark theme uses light icons
        (AppTheme::Dark, TrayIconState::Idle) => "resources/tray_idle.png",
        (AppTheme::Dark, TrayIconState::Recording) => "resources/tray_recording.png",
        (AppTheme::Dark, TrayIconState::Transcribing) => "resources/tray_transcribing.png",
        // Light theme uses dark icons
        (AppTheme::Light, TrayIconState::Idle) => "resources/tray_idle_dark.png",
        (AppTheme::Light, TrayIconState::Recording) => "resources/tray_recording_dark.png",
        (AppTheme::Light, TrayIconState::Transcribing) => "resources/tray_transcribing_dark.png",
        // Colored theme uses brand-colored icons (for Linux)
        (AppTheme::Colored, TrayIconState::Idle) => "resources/tray_colored_idle.png",
        (AppTheme::Colored, TrayIconState::Recording) => "resources/tray_colored_recording.png",
        (AppTheme::Colored, TrayIconState::Transcribing) => {
            "resources/tray_colored_transcribing.png"
        }
    }
}

/// Sets the recording state shown by the tray (icon + Cancel/model menu).
pub fn set_tray_state(app: &AppHandle, state: TrayIconState) {
    sync_tray_with(app, |inner| inner.icon_state = state);
}

/// Shows (or with `None` clears) file-processing progress next to the tray
/// icon and in its tooltip.
pub fn set_tray_progress(app: &AppHandle, progress: Option<TrayProgress>) {
    sync_tray_with(app, |inner| inner.progress = progress);
}

/// Shows the state of meeting recording: dot, time and menu lines.
pub fn set_meeting(app: &AppHandle, meeting: TrayMeeting) {
    sync_tray_with(app, |inner| inner.meeting = meeting);
}

/// Re-syncs the tray after something other than the recording state changed
/// (theme, Secure Input warning). The recording state itself is preserved.
pub fn refresh_tray_icon(app: &AppHandle) {
    sync_tray(app);
}

/// Re-syncs the tray after something the menu depends on changed (model
/// list/selection/loaded state, language, settings).
pub fn update_tray_menu(app: &AppHandle) {
    sync_tray(app);
}

/// Records the current desired tray state and schedules one apply on the main
/// thread (or lets an already-pending apply pick it up). Never blocks on the
/// main thread.
///
/// The snapshot (settings, model list, loaded state) is computed on the
/// *calling* thread on purpose: the main-thread applier must not take manager
/// locks that a worker may hold across slow work (see #1716).
pub fn sync_tray(app: &AppHandle) {
    sync_tray_with(app, |_| {});
}

fn sync_tray_with(app: &AppHandle, update: impl FnOnce(&mut TrayInner)) {
    let Some(state) = app.try_state::<TrayState>() else {
        return;
    };

    // Record intent and claim a sequence number in one critical section, so
    // sequence order == the order in which state changes were requested.
    let (seq, icon_state, progress, meeting) = {
        let mut inner = state.lock();
        update(&mut inner);
        inner.next_seq += 1;
        (
            inner.next_seq,
            inner.icon_state,
            inner.progress,
            inner.meeting.clone(),
        )
    };

    // Tray not built yet (early secure-input monitor callbacks). The intent
    // is kept and picked up by the first sync after the tray exists.
    if app.try_state::<TrayIcon>().is_none() {
        return;
    }

    let desired = compute_desired(app, icon_state, progress, meeting);

    // Decode the icon off the main thread, once per path, outside the lock.
    let needs_icon = !state.lock().icons.contains_key(desired.icon_path);
    let loaded_icon = if needs_icon {
        match load_tray_icon(
            app.path()
                .resolve(desired.icon_path, tauri::path::BaseDirectory::Resource),
        ) {
            Ok(image) => Some(image),
            Err(err) => {
                error!("Failed to load tray icon '{}': {err}", desired.icon_path);
                None
            }
        }
    } else {
        None
    };

    let schedule = {
        let mut inner = state.lock();
        if let Some(image) = loaded_icon {
            inner.icons.insert(desired.icon_path, image);
        }
        if seq < inner.desired_seq {
            // A request triggered after this one already stored its snapshot
            // (and scheduled an apply). Ours is stale; drop it.
            trace!(
                "tray sync: request {seq} superseded by {}",
                inner.desired_seq
            );
            return;
        }
        inner.desired = Some(desired);
        inner.desired_seq = seq;
        // If an apply is already pending it will read the snapshot we just
        // stored; otherwise schedule one.
        !std::mem::replace(&mut inner.pending, true)
    };

    if schedule {
        post_apply(app);
    } else {
        trace!("tray sync: apply already pending");
    }
}

fn compute_desired(
    app: &AppHandle,
    icon_state: TrayIconState,
    progress: Option<TrayProgress>,
    meeting: TrayMeeting,
) -> TrayDesired {
    let (dot, meeting_minutes) = (meeting.dot, meeting.minutes);
    let settings = settings::get_settings(app);
    let theme = get_current_theme(app);
    let warning = crate::secure_input::tray_warning_active(app);
    let model_loaded = app.state::<Arc<TranscriptionManager>>().is_model_loaded();

    let mut downloaded_models: Vec<(String, String)> = app
        .state::<Arc<ModelManager>>()
        .get_available_models()
        .into_iter()
        .filter(|m| m.is_downloaded)
        .map(|m| (m.id, m.name))
        .collect();
    downloaded_models.sort_by(|a, b| a.1.cmp(&b.1));

    TrayDesired {
        icon_path: get_icon_path(theme, icon_state, warning),
        menu: MenuInputs {
            busy: icon_state.is_busy(),
            warning,
            model_loaded,
            selected_model: settings.selected_model,
            downloaded_models,
            locale: settings.app_language,
            update_checks_enabled: settings.update_checks_enabled,
            speak_accelerator: settings
                .bindings
                .get("speak_selection")
                .and_then(|b| binding_accelerator(&b.current_binding)),
            post_process_enabled: settings.post_process_enabled,
            post_process_prompts: settings
                .post_process_prompts
                .iter()
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect(),
            post_process_selected_prompt_id: settings.post_process_selected_prompt_id,
            meeting: meeting.enabled.then(|| MeetingMenu {
                recording: meeting.recording,
                processing: meeting.processing,
                can_upload_last: meeting.can_upload_last,
                recent: meeting.recent,
                accelerator: settings
                    .bindings
                    .get(settings::MEETING_BINDING_ID)
                    .and_then(|b| binding_accelerator(&b.current_binding)),
            }),
        },
        progress,
        dot,
        meeting_minutes,
    }
}

/// Menu accelerator for a stored shortcut ("ctrl+option+command+s" →
/// "Ctrl+Alt+Cmd+S"). `None` for shortcuts a menu can't display, such as ones
/// using Fn or a modifier alone.
fn binding_accelerator(binding: &str) -> Option<String> {
    let mut modifiers = Vec::new();
    let mut key = None;
    for token in binding.split('+').map(|t| t.trim().to_ascii_lowercase()) {
        let modifier = match token.as_str() {
            "ctrl" | "control" => Some("Ctrl"),
            "option" | "alt" => Some("Alt"),
            "shift" => Some("Shift"),
            "command" | "cmd" | "super" | "meta" => Some("Super"),
            _ => None,
        };
        if let Some(modifier) = modifier {
            modifiers.push(modifier.to_string());
            continue;
        }
        if key.is_some() {
            return None;
        }
        key = Some(match token.as_str() {
            "space" => "Space".to_string(),
            "escape" | "esc" => "Escape".to_string(),
            "enter" | "return" => "Enter".to_string(),
            "tab" => "Tab".to_string(),
            "backspace" => "Backspace".to_string(),
            "delete" => "Delete".to_string(),
            "up" | "down" | "left" | "right" => {
                let mut name = token.clone();
                name[..1].make_ascii_uppercase();
                name
            }
            k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => {
                k.to_ascii_uppercase()
            }
            k if k.len() > 1
                && k.starts_with('f')
                && k[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) =>
            {
                k.to_ascii_uppercase()
            }
            _ => return None,
        });
    }
    let key = key?;
    modifiers.push(key);
    Some(modifiers.join("+"))
}

fn post_apply(app: &AppHandle) {
    let handle = app.clone();
    if let Err(err) = app.run_on_main_thread(move || apply_on_main(&handle)) {
        // Event loop is gone (shutdown). Clear `pending` so a later call, if
        // any, doesn't wait forever for an apply that will never run.
        error!("Failed to dispatch tray update to the main thread: {err}");
        if let Some(state) = app.try_state::<TrayState>() {
            state.lock().pending = false;
        }
    }
}

/// The single writer to the native tray. Runs on the main thread.
fn apply_on_main(app: &AppHandle) {
    let Some(state) = app.try_state::<TrayState>() else {
        return;
    };
    let Some(tray) = app.try_state::<TrayIcon>() else {
        return;
    };

    let started = Instant::now();
    let menu_bar_dark = menu_bar_is_dark(app, &tray);
    let (desired, icon, shown_icon, icon_changed, menu_changed, progress_changed, title_changed) = {
        let mut inner = state.lock();
        inner.pending = false;
        let Some(desired) = inner.desired.clone() else {
            return;
        };
        let shown_icon: ShownIcon = (
            desired.icon_path,
            desired.dot.map(|dot| (dot, menu_bar_dark)),
        );
        let icon_changed = inner.applied_icon != Some(shown_icon);
        let menu_changed = inner.applied_menu.as_ref() != Some(&desired.menu);
        let progress_changed = inner.applied_progress != desired.progress;
        let title_changed = inner.applied_title != desired.title();
        if !icon_changed && !menu_changed && !progress_changed && !title_changed {
            trace!("tray apply: nothing changed");
            return;
        }
        let icon = inner.icons.get(desired.icon_path).cloned();
        (
            desired,
            icon,
            shown_icon,
            icon_changed,
            menu_changed,
            progress_changed,
            title_changed,
        )
    };

    // Each part is recorded as applied only if its native call succeeded, so a
    // transient failure is retried on the next sync instead of being
    // remembered as displayed.
    let mut icon_ok = false;
    if icon_changed {
        match icon {
            Some(image) => {
                // macOS paints templates in one colour, so a coloured dot
                // needs an ordinary image in the menu bar's own colour.
                let (image, template) = match shown_icon.1 {
                    Some((dot, dark)) => (with_dot(&image, dot, dark), false),
                    None => (image, true),
                };
                match tray.set_icon_with_as_template(Some(image), template) {
                    Ok(()) => icon_ok = true,
                    Err(err) => {
                        error!("Failed to update tray icon '{}': {err}", desired.icon_path)
                    }
                }
            }
            None => error!("Tray icon '{}' is not loaded", desired.icon_path),
        }
    }

    let mut menu_ok = false;
    if menu_changed {
        match build_menu(app, &desired.menu) {
            Ok(menu) => match tray.set_menu(Some(menu)) {
                Ok(()) => menu_ok = true,
                Err(err) => error!("Failed to set tray menu: {err}"),
            },
            Err(err) => error!("Failed to build tray menu: {err}"),
        }
    }

    // Best-effort: logged, not retried. The tooltip is cosmetic and can only
    // fail on Windows, where a failing Shell_NotifyIcon call means the icon is
    // failing too. Gating `menu_ok` on it would re-run the full menu rebuild
    // on every sync for the cheapest mutation. The title is macOS/Linux only
    // and unsupported (a no-op error) on Windows.
    if menu_ok || progress_changed {
        let tooltip = tooltip_text(&desired.menu, desired.progress);
        if let Err(err) = tray.set_tooltip(Some(tooltip)) {
            error!("Failed to set tray tooltip: {err}");
        }
    }
    if title_changed {
        // An empty title, not `None`: tray-icon's macOS backend ignores `None`
        // and would leave the last text next to the icon.
        if let Err(err) = tray.set_title(Some(desired.title())) {
            debug!("Failed to set tray title: {err}");
        }
    }

    {
        let mut inner = state.lock();
        if icon_ok {
            inner.applied_icon = Some(shown_icon);
        }
        if menu_ok {
            inner.applied_menu = Some(desired.menu.clone());
        }
        inner.applied_progress = desired.progress;
        inner.applied_title = desired.title();
    }

    debug!(
        "tray apply: icon={} menu={} busy={} took={:?}",
        if icon_changed {
            desired.icon_path
        } else {
            "unchanged"
        },
        if menu_changed { "rebuilt" } else { "unchanged" },
        desired.menu.busy,
        started.elapsed()
    );
}

/// Whether the menu bar around the icon is dark. It follows the wallpaper, not
/// only the system theme, so the status item itself is asked.
#[cfg(target_os = "macos")]
fn menu_bar_is_dark(_app: &AppHandle, tray: &TrayIcon) -> bool {
    use objc2_app_kit::NSAppearanceCustomization;
    tray.with_inner_tray_icon(|inner| {
        let main_thread = objc2::MainThreadMarker::new()?;
        let button = inner.ns_status_item()?.button(main_thread)?;
        // NSAppearanceNameDarkAqua, …VibrantDark and the high-contrast ones.
        let name = button.effectiveAppearance().name();
        Some(name.to_string().contains("Dark"))
    })
    .ok()
    .flatten()
    .unwrap_or(true)
}

#[cfg(not(target_os = "macos"))]
fn menu_bar_is_dark(app: &AppHandle, _tray: &TrayIcon) -> bool {
    get_current_theme(app) != AppTheme::Light
}

/// The icon's shape in white or black with a coloured dot in its lower right
/// corner, separated by a transparent ring.
fn with_dot(icon: &Image<'_>, dot: Dot, dark: bool) -> Image<'static> {
    let colour = match dot {
        Dot::Recording => [0x30, 0xd1, 0x58],
        Dot::Processing => [0xff, 0x9f, 0x0a],
        Dot::Problem => [0xff, 0x45, 0x3a],
    };
    let ink = if dark { 0xff } else { 0x00 };
    let (width, height) = (icon.width(), icon.height());
    let side = width.min(height) as f32;
    let radius = side * 0.2;
    let gap = side * 0.07;
    let (cx, cy) = (width as f32 - radius, height as f32 - radius);
    let mut rgba = Vec::with_capacity(icon.rgba().len());
    for (i, pixel) in icon.rgba().as_chunks::<4>().0.iter().enumerate() {
        let x = (i as u32 % width) as f32 + 0.5;
        let y = (i as u32 / width) as f32 + 0.5;
        let distance = (x - cx).hypot(y - cy);
        // Share of the pixel inside a circle, for smooth edges.
        let inside = |r: f32| (r - distance + 0.5).clamp(0.0, 1.0);
        let dot_share = inside(radius);
        if dot_share > 0.0 {
            rgba.extend_from_slice(&colour);
            rgba.push((dot_share * 255.0).round() as u8);
        } else {
            rgba.extend_from_slice(&[ink; 3]);
            rgba.push((f32::from(pixel[3]) * (1.0 - inside(radius + gap))).round() as u8);
        }
    }
    Image::new_owned(rgba, width, height)
}

fn load_tray_icon(resolved_icon_path: tauri::Result<PathBuf>) -> tauri::Result<Image<'static>> {
    let resolved_icon_path = resolved_icon_path?;
    Image::from_path(&resolved_icon_path).map(Image::to_owned)
}

pub fn tray_tooltip() -> String {
    version_label()
}

fn version_label() -> String {
    if cfg!(debug_assertions) {
        format!("Popizdim v{} (Dev)", env!("CARGO_PKG_VERSION"))
    } else {
        format!("Popizdim v{}", env!("CARGO_PKG_VERSION"))
    }
}

/// Secure Input warning label. Locales that haven't translated the key yet
/// get the English string rather than a blank entry (build.rs emits "" for
/// missing keys).
fn secure_input_warning_label(strings: &TrayStrings) -> String {
    if strings.secure_input_warning.is_empty() {
        get_tray_translations(Some("en".to_string())).secure_input_warning
    } else {
        strings.secure_input_warning.clone()
    }
}

/// Tooltip for the given menu inputs and file-processing progress.
fn tooltip_text(inputs: &MenuInputs, progress: Option<TrayProgress>) -> String {
    let strings = get_tray_translations(Some(inputs.locale.clone()));
    let mut tooltip = version_label();
    if inputs.warning {
        tooltip = format!("{} — {}", tooltip, secure_input_warning_label(&strings));
    }
    if let Some(progress) = progress {
        tooltip = format!(
            "{} — {} {}",
            tooltip,
            strings.processing_file,
            progress.label()
        );
    }
    tooltip
}

/// Builds the tray menu for the given inputs. Pure with respect
/// to app state: everything it depends on is in `inputs`, plus the
/// process-constant `HANDY_DISABLE_UPDATER` env flag behind
/// `update_checks_forced_disabled()`, which cannot change during a run.
fn build_menu(app: &AppHandle, inputs: &MenuInputs) -> tauri::Result<Menu<tauri::Wry>> {
    let strings = get_tray_translations(Some(inputs.locale.clone()));

    // Secure Input warning entry (macOS): clicking opens the settings window
    // where the full warning banner explains the situation.
    let secure_input_warning = if inputs.warning {
        Some(MenuItem::with_id(
            app,
            "secure_input_warning",
            secure_input_warning_label(&strings),
            true,
            None::<&str>,
        )?)
    } else {
        None
    };

    // Platform-specific accelerators
    #[cfg(target_os = "macos")]
    let (settings_accelerator, quit_accelerator) = (Some("Cmd+,"), Some("Cmd+Q"));
    #[cfg(not(target_os = "macos"))]
    let (settings_accelerator, quit_accelerator) = (Some("Ctrl+,"), Some("Ctrl+Q"));

    // Create common menu items
    let version_label = version_label();
    let version_i = MenuItem::with_id(app, "version", &version_label, false, None::<&str>)?;
    let settings_i = MenuItem::with_id(
        app,
        "settings",
        &strings.settings,
        true,
        settings_accelerator,
    )?;
    let check_updates_i = MenuItem::with_id(
        app,
        "check_updates",
        &strings.check_updates,
        inputs.update_checks_enabled,
        None::<&str>,
    )?;
    // Disabled while recording or transcribing: the result message would
    // replace the recording overlay.
    let add_to_dictionary_i = MenuItem::with_id(
        app,
        "add_to_dictionary",
        &strings.add_to_dictionary,
        !inputs.busy,
        None::<&str>,
    )?;
    // Disabled while a recording or transcription is in progress: a file
    // transcription would compete with it for the model.
    let transcribe_file_i = MenuItem::with_id(
        app,
        "transcribe_file",
        &strings.transcribe_file,
        !inputs.busy,
        None::<&str>,
    )?;
    // Reads the selection aloud (or stops speech); the shortcut is shown in
    // grey. An accelerator the menu rejects only drops the hint.
    let speak_text_i = MenuItem::with_id(
        app,
        "speak_text",
        &strings.speak_text,
        true,
        inputs.speak_accelerator.as_deref(),
    )
    .or_else(|e| {
        warn!("Tray: cannot show the speak shortcut as an accelerator: {e}");
        MenuItem::with_id(app, "speak_text", &strings.speak_text, true, None::<&str>)
    })?;
    let copy_last_transcript_i = MenuItem::with_id(
        app,
        "copy_last_transcript",
        &strings.copy_last_transcript,
        true,
        None::<&str>,
    )?;
    let quit_i = MenuItem::with_id(app, "quit", &strings.quit, true, quit_accelerator)?;
    let separator = || PredefinedMenuItem::separator(app);

    let post_process_submenu = build_post_process_submenu(app, inputs, &strings)?;

    let menu = if inputs.busy {
        let cancel_i = MenuItem::with_id(app, "cancel", &strings.cancel, true, None::<&str>)?;
        Menu::with_items(
            app,
            &[
                &version_i,
                &separator()?,
                &cancel_i,
                &separator()?,
                &add_to_dictionary_i,
                &transcribe_file_i,
                &speak_text_i,
                &copy_last_transcript_i,
                &post_process_submenu,
                &separator()?,
                &settings_i,
                &check_updates_i,
                &separator()?,
                &quit_i,
            ],
        )?
    } else {
        // Build model submenu — label is the active model name
        let submenu_label = inputs
            .downloaded_models
            .iter()
            .find(|(id, _)| *id == inputs.selected_model)
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| strings.model.clone());

        let model_submenu = Submenu::with_id(app, "model_submenu", &submenu_label, true)?;
        for (id, name) in &inputs.downloaded_models {
            let is_active = *id == inputs.selected_model;
            let item_id = format!("model_select:{}", id);
            let item = CheckMenuItem::with_id(app, &item_id, name, true, is_active, None::<&str>)?;
            model_submenu.append(&item)?;
        }

        let unload_model_i = MenuItem::with_id(
            app,
            "unload_model",
            &strings.unload_model,
            inputs.model_loaded,
            None::<&str>,
        )?;

        Menu::with_items(
            app,
            &[
                &version_i,
                &separator()?,
                &add_to_dictionary_i,
                &transcribe_file_i,
                &speak_text_i,
                &copy_last_transcript_i,
                &post_process_submenu,
                &separator()?,
                &model_submenu,
                &unload_model_i,
                &separator()?,
                &settings_i,
                &check_updates_i,
                &separator()?,
                &quit_i,
            ],
        )?
    };

    // When update checks are forced off (e.g. HANDY_DISABLE_UPDATER, set by
    // the Nix package), the item is dropped from the menu rather than shown
    // disabled — it can never do anything in that case, and a disabled item
    // still shifts every entry below it by one position. A manually-disabled
    // toggle in Debug Settings keeps the old greyed-out behavior via the
    // enabled flag.
    if settings::update_checks_forced_disabled() {
        menu.remove(&check_updates_i)?;
    }

    // Meetings come first, in both layouts.
    if let Some(meeting) = &inputs.meeting {
        let lang = Lang::of(&inputs.locale);
        let mut at = 2;
        let label = if meeting.recording {
            lang.stop()
        } else {
            lang.start()
        };
        let toggle = MenuItem::with_id(app, "meeting", label, true, meeting.accelerator.as_deref())
            .or_else(|_| MenuItem::with_id(app, "meeting", label, true, None::<&str>))?;
        if meeting.recording {
            let show = MenuItem::with_id(
                app,
                "meeting_window",
                lang.show_window(),
                true,
                None::<&str>,
            )?;
            menu.insert(&show, at)?;
            at += 1;
        }
        menu.insert(&toggle, at)?;
        if meeting.processing {
            at += 1;
            menu.insert(
                &MenuItem::with_id(
                    app,
                    "meeting_processing",
                    lang.processing(),
                    false,
                    None::<&str>,
                )?,
                at,
            )?;
        }
        if meeting.can_upload_last {
            at += 1;
            menu.insert(
                &MenuItem::with_id(
                    app,
                    "meeting_upload",
                    lang.upload_last(),
                    true,
                    None::<&str>,
                )?,
                at,
            )?;
        }
        menu.insert(&build_recent_meetings_submenu(app, meeting, lang)?, at + 1)?;
        menu.insert(&separator()?, at + 2)?;
    }

    // Both layouts start with [version, separator, ...]; slot the warning in
    // right below the version line so it's the first actionable thing seen.
    if let Some(warning_item) = secure_input_warning {
        menu.insert(&warning_item, 2)?;
        menu.insert(&separator()?, 3)?;
    }

    Ok(menu)
}

/// "Recent meetings": the last ones, and the way to all of them.
fn build_recent_meetings_submenu(
    app: &AppHandle,
    meeting: &MeetingMenu,
    lang: Lang,
) -> tauri::Result<Submenu<tauri::Wry>> {
    let submenu = Submenu::with_id(app, "meeting_recent", lang.recent(), true)?;
    for (id, title) in &meeting.recent {
        submenu.append(&MenuItem::with_id(
            app,
            format!("meeting_open:{id}"),
            menu_text(title),
            true,
            None::<&str>,
        )?)?;
    }
    if meeting.recent.is_empty() {
        submenu.append(&MenuItem::with_id(
            app,
            "meeting_none",
            lang.no_meetings(),
            false,
            None::<&str>,
        )?)?;
    }
    submenu.append(&PredefinedMenuItem::separator(app)?)?;
    submenu.append(&MenuItem::with_id(
        app,
        "meeting_all",
        lang.all_meetings(),
        true,
        None::<&str>,
    )?)?;
    Ok(submenu)
}

/// A title as a menu shows it: not too wide, and with its `&` (which marks an
/// access key otherwise).
fn menu_text(title: &str) -> String {
    const MAX: usize = 48;
    let mut text: String = title.chars().take(MAX).collect();
    if title.chars().count() > MAX {
        text.push('…');
    }
    text.replace('&', "&&")
}

/// The prompt the "Post-processing" dropdown shows as active: `None` when
/// post-processing is off or the selected prompt no longer exists.
fn active_post_process_prompt(inputs: &MenuInputs) -> Option<&(String, String)> {
    if !inputs.post_process_enabled {
        return None;
    }
    let selected = inputs.post_process_selected_prompt_id.as_ref()?;
    inputs
        .post_process_prompts
        .iter()
        .find(|(id, _)| id == selected)
}

/// "Post-processing" dropdown: "Off" plus one entry per prompt, with exactly
/// one checked. The title shows the current state, like the model submenu.
fn build_post_process_submenu(
    app: &AppHandle,
    inputs: &MenuInputs,
    strings: &TrayStrings,
) -> tauri::Result<Submenu<tauri::Wry>> {
    let active_prompt = active_post_process_prompt(inputs);
    let state_label = active_prompt
        .map(|(_, name)| name.as_str())
        .unwrap_or(strings.post_process_off.as_str());
    let title = format!("{}: {}", strings.post_processing, state_label);

    let submenu = Submenu::with_id(app, "post_process_submenu", &title, true)?;
    submenu.append(&CheckMenuItem::with_id(
        app,
        "post_process_off",
        &strings.post_process_off,
        true,
        active_prompt.is_none(),
        None::<&str>,
    )?)?;
    for (id, name) in &inputs.post_process_prompts {
        let is_active = active_prompt.is_some_and(|(active_id, _)| active_id == id);
        submenu.append(&CheckMenuItem::with_id(
            app,
            format!("post_process_prompt:{id}"),
            name,
            true,
            is_active,
            None::<&str>,
        )?)?;
    }
    Ok(submenu)
}

fn last_transcript_text(entry: &HistoryEntry) -> &str {
    entry
        .post_processed_text
        .as_deref()
        .unwrap_or(&entry.transcription_text)
}

pub fn set_tray_visibility(app: &AppHandle, visible: bool) {
    let tray = app.state::<TrayIcon>();
    if let Err(e) = tray.set_visible(visible) {
        error!("Failed to set tray visibility: {}", e);
    } else {
        info!("Tray visibility set to: {}", visible);
    }
}

/// Recovery for the macOS tray-disappearance bug (#1948, tauri-apps/tauri#12060):
/// the `NSStatusItem` can silently vanish with no error surfaced to the app.
/// Hiding and re-showing the tray recreates it with its current icon, menu and
/// tooltip. Called when the user "relaunches" Handy while it is already running
/// (`RunEvent::Reopen` for Spotlight/Finder/Dock, the single-instance callback
/// for a second process) — the natural "where did my icon go?" moment — so a
/// relaunch brings the icon back without a full quit.
#[cfg(target_os = "macos")]
pub fn recreate_tray_icon(app: &AppHandle) {
    let no_tray = app
        .try_state::<crate::cli::CliArgs>()
        .map(|args| args.no_tray)
        .unwrap_or(false);
    if no_tray || !settings::get_settings(app).show_tray_icon {
        return;
    }
    let Some(tray) = app.try_state::<TrayIcon>() else {
        return;
    };
    info!("Recreating tray icon on relaunch");
    if let Err(e) = tray.set_visible(false).and_then(|_| tray.set_visible(true)) {
        error!("Failed to recreate tray icon: {}", e);
    }
}

pub fn copy_last_transcript(app: &AppHandle) {
    let history_manager = app.state::<Arc<HistoryManager>>();
    let entry = match history_manager.get_latest_completed_entry() {
        Ok(Some(entry)) => entry,
        Ok(None) => {
            warn!("No completed transcription history entries available for tray copy.");
            return;
        }
        Err(err) => {
            error!(
                "Failed to fetch last completed transcription entry: {}",
                err
            );
            return;
        }
    };

    let text = last_transcript_text(&entry);
    if text.trim().is_empty() {
        warn!("Last completed transcription is empty; skipping tray copy.");
        return;
    }

    if let Err(err) = app.clipboard().write_text(text) {
        error!("Failed to copy last transcript to clipboard: {}", err);
        return;
    }

    info!("Copied last transcript to clipboard via tray.");
}

#[cfg(test)]
mod tests {
    use super::{
        active_post_process_prompt, binding_accelerator, last_transcript_text, load_tray_icon,
        tooltip_text, version_label, with_dot, MenuInputs, TrayDesired, TrayIconState,
        TrayProgress,
    };
    use crate::managers::history::HistoryEntry;
    use crate::meeting::Dot;
    use tauri::image::Image;

    fn build_entry(transcription: &str, post_processed: Option<&str>) -> HistoryEntry {
        HistoryEntry {
            id: 1,
            file_name: "popizdim-1.wav".to_string(),
            timestamp: 0,
            saved: false,
            title: "Recording".to_string(),
            transcription_text: transcription.to_string(),
            post_processed_text: post_processed.map(|text| text.to_string()),
            post_process_prompt: None,
            post_process_requested: false,
        }
    }

    fn inputs(busy: bool) -> MenuInputs {
        MenuInputs {
            busy,
            warning: false,
            model_loaded: true,
            selected_model: "small".to_string(),
            downloaded_models: vec![("small".to_string(), "Small".to_string())],
            locale: "en".to_string(),
            update_checks_enabled: true,
            speak_accelerator: binding_accelerator("ctrl+option+command+s"),
            post_process_enabled: false,
            post_process_prompts: vec![("polite".to_string(), "Polite".to_string())],
            post_process_selected_prompt_id: None,
            meeting: None,
        }
    }

    #[test]
    fn the_title_shows_hours_and_minutes_of_a_meeting() {
        let mut desired = TrayDesired {
            icon_path: "resources/tray_idle.png",
            menu: inputs(false),
            progress: None,
            dot: Some(Dot::Recording),
            meeting_minutes: Some(42),
        };
        assert_eq!(desired.title(), "0:42");
        desired.meeting_minutes = Some(125);
        assert_eq!(desired.title(), "2:05");
        desired.progress = Some(TrayProgress::Percent(7));
        assert_eq!(desired.title(), "7%");
        desired.progress = None;
        desired.meeting_minutes = None;
        assert_eq!(desired.title(), "");
    }

    #[test]
    fn the_dot_is_coloured_and_the_icon_follows_the_menu_bar() {
        let icon = Image::new_owned([0, 0, 0, 255].repeat(44 * 44), 44, 44);
        let pixel =
            |image: &Image, x: usize, y: usize| image.rgba()[(y * 44 + x) * 4..][..4].to_vec();
        let dark = with_dot(&icon, Dot::Problem, true);
        assert_eq!(pixel(&dark, 2, 2), [255, 255, 255, 255]);
        assert_eq!(pixel(&dark, 35, 35), [0xff, 0x45, 0x3a, 255]);
        // The ring between them is empty.
        assert_eq!(pixel(&dark, 35, 25)[3], 0);
        assert_eq!(
            pixel(&with_dot(&icon, Dot::Recording, false), 2, 2),
            [0, 0, 0, 255]
        );
    }

    #[test]
    fn speak_shortcut_becomes_a_menu_accelerator() {
        assert_eq!(
            binding_accelerator("ctrl+option+command+s").as_deref(),
            Some("Ctrl+Alt+Super+S")
        );
        assert_eq!(
            binding_accelerator("option+shift+r").as_deref(),
            Some("Alt+Shift+R")
        );
        assert_eq!(
            binding_accelerator("ctrl+alt+r").as_deref(),
            Some("Ctrl+Alt+R")
        );
        assert_eq!(
            binding_accelerator("option+space").as_deref(),
            Some("Alt+Space")
        );
        assert_eq!(
            binding_accelerator("command+f5").as_deref(),
            Some("Super+F5")
        );
        // Not expressible as a menu accelerator: no hint, item still shown.
        assert_eq!(binding_accelerator("fn+s"), None);
        assert_eq!(binding_accelerator("ctrl+option"), None);
        assert_eq!(binding_accelerator("a+b"), None);
        assert_eq!(binding_accelerator(""), None);
    }

    #[test]
    fn uses_post_processed_text_when_available() {
        let entry = build_entry("raw", Some("processed"));
        assert_eq!(last_transcript_text(&entry), "processed");
    }

    #[test]
    fn falls_back_to_raw_transcription() {
        let entry = build_entry("raw", None);
        assert_eq!(last_transcript_text(&entry), "raw");
    }

    #[test]
    fn tray_icon_resolution_failure_is_returned_instead_of_panicking() {
        assert!(load_tray_icon(Err(tauri::Error::UnknownPath)).is_err());
    }

    #[test]
    fn tray_icon_returns_err_when_file_does_not_exist() {
        let dir = tempfile::tempdir().expect("failed to create tempdir");
        let missing = dir.path().join("does_not_exist.png");
        assert!(load_tray_icon(Ok(missing)).is_err());
    }

    #[test]
    fn recording_and_transcribing_share_a_menu() {
        // The icon differs but the menu inputs are identical, so a
        // Recording -> Transcribing transition must not rebuild the menu.
        let recording = TrayDesired {
            icon_path: "resources/tray_recording.png",
            menu: inputs(TrayIconState::Recording.is_busy()),
            progress: None,
            dot: None,
            meeting_minutes: None,
        };
        let transcribing = TrayDesired {
            icon_path: "resources/tray_transcribing.png",
            menu: inputs(TrayIconState::Transcribing.is_busy()),
            progress: None,
            dot: None,
            meeting_minutes: None,
        };
        assert_ne!(recording.icon_path, transcribing.icon_path);
        assert_eq!(recording.menu, transcribing.menu);
    }

    #[test]
    fn tooltip_shows_file_progress() {
        let base = tooltip_text(&inputs(false), None);
        assert_eq!(base, version_label());

        let busy = tooltip_text(&inputs(true), Some(TrayProgress::Percent(35)));
        assert!(busy.starts_with(&base), "{busy}");
        assert!(busy.ends_with("Processing file 35%"), "{busy}");

        let unknown = tooltip_text(&inputs(true), Some(TrayProgress::Indeterminate));
        assert!(unknown.ends_with("Processing file …"), "{unknown}");
    }

    #[test]
    fn progress_label_caps_at_100() {
        assert_eq!(TrayProgress::Percent(250).label(), "100%");
    }

    #[test]
    fn post_process_dropdown_state_follows_settings() {
        let mut menu = inputs(false);
        menu.post_process_prompts = vec![
            ("clean".to_string(), "Clean".to_string()),
            ("polite".to_string(), "Polite".to_string()),
        ];

        // Off, even with a prompt remembered.
        menu.post_process_selected_prompt_id = Some("polite".to_string());
        assert_eq!(active_post_process_prompt(&menu), None);

        // On: the remembered prompt is the active one.
        menu.post_process_enabled = true;
        assert_eq!(
            active_post_process_prompt(&menu).map(|(id, _)| id.as_str()),
            Some("polite")
        );

        // On, but the selected prompt was deleted: shown as Off.
        menu.post_process_selected_prompt_id = Some("gone".to_string());
        assert_eq!(active_post_process_prompt(&menu), None);
        menu.post_process_selected_prompt_id = None;
        assert_eq!(active_post_process_prompt(&menu), None);
    }

    #[test]
    fn long_titles_fit_into_the_menu() {
        assert_eq!(super::menu_text("Цены & сроки"), "Цены && сроки");
        let long = super::menu_text(&"щ".repeat(80));
        assert!(long.ends_with('…') && long.chars().count() == 49);
    }

    #[test]
    fn idle_and_busy_menus_differ() {
        assert_ne!(inputs(false), inputs(true));
    }
}
