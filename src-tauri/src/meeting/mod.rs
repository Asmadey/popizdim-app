//! Meeting recording: records the microphone and the Mac's sound, shows what
//! is said, turns it into one transcript and, if the user wants, uploads it.
//!
//! Plan: docs/plans/meeting-recording.md.
//!
//! - `state`: what is going on and what the window under the tray icon shows,
//!   without I/O.
//! - `store`: the meetings on disk, each in a folder of the user's.
//! - `working`: raw tracks and drafts in the app's own folder.
//! - `processing`, `pipeline`, `tracks`, `transcript`, `labels`, `speakers`:
//!   raw tracks → lines of the transcript.
//! - `live` (a process of its own), `feed`: the transcript while recording.
//! - `prompt`, `summary`, `writing`: notes and answers of the language model;
//!   `question`: questions that are spoken.
//! - `calls`: offers to record when a call begins.
//! - `legacy`: what earlier versions left to do.
//! - `categories`, `cabinet`, `google`, `uploads`: the services.
//! - [`MeetingManager`] connects them with the recorder, the tray, the windows
//!   and the settings; `library` is its part for meetings that are over.

mod cabinet;
mod calls;
mod categories;
pub mod commands;
mod feed;
mod files;
mod google;
mod ids;
mod labels;
mod legacy;
mod library;
mod live;
#[cfg(test)]
mod mock_http;
mod notes;
mod pipeline;
pub mod popup;
mod power;
mod processing;
mod prompt;
pub mod question;
pub mod quit;
mod report;
pub mod speakers;
mod state;
mod store;
pub mod strings;
mod summary;
mod tracks;
mod transcript;
pub mod types;
mod uploads;
pub mod window;
mod working;
mod writing;

#[cfg(test)]
pub(crate) mod e2e;

pub use live::{is_worker_invocation as is_live_worker, run_worker_process as run_live_worker};
pub use state::Dot;

use crate::cloud::CloudProvider;
use crate::file_transcription::{self, turns::SpeakerSegment};
use crate::managers::audio::AudioRecordingManager;
use crate::managers::model::ModelManager;
use crate::managers::transcription::TranscriptionManager;
use crate::settings::{self, AppSettings};
use categories::Categories;
use chrono::{DateTime, FixedOffset, Local};
use feed::{LiveFeed, LiveModels, Shown};
use legacy::Legacy;
use meeting_capture::{Config, Event as CaptureEvent, MicChoice, Recorder};
use pipeline::Speech;
use question::SharedQuestions;
use serde::{Deserialize, Serialize};
use state::{Finished, Machine, Meeting, Next};
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};
use store::{Store, StoreError, Stored, Trash};
use strings::Lang;
use tauri::{AppHandle, Manager};
use tauri_plugin_opener::OpenerExt;
use tauri_specta::Event;
use tracks::Track;
use types::{
    MeetingLevel, MeetingLine, MeetingLive, MeetingPopupKind, MeetingResumed, MeetingStatus,
    MeetingsChanged, UploadTarget,
};
use uploads::Retries;
use working::Working;
use writing::{Tasks, Written};

/// Shorter recordings are a slip of the finger.
const MIN_DURATION: Duration = Duration::from_secs(1);
/// Interrupted attempts (the app crashed) before a recording is left alone.
const MAX_ATTEMPTS: u32 = 3;
/// The default folder for meetings, inside Downloads.
const DEFAULT_FOLDER: &str = "Встречи";
/// Meetings the tray offers.
const RECENT: usize = 5;

/// `job.json`: there is sound to process, and what has to survive a crash.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct JobFile {
    id: String,
    started_at: DateTime<FixedOffset>,
    /// The answer about the cloud, if given.
    #[serde(default)]
    answer: Option<bool>,
    /// Attempts that did not come to an end.
    #[serde(default)]
    attempts: u32,
}

struct ActiveRecording {
    id: String,
    recorder: Recorder,
    feed: Option<LiveFeed>,
    /// There was unprocessed sound before this recording.
    had_job: bool,
    _awake: Option<power::Awake>,
}

/// The recording that runs, for whoever asks about it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Running {
    id: String,
    started_at: DateTime<FixedOffset>,
    /// Length of the meeting before this recording.
    base_ms: u32,
}

impl Running {
    fn recorded(&self) -> Duration {
        Local::now()
            .signed_duration_since(self.started_at)
            .to_std()
            .unwrap_or_default()
    }

    fn elapsed_ms(&self) -> u32 {
        u32::try_from(self.recorded().as_millis())
            .unwrap_or(u32::MAX)
            .saturating_add(self.base_ms)
    }
}

/// Wakes a worker thread.
#[derive(Default)]
struct Bell {
    rung: Mutex<bool>,
    condvar: Condvar,
}

impl Bell {
    fn ring(&self) {
        *self.rung.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.condvar.notify_all();
    }

    /// Returns when the bell rings or after `limit`.
    fn wait(&self, limit: Duration) {
        let rung = self.rung.lock().unwrap_or_else(|e| e.into_inner());
        let (mut rung, _) = self
            .condvar
            .wait_timeout_while(rung, limit, |rung| !*rung)
            .unwrap_or_else(|e| e.into_inner());
        *rung = false;
    }
}

pub struct MeetingManager {
    app: AppHandle,
    root: PathBuf,
    store: Store,
    categories: Categories,
    retries: Retries,
    machine: Mutex<Machine>,
    recording: Mutex<Option<ActiveRecording>>,
    /// Held through a start, a stop and the recovery at launch, so that none
    /// of them sees another one half done.
    control: Mutex<()>,
    running: Mutex<Option<Running>>,
    /// When the live transcript was last sent to the window.
    live_sent: Mutex<Instant>,
    /// Questions spoken during the recording that runs.
    questions: SharedQuestions,
    /// Notes and answers that are being written.
    tasks: Arc<Tasks>,
    legacy: Legacy,
    /// The meeting in the meeting window.
    in_window: Mutex<Option<String>>,
    /// The categories have to be exchanged with the cabinet.
    categories_due: AtomicBool,
    jobs_bell: Bell,
    uploads_bell: Bell,
    /// Rings when an app begins or ends to use sound, and for the settings.
    calls_bell: Arc<Bell>,
    /// Serializes changes of `job.json` files.
    job_files: Mutex<()>,
    /// Keeps published states in order.
    publishing: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Raw recordings and lists of meetings; nothing here is meant for the user.
fn root_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(crate::portable::app_data_dir(app)
        .map_err(|e| e.to_string())?
        .join("meetings"))
}

/// Starts the feature: background workers and whatever the last run left.
pub fn init(app: &AppHandle) {
    let root = match root_dir(app) {
        Ok(root) => root,
        Err(e) => {
            log::error!("Meetings are not available: {e}");
            return;
        }
    };
    if !meeting_capture::supported() {
        return;
    }
    if let Err(e) = std::fs::create_dir_all(&root) {
        log::error!("Meetings are not available: {e}");
        return;
    }
    let settings = settings::get_settings(app);
    let manager = Arc::new(MeetingManager {
        app: app.clone(),
        store: Store::open(
            root.join("index.json"),
            meeting_roots(app, &settings),
            Box::new(Trash),
        ),
        categories: Categories::open(root.join("categories.json")),
        retries: Retries::default(),
        machine: Mutex::new(Machine::default()),
        recording: Mutex::new(None),
        control: Mutex::new(()),
        running: Mutex::new(None),
        live_sent: Mutex::new(Instant::now()),
        questions: SharedQuestions::default(),
        tasks: Arc::default(),
        legacy: Legacy::open(&root),
        in_window: Mutex::new(None),
        categories_due: AtomicBool::new(true),
        jobs_bell: Bell::default(),
        uploads_bell: Bell::default(),
        calls_bell: Arc::default(),
        job_files: Mutex::new(()),
        publishing: Mutex::new(()),
        root,
    });
    app.manage(Arc::clone(&manager));
    quit::guard_termination(app);

    let worker = Arc::clone(&manager);
    spawn("meeting-jobs", move || {
        worker.recover();
        worker.changed(None);
        loop {
            // Bound first: a `while let` would hold the lock in the body.
            let job = lock(&worker.machine).next_job();
            match job {
                Some(meeting) => worker.process(meeting),
                None => worker.jobs_bell.wait(Duration::from_secs(3600)),
            }
        }
    });
    let caller = Arc::clone(&manager);
    spawn("meeting-calls", move || caller.watch_calls());
    spawn("meeting-uploads", move || {
        const HOUR: Duration = Duration::from_secs(3600);
        let mut hourly: Option<Instant> = None;
        let mut cleaned: Option<Instant> = None;
        loop {
            let settings = manager.settings();
            // Earlier versions kept this promise also while the section is
            // off; the files are known by their paths.
            if cleaned.is_none_or(|at| at.elapsed() > HOUR) {
                cleaned = Some(Instant::now());
                let keep = settings.meeting_audio_retention.days();
                manager.legacy.delete_old_audio(keep, SystemTime::now());
            }
            // Off means that nothing is looked for in the user's folders.
            if settings.meeting_enabled {
                if hourly.is_none_or(|at| at.elapsed() > HOUR) {
                    hourly = Some(Instant::now());
                    manager.delete_old_audio();
                    manager.settle_places();
                    manager.categories_due.store(true, Ordering::SeqCst);
                }
                manager.sync_categories_if_due();
                manager.upload_all();
                manager.upload_legacy();
            }
            manager.uploads_bell.wait(Duration::from_secs(30));
        }
    });
}

/// Folders where a new meeting can be put: the chosen one, the default one,
/// and one that always works, because a recording must not be lost to a drive
/// that is not connected.
fn meeting_roots(app: &AppHandle, settings: &AppSettings) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = &settings.meeting_transcripts_dir {
        // `~/Downloads` as the settings page may store it.
        match (dir.strip_prefix("~/"), app.path().home_dir()) {
            (Some(rest), Ok(home)) => roots.push(home.join(rest)),
            _ => roots.push(PathBuf::from(dir)),
        }
    }
    if let Ok(downloads) = app.path().download_dir() {
        roots.push(downloads.join(DEFAULT_FOLDER));
    }
    if let Ok(data) = crate::portable::app_data_dir(app) {
        roots.push(data.join(DEFAULT_FOLDER));
    }
    roots
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(work) {
        log::error!("Could not start the thread {name}: {e}");
    }
}

/// Starts or stops the recording: the tray item and the shortcut. Problems are
/// shown in the window under the tray icon.
pub fn toggle(app: &AppHandle) {
    let Some(manager) = app
        .try_state::<Arc<MeetingManager>>()
        .map(|m| Arc::clone(&m))
    else {
        return;
    };
    spawn("meeting-toggle", move || {
        if manager.is_recording() {
            if let Err(e) = manager.stop() {
                log::error!("Meeting not stopped: {e}");
            }
        } else {
            manager.start_or_tell();
        }
    });
}

/// The tray's "Show Meeting Window".
pub fn show_running(app: &AppHandle) {
    in_background(app, |manager| manager.show_running());
}

/// A meeting chosen in the tray.
pub fn show_meeting(app: &AppHandle, id: &str) {
    let id = id.to_string();
    in_background(app, move |manager| {
        if let Err(e) = manager.open_window(&id) {
            log::warn!("Meeting not shown: {e}");
            manager.changed(None);
        }
    });
}

/// Menu clicks come on the main thread, which must not wait for the disk.
fn in_background(app: &AppHandle, work: impl FnOnce(Arc<MeetingManager>) + Send + 'static) {
    if let Some(manager) = app.try_state::<Arc<MeetingManager>>() {
        let manager = Arc::clone(&manager);
        spawn("meeting-menu", move || work(manager));
    }
}

/// Whatever listens to a spoken question gives the microphone back.
pub fn cancel_question(app: &AppHandle) {
    if question::is_listening() {
        in_background(app, |manager| manager.cancel_question());
    }
}

/// The tray's "Upload Last Meeting".
pub fn upload_last(app: &AppHandle) {
    in_background(app, |manager| {
        if let Err(e) = manager.upload_last() {
            log::warn!("Last meeting not uploaded: {e}");
        }
    });
}

impl MeetingManager {
    fn settings(&self) -> AppSettings {
        settings::get_settings(&self.app)
    }

    fn lang(&self) -> Lang {
        Lang::of(&self.settings().app_language)
    }

    pub fn is_recording(&self) -> bool {
        lock(&self.machine).is_recording()
    }

    fn running(&self) -> Option<Running> {
        lock(&self.running).clone()
    }

    fn elapsed_secs(&self) -> u32 {
        self.running().map_or(0, |r| r.elapsed_ms() / 1000)
    }

    pub fn status(&self) -> MeetingStatus {
        let elapsed = self.elapsed_secs();
        lock(&self.machine).status(elapsed)
    }

    fn working(&self, id: &str) -> Working {
        Working::new(&self.root, id)
    }

    /// Clouds a meeting can go to with the current settings.
    fn connected(&self, settings: &AppSettings) -> Vec<UploadTarget> {
        let mut targets = Vec::new();
        if cabinet::is_connected(settings) {
            targets.push(UploadTarget::Cabinet);
        }
        if google::is_connected(&self.app) {
            targets.push(UploadTarget::Google);
        }
        targets
    }

    /// Brings the page, the window and the tray in line with the state.
    fn publish(&self) {
        let _in_order = lock(&self.publishing);
        let elapsed = self.elapsed_secs();
        let settings = self.settings();
        let (status, dot, processing) = {
            let machine = lock(&self.machine);
            (machine.status(elapsed), machine.dot(), machine.is_working())
        };
        let recording = status.phase == types::MeetingPhase::Recording;
        let (recent, can_upload_last) = if settings.meeting_enabled {
            let lang = Lang::of(&settings.app_language);
            let newest = self.store.all();
            let recent = newest
                .iter()
                .take(RECENT)
                .map(|doc| (doc.id.clone(), doc.shown_title(lang)))
                .collect();
            (recent, self.newest_to_upload(&newest, &settings).is_some())
        } else {
            (Vec::new(), false)
        };
        crate::tray::set_meeting(
            &self.app,
            crate::tray::TrayMeeting {
                enabled: settings.meeting_enabled,
                recording,
                processing,
                can_upload_last,
                recent,
                dot,
                minutes: recording.then_some(elapsed / 60),
            },
        );
        popup::set_visible(&self.app, status.popup.is_some());
        if let Err(e) = status.emit(&self.app) {
            log::warn!("Meeting status not sent: {e}");
        }
    }

    /// Tells the pages to read a meeting (or everything) again.
    fn changed(&self, id: Option<&str>) {
        let event = MeetingsChanged {
            id: id.map(str::to_string),
        };
        if let Err(e) = event.emit(&self.app) {
            log::warn!("A change of a meeting not sent: {e}");
        }
        self.publish();
    }

    /// Something that may have been in the way of an upload was changed.
    pub fn refresh_tray(&self) {
        self.retries.retry_all();
        self.categories_due.store(true, Ordering::SeqCst);
        self.uploads_bell.ring();
        self.changed(None);
    }

    pub fn settings_changed(&self) {
        let settings = self.settings();
        if !settings.meeting_enabled && self.is_recording() {
            if let Err(e) = self.stop() {
                log::error!("Meeting not stopped: {e}");
            }
        }
        self.store.set_roots(meeting_roots(&self.app, &settings));
        crate::shortcut::sync_meeting_shortcut(&self.app);
        self.calls_bell.ring();
        self.refresh_tray();
    }

    // ---- recording ------------------------------------------------------

    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        self.begin(None)
    }

    /// [`Self::start`]; the window under the tray icon says why it failed.
    fn start_or_tell(self: &Arc<Self>) {
        if let Err(e) = self.start() {
            let title = self.lang().not_started().to_string();
            lock(&self.machine).problem(title, e);
            self.publish();
        }
    }

    /// Goes on with a meeting: the same folder and the same text.
    pub fn resume(self: &Arc<Self>, id: &str) -> Result<(), String> {
        self.begin(Some(id))
    }

    fn begin(self: &Arc<Self>, earlier: Option<&str>) -> Result<(), String> {
        let settings = self.settings();
        let lang = Lang::of(&settings.app_language);
        let text = |e: StoreError| e.text(lang);
        if !settings.meeting_enabled {
            return Err(lang.turned_off().to_string());
        }
        if !meeting_capture::supported() {
            return Err(lang.unsupported().to_string());
        }
        let _control = lock(&self.control);
        let mut active = lock(&self.recording);
        if active.is_some() {
            return Err(lang.already_recording().to_string());
        }
        let now = Local::now().fixed_offset();
        let doc = match earlier {
            None => self
                .store
                .create(Stored::new(ids::uuid()?, now))
                .map_err(text)?,
            Some(id) => self.store.get(id).map_err(text)?,
        };
        let id = doc.id.clone();
        let work = self.working(&id);
        let had_job = work.dir().join(working::JOB).exists();
        let title = doc.shown_title(lang);

        *self.questions.get() = doc.questions.clone();
        if question::is_listening() {
            self.questions.get().begin(doc.duration_ms);
        }
        // Before the recorder starts, so that a source missing from the
        // beginning is noticed.
        *lock(&self.running) = Some(Running {
            id: id.clone(),
            started_at: now,
            base_ms: doc.duration_ms,
        });
        {
            let mut machine = lock(&self.machine);
            machine.withdraw(&id);
            machine.recording_started();
        }
        let started = self.start_recorder(&settings, &doc, &work, title, now);
        let recorder = match started {
            Ok(recorder) => recorder,
            Err(e) => {
                *lock(&self.running) = None;
                lock(&self.machine).recording_dropped();
                self.undo_recording(&id, had_job);
                drop(active);
                self.changed(None);
                return Err(e);
            }
        };
        // From now on in step with the tracks.
        if let Some(running) = lock(&self.running).as_mut() {
            running.started_at = Local::now().fixed_offset() - recorder.elapsed();
        }
        let feed = self
            .start_feed(&doc, &work)
            .map_err(|e| log::error!("No live transcript: {e}"))
            .ok();
        *active = Some(ActiveRecording {
            id: id.clone(),
            recorder,
            feed,
            had_job,
            _awake: power::Awake::new("Popizdim is recording a meeting"),
        });
        drop(active);
        log::info!("Meeting recording started");
        self.show_window(&id);
        self.changed(Some(&id));
        self.tick();
        Ok(())
    }

    fn start_recorder(
        self: &Arc<Self>,
        settings: &AppSettings,
        doc: &Stored,
        work: &Working,
        title: String,
        now: DateTime<FixedOffset>,
    ) -> Result<Recorder, String> {
        let text = |e: std::io::Error| e.to_string();
        std::fs::create_dir_all(work.dir()).map_err(text)?;
        let job = JobFile {
            id: doc.id.clone(),
            started_at: doc.started_at,
            answer: None,
            attempts: 0,
        };
        files::save_json(&work.dir().join(working::JOB), &job).map_err(text)?;
        if doc.duration_ms > 0 {
            let has_sound = work.has_sound();
            let mark = MeetingResumed {
                at_ms: doc.duration_ms,
                at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            };
            self.store
                .update(&doc.id, |d| {
                    d.resumed.push(mark);
                    d.error = None;
                    if !has_sound {
                        // The old text stays; only the new part is processed.
                        d.sound_from_ms = d.duration_ms;
                    }
                    false
                })
                .map_err(|e| e.text(self.lang()))?;
        }
        let events = Arc::downgrade(self);
        Recorder::start(
            Config {
                dir: work.recording(),
                mic: match &settings.meeting_microphone {
                    Some(name) => MicChoice::Named(name.clone()),
                    None => MicChoice::FollowSystem,
                },
            },
            move |event| {
                if let Some(manager) = events.upgrade() {
                    manager.on_capture_event(event, &title);
                }
            },
        )
        .map_err(|e| e.to_string())
    }

    fn start_feed(self: &Arc<Self>, doc: &Stored, work: &Working) -> std::io::Result<LiveFeed> {
        let drafts = work.live_lines();
        let first_speaker = doc
            .highest_speaker()
            .max(labels::highest(drafts.iter().map(|l| l.speaker.as_str())))
            + 1;
        let (models, changes) = (self.app.clone(), Arc::downgrade(self));
        LiveFeed::start(
            work.clone(),
            doc.duration_ms,
            first_speaker,
            self.questions.clone(),
            move || live_models(&models),
            move |lines, shown| {
                if let Some(manager) = changes.upgrade() {
                    manager.send_live(lines, shown);
                }
            },
        )
    }

    /// Sends the live transcript, unless nobody looks at it: every event costs
    /// the page memory, also in a hidden window.
    fn send_live(&self, lines: Vec<MeetingLine>, shown: Shown) {
        let Some(running) = self.running().filter(|_| window::is_open()) else {
            return;
        };
        *lock(&self.live_sent) = Instant::now();
        let event = MeetingLive {
            elapsed_ms: running.elapsed_ms(),
            id: running.id,
            lines,
            draft: shown.draft,
            state: shown.state,
        };
        if let Err(e) = event.emit(&self.app) {
            log::warn!("Live transcript not sent: {e}");
        }
    }

    /// Keeps the time in the menu bar and in the window current while
    /// recording, and the loudness in the window.
    fn tick(self: &Arc<Self>) {
        const FRAME: Duration = Duration::from_millis(66);
        let manager = Arc::clone(self);
        let running = self.running();
        spawn("meeting-clock", move || {
            let Some(running) = running else {
                return;
            };
            let recording = manager.working(&running.id).recording();
            let mut shown = running.elapsed_ms() / 60_000;
            loop {
                let open = window::is_open();
                std::thread::sleep(if open { FRAME } else { FRAME * 5 });
                if manager.running().as_ref() != Some(&running) {
                    return;
                }
                let minutes = running.elapsed_ms() / 60_000;
                if minutes != shown {
                    shown = minutes;
                    manager.publish();
                }
                if !open {
                    continue;
                }
                let level = MeetingLevel {
                    level: feed::level(&recording, running.recorded()),
                };
                let _ = level.emit(&manager.app);
                if lock(&manager.live_sent).elapsed() >= Duration::from_secs(1) {
                    // A stop in progress holds the lock; the time can wait.
                    let shown = manager.recording.try_lock().ok().and_then(|active| {
                        active
                            .as_ref()
                            .and_then(|a| a.feed.as_ref().map(LiveFeed::shown))
                    });
                    if let Some(shown) = shown {
                        manager.send_live(Vec::new(), shown);
                    }
                }
            }
        });
    }

    /// Called on the recorder's threads, which must not wait for a stop.
    fn on_capture_event(self: &Arc<Self>, event: CaptureEvent, title: &str) {
        match event {
            CaptureEvent::Lost { source, reason } => {
                log::warn!("Meeting: {source:?} lost: {reason}");
                lock(&self.machine).source_lost(source.into(), title, reason);
            }
            CaptureEvent::Restored(source) => {
                log::info!("Meeting: {source:?} is back");
                return;
            }
            CaptureEvent::Fatal(reason) => {
                log::error!("Meeting recording ended: {reason}");
                let manager = Arc::clone(self);
                spawn("meeting-fatal", move || {
                    if let Err(e) = manager.stop() {
                        log::error!("Meeting not stopped: {e}");
                    }
                    let title = manager.lang().interrupted().to_string();
                    lock(&manager.machine).problem(title, reason);
                    manager.publish();
                });
                return;
            }
        }
        let manager = Arc::clone(self);
        spawn("meeting-event", move || manager.publish());
    }

    /// Ends the recording and leaves it on disk for later. Returns the meeting,
    /// how long this recording was and whether older sound waits as well.
    fn finish_recording(&self) -> Option<(String, Result<Duration, String>, bool)> {
        let active = lock(&self.recording).take()?;
        // First, so that it does not read tracks that move.
        if let Some(feed) = active.feed {
            feed.stop();
        }
        if let Err(e) = active.recorder.stop() {
            log::error!("The recorder did not stop cleanly: {e}");
        }
        let length = self.close_part(&active.id);
        *lock(&self.running) = None;
        Some((active.id, length, active.had_job))
    }

    /// Adds the recording that ended, or that a crash ended, to its meeting.
    fn close_part(&self, id: &str) -> Result<Duration, String> {
        let work = self.working(id);
        work.close_recording().map_err(|e| e.to_string())?;
        let length = work.last_part().ok_or("the recording can't be read")?;
        if length < MIN_DURATION {
            work.drop_last_part();
            return Ok(length);
        }
        let ms = u32::try_from(length.as_millis()).unwrap_or(u32::MAX);
        self.store
            .update(id, |doc| {
                doc.duration_ms = doc.duration_ms.saturating_add(ms);
                // One that was still being spoken.
                doc.questions.end(doc.duration_ms);
                false
            })
            .map_err(|e| e.text(self.lang()))?;
        Ok(length)
    }

    /// Nothing was recorded: takes back what the start of it did.
    fn undo_recording(&self, id: &str, had_job: bool) {
        let work = self.working(id);
        work.drop_recording();
        let kept = self.store.update(id, |doc| {
            if doc
                .resumed
                .last()
                .is_some_and(|mark| mark.at_ms >= doc.duration_ms)
            {
                doc.resumed.pop();
            }
            doc.questions.cut(doc.duration_ms);
            false
        });
        if !had_job {
            self.remove_job(id);
        }
        let is_blank = kept.is_ok_and(|doc| {
            doc.duration_ms == 0
                && doc.title.is_empty()
                && doc.notes.is_empty()
                && doc.chat.is_empty()
        });
        if is_blank && !work.has_sound() {
            self.store.discard(id);
            work.delete_all();
        }
    }

    pub fn stop(&self) -> Result<(), String> {
        let _control = lock(&self.control);
        let lang = self.lang();
        let Some((id, length, had_job)) = self.finish_recording() else {
            return Err(lang.not_recording().to_string());
        };
        let result = match length {
            Ok(length) if length < MIN_DURATION => {
                log::info!("Dropped an empty meeting recording");
                lock(&self.machine).recording_dropped();
                self.undo_recording(&id, had_job);
                // The sound before it may have waited for this one.
                if self.working(&id).dir().join(working::JOB).exists() && !self.is_active(&id) {
                    if let Ok(meeting) = self.meeting(&id, None) {
                        lock(&self.machine).enqueue(meeting, window::is_open());
                    }
                }
                Ok(())
            }
            Ok(length) => {
                log::info!("Meeting recorded: {length:.0?}");
                match self.meeting(&id, None) {
                    Ok(meeting) => {
                        lock(&self.machine).recording_stopped(meeting, window::is_open());
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        };
        if let Err(e) = &result {
            let mut machine = lock(&self.machine);
            machine.recording_dropped();
            machine.problem(lang.interrupted().to_string(), e.clone());
        }
        self.jobs_bell.ring();
        self.changed(None);
        result
    }

    /// Before the app quits: the next launch processes the recording.
    pub fn close_recording(&self) {
        let _control = lock(&self.control);
        self.finish_recording();
        lock(&self.machine).recording_dropped();
    }

    /// The meeting as the queue and the window under the tray icon need it.
    fn meeting(&self, id: &str, answer: Option<bool>) -> Result<Meeting, String> {
        let settings = self.settings();
        let lang = Lang::of(&settings.app_language);
        let doc = self.store.get(id).map_err(|e| e.text(lang))?;
        Ok(Meeting {
            id: doc.id.clone(),
            title: doc.shown_title(lang),
            duration_secs: doc.duration_secs(),
            targets: self.connected(&settings),
            answer,
            audio_goes_to_cloud: CloudProvider::from_model_id(&settings.selected_model).is_some(),
        })
    }

    /// Queues recordings that an earlier run did not finish.
    fn recover(&self) {
        let _control = lock(&self.control);
        // Deleted in an earlier run: nobody takes them back any more.
        for id in self.store.deleted_ids() {
            if ids::is_uuid(&id) {
                self.working(&id).delete_all();
            }
        }
        for job in unfinished_jobs(&self.root) {
            // The user may have started a recording already.
            if self.running().is_some_and(|r| r.id == job.id) {
                continue;
            }
            if let Err(e) = self.recover_job(&job) {
                log::error!("Could not go on with the meeting {}: {e}", job.id);
            }
        }
    }

    fn recover_job(&self, job: &JobFile) -> Result<(), String> {
        let work = self.working(&job.id);
        let lang = self.lang();
        let doc = match self.store.get(&job.id) {
            Ok(doc) => doc,
            // Its folder is gone, or an earlier version made the recording.
            Err(StoreError::NotFound) => self
                .store
                .create(Stored::new(job.id.clone(), job.started_at))
                .map_err(|e| e.text(lang))?,
            Err(e) => return Err(e.text(lang)),
        };
        if work.is_recording() && self.close_part(&job.id)? < MIN_DURATION {
            self.undo_recording(&job.id, work.has_sound());
        }
        if !work.has_sound() {
            self.remove_job(&job.id);
            return Ok(());
        }
        if job.attempts >= MAX_ATTEMPTS {
            log::error!("The recording {} was interrupted too often", job.id);
            if job.attempts == MAX_ATTEMPTS {
                self.update_job(&job.id, |job| job.attempts += 1);
                let reason = lang.crashed_often().to_string();
                self.set_error(&job.id, Some(reason.clone()));
                lock(&self.machine).problem(doc.shown_title(lang), reason);
            }
            return Ok(());
        }
        log::info!("Processing the interrupted meeting {}", job.id);
        let meeting = self.meeting(&job.id, job.answer)?;
        lock(&self.machine).enqueue(meeting, false);
        Ok(())
    }

    // ---- processing -----------------------------------------------------

    /// Changes `job.json`, unless the meeting is finished.
    fn update_job(&self, id: &str, change: impl FnOnce(&mut JobFile)) -> Option<JobFile> {
        let _one_at_a_time = lock(&self.job_files);
        let path = self.root.join(id).join(working::JOB);
        let mut job: JobFile = files::load_json(&path)?;
        change(&mut job);
        if let Err(e) = files::save_json(&path, &job) {
            log::error!("Could not save {}: {e}", path.display());
        }
        Some(job)
    }

    fn remove_job(&self, id: &str) {
        let _one_at_a_time = lock(&self.job_files);
        let _ = std::fs::remove_file(self.root.join(id).join(working::JOB));
    }

    fn set_error(&self, id: &str, error: Option<String>) {
        let saved = self.store.update(id, |doc| {
            doc.error = error;
            false
        });
        if let Err(e) = saved {
            log::warn!("The state of a meeting is not saved: {e:?}");
        }
    }

    fn process(&self, meeting: Meeting) {
        self.changed(Some(&meeting.id));
        let started = Instant::now();
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.make_files(&meeting)))
                .unwrap_or_else(|_| Err("internal error".to_string()));
        match outcome {
            Ok(finished) => {
                log::info!("Meeting processed in {:.1?}", started.elapsed());
                let next = lock(&self.machine).finished(&meeting.id, finished, window::is_open());
                self.follow(next);
            }
            Err(reason) => {
                log::error!("Meeting not processed: {reason}");
                // It failed by itself, so it may be tried at the next launch.
                self.update_job(&meeting.id, |job| job.attempts = 0);
                self.set_error(&meeting.id, Some(reason.clone()));
                lock(&self.machine).failed(&meeting.id, reason);
            }
        }
        self.changed(Some(&meeting.id));
    }

    /// Raw tracks → lines, notes, text file and audio.
    fn make_files(&self, meeting: &Meeting) -> Result<Finished, String> {
        let settings = self.settings();
        let lang = Lang::of(&settings.app_language);
        let text = |e: StoreError| e.text(lang);
        let id = &meeting.id;
        let work = self.working(id);
        self.update_job(id, |job| job.attempts += 1)
            .ok_or("the recording is gone")?;

        let mut speech = AppSpeech {
            app: &self.app,
            settings: &settings,
            speakers_failed: false,
        };
        {
            let _turn = file_transcription::wait_for_turn();
            let result = processing::transcribe(
                &self.store,
                &work,
                id,
                &mut speech,
                &settings.selected_model,
                lang,
            );
            self.app
                .state::<Arc<TranscriptionManager>>()
                .maybe_unload_immediately("a meeting");
            result?;
        }
        self.store
            .write_text(id, settings.meeting_format, lang)
            .map_err(text)?;
        self.changed(Some(id));

        let mut remarks = Vec::new();
        if speech.speakers_failed {
            remarks.push(lang.no_speakers());
        }
        if settings.meeting_summary_enabled
            && self.write_notes_now(&settings, id, lang)? == Written::No
        {
            remarks.push(lang.summary_missing());
        }
        // A recording that goes on meanwhile is processed together with this
        // one, from the raw tracks.
        let goes_on = || work.is_recording() || work.has_new_parts();
        if !goes_on() {
            match processing::keep_audio(&self.store, &work, id, lang) {
                Ok(()) => {
                    // Not while a recording starts or ends.
                    let _control = lock(&self.control);
                    if !goes_on() {
                        work.clean();
                    }
                }
                Err(e) => {
                    // The raw tracks stay; the next launch tries again.
                    log::error!("Meeting audio not saved: {e}");
                    remarks.push(lang.no_audio());
                }
            }
        }
        if let Err(e) = self.store.name_folder(id) {
            log::warn!("The folder of a meeting keeps its name: {e:?}");
        }
        let file = self
            .store
            .write_text(id, settings.meeting_format, lang)
            .map_err(text)?;
        self.delete_old_audio();
        Ok(Finished {
            title: self.store.get(id).map_err(text)?.shown_title(lang),
            file: file.to_string_lossy().into_owned(),
            detail: (!remarks.is_empty()).then(|| remarks.join(" ")),
        })
    }

    fn follow(&self, next: Next) {
        let Next::Upload(id) = next else {
            return;
        };
        let targets = lock(&self.machine).targets_of(&id);
        if self.want_upload(&id, &targets) {
            self.uploads_bell.ring();
        } else {
            lock(&self.machine).uploaded(&id, Ok(()));
        }
    }

    pub fn answer_upload(&self, upload: bool) {
        let answered = lock(&self.machine).answer(upload);
        self.after_answer(answered, upload);
    }

    fn after_answer(&self, answered: Option<(String, Next)>, upload: bool) {
        if let Some((id, next)) = answered {
            self.update_job(&id, |job| job.answer = Some(upload));
            self.follow(next);
            self.changed(Some(&id));
        } else {
            self.publish();
        }
    }

    pub fn dismiss_popup(&self) {
        let answered = lock(&self.machine).dismiss();
        self.after_answer(answered, false);
    }

    // ---- windows and files ----------------------------------------------

    /// Shows the meeting in its window.
    pub fn show_window(&self, id: &str) {
        *lock(&self.in_window) = Some(id.to_string());
        window::show(&self.app, id);
        lock(&self.machine).window_opened();
        self.publish();
    }

    /// [`Self::show_window`] for a meeting that may be gone.
    pub fn open_window(&self, id: &str) -> Result<(), String> {
        self.store.get(id).map_err(|e| e.text(self.lang()))?;
        self.show_window(id);
        Ok(())
    }

    pub fn show_running(&self) {
        if let Some(running) = self.running() {
            self.show_window(&running.id);
        }
    }

    pub fn window_meeting(&self) -> Option<String> {
        lock(&self.in_window).clone()
    }

    /// Opens the transcript on screen (or the newest one), or shows it in
    /// Finder.
    pub fn show_file(&self, reveal: bool) -> Result<(), String> {
        let (shown, kind) = {
            let machine = lock(&self.machine);
            let shown = machine.status(0).popup.and_then(|p| p.file);
            (shown, machine.shown_kind())
        };
        let newest = || {
            let doc = self
                .store
                .all()
                .into_iter()
                .find(|d| d.text_file.is_some())?;
            let folder = self.store.folder(&doc.id).ok()?;
            Some(folder.join(doc.text_file.as_ref()?))
        };
        let path = shown
            .map(PathBuf::from)
            .or_else(newest)
            .filter(|p| p.is_file())
            .ok_or_else(|| self.lang().no_file().to_string())?;
        let opener = self.app.opener();
        if reveal {
            opener.reveal_item_in_dir(&path)
        } else {
            opener.open_path(path.to_string_lossy(), None::<&str>)
        }
        .map_err(|e| e.to_string())?;
        if kind == Some(MeetingPopupKind::Done) {
            self.dismiss_popup();
        }
        Ok(())
    }
}

/// The models of the live transcript, which is always recognized on this Mac.
fn live_models(app: &AppHandle) -> Option<LiveModels> {
    let models = app.try_state::<Arc<ModelManager>>()?;
    let gigaam = models
        .get_available_models()
        .into_iter()
        .filter(|m| m.is_downloaded && settings::is_gigaam_v4(&m.id))
        .find_map(|m| models.get_model_path(&m.id).ok())?;
    let vad = app
        .path()
        .resolve(
            "resources/models/gigaam_vad.onnx",
            tauri::path::BaseDirectory::Resource,
        )
        .ok()?;
    let speakers = settings::get_settings(app)
        .meeting_diarization
        .then(|| speakers::ready_path(app))
        .flatten();
    Some(LiveModels {
        gigaam,
        vad,
        speakers,
    })
}

/// Meetings under `root` with sound to process, oldest first.
fn unfinished_jobs(root: &Path) -> Vec<JobFile> {
    let mut jobs: Vec<JobFile> = private_folders(root)
        .into_iter()
        .filter_map(|id| {
            let job: JobFile = files::load_json(&root.join(&id).join(working::JOB))?;
            (job.id == id).then_some(job)
        })
        .collect();
    jobs.sort_by_key(|job| job.started_at);
    jobs
}

/// Ids of the meetings that have a folder in the app's data.
fn private_folders(root: &Path) -> Vec<String> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| ids::is_uuid(name))
        .collect()
}

/// The app's own models.
struct AppSpeech<'a> {
    app: &'a AppHandle,
    settings: &'a AppSettings,
    speakers_failed: bool,
}

impl Speech for AppSpeech<'_> {
    fn find_speech(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, String> {
        file_transcription::find_phrases(self.app, self.settings, samples)
    }

    /// The user can unload or change the model, or cancel a dictation, while
    /// a meeting is transcribed, and a cloud model can lose its connection:
    /// a failed piece is tried again for about a minute.
    fn transcribe(&mut self, samples: Vec<f32>) -> Result<String, String> {
        let tm = Arc::clone(&self.app.state::<Arc<TranscriptionManager>>());
        let dictation = Arc::clone(&self.app.state::<Arc<AudioRecordingManager>>());
        const PAUSES: [u64; 5] = [0, 1, 4, 15, 40];
        let mut last_error = String::new();
        for pause in PAUSES {
            std::thread::sleep(Duration::from_secs(pause));
            // Dictation goes first: a piece sent now would end its live text.
            while dictation.is_recording() || tm.is_streaming() {
                std::thread::sleep(Duration::from_millis(200));
            }
            tm.initiate_model_load();
            match tm.transcribe_in_background(samples.clone()) {
                Ok(text) => return Ok(text),
                Err(e) => {
                    last_error = format!("{e:#}");
                    log::warn!("A piece of a meeting was not transcribed: {last_error}");
                }
            }
        }
        Err(last_error)
    }

    fn speakers(&mut self, system: &Track) -> Option<Vec<SpeakerSegment>> {
        if !self.settings.meeting_diarization {
            return None;
        }
        let model = speakers::ready_path(self.app)?;
        speakers::diarize_track(&model, system, &mut || ControlFlow::Continue(()))
            .map_err(|e| {
                log::error!("Speakers not told apart: {e:?}");
                self.speakers_failed = true;
            })
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_recordings_are_found_oldest_first() {
        let root = tempfile::tempdir().unwrap();
        let add = |folder: &str, id: &str, started_at: &str| {
            let dir = root.path().join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            // As earlier versions wrote it, at the least.
            let json = serde_json::json!({ "id": id, "title": "t", "started_at": started_at });
            files::save_json(&dir.join(working::JOB), &json).unwrap();
            std::fs::write(dir.join(tracks::MIC), [0u8; 64_000]).unwrap();
            std::fs::write(dir.join(tracks::SYSTEM), [0u8; 48_000]).unwrap();
            dir
        };
        let (old, new) = (ids::uuid().unwrap(), ids::uuid().unwrap());
        add(&new, &new, "2026-12-29T14:30:00+03:00");
        let dir = add(&old, &old, "2026-12-28T10:00:00+03:00");
        // Neither a stray folder nor a job that names another folder counts.
        add("notes", "notes", "2026-12-27T10:00:00+03:00");
        add(&ids::uuid().unwrap(), "../..", "2026-12-27T10:00:00+03:00");
        let found: Vec<String> = unfinished_jobs(root.path())
            .into_iter()
            .map(|j| j.id)
            .collect();
        assert_eq!(found, vec![old, new]);
        // Raw tracks of an earlier version, one cut off in the middle, are
        // taken as they are.
        let work = Working::new(root.path(), dir.file_name().unwrap().to_str().unwrap());
        assert!(work.has_sound());
        work.assemble(|_| unreachable!()).unwrap();
        assert_eq!(work.samples().unwrap(), 32_000);
    }

    #[test]
    fn the_bell_is_not_missed_when_rung_early() {
        let bell = Bell::default();
        bell.ring();
        let started = Instant::now();
        bell.wait(Duration::from_secs(30));
        assert!(started.elapsed() < Duration::from_secs(5));
        bell.wait(Duration::from_millis(10));
    }
}
