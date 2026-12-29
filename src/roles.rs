//! Role briefs: longer instructions for a tab whose role starts with the
//! brief's name ("security", or "security: only the parser"). Some are built
//! in; `<config>/roles/<name>.md` adds to them or replaces them.

use std::path::{Path, PathBuf};

/// In the order they get to work.
const BUILT_IN: &[(&str, &str)] = &[
    ("planner", include_str!("roles/planner.md")),
    ("tester", include_str!("roles/tester.md")),
    ("implementer", include_str!("roles/implementer.md")),
    ("quality", include_str!("roles/quality.md")),
    ("security", include_str!("roles/security.md")),
    ("judge", include_str!("roles/judge.md")),
];

/// Briefs go on a command line, whose length is limited.
const MAX_BRIEF: usize = 32 * 1024;

fn dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None; // not the roles of whoever runs the tests
    }
    crate::config::config_dir().map(|d| d.join("roles"))
}

/// A brief's name is also a file name, and agents can set roles: nothing that
/// could lead out of the folder.
pub fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The name a role goes by: "security" for "Security: only the parser".
/// None = free text, e.g. "reviewer, doesn't edit".
pub fn name(role: &str) -> Option<String> {
    let n = role.split_once(':').map_or(role, |(n, _)| n).trim();
    valid_name(n).then(|| n.to_ascii_lowercase())
}

/// The instructions for a role, if there are any.
pub fn brief(role: &str) -> Option<String> {
    brief_in(dir().as_deref(), role)
}

fn brief_in(dir: Option<&Path>, role: &str) -> Option<String> {
    let name = name(role)?;
    let own = dir.and_then(|d| std::fs::read_to_string(d.join(format!("{name}.md"))).ok());
    let mut text = match own {
        Some(t) => t,
        None => BUILT_IN.iter().find(|(n, _)| *n == name)?.1.to_string(),
    };
    if text.len() > MAX_BRIEF {
        let cut = (0..=MAX_BRIEF).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
        text.truncate(cut);
    }
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// What a tab with this role is told besides the role itself ("" = nothing).
pub fn section(role: &str) -> String {
    match brief(role) {
        Some(b) => format!("\n\nInstructions for your role ({}):\n{b}", role.trim()),
        None => String::new(),
    }
}

/// The names of all briefs: the built-in ones, then the user's own.
pub fn names() -> Vec<String> {
    names_in(dir().as_deref())
}

fn names_in(dir: Option<&Path>) -> Vec<String> {
    let mut own: Vec<String> = dir
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".md")?.to_string()))
        // Roles are looked up in lower case.
        .filter(|n| valid_name(n) && !n.chars().any(|c| c.is_ascii_uppercase()))
        .filter(|n| BUILT_IN.iter().all(|(b, _)| b != n))
        .collect();
    own.sort();
    BUILT_IN.iter().map(|(n, _)| n.to_string()).chain(own).collect()
}

/// Where a role's instructions come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    BuiltIn,
    /// The user's version of a built-in role.
    Changed,
    Own,
}

pub fn source(name: &str) -> Source {
    source_in(dir().as_deref(), name)
}

fn source_in(dir: Option<&Path>, name: &str) -> Source {
    let own = dir.is_some_and(|d| d.join(format!("{name}.md")).is_file());
    match BUILT_IN.iter().any(|(n, _)| *n == name) {
        true if own => Source::Changed,
        true => Source::BuiltIn,
        false => Source::Own,
    }
}

/// The first line of a role's instructions.
pub fn summary(name: &str) -> String {
    let brief = brief(name).unwrap_or_default();
    let line = brief.lines().next().unwrap_or("");
    line.trim_start_matches(['#', ' ']).to_string()
}

pub fn save(name: &str, text: &str) -> Result<(), String> {
    save_in(&dir().ok_or("there is no config folder")?, name, text)
}

fn save_in(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    let text = text.trim();
    if !valid_name(name) {
        return Err(format!("'{name}' is not a role name"));
    }
    if text.is_empty() {
        return Err("the instructions are empty".into());
    }
    if text.len() > MAX_BRIEF {
        return Err(format!("too long: {} of at most {MAX_BRIEF} bytes", text.len()));
    }
    let path = dir.join(format!("{name}.md"));
    crate::config::write_atomic(&path, format!("{text}\n")).map_err(|e| format!("{}: {e}", path.display()))
}

/// Delete the user's file for a role (a built-in one is back to what it was).
pub fn remove(name: &str) -> Result<(), String> {
    remove_in(&dir().ok_or("there is no config folder")?, name)
}

fn remove_in(dir: &Path, name: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err(format!("'{name}' is not a role name"));
    }
    let path = dir.join(format!("{name}.md"));
    std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Complete a role being typed to the first brief that starts with it.
pub fn complete(typed: &str) -> Option<String> {
    let t = typed.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    names().into_iter().find(|n| n.starts_with(&t) && *n != t)
}

/// "quality, security" as names; an error for anything else.
pub fn parse_list(s: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = vec![];
    for n in s.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        if !valid_name(n) {
            return Err(format!("'{n}' is not a role name (use letters, digits, - and _)"));
        }
        let n = n.to_ascii_lowercase();
        if !out.contains(&n) {
            out.push(n);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_find_their_brief() {
        assert_eq!(name("Security: only the parser").as_deref(), Some("security"));
        assert_eq!(name("reviewer, doesn't edit"), None);
        assert_eq!(name("../../etc/passwd"), None);
        assert!(brief_in(None, "security: x").unwrap().contains("untrusted"));
        assert_eq!(brief_in(None, "coder"), None);

        let d = std::env::temp_dir().join(format!("aiparty-roles-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("security.md"), "mine\n").unwrap();
        std::fs::write(d.join("docs.md"), "é".repeat(MAX_BRIEF)).unwrap();
        std::fs::write(d.join("not a name.md"), "x").unwrap();
        assert_eq!(brief_in(Some(&d), "security").as_deref(), Some("mine"));
        assert!(brief_in(Some(&d), "docs").unwrap().len() <= MAX_BRIEF);
        assert!(brief_in(Some(&d), "quality").is_some());
        let names = names_in(Some(&d));
        assert_eq!(names.len(), BUILT_IN.len() + 1);
        assert_eq!(names.last().unwrap(), "docs");

        assert_eq!(source_in(Some(&d), "security"), Source::Changed);
        assert_eq!(source_in(Some(&d), "quality"), Source::BuiltIn);
        remove_in(&d, "security").unwrap();
        assert!(brief_in(Some(&d), "security").unwrap().contains("untrusted"));
        save_in(&d, "docs", " new \n").unwrap();
        assert_eq!(brief_in(Some(&d), "docs").as_deref(), Some("new"));
        assert_eq!(source_in(Some(&d), "docs"), Source::Own);
        assert!(save_in(&d, "docs", " ").is_err() && save_in(&d, "../x", "x").is_err());
        assert!(remove_in(&d, "../x").is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn lists_of_roles() {
        assert_eq!(
            parse_list(" Quality, security,quality,").unwrap(),
            ["quality", "security"]
        );
        assert!(parse_list("a b").is_err());
        assert_eq!(parse_list("").unwrap(), Vec::<String>::new());
    }
}
