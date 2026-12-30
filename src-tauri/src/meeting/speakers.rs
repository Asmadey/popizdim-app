//! The speaker model: download, removal, and running it. Meetings and
//! "Transcribe Recording" share it.
//!
//! The model runs in a process of its own, for the reason transcription does
//! (see `engine_supervisor`): a fault in a GPU driver or a native assertion
//! ends that process and not the app, and all of the model's memory goes back
//! to the system afterwards. The process reads the track from disk itself.

use super::tracks::{Track, SAMPLE_RATE};
use super::types::{SpeakerModel, SpeakerModelProgress, SpeakerModelState};
use crate::file_transcription::download::{download_files, is_complete, DownloadError, WeightFile};
use crate::file_transcription::turns::SpeakerSegment;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::AppHandle;
use tauri_specta::Event;

const NAME: &str = "Nemotron 3";
const BASE_URL: &str = "https://huggingface.co/handy-computer/Nemotron-3-Diarization-gguf/resolve/dfb4385f5adcd8a108821404b787dbf3835b4590";
const FILE: &str = "Nemotron-3-Diarization-Q8_0.gguf";
const SIZE: u64 = 108_664_384;
const SHA256: &str = "8bb6dbb3de10c94f2b413e83e0219f6a7c4a86e3a9be3074e2b46e17b9770028";

/// Size as the app shows it.
pub const SIZE_MB: u32 = ((SIZE + 500_000) / 1_000_000) as u32;

fn weight_file() -> WeightFile {
    WeightFile {
        path: FILE.to_string(),
        size: SIZE,
        sha256: SHA256.to_string(),
    }
}

fn models_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(crate::portable::app_data_dir(app)
        .map_err(|e| e.to_string())?
        .join("models"))
}

fn model_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(models_dir(app)?.join("speakers"))
}

/// The model's file; `None` while it is not downloaded.
pub fn ready_path(app: &AppHandle) -> Option<PathBuf> {
    let dir = model_dir(app).ok()?;
    is_complete(&dir, &weight_file()).then(|| dir.join(FILE))
}

/// A download in progress, whoever started it.
#[derive(Default)]
struct Download {
    cancel: AtomicBool,
    done: Arc<AtomicU64>,
}

static DOWNLOAD: Mutex<Option<Arc<Download>>> = Mutex::new(None);
/// Tracks the model works on right now.
static IN_USE: AtomicUsize = AtomicUsize::new(0);

fn current_download() -> MutexGuard<'static, Option<Arc<Download>>> {
    DOWNLOAD.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn status(app: &AppHandle) -> SpeakerModel {
    let downloading = current_download()
        .as_ref()
        .is_some_and(|d| !d.cancel.load(Ordering::SeqCst));
    SpeakerModel {
        name: NAME.to_string(),
        size_mb: SIZE_MB,
        state: if downloading {
            SpeakerModelState::Downloading
        } else if ready_path(app).is_some() {
            SpeakerModelState::Ready
        } else {
            SpeakerModelState::Missing
        },
    }
}

/// Forgets the download however it ends.
struct Downloading;

impl Drop for Downloading {
    fn drop(&mut self) {
        *current_download() = None;
    }
}

/// Downloads the model unless it is there and blocks until it is. `progress`
/// gets the fraction done and may stop. A download that runs already is
/// followed instead of starting another one; stopping then only stops waiting.
pub fn download(
    app: &AppHandle,
    progress: &mut dyn FnMut(f32) -> ControlFlow<()>,
) -> Result<(), DownloadError> {
    let own = loop {
        let running = {
            let mut current = current_download();
            match current.as_ref() {
                Some(running) => Arc::clone(running),
                None => {
                    let own = Arc::new(Download::default());
                    *current = Some(Arc::clone(&own));
                    break own;
                }
            }
        };
        // One that is being cancelled only has to get out of the way.
        let ending = running.cancel.load(Ordering::SeqCst);
        follow(&running, progress)?;
        if !ending {
            return match ready_path(app) {
                Some(_) => Ok(()),
                None if running.cancel.load(Ordering::SeqCst) => Err(DownloadError::Cancelled),
                None => Err(DownloadError::Failed("the download failed".to_string())),
            };
        }
    };
    let outcome = {
        let _entry = Downloading;
        run_download(app, &own, progress)
    };
    // After the entry is gone, so that a listener asking for the state sees
    // the final one.
    let _ = SpeakerModelProgress {
        downloaded: if outcome.is_ok() { SIZE } else { 0 },
        total: SIZE,
        error: outcome.as_ref().err().map(|e| match e {
            DownloadError::Cancelled => "cancelled".to_string(),
            DownloadError::Failed(reason) => reason.clone(),
        }),
    }
    .emit(app);
    outcome
}

fn fraction(done: u64) -> f32 {
    done as f32 / SIZE as f32
}

/// Waits for a download of somebody else.
fn follow(
    running: &Arc<Download>,
    progress: &mut dyn FnMut(f32) -> ControlFlow<()>,
) -> Result<(), DownloadError> {
    let is_current = || {
        current_download()
            .as_ref()
            .is_some_and(|d| Arc::ptr_eq(d, running))
    };
    while is_current() {
        if progress(fraction(running.done.load(Ordering::SeqCst))).is_break() {
            return Err(DownloadError::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

fn run_download(
    app: &AppHandle,
    own: &Download,
    progress: &mut dyn FnMut(f32) -> ControlFlow<()>,
) -> Result<(), DownloadError> {
    let dir = model_dir(app).map_err(DownloadError::Failed)?;
    if is_complete(&dir, &weight_file()) {
        return Ok(());
    }
    log::info!("Downloading the speaker model into {}", dir.display());
    let mut report = |done: u64| {
        let _ = SpeakerModelProgress {
            // The last step belongs to the final event.
            downloaded: done.min(SIZE - 1),
            total: SIZE,
            error: None,
        }
        .emit(app);
        if progress(fraction(done)).is_break() || own.cancel.load(Ordering::SeqCst) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    download_files(
        BASE_URL.to_string(),
        &dir,
        vec![weight_file()],
        &own.done,
        &mut report,
    )
}

pub fn cancel_download() {
    if let Some(running) = current_download().as_ref() {
        running.cancel.store(true, Ordering::SeqCst);
    }
}

pub fn delete(app: &AppHandle) -> Result<(), String> {
    if current_download().is_some()
        || IN_USE.load(Ordering::SeqCst) > 0
        || crate::file_transcription::is_busy()
    {
        return Err("the speaker model is in use; try again when it is idle".to_string());
    }
    match std::fs::remove_file(model_dir(app)?.join(FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// At launch: removes audio left behind by a crash, and the weights of the
/// speaker model used by earlier versions (273 MB).
pub fn clean_up(app: &AppHandle) {
    let audio = file_audio_dir(app);
    let models = models_dir(app);
    std::thread::spawn(move || {
        if let Ok(dir) = audio {
            let _ = std::fs::remove_dir_all(dir);
        }
        if let Ok(dir) = models {
            remove_old_models(&dir);
        }
    });
}

fn remove_old_models(models: &Path) {
    let Ok(entries) = std::fs::read_dir(models) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("speakrs-"));
        // A symbolic link is not a directory here and stays.
        if old && entry.file_type().is_ok_and(|t| t.is_dir()) {
            match std::fs::remove_dir_all(entry.path()) {
                Ok(()) => log::info!("Removed the old model {}", entry.path().display()),
                Err(e) => log::warn!("Could not remove {}: {e}", entry.path().display()),
            }
        }
    }
}

/// Where the audio of a transcribed file waits for the model. Not the system's
/// temporary folder, so that [`clean_up`] finds it after a crash.
fn file_audio_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(crate::portable::app_data_dir(app)
        .map_err(|e| e.to_string())?
        .join("file-speakers"))
}

/// Removes the folder however the work with it ends.
struct RemovedDir(PathBuf);

impl Drop for RemovedDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            log::warn!("Could not remove {}: {e}", self.0.display());
        }
    }
}

/// [`diarize_track`] for 16 kHz mono samples in memory. One file at a time.
pub fn diarize_samples(
    app: &AppHandle,
    model: &Path,
    samples: &[f32],
    keep_going: &mut dyn FnMut() -> ControlFlow<()>,
) -> Result<Vec<SpeakerSegment>, RunError> {
    let dir = file_audio_dir(app).map_err(RunError::Failed)?;
    with_track(&dir, samples, |track| {
        diarize_track(model, track, keep_going)
    })
}

/// Gives `work` the samples as a track in `dir`, which is gone afterwards.
pub(crate) fn with_track<T>(
    dir: &Path,
    samples: &[f32],
    work: impl FnOnce(&Track) -> Result<T, RunError>,
) -> Result<T, RunError> {
    std::fs::create_dir_all(dir).map_err(failed)?;
    let _removed = RemovedDir(dir.to_path_buf());
    let path = dir.join("audio.pcm");
    let mut out = std::fs::File::create(&path).map_err(failed)?;
    for piece in samples.chunks(60 * SAMPLE_RATE) {
        out.write_all(&crate::cloud::audio::pcm16_le(piece))
            .map_err(failed)?;
    }
    drop(out);
    work(&Track::open(&path).map_err(failed)?)
}

/// Hidden first argument that turns the executable into a speaker worker:
/// `--diarize-worker <model path> <track> <result file> [--cpu-only]`.
pub const WORKER_FLAG: &str = "--diarize-worker";
const CPU_ONLY_FLAG: &str = "--cpu-only";

#[derive(Serialize, Deserialize)]
struct Segment {
    start_secs: f64,
    end_secs: f64,
    speaker: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RunError {
    /// The caller did not want to wait any longer.
    Stopped,
    Failed(String),
}

fn failed(e: impl std::fmt::Display) -> RunError {
    RunError::Failed(e.to_string())
}

struct InUse;

impl Drop for InUse {
    fn drop(&mut self) {
        IN_USE.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Finds out who speaks when. Tries again without the GPU when the first
/// worker fails. `keep_going` is asked every 100 ms; a break kills the worker.
pub fn diarize_track(
    model: &Path,
    track: &Track,
    keep_going: &mut dyn FnMut() -> ControlFlow<()>,
) -> Result<Vec<SpeakerSegment>, RunError> {
    IN_USE.fetch_add(1, Ordering::SeqCst);
    let _in_use = InUse;
    let started = Instant::now();
    let segments = match run_worker(model, track, false, keep_going) {
        Err(RunError::Failed(e)) => {
            log::warn!("Speaker model failed ({e}); trying on the CPU");
            run_worker(model, track, true, keep_going)?
        }
        other => other?,
    };
    log::info!(
        "Found who speaks in {} s of audio in {:.1?}",
        track.len() / SAMPLE_RATE,
        started.elapsed()
    );
    Ok(segments)
}

fn run_worker(
    model: &Path,
    track: &Track,
    cpu_only: bool,
    keep_going: &mut dyn FnMut() -> ControlFlow<()>,
) -> Result<Vec<SpeakerSegment>, RunError> {
    let result = track.path().with_extension("speakers.json");
    let _ = std::fs::remove_file(&result);
    let mut command = Command::new(worker_exe().map_err(failed)?);
    command
        .arg(WORKER_FLAG)
        .args([model, track.path(), &result]);
    if cpu_only {
        command.arg(CPU_ONLY_FLAG);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    // Slower than real time on any supported computer means it hangs.
    let limit = Duration::from_secs(300 + (track.len() / SAMPLE_RATE) as u64);
    let status = wait_for(command, limit, keep_going);
    let segments: Option<Result<Vec<Segment>, String>> = super::files::load_json(&result);
    let _ = std::fs::remove_file(&result);
    let status = status?;
    match segments {
        Some(Ok(segments)) if status.success() => Ok(segments
            .into_iter()
            .map(|s| SpeakerSegment {
                start_secs: s.start_secs,
                end_secs: s.end_secs,
                speaker: s.speaker,
            })
            .collect()),
        Some(Err(reason)) => Err(RunError::Failed(reason)),
        _ => Err(RunError::Failed(format!(
            "the speaker process ended with {status}"
        ))),
    }
}

#[cfg(not(test))]
pub(super) use crate::engine_supervisor::worker_exe;

/// Tests run inside another executable: the app has to be built before them.
#[cfg(test)]
pub(super) fn worker_exe() -> std::io::Result<PathBuf> {
    Ok(Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/popizdim"))
}

/// Runs `command` to its end, but kills it after `limit` or when `keep_going`
/// breaks.
fn wait_for(
    mut command: Command,
    limit: Duration,
    keep_going: &mut dyn FnMut() -> ControlFlow<()>,
) -> Result<std::process::ExitStatus, RunError> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    let started = Instant::now();
    let error = loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if keep_going().is_break() => break RunError::Stopped,
            Ok(None) if started.elapsed() > limit => {
                break failed("the speaker model does not respond")
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => break failed(e),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(error)
}

/// Whether this process was started as a speaker worker. Checked in `main`
/// before anything else runs.
pub fn is_worker_invocation() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == WORKER_FLAG)
}

pub fn run_worker_process() -> i32 {
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    let [model, track, result, rest @ ..] = args.as_slice() else {
        return 2;
    };
    // The app is gone: don't keep computing for nobody.
    #[cfg(unix)]
    exit_with_parent();
    let segments = compute(
        Path::new(model),
        Path::new(track),
        rest.iter().any(|a| a == CPU_ONLY_FLAG),
    )
    .map(|segments| {
        segments
            .into_iter()
            .map(|s| Segment {
                start_secs: s.start_secs,
                end_secs: s.end_secs,
                speaker: s.speaker,
            })
            .collect::<Vec<_>>()
    });
    let code = i32::from(segments.is_err());
    if super::files::save_json(Path::new(result), &segments).is_err() {
        return 2;
    }
    // Skips C++ static destructors, which can trip ggml-metal's teardown
    // checks (see `engine_supervisor::worker`).
    // SAFETY: `_exit` only ends the process.
    unsafe { libc::_exit(code) }
}

#[cfg(unix)]
fn exit_with_parent() {
    // SAFETY: getppid has no preconditions.
    let parent = unsafe { libc::getppid() };
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        // SAFETY: as above; `_exit` only ends the process.
        unsafe {
            if libc::getppid() != parent {
                libc::_exit(3);
            }
        }
    });
}

/// Runs the model in this process. It gets the track in small pieces, so
/// memory does not grow with the length of the recording.
pub(crate) fn compute(
    model: &Path,
    track: &Path,
    cpu_only: bool,
) -> Result<Vec<SpeakerSegment>, String> {
    let track = Track::open(track).map_err(|e| e.to_string())?;
    let text = |e: transcribe_cpp::Error| e.to_string();
    if cpu_only {
        transcribe_cpp::init_backends_with(None::<&Path>, transcribe_cpp::BackendMask::CPU)
            .map_err(text)?;
    } else {
        transcribe_cpp::init_backends_default().map_err(text)?;
    }
    let mut session = transcribe_cpp::Model::load(model)
        .and_then(|m| m.diarize_session())
        .map_err(text)?;
    let options = transcribe_cpp::DiarizeOptions::default();
    let mut stream = session.stream(&options).map_err(text)?;
    const PIECE: usize = 30 * SAMPLE_RATE;
    let mut start = 0;
    while start < track.len() {
        let end = (start + PIECE).min(track.len());
        let samples = track.read(start..end).map_err(|e| e.to_string())?;
        stream.feed(&samples).map_err(text)?;
        start = end;
    }
    let mut segments: Vec<SpeakerSegment> = stream
        .flush()
        .map_err(text)?
        .segments
        .iter()
        .map(|s| SpeakerSegment {
            start_secs: s.t0_ms as f64 / 1000.0,
            end_secs: s.t1_ms as f64 / 1000.0,
            speaker: s.speaker_id.to_string(),
        })
        .collect();
    segments.sort_by(|a, b| a.start_secs.total_cmp(&b.start_secs));
    Ok(segments)
}

/// Downloads the model into `dir` the way the app does.
#[cfg(test)]
pub(crate) fn fetch_for_tests(dir: &Path) -> Result<PathBuf, String> {
    if !is_complete(dir, &weight_file()) {
        download_files(
            BASE_URL.to_string(),
            dir,
            vec![weight_file()],
            &Arc::new(AtomicU64::new(0)),
            &mut |_| ControlFlow::Continue(()),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_is_pinned() {
        let revision = BASE_URL.rsplit('/').next().unwrap();
        assert_eq!(revision.len(), 40);
        assert_eq!(SHA256.len(), 64);
        assert_eq!(SIZE_MB, 109);
    }

    #[test]
    fn only_folders_of_the_old_model_are_removed() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        for dir in [
            "speakrs-67f963b6/nested",
            "speakers",
            "speakrs",
            "my-speakrs-1",
        ] {
            std::fs::create_dir_all(models.join(dir)).unwrap();
        }
        std::fs::write(models.join("speakrs-note.txt"), b"x").unwrap();
        std::fs::create_dir(root.path().join("speakrs-outside")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            root.path().join("speakrs-outside"),
            models.join("speakrs-link"),
        )
        .unwrap();

        remove_old_models(&models);
        remove_old_models(&root.path().join("missing"));

        assert!(!models.join("speakrs-67f963b6").exists());
        for kept in ["speakers", "speakrs", "my-speakrs-1", "speakrs-note.txt"] {
            assert!(models.join(kept).exists(), "{kept}");
        }
        assert!(root.path().join("speakrs-outside").exists());
    }

    #[test]
    fn the_audio_of_a_file_is_gone_on_every_path() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("file-speakers");
        let samples = vec![0.25; 61 * SAMPLE_RATE];
        let len = with_track(&dir, &samples, |track| {
            assert!(track.path().exists());
            assert!((track.read(0..1).map_err(failed)?[0] - 0.25).abs() < 1e-3);
            Ok(track.len())
        });
        assert_eq!(len, Ok(samples.len()));
        assert!(!dir.exists());
        for error in [RunError::Stopped, failed("broken")] {
            assert!(with_track::<()>(&dir, &samples, |_| Err(error)).is_err());
            assert!(!dir.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_kills_the_worker_at_once() {
        let sleep = || {
            let mut command = Command::new("sleep");
            command.arg("30");
            command
        };
        let started = Instant::now();
        let mut polls = 0;
        let stopped = wait_for(sleep(), Duration::from_secs(60), &mut || {
            polls += 1;
            if polls == 3 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        assert_eq!(stopped, Err(RunError::Stopped));
        let hung = wait_for(sleep(), Duration::ZERO, &mut || ControlFlow::Continue(()));
        assert!(matches!(hung, Err(RunError::Failed(_))));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
