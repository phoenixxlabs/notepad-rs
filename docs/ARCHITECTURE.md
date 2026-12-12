# Architecture

notepad-rs is one Win32 process with one top-level window. Everything is
written directly against the Windows API (`windows-sys`), plus the `windows`
crate for the Direct2D and DirectWrite COM interfaces used to draw colour emoji.

```
┌──────────────────────────────────────────────────────────────┐
│ ☰  Tab 1 ×  Tab 2 •  Tab 3 •                           ‹ › + │  tab strip      (custom painted)
│ File  Edit  Format  View                                     │  menu row       (custom painted, popup menus)
├───────────┬──────────────────────────────────────────────────┤
│ Home      │ ⌄ [Find…………]  Aa  ab  ↑ ↓  3 matches          × │  find bar       (child window)
│ sidebar   ├──────────────────────────────────────────────────┤
│ (child)   │                                                  │
│           │   EDIT control: ONE for all tabs                 │  system EDIT + subclass
│           │   + Direct2D emoji overlay                       │
├───────────┴──────────────────────────────────────────────────┤
│ Ln 4, Col 10                     100% │ Windows (CRLF) │ UTF-8 │  status bar     (custom painted)
└──────────────────────────────────────────────────────────────┘
```

## Memory rules

Keep idle costs low and measure private commit separately from the working set.

1. **One text buffer per document, owned by Windows.** The multi-line EDIT
   control stores its text in a moveable `LocalAlloc` block. notepad-rs never
   keeps its own copy: `EM_GETHANDLE` + `LocalLock` give a zero-copy view
   for searching, saving and previews.
2. **One EDIT control for all tabs** (two while a split view is open).
   Switching tabs swaps text blocks with `EM_SETHANDLE`. Inactive tabs hold
   nothing but their `HLOCAL`.
3. **Lazy file tabs.** File tabs restored from the session stay unloaded until
   they are first shown.
4. **Ordinary files.** Files under 1 MiB are memory-mapped and decoded directly into a
   new `LocalAlloc` block. CR/LF normalisation is done in place: the decoded
   text is written at an offset equal to the number of bare line breaks, so
   expanding them never overtakes the read cursor.
5. **Headroom.** New editor blocks carry between 64 and 32,768 extra UTF-16 units. Without
   them the control reallocates (copies) the block on the first keystroke,
   briefly doubling peak memory for large files.
6. **Streaming saves.** Saving converts through a 32 K-unit staging buffer
   straight from the control's block to a temp file, then swaps it in with
   `ReplaceFileW`.
7. **Load on demand.** ShellExecute uses delay loading. The editor resolves
   the common dialog and rendering APIs when needed. Direct2D uses a
   **software** render target: the default hardware target loads the GPU
   driver's user-mode components, which costs about 60 MB.
8. **Trim when idle.** The working set is trimmed after modal dialogs and when
   the window is minimised. The manifest opts into the segment heap.
9. **Sections.** From 1 MiB, the editor loads roughly 256 KiB at a time.
   Saved-file search uses 64 KiB windows plus overlap for bounded matches.
   Section saves stream the untouched prefix and suffix to a staged file.
10. **Recovery.** Closed-note previews read at most 2,048 text units and
    seek to the metadata. Reopening reads the entire stored body.

## Undo

The EDIT control's single-level undo is discarded after every edit
(`EM_EMPTYUNDOBUFFER`). Instead, every message that can change text goes
through `recorded()`, which:

1. captures the selection and a small window of text around it;
2. lets the control run the message;
3. derives exactly what was removed and inserted from the old selection, the
   new caret and the length change;
4. pushes an `undo::Entry` that merges typing into word-sized steps.

Undo and redo replay entries through `EM_REPLACESEL` with recording turned off.
The history is capped at 8 M UTF-16 units per document.

## Split view

The second pane is a second EDIT control with the same subclass. It shows a
tab's own text block, so a document is never copied: closing the split moves
the block back into the tab with `EM_GETHANDLE` and destroys the control.

The rest of the program only knows "the editor" (`a.edit`) and "the current
tab" (`a.cur`). A message for the pane that doesn't have the focus runs with
the two swapped for as long as it takes (`split::as_pane`), so painting,
typing help, undo, the journal and the tag outline all work on the right
document without knowing there are two. When the focus moves to the other
pane, the swap stays. Anything that must not follow the unfocused pane (the
status bar, the Markdown preview) checks `split::passive()`.

Opening a file from a click is posted and runs after the click, because
filling the other pane sends it messages that must not run inside the first
pane's paint hold (src/paint.rs keeps one hold at a time).

What the split keeps while open: the paths a page links to (found by reading
its tags in place, cached by the page's revision), the strip's rectangles and
one outline position. Follow and `F12` search the documents in place; a
linked file that isn't open is read from disk only for the search.

## Spell check

Nothing about spelling exists until a check is asked for. Then `spell.rs`
starts `notepad-rs.exe --helper spell`, which creates Windows' spell checkers
(`ISpellChecker`, one per language of the keyboards and the regional format)
and a message-only window. Notepad sends the document in pieces of about
3,000 characters, cut at line ends, with everything that isn't prose blanked
in place so that positions carry over: the colouring lexer says what is a
comment or a string, a small scanner does the same for HTML. The helper blanks
links, paths, identifiers and the like, and words in a script it has no
dictionary for, then answers with (start, length, kind) triples.

Both directions are `WM_COPYDATA`. The helper only queues a request and
answers from its message loop, because COM refuses outgoing calls from inside
another process's `SendMessage`; so Notepad never waits on the checker, and a
check of a large file runs between keystrokes. Suggestions are the one answer
that is waited for (sent messages only, up to three seconds).

What Notepad keeps is the list of marks, 8 bytes each, for one tab. Every
edit already passes through the undo recorder as (position, removed,
inserted), so marks after an edit are shifted and a mark the edit touches is
dropped; nothing is checked again until asked. The marks are drawn in the
composed paint (src/paint.rs). `Esc`, the last fix or closing the tab frees
the list and tells the helper to exit; it also exits after two idle minutes
and is started again if a suggestion is wanted.

## HTML preview

The in-app preview of an HTML tab is drawn by the app itself. No browser
engine is loaded, in this process or another. Four modules, one direction:

- `webdom.rs` parses the tab's text into a flat tree of small nodes. A node
  holds offsets into the text, never a copy of it, so tag names, attributes
  and the text of the page are read in place.
- `webcss.rs` reads the page's style sheets (`<style>`, linked local files,
  `@import` five deep), matches selectors and runs the cascade. The sheets
  live only while the cascade runs. What stays is one computed style per
  distinct result, shared by every element that comes out the same, and a
  2-byte index in each node.
- `weblayout.rs` lays out block flow with collapsing margins, line boxes,
  floats, positioned boxes, lists, tables, flexbox and grid, and paints with
  GDI in CSS order (in-flow boxes, then floats, then positioned boxes). It
  keeps one 44-byte box per block. Lines of text are not stored: the
  paragraphs on screen are flowed again at each paint.
- `webpane.rs` is the pane: scrolling, links, double-click to the source,
  and the pictures' side of the helper protocol.

**The page and its text.** Everything the page holds points into the text it
was drawn from, so the two must never drift apart. The pane notes the tab's
revision and length when it renders. While they still match it reads the
tab's own buffer. The first edit after a render is described to it by the
undo recorder (position, removed, inserted), and from that it rebuilds the
text as it was, once, and keeps that copy until the next refresh. A change
nobody described means the page is drawn afresh. Previews are refreshed by
opening, saving or `Ctrl+R`, never while typing.

**Pictures.** `webimg.rs` runs in `notepad-rs.exe --helper img`: Windows'
imaging component (WIC) is loaded there, not in Notepad. The pane first asks
for a picture's size, and for pixels only when the picture is in view, at the
size it is shown. Both directions are `WM_COPYDATA`. Pixels come back as
premultiplied BGRA and become a DIB section. Past 24 MB of pixels the
pictures out of view are dropped. The helper exits when the pane closes, if
Notepad is gone, or after two idle minutes.

**A heap of its own.** Freed memory only goes back to Windows a page at a
time, and in the process heap a page that held the preview's blocks usually
also holds something that is still alive. Measured, that kept about 0.6 MB
for good after one preview. So `arena.rs` installs a global allocator that,
while the preview is working, serves that thread from a second heap in one
reserved range of addresses, and tells blocks apart by address when they are
freed. Closing the pane drops everything and destroys the heap. The heap is a
fixed-size one (that is what keeps it in a single range), so blocks over
128 KB and anything that doesn't fit still come from the process heap, which
returns large blocks whole anyway.

**Pages that misbehave.** The release build aborts on a panic, so the engine
must not have one. Lengths are clamped where they are read (2^20 px), running
sums saturate, intrinsic widths are capped, nesting stops at 150 levels, a
page over six million characters isn't drawn, and layout has a four-second
budget after which the rest of the page is left out and the pane says so.
The tests lay out and paint generated pages (`WEB_FUZZ=<n>` sets how many),
a set of hostile ones, and every prefix of a real page, in debug builds with
overflow checks and in release builds.

**Not there on purpose.** Scripts, web fonts, SVG, pseudo-elements,
background pictures (a gradient is drawn as a blend of its first and last
colours), clipping and scrolling of overflow, `z-index`, transforms
and anything fetched from the network. View → Open preview in browser serves
the page to the default browser for those.

## Languages and Format document

`code.rs` holds one table, `PROFILES`: a row per language with its keywords,
comment marks, the lexer switches it needs (which strings, here-documents,
regular expressions it has) and which formatter reads it. One lexer walks all
of them. The table is `static` data in the exe, so a language costs no memory
until a file of it is on screen, and then only what colouring always did.

`reformat.rs` picks the formatter:

| Formatter | Files | What it changes |
| --- | --- | --- |
| `bracefmt.rs` | the brace languages, PowerShell | indentation from brackets, spacing that can be read only one way |
| `pyfmt.rs` | Python | indentation, spacing, blank lines round `def` and `class` |
| `blockfmt.rs` | Lua, Ruby, shell, CMake, batch | indentation from the words that open and close blocks |
| `datafmt.rs` | TOML, INI, YAML | `key = value`; YAML's leading spaces only |
| `mdfmt.rs` | Markdown | tables, heading and blank-line spacing |

Three rules hold for all of them. A formatter never joins or splits lines of
code. It reads its own result before handing it over and compares it with the
original: the same tokens in the same order (code), the same indent levels
and line breaks (Python), the same keys and values (TOML), the same shape
(YAML), the same blocks (Markdown). Anything else and the text stays as it
was, with the place and the reason in the menu row. And what it can't read
with certainty it declines: a block word without its partner, a string with
no end, a `.m` file that is MATLAB.

They work on vectors that are freed on return. Only the JSON, JSONL, SQL and
HTML formatters run as a file opens.

`notepad-rs.exe --helper format <from> <to> [language]` runs the same code
with no window; it is how the formatters are checked against whole source
trees (the result of rustfmt and gofmt on our output against theirs on the
original, Python's `ast`, `tomllib`, a YAML event stream, a Markdown
renderer, `bash`'s own printout of a function, PowerShell's tokenizer).

## Language detection

`detect.rs` names the language of a text that has no telling file name.
`syntax::lang_of` asks it last, after the user's choice and the extension.

It reads the first 4,096 characters where they lie, a line at a time, and
allocates nothing: the scores are arrays on the stack and the signals are a
constant table. A tab keeps `guess` (one byte) and `guess_key` (a check sum of
those characters, four bytes). `lang_of` is called on every paint; it
computes the check sum (about 3 microseconds) and runs the detector (about
a quarter of a millisecond) only when the sum has changed. Typing past the
first 4,096 characters never runs it.

The order of things:

1. What the text says of itself: `#!/...`, `<!DOCTYPE`, `<?xml`, `<?php`,
   `@echo off`, `[section]` over `key = value`, `{` or `[` followed by what
   JSON goes on with, two lines that open with a date and a time.
2. Lines that prove nothing are set aside: sentences, lines of five or more
   plain words, rulers (`=====`), the inside of `"""` and of Markdown code
   fences. A comment line counts only for how it starts.
3. Every other line is held against the table. A signal is a string at the
   start of a line, anywhere in it, at its end, or the whole of it, with the
   language it speaks for and a weight. Rules that need two looks (`def x:`
   against `def x`, `import` in nine languages, `NAME=value`, `Verb-Noun`,
   `%name%`, a CSS rule, a Makefile target over a tab) are in `rules`. Each
   signal counts three times at most.
4. A language is named when its score is 8 or more, from two kinds of
   signal or one that is decisive, and 3 clear of the next (C and C++, C
   and Objective-C are one family: a tie goes to C). `Other` collects what
   the program has no colours for; when it wins the text is plain.
5. The last answer is passed back in and kept while it still has support.

A guess never formats a file as it opens, JSON apart (`syntax::guessed`).

Checked with `--helper detect` on 8,963 source files with their names hidden
(84.6% named right, 14.2% left plain, 1.1% named wrong, a third of those
Blade templates called HTML) and on 5,918 text, licence and documentation
files (96% left plain; the rest are almost all manuals that do hold CMake or
shell commands).

## Colour emoji

GDI draws emoji in monochrome. After the EDIT control paints, `overlay_emoji`
finds emoji clusters in the visible lines, locates them with `EM_POSFROMCHAR`,
and redraws each one through a Direct2D DC render target with
`D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT` and *Segoe UI Emoji*. Documents
without emoji never initialise Direct2D.

## Menus

The menu bar is not a Win32 menu bar. The *File / Edit / Format / View* row is
painted by the window, and each button opens a normal popup menu with
`TrackPopupMenuEx`. A thread-local `WH_MSGFILTER` hook (`MSGF_MENU`) watches the
menu loop so that hovering another button or pressing ← / → moves to the
neighbouring menu, the way a native menu bar behaves. `SC_KEYMENU` handles
`Alt`, `F10` and `Alt+letter`.

## Sessions and single instance

- The first instance creates the mutex `Local\notepad-rs-primary` and owns the
  session. Later launches find its window and forward the request with
  `WM_COPYDATA`. `/new` opens an independent window that doesn't own a session.
- The edit journal records changes immediately. A one-second timer coalesces
  session writes while typing. Metadata changes and retries schedule a
  15-second check. History can schedule the next eligible snapshot later.
  Once work is complete, the timer stops. Minimise saves changed tabs and
  normal shutdown writes the full session to `%LOCALAPPDATA%\notepad-rs\session`. Writes are atomic
  (temp file + rename).
- Closing a tab writes unsaved text to *Recently closed* first. If the write
  fails, the tab stays open and a warning explains how to keep the text.

## Version history

`history.rs` stores full snapshots as UTF-8 text, one folder per note. The
folder key is the tab id for untitled notes and a hash of the path for files.
Snapshots are taken on save, on close, on exit and at most every five minutes
while editing. Identical content is never stored twice. Thinning keeps every
version from the last day, then one per hour, day or week as versions age.

The viewer computes line-level change counts with an LCS over the differing
middle of two versions, after trimming the common prefix and suffix.

The side-by-side view (`diff.rs`, also behind File → Compare with) matches
whole lines: lines are interned to numbers, lines that occur once on both
sides anchor the alignment (patience), and Myers' O(ND) search fills in
between the anchors. A stretch that would take more than 1,200 edits is shown
as replaced rather than searched further. Inside a changed line the common
start and end are found and the middle is marked.

## Files changed on disk

`watch.rs` keeps each file tab's last write time and size, and compares them
when the window is activated and when a tab is shown. There is no watcher
thread and no directory handle. The check is posted (`WM_WATCH`) so that a
reload never happens inside another message that may be reading the text.

## Line numbers, bookmarks, whitespace

`gutter.rs` draws all three in the composed paint, over what the EDIT control
painted. Line numbers use the control's own left margin (`EM_SETMARGINS`).
No table of line starts is kept: the number of the first visible line is
counted from the text and the count is carried from one paint to the next.

## Find

`findbar.rs` owns the find bar and `Hunt`, the one search used by the bar,
replace, and Find in all tabs (`findall.rs`). A regular expression is compiled
by `regex.rs` to a small program run by a Pike VM: every thread is at a
different instruction, so a step costs at most the size of the program and
the whole search is linear in the text. A CR LF pair is read as one character
so that a match can't start or end inside a line break.

The Find in all tabs window is the one modeless dialog (`App::results`): the
message loop gives it its keys with `IsDialogMessageW` before the editor's
accelerators see them.

## Printing

`print.rs`. Notepad starts `notepad-rs.exe --helper print` with the text on
stdin; the helper shows `PrintDlgEx`, lays the pages out with GDI and prints
them, and is gone. `draw()` paints through a `Sheet` (size, resolution and
printable area), so the same code draws on a printer and, for the tests, on a
bitmap.

## Where things are kept, policies, installing

`place.rs` decides once per process where the session, the history and the
settings are: `%LOCALAPPDATA%\notepad-rs` and the registry, or for a portable
copy the `data` folder beside the program, with the settings in a hive file
loaded by `RegLoadAppKey` (so the code that reads and writes settings is the
same). A portable copy has its own primary-instance mutex, and its main
window carries a number of its folder (the `NpPlace` window property) so that
a second start is handed to the right window. `place.rs` also reads the
policies, once.

`install.rs` runs when the process is started with `--install`,
`--uninstall` or `--setup`, or under a file name with `setup` in it, before
the editor's window exists (so it never touches the editor's state). The
setup window is a dialog over the same functions the switches call. The
redirect of `notepad.exe` is the one value that belongs to the machine: when
it can't be written, the program starts itself elevated with
`--redirect on|off "<exe>"`, which changes that value and nothing else.
Uninstalling takes the redirect back before anything is removed and stops if
that fails. With `NOTEPAD_RS_PROFILE` set, an installation is a rehearsal:
the same code, with its registry under the profile's own key and its files
in the profile's folders, which is how it is tested without an administrator.
`jumplist.rs` talks to the shell's jump list from a helper process.

## Windows Notepad import

`session::parse_win_tab` reads the Windows 11 Notepad `TabState` format,
checks every CRC32, and replays the appended edit log. See
[FILE-FORMATS.md](FILE-FORMATS.md).

## Source map

| Module | Responsibility |
| --- | --- |
| [`main.rs`](../src/main.rs) | Window, tab strip (the title bar) and menu row, documents, file I/O, theming |
| [`paged.rs`](../src/paged.rs) | Large-file sections, bounded search and streaming saves |
| [`diagnostics.rs`](../src/diagnostics.rs) | Inline checks, syntax hints and hover messages |
| [`complete/packages.rs`](../src/complete/packages.rs) | Suggestions from nearby manifests |
| [`complete/project.rs`](../src/complete/project.rs) | Project type lookup with read and time limits |
| [`compat.rs`](../src/compat.rs) | Windows version and DPI support |
| [`save_name.rs`](../src/save_name.rs) | Filename suggestions on first save |
| [`selection.rs`](../src/selection.rs) | Word and line selection |
| [`complete.rs`](../src/complete.rs) | The completion list: works out what a name is from the text, lists its members |
| [`members.rs`](../src/members.rs) | The members of each language's everyday types, as constant text |
| [`autoedit.rs`](../src/autoedit.rs) | Typing help in code files: auto-close, wrap, Enter indent, Tab spacing |
| [`markup.rs`](../src/markup.rs) | HTML tags: auto-close, `</`, matching-tag outline and linked rename |
| [`emmet.rs`](../src/emmet.rs) | Emmet abbreviation expansion |
| [`split.rs`](../src/split.rs) | Split view: the second pane, its strip, linked files and follow |
| [`spell.rs`](../src/spell.rs) | On-demand spell check: what counts as prose, the marks, and the helper that asks Windows |
| [`undo.rs`](../src/undo.rs) | Undo/redo history with word grouping and a memory budget |
| [`emoji.rs`](../src/emoji.rs) | Emoji cluster detection and the Direct2D colour overlay |
| [`findbar.rs`](../src/findbar.rs) | Inline find and replace bar |
| [`home.rs`](../src/home.rs) | Home sidebar: open, recently closed, recent files, search |
| [`history.rs`](../src/history.rs) | Version snapshots, thinning, line diff and the history viewer |
| [`session.rs`](../src/session.rs) | Session persistence, recently closed, Windows Notepad importer |
| [`dlg.rs`](../src/dlg.rs) | In-memory dialog templates: Go to line, Font |
| [`syntax.rs`](../src/syntax.rs) | Language detection and on-screen syntax colouring |
| [`paint.rs`](../src/paint.rs) | Flicker-free painting: the edit control's text, colours and emoji composed off screen |
| [`format.rs`](../src/format.rs) | Streaming JSON / JSON Lines formatter, SQL and HTML layout, the syntax checks |
| [`codefmt.rs`](../src/codefmt.rs) | CSS and JavaScript formatters, each checked token for token against its input |
| [`mdview.rs`](../src/mdview.rs) | GDI Markdown preview pane |
| [`livepreview.rs`](../src/livepreview.rs) | Local live-reload server for HTML previews |
| [`update.rs`](../src/update.rs) | On-demand update check |
| [`helper.rs`](../src/helper.rs) | Short-lived helper processes: Open/Save dialogs, links, the spell checker, the picture decoder |
| [`webpane.rs`](../src/webpane.rs) | The in-app HTML preview pane: scrolling, links, double-click to source, pictures |
| [`webdom.rs`](../src/webdom.rs) | HTML parser: a flat tree of small nodes that point into the tab's text |
| [`webcss.rs`](../src/webcss.rs) | CSS: style sheets, selectors, the cascade, one computed style per distinct result |
| [`weblayout.rs`](../src/weblayout.rs) | Layout and GDI painting: flow, floats, positioning, tables, flexbox, grid |
| [`webimg.rs`](../src/webimg.rs) | Picture decoding (WIC) in a helper process |
| [`arena.rs`](../src/arena.rs) | A second heap for the preview, destroyed whole when it closes |
