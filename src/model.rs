use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use crate::event::TabId;
use crate::messaging::{Message, MsgState, PendingEnter};
use crate::pty::{AgentStatus, PtySession};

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
    /// Something happened while the tab wasn't visible.
    pub attention: bool,
    /// Briefing to paste once the agent is first idle (first-message mode).
    pub briefing_pending: Option<String>,
    /// Enter to press (and confirm) after pasted text.
    pub pending_enter: Option<PendingEnter>,
    /// Roughly how many characters the user typed into the tab without
    /// submitting them (messages wait while there are any).
    pub draft: usize,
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
}

impl Tab {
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
            attention: false,
            briefing_pending: None,
            pending_enter: None,
            draft: 0,
            last_delivery: None,
            detected: None,
            detect_checked: None,
            briefed_pid: None,
            cwd_checked: None,
            seen_cwd: None,
            bridge_seen: Default::default(),
            bridge_checked: None,
            bridge_key: String::new(),
        }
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
    /// Require approval for agent messages: None = use the global setting.
    pub approval: Option<bool>,
    /// Tabs have been spawned. Restored workspaces start lazily, when first opened.
    pub started: bool,
}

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
            approval: None,
            started: true,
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
        self.tabs
            .iter()
            .any(|t| t.attention || t.status == AgentStatus::NeedsInput)
    }

    pub fn any_working(&self) -> bool {
        self.tabs.iter().any(|t| t.status == AgentStatus::Working)
    }

    /// Messages waiting to be delivered to (or approved for) this tab.
    /// Why a queued message for `tab` isn't delivered yet (None: it's about to be).
    pub fn wait_reason(&self, tab: TabId) -> Option<String> {
        let t = self.tabs.iter().find(|t| t.id == tab)?;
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
