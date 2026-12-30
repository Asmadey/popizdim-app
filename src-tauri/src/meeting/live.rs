//! The live transcript: a process of its own that follows the growing tracks
//! of a recording and writes what was said as JSON lines to stdout.
//!
//! A phrase ends at a pause. Until then it is recognized again every second
//! and shown as a draft. The other side is told apart by the speaker model a
//! moment after the words, so a line can come again with its speaker. All of
//! this is a draft: after the recording everything is processed anew.
//!
//! The process ends when its stdin is closed. A fault here ends only this
//! process and never the recording (see `engine_supervisor` for why).

use super::tracks::{is_remains, mute_remains, Track, MIC, SAMPLE_RATE, SYSTEM};
use super::transcript::{is_echo, to_ms, Phrase, Speaker};
use super::types::{MeetingLine, ME, OTHER};
use crate::audio_toolkit::vad::{speech_chunks, GigaAmVad};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Hidden first argument that turns the executable into this process:
/// `--meeting-live-worker <Config as JSON>`.
pub const WORKER_FLAG: &str = "--meeting-live-worker";

const HOP: Duration = Duration::from_millis(500);
/// A pause that ends a phrase.
const PAUSE: usize = SAMPLE_RATE * 6 / 10;
const MAX_PHRASE_SECS: f64 = 25.0;
/// How often the phrase being spoken is recognized again.
const DRAFT_EVERY: usize = SAMPLE_RATE;
/// Sound before a phrase that lets the echo filter settle.
const ECHO_LEAD_IN: usize = 10 * SAMPLE_RATE;
/// Cleaned sound that is cleaned once more with what came after it.
const ECHO_REDO: usize = 10 * SAMPLE_RATE;
/// Below this the other side is silent and there is no echo.
const SILENCE: f32 = 1e-3;
/// The other track may be written this much later.
const TRACK_LAG: usize = SAMPLE_RATE * 3 / 10;
/// Lines whose speaker can still change.
const RELABEL: usize = 120 * SAMPLE_RATE;
/// The Mac slept, or is far too slow: start anew instead of catching up.
const TOO_LATE: usize = 300 * SAMPLE_RATE;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    /// Folder with the growing tracks.
    pub dir: PathBuf,
    pub gigaam: PathBuf,
    pub vad: PathBuf,
    /// Without it nobody on the other side is told apart.
    pub speakers: Option<PathBuf>,
    /// First sample to listen to.
    pub from: usize,
    /// Number of the first voice.
    pub first_speaker: u32,
}

/// One line of the output. Times count from the start of the tracks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Update {
    /// The models are loaded.
    pub ready: bool,
    /// New lines, or earlier ones that got their speaker.
    pub lines: Vec<MeetingLine>,
    pub draft: Option<MeetingLine>,
    /// Sound heard so far.
    pub heard_ms: u32,
    /// The last words before the process ends.
    pub error: Option<String>,
}

/// The models of the live feed.
trait Ears {
    fn find_speech(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, String>;
    fn recognize(&mut self, samples: &[f32]) -> Result<String, String>;
}

struct Models {
    vad: GigaAmVad,
    session: transcribe_cpp::Session,
}

impl Ears for Models {
    fn find_speech(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, String> {
        let probs = self
            .vad
            .speech_probs(samples, &mut |_| ControlFlow::Continue(()))
            .map_err(|e| format!("{e:#}"))?
            .unwrap_or_default();
        Ok(speech_chunks(&probs, samples.len(), MAX_PHRASE_SECS))
    }

    fn recognize(&mut self, samples: &[f32]) -> Result<String, String> {
        self.session
            .run(samples, &Default::default())
            .map(|t| t.text.trim().to_string())
            .map_err(|e| e.to_string())
    }
}

/// Cuts one track into phrases.
struct Listener {
    speaker: Speaker,
    /// Position of the first sample that is not dealt with yet.
    from: usize,
    drafted_at: usize,
    draft: Option<Phrase>,
}

impl Listener {
    fn new(speaker: Speaker, from: usize) -> Self {
        Self {
            speaker,
            from,
            drafted_at: from,
            draft: None,
        }
    }

    /// Looks at the sound from `self.from` on and returns finished phrases.
    fn hear(&mut self, sound: &[f32], ears: &mut dyn Ears) -> Result<Vec<Phrase>, String> {
        let end = self.from + sound.len();
        let start = self.from;
        let mut finished = Vec::new();
        loop {
            let rest = &sound[self.from - start..];
            let chunks = ears.find_speech(rest)?;
            let Some(first) = chunks.first().cloned() else {
                // Silence; the last second stays, a word may be starting in it.
                self.from = self.from.max(end.saturating_sub(SAMPLE_RATE));
                self.drafted_at = self.from;
                self.draft = None;
                return Ok(finished);
            };
            let range = self.from + first.start..self.from + first.end;
            let is_over = chunks.len() > 1 || rest.len() - first.end >= PAUSE;
            if is_over || end >= self.drafted_at + DRAFT_EVERY {
                let phrase = Phrase {
                    speaker: self.speaker,
                    range: range.clone(),
                    text: ears.recognize(&rest[first])?,
                };
                if is_over {
                    self.from = range.end;
                    self.drafted_at = range.end;
                    self.draft = None;
                    finished.push(phrase);
                    continue;
                }
                self.drafted_at = end;
                self.draft = Some(phrase);
            }
            return Ok(finished);
        }
    }
}

/// What the speaker model has found so far.
#[derive(Default)]
struct Voices {
    /// (start, end) in samples and the model's own number.
    turns: Vec<(Range<usize>, i32)>,
    /// Up to here the turns are known.
    known: usize,
}

impl Voices {
    /// Who speaks most of the time in `range`; `None` while it is not known.
    fn speaker(&self, range: &Range<usize>) -> Option<i32> {
        if self.known < range.end {
            return None;
        }
        let mut shares: Vec<(i32, usize)> = Vec::new();
        for (turn, id) in &self.turns {
            let common = turn
                .end
                .min(range.end)
                .saturating_sub(turn.start.max(range.start));
            if common == 0 {
                continue;
            }
            match shares.iter_mut().find(|(known, _)| known == id) {
                Some((_, sum)) => *sum += common,
                None => shares.push((*id, common)),
            }
        }
        shares.into_iter().max_by_key(|s| s.1).map(|(id, _)| id)
    }
}

/// Both sides together.
struct Feed {
    mic: Listener,
    system: Listener,
    /// Finished phrases of the other side and the speaker they were sent with.
    others: Vec<(Phrase, Option<i32>)>,
    /// The model's numbers in order of appearance.
    seen: Vec<i32>,
    first_speaker: u32,
}

impl Feed {
    fn new(from: usize, first_speaker: u32) -> Self {
        Self {
            mic: Listener::new(Speaker::Me, from),
            system: Listener::new(Speaker::Other(0), from),
            others: Vec::new(),
            seen: Vec::new(),
            first_speaker,
        }
    }

    fn line(&mut self, phrase: &Phrase, voice: Option<i32>) -> MeetingLine {
        let speaker = match (phrase.speaker, voice) {
            (Speaker::Me, _) => ME.to_string(),
            (_, None) => OTHER.to_string(),
            (_, Some(id)) => {
                let at = self.seen.iter().position(|&s| s == id).unwrap_or_else(|| {
                    self.seen.push(id);
                    self.seen.len() - 1
                });
                (self.first_speaker + at as u32).to_string()
            }
        };
        MeetingLine {
            speaker,
            start_ms: to_ms(phrase.range.start),
            end_ms: to_ms(phrase.range.end),
            text: phrase.text.clone(),
        }
    }

    /// Goes on with the sound of both tracks. `mic` is without the echo.
    fn hear(
        &mut self,
        mic: &[f32],
        system: &[f32],
        voices: &Voices,
        ears: &mut dyn Ears,
    ) -> Result<(Vec<MeetingLine>, Option<MeetingLine>), String> {
        let system_from = self.system.from;
        let mut lines = Vec::new();
        for phrase in self.system.hear(system, ears)? {
            if !phrase.text.is_empty() {
                self.others.push((phrase, None));
            }
        }
        // Who said it turns out later, and may be corrected for a while.
        let heard = system_from + system.len();
        for i in 0..self.others.len() {
            let (phrase, sent) = self.others[i].clone();
            let voice = voices.speaker(&phrase.range).or(sent);
            let is_new = phrase.range.end > system_from;
            if is_new || voice != sent {
                self.others[i].1 = voice;
                lines.push(self.line(&phrase, voice));
            }
        }
        self.others
            .retain(|(phrase, _)| phrase.range.end + RELABEL > heard);

        let mine = self.mic.hear(mic, ears)?;
        if !mine.is_empty() {
            // The other side may be in the middle of what is echoed here.
            if let Some(draft) = &mut self.system.draft {
                let end = heard - system_from;
                let start = draft.range.start - system_from;
                draft.text = ears.recognize(&system[start..end])?;
                draft.range.end = heard;
            }
        }
        let theirs: Vec<Phrase> = self
            .others
            .iter()
            .map(|(phrase, _)| phrase.clone())
            .chain(self.system.draft.clone())
            .collect();
        for phrase in mine {
            if !phrase.text.is_empty() && !is_echo(&phrase, &theirs) {
                lines.push(self.line(&phrase, None));
            }
        }
        // Of two people speaking at once the one who began later.
        let draft = self
            .mic
            .draft
            .iter()
            .filter(|p| !is_echo(p, &theirs))
            .chain(&self.system.draft)
            .filter(|p| !p.text.is_empty())
            .max_by_key(|p| p.range.start)
            .cloned();
        let draft = draft.map(|phrase| self.line(&phrase, None));
        Ok((lines, draft))
    }
}

/// The microphone without the echo of the other side. The filter works on
/// whole recordings, so every new piece goes through it with the sound before
/// it. The last seconds are done again each time: when an echo begins there is
/// too little of it to be recognized as one.
struct CleanMic {
    from: usize,
    samples: Vec<f32>,
}

impl CleanMic {
    fn new(from: usize) -> Self {
        Self {
            from,
            samples: Vec::new(),
        }
    }

    /// The sound from `from` to `end`.
    fn read(
        &mut self,
        mic: &Track,
        system: &Track,
        range: Range<usize>,
        cancel_echo: impl Fn(&[f32], &[f32]) -> Vec<f32>,
    ) -> std::io::Result<&[f32]> {
        let done = range.start.saturating_sub(self.from);
        self.samples.drain(..done.min(self.samples.len()));
        self.from = range.start;
        if self.from + self.samples.len() < range.end {
            let kept = self.samples.len().saturating_sub(ECHO_REDO);
            self.samples.truncate(kept);
            let new = self.from + kept;
            let lead = new.saturating_sub(ECHO_LEAD_IN);
            let theirs = system.read(lead..range.end)?;
            let mine = mic.read(lead..range.end)?;
            let is_silent = |sound: &[f32]| sound.iter().all(|s| s.abs() < SILENCE);
            if is_silent(&theirs) || is_silent(&mine[new - lead..]) {
                self.samples.extend_from_slice(&mine[new - lead..]);
            } else {
                let mut cleaned = cancel_echo(&mine, &theirs);
                mute_remains(&mut cleaned, &mine);
                self.samples.extend_from_slice(&cleaned[new - lead..]);
            }
        }
        Ok(&self.samples)
    }
}

pub fn is_worker_invocation() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == WORKER_FLAG)
}

pub fn run_worker_process() -> i32 {
    // The real stdout is for the lines; native code may print to fd 1.
    let Ok(mut out) = crate::engine_supervisor::take_stdout_for_protocol() else {
        return 2;
    };
    let config = std::env::args()
        .nth(2)
        .and_then(|text| serde_json::from_str::<Config>(&text).ok());
    let Some(config) = config else {
        return 2;
    };
    std::thread::spawn(|| {
        let mut nothing = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut nothing);
        exit_now(0)
    });
    let mut send = |update: &Update| {
        let written = serde_json::to_vec(update)
            .map_err(std::io::Error::other)
            .and_then(|mut line| {
                line.push(b'\n');
                out.write_all(&line)
            });
        if written.is_err() {
            exit_now(1);
        }
    };
    if let Err(e) = follow(&config, &mut send) {
        send(&Update {
            error: Some(e),
            ..Default::default()
        });
    }
    exit_now(1)
}

/// Skips C++ static destructors, which can trip ggml-metal's teardown checks.
fn exit_now(code: i32) -> ! {
    // SAFETY: `_exit` only ends the process.
    unsafe { libc::_exit(code) }
}

/// Follows the recording until something breaks.
fn follow(config: &Config, send: &mut dyn FnMut(&Update)) -> Result<(), String> {
    let text = |e: transcribe_cpp::Error| e.to_string();
    let io = |e: std::io::Error| e.to_string();
    transcribe_cpp::init_backends_default().map_err(text)?;
    let mut models = Models {
        vad: GigaAmVad::new(&config.vad).map_err(|e| format!("{e:#}"))?,
        session: transcribe_cpp::Model::load(&config.gigaam)
            .and_then(|m| m.session())
            .map_err(text)?,
    };
    let voices = Arc::new(Mutex::new(Voices::default()));
    if let Some(model) = config.speakers.clone() {
        let (voices, dir, from) = (Arc::clone(&voices), config.dir.clone(), config.from);
        std::thread::spawn(move || {
            // Without it the lines stay without a name.
            if let Err(e) = follow_speakers(&model, &dir.join(SYSTEM), from, &voices) {
                eprintln!("speakers: {e}");
            }
        });
    }

    let mut feed = Feed::new(config.from, config.first_speaker);
    let mut clean_mic = CleanMic::new(config.from);
    loop {
        let started = Instant::now();
        let mic = Track::open(&config.dir.join(MIC)).map_err(io)?;
        let system = Track::open(&config.dir.join(SYSTEM)).map_err(io)?;
        let heard = system.len();
        // An echo can only be removed where the other track is written.
        let mic_end = if mic.len() > heard && mic.len() - heard <= TRACK_LAG {
            heard
        } else {
            mic.len()
        };
        let mic_from = feed.mic.from;
        let system_from = feed.system.from;
        if mic_end.saturating_sub(mic_from) > TOO_LATE
            || heard.saturating_sub(system_from) > TOO_LATE
        {
            return Err("the feed fell behind".to_string());
        }
        let mine = clean_mic
            .read(
                &mic,
                &system,
                mic_from..mic_end.max(mic_from),
                meeting_capture::cancel_echo,
            )
            .map_err(io)?;
        let theirs = system
            .read(system_from..heard.max(system_from))
            .map_err(io)?;
        let (lines, draft) = {
            let voices = voices.lock().unwrap_or_else(|e| e.into_inner());
            // Copied, so that the speaker model never waits for a text.
            let known = Voices {
                turns: voices
                    .turns
                    .iter()
                    .filter(|(turn, _)| turn.end + 2 * RELABEL > heard)
                    .cloned()
                    .collect(),
                known: voices.known,
            };
            drop(voices);
            feed.hear(mine, &theirs, &known, &mut models)?
        };
        let is_owner_or_other = |line: &MeetingLine| -> bool {
            let at = |ms: u32| (ms as usize * (SAMPLE_RATE / 1000)).max(mic_from) - mic_from;
            let range = at(line.start_ms)..at(line.end_ms).min(mine.len());
            let (true, Some(cleaned)) = (line.speaker == ME, mine.get(range.clone())) else {
                return true;
            };
            mic.read(mic_from + range.start..mic_from + range.end)
                .is_ok_and(|before| !is_remains(&line.text, cleaned, &before))
        };
        let lines = lines.into_iter().filter(is_owner_or_other).collect();
        let draft = draft.filter(is_owner_or_other);
        send(&Update {
            ready: true,
            lines,
            draft,
            heard_ms: to_ms(mic_end.max(heard)),
            error: None,
        });
        std::thread::sleep(HOP.saturating_sub(started.elapsed()));
    }
}

fn follow_speakers(
    model: &Path,
    track: &Path,
    from: usize,
    voices: &Mutex<Voices>,
) -> Result<(), String> {
    let text = |e: transcribe_cpp::Error| e.to_string();
    let mut session = transcribe_cpp::Model::load(model)
        .and_then(|m| m.diarize_session())
        .map_err(text)?;
    // These structs can't be written out: they are open for new fields.
    #[allow(clippy::field_reassign_with_default)]
    let options = {
        let mut extension = transcribe_cpp::Nemotron3DiarDiarizeOptions::default();
        extension.preset = Some(transcribe_cpp::Nemotron3DiarPreset::LowLatency);
        let mut options = transcribe_cpp::DiarizeOptions::default();
        options.family = Some(transcribe_cpp::DiarizeExtension::Nemotron3Diar(extension));
        options
    };
    let mut stream = session.stream(&options).map_err(text)?;
    let at = |ms: i64| from + ms.max(0) as usize * (SAMPLE_RATE / 1000);
    let mut read = from;
    loop {
        let started = Instant::now();
        let track = Track::open(track).map_err(|e| e.to_string())?;
        // At most a minute at once: the lines wait for the result.
        let end = track.len().min(read + 60 * SAMPLE_RATE);
        if end > read {
            let samples = track.read(read..end).map_err(|e| e.to_string())?;
            read = end;
            let update = stream.feed(&samples).map_err(text)?;
            let mut voices = voices.lock().unwrap_or_else(|e| e.into_inner());
            voices.turns = update
                .segments
                .iter()
                .map(|s| (at(s.t0_ms)..at(s.t1_ms), s.speaker_id))
                .collect();
            voices.known = at(update.processed_ms);
        }
        std::thread::sleep(HOP.saturating_sub(started.elapsed()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Hears" everything louder than 0.05 and names it by its loudness.
    struct Fake {
        calls: usize,
    }

    impl Ears for Fake {
        fn find_speech(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, String> {
            let mut found: Vec<Range<usize>> = Vec::new();
            for (i, _) in samples.iter().enumerate().filter(|(_, s)| **s > 0.05) {
                match found.last_mut() {
                    Some(last) if i - last.end < PAUSE => last.end = i + 1,
                    _ => found.push(i..i + 1),
                }
            }
            Ok(found)
        }

        fn recognize(&mut self, samples: &[f32]) -> Result<String, String> {
            self.calls += 1;
            Ok(match (samples[0] * 10.0).round() as i32 {
                3 => "давайте начнём с даты запуска".into(),
                5 => "нам нужно подписать договор".into(),
                n => format!("громкость {n}"),
            })
        }
    }

    fn sound(parts: &[(f32, f32)]) -> Vec<f32> {
        parts
            .iter()
            .flat_map(|&(level, secs)| {
                std::iter::repeat_n(level, (secs * SAMPLE_RATE as f32) as usize)
            })
            .collect()
    }

    /// Lets the feed follow two tracks in steps of half a second.
    fn run(mic: &[f32], system: &[f32], voices: impl Fn(usize) -> Voices) -> Vec<Update> {
        let mut feed = Feed::new(0, 1);
        let mut ears = Fake { calls: 0 };
        (1..=mic.len() / (SAMPLE_RATE / 2))
            .map(|hop| {
                let end = hop * SAMPLE_RATE / 2;
                let (a, b) = (feed.mic.from, feed.system.from);
                let (lines, draft) = feed
                    .hear(&mic[a..end], &system[b..end], &voices(end), &mut ears)
                    .unwrap();
                Update {
                    lines,
                    draft,
                    ..Default::default()
                }
            })
            .collect()
    }

    #[test]
    fn a_phrase_is_a_draft_until_the_pause() {
        let mic = sound(&[(0.0, 1.0), (0.3, 3.0), (0.0, 4.0)]);
        let updates = run(&mic, &sound(&[(0.0, 8.0)]), |_| Voices::default());
        let drafts: Vec<usize> = (0..updates.len())
            .filter(|&i| updates[i].draft.is_some())
            .collect();
        assert_eq!((drafts[0], *drafts.last().unwrap()), (2, 8));
        let lines: Vec<&MeetingLine> = updates.iter().flat_map(|u| &u.lines).collect();
        assert_eq!(lines.len(), 1);
        assert_eq!((lines[0].start_ms, lines[0].end_ms), (1000, 4000));
        assert_eq!(lines[0].speaker, ME);
    }

    #[test]
    fn the_other_side_gets_its_speaker_a_moment_later() {
        let system = sound(&[(0.5, 2.0), (0.0, 2.0), (0.7, 2.0), (0.0, 4.0)]);
        let silence = vec![0.0; system.len()];
        let updates = run(&silence, &system, |heard| Voices {
            turns: vec![
                (0..2 * SAMPLE_RATE, 4),
                (4 * SAMPLE_RATE..6 * SAMPLE_RATE, 0),
            ],
            known: heard.saturating_sub(2 * SAMPLE_RATE),
        });
        let lines: Vec<(u32, &str)> = updates
            .iter()
            .flat_map(|u| &u.lines)
            .map(|l| (l.start_ms, l.speaker.as_str()))
            .collect();
        assert_eq!(lines, [(0, OTHER), (0, "1"), (4000, OTHER), (4000, "2")]);
        assert!(updates
            .iter()
            .filter_map(|u| u.draft.as_ref())
            .all(|d| d.speaker == OTHER));
    }

    #[test]
    fn an_echo_in_the_microphone_is_not_shown() {
        // The microphone hears the other side, and then the owner.
        let system = sound(&[(0.5, 3.0), (0.0, 7.0)]);
        let mic = sound(&[(0.0, 0.1), (0.5, 3.0), (0.0, 2.9), (0.3, 2.0), (0.0, 2.0)]);
        let updates = run(&mic, &system, |_| Voices::default());
        let lines: Vec<&MeetingLine> = updates.iter().flat_map(|u| &u.lines).collect();
        assert_eq!(
            lines.iter().map(|l| l.speaker.as_str()).collect::<Vec<_>>(),
            [OTHER, ME]
        );
        assert!(updates
            .iter()
            .take(9)
            .filter_map(|u| u.draft.as_ref())
            .all(|d| d.speaker == OTHER));
    }

    #[test]
    fn silence_does_not_pile_up() {
        let mut listener = Listener::new(Speaker::Me, 0);
        let mut ears = Fake { calls: 0 };
        listener
            .hear(&vec![0.0; 30 * SAMPLE_RATE], &mut ears)
            .unwrap();
        assert_eq!((listener.from, ears.calls), (29 * SAMPLE_RATE, 0));
    }

    #[test]
    fn the_echo_filter_gets_a_lead_in_and_only_when_needed() {
        let dir = tempfile::tempdir().unwrap();
        let track = |name: &str, level: f32| {
            let path = dir.path().join(name);
            let samples = vec![level; 20 * SAMPLE_RATE];
            std::fs::write(&path, crate::cloud::audio::pcm16_le(&samples)).unwrap();
            Track::open(&path).unwrap()
        };
        let (mic, system, silent) = (track("a", 0.5), track("b", 0.25), track("c", 0.0));
        let secs = |from: usize, to: usize| from * SAMPLE_RATE..to * SAMPLE_RATE;
        let calls = std::cell::RefCell::new(Vec::new());
        let subtract = |mic: &[f32], system: &[f32]| {
            assert_eq!(system.len(), mic.len());
            calls.borrow_mut().push(mic.len() / SAMPLE_RATE);
            mic.iter().zip(system).map(|(m, s)| m - s).collect()
        };
        let mut clean = CleanMic::new(12 * SAMPLE_RATE);
        let first = clean.read(&mic, &system, secs(12, 13), subtract).unwrap();
        assert_eq!(first.len(), SAMPLE_RATE);
        assert!((first[0] - 0.25).abs() < 1e-3);
        // The last seconds are done again, and never more than so many.
        clean.read(&mic, &system, secs(12, 14), subtract).unwrap();
        let last = clean.read(&mic, &system, secs(13, 15), subtract).unwrap();
        assert_eq!(last.len(), 2 * SAMPLE_RATE);
        assert_eq!(*calls.borrow(), [11, 12, 12]);
        let mut clean = CleanMic::new(0);
        clean.read(&mic, &system, secs(0, 19), subtract).unwrap();
        let all = clean.read(&mic, &system, secs(0, 20), subtract).unwrap();
        assert!(all.iter().all(|s| (s - 0.25).abs() < 1e-3));
        assert_eq!((all.len(), calls.borrow()[4]), (20 * SAMPLE_RATE, 20));
        let mut clean = CleanMic::new(0);
        let same = clean
            .read(&mic, &silent, secs(0, 1), |_, _| panic!("no echo"))
            .unwrap();
        assert!((same[0] - 0.5).abs() < 1e-3);
    }
}
