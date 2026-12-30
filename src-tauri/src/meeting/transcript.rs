//! Puts the phrases of both tracks together into lines, and lines into text.

use super::strings::Lang;
use super::tracks::SAMPLE_RATE;
use super::types::{MeetingLine, ME, OTHER};
use std::collections::BTreeMap;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    /// The microphone.
    Me,
    /// A voice from the other side, numbered by first appearance.
    Other(usize),
}

/// Something one person said without a long pause.
#[derive(Clone, Debug, PartialEq)]
pub struct Phrase {
    pub speaker: Speaker,
    /// Samples from the start of the recording.
    pub range: Range<usize>,
    pub text: String,
}

/// A microphone phrase this close to the other side's can be its echo.
const ECHO_SLACK: usize = 2 * SAMPLE_RATE;
/// Share of the phrase's words, in order, that the other side also said.
const ECHO_SHARE: f64 = 0.75;
/// A pause after which the same speaker starts a new paragraph.
const PARAGRAPH_PAUSE_MS: u32 = 20_000;

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase().replace('ё', "е"))
        .collect()
}

/// Length of the longest common subsequence of words, allowing for small
/// recognition differences ("договор" / "договора").
fn common_words(a: &[String], b: &[String]) -> usize {
    let mut row = vec![0usize; b.len() + 1];
    for x in a {
        let mut diagonal = 0;
        for (j, y) in b.iter().enumerate() {
            let above = row[j + 1];
            let same = x == y
                || (x.chars().count() > 3
                    && y.chars().count() > 3
                    && strsim::normalized_levenshtein(x, y) >= 0.75);
            row[j + 1] = if same {
                diagonal + 1
            } else {
                above.max(row[j])
            };
            diagonal = above;
        }
    }
    row[b.len()]
}

fn overlap(a: &Range<usize>, b: &Range<usize>) -> usize {
    a.end.min(b.end).saturating_sub(a.start.max(b.start))
}

/// Whether a microphone phrase only repeats what came out of the speakers.
pub fn is_echo(phrase: &Phrase, others: &[Phrase]) -> bool {
    let mine = words(&phrase.text);
    if mine.is_empty() {
        return false;
    }
    let near = phrase.range.start.saturating_sub(ECHO_SLACK)..phrase.range.end + ECHO_SLACK;
    let theirs: Vec<String> = others
        .iter()
        .filter(|o| overlap(&near, &o.range) > 0)
        .flat_map(|o| words(&o.text))
        .collect();
    // Both sides may say "yes" at once; a short phrase is an echo only if it
    // was said during the very same words.
    if mine.len() < 3 {
        // Longer words the other side is saying right now are not a
        // coincidence either: the filter needs a moment to learn an echo.
        let telling = mine.iter().all(|w| w.chars().count() > 3);
        return others.iter().any(|o| {
            let theirs = words(&o.text);
            overlap(&phrase.range, &o.range) * 2 > phrase.range.len()
                && (theirs == mine || telling && common_words(&mine, &theirs) == mine.len())
        });
    }
    common_words(&mine, &theirs) as f64 >= ECHO_SHARE * mine.len() as f64
}

/// Samples as milliseconds; both tracks are 16 kHz.
pub fn to_ms(samples: usize) -> u32 {
    u32::try_from(samples / (SAMPLE_RATE / 1000)).unwrap_or(u32::MAX)
}

/// Phrases of both sides by time, without echoes. Without `labels` nobody is
/// named, not even the owner.
pub fn merge(mic: Vec<Phrase>, system: Vec<Phrase>, labels: bool) -> Vec<MeetingLine> {
    let total = mic.len();
    let mut phrases: Vec<Phrase> = mic.into_iter().filter(|p| !is_echo(p, &system)).collect();
    if phrases.len() < total {
        log::info!("Dropped {} echoed phrase(s)", total - phrases.len());
    }
    phrases.extend(system);
    phrases.retain(|p| !p.text.trim().is_empty());
    phrases.sort_by_key(|p| (p.range.start, p.range.end));
    if !labels {
        return unlabelled(phrases);
    }
    phrases
        .into_iter()
        .map(|phrase| MeetingLine {
            speaker: match phrase.speaker {
                Speaker::Me => ME.to_string(),
                Speaker::Other(number) => (number + 1).to_string(),
            },
            start_ms: to_ms(phrase.range.start),
            end_ms: to_ms(phrase.range.end),
            text: phrase.text.trim().to_string(),
        })
        .collect()
}

/// A line per paragraph: afterwards nothing tells the two sides apart.
fn unlabelled(phrases: Vec<Phrase>) -> Vec<MeetingLine> {
    let mut paragraphs: Vec<(Speaker, Range<usize>, Vec<String>)> = Vec::new();
    for phrase in phrases {
        match paragraphs.last_mut() {
            Some((speaker, range, texts))
                if *speaker == phrase.speaker
                    && to_ms(phrase.range.start.saturating_sub(range.end))
                        <= PARAGRAPH_PAUSE_MS =>
            {
                texts.push(phrase.text);
                range.end = phrase.range.end.max(range.end);
            }
            _ => paragraphs.push((phrase.speaker, phrase.range, vec![phrase.text])),
        }
    }
    paragraphs
        .into_iter()
        .map(|(_, range, texts)| MeetingLine {
            speaker: String::new(),
            start_ms: to_ms(range.start),
            end_ms: to_ms(range.end),
            text: crate::cloud::audio::join_phrases(texts.iter().map(String::as_str)),
        })
        .collect()
}

/// "01:02:05".
pub fn clock(ms: u32) -> String {
    let secs = ms / 1000;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// The label of a speaker without a name: "Я", "Спикер 2".
pub fn default_name(speaker: &str, lang: Lang) -> String {
    match speaker {
        ME => lang.me().to_string(),
        OTHER => lang.other().to_string(),
        number => format!("{} {number}", lang.speaker()),
    }
}

/// The transcript as text: a paragraph per turn with its time and speaker, or
/// plain paragraphs when nobody is told apart.
pub fn render(lines: &[MeetingLine], names: &BTreeMap<String, String>, lang: Lang) -> String {
    let labels = lines.iter().any(|l| !l.speaker.is_empty());
    paragraphs(lines, names, lang, labels)
}

/// [`render`] for the model, which gets the times in any case.
pub fn render_timed(lines: &[MeetingLine], names: &BTreeMap<String, String>, lang: Lang) -> String {
    paragraphs(lines, names, lang, true)
}

fn paragraphs(
    lines: &[MeetingLine],
    names: &BTreeMap<String, String>,
    lang: Lang,
    times: bool,
) -> String {
    let mut paragraphs: Vec<(&str, u32, u32, Vec<&str>)> = Vec::new();
    for line in lines {
        match paragraphs.last_mut() {
            Some((speaker, _, end, texts))
                if *speaker == line.speaker
                    // A line without a speaker is a paragraph already.
                    && !speaker.is_empty()
                    && line.start_ms.saturating_sub(*end) <= PARAGRAPH_PAUSE_MS =>
            {
                texts.push(&line.text);
                *end = line.end_ms.max(*end);
            }
            _ => paragraphs.push((
                &line.speaker,
                line.start_ms,
                line.end_ms,
                vec![line.text.as_str()],
            )),
        }
    }
    paragraphs
        .into_iter()
        .map(|(speaker, start, _, texts)| {
            let text = crate::cloud::audio::join_phrases(texts);
            if !times {
                return text;
            }
            let time = clock(start);
            if speaker.is_empty() {
                return format!("[{time}] {text}");
            }
            let name = names
                .get(speaker)
                .cloned()
                .unwrap_or_else(|| default_name(speaker, lang));
            format!("[{time}] {name}: {text}")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phrase(speaker: Speaker, start: f64, end: f64, text: &str) -> Phrase {
        let at = |secs: f64| (secs * SAMPLE_RATE as f64) as usize;
        Phrase {
            speaker,
            range: at(start)..at(end),
            text: text.into(),
        }
    }

    use Speaker::{Me, Other};

    fn text(mic: Vec<Phrase>, system: Vec<Phrase>, labels: bool) -> String {
        render(&merge(mic, system, labels), &BTreeMap::new(), Lang::Ru)
    }

    #[test]
    fn both_sides_are_merged_by_time() {
        let mic = vec![
            phrase(Me, 4.0, 9.0, "Давайте начнём с даты."),
            phrase(Me, 31.0, 34.0, "Хорошо."),
            phrase(Me, 35.0, 36.0, "Убираем."),
        ];
        let system = vec![
            phrase(Other(0), 11.0, 18.0, "Успеваем."),
            phrase(Other(1), 3725.0, 3730.0, "Цены согласую."),
        ];
        assert_eq!(
            text(mic.clone(), system.clone(), true),
            "[00:00:04] Я: Давайте начнём с даты.\n\n[00:00:11] Спикер 1: Успеваем.\n\n[00:00:31] Я: Хорошо. Убираем.\n\n[01:02:05] Спикер 2: Цены согласую."
        );
        let plain = text(mic, system, false);
        assert!(plain.starts_with("Давайте начнём с даты.\n\nУспеваем."));
        assert!(!plain.contains("Спикер") && !plain.contains('['));
    }

    #[test]
    fn an_echo_of_the_other_side_is_dropped() {
        let system = vec![phrase(
            Other(0),
            10.0,
            16.0,
            "Нам нужно подписать договор до пятницы.",
        )];
        let echo = phrase(Me, 10.3, 16.4, "нужно подписать договора до пятницы");
        assert!(is_echo(&echo, &system));
        // The same words much later are the user's own.
        let later = phrase(Me, 40.0, 46.0, "Нужно подписать договор до пятницы");
        assert!(!is_echo(&later, &system));
        // Talking over the other side is not an echo.
        let own = phrase(Me, 11.0, 14.0, "Подождите, договор ещё у юристов.");
        assert!(!is_echo(&own, &system));
    }

    #[test]
    fn short_answers_survive_unless_said_at_the_same_moment() {
        let system = vec![phrase(Other(0), 10.0, 11.0, "Да.")];
        assert!(!is_echo(&phrase(Me, 11.5, 12.0, "Да"), &system));
        assert!(is_echo(&phrase(Me, 10.1, 11.1, "да!"), &system));
        let system = vec![phrase(Other(0), 10.0, 14.0, "Да, по разработке успеваем.")];
        assert!(is_echo(&phrase(Me, 10.1, 11.0, "Разработки."), &system));
        assert!(!is_echo(&phrase(Me, 10.1, 11.0, "Да."), &system));
        assert!(!is_echo(&phrase(Me, 10.1, 11.0, "Согласен."), &system));
        assert!(!is_echo(&phrase(Me, 13.5, 15.0, "Разработке."), &system));
    }

    #[test]
    fn nothing_said_gives_an_empty_text() {
        assert_eq!(text(vec![], vec![], true), "");
        assert_eq!(text(vec![phrase(Me, 0.0, 1.0, "  ")], vec![], true), "");
    }

    #[test]
    fn names_replace_the_labels() {
        let lines = merge(
            vec![phrase(Me, 0.0, 1.0, "Начнём.")],
            vec![phrase(Other(1), 2.0, 3.0, "Да.")],
            true,
        );
        assert_eq!((lines[1].speaker.as_str(), lines[1].start_ms), ("2", 2000));
        let names = BTreeMap::from([("2".to_string(), "Анна".to_string())]);
        assert_eq!(
            render(&lines, &names, Lang::Ru),
            "[00:00:00] Я: Начнём.\n\n[00:00:02] Анна: Да."
        );
        assert!(render(&lines, &BTreeMap::new(), Lang::En).contains("Speaker 2: Да."));
    }
}
