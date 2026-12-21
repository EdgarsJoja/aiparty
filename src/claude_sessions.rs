//! Claude Code's per-process session files (`~/.claude/sessions/<pid>.json`).
//!
//! Claude Code can move a tab's conversation into its background daemon ("parking"
//! it) and then show its agents list, or another background session, in the same
//! terminal. The tab's process stays the same, so whatever aiparty types into the
//! tab would reach a different conversation (possibly in another folder). These
//! files say when that has happened.

use std::path::{Path, PathBuf};

use serde_json::Value;

fn sessions_dir() -> Option<PathBuf> {
    let base = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(std::env::var_os("HOME")?).join(".claude"),
    };
    Some(base.join("sessions"))
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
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
