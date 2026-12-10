use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::App;

pub fn render(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let ws = app.ws();
    let ascii = app.cfg.appearance.ascii_icons;

    let ws_label = format!(" {} {} ", if ascii { "#" } else { "◆" }, ws.name);
    let right_label = format!(" {}/{} ", app.active_ws + 1, app.workspaces.len());
    let other_attention = app
        .workspaces
        .iter()
        .enumerate()
        .any(|(i, w)| i != app.active_ws && w.needs_attention());

    // Build each tab's spans and width.
    let tabs: Vec<(Vec<Span>, usize)> = ws
        .tabs
        .iter()
        .enumerate()
        .map(|(i, tab)| {
            let active = i == ws.active_tab;
            let (icon, icon_style) = super::status_icon(app, tab.status, tab.attention);
            // An agent started by hand in a shell tab shows its icon.
            let label = match tab.detected.as_ref().and_then(|d| app.cfg.profile(d)) {
                Some(p) => format!(" {} {} ", p.icon, tab.title),
                None => format!(" {} ", tab.title),
            };
            let base = if active {
                Style::new().bg(t.tab_active_bg).fg(t.tab_active_fg).bold()
            } else if tab.attention {
                Style::new().fg(t.warning)
            } else {
                Style::new().fg(t.tab_inactive_fg)
            };
            let icon_style = if active { base } else { icon_style };
            let num = if i < 9 { format!(" {}", i + 1) } else { " ".into() };
            let mut spans = vec![
                Span::styled(num.clone(), base.not_bold().dim()),
                Span::styled(format!(" {icon}"), icon_style),
                Span::styled(label.clone(), base),
            ];
            let mut w = num.width() + 1 + icon.width() + label.width();
            let pending = ws.pending_for(tab.id);
            if pending > 0 {
                let mail = if app.cfg.appearance.ascii_icons { "@" } else { "✉" };
                let m = format!("{mail}{pending} ");
                w += m.width();
                spans.push(Span::styled(m, if active { base } else { Style::new().fg(t.info) }));
            }
            (spans, w)
        })
        .collect();

    let fixed = ws_label.width() + right_label.width() + 2;
    let avail = (area.width as usize).saturating_sub(fixed + 2);

    // Choose a window of tabs that contains the active one.
    let n = tabs.len();
    let (mut start, mut end) = (ws.active_tab.min(n), ws.active_tab.min(n));
    let mut used = 0usize;
    if n > 0 {
        used = tabs[start].1 + 1;
        end = start + 1;
        loop {
            let mut grew = false;
            if end < n && used + tabs[end].1 < avail {
                used += tabs[end].1 + 1;
                end += 1;
                grew = true;
            }
            if start > 0 && used + tabs[start - 1].1 < avail {
                start -= 1;
                used += tabs[start].1 + 1;
                grew = true;
            }
            if !grew {
                break;
            }
        }
    }

    let mut spans = vec![
        Span::styled(ws_label, Style::new().bg(t.accent).fg(t.accent_fg).bold()),
        Span::raw(" "),
    ];
    spans.push(Span::styled(
        if start > 0 { "‹" } else { " " },
        Style::new().fg(t.muted),
    ));
    for (spans_i, _) in tabs[start..end].iter() {
        spans.extend(spans_i.iter().cloned());
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(if end < n { "›" } else { " " }, Style::new().fg(t.muted)));
    let left_w: usize = spans.iter().map(|s| s.width()).sum();
    let pad = (area.width as usize).saturating_sub(left_w + right_label.width());
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(
        right_label,
        if other_attention {
            Style::new().fg(t.on(t.warning)).bg(t.warning).bold()
        } else {
            Style::new().fg(t.muted)
        },
    ));
    let _ = used;
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(t.surface)),
        area,
    );
}
