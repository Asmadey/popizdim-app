//! The app's side of the live transcript: runs the process of `live`, keeps
//! its lines in the draft file and starts it again when it breaks.

use super::live::{Config, Update, WORKER_FLAG};
use super::question::SharedQuestions;
use super::speakers::worker_exe;
use super::tracks::{Track, MIC, SAMPLE_RATE, SYSTEM};
use super::types::{MeetingLine, MeetingLiveState};
use super::working::Working;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Breaks in one recording after which the feed gives up.
const MAX_RESTARTS: u32 = 3;
/// The model may be downloaded while the meeting is recorded.
const LOOK_FOR_MODEL: Duration = Duration::from_secs(3);

/// Files of the models. Without GigaAM there is no live feed.
#[derive(Clone, Debug)]
pub struct LiveModels {
    pub gigaam: PathBuf,
    pub vad: PathBuf,
    pub speakers: Option<PathBuf>,
}

/// Where the feed stands, apart from the lines in the draft file.
#[derive(Clone, Debug)]
pub struct Shown {
    pub state: MeetingLiveState,
    pub draft: Option<MeetingLine>,
}

struct Shared {
    work: Working,
    /// Length of the meeting before this recording.
    base_ms: u32,
    /// What was said to the app and is not a part of the meeting.
    questions: SharedQuestions,
    shown: Mutex<Shown>,
    /// `None` between two processes.
    child: Mutex<Option<Child>>,
    stopped: Mutex<bool>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct LiveFeed {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LiveFeed {
    /// Follows the recording in `work`. `models` is asked until there are
    /// some. `on_change` gets new and corrected lines.
    pub fn start(
        work: Working,
        base_ms: u32,
        first_speaker: u32,
        questions: SharedQuestions,
        models: impl Fn() -> Option<LiveModels> + Send + 'static,
        on_change: impl Fn(Vec<MeetingLine>, Shown) + Send + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            work,
            base_ms,
            questions,
            shown: Mutex::new(Shown {
                state: MeetingLiveState::Loading,
                draft: None,
            }),
            child: Mutex::new(None),
            stopped: Mutex::new(false),
        });
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("meeting-live".into())
            .spawn(move || worker.run(first_speaker, &models, &on_change))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn shown(&self) -> Shown {
        lock(&self.shared.shown).clone()
    }

    #[cfg(test)]
    pub fn break_process(&self) {
        if let Some(child) = lock(&self.shared.child).as_mut() {
            let _ = child.kill();
        }
    }

    /// Ends the feed. The phrase in the middle of which the recording ended
    /// becomes a line.
    pub fn stop(mut self) {
        self.end();
        if let Some(draft) = lock(&self.shared.shown).draft.take() {
            // A question may have begun after it was recognized.
            if !self.shared.questions.get().hide(&draft) {
                self.shared.save(&[draft]);
            }
        }
    }

    fn end(&mut self) {
        *lock(&self.shared.stopped) = true;
        if let Some(child) = lock(&self.shared.child).as_mut() {
            let _ = child.kill();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for LiveFeed {
    fn drop(&mut self) {
        self.end();
    }
}

impl Shared {
    fn is_stopped(&self) -> bool {
        *lock(&self.stopped)
    }

    fn save(&self, lines: &[MeetingLine]) {
        if lines.is_empty() {
            return;
        }
        if let Err(e) = self.work.append_live(lines) {
            log::warn!("The draft of a meeting is not saved: {e}");
        }
    }

    fn show(
        &self,
        state: MeetingLiveState,
        lines: Vec<MeetingLine>,
        draft: Option<MeetingLine>,
        on_change: &dyn Fn(Vec<MeetingLine>, Shown),
    ) {
        let shown = Shown { state, draft };
        *lock(&self.shown) = shown.clone();
        on_change(lines, shown);
    }

    fn run(
        &self,
        mut first_speaker: u32,
        models: &dyn Fn() -> Option<LiveModels>,
        on_change: &dyn Fn(Vec<MeetingLine>, Shown),
    ) {
        let mut from = 0;
        let mut restarts = 0;
        while !self.is_stopped() {
            let Some(found) = models() else {
                self.show(MeetingLiveState::NoModel, Vec::new(), None, on_change);
                self.pause(LOOK_FOR_MODEL);
                from = self.recorded();
                continue;
            };
            self.show(MeetingLiveState::Loading, Vec::new(), None, on_change);
            let config = Config {
                dir: self.work.recording(),
                gigaam: found.gigaam,
                vad: found.vad,
                speakers: found.speakers,
                from,
                first_speaker,
            };
            let error = self.follow(&config, &mut first_speaker, on_change);
            if self.is_stopped() {
                return;
            }
            log::warn!("The live transcript broke off: {error}");
            restarts += 1;
            if restarts > MAX_RESTARTS {
                self.show(MeetingLiveState::Failed, Vec::new(), None, on_change);
                return;
            }
            self.pause(Duration::from_secs(1));
            from = self.recorded();
        }
    }

    fn pause(&self, time: Duration) {
        let started = Instant::now();
        while started.elapsed() < time && !self.is_stopped() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Length of the recording so far, in samples.
    fn recorded(&self) -> usize {
        let len = |name| Track::open(&self.work.recording().join(name)).map_or(0, |t| t.len());
        len(MIC).max(len(SYSTEM))
    }

    /// Runs one process until it ends and says why it did.
    fn follow(
        &self,
        config: &Config,
        first_speaker: &mut u32,
        on_change: &dyn Fn(Vec<MeetingLine>, Shown),
    ) -> String {
        let out = match self.spawn(config) {
            Ok(Some(out)) => out,
            Ok(None) => return "stopped".to_string(),
            Err(e) => return e.to_string(),
        };
        let mut error = "the process ended".to_string();
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            let Ok(update) = serde_json::from_str::<Update>(&line) else {
                continue;
            };
            if let Some(reason) = update.error {
                error = reason;
                break;
            }
            if self.is_stopped() {
                break;
            }
            let is_said = |line: &MeetingLine| !self.questions.get().hide(line);
            let mut lines: Vec<MeetingLine> =
                update.lines.into_iter().map(|l| self.moved(l)).collect();
            lines.retain(is_said);
            for number in lines.iter().filter_map(|l| l.speaker.parse::<u32>().ok()) {
                *first_speaker = (*first_speaker).max(number + 1);
            }
            self.save(&lines);
            let draft = update.draft.map(|l| self.moved(l)).filter(is_said);
            self.show(MeetingLiveState::Ok, lines, draft, on_change);
        }
        if let Some(mut child) = lock(&self.child).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        error
    }

    /// From the time of this recording to the time of the meeting.
    fn moved(&self, mut line: MeetingLine) -> MeetingLine {
        line.start_ms = line.start_ms.saturating_add(self.base_ms);
        line.end_ms = line.end_ms.saturating_add(self.base_ms);
        line
    }

    fn spawn(&self, config: &Config) -> std::io::Result<Option<std::process::ChildStdout>> {
        let mut command = Command::new(worker_exe()?);
        command
            .arg(WORKER_FLAG)
            .arg(serde_json::to_string(config).map_err(std::io::Error::other)?)
            // Held open: the process ends when it closes, also with the app.
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut current = lock(&self.child);
        if self.is_stopped() {
            return Ok(None);
        }
        let mut child = command.spawn()?;
        let out = child.stdout.take();
        *current = Some(child);
        Ok(out)
    }
}

/// Loudness of the recording at `at`, 0 to 1: the louder of the two tracks.
pub fn level(recording: &Path, at: Duration) -> f32 {
    /// A little behind, because the tracks are written every 100 ms.
    const DELAY: usize = SAMPLE_RATE * 15 / 100;
    const WINDOW: usize = SAMPLE_RATE / 15;
    let tracks: Vec<Track> = [MIC, SYSTEM]
        .iter()
        .filter_map(|name| Track::open(&recording.join(name)).ok())
        .collect();
    // The clock may run a little before the tracks.
    let written = tracks.iter().map(Track::len).max().unwrap_or(0);
    let end = ((at.as_secs_f64() * SAMPLE_RATE as f64) as usize)
        .saturating_sub(DELAY)
        .min(written);
    let range = end.saturating_sub(WINDOW)..end;
    tracks
        .iter()
        .filter_map(|track| track.read(range.clone()).ok())
        .map(|samples| loudness(crate::cloud::audio::rms(&samples)))
        .fold(0.0, f32::max)
}

/// -50 dB, a quiet room, is 0; -14 dB, loud speech, is 1.
fn loudness(rms: f32) -> f32 {
    ((20.0 * rms.max(1e-6).log10() + 50.0) / 36.0).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_is_that_of_the_louder_track() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, level: f32| {
            let samples: Vec<f32> = (0..SAMPLE_RATE)
                .map(|i| if i % 2 == 0 { level } else { -level })
                .collect();
            std::fs::write(
                dir.path().join(name),
                crate::cloud::audio::pcm16_le(&samples),
            )
            .unwrap();
        };
        assert_eq!(level(dir.path(), Duration::from_secs(1)), 0.0);
        write(MIC, 0.001);
        write(SYSTEM, 0.3);
        assert!(level(dir.path(), Duration::from_secs(1)) > 0.95);
        // A clock that is ahead gets the last sound; before the start there is
        // none.
        assert!(level(dir.path(), Duration::from_secs(9)) > 0.95);
        assert_eq!(level(dir.path(), Duration::ZERO), 0.0);
        write(SYSTEM, 0.0);
        assert_eq!(level(dir.path(), Duration::from_secs(1)), 0.0);
    }

    #[test]
    fn without_a_model_the_feed_waits_and_ends_at_once() {
        let root = tempfile::tempdir().unwrap();
        let work = Working::new(root.path(), "a");
        std::fs::create_dir_all(work.recording()).unwrap();
        let feed = LiveFeed::start(work, 0, 1, Default::default(), || None, |_, _| {}).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(feed.shown().state, MeetingLiveState::NoModel);
        let started = Instant::now();
        feed.stop();
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
