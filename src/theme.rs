//! Semantic colour themes. Widgets only use these slots, never raw colours.

use std::collections::BTreeMap;
use std::path::Path;

use ratatui::style::Color;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub name: String,
    pub bg: Color,
    /// Background of overlays/dialogs.
    pub surface: Color,
    pub fg: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_fg: Color,
    pub border: Color,
    pub border_focused: Color,
    pub tab_active_bg: Color,
    pub tab_active_fg: Color,
    pub tab_inactive_fg: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub info: Color,
    pub selection_bg: Color,
    pub selection_fg: Color,
}

const fn hex(v: u32) -> Color {
    Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

#[allow(clippy::too_many_arguments)]
fn make(
    name: &str,
    bg: u32,
    surface: u32,
    surface2: u32,
    fg: u32,
    muted: u32,
    accent: u32,
    success: u32,
    warning: u32,
    error: u32,
    info: u32,
) -> Theme {
    Theme {
        name: name.into(),
        bg: hex(bg),
        surface: hex(surface),
        fg: hex(fg),
        muted: hex(muted),
        accent: hex(accent),
        accent_fg: hex(bg),
        border: hex(surface2),
        border_focused: hex(accent),
        tab_active_bg: hex(accent),
        tab_active_fg: hex(bg),
        tab_inactive_fg: hex(muted),
        success: hex(success),
        warning: hex(warning),
        error: hex(error),
        info: hex(info),
        selection_bg: hex(surface2),
        selection_fg: hex(fg),
    }
}

pub fn builtin() -> Vec<Theme> {
    vec![
        make(
            "catppuccin-mocha",
            0x1e1e2e,
            0x181825,
            0x45475a,
            0xcdd6f4,
            0x7f849c,
            0xcba6f7,
            0xa6e3a1,
            0xf9e2af,
            0xf38ba8,
            0x89b4fa,
        ),
        make(
            "catppuccin-macchiato",
            0x24273a,
            0x1e2030,
            0x494d64,
            0xcad3f5,
            0x8087a2,
            0xc6a0f6,
            0xa6da95,
            0xeed49f,
            0xed8796,
            0x8aadf4,
        ),
        make(
            "catppuccin-frappe",
            0x303446,
            0x292c3c,
            0x51576d,
            0xc6d0f5,
            0x838ba7,
            0xca9ee6,
            0xa6d189,
            0xe5c890,
            0xe78284,
            0x8caaee,
        ),
        make(
            "catppuccin-latte",
            0xeff1f5,
            0xe6e9ef,
            0xbcc0cc,
            0x4c4f69,
            0x8c8fa1,
            0x8839ef,
            0x40a02b,
            0xdf8e1d,
            0xd20f39,
            0x1e66f5,
        ),
        make(
            "tokyo-night",
            0x1a1b26,
            0x16161e,
            0x3b4261,
            0xc0caf5,
            0x565f89,
            0x7aa2f7,
            0x9ece6a,
            0xe0af68,
            0xf7768e,
            0x7dcfff,
        ),
        make(
            "gruvbox-dark",
            0x282828,
            0x1d2021,
            0x504945,
            0xebdbb2,
            0x928374,
            0xfe8019,
            0xb8bb26,
            0xfabd2f,
            0xfb4934,
            0x83a598,
        ),
        make(
            "nord", 0x2e3440, 0x272c36, 0x4c566a, 0xd8dee9, 0x7b88a1, 0x88c0d0, 0xa3be8c, 0xebcb8b, 0xbf616a, 0x81a1c1,
        ),
        make(
            "dracula", 0x282a36, 0x21222c, 0x44475a, 0xf8f8f2, 0x6272a4, 0xbd93f9, 0x50fa7b, 0xf1fa8c, 0xff5555,
            0x8be9fd,
        ),
    ]
}

/// A user theme file: `base` plus any slot overrides as "#rrggbb".
#[derive(Debug, Deserialize)]
struct ThemeFile {
    name: Option<String>,
    base: Option<String>,
    #[serde(flatten)]
    slots: BTreeMap<String, String>,
}

pub fn parse_color(s: &str) -> Option<Color> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    u32::from_str_radix(s, 16).ok().map(hex)
}

fn apply_slot(t: &mut Theme, key: &str, c: Color) -> bool {
    let slot = match key {
        "bg" => &mut t.bg,
        "surface" => &mut t.surface,
        "fg" => &mut t.fg,
        "muted" => &mut t.muted,
        "accent" => &mut t.accent,
        "accent_fg" => &mut t.accent_fg,
        "border" => &mut t.border,
        "border_focused" => &mut t.border_focused,
        "tab_active_bg" => &mut t.tab_active_bg,
        "tab_active_fg" => &mut t.tab_active_fg,
        "tab_inactive_fg" => &mut t.tab_inactive_fg,
        "success" => &mut t.success,
        "warning" => &mut t.warning,
        "error" => &mut t.error,
        "info" => &mut t.info,
        "selection_bg" => &mut t.selection_bg,
        "selection_fg" => &mut t.selection_fg,
        _ => return false,
    };
    *slot = c;
    true
}

pub fn parse_theme_file(text: &str, fallback_name: &str, builtins: &[Theme]) -> Result<Theme, String> {
    let file: ThemeFile = toml::from_str(text).map_err(|e| e.to_string())?;
    let base_name = file.base.as_deref().unwrap_or("catppuccin-mocha");
    let mut theme = builtins
        .iter()
        .find(|t| t.name == base_name)
        .cloned()
        .ok_or_else(|| format!("unknown base theme '{base_name}'"))?;
    theme.name = file.name.unwrap_or_else(|| fallback_name.to_string());
    for (k, v) in &file.slots {
        let c = parse_color(v).ok_or_else(|| format!("bad colour for {k}: {v}"))?;
        if !apply_slot(&mut theme, k, c) {
            return Err(format!("unknown slot '{k}'"));
        }
    }
    Ok(theme)
}

/// Built-in themes followed by user themes from `<config>/themes/*.toml`.
pub fn load_all(config_dir: Option<&Path>) -> Vec<Theme> {
    let mut themes = builtin();
    let Some(dir) = config_dir.map(|d| d.join("themes")) else {
        return themes;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return themes;
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    let builtins = builtin();
    for path in paths {
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("custom")
            .to_string();
        match std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|t| parse_theme_file(&t, &stem, &builtins))
        {
            Ok(t) => {
                themes.retain(|x| x.name != t.name);
                themes.push(t);
            }
            Err(e) => tracing::warn!("theme {}: {e}", path.display()),
        }
    }
    themes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_have_unique_names() {
        let t = builtin();
        let mut names: Vec<_> = t.iter().map(|t| t.name.clone()).collect();
        names.dedup();
        assert_eq!(names.len(), 8);
    }

    #[test]
    fn user_theme_overrides_slots() {
        let t = parse_theme_file("base = \"nord\"\naccent = \"#ff0000\"\n", "mine", &builtin()).unwrap();
        assert_eq!(t.name, "mine");
        assert_eq!(t.accent, Color::Rgb(255, 0, 0));
        assert_eq!(t.bg, builtin()[6].bg);
    }

    #[test]
    fn user_theme_rejects_bad_slot() {
        assert!(parse_theme_file("nope = \"#000000\"\n", "x", &builtin()).is_err());
        assert!(parse_theme_file("bg = \"red\"\n", "x", &builtin()).is_err());
    }
}
