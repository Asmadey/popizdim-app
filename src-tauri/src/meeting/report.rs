//! A meeting as the HTML page Google Docs makes a document of.
//!
//! Google Docs keeps inline styles only, so every element carries its own.

use super::labels::Names;
use super::store::Stored;
use super::strings::Lang;
use super::transcript::default_name;
use super::types::{NoteBlock, NoteKind, ME};
use chrono::{DateTime, FixedOffset};
use std::collections::BTreeMap;

const FONT: &str = "font-family:Arial;";
const OWNER_COLOR: &str = "#1a5fb4";
/// For the others by appearance; all readable on white.
const COLORS: [&str; 6] = [
    "#3f7d20", "#b3541e", "#7b3fa0", "#00757a", "#b0305c", "#7a5c00",
];
/// Google Docs has nine levels of lists.
const MAX_LEVEL: u32 = 8;

pub struct Line<'a> {
    /// `None` when the time is not known.
    pub start_ms: Option<u32>,
    /// Empty when nobody is told apart.
    pub speaker: &'a str,
    pub text: &'a str,
}

pub struct Report<'a> {
    pub title: &'a str,
    pub started_at: &'a DateTime<FixedOffset>,
    pub duration_secs: u32,
    pub category: Option<&'a str>,
    pub notes: &'a [NoteBlock],
    pub lines: Vec<Line<'a>>,
    /// Names by `speaker` of a line.
    pub names: &'a Names,
    /// The owner's name from the settings, used where the meeting has none.
    pub author: &'a str,
}

/// The document of a stored meeting.
pub fn of_meeting(doc: &Stored, category: Option<&str>, author: &str, lang: Lang) -> String {
    Report {
        title: &doc.shown_title(lang),
        started_at: &doc.started_at,
        duration_secs: doc.duration_secs(),
        category,
        notes: &doc.notes,
        lines: doc
            .lines
            .iter()
            .map(|line| Line {
                start_ms: Some(line.start_ms),
                speaker: &line.speaker,
                text: &line.text,
            })
            .collect(),
        names: &doc.speakers,
        author,
    }
    .html(lang)
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "02:05", from one hour on "1:02:05".
fn clock(ms: u32) -> String {
    let secs = ms / 1000;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

// These take HTML, not text.

fn heading(level: u8, html: &str) -> String {
    let (size, margin) = match level {
        1 => (16, "0 0 3pt"),
        2 => (13, "18pt 0 6pt"),
        _ => (11, "10pt 0 3pt"),
    };
    format!("<h{level} style=\"{FONT}font-size:{size}pt;font-weight:bold;color:#1f1f1f;margin:{margin}\">{html}</h{level}>")
}

fn paragraph(html: &str, style: &str) -> String {
    format!("<p style=\"{FONT}font-size:11pt;line-height:1.4;margin:0 0 6pt;color:#1f1f1f;{style}\">{html}</p>")
}

fn item(html: &str) -> String {
    format!("<li style=\"{FONT}font-size:11pt;line-height:1.4;color:#1f1f1f\">{html}</li>")
}

/// Text with `**bold**`, read as the window reads it: odd parts are bold.
fn inline(text: &str) -> String {
    text.split("**")
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
        .map(|(i, part)| match i % 2 {
            0 => escape(part),
            _ => format!("<b>{}</b>", escape(part)),
        })
        .collect()
}

/// `line` with the owner's name if it begins with "Я —" or "Я:".
fn with_owner(line: &str, owner: &str, lang: Lang) -> String {
    [Lang::Ru.me(), lang.me()]
        .iter()
        .find_map(|me| line.strip_prefix(me))
        .filter(|rest| rest.starts_with(" —") || rest.starts_with(':'))
        .map_or_else(|| line.to_string(), |rest| format!("{owner}{rest}"))
}

impl Report<'_> {
    fn name(&self, speaker: &str, lang: Lang) -> String {
        let author = self.author.trim();
        match self.names.get(speaker) {
            Some(name) => name.clone(),
            None if speaker == ME && !author.is_empty() => author.to_string(),
            None => default_name(speaker, lang),
        }
    }

    fn notes(&self, lang: Lang) -> String {
        let owner = self.name(ME, lang);
        let mut out = String::new();
        let mut depth = 0;
        let mut nest = |out: &mut String, wanted: usize| {
            out.push_str(&"<ul>".repeat(wanted.saturating_sub(depth)));
            out.push_str(&"</ul>".repeat(depth.saturating_sub(wanted)));
            depth = wanted;
        };
        for block in self.notes {
            let text = one_line(&block.text);
            // Nothing but marks is nothing to see.
            if text.replace("**", "").trim().is_empty() {
                continue;
            }
            let html = inline(&with_owner(&text, &owner, lang));
            match block.kind {
                NoteKind::Li => {
                    nest(&mut out, block.level.min(MAX_LEVEL) as usize + 1);
                    out.push_str(&item(&html));
                }
                NoteKind::H1 | NoteKind::H2 => {
                    nest(&mut out, 0);
                    out.push_str(&heading(3, &html));
                }
                NoteKind::P => {
                    nest(&mut out, 0);
                    out.push_str(&paragraph(&html, ""));
                }
            }
        }
        nest(&mut out, 0);
        out
    }

    pub fn html(&self, lang: Lang) -> String {
        let mut subtitle = lang.subtitle(self.started_at, self.duration_secs);
        if let Some(category) = self.category {
            subtitle.push_str(&format!(" · {category}"));
        }
        let mut out = format!(
            "<html><head><meta charset=\"utf-8\"></head><body>\n{}\n{}\n",
            heading(1, &escape(&one_line(self.title))),
            paragraph(&escape(&subtitle), "color:#5f6368;font-size:10pt"),
        );

        let notes = self.notes(lang);
        if !notes.is_empty() {
            out.push_str(&heading(2, lang.report_summary()));
            out.push_str(&notes);
        }

        let mut participants: Vec<String> = Vec::new();
        let mut colors: BTreeMap<&str, &str> = BTreeMap::from([(ME, OWNER_COLOR)]);
        let mut transcript = String::new();
        for line in &self.lines {
            let text = one_line(line.text);
            if text.is_empty() {
                continue;
            }
            let mut html = String::new();
            if let Some(ms) = line.start_ms {
                html.push_str(&format!(
                    "<span style=\"color:#80868b;font-size:9pt\">{}</span>&nbsp; ",
                    clock(ms)
                ));
            }
            if !line.speaker.is_empty() {
                let name = self.name(line.speaker, lang);
                // The owner has a colour of their own and is always in there.
                let next = COLORS[(colors.len() - 1) % COLORS.len()];
                let color = colors.entry(line.speaker).or_insert(next);
                html.push_str(&format!(
                    "<b style=\"color:{color}\">{}:</b> ",
                    escape(&name)
                ));
                if !participants.contains(&name) {
                    participants.push(name);
                }
            }
            html.push_str(&escape(&text));
            transcript.push_str(&paragraph(&html, ""));
        }
        if !participants.is_empty() {
            out.push_str(&heading(2, lang.participants()));
            out.push_str(&paragraph(&escape(&participants.join(", ")), ""));
        }
        out.push_str(&heading(2, lang.report_transcript()));
        if transcript.is_empty() {
            transcript = paragraph(lang.no_speech(), "");
        }
        out.push_str(&transcript);
        out.push_str("</body></html>");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::notes::from_markdown;
    use super::super::store::tests::at;
    use super::super::types::MeetingLine;
    use super::*;

    fn line(speaker: &str, secs: u32, text: &str) -> MeetingLine {
        MeetingLine {
            speaker: speaker.into(),
            start_ms: secs * 1000,
            end_ms: secs * 1000 + 900,
            text: text.into(),
        }
    }

    fn meeting(title: &str, minutes: u32, notes: &str, lines: Vec<MeetingLine>) -> Stored {
        let mut doc = Stored::new("id".into(), at("2026-12-29T14:30:00+03:00"));
        doc.title = title.into();
        doc.duration_ms = minutes * 60_000;
        doc.notes = from_markdown(notes, true);
        doc.lines = lines;
        doc
    }

    /// The styles are the same everywhere; without them the structure shows.
    fn bare(html: &str) -> String {
        let mut parts = html.split(" style=\"");
        let first = parts.next().unwrap_or_default().to_string();
        parts.fold(first, |out, part| out + part.split_once('"').unwrap().1)
    }

    #[test]
    fn a_meeting_becomes_the_agreed_page() {
        let mut doc = meeting(
            "Цены & <сроки>",
            62,
            "# Главное\n- Я — **цены** & сроки\n  - <script>alert(1)</script>\n    - Я: глубже\n- Я согласен, Я: нет\n\nИтог **важен**",
            vec![
                line("me", 3, "Привет, <b>все</b>."),
                line("2", 65, "R&D \"готов\"."),
                line("1", 3725, "Да."),
            ],
        );
        // The owner's own line among those of the model.
        doc.notes.push(NoteBlock {
            kind: NoteKind::P,
            level: 0,
            text: "Моя строка".into(),
            ai: false,
        });
        doc.speakers = Names::from([("2".into(), "Анна <A>".into())]);
        let html = of_meeting(&doc, Some("R&D"), " Илья ", Lang::Ru);
        let expected = r##"<html><head><meta charset="utf-8"></head><body>
<h1 style="font-family:Arial;font-size:16pt;font-weight:bold;color:#1f1f1f;margin:0 0 3pt">Цены &amp; &lt;сроки&gt;</h1>
<p style="font-family:Arial;font-size:11pt;line-height:1.4;margin:0 0 6pt;color:#1f1f1f;color:#5f6368;font-size:10pt">29 декабря 2026, 14:30 · 1 ч 2 мин · R&amp;D</p>
"##
        .to_string()
            + &[
                r##"<h2 style="font-family:Arial;font-size:13pt;font-weight:bold;color:#1f1f1f;margin:18pt 0 6pt">Саммари</h2>"##,
                r##"<h3 style="font-family:Arial;font-size:11pt;font-weight:bold;color:#1f1f1f;margin:10pt 0 3pt">Главное</h3>"##,
                r##"<ul><li style="font-family:Arial;font-size:11pt;line-height:1.4;color:#1f1f1f">Илья — <b>цены</b> &amp; сроки</li>"##,
                r##"<ul><li style="font-family:Arial;font-size:11pt;line-height:1.4;color:#1f1f1f">&lt;script&gt;alert(1)&lt;/script&gt;</li>"##,
                r##"<ul><li style="font-family:Arial;font-size:11pt;line-height:1.4;color:#1f1f1f">Илья: глубже</li></ul></ul>"##,
                r##"<li style="font-family:Arial;font-size:11pt;line-height:1.4;color:#1f1f1f">Я согласен, Я: нет</li></ul>"##,
                r##"<p style="font-family:Arial;font-size:11pt;line-height:1.4;margin:0 0 6pt;color:#1f1f1f;">Итог <b>важен</b></p>"##,
                r##"<p style="font-family:Arial;font-size:11pt;line-height:1.4;margin:0 0 6pt;color:#1f1f1f;">Моя строка</p>"##,
                r##"<h2 style="font-family:Arial;font-size:13pt;font-weight:bold;color:#1f1f1f;margin:18pt 0 6pt">Участники</h2>"##,
                r##"<p style="font-family:Arial;font-size:11pt;line-height:1.4;margin:0 0 6pt;color:#1f1f1f;">Илья, Анна &lt;A&gt;, Спикер 1</p>"##,
                r##"<h2 style="font-family:Arial;font-size:13pt;font-weight:bold;color:#1f1f1f;margin:18pt 0 6pt">Стенограмма</h2>"##,
                r##"<p style="font-family:Arial;font-size:11pt;line-height:1.4;margin:0 0 6pt;color:#1f1f1f;"><span style="color:#80868b;font-size:9pt">00:03</span>&nbsp; <b style="color:#1a5fb4">Илья:</b> Привет, &lt;b&gt;все&lt;/b&gt;.</p>"##,
                r##"<p style="font-family:Arial;font-size:11pt;line-height:1.4;margin:0 0 6pt;color:#1f1f1f;"><span style="color:#80868b;font-size:9pt">01:05</span>&nbsp; <b style="color:#3f7d20">Анна &lt;A&gt;:</b> R&amp;D &quot;готов&quot;.</p>"##,
                r##"<p style="font-family:Arial;font-size:11pt;line-height:1.4;margin:0 0 6pt;color:#1f1f1f;"><span style="color:#80868b;font-size:9pt">1:02:05</span>&nbsp; <b style="color:#b3541e">Спикер 1:</b> Да.</p>"##,
                "</body></html>",
            ]
            .concat();
        assert_eq!(html, expected);
    }

    #[test]
    fn sections_without_content_are_left_out() {
        let doc = meeting("", 1, "", vec![line("", 3, "Привет.")]);
        assert_eq!(
            bare(&of_meeting(&doc, None, "Илья", Lang::Ru)),
            "<html><head><meta charset=\"utf-8\"></head><body>\n<h1>Встреча 29 декабря, 14:30</h1>\n<p>29 декабря 2026, 14:30 · 1 мин</p>\n<h2>Стенограмма</h2><p><span>00:03</span>&nbsp; Привет.</p></body></html>"
        );
        let mut empty = meeting("T", 1, "", vec![line("me", 3, " ")]);
        empty.notes = from_markdown("- ****", true);
        assert!(bare(&of_meeting(&empty, None, "", Lang::En)).ends_with(
            "1 min</p>\n<h2>Transcript</h2><p>No speech was recognized.</p></body></html>"
        ));
    }

    #[test]
    fn the_owner_is_called_by_the_best_name_there_is() {
        let mut doc = meeting("T", 1, "- Я: да\n- Me — yes", vec![line("me", 0, "Да.")]);
        let html = |doc: &Stored, author, lang| bare(&of_meeting(doc, None, author, lang));
        let blank = html(&doc, "  ", Lang::Ru);
        assert!(blank.contains("<li>Я: да</li><li>Me — yes</li>") && blank.contains("<b>Я:</b>"));
        let english = html(&doc, "Ilya", Lang::En);
        assert!(english.contains("<li>Ilya: да</li><li>Ilya — yes</li>"));
        // A name given in this very meeting says more than the setting.
        doc.speakers = Names::from([("me".into(), "Пётр".into())]);
        let named = html(&doc, "Илья", Lang::Ru);
        assert!(named.contains("<li>Пётр: да</li>") && named.contains("<p>Пётр</p>"));
    }

    #[test]
    fn colours_repeat_when_there_are_many_speakers() {
        let speakers: Vec<String> = (1..=7).map(|n| n.to_string()).collect();
        let lines = speakers.iter().map(|s| line(s, 0, "Да.")).collect();
        let html = of_meeting(&meeting("T", 1, "", lines), None, "", Lang::Ru);
        assert_eq!(html.matches(COLORS[0]).count(), 2);
        assert_eq!(html.matches(COLORS[5]).count(), 1);
        assert!(!html.contains(OWNER_COLOR));
    }

    /// Writes the approved sample's meeting for a comparison. Run with
    /// `cargo test --lib writes_the_sample -- --ignored`.
    #[test]
    #[ignore = "writes to /tmp"]
    fn writes_the_sample() {
        let lines = [
            ("me", 3, "Всем привет. Сегодня решаем, когда запускаем новый сайт."),
            ("1", 29, "Привет. По разработке успеваем к пятнадцатому января."),
            ("1", 54, "Главная и каталог готовы, форма заявки будет в пятницу."),
            ("2", 83, "У меня не хватает текстов для страницы тарифов."),
            ("me", 110, "А что с ними? Кто согласует цены?"),
            ("2", 134, "Я согласую. Цены ещё обсуждаем, к девятому января закончу."),
            ("1", 163, "Если тексты придут девятого, у нас останется четыре дня на проверку."),
            ("me", 198, "Этого хватит?"),
            ("1", 209, "Хватит, если уберём анимацию с главной. Она тормозит на старых телефонах."),
            ("2", 244, "Я за. Анимацию можно вернуть в феврале."),
            ("me", 268, "Хорошо, запускаемся без анимации."),
            ("1", 284, "Ещё важно не потерять старые ссылки. На них приходит половина посетителей из поиска."),
            ("me", 324, "Сделаешь перенаправления?"),
            ("1", 335, "Да, список старых адресов соберу до двенадцатого."),
            ("2", 359, "А кто проверит формы на телефоне?"),
            ("me", 381, "Я проверю двенадцатого вечером."),
            ("2", 397, "Тогда письмо клиентам отправлю в день запуска, утром."),
            ("me", 424, "Давайте тринадцатого созвонимся на пятнадцать минут и решим, готовы ли мы."),
            ("1", 459, "Договорились. Если что-то сломается, вернём старый сайт за десять минут."),
            ("me", 491, "Отлично. Тогда всё, спасибо."),
        ];
        let notes = "## Главное
- Новый сайт запускаем 15 января
  - Главная и каталог готовы, форма заявки будет в пятницу
- Главный риск — тексты для страницы тарифов
  - Цены ещё обсуждают, поэтому текстов пока нет
## Решения
- Запускаемся без анимации на главной
  - Она тормозит на старых телефонах
  - Вернуться к ней можно в феврале
- Старые ссылки сохраняем и перенаправляем
  - По ним приходит половина посетителей из поиска
- Если что-то сломается, возвращаем старый сайт за 10 минут
## Задачи
- Ольга — согласовать цены и тексты тарифов до 9 января
- Илья — собрать список старых адресов до 12 января
- Я — проверить формы на телефоне 12 января
- Ольга — отправить письмо клиентам в день запуска
## Дальше
- 13 января созвон на 15 минут: решаем, готовы ли к запуску";
        let lines = lines.map(|(s, secs, text)| line(s, secs, text)).to_vec();
        let mut doc = meeting("Запуск нового сайта", 8, notes, lines);
        doc.speakers = Names::from([("1".into(), "Илья".into()), ("2".into(), "Ольга".into())]);
        let html = of_meeting(&doc, Some("Сайт"), "Алексей", Lang::Ru);
        std::fs::write("/tmp/lav/gd/from_app.html", html).unwrap();
    }
}
