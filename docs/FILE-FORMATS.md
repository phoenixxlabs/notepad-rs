# File formats

All integers are little-endian unless noted otherwise. Text is UTF-16LE unless
noted otherwise.

## Session index: `session\index.nri`

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | Magic `NRI1` |
| 4 | 4 | Tab count *n* |
| 8 | 4 | Active tab index |
| 12 | 8 × *n* | Tab ids (`u64`), in tab order |

## Tab and closed-tab records: `t<id>.nrs`, `c<id>.nrs`

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | Magic `NRS1` |
| 4 | 1 | Encoding (0 UTF-8, 1 UTF-8 BOM, 2 UTF-16 LE, 3 UTF-16 BE, 4 ANSI) |
| 5 | 1 | Line ending (0 CRLF, 1 LF, 2 CR) |
| 6 | 1 | Flags: bit 0 modified, bit 1 text present, bit 2 read-only, bits 3-5 original encoding + 1, bits 6-7 original line ending + 1 (zero means automatic) |
| 7 | 1 | Syntax chosen in Format → Syntax (0 automatic; otherwise 1 + its place in that menu) |
| 8 | 12 | Selection start, selection end, first visible line (`u32` each) |
| 20 | 8 | Time written (FILETIME) |
| 28 | 4 + 2*p* | Path length *p*, then path |
| … | 4 + 2*t* | Text length *t*, then text (CRLF line breaks) |
| … | 8 | Original tab id (optional; older records omit it) |
| … | 8 | Last journal sequence included in the snapshot |
| … | 8 + 8 | The file's last write time (FILETIME) and size when the tab last read or wrote it (optional) |
| … | 4 + 4*m* | Bookmark count *m*, then the bookmarked lines (`u32` each, counted from 0) (optional) |
| … | 4 + 24 + path bytes | Optional section trailer, described below |

The section trailer starts with `NPG1`. Three `u64` values store the start byte,
exclusive end byte and BOM length, followed by the original UTF-16LE path.
Unsaved sections leave the main path field empty so older readers cannot
mistake a section for the full file. A saved section resumes only when the
recorded file size and write time still match.

Older records may end before the optional fields.

Text is stored only when it isn't already on disk: for untitled notes and
for files with unsaved changes.

## Version history: `history\<key>\<unix-ms>-<why>.txt`

- `<key>` is `n<tab id hex>` for untitled notes or `f<FNV-1a hash of the
  case-folded path>` for files. A `path` file in the folder records the path.
- `<why>`: `a` automatic, `s` saved, `c` closed, `r` restore, `d` what another
  program wrote to the file ("On disk"), `l` the tab's text before a reload.
- Content: the note's text as UTF-8 with CRLF line breaks.

## Settings

Values of `HKEY_CURRENT_USER\Software\notepad-rs`. In portable mode the same
values are in `data\settings.dat` beside the program: a registry hive file
that notepad-rs loads for itself (`RegLoadAppKey`), which `reg load` can also
open.

| Value | Type | Meaning |
| --- | --- | --- |
| `FaceName`, `PointSize10`, `Weight`, `Italic`, `CharSet` | SZ, DWORD | The editor's font |
| `WordWrap`, `StatusBar`, `LineNumbers`, `Whitespace`, `OnTop`, `FormatOnOpen` | DWORD | The switches of the Format and View menus |
| `Theme` | DWORD | 0 follow Windows, 1 light, 2 dark |
| `FindFlags` | DWORD | Bit 0 match case, bit 1 whole word, bit 4 regular expression |
| `Placement` | BINARY | `WINDOWPLACEMENT` of the main window |
| `Home`, `SplitRatio`, `SplitStacked` | DWORD | The sidebar and the split view |
| `Recent` | MULTI_SZ | Recent files, newest first (20 at most) |
| `PrintLeft`, `PrintTop`, `PrintRight`, `PrintBottom` | DWORD | Page margins in tenths of a millimetre |
| `PrintLandscape`, `PrintNumbers` | DWORD | Page orientation; line numbers on paper |
| `PrintHeader`, `PrintFooter` | SZ | Header and footer formats (`&f`, `&p`, `&P`, `&d`, `&t`, `&l`, `&c`, `&r`) |
| `JumpList` | DWORD | A hash of the jump list that was last sent to the taskbar |

Policies are separate and read-only to notepad-rs:
`Software\Policies\PhoenixxLabs\notepad-rs` in `HKEY_LOCAL_MACHINE` and
`HKEY_CURRENT_USER` (see the README).

## Windows 11 Notepad `TabState\<guid>.bin` (read-only import)

Reverse-engineered and verified against real files. Integers marked *varint*
are unsigned LEB128.

```
"NP"  seq:varint  saved:u8
if saved == 1:
    pathLen:varint  path:utf16[pathLen]
    savedLen:varint  encoding:u8  lineEnding:u8  timestamp:varint
    sha256:[32]  unknown:[2]
else:
    unknown:u8
selStart:varint  selEnd:varint  flags:[3]  optCount:varint  opts:[optCount]
contentLen:varint  content:utf16[contentLen]      (CR-only line breaks)
unsaved:u8  crc32:u32 BE                          (over bytes after `seq`)
repeated until EOF (edits made after the last full write):
    pos:varint  deleted:varint  added:varint  text:utf16[added]  crc32:u32 BE
    → content[pos .. pos+deleted] = text
```

Encoding codes: 1 ANSI, 2 UTF-16 LE, 3 UTF-16 BE, 4 UTF-8 with BOM, 5 UTF-8.
Line ending codes: 1 CRLF, 2 CR, 3 LF.

`WindowState\<guid>.0.bin` / `.1.bin` (the one with the higher `seq` is
current) lists each window's tabs in order as 16-byte GUIDs after
`"NP" seq:varint varint 0x00 count:varint`.
