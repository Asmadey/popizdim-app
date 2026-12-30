//! Compares the detectors on a folder of recordings, through the same steps a
//! dictation takes. Driven by `scripts/vad_eval.py`, which builds the
//! recordings and scores the output:
//!
//! ```sh
//! VAD_EVAL_DIR=<dir with *.wav> VAD_EVAL_MODEL=<model.gguf> \
//!   cargo test --release --lib vad_eval -- --ignored --nocapture
//! ```
//!
//! Writes `results.jsonl` (text and kept audio per file and detector) and, for
//! `VAD_EVAL_PROBS=1`, raw scores to `<file>.<detector>.f32` instead.

use super::*;
use crate::audio_toolkit::read_wav_samples;
use crate::managers::audio::{EARSHOT_VAD_THRESHOLD, SILERO_VAD_THRESHOLD};
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn resource(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("resources/models")
        .join(name)
}

/// What the recorder keeps of `samples` in a dictation with this detector.
fn live_filter(detector: Box<dyn VoiceActivityDetector>, samples: &[f32]) -> Vec<f32> {
    let frame = detector.frame_samples();
    let mut vad = SmoothedVad::new(
        detector,
        frames_for_duration_ms(VAD_PREFILL_MS, frame),
        frames_for_duration_ms(VAD_OFFLINE_HANGOVER_MS, frame),
        frames_for_duration_ms(VAD_ONSET_MS, frame),
    );
    let mut kept = Vec::new();
    for chunk in samples.chunks_exact(frame) {
        if let VadFrame::Speech(speech) = vad.push_frame(chunk).expect("detector runs") {
            kept.extend_from_slice(speech);
        }
    }
    kept
}

fn write_scores(wav: &Path, detector: &str, scores: &[f32]) {
    let bytes: Vec<u8> = scores.iter().flat_map(|s| s.to_le_bytes()).collect();
    std::fs::write(wav.with_extension(format!("{detector}.f32")), bytes).unwrap();
}

#[test]
#[ignore = "needs VAD_EVAL_DIR; see the module docs"]
fn vad_eval() {
    let dir = PathBuf::from(std::env::var("VAD_EVAL_DIR").expect("VAD_EVAL_DIR"));
    let mut wavs: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "wav"))
        .collect();
    wavs.sort();
    let mut gigaam = GigaAmVad::new(&resource("gigaam_vad.onnx")).unwrap();

    if std::env::var("VAD_EVAL_PROBS").is_ok() {
        for wav in &wavs {
            let samples = read_wav_samples(wav).unwrap();
            let probs = gigaam
                .speech_probs(&samples, &mut |_| ControlFlow::Continue(()))
                .unwrap()
                .unwrap();
            write_scores(wav, "gigaam", &probs);
            let mut silero = vad_rs::Vad::new(resource("silero_vad_v4.onnx"), 16_000).unwrap();
            let scores: Vec<f32> = samples
                .chunks_exact(480)
                .map(|frame| silero.compute(frame).unwrap().prob)
                .collect();
            write_scores(wav, "silero", &scores);
            let mut detector = ::earshot::Detector::default_boxed();
            let scores: Vec<f32> = samples
                .chunks_exact(256)
                .map(|frame| {
                    let mut clamped = [0.0f32; 256];
                    for (c, s) in clamped.iter_mut().zip(frame) {
                        *c = s.clamp(-1.0, 1.0);
                    }
                    detector.predict_f32(&clamped)
                })
                .collect();
            write_scores(wav, "earshot", &scores);
        }
        return;
    }

    let model = std::env::var("VAD_EVAL_MODEL").expect("VAD_EVAL_MODEL");
    let mut asr = transcribe_cpp::Model::load(model)
        .unwrap()
        .session()
        .unwrap();
    let mut out = std::fs::File::create(dir.join("results.jsonl")).unwrap();
    for wav in &wavs {
        let samples = read_wav_samples(wav).unwrap();
        for detector in ["none", "silero", "earshot", "gigaam"] {
            let started = Instant::now();
            let mut kept = match detector {
                "none" => samples.clone(),
                "gigaam" => gigaam.keep_speech(&samples).unwrap(),
                "silero" => live_filter(
                    Box::new(
                        SileroVad::new(resource("silero_vad_v4.onnx"), SILERO_VAD_THRESHOLD)
                            .unwrap(),
                    ),
                    &samples,
                ),
                _ => live_filter(
                    Box::new(EarshotVad::new(EARSHOT_VAD_THRESHOLD).unwrap()),
                    &samples,
                ),
            };
            let vad_ms = started.elapsed().as_secs_f64() * 1000.0;
            let kept_secs = kept.len() as f64 / 16_000.0;
            // Same padding as AudioRecordingManager::stop_recording.
            if !kept.is_empty() && kept.len() < 16_000 {
                kept.resize(20_000, 0.0);
            }
            let text = if kept.is_empty() {
                String::new()
            } else {
                asr.run(&kept, &transcribe_cpp::RunOptions::default())
                    .unwrap()
                    .text
            };
            let line = serde_json::json!({
                "file": wav.file_stem().unwrap().to_string_lossy(),
                "detector": detector,
                "kept_secs": kept_secs,
                "vad_ms": vad_ms,
                "text": text,
            });
            writeln!(out, "{line}").unwrap();
        }
    }
}
