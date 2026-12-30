//! Notices that a call has begun: a call app or a browser uses the microphone
//! and plays sound at the same time. Core Audio tells who does; nothing is
//! listened to.

use super::{lock, MeetingManager};
use meeting_capture::{AudioProcess, ProcessWatch};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Shorter is a test of the microphone or a ringing sound.
const SETTLED: Duration = Duration::from_secs(3);
/// A microphone that is free for so long ends the call. Apps let go of it for
/// a moment when a headset is connected.
const RELEASED: Duration = Duration::from_secs(10);
/// Core Audio tells when a process begins to use sound, but not when one that
/// plays already begins to listen as well.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// Bundle ids and names of apps that people talk to each other in. Everything
/// else that listens is left alone: dictation tools, recorders, Popizdim.
const APPS: [(&str, &str); 29] = [
    ("us.zoom.xos", "Zoom"),
    ("us.zoom.CptHost", "Zoom"),
    ("com.microsoft.teams", "Microsoft Teams"),
    ("com.microsoft.teams2", "Microsoft Teams"),
    ("com.apple.FaceTime", "FaceTime"),
    // Has the sound of FaceTime and of calls taken over from an iPhone.
    ("com.apple.avconferenced", "FaceTime"),
    ("com.tinyspeck.slackmacgap", "Slack"),
    ("com.hnc.Discord", "Discord"),
    ("ru.keepcoder.Telegram", "Telegram"),
    ("com.tdesktop.Telegram", "Telegram"),
    ("net.whatsapp.WhatsApp", "WhatsApp"),
    ("desktop.WhatsApp", "WhatsApp"),
    ("com.cisco.webexmeetingsapp", "Webex"),
    ("Cisco-Systems.Spark", "Webex"),
    ("com.webex.meetingmanager", "Webex"),
    ("com.skype.skype", "Skype"),
    ("com.viber.osx", "Viber"),
    ("org.whispersystems.signal-desktop", "Signal"),
    // Google Meet and all others that live in a page.
    ("com.google.Chrome", "Google Chrome"),
    ("com.apple.Safari", "Safari"),
    ("com.apple.WebKit.GPU", "Safari"),
    ("org.mozilla.firefox", "Firefox"),
    ("com.microsoft.edgemac", "Microsoft Edge"),
    ("company.thebrowser.Browser", "Arc"),
    ("company.thebrowser.dia", "Dia"),
    ("com.brave.Browser", "Brave"),
    ("com.operasoftware.Opera", "Opera"),
    ("com.vivaldi.Vivaldi", "Vivaldi"),
    ("ru.yandex.desktop.yandex-browser", "Яндекс Браузер"),
];

/// The call app a process belongs to. Helpers have the app's id with more
/// after it: `com.google.Chrome.helper`.
fn call_app(bundle_id: &str) -> Option<&'static str> {
    APPS.iter()
        .find(|(id, _)| {
            bundle_id.len() >= id.len()
                && bundle_id.is_char_boundary(id.len())
                && bundle_id[..id.len()].eq_ignore_ascii_case(id)
                && matches!(bundle_id.as_bytes().get(id.len()), None | Some(b'.'))
        })
        .map(|(_, name)| *name)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Began(&'static str),
    Ended(&'static str),
}

struct Call {
    since: Instant,
    /// When the microphone was last seen free.
    released: Option<Instant>,
    /// It counts as a call, and nothing more is said about it until its end.
    told: bool,
}

/// Which calls go on. Knows nothing of Core Audio or the app.
#[derive(Default)]
pub struct Calls(BTreeMap<&'static str, Call>);

impl Calls {
    pub fn update(&mut self, processes: &[AudioProcess], now: Instant) -> Vec<Change> {
        // An app can listen in one process and play in another.
        let mut uses: BTreeMap<&'static str, (bool, bool)> = BTreeMap::new();
        for process in processes {
            if let Some(app) = call_app(&process.bundle_id) {
                let (input, output) = uses.entry(app).or_default();
                *input |= process.input;
                *output |= process.output;
            }
        }
        for (app, (input, output)) in &uses {
            if *input && *output {
                self.0.entry(app).or_insert(Call {
                    since: now,
                    released: None,
                    told: false,
                });
            }
        }
        let mut changes = Vec::new();
        self.0.retain(|app, call| {
            let (input, output) = uses.get(app).copied().unwrap_or_default();
            if !call.told {
                // Both, without a break.
                if !(input && output) {
                    return false;
                }
                if now.duration_since(call.since) >= SETTLED {
                    call.told = true;
                    changes.push(Change::Began(app));
                }
                return true;
            }
            // During a call it may be silent for a while.
            if input {
                call.released = None;
                return true;
            }
            let since = *call.released.get_or_insert(now);
            let goes_on = now.duration_since(since) < RELEASED;
            if !goes_on {
                changes.push(Change::Ended(app));
            }
            goes_on
        });
        changes
    }

    /// How long nothing can change without news from Core Audio.
    pub fn wait(&self, now: Instant) -> Duration {
        self.0
            .values()
            .filter_map(|call| match (call.told, call.released) {
                (false, _) => Some(call.since + SETTLED),
                (true, Some(released)) => Some(released + RELEASED),
                (true, None) => None,
            })
            .map(|at| at.saturating_duration_since(now))
            .min()
            .unwrap_or(LOOK_AGAIN)
            .min(LOOK_AGAIN)
    }
}

impl MeetingManager {
    /// Runs on a thread of its own, for as long as the app does.
    pub(super) fn watch_calls(self: Arc<Self>) {
        const LONG: Duration = Duration::from_secs(3600);
        let mut watch: Option<ProcessWatch> = None;
        let mut calls = Calls::default();
        loop {
            let settings = self.settings();
            if !settings.meeting_enabled || !settings.meeting_offer_calls {
                if watch.take().is_some() {
                    calls = Calls::default();
                    self.withdraw_call(None);
                }
                self.calls_bell.wait(LONG);
                continue;
            }
            let processes = watch
                .get_or_insert_with(|| {
                    let bell = Arc::clone(&self.calls_bell);
                    ProcessWatch::start(move || bell.ring())
                })
                .read();
            for change in calls.update(&processes, Instant::now()) {
                match change {
                    Change::Began(app) => self.call_began(app, settings.meeting_auto_start),
                    Change::Ended(app) => self.withdraw_call(Some(app)),
                }
            }
            self.calls_bell.wait(calls.wait(Instant::now()));
        }
    }

    fn call_began(self: &Arc<Self>, app: &str, auto_start: bool) {
        // Asked once per call, and not at all about one that is recorded.
        if self.is_recording() {
            return;
        }
        log::info!("A call began in {app}");
        if !auto_start {
            lock(&self.machine).call_found(app);
        } else {
            self.start_or_tell();
        }
        self.publish();
    }

    /// Takes the question back, `app: None` whatever app it is about. A
    /// recording goes on: only its owner ends it.
    fn withdraw_call(&self, app: Option<&str>) {
        let withdrawn = {
            let mut machine = lock(&self.machine);
            let is_asked = machine
                .asked_call()
                .is_some_and(|asked| app.is_none_or(|app| app == asked));
            if is_asked {
                machine.call_over();
            }
            is_asked
        };
        if withdrawn {
            self.publish();
        }
    }

    /// The answer to the question about a call.
    pub fn answer_call(self: &Arc<Self>, record: bool) -> Result<(), String> {
        self.withdraw_call(None);
        if record {
            self.start_or_tell();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(bundle_id: &str, input: bool, output: bool) -> AudioProcess {
        AudioProcess {
            bundle_id: bundle_id.into(),
            input,
            output,
        }
    }

    /// Goes through states of the microphone and the sound, each with the
    /// seconds it lasts, looking once a second.
    fn play(
        calls: &mut Calls,
        start: Instant,
        states: &[(u64, &[AudioProcess])],
    ) -> Vec<(u64, Change)> {
        let mut at = 0;
        let mut changes = Vec::new();
        for (secs, processes) in states {
            for _ in 0..*secs {
                let now = start + Duration::from_secs(at);
                changes.extend(calls.update(processes, now).into_iter().map(|c| (at, c)));
                at += 1;
            }
        }
        changes
    }

    #[test]
    fn a_call_is_told_once_until_the_microphone_is_free() {
        use Change::{Began, Ended};
        let on = [process("us.zoom.xos", true, true)];
        let muted = [process("us.zoom.xos", true, false)];
        let off = [process("us.zoom.xos", false, true)];
        let mut calls = Calls::default();
        let changes = play(
            &mut calls,
            Instant::now(),
            &[
                // Only ringing, then too short, then a call with pauses.
                (5, &off),
                (2, &on),
                (1, &[]),
                (10, &on),
                (60, &muted),
                (8, &off),
                (10, &on),
                (30, &[]),
                (5, &on),
            ],
        );
        assert_eq!(
            changes,
            [
                (11, Began("Zoom")),
                (106, Ended("Zoom")),
                (129, Began("Zoom"))
            ]
        );
    }

    #[test]
    fn helpers_count_together_and_apps_apart() {
        let browser = [
            process("com.google.Chrome.helper", true, false),
            process("com.google.Chrome", false, true),
            process("com.tinyspeck.slackmacgap.helper", true, true),
        ];
        let mut calls = Calls::default();
        let changes = play(&mut calls, Instant::now(), &[(4, &browser)]);
        assert_eq!(
            changes,
            [
                (3, Change::Began("Google Chrome")),
                (3, Change::Began("Slack"))
            ]
        );
    }

    #[test]
    fn dictation_tools_and_popizdim_are_no_calls() {
        let others = [
            process("com.popizdim.desktop", true, true),
            process("com.superduper.superwhisper", true, true),
            process("com.electron.wispr-flow", true, true),
            process("com.apple.QuickTimePlayerX", true, true),
            process("com.apple.CoreSpeech", true, true),
            process("com.google.ChromeRecorder", true, true),
            process("", true, true),
        ];
        let mut calls = Calls::default();
        assert!(play(&mut calls, Instant::now(), &[(10, &others)]).is_empty());
        assert_eq!(calls.wait(Instant::now()), LOOK_AGAIN);
        assert_eq!(call_app("COM.APPLE.facetime"), Some("FaceTime"));
        assert_eq!(
            call_app("com.microsoft.teams2.helper"),
            Some("Microsoft Teams")
        );
        assert_eq!(call_app("com.hnc.DiscordПТБ"), None);
    }

    #[test]
    fn it_looks_again_when_something_can_have_changed() {
        let now = Instant::now();
        let on = [process("us.zoom.xos", true, true)];
        let mut calls = Calls::default();
        calls.update(&on, now);
        assert_eq!(
            calls.wait(now + Duration::from_secs(1)),
            SETTLED - Duration::from_secs(1)
        );
        calls.update(&on, now + SETTLED);
        assert_eq!(calls.wait(now + SETTLED), LOOK_AGAIN);
        calls.update(&[], now + SETTLED);
        assert_eq!(calls.wait(now + SETTLED), RELEASED.min(LOOK_AGAIN));
    }
}
