//! Settings screen: categories on the left, options on the right.
//! Every change is applied immediately and written to config.toml.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph, Wrap};

use super::dialogs::ProfileEditorState;
use super::input::TextInput;
use super::roles::{self, RolesState};
use crate::action::Action;
use crate::app::{App, Mode, ModeResult};
use crate::config::{AgentProfile, BorderStyle};
use crate::keymap::{Chord, Keymap};

pub const CATEGORIES: [&str; 7] = [
    "General",
    "Notifications",
    "Messaging",
    "Appearance",
    "Agent profiles",
    "Roles",
    "Keybindings",
];

/// This category has its own list and keys (`ui/roles.rs`).
const ROLES: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    DefaultShell,
    DefaultDir,
    RestoreSession,
    ConfirmClose,
    Scrollback,
    Desktop,
    Bell,
    Toasts,
    OnNeedsInput,
    OnFinished,
    FinishedMinSecs,
    OnCrash,
    NotifyVisible,
    Cooldown,
    TestNotification,
    Theme,
    Border,
    AsciiIcons,
    Logo,
    StatusBar,
    BackdropDim,
    FlashAttention,
    TerminalTitle,
    MsgEnabled,
    MsgApproval,
    MsgBriefing,
    MsgToast,
    MsgDetect,
    Profile(usize),
    AddProfile,
    Key(Action),
}

#[derive(Default)]
pub struct SettingsState {
    pub category: usize,
    pub item: usize,
    pub right: bool,
    pub editing: Option<TextInput>,
    pub capturing: bool,
    pub roles: RolesState,
}

impl SettingsState {
    /// Opened at the roles.
    pub fn at_roles() -> SettingsState {
        SettingsState {
            category: ROLES,
            right: true,
            ..Default::default()
        }
    }

    pub fn paste(&mut self, text: &str) {
        match &mut self.editing {
            Some(i) => i.insert_str(text.lines().next().unwrap_or("")),
            None => self.roles.paste(text),
        }
    }
}

pub fn items(app: &App, category: usize) -> Vec<Item> {
    use Item::*;
    match category {
        0 => vec![DefaultShell, DefaultDir, RestoreSession, ConfirmClose, Scrollback],
        1 => vec![
            Desktop,
            Bell,
            Toasts,
            OnNeedsInput,
            OnFinished,
            FinishedMinSecs,
            OnCrash,
            NotifyVisible,
            Cooldown,
            TestNotification,
        ],
        2 => vec![MsgEnabled, MsgApproval, MsgBriefing, MsgDetect, MsgToast],
        3 => vec![
            Theme,
            Border,
            AsciiIcons,
            Logo,
            StatusBar,
            BackdropDim,
            FlashAttention,
            TerminalTitle,
        ],
        4 => {
            let mut v: Vec<Item> = (0..app.cfg.profiles.len()).map(Profile).collect();
            v.push(AddProfile);
            v
        }
        ROLES => vec![],
        _ => Action::bindable().into_iter().map(Key).collect(),
    }
}

fn item_label(app: &App, item: Item) -> String {
    use Item::*;
    match item {
        DefaultShell => "Default shell".into(),
        DefaultDir => "Default workspace directory".into(),
        RestoreSession => "Restore session on start".into(),
        ConfirmClose => "Confirm before closing a running agent".into(),
        Scrollback => "Scrollback lines (new tabs)".into(),
        Desktop => "Desktop notifications".into(),
        Bell => "Terminal bell / OSC 9 / OSC 777".into(),
        Toasts => "In-app toasts".into(),
        OnNeedsInput => "Notify on: needs input".into(),
        OnFinished => "Notify on: task finished".into(),
        FinishedMinSecs => "  …only if it ran longer than".into(),
        OnCrash => "Notify on: agent crashed".into(),
        NotifyVisible => "Notify for the visible tab".into(),
        Cooldown => "Cooldown per tab".into(),
        TestNotification => "[ Send test notification ]".into(),
        Theme => "Theme".into(),
        Border => "Border style".into(),
        AsciiIcons => "ASCII icons (no Unicode symbols)".into(),
        Logo => "Show the logo".into(),
        StatusBar => "Show status bar".into(),
        BackdropDim => "Dim background behind popups".into(),
        FlashAttention => "Flash the frame when a tab needs you".into(),
        TerminalTitle => "Show status in the terminal title".into(),
        MsgEnabled => "Tabs can message each other".into(),
        MsgApproval => "Require my approval for messages".into(),
        MsgBriefing => "Brief agents at startup".into(),
        MsgToast => "Toast when a message is delivered".into(),
        MsgDetect => "Detect agents started from a shell".into(),
        Profile(i) => app
            .cfg
            .profiles
            .get(i)
            .map(|p| format!("{} {}", p.icon, p.name))
            .unwrap_or_default(),
        AddProfile => "[ + Add profile ]".into(),
        Key(a) => a.description(),
    }
}

enum Value {
    Toggle(bool),
    Choice(String),
    Text(String),
    None,
}

fn item_value(app: &App, item: Item) -> Value {
    use Item::*;
    let c = &app.cfg;
    let n = &c.notifications;
    match item {
        DefaultShell => Value::Text(if c.general.default_shell.is_empty() {
            format!("$SHELL ({})", c.shell())
        } else {
            c.general.default_shell.clone()
        }),
        DefaultDir => Value::Text(if c.general.default_workspace_dir.is_empty() {
            "(launch directory)".into()
        } else {
            c.general.default_workspace_dir.clone()
        }),
        RestoreSession => Value::Toggle(c.general.restore_session),
        ConfirmClose => Value::Toggle(c.general.confirm_close_running),
        Scrollback => Value::Choice(format!("{}", c.general.scrollback_lines)),
        Desktop => Value::Toggle(n.desktop),
        Bell => Value::Toggle(n.bell),
        Toasts => Value::Toggle(n.toasts),
        OnNeedsInput => Value::Toggle(n.on_needs_input),
        OnFinished => Value::Toggle(n.on_finished),
        FinishedMinSecs => Value::Choice(format!("{}s", n.finished_min_secs)),
        OnCrash => Value::Toggle(n.on_crash),
        NotifyVisible => Value::Toggle(n.notify_visible_tab),
        Cooldown => Value::Choice(format!("{}s", n.cooldown_secs)),
        Theme => Value::Choice(if app.theme.is_light() {
            format!("{} (light)", c.theme)
        } else {
            c.theme.clone()
        }),
        Border => Value::Choice(c.appearance.border_style.name().into()),
        AsciiIcons => Value::Toggle(c.appearance.ascii_icons),
        Logo => Value::Toggle(c.appearance.show_logo),
        StatusBar => Value::Toggle(c.appearance.show_status_bar),
        FlashAttention => Value::Toggle(c.appearance.flash_attention),
        TerminalTitle => Value::Toggle(c.appearance.terminal_title),
        BackdropDim => Value::Choice(match c.appearance.backdrop_dim {
            0 => "off".into(),
            v => format!("{v}%"),
        }),
        MsgEnabled => Value::Toggle(c.messaging.enabled),
        MsgApproval => Value::Toggle(c.messaging.require_approval),
        MsgBriefing => Value::Toggle(c.messaging.briefing),
        MsgToast => Value::Toggle(c.messaging.toast_on_delivery),
        MsgDetect => Value::Toggle(c.messaging.detect_agents),
        Profile(i) => Value::Text(
            c.profiles
                .get(i)
                .map(|p| {
                    if p.command.is_empty() {
                        "(default shell)".into()
                    } else {
                        format!("{} {}", p.command, p.args.join(" ")).trim().to_string()
                    }
                })
                .unwrap_or_default(),
        ),
        Key(a) => Value::Text(app.keymap.hint(a)),
        TestNotification | AddProfile => Value::None,
    }
}

fn toggle(app: &mut App, item: Item) -> bool {
    use Item::*;
    let c = &mut app.cfg;
    let n = &mut c.notifications;
    let slot = match item {
        RestoreSession => &mut c.general.restore_session,
        ConfirmClose => &mut c.general.confirm_close_running,
        Desktop => &mut n.desktop,
        Bell => &mut n.bell,
        Toasts => &mut n.toasts,
        OnNeedsInput => &mut n.on_needs_input,
        OnFinished => &mut n.on_finished,
        OnCrash => &mut n.on_crash,
        NotifyVisible => &mut n.notify_visible_tab,
        AsciiIcons => &mut c.appearance.ascii_icons,
        Logo => &mut c.appearance.show_logo,
        StatusBar => &mut c.appearance.show_status_bar,
        FlashAttention => &mut c.appearance.flash_attention,
        TerminalTitle => &mut c.appearance.terminal_title,
        MsgEnabled => &mut c.messaging.enabled,
        MsgApproval => &mut c.messaging.require_approval,
        MsgBriefing => &mut c.messaging.briefing,
        MsgToast => &mut c.messaging.toast_on_delivery,
        MsgDetect => &mut c.messaging.detect_agents,
        _ => return false,
    };
    *slot = !*slot;
    app.config_changed();
    true
}

fn step(v: u64, delta: i32, step: u64, min: u64, max: u64) -> u64 {
    if delta > 0 {
        (v + step).min(max)
    } else {
        v.saturating_sub(step).max(min)
    }
}

/// ←/→ on an item. Returns true if the item is adjustable.
fn adjust(app: &mut App, item: Item, delta: i32) -> bool {
    use Item::*;
    match item {
        Scrollback => {
            app.cfg.general.scrollback_lines =
                step(app.cfg.general.scrollback_lines as u64, delta, 1000, 0, 100_000) as usize;
        }
        FinishedMinSecs => {
            app.cfg.notifications.finished_min_secs = step(app.cfg.notifications.finished_min_secs, delta, 5, 0, 3600)
        }
        BackdropDim => {
            app.cfg.appearance.backdrop_dim = step(app.cfg.appearance.backdrop_dim as u64, delta, 10, 0, 80) as u8
        }
        Cooldown => app.cfg.notifications.cooldown_secs = step(app.cfg.notifications.cooldown_secs, delta, 5, 0, 3600),
        Theme => {
            let names: Vec<String> = app.themes.iter().map(|t| t.name.clone()).collect();
            let cur = names.iter().position(|n| *n == app.cfg.theme).unwrap_or(0) as i32;
            let next = (cur + delta).rem_euclid(names.len() as i32) as usize;
            app.cfg.theme = names[next].clone();
        }
        Border => {
            let all = BorderStyle::ALL;
            let cur = all
                .iter()
                .position(|b| *b == app.cfg.appearance.border_style)
                .unwrap_or(0) as i32;
            app.cfg.appearance.border_style = all[(cur + delta).rem_euclid(all.len() as i32) as usize];
        }
        _ => return toggle(app, item),
    }
    app.config_changed();
    true
}

pub fn handle_key(app: &mut App, s: &mut SettingsState, key: KeyEvent) -> ModeResult {
    let list = items(app, s.category);
    s.item = s.item.min(list.len().saturating_sub(1));
    let current = list.get(s.item).copied();

    // Capturing a new key binding.
    if s.capturing {
        s.capturing = false;
        if key.code == KeyCode::Esc {
            return ModeResult::Keep;
        }
        if let Some(Item::Key(a)) = current {
            let chord = Chord::from_event(&key);
            app.cfg.keys.insert(a.name(), chord.to_config());
            app.config_changed();
        }
        return ModeResult::Keep;
    }

    // Inline text editing.
    if let Some(input) = &mut s.editing {
        match key.code {
            KeyCode::Esc => s.editing = None,
            KeyCode::Enter => {
                let v = input.value.trim().to_string();
                match current {
                    Some(Item::DefaultShell) => app.cfg.general.default_shell = v,
                    Some(Item::DefaultDir) => app.cfg.general.default_workspace_dir = v,
                    _ => {}
                }
                s.editing = None;
                app.config_changed();
            }
            KeyCode::Tab => {
                if matches!(current, Some(Item::DefaultDir)) {
                    if let Some(c) = super::input::complete_dir(&input.value) {
                        input.set(c);
                    }
                }
            }
            _ => {
                input.handle(&key);
            }
        }
        return ModeResult::Keep;
    }

    let on_roles = s.category == ROLES && s.right;
    if on_roles && s.roles.is_busy() {
        return roles::handle_key(app, &mut s.roles, key);
    }

    if app.keymap.lookup(&key) == Some(Action::Settings) {
        return ModeResult::Close;
    }

    if on_roles {
        if matches!(
            key.code,
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h')
        ) {
            s.right = false;
            return ModeResult::Keep;
        }
        return roles::handle_key(app, &mut s.roles, key);
    }

    if !s.right {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return ModeResult::Close,
            KeyCode::Up | KeyCode::Char('k') => {
                s.category = s.category.saturating_sub(1);
                s.item = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                s.category = (s.category + 1).min(CATEGORIES.len() - 1);
                s.item = 0;
            }
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter | KeyCode::Tab => s.right = true,
            _ => {}
        }
        return ModeResult::Keep;
    }

    let Some(item) = current else {
        s.right = false;
        return ModeResult::Keep;
    };
    match key.code {
        KeyCode::Esc => return ModeResult::Close,
        KeyCode::Tab | KeyCode::BackTab => s.right = false,
        KeyCode::Up | KeyCode::Char('k') => s.item = s.item.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => s.item = (s.item + 1).min(list.len().saturating_sub(1)),
        KeyCode::Home => s.item = 0,
        KeyCode::End => s.item = list.len().saturating_sub(1),
        KeyCode::Left | KeyCode::Char('h') => {
            if !adjust(app, item, -1) {
                s.right = false;
            }
        }
        KeyCode::Right | KeyCode::Char('l') => {
            adjust(app, item, 1);
        }
        KeyCode::Enter | KeyCode::Char(' ') => match item {
            Item::DefaultShell => s.editing = Some(TextInput::new(app.cfg.general.default_shell.clone())),
            Item::DefaultDir => s.editing = Some(TextInput::new(app.cfg.general.default_workspace_dir.clone())),
            Item::TestNotification => app.do_action(Action::TestNotification),
            Item::Profile(i) => {
                let p = app.cfg.profiles[i].clone();
                return ModeResult::Push(Mode::ProfileEditor(ProfileEditorState::new(Some(i), &p)));
            }
            Item::AddProfile => {
                // New profiles start with the default approval/trust prompt patterns.
                let p = AgentProfile {
                    idle_patterns: vec![crate::config::APPROVAL_PATTERNS.join("|")],
                    ..Default::default()
                };
                return ModeResult::Push(Mode::ProfileEditor(ProfileEditorState::new(None, &p)));
            }
            Item::Key(_) => s.capturing = true,
            other => {
                adjust(app, other, 1);
            }
        },
        KeyCode::Char('d') | KeyCode::Delete | KeyCode::Backspace => match item {
            Item::Profile(i) if app.cfg.profiles.len() > 1 => {
                app.cfg.profiles.remove(i);
                app.config_changed();
            }
            Item::Key(a) => {
                app.cfg.keys.remove(&a.name());
                app.config_changed();
            }
            Item::DefaultShell => {
                app.cfg.general.default_shell.clear();
                app.config_changed();
            }
            Item::DefaultDir => {
                app.cfg.general.default_workspace_dir.clear();
                app.config_changed();
            }
            _ => {}
        },
        _ => {}
    }
    ModeResult::Keep
}

pub fn hints(app: &App, s: &SettingsState) -> Vec<crate::ui::Hint> {
    use crate::ui::hints as h;
    let list = items(app, s.category);
    let item = list.get(s.item.min(list.len().saturating_sub(1))).copied();
    if s.capturing {
        return h(&[("any key", "bind"), ("Esc", "cancel")]);
    }
    if s.editing.is_some() {
        if item == Some(Item::DefaultDir) {
            return h(&[("Enter", "save"), ("Tab", "complete"), ("Esc", "cancel")]);
        }
        return h(&[("Enter", "save"), ("Esc", "cancel")]);
    }
    if !s.right {
        return h(&[("↑↓", "category"), ("→/Enter", "options"), ("Esc", "close")]);
    }
    if s.category == ROLES {
        return roles::hints(app, &s.roles);
    }
    let mut v = h(&[("↑↓", "move")]);
    match item {
        Some(Item::Profile(_)) => {
            v.extend(h(&[("Enter", "edit")]));
            if app.cfg.profiles.len() > 1 {
                v.extend(h(&[("d", "delete")]));
            }
        }
        Some(Item::AddProfile) => v.extend(h(&[("Enter", "add")])),
        Some(Item::TestNotification) => v.extend(h(&[("Enter", "send")])),
        Some(Item::Key(a)) => {
            v.extend(h(&[("Enter", "rebind")]));
            if app.cfg.keys.contains_key(&a.name()) {
                v.extend(h(&[("Del", "reset")]));
            }
        }
        Some(Item::DefaultShell | Item::DefaultDir) => v.extend(h(&[("Enter", "edit"), ("Del", "reset")])),
        Some(
            Item::Theme | Item::Border | Item::Scrollback | Item::FinishedMinSecs | Item::Cooldown | Item::BackdropDim,
        ) => v.extend(h(&[("←→", "change")])),
        Some(_) => v.extend(h(&[("Space", "toggle")])),
        None => {}
    }
    v.extend(h(&[("Tab", "categories"), ("Esc", "close")]));
    v
}

pub fn render(f: &mut Frame, app: &App, s: &SettingsState) {
    let t = &app.theme;
    let area = super::overlay_area(crate::ui::overlay_screen(app, f.area()));
    let inner = super::dialog_frame(f, app, area, "Settings", true);
    let [body, footer] = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(inner);
    let [left, right] = Layout::horizontal([Constraint::Length(22), Constraint::Min(20)])
        .spacing(1)
        .areas(body);
    let bt = super::border_type(app.cfg.appearance.border_style);

    // Category sidebar.
    let side_block = Block::bordered()
        .border_type(bt)
        .border_style(Style::new().fg(if s.right { t.border } else { t.border_focused }));
    let cats: Vec<ListItem> = CATEGORIES
        .iter()
        .map(|c| ListItem::new(Line::from(format!(" {c}"))))
        .collect();
    let mut cstate = ListState::default().with_selected(Some(s.category));
    let hl = if s.right {
        Style::new().fg(t.accent).bold()
    } else {
        Style::new().bg(t.selection_bg).fg(t.accent).bold()
    };
    f.render_stateful_widget(
        List::new(cats)
            .style(Style::new().fg(t.fg))
            .highlight_style(hl)
            .highlight_symbol(super::LIST_SYMBOL)
            .block(side_block),
        left,
        &mut cstate,
    );

    if s.category == ROLES {
        roles::render(f, app, &s.roles, body, right, s.right);
        crate::ui::footer(f, t, footer, &hints(app, s));
        return;
    }

    // Options.
    let list = items(app, s.category);
    let sel = s.item.min(list.len().saturating_sub(1));
    let opt_block = Block::bordered()
        .border_type(bt)
        .border_style(Style::new().fg(if s.right { t.border_focused } else { t.border }))
        .title(Span::styled(
            format!(" {} ", CATEGORIES[s.category]),
            Style::new().fg(t.accent).bold(),
        ));
    let opt_inner = opt_block.inner(right);
    f.render_widget(opt_block, right);

    let keymap_conflicts = |a: Action, km: &Keymap| km.conflicts(a);
    let value_col = (opt_inner.width as usize * 55 / 100).max(20);
    let mut lines: Vec<ListItem> = vec![];
    for (i, item) in list.iter().enumerate() {
        let focused = s.right && i == sel;
        let lbl = item_label(app, *item);
        let mut spans = vec![Span::styled(format!(" {lbl}"), Style::new().fg(t.fg))];
        let pad = value_col.saturating_sub(lbl.chars().count() + 1);
        spans.push(Span::raw(" ".repeat(pad)));
        let editing_this = focused && s.editing.is_some();
        match item_value(app, *item) {
            Value::Toggle(on) => spans.push(if on {
                Span::styled("[✓] on", Style::new().fg(t.success).bold())
            } else {
                Span::styled("[ ] off", Style::new().fg(t.muted))
            }),
            Value::Choice(v) => {
                spans.push(Span::styled(
                    "‹ ",
                    Style::new().fg(if focused { t.accent } else { t.muted }),
                ));
                spans.push(Span::styled(v, Style::new().fg(t.fg).bold()));
                spans.push(Span::styled(
                    " ›",
                    Style::new().fg(if focused { t.accent } else { t.muted }),
                ));
            }
            Value::Text(_) if editing_this => {}
            Value::Text(v) => {
                if focused && s.capturing {
                    spans.push(Span::styled("press a key…", Style::new().fg(t.warning).bold().italic()));
                } else {
                    spans.push(Span::styled(v, Style::new().fg(t.muted)));
                }
            }
            Value::None => {}
        }
        if let Item::Key(a) = item {
            let conflicts = keymap_conflicts(*a, &app.keymap);
            if !conflicts.is_empty() {
                let names: Vec<String> = conflicts.iter().map(|c| c.description()).collect();
                spans.push(Span::styled(
                    format!("  ⚠ also: {}", names.join(", ")),
                    Style::new().fg(t.error),
                ));
            } else if app.cfg.keys.contains_key(&a.name()) {
                spans.push(Span::styled("  (custom)", Style::new().fg(t.info)));
            }
        }
        if let Item::Profile(pi) = item {
            if app.cfg.profiles.get(*pi).is_some_and(|p| p.sandboxed) {
                spans.push(Span::styled("  (sandboxed)", Style::new().fg(t.info).italic()));
            }
            if app.cfg.profiles.get(*pi).is_some_and(|p| !p.notify) {
                spans.push(Span::styled("  (no notifications)", Style::new().fg(t.muted).italic()));
            }
        }
        lines.push(ListItem::new(Line::from(spans)));
    }
    let mut state = ListState::default().with_selected(s.right.then_some(sel));
    f.render_stateful_widget(
        List::new(lines)
            .highlight_style(crate::ui::list_highlight(t))
            .highlight_symbol(crate::ui::LIST_SYMBOL),
        opt_inner,
        &mut state,
    );

    // Inline editor on top of the selected row.
    if let Some(input) = &s.editing {
        let row = sel as u16 - state.offset() as u16;
        let x = opt_inner.x + 1 + value_col as u16;
        let r = Rect::new(
            x,
            opt_inner.y + row,
            opt_inner.width.saturating_sub(value_col as u16 + 2),
            1,
        );
        f.render_widget(Block::new().style(Style::new().bg(t.bg)), r);
        input.render(f, r, t, true, "empty = default");
    }

    // Explain messaging.
    if s.category == 2 && opt_inner.height > list.len() as u16 + 8 {
        let y = opt_inner.y + list.len() as u16 + 1;
        let board = app.keymap.hint(Action::MessageBoard);
        let send = app.keymap.hint(Action::SendToTab);
        let text = vec![
            Line::from(Span::styled(
                " Agents in a workspace talk through the `aiparty` command (tabs, send, read, note, wait).",
                Style::new().fg(t.muted),
            )),
            Line::from(Span::styled(
                " Messages are typed into the target tab once it is idle.",
                Style::new().fg(t.muted),
            )),
            Line::from(Span::styled(
                format!(" {board} message board · {send} send a message · each workspace can override approval."),
                Style::new().fg(t.muted),
            )),
        ];
        f.render_widget(
            Paragraph::new(text).wrap(Wrap { trim: false }),
            Rect::new(
                opt_inner.x,
                y,
                opt_inner.width,
                opt_inner.height.saturating_sub(list.len() as u16 + 1),
            ),
        );
    }

    // Theme preview strip in Appearance.
    if s.category == 3 && opt_inner.height > list.len() as u16 + 7 {
        let y = opt_inner.y + list.len() as u16 + 2;
        let swatch = |name: &str, c| {
            vec![
                Span::styled("  ██ ", Style::new().fg(c)),
                Span::styled(name.to_string(), Style::new().fg(t.muted)),
            ]
        };
        let mut spans = vec![Span::styled(" Preview:", Style::new().fg(t.fg).bold())];
        for (n, c) in [
            ("accent", t.accent),
            ("info", t.info),
            ("success", t.success),
            ("warning", t.warning),
            ("error", t.error),
        ] {
            spans.extend(swatch(n, c));
        }
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(opt_inner.x, y, opt_inner.width, 1),
        );
        // The terminal palette used for tab output: normal row, then bright row.
        for (row, range) in [(1u16, 0..8), (2, 8..16)] {
            let mut spans = vec![Span::styled(
                if row == 1 { " Terminal:" } else { "          " },
                Style::new().fg(t.fg).bold(),
            )];
            for i in range {
                spans.push(Span::styled(format!("  {i:>2}"), Style::new().fg(t.muted)));
                spans.push(Span::styled(" ██", Style::new().fg(t.ansi[i])));
            }
            f.render_widget(
                Paragraph::new(Line::from(spans)),
                Rect::new(opt_inner.x, y + 1 + row, opt_inner.width, 1),
            );
        }
        f.render_widget(
            Paragraph::new(Span::styled(
                " Tip: drop custom themes into ~/.config/aiparty/themes/*.toml",
                Style::new().fg(t.muted).italic(),
            )),
            Rect::new(opt_inner.x, y + 5, opt_inner.width, 1),
        );
    }

    crate::ui::footer(f, t, footer, &hints(app, s));
}
