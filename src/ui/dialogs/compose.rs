//! Compose a message to other tabs (Alt+X).

use super::*;

const INCLUDE_STEPS: [usize; 6] = [0, 10, 20, 50, 100, 200];

pub struct ComposeState {
    pub ws: usize,
    /// The tab the dialog was opened from (its screen can be included).
    pub source: Option<TabId>,
    /// (tab id, label, selected)
    pub targets: Vec<(TabId, String, bool)>,
    pub list_sel: usize,
    pub input: TextInput,
    /// Index into INCLUDE_STEPS.
    pub include: usize,
    pub immediate: bool,
    /// 0 recipients, 1 message, 2 include lines, 3 delivery
    pub focus: usize,
    pub error: Option<String>,
}

impl ComposeState {
    pub fn new(app: &App) -> ComposeState {
        let ws = app.active_ws;
        let w = &app.workspaces[ws];
        let source = w.active().map(|t| t.id);
        let targets: Vec<(TabId, String, bool)> = w
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| Some(t.id) != source)
            .map(|(i, t)| (t.id, format!("{} {}  ({})", i + 1, t.title, t.profile), false))
            .collect();
        let mut st = ComposeState {
            ws,
            source,
            targets,
            list_sel: 0,
            input: TextInput::default(),
            include: 0,
            immediate: false,
            focus: 0,
            error: None,
        };
        // With a single other tab, preselect it and go straight to the message.
        if st.targets.len() == 1 {
            st.targets[0].2 = true;
            st.focus = 1;
        }
        st
    }

    /// From the user to one tab of workspace `ws` (opened from the overview).
    pub fn to_tab(app: &App, ws: usize, id: TabId) -> ComposeState {
        let w = &app.workspaces[ws];
        let targets: Vec<(TabId, String, bool)> = w
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id, format!("{} {}  ({})", i + 1, t.title, t.profile), t.id == id))
            .collect();
        ComposeState {
            ws,
            source: None,
            list_sel: targets.iter().position(|t| t.2).unwrap_or(0),
            targets,
            input: TextInput::default(),
            include: 0,
            immediate: false,
            focus: 1,
            error: None,
        }
    }

    fn source_title(&self, app: &App) -> Option<String> {
        let id = self.source?;
        app.workspaces
            .get(self.ws)?
            .tabs
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.title.clone())
    }
}

pub fn handle_compose(app: &mut App, s: &mut ComposeState, key: KeyEvent) -> ModeResult {
    const STOPS: usize = 4;
    let toggle_keys = matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right);
    match key.code {
        KeyCode::Esc => return ModeResult::Close,
        KeyCode::Tab => s.focus = (s.focus + 1) % STOPS,
        KeyCode::BackTab => s.focus = (s.focus + STOPS - 1) % STOPS,
        KeyCode::Up if s.focus == 0 && s.list_sel > 0 => s.list_sel -= 1,
        KeyCode::Down if s.focus == 0 && s.list_sel + 1 < s.targets.len() => s.list_sel += 1,
        KeyCode::Char(' ') if s.focus == 0 => {
            if let Some(t) = s.targets.get_mut(s.list_sel) {
                t.2 = !t.2;
                s.error = None;
            }
        }
        KeyCode::Char('a') if s.focus == 0 => {
            let all = s.targets.iter().all(|t| t.2);
            s.targets.iter_mut().for_each(|t| t.2 = !all);
        }
        KeyCode::Left if s.focus == 2 => s.include = s.include.saturating_sub(1),
        KeyCode::Right | KeyCode::Char(' ') if s.focus == 2 => s.include = (s.include + 1).min(INCLUDE_STEPS.len() - 1),
        _ if toggle_keys && s.focus == 3 => s.immediate = !s.immediate,
        KeyCode::Up => s.focus = s.focus.saturating_sub(1),
        KeyCode::Down => s.focus = (s.focus + 1).min(STOPS - 1),
        KeyCode::Enter => {
            let to: Vec<TabId> = s.targets.iter().filter(|t| t.2).map(|t| t.0).collect();
            if to.is_empty() {
                s.error = Some("choose at least one tab (Space)".into());
                s.focus = 0;
                return ModeResult::Keep;
            }
            let mut body = s.input.value.replace(" ⏎ ", "\n").trim().to_string();
            let lines = INCLUDE_STEPS[s.include];
            if lines > 0 {
                let src = s.source.and_then(|id| app.locate(id)).and_then(|(wi, ti)| {
                    let t = &app.workspaces[wi].tabs[ti];
                    t.session.as_ref().map(|ss| (t.title.clone(), ss.tail_text(lines)))
                });
                if let Some((title, text)) = src {
                    if !body.is_empty() {
                        body.push_str("\n\n");
                    }
                    body.push_str(&format!("--- last {lines} lines of tab \"{title}\" ---\n{text}"));
                }
            }
            if body.trim().is_empty() {
                s.error = Some("the message is empty".into());
                s.focus = 1;
                return ModeResult::Keep;
            }
            let n = to.len();
            for id in to {
                app.enqueue_message(s.ws, None, id, body.clone(), true, s.immediate);
            }
            let when = if s.immediate { "now" } else { "when idle" };
            app.notifier.toast(
                "Message queued",
                &format!("to {n} tab{} · delivered {when}", if n == 1 { "" } else { "s" }),
                crate::notify::Level::Info,
            );
            return ModeResult::Close;
        }
        _ => {
            if s.focus == 1 && s.input.handle(&key) {
                s.error = None;
            }
        }
    }
    ModeResult::Keep
}

pub fn render_compose(f: &mut Frame, app: &App, s: &ComposeState) {
    let t = &app.theme;
    let list_h = (s.targets.len().max(1) as u16).min(8);
    let area = crate::ui::centered(crate::ui::overlay_screen(app, f.area()), 72, list_h + 14);
    let inner = crate::ui::dialog_frame(f, app, area, "Send to tabs", true);
    let [
        to_label,
        list_area,
        _,
        msg_area,
        include_area,
        deliver_area,
        _,
        err_area,
        footer,
    ] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(list_h),
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    f.render_widget(
        Paragraph::new(label(app, "To  (Space select, a all)", s.focus == 0)),
        to_label,
    );
    if s.targets.is_empty() {
        f.render_widget(
            Paragraph::new(Span::styled(
                "  There are no other tabs in this workspace.",
                Style::new().fg(t.muted).italic(),
            )),
            list_area,
        );
    } else {
        let items: Vec<ListItem> = s
            .targets
            .iter()
            .map(|(id, name, on)| {
                let check = if *on {
                    Span::styled("  [✓] ", Style::new().fg(t.success).bold())
                } else {
                    Span::styled("  [ ] ", Style::new().fg(t.muted))
                };
                let status = app
                    .locate(*id)
                    .map(|(wi, ti)| crate::messaging::status_name(app.workspaces[wi].tabs[ti].status))
                    .unwrap_or_default();
                ListItem::new(Line::from(vec![
                    check,
                    Span::styled(name.clone(), Style::new().fg(t.fg)),
                    Span::styled(format!("  {status}"), Style::new().fg(t.muted)),
                ]))
            })
            .collect();
        let mut state = ListState::default().with_selected((s.focus == 0).then_some(s.list_sel));
        f.render_stateful_widget(
            List::new(items)
                .highlight_style(crate::ui::list_highlight(t))
                .highlight_symbol(crate::ui::LIST_SYMBOL),
            list_area,
            &mut state,
        );
    }
    field(
        f,
        app,
        msg_area,
        "Message",
        &s.input,
        s.focus == 1,
        "type or paste a message",
    );
    let src = s.source_title(app).unwrap_or_else(|| "this tab".into());
    let lines = INCLUDE_STEPS[s.include];
    let include = if lines == 0 {
        "off".to_string()
    } else {
        format!("last {lines} lines of \"{src}\"")
    };
    f.render_widget(
        Paragraph::new(choice_line(app, s.focus == 2, "Include screen: ", include)),
        include_area,
    );
    let deliver = if s.immediate {
        "now (even if busy)"
    } else {
        "when the tab is idle"
    };
    f.render_widget(
        Paragraph::new(choice_line(app, s.focus == 3, "Deliver: ", deliver.to_string())),
        deliver_area,
    );
    error_line(f, app, err_area, &s.error);
    crate::ui::footer(f, t, footer, &compose_hints(s));
}

pub fn compose_hints(s: &ComposeState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    let mut v = match s.focus {
        0 => h(&[("↑↓", "choose"), ("Space", "pick"), ("a", "all / none")]),
        1 => h(&[("type", "the message")]),
        2 => h(&[("←→", "how many lines")]),
        _ => h(&[("Space/←→", "change")]),
    };
    v.extend(h(&[("Enter", "send"), ("Tab", "next"), ("Esc", "cancel")]));
    v
}
