//! Modal dialogs, one file each, plus the field widgets they share.

use std::path::Path;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Wrap};

use super::dir_picker::DirPickerState;
use super::input::{TextInput, complete_dir, expand_tilde, tildify};
use crate::app::{App, Mode, ModeResult, NewWorktreeTab};
use crate::config::{AgentProfile, BriefingMode};
use crate::event::TabId;
use crate::fuzzy;

mod close_worktree;
mod compose;
mod confirm;
mod new_tab;
mod profile_editor;
mod rename;
mod start_workflow;
mod workspace_form;

pub use close_worktree::*;
pub use compose::*;
pub use confirm::*;
pub use new_tab::*;
pub use profile_editor::*;
pub use rename::*;
pub use start_workflow::*;
pub use workspace_form::*;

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

/// A labelled input field on one row.
fn inline_field(f: &mut Frame, app: &App, area: Rect, name: &str, input: &TextInput, focused: bool, hint: &str) {
    const LABEL: u16 = 13;
    let marker = Span::styled(if focused { "▌ " } else { "  " }, Style::new().fg(app.theme.accent));
    f.render_widget(Line::from(vec![marker, label(app, name, focused)]), area);
    let row = Rect::new(area.x + LABEL, area.y, area.width.saturating_sub(LABEL), area.height);
    input.render(f, row, &app.theme, focused, hint);
}

/// Says that a role comes with instructions, or which ones do.
fn role_note(role: &str) -> Option<String> {
    if role.trim().is_empty() {
        return Some(format!("Known: {}", crate::roles::names().join(" ")));
    }
    crate::roles::brief(role).map(|_| "The agent gets the instructions for this role.".into())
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
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(if focused { "▌ " } else { "  " }, Style::new().fg(t.accent)),
            crate::ui::button(t, "Browse…", focused, false),
            Span::styled("  choose the folder interactively (Ctrl+O)", Style::new().fg(t.muted)),
        ])),
        area,
    );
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
