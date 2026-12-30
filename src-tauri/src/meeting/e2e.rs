//! End to end with real models: two WAV tracks → speaker model, GigaAM VAD and
//! GigaAM → Markdown and audio files. Run with
//! `cargo test --lib meeting::e2e -- --ignored --nocapture`.
//!
//! The speech is made with `say`. GigaAM comes from the Hugging Face cache,
//! the speaker model is downloaded into `target/meeting-e2e` by the app's own
//! downloader (108 MB, once).

use super::feed::{LiveFeed, LiveModels};
use super::files::{self, Document, SummaryState};
use super::pipeline::{self, Speech};
use super::processing::{self, mix_audio};
use super::store::{tests::at, tests::store, Stored};
use super::strings::Lang;
use super::tracks::{Track, MIC, SAMPLE_RATE, SYSTEM};
use super::transcript::render;
use super::types::{MeetingLine, MeetingLiveState, NoteBlock, NoteKind};
use super::working::Working;
use super::{ids, speakers};
use crate::audio_toolkit::vad::{speech_chunks, GigaAmVad};
use crate::file_transcription::{decode_file, turns::SpeakerSegment};
use crate::settings::MeetingFormat;
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};

struct Real {
    vad: GigaAmVad,
    session: transcribe_cpp::Session,
    speakers: PathBuf,
}

impl Speech for Real {
    fn find_speech(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, String> {
        let probs = self
            .vad
            .speech_probs(samples, &mut |_| ControlFlow::Continue(()))
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        Ok(speech_chunks(&probs, samples.len(), 30.0))
    }

    fn transcribe(&mut self, samples: Vec<f32>) -> Result<String, String> {
        self.session
            .run(&samples, &Default::default())
            .map(|t| t.text)
            .map_err(|e| e.to_string())
    }

    fn speakers(&mut self, system: &Track) -> Option<Vec<SpeakerSegment>> {
        Some(speakers::compute(&self.speakers, system.path(), false).unwrap())
    }
}

/// Speaks `lines` of (voice, start in seconds, text) into a WAV file.
pub(crate) fn say(dir: &Path, name: &str, lines: &[(&str, usize, &str)], secs: usize) -> PathBuf {
    let mut track = vec![0.0f32; secs * SAMPLE_RATE];
    for (i, (voice, at, text)) in lines.iter().enumerate() {
        let aiff = dir.join(format!("{name}-{i}.aiff"));
        let status = std::process::Command::new("say")
            .args(["-v", voice, "-o"])
            .arg(&aiff)
            .arg(text)
            .status()
            .unwrap();
        assert!(status.success());
        let speech = decode_file(&aiff).unwrap();
        let start = at * SAMPLE_RATE;
        assert!(start + speech.len() <= track.len(), "{text} does not fit");
        for (out, sample) in track[start..].iter_mut().zip(speech) {
            *out += sample * 0.7;
        }
    }
    let wav = dir.join(format!("{name}.wav"));
    crate::audio_toolkit::save_wav_file(&wav, &track).unwrap();
    wav
}

/// GigaAM v4 in the Hugging Face cache.
pub(crate) fn gigaam() -> PathBuf {
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    let snapshots = home
        .join(".cache/huggingface/hub/models--handy-computer--gigaam-v4-e2e-rnnt-gguf/snapshots");
    std::fs::read_dir(snapshots)
        .expect("GigaAM v4 is downloaded")
        .flatten()
        .flat_map(|s| std::fs::read_dir(s.path()).unwrap().flatten())
        .map(|f| f.path())
        .find(|f| f.extension().is_some_and(|e| e == "gguf"))
        .expect("GigaAM v4 is downloaded")
}

#[test]
#[ignore = "needs GigaAM weights, `say` and a 108 MB download"]
fn two_wav_tracks_become_a_markdown_file() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cache = manifest.join("target/meeting-e2e");
    std::fs::create_dir_all(&cache).unwrap();
    let speakers = speakers::fetch_for_tests(&cache).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let mic = say(
        dir.path(),
        "mic",
        &[
            ("Milena", 1, "Давайте начнём с даты запуска сайта."),
            (
                "Milena",
                24,
                "Хорошо, тогда анимацию убираем из первой версии.",
            ),
        ],
        32,
    );
    let system = say(
        dir.path(),
        "system",
        &[
            ("Milena", 7, "По разработке мы успеваем к пятнице."),
            (
                "Daniel",
                14,
                "I will send the final prices to everyone tomorrow morning.",
            ),
        ],
        32,
    );
    // The recorder's own format.
    for (wav, name) in [(mic, MIC), (system, SYSTEM)] {
        let samples = decode_file(&wav).unwrap();
        std::fs::write(
            dir.path().join(name),
            crate::cloud::audio::pcm16_le(&samples),
        )
        .unwrap();
    }

    transcribe_cpp::init_backends_default().unwrap();
    let mut models = Real {
        vad: GigaAmVad::new(&manifest.join("resources/models/gigaam_vad.onnx")).unwrap(),
        session: transcribe_cpp::Model::load(gigaam())
            .unwrap()
            .session()
            .unwrap(),
        speakers,
    };
    let transcript = pipeline::transcribe(
        dir.path(),
        &mut models,
        "gigaam",
        Vec::new(),
        meeting_capture::cancel_echo,
    )
    .unwrap();
    let transcript = render(&transcript, &Default::default(), Lang::Ru);

    let started_at = chrono::DateTime::parse_from_rfc3339("2026-12-29T14:30:00+03:00").unwrap();
    let title = Lang::Ru.default_title(&started_at);
    let text = Document {
        title: &title,
        started_at: &started_at,
        duration_secs: 32,
        notes: &[],
        summary_state: SummaryState::Off,
        transcript: &transcript,
    }
    .render(MeetingFormat::Md, Lang::Ru);
    let file = files::reserve(dir.path(), &files::file_stem(&title), "md").unwrap();
    files::write_atomically(&file, text.as_bytes(), false).unwrap();
    let written = std::fs::read_to_string(&file).unwrap();
    println!("{}\n{written}", file.display());

    assert!(file.ends_with("Встреча 29 декабря, 14.30.md"));
    let at = |needle: &str| {
        written
            .to_lowercase()
            .find(needle)
            .unwrap_or_else(|| panic!("no «{needle}»"))
    };
    assert!(at("даты запуска") < at("разработке"));
    assert!(at("разработке") < at("анимацию"));
    assert_eq!(written.matches("] Я: ").count(), 2);
    assert!(written.contains("Спикер 1:") && written.contains("Спикер 2:"));

    let audio = dir.path().join("mix.m4a");
    let ext = mix_audio(dir.path(), &audio).unwrap();
    println!("audio: {ext}, {} bytes", audio.metadata().unwrap().len());
    let mix = decode_file(&audio).unwrap();
    assert!((mix.len() as f32 / SAMPLE_RATE as f32 - 32.0).abs() < 0.5);
}

fn models(speakers: &Path) -> Real {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    Real {
        vad: GigaAmVad::new(&manifest.join("resources/models/gigaam_vad.onnx")).unwrap(),
        session: transcribe_cpp::Model::load(gigaam())
            .unwrap()
            .session()
            .unwrap(),
        speakers: speakers.to_path_buf(),
    }
}

/// Writes both tracks into the folder of a recording at their real speed, with
/// the live transcript following them. Returns every change it reported with
/// the time of the recording, in seconds.
fn play(
    work: &Working,
    base_ms: u32,
    first_speaker: u32,
    speakers: &Path,
    mic: &[f32],
    system: &[f32],
) -> Vec<(f32, Vec<MeetingLine>, bool)> {
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    std::fs::create_dir_all(work.recording()).unwrap();
    let mut files =
        [MIC, SYSTEM].map(|name| std::fs::File::create(work.recording().join(name)).unwrap());
    let found = LiveModels {
        gigaam: gigaam(),
        vad: Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/models/gigaam_vad.onnx"),
        speakers: Some(speakers.to_path_buf()),
    };
    let started = Arc::new(Mutex::new(Instant::now()));
    let ready = Arc::new(Mutex::new(false));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let feed = {
        let (started, ready, seen) = (started.clone(), ready.clone(), seen.clone());
        LiveFeed::start(
            work.clone(),
            base_ms,
            first_speaker,
            Default::default(),
            move || Some(found.clone()),
            move |lines, shown| {
                *ready.lock().unwrap() |= shown.state == MeetingLiveState::Ok;
                assert_ne!(shown.state, MeetingLiveState::Failed);
                let at = started.lock().unwrap().elapsed().as_secs_f32();
                seen.lock()
                    .unwrap()
                    .push((at, lines, shown.draft.is_some()));
            },
        )
        .unwrap()
    };
    let waiting = Instant::now();
    while !*ready.lock().unwrap() {
        assert!(waiting.elapsed() < Duration::from_secs(60), "not loaded");
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("loaded in {:.1} s", waiting.elapsed().as_secs_f32());
    let begin = Instant::now();
    *started.lock().unwrap() = begin;
    const STEP: usize = SAMPLE_RATE / 10;
    for (i, (a, b)) in mic.chunks(STEP).zip(system.chunks(STEP)).enumerate() {
        let due = begin + Duration::from_millis(100 * (i as u64 + 1));
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        for (file, samples) in files.iter_mut().zip([a, b]) {
            file.write_all(&crate::cloud::audio::pcm16_le(samples))
                .unwrap();
        }
    }
    std::thread::sleep(Duration::from_secs(3));
    feed.stop();
    work.close_recording().unwrap();
    let seen = seen.lock().unwrap().clone();
    seen
}

fn numbered(lines: &[MeetingLine]) -> Vec<&str> {
    lines.iter().map(|l| l.speaker.as_str()).collect()
}

/// A meeting from the first word to the end of its second part, everything but
/// the recorder: the live transcript follows growing files, the recording is
/// processed, goes on, and is processed as one.
///
/// Needs the app itself (`cargo build`): the live transcript is a process.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs GigaAM weights, `say`, a 108 MB download and `cargo build`"]
fn a_meeting_is_followed_live_and_resumed() {
    let cache = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/meeting-e2e");
    std::fs::create_dir_all(&cache).unwrap();
    let speaker_model = speakers::fetch_for_tests(&cache).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let speech = |name: &str, lines: &[(&str, usize, &str)], secs| {
        decode_file(&say(dir.path(), name, lines, secs)).unwrap()
    };
    // The other side is also heard by the microphone, later and quieter.
    let with_echo = |mic: Vec<f32>, system: &[f32]| -> Vec<f32> {
        let delay = SAMPLE_RATE * 80 / 1000;
        mic.iter()
            .enumerate()
            .map(|(i, s)| {
                s + if i < delay {
                    0.0
                } else {
                    system[i - delay] * 0.15
                }
            })
            .collect()
    };
    const HER: &str = "По разработке мы успеваем к пятнице, осталось проверить оплату и формы.";
    const HIM: &str = "I will send the final prices to everyone tomorrow morning, before the call.";
    let system1 = speech("s1", &[("Milena", 7, HER), ("Daniel", 16, HIM)], 30);
    let mic1 = with_echo(
        speech(
            "m1",
            &[("Milena", 1, "Давайте начнём с даты запуска сайта.")],
            30,
        ),
        &system1,
    );

    let store = store(dir.path());
    let id = ids::uuid().unwrap();
    let doc = Stored::new(id.clone(), at("2026-12-29T14:30:00+03:00"));
    store.create(doc).unwrap();
    let work = Working::new(dir.path(), &id);

    let seen = play(&work, 0, 1, &speaker_model, &mic1, &system1);
    let live = work.live_lines();
    for line in &live {
        println!("live {} {}: {}", line.start_ms, line.speaker, line.text);
    }
    assert!(seen.iter().any(|(_, _, draft)| *draft), "no drafts");
    assert_eq!(numbered(&live), ["me", "1", "2"], "each once, no echo");
    for line in &live {
        let shown = seen
            .iter()
            .find(|(_, lines, _)| lines.iter().any(|l| l.start_ms == line.start_ms))
            .unwrap()
            .0;
        let late = shown - line.end_ms as f32 / 1000.0;
        println!("final text {late:.1} s after the phrase");
        assert!(late < 4.0, "{late} s");
    }
    // Named while the meeting is recorded.
    store
        .update(&id, |d| {
            d.speakers.insert("2".into(), "Дэниел".into());
            d.notes = vec![NoteBlock {
                kind: NoteKind::P,
                level: 0,
                text: "Моя строка".into(),
                ai: false,
            }];
            true
        })
        .unwrap();

    transcribe_cpp::init_backends_default().unwrap();
    let mut real = models(&speaker_model);
    let mut process = || {
        let started = std::time::Instant::now();
        processing::transcribe(&store, &work, &id, &mut real, "gigaam", Lang::Ru).unwrap();
        processing::keep_audio(&store, &work, &id, Lang::Ru).unwrap();
        work.clean();
        println!("processed in {:.1} s", started.elapsed().as_secs_f32());
        store.get(&id).unwrap()
    };
    let first = process();
    assert_eq!(numbered(&first.lines), ["me", "1", "2"]);
    assert_eq!(first.speakers["2"], "Дэниел");
    assert!(work.live_lines().is_empty() && !work.dir().join(MIC).exists());

    // It goes on, and he is the first to speak.
    let system2 = speech(
        "s2",
        &[
            (
                "Daniel",
                1,
                "One more thing about the prices, we should check the discount again.",
            ),
            (
                "Milena",
                9,
                "Хорошо, тогда скидку проверим завтра вместе с договором.",
            ),
        ],
        18,
    );
    let silence = vec![0.0; system2.len()];
    let mic2 = with_echo(silence, &system2);
    let next = first.highest_speaker() + 1;
    play(
        &work,
        first.duration_ms,
        next,
        &speaker_model,
        &mic2,
        &system2,
    );
    let live = work.live_lines();
    assert!(live.iter().all(|l| l.start_ms >= first.duration_ms));
    assert!(
        !numbered(&live).contains(&"2"),
        "drafts do not take his name"
    );

    let second = process();
    let text = store
        .write_text(&id, MeetingFormat::Md, Lang::Ru)
        .and_then(|file| std::fs::read_to_string(file).map_err(|e| panic!("{e}")))
        .unwrap();
    println!("{text}");
    assert_eq!(second.duration_ms, first.duration_ms + 18_000);
    assert_eq!(numbered(&second.lines), ["me", "1", "2", "2", "1"]);
    assert_eq!(text.matches("] Дэниел: ").count(), 1, "one paragraph");
    assert!(text.contains("Моя строка"));
    // The old part, decoded from the kept tracks, did not move.
    for (a, b) in first.lines.iter().zip(&second.lines) {
        assert!(a.start_ms.abs_diff(b.start_ms) < 150, "{a:?} {b:?}");
    }
    let mix = decode_file(&store.folder(&id).unwrap().join("Аудио.m4a")).unwrap();
    assert!((mix.len() as f32 / SAMPLE_RATE as f32 - 48.0).abs() < 0.3);
}

/// The live transcript of a real recording that also comes back through the
/// microphone. Prints numbers only.
///
/// `MEETING_E2E_RECORDING=<audio> [MEETING_LIVE_SECS=180] cargo test --lib
/// live_process_keeps_up -- --ignored --nocapture`, after `cargo build`. The
/// echo filter is too slow without optimization: add `--config
/// profile.dev.package.meeting-capture.opt-level=3` to both.
#[test]
#[ignore = "needs MEETING_E2E_RECORDING, GigaAM weights and `cargo build`, runs in real time"]
fn live_process_keeps_up() {
    let cache = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/meeting-e2e");
    std::fs::create_dir_all(&cache).unwrap();
    let speaker_model = speakers::fetch_for_tests(&cache).unwrap();
    let secs: usize = std::env::var("MEETING_LIVE_SECS").map_or(180, |s| s.parse().unwrap());
    let recording = std::env::var("MEETING_E2E_RECORDING").expect("MEETING_E2E_RECORDING");
    let mut system = decode_file(Path::new(&recording)).unwrap();
    system.truncate(secs * SAMPLE_RATE);
    let delay = SAMPLE_RATE * 80 / 1000;
    let mic: Vec<f32> = (0..system.len())
        .map(|i| {
            if i < delay {
                0.0
            } else {
                system[i - delay] * 0.15
            }
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let work = Working::new(dir.path(), "live");
    let seen = play(&work, 0, 1, &speaker_model, &mic, &system);

    let (mut texts, mut named) = (Vec::new(), Vec::new());
    let mut known = std::collections::HashSet::new();
    for (at, lines, _) in &seen {
        for line in lines.iter().filter(|l| !l.is_mine()) {
            let late = at - line.end_ms as f32 / 1000.0;
            if known.insert(line.start_ms) {
                texts.push(late);
            }
            if line.speaker != "other" {
                named.push(late);
            }
        }
    }
    let lines = work.live_lines();
    let count = |speaker: &str| lines.iter().filter(|l| l.speaker == speaker).count();
    let report = |name: &str, late: &mut Vec<f32>| {
        late.sort_by(f32::total_cmp);
        println!(
            "{name}: median {:.1} s, max {:.1} s after the phrase",
            late[late.len() / 2],
            late[late.len() - 1]
        );
    };
    report("text", &mut texts);
    report("speaker", &mut named);
    println!(
        "{secs} s: {} lines, {} words, {} without a speaker, {} echoes taken for the owner",
        lines.len(),
        lines
            .iter()
            .map(|l| l.text.split_whitespace().count())
            .sum::<usize>(),
        count("other"),
        count("me"),
    );
    // A single one can be late: speech without a pause is cut where a pause is
    // most likely, which can be some seconds back.
    assert!(texts[texts.len() / 2] < 3.0, "the feed falls behind");
}

/// The process of the live transcript dies a few times: it comes back, and
/// after too many times the feed says that it failed.
#[test]
#[ignore = "needs GigaAM weights and `cargo build`"]
fn a_broken_live_process_starts_again() {
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let work = Working::new(dir.path(), "live");
    std::fs::create_dir_all(work.recording()).unwrap();
    for name in [MIC, SYSTEM] {
        std::fs::write(work.recording().join(name), [0u8; 64_000]).unwrap();
    }
    let found = LiveModels {
        gigaam: gigaam(),
        vad: Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/models/gigaam_vad.onnx"),
        speakers: None,
    };
    let feed = LiveFeed::start(
        work,
        0,
        1,
        Default::default(),
        move || Some(found.clone()),
        |_, _| {},
    )
    .unwrap();
    let wait = |state: MeetingLiveState| {
        let started = Instant::now();
        while feed.shown().state != state {
            assert!(started.elapsed() < Duration::from_secs(60), "{state:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    for _ in 0..3 {
        wait(MeetingLiveState::Ok);
        feed.break_process();
        wait(MeetingLiveState::Loading);
    }
    wait(MeetingLiveState::Ok);
    feed.break_process();
    wait(MeetingLiveState::Failed);
    let started = Instant::now();
    feed.stop();
    assert!(started.elapsed() < Duration::from_secs(1));
}

/// A real, long recording as the other side of a call, heard again by the
/// microphone from the speakers. Prints numbers only: the recording may be
/// private.
///
/// `MEETING_E2E_RECORDING=<audio or video> MEETING_E2E_OUT=<dir> cargo test
/// --release --lib long_recording -- --ignored --nocapture`
#[test]
#[ignore = "needs MEETING_E2E_RECORDING and GigaAM weights"]
fn long_recording_goes_through_the_whole_pipeline() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cache = manifest.join("target/meeting-e2e");
    std::fs::create_dir_all(&cache).unwrap();
    let speakers = speakers::fetch_for_tests(&cache).unwrap();
    let out = PathBuf::from(std::env::var("MEETING_E2E_OUT").expect("MEETING_E2E_OUT"));
    std::fs::create_dir_all(&out).unwrap();

    let recording = std::env::var("MEETING_E2E_RECORDING").expect("MEETING_E2E_RECORDING");
    let system = decode_file(Path::new(&recording)).unwrap();
    let delay = SAMPLE_RATE * 80 / 1000;
    let mic: Vec<f32> = (0..system.len())
        .map(|i| {
            if i < delay {
                0.0
            } else {
                system[i - delay] * 0.15
            }
        })
        .collect();
    let secs = system.len() as f32 / SAMPLE_RATE as f32;
    for (samples, name) in [(&mic, MIC), (&system, SYSTEM)] {
        std::fs::write(out.join(name), crate::cloud::audio::pcm16_le(samples)).unwrap();
    }
    drop((mic, system));

    transcribe_cpp::init_backends_default().unwrap();
    let mut models = Real {
        vad: GigaAmVad::new(&manifest.join("resources/models/gigaam_vad.onnx")).unwrap(),
        session: transcribe_cpp::Model::load(gigaam())
            .unwrap()
            .session()
            .unwrap(),
        speakers,
    };
    let started = std::time::Instant::now();
    let transcript = pipeline::transcribe(
        &out,
        &mut models,
        "gigaam",
        Vec::new(),
        meeting_capture::cancel_echo,
    )
    .unwrap();
    let transcript = render(&transcript, &Default::default(), Lang::Ru);
    println!(
        "{secs:.0} s of audio in {:.0} s, {} words, {} paragraphs, {} of them \"Я\"",
        started.elapsed().as_secs_f32(),
        transcript.split_whitespace().count(),
        transcript.split("\n\n").count(),
        transcript.matches("] Я: ").count(),
    );
    std::fs::write(out.join("transcript.txt"), &transcript).unwrap();

    let started = std::time::Instant::now();
    let audio = out.join("mix.m4a");
    let _ = std::fs::remove_file(&audio);
    let ext = mix_audio(&out, &audio).unwrap();
    println!(
        "{ext}: {:.1} MB in {:.0} s",
        audio.metadata().unwrap().len() as f32 / 1e6,
        started.elapsed().as_secs_f32()
    );
    let mix = decode_file(&audio).unwrap().len() as f32 / SAMPLE_RATE as f32;
    assert!((mix - secs).abs() < 0.5, "{mix} s of {secs} s");
}

/// Recognizes one track the way the live feed does: a phrase ends at a pause,
/// until then its text so far is recognized again every second.
struct LivePhrases {
    buffer: Vec<f32>,
    drafted_at: usize,
}

#[derive(Default)]
struct Cost {
    calls: Vec<f32>,
}

impl Cost {
    fn time<T>(&mut self, work: impl FnOnce() -> T) -> T {
        let started = std::time::Instant::now();
        let result = work();
        self.calls.push(started.elapsed().as_secs_f32());
        result
    }

    fn report(&mut self, name: &str, wall: f32) {
        self.calls.sort_by(f32::total_cmp);
        let at = |q: f32| {
            let last = self.calls.len().saturating_sub(1);
            self.calls
                .get((last as f32 * q) as usize)
                .copied()
                .unwrap_or(0.0)
                * 1000.0
        };
        let total: f32 = self.calls.iter().sum();
        println!(
            "{name}: {} calls, {total:.0} s = {:.1} % of the time, median {:.0} ms, p95 {:.0} ms, max {:.0} ms",
            self.calls.len(),
            total / wall * 100.0,
            at(0.5),
            at(0.95),
            at(1.0)
        );
    }
}

/// Memory and processor time of this process so far: (peak MB, CPU seconds).
#[cfg(unix)]
fn usage() -> (f32, f32) {
    // SAFETY: getrusage fills the struct it is given.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    let secs = |t: libc::timeval| t.tv_sec as f32 + t.tv_usec as f32 / 1e6;
    (
        usage.ru_maxrss as f32 / 1e6,
        secs(usage.ru_utime) + secs(usage.ru_stime),
    )
}

/// What the live feed costs: a recording at its real speed through the voice
/// detector, GigaAM and the speaker model at once. Prints numbers only.
///
/// `MEETING_E2E_RECORDING=<audio> [MEETING_LIVE_SECS=3600] cargo test --release
/// --lib live_feed_keeps_up -- --ignored --nocapture`
#[cfg(unix)]
#[test]
#[ignore = "needs MEETING_E2E_RECORDING and GigaAM weights, runs in real time"]
fn live_feed_keeps_up() {
    use std::time::{Duration, Instant};
    const HOP: usize = SAMPLE_RATE / 2;

    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cache = manifest.join("target/meeting-e2e");
    std::fs::create_dir_all(&cache).unwrap();
    let speakers = speakers::fetch_for_tests(&cache).unwrap();
    let recording = std::env::var("MEETING_E2E_RECORDING").expect("MEETING_E2E_RECORDING");
    let audio = std::sync::Arc::new(decode_file(Path::new(&recording)).unwrap());
    let secs: usize = std::env::var("MEETING_LIVE_SECS").map_or(3600, |s| s.parse().unwrap());
    let piece = |audio: &[f32], hop: usize| -> Vec<f32> {
        (hop * HOP..(hop + 1) * HOP)
            .map(|i| audio[i % audio.len()])
            .collect()
    };

    transcribe_cpp::init_backends_default().unwrap();
    let started = Instant::now() + Duration::from_secs(5);
    // Returns how late the work is when a piece of sound has just been spoken.
    let wait = move |hop: usize| -> f32 {
        let due = started + Duration::from_millis(500 * (hop as u64 + 1));
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        Instant::now().saturating_duration_since(due).as_secs_f32()
    };

    let who = std::thread::spawn({
        let audio = std::sync::Arc::clone(&audio);
        move || {
            let mut session = transcribe_cpp::Model::load(speakers)
                .and_then(|m| m.diarize_session())
                .unwrap();
            let preset = match std::env::var("MEETING_LIVE_PRESET").as_deref() {
                Ok("ultra") => transcribe_cpp::Nemotron3DiarPreset::UltraLowLatency,
                Ok("very") => transcribe_cpp::Nemotron3DiarPreset::VeryLowLatency,
                _ => transcribe_cpp::Nemotron3DiarPreset::LowLatency,
            };
            let mut extension = transcribe_cpp::Nemotron3DiarDiarizeOptions::default();
            extension.preset = Some(preset);
            let mut options = transcribe_cpp::DiarizeOptions::default();
            options.family = Some(transcribe_cpp::DiarizeExtension::Nemotron3Diar(extension));
            let mut stream = session.stream(&options).unwrap();
            let (mut cost, mut late, mut behind) = (Cost::default(), 0.0f32, 0i64);
            for hop in 0..secs * 2 {
                late = late.max(wait(hop));
                let update = cost.time(|| stream.feed(&piece(&audio, hop)).unwrap());
                behind = behind.max(500 * (hop as i64 + 1) - update.processed_ms);
            }
            println!("speakers are known {behind} ms after the words at the latest");
            let segments = stream.flush().unwrap().segments.len();
            (cost, late, segments)
        }
    });

    let mut vad = GigaAmVad::new(&manifest.join("resources/models/gigaam_vad.onnx")).unwrap();
    let mut session = transcribe_cpp::Model::load(gigaam())
        .unwrap()
        .session()
        .unwrap();
    let (mut found, mut drafts, mut finals) = (Cost::default(), Cost::default(), Cost::default());
    let (mut late, mut words, mut shown_after) = (0.0f32, 0, Vec::new());
    let mut live = LivePhrases {
        buffer: Vec::new(),
        drafted_at: 0,
    };
    for hop in 0..secs * 2 {
        late = late.max(wait(hop));
        let due = started + Duration::from_millis(500 * (hop as u64 + 1));
        live.buffer.extend(piece(&audio, hop));
        let chunks = found.time(|| {
            let probs = vad
                .speech_probs(&live.buffer, &mut |_| ControlFlow::Continue(()))
                .unwrap()
                .unwrap_or_default();
            speech_chunks(&probs, live.buffer.len(), 25.0)
        });
        let Some(first) = chunks.first().cloned() else {
            // Silence; the last second stays, a word may be starting in it.
            let extra = live.buffer.len().saturating_sub(SAMPLE_RATE);
            live.buffer.drain(..extra);
            live.drafted_at = 0;
            continue;
        };
        let pause = live.buffer.len() - first.end;
        if chunks.len() > 1 || pause >= SAMPLE_RATE * 6 / 10 {
            let text = finals.time(|| {
                session
                    .run(&live.buffer[first.clone()], &Default::default())
                    .unwrap()
                    .text
            });
            words += text.split_whitespace().count();
            shown_after.push(due.elapsed().as_secs_f32() + pause as f32 / SAMPLE_RATE as f32);
            live.buffer.drain(..first.end);
            live.drafted_at = 0;
        } else if live.buffer.len() >= live.drafted_at + SAMPLE_RATE {
            live.drafted_at = live.buffer.len();
            drafts.time(|| {
                session
                    .run(&live.buffer[first.clone()], &Default::default())
                    .unwrap()
            });
        }
        if (hop + 1) % 1200 == 0 {
            let (memory, cpu) = usage();
            println!(
                "{} min: peak {memory:.0} MB, CPU {cpu:.0} s",
                (hop + 1) / 120
            );
        }
    }
    let (mut who_cost, who_late, segments) = who.join().unwrap();
    let wall = secs as f32;
    found.report("voice detector", wall);
    drafts.report("drafts", wall);
    finals.report("phrases", wall);
    who_cost.report("speakers", wall);
    let (memory, cpu) = usage();
    shown_after.sort_by(f32::total_cmp);
    println!(
        "{words} words, {} phrases, {segments} speaker segments; latest start: text {late:.1} s, speakers {who_late:.1} s; \
         final text after the last word: median {:.1} s, max {:.1} s; peak {memory:.0} MB, CPU {:.0} % of one core",
        shown_after.len(),
        shown_after.get(shown_after.len() / 2).copied().unwrap_or(0.0),
        shown_after.last().copied().unwrap_or(0.0),
        cpu / wall * 100.0
    );
    assert!(late < 5.0 && who_late < 5.0, "the feed falls behind");
}

/// Tracks recorded with loud speakers and nobody near the microphone: nothing
/// may be taken for the owner, but the owner talking over it is heard.
///
/// `MEETING_E2E_ECHO=<folder with mic.pcm and system.pcm>
/// MEETING_E2E_NEAR=<16 kHz speech>`
#[test]
#[ignore = "needs MEETING_E2E_ECHO, MEETING_E2E_NEAR and the models"]
fn the_rest_of_an_echo_is_not_the_owner() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cache = manifest.join("target/meeting-e2e");
    std::fs::create_dir_all(&cache).unwrap();
    let speakers = speakers::fetch_for_tests(&cache).unwrap();
    let from = PathBuf::from(std::env::var("MEETING_E2E_ECHO").expect("MEETING_E2E_ECHO"));
    let near = std::env::var("MEETING_E2E_NEAR").expect("MEETING_E2E_NEAR");
    let near = decode_file(Path::new(&near)).unwrap();
    let echo = Track::open(&from.join(MIC)).unwrap();
    let echo = echo.read(0..echo.len()).unwrap();
    transcribe_cpp::init_backends_default().unwrap();
    let mut models = Real {
        vad: GigaAmVad::new(&manifest.join("resources/models/gigaam_vad.onnx")).unwrap(),
        session: transcribe_cpp::Model::load(gigaam())
            .unwrap()
            .session()
            .unwrap(),
        speakers,
    };
    for level in [0.0, 0.1, 0.2, 0.4] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(from.join(SYSTEM), dir.path().join(SYSTEM)).unwrap();
        let mut mic = echo.clone();
        for (m, n) in mic[14 * SAMPLE_RATE..].iter_mut().zip(&near) {
            *m += n * level;
        }
        std::fs::write(dir.path().join(MIC), crate::cloud::audio::pcm16_le(&mic)).unwrap();
        let lines = pipeline::transcribe(
            dir.path(),
            &mut models,
            "gigaam",
            Vec::new(),
            meeting_capture::cancel_echo,
        )
        .unwrap();
        let mine: Vec<&str> = lines
            .iter()
            .filter(|l| l.speaker == "me")
            .map(|l| l.text.as_str())
            .collect();
        println!("owner at {level}: {mine:?}");
        assert_eq!(mine.is_empty(), level == 0.0);
    }
}
