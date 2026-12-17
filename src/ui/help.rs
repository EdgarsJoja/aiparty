//! Help overlay generated from the live keymap.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::action::Action;
use crate::app::{App, ModeResult};

#[derive(Default)]
pub struct HelpState {
    pub scroll: u16,
}

pub fn handle_key(app: &mut App, s: &mut HelpState, key: KeyEvent) -> ModeResult {
    if app.keymap.lookup(&key) == Some(Action::Help) {
        return ModeResult::Close;
    }
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => s.scroll = s.scroll.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => s.scroll = s.scroll.saturating_add(1),
        KeyCode::PageUp => s.scroll = s.scroll.saturating_sub(10),
        KeyCode::PageDown => s.scroll = s.scroll.saturating_add(10),
        _ => return ModeResult::Close,
    }
    ModeResult::Keep
}

fn section<'a>(app: &App, title: &str) -> Line<'a> {
    Line::from(Span::styled(
        title.to_string(),
        Style::new().fg(app.theme.accent).bold(),
    ))
}

fn row<'a>(app: &App, keys: String, desc: String) -> Line<'a> {
    let t = &app.theme;
    Line::from(vec![
        Span::styled(format!("  {keys:<26}"), Style::new().fg(t.fg).bold()),
        Span::styled(desc, Style::new().fg(t.muted)),
    ])
}

pub fn render(f: &mut Frame, app: &App, s: &HelpState) {
    let t = &app.theme;
    let area = super::centered(f.area(), 76, 40);
    let inner = super::dialog_frame(f, app, area, "Keyboard shortcuts", true);
    let [body, footer] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);

    let mut lines = vec![section(app, "Global")];
    let km = &app.keymap;
    // Collapse goto 1..9 into one row.
    for a in Action::bindable() {
        match a {
            Action::GotoTab(1) => {
                let first = km.hint(Action::GotoTab(1));
                let last = km.hint(Action::GotoTab(9));
                lines.push(row(app, format!("{first} … {last}"), "Go to tab 1–9".into()));
            }
            Action::GotoTab(_) => {}
            a => {
                let h = km.hint(a);
                if !h.is_empty() {
                    lines.push(row(app, h, a.description()));
                }
            }
        }
    }
    lines.push(Line::from(""));
    lines.push(section(app, "In a terminal tab"));
    lines.push(row(
        app,
        "Enter (exited / stopped)".into(),
        "Start the process again".into(),
    ));
    lines.push(row(app, "Esc / q (while scrolled)".into(), "Leave scrollback".into()));
    lines.push(row(app, "everything else".into(), "Sent to the agent".into()));
    lines.push(Line::from(""));
    lines.push(section(
        app,
        &format!("Copy mode ({})", app.keymap.hint(Action::CopyMode)),
    ));
    lines.push(row(app, "←↓↑→ / h j k l".into(), "Move the cursor".into()));
    lines.push(row(
        app,
        "w / b · 0 / $".into(),
        "Next / previous word · line start / end".into(),
    ));
    lines.push(row(
        app,
        "PgUp / PgDn · Ctrl+u / Ctrl+d".into(),
        "Page / half page".into(),
    ));
    lines.push(row(app, "g / G".into(), "Top of scrollback / bottom".into()));
    lines.push(row(app, "Ctrl+← / Ctrl+→".into(), "Previous / next word".into()));
    lines.push(row(
        app,
        "Shift + arrows, Home, End, PgUp, PgDn".into(),
        "Select, as in an editor".into(),
    ));
    lines.push(row(
        app,
        "v or Space / V".into(),
        "Select characters / whole lines (sticky)".into(),
    ));
    lines.push(row(
        app,
        "y, Enter or Ctrl+Shift+C".into(),
        "Copy (the line, if nothing is selected) and exit".into(),
    ));
    lines.push(row(app, "Esc / q".into(), "Clear the selection / exit".into()));
    lines.push(Line::from(""));
    lines.push(section(app, "Mouse"));
    lines.push(row(app, "Mouse drag".into(), "Select and copy text".into()));
    lines.push(row(app, "Mouse wheel".into(), "Scroll back".into()));
    lines.push(row(
        app,
        "Shift + mouse drag".into(),
        "Your terminal's own selection".into(),
    ));
    lines.push(Line::from(""));
    lines.push(section(app, "In lists and dialogs"));
    lines.push(row(app, "↑ ↓ / j k".into(), "Move".into()));
    lines.push(row(app, "Tab / Shift+Tab".into(), "Next / previous field".into()));
    lines.push(row(app, "Enter".into(), "Confirm / open".into()));
    lines.push(row(app, "Esc".into(), "Close / cancel".into()));
    lines.push(Line::from(""));
    lines.push(section(app, "Message board"));
    lines.push(row(app, "PgUp / PgDn".into(), "Scroll a long message".into()));
    lines.push(row(app, "Shift+↑ / Shift+↓".into(), "Scroll it by one line".into()));
    lines.push(Line::from(""));
    lines.push(section(app, "Workspace manager"));
    lines.push(row(
        app,
        "n / e / d".into(),
        "New / edit (name, root folder) / delete".into(),
    ));
    lines.push(row(
        app,
        "s".into(),
        "Stop all processes (tabs kept) / start them again".into(),
    ));
    lines.push(row(app, "/".into(), "Filter".into()));
    lines.push(Line::from(""));
    lines.push(section(app, "Folder fields & folder picker"));
    lines.push(row(app, "Ctrl+O or Browse…".into(), "Open the folder picker".into()));
    lines.push(row(app, "Tab (in the field)".into(), "Complete a typed path".into()));
    lines.push(row(
        app,
        "Enter / →".into(),
        "Open folder (or \"Use this folder\")".into(),
    ));
    lines.push(row(app, "← / Backspace".into(), "Parent folder".into()));
    lines.push(row(
        app,
        "type".into(),
        "Filter; start with / or ~ to type a path".into(),
    ));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Tip: Alt keys not working? Enable \"Option sends Esc+\" (macOS) or use a kitty-protocol terminal.",
        Style::new().fg(t.muted).italic(),
    )));

    let max_scroll = (lines.len() as u16).saturating_sub(body.height);
    f.render_widget(Paragraph::new(lines).scroll((s.scroll.min(max_scroll), 0)), body);
    f.render_widget(
        Paragraph::new(super::hints_line(t, &[("↑↓", "scroll"), ("any key", "close")])),
        footer,
    );
}
