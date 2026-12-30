//! Types shared with the frontend.

use crate::settings::{AppSettings, MeetingAudioRetention, MeetingFormat, SecretString};
use serde::{Deserialize, Deserializer, Serialize};
use specta::Type;
use std::collections::{BTreeMap, HashMap};
use tauri_specta::Event;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MeetingPhase {
    Idle,
    Recording,
    Processing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MeetingPopupKind {
    AskUpload,
    SourceLost,
    Done,
    UploadFailed,
    Failed,
    /// A call began in another app; `title` is the app's name. Answered with
    /// `acceptMeetingCall` or `declineMeetingCall`.
    CallFound,
}

/// Where a meeting can be uploaded.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type,
)]
#[serde(rename_all = "snake_case")]
pub enum UploadTarget {
    Cabinet,
    Google,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MeetingSource {
    Mic,
    System,
}

impl From<meeting_capture::Source> for MeetingSource {
    fn from(source: meeting_capture::Source) -> Self {
        match source {
            meeting_capture::Source::Mic => Self::Mic,
            meeting_capture::Source::System => Self::System,
        }
    }
}

/// What the window under the tray icon shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct MeetingPopup {
    pub kind: MeetingPopupKind,
    pub title: String,
    /// Full path of the transcript, once it exists.
    pub file: Option<String>,
    /// Error text or another remark, e.g. that the summary failed.
    pub detail: Option<String>,
    pub duration_secs: u32,
    pub uploaded: bool,
    /// The speech model is a cloud one, so the audio does leave this Mac.
    pub audio_goes_to_cloud: bool,
    pub targets: Vec<UploadTarget>,
    pub lost: Option<MeetingSource>,
}

/// Also the `meeting-status` event, sent on every change and once a minute
/// while recording.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type, Event)]
pub struct MeetingStatus {
    pub phase: MeetingPhase,
    pub elapsed_secs: u32,
    pub popup: Option<MeetingPopup>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SpeakerModelState {
    Missing,
    Downloading,
    Ready,
}

/// The model that tells speakers apart, in meetings and in files.
#[derive(Clone, Debug, Serialize, Type)]
pub struct SpeakerModel {
    pub name: String,
    pub size_mb: u32,
    pub state: SpeakerModelState,
}

/// The `speaker-model-progress` event. The last one of a download has
/// `downloaded == total` or an `error` ("cancelled" when the user stopped it).
#[derive(Clone, Debug, Serialize, Type, Event)]
pub struct SpeakerModelProgress {
    pub downloaded: u64,
    pub total: u64,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SystemAudioPermission {
    Granted,
    Denied,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct GoogleStatus {
    /// This build has Google credentials.
    pub available: bool,
    pub email: Option<String>,
}

/// Something one person said. `speaker` is [`ME`], a number, [`OTHER`] while
/// the speaker model has not decided, or empty without speaker labels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct MeetingLine {
    pub speaker: String,
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
}

/// The microphone.
pub const ME: &str = "me";
/// Somebody on the other side, not known who yet.
pub const OTHER: &str = "other";

impl MeetingLine {
    /// Whether the line comes from the microphone's track.
    pub fn is_mine(&self) -> bool {
        self.speaker == ME
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    P,
    H1,
    H2,
    Li,
}

/// One paragraph of the notes. The only inline markup is `**bold**`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct NoteBlock {
    pub kind: NoteKind,
    /// Nesting of a list item, from 0.
    pub level: u32,
    pub text: String,
    /// Written by the model and not by the owner.
    pub ai: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ChatMessage {
    pub mine: bool,
    pub text: String,
    /// Asked while recording: how much of the conversation was known then.
    pub known_ms: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MeetingState {
    Recording,
    Processing,
    Ready,
    Failed,
}

/// Whether the clouds have the meeting as it is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MeetingCloud {
    /// No cloud is connected.
    Off,
    None,
    Busy,
    Done,
    /// Changed since the upload.
    Old,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct MeetingItem {
    pub id: String,
    /// Empty until the meeting has a name of its own.
    pub title: String,
    /// RFC 3339 with the local offset.
    pub started_at: String,
    pub duration_secs: u32,
    pub category_id: Option<String>,
    /// In the section of the team and not in the personal one.
    pub team: bool,
    pub state: MeetingState,
    /// Why processing or the last upload failed.
    pub error: Option<String>,
    pub cloud: MeetingCloud,
    pub cabinet_url: Option<String>,
    pub google_url: Option<String>,
    /// Popizdim opened the document to anyone with the link.
    pub google_open: bool,
    pub has_audio: bool,
}

/// Where a recording went on after a stop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct MeetingResumed {
    pub at_ms: u32,
    /// RFC 3339 with the local offset.
    pub at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct MeetingDetails {
    pub item: MeetingItem,
    pub lines: Vec<MeetingLine>,
    pub resumed: Vec<MeetingResumed>,
    /// Names the owner gave, by `speaker` of a line.
    pub speakers: BTreeMap<String, String>,
    pub notes: Vec<NoteBlock>,
    /// Length of the recording the model's notes were written from.
    pub notes_until_ms: Option<u32>,
    pub chat: Vec<ChatMessage>,
}

/// A row of the list. `found` is the phrase that matched the search when the
/// title did not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct MeetingFound {
    pub item: MeetingItem,
    pub found: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct MeetingCategory {
    pub id: String,
    pub name: String,
    /// Of the team; the others are personal.
    pub team: bool,
}

/// `meeting-window-show`: the meeting window has to show this meeting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type, Event)]
pub struct MeetingWindowShow {
    pub id: String,
}

/// `meetings-changed`: read the meeting (or, with `null`, everything) again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type, Event)]
pub struct MeetingsChanged {
    pub id: Option<String>,
}

/// `show-section`: the main window has to open this section.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type, Event)]
pub struct ShowSection {
    pub section: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MeetingLiveState {
    Ok,
    Loading,
    /// GigaAM v4 is not downloaded.
    NoModel,
    Failed,
}

/// `meeting-live`: new or relabelled lines, matched by `start_ms` and track.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type, Event)]
pub struct MeetingLive {
    pub id: String,
    pub elapsed_ms: u32,
    pub lines: Vec<MeetingLine>,
    /// The phrase being spoken.
    pub draft: Option<MeetingLine>,
    pub state: MeetingLiveState,
}

/// `meeting-level`: loudness of the louder track, 0 to 1, while recording.
#[derive(Clone, Debug, PartialEq, Serialize, Type, Event)]
pub struct MeetingLevel {
    pub level: f32,
}

/// `meeting-notes`: the whole text the model has written so far.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type, Event)]
pub struct MeetingNotes {
    pub id: String,
    pub text: String,
    pub done: bool,
    pub error: Option<String>,
}

/// `meeting-answer`: the whole answer so far.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type, Event)]
pub struct MeetingAnswer {
    pub id: String,
    pub text: String,
    pub done: bool,
    pub error: Option<String>,
}

/// `meeting-question-level`: loudness while a question is spoken, 0 to 1.
#[derive(Clone, Debug, PartialEq, Serialize, Type, Event)]
pub struct MeetingQuestionLevel {
    pub level: f32,
}

/// `Some(None)` for an explicit `null`, `None` when the field is absent.
fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Changed meeting settings; absent fields stay as they are. `null` clears
/// `meeting_microphone`, `meeting_transcripts_dir` and `meeting_audio_dir`
/// (back to the default) and is ignored elsewhere.
#[derive(Clone, Debug, Default, Deserialize, Type)]
#[serde(default, deny_unknown_fields)]
pub struct MeetingSettingsPatch {
    #[specta(optional)]
    pub meeting_enabled: Option<bool>,
    #[serde(deserialize_with = "nullable")]
    #[specta(optional, type = Option<String>)]
    pub meeting_microphone: Option<Option<String>>,
    #[serde(deserialize_with = "nullable")]
    #[specta(optional, type = Option<String>)]
    pub meeting_transcripts_dir: Option<Option<String>>,
    #[serde(deserialize_with = "nullable")]
    #[specta(optional, type = Option<String>)]
    pub meeting_audio_dir: Option<Option<String>>,
    #[specta(optional)]
    pub meeting_format: Option<MeetingFormat>,
    #[specta(optional)]
    pub meeting_audio_retention: Option<MeetingAudioRetention>,
    #[specta(optional)]
    pub meeting_diarization: Option<bool>,
    #[specta(optional)]
    pub meeting_summary_enabled: Option<bool>,
    #[specta(optional)]
    pub meeting_summary_provider_id: Option<String>,
    /// Merged into the stored map.
    #[specta(optional)]
    pub meeting_summary_models: Option<HashMap<String, String>>,
    #[specta(optional)]
    pub meeting_summary_prompt: Option<String>,
    #[specta(optional)]
    pub meeting_cabinet_enabled: Option<bool>,
    #[specta(optional)]
    pub meeting_cabinet_url: Option<String>,
    #[specta(optional)]
    pub meeting_cabinet_key: Option<SecretString>,
    #[specta(optional)]
    pub meeting_author: Option<String>,
    #[specta(optional)]
    pub meeting_offer_calls: Option<bool>,
    #[specta(optional)]
    pub meeting_auto_start: Option<bool>,
    #[specta(optional)]
    pub meeting_google_link: Option<bool>,
}

impl MeetingSettingsPatch {
    pub fn apply(self, settings: &mut AppSettings) -> Result<(), String> {
        macro_rules! set {
            ($($field:ident),*) => {
                $(if let Some(value) = self.$field { settings.$field = value; })*
            };
        }
        if let Some(id) = &self.meeting_summary_provider_id {
            if settings.post_process_provider(id).is_none() {
                return Err(format!("Provider '{id}' not found"));
            }
        }
        set!(
            meeting_enabled,
            meeting_microphone,
            meeting_format,
            meeting_audio_retention,
            meeting_diarization,
            meeting_summary_enabled,
            meeting_summary_provider_id,
            meeting_summary_prompt,
            meeting_cabinet_enabled,
            meeting_offer_calls,
            meeting_auto_start,
            meeting_google_link
        );
        let blank_is_default = |dir: Option<String>| dir.filter(|d| !d.trim().is_empty());
        if let Some(dir) = self.meeting_transcripts_dir {
            settings.meeting_transcripts_dir = blank_is_default(dir);
        }
        if let Some(dir) = self.meeting_audio_dir {
            settings.meeting_audio_dir = blank_is_default(dir);
        }
        if let Some(models) = self.meeting_summary_models {
            settings.meeting_summary_models.extend(models);
        }
        if let Some(url) = self.meeting_cabinet_url {
            settings.meeting_cabinet_url = url.trim().to_string();
        }
        if let Some(key) = self.meeting_cabinet_key {
            settings.meeting_cabinet_key = SecretString(key.0.trim().to_string());
        }
        if let Some(author) = self.meeting_author {
            settings.meeting_author = author.trim().to_string();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::get_default_settings;

    fn patch(json: serde_json::Value) -> MeetingSettingsPatch {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn a_patch_changes_only_what_it_names() {
        let mut settings = get_default_settings();
        settings.meeting_microphone = Some("USB".into());
        settings
            .meeting_summary_models
            .insert("openai".into(), "a".into());
        patch(serde_json::json!({
            "meeting_enabled": true,
            "meeting_summary_models": { "groq": "b" },
            "meeting_cabinet_key": " key ",
        }))
        .apply(&mut settings)
        .unwrap();
        assert!(settings.meeting_enabled);
        assert_eq!(settings.meeting_microphone.as_deref(), Some("USB"));
        assert_eq!(settings.meeting_summary_models.len(), 2);
        assert_eq!(settings.meeting_cabinet_key.0, "key");
        assert!(settings.meeting_diarization);

        patch(serde_json::json!({ "meeting_microphone": null, "meeting_format": "txt" }))
            .apply(&mut settings)
            .unwrap();
        assert_eq!(settings.meeting_microphone, None);
        assert_eq!(settings.meeting_format, MeetingFormat::Txt);
    }

    #[test]
    fn an_unknown_provider_is_refused_and_nothing_changes() {
        let mut settings = get_default_settings();
        let result = patch(
            serde_json::json!({ "meeting_summary_provider_id": "nope", "meeting_enabled": true }),
        )
        .apply(&mut settings);
        assert!(result.is_err());
        assert!(!settings.meeting_enabled);
    }

    #[test]
    fn the_cabinet_key_is_not_in_debug_output() {
        let mut settings = get_default_settings();
        settings.meeting_cabinet_key = SecretString("ingest-secret".into());
        assert!(!format!("{settings:?}").contains("ingest-secret"));
    }
}
