//! Writing the document back to disk.

use super::source::FileSource;
use super::{Document, Origin, Snapshot};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

const CHUNK: usize = 1 << 20;
const HOLE: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveMethod {
    /// Write a new file and swap it in; the original is never half-written.
    Rename,
    /// Write into the existing file, because replacing it would be wrong.
    InPlace { reason: String },
}

/// Identifies a version of a file, to notice changes by other programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl FileStamp {
    pub fn of(path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        Ok(Self {
            modified: meta.modified().ok(),
            len: meta.len(),
        })
    }
}

/// Decides how `path` can be saved without damaging links or ownership.
pub fn plan_save(path: &Path) -> io::Result<SaveMethod> {
    let in_place = |reason: &str| {
        Ok(SaveMethod::InPlace {
            reason: reason.into(),
        })
    };
    let link = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(SaveMethod::Rename),
        Err(e) => return Err(e),
    };
    // Renaming could replace a file we are not allowed to write; respect that.
    OpenOptions::new().write(true).open(path)?;
    if link.is_symlink() {
        return in_place("it is a symbolic link");
    }
    if !link.is_file() {
        return in_place("it is a device, not a regular file");
    }
    let Ok(probe) = tempfile::NamedTempFile::new_in(parent(path)) else {
        return in_place("its folder is not writable");
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if link.nlink() > 1 {
            return in_place("it has other hard links");
        }
        let ours = probe.as_file().metadata()?;
        if (ours.uid(), ours.gid()) != (link.uid(), link.gid()) {
            return in_place("it belongs to another user or group");
        }
    }
    drop(probe);
    Ok(SaveMethod::Rename)
}

/// Saves `doc` to `path`. On error the edits are still in `doc`.
pub fn save(doc: &mut Document, path: &Path, method: &SaveMethod) -> io::Result<FileStamp> {
    match method {
        SaveMethod::Rename => save_by_rename(doc, path)?,
        SaveMethod::InPlace { .. } => save_in_place(doc, path)?,
    }
    FileStamp::of(path)
}

fn temp_beside(path: &Path) -> io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".hexru-");
    // Private by default: an existing file may be, and gets its own mode back
    // once the contents are complete. New files follow the process umask.
    #[cfg(unix)]
    if !path.exists() {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(parent(path))
}

fn save_by_rename(doc: &mut Document, path: &Path) -> io::Result<()> {
    let mut temp = temp_beside(path)?;
    copy_to_new(&doc.snapshot(), temp.as_file_mut())?;
    if let Ok(meta) = fs::metadata(path) {
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    // The new file is in place; a failed directory sync only weakens
    // durability across a power cut, so it does not fail the save.
    #[cfg(unix)]
    let _ = File::open(parent(path)).and_then(|d| d.sync_all());
    doc.mark_saved();
    Ok(())
}

fn save_in_place(doc: &mut Document, path: &Path) -> io::Result<()> {
    let snap = doc.snapshot();
    let mut target = OpenOptions::new().read(true).write(true).open(path)?;
    let regular = target.metadata()?.is_file();
    let old_len = target.seek(SeekFrom::End(0))?;
    if !regular && old_len != snap.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a device cannot change size; undo insertions and deletions first",
        ));
    }

    let unmoved = snap
        .pieces_in(0..snap.len())
        .all(|(at, p)| p.origin == Origin::Added || p.start == at);
    if unmoved && snap.src.is_file(path) {
        patch(doc, &snap, &mut target, old_len, regular)?;
    } else {
        // Writing directly could overwrite bytes that are still to be read,
        // so build the whole result elsewhere first.
        let mut staged = tempfile::tempfile_in(parent(path)).or_else(|_| tempfile::tempfile())?;
        copy_to_new(&snap, &mut staged)?;
        let staged = Arc::new(FileSource::from_file(staged)?);
        let result = target
            .seek(SeekFrom::Start(0))
            .and_then(|_| copy_over(&Snapshot::new(staged.clone()), &mut target))
            .and_then(|()| finish(&target, regular, snap.len()));
        if let Err(e) = result {
            // The original may be half-written; keep working from the copy.
            doc.reset(staged, false);
            return Err(e);
        }
    }
    doc.reset(Arc::new(FileSource::open(path)?), true);
    Ok(())
}

/// What saving in place needs from a file; tests substitute a failing one.
trait Target: Read + Write + Seek {
    fn finish(&mut self, regular: bool, len: u64) -> io::Result<()>;
}

impl Target for File {
    fn finish(&mut self, regular: bool, len: u64) -> io::Result<()> {
        finish(self, regular, len)
    }
}

/// Writes only the added bytes, all of which are already where they belong.
/// If that fails, puts the old bytes back.
fn patch(
    doc: &mut Document,
    snap: &Snapshot,
    target: &mut impl Target,
    old_len: u64,
    regular: bool,
) -> io::Result<()> {
    let added = || {
        snap.pieces_in(0..snap.len())
            .filter(|(_, p)| p.origin == Origin::Added)
    };
    let mut backup = Vec::new();
    for (at, piece) in added() {
        let end = (at + piece.len).min(old_len);
        let mut old = vec![0; end.saturating_sub(at) as usize];
        target.seek(SeekFrom::Start(at))?;
        target.read_exact(&mut old)?;
        backup.push((at, old));
    }

    let mut write = || {
        for (at, piece) in added() {
            let start = piece.start as usize;
            target.seek(SeekFrom::Start(at))?;
            target.write_all(&snap.added[start..start + piece.len as usize])?;
        }
        target.finish(regular, snap.len())
    };
    let Err(error) = write() else { return Ok(()) };

    let mut restore = || {
        for (at, old) in &backup {
            target.seek(SeekFrom::Start(*at))?;
            target.write_all(old)?;
        }
        target.finish(regular, old_len)
    };
    if restore().is_err() {
        // Undo would read overwritten bytes as if they were the original.
        doc.forget_history();
    }
    Err(error)
}

fn finish(target: &File, regular: bool, len: u64) -> io::Result<()> {
    if regular {
        target.set_len(len)?;
    }
    target.sync_all()
}

/// Copies into an empty file, leaving holes where the data is all zero, so
/// that a sparse disk image stays sparse.
fn copy_to_new(snap: &Snapshot, out: &mut File) -> io::Result<()> {
    let zeros = [0; HOLE];
    let mut at = 0;
    while at < snap.len() {
        let chunk = snap.read(at, CHUNK)?;
        for block in chunk.chunks(HOLE) {
            if *block == zeros[..block.len()] {
                out.seek(SeekFrom::Current(block.len() as i64))?;
            } else {
                out.write_all(block)?;
            }
        }
        at += chunk.len() as u64;
    }
    // Seeking past the end alone does not make the file longer.
    out.set_len(snap.len())
}

fn copy_over(snap: &Snapshot, out: &mut File) -> io::Result<()> {
    let mut at = 0;
    while at < snap.len() {
        let chunk = snap.read(at, CHUNK)?;
        out.write_all(&chunk)?;
        at += chunk.len() as u64;
    }
    Ok(())
}

fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    fn setup(data: &[u8]) -> (tempfile::TempDir, PathBuf, Document) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.bin");
        fs::write(&path, data).unwrap();
        let doc = open(&path);
        (dir, path, doc)
    }
    fn open(path: &Path) -> Document {
        Document::new(Arc::new(FileSource::open(path).unwrap()))
    }
    fn all(d: &Document) -> Vec<u8> {
        d.read(0, d.len() as usize).unwrap()
    }
    fn in_place() -> SaveMethod {
        SaveMethod::InPlace {
            reason: "test".into(),
        }
    }
    fn is_in_place(path: &Path) -> bool {
        matches!(plan_save(path).unwrap(), SaveMethod::InPlace { .. })
    }

    #[test]
    fn rename_save_writes_content_and_keeps_mode() {
        let (dir, path, mut doc) = setup(b"hello");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        doc.insert(0, b">>");
        let stamp = save(&mut doc, &path, &SaveMethod::Rename).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b">>hello");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert!(stamp == FileStamp::of(&path).unwrap());
        assert!(!doc.is_modified());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no leftovers");
    }

    #[test]
    fn undo_works_after_rename_save() {
        let (_d, path, mut doc) = setup(b"hello");
        doc.delete(0..2);
        save(&mut doc, &path, &SaveMethod::Rename).unwrap();
        doc.undo();
        assert_eq!(all(&doc), b"hello");
        assert!(doc.is_modified());
        save(&mut doc, &path, &SaveMethod::Rename).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"hello");
    }

    #[test]
    fn plan_is_in_place_for_symlink_and_hardlink() {
        let (dir, path, _doc) = setup(b"x");
        assert!(!is_in_place(&path));
        assert!(!is_in_place(&dir.path().join("new")));
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(is_in_place(&link));
        fs::hard_link(&path, dir.path().join("hard")).unwrap();
        assert!(is_in_place(&path));
    }

    #[test]
    fn plan_refuses_unwritable_file() {
        let (_d, path, _doc) = setup(b"x");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        if fs::OpenOptions::new().write(true).open(&path).is_ok() {
            return; // root
        }
        assert_eq!(
            plan_save(&path).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn in_place_insert_is_correct() {
        let mut model: Vec<u8> = (0..3 << 20).map(|i| (i % 251) as u8).collect();
        let (_d, path, mut doc) = setup(&model);
        doc.insert(0, b"!");
        doc.delete(2_000_000..2_000_100);
        model.insert(0, b'!');
        model.drain(2_000_000..2_000_100);
        save(&mut doc, &path, &in_place()).unwrap();
        assert!(fs::read(&path).unwrap() == model);
        assert!(all(&doc) == model);
        assert!(!doc.is_modified());
        assert!(doc.undo().is_none());
    }

    #[test]
    fn marks_survive_in_place_save() {
        let (_d, path, mut doc) = setup(b"abcdef");
        doc.insert(0, b"!");
        doc.marks.set(3, "c");
        let before = doc.revision();
        save(&mut doc, &path, &in_place()).unwrap();
        assert_eq!(doc.marks.get(3).map(|m| m.name.as_str()), Some("c"));
        assert!(doc.revision() > before);
    }

    #[test]
    fn in_place_shrink_truncates() {
        let (_d, path, mut doc) = setup(b"abcdef");
        doc.delete(4..6);
        save(&mut doc, &path, &in_place()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"abcd");
    }

    #[test]
    fn in_place_overwrite_only_touches_edited_bytes() {
        let (_d, path, mut doc) = setup(b"abcdef");
        doc.overwrite(1, b"X");
        // Another program changes a byte we did not edit.
        fs::write(&path, b"abcdeZ").unwrap();
        save(&mut doc, &path, &in_place()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"aXcdeZ");
    }

    #[test]
    fn in_place_after_rename_save_writes_undone_bytes() {
        let (_d, path, mut doc) = setup(b"abcdef");
        doc.overwrite(1, b"X");
        save(&mut doc, &path, &SaveMethod::Rename).unwrap();
        doc.undo();
        save(&mut doc, &path, &in_place()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"abcdef");
    }

    #[test]
    fn failed_rename_save_leaves_original() {
        let (dir, path, mut doc) = setup(b"hello");
        doc.overwrite(0, b"J");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let root = fs::write(dir.path().join("probe"), b"").is_ok();
        let result = save(&mut doc, &path, &SaveMethod::Rename);
        let planned = is_in_place(&path);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        if root {
            return;
        }
        assert!(result.is_err());
        assert!(planned);
        assert_eq!(fs::read(&path).unwrap(), b"hello");
        assert!(doc.is_modified());
        assert_eq!(all(&doc), b"Jello");
    }

    /// Fails once `writes` have been made, and stays broken if `stuck`.
    struct Flaky {
        file: File,
        writes: usize,
        stuck: bool,
    }
    impl Read for Flaky {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.file.read(buf)
        }
    }
    impl Seek for Flaky {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }
    impl Write for Flaky {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.writes == 0 {
                self.writes = if self.stuck { 0 } else { usize::MAX };
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.writes -= 1;
            self.file.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Target for Flaky {
        fn finish(&mut self, regular: bool, len: u64) -> io::Result<()> {
            finish(&self.file, regular, len)
        }
    }
    fn failed_patch(stuck: bool) -> (tempfile::TempDir, PathBuf, Document) {
        let (dir, path, mut doc) = setup(b"original");
        doc.overwrite(0, b"XX");
        doc.overwrite(6, b"YYYY");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let mut target = Flaky {
            file,
            writes: 1,
            stuck,
        };
        let snap = doc.snapshot();
        assert!(patch(&mut doc, &snap, &mut target, 8, true).is_err());
        assert_eq!(all(&doc), b"XXiginYYYY");
        assert!(doc.is_modified());
        (dir, path, doc)
    }

    #[test]
    fn failed_patch_is_rolled_back() {
        let (_d, path, mut doc) = failed_patch(false);
        assert_eq!(fs::read(&path).unwrap(), b"original");
        doc.undo();
        doc.undo();
        assert_eq!(all(&doc), b"original");
        assert!(!doc.is_modified());
    }

    #[test]
    fn failed_patch_without_rollback_never_looks_saved() {
        let (_d, _path, mut doc) = failed_patch(true);
        while doc.undo().is_some() {}
        assert!(doc.is_modified());
        assert_eq!(all(&doc), b"XXiginYYYY");
    }

    #[test]
    fn rename_save_keeps_holes() {
        use std::os::unix::fs::MetadataExt;
        let (_d, path, _doc) = setup(b"");
        fs::File::create(&path).unwrap().set_len(32 << 20).unwrap();
        let mut doc = open(&path);
        doc.overwrite(5, b"x");
        save(&mut doc, &path, &SaveMethod::Rename).unwrap();
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(meta.len(), 32 << 20);
        assert!(meta.blocks() * 512 < 4 << 20, "{} blocks", meta.blocks());
        assert_eq!(open(&path).read(4, 3).unwrap(), b"\0x\0");
    }

    #[test]
    fn temp_file_for_an_existing_target_is_private() {
        let (_d, path, _doc) = setup(b"secret");
        let mode = |p: &Path| {
            let temp = temp_beside(p).unwrap();
            temp.as_file().metadata().unwrap().permissions().mode() & 0o777
        };
        assert_eq!(mode(&path), 0o600);
        assert_ne!(mode(&path.with_file_name("new")) & 0o200, 0);
    }
}
