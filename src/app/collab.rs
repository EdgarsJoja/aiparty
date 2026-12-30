//! Collaboration beyond plain messages: questions with answers, the task
//! board, file claims, roles, and tabs in their own git worktree.

use super::*;
use crate::collab::{Claim, Outcome, Review, TaskState, Who, absolute};
use crate::event::WorktreeEvent;
use crate::ipc::{ReviewOp, TaskOp};
use crate::messaging::MsgKind;
use crate::ui::dialogs::CloseWorktreeState;
use crate::worktree;

/// An `aiparty ask` that waits for its answer.
pub(super) struct Asker {
    /// The question's message id.
    question: u64,
    from: TabId,
    to: TabId,
    deadline: Instant,
    reply: Sender<Response>,
}

/// A tab to open once its git worktree is made.
#[derive(Debug, Clone)]
pub struct NewWorktreeTab {
    pub workspace: String,
    pub profile: String,
    pub role: String,
    pub branch: String,
    /// The tab that was shown; switch to the new one only if it still is.
    pub shown: Option<TabId>,
}

/// A role as one short line.
pub(super) fn clean_role(role: &str) -> String {
    let one_line = role.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(200).collect()
}

impl App {
    /// An agent runs in the tab: text typed into it is read, not executed.
    pub fn runs_agent(&self, tab: &Tab) -> bool {
        self.cfg
            .profile(tab.effective_profile())
            .is_some_and(|p| p.message_header())
    }

    /// An agent runs in the tab right now, so it can be told something.
    pub(super) fn listens(&self, tab: &Tab) -> bool {
        // Tabs in unit tests have no process.
        (tab.is_running() || cfg!(test)) && self.runs_agent(tab)
    }

    fn who(tab: &Tab) -> Who {
        Who {
            tab: Some(tab.id),
            name: tab.title.clone(),
        }
    }

    /// The CLI requests of this module. None = the answer comes later.
    pub(super) fn handle_collab(&mut self, wi: usize, ti: usize, op: Op, reply: &Sender<Response>) -> Option<Response> {
        let ws = &self.workspaces[wi];
        let titles: Vec<String> = ws.tabs.iter().map(|t| t.title.clone()).collect();
        let resolve = |q: &str| messaging::resolve_tab(&titles, q);
        let me = ws.tabs[ti].id;
        // Whoever has to act on a verdict hears of it (see `settle`).
        let hands_over = matches!(&op, Op::Review { review } if !matches!(review, ReviewOp::Show { .. }));
        let result = match op {
            Op::Ask { tab, body, timeout_s } => match resolve(&tab) {
                Ok(i) => match self.ask(wi, ti, i, body, timeout_s, reply) {
                    Ok(()) => return None,
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            },
            Op::Reply { id, body } => self.reply_to(wi, me, id, body),
            Op::Task {
                task: TaskOp::List { all },
            } => return Some(self.list_tasks(wi, all)),
            Op::Task { task } => self.task_op(wi, ti, task),
            Op::Review {
                review: ReviewOp::Show { id },
            } => match self.show_review(wi, ti, id, reply) {
                Ok(()) => return None,
                Err(e) => Err(e),
            },
            Op::Review {
                review: ReviewOp::Pass { id, text },
            } => self.judge(wi, ti, id, true, &text),
            Op::Review {
                review: ReviewOp::Changes { id, text },
            } => self.judge(wi, ti, id, false, &text),
            Op::Claim { paths, reason, cwd } => {
                let cwd = cwd.unwrap_or_else(|| ws.tabs[ti].cwd.clone());
                Ok(self.claim_files(wi, me, &cwd, &paths, clean_role(&reason)))
            }
            Op::Unclaim { paths, cwd } => {
                let cwd = cwd.unwrap_or_else(|| ws.tabs[ti].cwd.clone());
                let paths: Vec<String> = paths.iter().map(|p| absolute(&cwd, p)).collect();
                let claims = &mut self.workspaces[wi].claims;
                let before = claims.len();
                claims.retain(|c| c.tab != me || !(paths.is_empty() || paths.contains(&c.path)));
                match before - claims.len() {
                    0 => Err("you have no such claim (see: aiparty claims)".into()),
                    n => Ok(format!("gave up {n} claim(s)")),
                }
            }
            Op::Claims => return Some(self.list_claims(wi)),
            Op::Diff { tab, stat } => match resolve(&tab) {
                Ok(i) => {
                    // git may be slow: answer from a thread.
                    let (dir, wt, reply) = (ws.tabs[i].cwd.clone(), ws.tabs[i].worktree.clone(), reply.clone());
                    std::thread::spawn(move || {
                        let r = match worktree::diff(&dir, wt.as_ref(), stat) {
                            Ok(d) => Response::ok(d),
                            Err(e) => Response::err(e),
                        };
                        let _ = reply.send(r);
                    });
                    return None;
                }
                Err(e) => Err(e),
            },
            Op::Role { set: None } => Ok(match ws.tabs[ti].role.as_str() {
                "" => "(no role; set one with: aiparty role \"<role>\")".into(),
                r => format!("{r}{}", crate::roles::section(r)),
            }),
            Op::Role { set: Some(role) } => {
                self.set_role(me, &role, false);
                Ok(format!("role saved{}", crate::roles::section(&role)))
            }
            _ => Err("not supported".into()),
        };
        if hands_over && result.is_ok() {
            self.hands_over(wi, me);
        }
        Some(match result {
            Ok(t) => Response::ok(t),
            Err(e) => Response::err(e),
        })
    }

    // ------------------------------------------------------------- questions

    fn ask(
        &mut self,
        wi: usize,
        from: usize,
        to: usize,
        body: String,
        timeout_s: u64,
        reply: &Sender<Response>,
    ) -> Result<(), String> {
        let ws = &self.workspaces[wi];
        if from == to {
            return Err("you can't ask your own tab".into());
        }
        if body.trim().is_empty() {
            return Err("the question is empty".into());
        }
        let (me, target) = (&ws.tabs[from], &ws.tabs[to]);
        if !self.runs_agent(target) {
            return Err(format!(
                "no agent runs in {}, so nobody would answer; use aiparty send and aiparty read",
                target.title
            ));
        }
        let (me, target) = (me.id, target.id);
        // Asking someone who (through others) waits for you would block both.
        let mut at = target;
        for _ in 0..self.askers.len() {
            let Some(a) = self.askers.iter().find(|a| a.from == at) else {
                break;
            };
            if a.to == me {
                return Err(format!(
                    "{} is waiting for an answer from you; first run: aiparty reply {} \"<answer>\"",
                    ws.tabs.iter().find(|t| t.id == at).map_or("it", |t| t.title.as_str()),
                    a.question
                ));
            }
            at = a.to;
        }
        let (question, _) = self.enqueue(
            wi,
            NewMessage {
                kind: MsgKind::Question,
                ..NewMessage::new(Some(me), target, body)
            },
        );
        self.askers.push(Asker {
            question,
            from: me,
            to: target,
            deadline: Instant::now() + Duration::from_secs(timeout_s.min(MAX_WAIT_SECS)),
            reply: reply.clone(),
        });
        Ok(())
    }

    /// The last question of a sandboxed agent isn't waited for: its answer
    /// is typed in as a message.
    pub(super) fn forget_asker(&mut self) {
        self.askers.pop();
    }

    pub(super) fn is_waited_for(&self, question: u64) -> bool {
        self.askers.iter().any(|a| a.question == question)
    }

    fn reply_to(&mut self, wi: usize, me: TabId, id: u64, body: String) -> Result<String, String> {
        if body.trim().is_empty() {
            return Err("the answer is empty".into());
        }
        let ws = &self.workspaces[wi];
        let q = ws
            .messages
            .iter()
            .find(|m| m.id == id && m.kind == MsgKind::Question && m.to == me)
            .ok_or_else(|| format!("nobody asked you a question #{id}"))?;
        let answered =
            |m: &Message| m.kind == MsgKind::Answer(id) && !matches!(m.state, MsgState::Rejected | MsgState::Failed(_));
        if ws.messages.iter().any(answered) {
            return Err(format!(
                "question #{id} is already answered; use aiparty send to add something"
            ));
        }
        let asker = q
            .from
            .filter(|id| ws.tabs.iter().any(|t| t.id == *id))
            .ok_or("the tab that asked was closed")?;
        let (_, state) = self.enqueue(
            wi,
            NewMessage {
                kind: MsgKind::Answer(id),
                ..NewMessage::new(Some(me), asker, body)
            },
        );
        self.hand_over_answers(Instant::now());
        Ok(match state {
            MsgState::AwaitingApproval => format!("answer {}", state.describe()),
            _ => "answer sent".into(),
        })
    }

    /// Give answers to the `aiparty ask` commands waiting for them, and end
    /// those that won't get one.
    pub(super) fn hand_over_answers(&mut self, now: Instant) {
        for a in std::mem::take(&mut self.askers) {
            let Some((wi, _)) = self.locate(a.from) else {
                continue; // the asking tab is gone
            };
            let target = self
                .locate(a.to)
                .map(|(w, t)| &self.workspaces[w].tabs[t])
                .map(|t| (t.title.clone(), t.status));
            let messages = &mut self.workspaces[wi].messages;
            let answer = messages
                .iter_mut()
                .find(|m| m.kind == MsgKind::Answer(a.question) && m.state == MsgState::Queued);
            let r = if let Some(m) = answer {
                m.state = MsgState::Delivered;
                self.dirty = true;
                Response::ok(messaging::neutralize(&m.body))
            } else {
                let on_its_way = messages
                    .iter()
                    .any(|m| m.kind == MsgKind::Answer(a.question) && m.state.is_pending());
                let state = messages.iter().find(|m| m.id == a.question).map(|m| m.state.clone());
                match (target, state) {
                    (_, Some(MsgState::Rejected)) => Response::err("the user rejected your question"),
                    (_, Some(MsgState::Failed(e))) => Response::err(format!("the question was not delivered: {e}")),
                    (None, _) if !on_its_way => Response::err("the tab was closed before it answered"),
                    (Some((title, AgentStatus::Exited(_) | AgentStatus::Stopped)), _) if !on_its_way => {
                        Response::err(format!("{title} exited before it answered"))
                    }
                    (target, _) if now >= a.deadline => {
                        let why = match target {
                            _ if on_its_way => "its answer waits for the user's approval".to_string(),
                            Some((title, st)) => format!("{title} is {}", messaging::status_name(st)),
                            None => "the tab was closed".into(),
                        };
                        Response::err(format!(
                            "no answer to question #{} yet ({why}). Don't ask again: when it comes, it arrives as a message.",
                            a.question
                        ))
                    }
                    _ => {
                        self.askers.push(a);
                        continue;
                    }
                }
            };
            let _ = a.reply.send(r);
        }
    }

    /// The command that waited for this answer was killed: type it in instead.
    pub(super) fn on_answer_lost(&mut self, tab: TabId, answer: String) {
        let Some((wi, ti)) = self.locate(tab) else { return };
        if self.runs_agent(&self.workspaces[wi].tabs[ti]) {
            self.enqueue_result(wi, tab, format!("[aiparty] The answer to your question:\n{answer}"));
        } else {
            self.answer_on_board(&self.workspaces[wi].tabs[ti].title.clone());
        }
    }

    /// An answer can't be typed into a shell, which would run it.
    pub(super) fn answer_on_board(&mut self, tab: &str) {
        let hint = self.keymap.hint(Action::MessageBoard);
        self.notifier.toast(
            &format!("A question from {tab} was answered"),
            &format!("read it on the message board ({hint})"),
            Level::Info,
        );
    }

    // ----------------------------------------------------------------- tasks

    /// Others go on with a tab's work, or know of it: it may rest unnoticed.
    fn hands_over(&mut self, wi: usize, id: TabId) {
        if let Some(t) = self.workspaces[wi].tabs.iter_mut().find(|t| t.id == id) {
            t.handed_over = true;
        }
    }

    /// Tell a tab's agent something about a task (shells aren't told).
    /// Returns whether it was told.
    fn task_notice(&mut self, wi: usize, from: Option<TabId>, to: Option<TabId>, body: String) -> bool {
        let ws = &self.workspaces[wi];
        let Some(tab) = ws.tabs.iter().find(|t| Some(t.id) == to) else {
            return false;
        };
        let tell = to != from && self.listens(tab) && self.cfg.messaging.enabled;
        if tell {
            let id = tab.id;
            self.enqueue(wi, NewMessage::new(from, id, body));
        }
        tell
    }

    fn task_for_you(&self, wi: usize, id: u64) -> (Option<TabId>, String) {
        let list = &self.workspaces[wi].tasks;
        let Some(t) = list.get(id) else {
            return (None, String::new());
        };
        let mut s = format!("Task #{id} is for you: {}", t.title);
        if !t.details.is_empty() {
            s.push_str(&format!("\n{}", t.details));
        }
        s.push_str(&format!(
            "\nTake it with: aiparty task claim {id} — and when finished: aiparty task done {id} \"<result>\""
        ));
        for b in t
            .after
            .iter()
            .filter_map(|id| list.get(*id))
            .filter(|b| !b.result.is_empty())
        {
            s.push_str(&format!("\nResult of task #{} ({}):\n{}", b.id, b.title, b.result));
        }
        if t.is_gated() {
            s.push_str(if t.in_place {
                "\nIt gets reviewed: name every file you changed in the result, then wait for the findings."
            } else {
                "\nIt gets reviewed: commit your work before that, then wait for the findings."
            });
        }
        (t.owner.as_ref().and_then(|o| o.tab), s)
    }

    /// Tell the tab a task is meant for that it can start.
    pub(super) fn tell_of_task(&mut self, wi: usize, id: u64) {
        let (to, body) = self.task_for_you(wi, id);
        self.task_notice(wi, None, to, body);
    }

    /// Finish a task (`who`: the tab, or None = the user) and tell those concerned.
    pub fn finish_task(&mut self, wi: usize, id: u64, who: Option<TabId>, result: &str) -> Result<String, String> {
        let reviewed = |t: &crate::collab::Task| t.is_gated() && t.state != TaskState::Done;
        if let Some(who) = who.filter(|_| self.workspaces[wi].tasks.get(id).is_some_and(reviewed)) {
            return self.hand_in(wi, id, who, result);
        }
        let ready = self.workspaces[wi].tasks.done(id, who, result)?;
        let task = self.workspaces[wi].tasks.get(id);
        // One it made for itself is only a step of its work.
        let given = task.filter(|t| t.by.tab != who).map(|t| t.title.clone());
        let (text, told) = self.task_finished(wi, id, who, ready);
        if let (Some(title), Some(tab)) = (given, who) {
            if !told {
                let hint = self.keymap.hint(Action::TaskBoard);
                let body = format!("its result is on the task board ({hint})");
                self.tell_user(who, NotifyKind::Finished, &format!("Done: {title}"), &body);
            }
            self.hands_over(wi, tab);
        }
        Ok(text)
    }

    /// Tell those concerned that a task is done and `ready` can start.
    /// Also returns whether any agent was told.
    fn task_finished(&mut self, wi: usize, id: u64, who: Option<TabId>, ready: Vec<u64>) -> (String, bool) {
        self.tasks_changed();
        let mut told = false;
        let mut text = format!("task #{id} is done");
        if !ready.is_empty() {
            text.push_str(&format!("; can start now: {}", crate::collab::ids(&ready)));
        }
        if let Some(t) = self.workspaces[wi].tasks.get(id).cloned() {
            let mut body = format!("{text} ({})", t.title);
            if !t.result.is_empty() {
                body.push_str(&format!("\nResult: {}", t.result));
            }
            told |= self.task_notice(wi, who, t.by.tab, body);
        }
        for r in ready {
            let (to, body) = self.task_for_you(wi, r);
            told |= self.task_notice(wi, who, to, body);
        }
        (text, told)
    }

    // --------------------------------------------------------------- reviews

    /// A tab finished a task that gets reviewed.
    fn hand_in(&mut self, wi: usize, id: u64, who: TabId, result: &str) -> Result<String, String> {
        let ws = &mut self.workspaces[wi];
        ws.tasks.can_hand_in(id, who)?;
        let tab = ws.tabs.iter().find(|t| t.id == who).ok_or("the tab is gone")?;
        let in_place = ws.tasks.get(id).is_some_and(|t| t.in_place);
        let work = match &tab.worktree {
            Some(wt) => wt.hand_in()?,
            // Where its workflow runs, even if the agent went elsewhere since.
            None if in_place => worktree::Work::in_place(tab.helper_for.as_ref().unwrap_or(&tab.cwd)),
            None => return Err("this tab has no git worktree of its own, so its work can't be reviewed".into()),
        };
        let what = match work.worktree {
            Some(_) => format!(" at commit {}. Leave the branch alone", work.short_commit()),
            None => ". Leave the files alone".to_string(),
        };
        ws.tasks.hand_in(id, who, result, work)?;
        self.tasks_changed();
        self.ask_reviewers();
        let ws = &self.workspaces[wi];
        let task = ws.tasks.get(id).ok_or("no such task")?;
        let missing: Vec<&str> = task
            .reviews
            .iter()
            .map(|r| r.role.as_str())
            .filter(|role| self.reviewer_for(ws, task, role).is_none())
            .collect();
        let mut text = format!("task #{id} is in review{what} and stop here: the findings arrive as a message.");
        if !missing.is_empty() {
            let missing = missing.join(", ");
            text.push_str(&format!(
                "\nNo running agent has the role {missing} yet; the user was told."
            ));
            self.notifier.toast(
                &format!("Task #{id} waits for a reviewer"),
                &format!("open a tab with the role {missing}"),
                Level::Warning,
            );
        } else if self.cfg.messaging.enabled {
            self.hands_over(wi, who);
        }
        Ok(text)
    }

    /// Ask a tab for each review nobody (who still runs) was asked for. This also runs on
    /// every tick, so a reviewer opened later gets its share.
    pub(super) fn ask_reviewers(&mut self) {
        if !self.cfg.messaging.enabled {
            return;
        }
        let mut asked = vec![];
        for (wi, ws) in self.workspaces.iter().enumerate() {
            for t in ws.tasks.tasks.iter() {
                if t.state != TaskState::Review || t.is_checking() {
                    continue;
                }
                let owner = t.owner.as_ref().and_then(|o| o.tab);
                // Whoever was asked may have exited since: then someone else can do it.
                let gone = |w: &Who| !ws.tabs.iter().any(|t| Some(t.id) == w.tab && self.listens(t));
                let open = |r: &&Review| r.verdict.is_none() && r.by.as_ref().is_none_or(gone);
                for r in t.reviews.iter().filter(open) {
                    if let Some(tab) = self.reviewer_for(ws, t, &r.role) {
                        asked.push((wi, t.id, r.role.clone(), owner, Self::who(tab)));
                    }
                }
            }
        }
        for (wi, id, role, owner, who) in asked {
            let Some(t) = self.workspaces[wi].tasks.tasks.iter_mut().find(|t| t.id == id) else {
                continue;
            };
            let again = t.failed > 0;
            for r in t.reviews.iter_mut().filter(|r| r.role == role) {
                r.by = Some(who.clone());
                r.reminded = 0;
            }
            let body = self.review_request(wi, id, &role, who.tab, again);
            self.tasks_changed();
            self.task_notice(wi, owner, who.tab, body);
        }
    }

    /// What a reviewer is asked. Each request has its own tag for the blocks of a
    /// sandboxed agent: a block runs once, so in the next round the same one wouldn't.
    fn review_request(&self, wi: usize, id: u64, role: &str, tab: Option<TabId>, again: bool) -> String {
        let ws = &self.workspaces[wi];
        let title = ws.tasks.get(id).map_or("", |t| &t.title);
        let sandboxed = ws
            .tabs
            .iter()
            .find(|t| Some(t.id) == tab)
            .and_then(|t| self.cfg.profile(t.effective_profile()))
            .is_some_and(|p| p.sandboxed);
        let how = if sandboxed {
            let tag = self.next_msg_id + 1;
            format!(
                "You can't run commands, so use blocks as in your briefing, each marker alone on its line, with exactly \
                 these words after the key.\nSee the work with the block: review show {id} #{tag}\n\
                 Its result arrives as a message. Then decide with the block: review pass {id} #{tag}\n\
                 or, with the findings as its text: review changes {id} #{tag}"
            )
        } else {
            format!(
                "See the work with: aiparty review show {id}\n\
                 Then decide with: aiparty review pass {id} \"<notes>\" or: aiparty review changes {id} \"<findings>\""
            )
        };
        let again = if again { " again" } else { "" };
        format!("Task #{id} needs your {role} review{again}: {title}\n{how}")
    }

    /// A reviewer that went quiet without a verdict would hold up its task for
    /// good: remind it, and if that doesn't help, tell the user.
    pub(super) fn remind_reviewers(&mut self, now: Instant) {
        const QUIET: Duration = Duration::from_secs(60);
        const REMINDERS: u8 = 2;
        if !self.cfg.messaging.enabled {
            return;
        }
        let mut quiet = vec![];
        for (wi, ws) in self.workspaces.iter().enumerate() {
            for t in ws.tasks.tasks.iter() {
                if t.state != TaskState::Review || t.is_checking() {
                    continue;
                }
                for r in t.reviews.iter() {
                    let by = r.by.as_ref().filter(|_| r.verdict.is_none() && r.reminded <= REMINDERS);
                    let Some(tab) = by.and_then(|w| ws.tabs.iter().find(|t| Some(t.id) == w.tab)) else {
                        continue;
                    };
                    let output = tab.session.as_ref().and_then(|s| s.last_output());
                    let recent = [output, tab.last_input, tab.last_delivery]
                        .into_iter()
                        .flatten()
                        .any(|t| now.saturating_duration_since(t) < QUIET);
                    let pending = |m: &Message| m.to == tab.id && m.state.is_pending();
                    if tab.status == AgentStatus::Idle
                        && self.listens(tab)
                        && tab.away.is_none()
                        && !recent
                        && !ws.messages.iter().any(pending)
                    {
                        quiet.push((wi, t.id, r.role.clone(), tab.id, tab.title.clone(), r.reminded));
                    }
                }
            }
        }
        for (wi, id, role, tab, title, reminded) in quiet {
            if let Some(t) = self.workspaces[wi].tasks.tasks.iter_mut().find(|t| t.id == id) {
                for r in t.reviews.iter_mut().filter(|r| r.role == role) {
                    r.reminded += 1;
                }
            }
            if reminded < REMINDERS {
                tracing::info!("tab {tab}: reminded of its {role} review of task #{id}");
                let body = self.review_request(wi, id, &role, Some(tab), false);
                self.enqueue_result(wi, tab, format!("[aiparty] Your verdict is still missing. {body}"));
            } else {
                self.tell_user(
                    Some(tab),
                    NotifyKind::NeedsInput,
                    &format!("The {role} review of task #{id} is stuck"),
                    &format!("{title} went quiet without a verdict; look at its tab"),
                );
            }
        }
    }

    /// The task and its diff, from a thread: git may be slow.
    fn show_review(&self, wi: usize, ti: usize, id: u64, reply: &Sender<Response>) -> Result<(), String> {
        let ws = &self.workspaces[wi];
        let t = ws.tasks.get(id).ok_or_else(|| format!("there is no task #{id}"))?;
        let work = t
            .work
            .clone()
            .ok_or_else(|| format!("nothing was handed in for task #{id} yet"))?;
        let mut text = format!(
            "{}\n\nThe work is {}in {}",
            ws.tasks.full(t),
            match &work.worktree {
                Some(w) => format!("commit {} on branch {}, ", work.short_commit(), w.branch),
                None => String::new(),
            },
            work.path().display()
        );
        let role = crate::roles::name(&ws.tabs[ti].role);
        let mine = t.reviews.iter().find(|r| Some(&r.role) == role.as_ref());
        if let Some(r) = mine.filter(|r| !r.before.is_empty()) {
            text.push_str(&format!("\n\nLast time you asked for:\n{}", r.before));
        }
        let reply = reply.clone();
        std::thread::spawn(move || {
            let _ = reply.send(match work.diff() {
                Ok(d) => Response::ok(format!("{text}\n\n{d}")),
                Err(e) => Response::err(e),
            });
        });
        Ok(())
    }

    fn judge(&mut self, wi: usize, ti: usize, id: u64, pass: bool, text: &str) -> Result<String, String> {
        let ws = &mut self.workspaces[wi];
        let who = Self::who(&ws.tabs[ti]);
        let me = ws.tabs[ti].id;
        let role = crate::roles::name(&ws.tabs[ti].role);
        ws.tasks.can_judge(id, me, role.as_deref())?;
        let task = ws.tasks.get(id).cloned().ok_or("no such task")?;
        let owner = task.owner.as_ref().and_then(|o| o.tab);
        // A verdict is about what was handed in, not about what came after.
        if task.work.as_ref().map(|w| w.moved()).transpose()?.unwrap_or(false) {
            self.task_notice(
                wi,
                Some(me),
                owner,
                format!(
                    "The branch of task #{id} changed while it was in review, so the verdict didn't count. Hand it in again with: aiparty task done {id} \"<result>\""
                ),
            );
            return Err(format!(
                "the branch changed since task #{id} was handed in, so this doesn't count; its owner was told to hand it in again, and you will be asked then"
            ));
        }
        let outcome = ws.tasks.judge(id, who, role.as_deref(), pass, text)?;
        self.tasks_changed();
        Ok(self.settle(wi, &task, Some(me), outcome))
    }

    /// Tell those concerned what a verdict (of `from`, or of the checks) led to.
    pub(super) fn settle(
        &mut self,
        wi: usize,
        task: &crate::collab::Task,
        from: Option<TabId>,
        outcome: Outcome,
    ) -> String {
        let id = task.id;
        let owner = task.owner.as_ref().and_then(|o| o.tab);
        let gate = if from.is_some() { "reviews" } else { "checks" };
        match outcome {
            Outcome::Waiting(n) => format!("saved; {n} other review(s) of task #{id} still to come"),
            Outcome::Passed(ready) => {
                if let Some(to) = owner.filter(|_| owner != task.by.tab) {
                    self.verdict_notice(wi, from, Some(to), format!("Task #{id} passed its {gate} and is done."));
                }
                let (text, _) = self.task_finished(wi, id, from, ready);
                let work = self.workspaces[wi].tasks.get(id).and_then(|t| t.work.as_ref());
                let next = match work {
                    Some(w) => match &w.worktree {
                        Some(wt) => format!("{} is ready to merge: close its tab and choose Merge", wt.branch),
                        None => format!("the work is in {}", tildify(w.path())),
                    },
                    None => String::new(),
                };
                self.tell_user(
                    owner,
                    NotifyKind::Finished,
                    &format!("Task #{id} passed its {gate}"),
                    &next,
                );
                text
            }
            Outcome::Changes(findings) => {
                let stuck = self.workspaces[wi].tasks.get(id).is_some_and(|t| t.is_stuck());
                let next = if stuck {
                    "It was sent back too often. Stop here: the user decides how to go on.".to_string()
                } else {
                    format!(
                        "Fix what is blocking{}, and hand it in again with: aiparty task done {id} \"<result>\" (say there which findings you disagree with, and why)",
                        if task.in_place { "" } else { ", commit" }
                    )
                };
                let body = format!(
                    "Task #{id} ({}) isn't done yet: its {gate} ask for changes.\n\n{findings}\n\n{next}",
                    task.title
                );
                let told = self.verdict_notice(wi, from, owner, body);
                if stuck {
                    let hint = self.keymap.hint(Action::TaskBoard);
                    self.tell_user(
                        owner,
                        NotifyKind::NeedsInput,
                        &format!("Task #{id} needs you"),
                        &format!("it was sent back too often; decide on the task board ({hint})"),
                    );
                } else if !told {
                    let hint = self.keymap.hint(Action::TaskBoard);
                    self.tell_user(
                        owner,
                        NotifyKind::NeedsInput,
                        &format!("Task #{id} needs changes"),
                        &format!("its agent couldn't be told; see the task board ({hint})"),
                    );
                }
                format!("saved; task #{id} goes back to its owner")
            }
        }
    }

    /// From a reviewer, or (the checks have no tab) from aiparty itself.
    fn verdict_notice(&mut self, wi: usize, from: Option<TabId>, to: Option<TabId>, body: String) -> bool {
        if from.is_some() {
            return self.task_notice(wi, from, to, body);
        }
        let tab = self.workspaces[wi].tabs.iter().find(|t| Some(t.id) == to);
        let id = tab.filter(|t| self.listens(t)).map(|t| t.id);
        if let Some(id) = id {
            self.enqueue_result(wi, id, format!("[aiparty] {body}"));
        }
        id.is_some()
    }

    /// Notify the user about a tab's task. At least a toast, even if that tab
    /// is on screen or just notified about something else.
    fn tell_user(&mut self, tab: Option<TabId>, kind: NotifyKind, title: &str, body: &str) {
        let r = Request {
            tab: tab.unwrap_or(0),
            kind,
            visible: false,
            profile_notify: true,
            title,
            body,
        };
        let level = if kind == NotifyKind::Finished {
            Level::Success
        } else {
            Level::Warning
        };
        if self.notifier.notify(&self.cfg.notifications, r).none() && !self.notifier.dnd {
            self.notifier.toast(title, body, level);
        }
    }

    /// The user lets the owner of a stuck task try again.
    pub fn allow_rounds(&mut self, wi: usize, id: u64) -> Result<(), String> {
        let tasks = &mut self.workspaces[wi].tasks;
        tasks.allow_rounds(id)?;
        let owner = tasks.get(id).and_then(|t| t.owner.as_ref()).and_then(|o| o.tab);
        self.tasks_changed();
        self.task_notice(
            wi,
            None,
            owner,
            format!("Go on with task #{id}: fix what its reviews found and hand it in again."),
        );
        Ok(())
    }

    /// A warning if merging `wt` would bring in work its task's reviewers haven't passed.
    pub fn unreviewed(&self, wt: &worktree::Worktree) -> Option<String> {
        let tasks = self.workspaces.iter().flat_map(|w| &w.tasks.tasks);
        let tabs = || self.workspaces.iter().flat_map(|w| &w.tabs);
        let tab = tabs().find(|t| t.worktree.as_ref() == Some(wt)).map(|t| t.id);
        let taken = |t: &crate::collab::Task| {
            t.state == TaskState::Claimed && tab.is_some() && t.owner.as_ref().is_some_and(|o| o.tab == tab)
        };
        let task = tasks
            .filter(|t| t.is_gated())
            .filter(|t| {
                taken(t)
                    || t.work
                        .as_ref()
                        .and_then(|w| w.worktree.as_ref())
                        .is_some_and(|w| w.path == wt.path)
            })
            .max_by_key(|t| t.updated)?;
        if task.state != TaskState::Done {
            return Some(format!("Task #{} hasn't passed its reviews.", task.id));
        }
        let moved = task.work.as_ref().is_some_and(|w| w.moved().unwrap_or(false));
        moved.then(|| format!("It has commits from after the review of task #{}.", task.id))
    }

    pub fn tasks_changed(&mut self) {
        self.mark_state_dirty();
        self.dirty = true;
    }

    fn task_op(&mut self, wi: usize, ti: usize, op: TaskOp) -> Result<String, String> {
        let ws = &mut self.workspaces[wi];
        let me = Self::who(&ws.tabs[ti]);
        let my_id = me.tab;
        let text = match op {
            TaskOp::Add {
                title,
                details,
                after,
                to,
                reviews,
            } => {
                let owner = match to {
                    Some(q) => {
                        let titles: Vec<String> = ws.tabs.iter().map(|t| t.title.clone()).collect();
                        let tab = &ws.tabs[messaging::resolve_tab(&titles, &q)?];
                        let agent = self
                            .cfg
                            .profile(tab.effective_profile())
                            .is_some_and(|p| p.message_header());
                        if !agent {
                            return Err(format!("no agent runs in {}", tab.title));
                        }
                        if !reviews.is_empty() && tab.worktree.is_none() && !worktree::no_history(&tab.cwd) {
                            return Err(format!(
                                "{} has no git worktree of its own, so its work can't be reviewed",
                                tab.title
                            ));
                        }
                        Some(Self::who(tab))
                    }
                    None => None,
                };
                let id = ws.tasks.add(&title, &details, after, owner, me)?;
                ws.tasks.set_reviews(id, &reviews)?;
                let blocked = ws.tasks.get(id).is_some_and(|t| !ws.tasks.blocked_by(t).is_empty());
                let line = ws.tasks.get(id).map(|t| ws.tasks.line(t)).unwrap_or_default();
                if !blocked {
                    let (to, body) = self.task_for_you(wi, id);
                    self.task_notice(wi, my_id, to, body);
                }
                format!("added {line}")
            }
            TaskOp::Claim { id } => {
                let own = ws.tabs[ti].worktree.is_some();
                // Without git history there can't be a branch.
                let in_place = !own && worktree::no_history(&ws.tabs[ti].cwd);
                let id = ws.tasks.claim(id, me, own || in_place)?;
                if in_place {
                    ws.tasks.set_in_place(id);
                }
                let t = ws.tasks.get(id).map(|t| ws.tasks.full(t)).unwrap_or_default();
                format!("task #{id} is yours\n{t}")
            }
            TaskOp::Show { id } => {
                let t = ws.tasks.get(id).ok_or_else(|| format!("there is no task #{id}"))?;
                return Ok(ws.tasks.full(t));
            }
            TaskOp::Done { id, result } => return self.finish_task(wi, id, my_id, &result),
            TaskOp::Release { id } => {
                ws.tasks.release(id, my_id)?;
                format!("task #{id} is open again")
            }
            TaskOp::Rm { id } => {
                ws.tasks.remove(id, my_id)?;
                format!("deleted task #{id}")
            }
            TaskOp::Clear => format!("deleted {} finished task(s)", ws.tasks.clear_done()),
            TaskOp::List { .. } => unreachable!("handled by the caller"),
        };
        self.tasks_changed();
        Ok(text)
    }

    fn list_tasks(&self, wi: usize, all: bool) -> Response {
        const DONE_SHOWN: usize = 10;
        let list = &self.workspaces[wi].tasks;
        let done = |t: &&crate::collab::Task| t.state == crate::collab::TaskState::Done;
        let hide = if all {
            0
        } else {
            list.tasks.iter().filter(done).count().saturating_sub(DONE_SHOWN)
        };
        let hidden: Vec<u64> = list.tasks.iter().filter(done).take(hide).map(|t| t.id).collect();
        let shown: Vec<_> = list.tasks.iter().filter(|t| !hidden.contains(&t.id)).collect();
        let mut lines: Vec<String> = shown.iter().map(|t| list.line(t)).collect();
        if hide > 0 {
            lines.push(format!("({hide} older finished ones: aiparty task list --all)"));
        }
        if lines.is_empty() {
            lines.push("(no tasks yet; add one with: aiparty task add \"<title>\")".into());
        }
        Response {
            data: serde_json::to_value(&shown).ok(),
            ..Response::ok(lines.join("\n"))
        }
    }

    // ---------------------------------------------------------------- claims

    fn claim_files(&mut self, wi: usize, me: TabId, cwd: &std::path::Path, paths: &[String], reason: String) -> String {
        let ws = &mut self.workspaces[wi];
        let mut lines = vec![];
        for p in paths {
            let path = absolute(cwd, p);
            let claim = Claim {
                tab: me,
                tree: !std::path::Path::new(&path).is_file(),
                path,
                reason: reason.clone(),
                created: crate::model::now_unix(),
            };
            lines.push(format!("claimed {}", claim.path));
            for other in ws.claims.iter().filter(|c| c.tab != me && c.overlaps(&claim)) {
                let title = ws.tabs.iter().find(|t| t.id == other.tab).map_or("?", |t| &t.title);
                lines.push(format!(
                    "  WARNING: tab \"{title}\" works on {}{} — coordinate before editing: aiparty ask \"{title}\" \"…\"",
                    other.path,
                    describe_reason(other)
                ));
            }
            ws.claims.retain(|c| c.tab != me || c.path != claim.path);
            ws.claims.push(claim);
        }
        self.dirty = true;
        lines.join("\n")
    }

    fn list_claims(&self, wi: usize) -> Response {
        let ws = &self.workspaces[wi];
        let mut lines = vec![];
        let mut data = vec![];
        for c in &ws.claims {
            let title = ws.tabs.iter().find(|t| t.id == c.tab).map_or("?", |t| &t.title);
            lines.push(format!("{title}: {}{}", c.path, describe_reason(c)));
            data.push(serde_json::json!({
                "tab": title, "path": c.path, "for": c.reason, "created": c.created,
            }));
        }
        if lines.is_empty() {
            lines.push("(no files are claimed)".into());
        }
        Response {
            data: Some(serde_json::Value::Array(data)),
            ..Response::ok(lines.join("\n"))
        }
    }

    /// The tab's process ended: it no longer works on any files.
    pub(super) fn drop_claims(&mut self, tab: TabId) {
        for ws in &mut self.workspaces {
            ws.claims.retain(|c| c.tab != tab);
        }
    }

    // ----------------------------------------------------------------- roles

    /// `tell`: also tell the agent running in the tab.
    pub fn set_role(&mut self, id: TabId, role: &str, tell: bool) {
        let Some((wi, ti)) = self.locate(id) else { return };
        let role = clean_role(role);
        let tab = &mut self.workspaces[wi].tabs[ti];
        if tab.role == role {
            return;
        }
        tab.role = role.clone();
        self.workspaces[wi]
            .tasks
            .drop_reviewer(id, crate::roles::name(&role).as_deref());
        self.mark_state_dirty();
        self.dirty = true;
        if tell && !role.is_empty() {
            self.task_notice(
                wi,
                None,
                Some(id),
                format!(
                    "Your role in this workspace is now: {role}{}",
                    crate::roles::section(&role)
                ),
            );
        }
    }

    fn role_tabs(&self, name: &str) -> Vec<(usize, TabId)> {
        let all = self.workspaces.iter().enumerate();
        all.flat_map(|(wi, w)| w.tabs.iter().map(move |t| (wi, t)))
            .filter(|(_, t)| self.listens(t) && crate::roles::name(&t.role).as_deref() == Some(name))
            .map(|(wi, t)| (wi, t.id))
            .collect()
    }

    /// How many running agents have this role.
    pub fn tabs_with_role(&self, name: &str) -> usize {
        self.role_tabs(name).len()
    }

    /// Send a role's instructions to the agents that have it. Returns how many.
    pub fn tell_role(&mut self, name: &str) -> usize {
        let Some(brief) = crate::roles::brief(name) else {
            return 0;
        };
        let tabs = self.role_tabs(name);
        for (wi, id) in &tabs {
            let body = format!("The instructions for your role ({name}) changed. They are now:\n{brief}");
            self.task_notice(*wi, None, Some(*id), body);
        }
        tabs.len()
    }

    // ------------------------------------------------------------- worktrees

    /// Make a git worktree from the repository `dir` is in, then open the tab in it.
    pub fn open_in_worktree(&mut self, request: NewWorktreeTab, dir: PathBuf) {
        let Some(under) = crate::config::data_dir().map(|d| d.join("worktrees")) else {
            self.notifier
                .toast("No worktree", "there is no data folder to put it in", Level::Error);
            return;
        };
        self.notifier.toast(
            "Creating a git worktree…",
            &format!("branch {}", request.branch),
            Level::Info,
        );
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = worktree::create(&dir, &request.branch, &under);
            let _ = tx.send(AppEvent::Worktree(WorktreeEvent::Created { request, result }));
        });
    }

    pub(super) fn on_worktree_event(&mut self, ev: WorktreeEvent) {
        match ev {
            WorktreeEvent::Created {
                request,
                result: Ok((wt, cwd)),
            } => {
                let found = self.workspaces.iter().position(|w| w.name == request.workspace);
                let wi = found.unwrap_or(self.active_ws);
                let mut tab = Tab::new(self.alloc_id(), &request.profile, cwd);
                tab.title = wt.branch.clone();
                tab.custom_title = true;
                tab.role = clean_role(&request.role);
                tab.worktree = Some(wt);
                let idx = self.add_tab(wi, tab);
                if wi == self.active_ws && self.ws().active().map(|t| t.id) == request.shown {
                    self.goto_tab(wi, idx);
                } else {
                    self.layout_changed();
                }
            }
            WorktreeEvent::Created {
                request,
                result: Err(e),
            } => self
                .notifier
                .toast(&format!("No worktree for {}", request.branch), &e, Level::Error),
            WorktreeEvent::Merged(id, Ok(into)) => {
                let Some((wi, ti)) = self.locate(id) else { return };
                let wt = self.workspaces[wi].tabs[ti].worktree.clone();
                self.close_with_helpers(id);
                if let Some(wt) = wt {
                    self.notifier.toast(
                        &format!("Merged {}", wt.branch),
                        &format!("into {into}"),
                        Level::Success,
                    );
                    self.remove_worktree(wt, false);
                }
            }
            WorktreeEvent::Merged(_, Err(e)) => self.notifier.toast("Not merged, the tab stays", &e, Level::Error),
            WorktreeEvent::RemoveFailed(branch, e) => {
                self.notifier
                    .toast(&format!("The worktree of {branch} was not removed"), &e, Level::Warning)
            }
        }
        self.dirty = true;
    }

    /// The diff viewer for a tab; its changes load in the background.
    pub fn diff_mode(&mut self, id: TabId) -> Option<Mode> {
        let (wi, ti) = self.locate(id)?;
        let mut s = DiffState::new(id, self.workspaces[wi].tabs[ti].title.clone(), 0);
        self.load_diff(&mut s);
        Some(Mode::Diff(s))
    }

    /// (Re)load the changes shown in a diff viewer.
    pub fn load_diff(&mut self, s: &mut DiffState) {
        let Some((wi, ti)) = self.locate(s.tab) else { return };
        let tab = &self.workspaces[wi].tabs[ti];
        let (dir, wt, tx) = (tab.cwd.clone(), tab.worktree.clone(), self.tx.clone());
        self.next_diff += 1;
        s.request = self.next_diff;
        s.loading = true;
        let request = s.request;
        std::thread::spawn(move || {
            let _ = tx.send(AppEvent::Diff(request, worktree::changes(&dir, wt.as_ref())));
        });
    }

    pub(super) fn on_diff(&mut self, request: u64, result: Result<crate::diff::Changes, String>) {
        let wanted = self.modes.iter_mut().find_map(|m| match m {
            Mode::Diff(s) if s.request == request => Some(s),
            _ => None,
        });
        if let Some(s) = wanted {
            s.loaded(result);
            self.dirty = true;
        }
    }

    /// Merge a tab's branch; the tab closes if that works.
    pub fn merge_worktree(&mut self, id: TabId) {
        let Some((wi, ti)) = self.locate(id) else { return };
        let Some(wt) = self.workspaces[wi].tabs[ti].worktree.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(AppEvent::Worktree(WorktreeEvent::Merged(id, wt.merge())));
        });
    }

    /// Close a tab and delete its worktree and branch, with everything in them.
    pub fn delete_worktree(&mut self, id: TabId) {
        let Some((wi, ti)) = self.locate(id) else { return };
        let wt = self.workspaces[wi].tabs[ti].worktree.clone();
        self.close_with_helpers(id);
        if let Some(wt) = wt {
            self.remove_worktree(wt, true);
        }
    }

    fn remove_worktree(&mut self, wt: worktree::Worktree, force: bool) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            // The tab's process was just killed; let it go away first.
            std::thread::sleep(Duration::from_millis(500));
            if let Err(e) = wt.remove(force) {
                let _ = tx.send(AppEvent::Worktree(WorktreeEvent::RemoveFailed(wt.branch, e)));
            }
        });
    }

    /// Other tabs whose folder is in this tab's worktree.
    pub fn others_in_worktree(&self, id: TabId) -> usize {
        let Some((wi, ti)) = self.locate(id) else { return 0 };
        let Some(wt) = &self.workspaces[wi].tabs[ti].worktree else {
            return 0;
        };
        self.workspaces
            .iter()
            .flat_map(|w| &w.tabs)
            .filter(|t| t.id != id && t.cwd.starts_with(&wt.path) && t.helper_for.as_ref() != Some(&wt.path))
            .count()
    }

    /// Close a tab, or return the dialog to ask with first: about its
    /// worktree, or (if the settings say so) about its running process.
    pub fn close_or_ask(&mut self, id: TabId) -> Option<Mode> {
        let (wi, ti) = self.locate(id)?;
        let tab = &self.workspaces[wi].tabs[ti];
        if let Some(wt) = tab.worktree.as_ref().filter(|w| w.path.is_dir()) {
            return Some(Mode::CloseWorktree(CloseWorktreeState::new(self, id, wt)));
        }
        if tab.is_running() && self.cfg.general.confirm_close_running {
            let msg = format!("Close '{}'? The running process will be killed.", tab.title);
            return Some(Mode::Confirm(ConfirmState::new(
                "Close tab",
                msg,
                ConfirmAction::CloseTab(id),
            )));
        }
        self.close_tab(id);
        None
    }
}

fn describe_reason(c: &Claim) -> String {
    let when = ago(c.created);
    if c.reason.is_empty() {
        format!(" ({when})")
    } else {
        format!(" (for: {}, {when})", c.reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::TryRecvError;

    /// Three idle claude tabs and a shell.
    fn app() -> (App, Vec<TabId>) {
        let mut app = App::for_test(100, 30);
        app.workspaces.push(Workspace::new("w", PathBuf::from("/w")));
        let tabs = [("a", "claude"), ("b", "claude"), ("c", "claude"), ("sh", "shell")];
        let ids = tabs.iter().map(|(t, p)| app.add_test_tab(0, t, p, "/w").id).collect();
        (app, ids)
    }

    fn call(app: &mut App, tab: TabId, op: Op) -> (Option<Response>, Receiver<Response>) {
        let (tx, rx) = channel();
        let r = app.handle_ipc(ipc::Request { caller_tab: tab, op }, &tx);
        (r, rx)
    }

    fn ask(to: &str) -> Op {
        Op::Ask {
            tab: to.into(),
            body: "port?".into(),
            timeout_s: 60,
        }
    }

    fn reply(id: u64) -> Op {
        Op::Reply {
            id,
            body: "8080".into(),
        }
    }

    #[test]
    fn answers_reach_the_waiting_command() {
        let (mut app, ids) = app();
        let (r, rx) = call(&mut app, ids[0], ask("b"));
        assert!(r.is_none());
        // Nobody but the one asked can answer, and those who wait on each
        // other (also through a third tab) are told.
        assert!(!call(&mut app, ids[2], reply(1)).0.unwrap().ok);
        assert!(call(&mut app, ids[1], ask("c")).0.is_none());
        let r = call(&mut app, ids[2], ask("a")).0.unwrap();
        assert!(!r.ok && r.text.contains("aiparty reply 2"), "{}", r.text);
        assert!(call(&mut app, ids[0], ask("sh")).0.unwrap().text.contains("no agent"));

        assert!(call(&mut app, ids[1], reply(1)).0.unwrap().ok);
        assert_eq!(rx.try_recv().unwrap(), Response::ok("8080"));
        assert!(
            call(&mut app, ids[1], reply(1))
                .0
                .unwrap()
                .text
                .contains("already answered")
        );
        // It isn't typed in as well.
        assert!(
            app.workspaces[0]
                .messages
                .iter()
                .all(|m| m.kind != MsgKind::Answer(1) || m.state == MsgState::Delivered)
        );

        // The tab goes away instead of answering.
        let (_, rx) = call(&mut app, ids[0], ask("b"));
        app.close_tab(ids[1]);
        app.hand_over_answers(Instant::now());
        assert!(rx.try_recv().unwrap().text.contains("closed"));
    }

    #[test]
    fn late_and_sandboxed_answers_are_messages() {
        let (mut app, ids) = app();
        let (_, rx) = call(&mut app, ids[0], ask("b"));
        app.hand_over_answers(Instant::now() + Duration::from_secs(61));
        assert!(!rx.try_recv().unwrap().ok);
        call(&mut app, ids[1], reply(1));
        // A sandboxed agent's question isn't waited for at all.
        call(&mut app, ids[0], ask("c"));
        app.forget_asker();
        call(&mut app, ids[2], reply(3));
        let queued: Vec<MsgKind> = app.workspaces[0]
            .messages
            .iter()
            .filter(|m| m.to == ids[0] && m.state == MsgState::Queued)
            .map(|m| m.kind)
            .collect();
        assert_eq!(queued, [MsgKind::Answer(1), MsgKind::Answer(3)]);
    }

    #[test]
    fn questions_and_answers_need_approval() {
        let (mut app, ids) = app();
        app.workspaces[0].approval = Some(true);
        let wait = [MsgState::AwaitingApproval];
        let (_, rx) = call(&mut app, ids[0], ask("b"));
        assert_eq!(app.workspaces[0].messages[0].state, MsgState::AwaitingApproval);
        app.set_message_state(0, 1, &wait, MsgState::Delivered);
        call(&mut app, ids[1], reply(1));
        app.hand_over_answers(Instant::now());
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
        app.set_message_state(0, 2, &wait, MsgState::Queued);
        app.hand_over_answers(Instant::now());
        assert_eq!(rx.try_recv().unwrap(), Response::ok("8080"));

        let (_, rx) = call(&mut app, ids[0], ask("b"));
        app.set_message_state(0, 3, &wait, MsgState::Rejected);
        app.hand_over_answers(Instant::now());
        assert!(rx.try_recv().unwrap().text.contains("rejected"));
    }

    #[test]
    fn reviews_send_work_back_until_it_passes() {
        let root = std::env::temp_dir().join(format!("aiparty-review-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("proj");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |dir: &std::path::Path, args: &[&str]| {
            let id = [
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ];
            let out = std::process::Command::new("git")
                .args(id)
                .args(args)
                .current_dir(dir)
                .output();
            out.is_ok_and(|o| o.status.success())
        };
        if !git(&repo, &["init", "-q"]) {
            return; // no git here
        }
        assert!(git(&repo, &["commit", "-q", "--allow-empty", "-m", "start"]));
        let (wt, cwd) = worktree::create(&repo, "x", &root.join("wt")).unwrap();
        let commit = |text: &str| {
            std::fs::write(wt.path.join("a.txt"), text).unwrap();
            assert!(git(&wt.path, &["add", "-A"]) && git(&wt.path, &["commit", "-q", "-m", text]));
        };

        let (mut app, ids) = app();
        app.workspaces[0].tabs[0].worktree = Some(wt.clone());
        app.workspaces[0].tabs[0].cwd = cwd;
        let task = |app: &mut App, tab: TabId, task: TaskOp| call(app, tab, Op::Task { task }).0.unwrap();
        let review = |app: &mut App, tab: TabId, review: ReviewOp| call(app, tab, Op::Review { review });
        let pass = |app: &mut App, tab: TabId| {
            let text = String::new();
            review(app, tab, ReviewOp::Pass { id: 1, text }).0.unwrap()
        };
        let told = |app: &App, tab: TabId| {
            let all = app.workspaces[0].messages.iter().filter(|m| m.to == tab);
            all.map(|m| m.body.clone()).collect::<Vec<_>>()
        };
        let done = || TaskOp::Done {
            id: 1,
            result: "did it".into(),
        };
        let add = |to: &str| TaskOp::Add {
            title: "do it".into(),
            details: String::new(),
            after: vec![],
            to: Some(to.into()),
            reviews: vec!["quality".into(), "security".into()],
        };
        assert!(task(&mut app, ids[1], add("c")).text.contains("no git worktree"));
        assert!(task(&mut app, ids[1], add("a")).ok);
        assert!(!task(&mut app, ids[2], TaskOp::Claim { id: Some(1) }).ok);
        assert!(task(&mut app, ids[0], TaskOp::Claim { id: None }).ok);
        assert!(app.unreviewed(&wt).unwrap().contains("hasn't passed"));

        // b has the role; nobody does security yet.
        app.set_role(ids[1], "Quality: the parser", false);
        assert!(task(&mut app, ids[0], done()).text.contains("no commits"));
        commit("one");
        let r = task(&mut app, ids[0], done());
        assert!(r.ok && r.text.contains("has the role security"), "{}", r.text);
        assert!(told(&app, ids[1])[0].contains("needs your quality review"));
        assert!(told(&app, ids[2]).is_empty());
        app.set_role(ids[2], "security", false);
        app.ask_reviewers();
        app.ask_reviewers();
        assert_eq!(told(&app, ids[2]).len(), 1);

        // One whose agent is gone is replaced, by one that can do it.
        app.set_role(ids[0], "", false);
        let spare = app.add_test_tab(0, "spare", "claude", "/w").id;
        app.set_role(spare, "security", false);
        app.ask_reviewers();
        assert!(told(&app, spare).is_empty());
        app.workspaces[0].tabs[2].profile = "shell".into();
        app.ask_reviewers();
        app.ask_reviewers();
        assert_eq!(told(&app, spare).len(), 1);
        app.workspaces[0].tabs[2].profile = "claude".into();
        app.close_tab(spare);
        app.workspaces[0].messages.retain(|m| m.to != ids[2]);
        app.ask_reviewers();
        assert_eq!(told(&app, ids[2]).len(), 1);

        // Quiet reviewers are reminded, one at work isn't, and then the user is told.
        let soon = Instant::now();
        for t in &mut app.workspaces[0].tabs {
            t.status = crate::pty::status::AgentStatus::Idle;
            t.last_delivery = Some(soon);
        }
        let quiet = |app: &mut App, secs: u64| {
            for m in &mut app.workspaces[0].messages {
                m.state = MsgState::Delivered;
            }
            app.remind_reviewers(soon + Duration::from_secs(secs));
            told(app, ids[2]).len()
        };
        assert_eq!(quiet(&mut app, 30), 1);
        app.workspaces[0].tabs[1].status = crate::pty::status::AgentStatus::Working;
        assert_eq!(quiet(&mut app, 61), 2);
        assert_eq!(told(&app, ids[1]).len(), 1);
        app.remind_reviewers(soon + Duration::from_secs(200)); // not delivered yet
        assert_eq!(told(&app, ids[2]).len(), 2);
        assert_eq!(
            (quiet(&mut app, 122), quiet(&mut app, 183), quiet(&mut app, 244)),
            (3, 3, 3)
        );
        assert!(told(&app, ids[2])[1].contains("still missing"));

        let (r, rx) = review(&mut app, ids[1], ReviewOp::Show { id: 1 });
        assert!(r.is_none());
        let shown = rx.recv_timeout(Duration::from_secs(20)).unwrap().text;
        assert!(shown.contains("+one") && shown.contains("did it"), "{shown}");

        // The owner hears of it once, when all verdicts are in.
        assert!(pass(&mut app, ids[1]).text.contains("1 other review"));
        let before = told(&app, ids[0]).len();
        let changes = ReviewOp::Changes {
            id: 1,
            text: "a hole".into(),
        };
        assert!(review(&mut app, ids[2], changes).0.unwrap().ok);
        assert_eq!(told(&app, ids[0]).len(), before + 1);
        assert!(told(&app, ids[0])[before].contains("a hole"));

        // Commits made during the review make a verdict worthless.
        commit("two");
        assert!(task(&mut app, ids[0], done()).ok);
        assert!(told(&app, ids[2])[3].contains("review again"));
        commit("three");
        assert!(pass(&mut app, ids[1]).text.contains("changed since"));
        assert!(task(&mut app, ids[0], done()).ok);
        assert!(pass(&mut app, ids[1]).ok && pass(&mut app, ids[2]).ok);
        assert_eq!(app.workspaces[0].tasks.get(1).unwrap().state, TaskState::Done);
        assert_eq!(app.unreviewed(&wt), None);
        commit("four");
        assert!(app.unreviewed(&wt).unwrap().contains("after the review"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn who_handed_over_its_work_rests() {
        let (mut app, ids) = app();
        let task = |app: &mut App, tab: TabId, op: TaskOp| {
            assert!(call(app, tab, Op::Task { task: op }).0.unwrap().ok);
        };
        let done = |id| TaskOp::Done {
            id,
            result: "did it".into(),
        };
        let user = Who {
            tab: None,
            name: "the user".into(),
        };
        // A step it made for itself: the user still waits for the whole.
        let own = App::who(&app.workspaces[0].tabs[0]);
        let tasks = &mut app.workspaces[0].tasks;
        tasks.add("step", "", vec![], Some(own.clone()), own.clone()).unwrap();
        tasks.add("work", "", vec![], Some(own), user).unwrap();
        task(&mut app, ids[0], TaskOp::Claim { id: Some(1) });
        task(&mut app, ids[0], done(1));
        assert!(!app.workspaces[0].tabs[0].handed_over);
        task(&mut app, ids[0], TaskOp::Claim { id: Some(2) });
        assert!(app.workspaces[0].tasks.has_claimed(ids[0]));
        task(&mut app, ids[0], done(2));
        assert!(app.workspaces[0].tabs[0].handed_over);
        assert!(!app.workspaces[0].tasks.has_claimed(ids[0]));
    }

    #[test]
    fn the_user_hears_of_a_task_if_no_agent_does() {
        let (mut app, ids) = app();
        let who = |app: &App, i: usize| App::who(&app.workspaces[0].tabs[i]);
        let user = Who {
            tab: None,
            name: "the user".into(),
        };
        let (a, b, shell) = (who(&app, 0), who(&app, 1), who(&app, 3));
        let tasks = &mut app.workspaces[0].tasks;
        let mut add = |title: &str, after, owner, by| tasks.add(title, "", after, owner, by).unwrap();
        add("from a shell", vec![], Some(a.clone()), shell);
        add("chain ends", vec![], Some(a.clone()), user.clone());
        add("for nobody", vec![2], None, user.clone());
        add("chain goes on", vec![], Some(a.clone()), user.clone());
        add("for b", vec![4], Some(b.clone()), user);
        add("from b", vec![], Some(a), b);
        let mut told = |id: u64, messages: bool| {
            app.cfg.messaging.enabled = messages;
            app.workspaces[0].tabs[0].handed_over = false;
            let before = app.notifier.log.len();
            let me = App::who(&app.workspaces[0].tabs[0]);
            app.workspaces[0].tasks.claim(Some(id), me, true).unwrap();
            app.finish_task(0, id, Some(ids[0]), "did it").unwrap();
            assert!(app.workspaces[0].tabs[0].handed_over);
            app.notifier
                .log
                .iter()
                .skip(before)
                .any(|l| l.title.starts_with("Done: "))
        };
        assert!(told(1, true));
        assert!(told(2, true));
        assert!(!told(4, true));
        assert!(told(6, false));
    }

    #[test]
    fn claims_warn_others_until_the_tab_closes() {
        let (mut app, ids) = app();
        let claim = |p: &str| Op::Claim {
            paths: vec![p.into()],
            reason: "x".into(),
            cwd: None,
        };
        let text = |r: Option<Response>| r.unwrap().text;
        assert!(!text(call(&mut app, ids[0], claim("src/ui")).0).contains("WARNING"));
        assert!(!text(call(&mut app, ids[0], claim("src")).0).contains("WARNING"));
        assert!(text(call(&mut app, ids[1], claim("src/ui/*.rs")).0).contains("tab \"a\" works on /w/src/ui"));
        app.close_tab(ids[0]);
        assert!(!text(call(&mut app, ids[1], claim("src/ui/*.rs")).0).contains("WARNING"));
        assert_eq!(app.workspaces[0].claims.len(), 1);
    }

    #[test]
    fn messages_for_an_agent_are_not_run_by_a_shell() {
        let (mut app, ids) = app();
        let state = |app: &App, id: u64| {
            let m = app.workspaces[0].messages.iter().find(|m| m.id == id);
            m.unwrap().state.clone()
        };
        let failed = |s: MsgState| matches!(s, MsgState::Failed(e) if e.contains("agent"));
        app.enqueue_message(0, Some(ids[0]), ids[1], "rm x".into(), true, false);
        let to_agent = app.next_msg_id;
        app.enqueue_message(0, Some(ids[0]), ids[3], "ls".into(), true, false);
        let to_shell = app.next_msg_id;
        app.enqueue_result(0, ids[1], "result".into());
        let result = app.next_msg_id;
        // The agent of tab b exits, and leaves a shell.
        app.workspaces[0].tabs[1].profile = "shell".into();
        app.deliver_messages(Instant::now());
        assert!(failed(state(&app, to_agent)) && failed(state(&app, result)));
        // What was meant for a shell isn't held back for that.
        assert!(!failed(state(&app, to_shell)));
        // The sender hears of it.
        let told = |m: &&crate::messaging::Message| m.to == ids[0] && m.body.contains("not delivered");
        assert!(app.workspaces[0].messages.iter().any(|m| told(&m)));
    }
}
