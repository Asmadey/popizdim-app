//! One track on disk. Every sample is placed by the time it was captured, so gaps become silence
//! and a device clock that runs fast or slow does not shift the track.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;

const RATE: f64 = crate::SAMPLE_RATE as f64;
/// Packets further than this from their expected place are placed anew instead of caught up with.
const MAX_OFFSET_SECS: f64 = 0.05;
/// Time in which a small offset is caught up with, and the largest speed change used for it.
const CATCH_UP_SECS: f64 = 2.0;
const MAX_SPEED_CHANGE: f64 = 0.005;

pub struct Track {
    file: File,
    /// Samples written so far; also the time of the next one.
    written: u64,
    /// Nothing is written past this sample.
    limit: u64,
    bytes: Vec<u8>,
    input: Option<Input>,
}

impl Track {
    pub fn create(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        Ok(Self {
            file,
            written: 0,
            limit: u64::MAX,
            bytes: Vec::new(),
            input: None,
        })
    }

    /// Adds samples captured from `time` (seconds since the start of the recording) on.
    /// `discontinuity`: samples are missing between the previous packet and this one.
    pub fn push(
        &mut self,
        time: f64,
        rate: f64,
        samples: &[f32],
        discontinuity: bool,
    ) -> io::Result<()> {
        if self.input.as_ref().is_some_and(|i| i.rate != rate) {
            self.end_input()?;
        }
        let offset = self.input.as_ref().map(|i| i.offset(self.written, time));
        match offset {
            Some(offset) if !discontinuity && offset.abs() <= MAX_OFFSET_SECS * rate => {
                if let Some(input) = &mut self.input {
                    input.steer(offset, samples.len());
                }
            }
            _ => {
                self.end_input()?;
                self.pad_to_secs(time)?;
                self.input = Some(Input::new(rate, (self.written as f64 / RATE - time) * rate));
            }
        }
        if let Some(input) = &mut self.input {
            input.samples.extend_from_slice(samples);
        }
        self.resample()
    }

    /// Writes silence up to `secs` if the track is not that long yet.
    pub fn pad_to_secs(&mut self, secs: f64) -> io::Result<()> {
        let until = ((secs * RATE).ceil().max(0.0) as u64).min(self.limit);
        if until <= self.written {
            return Ok(());
        }
        // The file system fills the new part with zeros, however long the gap was.
        self.file.set_len(until * 2)?;
        self.file.seek(SeekFrom::Start(until * 2))?;
        self.written = until;
        Ok(())
    }

    /// The source stopped: writes what the resampler still holds.
    pub fn end_input(&mut self) -> io::Result<()> {
        if let Some(input) = &mut self.input {
            let silence = input.samples.len() + input.kernel.reach;
            input.samples.resize(silence, 0.0);
            self.resample()?;
            self.input = None;
        }
        Ok(())
    }

    /// From now on nothing is written past `secs`.
    pub fn limit_to_secs(&mut self, secs: f64) {
        self.limit = ((secs * RATE).round() as u64).max(self.written);
    }

    /// Ends the track at exactly the limit.
    pub fn finish(&mut self) -> io::Result<()> {
        self.end_input()?;
        self.pad_to_secs(self.limit as f64 / RATE)?;
        self.file.sync_all()
    }

    #[cfg(target_os = "macos")]
    pub fn file(&self) -> &File {
        &self.file
    }

    fn resample(&mut self) -> io::Result<()> {
        let Some(input) = &mut self.input else {
            return Ok(());
        };
        self.bytes.clear();
        while self.written < self.limit {
            let Some(sample) = input.next() else { break };
            let sample = (sample * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
            self.bytes.extend_from_slice(&sample.to_le_bytes());
            self.written += 1;
        }
        input.forget_used();
        self.file.write_all(&self.bytes)
    }
}

/// Resamples one uninterrupted run of packets at a speed that can be steered.
struct Input {
    rate: f64,
    kernel: Kernel,
    /// Input that is still needed; `samples[0]` is input sample number `first`.
    samples: Vec<f32>,
    first: u64,
    /// Input position of the next output sample.
    position: f64,
    /// Input samples per output sample.
    step: f64,
    offset: f64,
}

impl Input {
    fn new(rate: f64, position: f64) -> Self {
        Self {
            rate,
            kernel: Kernel::new(rate),
            samples: Vec::new(),
            first: 0,
            position,
            step: rate / RATE,
            offset: 0.0,
        }
    }

    /// How far the next output sample is from where it belongs, in input samples, if the next
    /// packet starts at `time`.
    fn offset(&self, written: u64, time: f64) -> f64 {
        let received = self.first as f64 + self.samples.len() as f64;
        received + (written as f64 / RATE - time) * self.rate - self.position
    }

    fn steer(&mut self, offset: f64, packet: usize) {
        // Timestamps jitter: follow their average over about half a second.
        let weight = (packet as f64 / (0.5 * self.rate)).min(1.0);
        self.offset += weight * (offset - self.offset);
        let speed = self.offset / (CATCH_UP_SECS * self.rate);
        self.step = self.rate / RATE * (1.0 + speed.clamp(-MAX_SPEED_CHANGE, MAX_SPEED_CHANGE));
    }

    fn next(&mut self) -> Option<f32> {
        let position = self.position - self.first as f64;
        let reach = self.kernel.reach as f64;
        if position + reach >= self.samples.len() as f64 {
            return None;
        }
        let from = (position - reach).ceil().max(0.0) as usize;
        let to = (position + reach) as usize;
        let sum = self.samples[from..=to]
            .iter()
            .enumerate()
            .map(|(i, s)| s * self.kernel.at(((from + i) as f64 - position).abs()))
            .sum();
        self.position += self.step;
        Some(sum)
    }

    fn forget_used(&mut self) {
        let used = self.position - self.first as f64 - self.kernel.reach as f64 - 1.0;
        let used = (used.max(0.0) as usize).min(self.samples.len());
        self.samples.drain(..used);
        self.first += used as u64;
    }
}

/// Windowed sinc low-pass, tabulated.
struct Kernel {
    /// Input samples on each side.
    reach: usize,
    table: Vec<f32>,
}

impl Kernel {
    const RESOLUTION: usize = 256;
    const ZERO_CROSSINGS: f64 = 16.0;

    fn new(rate: f64) -> Self {
        // Cycles per input sample.
        let cutoff = 0.46 * rate.min(RATE) / rate;
        let reach = (Self::ZERO_CROSSINGS / (2.0 * cutoff)).ceil() as usize;
        let table = (0..=reach * Self::RESOLUTION + 1)
            .map(|i| {
                use std::f64::consts::PI;
                let x = i as f64 / Self::RESOLUTION as f64;
                let phase = 2.0 * PI * cutoff * x;
                let sinc = if i == 0 { 1.0 } else { phase.sin() / phase };
                let w = PI * (x / reach as f64).min(1.0);
                let blackman = 0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos();
                (2.0 * cutoff * sinc * blackman) as f32
            })
            .collect();
        Self { reach, table }
    }

    fn at(&self, distance: f64) -> f32 {
        let x = distance * Self::RESOLUTION as f64;
        let i = x as usize;
        let f = (x - i as f64) as f32;
        match self.table.get(i..i + 2) {
            Some(pair) => pair[0] + (pair[1] - pair[0]) * f,
            None => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;
    use std::path::PathBuf;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("mc-track-{name}-{}", std::process::id()));
            let _ = std::fs::remove_file(&path);
            Self(path)
        }
        fn samples(&self) -> Vec<f32> {
            crate::decode(&std::fs::read(&self.0).unwrap())
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    const PACKET: usize = 512;

    /// Packet `n` of a 300 Hz tone that is a function of the true time. The device believes in
    /// `rate`, its clock runs at `rate * speed`.
    fn packet(n: usize, rate: f64, speed: f64) -> (f64, Vec<f32>) {
        let time = |i: usize| i as f64 / (rate * speed);
        let samples = (0..PACKET)
            .map(|i| ((TAU * 300.0 * time(n * PACKET + i)).sin() * 0.5) as f32)
            .collect();
        (time(n * PACKET), samples)
    }

    /// Largest difference from the tone at the right time.
    fn worst(samples: &[f32], range: std::ops::Range<usize>) -> f32 {
        range
            .map(|i| (samples[i] - (TAU * 300.0 * i as f64 / RATE).sin() as f32 * 0.5).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn stays_aligned_when_the_device_clock_drifts() {
        for (rate, speed) in [(48_000.0, 1.0002), (44_100.0, 0.9998), (16_000.0, 1.0)] {
            let temp = Temp::new(&format!("drift{rate}"));
            let mut track = Track::create(&temp.0).unwrap();
            track.limit_to_secs(600.0);
            // Ten minutes: 200 ppm would add up to 120 ms.
            for n in 0..(600.0 * rate) as usize / PACKET {
                let (time, samples) = packet(n, rate, speed);
                // Timestamps jitter by a fraction of a millisecond.
                let jitter = ((n * 7919) % 13) as f64 / 13.0 * 2e-4 - 1e-4;
                track.push(time + jitter, rate, &samples, false).unwrap();
            }
            track.finish().unwrap();
            let out = temp.samples();
            assert_eq!(out.len(), 600 * 16_000);
            // 0.5 ms off is an error of 0.45 on this tone.
            let error = worst(&out, 590 * 16_000..599 * 16_000);
            assert!(error < 0.45, "{rate} {speed}: {error}");
            assert!(track.input.is_none());
        }
    }

    #[test]
    fn fills_gaps_with_silence_and_keeps_the_time() {
        let rate = 48_000.0;
        let temp = Temp::new("gap");
        let mut track = Track::create(&temp.0).unwrap();
        for n in 0..600 {
            // 0..1.07 s, then nothing until 3.2 s; one lost packet at n = 400.
            if (100..300).contains(&n) || n == 400 {
                continue;
            }
            let (time, samples) = packet(n, rate, 1.0);
            track.push(time, rate, &samples, n == 401).unwrap();
        }
        track.limit_to_secs(8.0);
        track.finish().unwrap();
        let out = temp.samples();
        assert_eq!(out.len(), 8 * 16_000);
        assert!(worst(&out, 100..17_000) < 0.01);
        assert!(out[17_200..51_100].iter().all(|&s| s == 0.0));
        assert!(worst(&out, 51_300..68_200) < 0.01);
        assert!(worst(&out, 68_500..102_000) < 0.01);
        assert!(out[102_500..].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn a_source_that_returns_does_not_overwrite_the_padding() {
        let temp = Temp::new("late");
        let mut track = Track::create(&temp.0).unwrap();
        track.limit_to_secs(4.0);
        track.pad_to_secs(1.0).unwrap();
        // Starts before the padding ends; another rate than before is fine too.
        for n in 0..200 {
            let (time, samples) = packet(n, 24_000.0, 1.0);
            track.push(time, 24_000.0, &samples, false).unwrap();
        }
        track.finish().unwrap();
        let out = temp.samples();
        assert_eq!(out.len(), 4 * 16_000);
        assert!(out[..16_000].iter().all(|&s| s == 0.0));
        assert!(worst(&out, 16_100..63_900) < 0.01);
    }

    #[test]
    fn refuses_to_overwrite() {
        let temp = Temp::new("exists");
        Track::create(&temp.0).unwrap();
        assert!(Track::create(&temp.0).is_err());
    }

    #[test]
    fn keeps_little_input_in_memory() {
        let temp = Temp::new("memory");
        let mut track = Track::create(&temp.0).unwrap();
        for n in 0..5_000 {
            let (time, samples) = packet(n, 48_000.0, 1.0);
            track.push(time, 48_000.0, &samples, false).unwrap();
            assert!(track.input.as_ref().unwrap().samples.len() < 2_000);
        }
    }
}
