//! A small multi-line text editor. Long lines wrap at words.

use std::cell::Cell;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthChar;

use crate::theme::Theme;

pub struct TextArea {
    lines: Vec<Vec<char>>,
    row: usize,
    /// In chars.
    col: usize,
    /// Size and scroll position when it was last drawn: moving up and down
    /// goes by the rows on screen.
    width: Cell<usize>,
    height: Cell<usize>,
    scroll: Cell<usize>,
}

/// A row on screen: part of a line.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Row {
    line: usize,
    start: usize,
    end: usize,
}

fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// Where a line breaks: the start and end of each of its rows.
fn wrap(line: &[char], width: usize) -> Vec<(usize, usize)> {
    let width = width.max(2);
    let mut out = vec![];
    let (mut start, mut used, mut space) = (0, 0, None);
    for (i, c) in line.iter().enumerate() {
        if used + char_width(*c) > width && i > start {
            let end = space.filter(|s| *s > start).unwrap_or(i);
            out.push((start, end));
            start = end;
            used = line[start..i].iter().map(|c| char_width(*c)).sum();
            space = None;
        }
        used += char_width(*c);
        if *c == ' ' {
            space = Some(i + 1);
        }
    }
    out.push((start, line.len()));
    out
}

impl TextArea {
    pub fn new(text: &str) -> TextArea {
        TextArea {
            lines: text.split('\n').map(clean).collect(),
            row: 0,
            col: 0,
            width: Cell::new(80),
            height: Cell::new(20),
            scroll: Cell::new(0),
        }
    }

    pub fn text(&self) -> String {
        let lines: Vec<String> = self.lines.iter().map(|l| l.iter().collect()).collect();
        lines.join("\n")
    }

    pub fn insert_str(&mut self, s: &str) {
        for (i, part) in s.replace("\r\n", "\n").split(['\n', '\r']).enumerate() {
            if i > 0 {
                self.new_line();
            }
            let part = clean(part);
            let n = part.len();
            self.lines[self.row].splice(self.col..self.col, part);
            self.col += n;
        }
    }

    fn new_line(&mut self) {
        let rest = self.lines[self.row].split_off(self.col);
        self.row += 1;
        self.lines.insert(self.row, rest);
        self.col = 0;
    }

    /// Join the line with the one before.
    fn join_up(&mut self) {
        let line = self.lines.remove(self.row);
        self.row -= 1;
        self.col = self.lines[self.row].len();
        self.lines[self.row].extend(line);
    }

    fn rows(&self) -> Vec<Row> {
        let lines = self.lines.iter().enumerate();
        lines
            .flat_map(|(line, l)| {
                let rows = wrap(l, self.width.get()).into_iter();
                rows.map(move |(start, end)| Row { line, start, end })
            })
            .collect()
    }

    /// The cursor's row on screen, and its column there.
    fn position(&self, rows: &[Row]) -> (usize, usize) {
        let at = rows
            .iter()
            .rposition(|r| r.line == self.row && r.start <= self.col)
            .unwrap_or(0);
        let start = rows.get(at).map_or(0, |r| r.start);
        let before = &self.lines[self.row][start..self.col];
        (at, before.iter().map(|c| char_width(*c)).sum())
    }

    fn move_rows(&mut self, delta: isize) {
        let rows = self.rows();
        let (at, x) = self.position(&rows);
        let to = at.saturating_add_signed(delta).min(rows.len() - 1);
        let r = rows[to];
        let last = rows.get(to + 1).is_none_or(|n| n.line != r.line);
        // The end of a wrapped row is the start of the next one.
        let end = if last {
            r.end
        } else {
            r.end.saturating_sub(1).max(r.start)
        };
        let (mut col, mut used) = (r.start, 0);
        while col < end {
            used += char_width(self.lines[r.line][col]);
            if used > x {
                break;
            }
            col += 1;
        }
        (self.row, self.col) = (r.line, col);
    }

    fn delete_word(&mut self) {
        let line = &mut self.lines[self.row];
        let mut from = self.col;
        while from > 0 && line[from - 1].is_whitespace() {
            from -= 1;
        }
        while from > 0 && !line[from - 1].is_whitespace() {
            from -= 1;
        }
        line.drain(from..self.col);
        self.col = from;
    }

    /// Returns true if the key was consumed.
    pub fn handle(&mut self, key: &KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let len = self.lines[self.row].len();
        match key.code {
            KeyCode::Char('a') if ctrl => self.col = 0,
            KeyCode::Char('e') if ctrl => self.col = len,
            KeyCode::Char('u') if ctrl => {
                self.lines[self.row].drain(..self.col);
                self.col = 0;
            }
            KeyCode::Char('w') if ctrl && self.col > 0 => self.delete_word(),
            KeyCode::Backspace if (ctrl || alt) && self.col > 0 => self.delete_word(),
            KeyCode::Char(c) if !ctrl && !alt => {
                self.lines[self.row].insert(self.col, c);
                self.col += 1;
            }
            KeyCode::Enter => self.new_line(),
            KeyCode::Backspace if self.col > 0 => {
                self.col -= 1;
                self.lines[self.row].remove(self.col);
            }
            KeyCode::Backspace if self.row > 0 => self.join_up(),
            KeyCode::Delete if self.col < len => {
                self.lines[self.row].remove(self.col);
            }
            KeyCode::Delete if self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.join_up();
            }
            KeyCode::Left if self.col > 0 => self.col -= 1,
            KeyCode::Left if self.row > 0 => {
                self.row -= 1;
                self.col = self.lines[self.row].len();
            }
            KeyCode::Right if self.col < len => self.col += 1,
            KeyCode::Right if self.row + 1 < self.lines.len() => (self.row, self.col) = (self.row + 1, 0),
            KeyCode::Up => self.move_rows(-1),
            KeyCode::Down => self.move_rows(1),
            KeyCode::PageUp => self.move_rows(-(self.height.get().max(2) as isize - 1)),
            KeyCode::PageDown => self.move_rows(self.height.get().max(2) as isize - 1),
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = len,
            _ => return false,
        }
        true
    }

    pub fn render(&self, f: &mut Frame, area: Rect, theme: &Theme) {
        if area.width < 3 || area.height == 0 {
            return;
        }
        let height = area.height as usize;
        // One column is left for the cursor at the end of a full row.
        self.width.set(area.width as usize - 1);
        self.height.set(height);
        let rows = self.rows();
        let (at, x) = self.position(&rows);
        let scroll = self.scroll.get().clamp((at + 1).saturating_sub(height), at);
        self.scroll.set(scroll);
        let shown: Vec<Line> = rows
            .iter()
            .skip(scroll)
            .take(height)
            .map(|r| Line::from(self.lines[r.line][r.start..r.end].iter().collect::<String>()))
            .collect();
        f.render_widget(Paragraph::new(shown).style(Style::new().fg(theme.fg)), area);
        f.set_cursor_position((area.x + (x as u16).min(area.width - 1), area.y + (at - scroll) as u16));
    }
}

/// One line without characters that would upset the screen.
fn clean(line: &str) -> Vec<char> {
    let line = line.replace('\t', "    ");
    line.chars().filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(t: &mut TextArea, code: KeyCode) {
        t.handle(&KeyEvent::new(code, KeyModifiers::NONE));
    }

    #[test]
    fn edits_across_lines() {
        let mut t = TextArea::new("one\ntwo");
        press(&mut t, KeyCode::Down);
        press(&mut t, KeyCode::Backspace);
        assert_eq!(t.text(), "onetwo");
        press(&mut t, KeyCode::Enter);
        press(&mut t, KeyCode::Left);
        press(&mut t, KeyCode::Delete);
        assert_eq!(t.text(), "onetwo");
        t.insert_str("\r\n\tä\x1b\r\nb");
        assert_eq!(t.text(), "one\n    ä\nbtwo");
        t.handle(&KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(t.text(), "one\n    ä\ntwo");
        assert!(!t.handle(&KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)));
    }

    #[test]
    fn long_lines_wrap_and_the_cursor_follows() {
        let chars: Vec<char> = "aaa bbb cccccccccc".chars().collect();
        assert_eq!(wrap(&chars, 8), [(0, 8), (8, 16), (16, 18)]);
        assert_eq!(wrap(&[], 8), [(0, 0)]);
        assert_eq!(wrap(&"日本語".chars().collect::<Vec<_>>(), 4), [(0, 2), (2, 3)]);

        let mut t = TextArea::new("aaa bbb ccc\nx");
        t.width.set(8);
        press(&mut t, KeyCode::Right);
        press(&mut t, KeyCode::Down);
        assert_eq!((t.row, t.col), (0, 9)); // in the wrapped part
        press(&mut t, KeyCode::Down);
        assert_eq!((t.row, t.col), (1, 1));
        press(&mut t, KeyCode::Down);
        press(&mut t, KeyCode::PageUp);
        assert_eq!(t.row, 0);
        press(&mut t, KeyCode::End);
        assert_eq!(t.position(&t.rows()), (1, 3));
    }
}
