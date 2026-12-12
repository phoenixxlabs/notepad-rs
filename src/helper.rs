//! Out-of-process helpers: the parts of Windows that cost a lot of memory and never give it back.
//!
//! The Open/Save dialog pulls the whole Explorer shell into a process (explorerframe, DUI70,
//! Windows.Storage, shell extensions: ~40 MB that stays after the dialog closes), and so does
//! ShellExecute. The HTML preview needs a real browser engine. All of these run in a short-lived copy
//! of notepad-rs started as `notepad-rs.exe --helper <job> ...`, so Notepad itself stays at a few MB:
//!
//! - `pick-open|pick-save <owner hwnd> <initial path>`: shows the dialog owned by our window and
//!   writes the chosen path (UTF-8) to stdout.
//! - `open-url <url>`: hands a web or mail link to the default app.
//! - `spell <owner hwnd>`: Windows' spell checker, asked over WM_COPYDATA (spell.rs).
//! - `print <owner hwnd> ...`: the print dialog and the printing itself, with the text on stdin (print.rs).
//! - `jumplist <file>...`: the taskbar's list of recent files, which the shell keeps (jumplist.rs).
//! - `where`: says where this Notepad keeps its data and settings, and what is switched off (place.rs).
//! - `web <host hwnd> <url> <data dir>`: a WebView2 (Edge) view as a child of our preview pane. It
//!   exits when the pane is destroyed, taking the browser processes with it.

use super::*;
use std::os::windows::io::AsRawHandle;
use std::process::{Command, Stdio};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn self_exe() -> Option<std::path::PathBuf> {
    std::env::current_exe().ok()
}

/// Run a helper job if this process was started as one. Returns true if it was (then exit).
pub fn run() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("--helper") {
        return false;
    }
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    match arg(2).as_str() {
        "pick-open" | "pick-save" => {
            let owner = arg(3).parse::<isize>().unwrap_or(0) as HWND;
            if let Some(p) = dialog(arg(2) == "pick-save", owner, &arg(4)) {
                use std::io::Write;
                let _ = std::io::stdout().write_all(String::from_utf16_lossy(&p).as_bytes());
            }
        }
        "open-url" => shell_open(&arg(3)),
        "print" => print::helper(&args),
        "jumplist" => jumplist::helper(&args),
        "where" => place::helper(),
        "check-update" => update::helper(),
        "update-manifest" => update::manifest(),
        "parser-notices" => {
            use std::io::Write;
            let _ = std::io::stdout().write_all(
                concat!(
                    include_str!("../docs/tree-sitter-LICENSE.txt"),
                    "\n",
                    include_str!("../docs/tree-sitter-language-LICENSE.txt"),
                    "\n",
                    include_str!("../docs/tree-sitter-java-LICENSE.txt")
                )
                .as_bytes(),
            );
        }
        "format" => reformat::helper(&args),
        "detect" => detect::helper(&args),
        "print-file" => print::helper_file(&args),
        "spell" => spell::engine::serve(arg(3).parse::<isize>().unwrap_or(0) as HWND),
        "spell-dump" => spell::engine::dump(&arg(3)),
        "img" => webimg::serve(arg(3).parse::<isize>().unwrap_or(0) as HWND),
        "img-dump" => webimg::dump(&arg(3)),
        "web-dump" => webpane::dump(&arg(3), arg(4).parse().unwrap_or(800)),
        _ => {}
    }
    true
}

/// Show the Open or Save dialog in a helper process, modal to our window. None if cancelled.
pub fn pick(save: bool, initial: &[u16]) -> Option<Vec<u16>> {
    let a = app();
    let exe = self_exe()?;
    let init = String::from_utf16_lossy(initial);
    let child = Command::new(exe)
        .args(["--helper", if save { "pick-save" } else { "pick-open" }, &(a.hwnd as isize).to_string(), &init])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    unsafe {
        AllowSetForegroundWindow(child.id());
        EnableWindow(a.hwnd, 0);
    }
    // Wait on a thread so this one keeps painting.
    let waiter = std::thread::spawn(move || child.wait_with_output().ok().map(|o| o.stdout));
    let h = waiter.as_raw_handle() as HANDLE;
    unsafe {
        loop {
            if MsgWaitForMultipleObjects(1, &h, 0, INFINITE, QS_ALLINPUT) == WAIT_OBJECT_0 {
                break;
            }
            let mut msg: MSG = zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    PostQuitMessage(msg.wParam as i32);
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        EnableWindow(a.hwnd, 1);
        SetForegroundWindow(a.hwnd);
    }
    let out = waiter.join().ok().flatten()?;
    let s = String::from_utf8(out).ok()?;
    (!s.is_empty()).then(|| s.encode_utf16().collect())
}

/// Open a link in the default app, from a helper process.
pub fn open(url: &str) {
    if let Some(exe) = self_exe() {
        let _ =
            Command::new(exe).args(["--helper", "open-url", url]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }
}

/// Start the picture decoder (webimg.rs) for window `owner`. Gives its process id.
pub fn img(owner: HWND) -> Option<u32> {
    use std::os::windows::process::CommandExt;
    Command::new(self_exe()?)
        .args(["--helper", "img", &(owner as isize).to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()
        .map(|c| c.id())
}
/// Start the spell checker (spell.rs) for window `owner`. Gives its process id.
pub fn spell(owner: HWND) -> Option<u32> {
    use std::os::windows::process::CommandExt;
    Command::new(self_exe()?)
        .args(["--helper", "spell", &(owner as isize).to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()
        .map(|c| c.id())
}

fn url_ok(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:"))
        && !url.chars().any(|c| c.is_control() || c == '"')
}

fn shell_open(url: &str) {
    if !url_ok(url) {
        return;
    }
    if let Some(f) = sys_proc("shell32.dll", b"ShellExecuteW\0") {
        type ShellExecute = unsafe extern "system" fn(HWND, PCWSTR, PCWSTR, PCWSTR, PCWSTR, i32) -> isize;
        let f: ShellExecute = unsafe { transmute(f) };
        unsafe { f(null_mut(), w("open").as_ptr(), w(url).as_ptr(), null(), null(), SW_SHOWNORMAL) };
    }
}

type FnOfn = unsafe extern "system" fn(*mut OPENFILENAMEW) -> BOOL;

fn dialog(save: bool, owner: HWND, initial: &str) -> Option<Vec<u16>> {
    let name = if save { &b"GetSaveFileNameW\0"[..] } else { &b"GetOpenFileNameW\0"[..] };
    let f: FnOfn = unsafe { transmute(sys_proc("comdlg32.dll", name)?) };
    let mut buf = vec![0u16; 4096];
    let init: Vec<u16> = initial.encode_utf16().collect();
    let n = init.len().min(buf.len() - 1);
    buf[..n].copy_from_slice(&init[..n]);
    let (filter, ext) = save_name::filters(save, initial);
    let r = unsafe {
        let mut o: OPENFILENAMEW = zeroed();
        o.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        o.hwndOwner = if IsWindow(owner) != 0 { owner } else { null_mut() };
        o.lpstrFilter = filter.as_ptr();
        o.nFilterIndex = 1;
        o.lpstrFile = buf.as_mut_ptr();
        o.nMaxFile = buf.len() as u32;
        o.lpstrDefExt = if ext.is_empty() { null() } else { ext.as_ptr() };
        o.Flags = OFN_EXPLORER
            | OFN_PATHMUSTEXIST
            | OFN_HIDEREADONLY
            | OFN_ENABLESIZING
            | if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST };
        if place::get().portable {
            // a portable Notepad leaves no list of what was opened with it on the computer
            o.Flags |= OFN_DONTADDTORECENT;
        }
        f(&mut o)
    };
    if r == 0 {
        return None;
    }
    let n = unsafe { wlen(buf.as_ptr()) };
    buf.truncate(n);
    Some(buf)
}
