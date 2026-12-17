# Using notepad-rs

[Overview](../README.md) / [Windows setup](WINDOWS.md) / [Keyboard shortcuts](#keyboard-shortcuts) / [Local data](#where-your-data-lives)

[Editing](#editing) / [Large files](#editing-large-files) / [Tabs](#tabs-and-sessions) / [History](#home-and-history) / [Code](#code-and-data-files) / [Windows integration](#windows-integration)

## Editing

- Multi-level **undo and redo** with word-sized steps (`Ctrl+Z`, `Ctrl+Y`)
- Triple-click a line to select it. Double-click its line number or the empty space past the text to select the whole line.
- **Double-click** selects the word under the pointer: letters, digits and `_`, a number with its
  dots (`1.68`, `127.0.0.1`), or a single symbol, never the spaces or punctuation around it. Keep
  the button down and drag to extend by whole words
- `Ctrl+Backspace` / `Ctrl+Delete` delete whole words
- **Colour emoji**, including skin tones, ZWJ sequences and keycaps
- Inline **Find / Replace** bar: search as you type, match count, match case,
  whole word, replace all
- **Regular expressions** in find and replace (the `.*` button): classes, groups, alternation,
  counted and lazy repeats, `^` `$` `\b`, and `$1` in the replacement. The matcher is notepad-rs's
  own and its time grows only with the length of the text, so no pattern can hang the editor.
  Back-references and look-around aren't supported
- **Find in all tabs** (`Ctrl+Shift+F`): every match in every open tab in one list, in a window
  that stays open beside the editor. Walk the list to see each match in its tab; `Enter` goes there
- **Line tools** (*Edit → Lines*): sort A to Z or Z to A, remove duplicate lines, trim trailing
  spaces, duplicate (`Ctrl+D`), move up and down (`Alt+↑` / `Alt+↓`), join (`Ctrl+J`) and delete
  (`Ctrl+Shift+K`), on the selected lines or the caret's. *Edit → Change case* gives UPPERCASE,
  lowercase and Title Case. Each is one undo step
- **Line numbers**, **bookmarks** (`Ctrl+F2` marks a line, `F2` / `Shift+F2` go to the next and the
  previous; they move with their lines and are kept in the session) and **visible whitespace**
  (a dot for a space, an arrow for a tab, a mark where a line ends)
- Word wrap (on by default), zoom (`Ctrl` + wheel), go to line, time/date stamp. With word wrap on, line numbers,
  *Ln* in the status bar and *Go to line* still count real lines, not rows
- The status bar counts what is selected: characters, words and lines
- **Read-only** for a tab (*File → Read-only*), remembered with the session
- **Printing** (`Ctrl+P`) and **Page setup**: margins, portrait or landscape, a header and a footer
  with the file name, page numbers, date and time, optional line numbers, and printing only the
  selection or a range of pages. The print dialog and the printing happen in a helper process
- **Format → Encoding** and **Format → Line endings** default to Automatic. In ordinary tabs, mixed endings become the most common style in the original file (first encountered breaks a tie). Files without line breaks default to CRLF. Automatic encoding keeps the detected UTF-8, UTF-8 with BOM, UTF-16 LE/BE or ANSI format, switching ANSI to UTF-8 if new characters would be lost. Pick a specific format in either menu to override it. Opening a file alone writes nothing to it.
- Atomic saves (temp file + `ReplaceFile`), so a failed save never truncates the original

## Editing large files

Files of 1 MiB or more open in sections of about 256 KiB. Use **Edit > Large file sections**
or hold Ctrl+Alt and press Home, Page Up, Page Down or End. Save your changes before
moving to another section. Reopening an unchanged file restores the last section.
Section editing supports UTF-8 and UTF-16. Convert older code pages first.

Search scans 64 KiB at a time plus overlap for boundary matches.
F3 and Shift+F3 wrap across a saved file for literal text and regular expressions
that match between 1 and 32,768 UTF-16 units. Unsaved changes, patterns that can
match empty text and unbounded patterns such as `.*` limit search to the current section.
For supported patterns, **Replace All** offers an immediate whole-file save without
undo, a section edit with undo, or Cancel. Whole-file operations run synchronously.

Section saves stream the rest of the file unchanged. Inside an edited span, existing
line endings are reused in order. Extra breaks use the section's detected style.
Saving needs space for a temporary copy beside the original. If the recovery copy
cannot be written, the editor keeps the affected work open.

## Tabs and sessions

- **Tabs** in one window: drag to reorder, middle-click to close, the strip
  scrolls when it overflows, `Ctrl+Tab` and `Ctrl+1…9` to switch
- Right-click a tab: close, close others, close to the right, close all,
  duplicate, version history, copy path, open containing folder
- **Session restore**: every tab, including unsaved and never-saved notes, is
  still there after closing the window or restarting Windows
- **Recover a closed note.** Closing a tab with unsaved text moves
  it to *Recently closed*, and `Ctrl+Shift+T` brings it back
- **Single instance**: opening another file or a new Notepad adds a tab to
  the window you already have
- **Files changed by another program** are noticed when you come back to the window. A tab
  without unsaved edits takes the new text as one undo step; a tab with unsaved edits keeps them,
  says so, and puts what is on disk into its version history (*File → Reload from disk* loads it).
  For files open in sections, reload explicitly after an external change. A conflicting save leaves your edits open
- **Compare** (*File → Compare with*): the tab against its saved file or any other open tab, side
  by side, with the changed part of each line marked and `F7` / `Shift+F7` between changes

## Home and history

- **Home sidebar** (`Ctrl+E`): every open note with a preview line, recently
  closed notes and recent files, with search across titles *and contents*
- **Version history** (`Ctrl+Shift+H`): snapshots of ordinary notes on save,
  on close and every few minutes while you type. Browse them with line-level
  change counts, then restore (undoable) or open any version as a new tab.
  **Compare** any version with the one before it or with the text now, side by side

![Home in dark mode with open notes and recent files](images/home-dark.png)

## Code and data files

- **Syntax colouring** for JSON, JSON Lines, SQL, Markdown, HTML/XML, CSS, JavaScript/TypeScript,
  YAML, TOML, INI and other settings files, PowerShell, batch files, Python, logs, and C, C++, C#,
  Java, Kotlin, Go, Rust, Swift, Dart, Scala, PHP, Groovy, Objective-C, Zig, shaders, Protocol
  Buffers, GraphQL, Terraform, Solidity, R, Lua, Ruby, shell scripts, CMake, Perl, Makefiles,
  Dockerfiles and Haskell, picked from the file extension (override in *Format → Syntax*). The
  languages are rows in one table of read-only data: the editor colours visible lines on demand
- **First save** suggests an editable filename and file type from the selected or detected syntax. Java uses the public top-level type, then the first top-level type. For example, `package testing.core;` followed by `public class main {}` suggests `main.java`. Existing files keep their paths.
- **Language detection** for notes without a name and files whose name doesn't say (`.txt`, no
  extension): the text itself is read. A `#!` line, `<!DOCTYPE`, `<?php` or `@echo off` settle it at
  once; otherwise each line is held against a table of things only one language writes (`elif`,
  `fn`, `:=`, `$this->`, `fi` on a line of its own) and a language is named only when the evidence
  is strong, of more than one kind, and clear of the runner-up. Sentences are not evidence, so a
  letter that says "import" and "from" stays a letter, and MATLAB, LaTeX or a diff are known for
  what they are and left plain rather than taken for a neighbour. The status bar shows the answer;
  it holds steady while you type. It allocates nothing: a tab remembers five bytes (the answer and
  a check sum of the 4,096 characters it came from), and only a change to those characters makes
  it look again. A guessed language never rewrites a file as it opens (JSON apart)
- **Format document** (`Shift+Alt+F`): pretty-print JSON and JSON Lines in place (a blank line
  between records), lay out SQL, and re-indent HTML/XML, CSS and JavaScript, including the
  `<style>`, `<script>` and `style=""` code inside a page. **Minify / compact** turns JSON Lines back
  into one record per line. One undo step either way, and invalid JSON jumps to the exact error.
  Code is read back after formatting and left as it was if a single token or meaningful line break
  would change
- **Format document for code and settings files**, on request only (never as a file opens):
  - C, C++, C#, Java, Kotlin, Go, Rust, Swift, Dart, Scala, PHP, Groovy, Objective-C, Zig, shaders,
    Protocol Buffers, GraphQL, Terraform, Solidity, R and PowerShell: indentation from the brackets
    (in the file's own step, tabs for Go), a space after commas and round the operators that can
    only be read one way, `if (`, `) {`. Lines are never joined or split
  - Python: 4 spaces (or the file's tabs), lines inside brackets move with their statement, spacing
    after commas and round comparisons and assignments, two blank lines round top-level `def` and
    `class`
  - Lua, Ruby, shell scripts, CMake and batch files: indentation only
  - TOML and INI: `key = value`, a blank line before each table; YAML: two spaces a level, nothing
    else touched; Markdown: aligned tables, `# Title` spacing, blank lines round headings and code
    fences, one blank line at most
  - The result is read again before it replaces anything. If the tokens, the nesting or (for YAML,
    Markdown, TOML) what the file says would differ, the text is left alone and the menu row says
    where. Not formatted on purpose: Perl, Makefiles, Dockerfiles, Haskell, `.env`/`.reg`-style
    settings files (a space can be part of a value there) and pages that mix PHP with HTML
  - Formatting works in memory it gives back when it is done: the program is no bigger at rest
- **Formatted on open** (a setting, on by default): JSON, JSONL, SQL and HTML files are laid out
  once, as they load (one undo step brings back the original; the file on disk is untouched until
  you save). Stand-alone CSS and JavaScript keep their lines, so browser error line numbers match
- **HTML editing**: `>` closes the tag you just typed (void elements like `<br>` are left alone),
  `</` finishes the nearest open element, the tag at the caret and its partner are outlined, and
  renaming one renames the other as you type
- **Emmet** in HTML: type `div.card>ul>li*3`, `nav#top>a[href=/]{Home}` or `!` and press `Tab`
- **Split view** (`Ctrl+\`): a second editor beside the first, side by side or stacked, for the
  stylesheets, scripts and pages an HTML file links to (`Ctrl+click` or `F12` a link, or pick it
  from the strip over the panes) or any other tab (*Open beside*). Put the caret on a class, an id
  or a function and the file beside scrolls to it and outlines it, in either direction; `F12` opens
  whichever linked file has it. `F6` switches panes; drag the bar to resize. No memory while closed,
  and nothing measurable while open
- **Typing help** in code files: brackets and quotes close themselves (type over the closer, or
  Backspace removes the empty pair), selected text is wrapped instead of replaced, `Enter` keeps the
  indent and opens up a pair, and `Tab` / `Shift+Tab` indent with the file's own spaces (never a tab
  character in JSON). It works in every code language (Java, Python, Rust, Go, shell, PowerShell, YAML and the rest), each with its own rules: `Enter` after `:` indents in Python, Go indents with a tab, `'` is not paired in Rust. It reads a few tokens around the caret and keeps no buffers; plain text is
  untouched
- **Completion**: type `name.` and what `name` has is listed, with what each member takes and gives back: the methods of a Java `String`, a Python `list`, a Rust `Vec`, or the fields and methods of a class written in the same file. The type is read from the declaration (`String name`, `name: String`, `name = "..."`), and chains are followed (`s.trim().split(",")`). Arrows choose, `Tab` or `Enter` accepts, `Esc` closes, and `Ctrl+Space` lists the names of the file. Built-in types cover Java, C#, JavaScript/TypeScript, Python, Kotlin, Rust, Go, C++, Swift, Dart, Ruby and Lua. Nothing is indexed: the list is worked out from the text as it opens, and its memory is freed as it closes
- **Completion across the project**: when a class isn't declared in the file being edited, the list reads it from the file of the project that declares it (`Dog d` finds `Dog.java` in another folder), and adds what the class inherits (`extends Animal`, `: Animal`, `class Dog(Animal)`), also from other files. It is on with the same switch as package suggestions, Format > Automatic local package suggestions. Files are only read as text, never run: only for a saved file on a fixed local drive, only inside the project (the nearest folder above with `.git`, `pom.xml`, `package.json`, `Cargo.toml` or the like, at most six levels up, else just the file's own folder), never through links or junctions, never in hidden, dependency or build folders, with a 256 KiB per-file limit and a 150 ms search budget. Each lookup reads up to 1 MiB of project source and holds up to 384 KiB of input plus decoding space. What is read is given back to Windows as soon as the list is worked out
- **Automatic local package suggestions** appear as you start an import in a focused, saved source file. Try typing `import x from "` or `require('` in JavaScript or TypeScript, `import ` or `from ` in Python, `use ` in Rust, or `import "` in Go. Turn them off in **Format**. The list shows names from the nearest matching `package.json`, `requirements.txt`, `Cargo.toml` or `go.mod`. JavaScript, TypeScript, Python and Rust also suggest nearby files. These are hints based on common declaration formats. Installed packages and exact import paths can differ.
  - Each request checks up to six directories starting at the active file's folder, stopping at a Git boundary. It reads at most one 64 KiB manifest and considers up to 128 entries in the file's own folder. It skips UNC paths, non-fixed drives, reparse points and offline manifests.
  - Typing filters the open list in memory. Tab accepts a suggestion. Enter keeps its usual newline behavior until you select a row with the arrow keys. Backspace or Esc closes the list. Press `Ctrl+Space` to refresh it. No package manager, network lookup, background scan or persistent index is involved.
- **JSON commas**: a value started in front of another member or element gets its comma
  (`"new": [|],` before `"next": …`), and a key or element added after one without a comma gives it
  one. Typing `,` steps over a comma that was added for you, `Enter` keeps it on its line, and
  `Backspace` that empties the new value takes its commas away again
- **Selecting text** ? Double-click a word to select it. Triple-click a word, click a line number, or double-click empty space on a line to select the whole logical line, including its line ending. Drag to extend the selection by words or lines.
- **Inline problems** appear automatically in supported syntax modes. Pause over a blue import hint or red error for the reason. Moving across the same underline keeps the explanation visible. The status bar shows the count when space permits. Use `F7` to check the file, `F8` to jump to the next problem and `Shift+F8` to go back. Turn off **Format → Show problems while typing** to keep only manual checks. The active revision keeps up to 64 inline findings for files up to 262,144 UTF-16 units. Larger files use the manual checker.
- **Java diagnostics** include unfinished declarations, type clauses, malformed imports, mismatched delimiters, and selected assignment and version errors. Untitled Java tabs work too. After a 300 ms typing pause, a bundled Tree-sitter Java grammar checks the focused buffer for missing or unexpected syntax. Additional checks include duplicate declarations, invalid returns, and some unknown types, variables and methods.
  - The grammar pass reads UTF-16 directly, discards the tree after each pass and runs no project code. It skips buffers over 49,152 UTF-16 units or dense input with more than 8,192 punctuation characters. A time budget of 20 ms and a nesting limit keep the lighter checks available if the parser stops early.
  - A project-style import sharing the file's top-level package, such as `testing.Test` in `testing.core`, gets an accent-colored hint if the type cannot be verified in already-loaded Java tabs. The check looks at up to 32 tab headers, 16,384 UTF-16 units total. It never loads closed or suspended files. An external dependency can supply a class even when its source is absent.
  - Name checks are conservative around inheritance, wildcard imports and qualified names. This is local feedback. It does not validate a build, inspect JARs or resolve a project classpath.
- **Format → Language version for this file** sets a target such as Java `17` or Python `3.10`. Clear the field to remove it. The status bar shows the target, stored by file path and language in the editor's settings. Selected features are checked in Java, Python, JavaScript/TypeScript (ECMAScript year), C#, Go and Rust (edition). Other syntax modes display the target for reference.
- **Check syntax** (`F7`) selects a problem and shows the line, column and reason beside the menu button. Java checks include public type/file names, incomplete assignments and some literal type mismatches. Code profiles check tokens and, where applicable, delimiters. JSON and JSON Lines are parsed, HTML checks tags, and SQL, CSS and JavaScript check strings, comments and brackets. These local checks cannot resolve project types, imports or classpaths.
- **Check spelling** (`F7` in text and Markdown, `Shift+F7` anywhere, or the button at the right of
  the menu row): only when you ask. Misspelt and repeated words get a red underline, and `F7` again
  steps through them with suggestions (`Enter` takes the first; *Ignore all*, *Add to dictionary*);
  right-click a marked word for the same menu. `Esc` clears the marks. It uses Windows' own
  dictionaries for the languages you type in, several at once (words in a script without a
  dictionary are left alone), and checks only prose: the text and comments of HTML, comments and
  strings in code, never links, paths, identifiers or ALL-CAPS. The checker runs in a helper
  process that exists only while marks are showing: Notepad itself loads nothing and keeps 8 bytes
  per marked word
- **Preview** (`Ctrl+Shift+V`), beside the editor:
  - Markdown: headings, lists, task lists, quotes, code blocks, tables and clickable links,
    scrolling along with the editor
  - HTML: the page with its CSS and pictures, drawn by notepad-rs's own small engine (no browser
    is loaded): block and inline flow, floats, positioned boxes, lists, tables, flexbox and grid,
    style sheets from `<style>`, linked files and `@import`, custom properties, `calc()` and media
    queries. Links work (`#anchors` scroll, local pages open in a tab, web links open in your
    browser), and double-clicking anything selects its source in the editor
  - Scripts don't run in the pane, and web fonts, SVG, background pictures and anything fetched
    from the network aren't shown there (a gradient is drawn as a blend of its first and last
    colours). **Open preview in browser** (`Ctrl+Shift+B`) shows the page in
    your browser, scripts and all
  - Leaving the previewed tab closes its pane and stops its local browser preview server. Return to the tab and press `Ctrl+Shift+V` to preview it again.
  - Previews update when you save or press **Refresh preview** (`Ctrl+R`), never on their own while
    you type
- To limit memory use, colours are drawn only for the lines on screen, and both
  previews release their rendering data when closed. The HTML preview builds its page in a heap of its own
  that goes back to Windows whole, and its pictures are decoded in a short-lived helper process,
  only those in view and at the size they are shown

## Windows integration

- **Minimal title bar**: the tab strip is the title bar, with flat minimize, maximize and close
  buttons drawn in the theme's colours. Dragging, double-click to maximize, Snap Layouts and the
  resize borders are still Windows' own
- Light and dark themes following the system setting, with dark menus,
  scroll bars and dialogs
- Per-monitor DPI aware (PerMonitorV2), long paths, drag and drop
- **Imports your Windows 11 Notepad tabs**, including unsaved ones (File →
  *Import tabs from Windows Notepad*)
- **Updates on your terms**: *File → Check for Updates* tells you when a new version is out;
  nothing is checked in the background or installed without asking
- **Taskbar jump list**: right-click Notepad's taskbar button for the ten files opened last and
  *New window*. The list is written by a helper process a few seconds after it changes
- **Always on top** (*View → Always on top*), remembered
- **Installs itself**: `notepad-rs.exe --install`, for one user or for all, silently if asked,
  and it removes itself from *Settings → Apps* ([Installation](WINDOWS.md#installation))
- **Portable mode**: one marker file keeps everything beside the program
  ([Portable mode](WINDOWS.md#portable-mode))
- **Group Policy**: administrators can switch off the update check, version history, the jump
  list and printing ([For administrators](WINDOWS.md#for-administrators))
- Optional redirect so that `notepad`, `Win+R → notepad` and apps that launch
  `notepad.exe` open notepad-rs instead

## Screenshots

| Light theme with the find bar | Version history |
| :---: | :---: |
| <img src="images/editor-light.png" alt="Light theme with the inline find bar" width="420"> | <img src="images/version-history.png" alt="Version history viewer" width="420"> |

## Keyboard shortcuts

| Action | Shortcut | | Action | Shortcut |
| --- | --- | --- | --- | --- |
| New tab | `Ctrl+N` / `Ctrl+T` | | Find / Replace | `Ctrl+F` / `Ctrl+H` |
| New window | `Ctrl+Shift+N` | | Find next / previous | `F3` / `Shift+F3` |
| Open | `Ctrl+O` | | Go to line | `Ctrl+G` |
| Save / Save as | `Ctrl+S` / `Ctrl+Shift+S` | | Undo / Redo | `Ctrl+Z` / `Ctrl+Y` |
| Save all | `Ctrl+Alt+S` | | Delete word | `Ctrl+Backspace` / `Ctrl+Delete` |
| Close tab | `Ctrl+W` / `Ctrl+F4` | | Home sidebar | `Ctrl+E` |
| Reopen closed tab | `Ctrl+Shift+T` | | Version history | `Ctrl+Shift+H` |
| Next / previous tab | `Ctrl+Tab` / `Ctrl+Shift+Tab` | | Zoom in / out / reset | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` |
| Go to tab 1…8 / last | `Ctrl+1…8` / `Ctrl+9` | | Time / date | `F5` |
| Menus | `Alt`, `F10`, `Alt+F/E/O/V` | | Close find bar | `Esc` |
| Format document | `Shift+Alt+F` | | Preview (Markdown, HTML) | `Ctrl+Shift+V` |
| Open preview in browser | `Ctrl+Shift+B` | | Refresh preview | `Ctrl+R` |
| Check syntax | `F7` | | Indent / outdent (code files) | `Tab` / `Shift+Tab` |
| Check spelling / next mistake | `F7` (text), `Shift+F7` | | Clear spelling marks | `Esc` |
| Split view | `Ctrl+\` | | Other pane | `F6` |
| Go to definition / open link beside | `F12` / `Ctrl+click` | | Expand Emmet abbreviation (HTML) | `Tab` |
| Print | `Ctrl+P` | | Find in all tabs | `Ctrl+Shift+F` |
| Duplicate line | `Ctrl+D` | | Move line up / down | `Alt+↑` / `Alt+↓` |
| Join lines | `Ctrl+J` | | Delete line | `Ctrl+Shift+K` |
| UPPERCASE / lowercase | `Ctrl+Shift+U` / `Ctrl+U` | | Bookmark line / next / previous | `Ctrl+F2` / `F2` / `Shift+F2` |
| Next / previous change (compare) | `F7` / `Shift+F7` | | | |

## Where your data lives

The editor stores notes, history and settings locally. A browser preview can run scripts and fetch external resources.

**File → Check for Updates** requests a small manifest
(`https://cdn.phoenixxlabs.com/notepad-rs/latest.json`) with the app version in the user agent. If that file returns HTTP 404, the same manual check reads the official website feed once. It never
downloads or installs anything by itself.

| What | Location |
| --- | --- |
| Open tabs (session) | `%LOCALAPPDATA%\notepad-rs\session\t*.nrs` + `index.nri` |
| Recently closed notes | `%LOCALAPPDATA%\notepad-rs\session\c*.nrs` (newest 200) |
| Version history | `%LOCALAPPDATA%\notepad-rs\history\<note>\<time>-<reason>.txt` |
| Settings | `HKEY_CURRENT_USER\Software\notepad-rs` |
| Jump list (recent files on the taskbar button) | kept by Windows, written by notepad-rs |

In [portable mode](WINDOWS.md#portable-mode) all of it is in the `data` folder beside the program instead,
and there is no jump list.

History snapshots are plain UTF-8 text files, so you can read, back up or
delete them with any tool. Older versions are thinned automatically: all
versions from the last day, one per hour for a week, one per day for a year,
then one per week, up to 400 per note.

Session files hold the full text of unsaved notes. Treat the folder as you
would the notes themselves.
