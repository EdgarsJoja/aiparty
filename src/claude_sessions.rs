//! Claude Code's per-process session files (`~/.claude/sessions/<pid>.json`).
//!
//! Claude Code can move a tab's conversation into its background daemon ("parking"
//! it) and then show its agents list, or another background session, in the same
//! terminal. The tab's process stays the same, so whatever aiparty types into the
//! tab would reach a different conversation (possibly in another folder). These
//! files say when that has happened.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::model::Conversation;

fn sessions_dir() -> Option<PathBuf> {
    let base = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(std::env::var_os("HOME")?).join(".claude"),
    };
    Some(base.join("sessions"))
}

fn read_json(path: &Path) -> Option<Value> {
    use std::io::Read;
    // Others may write to the folder: never wait for a pipe, or read without end.
    const MAX: u64 = 1024 * 1024;
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX)
        .read_to_string(&mut text)
        .ok()?;
    serde_json::from_str(&text).ok()
}

/// The conversation claude process `pid` shows: its id and the folder it
/// belongs to. None if it is parked (this file then names another one).
pub fn conversation(pid: u32) -> Option<Conversation> {
    conversation_from(pid, &read_json(&sessions_dir()?.join(format!("{pid}.json")))?)
}

fn conversation_from(pid: u32, front: &Value) -> Option<Conversation> {
    if front.get("pid").and_then(Value::as_u64) != Some(pid as u64) || front.get("parkedJobId").is_some() {
        return None;
    }
    let id = front.get("sessionId")?.as_str()?;
    // It ends up on a command line: never something that reads as an option.
    let plain = id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    plain.then(|| Conversation {
        id: id.to_string(),
        cwd: PathBuf::from(front.get("cwd").and_then(Value::as_str).unwrap_or_default()),
    })
}

/// What Claude Code says it is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// At work, or its background agents are (then the screen may be quiet).
    Busy,
    /// It asks the user something.
    Waiting,
}

/// What the claude process `pid` is doing. None if it is idle or doesn't say
/// (an older version, parked, or not Claude Code).
pub fn activity(pid: u32) -> Option<Activity> {
    activity_from(pid, &read_json(&sessions_dir()?.join(format!("{pid}.json")))?)
}

fn activity_from(pid: u32, front: &Value) -> Option<Activity> {
    if front.get("pid").and_then(Value::as_u64) != Some(pid as u64) || front.get("parkedJobId").is_some() {
        return None;
    }
    match front.get("status")?.as_str()? {
        "busy" => Some(Activity::Busy),
        "waiting" => Some(Activity::Waiting),
        _ => None,
    }
}

/// Why the claude process `pid` isn't showing its own conversation (so input
/// typed into its terminal would go elsewhere), or None if it is, or `pid`
/// isn't Claude Code.
pub fn away_reason(pid: u32) -> Option<String> {
    let dir = sessions_dir()?;
    let front = read_json(&dir.join(format!("{pid}.json")))?;
    // Only parked tabs need the other files.
    front.get("parkedJobId")?;
    let workers: Vec<Value> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| read_json(&p))
        .collect();
    away_from(pid, &front, &workers)
}

/// `front`: the tab process's session file; `workers`: all session files.
fn away_from(pid: u32, front: &Value, workers: &[Value]) -> Option<String> {
    // A stale file of an earlier process with the same pid.
    if front.get("pid").and_then(Value::as_u64) != Some(pid as u64) {
        return None;
    }
    let job = front.get("parkedJobId")?.as_str()?;
    let worker = workers
        .iter()
        .find(|w| w.get("jobId").and_then(Value::as_str) == Some(job));
    // The parked conversation has a viewer: most likely this very tab, which
    // went back to it from the agents list.
    let watched = worker.is_some_and(|w| w.get("unwatched").and_then(Value::as_bool) != Some(true));
    if watched {
        return None;
    }
    Some(format!(
        "claude moved this tab's conversation to the background (job {job}); bring it back (← in the tab) or restart the tab"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn conversation_is_the_one_on_screen() {
        let front = json!({"pid": 7, "sessionId": "0f01-ab", "cwd": "/src"});
        let c = conversation_from(7, &front).unwrap();
        assert_eq!((c.id.as_str(), c.cwd.to_str()), ("0f01-ab", Some("/src")));
        assert_eq!(conversation_from(8, &front), None);
        let parked = json!({"pid": 7, "sessionId": "a", "cwd": "/src", "parkedJobId": "x"});
        assert_eq!(conversation_from(7, &parked), None);
        let option = json!({"pid": 7, "sessionId": "--evil", "cwd": "/src"});
        assert_eq!(conversation_from(7, &option), None);
    }

    #[test]
    fn activity_is_what_it_says() {
        let of = |front: Value| activity_from(7, &front);
        assert_eq!(of(json!({"pid": 7, "status": "busy"})), Some(Activity::Busy));
        assert_eq!(of(json!({"pid": 7, "status": "waiting"})), Some(Activity::Waiting));
        assert_eq!(of(json!({"pid": 7, "status": "idle"})), None);
        assert_eq!(of(json!({"pid": 7})), None);
        assert_eq!(of(json!({"pid": 8, "status": "busy"})), None);
        assert_eq!(of(json!({"pid": 7, "status": "busy", "parkedJobId": "x"})), None);
    }

    #[test]
    fn not_parked_is_home() {
        let front = json!({"pid": 7, "sessionId": "a"});
        assert_eq!(away_from(7, &front, &[]), None);
    }

    #[test]
    fn parked_and_unwatched_is_away() {
        let front = json!({"pid": 7, "parkedJobId": "acc3"});
        let workers = [
            json!({"pid": 8, "jobId": "acc3", "unwatched": true}),
            json!({"pid": 9, "jobId": "ee0c"}),
        ];
        assert!(away_from(7, &front, &workers).unwrap().contains("acc3"));
    }

    #[test]
    fn parked_job_gone_is_away() {
        let front = json!({"pid": 7, "parkedJobId": "acc3"});
        assert!(away_from(7, &front, &[]).is_some());
    }

    #[test]
    fn parked_but_watched_is_home() {
        let front = json!({"pid": 7, "parkedJobId": "acc3"});
        let workers = [json!({"pid": 8, "jobId": "acc3"})];
        assert_eq!(away_from(7, &front, &workers), None);
    }

    #[test]
    fn other_pid_is_ignored() {
        let front = json!({"pid": 70, "parkedJobId": "acc3"});
        assert_eq!(away_from(7, &front, &[]), None);
    }
}
