//! hexru on a real terminal: what it asks at the start, and what a signal that
//! ends it leaves behind.
#![cfg(unix)]

use rustix::process::{Pid, Signal, kill_process};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, Winsize, tcgetattr, tcsetwinsize};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(10);

/// hexru on a terminal of its own.
struct Session {
    master: File,
    /// Kept open so that the terminal outlives hexru.
    slave: File,
    child: Child,
    _dir: tempfile::TempDir,
}

impl Session {
    /// On a terminal that is not asked for its background.
    fn start(rows: u16, columns: u16) -> Session {
        Session::on("dumb", rows, columns)
    }

    fn on(term: &str, rows: u16, columns: u16) -> Session {
        Session::with(term, rows, columns, &["f.bin"], &[])
    }

    /// Run in a folder with `f.bin`.
    fn with(term: &str, rows: u16, columns: u16, args: &[&str], env: &[(&str, &str)]) -> Session {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let slave = File::options()
            .read(true)
            .write(true)
            .open(name.to_str().unwrap())
            .unwrap();
        let size = Winsize {
            ws_row: rows,
            ws_col: columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        tcsetwinsize(&slave, size).unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f.bin"), [b'a'; 4096]).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_hexru"))
            .args(args)
            .current_dir(dir.path())
            .env("TERM", term)
            .env_remove("NO_COLOR")
            .env("XDG_STATE_HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path())
            .envs(env.iter().copied())
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap())
            .spawn()
            .unwrap();
        Session {
            master: master.into(),
            slave,
            child,
            _dir: dir,
        }
    }

    fn is_raw(&self) -> bool {
        let modes = tcgetattr(&self.slave).unwrap().local_modes;
        !modes.intersects(LocalModes::ICANON | LocalModes::ECHO)
    }

    fn output(&self) -> Receiver<Vec<u8>> {
        let mut master = self.master.try_clone().unwrap();
        let (send, output) = channel();
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(n @ 1..) = master.read(&mut buffer) {
                if send.send(buffer[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        output
    }

    fn send(&mut self, bytes: &str) {
        self.master.write_all(bytes.as_bytes()).unwrap();
    }

    fn signal(&self, signal: Signal) {
        kill_process(Pid::from_child(&self.child), signal).unwrap();
    }

    fn wait(&mut self, patience: Duration) -> Option<ExitStatus> {
        let began = Instant::now();
        while began.elapsed() < patience {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_until(output: &Receiver<Vec<u8>>, seen: &mut String, text: &str) {
    while !seen.contains(text) {
        let bytes = output
            .recv_timeout(PATIENCE)
            .unwrap_or_else(|_| panic!("no {text:?} in {seen:?}"));
        seen.push_str(&String::from_utf8_lossy(&bytes));
    }
}

#[test]
fn a_signal_restores_the_terminal() {
    for signal in [Signal::TERM, Signal::HUP, Signal::INT, Signal::QUIT] {
        let mut session = Session::start(12, 90);
        let output = session.output();
        let mut seen = String::new();
        read_until(&output, &mut seen, "NORMAL");
        assert!(session.is_raw());

        session.signal(signal);
        let status = session.wait(PATIENCE).expect("hexru goes on");
        // Whoever started hexru still learns what ended it.
        assert_eq!(status.signal(), Some(signal.as_raw()));
        assert!(!session.is_raw(), "{signal:?}");
        // The mouse, pasting, the screen and the cursor, in any order.
        for mode in ["?1000l", "?1006l", "?2004l", "?1049l", "?25h"] {
            read_until(&output, &mut seen, mode);
        }
        let (_, after) = seen.rsplit_once("?1049l").unwrap();
        assert!(!after.contains('a'), "{signal:?}: drawn after: {after:?}");
    }
}

#[test]
fn a_second_signal_ends_hexru_on_a_stuck_terminal() {
    // Nobody reads the output, and the first screen is more than fits.
    let mut session = Session::start(100, 300);
    let began = Instant::now();
    while !session.is_raw() {
        assert!(began.elapsed() < PATIENCE);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(500));
    session.signal(Signal::TERM);
    session.wait(Duration::from_millis(300));
    if session.child.try_wait().unwrap().is_none() {
        session.signal(Signal::TERM);
    }
    let status = session.wait(PATIENCE).expect("hexru goes on");
    assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
}

const QUESTION: &str = "\x1b]11;?";
/// How a terminal says what it is, which hexru asks as well.
const IDENTITY: &str = "\x1b[?6c";
const DARK: &str = "48;2;30;30;46";
const LIGHT: &str = "48;2;239;241;245";

#[test]
fn the_theme_suits_the_terminals_background() {
    for (reply, wanted, other) in [
        ("\x1b]11;rgb:ffff/ffff/ffff\x07", LIGHT, DARK),
        ("\x1b]11;rgb:fafa/f4f4/eded\x1b\\", LIGHT, DARK),
        ("\x1b]11;rgb:0000/0000/0000\x07", DARK, LIGHT),
        // This terminal does not know the question.
        ("", DARK, LIGHT),
    ] {
        let mut session = Session::on("xterm-256color", 12, 90);
        let output = session.output();
        let mut seen = String::new();
        read_until(&output, &mut seen, QUESTION);
        session.send(&format!("{reply}{IDENTITY}"));
        read_until(&output, &mut seen, "NORMAL");
        assert!(seen.contains(wanted), "{reply:?}: {seen:?}");
        assert!(!seen.contains(other), "{reply:?}: {seen:?}");
    }
}

#[test]
fn a_late_reply_is_not_typed() {
    for end in ["\x07", "\x1b\\"] {
        let mut session = Session::on("xterm-256color", 12, 90);
        let output = session.output();
        let mut seen = String::new();
        read_until(&output, &mut seen, "NORMAL");
        assert!(seen.contains(DARK), "{seen:?}");
        session.send(&format!("\x1b]11;rgb:ffff/ffff/ffff{end}{IDENTITY}"));
        // Only in normal mode does this start a selection.
        session.send("v");
        read_until(&output, &mut seen, "VISUAL");
        assert!(!seen.contains("[+]"), "{seen:?}");
    }
}

#[test]
fn a_signal_restores_the_terminal_while_it_is_asked() {
    let mut session = Session::on("xterm-256color", 12, 90);
    let output = session.output();
    let mut seen = String::new();
    read_until(&output, &mut seen, QUESTION);
    assert!(session.is_raw());
    session.signal(Signal::TERM);
    let status = session.wait(PATIENCE).expect("hexru goes on");
    assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
    assert!(!session.is_raw());
}

#[test]
fn print_fits_the_terminal() {
    for (columns, bytes) in [(60, 8), (75, 8), (76, 16), (80, 16)] {
        let mut session = Session::with("dumb", 12, columns, &["-p", "f.bin"], &[]);
        let output = session.output();
        let mut seen = String::new();
        // The end of the last row.
        read_until(
            &output,
            &mut seen,
            &format!("{}\x1b[0m\r\n", "a".repeat(bytes)),
        );
        read_until(&output, &mut seen, &format!("{:08x}", 4096 - bytes));
        assert!(
            !seen.contains(&"a".repeat(bytes + 1)),
            "{columns}: {seen:?}"
        );
        assert!(!seen.contains("\x1b[?"), "{seen:?}");
        assert!(session.wait(PATIENCE).unwrap().success());
        assert!(!session.is_raw());
    }
}

#[test]
fn print_obeys_no_color() {
    let args = ["-p", "f.bin"];
    let mut session = Session::with("xterm-256color", 12, 80, &args, &[("NO_COLOR", "1")]);
    let output = session.output();
    let mut seen = String::new();
    read_until(&output, &mut seen, "00000ff0  61 61");
    assert!(!seen.contains('\x1b'), "{seen:?}");
    assert!(session.wait(PATIENCE).unwrap().success());
}

#[test]
fn print_suits_the_terminals_background() {
    let mut session = Session::with("xterm-256color", 12, 80, &["-p", "f.bin"], &[]);
    let output = session.output();
    let mut seen = String::new();
    read_until(&output, &mut seen, QUESTION);
    session.send(&format!("\x1b]11;rgb:ffff/ffff/ffff\x07{IDENTITY}"));
    // The text colour of catppuccin-latte.
    read_until(&output, &mut seen, "38;2;76;79;105m61");
    assert!(session.wait(PATIENCE).unwrap().success());
    assert!(!session.is_raw());
}

#[test]
fn print_without_input_is_an_error() {
    let mut session = Session::with("dumb", 12, 80, &["-p"], &[]);
    let output = session.output();
    let mut seen = String::new();
    let message = "hexru: nothing to print: name a file or pipe something in";
    read_until(&output, &mut seen, message);
    assert_eq!(session.wait(PATIENCE).unwrap().code(), Some(1));
}

/// What feeds the pipe may be asking for a password on the same terminal.
#[test]
fn print_leaves_the_terminal_alone_until_input_arrives() {
    let folder = tempfile::tempdir().unwrap();
    let fifo = folder.path().join("fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let args = ["-p", fifo.to_str().unwrap()];
    let mut session = Session::with("xterm-256color", 12, 80, &args, &[]);
    let output = session.output();
    // Opens once hexru has opened its end.
    let mut input = File::options().write(true).open(&fifo).unwrap();
    let early = output.recv_timeout(Duration::from_millis(300));
    assert!(early.is_err(), "{early:?}");
    assert!(!session.is_raw());

    input.write_all(b"hexru").unwrap();
    let mut seen = String::new();
    read_until(&output, &mut seen, QUESTION);
    session.send(IDENTITY);
    drop(input);
    read_until(&output, &mut seen, "hexru\x1b[0m\r\n");
    assert!(session.wait(PATIENCE).unwrap().success());
}

#[test]
fn a_signal_restores_the_terminal_while_print_asks() {
    for signal in [Signal::TERM, Signal::HUP, Signal::INT, Signal::QUIT] {
        let args = ["-p", "f.bin"];
        let mut session = Session::with("xterm-256color", 12, 80, &args, &[]);
        let output = session.output();
        let mut seen = String::new();
        read_until(&output, &mut seen, QUESTION);
        assert!(session.is_raw());
        session.signal(signal);
        let status = session.wait(PATIENCE).expect("hexru goes on");
        assert_eq!(status.signal(), Some(signal.as_raw()));
        assert!(!session.is_raw(), "{signal:?}");
    }
}
