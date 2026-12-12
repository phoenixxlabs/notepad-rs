//! Flicker-free painting of the editor.
//!
//! The EDIT control draws in one colour, straight onto the screen, the moment anything changes, and
//! the syntax colours and colour emoji went on top of that afterwards. In between, the screen showed
//! plain text: 2-37 ms per keystroke, click or scroll, which is several frames on a fast display.
//!
//! So while a document is coloured, nothing the control draws reaches the screen:
//! - While it handles a message that draws (typing, deleting, selecting, scrolling, focus), its window
//!   region leaves out its client area. Its drawing and its caret are clipped away, but it stays
//!   visible, so it places the caret and scrolls exactly as it always does. (WM_SETREDRAW would hide
//!   it instead, and a hidden EDIT neither moves its caret nor scrolls to it.) This needs the EDIT
//!   class without CS_PARENTDC, which create_edit clears: with it, the control draws through its
//!   parent's clipping and its own region clips nothing.
//! - Afterwards the rows that changed are composed off screen - the control's own paint, then the
//!   colours, then the emoji - and copied to the screen in one BitBlt. WM_PAINT is composed the same way.
//!
//! Memory: the off-screen bitmap lives only while one paint runs and is sized to the rows being
//! painted (at most BAND_BYTES; a taller area is done in bands). Nothing is kept between paints.

use super::*;

const WM_PRINTCLIENT: u32 = 0x318;
const PRF_CLIENT: usize = 4;
const EM_SCROLL: u32 = 0xB5;
const WM_MOUSEHWHEEL: u32 = 0x20E;

/// Largest off-screen bitmap, in bytes.
const BAND_BYTES: i32 = 4 << 20;

pub struct Hold {
    depth: u32,
    /// This hold clips the control (the document is coloured).
    on: bool,
    h: HWND,
    cur: usize,
    first: isize,
    hs: i32,
    sel: (usize, usize),
    rev: u32,
    size: (i32, i32),
    /// The whole client area is repainted at the end (a reset, or a change we can't place).
    all: bool,
    /// The caret was created or destroyed out of sight: repaint its row.
    focus: bool,
    /// Repaints asked for while the control was clipped, kept for the end.
    pending: HRGN,
    /// The text that changed during the hold: (first, last) positions in the new text.
    touch: Option<(usize, usize)>,
}

impl Hold {
    pub const fn new() -> Hold {
        Hold {
            depth: 0,
            on: false,
            h: null_mut(),
            cur: 0,
            first: 0,
            hs: 0,
            sel: (0, 0),
            rev: 0,
            size: (0, 0),
            all: false,
            focus: false,
            pending: null_mut(),
            touch: None,
        }
    }
}

/// Something is drawn over the control's own text in the current document: colours, colour emoji or
/// spelling marks.
pub fn wanted() -> bool {
    let a = app();
    !a.edit.is_null()
        && a.cur < a.docs.len()
        && (syntax::lang_of(a.cur) != syntax::Lang::Plain || a.docs[a.cur].emoji || crate::spell::shown(a.cur) || crate::gutter::wanted())
}

/// Messages the EDIT answers by drawing straight onto the screen (or by resetting what it shows).
pub fn draws(m: u32, wp: WPARAM) -> bool {
    match m {
        WM_CHAR
        | WM_IME_CHAR
        | WM_IME_COMPOSITION
        | WM_IME_STARTCOMPOSITION
        | WM_IME_ENDCOMPOSITION
        | WM_PASTE
        | WM_CUT
        | WM_CLEAR
        | WM_UNDO
        | WM_SETTEXT
        | WM_VSCROLL
        | WM_HSCROLL
        | WM_MOUSEWHEEL
        | WM_MOUSEHWHEEL
        | WM_LBUTTONDOWN
        | WM_LBUTTONDBLCLK
        | WM_LBUTTONUP
        | WM_TIMER
        | WM_SETFOCUS
        | WM_KILLFOCUS
        | WM_CAPTURECHANGED => true,
        // keys the control acts on in WM_KEYDOWN; the rest (letters, Enter, Backspace, Tab) act in
        // WM_CHAR and draw nothing here
        WM_KEYDOWN => {
            matches!(wp as u16, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT | VK_DELETE | VK_INSERT)
                || unsafe { GetKeyState(VK_CONTROL as i32) } < 0
        }
        WM_MOUSEMOVE => wp & MK_LBUTTON != 0 || app().drag_selection.is_some(),
        _ => matches!(m, EM_SETSEL | EM_REPLACESEL | EM_UNDO | EM_LINESCROLL | EM_SCROLL | EM_SCROLLCARET | EM_SETHANDLE),
    }
}

fn hscroll(h: HWND) -> i32 {
    if app().wrap { 0 } else { unsafe { GetScrollPos(h, SB_HORZ) } }
}

fn client_size(h: HWND) -> (i32, i32) {
    let mut r: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(h, &mut r) };
    (r.right, r.bottom)
}

/// The control's window region with its client area left out: only the scroll bars still show.
unsafe fn frame_only(h: HWND) -> HRGN {
    unsafe {
        let mut wr: RECT = zeroed();
        GetWindowRect(h, &mut wr);
        let mut o = POINT { x: 0, y: 0 };
        ClientToScreen(h, &mut o);
        let (cw, ch) = client_size(h);
        let (dx, dy) = (o.x - wr.left, o.y - wr.top);
        let r = CreateRectRgn(0, 0, wr.right - wr.left, wr.bottom - wr.top);
        let c = CreateRectRgn(dx, dy, dx + cw, dy + ch);
        CombineRgn(r, r, c, RGN_DIFF);
        DeleteObject(c as HGDIOBJ);
        r
    }
}

/// Start a change the control would draw: clip it, and note what the screen shows now.
pub fn begin(m: u32) {
    let a = app();
    a.hold.depth += 1;
    if a.hold.depth > 1 {
        return;
    }
    a.hold.on = wanted();
    if !a.hold.on {
        return;
    }
    let h = a.edit;
    let hd = &mut a.hold;
    hd.h = h;
    hd.cur = a.cur;
    hd.first = sm(h, EM_GETFIRSTVISIBLELINE, 0, 0);
    hd.hs = hscroll(h);
    hd.sel = get_sel();
    hd.rev = a.docs[a.cur].rev;
    hd.size = client_size(h);
    hd.all = m == WM_SETTEXT || m == EM_SETHANDLE;
    hd.focus = m == WM_SETFOCUS || m == WM_KILLFOCUS;
    hd.touch = None;
    unsafe {
        // a repaint that was already waiting is kept
        let r = CreateRectRgn(0, 0, 0, 0);
        if GetUpdateRgn(h, r, 0) > NULLREGION {
            hd.pending = r;
        } else {
            DeleteObject(r as HGDIOBJ);
        }
        SetWindowRgn(h, frame_only(h), 0);
    }
}

/// The text from `p` to `q` (positions in the new text) was just changed.
pub fn touched(p: usize, q: usize) {
    let hd = &mut app().hold;
    if hd.depth > 0 && hd.on {
        hd.touch = Some(match hd.touch {
            Some((a, b)) => (a.min(p), b.max(q)),
            None => (p, q),
        });
    }
}

/// The language of document `i` has just been worked out anew: what is on screen was drawn for the
/// old one. All of it is composed again, now if nothing is being held, else when the change ends.
pub fn language_changed(i: usize) {
    let a = app();
    a.hold.all = true;
    if i == a.cur && a.hold.depth == 0 && !a.edit.is_null() {
        unsafe { InvalidateRect(a.edit, null(), 0) };
    }
    invalidate_status();
}

/// End the change: unclip the control and compose, in one go, every row that looks different now.
pub fn end() {
    let a = app();
    a.hold.depth -= 1;
    if a.hold.depth > 0 {
        return;
    }
    if !a.hold.on {
        // a plain document that has just become coloured (its first emoji, or a guessed language):
        // what the control drew is plain, so compose the lot
        if wanted() {
            unsafe {
                InvalidateRect(a.edit, null(), 0);
                UpdateWindow(a.edit);
            }
        }
        return;
    }
    a.hold.on = false;
    let h = a.hold.h;
    unsafe {
        SetWindowRgn(h, null_mut(), 0);
        if h != a.edit || IsWindow(h) == 0 {
            // the control was replaced (word wrap): the new one paints itself
            if !a.hold.pending.is_null() {
                DeleteObject(a.hold.pending as HGDIOBJ);
                a.hold.pending = null_mut();
            }
            return;
        }
        let hd = &mut a.hold;
        let (cw, ch) = client_size(h);
        let first = sm(h, EM_GETFIRSTVISIBLELINE, 0, 0);
        let sel = get_sel();
        let text = a.cur != hd.cur || a.docs[a.cur].rev != hd.rev;
        let mut all = hd.all || a.cur != hd.cur || first != hd.first || hscroll(h) != hd.hs || (cw, ch) != hd.size;
        // A declaration added lower down can resolve a reference above the edit.
        if text && a.diagnostic_marks.as_ref().is_some_and(|m| m.visible()) {
            all = true;
        }
        // the visual lines to repaint, lo..=hi, or from lo to the bottom
        let (mut lo, mut hi) = (isize::MAX, isize::MIN);
        let mut to_bottom = false;
        let line = |i: usize| sm(h, EM_LINEFROMCHAR, i, 0);
        let mut add = |l: isize| {
            lo = lo.min(l);
            hi = hi.max(l);
        };
        if !all && text {
            match hd.touch {
                // A change can recolour what follows it (an opened comment or string) and the line
                // before it (a ':' makes the string before it a key), and it moves everything below
                // when lines come or go: repaint from the line before it to the bottom.
                Some((p, _)) => {
                    add(line(p) - 1);
                    to_bottom = true;
                }
                None => all = true,
            }
        }
        // the outlined tag pair follows the caret; its old and new rows are repainted
        if sel != hd.sel || text || a.cur != hd.cur {
            let (old, new) = crate::markup::refresh(h);
            if old != new && !all {
                for (m, o) in old.into_iter().chain(new) {
                    add(line(m.0));
                    add(line(o.0));
                }
            }
        }
        if !all && (sel != hd.sel || hd.focus) {
            // the ends that moved, where they were and where they are; the rows between come too
            if sel.0 != hd.sel.0 || hd.focus {
                add(line(hd.sel.0));
                add(line(sel.0));
            }
            if sel.1 != hd.sel.1 || hd.focus {
                add(line(hd.sel.1));
                add(line(sel.1));
                if app().line_nums {
                    // the caret's line number is brighter, and sits on the line's first row
                    add(crate::gutter::number_row(h, hd.sel.1));
                    add(crate::gutter::number_row(h, sel.1));
                }
            }
        }
        if all {
            InvalidateRect(h, null(), 0);
        } else if lo <= hi {
            let mut fr: RECT = zeroed();
            sm(h, EM_GETRECT, 0, &mut fr as *mut RECT as isize);
            let lh = app().line_h.max(1);
            let y0 = if lo <= first { 0 } else { (fr.top as isize + (lo - first) * lh as isize).min(ch as isize) as i32 };
            let y1 = if to_bottom { ch } else { (fr.top as isize + (hi - first + 1) * lh as isize).clamp(0, ch as isize) as i32 };
            if y1 > y0 {
                let r = RECT { left: 0, top: y0, right: cw, bottom: y1 };
                InvalidateRect(h, &r, 0);
            }
        }
        if !hd.pending.is_null() {
            InvalidateRgn(h, hd.pending, 0);
            DeleteObject(hd.pending as HGDIOBJ);
            hd.pending = null_mut();
        }
        UpdateWindow(h);
    }
}

/// Run several changes as one: the screen goes straight from before to after.
pub fn held<R>(f: impl FnOnce() -> R) -> R {
    begin(0);
    let r = f();
    end();
    r
}

/// WM_PAINT for a coloured document: compose the rows to repaint off screen, then show them at once.
pub fn on_paint(h: HWND) {
    let a = app();
    unsafe {
        if a.hold.depth > 0 && a.hold.on && h == a.hold.h {
            // the control is clipped: keep the area for when the change ends
            let r = CreateRectRgn(0, 0, 0, 0);
            GetUpdateRgn(h, r, 0);
            if a.hold.pending.is_null() {
                a.hold.pending = r;
            } else {
                CombineRgn(a.hold.pending, a.hold.pending, r, RGN_OR);
                DeleteObject(r as HGDIOBJ);
            }
            ValidateRect(h, null());
            return;
        }
        // the rows to repaint, as full-width bands (BeginPaint gives only their bounding box)
        let rgn = CreateRectRgn(0, 0, 0, 0);
        let kind = GetUpdateRgn(h, rgn, 0);
        let mut bands: Vec<(i32, i32)> = Vec::new();
        if kind == COMPLEXREGION {
            let n = GetRegionData(rgn, 0, null_mut());
            let mut buf = vec![0u32; (n as usize).div_ceil(4)];
            if GetRegionData(rgn, n, buf.as_mut_ptr() as *mut RGNDATA) == n {
                let hdr = &*(buf.as_ptr() as *const RGNDATAHEADER);
                let rects =
                    core::slice::from_raw_parts((buf.as_ptr() as *const u8).add(hdr.dwSize as usize) as *const RECT, hdr.nCount as usize);
                for r in rects {
                    match bands.last_mut() {
                        Some(b) if r.top <= b.1 => b.1 = b.1.max(r.bottom),
                        _ => bands.push((r.top, r.bottom)),
                    }
                }
            }
        }
        let mut ps: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(h, &mut ps);
        if bands.is_empty() {
            bands.push((ps.rcPaint.top, ps.rcPaint.bottom));
        }
        for (y0, y1) in bands {
            compose(h, dc, y0, y1);
        }
        EndPaint(h, &ps);
        DeleteObject(rgn as HGDIOBJ);
    }
}

/// Paint client rows y0..y1 off screen (the control's text, then colours, then emoji) and copy them
/// to `dc` in one BitBlt per band.
unsafe fn compose(h: HWND, dc: HDC, y0: i32, y1: i32) {
    let a = app();
    let (w, ch) = client_size(h);
    let (y0, y1) = (y0.max(0), y1.min(ch));
    if w <= 0 || y1 <= y0 {
        return;
    }
    unsafe {
        let band = (BAND_BYTES / (w * 4)).max(a.line_h.max(1)).min(y1 - y0);
        let mdc = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, w, band);
        let ob = SelectObject(mdc, bmp as HGDIOBJ);
        HideCaret(h);
        let mut y = y0;
        while y < y1 {
            let bh = band.min(y1 - y);
            let clip = CreateRectRgn(0, 0, w, bh);
            SelectClipRgn(mdc, clip);
            DeleteObject(clip as HGDIOBJ);
            SetViewportOrgEx(mdc, 0, -y, null_mut());
            let r = RECT { left: 0, top: y, right: w, bottom: y + bh };
            FillRect(mdc, &r, a.br_editor);
            CallWindowProcW(a.edit_proc, h, WM_PRINTCLIENT, mdc as WPARAM, PRF_CLIENT as LPARAM);
            crate::gutter::draw(mdc, h, y, y + bh);
            syntax::paint(mdc, y, y + bh);
            crate::markup::draw(mdc, h, y, y + bh);
            crate::split::draw_mark(mdc, h, y, y + bh);
            crate::spell::draw(mdc, h, y, y + bh);
            crate::diagnostics::draw(mdc, h, y, y + bh);
            SetViewportOrgEx(mdc, 0, 0, null_mut());
            emoji(mdc, w, y, y + bh);
            BitBlt(dc, 0, y, w, bh, mdc, 0, 0, SRCCOPY);
            y += bh;
        }
        GdiFlush();
        ShowCaret(h);
        SelectObject(mdc, ob);
        DeleteObject(bmp as HGDIOBJ);
        DeleteDC(mdc);
    }
}

/// Colour emoji over the control's monochrome ones, for client rows y0..y1, into `dc` whose origin
/// is client (0, y0).
unsafe fn emoji(dc: HDC, w: i32, y0: i32, y1: i32) {
    let a = app();
    if a.docs.is_empty() || !cur_doc().emoji {
        return;
    }
    let h = a.edit;
    unsafe {
        let first = sm(h, EM_GETFIRSTVISIBLELINE, 0, 0) as usize;
        let mut fr: RECT = zeroed();
        sm(h, EM_GETRECT, 0, &mut fr as *mut RECT as isize);
        let lh = a.line_h.max(1);
        let r0 = ((y0 - fr.top).max(0) / lh) as usize;
        let r1 = ((y1 - fr.top).max(0) + lh - 1) / lh;
        let start = sm(h, EM_LINEINDEX, first + r0, 0);
        if start < 0 {
            return;
        }
        let end = sm(h, EM_LINEINDEX, first + r1 as usize + 1, 0);
        let mut spans = Vec::new();
        {
            let t = Text::get(h);
            let s = t.s();
            let st = (start as usize).min(s.len());
            let en = if end < 0 { s.len() } else { (end as usize).min(s.len()) };
            let mut v = Vec::new();
            crate::emoji::clusters(&s[st..en], &mut v);
            for (i, j) in v {
                spans.push((st + i, st + j, s[st + i..st + j].to_vec()));
            }
        }
        if spans.is_empty() {
            return;
        }
        let (ss, se) = get_sel();
        let p = pal();
        let of = SelectObject(dc, a.font as HGDIOBJ);
        let mut items = Vec::new();
        for (i, j, text) in spans {
            let pt = sm(h, EM_POSFROMCHAR, i, 0);
            if pt == -1 {
                continue;
            }
            let x = (pt & 0xFFFF) as i16 as i32;
            let y = ((pt >> 16) & 0xFFFF) as i16 as i32;
            if y + lh <= y0 || y >= y1 {
                continue;
            }
            let mut sz: SIZE = zeroed();
            GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut sz);
            let selected = ss != se && i >= ss && j <= se;
            let (bg, fg) =
                if selected { (GetSysColor(COLOR_HIGHLIGHT), GetSysColor(COLOR_HIGHLIGHTTEXT)) } else { (p.editor, p.editor_text) };
            items.push(crate::emoji::Item { rect: [x, y - y0, x + sz.cx, y - y0 + lh], text, bg, fg });
        }
        SelectObject(dc, of);
        if !items.is_empty() {
            crate::emoji::draw(dc, [0, 0, w, y1 - y0], [fr.left, fr.top - y0, fr.right, fr.bottom - y0], &items, a.font_px as f32);
        }
    }
}
