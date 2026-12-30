use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Output, Stdio};
use tempfile::{NamedTempFile, TempDir};

fn command(args: &[&str], home: &TempDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hexru"));
    command
        .args(args)
        .env("XDG_STATE_HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env_remove("NO_COLOR");
    command
}

fn hexru(args: &[&str]) -> Output {
    command(args, &tempfile::tempdir().unwrap())
        .output()
        .unwrap()
}

/// With `input` on a pipe.
fn hexru_reading(input: &[u8], args: &[&str]) -> Output {
    let home = tempfile::tempdir().unwrap();
    let mut child = command(args, &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It may end without reading everything.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn file_of(bytes: &[u8]) -> NamedTempFile {
    let f = NamedTempFile::new().unwrap();
    std::fs::write(f.path(), bytes).unwrap();
    f
}

fn path(f: &NamedTempFile) -> &str {
    f.path().to_str().unwrap()
}

fn every_byte() -> Vec<u8> {
    (0..=255).collect()
}

fn stdout(out: &Output) -> &str {
    assert!(out.status.success(), "{out:?}");
    str::from_utf8(&out.stdout).unwrap()
}

fn fails_with_one_line(args: &[&str], needle: &str) {
    is_one_line(hexru(args), needle);
}

fn is_one_line(out: Output, needle: &str) {
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert_eq!(err.trim_end().lines().count(), 1, "{err}");
    assert!(err.contains(needle), "{err}");
    assert!(out.stdout.is_empty());
}

#[test]
fn missing_file_exits_1_with_one_line() {
    fails_with_one_line(&["/nonexistent/x.bin"], "/nonexistent/x.bin");
}

#[test]
fn other_startup_errors_are_one_line_too() {
    let f = tempfile::NamedTempFile::new().unwrap();
    let path = f.path().to_str().unwrap();
    fails_with_one_line(&["/"], "directory");
    fails_with_one_line(&["--offset", "wat", path], "wat");
    fails_with_one_line(&["--theme", "nope", path], "there are auto, catppuccin, ");
    fails_with_one_line(
        &["--config", "/nonexistent.toml", path],
        "/nonexistent.toml",
    );
}

#[test]
fn print_config_is_valid() {
    let out = hexru(&["--print-config"]);
    assert!(out.status.success());
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), &out.stdout).unwrap();
    let (_, problems) = hexru::config::load(f.path());
    assert!(
        problems.is_empty() && !out.stdout.is_empty(),
        "{problems:?}"
    );
}

#[test]
fn a_bad_second_file_is_one_line() {
    let f = tempfile::NamedTempFile::new().unwrap();
    let path = f.path().to_str().unwrap();
    fails_with_one_line(
        &["--diff", "/nonexistent/y.bin", path],
        "/nonexistent/y.bin",
    );
    fails_with_one_line(&["--diff", "/", path], "directory");
}

const ROW: &str = "00000020  20 21 22 23 24 25 26 27  28 29 2a 2b 2c 2d 2e 2f   !\"#$%&'()*+,-./\n";

#[test]
fn prints_part_of_a_file() {
    let f = file_of(&every_byte());
    let home = tempfile::tempdir().unwrap();
    let args = ["-p", "-o", "0x20", "-n", "16", path(&f)];
    let out = command(&args, &home).output().unwrap();
    assert_eq!(stdout(&out), ROW);
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}

#[test]
fn prints_a_pipe() {
    let args = ["--print", "--offset", "0x20", "--length", "16"];
    assert_eq!(stdout(&hexru_reading(&every_byte(), &args)), ROW);
}

#[test]
fn an_offset_past_the_end_prints_nothing() {
    let f = file_of(&every_byte());
    assert_eq!(stdout(&hexru(&["-p", "-o", "5000", path(&f)])), "");
    let piped = hexru_reading(&every_byte(), &["-p", "-o", "5000"]);
    assert_eq!(stdout(&piped), "");
}

#[test]
fn a_file_has_an_end_but_a_pipe_does_not() {
    let f = file_of(&every_byte());
    let out = hexru(&["-p", "-o", "end-1", path(&f)]);
    assert!(stdout(&out).starts_with("000000fe  fe ff "), "{out:?}");
    for offset in ["end", "50%"] {
        let out = hexru_reading(&every_byte(), &["-p", "-o", offset]);
        is_one_line(out, "size is not known");
    }
}

#[cfg(unix)]
#[test]
fn a_fifo_is_read_as_a_stream() {
    let args = ["-p", "-o", "0x20", "-n", "16", "/dev/stdin"];
    assert_eq!(stdout(&hexru_reading(&every_byte(), &args)), ROW);
}

#[test]
fn colour_only_when_wanted() {
    let f = file_of(&every_byte());
    assert!(!stdout(&hexru(&["-p", path(&f)])).contains('\x1b'));
    let home = tempfile::tempdir().unwrap();
    let args = ["-p", "--color", "always", path(&f)];
    let out = command(&args, &home).env("NO_COLOR", "1").output().unwrap();
    assert!(stdout(&out).contains("\x1b[0;38;2;"));
}

#[test]
fn print_ignores_a_closed_pipe() {
    let bytes: Vec<u8> = (0..1u32 << 18).flat_map(u32::to_le_bytes).collect();
    let f = file_of(&bytes);
    let home = tempfile::tempdir().unwrap();
    let mut child = command(&["-p", path(&f)], &home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    reader.read_line(&mut line).unwrap();
    drop(reader);
    assert!(line.starts_with("00000000  00 00 00 00 01 "), "{line}");
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_is_an_error() {
    let f = file_of(&every_byte());
    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut command = command(&["-p", path(&f)], &home);
    is_one_line(
        command.stdout(full).output().unwrap(),
        "cannot write the output",
    );
}

#[test]
fn print_errors_are_one_line() {
    let f = file_of(&every_byte());
    fails_with_one_line(&["-p", "/nonexistent/x.bin"], "/nonexistent/x.bin");
    fails_with_one_line(&["-p", "/"], "directory");
    fails_with_one_line(&["-p", "-o", "wat", path(&f)], "bad offset: ");
    fails_with_one_line(&["-p", "-n", "-4", path(&f)], "bad length: ");
}

#[test]
fn print_options_need_print() {
    let f = file_of(&every_byte());
    let path = path(&f);
    for args in [
        &["-n", "4", path][..],
        &["--color", "never", path],
        &["--no-squeezing", path],
        &["-p", "--diff", path, path],
    ] {
        let out = hexru(args);
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(!err.contains("unexpected argument"), "{args:?}: {err}");
    }
}

#[test]
fn print_reports_config_problems() {
    let f = file_of(&every_byte());
    let config = file_of(b"nonsense = 1\n[layout]\ncolumns = 4\n");
    let out = hexru(&["-p", "-n", "4", "--config", path(&config), path(&f)]);
    assert_eq!(stdout(&out), "00000000  00 01 02 03  ....\n");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.starts_with("hexru: config line 1: "), "{err}");
}

#[test]
fn squeezes_unless_told_not_to() {
    let f = file_of(&[0; 64]);
    assert_eq!(stdout(&hexru(&["-p", path(&f)])).lines().count(), 3);
    let out = hexru(&["-p", "--no-squeezing", path(&f)]);
    assert_eq!(stdout(&out).lines().count(), 4);
}
