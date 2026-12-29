//! Starting a workflow (its worktrees, tabs and tasks), and running the
//! user's checks on work that was handed in.

use super::collab::clean_role;
use super::*;
use crate::collab::{TaskState, Who};
use crate::workflow::{AUTHOR, REVIEWER, Workflow};
use crate::worktree::{self, Worktree};

/// What the user chose in the Start workflow dialog.
#[derive(Debug, Clone)]
pub struct WorkflowRun {
    /// The workspace's name.
    pub workspace: String,
    pub workflow: Workflow,
    pub task: String,
    pub branch: String,
    /// The user typed the branch, so an existing one is meant.
    pub branch_given: bool,
    pub author: String,
    pub reviewer: String,
    pub checks: String,
    /// Where the repository is.
    pub dir: PathBuf,
    /// Work in `dir` itself: it has no git history to branch from.
    pub in_place: bool,
    /// The tab that was shown; switch to the new one only if it still is.
    pub shown: Option<TabId>,
}

/// A long task as a title for the board.
fn short(task: &str) -> String {
    const MAX: usize = 80;
    let line = task.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX {
        return line;
    }
    format!("{}…", line.chars().take(MAX - 1).collect::<String>().trim_end())
}

impl App {
    /// Agents that can take part: profiles that read messages.
    pub fn agent_profiles(&self) -> Vec<String> {
        let agents = self.cfg.profiles.iter().filter(|p| p.message_header());
        agents.map(|p| p.name.clone()).collect()
    }

    fn agent_for<'a>(run: &'a WorkflowRun, agent: &'a str) -> &'a str {
        match agent {
            AUTHOR => &run.author,
            REVIEWER => &run.reviewer,
            other => other,
        }
    }

    /// Check what can be checked at once, then make the worktrees; the tabs
    /// open when they are there.
    pub fn start_workflow(&mut self, run: WorkflowRun) -> Result<(), String> {
        if !self.cfg.messaging.enabled {
            return Err("tabs can't talk to each other; turn it on in Settings → Messaging".into());
        }
        run.workflow.check()?;
        let steps = &run.workflow.steps;
        for agent in steps.iter().flat_map(|s| s.agents()).chain([REVIEWER]) {
            let name = Self::agent_for(&run, agent);
            if !self.cfg.profile(name).is_some_and(|p| p.message_header()) {
                return Err(format!("there is no agent profile '{name}'"));
            }
        }
        let copies = steps[run.workflow.writer()?].agents().len();
        if run.in_place {
            if copies > 1 {
                return Err(format!(
                    "{} needs a git repository with a commit, to give each agent its own copy",
                    run.workflow.name
                ));
            }
            self.on_workflow_ready(run, Ok(vec![]));
            return Ok(());
        }
        let under = crate::config::data_dir()
            .map(|d| d.join("worktrees"))
            .ok_or("there is no data folder for the worktree")?;
        self.notifier.toast(
            &format!("Starting {}…", run.workflow.name),
            &format!("branch {}", run.branch),
            Level::Info,
        );
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = worktree::create_all(&run.dir, &run.branch, run.branch_given, copies, &under);
            let _ = tx.send(AppEvent::WorkflowReady(Box::new(run), result));
        });
        Ok(())
    }

    pub(super) fn on_workflow_ready(&mut self, run: WorkflowRun, result: Result<Vec<(Worktree, PathBuf)>, String>) {
        self.dirty = true;
        let made = match result {
            Ok(m) => m,
            Err(e) => {
                let title = format!("{} was not started", run.workflow.name);
                return self.notifier.toast(&title, &e, Level::Error);
            }
        };
        let found = self.workspaces.iter().position(|w| w.name == run.workspace);
        let wi = found.unwrap_or(self.active_ws);
        // The tabs, in the order they get to work, then those that only review.
        // Without a worktree of their own they work in the author's, if there is one.
        let shared = match made.as_slice() {
            [(wt, cwd)] => (cwd.clone(), Some(wt.path.clone())),
            // The folder also tells which tabs belong together.
            _ => (run.dir.clone(), run.in_place.then(|| run.dir.clone())),
        };
        let writer = run.workflow.writer().unwrap_or(0);
        let mut own = made.into_iter();
        let mut tabs: Vec<Vec<TabId>> = vec![];
        for (i, step) in run.workflow.steps.iter().enumerate() {
            let mut ids = vec![];
            for agent in step.agents() {
                let profile = Self::agent_for(&run, agent).to_string();
                let own = if i == writer { own.next() } else { None };
                ids.push(self.workflow_tab(wi, &profile, &step.role, own, &shared));
            }
            tabs.push(ids);
        }
        for role in &run.workflow.steps[writer].reviews {
            if !run.workflow.steps.iter().any(|s| s.role == *role) {
                self.workflow_tab(wi, &run.reviewer, role, None, &shared);
            }
        }

        let user = Who {
            tab: None,
            name: "the user".into(),
        };
        let mut after: Vec<u64> = vec![];
        for (i, step) in run.workflow.steps.iter().enumerate() {
            let before: Vec<String> = match i.checked_sub(1) {
                Some(p) => tabs[p].iter().filter_map(|id| self.title_of(*id)).collect(),
                None => vec![],
            };
            let title = short(&run.task);
            let mut details = String::new();
            if title != run.task {
                details = format!("{}\n\n", run.task);
            }
            details.push_str(
                &step
                    .details
                    .replace("{tabs}", &format!("\"{}\"", before.join("\" and \""))),
            );
            if run.in_place {
                details.push_str(
                    "\n\nThis folder has no git history: work right in it, and ignore instructions about branches, \
                     worktrees and commits. Don't create a repository. Name every file you change in the result.",
                );
            }
            let title = match step.title.as_str() {
                "" => title,
                t => t.replace("{task}", &title),
            };
            let mut ids = vec![];
            for tab in &tabs[i] {
                let owner = Who {
                    tab: Some(*tab),
                    name: self.title_of(*tab).unwrap_or_default(),
                };
                let tasks = &mut self.workspaces[wi].tasks;
                let Ok(id) = tasks.add(&title, &details, after.clone(), Some(owner), user.clone()) else {
                    continue;
                };
                if i == writer {
                    if run.in_place {
                        tasks.set_in_place(id);
                    }
                    let _ = tasks.set_reviews(id, &step.reviews);
                    // In a contest the solutions are compared, not gated.
                    if !run.workflow.is_contest() {
                        tasks.set_checks(id, &run.checks, run.workflow.rounds);
                    }
                }
                if after.is_empty() {
                    self.tell_of_task(wi, id);
                }
                ids.push(id);
            }
            after = ids;
        }
        self.workspaces[wi].checks = run.checks;
        self.tasks_changed();

        let first = tabs.first().and_then(|t| t.first()).and_then(|id| self.locate(*id));
        if let Some((_, ti)) = first
            && wi == self.active_ws
            && self.ws().active().map(|t| t.id) == run.shown
        {
            self.goto_tab(wi, ti);
        } else {
            self.layout_changed();
        }
        let hint = self.keymap.hint(Action::TaskBoard);
        self.notifier.toast(
            &format!("{} started", run.workflow.name),
            &format!("follow it on the task board ({hint})"),
            Level::Success,
        );
    }

    fn title_of(&self, id: TabId) -> Option<String> {
        self.locate(id).map(|(w, t)| self.workspaces[w].tabs[t].title.clone())
    }

    fn workflow_tab(
        &mut self,
        wi: usize,
        profile: &str,
        role: &str,
        own: Option<(Worktree, PathBuf)>,
        shared: &(PathBuf, Option<PathBuf>),
    ) -> TabId {
        let id = self.alloc_id();
        let mut tab = match own {
            Some((wt, cwd)) => {
                let mut tab = Tab::new(id, profile, cwd);
                tab.title = wt.branch.clone();
                tab.worktree = Some(wt);
                tab
            }
            None => {
                let mut tab = Tab::new(id, profile, shared.0.clone());
                let taken = |t: &str| self.workspaces[wi].tabs.iter().any(|tab| tab.title == t);
                tab.title = (1..)
                    .map(|n| {
                        if n == 1 {
                            role.to_string()
                        } else {
                            format!("{role} {n}")
                        }
                    })
                    .find(|t| !taken(t))
                    .unwrap_or_default();
                tab.helper_for = shared.1.clone();
                tab
            }
        };
        tab.custom_title = true;
        tab.role = clean_role(role);
        self.add_tab(wi, tab);
        id
    }

    // ---------------------------------------------------------------- checks

    /// Run the checks of tasks that were just handed in, each in a thread.
    pub(super) fn run_checks(&mut self) {
        let mut started = false;
        for t in self.workspaces.iter_mut().flat_map(|w| &mut w.tasks.tasks) {
            let owner = t.owner.as_ref().and_then(|o| o.tab);
            if !t.needs_checks() {
                continue;
            }
            let (Some(owner), Some(work)) = (owner, t.work.clone()) else {
                continue;
            };
            t.start_checks();
            started = true;
            let (id, command, tx) = (t.id, t.checks.clone(), self.tx.clone());
            std::thread::spawn(move || {
                let result = crate::checks::run(&command, work.path(), crate::checks::LIMIT);
                let _ = tx.send(AppEvent::Checked(owner, id, work.commit, result));
            });
        }
        if started {
            self.tasks_changed();
        }
    }

    pub(super) fn on_checked(&mut self, owner: TabId, id: u64, commit: &str, result: Result<(), String>) {
        let Some((wi, _)) = self.locate(owner) else { return };
        let ws = &mut self.workspaces[wi];
        let Some(task) = ws.tasks.get(id).cloned() else { return };
        let Some(outcome) = ws.tasks.checked(id, commit, result) else {
            return;
        };
        self.tasks_changed();
        self.settle(wi, &task, None, outcome);
        self.ask_reviewers();
    }

    /// Tabs a workflow opened to work in this tab's worktree.
    pub fn helpers_of(&self, id: TabId) -> Vec<TabId> {
        let Some((wi, ti)) = self.locate(id) else { return vec![] };
        let Some(wt) = &self.workspaces[wi].tabs[ti].worktree else {
            return vec![];
        };
        let tabs = self.workspaces.iter().flat_map(|w| &w.tabs);
        tabs.filter(|t| t.id != id && t.helper_for.as_ref() == Some(&wt.path))
            .map(|t| t.id)
            .collect()
    }

    /// The worktree goes away, and with it the tabs opened to work in it.
    pub(super) fn close_with_helpers(&mut self, id: TabId) {
        for h in self.helpers_of(id) {
            self.close_tab(h);
        }
        self.close_tab(id);
    }

    /// The tab to ask for a review of `task` by `role`.
    pub(super) fn reviewer_for<'a>(
        &self,
        ws: &'a Workspace,
        task: &crate::collab::Task,
        role: &str,
    ) -> Option<&'a Tab> {
        debug_assert!(task.state == TaskState::Review);
        let owner = task.owner.as_ref().and_then(|o| o.tab);
        let path = task.work.as_ref().map(|w| w.path());
        let fits =
            |t: &&Tab| Some(t.id) != owner && self.listens(t) && crate::roles::name(&t.role).as_deref() == Some(role);
        // Those of this workflow first (the newest, if several ran in one folder),
        // and never those of another.
        let own = ws.tabs.iter().filter(fits).rfind(|t| t.helper_for.as_deref() == path);
        own.or_else(|| ws.tabs.iter().filter(fits).find(|t| t.helper_for.is_none()))
    }
}
