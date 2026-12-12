# Windows setup and deployment

[Overview](../README.md) / [Installation](#installation) / [Portable mode](#portable-mode) / [System Notepad](#using-it-as-the-system-notepad) / [Administration](#for-administrators)

See the [licensing guide](../COMMERCIAL-LICENSE.md) before deploying to an organisation.

## Windows compatibility

The x64 setup targets Windows 7 SP1, 8, 8.1, 10 and 11. The editor uses
system DPI on 7 and 8, monitor DPI on 8.1 and early 10, and per-window DPI
where available from 10 version 1607. Windows 7 keeps native text rendering
and has no system spell checker. Colour fonts require Windows 8.1 or later
and a suitable font. Manual updates need TLS 1.2 and current trusted roots.
Older editions use Control Panel to choose a default text editor.
These targets need testing on their respective operating systems.

## Installation

The editor is a single native executable. The separate x64 setup window uses
.NET Framework 4 or later. On systems without it, extract the portable ZIP
and run `notepad-rs.exe --setup` for the built-in Windows dialog.

**With the setup window.** Run `notepad-rs-setup.exe` and choose **Install** or
**Update or repair**. Setup adds a Start menu shortcut for this account.
Select **Open notepad-rs when I finish** to launch the editor with **Finish**.
On the completion screen, **Choose file types** opens the Windows defaults
page. **Windows Notepad** asks before replacing or restoring Windows Notepad.
**Finish** leaves both settings alone and never opens a second setup window.

**In the native dialog** (`notepad-rs.exe --setup`)

- **Install** adds the editor to your Start menu without administrator access.
- **Replace Windows Notepad** makes `Win+R → notepad` and every program that starts `notepad.exe`
  open notepad-rs (Windows asks for an administrator for this one). The same button then reads
  **Put Windows Notepad back**.
- **Text files...** opens Windows' *Default apps* page for notepad-rs, where you choose it for
  `.txt` files. Windows lets no program make itself the default, so this one step is yours.
- **Uninstall** removes notepad-rs and puts Windows Notepad back first.

Setup builds are unsigned. If Windows displays a warning, check the source
of your download and compare the archive hash with the published checksum.

**From the command line.** Build it (see [Building from source](../CONTRIBUTING.md#development-setup)) or
download `notepad-rs.exe`, then:

```powershell
# for you (no administrator needed)
.\notepad-rs.exe --install

# for everybody on the computer (Windows asks for an administrator)
.\notepad-rs.exe --install --all-users
```

| | For one user | With `--all-users` |
| --- | --- | --- |
| Program | `%LOCALAPPDATA%\Programs\notepad-rs` | `%ProgramFiles%\notepad-rs` |
| Start menu shortcut, "Open with" for text files, `notepad-rs` in `Win+R` | yours | everybody's |
| Entry in *Settings → Apps* (which removes it again) | yes | yes |

Installing over a Notepad that is running works: the running one is moved aside and goes on, and
the next one started is the new one. `notepad-rs.exe --uninstall` (or *Settings → Apps*) takes it
all away again: it puts Windows Notepad back first if it was replaced, closes any notepad-rs that
is open (nothing is lost; the notes stay in the session), and leaves your notes and settings where
they are.

You can also just run the executable from wherever you like without installing it.

To bring over the tabs you have open in Windows 11 Notepad, choose
**File → Import tabs from Windows Notepad**. Your Windows Notepad data is only
read, never modified, and importing twice does not create duplicates.

## Portable mode

Put an empty file called `notepad-rs.portable` beside `notepad-rs.exe` (on a USB stick, say). From
then on that copy keeps everything in a `data` folder beside itself: the session, the version
history, and its settings as a file (`data\settings.dat`). It writes nothing to the registry or
to your profile, leaves the taskbar's jump list and Windows' list of recent files alone, and is
separate from an installed notepad-rs: each has its own window, tabs and settings.

## Using it as the system Notepad

The setup window's **Replace Windows Notepad** button, or `--system-notepad` on the command line,
makes notepad-rs the Notepad that Windows starts. The redirect is one registry value that belongs
to the machine, so Windows asks for an administrator for that value alone; everything else is done
as you.

```powershell
.\notepad-rs.exe --install --system-notepad

# undo everything: uninstalling takes the redirect back
notepad-rs.exe --uninstall
```

Uninstalling always puts Windows Notepad back before it removes anything, and removes nothing if
that fails, so the redirect can never be left pointing at a program that is gone. If you delete
the program folder by hand instead, run `scripts\replace-notepad.ps1 -Undo` to take the redirect
away.

[`scripts/replace-notepad.ps1`](../scripts/replace-notepad.ps1) does the same for a copy that is
already in `%LOCALAPPDATA%\Programs\notepad-rs` (and `-Undo` reverses it).

What it does:

| Change | Effect | Scope |
| --- | --- | --- |
| Image File Execution Options redirect for `notepad.exe` | Programs and scripts that start `notepad.exe` get notepad-rs | machine (admin) |
| `App Paths\notepad.exe` pointed at notepad-rs, original saved | `Win+R → notepad` opens notepad-rs | current user |
| "Open with" registration for `.txt`, `.log`, `.ini`, `.md` | notepad-rs appears in *Open with* | current user |

Windows does not let programs set the default app for a file type. To open
`.txt` files with a double-click, press **Text files...** in the setup window
(it opens Windows' *Default apps* page for notepad-rs), or right-click any
`.txt` file, choose **Open with → Choose another app → Notepad (Rust)** and
tick *Always*.

> [!NOTE]
> The installed executable must **not** be named `notepad.exe`, or the
> redirect would point at itself. The script expects
> `%LOCALAPPDATA%\Programs\notepad-rs\notepad-rs.exe`.

## For administrators

**Silent deployment.** The executable is the installer, so a deployment tool needs nothing else:

```bat
start /wait notepad-rs.exe --install --all-users --quiet
start /wait notepad-rs.exe --install --all-users --system-notepad --quiet
start /wait "" "%ProgramFiles%\notepad-rs\notepad-rs.exe" --uninstall --all-users --quiet
```

`--quiet` shows nothing and never asks for elevation: run it as an administrator or as SYSTEM.
What was done is written to stdout and to `%TEMP%\notepad-rs-install.log`.

| Exit code | Meaning |
| --- | --- |
| 0 | Done |
| 1 | Failed (the log says why) |
| 2 | The command line is wrong |
| 5 | An administrator is needed |

To detect it, look for `HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\notepad-rs`
(`DisplayVersion` holds the version). There is no MSI package.

**Policies.** `DWORD` values under `Software\Policies\PhoenixxLabs\notepad-rs`, in
`HKEY_LOCAL_MACHINE` or `HKEY_CURRENT_USER` (the machine's value wins), read when Notepad starts:

| Value | Set to 1 |
| --- | --- |
| `DisableUpdateCheck` | *File → Check for Updates* is switched off, so notepad-rs makes no network connection at all |
| `DisableVersionHistory` | No versions are written and the history window doesn't open. This includes the copy kept when another program changes a file that has unsaved edits |
| `DisableJumpList` | Recent files aren't put in the taskbar's jump list |
| `DisablePrinting` | *Print* and *Page setup* are switched off |

A switched-off command is greyed in its menu, and its shortcut says "Switched off by your
administrator". [`docs/policy`](policy/) has the `.admx` and `.adml` templates for the Group
Policy editor: copy them to `PolicyDefinitions` and `PolicyDefinitions\en-US`. Policies apply to
portable copies too.
