pub mod board;
pub mod dialogs;
pub mod dir_picker;
pub mod help;
pub mod input;
pub mod manager;
pub mod overview;
pub mod palette;
pub mod settings;
pub mod statusbar;
pub mod tabbar;
pub mod terminal_view;
pub mod toast;

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding};

use crate::app::{App, Mode};
use crate::config::BorderStyle;
use crate::pty::AgentStatus;
use crate::theme::Theme;

pub struct MainLayout {
    pub tabbar: Rect,
    pub pane: Rect,
    pub pane_inner: Rect,
    pub status: Option<Rect>,
}

pub fn main_layout(area: Rect, show_status: bool) -> MainLayout {
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(if show_status { 1 } else { 0 }),
    ])
    .split(area);
    let pane = rows[1];
    MainLayout {
        tabbar: rows[0],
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

/// A row of "key action" hints, e.g. for dialog footers.
pub fn hints_line<'a>(t: &Theme, hints: &[(&str, &str)]) -> Line<'a> {
    let mut spans = vec![];
    for (i, (k, a)) in hints.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  ", Style::new()));
        }
        spans.push(Span::styled(k.to_string(), Style::new().fg(t.accent).bold()));
        spans.push(Span::styled(format!(" {a}"), Style::new().fg(t.muted)));
    }
    Line::from(spans)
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
    let layout = main_layout(area, app.cfg.appearance.show_status_bar);
    tabbar::render(f, app, layout.tabbar);
    terminal_view::render_pane(f, app, layout.pane);
    if let Some(s) = layout.status {
        statusbar::render(f, app, s);
    }
    for mode in &app.modes {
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
            Mode::Compose(s) => dialogs::render_compose(f, app, s),
            Mode::ChangeAgent(s) => dialogs::render_change_agent(f, app, s),
            Mode::Overview(s) => overview::render(f, app, s),
        }
    }
    toast::render(f, app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_reserves_borders() {
        let l = main_layout(Rect::new(0, 0, 80, 24), true);
        assert_eq!(l.tabbar.height, 1);
        assert_eq!(l.pane_inner.width, 78);
        assert_eq!(l.pane_inner.height, 20);
        let l = main_layout(Rect::new(0, 0, 80, 24), false);
        assert_eq!(l.pane_inner.height, 21);
    }
}
