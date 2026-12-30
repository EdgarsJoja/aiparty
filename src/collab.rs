//! What the tabs of a workspace share besides messages: a task board and
//! advisory file claims. Pure data and rules; the app adds the notifications.

use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::event::TabId;
use crate::worktree::Work;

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
    /// `owner` handed it in; its reviewers look at it.
    Review,
    Done,
}

/// After this many rounds that asked for changes, the user has to step in.
pub const MAX_ROUNDS: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub pass: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// A review a task needs before it is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    /// The role of the tab that does it.
    pub role: String,
    /// The tab that was asked, or gave the verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<Who>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    /// The changes asked for in the round before.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub before: String,
    /// How often a quiet reviewer was reminded (see `remind_reviewers`).
    #[serde(skip)]
    pub reminded: u8,
}

/// What a verdict led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// So many other reviews are still to come.
    Waiting(usize),
    /// All passed: the task is done, and these can start now.
    Passed(Vec<u64>),
    /// Back to the owner, with everything the reviewers said.
    Changes(String),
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
    /// The reviews it needs. Empty = it is done when its owner says so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviews: Vec<Review>,
    /// A shell command from the user that must succeed before the reviews.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub checks: String,
    #[serde(default, skip_serializing_if = "Checks::is_default")]
    pub check: Checks,
    /// Rounds before the user has to step in (0 = `MAX_ROUNDS`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rounds: u32,
    /// How many rounds asked for changes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failed: u32,
    /// It is done right in a folder without git history, not on a branch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_place: bool,
    /// What was handed in for review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Work>,
    pub updated: u64,
}

/// How far the checks of handed-in work are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Checks {
    #[default]
    NotRun,
    Running,
    Passed,
}

impl Checks {
    fn is_default(&self) -> bool {
        *self == Checks::NotRun
    }
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Task {
    /// Its reviewers and owner don't agree: the user has to decide.
    pub fn is_stuck(&self) -> bool {
        let limit = if self.rounds > 0 { self.rounds } else { MAX_ROUNDS };
        self.state == TaskState::Claimed && self.failed >= limit
    }

    fn is_owner(&self, tab: TabId) -> bool {
        self.owner.as_ref().is_some_and(|o| o.tab == Some(tab))
    }

    /// Its owner alone can't call it done.
    pub fn is_gated(&self) -> bool {
        !self.reviews.is_empty() || !self.checks.is_empty()
    }

    /// Handed in, but the reviewers have to wait for the checks.
    pub fn is_checking(&self) -> bool {
        self.state == TaskState::Review && !self.checks.is_empty() && self.check != Checks::Passed
    }

    pub fn needs_checks(&self) -> bool {
        self.is_checking() && self.check == Checks::NotRun
    }

    pub fn start_checks(&mut self) {
        self.check = Checks::Running;
    }

    /// Nobody works on it any more.
    fn free(&mut self) {
        self.state = TaskState::Open;
        self.owner = None;
        self.failed = 0;
        self.work = None;
        self.check = Checks::NotRun;
        for r in &mut self.reviews {
            *r = Review::new(&r.role);
        }
    }
}

impl Task {
    /// Everything the reviewers said, changes first.
    fn findings(&self) -> String {
        let mut said: Vec<(&Review, &Verdict)> = self
            .reviews
            .iter()
            .filter_map(|r| r.verdict.as_ref().map(|v| (r, v)))
            .filter(|(_, v)| !v.text.is_empty())
            .collect();
        said.sort_by_key(|(_, v)| v.pass);
        said.iter()
            .map(|(r, v)| {
                let what = if v.pass {
                    "passed, with notes"
                } else {
                    "asks for changes"
                };
                format!("{} {what}:\n{}", r.role, v.text)
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

impl Review {
    fn new(role: &str) -> Review {
        Review {
            role: role.to_string(),
            by: None,
            verdict: None,
            before: String::new(),
            reminded: 0,
        }
    }

    /// "passed", "asks for changes" or "waiting", and who.
    fn describe(&self) -> String {
        let what = match &self.verdict {
            Some(v) if v.pass => "passed",
            Some(_) => "asks for changes",
            None if self.by.is_some() => "asked",
            None => "not started",
        };
        match &self.by {
            Some(w) => format!("{what} ({})", w.name),
            None => what.to_string(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskList {
    /// The last id given out; ids are never reused.
    pub last_id: u64,
    pub tasks: Vec<Task>,
}

impl TaskList {
    /// A tab still has a task to work on.
    pub fn has_claimed(&self, tab: TabId) -> bool {
        self.tasks
            .iter()
            .any(|t| t.state == TaskState::Claimed && t.is_owner(tab))
    }

    /// A tab can rest without the user: its task is checked or reviewed, or its own
    /// review is missing, of which aiparty reminds it (see `remind_reviewers`).
    pub fn others_go_on(&self, tab: TabId) -> bool {
        let asked = |r: &Review| r.verdict.is_none() && r.by.as_ref().is_some_and(|w| w.tab == Some(tab));
        let in_review = |t: &Task| {
            // Not if a review waits for the user to open a reviewer.
            let runs = t.is_checking() || t.reviews.iter().all(|r| r.by.is_some());
            t.state == TaskState::Review && (t.is_owner(tab) && runs || t.reviews.iter().any(asked))
        };
        !self.has_claimed(tab) && self.tasks.iter().any(in_review)
    }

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
            reviews: vec![],
            checks: String::new(),
            check: Checks::NotRun,
            rounds: 0,
            failed: 0,
            in_place: false,
            work: None,
            updated: crate::model::now_unix(),
        });
        Ok(self.last_id)
    }

    /// Checks to run before the reviews, and the round limit (0 = the default).
    /// Only for the user's choices: the command runs outside any agent.
    pub fn set_checks(&mut self, id: u64, checks: &str, rounds: u32) {
        if let Ok(t) = self.get_mut(id) {
            t.checks = checks.trim().to_string();
            t.rounds = rounds;
        }
    }

    pub fn set_in_place(&mut self, id: u64) {
        if let Ok(t) = self.get_mut(id) {
            t.in_place = true;
        }
    }

    /// The checks of `commit` ended. None = that's of no interest any more.
    pub fn checked(&mut self, id: u64, commit: &str, result: Result<(), String>) -> Option<Outcome> {
        let t = self.get_mut(id).ok()?;
        if t.state != TaskState::Review
            || t.check != Checks::Running
            || t.work.as_ref().is_none_or(|w| w.commit != commit)
        {
            return None;
        }
        t.updated = crate::model::now_unix();
        match result {
            Ok(()) => {
                t.check = Checks::Passed;
                let reviews = t.reviews.len();
                Some(if reviews == 0 {
                    Outcome::Passed(self.complete(id))
                } else {
                    Outcome::Waiting(reviews)
                })
            }
            Err(e) => {
                t.check = Checks::NotRun;
                t.state = TaskState::Claimed;
                t.failed += 1;
                Some(Outcome::Changes(format!("The checks failed. {e}")))
            }
        }
    }

    /// Say which reviews (by role) a task needs.
    pub fn set_reviews(&mut self, id: u64, roles: &[String]) -> Result<(), String> {
        let t = self.get_mut(id)?;
        match t.state {
            TaskState::Done => return Err(format!("task #{id} is already done")),
            TaskState::Review => return Err(format!("task #{id} is being reviewed")),
            _ => {}
        }
        t.reviews = roles.iter().map(|r| Review::new(r)).collect();
        t.failed = 0;
        t.updated = crate::model::now_unix();
        Ok(())
    }

    /// Take task `id`, or (None) the next one that is free: first those meant
    /// for this tab, then those meant for nobody. `branch`: the tab works on its
    /// own branch, as tasks with reviews need (unless they are done in place).
    pub fn claim(&mut self, id: Option<u64>, who: Who, branch: bool) -> Result<u64, String> {
        let mine = |t: &Task| t.owner.as_ref().is_some_and(|o| o.tab == who.tab);
        let id = match id {
            Some(id) => id,
            None => {
                let free: Vec<&Task> = self
                    .tasks
                    .iter()
                    .filter(|t| t.state == TaskState::Open && self.blocked_by(t).is_empty())
                    .filter(|t| branch || t.in_place || !t.is_gated())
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
            (Some(_), TaskState::Claimed | TaskState::Review) if mine(t) => return Ok(id),
            (Some(o), TaskState::Claimed | TaskState::Review) => {
                return Err(format!("task #{id} is already taken by {}", o.name));
            }
            (Some(o), TaskState::Open) if !mine(t) => return Err(format!("task #{id} is meant for {}", o.name)),
            _ => {}
        }
        let blocked = self.blocked_by(t);
        if !blocked.is_empty() {
            return Err(format!("task #{id} still waits for {}", ids(&blocked)));
        }
        if !branch && !t.in_place && t.is_gated() {
            return Err(format!(
                "task #{id} gets reviewed, so it needs a tab with its own git worktree (the user opens one with \"New branch\" in the new-tab dialog)"
            ));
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

    /// Finish a task, whatever its reviews say. Returns the tasks that can start now.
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
        // The user accepting a task doesn't wipe what its owner said about it.
        if who.is_some() || !result.trim().is_empty() {
            t.result = result.trim().to_string();
        }
        Ok(self.complete(id))
    }

    fn complete(&mut self, id: u64) -> Vec<u64> {
        if let Ok(t) = self.get_mut(id) {
            t.state = TaskState::Done;
            t.updated = crate::model::now_unix();
        }
        self.tasks
            .iter()
            .filter(|t| t.state == TaskState::Open && t.after.contains(&id) && self.blocked_by(t).is_empty())
            .map(|t| t.id)
            .collect()
    }

    /// Whether `who` can hand task `id` in for review now.
    pub fn can_hand_in(&self, id: u64, who: TabId) -> Result<(), String> {
        let t = self.get(id).ok_or_else(|| format!("there is no task #{id}"))?;
        Self::check_owner(t, Some(who))?;
        if t.is_stuck() {
            return Err(format!(
                "task #{id} was sent back {} times; wait for the user to decide",
                t.failed
            ));
        }
        match t.state {
            TaskState::Done => Err(format!("task #{id} is already done")),
            TaskState::Open => Err(format!("first take it with: aiparty task claim {id}")),
            _ => Ok(()),
        }
    }

    /// The owner finished; now the reviewers look at `work`. Verdicts about
    /// earlier work don't count any more.
    pub fn hand_in(&mut self, id: u64, who: TabId, result: &str, work: Work) -> Result<(), String> {
        self.can_hand_in(id, who)?;
        let t = self.get_mut(id)?;
        if t.state == TaskState::Review && t.work.as_ref().is_some_and(|w| w.commit == work.commit) {
            return Err(format!("task #{id} is being reviewed already; wait for the findings"));
        }
        for r in &mut t.reviews {
            if let Some(v) = r.verdict.take() {
                r.before = if v.pass { String::new() } else { v.text };
            }
            r.by = None;
        }
        t.state = TaskState::Review;
        t.check = Checks::NotRun;
        t.result = result.trim().to_string();
        t.work = Some(work);
        t.updated = crate::model::now_unix();
        Ok(())
    }

    /// Whether `who`, with this role, can judge task `id` now.
    pub fn can_judge(&self, id: u64, who: TabId, role: Option<&str>) -> Result<&Review, String> {
        let t = self.get(id).ok_or_else(|| format!("there is no task #{id}"))?;
        if t.state != TaskState::Review {
            return Err(format!("task #{id} is not in review ({})", self.status(t)));
        }
        if t.owner.as_ref().is_some_and(|o| o.tab == Some(who)) {
            return Err("you can't review your own work".into());
        }
        if t.is_checking() {
            return Err(format!(
                "the checks of task #{id} still run; you will be asked after that"
            ));
        }
        let wanted = || t.reviews.iter().map(|r| r.role.as_str()).collect::<Vec<_>>().join(", ");
        let r = t
            .reviews
            .iter()
            .find(|r| Some(r.role.as_str()) == role)
            .ok_or_else(|| {
                format!(
                    "task #{id} needs a review by {}; your role is {}",
                    wanted(),
                    role.unwrap_or("none of them")
                )
            })?;
        match &r.by {
            Some(w) if r.verdict.is_some() && w.tab != Some(who) => {
                Err(format!("{} already did the {} review", w.name, r.role))
            }
            _ => Ok(r),
        }
    }

    /// A reviewer's verdict. Once all are in, the task is done or goes back.
    pub fn judge(&mut self, id: u64, who: Who, role: Option<&str>, pass: bool, text: &str) -> Result<Outcome, String> {
        let tab = who.tab.ok_or("only a tab can review")?;
        let role = self.can_judge(id, tab, role)?.role.clone();
        let text = text.trim();
        if !pass && text.is_empty() {
            return Err("say what has to change".into());
        }
        let t = self.get_mut(id)?;
        for r in t.reviews.iter_mut().filter(|r| r.role == role) {
            r.by = Some(who.clone());
            r.verdict = Some(Verdict {
                pass,
                text: text.to_string(),
            });
        }
        t.updated = crate::model::now_unix();
        let missing = t.reviews.iter().filter(|r| r.verdict.is_none()).count();
        if missing > 0 {
            return Ok(Outcome::Waiting(missing));
        }
        if t.reviews.iter().all(|r| r.verdict.as_ref().is_some_and(|v| v.pass)) {
            return Ok(Outcome::Passed(self.complete(id)));
        }
        t.state = TaskState::Claimed;
        t.failed += 1;
        Ok(Outcome::Changes(t.findings()))
    }

    /// The user lets a stuck task go on.
    pub fn allow_rounds(&mut self, id: u64) -> Result<(), String> {
        let t = self.get_mut(id)?;
        if !t.is_stuck() {
            return Err(format!("task #{id} isn't stuck"));
        }
        t.failed = 0;
        Ok(())
    }

    /// A tab no longer does the reviews it was asked for (unless `role` is
    /// still the one they need): someone else can.
    pub fn drop_reviewer(&mut self, tab: TabId, role: Option<&str>) {
        for r in self.tasks.iter_mut().flat_map(|t| &mut t.reviews) {
            if r.verdict.is_none() && Some(r.role.as_str()) != role && r.by.as_ref().is_some_and(|w| w.tab == Some(tab))
            {
                r.by = None;
            }
        }
    }

    /// Give a task back, for anyone to take. The failed rounds still count,
    /// unless the user does it.
    pub fn release(&mut self, id: u64, who: Option<TabId>) -> Result<(), String> {
        let t = self.get_mut(id)?;
        Self::check_owner(t, who)?;
        if t.state == TaskState::Done {
            return Err(format!("task #{id} is already done"));
        }
        if who.is_some() && t.is_stuck() {
            return Err(format!(
                "task #{id} was sent back {} times; wait for the user to decide",
                t.failed
            ));
        }
        let failed = if who.is_some() { t.failed } else { 0 };
        t.free();
        t.failed = failed;
        t.updated = crate::model::now_unix();
        Ok(())
    }

    pub fn remove(&mut self, id: u64, who: Option<TabId>) -> Result<(), String> {
        let t = self.get_mut(id)?;
        Self::check_owner(t, who)?;
        if who.is_some() && t.by.tab != who && t.is_gated() {
            return Err(format!(
                "task #{id} gets reviewed; only {} or the user can delete it",
                t.by.name
            ));
        }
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
                t.free();
            }
        }
        self.drop_reviewer(tab, None);
    }

    pub fn rename_tab(&mut self, tab: TabId, name: &str) {
        for t in &mut self.tasks {
            let reviewers = t.reviews.iter_mut().filter_map(|r| r.by.as_mut());
            for w in t.owner.iter_mut().chain([&mut t.by]).chain(reviewers) {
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
                    t.free();
                }
            }
            for r in &mut t.reviews {
                if let Some(w) = &mut r.by {
                    w.tab = w.tab.and_then(&f);
                }
            }
        }
        self
    }

    /// After a restart, messages that weren't delivered are gone: ask again.
    /// Checks that ran are gone too.
    pub fn forget_asked(&mut self) {
        for t in &mut self.tasks {
            if t.check == Checks::Running {
                t.check = Checks::NotRun;
            }
            for r in t.reviews.iter_mut().filter(|r| r.verdict.is_none()) {
                r.by = None;
            }
        }
    }

    /// "open", "for web", "taken by web", "waits for #1, #2", "done by web".
    pub fn status(&self, t: &Task) -> String {
        let blocked = self.blocked_by(t);
        match (t.state, &t.owner) {
            (TaskState::Done, Some(o)) => format!("done by {}", o.name),
            (TaskState::Done, None) => "done".into(),
            (TaskState::Review, _) if t.is_checking() => "in review, checks run".into(),
            (TaskState::Review, _) => {
                let given = t.reviews.iter().filter(|r| r.verdict.is_some()).count();
                format!("in review, {given} of {} in", t.reviews.len())
            }
            (_, Some(o)) if t.is_stuck() => format!("{} and its reviewers need you", o.name),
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
        if !t.checks.is_empty() {
            let how = match t.check {
                Checks::NotRun => "not run yet",
                Checks::Running => "running",
                Checks::Passed => "passed",
            };
            s.push_str(&format!("\nchecks `{}`: {how}", t.checks));
        }
        for r in &t.reviews {
            s.push_str(&format!("\nreview by {}: {}", r.role, r.describe()));
        }
        if t.failed > 0 {
            s.push_str(&format!("\nsent back {} time(s)", t.failed));
        }
        if !t.details.is_empty() {
            s.push_str(&format!("\n\n{}", t.details));
        }
        if !t.result.is_empty() {
            s.push_str(&format!("\n\nResult:\n{}", t.result));
        }
        let findings = t.findings();
        if !findings.is_empty() {
            s.push_str(&format!("\n\nReviews:\n{findings}"));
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
        assert_eq!(l.claim(None, who(2), true), Ok(a));
        assert!(l.claim(Some(a), who(3), true).unwrap_err().contains("taken by t2"));
        assert_eq!(l.claim(Some(a), who(2), true), Ok(a));
        // b waits for a, c is meant for tab 3.
        assert!(l.claim(Some(b), who(2), true).unwrap_err().contains("waits for #1"));
        assert!(l.claim(None, who(2), true).is_err());
        assert!(l.claim(Some(c), who(2), true).unwrap_err().contains("meant for t3"));
        assert_eq!(l.claim(None, who(3), true), Ok(c));

        assert!(l.done(a, Some(3), "").is_err());
        assert!(l.remove(a, Some(2)).unwrap_err().contains("#2"));
        assert_eq!(l.done(a, Some(2), "v2"), Ok(vec![b]));
        assert!(l.done(a, Some(2), "").is_err());
        assert_eq!(l.claim(None, who(2), true), Ok(b));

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
        l.claim(Some(1), who(10), true).unwrap();
        l.claim(Some(2), who(11), true).unwrap();
        let l = l.map_tabs(|id| (id == 10).then_some(0));
        assert_eq!(l.get(1).unwrap().owner.as_ref().unwrap().tab, Some(0));
        assert_eq!(l.get(2).unwrap().state, TaskState::Open);
        assert!(l.get(2).unwrap().owner.is_none());
    }

    fn work(commit: &str) -> Work {
        Work {
            worktree: Some(crate::worktree::Worktree {
                repo: "/r".into(),
                path: "/wt".into(),
                branch: "x".into(),
                base: "0".into(),
                new_branch: true,
            }),
            folder: None,
            base: "0".into(),
            commit: commit.into(),
        }
    }

    #[test]
    fn reviews_decide_when_a_task_is_done() {
        let mut l = TaskList::default();
        l.add("a", "", vec![], None, who(1)).unwrap();
        l.add("b", "", vec![1], None, who(1)).unwrap();
        l.set_reviews(1, &["quality".into(), "security".into()]).unwrap();
        let (q, s) = (Some("quality"), Some("security"));

        // It needs a branch, and nothing to review means nothing to judge.
        assert!(l.claim(None, who(2), false).is_err());
        assert!(l.claim(Some(1), who(2), false).unwrap_err().contains("worktree"));
        assert!(l.hand_in(1, 2, "", work("1")).unwrap_err().contains("task claim 1"));
        l.claim(None, who(2), true).unwrap();
        assert!(l.judge(1, who(3), q, true, "").is_err());
        assert!(l.hand_in(1, 3, "", work("1")).is_err());
        assert!(l.remove(1, Some(2)).is_err());

        l.hand_in(1, 2, "did it", work("1")).unwrap();
        assert!(l.hand_in(1, 2, "", work("1")).unwrap_err().contains("already"));
        assert!(l.set_reviews(1, &[]).is_err());
        assert!(l.judge(1, who(2), q, true, "").unwrap_err().contains("own work"));
        assert!(l.judge(1, who(3), None, true, "").is_err());
        assert!(l.judge(1, who(3), Some("docs"), true, "").is_err());
        assert!(l.judge(1, who(3), q, false, " ").is_err());
        assert_eq!(l.judge(1, who(3), q, true, "nit"), Ok(Outcome::Waiting(1)));
        assert!(l.judge(1, who(5), q, true, "").unwrap_err().contains("already did"));
        // One objection sends it back, with what everyone said.
        let Ok(Outcome::Changes(text)) = l.judge(1, who(4), s, false, "hole") else {
            panic!()
        };
        assert!(text.find("hole") < text.find("nit"), "{text}");
        assert_eq!(l.get(1).unwrap().state, TaskState::Claimed);

        // New work starts over; handing in again mid-review does too.
        l.hand_in(1, 2, "", work("2")).unwrap();
        assert_eq!(l.can_judge(1, 4, s).unwrap().before, "hole");
        l.judge(1, who(3), q, true, "").unwrap();
        l.hand_in(1, 2, "", work("3")).unwrap();
        assert_eq!(l.judge(1, who(4), s, true, ""), Ok(Outcome::Waiting(1)));
        assert_eq!(l.judge(1, who(3), q, true, ""), Ok(Outcome::Passed(vec![2])));
        assert_eq!(l.get(1).unwrap().state, TaskState::Done);
    }

    #[test]
    fn checks_come_before_reviews() {
        let mut l = TaskList::default();
        l.add("a", "", vec![], None, who(1)).unwrap();
        l.set_reviews(1, &["quality".into()]).unwrap();
        l.set_checks(1, "make test", 2);
        l.claim(None, who(2), true).unwrap();
        l.hand_in(1, 2, "", work("1")).unwrap();
        assert!(l.get(1).unwrap().needs_checks());
        l.tasks[0].start_checks();
        assert!(!l.get(1).unwrap().needs_checks());
        let judge = |l: &mut TaskList| l.judge(1, who(3), Some("quality"), true, "");
        assert!(judge(&mut l).unwrap_err().contains("checks"));
        assert_eq!(l.checked(1, "0", Ok(())), None);
        assert!(matches!(l.checked(1, "1", Err("boom".into())), Some(Outcome::Changes(t)) if t.contains("boom")));

        // Checks a restart interrupted run again.
        l.hand_in(1, 2, "", work("2")).unwrap();
        l.tasks[0].start_checks();
        l.forget_asked();
        assert!(l.get(1).unwrap().needs_checks());
        l.tasks[0].start_checks();
        assert_eq!(l.checked(1, "2", Ok(())), Some(Outcome::Waiting(1)));
        assert_eq!(judge(&mut l), Ok(Outcome::Passed(vec![])));

        // Checks alone are enough of a gate; the limit is the workflow's.
        l.add("b", "", vec![], None, who(1)).unwrap();
        l.set_checks(2, "make test", 1);
        assert!(l.claim(Some(2), who(2), false).is_err());
        l.claim(Some(2), who(2), true).unwrap();
        l.hand_in(2, 2, "", work("3")).unwrap();
        l.tasks[1].start_checks();
        l.checked(2, "3", Err("no".into())).unwrap();
        assert!(l.get(2).unwrap().is_stuck());
        l.allow_rounds(2).unwrap();
        l.hand_in(2, 2, "", work("4")).unwrap();
        l.tasks[1].start_checks();
        assert_eq!(l.checked(2, "4", Ok(())), Some(Outcome::Passed(vec![])));
    }

    #[test]
    fn endless_reviews_need_the_user() {
        let mut l = TaskList::default();
        l.add("a", "", vec![], None, who(1)).unwrap();
        l.set_reviews(1, &["quality".into()]).unwrap();
        l.claim(None, who(2), true).unwrap();
        for i in 0..MAX_ROUNDS {
            // Giving it back and taking it again doesn't start over.
            l.release(1, Some(2)).unwrap();
            l.claim(None, who(2), true).unwrap();
            l.hand_in(1, 2, "mine", work(&i.to_string())).unwrap();
            l.judge(1, who(3), Some("quality"), false, "no").unwrap();
        }
        assert!(l.get(1).unwrap().is_stuck());
        assert!(l.release(1, Some(2)).unwrap_err().contains("the user"));
        let mut freed = l.clone();
        freed.release(1, None).unwrap();
        assert_eq!(freed.get(1).unwrap().failed, 0);
        assert!(l.hand_in(1, 2, "", work("9")).unwrap_err().contains("the user"));
        l.allow_rounds(1).unwrap();
        l.hand_in(1, 2, "mine", work("9")).unwrap();

        // Whoever was asked can go away; the owner going away starts over.
        l.tasks[0].reviews[0].by = Some(who(3));
        l.drop_reviewer(3, Some("quality"));
        assert!(l.tasks[0].reviews[0].by.is_some());
        l.drop_tab(3);
        assert!(l.tasks[0].reviews[0].by.is_none());
        let mut other = l.clone();
        other.drop_tab(2);
        let t = other.get(1).unwrap();
        assert!(t.state == TaskState::Open && t.work.is_none() && t.reviews.len() == 1);
        // The user can accept it anyway.
        l.done(1, None, "").unwrap();
        assert_eq!(l.get(1).unwrap().result, "mine");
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
