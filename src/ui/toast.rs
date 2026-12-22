//! Toasts: short messages in the top right corner, newest on top.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::action::Action;
use crate::app::App;
use crate::notify::Level;

/// Toasts shown in full; the rest are counted on one line under them.
const MAX_SHOWN: usize = 3;
const TOAST_H: u16 = 4;

/// Where the toasts go.
pub struct Placed {
    /// (index in `notifier.toasts`, rect), newest first.
    pub toasts: Vec<(usize, Rect)>,
    /// The "+N more" line, with N.
    pub more: Option<(Rect, usize)>,
}

pub fn layout(app: &App, area: Rect) -> Placed {
    let toasts = &app.notifier.toasts;
    let w = 46.min(area.width);
    let x = area.x + area.width - w - 1.min(area.width - w);
    // Below the tab bar, so the tabs stay visible and clickable.
    let mut y = super::main_layout(area, &app.cfg.appearance).tabbar.bottom();
    let mut out = vec![];
    for i in (0..toasts.len()).rev() {
        if out.len() >= MAX_SHOWN || y + TOAST_H > area.bottom() {
            break;
        }
        out.push((i, Rect::new(x, y, w, TOAST_H)));
        y += TOAST_H;
    }
    let rest = toasts.len() - out.len();
    let more = (rest > 0 && y < area.bottom()).then(|| (Rect::new(x, y, w, 1), rest));
    Placed { toasts: out, more }
}

/// The toast at a screen position, by index in `notifier.toasts`.
pub fn at(app: &App, area: Rect, x: u16, y: u16) -> Option<usize> {
    layout(app, area)
        .toasts
        .into_iter()
        .find(|(_, r)| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
        .map(|(i, _)| i)
}

pub fn render(f: &mut Frame, app: &App) {
    let t = &app.theme;
    let area = f.area();
    let Placed { toasts: rects, more } = layout(app, area);
    let open_key = first(&app.keymap.hint(Action::NextNeedsInput));
    for (i, r) in rects {
        let toast = &app.notifier.toasts[i];
        let (color, icon) = match toast.level {
            Level::Info => (t.info, "ℹ"),
            Level::Success => (t.success, "✔"),
            Level::Warning => (t.warning, "!"),
            Level::Error => (t.error, "✕"),
        };
        f.render_widget(Clear, r);
        let mut block = Block::bordered()
            .border_type(super::border_type(app.cfg.appearance.border_style))
            .border_style(Style::new().fg(color))
            .style(Style::new().bg(t.surface));
        if toast.tab.is_some() {
            let hint = if open_key.is_empty() {
                " click to open ".to_string()
            } else {
                format!(" click or {open_key} to open ")
            };
            block = block.title_bottom(Line::from(Span::styled(hint, Style::new().fg(t.muted))).right_aligned());
        }
        let mut title = vec![
            Span::styled(format!(" {icon} "), Style::new().fg(color).bold()),
            Span::styled(toast.title.clone(), Style::new().fg(t.fg).bold()),
        ];
        if toast.count > 1 {
            title.push(Span::styled(
                format!("  ×{}", toast.count),
                Style::new().fg(color).bold(),
            ));
        }
        let p = Paragraph::new(vec![
            Line::from(title),
            Line::from(Span::styled(format!("   {}", toast.body), Style::new().fg(t.muted))),
        ])
        .block(block);
        f.render_widget(p, r);
    }
    if let Some((r, n)) = more {
        let log = first(&app.keymap.hint(Action::NotificationLog));
        let text = format!(" +{n} more · {log} log ");
        f.render_widget(Clear, r);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(text, Style::new().fg(t.muted))).right_aligned())
                .style(Style::new().bg(t.surface)),
            r,
        );
    }
}

fn first(hint: &str) -> String {
    hint.split(" / ").next().unwrap_or("").to_string()
}
