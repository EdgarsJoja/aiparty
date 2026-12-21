//! Message board: the workspace's cross-tab message log (with approval) and
//! its shared notes.

use std::cell::Cell;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{App, Mode, ModeResult};
use crate::messaging::{Message, MsgState};
use crate::model::ago;
use crate::ui::dialogs::ComposeState;

pub struct BoardState {
    /// false = messages pane, true = notes pane
    pub notes: bool,
    /// Index into the messages, newest first.
    pub msg_sel: usize,
    /// Id of the selected message, so new arrivals don't move the selection.
    msg_id: Option<u64>,
    pub note_sel: usize,
    /// First visible line of the selected message.
    scroll: u16,
    /// Height of the message pane and its largest useful scroll, as last drawn.
    page: Cell<u16>,
    max_scroll: Cell<u16>,
}

impl BoardState {
    pub fn new(app: &App) -> Self {
        BoardState {
            notes: false,
            msg_sel: 0,
            msg_id: messages(app).first().map(|m| m.id),
            note_sel: 0,
            scroll: 0,
            page: Cell::new(1),
            max_scroll: Cell::new(0),
        }
    }

    /// Where the selected message is now, and how far it is scrolled. If it is
    /// gone, the message that took its place, from the top.
    fn selected(&self, msgs: &[&Message]) -> (usize, u16) {
        match msgs.iter().position(|m| Some(m.id) == self.msg_id) {
            Some(i) => (i, self.scroll),
            None => (self.msg_sel.min(msgs.len().saturating_sub(1)), 0),
        }
    }

    fn scroll_by(&mut self, lines: i32) {
        let to = i32::from(self.scroll) + lines;
        self.scroll = to.clamp(0, i32::from(self.max_scroll.get())) as u16;
    }

    /// A pane less one line, which stays visible for context.
    fn page_step(&self) -> i32 {
        i32::from(self.page.get()).saturating_sub(1).max(1)
    }
}

/// Messages of the active workspace, newest first.
fn messages(app: &App) -> Vec<&Message> {
    app.ws().messages.iter().rev().collect()
}

fn state_icon(m: &MsgState) -> &'static str {
    match m {
        MsgState::Queued => "⏳",
        MsgState::AwaitingApproval => "⚠",
        MsgState::InFlight => "↪",
        MsgState::Delivered => "✓",
        MsgState::Rejected | MsgState::Failed(_) => "✕",
    }
}

pub fn hints(app: &App, s: &BoardState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    let mut v = vec![];
    if s.notes {
        if !app.ws().notes.is_empty() {
            v.extend(h(&[("↑↓", "select"), ("d", "delete note")]));
        }
        v.extend(h(&[("Tab", "messages"), ("c", "compose"), ("Esc", "close")]));
        return v;
    }
    let msgs = messages(app);
    let selected = msgs.get(s.selected(&msgs).0);
    if msgs.len() > 1 {
        v.extend(h(&[("↑↓", "select")]));
    }
    match selected.map(|m| &m.state) {
        Some(MsgState::AwaitingApproval) => v.extend(h(&[("a", "approve"), ("x", "reject")])),
        Some(MsgState::Queued) => v.extend(h(&[("x", "cancel")])),
        _ => {}
    }
    if msgs.iter().filter(|m| m.state == MsgState::AwaitingApproval).count() > 1 {
        v.extend(h(&[("A", "approve all")]));
    }
    if s.max_scroll.get() > 0 {
        v.extend(h(&[("PgUp/PgDn", "scroll")]));
    }
    v.extend(h(&[("c", "compose"), ("Tab", "notes"), ("Esc", "close")]));
    v
}

pub fn handle_key(app: &mut App, s: &mut BoardState, key: KeyEvent) -> ModeResult {
    let wi = app.active_ws;
    let msgs = messages(app);
    let msg_count = msgs.len();
    (s.msg_sel, s.scroll) = s.selected(&msgs);
    s.msg_id = msgs.get(s.msg_sel).map(|m| m.id);
    s.scroll = s.scroll.min(s.max_scroll.get());
    let note_count = app.ws().notes.len();
    let (sel, count) = if s.notes {
        (&mut s.note_sel, note_count)
    } else {
        (&mut s.msg_sel, msg_count)
    };
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return ModeResult::Close,
        KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => s.notes = !s.notes,
        KeyCode::Up if !s.notes && key.modifiers.contains(KeyModifiers::SHIFT) => s.scroll_by(-1),
        KeyCode::Down if !s.notes && key.modifiers.contains(KeyModifiers::SHIFT) => s.scroll_by(1),
        KeyCode::PageUp if !s.notes => s.scroll_by(-s.page_step()),
        KeyCode::PageDown if !s.notes => s.scroll_by(s.page_step()),
        KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(count.saturating_sub(1)),
        KeyCode::Home | KeyCode::Char('g') => *sel = 0,
        KeyCode::End | KeyCode::Char('G') => *sel = count.saturating_sub(1),
        KeyCode::Char('c') => return ModeResult::Push(Mode::Compose(ComposeState::new(app))),
        KeyCode::Char('a') if !s.notes => {
            if let Some(id) = messages(app).get(s.msg_sel).map(|m| m.id) {
                app.set_message_state(wi, id, &[MsgState::AwaitingApproval], MsgState::Queued);
            }
        }
        KeyCode::Char('A') if !s.notes => {
            let ids: Vec<u64> = messages(app)
                .iter()
                .filter(|m| m.state == MsgState::AwaitingApproval)
                .map(|m| m.id)
                .collect();
            for id in ids {
                app.set_message_state(wi, id, &[MsgState::AwaitingApproval], MsgState::Queued);
            }
        }
        KeyCode::Char('x') if !s.notes => {
            if let Some(id) = messages(app).get(s.msg_sel).map(|m| m.id) {
                app.set_message_state(
                    wi,
                    id,
                    &[MsgState::AwaitingApproval, MsgState::Queued],
                    MsgState::Rejected,
                );
            }
        }
        KeyCode::Char('d') | KeyCode::Delete if s.notes => {
            let key = app.ws().notes.keys().nth(s.note_sel).cloned();
            if let Some(k) = key {
                app.ws_mut().notes.remove(&k);
                app.mark_state_dirty();
                s.note_sel = s.note_sel.min(note_count.saturating_sub(2));
            }
        }
        _ => {}
    }
    let id = messages(app).get(s.msg_sel).map(|m| m.id);
    if id != s.msg_id {
        s.msg_id = id;
        s.scroll = 0;
    }
    ModeResult::Keep
}

pub fn render(f: &mut Frame, app: &App, s: &BoardState) {
    let t = &app.theme;
    let area = super::overlay_area(crate::ui::overlay_screen(app, f.area()));
    let ws_name = app.ws().name.clone();
    let inner = super::dialog_frame(f, app, area, &format!("Message board · {ws_name}"), true);
    let [body, footer] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    let [left, right] = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(body);
    let [detail_area, notes_area] =
        Layout::vertical([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(right);

    let pane_block = |title: String, focused: bool| {
        Block::default()
            .borders(Borders::ALL)
            .border_type(super::border_type(app.cfg.appearance.border_style))
            .border_style(Style::new().fg(if focused { t.border_focused } else { t.border }))
            .title(Span::styled(
                format!(" {title} "),
                Style::new().fg(if focused { t.accent } else { t.muted }).bold(),
            ))
    };

    // Messages
    let msgs = messages(app);
    let (msg_sel, scroll) = s.selected(&msgs);
    let to_approve = msgs.iter().filter(|m| m.state == MsgState::AwaitingApproval).count();
    let title = if to_approve > 0 {
        format!("Messages ({}) · {to_approve} to approve", msgs.len())
    } else {
        format!("Messages ({})", msgs.len())
    };
    let block = pane_block(title, !s.notes);
    if msgs.is_empty() {
        let text = vec![
            Line::from(""),
            Line::from(Span::styled("  No messages yet.", Style::new().fg(t.muted))),
            Line::from(""),
            Line::from(Span::styled(
                "  Agents send them with: aiparty send \"<tab>\" \"<message>\"",
                Style::new().fg(t.muted),
            )),
            Line::from(Span::styled(
                "  or press c to write one yourself.",
                Style::new().fg(t.muted),
            )),
        ];
        f.render_widget(Paragraph::new(text).block(block), left);
    } else {
        let items: Vec<ListItem> = msgs
            .iter()
            .map(|m| {
                let color = match m.state {
                    MsgState::Queued | MsgState::InFlight => t.info,
                    MsgState::AwaitingApproval => t.warning,
                    MsgState::Delivered => t.success,
                    _ => t.error,
                };
                let from = match m.from {
                    None if m.raw => "aiparty".to_string(),
                    None => "you".to_string(),
                    Some(_) => m.reply_to.clone().unwrap_or_default(),
                };
                let first = m.body.lines().next().unwrap_or("").to_string();
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{} ", state_icon(&m.state)), Style::new().fg(color)),
                    Span::styled(format!("{:>4} ", ago(m.created)), Style::new().fg(t.muted)),
                    Span::styled(format!("{from} → {}", m.to_label), Style::new().fg(t.fg).bold()),
                    Span::styled(format!("  {first}"), Style::new().fg(t.muted)),
                ]))
            })
            .collect();
        let mut state = ListState::default().with_selected(Some(msg_sel));
        f.render_stateful_widget(
            List::new(items)
                .block(block)
                .highlight_style(crate::ui::list_highlight(t))
                .highlight_symbol(crate::ui::LIST_SYMBOL),
            left,
            &mut state,
        );
    }

    // Detail of the selected message
    let detail: Vec<Line> = match msgs.get(msg_sel) {
        Some(m) => {
            let mut v = vec![
                Line::from(vec![
                    Span::styled("From  ", Style::new().fg(t.muted)),
                    Span::styled(m.from_label.clone(), Style::new().fg(t.fg)),
                ]),
                Line::from(vec![
                    Span::styled("To    ", Style::new().fg(t.muted)),
                    Span::styled(m.to_label.clone(), Style::new().fg(t.fg)),
                ]),
                Line::from(vec![
                    Span::styled("State ", Style::new().fg(t.muted)),
                    Span::styled(m.state.describe(), Style::new().fg(t.fg)),
                ]),
            ];
            if m.state == MsgState::Queued {
                if let Some(why) = app.ws().wait_reason(m.to) {
                    v.push(Line::from(vec![
                        Span::styled("      ", Style::new().fg(t.muted)),
                        Span::styled(format!("waiting: {why}"), Style::new().fg(t.warning)),
                    ]));
                }
            }
            v.push(Line::from(""));
            v.extend(
                m.body
                    .lines()
                    .map(|l| Line::from(Span::styled(l.to_string(), Style::new().fg(t.fg)))),
            );
            v
        }
        None => vec![],
    };
    let detail = Paragraph::new(detail).wrap(Wrap { trim: false });
    let text_area = pane_block(String::new(), false).inner(detail_area);
    let total = detail.line_count(text_area.width).min(u16::MAX as usize) as u16;
    let max_scroll = total.saturating_sub(text_area.height);
    let scroll = scroll.min(max_scroll);
    s.page.set(text_area.height);
    s.max_scroll.set(max_scroll);
    let title = if max_scroll > 0 {
        format!("Message · {}–{} of {total}", scroll + 1, scroll + text_area.height)
    } else {
        "Message".into()
    };
    f.render_widget(pane_block(title, false), detail_area);
    f.render_widget(detail.scroll((scroll, 0)), text_area);

    // Notes
    let notes: Vec<(String, String)> = app.ws().notes.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let block = pane_block(format!("Notes ({})", notes.len()), s.notes);
    if notes.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled("  No notes yet.", Style::new().fg(t.muted))),
                Line::from(Span::styled(
                    "  aiparty note set <key> \"<value>\"",
                    Style::new().fg(t.muted),
                )),
            ])
            .block(block),
            notes_area,
        );
    } else if s.notes {
        // Focused: list keys, then the selected note's full text.
        let sel = s.note_sel.min(notes.len() - 1);
        let mut lines: Vec<Line> = notes
            .iter()
            .enumerate()
            .map(|(i, (k, v))| {
                let first = v.lines().next().unwrap_or("");
                let style = if i == sel {
                    Style::new().bg(t.selection_bg).fg(t.selection_fg)
                } else {
                    Style::new().fg(t.fg)
                };
                Line::from(vec![
                    Span::styled(if i == sel { "▌" } else { " " }, Style::new().fg(t.accent)),
                    Span::styled(format!("{k}: "), style.bold()),
                    Span::styled(first.to_string(), style),
                ])
            })
            .collect();
        lines.push(Line::from(Span::styled(
            "─".repeat(notes_area.width.saturating_sub(2) as usize),
            Style::new().fg(t.border),
        )));
        lines.extend(
            notes[sel]
                .1
                .lines()
                .map(|l| Line::from(Span::styled(l.to_string(), Style::new().fg(t.fg)))),
        );
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }).block(block),
            notes_area,
        );
    } else {
        let lines: Vec<Line> = notes
            .iter()
            .map(|(k, v)| {
                Line::from(vec![
                    Span::styled(format!(" {k}: "), Style::new().fg(t.accent).bold()),
                    Span::styled(v.lines().next().unwrap_or("").to_string(), Style::new().fg(t.fg)),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(lines).block(block), notes_area);
    }

    crate::ui::footer(f, t, footer, &hints(app, s));
}
