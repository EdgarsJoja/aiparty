//! Heuristic agent status detection from output timing and screen content.

use std::time::{Duration, Instant};

use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatus {
    Starting,
    Working,
    Idle,
    NeedsInput,
    Exited(i32),
    /// Stopped on purpose (tab or workspace stop); starts again only when asked.
    Stopped,
}

/// Output within this window counts as "working".
pub const WORKING_WINDOW: Duration = Duration::from_millis(1500);
/// Output arriving this soon after a keystroke is treated as echo.
pub const ECHO_WINDOW: Duration = Duration::from_millis(400);
/// Screen must be quiet this long before prompt patterns are trusted.
pub const SETTLE: Duration = Duration::from_millis(300);
/// A program that prints nothing this long after starting counts as idle.
pub const SILENT_START: Duration = Duration::from_secs(2);

pub struct StatusInput<'a> {
    pub now: Instant,
    /// When the process was started.
    pub started: Instant,
    pub last_output: Option<Instant>,
    pub last_input: Option<Instant>,
    pub previous: AgentStatus,
    pub tail: &'a str,
    pub patterns: &'a [Regex],
    /// The screen still says what it did when the agent began to wait.
    pub same_prompt: bool,
}

/// What a screen says, line by line, whatever its animations do: agents blink
/// a bullet, or move a cursor, at the start of a line while they wait.
pub fn prompt_lines(screen: &str) -> impl Iterator<Item = &str> {
    let marks = |c: char| "●○⏺◐◓◑◒✢✳✶✻✽·❯›".contains(c) || ('\u{2800}'..='\u{28ff}').contains(&c);
    screen
        .lines()
        .map(move |l| {
            let l = l.trim();
            l.strip_prefix(marks).unwrap_or(l).trim_start()
        })
        .filter(|l| !l.is_empty())
}

/// Identifies what a screen says (see `prompt_lines`).
pub fn prompt_id(screen: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for l in prompt_lines(screen) {
        l.hash(&mut h);
    }
    h.finish()
}

pub fn detect(i: &StatusInput) -> AgentStatus {
    if matches!(i.previous, AgentStatus::Exited(_) | AgentStatus::Stopped) {
        return i.previous;
    }
    let Some(last_out) = i.last_output else {
        return if i.now.saturating_duration_since(i.started) >= SILENT_START {
            AgentStatus::Idle
        } else {
            AgentStatus::Starting
        };
    };
    let recent = i.now.saturating_duration_since(last_out) < WORKING_WINDOW;
    let is_echo = i
        .last_input
        .map(|inp| last_out >= inp && last_out.saturating_duration_since(inp) < ECHO_WINDOW)
        .unwrap_or(false);
    let settled = i.now.saturating_duration_since(last_out) >= SETTLE;
    // An animation next to a prompt is no sign of work.
    let waits_on = i.previous == AgentStatus::NeedsInput && i.same_prompt;
    if (settled || waits_on) && i.patterns.iter().any(|re| re.is_match(i.tail)) {
        return AgentStatus::NeedsInput;
    }
    if recent && !is_echo {
        return AgentStatus::Working;
    }
    if recent && i.previous == AgentStatus::Working {
        return AgentStatus::Working;
    }
    AgentStatus::Idle
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input<'a>(
        now: Instant,
        out: Option<Instant>,
        inp: Option<Instant>,
        prev: AgentStatus,
        tail: &'a str,
        pats: &'a [Regex],
    ) -> StatusInput<'a> {
        StatusInput {
            now,
            started: now - Duration::from_secs(1),
            last_output: out,
            last_input: inp,
            previous: prev,
            tail,
            patterns: pats,
            same_prompt: false,
        }
    }

    #[test]
    fn a_blinking_prompt_still_waits() {
        let blink = |mark: &str| format!("{mark} Bash(rm x)\n\n Do you want to?\n ❯ 1. Yes\n   2. No");
        assert_eq!(prompt_id(&blink("●")), prompt_id(&blink(" ")));
        assert_ne!(prompt_id(&blink("●")), prompt_id(&blink("●").replace("rm x", "rm y")));

        let now = Instant::now() + Duration::from_secs(10);
        let pats = [Regex::new("Do you want").unwrap()];
        let just_now = Some(now - Duration::from_millis(50));
        let blinked = StatusInput {
            same_prompt: true,
            ..input(now, just_now, None, AgentStatus::NeedsInput, "Do you want to?", &pats)
        };
        assert_eq!(detect(&blinked), AgentStatus::NeedsInput);
        let went_on = StatusInput {
            same_prompt: false,
            ..blinked
        };
        assert_eq!(detect(&went_on), AgentStatus::Working);
    }

    #[test]
    fn status_transitions() {
        let t0 = Instant::now();
        let now = t0 + Duration::from_secs(10);
        let pats = [Regex::new("Do you want").unwrap()];
        assert_eq!(
            detect(&input(now, None, None, AgentStatus::Starting, "", &pats)),
            AgentStatus::Starting
        );
        // A silent program becomes idle after a while.
        let silent = StatusInput {
            started: t0,
            ..input(now, None, None, AgentStatus::Starting, "", &pats)
        };
        assert_eq!(detect(&silent), AgentStatus::Idle);
        let recent = now - Duration::from_millis(200);
        assert_eq!(
            detect(&input(now, Some(recent), None, AgentStatus::Idle, "", &pats)),
            AgentStatus::Working
        );
        // echo of a keystroke does not count as working
        let typed = recent - Duration::from_millis(50);
        assert_eq!(
            detect(&input(now, Some(recent), Some(typed), AgentStatus::Idle, "", &pats)),
            AgentStatus::Idle
        );
        let old = now - Duration::from_secs(5);
        assert_eq!(
            detect(&input(now, Some(old), None, AgentStatus::Working, "", &pats)),
            AgentStatus::Idle
        );
        assert_eq!(
            detect(&input(
                now,
                Some(old),
                None,
                AgentStatus::Working,
                "Do you want to edit?",
                &pats
            )),
            AgentStatus::NeedsInput
        );
        assert_eq!(
            detect(&input(now, Some(old), None, AgentStatus::Exited(1), "", &pats)),
            AgentStatus::Exited(1)
        );
        assert_eq!(
            detect(&input(now, Some(recent), None, AgentStatus::Stopped, "", &pats)),
            AgentStatus::Stopped
        );
    }
}
