# Building a Windows release

[Overview](../README.md) / [Development setup](../CONTRIBUTING.md#development-setup) / [Windows compatibility](WINDOWS.md#windows-compatibility)

Use a Windows 10 or 11 build host with the MSVC C++ build tools and Windows SDK.
The installer uses the x64 Windows 7 target. A normal stable build targets newer Windows.

```powershell
rustup toolchain install nightly --profile minimal --component rust-src
.\scripts\make-setup.ps1
```

The script builds the editor, then copies it to `dist\notepad-rs-setup.exe`.
A filename containing `setup` opens the installation dialog. Use
`-NoBuild` only when the release binary already matches the current source.

## Packaging and checks

Run `.\scripts\package-release.ps1` after setup to create the versioned x64
ZIP and its SHA-256 checksum in `dist`. The script includes the tracked guides,
images, policies, licence text and notices. A release tag must match the
version in the manifest. See [third-party notices](THIRD-PARTY.md) when
updating dependencies.

## Development settings

| Variable | Effect |
| --- | --- |
| `NOTEPAD_RS_PROFILE=name` | Use a separate settings key, `Software\notepad-rs-name` |
| `LOCALAPPDATA=<folder>` | Keep session and history in a scratch folder |
| `NOTEPAD_RS_DEBUG=1` | Write a backtrace to `crash.log` on fatal exceptions |
| `NP_TABSTATE_DIR=<folder>` | Run the importer test against real Windows Notepad tab files |

Use a separate [portable test copy](../CONTRIBUTING.md#development-setup).
The `/new` option alone opens another window in the current profile.

## Memory footprint

Use `scripts/measure-memory.ps1` after building setup to measure a separate
portable profile with synthetic notes. It opens the window off screen, measures
a blank tab, types a Java example, adds 15 small notes, opens Find and Home,
then closes normally and reopens the session.

The blank-editor target is about **2 MiB of private commit**. Windows counts
shared libraries in the total working set. The working set also changes when
Windows trims pages or the editor redraws, so the script reports private
commit, total resident memory and private resident memory separately.
Larger buffers, undo history, previews and colour emoji can exceed the target.
The editor loads ShellExecute on demand. It asks Windows to release cold
pages after loading settings. A second startup pass runs after initial focus
for small restored sessions, or before loading a file or activating a larger
buffer for other launches. Windows may fault those pages back in later.
Recently closed previews read up to 2,048 UTF-16 units and skip the remaining
text to read the session metadata. Opening the tab reads its full text. For comparisons, measure peak working set and private
commit across the same open, edit and save sequence on both builds.
Small text buffers start with as little as 128 bytes of growth space. Large
buffers keep up to 64 KiB so the first edits can avoid copying the file.

## Publishing a manual update

Use a new version in `Cargo.toml` and `Cargo.lock` for every release. Merge the
change through a pull request and wait for CI on `main`. From a clean Windows
checkout with Git, Cargo and GitHub CLI signed in, run the readiness check,
then publish explicitly.

```powershell
git switch main
git pull --ff-only
.\scripts\publish-release.ps1
.\scripts\publish-release.ps1 -Publish
```

The command tags the exact tested commit. GitHub Actions builds the x64
installer, matching JSON, portable ZIP and ZIP checksum. A version containing
a hyphen becomes a GitHub prerelease. The manual update feed offers that
version to **everyone** who checks for updates, including users on stable builds.

The command downloads the installer and JSON and checks both against GitHub's
SHA-256 digests. It invokes a private deployment script on the maintainer's
machine at `%LOCALAPPDATA%\notepad-rs\release\publish-cdn.ps1`, or the path
passed to `-Publisher`. The script receives `-Directory`, `-Version` and
`-Sha256`. Keep deployment configuration outside this repository. The publisher
must verify the versioned download first, update the two manifests last,
roll back on verification failure, and throw on error. The release command
checks both public feeds and downloads the installer again before reporting success.

If deployment fails after publication, rerun the command on the same commit.
It reuses the existing release. Never move a published tag or replace its
installer. For local packaging without uploading, use the build instructions above.

The installer generates the matching manifest, for example

```json
{"version":"0.3.1-beta.7","url":"https://cdn.phoenixxlabs.com/notepad-rs/0.3.1-beta.7/notepad-rs-setup.exe","notes":""}
```

Only **File â†’ Check for Updates** starts the networking helper. It expects
HTTP 200 directly, without redirects, and at most 64 KiB. Only an HTTP 404
from the CDN triggers a single fallback to `https://phoenixxlabs.com/latest.json`.
A newer semantic version prompts before opening the download in the browser.
Download URLs must be under `https://cdn.phoenixxlabs.com/notepad-rs/` and
contain plain path segments. The fallback also accepts the exact project
release page `https://github.com/phoenixxlabs/notepad-rs/releases/latest`.
Release notes are optional. The user runs setup manually.
