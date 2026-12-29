//! Local control socket: the running app serves requests from the `aiparty`
//! CLI started inside its tabs. One JSON line in, one JSON line out.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::event::{AppEvent, TabId};

pub const ENV_SOCKET: &str = "AIPARTY_SOCKET";
pub const ENV_TAB: &str = "AIPARTY_TAB";
pub const ENV_WORKSPACE: &str = "AIPARTY_WORKSPACE";
/// The tab's bridge key (see `messaging::new_bridge_key`), for `aiparty agent-help`.
pub const ENV_BRIDGE_KEY: &str = "AIPARTY_BRIDGE_KEY";

const MAX_REQUEST: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Request {
    pub caller_tab: TabId,
    pub op: Op,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Tabs,
    WhoAmI,
    Read {
        tab: String,
        lines: usize,
    },
    Send {
        to: Vec<String>,
        all: bool,
        body: String,
        enter: bool,
    },
    Messages {
        last: usize,
    },
    NoteSet {
        key: String,
        value: String,
    },
    NoteGet {
        key: String,
    },
    NoteList,
    NoteRm {
        key: String,
    },
    Wait {
        tab: String,
        timeout_s: u64,
    },
    /// Send a question; answered once the other tab replies.
    Ask {
        tab: String,
        body: String,
        timeout_s: u64,
    },
    Reply {
        id: u64,
        body: String,
    },
    Task {
        task: TaskOp,
    },
    Review {
        review: ReviewOp,
    },
    /// `cwd`: what relative paths are relative to (None = the tab's folder).
    Claim {
        paths: Vec<String>,
        reason: String,
        cwd: Option<PathBuf>,
    },
    /// No paths = all of the tab's claims.
    Unclaim {
        paths: Vec<String>,
        cwd: Option<PathBuf>,
    },
    Claims,
    Diff {
        tab: String,
        stat: bool,
    },
    /// Show or set the caller's role.
    Role {
        set: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TaskOp {
    Add {
        title: String,
        details: String,
        after: Vec<u64>,
        to: Option<String>,
        /// The roles that review it before it is done.
        #[serde(default)]
        reviews: Vec<String>,
    },
    List {
        all: bool,
    },
    Show {
        id: u64,
    },
    Claim {
        id: Option<u64>,
    },
    Done {
        id: u64,
        result: String,
    },
    Release {
        id: u64,
    },
    Rm {
        id: u64,
    },
    Clear,
}

/// About task `id`, which was handed in for review.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOp {
    Show { id: u64 },
    Pass { id: u64, text: String },
    Changes { id: u64, text: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Response {
    pub ok: bool,
    /// Human-readable output (or the error message).
    pub text: String,
    /// Machine-readable output for `--json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl Response {
    pub fn ok(text: impl Into<String>) -> Response {
        Response {
            ok: true,
            text: text.into(),
            data: None,
        }
    }

    pub fn err(text: impl Into<String>) -> Response {
        Response {
            ok: false,
            text: text.into(),
            data: None,
        }
    }
}

pub fn socket_path() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(crate::config::state_dir)
        .unwrap_or_else(std::env::temp_dir);
    base.join("aiparty").join(format!("{}.sock", std::process::id()))
}

/// Bind the socket and start serving. Requests are forwarded to the main loop.
pub fn start(tx: Sender<AppEvent>) -> std::io::Result<PathBuf> {
    let path = socket_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    std::thread::Builder::new().name("ipc".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || {
                if let Err(e) = serve(stream, tx) {
                    tracing::debug!("ipc connection: {e}");
                }
            });
        }
    })?;
    Ok(path)
}

fn serve(stream: UnixStream, tx: Sender<AppEvent>) -> std::io::Result<()> {
    let mut line = String::new();
    BufReader::new((&stream).take(MAX_REQUEST)).read_line(&mut line)?;
    // The tab whose `aiparty ask` this is.
    let mut asker = None;
    let response = match serde_json::from_str::<Request>(&line) {
        Ok(req) => {
            let timeout = match &req.op {
                Op::Wait { timeout_s, .. } | Op::Ask { timeout_s, .. } => {
                    Duration::from_secs(timeout_s.saturating_add(5))
                }
                Op::Diff { .. } | Op::Review { .. } => Duration::from_secs(120),
                _ => Duration::from_secs(15),
            };
            asker = matches!(req.op, Op::Ask { .. }).then_some(req.caller_tab);
            let (rtx, rrx) = channel();
            if tx.send(AppEvent::Ipc(req, rtx)).is_err() {
                Response::err("aiparty is shutting down")
            } else {
                rrx.recv_timeout(timeout)
                    .unwrap_or_else(|_| Response::err("timed out waiting for aiparty"))
            }
        }
        Err(e) => Response::err(format!("bad request: {e}")),
    };
    let mut out = serde_json::to_string(&response).map_err(std::io::Error::other)?;
    out.push('\n');
    let sent = (&stream).write_all(out.as_bytes());
    // The asking command was killed (agents limit how long commands run):
    // the answer must still get there.
    if let (Err(_), Some(tab), true) = (&sent, asker, response.ok) {
        let _ = tx.send(AppEvent::AnswerLost(tab, response.text));
    }
    sent
}

pub fn cleanup(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// Client side: send one request to the app this process runs in.
pub fn call(op: Op) -> Result<Response, String> {
    let socket = std::env::var_os(ENV_SOCKET).ok_or("not running inside an aiparty tab (AIPARTY_SOCKET is not set)")?;
    let caller_tab = std::env::var(ENV_TAB)
        .ok()
        .and_then(|v| v.parse().ok())
        .ok_or("AIPARTY_TAB is not set or invalid")?;
    let stream = UnixStream::connect(&socket)
        .map_err(|e| format!("cannot reach aiparty at {}: {e}", PathBuf::from(&socket).display()))?;
    let mut req = serde_json::to_string(&Request { caller_tab, op }).map_err(|e| e.to_string())?;
    req.push('\n');
    (&stream).write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&line).map_err(|e| format!("bad response from aiparty: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_roundtrip() {
        let req = Request {
            caller_tab: 3,
            op: Op::Send {
                to: vec!["2".into(), "web".into()],
                all: false,
                body: "hi\nthere".into(),
                enter: true,
            },
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"op\":\"send\""));
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), req);
        let r = Response::ok("x");
        let back: Response = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn server_forwards_and_replies() {
        let (tx, rx) = channel();
        // Use a private runtime dir so tests don't collide.
        let dir = std::env::temp_dir().join(format!("aiparty-ipc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let _ = serve(s, tx.clone());
            }
        });
        std::thread::spawn(move || {
            if let Ok(AppEvent::Ipc(req, reply)) = rx.recv() {
                let _ = reply.send(Response::ok(format!("tab {}", req.caller_tab)));
            }
        });
        let stream = UnixStream::connect(&path).unwrap();
        (&stream)
            .write_all(b"{\"caller_tab\":5,\"op\":{\"op\":\"tabs\"}}\n")
            .unwrap();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        let resp: Response = serde_json::from_str(&line).unwrap();
        assert_eq!(resp, Response::ok("tab 5"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
