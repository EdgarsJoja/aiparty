//! Mouse: select text in the terminal pane (copied on release) and wheel scrolling.

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use super::App;
use super::selection::{Selection, line_of};
use crate::ui;

/// Lines moved per wheel notch.
const WHEEL_LINES: usize = 3;

impl App {
    pub(super) fn on_mouse(&mut self, ev: MouseEvent) {
        // Overlays are keyboard-driven; the mouse only works on the pane.
        if !self.modes.is_empty() {
            return;
        }
        let inner = ui::main_layout(self.screen, self.cfg.appearance.show_status_bar).pane_inner;
        let inside = ev.column >= inner.x && ev.column < inner.right() && ev.row >= inner.y && ev.row < inner.bottom();
        // The pane cell under the pointer, clamped into the pane while dragging.
        let row = ev.row.clamp(inner.y, inner.bottom().saturating_sub(1)) - inner.y;
        let col = ev.column.clamp(inner.x, inner.right().saturating_sub(1)) - inner.x;
        let Some(tab) = self.ws().active() else { return };
        let tab_id = tab.id;
        let Some(session) = &tab.session else { return };
        let scroll = session.scrollback();
        let pos = (line_of(row, scroll), col);

        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.copy = None;
                self.selection = inside.then(|| Selection {
                    dragging: true,
                    ..Selection::new(tab_id, pos)
                });
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(sel) = self.selection.as_mut().filter(|s| s.dragging && s.tab == tab_id) {
                    sel.head = pos;
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some(sel) = self.selection.as_mut().filter(|s| s.dragging && s.tab == tab_id) else {
                    return;
                };
                sel.dragging = false;
                sel.head = pos;
                // A plain click, or only blanks: nothing to copy.
                let text = (sel.anchor != sel.head).then(|| self.selection_text()).flatten();
                match text {
                    Some(text) => self.copy_to_clipboard(&text),
                    None => self.selection = None,
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if inside => {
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
                    session.set_scrollback(if up {
                        scroll + WHEEL_LINES
                    } else {
                        scroll.saturating_sub(WHEEL_LINES)
                    });
                }
            }
            _ => {}
        }
    }
}
