//! Renders a vt100 screen into a ratatui buffer, plus the terminal pane chrome.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};

use crate::app::App;
use crate::pty::AgentStatus;
use crate::theme::Theme;

/// Terminal colours 0–15 come from the theme, so output stays readable on
/// light themes; 16–255 are absolute (colour cube, grey ramp).
fn map_color(c: vt100::Color, default: Color, ansi: &[Color; 16]) -> Color {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Idx(i) if i < 16 => ansi[i as usize],
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

/// Draw the screen into `area`. Returns the cursor position if it should be shown.
pub fn render_screen(buf: &mut Buffer, area: Rect, screen: &vt100::Screen, theme: &Theme) -> Option<(u16, u16)> {
    let (rows, cols) = draw_rows(buf, area, screen, theme, 0);
    if screen.hide_cursor() || screen.scrollback() > 0 {
        return None;
    }
    let (cr, cc) = screen.cursor_position();
    (cr < rows && cc < cols).then_some((area.x + cc, area.y + cr))
}

/// Draw the bottom of the screen into `area`: the rows ending at the last one
/// with content (or the cursor), so a small area shows the latest output.
pub fn render_screen_tail(buf: &mut Buffer, area: Rect, screen: &vt100::Screen, theme: &Theme) {
    draw_rows(buf, area, screen, theme, tail_start(screen, area.height));
}

/// First row to show so that `height` rows end at the last row with content.
pub fn tail_start(screen: &vt100::Screen, height: u16) -> u16 {
    let (rows, cols) = screen.size();
    let (rows, cols) = (rows.get(), cols.get());
    let filled = (0..rows)
        .rev()
        .find(|&r| (0..cols).any(|c| screen.cell(r, c).is_some_and(|cell| !cell.contents().trim().is_empty())));
    let cursor = if screen.hide_cursor() {
        None
    } else {
        Some(screen.cursor_position().0)
    };
    let last = filled.max(cursor).unwrap_or(0);
    (last + 1).saturating_sub(height)
}

/// Draw screen rows from `first` on into `area`; returns (rows, cols) drawn.
fn draw_rows(buf: &mut Buffer, area: Rect, screen: &vt100::Screen, theme: &Theme, first: u16) -> (u16, u16) {
    let (rows, cols) = screen.size();
    let rows = rows.get().saturating_sub(first).min(area.height);
    let cols = cols.get().min(area.width);
    for row in 0..rows {
        for col in 0..cols {
            let Some(cell) = screen.cell(first + row, col) else {
                continue;
            };
            if cell.is_wide_continuation() || (cell.is_wide() && col + 1 >= cols) {
                continue;
            }
            let mut fg = map_color(cell.fgcolor(), theme.fg, &theme.ansi);
            let mut bg = map_color(cell.bgcolor(), theme.bg, &theme.ansi);
            if cell.inverse() {
                std::mem::swap(&mut fg, &mut bg);
            }
            let mut m = Modifier::empty();
            if cell.bold() {
                m |= Modifier::BOLD;
            }
            if cell.dim() {
                m |= Modifier::DIM;
            }
            if cell.italic() {
                m |= Modifier::ITALIC;
            }
            if cell.underline() {
                m |= Modifier::UNDERLINED;
            }
            if let Some(out) = buf.cell_mut((area.x + col, area.y + row)) {
                let contents = cell.contents();
                out.set_symbol(if contents.is_empty() { " " } else { contents });
                out.set_style(Style::new().fg(fg).bg(bg).add_modifier(m));
            }
        }
    }
    (rows, cols)
}

/// Paint the selection over the drawn screen, viewed at scrollback `scroll`.
fn highlight(buf: &mut Buffer, area: Rect, sel: &crate::app::Selection, scroll: usize, theme: &Theme) {
    for row in 0..area.height {
        let line = crate::app::line_of(row, scroll);
        for col in 0..area.width {
            if sel.contains((line, col)) {
                if let Some(c) = buf.cell_mut((area.x + col, area.y + row)) {
                    c.set_style(Style::new().fg(theme.selection_fg).bg(theme.selection_bg));
                }
            }
        }
    }
}

pub fn render_pane(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let ws = app.ws();
    let tab = ws.active();
    let focused = app.modes.is_empty();
    let copy = app.copy.as_ref().filter(|c| tab.is_some_and(|t| t.id == c.tab));
    let border_color = if copy.is_some() {
        t.info
    } else if app.passthrough {
        t.warning
    } else if focused {
        t.border_focused
    } else {
        t.border
    };

    let mut block = Block::bordered()
        .border_type(super::border_type(app.cfg.appearance.border_style))
        .border_style(Style::new().fg(border_color));

    if let Some(tab) = tab {
        let icon = app
            .cfg
            .profile(&tab.profile)
            .map(|p| p.icon.clone())
            .unwrap_or_default();
        let mut title = vec![Span::styled(
            format!(" {icon} {} ", tab.title),
            Style::new().fg(t.accent).bold(),
        )];
        let wt = tab.session.as_ref().map(|s| s.title()).unwrap_or_default();
        if !wt.is_empty() && wt != tab.title {
            title.push(Span::styled(format!("{wt} "), Style::new().fg(t.muted)));
        }
        block = block.title(Line::from(title));
        let scroll = tab.session.as_ref().map(|s| s.scrollback()).unwrap_or(0);
        let right = if copy.is_some() {
            let what = match &app.selection {
                Some(s) if s.lines => " COPY · lines ",
                Some(_) => " COPY · selecting ",
                None => " COPY ",
            };
            Some(Span::styled(what, Style::new().fg(t.info).bold()))
        } else if scroll > 0 {
            Some(Span::styled(
                format!(" ↑ scrollback {scroll} · Esc to exit "),
                Style::new().fg(t.info).bold(),
            ))
        } else if app.passthrough {
            Some(Span::styled(" PASSTHROUGH ", Style::new().fg(t.warning).bold()))
        } else {
            None
        };
        if let Some(r) = right {
            block = block.title(Line::from(r).alignment(Alignment::Right));
        }
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    let Some(tab) = tab else {
        let text = vec![
            Line::from(""),
            Line::from(Span::styled("No tabs in this workspace", Style::new().fg(t.fg).bold())),
            Line::from(""),
            Line::from(vec![
                Span::styled(
                    app.keymap.hint(crate::action::Action::NewTab),
                    Style::new().fg(t.accent).bold(),
                ),
                Span::styled(" new tab   ", Style::new().fg(t.muted)),
                Span::styled(
                    app.keymap.hint(crate::action::Action::WorkspaceManager),
                    Style::new().fg(t.accent).bold(),
                ),
                Span::styled(" workspaces", Style::new().fg(t.muted)),
            ]),
        ];
        let y = inner.y + inner.height / 3;
        f.render_widget(
            Paragraph::new(text).alignment(Alignment::Center),
            Rect::new(inner.x, y, inner.width, 4.min(inner.height)),
        );
        return;
    };

    if let Some(err) = &tab.spawn_error {
        let p = Paragraph::new(vec![
            Line::from(Span::styled("Failed to start", Style::new().fg(t.error).bold())),
            Line::from(Span::styled(err.clone(), Style::new().fg(t.fg))),
            Line::from(""),
            Line::from(Span::styled(
                "Enter to retry · close the tab with ".to_string() + &app.keymap.hint(crate::action::Action::CloseTab),
                Style::new().fg(t.muted),
            )),
        ])
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true });
        f.render_widget(
            p,
            Rect::new(inner.x, inner.y + inner.height / 3, inner.width, inner.height / 2),
        );
        return;
    }

    if let Some(session) = &tab.session {
        let cursor = {
            let parser = session.parser.lock().unwrap_or_else(|e| e.into_inner());
            render_screen(f.buffer_mut(), inner, parser.screen(), t)
        };
        let scroll = session.scrollback();
        if let Some(sel) = app.selection.as_ref().filter(|s| s.tab == tab.id) {
            highlight(f.buffer_mut(), inner, sel, scroll, t);
        }
        if let Some(c) = copy {
            let row = c.cursor.0 + scroll as i64;
            if (0..i64::from(inner.height)).contains(&row) && c.cursor.1 < inner.width {
                if let Some(cell) = f.buffer_mut().cell_mut((inner.x + c.cursor.1, inner.y + row as u16)) {
                    cell.set_style(Style::new().fg(t.on(t.accent)).bg(t.accent));
                }
            }
        }
        let cursor = cursor.filter(|_| copy.is_none());
        if focused {
            if let Some(pos) = cursor {
                f.set_cursor_position(pos);
            }
        }
    }

    let banner = match tab.status {
        AgentStatus::Exited(0) => Some((" ◌ process exited (code 0) ".to_string(), t.muted, " restart  ")),
        AgentStatus::Exited(code) => Some((format!(" ✕ process exited (code {code}) "), t.error, " restart  ")),
        AgentStatus::Stopped => Some((" ◌ stopped ".to_string(), t.muted, " start  ")),
        _ => None,
    };
    if let Some((txt, color, verb)) = banner {
        let line = Line::from(vec![
            Span::styled(txt, Style::new().fg(t.on(color)).bg(color).bold()),
            Span::styled(" Enter", Style::new().fg(t.accent).bg(t.surface).bold()),
            Span::styled(verb, Style::new().fg(t.muted).bg(t.surface)),
            Span::styled(
                app.keymap.hint(crate::action::Action::CloseTab),
                Style::new().fg(t.accent).bg(t.surface).bold(),
            ),
            Span::styled(" close ", Style::new().fg(t.muted).bg(t.surface)),
        ]);
        if inner.height > 0 {
            let r = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
            f.render_widget(Paragraph::new(line).alignment(Alignment::Center), r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    #[test]
    fn renders_text_and_colors() {
        let mut p = vt100::Parser::new(NonZeroU16::new(3).unwrap(), NonZeroU16::new(10).unwrap(), 0);
        p.process(b"hi \x1b[31mred\x1b[38;5;200mZ\x1b[0m\r\n\x1b[7mX");
        let theme = crate::theme::builtin().remove(0);
        let mut buf = Buffer::empty(Rect::new(0, 0, 10, 3));
        let area = buf.area;
        let cur = render_screen(&mut buf, area, p.screen(), &theme);
        assert_eq!(buf[(0, 0)].symbol(), "h");
        assert_eq!(buf[(3, 0)].symbol(), "r");
        // colours 0-15 come from the theme palette; 16-255 stay indexed
        assert_eq!(buf[(3, 0)].fg, theme.ansi[1]);
        assert_eq!(buf[(6, 0)].fg, Color::Indexed(200));
        assert_eq!(buf[(0, 0)].fg, theme.fg);
        // inverse swaps default colours
        assert_eq!(buf[(0, 1)].bg, theme.fg);
        assert_eq!(cur, Some((1, 1)));
        // a light theme maps "white" to a readable grey, not the host's white
        let light = crate::theme::builtin()
            .into_iter()
            .find(|t| t.name == "github-light")
            .unwrap();
        assert!(crate::theme::contrast(light.ansi[7], light.bg) >= 3.0);
    }

    #[test]
    fn tail_shows_the_latest_rows() {
        let screen = |bytes: &[u8]| {
            let mut p = vt100::Parser::new(NonZeroU16::new(10).unwrap(), NonZeroU16::new(20).unwrap(), 0);
            p.process(bytes);
            p
        };
        // output at the top, cursor right after it: show rows ending at the cursor
        let p = screen(b"a\r\nb\r\nc\r\nd\r\n");
        assert_eq!(tail_start(p.screen(), 2), 3); // rows 3 (d) and 4 (cursor)
        // more room than content: start at the top
        assert_eq!(tail_start(p.screen(), 8), 0);
        // text below a hidden cursor counts; the cursor doesn't
        let p = screen(b"\x1b[?25l\x1b[8;1Hprompt\x1b[1;1H");
        assert_eq!(tail_start(p.screen(), 3), 5);
        // blank screen, hidden cursor
        let p = screen(b"\x1b[?25l");
        assert_eq!(tail_start(p.screen(), 3), 0);
        // drawing the tail puts the last row at the bottom of the area
        let p = screen(b"one\r\ntwo\r\nthree");
        let theme = crate::theme::builtin().remove(0);
        let mut buf = Buffer::empty(Rect::new(0, 0, 10, 2));
        let area = buf.area;
        render_screen_tail(&mut buf, area, p.screen(), &theme);
        assert_eq!(buf[(0, 0)].symbol(), "t");
        assert_eq!(buf[(2, 1)].symbol(), "r");
    }
}
