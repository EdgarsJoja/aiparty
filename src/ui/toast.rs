use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use crate::app::App;
use crate::notify::Level;

pub fn render(f: &mut Frame, app: &App) {
    let t = &app.theme;
    let area = f.area();
    let w = 46.min(area.width);
    let mut y = area.y + 1;
    for toast in app.notifier.toasts.iter().rev() {
        let h = 4;
        if y + h > area.height {
            break;
        }
        let r = Rect::new(area.x + area.width - w - 1.min(area.width - w), y, w, h);
        let (color, icon) = match toast.level {
            Level::Info => (t.info, "ℹ"),
            Level::Success => (t.success, "✔"),
            Level::Warning => (t.warning, "!"),
            Level::Error => (t.error, "✕"),
        };
        f.render_widget(Clear, r);
        let block = Block::bordered()
            .border_type(super::border_type(app.cfg.appearance.border_style))
            .border_style(Style::new().fg(color))
            .style(Style::new().bg(t.surface));
        let p = Paragraph::new(vec![
            Line::from(vec![
                Span::styled(format!(" {icon} "), Style::new().fg(color).bold()),
                Span::styled(toast.title.clone(), Style::new().fg(t.fg).bold()),
            ]),
            Line::from(Span::styled(format!("   {}", toast.body), Style::new().fg(t.muted))),
        ])
        .block(block);
        f.render_widget(p, r);
        y += h;
    }
}
