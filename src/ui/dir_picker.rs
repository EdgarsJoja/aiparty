//! Interactive folder browser used by every directory field.
//!
//! Enter opens a folder (or selects "Use this folder"), ← goes up, typing
//! filters. A filter starting with `/` or `~` is a path typed by hand:
//! Tab completes it and Enter jumps there.

use std::io;
use std::path::{Path, PathBuf};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};

use super::input::{TextInput, complete_dir, expand_tilde, tildify};
use crate::app::{App, ModeResult};
use crate::fuzzy;

/// Sub-directories of `path`, sorted case-insensitively.
pub fn list_dirs(path: &Path) -> io::Result<Vec<String>> {
    let mut dirs: Vec<String> = std::fs::read_dir(path)?
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    dirs.sort_by_key(|d| d.to_lowercase());
    Ok(dirs)
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Where to start browsing for a field value: the value itself if it is a
/// directory, else its nearest existing ancestor, else $HOME.
pub fn start_dir(input: &str) -> PathBuf {
    let input = input.trim();
    if input.is_empty() {
        return home();
    }
    let mut p = expand_tilde(input);
    if p.is_relative() {
        p = std::env::current_dir().unwrap_or_else(|_| home()).join(p);
    }
    loop {
        if p.is_dir() {
            return p.canonicalize().unwrap_or(p);
        }
        if !p.pop() {
            return home();
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Row {
    UseThis,
    Parent,
    Dir(usize, Vec<usize>),
    GoTo,
}

pub struct DirPickerState {
    pub cwd: PathBuf,
    entries: Vec<String>,
    pub filter: TextInput,
    pub selected: usize,
    pub error: Option<String>,
}

impl DirPickerState {
    pub fn new(field_value: &str) -> DirPickerState {
        let mut s = DirPickerState {
            cwd: PathBuf::new(),
            entries: vec![],
            filter: TextInput::default(),
            selected: 0,
            error: None,
        };
        if !s.navigate(start_dir(field_value)) {
            s.navigate(home());
        }
        s
    }

    fn path_mode(&self) -> bool {
        self.filter.value.starts_with('/') || self.filter.value.starts_with('~')
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = vec![Row::UseThis];
        if self.path_mode() {
            rows.push(Row::GoTo);
            return rows;
        }
        let f = self.filter.value.as_str();
        if f.is_empty() && self.cwd.parent().is_some() {
            rows.push(Row::Parent);
        }
        let show_hidden = f.starts_with('.');
        let visible: Vec<(usize, &String)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, n)| show_hidden || !n.starts_with('.'))
            .collect();
        for (vi, hl) in fuzzy::rank(f, visible.iter().map(|(_, n)| n.as_str())) {
            rows.push(Row::Dir(visible[vi].0, hl));
        }
        rows
    }

    /// Go to `path`; returns false (and sets an error) if it can't be listed.
    fn navigate(&mut self, path: PathBuf) -> bool {
        match list_dirs(&path) {
            Ok(entries) => {
                self.cwd = path.canonicalize().unwrap_or(path);
                self.entries = entries;
                self.filter.set("");
                self.selected = 0;
                self.error = None;
                true
            }
            Err(e) => {
                self.error = Some(format!("cannot open {}: {e}", tildify(&path)));
                false
            }
        }
    }

    fn go_up(&mut self) {
        let Some(parent) = self.cwd.parent().map(Path::to_path_buf) else {
            return;
        };
        let child = self.cwd.file_name().map(|n| n.to_string_lossy().to_string());
        if self.navigate(parent) {
            // Keep the folder we came from highlighted.
            if let Some(child) = child {
                if let Some(i) = self
                    .rows()
                    .iter()
                    .position(|r| matches!(r, Row::Dir(e, _) if self.entries[*e] == child))
                {
                    self.selected = i;
                }
            }
        }
    }

    fn open_selected(&mut self) -> bool {
        if let Some(Row::Dir(e, _)) = self.rows().get(self.selected) {
            let p = self.cwd.join(&self.entries[*e]);
            self.navigate(p);
            return true;
        }
        false
    }
}

/// Hand the chosen folder to the dialog underneath and close the picker.
fn pick(app: &mut App, path: &Path) -> ModeResult {
    if let Some(m) = app.modes.last_mut() {
        m.set_picked_dir(path);
    }
    ModeResult::Close
}

pub fn handle_key(app: &mut App, s: &mut DirPickerState, key: KeyEvent) -> ModeResult {
    let rows = s.rows();
    s.selected = s.selected.min(rows.len().saturating_sub(1));
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let filter_empty = s.filter.value.is_empty();
    match key.code {
        KeyCode::Esc if !filter_empty => s.filter.set(""),
        KeyCode::Esc => return ModeResult::Close,
        KeyCode::Up => s.selected = s.selected.saturating_sub(1),
        KeyCode::Char('p') | KeyCode::Char('k') if ctrl => s.selected = s.selected.saturating_sub(1),
        KeyCode::Down => s.selected = (s.selected + 1).min(rows.len().saturating_sub(1)),
        KeyCode::Char('n') | KeyCode::Char('j') if ctrl => {
            s.selected = (s.selected + 1).min(rows.len().saturating_sub(1))
        }
        KeyCode::Home => s.selected = 0,
        KeyCode::End => s.selected = rows.len().saturating_sub(1),
        KeyCode::Enter => match rows.get(s.selected) {
            Some(Row::UseThis) => {
                let p = s.cwd.clone();
                return pick(app, &p);
            }
            Some(Row::Parent) => s.go_up(),
            Some(Row::Dir(..)) => {
                s.open_selected();
            }
            Some(Row::GoTo) => {
                let target = expand_tilde(s.filter.value.trim());
                if target.is_dir() {
                    s.navigate(target);
                } else {
                    s.error = Some(format!("{} is not a folder", tildify(&target)));
                }
            }
            None => {}
        },
        KeyCode::Tab if s.path_mode() => {
            if let Some(c) = complete_dir(&s.filter.value) {
                s.filter.set(c);
                s.error = None;
            }
        }
        KeyCode::Tab | KeyCode::Right if matches!(rows.get(s.selected), Some(Row::Dir(..))) => {
            s.open_selected();
        }
        KeyCode::Left | KeyCode::Backspace if filter_empty => s.go_up(),
        _ => {
            if s.filter.handle(&key) {
                s.error = None;
                s.selected = if s.filter.value.is_empty() {
                    0
                } else {
                    s.rows().len().min(2) - 1
                };
            }
        }
    }
    ModeResult::Keep
}

pub fn render(f: &mut Frame, app: &App, s: &DirPickerState) {
    let t = &app.theme;
    let area = super::centered(crate::ui::overlay_screen(app, f.area()), 72, 26);
    let inner = super::dialog_frame(f, app, area, "Choose folder", true);
    let [path_area, filter_area, list_area, err_area, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Min(2),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    let folder_icon = if app.cfg.appearance.ascii_icons {
        "dir "
    } else {
        "📁 "
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(folder_icon, Style::new().fg(t.accent)),
            Span::styled(tildify(&s.cwd), Style::new().fg(t.fg).bold()),
        ])),
        path_area,
    );

    let fl = Rect::new(filter_area.x, filter_area.y, filter_area.width, 1);
    let prefix = if s.path_mode() { "→ " } else { "/ " };
    f.render_widget(Span::styled(prefix, Style::new().fg(t.accent).bold()), fl);
    s.filter.render(
        f,
        Rect::new(fl.x + 2, fl.y, fl.width.saturating_sub(2), 1),
        t,
        true,
        "type to filter, or a path starting with / or ~",
    );
    f.render_widget(
        Block::new()
            .borders(Borders::BOTTOM)
            .border_style(Style::new().fg(t.border)),
        filter_area,
    );

    let rows = s.rows();
    let items: Vec<ListItem> = rows
        .iter()
        .map(|r| match r {
            Row::UseThis => ListItem::new(Line::from(vec![
                Span::styled(" ✓ Use this folder", Style::new().fg(t.success).bold()),
                Span::styled(format!("  {}", tildify(&s.cwd)), Style::new().fg(t.muted)),
            ])),
            Row::Parent => ListItem::new(Line::from(vec![
                Span::styled("   ..", Style::new().fg(t.fg)),
                Span::styled("  parent folder", Style::new().fg(t.muted)),
            ])),
            Row::GoTo => ListItem::new(Line::from(vec![
                Span::styled(" → Go to ", Style::new().fg(t.info).bold()),
                Span::styled(s.filter.value.clone(), Style::new().fg(t.fg)),
            ])),
            Row::Dir(e, hl) => {
                let mut spans = vec![Span::raw("   ")];
                spans.extend(super::fuzzy_spans(&s.entries[*e], hl, Style::new().fg(t.fg), t));
                spans.push(Span::styled("/", Style::new().fg(t.muted)));
                ListItem::new(Line::from(spans))
            }
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(s.selected.min(rows.len().saturating_sub(1))));
    f.render_stateful_widget(
        List::new(items)
            .highlight_style(crate::ui::list_highlight(t))
            .highlight_symbol(crate::ui::LIST_SYMBOL),
        list_area,
        &mut state,
    );
    let has_dirs = rows.iter().any(|r| matches!(r, Row::Dir(..)));
    if !has_dirs && !s.path_mode() && list_area.height > rows.len() as u16 {
        let msg = if s.filter.value.is_empty() {
            "   (no subfolders)"
        } else {
            "   no matches"
        };
        f.render_widget(
            Paragraph::new(Span::styled(msg, Style::new().fg(t.muted).italic())),
            Rect::new(list_area.x, list_area.y + rows.len() as u16, list_area.width, 1),
        );
    }

    if let Some(e) = &s.error {
        f.render_widget(
            Paragraph::new(Span::styled(format!("✕ {e}"), Style::new().fg(t.error))),
            err_area,
        );
    }
    crate::ui::footer(f, t, footer, &hints(s));
}

pub fn hints(s: &DirPickerState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    let rows = s.rows();
    let row = rows.get(s.selected.min(rows.len().saturating_sub(1)));
    let filter_empty = s.filter.value.is_empty();
    let mut v = h(&[("↑↓", "move")]);
    match row {
        Some(Row::UseThis) => v.extend(h(&[("Enter", "use this folder")])),
        Some(Row::Parent) => v.extend(h(&[("Enter", "parent folder")])),
        Some(Row::Dir(..)) => v.extend(h(&[("Enter/→", "open")])),
        Some(Row::GoTo) => v.extend(h(&[("Enter", "go there")])),
        None => {}
    }
    if s.path_mode() {
        v.extend(h(&[("Tab", "complete")]));
    } else if filter_empty {
        v.extend(h(&[("←", "parent"), ("type", "to filter"), ("/ ~", "path")]));
    }
    v.extend(h(&[("Esc", if filter_empty { "cancel" } else { "clear" })]));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("aiparty-picker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for d in ["Beta", "alpha", ".hidden", "gamma/inner"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        std::fs::write(base.join("file.txt"), "x").unwrap();
        base
    }

    #[test]
    fn lists_only_dirs_sorted() {
        let base = tree("list");
        assert_eq!(list_dirs(&base).unwrap(), vec![".hidden", "alpha", "Beta", "gamma"]);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn start_dir_walks_up_to_existing() {
        let base = tree("start").canonicalize().unwrap();
        assert_eq!(
            start_dir(base.join("gamma/inner").to_str().unwrap()),
            base.join("gamma/inner")
        );
        assert_eq!(start_dir(base.join("nope/deeper").to_str().unwrap()), base);
        assert_eq!(start_dir(base.join("file.txt").to_str().unwrap()), base);
        assert_eq!(start_dir(""), home());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn rows_hide_hidden_and_filter() {
        let base = tree("rows");
        let mut s = DirPickerState::new(base.to_str().unwrap());
        let names = |s: &DirPickerState| -> Vec<String> {
            s.rows()
                .iter()
                .filter_map(|r| match r {
                    Row::Dir(e, _) => Some(s.entries[*e].clone()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(s.rows()[0], Row::UseThis);
        assert_eq!(s.rows()[1], Row::Parent);
        assert_eq!(names(&s), vec!["alpha", "Beta", "gamma"]);
        s.filter.set(".h");
        assert_eq!(names(&s), vec![".hidden"]);
        s.filter.set("gam");
        assert_eq!(names(&s), vec!["gamma"]);
        s.filter.set("/tmp");
        assert_eq!(s.rows(), vec![Row::UseThis, Row::GoTo]);
        s.filter.set("");
        // navigate into gamma and back up keeps gamma highlighted
        s.navigate(s.cwd.join("gamma"));
        assert_eq!(names(&s), vec!["inner"]);
        s.go_up();
        assert_eq!(s.selected, 4);
        std::fs::remove_dir_all(base).unwrap();
    }
}
