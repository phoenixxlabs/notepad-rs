//! Edit > Find in all tabs: every match in every open tab, as a list in a window of its own that stays
//! open beside the editor. Walking the list shows each match in its tab; Enter or a double click goes
//! there. The same search as the find bar (findbar::Hunt), with the same three buttons.
//!
//! The list holds a line of text for each match and nothing else, and all of it is let go when the
//! window closes.

use super::*;

const F_BOX: i32 = 401;
const F_CASE: i32 = 402;
const F_WORD: i32 = 403;
const F_REGEX: i32 = 404;
const F_LIST: i32 = 405;
const F_INFO: i32 = 406;
/// The label of each check box is the box's number and ten.
const LABEL: i32 = 10;
const MAX_HITS: usize = 2000;
/// How much of a line is kept for the list.
const SNIP: usize = 200;
const LBS_NOTIFY: u32 = 0x1;
const LBS_OWNERDRAWFIXED: u32 = 0x10;
const LBS_NOINTEGRALHEIGHT: u32 = 0x100;
const LBS_NODATA: u32 = 0x2000;
const LB_SETCURSEL: u32 = 0x186;
const LB_GETCURSEL: u32 = 0x188;
const LB_SETCOUNT: u32 = 0x1A7;
const BS_AUTOCHECKBOX: u32 = 3;
const BM_GETCHECK: u32 = 0xF0;
const BM_SETCHECK: u32 = 0xF1;
const SS_NOTIFY: u32 = 0x100;

struct Hit {
    /// The tab, by the number it keeps for as long as it is open.
    sid: u64,
    start: usize,
    end: usize,
    line: u32,
    /// Which of `names` the tab is.
    name: u32,
    /// The line the match is in (a part of it, if it is long), and where the match is in that.
    snip: Vec<u16>,
    at: (u16, u16),
}

struct Results {
    hits: Vec<Hit>,
    names: Vec<String>,
    bad: bool,
}
static mut RS: Option<Results> = None;

fn rs() -> Option<&'static mut Results> {
    unsafe { RS.as_mut() }
}

/// The line around a match, for the list: from the line's first letter, or from a little before the
/// match if that is far along; tabs as spaces. And where the match is in it.
fn snippet(t: &[u16], m: (usize, usize)) -> (Vec<u16>, (u16, u16)) {
    let ls = lines::line_start(t, m.0);
    let le = lines::line_end(t, m.0).max(m.0);
    let mut from = ls;
    while from < m.0 && (t[from] == b' ' as u16 || t[from] == 9) {
        from += 1;
    }
    if m.0 - from > 60 {
        from = m.0 - 40;
        // not from the middle of a pair
        if (0xDC00..0xE000).contains(&t[from]) {
            from += 1;
        }
    }
    let to = le.min(from + SNIP);
    let snip: Vec<u16> = t[from..to].iter().map(|&c| if c == 9 { b' ' as u16 } else { c }).collect();
    let a = (m.0 - from).min(snip.len());
    let b = (m.1.min(to).max(m.0) - from).min(snip.len());
    (snip, (a as u16, b as u16))
}

/// Every match of `hunt` in `t`, added to `hits` for the tab `sid`. False when the list is full.
fn collect(hunt: &mut findbar::Hunt, t: &[u16], sid: u64, name: u32, hits: &mut Vec<Hit>) -> bool {
    let (mut pos, mut line, mut counted) = (0, 0u32, 0);
    while let Some(m) = hunt.next(t, pos) {
        if hits.len() >= MAX_HITS {
            return false;
        }
        // the number of the line, counted on from the match before
        line += t[counted..m.0].iter().filter(|&&c| c == LF).count() as u32;
        counted = m.0;
        let (snip, at) = snippet(t, m);
        hits.push(Hit { sid, start: m.0, end: m.1, line: line + 1, name, snip, at });
        pos = hunt.after(t, m);
    }
    true
}

fn checked(h: HWND, id: i32) -> bool {
    unsafe { SendDlgItemMessageW(h, id, BM_GETCHECK, 0, 0) == 1 }
}

fn say(h: HWND, s: &str, bad: bool) {
    if let Some(r) = rs() {
        r.bad = bad;
    }
    unsafe { SetDlgItemTextW(h, F_INFO, w(s).as_ptr()) };
}

fn search(h: HWND) {
    let a = app();
    let Some(r) = rs() else { return };
    r.hits.clear();
    r.names.clear();
    let list = unsafe { GetDlgItem(h, F_LIST) };
    let mut what = [0u16; 512];
    let n = unsafe { GetDlgItemTextW(h, F_BOX, what.as_mut_ptr(), 512) } as usize;
    let what = &what[..n.min(511)];
    // the three buttons are the find bar's own
    (a.find.case, a.find.word, a.find.regex) = (checked(h, F_CASE), checked(h, F_WORD), checked(h, F_REGEX));
    findbar::on_theme();
    if what.is_empty() {
        sm(list, LB_SETCOUNT, 0, 0);
        say(h, "", false);
        return;
    }
    let mut hunt = match findbar::Hunt::new(what, a.find.case, a.find.word, a.find.regex) {
        Ok(hunt) => hunt,
        Err(why) => {
            sm(list, LB_SETCOUNT, 0, 0);
            say(h, why, true);
            return;
        }
    };
    let old = unsafe { SetCursor(LoadCursorW(null_mut(), IDC_WAIT)) };
    let (mut tabs, mut all) = (0, true);
    for i in 0..a.docs.len() {
        let before = r.hits.len();
        let (sid, name) = (a.docs[i].sid, r.names.len() as u32);
        let fits = match doc_text(i) {
            Some(t) => collect(&mut hunt, t.s(), sid, name, &mut r.hits),
            // a tab that was never looked at since Notepad started still is its file
            None => diff::tab_text(i).is_none_or(|t| collect(&mut hunt, &t, sid, name, &mut r.hits)),
        };
        if r.hits.len() > before {
            tabs += 1;
            r.names.push(doc_title(i));
        }
        if !fits {
            all = false;
            break;
        }
    }
    unsafe { SetCursor(old) };
    let n = r.hits.len();
    sm(list, LB_SETCOUNT, n, 0);
    let plural = |k: usize, what: &str| format!("{} {}{}", k, what, if k == 1 { "" } else { if what.ends_with('h') { "es" } else { "s" } });
    if n == 0 {
        say(h, "No results", true);
    } else if all {
        say(h, &format!("{} in {}", plural(n, "match"), plural(tabs, "tab")), false);
    } else {
        say(h, &format!("The first {n} matches (there are more)"), false);
    }
    heap_trim();
}

/// Show match `k` in its tab; `stay` there, or come back to the list.
fn go(h: HWND, k: usize, stay: bool) {
    let a = app();
    let Some(hit) = rs().and_then(|r| r.hits.get(k)) else { return };
    let (sid, start, end) = (hit.sid, hit.start, hit.end);
    let Some(i) = a.docs.iter().position(|d| d.sid == sid) else {
        say(h, "That tab has been closed", true);
        return;
    };
    if i != a.cur {
        switch_to(i);
    }
    let len = unsafe { GetWindowTextLengthW(a.edit) } as usize;
    set_sel(start.min(len), end.min(len));
    if stay {
        unsafe {
            SetActiveWindow(a.hwnd);
            SetFocus(a.edit);
        }
    }
}

fn draw_row(dis: &DRAWITEMSTRUCT) {
    let a = app();
    let p = pal();
    let (dc, rc) = (dis.hDC, dis.rcItem);
    let sel = dis.itemState & 1 != 0;
    fill(dc, &rc, if sel { p.hover } else { p.box_bg });
    let Some(r) = rs() else { return };
    let Some(hit) = r.hits.get(dis.itemID as usize) else { return };
    let pad = scale(8);
    // which tab and which line
    let name = r.names.get(hit.name as usize).map_or("", |s| s.as_str());
    let name_w = scale(190);
    let line = format!(":{}", hit.line);
    let lw = text_width(dc, &line, a.ui_font);
    let f = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
    let nr = RECT { left: rc.left + pad, right: rc.left + name_w - lw, ..rc };
    text_out(dc, name, &nr, p.dim, a.ui_font, f | DT_END_ELLIPSIS);
    let used = text_width(dc, name, a.ui_font).min(nr.right - nr.left);
    text_out(dc, &line, &RECT { left: nr.left + used, right: rc.left + name_w, ..rc }, p.dim, a.ui_font, f);
    // the line, with the match marked
    unsafe {
        let old = SelectObject(dc, a.ui_font as HGDIOBJ);
        let width = |s: &[u16]| {
            let mut sz: SIZE = zeroed();
            if !s.is_empty() {
                GetTextExtentPoint32W(dc, s.as_ptr(), s.len() as i32, &mut sz);
            }
            sz.cx
        };
        let x = rc.left + name_w + pad;
        let (ma, mb) = (hit.at.0 as usize, hit.at.1 as usize);
        let saved = SaveDC(dc);
        IntersectClipRect(dc, x, rc.top, rc.right - pad, rc.bottom);
        if mb > ma && mb <= hit.snip.len() {
            let (x0, x1) = (x + width(&hit.snip[..ma]), x + width(&hit.snip[..mb]));
            let mark = if a.dark { 0x2A5C7A } else { 0x9BE3FF };
            fill(dc, &RECT { left: x0, right: x1, top: rc.top + scale(3), bottom: rc.bottom - scale(3) }, mark);
        }
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, p.text);
        let y = (rc.top + rc.bottom - a.ui_h) / 2;
        TextOutW(dc, x, y, hit.snip.as_ptr(), hit.snip.len() as i32);
        RestoreDC(dc, saved);
        SelectObject(dc, old);
    }
}

/// Put everything where the size of the window says.
fn layout(h: HWND) {
    unsafe {
        let mut cr: RECT = zeroed();
        GetClientRect(h, &mut cr);
        let a = app();
        let (pad, row, bw) = (scale(10), scale(28), scale(96));
        let place = |id: i32, x: i32, y: i32, wd: i32, ht: i32| {
            MoveWindow(GetDlgItem(h, id), x, y, wd.max(0), ht.max(0), 1);
        };
        place(F_BOX, pad, pad + scale(2), cr.right - 3 * pad - bw, row - scale(4));
        place(IDOK, cr.right - pad - bw, pad, bw, row);
        // the three check boxes, each with its label
        let y = pad + row + scale(8);
        let mut x = pad;
        let dc = GetDC(h);
        for (id, label) in [(F_CASE, "Match case"), (F_WORD, "Whole word"), (F_REGEX, "Regular expression")] {
            let lw = text_width(dc, label, a.ui_font) + scale(6);
            place(id, x, y + (a.ui_h - scale(14)) / 2 + scale(1), scale(14), scale(14));
            place(id + LABEL, x + scale(20), y, lw, a.ui_h + scale(2));
            x += scale(20) + lw + scale(18);
        }
        ReleaseDC(h, dc);
        let top = y + a.ui_h + scale(12);
        let bottom = cr.bottom - pad - row - scale(8);
        place(F_LIST, pad, top, cr.right - 2 * pad, bottom - top);
        place(IDCANCEL, cr.right - pad - bw, cr.bottom - pad - row, bw, row);
        place(F_INFO, pad + scale(2), cr.bottom - pad - row + (row - a.ui_h) / 2, cr.right - 4 * pad - bw, a.ui_h + scale(2));
        InvalidateRect(h, null(), 1);
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> isize {
    unsafe {
        if m == WM_CTLCOLORSTATIC && lp as HWND == GetDlgItem(h, F_INFO) && rs().is_some_and(|r| r.bad) && app().dark {
            // what is wrong, in the colour for that
            let p = pal();
            SetTextColor(wp as HDC, p.bad);
            SetBkColor(wp as HDC, p.chrome);
            return app().br_chrome as isize;
        }
    }
    if let Some(b) = dlg::dlg_color(m, wp) {
        return b;
    }
    unsafe {
        match m {
            WM_INITDIALOG => {
                let a = app();
                dlg::dark_dialog(h);
                let list = GetDlgItem(h, F_LIST);
                sm(list, WM_SETFONT, a.ui_font as usize, 0);
                allow_dark(list, a.dark);
                set_theme(list, if a.dark { Some("DarkMode_Explorer") } else { None });
                for (id, on) in [(F_CASE, a.find.case), (F_WORD, a.find.word), (F_REGEX, a.find.regex)] {
                    SendDlgItemMessageW(h, id, BM_SETCHECK, on as usize, 0);
                }
                // a window to size
                let style = GetWindowLongPtrW(h, GWL_STYLE) | WS_THICKFRAME as isize;
                SetWindowLongPtrW(h, GWL_STYLE, style);
                let mut wr: RECT = zeroed();
                GetWindowRect(h, &mut wr);
                SetWindowPos(
                    h,
                    null_mut(),
                    0,
                    0,
                    wr.right - wr.left,
                    wr.bottom - wr.top,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE,
                );
                layout(h);
                1
            }
            WM_SIZE => {
                layout(h);
                0
            }
            WM_GETMINMAXINFO => {
                let mm = &mut *(lp as *mut MINMAXINFO);
                mm.ptMinTrackSize = POINT { x: scale(460), y: scale(260) };
                0
            }
            WM_MEASUREITEM => {
                let mi = &mut *(lp as *mut windows_sys::Win32::UI::Controls::MEASUREITEMSTRUCT);
                mi.itemHeight = (app().ui_h + scale(10)) as u32;
                1
            }
            WM_DRAWITEM => {
                draw_row(&*(lp as *const DRAWITEMSTRUCT));
                1
            }
            WM_COMMAND => {
                let id = (wp & 0xFFFF) as i32;
                let code = ((wp >> 16) & 0xFFFF) as u32;
                let list = GetDlgItem(h, F_LIST);
                let k = sm(list, LB_GETCURSEL, 0, 0);
                match id {
                    // Enter: on the list it goes to the match, anywhere else it searches
                    IDOK if GetFocus() == list && k >= 0 => go(h, k as usize, true),
                    IDOK => {
                        search(h);
                        if rs().is_some_and(|r| !r.hits.is_empty()) {
                            sm(list, LB_SETCURSEL, 0, 0);
                            go(h, 0, false);
                            SetFocus(list);
                        }
                    }
                    F_LIST if code == 1 && k >= 0 => go(h, k as usize, false), // LBN_SELCHANGE
                    F_LIST if code == 2 && k >= 0 => go(h, k as usize, true),  // LBN_DBLCLK
                    // a check box has no text of its own (a themed one can't be dark): its label works it
                    _ if [F_CASE, F_WORD, F_REGEX].contains(&(id - LABEL)) => {
                        let on = checked(h, id - LABEL);
                        SendDlgItemMessageW(h, id - LABEL, BM_SETCHECK, !on as usize, 0);
                        search(h);
                    }
                    // and the list follows the three of them at once, as the find bar does
                    F_CASE | F_WORD | F_REGEX => search(h),
                    IDCANCEL => {
                        DestroyWindow(h);
                    }
                    _ => {}
                }
                1
            }
            WM_CLOSE => {
                DestroyWindow(h);
                1
            }
            WM_DESTROY => {
                app().results = null_mut();
                RS = None;
                trim_ws();
                0
            }
            _ => 0,
        }
    }
}

/// Open the window (or come back to it), with what is selected, or what the find bar holds, to look for.
pub fn show() {
    let a = app();
    let seed = {
        let (s, e) = get_sel();
        let t = Text::get(a.edit);
        let sel = t.s().get(s..e).unwrap_or(&[]);
        if !sel.is_empty() && sel.len() < 256 && !sel.contains(&CR) && !sel.contains(&LF) { sel.to_vec() } else { findbar::needle() }
    };
    if a.results.is_null() {
        unsafe { RS = Some(Results { hits: Vec::new(), names: Vec::new(), bad: false }) };
        let list = WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_NODATA;
        a.results = dlg::Tmpl::new("Find in all tabs", 430, 250)
            .item(dlg::C_EDIT, F_BOX as u16, "", [7, 8, 340, 13], WS_TABSTOP | ES_AUTOHSCROLL, WS_EX_CLIENTEDGE)
            .item(dlg::C_BUTTON, IDOK as u16, "&Find all", [353, 7, 70, 15], WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0)
            .item(dlg::C_BUTTON, F_CASE as u16, "", [7, 28, 10, 10], WS_TABSTOP | BS_AUTOCHECKBOX, 0)
            .item(dlg::C_STATIC, (F_CASE + LABEL) as u16, "Match &case", [20, 28, 60, 10], SS_NOTIFY, 0)
            .item(dlg::C_BUTTON, F_WORD as u16, "", [90, 28, 10, 10], WS_TABSTOP | BS_AUTOCHECKBOX, 0)
            .item(dlg::C_STATIC, (F_WORD + LABEL) as u16, "&Whole word", [103, 28, 60, 10], SS_NOTIFY, 0)
            .item(dlg::C_BUTTON, F_REGEX as u16, "", [173, 28, 10, 10], WS_TABSTOP | BS_AUTOCHECKBOX, 0)
            .item(dlg::C_STATIC, (F_REGEX + LABEL) as u16, "&Regular expression", [186, 28, 90, 10], SS_NOTIFY, 0)
            .item(dlg::C_LISTBOX, F_LIST as u16, "", [7, 44, 416, 180], list, 0)
            .item(dlg::C_STATIC, F_INFO as u16, "", [7, 233, 330, 10], 0, 0)
            .item(dlg::C_BUTTON, IDCANCEL as u16, "Close", [353, 230, 70, 14], WS_TABSTOP, 0)
            .create(a.hwnd, Some(proc), 0);
        if a.results.is_null() {
            unsafe { RS = None };
            return;
        }
    }
    unsafe {
        let h = a.results;
        if !seed.is_empty() {
            SetDlgItemTextW(h, F_BOX, zt(&seed).as_ptr());
        }
        ShowWindow(h, SW_SHOW);
        SetActiveWindow(h);
        SetFocus(GetDlgItem(h, F_BOX));
        SendDlgItemMessageW(h, F_BOX, EM_SETSEL, 0, -1);
        if !seed.is_empty() {
            search(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.replace('\n', "\r\n").encode_utf16().collect()
    }

    fn hits(text: &str, pat: &str, re: bool) -> Vec<(u32, String, String)> {
        let t = u(text);
        let mut hunt = findbar::Hunt::new(&u(pat), false, false, re).unwrap();
        let mut v = Vec::new();
        assert!(collect(&mut hunt, &t, 7, 0, &mut v));
        v.iter()
            .map(|h| {
                let (a, b) = (h.at.0 as usize, h.at.1 as usize);
                (h.line, String::from_utf16_lossy(&h.snip), String::from_utf16_lossy(&h.snip[a..b]))
            })
            .collect()
    }

    #[test]
    fn matches_with_their_lines() {
        let t = "first line\n\tsecond has a cat\nthird\n  a cat and a cat";
        assert_eq!(
            hits(t, "cat", false),
            [
                (2, "second has a cat".into(), "cat".into()),
                (4, "a cat and a cat".into(), "cat".into()),
                (4, "a cat and a cat".into(), "cat".into())
            ]
        );
        assert_eq!(hits(t, r"^\w+", true).iter().map(|h| h.0).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(hits("a\nb", r"a\nb", true), [(1, "a".into(), "a".into())], "a match over two lines shows its first");
        assert_eq!(hits("x", "", true).len(), 2, "a pattern that matches nothing at all still ends");
        assert!(hits("abc", "z", false).is_empty());
    }

    #[test]
    fn a_long_line_is_cut_around_the_match() {
        let t = format!("{}needle{}", "a".repeat(500), "b".repeat(500));
        let h = hits(&t, "needle", false);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].1.len(), SNIP);
        assert!(h[0].1.starts_with(&"a".repeat(40)) && h[0].1[40..].starts_with("needle"));
        assert_eq!(h[0].2, "needle");
        // and the list has an end
        let many = "x ".repeat(MAX_HITS + 50);
        let mut hunt = findbar::Hunt::new(&u("x"), false, false, false).unwrap();
        let mut v = Vec::new();
        assert!(!collect(&mut hunt, &u(&many), 1, 0, &mut v));
        assert_eq!(v.len(), MAX_HITS);
    }
}
