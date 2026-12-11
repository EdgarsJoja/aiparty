//! Modal dialogs: new tab, new/edit workspace, rename tab, confirm, profile editor.

use std::path::Path;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Wrap};

use super::dir_picker::DirPickerState;
use super::input::{TextInput, complete_dir, expand_tilde, tildify};
use crate::app::{App, Mode, ModeResult};
use crate::config::{AgentProfile, BriefingMode};
use crate::event::TabId;
use crate::fuzzy;

fn label<'a>(app: &App, text: &str, focused: bool) -> Span<'a> {
    let t = &app.theme;
    if focused {
        Span::styled(text.to_string(), Style::new().fg(t.accent).bold())
    } else {
        Span::styled(text.to_string(), Style::new().fg(t.muted))
    }
}

/// A labelled single-line input field occupying two rows (label, input).
fn field(f: &mut Frame, app: &App, area: Rect, name: &str, input: &TextInput, focused: bool, placeholder: &str) {
    let t = &app.theme;
    f.render_widget(
        Paragraph::new(label(app, name, focused)),
        Rect::new(area.x, area.y, area.width, 1),
    );
    let row = Rect::new(area.x, area.y + 1, area.width, 1);
    let marker = if focused { "▌" } else { " " };
    f.render_widget(Span::styled(marker, Style::new().fg(t.accent)), row);
    input.render(
        f,
        Rect::new(row.x + 2, row.y, row.width.saturating_sub(2), 1),
        t,
        focused,
        placeholder,
    );
}

fn error_line(f: &mut Frame, app: &App, area: Rect, err: &Option<String>) {
    if let Some(e) = err {
        f.render_widget(
            Paragraph::new(Span::styled(format!("✕ {e}"), Style::new().fg(app.theme.error))),
            area,
        );
    }
}

fn validate_dir(s: &str) -> Result<std::path::PathBuf, String> {
    let p = expand_tilde(s.trim());
    if s.trim().is_empty() {
        return Err("directory is required".into());
    }
    if !p.is_dir() {
        return Err(format!("{} is not a directory", p.display()));
    }
    Ok(p.canonicalize().unwrap_or(p))
}

fn is_ctrl_o(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('o') && key.modifiers.contains(KeyModifiers::CONTROL)
}

fn open_picker(value: &str) -> ModeResult {
    ModeResult::Push(Mode::DirPicker(DirPickerState::new(value)))
}

/// The "Browse…" button shown under a directory field.
fn browse_button(f: &mut Frame, app: &App, area: Rect, focused: bool) {
    let t = &app.theme;
    let (marker, style) = if focused {
        ("▌ ", Style::new().bg(t.accent).fg(t.accent_fg).bold())
    } else {
        ("  ", Style::new().fg(t.accent))
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(marker, Style::new().fg(t.accent)),
            Span::styled(" Browse… ", style),
            Span::styled("  choose the folder interactively (Ctrl+O)", Style::new().fg(t.muted)),
        ])),
        area,
    );
}

// ------------------------------------------------------------------ new tab

pub struct NewTabState {
    pub filter: TextInput,
    pub cwd: TextInput,
    pub selected: usize,
    /// 0 = profile list (typing filters), 1 = cwd field, 2 = browse button
    pub focus: usize,
    pub error: Option<String>,
}

impl NewTabState {
    pub fn new(cwd: &Path) -> NewTabState {
        NewTabState {
            filter: TextInput::default(),
            cwd: TextInput::new(tildify(cwd)),
            selected: 0,
            focus: 0,
            error: None,
        }
    }

    pub fn focused_input(&mut self) -> Option<&mut TextInput> {
        match self.focus {
            0 => Some(&mut self.filter),
            1 => Some(&mut self.cwd),
            _ => None,
        }
    }

    pub fn set_picked_dir(&mut self, p: &Path) {
        self.cwd.set(tildify(p));
        self.error = None;
        self.focus = 0;
    }
}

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
        KeyCode::Down => s.focus = (s.focus + 1).min(2),
        KeyCode::BackTab => s.focus = (s.focus + 2) % 3,
        KeyCode::Tab => {
            if s.focus == 1 {
                if let Some(c) = complete_dir(&s.cwd.value) {
                    s.cwd.set(c);
                    return ModeResult::Keep;
                }
            }
            s.focus = (s.focus + 1) % 3;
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
            let idx = app.spawn_tab(ws, &profile, cwd);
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
    let area = super::centered(f.area(), 64, (n + 12).min(26));
    let inner = super::dialog_frame(f, app, area, "New tab", true);
    let [filter_area, list_area, cwd_area, browse_area, err_area, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(2),
        Constraint::Length(3),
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
            .highlight_style(Style::new().bg(t.selection_bg))
            .highlight_symbol("▌"),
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
    error_line(f, app, err_area, &s.error);
    f.render_widget(
        Paragraph::new(super::hints_line(
            t,
            &[
                ("↑↓", "move"),
                ("Tab", "field / complete"),
                ("Ctrl+O", "browse"),
                ("Enter", "open"),
                ("Esc", "cancel"),
            ],
        )),
        footer,
    );
}

/// Rows of a filtered profile list (icon, highlighted name, command).
fn profile_items<'a>(app: &App, matches: &[(usize, Vec<usize>)], current: Option<&str>) -> Vec<ListItem<'a>> {
    let t = &app.theme;
    matches
        .iter()
        .map(|(pi, hl)| {
            let p = &app.cfg.profiles[*pi];
            let mut spans = vec![Span::styled(format!("  {} ", p.icon), Style::new().fg(t.accent))];
            for (i, c) in p.name.chars().enumerate() {
                let st = if hl.contains(&i) {
                    Style::new().fg(t.accent).bold()
                } else {
                    Style::new().fg(t.fg)
                };
                spans.push(Span::styled(c.to_string(), st));
            }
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
    let area = super::centered(f.area(), 64, (n + 8).min(24));
    let inner = super::dialog_frame(f, app, area, "Change agent", true);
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
            .highlight_style(Style::new().bg(t.selection_bg))
            .highlight_symbol("▌"),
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
    f.render_widget(
        Paragraph::new(super::hints_line(
            t,
            &[("↑↓", "move"), ("Enter", "change"), ("Esc", "cancel")],
        )),
        footer,
    );
}

// ------------------------------------------------- new / edit workspace form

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
    let area = super::centered(f.area(), 68, height);
    let inner = super::dialog_frame(f, app, area, title, true);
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
                .highlight_style(Style::new().bg(t.selection_bg))
                .highlight_symbol("▌"),
            last_area,
            &mut state,
        );
    }
    error_line(f, app, err_area, &s.error);
    f.render_widget(
        Paragraph::new(super::hints_line(
            t,
            &[
                ("Tab", "next"),
                ("Ctrl+O", "browse"),
                ("Space", "toggle"),
                ("Enter", if editing { "save" } else { "create" }),
                ("Esc", "cancel"),
            ],
        )),
        footer,
    );
}

// ------------------------------------------------------------------- rename

pub struct RenameState {
    pub tab: TabId,
    pub input: TextInput,
}

impl RenameState {
    pub fn new(tab: TabId, current: &str) -> RenameState {
        RenameState {
            tab,
            input: TextInput::new(current),
        }
    }
}

pub fn handle_rename(app: &mut App, s: &mut RenameState, key: KeyEvent) -> ModeResult {
    match key.code {
        KeyCode::Esc => ModeResult::Close,
        KeyCode::Enter => {
            app.rename_tab(s.tab, s.input.value.trim());
            ModeResult::Close
        }
        _ => {
            s.input.handle(&key);
            ModeResult::Keep
        }
    }
}

pub fn render_rename(f: &mut Frame, app: &App, s: &RenameState) {
    let area = super::centered(f.area(), 50, 6);
    let inner = super::dialog_frame(f, app, area, "Rename tab", true);
    let [input_area, _, footer] =
        Layout::vertical([Constraint::Length(2), Constraint::Length(1), Constraint::Length(1)]).areas(inner);
    field(f, app, input_area, "New name", &s.input, true, "empty = profile name");
    f.render_widget(
        Paragraph::new(super::hints_line(&app.theme, &[("Enter", "save"), ("Esc", "cancel")])),
        footer,
    );
}

// ------------------------------------------------------------------ confirm

#[derive(Debug, Clone, Copy)]
pub enum ConfirmAction {
    CloseTab(TabId),
    DeleteWorkspace(usize),
    StopWorkspace(usize),
    Quit,
    /// Restart a tab with the profile at this index.
    ChangeAgent(TabId, usize),
}

pub struct ConfirmState {
    pub title: String,
    pub message: String,
    pub action: ConfirmAction,
    /// true = "Yes" button focused. Defaults to No.
    pub yes: bool,
}

impl ConfirmState {
    pub fn new(title: &str, message: String, action: ConfirmAction) -> ConfirmState {
        ConfirmState {
            title: title.into(),
            message,
            action,
            yes: false,
        }
    }
}

pub fn handle_confirm(app: &mut App, s: &mut ConfirmState, key: KeyEvent) -> ModeResult {
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => {
            app.confirm(s.action);
            ModeResult::Close
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => ModeResult::Close,
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('h') | KeyCode::Char('l') => {
            s.yes = !s.yes;
            ModeResult::Keep
        }
        KeyCode::Enter => {
            if s.yes {
                app.confirm(s.action);
            }
            ModeResult::Close
        }
        _ => ModeResult::Keep,
    }
}

pub fn render_confirm(f: &mut Frame, app: &App, s: &ConfirmState) {
    let t = &app.theme;
    let area = super::centered(f.area(), 56, 7);
    let inner = super::dialog_frame(f, app, area, &s.title, true);
    let [msg, buttons] = Layout::vertical([Constraint::Min(2), Constraint::Length(1)]).areas(inner);
    f.render_widget(
        Paragraph::new(s.message.clone())
            .style(Style::new().fg(t.fg))
            .wrap(Wrap { trim: true }),
        msg,
    );
    let btn = |text: &str, focused: bool, danger: bool| {
        if focused {
            Span::styled(
                format!(" {text} "),
                Style::new()
                    .bg(if danger { t.error } else { t.accent })
                    .fg(t.on(if danger { t.error } else { t.accent }))
                    .bold(),
            )
        } else {
            Span::styled(format!(" {text} "), Style::new().fg(t.muted))
        }
    };
    let line = Line::from(vec![
        btn("Yes (y)", s.yes, true),
        Span::raw("   "),
        btn("No (n)", !s.yes, false),
    ])
    .alignment(Alignment::Center);
    f.render_widget(Paragraph::new(line), buttons);
}

// ----------------------------------------------------------- profile editor

pub struct ProfileEditorState {
    /// None = adding a new profile.
    pub index: Option<usize>,
    pub fields: [TextInput; 6],
    pub notify: bool,
    /// None = automatic (based on the command).
    pub briefing: Option<BriefingMode>,
    pub message_header: Option<bool>,
    pub sandboxed: bool,
    /// 0..6 = text fields, 6 notify, 7 briefing mode, 8 message header
    pub focus: usize,
    pub error: Option<String>,
}

const PROFILE_FIELDS: [(&str, &str); 6] = [
    ("Name", "e.g. claude"),
    ("Command", "empty = default shell"),
    ("Arguments", "space separated"),
    ("Icon", "one character"),
    ("Needs-input pattern (regex)", "e.g. Do you want to|\\(y/n\\)"),
    (
        "Briefing args ({briefing} = the text)",
        "empty = default for this agent",
    ),
];
const NOTIFY_STOP: usize = 6;
const BRIEFING_STOP: usize = 7;
const HEADER_STOP: usize = 8;
const SANDBOX_STOP: usize = 9;

fn cycle_briefing(v: Option<BriefingMode>, back: bool) -> Option<BriefingMode> {
    let order = [
        None,
        Some(BriefingMode::Args),
        Some(BriefingMode::FirstMessage),
        Some(BriefingMode::None),
    ];
    let i = order.iter().position(|o| *o == v).unwrap_or(0);
    order[if back {
        (i + order.len() - 1) % order.len()
    } else {
        (i + 1) % order.len()
    }]
}

impl ProfileEditorState {
    pub fn new(index: Option<usize>, p: &AgentProfile) -> ProfileEditorState {
        ProfileEditorState {
            index,
            fields: [
                TextInput::new(&p.name),
                TextInput::new(&p.command),
                TextInput::new(p.args.join(" ")),
                TextInput::new(&p.icon),
                TextInput::new(p.idle_patterns.join("|")),
                TextInput::new(p.briefing_args.join(" ")),
            ],
            notify: p.notify,
            briefing: p.briefing,
            message_header: p.message_header,
            sandboxed: p.sandboxed,
            focus: 0,
            error: None,
        }
    }

    pub fn focused_input(&mut self) -> Option<&mut TextInput> {
        self.fields.get_mut(self.focus)
    }
}

pub fn handle_profile_editor(app: &mut App, s: &mut ProfileEditorState, key: KeyEvent) -> ModeResult {
    let n = SANDBOX_STOP + 1;
    let toggle_keys = matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right);
    match key.code {
        KeyCode::Esc => return ModeResult::Close,
        KeyCode::Tab | KeyCode::Down => s.focus = (s.focus + 1) % n,
        KeyCode::BackTab | KeyCode::Up => s.focus = (s.focus + n - 1) % n,
        _ if toggle_keys && s.focus == NOTIFY_STOP => s.notify = !s.notify,
        _ if toggle_keys && s.focus == SANDBOX_STOP => s.sandboxed = !s.sandboxed,
        _ if toggle_keys && s.focus == BRIEFING_STOP => {
            s.briefing = cycle_briefing(s.briefing, key.code == KeyCode::Left)
        }
        _ if toggle_keys && s.focus == HEADER_STOP => {
            s.message_header = match s.message_header {
                None => Some(true),
                Some(true) => Some(false),
                Some(false) => None,
            }
        }
        KeyCode::Enter => {
            let name = s.fields[0].value.trim().to_string();
            if name.is_empty() {
                s.error = Some("name is required".into());
                s.focus = 0;
                return ModeResult::Keep;
            }
            if app
                .cfg
                .profiles
                .iter()
                .enumerate()
                .any(|(i, p)| Some(i) != s.index && p.name == name)
            {
                s.error = Some("a profile with this name exists".into());
                s.focus = 0;
                return ModeResult::Keep;
            }
            let pattern = s.fields[4].value.trim().to_string();
            if let Err(e) = regex::Regex::new(&pattern) {
                s.error = Some(format!("invalid regex: {}", e.to_string().lines().last().unwrap_or("")));
                s.focus = 4;
                return ModeResult::Keep;
            }
            let base = s
                .index
                .and_then(|i| app.cfg.profiles.get(i).cloned())
                .unwrap_or_default();
            let old_name = base.name.clone();
            let p = AgentProfile {
                name: name.clone(),
                command: s.fields[1].value.trim().to_string(),
                args: s.fields[2].value.split_whitespace().map(String::from).collect(),
                icon: s.fields[3]
                    .value
                    .trim()
                    .chars()
                    .next()
                    .map(String::from)
                    .unwrap_or_else(|| "◇".into()),
                idle_patterns: if pattern.is_empty() { vec![] } else { vec![pattern] },
                notify: s.notify,
                env: base.env,
                briefing: s.briefing,
                briefing_args: s.fields[5].value.split_whitespace().map(String::from).collect(),
                message_header: s.message_header,
                sandboxed: s.sandboxed,
            };
            match s.index {
                Some(i) => {
                    app.cfg.profiles[i] = p;
                    // Keep existing tabs pointing at the renamed profile.
                    if old_name != name {
                        for w in &mut app.workspaces {
                            for t in &mut w.tabs {
                                if t.profile == old_name {
                                    t.profile = name.clone();
                                    if !t.custom_title {
                                        t.title = name.clone();
                                    }
                                }
                            }
                        }
                        app.mark_state_dirty();
                    }
                }
                None => app.cfg.profiles.push(p),
            }
            app.config_changed();
            return ModeResult::Close;
        }
        _ => {
            if let Some(i) = s.focused_input() {
                i.handle(&key);
                s.error = None;
            }
        }
    }
    ModeResult::Keep
}

fn choice_line<'a>(app: &App, focused: bool, name: &'a str, value: String) -> Line<'a> {
    let t = &app.theme;
    let arrow = Style::new().fg(if focused { t.accent } else { t.muted });
    Line::from(vec![
        Span::styled(if focused { "▌ " } else { "  " }, Style::new().fg(t.accent)),
        label(app, name, focused),
        Span::styled("‹ ", arrow),
        Span::styled(value, Style::new().fg(t.fg).bold()),
        Span::styled(" ›", arrow),
    ])
}

pub fn render_profile_editor(f: &mut Frame, app: &App, s: &ProfileEditorState) {
    let t = &app.theme;
    let title = if s.index.is_some() {
        "Edit profile"
    } else {
        "New profile"
    };
    let area = super::centered(f.area(), 66, 28);
    let inner = super::dialog_frame(f, app, area, title, true);
    let mut constraints: Vec<Constraint> = PROFILE_FIELDS.iter().map(|_| Constraint::Length(3)).collect();
    constraints.extend([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ]);
    let rows = Layout::vertical(constraints).split(inner);
    for (i, (name, ph)) in PROFILE_FIELDS.iter().enumerate() {
        field(f, app, rows[i], name, &s.fields[i], s.focus == i, ph);
    }
    let check = if s.notify { "[✓]" } else { "[ ]" };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                if s.focus == NOTIFY_STOP { "▌ " } else { "  " },
                Style::new().fg(t.accent),
            ),
            Span::styled(
                format!("{check} "),
                Style::new().fg(if s.notify { t.success } else { t.muted }).bold(),
            ),
            label(app, "Send notifications for this profile", s.focus == NOTIFY_STOP),
        ])),
        rows[6],
    );
    // Show what "automatic" resolves to for the command being edited.
    let preview = AgentProfile {
        command: s.fields[1].value.clone(),
        sandboxed: s.sandboxed,
        ..Default::default()
    };
    let briefing = match s.briefing {
        None => format!("auto ({})", preview.briefing_mode().name()),
        Some(m) => m.name().to_string(),
    };
    f.render_widget(
        Paragraph::new(choice_line(
            app,
            s.focus == BRIEFING_STOP,
            "Brief agent about other tabs: ",
            briefing,
        )),
        rows[7],
    );
    let header = match s.message_header {
        None => format!("auto ({})", if preview.message_header() { "on" } else { "off" }),
        Some(true) => "on".into(),
        Some(false) => "off".into(),
    };
    f.render_widget(
        Paragraph::new(choice_line(
            app,
            s.focus == HEADER_STOP,
            "\"[aiparty] Message from…\" header: ",
            header,
        )),
        rows[8],
    );
    let check = if s.sandboxed { "[✓]" } else { "[ ]" };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                if s.focus == SANDBOX_STOP { "▌ " } else { "  " },
                Style::new().fg(t.accent),
            ),
            Span::styled(
                format!("{check} "),
                Style::new().fg(if s.sandboxed { t.success } else { t.muted }).bold(),
            ),
            label(
                app,
                "Sandboxed: can't run `aiparty` (talks via [[aiparty]] blocks)",
                s.focus == SANDBOX_STOP,
            ),
        ])),
        rows[9],
    );
    error_line(f, app, rows[10], &s.error);
    f.render_widget(
        Paragraph::new(super::hints_line(
            t,
            &[
                ("Tab/↑↓", "field"),
                ("Space/←→", "change"),
                ("Enter", "save"),
                ("Esc", "cancel"),
            ],
        )),
        rows[12],
    );
}

// ---------------------------------------------------------------- compose

const INCLUDE_STEPS: [usize; 6] = [0, 10, 20, 50, 100, 200];

pub struct ComposeState {
    pub ws: usize,
    /// The tab the dialog was opened from (its screen can be included).
    pub source: Option<TabId>,
    /// (tab id, label, selected)
    pub targets: Vec<(TabId, String, bool)>,
    pub list_sel: usize,
    pub input: TextInput,
    /// Index into INCLUDE_STEPS.
    pub include: usize,
    pub immediate: bool,
    /// 0 recipients, 1 message, 2 include lines, 3 delivery
    pub focus: usize,
    pub error: Option<String>,
}

impl ComposeState {
    pub fn new(app: &App) -> ComposeState {
        let ws = app.active_ws;
        let w = &app.workspaces[ws];
        let source = w.active().map(|t| t.id);
        let targets: Vec<(TabId, String, bool)> = w
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| Some(t.id) != source)
            .map(|(i, t)| (t.id, format!("{} {}  ({})", i + 1, t.title, t.profile), false))
            .collect();
        let mut st = ComposeState {
            ws,
            source,
            targets,
            list_sel: 0,
            input: TextInput::default(),
            include: 0,
            immediate: false,
            focus: 0,
            error: None,
        };
        // With a single other tab, preselect it and go straight to the message.
        if st.targets.len() == 1 {
            st.targets[0].2 = true;
            st.focus = 1;
        }
        st
    }

    /// From the user to one tab of workspace `ws` (opened from the overview).
    pub fn to_tab(app: &App, ws: usize, id: TabId) -> ComposeState {
        let w = &app.workspaces[ws];
        let targets: Vec<(TabId, String, bool)> = w
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id, format!("{} {}  ({})", i + 1, t.title, t.profile), t.id == id))
            .collect();
        ComposeState {
            ws,
            source: None,
            list_sel: targets.iter().position(|t| t.2).unwrap_or(0),
            targets,
            input: TextInput::default(),
            include: 0,
            immediate: false,
            focus: 1,
            error: None,
        }
    }

    fn source_title(&self, app: &App) -> Option<String> {
        let id = self.source?;
        app.workspaces
            .get(self.ws)?
            .tabs
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.title.clone())
    }
}

pub fn handle_compose(app: &mut App, s: &mut ComposeState, key: KeyEvent) -> ModeResult {
    const STOPS: usize = 4;
    let toggle_keys = matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right);
    match key.code {
        KeyCode::Esc => return ModeResult::Close,
        KeyCode::Tab => s.focus = (s.focus + 1) % STOPS,
        KeyCode::BackTab => s.focus = (s.focus + STOPS - 1) % STOPS,
        KeyCode::Up if s.focus == 0 && s.list_sel > 0 => s.list_sel -= 1,
        KeyCode::Down if s.focus == 0 && s.list_sel + 1 < s.targets.len() => s.list_sel += 1,
        KeyCode::Char(' ') if s.focus == 0 => {
            if let Some(t) = s.targets.get_mut(s.list_sel) {
                t.2 = !t.2;
                s.error = None;
            }
        }
        KeyCode::Char('a') if s.focus == 0 => {
            let all = s.targets.iter().all(|t| t.2);
            s.targets.iter_mut().for_each(|t| t.2 = !all);
        }
        KeyCode::Left if s.focus == 2 => s.include = s.include.saturating_sub(1),
        KeyCode::Right | KeyCode::Char(' ') if s.focus == 2 => s.include = (s.include + 1).min(INCLUDE_STEPS.len() - 1),
        _ if toggle_keys && s.focus == 3 => s.immediate = !s.immediate,
        KeyCode::Up => s.focus = s.focus.saturating_sub(1),
        KeyCode::Down => s.focus = (s.focus + 1).min(STOPS - 1),
        KeyCode::Enter => {
            let to: Vec<TabId> = s.targets.iter().filter(|t| t.2).map(|t| t.0).collect();
            if to.is_empty() {
                s.error = Some("choose at least one tab (Space)".into());
                s.focus = 0;
                return ModeResult::Keep;
            }
            let mut body = s.input.value.replace(" ⏎ ", "\n").trim().to_string();
            let lines = INCLUDE_STEPS[s.include];
            if lines > 0 {
                let src = s.source.and_then(|id| app.locate(id)).and_then(|(wi, ti)| {
                    let t = &app.workspaces[wi].tabs[ti];
                    t.session.as_ref().map(|ss| (t.title.clone(), ss.tail_text(lines)))
                });
                if let Some((title, text)) = src {
                    if !body.is_empty() {
                        body.push_str("\n\n");
                    }
                    body.push_str(&format!("--- last {lines} lines of tab \"{title}\" ---\n{text}"));
                }
            }
            if body.trim().is_empty() {
                s.error = Some("the message is empty".into());
                s.focus = 1;
                return ModeResult::Keep;
            }
            let n = to.len();
            for id in to {
                app.enqueue_message(s.ws, None, id, body.clone(), true, s.immediate);
            }
            let when = if s.immediate { "now" } else { "when idle" };
            app.notifier.toast(
                "Message queued",
                &format!("to {n} tab{} · delivered {when}", if n == 1 { "" } else { "s" }),
                crate::notify::Level::Info,
            );
            return ModeResult::Close;
        }
        _ => {
            if s.focus == 1 && s.input.handle(&key) {
                s.error = None;
            }
        }
    }
    ModeResult::Keep
}

pub fn render_compose(f: &mut Frame, app: &App, s: &ComposeState) {
    let t = &app.theme;
    let list_h = (s.targets.len().max(1) as u16).min(8);
    let area = super::centered(f.area(), 72, list_h + 14);
    let inner = super::dialog_frame(f, app, area, "Send to tabs", true);
    let [
        to_label,
        list_area,
        _,
        msg_area,
        include_area,
        deliver_area,
        _,
        err_area,
        footer,
    ] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(list_h),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    f.render_widget(
        Paragraph::new(label(app, "To  (Space select, a all)", s.focus == 0)),
        to_label,
    );
    if s.targets.is_empty() {
        f.render_widget(
            Paragraph::new(Span::styled(
                "  There are no other tabs in this workspace.",
                Style::new().fg(t.muted).italic(),
            )),
            list_area,
        );
    } else {
        let items: Vec<ListItem> = s
            .targets
            .iter()
            .map(|(id, name, on)| {
                let check = if *on {
                    Span::styled("  [✓] ", Style::new().fg(t.success).bold())
                } else {
                    Span::styled("  [ ] ", Style::new().fg(t.muted))
                };
                let status = app
                    .locate(*id)
                    .map(|(wi, ti)| crate::messaging::status_name(app.workspaces[wi].tabs[ti].status))
                    .unwrap_or_default();
                ListItem::new(Line::from(vec![
                    check,
                    Span::styled(name.clone(), Style::new().fg(t.fg)),
                    Span::styled(format!("  {status}"), Style::new().fg(t.muted)),
                ]))
            })
            .collect();
        let mut state = ListState::default().with_selected((s.focus == 0).then_some(s.list_sel));
        f.render_stateful_widget(
            List::new(items)
                .highlight_style(Style::new().bg(t.selection_bg))
                .highlight_symbol("▌"),
            list_area,
            &mut state,
        );
    }
    field(
        f,
        app,
        msg_area,
        "Message",
        &s.input,
        s.focus == 1,
        "type or paste a message",
    );
    let src = s.source_title(app).unwrap_or_else(|| "this tab".into());
    let lines = INCLUDE_STEPS[s.include];
    let include = if lines == 0 {
        "off".to_string()
    } else {
        format!("last {lines} lines of \"{src}\"")
    };
    f.render_widget(
        Paragraph::new(choice_line(app, s.focus == 2, "Include screen: ", include)),
        include_area,
    );
    let deliver = if s.immediate {
        "now (even if busy)"
    } else {
        "when the tab is idle"
    };
    f.render_widget(
        Paragraph::new(choice_line(app, s.focus == 3, "Deliver: ", deliver.to_string())),
        deliver_area,
    );
    error_line(f, app, err_area, &s.error);
    f.render_widget(
        Paragraph::new(super::hints_line(
            t,
            &[
                ("Tab", "next"),
                ("Space/←→", "change"),
                ("Enter", "send"),
                ("Esc", "cancel"),
            ],
        )),
        footer,
    );
}
