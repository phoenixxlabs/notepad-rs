# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed

- Word wrap is now on by default, so long lines stay within the window.
  It applies to existing installs too. Turn it off under Format → Word wrap.

## [0.3.1-beta.9] - 2026-12-12

### Fixed

- Finishing installation or repair no longer opens a second setup window.
  File associations and Windows Notepad settings are separate actions on
  the completion screen. Existing choices are kept unless you change them.

## [0.3.1-beta.8] - 2026-12-12

### Changed

- The x64 installer now uses the wt-rs setup layout for installation, repair
  and removal. It includes both licences and optional Windows integration.
- The portable ZIP still contains the native editor. Its built-in setup
  dialog remains available without .NET Framework.

## [0.3.1-beta.7]

### Repository and documentation

- Point the official fallback release link and build guides to the new repository.
- Put installation and licensing on the front page. Split usage, Windows
  deployment and release instructions into linked guides.
- Include the guides, screenshots and dependency notices in the release ZIP.
- Keep completion buffers compatible with Rust 1.88 and tie project lookups
  to the lifetime of the completion cache.

### Changed
- A file whose language was only guessed from its text (SQL or HTML in a
  `.txt`) is no longer laid out as it opens. JSON still is.

### Added
- Format document (Shift+Alt+F) for C, C++, C#, Java, Kotlin, Go, Rust,
  Swift, Dart, Scala, PHP, Groovy, Objective-C, Zig, shaders, Protocol
  Buffers, GraphQL, Terraform, Solidity, R, PowerShell, Python, Lua, Ruby,
  shell scripts, CMake, batch files, TOML, INI, YAML and Markdown. Each
  result is read back first: if the tokens, the nesting or what the file says
  would differ, the text is left as it is and the menu row says where. Never
  run as a file opens. Lines are not joined or split.
- Syntax colouring for the languages above and for Perl, Makefiles,
  Dockerfiles and Haskell, all from one table of read-only data. Untitled
  notes are also recognised from a `#!` line.
- Typing help in every code language, not only JSON, SQL, HTML, CSS and
  JavaScript: brackets and quotes close themselves, Enter after `{` (or
  after `:` in Python and YAML) indents and puts the closer on its own line,
  a closer at the start of a line steps back. Each language has its own
  rules (no `'` pairing in Rust, where it is a lifetime; a tab in Go; `#`
  and `//` comments are left alone). It also works in a note without a name
  once its language has been detected.
- Completion reads the other files of the project: a class that the file
  doesn't declare is found in the file that does (`Dog.java` in another
  folder), and a class lists what it inherits too. Read-only and bounded:
  local saved files only, inside the project folder, no links or junctions,
  no hidden, dependency or build folders, 256 KB a file, 150 ms a list; the
  text read is freed as soon as the list is made. Off with Format >
  Automatic local package suggestions.
- Completion: type `testing.` and the members of whatever `testing` is are
  listed (`length()`, `trim()`, ... for a Java `String`), with what each takes
  and gives back. The type is read from the declaration in the file
  (`String testing`, `testing: String`, `testing = "..."`, `var x = new
  ArrayList<>()`), chains are followed (`s.trim().split(",")`), and the
  classes of the file itself list their own fields and methods. Everyday
  types are built in for Java, C#, JavaScript/TypeScript, Python, Kotlin,
  Rust, Go, C++, Swift, Dart, Ruby and Lua; where a type can't be told, the
  names the file itself puts after a dot are offered. Arrows choose, Tab or
  Enter accepts, Esc closes, Ctrl+Space lists the names of the file. Nothing
  is indexed or kept: the list is worked out from the text when it opens and
  its memory is given back when it closes.
- Language detection answers sooner: one clear line is enough (`public
  class Main {`, `def main():`, `fn main() {`, `function f(a) {`), where it
  used to wait for four or five. When the answer changes, every line on
  screen is coloured anew at once and the status bar follows, instead of
  line by line as you type.
- Language detection for untitled notes and for files whose name doesn't
  say: 42 languages told apart by what only they write, with sentences,
  comments and Markdown code fences set aside. Plain text when in doubt. No
  memory is allocated for it; a tab keeps five bytes. `notepad-rs.exe --helper
  detect <file>` says what a file is taken for.
- `notepad-rs.exe --helper format <from> <to> [language]` formats a file
  without a window (`@list` takes a file of `from<TAB>to` lines).
- Files changed by another program are noticed when the window becomes
  active or a tab is shown (one attribute query per tab on screen; no watcher
  runs). A tab without unsaved edits takes the new text as one undo step. A
  tab with unsaved edits keeps them, the menu row says the file changed, and
  what is on disk goes into Version history ("On disk"); File → Reload from
  disk loads it, also as one undo step. A file that is gone leaves its text
  in the tab. Saving over a file that changed since it was read keeps what
  was there in Version history first. Nothing is asked.
- File → Read-only for a tab, remembered with the session.
- Edit → Lines: sort A to Z / Z to A, remove duplicate lines, trim trailing
  spaces, duplicate (Ctrl+D), move up / down (Alt+Up, Alt+Down), join
  (Ctrl+J), delete (Ctrl+Shift+K). Edit → Change case: UPPERCASE
  (Ctrl+Shift+U), lowercase (Ctrl+U), Title Case. Each is one undo step.
- View → Line numbers, drawn in the editor's own margin (a wrapped line is
  numbered once). Bookmarks: Ctrl+F2 marks a line, F2 and Shift+F2 go to the
  next and the previous; they move with their lines and are kept in the
  session. View → Show whitespace: spaces, tabs and line ends.
- Syntax colouring for YAML, TOML, INI and other settings files, PowerShell,
  batch files, Python and logs.
- File → Print (Ctrl+P) and File → Page setup: margins, orientation, header
  and footer (`&f` file name, `&p` page, `&P` pages, `&d` date, `&t` time,
  `&l` `&c` `&r` to place them), optional line numbers, the selection or a
  range of pages. Long lines wrap at a space and keep their indent. The print
  dialog and the printing run in a helper process, so Notepad itself loads
  none of it.
- Regular expressions in the find bar (the `.*` button) and in replace:
  `.`, classes, `\d \w \s`, `\b`, `^` and `$` per line, groups, `|`,
  `* + ? {n,m}` and their lazy forms, `\n` for a line break; `$1`…`$9`, `$0`,
  `\n` and `\t` in the replacement. The matcher is a from-scratch Pike VM: its
  time is linear in the text, so no pattern can hang the editor. There are no
  back-references and no look-around. A pattern that is wrong says what is
  wrong with it.
- Edit → Find in all tabs (Ctrl+Shift+F): every match in every open tab in a
  list, in a window that stays open beside the editor. Selecting a row shows
  the match in its tab; Enter or a double click goes there. Match case, whole
  word and regular expressions as in the find bar. The first 2,000 matches
  are listed.
- File → Compare with: the tab against its saved file or another open tab,
  side by side. Lines are matched with patience anchors and Myers' algorithm,
  and the changed part of a changed line is marked. F7 / Shift+F7 move
  between changes. Version history has the same view: compare a version with
  the one before it, or with the text now.
- The status bar shows how much is selected: characters, words and lines.
- With word wrap on, "Ln" in the status bar and Edit → Go to count real
  lines rather than rows.
- View → Always on top.
- The taskbar's jump list: the ten files opened last and New window. It is
  written by a helper process a few seconds after the list changes, and only
  when it changed.
- `notepad-rs.exe --install` and `--uninstall`: notepad-rs installs itself
  for one user or, with `--all-users`, for the computer (program folder,
  Start menu shortcut, "Open with", `notepad-rs` in Win+R, and the entry in
  Settings → Apps). `--system-notepad` adds the redirect of `notepad.exe`.
  `--quiet` shows nothing; exit codes 0 done, 1 failed, 2 wrong command line,
  5 administrator needed. Installing over a running Notepad moves it aside.
- A setup window: a copy of the program named `notepad-rs-setup.exe` (or
  `notepad-rs.exe --setup`) opens it instead of the editor. Install, Replace
  Windows Notepad / Put Windows Notepad back, Uninstall. Replacing needs an
  administrator for the one machine-wide value and nothing else. Uninstalling
  puts Windows Notepad back first, and closes the Notepads that are open.
  Text files... opens Windows' Default apps page for notepad-rs, which the
  installation now registers with (only the user can choose a default there).
- The installed copy no longer carries the "from the Internet" mark of a
  downloaded setup file.
- The C runtime is linked statically: notepad-rs no longer needs the Visual
  C++ redistributable (`vcruntime140.dll`) to be on the computer.
- Portable mode: with a file called `notepad-rs.portable` beside the program,
  the session, the history and the settings (`data\settings.dat`) are kept in
  a `data` folder beside it, nothing is written to the registry or the
  profile, and it is separate from an installed notepad-rs.
- Policies for administrators under `Software\Policies\PhoenixxLabs\notepad-rs`
  (HKLM, or HKCU where HKLM says nothing): `DisableUpdateCheck`,
  `DisableVersionHistory`, `DisableJumpList`, `DisablePrinting`. Templates for
  the Group Policy editor are in `docs/policy`.
- Syntax colouring for JSON, JSON Lines, SQL, Markdown, HTML/XML, CSS and
  JavaScript/TypeScript, drawn only for the visible lines (no memory cost).
- Format → Format document (Shift+Alt+F) pretty-prints JSON and JSON Lines in
  place and lays out SQL; Format → Minify / compact puts JSON Lines back on one
  line per record. Invalid JSON reports the exact line and column.
- Format → Syntax to choose the language of a tab.
- View → Preview (Ctrl+Shift+V): Markdown in a GDI-rendered side pane, and
  HTML drawn by notepad-rs's own engine: an HTML parser, a CSS cascade
  (selectors, custom properties, `calc()`, media queries, `@import`) and a
  layout engine with block and inline flow, floats, positioned boxes, lists,
  tables, flexbox and grid, painted with GDI. No browser engine is loaded and
  WebView2 isn't used. Links work (`#anchors` scroll, local pages open in a
  tab, web links go to your browser) and double-clicking anything selects
  its source in the editor. Scripts, web fonts, SVG, background pictures and
  network resources aren't shown in the pane (a gradient is drawn as a blend
  of its first and last colours); View → Open preview in browser
  (Ctrl+Shift+B) shows the page in the default browser, scripts and all.
  Previews update on save or View → Refresh preview (Ctrl+R), never by
  themselves while you type.
- The HTML preview's memory: it reads the page from the tab's text in place
  and keeps a few bytes per element, one style per distinct result and one
  box per block, built in a heap of its own that is destroyed when the pane
  closes. Pictures are decoded in a helper process, only those in view and at
  the size they are shown (at most 24 MB of pixels, then the ones out of view
  are dropped). Measured: about 0.2 MB in Notepad while a page with pictures
  is open (plus a 1.6 MB helper while pictures are showing), under 0.1 MB
  kept after closing it.
- The preview can't be made to crash or hang the editor by a page: lengths
  are clamped where they are read, positions saturate, nesting stops at 150
  levels, and a page that takes more than four seconds to lay out is shown as
  far as it got with "Preview cut short". Checked with 60,000 generated pages,
  a set of hostile ones, and every prefix of a real page.
- The status bar shows the tab's language.
- Typing help in code files (JSON, JSON Lines, SQL, HTML, CSS, JavaScript):
  brackets and quotes close themselves and are typed over, Backspace removes
  an empty pair, a selection is wrapped rather than replaced, Enter keeps the
  indent and opens up a pair, and Tab / Shift+Tab indent with the file's own
  spaces (single lines or whole selections). JSON never gets a tab character.
  It works on the current line in place and keeps no buffers.
- JSON commas: a value started in front of another member or element gets
  its comma, and a key or element added after one without a comma gives it
  one. Typing `,` steps over a comma that was added for you, Enter keeps it
  on its line, and Backspace that empties the new value removes its commas.
- Double-click selects the word under the pointer (letters, digits and `_`,
  a number with its dots, or one symbol), and dragging with the button
  still down extends the selection by whole words.
- Format → Check syntax (F7, and a button in the menu row): runs only when
  asked. The result shows in the menu row until the next edit; a problem is
  selected and reported by line and column.
- File → Check for updates: an on-demand check that says whether a newer
  version exists and offers to open its download page. Nothing is checked in
  the background, and nothing is downloaded or installed automatically.
- Check spelling, only when asked: `F7` in text and Markdown, `Shift+F7` in
  any file, Edit → Check spelling, or the button in the menu row. Misspelt
  and repeated words are underlined; `F7` again steps through them with
  suggestions, *Ignore all* and *Add to dictionary*, and right-clicking a
  marked word offers the same. `Esc` clears the marks. Windows' own
  dictionaries are used, for every language you type in at once, and only
  prose is checked (text, comments and alt/title texts in HTML; comments and
  strings in code; never links, paths, identifiers or ALL-CAPS). The checker
  runs in a helper process for as long as marks are showing; Notepad loads
  nothing and keeps 8 bytes per marked word, which follow your edits.
- HTML editing: typing `>` closes the tag you just wrote (`<div>` gives
  `<div>|</div>`; void elements such as `<br>` and `<img>` are left alone),
  and typing `</` finishes the nearest element that is still open. The tag
  under the caret and its partner are outlined, and changing one tag name
  renames its partner as you type (one undo step for both).
- Emmet abbreviations in HTML: type `div.card>ul>li*3` (or `nav#top>a{Home}`,
  `table>tr*2>td*2`, `input:email`, `p>lorem10`, `!` for a whole page) and
  press Tab. Child, sibling, climb-up, groups, repeats, `$` numbering,
  `.class`, `#id`, `[attributes]` and `{text}` are supported; the caret
  lands in the first empty spot. Tab still indents anything else.
- Format document for HTML and XML, CSS and JavaScript. Block elements go
  on their own lines and are re-indented; inline elements and the text in
  `<pre>` and `<textarea>` stay as they are. Code inside a page is formatted
  too: `<style>`, `<script>` (and JSON in `application/ld+json`, import maps
  and the like) and `style=""` attributes. The formatter reads its output
  back and leaves the text as it was unless every token is the same and no
  line break moved anywhere JavaScript gives it meaning (`return`, `++`,
  `=>` and so on). Rendered pages were compared pixel for pixel in a browser
  before and after; JSX and TypeScript casts are left alone.
- Split view (View → Split view, `Ctrl+\`): a second editor beside the first,
  side by side or one above the other. Open it on the files a page links to
  (stylesheets, scripts, frames, linked pages) with `Ctrl+click` or `F12` on
  the link, from the strip over the panes, or with a tab's *Open beside*.
  With the caret on a class, an id or a function name, the file beside
  scrolls to where it is used and outlines it, both ways: page to style
  sheet and script, selector or `getElementById('…')` back to the page.
  `F12` opens the linked file that has it. `F6` moves between the panes, the
  bar between them drags (double-click evens them up), and the strip can
  swap the sides or turn the split. It costs no memory while closed and
  nothing measurable while open: the second pane is another view of a tab's
  own text block.

### Fixed
- Coloured files no longer flash uncoloured. Typing, Enter, Backspace,
  deleting, undo, selecting, clicking, scrolling, switching tabs, zooming and
  the find bar all used to show the text in one plain colour for a moment
  (2-400 ms) before the colours came back; a selection could also blink while
  Backspace removed indentation. The editor's own drawing is now kept off the
  screen and every change is shown in one step, already coloured. It is
  faster too (a keystroke takes about half as long), and uses no extra memory.
- Colour emoji no longer grow a brighter right edge after a few redraws.
- Double-clicking in a code file no longer flashes the line in plain colours
  until the mouse button comes up, and no longer highlights the word *before*
  the pointer when you click the left half of a word's first letter (the
  system edit control's own word selection did both).
- Undoing a typing-help edit puts the caret back where it was, instead of
  selecting the blanks or lines that edit had touched.

### Changed
- The update check and the licence pages moved to phoenixxlabs.com.
- The Windows title bar is gone: the tab strip is the title bar, with flat
  minimize, maximize and close buttons. Double-clicking the empty strip now
  maximizes the window, as with any title bar (it used to open a new tab).
- Invalid JSON in Format document is reported in the menu row, not a dialog.
- Nothing typed is lost to a crash: every edit is appended to a per-tab
  journal (checksummed, sequence-numbered) that a background thread flushes
  to disk immediately, and replayed on the next start. Full snapshots follow
  about a second after a change (was every 15 s), written with fsync and
  write-through renames, and empty the journal.
- JSON, JSONL, SQL and HTML files open formatted (HTML with the CSS and
  JavaScript inside it). It runs once, when the file is loaded into its
  tab, never while typing. One undo step brings back the original. The file
  on disk is untouched and the tab still counts as saved. Invalid files and
  files over 4M characters open as they are, and Format → Format files on
  open turns it off. Stand-alone CSS and JavaScript files are never
  formatted on open, so line numbers in browser errors still match the
  file; Format document does them on request.
- Back on the ordinary Windows heap: the Segment Heap opt-in in the manifest
  cost ~115 KB of fixed heap commit in a small process and returned a closed
  35 MB file no better (3.48 MB after closing vs 3.57 MB).
- The eight UI symbols (menu, plus, close, chevrons) are drawn as lines, not
  from an icon font, and the startup scan of installed fonts is gone.
- Freed heap pages are handed back after startup and whenever the window loses
  focus.
- Two fewer system libraries at startup: oleaut32 and bcryptprimitives are
  delay-loaded (only the emoji renderer's error path and the live preview's
  random token use them; hash collections are now B-trees, which need no
  random seed), and dwmapi loads only for a dark title bar.
- The Open/Save dialogs and opening links now run in a short-lived helper
  process. They load the Explorer shell, which never unloads: this used to add
  ~40 MB to Notepad for the rest of the session.
- Licence changed from MIT to dual licensing: PolyForm Noncommercial 1.0.0
  (free for personal and non-commercial use) plus a paid commercial licence for
  businesses. The commercial licence is one PhoenixxLabs licence that covers
  every PhoenixxLabs program: £5 per device one-off with lifetime updates,
  device packs, and yearly site licences (£400 up to 250 devices, £950
  unlimited). See COMMERCIAL-LICENSE.md.

## [0.3.0] - 2026-12-10

### Added
- Version history: full snapshots on save, close, exit and every five minutes
  while editing, with automatic thinning and a viewer that shows line changes,
  restores versions (undoable) and opens them as new tabs.
- Tab context menu: close, close others, close to the right, close all,
  reopen, duplicate, version history, copy path, open containing folder.
- Custom-drawn File / Edit / Format / View menu row in the Windows 11 style,
  with mouse and arrow-key switching between open menus.
- `NOTEPAD_RS_PROFILE` environment variable for separate settings profiles.

### Changed
- Tabs keep a minimum width so the close button always fits. The tab strip
  scrolls (arrows and mouse wheel) and keeps the active tab in view.
- Recently closed now keeps up to 200 notes.

### Fixed
- Recent files that no longer exist are removed before they're shown,
  instead of failing with "file not found" when clicked.
- Restored file tabs whose file was deleted are dropped quietly (only when
  they held no unsaved text).

## [0.2.0] - 2026-12-10

### Added
- Tabs sharing one native edit control, with lazy loading of restored files.
- Multi-level undo/redo with word grouping and a memory budget.
- Colour emoji rendered through a Direct2D overlay.
- Inline find and replace bar. Custom dark-capable Font dialog.
- Home sidebar with search across note contents.
- Session persistence. Closing never prompts, and unsaved text goes to
  *Recently closed*.
- Single-instance behaviour and import of Windows 11 Notepad tabs.
- `scripts/replace-notepad.ps1` to make notepad-rs the system Notepad.

### Fixed
- Direct2D now uses a software render target, avoiding about 60 MB of GPU driver memory.

## [0.1.0] - 2026-12-09

### Added
- First version: a single-window Win32 Notepad that memory-maps files and
  decodes them straight into the edit control's buffer.
