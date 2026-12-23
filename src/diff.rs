//! A tab's changes as data, for the diff viewer: files, their lines with old
//! and new line numbers, and new files that git doesn't track yet.

use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changes {
    pub files: Vec<FileDiff>,
    /// What the changes are measured against, for the title.
    pub since: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileDiff {
    /// Relative to the top of the repository.
    pub path: String,
    pub old_path: Option<String>,
    /// `M` changed, `A` added, `D` deleted, `R` renamed, `?` untracked.
    pub status: char,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Hunk,
    Context,
    Add,
    Del,
    /// About the file, not part of it.
    Note,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiffLine {
    pub kind: Kind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

/// Files with more changed lines than this only say so.
const MAX_LINES: usize = 5000;
/// The same for untracked files, by size.
const MAX_NEW_FILE: u64 = 512 * 1024;
/// Untracked files past this many are only counted.
const MAX_NEW_FILES: usize = 300;

/// Text that is safe to draw: tabs become spaces, control characters dots.
fn printable(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.trim_end_matches('\r').chars() {
        match c {
            '\t' => out.push_str("    "),
            c if c.is_control() => out.push('·'),
            c => out.push(c),
        }
    }
    out
}

impl FileDiff {
    fn new(path: String, status: char) -> FileDiff {
        FileDiff {
            path,
            old_path: None,
            status,
            added: 0,
            removed: 0,
            lines: vec![],
        }
    }

    fn note(&mut self, text: impl Into<String>) {
        self.lines.push(DiffLine {
            kind: Kind::Note,
            old: None,
            new: None,
            text: text.into(),
        });
    }

    /// Replace a diff that is too long, and say something about an empty one.
    fn finish(mut self) -> FileDiff {
        if self.lines.len() > MAX_LINES {
            self.lines.clear();
            self.note(format!(
                "too long to show: {} lines added, {} removed",
                self.added, self.removed
            ));
        } else if self.lines.is_empty() {
            self.note(match (self.status, &self.old_path) {
                ('R', Some(old)) => format!("renamed from {}, not changed", printable(old)),
                ('A' | '?', _) => "empty file".into(),
                ('D', _) => "deleted (it was empty)".into(),
                _ => "only its mode changed".into(),
            });
        }
        self
    }
}

/// `path` as git writes it after `--- ` or `+++ `, without the `a/` or `b/`.
fn header_path(s: &str) -> Option<String> {
    let s = s.trim_end_matches('\t').trim_matches('"');
    s.strip_prefix("a/").or(s.strip_prefix("b/")).map(String::from)
}

/// The path in `a/<path> b/<path>` (the same one twice).
fn twice(s: &str) -> String {
    let n = s.len().saturating_sub(5) / 2;
    s.get(2..2 + n).unwrap_or(s).to_string()
}

/// `@@ -3,7 +3,9 @@ fn x()`: start and length on both sides.
fn hunk(l: &str) -> Option<[u32; 4]> {
    let mut parts = l.strip_prefix("@@ -")?.split(' ');
    let range = |s: &str| -> Option<(u32, u32)> {
        let (a, n) = s.split_once(',').unwrap_or((s, "1"));
        Some((a.parse().ok()?, n.parse().ok()?))
    };
    let (a, an) = range(parts.next()?)?;
    let (b, bn) = range(parts.next()?.strip_prefix('+')?)?;
    Some([a, an, b, bn])
}

/// Parse the output of `git diff` (with the default `a/` and `b/` prefixes).
pub fn parse(out: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = vec![];
    // Line numbers and how many lines of the hunk are left, old and new.
    let (mut old, mut new, mut old_left, mut new_left) = (0u32, 0u32, 0u32, 0u32);
    for l in out.split('\n') {
        if old_left == 0 && new_left == 0 {
            if let Some(rest) = l.strip_prefix("diff --git ") {
                files.push(FileDiff::new(twice(rest), 'M'));
                continue;
            }
        }
        let Some(f) = files.last_mut() else { continue };
        if old_left > 0 || new_left > 0 {
            let (kind, text) = match l.as_bytes().first() {
                Some(b'+') => (Kind::Add, &l[1..]),
                Some(b'-') => (Kind::Del, &l[1..]),
                Some(b'\\') => {
                    f.note(l.trim_start_matches(['\\', ' ']));
                    continue;
                }
                Some(b' ') => (Kind::Context, &l[1..]),
                _ => (Kind::Context, l),
            };
            let (o, n) = (kind != Kind::Add, kind != Kind::Del);
            f.lines.push(DiffLine {
                kind,
                old: o.then_some(old),
                new: n.then_some(new),
                text: printable(text),
            });
            f.added += (kind == Kind::Add) as usize;
            f.removed += (kind == Kind::Del) as usize;
            old += o as u32;
            new += n as u32;
            old_left = old_left.saturating_sub(o as u32);
            new_left = new_left.saturating_sub(n as u32);
        } else if let Some([a, an, b, bn]) = hunk(l) {
            (old, old_left, new, new_left) = (a, an, b, bn);
            f.lines.push(DiffLine {
                kind: Kind::Hunk,
                old: None,
                new: None,
                text: printable(l),
            });
        } else if l.starts_with('\\') {
            f.note(l.trim_start_matches(['\\', ' ']));
        } else if let Some(p) = l.strip_prefix("--- ").or(l.strip_prefix("+++ ")) {
            // The new path is last, unless there is none (/dev/null).
            if let Some(p) = header_path(p) {
                f.path = p;
            }
        } else if let Some(p) = l.strip_prefix("rename from ") {
            f.status = 'R';
            f.old_path = Some(p.to_string());
        } else if let Some(p) = l.strip_prefix("rename to ") {
            f.path = p.to_string();
        } else if l.starts_with("new file mode") {
            f.status = 'A';
        } else if l.starts_with("deleted file mode") {
            f.status = 'D';
        } else if l.starts_with("Binary files ") {
            f.note("binary file");
        }
    }
    files.into_iter().map(FileDiff::finish).collect()
}

/// A file git doesn't track, as all added. Never follows a link.
fn untracked(top: &Path, path: &str) -> FileDiff {
    let mut f = FileDiff::new(path.to_string(), '?');
    let full = top.join(path);
    match std::fs::symlink_metadata(&full) {
        Ok(m) if m.is_symlink() => f.note("symbolic link"),
        Ok(m) if !m.is_file() => f.note("not a regular file"),
        Ok(m) if m.len() > MAX_NEW_FILE => f.note(format!("too long to show: {} KB", m.len() / 1024)),
        Ok(_) => match std::fs::read(&full) {
            Ok(b) if b.contains(&0) => f.note("binary file"),
            Ok(b) => {
                for (i, l) in String::from_utf8_lossy(&b).lines().enumerate() {
                    f.added += 1;
                    f.lines.push(DiffLine {
                        kind: Kind::Add,
                        old: None,
                        new: Some(i as u32 + 1),
                        text: printable(l),
                    });
                }
            }
            Err(e) => f.note(format!("can't read it: {e}")),
        },
        Err(e) => f.note(format!("can't read it: {e}")),
    }
    f.finish()
}

/// All changes, given git's diff and its list of untracked files.
pub fn collect(top: &Path, diff: &str, new_files: &[&str], since: String) -> Changes {
    let mut files = parse(diff);
    files.extend(new_files.iter().take(MAX_NEW_FILES).map(|p| untracked(top, p)));
    if new_files.len() > MAX_NEW_FILES {
        let mut f = FileDiff::new(format!("({} more new files)", new_files.len() - MAX_NEW_FILES), '?');
        f.note("too many untracked files to show; is something missing in .gitignore?");
        files.push(f);
    }
    Changes { files, since }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(f: &FileDiff) -> Vec<(Kind, Option<u32>, Option<u32>)> {
        f.lines.iter().map(|l| (l.kind, l.old, l.new)).collect()
    }

    #[test]
    fn lines_are_numbered() {
        let out = "diff --git a/src/a b.rs b/src/a b.rs\nindex 1..2 100644\n--- a/src/a b.rs\t\n+++ b/src/a b.rs\t\n\
                   @@ -3,3 +3,3 @@ fn x()\n one\n--- old\n+++ new\n last\n\\ No newline at end of file\n";
        let f = &parse(out)[0];
        // Lines that look like file headers are still lines.
        assert_eq!(
            (f.path.as_str(), f.status, f.added, f.removed),
            ("src/a b.rs", 'M', 1, 1)
        );
        assert_eq!(
            numbers(f),
            [
                (Kind::Hunk, None, None),
                (Kind::Context, Some(3), Some(3)),
                (Kind::Del, Some(4), None),
                (Kind::Add, None, Some(4)),
                (Kind::Context, Some(5), Some(5)),
                (Kind::Note, None, None),
            ]
        );
        assert_eq!(f.lines[2].text, "-- old");
    }

    #[test]
    fn renames_binaries_and_deletions() {
        let out = "diff --git a/old.rs b/new.rs\nsimilarity index 100%\nrename from old.rs\nrename to new.rs\n\
                   diff --git a/i.png b/i.png\nindex 1..2 100644\nBinary files a/i.png and b/i.png differ\n\
                   diff --git a/gone b/gone\ndeleted file mode 100644\nindex 1..0\n--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n\
                   diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n";
        let f = parse(out);
        let short: Vec<_> = f
            .iter()
            .map(|f| (f.path.as_str(), f.status, f.lines[0].text.as_str()))
            .collect();
        assert_eq!(
            short,
            [
                ("new.rs", 'R', "renamed from old.rs, not changed"),
                ("i.png", 'M', "binary file"),
                ("gone", 'D', "@@ -1 +0,0 @@"),
                ("run.sh", 'M', "only its mode changed"),
            ]
        );
        assert_eq!(f[2].removed, 1);
    }

    #[test]
    fn long_files_are_summed_up_and_control_characters_are_harmless() {
        let body: String = (0..MAX_LINES + 1).map(|i| format!("+{i}\n")).collect();
        let n = MAX_LINES + 1;
        let out =
            format!("diff --git a/x b/x\nnew file mode 100644\n--- /dev/null\n+++ b/x\n@@ -0,0 +1,{n} @@\n{body}");
        let f = &parse(&out)[0];
        assert_eq!((f.status, f.added, f.lines.len()), ('A', n, 1));
        assert_eq!(printable("a\tb\x1b[31m\r"), "a    b·[31m");
    }
}
