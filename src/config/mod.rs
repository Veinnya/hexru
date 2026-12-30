//! User configuration.

pub mod keymap;
pub mod theme;
pub mod watch;

use crate::app::action::Mode;
use crate::inspect::Endian;
use keymap::Keymap;
use std::io::ErrorKind;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use theme::{AUTO, Background, Lines, Problem, Theme};
use toml::Spanned;
use toml::de::{DeTable, DeValue};

const MAX_COLUMNS: u16 = 256;
const MAX_AUTO_COLUMNS: u16 = 256;
const MAX_INHERITANCE: usize = 8;

#[derive(Debug, Clone)]
pub struct Config {
    pub theme: Theme,
    /// The theme's own name, also when it was chosen automatically.
    pub theme_name: String,
    /// Whether the theme follows the background.
    pub auto_theme: bool,
    pub background: Background,
    /// Built-in themes followed by the user's.
    pub themes: Vec<(String, Theme)>,
    pub keymap: Keymap,
    pub layout: Layout,
    pub endian: Endian,
    /// The fewest characters the strings list shows.
    pub min_string: u8,
    /// Whether a file gets the template that fits its first bytes.
    pub auto_template: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Columns {
    Auto,
    Fixed(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetBase {
    Hex,
    Decimal,
}

impl Columns {
    /// The most bytes per row that fit: the fixed number or fewer, or a
    /// multiple of 8 if there is room for that.
    pub fn fit(self, fits: impl Fn(u16) -> bool) -> u16 {
        let fits = |n: &u16| fits(*n);
        if let Columns::Fixed(n) = self {
            // Hidden bytes could still be edited, so show fewer per row instead.
            return (1..=n).rev().find(fits).unwrap_or(1);
        }
        let mut eights = (8..=MAX_AUTO_COLUMNS).step_by(8).rev();
        eights
            .find(fits)
            .or_else(|| (1..8).rev().find(fits))
            .unwrap_or(1)
    }
}

impl OffsetBase {
    /// How many digits the offsets take in a file of `len` bytes.
    pub fn digits(self, len: u64) -> u16 {
        match self {
            OffsetBase::Hex if len > 1 << 32 => 16,
            OffsetBase::Hex => 8,
            OffsetBase::Decimal => (len.checked_ilog10().unwrap_or(0) as u16 + 1).max(8),
        }
    }

    pub fn label(self, offset: u64, digits: u16) -> String {
        let width = usize::from(digits);
        match self {
            OffsetBase::Hex => format!("{offset:0width$x}"),
            OffsetBase::Decimal => format!("{offset:0width$}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub columns: Columns,
    pub group: u8,
    pub uppercase: bool,
    pub inspector: bool,
    pub minimap: bool,
    pub offsets: OffsetBase,
    pub scrolloff: u16,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            columns: Columns::Auto,
            group: 8,
            uppercase: false,
            inspector: true,
            minimap: true,
            offsets: OffsetBase::Hex,
            scrolloff: 3,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        let names = theme::builtin_names().iter();
        let themes: Vec<_> = names
            .filter_map(|n| Some((n.to_string(), theme::builtin(n)?)))
            .collect();
        let (theme_name, theme) = themes[0].clone();
        Self {
            theme,
            theme_name,
            auto_theme: true,
            background: Background::default(),
            themes,
            keymap: Keymap::default(),
            layout: Layout::default(),
            endian: Endian::default(),
            min_string: 4,
            auto_template: true,
        }
    }
}

impl Layout {
    /// Changes one setting; shared by the config file and `:set`.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        fn parse<T: FromStr>(value: &str, want: &str) -> Result<T, String> {
            value.parse().map_err(|_| format!("expected {want}"))
        }
        match key {
            "columns" if value == "auto" => self.columns = Columns::Auto,
            "columns" => {
                let want = "\"auto\" or a number from 1 to 256";
                let n = parse(value, want)?;
                if !(1..=MAX_COLUMNS).contains(&n) {
                    return Err(format!("expected {want}"));
                }
                self.columns = Columns::Fixed(n);
            }
            "group" => self.group = parse(value, "a number from 0 to 255")?,
            "uppercase" => self.uppercase = parse(value, "true or false")?,
            "inspector" => self.inspector = parse(value, "true or false")?,
            "minimap" => self.minimap = parse(value, "true or false")?,
            "offsets" => {
                self.offsets = match value {
                    "hex" => OffsetBase::Hex,
                    "decimal" => OffsetBase::Decimal,
                    _ => return Err("expected \"hex\" or \"decimal\"".into()),
                }
            }
            "scrolloff" => self.scrolloff = parse(value, "a number")?,
            _ => return Err("unknown setting".into()),
        }
        Ok(())
    }
}

impl Config {
    /// Changes one setting by name; shared by the config file and `:set`.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "min_string" => match value.parse() {
                Ok(n @ 2..=u8::MAX) => self.min_string = n,
                _ => return Err("expected a number from 2 to 255".into()),
            },
            "auto_template" => match value.parse() {
                Ok(on) => self.auto_template = on,
                Err(_) => return Err("expected true or false".into()),
            },
            _ => return self.layout.set(key, value),
        }
        Ok(())
    }

    /// The defaults, for a terminal with this background.
    fn on(background: Background) -> Config {
        let mut config = Config::default();
        config.set_background(background);
        config
    }

    /// Says what the terminal's background is, which the automatic theme suits.
    pub fn set_background(&mut self, background: Background) {
        self.background = background;
        if self.auto_theme {
            self.set_theme(AUTO);
        }
    }

    /// The names `set_theme` takes, for messages.
    pub fn theme_list(&self) -> String {
        let names = self.themes.iter().map(|(name, _)| name.as_str());
        let names: Vec<_> = std::iter::once(AUTO).chain(names).collect();
        names.join(", ")
    }

    /// Switches to a theme by name; false if there is none.
    pub fn set_theme(&mut self, name: &str) -> bool {
        let auto = name == AUTO;
        let name = if auto { self.background.theme() } else { name };
        let Some((name, theme)) = self.themes.iter().find(|(n, _)| n == name) else {
            return false;
        };
        (self.theme_name, self.theme) = (name.clone(), *theme);
        self.auto_theme = auto;
        true
    }
}

pub fn default_path() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    Some(dirs.config_dir().join("hexru").join("config.toml"))
}

/// The commented reference configuration.
pub fn default_toml() -> &'static str {
    include_str!("default.toml")
}

/// Loads a config, returning readable problems for whatever was wrong.
pub fn load(path: &Path) -> (Config, Vec<String>) {
    load_or(path, Config::default())
}

/// Like `load`, but returns `fallback` if the file cannot be parsed at all.
/// The background is always the fallback's.
pub fn load_or(path: &Path, fallback: Config) -> (Config, Vec<String>) {
    let defaults = Config::on(fallback.background);
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return (defaults, Vec::new()),
        Err(e) => return (fallback, vec![format!("config: {e}")]),
    };
    let lines = Lines::new(&text);
    let describe = |p: &Problem| format!("config line {}: {}", lines.of(p.span.start), p.text);
    let root = match DeTable::parse(&text) {
        Ok(root) => root,
        Err(e) => {
            let problem = Problem {
                span: e.span().unwrap_or(0..0),
                text: e.message().to_string(),
            };
            return (fallback, vec![describe(&problem)]);
        }
    };
    let mut reader = Reader {
        config: defaults,
        problems: Vec::new(),
    };
    reader.root(root.get_ref());
    let problems = reader.problems.iter().map(describe).collect();
    (reader.config, problems)
}

struct Reader {
    config: Config,
    problems: Vec<Problem>,
}

type Value<'a> = Spanned<DeValue<'a>>;

impl Reader {
    fn problem(&mut self, span: Range<usize>, text: impl Into<String>) {
        let text = text.into();
        self.problems.push(Problem { span, text });
    }

    fn table<'v, 'a>(&mut self, name: &str, value: &'v Value<'a>) -> Option<&'v DeTable<'a>> {
        let table = value.get_ref().as_table();
        if table.is_none() {
            self.problem(value.span(), format!("{name} must be a table"));
        }
        table
    }

    fn root(&mut self, root: &DeTable) {
        // Themes first: `theme` may name one of them.
        for (key, value) in root {
            if key.get_ref() == "themes"
                && let Some(table) = self.table("themes", value)
            {
                self.themes(table);
            }
        }
        // The automatic theme may be one the user has changed.
        self.config.set_background(self.config.background);
        for (key, value) in root {
            let text = value.get_ref().as_str().unwrap_or_default();
            match key.get_ref().as_ref() {
                "themes" => {}
                "theme" => {
                    let name = scalar(value.get_ref());
                    if !self.config.set_theme(&name) {
                        let text = format!("theme: there is no theme `{name}`");
                        self.problem(value.span(), text);
                    }
                }
                "endian" => match text {
                    "little" => self.config.endian = Endian::Little,
                    "big" => self.config.endian = Endian::Big,
                    _ => self.problem(value.span(), "endian: expected \"little\" or \"big\""),
                },
                name @ ("min_string" | "auto_template") => {
                    if let Err(e) = self.config.set(name, &scalar(value.get_ref())) {
                        self.problem(value.span(), format!("{name}: {e}"));
                    }
                }
                "layout" => {
                    if let Some(table) = self.table("layout", value) {
                        self.layout(table);
                    }
                }
                "keys" => {
                    if let Some(table) = self.table("keys", value) {
                        self.keys(table);
                    }
                }
                other => self.problem(key.span(), format!("unknown setting `{other}`")),
            }
        }
    }

    fn layout(&mut self, table: &DeTable) {
        for (key, value) in table {
            let name = key.get_ref().as_ref();
            if let Err(e) = self.config.layout.set(name, &scalar(value.get_ref())) {
                self.problem(value.span(), format!("{name}: {e}"));
            }
        }
    }

    fn keys(&mut self, table: &DeTable) {
        for (key, value) in table {
            let mode = match key.get_ref().as_ref() {
                "normal" => Mode::Normal,
                "visual" => Mode::Visual,
                "insert" => Mode::Insert,
                "replace" => Mode::Replace,
                other => {
                    self.problem(key.span(), format!("keys: there is no `{other}` mode"));
                    continue;
                }
            };
            let Some(bindings) = self.table("keys", value) else {
                continue;
            };
            for (keys, action) in bindings {
                let bound = match action.get_ref().as_str() {
                    Some("none") => Ok(None),
                    Some(name) => name.parse().map(Some),
                    None => Err("an action must be a string".to_string()),
                }
                .and_then(|a| self.config.keymap.bind(mode, keys.get_ref(), a));
                if let Err(e) = bound {
                    self.problem(keys.span(), e);
                }
            }
        }
    }

    fn themes(&mut self, table: &DeTable) {
        for (key, value) in table {
            if self.table("a theme", value).is_none() {
                continue;
            }
            let name = key.get_ref().as_ref();
            if name == AUTO {
                let text = format!("a theme cannot be named `{AUTO}`; that chooses one by itself");
                self.problem(key.span(), text);
                continue;
            }
            if let Some(theme) = self.theme(table, name, value, 0) {
                self.config.themes.retain(|(n, _)| n != name);
                self.config.themes.push((name.to_string(), theme));
            }
        }
        // Inherited themes are parsed once per heir; report mistakes once.
        let mut seen = Vec::new();
        self.problems.retain(|p| {
            let new = !seen.contains(p);
            seen.push(p.clone());
            new
        });
    }

    fn theme(&mut self, all: &DeTable, name: &str, value: &Value, depth: usize) -> Option<Theme> {
        let table = value.get_ref().as_table()?;
        let parent = table.get("inherits");
        let parent_name = match parent {
            Some(p) => p.get_ref().as_str().unwrap_or_default(),
            None => theme::builtin_names()[0],
        };
        // A theme may share its name with the built-in one it extends.
        let user = all.get(parent_name).filter(|_| parent_name != name);
        let base = match user {
            Some(_) if depth >= MAX_INHERITANCE => None,
            Some(user) => self.theme(all, parent_name, user, depth + 1),
            None => theme::builtin(parent_name),
        };
        let Some(base) = base else {
            let span = parent.map_or(value.span(), |p| p.span());
            self.problem(span, format!("cannot inherit from `{parent_name}`"));
            return None;
        };
        Some(Theme::parse(table, &base, &mut self.problems))
    }
}

/// A plain value as `:set` would be given it; empty for anything else.
fn scalar(value: &DeValue) -> String {
    match value {
        DeValue::String(s) => s.to_string(),
        DeValue::Boolean(b) => b.to_string(),
        DeValue::Integer(n) if n.radix() == 10 => n.as_str().replace('_', ""),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::action::{Action, Mode};
    use crate::config::keymap::Lookup;
    use ratatui::crossterm::event::{KeyCode, KeyEvent};
    use ratatui::style::Color;

    fn load_text(text: &str) -> (Config, Vec<String>) {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), text).unwrap();
        load(f.path())
    }
    fn assert_default(c: &Config) {
        let d = Config::default();
        assert_eq!((&c.theme_name, c.theme), (&d.theme_name, d.theme));
        assert_eq!((c.layout, c.endian), (d.layout, d.endian));
        assert_eq!(c.min_string, d.min_string);
        assert_eq!(c.auto_template, d.auto_template);
        assert_eq!(
            c.keymap.keys_for(Action::Undo),
            d.keymap.keys_for(Action::Undo)
        );
    }

    #[test]
    fn missing_file_is_default_without_problems() {
        let (c, problems) = load(Path::new("/nonexistent/hexru.toml"));
        assert!(problems.is_empty());
        assert_default(&c);
        assert_eq!(c.theme_name, "catppuccin");
        let want = Layout {
            columns: Columns::Auto,
            group: 8,
            uppercase: false,
            inspector: true,
            minimap: true,
            offsets: OffsetBase::Hex,
            scrolloff: 3,
        };
        assert_eq!(c.layout, want);
    }

    #[test]
    fn default_toml_equals_defaults() {
        let (c, problems) = load_text(default_toml());
        assert!(problems.is_empty(), "{problems:?}");
        assert_default(&c);
        for key in [
            "theme",
            "endian",
            "min_string",
            "auto_template",
            "columns",
            "group",
            "uppercase",
            "inspector",
            "minimap",
            "offsets",
            "scrolloff",
        ] {
            assert!(default_toml().contains(&format!("\n{key} = ")), "{key}");
        }
    }

    #[test]
    fn bad_binding_keeps_the_rest() {
        let (c, problems) = load_text(
            "endian = \"big\"\n[keys.normal]\n\"z\" = \"explode\"\n\"g u\" = \"undo\"\n[layout]\ncolumns = 16\nuppercase = true\noffsets = \"decimal\"\n",
        );
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("line 3") && problems[0].contains("explode"),
            "{problems:?}"
        );
        assert_eq!(c.endian, Endian::Big);
        assert_eq!(c.layout.columns, Columns::Fixed(16));
        assert!(c.layout.uppercase);
        assert_eq!(c.layout.offsets, OffsetBase::Decimal);
        let keys = ['g', 'u'].map(|k| KeyEvent::from(KeyCode::Char(k)));
        assert_eq!(
            c.keymap.lookup(Mode::Normal, &keys),
            Lookup::Action(Action::Undo)
        );
    }

    #[test]
    fn syntax_error_returns_fallback_and_line() {
        let (c, problems) = load_text("theme = \"nord\"\nendian = = 3\n");
        assert_default(&c);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("line 2"), "{problems:?}");

        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), "endian = = 3").unwrap();
        let last_good = Config {
            endian: Endian::Big,
            ..Config::default()
        };
        assert_eq!(load_or(f.path(), last_good).0.endian, Endian::Big);
    }

    #[test]
    fn user_theme_inherits() {
        let (c, problems) =
            load_text("theme = \"mine\"\n[themes.mine]\ninherits = \"nord\"\nzero = \"red\"\n");
        assert!(problems.is_empty(), "{problems:?}");
        let nord = theme::builtin("nord").unwrap();
        assert_eq!(c.theme.zero.fg, Some(Color::Red));
        assert_eq!(c.theme.text, nord.text);
        assert!(c.themes.iter().any(|(n, _)| n == "mine"));
    }

    #[test]
    fn auto_follows_the_background() {
        let mut c = Config::default();
        assert_eq!(c.theme_name, "catppuccin");
        c.set_background(Background::Light);
        assert_eq!(c.theme_name, "catppuccin-latte");
        assert_eq!(c.theme, theme::builtin("catppuccin-latte").unwrap());

        assert!(c.set_theme("nord"));
        c.set_background(Background::Dark);
        assert_eq!(c.theme_name, "nord");
        assert!(c.set_theme("auto"));
        assert_eq!(c.theme_name, "catppuccin");
        c.set_background(Background::Light);
        assert_eq!(c.theme_name, "catppuccin-latte");

        // A mistyped name changes nothing.
        assert!(!c.set_theme("nope"));
        c.set_background(Background::Dark);
        assert_eq!(c.theme_name, "catppuccin");
    }

    #[test]
    fn a_reload_keeps_the_background() {
        let mut before = Config::default();
        before.set_background(Background::Light);
        let f = tempfile::NamedTempFile::new().unwrap();
        for (text, name) in [
            ("", "catppuccin-latte"),
            ("theme = \"auto\"", "catppuccin-latte"),
            ("theme = = 3", "catppuccin-latte"),
            ("theme = \"nord\"", "nord"),
        ] {
            std::fs::write(f.path(), text).unwrap();
            let (mut c, _) = load_or(f.path(), before.clone());
            assert_eq!(c.theme_name, name, "{text}");
            assert!(c.set_theme("auto"));
            assert_eq!(c.theme_name, "catppuccin-latte", "{text}");
        }
        let (c, _) = load_or(Path::new("/nonexistent/hexru.toml"), before);
        assert_eq!(c.theme_name, "catppuccin-latte");
    }

    #[test]
    fn auto_uses_the_users_version_of_a_theme() {
        let own = "[themes.catppuccin]\ninherits = \"catppuccin\"\nzero = \"red\"\n";
        for text in [own.to_string(), format!("theme = \"auto\"\n{own}")] {
            let (c, problems) = load_text(&text);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(c.theme.zero.fg, Some(Color::Red), "{text}");
        }
    }

    #[test]
    fn auto_is_reserved() {
        let (c, problems) = load_text("[themes.auto]\nzero = \"red\"\n");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("`auto`"), "{problems:?}");
        assert_default(&c);
        assert!(c.themes.iter().all(|(n, _)| n != "auto"));
    }

    #[test]
    fn unknown_themes_are_named() {
        for text in ["theme = \"nope\"", "[themes.mine]\ninherits = \"nope\""] {
            let (c, problems) = load_text(text);
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(problems[0].contains("`nope`"), "{problems:?}");
            assert_default(&c);
        }
    }

    #[test]
    fn min_string_has_limits() {
        for n in [2, 255] {
            let (c, problems) = load_text(&format!("min_string = {n}"));
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(c.min_string, n);
        }
        for bad in ["1", "256", "\"four\""] {
            let (c, problems) = load_text(&format!("min_string = {bad}"));
            assert_eq!(problems.len(), 1, "{bad}: {problems:?}");
            assert!(problems[0].contains("min_string"), "{problems:?}");
            assert_eq!(c.min_string, 4);
        }
    }

    #[test]
    fn auto_template_is_true_or_false() {
        assert!(Config::default().auto_template);
        for on in [true, false] {
            let (c, problems) = load_text(&format!("auto_template = {on}"));
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(c.auto_template, on);
        }
        let (c, problems) = load_text("auto_template = 3");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("auto_template"), "{problems:?}");
        assert!(c.auto_template);
    }

    #[test]
    fn wrong_values_are_problems() {
        for text in [
            "[layout]\ncolumns = 0",
            "[layout]\ncolumns = 100000",
            "[layout]\ncolumns = \"wide\"",
            "[layout]\nbogus = 1",
            "[layout]\nuppercase = 3",
            "layout = 3",
            "theme = \"nope\"",
            "endian = \"middle\"",
            "bogus = 1",
            "[keys.typing]\nx = \"undo\"",
            "[keys.normal]\n\"ctrl-\" = \"undo\"",
            "[themes.a]\ninherits = \"a\"",
            "[themes.a]\ninherits = \"nope\"",
        ] {
            let (c, problems) = load_text(text);
            assert_eq!(problems.len(), 1, "{text}: {problems:?}");
            assert!(problems[0].contains("line "), "{problems:?}");
            assert_eq!(c.layout.columns, Columns::Auto);
        }
    }
}
