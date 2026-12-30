//! Meetings on disk. Each has a folder of its own with the text file, the
//! audio and `.meeting.json`, which holds everything the app knows about it.
//!
//! A meeting is found by its id and not by the name of its folder. Folders are
//! looked for in the meetings folder of the settings and next to every folder
//! known before (`index.json` in the app's data), so a renamed folder and one
//! made before the setting changed are still found.

use super::cabinet::{self, Payload};
use super::categories::Place;
use super::files::{self, Document, SummaryState};
use super::labels::{highest, Names};
use super::notes;
use super::question::Questions;
use super::strings::Lang;
use super::transcript;
use super::types::{
    ChatMessage, MeetingCloud, MeetingLine, MeetingResumed, NoteBlock, UploadTarget, ME,
};
use crate::settings::MeetingFormat;
use chrono::{DateTime, FixedOffset, Timelike};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

pub const DOCUMENT: &str = ".meeting.json";
const CHAT_FILE: &str = "Чат.md";
const AUDIO_STEM: &str = "Аудио";

/// The mixed audio in the meeting's folder. Deleted when it is old, but only
/// while it is still the file Popizdim wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioFile {
    pub name: String,
    pub size: u64,
    /// Seconds since 1970.
    pub recorded: u64,
}

/// A copy in a cloud.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copied {
    /// [`Stored::revision`] at the time of the upload.
    pub revision: u64,
    /// Page in the cabinet, or the id of the Google document.
    pub place: String,
    /// Popizdim itself opened this Google document to anyone with the link.
    #[serde(default)]
    pub open: bool,
}

/// `.meeting.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored {
    pub id: String,
    /// Empty until the owner or a summary names the meeting.
    #[serde(default)]
    pub title: String,
    pub started_at: DateTime<FixedOffset>,
    #[serde(default)]
    pub duration_ms: u32,
    /// The sound from here on is kept; what was said before is only text.
    #[serde(default)]
    pub sound_from_ms: u32,
    #[serde(default)]
    pub category_id: Option<String>,
    /// The section, for a meeting without a category; with one the category
    /// decides, see `Categories::place`. Older documents have only that.
    #[serde(default)]
    pub team: bool,
    #[serde(default)]
    pub lines: Vec<MeetingLine>,
    #[serde(default)]
    pub resumed: Vec<MeetingResumed>,
    /// Where the owner spoke to the app and not to the people in the meeting.
    #[serde(default)]
    pub questions: Questions,
    #[serde(default)]
    pub speakers: Names,
    #[serde(default)]
    pub notes: Vec<NoteBlock>,
    /// Length of the recording the model's notes were written from.
    #[serde(default)]
    pub notes_until_ms: Option<u32>,
    #[serde(default = "summary_off")]
    pub summary_state: SummaryState,
    #[serde(default)]
    pub chat: Vec<ChatMessage>,
    /// Name of the text file; `None` before the first processing.
    #[serde(default)]
    pub text_file: Option<String>,
    #[serde(default)]
    pub audio: Option<AudioFile>,
    /// Why the last processing failed.
    #[serde(default)]
    pub error: Option<String>,
    /// Raised by every change of what goes to a cloud.
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub copies: BTreeMap<UploadTarget, Copied>,
    /// Clouds the owner wants to have the current version.
    #[serde(default)]
    pub wanted: Vec<UploadTarget>,
}

fn summary_off() -> SummaryState {
    SummaryState::Off
}

impl Stored {
    pub fn new(id: String, started_at: DateTime<FixedOffset>) -> Self {
        Self {
            id,
            title: String::new(),
            started_at,
            duration_ms: 0,
            sound_from_ms: 0,
            category_id: None,
            team: false,
            lines: Vec::new(),
            resumed: Vec::new(),
            questions: Questions::default(),
            speakers: Names::new(),
            notes: Vec::new(),
            notes_until_ms: None,
            summary_state: SummaryState::Off,
            chat: Vec::new(),
            text_file: None,
            audio: None,
            error: None,
            revision: 1,
            copies: BTreeMap::new(),
            wanted: Vec::new(),
        }
    }

    pub fn shown_title(&self, lang: Lang) -> String {
        if self.title.trim().is_empty() {
            lang.default_title(&self.started_at)
        } else {
            self.title.clone()
        }
    }

    pub fn started_at_text(&self) -> String {
        self.started_at
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
    }

    pub fn duration_secs(&self) -> u32 {
        self.duration_ms.div_ceil(1000)
    }

    /// The highest speaker number that means somebody already.
    pub fn highest_speaker(&self) -> u32 {
        highest(
            self.lines
                .iter()
                .map(|l| l.speaker.as_str())
                .chain(self.speakers.keys().map(String::as_str)),
        )
    }

    /// Names a speaker, also where notes and chat mention them. An empty name
    /// brings the label back. Returns whether anything changed.
    pub fn rename_speaker(&mut self, speaker: &str, name: &str, lang: Lang) -> bool {
        let label = transcript::default_name(speaker, lang);
        let before = self.speakers.get(speaker).cloned();
        if name.is_empty() || name == label {
            self.speakers.remove(speaker);
        } else {
            self.speakers.insert(speaker.to_string(), name.to_string());
        }
        let after = self.speakers.get(speaker).cloned();
        if before == after {
            return false;
        }
        let old = before.unwrap_or_else(|| label.clone());
        let new = after.unwrap_or(label);
        // "Я" is a word of its own, and a name that somebody else also has
        // does not say who is meant.
        let is_unclear = old == transcript::default_name(ME, lang)
            || self
                .speakers
                .iter()
                .any(|(other, name)| other != speaker && *name == old);
        if !is_unclear {
            let texts = self.notes.iter_mut().map(|n| &mut n.text);
            for text in texts.chain(self.chat.iter_mut().map(|m| &mut m.text)) {
                *text = replace_name(text, &old, &new);
            }
        }
        true
    }

    /// `text` written while `before` were the names, with the names of now.
    pub fn with_new_names(&self, text: &str, before: &Names, lang: Lang) -> String {
        let shown = |names: &Names, speaker: &str| {
            names
                .get(speaker)
                .cloned()
                .unwrap_or_else(|| transcript::default_name(speaker, lang))
        };
        let speakers: BTreeSet<&String> = before.keys().chain(self.speakers.keys()).collect();
        speakers
            .into_iter()
            .fold(text.to_string(), |text, speaker| {
                let (old, new) = (shown(before, speaker), shown(&self.speakers, speaker));
                // "Я" is a word of its own.
                if old == new || old == transcript::default_name(ME, lang) {
                    text
                } else {
                    replace_name(&text, &old, &new)
                }
            })
    }

    /// Which of the connected clouds lack this version. One that has the text
    /// but could not be finished (see [`super::uploads::Sent`]) stays wanted.
    pub fn missing(&self, connected: &[UploadTarget]) -> Vec<UploadTarget> {
        connected
            .iter()
            .copied()
            .filter(|t| {
                self.wanted.contains(t)
                    || self
                        .copies
                        .get(t)
                        .is_none_or(|c| c.revision != self.revision)
            })
            .collect()
    }

    /// `failed`: the last attempt to upload ended with an error.
    pub fn cloud(&self, connected: &[UploadTarget], failed: bool) -> MeetingCloud {
        if connected.is_empty() {
            return MeetingCloud::Off;
        }
        let uploading = self.wanted.iter().any(|t| connected.contains(t));
        if uploading && failed {
            MeetingCloud::Failed
        } else if uploading {
            MeetingCloud::Busy
        } else if self.missing(connected).is_empty() {
            MeetingCloud::Done
        } else if connected.iter().any(|t| self.copies.contains_key(t)) {
            MeetingCloud::Old
        } else {
            MeetingCloud::None
        }
    }

    pub fn cabinet_url(&self) -> Option<&str> {
        self.copies
            .get(&UploadTarget::Cabinet)
            .map(|c| c.place.as_str())
    }

    /// The document's page. The id comes from a file anybody can edit.
    pub fn google_url(&self) -> Option<String> {
        self.copies
            .get(&UploadTarget::Google)
            .map(|c| c.place.as_str())
            .filter(|id| {
                !id.is_empty()
                    && id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
            .map(|id| format!("https://docs.google.com/document/d/{id}/edit"))
    }

    pub fn google_open(&self) -> bool {
        self.copies
            .get(&UploadTarget::Google)
            .is_some_and(|c| c.open)
    }

    /// What the text file holds.
    pub fn text(&self, format: MeetingFormat, lang: Lang) -> String {
        Document {
            title: &self.shown_title(lang),
            started_at: &self.started_at,
            duration_secs: self.duration_secs(),
            notes: &self.notes,
            summary_state: self.summary_state,
            transcript: &transcript::render(&self.lines, &self.speakers, lang),
        }
        .render(format, lang)
    }

    /// What goes to the cabinet. The site knows speakers by their Russian
    /// labels only and gets the names apart, so the transcript has no names
    /// and does not follow the language of the app.
    pub fn payload(&self, author: &str, (category_id, team): Place, lang: Lang) -> Payload {
        let summary = notes::to_markdown(&self.notes);
        Payload {
            id: self.id.clone(),
            title: self.shown_title(lang),
            author: author.to_string(),
            started_at: self.started_at_text(),
            duration_secs: self.duration_secs(),
            summary_state: match self.summary_state {
                _ if !summary.is_empty() => SummaryState::Ok,
                SummaryState::Ok => SummaryState::Off,
                state => state,
            },
            summary: (!summary.is_empty()).then_some(summary),
            transcript: transcript::render(&self.lines, &Names::new(), Lang::Ru),
            category_id,
            team: Some(team),
            speakers: cabinet::speaker_names(&self.speakers),
        }
    }

    /// The phrase that holds `query` (as [`searchable`] text). `Some("")` when
    /// it is in the title.
    fn find(&self, query: &str, lang: Lang) -> Option<String> {
        if searchable(&self.shown_title(lang)).contains(query) {
            return Some(String::new());
        }
        self.lines
            .iter()
            .map(|l| l.text.clone())
            .chain(self.notes.iter().map(|n| n.text.replace("**", "")))
            .find(|text| searchable(text).contains(query))
    }
}

/// Replaces a whole name: "Спикер 1" but not the start of "Спикер 12".
fn replace_name(text: &str, old: &str, new: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(old).filter(|_| !old.is_empty()) {
        let (before, found) = rest.split_at(at);
        let after = &found[old.len()..];
        out.push_str(before);
        let is_whole = !out.chars().last().is_some_and(char::is_alphanumeric)
            && !after.chars().next().is_some_and(char::is_alphanumeric);
        out.push_str(if is_whole { new } else { old });
        rest = after;
    }
    out.push_str(rest);
    out
}

fn searchable(text: &str) -> String {
    text.to_lowercase().replace('ё', "е")
}

fn folder_name(started_at: &DateTime<FixedOffset>, title: &str) -> String {
    let date = started_at.format("%Y-%m-%d");
    let time = format!("{:02}.{:02}", started_at.hour(), started_at.minute());
    if title.trim().is_empty() {
        format!("{date} {time}")
    } else {
        files::file_stem(&format!("{date} {time} {title}"))
    }
}

/// Where deleted meetings go; replaced in tests.
pub trait Bin: Send + Sync {
    /// Moves the folder there and returns where it is now.
    fn put(&self, folder: &Path) -> Result<PathBuf, String>;
}

/// The Trash of macOS.
pub struct Trash;

impl Bin for Trash {
    #[cfg(target_os = "macos")]
    fn put(&self, folder: &Path) -> Result<PathBuf, String> {
        use objc2_foundation::{NSFileManager, NSString, NSURL};
        objc2::rc::autoreleasepool(|_| {
            let path = folder.to_str().ok_or("the folder's name is not text")?;
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            let mut place = None;
            NSFileManager::defaultManager()
                .trashItemAtURL_resultingItemURL_error(&url, Some(&mut place))
                .map_err(|e| e.localizedDescription().to_string())?;
            place
                .and_then(|url| url.path())
                .map(|path| PathBuf::from(path.to_string()))
                .ok_or_else(|| "macOS did not say where the folder is".to_string())
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn put(&self, _folder: &Path) -> Result<PathBuf, String> {
        Err("only available on macOS".into())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Deleted {
    from: PathBuf,
    now: PathBuf,
}

/// `index.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    folders: BTreeMap<String, PathBuf>,
    deleted: BTreeMap<String, Deleted>,
}

type Stamp = (SystemTime, u64);

struct Inner {
    /// Folders for new meetings, the first one that works is taken.
    roots: Vec<PathBuf>,
    index: Index,
    /// Documents by folder, read again only when the file changed.
    read: HashMap<PathBuf, (Stamp, Arc<Stored>)>,
}

pub struct Store {
    index_path: PathBuf,
    bin: Box<dyn Bin>,
    inner: Mutex<Inner>,
}

/// Why a meeting could not be read or changed.
#[derive(Debug, PartialEq, Eq)]
pub enum StoreError {
    NotFound,
    Failed(String),
}

impl StoreError {
    pub fn text(self, lang: Lang) -> String {
        match self {
            Self::NotFound => lang.no_meeting().to_string(),
            Self::Failed(reason) => reason,
        }
    }
}

fn failed(e: impl std::fmt::Display) -> StoreError {
    StoreError::Failed(e.to_string())
}

pub type Stores<T> = Result<T, StoreError>;

impl Inner {
    /// The document in `folder`, if there is a readable one.
    fn read(&mut self, folder: &Path) -> Option<Arc<Stored>> {
        let path = folder.join(DOCUMENT);
        let meta = path.metadata().ok()?;
        let stamp = (meta.modified().ok()?, meta.len());
        if let Some((seen, doc)) = self.read.get(folder) {
            if *seen == stamp {
                return Some(Arc::clone(doc));
            }
        }
        let doc: Stored = files::load_json(&path)?;
        // Ids become folder names in the app's data.
        if !super::ids::is_uuid(&doc.id) {
            return None;
        }
        let doc = Arc::new(doc);
        self.read
            .insert(folder.to_path_buf(), (stamp, Arc::clone(&doc)));
        Some(doc)
    }

    fn write(&mut self, folder: &Path, doc: Stored) -> Stores<Arc<Stored>> {
        let path = folder.join(DOCUMENT);
        files::save_json(&path, &doc).map_err(failed)?;
        let doc = Arc::new(doc);
        match path
            .metadata()
            .and_then(|m| m.modified().map(|t| (t, m.len())))
        {
            Ok(stamp) => {
                self.read
                    .insert(folder.to_path_buf(), (stamp, Arc::clone(&doc)));
            }
            Err(_) => {
                self.read.remove(folder);
            }
        }
        Ok(doc)
    }

    /// Looks through all places where meetings can be.
    fn scan(&mut self) -> Vec<(PathBuf, Arc<Stored>)> {
        let mut places: BTreeSet<PathBuf> = self.roots.iter().cloned().collect();
        places.extend(
            self.index
                .folders
                .values()
                .filter_map(|f| f.parent().map(Path::to_path_buf)),
        );
        let mut found: BTreeMap<String, (PathBuf, Arc<Stored>)> = BTreeMap::new();
        for place in places {
            let Ok(entries) = std::fs::read_dir(&place) else {
                continue;
            };
            let mut folders: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            folders.sort();
            for folder in folders {
                let Some(doc) = self.read(&folder) else {
                    continue;
                };
                // Of two copies the one known before is the meeting.
                let known = self.index.folders.get(&doc.id) == Some(&folder);
                if known || !found.contains_key(&doc.id) {
                    found.insert(doc.id.clone(), (folder, doc));
                }
            }
        }
        for (id, (folder, _)) in &found {
            self.index.folders.insert(id.clone(), folder.clone());
            // Put back in Finder.
            self.index.deleted.remove(id);
        }
        let here: BTreeSet<&PathBuf> = found.values().map(|(folder, _)| folder).collect();
        self.read.retain(|folder, _| here.contains(folder));
        found.into_values().collect()
    }

    fn folder(&mut self, id: &str) -> Stores<(PathBuf, Arc<Stored>)> {
        if let Some(folder) = self.index.folders.get(id).cloned() {
            if let Some(doc) = self.read(&folder).filter(|d| d.id == id) {
                return Ok((folder, doc));
            }
        }
        self.scan()
            .into_iter()
            .find(|(_, doc)| doc.id == id)
            .ok_or(StoreError::NotFound)
    }
}

impl Store {
    pub fn open(index_path: PathBuf, roots: Vec<PathBuf>, bin: Box<dyn Bin>) -> Self {
        Self {
            inner: Mutex::new(Inner {
                roots,
                index: files::load_json(&index_path).unwrap_or_default(),
                read: HashMap::new(),
            }),
            index_path,
            bin,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `work` and saves the index if it changed.
    fn with<T>(&self, work: impl FnOnce(&mut Inner) -> T) -> T {
        let mut inner = self.lock();
        let sizes = |i: &Index| (i.folders.clone(), i.deleted.len());
        let before = sizes(&inner.index);
        let result = work(&mut inner);
        if sizes(&inner.index) != before {
            if let Err(e) = files::save_json(&self.index_path, &inner.index) {
                log::warn!("Could not save the list of meetings: {e}");
            }
        }
        result
    }

    pub fn set_roots(&self, roots: Vec<PathBuf>) {
        self.lock().roots = roots;
    }

    /// Makes a folder for a new meeting.
    pub fn create(&self, doc: Stored) -> Stores<Arc<Stored>> {
        self.with(|inner| {
            let name = folder_name(&doc.started_at, &doc.title);
            let mut error = failed("there is no folder for meetings");
            for root in inner.roots.clone() {
                let made = files::reserve_dir(&root, &name)
                    .map_err(failed)
                    .and_then(|folder| {
                        let doc = inner.write(&folder, doc.clone())?;
                        inner.index.folders.insert(doc.id.clone(), folder);
                        Ok(doc)
                    });
                match made {
                    Ok(doc) => return Ok(doc),
                    // A drive that is not connected, or no permission.
                    Err(e) => {
                        log::warn!("No meeting folder in {}: {e:?}", root.display());
                        error = e;
                    }
                }
            }
            Err(error)
        })
    }

    pub fn get(&self, id: &str) -> Stores<Arc<Stored>> {
        self.with(|inner| inner.folder(id).map(|(_, doc)| doc))
    }

    pub fn folder(&self, id: &str) -> Stores<PathBuf> {
        self.with(|inner| inner.folder(id).map(|(folder, _)| folder))
    }

    /// All meetings, newest first.
    pub fn all(&self) -> Vec<Arc<Stored>> {
        let mut found: Vec<_> = self
            .with(|inner| inner.scan())
            .into_iter()
            .map(|(_, doc)| doc)
            .collect();
        found.sort_by(|a, b| (b.started_at, &b.id).cmp(&(a.started_at, &a.id)));
        found
    }

    /// Meetings that hold `query`, with the phrase if it is not in the title.
    pub fn search(&self, query: &str, lang: Lang) -> Vec<(Arc<Stored>, Option<String>)> {
        let query = searchable(query.trim());
        self.all()
            .into_iter()
            .filter_map(|doc| {
                if query.is_empty() {
                    return Some((doc, None));
                }
                let found = doc.find(&query, lang)?;
                Some((doc, Some(found).filter(|f| !f.is_empty())))
            })
            .collect()
    }

    /// Changes a meeting. `change` returns whether the clouds have to get it.
    pub fn update(
        &self,
        id: &str,
        change: impl FnOnce(&mut Stored) -> bool,
    ) -> Stores<Arc<Stored>> {
        self.with(|inner| {
            let (folder, before) = inner.folder(id)?;
            let mut doc = (*before).clone();
            if change(&mut doc) {
                doc.revision += 1;
            }
            if doc == *before {
                return Ok(before);
            }
            inner.write(&folder, doc)
        })
    }

    /// Writes the text file again, under the name of the title. The folder
    /// gets the title once, when the meeting is named for the first time:
    /// later its name stays, so that links to it work.
    pub fn write_text(&self, id: &str, format: MeetingFormat, lang: Lang) -> Stores<PathBuf> {
        self.with(|inner| {
            let (folder, before) = inner.folder(id)?;
            let mut doc = (*before).clone();
            let stem = files::file_stem(&doc.shown_title(lang));
            let ext = files::extension(format);
            let current = doc
                .text_file
                .as_ref()
                .map(|name| folder.join(name))
                .filter(|path| path.is_file());
            let file = match current {
                Some(path) if is_named(&path, &stem, ext) => path,
                old => {
                    let path = files::reserve(&folder, &stem, ext).map_err(failed)?;
                    if let Some(old) = old {
                        std::fs::rename(&old, &path).map_err(failed)?;
                    }
                    path
                }
            };
            files::write_atomically(&file, doc.text(format, lang).as_bytes(), false)
                .map_err(failed)?;
            doc.text_file = file
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            if doc != *before {
                inner.write(&folder, doc)?;
            }
            Ok(file)
        })
    }

    /// Adds the title to a folder that has only the date for a name.
    pub fn name_folder(&self, id: &str) -> Stores<()> {
        self.with(|inner| {
            let (folder, doc) = inner.folder(id)?;
            let bare = folder_name(&doc.started_at, "");
            let unnamed = folder
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| {
                    n.strip_prefix(&bare).is_some_and(|rest| {
                        rest.is_empty() || rest.trim_start().parse::<u32>().is_ok()
                    })
                });
            let Some(place) = folder.parent().filter(|_| unnamed) else {
                return Ok(());
            };
            if doc.title.trim().is_empty() {
                return Ok(());
            }
            let named = files::reserve_dir(place, &folder_name(&doc.started_at, &doc.title))
                .map_err(failed)?;
            // An empty folder is replaced by a rename.
            if let Err(e) = std::fs::rename(&folder, &named) {
                let _ = std::fs::remove_dir(&named);
                return Err(failed(e));
            }
            inner.read.remove(&folder);
            inner.index.folders.insert(id.to_string(), named);
            Ok(())
        })
    }

    /// Puts new audio into the folder in the place of the previous one.
    pub fn put_audio(&self, id: &str, file: &Path, ext: &str, now: SystemTime) -> Stores<()> {
        self.with(|inner| {
            let (folder, before) = inner.folder(id)?;
            let mut doc = (*before).clone();
            let own = own_audio(&folder, &doc).filter(|p| p.extension().is_some_and(|e| e == ext));
            let target = match own {
                Some(path) => path,
                None => files::reserve(&folder, AUDIO_STEM, ext).map_err(failed)?,
            };
            // Another volume needs a copy.
            std::fs::rename(file, &target)
                .or_else(|_| std::fs::copy(file, &target).map(drop))
                .map_err(failed)?;
            doc.audio = Some(AudioFile {
                name: target
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                size: target.metadata().map_err(failed)?.len(),
                recorded: unix_secs(now),
            });
            inner.write(&folder, doc).map(drop)
        })
    }

    pub fn has_audio_file(&self, id: &str) -> bool {
        self.with(|inner| {
            inner.folder(id).is_ok_and(|(folder, doc)| {
                doc.audio
                    .as_ref()
                    .is_some_and(|a| folder.join(&a.name).is_file())
            })
        })
    }

    /// Deletes audio older than `keep_days`, except of meetings in `busy`.
    /// Returns the meetings whose sound is not to be kept any longer.
    pub fn delete_old_audio(
        &self,
        keep_days: Option<u64>,
        now: SystemTime,
        busy: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let Some(days) = keep_days else {
            return Vec::new();
        };
        let limit = unix_secs(now).saturating_sub(Duration::from_secs(days * 86_400).as_secs());
        self.with(|inner| {
            let mut deleted = Vec::new();
            for (folder, doc) in inner.scan() {
                let old = doc.audio.as_ref().is_some_and(|a| a.recorded < limit);
                if !old || busy(&doc.id) {
                    continue;
                }
                if let Some(path) = own_audio(&folder, &doc) {
                    if let Err(e) = std::fs::remove_file(&path) {
                        log::warn!("Could not delete old audio: {e}");
                        continue;
                    }
                }
                let changed = Stored {
                    audio: None,
                    ..(*doc).clone()
                };
                match inner.write(&folder, changed) {
                    Ok(_) => deleted.push(doc.id.clone()),
                    Err(e) => log::warn!("Could not update a meeting: {e:?}"),
                }
            }
            deleted
        })
    }

    /// Writes the chat next to the notes for reading; without one there is no
    /// file.
    pub fn write_chat(&self, id: &str, lang: Lang) -> Stores<()> {
        self.with(|inner| {
            let (folder, doc) = inner.folder(id)?;
            let path = folder.join(CHAT_FILE);
            if doc.chat.is_empty() {
                return match std::fs::remove_file(&path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(e)),
                    _ => Ok(()),
                };
            }
            let mut text = format!("# {}\n", doc.shown_title(lang));
            for message in &doc.chat {
                let body = message.text.trim();
                if message.mine {
                    text.push_str(&format!("\n## {body}\n"));
                } else {
                    text.push_str(&format!("\n{body}\n"));
                }
            }
            files::write_atomically(&path, text.as_bytes(), false).map_err(failed)
        })
    }

    pub fn delete(&self, id: &str) -> Stores<()> {
        self.with(|inner| {
            let (folder, _) = inner.folder(id)?;
            let now = self.bin.put(&folder).map_err(StoreError::Failed)?;
            inner.read.remove(&folder);
            inner.index.folders.remove(id);
            inner
                .index
                .deleted
                .insert(id.to_string(), Deleted { from: folder, now });
            Ok(())
        })
    }

    /// Takes a deleted meeting back out of the Trash.
    pub fn restore(&self, id: &str) -> Stores<()> {
        self.with(|inner| {
            let deleted = match inner.index.deleted.get(id) {
                Some(deleted) => deleted.clone(),
                // It may have been put back in Finder already.
                None => return inner.folder(id).map(drop),
            };
            let (Some(place), Some(name)) = (
                deleted.from.parent(),
                deleted.from.file_name().and_then(|n| n.to_str()),
            ) else {
                return Err(StoreError::NotFound);
            };
            let folder = files::reserve_dir(place, name).map_err(failed)?;
            if let Err(e) = std::fs::rename(&deleted.now, &folder) {
                let _ = std::fs::remove_dir(&folder);
                return Err(failed(e));
            }
            inner.index.deleted.remove(id);
            inner.index.folders.insert(id.to_string(), folder);
            Ok(())
        })
    }

    /// Meetings deleted by an earlier run of the app: their sound can go.
    pub fn deleted_ids(&self) -> Vec<String> {
        self.lock().index.deleted.keys().cloned().collect()
    }

    /// Removes a meeting that never came to be. Files of the owner stay.
    pub fn discard(&self, id: &str) {
        self.with(|inner| {
            if let Ok((folder, _)) = inner.folder(id) {
                let _ = std::fs::remove_file(folder.join(DOCUMENT));
                let _ = std::fs::remove_dir(&folder);
                inner.read.remove(&folder);
                inner.index.folders.remove(id);
            }
        });
    }
}

/// The audio of the meeting, if it is still the file Popizdim wrote.
fn own_audio(folder: &Path, doc: &Stored) -> Option<PathBuf> {
    let audio = doc.audio.as_ref()?;
    // A name from a file anybody can edit must not lead out of the folder.
    if Path::new(&audio.name).components().count() != 1 || audio.name.starts_with("..") {
        return None;
    }
    let path = folder.join(&audio.name);
    let meta = path.symlink_metadata().ok()?;
    (meta.is_file() && meta.len() == audio.size).then_some(path)
}

/// Whether the file has this name, or this name with a number.
fn is_named(path: &Path, stem: &str, ext: &str) -> bool {
    path.extension().is_some_and(|e| e == ext)
        && path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
            s.strip_prefix(stem).is_some_and(|rest| {
                rest.is_empty()
                    || rest
                        .strip_prefix(' ')
                        .is_some_and(|n| n.parse::<u32>().is_ok())
            })
        })
}

fn unix_secs(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::meeting::ids;
    use crate::meeting::types::NoteKind;
    use UploadTarget::{Cabinet, Google};

    /// A folder instead of the real Trash.
    pub struct TestBin(pub PathBuf);

    impl Bin for TestBin {
        fn put(&self, folder: &Path) -> Result<PathBuf, String> {
            std::fs::create_dir_all(&self.0).map_err(|e| e.to_string())?;
            let now = self.0.join(folder.file_name().ok_or("no name")?);
            std::fs::rename(folder, &now).map_err(|e| e.to_string())?;
            Ok(now)
        }
    }

    pub fn store(dir: &Path) -> Store {
        std::fs::create_dir_all(dir.join("data")).unwrap();
        Store::open(
            dir.join("data/index.json"),
            vec![dir.join("Встречи")],
            Box::new(TestBin(dir.join("bin"))),
        )
    }

    pub fn at(time: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(time).unwrap()
    }

    fn setup() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        (dir, store)
    }

    fn add(store: &Store, time: &str, text: &str) -> String {
        let mut doc = Stored::new(ids::uuid().unwrap(), at(time));
        doc.lines = vec![MeetingLine {
            speaker: "1".into(),
            start_ms: 0,
            end_ms: 1000,
            text: text.into(),
        }];
        store.create(doc).unwrap().id.clone()
    }

    fn note(text: &str, ai: bool) -> NoteBlock {
        NoteBlock {
            kind: NoteKind::P,
            level: 0,
            text: text.into(),
            ai,
        }
    }

    const DAY1: &str = "2026-12-28T10:00:00+03:00";
    const DAY2: &str = "2026-12-29T14:30:00+03:00";

    #[test]
    fn every_meeting_gets_a_folder_of_its_own() {
        let (dir, store) = setup();
        let (a, b) = (add(&store, DAY2, "а"), add(&store, DAY2, "б"));
        let name = |id: &str| {
            let folder = store.folder(id).unwrap();
            assert_eq!(folder.parent().unwrap(), dir.path().join("Встречи"));
            folder.file_name().unwrap().to_string_lossy().into_owned()
        };
        assert_eq!(name(&a), "2026-12-29 14.30");
        assert_eq!(name(&b), "2026-12-29 14.30 2");

        // Named for the first time: the folder too. Later only the file.
        store
            .update(&b, |d| {
                d.title = "Запуск: сайт".into();
                true
            })
            .unwrap();
        store.write_text(&b, MeetingFormat::Md, Lang::Ru).unwrap();
        store.name_folder(&b).unwrap();
        assert_eq!(name(&b), "2026-12-29 14.30 Запуск. сайт");
        std::fs::write(store.folder(&b).unwrap().join("План.md"), "mine").unwrap();
        store
            .update(&b, |d| {
                d.title = "План".into();
                true
            })
            .unwrap();
        let file = store.write_text(&b, MeetingFormat::Md, Lang::Ru).unwrap();
        store.name_folder(&b).unwrap();
        assert_eq!(name(&b), "2026-12-29 14.30 Запуск. сайт");
        assert_eq!(file.file_name().unwrap(), "План 2.md");
        let folder = store.folder(&b).unwrap();
        assert!(!folder.join("Запуск. сайт.md").exists());
        assert_eq!(std::fs::read(folder.join("План.md")).unwrap(), b"mine");
        // Written again: the same file.
        let again = store.write_text(&b, MeetingFormat::Md, Lang::Ru).unwrap();
        assert_eq!(again, file);
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("Спикер 1: б"));
    }

    #[test]
    fn a_renamed_folder_and_an_old_place_are_still_found() {
        let (dir, store) = setup();
        let id = add(&store, DAY1, "первая");
        let folder = store.folder(&id).unwrap();
        std::fs::rename(&folder, folder.with_file_name("Моё имя")).unwrap();
        assert!(store.folder(&id).unwrap().ends_with("Моё имя"));

        // Another meetings folder, then a restart, then a rename in the old.
        store.set_roots(vec![dir.path().join("Новая")]);
        let new = add(&store, DAY2, "вторая");
        drop(store);
        let store = Store::open(
            dir.path().join("data/index.json"),
            vec![dir.path().join("Новая")],
            Box::new(TestBin(dir.path().join("bin"))),
        );
        let old = dir.path().join("Встречи");
        std::fs::rename(old.join("Моё имя"), old.join("Другое")).unwrap();
        let ids: Vec<String> = store.all().iter().map(|d| d.id.clone()).collect();
        assert_eq!(ids, [new, id.clone()]);
        assert!(store.folder(&id).unwrap().ends_with("Другое"));
        // Folders of somebody else are left alone.
        std::fs::create_dir(old.join("чужая")).unwrap();
        std::fs::write(old.join("чужая").join(DOCUMENT), "{}").unwrap();
        assert_eq!(store.all().len(), 2);
        assert_eq!(
            std::fs::read(old.join("чужая").join(DOCUMENT)).unwrap(),
            b"{}"
        );
    }

    #[test]
    fn of_two_copies_the_known_one_counts() {
        let (_dir, store) = setup();
        let id = add(&store, DAY1, "а");
        let folder = store.folder(&id).unwrap();
        // Sorted before the original.
        let copy = folder.with_file_name("0 копия");
        std::fs::create_dir(&copy).unwrap();
        std::fs::copy(folder.join(DOCUMENT), copy.join(DOCUMENT)).unwrap();
        assert_eq!(store.all().len(), 1);
        assert_eq!(store.folder(&id).unwrap(), folder);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(store.folder(&id).unwrap(), copy);
    }

    #[test]
    fn search_looks_into_titles_notes_and_text() {
        let (_dir, store) = setup();
        let a = add(&store, DAY1, "Берём тёмный фон.");
        let b = add(&store, DAY2, "Ничего такого.");
        store
            .update(&b, |d| {
                d.notes = vec![note("Срок: **пятница**", false)];
                true
            })
            .unwrap();
        let find = |q: &str| {
            store
                .search(q, Lang::Ru)
                .into_iter()
                .map(|(d, found)| (d.id.clone(), found))
                .collect::<Vec<_>>()
        };
        assert_eq!(find("  "), [(b.clone(), None), (a.clone(), None)]);
        assert_eq!(
            find("ТЕМНЫЙ"),
            [(a.clone(), Some("Берём тёмный фон.".into()))]
        );
        assert_eq!(find("пятница"), [(b, Some("Срок: пятница".into()))]);
        assert_eq!(find("28 декабря"), [(a, None)]);
        assert!(find("нет этого").is_empty());
    }

    #[test]
    fn deleted_meetings_come_back_with_everything() {
        let (_dir, store) = setup();
        let id = add(&store, DAY1, "а");
        let folder = store.folder(&id).unwrap();
        std::fs::write(folder.join("заметка.txt"), "mine").unwrap();
        store.delete(&id).unwrap();
        assert!(!folder.exists() && store.all().is_empty());
        assert_eq!(store.get(&id), Err(StoreError::NotFound));
        assert_eq!(store.deleted_ids(), std::slice::from_ref(&id));
        // Somebody took the name meanwhile.
        let other = add(&store, DAY1, "б");
        assert_eq!(store.folder(&other).unwrap(), folder);
        store.restore(&id).unwrap();
        let back = store.folder(&id).unwrap();
        assert_eq!(back.file_name().unwrap(), "2026-12-28 10.00 2");
        assert!(back.join("заметка.txt").exists());
        assert!(store.deleted_ids().is_empty());
        store.restore(&id).unwrap();
        assert_eq!(store.restore("nope"), Err(StoreError::NotFound));
    }

    #[test]
    fn only_old_audio_popizdim_wrote_is_deleted() {
        let (dir, store) = setup();
        let day = Duration::from_secs(86_400);
        let now = SystemTime::UNIX_EPOCH + day * 1000;
        let with_audio = |time: &str, age: u32| {
            let id = add(&store, time, "а");
            let mix = dir.path().join("mix");
            std::fs::write(&mix, "sound").unwrap();
            store.put_audio(&id, &mix, "m4a", now - day * age).unwrap();
            id
        };
        let old = with_audio(DAY1, 31);
        let fresh = with_audio(DAY1, 29);
        let edited = with_audio(DAY1, 31);
        let busy = with_audio(DAY1, 31);
        let file = |id: &str| store.folder(id).unwrap().join("Аудио.m4a");
        std::fs::write(file(&edited), "edited by the owner").unwrap();

        let delete = |days| store.delete_old_audio(days, now, |id| id == busy);
        assert!(delete(None).is_empty());
        let mut gone = delete(Some(30));
        gone.sort();
        let mut expected = vec![old.clone(), edited.clone()];
        expected.sort();
        assert_eq!(gone, expected);
        assert!(!file(&old).exists() && !store.has_audio_file(&old));
        assert!(file(&fresh).exists() && file(&edited).exists() && file(&busy).exists());
        assert!(delete(Some(30)).is_empty(), "nothing twice");

        // Going on replaces the own file, but not an edited one.
        let mix = dir.path().join("mix");
        for id in [&fresh, &edited] {
            std::fs::write(&mix, "longer sound").unwrap();
            store.put_audio(id, &mix, "m4a", now).unwrap();
        }
        assert_eq!(std::fs::read(file(&fresh)).unwrap(), b"longer sound");
        assert_eq!(
            std::fs::read(file(&edited)).unwrap(),
            b"edited by the owner"
        );
        assert!(store.folder(&edited).unwrap().join("Аудио 2.m4a").exists());
    }

    #[test]
    fn an_audio_name_cannot_lead_out_of_the_folder() {
        let (dir, store) = setup();
        let id = add(&store, DAY1, "а");
        let outside = dir.path().join("Встречи/important");
        std::fs::write(&outside, "12345").unwrap();
        store
            .update(&id, |d| {
                d.audio = Some(AudioFile {
                    name: "../important".into(),
                    size: 5,
                    recorded: 0,
                });
                false
            })
            .unwrap();
        store.delete_old_audio(Some(7), SystemTime::now(), |_| false);
        assert!(outside.exists());
    }

    #[test]
    fn a_copy_of_an_earlier_version_is_not_open() {
        let old = r#"{"revision":3,"place":"doc1"}"#;
        let copy: Copied = serde_json::from_str(old).unwrap();
        assert_eq!((copy.revision, copy.open), (3, false));
    }

    #[test]
    fn the_cloud_state_follows_edits() {
        let (_dir, store) = setup();
        let id = add(&store, DAY1, "а");
        let both = [Cabinet, Google];
        let state =
            |connected: &[UploadTarget], failed| store.get(&id).unwrap().cloud(connected, failed);
        let copied = |target| {
            store
                .update(&id, |d| {
                    let revision = d.revision;
                    d.wanted.retain(|t| *t != target);
                    d.copies.insert(
                        target,
                        Copied {
                            revision,
                            place: "p".into(),
                            open: false,
                        },
                    );
                    false
                })
                .unwrap();
        };
        assert_eq!(state(&[], false), MeetingCloud::Off);
        assert_eq!(state(&both, false), MeetingCloud::None);
        store
            .update(&id, |d| {
                d.wanted = d.missing(&both);
                false
            })
            .unwrap();
        assert_eq!(state(&both, false), MeetingCloud::Busy);
        copied(Cabinet);
        assert_eq!(state(&both, true), MeetingCloud::Failed);
        copied(Google);
        assert_eq!(state(&both, false), MeetingCloud::Done);
        // The chat stays here, the notes do not.
        store
            .update(&id, |d| {
                d.chat.push(ChatMessage {
                    mine: true,
                    text: "?".into(),
                    known_ms: None,
                });
                false
            })
            .unwrap();
        assert_eq!(state(&both, false), MeetingCloud::Done);
        store
            .update(&id, |d| {
                d.notes.push(note("правка", false));
                true
            })
            .unwrap();
        assert_eq!(state(&both, false), MeetingCloud::Old);
        assert_eq!(store.get(&id).unwrap().missing(&both), both);
        copied(Cabinet);
        assert_eq!(state(&[Cabinet], false), MeetingCloud::Done);
        assert_eq!(state(&both, false), MeetingCloud::Old);
    }

    #[test]
    fn the_site_gets_russian_labels_and_the_names_apart() {
        let mut doc = Stored::new("id".into(), at(DAY2));
        let line = |speaker: &str, start_ms, text: &str| MeetingLine {
            speaker: speaker.into(),
            start_ms,
            end_ms: start_ms + 1000,
            text: text.into(),
        };
        doc.lines = vec![line("me", 0, "Привет."), line("2", 2000, "Да.")];
        doc.speakers = Names::from([
            ("me".into(), "Илья".into()),
            ("2".into(), "Анна".into()),
            ("other".into(), "x".into()),
        ]);
        doc.duration_ms = 2_519_100;
        let payload = doc.payload("Автор", (None, true), Lang::En);
        assert_eq!((&payload.category_id, payload.team), (&None, Some(true)));
        assert_eq!(payload.title, "Meeting December 29, 14:30");
        assert_eq!(
            payload.transcript,
            "[00:00:00] Я: Привет.\n\n[00:00:02] Спикер 2: Да."
        );
        assert_eq!(
            payload.speakers,
            Names::from([
                ("Спикер 2".into(), "Анна".into()),
                ("Я".into(), "Илья".into())
            ])
        );
        assert_eq!(payload.duration_secs, 2520);
        assert_eq!(
            (payload.summary, payload.summary_state),
            (None, SummaryState::Off)
        );
        assert!(doc.text(MeetingFormat::Md, Lang::En).contains("Анна: Да."));
    }

    #[test]
    fn a_new_name_reaches_notes_and_chat() {
        let mut doc = Stored::new("id".into(), at(DAY2));
        doc.notes = vec![note("Спикер 1 и **Спикер 12**: Спикер 1.", true)];
        doc.chat = vec![ChatMessage {
            mine: false,
            text: "Это сказал Спикер 1".into(),
            known_ms: None,
        }];
        assert!(doc.rename_speaker("1", "Анна", Lang::Ru));
        assert!(!doc.rename_speaker("1", "Анна", Lang::Ru));
        assert_eq!(doc.notes[0].text, "Анна и **Спикер 12**: Анна.");
        assert_eq!(doc.chat[0].text, "Это сказал Анна");
        // Two of the same name: only the lines tell them apart.
        doc.rename_speaker("12", "Анна", Lang::Ru);
        assert_eq!(doc.notes[0].text, "Анна и **Анна**: Анна.");
        doc.rename_speaker("1", "Олег", Lang::Ru);
        assert_eq!(doc.notes[0].text, "Анна и **Анна**: Анна.");
        doc.rename_speaker("12", "", Lang::Ru);
        assert!(doc.notes[0].text.starts_with("Спикер 12 и"));
        assert_eq!(doc.speakers, Names::from([("1".into(), "Олег".into())]));
        // The pronoun is not a name.
        doc.notes = vec![note("Я сделаю", false)];
        doc.rename_speaker("me", "Илья", Lang::Ru);
        assert_eq!(doc.notes[0].text, "Я сделаю");
        doc.notes = vec![note("Илья сделает", false)];
        doc.rename_speaker("me", "Пётр", Lang::Ru);
        assert_eq!(doc.notes[0].text, "Пётр сделает");
    }

    #[test]
    fn the_chat_file_exists_only_with_a_chat() {
        let (_dir, store) = setup();
        let id = add(&store, DAY1, "а");
        let file = store.folder(&id).unwrap().join(CHAT_FILE);
        let set = |chat: Vec<ChatMessage>| {
            store
                .update(&id, |d| {
                    d.chat = chat;
                    false
                })
                .unwrap();
            store.write_chat(&id, Lang::Ru).unwrap();
        };
        set(vec![
            ChatMessage {
                mine: true,
                text: "Когда запуск?".into(),
                known_ms: None,
            },
            ChatMessage {
                mine: false,
                text: "В пятницу.".into(),
                known_ms: None,
            },
        ]);
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .ends_with("## Когда запуск?\n\nВ пятницу.\n"));
        set(Vec::new());
        assert!(!file.exists());
    }
}
