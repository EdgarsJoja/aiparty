//! Help overlay generated from the live keymap.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::input::TextInput;
use crate::action::Action;
use crate::app::{App, ModeResult};

#[derive(Default)]
pub struct HelpState {
    pub scroll: u16,
    pub filter: TextInput,
    pub filtering: bool,
}

pub fn handle_key(app: &mut App, s: &mut HelpState, key: KeyEvent) -> ModeResult {
    if app.keymap.lookup(&key) == Some(Action::Help) {
        return ModeResult::Close;
    }
    match key.code {
        KeyCode::Up => s.scroll = s.scroll.saturating_sub(1),
        KeyCode::Down => s.scroll = s.scroll.saturating_add(1),
        KeyCode::PageUp => s.scroll = s.scroll.saturating_sub(10),
        KeyCode::PageDown => s.scroll = s.scroll.saturating_add(10),
        KeyCode::Esc if s.filtering || !s.filter.value.is_empty() => {
            s.filtering = false;
            s.filter.set("");
            s.scroll = 0;
        }
        KeyCode::Enter if s.filtering => s.filtering = false,
        _ if s.filtering => {
            if s.filter.handle(&key) {
                s.scroll = 0;
            }
        }
        KeyCode::Char('k') => s.scroll = s.scroll.saturating_sub(1),
        KeyCode::Char('j') => s.scroll = s.scroll.saturating_add(1),
        KeyCode::Char('/') => s.filtering = true,
        _ => return ModeResult::Close,
    }
    ModeResult::Keep
}

/// A help line: a section title, or a row of keys and what they do.
enum Entry {
    Section(String),
    Row(String, String),
    Blank,
    Tip(String),
}

fn section(_: &App, title: &str) -> Entry {
    Entry::Section(title.to_string())
}

fn row(_: &App, keys: String, desc: String) -> Entry {
    Entry::Row(keys, desc)
}

/// The lines to show: everything, or the rows matching `filter` (fuzzy, on
/// keys and description) under their section titles, with the matches marked.
fn visible<'a>(app: &App, entries: &[Entry], filter: &str) -> Vec<Line<'a>> {
    let t = &app.theme;
    let key_col = |keys: &str| {
        if keys.chars().count() >= 26 {
            format!("{keys}  ")
        } else {
            format!("{keys:<26}")
        }
    };
    // Rows containing the text as typed, if any; otherwise fuzzy matches.
    let lower = filter.to_lowercase();
    let exact = !filter.is_empty()
        && entries.iter().any(|e| match e {
            Entry::Row(k, d) => format!("{} {d}", key_col(k)).to_lowercase().contains(&lower),
            _ => false,
        });
    let mut out = vec![];
    let mut pending_section: Option<&str> = None;
    for e in entries {
        match e {
            Entry::Section(title) => {
                if filter.is_empty() {
                    out.push(Line::from(Span::styled(
                        title.clone(),
                        Style::new().fg(t.accent).bold(),
                    )));
                } else {
                    pending_section = Some(title);
                }
            }
            Entry::Row(keys, desc) => {
                let keys_col = key_col(keys);
                let text = format!("{keys_col}{desc}");
                let matched = if filter.is_empty() {
                    vec![]
                } else if exact {
                    let lt = text.to_lowercase();
                    let Some(b) = lt.find(&lower) else { continue };
                    let start = lt[..b].chars().count();
                    (start..start + filter.chars().count()).collect()
                } else {
                    match crate::fuzzy::fuzzy_match(filter, &text) {
                        Some((_, m)) => m,
                        None => continue,
                    }
                };
                if let Some(title) = pending_section.take() {
                    if !out.is_empty() {
                        out.push(Line::from(""));
                    }
                    out.push(Line::from(Span::styled(
                        title.to_string(),
                        Style::new().fg(t.accent).bold(),
                    )));
                }
                let n = keys_col.chars().count();
                let (mk, md): (Vec<usize>, Vec<usize>) = matched.iter().partition(|&&i| i < n);
                let md: Vec<usize> = md.iter().map(|i| i - n).collect();
                let mut spans = vec![Span::raw("  ")];
                spans.extend(super::fuzzy_spans(&keys_col, &mk, Style::new().fg(t.fg).bold(), t));
                spans.extend(super::fuzzy_spans(desc, &md, Style::new().fg(t.muted), t));
                out.push(Line::from(spans));
            }
            Entry::Blank if filter.is_empty() => out.push(Line::from("")),
            Entry::Tip(text) if filter.is_empty() => out.push(Line::from(Span::styled(
                text.clone(),
                Style::new().fg(t.muted).italic(),
            ))),
            _ => {}
        }
    }
    if out.is_empty() {
        out.push(Line::from(Span::styled(
            "  no shortcut matches",
            Style::new().fg(t.muted).italic(),
        )));
    }
    out
}

pub fn render(f: &mut Frame, app: &App, s: &HelpState) {
    let t = &app.theme;
    let area = super::centered(crate::ui::overlay_screen(app, f.area()), 76, 40);
    let inner = super::dialog_frame(f, app, area, "Keyboard shortcuts", true);
    let [filter_area, body, footer] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    let fl = ratatui::layout::Rect::new(filter_area.x, filter_area.y, filter_area.width, 1);
    f.render_widget(
        Span::styled(
            "/ ",
            Style::new().fg(if s.filtering { t.accent } else { t.muted }).bold(),
        ),
        fl,
    );
    s.filter.render(
        f,
        ratatui::layout::Rect::new(fl.x + 2, fl.y, fl.width.saturating_sub(2), 1),
        t,
        s.filtering,
        if s.filtering {
            "type to find a shortcut…"
        } else {
            "press / to find a shortcut"
        },
    );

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
    lines.push(Entry::Blank);
    lines.push(section(app, "In a terminal tab"));
    lines.push(row(
        app,
        "Enter (exited / stopped)".into(),
        "Start the process again".into(),
    ));
    lines.push(row(app, "Esc / q (while scrolled)".into(), "Leave scrollback".into()));
    lines.push(row(app, "everything else".into(), "Sent to the agent".into()));
    lines.push(row(
        app,
        "1–9 / Enter (no tabs)".into(),
        "Start an agent from the start screen".into(),
    ));
    lines.push(Entry::Blank);
    lines.push(section(
        app,
        &format!("Split view ({})", app.keymap.hint(Action::SplitPane)),
    ));
    lines.push(row(
        app,
        app.keymap.hint(Action::SplitPane),
        "Show one more tab beside the others (up to 4)".into(),
    ));
    lines.push(row(
        app,
        app.keymap.hint(Action::FocusNextPane) + " / mouse click",
        "Focus the next pane / the clicked one".into(),
    ));
    lines.push(row(
        app,
        app.keymap.hint(Action::PrevTab) + " / " + &app.keymap.hint(Action::NextTab),
        "A tab not shown replaces the focused pane".into(),
    ));
    lines.push(row(
        app,
        app.keymap.hint(Action::ZoomPane),
        "Zoom the focused pane (toggle)".into(),
    ));
    lines.push(row(
        app,
        app.keymap.hint(Action::ClosePane),
        "Take the focused tab out of the view".into(),
    ));
    lines.push(Entry::Blank);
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
    lines.push(row(
        app,
        format!("/ · ? · {}", app.keymap.hint(Action::Search)),
        "Search down · up · up (from anywhere)".into(),
    ));
    lines.push(row(app, "n / N".into(), "Next / previous match".into()));
    lines.push(row(
        app,
        "Esc (while searching)".into(),
        "Cancel / clear the matches".into(),
    ));
    lines.push(Entry::Blank);
    lines.push(section(app, "Mouse"));
    lines.push(row(app, "Mouse drag".into(), "Select and copy text".into()));
    lines.push(row(
        app,
        "Mouse wheel".into(),
        "Scroll back (the pane under the pointer)".into(),
    ));
    lines.push(row(
        app,
        "Click / wheel on the tab bar".into(),
        "Open a tab / switch tabs".into(),
    ));
    lines.push(row(
        app,
        "Drag a tab".into(),
        format!(
            "Move it (also {} / {})",
            app.keymap.hint(Action::MoveTabLeft),
            app.keymap.hint(Action::MoveTabRight)
        ),
    ));
    lines.push(row(app, "Middle-click a tab".into(), "Close it".into()));
    lines.push(row(app, "Click the workspace name".into(), "Workspace manager".into()));
    lines.push(row(
        app,
        "Click a toast".into(),
        "Open its tab (right-click: dismiss)".into(),
    ));
    lines.push(row(
        app,
        "Shift + mouse drag".into(),
        "Your terminal's own selection".into(),
    ));
    lines.push(Entry::Blank);
    lines.push(section(app, "In lists and dialogs"));
    lines.push(row(app, "↑ ↓ / j k".into(), "Move".into()));
    lines.push(row(app, "Tab / Shift+Tab".into(), "Next / previous field".into()));
    lines.push(row(app, "Enter".into(), "Confirm / open".into()));
    lines.push(row(app, "Esc".into(), "Close / cancel".into()));
    lines.push(Entry::Blank);
    lines.push(section(app, "Message board"));
    lines.push(row(app, "PgUp / PgDn".into(), "Scroll a long message".into()));
    lines.push(row(app, "Shift+↑ / Shift+↓".into(), "Scroll it by one line".into()));
    lines.push(Entry::Blank);
    lines.push(section(app, "Approval inbox"));
    lines.push(row(app, "0–9 y n ↑↓ Enter".into(), "Answer the agent shown".into()));
    lines.push(row(app, "x".into(), "Send it Esc (Esc itself closes the inbox)".into()));
    lines.push(row(
        app,
        "Tab / Shift+Tab".into(),
        "Next / previous waiting agent".into(),
    ));
    lines.push(row(app, "o".into(), "Open its tab".into()));
    lines.push(Entry::Blank);
    lines.push(section(app, "Changes (diff viewer)"));
    lines.push(row(app, "n / N".into(), "Next / previous hunk, across files".into()));
    lines.push(row(app, "c".into(), "Comment on the selected line".into()));
    lines.push(row(app, "s".into(), "Send all comments to the tab's agent".into()));
    lines.push(Entry::Blank);
    lines.push(section(app, "Overview"));
    lines.push(row(
        app,
        "Space".into(),
        "Mark a tab; Enter opens the marked ones side by side".into(),
    ));
    lines.push(row(
        app,
        "Mouse".into(),
        "Hover highlights, click opens, wheel moves".into(),
    ));
    lines.push(Entry::Blank);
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
    lines.push(Entry::Blank);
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
    lines.push(Entry::Blank);
    lines.push(Entry::Tip(
        "Tip: Alt keys not working? Enable \"Option sends Esc+\" (macOS) or use a kitty-protocol terminal.".into(),
    ));

    let mut lines = visible(app, &lines, &s.filter.value);
    if s.filter.value.is_empty() && !app.cfg.appearance.ascii_icons && body.height >= 20 {
        let about = Span::styled("Many CLI AI agents, side by side", Style::new().fg(t.muted));
        let mut top = super::logo::beside(t, vec![super::logo::name(t), Line::from(about)]);
        top.push(Line::from(""));
        lines.splice(0..0, top);
    }
    let max_scroll = (lines.len() as u16).saturating_sub(body.height);
    f.render_widget(Paragraph::new(lines).scroll((s.scroll.min(max_scroll), 0)), body);
    crate::ui::footer(f, t, footer, &hints(s));
}

pub fn hints(s: &HelpState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    if s.filtering {
        h(&[
            ("type", "to find"),
            ("↑↓", "scroll"),
            ("Enter", "done"),
            ("Esc", "clear"),
        ])
    } else if !s.filter.value.is_empty() {
        h(&[
            ("↑↓", "scroll"),
            ("/", "change search"),
            ("Esc", "clear search"),
            ("any key", "close"),
        ])
    } else {
        h(&[("↑↓/jk", "scroll"), ("/", "find"), ("any key", "close")])
    }
}
