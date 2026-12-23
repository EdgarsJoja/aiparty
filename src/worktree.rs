//! Git worktrees for isolated tabs: create one on its own branch, show its
//! work as a diff, and merge or remove it when the tab closes.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::diff::Changes;

/// A worktree aiparty made for a tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    /// The checkout it was made from, and is merged back into.
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    /// The commit it started from.
    pub base: String,
    /// aiparty created the branch too (and so may delete it).
    pub new_branch: bool,
}

/// What would be lost by deleting a worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub uncommitted: usize,
    /// Commits that `into` doesn't have.
    pub commits: usize,
    /// The branch checked out in the repository.
    pub into: String,
}

/// More than anyone reads; keeps the reply bounded.
const MAX_DIFF: usize = 2 * 1024 * 1024;

fn run(dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    if !dir.is_dir() {
        return Err(format!("{} doesn't exist", dir.display()));
    }
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("can't run git: {e}"))
}

/// Run git; its trimmed output, or its error message.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = run(dir, args)?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string());
    }
    let text = |b: &[u8]| {
        String::from_utf8_lossy(b)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let err = text(&out.stderr);
    Err(if err.is_empty() { text(&out.stdout) } else { err })
}

/// Make a worktree of the repository `dir` is in, on `branch` (created from
/// the current commit unless it exists), somewhere under `under`. Returns it
/// and the folder in it that corresponds to `dir`.
pub fn create(dir: &Path, branch: &str, under: &Path) -> Result<(Worktree, PathBuf), String> {
    let repo = PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?);
    let prefix = git(dir, &["rev-parse", "--show-prefix"])?;
    git(&repo, &["check-ref-format", "--branch", branch])
        .map_err(|_| format!("'{branch}' is not a valid branch name"))?;
    let base = git(&repo, &["rev-parse", "--verify", "HEAD^{commit}"])
        .map_err(|_| "the repository has no commits yet".to_string())?;
    let new_branch = git(&repo, &["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")]).is_err();

    // Repositories with the same name don't share a folder.
    let hash = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        repo.hash(&mut h);
        h.finish() as u32
    };
    let name = repo.file_name().unwrap_or_default().to_string_lossy();
    let parent = under.join(format!("{name}-{hash:08x}"));
    let path = parent.join(branch.replace('/', "-"));
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    std::fs::create_dir_all(&parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let p = path.to_str().ok_or("the worktree's path is not valid UTF-8")?;
    if new_branch {
        git(&repo, &["worktree", "add", "-b", branch, p, &base])?;
    } else {
        git(&repo, &["worktree", "add", p, branch])?;
    }
    let sub = path.join(prefix.trim_end_matches('/'));
    let cwd = if prefix.is_empty() || !sub.is_dir() {
        path.clone()
    } else {
        sub
    };
    let w = Worktree {
        repo,
        path,
        branch: branch.to_string(),
        base,
        new_branch,
    };
    Ok((w, cwd))
}

fn uncommitted(dir: &Path) -> Result<usize, String> {
    Ok(git(dir, &["status", "--porcelain"])?.lines().count())
}

impl Worktree {
    pub fn pending(&self) -> Result<Pending, String> {
        let range = format!("HEAD..refs/heads/{}", self.branch);
        Ok(Pending {
            uncommitted: uncommitted(&self.path)?,
            commits: git(&self.repo, &["rev-list", "--count", &range])?.parse().unwrap_or(0),
            into: git(&self.repo, &["symbolic-ref", "--short", "-q", "HEAD"])
                .map_err(|_| format!("no branch is checked out in {}", self.repo.display()))?,
        })
    }

    /// Merge the branch into the one checked out in the repository. Checks for
    /// conflicts first, so a failing merge leaves the repository as it was.
    pub fn merge(&self) -> Result<String, String> {
        let p = self.pending()?;
        if p.uncommitted > 0 {
            return Err(format!(
                "{} uncommitted change(s) in the worktree; have them committed first",
                p.uncommitted
            ));
        }
        if git(&self.repo, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok() {
            return Err(format!("another merge is in progress in {}", self.repo.display()));
        }
        let branch = format!("refs/heads/{}", self.branch);
        let check = run(
            &self.repo,
            &["merge-tree", "--write-tree", "--name-only", "HEAD", &branch],
        )?;
        match check.status.code() {
            Some(0) => {}
            Some(1) => return Err(format!("{} conflicts with {}; nothing was merged", self.branch, p.into)),
            // git before 2.38 can't check; then only merge where a conflict can be undone.
            _ if uncommitted(&self.repo)? > 0 => {
                return Err(format!("{} has uncommitted changes", self.repo.display()));
            }
            _ => {}
        }
        let msg = format!("Merge branch '{}'", self.branch);
        if let Err(e) = git(&self.repo, &["merge", "--no-edit", "-m", &msg, &branch]) {
            if check.status.code() != Some(0) {
                let _ = git(&self.repo, &["merge", "--abort"]);
            }
            return Err(e);
        }
        Ok(p.into)
    }

    /// Remove the worktree and the branch made for it. Without `force`, git
    /// refuses if anything in them would be lost.
    pub fn remove(&self, force: bool) -> Result<(), String> {
        let p = self.path.to_string_lossy();
        if force {
            git(&self.repo, &["worktree", "remove", "--force", &p])?;
        } else {
            git(&self.repo, &["worktree", "remove", &p])?;
        }
        if self.new_branch {
            git(
                &self.repo,
                &["branch", if force { "-D" } else { "-d" }, "--", &self.branch],
            )?;
        }
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::remove_dir(parent); // only succeeds when empty
        }
        Ok(())
    }
}

/// A tab's work: everything since its worktree branched off, or else the
/// uncommitted changes of its folder.
pub fn diff(dir: &Path, wt: Option<&Worktree>, stat: bool) -> Result<String, String> {
    let (top, base, _) = diff_base(dir, wt)?;
    let mut args = vec!["diff", "--no-color", "--no-ext-diff"];
    if stat {
        args.push("--stat");
    }
    args.extend([base.as_str(), "--"]);
    let mut out = git(&top, &args)?;
    if out.len() > MAX_DIFF {
        let cut = (0..=MAX_DIFF).rev().find(|i| out.is_char_boundary(*i)).unwrap_or(0);
        out.truncate(cut);
        out.push_str(&format!("\n… cut off; see the rest in {}", top.display()));
    }
    let new = git(&top, &["ls-files", "--others", "--exclude-standard"])?;
    if !new.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&format!(
            "Untracked files in {} (not in the diff):\n{new}",
            top.display()
        ));
    }
    Ok(if out.is_empty() { "(no changes)".into() } else { out })
}

/// The top of the repository `dir` is in, the commit to compare with, and
/// whether that is where the tab's own worktree branched off.
fn diff_base(dir: &Path, wt: Option<&Worktree>) -> Result<(PathBuf, String, bool), String> {
    let top = PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?);
    // Only while the tab is still in its worktree.
    let wt = wt.filter(|w| w.path.canonicalize().ok() == top.canonicalize().ok());
    let base = match wt {
        Some(w) => git(&w.repo, &["rev-parse", "HEAD"])
            .and_then(|head| git(&top, &["merge-base", "HEAD", &head]))
            .unwrap_or_else(|_| w.base.clone()),
        None => "HEAD".into(),
    };
    Ok((top, base, wt.is_some()))
}

/// The same changes as `diff`, for the diff viewer.
pub fn changes(dir: &Path, wt: Option<&Worktree>) -> Result<Changes, String> {
    let (top, base, branched) = diff_base(dir, wt)?;
    // Whatever the user's git config says, this is what the parser reads.
    let args = [
        "-c",
        "core.quotePath=false",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--find-renames",
        "--unified=3",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        &base,
        "--",
    ];
    let out = git(&top, &args)?;
    let new = git(&top, &["ls-files", "-z", "--others", "--exclude-standard"])?;
    let new: Vec<&str> = new.split('\0').filter(|p| !p.is_empty()).collect();
    let since = if branched {
        "since it branched off"
    } else {
        "uncommitted changes in its folder"
    };
    Ok(crate::diff::collect(&top, &out, &new, since.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        git(dir, args).unwrap();
    }

    fn commit(dir: &Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        sh(dir, &["add", "-A"]);
        sh(dir, &["commit", "-q", "-m", file]);
    }

    fn repo(name: &str) -> Option<(PathBuf, PathBuf)> {
        let root = std::env::temp_dir().join(format!("aiparty-wt-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("proj");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        git(&dir, &["init", "-q", "-b", "trunk"]).ok()?; // no git here
        for (k, v) in [
            ("user.name", "t"),
            ("user.email", "t@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            sh(&dir, &["config", k, v]);
        }
        std::fs::write(dir.join("sub/s.txt"), "s\n").unwrap();
        commit(&dir, "a.txt", "one\n");
        Some((root, dir))
    }

    #[test]
    fn work_is_diffed_merged_and_removed() {
        let Some((root, dir)) = repo("merge") else { return };
        assert!(create(&dir, "bad name", &root).unwrap_err().contains("not a valid"));
        assert!(create(&dir, "--force", &root).is_err());
        let (w, cwd) = create(&dir.join("sub"), "feat/x", &root.join("wt")).unwrap();
        assert!(cwd.ends_with("feat-x/sub") && w.new_branch);
        assert!(create(&dir, "feat/x", &root.join("wt")).is_err());
        assert_eq!(diff(&cwd, Some(&w), false).unwrap(), "(no changes)");

        // Committed, uncommitted and new files all count as the tab's work.
        commit(&w.path, "a.txt", "two\n");
        std::fs::write(w.path.join("sub/s.txt"), "changed\n").unwrap();
        std::fs::write(w.path.join("new.txt"), "n").unwrap();
        // The repository moving on doesn't show up in it.
        commit(&dir, "other.txt", "o\n");
        let d = diff(&cwd, Some(&w), false).unwrap();
        assert!(
            d.contains("+two") && d.contains("+changed") && d.contains("new.txt"),
            "{d}"
        );
        assert!(!d.contains("other.txt"), "{d}");
        assert!(diff(&cwd, Some(&w), true).unwrap().contains("2 files changed"));

        let c = changes(&cwd, Some(&w)).unwrap();
        let files: Vec<_> = c.files.iter().map(|f| (f.path.as_str(), f.status, f.added)).collect();
        assert_eq!(files, [("a.txt", 'M', 1), ("sub/s.txt", 'M', 1), ("new.txt", '?', 1)]);

        let p = w.pending().unwrap();
        assert_eq!((p.uncommitted, p.commits, p.into.as_str()), (2, 1, "trunk"));
        assert!(w.merge().unwrap_err().contains("uncommitted"));
        assert!(w.remove(false).is_err() && w.path.exists());
        commit(&w.path, "b.txt", "b\n");
        // Unrelated uncommitted work in the repository survives the merge.
        std::fs::write(dir.join("mine.txt"), "mine").unwrap();
        assert_eq!(w.merge(), Ok("trunk".into()));
        assert!(dir.join("b.txt").exists() && dir.join("mine.txt").exists());
        w.remove(false).unwrap();
        assert!(!w.path.exists());
        assert!(git(&dir, &["rev-parse", "--verify", "-q", "refs/heads/feat/x"]).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn conflicts_leave_the_repository_alone() {
        let Some((root, dir)) = repo("conflict") else { return };
        let (w, _) = create(&dir, "x", &root.join("wt")).unwrap();
        commit(&w.path, "a.txt", "theirs\n");
        commit(&dir, "a.txt", "ours\n");
        assert!(w.merge().unwrap_err().contains("conflicts"));
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "ours\n");
        assert_eq!(uncommitted(&dir), Ok(0));
        w.remove(true).unwrap();
        assert!(git(&dir, &["rev-parse", "--verify", "-q", "refs/heads/x"]).is_err());

        // A branch that existed before is never deleted.
        sh(&dir, &["branch", "old"]);
        let (w, _) = create(&dir, "old", &root.join("wt")).unwrap();
        assert!(!w.new_branch);
        w.remove(true).unwrap();
        assert!(git(&dir, &["rev-parse", "--verify", "-q", "refs/heads/old"]).is_ok());
        let _ = std::fs::remove_dir_all(root);
    }
}
