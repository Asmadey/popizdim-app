//! The part of [`MeetingManager`] for meetings that were recorded: the list,
//! edits, the Trash, categories and uploads.

use super::cabinet::{self, Cabinet, UploadError};
use super::categories::{Categories, CategoryError, Moved};
use super::state::{Meeting, Next};
use super::store::{Store, StoreError, Stored};
use super::strings::Lang;
use super::types::{
    ChatMessage, MeetingCategory, MeetingDetails, MeetingFound, MeetingItem, MeetingState,
    NoteBlock, UploadTarget, ME,
};
use super::uploads::Sent;
use super::writing::Kind;
use super::{google, lock, private_folders, report, uploads, window, MeetingManager};
use crate::settings::AppSettings;
use chrono::Utc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tauri_plugin_opener::OpenerExt;

const MAX_TITLE: usize = 200;

/// Text of one line, at most `max` UTF-16 units long, as the cabinet counts.
fn one_line(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut length = 0;
    text.chars()
        .take_while(|c| {
            length += c.len_utf16();
            length <= max
        })
        .collect()
}

/// Puts a meeting into `category`, or without one into a section. Returns
/// whether it is in another place now.
fn put(doc: &mut Stored, categories: &Categories, category: Option<String>, team: bool) -> bool {
    let before = categories.place(doc.category_id.as_deref(), doc.team);
    let after = categories.place(category.as_deref(), team);
    doc.category_id = category;
    doc.team = after.1;
    before != after
}

/// After a change of the categories: moves meetings out of those that became
/// one with another, and keeps every meeting in the section of its category.
/// The cabinet does the same on its side, so no copy there is old because of
/// it.
fn settle(store: &Store, categories: &Categories, moved: &Moved) {
    for doc in store.all() {
        let settled = |doc: &Stored| {
            let id = moved
                .iter()
                .find(|(from, _)| Some(from) == doc.category_id.as_ref())
                .map(|(_, to)| to.clone())
                .or_else(|| doc.category_id.clone());
            let team = categories.place(id.as_deref(), doc.team).1;
            (id, team)
        };
        if settled(&doc) == (doc.category_id.clone(), doc.team) {
            continue;
        }
        let saved = store.update(&doc.id, |d| {
            (d.category_id, d.team) = settled(d);
            false
        });
        if let Err(e) = saved {
            log::warn!("A meeting keeps its old place: {e:?}");
        }
    }
}

impl MeetingManager {
    fn text(&self, e: StoreError) -> String {
        e.text(self.lang())
    }

    /// Whether the meeting is being recorded or processed.
    pub(super) fn is_active(&self, id: &str) -> bool {
        self.running().is_some_and(|r| r.id == id) || lock(&self.machine).is_processing(id)
    }

    // ---- reading ---------------------------------------------------------

    fn item(&self, doc: &Stored, connected: &[UploadTarget]) -> MeetingItem {
        let running = self.running().filter(|r| r.id == doc.id);
        let processing = lock(&self.machine).is_processing(&doc.id);
        let state = if running.is_some() {
            MeetingState::Recording
        } else if processing {
            MeetingState::Processing
        } else if doc.error.is_some() {
            MeetingState::Failed
        } else {
            MeetingState::Ready
        };
        let upload_error = self.retries.error(&doc.id);
        let (category_id, team) = self.categories.place(doc.category_id.as_deref(), doc.team);
        MeetingItem {
            id: doc.id.clone(),
            title: doc.title.clone(),
            started_at: doc.started_at_text(),
            duration_secs: running.map_or(doc.duration_secs(), |r| r.elapsed_ms() / 1000),
            category_id,
            team,
            state,
            cloud: doc.cloud(connected, upload_error.is_some()),
            error: match state {
                MeetingState::Failed => doc.error.clone(),
                _ => upload_error,
            },
            cabinet_url: doc.cabinet_url().map(str::to_string),
            google_url: doc.google_url(),
            google_open: doc.google_open(),
            has_audio: self.working(&doc.id).has_sound()
                || state == MeetingState::Recording
                || self.store.has_audio_file(&doc.id),
        }
    }

    pub fn list(&self, query: &str) -> Vec<MeetingFound> {
        let settings = self.settings();
        let connected = self.connected(&settings);
        self.store
            .search(query, Lang::of(&settings.app_language))
            .into_iter()
            .map(|(doc, found)| MeetingFound {
                item: self.item(&doc, &connected),
                found,
            })
            .collect()
    }

    pub fn details(&self, id: &str) -> Result<MeetingDetails, String> {
        let doc = self.store.get(id).map_err(|e| self.text(e))?;
        Ok(MeetingDetails {
            item: self.item(&doc, &self.connected(&self.settings())),
            lines: self.known_lines(id)?,
            resumed: doc.resumed.clone(),
            speakers: doc.speakers.clone(),
            notes: doc.notes.clone(),
            notes_until_ms: doc.notes_until_ms,
            chat: doc.chat.clone(),
        })
    }

    // ---- edits -----------------------------------------------------------

    /// Changes a meeting and its text file. `change` returns whether a cloud
    /// has to get the change.
    fn edit(&self, id: &str, change: impl FnOnce(&mut Stored) -> bool) -> Result<(), String> {
        let settings = self.settings();
        let lang = Lang::of(&settings.app_language);
        let text = |e: StoreError| e.text(lang);
        let before = self.store.get(id).map_err(text)?;
        let after = self.store.update(id, change).map_err(text)?;
        if Arc::ptr_eq(&before, &after) || *before == *after {
            return Ok(());
        }
        // The first processing writes the file.
        if after.text_file.is_some() {
            self.store
                .write_text(id, settings.meeting_format, lang)
                .map_err(text)?;
        }
        self.changed(Some(id));
        Ok(())
    }

    pub fn rename(&self, id: &str, title: &str) -> Result<(), String> {
        let title = one_line(title, MAX_TITLE);
        self.edit(id, |doc| {
            let changed = doc.title != title;
            doc.title = title;
            changed
        })
    }

    pub fn set_place(&self, id: &str, category: Option<String>, team: bool) -> Result<(), String> {
        if category.is_some() && self.categories.existing(category.as_deref()).is_none() {
            return Err(self.lang().no_category().to_string());
        }
        self.edit(id, |doc| put(doc, &self.categories, category, team))
    }

    /// Names a speaker in the whole meeting: transcript, notes and chat.
    pub fn rename_speaker(&self, id: &str, speaker: &str, name: &str) -> Result<(), String> {
        if speaker != ME && !speaker.parse::<u32>().is_ok_and(|n| n > 0) {
            return Err("there is no such speaker".to_string());
        }
        let name = one_line(name, cabinet::MAX_SPEAKER_NAME);
        let lang = self.lang();
        self.edit(id, |doc| doc.rename_speaker(speaker, &name, lang))?;
        self.store.write_chat(id, lang).map_err(|e| self.text(e))
    }

    pub fn save_notes(&self, id: &str, notes: Vec<NoteBlock>) -> Result<(), String> {
        self.edit(id, |doc| {
            let changed = doc.notes != notes;
            doc.notes = notes;
            changed
        })
    }

    /// The chat stays on this Mac, so it makes no copy in a cloud old.
    /// An answer that is still being written belongs to the chat before.
    pub fn set_chat(&self, id: &str, chat: Vec<ChatMessage>) -> Result<(), String> {
        self.tasks.drop_text(Kind::Answer, id);
        self.edit(id, |doc| {
            doc.chat = chat;
            false
        })?;
        self.store
            .write_chat(id, self.lang())
            .map_err(|e| self.text(e))
    }

    // ---- files -----------------------------------------------------------

    pub fn reveal(&self, id: &str) -> Result<(), String> {
        let folder = self.store.folder(id).map_err(|e| self.text(e))?;
        self.app
            .opener()
            .reveal_item_in_dir(&folder)
            .map_err(|e| e.to_string())
    }

    /// Moves the folder to the Trash. The tracks in the app's own folder go at
    /// the next launch, so that the meeting can be taken back until then.
    pub fn delete(&self, id: &str) -> Result<(), String> {
        // Nobody may start recording into it meanwhile.
        let _control = lock(&self.control);
        if self.is_active(id) {
            return Err(self.lang().busy_meeting().to_string());
        }
        for kind in [Kind::Notes, Kind::Answer] {
            self.tasks.stop(kind, id);
        }
        self.store.delete(id).map_err(|e| self.text(e))?;
        self.retries.forget(id);
        lock(&self.machine).withdraw(id);
        let was_shown = {
            let mut shown = lock(&self.in_window);
            let was_shown = shown.as_deref() == Some(id);
            if was_shown {
                *shown = None;
            }
            was_shown
        };
        if was_shown {
            window::hide(&self.app);
        }
        self.changed(None);
        Ok(())
    }

    pub fn restore(&self, id: &str) -> Result<(), String> {
        self.store.restore(id).map_err(|e| {
            log::error!("A meeting is not taken back: {e:?}");
            self.lang().not_restored().to_string()
        })?;
        self.changed(None);
        Ok(())
    }

    /// Deletes sound older than the settings say, in both folders.
    pub(super) fn delete_old_audio(&self) {
        let keep = self.settings().meeting_audio_retention.days();
        let now = SystemTime::now();
        let gone = self
            .store
            .delete_old_audio(keep, now, |id| self.is_active(id));
        for id in &gone {
            let work = self.working(id);
            // Sound that is not processed yet is never deleted.
            if work.kept_since().is_some() {
                work.delete_all();
            }
        }
        // Also of meetings whose folder is not there any more.
        let limit = keep.and_then(|days| now.checked_sub(Duration::from_secs(days * 86_400)));
        for id in private_folders(&self.root) {
            let work = self.working(&id);
            let old = work
                .kept_since()
                .is_some_and(|since| limit.is_some_and(|limit| since < limit));
            if old && !self.is_active(&id) {
                work.delete_all();
            }
        }
        if !gone.is_empty() {
            log::info!("Deleted the audio of {} old meeting(s)", gone.len());
            self.changed(None);
        }
    }

    // ---- categories ------------------------------------------------------

    fn category_error(&self, e: CategoryError) -> String {
        let lang = self.lang();
        match e {
            CategoryError::NotFound => lang.no_category().to_string(),
            CategoryError::BadName => lang.bad_category().to_string(),
            CategoryError::TooMany => lang.too_many_categories().to_string(),
            CategoryError::Failed(reason) => reason,
        }
    }

    pub fn list_categories(&self) -> Vec<MeetingCategory> {
        self.categories.list()
    }

    pub fn add_category(&self, name: &str, team: bool) -> Result<MeetingCategory, String> {
        let added = self
            .categories
            .add(name, team, Utc::now())
            .map_err(|e| self.category_error(e))?;
        self.categories_changed(Vec::new());
        Ok(added)
    }

    /// Meetings keep a deleted category without showing it, so that it can be
    /// taken back.
    pub fn set_category_deleted(&self, id: &str, deleted: bool) -> Result<(), String> {
        let moved = self
            .categories
            .set_deleted(id, deleted, Utc::now())
            .map_err(|e| self.category_error(e))?;
        self.categories_changed(moved);
        Ok(())
    }

    fn categories_changed(&self, moved: Moved) {
        settle(&self.store, &self.categories, &moved);
        self.categories_due.store(true, Ordering::SeqCst);
        self.uploads_bell.ring();
        self.changed(None);
    }

    /// Writes the section into the meetings that know it from their category
    /// only, so that they keep it whatever happens to the category.
    pub(super) fn settle_places(&self) {
        settle(&self.store, &self.categories, &Vec::new());
    }

    pub(super) fn sync_categories_if_due(&self) {
        let settings = self.settings();
        if !cabinet::is_connected(&settings) || !self.categories_due.load(Ordering::SeqCst) {
            return;
        }
        if let Err(e) = tauri::async_runtime::block_on(self.sync_categories(&settings)) {
            log::warn!("Categories not exchanged: {e}");
        }
    }

    async fn sync_categories(&self, settings: &AppSettings) -> Result<(), UploadError> {
        let cabinet = Cabinet::from_settings(settings).map_err(UploadError::permanent)?;
        self.categories_due.store(false, Ordering::SeqCst);
        let before = self.categories.list();
        let sent = self.categories.outgoing();
        let answer = cabinet.sync_categories(&sent).await.inspect_err(|e| {
            // Without the network once more in half a minute; otherwise with
            // the next change, upload or hour.
            self.categories_due.store(e.retry, Ordering::SeqCst);
        })?;
        let moved = self
            .categories
            .merge(&sent, answer)
            .map_err(|e| UploadError::temporary(self.category_error(e)))?;
        if !moved.is_empty() || self.categories.list() != before {
            settle(&self.store, &self.categories, &moved);
            self.changed(None);
        }
        Ok(())
    }

    // ---- uploads ---------------------------------------------------------

    /// Marks the meeting for the clouds that lack it. Returns whether there is
    /// anything to do.
    pub(super) fn want_upload(&self, id: &str, targets: &[UploadTarget]) -> bool {
        self.retries.forget(id);
        let updated = self.store.update(id, |doc| {
            doc.wanted = doc.missing(targets);
            false
        });
        match updated {
            Ok(doc) => !doc.wanted.is_empty(),
            Err(e) => {
                log::warn!("A meeting is not marked for upload: {e:?}");
                false
            }
        }
    }

    /// Uploads this version of the meeting to every connected cloud.
    pub fn upload(&self, id: &str) -> Result<(), String> {
        let lang = self.lang();
        let connected = self.connected(&self.settings());
        if connected.is_empty() {
            return Err(lang.no_cloud().to_string());
        }
        if self.is_active(id) {
            return Err(lang.busy_meeting().to_string());
        }
        self.store.get(id).map_err(|e| self.text(e))?;
        if self.want_upload(id, &connected) {
            self.uploads_bell.ring();
        }
        self.changed(Some(id));
        Ok(())
    }

    /// The newest meeting, if a cloud lacks it and nothing is being done.
    pub(super) fn newest_to_upload(
        &self,
        newest_first: &[Arc<Stored>],
        settings: &AppSettings,
    ) -> Option<Arc<Stored>> {
        let connected = self.connected(settings);
        newest_first
            .iter()
            .find(|doc| doc.text_file.is_some())
            .filter(|doc| {
                !doc.missing(&connected).is_empty()
                    && !self.is_active(&doc.id)
                    && !lock(&self.machine).is_busy_with(&doc.id)
            })
            .cloned()
    }

    /// Uploads the meeting whose failure is on screen, or the newest one.
    pub fn upload_last(&self) -> Result<(), String> {
        let settings = self.settings();
        let lang = Lang::of(&settings.app_language);
        let connected = self.connected(&settings);
        let shown = lock(&self.machine).shown_failed_upload();
        let doc = shown
            .and_then(|id| self.store.get(&id).ok())
            .filter(|doc| !doc.missing(&connected).is_empty())
            .or_else(|| self.newest_to_upload(&self.store.all(), &settings))
            .ok_or_else(|| lang.nothing_to_upload().to_string())?;
        let file = self
            .store
            .folder(&doc.id)
            .map_err(|e| self.text(e))?
            .join(doc.text_file.as_deref().unwrap_or_default());
        let meeting = Meeting {
            id: doc.id.clone(),
            title: doc.shown_title(lang),
            duration_secs: doc.duration_secs(),
            targets: connected,
            answer: Some(true),
            audio_goes_to_cloud: false,
        };
        lock(&self.machine).upload_requested(meeting, file.to_string_lossy().into_owned());
        self.follow(Next::Upload(doc.id.clone()));
        self.changed(Some(&doc.id));
        Ok(())
    }

    /// Uploads what is waiting. Runs on the upload thread only, so one meeting
    /// is never sent twice at the same time.
    pub(super) fn upload_all(&self) {
        let settings = self.settings();
        let connected = self.connected(&settings);
        for doc in self.store.all() {
            let waits = doc.wanted.iter().any(|t| connected.contains(t));
            if !waits || self.is_active(&doc.id) || !self.retries.is_due(&doc.id, Instant::now()) {
                continue;
            }
            let sent = uploads::upload(&self.store, &self.retries, &doc, &connected, |target| {
                self.send(target, &settings, &doc)
            });
            let result = tauri::async_runtime::block_on(sent);
            lock(&self.machine).uploaded(&doc.id, result.map_err(|e| e.message));
            self.changed(Some(&doc.id));
        }
    }

    async fn send(
        &self,
        target: UploadTarget,
        settings: &AppSettings,
        doc: &Stored,
    ) -> Result<Sent, UploadError> {
        let lang = Lang::of(&settings.app_language);
        match target {
            UploadTarget::Cabinet => {
                // First: a category the cabinet does not know would be lost.
                if let Err(e) = self.sync_categories(settings).await {
                    if e.retry {
                        return Err(e);
                    }
                    // The upload itself will say what is wrong, if it matters.
                    log::warn!("Categories not exchanged: {e}");
                }
                // The exchange may have moved the meeting to another category.
                let now = self
                    .store
                    .get(&doc.id)
                    .map_err(|e| UploadError::temporary(e.text(lang)))?;
                let place = self.categories.place(now.category_id.as_deref(), now.team);
                Cabinet::from_settings(settings)
                    .map_err(UploadError::permanent)?
                    .upload(&doc.payload(&settings.meeting_author, place, lang))
                    .await
                    .map(Sent::to)
            }
            UploadTarget::Google => {
                let category = self.categories.name(doc.category_id.as_deref());
                let author = &settings.meeting_author;
                google::upload(
                    &self.app,
                    doc.copies.get(&target),
                    settings.meeting_google_link,
                    &doc.id,
                    &doc.shown_title(lang),
                    &report::of_meeting(doc, category.as_deref(), author, lang),
                )
                .await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::cabinet::Payload;
    use super::super::categories::Categories;
    use super::super::store::tests::{at, store};
    use super::super::store::{Copied, Store, Stored, DOCUMENT};
    use super::super::types::{MeetingCloud, UploadTarget};
    use super::super::{ids, strings::Lang};
    use super::{one_line, put, settle};
    use chrono::Utc;

    fn setup() -> (tempfile::TempDir, Store, Categories) {
        let dir = tempfile::tempdir().unwrap();
        let meetings = store(dir.path());
        let categories = Categories::open(dir.path().join("data/categories.json"));
        (dir, meetings, categories)
    }

    fn meeting(store: &Store, category: Option<&str>) -> String {
        let mut doc = Stored::new(ids::uuid().unwrap(), at("2026-12-29T14:30:00+03:00"));
        doc.category_id = category.map(str::to_string);
        store.create(doc).unwrap().id.clone()
    }

    fn payload(store: &Store, categories: &Categories, id: &str) -> Payload {
        let doc = store.get(id).unwrap();
        let place = categories.place(doc.category_id.as_deref(), doc.team);
        doc.payload("", place, Lang::Ru)
    }

    fn sent(store: &Store, categories: &Categories, id: &str) -> (Option<String>, Option<bool>) {
        let payload = payload(store, categories, id);
        (payload.category_id, payload.team)
    }

    #[test]
    fn old_meetings_go_where_their_category_is() {
        let (_dir, store, categories) = setup();
        let site = categories.add("Сайт", true, Utc::now()).unwrap().id;
        let (with, without) = (meeting(&store, Some(&site)), meeting(&store, None));
        let revision = store.get(&with).unwrap().revision;
        for id in [&with, &without] {
            // As an earlier version wrote it.
            let path = store.folder(id).unwrap().join(DOCUMENT);
            let mut old: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert!(old.as_object_mut().unwrap().remove("team").is_some());
            std::fs::write(&path, old.to_string()).unwrap();
        }
        assert_eq!(sent(&store, &categories, &with), (Some(site), Some(true)));
        settle(&store, &categories, &Vec::new());
        let doc = store.get(&with).unwrap();
        assert!(doc.team);
        assert_eq!(doc.revision, revision, "a copy in a cloud is not old");
        assert_eq!(sent(&store, &categories, &without), (None, Some(false)));
        assert!(!store.get(&without).unwrap().team);
    }

    #[test]
    fn a_new_place_makes_the_copies_old() {
        let (_dir, store, categories) = setup();
        let site = categories.add("Сайт", true, Utc::now()).unwrap().id;
        let home = categories.add("Дом", false, Utc::now()).unwrap().id;
        let id = meeting(&store, None);
        let google = [UploadTarget::Google];
        // Moves an uploaded meeting and returns the place and the cloud state.
        let to = |category: Option<&str>, team| {
            store
                .update(&id, |d| {
                    let copied = Copied {
                        revision: d.revision,
                        place: "doc-1_a".into(),
                        open: false,
                    };
                    d.copies.insert(UploadTarget::Google, copied);
                    false
                })
                .unwrap();
            let category = category.map(str::to_string);
            store
                .update(&id, |d| put(d, &categories, category, team))
                .unwrap();
            let cloud = store.get(&id).unwrap().cloud(&google, false);
            (sent(&store, &categories, &id), cloud)
        };
        use MeetingCloud::{Done, Old};
        assert_eq!(to(None, false), ((None, Some(false)), Done));
        assert_eq!(to(None, true), ((None, Some(true)), Old));
        assert_eq!(
            to(Some(&home), true),
            ((Some(home.clone()), Some(false)), Old)
        );
        assert_eq!(to(Some(&home), false).1, Done);
        assert_eq!(to(Some(&site), false), ((Some(site), Some(true)), Old));
        // Out of the category, but still in the section.
        assert_eq!(to(None, true), ((None, Some(true)), Old));
        let doc = store.get(&id).unwrap();
        assert_eq!(
            doc.google_url().as_deref(),
            Some("https://docs.google.com/document/d/doc-1_a/edit")
        );
        let mut doc = (*doc).clone();
        let copy = doc.copies.get_mut(&UploadTarget::Google).unwrap();
        copy.place = "../../evil?".into();
        assert_eq!(doc.google_url(), None);
    }

    #[test]
    fn a_deleted_category_leaves_its_meetings_in_the_section() {
        let (_dir, store, categories) = setup();
        for team in [true, false] {
            let name = if team { "Сайт" } else { "Дом" };
            let category = categories.add(name, team, Utc::now()).unwrap().id;
            let id = meeting(&store, Some(&category));
            let delete = |deleted| {
                let moved = categories
                    .set_deleted(&category, deleted, Utc::now())
                    .unwrap();
                settle(&store, &categories, &moved);
                sent(&store, &categories, &id)
            };
            assert_eq!(delete(true), (None, Some(team)));
            assert_eq!(delete(false), (Some(category.clone()), Some(team)));
            // Even when nothing is known about the category any more.
            assert_eq!(delete(true), (None, Some(team)));
            let forgotten = Categories::open("/nowhere/categories.json".into());
            assert_eq!(sent(&store, &forgotten, &id), (None, Some(team)));

            // The name was taken in the other section: they become one.
            let other = categories.add(name, !team, Utc::now()).unwrap().id;
            assert_eq!(delete(false), (Some(other.clone()), Some(!team)));
            assert_eq!(store.get(&id).unwrap().category_id, Some(other));
        }
    }

    #[test]
    fn names_are_one_line_and_not_too_long() {
        assert_eq!(one_line("  Запуск\n сайта ", 100), "Запуск сайта");
        assert_eq!(one_line("щщщ", 2), "щщ");
        // An emoji is two units and is not cut in half.
        assert_eq!(one_line("a👍b", 2), "a");
        assert_eq!(one_line(" \n", 5), "");
    }
}
