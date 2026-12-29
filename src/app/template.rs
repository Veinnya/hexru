//! The structure template in use: choosing, running and reloading it, and the
//! list of its fields.

use super::minimap::is_due;
use super::{App, Mode, summary};
use crate::config::Config;
use crate::template::{Fields, Library, Run, Template, start};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::TryRecvError;
use std::time::Instant;

pub(super) struct Templates {
    /// The user's folder.
    folder: Option<PathBuf>,
    library: Library,
    choice: Choice,
    current: Option<Current>,
    fields: Option<Fields>,
    /// The document revision the fields are being read for.
    key: Option<u64>,
    run: Option<Run>,
    started: Option<Instant>,
    said: Said,
    list: FieldList,
}

/// What the field list shows.
#[derive(Default)]
struct FieldList {
    /// Indexes into the items, as listed.
    rows: Vec<u32>,
    /// The paths of the unfolded groups.
    unfolded: HashSet<String>,
}

impl FieldList {
    /// Lists the tree as far as it is unfolded or, with a filter, every item
    /// whose path or value contains it, ignoring case.
    fn fill(&mut self, fields: Option<&Fields>, filter: &str) {
        self.rows.clear();
        let Some(fields) = fields else {
            return;
        };
        let filter = filter.to_ascii_lowercase();
        let mut lower = String::new();
        let mut contains = |text: &str| {
            lower.clear();
            lower.push_str(text);
            lower.make_ascii_lowercase();
            lower.contains(&filter)
        };
        // Items deeper than this are inside a folded group.
        let mut folded = u8::MAX;
        fields.for_each_path(|i, item, path| {
            if !filter.is_empty() {
                if contains(path) || contains(&item.value) {
                    self.rows.push(i);
                }
            } else if item.depth <= folded {
                self.rows.push(i);
                let closed = item.group && !self.unfolded.contains(path);
                folded = if closed { item.depth } else { u8::MAX };
            }
        });
    }
}

/// How the template in use came to be.
enum Choice {
    /// By content, as far as `auto_template` allows.
    Unasked,
    /// By content, asked for with `:template auto`.
    Auto,
    /// The name, kept while its file is gone.
    ByHand(String),
    Off,
}

struct Current {
    name: String,
    template: Arc<Template>,
}

/// What has been reported for the template in use.
#[derive(Default)]
struct Said {
    problem: bool,
    unreadable: bool,
}

impl Templates {
    /// The built-in templates and those in `folder`, and what is wrong there.
    pub(super) fn new(folder: Option<PathBuf>) -> (Templates, Vec<String>) {
        let (library, problems) = Library::load(folder.as_deref(), &Library::builtin());
        let templates = Templates {
            folder,
            library,
            choice: Choice::Unasked,
            current: None,
            fields: None,
            key: None,
            run: None,
            started: None,
            said: Said::default(),
            list: FieldList::default(),
        };
        (templates, problems)
    }

    fn named(&self, name: &str) -> Option<Current> {
        let template = self.library.get(name)?;
        Some(Current {
            name: name.into(),
            template,
        })
    }
}

impl App {
    pub fn template_name(&self) -> Option<&str> {
        self.templates.current.as_ref().map(|c| c.name.as_str())
    }

    /// What the template found, possibly before the latest edits.
    pub fn fields(&self) -> Option<&Fields> {
        self.templates.fields.as_ref()
    }

    pub fn field_at_cursor(&self) -> Option<u32> {
        self.fields()?.at(self.cursor)
    }

    /// Applies what changed on disk, so that neither hides what is wrong with
    /// the other.
    pub fn apply_changes(&mut self, templates: bool, config: Option<(Config, Vec<String>)>) {
        let mistakes = if templates {
            self.reload_templates()
        } else {
            Vec::new()
        };
        if let Some((config, problems)) = config {
            self.apply_config(config, problems);
            self.report_config_problems(mistakes);
        }
    }

    /// Reads the user's folder again and applies what changed. Returns what is
    /// wrong with it.
    pub fn reload_templates(&mut self) -> Vec<String> {
        let mut problems = self.load_templates();
        let by_content = match self.templates.choice {
            Choice::Unasked => self.config.auto_template,
            Choice::Auto => true,
            Choice::ByHand(_) | Choice::Off => false,
        };
        let next = if by_content {
            self.matching_template()
        } else {
            self.template_of_same_name()
        };
        problems.extend(self.follow_templates(next));
        match summary(&problems) {
            None => self.info("Templates reloaded"),
            Some(text) => self.error(text),
        }
        problems
    }

    pub(super) fn match_on_opening(&mut self) {
        if self.config.auto_template {
            let found = self.matching_template();
            self.use_template(found);
        }
    }

    pub(super) fn template_command(&mut self, name: &str) {
        let mut problems = self.load_templates();
        match name {
            "off" => {
                self.templates.choice = Choice::Off;
                self.use_template(None);
            }
            "auto" => {
                self.templates.choice = Choice::Auto;
                let found = self.matching_template();
                if found.is_none() {
                    self.error("No template fits this file");
                }
                self.use_template(found);
            }
            _ => match self.templates.named(name) {
                Some(chosen) => {
                    self.templates.choice = Choice::ByHand(name.into());
                    self.use_template(Some(chosen));
                }
                None => {
                    let same = self.template_of_same_name();
                    problems.extend(self.follow_templates(same));
                    let names = self.templates.library.names().join(", ");
                    self.error(format!("Templates: {names}"));
                }
            },
        }
        self.report_config_problems(problems);
    }

    /// Returns what is wrong with the folder.
    fn load_templates(&mut self) -> Vec<String> {
        let t = &mut self.templates;
        let (library, problems) = Library::load(t.folder.as_deref(), &t.library);
        t.library = library;
        problems
    }

    /// The one chosen by hand, or else the one in use, as the library has it.
    fn template_of_same_name(&self) -> Option<Current> {
        let name = match &self.templates.choice {
            Choice::ByHand(name) => name,
            _ => self.template_name()?,
        };
        self.templates.named(name)
    }

    /// Puts `next` in place of the template in use, if it differs. Returns why
    /// if that leaves none.
    fn follow_templates(&mut self, next: Option<Current>) -> Option<String> {
        let unchanged = match (&self.templates.current, &next) {
            (Some(a), Some(b)) => a.name == b.name && a.template == b.template,
            (a, b) => a.is_none() && b.is_none(),
        };
        if unchanged {
            return None;
        }
        let lost = self.template_name().filter(|_| next.is_none());
        let why = lost.map(|name| {
            let why = match self.templates.library.get(name) {
                Some(_) => "no longer fits this file",
                None => "the template is gone",
            };
            format!("{name}: {why}")
        });
        self.use_template(next);
        why
    }

    fn matching_template(&self) -> Option<Current> {
        let (name, template) = self.templates.library.matching(&self.doc.snapshot())?;
        Some(Current {
            name: name.into(),
            template,
        })
    }

    /// Fields of another template, or of none, are dropped at once.
    fn use_template(&mut self, next: Option<Current>) {
        let same = next.as_ref().map(|c| c.name.as_str()) == self.template_name();
        let t = &mut self.templates;
        if !same {
            t.fields = None;
            t.list.unfolded.clear();
        }
        t.current = next;
        (t.run, t.key) = (None, None);
        t.said = Said::default();
        if self.mode == Mode::Fields {
            if self.templates.current.is_none() {
                self.close_overlay();
            } else {
                self.list_fields();
                self.move_in_list(0);
            }
        }
    }

    /// Cancels an unfinished run, to be started again later.
    pub(super) fn stop_template(&mut self) {
        if self.templates.run.take().is_some() {
            self.templates.key = None;
        }
    }

    fn fields_outdated(&self) -> bool {
        let t = &self.templates;
        t.current.is_some() && t.key != Some(self.doc.revision())
    }

    pub fn template_busy(&self) -> bool {
        self.templates.run.is_some() || self.fields_outdated()
    }

    /// Takes in a finished run and starts another if the fields are out of
    /// date. Returns whether the screen changed.
    pub(super) fn tick_template(&mut self) -> bool {
        let changed = self.collect_fields();
        if self.fields_outdated() && is_due(self.templates.started) {
            self.start_template();
        }
        changed
    }

    fn start_template(&mut self) {
        let t = &mut self.templates;
        // Cancels the outdated run first.
        t.run = None;
        let Some(current) = &t.current else {
            return;
        };
        t.run = Some(start(current.template.clone(), self.doc.snapshot()));
        t.key = Some(self.doc.revision());
        t.started = Some(Instant::now());
    }

    fn collect_fields(&mut self) -> bool {
        let Some(run) = &self.templates.run else {
            return false;
        };
        let result = match run.events.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("the run stopped unexpectedly".into()),
        };
        self.templates.run = None;
        // What is wrong with an older document may be right by now.
        let current = !self.fields_outdated();
        match result {
            Ok(fields) => {
                if current {
                    self.report_problem(fields.problem());
                }
                self.replace_fields(Some(fields));
            }
            Err(e) => {
                self.replace_fields(None);
                if current {
                    self.report_unreadable(&e);
                }
            }
        }
        true
    }

    /// Puts new fields in place. An open list keeps its choice on the same
    /// path, or else near the same row.
    fn replace_fields(&mut self, new: Option<Fields>) {
        let old = std::mem::replace(&mut self.templates.fields, new);
        if self.mode != Mode::Fields {
            return;
        }
        let Some(old) = old else {
            self.list_fields();
            return self.choose_field_at_cursor();
        };
        // The item chosen, and how many rows above it share its path.
        let rows = &self.templates.list.rows;
        let chosen = rows.get(self.list_index).map(|&item| {
            let above = rows[..self.list_index].iter();
            let twins = above.filter(|&&row| old.same_path(row, &old, item));
            (item, twins.count())
        });
        self.list_fields();
        if let (Some((item, twins)), Some(new)) = (chosen, &self.templates.fields) {
            let rows = self.templates.list.rows.iter().enumerate();
            let same = rows.filter(|&(_, &row)| new.same_path(row, &old, item));
            if let Some((row, _)) = same.take(twins + 1).last() {
                self.list_index = row;
            }
        }
        self.move_in_list(0);
    }

    /// Indexes into `Fields::items`, as the field list shows them.
    pub fn field_rows(&self) -> &[u32] {
        &self.templates.list.rows
    }

    /// Whether the list shows what is in this group.
    pub fn is_unfolded(&self, field: u32) -> bool {
        let path = self.fields().map(|f| f.path(field));
        path.is_some_and(|p| self.templates.list.unfolded.contains(&p))
    }

    pub(super) fn open_fields(&mut self) {
        if self.templates.current.is_none() {
            return self.error("No template; use :template NAME");
        }
        self.open_overlay(Mode::Fields);
        self.list_fields();
        self.choose_field_at_cursor();
    }

    /// Builds the rows again, after the fields, filter or folding changed.
    pub(super) fn list_fields(&mut self) {
        let t = &mut self.templates;
        t.list.fill(t.fields.as_ref(), self.input.text());
    }

    /// Unfolds the groups around the field under the cursor and chooses it, or
    /// the first row.
    fn choose_field_at_cursor(&mut self) {
        let at = self.field_at_cursor();
        if let (Some(at), Some(fields)) = (at, &self.templates.fields) {
            let items = fields.items();
            let parent = |i: u32| items.get(i as usize).and_then(|f| f.parent);
            let around = std::iter::successors(parent(at), |&i| parent(i));
            let paths = around.map(|i| fields.path(i));
            self.templates.list.unfolded.extend(paths);
            self.list_fields();
        }
        let rows = &self.templates.list.rows;
        let row = at.and_then(|at| rows.binary_search(&at).ok());
        self.list_index = row.unwrap_or(0);
    }

    /// Folds or unfolds the chosen group. A filtered list is flat.
    pub(super) fn toggle_fold(&mut self) {
        if !self.input().is_empty() {
            return;
        }
        let Some(&item) = self.templates.list.rows.get(self.list_index) else {
            return;
        };
        let Some(fields) = &self.templates.fields else {
            return;
        };
        if !fields.items().get(item as usize).is_some_and(|f| f.group) {
            return;
        }
        let path = fields.path(item);
        let unfolded = &mut self.templates.list.unfolded;
        if !unfolded.remove(&path) {
            unfolded.insert(path);
        }
        self.list_fields();
        let row = self.templates.list.rows.binary_search(&item);
        self.list_index = row.unwrap_or(0);
    }

    /// Where the chosen row of the field list starts, if that is open. Never
    /// past the last byte, as the fields may be older than the document.
    pub(super) fn chosen_field(&self) -> Option<u64> {
        if self.mode != Mode::Fields {
            return None;
        }
        let item = *self.field_rows().get(self.list_index)?;
        let start = self.fields()?.items().get(item as usize)?.start;
        Some(start.min(self.doc.len().saturating_sub(1)))
    }

    fn report_problem(&mut self, problem: Option<&str>) {
        let (Some(problem), Some(name)) = (problem, self.template_name()) else {
            return;
        };
        let text = format!("{name} {problem}");
        if !self.templates.said.problem {
            self.templates.said.problem = self.report_read_error(text);
        }
    }

    fn report_unreadable(&mut self, error: &str) {
        let Some(name) = self.template_name() else {
            return;
        };
        let text = format!("{name}: cannot read the file: {error}");
        if !self.templates.said.unreadable {
            self.templates.said.unreadable = self.report_read_error(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::OpenOptions;
    use std::time::Duration;

    /// A PNG whose only chunk claims more bytes than there are.
    const DAMAGED: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\xc8IDAT\x01\x02";

    fn open() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.png");
        std::fs::write(&path, DAMAGED).unwrap();
        let app = App::open(&path, Config::default(), OpenOptions::default()).unwrap();
        (dir, app)
    }

    /// Takes in the running run without starting another.
    fn finish(app: &mut App) {
        let began = Instant::now();
        while !app.collect_fields() {
            assert!(began.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn saving_stops_the_run() {
        let (dir, mut app) = open();
        app.tick_template();
        assert!(app.templates.run.is_some());
        // Saving by renaming leaves the revision alone.
        let revision = app.doc.revision();
        app.run_command(&format!("w {}", dir.path().join("g.png").display()));
        assert_eq!(app.doc.revision(), revision);
        assert!(app.templates.run.is_none() && app.fields_outdated());
    }

    #[test]
    fn runs_start_apart_whatever_outdates_them() {
        for change in ["edit", "template zip"] {
            let (_dir, mut app) = open();
            app.tick_template();
            let first = app.templates.started;
            match change {
                "edit" => app.doc.overwrite(0, b"x"),
                command => app.run_command(command),
            }
            app.tick_template();
            assert_eq!(app.templates.started, first, "{change}");
            assert!(app.fields_outdated(), "{change}");
            std::thread::sleep(Duration::from_millis(250));
            app.tick_template();
            assert_ne!(app.templates.started, first, "{change}");
            assert!(!app.fields_outdated(), "{change}");
        }
    }

    #[test]
    fn an_outdated_run_reports_nothing() {
        let (_dir, mut app) = open();
        app.tick_template();
        app.doc.overwrite(0, b"x");
        finish(&mut app);
        assert!(app.fields().is_some_and(|f| f.problem().is_some()));
        assert_eq!(app.message(), None);
        assert!(!app.templates.said.problem);
    }

    #[test]
    fn an_outdated_run_says_nothing_of_an_unreadable_file() {
        let (dir, mut app) = open();
        let file = std::fs::File::options()
            .write(true)
            .open(dir.path().join("f.png"));
        file.unwrap().set_len(0).unwrap();
        app.tick_template();
        app.doc.overwrite(0, b"x");
        finish(&mut app);
        assert!(app.fields().is_none());
        assert_eq!(app.message(), None);
        assert!(!app.templates.said.unreadable);
    }
}
