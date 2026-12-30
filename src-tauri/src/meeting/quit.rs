//! Asks before Popizdim quits during a recording. Nothing is lost either way:
//! the recording is on disk and gets processed at the next launch.

use super::strings::Lang;
use super::MeetingManager;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

/// The user confirmed; let the app go.
static CONFIRMED: AtomicBool = AtomicBool::new(false);
static ASKING: AtomicBool = AtomicBool::new(false);

/// Whether the app may quit now. While a meeting is recorded this shows the
/// question and returns `false`; the app quits later if the user agrees.
pub fn may_quit(app: &AppHandle) -> bool {
    if CONFIRMED.load(Ordering::SeqCst) {
        return true;
    }
    let Some(manager) = app.try_state::<Arc<MeetingManager>>() else {
        return true;
    };
    if !manager.is_recording() {
        return true;
    }
    if ASKING.swap(true, Ordering::SeqCst) {
        return false;
    }
    let lang = Lang::of(&crate::settings::get_settings(app).app_language);
    let handle = app.clone();
    app.dialog()
        .message(lang.quit_text())
        .title(lang.quit_title())
        .buttons(MessageDialogButtons::OkCancelCustom(
            lang.quit_yes().to_string(),
            lang.quit_no().to_string(),
        ))
        .show(move |quit| {
            ASKING.store(false, Ordering::SeqCst);
            if !quit {
                return;
            }
            std::thread::spawn(move || {
                if let Some(manager) = handle.try_state::<Arc<MeetingManager>>() {
                    manager.close_recording();
                }
                CONFIRMED.store(true, Ordering::SeqCst);
                handle.exit(0);
            });
        });
    false
}

/// Cmd+Q in the app menu, "Quit" in the Dock and a logout all call
/// `[NSApp terminate:]`, which Tauri does not let an app refuse. AppKit asks
/// the application delegate first, so the missing answer is added to it.
#[cfg(target_os = "macos")]
pub fn guard_termination(app: &AppHandle) {
    use objc2::encode::{Encode, Encoding};
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use std::sync::OnceLock;

    static APP: OnceLock<AppHandle> = OnceLock::new();

    extern "C-unwind" fn should_terminate(
        _delegate: *mut AnyObject,
        _selector: Sel,
        _sender: *mut AnyObject,
    ) -> usize {
        // NSTerminateNow = 1, NSTerminateCancel = 0
        usize::from(APP.get().is_none_or(may_quit))
    }

    if APP.set(app.clone()).is_err() {
        return;
    }
    let Some(main_thread) = objc2::MainThreadMarker::new() else {
        log::warn!("The quit question needs the main thread");
        return;
    };
    let Some(delegate) = objc2_app_kit::NSApplication::sharedApplication(main_thread).delegate()
    else {
        return;
    };
    let delegate: &AnyObject = delegate.as_ref();
    let class: *const AnyClass = delegate.class();
    debug_assert_eq!(usize::ENCODING, Encoding::ULongLong);
    // SAFETY: the function has the signature of applicationShouldTerminate:
    // ("Q@:@": NSUInteger, self, _cmd, object) and lives forever. The class is
    // tao's own; class_addMethod changes nothing if it has the method.
    let added = unsafe {
        let imp: Imp = std::mem::transmute(
            should_terminate as extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize,
        );
        objc2::ffi::class_addMethod(
            class.cast_mut(),
            objc2::sel!(applicationShouldTerminate:),
            imp,
            c"Q@:@".as_ptr(),
        )
    };
    if !added.as_bool() {
        log::warn!("Quitting during a meeting will not be asked about");
    }
}

#[cfg(not(target_os = "macos"))]
pub fn guard_termination(_app: &AppHandle) {}
