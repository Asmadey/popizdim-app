//! The language model of the meeting settings: sends it requests, also about a
//! meeting that is too long for one, and reads its answers. What the requests
//! say is in `prompt`.

use super::prompt::Request;
use super::strings::Lang;
use crate::settings::{AppSettings, PostProcessProvider, APPLE_INTELLIGENCE_PROVIDER_ID};
use std::future::Future;

/// Transcript characters per request for the notes. Around 25 thousand tokens
/// of Russian, which fits every current cloud model with room for the answer.
const NOTES_CHARS: usize = 60_000;
/// The same for a question, around 60 thousand tokens and nearly three hours:
/// an answer from extracts of the parts takes longer and knows less, so it is
/// only used when the model refuses the whole.
const QUESTION_CHARS: usize = 150_000;
/// Apple's on-device model reads 4096 tokens in total.
const APPLE_CHARS: usize = 5_000;
/// Below this a "too long" answer means something else.
const MIN_PART_CHARS: usize = 2_000;
const TITLE_MAX_CHARS: usize = 100;

/// Answers about a transcript. When it is longer than `chars`, or than the
/// model takes, `part` is asked about each part and `whole` gets the answers
/// (`true`) in the place of the transcript.
pub async fn ask_about<F, Fut>(
    transcript: &str,
    chars: usize,
    part: impl Fn(&str, usize, usize) -> Request,
    whole: impl Fn(&str, bool) -> Request,
    ask: F,
) -> Result<String, String>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    let length = transcript.chars().count();
    let mut chars = chars;
    loop {
        match ask_in_parts(transcript, chars, &part, &whole, &ask).await {
            Err(e) if is_too_long(&e) && chars / 2 >= MIN_PART_CHARS => {
                chars = (chars / 2).min(length / 2);
                if chars < MIN_PART_CHARS {
                    return Err(e);
                }
                log::info!("The request was too long; trying parts of {chars}");
            }
            result => return result,
        }
    }
}

async fn ask_in_parts<F, Fut>(
    transcript: &str,
    chars: usize,
    part: &impl Fn(&str, usize, usize) -> Request,
    whole: &impl Fn(&str, bool) -> Request,
    ask: &F,
) -> Result<String, String>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    // Notes and chat take room as well, but never most of it.
    let others = whole("", false).user.chars().count();
    let chars = chars.saturating_sub(others).max(chars / 2);
    let mut text = transcript.trim().to_string();
    let mut extracts = false;
    // Extracts of a very long meeting may need another round.
    for _round in 0..4 {
        let parts = split_text(&text, chars);
        if parts.len() <= 1 {
            break;
        }
        let mut answers = Vec::with_capacity(parts.len());
        for (i, piece) in parts.iter().enumerate() {
            let answer = ask(part(piece, i + 1, parts.len())).await?;
            let answer = crate::actions::strip_think_block(&answer).trim();
            if !is_nothing(answer) {
                answers.push(answer.to_string());
            }
        }
        let joined = answers.join("\n\n");
        // A model that does not shorten the text would never finish.
        if joined.chars().count() * 10 > text.chars().count() * 9 {
            return Err("the model does not shorten the transcript".to_string());
        }
        text = joined;
        extracts = true;
    }
    ask(whole(&text, extracts)).await
}

/// The answer about a part without anything on the question.
fn is_nothing(answer: &str) -> bool {
    let word = answer.trim_matches(|c: char| !c.is_alphanumeric());
    word.is_empty() || ["ничего", "nothing"].contains(&word.to_lowercase().as_str())
}

/// Splits at paragraph, then sentence, then word borders.
fn split_text(text: &str, max_chars: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = text.trim();
    while rest.chars().count() > max_chars {
        let limit = rest
            .char_indices()
            .nth(max_chars)
            .map_or(rest.len(), |(at, _)| at);
        let head = &rest[..limit];
        let cut = ["\n\n", "\n", ". ", " "]
            .iter()
            .filter_map(|separator| head.rfind(separator).map(|at| at + separator.len()))
            .find(|&at| at > limit / 2)
            .unwrap_or(limit);
        parts.push(rest[..cut].trim().to_string());
        rest = rest[cut..].trim_start();
    }
    if !rest.is_empty() {
        parts.push(rest.to_string());
    }
    parts
}

/// Providers word it differently, and some only send the status.
fn is_too_long(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("413")
        || [
            "context length",
            "context_length",
            "context window",
            "maximum context",
            "too long",
            "too many tokens",
            "exceeds the available context",
            "exceeded context",
            "reduce the length",
            "token limit",
        ]
        .iter()
        .any(|sign| error.contains(sign))
}

/// The part of an answer that is meant for the owner, also while it is being
/// written: without the model's thoughts.
pub fn spoken(answer: &str) -> &str {
    let answer = answer.trim_start();
    let without = crate::actions::strip_think_block(answer);
    let thinks = without.starts_with("<think>") || "<think>".starts_with(without);
    if thinks {
        ""
    } else {
        without
    }
}

/// The topic line of an answer so far, and the text after it. Both are empty
/// while the first line may still become one.
pub fn split_topic(answer: &str) -> (Option<String>, &str) {
    const LABELS: [&str; 3] = ["Тема:", "Topic:", "Тема встречи:"];
    let answer = spoken(answer);
    let is_mark = |c: char| c.is_whitespace() || matches!(c, '#' | '*' | '_');
    let (first, rest) = match answer.split_once('\n') {
        Some((first, rest)) => (first, Some(rest)),
        None => (answer, None),
    };
    let line = first.trim_matches(is_mark);
    let Some(topic) = LABELS.iter().find_map(|label| line.strip_prefix(label)) else {
        let undecided = rest.is_none() && LABELS.iter().any(|label| label.starts_with(line));
        return (None, if undecided { "" } else { answer });
    };
    let Some(rest) = rest else {
        return (None, "");
    };
    let title: String = topic
        .trim_matches(|c: char| is_mark(c) || matches!(c, '«' | '»' | '"' | '“' | '”' | '.'))
        .chars()
        .take(TITLE_MAX_CHARS)
        .collect();
    ((!title.is_empty()).then_some(title), rest.trim_start())
}

/// The provider and model of the meeting settings.
pub struct Model {
    provider: PostProcessProvider,
    name: String,
    api_key: String,
}

impl Model {
    pub fn from_settings(settings: &AppSettings, lang: Lang) -> Result<Self, String> {
        let provider = settings
            .post_process_provider(&settings.meeting_summary_provider_id)
            .cloned()
            .ok_or_else(|| lang.no_model().to_string())?;
        let name = settings
            .meeting_summary_models
            .get(&provider.id)
            .map(|m| m.trim().to_string())
            .unwrap_or_default();
        if name.is_empty() && provider.id != APPLE_INTELLIGENCE_PROVIDER_ID {
            return Err(lang.no_model().to_string());
        }
        let api_key = settings
            .post_process_api_keys
            .get(&provider.id)
            .cloned()
            .unwrap_or_default();
        Ok(Self {
            provider,
            name,
            api_key,
        })
    }

    fn is_apple(&self) -> bool {
        self.provider.id == APPLE_INTELLIGENCE_PROVIDER_ID
    }

    pub fn notes_chars(&self) -> usize {
        if self.is_apple() {
            APPLE_CHARS
        } else {
            NOTES_CHARS
        }
    }

    pub fn question_chars(&self) -> usize {
        if self.is_apple() {
            APPLE_CHARS
        } else {
            QUESTION_CHARS
        }
    }

    /// Sends one request. `on_text` gets the text so far of the last one.
    pub async fn ask(
        &self,
        request: Request,
        on_text: &(dyn Fn(&str) + Sync),
    ) -> Result<String, String> {
        let nobody = |_: &str| {};
        let on_text = if request.last { on_text } else { &nobody };
        let answer = if self.is_apple() {
            // The system's model gives its answer as a whole.
            ask_apple(request.system, request.user).await?
        } else {
            crate::llm_client::stream_chat_completion(
                &self.provider,
                self.api_key.clone(),
                &self.name,
                request.system,
                request.user,
                on_text,
            )
            .await?
        };
        if spoken(&answer).trim().is_empty() {
            return Err("the model gave an empty answer".to_string());
        }
        Ok(answer)
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
async fn ask_apple(system: String, user: String) -> Result<String, String> {
    use crate::apple_intelligence as apple;
    if !apple::check_apple_intelligence_availability() {
        return Err("Apple Intelligence is not available on this Mac".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || {
        apple::process_text_with_system_prompt(&system, &user, 0)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
async fn ask_apple(_system: String, _user: String) -> Result<String, String> {
    Err("Apple Intelligence is only available on Apple silicon".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Asks a fake model and returns its last answer and all requests.
    fn run(
        transcript: &str,
        chars: usize,
        answer: impl Fn(&Request) -> Result<String, String>,
    ) -> (Result<String, String>, Vec<Request>) {
        let request = |system: String, text: &str, last| Request {
            system,
            user: text.to_string(),
            last,
        };
        let requests = Mutex::new(Vec::new());
        let result = tauri::async_runtime::block_on(ask_about(
            transcript,
            chars,
            |text, i, n| request(format!("{i}/{n}"), text, false),
            |text, extracts| request(format!("extracts: {extracts}"), text, true),
            |request| {
                let result = answer(&request);
                requests.lock().unwrap().push(request);
                async { result }
            },
        ));
        (result, requests.into_inner().unwrap())
    }

    #[test]
    fn a_short_meeting_takes_one_request() {
        let (answer, requests) = run("Я: Привет.", 1000, |_| Ok("да".into()));
        assert_eq!(answer.unwrap(), "да");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].system, "extracts: false");
        assert_eq!(requests[0].user, "Я: Привет.");
    }

    #[test]
    fn a_long_meeting_is_read_in_parts() {
        let transcript = vec!["Спикер 1: длинная фраза о проекте."; 400].join("\n\n");
        let (answer, requests) = run(&transcript, 5000, |request| {
            Ok(match request.system.as_str() {
                "2/3" => "«Ничего».".to_string(),
                _ if request.last => "Итог".to_string(),
                part => format!("заметка {part}"),
            })
        });
        assert_eq!(answer.unwrap(), "Итог");
        let (last, parts) = requests.split_last().unwrap();
        assert_eq!(parts.len(), 3);
        assert!(parts
            .iter()
            .all(|p| p.user.chars().count() <= 5000 && p.user.starts_with("Спикер 1:")));
        assert_eq!(last.user, "заметка 1/3\n\nзаметка 3/3");
        assert_eq!(last.system, "extracts: true");
        let sent: usize = parts.iter().map(|p| p.user.matches("фраза").count()).sum();
        assert_eq!(sent, 400, "no phrase is lost at the cuts");
    }

    #[test]
    fn a_context_error_leads_to_smaller_parts() {
        let (answer, _) = run(&"слово ".repeat(4000), NOTES_CHARS, |request| {
            if request.user.chars().count() > 7000 {
                Err("400: maximum context length is 4096 tokens".to_string())
            } else {
                Ok("кратко".to_string())
            }
        });
        assert_eq!(answer.unwrap(), "кратко");
    }

    #[test]
    fn other_errors_end_it_at_once() {
        for message in ["401 Unauthorized", "context length exceeded"] {
            let (answer, requests) = run(&"слово ".repeat(100), 1000, |_| {
                Err(message.to_string())
            });
            assert_eq!(answer.unwrap_err(), message);
            assert_eq!(requests.len(), 1);
        }
    }

    #[test]
    fn text_without_breaks_is_still_split() {
        let parts = split_text(&"щ".repeat(25), 10);
        assert_eq!(
            parts.iter().map(|p| p.chars().count()).collect::<Vec<_>>(),
            vec![10, 10, 5]
        );
    }

    #[test]
    fn the_topic_and_the_thoughts_never_show_while_the_answer_grows() {
        let answer = "<think>\nтак, тема</think>\n**Тема:** «Запуск сайта».\n\n## Решения\n- да";
        let mut shown = Vec::new();
        for (at, _) in answer.char_indices().skip(1) {
            let text = split_topic(&answer[..at]).1;
            assert!("## Решения\n- да".starts_with(text), "{text}");
            shown.push(text.len());
        }
        assert!(shown.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(
            split_topic(answer),
            (Some("Запуск сайта".into()), "## Решения\n- да")
        );
        assert_eq!(split_topic("Topic: Only a topic"), (None, ""));
        assert_eq!(split_topic("Тема"), (None, ""));
        assert_eq!(split_topic("Темная ночь"), (None, "Темная ночь"));
        assert_eq!(split_topic("Коротко\nо деле"), (None, "Коротко\nо деле"));
        assert_eq!(spoken("<thi"), "");
        assert_eq!(spoken("<b"), "<b");
    }
}
