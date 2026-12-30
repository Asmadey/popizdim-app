//! Turns the two raw tracks of a meeting into the lines of its transcript.

use super::files;
use super::tracks::{clean_mic, is_remains, Track, MIC, SAMPLE_RATE, SYSTEM};
use super::transcript::{merge, Phrase, Speaker};
use super::types::MeetingLine;
use crate::file_transcription::turns::{speaker_turns, SpeakerSegment};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Longest piece one model call gets.
const MAX_PIECE: usize = 25 * SAMPLE_RATE;

/// The models a meeting needs.
pub trait Speech {
    /// Stretches of speech, one per phrase, so that the two sides can be put
    /// in order.
    fn find_speech(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, String>;
    fn transcribe(&mut self, samples: Vec<f32>) -> Result<String, String>;
    /// Who speaks when on the system track. `None` when speakers are not to be
    /// told apart, or can't be.
    fn speakers(&mut self, system: &Track) -> Option<Vec<SpeakerSegment>>;
}

/// Texts that are done already, kept next to the tracks: after a crash or a
/// failure nothing is transcribed (and paid for) twice.
struct Progress {
    path: PathBuf,
    done: HashMap<String, String>,
}

#[derive(Serialize, Deserialize)]
struct ProgressFile {
    model: String,
    texts: HashMap<String, String>,
}

impl Progress {
    fn load(dir: &Path, model: &str) -> Self {
        let path = dir.join("progress.json");
        let done = files::load_json::<ProgressFile>(&path)
            .filter(|p| p.model == model)
            .map(|p| p.texts)
            .unwrap_or_default();
        Self { path, done }
    }

    fn save(&self, model: &str) {
        let file = ProgressFile {
            model: model.to_string(),
            texts: self.done.clone(),
        };
        if let Err(e) = files::save_json(&self.path, &file) {
            log::warn!("Could not save the progress of a meeting: {e}");
        }
    }
}

/// `model` names the speech model, so that texts of another one are not mixed
/// in when processing continues. Nothing in `muted` of the microphone is heard.
pub fn transcribe(
    dir: &Path,
    speech: &mut dyn Speech,
    model: &str,
    muted: Vec<Range<usize>>,
    cancel_echo: impl Fn(&[f32], &[f32]) -> Vec<f32>,
) -> Result<Vec<MeetingLine>, String> {
    let read_error = |e: std::io::Error| format!("the recording can't be read: {e}");
    let mic = match clean_mic(dir, cancel_echo) {
        Ok(track) => track,
        Err(e) => {
            log::warn!("Echo is not removed: {e}");
            Track::open(&dir.join(MIC)).map_err(read_error)?
        }
    }
    .muted(muted);
    let system = Track::open(&dir.join(SYSTEM)).map_err(read_error)?;
    let mut progress = Progress::load(dir, model);

    let mut mic_parts = Vec::new();
    speech_ranges(&mic, speech, &mut mic_parts, Speaker::Me)?;
    let segments = speech.speakers(&system);
    let labels = segments.is_some();
    let mut system_parts = Vec::new();
    match segments {
        Some(segments) => {
            for turn in speaker_turns(&segments, system.len()) {
                for part in system.split(turn.range, MAX_PIECE).map_err(read_error)? {
                    system_parts.push((Speaker::Other(turn.speaker), part));
                }
            }
        }
        None => speech_ranges(&system, speech, &mut system_parts, Speaker::Other(0))?,
    }

    let mut run = |track: &Track, name: &str, parts: Vec<(Speaker, Range<usize>)>| {
        let mut phrases = Vec::with_capacity(parts.len());
        for (speaker, range) in parts {
            let key = format!("{name} {}..{}", range.start, range.end);
            let text = match progress.done.get(&key) {
                Some(text) => text.clone(),
                None => {
                    let samples = track.read(range.clone()).map_err(read_error)?;
                    let text = speech.transcribe(samples)?;
                    progress.done.insert(key, text.clone());
                    progress.save(model);
                    text
                }
            };
            phrases.push(Phrase {
                speaker,
                range,
                text,
            });
        }
        Ok::<_, String>(phrases)
    };
    let system_phrases = run(&system, "system", system_parts)?;
    let mic_phrases = run(&mic, "mic", mic_parts)?;
    let raw = Track::open(&dir.join(MIC)).map_err(read_error)?;
    let mut owner = Vec::with_capacity(mic_phrases.len());
    for phrase in mic_phrases {
        let cleaned = mic.read(phrase.range.clone()).map_err(read_error)?;
        let before = raw.read(phrase.range.clone()).map_err(read_error)?;
        if !is_remains(&phrase.text, &cleaned, &before) {
            owner.push(phrase);
        }
    }
    Ok(merge(owner, system_phrases, labels))
}

fn speech_ranges(
    track: &Track,
    speech: &mut dyn Speech,
    parts: &mut Vec<(Speaker, Range<usize>)>,
    speaker: Speaker,
) -> Result<(), String> {
    track.for_each_window(|start, samples| {
        let found = speech.find_speech(samples)?;
        parts.extend(
            found
                .into_iter()
                .map(|r| (speaker, start + r.start..start + r.end)),
        );
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::audio::pcm16_le;
    use crate::meeting::{strings::Lang, transcript::render};

    /// "Hears" the loudness of a piece: every tenth is a word.
    struct Fake {
        speakers: Option<Vec<SpeakerSegment>>,
        fail_after: usize,
        calls: usize,
    }

    impl Speech for Fake {
        fn find_speech(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, String> {
            let mut parts: Vec<Range<usize>> = Vec::new();
            for (i, _) in samples.iter().enumerate().filter(|(_, s)| **s > 0.05) {
                match parts.last_mut() {
                    Some(last) if last.end == i => last.end += 1,
                    _ => parts.push(i..i + 1),
                }
            }
            Ok(parts)
        }

        fn transcribe(&mut self, samples: Vec<f32>) -> Result<String, String> {
            if self.calls == self.fail_after {
                return Err("the model is gone".into());
            }
            self.calls += 1;
            Ok(format!(
                "громкость {:.0}",
                samples[samples.len() / 2] * 10.0
            ))
        }

        fn speakers(&mut self, _: &Track) -> Option<Vec<SpeakerSegment>> {
            self.speakers.clone()
        }
    }

    fn tone(parts: &[(f32, usize)]) -> Vec<f32> {
        parts
            .iter()
            .flat_map(|&(level, secs)| std::iter::repeat_n(level, secs * SAMPLE_RATE))
            .collect()
    }

    fn recording() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, samples: Vec<f32>| {
            std::fs::write(dir.path().join(name), pcm16_le(&samples)).unwrap()
        };
        write(MIC, tone(&[(0.0, 1), (0.3, 2), (0.0, 9)]));
        write(
            SYSTEM,
            tone(&[(0.0, 4), (0.5, 3), (0.0, 1), (0.7, 3), (0.0, 1)]),
        );
        dir
    }

    fn keep(mic: &[f32], _: &[f32]) -> Vec<f32> {
        mic.to_vec()
    }

    fn segment(start: f64, end: f64, speaker: &str) -> SpeakerSegment {
        SpeakerSegment {
            start_secs: start,
            end_secs: end,
            speaker: speaker.into(),
        }
    }

    #[test]
    fn tracks_become_a_labelled_transcript() {
        let dir = recording();
        let mut fake = Fake {
            // Not in order, as a model may report them.
            speakers: Some(vec![segment(8.0, 11.0, "0"), segment(4.0, 7.0, "3")]),
            fail_after: usize::MAX,
            calls: 0,
        };
        let lines = transcribe(dir.path(), &mut fake, "m", vec![], keep).unwrap();
        assert_eq!(
            render(&lines, &Default::default(), Lang::Ru),
            "[00:00:01] Я: громкость 3\n\n[00:00:03] Спикер 1: громкость 5\n\n[00:00:07] Спикер 2: громкость 7"
        );
    }

    #[test]
    fn without_speakers_there_are_no_labels_and_done_work_is_reused() {
        let dir = recording();
        let mut fake = Fake {
            speakers: None,
            fail_after: 2,
            calls: 0,
        };
        assert!(transcribe(dir.path(), &mut fake, "m", vec![], keep).is_err());
        fake.fail_after = usize::MAX;
        let lines = transcribe(dir.path(), &mut fake, "m", vec![], keep).unwrap();
        let text = render(&lines, &Default::default(), Lang::Ru);
        assert_eq!(text, "громкость 3\n\nгромкость 5 громкость 7");
        assert_eq!(fake.calls, 3, "two before the failure, one after");
        transcribe(dir.path(), &mut fake, "another", vec![], keep).unwrap();
        assert_eq!(fake.calls, 6);

        // The owner spoke to the app from the first to the third second.
        let question = std::iter::once(SAMPLE_RATE..3 * SAMPLE_RATE).collect();
        let lines = transcribe(dir.path(), &mut fake, "third", question, keep).unwrap();
        let text = render(&lines, &Default::default(), Lang::Ru);
        assert_eq!(text, "громкость 5 громкость 7");
    }
}
