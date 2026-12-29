//! The built-in and the user's templates, and which of them fits a file.

use super::{Match, Template};
use crate::document::Snapshot;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const BUILTIN: [(&str, &str); 3] = [
    ("elf", include_str!("../../templates/elf.toml")),
    ("png", include_str!("../../templates/png.toml")),
    ("zip", include_str!("../../templates/zip.toml")),
];
const MAX_FILE: u64 = 1 << 20;

/// User templates first, then built-in, each by name.
pub struct Library {
    templates: Vec<Named>,
}

#[derive(Clone)]
struct Named {
    name: String,
    user: bool,
    template: Arc<Template>,
}

impl Library {
    pub fn builtin() -> Library {
        let templates = BUILTIN.iter().filter_map(|&(name, text)| {
            // The tests check that all of them parse.
            let template = Template::parse(text).ok()?;
            Some(Named {
                name: name.into(),
                user: false,
                template: Arc::new(template),
            })
        });
        Library {
            templates: templates.collect(),
        }
    }

    /// Reads `*.toml`; a missing folder is not a problem. A file that does not
    /// parse keeps its version from `previous`, if any, and each mistake is
    /// reported as `NAME line N: …`.
    pub fn load(dir: Option<&Path>, previous: &Library) -> (Library, Vec<String>) {
        let mut problems = Vec::new();
        let mut templates = dir.map_or_else(Vec::new, |d| user(d, previous, &mut problems));
        templates.sort_by(|a, b| a.name.cmp(&b.name));
        let mut builtin = Library::builtin().templates;
        builtin.retain(|b| !templates.iter().any(|t| t.name == b.name));
        templates.append(&mut builtin);
        (Library { templates }, problems)
    }

    pub fn names(&self) -> Vec<&str> {
        self.templates.iter().map(|t| t.name.as_str()).collect()
    }

    pub fn get(&self, name: &str) -> Option<Arc<Template>> {
        let found = self.templates.iter().find(|t| t.name == name);
        found.map(|t| t.template.clone())
    }

    /// The first template that fits the start of the file.
    pub fn matching(&self, s: &Snapshot) -> Option<(&str, Arc<Template>)> {
        let found = self
            .templates
            .iter()
            .find(|t| t.template.matches.iter().any(|m| fits(m, s)));
        found.map(|t| (t.name.as_str(), t.template.clone()))
    }
}

fn fits(m: &Match, s: &Snapshot) -> bool {
    let len = m.bytes.len();
    if m.offset.saturating_add(len as u64) > s.len() {
        return false;
    }
    s.read(m.offset, len).is_ok_and(|read| {
        let mut pairs = read.iter().zip(&m.bytes);
        pairs.all(|(&byte, &(value, mask))| byte & mask == value)
    })
}

/// The templates in the folder, in no particular order.
fn user(dir: &Path, previous: &Library, problems: &mut Vec<String>) -> Vec<Named> {
    let listed = std::fs::read_dir(dir).and_then(|entries| {
        let paths = entries.map(|e| e.map(|e| e.path()));
        paths.collect::<io::Result<Vec<PathBuf>>>()
    });
    let mut paths = match listed {
        Ok(paths) => paths,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            problems.push(format!("{}: {e}", dir.display()));
            let kept = previous.templates.iter().filter(|t| t.user);
            return kept.cloned().collect();
        }
    };
    // So that mistakes are reported in the order of the names.
    paths.sort();
    let mut templates = Vec::new();
    for path in paths {
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|n| n.to_str()) else {
            continue;
        };
        match read(&path) {
            Ok(None) => continue,
            Ok(Some(text)) => match Template::parse(&text) {
                Ok(template) => {
                    templates.push(Named {
                        name: name.into(),
                        user: true,
                        template: Arc::new(template),
                    });
                    continue;
                }
                Err(mistakes) => problems.extend(
                    mistakes
                        .iter()
                        .map(|m| format!("{name} line {}: {}", m.line, m.text)),
                ),
            },
            Err(e) => problems.push(format!("{name}: {e}")),
        }
        let last = previous.templates.iter().find(|t| t.user && t.name == name);
        templates.extend(last.cloned());
    }
    templates
}

/// The text of a file, or `None` if there is no regular file there.
fn read(path: &Path) -> io::Result<Option<String>> {
    let too_large = || io::Error::other("larger than 1 MiB");
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        // A link to nothing, such as an editor's lock file.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    // Anything else, such as a pipe, might never end.
    if !metadata.is_file() {
        return Ok(None);
    }
    if metadata.len() > MAX_FILE {
        return Err(too_large());
    }
    let mut text = String::new();
    // It may have grown since.
    let mut file = File::open(path)?.take(MAX_FILE + 1);
    file.read_to_string(&mut text)?;
    if text.len() as u64 > MAX_FILE {
        return Err(too_large());
    }
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Document, source::MemSource};
    use crate::template::{Fields, start};
    use std::time::{Duration, Instant};

    fn snapshot(bytes: &[u8]) -> Snapshot {
        Document::new(Arc::new(MemSource(bytes.to_vec()))).snapshot()
    }

    fn run(name: &str, bytes: &[u8]) -> Fields {
        let template = Library::builtin().get(name).unwrap();
        let run = start(template, snapshot(bytes));
        run.events
            .recv_timeout(Duration::from_secs(20))
            .unwrap()
            .unwrap()
    }

    fn find(f: &Fields, path: &str) -> Option<u32> {
        (0..f.items().len() as u32).find(|&i| f.path(i) == path)
    }

    fn index(f: &Fields, path: &str) -> u32 {
        find(f, path).unwrap_or_else(|| panic!("no {path}: {:?}", f.problem()))
    }

    fn value<'a>(f: &'a Fields, path: &str) -> &'a str {
        &f.items()[index(f, path) as usize].value
    }

    /// Every value at a path, in the order read.
    fn all<'a>(f: &'a Fields, path: &str) -> Vec<&'a str> {
        let items = (0..).zip(f.items());
        let found = items.filter(|&(i, _)| f.path(i) == path);
        found.map(|(_, x)| x.value.as_str()).collect()
    }

    fn place(f: &Fields, path: &str) -> (u64, u64) {
        let field = &f.items()[index(f, path) as usize];
        (field.start, field.end)
    }

    /// Appends numbers of a given width in one byte order.
    struct Bytes {
        out: Vec<u8>,
        big: bool,
    }

    impl Bytes {
        fn new(big: bool) -> Self {
            Self {
                out: Vec::new(),
                big,
            }
        }

        fn raw(&mut self, bytes: &[u8]) -> &mut Self {
            self.out.extend_from_slice(bytes);
            self
        }

        fn num(&mut self, width: usize, n: u64) -> &mut Self {
            let bytes = n.to_le_bytes();
            let mut bytes = bytes[..width].to_vec();
            if self.big {
                bytes.reverse();
            }
            self.raw(&bytes)
        }

        fn u8(&mut self, n: u64) -> &mut Self {
            self.num(1, n)
        }
        fn u16(&mut self, n: u64) -> &mut Self {
            self.num(2, n)
        }
        fn u32(&mut self, n: u64) -> &mut Self {
            self.num(4, n)
        }
        fn u64(&mut self, n: u64) -> &mut Self {
            self.num(8, n)
        }

        fn len(&self) -> u64 {
            self.out.len() as u64
        }
    }

    const TEXT: &[u8] = &[0x90, 0x90, 0x90, 0xc3];
    const NAMES: &[u8] = b"\0.text\0.bss\0.shstrtab\0";

    struct Elf {
        bytes: Vec<u8>,
        text: u64,
        sections: u64,
    }

    /// A header, one program header, `.text`, the names, and the headers of
    /// the null section, `.text`, `.bss` and `.shstrtab`.
    fn elf(wide: bool, big: bool) -> Elf {
        let word = if wide { 8 } else { 4 };
        let (ehsize, phentsize, shentsize) = if wide { (64, 56, 64) } else { (52, 32, 40) };
        let text = ehsize + phentsize;
        let names = text + TEXT.len() as u64;
        let sections = names + NAMES.len() as u64;
        let mut b = Bytes::new(big);
        b.raw(b"\x7fELF")
            .u8(if wide { 2 } else { 1 })
            .u8(if big { 2 } else { 1 })
            .u8(1)
            .raw(&[0; 9]);
        b.u16(2).u16(62).u32(1);
        b.num(word, 0x401000).num(word, ehsize).num(word, sections);
        b.u32(0).u16(ehsize).u16(phentsize).u16(1);
        b.u16(shentsize).u16(4).u16(3);
        assert_eq!(b.len(), ehsize);
        b.u32(1);
        if wide {
            b.u32(5);
        }
        for n in [text, 0x401000, 0x401000, 4, 4] {
            b.num(word, n);
        }
        if !wide {
            b.u32(5);
        }
        b.num(word, 0x1000);
        b.raw(TEXT).raw(NAMES);
        for (name, kind, offset, size) in [
            (0, 0, 0, 0),
            (1, 1, text, 4),
            (7, 8, names, 4096),
            (12, 3, names, NAMES.len() as u64),
        ] {
            b.u32(name).u32(kind);
            for n in [0, 0, offset, size] {
                b.num(word, n);
            }
            b.u32(0).u32(0).num(word, 1).num(word, 0);
        }
        assert_eq!(b.len(), sections + 4 * shentsize);
        Elf {
            bytes: b.out,
            text,
            sections,
        }
    }

    fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
        let mut b = Bytes::new(true);
        b.u32(data.len() as u64).raw(kind).raw(data).u32(0xdeadbeef);
        b.out
    }

    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

    fn png_of(chunks: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut png = SIGNATURE.to_vec();
        for (kind, data) in chunks {
            png.extend(chunk(kind, data));
        }
        png
    }

    fn ihdr() -> Vec<u8> {
        let mut b = Bytes::new(true);
        b.u32(640).u32(480).u8(8).u8(3).u8(0).u8(0).u8(1);
        b.out
    }

    fn png() -> Vec<u8> {
        png_of(&[
            (b"IHDR", &ihdr()),
            (b"tEXt", b"Title\0hexru"),
            (b"IDAT", &[1, 2, 3, 4, 5]),
            (b"IEND", b""),
        ])
    }

    const MAX32: u64 = 0xffff_ffff;

    /// The id of the zip64 extra record, and of an extended timestamp.
    const ZIP64: u16 = 1;
    const UT: u16 = 0x5455;

    /// An archive of `a.txt` and `dir/b.bin`, the second with its sizes only
    /// after its data. With `zip64`, the second's sizes and offset are in a
    /// zip64 extra field, and the counts and offset in a zip64 end record.
    fn zip(zip64: bool, comment: &[u8]) -> Vec<u8> {
        archive(zip64.then_some(&[ZIP64]), comment)
    }

    /// As `zip`; `wide` gives the ids of the second entry's extra records, of
    /// which `ZIP64` holds its sizes and offset.
    fn archive(wide: Option<&[u16]>, comment: &[u8]) -> Vec<u8> {
        let zip64 = wide.is_some();
        let files: [(&[u8], &[u8], u64); 2] =
            [(b"a.txt", b"hello", 0), (b"dir/b.bin", &[7; 11], 8)];
        let mut b = Bytes::new(false);
        let mut offsets = Vec::new();
        for (name, data, flags) in files {
            offsets.push(b.len());
            let size = if flags == 8 { 0 } else { data.len() as u64 };
            b.raw(b"PK\x03\x04").u16(20).u16(flags).u16(0).u16(0).u16(0);
            b.u32(0).u32(size).u32(size);
            b.u16(name.len() as u64).u16(0).raw(name).raw(data);
            if flags == 8 {
                let size = data.len() as u64;
                b.raw(b"PK\x07\x08").u32(0).u32(size).u32(size);
            }
        }
        let directory = b.len();
        for ((name, data, flags), offset) in files.into_iter().zip(offsets) {
            let records = wide.filter(|_| flags == 8);
            let wide = records.is_some();
            let size = data.len() as u64;
            let mut extra = Bytes::new(false);
            for &id in records.into_iter().flatten() {
                if id == ZIP64 {
                    extra.u16(1).u16(24).u64(size).u64(size).u64(offset);
                } else {
                    extra.u16(id.into()).u16(5).raw(&[3, 0, 0, 0, 0]);
                }
            }
            let short = |n| if wide { MAX32 } else { n };
            b.raw(b"PK\x01\x02").u16(45).u16(20).u16(flags).u16(0);
            b.u16(0).u16(0).u32(0).u32(short(size)).u32(short(size));
            b.u16(name.len() as u64).u16(extra.len()).u16(0);
            b.u16(0).u16(0).u32(0).u32(short(offset)).raw(name);
            b.raw(&extra.out);
        }
        let size = b.len() - directory;
        if zip64 {
            let record = b.len();
            b.raw(b"PK\x06\x06").u64(44).u16(45).u16(45).u32(0).u32(0);
            b.u64(2).u64(2).u64(size).u64(directory);
            b.raw(b"PK\x06\x07").u32(0).u64(record).u32(1);
        }
        b.raw(b"PK\x05\x06").u16(0).u16(0);
        if zip64 {
            b.u16(0xffff).u16(0xffff).u32(MAX32).u32(MAX32);
        } else {
            b.u16(2).u16(2).u32(size).u32(directory);
        }
        b.u16(comment.len() as u64).raw(comment);
        b.out
    }

    #[test]
    fn built_in_templates_parse() {
        assert_eq!(Library::builtin().names(), ["elf", "png", "zip"]);
    }

    #[test]
    fn png_fields() {
        let mut bytes = png();
        let end = bytes.len() as u64;
        bytes.extend([9, 9, 9]);
        let f = run("png", &bytes);
        assert_eq!(f.problem(), None);
        assert_eq!(value(&f, "chunks"), "4 items");
        assert_eq!(value(&f, "chunks[0]"), "IHDR");
        assert_eq!(value(&f, "chunks[0].width"), "640");
        assert_eq!(value(&f, "chunks[0].height"), "480");
        assert_eq!(value(&f, "chunks[0].colour"), "palette (3)");
        assert_eq!(value(&f, "chunks[0].interlace"), "Adam7 (1)");
        assert_eq!(value(&f, "chunks[1]"), "tEXt");
        assert_eq!(value(&f, "chunks[1].keyword"), "Title");
        assert_eq!(value(&f, "chunks[1].text"), "hexru");
        assert_eq!(value(&f, "chunks[2].data"), "01 02 03 04 05");
        assert_eq!(value(&f, "chunks[3]"), "IEND");
        assert_eq!(value(&f, "chunks[3].crc"), "0xdeadbeef");
        assert_eq!(place(&f, "chunks"), (8, end));
        assert!((end..end + 3).all(|at| f.at(at).is_none()));
    }

    #[test]
    fn png_describes_the_other_chunks() {
        let f = run(
            "png",
            &png_of(&[
                (b"PLTE", &[255, 0, 0, 0, 128, 0]),
                (b"pHYs", &[0, 0, 11, 19, 0, 0, 11, 19, 1]),
                (b"gAMA", &[0, 0, 177, 143]),
                (b"tIME", &[7, 234, 12, 28, 13, 5, 59]),
                (b"IEND", b""),
            ]),
        );
        assert_eq!(f.problem(), None);
        assert_eq!(value(&f, "chunks[0].colours[1]"), "0, 128, 0");
        assert_eq!(value(&f, "chunks[1].x"), "2835");
        assert_eq!(value(&f, "chunks[1].unit"), "metre (1)");
        assert_eq!(value(&f, "chunks[2].gamma"), "45455");
        assert_eq!(value(&f, "chunks[3].year"), "2026");
        assert_eq!(value(&f, "chunks[3].second"), "59");
        for i in 0..4 {
            assert_eq!(find(&f, &format!("chunks[{i}].data")), None);
        }
    }

    #[test]
    fn a_png_chunk_too_short_for_its_fields_shows_its_data() {
        for (kind, needed, first) in [
            (b"IHDR", 13, "width"),
            (b"pHYs", 9, "x"),
            (b"gAMA", 4, "gamma"),
            (b"tIME", 7, "year"),
        ] {
            for len in [0, needed - 1, needed] {
                let data = vec![1; len];
                let f = run("png", &png_of(&[(kind, &data), (b"IEND", b"")]));
                let case = format!("{} {len}", String::from_utf8_lossy(kind));
                assert_eq!(f.problem(), None, "{case}");
                let whole = find(&f, "chunks[0].data");
                assert_eq!(whole.is_some(), len < needed, "{case}");
                let named = find(&f, &format!("chunks[0].{first}"));
                assert_eq!(named.is_some(), len >= needed, "{case}");
                if len < needed {
                    let (from, to) = place(&f, "chunks[0].data");
                    assert_eq!(to - from, len as u64, "{case}");
                }
                assert_eq!(value(&f, "chunks[1]"), "IEND", "{case}");
            }
        }
    }

    #[test]
    fn a_bad_png_chunk_does_not_lose_the_next_ones() {
        // No zero ends the keyword, and the palette is far too long.
        let long = [0; 771];
        let f = run(
            "png",
            &png_of(&[(b"tEXt", b"Title"), (b"PLTE", &long), (b"IEND", b"")]),
        );
        assert!(f.problem().is_some());
        assert_eq!(value(&f, "chunks[2]"), "IEND");
        assert_eq!(find(&f, "chunks[1].colours"), None);
    }

    #[test]
    fn elf_fields() {
        for (wide, big) in [(false, false), (false, true), (true, false), (true, true)] {
            let sample = elf(wide, big);
            let f = run("elf", &sample.bytes);
            let case = format!("wide {wide}, big {big}");
            assert_eq!(f.problem(), None, "{case}");
            assert_eq!(
                value(&f, "ident.class"),
                ["ELF32 (1)", "ELF64 (2)"][usize::from(wide)]
            );
            assert_eq!(value(&f, "header.type"), "EXEC (2)", "{case}");
            assert_eq!(value(&f, "header.machine"), "x86-64 (62)", "{case}");
            assert_eq!(value(&f, "header.entry"), "0x401000", "{case}");
            assert_eq!(value(&f, "programs"), "1 item", "{case}");
            assert_eq!(value(&f, "programs[0]"), "LOAD (1)", "{case}");
            assert_eq!(value(&f, "programs[0].flags"), "0x5", "{case}");
            assert_eq!(value(&f, "sections"), "4 items", "{case}");
            assert_eq!(value(&f, "sections[1]"), ".text", "{case}");
            assert_eq!(value(&f, "sections[1].type"), "PROGBITS (1)", "{case}");
            assert_eq!(value(&f, "sections[2]"), ".bss", "{case}");
            assert_eq!(value(&f, "sections[3]"), ".shstrtab", "{case}");
            let text = (sample.text, sample.text + 4);
            assert_eq!(place(&f, "sections[1].contents"), text, "{case}");
            assert_eq!(f.at(sample.text), find(&f, "sections[1].contents"));
            assert_eq!(find(&f, "sections[0].contents"), None, "{case}");
            assert_eq!(find(&f, "sections[2].contents"), None, "{case}");
        }
    }

    /// Puts `n` where the sample has a number of `width` bytes.
    fn put(bytes: &mut [u8], at: u64, width: usize, big: bool, n: u64) {
        let mut b = Bytes::new(big);
        b.num(width, n);
        bytes[at as usize..][..width].copy_from_slice(&b.out);
    }

    /// Moves a number of the header into section 0, as for files with too
    /// many sections or segments, and runs the result.
    fn extended(wide: bool, big: bool, field: &str, mark: u64) -> Fields {
        let mut sample = elf(wide, big);
        // In the header, then in section 0.
        let (at, to, width, n) = match (field, wide) {
            ("shnum", false) => (48, 20, 4, 4),
            ("shnum", true) => (60, 32, 8, 4),
            ("shstrndx", false) => (50, 24, 4, 3),
            ("shstrndx", true) => (62, 40, 4, 3),
            (_, false) => (44, 28, 4, 1),
            (_, true) => (56, 44, 4, 1),
        };
        put(&mut sample.bytes, at, 2, big, mark);
        put(&mut sample.bytes, sample.sections + to, width, big, n);
        run("elf", &sample.bytes)
    }

    fn check_extended(field: &str, mark: u64, real: &str) {
        for (wide, big) in [(false, false), (false, true), (true, false), (true, true)] {
            let f = extended(wide, big, field, mark);
            let case = format!("wide {wide}, big {big}");
            assert_eq!(f.problem(), None, "{case}");
            let header = all(&f, &format!("header.{field}"));
            assert_eq!(header, [&mark.to_string(), real], "{case}");
            assert_eq!(value(&f, "programs"), "1 item", "{case}");
            assert_eq!(value(&f, "sections"), "4 items", "{case}");
            assert_eq!(value(&f, "sections[1]"), ".text", "{case}");
        }
    }

    #[test]
    fn elf_section_count_from_section_0() {
        check_extended("shnum", 0, "4");
    }

    #[test]
    fn elf_name_table_index_from_section_0() {
        check_extended("shstrndx", 0xffff, "3");
    }

    #[test]
    fn elf_segment_count_from_section_0() {
        check_extended("phnum", 0xffff, "1");
    }

    #[test]
    fn elf_without_a_name_table() {
        let mut sample = elf(true, false);
        // shstrndx
        sample.bytes[62] = 0;
        let f = run("elf", &sample.bytes);
        assert_eq!(f.problem(), None);
        assert_eq!(value(&f, "sections[1]"), "");
        assert_eq!(place(&f, "sections[1].contents").0, sample.text);
    }

    #[test]
    fn a_bad_elf_section_does_not_lose_the_next_ones() {
        let mut sample = elf(true, false);
        // The offset of `.text`.
        let at = sample.sections as usize + 64 + 24;
        sample.bytes[at..at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        let f = run("elf", &sample.bytes);
        assert!(f.problem().is_some());
        assert_eq!(value(&f, "sections[3]"), ".shstrtab");
    }

    #[test]
    fn elf_with_absurd_counts() {
        let mut sample = elf(true, false);
        // phnum, shnum, and the size of `.text`.
        sample.bytes[56..58].fill(0xff);
        sample.bytes[60..62].fill(0xff);
        let size = sample.sections as usize + 64 + 32;
        sample.bytes[size..size + 8].fill(0xff);
        let started = Instant::now();
        let f = run("elf", &sample.bytes);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(f.problem().is_some());
        assert_eq!(value(&f, "header.entry"), "0x401000");
        assert_eq!(value(&f, "header.shnum"), "65535");
        assert_eq!(value(&f, "sections[3]"), ".shstrtab");
    }

    #[test]
    fn zip_fields() {
        for comment in [&b""[..], b"made by hand"] {
            let bytes = zip(false, comment);
            let f = run("zip", &bytes);
            assert_eq!(f.problem(), None);
            assert_eq!(value(&f, "end.entries"), "2");
            if !comment.is_empty() {
                assert_eq!(value(&f, "end.comment"), "made by hand");
            }
            assert_eq!(value(&f, "entries"), "2 items");
            check_entries(&f, &bytes);
        }
    }

    fn check_entries(f: &Fields, bytes: &[u8]) {
        let files: [(&str, &[u8]); 2] = [("a.txt", b"hello"), ("dir/b.bin", &[7; 11])];
        for (i, (name, data)) in files.into_iter().enumerate() {
            let entry = format!("entries[{i}]");
            assert_eq!(value(f, &entry), name);
            assert_eq!(value(f, &format!("{entry}.method")), "stored (0)");
            assert_eq!(value(f, &format!("{entry}.local.name")), name);
            let packed = all(f, &format!("{entry}.packed"));
            assert_eq!(packed.last(), Some(&data.len().to_string().as_str()));
            let (from, to) = place(f, &format!("{entry}.local.data"));
            assert_eq!(&bytes[from as usize..to as usize], data);
        }
        assert_eq!(value(f, "entries[1].local.packed"), "0");
    }

    #[test]
    fn zip64_fields() {
        let bytes = zip(true, b"");
        let f = run("zip", &bytes);
        assert_eq!(f.problem(), None);
        assert_eq!(value(&f, "end.entries"), "65535");
        assert_eq!(value(&f, "zip64_end.entries"), "2");
        assert_eq!(value(&f, "directory.count"), "2");
        assert_eq!(
            value(&f, "directory.offset"),
            value(&f, "zip64_end.directory_offset")
        );
        assert_eq!(value(&f, "entries[1].packed"), MAX32.to_string());
        check_entries(&f, &bytes);
    }

    #[test]
    fn zip64_extra_is_found_behind_other_records() {
        for records in [
            &[UT, ZIP64][..],
            &[UT, 0x7875, ZIP64, UT],
            &[UT, 0x7875, 0x000a, ZIP64],
        ] {
            let bytes = archive(Some(records), b"");
            let f = run("zip", &bytes);
            assert_eq!(f.problem(), None, "{records:?}");
            check_entries(&f, &bytes);
            let size = MAX32.to_string();
            assert_eq!(all(&f, "entries[1].unpacked"), [&size, "11"]);
        }
    }

    #[test]
    fn a_zip64_extra_that_cannot_be_found_is_not_guessed_at() {
        let beyond = archive(Some(&[UT, UT, UT, UT, ZIP64]), b"");
        let missing = archive(Some(&[UT, UT]), b"");
        let none = archive(Some(&[]), b"");
        // A record too short for the three values it should hold.
        let mut short = zip(true, b"");
        let id = short.windows(4).position(|w| w == [1, 0, 24, 0]).unwrap();
        short[id + 2] = 16;
        // A record that runs past the extra field.
        let mut long = zip(true, b"");
        long[id + 2] = 25;
        for bytes in [beyond, missing, none, short, long] {
            let f = run("zip", &bytes);
            let problem = f.problem().unwrap_or_default();
            assert!(problem.contains("zip64_extra_not_found"), "{problem}");
            assert_eq!(value(&f, "entries[1]"), "dir/b.bin");
            assert_eq!(find(&f, "entries[1].local"), None);
            assert_eq!(all(&f, "entries[1].packed"), [MAX32.to_string()]);
            assert_eq!(value(&f, "entries[0].local.name"), "a.txt");
        }
    }

    #[test]
    fn an_ordinary_zip_entry_reads_nothing_twice() {
        let f = run("zip", &zip(false, b""));
        let fields = (0..f.items().len() as u32)
            .filter(|&i| f.path(i).starts_with("entries[0]"))
            .count();
        assert_eq!(fields, 33);
    }

    #[test]
    fn a_bad_zip_local_header_does_not_lose_the_next_entry() {
        let mut bytes = zip(false, b"");
        let first = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        bytes[first + 42..first + 46].copy_from_slice(&1_000_000u32.to_le_bytes());
        let f = run("zip", &bytes);
        assert!(f.problem().is_some());
        assert_eq!(value(&f, "entries[1].local.name"), "dir/b.bin");
    }

    #[test]
    fn truncated_files_keep_their_start() {
        let samples = [
            ("elf", elf(false, true).bytes),
            ("elf", elf(true, false).bytes),
            ("png", png()),
            ("zip", zip(false, b"comment")),
            ("zip", zip(true, b"")),
        ];
        for (name, bytes) in samples {
            for len in 0..bytes.len() {
                let f = run(name, &bytes[..len]);
                if name == "zip" {
                    assert!(f.problem().is_some(), "{name} {len}");
                } else if len >= 64 {
                    assert!(!f.items().is_empty(), "{name} {len}");
                }
            }
        }
    }

    #[test]
    fn matching_picks_by_content() {
        let library = Library::builtin();
        let picked = |bytes: &[u8]| {
            library
                .matching(&snapshot(bytes))
                .map(|(name, _)| name.to_string())
        };
        for (bytes, want) in [
            (elf(true, false).bytes, "elf"),
            (png(), "png"),
            (zip(false, b""), "zip"),
            (b"PK\x05\x06".to_vec(), "zip"),
        ] {
            assert_eq!(picked(&bytes).as_deref(), Some(want));
        }
        for bytes in [
            &b""[..],
            b"\x7fEL",
            b"\x89PNG",
            b"PK\x01\x02",
            b"plain text",
        ] {
            assert_eq!(picked(bytes), None, "{bytes:?}");
        }
    }

    const MINE: &str = "match = [{ at = 1, bytes = '4? ??' }]\nfields = []\n";

    fn write(dir: &tempfile::TempDir, file: &str, text: impl AsRef<[u8]>) {
        std::fs::write(dir.path().join(file), text).unwrap();
    }

    fn load(dir: &tempfile::TempDir, previous: &Library) -> (Library, Vec<String>) {
        Library::load(Some(dir.path()), previous)
    }

    #[test]
    fn user_templates_replace_built_in_ones() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["zz.toml", "png.toml"] {
            write(&dir, file, MINE);
        }
        let (library, problems) = load(&dir, &Library::builtin());
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(library.names(), ["png", "zz", "elf", "zip"]);
        let mine = Template::parse(MINE).unwrap();
        assert_eq!(*library.get("png").unwrap(), mine);
        assert_eq!(library.get("nope"), None);
        // Any second digit, any second byte, at offset 1; the user's first.
        let picked = |bytes: &[u8]| library.matching(&snapshot(bytes)).map(|m| m.0.to_string());
        assert_eq!(picked(&[0, 0x4f, 9]).as_deref(), Some("png"));
        assert_eq!(picked(&elf(true, false).bytes).as_deref(), Some("png"));
        assert_eq!(picked(&[0, 0x5f, 9]), None);
        assert_eq!(picked(&[0, 0x4f]), None);
    }

    #[test]
    fn a_missing_folder_is_not_a_problem() {
        let dir = tempfile::tempdir().unwrap();
        for path in [None, Some(dir.path().join("none"))] {
            let (library, problems) = Library::load(path.as_deref(), &Library::builtin());
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(library.names(), ["elf", "png", "zip"]);
        }
    }

    #[test]
    fn a_broken_file_keeps_the_last_good_version() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir, "mine.toml", MINE);
        write(&dir, "png.toml", "fields = [");
        let (first, problems) = load(&dir, &Library::builtin());
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].starts_with("png line 1: "), "{problems:?}");
        assert_eq!(first.get("png"), Library::builtin().get("png"));
        let good = first.get("mine");

        // A comment, then what makes it a template; one byte too many.
        let end = b"\nfields = []";
        let mut large = vec![b'#'; (1 << 20) + 1 - end.len()];
        large.extend(end);
        let broken: [&[u8]; 3] = [b"fields = []\nbad = 1\nworse = 2\n", b"\xff", &large];
        let mut previous = first;
        for text in broken {
            write(&dir, "mine.toml", text);
            std::fs::remove_file(dir.path().join("png.toml")).ok();
            let (library, problems) = load(&dir, &previous);
            assert_eq!(library.get("mine"), good, "{problems:?}");
            assert!(problems[0].starts_with("mine"), "{problems:?}");
            previous = library;
        }
        write(&dir, "mine.toml", "fields = []\nbad = 1\nworse = 2\n");
        let (_, problems) = load(&dir, &previous);
        assert_eq!(
            problems,
            [
                "mine line 2: unknown key `bad`",
                "mine line 3: unknown key `worse`"
            ]
        );
        write(&dir, "mine.toml", &large);
        let (_, problems) = load(&dir, &previous);
        assert_eq!(problems, ["mine: larger than 1 MiB"]);
        write(&dir, "mine.toml", &large[1..]);
        let (library, problems) = load(&dir, &previous);
        assert!(problems.is_empty(), "{problems:?}");
        assert_ne!(library.get("mine"), good);

        std::fs::remove_file(dir.path().join("mine.toml")).unwrap();
        let (library, _) = load(&dir, &previous);
        assert_eq!(library.get("mine"), None);
    }

    #[cfg(unix)]
    #[test]
    fn ignores_other_files_in_the_folder() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        for file in ["notes.txt", "old.toml~", ".toml", "bare"] {
            write(&dir, file, "not a template [");
        }
        std::fs::create_dir(dir.path().join("folder.toml")).unwrap();
        symlink("nowhere", dir.path().join("lock.toml")).unwrap();
        symlink("/dev/zero", dir.path().join("zero.toml")).unwrap();
        write(&dir, "target", MINE);
        symlink("target", dir.path().join("linked.toml")).unwrap();
        let (library, problems) = load(&dir, &Library::builtin());
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(library.names(), ["linked", "elf", "png", "zip"]);
    }
}
