//! Keeps the speakers of a meeting the same people when it is processed again.
//!
//! The speaker model numbers voices anew every time. The new numbers are
//! matched to the old ones by how long both speak at the same moments, so the
//! names given by the owner stay with their voices. Labels of the live feed are
//! drafts: their numbers are not kept, only the names given to them.

use super::types::MeetingLine;
use std::collections::{BTreeMap, BTreeSet};

/// Less common speech than this is a coincidence.
const MIN_COMMON_MS: u64 = 1000;
/// Of the shorter of the two voices, in tenths.
const MIN_COMMON_SHARE: u64 = 3;

pub type Names = BTreeMap<String, String>;

#[derive(Debug, PartialEq, Eq)]
pub struct Settled {
    pub lines: Vec<MeetingLine>,
    pub names: Names,
}

fn number(label: &str) -> Option<u32> {
    label.parse().ok()
}

/// The highest speaker number in use.
pub fn highest<'a>(labels: impl IntoIterator<Item = &'a str>) -> u32 {
    labels.into_iter().filter_map(number).max().unwrap_or(0)
}

/// Numbered speakers in order of appearance.
fn voices(lines: &[MeetingLine]) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    lines
        .iter()
        .map(|l| l.speaker.as_str())
        .filter(|s| number(s).is_some() && seen.insert(*s))
        .collect()
}

/// Which label of `old` each voice of `new` is: one to one, the longest common
/// speech first.
fn matches<'a>(old: &'a [MeetingLine], new: &'a [MeetingLine]) -> BTreeMap<&'a str, &'a str> {
    let numbered = |lines: &'a [MeetingLine]| lines.iter().filter(|l| number(&l.speaker).is_some());
    let mut common: BTreeMap<(&str, &str), u64> = BTreeMap::new();
    let mut new_total: BTreeMap<&str, u64> = BTreeMap::new();
    let mut old_total: BTreeMap<&str, u64> = BTreeMap::new();
    for line in numbered(old) {
        *old_total.entry(&line.speaker).or_default() +=
            u64::from(line.end_ms.saturating_sub(line.start_ms));
    }
    for line in numbered(new) {
        for before in numbered(old) {
            let shared = line
                .end_ms
                .min(before.end_ms)
                .saturating_sub(line.start_ms.max(before.start_ms));
            if shared > 0 {
                *common.entry((&line.speaker, &before.speaker)).or_default() += u64::from(shared);
                *new_total.entry(&line.speaker).or_default() += u64::from(shared);
            }
        }
    }
    let mut pairs: Vec<_> = common.into_iter().collect();
    pairs.sort_by_key(|&(_, ms)| std::cmp::Reverse(ms));
    let mut found = BTreeMap::new();
    let mut taken = BTreeSet::new();
    for ((voice, label), ms) in pairs {
        let shorter = new_total[voice].min(old_total[label]);
        if ms >= MIN_COMMON_MS
            && ms * 10 >= shorter * MIN_COMMON_SHARE
            && !found.contains_key(voice)
            && !taken.contains(label)
        {
            found.insert(voice, label);
            taken.insert(label);
        }
    }
    found
}

/// Puts freshly processed lines in the place of earlier ones.
///
/// - `kept`: earlier lines whose sound is gone; they stay as they are.
/// - `old`: earlier processed lines of the same sound as `new`.
/// - `live`: lines of the live feed of the same sound.
pub fn settle(
    kept: &[MeetingLine],
    old: &[MeetingLine],
    live: &[MeetingLine],
    names: &Names,
    new: &[MeetingLine],
) -> Settled {
    let settled: BTreeSet<&str> = voices(kept).into_iter().chain(voices(old)).collect();
    let drafts: Vec<MeetingLine> = live
        .iter()
        .filter(|l| !settled.contains(l.speaker.as_str()))
        .cloned()
        .collect();
    let draft_labels: BTreeSet<&str> = voices(&drafts).into_iter().collect();
    let mut kept_names: Names = names
        .iter()
        .filter(|(label, _)| !draft_labels.contains(label.as_str()))
        .map(|(label, name)| (label.clone(), name.clone()))
        .collect();

    let known = matches(old, new);
    let guessed = matches(&drafts, new);
    let mut next = highest(
        settled
            .iter()
            .copied()
            .chain(kept_names.keys().map(String::as_str)),
    );
    let mut renumbered: BTreeMap<&str, String> = BTreeMap::new();
    for voice in voices(new) {
        let label = match known.get(voice) {
            Some(label) => (*label).to_string(),
            None => {
                next += 1;
                next.to_string()
            }
        };
        if let Some(name) = guessed.get(voice).and_then(|draft| names.get(*draft)) {
            kept_names
                .entry(label.clone())
                .or_insert_with(|| name.clone());
        }
        renumbered.insert(voice, label);
    }

    let mut lines = kept.to_vec();
    lines.extend(new.iter().map(|line| {
        MeetingLine {
            speaker: renumbered
                .get(line.speaker.as_str())
                .cloned()
                .unwrap_or_else(|| line.speaker.clone()),
            ..line.clone()
        }
    }));
    Settled {
        lines,
        names: kept_names,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(speaker: &str, start: u32, end: u32) -> MeetingLine {
        MeetingLine {
            speaker: speaker.into(),
            start_ms: start * 1000,
            end_ms: end * 1000,
            text: format!("{start}"),
        }
    }

    fn names(pairs: &[(&str, &str)]) -> Names {
        pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    fn speakers(settled: &Settled) -> Vec<&str> {
        settled.lines.iter().map(|l| l.speaker.as_str()).collect()
    }

    #[test]
    fn swapped_numbers_go_back_to_their_voices() {
        let old = [line("me", 0, 4), line("1", 5, 20), line("2", 21, 40)];
        // The same voices the other way round, a little moved, and a third one.
        let new = [
            line("me", 0, 4),
            line("2", 5, 19),
            line("1", 20, 41),
            line("3", 50, 60),
            line("2", 61, 70),
        ];
        let settled = settle(
            &[],
            &old,
            &[],
            &names(&[("1", "Анна"), ("me", "Илья")]),
            &new,
        );
        assert_eq!(speakers(&settled), ["me", "1", "2", "3", "1"]);
        assert_eq!(settled.names, names(&[("1", "Анна"), ("me", "Илья")]));
    }

    #[test]
    fn a_new_voice_never_takes_a_name_that_is_not_its_own() {
        let old = [line("1", 0, 30), line("2", 30, 60)];
        // The voice of "2" is not found again; a new one starts later.
        let new = [line("1", 0, 58), line("2", 100, 130)];
        let settled = settle(
            &[],
            &old,
            &[],
            &names(&[("2", "Анна"), ("5", "Пётр")]),
            &new,
        );
        assert_eq!(speakers(&settled), ["1", "6"]);
        assert!(!settled.names.contains_key("6"));
        // Half a second in common says nothing.
        let short = [MeetingLine {
            end_ms: 100_500,
            ..line("1", 100, 101)
        }];
        let settled = settle(&[], &short, &[], &Names::new(), &[line("1", 100, 130)]);
        assert_eq!(speakers(&settled), ["2"]);
    }

    #[test]
    fn names_given_during_the_recording_survive_the_first_processing() {
        let live = [line("other", 0, 3), line("1", 4, 10), line("3", 11, 30)];
        let new = [line("1", 0, 10), line("2", 11, 30)];
        let settled = settle(&[], &[], &live, &names(&[("3", "Анна")]), &new);
        assert_eq!(speakers(&settled), ["1", "2"]);
        assert_eq!(settled.names, names(&[("2", "Анна")]));
        // Processing once more, now with settled lines, changes nothing.
        let again = settle(&[], &settled.lines, &[], &settled.names, &new);
        assert_eq!(again, settled);
    }

    #[test]
    fn a_resumed_meeting_keeps_old_names_and_takes_new_ones() {
        let old = [line("1", 0, 30), line("2", 30, 60)];
        // The live feed goes on with numbers of its own.
        let live = [line("3", 100, 160), line("4", 160, 190)];
        let given = names(&[("2", "Анна"), ("3", "Не она"), ("4", "Олег")]);
        // "7" is "2" in the first part and speaks as "3" in the second.
        let new = [
            line("1", 0, 30),
            line("7", 30, 60),
            line("7", 100, 160),
            line("9", 160, 190),
        ];
        let settled = settle(&[], &old, &live, &given, &new);
        assert_eq!(speakers(&settled), ["1", "2", "2", "3"]);
        assert_eq!(settled.names, names(&[("2", "Анна"), ("3", "Олег")]));
    }

    #[test]
    fn without_the_old_sound_its_lines_stay_and_new_voices_get_new_numbers() {
        let kept = [line("me", 0, 5), line("1", 6, 60)];
        let live = [line("2", 70, 80)];
        let given = names(&[("1", "Анна"), ("2", "Олег")]);
        let new = [line("1", 70, 80), line("me", 81, 82), line("2", 83, 99)];
        let settled = settle(&kept, &[], &live, &given, &new);
        assert_eq!(speakers(&settled), ["me", "1", "2", "me", "3"]);
        assert_eq!(settled.names, given);
    }
}
