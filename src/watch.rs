//! Files changed by another program while they are open here.
//!
//! Each file tab remembers the file's last write time and size from when it was read or saved. They
//! are compared again when the window becomes the active one and when a tab is shown: one attribute
//! query per tab on screen. Nothing runs in between: no watcher thread, no directory handle, no timer.
//!
//! Nothing is asked, and nothing is lost:
//! - A tab without unsaved edits takes the new text as one undo step (Ctrl+Z shows what was there).
//! - A tab with unsaved edits keeps them. What is on disk goes into Version history ("On disk"), the
//!   menu row says so, and File > Reload from disk loads it, also as one undo step.
//! - A file that is gone leaves its text in the tab, counted as unsaved so the session keeps it.
//! - Saving over a file that changed since it was read keeps what was there in Version history first.

use super::*;

/// Posted when the window is activated; the check runs from the message loop, never inside another
/// message (a reload replaces the text block, which nothing may be reading at that moment).
pub const WM_WATCH: u32 = WM_APP + 0x55;

pub const NOTE_CHANGED: u8 = 1;
pub const NOTE_GONE: u8 = 2;

/// Largest text (UTF-16 units) that is reloaded as an undo step. A bigger file is loaded afresh: its
/// undo history starts over, as when it was opened.
const UNDO_MAX: usize = 4 << 20;

/// Last write time and size of a file, or (0, 0) if there is none.
pub fn stamp(path: &[u16]) -> (u64, u64) {
    if path.is_empty() {
        return (0, 0);
    }
    let z = zt(path);
    let mut d: WIN32_FILE_ATTRIBUTE_DATA = unsafe { zeroed() };
    let ok = unsafe { GetFileAttributesExW(z.as_ptr(), GetFileExInfoStandard, &mut d as *mut _ as *mut c_void) } != 0;
    if !ok || d.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return (0, 0);
    }
    let time = ((d.ftLastWriteTime.dwHighDateTime as u64) << 32) | d.ftLastWriteTime.dwLowDateTime as u64;
    (time.max(1), ((d.nFileSizeHigh as u64) << 32) | d.nFileSizeLow as u64)
}

/// Tab `i` was just read from its file or written to it.
pub fn seen(i: usize) {
    if let Some(d) = app().docs.get_mut(i) {
        d.disk = stamp(&d.path);
        d.disk_note = 0;
    }
}

/// What the menu row says about the focused tab's file, if anything.
pub fn note() -> Option<&'static str> {
    let a = app();
    let d = a.docs.get(a.cur)?;
    if d.page.is_some() && d.disk_note != 0 {
        return Some(if d.disk_note == NOTE_GONE {
            "Original file missing. Keep this section open."
        } else if doc_modified(a.cur) {
            "File changed. Copy your edits before reloading."
        } else {
            "File changed on disk. Use File > Reload from disk."
        });
    }
    match d.disk_note {
        NOTE_CHANGED => Some("Changed on disk: your edits are kept (File > Reload from disk)"),
        NOTE_GONE => Some("No longer on disk: the text is kept here, Save writes it back"),
        _ => None,
    }
}

/// The window was activated: look at the tabs on screen.
pub fn on_activate() {
    let a = app();
    if a.docs.is_empty() {
        return;
    }
    let other = a.split.doc;
    check(a.cur);
    if split::is_open() && other < a.docs.len() {
        check(other);
    }
}

/// Compare tab `i`'s file with what was last seen of it, and act on a difference.
pub fn check(i: usize) {
    let a = app();
    let Some(d) = a.docs.get(i) else { return };
    if d.path.is_empty() || d.lazy {
        return;
    }
    let Some(h) = live_edit(i) else { return };
    let now = stamp(&d.path);
    if d.page.is_some() {
        let note = if now == d.disk {
            0
        } else if now == (0, 0) {
            NOTE_GONE
        } else {
            NOTE_CHANGED
        };
        if note != d.disk_note {
            a.docs[i].disk_note = note;
            invalidate_tabs();
        }
        return;
    }
    if now == d.disk {
        return;
    }
    if now == (0, 0) {
        gone(i, h);
        return;
    }
    split::as_pane(h, || changed(now));
}

/// The file is no longer there. The text here is the only copy now: it counts as unsaved.
fn gone(i: usize, h: HWND) {
    let a = app();
    let d = &mut a.docs[i];
    d.disk = (0, 0);
    d.disk_note = NOTE_GONE;
    d.hist.mark_dirty();
    d.modified = true;
    d.bump_revision();
    sm(h, EM_SETMODIFY, 1, 0);
    if i == a.cur {
        update_title();
    } else {
        invalidate_tabs();
    }
}

fn retitle() {
    if split::inner() {
        invalidate_tabs();
    } else {
        update_title();
    }
}

/// The file differs from what was last seen. Runs with its tab as the active editor.
fn changed(now: (u64, u64)) {
    let a = app();
    let path = cur_doc().path.clone();
    // still being written, or locked: it is looked at again the next time
    let Ok((enc, eol, h)) = read_file(&path) else { return };
    cur_doc().disk = now;
    if !is_modified() {
        take(enc, eol, h);
        cur_doc().disk_note = 0;
        report(true, "Reloaded: the file changed on disk".into());
        return;
    }
    let same = {
        let (new, cur) = (Text::of(h), Text::get(a.edit));
        new.s() == cur.s()
    };
    let d = cur_doc();
    if same && d.enc == enc && d.eol == eol {
        // the other program wrote exactly what is here: nothing is unsaved any more
        d.hist.mark_saved();
        d.modified = false;
        d.disk_note = 0;
        sm(a.edit, EM_SETMODIFY, 0, 0);
        session::touch(a.cur);
    } else {
        if !same {
            let t = Text::of(h);
            history::keep(a.cur, t.s(), history::Why::Disk);
        }
        cur_doc().disk_note = NOTE_CHANGED;
    }
    unsafe { LocalFree(h) };
    retitle();
}

/// The active editor takes the text in block `h` (which this consumes), keeping the caret and the
/// scroll position where they were as far as the new text allows.
fn take(enc: Enc, eol: Eol, h: HLOCAL) {
    let a = app();
    let e = a.edit;
    let sel = get_sel();
    let first = sm(e, EM_GETFIRSTVISIBLELINE, 0, 0);
    let old_len = unsafe { GetWindowTextLengthW(e) } as usize;
    let (new_len, emoji) = {
        let t = Text::of(h);
        (t.len, emoji::may_have(t.s()))
    };
    paint::held(|| {
        if old_len.max(new_len) <= UNDO_MAX {
            sys_edit(|| {
                sm(e, EM_SETSEL, 0, -1);
                let t = Text::of(h);
                replace_sel(t.s());
            });
            unsafe { LocalFree(h) };
        } else {
            set_buffer(h);
            let d = cur_doc();
            d.hist.reset(false);
            d.bump_revision();
            d.marks.clear();
            spell::forget(d.sid);
            webpane::forget(d.sid, false);
        }
        let d = cur_doc();
        d.enc = enc;
        d.eol = eol;
        d.detected_enc = d.detected_enc.map(|_| enc);
        d.detected_eol = d.detected_eol.map(|_| eol);
        d.emoji = emoji;
        sys_edit(auto_format);
        let d = cur_doc();
        d.hist.mark_saved();
        d.modified = false;
        sm(e, EM_SETMODIFY, 0, 0);
        let len = unsafe { GetWindowTextLengthW(e) } as usize;
        sm(e, EM_SETSEL, sel.0.min(len), sel.1.min(len) as isize);
        sm(e, EM_LINESCROLL, 0, first - sm(e, EM_GETFIRSTVISIBLELINE, 0, 0));
    });
    unsafe { InvalidateRect(e, null(), 1) };
    if split::inner() {
        invalidate_tabs();
    } else {
        update_title();
        update_pos();
        invalidate_status();
        refresh_previews();
    }
}

/// File > Reload from disk: the focused tab takes what is on disk. Unsaved edits go into Version
/// history first, and the reload is one undo step.
pub fn reload() {
    if cur_doc().page.is_some() {
        if is_modified() {
            report(false, "Copy your unsaved section or undo the changes before reloading.".into());
        } else {
            let path = cur_doc().path.clone();
            if let Err(e) = load_into_cur(&path) {
                report(false, e);
            }
        }
        return;
    }
    let a = app();
    let d = cur_doc();
    if d.path.is_empty() {
        return;
    }
    let path = d.path.clone();
    let now = stamp(&path);
    match read_file(&path) {
        Ok((enc, eol, h)) => {
            if is_modified() {
                history::snapshot(a.cur, history::Why::Reload, true);
            }
            take(enc, eol, h);
            let d = cur_doc();
            d.disk = now;
            d.disk_note = 0;
            report(true, "Reloaded from disk".into());
        }
        Err(e) => report(false, format!("Couldn't reload: {e}")),
    }
    focus_edit();
}

/// About to save the focused tab over `path`: if the file there is not the one this tab last read or
/// wrote, what it holds is kept in Version history before it is replaced.
pub fn before_save(path: &[u16]) {
    let a = app();
    let d = cur_doc();
    if d.disk == (0, 0) || !eq_path(&d.path, path) || stamp(path) == d.disk {
        return;
    }
    if let Ok((_, _, h)) = read_file(path) {
        {
            let t = Text::of(h);
            history::keep(a.cur, t.s(), history::Why::Disk);
        }
        unsafe { LocalFree(h) };
    }
}
