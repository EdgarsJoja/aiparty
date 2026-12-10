use std::collections::BTreeMap;
use std::path::PathBuf;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: String,
    pub general: GeneralConfig,
    pub notifications: NotificationConfig,
    pub appearance: AppearanceConfig,
    /// Action name -> space-separated list of chords, e.g. `next_tab = "alt+right"`.
    pub keys: BTreeMap<String, String>,
    #[serde(rename = "profile")]
    pub profiles: Vec<AgentProfile>,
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
    pub show_status_bar: bool,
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
            show_status_bar: true,
        }
    }
}

const APPROVAL_PATTERNS: &[&str] = &[
    r"Do you want to",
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
            keys: BTreeMap::new(),
            profiles: default_profiles(),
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

    pub fn save(&self, path: &PathBuf) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, text)
    }
}

/// Load the config file, writing a default one if it doesn't exist yet.
pub fn load_or_create() -> (Config, PathBuf) {
    let path = config_dir().unwrap_or_else(|| PathBuf::from(".")).join("config.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(mut cfg) => {
                if cfg.profiles.is_empty() {
                    cfg.profiles = default_profiles();
                }
                (cfg, path)
            }
            Err(e) => {
                tracing::error!("invalid config {}: {e}; using defaults", path.display());
                (Config::default(), path)
            }
        },
        Err(_) => {
            let cfg = Config::default();
            if let Err(e) = cfg.save(&path) {
                tracing::warn!("could not write default config: {e}");
            }
            (cfg, path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn default_patterns_compile_and_match() {
        let p = &default_profiles()[1];
        let re = regex::Regex::new(&p.idle_patterns[0]).unwrap();
        assert!(re.is_match(" Do you want to make this edit?"));
        assert!(re.is_match("Overwrite? (y/N)"));
        assert!(!re.is_match("Compiling crate"));
    }
}
