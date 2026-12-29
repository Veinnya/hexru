//! Key bindings.

use crate::app::action::{Action, Mode};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// A key press reduced to what bindings distinguish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Key {
    code: KeyCode,
    mods: KeyModifiers,
}

impl From<KeyEvent> for Key {
    fn from(e: KeyEvent) -> Self {
        let mut mods =
            e.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
        // Terminals disagree on reporting shift for characters and backtab;
        // the code already says it.
        if matches!(e.code, KeyCode::Char(_) | KeyCode::BackTab) {
            mods.remove(KeyModifiers::SHIFT);
        }
        Self { code: e.code, mods }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup {
    Action(Action),
    /// The keys so far begin a longer binding.
    Pending,
    None,
}

#[derive(Debug, Clone)]
struct Binding {
    mode: Mode,
    keys: Vec<Key>,
    text: String,
    action: Action,
}

#[derive(Debug, Clone)]
pub struct Keymap {
    bindings: Vec<Binding>,
}

const MOTION_AND_VIEW: &[(&str, Action)] = &[
    ("h", Action::Left),
    ("j", Action::Down),
    ("k", Action::Up),
    ("l", Action::Right),
    ("0", Action::RowStart),
    ("$", Action::RowEnd),
    ("w", Action::NextWord),
    ("b", Action::PrevWord),
    ("g g", Action::FileStart),
    ("G", Action::FileEnd),
    ("ctrl-f", Action::PageDown),
    ("ctrl-b", Action::PageUp),
    ("ctrl-d", Action::HalfDown),
    ("ctrl-u", Action::HalfUp),
    ("m", Action::ToggleBookmark),
    ("]", Action::NextBookmark),
    ("[", Action::PrevBookmark),
    ("'", Action::Bookmarks),
    ("s", Action::Strings),
    ("t", Action::Fields),
    ("/", Action::Search),
    ("n", Action::NextMatch),
    ("N", Action::PrevMatch),
    ("D", Action::NextDiff),
    ("U", Action::PrevDiff),
    (":", Action::Command),
    ("ctrl-p", Action::Palette),
    ("e", Action::ToggleEndian),
    ("I", Action::ToggleInspector),
    ("T", Action::NextTheme),
    ("M", Action::ToggleMinimap),
    ("x", Action::Delete),
];

const NORMAL: &[(&str, Action)] = &[
    ("i", Action::Insert),
    ("a", Action::Append),
    ("R", Action::Replace),
    ("v", Action::Visual),
    ("esc", Action::Normal),
    ("u", Action::Undo),
    ("ctrl-r", Action::Redo),
    ("y y", Action::CopyHex),
    ("y t", Action::CopyText),
    ("y c", Action::CopyC),
    ("p", Action::Paste),
    ("P", Action::PasteText),
    ("q", Action::Quit),
];

const VISUAL: &[(&str, Action)] = &[
    ("v", Action::Normal),
    ("esc", Action::Normal),
    ("d", Action::Delete),
    ("y y", Action::CopyHex),
    ("y t", Action::CopyText),
    ("y c", Action::CopyC),
    ("p", Action::Paste),
    ("P", Action::PasteText),
];

const TYPING: &[(&str, Action)] = &[("esc", Action::Normal)];

const EVERYWHERE: &[(&str, Action)] = &[
    ("left", Action::Left),
    ("down", Action::Down),
    ("up", Action::Up),
    ("right", Action::Right),
    ("home", Action::RowStart),
    ("end", Action::RowEnd),
    ("pagedown", Action::PageDown),
    ("pageup", Action::PageUp),
    ("tab", Action::TogglePane),
    ("ctrl-s", Action::Save),
];

impl Default for Keymap {
    fn default() -> Self {
        let mut map = Self {
            bindings: Vec::new(),
        };
        let sets = [
            (Mode::Normal, [NORMAL, MOTION_AND_VIEW, EVERYWHERE]),
            (Mode::Visual, [VISUAL, MOTION_AND_VIEW, EVERYWHERE]),
            (Mode::Insert, [TYPING, EVERYWHERE, &[]]),
            (Mode::Replace, [TYPING, EVERYWHERE, &[]]),
        ];
        for (mode, tables) in sets {
            for (keys, action) in tables.into_iter().flatten() {
                let bound = map.bind(mode, keys, Some(*action));
                debug_assert!(bound.is_ok(), "{keys}");
            }
        }
        map
    }
}

impl Keymap {
    /// Binds a sequence such as `g g` or `ctrl-f`; `None` unbinds it.
    pub fn bind(&mut self, mode: Mode, keys: &str, action: Option<Action>) -> Result<(), String> {
        let parsed: Vec<Key> = keys
            .split_whitespace()
            .map(parse_key)
            .collect::<Result<_, _>>()?;
        if parsed.is_empty() {
            return Err("the key is empty".into());
        }
        // Of two bindings where one begins the other, only one could fire.
        self.bindings.retain(|b| {
            b.mode != mode || !(b.keys.starts_with(&parsed) || parsed.starts_with(&b.keys))
        });
        if let Some(action) = action {
            self.bindings.push(Binding {
                mode,
                keys: parsed,
                text: keys.split_whitespace().collect::<Vec<_>>().join(" "),
                action,
            });
        }
        Ok(())
    }

    pub fn lookup(&self, mode: Mode, seq: &[KeyEvent]) -> Lookup {
        let seq: Vec<Key> = seq.iter().map(|e| Key::from(*e)).collect();
        let mut candidates = self
            .bindings
            .iter()
            .filter(|b| b.mode == mode && b.keys.starts_with(&seq));
        match candidates.next() {
            Some(b) if b.keys.len() == seq.len() => Lookup::Action(b.action),
            Some(_) => Lookup::Pending,
            None => Lookup::None,
        }
    }

    /// The keys to show for an action, preferring normal mode.
    pub fn keys_for(&self, action: Action) -> Option<String> {
        let mut found = self.bindings.iter().filter(|b| b.action == action);
        let first = found.clone().next();
        let normal = found.find(|b| b.mode == Mode::Normal);
        normal.or(first).map(|b| b.text.clone())
    }
}

fn parse_key(text: &str) -> Result<Key, String> {
    let bad = || format!("unknown key `{text}`");
    let mut mods = KeyModifiers::NONE;
    let mut rest = text;
    loop {
        let (flag, after) = if let Some(r) = rest.strip_prefix("ctrl-") {
            (KeyModifiers::CONTROL, r)
        } else if let Some(r) = rest.strip_prefix("alt-") {
            (KeyModifiers::ALT, r)
        } else if let Some(r) = rest.strip_prefix("shift-") {
            (KeyModifiers::SHIFT, r)
        } else {
            break;
        };
        mods |= flag;
        rest = after;
    }
    let code = match rest {
        "esc" => KeyCode::Esc,
        "enter" => KeyCode::Enter,
        "tab" if mods.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
        "tab" => KeyCode::Tab,
        "space" => KeyCode::Char(' '),
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "insert" => KeyCode::Insert,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        _ => {
            let mut chars = rest.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if mods.contains(KeyModifiers::SHIFT) => {
                    KeyCode::Char(c.to_ascii_uppercase())
                }
                (Some(c), None) => KeyCode::Char(c),
                (Some('f'), Some(_)) => match rest[1..].parse() {
                    Ok(n @ 1..=24) => KeyCode::F(n),
                    _ => return Err(bad()),
                },
                _ => return Err(bad()),
            }
        }
    };
    Ok(KeyEvent::new(code, mods).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::Char;

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(Char(c), KeyModifiers::NONE)
    }

    #[test]
    fn gg_is_pending_then_action() {
        let m = Keymap::default();
        assert_eq!(m.lookup(Mode::Normal, &[key('g')]), Lookup::Pending);
        assert_eq!(
            m.lookup(Mode::Normal, &[key('g'), key('g')]),
            Lookup::Action(Action::FileStart)
        );
        assert_eq!(m.lookup(Mode::Normal, &[key('g'), key('q')]), Lookup::None);
    }

    #[test]
    fn modes_differ() {
        let m = Keymap::default();
        assert_eq!(m.lookup(Mode::Normal, &[key('y')]), Lookup::Pending);
        assert_eq!(m.lookup(Mode::Normal, &[key('d')]), Lookup::None);
        assert_eq!(
            m.lookup(Mode::Visual, &[key('d')]),
            Lookup::Action(Action::Delete)
        );
        assert_eq!(
            m.lookup(Mode::Visual, &[key('l')]),
            Lookup::Action(Action::Right)
        );
        assert_eq!(m.lookup(Mode::Insert, &[key('a')]), Lookup::None);
    }

    #[test]
    fn shifted_letters_match_with_or_without_the_modifier() {
        let m = Keymap::default();
        let g = KeyEvent::new(Char('G'), KeyModifiers::SHIFT);
        assert_eq!(
            m.lookup(Mode::Normal, &[g]),
            Lookup::Action(Action::FileEnd)
        );
        assert_eq!(
            m.lookup(Mode::Normal, &[key('G')]),
            Lookup::Action(Action::FileEnd)
        );
        let ctrl = KeyEvent::new(Char('d'), KeyModifiers::CONTROL);
        assert_eq!(
            m.lookup(Mode::Normal, &[ctrl]),
            Lookup::Action(Action::HalfDown)
        );
    }

    #[test]
    fn user_binding_overrides_default() {
        let mut m = Keymap::default();
        m.bind(Mode::Normal, "g", Some(Action::Undo)).unwrap();
        assert_eq!(
            m.lookup(Mode::Normal, &[key('g')]),
            Lookup::Action(Action::Undo)
        );
        m.bind(Mode::Normal, "x", None).unwrap();
        assert_eq!(m.lookup(Mode::Normal, &[key('x')]), Lookup::None);
    }

    #[test]
    fn bad_key_string_is_error() {
        let mut m = Keymap::default();
        for bad in ["ctrl-", "", "hyper-x", "foo", "ctrl-foo"] {
            assert!(
                m.bind(Mode::Normal, bad, Some(Action::Undo)).is_err(),
                "{bad}"
            );
        }
        for good in [
            "-",
            "ctrl--",
            "alt-x",
            "f12",
            "space w",
            "shift-tab",
            "ctrl-pagedown",
        ] {
            assert!(
                m.bind(Mode::Normal, good, Some(Action::Undo)).is_ok(),
                "{good}"
            );
        }
    }

    #[test]
    fn keys_for_shows_the_binding() {
        let m = Keymap::default();
        assert_eq!(m.keys_for(Action::Undo).as_deref(), Some("u"));
        assert_eq!(m.keys_for(Action::FileStart).as_deref(), Some("g g"));
        assert_eq!(m.keys_for(Action::ForceQuit), None);
    }

    #[test]
    fn every_action_but_force_quit_has_a_key() {
        let m = Keymap::default();
        for a in Action::all().iter().filter(|a| **a != Action::ForceQuit) {
            assert!(m.keys_for(*a).is_some(), "{}", a.name());
        }
    }
}
