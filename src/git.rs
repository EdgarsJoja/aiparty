//! Git branch and changed-file count of the tabs' folders, read in the
//! background (`git status` can be slow in big repositories).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use crate::event::AppEvent;

/// How often a folder is checked again.
const REFRESH: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitInfo {
    /// Branch name, or a short commit id when detached.
    pub branch: String,
    /// Files changed, staged or untracked.
    pub changed: usize,
    pub ahead: u32,
    pub behind: u32,
}

impl GitInfo {
    /// "main ±3 ↑1↓2" (or "main" when clean and in sync).
    pub fn label(&self, ascii: bool) -> String {
        let mut s = self.branch.clone();
        if self.changed > 0 {
            s.push_str(&format!(" {}{}", if ascii { "~" } else { "±" }, self.changed));
        }
        if self.ahead > 0 || self.behind > 0 {
            s.push(' ');
            if self.ahead > 0 {
                s.push_str(&format!("{}{}", if ascii { "+" } else { "↑" }, self.ahead));
            }
            if self.behind > 0 {
                s.push_str(&format!("{}{}", if ascii { "-" } else { "↓" }, self.behind));
            }
        }
        s
    }
}

/// Parse `git status --porcelain=v1 --branch`.
pub fn parse_status(out: &str) -> Option<GitInfo> {
    let mut lines = out.lines();
    let head = lines.next()?.strip_prefix("## ")?;
    let mut info = GitInfo::default();
    // "## No commits yet on main", "## HEAD (no branch)", "## main...origin/main [ahead 1, behind 2]"
    let (names, track) = match head.find(" [") {
        Some(i) => (&head[..i], Some(&head[i + 2..head.len().saturating_sub(1)])),
        None => (head, None),
    };
    info.branch = if let Some(b) = names.strip_prefix("No commits yet on ") {
        b.to_string()
    } else if let Some(b) = names.strip_prefix("Initial commit on ") {
        b.to_string()
    } else if names.starts_with("HEAD (no branch)") {
        "detached".into()
    } else {
        names.split("...").next().unwrap_or(names).to_string()
    };
    for part in track.unwrap_or("").split(", ") {
        if let Some(n) = part.strip_prefix("ahead ") {
            info.ahead = n.parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            info.behind = n.parse().unwrap_or(0);
        }
    }
    info.changed = lines.filter(|l| !l.trim().is_empty()).count();
    Some(info)
}

fn read(dir: &Path) -> Option<GitInfo> {
    let out = Command::new("git")
        .args(["--no-optional-locks", "status", "--porcelain=v1", "--branch"])
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let info = parse_status(&String::from_utf8_lossy(&out.stdout))?;
    if info.branch != "detached" {
        return Some(info);
    }
    // Detached: name the commit.
    let rev = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(dir)
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    Some(GitInfo {
        branch: rev.map(|r| format!("@{r}")).unwrap_or(info.branch.clone()),
        ..info
    })
}

struct Entry {
    info: Option<GitInfo>,
    checked: Option<Instant>,
    pending: bool,
}

/// Cache of folder → git info, refreshed by one worker thread.
pub struct GitWatcher {
    cache: HashMap<PathBuf, Entry>,
    worker: Option<Sender<PathBuf>>,
}

impl GitWatcher {
    pub fn new(tx: Sender<AppEvent>) -> GitWatcher {
        let (req_tx, req_rx) = channel::<PathBuf>();
        let spawned = std::thread::Builder::new().name("git".into()).spawn(move || {
            while let Ok(dir) = req_rx.recv() {
                let info = read(&dir);
                if tx.send(AppEvent::Git(dir, info)).is_err() {
                    break;
                }
            }
        });
        GitWatcher {
            cache: HashMap::new(),
            worker: spawned.ok().map(|_| req_tx),
        }
    }

    /// A watcher that never runs git (tests).
    #[cfg(test)]
    pub fn disabled() -> GitWatcher {
        GitWatcher {
            cache: HashMap::new(),
            worker: None,
        }
    }

    pub fn get(&self, dir: &Path) -> Option<&GitInfo> {
        self.cache.get(dir).and_then(|e| e.info.as_ref())
    }

    /// Ask for `dir` to be read if it wasn't recently.
    pub fn want(&mut self, dir: &Path, now: Instant) {
        let Some(worker) = &self.worker else { return };
        let e = self.cache.entry(dir.to_path_buf()).or_insert(Entry {
            info: None,
            checked: None,
            pending: false,
        });
        if e.pending || e.checked.is_some_and(|t| now.duration_since(t) < REFRESH) {
            return;
        }
        e.pending = true;
        if worker.send(dir.to_path_buf()).is_err() {
            self.worker = None;
        }
    }

    /// A result from the worker. Returns true if it changed what is shown.
    pub fn update(&mut self, dir: PathBuf, info: Option<GitInfo>) -> bool {
        let e = self.cache.entry(dir).or_insert(Entry {
            info: None,
            checked: None,
            pending: false,
        });
        e.pending = false;
        e.checked = Some(Instant::now());
        let changed = e.info != info;
        e.info = info;
        changed
    }

    /// Put an entry in the cache directly (tests).
    #[cfg(test)]
    pub fn set(&mut self, dir: &Path, info: GitInfo) {
        self.update(dir.to_path_buf(), Some(info));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_branch_and_changes() {
        let g = parse_status("## main...origin/main [ahead 2, behind 1]\n M src/a.rs\n?? new.txt\n").unwrap();
        assert_eq!(
            g,
            GitInfo {
                branch: "main".into(),
                changed: 2,
                ahead: 2,
                behind: 1
            }
        );
        assert_eq!(g.label(false), "main ±2 ↑2↓1");
        assert_eq!(g.label(true), "main ~2 +2-1");
        let g = parse_status("## feature/x\n").unwrap();
        assert_eq!((g.branch.as_str(), g.changed), ("feature/x", 0));
        assert_eq!(g.label(false), "feature/x");
        assert_eq!(parse_status("## No commits yet on dev\n").unwrap().branch, "dev");
        assert_eq!(parse_status("## HEAD (no branch)\n").unwrap().branch, "detached");
        assert_eq!(parse_status("## main...origin/main [behind 3]\n").unwrap().behind, 3);
        assert!(parse_status("").is_none());
        assert!(parse_status("fatal: not a git repository").is_none());
    }

    #[test]
    fn reads_a_real_repository() {
        let dir = std::env::temp_dir().join(format!("aiparty-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ok = Command::new("git")
            .args(["init", "-q", "-b", "trunk"])
            .current_dir(&dir)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            return; // no git here
        }
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let g = read(&dir).unwrap();
        assert_eq!((g.branch.as_str(), g.changed), ("trunk", 1));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
