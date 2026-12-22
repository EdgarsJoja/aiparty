use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::time::{Duration, Instant};

use unicode_width::UnicodeWidthStr;

use crate::app::App;
use crate::pty::AgentStatus;

/// Tabs that have worked at least this long show for how long.
const SHOW_WORKING_AFTER: Duration = Duration::from_secs(10);

/// Where things are in the tab bar, for the mouse.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Hits {
    /// The workspace name on the left: (x, width).
    pub workspace: (u16, u16),
    /// Each tab shown: (tab index, x, width).
    pub tabs: Vec<(usize, u16, u16)>,
    /// The "‹" / "›" markers, when tabs are scrolled out of view.
    pub more_left: Option<u16>,
    pub more_right: Option<u16>,
    /// The right end (other workspaces needing you, position): (x, width).
    pub right: (u16, u16),
}

impl Hits {
    /// The tab at column `x`.
    pub fn tab_at(&self, x: u16) -> Option<usize> {
        self.tabs
            .iter()
            .find(|(_, tx, w)| x >= *tx && x < tx + w)
            .map(|(i, _, _)| *i)
    }
}

/// A short suffix telling tabs with the same title apart: the last folder
/// of their directory, or the git branch when that is the same too.
fn disambiguator(app: &App, ti: usize) -> Option<String> {
    let ws = app.ws();
    let tab = &ws.tabs[ti];
    let twins: Vec<&crate::model::Tab> = ws.tabs.iter().filter(|o| o.title == tab.title).collect();
    if twins.len() < 2 {
        return None;
    }
    let base = |t: &crate::model::Tab| {
        t.cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".into())
    };
    let mine = base(tab);
    if twins.iter().filter(|o| base(o) == mine).count() < 2 {
        return Some(mine);
    }
    let branch = app.git_info(&tab.cwd).map(|g| g.branch.clone());
    match branch {
        Some(b)
            if twins
                .iter()
                .filter(|o| app.git_info(&o.cwd).map(|g| &g.branch) == Some(&b))
                .count()
                < 2 =>
        {
            Some(b)
        }
        _ => None,
    }
}

pub fn render(f: &mut Frame, app: &App, area: Rect) {
    let (line, _) = build(app, area);
    f.render_widget(Paragraph::new(line).style(Style::new().bg(app.theme.surface)), area);
}

/// The tab bar's geometry, for mouse clicks.
pub fn hits(app: &App, area: Rect) -> Hits {
    build(app, area).1
}

fn build<'a>(app: &App, area: Rect) -> (Line<'a>, Hits) {
    let t = &app.theme;
    let ws = app.ws();
    let ascii = app.cfg.appearance.ascii_icons;
    let shown = if ws.is_split() { ws.visible_tabs() } else { vec![] };

    let ws_label = format!(" {} {} ", if ascii { "#" } else { "◆" }, ws.name);
    // The logo's face, when there's no room for the header with all of it.
    let look = &app.cfg.appearance;
    let small = look.show_logo && super::main_layout(app.screen, look).header.is_none();
    let badge = if small && area.width >= 60 { " >_ " } else { "" };
    // Other workspaces that need you, by name, so they're seen from here.
    let others: Vec<(&str, usize)> = app
        .workspaces
        .iter()
        .enumerate()
        .filter(|(i, w)| *i != app.active_ws && w.needs_attention())
        .map(|(_, w)| {
            let waiting = w.tabs.iter().filter(|t| t.status == AgentStatus::NeedsInput).count();
            (w.name.as_str(), waiting)
        })
        .collect();
    let other_attention = !others.is_empty();
    let right_label = right_label(
        &others,
        app.active_ws + 1,
        app.workspaces.len(),
        (area.width as usize / 3).max(16),
    );
    let now = Instant::now();

    // Build each tab's spans and width.
    let tabs: Vec<(Vec<Span>, usize)> = ws
        .tabs
        .iter()
        .enumerate()
        .map(|(i, tab)| {
            let active = i == ws.active_tab;
            let (icon, icon_style) = super::status_icon(app, tab.status, tab.attention);
            // An agent started by hand in a shell tab shows its icon.
            let mut label = match tab.detected.as_ref().and_then(|d| app.cfg.profile(d)) {
                Some(p) => format!(" {} {} ", p.icon, tab.title),
                None => format!(" {} ", tab.title),
            };
            let twin = disambiguator(app, i).map(|d| format!("·{d} "));
            if tab.status == AgentStatus::Working
                && let Some(d) = tab.working_since.map(|s| now.saturating_duration_since(s))
                && d >= SHOW_WORKING_AFTER
            {
                label.push_str(&format!("{} ", working_time(d)));
            }
            let base = if active {
                Style::new().bg(t.tab_active_bg).fg(t.tab_active_fg).bold()
            } else if tab.attention {
                Style::new().fg(t.warning)
            } else if shown.contains(&i) {
                // Shown in the split view: brighter, underlined.
                Style::new().fg(t.fg).underlined()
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
            if let Some(twin) = twin {
                w += twin.width();
                let st = if active {
                    base.not_bold()
                } else {
                    Style::new().fg(t.muted)
                };
                spans.push(Span::styled(twin, st));
            }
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

    let fixed = badge.width() + ws_label.width() + right_label.width() + 2;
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

    let mut hits = Hits {
        workspace: (area.x + badge.width() as u16, ws_label.width() as u16),
        ..Hits::default()
    };
    let mut spans = vec![
        Span::styled(badge, Style::new().fg(t.accent).bold()),
        Span::styled(ws_label, Style::new().bg(t.accent).fg(t.accent_fg).bold()),
        Span::raw(" "),
    ];
    let mut x = hits.workspace.0 + hits.workspace.1 + 1;
    if start > 0 {
        hits.more_left = Some(x);
    }
    spans.push(Span::styled(
        if start > 0 { "‹" } else { " " },
        Style::new().fg(t.muted),
    ));
    x += 1;
    for (i, (spans_i, w)) in tabs[start..end].iter().enumerate() {
        hits.tabs.push((start + i, x, *w as u16));
        x += *w as u16 + 1;
        spans.extend(spans_i.iter().cloned());
        spans.push(Span::raw(" "));
    }
    if end < n {
        hits.more_right = Some(x);
    }
    spans.push(Span::styled(if end < n { "›" } else { " " }, Style::new().fg(t.muted)));
    let left_w: usize = spans.iter().map(|s| s.width()).sum();
    let pad = (area.width as usize).saturating_sub(left_w + right_label.width());
    spans.push(Span::raw(" ".repeat(pad)));
    hits.right = (area.x + (left_w + pad) as u16, right_label.width() as u16);
    spans.push(Span::styled(
        right_label,
        if other_attention {
            Style::new().fg(t.on(t.warning)).bg(t.warning).bold()
        } else {
            Style::new().fg(t.muted)
        },
    ));
    let _ = used;
    (Line::from(spans), hits)
}

/// "12s", "4m", "1h20m": how long a tab has been working, kept short.
pub(super) fn working_time(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        _ => format!("{}h{:02}m", s / 3600, (s % 3600) / 60),
    }
}

/// The right end of the tab bar: the workspace position, preceded by the
/// other workspaces that need attention (with how many tabs wait for input),
/// as many as fit in `budget` columns.
fn right_label(others: &[(&str, usize)], pos: usize, total: usize, budget: usize) -> String {
    let pos = format!("{pos}/{total}");
    if others.is_empty() {
        return format!(" {pos} ");
    }
    let item = |&(name, waiting): &(&str, usize)| {
        let name: String = if name.chars().count() > 16 {
            name.chars().take(15).chain(['…']).collect()
        } else {
            name.to_string()
        };
        if waiting > 0 { format!("{name} {waiting}") } else { name }
    };
    let mut list = String::new();
    let mut shown = 0;
    for o in others {
        let next = if list.is_empty() {
            item(o)
        } else {
            format!("{list} · {}", item(o))
        };
        let rest = others.len() - shown - 1;
        let more = if rest > 0 { format!(" +{rest}") } else { String::new() };
        if shown > 0 && next.width() + more.width() + pos.width() + 6 > budget {
            break;
        }
        list = next;
        shown += 1;
    }
    if shown < others.len() {
        list.push_str(&format!(" +{}", others.len() - shown));
    }
    format!(" ! {list}  {pos} ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_label_names_workspaces_needing_you() {
        assert_eq!(right_label(&[], 1, 3, 40), " 1/3 ");
        assert_eq!(right_label(&[("api", 2)], 1, 3, 40), " ! api 2  1/3 ");
        assert_eq!(right_label(&[("api", 2), ("web", 0)], 1, 3, 40), " ! api 2 · web  1/3 ");
        // What doesn't fit is counted; the first one is always named.
        let many = [("frontend", 1), ("backend", 0), ("docs", 3)];
        assert_eq!(right_label(&many, 2, 4, 24), " ! frontend 1 +2  2/4 ");
        assert_eq!(right_label(&many, 2, 4, 10), " ! frontend 1 +2  2/4 ");
        assert!(right_label(&[("a-very-long-workspace-name", 0)], 1, 2, 40).contains("a-very-long-wor…"));
    }

    #[test]
    fn working_time_is_short() {
        assert_eq!(working_time(Duration::from_secs(12)), "12s");
        assert_eq!(working_time(Duration::from_secs(250)), "4m");
        assert_eq!(working_time(Duration::from_secs(4800)), "1h20m");
    }
}
