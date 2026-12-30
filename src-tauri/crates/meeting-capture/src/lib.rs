//! Records a meeting as two aligned tracks: the microphone and everything the Mac plays.
//!
//! Tracks are headerless s16le 16 kHz mono files that grow while recording, so a crash loses at
//! most the last second.

mod echo;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", test))]
mod track;

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Sample rate of both tracks and of every buffer in this crate's API.
pub const SAMPLE_RATE: u32 = 16_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl Error {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicChoice {
    /// The macOS default input, also when it changes during the recording.
    FollowSystem,
    /// The input device with this name.
    Named(String),
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Directory for the tracks. Created if missing; must not contain a recording yet.
    pub dir: PathBuf,
    pub mic: MicChoice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Mic,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The source gives no audio; it is retried until `Restored`.
    Lost {
        source: Source,
        reason: String,
    },
    Restored(Source),
    /// Recording has ended (disk full). What was recorded so far is kept; call `stop`.
    Fatal(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Granted,
    Denied,
    Unknown,
}

/// A running recording. Dropping it stops the recording too.
pub struct Recorder(#[cfg(target_os = "macos")] macos::recorder::Recorder);

impl Recorder {
    /// Starts both tracks. A source that cannot be opened is reported as `Lost` and retried.
    ///
    /// `on_event` is called from the recording threads: it must return soon and must not stop the
    /// recorder itself.
    #[cfg(target_os = "macos")]
    pub fn start(config: Config, on_event: impl Fn(Event) + Send + Sync + 'static) -> Result<Self> {
        macos::recorder::Recorder::start(config, on_event).map(Self)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn start(
        _config: Config,
        _on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self> {
        Err(Error::new("recording needs macOS 14.2 or newer"))
    }

    /// Time since the start, including time the Mac slept.
    pub fn elapsed(&self) -> Duration {
        #[cfg(target_os = "macos")]
        return self.0.elapsed();
        #[cfg(not(target_os = "macos"))]
        Duration::ZERO
    }

    pub fn stop(self) -> Result<Recording> {
        #[cfg(target_os = "macos")]
        return self.0.stop();
        #[cfg(not(target_os = "macos"))]
        Err(Error::new("recording needs macOS 14.2 or newer"))
    }
}

fn track_path(dir: &Path, source: Source) -> PathBuf {
    dir.join(match source {
        Source::Mic => "mic.pcm",
        Source::System => "system.pcm",
    })
}

/// s16le to samples. Half a sample at the end, left by a crash, is dropped.
fn decode(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks()
        .0
        .iter()
        .map(|&sample| i16::from_le_bytes(sample) as f32 / 32768.0)
        .collect()
}

/// A finished (or interrupted) recording on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
    pub dir: PathBuf,
    pub duration: Duration,
}

impl Recording {
    /// Opens a recording, also one interrupted by a crash. Fails if neither track exists.
    pub fn open(dir: &Path) -> Result<Self> {
        let samples = Self::len(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            duration: Duration::from_secs_f64(samples as f64 / SAMPLE_RATE as f64),
        })
    }

    /// Length of the longer track, in samples.
    fn len(dir: &Path) -> Result<usize> {
        [Source::Mic, Source::System]
            .iter()
            .filter_map(|&s| std::fs::metadata(track_path(dir, s)).ok())
            .map(|m| (m.len() / 2) as usize)
            .max()
            .ok_or_else(|| Error::new(format!("no recording in {}", dir.display())))
    }

    /// The whole track, 16 kHz mono. Both tracks have the same length: one that a crash left
    /// shorter, or that is missing, ends in silence.
    pub fn read(&self, source: Source) -> Result<Vec<f32>> {
        let len = Self::len(&self.dir)?;
        let mut samples = match std::fs::read(track_path(&self.dir, source)) {
            Ok(bytes) => decode(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        samples.resize(len, 0.0);
        Ok(samples)
    }
}

/// Whether this Mac can record system audio (macOS 14.2+).
pub fn supported() -> bool {
    #[cfg(target_os = "macos")]
    return macos::supported();
    #[cfg(not(target_os = "macos"))]
    false
}

pub fn system_audio_permission() -> Permission {
    #[cfg(target_os = "macos")]
    return macos::permission::state(macos::permission::SYSTEM_AUDIO);
    #[cfg(not(target_os = "macos"))]
    Permission::Unknown
}

/// Shows the macOS prompt if it was not answered yet. `done` may run on any thread.
///
/// The app needs `NSAudioCaptureUsageDescription` in its Info.plist.
pub fn request_system_audio_permission(done: impl FnOnce(bool) + Send + 'static) {
    #[cfg(target_os = "macos")]
    macos::permission::request(done);
    #[cfg(not(target_os = "macos"))]
    done(false)
}

/// An app, or a part of one, that Core Audio knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioProcess {
    /// Empty for programs without one.
    pub bundle_id: String,
    /// It listens to a microphone.
    pub input: bool,
    /// It plays sound, or silence.
    pub output: bool,
}

/// Tells when an app begins or ends to use sound (macOS 14.2+, nothing elsewhere).
pub struct ProcessWatch(#[cfg(target_os = "macos")] macos::processes::Watch);

impl ProcessWatch {
    /// `on_change` is called on a thread of Core Audio and has to return at once. Changes of
    /// processes are told from the first [`Self::read`] on, which has to follow every change:
    /// it takes in the processes that are new.
    #[cfg(target_os = "macos")]
    pub fn start(on_change: impl Fn() + Send + Sync + 'static) -> Self {
        Self(macos::processes::Watch::start(Box::new(on_change)))
    }

    #[cfg(not(target_os = "macos"))]
    pub fn start(_on_change: impl Fn() + Send + Sync + 'static) -> Self {
        Self()
    }

    pub fn read(&mut self) -> Vec<AudioProcess> {
        #[cfg(target_os = "macos")]
        return self.0.read();
        #[cfg(not(target_os = "macos"))]
        Vec::new()
    }
}

/// Removes the echo of `system` from `mic`. Returns as many samples as `mic` has; without an echo
/// they are the same samples.
pub fn cancel_echo(mic: &[f32], system: &[f32]) -> Vec<f32> {
    echo::cancel(mic, system)
}

/// Mixes both tracks into one mono AAC file. `out` must not exist yet.
#[cfg(target_os = "macos")]
pub fn write_m4a(mic: &[f32], system: &[f32], out: &Path) -> Result<()> {
    let gain = mix_gain(mic, system);
    macos::m4a::write(mic.len().max(system.len()), out, |at, chunk| {
        for (i, sample) in chunk.iter_mut().enumerate() {
            *sample = mixed(mic, system, at + i) * gain;
        }
    })
}

#[cfg(not(target_os = "macos"))]
pub fn write_m4a(_mic: &[f32], _system: &[f32], _out: &Path) -> Result<()> {
    Err(Error::new("writing m4a needs macOS"))
}

#[cfg(any(target_os = "macos", test))]
fn mixed(mic: &[f32], system: &[f32], at: usize) -> f32 {
    let get = |track: &[f32]| track.get(at).copied().unwrap_or(0.0);
    get(mic) + get(system)
}

/// The level at which the loudest moment of the mix just fits: at most 6 dB down.
#[cfg(any(target_os = "macos", test))]
fn mix_gain(mic: &[f32], system: &[f32]) -> f32 {
    let peak = (0..mic.len().max(system.len()))
        .map(|at| mixed(mic, system, at).abs())
        .fold(0.0, f32::max);
    // The encoder overshoots a little.
    (0.9 / peak.max(0.9)).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("mc-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn opens_what_a_crash_left() {
        let dir = TempDir::new("crash");
        assert!(Recording::open(&dir.0).is_err());

        // 3 samples and half of a fourth; the other track is shorter.
        let mic = [0x00, 0x40, 0x00, 0xC0, 0x00, 0x00, 0x12];
        std::fs::write(dir.0.join("mic.pcm"), mic).unwrap();
        std::fs::write(dir.0.join("system.pcm"), [0x00, 0x20]).unwrap();
        let recording = Recording::open(&dir.0).unwrap();
        assert_eq!(recording.duration, Duration::from_secs_f64(3.0 / 16_000.0));
        assert_eq!(recording.read(Source::Mic).unwrap(), [0.5, -0.5, 0.0]);
        assert_eq!(recording.read(Source::System).unwrap(), [0.25, 0.0, 0.0]);

        std::fs::remove_file(dir.0.join("system.pcm")).unwrap();
        let recording = Recording::open(&dir.0).unwrap();
        assert_eq!(recording.read(Source::System).unwrap(), [0.0; 3]);

        std::fs::write(dir.0.join("mic.pcm"), []).unwrap();
        let recording = Recording::open(&dir.0).unwrap();
        assert_eq!(recording.duration, Duration::ZERO);
        assert!(recording.read(Source::Mic).unwrap().is_empty());
    }

    #[test]
    fn mixes_without_clipping() {
        let (loud, quiet) = ([0.9, -0.9, 0.1], [0.8, -1.0]);
        let gain = mix_gain(&loud, &quiet);
        for at in 0..3 {
            assert!((mixed(&loud, &quiet, at) * gain).abs() <= 0.9001);
        }
        assert_eq!(mix_gain(&[0.2, 0.3], &[0.1]), 1.0);
        assert_eq!(mix_gain(&[], &[]), 1.0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn writes_m4a() {
        let dir = TempDir::new("m4a");
        let out = dir.0.join("Встреча 2.m4a");
        let tone = |hz: f32, secs: usize| -> Vec<f32> {
            (0..secs * 16_000)
                .map(|i| (i as f32 * hz * std::f32::consts::TAU / 16_000.0).sin() * 0.9)
                .collect()
        };
        write_m4a(&tone(300.0, 20), &tone(500.0, 15), &out).unwrap();
        // 20 s at 32 kbit/s.
        let size = std::fs::metadata(&out).unwrap().len();
        assert!((60_000..110_000).contains(&size), "{size}");
        assert!(write_m4a(&[0.0], &[0.0], &out).is_err(), "overwrote a file");
        assert!(write_m4a(&[0.0], &[0.0], &dir.0.join("none/x.m4a")).is_err());
    }
}
