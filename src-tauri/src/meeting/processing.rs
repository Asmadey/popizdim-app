//! What a recording goes through after a stop, without the app around it: the
//! parts become one, the sound becomes lines, and the sound is put away.

use super::labels;
use super::pipeline::{self, Speech};
use super::store::{Store, StoreError};
use super::strings::Lang;
use super::tracks::{self, Track};
use super::transcript::to_ms;
use super::types::MeetingLine;
use super::working::{Earlier, Working};
use std::path::Path;
use std::time::SystemTime;

/// Transcribes everything recorded that is still there, all parts together,
/// and puts it in the place of the earlier lines of the same sound. Names of
/// speakers and everything the owner wrote stay.
pub fn transcribe(
    store: &Store,
    work: &Working,
    id: &str,
    speech: &mut dyn Speech,
    model: &str,
    lang: Lang,
) -> Result<(), String> {
    let text = |e: StoreError| e.text(lang);
    let read_error = |e: std::io::Error| format!("the recording can't be read: {e}");
    let earlier = work.assemble(decode_kept).map_err(read_error)?;
    let length = to_ms(work.samples().map_err(read_error)?);
    if earlier == Earlier::Lost {
        store
            .update(id, |doc| {
                doc.sound_from_ms = doc.duration_ms.saturating_sub(length);
                false
            })
            .map_err(text)?;
    }

    let (from, muted) = {
        let doc = store.get(id).map_err(text)?;
        let from = doc.sound_from_ms;
        (from, doc.questions.samples(from))
    };
    let mut new = pipeline::transcribe(
        work.dir(),
        speech,
        model,
        muted,
        meeting_capture::cancel_echo,
    )?;
    let end = from.saturating_add(length);
    for line in &mut new {
        line.start_ms = line.start_ms.saturating_add(from);
        line.end_ms = line.end_ms.saturating_add(from);
    }
    let live = work.live_lines();
    // A recording that goes on meanwhile has lines after the end.
    let live: Vec<MeetingLine> = live.into_iter().filter(|l| l.start_ms < end).collect();
    store
        .update(id, |doc| {
            let cut = doc.lines.partition_point(|l| l.start_ms < from);
            let (kept, old) = doc.lines.split_at(cut);
            let settled = labels::settle(kept, old, &live, &doc.speakers, &new);
            doc.lines = settled.lines;
            doc.speakers = settled.names;
            doc.duration_ms = end;
            doc.error = None;
            true
        })
        .map_err(text)?;
    if let Err(e) = work.forget_live_before(end) {
        log::warn!("The draft of a meeting is still there: {e}");
    }
    Ok(())
}

/// Puts the mixed audio into the meeting's folder and keeps each track in a
/// small form, so that the meeting can go on.
pub fn keep_audio(store: &Store, work: &Working, id: &str, lang: Lang) -> Result<(), String> {
    let mix = work.dir().join("mix.m4a");
    let ext = mix_audio(work.dir(), &mix)?;
    store
        .put_audio(id, &mix, ext, SystemTime::now())
        .map_err(|e| e.text(lang))?;
    work.keep(|sound, out| meeting_capture::write_m4a(sound, &[], out).map_err(|e| e.to_string()))
        .or_else(|e| {
            // The raw tracks stay in their place.
            log::warn!("The tracks of a meeting are kept as they are: {e}");
            Ok(())
        })
}

fn decode_kept(path: &Path) -> Result<Vec<f32>, String> {
    crate::file_transcription::decode_file(path).map_err(|e| e.to_string())
}

/// Mixes the tracks into `out` and returns the extension that fits what was
/// written: WAV when the AAC encoder is not available.
pub fn mix_audio(dir: &Path, out: &Path) -> Result<&'static str, String> {
    let read_error = |e: std::io::Error| e.to_string();
    let mic = tracks::clean_mic(dir, meeting_capture::cancel_echo)
        .or_else(|_| Track::open(&dir.join(tracks::MIC)))
        .map_err(read_error)?;
    let system = Track::open(&dir.join(tracks::SYSTEM)).map_err(read_error)?;
    let len = mic.len().max(system.len());
    let encoded = {
        // The encoder takes whole tracks; nothing else is in memory now.
        let mic = mic.read(0..len).map_err(read_error)?;
        let system = system.read(0..len).map_err(read_error)?;
        let _ = std::fs::remove_file(out);
        meeting_capture::write_m4a(&mic, &system, out)
    };
    match encoded {
        Ok(()) => Ok("m4a"),
        Err(e) => {
            log::warn!("AAC is not available ({e}); saving WAV");
            write_wav(&mic, &system, len, out).map(|()| "wav")
        }
    }
}

fn write_wav(mic: &Track, system: &Track, len: usize, out: &Path) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: tracks::SAMPLE_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(out, spec).map_err(|e| e.to_string())?;
    let piece = 60 * tracks::SAMPLE_RATE;
    for start in (0..len).step_by(piece) {
        let range = start..(start + piece).min(len);
        let mic = mic.read(range.clone()).map_err(|e| e.to_string())?;
        let system = system.read(range).map_err(|e| e.to_string())?;
        for (a, b) in mic.iter().zip(&system) {
            let sample = ((a + b).clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
            writer.write_sample(sample).map_err(|e| e.to_string())?;
        }
    }
    writer.finalize().map_err(|e| e.to_string())
}

#[cfg(test)]
// `&[1..4]` is one stretch of sound, not the numbers 1 to 3.
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::super::ids;
    use super::super::store::tests::{at, store};
    use super::super::store::Stored;
    use super::super::tracks::{MIC, SAMPLE_RATE, SYSTEM};
    use super::super::types::{MeetingResumed, NoteBlock, NoteKind};
    use super::*;
    use crate::cloud::audio::pcm16_le;
    use crate::file_transcription::turns::SpeakerSegment;
    use std::ops::Range;

    /// One phrase per stretch of sound, named by its place; the speakers are
    /// numbered anew, and differently, in every run.
    struct Fake {
        speakers: Vec<SpeakerSegment>,
    }

    impl Speech for Fake {
        fn find_speech(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, String> {
            let mut found: Vec<Range<usize>> = Vec::new();
            for (i, _) in samples.iter().enumerate().filter(|(_, s)| s.abs() > 0.02) {
                match found.last_mut() {
                    Some(last) if i - last.end < SAMPLE_RATE => last.end = i + 1,
                    _ => found.push(i..i + 1),
                }
            }
            Ok(found)
        }

        fn transcribe(&mut self, samples: Vec<f32>) -> Result<String, String> {
            Ok(format!("{} мс", to_ms(samples.len())))
        }

        fn speakers(&mut self, _: &Track) -> Option<Vec<SpeakerSegment>> {
            Some(self.speakers.clone())
        }
    }

    fn segment(start_secs: f64, end_secs: f64, speaker: &str) -> SpeakerSegment {
        SpeakerSegment {
            start_secs,
            end_secs,
            speaker: speaker.into(),
        }
    }

    /// A tone in these seconds, silence elsewhere.
    fn tone(secs: usize, spoken: &[Range<usize>]) -> Vec<f32> {
        (0..secs * SAMPLE_RATE)
            .map(|i| {
                let on = spoken.iter().any(|r| r.contains(&(i / SAMPLE_RATE)));
                let phase = i as f32 * 400.0 * std::f32::consts::TAU / SAMPLE_RATE as f32;
                if on {
                    phase.sin() * 0.4
                } else {
                    0.0
                }
            })
            .collect()
    }

    fn record(work: &Working, mic: &[f32], system: &[f32]) {
        std::fs::create_dir_all(work.recording()).unwrap();
        std::fs::write(work.recording().join(MIC), pcm16_le(mic)).unwrap();
        std::fs::write(work.recording().join(SYSTEM), pcm16_le(system)).unwrap();
        work.close_recording().unwrap();
    }

    fn setup() -> (tempfile::TempDir, Store, Working, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let id = ids::uuid().unwrap();
        let doc = Stored::new(id.clone(), at("2026-12-29T14:30:00+03:00"));
        store.create(doc).unwrap();
        let work = Working::new(dir.path(), &id);
        std::fs::create_dir_all(work.dir()).unwrap();
        (dir, store, work, id)
    }

    fn speakers(store: &Store, id: &str) -> Vec<(u32, String)> {
        store
            .get(id)
            .unwrap()
            .lines
            .iter()
            .map(|l| ((l.start_ms + 500) / 1000, l.speaker.clone()))
            .collect()
    }

    fn own_note() -> NoteBlock {
        NoteBlock {
            kind: NoteKind::P,
            level: 0,
            text: "Моя строка".into(),
            ai: false,
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_resumed_meeting_is_processed_as_one_and_keeps_its_names() {
        let (_dir, store, work, id) = setup();
        record(&work, &tone(30, &[1..4]), &tone(30, &[6..14, 16..26]));
        let mut fake = Fake {
            speakers: vec![segment(6.0, 14.0, "0"), segment(16.0, 26.0, "1")],
        };
        transcribe(&store, &work, &id, &mut fake, "m", Lang::Ru).unwrap();
        keep_audio(&store, &work, &id, Lang::Ru).unwrap();
        work.clean();
        assert!(!work.dir().join(MIC).exists() && work.has_sound());
        assert_eq!(
            speakers(&store, &id),
            [(1, "me".into()), (6, "1".into()), (16, "2".into())]
        );
        store
            .update(&id, |d| {
                d.speakers.insert("2".into(), "Анна".into());
                d.notes = vec![own_note()];
                d.resumed.push(MeetingResumed {
                    at_ms: d.duration_ms,
                    at: String::new(),
                });
                true
            })
            .unwrap();

        // Goes on: the second voice speaks first this time.
        record(&work, &tone(20, &[]), &tone(20, &[2..10, 12..18]));
        fake.speakers = vec![
            segment(6.0, 14.0, "7"),
            segment(16.0, 26.0, "3"),
            segment(32.0, 40.0, "3"),
            segment(42.0, 48.0, "9"),
        ];
        transcribe(&store, &work, &id, &mut fake, "m", Lang::Ru).unwrap();
        let doc = store.get(&id).unwrap();
        assert_eq!(doc.duration_ms, 50_000);
        assert_eq!(doc.resumed[0].at_ms, 30_000);
        assert_eq!(doc.notes, [own_note()]);
        assert_eq!(
            speakers(&store, &id),
            [
                (1, "me".into()),
                (6, "1".into()),
                (16, "2".into()),
                (32, "2".into()),
                (42, "3".into())
            ]
        );
        assert_eq!(doc.speakers["2"], "Анна");
        keep_audio(&store, &work, &id, Lang::Ru).unwrap();
        let folder = store.folder(&id).unwrap();
        let mix = crate::file_transcription::decode_file(&folder.join("Аудио.m4a")).unwrap();
        assert!((mix.len() as f32 / SAMPLE_RATE as f32 - 50.0).abs() < 0.3);
    }

    #[test]
    fn a_question_to_the_app_is_not_in_the_transcript() {
        let (_dir, store, work, id) = setup();
        // Not at the same time: two equal tones are an echo to the filter.
        record(&work, &tone(20, &[2..4, 10..13]), &tone(20, &[15..19]));
        store
            .update(&id, |doc| {
                doc.questions.begin(9_500);
                doc.questions.end(13_200);
                false
            })
            .unwrap();
        let mut fake = Fake {
            speakers: vec![segment(15.0, 19.0, "0")],
        };
        transcribe(&store, &work, &id, &mut fake, "m", Lang::Ru).unwrap();
        assert_eq!(speakers(&store, &id), [(2, "me".into()), (15, "1".into())]);
    }

    #[test]
    fn without_the_old_sound_only_the_new_part_is_processed() {
        let (_dir, store, work, id) = setup();
        record(&work, &tone(20, &[]), &tone(20, &[2..10]));
        let mut fake = Fake {
            speakers: vec![segment(2.0, 10.0, "0")],
        };
        transcribe(&store, &work, &id, &mut fake, "m", Lang::Ru).unwrap();
        let before = store.get(&id).unwrap().lines.clone();
        work.delete_all();
        assert!(!work.has_sound());

        std::fs::create_dir_all(work.dir()).unwrap();
        store
            .update(&id, |d| {
                d.sound_from_ms = d.duration_ms;
                d.speakers.insert("1".into(), "Анна".into());
                false
            })
            .unwrap();
        // The draft of the new part called somebody "2", and she was named.
        work.append_live(&[MeetingLine {
            speaker: "2".into(),
            start_ms: 24_000,
            end_ms: 29_000,
            text: "?".into(),
        }])
        .unwrap();
        store
            .update(&id, |d| {
                d.speakers.insert("2".into(), "Олег".into());
                true
            })
            .unwrap();
        record(&work, &tone(15, &[]), &tone(15, &[4..9]));
        fake.speakers = vec![segment(4.0, 9.0, "0")];
        transcribe(&store, &work, &id, &mut fake, "m", Lang::Ru).unwrap();
        let doc = store.get(&id).unwrap();
        assert_eq!(doc.lines[..before.len()], before);
        assert_eq!(speakers(&store, &id), [(2, "1".into()), (24, "2".into())]);
        assert_eq!(doc.duration_ms, 35_000);
        assert_eq!((&*doc.speakers["1"], &*doc.speakers["2"]), ("Анна", "Олег"));
        assert!(work.live_lines().is_empty());
    }

    /// A click in the raw track is at the same sample after a round trip.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_kept_track_is_decoded_to_the_same_place() {
        let (_dir, _store, work, _id) = setup();
        let noise = |seed: usize| -> Vec<f32> {
            let mut state = seed as u32;
            (0..12 * SAMPLE_RATE)
                .map(|i| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let white = (state >> 16) as f32 / 65_536.0 - 0.5;
                    // Bursts: an envelope that is easy to align.
                    if (i / 4000) % 3 == 0 {
                        white * 0.6
                    } else {
                        0.0
                    }
                })
                .collect()
        };
        let sound = noise(7);
        record(&work, &sound, &sound);
        work.assemble(decode_kept).unwrap();
        work.keep(|s, out| meeting_capture::write_m4a(s, &[], out).map_err(|e| e.to_string()))
            .unwrap();
        work.clean();
        // An empty part, only to have the kept sound taken out again.
        record(&work, &[], &[]);
        work.assemble(decode_kept).unwrap();
        let track = Track::open(&work.dir().join(MIC)).unwrap();
        assert_eq!(track.len(), sound.len());
        let back = track.read(0..track.len()).unwrap();
        // How loud each millisecond is, compared at every shift.
        let envelope =
            |s: &[f32]| -> Vec<f32> { s.chunks(16).map(crate::cloud::audio::rms).collect() };
        let (a, b) = (envelope(&sound), envelope(&back));
        let score = |shift: i32| -> f32 {
            (500..a.len() as i32 - 500)
                .map(|i| a[i as usize] * b.get((i + shift) as usize).copied().unwrap_or(0.0))
                .sum()
        };
        let best = (-300..300)
            .max_by(|&x, &y| score(x).total_cmp(&score(y)))
            .unwrap();
        assert!(best.abs() <= 2, "{best} ms");
    }
}
