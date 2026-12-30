use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use crate::claude_sessions::Activity;
use crate::collab::{Claim, TaskList};
use crate::event::TabId;
use crate::messaging::{Message, MsgState, PendingEnter};
use crate::notify::NotifyKind;
use crate::pty::{AgentStatus, PtySession};
use crate::worktree::Worktree;

/// An agent's conversation, which a new process can continue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub id: String,
    /// The folder it was started in (agents look it up there).
    pub cwd: PathBuf,
}

pub struct Tab {
    pub id: TabId,
    pub title: String,
    pub custom_title: bool,
    pub profile: String,
    pub cwd: PathBuf,
    pub session: Option<PtySession>,
    pub status: AgentStatus,
    pub spawn_error: Option<String>,
    pub last_input: Option<Instant>,
    pub working_since: Option<Instant>,
    /// It stopped working, and the user wasn't told (yet).
    pub stopped: Option<Stopped>,
    /// The question the user was last told of (see `prompt_id`).
    pub asked: Option<u64>,
    /// It handed its work over (a task or a review) and got nothing new since.
    pub handed_over: bool,
    /// What the screen said while it waits for input (see `prompt_id`).
    pub prompt: Option<u64>,
    /// Something happened while the tab wasn't visible.
    pub attention: bool,
    /// The last thing worth telling the user about, and when it happened.
    pub last_event: Option<(NotifyKind, Instant)>,
    /// Briefing to paste once the agent is first idle (first-message mode).
    pub briefing_pending: Option<String>,
    /// Enter to press (and confirm) after pasted text.
    pub pending_enter: Option<PendingEnter>,
    /// Roughly how many characters the user typed into the tab without
    /// submitting them (messages wait while there are any).
    pub draft: usize,
    /// The key the user last answered a prompt with (until the agent works again).
    pub answered: Option<crate::messaging::Answer>,
    pub last_delivery: Option<Instant>,
    /// Profile of an agent started by hand in this (shell) tab, while it runs.
    pub detected: Option<String>,
    pub detect_checked: Option<Instant>,
    /// Process group of the last agent we briefed (brief each run once).
    pub briefed_pid: Option<i32>,
    pub cwd_checked: Option<Instant>,
    /// The process's directory at the last check; `cwd` follows only changes,
    /// so an explicit move (workspace root edit) isn't undone.
    pub seen_cwd: Option<PathBuf>,
    /// `[[aiparty …]]` blocks already handled (or typed in by aiparty itself).
    pub bridge_seen: std::collections::HashSet<u64>,
    pub bridge_checked: Option<Instant>,
    /// Secret its `[[aiparty:<key> …]]` blocks must carry; new on every start.
    pub bridge_key: String,
    /// Output arrived while the view was scrolled back.
    pub unseen_output: bool,
    /// Why the agent isn't showing its own conversation (e.g. claude parked it in
    /// the background), so typed-in messages would go elsewhere. They wait meanwhile.
    pub away: Option<String>,
    pub away_checked: Option<Instant>,
    /// What the tab is for, e.g. "reviewer, doesn't edit" (shown to other agents).
    pub role: String,
    /// The agent's conversation, continued when the tab starts again.
    pub conversation: Option<Conversation>,
    /// The next start begins a new conversation.
    pub start_fresh: bool,
    /// The running process continues an earlier conversation.
    pub resumed: bool,
    /// The git worktree made for this tab.
    pub worktree: Option<Worktree>,
    /// A workflow opened it to work in the worktree at this path, with which it closes.
    pub helper_for: Option<PathBuf>,
}

/// When and how a tab stopped working (see `notify::Stop`).
#[derive(Debug, Clone)]
pub struct Stopped {
    pub at: Instant,
    /// When the work began that it stopped.
    pub since: Option<Instant>,
    pub prompt: bool,
    pub bell: bool,
    /// The user saw it: the tab was on screen.
    pub seen: bool,
    /// What the agent says it is doing, and when we looked.
    pub activity: Option<(Option<Activity>, Instant)>,
}

impl Stopped {
    pub fn new(at: Instant, since: Option<Instant>) -> Stopped {
        Stopped {
            at,
            since,
            prompt: false,
            bell: false,
            seen: false,
            activity: None,
        }
    }
}

impl Tab {
    /// The user was told something since they, or a message, last gave it something.
    pub fn told(&self) -> bool {
        let started = self.session.as_ref().map(|s| s.started());
        let given = [started, self.last_input, self.last_delivery]
            .into_iter()
            .flatten()
            .max();
        self.last_event.is_some_and(|(_, at)| given.is_none_or(|g| at > g))
    }

    /// Waiting for input, or something happened in it that you haven't seen.
    pub fn needs_you(&self) -> bool {
        self.attention || self.status == AgentStatus::NeedsInput
    }

    /// Needs you and can't go on by itself: waiting for input, or crashed.
    pub fn is_blocked(&self) -> bool {
        self.status == AgentStatus::NeedsInput || (self.attention && matches!(self.status, AgentStatus::Exited(_)))
    }

    /// The user typed into it after it last got a message.
    pub fn user_led(&self) -> bool {
        self.last_input > self.last_delivery
    }

    /// The profile that describes what currently runs in the tab.
    pub fn effective_profile(&self) -> &str {
        self.detected.as_deref().unwrap_or(&self.profile)
    }

    /// Kill the process but keep the tab; it stays stopped until started again.
    pub fn stop(&mut self) {
        self.session = None; // drop kills the process
        self.status = AgentStatus::Stopped;
        self.working_since = None;
        self.pending_enter = None;
        self.draft = 0;
        self.detected = None;
        self.attention = false;
        self.away = None;
    }

    pub fn new(id: TabId, profile: &str, cwd: PathBuf) -> Tab {
        Tab {
            id,
            title: profile.to_string(),
            custom_title: false,
            profile: profile.to_string(),
            cwd,
            session: None,
            status: AgentStatus::Starting,
            spawn_error: None,
            last_input: None,
            working_since: None,
            stopped: None,
            asked: None,
            handed_over: false,
            prompt: None,
            attention: false,
            last_event: None,
            briefing_pending: None,
            pending_enter: None,
            draft: 0,
            answered: None,
            last_delivery: None,
            detected: None,
            detect_checked: None,
            briefed_pid: None,
            cwd_checked: None,
            seen_cwd: None,
            bridge_seen: Default::default(),
            bridge_checked: None,
            bridge_key: String::new(),
            unseen_output: false,
            away: None,
            away_checked: None,
            role: String::new(),
            conversation: None,
            start_fresh: false,
            resumed: false,
            worktree: None,
            helper_for: None,
        }
    }

    /// A continued conversation got no input yet: all it printed is old.
    pub fn is_replaying(&self) -> bool {
        let since_start = |t: Option<Instant>| {
            self.session
                .as_ref()
                .is_some_and(|s| t.is_some_and(|t| t >= s.started()))
        };
        self.resumed && !since_start(self.last_input) && !since_start(self.last_delivery)
    }

    pub fn is_running(&self) -> bool {
        self.session.as_ref().is_some_and(|s| !s.exited)
    }
}

pub struct Workspace {
    pub name: String,
    pub root_dir: PathBuf,
    pub tabs: Vec<Tab>,
    pub active_tab: usize,
    pub created_at: u64,
    /// Message log (cross-tab messages), newest last.
    pub messages: Vec<Message>,
    /// Notes shared by all tabs (`aiparty note …`).
    pub notes: BTreeMap<String, String>,
    /// The shared task board (`aiparty task …`).
    pub tasks: TaskList,
    /// Files tabs said they are working on (`aiparty claim …`).
    pub claims: Vec<Claim>,
    /// Require approval for agent messages: None = use the global setting.
    pub approval: Option<bool>,
    /// The checks last used for a workflow here.
    pub checks: String,
    /// Tabs have been spawned. Restored workspaces start lazily, when first opened.
    pub started: bool,
    /// Split view: the tabs shown side by side, by id (2–4 of them; empty =
    /// only the active tab). The active tab is always one of them.
    pub panes: Vec<TabId>,
    /// Index in `panes` of the focused pane: switching to a tab that isn't
    /// shown puts it in this pane.
    pub focus_pane: usize,
    /// The split view shows only the focused pane, full size.
    pub zoomed: bool,
}

/// Most tabs a split view shows at once.
pub const MAX_PANES: usize = 4;

impl Workspace {
    pub fn new(name: &str, root_dir: PathBuf) -> Workspace {
        Workspace {
            name: name.to_string(),
            root_dir,
            tabs: vec![],
            active_tab: 0,
            created_at: now_unix(),
            messages: vec![],
            notes: BTreeMap::new(),
            tasks: TaskList::default(),
            claims: vec![],
            approval: None,
            checks: String::new(),
            started: true,
            panes: vec![],
            focus_pane: 0,
            zoomed: false,
        }
    }

    /// The split view is on (it may be zoomed to one pane).
    pub fn is_split(&self) -> bool {
        self.panes.len() >= 2
    }

    /// Indices of the tabs on screen, in pane order.
    pub fn visible_tabs(&self) -> Vec<usize> {
        if self.is_split() && !self.zoomed {
            self.panes
                .iter()
                .filter_map(|id| self.tabs.iter().position(|t| t.id == *id))
                .collect()
        } else if self.tabs.is_empty() {
            vec![]
        } else {
            vec![self.active_tab]
        }
    }

    /// Keep the split view consistent with the tabs: closed tabs leave it,
    /// fewer than two ends it, and the active tab is always shown (in the
    /// focused pane if it wasn't). Returns true if the panes changed.
    pub fn sync_panes(&mut self) -> bool {
        let before = (self.panes.clone(), self.zoomed);
        let tabs = &self.tabs;
        self.panes.retain(|id| tabs.iter().any(|t| t.id == *id));
        let mut seen = std::collections::HashSet::new();
        self.panes.retain(|id| seen.insert(*id));
        if self.panes.len() < 2 {
            self.panes.clear();
            self.zoomed = false;
            self.focus_pane = 0;
        } else if let Some(active) = self.active().map(|t| t.id) {
            match self.panes.iter().position(|id| *id == active) {
                Some(i) => self.focus_pane = i,
                None => {
                    let i = self.focus_pane.min(self.panes.len() - 1);
                    self.panes[i] = active;
                    self.focus_pane = i;
                }
            }
        }
        before != (self.panes.clone(), self.zoomed)
    }

    /// Show one more tab beside the others: the next tab (after the active
    /// one) that isn't shown yet. False if there is none or the view is full.
    pub fn split_add(&mut self) -> bool {
        let Some(active) = self.active().map(|t| t.id) else {
            return false;
        };
        if self.panes.is_empty() {
            self.panes.push(active);
            self.focus_pane = 0;
        }
        if self.panes.len() >= MAX_PANES {
            return false;
        }
        let n = self.tabs.len();
        let next = (1..n)
            .map(|k| &self.tabs[(self.active_tab + k) % n])
            .find(|t| !self.panes.contains(&t.id))
            .map(|t| t.id);
        match next {
            Some(id) => {
                self.panes.push(id);
                self.zoomed = false;
                true
            }
            None => {
                self.sync_panes();
                false
            }
        }
    }

    /// Take the focused pane's tab out of the split view (the tab stays);
    /// the next pane gets the focus. Ends the split below two panes.
    pub fn split_remove(&mut self) {
        if !self.is_split() {
            return;
        }
        let i = self.focus_pane.min(self.panes.len() - 1);
        self.panes.remove(i);
        let next = self.panes[i.min(self.panes.len() - 1)];
        if let Some(ti) = self.tabs.iter().position(|t| t.id == next) {
            self.active_tab = ti;
        }
        self.focus_pane = i.min(self.panes.len() - 1);
        self.sync_panes();
    }

    /// Focus the next (or previous) pane of the split view.
    pub fn focus_pane_step(&mut self, delta: isize) {
        if !self.is_split() {
            return;
        }
        let n = self.panes.len() as isize;
        let i = (self.focus_pane as isize + delta).rem_euclid(n) as usize;
        if let Some(ti) = self.tabs.iter().position(|t| t.id == self.panes[i]) {
            self.active_tab = ti;
            self.focus_pane = i;
            self.zoomed = false;
        }
    }

    pub fn active(&self) -> Option<&Tab> {
        self.tabs.get(self.active_tab)
    }

    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active_tab)
    }

    pub fn clamp_active(&mut self) {
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len().saturating_sub(1);
        }
    }

    pub fn next_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.active_tab = (self.active_tab + 1) % self.tabs.len();
        }
    }

    pub fn prev_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.active_tab = (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
        }
    }

    /// Move the active tab by `delta` positions (-1 / +1), keeping it active.
    pub fn move_active(&mut self, delta: isize) {
        let n = self.tabs.len() as isize;
        if n < 2 {
            return;
        }
        let from = self.active_tab as isize;
        let to = from + delta;
        if to < 0 || to >= n {
            return;
        }
        self.tabs.swap(from as usize, to as usize);
        self.active_tab = to as usize;
    }

    pub fn needs_attention(&self) -> bool {
        self.tabs.iter().any(Tab::needs_you)
    }

    pub fn any_working(&self) -> bool {
        self.tabs.iter().any(|t| t.status == AgentStatus::Working)
    }

    /// Messages waiting to be delivered to (or approved for) this tab.
    /// Why a queued message for `tab` isn't delivered yet (None: it's about to be).
    pub fn wait_reason(&self, tab: TabId) -> Option<String> {
        let t = self.tabs.iter().find(|t| t.id == tab)?;
        if let Some(why) = &t.away {
            return Some(format!("{}: {why}", t.title));
        }
        crate::messaging::wait_reason(&t.title, t.status, t.draft > 0)
    }

    pub fn pending_for(&self, tab: TabId) -> usize {
        self.messages
            .iter()
            .filter(|m| m.to == tab && m.state.is_pending())
            .count()
    }

    pub fn awaiting_approval(&self) -> usize {
        self.messages
            .iter()
            .filter(|m| m.state == MsgState::AwaitingApproval)
            .count()
    }

    pub fn running_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.is_running()).count()
    }

    /// Nothing runs and at least one tab was stopped on purpose.
    pub fn is_stopped(&self) -> bool {
        self.running_count() == 0 && self.tabs.iter().any(|t| t.status == AgentStatus::Stopped)
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "2d ago", "5m ago" etc.
pub fn ago(ts: u64) -> String {
    let d = now_unix().saturating_sub(ts);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", d / 60),
        3600..86400 => format!("{}h ago", d / 3600),
        _ => format!("{}d ago", d / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(n: usize) -> Workspace {
        let mut w = Workspace::new("w", PathBuf::from("/"));
        for i in 0..n {
            w.tabs.push(Tab::new(i as u64, &format!("t{i}"), PathBuf::from("/")));
        }
        w
    }

    #[test]
    fn tab_cycling_wraps() {
        let mut w = ws(3);
        w.prev_tab();
        assert_eq!(w.active_tab, 2);
        w.next_tab();
        assert_eq!(w.active_tab, 0);
        let mut e = ws(0);
        e.next_tab();
        assert_eq!(e.active_tab, 0);
    }

    #[test]
    fn split_view_follows_the_tabs() {
        let mut w = ws(4);
        assert_eq!(w.visible_tabs(), vec![0]);
        // split: the active tab and the next one
        assert!(w.split_add());
        assert_eq!(w.panes, vec![0, 1]);
        assert_eq!(w.visible_tabs(), vec![0, 1]);
        assert!(w.split_add() && w.split_add());
        assert_eq!(w.panes, vec![0, 1, 2, 3]);
        // full
        assert!(!w.split_add());
        // switching to a shown tab moves the focus there
        w.active_tab = 2;
        w.sync_panes();
        assert_eq!(w.focus_pane, 2);
        // removing the focused pane focuses the next one
        w.split_remove();
        assert_eq!(w.panes, vec![0, 1, 3]);
        assert_eq!(w.active_tab, 3);
        // a tab that isn't shown replaces the focused pane
        w.active_tab = 2;
        assert!(w.sync_panes());
        assert_eq!(w.panes, vec![0, 1, 2]);
        w.focus_pane_step(1);
        assert_eq!((w.active_tab, w.focus_pane), (0, 0));
        // closing tabs ends the split below two panes
        w.tabs.retain(|t| t.id != 1 && t.id != 2);
        w.clamp_active();
        w.sync_panes();
        assert!(!w.is_split());
        assert!(w.panes.is_empty());
        // zoom shows only the active tab
        let mut w = ws(3);
        w.split_add();
        w.zoomed = true;
        assert_eq!(w.visible_tabs(), vec![0]);
    }

    #[test]
    fn move_tab_keeps_it_active() {
        let mut w = ws(3);
        w.move_active(1);
        assert_eq!(w.active_tab, 1);
        assert_eq!(w.tabs[1].title, "t0");
        w.move_active(-1);
        w.move_active(-1);
        assert_eq!(w.active_tab, 0);
        assert_eq!(w.tabs[0].title, "t0");
    }
}
