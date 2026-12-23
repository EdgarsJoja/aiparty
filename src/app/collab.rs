//! Collaboration beyond plain messages: questions with answers, the task
//! board, file claims, roles, and tabs in their own git worktree.

use super::*;
use crate::collab::{Claim, Who, absolute};
use crate::event::WorktreeEvent;
use crate::ipc::TaskOp;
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
                r => r.into(),
            }),
            Op::Role { set: Some(role) } => {
                self.set_role(me, &role, false);
                Ok("role saved".into())
            }
            _ => Err("not supported".into()),
        };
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
            deadline: Instant::now() + Duration::from_secs(timeout_s.min(24 * 3600)),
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

    /// Tell a tab's agent something about a task (shells aren't told).
    fn task_notice(&mut self, wi: usize, from: Option<TabId>, to: Option<TabId>, body: String) {
        let ws = &self.workspaces[wi];
        let Some(tab) = ws.tabs.iter().find(|t| Some(t.id) == to) else {
            return;
        };
        if to != from && tab.is_running() && self.runs_agent(tab) && self.cfg.messaging.enabled {
            let id = tab.id;
            self.enqueue(wi, NewMessage::new(from, id, body));
        }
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
        (t.owner.as_ref().and_then(|o| o.tab), s)
    }

    /// Finish a task (`who`: the tab, or None = the user) and tell those concerned.
    pub fn finish_task(&mut self, wi: usize, id: u64, who: Option<TabId>, result: &str) -> Result<String, String> {
        let ready = self.workspaces[wi].tasks.done(id, who, result)?;
        self.tasks_changed();
        let mut text = format!("task #{id} is done");
        if !ready.is_empty() {
            text.push_str(&format!("; can start now: {}", crate::collab::ids(&ready)));
        }
        if let Some(t) = self.workspaces[wi].tasks.get(id).cloned() {
            let mut body = format!("{text} ({})", t.title);
            if !t.result.is_empty() {
                body.push_str(&format!("\nResult: {}", t.result));
            }
            self.task_notice(wi, who, t.by.tab, body);
        }
        for r in ready {
            let (to, body) = self.task_for_you(wi, r);
            self.task_notice(wi, who, to, body);
        }
        Ok(text)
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
                        Some(Self::who(tab))
                    }
                    None => None,
                };
                let id = ws.tasks.add(&title, &details, after, owner, me)?;
                let blocked = ws.tasks.get(id).is_some_and(|t| !ws.tasks.blocked_by(t).is_empty());
                let line = ws.tasks.get(id).map(|t| ws.tasks.line(t)).unwrap_or_default();
                if !blocked {
                    let (to, body) = self.task_for_you(wi, id);
                    self.task_notice(wi, my_id, to, body);
                }
                format!("added {line}")
            }
            TaskOp::Claim { id } => {
                let id = ws.tasks.claim(id, me)?;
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
        self.mark_state_dirty();
        self.dirty = true;
        if tell && !role.is_empty() {
            self.task_notice(
                wi,
                None,
                Some(id),
                format!("Your role in this workspace is now: {role}"),
            );
        }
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
                self.close_tab(id);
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
        self.close_tab(id);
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
            .filter(|t| t.id != id && t.cwd.starts_with(&wt.path))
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
}
