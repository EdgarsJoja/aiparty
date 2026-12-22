//! What the tabs of a workspace share besides messages: a task board and
//! advisory file claims. Pure data and rules; the app adds the notifications.

use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::event::TabId;

// ------------------------------------------------------------------- tasks

/// A tab (or the user, without `tab`), with its name for display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Nobody works on it yet (it may be meant for `owner`).
    Open,
    /// `owner` works on it.
    Claimed,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub details: String,
    pub state: TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Who>,
    pub by: Who,
    /// Tasks that must be done first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<u64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result: String,
    pub updated: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskList {
    /// The last id given out; ids are never reused.
    pub last_id: u64,
    pub tasks: Vec<Task>,
}

impl TaskList {
    pub fn is_empty(&self) -> bool {
        self.last_id == 0
    }

    pub fn get(&self, id: u64) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    fn get_mut(&mut self, id: u64) -> Result<&mut Task, String> {
        self.tasks
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| format!("there is no task #{id}"))
    }

    /// Unfinished tasks `t` waits for.
    pub fn blocked_by(&self, t: &Task) -> Vec<u64> {
        t.after
            .iter()
            .copied()
            .filter(|id| self.get(*id).is_some_and(|d| d.state != TaskState::Done))
            .collect()
    }

    pub fn add(
        &mut self,
        title: &str,
        details: &str,
        after: Vec<u64>,
        owner: Option<Who>,
        by: Who,
    ) -> Result<u64, String> {
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() {
            return Err("the task needs a title".into());
        }
        if let Some(id) = after.iter().find(|id| self.get(**id).is_none()) {
            return Err(format!("there is no task #{id} to wait for"));
        }
        self.last_id += 1;
        self.tasks.push(Task {
            id: self.last_id,
            title,
            details: details.trim().to_string(),
            state: TaskState::Open,
            owner,
            by,
            after,
            result: String::new(),
            updated: crate::model::now_unix(),
        });
        Ok(self.last_id)
    }

    /// Take task `id`, or (None) the next one that is free: first those meant
    /// for this tab, then those meant for nobody.
    pub fn claim(&mut self, id: Option<u64>, who: Who) -> Result<u64, String> {
        let mine = |t: &Task| t.owner.as_ref().is_some_and(|o| o.tab == who.tab);
        let id = match id {
            Some(id) => id,
            None => {
                let free: Vec<&Task> = self
                    .tasks
                    .iter()
                    .filter(|t| t.state == TaskState::Open && self.blocked_by(t).is_empty())
                    .collect();
                free.iter()
                    .find(|t| mine(t))
                    .or_else(|| free.iter().find(|t| t.owner.is_none()))
                    .map(|t| t.id)
                    .ok_or("there is no free task for you (see: aiparty task list)")?
            }
        };
        let t = self.get(id).ok_or_else(|| format!("there is no task #{id}"))?;
        match (&t.owner, t.state) {
            (_, TaskState::Done) => return Err(format!("task #{id} is already done")),
            (Some(_), TaskState::Claimed) if mine(t) => return Ok(id),
            (Some(o), TaskState::Claimed) => return Err(format!("task #{id} is already taken by {}", o.name)),
            (Some(o), TaskState::Open) if !mine(t) => return Err(format!("task #{id} is meant for {}", o.name)),
            _ => {}
        }
        let blocked = self.blocked_by(t);
        if !blocked.is_empty() {
            return Err(format!("task #{id} still waits for {}", ids(&blocked)));
        }
        let t = self.get_mut(id)?;
        t.state = TaskState::Claimed;
        t.owner = Some(who);
        t.updated = crate::model::now_unix();
        Ok(id)
    }

    /// `who`: only its own task (or one nobody has taken); None = the user, any.
    fn check_owner(t: &Task, who: Option<TabId>) -> Result<(), String> {
        match (&t.owner, who) {
            (Some(o), Some(_)) if o.tab != who => Err(format!("task #{} belongs to {}", t.id, o.name)),
            _ => Ok(()),
        }
    }

    /// Finish a task. Returns the tasks that can start now.
    pub fn done(&mut self, id: u64, who: Option<TabId>, result: &str) -> Result<Vec<u64>, String> {
        let blocked = self.get(id).map(|t| self.blocked_by(t)).unwrap_or_default();
        let t = self.get_mut(id)?;
        Self::check_owner(t, who)?;
        if t.state == TaskState::Done {
            return Err(format!("task #{id} is already done"));
        }
        if !blocked.is_empty() && who.is_some() {
            return Err(format!("task #{id} still waits for {}", ids(&blocked)));
        }
        t.state = TaskState::Done;
        t.result = result.trim().to_string();
        t.updated = crate::model::now_unix();
        Ok(self
            .tasks
            .iter()
            .filter(|t| t.state == TaskState::Open && t.after.contains(&id) && self.blocked_by(t).is_empty())
            .map(|t| t.id)
            .collect())
    }

    /// Give a task back, for anyone to take.
    pub fn release(&mut self, id: u64, who: Option<TabId>) -> Result<(), String> {
        let t = self.get_mut(id)?;
        Self::check_owner(t, who)?;
        if t.state == TaskState::Done {
            return Err(format!("task #{id} is already done"));
        }
        t.state = TaskState::Open;
        t.owner = None;
        t.updated = crate::model::now_unix();
        Ok(())
    }

    pub fn remove(&mut self, id: u64, who: Option<TabId>) -> Result<(), String> {
        let t = self.get_mut(id)?;
        Self::check_owner(t, who)?;
        if t.state != TaskState::Done {
            let waiting: Vec<u64> = self
                .tasks
                .iter()
                .filter(|t| t.state != TaskState::Done && t.after.contains(&id))
                .map(|t| t.id)
                .collect();
            if !waiting.is_empty() {
                return Err(format!("{} still waits for task #{id}", ids(&waiting)));
            }
        }
        self.tasks.retain(|t| t.id != id);
        Ok(())
    }

    /// Remove the finished tasks. Returns how many.
    pub fn clear_done(&mut self) -> usize {
        let before = self.tasks.len();
        self.tasks.retain(|t| t.state != TaskState::Done);
        before - self.tasks.len()
    }

    /// A tab was closed: its unfinished tasks are free again.
    pub fn drop_tab(&mut self, tab: TabId) {
        for t in &mut self.tasks {
            if t.state != TaskState::Done && t.owner.as_ref().is_some_and(|o| o.tab == Some(tab)) {
                t.state = TaskState::Open;
                t.owner = None;
            }
        }
    }

    pub fn rename_tab(&mut self, tab: TabId, name: &str) {
        for t in &mut self.tasks {
            for w in t.owner.iter_mut().chain([&mut t.by]) {
                if w.tab == Some(tab) {
                    w.name = name.to_string();
                }
            }
        }
    }

    /// Translate tab ids (they aren't stable across restarts: the saved state
    /// holds tab positions). Unfinished tasks of tabs that are gone are freed.
    pub fn map_tabs(mut self, f: impl Fn(TabId) -> Option<TabId>) -> TaskList {
        for t in &mut self.tasks {
            t.by.tab = t.by.tab.and_then(&f);
            if let Some(o) = &mut t.owner {
                o.tab = o.tab.and_then(&f);
                if o.tab.is_none() && t.state != TaskState::Done {
                    t.owner = None;
                    t.state = TaskState::Open;
                }
            }
        }
        self
    }

    /// "open", "for web", "taken by web", "waits for #1, #2", "done by web".
    pub fn status(&self, t: &Task) -> String {
        let blocked = self.blocked_by(t);
        match (t.state, &t.owner) {
            (TaskState::Done, Some(o)) => format!("done by {}", o.name),
            (TaskState::Done, None) => "done".into(),
            (TaskState::Claimed, Some(o)) => format!("taken by {}", o.name),
            (_, o) => {
                let mut s = match o {
                    Some(o) => format!("for {}", o.name),
                    None => "open".into(),
                };
                if !blocked.is_empty() {
                    s.push_str(&format!(", waits for {}", ids(&blocked)));
                }
                s
            }
        }
    }

    pub fn line(&self, t: &Task) -> String {
        format!("#{} [{}] {}", t.id, self.status(t), t.title)
    }

    /// Everything about a task.
    pub fn full(&self, t: &Task) -> String {
        let mut s = format!("{}\nadded by {}", self.line(t), t.by.name);
        if !t.after.is_empty() {
            s.push_str(&format!("\nafter {}", ids(&t.after)));
        }
        if !t.details.is_empty() {
            s.push_str(&format!("\n\n{}", t.details));
        }
        if !t.result.is_empty() {
            s.push_str(&format!("\n\nResult:\n{}", t.result));
        }
        s
    }
}

pub fn ids(list: &[u64]) -> String {
    list.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", ")
}

/// "3" or "#3".
pub fn parse_id(s: &str) -> Result<u64, String> {
    s.trim()
        .trim_start_matches('#')
        .parse()
        .map_err(|_| format!("'{s}' is not a number"))
}

// ------------------------------------------------------------------ claims

/// "I'm working on these files": a warning for others, not a lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub tab: TabId,
    /// Absolute path, possibly with `*`, `?` and `**`.
    pub path: String,
    /// It covers what is below it too (all but existing plain files).
    pub tree: bool,
    pub reason: String,
    pub created: u64,
}

/// `p` as an absolute path without `.` and `..`, seen from `cwd`.
pub fn absolute(cwd: &Path, p: &str) -> String {
    let mut out = std::path::PathBuf::from("/");
    for c in cwd.join(p).components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out.display().to_string()
}

impl Claim {
    pub fn overlaps(&self, other: &Claim) -> bool {
        let segs = |p: &str| {
            p.split('/')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect::<Vec<_>>()
        };
        let (a, b) = (segs(&self.path), segs(&other.path));
        let deep = |rest: &[String]| rest.iter().all(|s| s == "**");
        intersect(
            &a,
            &b,
            &"**".to_string(),
            |x, y| {
                let (x, y): (Vec<char>, Vec<char>) = (x.chars().collect(), y.chars().collect());
                let stars = |r: &[char]| r.iter().all(|c| *c == '*');
                intersect(
                    &x,
                    &y,
                    &'*',
                    |c, d| c == d || *c == '?' || *d == '?',
                    |r, s| stars(r) && stars(s),
                )
            },
            // One path ends: it reaches the rest of the other if it covers what's below it.
            |ra, rb| {
                if ra.is_empty() {
                    self.tree || deep(rb)
                } else {
                    other.tree || deep(ra)
                }
            },
        )
    }
}

/// Can one string match both patterns? `star` stands for any run of items,
/// `one` compares two items, `end` decides once one pattern is used up.
fn intersect<T: PartialEq>(
    a: &[T],
    b: &[T],
    star: &T,
    one: impl Fn(&T, &T) -> bool,
    end: impl Fn(&[T], &[T]) -> bool,
) -> bool {
    let (n, m) = (a.len(), b.len());
    let mut t = vec![vec![false; m + 1]; n + 1];
    for i in (0..=n).rev() {
        for j in (0..=m).rev() {
            t[i][j] = if i == n || j == m {
                end(&a[i..], &b[j..])
            } else if a[i] == *star || b[j] == *star {
                t[i + 1][j] || t[i][j + 1]
            } else {
                one(&a[i], &b[j]) && t[i + 1][j + 1]
            };
        }
    }
    t[0][0]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who(tab: TabId) -> Who {
        Who {
            tab: Some(tab),
            name: format!("t{tab}"),
        }
    }

    #[test]
    fn tasks_are_claimed_once_and_in_order() {
        let mut l = TaskList::default();
        let a = l.add("schema", "", vec![], None, who(1)).unwrap();
        let b = l.add("client", "", vec![a], None, who(1)).unwrap();
        let c = l.add("review", "", vec![], Some(who(3)), who(1)).unwrap();
        assert!(l.add("x", "", vec![9], None, who(1)).is_err());
        assert!(l.add("  ", "", vec![], None, who(1)).is_err());

        // The next free one; nobody else can take it then.
        assert_eq!(l.claim(None, who(2)), Ok(a));
        assert!(l.claim(Some(a), who(3)).unwrap_err().contains("taken by t2"));
        assert_eq!(l.claim(Some(a), who(2)), Ok(a));
        // b waits for a, c is meant for tab 3.
        assert!(l.claim(Some(b), who(2)).unwrap_err().contains("waits for #1"));
        assert!(l.claim(None, who(2)).is_err());
        assert!(l.claim(Some(c), who(2)).unwrap_err().contains("meant for t3"));
        assert_eq!(l.claim(None, who(3)), Ok(c));

        assert!(l.done(a, Some(3), "").is_err());
        assert!(l.remove(a, Some(2)).unwrap_err().contains("#2"));
        assert_eq!(l.done(a, Some(2), "v2"), Ok(vec![b]));
        assert!(l.done(a, Some(2), "").is_err());
        assert_eq!(l.claim(None, who(2)), Ok(b));

        // Closing the tab frees what it hadn't finished.
        l.drop_tab(2);
        assert_eq!(l.get(b).unwrap().state, TaskState::Open);
        assert_eq!(l.get(a).unwrap().state, TaskState::Done);
        assert_eq!(l.clear_done(), 1);
        // Ids aren't reused; a removed dependency doesn't block.
        assert!(l.blocked_by(l.get(b).unwrap()).is_empty());
        assert_eq!(l.add("new", "", vec![], None, who(1)), Ok(4));
    }

    #[test]
    fn saved_tasks_follow_their_tabs() {
        let mut l = TaskList::default();
        l.add("a", "", vec![], None, who(10)).unwrap();
        l.add("b", "", vec![], None, who(10)).unwrap();
        l.claim(Some(1), who(10)).unwrap();
        l.claim(Some(2), who(11)).unwrap();
        let l = l.map_tabs(|id| (id == 10).then_some(0));
        assert_eq!(l.get(1).unwrap().owner.as_ref().unwrap().tab, Some(0));
        assert_eq!(l.get(2).unwrap().state, TaskState::Open);
        assert!(l.get(2).unwrap().owner.is_none());
    }

    #[test]
    fn claims_overlap() {
        let c = |p: &str, tree| Claim {
            tab: 1,
            path: absolute(Path::new("/r"), p),
            tree,
            reason: String::new(),
            created: 0,
        };
        let hit = |a: &str, b: &str| {
            let r = c(a, true).overlaps(&c(b, true));
            assert_eq!(r, c(b, true).overlaps(&c(a, true)), "{a} {b}");
            r
        };
        assert!(hit("src/ui", "src/ui/mod.rs"));
        assert!(hit("src/ui/**", "src/ui/mod.rs"));
        assert!(hit("src/**/*.rs", "src/ui/m*.rs"));
        assert!(hit("**", "a/b"));
        assert!(hit("./src/../src/a.rs", "/r/src/a.rs"));
        assert!(hit("src/?.rs", "src/a.rs"));
        assert!(!hit("src/ui", "src/uix"));
        assert!(!hit("src/*.rs", "src/*.md"));
        assert!(!hit("src/a.rs", "src/b.rs"));
        assert!(!hit("src/a.rs", "/other/src/a.rs"));
        // A plain file has nothing below it that `**/*.md` could mean.
        let file = c("src/a.rs", false);
        assert!(!file.overlaps(&c("src/**/*.md", true)));
        assert!(!c("src/**/*.md", true).overlaps(&file));
        assert!(file.overlaps(&c("src/**", true)) && c("src", true).overlaps(&file));
        assert!(file.overlaps(&file.clone()));
        assert_eq!(absolute(Path::new("/r/s"), "../../../x/./y"), "/x/y");
    }
}
