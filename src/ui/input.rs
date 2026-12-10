//! Single-line text input with a cursor.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::theme::Theme;

#[derive(Debug, Clone, Default)]
pub struct TextInput {
    pub value: String,
    /// Cursor position in chars.
    cursor: usize,
}

impl TextInput {
    pub fn new(s: impl Into<String>) -> TextInput {
        let value: String = s.into();
        let cursor = value.chars().count();
        TextInput { value, cursor }
    }

    pub fn set(&mut self, s: impl Into<String>) {
        *self = TextInput::new(s);
    }

    fn byte_idx(&self, char_idx: usize) -> usize {
        self.value
            .char_indices()
            .nth(char_idx)
            .map(|(i, _)| i)
            .unwrap_or(self.value.len())
    }

    pub fn insert_str(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        let i = self.byte_idx(self.cursor);
        self.value.insert_str(i, &s);
        self.cursor += s.chars().count();
    }

    /// Returns true if the key was consumed.
    pub fn handle(&mut self, key: &KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let len = self.value.chars().count();
        match key.code {
            KeyCode::Char('u') if ctrl => {
                let i = self.byte_idx(self.cursor);
                self.value.drain(..i);
                self.cursor = 0;
            }
            KeyCode::Char('w') if ctrl => self.delete_word(),
            KeyCode::Backspace if ctrl || alt => self.delete_word(),
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = len,
            KeyCode::Char(c) if !ctrl && !alt => {
                let i = self.byte_idx(self.cursor);
                self.value.insert(i, c);
                self.cursor += 1;
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    let i = self.byte_idx(self.cursor);
                    self.value.remove(i);
                }
            }
            KeyCode::Delete => {
                if self.cursor < len {
                    let i = self.byte_idx(self.cursor);
                    self.value.remove(i);
                }
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            _ => return false,
        }
        true
    }

    fn delete_word(&mut self) {
        let chars: Vec<char> = self.value.chars().collect();
        let mut start = self.cursor;
        while start > 0 && chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !chars[start - 1].is_whitespace() && chars[start - 1] != '/' {
            start -= 1;
        }
        if start == self.cursor && start > 0 {
            start -= 1;
        }
        let (a, b) = (self.byte_idx(start), self.byte_idx(self.cursor));
        self.value.drain(a..b);
        self.cursor = start;
    }

    pub fn render(&self, f: &mut Frame, area: Rect, theme: &Theme, focused: bool, placeholder: &str) {
        if area.width == 0 {
            return;
        }
        let before: String = self.value.chars().take(self.cursor).collect();
        let cursor_x = before.width() as u16;
        let width = area.width.saturating_sub(1);
        let scroll = cursor_x.saturating_sub(width);
        let line = if self.value.is_empty() && !placeholder.is_empty() {
            Line::from(Span::styled(
                placeholder.to_string(),
                Style::new().fg(theme.muted).italic(),
            ))
        } else {
            Line::from(Span::styled(self.value.clone(), Style::new().fg(theme.fg)))
        };
        f.render_widget(Paragraph::new(line).scroll((0, scroll)), area);
        if focused {
            f.set_cursor_position((area.x + cursor_x - scroll, area.y));
        }
    }
}

/// Expand a leading `~` to the home directory.
pub fn expand_tilde(s: &str) -> std::path::PathBuf {
    if let Some(rest) = s.strip_prefix('~') {
        if let Some(home) = std::env::var_os("HOME") {
            let rest = rest.trim_start_matches('/');
            return std::path::PathBuf::from(home).join(rest);
        }
    }
    std::path::PathBuf::from(s)
}

/// Shorten a path for display by replacing $HOME with `~`.
pub fn tildify(p: &std::path::Path) -> String {
    if let Some(home) = std::env::var_os("HOME") {
        if let Ok(rest) = p.strip_prefix(&home) {
            return if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~/{}", rest.display())
            };
        }
    }
    p.display().to_string()
}

/// Complete a directory path to the longest common prefix of matching
/// subdirectories. Returns None if nothing would change.
pub fn complete_dir(input: &str) -> Option<String> {
    let (dir_part, prefix) = match input.rfind('/') {
        Some(i) => (&input[..=i], &input[i + 1..]),
        None => ("", input),
    };
    let dir = if dir_part.is_empty() {
        expand_tilde(".")
    } else {
        expand_tilde(dir_part)
    };
    let mut matches: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(prefix) && (prefix.starts_with('.') || !n.starts_with('.')))
        .collect();
    matches.sort();
    let first = matches.first()?;
    let mut common = first.clone();
    for m in &matches[1..] {
        while !m.starts_with(&common) {
            common.pop();
        }
    }
    let mut out = format!("{dir_part}{common}");
    if matches.len() == 1 {
        out.push('/');
    }
    (out != input).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyEvent;

    fn k(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn editing() {
        let mut t = TextInput::new("helo");
        t.handle(&k(KeyCode::Left));
        t.handle(&k(KeyCode::Char('l')));
        assert_eq!(t.value, "hello");
        t.handle(&k(KeyCode::Home));
        t.handle(&k(KeyCode::Delete));
        assert_eq!(t.value, "ello");
        t.handle(&k(KeyCode::End));
        t.handle(&k(KeyCode::Backspace));
        assert_eq!(t.value, "ell");
        t.insert_str("ö w");
        t.handle(&KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(t.value, "ellö ");
    }

    #[test]
    fn completes_dirs() {
        let base = std::env::temp_dir().join(format!("aiparty-test-{}", std::process::id()));
        std::fs::create_dir_all(base.join("alpha-one")).unwrap();
        std::fs::create_dir_all(base.join("alpha-two")).unwrap();
        let b = base.display().to_string();
        assert_eq!(complete_dir(&format!("{b}/al")).unwrap(), format!("{b}/alpha-"));
        assert_eq!(
            complete_dir(&format!("{b}/alpha-o")).unwrap(),
            format!("{b}/alpha-one/")
        );
        assert!(complete_dir(&format!("{b}/zzz")).is_none());
        std::fs::remove_dir_all(base).unwrap();
    }
}
