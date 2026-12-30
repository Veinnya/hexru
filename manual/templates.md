# Writing templates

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

The guide says how to [use templates](guide.md#templates). This page covers:

- [At the top](#at-the-top)
- [Entries](#entries)
- [Types](#types)
- [Expressions](#expressions)
- [Linked lists](#linked-lists)
- [When a file does not fit](#when-a-file-does-not-fit)
- [Limits](#limits)

## At the top

| Key | Meaning |
|---|---|
| `match` | a list of starts of files; any one is enough. `bytes` is hex, where `?` is any digit, and `at` is its offset, 0 unless given |
| `endian` | `"little"` (the default) or `"big"` |
| `fields` | what to read, in order |

A template without `match` is only used when you name it. If several match, yours
come before the built-in ones, then the first by name.

## Entries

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

## Types

`u8` `u16` `u24` `u32` `u64`, `i8` `i16` `i32` `i64`, `f32` `f64`, `bytes[N]`,
`ascii[N]`, `utf8[N]`, and `cstr`, which is text up to a zero byte.

A number type with `[N]` is N numbers. Such a list, like `u16[3]`, is only
shown: expressions cannot use its items. Use separate fields for offsets and
lengths. Floating point numbers cannot be used in expressions either.

## Expressions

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

## Linked lists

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

## When a file does not fit

A field that runs past the end is cut there and marked. That, or any other
failure such as a division by zero or a text not found, ends the group around
it, and the groups around that one. It stops at an entry with `at` or a group
with `size`: what follows those is still read.

## Limits

A template stops, keeping what it has, at 200,000 fields, 5 million steps, or 64
MiB read by `find`, `rfind` and `cstr`.

One that reads from all over a large file stops after about 1 GiB.

Groups can be nested 32 deep, names have at most 64 characters, and a template
file at most 1 MiB.

A ZIP archive reaches the field limit at about 6,000 entries.

Only the first 256 bytes of `bytes` and text fields are read, also for
comparisons.