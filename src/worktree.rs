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

/// Work handed in for review: the branch as it was then, or (without git
/// history) just the folder it is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<Worktree>,
    /// The folder, if there is no worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    /// Where the branch left the one it will be merged into.
    pub base: String,
    pub commit: String,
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

/// `copies` worktrees, all or none. `given`: the user named the branch, so it
/// may exist; else a free name is found. Several get numbers.
pub fn create_all(
    dir: &Path,
    branch: &str,
    given: bool,
    copies: usize,
    under: &Path,
) -> Result<Vec<(Worktree, PathBuf)>, String> {
    let exists = |b: &str| git(dir, &["rev-parse", "--verify", "-q", &format!("refs/heads/{b}")]).is_ok();
    let names = |b: &str| -> Vec<String> {
        match copies {
            1 => vec![b.to_string()],
            n => (1..=n).map(|i| format!("{b}-v{i}")).collect(),
        }
    };
    let mut wanted = names(branch);
    if !given {
        wanted = (1..100)
            .map(|n| {
                if n == 1 {
                    names(branch)
                } else {
                    names(&format!("{branch}-{n}"))
                }
            })
            .find(|v| !v.iter().any(|b| exists(b)))
            .ok_or_else(|| format!("too many branches are named {branch}"))?;
    }
    let mut made: Vec<(Worktree, PathBuf)> = vec![];
    for b in &wanted {
        match create(dir, b, under) {
            Ok(w) => made.push(w),
            Err(e) => {
                for (w, _) in made {
                    let _ = w.remove(false); // new, so nothing is in them
                }
                return Err(e);
            }
        }
    }
    Ok(made)
}

/// Where new worktrees start from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub dir: PathBuf,
    pub branch: String,
    /// Changes a new worktree won't have.
    pub uncommitted: usize,
    /// There are no commits to branch from: the work is done in `dir` itself.
    pub in_place: bool,
}

/// `dir` is in no git repository, or in one without commits (or there is no
/// git). A repository git refuses to read doesn't count: it has a history.
pub fn no_history(dir: &Path) -> bool {
    match run(dir, &["rev-parse", "--git-dir"]) {
        Ok(o) if o.status.success() => git(dir, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).is_err(),
        Ok(o) => String::from_utf8_lossy(&o.stderr).contains("not a git repository"),
        Err(_) => dir.is_dir(),
    }
}

impl Origin {
    pub fn of(dir: &Path) -> Result<Origin, String> {
        if no_history(dir) {
            return Ok(Origin {
                dir: dir.to_path_buf(),
                branch: String::new(),
                uncommitted: 0,
                in_place: true,
            });
        }
        git(dir, &["rev-parse", "--show-toplevel"])?;
        Ok(Origin {
            dir: dir.to_path_buf(),
            branch: git(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_else(|_| "a detached HEAD".into()),
            uncommitted: uncommitted(dir)?,
            in_place: false,
        })
    }
}

fn uncommitted(dir: &Path) -> Result<usize, String> {
    Ok(git(dir, &["status", "--porcelain"])?.lines().count())
}

impl Worktree {
    /// The commit its branch is at.
    fn tip(&self) -> Result<String, String> {
        let branch = format!("refs/heads/{}^{{commit}}", self.branch);
        git(&self.repo, &["rev-parse", "--verify", "-q", &branch])
            .map_err(|_| format!("there is no branch {} any more", self.branch))
    }

    /// The branch's commits, to be reviewed. Refused if some work isn't in them.
    pub fn hand_in(&self) -> Result<Work, String> {
        let on = git(&self.path, &["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_default();
        if on != self.branch {
            return Err(format!(
                "the worktree is not on its branch; first run: git switch {}",
                self.branch
            ));
        }
        match uncommitted(&self.path)? {
            0 => {}
            n => return Err(format!("{n} uncommitted change(s) in the worktree; commit them first")),
        }
        let commit = self.tip()?;
        let base = git(&self.repo, &["rev-parse", "HEAD"])
            .and_then(|head| git(&self.repo, &["merge-base", &commit, &head]))
            .unwrap_or_else(|_| self.base.clone());
        if base == commit {
            return Err(format!("branch {} has no commits to review", self.branch));
        }
        Ok(Work {
            worktree: Some(self.clone()),
            folder: None,
            base,
            commit,
        })
    }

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
            // Also after a conflict-free merge: a hook or signing may have failed.
            // There was no merge in progress before, so this one is ours.
            if git(&self.repo, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok() {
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

impl Work {
    /// Work done right in a folder.
    pub fn in_place(dir: &Path) -> Work {
        Work {
            worktree: None,
            folder: Some(dir.to_path_buf()),
            base: String::new(),
            commit: String::new(),
        }
    }

    /// Where the files are.
    pub fn path(&self) -> &Path {
        let own = self.worktree.as_ref().map(|w| &w.path);
        own.or(self.folder.as_ref()).map_or(Path::new("."), |p| p.as_path())
    }

    /// The branch isn't at the reviewed commit any more.
    pub fn moved(&self) -> Result<bool, String> {
        match &self.worktree {
            Some(w) => Ok(w.tip()? != self.commit),
            None => Ok(false), // there is nothing to compare with
        }
    }

    pub fn short_commit(&self) -> &str {
        self.commit.get(..9).unwrap_or(&self.commit)
    }

    /// The work as a diff. It doesn't need the worktree to exist still.
    pub fn diff(&self) -> Result<String, String> {
        let Some(w) = &self.worktree else {
            return Ok(
                "There is no diff, because this folder has no git history. Read the files the result names.".into(),
            );
        };
        let args = ["diff", "--no-color", "--no-ext-diff", &self.base, &self.commit, "--"];
        let mut out = git(&w.repo, &args)?;
        cut(&mut out, &w.path);
        Ok(out)
    }
}

fn cut(diff: &mut String, dir: &Path) {
    if diff.len() > MAX_DIFF {
        let at = (0..=MAX_DIFF).rev().find(|i| diff.is_char_boundary(*i)).unwrap_or(0);
        diff.truncate(at);
        diff.push_str(&format!("\n… cut off; see the rest in {}", dir.display()));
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
    cut(&mut out, &top);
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
    fn work_is_handed_in_as_a_commit() {
        let Some((root, dir)) = repo("handin") else { return };
        let (w, _) = create(&dir, "x", &root.join("wt")).unwrap();
        assert!(w.hand_in().unwrap_err().contains("no commits"));
        std::fs::write(w.path.join("a.txt"), "two\n").unwrap();
        assert!(w.hand_in().unwrap_err().contains("uncommitted"));
        commit(&w.path, "a.txt", "two\n");
        commit(&dir, "other.txt", "o\n");
        let work = w.hand_in().unwrap();
        assert_eq!(work.moved(), Ok(false));
        // Later work isn't part of it.
        commit(&w.path, "a.txt", "three\n");
        assert_eq!(work.moved(), Ok(true));
        let d = work.diff().unwrap();
        assert!(
            d.contains("+two") && !d.contains("three") && !d.contains("other"),
            "{d}"
        );
        sh(&w.path, &["switch", "-q", "-c", "elsewhere"]);
        assert!(w.hand_in().unwrap_err().contains("git switch x"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn several_worktrees_are_made_or_none() {
        let Some((root, dir)) = repo("all") else { return };
        let under = root.join("wt");
        let branches = |v: Vec<(Worktree, PathBuf)>| v.into_iter().map(|(w, _)| w.branch).collect::<Vec<_>>();
        let make = |b: &str, given, n| create_all(&dir, b, given, n, &under);
        assert_eq!(branches(make("x", false, 1).unwrap()), ["x"]);
        assert_eq!(branches(make("x", false, 1).unwrap()), ["x-2"]);
        assert_eq!(branches(make("y", false, 2).unwrap()), ["y-v1", "y-v2"]);
        // The second name is taken: the first one isn't left behind.
        sh(
            &dir,
            &["worktree", "remove", under_path(&under, "y-v1").to_str().unwrap()],
        );
        sh(&dir, &["branch", "-D", "y-v1"]);
        assert!(make("y", true, 2).is_err());
        assert!(git(&dir, &["rev-parse", "--verify", "-q", "refs/heads/y-v1"]).is_err());

        std::fs::write(dir.join("a.txt"), "changed").unwrap();
        let o = Origin::of(&dir).unwrap();
        assert_eq!((o.branch.as_str(), o.uncommitted), ("trunk", 1));
        assert!(!o.in_place);
        // Without git, or without a commit, there is nothing to branch from.
        assert!(Origin::of(&root).unwrap().in_place);
        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        sh(&empty, &["init", "-q"]);
        assert!(Origin::of(&empty).unwrap().in_place);
        assert!(Origin::of(&root.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    fn under_path(under: &Path, branch: &str) -> PathBuf {
        let repo = std::fs::read_dir(under).unwrap().next().unwrap().unwrap();
        repo.path().join(branch)
    }

    #[test]
    fn a_failing_hook_leaves_the_repository_alone() {
        use std::os::unix::fs::PermissionsExt;
        let Some((root, dir)) = repo("hook") else { return };
        let (w, _) = create(&dir, "x", &root.join("wt")).unwrap();
        commit(&w.path, "b.txt", "b\n");
        commit(&dir, "other.txt", "o\n");
        sh(&dir, &["config", "core.hooksPath", ".git/hooks"]);
        let hook = dir.join(".git/hooks/pre-merge-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("a.txt"), "mine\n").unwrap();
        assert!(w.merge().is_err());
        assert!(git(&dir, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_err());
        assert!(!dir.join("b.txt").exists());
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "mine\n");
        // Once the hook is content, it merges.
        std::fs::remove_file(&hook).unwrap();
        assert_eq!(w.merge(), Ok("trunk".into()));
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
