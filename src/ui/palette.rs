//! Command palette: fuzzy search over actions, workspaces, tabs and themes.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState};

use super::input::TextInput;
use crate::action::Action;
use crate::app::{App, ModeResult};
use crate::fuzzy;

#[derive(Debug, Clone)]
pub enum PaletteCmd {
    Action(Action),
    Workspace(usize),
    Tab(usize, usize),
    Theme(String),
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub label: String,
    pub hint: String,
    pub cmd: PaletteCmd,
}

pub struct PaletteState {
    pub input: TextInput,
    pub selected: usize,
    entries: Vec<Entry>,
}

impl PaletteState {
    pub fn new(app: &App) -> PaletteState {
        let mut entries = vec![];
        let mut actions = Action::bindable();
        actions.retain(|a| !matches!(a, Action::GotoTab(_) | Action::CommandPalette));
        actions.push(Action::TestNotification);
        for a in actions {
            entries.push(Entry {
                label: a.description(),
                hint: app.keymap.hint(a),
                cmd: PaletteCmd::Action(a),
            });
        }
        for (wi, w) in app.workspaces.iter().enumerate() {
            entries.push(Entry {
                label: format!("Workspace: {}", w.name),
                hint: format!("{} tabs", w.tabs.len()),
                cmd: PaletteCmd::Workspace(wi),
            });
            for (ti, t) in w.tabs.iter().enumerate() {
                entries.push(Entry {
                    label: format!("Tab: {} / {}", w.name, t.title),
                    hint: t.profile.clone(),
                    cmd: PaletteCmd::Tab(wi, ti),
                });
            }
        }
        for th in &app.themes {
            let current = if th.name == app.theme.name { "current" } else { "" };
            entries.push(Entry {
                label: format!("Theme: {}{}", th.name, if th.is_light() { " (light)" } else { "" }),
                hint: current.into(),
                cmd: PaletteCmd::Theme(th.name.clone()),
            });
        }
        PaletteState {
            input: TextInput::default(),
            selected: 0,
            entries,
        }
    }

    fn matches(&self) -> Vec<(usize, Vec<usize>)> {
        fuzzy::rank(&self.input.value, self.entries.iter().map(|e| e.label.as_str()))
    }
}

pub fn hints(_app: &App, s: &PaletteState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    let matches = s.matches();
    let enter = match matches.get(s.selected).map(|(i, _)| &s.entries[*i].cmd) {
        Some(PaletteCmd::Action(_)) => "run",
        Some(PaletteCmd::Workspace(_)) => "open workspace",
        Some(PaletteCmd::Tab(..)) => "open tab",
        Some(PaletteCmd::Theme(_)) => "use theme",
        None => "",
    };
    let mut v = vec![];
    if !enter.is_empty() {
        v.extend(h(&[("↑↓", "move"), ("Enter", enter)]));
    }
    v.extend(h(&[("type", "to filter"), ("Esc", "close")]));
    v
}

pub fn handle_key(app: &mut App, s: &mut PaletteState, key: KeyEvent) -> ModeResult {
    let matches = s.matches();
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if app.keymap.lookup(&key) == Some(Action::CommandPalette) {
        return ModeResult::Close;
    }
    match key.code {
        KeyCode::Esc => ModeResult::Close,
        KeyCode::Up => {
            s.selected = s.selected.saturating_sub(1);
            ModeResult::Keep
        }
        KeyCode::Char('p') | KeyCode::Char('k') if ctrl => {
            s.selected = s.selected.saturating_sub(1);
            ModeResult::Keep
        }
        KeyCode::Down | KeyCode::Tab => {
            s.selected = (s.selected + 1).min(matches.len().saturating_sub(1));
            ModeResult::Keep
        }
        KeyCode::Char('n') | KeyCode::Char('j') if ctrl => {
            s.selected = (s.selected + 1).min(matches.len().saturating_sub(1));
            ModeResult::Keep
        }
        KeyCode::Enter => {
            let Some((idx, _)) = matches.get(s.selected) else {
                return ModeResult::Keep;
            };
            let cmd = s.entries[*idx].cmd.clone();
            // The palette is already popped, so actions may open new overlays.
            match cmd {
                PaletteCmd::Action(a) => app.do_action(a),
                PaletteCmd::Workspace(w) => app.switch_workspace(w),
                PaletteCmd::Tab(w, t) => app.goto_tab(w, t),
                PaletteCmd::Theme(name) => app.set_theme(&name),
            }
            ModeResult::Close
        }
        _ => {
            if s.input.handle(&key) {
                s.selected = 0;
            }
            ModeResult::Keep
        }
    }
}

pub fn render(f: &mut Frame, app: &App, s: &PaletteState) {
    let t = &app.theme;
    let screen = crate::ui::overlay_screen(app, f.area());
    let w = 72.min(screen.width.saturating_sub(4));
    let h = 20.min(screen.height.saturating_sub(4));
    let area = Rect::new(screen.x + (screen.width - w) / 2, screen.y + screen.height / 6, w, h);
    let inner = super::dialog_frame(f, app, area, "Command palette", true);
    let [input_area, list_area, footer] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    super::footer(f, t, footer, &hints(app, s));

    f.render_widget(Span::styled("❯ ", Style::new().fg(t.accent).bold()), input_area);
    s.input.render(
        f,
        Rect::new(input_area.x + 2, input_area.y, input_area.width.saturating_sub(2), 1),
        t,
        true,
        "Type a command, workspace, tab or theme…",
    );
    f.render_widget(
        Block::new()
            .borders(Borders::BOTTOM)
            .border_style(Style::new().fg(t.border)),
        input_area,
    );

    let matches = s.matches();
    let items: Vec<ListItem> = matches
        .iter()
        .map(|(idx, hl)| {
            let e = &s.entries[*idx];
            let mut spans = super::fuzzy_spans(&e.label, hl, Style::new().fg(t.fg), t);
            let used = e.label.chars().count() + e.hint.chars().count() + 3;
            spans.push(Span::raw(" ".repeat((list_area.width as usize).saturating_sub(used))));
            spans.push(Span::styled(e.hint.clone(), Style::new().fg(t.muted)));
            ListItem::new(Line::from(spans))
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(s.selected.min(matches.len().saturating_sub(1))));
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(crate::ui::list_highlight(t))
            .highlight_symbol(crate::ui::LIST_SYMBOL),
        list_area,
        &mut state,
    );
}
