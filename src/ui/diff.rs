//! Diff viewer: a tab's changes, with review comments to send to its agent.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::input::TextInput;
use crate::action::Action;
use crate::app::{App, ModeResult};
use crate::diff::{Changes, DiffLine, FileDiff, Kind};
use crate::event::TabId;
use crate::fuzzy;
use crate::notify::Level;
use crate::theme::Theme;

/// A remark on one line, kept until sent (also when the diff is reloaded).
#[derive(Debug, Clone, PartialEq)]
pub struct Comment {
    path: String,
    line: DiffLine,
    body: String,
}

pub struct DiffState {
    pub tab: TabId,
    pub title: String,
    /// The latest request; older answers are ignored.
    pub request: u64,
    /// None while the first one loads.
    pub result: Option<Result<Changes, String>>,
    pub loading: bool,
    file: usize,
    line: usize,
    /// The keys move in the diff, not in the list of files.
    in_diff: bool,
    filter: TextInput,
    filtering: bool,
    comments: Vec<Comment>,
    writing: Option<TextInput>,
    /// Asked what to do with unsent comments.
    leaving: bool,
}

impl DiffState {
    pub fn new(tab: TabId, title: String, request: u64) -> DiffState {
        DiffState {
            tab,
            title,
            request,
            result: None,
            loading: true,
            file: 0,
            line: 0,
            in_diff: false,
            filter: TextInput::default(),
            filtering: false,
            comments: vec![],
            writing: None,
            leaving: false,
        }
    }

    pub fn input(&mut self) -> Option<&mut TextInput> {
        if self.filtering {
            return Some(&mut self.filter);
        }
        self.writing.as_mut()
    }

    pub fn loaded(&mut self, result: Result<Changes, String>) {
        // Stay at the same file and line, if they are still there.
        let at = self
            .current()
            .map(|f| (f.path.clone(), f.lines.get(self.line).and_then(|l| l.new)));
        self.loading = false;
        self.result = Some(result);
        let (path, new) = at.unwrap_or_default();
        self.file = self.files().iter().position(|f| f.path == path).unwrap_or(0);
        let lines = self.current().map_or(&[][..], |f| &f.lines);
        let same = new.and_then(|n| lines.iter().position(|l| l.new == Some(n)));
        self.line = same.unwrap_or(0);
        self.keep_file_visible();
    }

    fn files(&self) -> &[FileDiff] {
        match &self.result {
            Some(Ok(c)) => &c.files,
            _ => &[],
        }
    }

    /// The files that match the filter, in their own order.
    fn shown(&self) -> Vec<usize> {
        let mut v: Vec<usize> = fuzzy::rank(&self.filter.value, self.files().iter().map(|f| f.path.as_str()))
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        v.sort_unstable();
        v
    }

    fn current(&self) -> Option<&FileDiff> {
        self.files().get(self.file)
    }

    fn current_line(&self) -> Option<&DiffLine> {
        self.current()?.lines.get(self.line)
    }

    fn keep_file_visible(&mut self) {
        let shown = self.shown();
        if !shown.contains(&self.file) {
            self.file = shown.first().copied().unwrap_or(0);
            self.line = 0;
        }
    }

    fn step_file(&mut self, delta: isize) {
        let shown = self.shown();
        let at = shown.iter().position(|&i| i == self.file).unwrap_or(0);
        let to = at.saturating_add_signed(delta).min(shown.len().saturating_sub(1));
        if let Some(&i) = shown.get(to).filter(|&&i| i != self.file) {
            self.file = i;
            self.line = 0;
        }
    }

    fn step_line(&mut self, delta: isize) {
        let last = self.current().map_or(0, |f| f.lines.len().saturating_sub(1));
        self.line = self.line.saturating_add_signed(delta).min(last);
    }

    /// To the next (or previous) hunk, on into the next file.
    fn step_hunk(&mut self, forward: bool) {
        let stops: Vec<(usize, usize)> = self
            .shown()
            .into_iter()
            .flat_map(|i| {
                let lines = &self.files()[i].lines;
                let hunks: Vec<usize> = (0..lines.len()).filter(|&l| lines[l].kind == Kind::Hunk).collect();
                // New files and notes have no hunks: stop at the top.
                let hunks = if hunks.is_empty() { vec![0] } else { hunks };
                hunks.into_iter().map(move |l| (i, l))
            })
            .collect();
        // From the list of files, the first hunk of the file itself is next.
        let here = (self.file, self.line);
        let to = if forward {
            stops.iter().find(|&&s| s > here || (!self.in_diff && s == here))
        } else {
            stops.iter().rev().find(|&&s| s < here)
        };
        if let Some(&(file, line)) = to {
            (self.file, self.line) = (file, line);
            self.in_diff = true;
        }
    }

    fn comment_on(&self, path: &str, line: &DiffLine) -> Option<usize> {
        self.comments.iter().position(|c| c.path == path && c.line == *line)
    }

    /// The comments as one message.
    fn message(&self) -> String {
        let mut out = String::from("Review comments on your changes:");
        for c in &self.comments {
            let at = match (c.line.new, c.line.old) {
                (Some(n), _) => format!("{}:{n}", c.path),
                (None, Some(o)) => format!("{}, removed line {o}", c.path),
                _ => c.path.clone(),
            };
            out.push_str(&format!("\n- {at}: {}", c.body));
            let code = c.line.text.trim();
            if c.line.kind != Kind::Hunk && !code.is_empty() {
                out.push_str(&format!("\n  (the line: {})", super::overview::truncate(code, 160)));
            }
        }
        out
    }
}

fn send(app: &mut App, s: &mut DiffState) -> bool {
    let Some((wi, ti)) = app.locate(s.tab) else {
        app.notifier.toast("Not sent", "the tab is closed", Level::Warning);
        return false;
    };
    // A shell would run the text.
    if !app.runs_agent(&app.workspaces[wi].tabs[ti]) {
        app.notifier
            .toast("Not sent", "no agent runs in that tab", Level::Warning);
        return false;
    }
    let n = s.comments.len();
    app.enqueue_message(wi, None, s.tab, s.message(), true, false);
    s.comments.clear();
    app.notifier.toast(
        &format!("{n} comment{} for {}", if n == 1 { "" } else { "s" }, s.title),
        "delivered when it is idle",
        Level::Info,
    );
    true
}

pub fn handle_key(app: &mut App, s: &mut DiffState, key: KeyEvent) -> ModeResult {
    if s.leaving {
        match key.code {
            KeyCode::Char('s') if send(app, s) => return ModeResult::Close,
            KeyCode::Char('d') => return ModeResult::Close,
            KeyCode::Char('s') | KeyCode::Esc => s.leaving = false,
            _ => {}
        }
        return ModeResult::Keep;
    }
    if let Some(input) = &mut s.writing {
        match key.code {
            KeyCode::Esc => s.writing = None,
            KeyCode::Enter => {
                let body = input.value.trim().to_string();
                s.writing = None;
                let Some((path, line)) = s
                    .current()
                    .zip(s.current_line())
                    .map(|(f, l)| (f.path.clone(), l.clone()))
                else {
                    return ModeResult::Keep;
                };
                match (s.comment_on(&path, &line), body.is_empty()) {
                    (Some(i), true) => drop(s.comments.remove(i)),
                    (Some(i), false) => s.comments[i].body = body,
                    (None, false) => s.comments.push(Comment { path, line, body }),
                    (None, true) => {}
                }
            }
            _ => drop(input.handle(&key)),
        }
        return ModeResult::Keep;
    }
    if s.filtering {
        match key.code {
            KeyCode::Esc => {
                s.filtering = false;
                s.filter.set("");
            }
            KeyCode::Enter => s.filtering = false,
            KeyCode::Up => s.step_file(-1),
            KeyCode::Down => s.step_file(1),
            _ => drop(s.filter.handle(&key)),
        }
        s.keep_file_visible();
        return ModeResult::Keep;
    }
    let toggled = app.keymap.lookup(&key) == Some(Action::Diff);
    if key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) && !toggled {
        return ModeResult::Keep;
    }
    let page = (app.screen.height / 2).max(1) as isize;
    match key.code {
        _ if toggled && s.comments.is_empty() => return ModeResult::Close,
        KeyCode::Esc | KeyCode::Char('q') if s.comments.is_empty() => return ModeResult::Close,
        _ if toggled => s.leaving = true,
        KeyCode::Esc | KeyCode::Char('q') => s.leaving = true,
        KeyCode::Tab => s.in_diff = !s.in_diff,
        KeyCode::Left | KeyCode::Char('h') => s.in_diff = false,
        KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter => s.in_diff = true,
        KeyCode::Up | KeyCode::Char('k') if s.in_diff => s.step_line(-1),
        KeyCode::Down | KeyCode::Char('j') if s.in_diff => s.step_line(1),
        KeyCode::Up | KeyCode::Char('k') => s.step_file(-1),
        KeyCode::Down | KeyCode::Char('j') => s.step_file(1),
        KeyCode::PageUp => s.step_line(-page),
        KeyCode::PageDown => s.step_line(page),
        KeyCode::Home | KeyCode::Char('g') if s.in_diff => s.line = 0,
        KeyCode::End | KeyCode::Char('G') if s.in_diff => s.step_line(isize::MAX),
        KeyCode::Home | KeyCode::Char('g') => s.step_file(isize::MIN),
        KeyCode::End | KeyCode::Char('G') => s.step_file(isize::MAX),
        KeyCode::Char('n') => s.step_hunk(true),
        KeyCode::Char('N') => s.step_hunk(false),
        KeyCode::Char('/') => s.filtering = true,
        KeyCode::Char('r') => app.load_diff(s),
        KeyCode::Char('c') if s.in_diff => {
            if let Some((f, l)) = s.current().zip(s.current_line()) {
                let old = s.comment_on(&f.path, l).map(|i| s.comments[i].body.clone());
                s.writing = Some(TextInput::new(old.unwrap_or_default()));
            }
        }
        KeyCode::Char('s') if !s.comments.is_empty() => {
            send(app, s);
        }
        _ => {}
    }
    ModeResult::Keep
}

pub fn hints(s: &DiffState) -> Vec<super::Hint> {
    use super::hints as h;
    if s.leaving {
        return h(&[("s", "send them"), ("d", "discard them"), ("Esc", "go back")]);
    }
    if s.writing.is_some() {
        return h(&[("Enter", "keep the comment"), ("Esc", "cancel")]);
    }
    if s.filtering {
        return h(&[
            ("type", "to filter"),
            ("↑↓", "file"),
            ("Enter", "done"),
            ("Esc", "clear"),
        ]);
    }
    let mut v = vec![];
    if !s.files().is_empty() {
        if s.in_diff {
            v.extend(h(&[("↑↓", "line"), ("c", "comment")]));
        } else {
            v.extend(h(&[("↑↓", "file"), ("→", "to the diff")]));
        }
    }
    if !s.comments.is_empty() {
        v.push(("s".into(), format!("send {}", s.comments.len())));
    }
    v.extend(h(&[("Esc", "close")]));
    if !s.files().is_empty() {
        v.extend(h(&[("n/N", "next / previous hunk")]));
        if s.in_diff {
            v.extend(h(&[("←", "files")]));
        }
        v.extend(h(&[("/", "filter")]));
    }
    v.extend(h(&[("r", "reload")]));
    v
}

/// Narrower than this shows the files or the diff, not both.
const TWO_COLUMNS: u16 = 90;

pub fn render(f: &mut Frame, app: &App, s: &DiffState) {
    let t = &app.theme;
    let area = super::overlay_area(super::overlay_screen(app, f.area()));
    let mut title = format!("Changes · {}", s.title);
    if let Some(Ok(c)) = &s.result {
        title.push_str(&format!(" · {}", c.since));
    }
    if s.loading {
        title.push_str(" · loading…");
    }
    let inner = super::dialog_frame(f, app, area, &title, true);
    let [body, footer] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    if s.leaving {
        let n = s.comments.len();
        let q = format!("{n} comment{} not sent:  ", if n == 1 { "" } else { "s" });
        let [ask, rest] = Layout::horizontal([Constraint::Length(q.width() as u16), Constraint::Min(0)]).areas(footer);
        f.render_widget(Span::styled(q, Style::new().fg(t.warning).bold()), ask);
        super::footer(f, t, rest, &hints(s));
    } else {
        super::footer(f, t, footer, &hints(s));
    }
    let say = |f: &mut Frame, text: &str, c: Color| {
        f.render_widget(Paragraph::new(format!("\n  {text}")).style(Style::new().fg(c)), body)
    };
    match &s.result {
        None => return say(f, "Loading…", t.muted),
        Some(Err(e)) => return say(f, e, t.error),
        Some(Ok(c)) if c.files.is_empty() => return say(f, "No changes.", t.muted),
        _ => {}
    }
    if body.width >= TWO_COLUMNS {
        let w = (body.width / 3).min(44);
        let [left, right] = Layout::horizontal([Constraint::Length(w), Constraint::Min(1)]).areas(body);
        render_files(f, app, s, left);
        render_lines(f, app, s, right);
    } else if s.in_diff {
        render_lines(f, app, s, body);
    } else {
        render_files(f, app, s, body);
    }
}

fn pane(app: &App, title: Line<'static>, focused: bool) -> Block<'static> {
    let t = &app.theme;
    Block::default()
        .borders(Borders::ALL)
        .border_type(super::border_type(app.cfg.appearance.border_style))
        .border_style(Style::new().fg(if focused { t.border_focused } else { t.border }))
        .title(title)
}

fn title_style(t: &Theme, focused: bool) -> Style {
    Style::new().fg(if focused { t.accent } else { t.muted }).bold()
}

fn counts(t: &Theme, f: &FileDiff) -> Vec<Span<'static>> {
    let mut v = vec![];
    if f.added > 0 {
        v.push(Span::styled(format!(" +{}", f.added), Style::new().fg(t.success)));
    }
    if f.removed > 0 {
        v.push(Span::styled(format!(" −{}", f.removed), Style::new().fg(t.error)));
    }
    v
}

/// The end of a path, which tells more than its start.
fn path_end(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut used = 1;
    let mut keep: Vec<char> = vec![];
    for c in s.chars().rev() {
        used += c.width().unwrap_or(0);
        if used > width {
            break;
        }
        keep.push(c);
    }
    std::iter::once('…').chain(keep.into_iter().rev()).collect()
}

/// `text` cut into pieces of at most `width` columns (at least one piece).
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width.max(2) {
            out.push(String::new());
            used = 0;
        }
        used += w;
        out.last_mut().unwrap().push(c);
    }
    out
}

/// The first row to show, so that `at` is in the middle where possible.
fn scroll(at: usize, len: usize, height: usize) -> usize {
    at.saturating_sub(height / 2).min(len.saturating_sub(height))
}

fn render_files(f: &mut Frame, app: &App, s: &DiffState, area: Rect) {
    let t = &app.theme;
    let shown = s.shown();
    let focused = !s.in_diff || s.filtering;
    let n = s.files().len();
    let block = pane(
        app,
        Line::from(Span::styled(
            format!(" {n} file{} ", if n == 1 { "" } else { "s" }),
            title_style(t, focused),
        )),
        focused,
    );
    let mut inner = block.inner(area);
    f.render_widget(block, area);
    if s.filtering || !s.filter.value.is_empty() {
        let [row, rest] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
        let [mark, input] = Layout::horizontal([Constraint::Length(2), Constraint::Min(0)]).areas(row);
        f.render_widget(Span::styled("/ ", Style::new().fg(t.accent).bold()), mark);
        s.filter.render(f, input, t, s.filtering, "filter files");
        inner = rest;
    }
    let at = shown.iter().position(|&i| i == s.file).unwrap_or(0);
    let first = scroll(at, shown.len(), inner.height as usize);
    for (y, &i) in shown.iter().skip(first).take(inner.height as usize).enumerate() {
        let file = &s.files()[i];
        let color = match file.status {
            'A' | '?' => t.success,
            'D' => t.error,
            'R' => t.info,
            _ => t.warning,
        };
        let mut right = counts(t, file);
        let talk = s.comments.iter().filter(|c| c.path == file.path).count();
        if talk > 0 {
            right.push(Span::styled(format!(" ✎{talk}"), Style::new().fg(t.accent).bold()));
        }
        let rw: usize = right.iter().map(|s| s.width()).sum();
        let selected = i == s.file;
        let width = inner.width as usize;
        let path = path_end(&file.path, width.saturating_sub(4 + rw));
        let gap = width.saturating_sub(3 + path.width() + rw);
        let mut spans = vec![
            Span::styled(
                if selected { super::LIST_SYMBOL } else { " " },
                Style::new().fg(t.accent),
            ),
            Span::styled(format!("{} ", file.status), Style::new().fg(color).bold()),
            Span::styled(path, Style::new().fg(t.fg)),
            Span::raw(" ".repeat(gap)),
        ];
        spans.extend(right);
        let style = if selected {
            super::list_highlight(t)
        } else {
            Style::new()
        };
        f.render_widget(
            Paragraph::new(Line::from(spans)).style(style),
            Rect::new(inner.x, inner.y + y as u16, inner.width, 1),
        );
    }
}

fn render_lines(f: &mut Frame, app: &App, s: &DiffState, area: Rect) {
    let t = &app.theme;
    let Some(file) = s.current() else { return };
    let focused = s.in_diff && !s.filtering;
    let mut title = vec![Span::styled(
        format!(" {}", path_end(&file.path, (area.width as usize).saturating_sub(20))),
        title_style(t, focused),
    )];
    title.extend(counts(t, file));
    title.push(Span::raw(" "));
    let block = pane(app, Line::from(title), focused);
    let mut inner = block.inner(area);
    f.render_widget(block, area);
    if let Some(input) = &s.writing {
        let [rest, row] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inner);
        let [mark, field] = Layout::horizontal([Constraint::Length(3), Constraint::Min(0)]).areas(row);
        f.render_widget(Span::styled(" ✎ ", Style::new().fg(t.accent).bold()), mark);
        input.render(
            f,
            field,
            t,
            true,
            "what should change here? (empty removes the comment)",
        );
        inner = rest;
    }
    let height = inner.height as usize;
    let digits = file
        .lines
        .iter()
        .filter_map(|l| l.new.max(l.old))
        .max()
        .unwrap_or(0)
        .to_string()
        .len()
        .max(3);
    let gutter = 2 * digits + 5;
    let width = (inner.width as usize).saturating_sub(gutter);
    let first = scroll(s.line, file.lines.len(), height);
    let mut rows: Vec<Line> = vec![];
    for (i, l) in file.lines.iter().enumerate().skip(first).take(height) {
        let selected = i == s.line;
        let color = match l.kind {
            Kind::Add => t.success,
            Kind::Del => t.error,
            Kind::Hunk => t.info,
            Kind::Note => t.muted,
            Kind::Context => t.fg,
        };
        let sign = match l.kind {
            Kind::Add => "+",
            Kind::Del => "-",
            _ => " ",
        };
        let num = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
        let comment = s.comment_on(&file.path, l).map(|i| &s.comments[i]);
        let base = if selected {
            super::list_highlight(t)
        } else {
            Style::new()
        };
        // The selected line shows in full, the others are cut.
        let parts = if selected {
            wrap(&l.text, width)
        } else {
            let mut p = wrap(&l.text, width);
            if p.len() > 1 {
                p.truncate(1);
                p[0].pop();
                p[0].push('…');
            }
            p
        };
        let mut row = |head: Vec<Span<'static>>, text: String, style: Style| {
            let mut spans = head;
            spans.push(Span::styled(text, style));
            let used: usize = spans.iter().map(|s| s.width()).sum();
            spans.push(Span::raw(" ".repeat((inner.width as usize).saturating_sub(used))));
            rows.push(Line::from(spans).style(base));
        };
        for (k, part) in parts.into_iter().enumerate() {
            let head = if k == 0 {
                vec![
                    Span::styled(
                        if selected { super::LIST_SYMBOL } else { " " },
                        Style::new().fg(t.accent),
                    ),
                    Span::styled(
                        format!("{:>digits$} {:>digits$}", num(l.old), num(l.new)),
                        Style::new().fg(t.muted),
                    ),
                    Span::styled(
                        if comment.is_some() { "✎" } else { " " },
                        Style::new().fg(t.accent).bold(),
                    ),
                    Span::styled(format!("{sign} "), Style::new().fg(color)),
                ]
            } else {
                vec![Span::raw(" ".repeat(gutter))]
            };
            row(head, part, Style::new().fg(color));
        }
        if let Some(c) = comment.filter(|_| selected && s.writing.is_none()) {
            for part in wrap(&c.body, width.saturating_sub(2)) {
                let head = vec![Span::raw(" ".repeat(gutter))];
                row(head, format!("✎ {part}"), Style::new().fg(t.accent));
            }
        }
    }
    // A long selected line may push itself off the bottom: keep it in view.
    let over = rows.len().saturating_sub(height).min(s.line - first);
    f.render_widget(Paragraph::new(rows.split_off(over)), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyEvent;

    const OUT: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n one\n-two\n+2\n\
                       @@ -9 +9 @@\n-x\n+y\ndiff --git a/lib/b.rs b/lib/b.rs\n--- a/lib/b.rs\n+++ b/lib/b.rs\n@@ -5 +5 @@\n-p\n+q\n";

    fn setup(profile: &str) -> (App, DiffState) {
        let mut app = App::for_test(120, 30);
        app.workspaces.push(crate::model::Workspace::new("w", "/w".into()));
        let id = app.add_test_tab(0, "coder", profile, "/w").id;
        let mut s = DiffState::new(id, "coder".into(), 1);
        s.loaded(Ok(changes(OUT)));
        (app, s)
    }

    fn changes(out: &str) -> Changes {
        Changes {
            files: crate::diff::parse(out),
            since: String::new(),
        }
    }

    fn keys(app: &mut App, s: &mut DiffState, keys: &str) -> bool {
        keys.chars().any(|c| {
            let code = match c {
                '\n' => KeyCode::Enter,
                '\x1b' => KeyCode::Esc,
                c => KeyCode::Char(c),
            };
            matches!(handle_key(app, s, KeyEvent::from(code)), ModeResult::Close)
        })
    }

    #[test]
    fn hunks_go_on_into_the_next_file() {
        let (mut app, mut s) = setup("claude");
        let mut seen = vec![];
        for _ in 0..4 {
            keys(&mut app, &mut s, "n");
            seen.push((s.file, s.line));
        }
        assert_eq!(seen, [(0, 0), (0, 4), (1, 0), (1, 0)]);
        keys(&mut app, &mut s, "N");
        assert_eq!((s.file, s.line), (0, 4));
        // A filter hides the first file.
        keys(&mut app, &mut s, "/lib\n");
        assert_eq!((s.shown(), s.file), (vec![1], 1));
    }

    #[test]
    fn comments_are_sent_as_one_message() {
        let (mut app, mut s) = setup("claude");
        keys(&mut app, &mut s, "nljjcwhy?\njcno\n");
        // Changing one, and reloading, keeps them.
        keys(&mut app, &mut s, "c!\n");
        s.loaded(Ok(changes(OUT)));
        assert_eq!((s.file, s.line), (0, 3));
        assert!(!keys(&mut app, &mut s, "\x1b") && s.leaving, "asks before losing them");
        assert!(keys(&mut app, &mut s, "s"));
        let m = &app.workspaces[0].messages;
        assert_eq!(m.len(), 1);
        assert_eq!(
            m[0].body,
            "Review comments on your changes:\n- a.rs, removed line 2: why?\n  (the line: two)\n- a.rs:2: no!\n  (the line: 2)"
        );
    }

    #[test]
    fn a_shell_never_gets_comments() {
        let (mut app, mut s) = setup("shell");
        keys(&mut app, &mut s, "nlcrm -rf x\ns");
        assert!(app.workspaces[0].messages.is_empty() && s.comments.len() == 1);
        // Emptied, a comment is gone.
        s.writing = Some(TextInput::default());
        keys(&mut app, &mut s, "\n");
        assert!(s.comments.is_empty() && keys(&mut app, &mut s, "\x1b"));
    }

    #[test]
    fn long_text_is_wrapped_by_width() {
        assert_eq!(wrap("abcde", 2), ["ab", "cd", "e"]);
        assert_eq!(wrap("", 2), [""]);
        assert_eq!(wrap("漢字x", 3), ["漢", "字x"]);
        assert_eq!(path_end("src/ui/diff.rs", 8), "…diff.rs");
    }
}
