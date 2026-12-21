//! Workspace Manager: browse, create, rename, delete and open workspaces.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};

use super::dialogs::{ConfirmAction, ConfirmState, WorkspaceFormState};
use super::input::{TextInput, tildify};
use crate::action::Action;
use crate::app::{App, Mode, ModeResult};
use crate::fuzzy;
use crate::model::ago;
use crate::pty::AgentStatus;

pub struct ManagerState {
    /// Index into the filtered list.
    pub selected: usize,
    pub filter: TextInput,
    pub filtering: bool,
}

impl ManagerState {
    pub fn new(active_ws: usize) -> ManagerState {
        ManagerState {
            selected: active_ws,
            filter: TextInput::default(),
            filtering: false,
        }
    }
}

/// (workspace index, matched char indices) in display order.
fn filtered(app: &App, s: &ManagerState) -> Vec<(usize, Vec<usize>)> {
    if s.filter.value.is_empty() {
        return (0..app.workspaces.len()).map(|i| (i, vec![])).collect();
    }
    fuzzy::rank(&s.filter.value, app.workspaces.iter().map(|w| w.name.as_str()))
}

pub fn handle_key(app: &mut App, s: &mut ManagerState, key: KeyEvent) -> ModeResult {
    let list = filtered(app, s);
    let selected_ws = list.get(s.selected.min(list.len().saturating_sub(1))).map(|(i, _)| *i);

    if app.keymap.lookup(&key) == Some(Action::WorkspaceManager) {
        return ModeResult::Close;
    }

    // Navigation keys work in both modes.
    match key.code {
        KeyCode::Up => {
            s.selected = s.selected.saturating_sub(1);
            return ModeResult::Keep;
        }
        KeyCode::Down => {
            s.selected = (s.selected + 1).min(list.len().saturating_sub(1));
            return ModeResult::Keep;
        }
        KeyCode::Enter => {
            if let Some(i) = selected_ws {
                app.switch_workspace(i);
                return ModeResult::Close;
            }
            return ModeResult::Keep;
        }
        _ => {}
    }

    if s.filtering {
        match key.code {
            KeyCode::Esc => {
                s.filtering = false;
                s.filter.set("");
            }
            _ => {
                if s.filter.handle(&key) {
                    s.selected = 0;
                }
            }
        }
        return ModeResult::Keep;
    }

    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => ModeResult::Close,
        KeyCode::Char('k') => {
            s.selected = s.selected.saturating_sub(1);
            ModeResult::Keep
        }
        KeyCode::Char('j') => {
            s.selected = (s.selected + 1).min(list.len().saturating_sub(1));
            ModeResult::Keep
        }
        KeyCode::Home | KeyCode::Char('g') => {
            s.selected = 0;
            ModeResult::Keep
        }
        KeyCode::End | KeyCode::Char('G') => {
            s.selected = list.len().saturating_sub(1);
            ModeResult::Keep
        }
        KeyCode::Char('/') => {
            s.filtering = true;
            ModeResult::Keep
        }
        KeyCode::Char('n') => ModeResult::Push(Mode::WorkspaceForm(WorkspaceFormState::new(app))),
        KeyCode::Char('e') | KeyCode::Char('r') => match selected_ws {
            Some(i) => ModeResult::Push(Mode::WorkspaceForm(WorkspaceFormState::edit(app, i))),
            None => ModeResult::Keep,
        },
        KeyCode::Char('d') | KeyCode::Delete => match selected_ws {
            Some(i) => {
                let w = &app.workspaces[i];
                let running = w.running_count();
                let msg = if running > 0 {
                    format!("Delete '{}' and stop {running} running process(es)?", w.name)
                } else {
                    format!("Delete workspace '{}'?", w.name)
                };
                if s.selected > 0 && s.selected + 1 >= list.len() {
                    s.selected -= 1;
                }
                ModeResult::Push(Mode::Confirm(ConfirmState::new(
                    "Delete workspace",
                    msg,
                    ConfirmAction::DeleteWorkspace(i),
                )))
            }
            None => ModeResult::Keep,
        },
        KeyCode::Char('s') => {
            let Some(i) = selected_ws else { return ModeResult::Keep };
            let w = &app.workspaces[i];
            let running = w.running_count();
            if running > 0 {
                ModeResult::Push(Mode::Confirm(ConfirmState::new(
                    "Stop workspace",
                    format!("Stop {running} running process(es) in '{}'? Tabs are kept.", w.name),
                    ConfirmAction::StopWorkspace(i),
                )))
            } else {
                if w.tabs.iter().any(|t| t.status == AgentStatus::Stopped) {
                    app.start_workspace(i);
                }
                ModeResult::Keep
            }
        }
        _ => ModeResult::Keep,
    }
}

pub fn render(f: &mut Frame, app: &App, s: &ManagerState) {
    let t = &app.theme;
    let area = super::overlay_area(crate::ui::overlay_screen(app, f.area()));
    let inner = super::dialog_frame(f, app, area, "Workspaces", true);
    let [body, footer] = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(inner);
    let [left, right] = Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)])
        .spacing(1)
        .areas(body);

    // Left: filter + list
    let [filter_area, list_area] = Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).areas(left);
    let fl = Rect::new(filter_area.x, filter_area.y, filter_area.width, 1);
    f.render_widget(
        Span::styled(
            " / ",
            Style::new().fg(if s.filtering { t.accent } else { t.muted }).bold(),
        ),
        fl,
    );
    s.filter.render(
        f,
        Rect::new(fl.x + 3, fl.y, fl.width.saturating_sub(3), 1),
        t,
        s.filtering,
        if s.filtering {
            "type to filter…"
        } else {
            "press / to filter"
        },
    );
    f.render_widget(
        Block::new()
            .borders(Borders::BOTTOM)
            .border_style(Style::new().fg(t.border)),
        Rect::new(filter_area.x, filter_area.y, filter_area.width, 2),
    );

    let list = filtered(app, s);
    let sel = s.selected.min(list.len().saturating_sub(1));
    let items: Vec<ListItem> = list
        .iter()
        .map(|(wi, matched)| {
            let w = &app.workspaces[*wi];
            let active = *wi == app.active_ws;
            let mut spans = vec![Span::styled(
                if active { "● " } else { "  " },
                Style::new().fg(t.accent),
            )];
            spans.extend(super::fuzzy_spans(&w.name, matched, Style::new().fg(t.fg), t));
            let n = w.tabs.len();
            let mut tail = format!("  {n} tab{}", if n == 1 { "" } else { "s" });
            let status = if w.needs_attention() {
                Span::styled(" !", Style::new().fg(t.warning).bold())
            } else if w.any_working() {
                Span::styled(
                    format!(" {}", super::SPINNER[(app.tick as usize) % super::SPINNER.len()]),
                    Style::new().fg(t.info),
                )
            } else if w.is_stopped() {
                tail.push_str(" · stopped");
                Span::raw("  ")
            } else {
                Span::raw("  ")
            };
            let used: usize = 2 + w.name.chars().count() + tail.chars().count() + 2;
            let pad = (list_area.width as usize).saturating_sub(used + 2);
            tail = format!("{}{}", " ".repeat(pad), tail);
            spans.push(Span::styled(tail, Style::new().fg(t.muted)));
            spans.push(status);
            ListItem::new(Line::from(spans))
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(sel));
    let empty = items.is_empty();
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(crate::ui::list_highlight(t))
            .highlight_symbol(crate::ui::LIST_SYMBOL),
        list_area,
        &mut state,
    );
    if empty {
        f.render_widget(
            Paragraph::new(Span::styled("  no matches", Style::new().fg(t.muted).italic())),
            list_area,
        );
    }

    // Right: preview
    let preview_block = Block::bordered()
        .border_type(super::border_type(app.cfg.appearance.border_style))
        .border_style(Style::new().fg(t.border))
        .title(Span::styled(" Preview ", Style::new().fg(t.muted)));
    let pinner = preview_block.inner(right);
    f.render_widget(preview_block, right);
    if let Some((wi, _)) = list.get(sel) {
        let w = &app.workspaces[*wi];
        let mut lines = vec![
            Line::from(Span::styled(w.name.clone(), Style::new().fg(t.fg).bold())),
            Line::from(Span::styled(
                format!(
                    "{} · created {}{}",
                    tildify(&w.root_dir),
                    ago(w.created_at),
                    if w.started { "" } else { " · not started" }
                ),
                Style::new().fg(t.muted),
            )),
            Line::from(""),
        ];
        let mut tabs_line = vec![Span::styled("tabs: ", Style::new().fg(t.muted))];
        if w.tabs.is_empty() {
            tabs_line.push(Span::styled("none", Style::new().fg(t.muted).italic()));
        }
        for (i, tab) in w.tabs.iter().enumerate() {
            let (icon, st) = super::status_icon(app, tab.status, tab.attention);
            tabs_line.push(Span::styled(icon, st));
            let title_style = if i == w.active_tab {
                Style::new().fg(t.fg).bold()
            } else {
                Style::new().fg(t.fg)
            };
            tabs_line.push(Span::styled(format!(" {}  ", tab.title), title_style));
        }
        lines.push(Line::from(tabs_line));
        let header_h = 5u16.min(pinner.height);
        f.render_widget(
            Paragraph::new(lines),
            Rect::new(pinner.x, pinner.y, pinner.width, header_h),
        );

        // Live snapshot of the active tab.
        if let Some(session) = w.active().and_then(|t| t.session.as_ref()) {
            if pinner.height > header_h + 2 {
                let snap_area = Rect::new(pinner.x, pinner.y + header_h, pinner.width, pinner.height - header_h);
                let snap_block = Block::new()
                    .borders(Borders::TOP)
                    .border_style(Style::new().fg(t.border));
                let snap_inner = snap_block.inner(snap_area);
                f.render_widget(snap_block, snap_area);
                let parser = session.parser.lock().unwrap_or_else(|e| e.into_inner());
                super::terminal_view::render_screen(f.buffer_mut(), snap_inner, parser.screen(), t);
            }
        }
    }

    crate::ui::footer(f, t, footer, &hints(app, s));
}

pub fn hints(app: &App, s: &ManagerState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    if s.filtering {
        return h(&[
            ("type", "to filter"),
            ("↑↓", "move"),
            ("Enter", "open"),
            ("Esc", "clear filter"),
        ]);
    }
    let list = filtered(app, s);
    let selected = list
        .get(s.selected.min(list.len().saturating_sub(1)))
        .map(|(i, _)| &app.workspaces[*i]);
    let mut v = h(&[("↑↓/jk", "move"), ("Enter", "open"), ("n", "new")]);
    if let Some(w) = selected {
        v.extend(h(&[("e", "edit"), ("d", "delete")]));
        if w.running_count() > 0 {
            v.extend(h(&[("s", "stop")]));
        } else if w.tabs.iter().any(|t| t.status == AgentStatus::Stopped) {
            v.extend(h(&[("s", "start")]));
        }
    }
    v.extend(h(&[("/", "filter"), ("Esc", "close")]));
    v
}
