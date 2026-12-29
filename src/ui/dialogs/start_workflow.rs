//! The Start workflow dialog: choose a workflow, say what to do, go.

use super::*;
use crate::app::WorkflowRun;
use crate::ui::settings::SettingsState;
use crate::workflow::{Part, Workflow, branch_name};
use crate::worktree::Origin;

pub struct WorkflowState {
    pub list: Vec<Workflow>,
    pub selected: usize,
    pub task: TextInput,
    /// Empty = named after the task.
    pub branch: TextInput,
    pub checks: TextInput,
    pub agents: Vec<String>,
    pub author: usize,
    pub reviewer: usize,
    /// The repository the worktree is made from.
    pub origin: Result<Origin, String>,
    /// The selected workflow with the roles the user chose instead of its own.
    pub chosen: Option<Workflow>,
    /// The role chooser is open: what each role does, and the selected one.
    picking: Option<(Vec<(String, Part)>, usize)>,
    /// 0 = workflow, 1 = task, 2 = roles, 3 = author, 4 = reviewer, 5 = checks, 6 = branch
    pub focus: usize,
    pub error: Option<String>,
}

const FIELDS: usize = 7;

impl WorkflowState {
    pub fn new(app: &App) -> WorkflowState {
        let ws = app.ws();
        // The workspace's folder, or (if that only holds several repositories) the tab's.
        let root = Origin::of(&ws.root_dir);
        let origin = match (&root, ws.active()) {
            (Ok(o), _) if !o.in_place => root,
            (_, Some(t)) => match Origin::of(&t.cwd) {
                Ok(o) if !o.in_place || root.is_err() => Ok(o),
                _ => root,
            },
            _ => root,
        };
        Self::with_origin(app, origin)
    }

    pub fn with_origin(app: &App, origin: Result<Origin, String>) -> WorkflowState {
        let ws = app.ws();
        let mut s = WorkflowState {
            list: crate::workflow::all(&app.cfg.workflows),
            selected: 0,
            task: TextInput::default(),
            branch: TextInput::default(),
            checks: TextInput::new(ws.checks.clone()),
            agents: app.agent_profiles(),
            author: 0,
            reviewer: 0,
            origin,
            chosen: None,
            picking: None,
            focus: 0,
            error: None,
        };
        // The agent in use writes; another one, if there is one, reviews.
        let installed = |i: &usize| app.installed.get(&s.agents[*i]).copied().unwrap_or(false);
        let used = ws.active().map(|t| t.effective_profile().to_string());
        let all = || 0..s.agents.len();
        let author = all()
            .find(|i| Some(&s.agents[*i]) == used.as_ref())
            .or_else(|| all().find(installed))
            .unwrap_or(0);
        let reviewer = all().find(|i| *i != author && installed(i)).unwrap_or(author);
        (s.author, s.reviewer) = (author, reviewer);
        s.preset(ws.checks.clone());
        s
    }

    /// Take over what the chosen workflow says about agents and checks.
    fn preset(&mut self, usual_checks: String) {
        let Some(w) = self.list.get(self.selected) else { return };
        let find = |name: &str| self.agents.iter().position(|a| a == name);
        let (author, reviewer) = (find(&w.author), find(&w.reviewer));
        self.author = author.unwrap_or(self.author);
        self.reviewer = reviewer.unwrap_or(self.reviewer);
        self.checks.set(if w.checks.is_empty() {
            usual_checks
        } else {
            w.checks.clone()
        });
    }

    pub fn focused_input(&mut self) -> Option<&mut TextInput> {
        match self.focus {
            1 => Some(&mut self.task),
            5 => Some(&mut self.checks),
            6 => Some(&mut self.branch),
            _ => None,
        }
    }

    /// The workflow as it will run.
    fn current(&self) -> Option<&Workflow> {
        self.chosen.as_ref().or(self.list.get(self.selected))
    }

    pub fn pick_roles(&mut self) {
        let Some(w) = self.current() else { return };
        self.error = match w.check() {
            Err(e) => Some(e),
            Ok(()) if w.is_contest() => Some(format!("the roles of {} are fixed", w.name)),
            Ok(()) => {
                let parts = w.parts(&crate::roles::names());
                // The first one that can be switched.
                let at = parts.iter().position(|(_, p)| *p == Part::Reviews).unwrap_or(0);
                self.picking = Some((parts, at));
                None
            }
        };
    }

    /// Show roles that were made or deleted meanwhile.
    pub fn roles_changed(&mut self) {
        let Some((parts, at)) = &mut self.picking else { return };
        let names = crate::roles::names();
        parts.retain(|(r, p)| *p != Part::Off || names.contains(r));
        for n in names {
            if !parts.iter().any(|(r, _)| *r == n) {
                parts.push((n, Part::Off));
            }
        }
        *at = (*at).min(parts.len().saturating_sub(1));
    }

    fn handle_picking(&mut self, key: KeyEvent) -> ModeResult {
        let Some((parts, at)) = &mut self.picking else {
            return ModeResult::Keep;
        };
        let writer = parts.get(*at).is_some_and(|(_, p)| *p == Part::Writes);
        self.error = None;
        match key.code {
            KeyCode::Esc => self.picking = None,
            KeyCode::Up | KeyCode::Char('k') => *at = at.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => *at = (*at + 1).min(parts.len().saturating_sub(1)),
            KeyCode::Char('m') => return ModeResult::Push(Mode::Settings(SettingsState::at_roles())),
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if writer => {
                self.error = Some("somebody has to write: select another role and press w".into());
            }
            KeyCode::Char(' ') => {
                if let Some((role, p)) = parts.get_mut(*at) {
                    *p = if *p == Part::Off { Part::usual(role) } else { Part::Off };
                }
            }
            KeyCode::Left | KeyCode::Right => {
                if let Some((_, p)) = parts.get_mut(*at) {
                    *p = p.next(key.code == KeyCode::Left);
                }
            }
            KeyCode::Char('w') => {
                for (i, (_, p)) in parts.iter_mut().enumerate() {
                    if i == *at {
                        *p = Part::Writes;
                    } else if *p == Part::Writes {
                        *p = Part::Off;
                    }
                }
            }
            KeyCode::Enter => {
                let Some(base) = self.list.get(self.selected) else {
                    return ModeResult::Keep;
                };
                match base.with_parts(parts, &self.list) {
                    Ok(w) => {
                        self.chosen = Some(w);
                        self.picking = None;
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            _ => {}
        }
        ModeResult::Keep
    }

    pub fn paste(&mut self, text: &str) {
        if self.picking.is_some() {
            return;
        }
        let first = text.lines().next().unwrap_or("").to_string();
        let whole = text.trim().replace("\r\n", "\n").replace(['\n', '\r'], NEWLINE);
        let task = self.focus <= 1;
        if task {
            self.focus = 1;
        }
        self.error = None;
        if let Some(i) = self.focused_input() {
            i.insert_str(if task { &whole } else { &first });
        }
    }

    fn task(&self) -> String {
        self.task.value.replace(NEWLINE, "\n").trim().to_string()
    }

    fn cycle(&mut self, back: bool) {
        let n = self.agents.len().max(1);
        let i = if self.focus == 3 {
            &mut self.author
        } else {
            &mut self.reviewer
        };
        *i = (*i + if back { n - 1 } else { 1 }) % n;
    }

    fn run(&self, app: &App) -> Result<WorkflowRun, (usize, String)> {
        let task = self.task();
        if task.is_empty() {
            return Err((1, "say what should be done".into()));
        }
        let origin = self.origin.as_ref().map_err(|e| (0, e.clone()))?;
        let agent = |i: usize| self.agents.get(i).cloned();
        let none = || (3, "there is no agent profile (see Settings)".to_string());
        let typed = self.branch.value.trim();
        Ok(WorkflowRun {
            workspace: app.ws().name.clone(),
            workflow: self.current().cloned().ok_or((0, "choose a workflow".to_string()))?,
            branch: if typed.is_empty() {
                branch_name(&task)
            } else {
                typed.into()
            },
            branch_given: !typed.is_empty(),
            task,
            author: agent(self.author).ok_or_else(none)?,
            reviewer: agent(self.reviewer).ok_or_else(none)?,
            checks: self.checks.value.trim().into(),
            dir: origin.dir.clone(),
            in_place: origin.in_place,
            shown: app.ws().active().map(|t| t.id),
        })
    }
}

/// How a line break shows in the one-line task field.
const NEWLINE: &str = " ⏎ ";

pub fn handle_workflow(app: &mut App, s: &mut WorkflowState, key: KeyEvent) -> ModeResult {
    if s.picking.is_some() {
        return s.handle_picking(key);
    }
    match key.code {
        KeyCode::Esc => return ModeResult::Close,
        KeyCode::Up | KeyCode::Down if s.focus == 0 => {
            s.selected = if key.code == KeyCode::Up {
                s.selected.saturating_sub(1)
            } else {
                (s.selected + 1).min(s.list.len().saturating_sub(1))
            };
            s.chosen = None;
            s.preset(app.ws().checks.clone());
            s.error = None;
        }
        KeyCode::Enter if s.focus == 0 => s.focus = 1,
        KeyCode::Char('r') if s.focus == 0 => s.pick_roles(),
        KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if s.focus == 2 => s.pick_roles(),
        KeyCode::Up => s.focus -= 1,
        KeyCode::BackTab => s.focus = (s.focus + FIELDS - 1) % FIELDS,
        KeyCode::Down | KeyCode::Tab => s.focus = (s.focus + 1) % FIELDS,
        KeyCode::Left | KeyCode::Right if matches!(s.focus, 3 | 4) => s.cycle(key.code == KeyCode::Left),
        KeyCode::Char(' ') if matches!(s.focus, 3 | 4) => s.cycle(false),
        KeyCode::Enter => match s.run(app) {
            Ok(run) => match app.start_workflow(run) {
                Ok(()) => return ModeResult::Close,
                Err(e) => s.error = Some(e),
            },
            Err((focus, e)) => {
                s.focus = focus;
                s.error = Some(e);
            }
        },
        _ => {
            if s.focused_input().is_some_and(|i| i.handle(&key)) {
                s.error = None;
            }
        }
    }
    ModeResult::Keep
}

pub fn workflow_hints(s: &WorkflowState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    if s.picking.is_some() {
        return h(&[
            ("Space", "on/off"),
            ("←→", "what it does"),
            ("w", "writes"),
            ("m", "manage roles"),
            ("Enter", "done"),
            ("Esc", "cancel"),
        ]);
    }
    match s.focus {
        0 => h(&[
            ("↑↓", "choose"),
            ("Enter", "say what to do"),
            ("r", "roles"),
            ("Esc", "cancel"),
        ]),
        2 => h(&[
            ("Enter", "choose roles"),
            ("Tab", "next"),
            ("↑↓", "field"),
            ("Esc", "cancel"),
        ]),
        3 | 4 => h(&[("Enter", "start"), ("←→", "change"), ("Tab", "next"), ("Esc", "cancel")]),
        _ => h(&[("Enter", "start"), ("Tab", "next"), ("↑↓", "field"), ("Esc", "cancel")]),
    }
}

pub fn render_workflow(f: &mut Frame, app: &App, s: &WorkflowState) {
    let t = &app.theme;
    let n = s.list.len() as u16;
    let area = crate::ui::centered(crate::ui::overlay_screen(app, f.area()), 78, (n + 14).min(28));
    let inner = crate::ui::dialog_frame(f, app, area, "Start workflow", true);
    let [
        list_area,
        _,
        task,
        _,
        roles,
        author,
        reviewer,
        checks,
        branch,
        note,
        footer,
    ] = Layout::vertical([
        Constraint::Min(2),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
    ])
    .areas(inner);
    let width = s.list.iter().map(|w| w.name.chars().count()).max().unwrap_or(0);
    let items: Vec<ListItem> = s
        .list
        .iter()
        .map(|w| {
            ListItem::new(Line::from(vec![
                Span::styled(format!("{:<width$}", w.name), Style::new().fg(t.fg).bold()),
                Span::styled(format!("  {}", w.description), Style::new().fg(t.muted)),
            ]))
        })
        .collect();
    let mut st = ListState::default().with_selected(Some(s.selected));
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(crate::ui::list_highlight(t))
            .highlight_symbol(crate::ui::LIST_SYMBOL),
        list_area,
        &mut st,
    );
    let muted = Style::new().fg(t.muted).italic();
    let outline = s.current().map(|w| w.outline()).unwrap_or_default();
    let on = s.focus == 2;
    f.render_widget(
        Line::from(vec![
            Span::styled(if on { "▌ " } else { "  " }, Style::new().fg(t.accent)),
            label(app, "Roles      ", on),
            Span::styled(outline, Style::new().fg(if on { t.accent } else { t.info })),
        ]),
        roles,
    );
    field(
        f,
        app,
        task,
        "What should be done?",
        &s.task,
        s.focus == 1,
        "describe the task, or paste it",
    );
    let name = |i: usize| s.agents.get(i).cloned().unwrap_or_else(|| "(none)".into());
    let contest = s.list.get(s.selected).is_some_and(|w| w.is_contest());
    let (first, second) = if contest {
        ("Agent 1    ", "Agent 2    ")
    } else {
        ("Writes     ", "Reviews    ")
    };
    f.render_widget(choice_line(app, s.focus == 3, first, name(s.author)), author);
    f.render_widget(choice_line(app, s.focus == 4, second, name(s.reviewer)), reviewer);
    let hint = if contest {
        "not used: the solutions are compared instead"
    } else {
        "command that must pass before the review, e.g. cargo test"
    };
    inline_field(f, app, checks, "Checks", &s.checks, s.focus == 5, hint);
    let auto = branch_name(&s.task());
    let in_place = s.origin.as_ref().is_ok_and(|o| o.in_place);
    let hint = match () {
        _ if in_place => "not used: there is no git history to branch from",
        _ if s.task().is_empty() => "named after the task",
        _ => &auto,
    };
    inline_field(f, app, branch, "Branch", &s.branch, s.focus == 6, hint);
    match (&s.error, &s.origin) {
        (Some(_), _) => error_line(f, app, note, &s.error),
        (None, Err(e)) => error_line(f, app, note, &Some(e.clone())),
        (None, Ok(o)) if o.in_place => {
            let lines = vec![
                Line::styled(
                    format!("  Works right in {}, which has no git history", tildify(&o.dir)),
                    muted,
                ),
                Line::styled(
                    "  Files change in place, and reviewers get no diff",
                    Style::new().fg(t.warning),
                ),
            ];
            f.render_widget(Paragraph::new(lines), note);
        }
        (None, Ok(o)) => {
            let mut lines = vec![Line::styled(
                format!("  From {} in {}", o.branch, tildify(&o.dir)),
                muted,
            )];
            if o.uncommitted > 0 {
                let text = format!("  {} uncommitted change(s) there are not taken along", o.uncommitted);
                lines.push(Line::styled(text, Style::new().fg(t.warning)));
            }
            f.render_widget(Paragraph::new(lines), note);
        }
    }
    crate::ui::footer(f, t, footer, &workflow_hints(s));
    if let Some((parts, at)) = &s.picking {
        render_picking(f, app, s, parts, *at);
    }
}

fn render_picking(f: &mut Frame, app: &App, s: &WorkflowState, parts: &[(String, Part)], at: usize) {
    let t = &app.theme;
    let height = (parts.len() as u16 + 4).min(24);
    let area = crate::ui::centered(crate::ui::overlay_screen(app, f.area()), 84, height);
    let inner = crate::ui::dialog_frame(f, app, area, "Which roles take part?", true);
    let [list, note, footer] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)]).areas(inner);
    let width = parts.iter().map(|(r, _)| r.chars().count()).max().unwrap_or(0);
    let items: Vec<ListItem> = parts
        .iter()
        .map(|(role, part)| {
            let on = *part != Part::Off;
            let about = crate::roles::summary(role);
            ListItem::new(Line::from(vec![
                Span::styled(
                    if on { "[x] " } else { "[ ] " },
                    Style::new().fg(if on { t.success } else { t.muted }),
                ),
                Span::styled(format!("{role:<width$}  "), Style::new().fg(t.fg).bold()),
                Span::styled(format!("{:<22}", part.label()), Style::new().fg(t.info)),
                Span::styled(about, Style::new().fg(t.muted)),
            ]))
        })
        .collect();
    let mut st = ListState::default().with_selected(Some(at));
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(crate::ui::list_highlight(t))
            .highlight_symbol(crate::ui::LIST_SYMBOL),
        list,
        &mut st,
    );
    error_line(f, app, note, &s.error);
    crate::ui::footer(f, t, footer, &workflow_hints(s));
}
