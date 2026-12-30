//! GigaAM VAD: the Conformer speech detector published with GigaAM v4.
//!
//! Unlike Silero and Earshot it judges audio in independent 10-second windows,
//! so it can't gate a live stream frame by frame. It runs over a finished
//! recording or a decoded file and returns the parts worth transcribing.
//!
//! Features, thresholds and the cutting rules follow `gigaam/vad_utils.py` and
//! `gigaam/preprocess.py` in github.com/salute-developers/GigaAM (MIT).

use anyhow::{anyhow, Result};
use ort::session::{builder::GraphOptimizationLevel, Session};
use ort::value::Tensor;
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::ops::{ControlFlow, Range};
use std::path::Path;
use std::sync::Arc;

const SAMPLE_RATE: usize = 16_000;
const N_FFT: usize = 320;
const HOP: usize = 160;
const N_MELS: usize = 64;
/// Feature frames per probability: 4 × 10 ms.
const SUBSAMPLING: usize = 4;
/// Samples covered by one probability (40 ms).
const STEP_SAMPLES: usize = SUBSAMPLING * HOP;
/// Feature frames in one 10-second model window.
const WINDOW_FRAMES: usize = 1000;
/// Windows per model call; bounds memory on long files.
const BATCH_WINDOWS: usize = 8;

/// Speech starts at this probability…
const THRESHOLD: f32 = 0.5;
/// …and a pause starts below this one.
const NEG_THRESHOLD: f32 = 0.35;
const STEPS_PER_SEC: f64 = (SAMPLE_RATE / STEP_SAMPLES) as f64;
const MIN_SPEECH_SECS: f64 = 0.1;
/// 100 ms of silence, in 40 ms steps rounded up.
const MIN_SILENCE_STEPS: usize = 3;
/// Speech parts separated by at most this much stay together.
const MERGE_GAP_SECS: f64 = 0.7;
/// Audio kept on both sides of a part.
const PAD_SECS: f64 = 0.2;

pub struct GigaAmVad {
    session: Session,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    /// `N_MELS` rows of `N_FFT / 2 + 1` weights.
    mel: Vec<Vec<f32>>,
}

impl GigaAmVad {
    pub fn new(model_path: &Path) -> Result<Self> {
        let session = Session::builder()
            .map_err(|e| anyhow!("ort session builder: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| anyhow!("ort optimization level: {e}"))?
            .commit_from_file(model_path)
            .map_err(|e| anyhow!("failed to load {}: {e}", model_path.display()))?;
        Ok(Self {
            session,
            fft: FftPlanner::new().plan_fft_forward(N_FFT),
            window: (0..N_FFT)
                .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N_FFT as f32).cos())
                .collect(),
            mel: mel_filterbank(),
        })
    }

    /// Speech probability for every 40 ms of 16 kHz mono audio. `progress` gets
    /// the fraction done and may cancel (`Break` → `None`).
    pub fn speech_probs(
        &mut self,
        samples: &[f32],
        progress: &mut dyn FnMut(f32) -> ControlFlow<()>,
    ) -> Result<Option<Vec<f32>>> {
        if samples.len() < N_FFT {
            return Ok(Some(Vec::new()));
        }
        let frames = (samples.len() - N_FFT) / HOP + 1;
        let mut probs = Vec::with_capacity(frames.div_ceil(SUBSAMPLING));
        let mut start = 0;
        while start < frames {
            if progress(start as f32 / frames as f32).is_break() {
                return Ok(None);
            }
            // Whole windows go in batches; the shorter tail goes alone.
            let whole = ((frames - start) / WINDOW_FRAMES).min(BATCH_WINDOWS);
            let (batch, len) = if whole > 0 {
                (whole, WINDOW_FRAMES)
            } else {
                (1, frames - start)
            };
            self.infer(samples, start, batch, len, &mut probs)?;
            start += batch * len;
        }
        Ok(Some(probs))
    }

    /// Runs `batch` windows of `len` feature frames from frame `start`.
    fn infer(
        &mut self,
        samples: &[f32],
        start: usize,
        batch: usize,
        len: usize,
        probs: &mut Vec<f32>,
    ) -> Result<()> {
        let mut features = vec![0.0f32; batch * N_MELS * len];
        let mut spectrum = vec![Complex::new(0.0f32, 0.0); N_FFT];
        let mut scratch = vec![Complex::new(0.0f32, 0.0); self.fft.get_inplace_scratch_len()];
        let mut power = [0.0f32; N_FFT / 2 + 1];
        for frame in 0..batch * len {
            let at = (start + frame) * HOP;
            for ((bin, sample), weight) in spectrum
                .iter_mut()
                .zip(&samples[at..at + N_FFT])
                .zip(&self.window)
            {
                *bin = Complex::new(sample * weight, 0.0);
            }
            self.fft.process_with_scratch(&mut spectrum, &mut scratch);
            for (p, bin) in power.iter_mut().zip(&spectrum) {
                *p = bin.norm_sqr();
            }
            let window_start = frame / len * N_MELS * len;
            for (m, filter) in self.mel.iter().enumerate() {
                let energy: f32 = filter.iter().zip(&power).map(|(w, p)| w * p).sum();
                features[window_start + m * len + frame % len] = energy.clamp(1e-9, 1e9).ln();
            }
        }

        let features = Tensor::from_array(([batch, N_MELS, len], features))
            .map_err(|e| anyhow!("GigaAM VAD features: {e}"))?;
        let lengths = Tensor::from_array(([batch], vec![len as i64; batch]))
            .map_err(|e| anyhow!("GigaAM VAD lengths: {e}"))?;
        let outputs = self
            .session
            .run(ort::inputs!["features" => features, "lengths" => lengths])
            .map_err(|e| anyhow!("GigaAM VAD inference: {e}"))?;
        let (_, logits) = outputs["logits"]
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow!("GigaAM VAD output: {e}"))?;
        // NaN would silently read as "no speech" and drop the user's words.
        if logits.iter().any(|l| !l.is_finite()) {
            anyhow::bail!("GigaAM VAD returned a non-finite score");
        }
        probs.extend(logits.iter().map(|l| 1.0 / (1.0 + (-l).exp())));
        Ok(())
    }

    /// `samples` without the long pauses: speech parts with their padding,
    /// joined. Empty when no speech was found.
    pub fn keep_speech(&mut self, samples: &[f32]) -> Result<Vec<f32>> {
        let probs = self
            .speech_probs(samples, &mut |_| ControlFlow::Continue(()))?
            .unwrap_or_default();
        Ok(speech_chunks(&probs, samples.len(), f64::INFINITY)
            .into_iter()
            .flat_map(|range| samples[range].iter().copied())
            .collect())
    }
}

/// Triangular HTK mel filters from 0 to 8 kHz, not normalized (torchaudio's
/// `MelSpectrogram` defaults).
fn mel_filterbank() -> Vec<Vec<f32>> {
    let to_mel = |hz: f64| 2595.0 * (1.0 + hz / 700.0).log10();
    let to_hz = |mel: f64| 700.0 * (10f64.powf(mel / 2595.0) - 1.0);
    let nyquist = SAMPLE_RATE as f64 / 2.0;
    let edges: Vec<f64> = (0..N_MELS + 2)
        .map(|i| to_hz(to_mel(nyquist) * i as f64 / (N_MELS + 1) as f64))
        .collect();
    edges
        .windows(3)
        .map(|e| {
            (0..=N_FFT / 2)
                .map(|bin| {
                    let hz = bin as f64 * SAMPLE_RATE as f64 / N_FFT as f64;
                    let up = (hz - e[0]) / (e[1] - e[0]);
                    let down = (e[2] - hz) / (e[2] - e[1]);
                    up.min(down).max(0.0) as f32
                })
                .collect()
        })
        .collect()
}

/// Speech intervals in seconds, with hysteresis between the two thresholds.
fn speech_intervals(probs: &[f32], duration: f64) -> Vec<(f64, f64)> {
    let secs = |step: usize| step as f64 / STEPS_PER_SEC;
    let mut speech = Vec::new();
    let mut start: Option<usize> = None;
    let mut pause: Option<usize> = None;
    for (step, &prob) in probs.iter().enumerate() {
        if prob >= THRESHOLD {
            pause = None;
            start.get_or_insert(step);
        } else if let (true, Some(from)) = (prob < NEG_THRESHOLD, start) {
            let to = *pause.get_or_insert(step);
            if step - to + 1 >= MIN_SILENCE_STEPS {
                if secs(to) - secs(from) > MIN_SPEECH_SECS {
                    speech.push((secs(from), secs(to)));
                }
                start = None;
                pause = None;
            }
        }
    }
    if let Some(from) = start {
        if duration - secs(from) > MIN_SPEECH_SECS {
            speech.push((secs(from), duration));
        }
    }
    speech
}

/// Cuts speech longer than `limit` where the probability is lowest, at least
/// `margin` from its ends and without needing more parts than necessary.
fn min_prob_cuts(start: f64, end: f64, probs: &[f32], limit: f64, margin: f64) -> Vec<f64> {
    if end - start <= limit {
        return Vec::new();
    }
    let parts = ((end - start) / limit).ceil();
    let first = ((start + margin) * STEPS_PER_SEC - 1e-9).ceil() as usize;
    let last = (((end - margin) * STEPS_PER_SEC - 1e-9).ceil() as usize).min(probs.len());
    let cut = (first..last)
        .filter(|&k| {
            let at = k as f64 / STEPS_PER_SEC;
            ((at - start) / limit).ceil() + ((end - at) / limit).ceil() == parts
        })
        .min_by(|&a, &b| probs[a].total_cmp(&probs[b]));
    match cut {
        Some(k) => {
            let at = k as f64 / STEPS_PER_SEC;
            let mut cuts = min_prob_cuts(start, at, probs, limit, margin);
            cuts.push(at);
            cuts.extend(min_prob_cuts(at, end, probs, limit, margin));
            cuts
        }
        None => (1..parts as usize)
            .map(|q| start + (end - start) * q as f64 / parts)
            .collect(),
    }
}

/// Sample ranges to transcribe, each at most `limit_secs` long. Parts split by
/// short pauses stay together; a group over the limit is cut in the middle of
/// its longest pause.
pub fn speech_chunks(probs: &[f32], total_samples: usize, limit_secs: f64) -> Vec<Range<usize>> {
    let total = total_samples as f64 / SAMPLE_RATE as f64;
    let inner = limit_secs - (2.0 * PAD_SECS).max(MERGE_GAP_SECS) - 1e-3;
    let margin = 0.1 * limit_secs;

    let mut parts: Vec<(f64, f64)> = Vec::new();
    for (start, end) in speech_intervals(probs, total) {
        let mut from = start;
        for cut in min_prob_cuts(start, end, probs, inner, margin) {
            parts.push((from, cut));
            from = cut;
        }
        parts.push((from, end));
    }

    let mut chunks: Vec<(f64, f64)> = Vec::new();
    for group in parts.chunk_by(|a, b| b.0 - a.1 <= MERGE_GAP_SECS + 1e-9) {
        let mut start = (group[0].0 - PAD_SECS).max(0.0);
        let end = (group[group.len() - 1].1 + PAD_SECS).min(total);
        let mut next = 0;
        while end - start > limit_secs + 1e-9 {
            // (pause length, pause middle, part before it); later wins a tie.
            let longest = (next..group.len() - 1)
                .map(|m| {
                    let (a, b) = (group[m].1, group[m + 1].0);
                    (b - a, (a + b) / 2.0, m)
                })
                .take_while(|(_, middle, _)| middle - start <= limit_secs + 1e-9)
                .max_by(|a, b| a.0.total_cmp(&b.0));
            let Some((_, middle, m)) = longest else {
                break;
            };
            chunks.push((start, middle));
            start = middle;
            next = m + 1;
        }
        chunks.push((start, end));
    }

    let sample = |secs: f64| ((secs * SAMPLE_RATE as f64).round() as usize).min(total_samples);
    chunks
        .into_iter()
        .map(|(start, end)| sample(start)..sample(end))
        .filter(|range| !range.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> GigaAmVad {
        GigaAmVad::new(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/models/gigaam_vad.onnx"),
        )
        .expect("bundled model loads")
    }

    /// `(probability, seconds)` runs as 40 ms steps.
    fn probs(runs: &[(f32, f64)]) -> Vec<f32> {
        runs.iter()
            .flat_map(|&(p, secs)| std::iter::repeat_n(p, (secs * STEPS_PER_SEC).round() as usize))
            .collect()
    }

    fn chunks(runs: &[(f32, f64)], limit: f64) -> Vec<(f64, f64)> {
        let p = probs(runs);
        speech_chunks(&p, p.len() * STEP_SAMPLES, limit)
            .into_iter()
            .map(|r| {
                let secs = |s: usize| (s as f64 / SAMPLE_RATE as f64 * 1000.0).round() / 1000.0;
                (secs(r.start), secs(r.end))
            })
            .collect()
    }

    #[test]
    fn short_pauses_merge_and_long_ones_split() {
        let runs = [
            (0.0, 1.0),
            (0.9, 1.0),
            (0.0, 0.6),
            (0.9, 1.0),
            (0.0, 2.0),
            (0.9, 1.0),
            (0.0, 1.0),
        ];
        assert_eq!(chunks(&runs, 30.0), vec![(0.8, 3.8), (5.4, 6.8)]);
    }

    #[test]
    fn uncertain_audio_continues_speech_but_does_not_start_it() {
        assert_eq!(
            chunks(
                &[(0.0, 1.0), (0.4, 1.0), (0.9, 1.0), (0.4, 1.0), (0.0, 1.0)],
                30.0
            ),
            vec![(1.8, 4.2)]
        );
    }

    #[test]
    fn blips_and_silence_have_no_chunks() {
        assert!(chunks(&[(0.0, 1.0), (0.9, 0.08), (0.0, 1.0)], 30.0).is_empty());
        assert!(speech_chunks(&[], 0, 30.0).is_empty());
    }

    #[test]
    fn long_group_is_cut_in_its_longest_pause() {
        let runs = [
            (0.9, 12.0),
            (0.0, 0.2),
            (0.9, 6.0),
            (0.0, 0.6),
            (0.9, 8.0),
            (0.0, 0.2),
            (0.9, 9.0),
        ];
        assert_eq!(chunks(&runs, 30.0), vec![(0.0, 18.5), (18.5, 36.0)]);
    }

    #[test]
    fn speech_without_pauses_is_cut_where_speech_is_least_likely() {
        let runs = [(0.9, 20.0), (0.6, 0.04), (0.9, 24.96)];
        let cut = chunks(&runs, 30.0);
        assert_eq!(cut, vec![(0.0, 20.0), (20.0, 45.0)]);
    }

    #[test]
    fn silence_and_tiny_input_are_dropped() {
        let mut vad = model();
        assert!(vad.keep_speech(&[]).unwrap().is_empty());
        assert!(vad.keep_speech(&[0.0; 100]).unwrap().is_empty());
        assert!(vad
            .keep_speech(&vec![0.0; SAMPLE_RATE * 12])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn progress_can_cancel() {
        let audio = vec![0.0; SAMPLE_RATE * 12];
        let probs = model().speech_probs(&audio, &mut |_| ControlFlow::Break(()));
        assert!(probs.unwrap().is_none());
    }

    /// Reference values: torchaudio features and onnxruntime on the same
    /// signal, a chirp with a vowel-like harmonic stack (see `test_signal`).
    #[test]
    fn matches_the_reference_implementation() {
        let audio = test_signal();
        let probs = model()
            .speech_probs(&audio, &mut |_| ControlFlow::Continue(()))
            .unwrap()
            .unwrap();
        assert_eq!(probs.len(), REFERENCE_STEPS);
        for &(step, expected) in REFERENCE {
            assert!(
                (probs[step] - expected).abs() < 1e-3,
                "step {step}: {} vs {expected}",
                probs[step]
            );
        }
    }

    /// 12 s, so both a whole window and a tail are covered.
    fn test_signal() -> Vec<f32> {
        (0..SAMPLE_RATE * 12)
            .map(|n| {
                let t = n as f64 / SAMPLE_RATE as f64;
                let syllable = (std::f64::consts::TAU * 2.0 * t).sin().max(0.0);
                let active = (t % 4.0) < 2.5;
                let phase = std::f64::consts::TAU * (120.0 * t + 8.0 * (3.0 * t).sin());
                let voice: f64 = (1..=20)
                    .map(|h| {
                        let hz = 120.0 * h as f64;
                        let formants = (-((hz - 700.0) / 200.0).powi(2)).exp()
                            + 0.6 * (-((hz - 1200.0) / 250.0).powi(2)).exp()
                            + 0.05;
                        formants * (phase * h as f64).sin()
                    })
                    .sum();
                (if active { 0.1 * syllable * voice } else { 0.0 }) as f32
            })
            .collect()
    }

    include!("gigaam_reference.rs");
}
