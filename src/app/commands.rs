//! The command line, saving and quitting.

use super::{App, Confirm, Confirmed, Mode};
use crate::document::save::{self, FileStamp, SaveMethod};
use crate::expr::{self, ExprCtx};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Files this large take long enough to save that the user should be told.
const SLOW_SAVE: u64 = 64 << 20;

impl App {
    pub(super) fn run_command(&mut self, line: &str) {
        let line = line.trim();
        let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        match (name, rest) {
            ("", _) => {}
            ("w", "") => self.request_save(None, false),
            ("w!", "") => self.request_save_in_place(),
            ("w", path) => self.request_save(Some(expand_home(path)), false),
            ("wq", "") => self.request_save(None, true),
            ("q", "") => self.request_quit(),
            ("q!", "") => self.quit = true,
            ("mark", name) => self.set_bookmark(name),
            ("diff", path) => self.diff_command(path),
            ("shift", amount) => self.shift_command(amount),
            ("theme", name) => {
                if !self.config.set_theme(name) {
                    let text = format!("Themes: {}", self.config.theme_list());
                    self.error(text);
                }
            }
            ("template", name) => self.template_command(name),
            ("set", rest) => {
                let (key, value) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                match self.config.set(key, value.trim()) {
                    Ok(()) => self.scroll_to_cursor(),
                    Err(e) => self.error(format!("{key}: {e}")),
                }
            }
            _ => {
                if let Ok(action) = line.parse() {
                    return self.dispatch(action);
                }
                let ctx = ExprCtx {
                    cursor: self.cursor,
                    len: self.extent(),
                };
                match expr::eval(line, &ctx) {
                    Ok(offset) => self.move_to(offset),
                    Err(e) => self.error(e),
                }
            }
        }
    }

    pub(super) fn request_quit(&mut self) {
        if self.doc.is_modified() {
            self.ask("Quit without saving your changes?".into(), Confirmed::Quit);
        } else {
            self.quit = true;
        }
    }

    fn ask(&mut self, prompt: String, then: Confirmed) {
        self.open_overlay(Mode::Confirm);
        self.confirm = Some(Confirm { prompt, then });
    }

    pub(super) fn answer(&mut self, yes: bool) {
        let confirm = self.confirm.take();
        self.close_overlay();
        match confirm {
            Some(c) if yes => match c.then {
                Confirmed::Quit => self.quit = true,
                Confirmed::Save {
                    path,
                    method,
                    then_quit,
                } => self.save(&path, &method, then_quit),
            },
            _ => self.info("Cancelled"),
        }
    }

    /// Saves, first asking about anything the user may not expect.
    pub(super) fn request_save(&mut self, to: Option<PathBuf>, then_quit: bool) {
        self.prepare_save(to, then_quit, false);
    }

    /// Writes only the changes into the file, without needing room for a copy.
    fn request_save_in_place(&mut self) {
        self.prepare_save(None, false, true);
    }

    fn prepare_save(&mut self, to: Option<PathBuf>, then_quit: bool, in_place: bool) {
        let path = to.unwrap_or_else(|| self.path.clone());
        let on_disk = FileStamp::of(&path).ok();
        let mut warnings = Vec::new();
        if is_same_file(&path, &self.path) {
            if self.readonly {
                return self.error("The file is open read-only; use :w with another name");
            }
            if on_disk != self.stamp {
                let mut text = "The file changed on disk since it was opened.".to_string();
                if self.doc.refresh_from(&path) {
                    self.scan = None;
                    text += " Bytes you did not edit will come from the new version, \
                             up to the old length.";
                }
                warnings.push(text);
            } else if !self.doc.is_modified() {
                self.quit |= then_quit;
                return self.info("No changes to save");
            }
        } else if on_disk.is_some() {
            warnings.push(format!("{} already exists.", path.display()));
        }
        let method = match save::plan_save(&path) {
            Ok(SaveMethod::Rename) if in_place && on_disk.is_some() => SaveMethod::InPlace {
                reason: "you asked for that".into(),
            },
            Ok(method) => method,
            Err(e) => return self.error(format!("Cannot save: {e}")),
        };
        if let SaveMethod::InPlace { reason } = &method {
            warnings.push(format!(
                "It must be written in place because {reason}, which clears undo history."
            ));
        }
        if warnings.is_empty() {
            return self.save(&path, &method, then_quit);
        }
        let then = Confirmed::Save {
            path,
            method,
            then_quit,
        };
        self.ask(format!("{} Save anyway?", warnings.join(" ")), then);
    }

    /// Saves now, or after the next draw if it will take a while, so that the
    /// screen can say so first.
    fn save(&mut self, path: &Path, method: &SaveMethod, then_quit: bool) {
        if self.doc.len() < SLOW_SAVE {
            return self.save_now(path, method, then_quit);
        }
        self.queued_save = Some((path.to_path_buf(), method.clone(), then_quit));
        self.info("Saving…");
    }

    /// Runs a save announced earlier. Returns whether there was one.
    pub fn run_queued_save(&mut self) -> bool {
        let Some((path, method, then_quit)) = self.queued_save.take() else {
            return false;
        };
        self.save_now(&path, &method, then_quit);
        true
    }

    fn save_now(&mut self, path: &Path, method: &SaveMethod, then_quit: bool) {
        self.scan = None;
        self.stop_strings();
        self.stop_minimap();
        self.stop_template();
        let result = save::save(&mut self.doc, path, method);
        self.clamp_cursor();
        match result {
            Ok(stamp) => {
                let moved = !is_same_file(path, &self.path);
                if moved {
                    self.readonly = false;
                }
                self.stamp = Some(stamp);
                self.path = path.to_path_buf();
                self.quit |= then_quit;
                self.info(format!("Saved {}", path.display()));
                if moved {
                    self.remember_bookmarks();
                } else {
                    self.sync_bookmarks();
                }
                if let Some(why) = self.reload_other(path) {
                    let saved = path.display();
                    self.error(format!("Saved {saved}; comparison ended: {why}"));
                }
            }
            Err(e) => {
                let hint = match e.kind() {
                    ErrorKind::StorageFull => "; :w! needs no extra space",
                    _ => "",
                };
                let mut text = format!("Save failed, your edits are kept: {e}{hint}");
                // The file may be half-written.
                if let Some(why) = self.reload_other(path) {
                    text += &format!("; comparison ended: {why}");
                }
                self.error(text);
            }
        }
        // A large save runs after the next draw, so the list may be open.
        if self.mode == Mode::Strings {
            self.list_index = 0;
            self.refresh_strings();
        }
    }
}

pub(super) fn is_same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

pub(super) fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), directories::BaseDirs::new()) {
        (Some(rest), Some(dirs)) => dirs.home_dir().join(rest),
        _ => path.into(),
    }
}
