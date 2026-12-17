use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::action::Action;
use crate::app::{App, Mode};

pub fn render(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let ws = app.ws();
    let tab = ws.active();
    let scrolled = tab
        .and_then(|t| t.session.as_ref())
        .map(|s| s.scrollback() > 0)
        .unwrap_or(false);

    let copy = app.copy.as_ref().is_some_and(|c| tab.is_some_and(|t| t.id == c.tab));

    let (mode, color) = match app.modes.last() {
        Some(Mode::Manager(_)) => ("WORKSPACES", t.info),
        Some(Mode::Settings(_)) => ("SETTINGS", t.info),
        Some(Mode::Palette(_)) => ("PALETTE", t.info),
        Some(Mode::Help(_)) => ("HELP", t.info),
        Some(Mode::Notifications(_)) => ("NOTIFICATIONS", t.info),
        Some(_) => ("DIALOG", t.info),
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
    // In copy mode the room goes to its keys.
    if let Some(tab) = tab.filter(|_| !copy) {
        left.push(Span::styled(
            format!(" {} ", super::input::tildify(&tab.cwd)),
            Style::new().fg(t.fg),
        ));
        left.push(Span::styled("│", Style::new().fg(t.border)));
        let profile = match &tab.detected {
            Some(d) => format!(" {} → {d} ", tab.profile),
            None => format!(" {} ", tab.profile),
        };
        left.push(Span::styled(profile, Style::new().fg(t.muted)));
    }

    let hints: Vec<(String, &str)> = if copy && app.modes.is_empty() {
        vec![
            // Most important first: the ones that don't fit are dropped.
            ("Shift+←↓↑→".into(), "select"),
            ("Ctrl+Shift+C/y".into(), "copy"),
            ("Esc".into(), "exit"),
            ("v/V".into(), "select chars/lines"),
            ("w/b".into(), "word"),
            ("PgUp/PgDn".into(), "page"),
            ("g/G".into(), "top/bottom"),
        ]
    } else if app.passthrough {
        vec![(app.keymap.hint(Action::TogglePassthrough), "leave passthrough")]
    } else {
        vec![
            (
                app.keymap.hint(Action::PrevTab) + "/" + &app.keymap.hint(Action::NextTab).replace("Alt+", ""),
                "tabs",
            ),
            (app.keymap.hint(Action::NewTab), "new"),
            (app.keymap.hint(Action::WorkspaceManager), "workspaces"),
            (app.keymap.hint(Action::CommandPalette), "palette"),
            (first(&app.keymap.hint(Action::Settings)), "settings"),
            (first(&app.keymap.hint(Action::Help)), "help"),
        ]
    };
    let left_w: usize = left.iter().map(|s| s.width()).sum();
    let mut right: Vec<Span> = vec![];
    let mut right_w = 0;
    for (k, a) in hints {
        if k.is_empty() {
            continue;
        }
        let w = k.width() + a.width() + 3;
        if left_w + right_w + w + 1 > area.width as usize {
            break;
        }
        right.push(Span::styled(k, Style::new().fg(t.accent).bold()));
        right.push(Span::styled(format!(" {a}  "), Style::new().fg(t.muted)));
        right_w += w;
    }
    let pad = (area.width as usize).saturating_sub(left_w + right_w);
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(pad)));
    spans.extend(right);
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(t.surface)),
        area,
    );
}

fn first(hint: &str) -> String {
    hint.split(" / ").next().unwrap_or("").to_string()
}
