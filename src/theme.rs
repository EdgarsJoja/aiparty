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
    /// The 16 terminal colours (black, red, … bright white) used for tab output.
    pub ansi: [Color; 16],
}

const fn hex(v: u32) -> Color {
    Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn rgb_of(c: Color) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Black => (0, 0, 0),
        Color::White => (255, 255, 255),
        _ => (128, 128, 128),
    }
}

/// WCAG relative luminance.
pub fn luminance(c: Color) -> f64 {
    let (r, g, b) = rgb_of(c);
    let f = |v: u8| {
        let c = v as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
}

/// WCAG contrast ratio (1–21).
pub fn contrast(a: Color, b: Color) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn mix(a: Color, b: Color, t: f64) -> Color {
    let (ar, ag, ab) = rgb_of(a);
    let (br, bg, bb) = rgb_of(b);
    let m = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t).round() as u8;
    Color::Rgb(m(ar, br), m(ag, bg), m(ab, bb))
}

/// Move `c` away from `bg` (darker on light backgrounds, lighter on dark ones)
/// until it reaches `min` contrast.
pub fn ensure_contrast(c: Color, bg: Color, min: f64) -> Color {
    let target = if luminance(bg) > 0.4 {
        Color::Rgb(0, 0, 0)
    } else {
        Color::Rgb(255, 255, 255)
    };
    let mut out = c;
    for step in 1..=20 {
        if contrast(out, bg) >= min {
            break;
        }
        out = mix(c, target, step as f64 * 0.05);
    }
    out
}

impl Theme {
    pub fn is_light(&self) -> bool {
        luminance(self.bg) > 0.4
    }

    /// Text colour for something drawn on a filled `fill` colour (badges, buttons).
    pub fn on(&self, fill: Color) -> Color {
        for c in [self.bg, self.fg] {
            if contrast(c, fill) >= 4.5 {
                return c;
            }
        }
        [self.bg, self.fg, Color::Rgb(0, 0, 0), Color::Rgb(255, 255, 255)]
            .into_iter()
            .max_by(|a, b| contrast(*a, fill).total_cmp(&contrast(*b, fill)))
            .unwrap_or(self.fg)
    }

    /// Keep text readable whatever the palette (also applied to user themes).
    pub fn normalize(&mut self) {
        let bg = self.bg;
        self.fg = ensure_contrast(self.fg, bg, 6.0);
        self.muted = ensure_contrast(self.muted, bg, 3.5);
        self.tab_inactive_fg = ensure_contrast(self.tab_inactive_fg, bg, 3.5);
        for c in [
            &mut self.success,
            &mut self.warning,
            &mut self.error,
            &mut self.info,
            &mut self.accent,
        ] {
            *c = ensure_contrast(*c, bg, 3.0);
        }
        self.border_focused = ensure_contrast(self.border_focused, bg, 3.0);
        self.selection_fg = ensure_contrast(self.selection_fg, self.selection_bg, 4.5);
        // Terminal colours 1..15 must be readable as text; 0 is often used as a background.
        for c in self.ansi.iter_mut().skip(1) {
            *c = ensure_contrast(*c, bg, 3.0);
        }
        self.accent_fg = self.on(self.accent);
        self.tab_active_fg = self.on(self.tab_active_bg);
    }
}

/// Colours of a built-in theme.
struct Spec {
    name: &'static str,
    bg: u32,
    surface: u32,
    /// Borders and selection background.
    surface2: u32,
    fg: u32,
    muted: u32,
    accent: u32,
    success: u32,
    warning: u32,
    error: u32,
    info: u32,
    ansi: [u32; 16],
}

fn make(s: &Spec) -> Theme {
    let mut t = Theme {
        name: s.name.into(),
        bg: hex(s.bg),
        surface: hex(s.surface),
        fg: hex(s.fg),
        muted: hex(s.muted),
        accent: hex(s.accent),
        accent_fg: hex(s.bg),
        border: hex(s.surface2),
        border_focused: hex(s.accent),
        tab_active_bg: hex(s.accent),
        tab_active_fg: hex(s.bg),
        tab_inactive_fg: hex(s.muted),
        success: hex(s.success),
        warning: hex(s.warning),
        error: hex(s.error),
        info: hex(s.info),
        selection_bg: hex(s.surface2),
        selection_fg: hex(s.fg),
        ansi: s.ansi.map(hex),
    };
    t.normalize();
    t
}

/// A palette whose bright colours equal the normal ones.
const fn same_brights(base: [u32; 8], bright_black: u32, bright_white: u32) -> [u32; 16] {
    [
        base[0],
        base[1],
        base[2],
        base[3],
        base[4],
        base[5],
        base[6],
        base[7],
        bright_black,
        base[1],
        base[2],
        base[3],
        base[4],
        base[5],
        base[6],
        bright_white,
    ]
}

#[rustfmt::skip]
const SPECS: &[Spec] = &[
    // ----- dark
    Spec { name: "catppuccin-mocha", bg: 0x1e1e2e, surface: 0x181825, surface2: 0x45475a, fg: 0xcdd6f4, muted: 0x7f849c,
        accent: 0xcba6f7, success: 0xa6e3a1, warning: 0xf9e2af, error: 0xf38ba8, info: 0x89b4fa,
        ansi: same_brights([0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de], 0x585b70, 0xa6adc8) },
    Spec { name: "catppuccin-macchiato", bg: 0x24273a, surface: 0x1e2030, surface2: 0x494d64, fg: 0xcad3f5, muted: 0x8087a2,
        accent: 0xc6a0f6, success: 0xa6da95, warning: 0xeed49f, error: 0xed8796, info: 0x8aadf4,
        ansi: same_brights([0x494d64, 0xed8796, 0xa6da95, 0xeed49f, 0x8aadf4, 0xf5bde6, 0x8bd5ca, 0xb8c0e0], 0x5b6078, 0xa5adcb) },
    Spec { name: "catppuccin-frappe", bg: 0x303446, surface: 0x292c3c, surface2: 0x51576d, fg: 0xc6d0f5, muted: 0x838ba7,
        accent: 0xca9ee6, success: 0xa6d189, warning: 0xe5c890, error: 0xe78284, info: 0x8caaee,
        ansi: same_brights([0x51576d, 0xe78284, 0xa6d189, 0xe5c890, 0x8caaee, 0xf4b8e4, 0x81c8be, 0xb5bfe2], 0x626880, 0xa5adce) },
    Spec { name: "tokyo-night", bg: 0x1a1b26, surface: 0x16161e, surface2: 0x3b4261, fg: 0xc0caf5, muted: 0x565f89,
        accent: 0x7aa2f7, success: 0x9ece6a, warning: 0xe0af68, error: 0xf7768e, info: 0x7dcfff,
        ansi: same_brights([0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6], 0x414868, 0xc0caf5) },
    Spec { name: "tokyo-night-storm", bg: 0x24283b, surface: 0x1f2335, surface2: 0x414868, fg: 0xc0caf5, muted: 0x565f89,
        accent: 0x7aa2f7, success: 0x9ece6a, warning: 0xe0af68, error: 0xf7768e, info: 0x7dcfff,
        ansi: same_brights([0x1d202f, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6], 0x414868, 0xc0caf5) },
    Spec { name: "gruvbox-dark", bg: 0x282828, surface: 0x1d2021, surface2: 0x504945, fg: 0xebdbb2, muted: 0x928374,
        accent: 0xfe8019, success: 0xb8bb26, warning: 0xfabd2f, error: 0xfb4934, info: 0x83a598,
        ansi: [0x282828, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
               0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2] },
    Spec { name: "nord", bg: 0x2e3440, surface: 0x272c36, surface2: 0x4c566a, fg: 0xd8dee9, muted: 0x7b88a1,
        accent: 0x88c0d0, success: 0xa3be8c, warning: 0xebcb8b, error: 0xbf616a, info: 0x81a1c1,
        ansi: [0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
               0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4] },
    Spec { name: "dracula", bg: 0x282a36, surface: 0x21222c, surface2: 0x44475a, fg: 0xf8f8f2, muted: 0x6272a4,
        accent: 0xbd93f9, success: 0x50fa7b, warning: 0xf1fa8c, error: 0xff5555, info: 0x8be9fd,
        ansi: [0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
               0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff] },
    Spec { name: "one-dark", bg: 0x282c34, surface: 0x21252b, surface2: 0x3e4451, fg: 0xabb2bf, muted: 0x5c6370,
        accent: 0x61afef, success: 0x98c379, warning: 0xe5c07b, error: 0xe06c75, info: 0x56b6c2,
        ansi: same_brights([0x282c34, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf], 0x5c6370, 0xffffff) },
    Spec { name: "solarized-dark", bg: 0x002b36, surface: 0x00212b, surface2: 0x073642, fg: 0x93a1a1, muted: 0x657b83,
        accent: 0x268bd2, success: 0x859900, warning: 0xb58900, error: 0xdc322f, info: 0x2aa198,
        ansi: [0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
               0x586e75, 0xcb4b16, 0x859900, 0xb58900, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3] },
    Spec { name: "rose-pine", bg: 0x191724, surface: 0x1f1d2e, surface2: 0x403d52, fg: 0xe0def4, muted: 0x6e6a86,
        accent: 0xc4a7e7, success: 0x9ccfd8, warning: 0xf6c177, error: 0xeb6f92, info: 0xebbcba,
        ansi: same_brights([0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4], 0x6e6a86, 0xe0def4) },
    Spec { name: "rose-pine-moon", bg: 0x232136, surface: 0x2a273f, surface2: 0x44415a, fg: 0xe0def4, muted: 0x6e6a86,
        accent: 0xc4a7e7, success: 0x9ccfd8, warning: 0xf6c177, error: 0xeb6f92, info: 0xea9a97,
        ansi: same_brights([0x393552, 0xeb6f92, 0x3e8fb0, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xea9a97, 0xe0def4], 0x6e6a86, 0xe0def4) },
    Spec { name: "kanagawa", bg: 0x1f1f28, surface: 0x16161d, surface2: 0x54546d, fg: 0xdcd7ba, muted: 0x727169,
        accent: 0x7e9cd8, success: 0x98bb6c, warning: 0xe6c384, error: 0xff5d62, info: 0x7fb4ca,
        ansi: [0x090618, 0xc34043, 0x76946a, 0xc0a36e, 0x7e9cd8, 0x957fb8, 0x6a9589, 0xc8c093,
               0x727169, 0xe82424, 0x98bb6c, 0xe6c384, 0x7fb4ca, 0x938aa9, 0x7aa89f, 0xdcd7ba] },
    Spec { name: "everforest-dark", bg: 0x2d353b, surface: 0x272e33, surface2: 0x475258, fg: 0xd3c6aa, muted: 0x859289,
        accent: 0xa7c080, success: 0x83c092, warning: 0xdbbc7f, error: 0xe67e80, info: 0x7fbbb3,
        ansi: same_brights([0x343f44, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa], 0x859289, 0xd3c6aa) },
    Spec { name: "monokai", bg: 0x272822, surface: 0x1e1f1c, surface2: 0x49483e, fg: 0xf8f8f2, muted: 0x75715e,
        accent: 0xae81ff, success: 0xa6e22e, warning: 0xe6db74, error: 0xf92672, info: 0x66d9ef,
        ansi: same_brights([0x272822, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf8f8f2], 0x75715e, 0xf9f8f5) },
    Spec { name: "github-dark", bg: 0x0d1117, surface: 0x010409, surface2: 0x30363d, fg: 0xe6edf3, muted: 0x7d8590,
        accent: 0x58a6ff, success: 0x3fb950, warning: 0xd29922, error: 0xf85149, info: 0x39c5cf,
        ansi: [0x484f58, 0xff7b72, 0x3fb950, 0xd29922, 0x58a6ff, 0xbc8cff, 0x39c5cf, 0xb1bac4,
               0x6e7681, 0xffa198, 0x56d364, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x56d4dd, 0xffffff] },
    // ----- light (terminal "white" is a grey so text printed in it stays readable)
    Spec { name: "catppuccin-latte", bg: 0xeff1f5, surface: 0xe6e9ef, surface2: 0xbcc0cc, fg: 0x4c4f69, muted: 0x6c6f85,
        accent: 0x8839ef, success: 0x40a02b, warning: 0xdf8e1d, error: 0xd20f39, info: 0x1e66f5,
        ansi: same_brights([0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0x7c7f93], 0x6c6f85, 0x4c4f69) },
    Spec { name: "solarized-light", bg: 0xfdf6e3, surface: 0xeee8d5, surface2: 0xddd6c1, fg: 0x586e75, muted: 0x839496,
        accent: 0x268bd2, success: 0x859900, warning: 0xb58900, error: 0xdc322f, info: 0x2aa198,
        ansi: [0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0x657b83,
               0x586e75, 0xcb4b16, 0x859900, 0xb58900, 0x268bd2, 0x6c71c4, 0x2aa198, 0x073642] },
    Spec { name: "github-light", bg: 0xffffff, surface: 0xf6f8fa, surface2: 0xd0d7de, fg: 0x1f2328, muted: 0x656d76,
        accent: 0x0969da, success: 0x1a7f37, warning: 0x9a6700, error: 0xcf222e, info: 0x1b7c83,
        ansi: [0x24292f, 0xcf222e, 0x116329, 0x4d2d00, 0x0969da, 0x8250df, 0x1b7c83, 0x6e7781,
               0x57606a, 0xa40e26, 0x1a7f37, 0x633c01, 0x218bff, 0xa475f9, 0x3192aa, 0x8c959f] },
    Spec { name: "gruvbox-light", bg: 0xfbf1c7, surface: 0xf2e5bc, surface2: 0xd5c4a1, fg: 0x3c3836, muted: 0x7c6f64,
        accent: 0xaf3a03, success: 0x79740e, warning: 0xb57614, error: 0x9d0006, info: 0x076678,
        ansi: [0xfbf1c7, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0x7c6f64,
               0x928374, 0x9d0006, 0x79740e, 0xb57614, 0x076678, 0x8f3f71, 0x427b58, 0x3c3836] },
    Spec { name: "rose-pine-dawn", bg: 0xfaf4ed, surface: 0xfffaf3, surface2: 0xdfdad9, fg: 0x575279, muted: 0x797593,
        accent: 0x907aa9, success: 0x56949f, warning: 0xea9d34, error: 0xb4637a, info: 0x286983,
        ansi: same_brights([0xf2e9e1, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x575279], 0x9893a5, 0x575279) },
    Spec { name: "one-light", bg: 0xfafafa, surface: 0xf0f0f0, surface2: 0xd4d4d4, fg: 0x383a42, muted: 0x696c77,
        accent: 0x4078f2, success: 0x50a14f, warning: 0xc18401, error: 0xe45649, info: 0x0184bc,
        ansi: same_brights([0x383a42, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc, 0x696c77], 0xa0a1a7, 0x383a42) },
    Spec { name: "tokyo-night-day", bg: 0xe1e2e7, surface: 0xd0d5e3, surface2: 0xa8aecb, fg: 0x3760bf, muted: 0x6172b0,
        accent: 0x2e7de9, success: 0x587539, warning: 0x8c6c3e, error: 0xf52a65, info: 0x007197,
        ansi: same_brights([0xe9e9ed, 0xf52a65, 0x587539, 0x8c6c3e, 0x2e7de9, 0x9854f1, 0x007197, 0x6172b0], 0xa1a6c5, 0x3760bf) },
    Spec { name: "everforest-light", bg: 0xfdf6e3, surface: 0xf4f0d9, surface2: 0xe0dcc7, fg: 0x5c6a72, muted: 0x829181,
        accent: 0x3a94c5, success: 0x8da101, warning: 0xdfa000, error: 0xf85552, info: 0x35a77c,
        ansi: same_brights([0x5c6a72, 0xf85552, 0x8da101, 0xdfa000, 0x3a94c5, 0xdf69ba, 0x35a77c, 0x829181], 0xa6b0a0, 0x5c6a72) },
];

pub fn builtin() -> Vec<Theme> {
    SPECS.iter().map(make).collect()
}

/// A user theme file: `base` plus any slot overrides as "#rrggbb".
#[derive(Debug, Deserialize)]
struct ThemeFile {
    name: Option<String>,
    base: Option<String>,
    /// Optional 16 terminal colours.
    ansi: Option<Vec<String>>,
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
    if let Some(ansi) = &file.ansi {
        if ansi.len() != 16 {
            return Err(format!("ansi needs 16 colours, got {}", ansi.len()));
        }
        for (i, v) in ansi.iter().enumerate() {
            theme.ansi[i] = parse_color(v).ok_or_else(|| format!("bad ansi colour {i}: {v}"))?;
        }
    }
    theme.normalize();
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
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 24);
    }

    const LIGHT: &[&str] = &[
        "catppuccin-latte",
        "solarized-light",
        "github-light",
        "gruvbox-light",
        "rose-pine-dawn",
        "one-light",
        "tokyo-night-day",
        "everforest-light",
    ];

    #[test]
    fn every_theme_is_readable() {
        for t in builtin() {
            let n = &t.name;
            assert!(contrast(t.fg, t.bg) >= 6.0, "{n}: fg {:.1}", contrast(t.fg, t.bg));
            assert!(contrast(t.muted, t.bg) >= 3.5, "{n}: muted");
            for (slot, c) in [
                ("success", t.success),
                ("warning", t.warning),
                ("error", t.error),
                ("info", t.info),
            ] {
                assert!(contrast(c, t.bg) >= 3.0, "{n}: {slot} {:.1}", contrast(c, t.bg));
            }
            for fill in [t.accent, t.warning, t.error, t.success, t.tab_active_bg] {
                assert!(contrast(t.on(fill), fill) >= 4.5, "{n}: text on fill");
            }
            assert!(contrast(t.selection_fg, t.selection_bg) >= 4.5, "{n}: selection");
            for (i, c) in t.ansi.iter().enumerate().skip(1) {
                assert!(contrast(*c, t.bg) >= 3.0, "{n}: ansi {i}");
            }
            assert_eq!(t.is_light(), LIGHT.contains(&n.as_str()), "{n}: is_light");
        }
    }

    #[test]
    fn user_theme_ansi_override() {
        let ansi: Vec<String> = (0..16).map(|i| format!("\"#{:02x}0000\"", i * 10)).collect();
        let text = format!("base = \"github-light\"\nansi = [{}]\n", ansi.join(","));
        let t = parse_theme_file(&text, "x", &builtin()).unwrap();
        assert_eq!(t.ansi[0], Color::Rgb(0, 0, 0));
        assert!(parse_theme_file("ansi = [\"#000000\"]\n", "x", &builtin()).is_err());
    }

    #[test]
    fn user_theme_overrides_slots() {
        let t = parse_theme_file("base = \"nord\"\naccent = \"#ff0000\"\n", "mine", &builtin()).unwrap();
        assert_eq!(t.name, "mine");
        assert_eq!(t.accent, Color::Rgb(255, 0, 0));
        assert_eq!(t.bg, builtin().iter().find(|t| t.name == "nord").unwrap().bg);
    }

    #[test]
    fn user_theme_rejects_bad_slot() {
        assert!(parse_theme_file("nope = \"#000000\"\n", "x", &builtin()).is_err());
        assert!(parse_theme_file("bg = \"red\"\n", "x", &builtin()).is_err());
    }
}
