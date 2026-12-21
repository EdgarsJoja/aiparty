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
