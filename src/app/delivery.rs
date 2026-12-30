//! Cross-tab messaging in the app: queueing messages, running `[[aiparty:<key> …]]`
//! blocks, noticing agents started from a shell, typing messages into idle tabs and
//! answering `aiparty wait`.

use super::*;

/// A message to queue.
pub(super) struct NewMessage {
    /// None = the user.
    pub from: Option<TabId>,
    pub to: TabId,
    pub body: String,
    pub enter: bool,
    pub immediate: bool,
    pub kind: MsgKind,
}

impl NewMessage {
    pub fn new(from: Option<TabId>, to: TabId, body: String) -> NewMessage {
        NewMessage {
            from,
            to,
            body,
            enter: true,
            immediate: false,
            kind: MsgKind::Plain,
        }
    }
}

impl App {
    pub(super) fn tab_label(t: &Tab) -> String {
        format!("tab \"{}\" ({}, {})", t.title, t.effective_profile(), tildify(&t.cwd))
    }

    /// Queue a plain message from `from` (None = the user) to tab `to` in workspace `wi`.
    pub fn enqueue_message(
        &mut self,
        wi: usize,
        from: Option<TabId>,
        to: TabId,
        body: String,
        enter: bool,
        immediate: bool,
    ) -> MsgState {
        let msg = NewMessage {
            enter,
            immediate,
            ..NewMessage::new(from, to, body)
        };
        self.enqueue(wi, msg).1
    }

    /// Queue a message. Returns its id and state.
    pub(super) fn enqueue(&mut self, wi: usize, new: NewMessage) -> (u64, MsgState) {
        let NewMessage {
            from,
            to,
            body,
            enter,
            immediate,
            kind,
        } = new;
        let ws = &self.workspaces[wi];
        let to_label = ws
            .tabs
            .iter()
            .find(|t| t.id == to)
            .map(|t| t.title.clone())
            .unwrap_or_default();
        let sender = from.and_then(|id| ws.tabs.iter().find(|t| t.id == id));
        let (from_label, reply_to) = match sender {
            Some(t) => (Self::tab_label(t), Some(t.title.clone())),
            None => ("the user".to_string(), None),
        };
        let state = if messaging::needs_approval(self.cfg.messaging.require_approval, ws.approval, from.is_some()) {
            MsgState::AwaitingApproval
        } else {
            MsgState::Queued
        };
        let for_agent = ws.tabs.iter().any(|t| t.id == to && self.runs_agent(t));
        self.next_msg_id += 1;
        let msg = Message {
            id: self.next_msg_id,
            from,
            from_label,
            reply_to: reply_to.clone(),
            to,
            to_label: to_label.clone(),
            body,
            enter,
            immediate,
            created: crate::model::now_unix(),
            state: state.clone(),
            raw: false,
            kind,
            for_agent,
            warned: false,
        };
        let ws = &mut self.workspaces[wi];
        ws.messages.push(msg);
        messaging::trim_messages(&mut ws.messages);
        if state == MsgState::AwaitingApproval {
            let who = reply_to.unwrap_or_else(|| "?".into());
            let hint = self.keymap.hint(Action::MessageBoard);
            self.notifier.toast(
                "Message needs your approval",
                &format!("{who} → {to_label} · {hint} to review"),
                Level::Warning,
            );
        }
        self.dirty = true;
        (self.next_msg_id, state)
    }

    pub fn set_message_state(&mut self, wi: usize, id: u64, from: &[MsgState], to: MsgState) -> bool {
        let Some(m) = self
            .workspaces
            .get_mut(wi)
            .and_then(|w| w.messages.iter_mut().find(|m| m.id == id))
        else {
            return false;
        };
        if from.contains(&m.state) {
            m.state = to;
            self.dirty = true;
            true
        } else {
            false
        }
    }

    /// Run `[[aiparty:<key> …]]` blocks printed by sandboxed agents (which can't
    /// run the `aiparty` command) and send the results back to them. Only blocks
    /// with the tab's own key run, so ones in text the agent merely shows don't.
    pub(super) fn scan_bridges(&mut self, now: Instant) -> bool {
        const EVERY: Duration = Duration::from_millis(500);
        const QUIET: Duration = Duration::from_millis(300);
        // Scrollback read too, so blocks taller than the screen are found.
        const BRIDGE_ROWS: usize = 200;
        if !self.cfg.messaging.enabled {
            return false;
        }
        let mut found: Vec<(usize, TabId, messaging::BridgeRequest)> = vec![];
        for (wi, ws) in self.workspaces.iter_mut().enumerate() {
            for tab in ws.tabs.iter_mut() {
                let Some(s) = &tab.session else { continue };
                // Any agent may use blocks (e.g. it runs in a container); shells never.
                let agent = self
                    .cfg
                    .profile(tab.effective_profile())
                    .is_some_and(|p| !p.command.trim().is_empty());
                if !agent || s.exited || tab.bridge_checked.is_some_and(|t| now.duration_since(t) < EVERY) {
                    continue;
                }
                // Wait until the agent stops printing, so a block is complete.
                if s.last_output()
                    .is_some_and(|t| now.saturating_duration_since(t) < QUIET)
                {
                    continue;
                }
                tab.bridge_checked = Some(now);
                // Every block runs once: the screen is a viewport that agent TUIs
                // scroll and redraw, so a block showing up again says nothing about
                // whether it was asked again. Agents tag repeats (`… #2`) instead.
                for b in messaging::parse_bridge_blocks(&s.recent_text(BRIDGE_ROWS), &tab.bridge_key) {
                    if tab.bridge_seen.insert(b.hash) && !tab.is_replaying() {
                        found.push((wi, tab.id, b));
                    }
                }
            }
        }
        let changed = !found.is_empty();
        if changed {
            self.mark_state_dirty(); // which blocks ran
        }
        for (wi, tab, b) in found {
            tracing::info!("tab {tab}: bridge request [{}]", b.head);
            let is_send = matches!(b.op, Op::Send { .. } | Op::Reply { .. });
            let is_ask = matches!(b.op, Op::Ask { .. });
            let (dummy, later) = std::sync::mpsc::channel();
            let request = ipc::Request {
                caller_tab: tab,
                op: b.op,
            };
            let r = match self.handle_ipc(request, &dummy) {
                Some(r) => r,
                None if is_ask => {
                    // No command waits for the answer; it comes as a message.
                    self.forget_asker();
                    continue;
                }
                None => {
                    // git is at work in a thread.
                    drop(dummy);
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let r = later.recv().unwrap_or_else(|_| Response::err("not supported here"));
                        let _ = tx.send(AppEvent::BridgeResult(tab, b.head, r));
                    });
                    continue;
                }
            };
            if !(r.ok && is_send) {
                self.bridge_result(wi, tab, &b.head, r);
            }
        }
        changed
    }

    fn bridge_result(&mut self, wi: usize, tab: TabId, head: &str, r: Response) {
        let body = if r.ok {
            format!("[aiparty] Result of \"{head}\":\n{}", r.text)
        } else {
            format!("[aiparty] Error in \"{head}\": {}", r.text)
        };
        self.enqueue_result(wi, tab, body);
    }

    pub(super) fn on_bridge_result(&mut self, tab: TabId, head: &str, mut r: Response) {
        /// It is typed into the agent, not printed by a command.
        const MAX: usize = 60 * 1024;
        let Some((wi, _)) = self.locate(tab) else { return };
        if r.text.len() > MAX {
            let cut = (0..=MAX).rev().find(|i| r.text.is_char_boundary(*i)).unwrap_or(0);
            r.text.truncate(cut);
            r.text.push_str("\n… cut off; read the rest in the files");
        }
        self.bridge_result(wi, tab, head, r);
    }

    /// Queue text from aiparty itself (a bridge result) for a tab, typed as is.
    pub(super) fn enqueue_result(&mut self, wi: usize, to: TabId, body: String) {
        let target = self.workspaces[wi].tabs.iter().find(|t| t.id == to);
        let to_label = target.map(|t| t.title.clone()).unwrap_or_default();
        let for_agent = target.is_some_and(|t| self.runs_agent(t));
        let ws = &mut self.workspaces[wi];
        self.next_msg_id += 1;
        ws.messages.push(Message {
            id: self.next_msg_id,
            from: None,
            from_label: "aiparty".into(),
            reply_to: Some("aiparty".into()),
            to,
            to_label,
            body,
            enter: true,
            immediate: false,
            created: crate::model::now_unix(),
            state: MsgState::Queued,
            raw: true,
            kind: Default::default(),
            for_agent,
            warned: false,
        });
        messaging::trim_messages(&mut ws.messages);
        self.dirty = true;
    }

    /// Notice agents started by hand in shell tabs, so they get briefed, get
    /// message headers and use their profile's needs-input patterns.
    pub(super) fn detect_agents(&mut self, now: Instant) -> bool {
        const EVERY: Duration = Duration::from_secs(1);
        let m = &self.cfg.messaging;
        if !m.detect_agents {
            return false;
        }
        let brief = m.enabled && m.briefing && self.socket.is_some();
        let mut changed = false;
        for ws in self.workspaces.iter_mut() {
            let ws_name = ws.name.clone();
            for tab in ws.tabs.iter_mut() {
                let Some(s) = &tab.session else { continue };
                if s.exited || tab.detect_checked.is_some_and(|t| now.duration_since(t) < EVERY) {
                    continue;
                }
                // Only tabs that run a shell (profiles without a command).
                if self
                    .cfg
                    .profile(&tab.profile)
                    .is_some_and(|p| !p.command.trim().is_empty())
                {
                    continue;
                }
                tab.detect_checked = Some(now);
                let fg = s.foreground_command();
                let found = fg
                    .as_ref()
                    .and_then(|(pid, name)| self.cfg.profile_for_command(name).map(|p| (*pid, p)));
                let new = found.map(|(_, p)| p.name.clone());
                if new == tab.detected {
                    continue;
                }
                changed = true;
                tab.detected = new;
                tab.briefing_pending = None;
                if let Some((pid, p)) = found {
                    tracing::info!("tab {}: detected agent {} (pid {pid})", tab.id, p.name);
                    let wants = p.briefing_mode() != BriefingMode::None;
                    if brief && wants && tab.briefed_pid != Some(pid) {
                        tab.briefed_pid = Some(pid);
                        let text = briefing_for(p, &ws_name, tab);
                        tab.briefing_pending = Some(format!("{text}{}", messaging::FIRST_MESSAGE_SUFFIX));
                    }
                }
            }
        }
        changed
    }

    /// Notice agents that stopped showing their own conversation (Claude Code
    /// parked it in the background), so messages wait instead of going elsewhere.
    pub(super) fn check_away(&mut self, now: Instant) -> bool {
        const EVERY: Duration = Duration::from_secs(1);
        let mut changed = false;
        let mut save = false;
        let mut toasts: Vec<(String, String)> = vec![];
        for ws in self.workspaces.iter_mut() {
            for tab in ws.tabs.iter_mut() {
                let Some(s) = &tab.session else { continue };
                if s.exited || tab.away_checked.is_some_and(|t| now.duration_since(t) < EVERY) {
                    continue;
                }
                tab.away_checked = Some(now);
                // Remember the conversation, to continue it after a restart.
                let conversation = s.child_pid().and_then(crate::claude_sessions::conversation);
                if conversation.is_some() && conversation != tab.conversation {
                    tab.conversation = conversation;
                    save = true;
                }
                // The foreground program (an agent started from a shell), else our child.
                let fg = s.foreground_command().and_then(|(pid, _)| u32::try_from(pid).ok());
                let away = [fg, s.child_pid()]
                    .into_iter()
                    .flatten()
                    .find_map(crate::claude_sessions::away_reason);
                if away == tab.away {
                    continue;
                }
                match &away {
                    Some(why) => {
                        tracing::info!("tab {}: away: {why}", tab.id);
                        toasts.push((tab.title.clone(), why.clone()));
                    }
                    None => tracing::info!("tab {}: back to its own conversation", tab.id),
                }
                tab.away = away;
                changed = true;
            }
        }
        if save {
            self.mark_state_dirty();
        }
        for (title, why) in toasts {
            self.notifier
                .toast(&format!("Messages to {title} are on hold"), &why, Level::Warning);
        }
        changed
    }

    /// Paste due briefings/messages into idle tabs, press Enter after them and
    /// check that Enter was taken (pressing it again if not).
    pub(super) fn deliver_messages(&mut self, now: Instant) -> bool {
        // An agent started from a shell may have exited since the last look
        // (`detect_agents` notices within a second).
        fn still_runs(cfg: &Config, tab: &Tab) -> bool {
            let Some(agent) = &tab.detected else { return true };
            let fg = tab.session.as_ref().and_then(|s| s.foreground_command());
            fg.and_then(|(_, name)| cfg.profile_for_command(&name))
                .is_some_and(|p| p.name == *agent)
        }
        fn paste(tab: &mut Tab, text: &str, enter: bool, msg: Option<u64>, now: Instant) {
            if let Some(s) = &tab.session {
                s.write(&messaging::paste_bytes(text, s.bracketed_paste()));
            }
            tab.last_delivery = Some(now);
            tab.handed_over = false;
            // Never run blocks that aiparty itself typed in (e.g. the briefing).
            for b in messaging::parse_bridge_blocks(text, &tab.bridge_key) {
                tab.bridge_seen.insert(b.hash);
            }
            if enter {
                tab.pending_enter = Some(PendingEnter {
                    at: now + messaging::enter_delay(text.len()),
                    sent_at: None,
                    tries: 0,
                    msg,
                });
            } else {
                // The next message must not be sent along with it.
                tab.draft += text.chars().count();
            }
        }
        let headers: HashMap<String, (bool, bool)> = self
            .cfg
            .profiles
            .iter()
            .map(|p| (p.name.clone(), (p.message_header(), p.sandboxed)))
            .collect();
        let toast_on_delivery = self.cfg.messaging.toast_on_delivery;
        let now_unix = crate::model::now_unix();
        let mut delivered: Vec<(String, String)> = vec![];
        // (workspace, sender, target title, reason)
        let mut failed: Vec<(usize, Option<TabId>, String, String)> = vec![];
        // Tabs whose late answers can't be typed in.
        let mut on_board: Vec<String> = vec![];
        // Whoever waits for the answer to these hears of a failure that way.
        let waited: HashSet<u64> = self
            .workspaces
            .iter()
            .flat_map(|w| &w.messages)
            .map(|m| m.id)
            .filter(|id| self.is_waited_for(*id))
            .collect();
        let sender = |m: &Message| m.from.filter(|_| !waited.contains(&m.id));
        let mut stuck: Vec<(String, String, String)> = vec![];
        let mut changed = false;

        for (wi, ws) in self.workspaces.iter_mut().enumerate().filter(|(_, w)| w.started) {
            // Messages whose Enter was taken (Ok) or never was (Err).
            let mut submitted: HashMap<u64, Result<(), String>> = HashMap::new();
            for tab in ws.tabs.iter_mut() {
                if let Some(p) = &mut tab.pending_enter {
                    let last_output = tab.session.as_ref().and_then(|s| s.last_output());
                    match messaging::enter_step(p, last_output, now) {
                        EnterStep::Wait => {}
                        EnterStep::Press => {
                            if p.tries > 0 {
                                tracing::info!("tab {}: Enter after a paste wasn't taken, pressing it again", tab.id);
                            }
                            if let Some(s) = &tab.session {
                                s.write(b"\r");
                            }
                            p.sent_at = Some(now);
                            p.tries += 1;
                        }
                        EnterStep::Confirmed => {
                            if let Some(id) = p.msg {
                                submitted.insert(id, Ok(()));
                            }
                            tab.pending_enter = None;
                        }
                        EnterStep::GiveUp => {
                            tracing::warn!("tab {}: pasted text was never submitted", tab.id);
                            if let Some(id) = p.msg {
                                submitted.insert(id, Err("it was typed in, but Enter wasn't taken".into()));
                            }
                            tab.pending_enter = None;
                        }
                    }
                }
                let ready =
                    messaging::ready_to_deliver(tab.status, tab.last_input, tab.last_delivery, tab.draft > 0, now);
                if tab.briefing_pending.is_some()
                    && tab.away.is_none()
                    && tab.pending_enter.is_none()
                    && ready == Readiness::Ready
                    && still_runs(&self.cfg, tab)
                {
                    let text = tab.briefing_pending.take().unwrap_or_default();
                    paste(tab, &text, true, None, now);
                }
            }
            for m in ws.messages.iter_mut().filter(|m| m.state == MsgState::InFlight) {
                let outcome = submitted.remove(&m.id).or_else(|| {
                    // Still being submitted, unless the tab dropped it (restart, stop, close).
                    let mine = ws
                        .tabs
                        .iter()
                        .any(|t| t.pending_enter.as_ref().is_some_and(|p| p.msg == Some(m.id)));
                    (!mine).then(|| Err("the tab restarted before it was submitted".into()))
                });
                match outcome {
                    Some(Ok(())) => {
                        m.state = MsgState::Delivered;
                        delivered.push((m.reply_to.clone().unwrap_or_else(|| "you".into()), m.to_label.clone()));
                    }
                    Some(Err(e)) => {
                        failed.push((wi, sender(m), m.to_label.clone(), e.clone()));
                        m.state = MsgState::Failed(e);
                    }
                    None => continue,
                }
                changed = true;
            }
            let mut busy: HashSet<TabId> = ws
                .tabs
                .iter()
                .filter(|t| t.pending_enter.is_some())
                .map(|t| t.id)
                .collect();
            for m in ws.messages.iter_mut().filter(|m| m.state == MsgState::Queued) {
                if busy.contains(&m.to) {
                    continue;
                }
                let Some(tab) = ws.tabs.iter_mut().find(|t| t.id == m.to) else {
                    let e = "the tab was closed".to_string();
                    failed.push((wi, sender(m), m.to_label.clone(), e.clone()));
                    m.state = MsgState::Failed(e);
                    changed = true;
                    continue;
                };
                let (header, bridge) = headers.get(tab.effective_profile()).copied().unwrap_or((true, false));
                if matches!(m.kind, MsgKind::Answer(_)) && !headers.get(tab.effective_profile()).is_some_and(|h| h.0) {
                    // A shell would run it.
                    m.state = MsgState::Delivered;
                    on_board.push(m.to_label.clone());
                    changed = true;
                    continue;
                }
                if m.for_agent && !header {
                    // Written for an agent that has exited: a shell would run it.
                    let e = "the agent there has exited".to_string();
                    failed.push((wi, sender(m), m.to_label.clone(), e.clone()));
                    m.state = MsgState::Failed(e);
                    changed = true;
                    continue;
                }
                let draft = tab.draft > 0;
                let ready = messaging::ready_to_deliver(tab.status, tab.last_input, tab.last_delivery, draft, now);
                if ready == Readiness::Dead || tab.session.is_none() {
                    let e = "the tab's process has exited".to_string();
                    failed.push((wi, sender(m), m.to_label.clone(), e.clone()));
                    m.state = MsgState::Failed(e);
                    changed = true;
                    continue;
                }
                if tab.away.is_some() {
                    // Typing it in would reach another conversation; wait until it's back.
                    if !m.warned && now_unix.saturating_sub(m.created) >= messaging::STUCK_AFTER.as_secs() {
                        m.warned = true;
                        let from = m.reply_to.clone().unwrap_or_else(|| "you".into());
                        let why = tab.away.clone().unwrap_or_default();
                        stuck.push((from, m.to_label.clone(), why));
                    }
                    continue;
                }
                if m.for_agent && !still_runs(&self.cfg, tab) {
                    continue;
                }
                if ready == Readiness::Ready || m.immediate {
                    paste(
                        tab,
                        &messaging::format_delivery(header, bridge, m),
                        m.enter,
                        Some(m.id),
                        now,
                    );
                    if m.enter {
                        m.state = MsgState::InFlight;
                    } else {
                        m.state = MsgState::Delivered;
                        delivered.push((m.reply_to.clone().unwrap_or_else(|| "you".into()), m.to_label.clone()));
                    }
                    busy.insert(m.to);
                    changed = true;
                } else if !m.warned && now_unix.saturating_sub(m.created) >= messaging::STUCK_AFTER.as_secs() {
                    m.warned = true;
                    let from = m.reply_to.clone().unwrap_or_else(|| "you".into());
                    let why = messaging::wait_reason(&tab.title, tab.status, draft)
                        .unwrap_or_else(|| format!("{} is busy", tab.title));
                    stuck.push((from, m.to_label.clone(), why));
                }
            }
        }
        if toast_on_delivery {
            for (from, to) in delivered {
                self.notifier
                    .toast("Message delivered", &format!("{from} → {to}"), Level::Success);
            }
        }
        for tab in on_board {
            self.answer_on_board(&tab);
        }
        for (from, to, why) in stuck {
            self.notifier.toast(
                "Message still waiting",
                &format!("{from} → {to}: {why}"),
                Level::Warning,
            );
        }
        for (wi, from, to, why) in failed {
            let who = from
                .and_then(|id| self.workspaces[wi].tabs.iter().find(|t| t.id == id))
                .map(|t| t.title.clone());
            self.notifier.toast(
                "Message not delivered",
                &format!("{} → {to}: {why}", who.as_deref().unwrap_or("you")),
                Level::Error,
            );
            // Tell the sending agent, so it doesn't wait for an answer (a shell
            // would run the text; there the toast has to do).
            let agent = from
                .and_then(|id| self.workspaces[wi].tabs.iter().find(|t| t.id == id))
                .is_some_and(|t| self.runs_agent(t));
            if let (Some(id), true) = (from, agent) {
                self.enqueue_result(
                    wi,
                    id,
                    format!("[aiparty] Your message to \"{to}\" was not delivered: {why}"),
                );
            }
            changed = true;
        }
        changed
    }

    /// Why `aiparty wait` on this tab can return, or None if it must keep waiting.
    pub(super) fn wait_done(&self, target: TabId) -> Option<String> {
        let Some((wi, ti)) = self.locate(target) else {
            return Some("the tab was closed".into());
        };
        let ws = &self.workspaces[wi];
        let t = &ws.tabs[ti];
        let settled = matches!(
            t.status,
            AgentStatus::Idle | AgentStatus::NeedsInput | AgentStatus::Exited(_) | AgentStatus::Stopped
        );
        let recently_fed =
            t.pending_enter.is_some() || t.last_delivery.is_some_and(|d| d.elapsed() < messaging::DELIVERY_GAP);
        (settled && !recently_fed && ws.pending_for(target) == 0)
            .then(|| format!("{} is {}", t.title, messaging::status_name(t.status)))
    }

    pub(super) fn check_waiters(&mut self, now: Instant) {
        let waiters = std::mem::take(&mut self.waiters);
        for w in waiters {
            if let Some(msg) = self.wait_done(w.target) {
                let _ = w.reply.send(Response::ok(msg));
            } else if now >= w.deadline {
                let _ = w.reply.send(Response::err("timed out"));
            } else {
                self.waiters.push(w);
            }
        }
    }
}
