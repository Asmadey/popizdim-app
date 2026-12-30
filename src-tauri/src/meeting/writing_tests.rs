use super::super::mock_http::{Reply, Server};
use super::super::store::tests::{at, store};
use super::super::store::Stored;
use super::super::types::{NoteBlock, NoteKind};
use super::*;
use crate::settings::get_default_settings;

fn note(text: &str, ai: bool) -> NoteBlock {
    NoteBlock {
        kind: NoteKind::P,
        level: 0,
        text: text.into(),
        ai,
    }
}

fn line(speaker: &str, start_ms: u32, text: &str) -> MeetingLine {
    MeetingLine {
        speaker: speaker.into(),
        start_ms,
        end_ms: start_ms + 1000,
        text: text.into(),
    }
}

/// A meeting on disk with a line of the owner's and one of the model's.
struct Desk {
    _dir: tempfile::TempDir,
    store: Store,
    id: String,
    lines: Vec<MeetingLine>,
    shown: Mutex<Vec<String>>,
    task: Task,
}

impl Desk {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let id = super::super::ids::uuid().unwrap();
        let mut doc = Stored::new(id.clone(), at("2026-12-29T14:30:00+03:00"));
        doc.duration_ms = 60_000;
        doc.notes = vec![note("Моя строка", false), note("Старое", true)];
        doc.lines = vec![
            line("me", 0, "Когда запуск?"),
            line("1", 2000, "В пятницу."),
        ];
        let lines = doc.lines.clone();
        store.create(doc).unwrap();
        Self {
            _dir: dir,
            store,
            id,
            lines,
            shown: Mutex::default(),
            task: Task::default(),
        }
    }

    fn doc(&self) -> Arc<Stored> {
        self.store.get(&self.id).unwrap()
    }

    fn notes(&self) -> Vec<(String, bool)> {
        let doc = self.doc();
        doc.notes.iter().map(|n| (n.text.clone(), n.ai)).collect()
    }

    /// Runs a request against a provider that gives these answers. `meanwhile`
    /// is called with every text that is shown.
    fn run(
        &self,
        replies: Vec<Reply>,
        question: Option<(&str, Option<u32>)>,
        meanwhile: &(dyn Fn(&str) + Sync),
    ) -> (Ending, Vec<serde_json::Value>) {
        tauri::async_runtime::block_on(async {
            let server = Server::start(replies).await;
            let mut settings = get_default_settings();
            settings.meeting_summary_provider_id = "custom".into();
            settings
                .meeting_summary_models
                .insert("custom".into(), "test".into());
            let provider = settings
                .post_process_providers
                .iter_mut()
                .find(|p| p.id == "custom")
                .unwrap();
            provider.base_url = server.url.clone();
            let model = Model::from_settings(&settings, Lang::Ru).unwrap();
            let show = |text: &str| {
                lock(&self.shown).push(text.to_string());
                meanwhile(text);
            };
            let writer = Writer {
                store: &self.store,
                id: &self.id,
                lines: &self.lines,
                model: &model,
                lang: Lang::Ru,
                task: &self.task,
                show: &show,
            };
            let ending = match question {
                None => writer.notes("Саммари.").await,
                Some((question, known)) => writer.answer(question, known).await,
            };
            let requests = server
                .requests()
                .iter()
                .map(|r| serde_json::from_str(&r.body).unwrap())
                .collect();
            (ending.unwrap(), requests)
        })
    }
}

fn own(text: &str) -> (String, bool) {
    (text.to_string(), false)
}

fn written(text: &str) -> (String, bool) {
    (text.to_string(), true)
}

#[test]
fn notes_are_streamed_and_replace_only_the_model_s_lines() {
    let desk = Desk::new();
    let words = ["Тема: Запуск", "\n\n## Реш", "ения\n- пят", "ница"];
    // The owner goes on writing meanwhile.
    let edit = |_: &str| {
        desk.store
            .update(&desk.id, |doc| {
                doc.notes[0].text = "Моя правка".into();
                true
            })
            .unwrap();
    };
    let (ending, requests) = desk.run(vec![Reply::words(&words)], None, &edit);
    assert_eq!(ending, Ending::Done("## Решения\n- пятница".into()));
    assert_eq!(requests[0]["stream"], true);
    let sent = requests[0]["messages"][1]["content"].as_str().unwrap();
    assert!(sent.contains("[00:00:02] Спикер 1: В пятницу.") && sent.contains("Моя строка"));
    assert!(!sent.contains("Старое"));
    assert!(!lock(&desk.shown).is_empty());
    assert!(lock(&desk.shown)
        .iter()
        .all(|text| text.starts_with("## Реш")));
    assert_eq!(
        desk.notes(),
        [own("Моя правка"), written("Решения"), written("пятница")]
    );
    let doc = desk.doc();
    assert_eq!(doc.title, "Запуск");
    assert_eq!(
        (doc.notes_until_ms, doc.summary_state),
        (Some(60_000), SummaryState::Ok)
    );
}

#[test]
fn a_failure_keeps_what_was_there_or_what_was_written() {
    // Nothing came: the notes of before stay.
    let desk = Desk::new();
    let refused = Reply::json(401, r#"{"error":{"message":"bad key"}}"#);
    let (ending, _) = desk.run(vec![refused], None, &|_| {});
    assert!(
        matches!(ending, Ending::Failed { text, reason } if text.is_empty() && reason.contains("401"))
    );
    assert_eq!(desk.notes(), [own("Моя строка"), written("Старое")]);
    assert_eq!(desk.doc().summary_state, SummaryState::Off);

    // It broke off in the middle.
    let words = ["Тема: Т\n", "Половина", " дела"];
    let (ending, _) = desk.run(vec![Reply::unfinished(&words)], None, &|_| {});
    assert!(matches!(ending, Ending::Failed { text, .. } if text == "Половина дела"));
    assert_eq!(desk.notes(), [own("Моя строка"), written("Половина дела")]);
    let doc = desk.doc();
    assert_eq!(
        (doc.notes_until_ms, doc.summary_state),
        (None, SummaryState::Failed)
    );
}

#[test]
fn stopped_notes_end_at_once_and_stay_as_far_as_they_got() {
    let desk = Desk::new();
    let started = Instant::now();
    let words = ["Тема: Т\n", "Начало"];
    let (ending, _) = desk.run(vec![Reply::hanging(&words)], None, &|_| desk.task.stop());
    assert_eq!(ending, Ending::Stopped);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(desk.notes(), [own("Моя строка"), written("Начало")]);
    assert_eq!(desk.doc().notes_until_ms, Some(60_000));

    // Stopped before the first word: nothing changes.
    let desk = Desk::new();
    desk.task.stop();
    let (ending, _) = desk.run(vec![Reply::words(&["x"])], None, &|_| {});
    assert_eq!(ending, Ending::Stopped);
    assert_eq!(desk.notes(), [own("Моя строка"), written("Старое")]);
    assert_eq!(desk.doc().notes_until_ms, None);
}

#[test]
fn an_answer_goes_into_the_chat_and_its_file() {
    let desk = Desk::new();
    let rename = |_: &str| {
        desk.store
            .update(&desk.id, |doc| doc.rename_speaker("1", "Анна", Lang::Ru))
            .unwrap();
    };
    let (ending, _) = desk.run(
        vec![Reply::words(&["Сказал ", "Спикер 1, а не Спикер 10"])],
        Some((" Кто? ", Some(30_000))),
        &rename,
    );
    assert!(matches!(ending, Ending::Done(_)));
    let message = |mine, text: &str| ChatMessage {
        mine,
        text: text.into(),
        known_ms: Some(30_000),
    };
    assert_eq!(
        desk.doc().chat,
        [
            message(true, "Кто?"),
            message(false, "Сказал Анна, а не Спикер 10")
        ]
    );
    let file = desk.store.folder(&desk.id).unwrap().join("Чат.md");
    assert!(std::fs::read_to_string(file).unwrap().contains("## Кто?"));
    // The chat goes along with the next question; it raises no revision.
    let (_, requests) = desk.run(vec![Reply::words(&["Да"])], Some(("Точно?", None)), &|_| {});
    let sent = requests[0]["messages"][1]["content"].as_str().unwrap();
    assert!(sent.contains("Сказал Анна") && sent.ends_with("Вопрос владельца: Точно?"));
    assert!(sent.contains("[владелец] Моя строка\n[модель] Старое"));
}

#[test]
fn a_failed_or_dropped_answer_leaves_no_trace_in_the_chat() {
    let desk = Desk::new();
    let ask = Some(("Кто?", None));
    let (ending, _) = desk.run(vec![Reply::unfinished(&["Полов"])], ask, &|_| {});
    assert!(matches!(ending, Ending::Failed { text, .. } if text == "Полов"));
    assert!(desk.doc().chat.is_empty());

    // "New chat" in the middle of an answer.
    let drop_it = |_: &str| {
        desk.task.dropped.store(true, Ordering::SeqCst);
        desk.task.stop();
    };
    let (ending, _) = desk.run(vec![Reply::hanging(&["Нач"])], ask, &drop_it);
    assert_eq!(ending, Ending::Stopped);
    assert!(desk.doc().chat.is_empty());

    // Stopped by hand: the part that was shown stays.
    let desk = Desk::new();
    let (ending, _) = desk.run(vec![Reply::hanging(&["Нач"])], ask, &|_| {
        desk.task.stop()
    });
    assert_eq!(ending, Ending::Stopped);
    assert_eq!(desk.doc().chat.len(), 2);
}

#[test]
fn a_provider_that_does_not_stream_gives_its_answer_at_once() {
    let desk = Desk::new();
    let whole = r#"{"choices":[{"message":{"content":"Анна."}}]}"#;
    let (ending, requests) = desk.run(
        vec![
            Reply::json(400, r#"{"error":"stream is not supported"}"#),
            Reply::json(200, whole),
        ],
        Some(("Кто?", None)),
        &|_| {},
    );
    assert_eq!(ending, Ending::Done("Анна.".into()));
    assert_eq!(requests[1]["stream"], false);
    // Or it ignores the wish.
    let (ending, _) = desk.run(vec![Reply::json(200, whole)], Some(("Кто?", None)), &|_| {});
    assert_eq!(ending, Ending::Done("Анна.".into()));
}

#[test]
fn a_long_meeting_is_asked_about_in_parts() {
    let mut desk = Desk::new();
    desk.lines = (0..6000)
        .map(|i| line("1", i * 30_000, "Говорим о проекте дальше."))
        .collect();
    let parts = 2;
    let mut replies: Vec<Reply> = (0..parts).map(|_| Reply::words(&["выписка"])).collect();
    replies.push(Reply::words(&["Ответ"]));
    let (ending, requests) = desk.run(replies, Some(("О чём?", None)), &|_| {});
    assert_eq!(ending, Ending::Done("Ответ".into()));
    assert_eq!(requests.len(), parts + 1);
    // Only the answer itself is shown.
    assert_eq!(*lock(&desk.shown), ["Ответ"]);
    let last = requests[parts]["messages"][1]["content"].as_str().unwrap();
    assert!(last.contains("<extracts>\nвыписка\n\nвыписка"));
}

#[test]
fn one_task_of_a_kind_for_a_meeting() {
    let tasks = Arc::new(Tasks::default());
    let first = tasks.begin(Kind::Answer, "a").unwrap();
    assert!(tasks.begin(Kind::Answer, "a").is_none());
    assert!(tasks.begin(Kind::Answer, "b").is_some());
    assert!(tasks.begin(Kind::Notes, "a").is_some());
    // Stopping waits for the end, and so does the next one.
    let worker = std::thread::spawn(move || {
        while !first.task.stopped.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(100));
        drop(first);
    });
    let started = Instant::now();
    tasks.stop(Kind::Answer, "a");
    assert!(started.elapsed() >= Duration::from_millis(100));
    worker.join().unwrap();
    assert!(tasks.begin(Kind::Answer, "a").is_some());
    tasks.stop(Kind::Answer, "none");
}
