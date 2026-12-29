//! Noticing config changes.

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_millis(100);

/// Reports changes until dropped.
pub struct ConfigWatcher {
    pub changed: Receiver<()>,
    _watcher: RecommendedWatcher,
}

/// Watches the file's folder, because editors often replace files by renaming.
pub fn watch(path: PathBuf) -> notify::Result<ConfigWatcher> {
    let mut paths = vec![path.clone()];
    if let Ok(real) = path.canonicalize()
        && real != path
    {
        paths.push(real);
    }
    let names: Vec<_> = paths
        .iter()
        .filter_map(|p| p.file_name().map(ToOwned::to_owned))
        .collect();
    let folders: Vec<_> = paths
        .iter()
        .map(|p| {
            let folder = p.parent().filter(|p| !p.as_os_str().is_empty());
            folder.unwrap_or(Path::new("."))
        })
        .collect();
    let ours = move |p: &Path| names.iter().any(|n| p.file_name() == Some(n));
    watch_folders(&folders, ours)
}

/// How often to look for folders that came or went.
const CHECK: Duration = Duration::from_secs(1);

/// Reports changes to the templates in a folder, which need not exist yet,
/// and to the files that links in it point at.
pub struct TemplateWatcher {
    folder: PathBuf,
    watched: Watched,
    watcher: Option<ConfigWatcher>,
    every: Duration,
    checked: Instant,
}

/// What there is to watch, all by its real path.
#[derive(Clone, PartialEq)]
struct Watched {
    templates: Option<PathBuf>,
    /// The files that links among the templates point at.
    targets: Vec<PathBuf>,
}

fn is_template(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "toml")
}

impl Watched {
    fn of(folder: &Path) -> Watched {
        let templates = folder.canonicalize().ok().filter(|f| f.is_dir());
        let entries = templates.as_ref().and_then(|f| f.read_dir().ok());
        let mut targets: Vec<_> = entries
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| is_template(path) && path.is_symlink())
            .filter_map(|link| link.canonicalize().ok())
            .collect();
        targets.sort();
        Watched { templates, targets }
    }

    fn watch(&self) -> notify::Result<ConfigWatcher> {
        let linked = self.targets.iter().filter_map(|t| t.parent());
        let folders: Vec<_> = self
            .templates
            .as_deref()
            .into_iter()
            .chain(linked)
            .collect();
        let own: Vec<_> = folders.iter().map(|f| f.to_path_buf()).collect();
        let watched = self.clone();
        watch_folders(&folders, move |p| {
            // A watched folder itself is named when it goes.
            own.iter().any(|f| f == p)
                || watched.targets.iter().any(|t| t == p)
                || is_template(p) && p.parent() == watched.templates.as_deref()
        })
    }
}

pub fn watch_templates(folder: &Path) -> TemplateWatcher {
    let watched = Watched::of(folder);
    TemplateWatcher {
        folder: folder.to_path_buf(),
        watcher: watched.watch().ok(),
        watched,
        every: CHECK,
        checked: Instant::now(),
    }
}

impl TemplateWatcher {
    /// Whether the templates are to be read again. Cheap enough to call often:
    /// the folder is only looked at after a change or once in a while.
    pub fn changed(&mut self) -> bool {
        let event = self
            .watcher
            .as_ref()
            .is_some_and(|w| w.changed.try_recv().is_ok());
        if !event && self.checked.elapsed() < self.every {
            return false;
        }
        self.checked = Instant::now();
        let found = Watched::of(&self.folder);
        let moved = found != self.watched;
        // Also after a change that leaves the paths alike: the folder may have
        // been made again, and the watch on the old one is gone.
        if event || moved {
            self.watcher = found.watch().ok();
            self.watched = found;
        }
        event || moved
    }
}

fn watch_folders(
    folders: &[&Path],
    ours: impl Fn(&Path) -> bool + Send + 'static,
) -> notify::Result<ConfigWatcher> {
    let (raw_tx, raw) = channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if !matches!(event.kind, EventKind::Access(_)) && event.paths.iter().any(|p| ours(p)) {
            let _ = raw_tx.send(());
        }
    })?;
    for folder in folders {
        // One that cannot be watched must not stop the others.
        let _ = watcher.watch(folder, RecursiveMode::NonRecursive);
    }

    let (tx, changed) = channel();
    std::thread::spawn(move || {
        while raw.recv().is_ok() {
            // One save causes several events; wait for them to settle.
            while raw.recv_timeout(QUIET).is_ok() {}
            if tx.send(()).is_err() {
                return;
            }
        }
    });
    Ok(ConfigWatcher {
        changed,
        _watcher: watcher,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn watch_fires_on_rename_replace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "").unwrap();
        let w = watch(path.clone()).unwrap();
        let other = dir.path().join("new");
        std::fs::write(&other, "endian = \"big\"").unwrap();
        std::fs::rename(&other, &path).unwrap();
        w.changed.recv_timeout(Duration::from_secs(2)).unwrap();
        // Reading the file must not count as a change, or reloads would loop.
        std::fs::read(&path).unwrap();
        assert!(w.changed.recv_timeout(Duration::from_millis(400)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn watch_follows_a_symlinked_config() {
        let (dir, real) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let target = real.path().join("dotfile.toml");
        std::fs::write(&target, "").unwrap();
        let path = dir.path().join("config.toml");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let w = watch(path).unwrap();
        std::fs::write(&target, "x = 1").unwrap();
        w.changed.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    /// A watcher that looks at the folder on every call.
    fn eager(folder: &Path) -> TemplateWatcher {
        let mut w = watch_templates(folder);
        w.every = Duration::ZERO;
        w
    }

    fn fires(w: &mut TemplateWatcher) {
        let began = Instant::now();
        while !w.changed() {
            assert!(began.elapsed() < Duration::from_secs(2), "not noticed");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Lets what is still on the way arrive, then expects nothing more.
    fn quiet(w: &mut TemplateWatcher) {
        std::thread::sleep(QUIET * 3);
        w.changed();
        std::thread::sleep(QUIET * 2);
        assert!(!w.changed(), "noticed");
    }

    #[test]
    fn watch_templates_fires_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = eager(dir.path());
        std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
        quiet(&mut w);
        let path = dir.path().join("mine.toml");
        std::fs::write(&path, "x = 1").unwrap();
        fires(&mut w);
        quiet(&mut w);
        std::fs::read(&path).unwrap();
        quiet(&mut w);
        std::fs::remove_file(&path).unwrap();
        fires(&mut w);
    }

    #[test]
    fn a_templates_folder_is_watched_whenever_it_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("templates");
        let mut w = eager(&folder);
        quiet(&mut w);
        for _ in 0..2 {
            std::fs::create_dir(&folder).unwrap();
            fires(&mut w);
            quiet(&mut w);
            std::fs::write(folder.join("mine.toml"), "x = 1").unwrap();
            fires(&mut w);
            quiet(&mut w);
            std::fs::remove_dir_all(&folder).unwrap();
            fires(&mut w);
            quiet(&mut w);
        }
    }

    #[test]
    fn folders_are_not_looked_for_on_every_call() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("templates");
        let mut w = watch_templates(&folder);
        std::fs::create_dir(&folder).unwrap();
        assert!(!w.changed());
        w.checked -= CHECK;
        assert!(w.changed());
    }

    #[cfg(unix)]
    #[test]
    fn watch_templates_follows_links() {
        use std::os::unix::fs::symlink;
        let (dir, real) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // Targets need not be named like templates.
        let [first, second] = ["first", "second"].map(|n| real.path().join(n));
        std::fs::write(&first, "").unwrap();
        std::fs::write(&second, "").unwrap();
        symlink(&first, dir.path().join("first.toml")).unwrap();
        let mut w = eager(dir.path());
        std::fs::write(&first, "x = 1").unwrap();
        fires(&mut w);
        quiet(&mut w);
        // Only the targets count over there.
        std::fs::write(real.path().join("other.toml"), "").unwrap();
        quiet(&mut w);
        symlink(&second, dir.path().join("second.toml")).unwrap();
        fires(&mut w);
        quiet(&mut w);
        std::fs::write(&second, "x = 1").unwrap();
        fires(&mut w);
    }
}
