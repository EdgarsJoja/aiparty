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
use crate::claude_sessions::Activity;
use crate::config::{BriefingMode, Config};
use crate::event::{AppEvent, TabId, spawn_input_thread};
use crate::ipc::{self, Op, Response};
use crate::keymap::{Keymap, key_to_bytes};
use crate::messaging::{self, EnterStep, Message, MsgKind, MsgState, PendingEnter, Readiness};
use crate::model::{Conversation, Stopped, Tab, Workspace, ago};
use crate::notify::{Level, Notifier, NotifyKind, Request, Stop, Verdict};
use crate::persistence::{self, SavedState};
use crate::pty::status::{StatusInput, detect, prompt_id};
use crate::pty::{AgentStatus, PtySession, SpawnSpec};
use crate::theme::Theme;
use crate::ui::board::{self, BoardState};
use crate::ui::dialogs::{
    ChangeAgentState, CloseWorktreeState, ComposeState, ConfirmAction, ConfirmState, NewTabState, ProfileEditorState,
    RenameState, WorkflowState, WorkspaceFormState,
};
use crate::ui::diff::{self, DiffState};
use crate::ui::dir_picker::{self, DirPickerState};
use crate::ui::help::HelpState;
use crate::ui::inbox::{self, InboxState};
use crate::ui::input::tildify;
use crate::ui::manager::ManagerState;
use crate::ui::notifications::{self, NotificationsState};
use crate::ui::overview::{self, OverviewState};
use crate::ui::palette::PaletteState;
use crate::ui::settings::SettingsState;
use crate::ui::tasks::{self, TasksState};
use crate::ui::{self, dialogs, help, manager, palette, settings};

mod cli_requests;
mod collab;
mod copy_mode;
mod delivery;
mod mouse;
mod search;
mod selection;
mod workflow;

pub use collab::NewWorktreeTab;
pub use copy_mode::CopyState;
use delivery::NewMessage;
pub use search::SearchState;
pub use selection::{Selection, line_of};
pub use workflow::WorkflowRun;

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
    Notifications(NotificationsState),
    Tasks(TasksState),
    Diff(DiffState),
    Inbox(InboxState),
    CloseWorktree(CloseWorktreeState),
    Workflow(WorkflowState),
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

/// The longest `aiparty wait` and `ask` wait (any number may come from the CLI).
const MAX_WAIT_SECS: u64 = 24 * 3600;

/// How often an agent that went quiet is asked what it is doing.
const ASK_AGENT: Duration = Duration::from_millis(500);
const FRAME: Duration = Duration::from_millis(16);
const TICK: Duration = Duration::from_millis(100);
/// A process that fails this soon, without any input, couldn't continue its
/// conversation. Long enough for many agents starting at once.
const RESUME_FAILS_WITHIN: Duration = Duration::from_secs(15);
/// How long the frame flashes when a background tab starts needing you.
const FLASH: Duration = Duration::from_millis(1200);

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
    askers: Vec<collab::Asker>,
    next_msg_id: u64,
    next_diff: u64,
    /// Text selected with the mouse in the pane.
    pub selection: Option<Selection>,
    /// Keyboard copy mode, when on.
    pub copy: Option<CopyState>,
    /// When a tab you weren't looking at started needing you (frame flash).
    pub flash_since: Option<Instant>,
    /// The header's line as last seen by a tick, to redraw when it changes.
    headline: String,
    /// The title last given to the outer terminal.
    term_title: String,
    /// A tab being dragged along the tab bar with the mouse (its index).
    tab_drag: Option<usize>,
    /// aiparty runs for the first time (no config.toml before): the empty
    /// workspace shows a welcome.
    pub first_run: bool,
    /// Which profiles' programs were found on PATH (by profile name).
    pub installed: HashMap<String, bool>,
    /// Git branch and changes of the tabs' folders.
    pub git: crate::git::GitWatcher,
}

impl App {
    pub fn new(
        cfg: Config,
        config_path: PathBuf,
        state: Option<SavedState>,
        cli: &Cli,
        terminal: &DefaultTerminal,
        first_run: bool,
    ) -> Result<App> {
        let themes = crate::theme::load_all(config_path.parent());
        let theme = themes
            .iter()
            .find(|t| t.name == cfg.theme)
            .cloned()
            .unwrap_or_else(|| themes[0].clone());
        let keymap = Keymap::new(&cfg.keys);
        let size = terminal.size()?;
        let (tx, rx): (Sender<AppEvent>, Receiver<AppEvent>) = channel();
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
            tx: tx.clone(),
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
            askers: vec![],
            next_msg_id: 0,
            next_diff: 0,
            selection: None,
            copy: None,
            flash_since: None,
            headline: String::new(),
            term_title: String::new(),
            tab_drag: None,
            first_run: false,
            installed: HashMap::new(),
            git: crate::git::GitWatcher::new(tx.clone()),
        };
        app.compute_pane();
        app.rebuild_regex_cache();
        app.find_installed();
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
                ws.checks = sw.checks;
                // Tabs start when the workspace is first opened (ensure_started).
                ws.started = false;
                for st in sw.tabs {
                    let mut tab = Tab::new(app.alloc_id(), &st.profile, st.cwd);
                    tab.title = st.title;
                    tab.custom_title = st.custom_title;
                    tab.role = st.role;
                    tab.worktree = st.worktree;
                    tab.helper_for = st.helper_for;
                    if let Some(c) = st.conversation {
                        tab.conversation = Some(Conversation { id: c.id, cwd: c.cwd });
                        tab.bridge_key = c.bridge_key;
                        tab.bridge_seen = c.blocks_done.into_iter().collect();
                    }
                    if st.stopped {
                        tab.status = AgentStatus::Stopped;
                    }
                    ws.tabs.push(tab);
                }
                ws.tasks = sw
                    .tasks
                    .map_tabs(|i| ws.tabs.get(usize::try_from(i).ok()?).map(|t| t.id));
                ws.tasks.forget_asked();
                ws.active_tab = sw.active_tab;
                ws.clamp_active();
                ws.panes = sw.panes.iter().filter_map(|&i| ws.tabs.get(i).map(|t| t.id)).collect();
                ws.zoomed = sw.zoomed;
                ws.sync_panes();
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
            // The first time, the welcome screen offers the agents instead.
            let profiles = if first_run { vec![] } else { vec![app.default_profile()] };
            app.create_workspace("default", dir, &profiles);
        }
        app.first_run = first_run;
        app.ensure_started(app.active_ws);
        if let Some(t) = app.ws_mut().active_mut() {
            t.attention = false;
        }
        Ok(app)
    }

    /// An app for rendering tests: default config, no workspaces, no control
    /// socket, nothing started, no git, a `w`×`h` screen.
    #[cfg(test)]
    pub fn for_test(w: u16, h: u16) -> App {
        let mut cfg = Config::default();
        cfg.general.default_shell = "/bin/sh".into();
        let themes = crate::theme::builtin();
        let theme = themes
            .iter()
            .find(|t| t.name == cfg.theme)
            .cloned()
            .unwrap_or_else(|| themes[0].clone());
        let (tx, rx) = channel();
        let mut app = App {
            keymap: Keymap::new(&cfg.keys),
            cfg,
            config_path: std::env::temp_dir().join("aiparty-test-config.toml"),
            themes,
            theme,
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
            screen: Rect::new(0, 0, w, h),
            should_quit: false,
            dirty: true,
            state_dirty: None,
            regex_cache: HashMap::new(),
            launch_dir: PathBuf::from("/srv/project"),
            socket: None,
            waiters: vec![],
            askers: vec![],
            next_msg_id: 0,
            next_diff: 0,
            selection: None,
            copy: None,
            flash_since: None,
            headline: String::new(),
            term_title: String::new(),
            tab_drag: None,
            first_run: false,
            installed: HashMap::new(),
            git: crate::git::GitWatcher::disabled(),
        };
        app.compute_pane();
        app
    }

    /// Press a key (tests).
    #[cfg(test)]
    pub fn press(&mut self, code: KeyCode) {
        self.on_key(KeyEvent::from(code));
    }

    /// Add a tab that runs nothing (tests).
    #[cfg(test)]
    pub fn add_test_tab(&mut self, ws: usize, title: &str, profile: &str, cwd: &str) -> &mut Tab {
        let mut tab = Tab::new(self.alloc_id(), profile, PathBuf::from(cwd));
        tab.title = title.to_string();
        tab.status = AgentStatus::Idle;
        self.workspaces[ws].tabs.push(tab);
        self.workspaces[ws].tabs.last_mut().unwrap()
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
        let l = ui::main_layout(self.screen, &self.cfg.appearance);
        self.pane = (l.pane_inner.height.max(1), l.pane_inner.width.max(1));
    }

    /// Give every tab's terminal the size it is shown at: its pane in a split
    /// view, the whole pane otherwise.
    fn resize_all(&mut self) {
        let pane = ui::main_layout(self.screen, &self.cfg.appearance).pane;
        for ws in &self.workspaces {
            let rects = ui::pane_rects(ws, pane);
            for (ti, tab) in ws.tabs.iter().enumerate() {
                let (rows, cols) = rects
                    .iter()
                    .find(|(i, _)| *i == ti)
                    .map(|(_, r)| {
                        let inner = ui::pane_inner(*r);
                        (inner.height.max(1), inner.width.max(1))
                    })
                    .unwrap_or(self.pane);
                if let Some(s) = &tab.session {
                    s.resize(rows, cols);
                }
            }
        }
    }

    /// After tabs or the split view changed: keep every split view consistent
    /// and resize the terminals to their panes.
    pub fn layout_changed(&mut self) {
        let mut changed = false;
        for ws in &mut self.workspaces {
            changed |= ws.sync_panes();
        }
        if changed {
            self.mark_state_dirty();
        }
        self.resize_all();
        self.dirty = true;
    }

    /// Tab `ti` of workspace `wi` is on screen (the active tab or a pane).
    pub fn is_visible(&self, wi: usize, ti: usize) -> bool {
        wi == self.active_ws && self.workspaces[wi].visible_tabs().contains(&ti)
    }

    pub fn mark_state_dirty(&mut self) {
        self.state_dirty.get_or_insert_with(Instant::now);
    }

    /// Look up each profile's program on PATH (shell profiles always count).
    fn find_installed(&mut self) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        self.installed = self
            .cfg
            .profiles
            .iter()
            .map(|p| {
                let (cmd, _) = p.program();
                let found = cmd.is_empty()
                    || if cmd.contains('/') {
                        std::path::Path::new(&cmd).is_file()
                    } else {
                        dirs.iter().any(|d| d.join(&cmd).is_file())
                    };
                (p.name.clone(), found)
            })
            .collect();
    }

    /// The profiles the welcome screen offers, in config order (number keys
    /// 1–9 start them), and the one Enter starts: the first agent found on
    /// PATH, or else the first profile.
    pub fn welcome_choices(&self) -> (Vec<usize>, Option<usize>) {
        let list: Vec<usize> = (0..self.cfg.profiles.len().min(9)).collect();
        let found = |i: &usize| {
            self.installed
                .get(&self.cfg.profiles[*i].name)
                .copied()
                .unwrap_or(false)
        };
        let agent = list
            .iter()
            .copied()
            .find(|i| found(i) && !self.cfg.profiles[*i].command.trim().is_empty());
        (list.clone(), agent.or(list.first().copied()))
    }

    /// Start profile `pi` in a new tab of the current (empty) workspace.
    fn start_from_welcome(&mut self, pi: usize) {
        let Some(name) = self.cfg.profiles.get(pi).map(|p| p.name.clone()) else {
            return;
        };
        let ws = self.active_ws;
        let dir = self.workspaces[ws].root_dir.clone();
        let idx = self.spawn_tab(ws, &name, dir);
        self.first_run = false;
        self.goto_tab(ws, idx);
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
        self.find_installed();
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
            Some(p) if !p.command.trim().is_empty() => {
                let (program, mut args) = p.program();
                args.extend(p.args.iter().cloned());
                (program, args, p.env.clone())
            }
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
        tab.answered = None;
        tab.seen_cwd = None;
        tab.away = None;
        tab.away_checked = None;
        // Continue the tab's conversation, if its agent can.
        let conversation = tab.conversation.take().filter(|c| !tab.start_fresh && c.cwd.is_dir());
        let resume = conversation.as_ref().and_then(|c| profile.as_ref()?.resume_args(&c.id));
        tab.start_fresh = false;
        tab.resumed = resume.is_some();
        if let (Some(c), Some(resume)) = (conversation, resume) {
            args.extend(resume);
            tab.cwd = c.cwd.clone();
            tab.conversation = Some(c);
            // The agent goes on using the key it was told when the conversation
            // began, and prints the blocks that ran already again.
        } else {
            tab.bridge_seen.clear();
            tab.bridge_key = String::new();
        }
        if tab.bridge_key.is_empty() {
            tab.bridge_key = messaging::new_bridge_key();
        }
        if self.socket.is_some() {
            env.insert(ipc::ENV_BRIDGE_KEY.to_string(), tab.bridge_key.clone());
        }
        let m = &self.cfg.messaging;
        if let (true, true, true, Some(p)) = (m.enabled, m.briefing, self.socket.is_some(), &profile) {
            let text = briefing_for(p, ws_name, tab);
            match p.briefing_mode() {
                BriefingMode::Args => args.extend(messaging::expand_args(&p.briefing_args(), &text)),
                // A continued conversation starts with it.
                BriefingMode::FirstMessage if tab.resumed => {}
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
        tab.stopped = None;
        tab.handed_over = false;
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
        self.resize_all();
        self.dirty = true;
    }

    pub fn spawn_tab(&mut self, ws: usize, profile: &str, cwd: PathBuf) -> usize {
        let tab = Tab::new(self.alloc_id(), profile, cwd);
        self.add_tab(ws, tab)
    }

    pub fn spawn_tab_as(&mut self, ws: usize, profile: &str, cwd: PathBuf, role: &str) -> usize {
        let mut tab = Tab::new(self.alloc_id(), profile, cwd);
        tab.role = collab::clean_role(role);
        self.add_tab(ws, tab)
    }

    /// Start a tab and put it last in the workspace.
    pub fn add_tab(&mut self, ws: usize, mut tab: Tab) -> usize {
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
            ws.tasks.drop_tab(id);
            self.drop_claims(id);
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

    /// Restart a tab without its conversation.
    pub fn restart_fresh(&mut self, ws: usize, ti: usize) {
        self.workspaces[ws].tabs[ti].start_fresh = true;
        self.restart_tab(ws, ti);
    }

    /// Kill a tab's process but keep the tab; Enter starts it again.
    pub fn stop_tab(&mut self, id: TabId) {
        let Some((wi, ti)) = self.locate(id) else { return };
        let tab = &mut self.workspaces[wi].tabs[ti];
        // It may have exited by itself while the confirmation was open.
        if !tab.is_running() {
            return;
        }
        tab.stop();
        let title = tab.title.clone();
        self.drop_claims(id);
        self.notifier.forget(id);
        self.notifier.toast(
            &format!("Stopped '{title}'"),
            "press Enter in the tab to start it",
            Level::Info,
        );
        self.mark_state_dirty();
        self.dirty = true;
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
            tab.stop();
            ids.push(tab.id);
        }
        ws.claims.clear();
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
        self.drop_claims(tab.id);
        let ws_name = self.workspaces[ws].name.clone();
        self.start_session(&mut tab, &ws_name);
        self.workspaces[ws].tabs[ti] = tab;
        self.resize_all();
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
        // Copy mode belongs to the tab it was started in.
        if self
            .copy
            .as_ref()
            .is_some_and(|c| self.ws().active().is_none_or(|t| t.id != c.tab))
        {
            self.copy = None;
            self.selection = None;
        }
        self.layout_changed();
        self.mark_state_dirty();
        self.dirty = true;
    }

    /// Git branch and changes of a folder, once read.
    pub fn git_info(&self, dir: &std::path::Path) -> Option<&crate::git::GitInfo> {
        self.git.get(dir)
    }

    /// The colour of the frame flash right now, if it is flashing.
    pub fn attention_flash(&self) -> Option<Color> {
        let e = self.flash_since?.elapsed();
        // On and off every 200 ms (two ticks).
        (e < FLASH && (e.as_millis() / 200) % 2 == 0).then_some(self.theme.warning)
    }

    /// Show the workspace and how many tabs need you in the outer terminal's
    /// title (written after the next draw, only when it changes).
    fn update_terminal_title(&mut self) {
        if !self.cfg.appearance.terminal_title {
            return;
        }
        let waiting: usize = self
            .workspaces
            .iter()
            .flat_map(|w| &w.tabs)
            .filter(|t| {
                t.status == AgentStatus::NeedsInput
                    || (t.attention && matches!(t.status, AgentStatus::Exited(c) if c != 0))
            })
            .count();
        let title = if waiting > 0 {
            format!("({waiting}!) aiparty · {}", self.ws().name)
        } else {
            format!("aiparty · {}", self.ws().name)
        };
        if title != self.term_title {
            let clean: String = title.chars().filter(|c| !c.is_control()).collect();
            self.notifier.pending_terminal.push(format!("\x1b]2;{clean}\x07"));
            self.term_title = title;
        }
    }

    fn active_session(&self) -> Option<&PtySession> {
        self.ws().active().and_then(|t| t.session.as_ref())
    }

    // ------------------------------------------------------------ main loop

    pub fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let rx = self.rx.take().expect("run called twice");
        spawn_input_thread(self.tx.clone());
        if self.cfg.appearance.terminal_title {
            // Save the terminal's own title, to put it back on quit.
            self.notifier.pending_terminal.push("\x1b[22;0t".into());
        }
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
        if !self.term_title.is_empty() {
            let mut out = std::io::stdout();
            let _ = out.write_all(b"\x1b[23;0t");
            let _ = out.flush();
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
                    if self.copy.is_none() {
                        self.selection = None;
                    }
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
            AppEvent::Input(Event::Mouse(m)) => {
                self.on_mouse(m);
                self.dirty = true;
            }
            AppEvent::Input(_) => {}
            AppEvent::PtyOutput(id) => {
                if let Some((wi, ti)) = self.locate(id) {
                    if let Some(s) = &self.workspaces[wi].tabs[ti].session {
                        s.clear_pending();
                    }
                    if self.workspaces[wi].tabs[ti]
                        .session
                        .as_ref()
                        .is_some_and(|s| s.scrollback() > 0)
                    {
                        self.workspaces[wi].tabs[ti].unseen_output = true;
                    }
                    if self.is_visible(wi, ti)
                        || matches!(
                            self.modes.last(),
                            Some(Mode::Manager(_) | Mode::Overview(_) | Mode::Inbox(_))
                        )
                    {
                        self.dirty = true;
                    }
                }
            }
            AppEvent::PtyExit(id, code) => self.on_exit(id, code),
            AppEvent::Git(dir, info) => {
                if self.git.update(dir, info) {
                    self.dirty = true;
                }
            }
            AppEvent::AnswerLost(tab, answer) => self.on_answer_lost(tab, answer),
            AppEvent::WorkflowReady(run, result) => self.on_workflow_ready(*run, result),
            AppEvent::Checked(owner, id, commit, result) => self.on_checked(owner, id, &commit, result),
            AppEvent::BridgeResult(tab, head, r) => self.on_bridge_result(tab, &head, r),
            AppEvent::Diff(request, result) => self.on_diff(request, result),
            AppEvent::Worktree(ev) => self.on_worktree_event(ev),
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
        let visible = self.is_visible(wi, ti);
        let ws_name = self.workspaces[wi].name.clone();
        let tab = &mut self.workspaces[wi].tabs[ti];
        // Ignore the late exit of a process this tab already replaced or stopped.
        if tab.status == AgentStatus::Stopped || tab.session.as_ref().is_none_or(|s| !s.child_has_exited()) {
            return;
        }
        // It couldn't continue the conversation (deleted, or never used).
        let started = tab.session.as_ref().map(|s| s.started());
        if code != 0 && tab.is_replaying() && started.is_some_and(|t| t.elapsed() < RESUME_FAILS_WITHIN) {
            let title = tab.title.clone();
            self.restart_fresh(wi, ti);
            self.notifier.toast(
                &format!("{title} started a new conversation"),
                "the last one could not be continued",
                Level::Warning,
            );
            self.dirty = true;
            return;
        }
        if let Some(s) = &mut tab.session {
            s.exited = true;
        }
        tab.status = AgentStatus::Exited(code);
        tab.working_since = None;
        self.workspaces[wi].claims.retain(|c| c.tab != id);
        let tab = &mut self.workspaces[wi].tabs[ti];
        if code != 0 {
            tab.last_event = Some((NotifyKind::Crashed, Instant::now()));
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
        let mut flash = false;

        let active_ws = self.active_ws;
        let shown = self.ws().visible_tabs();
        // The user looks at this one too: no alerts about it.
        let in_inbox = match self.modes.last() {
            Some(Mode::Inbox(s)) => s.selected,
            _ => None,
        };
        for (wi, ws) in self.workspaces.iter_mut().enumerate() {
            for (ti, tab) in ws.tabs.iter_mut().enumerate() {
                if tab.session.as_ref().is_some_and(|s| s.scrollback() == 0) {
                    tab.unseen_output = false;
                }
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
                    same_prompt: old == AgentStatus::NeedsInput && tab.prompt == Some(prompt_id(&s.live_screen_text())),
                });
                if new == AgentStatus::NeedsInput {
                    tab.prompt = Some(prompt_id(&s.live_screen_text()));
                }
                // A bell while working (it usually comes right after the output
                // that asks for something) counts once the tab is quiet.
                let bell = new != AgentStatus::Working && s.take_bell();
                let visible = (wi == active_ws && shown.contains(&ti)) || in_inbox == Some(tab.id);
                let profile_notify = self
                    .cfg
                    .profiles
                    .iter()
                    .find(|p| p.name == tab.effective_profile())
                    .map(|p| p.notify)
                    .unwrap_or(true);
                if new != old {
                    changed = true;
                    if new == AgentStatus::Working {
                        tab.answered = None;
                        // It only paused: the same work goes on.
                        let paused = tab.stopped.take().and_then(|p| p.since);
                        tab.working_since = paused.or(Some(now));
                    } else if old == AgentStatus::Working {
                        tab.stopped = Some(Stopped::new(now, tab.working_since.take()));
                    }
                    if new == AgentStatus::NeedsInput {
                        let since = tab.stopped.take().and_then(|p| p.since);
                        tab.stopped = Some(Stopped {
                            prompt: true,
                            ..Stopped::new(now, since)
                        });
                    } else if old == AgentStatus::NeedsInput {
                        tab.stopped.take_if(|p| p.prompt);
                    }
                    tab.status = new;
                }
                if bell {
                    tab.stopped.get_or_insert_with(|| Stopped::new(now, None)).bell = true;
                }
                if let Some(stopped) = &mut tab.stopped {
                    if stopped.activity.is_none_or(|(_, t)| now.duration_since(t) >= ASK_AGENT) {
                        let fg = s.foreground_command().and_then(|(pid, _)| u32::try_from(pid).ok());
                        let mut pids = [fg, s.child_pid()].into_iter().flatten();
                        stopped.activity = Some((pids.find_map(crate::claude_sessions::activity), now));
                    }
                    // Seen at rest: while its sub-agents work there is more to come.
                    let busy = matches!(stopped.activity, Some((Some(Activity::Busy), _)));
                    stopped.seen |= visible && !busy;
                }
                let question = tab.stopped.as_ref().map(|_| prompt_id(&s.live_screen_text()));
                let verdict = match &tab.stopped {
                    Some(p) => Stop {
                        quiet: now.saturating_duration_since(p.at),
                        ran: p.since.map(|t| p.at.saturating_duration_since(t)).unwrap_or_default(),
                        prompt: p.prompt,
                        bell: p.bell,
                        activity: p.activity.and_then(|(a, _)| a),
                        queued: tab.draft == 0
                            && tab.away.is_none()
                            && ws
                                .messages
                                .iter()
                                .any(|m| m.to == tab.id && m.state == MsgState::Queued),
                        handed_on: self.cfg.messaging.enabled && ws.tasks.others_go_on(tab.id) && !tab.user_led(),
                        handed_over: tab.handed_over && !ws.tasks.has_claimed(tab.id),
                        told: tab.told(),
                        same_question: tab.told() && question == tab.asked,
                    }
                    .verdict(min_run),
                    None => Verdict::Wait,
                };
                if verdict != Verdict::Wait
                    && let Some(stopped) = tab.stopped.take()
                    && let Verdict::Tell(k, what) = verdict
                {
                    // A bell while it waits already doesn't restart the wait.
                    if stopped.prompt || new != AgentStatus::NeedsInput {
                        tab.last_event = Some((k, stopped.at));
                    }
                    // A bell may ring for anything, so it is no question we know.
                    let asks = stopped.prompt || matches!(stopped.activity, Some((Some(Activity::Waiting), _)));
                    tab.asked = question.filter(|_| asks);
                    let visible = visible || stopped.seen;
                    changed = true;
                    if !visible {
                        tab.attention = true;
                        if k == NotifyKind::NeedsInput {
                            flash = true;
                        }
                    }
                    let title = format!("{} {what}", tab.title);
                    let body = format!("in workspace {}", ws.name);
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
        if let Some(Mode::Inbox(mut s)) = self.modes.pop_if(|m| matches!(m, Mode::Inbox(_))) {
            let before = s.selected;
            inbox::update(self, &mut s);
            changed |= s.selected != before;
            self.modes.push(Mode::Inbox(s));
        }
        if flash && self.cfg.appearance.flash_attention && !self.notifier.dnd {
            self.flash_since = Some(now);
        }
        if self.flash_since.is_some_and(|t| now.duration_since(t) < FLASH + TICK) {
            changed = true;
        }
        self.update_terminal_title();
        // Git status of the folders of this workspace's tabs.
        let dirs: Vec<PathBuf> = self.ws().tabs.iter().map(|t| t.cwd.clone()).collect();
        for d in dirs {
            self.git.want(&d, now);
        }
        changed |= self.track_dirs(now, false);
        changed |= self.detect_agents(now);
        changed |= self.check_away(now);
        changed |= self.scan_bridges(now);
        self.hand_over_answers(now);
        self.run_checks();
        self.ask_reviewers();
        self.remind_reviewers(now);
        changed |= self.deliver_messages(now);
        self.check_waiters(now);
        if self.notifier.expire() {
            changed = true;
        }
        // The times in the header go on while nothing else changes.
        if ui::main_layout(self.screen, &self.cfg.appearance).header.is_some() {
            let text = ui::headline::headline(self).text();
            if text != self.headline {
                self.headline = text;
                changed = true;
            }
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
        if self.copy.is_some() {
            self.copy_mode_key(key);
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
        let Some(tab) = self.ws().active() else {
            // An empty workspace: its welcome screen starts agents.
            let (list, default) = self.welcome_choices();
            match key.code {
                KeyCode::Enter => {
                    if let Some(pi) = default {
                        self.start_from_welcome(pi);
                    }
                }
                KeyCode::Char(c @ '1'..='9') => {
                    if let Some(&pi) = list.get(c as usize - '1' as usize) {
                        self.start_from_welcome(pi);
                    }
                }
                _ => {}
            }
            return;
        };
        if matches!(tab.status, AgentStatus::Exited(_) | AgentStatus::Stopped) {
            match key.code {
                KeyCode::Enter => self.restart_active(),
                // Scrolled back in a finished tab: back to its last screen.
                KeyCode::Esc | KeyCode::Char('q') => {
                    if let Some(s) = self.active_session() {
                        s.set_scrollback(0);
                    }
                }
                _ => {}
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
        let mut draft = messaging::draft_after(tab.draft, key);
        // One key that answers a prompt isn't text waiting to be sent. More
        // at the same prompt may be: some take text, or only look like prompts.
        if let (AgentStatus::NeedsInput, 0, 1, KeyCode::Char(c)) = (tab.status, tab.draft, draft, key.code) {
            let screen = s.live_screen_text();
            let now = Instant::now();
            let same = |a: &messaging::Answer| a.same_prompt(&screen, s.last_output(), now);
            if !tab.answered.as_ref().is_some_and(same) {
                tab.answered = Some(messaging::Answer {
                    key: c,
                    at: now,
                    screen,
                });
                draft = 0;
            }
        }
        // An answer to a prompt isn't new work.
        if tab.status != AgentStatus::NeedsInput {
            tab.handed_over = false;
        }
        tab.draft = draft;
        s.write(&key_to_bytes(key, s.application_cursor()));
        tab.last_input = Some(Instant::now());
        tab.attention = false;
    }

    /// Send a key that answers a tab's prompt (from the approval inbox).
    pub fn answer_prompt(&mut self, id: TabId, key: &KeyEvent) {
        let Some((wi, ti)) = self.locate(id) else { return };
        let tab = &mut self.workspaces[wi].tabs[ti];
        let Some(s) = &tab.session else { return };
        s.write(&key_to_bytes(key, s.application_cursor()));
        tab.last_input = Some(Instant::now());
        tab.attention = false;
    }

    fn on_paste(&mut self, text: &str) {
        if let Some(mode) = self.modes.last_mut() {
            let first_line = text.lines().next().unwrap_or("");
            match mode {
                Mode::Palette(s) => s.input.insert_str(first_line),
                Mode::Help(s) if s.filtering => s.filter.insert_str(first_line),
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
                Mode::Rename(s) => s.focused_input().insert_str(first_line),
                Mode::Workflow(s) => s.paste(text),
                Mode::Tasks(s) => {
                    let reviews = s.reviews.as_mut().map(|(_, i)| i);
                    if let Some(i) = s.adding.as_mut().or(reviews) {
                        i.insert_str(first_line)
                    }
                }
                Mode::ChangeAgent(s) => s.filter.insert_str(first_line),
                Mode::Diff(s) => {
                    if let Some(i) = s.input() {
                        i.insert_str(first_line)
                    }
                }
                Mode::ProfileEditor(s) => {
                    if let Some(i) = s.focused_input() {
                        i.insert_str(first_line)
                    }
                }
                Mode::Settings(s) => s.paste(text),
                Mode::Compose(s) if s.focus == 1 => {
                    s.input.insert_str(&text.replace("\r\n", "\n").replace('\n', " ⏎ "))
                }
                _ => {}
            }
            return;
        }
        let Some(s) = self.active_session() else { return };
        s.write(&messaging::paste_bytes(text, s.bracketed_paste()));
        if let Some(t) = self.ws_mut().active_mut() {
            t.last_input = Some(Instant::now());
            t.handed_over = false;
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
            Mode::Notifications(s) => notifications::handle_key(self, s, key),
            Mode::Tasks(s) => tasks::handle_key(self, s, key),
            Mode::Diff(s) => diff::handle_key(self, s, key),
            Mode::Inbox(s) => inbox::handle_key(self, s, key),
            Mode::CloseWorktree(s) => dialogs::handle_close_worktree(self, s, key),
            Mode::Workflow(s) => dialogs::handle_workflow(self, s, key),
        };
        match result {
            ModeResult::Keep => self.modes.push(mode),
            ModeResult::Close => {
                // It may have been the settings, where roles are made.
                if let Some(Mode::Workflow(s)) = self.modes.last_mut() {
                    s.roles_changed();
                }
            }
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
                self.request_close(id);
            }
            Action::RenameTab => {
                let Some(tab) = self.ws().active() else { return };
                let id = tab.id;
                let st = RenameState::new(id, &tab.title, &tab.role);
                self.modes.push(Mode::Rename(st));
            }
            Action::RestartTab => self.restart_active(),
            Action::RestartFresh => {
                let (ws, ti) = (self.active_ws, self.ws().active_tab);
                if self.ws().active().is_some() {
                    self.restart_fresh(ws, ti);
                }
            }
            Action::StopTab => {
                let Some(tab) = self.ws().active() else { return };
                let id = tab.id;
                if !tab.is_running() {
                    self.notifier
                        .toast("Nothing to stop", "this tab has no running process", Level::Info);
                } else if self.cfg.general.confirm_close_running {
                    let msg = format!(
                        "Stop '{}'? The running process will be killed, the tab stays.",
                        tab.title
                    );
                    self.modes.push(Mode::Confirm(ConfirmState::new(
                        "Stop tab",
                        msg,
                        ConfirmAction::StopTab(id),
                    )));
                } else {
                    self.stop_tab(id);
                }
            }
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
            Action::CopyMode => self.enter_copy_mode(),
            // Upward: the newest match first, as the cursor starts at the bottom.
            Action::Search => self.start_search(true),
            Action::SplitPane => {
                if self.ws().tabs.len() < 2 {
                    let key = self.keymap.hint(Action::NewTab);
                    self.notifier.toast(
                        "Nothing to split with",
                        &format!("open another tab first ({key})"),
                        Level::Info,
                    );
                } else if !self.ws_mut().split_add() {
                    let shown = self.ws().panes.len();
                    let why = if shown >= crate::model::MAX_PANES {
                        format!("{shown} panes is the most")
                    } else {
                        "every tab is already shown".into()
                    };
                    self.notifier.toast("Can't split further", &why, Level::Info);
                }
                self.layout_changed();
            }
            Action::ClosePane => {
                if self.ws().is_split() {
                    self.ws_mut().split_remove();
                    self.on_tab_switched();
                } else {
                    self.no_split_toast();
                }
            }
            Action::FocusNextPane => {
                if self.ws().is_split() {
                    self.ws_mut().focus_pane_step(1);
                    self.on_tab_switched();
                } else {
                    self.no_split_toast();
                }
            }
            Action::ZoomPane => {
                if self.ws().is_split() {
                    let ws = self.ws_mut();
                    ws.zoomed = !ws.zoomed;
                    self.mark_state_dirty();
                    self.layout_changed();
                } else {
                    self.no_split_toast();
                }
            }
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
            Action::MessageBoard => self.modes.push(Mode::Board(BoardState::new(self))),
            Action::TaskBoard => self.modes.push(Mode::Tasks(TasksState::default())),
            Action::Roles => self.modes.push(Mode::Settings(SettingsState::at_roles())),
            Action::StartWorkflow => self.modes.push(Mode::Workflow(WorkflowState::new(self))),
            Action::Inbox => {
                let mut s = InboxState::default();
                inbox::update(self, &mut s);
                self.modes.push(Mode::Inbox(s));
            }
            Action::Diff => {
                let Some(id) = self.ws().active().map(|t| t.id) else {
                    return;
                };
                if let Some(m) = self.diff_mode(id) {
                    self.modes.push(m);
                }
            }
            Action::NotificationLog => {
                self.notifier.unread = 0;
                self.modes.push(Mode::Notifications(NotificationsState::default()));
            }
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
                let text = format!("{}{}", briefing_for(&p, &ws_name, tab), messaging::FIRST_MESSAGE_SUFFIX);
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

    /// Close a tab, asking first if needed.
    pub fn request_close(&mut self, id: TabId) {
        if let Some(dialog) = self.close_or_ask(id) {
            self.modes.push(dialog);
        }
    }

    fn no_split_toast(&mut self) {
        let key = self.keymap.hint(Action::SplitPane);
        self.notifier.toast(
            "No split view",
            &format!("{key} shows another tab beside this one"),
            Level::Info,
        );
    }

    /// Act on toast `i`: open its tab (or the notification log) and take it down.
    pub fn open_toast(&mut self, i: usize) {
        let Some(toast) = self.notifier.toasts.get(i) else {
            return;
        };
        let tab = toast.tab;
        self.notifier.dismiss(i);
        match tab.and_then(|id| self.locate(id)) {
            Some((wi, ti)) => self.goto_tab(wi, ti),
            None => self.do_action(Action::NotificationLog),
        }
    }

    /// The newest toast about a tab that still needs you.
    fn attention_toast(&self) -> Option<(usize, (usize, usize))> {
        self.notifier.toasts.iter().enumerate().rev().find_map(|(i, t)| {
            let (wi, ti) = self.locate(t.tab?)?;
            (!self.is_visible(wi, ti) && self.workspaces[wi].tabs[ti].needs_you()).then_some((i, (wi, ti)))
        })
    }

    /// How many tabs need you, other than the current one.
    pub fn attention_count(&self) -> usize {
        let all = self.workspaces.iter().flat_map(|w| &w.tabs).filter(|t| t.needs_you());
        all.count() - self.ws().active().is_some_and(Tab::needs_you) as usize
    }

    /// The tab Alt+N opens (workspace, tab): the one the newest toast is
    /// about, else the next blocked one, else the next that needs you at all.
    pub fn next_attention(&self) -> Option<(usize, usize)> {
        if let Some((_, at)) = self.attention_toast() {
            return Some(at);
        }
        let n = self.workspaces.len();
        let mut order: Vec<(usize, usize)> = (0..n)
            .map(|k| (self.active_ws + k) % n)
            .flat_map(|wi| (0..self.workspaces[wi].tabs.len()).map(move |ti| (wi, ti)))
            .collect();
        // Start after the current tab (if there is one), and leave it out.
        let cur = self.ws().active_tab;
        if self.ws().active().is_some() {
            order.rotate_left(cur + 1);
            order.pop();
        }
        let tab = |&(w, t): &(usize, usize)| &self.workspaces[w].tabs[t];
        // From a blocked tab take them in turn, so that pressing Alt+N again
        // and again gets to every tab, not only to the blocked ones.
        let in_turn = self.ws().active().is_some_and(Tab::is_blocked);
        order
            .iter()
            .find(|at| !in_turn && tab(at).is_blocked())
            .or_else(|| order.iter().find(|at| tab(at).needs_you()))
            .copied()
    }

    fn jump_to_attention(&mut self) {
        if let Some((i, _)) = self.attention_toast() {
            self.open_toast(i);
        } else if let Some((w, t)) = self.next_attention() {
            self.goto_tab(w, t);
        } else if !self.ws().active().is_some_and(Tab::needs_you) {
            self.notifier
                .toast("Nothing needs input", "all agents are quiet", Level::Info);
        }
    }

    pub fn confirm(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::CloseTab(id) => self.close_tab(id),
            ConfirmAction::StopTab(id) => self.stop_tab(id),
            ConfirmAction::DeleteWorkspace(i) => self.delete_workspace(i),
            ConfirmAction::StopWorkspace(i) => self.stop_workspace(i),
            ConfirmAction::Quit => self.should_quit = true,
            ConfirmAction::DeleteWorktree(id) => {
                self.delete_worktree(id);
                // The confirm came from the close dialog: close it too.
                if matches!(self.modes.last(), Some(Mode::CloseWorktree(_))) {
                    self.modes.pop();
                }
            }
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
        self.restart_fresh(wi, ti);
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
            let title = tab.title.clone();
            self.workspaces[wi].tasks.rename_tab(id, &title);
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
                // Agents only find a conversation in its own folder.
                t.start_fresh = true;
            }
        }
        w.name = name.to_string();
        w.root_dir = root;
        w.approval = approval;
        self.mark_state_dirty();
        self.dirty = true;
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
pub(super) fn briefing_for(p: &crate::config::AgentProfile, ws: &str, tab: &Tab) -> String {
    let text = if p.sandboxed {
        messaging::briefing_bridge(ws, &tab.title, &tab.role, &tab.bridge_key)
    } else {
        messaging::briefing(ws, &tab.title, &tab.role, &tab.bridge_key)
    };
    text + &crate::roles::section(&tab.role)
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
