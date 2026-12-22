//! The line beside the logo in the header: what needs you next, or else what
//! is going on. It names the tab a click on it opens, which is the one Alt+N
//! opens when a tab needs you.

use std::time::{Duration, Instant};

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::overview::truncate;
use super::tabbar::working_time;
use crate::action::Action;
use crate::app::App;
use crate::model::Tab;
use crate::notify::NotifyKind;
use crate::pty::AgentStatus;

/// Longer tab and workspace names are cut.
const MAX_NAME: usize = 24;

pub struct Headline {
    /// Text and colour of each part.
    parts: Vec<(String, Color)>,
    /// The tab it is about: (workspace, tab).
    pub target: Option<(usize, usize)>,
}

impl Headline {
    pub fn text(&self) -> String {
        self.parts.iter().map(|(s, _)| s.as_str()).collect()
    }

    pub fn line<'a>(&self) -> Line<'a> {
        let span = |(s, c): &(String, Color)| Span::styled(s.clone(), Style::new().fg(*c));
        Line::from(self.parts.iter().map(span).collect::<Vec<_>>())
    }
}

pub fn headline(app: &App) -> Headline {
    let t = &app.theme;
    let now = Instant::now();
    if let Some((wi, ti)) = app.next_attention() {
        let ws = &app.workspaces[wi];
        let (what, color) = needs(app, &ws.tabs[ti], now);
        let mut parts = vec![(what, color)];
        if wi != app.active_ws {
            parts.push((format!(" ({})", cut(&ws.name)), t.muted));
        }
        let more = app.attention_count().saturating_sub(1);
        if more > 0 {
            parts.push((format!(" · +{more} more"), t.muted));
        }
        let hint = app.keymap.hint(Action::NextNeedsInput);
        if let Some(key) = hint.split(" / ").next().filter(|k| !k.is_empty()) {
            parts.push((" · ".into(), t.muted));
            parts.push((key.to_string(), t.accent));
        }
        return Headline {
            parts,
            target: Some((wi, ti)),
        };
    }

    // Nothing (else) needs you: who is working, longest first.
    let tabs = || {
        app.workspaces
            .iter()
            .enumerate()
            .flat_map(|(wi, w)| w.tabs.iter().enumerate().map(move |(ti, tab)| ((wi, ti), tab)))
    };
    let mut working: Vec<_> = tabs().filter(|(_, t)| t.status == AgentStatus::Working).collect();
    working.sort_by_key(|(_, t)| t.working_since.unwrap_or(now));
    if let Some(&(target, tab)) = working.first() {
        let time = ago(tab.working_since, now).map(|d| format!(" {d}")).unwrap_or_default();
        let name = cut(&tab.title);
        let parts = match working.len() {
            1 => vec![(format!("{name} working{time}"), t.info)],
            n => vec![
                (format!("{n} working"), t.info),
                (format!(" · longest: {name}{time}"), t.muted),
            ],
        };
        return Headline {
            parts,
            target: Some(target),
        };
    }
    let text = if app.ws().active().is_some_and(Tab::needs_you) {
        "nothing else needs you"
    } else if tabs().any(|(_, t)| matches!(t.status, AgentStatus::Idle | AgentStatus::Starting)) {
        "all idle"
    } else {
        "nothing running"
    };
    Headline {
        parts: vec![(text.into(), t.muted)],
        target: None,
    }
}

/// "! reviewer waiting 3m", "● coder finished 2m ago", …
fn needs(app: &App, tab: &Tab, now: Instant) -> (String, Color) {
    let t = &app.theme;
    let (icon, style) = super::status_icon(app, tab.status, tab.attention);
    let name = cut(&tab.title);
    let time = ago(tab.last_event.map(|(_, at)| at), now);
    let since = time.as_ref().map(|d| format!(" {d}")).unwrap_or_default();
    let past = time.as_ref().map(|d| format!(" {d} ago")).unwrap_or_default();
    match (tab.status, tab.last_event) {
        (AgentStatus::NeedsInput, _) => (format!("{icon} {name} waiting{since}"), t.warning),
        (AgentStatus::Exited(_), _) => (format!("{icon} {name} crashed{past}"), t.error),
        (_, Some((NotifyKind::Finished, _))) => (format!("{icon} {name} finished{past}"), t.success),
        // It rang the bell.
        _ => (
            format!("{icon} {name} wants attention{since}"),
            style.fg.unwrap_or(t.warning),
        ),
    }
}

fn ago(at: Option<Instant>, now: Instant) -> Option<String> {
    at.map(|at| now.saturating_duration_since(at))
        .filter(|d| *d >= Duration::from_secs(1))
        .map(working_time)
}

fn cut(name: &str) -> String {
    truncate(name, MAX_NAME)
}
