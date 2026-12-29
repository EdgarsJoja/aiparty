//! Saved session: workspaces and their tabs (not the processes).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::collab::TaskList;
use crate::model::{Tab, Workspace};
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub checks: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<SavedConversation>,
    /// The git worktree made for the tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<Worktree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_for: Option<PathBuf>,
}

/// What it takes to continue an agent's conversation.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SavedConversation {
    pub id: String,
    pub cwd: PathBuf,
    /// The agent was told this key at the start of the conversation.
    pub bridge_key: String,
    /// Its `[[aiparty …]]` blocks that ran already (it prints them again).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks_done: Vec<u64>,
}

fn saved_conversation(t: &Tab) -> Option<SavedConversation> {
    let c = t.conversation.as_ref().filter(|_| !t.start_fresh)?;
    let mut blocks_done: Vec<u64> = t.bridge_seen.iter().copied().collect();
    blocks_done.sort_unstable();
    Some(SavedConversation {
        id: c.id.clone(),
        cwd: c.cwd.clone(),
        bridge_key: t.bridge_key.clone(),
        blocks_done,
    })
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
                checks: w.checks.clone(),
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
                        conversation: saved_conversation(t),
                        worktree: t.worktree.clone(),
                        helper_for: t.helper_for.clone(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// The saved session, and a note for the user if there is one that can't be
/// used. It is copied to `state.json.bak` then: this session replaces it.
pub fn load() -> (Option<SavedState>, Option<String>) {
    state_path().map_or((None, None), |p| load_from(&p))
}

fn load_from(path: &Path) -> (Option<SavedState>, Option<String>) {
    let error = match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(s) => return (Some(s), None),
            Err(e) => e.to_string(),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (None, None),
        Err(e) => e.to_string(),
    };
    tracing::error!("unusable {}: {error}", path.display());
    let note = match crate::config::back_up(path) {
        Ok(bak) => format!("started fresh · copy in {bak}"),
        Err(e) => {
            tracing::error!("could not back up {}: {e}", path.display());
            "started fresh · it could not be copied".into()
        }
    };
    (None, Some(note))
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

    #[test]
    fn a_broken_session_is_backed_up() {
        let d = std::env::temp_dir().join(format!("aiparty-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("state.json");
        assert_eq!(load_from(&path), (None, None));
        std::fs::write(&path, "{\"active_workspace\":").unwrap();
        let (state, note) = load_from(&path);
        assert!(state.is_none() && note.unwrap().contains("state.json.bak"));
        assert_eq!(
            std::fs::read_to_string(d.join("state.json.bak")).unwrap(),
            "{\"active_workspace\":"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn conversation_is_saved_unless_the_tab_starts_fresh() {
        let mut w = Workspace::new("api", PathBuf::from("/src"));
        let mut t = Tab::new(1, "claude", PathBuf::from("/src"));
        t.conversation = Some(crate::model::Conversation {
            id: "abc".into(),
            cwd: "/src".into(),
        });
        t.bridge_key = "key".into();
        t.bridge_seen = [u64::MAX, 2].into();
        w.tabs.push(t);
        let json = serde_json::to_string(&snapshot(std::slice::from_ref(&w), 0)).unwrap();
        let back: SavedState = serde_json::from_str(&json).unwrap();
        let c = back.workspaces[0].tabs[0].conversation.clone().unwrap();
        assert_eq!((c.id.as_str(), c.bridge_key.as_str()), ("abc", "key"));
        assert_eq!(c.blocks_done, [2, u64::MAX]);
        w.tabs[0].start_fresh = true;
        assert_eq!(snapshot(&[w], 0).workspaces[0].tabs[0].conversation, None);
    }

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
        assert!(!json.contains("\"stopped\":false") && !json.contains("conversation"));
        // older state files without notes/approval still load
        let old = r#"{"active_workspace":0,"workspaces":[{"name":"a","root_dir":"/","active_tab":0,"tabs":[]}]}"#;
        let o: SavedState = serde_json::from_str(old).unwrap();
        assert!(o.workspaces[0].notes.is_empty() && o.workspaces[0].approval.is_none());
    }
}
