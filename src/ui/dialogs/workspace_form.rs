//! The New / Edit workspace form.

use super::*;

pub struct WorkspaceFormState {
    /// Some(index) when editing an existing workspace.
    pub editing: Option<usize>,
    pub name: TextInput,
    pub dir: TextInput,
    pub profiles: Vec<(String, bool)>,
    pub list_sel: usize,
    /// When editing: move tabs that used the old root to the new root.
    pub move_tabs: bool,
    /// Require approval for agent messages here (None = global setting).
    pub approval: Option<bool>,
    /// 0 name, 1 dir, 2 browse button, 3 approval, 4 checklist (new) / move-tabs toggle (edit)
    pub focus: usize,
    pub error: Option<String>,
}

const FORM_STOPS: usize = 5;
const APPROVAL_STOP: usize = 3;
const LAST_STOP: usize = 4;

fn cycle_approval(v: Option<bool>) -> Option<bool> {
    match v {
        None => Some(true),
        Some(true) => Some(false),
        Some(false) => None,
    }
}

impl WorkspaceFormState {
    pub fn new(app: &App) -> WorkspaceFormState {
        let default = app.default_profile();
        WorkspaceFormState {
            editing: None,
            name: TextInput::default(),
            dir: TextInput::new(tildify(&app.default_dir())),
            profiles: app
                .cfg
                .profiles
                .iter()
                .map(|p| (p.name.clone(), p.name == default))
                .collect(),
            list_sel: 0,
            move_tabs: true,
            approval: None,
            focus: 0,
            error: None,
        }
    }

    pub fn edit(app: &App, idx: usize) -> WorkspaceFormState {
        let w = &app.workspaces[idx];
        WorkspaceFormState {
            editing: Some(idx),
            name: TextInput::new(&w.name),
            dir: TextInput::new(tildify(&w.root_dir)),
            profiles: vec![],
            list_sel: 0,
            move_tabs: true,
            approval: w.approval,
            focus: 0,
            error: None,
        }
    }

    pub fn focused_input(&mut self) -> Option<&mut TextInput> {
        match self.focus {
            0 => Some(&mut self.name),
            1 => Some(&mut self.dir),
            _ => None,
        }
    }

    pub fn set_picked_dir(&mut self, p: &Path) {
        self.dir.set(tildify(p));
        self.error = None;
        self.focus = 0;
    }
}

pub fn handle_workspace_form(app: &mut App, s: &mut WorkspaceFormState, key: KeyEvent) -> ModeResult {
    let editing = s.editing.is_some();
    if is_ctrl_o(&key) {
        return open_picker(&s.dir.value);
    }
    match key.code {
        KeyCode::Esc => return ModeResult::Close,
        KeyCode::Tab => {
            if s.focus == 1 {
                if let Some(c) = complete_dir(&s.dir.value) {
                    s.dir.set(c);
                    return ModeResult::Keep;
                }
            }
            s.focus = (s.focus + 1) % FORM_STOPS;
        }
        KeyCode::BackTab => s.focus = (s.focus + FORM_STOPS - 1) % FORM_STOPS,
        KeyCode::Enter | KeyCode::Char(' ') if s.focus == 2 => return open_picker(&s.dir.value),
        KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if s.focus == APPROVAL_STOP => {
            s.approval = cycle_approval(s.approval)
        }
        // Last stop: tab checklist (new) or move-tabs toggle (edit).
        KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if s.focus == LAST_STOP && editing => {
            s.move_tabs = !s.move_tabs
        }
        KeyCode::Up if s.focus == LAST_STOP && !editing && s.list_sel > 0 => s.list_sel -= 1,
        KeyCode::Down if s.focus == LAST_STOP && !editing => {
            s.list_sel = (s.list_sel + 1).min(s.profiles.len().saturating_sub(1))
        }
        KeyCode::Char('k') if s.focus == LAST_STOP && !editing => s.list_sel = s.list_sel.saturating_sub(1),
        KeyCode::Char('j') if s.focus == LAST_STOP && !editing => {
            s.list_sel = (s.list_sel + 1).min(s.profiles.len().saturating_sub(1))
        }
        KeyCode::Char(' ') if s.focus == LAST_STOP => {
            if let Some(p) = s.profiles.get_mut(s.list_sel) {
                p.1 = !p.1;
            }
        }
        KeyCode::Up => s.focus = s.focus.saturating_sub(1),
        KeyCode::Down => s.focus = (s.focus + 1).min(FORM_STOPS - 1),
        KeyCode::Enter => return submit_workspace_form(app, s),
        _ => {
            if let Some(i) = s.focused_input() {
                if i.handle(&key) {
                    s.error = None;
                }
            }
        }
    }
    ModeResult::Keep
}

fn submit_workspace_form(app: &mut App, s: &mut WorkspaceFormState) -> ModeResult {
    let name = s.name.value.trim().to_string();
    if name.is_empty() {
        s.error = Some("name is required".into());
        s.focus = 0;
        return ModeResult::Keep;
    }
    if app
        .workspaces
        .iter()
        .enumerate()
        .any(|(i, w)| Some(i) != s.editing && w.name == name)
    {
        s.error = Some(format!("a workspace named '{name}' already exists"));
        s.focus = 0;
        return ModeResult::Keep;
    }
    let dir = match validate_dir(&s.dir.value) {
        Ok(d) => d,
        Err(e) => {
            s.error = Some(e);
            s.focus = 1;
            return ModeResult::Keep;
        }
    };
    match s.editing {
        Some(i) => {
            app.update_workspace(i, &name, dir, s.move_tabs, s.approval);
            ModeResult::Close
        }
        None => {
            let profiles: Vec<String> = s.profiles.iter().filter(|p| p.1).map(|p| p.0.clone()).collect();
            let idx = app.create_workspace(&name, dir, &profiles);
            app.workspaces[idx].approval = s.approval;
            app.switch_workspace(idx);
            ModeResult::CloseAll
        }
    }
}

pub fn render_workspace_form(f: &mut Frame, app: &App, s: &WorkspaceFormState) {
    let t = &app.theme;
    let editing = s.editing.is_some();
    let (title, height) = if editing {
        ("Edit workspace", 14)
    } else {
        ("New workspace", s.profiles.len() as u16 + 16)
    };
    let area = crate::ui::centered(crate::ui::overlay_screen(app, f.area()), 68, height);
    let inner = crate::ui::dialog_frame(f, app, area, title, true);
    let [
        name_area,
        _,
        dir_area,
        browse_area,
        approval_area,
        _,
        last_label,
        last_area,
        err_area,
        footer,
    ] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    field(f, app, name_area, "Name", &s.name, s.focus == 0, "e.g. backend-api");
    field(
        f,
        app,
        dir_area,
        "Root directory  (type, Tab to complete, or browse)",
        &s.dir,
        s.focus == 1,
        "",
    );
    browse_button(f, app, browse_area, s.focus == 2);
    let global = if app.cfg.messaging.require_approval {
        "on"
    } else {
        "off"
    };
    let value = match s.approval {
        None => format!("as in Settings ({global})"),
        Some(true) => "always".into(),
        Some(false) => "never".into(),
    };
    let focused = s.focus == APPROVAL_STOP;
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(if focused { "▌ " } else { "  " }, Style::new().fg(t.accent)),
            label(app, "Approve agent messages: ", focused),
            Span::styled("‹ ", Style::new().fg(if focused { t.accent } else { t.muted })),
            Span::styled(value, Style::new().fg(t.fg).bold()),
            Span::styled(" ›", Style::new().fg(if focused { t.accent } else { t.muted })),
        ])),
        approval_area,
    );

    if editing {
        let check = if s.move_tabs { "[✓]" } else { "[ ]" };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    if s.focus == LAST_STOP { "▌ " } else { "  " },
                    Style::new().fg(t.accent),
                ),
                Span::styled(
                    format!("{check} "),
                    Style::new().fg(if s.move_tabs { t.success } else { t.muted }).bold(),
                ),
                label(
                    app,
                    "Move tabs that use the old root to the new root",
                    s.focus == LAST_STOP,
                ),
            ])),
            last_label,
        );
        f.render_widget(
            Paragraph::new(Span::styled(
                "      Running tabs keep their old directory until they restart.",
                Style::new().fg(t.muted).italic(),
            )),
            Rect::new(last_area.x, last_area.y, last_area.width, 1),
        );
    } else {
        f.render_widget(
            Paragraph::new(label(app, "Start with tabs", s.focus == LAST_STOP)),
            last_label,
        );
        let items: Vec<ListItem> = s
            .profiles
            .iter()
            .map(|(name, on)| {
                let icon = app.cfg.profile(name).map(|p| p.icon.clone()).unwrap_or_default();
                let check = if *on {
                    Span::styled("  [✓] ", Style::new().fg(t.success).bold())
                } else {
                    Span::styled("  [ ] ", Style::new().fg(t.muted))
                };
                ListItem::new(Line::from(vec![
                    check,
                    Span::styled(format!("{icon} {name}"), Style::new().fg(t.fg)),
                ]))
            })
            .collect();
        let mut state = ListState::default().with_selected((s.focus == LAST_STOP).then_some(s.list_sel));
        f.render_stateful_widget(
            List::new(items)
                .highlight_style(crate::ui::list_highlight(t))
                .highlight_symbol(crate::ui::LIST_SYMBOL),
            last_area,
            &mut state,
        );
    }
    error_line(f, app, err_area, &s.error);
    crate::ui::footer(f, t, footer, &workspace_form_hints(s));
}

pub fn workspace_form_hints(s: &WorkspaceFormState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    let submit = if s.editing.is_some() { "save" } else { "create" };
    let mut v = match s.focus {
        1 => h(&[("Enter", submit), ("Tab", "complete / next"), ("Ctrl+O", "browse")]),
        2 => h(&[("Enter", "browse"), ("Tab", "next")]),
        APPROVAL_STOP => h(&[("Space/←→", "change"), ("Enter", submit), ("Tab", "next")]),
        LAST_STOP if s.editing.is_some() => h(&[("Space", "toggle"), ("Enter", submit), ("Tab", "next")]),
        LAST_STOP => h(&[("↑↓", "choose"), ("Space", "tick"), ("Enter", submit), ("Tab", "next")]),
        _ => h(&[("Enter", submit), ("Tab", "next"), ("Ctrl+O", "browse")]),
    };
    v.extend(h(&[("Esc", "cancel")]));
    v
}
