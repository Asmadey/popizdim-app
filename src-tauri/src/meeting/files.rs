//! Files and folders of meetings: safe names, writing, and the text file.

use super::notes;
use super::strings::Lang;
use super::types::NoteBlock;
use crate::settings::MeetingFormat;
use chrono::{DateTime, FixedOffset};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Longest file name without the extension, in bytes: APFS allows 255 and
/// " 2", the extension and a temporary suffix have to fit as well.
const MAX_STEM_BYTES: usize = 200;

/// A meeting's title as a file name that is safe on every file system.
pub fn file_stem(title: &str) -> String {
    let mut stem = String::new();
    for c in title.chars() {
        // Finder shows ":" as "/", so a time is written with a full stop.
        let c = match c {
            ':' => '.',
            '/' | '\\' | '|' => '-',
            '*' | '?' | '"' | '<' | '>' => continue,
            c if c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}') =>
            {
                ' '
            }
            c => c,
        };
        if c == ' ' && stem.ends_with(' ') {
            continue;
        }
        if stem.len() + c.len_utf8() > MAX_STEM_BYTES {
            break;
        }
        stem.push(c);
    }
    // A leading full stop hides the file, a trailing one confuses Windows.
    let stem = stem.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if stem.is_empty() {
        "Meeting".to_string()
    } else {
        stem.to_string()
    }
}

/// The first of "stem", "stem 2", … that `create` can make.
fn first_free(
    dir: &Path,
    stem: &str,
    ending: &str,
    create: impl Fn(&Path) -> std::io::Result<()>,
) -> std::io::Result<PathBuf> {
    for n in 1..10_000 {
        let path = dir.join(if n == 1 {
            format!("{stem}{ending}")
        } else {
            format!("{stem} {n}{ending}")
        });
        match create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("too many files with this name"))
}

/// `dir/stem.ext`, or `dir/stem 2.ext`, … if that exists. The file is created
/// empty, so nobody else can take the name.
pub fn reserve(dir: &Path, stem: &str, ext: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    first_free(dir, stem, &format!(".{ext}"), |path| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map(drop)
    })
}

/// [`reserve`] for a folder.
pub fn reserve_dir(dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    first_free(dir, name, "", |path| std::fs::create_dir(path))
}

/// Writes through a temporary file next to `path`, readable by the user only
/// when `private`.
pub fn write_atomically(path: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".partial");
    let temporary = PathBuf::from(temporary);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let written = options.open(&temporary).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    written
        .and_then(|()| std::fs::rename(&temporary, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temporary);
        })
}

pub fn save_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    write_atomically(path, &bytes, true)
}

/// `None` when the file is missing or unreadable.
pub fn load_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes)
        .map_err(|e| log::warn!("Ignoring {}: {e}", path.display()))
        .ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryState {
    Ok,
    Off,
    Failed,
}

/// Everything the text file holds.
pub struct Document<'a> {
    pub title: &'a str,
    pub started_at: &'a DateTime<FixedOffset>,
    pub duration_secs: u32,
    pub notes: &'a [NoteBlock],
    pub summary_state: SummaryState,
    pub transcript: &'a str,
}

impl Document<'_> {
    pub fn render(&self, format: MeetingFormat, lang: Lang) -> String {
        let heading = |level: usize, text: &str| match format {
            MeetingFormat::Md => format!("{} {text}", "#".repeat(level)),
            MeetingFormat::Txt => text.to_string(),
        };
        let mut parts = vec![
            heading(1, self.title),
            lang.subtitle(self.started_at, self.duration_secs),
        ];
        let notes = match format {
            MeetingFormat::Md => notes::to_markdown(self.notes),
            MeetingFormat::Txt => notes::to_plain(self.notes),
        };
        let failed = self.summary_state == SummaryState::Failed;
        if failed || !notes.is_empty() {
            parts.push(heading(2, lang.notes()));
        }
        if !notes.is_empty() {
            parts.push(notes);
        }
        if failed {
            parts.push(lang.summary_missing().to_string());
        }
        parts.push(heading(2, lang.transcript()));
        parts.push(if self.transcript.trim().is_empty() {
            lang.no_speech().to_string()
        } else {
            self.transcript.trim().to_string()
        });
        parts.join("\n\n") + "\n"
    }
}

pub fn extension(format: MeetingFormat) -> &'static str {
    match format {
        MeetingFormat::Md => "md",
        MeetingFormat::Txt => "txt",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_become_safe_file_names() {
        assert_eq!(
            file_stem("Встреча 29 декабря, 14:30"),
            "Встреча 29 декабря, 14.30"
        );
        assert_eq!(file_stem("../../etc/passwd"), "-..-etc-passwd");
        assert_eq!(file_stem("a\nb\u{202e}  c?*<>\"|"), "a b c-");
        assert_eq!(file_stem(" ... "), "Meeting");
        assert_eq!(file_stem(".hidden"), "hidden");
        let long = file_stem(&"щ".repeat(500));
        assert!(long.len() <= MAX_STEM_BYTES && long.chars().all(|c| c == 'щ'));
    }

    #[test]
    fn existing_files_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("A.md"), "mine").unwrap();
        let second = reserve(dir.path(), "A", "md").unwrap();
        assert_eq!(second.file_name().unwrap(), "A 2.md");
        let third = reserve(dir.path(), "A", "md").unwrap();
        assert_eq!(third.file_name().unwrap(), "A 3.md");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("A.md")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn folders_are_reserved_like_files() {
        let dir = tempfile::tempdir().unwrap();
        let name = "2026-12-29 14.30";
        for expected in [name, "2026-12-29 14.30 2", "2026-12-29 14.30 3"] {
            let made = reserve_dir(&dir.path().join("Встречи"), name).unwrap();
            assert_eq!(made.file_name().unwrap(), expected);
        }
    }

    fn document(state: SummaryState) -> String {
        let at = DateTime::parse_from_rfc3339("2026-12-29T14:30:00+03:00").unwrap();
        Document {
            title: "Запуск",
            started_at: &at,
            duration_secs: 2520,
            notes: &notes::from_markdown("# Главное\n- **цены**", true),
            summary_state: state,
            transcript: "[00:00:01] Я: Привет.",
        }
        .render(MeetingFormat::Md, Lang::Ru)
    }

    #[test]
    fn the_file_holds_notes_and_transcript() {
        assert_eq!(
            document(SummaryState::Ok),
            "# Запуск\n\n29 декабря 2026, 14:30 · 42 мин\n\n## Заметки\n\n# Главное\n\n- **цены**\n\n## Транскрипция\n\n[00:00:01] Я: Привет.\n"
        );
        assert!(document(SummaryState::Failed).contains("Саммари не получилось"));
        assert!(!document(SummaryState::Off).contains("Саммари"));
        let at = DateTime::parse_from_rfc3339("2026-12-29T14:30:00+03:00").unwrap();
        let empty = Document {
            title: "Запуск",
            started_at: &at,
            duration_secs: 1,
            notes: &[],
            summary_state: SummaryState::Off,
            transcript: "",
        }
        .render(MeetingFormat::Txt, Lang::Ru);
        assert_eq!(
            empty,
            "Запуск\n\n29 декабря 2026, 14:30 · 1 мин\n\nТранскрипция\n\nРечь не распознана.\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_readable_by_the_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records.json");
        save_json(&path, &vec![1]).unwrap();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(load_json::<Vec<i32>>(&path), Some(vec![1]));
    }
}
