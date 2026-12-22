//! Overview: live thumbnails of every tab, grouped by workspace or sorted by
//! what needs attention first.

use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};

use super::dialogs::{ComposeState, ConfirmAction, ConfirmState};
use super::input::{TextInput, tildify};
use crate::action::Action;
use crate::app::{App, Mode, ModeResult};
use crate::event::TabId;
use crate::fuzzy;
use crate::pty::AgentStatus;

pub struct OverviewState {
    /// Selected tab (kept by id: the triage order changes as statuses do).
    pub selected: Option<TabId>,
    /// Every workspace, or only the current one.
    pub all: bool,
    /// Flat list sorted by urgency instead of grouped by workspace.
    pub triage: bool,
    pub filter: TextInput,
    pub filtering: bool,
    /// Show the selected tab large.
    pub zoom: bool,
    /// The card under the mouse pointer.
    pub hover: Option<TabId>,
    /// Cards marked with Space, to open side by side (split view).
    pub marked: Vec<TabId>,
}

impl OverviewState {
    pub fn new(app: &App) -> OverviewState {
        let mut s = OverviewState {
            selected: None,
            all: true,
            triage: false,
            filter: TextInput::default(),
            filtering: false,
            zoom: false,
            hover: None,
            marked: vec![],
        };
        let list = items(app, &s);
        let first_urgent = list.iter().find(|it| urgency(app, **it) == 0);
        let active = list
            .iter()
            .find(|it| it.wi == app.active_ws && it.ti == app.ws().active_tab);
        s.selected = first_urgent.or(active).or(list.first()).map(|it| it.id(app));
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Item {
    pub wi: usize,
    pub ti: usize,
}

impl Item {
    fn id(self, app: &App) -> TabId {
        app.workspaces[self.wi].tabs[self.ti].id
    }
}

/// 0 needs you, 1 working, 2 idle, 3 exited, 4 not started.
fn urgency(app: &App, it: Item) -> u8 {
    let w = &app.workspaces[it.wi];
    let t = &w.tabs[it.ti];
    if !w.started {
        return 4;
    }
    match t.status {
        AgentStatus::NeedsInput => 0,
        _ if t.attention => 0,
        AgentStatus::Working => 1,
        AgentStatus::Idle | AgentStatus::Starting => 2,
        AgentStatus::Exited(_) | AgentStatus::Stopped => 3,
    }
}

/// Tabs to show, in display order.
fn items(app: &App, s: &OverviewState) -> Vec<Item> {
    let mut list: Vec<Item> = app
        .workspaces
        .iter()
        .enumerate()
        .filter(|(wi, _)| s.all || *wi == app.active_ws)
        .flat_map(|(wi, w)| (0..w.tabs.len()).map(move |ti| Item { wi, ti }))
        .collect();
    if !s.filter.value.is_empty() {
        let hay: Vec<String> = list
            .iter()
            .map(|it| {
                let w = &app.workspaces[it.wi];
                let t = &w.tabs[it.ti];
                format!("{} {} {} {}", t.title, t.effective_profile(), w.name, tildify(&t.cwd))
            })
            .collect();
        let mut keep: Vec<usize> = fuzzy::rank(&s.filter.value, hay.iter().map(String::as_str))
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        keep.sort_unstable();
        list = keep.into_iter().map(|i| list[i]).collect();
    }
    if s.triage {
        list.sort_by_key(|it| urgency(app, *it));
    }
    list
}

/// Card positions, relative to the top of the scrollable grid.
#[derive(Debug, PartialEq)]
pub struct Grid {
    pub card_w: u16,
    pub card_h: u16,
    /// (x, y) of each card, in item order.
    pub cards: Vec<(u16, u16)>,
    /// (index of the group's first item, y) of each group header.
    pub headers: Vec<(usize, u16)>,
    /// Total height.
    pub height: u16,
}

const MIN_CARD_H: u16 = 6;

/// Lay out groups of `counts` cards (with a header line above each group when
/// `headers`) in `width` columns of screen, choosing the tallest card height
/// that fits `view_h` (so few tabs get big cards showing more of their screen).
pub fn grid(counts: &[usize], headers: bool, width: u16, view_h: u16) -> Grid {
    let biggest = counts.iter().copied().max().unwrap_or(0).max(1) as u16;
    let cols = match width {
        w if w >= 170 => 4,
        w if w >= 120 => 3,
        w if w >= 70 => 2,
        _ => 1,
    }
    .min(biggest);
    let card_w = width / cols;
    let card_rows: u16 = counts.iter().map(|&n| (n as u16).div_ceil(cols)).sum();
    let header_rows = if headers { counts.len() as u16 } else { 0 };
    let card_h = (MIN_CARD_H..=view_h.max(MIN_CARD_H))
        .rev()
        .find(|h| header_rows + card_rows * h <= view_h)
        .unwrap_or(MIN_CARD_H);
    let mut g = Grid {
        card_w,
        card_h,
        cards: vec![],
        headers: vec![],
        height: 0,
    };
    let mut y = 0;
    for &n in counts {
        if headers {
            g.headers.push((g.cards.len(), y));
            y += 1;
        }
        for i in 0..n as u16 {
            g.cards.push(((i % cols) * card_w, y + (i / cols) * card_h));
        }
        y += (n as u16).div_ceil(cols) * card_h;
    }
    g.height = y;
    g
}

#[derive(Clone, Copy)]
enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// The card to select after moving from `from` in `dir`.
fn step(g: &Grid, from: usize, dir: Dir) -> usize {
    let n = g.cards.len();
    if n == 0 {
        return 0;
    }
    let from = from.min(n - 1);
    let (x, y) = g.cards[from];
    let row = |pick: fn(u16, u16) -> bool, nearest: fn(u16, u16) -> bool| {
        // The nearest row in that direction, then the card closest in x.
        let target = g
            .cards
            .iter()
            .map(|c| c.1)
            .filter(|&cy| pick(cy, y))
            .reduce(|a, b| if nearest(a, b) { a } else { b })?;
        g.cards
            .iter()
            .enumerate()
            .filter(|(_, c)| c.1 == target)
            .min_by_key(|(_, c)| c.0.abs_diff(x))
            .map(|(i, _)| i)
    };
    match dir {
        Dir::Left => from.saturating_sub(1),
        Dir::Right => (from + 1).min(n - 1),
        Dir::Up => row(|cy, y| cy < y, |a, b| a > b).unwrap_or(from),
        Dir::Down => row(|cy, y| cy > y, |a, b| a < b).unwrap_or(from),
    }
}

/// Group sizes in display order (one group when not grouped by workspace).
fn groups(list: &[Item], grouped: bool) -> Vec<usize> {
    if !grouped {
        return if list.is_empty() { vec![] } else { vec![list.len()] };
    }
    let mut out: Vec<usize> = vec![];
    let mut last = None;
    for it in list {
        if last == Some(it.wi) {
            *out.last_mut().unwrap() += 1;
        } else {
            out.push(1);
            last = Some(it.wi);
        }
    }
    out
}

/// The dialog's inner area for a given screen (matches `dialog_frame`).
fn inner_of(screen: Rect) -> Rect {
    let a = super::overlay_area(screen);
    Rect::new(a.x + 2, a.y + 1, a.width.saturating_sub(4), a.height.saturating_sub(2))
}

/// The grid viewport inside the dialog: below the summary line, above the hints.
fn viewport(inner: Rect) -> Rect {
    Rect::new(inner.x, inner.y + 2, inner.width, inner.height.saturating_sub(3))
}

fn layout(s: &OverviewState, list: &[Item], view: Rect) -> Grid {
    grid(&groups(list, !s.triage), !s.triage, view.width, view.height)
}

/// The grid scrolled to show the selected card: its rows (relative to the
/// grid) and how far it is scrolled.
fn scrolled(g: &Grid, idx: usize, view: Rect) -> u16 {
    let sel_y = g.cards.get(idx).map(|c| c.1).unwrap_or(0);
    // Scroll just enough to show the selected card (and its group header).
    let mut scroll = (sel_y + g.card_h).saturating_sub(view.height);
    if let Some(&(_, hy)) = g.headers.iter().rev().find(|(first, _)| *first <= idx) {
        if sel_y == hy + 1 {
            scroll = scroll.min(hy);
        }
    }
    scroll
}

/// The cards on screen: (index in the list, rect).
fn card_rects(app: &App, s: &OverviewState, list: &[Item], screen: Rect) -> Vec<(usize, Rect)> {
    let view = viewport(inner_of(screen));
    if s.zoom {
        let idx = selected_index(app, s, list);
        return if list.is_empty() { vec![] } else { vec![(idx, view)] };
    }
    let g = layout(s, list, view);
    let scroll = scrolled(&g, selected_index(app, s, list), view);
    g.cards
        .iter()
        .enumerate()
        .filter(|(_, (_, y))| *y >= scroll && *y + g.card_h <= scroll + view.height)
        .map(|(i, &(x, y))| (i, Rect::new(view.x + x, view.y + y - scroll, g.card_w, g.card_h)))
        .collect()
}

/// The tab whose card is at a screen position.
pub fn card_at(app: &App, s: &OverviewState, x: u16, y: u16) -> Option<TabId> {
    let list = items(app, s);
    card_rects(app, s, &list, crate::ui::overlay_screen(app, app.screen))
        .into_iter()
        .find(|(_, r)| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
        .map(|(i, _)| list[i].id(app))
}

/// Open a tab from the overview (closing it).
pub fn open_tab(app: &mut App, id: TabId) {
    if let Some((wi, ti)) = app.locate(id) {
        app.goto_tab(wi, ti);
    }
}

/// Move the selection by `delta` cards (mouse wheel).
pub fn scroll_selection(app: &App, s: &mut OverviewState, delta: isize) {
    let list = items(app, s);
    if list.is_empty() {
        return;
    }
    let idx = selected_index(app, s, &list) as isize;
    let next = (idx + delta).clamp(0, list.len() as isize - 1) as usize;
    s.selected = Some(list[next].id(app));
}

/// Open the marked tabs side by side. They must be in one workspace.
fn open_marked(app: &mut App, s: &mut OverviewState) -> ModeResult {
    let places: Vec<(usize, usize)> = s.marked.iter().filter_map(|id| app.locate(*id)).collect();
    let Some(&(wi, _)) = places.first() else {
        return ModeResult::Keep;
    };
    if places.iter().any(|&(w, _)| w != wi) {
        app.notifier.toast(
            "Pick tabs of one workspace",
            "a split view shows tabs of the same workspace",
            crate::notify::Level::Warning,
        );
        return ModeResult::Keep;
    }
    let ids: Vec<TabId> = s.marked.clone();
    let ws = &mut app.workspaces[wi];
    ws.panes = ids;
    ws.zoomed = false;
    ws.focus_pane = 0;
    app.goto_tab(wi, places[0].1);
    ModeResult::Close
}

fn selected_index(app: &App, s: &OverviewState, list: &[Item]) -> usize {
    s.selected
        .and_then(|id| list.iter().position(|it| it.id(app) == id))
        .unwrap_or(0)
}

pub fn handle_key(app: &mut App, s: &mut OverviewState, key: KeyEvent) -> ModeResult {
    if app.keymap.lookup(&key) == Some(Action::Overview) {
        return ModeResult::Close;
    }
    let list = items(app, s);
    let idx = selected_index(app, s, &list);
    let current = list.get(idx).copied();
    let open = |app: &mut App, it: Option<Item>| match it {
        Some(it) => {
            app.goto_tab(it.wi, it.ti);
            ModeResult::Close
        }
        None => ModeResult::Keep,
    };

    if s.zoom {
        match key.code {
            KeyCode::Enter => return open(app, current),
            KeyCode::Esc | KeyCode::Char('z') | KeyCode::Char('q') => s.zoom = false,
            _ => {}
        }
        return ModeResult::Keep;
    }

    let dir = match key.code {
        KeyCode::Left => Some(Dir::Left),
        KeyCode::Right => Some(Dir::Right),
        KeyCode::Up => Some(Dir::Up),
        KeyCode::Down => Some(Dir::Down),
        KeyCode::Char('h') if !s.filtering => Some(Dir::Left),
        KeyCode::Char('l') if !s.filtering => Some(Dir::Right),
        KeyCode::Char('k') if !s.filtering => Some(Dir::Up),
        KeyCode::Char('j') if !s.filtering => Some(Dir::Down),
        _ => None,
    };
    if let Some(dir) = dir {
        let g = layout(s, &list, viewport(inner_of(crate::ui::overlay_screen(app, app.screen))));
        s.selected = list.get(step(&g, idx, dir)).map(|it| it.id(app));
        return ModeResult::Keep;
    }
    if key.code == KeyCode::Enter {
        if s.marked.len() >= 2 {
            return open_marked(app, s);
        }
        return open(app, current);
    }
    if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) && !list.is_empty() {
        let n = list.len();
        let forward = key.code == KeyCode::Tab;
        let next = (1..=n)
            .map(|k| if forward { (idx + k) % n } else { (idx + n * k - k) % n })
            .find(|&i| urgency(app, list[i]) == 0);
        if let Some(i) = next {
            s.selected = Some(list[i].id(app));
        }
        return ModeResult::Keep;
    }

    if s.filtering {
        match key.code {
            KeyCode::Esc => {
                s.filtering = false;
                s.filter.set("");
            }
            _ => {
                if s.filter.handle(&key) {
                    s.selected = items(app, s).first().map(|it| it.id(app));
                }
            }
        }
        return ModeResult::Keep;
    }

    match key.code {
        KeyCode::Esc if !s.marked.is_empty() => s.marked.clear(),
        KeyCode::Esc | KeyCode::Char('q') => return ModeResult::Close,
        KeyCode::Char(' ') => {
            if let Some(it) = current {
                let id = it.id(app);
                if let Some(i) = s.marked.iter().position(|m| *m == id) {
                    s.marked.remove(i);
                } else if s.marked.len() < crate::model::MAX_PANES {
                    s.marked.push(id);
                } else {
                    app.notifier.toast(
                        "That's the most",
                        &format!("a split view shows up to {} tabs", crate::model::MAX_PANES),
                        crate::notify::Level::Info,
                    );
                }
            }
        }
        KeyCode::Char('/') => s.filtering = true,
        KeyCode::Char('w') => s.all = !s.all,
        KeyCode::Char('s') => s.triage = !s.triage,
        KeyCode::Char('z') if current.is_some() => s.zoom = true,
        KeyCode::Char('x') => {
            if let Some(it) = current {
                let id = it.id(app);
                return ModeResult::Push(Mode::Compose(ComposeState::to_tab(app, it.wi, id)));
            }
        }
        KeyCode::Char('r') => {
            // Only tabs that run: restarting a tab of an unopened workspace would start it alone.
            if let Some(it) = current.filter(|it| app.workspaces[it.wi].started) {
                app.restart_tab(it.wi, it.ti);
            }
        }
        KeyCode::Char('d') | KeyCode::Delete => {
            if let Some(it) = current {
                let tab = &app.workspaces[it.wi].tabs[it.ti];
                let id = tab.id;
                if tab.is_running() && app.cfg.general.confirm_close_running {
                    let msg = format!("Close '{}'? The running process will be killed.", tab.title);
                    return ModeResult::Push(Mode::Confirm(ConfirmState::new(
                        "Close tab",
                        msg,
                        ConfirmAction::CloseTab(id),
                    )));
                }
                app.close_tab(id);
            }
        }
        _ => {}
    }
    // Keep the selection valid after a scope / sort / close change.
    let list = items(app, s);
    if !s.selected.is_some_and(|id| list.iter().any(|it| it.id(app) == id)) {
        s.selected = list.first().map(|it| it.id(app));
    }
    ModeResult::Keep
}

/// "45s", "3m05s", "1h20m".
fn short_duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, (s % 3600) / 60),
    }
}

/// Status words for a card header.
fn detail(app: &App, it: Item, now: Instant) -> (String, Color) {
    let t = &app.theme;
    let w = &app.workspaces[it.wi];
    let tab = &w.tabs[it.ti];
    if !w.started {
        return ("not started".into(), t.muted);
    }
    // How long ago it last printed something.
    let quiet = tab
        .session
        .as_ref()
        .and_then(|s| s.last_output())
        .map(|t| now.saturating_duration_since(t))
        .filter(|d| d.as_secs() >= 60)
        .map(|d| format!(" · {} ago", short_age(d)))
        .unwrap_or_default();
    match tab.status {
        AgentStatus::Working => (
            match tab.working_since {
                Some(since) => format!("working {}", short_duration(now.saturating_duration_since(since))),
                None => "working".into(),
            },
            t.info,
        ),
        AgentStatus::NeedsInput => (format!("needs input{quiet}"), t.warning),
        AgentStatus::Idle if tab.attention => (format!("idle · new output{quiet}"), t.success),
        AgentStatus::Idle => (format!("idle{quiet}"), t.muted),
        AgentStatus::Starting => ("starting".into(), t.muted),
        AgentStatus::Exited(0) => ("exited".into(), t.muted),
        AgentStatus::Exited(c) => (format!("exited ({c})"), t.error),
        AgentStatus::Stopped => ("stopped".into(), t.muted),
    }
}

/// "5m", "2h", "3d": how long ago, kept short.
fn short_age(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

pub(super) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

struct CardOpts {
    selected: bool,
    show_ws: bool,
    hover: bool,
    marked: bool,
}

fn render_card(f: &mut Frame, app: &App, s: &OverviewState, it: Item, area: Rect, o: CardOpts, now: Instant) {
    let (selected, show_ws) = (o.selected, o.show_ws);
    let t = &app.theme;
    let w = &app.workspaces[it.wi];
    let tab = &w.tabs[it.ti];
    let urgent = urgency(app, it) == 0;
    let border = if selected {
        t.border_focused
    } else if o.hover {
        t.accent
    } else if urgent {
        t.warning
    } else {
        t.border
    };
    let (icon, icon_style) = if w.started {
        super::status_icon(app, tab.status, tab.attention)
    } else {
        super::status_icon(app, AgentStatus::Starting, false)
    };
    let (status, status_color) = detail(app, it, now);
    let pending = w.pending_for(tab.id);
    let mail = if app.cfg.appearance.ascii_icons { "@" } else { "✉" };
    let width = area.width as usize;

    let name_style = if selected {
        Style::new().fg(t.accent).bold()
    } else {
        Style::new().fg(t.fg).bold()
    };
    let mut left = vec![Span::raw(" ")];
    if o.marked {
        let mark = if app.cfg.appearance.ascii_icons { "[x] " } else { "▣ " };
        left.push(Span::styled(mark, Style::new().fg(t.accent).bold()));
    }
    left.extend([
        Span::styled(format!("{} ", it.ti + 1), Style::new().fg(t.muted)),
        Span::styled(icon, icon_style),
        Span::raw(" "),
    ]);
    // The filter's matches in the title.
    let title = truncate(&tab.title, width / 2);
    let matched = crate::fuzzy::fuzzy_match(&s.filter.value, &title)
        .map(|(_, m)| m)
        .unwrap_or_default();
    left.extend(super::fuzzy_spans(&title, &matched, name_style, t));
    left.push(Span::raw(" "));
    let left = Line::from(left);
    let mut right = vec![Span::styled(format!(" {status}"), Style::new().fg(status_color))];
    if pending > 0 {
        right.push(Span::styled(format!(" {mail}{pending}"), Style::new().fg(t.info)));
    }
    right.push(Span::raw(" "));
    let place = if show_ws {
        format!(" {} · {} ", w.name, tildify(&tab.cwd))
    } else {
        format!(" {} ", tildify(&tab.cwd))
    };
    let block = Block::bordered()
        .border_type(super::border_type(app.cfg.appearance.border_style))
        .border_style(Style::new().fg(border))
        .style(Style::new().bg(t.bg).fg(t.fg))
        .title(left)
        .title(Line::from(right).right_aligned())
        .title_bottom(Line::from(Span::styled(
            truncate(&place, width.saturating_sub(4)),
            Style::new().fg(t.muted),
        )));
    let body = block.inner(area);
    f.render_widget(block, area);

    let note = |f: &mut Frame, text: String, color: Color| {
        f.render_widget(
            Paragraph::new(text)
                .style(Style::new().fg(color).italic())
                .wrap(Wrap { trim: true }),
            body,
        );
    };
    if !w.started {
        note(f, "not started · Enter opens the workspace".into(), t.muted);
    } else if let Some(err) = &tab.spawn_error {
        note(f, format!("could not start: {err}"), t.error);
    } else if let Some(session) = &tab.session {
        let parser = session.parser.lock().unwrap_or_else(|e| e.into_inner());
        super::terminal_view::render_screen_tail(f.buffer_mut(), body, parser.screen(), t);
    }
}

pub fn hints(app: &App, s: &OverviewState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    if s.zoom {
        return h(&[("Enter", "open"), ("z/Esc", "back")]);
    }
    let list = items(app, s);
    let current = list.get(selected_index(app, s, &list)).copied();
    let enter = if s.marked.len() >= 2 {
        "open side by side"
    } else {
        "open"
    };
    let needs_you = list.iter().any(|&it| urgency(app, it) == 0);
    if s.filtering {
        let mut v = h(&[("type", "to filter"), ("←↑↓→", "move"), ("Enter", enter)]);
        if needs_you {
            v.extend(h(&[("Tab", "needs you")]));
        }
        v.extend(h(&[("Esc", "clear filter")]));
        return v;
    }
    if !s.marked.is_empty() {
        let mut v = h(&[("Enter", enter), ("Space", "mark / unmark")]);
        v.extend(h(&[(
            "Esc",
            if s.marked.len() == 1 {
                "clear mark"
            } else {
                "clear marks"
            },
        )]));
        v.extend(h(&[("←↑↓→", "move")]));
        return v;
    }
    let mut v = vec![];
    if current.is_some() {
        v.extend(h(&[("←↑↓→", "move"), ("Enter", "open")]));
    }
    if needs_you {
        v.extend(h(&[("Tab", "needs you")]));
    }
    if current.is_some() {
        v.extend(h(&[("Space", "mark (split)"), ("z", "zoom"), ("x", "message")]));
    }
    v.extend(h(&[
        ("/", "filter"),
        ("w", if s.all { "this workspace" } else { "all workspaces" }),
        (
            "s",
            if s.triage {
                "sort by position"
            } else {
                "sort by urgency"
            },
        ),
        ("Esc", "close"),
    ]));
    if let Some(it) = current {
        if app.workspaces[it.wi].started {
            v.extend(h(&[("r", "restart")]));
        }
        v.extend(h(&[("d", "close tab")]));
    }
    v
}

pub fn render(f: &mut Frame, app: &App, s: &OverviewState) {
    let t = &app.theme;
    let now = Instant::now();
    let area = super::overlay_area(crate::ui::overlay_screen(app, f.area()));
    let inner = super::dialog_frame(f, app, area, "Overview", true);
    let list = items(app, s);
    let idx = selected_index(app, s, &list);

    // Summary line.
    let needs = list.iter().filter(|it| urgency(app, **it) == 0).count();
    let working = list.iter().filter(|it| urgency(app, **it) == 1).count();
    let mut summary = vec![
        Span::styled(
            format!("{} tab{}", list.len(), if list.len() == 1 { "" } else { "s" }),
            Style::new().fg(t.fg).bold(),
        ),
        Span::styled(" · ", Style::new().fg(t.muted)),
        Span::styled(
            format!("{needs} need{} you", if needs == 1 { "s" } else { "" }),
            Style::new().fg(if needs > 0 { t.warning } else { t.muted }),
        ),
        Span::styled(" · ", Style::new().fg(t.muted)),
        Span::styled(
            format!("{working} working"),
            Style::new().fg(if working > 0 { t.info } else { t.muted }),
        ),
        Span::styled(
            format!(
                "   {} · {}",
                if s.all { "all workspaces" } else { "this workspace" },
                if s.triage { "by urgency" } else { "by workspace" }
            ),
            Style::new().fg(t.muted),
        ),
    ];
    if s.filtering || !s.filter.value.is_empty() {
        summary.push(Span::styled("   / ", Style::new().fg(t.accent).bold()));
    }
    let summary_line = Line::from(summary);
    let summary_w = summary_line.width() as u16;
    f.render_widget(
        Paragraph::new(summary_line),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if s.filtering || !s.filter.value.is_empty() {
        let x = inner.x + summary_w.min(inner.width);
        s.filter.render(
            f,
            Rect::new(x, inner.y, inner.width.saturating_sub(x - inner.x), 1),
            t,
            s.filtering,
            "type to filter…",
        );
    }

    let footer = Rect::new(inner.x, inner.y + inner.height.saturating_sub(1), inner.width, 1);
    crate::ui::footer(f, t, footer, &hints(app, s));

    let view = viewport(inner);
    if list.is_empty() {
        let msg = if s.filter.value.is_empty() {
            "no tabs"
        } else {
            "no tabs match the filter"
        };
        f.render_widget(
            Paragraph::new(Span::styled(msg, Style::new().fg(t.muted).italic())),
            view,
        );
        return;
    }

    let opts = |i: usize, it: Item| CardOpts {
        selected: i == idx,
        show_ws: s.triage || s.zoom,
        hover: s.hover == Some(it.id(app)),
        marked: s.marked.contains(&it.id(app)),
    };
    if s.zoom {
        render_card(f, app, s, list[idx], view, opts(idx, list[idx]), now);
        return;
    }

    let g = layout(s, &list, view);
    let scroll = scrolled(&g, idx, view);
    let visible = |y: u16, h: u16| y >= scroll && y + h <= scroll + view.height;

    for &(first, y) in &g.headers {
        if !visible(y, 1) {
            continue;
        }
        let w = &app.workspaces[list[first].wi];
        let mut spans = vec![
            Span::styled("── ", Style::new().fg(t.border)),
            Span::styled(w.name.clone(), Style::new().fg(t.accent).bold()),
            Span::styled(format!("  {}", tildify(&w.root_dir)), Style::new().fg(t.muted)),
        ];
        if list[first].wi == app.active_ws {
            spans.push(Span::styled("  · current", Style::new().fg(t.muted)));
        }
        if !w.started {
            spans.push(Span::styled("  · not started", Style::new().fg(t.muted)));
        }
        let used: usize = spans.iter().map(|s| s.width()).sum();
        spans.push(Span::styled(
            format!(" {}", "─".repeat((view.width as usize).saturating_sub(used + 1))),
            Style::new().fg(t.border),
        ));
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(view.x, view.y + y - scroll, view.width, 1),
        );
    }
    for (i, rect) in card_rects(app, s, &list, crate::ui::overlay_screen(app, f.area())) {
        render_card(f, app, s, list[i], rect, opts(i, list[i]), now);
    }
    let above = scroll > 0;
    let below = scroll + view.height < g.height;
    if above || below {
        let arrows = match (above, below) {
            (true, true) => "↑↓ more",
            (true, false) => "↑ more",
            _ => "↓ more",
        };
        let more = Span::styled(arrows, Style::new().fg(t.accent));
        let w = more.width() as u16;
        f.render_widget(
            Paragraph::new(more),
            Rect::new(inner.x + inner.width.saturating_sub(w), inner.y, w, 1),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_fits_cards_and_headers() {
        // 4 + 2 tabs, grouped, wide screen: 4 columns, header line above each group.
        let g = grid(&[4, 2], true, 200, 30);
        assert_eq!(g.card_w, 50);
        assert_eq!(g.cards.len(), 6);
        assert_eq!(g.headers, vec![(0, 0), (4, 1 + g.card_h)]);
        assert_eq!(g.cards[3], (150, 1));
        assert_eq!(g.cards[4], (0, 2 + g.card_h));
        // 2 header lines + 2 card rows fit: card_h = (30 - 2) / 2 = 14 (the max)
        assert_eq!(g.card_h, 14);
        assert_eq!(g.height, 2 + 2 * 14);
        // too many to fit: minimum card height, taller than the view (scrolls)
        let g = grid(&[12], false, 80, 20);
        assert_eq!((g.card_w, g.card_h), (40, MIN_CARD_H));
        assert_eq!(g.height, 6 * MIN_CARD_H);
        // never more columns than the biggest group
        assert_eq!(grid(&[1], false, 200, 30).card_w, 200);
        assert_eq!(grid(&[], true, 200, 30).cards.len(), 0);
    }

    #[test]
    fn selection_moves_across_the_grid() {
        // Group of 3 (cols 0..2) and group of 2, 3 columns.
        let g = grid(&[3, 2], true, 150, 40);
        assert_eq!(step(&g, 0, Dir::Right), 1);
        assert_eq!(step(&g, 0, Dir::Left), 0);
        assert_eq!(step(&g, 4, Dir::Right), 4);
        // down from the middle card lands on the closest card in the next row
        assert_eq!(step(&g, 1, Dir::Down), 4);
        assert_eq!(step(&g, 2, Dir::Down), 4);
        assert_eq!(step(&g, 3, Dir::Up), 0);
        assert_eq!(step(&g, 0, Dir::Up), 0);
        assert_eq!(step(&g, 3, Dir::Down), 3);
    }

    #[test]
    fn groups_follow_workspaces() {
        let it = |wi, ti| Item { wi, ti };
        let list = [it(0, 0), it(0, 1), it(2, 0)];
        assert_eq!(groups(&list, true), vec![2, 1]);
        assert_eq!(groups(&list, false), vec![3]);
        assert!(groups(&[], false).is_empty());
    }

    #[test]
    fn durations_are_short() {
        assert_eq!(short_duration(Duration::from_secs(45)), "45s");
        assert_eq!(short_duration(Duration::from_secs(185)), "3m05s");
        assert_eq!(short_duration(Duration::from_secs(4800)), "1h20m");
    }
}
