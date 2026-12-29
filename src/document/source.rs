//! Positioned, cached reads from the original file.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, ErrorKind, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

const PAGE: usize = 64 * 1024;
const MAX_PAGES: usize = 256;
/// Reads this large come from scans and saves; caching them would evict the
/// pages the user is looking at.
const BYPASS: usize = 1 << 20;

pub trait ByteSource: Send + Sync {
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Fills all of `buf`, or errors with `UnexpectedEof`.
    fn read_exact_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()>;
    /// Forgets cached data after the file changed.
    fn drop_cache(&self) {}
    /// Whether this source is known to be the file currently at `path`.
    fn is_file(&self, _path: &Path) -> bool {
        false
    }
}

#[derive(Default)]
struct Cache {
    pages: HashMap<u64, (u64, Arc<[u8]>)>,
    clock: u64,
}

pub struct FileSource {
    file: File,
    len: u64,
    cache: Mutex<Cache>,
}

impl FileSource {
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::from_file(File::open(path)?)
    }

    pub fn from_file(mut file: File) -> io::Result<Self> {
        let meta = file.metadata()?;
        if meta.is_dir() {
            return Err(io::Error::new(ErrorKind::IsADirectory, "is a directory"));
        }
        let len = if meta.is_file() {
            meta.len()
        } else {
            // Block devices report a length of 0 in their metadata.
            file.seek(SeekFrom::End(0))?
        };
        Ok(Self {
            file,
            len,
            cache: Mutex::default(),
        })
    }

    fn page(&self, index: u64) -> io::Result<Arc<[u8]>> {
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.clock += 1;
            let now = cache.clock;
            if let Some((used, page)) = cache.pages.get_mut(&index) {
                *used = now;
                return Ok(page.clone());
            }
        }
        let start = index * PAGE as u64;
        let mut data = vec![0; (self.len - start).min(PAGE as u64) as usize];
        read_full(&self.file, start, &mut data)?;
        let page: Arc<[u8]> = data.into();

        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.pages.len() >= MAX_PAGES && !cache.pages.contains_key(&index) {
            let oldest = cache.pages.iter().min_by_key(|(_, (used, _))| *used);
            if let Some(oldest) = oldest.map(|(k, _)| *k) {
                cache.pages.remove(&oldest);
            }
        }
        let now = cache.clock;
        cache.pages.insert(index, (now, page.clone()));
        Ok(page)
    }

    #[cfg(test)]
    fn cached_pages(&self) -> usize {
        self.cache.lock().unwrap().pages.len()
    }
}

impl ByteSource for FileSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_exact_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        check_bounds(self.len, off, buf.len())?;
        if buf.len() >= BYPASS {
            return read_full(&self.file, off, buf);
        }
        let mut done = 0;
        while done < buf.len() {
            let at = off + done as u64;
            let page = self.page(at / PAGE as u64)?;
            let from = (at % PAGE as u64) as usize;
            let n = (page.len() - from).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&page[from..from + n]);
            done += n;
        }
        Ok(())
    }

    fn drop_cache(&self) {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache.pages.clear();
    }

    #[cfg(unix)]
    fn is_file(&self, path: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let id = |m: std::fs::Metadata| (m.dev(), m.ino());
        match (self.file.metadata(), std::fs::metadata(path)) {
            (Ok(a), Ok(b)) => id(a) == id(b),
            _ => false,
        }
    }
}

/// An in-memory source, for new files and tests.
pub struct MemSource(pub Vec<u8>);

impl ByteSource for MemSource {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    fn read_exact_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        check_bounds(self.len(), off, buf.len())?;
        let off = off as usize;
        buf.copy_from_slice(&self.0[off..off + buf.len()]);
        Ok(())
    }
}

fn check_bounds(len: u64, off: u64, n: usize) -> io::Result<()> {
    match off.checked_add(n as u64) {
        Some(end) if end <= len => Ok(()),
        _ => Err(ErrorKind::UnexpectedEof.into()),
    }
}

fn read_full(file: &File, mut off: u64, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        match read_at(file, buf, off) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                off += n as u64;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, off)
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, off)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{ErrorKind, Write};

    fn file(n: usize) -> (tempfile::NamedTempFile, Vec<u8>) {
        let data: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(&data).unwrap();
        (f, data)
    }

    #[test]
    fn reads_across_page_boundary() {
        let (f, data) = file(200_000);
        let s = FileSource::open(f.path()).unwrap();
        assert_eq!(s.len(), 200_000);
        let mut buf = [0; 100];
        s.read_exact_at(65_500, &mut buf).unwrap();
        assert_eq!(buf[..], data[65_500..65_600]);
    }

    #[test]
    fn large_reads_bypass_the_cache_and_match() {
        let (f, data) = file(3 << 20);
        let s = FileSource::open(f.path()).unwrap();
        let mut buf = vec![0; 2 << 20];
        s.read_exact_at(777, &mut buf).unwrap();
        assert!(buf[..] == data[777..777 + (2 << 20)]);
        assert_eq!(s.cached_pages(), 0);
    }

    #[test]
    fn cache_is_bounded() {
        let (f, _) = file((MAX_PAGES + 10) * PAGE);
        let s = FileSource::open(f.path()).unwrap();
        for p in 0..MAX_PAGES + 10 {
            s.read_exact_at((p * PAGE) as u64, &mut [0]).unwrap();
        }
        assert_eq!(s.cached_pages(), MAX_PAGES);
    }

    #[test]
    fn read_past_end_is_unexpected_eof() {
        let (f, _) = file(10);
        let s = FileSource::open(f.path()).unwrap();
        let e = s.read_exact_at(8, &mut [0; 4]).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::UnexpectedEof);
        let e = s.read_exact_at(u64::MAX - 1, &mut [0; 4]).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::UnexpectedEof);
    }

    #[test]
    fn truncated_after_open_errors() {
        let (f, _) = file(200_000);
        let s = FileSource::open(f.path()).unwrap();
        f.as_file().set_len(0).unwrap();
        assert!(s.read_exact_at(100_000, &mut [0; 4]).is_err());
    }

    #[test]
    fn directory_is_rejected() {
        let d = tempfile::tempdir().unwrap();
        assert!(FileSource::open(d.path()).is_err());
    }
}
