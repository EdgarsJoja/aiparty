//! Key chords, the key → Action map, and key → PTY byte encoding.

use std::collections::{BTreeMap, HashMap};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::action::Action;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    pub code: KeyCode,
    pub mods: KeyModifiers,
}

impl Chord {
    /// Normalise so that chords from config and from terminals compare equal:
    /// shifted characters are represented by the character itself.
    pub fn normalized(code: KeyCode, mods: KeyModifiers) -> Chord {
        let mods = mods & (KeyModifiers::ALT | KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        match code {
            KeyCode::Char(c) => {
                let c = if mods.contains(KeyModifiers::SHIFT) && c.is_ascii_lowercase() {
                    c.to_ascii_uppercase()
                } else {
                    c
                };
                Chord {
                    code: KeyCode::Char(c),
                    mods: mods - KeyModifiers::SHIFT,
                }
            }
            KeyCode::BackTab => Chord {
                code: KeyCode::BackTab,
                mods: mods - KeyModifiers::SHIFT,
            },
            _ => Chord { code, mods },
        }
    }

    pub fn from_event(ev: &KeyEvent) -> Chord {
        Chord::normalized(ev.code, ev.modifiers)
    }

    pub fn parse(s: &str) -> Option<Chord> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        let mut mods = KeyModifiers::NONE;
        // Split on '+' but allow a literal '+' key at the end ("alt++").
        let (mod_part, key_part) = if let Some(stripped) = s.strip_suffix("++") {
            (format!("{stripped}+"), "+".to_string())
        } else {
            match s.rfind('+') {
                Some(i) if i + 1 < s.len() => (s[..=i].to_string(), s[i + 1..].to_string()),
                _ => (String::new(), s.to_string()),
            }
        };
        for m in mod_part.split('+').filter(|m| !m.is_empty()) {
            match m.to_ascii_lowercase().as_str() {
                "alt" | "meta" | "opt" | "option" => mods |= KeyModifiers::ALT,
                "ctrl" | "control" => mods |= KeyModifiers::CONTROL,
                "shift" => mods |= KeyModifiers::SHIFT,
                _ => return None,
            }
        }
        let lower = key_part.to_ascii_lowercase();
        let code = match lower.as_str() {
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "enter" | "return" => KeyCode::Enter,
            "esc" | "escape" => KeyCode::Esc,
            "tab" => KeyCode::Tab,
            "backtab" => KeyCode::BackTab,
            "backspace" => KeyCode::Backspace,
            "delete" | "del" => KeyCode::Delete,
            "insert" | "ins" => KeyCode::Insert,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "pageup" | "pgup" => KeyCode::PageUp,
            "pagedown" | "pgdn" => KeyCode::PageDown,
            "space" => KeyCode::Char(' '),
            f if f.starts_with('f') && f.len() > 1 && f[1..].chars().all(|c| c.is_ascii_digit()) => {
                KeyCode::F(f[1..].parse().ok()?)
            }
            _ => {
                let mut chars = key_part.chars();
                let c = chars.next()?;
                if chars.next().is_some() {
                    return None;
                }
                KeyCode::Char(c)
            }
        };
        Some(Chord::normalized(code, mods))
    }

    pub fn display(&self) -> String {
        let mut parts: Vec<String> = vec![];
        if self.mods.contains(KeyModifiers::CONTROL) {
            parts.push("Ctrl".into());
        }
        if self.mods.contains(KeyModifiers::ALT) {
            parts.push("Alt".into());
        }
        if self.mods.contains(KeyModifiers::SHIFT) {
            parts.push("Shift".into());
        }
        let key = match self.code {
            KeyCode::Left => "←".into(),
            KeyCode::Right => "→".into(),
            KeyCode::Up => "↑".into(),
            KeyCode::Down => "↓".into(),
            KeyCode::Enter => "Enter".into(),
            KeyCode::Esc => "Esc".into(),
            KeyCode::Tab => "Tab".into(),
            KeyCode::BackTab => "Shift+Tab".into(),
            KeyCode::Backspace => "Backspace".into(),
            KeyCode::Delete => "Del".into(),
            KeyCode::Insert => "Ins".into(),
            KeyCode::Home => "Home".into(),
            KeyCode::End => "End".into(),
            KeyCode::PageUp => "PgUp".into(),
            KeyCode::PageDown => "PgDn".into(),
            KeyCode::F(n) => format!("F{n}"),
            KeyCode::Char(' ') => "Space".into(),
            KeyCode::Char(c) if c.is_ascii_uppercase() => format!("Shift+{c}"),
            KeyCode::Char(c) => c.to_ascii_uppercase().to_string(),
            other => format!("{other:?}"),
        };
        parts.push(key);
        parts.join("+")
    }

    /// The config-file spelling of this chord.
    pub fn to_config(self) -> String {
        let mut parts: Vec<String> = vec![];
        if self.mods.contains(KeyModifiers::CONTROL) {
            parts.push("ctrl".into());
        }
        if self.mods.contains(KeyModifiers::ALT) {
            parts.push("alt".into());
        }
        if self.mods.contains(KeyModifiers::SHIFT) {
            parts.push("shift".into());
        }
        let key = match self.code {
            KeyCode::Left => "left".into(),
            KeyCode::Right => "right".into(),
            KeyCode::Up => "up".into(),
            KeyCode::Down => "down".into(),
            KeyCode::Enter => "enter".into(),
            KeyCode::Esc => "esc".into(),
            KeyCode::Tab => "tab".into(),
            KeyCode::BackTab => "backtab".into(),
            KeyCode::Backspace => "backspace".into(),
            KeyCode::Delete => "delete".into(),
            KeyCode::Insert => "insert".into(),
            KeyCode::Home => "home".into(),
            KeyCode::End => "end".into(),
            KeyCode::PageUp => "pageup".into(),
            KeyCode::PageDown => "pagedown".into(),
            KeyCode::F(n) => format!("f{n}"),
            KeyCode::Char(' ') => "space".into(),
            KeyCode::Char(c) => c.to_string(),
            _ => "?".into(),
        };
        parts.push(key);
        parts.join("+")
    }
}

pub fn parse_chords(s: &str) -> Vec<Chord> {
    s.split_whitespace().filter_map(Chord::parse).collect()
}

#[derive(Debug, Clone, Default)]
pub struct Keymap {
    map: HashMap<Chord, Action>,
    by_action: BTreeMap<Action, Vec<Chord>>,
}

impl Keymap {
    pub fn new(overrides: &BTreeMap<String, String>) -> Keymap {
        let mut km = Keymap::default();
        // Defaults first, so a key the user chose wins over a default that
        // (perhaps added in a newer version) uses the same chord.
        for custom in [false, true] {
            for action in Action::bindable() {
                let Some(spec) = (match overrides.get(&action.name()) {
                    Some(s) if custom => Some(s.as_str()),
                    None if !custom => Some(action.default_keys()),
                    _ => None,
                }) else {
                    continue;
                };
                let chords = parse_chords(spec);
                for c in &chords {
                    km.map.insert(*c, action);
                }
                km.by_action.insert(action, chords);
            }
        }
        for name in overrides.keys() {
            if Action::from_name(name).is_none() {
                tracing::warn!("unknown action in [keys]: {name}");
            }
        }
        km
    }

    pub fn lookup(&self, ev: &KeyEvent) -> Option<Action> {
        self.map.get(&Chord::from_event(ev)).copied()
    }

    pub fn chords(&self, action: Action) -> &[Chord] {
        self.by_action.get(&action).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Display string for an action's bindings, e.g. "Alt+→".
    pub fn hint(&self, action: Action) -> String {
        self.chords(action)
            .iter()
            .map(Chord::display)
            .collect::<Vec<_>>()
            .join(" / ")
    }

    /// Other actions bound to any chord of `action`.
    pub fn conflicts(&self, action: Action) -> Vec<Action> {
        let mut out = vec![];
        for c in self.chords(action) {
            for (other, chords) in &self.by_action {
                if *other != action && chords.contains(c) && !out.contains(other) {
                    out.push(*other);
                }
            }
        }
        out
    }
}

/// Encode a key event as the bytes a terminal would send to the program.
pub fn key_to_bytes(ev: &KeyEvent, application_cursor: bool) -> Vec<u8> {
    let alt = ev.modifiers.contains(KeyModifiers::ALT);
    let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
    let shift = ev.modifiers.contains(KeyModifiers::SHIFT);
    let modnum = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let csi_mod = |final_byte: char| -> Vec<u8> { format!("\x1b[1;{modnum}{final_byte}").into_bytes() };
    let tilde = |n: u8| -> Vec<u8> {
        if modnum > 1 {
            format!("\x1b[{n};{modnum}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let cursor = |final_byte: char| -> Vec<u8> {
        if modnum > 1 {
            csi_mod(final_byte)
        } else if application_cursor {
            format!("\x1bO{final_byte}").into_bytes()
        } else {
            format!("\x1b[{final_byte}").into_bytes()
        }
    };
    let with_alt = |mut bytes: Vec<u8>| -> Vec<u8> {
        if alt {
            bytes.insert(0, 0x1b);
        }
        bytes
    };

    match ev.code {
        KeyCode::Char(c) => {
            if ctrl {
                let b = match c.to_ascii_lowercase() {
                    l @ 'a'..='z' => Some(l as u8 - b'a' + 1),
                    ' ' | '@' | '2' => Some(0),
                    '[' | '3' => Some(27),
                    '\\' | '4' => Some(28),
                    ']' | '5' => Some(29),
                    '^' | '6' => Some(30),
                    '_' | '-' | '7' => Some(31),
                    '?' | '8' => Some(127),
                    _ => None,
                };
                if let Some(b) = b {
                    return with_alt(vec![b]);
                }
            }
            let mut buf = [0u8; 4];
            with_alt(c.encode_utf8(&mut buf).as_bytes().to_vec())
        }
        KeyCode::Enter => with_alt(vec![b'\r']),
        KeyCode::Tab => with_alt(vec![b'\t']),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => with_alt(vec![if ctrl { 0x08 } else { 0x7f }]),
        KeyCode::Esc => with_alt(vec![0x1b]),
        KeyCode::Up => cursor('A'),
        KeyCode::Down => cursor('B'),
        KeyCode::Right => cursor('C'),
        KeyCode::Left => cursor('D'),
        KeyCode::Home => cursor('H'),
        KeyCode::End => cursor('F'),
        KeyCode::Insert => tilde(2),
        KeyCode::Delete => tilde(3),
        KeyCode::PageUp => tilde(5),
        KeyCode::PageDown => tilde(6),
        KeyCode::F(n @ 1..=4) => {
            let c = (b'P' + n - 1) as char;
            if modnum > 1 {
                csi_mod(c)
            } else {
                format!("\x1bO{c}").into_bytes()
            }
        }
        KeyCode::F(n) => {
            let code = match n {
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                12 => 24,
                _ => return vec![],
            };
            tilde(code)
        }
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn parse_chords_basic() {
        assert_eq!(
            Chord::parse("alt+right").unwrap(),
            Chord {
                code: KeyCode::Right,
                mods: KeyModifiers::ALT
            }
        );
        assert_eq!(
            Chord::parse("alt+shift+left").unwrap(),
            Chord {
                code: KeyCode::Left,
                mods: KeyModifiers::ALT | KeyModifiers::SHIFT
            }
        );
        assert_eq!(
            Chord::parse("alt+,").unwrap(),
            Chord {
                code: KeyCode::Char(','),
                mods: KeyModifiers::ALT
            }
        );
        assert_eq!(
            Chord::parse("alt++").unwrap(),
            Chord {
                code: KeyCode::Char('+'),
                mods: KeyModifiers::ALT
            }
        );
        assert_eq!(Chord::parse("ctrl+f5").unwrap().code, KeyCode::F(5));
        assert!(Chord::parse("hyper+x").is_none());
        assert!(Chord::parse("alt+foo").is_none());
    }

    #[test]
    fn shifted_letters_normalize() {
        let a = Chord::parse("alt+shift+t").unwrap();
        let b = Chord::from_event(&key(KeyCode::Char('T'), KeyModifiers::ALT | KeyModifiers::SHIFT));
        let c = Chord::from_event(&key(KeyCode::Char('T'), KeyModifiers::ALT));
        assert_eq!(a, b);
        assert_eq!(b, c);
    }

    #[test]
    fn config_spelling_roundtrips() {
        for s in [
            "alt+right",
            "ctrl+alt+x",
            "alt+,",
            "alt+pageup",
            "alt+esc",
            "alt+shift+left",
        ] {
            let c = Chord::parse(s).unwrap();
            assert_eq!(Chord::parse(&c.to_config()).unwrap(), c, "{s}");
        }
    }

    #[test]
    fn keymap_defaults_and_overrides() {
        let km = Keymap::new(&BTreeMap::new());
        assert_eq!(
            km.lookup(&key(KeyCode::Right, KeyModifiers::ALT)),
            Some(Action::NextTab)
        );
        assert_eq!(
            km.lookup(&key(KeyCode::Char('?'), KeyModifiers::ALT)),
            Some(Action::Help)
        );
        assert_eq!(
            km.lookup(&key(KeyCode::Char('3'), KeyModifiers::ALT)),
            Some(Action::GotoTab(3))
        );
        assert_eq!(km.lookup(&key(KeyCode::Right, KeyModifiers::NONE)), None);

        let mut o = BTreeMap::new();
        o.insert("next_tab".to_string(), "alt+j".to_string());
        let km = Keymap::new(&o);
        assert_eq!(
            km.lookup(&key(KeyCode::Char('j'), KeyModifiers::ALT)),
            Some(Action::NextTab)
        );
        assert_eq!(km.lookup(&key(KeyCode::Right, KeyModifiers::ALT)), None);
    }

    #[test]
    fn default_keymap_has_no_conflicts() {
        let km = Keymap::new(&BTreeMap::new());
        for a in Action::bindable() {
            assert!(km.conflicts(a).is_empty(), "{a:?} conflicts");
        }
    }

    #[test]
    fn bytes_for_common_keys() {
        assert_eq!(key_to_bytes(&key(KeyCode::Char('a'), KeyModifiers::NONE), false), b"a");
        assert_eq!(
            key_to_bytes(&key(KeyCode::Char('c'), KeyModifiers::CONTROL), false),
            [3]
        );
        assert_eq!(
            key_to_bytes(&key(KeyCode::Char('b'), KeyModifiers::ALT), false),
            b"\x1bb"
        );
        assert_eq!(key_to_bytes(&key(KeyCode::Enter, KeyModifiers::NONE), false), b"\r");
        assert_eq!(key_to_bytes(&key(KeyCode::Up, KeyModifiers::NONE), false), b"\x1b[A");
        assert_eq!(key_to_bytes(&key(KeyCode::Up, KeyModifiers::NONE), true), b"\x1bOA");
        assert_eq!(
            key_to_bytes(&key(KeyCode::Right, KeyModifiers::CONTROL), true),
            b"\x1b[1;5C"
        );
        assert_eq!(
            key_to_bytes(&key(KeyCode::Delete, KeyModifiers::NONE), false),
            b"\x1b[3~"
        );
        assert_eq!(key_to_bytes(&key(KeyCode::F(1), KeyModifiers::NONE), false), b"\x1bOP");
        assert_eq!(
            key_to_bytes(&key(KeyCode::F(5), KeyModifiers::NONE), false),
            b"\x1b[15~"
        );
        assert_eq!(
            key_to_bytes(&key(KeyCode::Backspace, KeyModifiers::NONE), false),
            [0x7f]
        );
        assert_eq!(
            key_to_bytes(&key(KeyCode::BackTab, KeyModifiers::SHIFT), false),
            b"\x1b[Z"
        );
        assert_eq!(
            key_to_bytes(&key(KeyCode::Char('é'), KeyModifiers::NONE), false),
            "é".as_bytes()
        );
    }
}
