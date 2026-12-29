//! The New tab dialog (Alt+T) and the Change agent dialog (Alt+A), which share the profile list.

use super::*;

pub struct NewTabState {
    pub filter: TextInput,
    pub cwd: TextInput,
    pub selected: usize,
    /// Branch of a new git worktree for the tab (empty = none).
    pub branch: TextInput,
    pub role: TextInput,
    /// 0 = profile list (typing filters), 1 = cwd field, 2 = browse button,
    /// 3 = worktree branch, 4 = role
    pub focus: usize,
    pub error: Option<String>,
}

impl NewTabState {
    pub fn new(cwd: &Path) -> NewTabState {
        NewTabState {
            filter: TextInput::default(),
            cwd: TextInput::new(tildify(cwd)),
            branch: TextInput::default(),
            role: TextInput::default(),
            selected: 0,
            focus: 0,
            error: None,
        }
    }

    pub fn focused_input(&mut self) -> Option<&mut TextInput> {
        match self.focus {
            0 => Some(&mut self.filter),
            1 => Some(&mut self.cwd),
            3 => Some(&mut self.branch),
            4 => Some(&mut self.role),
            _ => None,
        }
    }

    pub fn set_picked_dir(&mut self, p: &Path) {
        self.cwd.set(tildify(p));
        self.error = None;
        self.focus = 0;
    }
}

const FIELDS: usize = 5;

fn profile_matches(app: &App, filter: &str) -> Vec<(usize, Vec<usize>)> {
    fuzzy::rank(filter, app.cfg.profiles.iter().map(|p| p.name.as_str()))
}

pub fn handle_new_tab(app: &mut App, s: &mut NewTabState, key: KeyEvent) -> ModeResult {
    let matches = profile_matches(app, &s.filter.value);
    if is_ctrl_o(&key) {
        return open_picker(&s.cwd.value);
    }
    match key.code {
        KeyCode::Esc => return ModeResult::Close,
        KeyCode::Up if s.focus == 0 => s.selected = s.selected.saturating_sub(1),
        KeyCode::Down if s.focus == 0 => s.selected = (s.selected + 1).min(matches.len().saturating_sub(1)),
        KeyCode::Up => s.focus -= 1,
        KeyCode::Down => s.focus = (s.focus + 1).min(FIELDS - 1),
        KeyCode::BackTab => s.focus = (s.focus + FIELDS - 1) % FIELDS,
        KeyCode::Tab => {
            if s.focus == 1 {
                if let Some(c) = complete_dir(&s.cwd.value) {
                    s.cwd.set(c);
                    return ModeResult::Keep;
                }
            }
            if s.focus == 4 {
                if let Some(r) = crate::roles::complete(&s.role.value) {
                    s.role.set(r);
                    return ModeResult::Keep;
                }
            }
            s.focus = (s.focus + 1) % FIELDS;
        }
        KeyCode::Enter | KeyCode::Char(' ') if s.focus == 2 => return open_picker(&s.cwd.value),
        KeyCode::Enter => {
            let Some((pi, _)) = matches.get(s.selected) else {
                s.error = Some("no matching profile".into());
                return ModeResult::Keep;
            };
            let cwd = match validate_dir(&s.cwd.value) {
                Ok(p) => p,
                Err(e) => {
                    s.error = Some(e);
                    s.focus = 1;
                    return ModeResult::Keep;
                }
            };
            let profile = app.cfg.profiles[*pi].name.clone();
            let ws = app.active_ws;
            let branch = s.branch.value.trim();
            if !branch.is_empty() {
                let request = NewWorktreeTab {
                    workspace: app.ws().name.clone(),
                    profile,
                    role: s.role.value.clone(),
                    branch: branch.to_string(),
                    shown: app.ws().active().map(|t| t.id),
                };
                app.open_in_worktree(request, cwd);
                return ModeResult::Close;
            }
            let idx = app.spawn_tab_as(ws, &profile, cwd, &s.role.value);
            app.goto_tab(ws, idx);
            return ModeResult::Close;
        }
        _ => {
            let focus = s.focus;
            if let Some(i) = s.focused_input() {
                if i.handle(&key) {
                    s.error = None;
                    if focus == 0 {
                        s.selected = 0;
                    }
                }
            }
        }
    }
    ModeResult::Keep
}

pub fn render_new_tab(f: &mut Frame, app: &App, s: &NewTabState) {
    let t = &app.theme;
    let n = app.cfg.profiles.len() as u16;
    let area = crate::ui::centered(crate::ui::overlay_screen(app, f.area()), 64, (n + 14).min(28));
    let inner = crate::ui::dialog_frame(f, app, area, "New tab", true);
    let [
        filter_area,
        list_area,
        cwd_area,
        browse_area,
        branch_area,
        role_area,
        err_area,
        footer,
    ] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(2),
        Constraint::Length(3),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    field(
        f,
        app,
        filter_area,
        "Agent profile",
        &s.filter,
        s.focus == 0,
        "type to filter…",
    );
    let matches = profile_matches(app, &s.filter.value);
    let items = profile_items(app, &matches, None);
    let mut state = ListState::default().with_selected(Some(s.selected.min(matches.len().saturating_sub(1))));
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(crate::ui::list_highlight(t))
            .highlight_symbol(crate::ui::LIST_SYMBOL),
        list_area,
        &mut state,
    );
    field(
        f,
        app,
        Rect::new(cwd_area.x, cwd_area.y + 1, cwd_area.width, 2),
        "Working directory",
        &s.cwd,
        s.focus == 1,
        "",
    );
    browse_button(f, app, browse_area, s.focus == 2);
    let (focus, hint) = (s.focus == 3, "own git worktree on this branch");
    inline_field(f, app, branch_area, "New branch", &s.branch, focus, hint);
    let hint = "quality, security, … or what the tab is for";
    inline_field(f, app, role_area, "Role", &s.role, s.focus == 4, hint);
    match role_note(&s.role.value) {
        Some(n) if s.error.is_none() && s.focus == 4 => f.render_widget(
            Paragraph::new(Span::styled(n, Style::new().fg(t.muted).italic())),
            err_area,
        ),
        _ => error_line(f, app, err_area, &s.error),
    }
    crate::ui::footer(f, t, footer, &new_tab_hints(s));
}

pub fn new_tab_hints(s: &NewTabState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    match s.focus {
        0 => h(&[
            ("type", "to filter"),
            ("↑↓", "choose"),
            ("Enter", "open"),
            ("Tab", "folder"),
            ("Ctrl+O", "browse"),
            ("Esc", "cancel"),
        ]),
        1 => h(&[
            ("Enter", "open"),
            ("Tab", "complete / next"),
            ("↑↓", "field"),
            ("Ctrl+O", "browse"),
            ("Esc", "cancel"),
        ]),
        4 => h(&[
            ("Enter", "open"),
            ("Tab", "complete / next"),
            ("↑↓", "field"),
            ("Esc", "cancel"),
        ]),
        3 => h(&[("Enter", "open"), ("Tab", "next"), ("↑↓", "field"), ("Esc", "cancel")]),
        _ => h(&[("Enter", "browse"), ("Tab", "next"), ("↑", "field"), ("Esc", "cancel")]),
    }
}

pub fn change_agent_hints() -> Vec<crate::ui::Hint> {
    crate::ui::hints(&[
        ("type", "to filter"),
        ("↑↓", "choose"),
        ("Enter", "change"),
        ("Esc", "cancel"),
    ])
}

/// Rows of a filtered profile list (icon, highlighted name, command).
fn profile_items<'a>(app: &App, matches: &[(usize, Vec<usize>)], current: Option<&str>) -> Vec<ListItem<'a>> {
    let t = &app.theme;
    let name_w = app
        .cfg
        .profiles
        .iter()
        .map(|p| p.name.chars().count())
        .max()
        .unwrap_or(0);
    matches
        .iter()
        .map(|(pi, hl)| {
            let p = &app.cfg.profiles[*pi];
            let mut spans = vec![Span::styled(format!("  {} ", p.icon), Style::new().fg(t.accent))];
            spans.extend(crate::ui::fuzzy_spans(&p.name, hl, Style::new().fg(t.fg), t));
            spans.push(Span::raw(" ".repeat(name_w.saturating_sub(p.name.chars().count()))));
            let cmd = if p.command.is_empty() {
                app.cfg.shell()
            } else {
                format!("{} {}", p.command, p.args.join(" "))
            };
            spans.push(Span::styled(format!("   {}", cmd.trim()), Style::new().fg(t.muted)));
            if current == Some(p.name.as_str()) {
                spans.push(Span::styled("  (current)", Style::new().fg(t.info).italic()));
            }
            ListItem::new(Line::from(spans))
        })
        .collect()
}

// ------------------------------------------------------------- change agent

pub struct ChangeAgentState {
    pub tab: TabId,
    pub current: String,
    pub filter: TextInput,
    pub selected: usize,
}

impl ChangeAgentState {
    pub fn new(app: &App, tab: TabId, current: &str) -> ChangeAgentState {
        let selected = app.cfg.profiles.iter().position(|p| p.name == current).unwrap_or(0);
        ChangeAgentState {
            tab,
            current: current.to_string(),
            filter: TextInput::default(),
            selected,
        }
    }
}

pub fn handle_change_agent(app: &mut App, s: &mut ChangeAgentState, key: KeyEvent) -> ModeResult {
    let matches = profile_matches(app, &s.filter.value);
    match key.code {
        KeyCode::Esc => return ModeResult::Close,
        KeyCode::Up => s.selected = s.selected.saturating_sub(1),
        KeyCode::Down => s.selected = (s.selected + 1).min(matches.len().saturating_sub(1)),
        KeyCode::Enter => {
            let Some((pi, _)) = matches.get(s.selected) else {
                return ModeResult::Keep;
            };
            let pi = *pi;
            if app.cfg.profiles[pi].name == s.current {
                return ModeResult::Close;
            }
            let Some((wi, ti)) = app.locate(s.tab) else {
                return ModeResult::Close;
            };
            let tab = &app.workspaces[wi].tabs[ti];
            if tab.is_running() && app.cfg.general.confirm_close_running {
                let msg = format!(
                    "Restart '{}' as {}? The running process will be killed.",
                    tab.title, app.cfg.profiles[pi].name
                );
                return ModeResult::Push(Mode::Confirm(ConfirmState::new(
                    "Change agent",
                    msg,
                    ConfirmAction::ChangeAgent(s.tab, pi),
                )));
            }
            app.change_agent(s.tab, pi);
            return ModeResult::Close;
        }
        _ => {
            if s.filter.handle(&key) {
                s.selected = 0;
            }
        }
    }
    ModeResult::Keep
}

pub fn render_change_agent(f: &mut Frame, app: &App, s: &ChangeAgentState) {
    let t = &app.theme;
    let n = app.cfg.profiles.len() as u16;
    let area = crate::ui::centered(crate::ui::overlay_screen(app, f.area()), 64, (n + 8).min(24));
    let inner = crate::ui::dialog_frame(f, app, area, "Change agent", true);
    let [filter_area, list_area, note_area, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(2),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    field(f, app, filter_area, "Agent profile", &s.filter, true, "type to filter…");
    let matches = profile_matches(app, &s.filter.value);
    let items = profile_items(app, &matches, Some(&s.current));
    let mut state = ListState::default().with_selected(Some(s.selected.min(matches.len().saturating_sub(1))));
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(crate::ui::list_highlight(t))
            .highlight_symbol(crate::ui::LIST_SYMBOL),
        list_area,
        &mut state,
    );
    f.render_widget(
        Paragraph::new(Span::styled(
            "The tab restarts with the chosen agent in its current folder.",
            Style::new().fg(t.muted).italic(),
        )),
        note_area,
    );
    crate::ui::footer(f, t, footer, &change_agent_hints());
}
