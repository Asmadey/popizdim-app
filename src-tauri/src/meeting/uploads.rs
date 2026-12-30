//! When meetings are uploaded. What has to go where is written in the meeting
//! itself (`Stored::wanted`), so it survives restarts; this only remembers the
//! attempts that failed.

use super::cabinet::UploadError;
use super::store::{Copied, Store, Stored};
use super::types::UploadTarget;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A failed upload.
struct Retry {
    attempts: u32,
    message: String,
    /// `None`: only by hand, after a settings change or a restart.
    at: Option<Instant>,
}

fn delay(attempts: u32) -> Duration {
    const MINUTES: [u64; 5] = [1, 2, 5, 15, 30];
    Duration::from_secs(60 * MINUTES[(attempts as usize - 1).min(MINUTES.len() - 1)])
}

#[derive(Default)]
pub struct Retries(Mutex<HashMap<String, Retry>>);

impl Retries {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Retry>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_due(&self, id: &str, now: Instant) -> bool {
        match self.lock().get(id) {
            Some(retry) => retry.at.is_some_and(|at| at <= now),
            None => true,
        }
    }

    /// Why the last attempt failed.
    pub fn error(&self, id: &str) -> Option<String> {
        self.lock().get(id).map(|r| r.message.clone())
    }

    /// The next attempt starts from scratch, at once.
    pub fn forget(&self, id: &str) {
        self.lock().remove(id);
    }

    /// Something the user changed may have removed the obstacle.
    pub fn retry_all(&self) {
        self.lock().clear();
    }

    /// Ends an attempt: forgets the failures or plans the next try.
    pub fn attempted(&self, id: &str, error: Option<&UploadError>, now: Instant) {
        let mut retries = self.lock();
        let Some(error) = error else {
            retries.remove(id);
            return;
        };
        let retry = retries.entry(id.to_string()).or_insert(Retry {
            attempts: 0,
            message: String::new(),
            at: None,
        });
        retry.attempts += 1;
        retry.message = error.message.clone();
        retry.at = error.retry.then(|| now + delay(retry.attempts));
    }
}

/// What came of an upload that reached the cloud.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    /// See [`Copied::place`].
    pub place: String,
    /// See [`Copied::open`].
    pub open: bool,
    /// The meeting is there, but who can open it is not as the settings say.
    pub problem: Option<UploadError>,
}

impl Sent {
    pub fn to(place: String) -> Self {
        Self {
            place,
            open: false,
            problem: None,
        }
    }
}

/// Sends the meeting to every connected cloud that is to have it. One that
/// fails does not hold up the others.
pub async fn upload<F, Fut>(
    store: &Store,
    retries: &Retries,
    doc: &Stored,
    connected: &[UploadTarget],
    send: F,
) -> Result<(), UploadError>
where
    F: Fn(UploadTarget) -> Fut,
    Fut: std::future::Future<Output = Result<Sent, UploadError>>,
{
    let mut failure: Option<UploadError> = None;
    for &target in doc.wanted.iter().filter(|t| connected.contains(t)) {
        let error = match send(target).await {
            Ok(sent) => {
                // An edit made meanwhile has raised the revision: the copy is
                // then an old one at once.
                let copied = Copied {
                    revision: doc.revision,
                    place: sent.place,
                    open: sent.open,
                };
                let finished = sent.problem.is_none();
                let saved = store.update(&doc.id, |d| {
                    if finished {
                        d.wanted.retain(|&t| t != target);
                    }
                    d.copies.insert(target, copied);
                    false
                });
                if let Err(e) = saved {
                    log::warn!("The upload of a meeting is not remembered: {e:?}");
                }
                sent.problem
            }
            Err(e) => Some(e),
        };
        if let Some(e) = error {
            log::warn!("Upload to {target:?} not finished: {e}");
            failure = Some(match failure {
                // One destination worth retrying is enough to try again.
                Some(first) => UploadError {
                    retry: first.retry || e.retry,
                    message: first.message,
                },
                None => e,
            });
        }
    }
    retries.attempted(&doc.id, failure.as_ref(), Instant::now());
    failure.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::super::store::tests::{at, store};
    use super::super::types::MeetingCloud;
    use super::*;
    use std::cell::RefCell;

    use UploadTarget::{Cabinet, Google};

    const BOTH: [UploadTarget; 2] = [Cabinet, Google];

    fn wanted(store: &Store, targets: &[UploadTarget]) -> String {
        let mut doc = Stored::new(
            super::super::ids::uuid().unwrap(),
            at("2026-12-29T14:30:00+03:00"),
        );
        doc.wanted = targets.to_vec();
        store.create(doc).unwrap().id.clone()
    }

    fn run(
        store: &Store,
        retries: &Retries,
        id: &str,
        answers: &[(UploadTarget, Result<&str, UploadError>)],
    ) -> (Vec<UploadTarget>, Result<(), UploadError>) {
        let asked = RefCell::new(Vec::new());
        let doc = store.get(id).unwrap();
        let result =
            tauri::async_runtime::block_on(upload(store, retries, &doc, &BOTH, |target| {
                asked.borrow_mut().push(target);
                let answer = answers
                    .iter()
                    .find(|(t, _)| *t == target)
                    .unwrap()
                    .1
                    .clone();
                async move { answer.map(|place| Sent::to(place.to_string())) }
            }));
        (asked.into_inner(), result)
    }

    #[test]
    fn each_cloud_gets_a_version_once_even_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let (meetings, retries) = (store(dir.path()), Retries::default());
        let id = wanted(&meetings, &BOTH);
        let offline = UploadError::temporary("offline");
        let (asked, result) = run(
            &meetings,
            &retries,
            &id,
            &[(Cabinet, Ok("https://c/1")), (Google, Err(offline.clone()))],
        );
        assert_eq!((asked, result), (BOTH.to_vec(), Err(offline)));
        let now = Instant::now();
        assert!(!retries.is_due(&id, now), "waits before the next try");
        assert!(retries.is_due(&id, now + Duration::from_secs(61)));
        assert_eq!(retries.error(&id).as_deref(), Some("offline"));

        // Restart: only Google is left.
        let (meetings, retries) = (store(dir.path()), Retries::default());
        assert!(retries.is_due(&id, now));
        let (asked, result) = run(&meetings, &retries, &id, &[(Google, Ok("doc"))]);
        assert_eq!((asked, result), (vec![Google], Ok(())));
        let doc = meetings.get(&id).unwrap();
        assert_eq!(doc.cloud(&BOTH, false), MeetingCloud::Done);
        assert_eq!(doc.cabinet_url(), Some("https://c/1"));
    }

    #[test]
    fn an_edit_during_the_upload_makes_the_copy_old() {
        let dir = tempfile::tempdir().unwrap();
        let (meetings, retries) = (store(dir.path()), Retries::default());
        let id = wanted(&meetings, &[Cabinet]);
        let doc = meetings.get(&id).unwrap();
        let sent = upload(&meetings, &retries, &doc, &BOTH, |_| async {
            meetings
                .update(&id, |d| {
                    d.title = "Новое".into();
                    true
                })
                .unwrap();
            Ok(Sent::to("https://c/1".to_string()))
        });
        tauri::async_runtime::block_on(sent).unwrap();
        let doc = meetings.get(&id).unwrap();
        assert_eq!(doc.title, "Новое");
        assert_eq!(doc.cloud(&[Cabinet], false), MeetingCloud::Old);
    }

    #[test]
    fn a_document_that_was_not_opened_is_kept_and_can_be_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let (meetings, retries) = (store(dir.path()), Retries::default());
        let id = wanted(&meetings, &[Google]);
        let go = |open, problem: Option<UploadError>| {
            let doc = meetings.get(&id).unwrap();
            let sent = upload(&meetings, &retries, &doc, &BOTH, |_| async {
                Ok(Sent {
                    place: "doc1".into(),
                    open,
                    problem: problem.clone(),
                })
            });
            let result = tauri::async_runtime::block_on(sent);
            (result, meetings.get(&id).unwrap())
        };
        let refused = UploadError::permanent("not opened");
        let (result, doc) = go(false, Some(refused.clone()));
        assert_eq!(result, Err(refused));
        assert_eq!(doc.copies[&Google].place, "doc1");
        assert!(!doc.google_open());
        assert_eq!(retries.error(&id).as_deref(), Some("not opened"));
        assert_eq!(doc.cloud(&[Google], true), MeetingCloud::Failed);
        assert_eq!(doc.missing(&[Google]), [Google], "the button tries again");

        let (result, doc) = go(true, None);
        assert_eq!(result, Ok(()));
        assert!(doc.google_open());
        assert_eq!(doc.cloud(&[Google], false), MeetingCloud::Done);
    }

    #[test]
    fn a_wrong_key_is_not_tried_again_until_something_changes() {
        let retries = Retries::default();
        let now = Instant::now();
        retries.attempted("a", Some(&UploadError::permanent("key")), now);
        assert!(!retries.is_due("a", now + Duration::from_secs(86_400)));
        retries.retry_all();
        assert!(retries.is_due("a", now));
    }

    #[test]
    fn delays_grow_and_stay_bounded() {
        assert_eq!(delay(1), Duration::from_secs(60));
        assert_eq!(delay(3), Duration::from_secs(300));
        assert_eq!(delay(100), Duration::from_secs(1800));
    }
}
