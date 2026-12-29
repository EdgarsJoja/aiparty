use std::sync::mpsc::Sender;
use std::thread;

use ratatui::crossterm::event::{self, Event};

pub type TabId = u64;

/// Everything the main loop reacts to arrives through one channel.
#[derive(Debug)]
pub enum AppEvent {
    Input(Event),
    /// New output was parsed for this tab (coalesced: one event per burst).
    PtyOutput(TabId),
    /// The tab's child process exited with this code.
    PtyExit(TabId, i32),
    /// A request from the `aiparty` CLI, with the channel to answer on.
    Ipc(crate::ipc::Request, Sender<crate::ipc::Response>),
    /// Git status of a folder (None: not a repository, or git failed).
    Git(std::path::PathBuf, Option<crate::git::GitInfo>),
    /// An answer whose `aiparty ask` was gone when it came (the asking tab, the answer).
    AnswerLost(TabId, String),
    /// The late result of a block a sandboxed agent printed (its tab, the command).
    BridgeResult(TabId, String, crate::ipc::Response),
    /// The changes for the diff viewer that made this request.
    Diff(u64, Result<crate::diff::Changes, String>),
    /// The worktrees of a workflow about to start.
    WorkflowReady(
        Box<crate::app::WorkflowRun>,
        Result<Vec<(crate::worktree::Worktree, std::path::PathBuf)>, String>,
    ),
    /// The checks of a task ended: its owner, its number, the commit.
    Checked(TabId, u64, String, Result<(), String>),
    /// A git worktree operation finished.
    Worktree(WorktreeEvent),
}

#[derive(Debug)]
pub enum WorktreeEvent {
    Created {
        request: crate::app::NewWorktreeTab,
        result: Result<(crate::worktree::Worktree, std::path::PathBuf), String>,
    },
    /// Merged into this branch; the tab can close.
    Merged(TabId, Result<String, String>),
    /// Removing one (of this branch) failed.
    RemoveFailed(String, String),
}

/// Spawn the thread that forwards terminal input events.
pub fn spawn_input_thread(tx: Sender<AppEvent>) {
    thread::Builder::new()
        .name("input".into())
        .spawn(move || {
            loop {
                match event::read() {
                    Ok(ev) => {
                        if tx.send(AppEvent::Input(ev)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        tracing::error!("input read failed: {e}");
                        break;
                    }
                }
            }
        })
        .expect("spawn input thread");
}
