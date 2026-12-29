//! The Roles category of the Settings screen: read, write and delete the
//! instructions that come with roles.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use super::input::TextInput;
use super::textarea::TextArea;
use crate::app::{App, ModeResult};
use crate::notify::Level;
use crate::roles::{self, Source};

/// What a new role starts with.
const TEMPLATE: &str = "You review changes for … . You don't edit files; you report.
- Read the task and the diff with `aiparty review show <number>`, then the code around the changes.
- For each finding give the file and line, what goes wrong, and a severity: blocking or minor.
- Ask for changes only if something is blocking: `aiparty review changes <number> \"<findings>\"`.
  Otherwise `aiparty review pass <number> \"<minor findings, if any>\"`.";

struct Editor {
    name: String,
    area: TextArea,
    /// The text on disk, to notice unsaved changes.
    saved: String,
    /// Esc was pressed once with unsaved changes.
    leaving: bool,
}

pub struct RolesState {
    names: Vec<String>,
    selected: usize,
    scroll: u16,
    /// The name of a new role being typed.
    naming: Option<TextInput>,
    editor: Option<Editor>,
    /// Asking whether to delete the selected role.
    deleting: bool,
    error: Option<String>,
}

impl Default for RolesState {
    fn default() -> RolesState {
        RolesState {
            names: roles::names(),
            selected: 0,
            scroll: 0,
            naming: None,
            editor: None,
            deleting: false,
            error: None,
        }
    }
}

impl RolesState {
    /// Something is being typed or asked: all keys belong to it.
    pub fn is_busy(&self) -> bool {
        self.editor.is_some() || self.naming.is_some() || self.deleting
    }

    fn current(&self) -> Option<&str> {
        self.names.get(self.selected).map(String::as_str)
    }

    fn reload(&mut self, select: &str) {
        self.names = roles::names();
        self.selected = self
            .names
            .iter()
            .position(|n| n == select)
            .unwrap_or(self.selected.min(self.names.len().saturating_sub(1)));
        self.scroll = 0;
    }

    fn select(&mut self, i: usize) {
        self.selected = i.min(self.names.len().saturating_sub(1));
        self.scroll = 0;
    }

    fn edit(&mut self, name: &str) {
        let saved = roles::brief(name).unwrap_or_default();
        self.editor = Some(Editor {
            area: TextArea::new(if saved.is_empty() { TEMPLATE } else { &saved }),
            name: name.to_string(),
            saved,
            leaving: false,
        });
        self.error = None;
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(e) = &mut self.editor {
            e.area.insert_str(text);
        } else if let Some(i) = &mut self.naming {
            i.insert_str(text.lines().next().unwrap_or(""));
        }
    }
}

pub fn hints(app: &App, s: &RolesState) -> Vec<super::Hint> {
    if let Some(e) = &s.editor {
        let leave = if e.leaving { "discard the changes" } else { "back" };
        return super::hints(&[("Ctrl+S", "save"), ("Esc", leave)]);
    }
    if s.naming.is_some() {
        return super::hints(&[("Enter", "write its instructions"), ("Esc", "cancel")]);
    }
    let source = s.current().map(roles::source);
    if s.deleting {
        return super::hints(&[("y", "yes"), ("n/Esc", "no")]);
    }
    let mut v = vec![("↑↓", "select"), ("Enter", "edit"), ("n", "new role")];
    match source {
        Some(Source::Own) => v.push(("d", "delete")),
        Some(Source::Changed) => v.push(("d", "reset to built-in")),
        _ => {}
    }
    if s.current().is_some_and(|n| app.tabs_with_role(n) > 0) {
        v.push(("t", "tell its tabs"));
    }
    v.extend([("Tab", "categories"), ("Esc", "close")]);
    super::hints(&v)
}

pub fn handle_key(app: &mut App, s: &mut RolesState, key: KeyEvent) -> ModeResult {
    if let Some(e) = &mut s.editor {
        if key.code == KeyCode::Char('s') && key.modifiers.contains(KeyModifiers::CONTROL) {
            let (name, text) = (e.name.clone(), e.area.text());
            match roles::save(&name, &text) {
                Ok(()) => {
                    s.editor = None;
                    s.reload(&name);
                    let n = app.tabs_with_role(&name);
                    let body = match n {
                        0 => "tabs opened with this role get it".to_string(),
                        n => format!("{n} running tab(s) still have the old instructions; t tells them"),
                    };
                    app.notifier.toast(&format!("Saved {name}"), &body, Level::Success);
                    s.error = None;
                }
                Err(err) => s.error = Some(err),
            }
            return ModeResult::Keep;
        }
        if key.code == KeyCode::Esc {
            let text = e.area.text();
            let unsaved = text.trim() != e.saved && !(e.saved.is_empty() && text == TEMPLATE);
            if unsaved && !e.leaving {
                e.leaving = true;
                s.error = Some("not saved yet: Ctrl+S saves, Esc again discards the changes".into());
            } else {
                s.editor = None;
                s.error = None;
            }
            return ModeResult::Keep;
        }
        if e.area.handle(&key) {
            e.leaving = false;
            s.error = None;
        }
        return ModeResult::Keep;
    }
    if let Some(input) = &mut s.naming {
        match key.code {
            KeyCode::Esc => {
                s.naming = None;
                s.error = None;
            }
            KeyCode::Enter => {
                let name = input.value.trim().to_ascii_lowercase();
                if !roles::valid_name(&name) {
                    s.error = Some("a name has letters, digits, - and _ only".into());
                } else if s.names.contains(&name) {
                    s.error = Some(format!("there is a role {name} already"));
                } else {
                    s.naming = None;
                    s.edit(&name);
                }
            }
            _ => {
                if input.handle(&key) {
                    s.error = None;
                }
            }
        }
        return ModeResult::Keep;
    }
    let name = s.current().map(str::to_string);
    if s.deleting {
        match (key.code, name) {
            (KeyCode::Char('y' | 'Y'), Some(name)) => {
                s.deleting = false;
                match roles::remove(&name) {
                    Ok(()) => s.reload(&name),
                    Err(e) => s.error = Some(e),
                }
            }
            (KeyCode::Char('n' | 'N') | KeyCode::Esc, _) => s.deleting = false,
            _ => {}
        }
        return ModeResult::Keep;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return ModeResult::Close,
        KeyCode::Up | KeyCode::Char('k') => s.select(s.selected.saturating_sub(1)),
        KeyCode::Down | KeyCode::Char('j') => s.select(s.selected + 1),
        KeyCode::Home | KeyCode::Char('g') => s.select(0),
        KeyCode::End | KeyCode::Char('G') => s.select(usize::MAX),
        KeyCode::PageDown => s.scroll = s.scroll.saturating_add(5).min(500),
        KeyCode::PageUp => s.scroll = s.scroll.saturating_sub(5),
        KeyCode::Char('n') => s.naming = Some(TextInput::default()),
        KeyCode::Enter | KeyCode::Char('e') => {
            if let Some(n) = name {
                s.edit(&n);
            }
        }
        KeyCode::Char('d') | KeyCode::Delete => {
            s.deleting = name.is_some_and(|n| roles::source(&n) != Source::BuiltIn);
        }
        KeyCode::Char('t') => {
            if let Some(n) = name {
                let told = app.tell_role(&n);
                if told > 0 {
                    let title = format!("Telling {told} tab(s)");
                    app.notifier
                        .toast(&title, "they get the instructions once idle", Level::Info);
                }
            }
        }
        _ => {}
    }
    ModeResult::Keep
}

/// The list and the selected role's instructions, side by side. The editor
/// uses all of `whole` instead.
pub fn render(f: &mut Frame, app: &App, s: &RolesState, whole: Rect, area: Rect, focused: bool) {
    let t = &app.theme;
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
    let note = match (&s.error, s.deleting, s.current()) {
        (Some(e), _, _) => Some(Line::styled(format!("✕ {e}"), Style::new().fg(t.error))),
        (_, true, Some(n)) => {
            let what = match roles::source(n) {
                Source::Changed => format!("Use the built-in instructions of {n} again? (y/n)"),
                _ => format!("Delete the role {n}? (y/n)"),
            };
            Some(Line::styled(what, Style::new().fg(t.warning)))
        }
        _ => None,
    };
    let area = if s.editor.is_some() { whole } else { area };
    let [area, note_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(note.is_some() as u16)]).areas(area);
    if let Some(note) = note {
        f.render_widget(note, note_area);
    }
    if let Some(e) = &s.editor {
        f.render_widget(Clear, area);
        let block = pane(format!("Instructions for {}", e.name), true).style(Style::new().bg(t.surface));
        let text = block.inner(area);
        f.render_widget(block, area);
        e.area.render(f, text, t);
        return;
    }
    // Names don't need more than this; a narrow screen shows only them.
    let list_width = if area.width < 50 { area.width } else { 26 };
    let [left, right] = Layout::horizontal([Constraint::Length(list_width), Constraint::Min(0)]).areas(area);
    let block = pane(format!("Roles ({})", s.names.len()), focused);
    let mut list = block.inner(left);
    f.render_widget(block, left);
    if let Some(input) = &s.naming {
        let row = Rect::new(list.x, list.y, list.width, 1.min(list.height));
        input.render(f, row, t, true, "name, e.g. docs");
        list = Rect::new(list.x, list.y + row.height, list.width, list.height - row.height);
    }
    let items: Vec<ListItem> = s
        .names
        .iter()
        .map(|n| {
            let what = match roles::source(n) {
                Source::BuiltIn => "",
                Source::Changed => "  changed",
                Source::Own => "  yours",
            };
            ListItem::new(Line::from(vec![
                Span::styled(n.clone(), Style::new().fg(t.fg).bold()),
                Span::styled(what, Style::new().fg(t.info)),
            ]))
        })
        .collect();
    let mut state = ListState::default().with_selected(focused.then_some(s.selected));
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(super::list_highlight(t))
            .highlight_symbol(super::LIST_SYMBOL),
        list,
        &mut state,
    );
    if right.width > 2 {
        let name = s.current().unwrap_or("");
        f.render_widget(
            Paragraph::new(roles::brief(name).unwrap_or_default())
                .style(Style::new().fg(t.fg))
                .wrap(Wrap { trim: false })
                .scroll((s.scroll, 0))
                .block(pane(format!("Instructions for {name}"), false)),
            right,
        );
    }
}
