use std::collections::{BTreeMap, HashMap, HashSet};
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
use crate::config::{BriefingMode, Config};
use crate::event::{AppEvent, TabId, spawn_input_thread};
use crate::ipc::{self, Op, Response};
use crate::keymap::{Keymap, key_to_bytes};
use crate::messaging::{self, EnterStep, Message, MsgState, PendingEnter, Readiness};
use crate::model::{Tab, Workspace, ago};
use crate::notify::{Level, Notifier, NotifyKind, Request};
use crate::persistence::{self, SavedState};
use crate::pty::status::{StatusInput, detect};
use crate::pty::{AgentStatus, PtySession, SpawnSpec};
use crate::theme::Theme;
use crate::ui::board::{self, BoardState};
use crate::ui::dialogs::{
    ChangeAgentState, ComposeState, ConfirmAction, ConfirmState, NewTabState, ProfileEditorState, RenameState,
    WorkspaceFormState,
};
use crate::ui::dir_picker::{self, DirPickerState};
use crate::ui::help::HelpState;
use crate::ui::input::tildify;
use crate::ui::manager::ManagerState;
use crate::ui::overview::{self, OverviewState};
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
    Board(BoardState),
    Compose(ComposeState),
    ChangeAgent(ChangeAgentState),
    Overview(OverviewState),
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

/// A pending `aiparty wait` request.
struct Waiter {
    target: TabId,
    deadline: Instant,
    reply: Sender<Response>,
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
    pub screen: Rect,
    should_quit: bool,
    dirty: bool,
    state_dirty: Option<Instant>,
    regex_cache: HashMap<String, Vec<Regex>>,
    pub launch_dir: PathBuf,
    socket: Option<PathBuf>,
    waiters: Vec<Waiter>,
    next_msg_id: u64,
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
            socket: None,
            waiters: vec![],
            next_msg_id: 0,
        };
        app.compute_pane();
        app.rebuild_regex_cache();
        match ipc::start(app.tx.clone()) {
            Ok(p) => app.socket = Some(p),
            Err(e) => tracing::error!("could not start the control socket: {e}"),
        }

        if let Some(state) = state {
            for sw in state.workspaces {
                let mut ws = Workspace::new(&sw.name, sw.root_dir);
                ws.created_at = sw.created_at;
                ws.notes = sw.notes;
                ws.approval = sw.approval;
                // Tabs start when the workspace is first opened (ensure_started).
                ws.started = false;
                for st in sw.tabs {
                    let mut tab = Tab::new(app.alloc_id(), &st.profile, st.cwd);
                    tab.title = st.title;
                    tab.custom_title = st.custom_title;
                    if st.stopped {
                        tab.status = AgentStatus::Stopped;
                    }
                    ws.tabs.push(tab);
                }
                ws.active_tab = sw.active_tab;
                ws.clamp_active();
                app.workspaces.push(ws);
            }
            app.active_ws = state.active_workspace.min(app.workspaces.len().saturating_sub(1));
            // Launched in a directory one of the tabs uses: open that workspace.
            if let Some((wi, ti)) = pick_launch_workspace(&app.workspaces, app.active_ws, &app.launch_dir) {
                app.active_ws = wi;
                app.workspaces[wi].active_tab = ti;
            }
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
        app.ensure_started(app.active_ws);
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
                .effective_idle_patterns()
                .iter()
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
            let was_light = self.theme.is_light();
            if t.name != self.theme.name {
                self.theme = t.clone();
                self.note_light_dark_change(was_light);
            }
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

    pub fn start_session(&mut self, tab: &mut Tab, ws_name: &str) {
        let profile = self.cfg.profile(&tab.profile).cloned();
        let (program, mut args, profile_env) = match &profile {
            Some(p) if !p.command.trim().is_empty() => (p.command.trim().to_string(), p.args.clone(), p.env.clone()),
            Some(p) => (self.cfg.shell(), vec![], p.env.clone()),
            None => (self.cfg.shell(), vec![], Default::default()),
        };

        // Let the tab reach us through the `aiparty` CLI.
        let mut env = BTreeMap::new();
        // Lets programs (vim, less, agents) pick colours for a light or dark background.
        let colorfgbg = if self.theme.is_light() { "0;15" } else { "15;0" };
        env.insert("COLORFGBG".to_string(), colorfgbg.to_string());
        if let Some(sock) = &self.socket {
            env.insert(ipc::ENV_SOCKET.to_string(), sock.display().to_string());
            env.insert(ipc::ENV_TAB.to_string(), tab.id.to_string());
            env.insert(ipc::ENV_WORKSPACE.to_string(), ws_name.to_string());
        }
        if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from)) {
            let path = std::env::var("PATH").unwrap_or_default();
            env.insert("PATH".to_string(), format!("{}:{path}", dir.display()));
        }
        env.extend(profile_env);

        // Tell the agent how to collaborate with the other tabs.
        tab.briefing_pending = None;
        tab.pending_enter = None;
        tab.draft = 0;
        tab.seen_cwd = None;
        tab.bridge_seen.clear();
        tab.bridge_key = messaging::new_bridge_key();
        if self.socket.is_some() {
            env.insert(ipc::ENV_BRIDGE_KEY.to_string(), tab.bridge_key.clone());
        }
        let m = &self.cfg.messaging;
        if let (true, true, true, Some(p)) = (m.enabled, m.briefing, self.socket.is_some(), &profile) {
            let text = briefing_for(p, ws_name, &tab.title, &tab.bridge_key);
            match p.briefing_mode() {
                BriefingMode::Args => args.extend(messaging::expand_args(&p.briefing_args(), &text)),
                BriefingMode::FirstMessage => {
                    tab.briefing_pending = Some(format!("{text}{}", messaging::FIRST_MESSAGE_SUFFIX))
                }
                BriefingMode::None => {}
            }
        }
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

    /// Spawn the tabs of a restored workspace the first time it is opened.
    pub fn ensure_started(&mut self, wi: usize) {
        if self.workspaces.get(wi).is_none_or(|w| w.started) {
            return;
        }
        self.workspaces[wi].started = true;
        let name = self.workspaces[wi].name.clone();
        let mut tabs = std::mem::take(&mut self.workspaces[wi].tabs);
        for t in tabs.iter_mut().filter(|t| t.status != AgentStatus::Stopped) {
            self.start_session(t, &name);
        }
        self.workspaces[wi].tabs = tabs;
        self.dirty = true;
    }

    pub fn spawn_tab(&mut self, ws: usize, profile: &str, cwd: PathBuf) -> usize {
        let mut tab = Tab::new(self.alloc_id(), profile, cwd);
        let ws_name = self.workspaces[ws].name.clone();
        self.start_session(&mut tab, &ws_name);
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

    pub fn locate(&self, id: TabId) -> Option<(usize, usize)> {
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
        self.restart_tab(ws, ti);
    }

    /// Kill every process in a workspace but keep its tabs; they stay
    /// stopped until started again (Enter on a tab, or `s` in the Manager).
    pub fn stop_workspace(&mut self, wi: usize) {
        let Some(ws) = self.workspaces.get_mut(wi) else { return };
        // Opening it later must not start the tabs again.
        ws.started = true;
        let mut n = 0;
        let mut ids = vec![];
        for tab in &mut ws.tabs {
            if tab.is_running() {
                n += 1;
            }
            tab.session = None; // drop kills the process
            tab.status = AgentStatus::Stopped;
            tab.working_since = None;
            tab.pending_enter = None;
            tab.draft = 0;
            tab.detected = None;
            tab.attention = false;
            ids.push(tab.id);
        }
        let name = ws.name.clone();
        for id in ids {
            self.notifier.forget(id);
        }
        self.notifier.toast(
            &format!("Stopped '{name}'"),
            &format!("{n} process(es) stopped, tabs kept"),
            Level::Info,
        );
        self.mark_state_dirty();
        self.dirty = true;
    }

    /// Start the stopped tabs of a workspace.
    pub fn start_workspace(&mut self, wi: usize) {
        let Some(ws) = self.workspaces.get_mut(wi) else { return };
        ws.started = true;
        let stopped: Vec<usize> = (0..ws.tabs.len())
            .filter(|&ti| ws.tabs[ti].status == AgentStatus::Stopped)
            .collect();
        for ti in stopped {
            self.restart_tab(wi, ti);
        }
        self.mark_state_dirty();
        self.dirty = true;
    }

    pub fn restart_tab(&mut self, ws: usize, ti: usize) {
        let mut tab = std::mem::replace(&mut self.workspaces[ws].tabs[ti], Tab::new(0, "", PathBuf::new()));
        tab.session = None;
        let ws_name = self.workspaces[ws].name.clone();
        self.start_session(&mut tab, &ws_name);
        self.workspaces[ws].tabs[ti] = tab;
        self.mark_state_dirty();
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
            // Whatever made a workspace active, start its tabs now.
            self.ensure_started(self.active_ws);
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
        // Catch a `cd` from the last moments before quitting.
        self.track_dirs(Instant::now(), true);
        self.save_state();
        if let Some(p) = &self.socket {
            ipc::cleanup(p);
        }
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
            AppEvent::Ipc(req, reply) => {
                if let Some(r) = self.handle_ipc(req, &reply) {
                    let _ = reply.send(r);
                }
                self.dirty = true;
            }
        }
    }

    fn on_exit(&mut self, id: TabId, code: i32) {
        let Some((wi, ti)) = self.locate(id) else { return };
        let visible = wi == self.active_ws && ti == self.workspaces[wi].active_tab;
        let ws_name = self.workspaces[wi].name.clone();
        let tab = &mut self.workspaces[wi].tabs[ti];
        // Ignore the late exit of a process this tab already replaced or stopped.
        if tab.status == AgentStatus::Stopped || tab.session.as_ref().is_none_or(|s| !s.child_has_exited()) {
            return;
        }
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
                let patterns = self
                    .regex_cache
                    .get(tab.effective_profile())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let tail = if patterns.is_empty() {
                    String::new()
                } else {
                    s.tail_text(8)
                };
                let old = tab.status;
                let new = detect(&StatusInput {
                    now,
                    started: s.started(),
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
                    .find(|p| p.name == tab.effective_profile())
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
        changed |= self.track_dirs(now, false);
        changed |= self.detect_agents(now);
        changed |= self.scan_bridges(now);
        changed |= self.deliver_messages(now);
        self.check_waiters(now);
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
        if matches!(tab.status, AgentStatus::Exited(_) | AgentStatus::Stopped) {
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
        tab.draft = messaging::draft_after(tab.draft, key);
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
                Mode::ChangeAgent(s) => s.filter.insert_str(first_line),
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
                Mode::Compose(s) if s.focus == 1 => {
                    s.input.insert_str(&text.replace("\r\n", "\n").replace('\n', " ⏎ "))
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
            t.draft += text.chars().count().max(1);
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
            Mode::Board(s) => board::handle_key(self, s, key),
            Mode::Compose(s) => dialogs::handle_compose(self, s, key),
            Mode::ChangeAgent(s) => dialogs::handle_change_agent(self, s, key),
            Mode::Overview(s) => overview::handle_key(self, s, key),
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
            Action::Overview => {
                let st = OverviewState::new(self);
                self.modes.push(Mode::Overview(st));
            }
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
            Action::MessageBoard => self.modes.push(Mode::Board(BoardState::default())),
            Action::BriefAgent => {
                let ws = self.active_ws;
                let ws_name = self.workspaces[ws].name.clone();
                let Some(tab) = self.workspaces[ws].active() else {
                    return;
                };
                let Some(p) = self.cfg.profile(tab.effective_profile()).cloned() else {
                    return;
                };
                let title = tab.title.clone();
                let text = format!(
                    "{}{}",
                    briefing_for(&p, &ws_name, &title, &tab.bridge_key),
                    messaging::FIRST_MESSAGE_SUFFIX
                );
                if let Some(t) = self.workspaces[ws].active_mut() {
                    t.briefing_pending = Some(text);
                }
                self.notifier.toast(
                    "Briefing queued",
                    &format!("for {title} · sent when it is idle"),
                    Level::Info,
                );
            }
            Action::ChangeAgent => {
                let Some(tab) = self.ws().active() else { return };
                let st = ChangeAgentState::new(self, tab.id, &tab.profile);
                self.modes.push(Mode::ChangeAgent(st));
            }
            Action::SendToTab => {
                let st = ComposeState::new(self);
                self.modes.push(Mode::Compose(st));
            }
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
            ConfirmAction::StopWorkspace(i) => self.stop_workspace(i),
            ConfirmAction::Quit => self.should_quit = true,
            ConfirmAction::ChangeAgent(id, pi) => {
                self.change_agent(id, pi);
                // The confirm came from the change-agent dialog: close it too.
                if matches!(self.modes.last(), Some(Mode::ChangeAgent(_))) {
                    self.modes.pop();
                }
            }
        }
    }

    /// Switch a tab to another profile and restart it in its current folder.
    pub fn change_agent(&mut self, id: TabId, profile_idx: usize) {
        let Some(name) = self.cfg.profiles.get(profile_idx).map(|p| p.name.clone()) else {
            return;
        };
        let Some((wi, ti)) = self.locate(id) else { return };
        {
            let tab = &mut self.workspaces[wi].tabs[ti];
            tab.profile = name.clone();
            if !tab.custom_title {
                tab.title = name;
            }
            tab.detected = None;
            tab.briefed_pid = None;
        }
        self.restart_tab(wi, ti);
        self.mark_state_dirty();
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
    pub fn update_workspace(&mut self, idx: usize, name: &str, root: PathBuf, move_tabs: bool, approval: Option<bool>) {
        let Some(w) = self.workspaces.get_mut(idx) else { return };
        if move_tabs && w.root_dir != root {
            let old = w.root_dir.clone();
            for t in w.tabs.iter_mut().filter(|t| t.cwd == old) {
                t.cwd = root.clone();
            }
        }
        w.name = name.to_string();
        w.root_dir = root;
        w.approval = approval;
        self.mark_state_dirty();
        self.dirty = true;
    }

    // ------------------------------------------------------------ messaging

    fn tab_label(t: &Tab) -> String {
        format!("tab \"{}\" ({}, {})", t.title, t.effective_profile(), tildify(&t.cwd))
    }

    /// Queue a message from `from` (None = the user) to tab `to` in workspace `wi`.
    pub fn enqueue_message(
        &mut self,
        wi: usize,
        from: Option<TabId>,
        to: TabId,
        body: String,
        enter: bool,
        immediate: bool,
    ) -> MsgState {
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
        state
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

    /// Follow each tab's current directory (after `cd`), so restarts, session
    /// restore and the new-tab dialog use it. `all` = check every tab now.
    fn track_dirs(&mut self, now: Instant, all: bool) -> bool {
        const EVERY: Duration = Duration::from_secs(2);
        let mut changed = false;
        for ws in self.workspaces.iter_mut() {
            for tab in ws.tabs.iter_mut() {
                let Some(s) = &tab.session else { continue };
                if s.exited || (!all && tab.cwd_checked.is_some_and(|t| now.duration_since(t) < EVERY)) {
                    continue;
                }
                tab.cwd_checked = Some(now);
                let Some(dir) = s.current_dir().filter(|d| d.is_dir()) else {
                    continue;
                };
                if tab.seen_cwd.as_ref() != Some(&dir) {
                    tab.seen_cwd = Some(dir.clone());
                    if dir != tab.cwd {
                        tab.cwd = dir;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.mark_state_dirty();
        }
        changed
    }

    /// Run `[[aiparty:<key> …]]` blocks printed by sandboxed agents (which can't
    /// run the `aiparty` command) and send the results back to them. Only blocks
    /// with the tab's own key run, so ones in text the agent merely shows don't.
    fn scan_bridges(&mut self, now: Instant) -> bool {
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
                    if tab.bridge_seen.insert(b.hash) {
                        found.push((wi, tab.id, b));
                    }
                }
            }
        }
        let changed = !found.is_empty();
        for (wi, tab, b) in found {
            tracing::info!("tab {tab}: bridge request [{}]", b.head);
            let is_send = matches!(b.op, Op::Send { .. });
            let (dummy, _) = std::sync::mpsc::channel();
            let r = self
                .handle_ipc(
                    ipc::Request {
                        caller_tab: tab,
                        op: b.op,
                    },
                    &dummy,
                )
                .unwrap_or_else(|| Response::err("not supported here"));
            let body = match (r.ok, is_send) {
                (true, true) => continue,
                (true, false) => format!("[aiparty] Result of \"{}\":\n{}", b.head, r.text),
                (false, _) => format!("[aiparty] Error in \"{}\": {}", b.head, r.text),
            };
            self.enqueue_result(wi, tab, body);
        }
        changed
    }

    /// Queue text from aiparty itself (a bridge result) for a tab, typed as is.
    fn enqueue_result(&mut self, wi: usize, to: TabId, body: String) {
        let ws = &mut self.workspaces[wi];
        let to_label = ws
            .tabs
            .iter()
            .find(|t| t.id == to)
            .map(|t| t.title.clone())
            .unwrap_or_default();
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
            warned: false,
        });
        messaging::trim_messages(&mut ws.messages);
        self.dirty = true;
    }

    /// Notice agents started by hand in shell tabs, so they get briefed, get
    /// message headers and use their profile's needs-input patterns.
    fn detect_agents(&mut self, now: Instant) -> bool {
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
                        let text = briefing_for(p, &ws_name, &tab.title, &tab.bridge_key);
                        tab.briefing_pending = Some(format!("{text}{}", messaging::FIRST_MESSAGE_SUFFIX));
                    }
                }
            }
        }
        changed
    }

    /// Paste due briefings/messages into idle tabs, press Enter after them and
    /// check that Enter was taken (pressing it again if not).
    fn deliver_messages(&mut self, now: Instant) -> bool {
        fn paste(tab: &mut Tab, text: &str, enter: bool, msg: Option<u64>, now: Instant) {
            if let Some(s) = &tab.session {
                s.write(&messaging::paste_bytes(text, s.bracketed_paste()));
            }
            tab.last_delivery = Some(now);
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
                if tab.briefing_pending.is_some() && tab.pending_enter.is_none() && ready == Readiness::Ready {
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
                        failed.push((wi, m.from, m.to_label.clone(), e.clone()));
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
                    failed.push((wi, m.from, m.to_label.clone(), e.clone()));
                    m.state = MsgState::Failed(e);
                    changed = true;
                    continue;
                };
                let draft = tab.draft > 0;
                let ready = messaging::ready_to_deliver(tab.status, tab.last_input, tab.last_delivery, draft, now);
                if ready == Readiness::Dead || tab.session.is_none() {
                    let e = "the tab's process has exited".to_string();
                    failed.push((wi, m.from, m.to_label.clone(), e.clone()));
                    m.state = MsgState::Failed(e);
                    changed = true;
                    continue;
                }
                if ready == Readiness::Ready || m.immediate {
                    let (header, bridge) = headers.get(tab.effective_profile()).copied().unwrap_or((true, false));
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
            // Tell the sending agent, so it doesn't wait for an answer.
            if let (Some(id), Some(_)) = (from, who) {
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
    fn wait_done(&self, target: TabId) -> Option<String> {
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

    fn check_waiters(&mut self, now: Instant) {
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

    /// Answer a CLI request. Returns None when the answer comes later (`wait`).
    fn handle_ipc(&mut self, req: ipc::Request, reply: &Sender<Response>) -> Option<Response> {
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
                    let status = messaging::status_name(t.status);
                    let you = if i == ti { "  ← you" } else { "" };
                    lines.push(format!(
                        "{:>3}  {:<w$}  {:<8} {:<12} {}{you}",
                        i + 1,
                        shown[i],
                        t.effective_profile(),
                        status,
                        tildify(&t.cwd)
                    ));
                    data.push(serde_json::json!({
                        "number": i + 1, "title": t.title, "profile": t.effective_profile(),
                        "cwd": t.cwd, "status": status, "you": i == ti,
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
                    "tab {} \"{}\" ({}) in workspace \"{}\", folder {}",
                    ti + 1,
                    t.title,
                    t.effective_profile(),
                    ws.name,
                    tildify(&t.cwd)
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
                        format!(
                            "#{} {} {from} → {} [{}] {}",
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
                            deadline: Instant::now() + Duration::from_secs(timeout_s),
                            reply: reply.clone(),
                        });
                        return None;
                    }
                }
                Err(e) => Response::err(e),
            },
        };
        Some(r)
    }

    pub fn set_theme(&mut self, name: &str) {
        if self.themes.iter().any(|t| t.name == name) {
            self.cfg.theme = name.to_string();
            self.config_changed();
        }
    }

    /// After a theme change: running programs detected light/dark when they
    /// started, so suggest restarting them if that side changed.
    fn note_light_dark_change(&mut self, was_light: bool) {
        if self.theme.is_light() != was_light && self.workspaces.iter().any(|w| w.running_count() > 0) {
            let side = if self.theme.is_light() { "light" } else { "dark" };
            self.notifier.toast(
                &format!("Switched to a {side} theme"),
                "Restart running agents so they adapt their own colours",
                Level::Info,
            );
        }
    }
}

/// The workspace (and tab in it) to open when launched in `dir`: one with a tab
/// in that directory, unless the saved active workspace already has one.
fn pick_launch_workspace(workspaces: &[Workspace], saved: usize, dir: &std::path::Path) -> Option<(usize, usize)> {
    let canon = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let dir = canon(dir);
    let tab_in = |w: &Workspace| w.tabs.iter().position(|t| canon(&t.cwd) == dir);
    if workspaces.get(saved).and_then(tab_in).is_some() {
        return None;
    }
    workspaces
        .iter()
        .enumerate()
        .find_map(|(wi, w)| tab_in(w).map(|ti| (wi, ti)))
}

/// The briefing for a profile: the CLI version, or blocks for sandboxed agents.
fn briefing_for(p: &crate::config::AgentProfile, ws: &str, title: &str, key: &str) -> String {
    if p.sandboxed {
        messaging::briefing_bridge(ws, title, key)
    } else {
        messaging::briefing(ws, title, key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(dirs: &[&str]) -> Workspace {
        let mut w = Workspace::new("w", PathBuf::from("/nonexistent"));
        for (i, d) in dirs.iter().enumerate() {
            w.tabs.push(Tab::new(i as u64, "shell", PathBuf::from(d)));
        }
        w
    }

    #[test]
    fn launch_dir_picks_workspace() {
        let all = [ws(&["/no/a"]), ws(&["/no/x", "/no/b"]), ws(&["/no/b"])];
        let p = std::path::Path::new;
        // no match: keep the saved one
        assert_eq!(pick_launch_workspace(&all, 0, p("/no/zzz")), None);
        // saved one matches: keep it
        assert_eq!(pick_launch_workspace(&all, 2, p("/no/b")), None);
        // another matches: first match, and its tab
        assert_eq!(pick_launch_workspace(&all, 0, p("/no/b")), Some((1, 1)));
        assert_eq!(pick_launch_workspace(&[], 0, p("/no/b")), None);
    }
}
