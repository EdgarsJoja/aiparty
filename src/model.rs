use std::path::PathBuf;
use std::time::Instant;

use crate::event::TabId;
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
}

impl Tab {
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
}

impl Workspace {
    pub fn new(name: &str, root_dir: PathBuf) -> Workspace {
        Workspace {
            name: name.to_string(),
            root_dir,
            tabs: vec![],
            active_tab: 0,
            created_at: now_unix(),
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

    pub fn running_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.is_running()).count()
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
