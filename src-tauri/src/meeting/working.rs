//! The private folder of a meeting, `<app data>/meetings/<id>/`:
//!
//! - `recording/`: the raw tracks being recorded right now;
//! - `part-0001/`, …: recorded, but not joined to the rest yet;
//! - `mic.pcm`, `system.pcm`: everything recorded, while it is processed;
//! - `mic.m4a`, `system.m4a`, `tracks.json`: the same between recordings, so
//!   that the meeting can go on;
//! - `job.json`: there is something to process;
//! - `live.jsonl`: the draft transcript, appended phrase by phrase.
//!
//! Every step can be interrupted and repeated.

use super::files;
use super::tracks::{Track, MIC, SYSTEM};
use super::types::MeetingLine;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

pub const JOB: &str = "job.json";
const RECORDING: &str = "recording";
const PART: &str = "part-";
const LIVE: &str = "live.jsonl";
const KEPT: [(&str, &str); 2] = [(MIC, "mic.m4a"), (SYSTEM, "system.m4a")];
const KEPT_INFO: &str = "tracks.json";
const JOINED: &str = "joined.json";
/// Silence the AAC encoder of macOS puts before the sound, in samples. The
/// decoder does not take it off.
const PRIMING: usize = 2112;

/// The draft is appended to while an earlier part of it is being replaced.
static LIVE_FILE: Mutex<()> = Mutex::new(());

fn live_file() -> MutexGuard<'static, ()> {
    LIVE_FILE.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Serialize, Deserialize)]
struct Kept {
    /// Length of both tracks; an encoder adds a little to it.
    samples: usize,
}

#[derive(Serialize, Deserialize)]
struct Joined {
    at: usize,
}

/// What became of the earlier sound.
#[derive(Debug, PartialEq, Eq)]
pub enum Earlier {
    /// It is there, or there was none.
    Here,
    /// The files are broken; only the new parts are left.
    Lost,
}

#[derive(Clone, Debug)]
pub struct Working {
    dir: PathBuf,
}

impl Working {
    pub fn new(root: &Path, id: &str) -> Self {
        Self { dir: root.join(id) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where a recording is made.
    pub fn recording(&self) -> PathBuf {
        self.dir.join(RECORDING)
    }

    fn has_raw(&self) -> bool {
        self.dir.join(MIC).exists() && self.dir.join(SYSTEM).exists()
    }

    fn has_kept(&self) -> bool {
        KEPT.iter().all(|(_, name)| self.dir.join(name).exists())
    }

    /// Whether the sound recorded so far is still here.
    pub fn has_sound(&self) -> bool {
        self.has_raw() || self.has_kept() || !self.parts().is_empty()
    }

    pub fn is_recording(&self) -> bool {
        self.recording().exists()
    }

    /// Finished recordings to be joined, oldest first.
    fn parts(&self) -> Vec<PathBuf> {
        let mut parts: Vec<PathBuf> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(PART))
            .map(|e| e.path())
            .collect();
        parts.sort();
        parts
    }

    pub fn has_new_parts(&self) -> bool {
        !self.parts().is_empty()
    }

    /// The recording ended (or was interrupted): puts it in line.
    pub fn close_recording(&self) -> std::io::Result<()> {
        let last = self
            .parts()
            .last()
            .and_then(|p| p.file_name()?.to_str()?.strip_prefix(PART)?.parse().ok())
            .unwrap_or(0u32);
        std::fs::rename(
            self.recording(),
            self.dir.join(format!("{PART}{:04}", last + 1)),
        )
    }

    pub fn drop_recording(&self) {
        let _ = std::fs::remove_dir_all(self.recording());
    }

    /// Puts everything recorded into one pair of raw tracks. `decode` reads an
    /// audio file as 16 kHz mono.
    pub fn assemble(
        &self,
        decode: impl Fn(&Path) -> Result<Vec<f32>, String>,
    ) -> std::io::Result<Earlier> {
        let mut earlier = Earlier::Here;
        if !self.has_raw() && self.has_kept() {
            if let Err(e) = self.restore(decode) {
                log::error!("The earlier sound of a meeting can't be read: {e}");
                self.delete_kept();
                earlier = Earlier::Lost;
            }
        }
        for part in self.parts() {
            self.join(&part)?;
        }
        Ok(earlier)
    }

    fn restore(&self, decode: impl Fn(&Path) -> Result<Vec<f32>, String>) -> Result<(), String> {
        let text = |e: std::io::Error| e.to_string();
        let mut samples = files::load_json::<Kept>(&self.dir.join(KEPT_INFO)).map(|k| k.samples);
        let partial = |name: &str| self.dir.join(format!("{name}.partial"));
        for (raw, kept) in KEPT {
            let mut sound = decode(&self.dir.join(kept))?;
            let length = *samples.get_or_insert(sound.len().saturating_sub(PRIMING));
            if sound.len() >= length + PRIMING {
                sound.drain(..PRIMING);
            }
            sound.resize(length, 0.0);
            std::fs::write(partial(raw), crate::cloud::audio::pcm16_le(&sound)).map_err(text)?;
        }
        for (raw, _) in KEPT {
            std::fs::rename(partial(raw), self.dir.join(raw)).map_err(text)?;
        }
        Ok(())
    }

    /// Appends a part to both tracks at the same sample, however long each was.
    fn join(&self, part: &Path) -> std::io::Result<()> {
        let samples = |dir: &Path| {
            [MIC, SYSTEM]
                .iter()
                .filter_map(|name| Track::open(&dir.join(name)).ok())
                .map(|track| track.len())
                .max()
                .unwrap_or(0)
        };
        // Remembered first: after a crash in the middle it goes on from there.
        let note = part.join(JOINED);
        let at = match files::load_json::<Joined>(&note) {
            Some(joined) => joined.at,
            None => {
                let at = samples(&self.dir);
                files::save_json(&note, &Joined { at })?;
                at
            }
        };
        let end = at + samples(part);
        for name in [MIC, SYSTEM] {
            let mut track = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(self.dir.join(name))?;
            track.set_len(at as u64 * 2)?;
            track.seek(SeekFrom::Start(at as u64 * 2))?;
            match std::fs::File::open(part.join(name)) {
                Ok(mut new) => drop(std::io::copy(&mut new, &mut track)?),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            // Fills the shorter track with silence and cuts half a sample off.
            track.set_len(end as u64 * 2)?;
            track.sync_all()?;
        }
        std::fs::remove_dir_all(part)
    }

    /// Length of the joined tracks.
    pub fn samples(&self) -> std::io::Result<usize> {
        let mic = Track::open(&self.dir.join(MIC))?.len();
        Ok(mic.max(Track::open(&self.dir.join(SYSTEM))?.len()))
    }

    /// Length of the last recording that was closed.
    pub fn last_part(&self) -> Option<Duration> {
        let part = self.parts().pop()?;
        let recording = meeting_capture::Recording::open(&part).ok()?;
        Some(recording.duration)
    }

    pub fn drop_last_part(&self) {
        if let Some(part) = self.parts().pop() {
            let _ = std::fs::remove_dir_all(part);
        }
    }

    /// Keeps the raw tracks as two small files. `encode` writes one track.
    pub fn keep(&self, encode: impl Fn(&[f32], &Path) -> Result<(), String>) -> Result<(), String> {
        self.encode_tracks(encode).inspect_err(|_| {
            // Files of an earlier stop would pass for the whole sound.
            self.delete_kept();
        })
    }

    fn encode_tracks(
        &self,
        encode: impl Fn(&[f32], &Path) -> Result<(), String>,
    ) -> Result<(), String> {
        let text = |e: std::io::Error| e.to_string();
        let samples = self.samples().map_err(text)?;
        let partial = |name: &str| self.dir.join(format!("new-{name}"));
        for (raw, kept) in KEPT {
            let sound = Track::open(&self.dir.join(raw))
                .and_then(|track| track.read(0..samples))
                .map_err(text)?;
            let out = partial(kept);
            let _ = std::fs::remove_file(&out);
            encode(&sound, &out)?;
        }
        files::save_json(&self.dir.join(KEPT_INFO), &Kept { samples }).map_err(text)?;
        for (_, kept) in KEPT {
            std::fs::rename(partial(kept), self.dir.join(kept)).map_err(text)?;
        }
        Ok(())
    }

    /// Everything is processed: leaves only what is needed to go on. Raw
    /// tracks stay when they could not be kept in a smaller form.
    pub fn clean(&self) {
        let mut names = vec![JOB, "progress.json", "mic-clean.pcm", "mix.m4a"];
        if self.has_kept() {
            names.extend([MIC, SYSTEM]);
        }
        for name in names {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
    }

    fn delete_kept(&self) {
        for name in ["mic.m4a", "system.m4a", KEPT_INFO] {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
    }

    /// When the kept sound was written; `None` when there is none, or when
    /// something is still to be processed.
    pub fn kept_since(&self) -> Option<SystemTime> {
        if self.dir.join(JOB).exists() || self.is_recording() || self.has_new_parts() {
            return None;
        }
        [KEPT[0].1, MIC]
            .iter()
            .find_map(|name| self.dir.join(name).metadata().ok()?.modified().ok())
    }

    /// The sound is not kept any longer. Nothing else is in the folder then.
    pub fn delete_all(&self) {
        if let Err(e) = std::fs::remove_dir_all(&self.dir) {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("Could not remove {}: {e}", self.dir.display());
            }
        }
    }

    // ---- the draft transcript --------------------------------------------

    /// Lines of the live feed; a repeated one replaces the earlier.
    pub fn live_lines(&self) -> Vec<MeetingLine> {
        let mut lines = Vec::new();
        if let Ok(file) = std::fs::File::open(self.dir.join(LIVE)) {
            for line in BufReader::new(file).lines().map_while(Result::ok) {
                // The last one may be cut off by a crash.
                if let Ok(line) = serde_json::from_str(&line) {
                    put_line(&mut lines, line);
                }
            }
        }
        lines
    }

    pub fn append_live(&self, lines: &[MeetingLine]) -> std::io::Result<()> {
        let text = json_lines(lines)?;
        let _one_at_a_time = live_file();
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(self.dir.join(LIVE))?
            .write_all(text.as_bytes())
    }

    /// The draft up to `ms` has been replaced by the real transcript.
    pub fn forget_live_before(&self, ms: u32) -> std::io::Result<()> {
        let _one_at_a_time = live_file();
        let mut lines = self.live_lines();
        lines.retain(|l| l.start_ms >= ms);
        let path = self.dir.join(LIVE);
        if lines.is_empty() {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        files::write_atomically(&path, json_lines(&lines)?.as_bytes(), true)
    }
}

fn json_lines(lines: &[MeetingLine]) -> std::io::Result<String> {
    let mut text = String::new();
    for line in lines {
        text.push_str(&serde_json::to_string(line).map_err(std::io::Error::other)?);
        text.push('\n');
    }
    Ok(text)
}

/// Adds a line in the order of time, or replaces the one it corrects: same
/// start, same track.
pub fn put_line(lines: &mut Vec<MeetingLine>, line: MeetingLine) {
    let at = lines.partition_point(|l| l.start_ms < line.start_ms);
    let after = lines.partition_point(|l| l.start_ms <= line.start_ms);
    match lines[at..after]
        .iter()
        .position(|l| l.is_mine() == line.is_mine())
    {
        Some(offset) => lines[at + offset] = line,
        None => lines.insert(after, line),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(speaker: &str, start_ms: u32, text: &str) -> MeetingLine {
        MeetingLine {
            speaker: speaker.into(),
            start_ms,
            end_ms: start_ms + 500,
            text: text.into(),
        }
    }

    fn working() -> (tempfile::TempDir, Working) {
        let root = tempfile::tempdir().unwrap();
        let work = Working::new(root.path(), "a");
        std::fs::create_dir_all(work.dir()).unwrap();
        (root, work)
    }

    fn record(work: &Working, mic: &[i16], system: &[i16]) {
        let bytes = |s: &[i16]| s.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
        std::fs::create_dir(work.recording()).unwrap();
        std::fs::write(work.recording().join(MIC), bytes(mic)).unwrap();
        std::fs::write(work.recording().join(SYSTEM), bytes(system)).unwrap();
        work.close_recording().unwrap();
    }

    fn track(work: &Working, name: &str) -> Vec<i16> {
        std::fs::read(work.dir().join(name))
            .unwrap()
            .chunks(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect()
    }

    #[test]
    fn parts_are_joined_at_the_same_sample_on_both_tracks() {
        let (_root, work) = working();
        // A crash left the second track of the first part shorter.
        record(&work, &[1, 2, 3], &[7]);
        record(&work, &[4], &[8, 9]);
        assert!(work.has_sound() && work.has_new_parts() && !work.is_recording());
        work.assemble(|_| panic!("nothing to decode")).unwrap();
        assert_eq!(track(&work, MIC), [1, 2, 3, 4, 0]);
        assert_eq!(track(&work, SYSTEM), [7, 0, 0, 8, 9]);
        assert_eq!(work.samples().unwrap(), 5);
        assert!(!work.has_new_parts());
    }

    #[test]
    fn joining_goes_on_after_a_crash_without_repeating_anything() {
        let (_root, work) = working();
        record(&work, &[1, 2], &[7, 8]);
        work.assemble(|_| unreachable!()).unwrap();
        record(&work, &[3, 4], &[9, 9]);
        let part = work.parts().pop().unwrap();
        // It got as far as one and a half samples of the microphone.
        files::save_json(&part.join(JOINED), &Joined { at: 2 }).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(work.dir().join(MIC))
            .unwrap()
            .write_all(&[3, 0, 4])
            .unwrap();
        work.assemble(|_| unreachable!()).unwrap();
        assert_eq!(track(&work, MIC), [1, 2, 3, 4]);
        assert_eq!(track(&work, SYSTEM), [7, 8, 9, 9]);
    }

    #[test]
    fn a_kept_meeting_goes_on_where_it_stopped() {
        let (_root, work) = working();
        record(&work, &[100, 200, 300], &[400, 500, 600]);
        work.assemble(|_| unreachable!()).unwrap();
        // This encoder adds two samples of silence, as AAC adds some.
        work.keep(|sound, out| {
            let mut sound = sound.to_vec();
            sound.extend([0.0; 2]);
            std::fs::write(out, crate::cloud::audio::pcm16_le(&sound)).map_err(|e| e.to_string())
        })
        .unwrap();
        work.clean();
        assert!(work.has_sound() && !work.dir().join(MIC).exists());

        record(&work, &[900], &[901]);
        let decode = |path: &Path| {
            let track = Track::open(path).map_err(|e| e.to_string())?;
            track.read(0..track.len()).map_err(|e| e.to_string())
        };
        assert_eq!(work.assemble(decode).unwrap(), Earlier::Here);
        assert_eq!(track(&work, MIC), [100, 200, 300, 900]);
        assert_eq!(track(&work, SYSTEM), [400, 500, 600, 901]);
    }

    #[test]
    fn broken_earlier_sound_does_not_hold_up_the_new_part() {
        let (_root, work) = working();
        for (_, name) in KEPT {
            std::fs::write(work.dir().join(name), "not audio").unwrap();
        }
        record(&work, &[1], &[2]);
        let earlier = work.assemble(|_| Err("broken".into())).unwrap();
        assert_eq!(earlier, Earlier::Lost);
        assert_eq!(track(&work, SYSTEM), [2]);
        assert!(!work.has_kept());
    }

    #[test]
    fn the_draft_keeps_the_last_version_of_a_line() {
        let (_root, work) = working();
        assert!(work.live_lines().is_empty());
        work.append_live(&[line("other", 1000, "a"), line("me", 1000, "b")])
            .unwrap();
        work.append_live(&[line("2", 1000, "a"), line("1", 500, "c")])
            .unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(work.dir().join(LIVE))
            .unwrap()
            .write_all(b"{\"speaker\":\"1\",\"sta")
            .unwrap();
        let expected = vec![
            line("1", 500, "c"),
            line("2", 1000, "a"),
            line("me", 1000, "b"),
        ];
        assert_eq!(work.live_lines(), expected);
        work.forget_live_before(1000).unwrap();
        assert_eq!(work.live_lines(), expected[1..]);
        work.forget_live_before(5000).unwrap();
        assert!(!work.dir().join(LIVE).exists());
    }
}
