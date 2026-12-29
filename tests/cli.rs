use std::process::{Command, Output};

fn hexru(args: &[&str]) -> Output {
    let state = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_hexru"))
        .args(args)
        .env("XDG_STATE_HOME", state.path())
        .output()
        .unwrap()
}

fn fails_with_one_line(args: &[&str], needle: &str) {
    let out = hexru(args);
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
