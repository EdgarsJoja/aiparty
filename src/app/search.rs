//! Search in a tab's screen and scrollback, from copy mode (`/`, `?`, n, N).

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use super::App;
use super::selection::{Pos, history_len};
use crate::ui::input::TextInput;

/// Searching stops after this many matches.
const MAX_MATCHES: usize = 10_000;

/// One match: the cells `start..end` of `line` (lines as in `selection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub line: i64,
    pub start: u16,
    pub end: u16,
}

#[derive(Debug, Clone)]
pub struct SearchState {
    pub input: TextInput,
    /// The query is being typed (Enter ends that, n / N then jump).
    pub editing: bool,
    /// Started with `?`: n goes up.
    pub backward: bool,
    pub matches: Vec<Match>,
    pub current: Option<usize>,
    /// Where the copy cursor was when the search started (Esc goes back).
    pub origin: Pos,
}

impl SearchState {
    pub fn new(origin: Pos, backward: bool) -> SearchState {
        SearchState {
            input: TextInput::default(),
            editing: true,
            backward,
            matches: vec![],
            current: None,
            origin,
        }
    }

    /// "3/17", "no matches", "10000+ matches"…
    pub fn summary(&self) -> String {
        if self.input.value.is_empty() {
            return "type to search".into();
        }
        let more = if self.matches.len() >= MAX_MATCHES { "+" } else { "" };
        match (self.current, self.matches.len()) {
            (_, 0) => "no matches".into(),
            (Some(i), n) => format!("{}/{n}{more}", i + 1),
            (None, n) => format!("{n}{more} matches"),
        }
    }

    /// Matches on `line`, for highlighting.
    pub fn on_line(&self, line: i64) -> impl Iterator<Item = (usize, &Match)> {
        let from = self.matches.partition_point(|m| m.line < line);
        self.matches[from..]
            .iter()
            .enumerate()
            .take_while(move |(_, m)| m.line == line)
            .map(move |(i, m)| (from + i, m))
    }
}

/// Every match of `query` in the parser's scrollback and screen, in reading
/// order. Lowercase queries ignore case ("smart case").
pub fn find_all<C: vt100::Callbacks>(parser: &mut vt100::Parser<C>, query: &str) -> Vec<Match> {
    let ignore_case = !query.chars().any(char::is_uppercase);
    let fold = |c: char| {
        if ignore_case {
            c.to_lowercase().next().unwrap_or(c)
        } else {
            c
        }
    };
    let needle: Vec<char> = query.chars().map(fold).collect();
    if needle.is_empty() {
        return vec![];
    }
    let mut out = vec![];
    let (rows, cols) = parser.screen().size();
    let (rows, cols) = (rows.get(), cols.get());
    let saved = parser.screen().scrollback();
    let hist = history_len(parser);
    // Scrollback a screenful at a time (offset s shows lines -s.. at the top),
    // then the live screen.
    let mut windows: Vec<(usize, u16)> = vec![];
    let mut s = hist;
    while s > 0 {
        windows.push((s, (s.min(rows as usize)) as u16));
        s = s.saturating_sub(rows as usize);
    }
    windows.push((0, rows));
    let mut text: Vec<char> = Vec::with_capacity(cols as usize);
    let mut col_of: Vec<u16> = Vec::with_capacity(cols as usize);
    'outer: for (offset, nrows) in windows {
        parser.screen_mut().set_scrollback(offset);
        let screen = parser.screen();
        for r in 0..nrows {
            let line = i64::from(r) - offset as i64;
            text.clear();
            col_of.clear();
            for c in 0..cols {
                let Some(cell) = screen.cell(r, c) else { continue };
                if cell.is_wide_continuation() {
                    continue;
                }
                let s = cell.contents();
                let ch = s.chars().next().unwrap_or(' ');
                text.push(fold(ch));
                col_of.push(c);
            }
            if text.len() < needle.len() {
                continue;
            }
            let mut i = 0;
            while i + needle.len() <= text.len() {
                if text[i..i + needle.len()] == needle[..] {
                    let last = col_of[i + needle.len() - 1];
                    let wide = screen.cell(r, last).is_some_and(|c| c.is_wide());
                    out.push(Match {
                        line,
                        start: col_of[i],
                        end: last + if wide { 2 } else { 1 },
                    });
                    if out.len() >= MAX_MATCHES {
                        break 'outer;
                    }
                    i += needle.len();
                } else {
                    i += 1;
                }
            }
        }
    }
    parser.screen_mut().set_scrollback(saved);
    out
}

/// The match to go to from `from`: the first one after it (or at it, with
/// `inclusive`), or before it going backward; wraps around.
pub fn next_match(matches: &[Match], from: Pos, backward: bool, inclusive: bool) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let key = |m: &Match| (m.line, m.start);
    if backward {
        let before = matches.iter().rposition(|m| {
            let k = key(m);
            if inclusive { k <= from } else { k < from }
        });
        before.or(Some(matches.len() - 1))
    } else {
        let after = matches.iter().position(|m| {
            let k = key(m);
            if inclusive { k >= from } else { k > from }
        });
        after.or(Some(0))
    }
}

impl App {
    /// Open the search prompt (entering copy mode first if needed).
    pub(super) fn start_search(&mut self, backward: bool) {
        if self.copy.is_none() {
            self.enter_copy_mode();
        }
        if let Some(c) = &mut self.copy {
            c.search = Some(SearchState::new(c.cursor, backward));
        }
    }

    /// A key while searching. Returns false if search mode doesn't use it
    /// (copy mode then handles it).
    pub(super) fn search_key(&mut self, key: &KeyEvent) -> bool {
        let Some(mut sr) = self.copy.as_mut().and_then(|c| c.search.take()) else {
            return false;
        };
        let mut keep = true;
        let used = if sr.editing {
            match key.code {
                KeyCode::Esc => {
                    // Back to where the search started.
                    let origin = sr.origin;
                    keep = false;
                    self.copy_goto(origin);
                }
                KeyCode::Enter => {
                    sr.editing = false;
                    if sr.input.value.is_empty() {
                        keep = false;
                    }
                }
                _ => {
                    let before = sr.input.value.clone();
                    sr.input.handle(key);
                    if sr.input.value != before {
                        self.refresh_search(&mut sr);
                        let (from, back) = (sr.origin, sr.backward);
                        self.jump_to_match(&mut sr, from, back, true);
                    }
                }
            }
            true
        } else {
            match key.code {
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    let reverse = key.code == KeyCode::Char('N');
                    // The output may have moved since: search again.
                    self.refresh_search(&mut sr);
                    let from = self.copy.as_ref().map(|c| c.cursor).unwrap_or(sr.origin);
                    let back = sr.backward != reverse;
                    self.jump_to_match(&mut sr, from, back, false);
                    true
                }
                KeyCode::Char('/') | KeyCode::Char('?') => {
                    // A new search.
                    let origin = self.copy.as_ref().map(|c| c.cursor).unwrap_or(sr.origin);
                    sr = SearchState::new(origin, key.code == KeyCode::Char('?'));
                    true
                }
                KeyCode::Esc => {
                    keep = false;
                    true
                }
                _ => false,
            }
        };
        if keep {
            if let Some(c) = &mut self.copy {
                c.search = Some(sr);
            }
        }
        used
    }

    fn refresh_search(&self, sr: &mut SearchState) {
        let Some(session) = self.active_session() else { return };
        let mut parser = session.parser.lock().unwrap_or_else(|e| e.into_inner());
        sr.matches = find_all(&mut parser, &sr.input.value);
        sr.current = None;
    }

    fn jump_to_match(&mut self, sr: &mut SearchState, from: Pos, backward: bool, inclusive: bool) {
        sr.current = next_match(&sr.matches, from, backward, inclusive);
        match sr.current.map(|i| sr.matches[i]) {
            Some(m) => self.copy_goto((m.line, m.start)),
            // Nothing (yet): stay where the search started.
            None => self.copy_goto(sr.origin),
        }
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
    fn finds_matches_in_scrollback_and_screen() {
        // 2 rows: "error one" and "fine" scroll off.
        let mut p = parser(2, 20, b"error one\r\nfine\r\nan Error here\r\nerror");
        let m = find_all(&mut p, "error");
        assert_eq!(
            m,
            vec![
                Match {
                    line: -2,
                    start: 0,
                    end: 5
                },
                Match {
                    line: 0,
                    start: 3,
                    end: 8
                },
                Match {
                    line: 1,
                    start: 0,
                    end: 5
                },
            ]
        );
        // smart case: an uppercase letter makes it exact
        assert_eq!(find_all(&mut p, "Error").len(), 1);
        assert!(find_all(&mut p, "").is_empty());
        assert!(find_all(&mut p, "nothing").is_empty());
        // the view's own offset is left alone
        assert_eq!(p.screen().scrollback(), 0);
    }

    #[test]
    fn wide_characters_map_to_their_cells() {
        let mut p = parser(2, 20, "日本 ok".as_bytes());
        let m = find_all(&mut p, "ok");
        assert_eq!(
            m,
            vec![Match {
                line: 0,
                start: 5,
                end: 7
            }]
        );
        let m = find_all(&mut p, "本");
        assert_eq!(
            m,
            vec![Match {
                line: 0,
                start: 2,
                end: 4
            }]
        );
    }

    #[test]
    fn next_match_wraps_both_ways() {
        let ms = [
            Match {
                line: -3,
                start: 0,
                end: 1,
            },
            Match {
                line: 0,
                start: 4,
                end: 5,
            },
            Match {
                line: 2,
                start: 0,
                end: 1,
            },
        ];
        assert_eq!(next_match(&ms, (0, 0), false, false), Some(1));
        assert_eq!(next_match(&ms, (0, 4), false, true), Some(1));
        assert_eq!(next_match(&ms, (0, 4), false, false), Some(2));
        assert_eq!(next_match(&ms, (5, 0), false, false), Some(0));
        assert_eq!(next_match(&ms, (0, 4), true, false), Some(0));
        assert_eq!(next_match(&ms, (-9, 0), true, false), Some(2));
        assert_eq!(next_match(&[], (0, 0), true, false), None);
        let mut s = SearchState::new((0, 0), false);
        assert_eq!(s.summary(), "type to search");
        s.input.set("x");
        assert_eq!(s.summary(), "no matches");
        s.matches = ms.to_vec();
        s.current = Some(1);
        assert_eq!(s.summary(), "2/3");
        assert_eq!(s.on_line(0).map(|(i, _)| i).collect::<Vec<_>>(), vec![1]);
    }
}
