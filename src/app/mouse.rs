//! Mouse: select text in the terminal pane (copied on release) and wheel scrolling.

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use super::App;
use crate::event::TabId;
use crate::notify::Level;
use crate::ui;

/// Lines moved per wheel notch.
const WHEEL_LINES: usize = 3;

/// A text selection in the active tab's pane, in screen (row, col) cells.
#[derive(Debug, Clone)]
pub struct Selection {
    pub tab: TabId,
    /// The scrollback offset it was made at; it isn't shown at another one.
    pub scroll: usize,
    pub anchor: (u16, u16),
    pub head: (u16, u16),
    pub dragging: bool,
}

impl Selection {
    /// Start and end, in reading order.
    pub fn bounds(&self) -> ((u16, u16), (u16, u16)) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn contains(&self, row: u16, col: u16) -> bool {
        let (start, end) = self.bounds();
        start <= (row, col) && (row, col) <= end
    }
}

/// The selected text: whole rows between the ends, trailing blanks trimmed.
pub fn selected_text(screen: &vt100::Screen, sel: &Selection) -> String {
    let ((r0, c0), (r1, c1)) = sel.bounds();
    // contents_between's end column is exclusive.
    let text = screen.contents_between(r0, c0, r1, c1.saturating_add(1));
    let lines: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    lines.join("\n")
}

impl App {
    pub(super) fn on_mouse(&mut self, ev: MouseEvent) {
        // Overlays are keyboard-driven; the mouse only works on the pane.
        if !self.modes.is_empty() {
            return;
        }
        let inner = ui::main_layout(self.screen, self.cfg.appearance.show_status_bar).pane_inner;
        let inside = ev.column >= inner.x && ev.column < inner.right() && ev.row >= inner.y && ev.row < inner.bottom();
        // The pane cell under the pointer, clamped into the pane while dragging.
        let cell = (
            ev.row.clamp(inner.y, inner.bottom().saturating_sub(1)) - inner.y,
            ev.column.clamp(inner.x, inner.right().saturating_sub(1)) - inner.x,
        );
        // Worked on locally: `session` below borrows `self`.
        let mut selection = self.selection.take();
        let Some(tab) = self.ws().active() else { return };
        let tab_id = tab.id;
        let Some(session) = &tab.session else {
            self.selection = selection;
            return;
        };
        let mut copied = None;

        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                selection = inside.then(|| Selection {
                    tab: tab_id,
                    scroll: session.scrollback(),
                    anchor: cell,
                    head: cell,
                    dragging: true,
                });
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(sel) = selection.as_mut().filter(|s| s.dragging && s.tab == tab_id) {
                    sel.head = cell;
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(sel) = selection.as_mut().filter(|s| s.dragging && s.tab == tab_id) {
                    sel.dragging = false;
                    sel.head = cell;
                    let text = {
                        let parser = session.parser.lock().unwrap_or_else(|e| e.into_inner());
                        selected_text(parser.screen(), sel)
                    };
                    // A plain click, or only blanks: nothing to copy.
                    if sel.anchor == sel.head || text.trim().is_empty() {
                        selection = None;
                    } else {
                        copied = Some(text);
                    }
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if inside => {
                selection = None;
                let up = ev.kind == MouseEventKind::ScrollUp;
                let alt = session
                    .parser
                    .lock()
                    .map(|p| p.screen().alternate_screen())
                    .unwrap_or(false);
                if alt {
                    // Full-screen apps have no scrollback: send arrow keys, as
                    // terminals do in their "alternate scroll" mode.
                    let key = match (up, session.application_cursor()) {
                        (true, true) => "\x1bOA",
                        (true, false) => "\x1b[A",
                        (false, true) => "\x1bOB",
                        (false, false) => "\x1b[B",
                    };
                    session.write(key.repeat(WHEEL_LINES).as_bytes());
                } else {
                    let cur = session.scrollback();
                    session.set_scrollback(if up {
                        cur + WHEEL_LINES
                    } else {
                        cur.saturating_sub(WHEEL_LINES)
                    });
                }
            }
            _ => {}
        }
        self.selection = selection;
        if let Some(text) = copied {
            crate::clipboard::copy(&text);
            let lines = text.lines().count();
            let what = if lines == 1 {
                format!("{} characters", text.chars().count())
            } else {
                format!("{lines} lines")
            };
            self.notifier.toast("Copied", &what, Level::Info);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    fn sel(anchor: (u16, u16), head: (u16, u16)) -> Selection {
        Selection {
            tab: 1,
            scroll: 0,
            anchor,
            head,
            dragging: false,
        }
    }

    #[test]
    fn copies_only_the_selected_cells() {
        let mut p = vt100::Parser::new(NonZeroU16::new(4).unwrap(), NonZeroU16::new(12).unwrap(), 0);
        p.process(b"hello world\r\nsecond   \r\nthird line");
        // backwards drag from the middle of row 2 to the middle of row 0
        assert_eq!(selected_text(p.screen(), &sel((2, 4), (0, 6))), "world\nsecond\nthird");
        assert_eq!(selected_text(p.screen(), &sel((0, 0), (0, 4))), "hello");
        let s = sel((0, 2), (1, 1));
        assert!(s.contains(0, 11) && s.contains(1, 0) && !s.contains(1, 2) && !s.contains(0, 1));
    }
}
