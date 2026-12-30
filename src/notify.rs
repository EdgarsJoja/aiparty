//! Notifications: decides whether/where to notify, with cooldown and DND.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::claude_sessions::Activity;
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
    /// The tab it is about: clicking it (or Alt+N) opens that tab.
    pub tab: Option<TabId>,
    /// How many times the same toast was raised while it was up.
    pub count: u32,
}

/// Toasts kept at once (the oldest beyond this are dropped; the screen shows
/// a few and counts the rest).
pub const TOAST_CAP: usize = 20;

pub const TOAST_TTL: Duration = Duration::from_secs(4);

/// How many entries the notification log keeps.
pub const LOG_CAP: usize = 300;

/// One line of the notification log.
#[derive(Debug, Clone)]
pub struct LogEntry {
    /// Unix seconds.
    pub at: u64,
    pub level: Level,
    pub title: String,
    pub body: String,
    /// How it was delivered, or why it was held back (e.g. "do not disturb").
    pub via: String,
}

/// The logo shown by desktop notifications. Built in, so it is there however
/// aiparty was installed.
const ICON: &[u8] = include_bytes!("../assets/aiparty.png");

/// Path of the logo on disk (notification services want a file), written on
/// first use.
fn icon_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        let dir = crate::config::state_dir()?;
        match write_icon(&dir) {
            Ok(p) => p.to_str().map(String::from),
            Err(e) => {
                tracing::warn!("cannot write the notification icon: {e}");
                None
            }
        }
    })
    .as_deref()
}

/// Put the logo in `dir`, unless it is already there and up to date.
fn write_icon(dir: &Path) -> std::io::Result<PathBuf> {
    let path = dir.join("icon.png");
    if std::fs::read(&path).is_ok_and(|old| old == ICON) {
        return Ok(path);
    }
    crate::config::write_atomic(&path, ICON)?;
    Ok(path)
}

fn show_desktop(title: &str, body: &str) {
    let mut n = notify_rust::Notification::new();
    n.appname("aiparty").summary(title).body(body);
    if let Some(icon) = icon_path() {
        // The picture. GNOME shows the app icon small and in grey, so the
        // colours are only in this one.
        n.image_path(icon);
        #[cfg(all(unix, not(target_os = "macos")))]
        n.icon(icon);
    }
    if let Err(e) = n.show() {
        tracing::warn!("desktop notification failed: {e}");
    }
}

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

/// An agent must be quiet this long before it counts as finished: many go on
/// by themselves after a pause.
pub const FINISH_SETTLE: Duration = Duration::from_secs(5);

/// Output for less than this may be just a redraw.
const REAL_WORK: Duration = Duration::from_secs(3);

/// An agent stopped working. The user isn't told before it is clear that it
/// needs them (see `verdict`); working again cancels it.
#[derive(Debug, Clone, Default)]
pub struct Stop {
    /// How long it has been quiet.
    pub quiet: Duration,
    /// How long it had worked.
    pub ran: Duration,
    /// Its screen shows a prompt.
    pub prompt: bool,
    /// It rang the bell.
    pub bell: bool,
    /// What the agent itself says.
    pub activity: Option<Activity>,
    /// A message is about to be typed in, so it will go on.
    pub queued: bool,
    /// Others go on with its work, or the user hears of the result another way.
    pub handed_on: bool,
    /// Same, but for a bell too: it handed its work over itself.
    pub handed_over: bool,
    /// The user was told something since they (or a message) last gave it something.
    pub told: bool,
    /// They were told of the very question it shows.
    pub same_question: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Not clear yet.
    Wait,
    /// Nothing the user has to know.
    Drop,
    /// Tell them: what happened, and how to say it after the tab's title.
    Tell(NotifyKind, &'static str),
}

impl Stop {
    pub fn verdict(&self, min_run: Duration) -> Verdict {
        const ASKS: Verdict = Verdict::Tell(NotifyKind::NeedsInput, "is waiting for input");
        let busy = self.activity == Some(Activity::Busy);
        let settled = self.quiet >= FINISH_SETTLE;
        if self.prompt {
            // A busy agent may only print text that looks like a prompt. One
            // that stays is told anyway: better once too often than never.
            return if busy && !settled { Verdict::Wait } else { ASKS };
        }
        if self.activity == Some(Activity::Waiting) {
            return if self.same_question { Verdict::Drop } else { ASKS };
        }
        if busy || self.queued || !settled {
            return Verdict::Wait;
        }
        if self.ran >= min_run && !self.handed_on && !self.handed_over {
            return Verdict::Tell(NotifyKind::Finished, "finished");
        }
        // Agents also ring to remind of what the user was told already.
        if self.bell && !self.handed_over && (!self.told || self.ran >= REAL_WORK) {
            return Verdict::Tell(NotifyKind::NeedsInput, "needs attention");
        }
        Verdict::Drop
    }
}

#[derive(Default)]
pub struct Notifier {
    pub dnd: bool,
    pub toasts: Vec<Toast>,
    last_sent: HashMap<TabId, Instant>,
    /// Escape sequences to write to the outer terminal after the next draw.
    pub pending_terminal: Vec<String>,
    /// Everything that was toasted or notified, oldest first.
    pub log: VecDeque<LogEntry>,
    /// Log entries added since the log was last opened.
    pub unread: usize,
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
        let last = self.last_sent.get(&r.tab).copied();
        let d = decide(cfg, self.dnd, last, now, &r);
        let level = match r.kind {
            NotifyKind::NeedsInput => Level::Warning,
            NotifyKind::Finished => Level::Success,
            NotifyKind::Crashed => Level::Error,
            NotifyKind::Test => Level::Info,
        };
        if d.none() {
            // Keep a record of what do-not-disturb held back.
            if self.dnd && !decide(cfg, false, last, now, &r).none() {
                self.record(r.title, r.body, level, "held back: do not disturb".into());
            }
            return d;
        }
        if r.kind != NotifyKind::Test {
            self.last_sent.insert(r.tab, now);
        }
        let via: Vec<&str> = [(d.toast, "toast"), (d.desktop, "desktop"), (d.bell, "terminal")]
            .into_iter()
            .filter_map(|(on, name)| on.then_some(name))
            .collect();
        self.record(r.title, r.body, level, via.join(", "));
        if d.toast {
            let tab = (r.kind != NotifyKind::Test && r.tab != 0).then_some(r.tab);
            self.push_toast(r.title, r.body, level, TOAST_TTL, tab);
        }
        if d.desktop {
            let (title, body) = (r.title.to_string(), r.body.to_string());
            std::thread::spawn(move || show_desktop(&title, &body));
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
        self.record(title, body, level, "toast".into());
        self.push_toast(title, body, level, ttl, None);
    }

    /// Show a toast. The same one again (same title, body and level) while it
    /// is up is counted ("×3") and moved to the top instead of shown twice.
    fn push_toast(&mut self, title: &str, body: &str, level: Level, ttl: Duration, tab: Option<TabId>) {
        let mut count = 1;
        if let Some(i) = self
            .toasts
            .iter()
            .position(|t| t.title == title && t.body == body && t.level == level)
        {
            count += self.toasts.remove(i).count;
        }
        self.toasts.push(Toast {
            title: title.into(),
            body: body.into(),
            level,
            created: Instant::now(),
            ttl,
            tab,
            count,
        });
        if self.toasts.len() > TOAST_CAP {
            self.toasts.remove(0);
        }
    }

    /// Take a toast off the screen (its log entry stays).
    pub fn dismiss(&mut self, index: usize) {
        if index < self.toasts.len() {
            self.toasts.remove(index);
        }
    }

    fn record(&mut self, title: &str, body: &str, level: Level, via: String) {
        self.log.push_back(LogEntry {
            at: crate::model::now_unix(),
            level,
            title: title.into(),
            body: body.into(),
            via,
        });
        if self.log.len() > LOG_CAP {
            self.log.pop_front();
        }
        self.unread = (self.unread + 1).min(LOG_CAP);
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
    fn only_a_stop_that_needs_the_user_is_told() {
        const MIN: Duration = Duration::from_secs(30);
        let finished = Verdict::Tell(NotifyKind::Finished, "finished");
        let asks = Verdict::Tell(NotifyKind::NeedsInput, "is waiting for input");
        let rang = Verdict::Tell(NotifyKind::NeedsInput, "needs attention");
        let long = Stop {
            quiet: FINISH_SETTLE,
            ran: MIN,
            ..Stop::default()
        };
        let short = Stop {
            ran: Duration::from_secs(2),
            ..long.clone()
        };
        let check = |s: Stop, want: Verdict| assert_eq!(s.verdict(MIN), want, "{s:?}");
        check(long.clone(), finished);
        check(short.clone(), Verdict::Drop);
        let with = |s: &Stop, f: fn(&mut Stop)| {
            let mut s = s.clone();
            f(&mut s);
            s
        };
        // It may go on: just quiet, sub-agents at work, or a message comes.
        check(with(&long, |s| s.quiet = Duration::from_secs(1)), Verdict::Wait);
        check(with(&long, |s| s.activity = Some(Activity::Busy)), Verdict::Wait);
        check(with(&long, |s| s.queued = true), Verdict::Wait);
        // Others go on.
        check(with(&long, |s| s.handed_on = true), Verdict::Drop);
        check(with(&long, |s| s.handed_over = true), Verdict::Drop);
        // Questions are told at once, whoever goes on.
        let asking = |s: &mut Stop| {
            s.quiet = Duration::ZERO;
            s.handed_over = true;
            s.activity = Some(Activity::Waiting);
        };
        check(with(&short, asking), asks);
        let mut again = with(&short, asking);
        again.told = true;
        check(again.clone(), asks); // another question
        again.same_question = true;
        check(again, Verdict::Drop);
        let prompt = Stop {
            prompt: true,
            ..Stop::default()
        };
        check(prompt.clone(), asks);
        let printed = with(&prompt, |s| s.activity = Some(Activity::Busy));
        check(printed.clone(), Verdict::Wait);
        check(with(&printed, |s| s.quiet = FINISH_SETTLE), asks);
        // A bell counts, unless it repeats what was told.
        let bell = with(&short, |s| s.bell = true);
        check(bell.clone(), rang);
        let repeat = with(&bell, |s| s.told = true);
        check(repeat.clone(), Verdict::Drop);
        check(with(&repeat, |s| s.ran = REAL_WORK), rang);
        check(with(&bell, |s| s.handed_over = true), Verdict::Drop);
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
    fn log_records_toasts_and_dnd() {
        let cfg = NotificationConfig {
            desktop: false,
            bell: false,
            ..NotificationConfig::default()
        };
        let mut n = Notifier::default();
        n.toast("hello", "world", Level::Info);
        assert_eq!(n.log.len(), 1);
        assert_eq!(n.unread, 1);
        n.notify(&cfg, req(NotifyKind::Finished, false));
        assert_eq!(n.log.len(), 2);
        assert_eq!(n.log[1].via, "toast");
        // Only one toast on screen per notification, not one per log entry.
        assert_eq!(n.toasts.len(), 2);
        assert_eq!(n.toasts[1].tab, Some(1));
        assert_eq!(n.toasts[0].tab, None);
        n.dnd = true;
        let mut r = req(NotifyKind::Crashed, false);
        r.tab = 2;
        assert!(n.notify(&cfg, r).none());
        assert_eq!(n.log.len(), 3);
        assert!(n.log[2].via.contains("do not disturb"));
        for _ in 0..LOG_CAP {
            n.toast("x", "y", Level::Info);
        }
        assert_eq!(n.log.len(), LOG_CAP);
    }

    #[test]
    fn repeated_toasts_are_counted() {
        let mut n = Notifier::default();
        n.toast("Copied", "3 lines", Level::Info);
        n.toast("Other", "x", Level::Info);
        n.toast("Copied", "3 lines", Level::Info);
        assert_eq!(n.toasts.len(), 2);
        // the repeat moved to the top (last) with its count
        assert_eq!((n.toasts[1].title.as_str(), n.toasts[1].count), ("Copied", 2));
        // different body: a toast of its own
        n.toast("Copied", "1 line", Level::Info);
        assert_eq!(n.toasts.len(), 3);
        for i in 0..30 {
            n.toast(&format!("t{i}"), "", Level::Info);
        }
        assert_eq!(n.toasts.len(), TOAST_CAP);
        n.dismiss(0);
        assert_eq!(n.toasts.len(), TOAST_CAP - 1);
    }

    #[test]
    fn icon_is_written_and_refreshed() {
        let dir = std::env::temp_dir().join(format!("aiparty-icon-{}", std::process::id()));
        let path = write_icon(&dir).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), ICON);
        std::fs::write(&path, "old").unwrap();
        write_icon(&dir).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), ICON);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_opt_out() {
        let cfg = NotificationConfig::default();
        let mut r = req(NotifyKind::Finished, false);
        r.profile_notify = false;
        assert!(decide(&cfg, false, None, Instant::now(), &r).none());
    }
}
