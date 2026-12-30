# hexru

A fast, configurable hex editor for the terminal, written in Rust with
[ratatui](https://ratatui.rs).

## Preview

Editing a PNG. Its fields are coloured, and the status line names the one under
the cursor:

![hexru editing a PNG file, with coloured fields, the minimap and the inspector](assets/editor.png)

Comparing two versions of a file:

![Two files side by side with their differences highlighted](assets/compare.png)

Printing a hex dump without opening the editor:

![A coloured hex dump printed in the terminal](assets/print.png)

## Features

- **Any file size.** Files open at once, as only the bytes on screen are read.
- **Full editing.** Overwrite, insert and delete, with unlimited undo.
- **Search** for hex with wildcards, text, regular expressions or numbers.
- **Inspector** that decodes the bytes under the cursor.
- **Templates** that colour, name and list the fields of a file. ELF, PNG and
  ZIP are built in, and you can write your own.
- **Compare** two files side by side.
- **Bookmarks, strings and a minimap** to find your way around a file.
- **Hex dumps** in colour, from a file or a pipe.
- **21 themes**, and any key you like. Config changes apply while hexru runs.

## Install

Needs Rust 1.91 or newer.

```sh
git clone https://github.com/Veinnya/hexru.git
cd hexru
cargo install --path .
```

## Quick start

```sh
hexru firmware.bin
```

1. Move with the arrow keys or `h j k l`.
2. Press `R` to overwrite or `i` to insert, then type hex digits. `esc` stops
   editing.
3. Press `u` to undo.
4. Press `ctrl-s` to save and `q` to quit. Nothing is written until you save.

Lost? `ctrl-p` finds any action by name.

More ways to start it:

```sh
hexru --readonly --offset 0x200 disk.img   # look, but never change the file
hexru old.bin --diff new.bin               # compare two files
hexru -p -o 0x200 -n 64 disk.img           # print 64 bytes and exit
curl -s https://example.com | hexru -p     # print what is piped in
```

## Keys

The most useful ones. The guide has [all of them](manual/guide.md#keys).

| Moving | |
|---|---|
| `h j k l`, arrows | move |
| `0` `$` | start, end of row |
| `g g` `G` | start, end of file |
| `ctrl-d` `ctrl-u` | half a page down, up |
| `:` | go to an offset, such as `:0x100`, or run a command |

| Editing | |
|---|---|
| `i` `a` `R` | insert, append, overwrite |
| `tab` | switch between hex and text |
| `v` | select |
| `x` | delete |
| `y y` `p` | copy as hex, paste hex |
| `u` `ctrl-r` | undo, redo |

| Finding | |
|---|---|
| `/` `n` `N` | search, next, previous |
| `m` `]` `[` | bookmark, next, previous |
| `s` `t` `'` | list strings, template fields, bookmarks |
| `D` `U` | next, previous difference, when comparing |

| View | |
|---|---|
| `I` `M` | show or hide the inspector, minimap |
| `e` | switch byte order |
| `T` | next theme |

## Configure

hexru reads `~/.config/hexru/config.toml` on Linux. Start from the commented
defaults:

```sh
mkdir -p ~/.config/hexru
hexru --print-config > ~/.config/hexru/config.toml
```

The theme suits your terminal's background by default. To pick one, set
`theme = "nord"`, or press `T` to go through them. See the
[full list](manual/guide.md#themes).

## Manual

- [Guide](manual/guide.md): every key and command, and each feature in detail.
- [Writing templates](manual/templates.md): describe your own file formats.

## License

hexru is licensed under the GNU General Public License, version 3 or (at your
option) any later version. See [LICENSE](LICENSE).
