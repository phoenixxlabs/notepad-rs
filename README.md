<p align="center">
  <a href="https://phoenixxlabs.com/notepad"><img src="docs/images/phoenixxlabs.png" width="76" height="76" alt="PhoenixxLabs"></a>
</p>

<h1 align="center">notepad-rs</h1>

<p align="center">
  A native Windows editor for notes and code, written in Rust.
</p>

<p align="center">
  <a href="#get-started">Get started</a> ·
  <a href="#licensing">Licensing</a> ·
  <a href="docs/GUIDE.md">User guide</a> ·
  <a href="CHANGELOG.md">What’s new</a>
</p>

I had 27 notes open in Windows Notepad and noticed it was using about 150 MB of RAM.
That seemed like an absurd amount of memory for a few notes.

That's why I built **notepad-rs**. I wanted to jot something down, close the window
and find it right where I left it the next morning. I also wanted to open a 1 GB log
without loading the whole file into memory.

<p align="center">
  <img src="docs/images/html-preview.png" alt="Editing bakery.html with the rendered menu and opening hours beside the source" width="960">
</p>

## Licensing

**Free for personal and other non-commercial use. Paid work requires a commercial licence.**

I run licensing on trust. There’s one download. The editor never asks for a key or checks whether you’ve paid.

| How you use it | What you need |
| --- | --- |
| Personal notes, study or a hobby project | Free under [PolyForm Noncommercial 1.0.0](LICENSE) |
| Use by a school, charity or another [qualifying organisation](COMMERCIAL-LICENSE.md#free-use) | Free under the same licence |
| Paid work, including freelance work on your own computer | [Commercial licence](https://phoenixxlabs.com/pricing) |
| A computer owned, leased or managed by a for-profit business | Commercial licence, even for occasional use |
| Evaluating it for your organisation | Up to **3 devices for 30 days** without buying a licence |
| Bundling it commercially with a product, image or service | [Separate written agreement](COMMERCIAL-LICENSE.md#redistribution) |

One licence covers notepad-rs and every other program I publish under these terms.
Device licences are a one-off purchase. Site licences renew yearly.

[Compare prices](https://phoenixxlabs.com/pricing) · [Read the licensing guide](COMMERCIAL-LICENSE.md) · [Commercial terms](https://phoenixxlabs.com/terms)

## Get started

The x64 build targets Windows 7 SP1, 8, 8.1, 10 and 11. The latest tests ran on
Windows 11. [Check the differences on older versions](docs/WINDOWS.md#windows-compatibility).

- **Install or update** — Download `notepad-rs-setup.exe` from [Releases](https://github.com/phoenixxlabs/notepad-rs/releases) and choose **Install** or **Update or repair**.
  Replacing Windows Notepad is a separate choice.
- **Run it from a folder** — Launch `notepad-rs.exe`. For a [portable copy](docs/WINDOWS.md#portable-mode),
  create an empty `notepad-rs.portable` file beside it before the first launch.
- **Build it yourself** — On Windows with Rust and MSVC, run `cargo build --locked --release`.
  See [development setup](CONTRIBUTING.md#development-setup) or [build the installer](docs/RELEASE.md).

[Project page](https://phoenixxlabs.com/notepad) · [GitHub releases](https://github.com/phoenixxlabs/notepad-rs/releases) · [Installation and deployment](docs/WINDOWS.md)

## A few things to try

**Pick up where you left off.** Close the main window with an untitled note open.
It comes back on the next launch. Closed the tab instead? Press `Ctrl+Shift+T`.
Use `Ctrl+Shift+H` to compare older versions. Recovery copies live on your computer.
Press `Ctrl+S` to write your changes to the file itself.

| Open notes in dark mode | Searching in light mode |
| --- | --- |
| [![Five open notes with a weekend checklist in the sidebar](docs/images/home-dark.png)](docs/images/home-dark.png) | [![The same checklist in light mode with four search matches](docs/images/editor-light.png)](docs/images/editor-light.png) |

<details>
<summary>See version history for the same note</summary>

[![Version history with the current note, its last closed copy and its first version](docs/images/version-history.png)](docs/images/version-history.png)

</details>

**Find a line in a large log.** Files from 1 MiB open in sections of about 256 KiB.
Use `F3` and `Shift+F3` to search across a saved file. [Large-file editing](docs/GUIDE.md#editing-large-files)
explains which patterns work across sections and when Replace All writes directly to disk.

**Work on code.** Start an import in a saved source file to see local suggestions.
Press `F7` to check syntax or hover over an underline for an explanation.
Pick **Format → Language version for this file** to set a target.
[Language support](docs/GUIDE.md#code-and-data-files) varies by file type.

**Check a page as you edit.** Press `Ctrl+Shift+V` in HTML or Markdown to open a preview.
Save or press `Ctrl+R` to refresh it. Switching tabs closes the preview.

## What stays on your computer

Session files can contain the full text of unsaved notes. Treat [the data folder](docs/GUIDE.md#where-your-data-lives)
like the notes themselves. Package suggestions use local files. Update checks run only
when you choose **File → Check for Updates**. You decide whether to open the download.

## Project notes

- [Keyboard shortcuts](docs/GUIDE.md#keyboard-shortcuts) · [Version history](docs/GUIDE.md#home-and-history) · [Group Policy](docs/WINDOWS.md#for-administrators)
- [Architecture](docs/ARCHITECTURE.md) · [File formats](docs/FILE-FORMATS.md) · [Measuring memory](docs/RELEASE.md#memory-footprint)
- [Contributing](CONTRIBUTING.md) · [Report a security issue privately](SECURITY.md) · [@phoenixxlab on X](https://x.com/phoenixxlab)

Copyright © 2026 Phoenixx. This project is source-available under [PolyForm Noncommercial](LICENSE)
and a separate [commercial licence](COMMERCIAL-LICENSE.md). [Third-party notices](docs/THIRD-PARTY.md) apply to the bundled components.
