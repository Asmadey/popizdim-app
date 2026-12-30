//! What the meeting feature is doing and what the window under the tray icon
//! shows: a state machine without I/O. Several meetings can be in it at once,
//! one being recorded while earlier ones are processed in order.

use super::types::{
    MeetingPhase, MeetingPopup, MeetingPopupKind as Kind, MeetingSource, MeetingStatus,
    UploadTarget,
};

/// Colour of the dot on the tray icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
    Recording,
    Processing,
    Problem,
}

/// A recorded meeting on its way to a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meeting {
    pub id: String,
    pub title: String,
    pub duration_secs: u32,
    /// Connected clouds. The user is asked about them unless `answer` is known.
    pub targets: Vec<UploadTarget>,
    pub answer: Option<bool>,
    pub audio_goes_to_cloud: bool,
}

/// The transcript a job ended with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    pub title: String,
    pub file: String,
    /// A remark for the user, e.g. that the summary failed.
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Stage {
    Queued,
    Running,
    /// Processed; the question about the cloud is still open.
    Waiting(Finished),
    Uploading(Finished),
}

struct Job {
    meeting: Meeting,
    stage: Stage,
    /// The recording went on while this was processed: once more, all of it.
    again: Option<Meeting>,
}

struct Popup {
    /// Empty for a problem of the running recording.
    id: String,
    view: MeetingPopup,
}

/// What to do after a transcript is ready or the user has answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Nothing,
    Upload(String),
}

#[derive(Default)]
pub struct Machine {
    recording: bool,
    jobs: Vec<Job>,
    popups: Vec<Popup>,
}

impl MeetingStatus {
    pub fn idle() -> Self {
        Self {
            phase: MeetingPhase::Idle,
            elapsed_secs: 0,
            popup: None,
        }
    }
}

fn priority(kind: Kind) -> u8 {
    match kind {
        Kind::SourceLost => 0,
        Kind::CallFound => 1,
        Kind::AskUpload => 2,
        Kind::Failed | Kind::UploadFailed => 3,
        Kind::Done => 4,
    }
}

impl Machine {
    pub fn is_recording(&self) -> bool {
        self.recording
    }

    /// Whether meetings are being processed or uploaded.
    pub fn is_working(&self) -> bool {
        self.jobs
            .iter()
            .any(|j| !matches!(j.stage, Stage::Waiting(_)))
    }

    /// Whether the meeting is still on its way through the machine.
    pub fn is_busy_with(&self, id: &str) -> bool {
        self.jobs.iter().any(|j| j.meeting.id == id)
    }

    /// Whether the meeting is being processed or waits for it.
    pub fn is_processing(&self, id: &str) -> bool {
        self.jobs
            .iter()
            .any(|j| j.meeting.id == id && matches!(j.stage, Stage::Queued | Stage::Running))
    }

    /// Destinations the user was asked about for this meeting.
    pub fn targets_of(&self, id: &str) -> Vec<UploadTarget> {
        self.jobs
            .iter()
            .find(|j| j.meeting.id == id)
            .map(|j| j.meeting.targets.clone())
            .unwrap_or_default()
    }

    pub fn recording_started(&mut self) {
        self.recording = true;
        self.remove_popups(|p| {
            matches!(p.view.kind, Kind::SourceLost | Kind::Done | Kind::CallFound)
        });
    }

    pub fn source_lost(&mut self, source: MeetingSource, title: &str, reason: String) {
        if !self.recording {
            return;
        }
        self.remove_popups(|p| p.view.lost == Some(source));
        self.popups.push(Popup {
            id: String::new(),
            view: MeetingPopup {
                kind: Kind::SourceLost,
                title: title.to_string(),
                file: None,
                detail: Some(reason),
                duration_secs: 0,
                uploaded: false,
                audio_goes_to_cloud: false,
                targets: Vec::new(),
                lost: Some(source),
            },
        });
    }

    /// The recording ended without anything to process.
    pub fn recording_dropped(&mut self) {
        self.recording = false;
        self.remove_popups(|p| p.view.kind == Kind::SourceLost);
    }

    pub fn recording_stopped(&mut self, meeting: Meeting, window_open: bool) {
        self.recording_dropped();
        self.enqueue(meeting, window_open);
    }

    /// Queues a meeting for processing; also one found after a crash, or one
    /// that went on. With its window open nothing is asked: it has a button.
    pub fn enqueue(&mut self, meeting: Meeting, window_open: bool) {
        let id = meeting.id.clone();
        let asks = !window_open && meeting.answer.is_none() && !meeting.targets.is_empty();
        self.remove_popups(|p| p.id == id);
        if asks {
            self.push_popup(Kind::AskUpload, &meeting, None, None, false);
        }
        match self.jobs.iter_mut().find(|j| j.meeting.id == id) {
            Some(job) if job.stage == Stage::Running => job.again = Some(meeting),
            Some(job) => {
                job.meeting = meeting;
                job.stage = Stage::Queued;
            }
            None => self.jobs.push(Job {
                meeting,
                stage: Stage::Queued,
                again: None,
            }),
        }
    }

    /// The meeting goes on, or is gone: nothing about it is asked or shown
    /// any longer.
    pub fn withdraw(&mut self, id: &str) {
        self.remove_popups(|p| p.id == id);
        self.jobs
            .retain(|j| j.meeting.id != id || !matches!(j.stage, Stage::Waiting(_)));
    }

    /// The window of the meeting was opened: the question moves there.
    pub fn window_opened(&mut self) {
        self.remove_popups(|p| matches!(p.view.kind, Kind::AskUpload | Kind::Done));
        self.jobs.retain(|j| !matches!(j.stage, Stage::Waiting(_)));
    }

    /// The next meeting to process, unless one is being processed.
    pub fn next_job(&mut self) -> Option<Meeting> {
        if self.jobs.iter().any(|j| j.stage == Stage::Running) {
            return None;
        }
        let job = self.jobs.iter_mut().find(|j| j.stage == Stage::Queued)?;
        job.stage = Stage::Running;
        Some(job.meeting.clone())
    }

    /// The user answered the question that is on screen. Returns the meeting,
    /// the answer to remember for it, and what to do now.
    pub fn answer(&mut self, upload: bool) -> Option<(String, Next)> {
        let shown = self.shown()?;
        if self.popups[shown].view.kind != Kind::AskUpload {
            return None;
        }
        let id = self.popups.remove(shown).id;
        let Some(at) = self.jobs.iter().position(|j| j.meeting.id == id) else {
            return Some((id, Next::Nothing));
        };
        self.jobs[at].meeting.answer = Some(upload);
        let next = match self.jobs[at].stage.clone() {
            Stage::Waiting(finished) => self.deliver(at, finished),
            _ => Next::Nothing,
        };
        Some((id, next))
    }

    /// The job of the meeting, unless it has to run once more.
    fn ended(&mut self, id: &str) -> Option<usize> {
        let at = self.jobs.iter().position(|j| j.meeting.id == id)?;
        let job = &mut self.jobs[at];
        match job.again.take() {
            Some(meeting) => {
                job.meeting = meeting;
                job.stage = Stage::Queued;
                None
            }
            None => Some(at),
        }
    }

    /// The transcript is on disk.
    pub fn finished(&mut self, id: &str, finished: Finished, window_open: bool) -> Next {
        let Some(at) = self.ended(id) else {
            return Next::Nothing;
        };
        self.jobs[at].meeting.title = finished.title.clone();
        let asking = self
            .popups
            .iter_mut()
            .find(|p| p.id == id && p.view.kind == Kind::AskUpload);
        if let Some(question) = asking {
            question.view.title = finished.title.clone();
            question.view.file = Some(finished.file.clone());
            self.jobs[at].stage = Stage::Waiting(finished);
            return Next::Nothing;
        }
        let meeting = &self.jobs[at].meeting;
        if meeting.answer.is_none() && window_open {
            // The window shows the result and has a button for the cloud.
            self.jobs.remove(at);
            return Next::Nothing;
        }
        if meeting.answer.is_none() && !meeting.targets.is_empty() {
            // Its window was open at the stop and is closed by now.
            let meeting = meeting.clone();
            let file = Some(finished.file.clone());
            self.push_popup(Kind::AskUpload, &meeting, file, None, false);
            self.jobs[at].stage = Stage::Waiting(finished);
            return Next::Nothing;
        }
        self.deliver(at, finished)
    }

    fn deliver(&mut self, at: usize, finished: Finished) -> Next {
        let job = &mut self.jobs[at];
        if job.meeting.answer == Some(true) && !job.meeting.targets.is_empty() {
            job.stage = Stage::Uploading(finished);
            return Next::Upload(job.meeting.id.clone());
        }
        let meeting = self.jobs.remove(at).meeting;
        self.push_popup(
            Kind::Done,
            &meeting,
            Some(finished.file),
            finished.detail,
            false,
        );
        Next::Nothing
    }

    pub fn failed(&mut self, id: &str, reason: String) {
        let Some(at) = self.ended(id) else {
            return;
        };
        let meeting = self.jobs.remove(at).meeting;
        self.remove_popups(|p| p.id == id);
        self.push_popup(Kind::Failed, &meeting, None, Some(reason), false);
    }

    /// Something that belongs to no meeting went wrong, e.g. the recording did
    /// not start.
    pub fn problem(&mut self, title: String, reason: String) {
        self.remove_popups(|p| p.view.kind == Kind::Failed && p.id.is_empty());
        self.popups.push(Popup {
            id: String::new(),
            view: MeetingPopup {
                kind: Kind::Failed,
                title,
                file: None,
                detail: Some(reason),
                duration_secs: 0,
                uploaded: false,
                audio_goes_to_cloud: false,
                targets: Vec::new(),
                lost: None,
            },
        });
    }

    /// A call began in `app`: asks whether to record it.
    pub fn call_found(&mut self, app: &str) {
        self.call_over();
        self.popups.push(Popup {
            id: String::new(),
            view: MeetingPopup {
                kind: Kind::CallFound,
                title: app.to_string(),
                file: None,
                detail: None,
                duration_secs: 0,
                uploaded: false,
                audio_goes_to_cloud: false,
                targets: Vec::new(),
                lost: None,
            },
        });
    }

    /// The app of the call that is asked about.
    pub fn asked_call(&self) -> Option<&str> {
        self.popups
            .iter()
            .find(|p| p.view.kind == Kind::CallFound)
            .map(|p| p.view.title.as_str())
    }

    /// The question about a call is answered, or the call is over.
    pub fn call_over(&mut self) {
        self.remove_popups(|p| p.view.kind == Kind::CallFound);
    }

    /// An upload the user asked for by hand.
    pub fn upload_requested(&mut self, meeting: Meeting, file: String) {
        self.remove_popups(|p| p.id == meeting.id);
        if self.is_busy_with(&meeting.id) {
            return;
        }
        let finished = Finished {
            title: meeting.title.clone(),
            file,
            detail: None,
        };
        self.jobs.push(Job {
            meeting,
            stage: Stage::Uploading(finished),
            again: None,
        });
    }

    /// An upload attempt ended. Background retries only show success, and only
    /// while the user still sees the failure.
    pub fn uploaded(&mut self, id: &str, result: Result<(), String>) {
        let job = self
            .jobs
            .iter()
            .position(|j| j.meeting.id == id && matches!(j.stage, Stage::Uploading(_)));
        if let Some(at) = job {
            let Job { meeting, stage, .. } = self.jobs.remove(at);
            let Stage::Uploading(finished) = stage else {
                return;
            };
            match result {
                Ok(()) => self.push_popup(
                    Kind::Done,
                    &meeting,
                    Some(finished.file),
                    finished.detail,
                    true,
                ),
                Err(reason) => self.push_popup(
                    Kind::UploadFailed,
                    &meeting,
                    Some(finished.file),
                    Some(reason),
                    false,
                ),
            }
            return;
        }
        if result.is_ok() {
            if let Some(popup) = self
                .popups
                .iter_mut()
                .find(|p| p.id == id && p.view.kind == Kind::UploadFailed)
            {
                popup.view.kind = Kind::Done;
                popup.view.uploaded = true;
                popup.view.detail = None;
            }
        }
    }

    pub fn shown_kind(&self) -> Option<Kind> {
        Some(self.popups[self.shown()?].view.kind)
    }

    /// The meeting whose failed upload is on screen.
    pub fn shown_failed_upload(&self) -> Option<String> {
        let popup = &self.popups[self.shown()?];
        (popup.view.kind == Kind::UploadFailed).then(|| popup.id.clone())
    }

    /// Closes the window. A question closed without an answer is a "no".
    pub fn dismiss(&mut self) -> Option<(String, Next)> {
        let shown = self.shown()?;
        if self.popups[shown].view.kind == Kind::AskUpload {
            return self.answer(false);
        }
        self.popups.remove(shown);
        None
    }

    fn shown(&self) -> Option<usize> {
        (0..self.popups.len()).min_by_key(|&i| priority(self.popups[i].view.kind))
    }

    fn remove_popups(&mut self, unwanted: impl Fn(&Popup) -> bool) {
        self.popups.retain(|p| !unwanted(p));
    }

    fn push_popup(
        &mut self,
        kind: Kind,
        meeting: &Meeting,
        file: Option<String>,
        detail: Option<String>,
        uploaded: bool,
    ) {
        self.popups.push(Popup {
            id: meeting.id.clone(),
            view: MeetingPopup {
                kind,
                title: meeting.title.clone(),
                file,
                detail,
                duration_secs: meeting.duration_secs,
                uploaded,
                audio_goes_to_cloud: meeting.audio_goes_to_cloud,
                targets: meeting.targets.clone(),
                lost: None,
            },
        });
    }

    pub fn status(&self, elapsed_secs: u32) -> MeetingStatus {
        MeetingStatus {
            phase: if self.recording {
                MeetingPhase::Recording
            } else if self.is_working() {
                MeetingPhase::Processing
            } else {
                MeetingPhase::Idle
            },
            elapsed_secs: if self.recording { elapsed_secs } else { 0 },
            popup: self.shown().map(|i| self.popups[i].view.clone()),
        }
    }

    pub fn dot(&self) -> Option<Dot> {
        if self.popups.iter().any(|p| {
            matches!(
                p.view.kind,
                Kind::SourceLost | Kind::Failed | Kind::UploadFailed
            )
        }) {
            Some(Dot::Problem)
        } else if self.recording {
            Some(Dot::Recording)
        } else if self.is_working() {
            Some(Dot::Processing)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meeting(id: &str, targets: &[UploadTarget]) -> Meeting {
        Meeting {
            id: id.into(),
            title: format!("Встреча {id}"),
            duration_secs: 2520,
            targets: targets.to_vec(),
            answer: None,
            audio_goes_to_cloud: false,
        }
    }

    fn finished(id: &str) -> Finished {
        Finished {
            title: format!("Тема {id}"),
            file: format!("/t/{id}.md"),
            detail: None,
        }
    }

    fn popup(m: &Machine) -> MeetingPopup {
        m.status(0).popup.expect("a window is shown")
    }

    const CABINET: &[UploadTarget] = &[UploadTarget::Cabinet];

    #[test]
    fn without_a_cloud_nothing_is_asked() {
        let mut m = Machine::default();
        m.recording_started();
        assert_eq!(m.status(42).phase, MeetingPhase::Recording);
        assert_eq!(m.status(42).elapsed_secs, 42);
        assert_eq!(m.dot(), Some(Dot::Recording));
        m.recording_stopped(meeting("a", &[]), false);
        assert_eq!(m.status(0).popup, None);
        assert_eq!(m.dot(), Some(Dot::Processing));
        assert_eq!(m.next_job().unwrap().id, "a");
        assert_eq!(m.next_job(), None);
        assert_eq!(m.finished("a", finished("a"), false), Next::Nothing);
        let done = popup(&m);
        assert_eq!((done.kind, done.uploaded), (Kind::Done, false));
        assert_eq!(done.title, "Тема a");
        assert_eq!(m.status(0).phase, MeetingPhase::Idle);
        assert_eq!(m.dot(), None);
        m.dismiss();
        assert_eq!(m.status(0), MeetingStatus::idle());
    }

    #[test]
    fn an_answer_before_processing_ends_uploads_afterwards() {
        let mut m = Machine::default();
        m.recording_stopped(meeting("a", CABINET), false);
        assert_eq!(popup(&m).kind, Kind::AskUpload);
        m.next_job();
        assert_eq!(m.answer(true), Some(("a".into(), Next::Nothing)));
        assert_eq!(m.status(0).popup, None);
        assert_eq!(
            m.finished("a", finished("a"), false),
            Next::Upload("a".into())
        );
        assert_eq!(m.status(0).phase, MeetingPhase::Processing);
        m.uploaded("a", Ok(()));
        assert!(popup(&m).uploaded);
    }

    #[test]
    fn an_answer_after_processing_uploads_at_once() {
        let mut m = Machine::default();
        m.recording_stopped(meeting("a", CABINET), false);
        m.next_job();
        assert_eq!(m.finished("a", finished("a"), false), Next::Nothing);
        let question = popup(&m);
        assert_eq!(question.kind, Kind::AskUpload);
        assert_eq!(question.file.as_deref(), Some("/t/a.md"));
        assert_eq!(m.status(0).phase, MeetingPhase::Idle);
        assert_eq!(m.answer(true), Some(("a".into(), Next::Upload("a".into()))));
        assert_eq!(m.answer(true), None);
    }

    #[test]
    fn closing_the_question_means_no() {
        let mut m = Machine::default();
        m.recording_stopped(meeting("a", CABINET), false);
        m.next_job();
        assert_eq!(m.dismiss(), Some(("a".into(), Next::Nothing)));
        assert_eq!(m.finished("a", finished("a"), false), Next::Nothing);
        assert!(!popup(&m).uploaded);
    }

    #[test]
    fn a_second_recording_waits_for_the_first() {
        let mut m = Machine::default();
        m.recording_stopped(meeting("a", &[]), false);
        m.next_job();
        m.recording_started();
        assert_eq!(m.status(1).phase, MeetingPhase::Recording);
        m.recording_stopped(meeting("b", &[]), false);
        assert_eq!(m.next_job(), None, "one at a time");
        m.finished("a", finished("a"), false);
        assert_eq!(m.next_job().unwrap().id, "b");
        // The first result is not lost behind the second one.
        m.finished("b", finished("b"), false);
        assert_eq!(popup(&m).title, "Тема a");
        m.dismiss();
        assert_eq!(popup(&m).title, "Тема b");
    }

    #[test]
    fn a_lost_source_stays_red_until_answered() {
        let mut m = Machine::default();
        m.source_lost(MeetingSource::Mic, "t", "ignored while idle".into());
        assert_eq!(m.dot(), None);
        m.recording_started();
        m.source_lost(MeetingSource::System, "t", "no tap".into());
        m.source_lost(MeetingSource::System, "t", "no tap".into());
        m.source_lost(MeetingSource::Mic, "t", "unplugged".into());
        assert_eq!(m.dot(), Some(Dot::Problem));
        assert_eq!(popup(&m).lost, Some(MeetingSource::System));
        m.dismiss();
        assert_eq!(popup(&m).lost, Some(MeetingSource::Mic));
        m.dismiss();
        assert_eq!(m.dot(), Some(Dot::Recording));
        // Stopping also closes the problem window.
        m.source_lost(MeetingSource::Mic, "t", "again".into());
        m.recording_stopped(meeting("a", CABINET), false);
        assert_eq!(popup(&m).kind, Kind::AskUpload);
    }

    #[test]
    fn a_failed_upload_can_be_repeated_by_hand_or_in_the_background() {
        let mut m = Machine::default();
        let mut a = meeting("a", CABINET);
        a.answer = Some(true);
        m.enqueue(a.clone(), false);
        assert_eq!(m.status(0).popup, None, "answered before the crash");
        m.next_job();
        m.finished("a", finished("a"), false);
        m.uploaded("a", Err("offline".into()));
        assert_eq!(m.shown_failed_upload().as_deref(), Some("a"));
        assert_eq!(m.dot(), Some(Dot::Problem));
        m.uploaded("a", Err("still offline".into()));
        assert_eq!(popup(&m).detail.as_deref(), Some("offline"));

        m.upload_requested(a, "/t/a.md".into());
        assert_eq!(m.status(0).popup, None);
        assert_eq!(m.status(0).phase, MeetingPhase::Processing);
        m.uploaded("a", Err("offline".into()));
        m.uploaded("a", Ok(()));
        assert_eq!((popup(&m).kind, popup(&m).uploaded), (Kind::Done, true));
        m.dismiss();
        m.uploaded("a", Ok(()));
        assert_eq!(m.status(0).popup, None);
    }

    #[test]
    fn a_failed_meeting_closes_its_question_and_frees_the_queue() {
        let mut m = Machine::default();
        m.recording_stopped(meeting("a", CABINET), false);
        m.enqueue(meeting("b", &[]), false);
        m.enqueue(meeting("b", &[]), false);
        m.next_job();
        m.failed("a", "no model".into());
        assert_eq!(popup(&m).kind, Kind::Failed);
        assert_eq!(m.next_job().unwrap().id, "b");
        assert_eq!(m.next_job(), None);
        m.failed("b", "x".into());
        assert_eq!(m.next_job(), None, "queued only once");
    }

    #[test]
    fn with_the_window_open_nothing_is_asked_or_announced() {
        let mut m = Machine::default();
        m.recording_stopped(meeting("a", CABINET), true);
        assert_eq!(m.status(0).popup, None);
        m.next_job();
        assert!(m.is_processing("a"));
        assert_eq!(m.finished("a", finished("a"), true), Next::Nothing);
        assert_eq!(m.status(0), MeetingStatus::idle());

        // Closed before the end: asked then.
        m.recording_stopped(meeting("b", CABINET), true);
        m.next_job();
        m.finished("b", finished("b"), false);
        assert_eq!(popup(&m).kind, Kind::AskUpload);
        assert_eq!(popup(&m).file.as_deref(), Some("/t/b.md"));
        // And opened again: the question is withdrawn.
        m.window_opened();
        assert_eq!(m.status(0), MeetingStatus::idle());
        assert!(!m.is_busy_with("b"));
    }

    #[test]
    fn a_meeting_that_goes_on_is_processed_once_more() {
        let mut m = Machine::default();
        m.recording_stopped(meeting("a", CABINET), false);
        m.next_job();
        m.withdraw("a");
        m.recording_started();
        assert_eq!(m.status(0).popup, None);
        m.recording_stopped(meeting("a", CABINET), false);
        assert_eq!(m.finished("a", finished("a"), false), Next::Nothing);
        assert_eq!(m.next_job().unwrap().id, "a");
        assert_eq!(m.finished("a", finished("a"), false), Next::Nothing);
        assert_eq!(popup(&m).kind, Kind::AskUpload);

        // Resumed while the question is open, then a failure in between.
        m.withdraw("a");
        assert!(!m.is_busy_with("a"));
        m.enqueue(meeting("a", &[]), false);
        m.next_job();
        m.enqueue(meeting("a", &[]), false);
        m.failed("a", "x".into());
        assert_eq!(m.status(0).popup, None, "it is tried again anyway");
        assert_eq!(m.next_job().unwrap().id, "a");
    }

    #[test]
    fn a_call_is_asked_about_until_it_is_answered_or_over() {
        let mut m = Machine::default();
        m.call_found("Zoom");
        m.call_found("Zoom");
        assert_eq!(popup(&m).kind, Kind::CallFound);
        assert_eq!(popup(&m).title, "Zoom");
        assert_eq!(m.dot(), None);
        assert_eq!(m.dismiss(), None);
        assert_eq!(m.status(0), MeetingStatus::idle());

        m.call_found("Slack");
        assert_eq!(m.asked_call(), Some("Slack"));
        m.call_over();
        assert_eq!(m.asked_call(), None);
        // Recorded by hand meanwhile.
        m.call_found("Slack");
        m.recording_started();
        assert_eq!(m.status(0).popup, None);
    }
}
