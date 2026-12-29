//! Task board overlay: the workspace's shared tasks and claimed files.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};

use super::input::{TextInput, tildify};
use crate::app::{App, ModeResult};
use crate::collab::{Task, TaskState, Who};
use crate::model::ago;
use crate::notify::Level;

#[derive(Default)]
pub struct TasksState {
    selected: usize,
    /// The title of a task being added.
    pub adding: Option<TextInput>,
    /// The reviews of a task being changed.
    pub reviews: Option<(u64, TextInput)>,
}

/// Unfinished tasks in order, then the finished ones, newest first.
fn rows(app: &App) -> Vec<&Task> {
    let all = &app.ws().tasks.tasks;
    let done = |t: &&Task| t.state == TaskState::Done;
    let mut v: Vec<&Task> = all.iter().filter(|t| !done(t)).collect();
    v.extend(all.iter().rev().filter(done));
    v
}

pub fn hints(app: &App, s: &TasksState) -> Vec<super::Hint> {
    if s.adding.is_some() {
        return super::hints(&[("Enter", "add"), ("Esc", "cancel")]);
    }
    if s.reviews.is_some() {
        return super::hints(&[("Enter", "save"), ("Esc", "cancel")]);
    }
    let mut v = vec![];
    let list = rows(app);
    if list.len() > 1 {
        v.push(("↑↓", "select"));
    }
    v.push(("n", "new task"));
    if let Some(t) = list.get(s.selected.min(list.len().saturating_sub(1))) {
        if t.state != TaskState::Done {
            if t.is_stuck() {
                v.push(("r", "let it try again"));
            }
            v.push(("x", if !t.is_gated() { "mark done" } else { "accept" }));
            if t.state != TaskState::Review {
                v.push(("v", "reviews"));
            }
            if t.owner.is_some() {
                v.push(("u", "free it"));
            }
        }
        v.push(("d", "delete"));
    }
    v.push(("Esc", "close"));
    super::hints(&v)
}

pub fn handle_key(app: &mut App, s: &mut TasksState, key: KeyEvent) -> ModeResult {
    let wi = app.active_ws;
    if let Some(input) = &mut s.adding {
        match key.code {
            KeyCode::Esc => s.adding = None,
            KeyCode::Enter => {
                let title = input.value.clone();
                s.adding = None;
                if !title.trim().is_empty() {
                    let by = Who {
                        tab: None,
                        name: "the user".into(),
                    };
                    let _ = app.workspaces[wi].tasks.add(&title, "", vec![], None, by);
                    app.tasks_changed();
                }
            }
            _ => {
                input.handle(&key);
            }
        }
        return ModeResult::Keep;
    }
    if let Some((id, input)) = &mut s.reviews {
        match key.code {
            KeyCode::Esc => s.reviews = None,
            KeyCode::Enter => {
                let saved =
                    crate::roles::parse_list(&input.value).and_then(|r| app.workspaces[wi].tasks.set_reviews(*id, &r));
                match saved {
                    Ok(()) => {
                        s.reviews = None;
                        app.tasks_changed();
                    }
                    Err(e) => app.notifier.toast("Can't do that", &e, Level::Warning),
                }
            }
            _ => {
                input.handle(&key);
            }
        }
        return ModeResult::Keep;
    }
    let ids: Vec<u64> = rows(app).iter().map(|t| t.id).collect();
    s.selected = s.selected.min(ids.len().saturating_sub(1));
    let id = ids.get(s.selected).copied();
    let mut result = Ok(());
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return ModeResult::Close,
        KeyCode::Up | KeyCode::Char('k') => s.selected = s.selected.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => s.selected = (s.selected + 1).min(ids.len().saturating_sub(1)),
        KeyCode::Home | KeyCode::Char('g') => s.selected = 0,
        KeyCode::End | KeyCode::Char('G') => s.selected = ids.len().saturating_sub(1),
        KeyCode::Char('n') => s.adding = Some(TextInput::default()),
        KeyCode::Char('x') => {
            if let Some(id) = id {
                result = app.finish_task(wi, id, None, "").map(|_| ());
            }
        }
        KeyCode::Char('r') => {
            if let Some(id) = id {
                result = app.allow_rounds(wi, id);
            }
        }
        KeyCode::Char('v') => {
            let task = id.and_then(|id| app.workspaces[wi].tasks.get(id));
            if let Some(t) = task.filter(|t| !matches!(t.state, TaskState::Done | TaskState::Review)) {
                let now: Vec<&str> = t.reviews.iter().map(|r| r.role.as_str()).collect();
                s.reviews = Some((t.id, TextInput::new(now.join(", "))));
            }
        }
        KeyCode::Char('u') => {
            if let Some(id) = id {
                result = app.workspaces[wi].tasks.release(id, None);
                app.tasks_changed();
            }
        }
        KeyCode::Char('d') | KeyCode::Delete => {
            if let Some(id) = id {
                result = app.workspaces[wi].tasks.remove(id, None);
                app.tasks_changed();
            }
        }
        _ => {}
    }
    if let Err(e) = result {
        app.notifier.toast("Can't do that", &e, Level::Warning);
    }
    ModeResult::Keep
}

pub fn render(f: &mut Frame, app: &App, s: &TasksState) {
    let t = &app.theme;
    let ws = app.ws();
    let area = super::overlay_area(super::overlay_screen(app, f.area()));
    let inner = super::dialog_frame(f, app, area, &format!("Task board · {}", ws.name), true);
    let [body, footer] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    let [left, right] = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(body);
    let [detail_area, claims_area] =
        Layout::vertical([Constraint::Percentage(60), Constraint::Percentage(40)]).areas(right);
    let pane = |title: String, focused: bool| {
        Block::default()
            .borders(Borders::ALL)
            .border_type(super::border_type(app.cfg.appearance.border_style))
            .border_style(Style::new().fg(if focused { t.border_focused } else { t.border }))
            .title(Span::styled(
                format!(" {title} "),
                Style::new().fg(if focused { t.accent } else { t.muted }).bold(),
            ))
    };
    let muted = |text: &str| Line::from(Span::styled(format!("  {text}"), Style::new().fg(t.muted)));

    let list = rows(app);
    let open = list.iter().filter(|t| t.state != TaskState::Done).count();
    let block = pane(format!("Tasks ({open} open)"), true);
    let list_area = block.inner(left);
    f.render_widget(block, left);
    let typing = match (&s.adding, &s.reviews) {
        (Some(input), _) => Some((input, "title of the new task")),
        (_, Some((_, input))) => Some((input, "reviewed by: quality, security (empty = nobody)")),
        _ => None,
    };
    let list_area = match typing {
        Some((input, hint)) => {
            let row = Rect::new(list_area.x, list_area.y, list_area.width, 1.min(list_area.height));
            input.render(f, row, t, true, hint);
            Rect::new(
                list_area.x,
                list_area.y + row.height,
                list_area.width,
                list_area.height - row.height,
            )
        }
        None => list_area,
    };
    let selected = s.selected.min(list.len().saturating_sub(1));
    if list.is_empty() {
        let text = vec![
            Line::from(""),
            muted("No tasks yet. Press n to add one;"),
            muted("agents use: aiparty task add \"<title>\""),
        ];
        f.render_widget(Paragraph::new(text), list_area);
    } else {
        let items: Vec<ListItem> = list
            .iter()
            .map(|task| {
                let blocked = !ws.tasks.blocked_by(task).is_empty();
                let (icon, color) = match task.state {
                    TaskState::Done => ("✓", t.success),
                    TaskState::Claimed if task.is_stuck() => ("!", t.warning),
                    TaskState::Claimed => ("●", t.info),
                    TaskState::Review => ("◎", t.warning),
                    TaskState::Open if blocked => ("◌", t.muted),
                    TaskState::Open => ("○", t.accent),
                };
                let fg = if task.state == TaskState::Done { t.muted } else { t.fg };
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{icon} "), Style::new().fg(color)),
                    Span::styled(format!("#{} ", task.id), Style::new().fg(t.muted)),
                    Span::styled(task.title.clone(), Style::new().fg(fg).bold()),
                    Span::styled(format!("  {}", ws.tasks.status(task)), Style::new().fg(t.muted)),
                ]))
            })
            .collect();
        let mut state = ListState::default().with_selected(Some(selected));
        f.render_stateful_widget(
            List::new(items)
                .highlight_style(super::list_highlight(t))
                .highlight_symbol(super::LIST_SYMBOL),
            list_area,
            &mut state,
        );
    }

    let detail = list.get(selected).map(|task| ws.tasks.full(task)).unwrap_or_default();
    f.render_widget(
        Paragraph::new(detail)
            .style(Style::new().fg(t.fg))
            .wrap(Wrap { trim: false })
            .block(pane("Task".into(), false)),
        detail_area,
    );

    let claims: Vec<Line> = if ws.claims.is_empty() {
        vec![muted("No files are claimed.")]
    } else {
        ws.claims
            .iter()
            .map(|c| {
                let title = ws.tabs.iter().find(|tab| tab.id == c.tab).map_or("?", |tab| &tab.title);
                Line::from(vec![
                    Span::styled(format!(" {title}: "), Style::new().fg(t.accent).bold()),
                    Span::styled(tildify(std::path::Path::new(&c.path)), Style::new().fg(t.fg)),
                    Span::styled(format!("  {} {}", c.reason, ago(c.created)), Style::new().fg(t.muted)),
                ])
            })
            .collect()
    };
    f.render_widget(
        Paragraph::new(claims).block(pane(format!("Claimed files ({})", ws.claims.len()), false)),
        claims_area,
    );
    super::footer(f, t, footer, &hints(app, s));
}
