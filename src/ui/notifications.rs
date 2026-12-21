//! Notification log: every toast and notification, newest first, so ones that
//! vanished (or were held back by do-not-disturb) can be read later.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};

use crate::action::Action;
use crate::app::{App, ModeResult};
use crate::model::ago;
use crate::notify::{Level, LogEntry};

#[derive(Default)]
pub struct NotificationsState {
    /// Index into the log, newest first.
    pub sel: usize,
}

fn entries(app: &App) -> Vec<&LogEntry> {
    app.notifier.log.iter().rev().collect()
}

pub fn handle_key(app: &mut App, s: &mut NotificationsState, key: KeyEvent) -> ModeResult {
    if app.keymap.lookup(&key) == Some(Action::NotificationLog) {
        return ModeResult::Close;
    }
    let count = app.notifier.log.len();
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return ModeResult::Close,
        KeyCode::Up | KeyCode::Char('k') => s.sel = s.sel.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => s.sel = (s.sel + 1).min(count.saturating_sub(1)),
        KeyCode::PageUp => s.sel = s.sel.saturating_sub(10),
        KeyCode::PageDown => s.sel = (s.sel + 10).min(count.saturating_sub(1)),
        KeyCode::Home | KeyCode::Char('g') => s.sel = 0,
        KeyCode::End | KeyCode::Char('G') => s.sel = count.saturating_sub(1),
        KeyCode::Char('C') => {
            app.notifier.log.clear();
            s.sel = 0;
        }
        _ => {}
    }
    // Anything that arrives while the log is open counts as read.
    app.notifier.unread = 0;
    ModeResult::Keep
}

pub fn render(f: &mut Frame, app: &App, s: &NotificationsState) {
    let t = &app.theme;
    let area = super::overlay_area(crate::ui::overlay_screen(app, f.area()));
    let inner = super::dialog_frame(f, app, area, "Notifications", true);
    let [body, footer] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    let [list_area, detail_area] =
        Layout::vertical([Constraint::Percentage(65), Constraint::Percentage(35)]).areas(body);
    let pane = |title: String| {
        Block::default()
            .borders(Borders::ALL)
            .border_type(super::border_type(app.cfg.appearance.border_style))
            .border_style(Style::new().fg(t.border))
            .title(Span::styled(format!(" {title} "), Style::new().fg(t.muted).bold()))
    };
    let style_of = |l: Level| match l {
        Level::Info => (t.info, "ℹ"),
        Level::Success => (t.success, "✔"),
        Level::Warning => (t.warning, "!"),
        Level::Error => (t.error, "✕"),
    };

    let list = entries(app);
    let sel = s.sel.min(list.len().saturating_sub(1));
    if list.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  No notifications yet. Toasts and agent alerts are kept here.",
                    Style::new().fg(t.muted),
                )),
            ])
            .block(pane("Log (0)".into())),
            list_area,
        );
    } else {
        let items: Vec<ListItem> = list
            .iter()
            .map(|e| {
                let (color, icon) = style_of(e.level);
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{icon} "), Style::new().fg(color).bold()),
                    Span::styled(format!("{:>8} ", ago(e.at)), Style::new().fg(t.muted)),
                    Span::styled(e.title.clone(), Style::new().fg(t.fg).bold()),
                    Span::styled(
                        format!("  {}", e.body.lines().next().unwrap_or("")),
                        Style::new().fg(t.muted),
                    ),
                ]))
            })
            .collect();
        let mut state = ListState::default().with_selected(Some(sel));
        f.render_stateful_widget(
            List::new(items)
                .block(pane(format!("Log ({})", list.len())))
                .highlight_style(crate::ui::list_highlight(t))
                .highlight_symbol(crate::ui::LIST_SYMBOL),
            list_area,
            &mut state,
        );
    }

    let detail: Vec<Line> = match list.get(sel) {
        Some(e) => {
            let (color, _) = style_of(e.level);
            let mut v = vec![
                Line::from(Span::styled(e.title.clone(), Style::new().fg(color).bold())),
                Line::from(vec![
                    Span::styled("When  ", Style::new().fg(t.muted)),
                    Span::styled(ago(e.at), Style::new().fg(t.fg)),
                ]),
                Line::from(vec![
                    Span::styled("Via   ", Style::new().fg(t.muted)),
                    Span::styled(e.via.clone(), Style::new().fg(t.fg)),
                ]),
                Line::from(""),
            ];
            v.extend(
                e.body
                    .lines()
                    .map(|l| Line::from(Span::styled(l.to_string(), Style::new().fg(t.fg)))),
            );
            v
        }
        None => vec![],
    };
    f.render_widget(
        Paragraph::new(detail)
            .wrap(Wrap { trim: false })
            .block(pane("Detail".into())),
        detail_area,
    );

    crate::ui::footer(f, t, footer, &hints(app, s));
}

pub fn hints(app: &App, _s: &NotificationsState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    if entries(app).is_empty() {
        return h(&[("Esc", "close")]);
    }
    h(&[
        ("↑↓", "select"),
        ("g/G", "newest/oldest"),
        ("C", "clear"),
        ("Esc", "close"),
    ])
}
