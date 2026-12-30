//! Colour themes.

use ratatui::style::{Color, Modifier, Style};
use std::ops::Range;
use toml::de::{DeTable, DeValue};

/// A mistake in a config or theme file, with its byte position.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub span: Range<usize>,
    pub text: String,
}

/// Where the lines of a text begin, to turn a `Problem`'s position into a line.
pub struct Lines(Vec<usize>);

impl Lines {
    pub fn new(text: &str) -> Lines {
        Lines(text.match_indices('\n').map(|(at, _)| at).collect())
    }

    /// The line of a byte position, counting from 1.
    pub fn of(&self, at: usize) -> u32 {
        let before = self.0.partition_point(|&end| end < at);
        u32::try_from(before + 1).unwrap_or(u32::MAX)
    }
}

macro_rules! theme {
    ($($role:ident $name:literal,)*) => {
        #[derive(Debug, Clone, Copy, Default, PartialEq)]
        pub struct Theme { $(pub $role: Style,)* }

        pub const ROLES: &[&str] = &[$($name,)*];

        impl Theme {
            pub fn get(&self, role: &str) -> Option<Style> {
                match role { $($name => Some(self.$role),)* _ => None }
            }
            fn get_mut(&mut self, role: &str) -> Option<&mut Style> {
                match role { $($name => Some(&mut self.$role),)* _ => None }
            }
        }
    };
}

theme! {
    background "background",
    text "text",
    offset "offset",
    zero "zero",
    printable "printable",
    whitespace "whitespace",
    control "control",
    high "high",
    full "full",
    field "field",
    field_alt "field_alt",
    edited "edited",
    cursor "cursor",
    cursor_inactive "cursor_inactive",
    selection "selection",
    matched "match",
    diff "diff",
    bookmark "bookmark",
    border "border",
    title "title",
    status "status",
    mode_normal "mode_normal",
    mode_insert "mode_insert",
    mode_replace "mode_replace",
    mode_visual "mode_visual",
    error "error",
    label "label",
    entropy_low "entropy_low",
    entropy_mid "entropy_mid",
    entropy_high "entropy_high",
}

impl Theme {
    /// The style of a byte by its kind.
    pub fn byte(&self, byte: u8) -> Style {
        match byte {
            0 => self.zero,
            0xff => self.full,
            b' ' | b'\t' | b'\n' | b'\r' => self.whitespace,
            0x21..=0x7e => self.printable,
            0x80.. => self.high,
            _ => self.control,
        }
    }
}

/// Whether the terminal has a dark or a light background.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Background {
    #[default]
    Dark,
    Light,
}

/// The name that stands for the theme suiting the background.
pub const AUTO: &str = "auto";

impl Background {
    /// The theme that `AUTO` stands for.
    pub fn theme(self) -> &'static str {
        match self {
            Background::Dark => "catppuccin",
            Background::Light => "catppuccin-latte",
        }
    }
}

macro_rules! builtin {
    ($($name:literal,)*) => {
        const BUILTIN: &[(&str, &str)] = &[$(
            ($name, include_str!(concat!("../../themes/", $name, ".toml"))),
        )*];
        const NAMES: &[&str] = &[$($name,)*];
    };
}

// The first one is what a theme that inherits nothing starts from.
builtin! {
    "catppuccin",
    "catppuccin-latte",
    "tokyo-night",
    "tokyo-night-day",
    "gruvbox",
    "gruvbox-light",
    "one-dark",
    "one-light",
    "solarized",
    "solarized-light",
    "kanagawa",
    "kanagawa-lotus",
    "rose-pine",
    "rose-pine-dawn",
    "dracula",
    "nord",
    "vesper",
    "midnight",
    "paper",
    "ember",
    "mono",
}

pub fn builtin_names() -> &'static [&'static str] {
    NAMES
}

fn source(name: &str) -> Option<&'static str> {
    BUILTIN.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

pub fn builtin(name: &str) -> Option<Theme> {
    let table = DeTable::parse(source(name)?).ok()?;
    let mut problems = Vec::new();
    Some(Theme::parse(
        table.get_ref(),
        &Theme::default(),
        &mut problems,
    ))
}

impl Theme {
    /// Applies the roles in `table` over `base`. Roles that do not parse keep
    /// the base style and are reported.
    pub fn parse(table: &DeTable, base: &Theme, problems: &mut Vec<Problem>) -> Theme {
        let mut theme = *base;
        for (key, value) in table {
            let role = key.get_ref().as_ref();
            if role == "inherits" {
                continue;
            }
            let Some(slot) = theme.get_mut(role) else {
                problems.push(Problem {
                    span: key.span(),
                    text: format!("unknown theme role `{role}`"),
                });
                continue;
            };
            match parse_style(value.get_ref(), role == "background") {
                Ok(style) => *slot = style,
                Err(text) => problems.push(Problem {
                    span: value.span(),
                    text: format!("{role}: {text}"),
                }),
            }
        }
        theme
    }
}

/// A colour, or a table of `fg`, `bg` and modifiers. A bare colour is the
/// foreground, except for the background role.
fn parse_style(value: &DeValue, bare_is_bg: bool) -> Result<Style, String> {
    if let Some(name) = value.as_str() {
        let color = parse_color(name)?;
        return Ok(if bare_is_bg {
            Style::new().bg(color)
        } else {
            Style::new().fg(color)
        });
    }
    let table = value
        .as_table()
        .ok_or("expected a colour or a table like { fg = \"red\", bold = true }")?;
    let mut style = Style::new();
    for (key, value) in table {
        let key = key.get_ref().as_ref();
        let value = value.get_ref();
        let modifier = match key {
            "fg" | "bg" => {
                let color = parse_color(value.as_str().ok_or("colours must be strings")?)?;
                style = if key == "fg" {
                    style.fg(color)
                } else {
                    style.bg(color)
                };
                continue;
            }
            "bold" => Modifier::BOLD,
            "dim" => Modifier::DIM,
            "italic" => Modifier::ITALIC,
            "underline" => Modifier::UNDERLINED,
            "reverse" => Modifier::REVERSED,
            _ => return Err(format!("unknown style key `{key}`")),
        };
        if value
            .as_bool()
            .ok_or_else(|| format!("{key} must be true or false"))?
        {
            style = style.add_modifier(modifier);
        }
    }
    Ok(style)
}

fn parse_color(name: &str) -> Result<Color, String> {
    name.parse()
        .map_err(|_| format!("`{name}` is not a colour; use \"#rrggbb\" or a name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_builtin_themes_parse_and_set_every_role() {
        let names = [
            "catppuccin",
            "catppuccin-latte",
            "tokyo-night",
            "tokyo-night-day",
            "gruvbox",
            "gruvbox-light",
            "one-dark",
            "one-light",
            "solarized",
            "solarized-light",
            "kanagawa",
            "kanagawa-lotus",
            "rose-pine",
            "rose-pine-dawn",
            "dracula",
            "nord",
            "vesper",
            "midnight",
            "paper",
            "ember",
            "mono",
        ];
        assert_eq!(builtin_names(), names);
        for name in builtin_names() {
            let table = DeTable::parse(source(name).unwrap()).unwrap();
            let mut problems = Vec::new();
            Theme::parse(table.get_ref(), &Theme::default(), &mut problems);
            assert!(problems.is_empty(), "{name}: {problems:?}");
            for role in ROLES {
                assert!(table.get_ref().contains_key(*role), "{name} lacks {role}");
            }
        }
        assert!(builtin("nope").is_none());
    }

    fn all_differ(name: &str, styles: &[Style]) {
        for (i, a) in styles.iter().enumerate() {
            assert!(styles[i + 1..].iter().all(|b| a != b), "{name}: {a:?}");
        }
    }

    #[test]
    fn byte_classes_are_distinct() {
        for name in builtin_names() {
            let t = builtin(name).unwrap();
            all_differ(
                name,
                &[
                    t.zero,
                    t.printable,
                    t.whitespace,
                    t.control,
                    t.high,
                    t.full,
                    t.edited,
                ],
            );
            all_differ(name, &[t.background, t.selection, t.matched, t.diff]);
            all_differ(name, &[t.field, t.field_alt]);
        }
    }

    #[test]
    fn mono_uses_no_color() {
        let t = builtin("mono").unwrap();
        for role in ROLES {
            let s = t.get(role).unwrap();
            assert_eq!((s.fg, s.bg), (None, None), "{role}");
        }
    }

    fn coloured() -> impl Iterator<Item = &'static str> {
        builtin_names().iter().copied().filter(|n| *n != "mono")
    }

    /// The relative luminance of WCAG 2, from 0 to 1.
    fn luminance(color: Option<Color>) -> f64 {
        let Some(Color::Rgb(r, g, b)) = color else {
            panic!("{color:?} is not #rrggbb");
        };
        let linear = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    #[test]
    fn light_and_dark_themes_are_what_they_say() {
        let light = ["-latte", "-day", "-light", "-lotus", "-dawn", "paper"];
        for name in coloured() {
            let t = builtin(name).unwrap();
            let says_light = light.iter().any(|end| name.ends_with(end));
            assert_eq!(luminance(t.background.bg) > 0.5, says_light, "{name}");
        }
    }

    /// The contrast of WCAG 2, from 1 to 21.
    fn contrast(a: Option<Color>, b: Option<Color>) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn marked_bytes_stay_visible() {
        // hexru's own older themes have fainter zeros, and stay as they were.
        let old = ["midnight", "paper", "ember"];
        for name in coloured().filter(|n| !old.contains(n)) {
            let t = builtin(name).unwrap();
            for mark in ["selection", "match", "diff"] {
                let back = t.get(mark).unwrap().bg;
                let seen = contrast(back, t.background.bg);
                assert!(seen >= 1.12, "{name}: {mark} has {seen:.2}");
                for role in [
                    "zero",
                    "printable",
                    "whitespace",
                    "control",
                    "high",
                    "full",
                    "field",
                    "field_alt",
                    "edited",
                ] {
                    let seen = contrast(t.get(role).unwrap().fg, back);
                    assert!(seen >= 1.25, "{name}: {role} on {mark} has {seen:.2}");
                }
            }
            for cursor in [t.cursor, t.cursor_inactive] {
                let seen = contrast(cursor.fg, cursor.bg);
                assert!(seen >= 3.0, "{name}: a cursor has {seen:.2}");
            }
        }
    }

    #[test]
    fn text_is_readable() {
        for name in coloured() {
            let t = builtin(name).unwrap();
            let check = |role: &str, least: f64| {
                let seen = contrast(t.get(role).unwrap().fg, t.background.bg);
                assert!(seen >= least, "{name}: {role} has {seen:.2}");
            };
            check("text", 4.0);
            check("zero", 1.3);
            for role in [
                "printable",
                "whitespace",
                "control",
                "high",
                "full",
                "field",
                "field_alt",
                "edited",
                "offset",
                "label",
            ] {
                check(role, 2.0);
            }
        }
    }

    #[test]
    fn bad_values_are_problems_and_keep_the_base() {
        let text =
            "zero = \"#zzz\"\nhigh = { fg = \"red\", bold = true }\nbogus = \"red\"\ntext = 3";
        let table = DeTable::parse(text).unwrap();
        let base = builtin("catppuccin").unwrap();
        let mut problems = Vec::new();
        let t = Theme::parse(table.get_ref(), &base, &mut problems);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert_eq!((t.zero, t.text), (base.zero, base.text));
        assert_eq!(t.high, Style::new().red().bold());
    }
}
