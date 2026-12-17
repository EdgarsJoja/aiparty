//! Text selection in a tab, shared by the mouse and the keyboard copy mode.
//!
//! Positions are (line, col) with lines counted from the top of the live
//! screen: 0 is its first row, -1 the newest scrollback row above it. They
//! stay put while the view scrolls. A visible row `r` at scrollback offset `s`
//! is line `r - s`.

use super::App;
use crate::event::TabId;
use crate::notify::Level;

pub type Pos = (i64, u16);

#[derive(Debug, Clone)]
pub struct Selection {
    pub tab: TabId,
    pub anchor: Pos,
    pub head: Pos,
    /// Whole lines, whatever the columns.
    pub lines: bool,
    /// The mouse button is still down.
    pub dragging: bool,
    /// Made with Shift+motion in copy mode: a plain motion drops it.
    pub by_shift: bool,
}

impl Selection {
    pub fn new(tab: TabId, at: Pos) -> Selection {
        Selection {
            tab,
            anchor: at,
            head: at,
            lines: false,
            dragging: false,
            by_shift: false,
        }
    }

    /// Start and end (inclusive), in reading order.
    pub fn bounds(&self) -> (Pos, Pos) {
        let (mut a, mut b) = if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        };
        if self.lines {
            a.1 = 0;
            b.1 = u16::MAX;
        }
        (a, b)
    }

    pub fn contains(&self, pos: Pos) -> bool {
        let (start, end) = self.bounds();
        start <= pos && pos <= end
    }
}

/// Line of a visible row.
pub fn line_of(row: u16, scroll: usize) -> i64 {
    i64::from(row) - scroll as i64
}

/// How many scrollback lines the parser holds.
pub fn history_len<C: vt100::Callbacks>(parser: &mut vt100::Parser<C>) -> usize {
    let saved = parser.screen().scrollback();
    parser.screen_mut().set_scrollback(usize::MAX);
    let n = parser.screen().scrollback();
    parser.screen_mut().set_scrollback(saved);
    n
}

/// Run `f` on the screen scrolled so that `line` is visible, with its row.
/// None if the line is outside the history or the screen.
fn with_line<C: vt100::Callbacks, T>(
    parser: &mut vt100::Parser<C>,
    line: i64,
    f: impl FnOnce(&vt100::Screen, u16) -> T,
) -> Option<T> {
    let (rows, _) = parser.screen().size();
    let (scroll, row) = if line < 0 {
        ((-line) as usize, 0)
    } else {
        (0, u16::try_from(line).ok()?)
    };
    if row >= rows.get() {
        return None;
    }
    let saved = parser.screen().scrollback();
    parser.screen_mut().set_scrollback(scroll);
    let out = (parser.screen().scrollback() == scroll).then(|| f(parser.screen(), row));
    parser.screen_mut().set_scrollback(saved);
    out
}

/// The cells of a line, one string per column ("" for blanks and the second
/// half of wide characters), and whether it wraps onto the next line.
pub fn line_cells<C: vt100::Callbacks>(parser: &mut vt100::Parser<C>, line: i64) -> Option<(Vec<String>, bool)> {
    with_line(parser, line, |s, row| {
        let cols = s.size().1.get();
        let cells = (0..cols)
            .map(|c| s.cell(row, c).map(|c| c.contents().to_string()).unwrap_or_default())
            .collect();
        (cells, s.row_wrapped(row))
    })
}

/// The text between two positions (inclusive). Lines that only wrapped are
/// joined; trailing blanks of real lines are trimmed.
pub fn text_between<C: vt100::Callbacks>(parser: &mut vt100::Parser<C>, start: Pos, end: Pos) -> String {
    let cols = parser.screen().size().1.get();
    let mut out = String::new();
    for line in start.0..=end.0 {
        let c0 = if line == start.0 { start.1.min(cols) } else { 0 };
        let c1 = if line == end.0 {
            end.1.saturating_add(1).min(cols)
        } else {
            cols
        };
        let Some((text, wrapped)) = with_line(parser, line, |s, row| {
            let text = s
                .rows(c0, c1.saturating_sub(c0))
                .nth(usize::from(row))
                .unwrap_or_default();
            (text, s.row_wrapped(row))
        }) else {
            continue;
        };
        let joined = wrapped && c1 == cols && line != end.0;
        out.push_str(if joined { &text } else { text.trim_end() });
        if line != end.0 && !joined {
            out.push('\n');
        }
    }
    out
}

impl App {
    /// The text of the active tab's selection.
    pub(super) fn selection_text(&self) -> Option<String> {
        let sel = self.selection.as_ref()?;
        let tab = self.ws().active().filter(|t| t.id == sel.tab)?;
        let session = tab.session.as_ref()?;
        let mut parser = session.parser.lock().unwrap_or_else(|e| e.into_inner());
        let (start, end) = sel.bounds();
        let text = text_between(&mut parser, start, end);
        (!text.trim().is_empty()).then_some(text)
    }

    /// Put `text` on the clipboard and say so.
    pub(super) fn copy_to_clipboard(&mut self, text: &str) {
        crate::clipboard::copy(text);
        let lines = text.lines().count();
        let what = if lines <= 1 {
            format!("{} characters", text.chars().count())
        } else {
            format!("{lines} lines")
        };
        self.notifier.toast("Copied", &what, Level::Info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    fn parser(rows: u16, cols: u16, bytes: &[u8]) -> vt100::Parser {
        let mut p = vt100::Parser::new(NonZeroU16::new(rows).unwrap(), NonZeroU16::new(cols).unwrap(), 100);
        p.process(bytes);
        p
    }

    #[test]
    fn copies_only_the_selected_cells() {
        let mut p = parser(4, 12, b"hello world\r\nsecond   \r\nthird line");
        let mut s = Selection::new(1, (2, 4));
        s.head = (0, 6); // a backwards selection
        let (a, b) = s.bounds();
        assert_eq!(text_between(&mut p, a, b), "world\nsecond\nthird");
        assert_eq!(text_between(&mut p, (0, 0), (0, 4)), "hello");
        assert!(s.contains((0, 11)) && s.contains((1, 0)) && !s.contains((2, 5)) && !s.contains((0, 5)));
        s.lines = true;
        let (a, b) = s.bounds();
        assert_eq!(text_between(&mut p, a, b), "hello world\nsecond\nthird line");
    }

    #[test]
    fn reaches_into_scrollback_and_joins_wrapped_lines() {
        // 2 rows; "one" and "two" scroll off the top.
        let mut p = parser(2, 5, b"one\r\ntwo\r\nabcdefg\r\nend");
        assert_eq!(history_len(&mut p), 3);
        // line -3 is "one", -2 "two", -1 "abcde" (wrapped), 0 "fg", 1 "end"
        assert_eq!(text_between(&mut p, (-3, 0), (1, 4)), "one\ntwo\nabcdefg\nend");
        assert_eq!(line_cells(&mut p, -2).unwrap().0[..3].join(""), "two");
        assert!(line_cells(&mut p, -4).is_none());
        // the view's own offset is left alone
        assert_eq!(p.screen().scrollback(), 0);
    }
}
