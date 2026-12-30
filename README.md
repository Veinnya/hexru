# hexru

A fast, configurable hex editor for the terminal, written in Rust with
[ratatui](https://ratatui.rs).

- Opens files of any size at once: only the bytes on screen are read.
- Overwrite, insert and delete, with unlimited undo.
- Search for hex with wildcards, text, regular expressions or numbers.
- A live inspector decodes the bytes under the cursor.
- Structure templates colour, name and list the fields of a file. ELF, PNG and
  ZIP are built in, and you can write your own.
- Bookmarks that follow your edits, a searchable list of the strings in a file,
  and an entropy minimap of its overall shape.
- Compare two files side by side, and jump from one difference to the next.
- Print a coloured hex dump to the terminal, from a file or a pipe.
- 21 themes, your own themes, and any key you like. Config changes apply
  while hexru runs.

## Install

Needs Rust 1.91 or newer.

```sh
cargo install --path .
```

## Use

```sh
hexru firmware.bin
hexru --readonly --offset 0x200 disk.img
hexru old.bin --diff new.bin
hexru -p -o 0x200 -n 64 disk.img
curl -s https://example.com | hexru -p
```

| Keys | Action |
|---|---|
| `h j k l`, arrows | move |
| `w` `b` | forward, back 4 bytes |
| `0` `$` | start, end of row |
| `g g` `G` | start, end of file |
| `ctrl-d` `ctrl-u`, `ctrl-f` `ctrl-b` | half page, full page |
| `i` `a` `R` | insert, append, overwrite |
| `tab` | switch between hex and text |
| `v` | select |
| `x` | delete |
| `u` `ctrl-r` | undo, redo |
| `y y` `y t` `y c` | copy the selection, or the byte under the cursor, as hex, text, C array |
| `p` `P` | paste hex, paste text, at the cursor |
| `/` `n` `N` | search, next, previous |
| `m` | add or remove a bookmark |
| `]` `[` | next, previous bookmark |
| `D` `U` | next, previous difference, when comparing |
| `'` | list the bookmarks |
| `s` | list the strings |
| `t` | list the fields of the template |
| `e` `I` `M` `T` | byte order, inspector, minimap, next theme |
| `ctrl-p` | find any action |
| `ctrl-s` `q` | save, quit |

The mouse selects and scrolls. While typing a search, a command or a palette
filter, the arrow keys, `home` and `end` move within the line.

### Print

`hexru --print FILE`, or `-p`, prints the bytes and exits instead of opening
the editor. Without a file it prints what is piped in, as it arrives.

```
00000000  7f 45 4c 46 02 01 01 00  00 00 00 00 00 00 00 00  .ELF............
```

| Option | Does |
|---|---|
| `-o`, `--offset` | where to start; past the end, nothing is printed |
| `-n`, `--length` | how many bytes to print, written like an offset |
| `--color` | `always`, `never`, or `auto` (the default), which is only in a terminal and not if `NO_COLOR` is set |
| `--no-squeezing` | print repeated rows too |

Rows that repeat the one before are left out, with one `*` in their place. The
last row always shows. The size of a pipe is not known, so `end` and `50%` do
not work there.

The theme and the `[layout]` settings for bytes per row, groups, digits and
offsets apply. Rows fit the terminal, or have 16 bytes if the output goes
elsewhere and `columns` is `"auto"`. To page in colour, use
`hexru -p --color always FILE | less -R`. hexru does not ask for the background
colour then, so on a light terminal add a theme, such as
`--theme catppuccin-latte`.

### Search

| Pattern | Finds |
|---|---|
| `7f 45 ?? 4?` | hex, where `?` is any digit |
| `"text"` | text as UTF-8 |
| `w"text"` | text as UTF-16 |
| `/PK\x03\x04/` | a regular expression over bytes |
| `u32:1234`, `i16:-5`, `f32:1.5` | a number in the current byte order |

A regular expression match longer than 64 KiB may be missed. `esc` stops a
running search.

### Bookmarks

`m` marks the byte at the cursor, and `:mark NAME` also names the bookmark, or
renames it. Rows with one show `▸` in the left margin. `]` and `[` jump between
them, wrapping around at the ends.

Bookmarks follow the data: inserting or deleting before one moves it, and
overwriting leaves it where it is. Deleting its byte removes it, and undoing
the deletion brings it back.

`'` lists them. Type to filter by name or offset, press `enter` to jump, or
`ctrl-d` to delete the chosen one.

hexru keeps them in its own folder, `~/.local/state/hexru/bookmarks` on Linux,
never beside your file. They are remembered whenever there are no unsaved
edits: at once if nothing was edited, otherwise when you save, also for a
read-only file. If you quit without saving, the bookmarks of the last save are
kept. They belong to the file's path, so a renamed or moved file loses them.
After `:w PATH` the new file has them too.

### Strings

`s` lists the text in the file while it is still being searched. Type to filter,
ignoring case, and press `enter` to jump. It finds ASCII characters only, as
single bytes or as UTF-16 in either byte order, at least `min_string` of them in
a row (4 by default). Where UTF-16 reads either way, the current byte order
decides. Only the first 256 characters of a string are shown and filtered, and
the list stops at 100,000 strings.

### Templates

A template describes a file format. With one in use, hexru shows where each
field of the file begins and ends, and what it holds.

A file whose first bytes match a template gets it when you open it.
`:template NAME` picks one yourself, and `:template off` removes it.
`:template auto` chooses by the first bytes again, and `:template` alone lists
the names. To stop the choice on opening, put `auto_template = false` in the
config.

ELF, PNG and ZIP are built in. The ZIP template also covers `.docx`, `.jar` and
`.apk`, but not an archive with other data in front of it.

Neighbouring fields take two alternating colours. Edits, differences, search
matches, the selection and the cursor are drawn over them. The status line names
the field under the cursor, such as `chunks[2].length = 8192`, if there is room.
When comparing, only the left file has fields.

`t` lists the fields as a tree, with their values. It opens on the field under
the cursor. `tab` opens or closes a group. Type to filter by path or value,
ignoring case, which shows a flat list of full paths. `enter` jumps to where
the field starts.

The fields are read in the background, and read again after you edit. A field
that runs past the end of the file, or of its group, is marked `past the end`.
After such a failure the list's title says `incomplete`, and a message gives the
template's line.

Your own templates are files named `NAME.toml` in the `templates` folder beside
the config file, so in `~/.config/hexru/templates` on Linux. One with the name of
a built-in template replaces it. They reload when saved. A mistake is reported
with its line, and the last good version stays in use. The folder may also be
made while hexru runs, and links in it are followed. See [Writing templates](#writing-templates).

### Compare two files

`hexru old.bin --diff new.bin`, or `:diff new.bin` while hexru runs, shows the
second file to the right of the first. `:diff` with another path replaces it,
and `:diff` alone ends the comparison. If the second file cannot be opened,
`--diff` quits with the error, and `:diff` shows it and changes nothing.

The left side edits as usual. The right side is read-only and only written if
you save the left file over it. It is not watched: after another program changes
it, you may see old bytes, or old and new mixed, until you run `:diff PATH`
again. Comparing a file with itself shows your unsaved edits.

Bytes are paired by offset, and differing ones are highlighted on both sides,
also while you type. The status line shows both bytes when the pair under the
cursor differs, with `--` for a missing one. A byte with nothing to pair with
counts as different.

Nothing is aligned for you. After inserted or removed bytes, everything differs
until you shift the right side: `:shift N` pairs the left byte at X with the
right byte at X + N. If the second file has 4 extra bytes, `:shift 4` lines up
what follows them. If it lacks 4, use `:shift -4`. N is written like an offset.
It replaces the previous shift, `:shift 0` resets it, and a new comparison
starts at 0. With a positive shift, the first N bytes of the right file are not
shown. A shift that would leave nothing to compare is refused.

`D` goes to the next difference and `U` to the previous one. A run of differing
bytes counts as one, and both keys go to its first byte. They wrap around at the
ends, and `esc` stops a long search.

If the right file reaches further, the cursor can go past the end of the left
one to look at the rest. You cannot edit, delete, copy or bookmark there, and
insert mode starts at the end of the left file.

In a narrow window the inspector goes first, then the text columns, then bytes
per row. Without text columns, `tab` does not switch to text.

### Minimap

The strip beside the bytes covers the whole file, each row an equal slice of it.
The denser the shade, the more random the bytes (entropy in bits per byte):

| Shade | Entropy | Typically |
|---|---|---|
| `░` | under 1 | zeros and other filler |
| `▒` | 1 to 5 | text, tables |
| `▓` | 5 to 7.2 | machine code, mixed data |
| `█` | 7.2 or more | compressed, encrypted or random |

`◂` marks the cursor's slice and `•` a slice with bookmarks. While comparing,
`≠` marks a slice with differences, and the strip covers the longer file but
still shades the left one. `◂` is drawn over `≠`, and `≠` over `•`. Click or
drag on the strip to jump. `M` hides or shows it, and `minimap = false` starts
without it. It is also hidden when the window is too narrow to fit it without
losing bytes per row, the inspector or, while comparing, the text columns.

Large files are sampled: of a slice over 256 KiB, only 16 blocks of 16 KiB are
read, so something small between them does not show. The `≠` marks are not
sampled: in the background, each slice is compared byte by byte until its first
difference. While this takes a while, the status line shows `comparing N%`. A
row without `≠` is only known to be equal once that has gone. If a file cannot
be read, all marks are removed and the failure is reported.

### Commands

After `:` type an offset (`0x100+4*2`, `end`, `50%`, or `+16` and `-16` from
the cursor), the name of any action, or:

| Command | Does |
|---|---|
| `w` | save |
| `w!` | write only the changes into the file, without making a copy |
| `w PATH` | save to another file and continue there |
| `wq` `q` `q!` | save and quit, quit, quit without saving |
| `mark NAME` | name the bookmark at the cursor, adding it if needed |
| `diff PATH` | compare with another file |
| `diff` | stop comparing |
| `shift N` | pair each left byte with the right byte N further on |
| `theme NAME` | switch theme; `auto` suits the terminal, and nothing lists them |
| `template NAME` | use a template; also `off`, `auto`, or nothing to list them |
| `set KEY VALUE` | change `min_string`, `auto_template` or a `[layout]` setting until hexru closes or the config is reloaded |

## Configure

hexru reads `~/.config/hexru/config.toml` on Linux. Start from the commented
defaults:

```sh
mkdir -p ~/.config/hexru
hexru --print-config > ~/.config/hexru/config.toml
```

Among them, `min_string = 4` sets the shortest run in the strings list, from 2
to 255, and `minimap = false` under `[layout]` hides the minimap.
`auto_template = false` stops hexru from choosing a template when it opens a
file.

### Themes

hexru asks the terminal for its background colour when it starts, and uses
`catppuccin` if that is dark or unknown and `catppuccin-latte` if it is light.
To always use one theme, name it in the config, as in `theme = "nord"`, or pass
`--theme nord`.

| Dark | Light |
|---|---|
| `catppuccin` | `catppuccin-latte` |
| `tokyo-night` | `tokyo-night-day` |
| `gruvbox` | `gruvbox-light` |
| `one-dark` | `one-light` |
| `solarized` | `solarized-light` |
| `kanagawa` | `kanagawa-lotus` |
| `rose-pine` | `rose-pine-dawn` |
| `midnight` | `paper` |
| `dracula`, `nord`, `vesper`, `ember` | |

`mono` uses no colour at all, only bold, underline and the like.

`T` goes through them all. Themes of your own go under `[themes]` in the config.

## Writing templates

A template is a TOML file. This one reads PNG files. Save it as
`templates/mypng.toml` beside your config, and pick it with `:template mypng`.

```toml
match = [{ at = 0, bytes = "89 50 4e 47 0d 0a 1a 0a" }]
endian = "big"

[[fields]]
name = "signature"
type = "bytes[8]"

[[fields]]
name = "chunks"
until = 'type == "IEND"'
show = "type"
fields = [
  { name = "length", type = "u32" },
  { name = "type", type = "ascii[4]" },
  { if = 'type == "IHDR"', fields = [
    { name = "width", type = "u32" },
    { name = "height", type = "u32" },
    { name = "depth", type = "u8" },
    { name = "colour", type = "u8", values = { 0 = "grey", 2 = "RGB", 3 = "palette", 6 = "RGBA" } },
    { skip = "length - 10" },
  ] },
  { name = "data", type = "bytes[length]", if = 'type != "IHDR"' },
  { name = "crc", type = "u32", hex = true },
]
```

### At the top

| Key | Meaning |
|---|---|
| `match` | a list of starts of files; any one is enough. `bytes` is hex, where `?` is any digit, and `at` is its offset, 0 unless given |
| `endian` | `"little"` (the default) or `"big"` |
| `fields` | what to read, in order |

A template without `match` is only used when you name it. If several match, yours
come before the built-in ones, then the first by name.

### Entries

Each entry of `fields` is one of these:

| Entry | Has |
|---|---|
| a field | `name` and `type`; numbers may also have `hex = true`, or `values`, which names some values |
| a group | `name` and `fields` |
| a bundle | `fields` without `name`; they belong to the group around it |
| a move | `skip`, a number of bytes to go forward |
| a byte order | only `endian`, for the rest of the group around it |

Any entry can have `if`, a condition; without it, the entry is left out. Fields,
groups and bundles can have `at`, an offset from the start of the file. They are
read there, and the position stays where it was.

A group can also have:

| Key | Meaning |
|---|---|
| `repeat = N` | N groups in a row |
| `repeat = true` | groups up to the end of the file, or of the group with a `size` around them |
| `until = COND` | the same, but the group for which COND holds is the last |
| `size = N` | exactly N bytes, for each one if repeated |
| `endian` | the byte order inside the group |
| `show = EXPR` | the value listed beside the group, worked out after its fields |

A `show` that only names a field shows it as the list does, such as `LOAD (1)`.
`repeat = true` without `until` fails if a group takes no bytes. The keys of
`values` may be decimal, `0x` or negative.

Names are letters, digits and `_`, and do not start with a digit. `here`,
`start`, `index`, `filesize`, `find` and `rfind` are taken. An unknown key is a
mistake.

### Types

`u8` `u16` `u24` `u32` `u64`, `i8` `i16` `i32` `i64`, `f32` `f64`, `bytes[N]`,
`ascii[N]`, `utf8[N]`, and `cstr`, which is text up to a zero byte.

A number type with `[N]` is N numbers. Such a list, like `u16[3]`, is only
shown: expressions cannot use its items. Use separate fields for offsets and
lengths. Floating point numbers cannot be used in expressions either.

### Expressions

`if`, `at`, `until`, `size`, `skip`, `show`, `repeat` and the N of a type are
expressions: a TOML integer, or a string such as `"length - 10"`. They can use:

- numbers, decimal or `0x`
- text in single or double quotes, with escapes such as `\xNN` for any byte.
  Write an expression that has `\xNN` in a single-quoted TOML string:
  `'rfind("PK\x05\x06", 65557)'`
- earlier fields by name, such as `length`, `header.size` or
  `sections[2].offset`. A name is looked up in the group around it first, then
  further out
- `here` (the position), `start` (of the group around it), `index` (of the
  repeat around it, from 0) and `filesize`
- `find(TEXT, LIMIT)`, which searches forward from `here`, and
  `rfind(TEXT, LIMIT)`, which searches backward from the end of the file, both
  over at most LIMIT bytes
- the operators `+ - * / %`, `<< >> & |`, `== != < <= > >=`, `&& || !`, and
  parentheses. Bit operators bind tighter than comparisons

### Linked lists

`until` can follow a list in which each item says where the next one is. Place
the items with `at`: `index` reaches the previous item, as in
`chain[index - 1].next`, and `until` ends the list. A group made only of `at`
entries counts as starting where the group itself was placed.

```toml
[[fields]]
name = "first"
type = "u32"

[[fields]]
name = "chain"
at = 0
until = "next == 0"
fields = [
  { if = "index == 0", at = "first", fields = [
    { name = "next", type = "u32" },
    { name = "value", type = "u32" },
  ] },
  { if = "index > 0", at = "chain[index - 1].next", fields = [
    { name = "next", type = "u32" },
    { name = "value", type = "u32" },
  ] },
]
```

A repeat that starts at the very end of the file has no items. So give such a
list an `at` of its own, as `at = 0` does here.

### When a file does not fit

A field that runs past the end is cut there and marked. That, or any other
failure such as a division by zero or a text not found, ends the group around
it, and the groups around that one. It stops at an entry with `at` or a group
with `size`: what follows those is still read.

### Limits

A template stops, keeping what it has, at 200,000 fields, 5 million steps, or
64 MiB read by `find`, `rfind` and `cstr`. One that reads from all over a large file
stops after about 1 GiB. Groups can be nested 32 deep, names have at most 64
characters, and a template file at most 1 MiB. A ZIP archive reaches the field
limit at about 6,000 entries. Only the first 256 bytes of `bytes` and text
fields are read, also for comparisons.

## Saving

Nothing is written until you save. hexru normally writes a new file and swaps
it in, so an interrupted save leaves the original whole. Links, devices and
files in folders you cannot write to are changed in place instead; hexru asks
first, because that clears undo history and an interruption could leave the
file half-written.

For a disk image or other huge file, `:w!` is much faster and needs no free
space for a copy. It works in place, with the same question first.

## License

hexru is licensed under the GNU General Public License, version 3 or (at your
option) any later version. See [LICENSE](LICENSE).
