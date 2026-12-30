//! Reads the raw tracks of a recording piece by piece. A meeting lasts hours
//! (230 MB per track and hour as `f32`), so no step but the final mix holds a
//! whole track in memory.

use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

pub const SAMPLE_RATE: usize = 16_000;
pub const MIC: &str = "mic.pcm";
pub const SYSTEM: &str = "system.pcm";
/// The microphone without the echo of the other track.
const CLEAN_MIC: &str = "mic-clean.pcm";

/// Audio handled at once.
const WINDOW: usize = 10 * 60 * SAMPLE_RATE;
/// Audio before a window that lets the echo filter settle; its output is
/// dropped.
const ECHO_LEAD_IN: usize = 30 * SAMPLE_RATE;
/// How far before the end of a window a pause to cut at is looked for.
const CUT_SEARCH: usize = 15 * SAMPLE_RATE;

/// A headerless s16le mono 16 kHz file.
#[derive(Clone, Debug)]
pub struct Track {
    path: PathBuf,
    len: usize,
    /// Read as silence.
    muted: Vec<Range<usize>>,
}

impl Track {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            len: (path.metadata()?.len() / 2) as usize,
            muted: Vec::new(),
        })
    }

    /// The same track with silence in `ranges`. The file stays as it is.
    pub fn muted(self, ranges: Vec<Range<usize>>) -> Self {
        Self {
            muted: ranges,
            ..self
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Length in samples.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Samples in `range`; silence past the end of the file.
    pub fn read(&self, range: Range<usize>) -> std::io::Result<Vec<f32>> {
        let wanted = range.len();
        let stored = range.end.min(self.len).saturating_sub(range.start);
        let mut samples = Vec::with_capacity(wanted);
        if stored > 0 {
            let mut file = File::open(&self.path)?;
            file.seek(SeekFrom::Start(range.start as u64 * 2))?;
            let mut bytes = vec![0u8; stored * 2];
            file.read_exact(&mut bytes)?;
            samples.extend(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0),
            );
        }
        samples.resize(wanted, 0.0);
        for muted in &self.muted {
            let from = muted.start.clamp(range.start, range.end);
            let to = muted.end.clamp(from, range.end);
            samples[from - range.start..to - range.start].fill(0.0);
        }
        Ok(samples)
    }

    /// Calls `work` with consecutive windows of the track, cut at quiet points
    /// so that no word is split.
    pub fn for_each_window(
        &self,
        mut work: impl FnMut(usize, &[f32]) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut start = 0;
        while start < self.len {
            let mut samples = self
                .read(start..(start + WINDOW).min(self.len))
                .map_err(|e| e.to_string())?;
            if start + samples.len() < self.len {
                let cut = crate::cloud::audio::quietest_cut(
                    &samples,
                    samples.len() - CUT_SEARCH,
                    samples.len(),
                );
                samples.truncate(cut);
            }
            work(start, &samples)?;
            start += samples.len();
        }
        Ok(())
    }

    /// Splits a range longer than `max` at quiet points.
    pub fn split(&self, range: Range<usize>, max: usize) -> std::io::Result<Vec<Range<usize>>> {
        let search = max / 5;
        let mut parts = Vec::new();
        let mut start = range.start;
        while range.end - start > max {
            let tail = start + max - search..start + max;
            let samples = self.read(tail.clone())?;
            let cut = tail.start + crate::cloud::audio::quietest_cut(&samples, 1, samples.len());
            parts.push(start..cut);
            start = cut;
        }
        if start < range.end {
            parts.push(start..range.end);
        }
        Ok(parts)
    }
}

/// The microphone track without echo, computed once per recording and kept
/// next to the raw tracks until the meeting is done.
pub fn clean_mic(
    dir: &Path,
    cancel_echo: impl Fn(&[f32], &[f32]) -> Vec<f32>,
) -> std::io::Result<Track> {
    let clean = dir.join(CLEAN_MIC);
    let mic = Track::open(&dir.join(MIC))?;
    if let Ok(done) = Track::open(&clean) {
        if done.len() == mic.len() {
            return Ok(done);
        }
    }
    let system = Track::open(&dir.join(SYSTEM))?;
    let partial = dir.join("mic-clean.partial");
    let mut out = BufWriter::new(File::create(&partial)?);
    let mut start = 0;
    while start < mic.len() {
        let end = (start + WINDOW).min(mic.len());
        let from = start.saturating_sub(ECHO_LEAD_IN);
        let mine = mic.read(from..end)?;
        let mut cleaned = cancel_echo(&mine, &system.read(from..end)?);
        if cleaned.len() != end - from {
            return Err(std::io::Error::other("the echo filter changed the length"));
        }
        mute_remains(&mut cleaned, &mine);
        out.write_all(&crate::cloud::audio::pcm16_le(&cleaned[start - from..]))?;
        start = end;
    }
    out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    std::fs::rename(&partial, &clean)?;
    Track::open(&clean)
}

/// Where the filter has removed nearly everything there was only an echo. The
/// quiet rest of it would be recognized as "mm-hmm". Loudness is compared over
/// 0.7 s: single syllables of the rest are louder than that.
pub fn mute_remains(cleaned: &mut [f32], mic: &[f32]) {
    const BLOCK: usize = SAMPLE_RATE / 10;
    const AROUND: usize = 3;
    /// -14 dB. The owner talking at the same time, and quieter than the echo,
    /// loses about 12 dB.
    const REMAINS: f32 = 0.04;
    let powers = |sound: &[f32]| -> Vec<f32> {
        sound
            .chunks(BLOCK)
            .map(|block| block.iter().map(|s| s * s).sum())
            .collect()
    };
    let (left, before) = (powers(cleaned), powers(mic));
    for (i, block) in cleaned.chunks_mut(BLOCK).enumerate() {
        let near = i.saturating_sub(AROUND)..(i + AROUND + 1).min(left.len());
        let left: f32 = left[near.clone()].iter().sum();
        let before: f32 = before[near].iter().sum();
        if left < REMAINS * before {
            block.fill(0.0);
        }
    }
}

/// Whether a word or two of the microphone are what the filter left at the end
/// of the other side's phrase. Most of the sound was echo then. An answer comes
/// after the phrase, and an owner who talks over it says more than that.
pub fn is_remains(text: &str, cleaned: &[f32], mic: &[f32]) -> bool {
    /// -4 dB.
    const MOSTLY_ECHO: f32 = 0.4;
    let power = |sound: &[f32]| sound.iter().map(|s| s * s).sum::<f32>();
    let words = text.split(|c: char| !c.is_alphanumeric() && c != '-');
    words.filter(|w| !w.is_empty()).count() <= 2 && power(cleaned) < MOSTLY_ECHO * power(mic)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, samples: &[f32]) {
        std::fs::write(path, crate::cloud::audio::pcm16_le(samples)).unwrap();
    }

    #[test]
    fn reads_ranges_and_pads_with_silence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MIC);
        write(&path, &[0.0, 0.25, 0.5, -0.5]);
        let track = Track::open(&path).unwrap();
        assert_eq!(track.len(), 4);
        let got = track.read(1..6).unwrap();
        assert_eq!(got.len(), 5);
        assert!((got[0] - 0.25).abs() < 1e-3 && (got[2] + 0.5).abs() < 1e-3);
        assert_eq!(&got[3..], &[0.0, 0.0]);
        assert_eq!(track.read(9..11).unwrap(), vec![0.0, 0.0]);
        let muted = track.muted(vec![0..2, 3..9]);
        let got = muted.read(1..6).unwrap();
        assert!(got[1] > 0.4 && got.iter().filter(|s| **s == 0.0).count() == 4);
        assert_eq!(muted.read(7..8).unwrap(), [0.0]);
    }

    #[test]
    fn windows_and_splits_cover_everything_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MIC);
        let len = 2 * WINDOW + 12_345;
        write(&path, &vec![0.1; len]);
        let track = Track::open(&path).unwrap();
        let mut next = 0;
        track
            .for_each_window(|start, samples| {
                assert_eq!(start, next);
                assert!(!samples.is_empty() && samples.len() <= WINDOW);
                next = start + samples.len();
                Ok(())
            })
            .unwrap();
        assert_eq!(next, len);

        let max = 25 * SAMPLE_RATE;
        let parts = track.split(1000..1000 + 3 * max, max).unwrap();
        assert_eq!(parts[0].start, 1000);
        assert_eq!(parts.last().unwrap().end, 1000 + 3 * max);
        assert!(parts.iter().all(|p| p.len() <= max));
        assert!(parts.windows(2).all(|w| w[0].end == w[1].start));
    }

    #[test]
    fn echo_is_removed_in_windows_with_a_lead_in() {
        let dir = tempfile::tempdir().unwrap();
        let len = WINDOW + 5 * SAMPLE_RATE;
        write(&dir.path().join(MIC), &vec![0.5; len]);
        write(&dir.path().join(SYSTEM), &vec![0.25; len - 100]);
        let calls = std::cell::RefCell::new(Vec::new());
        let subtract = |mic: &[f32], system: &[f32]| {
            assert_eq!(mic.len(), system.len());
            calls.borrow_mut().push(mic.len());
            mic.iter().zip(system).map(|(m, s)| m - s).collect()
        };
        let clean = clean_mic(dir.path(), subtract).unwrap();
        assert_eq!(clean.len(), len);
        assert_eq!(
            *calls.borrow(),
            vec![WINDOW, ECHO_LEAD_IN + 5 * SAMPLE_RATE]
        );
        assert!((clean.read(WINDOW..WINDOW + 1).unwrap()[0] - 0.25).abs() < 1e-3);
        // The second call reuses the file.
        clean_mic(dir.path(), |_, _| panic!("computed already")).unwrap();
    }

    #[test]
    fn what_the_filter_leaves_of_an_echo_is_muted() {
        let sound = |level: f32, secs: usize| vec![level; secs * SAMPLE_RATE];
        let mic = sound(0.2, 4);
        let mut cleaned = [sound(0.02, 2), sound(0.1, 2)].concat();
        // A syllable of the rest is loud, but the time around it is not.
        cleaned[8_000..8_800].fill(0.06);
        mute_remains(&mut cleaned, &mic);
        assert!(cleaned[..17 * SAMPLE_RATE / 10].iter().all(|s| *s == 0.0));
        assert_eq!(cleaned[2 * SAMPLE_RATE..], sound(0.1, 2));
    }

    #[test]
    fn a_word_that_was_mostly_echo_is_not_the_owner() {
        let (loud, quiet) = (vec![0.2; 100], vec![0.08; 100]);
        assert!(is_remains("Mm-hmm.", &quiet, &loud));
        assert!(!is_remains("Угу.", &loud, &loud));
        assert!(!is_remains("Подождите, я не согласен.", &quiet, &loud));
    }
}
