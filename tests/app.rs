use hexru::app::action::{Action, Mode};
use hexru::app::clipboard::Clipboard;
use hexru::app::{App, OpenOptions, Pane};
use hexru::config::Config;
use hexru::config::theme::Background;
use hexru::template::Fields;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Default)]
struct FakeClipboard(String);
impl Clipboard for FakeClipboard {
    fn set(&mut self, s: String) -> Result<(), String> {
        self.0 = s;
        Ok(())
    }
    fn get(&mut self) -> Result<String, String> {
        Ok(self.0.clone())
    }
}

struct T {
    _dir: tempfile::TempDir,
    path: PathBuf,
    app: App,
}

fn setup_with(data: &[u8], options: OpenOptions) -> T {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f.bin");
    fs::write(&path, data).unwrap();
    let mut app = App::open(&path, Config::default(), options).unwrap();
    app.set_clipboard(Box::new(FakeClipboard::default()));
    // 16 columns: hex cells at 10.., text at 60..
    app.set_viewport(4, 16, Rect::new(10, 1, 49, 4), Rect::new(60, 1, 16, 4));
    T {
        _dir: dir,
        path,
        app,
    }
}
fn setup(data: &[u8]) -> T {
    setup_with(data, OpenOptions::default())
}

impl T {
    /// Types characters; `<esc>`-style names are special keys.
    fn keys(&mut self, s: &str) {
        let mut rest = s;
        while let Some(c) = rest.chars().next() {
            let special = [
                ("<esc>", KeyCode::Esc),
                ("<cr>", KeyCode::Enter),
                ("<tab>", KeyCode::Tab),
                ("<bs>", KeyCode::Backspace),
                ("<del>", KeyCode::Delete),
                ("<left>", KeyCode::Left),
                ("<right>", KeyCode::Right),
                ("<home>", KeyCode::Home),
                ("<end>", KeyCode::End),
            ];
            if let Some((name, code)) = special.iter().find(|(n, _)| rest.starts_with(n)) {
                self.app.on_key((*code).into());
                rest = &rest[name.len()..];
            } else {
                self.app.on_key(KeyCode::Char(c).into());
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    fn ctrl(&mut self, c: char) {
        let k = KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        self.app.on_key(k);
    }
    fn bytes(&self) -> Vec<u8> {
        self.app.doc.read(0, 1 << 20).unwrap()
    }
    fn message(&self) -> &str {
        self.app.message().map_or("", |m| &m.text)
    }
    fn wait_for_search(&mut self) {
        let began = Instant::now();
        while self.app.search_progress().is_some() {
            self.app.tick();
            assert!(began.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn replace_two_nibbles() {
    let mut t = setup(b"abc");
    t.keys("Rff<esc>");
    assert_eq!(t.bytes(), b"\xffbc");
    assert_eq!(t.app.mode, Mode::Normal);
    t.keys("u");
    assert_eq!(t.bytes(), b"abc");
    assert_eq!(t.app.cursor, 0);
}

#[test]
fn replace_past_the_end_extends() {
    let mut t = setup(b"ab");
    t.keys("GR01020<esc>");
    assert_eq!(t.bytes(), b"a\x01\x02\x00");
}

#[test]
fn insert_then_undo_is_one_step() {
    let mut t = setup(b"ab");
    t.keys("li010203<esc>");
    assert_eq!(t.bytes(), b"a\x01\x02\x03b");
    t.keys("u");
    assert_eq!(t.bytes(), b"ab");
    t.ctrl('r');
    assert_eq!(t.bytes(), b"a\x01\x02\x03b");
}

#[test]
fn append_at_end_and_backspace() {
    let mut t = setup(b"ab");
    t.keys("Ga010<bs><bs>02<esc>");
    assert_eq!(t.bytes(), b"ab\x02");
    assert_eq!(t.app.cursor, 2);
}

#[test]
fn moving_ends_a_half_typed_byte() {
    let mut t = setup(b"\x11\x22");
    t.keys("R");
    t.keys("a");
    t.app.dispatch(Action::Right);
    t.keys("b<esc>");
    assert_eq!(t.bytes(), b"\xa1\xb2");
}

#[test]
fn text_pane_types_characters() {
    let mut t = setup(b"xyz");
    t.keys("<tab>Rh\u{e9}<esc>");
    assert_eq!(t.bytes(), "h\u{e9}".as_bytes());
    let mut t = setup(b"");
    t.keys("<tab>ihjkl<cr><esc>");
    assert_eq!(t.bytes(), b"hjkl\n");
}

#[test]
fn hex_pane_ignores_other_letters() {
    let mut t = setup(b"ab");
    t.keys("Rzq<esc>");
    assert_eq!(t.bytes(), b"ab");
    assert!(!t.app.doc.is_modified());
}

#[test]
fn visual_delete_and_paste_round_trip() {
    let mut t = setup(b"abcdef");
    t.keys("lvll");
    assert_eq!(t.app.selection(), Some(1..4));
    t.keys("yy");
    assert_eq!((t.app.mode, t.app.cursor), (Mode::Normal, 1));
    t.keys("vlld");
    assert_eq!(t.bytes(), b"aef");
    t.keys("p");
    assert_eq!(t.bytes(), b"abcdef");
}

#[test]
fn paste_rejects_bad_hex() {
    let mut t = setup(b"ab");
    t.app.on_paste("7f4");
    assert_eq!(t.bytes(), b"ab");
    assert!(t.message().contains("cannot paste"), "{}", t.message());
    t.keys("i");
    t.app.on_paste("01 02");
    t.keys("03<esc>");
    assert_eq!(t.bytes(), b"\x01\x02\x03ab");
}

#[test]
fn delete_at_end_keeps_cursor_inside() {
    let mut t = setup(b"abc");
    t.keys("Gxxxx");
    assert_eq!((t.bytes(), t.app.cursor), (vec![], 0));
}

#[test]
fn readonly_blocks_every_edit() {
    let options = OpenOptions {
        readonly: true,
        ..Default::default()
    };
    let mut t = setup_with(b"abc", options);
    t.keys("yy");
    for keys in ["i", "a", "R", "x", "p", "P", "vd", "<esc>u"] {
        t.keys("<esc>");
        t.keys(keys);
        assert!(
            t.message().to_lowercase().contains("read-only"),
            "{keys}: {}",
            t.message()
        );
        assert!(!matches!(t.app.mode, Mode::Insert | Mode::Replace));
    }
    t.app.on_paste("00");
    assert_eq!(t.bytes(), b"abc");
}

#[test]
fn quit_with_changes_asks() {
    let mut t = setup(b"abc");
    t.keys("xq");
    assert_eq!(t.app.mode, Mode::Confirm);
    t.keys("n");
    assert!(!t.app.should_quit());
    assert_eq!(t.app.mode, Mode::Normal);
    t.keys("qy");
    assert!(t.app.should_quit());

    let mut t = setup(b"abc");
    t.keys("q");
    assert!(t.app.should_quit());
}

#[test]
fn force_quit_does_not() {
    let mut t = setup(b"abc");
    t.keys("x:q!<cr>");
    assert!(t.app.should_quit());
}

#[test]
fn write_and_quit() {
    let mut t = setup(b"abc");
    t.keys("x:wq<cr>");
    assert!(t.app.should_quit());
    assert_eq!(fs::read(&t.path).unwrap(), b"bc");
}

#[test]
fn save_warns_when_file_changed_on_disk() {
    let mut t = setup(b"abc");
    t.keys("x");
    fs::write(&t.path, b"someone else").unwrap();
    t.ctrl('s');
    assert_eq!(t.app.mode, Mode::Confirm);
    assert!(t.app.confirm_prompt().unwrap().contains("changed on disk"));
    t.keys("n");
    assert_eq!(fs::read(&t.path).unwrap(), b"someone else");
    assert!(t.app.doc.is_modified());
}

#[cfg(unix)]
#[test]
fn in_place_save_needs_confirmation() {
    let mut t = setup(b"abc");
    fs::hard_link(&t.path, t.path.with_extension("hard")).unwrap();
    t.keys("x");
    t.ctrl('s');
    assert!(t.app.confirm_prompt().unwrap().contains("undo history"));
    t.keys("y");
    assert_eq!(fs::read(&t.path).unwrap(), b"bc");
    assert!(!t.app.doc.is_modified());
}

#[test]
fn save_as_switches_file_and_asks_before_replacing() {
    let mut t = setup(b"abc");
    let other = t.path.with_file_name("other.bin");
    t.keys(&format!("x:w {}<cr>", other.display()));
    assert_eq!(fs::read(&other).unwrap(), b"bc");
    assert_eq!(fs::read(&t.path).unwrap(), b"abc");
    assert_eq!(t.app.path, other);
    let first = t.path.display().to_string();
    t.keys(&format!(":w {first}<cr>"));
    assert!(t.app.confirm_prompt().unwrap().contains("exists"));
    t.keys("n");
    assert_eq!(fs::read(&t.path).unwrap(), b"abc");
}

#[test]
fn goto_expression_moves_cursor() {
    let mut t = setup(&[0; 1000]);
    t.keys(":0x100+4*2<cr>");
    assert_eq!(t.app.cursor, 264);
    t.keys(":-8<cr>");
    assert_eq!(t.app.cursor, 256);
    t.keys(":wat<cr>");
    assert!(t.app.message().unwrap().error);
    assert_eq!(t.app.cursor, 256);
    let options = OpenOptions {
        offset: Some("end".into()),
        ..Default::default()
    };
    assert_eq!(setup_with(b"abc", options).app.cursor, 2);
}

#[test]
fn commands_change_settings() {
    let mut t = setup(b"abc");
    t.keys(":set uppercase true<cr>:theme nord<cr>:toggle-endian<cr>");
    assert!(t.app.config.layout.uppercase);
    assert_eq!(t.app.config.theme_name, "nord");
    assert_eq!(t.app.config.endian, hexru::inspect::Endian::Big);
    t.keys(":set columns 0<cr>");
    assert!(t.app.message().unwrap().error);
}

#[test]
fn the_automatic_theme_can_be_left_and_chosen_again() {
    let mut t = setup(b"abc");
    t.app.config.set_background(Background::Light);
    assert_eq!(t.app.config.theme_name, "catppuccin-latte");
    t.keys("T");
    assert_eq!(t.app.config.theme_name, "tokyo-night");
    t.command("theme nord");
    assert_eq!(t.app.config.theme_name, "nord");
    t.command("theme auto");
    assert_eq!(t.app.config.theme_name, "catppuccin-latte");
}

#[test]
fn search_moves_to_match() {
    let mut t = setup(b"..ab..ab..");
    t.keys("/\"ab\"<cr>");
    t.wait_for_search();
    assert_eq!(t.app.cursor, 2);
    t.keys("n");
    t.wait_for_search();
    assert_eq!(t.app.cursor, 6);
    t.keys("n");
    t.wait_for_search();
    assert_eq!(t.app.cursor, 2);
    assert!(t.message().contains("wrapped"));
    t.keys("N");
    t.wait_for_search();
    assert_eq!(t.app.cursor, 6);
    t.keys("/ffee<cr>");
    t.wait_for_search();
    assert_eq!(t.app.cursor, 6);
    assert!(t.message().contains("not found"));
    t.keys("/zz<cr>");
    assert!(t.app.message().unwrap().error);
}

#[test]
fn every_action_in_every_mode_does_not_panic() {
    let ways = [
        "",
        "i",
        "R",
        "v",
        ":",
        "/",
        "'",
        "s",
        "PALETTE",
        "i00<esc>q",
    ];
    for data in [&b""[..], b"x"] {
        for way in ways {
            for action in Action::all() {
                let mut t = setup(data);
                if way == "PALETTE" {
                    t.ctrl('p');
                } else {
                    t.keys(way);
                }
                t.app.dispatch(*action);
                t.keys("<esc>");
                t.app.tick();
                assert!(t.app.cursor <= t.app.doc.len());
            }
        }
    }
}

#[test]
fn read_error_becomes_message_and_keeps_edits() {
    let mut t = setup(&[7; 300_000]);
    t.keys("Rff<esc>");
    fs::OpenOptions::new()
        .write(true)
        .open(&t.path)
        .unwrap()
        .set_len(0)
        .unwrap();
    assert!(t.app.read_view(200_000, 16).is_none());
    assert!(t.app.message().unwrap().error);
    assert_eq!(t.app.doc.read(0, 1).unwrap(), b"\xff");
    assert!(t.app.doc.is_modified());
}

#[test]
fn view_follows_cursor_with_scrolloff() {
    let mut t = setup(&[0; 1600]);
    assert_eq!(t.app.top, 0);
    t.keys("G");
    assert_eq!(t.app.top, 1600 - 4 * 16);
    t.keys("gg");
    assert_eq!(t.app.top, 0);
    t.keys("jjj");
    // Four rows leave room for one row of scrolloff.
    assert_eq!(t.app.top, 16);
    // A new width realigns rows and keeps the cursor on screen.
    t.app.set_viewport(4, 8, Rect::default(), Rect::default());
    assert_eq!(t.app.top % 8, 0);
    assert!((t.app.top..t.app.top + 32).contains(&t.app.cursor));
}

#[test]
fn mouse_clicks_drags_and_scrolls() {
    let mut t = setup(&[0; 1600]);
    let mouse = |t: &mut T, kind, column, row| {
        let modifiers = KeyModifiers::NONE;
        t.app.on_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers,
        });
    };
    let left = MouseButton::Left;
    // Byte 9 sits after the group gap: 9 * 3 + 1.
    mouse(&mut t, MouseEventKind::Down(left), 10 + 28, 2);
    assert_eq!(t.app.cursor, 25);
    mouse(&mut t, MouseEventKind::Drag(left), 60 + 3, 3);
    assert_eq!(t.app.selection(), Some(25..36));
    mouse(&mut t, MouseEventKind::Down(left), 60, 1);
    assert_eq!((t.app.selection(), t.app.cursor), (None, 0));
    mouse(&mut t, MouseEventKind::ScrollDown, 60, 1);
    assert_eq!(t.app.top, 48);
    assert!(t.app.cursor >= 48);
    mouse(&mut t, MouseEventKind::Down(left), 0, 0);
}

#[test]
fn palette_runs_the_chosen_action() {
    let mut t = setup(b"abc");
    t.keys("x");
    t.ctrl('p');
    t.keys("undo");
    assert_eq!(t.app.palette_items()[0], Action::Undo);
    t.keys("<cr>");
    assert_eq!(t.bytes(), b"abc");
    assert_eq!(t.app.mode, Mode::Normal);
    t.keys("v");
    t.ctrl('p');
    t.keys("delete<cr>");
    assert_eq!(t.bytes(), b"bc");
}

#[test]
fn config_reload_reports_problems() {
    let mut t = setup(b"abc");
    let config = Config {
        endian: hexru::inspect::Endian::Big,
        ..Config::default()
    };
    t.app
        .apply_config(config, vec!["config line 3: bad".into(), "another".into()]);
    assert_eq!(t.app.config.endian, hexru::inspect::Endian::Big);
    assert!(t.message().contains("line 3") && t.message().contains("1 more"));
}

#[test]
fn saving_over_an_outside_change_uses_one_version() {
    let mut t = setup(&[b'A'; 200_000]);
    t.app.read_view(0, 100).unwrap();
    t.keys("Rff<esc>");
    fs::write(&t.path, vec![b'B'; 200_000]).unwrap();
    t.ctrl('s');
    let prompt = t.app.confirm_prompt().unwrap().to_string();
    assert!(prompt.contains("did not edit"), "{prompt}");
    t.keys("y");
    let saved = fs::read(&t.path).unwrap();
    assert_eq!(saved[0], 0xff);
    assert!(saved[1..].iter().all(|b| *b == b'B'));
}

#[test]
fn next_regex_match_skips_the_current_one() {
    let mut t = setup(b"\0\0hello world\0\0second\0");
    let mut visited = Vec::new();
    t.keys("//[ -~]{4,}/<cr>");
    for _ in 0..3 {
        t.wait_for_search();
        visited.push(t.app.cursor);
        t.keys("n");
    }
    assert_eq!(visited, [2, 15, 2]);
}

#[test]
fn read_errors_do_not_hide_other_errors() {
    let mut t = setup(&[7; 300_000]);
    fs::OpenOptions::new()
        .write(true)
        .open(&t.path)
        .unwrap()
        .set_len(0)
        .unwrap();
    t.keys(":wat<cr>");
    assert!(t.app.read_view(200_000, 16).is_none());
    assert!(t.message().contains("wat"), "{}", t.message());
}

#[test]
fn write_in_place_on_request() {
    let mut t = setup(b"abc");
    t.keys("Rff<esc>:w!<cr>");
    let prompt = t.app.confirm_prompt().expect("asks first");
    assert!(prompt.contains("undo history"), "{prompt}");
    t.keys("y");
    assert_eq!(fs::read(&t.path).unwrap(), b"\xffbc");
    t.keys("u");
    assert!(t.message().contains("Nothing to undo"));
}

#[test]
fn large_saves_announce_themselves_first() {
    let mut t = setup(b"");
    fs::File::create(&t.path)
        .unwrap()
        .set_len(65 << 20)
        .unwrap();
    t.app = App::open(&t.path, Config::default(), OpenOptions::default()).unwrap();
    t.keys("Rff<esc>:wq<cr>");
    assert!(t.message().contains("Saving"), "{}", t.message());
    assert!(t.app.doc.is_modified() && !t.app.should_quit());
    t.app.run_queued_save();
    assert!(!t.app.doc.is_modified() && t.app.should_quit());
}

#[test]
fn a_selection_copies_in_every_format() {
    for (copy, want, message) in [
        ("yy", "62 63 64", "Copied 3 bytes"),
        ("yt", "bcd", "Copied 3 bytes as text"),
        ("yc", "{ 0x62, 0x63, 0x64 }", "Copied 3 bytes as C array"),
    ] {
        for pane in ["", "<tab>"] {
            let mut t = setup(b"abcdef");
            t.keys(pane);
            t.keys("lvll");
            t.keys(copy);
            assert_eq!(t.app.mode, Mode::Normal, "{copy}");
            assert_eq!(t.message(), message);
            // Pasting as text shows exactly what was copied.
            t.keys("P");
            let pasted = String::from_utf8(t.bytes()).unwrap();
            assert_eq!(pasted, format!("a{want}bcdef"), "{copy}");
        }
    }
}

#[test]
fn a_typo_in_a_prompt_can_be_fixed_in_place() {
    let mut t = setup(b"..needle");
    t.keys("/\"nexdle\"<left><left><left><left><bs>e");
    assert_eq!(t.app.input(), "\"needle\"");
    t.keys("<cr>");
    t.wait_for_search();
    assert_eq!(t.app.cursor, 2);

    t.keys(":x0<home><del><end>x5<left><left><left><right>");
    assert_eq!(t.app.input(), "0x5");
    t.app.on_paste("0");
    assert_eq!(t.app.input(), "00x5");
    t.keys("<bs><cr>");
    assert_eq!(t.app.cursor, 5);
}

#[test]
fn prompt_editing_stops_at_the_ends_and_keeps_characters_whole() {
    let mut t = setup(b"abc");
    t.keys("/\u{e9}\u{4e16}<right><left><bs>");
    assert_eq!(t.app.input(), "\u{4e16}");
    t.keys("<left><bs>");
    assert_eq!(t.app.input(), "\u{4e16}", "nothing before the cursor");
    assert_eq!(t.app.mode, Mode::Search);
    t.keys("<end><del>");
    assert_eq!(t.app.input(), "\u{4e16}", "nothing after the cursor");
    t.keys("<bs><bs>");
    assert_eq!(t.app.mode, Mode::Normal, "an empty prompt closes");
}

fn remembering(state: &std::path::Path) -> OpenOptions {
    OpenOptions {
        state_dir: Some(state.to_path_buf()),
        ..Default::default()
    }
}

/// The one file in a state folder.
fn stored(state: &std::path::Path) -> PathBuf {
    let mut entries = fs::read_dir(state).unwrap();
    let path = entries.next().unwrap().unwrap().path();
    assert!(entries.next().is_none());
    path
}

impl T {
    fn reopen(&mut self, options: OpenOptions) {
        self.app = App::open(&self.path, Config::default(), options).unwrap();
        self.app
            .set_viewport(4, 16, Rect::default(), Rect::default());
    }
    fn marks(&self) -> Vec<(u64, &str)> {
        let marks = self.app.doc.marks.as_slice();
        marks.iter().map(|m| (m.offset, m.name.as_str())).collect()
    }
}

#[test]
fn m_toggles_and_brackets_jump() {
    let mut t = setup(&[0; 16]);
    for keys in ["]", "["] {
        t.keys(keys);
        assert_eq!(t.message(), "No bookmarks yet");
        assert!(t.app.message().unwrap().error);
    }
    t.keys(":2<cr>m:9<cr>m:0<cr>");
    assert_eq!(t.marks(), [(2, ""), (9, "")]);
    for (key, at, message) in [
        ("]", 2, ""),
        ("]", 9, ""),
        ("]", 2, "Bookmarks wrapped around"),
        ("[", 9, "Bookmarks wrapped around"),
        ("[", 2, ""),
    ] {
        t.keys(key);
        assert_eq!((t.app.cursor, t.message()), (at, message), "{key}");
    }
    t.keys("m");
    assert_eq!(t.marks(), [(9, "")]);
}

#[test]
fn brackets_extend_a_selection() {
    let mut t = setup(&[0; 16]);
    t.keys(":2<cr>m:9<cr>m:4<cr>v]");
    assert_eq!(t.app.selection(), Some(4..10));
    t.keys("[");
    assert_eq!((t.app.mode, t.app.selection()), (Mode::Visual, Some(2..5)));
    t.keys("m");
    assert_eq!(t.marks(), [(9, "")]);
}

#[test]
fn mark_command_names() {
    let mut t = setup(&[0; 16]);
    t.keys(":3<cr>:mark<cr>");
    assert_eq!(t.marks(), [(3, "")]);
    t.keys(":mark header<cr>");
    assert_eq!(t.marks(), [(3, "header")]);
    t.keys(":mark<cr>");
    assert_eq!(t.marks(), [(3, "header")]);
    t.keys(":mark a b<cr>");
    assert_eq!(t.marks(), [(3, "a b")]);
}

#[test]
fn empty_file_has_nothing_to_bookmark() {
    let mut t = setup(b"");
    for keys in ["m", ":mark x<cr>"] {
        t.keys(keys);
        assert!(t.app.message().is_some_and(|m| m.error), "{keys}");
        assert_eq!(t.marks(), []);
    }
}

#[test]
fn remembered_without_edits_at_once() {
    for readonly in [false, true] {
        let state = tempfile::tempdir().unwrap();
        let options = OpenOptions {
            readonly,
            ..remembering(state.path())
        };
        let mut t = setup_with(&[0; 16], options.clone());
        t.keys("llm");
        t.reopen(options.clone());
        assert_eq!(t.marks(), [(2, "")]);
        t.keys(":2<cr>:mark two<cr>");
        t.reopen(options.clone());
        assert_eq!(t.marks(), [(2, "two")]);
        t.keys(":2<cr>m");
        t.reopen(options);
        assert_eq!(t.marks(), []);
    }
}

#[test]
fn remembered_after_edits_only_on_save() {
    let state = tempfile::tempdir().unwrap();
    let mut t = setup_with(&[0; 16], remembering(state.path()));
    t.keys("llm0i41");
    assert_eq!(t.marks(), [(3, "")]);
    t.reopen(remembering(state.path()));
    assert_eq!(t.marks(), [(2, "")]);
    t.keys("i41<esc>");
    t.ctrl('s');
    t.reopen(remembering(state.path()));
    assert_eq!(t.marks(), [(3, "")]);
}

#[test]
fn save_as_remembers_for_the_new_file() {
    let state = tempfile::tempdir().unwrap();
    let mut t = setup_with(&[0; 16], remembering(state.path()));
    let other = t.path.with_file_name("other.bin");
    t.keys(&format!("llm:w {}<cr>", other.display()));
    let original = std::mem::replace(&mut t.path, other);
    t.reopen(remembering(state.path()));
    assert_eq!(t.marks(), [(2, "")]);
    // Writing over the first file without bookmarks forgets its old ones.
    t.keys(&format!(":2<cr>m:w {}<cr>y", original.display()));
    t.path = original;
    t.reopen(remembering(state.path()));
    assert_eq!(t.marks(), []);
}

#[test]
fn damaged_bookmarks_still_open() {
    let state = tempfile::tempdir().unwrap();
    let mut t = setup_with(&[0; 16], remembering(state.path()));
    t.keys("m");
    let saved = stored(state.path());
    fs::write(&saved, "nonsense [").unwrap();
    t.reopen(remembering(state.path()));
    let message = t.app.message().expect("says so");
    assert!(message.error, "{}", message.text);
    let name = saved.display().to_string();
    assert!(message.text.contains(&name), "{}", message.text);
    t.keys("lx");
    t.ctrl('s');
    assert_eq!(t.bytes().len(), 15);
    assert_eq!(fs::read_to_string(&saved).unwrap(), "nonsense [");
    t.keys("m");
    t.reopen(remembering(state.path()));
    assert_eq!(t.marks(), [(1, "")]);
}

/// The stored bookmark file of a new file, with its app and state folder.
fn stored_bookmarks() -> (tempfile::TempDir, T, PathBuf) {
    let state = tempfile::tempdir().unwrap();
    let mut t = setup_with(&[0; 16], remembering(state.path()));
    t.keys("m");
    let saved = stored(state.path());
    (state, t, saved)
}

fn with_suffix(path: &std::path::Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

#[test]
fn damaged_bookmarks_are_kept_aside() {
    // Adding a mark, and adding then removing one.
    for keys in ["m", "mm"] {
        let (state, mut t, saved) = stored_bookmarks();
        fs::write(&saved, "nonsense [").unwrap();
        t.reopen(remembering(state.path()));
        assert_eq!(fs::read_dir(state.path()).unwrap().count(), 1, "{keys}");
        t.keys(keys);
        let aside = with_suffix(&saved, ".bad");
        assert_eq!(fs::read_to_string(aside).unwrap(), "nonsense [", "{keys}");
        assert_eq!(saved.exists(), keys == "m");
    }
}

#[test]
fn an_earlier_bad_file_is_not_overwritten() {
    let (state, mut t, saved) = stored_bookmarks();
    for text in ["first [", "second [", "third ["] {
        fs::write(&saved, text).unwrap();
        t.reopen(remembering(state.path()));
        t.keys("m");
    }
    for (suffix, text) in [
        (".bad", "first ["),
        (".bad.2", "second ["),
        (".bad.3", "third ["),
    ] {
        let aside = with_suffix(&saved, suffix);
        assert_eq!(fs::read_to_string(aside).unwrap(), text);
    }
}

#[cfg(unix)]
fn set_mode(path: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn unreadable_bookmarks_are_kept_aside() {
    for keys in ["m", "mm"] {
        let (state, mut t, saved) = stored_bookmarks();
        let text = fs::read_to_string(&saved).unwrap();
        set_mode(&saved, 0);
        if fs::read(&saved).is_ok() {
            return; // Permissions do not stop this user.
        }
        t.reopen(remembering(state.path()));
        assert!(t.app.message().is_some_and(|m| m.error));
        t.keys(keys);
        let aside = with_suffix(&saved, ".bad");
        set_mode(&aside, 0o600);
        assert_eq!(fs::read_to_string(aside).unwrap(), text, "{keys}");
    }
}

#[cfg(unix)]
#[test]
fn bookmarks_that_cannot_be_moved_aside_are_left_alone() {
    let (state, mut t, saved) = stored_bookmarks();
    fs::write(&saved, "nonsense [").unwrap();
    t.reopen(remembering(state.path()));
    set_mode(state.path(), 0o500);
    if fs::File::create(state.path().join("probe")).is_ok() {
        return; // Permissions do not stop this user.
    }
    t.keys("m");
    let message = t.app.message().cloned();
    set_mode(state.path(), 0o700);
    let message = message.expect("says so");
    assert!(message.error, "{}", message.text);
    assert!(message.text.contains("move"), "{}", message.text);
    assert_eq!(fs::read_to_string(&saved).unwrap(), "nonsense [");
    // The next change tries again.
    t.keys("lm");
    let aside = with_suffix(&saved, ".bad");
    assert_eq!(fs::read_to_string(aside).unwrap(), "nonsense [");
}

#[test]
fn both_startup_problems_are_shown() {
    let (state, mut t, saved) = stored_bookmarks();
    fs::write(&saved, "nonsense [").unwrap();
    t.reopen(remembering(state.path()));
    let problems = vec!["config line 1: bad".to_string(), "another".to_string()];
    t.app.report_config_problems(problems.clone());
    let message = t.app.message().unwrap();
    assert!(message.error);
    assert!(
        message
            .text
            .starts_with("config line 1: bad (and 1 more); bookmarks: "),
        "{}",
        message.text
    );
    // A later reload says only what the config says.
    t.app.apply_config(Config::default(), problems);
    assert_eq!(t.message(), "config line 1: bad (and 1 more)");
}

#[test]
fn config_problems_show_alone_at_startup() {
    let mut t = setup(b"a");
    t.app.report_config_problems(Vec::new());
    assert_eq!(t.message(), "");
    t.app.report_config_problems(vec!["config: bad".into()]);
    assert_eq!(t.message(), "config: bad");
    assert!(t.app.message().unwrap().error);
}

#[test]
fn marks_past_the_end_are_hidden() {
    let state = tempfile::tempdir().unwrap();
    let mut t = setup_with(&[0; 16], remembering(state.path()));
    t.keys(":2<cr>m:4<cr>m:9<cr>m");
    let saved = fs::read_to_string(stored(state.path())).unwrap();
    fs::write(&t.path, [0; 4]).unwrap();
    t.reopen(remembering(state.path()));
    assert_eq!(t.marks(), [(2, "")]);
    t.keys("]");
    assert_eq!(fs::read_to_string(stored(state.path())).unwrap(), saved);
}

#[test]
fn failing_to_remember_is_said_once() {
    let dir = tempfile::tempdir().unwrap();
    let blocked = dir.path().join("file");
    fs::write(&blocked, b"").unwrap();
    let mut t = setup_with(&[0; 16], remembering(&blocked));
    t.keys("m");
    let message = t.message();
    assert!(
        message.starts_with("Cannot remember bookmarks: "),
        "{message}"
    );
    assert!(t.app.message().unwrap().error);
    t.keys("l");
    assert_eq!(t.message(), "");
}

#[test]
fn a_queued_save_remembers_when_it_runs() {
    let state = tempfile::tempdir().unwrap();
    let mut t = setup(b"");
    fs::File::create(&t.path)
        .unwrap()
        .set_len(65 << 20)
        .unwrap();
    t.reopen(remembering(state.path()));
    t.keys("Rff<esc>lm:w<cr>");
    assert_eq!(fs::read_dir(state.path()).unwrap().count(), 0);
    t.app.run_queued_save();
    t.reopen(remembering(state.path()));
    assert_eq!(t.marks(), [(2, "")]);
}

#[test]
fn bookmark_list_filters_and_jumps() {
    let mut t = setup(&[0; 16]);
    t.keys(":2<cr>:mark header<cr>:9<cr>:mark table<cr>:0<cr>");
    t.keys("'");
    assert_eq!(t.app.mode, Mode::Bookmarks);
    t.keys("tab<cr>");
    assert_eq!((t.app.cursor, t.app.mode), (9, Mode::Normal));
    // The filter also takes the hex offset, ignoring case.
    for (filter, want) in [("HEAD", 2), ("0x00000009", 9), ("00000002", 2), ("9", 9)] {
        t.keys(&format!(":0<cr>'{filter}<cr>"));
        assert_eq!(t.app.cursor, want, "{filter}");
    }
    t.keys(":0<cr>'zzz<cr>");
    assert_eq!((t.app.cursor, t.app.mode), (0, Mode::Normal), "no match");
}

#[test]
fn bookmark_list_opened_from_visual_extends_the_selection() {
    let mut t = setup(&[0; 16]);
    t.keys(":9<cr>m:4<cr>v'<cr>");
    assert_eq!((t.app.mode, t.app.selection()), (Mode::Visual, Some(4..10)));
    t.keys("'<esc>");
    assert_eq!((t.app.mode, t.app.selection()), (Mode::Visual, Some(4..10)));
}

#[test]
fn ctrl_d_deletes_the_chosen_bookmark() {
    let mut t = setup(&[0; 16]);
    t.keys(":2<cr>m:4<cr>m:9<cr>m'");
    t.app.on_key(KeyCode::Down.into());
    t.app.on_key(KeyCode::Down.into());
    t.app.on_key(KeyCode::Down.into());
    assert_eq!(t.app.list_index(), 2, "stops at the last");
    t.ctrl('d');
    assert_eq!(t.marks(), [(2, ""), (4, "")]);
    assert_eq!((t.app.mode, t.app.list_index()), (Mode::Bookmarks, 1));
    t.app.on_key(KeyCode::Up.into());
    t.ctrl('d');
    assert_eq!(t.marks(), [(4, "")]);
    t.ctrl('d');
    t.ctrl('d');
    assert_eq!(t.marks(), []);
    assert_eq!((t.app.mode, t.app.list_index()), (Mode::Bookmarks, 0));
    assert_eq!(t.app.input(), "");
    t.keys("<cr>");
    assert_eq!((t.app.mode, t.app.cursor), (Mode::Normal, 9));
}

#[test]
fn ctrl_d_deletes_only_what_the_filter_chose() {
    let state = tempfile::tempdir().unwrap();
    let mut t = setup_with(&[0; 16], remembering(state.path()));
    t.keys(":2<cr>:mark header<cr>:9<cr>:mark table<cr>'tab");
    t.ctrl('d');
    assert_eq!(t.marks(), [(2, "header")]);
    t.reopen(remembering(state.path()));
    assert_eq!(t.marks(), [(2, "header")], "forgotten at once");
    t.ctrl('p');
    t.ctrl('d');
    assert_eq!(t.marks(), [(2, "header")], "only in the bookmark list");
    assert_eq!(t.app.input(), "");
}

#[test]
fn page_keys_move_through_lists() {
    let mut t = setup(&[0; 32]);
    for offset in 0..25 {
        t.keys(&format!(":{offset}<cr>m"));
    }
    let palette = Action::all().len() - 1;
    for (open, last) in [("'", 24), ("palette", palette)] {
        if open == "palette" {
            t.keys("<esc>");
            t.ctrl('p');
        } else {
            t.keys(open);
        }
        let mut press = |code: KeyCode| {
            t.app.on_key(code.into());
            t.app.list_index()
        };
        assert_eq!(press(KeyCode::PageDown), 10, "{open}");
        for _ in 0..10 {
            press(KeyCode::PageDown);
        }
        assert_eq!(press(KeyCode::PageDown), last, "{open}");
        assert_eq!(press(KeyCode::PageUp), last - 10, "{open}");
        for _ in 0..10 {
            press(KeyCode::PageUp);
        }
        assert_eq!(press(KeyCode::PageUp), 0, "{open}");
    }
}

impl T {
    fn wait_for_strings(&mut self) {
        let began = Instant::now();
        while self.app.is_busy() {
            self.app.tick();
            assert!(began.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    /// The texts of the rows of the strings list.
    fn strings(&self) -> Vec<String> {
        (0..self.app.strings_len())
            .filter_map(|i| Some(self.app.string_item(i)?.text.clone()))
            .collect()
    }
    /// Opens the strings list, saying whether that started a scan.
    fn open_strings(&mut self) -> bool {
        self.keys("s");
        let rescanned = self.app.is_busy();
        self.wait_for_strings();
        rescanned
    }
}

const TEXTS: &[u8] = b"\x00hello\x00\x01world\x00\x02last words\x00";

#[test]
fn strings_list_filters_and_jumps() {
    let mut t = setup(TEXTS);
    t.keys("s");
    assert_eq!(t.app.mode, Mode::Strings);
    t.wait_for_strings();
    assert_eq!(t.strings(), ["hello", "world", "last words"]);
    t.keys("WORLD");
    assert_eq!(t.strings(), ["world"]);
    t.keys("<cr>");
    assert_eq!((t.app.cursor, t.app.mode), (8, Mode::Normal));
    t.keys("s");
    t.app.on_key(KeyCode::Down.into());
    t.app.on_key(KeyCode::Down.into());
    t.app.on_key(KeyCode::Down.into());
    assert_eq!(t.app.list_index(), 2, "stops at the last");
    t.keys("<cr>");
    assert_eq!(t.app.cursor, 15);
    t.keys("szzz<cr>");
    assert_eq!((t.app.cursor, t.app.mode), (15, Mode::Normal), "no match");
}

#[test]
fn editing_the_strings_filter_updates_the_rows() {
    let mut t = setup(TEXTS);
    t.open_strings();
    t.keys("wor");
    assert_eq!(t.strings(), ["world", "last words"]);
    t.keys("l");
    assert_eq!(t.strings(), ["world"]);
    t.keys("<bs>");
    assert_eq!(t.strings(), ["world", "last words"]);
    t.keys("<home>z");
    assert_eq!(t.strings(), [""; 0]);
    t.keys("<home><del>");
    assert_eq!(t.strings().len(), 2);
    t.ctrl('u');
    assert_eq!(t.strings().len(), 3);
    t.app.on_paste("LaSt");
    assert_eq!(t.strings(), ["last words"]);
}

#[test]
fn strings_list_opened_from_visual_extends_the_selection() {
    let mut t = setup(TEXTS);
    t.keys("vs");
    t.wait_for_strings();
    t.keys("world<cr>");
    assert_eq!((t.app.mode, t.app.selection()), (Mode::Visual, Some(0..9)));
}

#[test]
fn strings_are_rescanned_only_when_needed() {
    let mut t = setup(TEXTS);
    assert!(t.open_strings());
    t.keys("<esc>");
    assert!(!t.open_strings(), "unchanged");
    assert_eq!(t.strings().len(), 3);

    // An edit.
    t.keys("<esc>lRff<esc>");
    assert!(t.open_strings());
    assert_eq!(t.strings(), ["ello", "world", "last words"]);

    t.keys("<esc>:set min_string 6<cr>");
    assert!(t.open_strings());
    assert_eq!(t.strings(), ["last words"]);

    t.keys("<esc>e");
    assert!(t.open_strings());
    t.keys("<esc>");
    assert!(!t.open_strings());
}

#[test]
fn typing_a_filter_during_the_scan_works() {
    let mut data = b"early needle\0early other\0".to_vec();
    data.resize(3 << 20, 0);
    data.extend_from_slice(b"late other\0late needle\0");
    let mut t = setup(&data);
    t.keys("sneedle");
    assert!(t.app.is_busy());
    assert_eq!(t.app.strings_len(), 0);
    t.wait_for_strings();
    assert_eq!(t.strings(), ["early needle", "late needle"]);
}

#[test]
fn a_strings_scan_continues_while_the_list_is_closed() {
    let mut t = setup(TEXTS);
    t.keys("s<esc>");
    assert!(t.app.is_busy());
    assert_eq!(t.app.search_progress(), None);
    t.wait_for_strings();
    assert!(!t.open_strings());
    assert_eq!(t.strings().len(), 3);
}

#[test]
fn strings_end_within_the_document() {
    let mut t = setup(&b"some text\0".repeat(50));
    t.open_strings();
    t.keys("<esc>:10<cr>vG");
    t.keys("d");
    assert_eq!(t.app.doc.len(), 10);
    t.keys("s<cr>");
    assert_eq!(t.app.mode, Mode::Normal);
    assert!(t.app.cursor < 10);
    t.keys("s");
    t.wait_for_strings();
    assert_eq!(t.strings(), ["some text"]);
    for _ in 0..60 {
        t.app.on_key(KeyCode::Down.into());
    }
    t.keys("<cr>");
    assert_eq!((t.app.cursor, t.app.mode), (0, Mode::Normal));
}

#[test]
fn min_string_is_checked() {
    let mut t = setup(TEXTS);
    assert_eq!(t.app.config.min_string, 4);
    for bad in ["1", "256", "0", "-1", "many", ""] {
        t.keys(&format!(":set min_string {bad}<cr>"));
        assert!(t.message().starts_with("min_string: "), "{bad}");
        assert!(t.app.message().is_some_and(|m| m.error));
        assert_eq!(t.app.config.min_string, 4, "{bad}");
    }
    for good in [2, 255] {
        t.keys(&format!(":set min_string {good}<cr>"));
        assert_eq!((t.app.config.min_string, t.message()), (good, ""));
    }
    t.keys(":set columns 8<cr>");
    assert_eq!(
        t.app.config.layout.columns,
        hexru::config::Columns::Fixed(8)
    );
}

#[test]
fn saving_in_place_stops_the_strings_scan() {
    for command in [":w!<cr>y", ":w<cr>"] {
        let mut t = setup(TEXTS);
        t.keys("lRff<esc>s<esc>");
        assert!(t.app.is_busy());
        t.keys(command);
        assert!(!t.app.is_busy(), "{command}: {}", t.message());
        assert!(t.message().starts_with("Saved"), "{}", t.message());
        assert!(t.open_strings(), "partial results are not kept");
        assert_eq!(t.strings(), ["ello", "world", "last words"]);
    }
}

#[test]
fn complete_strings_outlive_a_save() {
    let mut t = setup(TEXTS);
    t.keys("lRff<esc>");
    t.open_strings();
    t.keys("<esc>:w<cr>");
    assert!(!t.open_strings());
}

#[test]
fn a_queued_save_restarts_the_open_strings_list() {
    let mut t = setup(TEXTS);
    fs::File::options()
        .write(true)
        .open(&t.path)
        .unwrap()
        .set_len(65 << 20)
        .unwrap();
    t.app = App::open(&t.path, Config::default(), OpenOptions::default()).unwrap();
    t.keys("lRff<esc>:w<cr>swor");
    assert!(t.app.run_queued_save());
    assert!(t.app.is_busy());
    t.wait_for_strings();
    assert_eq!(t.strings(), ["world", "last words"]);
}

#[test]
fn a_failed_strings_scan_says_so_and_is_retried() {
    let mut t = setup(&[65; 1000]);
    fs::File::options()
        .write(true)
        .open(&t.path)
        .unwrap()
        .set_len(0)
        .unwrap();
    assert!(t.open_strings());
    assert!(
        t.message().starts_with("Strings failed: "),
        "{}",
        t.message()
    );
    t.keys("<esc>");
    assert!(t.open_strings());
}

#[test]
#[ignore = "timing; run with --release"]
fn filtering_100k_strings_is_fast() {
    let mut data = Vec::new();
    for i in 0..100_000 {
        data.extend_from_slice(format!("{:-<200}{i}\0", "Entry ").as_bytes());
    }
    let mut t = setup(&data);
    t.open_strings();
    assert_eq!(t.app.strings_len(), 100_000);
    for key in ["9", "9", "9", "<bs>"] {
        let began = Instant::now();
        t.keys(key);
        let took = began.elapsed();
        assert!(took < Duration::from_millis(50), "{key}: {took:?}");
    }
}

/// Bytes that use every value about equally often.
fn noise(len: usize) -> Vec<u8> {
    let mut state = 1u64;
    let mut next = move || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 56) as u8
    };
    (0..len).map(|_| next()).collect()
}

impl T {
    /// Shows a minimap of `height` rows at column 80, beside the bytes.
    fn show_minimap(&mut self, height: u16) {
        self.app.set_minimap(Rect::new(80, 1, 3, height), true);
    }
    fn wait_for_minimap(&mut self) {
        let began = Instant::now();
        while self.app.is_busy() {
            self.app.tick();
            assert!(began.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn mouse(&mut self, kind: MouseEventKind, column: u16, row: u16) {
        self.app.on_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }
}

const PRESS: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
const DRAG: MouseEventKind = MouseEventKind::Drag(MouseButton::Left);
const RELEASE: MouseEventKind = MouseEventKind::Up(MouseButton::Left);

#[test]
fn clicking_the_minimap_jumps() {
    let mut t = setup(&[0; 1600]);
    t.show_minimap(4);
    t.mouse(PRESS, 80, 2);
    assert_eq!(t.app.cursor, 400);
    t.mouse(DRAG, 82, 4);
    assert_eq!((t.app.cursor, t.app.selection()), (1200, None));
    // Leaving the strip while dragging neither moves nor selects.
    t.mouse(DRAG, 60, 1);
    assert_eq!((t.app.cursor, t.app.selection()), (1200, None));
    t.mouse(RELEASE, 60, 1);
    t.keys("v");
    t.mouse(PRESS, 81, 1);
    assert_eq!((t.app.mode, t.app.cursor), (Mode::Normal, 0));
}

#[test]
fn a_selection_dragged_over_the_minimap_does_not_jump() {
    let mut t = setup(&[0; 1600]);
    t.show_minimap(4);
    t.mouse(PRESS, 80, 1);
    t.mouse(RELEASE, 80, 1);
    t.mouse(PRESS, 60, 1);
    t.mouse(DRAG, 63, 1);
    t.mouse(DRAG, 80, 4);
    assert_eq!(t.app.selection(), Some(0..4));
}

#[test]
fn a_popup_blocks_the_minimap_but_not_the_release() {
    let mut t = setup(&[0; 1600]);
    t.show_minimap(4);
    t.keys("s");
    t.mouse(PRESS, 80, 2);
    t.keys("<esc>");
    assert_eq!(t.app.cursor, 0);
    t.mouse(PRESS, 80, 2);
    t.keys("s");
    t.mouse(RELEASE, 80, 2);
    t.keys("<esc>");
    t.mouse(DRAG, 80, 4);
    assert_eq!(t.app.cursor, 400);
}

#[test]
fn minimap_refreshes_after_edits() {
    let mut t = setup(&[0; 4096]);
    assert!(!t.app.is_busy());
    t.show_minimap(4);
    assert!(t.app.is_busy());
    t.wait_for_minimap();
    assert_eq!(t.app.entropy_rows(), [Some(0.0); 4]);

    t.app.doc.overwrite(0, &noise(1024));
    assert!(t.app.is_busy());
    t.app.tick();
    assert_eq!(t.app.entropy_rows(), [Some(0.0); 4]);
    t.wait_for_minimap();
    assert!(t.app.entropy_rows()[0].is_some_and(|v| v > 7.2));
    assert_eq!(t.app.entropy_rows()[1..], [Some(0.0); 3]);
}

#[test]
fn a_height_change_restarts_the_minimap_at_once() {
    let mut t = setup(&[0; 4096]);
    t.show_minimap(4);
    t.wait_for_minimap();
    t.show_minimap(8);
    assert_eq!(t.app.entropy_rows(), [None; 8]);
    // Too soon after the last start for any other reason to measure again.
    t.app.tick();
    std::thread::sleep(Duration::from_millis(50));
    t.app.tick();
    assert_eq!(t.app.entropy_rows(), [Some(0.0); 8]);
}

#[test]
fn a_hidden_minimap_measures_nothing() {
    let mut t = setup(&[0; 4096]);
    t.show_minimap(4);
    t.app.tick();
    t.app.set_minimap(Rect::default(), false);
    assert!(!t.app.is_busy());
    std::thread::sleep(Duration::from_millis(250));
    t.app.tick();
    assert_eq!(t.app.entropy_rows(), [None; 4]);
    // The cancelled measurement is done again.
    t.show_minimap(4);
    t.wait_for_minimap();
    assert_eq!(t.app.entropy_rows(), [Some(0.0); 4]);
}

#[test]
fn a_failed_minimap_scan_is_not_repeated() {
    let mut t = setup(&[0; 4096]);
    fs::File::options()
        .write(true)
        .open(&t.path)
        .unwrap()
        .set_len(0)
        .unwrap();
    t.show_minimap(4);
    t.wait_for_minimap();
    assert_eq!(t.app.entropy_rows(), [None; 4]);
    assert_eq!(t.message(), "");
    std::thread::sleep(Duration::from_millis(250));
    t.app.tick();
    assert!(!t.app.is_busy());
    // The next change is measured again.
    t.app.doc.overwrite(0, b"x");
    assert!(t.app.is_busy());
}

#[test]
fn emptying_the_file_blanks_the_minimap() {
    let mut t = setup(b"ab");
    t.show_minimap(4);
    t.wait_for_minimap();
    t.keys("vld");
    t.wait_for_minimap();
    assert_eq!(t.app.entropy_rows(), [None; 4]);
}

#[test]
fn toggling_without_room_says_so() {
    let mut t = setup(b"abc");
    t.app.set_minimap(Rect::default(), false);
    for on in [true, false] {
        t.app.config.layout.minimap = on;
        t.keys("M");
        assert_eq!(t.message(), "The window is too narrow for the minimap");
        assert!(t.app.config.layout.minimap);
    }
    t.show_minimap(4);
    t.keys("M");
    assert_eq!((t.app.config.layout.minimap, t.message()), (false, ""));
    t.keys("M");
    assert!(t.app.config.layout.minimap);
}

#[test]
fn saving_in_place_restarts_the_minimap() {
    let mut t = setup(&[0; 4096]);
    t.show_minimap(4);
    t.keys("lRff<esc>");
    t.app.tick();
    // Long enough for the scan to finish, its results still waiting.
    std::thread::sleep(Duration::from_millis(250));
    t.keys(":w!<cr>y");
    assert!(t.message().starts_with("Saved"), "{}", t.message());
    t.app.tick();
    assert_eq!(
        t.app.entropy_rows(),
        [None; 4],
        "the old scan was cancelled"
    );
    t.wait_for_minimap();
    assert!(t.app.entropy_rows().iter().all(Option::is_some));
}

#[test]
fn an_outside_change_refreshes_the_strings_and_minimap() {
    let mut t = setup(&[TEXTS, &[0; 4096]].concat());
    t.show_minimap(4);
    t.wait_for_strings();
    assert!(t.open_strings());
    t.keys("<esc>");
    let before = t.app.entropy_rows().to_vec();
    // The same length, rewritten in place.
    let mut data = noise(TEXTS.len() + 4096);
    data[..8].copy_from_slice(b"changed\0");
    fs::write(&t.path, &data).unwrap();
    let later = std::time::SystemTime::now() + Duration::from_secs(10);
    let file = fs::File::options().write(true).open(&t.path).unwrap();
    file.set_modified(later).unwrap();
    t.ctrl('s');
    assert_eq!(t.app.mode, Mode::Confirm, "{}", t.message());
    t.keys("n");
    t.wait_for_minimap();
    assert!(before.iter().all(|v| v.is_some_and(|v| v < 1.0)));
    let after = t.app.entropy_rows();
    assert!(
        after.iter().all(|v| v.is_some_and(|v| v > 7.0)),
        "{after:?}"
    );
    assert!(t.open_strings());
    assert_eq!(t.strings().first().map(String::as_str), Some("changed"));
}

// --- Comparing ---

impl T {
    /// Writes a file beside the open one.
    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.path.with_file_name(name);
        fs::write(&path, data).unwrap();
        path
    }
    fn command(&mut self, line: &str) {
        self.keys(&format!(":{line}<cr>"));
    }
    fn compare(&mut self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.file(name, data);
        self.command(&format!("diff {}", path.display()));
        path
    }
    fn other(&self) -> Option<(&std::path::Path, i64)> {
        self.app.other().map(|o| (o.path.as_path(), o.shift))
    }
    fn failed(&self) -> bool {
        self.app.message().is_some_and(|m| m.error)
    }
    fn differs_anywhere(&self) -> bool {
        let pair = self.app.pair().unwrap();
        pair.differs(0..pair.len()).unwrap().contains(&true)
    }
}

const NO_COMPARISON: &str = "Nothing to compare with; use :diff PATH";

#[test]
fn diff_opens_and_closes_a_second_file() {
    let mut t = setup(b"abcdefgh");
    assert!(t.other().is_none() && t.app.pair().is_none());
    let one = t.compare("one.bin", b"abcdefgh");
    assert_eq!(t.other(), Some((one.as_path(), 0)));
    assert!(!t.differs_anywhere());
    t.command("shift 3");
    let two = t.compare("two.bin", b"abc");
    assert_eq!(t.other(), Some((two.as_path(), 0)));
    t.command("diff");
    assert!(t.other().is_none() && !t.failed());
    t.command("diff");
    assert_eq!(t.message(), NO_COMPARISON);
    assert!(t.failed());
}

#[test]
fn a_bad_second_file_changes_nothing() {
    let mut t = setup(b"abc");
    let dir = t.path.parent().unwrap().to_path_buf();
    for bad in [dir.join("missing.bin"), dir.clone()] {
        t.command(&format!("diff {}", bad.display()));
        assert!(t.failed());
        assert!(
            t.message().contains(&*bad.to_string_lossy()),
            "{}",
            t.message()
        );
        assert!(t.other().is_none());
    }
    let one = t.compare("one.bin", b"abc");
    t.command("shift 1");
    t.command(&format!("diff {}", dir.join("missing.bin").display()));
    assert_eq!(t.other(), Some((one.as_path(), 1)));
}

#[test]
fn shift_is_absolute_and_checked() {
    let mut t = setup(b"abcdefgh");
    t.command("shift 1");
    assert_eq!(t.message(), NO_COMPARISON);
    t.compare("one.bin", b"abcdefgh");
    for _ in 0..2 {
        t.command("shift 4");
        assert_eq!(t.other().unwrap().1, 4);
        assert_eq!(t.message(), "Shift +4");
    }
    t.command("shift -0x2");
    assert_eq!(t.message(), "Shift -2");
    t.command("shift end");
    assert_eq!(t.other().unwrap().1, 7);
    for bad in ["shift", "shift x"] {
        t.command(bad);
        assert!(t.failed(), "{bad}");
        assert_eq!(t.other().unwrap().1, 7);
    }
    for empty in ["shift 8", "shift -8"] {
        t.command(empty);
        assert_eq!(t.message(), "That shift leaves nothing to compare");
        assert_eq!(t.other().unwrap().1, 7);
    }
    // An empty file has nothing to compare at any shift.
    t.compare("empty.bin", b"");
    t.command("shift 100");
    assert_eq!(t.other().unwrap().1, 100);
}

#[test]
fn the_cursor_reaches_the_longer_files_end() {
    let mut t = setup(b"abcd");
    t.compare("long.bin", &[7; 40]);
    t.keys("G");
    assert_eq!(t.app.cursor, 39);
    t.command("0");
    t.command("end");
    assert_eq!(t.app.cursor, 39);
    t.command("50%");
    assert_eq!(t.app.cursor, 20);
    t.keys("G");
    t.command("diff");
    assert_eq!(t.app.cursor, 3);
}

#[test]
fn nothing_is_edited_past_the_end() {
    let mut t = setup(b"abcd");
    t.compare("long.bin", &[7; 40]);
    t.keys("yyG");
    for key in ["x", "p", "P"] {
        t.keys(key);
        assert_eq!(t.message(), "This is past the end of the file", "{key}");
        assert_eq!(t.bytes(), b"abcd");
        assert_eq!((t.app.cursor, t.app.doc.undo_depth()), (39, 0));
    }
    t.keys("yy");
    assert_eq!(t.message(), "Nothing to copy");
    t.keys("m");
    assert_eq!(t.message(), "Nothing to bookmark here");
    assert!(t.app.doc.marks.as_slice().is_empty());
    t.keys("i");
    assert_eq!(t.app.cursor, 4);
    t.keys("65<esc>");
    assert_eq!(t.bytes(), b"abcde");
}

#[test]
fn a_selection_reaching_past_the_end_edits_what_is_there() {
    let mut t = setup(b"abcd");
    t.compare("long.bin", &[7; 40]);
    t.keys("llvGx");
    assert_eq!(t.bytes(), b"ab");
    assert_eq!(t.app.cursor, 2);
}

#[test]
fn pasting_into_an_empty_left_file_works_only_at_its_start() {
    let mut t = setup(b"");
    t.compare("long.bin", &[7; 40]);
    t.keys("l");
    t.app.on_paste("41");
    assert_eq!(t.message(), "This is past the end of the file");
    assert_eq!(t.bytes(), b"");
    t.keys("h");
    t.app.on_paste("41");
    assert_eq!(t.bytes(), b"A");
}

#[test]
fn saving_over_the_compared_file_reloads_it() {
    for save in [":w<cr>", ":w!<cr>y"] {
        let mut t = setup(b"abcdefgh");
        t.command(&format!("diff {}", t.path.display()));
        t.keys("x");
        assert!(t.differs_anywhere(), "{save}");
        t.keys(save);
        assert_eq!(fs::read(&t.path).unwrap(), b"bcdefgh", "{save}");
        assert!(!t.differs_anywhere(), "{save}");
    }
}

#[test]
fn saving_under_the_compared_files_name_reloads_it() {
    let mut t = setup(b"abcdefgh");
    let other = t.compare("other.bin", &[7; 40]);
    t.keys("xG");
    t.command("shift 1");
    t.command(&format!("w {}", other.display()));
    t.keys("y");
    assert_eq!(fs::read(&other).unwrap(), t.bytes());
    assert_eq!(t.other(), Some((other.as_path(), 1)));
    assert_eq!(t.app.pair().unwrap().len(), t.app.doc.len());
    assert_eq!(t.app.cursor, t.app.doc.len() - 1);
}

#[test]
fn offset_may_lie_past_the_left_files_end() {
    let dir = tempfile::tempdir().unwrap();
    let long = dir.path().join("long.bin");
    fs::write(&long, [7; 40]).unwrap();
    let t = setup_with(
        b"abcd",
        OpenOptions {
            diff: Some(long),
            offset: Some("30".into()),
            ..OpenOptions::default()
        },
    );
    assert_eq!(t.app.cursor, 30);
}

#[cfg(unix)]
#[test]
fn saving_in_place_reloads_a_hard_link_to_the_file() {
    let mut t = setup(b"abcdefgh");
    let link = t.path.with_file_name("link.bin");
    fs::hard_link(&t.path, &link).unwrap();
    t.command(&format!("diff {}", link.display()));
    t.keys("x");
    assert!(t.differs_anywhere());
    // Writing in place is chosen for a file with hard links, and asked about.
    t.keys(":w<cr>y");
    assert_eq!(fs::read(&link).unwrap(), b"bcdefgh");
    assert!(!t.differs_anywhere());
    assert_eq!(t.app.pair().unwrap().len(), 7);
}

#[cfg(unix)]
#[test]
fn a_compared_file_that_cannot_be_reopened_ends_the_comparison() {
    let mut t = setup(b"abcdefgh");
    let link = t.path.with_file_name("link.bin");
    fs::hard_link(&t.path, &link).unwrap();
    t.command(&format!("diff {}", link.display()));
    fs::remove_file(&link).unwrap();
    // Another link, so that the file is still written in place.
    fs::hard_link(&t.path, t.path.with_file_name("kept.bin")).unwrap();
    t.keys("x:w<cr>y");
    assert_eq!(fs::read(&t.path).unwrap(), b"bcdefgh");
    assert!(t.failed());
    let wanted = format!(
        "Saved {}; comparison ended: cannot open {}: ",
        t.path.display(),
        link.display()
    );
    assert!(t.message().starts_with(&wanted), "{}", t.message());
    assert!(t.other().is_none());
}

#[cfg(unix)]
#[test]
fn a_failed_save_reloads_the_compared_file() {
    // Large enough for the save to wait, so the target can be spoilt first.
    let mut t = setup(&vec![0; 64 << 20]);
    let other = t.compare("other.bin", b"abc");
    fs::hard_link(&other, t.path.with_file_name("kept.bin")).unwrap();
    t.command(&format!("w {}", other.display()));
    t.keys("y");
    fs::remove_file(&other).unwrap();
    fs::create_dir(&other).unwrap();
    assert!(t.app.run_queued_save());
    // Reopening finds a directory, and the save error is what stays.
    let message = t.message();
    let wanted = "Save failed, your edits are kept: ";
    assert!(message.starts_with(wanted), "{message}");
    let ended = format!("; comparison ended: cannot open {}", other.display());
    assert!(message.contains(&ended), "{message}");
    assert!(t.failed());
    assert!(t.other().is_none());
}

/// Runs `work` on another thread, failing rather than waiting for ever.
#[cfg(unix)]
fn promptly(work: impl FnOnce() -> String + Send + 'static) -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(work()));
    rx.recv_timeout(Duration::from_secs(5))
        .expect("blocked opening a named pipe")
}

#[cfg(unix)]
#[test]
fn a_named_pipe_is_not_opened_to_compare_with() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join("pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(made.success());
    let wanted = format!("cannot open {}: it is a named pipe", pipe.display());

    let line = format!("diff {}", pipe.display());
    let said = promptly(move || {
        let mut t = setup(b"abc");
        t.command(&line);
        assert!(t.failed() && t.other().is_none());
        t.message().to_string()
    });
    assert_eq!(said, wanted);

    let said = promptly(move || {
        let t_dir = tempfile::tempdir().unwrap();
        let file = t_dir.path().join("f.bin");
        fs::write(&file, b"abc").unwrap();
        let options = OpenOptions {
            diff: Some(pipe),
            ..OpenOptions::default()
        };
        match App::open(&file, Config::default(), options) {
            Ok(_) => "opened".into(),
            Err(e) => format!("{e:#}"),
        }
    });
    assert_eq!(said, wanted);
}

#[test]
fn text_columns_are_only_given_up_while_comparing() {
    let mut t = setup(b"abc");
    t.keys("<tab>");
    t.app.set_text_shown(false);
    assert_eq!(t.app.pane, Pane::Text);
    t.compare("same.bin", b"abc");
    t.app.set_text_shown(false);
    assert_eq!(t.app.pane, Pane::Hex);
    // Ending the comparison frees the text pane at once.
    t.command("diff");
    t.keys("<tab>");
    assert_eq!((t.app.pane, t.message()), (Pane::Text, ""));
}

#[test]
fn the_right_side_is_read_at_the_shift() {
    let mut t = setup(b"abcdef");
    assert_eq!(t.app.read_other_view(0, 4), None);
    assert_eq!(t.app.differs(0..3), [false; 3]);
    t.compare("short.bin", b"abXd");
    assert_eq!(t.app.differs(1..6), [false, true, false, true, true]);
    t.command("shift -2");
    let cells = t.app.read_other_view(0, 8).unwrap();
    let want = [None, None, Some(b'a'), Some(b'b'), Some(b'X'), Some(b'd')];
    assert_eq!(cells, [&want[..], &[None, None]].concat());
    assert_eq!(t.app.read_other_view(100, 2), Some(vec![None, None]));
}

// --- Jumping between differences ---

impl T {
    /// Presses a jump or search key and waits for the result.
    fn jump(&mut self, key: &str) -> u64 {
        self.keys(key);
        self.wait_for_search();
        self.app.cursor
    }
}

const WRAPPED: &str = "Differences wrapped around";

#[test]
fn d_and_u_jump_between_runs() {
    let mut t = setup(&[0; 16]);
    let mut other = [0; 16];
    other[3..6].fill(1);
    other[10] = 1;
    t.compare("other.bin", &other);
    assert_eq!((t.jump("D"), t.message()), (3, ""));
    assert_eq!((t.jump("D"), t.message()), (10, ""));
    assert_eq!((t.jump("D"), t.message()), (3, WRAPPED));
    assert_eq!((t.jump("U"), t.message()), (10, WRAPPED));
    t.command("5");
    assert_eq!((t.jump("U"), t.message()), (3, ""));
}

#[test]
fn equal_files_have_no_differences() {
    let mut t = setup(b"abcdefgh");
    t.compare("same.bin", b"abcdefgh");
    t.keys("ll");
    for key in ["D", "U"] {
        assert_eq!((t.jump(key), t.message()), (2, "No differences"), "{key}");
        assert!(t.failed());
    }
}

#[test]
fn the_extra_tail_is_a_difference() {
    let mut t = setup(b"abcd");
    t.compare("long.bin", b"abcdefgh");
    assert_eq!(t.jump("D"), 4);
}

#[test]
fn jumping_needs_a_comparison() {
    let mut t = setup(b"abcd");
    for key in ["D", "U"] {
        t.keys(key);
        assert_eq!(t.message(), NO_COMPARISON, "{key}");
        assert!(t.failed() && t.app.search_progress().is_none());
    }
}

/// "ab" at 2 and 6, and one difference at 8.
fn searchable() -> T {
    let mut t = setup(b"..ab..ab..");
    t.compare("other.bin", b"..ab..ab!.");
    t
}

#[test]
fn jumping_keeps_the_search() {
    let mut t = searchable();
    assert_eq!(t.jump("/\"ab\"<cr>"), 2);
    assert_eq!(t.jump("D"), 8);
    assert_eq!(t.jump("n"), 2);
    assert!(t.message().contains("Search wrapped"));
}

#[test]
fn a_jump_and_a_search_replace_each_other() {
    let mut t = searchable();
    assert_eq!(t.jump("/\"ab\"<cr>"), 2);
    assert_eq!(t.jump("nD"), 8);
    assert_eq!(t.jump("Dn"), 2);
}

#[test]
fn a_running_jump_can_be_stopped() {
    let mut t = searchable();
    t.keys("D<esc>");
    assert_eq!(t.message(), "Search cancelled");
    let stops = [
        ("", ":shift 0<cr>"),
        ("", ":diff<cr>"),
        ("", "x"),
        ("", "i0<esc>"),
        ("x", "u"),
        ("yy", "p"),
        ("x", ":w<cr>"),
    ];
    for (before, stop) in stops {
        let mut t = searchable();
        t.keys(before);
        t.keys("D");
        assert!(t.app.search_progress().is_some());
        t.keys(stop);
        assert!(t.app.search_progress().is_none(), "{stop}");
        t.app.tick();
        assert_eq!(t.app.cursor, 0, "{stop}");
    }
}

#[test]
fn d_extends_a_selection() {
    let mut t = searchable();
    t.keys("lv");
    assert_eq!(t.jump("D"), 8);
    assert_eq!(t.app.selection(), Some(1..9));
    t.keys("<esc>lv");
    assert_eq!(t.jump("U"), 8);
    assert_eq!(t.app.selection(), Some(8..10));
}

#[test]
fn a_jump_that_cannot_read_says_so() {
    let mut t = setup(b"abcdefgh");
    let other = t.compare("other.bin", b"abcdefgh");
    fs::write(other, b"").unwrap();
    t.jump("D");
    assert!(
        t.message().starts_with("Comparing failed: "),
        "{}",
        t.message()
    );
    assert!(t.failed());
}

#[test]
fn typing_stops_a_jump_or_search_started_while_typing() {
    for action in [Action::NextDiff, Action::NextMatch] {
        let mut t = searchable();
        let keymap = &mut t.app.config.keymap;
        keymap.bind(Mode::Insert, "ctrl-n", Some(action)).unwrap();
        t.jump("/\"ab\"<cr>");
        t.keys("ggi<tab>");
        t.ctrl('n');
        assert!(t.app.search_progress().is_some());
        t.keys("zzz");
        t.wait_for_search();
        assert_eq!(t.app.cursor, 3, "{action:?}");
        t.keys("y");
        assert_eq!(t.bytes(), b"zzzy..ab..ab..", "{action:?}");
    }
}

#[test]
fn a_lone_run_under_the_cursor_is_found_again() {
    let mut t = searchable();
    t.command("8");
    for key in ["D", "U"] {
        assert_eq!((t.jump(key), t.message()), (8, WRAPPED), "{key}");
    }
}

#[test]
fn jumps_start_past_the_left_files_end() {
    let mut t = setup(b"abcd");
    t.compare("long.bin", b"aXcdefgh");
    t.command("6");
    assert_eq!((t.jump("D"), t.message()), (1, WRAPPED));
    t.command("6");
    assert_eq!((t.jump("U"), t.message()), (4, ""));
}

#[test]
fn asking_to_save_over_an_outside_change_stops_a_jump() {
    let mut t = searchable();
    fs::write(&t.path, b"changed outside").unwrap();
    t.keys("D");
    t.ctrl('s');
    assert!(t.app.confirm_prompt().is_some());
    assert!(t.app.search_progress().is_none());
}

/// Height 4 over 4096 bytes: 1 KiB a row. The second file differs at 3000.
fn marked() -> T {
    let mut t = setup(&[0; 4096]);
    let mut data = [0; 4096];
    data[3000] = 1;
    t.compare("other", &data);
    t.show_minimap(4);
    t.wait_for_minimap();
    t
}

const THIRD_ROW: [bool; 4] = [false, false, true, false];

impl T {
    /// Checks that marking begins without waiting for the restart delay.
    fn marks_at_once(&mut self, want: [bool; 4]) {
        assert_eq!(self.app.diff_rows(), [false; 4], "old marks remain");
        assert!(self.app.is_busy());
        self.app.tick();
        std::thread::sleep(Duration::from_millis(50));
        self.app.tick();
        assert_eq!(self.app.diff_rows(), want);
    }
}

#[test]
fn marks_follow_edits_and_shifts() {
    let mut t = marked();
    assert_eq!(t.app.diff_rows(), THIRD_ROW);
    t.app.doc.overwrite(3000, &[1]);
    assert!(t.app.is_busy());
    assert_eq!(t.app.diff_rows(), THIRD_ROW);
    t.wait_for_minimap();
    assert_eq!(t.app.diff_rows(), [false; 4]);

    // The last byte has no partner, and 3001 meets the one.
    t.command("shift 1");
    t.marks_at_once([false, false, true, true]);
    // A third file differing in the first row, compared without a shift.
    let mut data = [0; 4096];
    (data[0], data[3000]) = (1, 1);
    t.compare("third", &data);
    t.marks_at_once([true, false, false, false]);

    t.command("diff");
    assert_eq!(t.app.diff_rows(), [false; 4]);
    t.wait_for_minimap();
    assert_eq!(t.app.diff_rows(), [false; 4]);
}

#[test]
fn a_new_height_marks_at_once() {
    let mut t = marked();
    t.show_minimap(8);
    assert_eq!(t.app.diff_rows(), [false; 8]);
    t.app.tick();
    std::thread::sleep(Duration::from_millis(50));
    t.app.tick();
    let rows: Vec<bool> = (0..8).map(|row| row == 5).collect();
    assert_eq!(t.app.diff_rows(), rows);
}

#[test]
fn saving_in_place_restarts_the_marks() {
    let mut t = setup(&[0; 4096]);
    let path = t.path.clone();
    t.command(&format!("diff {}", path.display()));
    t.show_minimap(4);
    t.keys("lRff<esc>");
    t.wait_for_minimap();
    assert_eq!(t.app.diff_rows(), [true, false, false, false]);
    t.keys(":w!<cr>y");
    assert!(t.message().starts_with("Saved"), "{}", t.message());
    assert_eq!(t.app.diff_rows(), [false; 4]);
    assert!(t.app.is_busy());
    t.wait_for_minimap();
    assert_eq!(t.app.diff_rows(), [false; 4]);
}

#[test]
fn hiding_the_minimap_stops_marking_until_it_is_back() {
    let mut t = marked();
    t.command("shift 1");
    t.app.tick();
    t.app.set_minimap(Rect::default(), false);
    assert!(!t.app.is_busy());
    t.show_minimap(4);
    t.wait_for_minimap();
    assert_eq!(t.app.diff_rows(), [false, false, true, true]);
}

const MARKING_FAILED: &str = "Comparing for the minimap failed: ";

/// Two files whose second marked row cannot be read.
fn unreadable_marks() -> T {
    let mut t = setup(&[0; 4096]);
    let other = t.compare("other", &[0; 4096]);
    let file = fs::File::options().write(true).open(other).unwrap();
    file.set_len(0).unwrap();
    // The first row is marked without reading before the second fails.
    t.command("shift -1024");
    t.show_minimap(4);
    t
}

#[test]
fn a_failed_marking_scan_leaves_no_marks_and_is_not_repeated() {
    let mut t = unreadable_marks();
    t.wait_for_minimap();
    assert_eq!(t.app.diff_rows(), [false; 4]);
    assert!(t.failed());
    assert!(t.message().starts_with(MARKING_FAILED), "{}", t.message());
    std::thread::sleep(Duration::from_millis(250));
    t.app.tick();
    assert!(!t.app.is_busy());
    // Typing marks again, and says nothing the second time.
    t.keys("l");
    t.app.doc.overwrite(0, &[0]);
    assert!(t.app.is_busy());
    t.wait_for_minimap();
    assert_eq!(t.message(), "");
    // Another shift is news.
    t.command("shift -512");
    t.wait_for_minimap();
    assert!(t.message().starts_with(MARKING_FAILED), "{}", t.message());
    // So is another second file.
    let other = t.compare("third", &[0; 4096]);
    let file = fs::File::options().write(true).open(other).unwrap();
    file.set_len(0).unwrap();
    t.command("shift -1024");
    t.wait_for_minimap();
    assert!(t.message().starts_with(MARKING_FAILED), "{}", t.message());
}

#[test]
fn a_failed_marking_scan_does_not_replace_an_error() {
    let mut t = unreadable_marks();
    t.command("nonsense");
    let shown = t.message().to_string();
    assert!(t.failed());
    t.wait_for_minimap();
    assert_eq!(t.message(), shown);
    // It is said once there is room for it.
    t.keys("l");
    t.app.doc.overwrite(0, &[0]);
    t.wait_for_minimap();
    assert!(t.message().starts_with(MARKING_FAILED), "{}", t.message());
}

#[test]
fn rows_past_the_left_end_lose_their_entropy() {
    let mut t = setup(&[0; 100]);
    t.show_minimap(4);
    t.wait_for_minimap();
    t.compare("longer", &[0; 1600]);
    t.wait_for_minimap();
    assert_eq!(t.app.entropy_rows(), [Some(0.0), None, None, None]);
}

#[test]
fn clicking_the_minimap_uses_the_longer_file() {
    let mut t = setup(&[0; 100]);
    t.compare("longer", &[0; 1600]);
    t.show_minimap(4);
    t.mouse(PRESS, 80, 4);
    assert_eq!(t.app.cursor, 1200);
}

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// A PNG of chunks with a zero checksum.
fn png(chunks: &[(&str, &[u8])]) -> Vec<u8> {
    let mut png = PNG_SIGNATURE.to_vec();
    for (kind, data) in chunks {
        png.extend((data.len() as u32).to_be_bytes());
        png.extend(kind.as_bytes());
        png.extend(*data);
        png.extend([0; 4]);
    }
    png
}

fn small_png() -> Vec<u8> {
    png(&[("IDAT", &[1, 2, 3, 4]), ("IEND", &[])])
}

/// Its first chunk claims more bytes than there are.
fn damaged_png() -> Vec<u8> {
    let mut data = small_png();
    data[11] = 200;
    data
}

fn templates_in(folder: &std::path::Path) -> OpenOptions {
    OpenOptions {
        templates: Some(folder.to_path_buf()),
        ..Default::default()
    }
}

/// A user template for files starting `MY`, with one field for each name.
fn mine(names: &[&str]) -> String {
    let fields = names
        .iter()
        .map(|n| format!("{{ name = \"{n}\", type = \"u8\" }}"));
    format!(
        "match = [{{ bytes = \"4d 59\" }}]\nfields = [{}]\n",
        fields.collect::<Vec<_>>().join(", ")
    )
}

/// What a first run of the built-in PNG template finds in `data`.
fn fresh_fields(data: &[u8]) -> Fields {
    let mut t = setup(data);
    t.command("template png");
    t.wait_for_template();
    t.app.fields().unwrap().clone()
}

impl T {
    fn wait_for_template(&mut self) {
        let began = Instant::now();
        while self.app.is_busy() {
            self.app.tick();
            assert!(began.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn names(&self) -> Vec<String> {
        let items = self.app.fields().map_or(&[][..], Fields::items);
        items.iter().map(|f| f.name.clone()).collect()
    }
}

#[test]
fn a_matching_file_gets_its_template() {
    let mut t = setup(&small_png());
    assert_eq!(t.app.template_name(), Some("png"));
    // The run only starts with the first tick.
    assert!(t.app.fields().is_none() && t.app.is_busy());
    t.wait_for_template();
    assert!(t.app.fields().is_some());
    assert_eq!(t.message(), "");
    let at = t.app.field_at_cursor().unwrap();
    assert_eq!(t.app.fields().unwrap().path(at), "signature");

    let config = Config {
        auto_template: false,
        ..Config::default()
    };
    t.app = App::open(&t.path, config, OpenOptions::default()).unwrap();
    assert!(!t.app.is_busy());
    t.app.tick();
    assert_eq!(t.app.template_name(), None);
    assert!(t.app.fields().is_none() && t.app.field_at_cursor().is_none());
}

#[test]
fn template_command() {
    let mut t = setup(&small_png());
    t.wait_for_template();
    t.command("template zip");
    // Another template's fields go at once.
    assert_eq!(t.app.template_name(), Some("zip"));
    assert!(t.app.fields().is_none());
    t.wait_for_template();
    // A choice by hand outlasts a reload.
    t.app.reload_templates();
    assert_eq!(t.app.template_name(), Some("zip"));

    t.command("template off");
    assert_eq!(t.app.template_name(), None);
    assert!(t.app.fields().is_none() && !t.app.is_busy());
    t.app.reload_templates();
    assert_eq!(t.app.template_name(), None);

    t.command("template auto");
    assert_eq!(t.app.template_name(), Some("png"));
    for unknown in ["template nope", "template"] {
        t.command(unknown);
        assert!(t.failed(), "{unknown}");
        assert_eq!(t.message(), "Templates: elf, png, zip", "{unknown}");
        assert_eq!(t.app.template_name(), Some("png"));
    }

    // `auto` asks by content, whatever the setting.
    t.command("set auto_template false");
    t.command("template off");
    t.command("template auto");
    assert_eq!(t.app.template_name(), Some("png"));

    let saved = t.path.with_file_name("other.bin");
    t.command("template zip");
    t.command(&format!("w {}", saved.display()));
    assert_eq!(t.app.template_name(), Some("zip"));

    let mut t = setup(b"plain");
    t.command("template auto");
    assert!(t.failed());
    assert_eq!(t.message(), "No template fits this file");
    assert_eq!(t.app.template_name(), None);
}

#[test]
fn template_commands_read_the_folder_again() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("templates");
    let mut t = setup_with(b"MYab", templates_in(&folder));
    assert_eq!(t.app.template_name(), None);
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("mine.toml"), mine(&["a"])).unwrap();
    // A user's template by a command's name does not hide the command.
    fs::write(folder.join("off.toml"), mine(&["b"])).unwrap();
    fs::write(folder.join("bad.toml"), "endian = \"big\"\nbogus = 1\n").unwrap();
    t.command("template mine");
    assert_eq!(t.app.template_name(), Some("mine"));
    assert!(t.message().starts_with("bad line 2: "), "{}", t.message());
    t.command("template off");
    assert_eq!(t.app.template_name(), None);
    t.command("template nope");
    assert!(t.message().starts_with("bad line 2: "), "{}", t.message());
    let names = "; Templates: mine, off, elf, png, zip";
    assert!(t.message().ends_with(names), "{}", t.message());
}

#[test]
fn a_users_mistakes_are_reported_on_opening() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("bad.toml"), "endian = \"big\"\nbogus = 1\n").unwrap();
    fs::write(dir.path().join("worse.toml"), "bogus = 1\n").unwrap();
    let mut t = setup_with(b"abc", templates_in(dir.path()));
    let message = t.message();
    assert!(message.starts_with("bad line 2: "), "{message}");
    assert!(message.ends_with(" more)"), "{message}");
    t.app
        .report_config_problems(vec!["config line 1: no".into()]);
    let message = t.message();
    assert!(
        message.starts_with("config line 1: no; bad line 2: "),
        "{message}"
    );
}

#[test]
fn fields_follow_edits() {
    let data = png(&[("IDAT", &[1, 2, 3, 4]), ("tEXt", b"a\0b"), ("IEND", &[])]);
    let mut t = setup(&data);
    t.wait_for_template();
    let first = t.app.fields().unwrap().clone();
    assert_eq!(first, fresh_fields(&data));

    // A shorter length, then bytes before every field, then both undone.
    for keys in ["11lR02<esc>", "ggi0000<esc>", "u", "u"] {
        let before = t.app.fields().unwrap().clone();
        t.keys(keys);
        assert!(t.app.is_busy(), "{keys}");
        assert_eq!(t.app.fields(), Some(&before), "{keys}");
        t.app.tick();
        assert!(t.app.fields().is_some(), "{keys}");
        t.wait_for_template();
        assert_eq!(t.app.fields(), Some(&fresh_fields(&t.bytes())), "{keys}");
    }
    assert_eq!(t.app.fields(), Some(&first));
}

#[test]
fn reloading_replaces_the_template_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mine.toml");
    fs::write(&file, mine(&["a"])).unwrap();
    let mut t = setup_with(b"MYab", templates_in(dir.path()));
    assert_eq!(t.app.template_name(), Some("mine"));
    t.wait_for_template();
    assert_eq!(t.names(), ["a"]);
    // Nothing changed, so nothing is run.
    t.app.reload_templates();
    assert!(!t.app.is_busy());

    fs::write(&file, mine(&["a", "b"])).unwrap();
    t.app.reload_templates();
    assert_eq!(t.names(), ["a"]);
    t.wait_for_template();
    assert_eq!(t.names(), ["a", "b"]);

    fs::write(&file, "endian = \"big\"\nbogus = 1\n").unwrap();
    t.app.reload_templates();
    assert!(t.failed());
    assert!(t.message().starts_with("mine line 2: "), "{}", t.message());
    assert_eq!(t.app.template_name(), Some("mine"));
    assert_eq!(t.names(), ["a", "b"]);

    fs::remove_file(&file).unwrap();
    t.keys("l");
    t.app.reload_templates();
    assert_eq!(t.message(), "mine: the template is gone");
    assert_eq!(t.app.template_name(), None);
    assert!(t.app.fields().is_none() && !t.app.is_busy());
}

#[test]
fn a_reload_matches_again_unless_chosen_by_hand() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mine.toml");
    let mut t = setup_with(b"MYab", templates_in(dir.path()));
    fs::write(&file, mine(&["a"])).unwrap();
    t.app.reload_templates();
    assert_eq!(t.app.template_name(), Some("mine"));
    fs::write(&file, mine(&["a"]).replace("4d 59", "00")).unwrap();
    t.app.reload_templates();
    assert_eq!(t.app.template_name(), None);
    assert_eq!(t.message(), "mine: no longer fits this file");

    // With the setting off, a reload matches nothing by itself.
    t.command("set auto_template false");
    fs::write(&file, mine(&["a"])).unwrap();
    t.app.reload_templates();
    assert_eq!(t.app.template_name(), None);
}

#[test]
fn a_failure_is_said_once() {
    let mut t = setup(&damaged_png());
    t.command("theme nope");
    let other = t.message().to_string();
    t.wait_for_template();
    assert_eq!(t.message(), other);
    assert!(t.app.fields().unwrap().problem().is_some());

    // Not said yet, so the next run says it.
    t.keys("$Rff<esc>");
    t.wait_for_template();
    assert!(t.failed());
    assert!(t.message().starts_with("png line "), "{}", t.message());

    t.keys("Ree<esc>");
    t.wait_for_template();
    assert_eq!(t.message(), "");

    t.command("template png");
    t.wait_for_template();
    assert!(t.message().starts_with("png line "), "{}", t.message());
}

#[test]
fn an_unreadable_file_keeps_no_fields() {
    let mut t = setup(&small_png());
    fs::File::options()
        .write(true)
        .open(&t.path)
        .unwrap()
        .set_len(0)
        .unwrap();
    t.wait_for_template();
    assert!(t.app.fields().is_none());
    assert!(
        t.message().starts_with("png: cannot read the file: "),
        "{}",
        t.message()
    );
    t.keys("l");
    t.wait_for_template();
    assert_eq!(t.message(), "");
}

#[test]
fn saving_restarts_an_unfinished_run() {
    let mut t = setup(&small_png());
    t.app.tick();
    assert!(t.app.is_busy());
    let saved = t.path.with_file_name("saved.bin");
    t.command(&format!("w {}", saved.display()));
    assert!(t.app.is_busy());
    t.wait_for_template();
    assert_eq!(t.app.fields(), Some(&fresh_fields(&small_png())));
}

/// A PNG that was given its template, then lost its signature.
fn png_without_signature() -> T {
    let mut t = setup(&small_png());
    t.wait_for_template();
    t.keys("Rff<esc>");
    t.wait_for_template();
    t
}

#[test]
fn commands_do_not_match_by_content_again() {
    for line in ["template", "template nope"] {
        let mut t = png_without_signature();
        t.command(line);
        assert_eq!(t.message(), "Templates: elf, png, zip", "{line}");
        assert_eq!(t.app.template_name(), Some("png"), "{line}");
        assert!(t.app.fields().is_some(), "{line}");
    }
    for (line, name) in [("template off", None), ("template zip", Some("zip"))] {
        let mut t = png_without_signature();
        t.command(line);
        assert_eq!(t.message(), "", "{line}");
        assert_eq!(t.app.template_name(), name, "{line}");
    }
    let mut t = png_without_signature();
    t.command("template auto");
    assert_eq!(t.message(), "No template fits this file");
    assert_eq!(t.app.template_name(), None);
}

#[test]
fn a_command_that_removes_a_deleted_template_says_nothing_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mine.toml");
    for (line, said) in [
        ("template off", ""),
        ("template png", ""),
        (
            "template",
            "mine: the template is gone; Templates: elf, png, zip",
        ),
    ] {
        fs::write(&file, mine(&["a"])).unwrap();
        let mut t = setup_with(b"MYab", templates_in(dir.path()));
        fs::remove_file(&file).unwrap();
        t.command(line);
        assert_eq!(t.message(), said, "{line}");
        assert_ne!(t.app.template_name(), Some("mine"), "{line}");
    }
}

#[test]
fn a_reload_without_mistakes_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mine.toml");
    fs::write(&file, "bogus = 1\n").unwrap();
    let mut t = setup_with(b"MYab", templates_in(dir.path()));
    assert!(t.failed());
    fs::write(&file, mine(&["a"])).unwrap();
    t.app.reload_templates();
    assert_eq!(t.message(), "Templates reloaded");
    assert!(!t.failed());
}

#[test]
fn changes_on_disk_hide_no_mistake() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mine.toml");
    let mut t = setup_with(b"MYab", templates_in(dir.path()));
    let config = |problems: &[&str]| {
        let problems = problems.iter().map(|p| p.to_string()).collect();
        Some((Config::default(), problems))
    };

    fs::write(&file, "bogus = 1\n").unwrap();
    t.app.apply_changes(true, config(&[]));
    assert!(t.failed());
    assert!(t.message().starts_with("mine line 1: "), "{}", t.message());
    t.app.apply_changes(true, config(&["config line 1: no"]));
    let message = t.message();
    assert!(message.starts_with("mine line 1: "), "{message}");
    assert!(message.ends_with("; config line 1: no"), "{message}");

    fs::write(&file, mine(&["a"])).unwrap();
    t.app.apply_changes(true, config(&["config line 1: no"]));
    assert_eq!(t.message(), "config line 1: no");
    t.app.apply_changes(true, config(&[]));
    assert_eq!(t.message(), "Config reloaded");
    t.app.apply_changes(true, None);
    assert_eq!(t.message(), "Templates reloaded");
}

// --- The field list ---

impl T {
    /// The paths of the listed fields.
    fn rows(&self) -> Vec<String> {
        let Some(fields) = self.app.fields() else {
            return Vec::new();
        };
        let rows = self.app.field_rows().iter();
        rows.map(|&i| fields.path(i)).collect()
    }
    fn chosen(&self) -> String {
        let rows = self.rows();
        rows.get(self.app.list_index()).cloned().unwrap_or_default()
    }
    fn down(&mut self, times: usize) {
        for _ in 0..times {
            self.app.on_key(KeyCode::Down.into());
        }
    }
}

/// `small_png` with its fields read and the cursor at `offset`.
fn png_at(offset: u64) -> T {
    let mut t = setup(&small_png());
    t.wait_for_template();
    t.command(&offset.to_string());
    t
}

const FIRST_CHUNK: [&str; 8] = [
    "signature",
    "chunks",
    "chunks[0]",
    "chunks[0].length",
    "chunks[0].type",
    "chunks[0].data",
    "chunks[0].crc",
    "chunks[1]",
];

#[test]
fn t_opens_on_the_field_under_the_cursor() {
    let mut t = png_at(17);
    t.keys("t");
    assert_eq!(t.app.mode, Mode::Fields);
    assert_eq!(t.rows(), FIRST_CHUNK);
    assert_eq!(t.chosen(), "chunks[0].data");
    let fields = t.app.fields().unwrap();
    let unfolded: Vec<bool> = t
        .app
        .field_rows()
        .iter()
        .filter(|&&i| fields.items()[i as usize].group)
        .map(|&i| t.app.is_unfolded(i))
        .collect();
    assert_eq!(unfolded, [true, true, false]);
    t.keys("<esc>");
    assert_eq!((t.app.mode, t.app.cursor), (Mode::Normal, 17));

    // Outside all fields.
    let mut data = small_png();
    data.extend(b"zz");
    let mut t = setup(&data);
    t.wait_for_template();
    t.keys("Gt");
    assert_eq!(t.rows(), ["signature", "chunks"]);
    assert_eq!(t.app.list_index(), 0);

    // `y t` still copies.
    t.keys("<esc>ggyt");
    assert_eq!(t.app.mode, Mode::Normal);
}

#[test]
fn tab_folds_and_unfolds() {
    let mut t = png_at(17);
    t.keys("t");
    t.down(2);
    assert_eq!(t.chosen(), "chunks[1]");
    t.keys("<tab>");
    assert_eq!(t.rows().len(), 12);
    assert_eq!(t.rows()[8], "chunks[1].length");
    assert_eq!(t.chosen(), "chunks[1]");
    t.keys("<tab>");
    assert_eq!(t.rows(), FIRST_CHUNK);
    assert_eq!(t.chosen(), "chunks[1]");

    // A plain field.
    t.keys("<esc>ggt<tab>");
    assert_eq!(t.rows(), FIRST_CHUNK);
    assert_eq!(t.chosen(), "signature");
    assert_eq!(t.app.mode, Mode::Fields);
}

#[test]
fn filtering_lists_paths() {
    let mut t = png_at(0);
    t.keys("tlength");
    assert_eq!(t.rows(), ["chunks[0].length", "chunks[1].length"]);
    t.ctrl('u');
    assert_eq!(t.rows(), ["signature", "chunks"]);
    // By value, ignoring case.
    t.keys("idat");
    assert_eq!(t.rows(), ["chunks[0]", "chunks[0].type"]);
    // Folding is not seen while filtering, so `tab` leaves it alone.
    t.keys("<tab>");
    t.ctrl('u');
    assert_eq!(t.rows(), ["signature", "chunks"]);
    t.app.on_paste("crc\nlength");
    assert_eq!(t.rows(), ["chunks[0].crc", "chunks[1].crc"]);
    t.keys("zz<cr>");
    assert_eq!((t.app.mode, t.app.cursor), (Mode::Normal, 0));
}

#[test]
fn enter_jumps() {
    let mut t = png_at(0);
    t.keys("tcrc<cr>");
    assert_eq!((t.app.mode, t.app.cursor), (Mode::Normal, 20));
    // To a group's start.
    t.keys("ggt");
    t.down(1);
    t.keys("<cr>");
    assert_eq!((t.app.mode, t.app.cursor), (Mode::Normal, 8));

    t.keys("ggvtcrc");
    t.keys("<cr>");
    assert_eq!((t.app.mode, t.app.selection()), (Mode::Visual, Some(0..21)));

    // A cut field may start at the end of the file.
    let mut t = setup(b"\x89PNG\r\n\x1a\n\0\0\0\x04IDAT");
    t.wait_for_template();
    t.keys("tdata<cr>");
    assert_eq!(t.app.cursor, 15);
}

#[test]
fn a_stale_row_does_not_leave_the_file() {
    let mut t = png_at(10);
    // The fields are those from before the deletion.
    t.keys("vGd");
    assert_eq!(t.bytes().len(), 10);
    let other = t.path.with_file_name("other.bin");
    fs::write(&other, [0; 100]).unwrap();
    t.command(&format!("diff {}", other.display()));
    t.keys("tchunks[1].crc<cr>");
    assert_eq!(t.app.cursor, 9);
}

#[test]
fn edits_keep_the_list_usable() {
    let mut t = png_at(17);
    t.keys("t");
    t.down(2);
    t.keys("<tab>");
    t.down(4);
    assert_eq!(t.chosen(), "chunks[1].crc");
    // The first chunk now claims everything, so the second is gone.
    t.app.doc.overwrite(11, &[200]);
    t.wait_for_template();
    assert_eq!(t.app.mode, Mode::Fields);
    assert_eq!(t.rows(), FIRST_CHUNK[..6]);
    assert_eq!(t.chosen(), "chunks[0].data");
    // Unfolded groups are unfolded again when they return.
    t.app.doc.undo();
    t.wait_for_template();
    assert_eq!(t.rows().len(), 12);
    assert_eq!(t.chosen(), "chunks[0].data");

    // The filter stays.
    t.keys("crc");
    t.down(1);
    t.app.doc.overwrite(11, &[200]);
    t.wait_for_template();
    assert!(t.rows().is_empty(), "{:?}", t.rows());
    assert_eq!(t.app.list_index(), 0);
    t.app.doc.undo();
    t.wait_for_template();
    assert_eq!(t.rows(), ["chunks[0].crc", "chunks[1].crc"]);
}

/// `extra` appears before two groups of the same name when `flag` is 1.
const TWINS: &str = r#"
match = [{ bytes = "4d 59" }]
fields = [
  { name = "magic", type = "bytes[2]" },
  { name = "flag", type = "u8" },
  { name = "extra", type = "u8", if = "flag == 1" },
  { name = "g", fields = [{ name = "v", type = "u8" }] },
  { name = "g", fields = [{ name = "v", type = "u8" }] },
]
"#;

#[test]
fn items_with_the_same_path_stay_apart_in_the_list() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("mine.toml"), TWINS).unwrap();
    let mut t = setup_with(b"MY\0abc", templates_in(dir.path()));
    t.wait_for_template();
    t.keys("t");
    assert_eq!(t.rows(), ["magic", "flag", "g", "g"]);
    t.down(3);
    t.keys("<tab>");
    assert_eq!(t.rows(), ["magic", "flag", "g", "g.v", "g", "g.v"]);
    assert_eq!(t.app.list_index(), 4);
    t.down(1);

    t.app.doc.overwrite(2, &[1]);
    t.wait_for_template();
    assert_eq!(t.rows()[2], "extra");
    assert_eq!((t.chosen().as_str(), t.app.list_index()), ("g.v", 6));
}

#[test]
fn a_template_still_being_read_is_listed_when_it_arrives() {
    let mut t = setup(&small_png());
    t.command("17");
    t.keys("t");
    assert_eq!(t.app.mode, Mode::Fields);
    assert!(t.app.fields().is_none() && t.app.field_rows().is_empty());
    t.keys("<cr>");
    assert_eq!((t.app.mode, t.app.cursor), (Mode::Normal, 17));
    t.keys("t");
    t.wait_for_template();
    assert_eq!(t.rows(), FIRST_CHUNK);
    assert_eq!(t.chosen(), "chunks[0].data");
}

#[test]
fn unfolded_groups_last_while_the_template_does() {
    let mut t = png_at(0);
    t.keys("t");
    t.down(1);
    t.keys("<tab><esc>t");
    assert_eq!(t.rows(), ["signature", "chunks", "chunks[0]", "chunks[1]"]);
    t.keys("<esc>");
    t.command("template png");
    t.wait_for_template();
    t.keys("t");
    assert_eq!(t.rows().len(), 4);
    t.keys("<esc>");
    t.command("template zip");
    t.command("template png");
    t.wait_for_template();
    t.keys("t");
    assert_eq!(t.rows(), ["signature", "chunks"]);
}

#[test]
fn the_list_closes_when_the_template_goes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mine.toml");
    fs::write(&file, mine(&["a"])).unwrap();
    let mut t = setup_with(b"MYab", templates_in(dir.path()));
    t.wait_for_template();
    t.keys("vt");
    fs::remove_file(&file).unwrap();
    t.app.reload_templates();
    assert_eq!(t.app.mode, Mode::Visual);
    assert_eq!(t.message(), "mine: the template is gone");
}

#[test]
fn without_a_template_t_says_how() {
    let mut t = setup(b"plain");
    t.keys("t");
    assert_eq!(t.app.mode, Mode::Normal);
    assert!(t.failed());
    assert_eq!(t.message(), "No template; use :template NAME");
}

#[test]
fn the_manual_examples_parse() {
    let manual = include_str!("../manual/templates.md");
    let examples: Vec<&str> = manual
        .split("\n```toml\n")
        .skip(1)
        .map(|rest| rest.split("\n```").next().unwrap())
        .collect();
    assert!(!examples.is_empty());
    for text in examples {
        let parsed = hexru::template::Template::parse(text);
        assert!(parsed.is_ok(), "{parsed:?}\n{text}");
    }
}

#[test]
fn a_template_chosen_by_hand_comes_back_with_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mine.toml");
    let chosen = || {
        fs::write(&file, mine(&["a"])).unwrap();
        let mut t = setup_with(&small_png(), templates_in(dir.path()));
        t.command("template mine");
        fs::remove_file(&file).unwrap();
        t.app.reload_templates();
        // Nothing else is chosen by content while it is gone.
        assert_eq!(t.app.template_name(), None);
        t
    };
    for command in ["", "template"] {
        let mut t = chosen();
        fs::write(&file, mine(&["a"])).unwrap();
        match command {
            "" => drop(t.app.reload_templates()),
            line => t.command(line),
        }
        assert_eq!(t.app.template_name(), Some("mine"), "{command}");
    }
    for (command, then) in [
        ("template off", None),
        ("template auto", Some("png")),
        ("template zip", Some("zip")),
    ] {
        let mut t = chosen();
        t.command(command);
        fs::write(&file, mine(&["a"])).unwrap();
        t.app.reload_templates();
        assert_eq!(t.app.template_name(), then, "{command}");
    }
}
