//! Saved session: workspaces and their tabs (not the processes).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::collab::TaskList;
use crate::model::Workspace;
use crate::pty::AgentStatus;
use crate::worktree::Worktree;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SavedState {
    pub active_workspace: usize,
    pub workspaces: Vec<SavedWorkspace>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedWorkspace {
    pub name: String,
    pub root_dir: PathBuf,
    pub active_tab: usize,
    #[serde(default)]
    pub created_at: u64,
    pub tabs: Vec<SavedTab>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub notes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<bool>,
    /// The task board; tabs are given by position.
    #[serde(default, skip_serializing_if = "TaskList::is_empty")]
    pub tasks: TaskList,
    /// Split view: indices of the tabs shown side by side.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panes: Vec<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zoomed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedTab {
    pub title: String,
    #[serde(default)]
    pub custom_title: bool,
    pub profile: String,
    pub cwd: PathBuf,
    /// The tab was stopped (workspace stop) and must not start on its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    /// The git worktree made for the tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<Worktree>,
}

pub fn state_path() -> Option<PathBuf> {
    crate::config::data_dir().map(|d| d.join("state.json"))
}

pub fn snapshot(workspaces: &[Workspace], active: usize) -> SavedState {
    SavedState {
        active_workspace: active,
        workspaces: workspaces
            .iter()
            .map(|w| SavedWorkspace {
                name: w.name.clone(),
                root_dir: w.root_dir.clone(),
                active_tab: w.active_tab,
                created_at: w.created_at,
                notes: w.notes.clone(),
                approval: w.approval,
                tasks: w
                    .tasks
                    .clone()
                    .map_tabs(|id| w.tabs.iter().position(|t| t.id == id).map(|i| i as u64)),
                panes: w
                    .panes
                    .iter()
                    .filter_map(|id| w.tabs.iter().position(|t| t.id == *id))
                    .collect(),
                zoomed: w.zoomed,
                tabs: w
                    .tabs
                    .iter()
                    .map(|t| SavedTab {
                        title: t.title.clone(),
                        custom_title: t.custom_title,
                        profile: t.profile.clone(),
                        cwd: t.cwd.clone(),
                        stopped: t.status == AgentStatus::Stopped,
                        role: t.role.clone(),
                        worktree: t.worktree.clone(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

pub fn load() -> Option<SavedState> {
    let text = std::fs::read_to_string(state_path()?).ok()?;
    match serde_json::from_str(&text) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!("ignoring unreadable state.json: {e}");
            None
        }
    }
}

pub fn save(state: &SavedState) -> std::io::Result<()> {
    let Some(path) = state_path() else { return Ok(()) };
    crate::config::write_atomic(
        &path,
        &serde_json::to_string_pretty(state).map_err(std::io::Error::other)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tab;

    #[test]
    fn snapshot_roundtrip() {
        let mut w = Workspace::new("api", PathBuf::from("/src/api"));
        let mut t = Tab::new(1, "claude", PathBuf::from("/src/api"));
        t.title = "reviewer".into();
        t.custom_title = true;
        w.tabs.push(t);
        let mut stopped = Tab::new(2, "shell", PathBuf::from("/tmp"));
        stopped.status = AgentStatus::Stopped;
        w.tabs.push(stopped);
        w.active_tab = 1;
        w.notes.insert("spec".into(), "use v2\napi".into());
        w.approval = Some(true);
        w.tabs[0].role = "reviews".into();
        let who = |tab| crate::collab::Who {
            tab: Some(tab),
            name: "x".into(),
        };
        w.tasks.add("a", "", vec![], Some(who(2)), who(1)).unwrap();
        let s = snapshot(&[w], 0);
        let json = serde_json::to_string(&s).unwrap();
        let back: SavedState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.workspaces[0].tabs[0].title, "reviewer");
        assert_eq!(back.workspaces[0].active_tab, 1);
        assert_eq!(back.workspaces[0].notes["spec"], "use v2\napi");
        assert_eq!(back.workspaces[0].approval, Some(true));
        assert_eq!(back.workspaces[0].tabs[0].role, "reviews");
        // Tab ids become positions.
        assert_eq!(back.workspaces[0].tasks.tasks[0].owner, Some(who(1)));
        assert_eq!(back.workspaces[0].tasks.tasks[0].by, who(0));
        assert!(!back.workspaces[0].tabs[0].stopped && back.workspaces[0].tabs[1].stopped);
        assert!(!json.contains("\"stopped\":false"));
        // older state files without notes/approval still load
        let old = r#"{"active_workspace":0,"workspaces":[{"name":"a","root_dir":"/","active_tab":0,"tabs":[]}]}"#;
        let o: SavedState = serde_json::from_str(old).unwrap();
        assert!(o.workspaces[0].notes.is_empty() && o.workspaces[0].approval.is_none());
    }
}
