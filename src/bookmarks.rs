//! Remembering bookmarks between sessions, one small file per path.

use crate::document::Marks;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use toml::Value;
use toml::de::{DeTable, DeValue};

/// The bookmarks kept in one state folder.
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The bookmarks remembered for `file`, including any past its end.
    pub fn load(&self, file: &Path) -> Result<Marks, String> {
        let (saved, path) = self.locate(file);
        let failed = |e: String| format!("bookmarks: {}: {e}", saved.display());
        let text = match fs::read_to_string(&saved) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Marks::default()),
            Err(e) => return Err(failed(e.to_string())),
        };
        parse(&text, &path).map_err(failed)
    }

    pub fn save(&self, file: &Path, marks: &Marks) -> io::Result<()> {
        let (saved, path) = self.locate(file);
        if marks.as_slice().is_empty() {
            return match fs::remove_file(saved) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let text = render(&path, marks)?;
        fs::create_dir_all(&self.dir)?;
        // Temporary files are readable only by their owner, and stay so.
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir)?;
        temp.write_all(text.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(saved).map_err(|e| e.error)?;
        Ok(())
    }

    /// The file that holds, or would hold, `file`'s bookmarks.
    pub fn stored_file(&self, file: &Path) -> PathBuf {
        self.locate(file).0
    }

    /// Renames a stored file out of the way, never onto an earlier one.
    pub fn set_aside(&self, saved: &Path) -> io::Result<()> {
        match fs::symlink_metadata(saved) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
        let aside = reserve_aside(saved)?;
        fs::rename(saved, &aside).inspect_err(|_| {
            // Only the empty placeholder; the rename's error matters more.
            let _ = fs::remove_file(&aside);
        })
    }

    /// Where `file`'s bookmarks live, and the path written inside.
    fn locate(&self, file: &Path) -> (PathBuf, String) {
        let full = fs::canonicalize(file)
            .or_else(|_| std::path::absolute(file))
            .unwrap_or_else(|_| file.to_path_buf());
        let hash = fnv1a(full.as_os_str().as_encoded_bytes());
        let saved = self.dir.join(format!("{hash:016x}.toml"));
        (saved, full.to_string_lossy().into_owned())
    }
}

/// Creates an empty file under a free `.bad` name, claiming that name.
fn reserve_aside(saved: &Path) -> io::Result<PathBuf> {
    let mut number = 1u32;
    loop {
        let mut name = saved.as_os_str().to_owned();
        name.push(".bad");
        if number > 1 {
            name.push(format!(".{number}"));
        }
        let aside = PathBuf::from(name);
        match fs::File::create_new(&aside) {
            Ok(_) => return Ok(aside),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => number += 1,
            Err(e) => return Err(e),
        }
    }
}

pub fn default_dir() -> Option<PathBuf> {
    let dirs = directories::BaseDirs::new()?;
    let base = dirs.state_dir().unwrap_or(dirs.data_local_dir());
    Some(base.join("hexru").join("bookmarks"))
}

fn render(path: &str, marks: &Marks) -> io::Result<String> {
    let mut text = format!("path = {}\n", Value::from(path));
    for mark in marks.as_slice() {
        let offset = i64::try_from(mark.offset)
            .map_err(|_| io::Error::new(ErrorKind::InvalidData, "offset too large to remember"))?;
        let name = Value::from(mark.name.as_str());
        text += &format!("\n[[bookmark]]\noffset = {offset}\nname = {name}\n");
    }
    Ok(text)
}

/// Reads a bookmark file; one written for another path holds nothing.
fn parse(text: &str, path: &str) -> Result<Marks, String> {
    let root = DeTable::parse(text).map_err(|e| e.message().to_string())?;
    let root = root.get_ref();
    let stored = root.get("path").and_then(|v| v.get_ref().as_str());
    let mut marks = Marks::default();
    if stored.ok_or("no path")? != path {
        return Ok(marks);
    }
    let Some(list) = root.get("bookmark") else {
        return Ok(marks);
    };
    for entry in list.get_ref().as_array().ok_or("bookmark is not a list")? {
        let (offset, name) = entry
            .get_ref()
            .as_table()
            .and_then(mark)
            .ok_or("bad bookmark")?;
        marks.set(offset, name);
    }
    Ok(marks)
}

fn mark<'a>(table: &'a DeTable) -> Option<(u64, &'a str)> {
    let DeValue::Integer(n) = table.get("offset")?.get_ref() else {
        return None;
    };
    let offset = i64::from_str_radix(n.as_str(), n.radix()).ok()?;
    let name = table.get("name")?.get_ref().as_str()?;
    Some((u64::try_from(offset).ok()?, name))
}

/// 64-bit FNV-1a; unlike `DefaultHasher`, the same in every Rust version.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::{TempDir, tempdir};

    fn marks(list: &[(u64, &str)]) -> Marks {
        let mut marks = Marks::default();
        for &(offset, name) in list {
            marks.set(offset, name);
        }
        marks
    }

    fn setup() -> (TempDir, Store, PathBuf) {
        let dir = tempdir().unwrap();
        let file = dir.path().join("f");
        fs::write(&file, b"data").unwrap();
        let store = Store::new(dir.path().join("state"));
        (dir, store, file)
    }

    /// The one file in the store's folder.
    fn stored(store: &Store) -> PathBuf {
        let mut entries = fs::read_dir(&store.dir).unwrap();
        let path = entries.next().unwrap().unwrap().path();
        assert!(entries.next().is_none());
        path
    }

    #[test]
    fn round_trips() {
        let (dir, store, file) = setup();
        let other = dir.path().join("g");
        let first = marks(&[
            (0, "say \"hi\" and '''bye'''"),
            (1, "two\nlines\r\n\t\\ \u{0} \"\"\""),
            (2, "é"),
            (i64::MAX as u64, ""),
        ]);
        let second = marks(&[(7, "other")]);
        store.save(&file, &first).unwrap();
        store.save(&other, &second).unwrap();
        assert_eq!(store.load(&file), Ok(first));
        assert_eq!(store.load(&other), Ok(second));
        assert_eq!(store.load(&dir.path().join("h")), Ok(Marks::default()));
    }

    #[test]
    fn file_is_named_by_a_stable_hash() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        let (_dir, store, file) = setup();
        store.save(&file, &marks(&[(1, "a")])).unwrap();
        let canonical = fs::canonicalize(&file).unwrap();
        let hash = fnv1a(canonical.as_os_str().as_encoded_bytes());
        assert_eq!(stored(&store), store.dir.join(format!("{hash:016x}.toml")));
    }

    #[test]
    fn relative_and_absolute_paths_agree() {
        let (dir, store, file) = setup();
        let name = dir.path().file_name().unwrap();
        let roundabout = dir.path().join("..").join(name).join("f");
        store.save(&roundabout, &marks(&[(3, "x")])).unwrap();
        assert_eq!(store.load(&file), Ok(marks(&[(3, "x")])));
    }

    #[test]
    fn missing_file_is_remembered_by_its_absolute_path() {
        let (dir, store, _) = setup();
        let gone = dir.path().join("gone");
        store.save(&gone, &marks(&[(3, "x")])).unwrap();
        assert_eq!(store.load(&gone), Ok(marks(&[(3, "x")])));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn paths_that_are_not_utf8_stay_apart() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let (dir, store, _) = setup();
        let [a, b] = [b"\xfe", b"\xff"].map(|n| dir.path().join(OsStr::from_bytes(n)));
        store.save(&a, &marks(&[(1, "a")])).unwrap();
        store.save(&b, &marks(&[(2, "b")])).unwrap();
        assert_eq!(store.load(&a), Ok(marks(&[(1, "a")])));
        assert_eq!(store.load(&b), Ok(marks(&[(2, "b")])));
    }

    #[test]
    fn empty_marks_remove_the_file() {
        let (_dir, store, file) = setup();
        store.save(&file, &Marks::default()).unwrap();
        store.save(&file, &marks(&[(1, "a")])).unwrap();
        store.save(&file, &Marks::default()).unwrap();
        assert_eq!(fs::read_dir(&store.dir).unwrap().count(), 0);
        assert_eq!(store.load(&file), Ok(Marks::default()));
    }

    #[test]
    fn missing_folder_is_created() {
        let (dir, _, file) = setup();
        let store = Store::new(dir.path().join("a/b/c"));
        store.save(&file, &marks(&[(1, "a")])).unwrap();
        assert_eq!(store.load(&file), Ok(marks(&[(1, "a")])));
    }

    #[test]
    fn offset_too_large_is_an_error_and_keeps_the_old_file() {
        let (_dir, store, file) = setup();
        store.save(&file, &marks(&[(1, "a")])).unwrap();
        for offset in [i64::MAX as u64 + 1, u64::MAX] {
            let error = store.save(&file, &marks(&[(offset, "")])).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
        assert_eq!(store.load(&file), Ok(marks(&[(1, "a")])));
    }

    #[test]
    fn another_path_counts_as_none() {
        let (_dir, store, file) = setup();
        store.save(&file, &marks(&[(1, "a")])).unwrap();
        let text = "path = \"/elsewhere\"\n[[bookmark]]\noffset = 1\nname = \"\"\n";
        fs::write(stored(&store), text).unwrap();
        assert_eq!(store.load(&file), Ok(Marks::default()));
    }

    #[test]
    fn damaged_file_is_an_error_not_a_panic() {
        let (_dir, store, file) = setup();
        store.save(&file, &marks(&[(1, "a")])).unwrap();
        let saved = stored(&store);
        let good = fs::read_to_string(&saved).unwrap();
        let head = good.split("[[bookmark]]").next().unwrap().to_string();
        let entry = |body: &str| format!("{head}[[bookmark]]\n{body}\n").into_bytes();
        let damaged = [
            good.as_bytes()[..good.len() - 3].to_vec(),
            entry("offset = -1\nname = \"\""),
            entry("offset = 9223372036854775808\nname = \"\""),
            entry("offset = \"1\"\nname = \"\""),
            entry("offset = 1\nname = 2"),
            entry("name = \"\""),
            entry("offset = 1"),
            format!("{head}bookmark = 3\n").into_bytes(),
            format!("{head}bookmark = [3]\n").into_bytes(),
            b"[[bookmark]]\noffset = 1\nname = \"\"\n".to_vec(),
            b"\xff\xfe".to_vec(),
        ];
        for bytes in damaged {
            fs::write(&saved, &bytes).unwrap();
            let result = store.load(&file);
            let text = String::from_utf8_lossy(&bytes);
            assert!(
                result.as_ref().is_err_and(|e| e.starts_with("bookmarks: ")),
                "{text}: {result:?}"
            );
        }
    }

    #[test]
    fn errors_name_the_stored_file() {
        let (_dir, store, file) = setup();
        store.save(&file, &marks(&[(1, "a")])).unwrap();
        let saved = stored(&store);
        for bytes in [&b"nonsense ["[..], b"\xff"] {
            fs::write(&saved, bytes).unwrap();
            let error = store.load(&file).unwrap_err();
            assert!(error.contains(&saved.display().to_string()), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store, file) = setup();
        for name in ["a", "b"] {
            store.save(&file, &marks(&[(1, name)])).unwrap();
            let mode = fs::metadata(stored(&store)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn default_folder_is_hexrus_own() {
        assert!(default_dir().is_some_and(|d| d.ends_with("hexru/bookmarks")));
    }
}
