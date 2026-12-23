//! Approval inbox: every agent waiting for an answer, in all workspaces, with
//! its live screen. Keys go to the agent, but only while it still shows the
//! prompt that is on this screen.

use std::cell::Cell;
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::terminal_view;
use crate::action::Action;
use crate::app::{App, ModeResult};
use crate::event::TabId;
use crate::notify::NotifyKind;
use crate::pty::AgentStatus;
use crate::pty::status::prompt_id;

/// A prompt that just appeared takes no keys for this long: they were meant
/// for the one before it.
const SETTLE: Duration = Duration::from_millis(500);
/// After an arrow key the agent redraws its prompt, and for a moment doesn't
/// look like it is waiting.
const MOVING: Duration = Duration::from_millis(1000);
/// After an answer, wait this long for the agent to show that it took it.
const ANSWERED: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy)]
struct Prompt {
    tab: TabId,
    /// What the screen says (`prompt_id`).
    hash: u64,
    since: Instant,
}

/// Decides whether a key may go to the agent. No key may answer a prompt the
/// user hasn't seen.
#[derive(Debug, Default)]
struct Guard {
    /// The prompt last drawn (set while drawing).
    drawn: Cell<Option<Prompt>>,
    /// The last arrow key sent.
    moved: Option<(TabId, Instant)>,
    /// The prompt last answered.
    answered: Option<Prompt>,
}

impl Guard {
    fn draw(&self, tab: TabId, hash: u64, now: Instant) {
        let since = match self.drawn.get().filter(|p| p.tab == tab) {
            Some(p) if p.hash == hash => return,
            // Redrawn because of the arrow key.
            Some(p) if self.is_moving(tab, now) => p.since,
            _ => now,
        };
        self.drawn.set(Some(Prompt { tab, hash, since }));
    }

    fn is_moving(&self, tab: TabId, now: Instant) -> bool {
        self.moved
            .is_some_and(|(t, at)| t == tab && now.saturating_duration_since(at) < MOVING)
    }

    /// `hash`: the tab's screen right now; `waiting`: it needs input.
    fn may_send(&self, tab: TabId, hash: u64, waiting: bool, now: Instant) -> bool {
        let seen = self
            .drawn
            .get()
            .is_some_and(|p| p.tab == tab && p.hash == hash && now.saturating_duration_since(p.since) >= SETTLE);
        let answered = self
            .answered
            .is_some_and(|p| p.tab == tab && p.hash == hash && now.saturating_duration_since(p.since) < ANSWERED);
        seen && !answered && (waiting || self.is_moving(tab, now))
    }

    fn sent(&mut self, tab: TabId, hash: u64, arrow: bool, now: Instant) {
        if arrow {
            self.moved = Some((tab, now));
        } else {
            self.moved = None;
            self.answered = Some(Prompt { tab, hash, since: now });
        }
    }
}

#[derive(Default)]
pub struct InboxState {
    pub selected: Option<TabId>,
    guard: Guard,
}

fn screen_hash(app: &App, id: TabId) -> Option<u64> {
    let (wi, ti) = app.locate(id)?;
    let s = app.workspaces[wi].tabs[ti].session.as_ref()?;
    Some(prompt_id(&s.live_screen_text()))
}

/// The waiting tabs, longest wait first.
fn waiting(app: &App, s: &InboxState, now: Instant) -> Vec<(usize, usize)> {
    let mut v: Vec<(usize, usize)> = vec![];
    for (wi, w) in app.workspaces.iter().enumerate() {
        for (ti, t) in w.tabs.iter().enumerate() {
            if t.status == AgentStatus::NeedsInput || (t.is_running() && s.guard.is_moving(t.id, now)) {
                v.push((wi, ti));
            }
        }
    }
    v.sort_by_key(|&(wi, ti)| since(app, wi, ti).unwrap_or(now));
    v
}

fn since(app: &App, wi: usize, ti: usize) -> Option<Instant> {
    match app.workspaces[wi].tabs[ti].last_event {
        Some((NotifyKind::NeedsInput, at)) => Some(at),
        _ => None,
    }
}

/// Keep the selection on a waiting tab. Called on every tick, so that it
/// never comes back to a tab by itself.
pub fn update(app: &App, s: &mut InboxState) {
    let list = waiting(app, s, Instant::now());
    let ids: Vec<TabId> = list.iter().map(|&(w, t)| app.workspaces[w].tabs[t].id).collect();
    if !s.selected.is_some_and(|id| ids.contains(&id)) {
        s.selected = ids.first().copied();
    }
    // Show (and answer) what is on the screen now, not its scrollback.
    if let Some((wi, ti)) = s.selected.and_then(|id| app.locate(id)) {
        if let Some(session) = app.workspaces[wi].tabs[ti]
            .session
            .as_ref()
            .filter(|s| s.scrollback() > 0)
        {
            session.set_scrollback(0);
        }
    }
}

pub fn handle_key(app: &mut App, s: &mut InboxState, key: KeyEvent) -> ModeResult {
    if key.code == KeyCode::Esc || app.keymap.lookup(&key) == Some(Action::Inbox) {
        return ModeResult::Close;
    }
    let now = Instant::now();
    if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
        let list = waiting(app, s, now);
        let ids: Vec<TabId> = list.iter().map(|&(w, t)| app.workspaces[w].tabs[t].id).collect();
        let n = ids.len().max(1);
        let at = ids.iter().position(|&id| Some(id) == s.selected).unwrap_or(0);
        let step = if key.code == KeyCode::Tab { 1 } else { n - 1 };
        s.selected = ids.get((at + step) % n).copied();
        return ModeResult::Keep;
    }
    let Some(id) = s.selected else { return ModeResult::Keep };
    if key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) {
        return ModeResult::Keep;
    }
    let arrow = matches!(key.code, KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right);
    let to_agent = match key.code {
        KeyCode::Char('o') => {
            let Some((wi, ti)) = app.locate(id) else {
                return ModeResult::Keep;
            };
            app.goto_tab(wi, ti);
            return ModeResult::CloseAll;
        }
        KeyCode::Char('x') => KeyEvent::from(KeyCode::Esc),
        KeyCode::Char('0'..='9' | 'y' | 'n' | 'Y' | 'N') | KeyCode::Enter => key,
        _ if arrow => key,
        _ => return ModeResult::Keep,
    };
    let (Some(hash), Some((wi, ti))) = (screen_hash(app, id), app.locate(id)) else {
        return ModeResult::Keep;
    };
    let needs_input = app.workspaces[wi].tabs[ti].status == AgentStatus::NeedsInput;
    if s.guard.may_send(id, hash, needs_input, now) {
        app.answer_prompt(id, &to_agent);
        s.guard.sent(id, hash, arrow, now);
    }
    ModeResult::Keep
}

pub fn hints(s: &InboxState) -> Vec<super::Hint> {
    use super::hints as h;
    if s.selected.is_none() {
        return h(&[("Esc", "close")]);
    }
    h(&[
        ("0–9 y n ↑↓ Enter", "answer"),
        ("x", "send Esc"),
        ("Tab", "next agent"),
        ("o", "open the tab"),
        ("Esc", "close"),
    ])
}

/// At most this many agents are listed at once.
const MAX_ROWS: usize = 6;

pub fn render(f: &mut Frame, app: &App, s: &InboxState) {
    let t = &app.theme;
    let now = Instant::now();
    let list = waiting(app, s, now);
    // The whole width, so an agent's screen fits as in its own pane.
    let area = super::overlay_screen(app, f.area());
    f.render_widget(Clear, area);
    let title = match list.len() {
        1 => " Waiting for you · 1 agent ".to_string(),
        n => format!(" Waiting for you · {n} agents "),
    };
    let block = Block::bordered()
        .border_type(super::border_type(app.cfg.appearance.border_style))
        .border_style(Style::new().fg(t.border_focused))
        .title(Span::styled(title, Style::new().fg(t.accent).bold()))
        .style(Style::new().bg(t.surface).fg(t.fg));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let rows = list.len().clamp(1, MAX_ROWS) as u16;
    let [top, rule, body, footer] = Layout::vertical([
        Constraint::Length(rows),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    super::footer(f, t, footer, &hints(s));

    let id_at = |&(w, ti): &(usize, usize)| app.workspaces[w].tabs[ti].id;
    let Some(at) = list.iter().position(|p| Some(id_at(p)) == s.selected) else {
        let text = if list.is_empty() {
            " No agent is waiting for you."
        } else {
            ""
        };
        f.render_widget(Span::styled(text, Style::new().fg(t.muted)), top);
        return;
    };
    let first = (at + 1).saturating_sub(rows as usize);
    for (y, &(wi, ti)) in list.iter().skip(first).take(rows as usize).enumerate() {
        let (ws, tab) = (&app.workspaces[wi], &app.workspaces[wi].tabs[ti]);
        let selected = first + y == at;
        let icon = app.cfg.profile(tab.effective_profile()).map_or("", |p| p.icon.as_str());
        let mut spans = vec![
            Span::styled(
                if selected { super::LIST_SYMBOL } else { " " },
                Style::new().fg(t.accent),
            ),
            Span::styled(format!("{icon} {}", tab.title), Style::new().fg(t.fg).bold()),
            Span::styled(format!("  {}", ws.name), Style::new().fg(t.muted)),
        ];
        if let Some(at) = since(app, wi, ti) {
            let ago = super::overview::short_age(now.saturating_duration_since(at));
            spans.push(Span::styled(format!("  waiting {ago}"), Style::new().fg(t.warning)));
        }
        let style = if selected {
            super::list_highlight(t)
        } else {
            Style::new()
        };
        f.render_widget(
            Paragraph::new(Line::from(spans)).style(style),
            Rect::new(top.x, top.y + y as u16, top.width, 1),
        );
    }

    let (wi, ti) = list[at];
    let tab = &app.workspaces[wi].tabs[ti];
    let mut above = 0;
    if let Some(session) = &tab.session {
        if let Ok(p) = session.parser.lock() {
            let screen = p.screen();
            above = terminal_view::tail_start(screen, body.height);
            f.render_widget(Block::new().style(Style::new().bg(t.bg)), body);
            terminal_view::render_screen_tail(f.buffer_mut(), body, screen, t);
            // Exactly what was drawn just now, so it is read under the same lock.
            if screen.scrollback() == 0 {
                s.guard.draw(tab.id, prompt_id(&screen.contents()), now);
            }
        }
    }
    let mut label = format!("─ {} ", super::input::tildify(&tab.cwd));
    if above > 0 {
        label.push_str(&format!("· {above} more lines above (o opens the tab) "));
    }
    let fill = (rule.width as usize).saturating_sub(label.width());
    f.render_widget(
        Span::styled(format!("{label}{}", "─".repeat(fill)), Style::new().fg(t.border)),
        rule,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn only_the_prompt_on_screen_is_answered() {
        let t0 = Instant::now();
        let mut g = Guard::default();
        assert!(!g.may_send(1, 10, true, t0), "nothing drawn yet");
        g.draw(1, 10, t0);
        assert!(!g.may_send(1, 10, true, t0 + ms(400)), "it just appeared");
        let now = t0 + ms(600);
        assert!(g.may_send(1, 10, true, now));
        assert!(!g.may_send(1, 11, true, now), "the prompt changed since it was drawn");
        assert!(!g.may_send(2, 10, true, now), "another tab");
        assert!(!g.may_send(1, 10, false, now), "no longer waiting");

        // A second press doesn't answer the next prompt.
        g.sent(1, 10, false, now);
        assert!(!g.may_send(1, 10, true, now + ms(50)));
        g.draw(1, 20, now + ms(100));
        assert!(!g.may_send(1, 20, true, now + ms(150)));
        assert!(g.may_send(1, 20, true, now + ms(700)));
        // An agent that ignored the answer can be asked again.
        g.draw(1, 10, now + ms(800));
        assert!(g.may_send(1, 10, true, now + ms(2100)));
    }

    #[test]
    fn arrows_can_be_pressed_quickly() {
        let t0 = Instant::now();
        let mut g = Guard::default();
        g.draw(1, 10, t0);
        let now = t0 + ms(600);
        g.sent(1, 10, true, now);
        g.draw(1, 11, now + ms(20));
        // Redrawing its menu, the agent doesn't look like waiting.
        assert!(g.may_send(1, 11, false, now + ms(50)));
        assert!(!g.may_send(1, 11, false, now + ms(1500)));
        assert!(g.may_send(1, 11, true, now + ms(1500)));
        // Another tab's prompt is still new.
        g.draw(2, 11, now + ms(60));
        assert!(!g.may_send(2, 11, true, now + ms(100)));
    }
}
