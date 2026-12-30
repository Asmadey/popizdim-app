//! Two threads, one per source: each opens its device, writes what arrives to its track and opens
//! the device again when it changes or falls silent.

use super::capture::{now_ticks, ticks_to_secs, Capture};
use super::permission;
use crate::track::Track;
use crate::{Config, Error, Event, MicChoice, Permission, Recording, Result, Source};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(100);
/// A device that delivers nothing for this long is considered dead.
const DEAD_AFTER: Duration = Duration::from_secs(3);
const RETRY_AFTER: Duration = Duration::from_secs(1);
const SYNC_EVERY: Duration = Duration::from_secs(1);
const CHECK_PERMISSION_EVERY: Duration = Duration::from_secs(2);
/// A silent source's track is this far behind, so that late packets still find their place.
const PAD_BEHIND_SECS: f64 = 2.0;
/// Core Audio may hang for a while when devices change; `stop` does not wait for it longer.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

struct Shared {
    start: u64,
    /// End of the recording in ticks; 0 while it runs.
    end: AtomicU64,
    ended: (Mutex<bool>, Condvar),
    on_event: Box<dyn Fn(Event) + Send + Sync>,
}

impl Shared {
    fn secs(&self, ticks: u64) -> f64 {
        if ticks >= self.start {
            ticks_to_secs(ticks - self.start)
        } else {
            -ticks_to_secs(self.start - ticks)
        }
    }

    fn end_ticks(&self) -> Option<u64> {
        Some(self.end.load(Ordering::Acquire)).filter(|&end| end != 0)
    }

    /// Ends the recording. Returns false if it had already ended.
    fn end_now(&self) -> bool {
        let first = self
            .end
            .compare_exchange(0, now_ticks(), Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        *self.ended.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.ended.1.notify_all();
        first
    }

    fn wait(&self, time: Duration) {
        let ended = self.ended.0.lock().unwrap_or_else(|e| e.into_inner());
        if !*ended {
            let _ = self.ended.1.wait_timeout(ended, time);
        }
    }
}

pub struct Recorder {
    shared: Arc<Shared>,
    config: Config,
    /// Closed once both threads are gone.
    finished: Receiver<()>,
}

impl Recorder {
    pub fn start(config: Config, on_event: impl Fn(Event) + Send + Sync + 'static) -> Result<Self> {
        if !super::supported() {
            return Err(Error::new("recording needs macOS 14.2 or newer"));
        }
        std::fs::create_dir_all(&config.dir)?;
        let sources = [Source::Mic, Source::System];
        if sources
            .iter()
            .any(|&s| crate::track_path(&config.dir, s).exists())
        {
            return Err(Error::new("the folder already contains a recording"));
        }
        let mut tracks = Vec::new();
        for source in sources {
            let track = Track::create(&crate::track_path(&config.dir, source))?;
            tracks.push((source, track));
        }
        let shared = Arc::new(Shared {
            start: now_ticks(),
            end: AtomicU64::new(0),
            ended: Default::default(),
            on_event: Box::new(on_event),
        });
        let (sender, finished) = channel::<()>();
        // Should a thread fail to start, dropping this ends the other one.
        let recorder = Self {
            shared: shared.clone(),
            config: config.clone(),
            finished,
        };
        for (source, track) in tracks {
            let shared = shared.clone();
            let mic = config.mic.clone();
            let sender = sender.clone();
            std::thread::Builder::new()
                .name(format!("meeting-{source:?}"))
                .spawn(move || run(source, &mic, track, &shared, sender))?;
        }
        Ok(recorder)
    }

    pub fn elapsed(&self) -> Duration {
        let until = self.shared.end_ticks().unwrap_or_else(now_ticks);
        Duration::from_secs_f64(self.shared.secs(until).max(0.0))
    }

    pub fn stop(self) -> Result<Recording> {
        self.end();
        Recording::open(&self.config.dir)
    }

    fn end(&self) {
        self.shared.end_now();
        // Nothing is ever sent: this returns when both threads have dropped their senders.
        let _: std::result::Result<(), RecvTimeoutError> = self.finished.recv_timeout(STOP_TIMEOUT);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.end();
    }
}

fn run(source: Source, mic: &MicChoice, mut track: Track, shared: &Shared, _alive: Sender<()>) {
    if let Err(e) = record(source, mic, &mut track, shared) {
        // The disk is full, or the file is gone: there is no point in going on with either track.
        if shared.end_now() {
            (shared.on_event)(Event::Fatal(e.to_string()));
        }
    }
}

fn record(
    source: Source,
    mic: &MicChoice,
    track: &mut Track,
    shared: &Shared,
) -> std::io::Result<()> {
    let service = match source {
        Source::Mic => permission::MICROPHONE,
        Source::System => permission::SYSTEM_AUDIO,
    };
    let mut capture: Option<Capture> = None;
    let mut open_at = Instant::now();
    let mut last_packet = Instant::now();
    let mut last_sync = Instant::now();
    let mut last_permission_check: Option<Instant> = None;
    let mut denied = false;
    // Without the permission macOS delivers zeros and reports no error.
    let mut only_zeros = true;
    let mut lost = false;
    let mut samples = Vec::new();

    let lose = |lost: &mut bool, reason: String| {
        if !std::mem::replace(lost, true) {
            (shared.on_event)(Event::Lost { source, reason });
        }
    };

    loop {
        let end = shared.end_ticks();
        if let Some(end) = end {
            track.limit_to_secs(shared.secs(end));
        } else if capture.is_none() && Instant::now() >= open_at {
            match Capture::open(source, mic) {
                Ok(opened) => {
                    capture = Some(opened);
                    only_zeros = true;
                    last_packet = Instant::now();
                }
                Err(e) => {
                    lose(&mut lost, e.to_string());
                    open_at = Instant::now() + RETRY_AFTER;
                }
            }
        }

        let mut received = false;
        if let Some(capture) = &mut capture {
            while let Some(packet) = capture.read(&mut samples) {
                received = true;
                only_zeros = only_zeros && samples.iter().all(|&s| s == 0.0);
                let time = shared.secs(packet.ticks);
                track.push(time, capture.rate(), &samples, packet.discontinuity)?;
            }
        }
        if end.is_some() {
            drop(capture);
            return track.finish();
        }

        if received {
            last_packet = Instant::now();
        }
        if capture.is_some() {
            let check = last_permission_check.is_none_or(|t| t.elapsed() >= CHECK_PERMISSION_EVERY);
            let mut granted_now = false;
            if only_zeros && check {
                let now_denied = permission::state(service) == Permission::Denied;
                granted_now = denied && !now_denied;
                denied = now_denied;
                last_permission_check = Some(Instant::now());
            }
            let refused = only_zeros && denied;
            let trouble = capture.as_ref().and_then(Capture::changed).or_else(|| {
                (last_packet.elapsed() >= DEAD_AFTER)
                    .then_some("the sound device stopped responding")
            });
            if let Some(reason) = trouble {
                lose(&mut lost, reason.to_string());
                let dead = last_packet.elapsed() >= DEAD_AFTER;
                open_at = Instant::now() + if dead { RETRY_AFTER } else { Duration::ZERO };
                capture = None;
                track.end_input()?;
                // Open the new device at once.
                continue;
            } else if refused {
                lose(&mut lost, "macOS does not allow recording".to_string());
            } else if granted_now {
                // A device opened without the permission stays silent.
                capture = None;
                open_at = Instant::now();
                continue;
            } else if received && std::mem::take(&mut lost) {
                (shared.on_event)(Event::Restored(source));
            }
        }

        if last_packet.elapsed().as_secs_f64() > PAD_BEHIND_SECS {
            track.end_input()?;
            track.pad_to_secs(shared.secs(now_ticks()) - PAD_BEHIND_SECS)?;
        }
        if last_sync.elapsed() >= SYNC_EVERY {
            last_sync = Instant::now();
            // SAFETY: the descriptor belongs to the open file. Errors show up in the next write.
            unsafe { libc::fsync(track.file().as_raw_fd()) };
        }
        shared.wait(TICK);
    }
}
