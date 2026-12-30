//! Questions about a meeting that are spoken instead of typed. They use the
//! microphone and the model of dictation, so one waits for the other. The
//! meeting that is recorded meanwhile hears the question too: its place is
//! remembered and what the microphone caught there is left out.

use super::strings::Lang;
use super::tracks::SAMPLE_RATE;
use super::types::{MeetingLine, MeetingQuestionLevel};
use super::{lock, MeetingManager};
use crate::audio_toolkit::VadPolicy;
use crate::managers::audio::AudioRecordingManager;
use crate::managers::model::ModelManager;
use crate::managers::transcription::TranscriptionManager;
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tauri_specta::Event;

/// Who holds the microphone, for [`AudioRecordingManager`].
const BINDING: &str = "meeting_question";
/// The last word still sounds when the button is pressed.
const TAIL_MS: u32 = 200;

/// Set while a question is being spoken: dictation must not start then.
static LISTENING: AtomicBool = AtomicBool::new(false);
/// Held while a question starts or ends, so that a cancel does not come in
/// between and leave the microphone on.
static CHANGING: Mutex<()> = Mutex::new(());

pub fn is_listening() -> bool {
    LISTENING.load(Ordering::SeqCst)
}

/// Takes the loudness of the microphone while a question is spoken; the
/// overlay of dictation has no use for it then.
pub fn take_level(app: &AppHandle, buckets: &[f32]) -> bool {
    const EVERY: Duration = Duration::from_millis(60);
    static SENT: Mutex<Option<Instant>> = Mutex::new(None);
    if !is_listening() {
        return false;
    }
    let mut sent = lock(&SENT);
    if sent.is_none_or(|at| at.elapsed() >= EVERY) {
        *sent = Some(Instant::now());
        // Twice the average, as the orb of dictation shows it.
        let average = buckets.iter().sum::<f32>() / buckets.len().max(1) as f32;
        let level = (average * 2.0).clamp(0.0, 1.0);
        let _ = MeetingQuestionLevel { level }.emit(app);
    }
    true
}

/// Where in the recording a question was spoken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    from_ms: u32,
    /// The highest number while the question is still being spoken.
    to_ms: u32,
}

/// The questions of one meeting, in the order of time.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Questions(Vec<Asked>);

impl Questions {
    pub fn begin(&mut self, at_ms: u32) {
        self.end(at_ms);
        self.0.push(Asked {
            from_ms: at_ms,
            to_ms: u32::MAX,
        });
    }

    /// Ends the question that is being spoken, if there is one.
    pub fn end(&mut self, at_ms: u32) {
        if let Some(open) = self.0.last_mut().filter(|a| a.to_ms == u32::MAX) {
            open.to_ms = at_ms.max(open.from_ms);
        }
    }

    /// Nothing was recorded from here on.
    pub fn cut(&mut self, at_ms: u32) {
        self.0.retain(|a| a.from_ms < at_ms);
        self.end(at_ms);
    }

    /// Whether the line is, even in part, a question to the app.
    pub fn hide(&self, line: &MeetingLine) -> bool {
        line.is_mine()
            && self
                .0
                .iter()
                .any(|a| line.start_ms < a.to_ms && line.end_ms > a.from_ms)
    }

    /// The same stretches in a track that begins at `from_ms`.
    pub fn samples(&self, from_ms: u32) -> Vec<Range<usize>> {
        let at = |ms: u32| ms.saturating_sub(from_ms) as usize * (SAMPLE_RATE / 1000);
        self.0
            .iter()
            .filter(|a| a.to_ms > from_ms)
            .map(|a| at(a.from_ms)..at(a.to_ms))
            .collect()
    }
}

/// Shared with the live transcript.
#[derive(Clone, Debug, Default)]
pub struct SharedQuestions(Arc<Mutex<Questions>>);

impl SharedQuestions {
    pub fn get(&self) -> MutexGuard<'_, Questions> {
        lock(&self.0)
    }
}

/// What dictation needs, in the hands of a question.
struct Devices {
    audio: Arc<AudioRecordingManager>,
    speech: Arc<TranscriptionManager>,
}

enum Mark {
    Begin,
    /// Its last sound comes in so many milliseconds.
    EndIn(u32),
}

impl MeetingManager {
    fn devices(&self) -> Devices {
        Devices {
            audio: Arc::clone(&self.app.state::<Arc<AudioRecordingManager>>()),
            speech: Arc::clone(&self.app.state::<Arc<TranscriptionManager>>()),
        }
    }

    /// Starts to listen. Fails while the microphone is used for dictation.
    pub fn start_question(&self, id: &str) -> Result<(), String> {
        let settings = self.settings();
        let lang = Lang::of(&settings.app_language);
        self.store.get(id).map_err(|e| e.text(lang))?;
        let Devices { audio, speech } = self.devices();
        let _changing = lock(&CHANGING);
        if crate::file_transcription::is_busy() || audio.is_recording() {
            return Err(lang.microphone_busy().to_string());
        }
        if !speech.is_model_loaded() {
            self.app
                .state::<Arc<ModelManager>>()
                .get_model_path(&settings.selected_model)
                .map_err(|e| {
                    log::warn!("No model for a spoken question: {e}");
                    lang.no_speech_model().to_string()
                })?;
        }
        if LISTENING.swap(true, Ordering::SeqCst) {
            return Err(lang.microphone_busy().to_string());
        }
        // Before the microphone opens: nothing of it may be missed.
        self.mark_question(Mark::Begin);
        speech.initiate_model_load();
        let policy = if settings.vad_enabled {
            VadPolicy::Offline
        } else {
            VadPolicy::Disabled
        };
        audio
            .try_start_recording(BINDING, policy)
            .map(drop)
            .map_err(|e| {
                self.mark_question(Mark::EndIn(0));
                LISTENING.store(false, Ordering::SeqCst);
                log::warn!("A spoken question did not start: {e}");
                if audio.is_recording() {
                    lang.microphone_busy().to_string()
                } else {
                    lang.no_microphone().to_string()
                }
            })
    }

    /// Marks the beginning or the end of a question in the meeting that is
    /// being recorded, if there is one.
    fn mark_question(&self, mark: Mark) {
        let Some(running) = self.running() else {
            return;
        };
        let at = running.elapsed_ms();
        let marked = {
            let mut questions = self.questions.get();
            match mark {
                Mark::Begin => questions.begin(at),
                Mark::EndIn(ms) => questions.end(at.saturating_add(ms)),
            }
            questions.clone()
        };
        // On disk at once: the sound is processed also after a crash.
        let saved = self.store.update(&running.id, |doc| {
            doc.questions = marked;
            false
        });
        if let Err(e) = saved {
            log::warn!("The place of a question is not saved: {e:?}");
        }
    }

    /// Ends the question and returns its words, "" when there are none.
    pub fn finish_question(&self) -> Result<String, String> {
        let lang = self.lang();
        let Devices { audio, speech } = self.devices();
        let samples = {
            let _changing = lock(&CHANGING);
            if !is_listening() {
                return Ok(String::new());
            }
            // Before the stop, which takes its time: what the owner says next
            // is for the meeting again.
            let extra = self.settings().extra_recording_buffer_ms;
            let extra = u32::try_from(extra).unwrap_or(0);
            self.mark_question(Mark::EndIn(extra.saturating_add(TAIL_MS)));
            let samples = audio.stop_recording(BINDING, audio.cancel_generation());
            LISTENING.store(false, Ordering::SeqCst);
            samples
        };
        let samples = samples.unwrap_or_default();
        if samples.is_empty() {
            return Ok(String::new());
        }
        // A dictation that has begun since goes first: this would end its live
        // text.
        while audio.is_recording() || speech.is_streaming() {
            std::thread::sleep(Duration::from_millis(100));
        }
        // It may have been unloaded by a meeting that is processed.
        speech.initiate_model_load();
        let text = speech.transcribe_in_background(samples);
        if !audio.is_recording() {
            speech.maybe_unload_immediately("a question");
        }
        text.map(|text| text.trim().to_string()).map_err(|e| {
            log::error!("A spoken question was not recognized: {e:#}");
            lang.not_recognized().to_string()
        })
    }

    /// What was said is thrown away. The recorded meeting leaves it out too:
    /// it was said to the app and not to the people in the meeting.
    pub fn cancel_question(&self) {
        let _changing = lock(&CHANGING);
        if !is_listening() {
            return;
        }
        self.mark_question(Mark::EndIn(TAIL_MS));
        self.devices().audio.discard_recording(BINDING);
        LISTENING.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::super::types::ME;
    use super::*;

    fn line(speaker: &str, start_ms: u32, end_ms: u32) -> MeetingLine {
        MeetingLine {
            speaker: speaker.into(),
            start_ms,
            end_ms,
            text: "x".into(),
        }
    }

    #[test]
    fn only_the_microphone_during_a_question_is_hidden() {
        let mut questions = Questions::default();
        questions.end(500);
        assert_eq!(questions, Questions::default());
        questions.begin(10_000);
        // While it is spoken nobody knows its end.
        assert!(questions.hide(&line(ME, 90_000, 91_000)));
        questions.end(15_000);
        questions.end(99_000);
        for (start, end, hidden) in [
            (5_000, 9_900, false),
            (5_000, 10_100, true),
            (11_000, 12_000, true),
            (14_900, 17_000, true),
            (15_000, 17_000, false),
        ] {
            assert_eq!(questions.hide(&line(ME, start, end)), hidden, "{start}");
            assert!(!questions.hide(&line("1", start, end)));
        }
    }

    #[test]
    fn stretches_follow_the_kept_part_of_the_sound() {
        let mut questions = Questions::default();
        for (from, to) in [(1_000, 2_000), (9_000, 11_000), (20_000, 21_000)] {
            questions.begin(from);
            questions.end(to);
        }
        assert_eq!(questions.samples(0).len(), 3);
        let mut shorter = questions.clone();
        shorter.begin(30_000);
        shorter.cut(20_000);
        assert_eq!(shorter.samples(0).len(), 2);
        assert_eq!(questions.samples(0)[0], 16_000..32_000);
        // Only the sound from the tenth second on is left.
        assert_eq!(questions.samples(10_000), [0..16_000, 160_000..176_000]);
        let json = serde_json::to_string(&questions).unwrap();
        assert_eq!(serde_json::from_str::<Questions>(&json).unwrap(), questions);
    }
}
