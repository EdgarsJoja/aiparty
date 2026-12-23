//! The agent profile editor (Settings → Agent profiles).

use super::*;

pub struct ProfileEditorState {
    /// None = adding a new profile.
    pub index: Option<usize>,
    pub fields: [TextInput; 6],
    pub notify: bool,
    /// None = automatic (based on the command).
    pub briefing: Option<BriefingMode>,
    pub message_header: Option<bool>,
    pub sandboxed: bool,
    /// 0..6 = text fields, 6 notify, 7 briefing mode, 8 message header
    pub focus: usize,
    pub error: Option<String>,
}

const PROFILE_FIELDS: [(&str, &str); 6] = [
    ("Name", "e.g. claude"),
    ("Command", "empty = default shell"),
    ("Arguments", "space separated"),
    ("Icon", "one character"),
    ("Needs-input pattern (regex)", "e.g. Do you want to|\\(y/n\\)"),
    (
        "Briefing args ({briefing} = the text)",
        "empty = default for this agent",
    ),
];
const NOTIFY_STOP: usize = 6;
const BRIEFING_STOP: usize = 7;
const HEADER_STOP: usize = 8;
const SANDBOX_STOP: usize = 9;

fn cycle_briefing(v: Option<BriefingMode>, back: bool) -> Option<BriefingMode> {
    let order = [
        None,
        Some(BriefingMode::Args),
        Some(BriefingMode::FirstMessage),
        Some(BriefingMode::None),
    ];
    let i = order.iter().position(|o| *o == v).unwrap_or(0);
    order[if back {
        (i + order.len() - 1) % order.len()
    } else {
        (i + 1) % order.len()
    }]
}

impl ProfileEditorState {
    pub fn new(index: Option<usize>, p: &AgentProfile) -> ProfileEditorState {
        ProfileEditorState {
            index,
            fields: [
                TextInput::new(&p.name),
                TextInput::new(&p.command),
                TextInput::new(p.args.join(" ")),
                TextInput::new(&p.icon),
                TextInput::new(p.idle_patterns.join("|")),
                TextInput::new(p.briefing_args.join(" ")),
            ],
            notify: p.notify,
            briefing: p.briefing,
            message_header: p.message_header,
            sandboxed: p.sandboxed,
            focus: 0,
            error: None,
        }
    }

    pub fn focused_input(&mut self) -> Option<&mut TextInput> {
        self.fields.get_mut(self.focus)
    }
}

pub fn handle_profile_editor(app: &mut App, s: &mut ProfileEditorState, key: KeyEvent) -> ModeResult {
    let n = SANDBOX_STOP + 1;
    let toggle_keys = matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right);
    match key.code {
        KeyCode::Esc => return ModeResult::Close,
        KeyCode::Tab | KeyCode::Down => s.focus = (s.focus + 1) % n,
        KeyCode::BackTab | KeyCode::Up => s.focus = (s.focus + n - 1) % n,
        _ if toggle_keys && s.focus == NOTIFY_STOP => s.notify = !s.notify,
        _ if toggle_keys && s.focus == SANDBOX_STOP => s.sandboxed = !s.sandboxed,
        _ if toggle_keys && s.focus == BRIEFING_STOP => {
            s.briefing = cycle_briefing(s.briefing, key.code == KeyCode::Left)
        }
        _ if toggle_keys && s.focus == HEADER_STOP => {
            s.message_header = match s.message_header {
                None => Some(true),
                Some(true) => Some(false),
                Some(false) => None,
            }
        }
        KeyCode::Enter => {
            let name = s.fields[0].value.trim().to_string();
            if name.is_empty() {
                s.error = Some("name is required".into());
                s.focus = 0;
                return ModeResult::Keep;
            }
            if app
                .cfg
                .profiles
                .iter()
                .enumerate()
                .any(|(i, p)| Some(i) != s.index && p.name == name)
            {
                s.error = Some("a profile with this name exists".into());
                s.focus = 0;
                return ModeResult::Keep;
            }
            let pattern = s.fields[4].value.trim().to_string();
            if let Err(e) = regex::Regex::new(&pattern) {
                s.error = Some(format!("invalid regex: {}", e.to_string().lines().last().unwrap_or("")));
                s.focus = 4;
                return ModeResult::Keep;
            }
            let base = s
                .index
                .and_then(|i| app.cfg.profiles.get(i).cloned())
                .unwrap_or_default();
            let old_name = base.name.clone();
            let p = AgentProfile {
                name: name.clone(),
                command: s.fields[1].value.trim().to_string(),
                args: s.fields[2].value.split_whitespace().map(String::from).collect(),
                icon: s.fields[3]
                    .value
                    .trim()
                    .chars()
                    .next()
                    .map(String::from)
                    .unwrap_or_else(|| "◇".into()),
                idle_patterns: if pattern.is_empty() { vec![] } else { vec![pattern] },
                notify: s.notify,
                env: base.env,
                briefing: s.briefing,
                briefing_args: s.fields[5].value.split_whitespace().map(String::from).collect(),
                resume_args: base.resume_args,
                message_header: s.message_header,
                sandboxed: s.sandboxed,
            };
            match s.index {
                Some(i) => {
                    app.cfg.profiles[i] = p;
                    // Keep existing tabs pointing at the renamed profile.
                    if old_name != name {
                        for w in &mut app.workspaces {
                            for t in &mut w.tabs {
                                if t.profile == old_name {
                                    t.profile = name.clone();
                                    if !t.custom_title {
                                        t.title = name.clone();
                                    }
                                }
                            }
                        }
                        app.mark_state_dirty();
                    }
                }
                None => app.cfg.profiles.push(p),
            }
            app.config_changed();
            return ModeResult::Close;
        }
        _ => {
            if let Some(i) = s.focused_input() {
                i.handle(&key);
                s.error = None;
            }
        }
    }
    ModeResult::Keep
}

pub fn render_profile_editor(f: &mut Frame, app: &App, s: &ProfileEditorState) {
    let t = &app.theme;
    let title = if s.index.is_some() {
        "Edit profile"
    } else {
        "New profile"
    };
    let area = crate::ui::centered(crate::ui::overlay_screen(app, f.area()), 66, 28);
    let inner = crate::ui::dialog_frame(f, app, area, title, true);
    let mut constraints: Vec<Constraint> = PROFILE_FIELDS.iter().map(|_| Constraint::Length(3)).collect();
    constraints.extend([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ]);
    let rows = Layout::vertical(constraints).split(inner);
    for (i, (name, ph)) in PROFILE_FIELDS.iter().enumerate() {
        field(f, app, rows[i], name, &s.fields[i], s.focus == i, ph);
    }
    let check = if s.notify { "[✓]" } else { "[ ]" };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                if s.focus == NOTIFY_STOP { "▌ " } else { "  " },
                Style::new().fg(t.accent),
            ),
            Span::styled(
                format!("{check} "),
                Style::new().fg(if s.notify { t.success } else { t.muted }).bold(),
            ),
            label(app, "Send notifications for this profile", s.focus == NOTIFY_STOP),
        ])),
        rows[6],
    );
    // Show what "automatic" resolves to for the command being edited.
    let preview = AgentProfile {
        command: s.fields[1].value.clone(),
        sandboxed: s.sandboxed,
        ..Default::default()
    };
    let briefing = match s.briefing {
        None => format!("auto ({})", preview.briefing_mode().name()),
        Some(m) => m.name().to_string(),
    };
    f.render_widget(
        Paragraph::new(choice_line(
            app,
            s.focus == BRIEFING_STOP,
            "Brief agent about other tabs: ",
            briefing,
        )),
        rows[7],
    );
    let header = match s.message_header {
        None => format!("auto ({})", if preview.message_header() { "on" } else { "off" }),
        Some(true) => "on".into(),
        Some(false) => "off".into(),
    };
    f.render_widget(
        Paragraph::new(choice_line(
            app,
            s.focus == HEADER_STOP,
            "\"[aiparty] Message from…\" header: ",
            header,
        )),
        rows[8],
    );
    let check = if s.sandboxed { "[✓]" } else { "[ ]" };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                if s.focus == SANDBOX_STOP { "▌ " } else { "  " },
                Style::new().fg(t.accent),
            ),
            Span::styled(
                format!("{check} "),
                Style::new().fg(if s.sandboxed { t.success } else { t.muted }).bold(),
            ),
            label(
                app,
                "Sandboxed: can't run `aiparty` (talks via [[aiparty]] blocks)",
                s.focus == SANDBOX_STOP,
            ),
        ])),
        rows[9],
    );
    error_line(f, app, rows[10], &s.error);
    crate::ui::footer(f, t, rows[12], &profile_editor_hints(s));
}

pub fn profile_editor_hints(s: &ProfileEditorState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    let mut v = match s.focus {
        NOTIFY_STOP | SANDBOX_STOP => h(&[("Space", "toggle")]),
        BRIEFING_STOP | HEADER_STOP => h(&[("←→", "change")]),
        _ => vec![],
    };
    v.extend(h(&[("Tab/↑↓", "field"), ("Enter", "save"), ("Esc", "cancel")]));
    v
}
