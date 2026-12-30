//! Categories of meetings. The app keeps them and shares them with the
//! cabinet: the later change of a category wins. A deleted one stays in the
//! list as deleted, so that it does not come back from the other side.

use super::files;
use super::ids;
use super::types::MeetingCategory;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

/// Limits of the cabinet; one bad item makes it refuse the whole list.
pub const MAX_NAME: usize = 60;
const MAX_ITEMS: usize = 500;

/// One category as it is stored and sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    /// RFC 3339 in UTC with milliseconds: the cabinet keeps no more, and a
    /// finer time would look like a newer change forever.
    pub changed_at: String,
    pub deleted: bool,
    /// Of the team and not personal. All were before there were sections.
    #[serde(default = "of_team")]
    pub team: bool,
}

fn of_team() -> bool {
    true
}

/// One category as the cabinet answers; an older one does not send `team`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Received {
    pub id: String,
    pub name: String,
    pub changed_at: String,
    pub deleted: bool,
    #[serde(default)]
    pub team: Option<bool>,
}

/// Where a meeting is: its category, if it is shown in one, and whether it is
/// in the section of the team.
pub type Place = (Option<String>, bool);

impl Category {
    fn time(&self) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(&self.changed_at)
            .map(|t| t.with_timezone(&Utc))
            .unwrap_or(DateTime::UNIX_EPOCH)
    }

    fn is_called(&self, name: &str) -> bool {
        !self.deleted && self.name.to_lowercase() == name.to_lowercase()
    }
}

fn stamp(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Length as the cabinet (JavaScript) counts it.
fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

#[derive(Debug, PartialEq, Eq)]
pub enum CategoryError {
    NotFound,
    BadName,
    TooMany,
    Failed(String),
}

pub struct Categories {
    path: PathBuf,
    items: Mutex<Vec<Category>>,
}

/// Meetings of one category that belong to another one now: (from, to).
pub type Moved = Vec<(String, String)>;

impl Categories {
    pub fn open(path: PathBuf) -> Self {
        Self {
            items: Mutex::new(files::load_json(&path).unwrap_or_default()),
            path,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Category>> {
        self.items.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes the list, or leaves it as it was when it can't be saved.
    fn change<T>(
        &self,
        change: impl FnOnce(&mut Vec<Category>) -> Result<T, CategoryError>,
    ) -> Result<T, CategoryError> {
        let mut items = self.lock();
        let mut fresh = items.clone();
        let result = change(&mut fresh)?;
        if fresh != *items {
            files::save_json(&self.path, &fresh)
                .map_err(|e| CategoryError::Failed(e.to_string()))?;
            *items = fresh;
        }
        Ok(result)
    }

    pub fn list(&self) -> Vec<MeetingCategory> {
        let mut list: Vec<MeetingCategory> = self
            .lock()
            .iter()
            .filter(|c| !c.deleted)
            .map(|c| MeetingCategory {
                id: c.id.clone(),
                name: c.name.clone(),
                team: c.team,
            })
            .collect();
        list.sort_by_key(|c| c.name.to_lowercase());
        list
    }

    /// The id if there is such a category and it is not deleted.
    pub fn existing(&self, id: Option<&str>) -> Option<String> {
        let id = id?;
        self.lock()
            .iter()
            .find(|c| c.id == id && !c.deleted)
            .map(|c| c.id.clone())
    }

    /// The name if there is such a category and it is not deleted.
    pub fn name(&self, id: Option<&str>) -> Option<String> {
        let id = id?;
        self.lock()
            .iter()
            .find(|c| c.id == id && !c.deleted)
            .map(|c| c.name.clone())
    }

    /// The place of a meeting with this category and section of its own. A
    /// deleted category is not shown but still says which section it was in.
    pub fn place(&self, category_id: Option<&str>, team: bool) -> Place {
        let items = self.lock();
        match category_id.and_then(|id| items.iter().find(|c| c.id == id)) {
            Some(c) => ((!c.deleted).then(|| c.id.clone()), c.team),
            None => (None, team),
        }
    }

    /// Adds a category, or returns the one that has this name already. Names
    /// are unique over both sections.
    pub fn add(
        &self,
        name: &str,
        team: bool,
        now: DateTime<Utc>,
    ) -> Result<MeetingCategory, CategoryError> {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() || length(&name) > MAX_NAME {
            return Err(CategoryError::BadName);
        }
        self.change(|items| {
            if let Some(same) = items.iter().find(|c| c.is_called(&name)) {
                return Ok(MeetingCategory {
                    id: same.id.clone(),
                    name: same.name.clone(),
                    team: same.team,
                });
            }
            if items.iter().filter(|c| !c.deleted).count() >= MAX_ITEMS {
                return Err(CategoryError::TooMany);
            }
            let id = ids::uuid().map_err(CategoryError::Failed)?;
            items.push(Category {
                id: id.clone(),
                name: name.clone(),
                changed_at: stamp(now),
                deleted: false,
                team,
            });
            Ok(MeetingCategory { id, name, team })
        })
    }

    /// Deletes a category or takes it back. A name that is in use again
    /// meanwhile is not doubled: the meetings move there.
    pub fn set_deleted(
        &self,
        id: &str,
        deleted: bool,
        now: DateTime<Utc>,
    ) -> Result<Moved, CategoryError> {
        self.change(|items| {
            let at = items
                .iter()
                .position(|c| c.id == id)
                .ok_or(CategoryError::NotFound)?;
            if items[at].deleted == deleted {
                return Ok(Vec::new());
            }
            if !deleted {
                let name = items[at].name.clone();
                if let Some(same) = items.iter().find(|c| c.is_called(&name)) {
                    return Ok(vec![(id.to_string(), same.id.clone())]);
                }
            }
            // Later than the change it undoes, whatever the clock says.
            let earliest = items[at].time() + TimeDelta::milliseconds(1);
            items[at].changed_at = stamp(now.max(earliest));
            items[at].deleted = deleted;
            Ok(Vec::new())
        })
    }

    /// What to send: every category, and of the deleted ones the latest.
    pub fn outgoing(&self) -> Vec<Category> {
        let mut items = self.lock().clone();
        items.sort_by_key(|c| (c.deleted, std::cmp::Reverse(c.time())));
        items.truncate(MAX_ITEMS);
        items
    }

    /// Takes the answer of the cabinet to `sent`. Changes made here since stay.
    pub fn merge(&self, sent: &[Category], answer: Vec<Received>) -> Result<Moved, CategoryError> {
        self.change(|items| {
            let sent: BTreeMap<&str, &Category> = sent.iter().map(|c| (c.id.as_str(), c)).collect();
            let mut merged: Vec<Category> = answer
                .into_iter()
                .filter(|c| ids::is_uuid(&c.id) && !c.name.trim().is_empty())
                .map(|c| {
                    let known = || {
                        // By name: ours may have been joined to this one, and
                        // what was personal must not become the team's.
                        items
                            .iter()
                            .find(|i| i.id == c.id)
                            .or_else(|| items.iter().find(|i| i.is_called(&c.name)))
                            .map(|i| i.team)
                    };
                    let team = c.team.or_else(known).unwrap_or_else(of_team);
                    let mut c = Category {
                        id: c.id,
                        name: c.name,
                        changed_at: c.changed_at,
                        deleted: c.deleted,
                        team,
                    };
                    c.changed_at = stamp(c.time());
                    c
                })
                .collect();
            let mut moved = Moved::new();
            for item in items.iter() {
                let unchanged = sent.get(item.id.as_str()).is_some_and(|s| *s == item);
                let place = merged.iter().position(|c| c.id == item.id);
                match place {
                    Some(at) if !unchanged && item.time() > merged[at].time() => {
                        merged[at] = item.clone();
                    }
                    Some(_) => {}
                    // The cabinet joined it to another one of the same name.
                    None if unchanged && !item.deleted => {
                        match merged.iter().find(|c| c.is_called(&item.name)) {
                            Some(same) => moved.push((item.id.clone(), same.id.clone())),
                            None => merged.push(item.clone()),
                        }
                    }
                    None if unchanged => {}
                    None => merged.push(item.clone()),
                }
            }
            *items = merged;
            Ok(moved)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + secs, 123_456_789).unwrap()
    }

    fn open() -> (tempfile::TempDir, Categories) {
        let dir = tempfile::tempdir().unwrap();
        let categories = Categories::open(dir.path().join("categories.json"));
        (dir, categories)
    }

    fn names(categories: &Categories) -> Vec<String> {
        categories.list().into_iter().map(|c| c.name).collect()
    }

    fn remote(name: &str, secs: i64, deleted: bool) -> Received {
        Received {
            id: ids::uuid().unwrap(),
            name: name.into(),
            changed_at: stamp(time(secs)),
            deleted,
            team: None,
        }
    }

    /// An answer of the present cabinet.
    fn echo(sent: &[Category]) -> Vec<Received> {
        sent.iter()
            .map(|c| Received {
                id: c.id.clone(),
                name: c.name.clone(),
                changed_at: c.changed_at.clone(),
                deleted: c.deleted,
                team: Some(c.team),
            })
            .collect()
    }

    #[test]
    fn categories_are_kept_and_names_are_not_doubled() {
        let (dir, categories) = open();
        let a = categories.add("  Сайт  и блог ", true, time(0)).unwrap();
        assert_eq!(a.name, "Сайт и блог");
        assert_eq!(categories.add("сайт И блог", true, time(1)).unwrap(), a);
        assert_eq!(
            categories.add(" ", true, time(1)),
            Err(CategoryError::BadName)
        );
        assert_eq!(
            categories.add(&"щ".repeat(61), true, time(1)),
            Err(CategoryError::BadName)
        );
        let sent = categories.outgoing();
        assert!(sent[0].changed_at.ends_with(".123Z"), "{sent:?}");

        categories.set_deleted(&a.id, true, time(-50)).unwrap();
        assert!(names(&categories).is_empty());
        assert_eq!(categories.existing(Some(&a.id)), None);
        // Newer than the creation although the clock went back.
        assert!(categories.outgoing()[0].time() > sent[0].time());
        let categories = Categories::open(dir.path().join("categories.json"));
        categories.set_deleted(&a.id, false, time(2)).unwrap();
        assert_eq!(categories.existing(Some(&a.id)), Some(a.id));
        assert_eq!(
            categories.set_deleted("x", true, time(3)),
            Err(CategoryError::NotFound)
        );
    }

    #[test]
    fn a_restored_category_joins_the_one_that_took_its_name() {
        let (_dir, categories) = open();
        let a = categories.add("Сайт", true, time(0)).unwrap();
        categories.set_deleted(&a.id, true, time(1)).unwrap();
        let b = categories.add("Сайт", true, time(2)).unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!(
            categories.set_deleted(&a.id, false, time(3)).unwrap(),
            [(a.id, b.id)]
        );
        assert_eq!(names(&categories), ["Сайт"]);
    }

    #[test]
    fn the_answer_of_the_cabinet_replaces_what_was_sent() {
        let (_dir, categories) = open();
        let lost = categories.add("Сайт", true, time(0)).unwrap();
        let gone = categories.add("Найм", true, time(0)).unwrap();
        let sent = categories.outgoing();
        let site = remote("сайт", 5, false);
        let mut deleted = echo(&sent).into_iter().find(|c| c.id == gone.id).unwrap();
        deleted.deleted = true;
        deleted.changed_at = stamp(time(9));
        let old = remote("Сайт", 1, true);
        let answer = vec![site.clone(), deleted, old, remote("Продажи", 3, false)];
        let moved = categories.merge(&sent, answer.clone()).unwrap();
        assert_eq!(moved, [(lost.id, site.id)]);
        assert_eq!(names(&categories), ["Продажи", "сайт"]);
        // Settled: the same exchange again changes nothing.
        let sent = categories.outgoing();
        assert_eq!(sent.len(), 4);
        assert!(categories.merge(&sent, answer).unwrap().is_empty());
        let mut again = categories.outgoing();
        again.sort_by(|a, b| a.id.cmp(&b.id));
        let mut before = sent;
        before.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(again, before);
    }

    #[test]
    fn changes_made_during_the_exchange_stay() {
        let (_dir, categories) = open();
        let a = categories.add("Сайт", true, time(0)).unwrap();
        let sent = categories.outgoing();
        categories.set_deleted(&a.id, true, time(5)).unwrap();
        categories.add("Новая", true, time(6)).unwrap();
        assert!(categories.merge(&sent, echo(&sent)).unwrap().is_empty());
        assert_eq!(names(&categories), ["Новая"]);
        assert_eq!(categories.outgoing().len(), 2);
    }

    #[test]
    fn no_more_than_the_cabinet_takes_is_sent() {
        let (_dir, categories) = open();
        let answer: Vec<Received> = (0..600)
            .map(|i| remote(&format!("n{i}"), i, i % 3 == 0))
            .collect();
        categories.merge(&[], answer).unwrap();
        let sent = categories.outgoing();
        assert_eq!(sent.len(), MAX_ITEMS);
        assert_eq!(sent.iter().filter(|c| !c.deleted).count(), 400);
    }

    #[test]
    fn a_list_from_before_the_sections_belongs_to_the_team() {
        let (dir, categories) = open();
        let id = ids::uuid().unwrap();
        let old = serde_json::json!([{
            "id": id, "name": "Сайт", "changed_at": "2026-12-30T10:00:00.120Z", "deleted": false
        }]);
        files::save_json(&dir.path().join("categories.json"), &old).unwrap();
        drop(categories);
        let categories = Categories::open(dir.path().join("categories.json"));
        assert!(categories.list()[0].team);
        // Not a change that would win over the cabinet.
        assert_eq!(
            categories.outgoing()[0].changed_at,
            "2026-12-30T10:00:00.120Z"
        );
        // Names are unique over both sections.
        let same = categories.add("САЙТ", false, time(0)).unwrap();
        assert_eq!((same.id, same.team), (id, true));
        assert!(!categories.add("Дом", false, time(0)).unwrap().team);
        let sent = serde_json::to_value(categories.outgoing()).unwrap();
        let teams: Vec<_> = sent
            .as_array()
            .unwrap()
            .iter()
            .map(|c| &c["team"])
            .collect();
        assert_eq!(teams.len(), 2);
        assert!(teams.iter().all(|t| t.is_boolean()));
    }

    #[test]
    fn the_category_decides_where_a_meeting_is() {
        let (_dir, categories) = open();
        let site = categories.add("Сайт", true, time(0)).unwrap().id;
        let home = categories.add("Дом", false, time(0)).unwrap().id;
        let place = |id: Option<&str>, team| categories.place(id, team);
        assert_eq!(place(Some(&site), false), (Some(site.clone()), true));
        assert_eq!(place(Some(&home), true), (Some(home.clone()), false));
        assert_eq!(place(None, true), (None, true));
        assert_eq!(place(None, false), (None, false));
        assert_eq!(place(Some("unknown"), true), (None, true));
        categories.set_deleted(&site, true, time(1)).unwrap();
        assert_eq!(place(Some(&site), false), (None, true));
    }

    #[test]
    fn an_older_cabinet_does_not_move_anything_to_the_team() {
        let (_dir, categories) = open();
        let home = categories.add("Дом", false, time(0)).unwrap();
        let lost = categories.add("Врачи", false, time(0)).unwrap();
        let sent = categories.outgoing();
        let mut answer: Vec<Received> = echo(&sent)
            .into_iter()
            .filter(|c| c.id != lost.id)
            .map(|c| Received { team: None, ..c })
            .collect();
        // Joined by name to one of the cabinet, and one nobody here knows.
        let doctors = remote("врачи", 5, false);
        let sales = remote("Продажи", 5, false);
        answer.extend([doctors.clone(), sales.clone()]);
        let moved = categories.merge(&sent, answer).unwrap();
        assert_eq!(moved, [(lost.id, doctors.id.clone())]);
        let team = |id: &str| categories.place(Some(id), true).1;
        assert!(!team(&home.id) && !team(&doctors.id) && team(&sales.id));

        // The present cabinet says it, also when it joins two of one name.
        let sent = categories.outgoing();
        let own = Received {
            team: Some(true),
            ..remote("ДОМ", 9, false)
        };
        let answer = vec![own.clone()];
        let moved = categories.merge(&sent, answer).unwrap();
        assert!(moved.contains(&(home.id, own.id.clone())));
        assert!(categories.place(Some(&own.id), false).1);
    }
}
