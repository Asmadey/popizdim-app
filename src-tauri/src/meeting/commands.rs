//! Commands of the meetings section, the meeting window and the window under
//! the tray icon.

use super::types::{
    ChatMessage, GoogleStatus, MeetingCategory, MeetingDetails, MeetingFound, MeetingSettingsPatch,
    MeetingStatus, NoteBlock, SpeakerModel, SystemAudioPermission,
};
use super::{cabinet, google, speakers, MeetingManager};
use crate::settings;
use std::ops::ControlFlow;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

fn manager(app: &AppHandle) -> Result<Arc<MeetingManager>, String> {
    app.try_state::<Arc<MeetingManager>>()
        .map(|state| Arc::clone(&state))
        .ok_or_else(|| "meetings are not ready yet".to_string())
}

/// Runs work that may block (audio devices, files) off the async runtime.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Whether this Mac can record meetings; the section is hidden otherwise.
#[tauri::command]
#[specta::specta]
pub fn is_meeting_supported() -> bool {
    meeting_capture::supported()
}

#[tauri::command]
#[specta::specta]
pub async fn update_meeting_settings(
    app: AppHandle,
    patch: MeetingSettingsPatch,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    patch.apply(&mut settings)?;
    settings::write_settings(&app, settings);
    let manager = manager(&app)?;
    blocking(move || {
        manager.settings_changed();
        Ok(())
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn start_meeting(app: AppHandle) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.start()).await
}

#[tauri::command]
#[specta::specta]
pub async fn stop_meeting(app: AppHandle) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.stop()).await
}

#[tauri::command]
#[specta::specta]
pub fn get_meeting_status(app: AppHandle) -> MeetingStatus {
    match manager(&app) {
        Ok(manager) => manager.status(),
        Err(_) => MeetingStatus::idle(),
    }
}

/// `false` (also when the window is closed) keeps the meeting on this Mac.
#[tauri::command]
#[specta::specta]
pub async fn answer_meeting_upload(app: AppHandle, upload: bool) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || {
        manager.answer_upload(upload);
        Ok(())
    })
    .await
}

/// Uploads the last meeting that is not in the cloud yet; also "try again".
#[tauri::command]
#[specta::specta]
pub async fn upload_last_meeting(app: AppHandle) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.upload_last()).await
}

/// Closes the window, whatever it shows.
#[tauri::command]
#[specta::specta]
pub async fn dismiss_meeting_problem(app: AppHandle) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || {
        manager.dismiss_popup();
        Ok(())
    })
    .await
}

/// Shows the transcript in Finder and closes the window.
#[tauri::command]
#[specta::specta]
pub fn reveal_meeting_file(app: AppHandle) -> Result<(), String> {
    manager(&app)?.show_file(true)
}

/// Opens the transcript and closes the window.
#[tauri::command]
#[specta::specta]
pub fn open_meeting_file(app: AppHandle) -> Result<(), String> {
    manager(&app)?.show_file(false)
}

#[tauri::command]
#[specta::specta]
pub fn get_speaker_model(app: AppHandle) -> SpeakerModel {
    speakers::status(&app)
}

/// Resolves when the download ends; progress comes as `speaker-model-progress`.
#[tauri::command]
#[specta::specta]
pub async fn download_speaker_model(app: AppHandle) -> Result<(), String> {
    blocking(move || {
        speakers::download(&app, &mut |_| ControlFlow::Continue(())).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub fn cancel_speaker_model_download() {
    speakers::cancel_download();
}

#[tauri::command]
#[specta::specta]
pub async fn delete_speaker_model(app: AppHandle) -> Result<(), String> {
    blocking(move || speakers::delete(&app)).await
}

#[tauri::command]
#[specta::specta]
pub async fn get_system_audio_permission() -> SystemAudioPermission {
    tauri::async_runtime::spawn_blocking(|| match meeting_capture::system_audio_permission() {
        meeting_capture::Permission::Granted => SystemAudioPermission::Granted,
        meeting_capture::Permission::Denied => SystemAudioPermission::Denied,
        meeting_capture::Permission::Unknown => SystemAudioPermission::Unknown,
    })
    .await
    .unwrap_or(SystemAudioPermission::Unknown)
}

/// Shows the macOS prompt if it was not answered yet.
#[tauri::command]
#[specta::specta]
pub async fn request_system_audio_permission() -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    meeting_capture::request_system_audio_permission(move |granted| {
        let _ = tx.send(granted);
    });
    rx.await.unwrap_or(false)
}

/// Checks the saved address and key of the cabinet.
#[tauri::command]
#[specta::specta]
pub async fn check_cabinet(app: AppHandle) -> Result<(), String> {
    let settings = settings::get_settings(&app);
    cabinet::Cabinet::from_settings(&settings)?
        .ping()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub fn get_google_status(app: AppHandle) -> GoogleStatus {
    google::status(&app)
}

/// Opens the browser and resolves when the user has signed in (or gave up).
#[tauri::command]
#[specta::specta]
pub async fn connect_google(app: AppHandle) -> Result<GoogleStatus, String> {
    google::connect(&app).await?;
    if let Ok(manager) = manager(&app) {
        let _ = blocking(move || {
            manager.refresh_tray();
            Ok(())
        })
        .await;
    }
    Ok(google::status(&app))
}

#[tauri::command]
#[specta::specta]
pub async fn disconnect_google(app: AppHandle) -> Result<(), String> {
    google::disconnect(&app).await?;
    if let Ok(manager) = manager(&app) {
        let _ = blocking(move || {
            manager.refresh_tray();
            Ok(())
        })
        .await;
    }
    Ok(())
}

/// Meetings on this Mac, newest first. `query` is looked for in titles, notes
/// and transcripts; empty for all of them.
#[tauri::command]
#[specta::specta]
pub async fn list_meetings(app: AppHandle, query: String) -> Result<Vec<MeetingFound>, String> {
    let manager = manager(&app)?;
    blocking(move || Ok(manager.list(&query))).await
}

/// The whole meeting; while it is recorded with the draft transcript so far.
#[tauri::command]
#[specta::specta]
pub async fn get_meeting(app: AppHandle, id: String) -> Result<MeetingDetails, String> {
    let manager = manager(&app)?;
    blocking(move || manager.details(&id)).await
}

/// Shows the meeting in the meeting window.
#[tauri::command]
#[specta::specta]
pub async fn open_meeting_window(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.open_window(&id)).await
}

/// What the meeting window has to show; the page asks when it is ready.
#[tauri::command]
#[specta::specta]
pub async fn current_window_meeting(app: AppHandle) -> Result<Option<String>, String> {
    let manager = manager(&app)?;
    Ok(manager.window_meeting())
}

/// Goes on recording in the same meeting.
#[tauri::command]
#[specta::specta]
pub async fn resume_meeting(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.resume(&id)).await
}

/// An empty title brings the default one back.
#[tauri::command]
#[specta::specta]
pub async fn rename_meeting(app: AppHandle, id: String, title: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.rename(&id, &title)).await
}

/// Puts the meeting into a category, or into a section without one. With a
/// category `team` does not matter: the meeting is where its category is.
#[tauri::command]
#[specta::specta]
pub async fn set_meeting_place(
    app: AppHandle,
    id: String,
    category_id: Option<String>,
    team: bool,
) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.set_place(&id, category_id, team)).await
}

/// `speaker` as in a line: "me", "1", … An empty name brings the label back.
#[tauri::command]
#[specta::specta]
pub async fn rename_meeting_speaker(
    app: AppHandle,
    id: String,
    speaker: String,
    name: String,
) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.rename_speaker(&id, &speaker, &name)).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_meeting_notes(
    app: AppHandle,
    id: String,
    notes: Vec<NoteBlock>,
) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.save_notes(&id, notes)).await
}

/// Moves the meeting's folder to the Trash. A copy in a cloud stays.
#[tauri::command]
#[specta::specta]
pub async fn delete_meeting(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.delete(&id)).await
}

/// Takes a deleted meeting back.
#[tauri::command]
#[specta::specta]
pub async fn restore_meeting(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.restore(&id)).await
}

/// Shows the meeting's folder in Finder.
#[tauri::command]
#[specta::specta]
pub async fn reveal_meeting(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.reveal(&id)).await
}

/// Uploads the current version to every connected cloud.
#[tauri::command]
#[specta::specta]
pub async fn upload_meeting(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.upload(&id)).await
}

#[tauri::command]
#[specta::specta]
pub async fn list_meeting_categories(app: AppHandle) -> Result<Vec<MeetingCategory>, String> {
    let manager = manager(&app)?;
    Ok(manager.list_categories())
}

/// Returns the existing category when there is one of this name, in whichever
/// section it is.
#[tauri::command]
#[specta::specta]
pub async fn add_meeting_category(
    app: AppHandle,
    name: String,
    team: bool,
) -> Result<MeetingCategory, String> {
    let manager = manager(&app)?;
    blocking(move || manager.add_category(&name, team)).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_meeting_category(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.set_category_deleted(&id, true)).await
}

#[tauri::command]
#[specta::specta]
pub async fn restore_meeting_category(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.set_category_deleted(&id, false)).await
}

/// Has the model write its part of the notes anew. Returns at once; the text
/// comes as `meeting-notes` and is saved here.
#[tauri::command]
#[specta::specta]
pub async fn write_meeting_notes(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.start_notes(&id)).await
}

/// What is written so far stays. No event comes after this.
#[tauri::command]
#[specta::specta]
pub async fn cancel_meeting_notes(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || {
        manager.stop_notes(&id);
        Ok(())
    })
    .await
}

/// Returns at once; the answer comes as `meeting-answer`. Question and answer
/// are saved together at its end, and not at all when it fails.
#[tauri::command]
#[specta::specta]
pub async fn ask_meeting(app: AppHandle, id: String, question: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.start_answer(&id, &question)).await
}

/// The question and what there is of the answer stay in the chat. No event
/// comes after this.
#[tauri::command]
#[specta::specta]
pub async fn cancel_meeting_answer(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || {
        manager.stop_answer(&id);
        Ok(())
    })
    .await
}

/// Replaces the chat, e.g. with an empty one.
#[tauri::command]
#[specta::specta]
pub async fn set_meeting_chat(
    app: AppHandle,
    id: String,
    chat: Vec<ChatMessage>,
) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.set_chat(&id, chat)).await
}

/// Listens to a spoken question. Fails while the microphone is used for
/// dictation.
#[tauri::command]
#[specta::specta]
pub async fn start_meeting_question(app: AppHandle, id: String) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.start_question(&id)).await
}

/// The words of the question, "" when nothing was heard.
#[tauri::command]
#[specta::specta]
pub async fn finish_meeting_question(app: AppHandle) -> Result<String, String> {
    let manager = manager(&app)?;
    blocking(move || manager.finish_question()).await
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_meeting_question(app: AppHandle) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || {
        manager.cancel_question();
        Ok(())
    })
    .await
}

/// "Record" in the window that names a call: starts recording it.
#[tauri::command]
#[specta::specta]
pub async fn accept_meeting_call(app: AppHandle) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.answer_call(true)).await
}

/// "Not now" there, also when the window is closed.
#[tauri::command]
#[specta::specta]
pub async fn decline_meeting_call(app: AppHandle) -> Result<(), String> {
    let manager = manager(&app)?;
    blocking(move || manager.answer_call(false)).await
}
