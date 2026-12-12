# Security policy

## Supported versions

Only the latest release receives fixes.

## Reporting a vulnerability

Please **do not** open a public issue for security problems. Use GitHub's
private vulnerability reporting instead (*Security → Report a vulnerability*
on the repository page).

Useful details include the version, Windows build, steps to reproduce and the
impact you expect, for example a crafted file that crashes the app or runs code.

You can expect an acknowledgement within a week.

## Scope notes

- Only **File → Check for Updates** starts an update check. If the CDN returns
  HTTP 404, the editor tries the official fallback once. Opening the download
  in your browser requires confirmation.
- The in-app HTML preview uses the editor's own renderer. It does not run
  scripts or fetch remote resources. The optional browser preview serves
  local files on loopback while open. Browsers can run scripts and load
  remote resources, so use browser preview only for trusted pages.
- Session and history files under `%LOCALAPPDATA%\notepad-rs` hold note text
  in plain form, protected only by your Windows account's file permissions.
  This is by design and matches Windows Notepad.
- `scripts/replace-notepad.ps1` writes an Image File Execution Options value
  under `HKLM`. Review the script before running it. It can be fully reverted
  with `-Undo`.
