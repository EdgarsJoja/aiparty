use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use color_eyre::eyre::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind};
use ratatui::layout::Rect;
use ratatui::style::Color;
use regex::Regex;

use crate::Cli;
use crate::action::Action;
use crate::config::Config;
use crate::event::{AppEvent, TabId, spawn_input_thread};
use crate::keymap::{Keymap, key_to_bytes};
use crate::model::{Tab, Workspace};
use crate::notify::{Level, Notifier, NotifyKind, Request};
use crate::persistence::{self, SavedState};
use crate::pty::status::{StatusInput, detect};
use crate::pty::{AgentStatus, PtySession, SpawnSpec};
use crate::theme::Theme;
use crate::ui::dialogs::{
    ConfirmAction, ConfirmState, NewTabState, ProfileEditorState, RenameState, WorkspaceFormState,
};
use crate::ui::dir_picker::{self, DirPickerState};
use crate::ui::help::HelpState;
use crate::ui::manager::ManagerState;
use crate::ui::palette::PaletteState;
use crate::ui::settings::SettingsState;
use crate::ui::{self, dialogs, help, manager, palette, settings};

/// Overlays, stacked: the last one receives input.
pub enum Mode {
    Manager(ManagerState),
    Settings(SettingsState),
    Palette(PaletteState),
    Help(HelpState),
    NewTab(NewTabState),
    WorkspaceForm(WorkspaceFormState),
    DirPicker(DirPickerState),
    Rename(RenameState),
    Confirm(ConfirmState),
    ProfileEditor(ProfileEditorState),
}

impl Mode {
    /// Receive a folder chosen in the directory picker opened from this dialog.
    pub fn set_picked_dir(&mut self, path: &std::path::Path) {
        match self {
            Mode::NewTab(s) => s.set_picked_dir(path),
            Mode::WorkspaceForm(s) => s.set_picked_dir(path),
            _ => {}
        }
    }
}

#[allow(clippy::large_enum_variant)]
/// What a mode's key handler wants done with the mode afterwards.
pub enum ModeResult {
    Keep,
    Close,
    /// Close every overlay.
    CloseAll,
    /// Keep this mode and open another on top of it.
    Push(Mode),
}

const FRAME: Duration = Duration::from_millis(16);
const TICK: Duration = Duration::from_millis(100);

pub struct App {
    pub cfg: Config,
    config_path: PathBuf,
    pub themes: Vec<Theme>,
    pub theme: Theme,
    pub keymap: Keymap,
    pub workspaces: Vec<Workspace>,
    pub active_ws: usize,
    pub modes: Vec<Mode>,
    pub passthrough: bool,
    pub notifier: Notifier,
    pub tick: u64,
    tx: Sender<AppEvent>,
    rx: Option<Receiver<AppEvent>>,
    next_id: TabId,
    pane: (u16, u16),
    screen: Rect,
    should_quit: bool,
    dirty: bool,
    state_dirty: Option<Instant>,
    regex_cache: HashMap<String, Vec<Regex>>,
    pub launch_dir: PathBuf,
}

impl App {
    pub fn new(
        cfg: Config,
        config_path: PathBuf,
        state: Option<SavedState>,
        cli: &Cli,
        terminal: &DefaultTerminal,
    ) -> Result<App> {
        let themes = crate::theme::load_all(config_path.parent());
        let theme = themes
            .iter()
            .find(|t| t.name == cfg.theme)
            .cloned()
            .unwrap_or_else(|| themes[0].clone());
        let keymap = Keymap::new(&cfg.keys);
        let size = terminal.size()?;
        let (tx, rx) = channel();
        let launch_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let mut app = App {
            cfg,
            config_path,
            themes,
            theme,
            keymap,
            workspaces: vec![],
            active_ws: 0,
            modes: vec![],
            passthrough: false,
            notifier: Notifier::default(),
            tick: 0,
            tx,
            rx: Some(rx),
            next_id: 1,
            pane: (24, 80),
            screen: Rect::new(0, 0, size.width, size.height),
            should_quit: false,
            dirty: true,
            state_dirty: None,
            regex_cache: HashMap::new(),
            launch_dir,
        };
        app.compute_pane();
        app.rebuild_regex_cache();

        if let Some(state) = state {
            for sw in state.workspaces {
                let mut ws = Workspace::new(&sw.name, sw.root_dir);
                ws.created_at = sw.created_at;
                for st in sw.tabs {
                    let mut tab = Tab::new(app.alloc_id(), &st.profile, st.cwd);
                    tab.title = st.title;
                    tab.custom_title = st.custom_title;
                    app.start_session(&mut tab);
                    ws.tabs.push(tab);
                }
                ws.active_tab = sw.active_tab;
                ws.clamp_active();
                app.workspaces.push(ws);
            }
            app.active_ws = state.active_workspace.min(app.workspaces.len().saturating_sub(1));
        }

        if let Some(name) = &cli.new_workspace {
            let dir = app.launch_dir.clone();
            let name = app.unique_ws_name(name);
            app.create_workspace(&name, dir, &[app.default_profile()]);
        }
        if let Some(name) = &cli.workspace {
            match app.workspaces.iter().position(|w| &w.name == name) {
                Some(i) => app.active_ws = i,
                None => {
                    let dir = app.launch_dir.clone();
                    app.create_workspace(name, dir, &[app.default_profile()]);
                }
            }
        }
        if app.workspaces.is_empty() {
            let dir = app.default_dir();
            app.create_workspace("default", dir, &[app.default_profile()]);
        }
        if let Some(t) = app.ws_mut().active_mut() {
            t.attention = false;
        }
        Ok(app)
    }

    // ---------------------------------------------------------------- basics

    pub fn ws(&self) -> &Workspace {
        &self.workspaces[self.active_ws]
    }

    pub fn ws_mut(&mut self) -> &mut Workspace {
        &mut self.workspaces[self.active_ws]
    }

    fn alloc_id(&mut self) -> TabId {
        self.next_id += 1;
        self.next_id
    }

    pub fn default_profile(&self) -> String {
        self.cfg
            .profiles
            .first()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "shell".into())
    }

    pub fn default_dir(&self) -> PathBuf {
        let d = self.cfg.general.default_workspace_dir.trim();
        if d.is_empty() {
            self.launch_dir.clone()
        } else {
            ui::input::expand_tilde(d)
        }
    }

    pub fn unique_ws_name(&self, base: &str) -> String {
        if !self.workspaces.iter().any(|w| w.name == base) {
            return base.to_string();
        }
        (2..)
            .map(|i| format!("{base}-{i}"))
            .find(|n| !self.workspaces.iter().any(|w| &w.name == n))
            .unwrap()
    }

    fn compute_pane(&mut self) {
        let l = ui::main_layout(self.screen, self.cfg.appearance.show_status_bar);
        self.pane = (l.pane_inner.height.max(1), l.pane_inner.width.max(1));
    }

    fn resize_all(&mut self) {
        let (rows, cols) = self.pane;
        for ws in &self.workspaces {
            for tab in &ws.tabs {
                if let Some(s) = &tab.session {
                    s.resize(rows, cols);
                }
            }
        }
    }

    pub fn mark_state_dirty(&mut self) {
        self.state_dirty.get_or_insert_with(Instant::now);
    }

    fn rebuild_regex_cache(&mut self) {
        self.regex_cache.clear();
        for p in &self.cfg.profiles {
            let res = p
                .idle_patterns
                .iter()
                .filter(|s| !s.trim().is_empty())
                .filter_map(|s| match Regex::new(s) {
                    Ok(r) => Some(r),
                    Err(e) => {
                        tracing::warn!("profile {}: bad idle pattern: {e}", p.name);
                        None
                    }
                })
                .collect();
            self.regex_cache.insert(p.name.clone(), res);
        }
    }

    /// Persist config and re-derive everything that depends on it.
    pub fn config_changed(&mut self) {
        self.keymap = Keymap::new(&self.cfg.keys);
        if let Some(t) = self.themes.iter().find(|t| t.name == self.cfg.theme) {
            self.theme = t.clone();
        }
        self.rebuild_regex_cache();
        let old = self.pane;
        self.compute_pane();
        if old != self.pane {
            self.resize_all();
        }
        if let Err(e) = self.cfg.save(&self.config_path) {
            tracing::error!("saving config: {e}");
            self.notifier
                .toast("Could not save config", &e.to_string(), Level::Error);
        }
        self.dirty = true;
    }

    // ------------------------------------------------------------- sessions

    fn rgb(c: Color) -> (u8, u8, u8) {
        match c {
            Color::Rgb(r, g, b) => (r, g, b),
            _ => (0, 0, 0),
        }
    }

    pub fn start_session(&mut self, tab: &mut Tab) {
        let profile = self.cfg.profile(&tab.profile).cloned();
        let (program, args, env) = match &profile {
            Some(p) if !p.command.trim().is_empty() => (p.command.trim().to_string(), p.args.clone(), p.env.clone()),
            Some(p) => (self.cfg.shell(), vec![], p.env.clone()),
            None => (self.cfg.shell(), vec![], Default::default()),
        };
        let spec = SpawnSpec {
            program,
            args,
            cwd: tab.cwd.clone(),
            env,
            rows: self.pane.0,
            cols: self.pane.1,
            scrollback: self.cfg.general.scrollback_lines,
            fg_rgb: Self::rgb(self.theme.fg),
            bg_rgb: Self::rgb(self.theme.bg),
        };
        tab.status = AgentStatus::Starting;
        tab.working_since = None;
        match PtySession::spawn(tab.id, &spec, self.tx.clone()) {
            Ok(s) => {
                tab.session = Some(s);
                tab.spawn_error = None;
            }
            Err(e) => {
                tracing::error!("spawn failed: {e}");
                tab.session = None;
                tab.spawn_error = Some(e.to_string());
                tab.status = AgentStatus::Exited(-1);
            }
        }
    }

    pub fn spawn_tab(&mut self, ws: usize, profile: &str, cwd: PathBuf) -> usize {
        let mut tab = Tab::new(self.alloc_id(), profile, cwd);
        self.start_session(&mut tab);
        self.workspaces[ws].tabs.push(tab);
        self.mark_state_dirty();
        self.workspaces[ws].tabs.len() - 1
    }

    pub fn create_workspace(&mut self, name: &str, dir: PathBuf, profiles: &[String]) -> usize {
        self.workspaces.push(Workspace::new(name, dir.clone()));
        let idx = self.workspaces.len() - 1;
        for p in profiles {
            self.spawn_tab(idx, p, dir.clone());
        }
        self.workspaces[idx].active_tab = 0;
        self.active_ws = idx;
        self.mark_state_dirty();
        idx
    }

    pub fn delete_workspace(&mut self, idx: usize) {
        if idx >= self.workspaces.len() {
            return;
        }
        let ws = self.workspaces.remove(idx);
        for t in &ws.tabs {
            self.notifier.forget(t.id);
        }
        drop(ws); // kills sessions
        if self.workspaces.is_empty() {
            let dir = self.default_dir();
            self.workspaces.push(Workspace::new("default", dir));
        }
        if self.active_ws > idx || self.active_ws >= self.workspaces.len() {
            self.active_ws = self.active_ws.saturating_sub(1);
        }
        self.mark_state_dirty();
    }

    fn locate(&self, id: TabId) -> Option<(usize, usize)> {
        self.workspaces
            .iter()
            .enumerate()
            .find_map(|(wi, w)| w.tabs.iter().position(|t| t.id == id).map(|ti| (wi, ti)))
    }

    pub fn close_tab(&mut self, id: TabId) {
        if let Some((wi, ti)) = self.locate(id) {
            let ws = &mut self.workspaces[wi];
            ws.tabs.remove(ti);
            if ws.active_tab > ti {
                ws.active_tab -= 1;
            }
            ws.clamp_active();
            self.notifier.forget(id);
            self.mark_state_dirty();
            self.on_tab_switched();
        }
    }

    pub fn restart_active(&mut self) {
        let ws = self.active_ws;
        let Some(ti) = self.workspaces[ws].active().map(|_| self.workspaces[ws].active_tab) else {
            return;
        };
        let mut tab = std::mem::replace(&mut self.workspaces[ws].tabs[ti], Tab::new(0, "", PathBuf::new()));
        tab.session = None;
        self.start_session(&mut tab);
        self.workspaces[ws].tabs[ti] = tab;
    }

    pub fn switch_workspace(&mut self, idx: usize) {
        if idx < self.workspaces.len() {
            self.active_ws = idx;
            self.on_tab_switched();
        }
    }

    pub fn goto_tab(&mut self, ws: usize, tab: usize) {
        if ws < self.workspaces.len() && tab < self.workspaces[ws].tabs.len() {
            self.active_ws = ws;
            self.workspaces[ws].active_tab = tab;
            self.on_tab_switched();
        }
    }

    fn on_tab_switched(&mut self) {
        if let Some(t) = self.ws_mut().active_mut() {
            t.attention = false;
        }
        self.mark_state_dirty();
        self.dirty = true;
    }

    fn active_session(&self) -> Option<&PtySession> {
        self.ws().active().and_then(|t| t.session.as_ref())
    }

    // ------------------------------------------------------------ main loop

    pub fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let rx = self.rx.take().expect("run called twice");
        spawn_input_thread(self.tx.clone());
        let mut last_draw = Instant::now() - FRAME;
        let mut last_tick = Instant::now();

        while !self.should_quit {
            if self.dirty && last_draw.elapsed() >= FRAME {
                terminal.draw(|f| ui::render(f, self))?;
                self.dirty = false;
                last_draw = Instant::now();
                self.flush_terminal_notifications();
            }

            let until_tick = TICK.saturating_sub(last_tick.elapsed());
            let timeout = if self.dirty {
                FRAME.saturating_sub(last_draw.elapsed()).min(until_tick)
            } else {
                until_tick
            };
            match rx.recv_timeout(timeout) {
                Ok(ev) => {
                    self.handle_event(ev);
                    // Drain whatever else is queued before drawing.
                    for _ in 0..256 {
                        match rx.try_recv() {
                            Ok(ev) => self.handle_event(ev),
                            Err(_) => break,
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if last_tick.elapsed() >= TICK {
                last_tick = Instant::now();
                self.on_tick();
            }
        }
        self.save_state();
        Ok(())
    }

    fn flush_terminal_notifications(&mut self) {
        if self.notifier.pending_terminal.is_empty() {
            return;
        }
        let mut out = std::io::stdout();
        for s in self.notifier.pending_terminal.drain(..) {
            let _ = out.write_all(s.as_bytes());
        }
        let _ = out.flush();
    }

    fn save_state(&mut self) {
        let snap = persistence::snapshot(&self.workspaces, self.active_ws);
        if let Err(e) = persistence::save(&snap) {
            tracing::error!("saving state: {e}");
        }
        self.state_dirty = None;
    }

    fn handle_event(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::Input(Event::Key(k)) => {
                if k.kind != KeyEventKind::Release {
                    self.on_key(k);
                    self.dirty = true;
                }
            }
            AppEvent::Input(Event::Paste(s)) => {
                self.on_paste(&s);
                self.dirty = true;
            }
            AppEvent::Input(Event::Resize(w, h)) => {
                self.screen = Rect::new(0, 0, w, h);
                self.compute_pane();
                self.resize_all();
                self.dirty = true;
            }
            AppEvent::Input(_) => {}
            AppEvent::PtyOutput(id) => {
                if let Some((wi, ti)) = self.locate(id) {
                    if let Some(s) = &self.workspaces[wi].tabs[ti].session {
                        s.clear_pending();
                    }
                    let visible = wi == self.active_ws && ti == self.workspaces[wi].active_tab;
                    if visible || matches!(self.modes.last(), Some(Mode::Manager(_))) {
                        self.dirty = true;
                    }
                }
            }
            AppEvent::PtyExit(id, code) => self.on_exit(id, code),
        }
    }

    fn on_exit(&mut self, id: TabId, code: i32) {
        let Some((wi, ti)) = self.locate(id) else { return };
        let visible = wi == self.active_ws && ti == self.workspaces[wi].active_tab;
        let ws_name = self.workspaces[wi].name.clone();
        let tab = &mut self.workspaces[wi].tabs[ti];
        if let Some(s) = &mut tab.session {
            s.exited = true;
        }
        tab.status = AgentStatus::Exited(code);
        tab.working_since = None;
        if code != 0 {
            if !visible {
                tab.attention = true;
            }
            let title = format!("{} exited with code {code}", tab.title);
            let profile_notify = self.cfg.profile(&tab.profile).map(|p| p.notify).unwrap_or(true);
            self.notifier.notify(
                &self.cfg.notifications,
                Request {
                    tab: id,
                    kind: NotifyKind::Crashed,
                    visible,
                    profile_notify,
                    title: &title,
                    body: &format!("in workspace {ws_name}"),
                },
            );
        }
        self.dirty = true;
    }

    fn on_tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        let now = Instant::now();
        let min_run = Duration::from_secs(self.cfg.notifications.finished_min_secs);
        let mut events: Vec<(TabId, NotifyKind, bool, bool, String, String)> = vec![];
        let mut any_working = false;
        let mut changed = false;

        let active_ws = self.active_ws;
        for (wi, ws) in self.workspaces.iter_mut().enumerate() {
            let active_tab = ws.active_tab;
            for (ti, tab) in ws.tabs.iter_mut().enumerate() {
                let Some(s) = &tab.session else { continue };
                if s.exited {
                    continue;
                }
                let patterns = self.regex_cache.get(&tab.profile).map(Vec::as_slice).unwrap_or(&[]);
                let tail = if patterns.is_empty() {
                    String::new()
                } else {
                    s.tail_text(8)
                };
                let old = tab.status;
                let new = detect(&StatusInput {
                    now,
                    last_output: s.last_output(),
                    last_input: tab.last_input,
                    previous: old,
                    tail: &tail,
                    patterns,
                });
                let bell = s.take_bell();
                let visible = wi == active_ws && ti == active_tab;
                let profile_notify = self
                    .cfg
                    .profiles
                    .iter()
                    .find(|p| p.name == tab.profile)
                    .map(|p| p.notify)
                    .unwrap_or(true);
                let body = format!("in workspace {}", ws.name);

                let mut kind = None;
                if new != old {
                    changed = true;
                    if new == AgentStatus::Working {
                        tab.working_since = Some(now);
                    } else if old == AgentStatus::Working {
                        let ran = tab
                            .working_since
                            .map(|t| now.saturating_duration_since(t))
                            .unwrap_or_default();
                        if new == AgentStatus::Idle && ran >= min_run {
                            kind = Some((NotifyKind::Finished, format!("{} finished", tab.title)));
                        }
                        tab.working_since = None;
                    }
                    if new == AgentStatus::NeedsInput {
                        kind = Some((NotifyKind::NeedsInput, format!("{} is waiting for input", tab.title)));
                    }
                    tab.status = new;
                }
                if bell && kind.is_none() && new != AgentStatus::Working {
                    kind = Some((NotifyKind::NeedsInput, format!("{} needs attention", tab.title)));
                }
                if let Some((k, title)) = kind {
                    if !visible {
                        tab.attention = true;
                        changed = true;
                    }
                    events.push((tab.id, k, visible, profile_notify, title, body));
                }
                any_working |= tab.status == AgentStatus::Working;
            }
        }

        for (tab, kind, visible, profile_notify, title, body) in events {
            self.notifier.notify(
                &self.cfg.notifications,
                Request {
                    tab,
                    kind,
                    visible,
                    profile_notify,
                    title: &title,
                    body: &body,
                },
            );
            changed = true;
        }
        if self.notifier.expire() {
            changed = true;
        }
        if changed || any_working {
            self.dirty = true;
        }
        if self.state_dirty.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
            self.save_state();
        }
    }

    // ---------------------------------------------------------------- input

    fn on_key(&mut self, key: KeyEvent) {
        if let Some(mode) = self.modes.pop() {
            self.handle_mode_key(mode, key);
            return;
        }
        let action = self.keymap.lookup(&key);
        if self.passthrough {
            if action == Some(Action::TogglePassthrough) {
                self.passthrough = false;
            } else {
                self.forward_key(&key);
            }
            return;
        }
        if let Some(a) = action {
            self.do_action(a);
            return;
        }
        let Some(tab) = self.ws().active() else { return };
        if matches!(tab.status, AgentStatus::Exited(_)) {
            if key.code == KeyCode::Enter {
                self.restart_active();
            }
            return;
        }
        if let Some(s) = self.active_session() {
            if s.scrollback() > 0 {
                s.set_scrollback(0);
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
                    return;
                }
            }
        }
        self.forward_key(&key);
    }

    fn forward_key(&mut self, key: &KeyEvent) {
        let Some(tab) = self.ws_mut().active_mut() else { return };
        let Some(s) = &tab.session else { return };
        let bytes = key_to_bytes(key, s.application_cursor());
        s.write(&bytes);
        tab.last_input = Some(Instant::now());
        tab.attention = false;
    }

    fn on_paste(&mut self, text: &str) {
        if let Some(mode) = self.modes.last_mut() {
            let first_line = text.lines().next().unwrap_or("");
            match mode {
                Mode::Palette(s) => s.input.insert_str(first_line),
                Mode::Manager(s) if s.filtering => s.filter.insert_str(first_line),
                Mode::NewTab(s) => {
                    if let Some(i) = s.focused_input() {
                        i.insert_str(first_line)
                    }
                }
                Mode::WorkspaceForm(s) => {
                    if let Some(i) = s.focused_input() {
                        i.insert_str(first_line)
                    }
                }
                Mode::DirPicker(s) => s.filter.insert_str(first_line),
                Mode::Rename(s) => s.input.insert_str(first_line),
                Mode::ProfileEditor(s) => {
                    if let Some(i) = s.focused_input() {
                        i.insert_str(first_line)
                    }
                }
                Mode::Settings(s) => {
                    if let Some(i) = &mut s.editing {
                        i.insert_str(first_line)
                    }
                }
                _ => {}
            }
            return;
        }
        let Some(s) = self.active_session() else { return };
        let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
        if s.bracketed_paste() {
            s.write(format!("\x1b[200~{normalized}\x1b[201~").as_bytes());
        } else {
            s.write(normalized.as_bytes());
        }
        if let Some(t) = self.ws_mut().active_mut() {
            t.last_input = Some(Instant::now());
        }
    }

    fn handle_mode_key(&mut self, mut mode: Mode, key: KeyEvent) {
        let result = match &mut mode {
            Mode::Manager(s) => manager::handle_key(self, s, key),
            Mode::Settings(s) => settings::handle_key(self, s, key),
            Mode::Palette(s) => palette::handle_key(self, s, key),
            Mode::Help(s) => help::handle_key(self, s, key),
            Mode::NewTab(s) => dialogs::handle_new_tab(self, s, key),
            Mode::WorkspaceForm(s) => dialogs::handle_workspace_form(self, s, key),
            Mode::DirPicker(s) => dir_picker::handle_key(self, s, key),
            Mode::Rename(s) => dialogs::handle_rename(self, s, key),
            Mode::Confirm(s) => dialogs::handle_confirm(self, s, key),
            Mode::ProfileEditor(s) => dialogs::handle_profile_editor(self, s, key),
        };
        match result {
            ModeResult::Keep => self.modes.push(mode),
            ModeResult::Close => {}
            ModeResult::CloseAll => self.modes.clear(),
            ModeResult::Push(new) => {
                self.modes.push(mode);
                self.modes.push(new);
            }
        }
    }

    pub fn do_action(&mut self, action: Action) {
        match action {
            Action::NextTab => {
                self.ws_mut().next_tab();
                self.on_tab_switched();
            }
            Action::PrevTab => {
                self.ws_mut().prev_tab();
                self.on_tab_switched();
            }
            Action::MoveTabLeft => {
                self.ws_mut().move_active(-1);
                self.mark_state_dirty();
            }
            Action::MoveTabRight => {
                self.ws_mut().move_active(1);
                self.mark_state_dirty();
            }
            Action::GotoTab(n) => {
                let ws = self.active_ws;
                self.goto_tab(ws, n as usize - 1);
            }
            Action::NextWorkspace => {
                let n = self.workspaces.len();
                self.switch_workspace((self.active_ws + 1) % n);
            }
            Action::PrevWorkspace => {
                let n = self.workspaces.len();
                self.switch_workspace((self.active_ws + n - 1) % n);
            }
            Action::NewTab => {
                let cwd = self
                    .ws()
                    .active()
                    .map(|t| t.cwd.clone())
                    .unwrap_or_else(|| self.ws().root_dir.clone());
                self.modes.push(Mode::NewTab(NewTabState::new(&cwd)));
            }
            Action::CloseTab => {
                let Some(tab) = self.ws().active() else { return };
                let id = tab.id;
                if tab.is_running() && self.cfg.general.confirm_close_running {
                    let msg = format!("Close '{}'? The running process will be killed.", tab.title);
                    self.modes.push(Mode::Confirm(ConfirmState::new(
                        "Close tab",
                        msg,
                        ConfirmAction::CloseTab(id),
                    )));
                } else {
                    self.close_tab(id);
                }
            }
            Action::RenameTab => {
                let Some(tab) = self.ws().active() else { return };
                let id = tab.id;
                let title = tab.title.clone();
                self.modes.push(Mode::Rename(RenameState::new(id, &title)));
            }
            Action::RestartTab => self.restart_active(),
            Action::WorkspaceManager => self.modes.push(Mode::Manager(ManagerState::new(self.active_ws))),
            Action::NewWorkspace => {
                let st = WorkspaceFormState::new(self);
                self.modes.push(Mode::WorkspaceForm(st));
            }
            Action::EditWorkspace => {
                let st = WorkspaceFormState::edit(self, self.active_ws);
                self.modes.push(Mode::WorkspaceForm(st));
            }
            Action::CommandPalette => {
                let st = PaletteState::new(self);
                self.modes.push(Mode::Palette(st));
            }
            Action::NextNeedsInput => self.jump_to_attention(),
            Action::TogglePassthrough => self.passthrough = !self.passthrough,
            Action::ScrollUp | Action::ScrollDown => {
                let half = (self.pane.0 / 2).max(1) as usize;
                if let Some(s) = self.active_session() {
                    let cur = s.scrollback();
                    let new = if action == Action::ScrollUp {
                        cur + half
                    } else {
                        cur.saturating_sub(half)
                    };
                    s.set_scrollback(new);
                }
            }
            Action::Settings => self.modes.push(Mode::Settings(SettingsState::default())),
            Action::ToggleDnd => {
                self.notifier.dnd = !self.notifier.dnd;
                let msg = if self.notifier.dnd {
                    "Do not disturb: on"
                } else {
                    "Do not disturb: off"
                };
                self.notifier
                    .toast(msg, "badges stay visible in the tab bar", Level::Info);
            }
            Action::Help => self.modes.push(Mode::Help(HelpState::default())),
            Action::Quit => {
                let running: usize = self.workspaces.iter().map(|w| w.running_count()).sum();
                if running > 0 {
                    let msg =
                        format!("Quit aiparty? {running} running process(es) will be stopped. Workspaces are saved.");
                    self.modes
                        .push(Mode::Confirm(ConfirmState::new("Quit", msg, ConfirmAction::Quit)));
                } else {
                    self.should_quit = true;
                }
            }
            Action::TestNotification => {
                self.notifier.notify(
                    &self.cfg.notifications,
                    Request {
                        tab: 0,
                        kind: NotifyKind::Test,
                        visible: false,
                        profile_notify: true,
                        title: "aiparty test notification",
                        body: "notifications are working",
                    },
                );
            }
        }
        self.dirty = true;
    }

    fn jump_to_attention(&mut self) {
        let mut order = vec![];
        let n = self.workspaces.len();
        for k in 0..n {
            let wi = (self.active_ws + k) % n;
            let tabs = self.workspaces[wi].tabs.len();
            for ti in 0..tabs {
                order.push((wi, ti));
            }
        }
        // Start after the current tab.
        let cur = order
            .iter()
            .position(|&(w, t)| w == self.active_ws && t == self.ws().active_tab)
            .unwrap_or(0);
        let shift = (cur + 1).min(order.len());
        order.rotate_left(shift);
        let found = order.into_iter().find(|&(w, t)| {
            let tab = &self.workspaces[w].tabs[t];
            tab.attention || tab.status == AgentStatus::NeedsInput
        });
        match found {
            Some((w, t)) => self.goto_tab(w, t),
            None => self
                .notifier
                .toast("Nothing needs input", "all agents are quiet", Level::Info),
        }
    }

    pub fn confirm(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::CloseTab(id) => self.close_tab(id),
            ConfirmAction::DeleteWorkspace(i) => self.delete_workspace(i),
            ConfirmAction::Quit => self.should_quit = true,
        }
    }

    pub fn rename_tab(&mut self, id: TabId, name: &str) {
        if let Some((wi, ti)) = self.locate(id) {
            let tab = &mut self.workspaces[wi].tabs[ti];
            if name.is_empty() {
                tab.title = tab.profile.clone();
                tab.custom_title = false;
            } else {
                tab.title = name.to_string();
                tab.custom_title = true;
            }
            self.mark_state_dirty();
        }
    }

    /// Rename a workspace and/or change its root. With `move_tabs`, tabs whose
    /// directory was the old root follow it (effective when they restart).
    pub fn update_workspace(&mut self, idx: usize, name: &str, root: PathBuf, move_tabs: bool) {
        let Some(w) = self.workspaces.get_mut(idx) else { return };
        if move_tabs && w.root_dir != root {
            let old = w.root_dir.clone();
            for t in w.tabs.iter_mut().filter(|t| t.cwd == old) {
                t.cwd = root.clone();
            }
        }
        w.name = name.to_string();
        w.root_dir = root;
        self.mark_state_dirty();
        self.dirty = true;
    }

    pub fn set_theme(&mut self, name: &str) {
        if self.themes.iter().any(|t| t.name == name) {
            self.cfg.theme = name.to_string();
            self.config_changed();
        }
    }
}
