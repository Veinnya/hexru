use hexru::app::action::{Action, Mode};
use hexru::app::{App, OpenOptions, Pane};
use hexru::config::theme::builtin;
use hexru::config::{Columns, Config};
use hexru::ui::draw;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::style::Style;

fn app(data: &[u8]) -> (tempfile::NamedTempFile, App) {
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), data).unwrap();
    let app = App::open(f.path(), Config::default(), OpenOptions::default()).unwrap();
    (f, app)
}
fn render(app: &mut App, w: u16, h: u16) -> Buffer {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| draw(f, app)).unwrap();
    t.backend().buffer().clone()
}
fn row(b: &Buffer, y: u16) -> String {
    (0..b.area.width).map(|x| b[(x, y)].symbol()).collect()
}
fn screen(b: &Buffer) -> String {
    (0..b.area.height).map(|y| row(b, y) + "\n").collect()
}
/// Column where `text` starts in row `y`.
fn find(b: &Buffer, y: u16, text: &str) -> u16 {
    let r = row(b, y);
    let at = r
        .find(text)
        .unwrap_or_else(|| panic!("no {text:?} in {r:?}"));
    r[..at].chars().count() as u16
}
fn keys(app: &mut App, s: &str) {
    for c in s.chars() {
        app.on_key(match c {
            '\n' => KeyCode::Enter.into(),
            '\x1b' => KeyCode::Esc.into(),
            c => KeyCode::Char(c).into(),
        });
    }
}
fn ctrl_p(app: &mut App) {
    app.on_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
}

#[test]
fn renders_offsets_hex_and_ascii() {
    let (_f, mut a) = app(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x03");
    let b = render(&mut a, 100, 10);
    let first = row(&b, 1);
    assert!(first.contains("00000000"), "{first}");
    assert!(first.contains("7f 45 4c 46"), "{first}");
    assert!(first.contains(".ELF"), "{first}");
    assert!(row(&b, 0).contains("17 B"), "{}", row(&b, 0));
    let status = row(&b, 8);
    assert!(
        status.contains("NORMAL") && status.contains("LE"),
        "{status}"
    );
}

#[test]
fn title_marks_modified_and_readonly() {
    let (_f, mut a) = app(b"abc");
    keys(&mut a, "x");
    a.readonly = true;
    let title = row(&render(&mut a, 100, 10), 0);
    assert!(title.contains("[+]") && title.contains("[RO]"), "{title}");
}

#[test]
fn byte_classes_use_theme_styles() {
    let (_f, mut a) = app(b"\x01\x00A\xffz\x80");
    a.doc.overwrite(4, b"y");
    let b = render(&mut a, 100, 10);
    let t = a.config.theme;
    let fg = |text: &str| b[(find(&b, 1, text), 1)].fg;
    let want = |s: Style| s.fg.unwrap();
    assert_eq!(fg("00 41"), want(t.zero));
    assert_eq!(fg("41"), want(t.printable));
    assert_eq!(fg("ff"), want(t.full));
    assert_eq!(fg("79"), want(t.edited));
    assert_eq!(fg("80"), want(t.high));
}

#[test]
fn cursor_shown_in_both_panes() {
    let (_f, mut a) = app(b"PQ");
    let t = a.config.theme;
    let b = render(&mut a, 100, 10);
    assert_eq!(b[(find(&b, 1, "50"), 1)].bg, t.cursor.bg.unwrap());
    assert_eq!(b[(find(&b, 1, "PQ"), 1)].bg, t.cursor_inactive.bg.unwrap());
}

#[test]
fn cursor_shown_on_empty_file() {
    let (_f, mut a) = app(b"");
    let b = render(&mut a, 100, 10);
    let bg = a.config.theme.cursor.bg.unwrap();
    assert!((0..100).any(|x| b[(x, 1)].bg == bg));
}

#[test]
fn selection_and_match_are_styled() {
    let (_f, mut a) = app(b"....PQRS");
    let t = a.config.theme;
    keys(&mut a, "/\"RS\"\n");
    while a.search_progress().is_some() {
        a.tick();
    }
    keys(&mut a, "0vl");
    let b = render(&mut a, 100, 10);
    let bg = |text: &str| b[(find(&b, 1, text), 1)].bg;
    assert_eq!(bg("52"), t.matched.bg.unwrap());
    assert_eq!(bg("2e 2e"), t.selection.bg.unwrap());
}

#[test]
fn inspector_hidden_when_narrow() {
    let (_f, mut a) = app(b"\x7fELF");
    assert!(screen(&render(&mut a, 100, 20)).contains("17791"));
    assert!(!screen(&render(&mut a, 60, 20)).contains("17791"));
    a.config.layout.inspector = false;
    assert!(!screen(&render(&mut a, 100, 20)).contains("17791"));
}

#[test]
fn auto_columns_are_multiples_of_eight_that_fit() {
    let (_f, mut a) = app(&[0; 256]);
    a.config.layout.inspector = false;
    for (width, second_row) in [(50, "00000008"), (80, "00000010"), (150, "00000020")] {
        let b = render(&mut a, width, 10);
        assert!(row(&b, 2).contains(second_row), "{width}: {}", row(&b, 2));
    }
    a.config.layout.columns = Columns::Fixed(5);
    assert!(row(&render(&mut a, 80, 10), 2).contains("00000005"));
}

#[test]
fn never_panics_at_any_size() {
    for mode in ["", "i", "Rf", "v", ":12", "/ab", "PALETTE", "m'", "s", "xq"] {
        for columns in [Columns::Auto, Columns::Fixed(256)] {
            let (_f, mut a) = app(&[65; 500]);
            a.config.layout.columns = columns;
            if mode == "PALETTE" {
                ctrl_p(&mut a);
            } else {
                keys(&mut a, mode);
            }
            for w in 0..=40 {
                for h in 0..=12 {
                    render(&mut a, w, h);
                }
            }
        }
    }
}

#[test]
fn palette_filters_and_shows_keys() {
    let (_f, mut a) = app(b"abc");
    ctrl_p(&mut a);
    keys(&mut a, "und");
    let text = screen(&render(&mut a, 100, 24));
    let line = text.lines().find(|l| l.contains("Undo the last change"));
    let line = line.unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains(" undo ") && line.contains(" u "), "{line}");
    assert!(!text.contains("page-down"), "{text}");
}

#[test]
fn palette_scrolls_to_the_chosen_row() {
    let (_f, mut a) = app(b"abc");
    ctrl_p(&mut a);
    for _ in 0..100 {
        a.on_key(KeyCode::Down.into());
    }
    assert!(screen(&render(&mut a, 100, 12)).contains("force-quit"));
}

#[test]
fn prompts_and_messages_are_shown_in_full() {
    let (_f, mut a) = app(b"abc");
    keys(&mut a, "xq");
    assert_eq!(a.mode, Mode::Confirm);
    let text = screen(&render(&mut a, 40, 12));
    assert!(
        text.contains("without saving") && text.contains("y/n"),
        "{text}"
    );
    keys(&mut a, "n:wat\n");
    let text = screen(&render(&mut a, 30, 12));
    assert!(text.contains("command"), "wrapped, not cut: {text}");
    keys(&mut a, ":0x10");
    assert!(row(&render(&mut a, 40, 12), 11).starts_with(":0x10"));
}

#[test]
fn unreadable_bytes_are_marked() {
    let (f, mut a) = app(&[65; 1000]);
    f.as_file().set_len(0).unwrap();
    let text = screen(&render(&mut a, 100, 10));
    assert!(
        text.contains("?? ??") && text.contains("cannot read"),
        "{text}"
    );
}

#[test]
fn fixed_columns_are_capped_to_the_window() {
    let (_f, mut a) = app(&[65; 500]);
    a.config.layout.columns = Columns::Fixed(64);
    let b = render(&mut a, 80, 10);
    assert!(row(&b, 1).contains("AAAA"), "{}", row(&b, 1));
}

#[test]
fn prompt_cursor_follows_the_edit_position() {
    let (_f, mut a) = app(b"abc");
    let mut t = Terminal::new(TestBackend::new(20, 12)).unwrap();
    let mut cursor = |a: &mut App| {
        t.draw(|f| draw(f, a)).unwrap();
        let at = t.get_cursor_position().unwrap();
        let shown = t.backend().buffer()[(at.x, at.y)].symbol().to_string();
        (at.x, shown)
    };
    keys(&mut a, "/12345");
    assert_eq!(cursor(&mut a), (6, " ".into()));
    a.on_key(KeyCode::Left.into());
    a.on_key(KeyCode::Left.into());
    assert_eq!(cursor(&mut a), (4, "4".into()));

    // Longer than the window: the character being edited stays visible.
    a.on_key(KeyCode::End.into());
    keys(&mut a, "6789abcdefghijklmnopqrstuvwxyz");
    let text = a.input().to_string();
    assert_eq!(cursor(&mut a).1, " ");
    for c in text.chars().rev() {
        a.on_key(KeyCode::Left.into());
        assert_eq!(cursor(&mut a).1, c.to_string());
    }
    assert_eq!(cursor(&mut a).0, 1);
}

#[test]
fn bookmarked_rows_show_a_marker() {
    let (_f, mut a) = app(&[0; 64]);
    render(&mut a, 100, 10);
    keys(&mut a, "jlmgg");
    let b = render(&mut a, 100, 10);
    assert_eq!(b[(0, 2)].symbol(), "▸", "{}", screen(&b));
    let style = a.config.theme.bookmark;
    assert_ne!(style, Style::new());
    assert_eq!(Some(b[(0, 2)].fg), style.fg);
    assert!(b[(0, 2)].modifier.contains(style.add_modifier));
    let marked: Vec<u16> = (0..10).filter(|y| row(&b, *y).contains('▸')).collect();
    assert_eq!(marked, [2]);
}

#[test]
fn bookmark_list_shows_offset_name_and_bytes() {
    let data: Vec<u8> = (0..32).collect();
    let (_f, mut a) = app(&data);
    keys(&mut a, ":9\n:mark table\n'");
    let text = screen(&render(&mut a, 100, 24));
    let line = text.lines().find(|l| l.contains("0x00000009"));
    let line = line.unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains(" table "), "{line}");
    assert!(line.contains("09 0a 0b 0c 0d 0e 0f 10 "), "{line}");
    assert!(!line.contains("10 11"), "{line}");
}

#[test]
fn empty_bookmark_list_says_how_to_add_one() {
    let (_f, mut a) = app(b"abc");
    keys(&mut a, "'");
    let text = screen(&render(&mut a, 100, 24));
    assert!(
        text.contains("No bookmarks yet. Press m to add one."),
        "{text}"
    );
    // The hint follows the binding, and is not shown for a filter.
    let keymap = &mut a.config.keymap;
    for (mode, key, action) in [
        (Mode::Normal, "z", Some(Action::ToggleBookmark)),
        (Mode::Normal, "m", None),
        (Mode::Visual, "m", None),
    ] {
        assert_eq!(keymap.bind(mode, key, action), Ok(()));
    }
    let text = screen(&render(&mut a, 100, 24));
    assert!(text.contains("Press z to add one."), "{text}");
    keys(&mut a, "\x1bz'nothing");
    let text = screen(&render(&mut a, 100, 24));
    assert!(!text.contains("No bookmarks yet"), "{text}");
}

#[test]
fn bookmark_rows_survive_unreadable_bytes() {
    let (f, mut a) = app(&[65; 1000]);
    keys(&mut a, ":996\nm'");
    f.as_file().set_len(0).unwrap();
    let text = screen(&render(&mut a, 100, 24));
    let line = text.lines().find(|l| l.contains("0x000003e4"));
    let line = line.unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("?? ?? ?? ?? "), "{line}");
    assert!(!line.contains("?? ?? ?? ?? ??"), "{line}");
}

fn wait_for_strings(app: &mut App) {
    let began = std::time::Instant::now();
    while app.is_busy() {
        app.tick();
        assert!(began.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}
fn line_with(text: &str, part: &str) -> String {
    let line = text.lines().find(|l| l.contains(part));
    line.unwrap_or_else(|| panic!("no {part:?} in {text}"))
        .to_string()
}

#[test]
fn strings_list_shows_progress_and_truncation() {
    let (_f, mut a) = app(b"\0first\0");
    keys(&mut a, "s");
    let text = screen(&render(&mut a, 100, 24));
    assert!(text.contains("Strings · 0%"), "{text}");
    wait_for_strings(&mut a);
    let text = screen(&render(&mut a, 100, 24));
    assert!(text.contains("Strings · 1 string "), "{text}");
    assert!(!text.contains("Strings · 0%"), "{text}");

    let (_f, mut a) = app(&b"abcd\0".repeat(1234));
    keys(&mut a, "s");
    wait_for_strings(&mut a);
    let text = screen(&render(&mut a, 100, 24));
    assert!(text.contains("Strings · 1,234 strings "), "{text}");

    let (_f, mut a) = app(&b"abcd\0".repeat(100_001));
    keys(&mut a, "s");
    wait_for_strings(&mut a);
    let text = screen(&render(&mut a, 100, 24));
    assert!(text.contains("Strings · first 100,000 strings "), "{text}");

    let (_f, mut a) = app(&[0; 16]);
    keys(&mut a, "s");
    wait_for_strings(&mut a);
    let text = screen(&render(&mut a, 100, 24));
    assert!(text.contains("Strings · No strings "), "{text}");
}

#[test]
fn string_rows_show_offset_text_and_encoding() {
    let (_f, mut a) = app(b"\x01a\tbcd\x01W\0i\0d\0e\0\x01");
    keys(&mut a, "s");
    wait_for_strings(&mut a);
    let text = screen(&render(&mut a, 100, 24));
    let ascii = line_with(&text, "0x00000001  a");
    assert!(ascii.contains("a→bcd "), "{ascii}");
    assert!(!ascii.contains("UTF-16"), "{ascii}");
    let wide = line_with(&text, "0x00000007  Wide");
    assert!(wide.contains("UTF-16 "), "{wide}");
}

#[test]
fn long_rows_keep_the_left_text() {
    let data = [b"x".repeat(300), b"\0".to_vec()].concat();
    let (_f, mut a) = app(&data);
    keys(&mut a, "s");
    wait_for_strings(&mut a);
    let text = screen(&render(&mut a, 100, 24));
    let line = line_with(&text, "0x00000000  xx");
    assert!(line.contains("xxx…"), "{line}");

    // A name too long to share its row with the bytes hides them.
    let (_f, mut a) = app(&[0; 16]);
    let name = "n".repeat(45);
    keys(&mut a, &format!(":mark {name}\n'"));
    let text = screen(&render(&mut a, 100, 24));
    let line = line_with(&text, "0x00000000  n");
    assert!(line.contains(&name), "{line}");
    assert!(!line.contains("00 00"), "{line}");
}

#[test]
fn a_failed_strings_scan_stays_marked_in_the_title() {
    // Keeping 1.5 MiB lets the first 1 MiB chunk be read and fails the second.
    for (keep, want) in [
        (3 << 19, "Strings · failed, 1 found "),
        (0, "Strings · failed, 0 found "),
    ] {
        let mut data = b"early\0".to_vec();
        data.resize(3 << 20, 0);
        let (f, mut a) = app(&data);
        f.as_file().set_len(keep).unwrap();
        keys(&mut a, "s");
        wait_for_strings(&mut a);
        for typed in ["", "z"] {
            keys(&mut a, typed);
            let text = screen(&render(&mut a, 100, 24));
            assert!(text.contains(want), "{keep} {typed:?}: {text}");
            assert!(!text.contains("No strings"), "{text}");
        }
    }
}

fn wait_for_minimap(app: &mut App) {
    let began = std::time::Instant::now();
    while app.is_busy() {
        app.tick();
        assert!(began.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn minimap_shows_orderly_and_random() {
    let mut data = vec![0; 32 << 10];
    let mut state = 1u64;
    data.extend((0..32 << 10).map(|_| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 56) as u8
    }));
    let (_f, mut a) = app(&data);
    render(&mut a, 100, 13);
    wait_for_minimap(&mut a);
    let b = render(&mut a, 100, 13);
    let t = a.config.theme;
    // Left of the inspector: two shade cells and the marker.
    for x in [65, 66] {
        for (y, shade, style) in [(1, "░", t.entropy_low), (10, "█", t.entropy_high)] {
            assert_eq!(b[(x, y)].symbol(), shade, "{}", screen(&b));
            assert_eq!(b[(x, y)].fg, style.fg.unwrap());
        }
    }
}

#[test]
fn minimap_marks_cursor_and_bookmarks() {
    let (_f, mut a) = app(&[0; 1000]);
    a.doc.marks.set(260, "");
    a.doc.marks.set(750, "");
    keys(&mut a, ":250\n");
    let b = render(&mut a, 100, 13);
    let marker = |y: u16| b[(67, y)].symbol().to_string();
    assert_eq!(marker(3), "◂", "{}", screen(&b));
    assert_eq!(marker(8), "•", "{}", screen(&b));
    assert_eq!(b[(67, 8)].fg, a.config.theme.bookmark.fg.unwrap());
    assert!([1, 2, 4, 5, 6, 7, 9, 10].iter().all(|&y| marker(y) == " "));
}

#[test]
fn minimap_gives_way() {
    let (_f, mut a) = app(&[0x7f; 500]);
    let shows = |a: &mut App, w| {
        let b = render(a, w, 12);
        let inspector = screen(&b).contains("32639");
        let minimap = screen(&b).contains('◂');
        let second = row(&b, 2);
        let second_row = second.split_whitespace().find(|s| s.len() == 8);
        (inspector, minimap, second_row.map(str::to_string))
    };
    let row_at = |n: &str| Some(n.to_string());
    assert_eq!(shows(&mut a, 80), (true, true, row_at("00000008")));
    assert_eq!(shows(&mut a, 79), (true, false, row_at("00000008")));
    a.config.layout.inspector = false;
    assert_eq!(shows(&mut a, 80), (false, false, row_at("00000010")));
    assert_eq!(shows(&mut a, 81), (false, true, row_at("00000010")));
    // Fixed columns follow the same rule.
    a.config.layout.columns = Columns::Fixed(16);
    assert_eq!(shows(&mut a, 80), (false, false, row_at("00000010")));
    a.config.layout.minimap = false;
    assert_eq!(shows(&mut a, 100), (false, false, row_at("00000010")));
}

#[test]
fn minimap_never_panics_on_tiny_files() {
    for data in [&b""[..], b"x"] {
        let (_f, mut a) = app(data);
        for w in (0..=100).step_by(3).chain([19, 20, 100]) {
            for h in 0..=12 {
                render(&mut a, w, h);
                a.tick();
            }
        }
        render(&mut a, 100, 12);
        wait_for_minimap(&mut a);
        assert!(screen(&render(&mut a, 100, 12)).contains('◂'));
    }
}

#[test]
fn minimap_marks_differences() {
    let (_f, mut a) = app(&[0; 500]);
    let mut data = [0; 1000];
    data[250] = 1;
    let _other = compare(&mut a, &data);
    a.config.layout.minimap = true;
    // Rows of 100 bytes: bookmarks beside no difference and beside one.
    a.doc.marks.set(350, "");
    a.doc.marks.set(650, "");
    render(&mut a, 120, 13);
    wait_for_minimap(&mut a);
    let t = a.config.theme;
    let b = render(&mut a, 120, 13);
    let x = (0..120).find(|&x| b[(x, 1)].symbol() == "◂");
    let x = x.unwrap_or_else(|| panic!("{}", screen(&b)));
    let markers = |b: &Buffer| (1..11).map(|y| b[(x, y)].symbol()).collect::<String>();
    assert_eq!(markers(&b), "◂ ≠• ≠≠≠≠≠", "{}", screen(&b));
    assert_eq!(Some(b[(x, 3)].bg), t.diff.bg);
    assert_eq!(Some(b[(x, 4)].fg), t.bookmark.fg);
    for y in 1..11 {
        let shade = if y <= 5 { "░░" } else { "  " };
        assert_eq!(cells(&b, y, x - 2..x), shade, "{y}: {}", screen(&b));
    }
    keys(&mut a, ":250\n");
    let b = render(&mut a, 120, 13);
    assert_eq!(markers(&b), "  ◂• ≠≠≠≠≠", "{}", screen(&b));
}

#[test]
fn command_hint_mentions_mark() {
    let (_f, mut a) = app(b"abc");
    keys(&mut a, ":");
    let text = screen(&render(&mut a, 100, 10));
    assert!(line_with(&text, "offset, w, q").contains("mark"), "{text}");
}

#[test]
fn draws_with_the_cursor_past_the_left_files_end() {
    let (_f, mut a) = app(b"abcd");
    let long = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(long.path(), [0; 4096]).unwrap();
    render(&mut a, 100, 10);
    // A highlighted pattern, so that match ranges are computed too.
    keys(&mut a, "/61\n");
    keys(&mut a, &format!(":diff {}\n", long.path().display()));
    keys(&mut a, "G");
    for (w, h) in [(100, 10), (60, 4), (20, 3), (9, 2), (1, 1)] {
        render(&mut a, w, h);
        assert_eq!(a.cursor, 4095);
    }
    let b = render(&mut a, 100, 10);
    assert!(row(&b, 8).contains("100%"), "{}", row(&b, 8));
}

// --- Comparing ---

/// Compares with a file holding `data`, the inspector and minimap off.
fn compare(app: &mut App, data: &[u8]) -> tempfile::NamedTempFile {
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), data).unwrap();
    app.config.layout.inspector = false;
    app.config.layout.minimap = false;
    keys(app, &format!(":diff {}\n", f.path().display()));
    f
}
/// The characters of row `y` in the columns of `at`.
fn cells(b: &Buffer, y: u16, at: std::ops::Range<u16>) -> String {
    at.map(|x| b[(x, y)].symbol()).collect()
}
/// At 91 columns and 8 per row, where each side's byte `i` is drawn.
fn byte_cells(i: u16) -> [u16; 6] {
    let (hex, text) = (11 + i * 3, 36 + i);
    [hex, hex + 1, text, 46 + hex, 46 + hex + 1, 46 + text]
}

#[test]
fn both_files_are_shown() {
    let data = b"\x7fELF\x02\x01\x01\0abcdefgh";
    let (f, mut a) = app(data);
    let other = compare(&mut a, data);
    let b = render(&mut a, 91, 8);
    for y in 0..5 {
        assert_eq!(b[(45, y)].symbol(), "│", "{}", screen(&b));
    }
    assert_eq!(b[(45, 1)].fg, a.config.theme.border.fg.unwrap());
    let name = |p: &std::path::Path| p.file_name().unwrap().to_string_lossy().into_owned();
    assert!(cells(&b, 0, 0..45).contains(&name(f.path())));
    assert!(cells(&b, 0, 46..91).contains(&name(other.path())));
    assert!(row(&b, 0).ends_with("shift +0 "), "{}", row(&b, 0));
    assert!(!row(&b, 0).contains("16 B"), "{}", row(&b, 0));
    for side in [0, 46] {
        assert_eq!(cells(&b, 1, side + 1..side + 9), "00000000");
        assert_eq!(cells(&b, 2, side + 1..side + 9), "00000008");
        assert_eq!(cells(&b, 1, side + 11..side + 22), "7f 45 4c 46");
        assert_eq!(cells(&b, 1, side + 36..side + 44), ".ELF....");
    }

    keys(&mut a, ":shift 4\n");
    let b = render(&mut a, 91, 8);
    assert!(row(&b, 0).ends_with("shift +4 "), "{}", row(&b, 0));
    assert_eq!(cells(&b, 1, 47..55), "00000004");
    assert_eq!(cells(&b, 1, 57..62), "02 01");

    keys(&mut a, ":shift -3\n");
    let b = render(&mut a, 91, 8);
    assert!(row(&b, 0).ends_with("shift -3 "), "{}", row(&b, 0));
    assert_eq!(cells(&b, 1, 47..55), "        ");
    assert_eq!(cells(&b, 1, 60..66), "      ", "{}", screen(&b));
    assert_eq!(cells(&b, 1, 66..68), "7f");
    assert_eq!(cells(&b, 2, 47..55), "00000005");
}

#[test]
fn differences_are_highlighted_on_both_sides() {
    let (_f, mut a) = app(b"abcdefgh");
    let _other = compare(&mut a, b"abXdefgh");
    let diff = a.config.theme.diff.bg.unwrap();
    let b = render(&mut a, 91, 8);
    for x in byte_cells(2) {
        assert_eq!(b[(x, 1)].bg, diff, "{x}: {}", screen(&b));
    }
    for x in [byte_cells(1), byte_cells(3)].concat() {
        assert_ne!(b[(x, 1)].bg, diff, "{x}");
    }
    a.doc.overwrite(2, b"X");
    let b = render(&mut a, 91, 8);
    for x in byte_cells(2) {
        assert_ne!(b[(x, 1)].bg, diff, "{x}");
    }

    let t = builtin("mono").unwrap();
    for other in [
        t.zero,
        t.printable,
        t.whitespace,
        t.control,
        t.high,
        t.full,
        t.edited,
        t.cursor,
        t.cursor_inactive,
        t.selection,
        t.matched,
    ] {
        assert_ne!(t.diff, other);
    }
}

#[test]
fn a_search_match_draws_over_a_difference() {
    let (_f, mut a) = app(b"abcdefgh");
    let _other = compare(&mut a, b"abXdefgh");
    keys(&mut a, "/\"c\"\n");
    while a.search_progress().is_some() {
        a.tick();
    }
    keys(&mut a, "0");
    let t = a.config.theme;
    let b = render(&mut a, 91, 8);
    assert_eq!(b[(17, 1)].bg, t.matched.bg.unwrap());
    // The right file is not searched.
    assert_eq!(b[(63, 1)].bg, t.diff.bg.unwrap());
}

#[test]
fn the_longer_file_is_shown_to_its_end() {
    let (_f, mut a) = app(b"abcd");
    let _other = compare(&mut a, &[b'z'; 40]);
    let t = a.config.theme;
    let b = render(&mut a, 91, 10);
    for y in 2..6 {
        assert_eq!(cells(&b, y, 0..45), " ".repeat(45), "{}", screen(&b));
        assert_eq!(cells(&b, y, 57..59), "7a");
        assert_eq!(b[(57, y)].bg, t.diff.bg.unwrap());
    }
    assert_eq!(cells(&b, 2, 47..55), "00000008");

    keys(&mut a, "G");
    for w in [0, 1, 20, 45, 70, 90, 91, 140] {
        for h in 0..=12 {
            render(&mut a, w, h);
        }
    }
    let b = render(&mut a, 91, 10);
    let y = (1..8)
        .find(|y| cells(&b, *y, 47..55) == "00000020")
        .unwrap();
    let x = byte_cells(7);
    assert_eq!(b[(x[0], y)].bg, t.cursor.bg.unwrap(), "{}", screen(&b));
    assert_eq!(b[(x[3], y)].bg, t.cursor_inactive.bg.unwrap());
}

#[test]
fn the_status_shows_the_differing_pair() {
    let (_f, mut a) = app(&[0, 1]);
    let _other = compare(&mut a, &[0, 3, 3]);
    let status = |a: &mut App| row(&render(a, 91, 8), 6);
    assert!(!status(&mut a).contains("differs"), "{}", status(&mut a));
    keys(&mut a, "l");
    assert!(status(&mut a).contains("differs: 01 / 03"));
    keys(&mut a, "l");
    assert!(status(&mut a).contains("differs: -- / 03"));
    keys(&mut a, ":shift -1\n0");
    assert!(status(&mut a).contains("differs: 00 / --"));
}

#[test]
fn narrow_windows_give_up_parts_in_order() {
    let (_f, mut a) = app(&[b'A'; 200]);
    let _other = compare(&mut a, &[b'A'; 200]);
    // Inspector, text, the second row's offset and the minimap.
    let shows = |a: &mut App, w| {
        let b = render(a, w, 12);
        let second = row(&b, 2);
        (
            screen(&b).contains("Inspector"),
            row(&b, 1).contains("AAAA"),
            second
                .split_whitespace()
                .find(|s| s.len() == 8)
                .unwrap_or_default()
                .to_string(),
            screen(&b).contains('◂'),
        )
    };
    let want =
        |inspector, text, second: &str, minimap| (inspector, text, second.to_string(), minimap);
    a.config.layout.inspector = true;
    assert_eq!(shows(&mut a, 123), want(true, true, "00000008", false));
    assert_eq!(shows(&mut a, 122), want(false, true, "00000008", false));
    assert_eq!(shows(&mut a, 91), want(false, true, "00000008", false));
    assert_eq!(shows(&mut a, 90), want(false, false, "00000008", false));
    assert_eq!(shows(&mut a, 71), want(false, false, "00000008", false));
    assert_eq!(shows(&mut a, 70), want(false, false, "00000007", false));

    a.config.layout.minimap = true;
    assert_eq!(shows(&mut a, 126), want(true, true, "00000008", true));
    assert_eq!(shows(&mut a, 125), want(true, true, "00000008", false));
    for w in 30..=200 {
        a.config.layout.minimap = true;
        let with = shows(&mut a, w);
        a.config.layout.minimap = false;
        let without = shows(&mut a, w);
        assert_eq!(
            (with.0, with.1, with.2),
            (without.0, without.1, without.2),
            "{w}"
        );
    }
}

#[test]
fn both_sides_use_the_longer_files_offset_width() {
    let (_f, mut a) = app(b"abcd");
    let other = compare(&mut a, b"abcd");
    other.as_file().set_len((1 << 32) + 1).unwrap();
    keys(&mut a, &format!(":diff {}\n", other.path().display()));
    let b = render(&mut a, 120, 8);
    assert_eq!(row(&b, 1).matches("0000000000000000").count(), 2);
}

#[test]
fn an_unreadable_second_file_is_marked() {
    let (_f, mut a) = app(&[65; 1000]);
    let other = compare(&mut a, &[65; 1000]);
    other.as_file().set_len(0).unwrap();
    let b = render(&mut a, 91, 10);
    let name = other.path().file_name().unwrap().to_string_lossy();
    assert_eq!(cells(&b, 1, 57..62), "?? ??", "{}", screen(&b));
    assert_eq!(cells(&b, 1, 11..16), "41 41");
    let text = screen(&b);
    assert!(
        text.contains("cannot read") && text.contains(&*name),
        "{text}"
    );
}

#[test]
fn never_panics_while_comparing() {
    for (left, right) in [(500, 500), (0, 500), (500, 0), (1, 1), (0, 0)] {
        for shift in [0, 5, -5] {
            for mode in ["", "G", "i", "Gi", "v"] {
                let (_f, mut a) = app(&vec![65; left]);
                let _other = compare(&mut a, &vec![66; right]);
                a.config.layout.inspector = true;
                a.config.layout.minimap = true;
                keys(&mut a, &format!(":shift {shift}\n{mode}"));
                for w in (0..=40).chain([70, 71, 91, 126]) {
                    for h in 0..=6 {
                        render(&mut a, w, h);
                    }
                }
            }
        }
    }
}

#[test]
fn without_text_columns_typing_goes_to_hex() {
    let (_f, mut a) = app(b"abcd");
    let _other = compare(&mut a, b"abce");
    render(&mut a, 91, 8);
    a.on_key(KeyCode::Tab.into());
    keys(&mut a, "R");
    render(&mut a, 80, 8);
    keys(&mut a, "41");
    assert_eq!(a.doc.read(0, 4).unwrap(), b"Abcd");
    keys(&mut a, "\x1b");
    a.on_key(KeyCode::Tab.into());
    assert_eq!(a.pane, Pane::Hex);
    let message = a.message().map(|m| m.text.as_str());
    assert_eq!(
        message,
        Some("The window is too narrow for the text column")
    );
    render(&mut a, 91, 8);
    a.on_key(KeyCode::Tab.into());
    assert_eq!(a.pane, Pane::Text);
}

#[test]
fn clicking_the_right_side_moves_there() {
    let (_f, mut a) = app(&[0; 64]);
    let _other = compare(&mut a, &[0; 64]);
    keys(&mut a, ":shift 4\n");
    render(&mut a, 91, 8);
    let click = |a: &mut App, column, row| {
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            a.on_mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            });
        }
    };
    click(&mut a, byte_cells(2)[3], 1);
    assert_eq!((a.cursor, a.pane), (2, Pane::Hex));
    click(&mut a, byte_cells(5)[5], 2);
    assert_eq!((a.cursor, a.pane), (13, Pane::Text));
    // Without a comparison that part of the screen is no longer a target.
    keys(&mut a, ":diff\n");
    render(&mut a, 91, 8);
    click(&mut a, 90, 3);
    assert_eq!(a.cursor, 13);
}

/// A read-only, modified `left` compared with `right`, both just created.
fn named(left: &str, right: &str) -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().unwrap();
    let (left, right) = (dir.path().join(left), dir.path().join(right));
    for path in [&left, &right] {
        std::fs::write(path, b"abc").unwrap();
    }
    let options = OpenOptions {
        diff: Some(right),
        ..OpenOptions::default()
    };
    let mut app = App::open(&left, Config::default(), options).unwrap();
    app.config.layout.inspector = false;
    app.config.layout.minimap = false;
    keys(&mut app, "x");
    app.readonly = true;
    (dir, app)
}
/// The two halves of the title at width `w`.
fn title_halves(app: &mut App, w: u16) -> (String, String) {
    let b = render(app, w, 8);
    let side = (w - 1) / 2;
    assert_eq!(b[(side, 0)].symbol(), "│", "{w}: {}", row(&b, 0));
    (cells(&b, 0, 0..side), cells(&b, 0, side + 1..w))
}

#[test]
fn long_names_make_room_for_the_markers_and_shift() {
    let (old, new) = ("o".repeat(60), "n".repeat(60));
    let (_dir, mut a) = named(&old, &new);
    for (w, side) in [(71, 35), (91, 45)] {
        let (left, right) = title_halves(&mut a, w);
        // A margin, the name and ` [+] [RO]`.
        let name = "o".repeat(side - 11);
        assert_eq!(left, format!(" {name}… [+] [RO]"), "{w}");
        // A margin, the name and ` shift +0 `.
        let name = "n".repeat(side - 12);
        assert_eq!(right, format!(" {name}… shift +0 "), "{w}");
    }
}

#[test]
fn wide_names_are_cut_by_their_width() {
    let (old, new) = ("漢".repeat(40), "字".repeat(40));
    let (_dir, mut a) = named(&old, &new);
    for w in [71, 73, 91] {
        let (left, right) = title_halves(&mut a, w);
        assert!(left.trim_end().ends_with("… [+] [RO]"), "{w}: {left:?}");
        assert!(right.ends_with(" shift +0 "), "{w}: {right:?}");
        assert!(right.contains('…'), "{w}: {right:?}");
        // As much of the name as fits: at most one column is left over.
        let spare = |half: &str| half.len() - half.trim_end().len();
        assert!(spare(&left) <= 1, "{w}: {left:?}");
    }
}

#[test]
fn short_names_are_not_cut() {
    let (_dir, mut a) = named("old.bin", "new.bin");
    let (left, right) = title_halves(&mut a, 71);
    assert_eq!(left.trim_end(), " old.bin [+] [RO]");
    assert_eq!(right, format!("{:<26}shift +0 ", " new.bin"));
}

#[test]
fn markers_and_shift_outlast_the_names() {
    let (_dir, mut a) = named("old.bin", "new.bin");
    let (left, right) = title_halves(&mut a, 21);
    assert_eq!(left, " [+] [RO] ");
    assert_eq!(right.trim(), "shift +0");
    for w in 0..=40 {
        render(&mut a, w, 8);
    }
}

/// What tells cells apart without colour, at each of `at` in row 1.
fn looks(b: &Buffer, at: [u16; 6]) -> [ratatui::style::Modifier; 6] {
    at.map(|x| b[(x, 1)].modifier)
}
fn mono(app: &mut App) {
    app.config.theme = builtin("mono").unwrap();
}

#[test]
fn mono_shows_a_selection_and_the_cursor_over_differences() {
    let (_f, mut a) = app(b"abcdefgh");
    let _other = compare(&mut a, b"aXXXXXXh");
    mono(&mut a);
    keys(&mut a, "llvll");
    let b = render(&mut a, 91, 8);
    let look = |i| looks(&b, byte_cells(i));
    let (selected, plain, cursor) = (look(2), look(1), look(4));
    assert_eq!(look(3), selected);
    assert_eq!(look(5), plain);
    // Hex and text columns of the left side.
    for x in 0..3 {
        assert_ne!(selected[x], plain[x], "{x}");
        assert_ne!(selected[x], cursor[x], "{x}");
        assert_ne!(plain[x], cursor[x], "{x}");
    }
    // On the right only the cursor's counterpart stands out.
    for x in 3..6 {
        assert_eq!(selected[x], plain[x], "{x}");
        assert_ne!(cursor[x], plain[x], "{x}");
    }
}

#[test]
fn mono_shows_the_cursor_after_a_jump_into_a_run() {
    let (_f, mut a) = app(b"abcdefgh");
    let _other = compare(&mut a, b"abXXXXXX");
    mono(&mut a);
    keys(&mut a, "D");
    while a.search_progress().is_some() {
        a.tick();
    }
    assert_eq!(a.cursor, 2);
    let b = render(&mut a, 91, 8);
    let (cursor, next) = (looks(&b, byte_cells(2)), looks(&b, byte_cells(3)));
    // Bold alone is too little to find it in a run.
    let dim = ratatui::style::Modifier::DIM;
    for x in 0..6 {
        assert!(next[x].contains(dim), "{x}: {}", screen(&b));
        assert!(!cursor[x].contains(dim), "{x}: {}", screen(&b));
    }
}

/// 10 MiB of zeros that never finish reading past the first MiB.
struct Stalling;
impl hexru::document::source::ByteSource for Stalling {
    fn len(&self) -> u64 {
        10 << 20
    }
    fn read_exact_at(&self, off: u64, buf: &mut [u8]) -> std::io::Result<()> {
        if off >= 1 << 20 {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        }
        buf.fill(0);
        Ok(())
    }
}

#[test]
fn a_long_marking_shows_its_progress() {
    use std::time::{Duration, Instant};
    let (_f, mut a) = app(b"");
    a.doc = hexru::document::Document::new(std::sync::Arc::new(Stalling));
    let other = compare(&mut a, b"");
    other.as_file().set_len(10 << 20).unwrap();
    keys(&mut a, &format!(":diff {}\n", other.path().display()));
    a.config.layout.minimap = true;
    let status = |a: &mut App| row(&render(a, 120, 13), 11);
    // Ten rows; only the first can be measured and marked.
    status(&mut a);
    let began = Instant::now();
    a.tick();
    assert!(!status(&mut a).contains("comparing"));
    while a.entropy_rows()[0].is_none() || a.marking_progress().is_none() {
        a.tick();
        assert!(began.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(began.elapsed() >= Duration::from_millis(500));
    let shown = status(&mut a);
    assert!(shown.contains("comparing 10%  LE"), "{shown}");

    keys(&mut a, "/ff\n");
    let shown = status(&mut a);
    assert!(shown.contains("(esc stops)  LE"), "{shown}");
    assert!(!shown.contains("comparing"), "{shown}");
    keys(&mut a, "\x1b");
    assert!(status(&mut a).contains("comparing 10%"));
}

#[test]
fn progress_that_appears_asks_for_a_redraw() {
    use std::time::Duration;
    let (_f, mut a) = app(b"");
    a.doc = hexru::document::Document::new(std::sync::Arc::new(Stalling));
    let other = compare(&mut a, b"");
    other.as_file().set_len(10 << 20).unwrap();
    keys(&mut a, &format!(":diff {}\n", other.path().display()));
    a.config.layout.minimap = true;
    render(&mut a, 120, 13);
    a.tick();
    // Take in all that will ever arrive, well before anything is shown.
    std::thread::sleep(Duration::from_millis(100));
    a.tick();
    assert_eq!(a.marking_progress(), None);
    std::thread::sleep(Duration::from_millis(500));
    assert!(a.tick());
    assert!(!a.tick());
}

// --- Template fields ---

/// Two chunks, then bytes that belong to no field.
fn png() -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.extend(b"\0\0\0\x0dIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0CRC!");
    data.extend(b"\0\0\0\0IENDCRC!zz");
    data
}
fn wait_for_template(app: &mut App) {
    let began = std::time::Instant::now();
    while app.is_busy() {
        app.tick();
        assert!(began.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}
/// `data` with its template run, 16 bytes per row in a window 80 wide.
fn templated(data: &[u8]) -> (tempfile::NamedTempFile, App) {
    let (f, mut a) = app(data);
    a.config.layout.inspector = false;
    a.config.layout.minimap = false;
    a.config.layout.columns = Columns::Fixed(16);
    wait_for_template(&mut a);
    (f, a)
}
/// The two hex digits and the character of byte `i` in such a window.
fn byte(b: &Buffer, i: u16) -> [&ratatui::buffer::Cell; 3] {
    let (column, y) = (i % 16, 1 + i / 16);
    let hex = 11 + column * 3 + column / 8;
    [&b[(hex, y)], &b[(hex + 1, y)], &b[(61 + column, y)]]
}
fn fgs(b: &Buffer, i: u16) -> [ratatui::style::Color; 3] {
    byte(b, i).map(|c| c.fg)
}

#[test]
fn neighbouring_fields_alternate() {
    let (_f, mut a) = templated(&png());
    assert_eq!(a.template_name(), Some("png"));
    let t = a.config.theme;
    let (field, alt) = (t.field.fg.unwrap(), t.field_alt.fg.unwrap());
    assert_ne!(field, alt);
    let b = render(&mut a, 80, 10);
    // The signature, the length, the type and the width.
    for (i, want) in [(1, field), (8, alt), (11, alt), (12, field), (16, alt)] {
        assert_eq!(fgs(&b, i), [want; 3], "{i}: {}", screen(&b));
    }
    let after = png().len() as u16 - 1;
    assert_eq!(fgs(&b, after), [t.printable.fg.unwrap(); 3]);

    keys(&mut a, ":template off\n");
    let b = render(&mut a, 80, 10);
    assert_eq!(fgs(&b, 1), [t.printable.fg.unwrap(); 3]);
    assert_eq!(fgs(&b, 8), [t.zero.fg.unwrap(); 3]);
}

#[test]
fn other_marks_draw_over_fields() {
    let (_f, mut a) = templated(&png());
    let t = a.config.theme;
    let field = t.field.fg.unwrap();
    let alt = t.field_alt.fg.unwrap();
    a.doc.overwrite(9, b"\x01");
    keys(&mut a, "/\"HD\"\n");
    while a.search_progress().is_some() {
        a.tick();
    }
    keys(&mut a, ":16\nvl");
    let b = render(&mut a, 80, 10);
    assert_eq!(fgs(&b, 9), [t.edited.fg.unwrap(); 3]);
    for c in byte(&b, 13) {
        assert_eq!((c.fg, c.bg), (field, t.matched.bg.unwrap()));
    }
    for c in byte(&b, 16) {
        assert_eq!((c.fg, c.bg), (alt, t.selection.bg.unwrap()));
    }
    let [hex, _, text] = byte(&b, 17);
    assert_eq!(
        (hex.fg, hex.bg),
        (t.cursor.fg.unwrap(), t.cursor.bg.unwrap())
    );
    assert_eq!(text.bg, t.cursor_inactive.bg.unwrap());
}

#[test]
fn only_the_left_side_has_fields() {
    let (_f, mut a) = app(&png());
    let mut data = png();
    data[2] = b'M';
    let _other = compare(&mut a, &data);
    wait_for_template(&mut a);
    let t = a.config.theme;
    let b = render(&mut a, 91, 8);
    let fg = |i| byte_cells(i).map(|x| b[(x, 1)].fg);
    let (field, printable) = (t.field.fg.unwrap(), t.printable.fg.unwrap());
    assert_eq!(
        fg(1),
        [field, field, field, printable, printable, printable]
    );
    // A difference draws over the field.
    for x in byte_cells(2) {
        assert_eq!(b[(x, 1)].bg, t.diff.bg.unwrap());
    }
    assert_eq!(fg(2)[..3], [field; 3]);
}

fn status_row(a: &mut App, w: u16) -> String {
    row(&render(a, w, 8), 6)
}

#[test]
fn the_status_line_names_the_field() {
    let (_f, mut a) = templated(&png());
    keys(&mut a, ":8\n");
    let status = status_row(&mut a, 100);
    assert!(status.contains("8  chunks[0].length = 13 "), "{status}");

    let mut data = png();
    data[8] = 1;
    let _other = compare(&mut a, &data);
    let status = status_row(&mut a, 100);
    let want = "differs: 00 / 01  chunks[0].length = 13 ";
    assert!(status.contains(want), "{status}");
}

/// The status line at widths 0 to 100, with the template and without it. The
/// template goes only once, as one that comes back waits before it is read.
fn status_rows_with_and_without(a: &mut App) -> Vec<(String, String)> {
    let with: Vec<_> = (0..=100).map(|w| status_row(a, w)).collect();
    keys(a, ":template off\n");
    let without = (0..=100).map(|w| status_row(a, w));
    with.into_iter().zip(without).collect()
}

#[test]
fn the_field_takes_only_room_that_is_left() {
    let (_f, mut a) = templated(&png());
    keys(&mut a, ":8\n");
    let (mut cut, mut none) = (false, false);
    let rows = status_rows_with_and_without(&mut a);
    for (w, (with, without)) in rows.into_iter().enumerate() {
        // Everything shown without a template stays where it was.
        for (x, (a, b)) in without.chars().zip(with.chars()).enumerate() {
            assert!(a == ' ' || a == b, "{w} at {x}: {with:?} {without:?}");
        }
        cut |= with.contains('…') && with.contains("length = 13 ");
        none |= w > 40 && with == without;
    }
    assert!(cut && none);
}

#[test]
fn a_cut_field_says_so() {
    // A chunk that claims more data than there is.
    let (_f, mut a) = templated(b"\x89PNG\r\n\x1a\n\0\0\0\xc8IDAT\x01\x02");
    keys(&mut a, ":16\n");
    let status = status_row(&mut a, 100);
    let want = "chunks[0].data past the end = 01 02 ";
    assert!(status.contains(want), "{status}");

    // A number that is cut has no value.
    let (_f, mut a) = templated(b"\x89PNG\r\n\x1a\n\0\0");
    keys(&mut a, ":8\n");
    let status = status_row(&mut a, 100);
    let want = "chunks[0].length past the end ";
    assert!(status.contains(want), "{status}");
    assert!(!status.contains('='), "{status}");
}

#[test]
fn a_narrow_line_keeps_past_the_end_whole() {
    let (_f, mut a) = templated(b"\x89PNG\r\n\x1a\n\0\0\0\xc8IDAT\x01\x02");
    // The key also puts away the message about the damage.
    keys(&mut a, ":16\n");
    let (mut cut, mut none) = (false, false);
    let rows = status_rows_with_and_without(&mut a);
    for (w, (with, without)) in rows.into_iter().enumerate() {
        if with == without {
            // Wide enough for a field, but not for this one's marker.
            none |= w == 50;
            continue;
        }
        let (path, _) = with
            .split_once(" past the end")
            .unwrap_or_else(|| panic!("{w}: {with:?}"));
        let path = path.rsplit("  ").next().unwrap_or_default();
        assert!(path.chars().count() >= 4, "{w}: {with:?}");
        cut |= path.starts_with('…');
    }
    assert!(cut && none);
}

#[test]
fn a_long_value_leaves_part_of_the_path() {
    let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x2atEXtk\0".to_vec();
    data.extend([b'a'; 40]);
    data.extend(b"CRC!");
    let (_f, mut a) = templated(&data);
    keys(&mut a, ":18\n");
    let status = status_row(&mut a, 60);
    assert!(status.contains("text = aaa"), "{status}");
    assert!(status.contains("a…"), "{status}");
    assert!(status.ends_with("% "), "{status}");
}

#[test]
fn fields_of_a_longer_document_do_no_harm() {
    let (_f, mut a) = templated(&png());
    keys(&mut a, "vGx");
    assert_eq!(a.doc.len(), 0);
    assert!(a.fields().is_some());
    for w in [0, 1, 40, 80] {
        render(&mut a, w, 8);
    }
}

#[test]
fn mono_tells_fields_apart() {
    let t = builtin("mono").unwrap();
    let apart = t.field.add_modifier ^ t.field_alt.add_modifier;
    // Bold shows where italic does not; only italic is left to no mark.
    use ratatui::style::Modifier;
    assert_eq!(apart, Modifier::BOLD | Modifier::ITALIC);
    let marks = [
        t.edited,
        t.cursor,
        t.cursor_inactive,
        t.selection,
        t.matched,
        t.diff,
    ];
    for mark in marks {
        assert!(!mark.add_modifier.contains(Modifier::ITALIC), "{mark:?}");
    }

    let (_f, mut a) = templated(&png());
    mono(&mut a);
    let b = render(&mut a, 80, 10);
    assert_ne!(byte(&b, 8)[0].modifier, byte(&b, 12)[0].modifier);
}

// --- The field list ---

/// An IHDR chunk, 8192 bytes of IDAT and IEND.
fn png_with_data() -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.extend(b"\0\0\0\x0dIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0CRC!");
    data.extend(b"\0\0\x20\0IDAT");
    data.extend([0; 8196]);
    data.extend(b"\0\0\0\0IENDCRC!");
    data
}

#[test]
fn the_field_list_is_a_tree() {
    let (_f, mut a) = templated(&png_with_data());
    keys(&mut a, ":33\nt");
    let text = screen(&render(&mut a, 80, 24));
    for want in [
        " Fields: png ",
        ">type to filter",
        "   signature                 89 50 4e 47 0d 0a 1a 0a ",
        " ▾ chunks                    3 items ",
        "   ▸ [0]                     IHDR ",
        "   ▾ [1]                     IDAT ",
        "       length                8192 ",
        "       type                  IDAT ",
        "   ▸ [2]                     IEND ",
        " FIELDS ",
    ] {
        assert!(text.contains(want), "{want:?} in\n{text}");
    }
    assert!(!text.contains("incomplete"), "{text}");

    keys(&mut a, "length");
    let text = screen(&render(&mut a, 80, 24));
    let line = line_with(&text, "chunks[1].length");
    assert!(
        line.contains(" chunks[1].length            8192 "),
        "{line}"
    );
    assert!(!line.contains('▸'), "{line}");
}

#[test]
fn the_field_list_marks_what_is_cut() {
    let (_f, mut a) = templated(b"\x89PNG\r\n\x1a\n\0\0\0\xc8IDAT\x01\x02");
    keys(&mut a, ":16\nt");
    let text = screen(&render(&mut a, 80, 24));
    assert!(text.contains(" Fields: png, incomplete "), "{text}");
    let line = line_with(&text, " data ");
    assert!(line.contains("past the end  01 02 "), "{line}");
    // Why, above the rows.
    let reason = line_with(&text, "line 56: ");
    assert!(reason.contains("`data` runs past the end"), "{reason}");
    assert!(text.find("line 56: ") < text.find(" signature "), "{text}");
    let narrow = screen(&render(&mut a, 30, 24));
    let reason = line_with(&narrow, "line 56: ");
    assert!(reason.contains('…'), "{reason}");
    assert!(narrow.contains(" signature "), "{narrow}");

    let (_f, mut a) = templated(b"\x89PNG\r\n\x1a\n\0\0");
    keys(&mut a, ":8\nt");
    let text = screen(&render(&mut a, 80, 24));
    let line = line_with(&text, " length ");
    assert!(
        line.contains("length                past the end "),
        "{line}"
    );
}

#[test]
fn the_field_list_says_it_is_reading() {
    let (_f, mut a) = app(&png_with_data());
    keys(&mut a, "t");
    let text = screen(&render(&mut a, 80, 24));
    assert!(text.contains("reading…"), "{text}");
    wait_for_template(&mut a);
    let text = screen(&render(&mut a, 80, 24));
    assert!(!text.contains("reading…"), "{text}");
    assert!(text.contains("signature"), "{text}");
    for (w, h) in [(0, 0), (1, 1), (10, 5), (30, 3)] {
        render(&mut a, w, h);
    }
}

#[test]
fn two_hundred_thousand_fields_stay_quick() {
    let dir = tempfile::tempdir().unwrap();
    let text = r#"
match = [{ bytes = "4d 59" }]
fields = [
  { name = "magic", type = "bytes[2]" },
  { name = "rows", repeat = true, fields = [{ name = "b", type = "u8" }] },
]
"#;
    std::fs::write(dir.path().join("mine.toml"), text).unwrap();
    let mut data = b"MY".to_vec();
    data.resize(100_000, 7);
    let file = dir.path().join("f.bin");
    std::fs::write(&file, data).unwrap();
    let options = OpenOptions {
        templates: Some(dir.path().to_path_buf()),
        ..Default::default()
    };
    let mut a = App::open(&file, Config::default(), options).unwrap();
    let began = std::time::Instant::now();
    while a.is_busy() {
        a.tick();
        assert!(began.elapsed() < std::time::Duration::from_secs(60));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(a.fields().unwrap().items().len(), 199_998);
    keys(&mut a, "G");
    render(&mut a, 80, 24);

    let began = std::time::Instant::now();
    keys(&mut a, "t");
    render(&mut a, 80, 24);
    for c in ["r", "o", "w"] {
        keys(&mut a, c);
        render(&mut a, 80, 24);
    }
    let took = began.elapsed();
    assert_eq!(a.field_rows().len(), 199_997);
    assert!(took < std::time::Duration::from_secs(1), "{took:?}");
}

#[test]
fn the_list_of_themes_fits_a_common_window() {
    let (_f, mut a) = app(b"abc");
    keys(&mut a, ":theme nope\n");
    let seen = screen(&render(&mut a, 80, 24));
    let list = &seen[seen.find("Themes: auto, ").expect(&seen)..];
    for (name, _) in &a.config.themes {
        assert!(list.contains(name.as_str()), "{name}: {seen}");
    }
}
