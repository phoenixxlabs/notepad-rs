//! Version history: full snapshots of every note, kept on disk.
//!
//! %LOCALAPPDATA%\notepad-rs\history\<key>\<unix-ms>-<why>.txt (UTF-8, CRLF)
//!   key = n<tab id> for untitled notes (the id survives restarts, closing
//!   and reopening), f<path hash> for files (history follows the file).
//!
//! A snapshot is taken on every save, when a tab closes, on exit, and at most
//! every few minutes while a note is being edited. Identical content is never
//! stored twice, and old versions are thinned (all of the last day, hourly for
//! a week, daily for a year after that).

use super::*;
use std::fs;
use std::path::PathBuf;

const AUTO_GAP_MS: u64 = 5 * 60 * 1000;
const MAX_UNITS: usize = 8 << 20; // don't snapshot giant files
const MAX_VERSIONS: usize = 400;

#[derive(Clone, Copy, PartialEq)]
pub enum Why {
    Auto,
    Save,
    Close,
    Restore,
    /// What another program wrote to the file while the tab had unsaved edits (watch.rs).
    Disk,
    /// The tab's text just before File > Reload from disk replaced it.
    Reload,
}

impl Why {
    fn code(self) -> char {
        match self {
            Why::Auto => 'a',
            Why::Save => 's',
            Why::Close => 'c',
            Why::Restore => 'r',
            Why::Disk => 'd',
            Why::Reload => 'l',
        }
    }
}

pub struct Ver {
    pub file: PathBuf,
    pub ms: u64,
    pub why: char,
}

fn now_ms() -> u64 {
    session::now_ft() / 10_000 - 11_644_473_600_000
}

fn root() -> PathBuf {
    place::get().data.join("history")
}

fn key(d: &Doc) -> String {
    if d.path.is_empty() {
        format!("n{:016x}", d.sid)
    } else {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &c in &d.path {
            h ^= findbar::fold(c) as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        format!("f{:016x}", h)
    }
}

pub fn dir_of(d: &Doc) -> PathBuf {
    root().join(key(d))
}

pub fn list_dir(dir: &PathBuf) -> Vec<Ver> {
    let mut v: Vec<Ver> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    let stem = n.strip_suffix(".txt")?;
                    let (ms, why) = stem.split_once('-')?;
                    Some(Ver { file: e.path(), ms: ms.parse().ok()?, why: why.chars().next().unwrap_or('a') })
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|v| core::cmp::Reverse(v.ms)); // newest first
    v
}

pub fn list(i: usize) -> Vec<Ver> {
    list_dir(&dir_of(&app().docs[i]))
}

/// Read a version back as CRLF UTF-16 ready for the editor.
pub fn read(v: &Ver) -> Vec<u16> {
    fs::read(&v.file).map(|b| to_crlf(&String::from_utf8_lossy(&b).encode_utf16().collect::<Vec<_>>())).unwrap_or_default()
}

/// Snapshot tab `i`. `force` skips the minimum gap between automatic
/// snapshots (identical content is still never stored twice).
pub fn snapshot(i: usize, why: Why, force: bool) {
    let a = app();
    let Some(d) = a.docs.get(i) else { return };
    if d.page.is_some() || d.lazy || (!force && d.rev == d.hist_rev) || place::forbids(place::NO_HISTORY) {
        return;
    }
    let Some(t) = doc_text(i) else { return };
    if t.len == 0 || t.len > MAX_UNITS {
        // Nothing eligible to store until the text changes again.
        a.docs[i].hist_rev = d.rev;
        return;
    }
    let dir = dir_of(d);
    let vers = list_dir(&dir);
    if !force && let Some(v) = vers.first() {
        let delay = AUTO_GAP_MS.saturating_sub(now_ms().saturating_sub(v.ms));
        if delay > 0 {
            schedule_after(delay as u32);
            return;
        }
    }
    let bytes = String::from_utf16_lossy(t.s()).into_bytes();
    drop(t);
    let rev = d.rev;
    if !store(d, &dir, &vers, &bytes, why) {
        schedule_session();
        return;
    }
    a.docs[i].hist_rev = rev;
}

/// Write `bytes` as the newest version of `d`, unless the newest already holds exactly that. False if
/// it couldn't be written.
fn store(d: &Doc, dir: &PathBuf, vers: &[Ver], bytes: &[u8], why: Why) -> bool {
    if vers.first().is_some_and(|v| fs::read(&v.file).is_ok_and(|old| old == bytes)) {
        return true;
    }
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let now = now_ms();
    let ms = if vers.first().is_some_and(|v| v.ms >= now) { vers[0].ms + 1 } else { now };
    let f = dir.join(format!("{}-{}.txt", ms, why.code()));
    let tmp = f.with_extension("tmp");
    if fs::write(&tmp, bytes).is_err() || fs::rename(&tmp, &f).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if !d.path.is_empty() {
        let _ = fs::write(dir.join("path"), String::from_utf16_lossy(&d.path));
    }
    thin(dir);
    true
}

/// Keep a text that is not the tab's own as a version of tab `i`: what another program wrote to its
/// file. The tab's next snapshot still happens (its text differs from this).
pub fn keep(i: usize, text: &[u16], why: Why) {
    let Some(d) = app().docs.get(i) else { return };
    if text.is_empty() || text.len() > MAX_UNITS || place::forbids(place::NO_HISTORY) {
        return;
    }
    let dir = dir_of(d);
    let vers = list_dir(&dir);
    store(d, &dir, &vers, String::from_utf16_lossy(text).as_bytes(), why);
}

/// Automatic snapshots for every tab edited since its last one.
pub fn tick() {
    let started = std::time::Instant::now();
    let start = app().history_cursor;
    for i in start..app().docs.len() {
        if i > start && started.elapsed().as_millis() >= 8 {
            app().history_cursor = i;
            schedule_after(30);
            return;
        }
        snapshot(i, Why::Auto, false);
    }
    app().history_cursor = 0;
    if start != 0 {
        schedule_session();
    }
}

fn thin(dir: &PathBuf) {
    let vers = list_dir(dir);
    let now = now_ms();
    const H: u64 = 3_600_000;
    const D: u64 = 24 * H;
    let mut seen = std::collections::BTreeSet::new();
    for (k, v) in vers.iter().enumerate() {
        let age = now.saturating_sub(v.ms);
        let bucket = if age < D {
            None // keep everything from the last day
        } else if age < 7 * D {
            Some(v.ms / H)
        } else if age < 365 * D {
            Some(v.ms / D + (1 << 40))
        } else {
            Some(v.ms / (7 * D) + (2 << 40))
        };
        let drop = k >= MAX_VERSIONS || bucket.is_some_and(|b| !seen.insert(b)); // newest per bucket wins
        if drop {
            let _ = fs::remove_file(&v.file);
        }
    }
}

// ------------------------------------------------------------------ dialog

const H_LIST: u16 = 201;
const H_VIEW: u16 = 202;
const H_RESTORE: u16 = 203;
const H_OPEN: u16 = 204;
const H_COPY: u16 = 205;
const H_INFO: u16 = 206;
const H_CMP_NOW: u16 = 207;
const H_CMP_PREV: u16 = 208;
const LBS_NOTIFY: u32 = 0x1;
const LBS_OWNERDRAWFIXED: u32 = 0x10;
const LBS_HASSTRINGS: u32 = 0x40;
const LBS_NOINTEGRALHEIGHT: u32 = 0x100;

fn draw_row(dis: &windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT) {
    let a = app();
    let p = pal();
    let dc = dis.hDC;
    let rc = dis.rcItem;
    fill(dc, &rc, p.box_bg);
    let Some(st) = (unsafe { ST.as_ref() }) else { return };
    let Some(row) = st.rows.get(dis.itemID as usize) else { return };
    let sel = dis.itemState & 1 != 0;
    let inner = RECT { left: rc.left + scale(4), top: rc.top + scale(2), right: rc.right - scale(4), bottom: rc.bottom - scale(2) };
    if sel {
        round(dc, &inner, p.hover, p.hover, scale(8));
        let mid = (inner.top + inner.bottom) / 2;
        round(
            dc,
            &RECT { left: inner.left + scale(1), right: inner.left + scale(4), top: mid - scale(9), bottom: mid + scale(9) },
            p.accent,
            p.accent,
            scale(3),
        );
    }
    let pad = scale(12);
    let mid = (inner.top + inner.bottom) / 2;
    let l1 = RECT { left: inner.left + pad, right: inner.right - pad, top: inner.top, bottom: mid + scale(1) };
    let l2 = RECT { left: inner.left + pad, right: inner.right - pad, top: mid + scale(1), bottom: inner.bottom };
    text_out(dc, &row.when, &l1, p.text, a.ui_bold, DT_SINGLELINE | DT_BOTTOM | DT_END_ELLIPSIS);
    if !row.tag.is_empty() {
        let tw = text_width(dc, row.tag, a.ui_font) + scale(12);
        let th = a.ui_h + scale(2);
        let tr = RECT { left: l1.right - tw, right: l1.right, top: l1.bottom - th, bottom: l1.bottom };
        let current = row.tag == "Current";
        round(dc, &tr, if current { p.accent } else { p.border }, if current { p.accent } else { p.border }, th);
        text_out(dc, row.tag, &tr, if current { p.editor } else { p.text }, a.ui_font, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
    let green = if a.dark { 0x5FCB6C } else { 0x107C10 };
    match row.delta {
        Some((ad, rm)) => {
            let plus = format!("+{}", ad);
            let minus = format!("−{}", rm);
            let pw = text_width(dc, &plus, a.ui_font);
            text_out(dc, &plus, &l2, if ad > 0 { green } else { p.dim }, a.ui_font, DT_SINGLELINE | DT_TOP);
            let r2 = RECT { left: l2.left + pw + scale(8), ..l2 };
            let mw = text_width(dc, &minus, a.ui_font);
            text_out(dc, &minus, &r2, if rm > 0 { p.bad } else { p.dim }, a.ui_font, DT_SINGLELINE | DT_TOP);
            let r3 = RECT { left: r2.left + mw + scale(8), ..l2 };
            text_out(dc, "lines", &r3, p.dim, a.ui_font, DT_SINGLELINE | DT_TOP);
        }
        None => text_out(dc, "First version", &l2, p.dim, a.ui_font, DT_SINGLELINE | DT_TOP),
    }
}

struct Row {
    when: String,
    delta: Option<(usize, usize)>,
    tag: &'static str,
}

struct State {
    vers: Vec<Ver>,
    rows: Vec<Row>,
    pick: Option<Vec<u16>>,
    action: u16,
}
static mut ST: Option<State> = None;

fn local_time(ms: u64) -> (SYSTEMTIME, String) {
    use windows_sys::Win32::System::Time::*;
    unsafe {
        let ft100 = (ms + 11_644_473_600_000) * 10_000;
        let ft = FILETIME { dwLowDateTime: ft100 as u32, dwHighDateTime: (ft100 >> 32) as u32 };
        let mut utc: SYSTEMTIME = zeroed();
        let mut loc: SYSTEMTIME = zeroed();
        FileTimeToSystemTime(&ft, &mut utc);
        SystemTimeToTzSpecificLocalTime(null(), &utc, &mut loc);
        let mut tb = [0u16; 64];
        let n = GetTimeFormatEx(null(), TIME_NOSECONDS, &loc, null(), tb.as_mut_ptr(), 64);
        (loc, String::from_utf16_lossy(&tb[..(n.max(1) - 1) as usize]))
    }
}

fn day_label(st: &SYSTEMTIME) -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut now: SYSTEMTIME = zeroed();
        GetLocalTime(&mut now);
        let days = |s: &SYSTEMTIME| {
            // days since a fixed epoch (proleptic, good enough for labels)
            let (y, m, d) = (s.wYear as i64, s.wMonth as i64, s.wDay as i64);
            let (y, m) = if m <= 2 { (y - 1, m + 12) } else { (y, m) };
            365 * y + y / 4 - y / 100 + y / 400 + (153 * (m - 3) + 2) / 5 + d
        };
        match days(&now) - days(st) {
            0 => "Today".into(),
            1 => "Yesterday".into(),
            _ => {
                let mut db = [0u16; 64];
                let n = GetDateFormatEx(null(), DATE_SHORTDATE, st, null(), db.as_mut_ptr(), 64, null());
                String::from_utf16_lossy(&db[..(n.max(1) - 1) as usize])
            }
        }
    }
}

/// Lines added / removed going from `old` to `new` (LCS on the differing
/// middle; a multiset estimate when that would be too big).
pub fn line_delta(old: &[u16], new: &[u16]) -> (usize, usize) {
    let split = |t: &[u16]| -> Vec<Vec<u16>> { t.split(|&c| c == LF).map(|l| l.strip_suffix(&[CR]).unwrap_or(l).to_vec()).collect() };
    let (a, b) = (split(old), split(new));
    let mut s = 0;
    while s < a.len() && s < b.len() && a[s] == b[s] {
        s += 1;
    }
    let mut e = 0;
    while e < a.len() - s && e < b.len() - s && a[a.len() - 1 - e] == b[b.len() - 1 - e] {
        e += 1;
    }
    let (a, b) = (&a[s..a.len() - e], &b[s..b.len() - e]);
    if a.len() * b.len() > 4_000_000 {
        let mut m = std::collections::BTreeMap::<&[u16], i64>::new();
        for l in a {
            *m.entry(l).or_default() += 1;
        }
        let mut added = 0;
        for l in b {
            let c = m.entry(l).or_default();
            if *c > 0 { *c -= 1 } else { added += 1 }
        }
        let removed = m.values().filter(|&&c| c > 0).sum::<i64>() as usize;
        return (added, removed);
    }
    let mut prev = vec![0u32; b.len() + 1];
    let mut cur = vec![0u32; b.len() + 1];
    for x in a {
        for (j, y) in b.iter().enumerate() {
            cur[j + 1] = if x == y { prev[j] + 1 } else { prev[j + 1].max(cur[j]) };
        }
        core::mem::swap(&mut prev, &mut cur);
    }
    let lcs = prev[b.len()] as usize;
    (b.len() - lcs, a.len() - lcs)
}

fn why_label(c: char) -> &'static str {
    match c {
        's' => "Saved",
        'c' => "Closed",
        'r' => "Restored",
        'd' => "On disk",
        'l' => "Before reload",
        _ => "",
    }
}

/// Show the history of tab `i`.
pub fn show(i: usize) {
    let a = app();
    if i >= a.docs.len() {
        return;
    }
    if place::forbids(place::NO_HISTORY) {
        report(false, place::SWITCHED_OFF.into());
        return;
    }
    switch_to(i);
    snapshot(i, Why::Auto, true); // the current text is always the newest entry
    let vers = list(i);
    if vers.is_empty() {
        msgbox(a.hwnd, "This note has no history yet. Versions are kept automatically as you edit and save.", MB_ICONINFORMATION);
        return;
    }
    // labels with change sizes against the next-older version
    let texts: Vec<Vec<u16>> = vers.iter().map(read).collect();
    let rows = vers
        .iter()
        .enumerate()
        .map(|(k, v)| {
            let (st, time) = local_time(v.ms);
            Row {
                when: format!("{}, {}", day_label(&st), time),
                delta: texts.get(k + 1).map(|older| line_delta(older, &texts[k])),
                tag: if k == 0 { "Current" } else { why_label(v.why) },
            }
        })
        .collect();
    drop(texts);
    unsafe {
        ST = Some(State { vers, rows, pick: None, action: 0 });
    }
    let title = format!("Version history — {}", doc_title(i));
    dlg::Tmpl::new(&title, 470, 298)
        .item(
            dlg::C_LISTBOX,
            H_LIST,
            "",
            [7, 7, 170, 248],
            WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS,
            0,
        )
        .item(
            dlg::C_EDIT,
            H_VIEW,
            "",
            [183, 7, 280, 248],
            WS_TABSTOP | WS_VSCROLL | WS_HSCROLL | ES_MULTILINE | ES_AUTOVSCROLL | ES_AUTOHSCROLL | 0x800,
            0,
        )
        .item(dlg::C_STATIC, H_INFO, "", [7, 262, 170, 12], 0, 0)
        .item(dlg::C_BUTTON, H_CMP_NOW, "Co&mpare with the text now...", [183, 260, 138, 14], WS_TABSTOP, 0)
        .item(dlg::C_BUTTON, H_CMP_PREV, "Compare with the version &before...", [325, 260, 138, 14], WS_TABSTOP, 0)
        .item(dlg::C_BUTTON, H_RESTORE, "&Restore this version", [183, 278, 90, 14], WS_TABSTOP, 0)
        .item(dlg::C_BUTTON, H_OPEN, "&Open as new tab", [277, 278, 72, 14], WS_TABSTOP, 0)
        .item(dlg::C_BUTTON, H_COPY, "&Copy", [353, 278, 52, 14], WS_TABSTOP, 0)
        .item(dlg::C_BUTTON, IDCANCEL as u16, "Close", [411, 278, 52, 14], WS_TABSTOP, 0)
        .run(a.hwnd, Some(hist_proc), 0);
    let st = unsafe { ST.take() };
    trim_ws();
    let Some(st) = st else { return };
    let Some(text) = st.pick else { return };
    match st.action {
        H_RESTORE => {
            // undoable: goes through the recorded replace path
            let a = app();
            sm(a.edit, EM_SETSEL, 0, -1);
            replace_sel(&text);
            set_sel(0, 0);
            snapshot(a.cur, Why::Restore, true);
        }
        H_OPEN => {
            let n = push_doc(Vec::new(), &text, true);
            switch_to(n);
        }
        _ => {}
    }
    unsafe { SetFocus(app().edit) };
}

fn select(h: HWND, k: usize) {
    unsafe {
        let Some(st) = ST.as_ref() else { return };
        let Some(v) = st.vers.get(k) else { return };
        let t = read(v);
        let z = zt(&t);
        SetDlgItemTextW(h, H_VIEW as i32, z.as_ptr());
        let lines = t.iter().filter(|&&c| c == LF).count() + 1;
        let info = format!("{} lines · {} chars", lines, t.len() - (lines - 1));
        SetDlgItemTextW(h, H_INFO as i32, w(&info).as_ptr());
        let current = k == 0;
        EnableWindow(GetDlgItem(h, H_RESTORE as i32), (!current) as BOOL);
        EnableWindow(GetDlgItem(h, H_CMP_NOW as i32), (!current) as BOOL);
        EnableWindow(GetDlgItem(h, H_CMP_PREV as i32), (k + 1 < st.vers.len()) as BOOL);
    }
}

unsafe extern "system" fn hist_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> isize {
    unsafe {
        if m == WM_CTLCOLORSTATIC && lp as HWND == GetDlgItem(h, H_VIEW as i32) {
            // read-only preview: editor colours, not dialog grey
            let p = pal();
            SetTextColor(wp as HDC, p.editor_text);
            SetBkColor(wp as HDC, p.editor);
            return app().br_editor as isize;
        }
    }
    if let Some(b) = dlg::dlg_color(m, wp) {
        return b;
    }
    unsafe {
        match m {
            WM_MEASUREITEM => {
                let mi = &mut *(lp as *mut windows_sys::Win32::UI::Controls::MEASUREITEMSTRUCT);
                mi.itemHeight = (app().ui_h * 2 + scale(18)) as u32;
                1
            }
            WM_DRAWITEM => {
                draw_row(&*(lp as *const windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT));
                1
            }
            WM_INITDIALOG => {
                dlg::dark_dialog(h);
                let a = app();
                let list = GetDlgItem(h, H_LIST as i32);
                let view = GetDlgItem(h, H_VIEW as i32);
                sm(list, WM_SETFONT, a.ui_font as usize, 0);
                sm(view, WM_SETFONT, a.font as usize, 0);
                sm(view, EM_SETMARGINS, 3, (scale(6) as usize | (scale(6) as usize) << 16) as isize);
                if let Some(st) = ST.as_ref() {
                    for r in &st.rows {
                        sm(list, 0x180, 0, w(&r.when).as_ptr() as isize); // LB_ADDSTRING
                    }
                }
                allow_dark(list, a.dark);
                allow_dark(view, a.dark);
                set_theme(list, if a.dark { Some("DarkMode_Explorer") } else { None });
                set_theme(view, if a.dark { Some("DarkMode_Explorer") } else { None });
                let start = if ST.as_ref().is_some_and(|s| s.vers.len() > 1) { 1 } else { 0 };
                sm(list, 0x186, start, 0); // LB_SETCURSEL
                select(h, start);
                SetFocus(list);
                0
            }
            WM_COMMAND => {
                let id = (wp & 0xFFFF) as u16;
                let code = ((wp >> 16) & 0xFFFF) as u32;
                let list = GetDlgItem(h, H_LIST as i32);
                let k = sm(list, 0x188, 0, 0); // LB_GETCURSEL
                match id {
                    H_LIST if code == 1 => select(h, k.max(0) as usize), // LBN_SELCHANGE
                    H_RESTORE | H_OPEN if k >= 0 => {
                        if let Some(st) = ST.as_mut() {
                            st.pick = Some(read(&st.vers[k as usize]));
                            st.action = id;
                        }
                        EndDialog(h, 1);
                    }
                    H_CMP_NOW | H_CMP_PREV if k >= 0 => {
                        // older on the left, newer on the right
                        let k = k as usize;
                        let (old, new) = if id == H_CMP_NOW { (k, 0) } else { (k + 1, k) };
                        let sides = ST.as_ref().and_then(|st| {
                            let side = |i: usize| {
                                Some((
                                    if i == 0 { "The text now".to_string() } else { st.rows.get(i)?.when.clone() },
                                    read(st.vers.get(i)?),
                                ))
                            };
                            Some((side(old)?, side(new)?))
                        });
                        if let Some(((ln, lt), (rn, rt))) = sides {
                            diff::show(h, "Compare versions", (&ln, lt), (&rn, rt));
                            SetFocus(list);
                        }
                    }
                    H_COPY => {
                        let view = GetDlgItem(h, H_VIEW as i32);
                        sm(view, EM_SETSEL, 0, -1);
                        sm(view, WM_COPY, 0, 0);
                        sm(view, EM_SETSEL, 0, 0);
                        SetDlgItemTextW(h, H_INFO as i32, w("Copied to the clipboard").as_ptr());
                    }
                    x if x == IDCANCEL as u16 => {
                        EndDialog(h, 0);
                    }
                    _ => {}
                }
                1
            }
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    #[test]
    fn delta() {
        assert_eq!(line_delta(&u("a\r\nb\r\nc"), &u("a\r\nb\r\nc")), (0, 0));
        assert_eq!(line_delta(&u("a\r\nb\r\nc"), &u("a\r\nx\r\nc")), (1, 1));
        assert_eq!(line_delta(&u("a\r\nc"), &u("a\r\nb\r\nc\r\nd")), (2, 0));
        assert_eq!(line_delta(&u("a\r\nb\r\nc"), &u("c")), (0, 2));
    }
}
