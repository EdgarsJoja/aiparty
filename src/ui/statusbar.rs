use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use std::time::{Duration, Instant};

use crate::action::Action;
use crate::app::{App, Mode};
use crate::pty::AgentStatus;
use crate::ui::Hint;

pub fn render(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let ws = app.ws();
    let tab = ws.active();
    let scrolled = tab
        .and_then(|t| t.session.as_ref())
        .map(|s| s.scrollback() > 0)
        .unwrap_or(false);

    let copy = app.copy.as_ref().is_some_and(|c| tab.is_some_and(|t| t.id == c.tab));

    let searching = app.copy.as_ref().is_some_and(|c| c.search.is_some());
    let overlay = app.modes.last();
    let (mode, color) = match overlay {
        Some(m) => (mode_name(m), t.info),
        None if copy && searching => ("SEARCH", t.info),
        None if copy => ("COPY", t.info),
        None if app.passthrough => ("PASSTHROUGH", t.warning),
        None if scrolled => ("SCROLL", t.info),
        None => ("NORMAL", t.accent),
    };

    let mut left = vec![Span::styled(
        format!(" {mode} "),
        Style::new().bg(color).fg(t.on(color)).bold(),
    )];
    if app.notifier.dnd {
        left.push(Span::styled(" DND ", Style::new().bg(t.error).fg(t.on(t.error)).bold()));
    }
    if app.notifier.unread > 0 {
        let key = first(&app.keymap.hint(Action::NotificationLog));
        left.push(Span::styled(
            format!(" {} new · {key} ", app.notifier.unread),
            Style::new().bg(t.info).fg(t.on(t.info)).bold(),
        ));
    }
    let approve = app.ws().awaiting_approval();
    if approve > 0 {
        left.push(Span::styled(
            format!(" {approve} to approve "),
            Style::new().bg(t.warning).fg(t.on(t.warning)).bold(),
        ));
    }
    // About the tab, in display order, each with how long it stays when room
    // is short (lowest goes first). In copy mode and overlays the room goes
    // to their keys.
    let mut parts: Vec<(u8, Vec<Span>)> = vec![];
    if let Some(tab) = tab.filter(|_| !copy && overlay.is_none()) {
        parts.push((
            2,
            vec![Span::styled(
                format!(" {} ", super::input::tildify(&tab.cwd)),
                Style::new().fg(t.fg),
            )],
        ));
        if let Some(g) = app.git_info(&tab.cwd) {
            let ascii = app.cfg.appearance.ascii_icons;
            parts.push((
                1,
                vec![Span::styled(
                    format!("{}{} ", if ascii { "git:" } else { "⎇ " }, g.label(ascii)),
                    Style::new().fg(if g.changed > 0 { t.warning } else { t.muted }),
                )],
            ));
        }
        let profile = match &tab.detected {
            Some(d) => format!(" {} → {d} ", tab.profile),
            None => format!(" {} ", tab.profile),
        };
        parts.push((
            0,
            vec![
                Span::styled("│", Style::new().fg(t.border)),
                Span::styled(profile, Style::new().fg(t.muted)),
            ],
        ));
        // What the tab is doing, and for how long.
        let (icon, icon_style) = super::status_icon(app, tab.status, false);
        let what = match tab.status {
            AgentStatus::Working => match tab.working_since {
                Some(since) => format!(
                    " working {}",
                    short_duration(Instant::now().saturating_duration_since(since))
                ),
                None => " working".into(),
            },
            AgentStatus::NeedsInput => " needs input".into(),
            AgentStatus::Idle => " idle".into(),
            AgentStatus::Starting => " starting".into(),
            AgentStatus::Exited(0) => " exited".into(),
            AgentStatus::Exited(c) => format!(" exited ({c})"),
            AgentStatus::Stopped => " stopped".into(),
        };
        parts.push((
            3,
            vec![
                Span::styled("│ ", Style::new().fg(t.border)),
                Span::styled(icon, icon_style),
                Span::styled(format!("{what} "), icon_style),
            ],
        ));
    }

    let hints = match overlay {
        Some(m) => super::mode_hints(app, m),
        None => context_hints(app, copy),
    };
    // The two most important hints always get room: tab details go first.
    let width = |spans: &[Span]| spans.iter().map(|s| s.width()).sum::<usize>();
    let need = super::hints_fit(t, &hints[..hints.len().min(2)], usize::MAX).width() + 3;
    let parts_w = |parts: &[(u8, Vec<Span>)]| parts.iter().map(|(_, p)| width(p)).sum::<usize>();
    while width(&left) + parts_w(&parts) + need > area.width as usize {
        let Some(i) = (0..parts.len()).min_by_key(|&i| parts[i].0) else {
            break;
        };
        parts.remove(i);
    }
    // No separator right after the badges.
    if let Some(sep) = parts.first_mut().and_then(|(_, p)| p.first_mut()) {
        if sep.content.starts_with('│') {
            sep.content = sep.content.replacen('│', " ", 1).into();
        }
    }
    left.extend(parts.into_iter().flat_map(|(_, p)| p));
    let left_w = width(&left);
    // Two columns between the left side and the hints, one at the end.
    let room = (area.width as usize).saturating_sub(left_w + 3);
    let right = super::hints_fit(t, &hints, room);
    let right_w = right.width();
    let pad = (area.width as usize).saturating_sub(left_w + right_w + 1);
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(pad)));
    spans.extend(right.spans);
    spans.push(Span::raw(" "));
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(t.surface)),
        area,
    );
}

/// The mode badge of an overlay.
fn mode_name(m: &Mode) -> &'static str {
    match m {
        Mode::Manager(_) => "WORKSPACES",
        Mode::Settings(_) => "SETTINGS",
        Mode::Palette(_) => "PALETTE",
        Mode::Help(_) => "HELP",
        Mode::Notifications(_) => "NOTIFICATIONS",
        Mode::Overview(_) => "OVERVIEW",
        Mode::Board(_) => "MESSAGES",
        Mode::Tasks(_) => "TASKS",
        Mode::Diff(_) => "CHANGES",
        Mode::Inbox(_) => "INBOX",
        Mode::CloseWorktree(_) => "CLOSE",
        Mode::Workflow(_) => "WORKFLOW",
        Mode::Compose(_) => "SEND",
        Mode::NewTab(_) => "NEW TAB",
        Mode::ChangeAgent(_) => "AGENT",
        Mode::Rename(_) => "RENAME",
        Mode::Confirm(_) => "CONFIRM",
        Mode::WorkspaceForm(_) => "WORKSPACE",
        Mode::ProfileEditor(_) => "PROFILE",
        Mode::DirPicker(_) => "FOLDER",
    }
}

fn first(hint: &str) -> String {
    hint.split(" / ").next().unwrap_or("").to_string()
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

/// The key hints of the main view, for what is on screen now, most useful
/// first (those that don't fit are dropped). Overlays have their own
/// (`ui::mode_hints`).
fn context_hints(app: &App, copy: bool) -> Vec<Hint> {
    let km = &app.keymap;
    let h = |a: Action| first(&km.hint(a));
    let mut v: Vec<Hint> = vec![];
    let mut add = |k: String, a: &str| v.push((k, a.to_string()));
    let ws = app.ws();
    if copy {
        let c = app.copy.as_ref();
        let selected = app.selection.is_some();
        match c.and_then(|c| c.search.as_ref()) {
            Some(s) if s.editing => {
                add("type".into(), "to search");
                add("Enter".into(), if s.input.value.is_empty() { "cancel" } else { "done" });
                add("Esc".into(), "cancel");
                return v;
            }
            Some(s) => {
                if !s.matches.is_empty() {
                    add("n/N".into(), "next/previous match");
                }
                add("/ ?".into(), "new search");
                add("Esc".into(), "clear search");
            }
            None => {}
        }
        if selected {
            add("Ctrl+Shift+C/y".into(), "copy");
            add("←↓↑→".into(), "extend");
            add("Esc".into(), "clear selection");
            add("v/V".into(), "chars/lines");
        } else {
            add("v/V".into(), "select chars/lines");
            add("Shift+←↓↑→".into(), "select");
            add("y/Enter".into(), "copy line");
            if c.is_some_and(|c| c.search.is_none()) {
                add("/ ?".into(), "search");
                add("Esc/q".into(), "exit");
            }
        }
        add("w/b".into(), "word");
        add("PgUp/PgDn".into(), "page");
        add("g/G".into(), "top/bottom");
        return v;
    }
    if app.passthrough {
        add(km.hint(Action::TogglePassthrough), "leave passthrough");
        return v;
    }
    let Some(tab) = ws.active() else {
        // The start screen.
        let (list, default) = app.welcome_choices();
        match list.len() {
            0 => {}
            1 => add("1".into(), "start an agent"),
            n => add(format!("1-{n}"), "start an agent"),
        }
        if let Some(pi) = default {
            add("Enter".into(), &format!("start {}", app.cfg.profiles[pi].name));
        }
        add(h(Action::NewTab), "new tab");
        add(h(Action::WorkspaceManager), "workspaces");
        add(h(Action::CommandPalette), "palette");
        add(h(Action::Help), "help");
        return v;
    };
    let scrolled = tab.session.as_ref().is_some_and(|s| s.scrollback() > 0);
    let scroll_keys = h(Action::ScrollUp) + "/" + &h(Action::ScrollDown).replace("Alt+", "");
    if matches!(tab.status, AgentStatus::Exited(_) | AgentStatus::Stopped) {
        let verb = if tab.status == AgentStatus::Stopped {
            "start"
        } else {
            "restart"
        };
        add("Enter".into(), verb);
        if scrolled {
            add("Esc/q".into(), "back to live");
        }
        add(h(Action::CloseTab), "close");
        add(h(Action::ChangeAgent), "change agent");
    } else if scrolled {
        add("Esc/q".into(), "back to live");
        add(h(Action::Search), "search");
        add(h(Action::CopyMode), "copy");
        add(scroll_keys, "scroll");
        return v;
    }
    // Messages waiting for approval, then other tabs that need you.
    let approve = ws.awaiting_approval();
    if approve > 0 {
        add(h(Action::MessageBoard), "approve");
    }
    let elsewhere = app.workspaces.iter().enumerate().any(|(wi, w)| {
        w.tabs.iter().enumerate().any(|(ti, t)| {
            !(wi == app.active_ws && ti == w.active_tab) && (t.attention || t.status == AgentStatus::NeedsInput)
        })
    });
    if elsewhere {
        add(h(Action::NextNeedsInput), "next needing you");
    }
    if ws.is_split() {
        add(h(Action::FocusNextPane), "next pane");
        add(h(Action::ZoomPane), if ws.zoomed { "unzoom" } else { "zoom" });
        add(h(Action::ClosePane), "unsplit");
    }
    if ws.tabs.len() > 1 {
        let tabs = km.hint(Action::PrevTab) + "/" + &km.hint(Action::NextTab).replace("Alt+", "");
        add(tabs, "tabs");
    }
    add(h(Action::NewTab), "new");
    if !ws.is_split() && ws.tabs.len() > 1 {
        add(h(Action::SplitPane), "split");
    }
    add(h(Action::Overview), "overview");
    add(h(Action::CommandPalette), "palette");
    add(h(Action::Help), "help");
    v
}
