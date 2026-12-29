pub mod board;
pub mod dialogs;
pub mod diff;
pub mod dir_picker;
pub mod headline;
pub mod help;
pub mod inbox;
pub mod input;
pub mod logo;
pub mod manager;
pub mod notifications;
pub mod overview;
pub mod palette;
mod roles;
pub mod settings;
pub mod statusbar;
pub mod tabbar;
pub mod tasks;
pub mod terminal_view;
mod textarea;
pub mod toast;

#[cfg(test)]
mod snapshot_tests;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding};

use crate::app::{App, Mode};
use crate::config::{AppearanceConfig, BorderStyle};
use crate::pty::AgentStatus;
use crate::theme::Theme;

pub struct MainLayout {
    /// The logo header; the tab bar is on its last row.
    pub header: Option<Rect>,
    pub tabbar: Rect,
    pub pane: Rect,
    pub pane_inner: Rect,
    pub status: Option<Rect>,
}

/// The smallest screen that gets the logo header (smaller ones get a badge in
/// the tab bar instead).
const HEADER_MIN_W: u16 = 60;
const HEADER_MIN_H: u16 = 24;

pub fn main_layout(area: Rect, cfg: &AppearanceConfig) -> MainLayout {
    let show_status = cfg.show_status_bar;
    let has_header = cfg.show_logo && !cfg.ascii_icons && area.width >= HEADER_MIN_W && area.height >= HEADER_MIN_H;
    let rows = Layout::vertical([
        Constraint::Length(if has_header { logo::HEADER_HEIGHT } else { 1 }),
        Constraint::Min(3),
        Constraint::Length(if show_status { 1 } else { 0 }),
    ])
    .split(area);
    let pane = rows[1];
    let mut tabbar = rows[0];
    if has_header {
        let left = logo::HEADER_LEFT;
        tabbar = Rect::new(tabbar.x + left, tabbar.bottom() - 1, tabbar.width - left, 1);
    }
    MainLayout {
        header: has_header.then_some(rows[0]),
        tabbar,
        pane,
        pane_inner: Rect::new(
            pane.x + 1,
            pane.y + 1,
            pane.width.saturating_sub(2),
            pane.height.saturating_sub(2),
        ),
        status: show_status.then_some(rows[2]),
    }
}

/// Panes narrower than this stack vertically instead of side by side.
const MIN_PANE_W: u16 = 40;

/// How `n` panes share `area`: two side by side, three as one large pane on
/// the left and two stacked on the right, four as a 2×2 grid. On a narrow
/// screen they stack.
pub fn split_rects(area: Rect, n: usize) -> Vec<Rect> {
    let wide = area.width / 2 >= MIN_PANE_W;
    let halves = |a: Rect, horizontal: bool| -> [Rect; 2] {
        let c = [Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)];
        if horizontal {
            Layout::horizontal(c).areas(a)
        } else {
            Layout::vertical(c).areas(a)
        }
    };
    match n {
        0 | 1 => vec![area],
        2 => halves(area, wide).to_vec(),
        3 if wide => {
            let [l, r] = halves(area, true);
            let [rt, rb] = halves(r, false);
            vec![l, rt, rb]
        }
        4 if wide => {
            let [l, r] = halves(area, true);
            let [lt, lb] = halves(l, false);
            let [rt, rb] = halves(r, false);
            vec![lt, rt, lb, rb]
        }
        _ => Layout::vertical(vec![Constraint::Ratio(1, n as u32); n])
            .split(area)
            .to_vec(),
    }
}

/// The inside of a pane's border.
pub fn pane_inner(r: Rect) -> Rect {
    Rect::new(r.x + 1, r.y + 1, r.width.saturating_sub(2), r.height.saturating_sub(2))
}

/// Where each tab on screen in workspace `ws` goes: (tab index, pane rect).
pub fn pane_rects(ws: &crate::model::Workspace, pane: Rect) -> Vec<(usize, Rect)> {
    let tabs = ws.visible_tabs();
    tabs.iter().copied().zip(split_rects(pane, tabs.len())).collect()
}

pub fn border_type(style: BorderStyle) -> BorderType {
    match style {
        BorderStyle::Rounded => BorderType::Rounded,
        BorderStyle::Plain => BorderType::Plain,
        BorderStyle::Thick => BorderType::Thick,
        BorderStyle::Double => BorderType::Double,
    }
}

/// A rectangle of at most `w`×`h` centred in `area`.
pub fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let [r] = Layout::horizontal([Constraint::Length(w.min(area.width))])
        .flex(Flex::Center)
        .areas(area);
    let [r] = Layout::vertical([Constraint::Length(h.min(area.height))])
        .flex(Flex::Center)
        .areas(r);
    r
}

/// Area for full-screen overlays (manager, settings): the screen minus a margin.
pub fn overlay_area(area: Rect) -> Rect {
    let mx = if area.width > 100 { 4 } else { 1 };
    let my = if area.height > 30 { 2 } else { 0 };
    Rect::new(
        area.x + mx,
        area.y + my,
        area.width.saturating_sub(mx * 2),
        area.height.saturating_sub(my * 2),
    )
}

/// The screen less the status bar. Overlays stay above it, so the bar (and
/// the overlay's key hints in it) is always visible.
pub fn overlay_screen(app: &App, screen: Rect) -> Rect {
    let mut r = screen;
    if app.cfg.appearance.show_status_bar && r.height > 1 {
        r.height -= 1;
    }
    r
}

/// Clear `area` and draw a dialog frame; returns the inner area.
pub fn dialog_frame(f: &mut Frame, app: &App, area: Rect, title: &str, focused: bool) -> Rect {
    let t = &app.theme;
    f.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(border_type(app.cfg.appearance.border_style))
        .border_style(Style::new().fg(if focused { t.border_focused } else { t.border }))
        .title(Line::from(Span::styled(
            format!(" {title} "),
            Style::new().fg(t.accent).bold(),
        )))
        .style(Style::new().bg(t.surface).fg(t.fg))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

/// A key hint: the keys, then what they do.
pub type Hint = (String, String);

/// Hints from string pairs.
pub fn hints(list: &[(&str, &str)]) -> Vec<Hint> {
    list.iter().map(|(k, a)| (k.to_string(), a.to_string())).collect()
}

/// What the keys do in an overlay, most important first. The dialog's footer
/// and the status bar both show this list, so they always agree.
pub fn mode_hints(app: &App, mode: &Mode) -> Vec<Hint> {
    match mode {
        Mode::Manager(s) => manager::hints(app, s),
        Mode::Settings(s) => settings::hints(app, s),
        Mode::Palette(s) => palette::hints(app, s),
        Mode::Help(s) => help::hints(s),
        Mode::NewTab(s) => dialogs::new_tab_hints(s),
        Mode::ChangeAgent(_) => dialogs::change_agent_hints(),
        Mode::WorkspaceForm(s) => dialogs::workspace_form_hints(s),
        Mode::DirPicker(s) => dir_picker::hints(s),
        Mode::Rename(_) => dialogs::rename_hints(),
        Mode::Confirm(s) => dialogs::confirm_hints(s),
        Mode::ProfileEditor(s) => dialogs::profile_editor_hints(s),
        Mode::Board(s) => board::hints(app, s),
        Mode::Tasks(s) => tasks::hints(app, s),
        Mode::Diff(s) => diff::hints(s),
        Mode::Inbox(s) => inbox::hints(s),
        Mode::CloseWorktree(_) => dialogs::close_worktree_hints(),
        Mode::Workflow(s) => dialogs::workflow_hints(s),
        Mode::Compose(s) => dialogs::compose_hints(s),
        Mode::Overview(s) => overview::hints(app, s),
        Mode::Notifications(s) => notifications::hints(app, s),
    }
}

/// Hints that fit in `width` columns, in order; the rest are dropped (the
/// first hints are the important ones), with "…" when something was.
pub fn hints_fit<'a>(t: &Theme, hints: &[Hint], width: usize) -> Line<'a> {
    use unicode_width::UnicodeWidthStr;
    let mut spans = vec![];
    let mut used = 0;
    for (i, (k, a)) in hints.iter().enumerate() {
        let gap = if i > 0 { 2 } else { 0 };
        let w = gap + k.width() + 1 + a.width();
        // Leave room for the "…" unless this is the last hint.
        let reserve = if i + 1 < hints.len() { 2 } else { 0 };
        if used + w + reserve > width {
            if i > 0 {
                spans.push(Span::styled(" …", Style::new().fg(t.muted)));
            }
            break;
        }
        if gap > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(k.to_string(), Style::new().fg(t.accent).bold()));
        spans.push(Span::styled(format!(" {a}"), Style::new().fg(t.muted)));
        used += w;
    }
    Line::from(spans)
}

/// The footer of a dialog: its key hints, as many as fit.
pub fn footer(f: &mut Frame, t: &Theme, area: Rect, hints: &[Hint]) {
    f.render_widget(
        ratatui::widgets::Paragraph::new(hints_fit(t, hints, area.width as usize)),
        area,
    );
}

/// Style of the selected row in every list (the bar symbol is `LIST_SYMBOL`).
/// Background only, so highlighted matches in the row keep their colour.
pub fn list_highlight(t: &Theme) -> Style {
    Style::new().bg(t.selection_bg)
}

pub const LIST_SYMBOL: &str = "▌";

/// `text` with the characters at `matched` (char indices, from the fuzzy
/// matcher) highlighted, the same way in every list.
pub fn fuzzy_spans<'a>(text: &str, matched: &[usize], base: Style, t: &Theme) -> Vec<Span<'a>> {
    let hl = base.fg(t.accent).bold();
    let mut spans: Vec<Span<'a>> = vec![];
    let mut run = String::new();
    let mut run_hl = false;
    for (i, c) in text.chars().enumerate() {
        let is = matched.contains(&i);
        if is != run_hl && !run.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut run), if run_hl { hl } else { base }));
        }
        run_hl = is;
        run.push(c);
    }
    if !run.is_empty() {
        spans.push(Span::styled(run, if run_hl { hl } else { base }));
    }
    spans
}

/// A button. The focused one is filled (in the error colour for a dangerous
/// action); the others show their label in that colour.
pub fn button<'a>(t: &Theme, label: &str, focused: bool, danger: bool) -> Span<'a> {
    let c = if danger { t.error } else { t.accent };
    if focused {
        Span::styled(format!(" {label} "), Style::new().bg(c).fg(t.on(c)).bold())
    } else {
        Span::styled(format!(" {label} "), Style::new().fg(c))
    }
}

pub const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
pub const SPINNER_ASCII: [&str; 4] = ["|", "/", "-", "\\"];

pub fn status_icon(app: &App, status: AgentStatus, attention: bool) -> (String, Style) {
    let t = &app.theme;
    let ascii = app.cfg.appearance.ascii_icons;
    let (icon, color) = match status {
        AgentStatus::Starting => (if ascii { "o" } else { "○" }.to_string(), t.muted),
        AgentStatus::Working => {
            let s = if ascii {
                SPINNER_ASCII[(app.tick as usize) % SPINNER_ASCII.len()]
            } else {
                SPINNER[(app.tick as usize) % SPINNER.len()]
            };
            (s.to_string(), t.info)
        }
        AgentStatus::Idle if attention => (if ascii { "*" } else { "●" }.to_string(), t.success),
        AgentStatus::Idle => (if ascii { "*" } else { "●" }.to_string(), t.muted),
        AgentStatus::NeedsInput => ("!".to_string(), t.warning),
        AgentStatus::Exited(0) | AgentStatus::Stopped => (if ascii { "-" } else { "◌" }.to_string(), t.muted),
        AgentStatus::Exited(_) => (if ascii { "x" } else { "✕" }.to_string(), t.error),
    };
    (icon, Style::new().fg(color))
}

pub fn render(f: &mut Frame, app: &App) {
    let area = f.area();
    f.render_widget(Block::new().style(Style::new().bg(app.theme.bg).fg(app.theme.fg)), area);
    let layout = main_layout(area, &app.cfg.appearance);
    if let Some(h) = layout.header {
        logo::header(f, app, h);
    }
    tabbar::render(f, app, layout.tabbar);
    terminal_view::render_pane(f, app, layout.pane);
    for mode in &app.modes {
        dim_backdrop(f.buffer_mut(), &app.theme, app.cfg.appearance.backdrop_dim);
        match mode {
            Mode::Manager(s) => manager::render(f, app, s),
            Mode::Settings(s) => settings::render(f, app, s),
            Mode::Palette(s) => palette::render(f, app, s),
            Mode::Help(s) => help::render(f, app, s),
            Mode::NewTab(s) => dialogs::render_new_tab(f, app, s),
            Mode::WorkspaceForm(s) => dialogs::render_workspace_form(f, app, s),
            Mode::DirPicker(s) => dir_picker::render(f, app, s),
            Mode::Rename(s) => dialogs::render_rename(f, app, s),
            Mode::Confirm(s) => dialogs::render_confirm(f, app, s),
            Mode::ProfileEditor(s) => dialogs::render_profile_editor(f, app, s),
            Mode::Board(s) => board::render(f, app, s),
            Mode::Tasks(s) => tasks::render(f, app, s),
            Mode::Diff(s) => diff::render(f, app, s),
            Mode::Inbox(s) => inbox::render(f, app, s),
            Mode::CloseWorktree(s) => dialogs::render_close_worktree(f, app, s),
            Mode::Workflow(s) => dialogs::render_workflow(f, app, s),
            Mode::Compose(s) => dialogs::render_compose(f, app, s),
            Mode::ChangeAgent(s) => dialogs::render_change_agent(f, app, s),
            Mode::Overview(s) => overview::render(f, app, s),
            Mode::Notifications(s) => notifications::render(f, app, s),
        }
    }
    // Last, so overlays never dim or cover it.
    if let Some(s) = layout.status {
        statusbar::render(f, app, s);
    }
    toast::render(f, app);
}

/// RGB value of any colour that can end up in the buffer, so it can be blended.
fn resolve_rgb(c: Color, t: &Theme, default: Color) -> (u8, u8, u8) {
    let ansi = |i: usize| resolve_rgb(t.ansi[i], t, Color::Rgb(128, 128, 128));
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Reset => resolve_rgb(default, t, Color::Rgb(128, 128, 128)),
        Color::Indexed(i) if i < 16 => ansi(i as usize),
        Color::Indexed(i) if i < 232 => {
            const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
            let i = i as usize - 16;
            (LEVELS[i / 36], LEVELS[(i / 6) % 6], LEVELS[i % 6])
        }
        Color::Indexed(i) => {
            let v = 8 + 10 * (i - 232);
            (v, v, v)
        }
        Color::Black => ansi(0),
        Color::Red => ansi(1),
        Color::Green => ansi(2),
        Color::Yellow => ansi(3),
        Color::Blue => ansi(4),
        Color::Magenta => ansi(5),
        Color::Cyan => ansi(6),
        Color::Gray => ansi(7),
        Color::DarkGray => ansi(8),
        Color::LightRed => ansi(9),
        Color::LightGreen => ansi(10),
        Color::LightYellow => ansi(11),
        Color::LightBlue => ansi(12),
        Color::LightMagenta => ansi(13),
        Color::LightCyan => ansi(14),
        Color::White => ansi(15),
    }
}

/// Darken everything already drawn by `percent`, so a popup drawn next stands out.
pub fn dim_backdrop(buf: &mut Buffer, t: &Theme, percent: u8) {
    if percent == 0 {
        return;
    }
    let keep = 1.0 - (percent.min(100) as f64 / 100.0);
    let darken = |(r, g, b): (u8, u8, u8)| {
        let m = |v: u8| (v as f64 * keep).round() as u8;
        Color::Rgb(m(r), m(g), m(b))
    };
    let area = buf.area;
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            cell.fg = darken(resolve_rgb(cell.fg, t, t.fg));
            cell.bg = darken(resolve_rgb(cell.bg, t, t.bg));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_header_needs_room() {
        let mut cfg = AppearanceConfig::default();
        let screen = Rect::new(0, 0, 100, 30);
        let l = main_layout(screen, &cfg);
        assert_eq!(l.header, Some(Rect::new(0, 0, 100, logo::HEADER_HEIGHT)));
        assert_eq!((l.tabbar.y, l.tabbar.right(), l.pane.y), (2, 100, 3));
        assert!(main_layout(Rect::new(0, 0, 100, 20), &cfg).header.is_none());
        assert!(main_layout(Rect::new(0, 0, 50, 30), &cfg).header.is_none());
        cfg.show_logo = false;
        assert_eq!(main_layout(screen, &cfg).pane.y, 1);
    }

    #[test]
    fn layout_reserves_borders() {
        let mut cfg = AppearanceConfig {
            show_logo: false,
            ..AppearanceConfig::default()
        };
        let l = main_layout(Rect::new(0, 0, 80, 24), &cfg);
        assert_eq!(l.tabbar.height, 1);
        assert_eq!(l.pane_inner.width, 78);
        assert_eq!(l.pane_inner.height, 20);
        cfg.show_status_bar = false;
        let l = main_layout(Rect::new(0, 0, 80, 24), &cfg);
        assert_eq!(l.pane_inner.height, 21);
    }

    #[test]
    fn split_rects_share_the_pane() {
        let area = Rect::new(0, 1, 120, 30);
        assert_eq!(split_rects(area, 1), vec![area]);
        let two = split_rects(area, 2);
        assert_eq!(two, vec![Rect::new(0, 1, 60, 30), Rect::new(60, 1, 60, 30)]);
        let three = split_rects(area, 3);
        assert_eq!(three[0], Rect::new(0, 1, 60, 30));
        assert_eq!(three[1], Rect::new(60, 1, 60, 15));
        assert_eq!(three[2], Rect::new(60, 16, 60, 15));
        let four = split_rects(area, 4);
        assert_eq!(four[3], Rect::new(60, 16, 60, 15));
        // narrow: stacked
        let narrow = split_rects(Rect::new(0, 0, 70, 30), 3);
        assert!(narrow.iter().all(|r| r.width == 70));
        assert_eq!(narrow.iter().map(|r| r.height).sum::<u16>(), 30);
    }

    #[test]
    fn backdrop_dims_colours() {
        let t = crate::theme::builtin().remove(0);
        let mut buf = Buffer::empty(Rect::new(0, 0, 2, 1));
        buf[(0, 0)].set_fg(Color::Rgb(200, 100, 0)).set_bg(Color::Indexed(231));
        dim_backdrop(&mut buf, &t, 50);
        assert_eq!(buf[(0, 0)].fg, Color::Rgb(100, 50, 0));
        assert_eq!(buf[(0, 0)].bg, Color::Rgb(128, 128, 128));
        let mut buf2 = Buffer::empty(Rect::new(0, 0, 1, 1));
        dim_backdrop(&mut buf2, &t, 0);
        assert_eq!(buf2[(0, 0)].fg, Color::Reset);
    }
}
