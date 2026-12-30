use anyhow::{Context, bail};
use clap::Parser;
use hexru::app::{App, OpenOptions};
use hexru::background::{self, LateReply};
use hexru::bookmarks;
use hexru::config::{self, Config, watch};
use hexru::print;
use hexru::ui;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::enable_raw_mode;
use std::io::stdout;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

/// A fast, configurable terminal hex editor.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// File to open; with --print, standard input if left out
    #[arg(required_unless_present_any = ["print_config", "print"])]
    file: Option<PathBuf>,
    /// Never change the file
    #[arg(short, long)]
    readonly: bool,
    /// Start at an offset, such as 0x100, end or 50%
    #[arg(short, long, value_name = "EXPR", allow_hyphen_values = true)]
    offset: Option<String>,
    /// Print the bytes and exit
    #[arg(short, long, conflicts_with = "diff")]
    print: bool,
    /// Print at most this many bytes
    #[arg(
        short = 'n',
        long,
        value_name = "EXPR",
        requires = "print",
        allow_hyphen_values = true
    )]
    length: Option<String>,
    /// Whether to print in colour [default: auto]
    #[arg(long, value_name = "WHEN", requires = "print")]
    color: Option<print::When>,
    /// Print repeated rows too, instead of one *
    #[arg(long, requires = "print")]
    no_squeezing: bool,
    /// Compare with a second file
    #[arg(long, value_name = "PATH")]
    diff: Option<PathBuf>,
    /// Use this config file
    #[arg(short, long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Use this theme instead of the configured one; auto suits the terminal
    #[arg(long, value_name = "NAME")]
    theme: Option<String>,
    /// Print a commented default config and exit
    #[arg(long)]
    print_config: bool,
}

fn main() -> ExitCode {
    match start(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hexru: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn start(cli: Cli) -> anyhow::Result<()> {
    if cli.print_config {
        print!("{}", config::default_toml());
        return Ok(());
    }
    if let Some(path) = &cli.config {
        std::fs::metadata(path).with_context(|| format!("cannot open {}", path.display()))?;
    }
    let config_path = cli.config.or_else(config::default_path);
    let (mut config, problems) = match &config_path {
        Some(path) => config::load(path),
        None => Default::default(),
    };
    if let Some(name) = &cli.theme
        && !config.set_theme(name)
    {
        bail!("no theme `{name}`; there are {}", config.theme_list());
    }
    if cli.print {
        for problem in problems {
            eprintln!("hexru: {problem}");
        }
        let options = print::Options {
            offset: cli.offset,
            length: cli.length,
            color: cli.color.unwrap_or_default(),
            squeeze: !cli.no_squeezing,
        };
        return print::run(cli.file.as_deref(), config, options);
    }
    let file = cli.file.context("no file to open")?;
    let templates = config_path.as_ref().map(|p| p.with_file_name("templates"));
    let options = OpenOptions {
        readonly: cli.readonly,
        offset: cli.offset,
        diff: cli.diff,
        state_dir: bookmarks::default_dir(),
        templates: templates.clone(),
    };
    let mut app = App::open(&file, config, options)?;
    app.report_config_problems(problems);

    #[cfg(unix)]
    restore_on_signals().context("cannot handle signals")?;
    // Raw through crossterm first, so that a signal in the meantime restores
    // the terminal and keys do not show.
    enable_raw_mode().context("cannot set up the terminal")?;
    let (background, late_reply) = background::ask();
    app.config.set_background(background);
    let mut terminal = ratatui::init();
    // `init` restores the terminal on panic; undo what we add to it as well.
    let restore = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableBracketedPaste, DisableMouseCapture);
        restore(info);
    }));
    let result = execute!(stdout(), EnableBracketedPaste, EnableMouseCapture)
        .map_err(Into::into)
        .and_then(|()| {
            let paths = (config_path, templates);
            run(&mut terminal, &mut app, paths, cli.theme, late_reply)
        });
    let _ = execute!(stdout(), DisableBracketedPaste, DisableMouseCapture);
    ratatui::restore();
    result
}

/// Has the signals that end hexru restore the terminal first. A thread of its
/// own does it, as the main one may be waiting for a slow disk.
#[cfg(unix)]
fn restore_on_signals() -> std::io::Result<()> {
    use ratatui::crossterm::cursor::Show;
    use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
    use signal_hook::{flag, iterator::Signals, low_level};
    use std::sync::{Arc, atomic::AtomicBool};

    let ending = [SIGHUP, SIGINT, SIGQUIT, SIGTERM];
    // Writing to a stuck terminal takes forever; a second signal ends hexru
    // at once. The order matters: the first must not find the flag set.
    let again = Arc::new(AtomicBool::new(false));
    for signal in ending {
        flag::register_conditional_default(signal, again.clone())?;
        flag::register(signal, again.clone())?;
    }
    let mut signals = Signals::new(ending)?;
    std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            if let Some(signal) = signals.forever().next() {
                // Held to the end, so that nothing is drawn after this.
                let mut out = stdout().lock();
                let _ = execute!(out, DisableBracketedPaste, DisableMouseCapture);
                // Not `restore`, which panics if the terminal is gone.
                let _ = ratatui::try_restore();
                let _ = execute!(out, Show);
                let _ = low_level::emulate_default_handler(signal);
            }
        })?;
    Ok(())
}

fn run(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    (config_path, templates): (Option<PathBuf>, Option<PathBuf>),
    theme: Option<String>,
    mut late_reply: LateReply,
) -> anyhow::Result<()> {
    // Without a config folder there is nothing to watch, which is fine.
    let watcher = config_path.clone().and_then(|path| watch::watch(path).ok());
    let mut template_watcher = templates.map(|folder| watch::watch_templates(&folder));
    let mut dirty = true;
    while !app.should_quit() {
        if dirty {
            terminal.draw(|f| ui::draw(f, app))?;
            dirty = app.run_queued_save();
            if app.should_quit() {
                break;
            }
        }
        let mut wait = Duration::from_millis(if app.is_busy() { 30 } else { 250 });
        // Handle everything that queued up before drawing again.
        while !app.should_quit() && event::poll(wait)? {
            wait = Duration::ZERO;
            dirty = true;
            match event::read()? {
                Event::Key(k) if late_reply.swallows(&k) => {}
                Event::Key(k) => app.on_key(k),
                Event::Mouse(m) => app.on_mouse(m),
                Event::Paste(s) => app.on_paste(&s),
                _ => {}
            }
        }
        dirty |= app.tick();
        let templates_changed = template_watcher.as_mut().is_some_and(|w| w.changed());
        let new_config = match (&watcher, &config_path) {
            (Some(w), Some(path)) if w.changed.try_recv().is_ok() => {
                Some(reload(app, path, theme.as_deref()))
            }
            _ => None,
        };
        if templates_changed || new_config.is_some() {
            app.apply_changes(templates_changed, new_config);
            dirty = true;
        }
    }
    Ok(())
}

fn reload(app: &App, path: &std::path::Path, theme: Option<&str>) -> (Config, Vec<String>) {
    let (mut config, problems) = config::load_or(path, app.config.clone());
    if let Some(name) = theme {
        config.set_theme(name);
    }
    (config, problems)
}
