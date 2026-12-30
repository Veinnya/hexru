//! Asking the terminal whether its background is dark or light.

use crate::config::theme::Background;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Duration;
use terminal_colorsaurus::{Error, QueryOptions, background_color};

/// Terminals that do not know the question say so at once; only a slow
/// connection takes this long.
const PATIENCE: Duration = Duration::from_millis(500);

/// Drops a reply that came too late. It reads as keys, which would change the
/// file: Alt-], the colour, and Ctrl-G or Alt-\.
#[derive(Debug, Default)]
pub enum LateReply {
    #[default]
    NotDue,
    Expected,
    Arriving,
}

/// Asks the terminal for its background, waiting half a second at most. Dark
/// if it does not say.
pub fn ask() -> (Background, LateReply) {
    let mut options = QueryOptions::default();
    options.timeout = PATIENCE;
    match background_color(options) {
        Ok(color) if color.perceived_lightness() > 0.5 => (Background::Light, LateReply::NotDue),
        Err(Error::Timeout(_)) => (Background::Dark, LateReply::Expected),
        _ => (Background::Dark, LateReply::NotDue),
    }
}

/// Like `ask`, for a program that does not handle signals. One that arrives in
/// the meantime takes effect once the terminal is back to normal.
pub fn ask_undisturbed() -> std::io::Result<Background> {
    #[cfg(unix)]
    {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
        use signal_hook::{flag, low_level};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let done = Arc::new(AtomicBool::new(false));
        let arrived = Arc::new(AtomicUsize::new(0));
        for signal in [SIGHUP, SIGINT, SIGQUIT, SIGTERM] {
            flag::register_conditional_default(signal, done.clone())?;
            flag::register_usize(signal, arrived.clone(), signal as usize)?;
        }
        let (background, _) = ask();
        // From here on they end the program at once again.
        done.store(true, Ordering::SeqCst);
        match arrived.load(Ordering::SeqCst) {
            0 => {}
            signal => low_level::emulate_default_handler(signal as i32)?,
        }
        Ok(background)
    }
    #[cfg(not(unix))]
    Ok(ask().0)
}

impl LateReply {
    /// Whether this key is part of the late reply, and not one to act on.
    pub fn swallows(&mut self, key: &KeyEvent) -> bool {
        let KeyCode::Char(c) = key.code else {
            // No reply has such a key, so what began was none.
            if matches!(self, LateReply::Arriving) {
                *self = LateReply::NotDue;
            }
            return false;
        };
        let alt = key.modifiers == KeyModifiers::ALT;
        let (next, swallow) = match self {
            LateReply::NotDue => return false,
            LateReply::Expected if alt && c == ']' => (LateReply::Arriving, true),
            LateReply::Expected => return false,
            LateReply::Arriving if key.modifiers == KeyModifiers::CONTROL && c == 'g' => {
                (LateReply::NotDue, true)
            }
            LateReply::Arriving if alt && c == '\\' => (LateReply::NotDue, true),
            LateReply::Arriving if c.is_ascii_hexdigit() || "rgb:;/".contains(c) => return true,
            LateReply::Arriving => (LateReply::NotDue, false),
        };
        *self = next;
        swallow
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};

    fn late() -> LateReply {
        LateReply::Expected
    }
    fn key(c: char, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), modifiers)
    }
    fn swallowed(reply: &mut LateReply, text: &str) -> usize {
        text.chars()
            .filter(|&c| reply.swallows(&key(c, KeyModifiers::NONE)))
            .count()
    }
    const REPLY: &str = "11;rgb:1e1e/FFFF/0a9c";

    #[test]
    fn a_late_reply_is_swallowed_once() {
        for (end, modifiers) in [('g', KeyModifiers::CONTROL), ('\\', KeyModifiers::ALT)] {
            let mut reply = late();
            assert_eq!(swallowed(&mut reply, "r1:g"), 0);
            assert!(reply.swallows(&key(']', KeyModifiers::ALT)));
            assert_eq!(swallowed(&mut reply, REPLY), REPLY.len());
            assert!(reply.swallows(&key(end, modifiers)));

            assert_eq!(swallowed(&mut reply, REPLY), 0);
            assert!(!reply.swallows(&key(']', KeyModifiers::ALT)));
            assert!(!reply.swallows(&key(end, modifiers)));
        }
    }

    #[test]
    fn a_key_that_fits_no_reply_ends_the_swallowing() {
        let mut reply = late();
        assert!(reply.swallows(&key(']', KeyModifiers::ALT)));
        assert_eq!(swallowed(&mut reply, "11"), 2);
        assert!(!reply.swallows(&KeyCode::Esc.into()));
        assert_eq!(swallowed(&mut reply, "11"), 0);
    }

    #[test]
    fn nothing_is_swallowed_when_no_reply_is_due() {
        let mut reply = LateReply::default();
        assert!(!reply.swallows(&key(']', KeyModifiers::ALT)));
        assert_eq!(swallowed(&mut reply, REPLY), 0);
    }
}
