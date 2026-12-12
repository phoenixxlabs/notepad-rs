# Contributing to notepad-rs

Thanks for taking the time to help. This document explains how to propose
changes and the few rules that keep notepad-rs small and fast.

## Ground rules

1. **No resident cost for unused features.** A feature the user hasn't
   touched should cost no memory at all. Load DLLs on first use
   (`sys_proc`), allocate lazily, free what you don't need.
2. **Text lives in one place.** Document text belongs to the native EDIT
   control's `LocalAlloc` block, or to the inactive tab's block. Don't keep a
   second `String` or `Vec` copy of a document alive.
3. **Never lose user text.** No code path may discard unsaved text without
   it landing in the session, *Recently closed* or version history.
4. **Recovery first.** Keep a tab open if writing its recovery copy fails.
   See [tabs and sessions](docs/GUIDE.md#tabs-and-sessions).
5. **Native look.** Follow Windows 11 conventions, work in light and dark
   mode, and scale with DPI. Use `scale()` for every pixel constant.

## Development setup

Use Windows 10 or 11, Rust 1.88 or newer, the MSVC C++ build tools and
the Windows SDK. Tree-sitter needs the C compiler. The build script
generates the icon and manifest resources.

```powershell
git clone https://github.com/phoenixxlabs/rust-notepad.git
cd rust-notepad
rustup toolchain install stable --target x86_64-pc-windows-msvc
cargo build --locked --release
cargo test --locked --release
```

To try the editor without touching your installed profile, create a portable
copy in a new test folder.

```powershell
$folder = New-Item -ItemType Directory -Path (Join-Path target ([guid]::NewGuid().ToString()))
Copy-Item .\target\release\notepad-rs.exe $folder.FullName
New-Item -ItemType File -Path (Join-Path $folder.FullName 'notepad-rs.portable')
& (Join-Path $folder.FullName 'notepad-rs.exe')
```

See the [release guide](docs/RELEASE.md) for the installer, diagnostics,
memory checks and manual update feed. The [source map](docs/ARCHITECTURE.md#source-map)
lists the editor modules.

## Before opening a pull request

- `cargo fmt --check`
- `cargo clippy --locked --release --all-targets -- -D warnings`
- `cargo test --locked --release`
- Try the change by hand in **both** light and dark themes.
- If you touched anything memory-related, include before/after private
  memory numbers (Task Manager → Details → *Commit size*, or
  `Get-Process notepad-rs | Select PrivateMemorySize64`).
- Update `CHANGELOG.md` under *Unreleased*.

## Commit style

Short imperative subject (≤ 72 characters), blank line, then the why. One
logical change per commit.

## AI-assisted contributions

I used AI tools to help write, test and document this editor.

You may use AI tools. You are responsible for every line you submit: read
it, build it, test it. Mention significant AI assistance in the pull request
description so reviewers know where to look harder.

## Licensing of contributions

notepad-rs is dual-licensed: free under PolyForm Noncommercial 1.0.0 and
paid under a commercial licence (see [COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md)).
To keep that possible, by submitting a contribution you confirm that:

1. you wrote it, or have the right to submit it;
2. you grant the maintainer a perpetual, worldwide, non-exclusive,
   royalty-free, irrevocable licence to use, modify, sublicense and
   distribute your contribution under the project's licences, including
   commercial licences;
3. you keep the copyright in your contribution.

Add a `Signed-off-by:` line to your commits (`git commit -s`) to confirm this.

## Reporting bugs

Use the issue templates. For crashes, run with `NOTEPAD_RS_DEBUG=1` and
attach `%LOCALAPPDATA%\notepad-rs\crash.log`. **Never attach session or
history files**: they contain the text of your notes.
