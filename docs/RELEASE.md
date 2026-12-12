# Building a Windows release

[Overview](../README.md) / [Development setup](../CONTRIBUTING.md#development-setup) / [Windows compatibility](WINDOWS.md#windows-compatibility)

Use a Windows 10 or 11 build host with the MSVC C++ build tools and Windows SDK.
The installer uses the x64 Windows 7 target. A normal stable build targets newer Windows.

```powershell
rustup toolchain install nightly --profile minimal --component rust-src
.\scripts\make-setup.ps1
```

The script builds the native editor, then uses the Windows .NET Framework
C# compiler and WPF to package the editor, icon and licences into
`dist/notepad-rs-setup.exe`. The ZIP contains the standalone editor.
Use `-NoBuild` only when the release binary already matches the current source.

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

## Publishing a release

Bump the version in `Cargo.toml` and `Cargo.lock` in a pull request.
After the merge, GitHub automatically runs **Release** when CI passes on
`main`. The workflow skips versions that already have a tag. It also skips
outdated commits if another change has landed in the meantime.

There is no separate publish command. For changes that should stay in
development, leave the version unchanged. To retry a failed build before
a tag exists, rerun the failed Release job in GitHub Actions.

The workflow reads the version from the build, creates a matching GitHub
release and attaches the installer, update manifest, portable ZIP and ZIP
checksum. Versions with a suffix such as `-beta.7` are marked as prereleases.
An existing release version cannot be reused.

The update server checks for published GitHub releases every five minutes.
It verifies the release, version, manifest and installer before offering the
update. It checks the public download first, then both feeds. If verification
fails, the previous version stays available. The server never runs the installer.

**Publishing a beta offers it to everyone who checks for updates.**
To test a build privately, use the local packaging steps above.

## How the editor checks for updates

The editor checks for updates only when you choose **Check for Updates** in
the **File** menu. If a newer version is available, you can open the download
in your browser and run setup yourself.

The editor reads [the update feed](https://cdn.phoenixxlabs.com/notepad-rs/latest.json).
If that address returns HTTP 404, the editor tries [the backup feed](https://phoenixxlabs.com/latest.json) once.
Both feeds must return JSON directly, without redirects, in at most 64 KiB.

```json
{"version":"0.3.1-beta.8","url":"https://cdn.phoenixxlabs.com/notepad-rs/0.3.1-beta.8/notepad-rs-setup.exe","notes":""}
```

Release notes are optional. The installer URL must point to the project's
CDN directory. The backup feed can also link to the exact
[GitHub release page](https://github.com/phoenixxlabs/notepad-rs/releases/latest).
