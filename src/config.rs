use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

fn project_dirs() -> Option<ProjectDirs> {
    ProjectDirs::from("", "", "aiparty")
}

pub fn config_dir() -> Option<PathBuf> {
    project_dirs().map(|d| d.config_dir().to_path_buf())
}

pub fn data_dir() -> Option<PathBuf> {
    project_dirs().map(|d| d.data_dir().to_path_buf())
}

pub fn state_dir() -> Option<PathBuf> {
    project_dirs().map(|d| d.state_dir().unwrap_or(d.data_dir()).to_path_buf())
}

/// Write `contents` to `path` through a temporary file and a rename, so a
/// crash or a full disk never leaves a truncated file behind.
pub fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    // A link (dotfiles) stays one: its target is replaced.
    let target = std::fs::canonicalize(path);
    let path = target.as_deref().unwrap_or(path);
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    let mut f = std::fs::File::create(&tmp)?;
    // Keep the file's mode. A new one is private: profiles may hold API keys.
    let mode = std::fs::metadata(path).map_or(0o600, |m| m.permissions().mode());
    f.set_permissions(std::fs::Permissions::from_mode(mode))?;
    f.write_all(contents.as_ref())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: String,
    pub general: GeneralConfig,
    pub notifications: NotificationConfig,
    pub appearance: AppearanceConfig,
    pub messaging: MessagingConfig,
    /// Action name -> space-separated list of chords, e.g. `next_tab = "alt+right"`.
    pub keys: BTreeMap<String, String>,
    #[serde(rename = "profile")]
    pub profiles: Vec<AgentProfile>,
    /// The user's own workflows, besides the built-in ones.
    #[serde(rename = "workflow", skip_serializing_if = "Vec::is_empty")]
    pub workflows: Vec<crate::workflow::Workflow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// Empty = use $SHELL.
    pub default_shell: String,
    /// Empty = the directory aiparty was started in.
    pub default_workspace_dir: String,
    pub restore_session: bool,
    pub confirm_close_running: bool,
    pub scrollback_lines: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MessagingConfig {
    /// Allow tabs to talk to each other through the `aiparty` CLI.
    pub enabled: bool,
    /// Hold messages sent by agents until the user approves them
    /// (workspaces can override this).
    pub require_approval: bool,
    /// Tell agents about aiparty and the other tabs when they start.
    pub briefing: bool,
    pub toast_on_delivery: bool,
    /// Recognise agents started by hand inside a shell tab.
    pub detect_agents: bool,
}

impl Default for MessagingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            require_approval: false,
            briefing: true,
            toast_on_delivery: false,
            detect_agents: true,
        }
    }
}

/// How an agent is told about aiparty when it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BriefingMode {
    /// Add `briefing_args` (with `{briefing}` replaced) to the command line.
    Args,
    /// Paste the briefing as the first message once the agent is idle.
    FirstMessage,
    None,
}

impl BriefingMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Args => "args",
            Self::FirstMessage => "first-message",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationConfig {
    pub desktop: bool,
    pub bell: bool,
    pub toasts: bool,
    pub on_needs_input: bool,
    pub on_finished: bool,
    pub finished_min_secs: u64,
    pub on_crash: bool,
    pub notify_visible_tab: bool,
    pub cooldown_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BorderStyle {
    Rounded,
    Plain,
    Thick,
    Double,
}

impl BorderStyle {
    pub const ALL: [BorderStyle; 4] = [Self::Rounded, Self::Plain, Self::Thick, Self::Double];
    pub fn name(self) -> &'static str {
        match self {
            Self::Rounded => "rounded",
            Self::Plain => "plain",
            Self::Thick => "thick",
            Self::Double => "double",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub border_style: BorderStyle,
    pub ascii_icons: bool,
    /// Show the logo above the tabs (a small badge if the screen is small).
    pub show_logo: bool,
    pub show_status_bar: bool,
    /// How much to darken the screen behind popups, in percent (0 = off).
    pub backdrop_dim: u8,
    /// Flash the terminal frame when a tab you aren't looking at needs you.
    pub flash_attention: bool,
    /// Show the workspace and how many tabs need you in the terminal's title.
    pub terminal_title: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AgentProfile {
    pub name: String,
    /// Empty = the default shell.
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub icon: String,
    /// Regexes matched against the last screen lines; a match means the
    /// agent is waiting for the user (approval prompt etc).
    pub idle_patterns: Vec<String>,
    /// Whether this profile triggers notifications.
    pub notify: bool,
    /// Unset = the default for this kind of agent (see `briefing_mode`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub briefing: Option<BriefingMode>,
    /// Args added in `args` briefing mode; `{briefing}` is replaced by the text.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub briefing_args: Vec<String>,
    /// Args that continue an earlier conversation; `{session}` is replaced by
    /// its id. Empty = the default for this agent (see `resume_args`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resume_args: Vec<String>,
    /// Prefix delivered messages with "[aiparty] Message from …".
    /// Unset = on for agents, off for plain shells.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_header: Option<bool>,
    /// The agent can't run the `aiparty` command (container / sandbox): it talks
    /// to other tabs by printing `[[aiparty …]]` blocks instead.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sandboxed: bool,
}

/// The program name of a command, e.g. "claude" for "/usr/bin/claude".
pub fn command_name(command: &str) -> &str {
    let first = command.split_whitespace().next().unwrap_or("");
    first.rsplit('/').next().unwrap_or(first)
}

const FIRST_MESSAGE_AGENTS: &[&str] = &[
    "codex",
    "gemini",
    "aider",
    "opencode",
    "amp",
    "cursor-agent",
    "goose",
    "crush",
];

impl Config {
    /// The agent profile whose command runs the program `name` (not shells).
    pub fn profile_for_command(&self, name: &str) -> Option<&AgentProfile> {
        self.profiles
            .iter()
            .find(|p| !p.command.trim().is_empty() && command_name(&p.command) == name)
    }
}

impl AgentProfile {
    /// The program to run and the arguments written after it in `command`
    /// (`~` is expanded; a path with spaces works if the file exists).
    pub fn program(&self) -> (String, Vec<String>) {
        let expand = |s: &str| crate::ui::input::expand_tilde(s).to_string_lossy().into_owned();
        let whole = expand(self.command.trim());
        if whole.contains('/') && Path::new(&whole).is_file() {
            return (whole, vec![]);
        }
        let mut words = self.command.split_whitespace();
        let program = words.next().map(expand).unwrap_or_default();
        (program, words.map(String::from).collect())
    }

    pub fn briefing_mode(&self) -> BriefingMode {
        if let Some(m) = self.briefing {
            return m;
        }
        match command_name(&self.command) {
            "claude" => BriefingMode::Args,
            c if FIRST_MESSAGE_AGENTS.contains(&c) => BriefingMode::FirstMessage,
            // Any other agent (shells have no command) is briefed by a first message.
            _ if !self.command.trim().is_empty() => BriefingMode::FirstMessage,
            _ => BriefingMode::None,
        }
    }

    pub fn briefing_args(&self) -> Vec<String> {
        if !self.briefing_args.is_empty() {
            return self.briefing_args.clone();
        }
        match command_name(&self.command) {
            "claude" => vec!["--append-system-prompt".into(), "{briefing}".into()],
            _ => vec![],
        }
    }

    /// Args to continue conversation `session`; None if this agent can't, or
    /// its own args already choose a conversation.
    pub fn resume_args(&self, session: &str) -> Option<Vec<String>> {
        const CHOOSES: &[&str] = &["--resume", "-r", "--continue", "-c", "--session-id"];
        let claude = command_name(&self.command) == "claude";
        let words = self
            .command
            .split_whitespace()
            .chain(self.args.iter().map(String::as_str));
        if claude
            && words
                .into_iter()
                .any(|a| CHOOSES.contains(&a.split('=').next().unwrap_or(a)))
        {
            return None;
        }
        let own = &self.resume_args;
        if own.is_empty() {
            return claude.then(|| vec!["--resume".into(), session.into()]);
        }
        Some(own.iter().map(|a| a.replace("{session}", session)).collect())
    }

    /// Needs-input patterns; agents without their own get the defaults
    /// (approval and folder-trust prompts), so nothing is typed into them.
    pub fn effective_idle_patterns(&self) -> Vec<String> {
        let own: Vec<String> = self
            .idle_patterns
            .iter()
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .collect();
        if own.is_empty() && !self.command.trim().is_empty() {
            vec![APPROVAL_PATTERNS.join("|")]
        } else {
            own
        }
    }

    pub fn message_header(&self) -> bool {
        self.message_header.unwrap_or(!self.command.trim().is_empty())
    }
}

impl Default for AgentProfile {
    fn default() -> Self {
        Self {
            name: "new-profile".into(),
            command: String::new(),
            args: vec![],
            env: BTreeMap::new(),
            icon: "◇".into(),
            idle_patterns: vec![],
            notify: true,
            briefing: None,
            briefing_args: vec![],
            resume_args: vec![],
            message_header: None,
            sandboxed: false,
        }
    }
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            default_shell: String::new(),
            default_workspace_dir: String::new(),
            restore_session: true,
            confirm_close_running: true,
            scrollback_lines: 10_000,
        }
    }
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            desktop: true,
            bell: true,
            toasts: true,
            on_needs_input: true,
            on_finished: true,
            finished_min_secs: 30,
            on_crash: true,
            notify_visible_tab: false,
            cooldown_secs: 30,
        }
    }
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            border_style: BorderStyle::Rounded,
            ascii_icons: false,
            show_logo: true,
            show_status_bar: true,
            backdrop_dim: 40,
            flash_attention: true,
            terminal_title: true,
        }
    }
}

pub const APPROVAL_PATTERNS: &[&str] = &[
    r"Do you want to",
    r"(?i)trust the files in this folder",
    r"(?i)one you trust",
    r"Yes, proceed",
    r"(?i)\(y/n\)",
    r"(?i)\[y/n\]",
    r"Allow (once|always)",
    r"Waiting for (your )?(approval|confirmation)",
];

fn profile(name: &str, command: &str, icon: &str, notify: bool) -> AgentProfile {
    AgentProfile {
        name: name.into(),
        command: command.into(),
        icon: icon.into(),
        idle_patterns: if command.is_empty() {
            vec![]
        } else {
            vec![APPROVAL_PATTERNS.join("|")]
        },
        notify,
        ..Default::default()
    }
}

pub fn default_profiles() -> Vec<AgentProfile> {
    vec![
        profile("shell", "", "❯", false),
        profile("claude", "claude", "✻", true),
        profile("codex", "codex", "◎", true),
        profile("gemini", "gemini", "✦", true),
        profile("aider", "aider", "◆", true),
    ]
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: "catppuccin-mocha".into(),
            general: GeneralConfig::default(),
            notifications: NotificationConfig::default(),
            appearance: AppearanceConfig::default(),
            messaging: MessagingConfig::default(),
            keys: BTreeMap::new(),
            profiles: default_profiles(),
            workflows: vec![],
        }
    }
}

impl Config {
    pub fn profile(&self, name: &str) -> Option<&AgentProfile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    pub fn shell(&self) -> String {
        if !self.general.default_shell.trim().is_empty() {
            return self.general.default_shell.trim().to_string();
        }
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        write_atomic(path, &text)
    }
}

/// Load the config file, writing a default one if it doesn't exist yet.
/// The message, if any, is a short note that the config couldn't be used
/// (the details are logged).
pub fn load_or_create() -> (Config, PathBuf, Option<String>) {
    let path = config_dir().unwrap_or_else(|| PathBuf::from(".")).join("config.toml");
    let (cfg, warning) = load_from(&path);
    (cfg, path, warning)
}

/// See `load_or_create`. A file that can't be read or parsed is copied to
/// `<name>.bak` first: the Settings screen saves over it with the defaults.
pub fn load_from(path: &Path) -> (Config, Option<String>) {
    let error = match std::fs::read_to_string(path) {
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(mut cfg) => {
                if cfg.profiles.is_empty() {
                    cfg.profiles = default_profiles();
                }
                return (cfg, None);
            }
            Err(e) => e.to_string(),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let cfg = Config::default();
            if let Err(e) = cfg.save(path) {
                tracing::warn!("could not write default config: {e}");
            }
            return (cfg, None);
        }
        Err(e) => e.to_string(),
    };
    tracing::error!("invalid config {}: {error}; using defaults", path.display());
    let warning = match back_up(path) {
        Ok(bak) => format!("defaults used · copy in {bak}"),
        Err(e) => {
            tracing::error!("could not back up {}: {e}", path.display());
            "defaults used · fix it before changing settings".into()
        }
    };
    (Config::default(), Some(warning))
}

/// Copy a file that can't be used to `<name>.bak`, before it is replaced.
/// Returns the copy's name.
pub fn back_up(path: &Path) -> std::io::Result<String> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".bak");
    let bak = path.with_file_name(&name);
    std::fs::copy(path, &bak)?;
    tracing::warn!("copied the unusable {} to {}", path.display(), bak.display());
    Ok(name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_keeps_the_mode_and_links() {
        use std::os::unix::fs::PermissionsExt;
        let d = temp_dir("mode");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let file = d.join("real.toml");
        write_atomic(&file, "a").unwrap();
        assert_eq!(mode(&file), 0o600);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link = d.join("config.toml");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        write_atomic(&link, "b").unwrap();
        assert!(link.is_symlink());
        assert_eq!(
            (std::fs::read_to_string(&file).unwrap().as_str(), mode(&file)),
            ("b", 0o640)
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn commands_may_have_arguments() {
        let d = temp_dir("program");
        let program = |c: &str| {
            let p = AgentProfile {
                command: c.into(),
                ..Default::default()
            };
            p.program()
        };
        assert_eq!(program("claude"), ("claude".into(), vec![]));
        let (cmd, args) = program(" xagent --fast  -v ");
        assert_eq!(
            (cmd.as_str(), args),
            ("xagent", vec!["--fast".to_string(), "-v".into()])
        );
        assert!(!program("~/bin/x").0.starts_with('~'));
        let spaced = d.join("my agent");
        std::fs::write(&spaced, "").unwrap();
        let spaced = spaced.to_str().unwrap();
        assert_eq!(program(spaced), (spaced.to_string(), vec![]));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aiparty-cfg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn broken_config_is_backed_up_not_lost() {
        let d = temp_dir("broken");
        let path = d.join("config.toml");
        let text = "theme = \"nord\"\n[general\nscrollback_lines = 5\n";
        std::fs::write(&path, text).unwrap();
        let (cfg, warning) = load_from(&path);
        assert_eq!(cfg.theme, Config::default().theme);
        assert!(warning.unwrap().contains("config.toml.bak"));
        assert_eq!(std::fs::read_to_string(d.join("config.toml.bak")).unwrap(), text);
        // Loading doesn't touch the broken file; saving later replaces it whole.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        cfg.save(&path).unwrap();
        assert!(load_from(&path).1.is_none());
        assert!(!d.join("config.toml.tmp").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_config_is_created() {
        let d = temp_dir("missing");
        let path = d.join("sub/config.toml");
        let (cfg, warning) = load_from(&path);
        assert!(warning.is_none());
        assert!(!cfg.profiles.is_empty());
        let (again, warning) = load_from(&path);
        assert!(warning.is_none());
        assert_eq!(again.profiles.len(), cfg.profiles.len());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn config_roundtrip() {
        let mut cfg = Config::default();
        cfg.keys.insert("next_tab".into(), "alt+l".into());
        let text = toml::to_string_pretty(&cfg).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.profiles, cfg.profiles);
        assert_eq!(back.keys.get("next_tab").unwrap(), "alt+l");
        assert_eq!(back.notifications.cooldown_secs, 30);
    }

    #[test]
    fn partial_config_uses_defaults() {
        let cfg: Config = toml::from_str("theme = \"nord\"\n[notifications]\ndesktop = false\n").unwrap();
        assert_eq!(cfg.theme, "nord");
        assert!(!cfg.notifications.desktop);
        assert!(cfg.notifications.toasts);
    }

    #[test]
    fn finds_profile_for_command() {
        let c = Config::default();
        assert_eq!(c.profile_for_command("claude").unwrap().name, "claude");
        assert_eq!(c.profile_for_command("codex").unwrap().name, "codex");
        assert!(c.profile_for_command("zsh").is_none());
        assert!(c.profile_for_command("").is_none());
        let mut c2 = c.clone();
        c2.profiles.push(AgentProfile {
            name: "x".into(),
            command: "/usr/bin/xagent --fast".into(),
            ..Default::default()
        });
        assert_eq!(c2.profile_for_command("xagent").unwrap().name, "x");
    }

    #[test]
    fn briefing_defaults_by_agent() {
        let p = default_profiles();
        let get = |n: &str| p.iter().find(|x| x.name == n).unwrap().clone();
        assert_eq!(get("claude").briefing_mode(), BriefingMode::Args);
        assert_eq!(
            get("claude").briefing_args(),
            vec!["--append-system-prompt", "{briefing}"]
        );
        assert_eq!(get("codex").briefing_mode(), BriefingMode::FirstMessage);
        assert_eq!(get("shell").briefing_mode(), BriefingMode::None);
        assert!(!get("shell").message_header());
        assert!(get("claude").message_header());
        let mut custom = AgentProfile {
            command: "/opt/bin/claude".into(),
            ..Default::default()
        };
        assert_eq!(custom.briefing_mode(), BriefingMode::Args);
        custom.briefing = Some(BriefingMode::None);
        assert_eq!(custom.briefing_mode(), BriefingMode::None);
        let boxed = AgentProfile {
            command: "aiclaude".into(),
            sandboxed: true,
            ..Default::default()
        };
        assert_eq!(boxed.briefing_mode(), BriefingMode::FirstMessage);
        let unknown = AgentProfile {
            command: "aiclaude".into(),
            ..Default::default()
        };
        assert_eq!(unknown.briefing_mode(), BriefingMode::FirstMessage);
        let off = AgentProfile {
            command: "aiclaude".into(),
            briefing: Some(BriefingMode::None),
            ..Default::default()
        };
        assert_eq!(off.briefing_mode(), BriefingMode::None);
        assert_eq!(AgentProfile::default().briefing_mode(), BriefingMode::None);
        // An old config without the new fields still gets the defaults.
        let old: Config = toml::from_str("[[profile]]\nname = \"claude\"\ncommand = \"claude\"\n").unwrap();
        assert_eq!(old.profiles[0].briefing_mode(), BriefingMode::Args);
        assert!(old.messaging.enabled);
    }

    #[test]
    fn default_patterns_compile_and_match() {
        let p = &default_profiles()[1];
        let re = regex::Regex::new(&p.idle_patterns[0]).unwrap();
        assert!(re.is_match(" Do you want to make this edit?"));
        assert!(re.is_match("Overwrite? (y/N)"));
        assert!(!re.is_match("Compiling crate"));
    }
}
