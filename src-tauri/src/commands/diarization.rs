//! Settings command for speaker labels in transcribed files. The model itself
//! is shared with meetings: see `meeting::commands`.

use crate::settings;
use tauri::AppHandle;

#[tauri::command]
#[specta::specta]
pub fn change_diarization_enabled_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.diarization_enabled = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}
