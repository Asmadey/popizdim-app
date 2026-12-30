//! What the language model writes about a meeting: its notes and the answers in
//! the chat. Both go on when the window is closed and are saved here.

use super::files::SummaryState;
use super::notes;
use super::prompt::Material;
use super::store::{Store, StoreError};
use super::strings::Lang;
use super::summary::{ask_about, split_topic, spoken, Model};
use super::types::{ChatMessage, MeetingAnswer, MeetingLine, MeetingNotes};
use super::{lock, spawn, window, MeetingManager};
use crate::settings::AppSettings;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tauri_specta::Event;

/// Notes this close to the end of the recording are up to date: its length is
/// measured anew when it is processed.
const SAME_LENGTH_MS: u32 = 2_000;
/// The text so far is sent this often: every event costs the page memory.
const SHOW_EVERY: Duration = Duration::from_millis(100);
/// Long enough for a cancelled request to be dropped and its text saved.
const END_LIMIT: Duration = Duration::from_secs(5);
const MAX_QUESTION: usize = 20_000;

// ---- running requests -----------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Notes,
    Answer,
}

/// One piece of writing, as others can influence it.
#[derive(Default)]
pub struct Task {
    stop: tokio::sync::Notify,
    stopped: AtomicBool,
    /// Nobody wants the text any more, not even the part that is there.
    dropped: AtomicBool,
}

impl Task {
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        // Kept for the task if it does not wait yet.
        self.stop.notify_one();
    }

    /// The result of `work`, or `None` when the task was stopped before.
    async fn unless_stopped<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        tokio::select! {
            biased;
            () = self.stop.notified() => None,
            result = work => Some(result),
        }
    }
}

type Key = (Kind, String);

/// At most one of each kind for a meeting.
#[derive(Default)]
pub struct Tasks {
    running: Mutex<HashMap<Key, Arc<Task>>>,
    ended: Condvar,
}

/// Its end is also the end of the entry in [`Tasks`].
pub struct RunningTask {
    tasks: Arc<Tasks>,
    key: Key,
    pub task: Arc<Task>,
}

impl Drop for RunningTask {
    fn drop(&mut self) {
        lock(&self.tasks.running).remove(&self.key);
        self.tasks.ended.notify_all();
    }
}

impl Tasks {
    /// `None` while there is one already. One that is being stopped only has
    /// to get out of the way.
    pub fn begin(self: &Arc<Self>, kind: Kind, id: &str) -> Option<RunningTask> {
        let key = (kind, id.to_string());
        let limit = Instant::now() + END_LIMIT;
        let mut running = lock(&self.running);
        while let Some(task) = running.get(&key) {
            let left = limit.saturating_duration_since(Instant::now());
            if !task.stopped.load(Ordering::SeqCst) || left.is_zero() {
                return None;
            }
            running = self
                .ended
                .wait_timeout(running, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        let task = Arc::new(Task::default());
        running.insert(key.clone(), Arc::clone(&task));
        drop(running);
        Some(RunningTask {
            tasks: Arc::clone(self),
            key,
            task,
        })
    }

    /// Stops the task and waits until its text is saved.
    pub fn stop(&self, kind: Kind, id: &str) {
        let key = (kind, id.to_string());
        let limit = Instant::now() + END_LIMIT;
        let mut running = lock(&self.running);
        let Some(task) = running.get(&key).cloned() else {
            return;
        };
        task.stop();
        while running.get(&key).is_some_and(|t| Arc::ptr_eq(t, &task)) {
            let left = limit.saturating_duration_since(Instant::now());
            if left.is_zero() {
                log::warn!("Writing about a meeting did not stop in time");
                return;
            }
            running = self
                .ended
                .wait_timeout(running, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Stops the task without waiting, and nothing of it is saved from now on.
    pub fn drop_text(&self, kind: Kind, id: &str) {
        if let Some(task) = lock(&self.running).get(&(kind, id.to_string())) {
            task.dropped.store(true, Ordering::SeqCst);
            task.stop();
        }
    }
}

// ---- the writing itself ---------------------------------------------------

/// How a piece of writing ended. What was written is saved in every case but
/// a failed answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Ending {
    Done(String),
    Stopped,
    Failed { text: String, reason: String },
}

/// Collects the text while it is written and passes it on, not too often.
struct Page<'a> {
    text: Mutex<String>,
    shown: Mutex<Option<Instant>>,
    read: fn(&str) -> &str,
    show: &'a (dyn Fn(&str) + Sync),
}

impl<'a> Page<'a> {
    /// `read` takes from the raw answer what the owner gets to see.
    fn new(read: fn(&str) -> &str, show: &'a (dyn Fn(&str) + Sync)) -> Self {
        Self {
            text: Mutex::default(),
            shown: Mutex::default(),
            read,
            show,
        }
    }

    fn take(&self, raw: &str) {
        *lock(&self.text) = raw.to_string();
        let text = (self.read)(raw);
        let mut shown = lock(&self.shown);
        if !text.trim().is_empty() && shown.is_none_or(|at| at.elapsed() >= SHOW_EVERY) {
            *shown = Some(Instant::now());
            (self.show)(text);
        }
    }

    fn raw(&self) -> String {
        lock(&self.text).clone()
    }
}

/// One request about one meeting, with all it needs.
pub struct Writer<'a> {
    pub store: &'a Store,
    pub id: &'a str,
    /// All that is known of the conversation.
    pub lines: &'a [MeetingLine],
    pub model: &'a Model,
    pub lang: Lang,
    pub task: &'a Task,
    /// Gets the text so far.
    pub show: &'a (dyn Fn(&str) + Sync),
}

impl Writer<'_> {
    /// Writes the notes and saves them: the model's lines of before are replaced,
    /// the owner's stay as they are at that moment.
    pub async fn notes(&self, prompt: &str) -> Result<Ending, StoreError> {
        let Self {
            store,
            id,
            lang,
            model,
            task,
            ..
        } = *self;
        let doc = store.get(id)?;
        let material = Material::new(&doc, self.lines, None, lang);
        let page = Page::new(|raw| split_topic(raw).1, self.show);
        let on_text = |raw: &str| page.take(raw);
        let answer = task
            .unless_stopped(ask_about(
                &material.transcript,
                model.notes_chars(),
                |text, part, parts| material.notes_part_request(text, part, parts),
                |text, extracts| material.notes_request(prompt, text, extracts),
                |request| model.ask(request, &on_text),
            ))
            .await;
        let raw = match &answer {
            Some(Ok(text)) => text.clone(),
            _ => page.raw(),
        };
        let (title, text) = split_topic(&raw);
        let text = text.trim();
        let failure = match &answer {
            Some(Err(reason)) => Some(reason.clone()),
            Some(Ok(_)) if text.is_empty() => Some("the model gave no notes".to_string()),
            _ => None,
        };
        store.update(id, |now| {
            if task.dropped.load(Ordering::SeqCst) {
                return false;
            }
            let before = now.clone();
            if !text.is_empty() {
                let text = now.with_new_names(text, &doc.speakers, lang);
                now.notes.retain(|block| !block.ai);
                now.notes.extend(notes::from_markdown(&text, true));
                if now.title.trim().is_empty() {
                    now.title = title.unwrap_or_default();
                }
            }
            if failure.is_none() && !text.is_empty() {
                now.summary_state = SummaryState::Ok;
                // Not the length by now: the recording may have gone on.
                now.notes_until_ms = Some(doc.duration_ms);
            } else if failure.is_some() && !(text.is_empty() && now.notes.iter().any(|n| n.ai)) {
                now.summary_state = SummaryState::Failed;
            }
            *now != before
        })?;
        Ok(match (answer, failure) {
            (None, _) => Ending::Stopped,
            (_, Some(reason)) => Ending::Failed {
                text: text.to_string(),
                reason,
            },
            _ => Ending::Done(text.to_string()),
        })
    }

    /// Answers a question and saves both. A stopped answer is saved as far as it
    /// got; a failed one is not, and the question can be asked again.
    pub async fn answer(
        &self,
        question: &str,
        known_ms: Option<u32>,
    ) -> Result<Ending, StoreError> {
        let Self {
            store,
            id,
            lang,
            model,
            task,
            ..
        } = *self;
        let doc = store.get(id)?;
        let material = Material::new(&doc, self.lines, known_ms, lang);
        let chars = model.question_chars();
        let page = Page::new(spoken, self.show);
        let on_text = |raw: &str| page.take(raw);
        let answer = task
            .unless_stopped(ask_about(
                &material.transcript,
                chars,
                |text, part, parts| material.question_part_request(question, text, part, parts),
                |text, extracts| material.question_request(question, text, extracts, chars / 4),
                |request| model.ask(request, &on_text),
            ))
            .await;
        let (raw, ended) = match answer {
            Some(Ok(raw)) => (raw, true),
            Some(Err(reason)) => {
                return Ok(Ending::Failed {
                    text: spoken(&page.raw()).trim().to_string(),
                    reason,
                })
            }
            None => (page.raw(), false),
        };
        let text = spoken(&raw).trim().to_string();
        if !text.is_empty() {
            store.update(id, |now| {
                if !task.dropped.load(Ordering::SeqCst) {
                    let text = now.with_new_names(&text, &doc.speakers, lang);
                    for (mine, text) in [(true, question.trim().to_string()), (false, text)] {
                        now.chat.push(ChatMessage {
                            mine,
                            text,
                            known_ms,
                        });
                    }
                }
                // The chat is not uploaded.
                false
            })?;
            store.write_chat(id, lang)?;
        }
        Ok(if ended {
            Ending::Done(text)
        } else {
            Ending::Stopped
        })
    }
}

// ---- in the app -----------------------------------------------------------

/// What became of the notes that are written by themselves.
#[derive(Debug, PartialEq, Eq)]
pub enum Written {
    Yes,
    No,
}

impl MeetingManager {
    /// Everything said so far that is known: the transcript and the draft.
    pub(super) fn known_lines(&self, id: &str) -> Result<Vec<MeetingLine>, String> {
        let doc = self.store.get(id).map_err(|e| e.text(self.lang()))?;
        let mut lines = doc.lines.clone();
        lines.extend(self.working(id).live_lines());
        Ok(lines)
    }

    /// The phrase that is being said in the recorded meeting right now.
    fn spoken_now(&self) -> Option<MeetingLine> {
        // A stop in progress holds the lock.
        let active = self.recording.try_lock().ok()?;
        active.as_ref()?.feed.as_ref()?.shown().draft
    }

    /// The button of the window. Returns when the writing has begun.
    pub fn start_notes(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let settings = self.settings();
        let lang = Lang::of(&settings.app_language);
        if self.running().is_some_and(|r| r.id == id) {
            return Err(lang.busy_meeting().to_string());
        }
        if self.known_lines(id)?.is_empty() {
            return Err(lang.no_speech().to_string());
        }
        Model::from_settings(&settings, lang)?;
        // Being written already: the window gets the same text.
        let Some(running) = self.tasks.begin(Kind::Notes, id) else {
            return Ok(());
        };
        let (manager, id) = (Arc::clone(self), id.to_string());
        spawn("meeting-notes", move || {
            if let Err(e) = manager.write_notes_as(running, &settings, &id) {
                log::error!("Meeting notes not written: {e}");
            }
            manager.changed(Some(&id));
        });
        Ok(())
    }

    /// Notes by themselves after a stop. Waits for the end.
    pub(super) fn write_notes_now(
        &self,
        settings: &AppSettings,
        id: &str,
        lang: Lang,
    ) -> Result<Written, String> {
        let is_current = || {
            self.store.get(id).is_ok_and(|doc| {
                doc.notes_until_ms
                    .is_some_and(|ms| ms.abs_diff(doc.duration_ms) <= SAME_LENGTH_MS)
            })
        };
        if is_current() || self.known_lines(id)?.is_empty() {
            return Ok(Written::Yes);
        }
        let running = loop {
            if let Some(running) = self.tasks.begin(Kind::Notes, id) {
                break running;
            }
            // The owner was faster; those notes will do.
            std::thread::sleep(Duration::from_millis(300));
            if is_current() {
                return Ok(Written::Yes);
            }
        };
        let ending = self
            .write_notes_as(running, settings, id)
            .map_err(|e| log::error!("Meeting notes not written: {e}"));
        if ending.is_err() {
            // No model is chosen, e.g.; the text file says that they failed.
            self.store
                .update(id, |doc| {
                    doc.summary_state = SummaryState::Failed;
                    true
                })
                .map_err(|e| e.text(lang))?;
        }
        Ok(match ending {
            Ok(Ending::Done(_) | Ending::Stopped) => Written::Yes,
            _ => Written::No,
        })
    }

    fn write_notes_as(
        &self,
        running: RunningTask,
        settings: &AppSettings,
        id: &str,
    ) -> Result<Ending, String> {
        let lang = Lang::of(&settings.app_language);
        let send = |text: &str, done: bool, error: Option<String>| {
            let event = MeetingNotes {
                id: id.to_string(),
                text: text.to_string(),
                done,
                error,
            };
            // Nobody reads the text so far while the window is closed.
            if done || window::is_open() {
                if let Err(e) = event.emit(&self.app) {
                    log::warn!("Meeting notes not sent: {e}");
                }
            }
        };
        let result: Result<Ending, String> = (|| {
            let model = Model::from_settings(settings, lang)?;
            let had_title = !self.title_is_missing(id);
            let show = |text: &str| send(text, false, None);
            let ending = tauri::async_runtime::block_on(
                Writer {
                    store: &self.store,
                    id,
                    lines: &self.known_lines(id)?,
                    model: &model,
                    lang,
                    task: &running.task,
                    show: &show,
                }
                .notes(&settings.meeting_summary_prompt),
            )
            .map_err(|e| e.text(lang))?;
            if let Err(e) = self.rewrite_text(id, settings, had_title) {
                log::warn!("The text file of a meeting is not up to date: {e}");
            }
            Ok(ending)
        })();
        // Over before its last event: the next one may begin on that.
        drop(running);
        match &result {
            Ok(Ending::Done(text)) => send(text, true, None),
            Ok(Ending::Failed { text, reason }) => {
                log::error!("Meeting notes failed: {reason}");
                send(text, true, Some(reason.clone()));
            }
            // Whoever stopped it knows, and may have begun something new.
            Ok(Ending::Stopped) => {}
            Err(e) => send("", true, Some(e.clone())),
        }
        result
    }

    fn title_is_missing(&self, id: &str) -> bool {
        self.store
            .get(id)
            .is_ok_and(|doc| doc.title.trim().is_empty())
    }

    /// Brings the text file in line, and the folder's name when the meeting
    /// has just got its first title.
    fn rewrite_text(
        &self,
        id: &str,
        settings: &AppSettings,
        had_title: bool,
    ) -> Result<(), String> {
        let lang = Lang::of(&settings.app_language);
        let text = |e: StoreError| e.text(lang);
        // The first processing writes the file and names the folder.
        if self.store.get(id).map_err(text)?.text_file.is_none() {
            return Ok(());
        }
        if !had_title && !self.title_is_missing(id) && !self.is_active(id) {
            self.store.name_folder(id).map_err(text)?;
        }
        self.store
            .write_text(id, settings.meeting_format, lang)
            .map(drop)
            .map_err(text)
    }

    pub fn stop_notes(&self, id: &str) {
        self.tasks.stop(Kind::Notes, id);
    }

    /// Asks the model. The answer comes as `meeting-answer`.
    pub fn start_answer(self: &Arc<Self>, id: &str, question: &str) -> Result<(), String> {
        let settings = self.settings();
        let lang = Lang::of(&settings.app_language);
        let question: String = question.trim().chars().take(MAX_QUESTION).collect();
        if question.is_empty() {
            return Err(lang.no_question().to_string());
        }
        let model = Model::from_settings(&settings, lang)?;
        let running = self
            .tasks
            .begin(Kind::Answer, id)
            .ok_or_else(|| lang.busy_answer().to_string())?;
        // Taken now: a later part of the meeting is not what was asked about.
        let known_ms = self
            .running()
            .filter(|r| r.id == id)
            .map(|r| r.elapsed_ms());
        let mut lines = self.known_lines(id)?;
        if known_ms.is_some() {
            lines.extend(self.spoken_now());
        }
        let (manager, id) = (Arc::clone(self), id.to_string());
        spawn("meeting-answer", move || {
            let send = |text: &str, done: bool, error: Option<String>| {
                let event = MeetingAnswer {
                    id: id.clone(),
                    text: text.to_string(),
                    done,
                    error,
                };
                if done || window::is_open() {
                    if let Err(e) = event.emit(&manager.app) {
                        log::warn!("An answer not sent: {e}");
                    }
                }
            };
            let show = |text: &str| send(text, false, None);
            let ending = tauri::async_runtime::block_on(
                Writer {
                    store: &manager.store,
                    id: &id,
                    lines: &lines,
                    model: &model,
                    lang,
                    task: &running.task,
                    show: &show,
                }
                .answer(&question, known_ms),
            );
            // Over before its last event: the next question may come on that.
            drop(running);
            match ending {
                Ok(Ending::Done(text)) => send(&text, true, None),
                Ok(Ending::Stopped) => {}
                Ok(Ending::Failed { text, reason }) => {
                    log::error!("A question about a meeting was not answered: {reason}");
                    send(&text, true, Some(reason));
                }
                Err(e) => send("", true, Some(e.text(lang))),
            }
            manager.changed(Some(&id));
        });
        Ok(())
    }

    pub fn stop_answer(&self, id: &str) {
        self.tasks.stop(Kind::Answer, id);
    }
}

#[cfg(test)]
#[path = "writing_tests.rs"]
mod tests;
