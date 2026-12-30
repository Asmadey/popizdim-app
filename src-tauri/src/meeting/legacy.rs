//! What versions without a folder for every meeting left to do: their audio is
//! deleted when the owner was told it would be, and uploads they promised are
//! still made. Nothing is added to these lists any more.

use super::cabinet::{Cabinet, Payload, UploadError};
use super::files;
use super::labels::Names;
use super::report::{Line, Report};
use super::strings::Lang;
use super::types::{UploadTarget, ME};
use super::{google, lock, notes, MeetingManager};
use crate::settings::AppSettings;
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// An audio file Popizdim recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RecordedAudio {
    path: PathBuf,
    size: u64,
    /// Seconds since 1970.
    recorded: u64,
}

/// A meeting that was finished then.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    meeting: Payload,
    file: PathBuf,
    /// Clouds the owner agreed to that don't have it yet.
    #[serde(default)]
    wanted: Vec<UploadTarget>,
    #[serde(default)]
    cabinet_url: Option<String>,
    #[serde(default)]
    google_id: Option<String>,
}

pub struct Legacy {
    audio: PathBuf,
    uploads: PathBuf,
    /// Serializes changes of the lists.
    changing: Mutex<()>,
}

impl Legacy {
    pub fn open(root: &Path) -> Self {
        Self {
            audio: root.join("audio.json"),
            uploads: root.join("uploads.json"),
            changing: Mutex::new(()),
        }
    }

    /// Deletes audio older than `keep_days`. A file that changed since is not
    /// Popizdim's any more and stays.
    pub fn delete_old_audio(&self, keep_days: Option<u64>, now: SystemTime) {
        let _changing = lock(&self.changing);
        let Some(days) = keep_days.filter(|_| self.audio.exists()) else {
            return;
        };
        let limit = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .saturating_sub(Duration::from_secs(days * 86_400))
            .as_secs();
        let entries: Vec<RecordedAudio> = files::load_json(&self.audio).unwrap_or_default();
        let (old, mut kept): (Vec<_>, Vec<_>) =
            entries.into_iter().partition(|e| e.recorded < limit);
        if old.is_empty() {
            return;
        }
        for entry in old {
            match entry.path.symlink_metadata() {
                Ok(meta) if meta.is_file() && meta.len() == entry.size => {
                    if let Err(e) = std::fs::remove_file(&entry.path) {
                        log::warn!("Could not delete old audio: {e}");
                        kept.push(entry);
                    }
                }
                Ok(_) => {}
                // Its folder may be on a drive that is not connected now.
                Err(_) if !entry.path.parent().is_some_and(Path::exists) => kept.push(entry),
                Err(_) => {}
            }
        }
        if let Err(e) = files::save_json(&self.audio, &kept) {
            log::warn!("Could not save the list of recorded audio: {e}");
        }
    }

    fn records(&self) -> Vec<Record> {
        if !self.uploads.exists() {
            return Vec::new();
        }
        files::load_json(&self.uploads).unwrap_or_default()
    }

    /// The cloud has the meeting; `place` is its page or document.
    fn uploaded(&self, id: &str, target: UploadTarget, place: String) {
        let _changing = lock(&self.changing);
        let mut records = self.records();
        if let Some(record) = records.iter_mut().find(|r| r.meeting.id == id) {
            record.wanted.retain(|&t| t != target);
            match target {
                UploadTarget::Cabinet => record.cabinet_url = Some(place),
                UploadTarget::Google => record.google_id = Some(place),
            }
        }
        if let Err(e) = files::save_json(&self.uploads, &records) {
            log::error!("Could not save the list of meetings to upload: {e}");
        }
    }
}

/// "[01:02:05] Анна: Да." as the time, the name and the text.
fn labelled(paragraph: &str) -> Option<(u32, &str, &str)> {
    let (time, rest) = paragraph.strip_prefix('[')?.split_once("] ")?;
    let mut secs = 0u32;
    for part in time.split(':') {
        secs = secs
            .checked_mul(60)?
            .checked_add(part.parse::<u32>().ok()?)?;
    }
    let (name, text) = rest.split_once(": ")?;
    Some((secs.checked_mul(1000)?, name, text))
}

/// The page for Google Docs. Only the text of the transcript is left.
fn document(meeting: &Payload, author: &str, lang: Lang) -> Result<String, UploadError> {
    let started_at = DateTime::parse_from_rfc3339(&meeting.started_at)
        .map_err(|e| UploadError::permanent(e.to_string()))?;
    let summary = meeting.summary.as_deref().unwrap_or_default();
    let mut names = Names::new();
    let mut lines = Vec::new();
    for paragraph in meeting.transcript.split("\n\n") {
        lines.push(match labelled(paragraph) {
            Some((start_ms, name, text)) => {
                let is_owner = name == Lang::Ru.me() || name == Lang::En.me();
                if !is_owner {
                    names.insert(name.to_string(), name.to_string());
                }
                Line {
                    start_ms: Some(start_ms),
                    speaker: if is_owner { ME } else { name },
                    text,
                }
            }
            None => Line {
                start_ms: None,
                speaker: "",
                text: paragraph,
            },
        });
    }
    Ok(Report {
        title: &meeting.title,
        started_at: &started_at,
        duration_secs: meeting.duration_secs,
        category: None,
        notes: &notes::from_markdown(summary, true),
        lines,
        names: &names,
        author,
    }
    .html(lang))
}

impl MeetingManager {
    /// Makes the uploads an earlier version had promised. Runs on the upload
    /// thread only.
    pub(super) fn upload_legacy(&self) {
        let waiting: Vec<Record> = self
            .legacy
            .records()
            .into_iter()
            .filter(|r| !r.wanted.is_empty())
            .collect();
        if waiting.is_empty() {
            return;
        }
        let settings = self.settings();
        let connected = self.connected(&settings);
        for record in waiting {
            let id = &record.meeting.id;
            if !self.retries.is_due(id, Instant::now()) {
                continue;
            }
            let mut failure = None;
            for &target in record.wanted.iter().filter(|t| connected.contains(t)) {
                let sent = self.send_legacy(target, &settings, &record.meeting);
                match tauri::async_runtime::block_on(sent) {
                    Ok(place) => self.legacy.uploaded(id, target, place),
                    Err(e) => {
                        log::warn!("An earlier meeting not uploaded to {target:?}: {e}");
                        failure = Some(e);
                    }
                }
            }
            self.retries.attempted(id, failure.as_ref(), Instant::now());
        }
    }

    async fn send_legacy(
        &self,
        target: UploadTarget,
        settings: &AppSettings,
        meeting: &Payload,
    ) -> Result<String, UploadError> {
        match target {
            UploadTarget::Cabinet => {
                Cabinet::from_settings(settings)
                    .map_err(UploadError::permanent)?
                    .upload(meeting)
                    .await
            }
            UploadTarget::Google => {
                let lang = Lang::of(&settings.app_language);
                let html = document(meeting, &settings.meeting_author, lang)?;
                // Private: this list could not tell later which document to close.
                google::upload(&self.app, None, false, &meeting.id, &meeting.title, &html)
                    .await
                    .map(|sent| sent.place)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_old_audio_of_the_list_that_did_not_change_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let day = 86_400;
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(day * 1000);
        let file = |name: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, "sound").unwrap();
            path
        };
        let (old, changed, fresh) = (file("old.m4a"), file("changed.m4a"), file("fresh.m4a"));
        let foreign = file("foreign.m4a");
        let away = dir.path().join("drive/away.m4a");
        // As the earlier version wrote it.
        let entry = |path: &Path, age: u64| serde_json::json!({ "path": path, "size": 5, "recorded": day * (1000 - age) });
        let list = dir.path().join("audio.json");
        files::save_json(
            &list,
            &[
                entry(&old, 31),
                entry(&changed, 31),
                entry(&away, 31),
                entry(&fresh, 29),
            ],
        )
        .unwrap();
        std::fs::write(&changed, "edited by the owner").unwrap();
        let legacy = Legacy::open(dir.path());
        legacy.delete_old_audio(None, now);
        assert!(old.exists());
        legacy.delete_old_audio(Some(30), now);
        assert!(!old.exists() && changed.exists() && fresh.exists() && foreign.exists());
        let left: Vec<RecordedAudio> = files::load_json(&list).unwrap();
        let left: Vec<&Path> = left.iter().map(|e| e.path.as_path()).collect();
        assert_eq!(left, [fresh.as_path(), away.as_path()]);
    }

    #[test]
    fn an_earlier_upload_is_read_and_ticked_off() {
        let dir = tempfile::tempdir().unwrap();
        // Without the fields that came later.
        let record = serde_json::json!([{
            "meeting": {
                "id": "a", "title": "Запуск", "author": "", "duration_secs": 60,
                "started_at": "2026-12-29T14:30:00+03:00", "summary": "- да",
                "summary_state": "ok", "transcript": "Привет."
            },
            "file": "/t/a.md",
            "wanted": ["cabinet", "google"]
        }]);
        files::save_json(&dir.path().join("uploads.json"), &record).unwrap();
        let legacy = Legacy::open(dir.path());
        let mut meeting = legacy.records()[0].meeting.clone();
        let html = document(&meeting, "Илья", Lang::Ru).unwrap();
        assert!(html.contains(">да</li></ul>") && html.ends_with(">Привет.</p></body></html>"));
        meeting.transcript = "[00:00:04] Я: Вот: да.\n\n[01:02:05] Спикер 2: Нет.".into();
        let html = document(&meeting, "Илья", Lang::Ru).unwrap();
        assert!(html.contains(">Илья, Спикер 2</p>") && html.contains(">Илья:</b> Вот: да.</p>"));
        assert!(html.contains(">1:02:05</span>"));
        legacy.uploaded("a", UploadTarget::Cabinet, "https://c/a".into());
        assert_eq!(legacy.records()[0].wanted, [UploadTarget::Google]);
        assert_eq!(
            legacy.records()[0].cabinet_url.as_deref(),
            Some("https://c/a")
        );
        assert!(Legacy::open(&dir.path().join("none")).records().is_empty());
    }
}
