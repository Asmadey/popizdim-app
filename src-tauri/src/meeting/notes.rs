//! Notes as Markdown and back. The only inline markup is `**bold**`.

use super::types::{NoteBlock, NoteKind};

/// Notes as they go into a file or to a cloud.
pub fn to_markdown(notes: &[NoteBlock]) -> String {
    render(notes, true)
}

pub fn to_plain(notes: &[NoteBlock]) -> String {
    render(notes, false)
}

fn render(notes: &[NoteBlock], markdown: bool) -> String {
    let mut out = String::new();
    let mut previous: Option<NoteKind> = None;
    for block in notes {
        let text = block.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            continue;
        }
        if let Some(previous) = previous {
            let same_list = previous == NoteKind::Li && block.kind == NoteKind::Li;
            out.push_str(if same_list { "\n" } else { "\n\n" });
        }
        match (block.kind, markdown) {
            (NoteKind::H1, true) => out.push_str("# "),
            (NoteKind::H2, true) => out.push_str("## "),
            (NoteKind::Li, _) => {
                out.push_str(&"  ".repeat(block.level.min(8) as usize));
                out.push_str("- ");
            }
            _ => {}
        }
        if markdown {
            out.push_str(&text);
        } else {
            out.push_str(&text.replace("**", ""));
        }
        previous = Some(block.kind);
    }
    out
}

/// A model's answer as blocks. Markup the editor does not know becomes text.
pub fn from_markdown(text: &str, ai: bool) -> Vec<NoteBlock> {
    text.lines()
        .filter_map(|line| {
            let indent: usize = line
                .chars()
                .take_while(|c| c.is_whitespace())
                .map(|c| if c == '\t' { 2 } else { 1 })
                .sum();
            let line = line.trim();
            if line.is_empty() || line.chars().all(|c| c == '-' || c == '*' || c == '_') {
                return None;
            }
            let heading = line.chars().take_while(|&c| c == '#').count();
            let (kind, level, text) = if heading > 0 && line[heading..].starts_with(' ') {
                let kind = if heading == 1 {
                    NoteKind::H1
                } else {
                    NoteKind::H2
                };
                (kind, 0, &line[heading..])
            } else if let Some(item) = ["- ", "* ", "+ ", "• "]
                .iter()
                .find_map(|mark| line.strip_prefix(mark))
            {
                (NoteKind::Li, (indent / 2) as u32, item)
            } else {
                (NoteKind::P, 0, line)
            };
            Some(NoteBlock {
                kind,
                level,
                text: text.trim().to_string(),
                ai,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_survives_a_round_trip() {
        let text = "# Итоги\n\nРешили **не ждать**.\n\n## Задачи\n\n- Анна: цены\n  - до пятницы\n- Олег: тексты";
        let blocks = from_markdown(text, true);
        assert_eq!(blocks.len(), 6);
        assert!(blocks.iter().all(|b| b.ai));
        assert_eq!((blocks[4].kind, blocks[4].level), (NoteKind::Li, 1));
        assert_eq!(to_markdown(&blocks), text);
        assert_eq!(to_plain(&blocks[..2]), "Итоги\n\nРешили не ждать.");
    }

    #[test]
    fn odd_markup_is_kept_as_text() {
        let blocks = from_markdown("---\n#тег\n1. Первое\n\n   \n### Глубже", false);
        assert_eq!(
            blocks
                .iter()
                .map(|b| (b.kind, b.text.as_str()))
                .collect::<Vec<_>>(),
            [
                (NoteKind::P, "#тег"),
                (NoteKind::P, "1. Первое"),
                (NoteKind::H2, "Глубже")
            ]
        );
        assert_eq!(to_markdown(&[]), "");
    }
}
