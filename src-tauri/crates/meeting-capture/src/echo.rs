//! Offline echo cancellation: a delay search, a partitioned frequency-domain Kalman filter for the
//! linear part of the echo, and a mild spectral suppressor for what the filter leaves.

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

const RATE: usize = crate::SAMPLE_RATE as usize;
const BLOCK: usize = 256;
const FFT: usize = 2 * BLOCK;
const BINS: usize = BLOCK + 1;
/// Echo tail covered by the filter: 24 blocks, about 380 ms.
const PARTITIONS: usize = 24;
/// The filter starts this much before the found delay, so that small delay changes stay inside it.
const LEAD: isize = 512;

/// Delay search window (8.2 s) and range. The echo comes after the sound itself; the negative part
/// only covers timestamp differences between the two devices.
const SEARCH: usize = 1 << 17;
const MIN_DELAY: isize = -(RATE as isize) / 16;
const MAX_DELAY: isize = RATE as isize * 6 / 10;
/// Correlation peak relative to its RMS over the range that counts as an echo.
const SIGNIFICANT: f32 = 9.0;
const SAME_DELAY: isize = 400;

/// How much of the start of the sound is run once in advance to converge the filter. Longer would help
/// less: the echo path at the end of it no longer fits the start.
const WARM_UP: usize = 20 * RATE;
const AUDIBLE: f32 = 0.003;

pub fn cancel(mic: &[f32], system: &[f32]) -> Vec<f32> {
    let mut out = mic.to_vec();
    let mut planner = RealFftPlanner::<f32>::new();
    for span in find_delays(mic, system, &mut planner) {
        let mut canceller = Canceller::new(&mut planner);
        let shift = span.delay - LEAD;
        // Silence teaches nothing: the other side may begin to speak minutes later.
        let speech = (span.start..span.end)
            .find(|&at| system.get(at).is_some_and(|s| s.abs() > AUDIBLE))
            .unwrap_or(span.start);
        let warm_up = span.end.min(speech + WARM_UP);
        canceller.run(mic, system, shift, speech, warm_up, None);
        canceller.run(mic, system, shift, span.start, span.end, Some(&mut out));
    }
    out
}

/// A part of the recording with one speaker-to-microphone delay.
struct Span {
    start: usize,
    end: usize,
    delay: isize,
}

/// Finds the echo delay over time by GCC-PHAT. No spans: there is no echo to remove.
fn find_delays(mic: &[f32], system: &[f32], planner: &mut RealFftPlanner<f32>) -> Vec<Span> {
    let size = 2 * SEARCH;
    let forward = planner.plan_fft_forward(size);
    let inverse = planner.plan_fft_inverse(size);
    let mut previous = vec![Complex32::default(); size / 2 + 1];
    let mut spans: Vec<Span> = Vec::new();
    let mut candidate: Option<isize> = None;

    let spectrum = |signal: &[f32], start: usize| {
        let mut time = vec![0.0; size];
        let end = signal.len().min(start + SEARCH);
        if start < end {
            time[..end - start].copy_from_slice(&signal[start..end]);
        }
        let mut freq = forward.make_output_vec();
        forward.process(&mut time, &mut freq).expect("fft sizes");
        freq
    };

    for start in (0..mic.len()).step_by(SEARCH) {
        let m = spectrum(mic, start);
        let s = spectrum(system, start);
        let current: Vec<Complex32> = m
            .iter()
            .zip(&s)
            .map(|(m, s)| {
                let cross = m * s.conj();
                let norm = cross.norm();
                if norm > 1e-9 {
                    cross / norm
                } else {
                    Complex32::default()
                }
            })
            .collect();
        // Two windows together find a weak echo under near-end speech.
        let mut sum: Vec<Complex32> = current.iter().zip(&previous).map(|(a, b)| a + b).collect();
        previous = current;
        sum[0] = Complex32::default();
        sum[size / 2] = Complex32::default();
        let mut correlation = inverse.make_output_vec();
        inverse
            .process(&mut sum, &mut correlation)
            .expect("fft sizes");
        let at = |lag: isize| correlation[lag.rem_euclid(size as isize) as usize];
        let (mut best, mut peak, mut energy) = (0, 0.0f32, 0.0f32);
        for lag in MIN_DELAY..=MAX_DELAY {
            let value = at(lag).abs();
            energy += value * value;
            if value > peak {
                (best, peak) = (lag, value);
            }
        }
        let rms = (energy / (MAX_DELAY - MIN_DELAY + 1) as f32).sqrt();
        if peak <= SIGNIFICANT * rms || rms == 0.0 {
            continue;
        }
        let near = |a: isize, b: isize| (a - b).abs() <= SAME_DELAY;
        match spans.last_mut() {
            None => spans.push(Span {
                start: 0,
                end: mic.len(),
                delay: best,
            }),
            Some(last) if near(last.delay, best) => candidate = None,
            // A different delay counts once two windows in a row agree on it.
            Some(last) => {
                if candidate.is_some_and(|c| near(c, best)) {
                    let from = start - SEARCH;
                    last.end = from;
                    spans.push(Span {
                        start: from,
                        end: mic.len(),
                        delay: best,
                    });
                    candidate = None;
                } else {
                    candidate = Some(best);
                }
            }
        }
    }
    spans
}

type Spectrum = [Complex32; BINS];
const ZERO: Spectrum = [Complex32::new(0.0, 0.0); BINS];

struct Fft {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<Complex32>,
}

impl Fft {
    /// `time` is overwritten.
    fn forward(&mut self, time: &mut [f32; FFT], freq: &mut Spectrum) {
        self.forward
            .process_with_scratch(time, freq, &mut self.scratch)
            .expect("fft sizes");
    }

    /// Normalised; `freq` is overwritten.
    fn inverse(&mut self, freq: &mut Spectrum, time: &mut [f32; FFT]) {
        freq[0].im = 0.0;
        freq[BLOCK].im = 0.0;
        self.inverse
            .process_with_scratch(freq, time, &mut self.scratch)
            .expect("fft sizes");
        for t in time.iter_mut() {
            *t /= FFT as f32;
        }
    }
}

struct Canceller {
    fft: Fft,
    window: [f32; FFT],
    /// Newest first, as a ring starting at `head`.
    x: Vec<Spectrum>,
    head: usize,
    w: Vec<Spectrum>,
    p: Vec<[f32; BINS]>,
    noise: [f32; BINS],
    suppressor: Suppressor,
}

impl Canceller {
    fn new(planner: &mut RealFftPlanner<f32>) -> Self {
        let forward = planner.plan_fft_forward(FFT);
        let inverse = planner.plan_fft_inverse(FFT);
        let scratch = forward.get_scratch_len().max(inverse.get_scratch_len());
        Self {
            fft: Fft {
                forward,
                inverse,
                scratch: vec![Complex32::default(); scratch],
            },
            window: std::array::from_fn(|i| {
                (std::f32::consts::PI * (i as f32 + 0.5) / FFT as f32).sin()
            }),
            x: vec![ZERO; PARTITIONS],
            head: 0,
            w: vec![ZERO; PARTITIONS],
            p: (0..PARTITIONS)
                .map(|i| [0.7f32.powi(i as i32); BINS])
                .collect(),
            noise: [1e-4; BINS],
            suppressor: Suppressor::new(),
        }
    }

    /// Processes `mic[start..end]`; without `out` it only adapts.
    fn run(
        &mut self,
        mic: &[f32],
        system: &[f32],
        shift: isize,
        start: usize,
        end: usize,
        mut out: Option<&mut Vec<f32>>,
    ) {
        /// Share of the filter kept per block; the rest is expected to change.
        const KEEP: f32 = 0.999;

        let mut last_error = [0.0f32; BLOCK];
        let mut last_echo = [0.0f32; BLOCK];
        let mut tail = [0.0f32; BLOCK];
        let mut time = [0.0f32; FFT];
        let mut error_freq = ZERO;
        self.x.fill(ZERO);
        // One extra block flushes the overlap-add of the suppressor.
        for pos in (start..end + BLOCK).step_by(BLOCK) {
            self.head = (self.head + PARTITIONS - 1) % PARTITIONS;
            for (i, t) in time.iter_mut().enumerate() {
                let at = (pos + i) as isize - BLOCK as isize - shift;
                *t = usize::try_from(at)
                    .ok()
                    .and_then(|at| system.get(at))
                    .copied()
                    .unwrap_or(0.0);
            }
            self.fft.forward(&mut time, &mut self.x[self.head]);

            let mut echo_freq = ZERO;
            for (i, w) in self.w.iter().enumerate() {
                let x = &self.x[(self.head + i) % PARTITIONS];
                for k in 0..BINS {
                    echo_freq[k] += w[k] * x[k];
                }
            }
            self.fft.inverse(&mut echo_freq, &mut time);
            let echo: [f32; BLOCK] = std::array::from_fn(|i| time[BLOCK + i]);
            let error: [f32; BLOCK] = std::array::from_fn(|i| {
                let at = pos + i;
                if at < end {
                    mic[at] - echo[i]
                } else {
                    0.0
                }
            });

            time[..BLOCK].fill(0.0);
            time[BLOCK..].copy_from_slice(&error);
            self.fft.forward(&mut time, &mut error_freq);
            let mut divisor = [0.0f32; BINS];
            for k in 0..BINS {
                self.noise[k] = 0.8 * self.noise[k] + 0.2 * error_freq[k].norm_sqr();
                divisor[k] = 2.0 * self.noise[k] + 1e-6;
            }
            for (i, p) in self.p.iter().enumerate() {
                let x = &self.x[(self.head + i) % PARTITIONS];
                for k in 0..BINS {
                    divisor[k] += x[k].norm_sqr() * p[k];
                }
            }
            for i in 0..PARTITIONS {
                let x = &self.x[(self.head + i) % PARTITIONS];
                let (w, p) = (&mut self.w[i], &mut self.p[i]);
                let mut update = ZERO;
                for k in 0..BINS {
                    let gain = p[k] / divisor[k];
                    update[k] = x[k].conj() * error_freq[k] * gain;
                    p[k] *= 1.0 - 0.5 * gain * x[k].norm_sqr();
                }
                // Keep the filter causal and one block long.
                self.fft.inverse(&mut update, &mut time);
                time[BLOCK..].fill(0.0);
                self.fft.forward(&mut time, &mut update);
                for k in 0..BINS {
                    w[k] += update[k];
                    p[k] = KEEP * p[k] + (1.0 - KEEP) * w[k].norm_sqr();
                }
            }

            let mut windowed = |last: &[f32; BLOCK], new: &[f32; BLOCK], freq: &mut Spectrum| {
                for i in 0..BLOCK {
                    time[i] = last[i] * self.window[i];
                    time[BLOCK + i] = new[i] * self.window[BLOCK + i];
                }
                self.fft.forward(&mut time, freq);
            };
            let mut e = ZERO;
            let mut y = ZERO;
            windowed(&last_error, &error, &mut e);
            windowed(&last_echo, &echo, &mut y);
            self.suppressor.apply(&mut e, &y);
            self.fft.inverse(&mut e, &mut time);
            if let Some(out) = out.as_deref_mut() {
                for i in 0..BLOCK {
                    let at = pos + i;
                    if at >= start + BLOCK && at - BLOCK < end {
                        out[at - BLOCK] = tail[i] + time[i] * self.window[i];
                    }
                }
            }
            for i in 0..BLOCK {
                tail[i] = time[BLOCK + i] * self.window[BLOCK + i];
            }
            last_error = error;
            last_echo = echo;
        }
    }
}

/// Bins per band in which the leak of the filter is estimated.
const BAND: usize = 16;
const BANDS: usize = BINS.div_ceil(BAND);

/// Attenuates the bins where the error is explained by echo the filter did not remove.
struct Suppressor {
    mean_error: [f32; BANDS],
    mean_echo: [f32; BANDS],
    covariance: [f32; BANDS],
    variance: [f32; BANDS],
    residual: [f32; BINS],
    gain: [f32; BINS],
}

impl Suppressor {
    fn new() -> Self {
        Self {
            mean_error: [0.0; BANDS],
            mean_echo: [0.0; BANDS],
            covariance: [0.0; BANDS],
            variance: [0.0; BANDS],
            residual: [0.0; BINS],
            gain: [1.0; BINS],
        }
    }

    fn apply(&mut self, error: &mut Spectrum, echo: &Spectrum) {
        const FLOOR: f32 = 0.03;
        /// Room decay per block for the echo after the filter's end.
        const DECAY: f32 = 0.6;
        const OVERESTIMATE: f32 = 2.0;

        let (mut total_error, mut total_residual) = (0.0f32, 0.0f32);
        for band in 0..BANDS {
            let bins = band * BAND..BINS.min((band + 1) * BAND);
            let error_power: f32 = error[bins.clone()].iter().map(|c| c.norm_sqr()).sum();
            let echo_power: f32 = echo[bins.clone()].iter().map(|c| c.norm_sqr()).sum();
            // The leak is the slope of the error power over the echo power: near-end speech is
            // independent of the echo and does not count.
            let rate = 0.02;
            self.mean_error[band] += rate * (error_power - self.mean_error[band]);
            self.mean_echo[band] += rate * (echo_power - self.mean_echo[band]);
            let de = error_power - self.mean_error[band];
            let dy = echo_power - self.mean_echo[band];
            self.covariance[band] += rate * (de * dy - self.covariance[band]);
            self.variance[band] += rate * (dy * dy - self.variance[band]);
            let leak = (self.covariance[band] / (self.variance[band] + 1e-12)).clamp(0.003, 1.0);
            for k in bins {
                self.residual[k] = (DECAY * self.residual[k]).max(leak * echo[k].norm_sqr());
                total_residual += self.residual[k];
            }
            total_error += error_power;
        }
        // Without near-end speech the whole block is echo.
        let near_end = (total_error / (OVERESTIMATE * total_residual + 1e-9) - 1.0).clamp(0.0, 1.0);
        for k in 0..BINS {
            let power = error[k].norm_sqr();
            let wiener = 1.0 - OVERESTIMATE * self.residual[k] / (power + 1e-12);
            let target = (wiener.max(0.0) * near_end).max(FLOOR);
            // Open at once for speech, close over a few blocks.
            self.gain[k] = if target > self.gain[k] {
                0.3 * self.gain[k] + 0.7 * target
            } else {
                0.5 * self.gain[k] + 0.5 * target
            };
            error[k] *= self.gain[k];
        }
    }
}
