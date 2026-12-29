//! Answers to the `aiparty` CLI (and bridge blocks), scoped to the caller's workspace.

use super::*;

impl App {
    /// Answer a CLI request. Returns None when the answer comes later (`wait`).
    pub(super) fn handle_ipc(&mut self, req: ipc::Request, reply: &Sender<Response>) -> Option<Response> {
        if !self.cfg.messaging.enabled {
            return Some(Response::err(
                "messaging between tabs is turned off (aiparty Settings → Messaging)",
            ));
        }
        let Some((wi, ti)) = self.locate(req.caller_tab) else {
            return Some(Response::err("this tab is not known to aiparty"));
        };
        let titles: Vec<String> = self.workspaces[wi].tabs.iter().map(|t| t.title.clone()).collect();
        let resolve = |q: &str| messaging::resolve_tab(&titles, q);
        let r = match req.op {
            Op::Tabs => {
                let ws = &self.workspaces[wi];
                // Quote titles with spaces so it's clear where they end.
                let shown: Vec<String> = titles
                    .iter()
                    .map(|t| {
                        if t.contains(char::is_whitespace) {
                            format!("\"{t}\"")
                        } else {
                            t.clone()
                        }
                    })
                    .collect();
                let w = shown.iter().map(|t| t.chars().count()).max().unwrap_or(5).max(5);
                let mut lines = vec![format!("workspace \"{}\" ({})", ws.name, tildify(&ws.root_dir))];
                let mut data = vec![];
                for (i, t) in ws.tabs.iter().enumerate() {
                    let status = if t.away.is_some() && t.is_running() {
                        "away".to_string()
                    } else {
                        messaging::status_name(t.status)
                    };
                    let you = if i == ti { "  ← you" } else { "" };
                    let role = match t.role.as_str() {
                        "" => String::new(),
                        r => format!("  [{r}]"),
                    };
                    let branch = match &t.worktree {
                        Some(w) => format!(" (worktree, branch {})", w.branch),
                        None => String::new(),
                    };
                    lines.push(format!(
                        "{:>3}  {:<w$}  {:<8} {:<12} {}{branch}{role}{you}",
                        i + 1,
                        shown[i],
                        t.effective_profile(),
                        status,
                        tildify(&t.cwd)
                    ));
                    data.push(serde_json::json!({
                        "number": i + 1, "title": t.title, "profile": t.effective_profile(),
                        "cwd": t.cwd, "status": status, "you": i == ti, "role": t.role,
                        "branch": t.worktree.as_ref().map(|w| &w.branch),
                    }));
                }
                Response {
                    ok: true,
                    text: lines.join("\n"),
                    data: Some(serde_json::Value::Array(data)),
                }
            }
            Op::WhoAmI => {
                let ws = &self.workspaces[wi];
                let t = &ws.tabs[ti];
                Response::ok(format!(
                    "tab {} \"{}\" ({}) in workspace \"{}\", folder {}{}",
                    ti + 1,
                    t.title,
                    t.effective_profile(),
                    ws.name,
                    tildify(&t.cwd),
                    if t.role.is_empty() {
                        String::new()
                    } else {
                        format!(", role: {}", t.role)
                    }
                ))
            }
            Op::Read { tab, lines } => match resolve(&tab) {
                Ok(i) => {
                    let t = &self.workspaces[wi].tabs[i];
                    Response::ok(
                        t.session
                            .as_ref()
                            // Blocks on that screen must not run where this text lands.
                            .map(|s| messaging::neutralize(&s.tail_text(lines.clamp(1, 2000))))
                            .unwrap_or_default(),
                    )
                }
                Err(e) => Response::err(e),
            },
            Op::Send { to, all, body, enter } => {
                if body.trim().is_empty() {
                    return Some(Response::err("the message is empty"));
                }
                let targets: Result<Vec<usize>, String> = if all {
                    Ok((0..titles.len()).filter(|&i| i != ti).collect())
                } else {
                    to.iter().map(|q| resolve(q)).collect()
                };
                let targets = match targets {
                    Ok(t) => t,
                    Err(e) => return Some(Response::err(e)),
                };
                if targets.contains(&ti) {
                    return Some(Response::err("you can't send a message to your own tab"));
                }
                if targets.is_empty() {
                    return Some(Response::err("there are no other tabs in this workspace"));
                }
                let mut out = vec![];
                for i in targets {
                    let to_id = self.workspaces[wi].tabs[i].id;
                    let st = self.enqueue_message(wi, Some(req.caller_tab), to_id, body.clone(), enter, false);
                    let why = (st == MsgState::Queued)
                        .then(|| self.workspaces[wi].wait_reason(to_id))
                        .flatten()
                        .map(|w| format!(" — now {w}"))
                        .unwrap_or_default();
                    out.push(format!("→ {} {}: {}{why}", i + 1, titles[i], st.describe()));
                }
                Response::ok(out.join("\n"))
            }
            Op::Messages { last } => {
                let ws = &self.workspaces[wi];
                let skip = ws.messages.len().saturating_sub(last);
                let lines: Vec<String> = ws.messages[skip..]
                    .iter()
                    .map(|m| {
                        let first = m.body.lines().next().unwrap_or("");
                        let from = m.reply_to.clone().unwrap_or_else(|| "user".into());
                        let kind = match m.kind {
                            MsgKind::Plain => String::new(),
                            MsgKind::Question => "question: ".into(),
                            MsgKind::Answer(q) => format!("answer to #{q}: "),
                        };
                        format!(
                            "#{} {} {from} → {} [{}] {kind}{}",
                            m.id,
                            ago(m.created),
                            m.to_label,
                            m.state.describe(),
                            first.chars().take(100).collect::<String>()
                        )
                    })
                    .collect();
                Response::ok(if lines.is_empty() {
                    "(no messages yet)".into()
                } else {
                    lines.join("\n")
                })
            }
            Op::NoteSet { key, value } => {
                let key = key.trim().to_string();
                if key.is_empty() {
                    return Some(Response::err("the note needs a key"));
                }
                self.workspaces[wi].notes.insert(key.clone(), value);
                self.mark_state_dirty();
                Response::ok(format!("saved note '{key}'"))
            }
            Op::NoteGet { key } => {
                let notes = &self.workspaces[wi].notes;
                match notes.get(key.trim()) {
                    Some(v) => Response::ok(v.clone()),
                    None if notes.is_empty() => Response::err(format!("no note '{key}' (there are no notes yet)")),
                    None => Response::err(format!(
                        "no note '{key}' (notes: {})",
                        notes.keys().cloned().collect::<Vec<_>>().join(", ")
                    )),
                }
            }
            Op::NoteList => {
                let notes = &self.workspaces[wi].notes;
                if notes.is_empty() {
                    Response::ok("(no notes yet; add one with: aiparty note set <key> \"<value>\")")
                } else {
                    Response::ok(
                        notes
                            .iter()
                            .map(|(k, v)| {
                                let first = v.lines().next().unwrap_or("");
                                let more = if v.lines().count() > 1 { " …" } else { "" };
                                format!("{k}: {first}{more}")
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                }
            }
            Op::NoteRm { key } => {
                if self.workspaces[wi].notes.remove(key.trim()).is_some() {
                    self.mark_state_dirty();
                    Response::ok(format!("deleted note '{key}'"))
                } else {
                    Response::err(format!("no note '{key}'"))
                }
            }
            Op::Wait { tab, timeout_s } => match resolve(&tab) {
                Ok(i) => {
                    let target = self.workspaces[wi].tabs[i].id;
                    if i == ti {
                        return Some(Response::err("you can't wait for your own tab"));
                    }
                    if let Some(msg) = self.wait_done(target) {
                        Response::ok(msg)
                    } else {
                        self.waiters.push(Waiter {
                            target,
                            deadline: Instant::now() + Duration::from_secs(timeout_s.min(MAX_WAIT_SECS)),
                            reply: reply.clone(),
                        });
                        return None;
                    }
                }
                Err(e) => Response::err(e),
            },
            op => return self.handle_collab(wi, ti, op, reply),
        };
        Some(r)
    }
}
