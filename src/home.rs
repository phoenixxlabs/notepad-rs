//! Home: a sidebar listing every open tab (with a preview), recently closed
//! tabs and recent files, with search across titles and tab contents. Switch
//! notes with one click instead of alt-tabbing between windows.

use super::*;

pub struct Home {
    pub hwnd: HWND,
    pub search: HWND,
    pub visible: bool,
    scroll: i32,
    hover: Option<(usize, bool)>, // (row, over the close button)
    tracking: bool,
    edit_proc: WNDPROC,
    sel: usize, // keyboard selection among clickable rows
}

impl Home {
    pub fn new() -> Home {
        Home { hwnd: null_mut(), search: null_mut(), visible: false, scroll: 0, hover: None, tracking: false, edit_proc: None, sel: 0 }
    }
}

fn h() -> &'static mut Home {
    &mut app().home
}

#[derive(Clone)]
enum Kind {
    Header,
    Open(usize),
    Closed(usize),
    Recent(usize),
}

#[derive(Clone)]
struct Row {
    kind: Kind,
    title: String,
    sub: String,
}

pub fn width() -> i32 {
    scale(300)
}

fn search_h() -> i32 {
    scale(52)
}

fn row_h(r: &Row) -> i32 {
    match r.kind {
        Kind::Header => scale(34),
        _ => scale(54),
    }
}

fn create(parent: HWND) {
    let a = app();
    unsafe {
        let cls = w("NpHome");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(home_proc),
            hInstance: a.inst,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc);
        let hm = h();
        hm.hwnd = CreateWindowExW(0, cls.as_ptr(), null(), WS_CHILD | WS_CLIPCHILDREN, 0, 0, 0, 0, parent, null_mut(), a.inst, null());
        hm.search = CreateWindowExW(
            0,
            w("EDIT").as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL,
            0,
            0,
            0,
            0,
            hm.hwnd,
            null_mut(),
            a.inst,
            null(),
        );
        sm(hm.search, EM_SETCUEBANNER, 1, w("Search notes").as_ptr() as isize);
        let prev = SetWindowLongPtrW(hm.search, GWLP_WNDPROC, search_proc as *const () as isize);
        hm.edit_proc = transmute::<isize, WNDPROC>(prev);
    }
}

pub fn on_fonts() {
    let hm = h();
    if !hm.search.is_null() {
        sm(hm.search, WM_SETFONT, app().ui_font as usize, 0);
    }
}

pub fn on_theme() {
    let a = app();
    let hm = h();
    if !hm.search.is_null() {
        allow_dark(hm.search, a.dark);
        set_theme(hm.search, if a.dark { Some("DarkMode_CFD") } else { None });
        unsafe { InvalidateRect(hm.hwnd, null(), 0) };
    }
}

fn search_box() -> RECT {
    let m = scale(12);
    RECT { left: m, top: scale(10), right: width() - m, bottom: scale(10) + scale(32) }
}

pub fn place(x: i32, y: i32, wdt: i32, ht: i32) {
    let hm = h();
    if hm.hwnd.is_null() && hm.visible && wdt > 0 {
        create(app().hwnd);
        on_fonts();
        on_theme();
    }
    if hm.hwnd.is_null() {
        return;
    }
    unsafe {
        if !hm.visible || wdt == 0 {
            ShowWindow(hm.hwnd, SW_HIDE);
            return;
        }
        MoveWindow(hm.hwnd, x, y, wdt, ht, 1);
        ShowWindow(hm.hwnd, SW_SHOWNA);
        let r = search_box();
        let ih = app().ui_h;
        MoveWindow(hm.search, r.left + scale(10), (r.top + r.bottom - ih) / 2, r.right - r.left - scale(20), ih, 1);
        InvalidateRect(hm.hwnd, null(), 0);
    }
}

pub fn toggle() {
    let hm = h();
    hm.visible = !hm.visible;
    layout();
    unsafe {
        if hm.visible {
            prune_recent();
            refresh(true);
            SetFocus(hm.search);
            sm(hm.search, EM_SETSEL, 0, -1);
        } else {
            SetFocus(app().edit);
        }
    }
    invalidate_tabs();
}

pub fn refresh(_full: bool) {
    let hm = h();
    if hm.visible && !hm.hwnd.is_null() {
        unsafe { InvalidateRect(hm.hwnd, null(), 0) };
    }
}

fn query() -> Vec<u16> {
    let hm = h();
    unsafe {
        let n = GetWindowTextLengthW(hm.search) as usize;
        let mut b = vec![0u16; n + 1];
        GetWindowTextW(hm.search, b.as_mut_ptr(), (n + 1) as i32);
        b.truncate(n);
        b
    }
}

fn contains(hay: &[u16], q: &[u16]) -> bool {
    q.is_empty() || findbar::search(hay, q, 0, true, false, false).is_some()
}

fn rows() -> Vec<Row> {
    let a = app();
    let q = query();
    let qs = |s: &str| contains(&s.encode_utf16().collect::<Vec<_>>(), &q);
    let mut v = vec![Row { kind: Kind::Header, title: format!("Open ({})", a.docs.len()), sub: String::new() }];
    let n0 = v.len();
    for i in 0..a.docs.len() {
        let title = doc_title(i);
        let d = &a.docs[i];
        let (sub, hit) = match doc_text(i) {
            Some(t) => {
                let s = t.s();
                let sub = if d.path.is_empty() {
                    session::second_line(s).unwrap_or_default()
                } else {
                    first_line(s, 80).unwrap_or_else(|| String::from_utf16_lossy(&d.path))
                };
                (sub, q.is_empty() || qs(&title) || contains(s, &q))
            }
            None => {
                let p = String::from_utf16_lossy(&d.path);
                let hit = q.is_empty() || qs(&title) || qs(&p);
                (p, hit)
            }
        };
        if hit {
            v.push(Row { kind: Kind::Open(i), title, sub });
        }
    }
    if v.len() == n0 && !q.is_empty() {
        v.push(Row { kind: Kind::Header, title: "No matching tabs".into(), sub: String::new() });
    }
    let closed = session::list_closed();
    let cl: Vec<Row> = closed
        .iter()
        .enumerate()
        .filter(|(_, c)| q.is_empty() || qs(&c.title) || qs(&c.preview))
        .take(15)
        .map(|(i, c)| Row {
            kind: Kind::Closed(i),
            title: c.title.clone(),
            sub: if c.preview.is_empty() { ago(c.time) } else { format!("{} · {}", ago(c.time), c.preview) },
        })
        .collect();
    if !cl.is_empty() {
        v.push(Row { kind: Kind::Header, title: "Recently closed".into(), sub: String::new() });
        v.extend(cl);
    }
    let rf: Vec<Row> = a
        .recent
        .iter()
        .enumerate()
        .filter(|(_, p)| !a.docs.iter().any(|d| eq_path(&d.path, p)))
        .map(|(i, p)| (i, file_name(p), String::from_utf16_lossy(p)))
        .filter(|(_, t, p)| q.is_empty() || qs(t) || qs(p))
        .take(10)
        .map(|(i, t, p)| Row { kind: Kind::Recent(i), title: t, sub: p })
        .collect();
    if !rf.is_empty() {
        v.push(Row { kind: Kind::Header, title: "Recent files".into(), sub: String::new() });
        v.extend(rf);
    }
    v
}

fn ago(ft: u64) -> String {
    let mut now: FILETIME = unsafe { zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut now) };
    let now = (now.dwHighDateTime as u64) << 32 | now.dwLowDateTime as u64;
    let s = now.saturating_sub(ft) / 10_000_000;
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86399 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86400),
    }
}

/// Row rectangles (window coordinates, scrolled).
fn row_rects(rows: &[Row]) -> Vec<RECT> {
    let hm = h();
    let mut y = search_h() - hm.scroll;
    let m = scale(6);
    rows.iter()
        .map(|r| {
            let rh = row_h(r);
            let rc = RECT { left: m, top: y, right: width() - m, bottom: y + rh };
            y += rh;
            rc
        })
        .collect()
}

fn close_btn(r: &RECT) -> RECT {
    let s = scale(24);
    let cy = (r.top + r.bottom) / 2;
    RECT { left: r.right - scale(8) - s, top: cy - s / 2, right: r.right - scale(8), bottom: cy + s / 2 }
}

fn content_h(rows: &[Row]) -> i32 {
    rows.iter().map(row_h).sum::<i32>() + search_h() + scale(12)
}

fn clamp_scroll(rows: &[Row]) {
    let hm = h();
    let mut cr: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(hm.hwnd, &mut cr) };
    let max = (content_h(rows) - cr.bottom).max(0);
    hm.scroll = hm.scroll.clamp(0, max);
}

fn clickable(rows: &[Row]) -> Vec<usize> {
    rows.iter().enumerate().filter(|(_, r)| !matches!(r.kind, Kind::Header)).map(|(i, _)| i).collect()
}

fn paint(hw: HWND) {
    let a = app();
    let hm = h();
    unsafe {
        let mut ps: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(hw, &mut ps);
        let mut cr: RECT = zeroed();
        GetClientRect(hw, &mut cr);
        let rows = rows();
        clamp_scroll(&rows);
        let rects = row_rects(&rows);
        let keys = clickable(&rows);
        let kb = if GetFocus() == hm.search { keys.get(hm.sel.min(keys.len().saturating_sub(1))).copied() } else { None };
        buffered(dc, &cr, |dc| {
            let p = pal();
            fill(dc, &cr, p.chrome);
            let clip = CreateRectRgn(0, search_h(), cr.right, cr.bottom);
            SelectClipRgn(dc, clip);
            for (k, (r, rc)) in rows.iter().zip(&rects).enumerate() {
                if rc.bottom < search_h() || rc.top > cr.bottom {
                    continue;
                }
                let pad = scale(12);
                match r.kind {
                    Kind::Header => {
                        let t = RECT { left: rc.left + pad - scale(4), top: rc.top + scale(10), ..*rc };
                        text_out(dc, &r.title, &t, p.dim, a.ui_bold, DT_SINGLELINE | DT_TOP | DT_END_ELLIPSIS);
                    }
                    _ => {
                        let active = matches!(r.kind, Kind::Open(i) if i == a.cur);
                        let hot = hm.hover.is_some_and(|(i, _)| i == k) || kb == Some(k);
                        if active || hot {
                            let bg = if active { p.editor } else { p.hover };
                            round(dc, rc, bg, if active { p.border } else { bg }, scale(10));
                        }
                        if active {
                            let mid = (rc.top + rc.bottom) / 2;
                            round(
                                dc,
                                &RECT {
                                    left: rc.left + scale(2),
                                    right: rc.left + scale(5),
                                    top: mid - scale(10),
                                    bottom: mid + scale(10),
                                },
                                p.accent,
                                p.accent,
                                scale(3),
                            );
                        }
                        let cb = close_btn(rc);
                        let right = if hot { cb.left - scale(4) } else { rc.right - pad };
                        let half = scale(2);
                        let mid = (rc.top + rc.bottom) / 2;
                        let mut tl = RECT { left: rc.left + pad, right, top: rc.top, bottom: mid + half };
                        let sl = RECT { left: rc.left + pad, right, top: mid + half, bottom: rc.bottom };
                        let mut title_color = p.text;
                        if let Kind::Open(i) = r.kind {
                            if doc_modified(i) && !hot {
                                let rad = scale(4);
                                let cx = rc.right - pad - rad;
                                round(
                                    dc,
                                    &RECT { left: cx - rad, top: mid - rad, right: cx + rad, bottom: mid + rad },
                                    p.accent,
                                    p.accent,
                                    rad * 2,
                                );
                                tl.right = cx - rad * 3;
                            }
                        } else {
                            title_color = p.text;
                        }
                        text_out(
                            dc,
                            &r.title,
                            &tl,
                            title_color,
                            if active { a.ui_bold } else { a.ui_font },
                            DT_SINGLELINE | DT_BOTTOM | DT_END_ELLIPSIS,
                        );
                        if !r.sub.is_empty() {
                            text_out(
                                dc,
                                &r.sub,
                                &sl,
                                p.dim,
                                a.ui_font,
                                DT_SINGLELINE | DT_TOP | DT_END_ELLIPSIS | (DT_PATH_ELLIPSIS * matches!(r.kind, Kind::Recent(_)) as u32),
                            );
                        }
                        if hot && !matches!(r.kind, Kind::Recent(_)) {
                            if hm.hover == Some((k, true)) {
                                round(dc, &cb, p.border, p.border, scale(6));
                            }
                            glyph(dc, G_CLOSE, &cb, p.text, true);
                        }
                    }
                }
            }
            SelectClipRgn(dc, null_mut());
            DeleteObject(clip as HGDIOBJ);
            // search box
            let sb = search_box();
            fill(dc, &RECT { left: 0, top: 0, right: cr.right, bottom: search_h() }, p.chrome);
            round(dc, &sb, p.box_bg, p.border, scale(8));
            if GetFocus() == hm.search {
                fill(
                    dc,
                    &RECT { left: sb.left + scale(6), right: sb.right - scale(6), top: sb.bottom - scale(2), bottom: sb.bottom },
                    p.accent,
                );
            }
            fill(dc, &RECT { left: cr.right - 1, right: cr.right, top: 0, bottom: cr.bottom }, p.border);
        });
        EndPaint(hw, &ps);
    }
}

fn activate(r: &Row, close: bool) {
    let a = app();
    match r.kind {
        Kind::Header => {}
        Kind::Open(i) if close => close_tab(i),
        Kind::Open(i) => {
            switch_to(i);
            unsafe { SetFocus(a.edit) };
        }
        Kind::Closed(i) => {
            let Some(c) = session::list_closed().get(i) else { return };
            let f = c.file.clone();
            if close {
                session::forget_closed(&f);
            } else {
                session::reopen_closed(Some(&f));
                unsafe { SetFocus(a.edit) };
            }
        }
        Kind::Recent(i) => {
            if let Some(p) = a.recent.get(i).cloned() {
                if file_exists(&p) {
                    open_in_tab(&p);
                    unsafe { SetFocus(a.edit) };
                } else {
                    prune_recent(); // moved or deleted since the list was drawn
                }
            }
        }
    }
    refresh(true);
}

fn hit(x: i32, y: i32) -> Option<(usize, bool)> {
    if y < search_h() {
        return None;
    }
    let rows = rows();
    let rects = row_rects(&rows);
    for (k, rc) in rects.iter().enumerate() {
        if pt_in(rc, x, y) && !matches!(rows[k].kind, Kind::Header) {
            let on_close = !matches!(rows[k].kind, Kind::Recent(_)) && pt_in(&close_btn(rc), x, y);
            return Some((k, on_close));
        }
    }
    None
}

unsafe extern "system" fn home_proc(hw: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let hm = h();
    let x = (lp & 0xFFFF) as i16 as i32;
    let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
    unsafe {
        match m {
            WM_PAINT => {
                paint(hw);
                0
            }
            WM_ERASEBKGND => 1,
            WM_MOUSEMOVE => {
                let ht = hit(x, y);
                if ht != hm.hover {
                    hm.hover = ht;
                    InvalidateRect(hw, null(), 0);
                }
                if !hm.tracking {
                    hm.tracking = true;
                    track_leave(hw);
                }
                0
            }
            WM_MOUSELEAVE => {
                hm.tracking = false;
                hm.hover = None;
                InvalidateRect(hw, null(), 0);
                0
            }
            WM_LBUTTONUP | WM_MBUTTONUP => {
                if let Some((k, close)) = hit(x, y) {
                    let rows = rows();
                    activate(&rows[k], close || m == WM_MBUTTONUP);
                }
                0
            }
            WM_MOUSEWHEEL => {
                let d = (wp >> 16) as u16 as i16 as i32;
                hm.scroll -= d * scale(54) * 3 / 120;
                clamp_scroll(&rows());
                hm.hover = None;
                InvalidateRect(hw, null(), 0);
                0
            }
            WM_CTLCOLOREDIT => {
                let p = pal();
                let dc = wp as HDC;
                SetTextColor(dc, p.text);
                SetBkColor(dc, p.box_bg);
                app().br_box as LRESULT
            }
            WM_COMMAND => {
                let code = ((wp >> 16) & 0xFFFF) as u32;
                if code == EN_CHANGE {
                    hm.scroll = 0;
                    hm.sel = 0;
                }
                InvalidateRect(hw, null(), 0);
                0
            }
            _ => DefWindowProcW(hw, m, wp, lp),
        }
    }
}

unsafe extern "system" fn search_proc(e: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let hm = h();
    match m {
        WM_KEYDOWN if matches!(wp as u16, VK_UP | VK_DOWN | VK_RETURN) => {
            let rows = rows();
            let keys = clickable(&rows);
            if keys.is_empty() {
                return 0;
            }
            match wp as u16 {
                VK_UP => hm.sel = hm.sel.saturating_sub(1),
                VK_DOWN => hm.sel = (hm.sel + 1).min(keys.len() - 1),
                _ => {
                    let r = rows[keys[hm.sel.min(keys.len() - 1)]].clone();
                    activate(&r, false);
                    return 0;
                }
            }
            // keep the selection in view
            let rects = row_rects(&rows);
            let rc = rects[keys[hm.sel]];
            let mut cr: RECT = unsafe { zeroed() };
            unsafe { GetClientRect(hm.hwnd, &mut cr) };
            if rc.top < search_h() {
                hm.scroll -= search_h() - rc.top;
            } else if rc.bottom > cr.bottom {
                hm.scroll += rc.bottom - cr.bottom;
            }
            clamp_scroll(&rows);
            unsafe { InvalidateRect(hm.hwnd, null(), 0) };
            return 0;
        }
        WM_CHAR if wp == 0x0D || wp == 0x1B => return 0,
        WM_SETFOCUS | WM_KILLFOCUS => unsafe {
            InvalidateRect(hm.hwnd, null(), 0);
        },
        _ => {}
    }
    unsafe { CallWindowProcW(hm.edit_proc, e, m, wp, lp) }
}
