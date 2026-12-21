//! Copy mode: move a cursor over a tab's screen and scrollback with the
//! keyboard, select text and copy it.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::App;
use super::search::SearchState;
use super::selection::{Pos, Selection, history_len, line_cells, line_of};
use crate::action::Action;
use crate::event::TabId;

#[derive(Debug, Clone)]
pub struct CopyState {
    pub tab: TabId,
    pub cursor: Pos,
    /// Searching (`/`, `?`), or showing the matches of the last search.
    pub search: Option<SearchState>,
}

enum Motion {
    Left,
    Right,
    Up(i64),
    Down(i64),
    LineStart,
    LineEnd,
    WordNext,
    WordPrev,
    Top,
    Bottom,
}

fn blank(cell: &str) -> bool {
    cell.trim().is_empty()
}

impl App {
    pub(super) fn enter_copy_mode(&mut self) {
        let Some(tab) = self.ws().active() else { return };
        let Some(session) = &tab.session else { return };
        let tab_id = tab.id;
        let scroll = session.scrollback();
        // Start on the last non-blank row in view.
        let row = {
            let p = session.parser.lock().unwrap_or_else(|e| e.into_inner());
            let s = p.screen();
            let (rows, cols) = (s.size().0.get(), s.size().1.get());
            (0..rows)
                .rev()
                .find(|&r| (0..cols).any(|c| s.cell(r, c).is_some_and(|c| !blank(c.contents()))))
                .unwrap_or(0)
        };
        self.selection = None;
        self.copy = Some(CopyState {
            tab: tab_id,
            cursor: (line_of(row, scroll), 0),
            search: None,
        });
    }

    pub(super) fn exit_copy_mode(&mut self) {
        self.copy = None;
        self.selection = None;
        if let Some(s) = self.active_session() {
            s.set_scrollback(0);
        }
    }

    pub(super) fn copy_mode_key(&mut self, key: KeyEvent) {
        let Some(st) = self.copy.clone() else { return };
        if self.ws().active().is_none_or(|t| t.id != st.tab) {
            self.copy = None;
            return;
        }
        if self.search_key(&key) {
            return;
        }
        let Some(st) = self.copy.clone() else { return };
        let rows = self.active_session().map(|s| s.size().0).unwrap_or(self.pane.0);
        let page = i64::from(rows.max(2)) - 1;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let motion = match key.code {
            KeyCode::Left if ctrl => Some(Motion::WordPrev),
            KeyCode::Right if ctrl => Some(Motion::WordNext),
            KeyCode::Left | KeyCode::Char('h') => Some(Motion::Left),
            KeyCode::Right | KeyCode::Char('l') => Some(Motion::Right),
            KeyCode::Up | KeyCode::Char('k') => Some(Motion::Up(1)),
            KeyCode::Down | KeyCode::Char('j') => Some(Motion::Down(1)),
            KeyCode::Char('u') if ctrl => Some(Motion::Up(page / 2)),
            KeyCode::Char('d') if ctrl => Some(Motion::Down(page / 2)),
            KeyCode::Char('b') if ctrl => Some(Motion::Up(page)),
            KeyCode::Char('f') if ctrl => Some(Motion::Down(page)),
            KeyCode::PageUp => Some(Motion::Up(page)),
            KeyCode::PageDown => Some(Motion::Down(page)),
            KeyCode::Home | KeyCode::Char('0') | KeyCode::Char('^') => Some(Motion::LineStart),
            KeyCode::End | KeyCode::Char('$') => Some(Motion::LineEnd),
            KeyCode::Char('w') => Some(Motion::WordNext),
            KeyCode::Char('b') => Some(Motion::WordPrev),
            KeyCode::Char('g') => Some(Motion::Top),
            KeyCode::Char('G') => Some(Motion::Bottom),
            _ => None,
        };
        if let Some(m) = motion {
            // Shift + arrows, Home, End, PgUp, PgDn select, as in an editor.
            let shift = key.modifiers.contains(KeyModifiers::SHIFT)
                && matches!(
                    key.code,
                    KeyCode::Left
                        | KeyCode::Right
                        | KeyCode::Up
                        | KeyCode::Down
                        | KeyCode::Home
                        | KeyCode::End
                        | KeyCode::PageUp
                        | KeyCode::PageDown
                );
            match &self.selection {
                None if shift => {
                    self.selection = Some(Selection {
                        by_shift: true,
                        ..Selection::new(st.tab, st.cursor)
                    })
                }
                Some(sel) if sel.by_shift && !shift => self.selection = None,
                _ => {}
            }
            self.copy_move(st, m);
            return;
        }
        match key.code {
            KeyCode::Char('v') | KeyCode::Char(' ') | KeyCode::Char('V') => {
                let lines = key.code == KeyCode::Char('V');
                match &mut self.selection {
                    // Same kind again: drop it; the other kind: switch.
                    Some(sel) if sel.tab == st.tab && sel.lines == lines => self.selection = None,
                    Some(sel) if sel.tab == st.tab => sel.lines = lines,
                    _ => {
                        self.selection = Some(Selection {
                            lines,
                            ..Selection::new(st.tab, st.cursor)
                        })
                    }
                }
            }
            KeyCode::Char('/') => self.start_search(false),
            KeyCode::Char('?') => self.start_search(true),
            KeyCode::Char('c' | 'C') if ctrl => self.copy_selection_and_exit(st),
            KeyCode::Char('y') | KeyCode::Enter => self.copy_selection_and_exit(st),
            KeyCode::Esc if self.selection.is_some() => self.selection = None,
            KeyCode::Esc | KeyCode::Char('q') => self.exit_copy_mode(),
            _ => {
                // Any other bound shortcut leaves copy mode and does its thing.
                if let Some(a) = self.keymap.lookup(&key) {
                    if a == Action::Search {
                        self.start_search(true);
                        return;
                    }
                    self.exit_copy_mode();
                    if a != Action::CopyMode {
                        self.do_action(a);
                    }
                }
            }
        }
    }

    /// Copy the selection (the cursor's line, if nothing is selected) and leave.
    fn copy_selection_and_exit(&mut self, st: CopyState) {
        if self.selection.is_none() {
            self.selection = Some(Selection {
                lines: true,
                ..Selection::new(st.tab, st.cursor)
            });
        }
        if let Some(text) = self.selection_text() {
            self.copy_to_clipboard(&text);
        }
        self.exit_copy_mode();
    }

    fn copy_move(&mut self, mut st: CopyState, motion: Motion) {
        let Some(session) = self.active_session() else { return };
        let mut parser = session.parser.lock().unwrap_or_else(|e| e.into_inner());
        let (rows, cols) = parser.screen().size();
        let (rows, cols) = (i64::from(rows.get()), cols.get());
        let top = -(history_len(&mut parser) as i64);
        let (mut line, mut col) = st.cursor;
        match motion {
            Motion::Left => col = col.saturating_sub(1),
            Motion::Right => col = (col + 1).min(cols - 1),
            Motion::Up(n) => line -= n,
            Motion::Down(n) => line += n,
            Motion::LineStart => col = 0,
            Motion::LineEnd => {
                let cells = line_cells(&mut parser, line).map(|c| c.0).unwrap_or_default();
                col = cells.iter().rposition(|c| !blank(c)).unwrap_or(0) as u16;
            }
            Motion::Top => (line, col) = (top, 0),
            Motion::Bottom => {
                line = (0..rows)
                    .rev()
                    .find(|&l| line_cells(&mut parser, l).is_some_and(|(c, _)| c.iter().any(|c| !blank(c))))
                    .unwrap_or(0);
                col = 0;
            }
            Motion::WordNext => {
                // Past the rest of this word, then past blanks, across lines.
                let mut in_word = true;
                'outer: while let Some((cells, _)) = line_cells(&mut parser, line) {
                    while usize::from(col) < cells.len() {
                        let b = blank(&cells[usize::from(col)]);
                        if !b && !in_word {
                            break 'outer;
                        }
                        in_word &= !b;
                        col += 1;
                    }
                    if line + 1 >= rows {
                        col = cols - 1;
                        break;
                    }
                    line += 1;
                    col = 0;
                    in_word = false;
                }
            }
            Motion::WordPrev => {
                // Back over blanks, then to the start of the word before them.
                let mut seen_word = false;
                'outer: while let Some((cells, _)) = line_cells(&mut parser, line) {
                    let mut c = i64::from(col.min(cols - 1));
                    if !seen_word {
                        c -= 1;
                    }
                    while c >= 0 {
                        let b = blank(&cells[c as usize]);
                        if b && seen_word {
                            col = (c + 1) as u16;
                            break 'outer;
                        }
                        seen_word |= !b;
                        c -= 1;
                    }
                    if seen_word || line <= top {
                        col = 0;
                        break;
                    }
                    line -= 1;
                    col = cols;
                }
            }
        }
        drop(parser);
        st.cursor = (line, col);
        self.copy = Some(st);
        self.copy_goto((line, col));
    }

    /// Put the copy cursor at `pos` (clamped to the history and screen) and
    /// scroll the view just enough to show it.
    pub(super) fn copy_goto(&mut self, pos: Pos) {
        let Some(mut st) = self.copy.take() else { return };
        if let Some(session) = self.active_session() {
            let mut parser = session.parser.lock().unwrap_or_else(|e| e.into_inner());
            let (rows, cols) = parser.screen().size();
            let (rows, cols) = (i64::from(rows.get()), cols.get());
            let top = -(history_len(&mut parser) as i64);
            let line = pos.0.clamp(top, rows - 1);
            st.cursor = (line, pos.1.min(cols - 1));
            let scroll = parser.screen().scrollback() as i64;
            let scroll = if line < -scroll {
                -line
            } else if line >= rows - scroll {
                rows - 1 - line
            } else {
                scroll
            };
            parser.screen_mut().set_scrollback(scroll.max(0) as usize);
        }
        if let Some(sel) = self.selection.as_mut().filter(|s| s.tab == st.tab) {
            sel.head = st.cursor;
        }
        self.copy = Some(st);
    }
}
