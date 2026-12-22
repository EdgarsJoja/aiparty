//! Mouse: the tab bar (click, drag to reorder, middle-click to close, wheel),
//! the panes (select text, copied on release; wheel scrolls; a click focuses
//! a split pane), toasts (click opens) and the overview (hover, click, wheel).

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use super::selection::{Selection, line_of};
use super::{App, Mode};
use crate::action::Action;
use crate::ui;

/// Lines moved per wheel notch.
const WHEEL_LINES: usize = 3;

fn contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

impl App {
    pub(super) fn on_mouse(&mut self, ev: MouseEvent) {
        let (x, y) = (ev.column, ev.row);
        let down = matches!(ev.kind, MouseEventKind::Down(_));
        // Toasts float over everything: a click on one acts on it.
        if down {
            if let Some(i) = ui::toast::at(self, self.screen, x, y) {
                match ev.kind {
                    MouseEventKind::Down(MouseButton::Left) => self.open_toast(i),
                    _ => self.notifier.dismiss(i),
                }
                return;
            }
        }
        match self.modes.last() {
            Some(Mode::Overview(_)) => return self.overview_mouse(ev),
            // Other overlays are keyboard-driven.
            Some(_) => return,
            None => {}
        }
        let layout = ui::main_layout(self.screen, &self.cfg.appearance);
        if self.tab_drag.is_some()
            || (contains(layout.tabbar, x, y) && self.selection.as_ref().is_none_or(|s| !s.dragging))
        {
            return self.tabbar_mouse(ev, layout.tabbar);
        }
        // The header's line opens the tab it is about.
        if let Some(h) = layout.header.filter(|h| down && contains(*h, x, y)) {
            let headline = ui::headline::headline(self);
            let mut line = ui::logo::headline_rect(h);
            line.width = line.width.min(headline.line().width() as u16);
            if ev.kind == MouseEventKind::Down(MouseButton::Left) && contains(line, x, y) {
                if let Some((wi, ti)) = headline.target {
                    self.goto_tab(wi, ti);
                }
            }
            return;
        }
        self.pane_mouse(ev, layout.pane);
    }

    fn tabbar_mouse(&mut self, ev: MouseEvent, bar: Rect) {
        let hits = ui::tabbar::hits(self, bar);
        let tab = hits.tab_at(ev.column);
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(ti) = tab {
                    let ws = self.active_ws;
                    self.goto_tab(ws, ti);
                    self.tab_drag = Some(ti);
                } else if ev.column >= hits.workspace.0 && ev.column < hits.workspace.0 + hits.workspace.1 {
                    self.do_action(Action::WorkspaceManager);
                } else if hits.more_left == Some(ev.column) {
                    self.do_action(Action::PrevTab);
                } else if hits.more_right == Some(ev.column) {
                    self.do_action(Action::NextTab);
                } else if ev.column >= hits.right.0 && ev.column < hits.right.0 + hits.right.1 {
                    // The other workspaces that need you, or the position.
                    let others = self
                        .workspaces
                        .iter()
                        .enumerate()
                        .any(|(i, w)| i != self.active_ws && w.needs_attention());
                    self.do_action(if others {
                        Action::NextNeedsInput
                    } else {
                        Action::WorkspaceManager
                    });
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                // Drag the tab along the bar: it moves one place at a time
                // (like Alt+Shift+←/→) until it is under the pointer.
                let (Some(from), Some(to)) = (self.tab_drag, tab) else {
                    return;
                };
                if from != to && self.ws().active_tab == from {
                    let step = if to > from { 1 } else { -1 };
                    let mut at = from;
                    while at != to {
                        self.ws_mut().move_active(step);
                        at = self.ws().active_tab;
                        if at == from {
                            break;
                        }
                    }
                    self.tab_drag = Some(at);
                    self.mark_state_dirty();
                }
            }
            MouseEventKind::Up(_) => self.tab_drag = None,
            MouseEventKind::Down(MouseButton::Middle) => {
                if let Some(ti) = tab {
                    let id = self.ws().tabs[ti].id;
                    self.request_close(id);
                }
            }
            MouseEventKind::ScrollUp => self.do_action(Action::PrevTab),
            MouseEventKind::ScrollDown => self.do_action(Action::NextTab),
            _ => {}
        }
    }

    fn pane_mouse(&mut self, ev: MouseEvent, pane: Rect) {
        let (x, y) = (ev.column, ev.row);
        let rects = ui::pane_rects(self.ws(), pane);
        let under = rects.iter().find(|(_, r)| contains(*r, x, y)).copied();
        // A click in another pane of the split view focuses it.
        if let (MouseEventKind::Down(_), Some((ti, _))) = (ev.kind, under) {
            if ti != self.ws().active_tab {
                let ws = self.active_ws;
                self.goto_tab(ws, ti);
            }
        }
        // The wheel scrolls the pane under the pointer, focused or not.
        if matches!(ev.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) {
            if let Some((ti, _)) = under {
                self.wheel(ti, ev.kind == MouseEventKind::ScrollUp);
            }
            return;
        }
        // Selecting: in the active tab's pane, clamped into it while dragging.
        let active = self.ws().active_tab;
        let Some(&(_, rect)) = rects.iter().find(|(ti, _)| *ti == active) else {
            return;
        };
        let inner = ui::pane_inner(rect);
        let inside = contains(inner, x, y);
        let row = y.clamp(inner.y, inner.bottom().saturating_sub(1)) - inner.y;
        let col = x.clamp(inner.x, inner.right().saturating_sub(1)) - inner.x;
        let Some(tab) = self.ws().active() else { return };
        let tab_id = tab.id;
        let Some(session) = &tab.session else { return };
        let pos = (line_of(row, session.scrollback()), col);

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
            _ => {}
        }
    }

    /// One wheel notch over tab `ti` of the active workspace.
    fn wheel(&mut self, ti: usize, up: bool) {
        let Some(session) = self.ws().tabs.get(ti).and_then(|t| t.session.as_ref()) else {
            return;
        };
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
            let scroll = session.scrollback();
            session.set_scrollback(if up {
                scroll + WHEEL_LINES
            } else {
                scroll.saturating_sub(WHEEL_LINES)
            });
        }
    }

    fn overview_mouse(&mut self, ev: MouseEvent) {
        let Some(Mode::Overview(mut s)) = self.modes.pop() else {
            return;
        };
        let card = ui::overview::card_at(self, &s, ev.column, ev.row);
        let mut close = false;
        match ev.kind {
            MouseEventKind::Moved => s.hover = card,
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(id) = card {
                    ui::overview::open_tab(self, id);
                    close = true;
                }
            }
            MouseEventKind::ScrollUp => ui::overview::scroll_selection(self, &mut s, -1),
            MouseEventKind::ScrollDown => ui::overview::scroll_selection(self, &mut s, 1),
            _ => {}
        }
        if !close {
            self.modes.push(Mode::Overview(s));
        }
    }
}
