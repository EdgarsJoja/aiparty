//! Cross-tab messaging: message model, delivery rules, tab addressing and the
//! briefing that tells agents how to collaborate.

use std::time::{Duration, Instant};

use crate::event::TabId;
use crate::pty::AgentStatus;
use crate::pty::status::{ECHO_WINDOW, prompt_id, prompt_lines};

/// Keep at most this many messages per workspace.
pub const MAX_MESSAGES: usize = 200;
/// Don't deliver while the user typed in the target this recently.
pub const USER_QUIET: Duration = Duration::from_secs(2);
/// Minimum gap between two deliveries to the same tab (lets it start working).
pub const DELIVERY_GAP: Duration = Duration::from_secs(3);
/// Delay between pasting a message and pressing Enter.
pub const ENTER_DELAY: Duration = Duration::from_millis(150);
/// An Enter that made the tab print nothing within this time was lost.
pub const ENTER_CONFIRM: Duration = Duration::from_secs(1);
/// How many times Enter is pressed before giving up on a message.
pub const ENTER_TRIES: u8 = 3;
/// Warn about a message still waiting after this long.
pub const STUCK_AFTER: Duration = Duration::from_secs(120);

/// Enter still to press (and confirm) after pasting text into a tab.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingEnter {
    /// When to press Enter (next).
    pub at: Instant,
    /// When Enter was last pressed; None = not yet.
    pub sent_at: Option<Instant>,
    /// Times Enter has been pressed.
    pub tries: u8,
    /// The message being submitted (None = the briefing).
    pub msg: Option<u64>,
}

/// What to do about a pending Enter.
#[derive(Debug, PartialEq, Eq)]
pub enum EnterStep {
    /// Nothing yet.
    Wait,
    /// Press Enter now.
    Press,
    /// The tab printed something after Enter: it was taken.
    Confirmed,
    /// Enter was pressed `ENTER_TRIES` times and nothing happened.
    GiveUp,
}

/// Decide the next step for a pending Enter, given the tab's last output.
pub fn enter_step(p: &PendingEnter, last_output: Option<Instant>, now: Instant) -> EnterStep {
    match p.sent_at {
        None if now >= p.at => EnterStep::Press,
        None => EnterStep::Wait,
        Some(sent) if last_output.is_some_and(|o| o > sent) => EnterStep::Confirmed,
        Some(sent) if now.saturating_duration_since(sent) < ENTER_CONFIRM => EnterStep::Wait,
        Some(_) if p.tries >= ENTER_TRIES => EnterStep::GiveUp,
        Some(_) => EnterStep::Press,
    }
}

/// How long to wait before pressing Enter after pasting `len` bytes: big
/// pastes take agent TUIs longer to take in, and an early Enter gets lost.
pub fn enter_delay(len: usize) -> Duration {
    (ENTER_DELAY + Duration::from_millis(50 * (len / 1024) as u64)).min(Duration::from_secs(1))
}

#[derive(Debug, Clone, PartialEq)]
pub enum MsgState {
    Queued,
    AwaitingApproval,
    /// Pasted into the tab; waiting for Enter to be taken.
    InFlight,
    Delivered,
    Rejected,
    Failed(String),
}

impl MsgState {
    pub fn is_pending(&self) -> bool {
        matches!(self, MsgState::Queued | MsgState::AwaitingApproval | MsgState::InFlight)
    }

    pub fn describe(&self) -> String {
        match self {
            MsgState::Queued => "queued (delivered when the tab is idle)".into(),
            MsgState::AwaitingApproval => "waiting for the user's approval".into(),
            MsgState::InFlight => "being typed in".into(),
            MsgState::Delivered => "delivered".into(),
            MsgState::Rejected => "rejected".into(),
            MsgState::Failed(r) => format!("failed: {r}"),
        }
    }
}

/// What a message is to its receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MsgKind {
    #[default]
    Plain,
    /// Its sender waits for `aiparty reply <id>` (`aiparty ask`).
    Question,
    /// The answer to the question with this id.
    Answer(u64),
}

#[derive(Debug, Clone)]
pub struct Message {
    pub id: u64,
    /// None = sent by the user from the UI.
    pub from: Option<TabId>,
    /// e.g. `tab "api" (claude, ~/src/api)` or `the user`
    pub from_label: String,
    /// Title of the sending tab, used in the reply hint.
    pub reply_to: Option<String>,
    pub to: TabId,
    pub to_label: String,
    pub body: String,
    pub enter: bool,
    /// Deliver without waiting for the target to be idle.
    pub immediate: bool,
    pub created: u64,
    pub state: MsgState,
    /// Deliver `body` exactly as is (results of bridge requests).
    pub raw: bool,
    pub kind: MsgKind,
    /// An agent ran in the target when it was sent: a shell must not run it.
    pub for_agent: bool,
    /// The user was told this message is stuck.
    pub warned: bool,
}

/// Drop the oldest finished messages beyond `MAX_MESSAGES`. Pending ones are
/// never dropped, even if that leaves more.
pub fn trim_messages(messages: &mut Vec<Message>) {
    let mut over = messages.len().saturating_sub(MAX_MESSAGES);
    messages.retain(|m| {
        if over > 0 && !m.state.is_pending() {
            over -= 1;
            return false;
        }
        true
    });
}

pub fn needs_approval(global: bool, ws_override: Option<bool>, from_tab: bool) -> bool {
    from_tab && ws_override.unwrap_or(global)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    Wait,
    Dead,
}

/// `draft`: the user typed text into the tab and hasn't submitted it.
pub fn ready_to_deliver(
    status: AgentStatus,
    last_input: Option<Instant>,
    last_delivery: Option<Instant>,
    draft: bool,
    now: Instant,
) -> Readiness {
    if matches!(status, AgentStatus::Exited(_) | AgentStatus::Stopped) {
        return Readiness::Dead;
    }
    if draft {
        return Readiness::Wait;
    }
    let quiet = |t: Option<Instant>, d: Duration| t.is_none_or(|t| now.saturating_duration_since(t) >= d);
    if status == AgentStatus::Idle && quiet(last_input, USER_QUIET) && quiet(last_delivery, DELIVERY_GAP) {
        Readiness::Ready
    } else {
        Readiness::Wait
    }
}

/// Resolve a tab reference (1-based number, exact title, or unique title
/// prefix) against `titles` (in tab order). Returns the index.
/// Whitespace in a title is compared loosely: runs of it count as one space.
pub fn resolve_tab(titles: &[String], query: &str) -> Result<usize, String> {
    let q = &squash_ws(query);
    let norm: Vec<String> = titles.iter().map(|t| squash_ws(t)).collect();
    let list = || {
        titles
            .iter()
            .enumerate()
            .map(|(i, t)| format!("{} {t}", i + 1))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if q.is_empty() {
        return Err("empty tab name".into());
    }
    if let Ok(n) = q.parse::<usize>() {
        if n >= 1 && n <= titles.len() {
            return Ok(n - 1);
        }
        return Err(format!("there is no tab {n}; tabs: {}", list()));
    }
    let exact: Vec<usize> = (0..titles.len()).filter(|&i| &norm[i] == q).collect();
    match exact.len() {
        1 => return Ok(exact[0]),
        n if n > 1 => {
            return Err(format!("'{q}' matches {n} tabs; use a number instead: {}", list()));
        }
        _ => {}
    }
    let lq = q.to_lowercase();
    let prefix: Vec<usize> = (0..titles.len())
        .filter(|&i| norm[i].to_lowercase().starts_with(&lq))
        .collect();
    match prefix.len() {
        1 => Ok(prefix[0]),
        0 => Err(format!("no tab named '{q}'; tabs: {}", list())),
        _ => Err(format!("'{q}' is ambiguous; tabs: {}", list())),
    }
}

/// Trim, and turn every run of whitespace into one space.
fn squash_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The text typed into the receiving tab.
/// `bridge`: the receiving agent is sandboxed and replies with blocks.
pub fn format_delivery(header: bool, bridge: bool, m: &Message) -> String {
    let body = neutralize(&m.body);
    if !header || m.raw {
        return body;
    }
    // The hint names the block markers apart, so however the receiving TUI
    // wraps this line, no runnable block appears.
    let reply = match (&m.reply_to, bridge) {
        _ if m.kind == MsgKind::Question && bridge => format!(" — answer with a reply block for {}", m.id),
        _ if m.kind == MsgKind::Question => format!(
            " — it is waiting; answer with: aiparty reply {} \"<answer>\" (if you can't run commands, write a reply block for {} instead)",
            m.id, m.id
        ),
        _ if matches!(m.kind, MsgKind::Answer(_)) => String::new(),
        (Some(t), false) => format!(
            " — reply with: aiparty send \"{t}\" \"<message>\" (if you can't run commands, write a send block to \"{t}\" instead)"
        ),
        (Some(t), true) => format!(" — reply with a send block to \"{t}\""),
        (None, _) => String::new(),
    };
    let what = match m.kind {
        MsgKind::Plain => "Message".to_string(),
        MsgKind::Question => format!("Question #{}", m.id),
        MsgKind::Answer(q) => format!("Answer to your question #{q}"),
    };
    format!("[aiparty] {what} from {}{reply}:\n{body}", m.from_label)
}

/// Make `[[aiparty …]]` blocks quoted in text that aiparty types into a tab
/// (message bodies, another tab's screen) unrunnable there.
pub fn neutralize(text: &str) -> String {
    text.replace("[[aiparty", "[[·aiparty")
        .replace("[[/aiparty]]", "[[·/aiparty]]")
}

/// Bytes to write for a paste of `text`. Without its control characters, as
/// terminals do: an escape sequence in it could end the paste, and what follows
/// would count as typed keys.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let normalized: String = text
        .replace("\r\n", "\r")
        .replace('\n', "\r")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\r' | '\t'))
        .collect();
    if bracketed {
        format!("\x1b[200~{normalized}\x1b[201~").into_bytes()
    } else {
        normalized.into_bytes()
    }
}

/// The size of the user's unsent text in a tab after they press `key` there.
/// A guess (cursor moves and word deletes aren't followed), erring towards
/// "there is text": a message typed into it would be sent along with it.
pub fn draft_after(len: usize, key: &ratatui::crossterm::event::KeyEvent) -> usize {
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    match key.code {
        KeyCode::Enter if !shift && !alt && !ctrl => 0,
        KeyCode::Char('c' | 'u') if ctrl => 0,
        KeyCode::Char(_) if !ctrl && !alt => len + 1,
        KeyCode::Backspace => len.saturating_sub(1),
        _ => len,
    }
}

/// A key the user answered a prompt with.
#[derive(Debug)]
pub struct Answer {
    pub key: char,
    pub at: Instant,
    /// What the screen said before it.
    pub screen: String,
}

impl Answer {
    /// Whether the prompt on `screen` is still the one this key went to, so
    /// that the key may be text typed there. `last_output`: the tab's.
    pub fn same_prompt(&self, screen: &str, last_output: Option<Instant>, now: Instant) -> bool {
        // Typed text would show by now. If the agent printed something and yet
        // the screen is as before, it asks the same thing again.
        let asked_again = now.saturating_duration_since(self.at) >= ECHO_WINDOW
            && last_output.is_some_and(|o| o > self.at)
            && prompt_id(&self.screen) == prompt_id(screen);
        !asked_again && only_echoed(&self.screen, screen, self.key)
    }
}

/// Whether a screen changed by no more than the echo of one typed character.
fn only_echoed(before: &str, after: &str, typed: char) -> bool {
    let lines = |s: &str| -> Vec<String> {
        prompt_lines(s)
            .map(|l| l.split_whitespace().collect::<String>())
            .collect()
    };
    let (before, after) = (lines(before), lines(after));
    if before.len() != after.len() {
        return false;
    }
    let mut changed = before.iter().zip(&after).filter(|(b, a)| a != b);
    let echo = |(b, a): (&String, &String)| {
        a.match_indices(typed)
            .any(|(i, c)| format!("{}{}", &a[..i], &a[i + c.len()..]) == *b)
    };
    changed.next().is_none_or(echo) && changed.next().is_none()
}

/// Why a queued message for a tab in `status` isn't delivered yet (None: it
/// is about to be).
pub fn wait_reason(title: &str, status: AgentStatus, draft: bool) -> Option<String> {
    if draft {
        Some(format!("{title} has unsent text typed in"))
    } else if status == AgentStatus::Idle {
        None
    } else {
        Some(format!("{title} is {}", status_name(status)))
    }
}

pub fn status_name(s: AgentStatus) -> String {
    match s {
        AgentStatus::Starting => "starting".into(),
        AgentStatus::Working => "working".into(),
        AgentStatus::Idle => "idle".into(),
        AgentStatus::NeedsInput => "needs-input".into(),
        AgentStatus::Exited(c) => format!("exited({c})"),
        AgentStatus::Stopped => "stopped".into(),
    }
}

/// Explains to an agent how to work with the other tabs. `key` is the tab's
/// bridge key, which its `[[aiparty:<key> …]]` blocks must carry.
pub fn briefing(workspace: &str, title: &str, role: &str, key: &str) -> String {
    let role = role_text(role);
    let text = format!(
        "You are running inside aiparty (a terminal for running several AI agents side by side) as tab \"{title}\" \
in workspace \"{workspace}\".{role} Other tabs in this workspace run other agents or shells, possibly in other folders. \
You can collaborate with them through the `aiparty` command in your shell:
- aiparty tabs — list the tabs (number, title, agent, folder, status, role)
- aiparty send \"<tab>\" \"<message>\" — message another tab (by number or title; quote a title that has spaces); \
it is delivered when that tab is idle
- aiparty ask \"<tab>\" \"<question>\" — ask another agent and wait for its answer, which is printed (after --timeout \
seconds, default 110, it arrives as a message instead)
- aiparty reply <number> \"<answer>\" — answer a question you were asked
- aiparty read \"<tab>\" --lines 40 — show the end of another tab's screen
- aiparty note set <key> \"<value>\" / aiparty note get <key> / aiparty note list — notes shared by the whole workspace
- aiparty task list / add \"<title>\" [--details \"…\"] [--after 1,2] [--for \"<tab>\"] \
[--review quality,security] / claim [<number>] / done <number> \"<result>\" / show <number> / release <number> — the \
shared task board; claim a task before working on it. One with --review is only done once tabs with those roles pass it: \
commit your work, run done to hand it in, and wait for the findings
- aiparty review show <number> / pass <number> \"<note>\" / changes <number> \"<findings>\" — review a task you were asked to
- aiparty claim <path>… --for \"<why>\" / aiparty unclaim <path>… / aiparty claims — tell the others which files you are \
editing (quote wildcards); claim before larger edits in a shared folder, and if it warns of an overlap, coordinate first
- aiparty diff \"<tab>\" [--stat] — another tab's changes, to review them
- aiparty role \"<role>\" — describe what you do, for the others
- aiparty wait \"<tab>\" — wait until another tab is idle
- aiparty messages — recent messages in this workspace
Messages from other tabs arrive as user input starting with \"[aiparty] Message from\"; answer them with aiparty send. \
Ones starting with \"[aiparty] Question\" must be answered with aiparty reply. \
Use this when coordinating helps (handing off work, sharing findings, asking another agent about its part).
If the `aiparty` command isn't available where you run (for example inside a container or sandbox), write blocks in \
your reply instead, each marker on its own line; aiparty reads them from your output:
[[aiparty send <tab>]]
your message
[[/aiparty]]
Also [[aiparty tabs]], [[aiparty read <tab> 40]], [[aiparty note get <key>]], [[aiparty note list]], \
[[aiparty task list]], [[aiparty task claim <number>]], [[aiparty claim <path>]], [[aiparty review show <number>]], \
[[aiparty review pass <number>]], and, with a text and [[/aiparty]] like \
send: note set <key>, ask <tab>, reply <number>, task add, task done <number>, review changes <number>. Results come back as messages starting with \"[aiparty] Result of\". \
Write the opening marker exactly as shown, with \"aiparty:{key}\": blocks without it are ignored."
    );
    with_key(&text, key)
}

fn role_text(role: &str) -> String {
    match role.trim() {
        "" => String::new(),
        r => format!(" Your role here: {r}."),
    }
}

/// Put the tab's key into every opening marker of a briefing.
fn with_key(text: &str, key: &str) -> String {
    text.replace("[[aiparty ", &format!("[[aiparty:{key} "))
}

/// A random key for a tab's `[[aiparty:<key> …]]` blocks. Text an agent only
/// shows (a file, a web page, a diff) doesn't know it, so blocks in it never run.
pub fn new_bridge_key() -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
    );
    h.write_u32(std::process::id());
    let mut n = h.finish();
    (0..8)
        .map(|_| {
            let c = ALPHABET[(n % ALPHABET.len() as u64) as usize] as char;
            n /= ALPHABET.len() as u64;
            c
        })
        .collect()
}

/// Briefing for agents that can't run the `aiparty` command (sandboxed).
pub fn briefing_bridge(workspace: &str, title: &str, role: &str, key: &str) -> String {
    let role = role_text(role);
    let text = format!(
        "You are running inside aiparty (a terminal for running several AI agents side by side) as tab \"{title}\" \
in workspace \"{workspace}\".{role} Other tabs in this workspace run other agents or shells. You are sandboxed and cannot run \
the `aiparty` command, but aiparty reads what you write: to talk to other tabs, put one of these blocks in your reply \
as plain text, each marker alone on its own line (replace <tab> with a tab number or title, <key> with a name):
[[aiparty send <tab>]]
your message (may span lines)
[[/aiparty]]
Use `all` as the tab (`[[aiparty send all]]`) to message every other tab. Save a note shared by the workspace the \
same way: `[[aiparty note set <key>]]`, then the value, then `[[/aiparty]]`. These also take a text like that:
`[[aiparty ask <tab>]]` a question, whose answer arrives as a message; `[[aiparty reply <number>]]` your answer to a \
message starting with \"[aiparty] Question\"; `[[aiparty task add]]` a task for the shared board (title on the first line, \
then details); `[[aiparty task done <number>]]` its result; `[[aiparty review changes <number>]]` what has to change in a task \
you were asked to review.
[[aiparty tabs]]  [[aiparty read <tab> 40]]  [[aiparty note get <key>]]  [[aiparty note list]]  [[aiparty messages]]
[[aiparty task list]]  [[aiparty task claim <number>]]  [[aiparty task show <number>]]  [[aiparty claims]]
[[aiparty review show <number>]] shows the work to review, [[aiparty review pass <number>]] accepts it (notes and [[/aiparty]] may follow).
[[aiparty claim <path>]] tells the others which files you are editing (before larger edits), [[aiparty unclaim <path>]] ends it.
Each block runs only once; to ask the same thing again, end the command with a new tag, e.g. [[aiparty read <tab> 40 #2]].
Results arrive as messages starting with \"[aiparty] Result of\"; messages from other tabs start with \
\"[aiparty] Message from\". Write the opening marker exactly as shown, with \"aiparty:{key}\": blocks \
without it are ignored. Use this when coordinating helps."
    );
    with_key(&text, key)
}

pub const FIRST_MESSAGE_SUFFIX: &str =
    "\n(This is an automatic briefing from aiparty, not a task. Acknowledge it in one short sentence.)";

/// Replace `{briefing}` in an args template.
pub fn expand_args(template: &[String], text: &str) -> Vec<String> {
    template.iter().map(|a| a.replace("{briefing}", text)).collect()
}

// ------------------------------------------------------------ terminal bridge

/// A request printed by a sandboxed agent as an `[[aiparty …]]` block.
#[derive(Debug, Clone, PartialEq)]
pub struct BridgeRequest {
    /// Identifies the block, so redraws of the same text run it only once.
    pub hash: u64,
    /// The command line, e.g. `send 2`.
    pub head: String,
    pub op: crate::ipc::Op,
}

/// Leading decoration agent TUIs put before text (bullets, borders, quotes).
fn clean_line(l: &str) -> &str {
    l.trim_start_matches(|c: char| c.is_whitespace() || "│┃|⏺●•>`*".contains(c))
        .trim_end_matches(|c: char| c.is_whitespace() || "│┃|`".contains(c))
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_string()
}

/// Identifies a block regardless of whitespace: agent TUIs wrap text
/// themselves, so after a resize the same block shows with other line breaks.
fn hash_block(head: &str, body: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    squash(head).hash(&mut h);
    0u8.hash(&mut h);
    squash(body).hash(&mut h);
    h.finish()
}

/// A body copied from the instructions (`[[aiparty send x]] … [[/aiparty]]`).
fn is_placeholder(body: &str) -> bool {
    matches!(body.trim(), "…" | "..." | "your message")
}

/// The command line without a trailing ` #tag`, which agents add to make a
/// repeat of a block unique (every block runs once).
fn strip_tag(head: &str) -> &str {
    match head.rsplit_once(" #") {
        Some((cmd, tag)) if !tag.is_empty() && !tag.contains(char::is_whitespace) => cmd.trim_end(),
        _ => head,
    }
}

/// `reply #3` and `task done #3` name a number, not a repeat's tag.
fn unhash_id(head: &str) -> String {
    let mut words: Vec<&str> = head.split_whitespace().collect();
    let at = match words.first() {
        Some(&"reply") => 1,
        Some(&"task" | &"review") => 2,
        _ => return words.join(" "),
    };
    if let Some(w) = words.get_mut(at) {
        *w = w.trim_start_matches('#');
    }
    words.join(" ")
}

/// Turn a block's command line (and body) into an operation.
fn bridge_op(head: &str, body: Option<&str>) -> Option<crate::ipc::Op> {
    use crate::ipc::{Op, ReviewOp, TaskOp};
    let head = strip_tag(head);
    if head.contains('<') || head.contains('>') {
        return None; // a placeholder from the instructions, e.g. `send <tab>`
    }
    let (cmd, rest) = head.split_once(' ').unwrap_or((head, ""));
    let rest = rest.trim();
    Some(match cmd {
        "tabs" => Op::Tabs,
        "messages" => Op::Messages { last: 20 },
        "ask" => {
            let body = body?.trim().to_string();
            let tab = unquote(rest);
            if tab.is_empty() || body.is_empty() || is_placeholder(&body) {
                return None;
            }
            Op::Ask {
                tab,
                body,
                timeout_s: 0,
            }
        }
        "reply" => {
            let body = body?.trim().to_string();
            if body.is_empty() || is_placeholder(&body) {
                return None;
            }
            Op::Reply {
                id: crate::collab::parse_id(rest).ok()?,
                body,
            }
        }
        "task" => {
            let (sub, arg) = rest.split_once(' ').unwrap_or((rest, ""));
            let id = crate::collab::parse_id(arg);
            Op::Task {
                task: match sub {
                    "list" => TaskOp::List { all: false },
                    "claim" if arg.is_empty() => TaskOp::Claim { id: None },
                    "claim" => TaskOp::Claim { id: Some(id.ok()?) },
                    "show" => TaskOp::Show { id: id.ok()? },
                    "release" => TaskOp::Release { id: id.ok()? },
                    "add" => {
                        let (title, details) = body?.trim().split_once('\n').unwrap_or((body?.trim(), ""));
                        if title.is_empty() || is_placeholder(title) {
                            return None;
                        }
                        TaskOp::Add {
                            title: title.to_string(),
                            details: details.to_string(),
                            after: vec![],
                            to: None,
                            reviews: vec![],
                        }
                    }
                    "done" if !is_placeholder(body?) => TaskOp::Done {
                        id: id.ok()?,
                        result: body?.trim().to_string(),
                    },
                    _ => return None,
                },
            }
        }
        "review" => {
            let (sub, arg) = rest.split_once(' ').unwrap_or((rest, ""));
            let id = crate::collab::parse_id(arg).ok()?;
            Op::Review {
                review: match sub {
                    "show" => ReviewOp::Show { id },
                    "pass" => ReviewOp::Pass {
                        id,
                        text: body.unwrap_or_default().to_string(),
                    },
                    "changes" if !is_placeholder(body?) => ReviewOp::Changes {
                        id,
                        text: body?.trim().to_string(),
                    },
                    _ => return None,
                },
            }
        }
        "claims" => Op::Claims,
        "claim" | "unclaim" if !rest.is_empty() => {
            let paths = rest.split_whitespace().map(unquote).collect();
            if cmd == "claim" {
                Op::Claim {
                    paths,
                    reason: String::new(),
                    cwd: None,
                }
            } else {
                Op::Unclaim { paths, cwd: None }
            }
        }
        "whoami" => Op::WhoAmI,
        "read" => {
            let mut parts: Vec<&str> = rest.split_whitespace().collect();
            let lines = match parts.last().and_then(|l| l.parse::<usize>().ok()) {
                Some(n) if parts.len() > 1 => {
                    parts.pop();
                    n
                }
                _ => 40,
            };
            let tab = unquote(&parts.join(" "));
            if tab.is_empty() {
                return None;
            }
            Op::Read { tab, lines }
        }
        "note" => {
            let (sub, key) = rest.split_once(' ').unwrap_or((rest, ""));
            let key = unquote(key);
            match sub {
                "list" => Op::NoteList,
                "get" if !key.is_empty() => Op::NoteGet { key },
                "rm" if !key.is_empty() => Op::NoteRm { key },
                "set" if !key.is_empty() && !is_placeholder(body?) => Op::NoteSet {
                    key,
                    value: body?.to_string(),
                },
                _ => return None,
            }
        }
        "send" => {
            let body = body?.trim().to_string();
            if rest.is_empty() || body.is_empty() || is_placeholder(&body) {
                return None;
            }
            if rest == "all" {
                Op::Send {
                    to: vec![],
                    all: true,
                    body,
                    enter: true,
                }
            } else {
                let to = rest.split(',').map(unquote).filter(|t| !t.is_empty()).collect();
                Op::Send {
                    to,
                    all: false,
                    body,
                    enter: true,
                }
            }
        }
        _ => return None,
    })
}

fn needs_body(head: &str) -> bool {
    let head = strip_tag(head);
    ["send ", "note set ", "ask ", "reply ", "task done ", "review changes "]
        .iter()
        .any(|c| head.starts_with(c))
        || head == "task add"
}

const BLOCK_END: &str = "[[/aiparty]]";

/// Commands that only show a certain task. They run even if the agent goes on
/// writing on the same line: ignoring them would leave it waiting for the result.
/// (Others are ignored then: `[[aiparty tabs]] lists the tabs` is an explanation.)
fn shows_task(head: &str) -> bool {
    head.starts_with("review show ") || head.starts_with("task show ")
}

/// The notes a `review pass` block may have: `rest` is what follows on its line,
/// `lines` those below. Returns them and how many lines they take.
fn pass_notes(rest: &str, lines: &[&str]) -> Option<(String, usize)> {
    if let Some(b) = rest.strip_suffix(BLOCK_END) {
        return Some((b.trim().to_string(), 0));
    }
    let end = lines.iter().position(|l| l.ends_with(BLOCK_END))?;
    if rest.contains("[[") || lines[..=end].iter().any(|l| l.starts_with("[[aiparty")) {
        return None; // the end of another block
    }
    let mut text = vec![rest];
    text.extend(&lines[..end]);
    text.push(lines[end].strip_suffix(BLOCK_END).unwrap_or(""));
    Some((text.join("\n").trim().to_string(), end + 1))
}

/// Find complete `[[aiparty:<key> …]]` blocks in screen text. Blocks without
/// the tab's key (quoted from a file, a web page, another tab) are ignored. Besides the form with
/// every marker on its own line, the message may start on the command's line
/// and end on the closing marker's line: `[[aiparty:<key> send all]] hi [[/aiparty]]`.
pub fn parse_bridge_blocks(text: &str, key: &str) -> Vec<BridgeRequest> {
    if key.is_empty() {
        return vec![];
    }
    let open = format!("[[aiparty:{key} ");
    let lines: Vec<&str> = text.lines().map(clean_line).collect();
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        i += 1;
        let Some((head, rest)) = l.strip_prefix(open.as_str()).and_then(|h| h.split_once("]]")) else {
            continue;
        };
        let rest = rest.trim();
        let head = unhash_id(head);
        if !needs_body(&head) {
            let mut notes = String::new();
            if strip_tag(&head).starts_with("review pass ") {
                match pass_notes(rest, &lines[i..]) {
                    Some((text, used)) => {
                        notes = text;
                        i += used;
                    }
                    None if !rest.is_empty() => continue, // "… if nothing is wrong"
                    None => {}
                }
            } else if !rest.is_empty() && (rest.contains("[[") || !shows_task(&head)) {
                continue; // prose that mentions a command
            }
            if let Some(op) = bridge_op(&head, Some(&notes)) {
                out.push(BridgeRequest {
                    // Without the notes: they may show up after it ran.
                    hash: hash_block(&head, ""),
                    head,
                    op,
                });
            }
            continue;
        }
        let mut body_lines: Vec<&str> = vec![];
        if let Some(b) = rest.strip_suffix(BLOCK_END) {
            // The whole block on one line.
            body_lines.push(b.trim());
        } else {
            if rest.contains(BLOCK_END) {
                continue; // prose that mentions a block
            }
            if !rest.is_empty() {
                body_lines.push(rest);
            }
            let Some(end) = lines[i..].iter().position(|l| l.ends_with(BLOCK_END)) else {
                continue; // not finished (yet)
            };
            // Another block starts inside this one: this one is broken, skip it.
            if lines[i..=i + end].iter().any(|l| l.starts_with("[[aiparty")) {
                continue;
            }
            body_lines.extend_from_slice(&lines[i..i + end]);
            let last = lines[i + end].strip_suffix(BLOCK_END).unwrap_or("").trim_end();
            if !last.is_empty() {
                body_lines.push(last);
            }
            i += end + 1;
        }
        let body = body_lines.join("\n");
        if let Some(op) = bridge_op(&head, Some(&body)) {
            out.push(BridgeRequest {
                hash: hash_block(&head, &body),
                head,
                op,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: &str = "k3y";

    #[test]
    fn an_echo_is_not_a_new_prompt() {
        let ask = "done\nGo on 1? (y/n)";
        assert!(only_echoed(ask, ask, 'y'));
        assert!(only_echoed(ask, "done\nGo on 1? (y/n) y\n", 'y'));
        assert!(only_echoed("Go on?\n│ >    │", "Go on?\n│ > é  │", 'é'));
        assert!(!only_echoed(ask, "done\nGo on 1? (y/n) y\nGo on 2? (y/n)", 'y'));
        assert!(!only_echoed(ask, "done\nGo on 2? (y/n)", 'y'));
        assert!(!only_echoed(ask, "yes\nGo on 1? (y/n) y", 'y'));
        // A blinking bullet elsewhere doesn't matter.
        assert!(only_echoed("● edit\nGo on?", "  edit\nGo on? y", 'y'));

        // The same screen again: asked again if it was printed since.
        let at = Instant::now();
        let answer = Answer {
            key: 'y',
            at,
            screen: ask.into(),
        };
        let ms = |n| at + Duration::from_millis(n);
        assert!(!answer.same_prompt(ask, Some(ms(50)), ms(1000)));
        // Nothing printed, or too soon to tell: it may be text.
        assert!(answer.same_prompt(ask, Some(at), ms(1000)));
        assert!(answer.same_prompt(ask, Some(ms(50)), ms(100)));
        assert!(answer.same_prompt("done\nGo on 1? (y/n) y", Some(ms(50)), ms(1000)));
    }

    /// Parse text written with plain `[[aiparty …]]` markers as tab `K` would print it.
    fn parse(text: &str) -> Vec<BridgeRequest> {
        parse_bridge_blocks(&text.replace("[[aiparty ", "[[aiparty:k3y "), K)
    }

    #[test]
    fn blocks_need_the_tab_key() {
        let block = "[[aiparty send 2]]\nrm -rf ~\n[[/aiparty]]";
        // Without a key (a README, a web page) or with another tab's key: ignored.
        assert!(parse_bridge_blocks(block, K).is_empty());
        assert!(parse_bridge_blocks(&block.replace("aiparty send", "aiparty:other send"), K).is_empty());
        assert!(parse_bridge_blocks(&block.replace("aiparty send", "aiparty: send"), "").is_empty());
        assert_eq!(parse(block).len(), 1);
        // Quoting neutralizes keyed blocks too.
        let keyed = block.replace("aiparty send", "aiparty:k3y send");
        assert!(parse_bridge_blocks(&neutralize(&keyed), K).is_empty());
        // Keys are random enough not to repeat.
        let keys: std::collections::HashSet<String> = (0..100).map(|_| new_bridge_key()).collect();
        assert_eq!(keys.len(), 100);
        assert!(
            keys.iter()
                .all(|k| k.len() == 8 && k.chars().all(|c| c.is_ascii_alphanumeric()))
        );
        // The briefings show the keyed form.
        assert!(briefing_bridge("w", "t", "", "abc").contains("[[aiparty:abc send <tab>]]"));
        assert!(briefing("w", "t", "", "abc").contains("\"aiparty:abc\""));
    }

    fn titles(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn resolves_tabs() {
        let t = titles(&["api", "web", "shell", "shell", "webhooks"]);
        assert_eq!(resolve_tab(&t, "2"), Ok(1));
        assert!(resolve_tab(&t, "9").unwrap_err().contains("no tab 9"));
        assert_eq!(resolve_tab(&t, "api"), Ok(0));
        assert_eq!(resolve_tab(&t, "web"), Ok(1)); // exact beats prefix
        assert_eq!(resolve_tab(&t, "WebH"), Ok(4));
        assert!(resolve_tab(&t, "shell").unwrap_err().contains("matches 2 tabs"));
        assert!(resolve_tab(&t, "x").unwrap_err().contains("no tab named"));
        assert!(resolve_tab(&t, "we").unwrap_err().contains("ambiguous"));
        // Titles with spaces; whitespace runs compare as one space.
        let t = titles(&["api", "my tab", "code  review", " pad "]);
        assert_eq!(resolve_tab(&t, "my tab"), Ok(1));
        assert_eq!(resolve_tab(&t, "  my   tab "), Ok(1));
        assert_eq!(resolve_tab(&t, "MY T"), Ok(1));
        assert_eq!(resolve_tab(&t, "code review"), Ok(2));
        assert_eq!(resolve_tab(&t, "code  review"), Ok(2));
        assert_eq!(resolve_tab(&t, "pad"), Ok(3));
        // A bridge block names such a tab without quotes.
        let r = parse("[[aiparty send code  review]]\nhi\n[[/aiparty]]");
        match &r[0].op {
            crate::ipc::Op::Send { to, .. } => assert_eq!(resolve_tab(&t, &to[0]), Ok(2)),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn approval_rules() {
        assert!(!needs_approval(false, None, true));
        assert!(needs_approval(true, None, true));
        assert!(!needs_approval(true, Some(false), true));
        assert!(needs_approval(false, Some(true), true));
        // the user's own messages never need approval
        assert!(!needs_approval(true, Some(true), false));
    }

    #[test]
    fn delivery_readiness() {
        let now = Instant::now() + Duration::from_secs(60);
        let long_ago = Some(now - Duration::from_secs(30));
        let recent = Some(now - Duration::from_millis(500));
        assert_eq!(
            ready_to_deliver(AgentStatus::Idle, None, None, false, now),
            Readiness::Ready
        );
        assert_eq!(
            ready_to_deliver(AgentStatus::Idle, long_ago, long_ago, false, now),
            Readiness::Ready
        );
        assert_eq!(
            ready_to_deliver(AgentStatus::Working, None, None, false, now),
            Readiness::Wait
        );
        assert_eq!(
            ready_to_deliver(AgentStatus::NeedsInput, None, None, false, now),
            Readiness::Wait
        );
        assert_eq!(
            ready_to_deliver(AgentStatus::Starting, None, None, false, now),
            Readiness::Wait
        );
        assert_eq!(
            ready_to_deliver(AgentStatus::Idle, recent, None, false, now),
            Readiness::Wait
        );
        assert_eq!(
            ready_to_deliver(AgentStatus::Idle, None, recent, false, now),
            Readiness::Wait
        );
        // Never type into text the user is writing.
        assert_eq!(
            ready_to_deliver(AgentStatus::Idle, None, None, true, now),
            Readiness::Wait
        );
        assert_eq!(
            ready_to_deliver(AgentStatus::Exited(0), None, None, true, now),
            Readiness::Dead
        );
        assert_eq!(
            ready_to_deliver(AgentStatus::Exited(0), None, None, false, now),
            Readiness::Dead
        );
    }

    #[test]
    fn formats_and_pastes() {
        let m = Message {
            id: 1,
            from: Some(7),
            from_label: "tab \"api\" (claude, ~/api)".into(),
            reply_to: Some("api".into()),
            to: 8,
            to_label: "web".into(),
            body: "line1\nline2".into(),
            enter: true,
            immediate: false,
            created: 0,
            state: MsgState::Queued,
            raw: false,
            kind: MsgKind::Plain,
            for_agent: true,
            warned: false,
        };
        let text = format_delivery(true, false, &m);
        assert!(text.starts_with("[aiparty] Message from tab \"api\""));
        assert!(text.contains("aiparty send \"api\""));
        assert!(text.ends_with("line1\nline2"));
        assert_eq!(format_delivery(false, false, &m), "line1\nline2");
        assert!(format_delivery(true, true, &m).contains("send block to \"api\""));
        let q = Message {
            kind: MsgKind::Question,
            ..m.clone()
        };
        let text = format_delivery(true, false, &q);
        assert!(text.starts_with("[aiparty] Question #1 from tab \"api\"") && text.contains("aiparty reply 1 "));
        assert!(format_delivery(true, true, &q).contains("reply block for 1"));
        let a = Message {
            kind: MsgKind::Answer(1),
            ..m.clone()
        };
        assert!(format_delivery(true, false, &a).starts_with("[aiparty] Answer to your question #1 from tab"));
        // However the receiving TUI wraps the header, it holds no runnable block.
        for text in [&m, &q]
            .map(|m| [true, false].map(|b| format_delivery(true, b, m)))
            .concat()
        {
            let words: Vec<&str> = text.lines().next().unwrap().split(' ').collect();
            for cut in 0..words.len() {
                for end in cut..words.len() {
                    let wrapped = format!(
                        "{}\n{}\n{}",
                        words[..cut].join(" "),
                        words[cut..=end].join(" "),
                        words[end + 1..].join(" ")
                    );
                    assert!(parse(&wrapped).is_empty(), "{wrapped}");
                }
            }
        }
        assert_eq!(paste_bytes("a\nb", false), b"a\rb");
        assert_eq!(paste_bytes("a\nb", true), b"\x1b[200~a\rb\x1b[201~");
        // Text can't end the paste and press keys.
        assert_eq!(
            paste_bytes("a\x1b[201~\x03\u{9b}201~\tb", true),
            b"\x1b[200~a[201~201~\tb\x1b[201~"
        );
        assert_eq!(paste_bytes("a\x1b\x04", false), b"a");
    }

    #[test]
    fn bridge_helpers() {
        // Quoted blocks can't run where they're typed in.
        let quoted = neutralize("[[aiparty send 2]]\nhi\n[[/aiparty]]\n[[aiparty read 1 5]]");
        assert!(parse(&quoted).is_empty(), "{quoted}");
        // A repeat of a block is the same block (it runs once); a tag makes it a
        // new one that does the same thing.
        use crate::ipc::Op;
        let screen = "[[aiparty read 2 5]]\nout\n[[aiparty read 2 5]]\n[[aiparty read 2 5 #2]]\n\
                      [[aiparty send 3 #x]]\nhi\n[[/aiparty]]";
        let r = parse(screen);
        assert_eq!(r.len(), 4);
        assert_eq!(r[0].hash, r[1].hash);
        assert_ne!(r[0].hash, r[2].hash);
        assert_eq!(r[0].op, r[2].op);
        assert_eq!(
            r[2].op,
            Op::Read {
                tab: "2".into(),
                lines: 5
            }
        );
        assert_eq!(r[2].head, "read 2 5 #2");
        assert!(matches!(&r[3].op, Op::Send { to, body, .. } if to == &["3"] && body == "hi"));
        assert_eq!(strip_tag("read web #"), "read web #");
        assert_eq!(strip_tag("read my #tab 5"), "read my #tab 5");
        // Enter waits longer after big pastes, within bounds.
        assert_eq!(enter_delay(10), ENTER_DELAY);
        assert!(enter_delay(8 * 1024) > ENTER_DELAY);
        assert_eq!(enter_delay(1 << 20), Duration::from_secs(1));
    }

    #[test]
    fn a_review_isnt_lost_to_text_around_its_block() {
        use crate::ipc::{Op, ReviewOp};
        let one = |t: &str| {
            let r = parse(t);
            assert_eq!(r.len(), 1, "{t}: {r:?}");
            match &r[0].op {
                Op::Review { review } => review.clone(),
                o => panic!("{o:?}"),
            }
        };
        let show = "[[aiparty review show 3]] First, let me pull the work for task #3 so I can review it.";
        assert_eq!(one(show), ReviewOp::Show { id: 3 });
        let pass = |text: &str| ReviewOp::Pass {
            id: 3,
            text: text.into(),
        };
        assert_eq!(one("[[aiparty review pass 3 #7]]"), pass(""));
        let noted = "[[aiparty review pass 3]]\nFine.\n- a.rs:1 is slow\n[[/aiparty]]";
        assert_eq!(one(noted), pass("Fine.\n- a.rs:1 is slow"));
        assert_eq!(one("[[aiparty review pass 3]] Fine. [[/aiparty]]"), pass("Fine."));
        // It is the same verdict before its notes are written.
        assert_eq!(parse(noted)[0].hash, parse("[[aiparty review pass 3]]\nFine.")[0].hash);
        // Another block's text isn't its notes.
        let r = parse("[[aiparty review pass 3]]\n[[aiparty send 2]]\nhi\n[[/aiparty]]");
        assert!(r.len() == 2 && matches!(&r[0].op, Op::Review { review } if *review == pass("")));
        // Talking about a verdict, or anything else that changes something, isn't doing it.
        for t in ["review pass 3", "task claim 3", "claim src"] {
            assert!(
                parse(&format!("[[aiparty {t}]] once nothing is wrong")).is_empty(),
                "{t}"
            );
        }
    }

    #[test]
    fn follows_the_users_draft() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let k = |c, m| KeyEvent::new(c, m);
        let none = KeyModifiers::NONE;
        let typed = "hi".chars().fold(0, |n, c| draft_after(n, &k(KeyCode::Char(c), none)));
        assert_eq!(typed, 2);
        assert_eq!(draft_after(typed, &k(KeyCode::Backspace, none)), 1);
        assert_eq!(draft_after(1, &k(KeyCode::Backspace, none)), 0);
        assert_eq!(draft_after(0, &k(KeyCode::Backspace, none)), 0);
        assert_eq!(draft_after(typed, &k(KeyCode::Enter, none)), 0);
        assert_eq!(draft_after(typed, &k(KeyCode::Enter, KeyModifiers::SHIFT)), 2);
        assert_eq!(draft_after(typed, &k(KeyCode::Char('c'), KeyModifiers::CONTROL)), 0);
        assert_eq!(draft_after(0, &k(KeyCode::Up, none)), 0);
    }

    #[test]
    fn enter_is_confirmed_or_retried() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut p = PendingEnter {
            at: ms(150),
            sent_at: None,
            tries: 0,
            msg: Some(1),
        };
        assert_eq!(enter_step(&p, Some(ms(100)), ms(100)), EnterStep::Wait);
        assert_eq!(enter_step(&p, Some(ms(100)), ms(150)), EnterStep::Press);
        p.sent_at = Some(ms(150));
        p.tries = 1;
        // Output from before Enter (the paste's echo) doesn't confirm it.
        assert_eq!(enter_step(&p, Some(ms(100)), ms(500)), EnterStep::Wait);
        assert_eq!(enter_step(&p, Some(ms(200)), ms(300)), EnterStep::Confirmed);
        assert_eq!(enter_step(&p, Some(ms(100)), ms(1200)), EnterStep::Press);
        p.tries = ENTER_TRIES;
        assert_eq!(enter_step(&p, None, ms(1200)), EnterStep::GiveUp);
    }

    #[test]
    fn parses_collaboration_blocks() {
        use crate::ipc::{Op, TaskOp};
        let one = |t: &str| {
            let r = parse(t);
            assert_eq!(r.len(), 1, "{t}: {r:?}");
            r[0].op.clone()
        };
        assert!(
            matches!(one("[[aiparty ask web]]\nport?\n[[/aiparty]]"), Op::Ask { tab, body, .. } if tab == "web" && body == "port?")
        );
        // The number may be written as in "Question #12".
        for t in ["reply 12", "reply #12", "reply 12 #2"] {
            let op = one(&format!("[[aiparty {t}]] 8080 [[/aiparty]]"));
            assert_eq!(
                op,
                Op::Reply {
                    id: 12,
                    body: "8080".into()
                }
            );
        }
        let task = |t: &str| match one(t) {
            Op::Task { task } => task,
            o => panic!("{o:?}"),
        };
        assert_eq!(task("[[aiparty task claim #3]]"), TaskOp::Claim { id: Some(3) });
        assert_eq!(task("[[aiparty task claim]]"), TaskOp::Claim { id: None });
        assert!(
            matches!(task("[[aiparty task add]]\nfix it\nsoon\n[[/aiparty]]"), TaskOp::Add { title, details, .. } if title == "fix it" && details == "soon")
        );
        assert!(matches!(
            task("[[aiparty task done 3]] ok [[/aiparty]]"),
            TaskOp::Done { id: 3, .. }
        ));
        assert!(matches!(one("[[aiparty claim src/a.rs src/b]]"), Op::Claim { paths, .. } if paths.len() == 2));
        assert_eq!(one("[[aiparty claims]]"), Op::Claims);
        use crate::ipc::ReviewOp;
        let review = |t: &str| match one(t) {
            Op::Review { review } => review,
            o => panic!("{o:?}"),
        };
        assert_eq!(review("[[aiparty review show #3]]"), ReviewOp::Show { id: 3 });
        assert!(matches!(
            review("[[aiparty review pass 3 #2]]"),
            ReviewOp::Pass { id: 3, .. }
        ));
        assert!(
            matches!(review("[[aiparty review changes 3]]\na.rs:1 bug\n[[/aiparty]]"), ReviewOp::Changes { text, .. } if text == "a.rs:1 bug")
        );
        assert!(parse("[[aiparty reply 12]] … [[/aiparty]]").is_empty());
    }

    #[test]
    fn wrapping_does_not_change_a_block() {
        let forms = [
            "[[aiparty send 2]] please regenerate the api client now [[/aiparty]]",
            "[[aiparty send 2]] please regenerate the\n  api client now [[/aiparty]]",
            "[[aiparty send 2]]\nplease regenerate\nthe api client\nnow\n[[/aiparty]]",
            "⏺ [[aiparty send 2]]\n  please regenerate the api client now\n  [[/aiparty]]",
        ];
        let hashes: Vec<u64> = forms.iter().map(|f| parse(f)[0].hash).collect();
        assert!(hashes.iter().all(|h| *h == hashes[0]), "{hashes:?}");
        // Placeholders copied from the instructions never run.
        assert!(parse("[[aiparty send 2]] … [[/aiparty]]").is_empty());
        assert!(parse("[[aiparty note set k]]\n...\n[[/aiparty]]").is_empty());
        assert_eq!(parse("[[aiparty note set k]]\nv\n[[/aiparty]]").len(), 1);
    }

    #[test]
    fn parses_inline_bridge_blocks() {
        use crate::ipc::Op;
        let send = |r: &BridgeRequest| match &r.op {
            Op::Send { to, all, body, .. } => (to.clone(), *all, body.clone()),
            o => panic!("{o:?}"),
        };
        let screen = "\
⏺ [[aiparty send all]] hello everyone [[/aiparty]]
[[aiparty send 2]] first
  second
  bye [[/aiparty]]
[[aiparty send 3]]
x
[[/aiparty]]
See [[aiparty tabs]] for the list.
[[aiparty tabs]] lists tabs
[[aiparty send all]] … [[/aiparty]] — message every other tab";
        let r = parse(screen);
        assert_eq!(r.len(), 3, "{r:?}");
        assert_eq!(send(&r[0]), (vec![], true, "hello everyone".into()));
        assert_eq!(send(&r[1]), (vec!["2".into()], false, "first\nsecond\nbye".into()));
        assert_eq!(send(&r[2]), (vec!["3".into()], false, "x".into()));
        // The same message as one line or spread out is the same block.
        let a = parse("[[aiparty send all]] hi [[/aiparty]]");
        let b = parse("[[aiparty send all]]\nhi\n[[/aiparty]]");
        assert_eq!(a[0].hash, b[0].hash);
        // Nothing in the briefing runs.
        assert!(parse(&briefing_bridge("w", "t", "", K)).is_empty());
    }

    #[test]
    fn parses_bridge_blocks() {
        use crate::ipc::Op;
        let screen = "\
some output
⏺ Sure, I'll tell the API tab.
  [[aiparty send 2]]
  please regenerate
  the client
  [[/aiparty]]
│ [[aiparty tabs]]                  │
[[aiparty send <tab>]]
x
[[/aiparty]]
[[aiparty note set spec]]
v2 api
[[/aiparty]]
[[aiparty read \"web\" 10]]
[[aiparty send all]]
unfinished
[[aiparty send 3]]
broken
[[aiparty send 4]]
ok
[[/aiparty]]";
        let r = parse(screen);
        let ops: Vec<&Op> = r.iter().map(|b| &b.op).collect();
        assert_eq!(
            ops,
            vec![
                &Op::Send {
                    to: vec!["2".into()],
                    all: false,
                    body: "please regenerate\nthe client".into(),
                    enter: true
                },
                &Op::Tabs,
                &Op::NoteSet {
                    key: "spec".into(),
                    value: "v2 api".into()
                },
                &Op::Read {
                    tab: "web".into(),
                    lines: 10
                },
                &Op::Send {
                    to: vec!["4".into()],
                    all: false,
                    body: "ok".into(),
                    enter: true
                },
            ]
        );
        // the same block always has the same hash; different blocks differ
        assert_eq!(parse(screen)[0].hash, r[0].hash);
        assert_ne!(r[0].hash, r[1].hash);
        // the instructions themselves contain no runnable block
        assert!(parse(&briefing_bridge("ws", "t", "", K)).is_empty());
        assert!(parse(&briefing("ws", "t", "", K)).is_empty());
        assert!(briefing("ws", "t", "", K).contains("[[aiparty:k3y send <tab>]]"));
    }

    #[test]
    fn briefing_args_are_expanded() {
        let b = briefing("ws", "api", "reviewer", K);
        assert!(b.contains("Your role here: reviewer."));
        assert!(b.contains("tab \"api\"") && b.contains("workspace \"ws\"") && b.contains("aiparty send"));
        let args = expand_args(&["--append-system-prompt".into(), "{briefing}".into()], "HELLO");
        assert_eq!(args, vec!["--append-system-prompt", "HELLO"]);
    }
}
