//! System clipboard access.

use std::io::Write;

pub trait Clipboard {
    fn set(&mut self, s: String) -> Result<(), String>;
    fn get(&mut self) -> Result<String, String>;
}

/// The desktop clipboard. Without one, as over SSH, copying asks the terminal
/// to do it and pasting returns the last copy made here.
#[derive(Default)]
pub struct SystemClipboard {
    desktop: Option<arboard::Clipboard>,
    last: String,
}

impl SystemClipboard {
    fn desktop(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.desktop.is_none() {
            self.desktop = arboard::Clipboard::new().ok();
        }
        self.desktop.as_mut()
    }
}

impl Clipboard for SystemClipboard {
    fn set(&mut self, s: String) -> Result<(), String> {
        self.last.clone_from(&s);
        if let Some(desktop) = self.desktop()
            && desktop.set_text(s.as_str()).is_ok()
        {
            return Ok(());
        }
        let mut out = std::io::stdout();
        write!(out, "\x1b]52;c;{}\x07", base64(s.as_bytes()))
            .and_then(|()| out.flush())
            .map_err(|e| format!("cannot copy: {e}"))
    }

    fn get(&mut self) -> Result<String, String> {
        if let Some(desktop) = self.desktop() {
            return desktop
                .get_text()
                .map_err(|_| "the clipboard has no text".into());
        }
        if self.last.is_empty() {
            return Err("no clipboard here; use your terminal's paste shortcut".into());
        }
        Ok(self.last.clone())
    }
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut word = [0; 3];
        word[..chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes([0, word[0], word[1], word[2]]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(DIGITS[(bits >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_rfc_4648() {
        for (plain, want) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(super::base64(plain.as_bytes()), want);
        }
    }
}
