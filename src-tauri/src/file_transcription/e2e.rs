//! A recording of two voices → speaker model in its worker process → GigaAM →
//! labelled text. Needs the app's executable:
//! `cargo build && cargo test --lib file_transcription::e2e -- --ignored --nocapture`.

use super::turns::{format_transcript, speaker_count, speaker_turns, TurnText};
use super::{chunk, decode_file, TARGET_SAMPLE_RATE};
use crate::meeting::{e2e, speakers};
use std::ops::ControlFlow;
use std::path::Path;
use std::time::{Duration, Instant};

#[test]
#[ignore = "needs the built app, GigaAM weights, `say` and a 109 MB download"]
fn a_recording_of_two_voices_gets_speaker_labels() {
    let cache = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/meeting-e2e");
    std::fs::create_dir_all(&cache).unwrap();
    let model = speakers::fetch_for_tests(&cache).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let wav = e2e::say(
        dir.path(),
        "dialogue",
        &[
            ("Milena", 1, "Давайте начнём с даты запуска сайта."),
            (
                "Daniel",
                7,
                "I will send the final prices to everyone tomorrow morning.",
            ),
            ("Milena", 14, "Хорошо, тогда анимацию убираем."),
        ],
        20,
    );
    let samples = decode_file(&wav).unwrap();
    let audio = dir.path().join("audio");

    // A stop ends the worker at once and leaves no audio behind.
    let mut stopped_at = None;
    let stopped = speakers::with_track(&audio, &samples, |track| {
        let started = Instant::now();
        speakers::diarize_track(&model, track, &mut || {
            if started.elapsed() < Duration::from_millis(150) {
                return ControlFlow::Continue(());
            }
            stopped_at = Some(Instant::now());
            ControlFlow::Break(())
        })
    });
    assert_eq!(stopped.unwrap_err(), speakers::RunError::Stopped);
    assert!(stopped_at.unwrap().elapsed() < Duration::from_millis(500));
    assert!(!audio.exists());

    let started = Instant::now();
    let segments = speakers::with_track(&audio, &samples, |track| {
        speakers::diarize_track(&model, track, &mut || ControlFlow::Continue(()))
    })
    .unwrap();
    println!("{:.1?}: {segments:?}", started.elapsed());
    assert!(!audio.exists());

    let turns = speaker_turns(&segments, samples.len());
    assert_eq!(speaker_count(&turns), 2);
    transcribe_cpp::init_backends_default().unwrap();
    let mut session = transcribe_cpp::Model::load(e2e::gigaam())
        .unwrap()
        .session()
        .unwrap();
    let max_len = (chunk::MAX_CHUNK_SECS * TARGET_SAMPLE_RATE as f32) as usize;
    let texts: Vec<TurnText> = turns
        .iter()
        .map(|turn| TurnText {
            start: turn.range.start,
            speaker: turn.speaker,
            text: chunk::pack_chunks(std::slice::from_ref(&turn.range), &samples, max_len)
                .into_iter()
                .map(|range| {
                    session
                        .run(&samples[range], &Default::default())
                        .unwrap()
                        .text
                })
                .collect(),
        })
        .collect();
    let text = format_transcript(&texts, "Спикер {{n}}");
    println!("{text}");
    let paragraphs: Vec<&str> = text.split("\n\n").collect();
    assert_eq!(paragraphs.len(), 3);
    assert!(paragraphs[0].starts_with("[00:00:0") && paragraphs[0].contains("] Спикер 1: "));
    assert!(paragraphs[1].contains("] Спикер 2: "));
    assert!(paragraphs[2].contains("] Спикер 1: ") && paragraphs[2].contains("анимацию"));
}
