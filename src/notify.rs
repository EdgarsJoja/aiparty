//! Notifications: decides whether/where to notify, with cooldown and DND.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::config::NotificationConfig;
use crate::event::TabId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyKind {
    NeedsInput,
    Finished,
    Crashed,
    Test,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub title: String,
    pub body: String,
    pub level: Level,
    pub created: Instant,
    /// How long it stays up.
    pub ttl: Duration,
}

pub const TOAST_TTL: Duration = Duration::from_secs(4);

/// Which channels a notification should go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Delivery {
    pub desktop: bool,
    pub bell: bool,
    pub toast: bool,
}

impl Delivery {
    pub fn none(&self) -> bool {
        !self.desktop && !self.bell && !self.toast
    }
}

#[derive(Default)]
pub struct Notifier {
    pub dnd: bool,
    pub toasts: Vec<Toast>,
    last_sent: HashMap<TabId, Instant>,
    /// Escape sequences to write to the outer terminal after the next draw.
    pub pending_terminal: Vec<String>,
}

pub struct Request<'a> {
    pub tab: TabId,
    pub kind: NotifyKind,
    pub visible: bool,
    pub profile_notify: bool,
    pub title: &'a str,
    pub body: &'a str,
}

/// Pure decision function (easy to test).
pub fn decide(cfg: &NotificationConfig, dnd: bool, last_sent: Option<Instant>, now: Instant, r: &Request) -> Delivery {
    if r.kind != NotifyKind::Test {
        let enabled = match r.kind {
            NotifyKind::NeedsInput => cfg.on_needs_input,
            NotifyKind::Finished => cfg.on_finished,
            NotifyKind::Crashed => cfg.on_crash,
            NotifyKind::Test => true,
        };
        if !enabled || !r.profile_notify || (r.visible && !cfg.notify_visible_tab) {
            return Delivery::default();
        }
        if let Some(t) = last_sent {
            if now.saturating_duration_since(t) < Duration::from_secs(cfg.cooldown_secs) {
                return Delivery::default();
            }
        }
        if dnd {
            return Delivery::default();
        }
    }
    Delivery {
        desktop: cfg.desktop,
        bell: cfg.bell,
        toast: cfg.toasts,
    }
}

impl Notifier {
    pub fn notify(&mut self, cfg: &NotificationConfig, r: Request) -> Delivery {
        let now = Instant::now();
        let d = decide(cfg, self.dnd, self.last_sent.get(&r.tab).copied(), now, &r);
        if d.none() {
            return d;
        }
        if r.kind != NotifyKind::Test {
            self.last_sent.insert(r.tab, now);
        }
        let level = match r.kind {
            NotifyKind::NeedsInput => Level::Warning,
            NotifyKind::Finished => Level::Success,
            NotifyKind::Crashed => Level::Error,
            NotifyKind::Test => Level::Info,
        };
        if d.toast {
            self.toast(r.title, r.body, level);
        }
        if d.desktop {
            let (title, body) = (r.title.to_string(), r.body.to_string());
            std::thread::spawn(move || {
                if let Err(e) = notify_rust::Notification::new()
                    .appname("aiparty")
                    .summary(&title)
                    .body(&body)
                    .show()
                {
                    tracing::warn!("desktop notification failed: {e}");
                }
            });
        }
        if d.bell {
            let clean = |s: &str| s.replace(['\x07', '\x1b', ';'], " ");
            let (t, b) = (clean(r.title), clean(r.body));
            self.pending_terminal
                .push(format!("\x07\x1b]777;notify;{t};{b}\x07\x1b]9;{t}: {b}\x07"));
        }
        d
    }

    pub fn toast(&mut self, title: &str, body: &str, level: Level) {
        self.toast_for(title, body, level, TOAST_TTL);
    }

    /// A toast that stays up for `ttl`, for things the user mustn't miss.
    pub fn toast_for(&mut self, title: &str, body: &str, level: Level, ttl: Duration) {
        self.toasts.push(Toast {
            title: title.into(),
            body: body.into(),
            level,
            created: Instant::now(),
            ttl,
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    /// Drop expired toasts; returns true if anything changed.
    pub fn expire(&mut self) -> bool {
        let before = self.toasts.len();
        self.toasts.retain(|t| t.created.elapsed() < t.ttl);
        before != self.toasts.len()
    }

    pub fn forget(&mut self, tab: TabId) {
        self.last_sent.remove(&tab);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(kind: NotifyKind, visible: bool) -> Request<'static> {
        Request {
            tab: 1,
            kind,
            visible,
            profile_notify: true,
            title: "t",
            body: "b",
        }
    }

    #[test]
    fn respects_toggles_and_visibility() {
        let cfg = NotificationConfig::default();
        let now = Instant::now();
        let all = Delivery {
            desktop: true,
            bell: true,
            toast: true,
        };
        assert_eq!(decide(&cfg, false, None, now, &req(NotifyKind::NeedsInput, false)), all);
        assert!(decide(&cfg, false, None, now, &req(NotifyKind::NeedsInput, true)).none());
        let mut c2 = cfg.clone();
        c2.on_needs_input = false;
        assert!(decide(&c2, false, None, now, &req(NotifyKind::NeedsInput, false)).none());
        c2.desktop = false;
        let d = decide(&c2, false, None, now, &req(NotifyKind::Finished, false));
        assert!(!d.desktop && d.toast && d.bell);
    }

    #[test]
    fn cooldown_and_dnd() {
        let cfg = NotificationConfig::default();
        let now = Instant::now();
        let recent = Some(now - Duration::from_secs(5));
        assert!(decide(&cfg, false, recent, now, &req(NotifyKind::Finished, false)).none());
        let old = Some(now - Duration::from_secs(60));
        assert!(!decide(&cfg, false, old, now, &req(NotifyKind::Finished, false)).none());
        assert!(decide(&cfg, true, None, now, &req(NotifyKind::Crashed, false)).none());
        // test notifications bypass rules
        assert!(!decide(&cfg, true, recent, now, &req(NotifyKind::Test, true)).none());
    }

    #[test]
    fn profile_opt_out() {
        let cfg = NotificationConfig::default();
        let mut r = req(NotifyKind::Finished, false);
        r.profile_notify = false;
        assert!(decide(&cfg, false, None, Instant::now(), &r).none());
    }
}
