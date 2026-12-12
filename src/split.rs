//! Split view: a second editor beside the first, for the files an HTML page links to, or any tab.
//!
//! - Open it with Ctrl+\ (the page's first linked file, else the next tab), Ctrl+click or F12 on a
//!   link (a local file in href or src), a tab's "Open beside", or a file in the strip.
//! - The strip over the panes lists the page and the files it links to. Files on screen are bold,
//!   and the focused one is underlined. Its buttons swap the sides, turn the split (side by side or
//!   one above the other) and close it. The bar between the panes drags; double-click it to even
//!   them up. F6 moves to the other pane.
//! - Follow: with the caret on a class or id in the page, the stylesheet or script beside scrolls to
//!   where it is used and outlines it. From a selector, or from a script's '#id', '.class' or
//!   getElementById('id'), the page scrolls to the element. `onclick="go()"` and `function go`
//!   follow each other the same way. F12 opens the linked file that has it when the one beside doesn't.
//!
//! How: both panes are ordinary EDIT controls with the same subclass, and `a.edit`/`a.cur` always
//! mean the focused pane. A message for the other pane swaps them for as long as it runs (as_pane), so
//! painting, typing help, undo and the journal all work on the right document unchanged. When focus
//! moves to the other pane, the swap stays.
//!
//! Memory: nothing while closed. While open: the second control, the page's linked paths (a few
//! hundred bytes) and the strip's rectangles. Follow and F12 read text in place, or a linked file
//! from disk just long enough to search it.

use super::*;
use crate::markup::{self, Span};
use crate::syntax::{self, Lang};

/// How much of a page or file is read to find links and matches.
const LIMIT: usize = 1 << 20;
const MAX_LINKS: usize = 24;
/// Linked files worth opening in a text editor.
const TEXT_EXT: [&str; 14] = ["html", "htm", "xhtml", "css", "js", "mjs", "cjs", "ts", "json", "webmanifest", "md", "txt", "svg", "xml"];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Item {
    Chip(usize),
    Swap,
    Turn,
    Close,
    Bar,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Target {
    Class(Vec<u16>),
    Id(Vec<u16>),
    Func(Vec<u16>),
    /// a link's value, in the focused document
    Link(Span),
}

pub struct Split {
    /// The other pane's EDIT (null: no split) and the document it shows.
    pub h: HWND,
    pub doc: usize,
    /// The other pane's outlined tag pair (see markup.rs); trades places with `a.tag_pair`.
    pub tag_pair: Option<markup::Pair>,
    // A repaint in one pane must not evict the other pane's findings.
    pub diagnostic_marks: Option<diagnostics::InlineMarks>,
    /// switch_to is filling the other pane: it leaves the title, status and previews alone.
    pub busy: bool,
    /// Share of the editor area for the left (or top) pane, per mille.
    pub ratio: u32,
    pub stacked: bool,
    /// The EDIT on the left (or top).
    left: HWND,
    depth: u32,
    close_pending: bool,
    drag: bool,
    hover: Option<Item>,
    area: RECT,
    links: Vec<Vec<u16>>,
    links_key: (u64, u32),
    chip_rects: Vec<RECT>,
    /// Where follow found the caret's class, id or function: (pane, start, length).
    mark: Option<(HWND, usize, usize)>,
    /// What follow last looked for, and in which version of the other document.
    last: Option<(Option<Target>, (u64, u32))>,
    following: bool,
    /// A Ctrl+clicked link, opened once the click is over.
    pending: Option<Vec<u16>>,
}

impl Split {
    pub const fn new() -> Split {
        Split {
            h: null_mut(),
            doc: usize::MAX,
            tag_pair: None,
            diagnostic_marks: None,
            busy: false,
            ratio: 500,
            stacked: false,
            left: null_mut(),
            depth: 0,
            close_pending: false,
            drag: false,
            hover: None,
            area: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            links: Vec::new(),
            links_key: (0, 0),
            chip_rects: Vec::new(),
            mark: None,
            last: None,
            following: false,
            pending: None,
        }
    }
}

fn sp() -> &'static mut Split {
    &mut app().split
}

pub fn is_open() -> bool {
    !sp().h.is_null()
}

/// Is tab `i` on screen in the other pane?
pub fn shows(i: usize) -> bool {
    is_open() && sp().doc == i
}

fn other_doc() -> Option<usize> {
    let s = sp();
    (is_open() && s.doc < app().docs.len()).then_some(s.doc)
}

// ---- the two panes ------------------------------------------------------------------------------------

/// The other pane becomes the active one, and the active one the other.
fn swap() {
    let a = app();
    core::mem::swap(&mut a.edit, &mut a.split.h);
    core::mem::swap(&mut a.cur, &mut a.split.doc);
    core::mem::swap(&mut a.diagnostic_marks, &mut a.split.diagnostic_marks);
    core::mem::swap(&mut a.tag_pair, &mut a.split.tag_pair);
}

/// Run `f` with editor `h` as the active one: everything that works on `a.edit`/`a.cur` then works on
/// the pane the message is for.
pub fn as_pane<R>(h: HWND, f: impl FnOnce() -> R) -> R {
    let a = app();
    if h.is_null() || a.split.h != h {
        return f();
    }
    swap();
    a.split.depth += 1;
    let r = f();
    a.split.depth -= 1;
    swap();
    if a.split.depth == 0 {
        settle();
    }
    r
}

/// After a message for the other pane: if it took the focus, it is the active pane from now on.
fn settle() {
    let a = app();
    if a.split.close_pending {
        a.split.close_pending = false;
        close();
        return;
    }
    if !a.split.h.is_null() && unsafe { GetFocus() } == a.split.h {
        swap();
        activated();
    }
}

/// The focused pane changed: the title, tabs, status bar and previews follow it.
fn activated() {
    let a = app();
    autoedit::forget();
    a.last_pos = (usize::MAX, 0);
    ensure_tab_visible(a.cur);
    update_title();
    update_pos();
    invalidate_status();
    home::refresh(true);
    mdview::on_switch();
    webpane::on_switch();
    sp().last = None;
    invalidate();
}

/// Code is running with the other pane as the active editor (as_pane): the title, status bar and
/// previews are the focused pane's, and stay as they are.
pub fn inner() -> bool {
    sp().depth > 0
}

/// A message for the pane that doesn't have the focus (painting, scrolling it from follow): the status
/// bar and previews stay with the focused one.
pub fn passive() -> bool {
    sp().depth > 0 && unsafe { GetFocus() } != app().edit
}

/// Move to the other pane (F6, or a tab that is on screen there).
pub fn focus_other() {
    let a = app();
    if !is_open() {
        return;
    }
    let target = a.split.h;
    // Only move the keyboard focus when the window has it: in a window that isn't active, SetFocus would
    // activate it (and could take the foreground from whatever the user is doing).
    if unsafe { !GetFocus().is_null() } {
        unsafe { SetFocus(target) };
    }
    // the focus didn't move (the window isn't active): it is the active pane all the same, and gets the
    // focus when the window does
    if a.split.depth == 0 && a.split.h == target {
        swap();
        activated();
    }
}

/// Show tab `j` in the other pane, opening the split if it isn't.
pub fn show(j: usize) {
    let a = app();
    if j >= a.docs.len() || j == a.cur || shows(j) {
        return;
    }
    if a.split.h.is_null() {
        let h = create_edit(a.hwnd);
        style_edit(h);
        a.split.h = h;
        a.split.doc = usize::MAX;
        a.split.tag_pair = None;
        a.split.left = a.edit;
    }
    let h = a.split.h;
    a.split.busy = true;
    as_pane(h, || switch_to(j));
    a.split.busy = false;
    let s = sp();
    s.mark = None;
    s.last = None;
    layout();
    invalidate_tabs();
    update_title();
    follow();
    watch::check(j);
}

/// Close the split; the focused pane stays and the other one's document goes back to being a tab.
pub fn close() {
    let a = app();
    if a.split.h.is_null() {
        return;
    }
    if a.split.depth > 0 {
        a.split.close_pending = true;
        return;
    }
    let (h, i) = (a.split.h, a.split.doc);
    unsafe {
        let raw = |m: u32, wp: usize, lp: isize| CallWindowProcW(a.edit_proc, h, m, wp, lp);
        if i < a.docs.len() {
            let (mut ss, mut se) = (0u32, 0u32);
            raw(EM_GETSEL, &mut ss as *mut u32 as usize, &mut se as *mut u32 as isize);
            let first = raw(EM_GETFIRSTVISIBLELINE, 0, 0) as usize;
            let modified = raw(EM_GETMODIFY, 0, 0) != 0;
            let buf = raw(EM_GETHANDLE, 0, 0) as HLOCAL;
            let dummy = LocalAlloc(LMEM_MOVEABLE | LMEM_ZEROINIT, 2);
            raw(EM_SETHANDLE, dummy as usize, 0);
            let d = &mut a.docs[i];
            d.sel = (ss as usize, se as usize);
            d.first_line = first;
            d.modified = modified;
            d.buf = buf;
        }
        let s = &mut a.split;
        s.h = null_mut();
        s.doc = usize::MAX;
        s.tag_pair = None;
        s.diagnostic_marks = None;
        s.left = null_mut();
        s.mark = None;
        s.last = None;
        s.links = Vec::new();
        s.links_key = (0, 0);
        s.chip_rects = Vec::new();
        s.hover = None;
        s.drag = false;
        DestroyWindow(h);
    }
    layout();
    invalidate_tabs();
    trim_ws();
}

pub fn toggle() {
    if is_open() {
        close();
        return;
    }
    let a = app();
    refresh_links_for(Some(a.cur));
    if let Some(p) = sp().links.first().cloned() {
        open_beside(&p);
    } else if a.docs.len() > 1 {
        show(if a.cur + 1 < a.docs.len() { a.cur + 1 } else { a.cur - 1 });
    } else {
        report(false, "Split view shows a second tab, or a file this page links to".into());
    }
}

/// The left and right panes trade places.
fn swap_sides() {
    let a = app();
    let s = sp();
    s.left = if s.left == a.edit { s.h } else { a.edit };
    layout();
}

/// Tab `from` moved to `to` (a drag in the tab strip): the other pane keeps its document.
pub fn moved(from: usize, to: usize) {
    let d = &mut sp().doc;
    if *d == usize::MAX {
        return;
    }
    if *d == from {
        *d = to;
    } else {
        if from < *d {
            *d -= 1;
        }
        if to <= *d {
            *d += 1;
        }
    }
}

/// Tab `i` is about to be removed.
pub fn removing(i: usize) {
    let a = app();
    if !is_open() {
        return;
    }
    if i == a.cur {
        // the other pane's document stays on screen
        focus_other();
    }
    if a.split.doc == i {
        close();
    }
}

/// Tab `i` was removed.
pub fn removed(i: usize) {
    let d = &mut sp().doc;
    if *d != usize::MAX && *d > i {
        *d -= 1;
    }
}

/// Word wrap made a fresh control (`old` became `new`).
pub fn replaced(old: HWND, new: HWND) {
    let s = sp();
    if s.left == old {
        s.left = new;
    }
    if s.mark.is_some_and(|(h, _, _)| h == old) {
        s.mark = None;
    }
}

/// The focused pane shows another tab: the strip and what follow found are out of date.
pub fn on_switch() {
    let a = app();
    let s = sp();
    if !is_open() {
        return;
    }
    if s.mark.is_some_and(|(h, _, _)| h == a.edit) {
        s.mark = None;
    }
    s.last = None;
    invalidate();
    follow();
}

/// Open `path` in the other pane (from its tab if it has one).
pub fn open_beside(path: &[u16]) {
    let a = app();
    let j = match a.docs.iter().position(|d| eq_path(&d.path, path)) {
        Some(j) => j,
        None => {
            let mut d = Doc::new(null_mut());
            d.path = path.to_vec();
            d.lazy = true;
            a.docs.push(d);
            add_recent(path);
            session::save_index();
            a.docs.len() - 1
        }
    };
    pick_doc(j);
}

/// Bring tab `j` on screen without covering the page: it goes in whichever pane doesn't show the page.
fn pick_doc(j: usize) {
    let a = app();
    if j == a.cur {
        return;
    }
    if shows(j) {
        focus_other();
        return;
    }
    let page = page_doc();
    if !is_open() || page.is_none() || page == Some(a.cur) {
        show(j);
    } else {
        switch_to(j); // the page is beside: this pane takes the file
        sp().last = None;
        invalidate();
        follow();
    }
}

// ---- layout and painting ------------------------------------------------------------------------------

fn strip_h() -> i32 {
    app().ui_h + scale(14)
}

/// The strip, the left (or top) pane, the bar, and the right (or bottom) pane.
fn geometry(area: RECT) -> (RECT, RECT, RECT, RECT) {
    let s = sp();
    let strip = RECT { bottom: (area.top + strip_h()).min(area.bottom), ..area };
    let body = RECT { top: strip.bottom, ..area };
    let bw = scale(6);
    if s.stacked {
        let n = (body.bottom - body.top - bw).max(0);
        let a = (n as i64 * s.ratio as i64 / 1000) as i32;
        let first = RECT { bottom: body.top + a, ..body };
        let bar = RECT { top: first.bottom, bottom: first.bottom + bw, ..body };
        (strip, first, bar, RECT { top: bar.bottom, ..body })
    } else {
        let n = (body.right - body.left - bw).max(0);
        let a = (n as i64 * s.ratio as i64 / 1000) as i32;
        let first = RECT { right: body.left + a, ..body };
        let bar = RECT { left: first.right, right: first.right + bw, ..body };
        (strip, first, bar, RECT { left: bar.right, ..body })
    }
}

/// Lay the panes out in `area` (the editor's space).
pub fn place(area: RECT) {
    let a = app();
    let s = sp();
    s.area = area;
    let (_, r1, _, r2) = geometry(area);
    let other = if s.left == a.edit { s.h } else { a.edit };
    let fl = scale(2);
    for (h, r) in [(s.left, r1), (other, r2)] {
        unsafe { MoveWindow(h, r.left, r.top + fl, (r.right - r.left).max(0), (r.bottom - r.top - fl).max(0), 1) };
    }
}

fn invalidate() {
    if is_open() {
        unsafe { InvalidateRect(app().hwnd, &sp().area, 0) };
    }
}

/// The strip, the bar and the line over the focused pane (the main window's WM_PAINT).
pub fn paint(dc: HDC) {
    if !is_open() {
        return;
    }
    let a = app();
    let s = sp();
    let p = pal();
    let (strip, r1, bar, r2) = geometry(s.area);
    buffered(dc, &strip, |d| paint_strip(d, &strip));
    fill(dc, &bar, p.chrome);
    let t = scale(1).max(1);
    let line = if s.stacked {
        let m = (bar.top + bar.bottom) / 2;
        RECT { top: m, bottom: m + t, ..bar }
    } else {
        let m = (bar.left + bar.right) / 2;
        RECT { left: m, right: m + t, ..bar }
    };
    fill(dc, &line, if s.drag || s.hover == Some(Item::Bar) { p.accent } else { p.border });
    let fl = scale(2);
    let other = if s.left == a.edit { s.h } else { a.edit };
    for (r, h) in [(r1, s.left), (r2, other)] {
        fill(dc, &RECT { bottom: r.top + fl, ..r }, if h == a.edit { p.accent } else { p.editor });
    }
}

struct Chip {
    doc: Option<usize>,
    path: Vec<u16>,
    label: String,
}

/// What the strip lists: the page, the files it links to, then whatever else is on screen.
fn chips() -> Vec<Chip> {
    let a = app();
    refresh_links_for(page_doc());
    let mut v: Vec<Chip> = Vec::new();
    if let Some(pg) = page_doc() {
        v.push(Chip { doc: Some(pg), path: a.docs[pg].path.clone(), label: doc_title(pg) });
        for l in &sp().links {
            v.push(Chip { doc: a.docs.iter().position(|d| eq_path(&d.path, l)), path: l.clone(), label: file_name(l) });
        }
    }
    for i in [a.cur, sp().doc] {
        if i < a.docs.len() && !v.iter().any(|c| c.doc == Some(i)) {
            v.push(Chip { doc: Some(i), path: a.docs[i].path.clone(), label: doc_title(i) });
        }
    }
    v
}

fn buttons(strip: &RECT) -> [(Item, RECT); 3] {
    let bw = scale(30);
    let l = strip.right - 3 * bw - scale(4);
    let r = |k: i32| RECT { left: l + k * bw, right: l + (k + 1) * bw, top: strip.top + scale(3), bottom: strip.bottom - scale(3) };
    [(Item::Swap, r(0)), (Item::Turn, r(1)), (Item::Close, r(2))]
}

fn paint_strip(dc: HDC, rc: &RECT) {
    let a = app();
    let p = pal();
    fill(dc, rc, p.chrome);
    fill(dc, &RECT { top: rc.bottom - 1, ..*rc }, p.border);
    let btns = buttons(rc);
    for (it, r) in &btns {
        if sp().hover == Some(*it) {
            round(dc, r, p.hover, p.hover, scale(6));
        }
        icon(dc, *it, r, p.text);
    }
    let limit = btns[0].1.left - scale(6);
    let chips = chips();
    let other = other_doc();
    let pad = scale(10);
    let mut x = rc.left + scale(6);
    let mut rects = Vec::with_capacity(chips.len());
    for (k, c) in chips.iter().enumerate() {
        let here = c.doc == Some(a.cur);
        let beside = c.doc.is_some() && c.doc == other;
        let font = if here || beside { a.ui_bold } else { a.ui_font };
        let tw = text_width(dc, &c.label, font);
        let r = RECT { left: x, right: (x + tw + 2 * pad).min(limit), top: rc.top + scale(4), bottom: rc.bottom - scale(4) };
        if r.right - r.left < 2 * pad + scale(12) {
            break;
        }
        if sp().hover == Some(Item::Chip(k)) {
            round(dc, &r, p.hover, p.hover, scale(6));
        }
        let tr = RECT { left: r.left + pad, right: r.right - pad, ..r };
        text_out(dc, &c.label, &tr, if here || beside { p.text } else { p.dim }, font, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        if here {
            fill(dc, &RECT { top: r.bottom - scale(2), ..tr }, p.accent);
        }
        rects.push(r);
        x = r.right + scale(2);
        // the page, then what it links to
        if k == 0 && chips.len() > 1 && page_doc().is_some() && !sp().links.is_empty() {
            let g = RECT { left: x, right: x + scale(14), ..r };
            glyph(dc, G_RIGHT, &g, p.dim, true);
            x = g.right + scale(2);
        }
    }
    sp().chip_rects = rects;
}

/// The strip's buttons, drawn as strokes like the other UI symbols.
fn icon(dc: HDC, it: Item, rc: &RECT, color: COLORREF) {
    if it == Item::Close {
        glyph(dc, G_CLOSE, rc, color, true);
        return;
    }
    let s = scale(5).max(3);
    let (cx, cy) = ((rc.left + rc.right) / 2, (rc.top + rc.bottom) / 2);
    let pt = |x: i32, y: i32| POINT { x, y };
    let stacked = sp().stacked;
    let lines: Vec<Vec<POINT>> = match it {
        // two arrows, one each way, along the split
        Item::Swap if !stacked => vec![
            vec![pt(cx - s, cy - s / 2 - 1), pt(cx + s, cy - s / 2 - 1)],
            vec![pt(cx + s - 3, cy - s / 2 - 4), pt(cx + s, cy - s / 2 - 1), pt(cx + s - 3, cy - s / 2 + 2)],
            vec![pt(cx + s, cy + s / 2 + 1), pt(cx - s, cy + s / 2 + 1)],
            vec![pt(cx - s + 3, cy + s / 2 - 2), pt(cx - s, cy + s / 2 + 1), pt(cx - s + 3, cy + s / 2 + 4)],
        ],
        Item::Swap => vec![
            vec![pt(cx - s / 2 - 1, cy + s), pt(cx - s / 2 - 1, cy - s)],
            vec![pt(cx - s / 2 - 4, cy - s + 3), pt(cx - s / 2 - 1, cy - s), pt(cx - s / 2 + 2, cy - s + 3)],
            vec![pt(cx + s / 2 + 1, cy - s), pt(cx + s / 2 + 1, cy + s)],
            vec![pt(cx + s / 2 - 2, cy + s - 3), pt(cx + s / 2 + 1, cy + s), pt(cx + s / 2 + 4, cy + s - 3)],
        ],
        // a window split the other way: what the button turns it into
        _ => {
            let r = vec![pt(cx - s, cy - s), pt(cx + s, cy - s), pt(cx + s, cy + s), pt(cx - s, cy + s), pt(cx - s, cy - s)];
            let d = if stacked { vec![pt(cx, cy - s), pt(cx, cy + s)] } else { vec![pt(cx - s, cy), pt(cx + s, cy)] };
            vec![r, d]
        }
    };
    unsafe {
        let pen = CreatePen(PS_SOLID, scale(1).max(1), color);
        let old = SelectObject(dc, pen as HGDIOBJ);
        for l in &lines {
            Polyline(dc, l.as_ptr(), l.len() as i32);
            let e = l[l.len() - 1];
            SetPixelV(dc, e.x, e.y, color);
        }
        SelectObject(dc, old);
        DeleteObject(pen as HGDIOBJ);
    }
}

fn hit(x: i32, y: i32) -> Option<Item> {
    if !is_open() {
        return None;
    }
    let s = sp();
    let (strip, _, bar, _) = geometry(s.area);
    if pt_in(&bar, x, y) {
        return Some(Item::Bar);
    }
    if !pt_in(&strip, x, y) {
        return None;
    }
    if let Some((it, _)) = buttons(&strip).into_iter().find(|(_, r)| pt_in(r, x, y)) {
        return Some(it);
    }
    s.chip_rects.iter().position(|r| pt_in(r, x, y)).map(Item::Chip)
}

/// Mouse messages over the strip and the bar. True when they were ours.
pub fn mouse(m: u32, x: i32, y: i32) -> bool {
    let a = app();
    if !is_open() || a.drag.is_some() {
        return false;
    }
    let s = sp();
    match m {
        WM_MOUSEMOVE => {
            if s.drag {
                let (strip, ..) = geometry(s.area);
                let body = RECT { top: strip.bottom, ..s.area };
                let bw = scale(6);
                let (pos, len) = if s.stacked { (y - body.top, body.bottom - body.top) } else { (x - body.left, body.right - body.left) };
                let r = (((pos - bw / 2) as i64 * 1000) / (len - bw).max(1) as i64).clamp(120, 880) as u32;
                if r != s.ratio {
                    s.ratio = r;
                    place(s.area);
                    invalidate();
                    unsafe { UpdateWindow(a.hwnd) };
                }
                return true;
            }
            let h = hit(x, y);
            if h != s.hover {
                s.hover = h;
                invalidate();
            }
            if h.is_some() && !a.tracking {
                a.tracking = true;
                track_leave(a.hwnd);
            }
            h.is_some()
        }
        WM_MOUSELEAVE => {
            if s.hover.take().is_some() {
                invalidate();
            }
            false
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => match hit(x, y) {
            Some(Item::Bar) if m == WM_LBUTTONDBLCLK => {
                s.ratio = 500;
                layout();
                save_settings();
                true
            }
            Some(Item::Bar) => {
                s.drag = true;
                unsafe { SetCapture(a.hwnd) };
                invalidate();
                true
            }
            Some(Item::Chip(k)) => {
                let c = chips();
                if let Some(c) = c.get(k) {
                    match c.doc {
                        Some(j) => pick_doc(j),
                        None => open_beside(&c.path.clone()),
                    }
                }
                true
            }
            Some(Item::Swap) => {
                swap_sides();
                true
            }
            Some(Item::Turn) => {
                s.stacked = !s.stacked;
                layout();
                save_settings();
                true
            }
            Some(Item::Close) => {
                close();
                true
            }
            None => false,
        },
        WM_LBUTTONUP if s.drag => {
            s.drag = false;
            unsafe { ReleaseCapture() };
            invalidate();
            save_settings();
            true
        }
        WM_CAPTURECHANGED => {
            if s.drag {
                s.drag = false;
                invalidate();
            }
            false
        }
        _ => false,
    }
}

/// WM_SETCURSOR over the bar: the resize arrows. True when it set the cursor.
pub fn cursor() -> bool {
    let a = app();
    if !is_open() {
        return false;
    }
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
        ScreenToClient(a.hwnd, &mut pt);
    }
    if sp().drag || hit(pt.x, pt.y) == Some(Item::Bar) {
        unsafe { SetCursor(LoadCursorW(null_mut(), if sp().stacked { IDC_SIZENS } else { IDC_SIZEWE })) };
        return true;
    }
    false
}

// ---- links ----------------------------------------------------------------------------------------------

/// The HTML page on screen (the focused one first), if there is one.
fn page_doc() -> Option<usize> {
    let a = app();
    [a.cur, sp().doc].into_iter().find(|&i| i < a.docs.len() && syntax::lang_of(i) == Lang::Html && syntax::markup(i) == Some(false))
}

fn refresh_links_for(page: Option<usize>) {
    let a = app();
    let s = sp();
    let Some(pg) = page.filter(|&i| i < a.docs.len() && syntax::lang_of(i) == Lang::Html) else {
        s.links = Vec::new();
        s.links_key = (0, 0);
        return;
    };
    let key = (a.docs[pg].sid, a.docs[pg].rev);
    if key == s.links_key {
        return;
    }
    s.links_key = key;
    let dir = dir_of(&a.docs[pg].path);
    s.links = match doc_text(pg) {
        Some(t) => page_links(t.s(), &dir),
        None => Vec::new(),
    };
}

fn dir_of(path: &[u16]) -> Vec<u16> {
    let e = path.iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16).unwrap_or(0);
    path[..e].to_vec()
}

fn named(s: &[u16], n: Span, w: &str) -> bool {
    n.1 == w.len() && w.bytes().enumerate().all(|(k, b)| s[n.0 + k] | 0x20 == b as u16)
}

/// The local text files a page links to: stylesheets and other <link>s, scripts, frames, and pages
/// and files its <a> links point at. Only those that exist.
pub fn page_links(s: &[u16], dir: &[u16]) -> Vec<Vec<u16>> {
    let mut v: Vec<Vec<u16>> = Vec::new();
    if dir.is_empty() {
        return v;
    }
    for t in (markup::Tags { s, i: 0, stop: s.len().min(LIMIT), raw: None }) {
        if t.close {
            continue;
        }
        let attr = if named(s, t.name, "link") || named(s, t.name, "a") {
            "href"
        } else if named(s, t.name, "script") || named(s, t.name, "iframe") {
            "src"
        } else {
            continue;
        };
        let Some((vs, ve, _)) = crate::format::attr_value(s, t.start, t.end, attr) else { continue };
        let Some(p) = resolve(dir, &s[vs..ve]) else { continue };
        if !v.iter().any(|x| eq_path(x, &p)) {
            v.push(p);
            if v.len() >= MAX_LINKS {
                break;
            }
        }
    }
    v
}

fn pct_decode(v: &str) -> String {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Drop `.` and `..` from a Windows path.
fn normalize(p: &str) -> String {
    let (pre, rest) = if let Some(r) = p.strip_prefix("\\\\") { ("\\\\", r) } else { ("", p) };
    let mut parts: Vec<&str> = Vec::new();
    for seg in rest.split('\\') {
        match seg {
            "" | "." if !parts.is_empty() => {}
            ".." => {
                if parts.len() > 1 {
                    parts.pop();
                }
            }
            x => parts.push(x),
        }
    }
    format!("{pre}{}", parts.join("\\"))
}

fn is_file(p: &str) -> bool {
    let a = unsafe { GetFileAttributesW(w(p).as_ptr()) };
    a != INVALID_FILE_ATTRIBUTES && a & FILE_ATTRIBUTE_DIRECTORY == 0
}

/// A link's value as a local text file next to the page, if it is one.
pub fn resolve(dir: &[u16], v: &[u16]) -> Option<Vec<u16>> {
    let v = String::from_utf16_lossy(v);
    let v = v.trim().split(['?', '#']).next().unwrap_or("");
    if v.is_empty() || v.starts_with("//") || v.len() > 2048 {
        return None;
    }
    // http:, mailto:, data:, javascript: ... (a drive letter is fine)
    if v.find(':').is_some_and(|c| c != 1) {
        return None;
    }
    let v = pct_decode(v).replace('/', "\\");
    let name = v.rsplit('\\').next().unwrap_or("");
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    if !TEXT_EXT.contains(&ext.as_str()) {
        return None;
    }
    let dir = String::from_utf16_lossy(dir);
    let mut cands: Vec<String> = Vec::new();
    if v.as_bytes().get(1) == Some(&b':') {
        cands.push(v.clone());
    } else if let Some(rest) = v.strip_prefix('\\') {
        // from the site's root: the page's folder or one above it
        let mut d = dir.as_str();
        for _ in 0..4 {
            cands.push(format!("{d}\\{rest}"));
            match d.rfind('\\') {
                Some(k) => d = &d[..k],
                None => break,
            }
        }
    } else {
        cands.push(format!("{dir}\\{v}"));
    }
    cands.into_iter().map(|c| normalize(&c)).find(|c| is_file(c)).map(|c| c.encode_utf16().collect())
}

// ---- follow -------------------------------------------------------------------------------------------

fn ident(c: u16) -> bool {
    (c < 128 && ((c as u8).is_ascii_alphanumeric() || c == b'_' as u16 || c == b'-' as u16 || c == b'$' as u16)) || c >= 0x80
}
fn space(c: u16) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0A | 0x0D | 0x0C)
}

/// The run around `c` (inside a..b) of characters that `keep` accepts.
fn run_at(s: &[u16], c: usize, a: usize, b: usize, keep: impl Fn(u16) -> bool) -> Option<Span> {
    let mut x = c.min(b);
    while x > a && keep(s[x - 1]) {
        x -= 1;
    }
    let mut y = c.min(b);
    while y < b && keep(s[y]) {
        y += 1;
    }
    (x < y).then_some((x, y - x))
}

fn html_target(s: &[u16], c: usize) -> Option<Target> {
    let t = markup::tag_around(s, c)?;
    if t.close {
        return None;
    }
    let mut hit = None;
    markup::attrs(s, &t, |n, v| match v {
        Some((vs, ve)) if vs <= c && c <= ve => {
            hit = Some((n, vs, ve));
            false
        }
        _ => true,
    });
    let (n, vs, ve) = hit?;
    let name = String::from_utf16_lossy(&s[n.0..n.0 + n.1]).to_ascii_lowercase();
    let take = |r: Option<Span>| r.map(|(x, l)| s[x..x + l].to_vec());
    match name.as_str() {
        "class" => take(run_at(s, c, vs, ve, |ch| !space(ch))).map(Target::Class),
        "id" | "for" => take(run_at(s, c, vs, ve, |ch| !space(ch))).map(Target::Id),
        "href" | "src" => Some(Target::Link((vs, ve))),
        n if n.starts_with("on") => take(run_at(s, c, vs, ve, ident)).map(Target::Func),
        _ => None,
    }
}

fn css_target(s: &[u16], c: usize) -> Option<Target> {
    let (x, l) = run_at(s, c, c.saturating_sub(256), (c + 256).min(s.len()), ident)?;
    let pre = *s.get(x.checked_sub(1)?)?;
    // a selector is followed by its block; `#fff;` in a declaration isn't
    let next = s[x + l..].iter().take(LIMIT).find(|&&ch| matches!(ch, 0x7B | 0x7D | 0x3B)).copied();
    if next != Some(0x7B) {
        return None;
    }
    let name = s[x..x + l].to_vec();
    match pre {
        0x2E => Some(Target::Class(name)),
        0x23 => Some(Target::Id(name)),
        _ => None,
    }
}

fn js_target(s: &[u16], c: usize) -> Option<Target> {
    let ls = s[..c.min(s.len())].iter().rposition(|&ch| ch == 0x0A).map_or(0, |k| k + 1);
    let le = s[c.min(s.len())..].iter().position(|&ch| ch == 0x0A || ch == 0x0D).map_or(s.len(), |k| c + k);
    let (x, l) = run_at(s, c, ls, le, ident)?;
    // inside a string on this line? (an odd number of one kind of quote before it)
    let mut open: Option<(u16, usize)> = None;
    let mut k = ls;
    while k < x {
        let ch = s[k];
        match open {
            Some((q, _)) if ch == q => open = None,
            Some(_) if ch == 0x5C => k += 1,
            None if matches!(ch, 0x22 | 0x27 | 0x60) => open = Some((ch, k)),
            _ => {}
        }
        k += 1;
    }
    let name = s[x..x + l].to_vec();
    match open {
        Some((_, q)) => {
            let pre = s[x - 1];
            if pre == b'#' as u16 {
                return Some(Target::Id(name));
            }
            if pre == b'.' as u16 {
                return Some(Target::Class(name));
            }
            let before = String::from_utf16_lossy(&s[ls..q]);
            let before = before.trim_end();
            if before.ends_with("getElementById(") {
                Some(Target::Id(name))
            } else if [".add(", ".remove(", ".toggle(", ".contains(", "getElementsByClassName(", ".replace("]
                .iter()
                .any(|e| before.ends_with(e))
            {
                Some(Target::Class(name))
            } else {
                None
            }
        }
        None => {
            let after = s[x + l..le].iter().find(|&&ch| !space(ch)).copied();
            let before = String::from_utf16_lossy(&s[ls..x]);
            (after == Some(b'(' as u16) || before.trim_end().ends_with("function")).then_some(Target::Func(name))
        }
    }
}

/// What the caret in the focused document points at.
fn target_here() -> Option<Target> {
    let a = app();
    if a.cur >= a.docs.len() {
        return None;
    }
    let (ss, se) = get_sel();
    if se > ss + 256 {
        return None;
    }
    let t = Text::get(a.edit);
    let s = t.s();
    if ss > s.len() {
        return None;
    }
    match syntax::lang_of(a.cur) {
        Lang::Html if syntax::markup(a.cur) == Some(false) => html_target(s, ss),
        Lang::Css => css_target(s, ss),
        Lang::Js => js_target(s, ss),
        _ => None,
    }
}

/// Every place `n` appears as a whole word, in order.
fn words<'a>(s: &'a [u16], n: &'a [u16]) -> impl Iterator<Item = usize> + 'a {
    let l = n.len();
    (0..s.len().saturating_sub(l.max(1) - 1)).filter(move |&p| {
        l > 0 && s[p] == n[0] && s[p..p + l] == *n && (p == 0 || !ident(s[p - 1])) && s.get(p + l).is_none_or(|&ch| !ident(ch))
    })
}

/// The first attribute value in the page for which `f` gives a place.
fn in_attrs(s: &[u16], mut f: impl FnMut(&str, Span) -> Option<Span>) -> Option<Span> {
    let mut found = None;
    for t in (markup::Tags { s, i: 0, stop: s.len(), raw: None }) {
        if t.close {
            continue;
        }
        markup::attrs(s, &t, |n, v| {
            if let Some((vs, ve)) = v {
                let name = String::from_utf16_lossy(&s[n.0..n.0 + n.1]).to_ascii_lowercase();
                found = f(&name, (vs, ve));
            }
            found.is_none()
        });
        if found.is_some() {
            break;
        }
    }
    found
}

/// Where `t` is used in another document of language `lang`.
fn find_in(s: &[u16], lang: Lang, t: &Target) -> Option<Span> {
    let s = &s[..s.len().min(LIMIT)];
    let quote = |c: u16| matches!(c, 0x22 | 0x27 | 0x60);
    match (lang, t) {
        (Lang::Html, Target::Class(n)) => in_attrs(s, |name, (vs, ve)| {
            if name != "class" {
                return None;
            }
            let mut k = vs;
            while k < ve {
                while k < ve && space(s[k]) {
                    k += 1;
                }
                let st = k;
                while k < ve && !space(s[k]) {
                    k += 1;
                }
                if s[st..k] == **n {
                    return Some((st, n.len()));
                }
            }
            None
        }),
        (Lang::Html, Target::Id(n)) => in_attrs(s, |name, (vs, ve)| (name == "id" && s[vs..ve] == **n).then_some((vs, n.len()))),
        (Lang::Html, Target::Func(n)) => in_attrs(s, |name, (vs, ve)| {
            if !name.starts_with("on") {
                return None;
            }
            words(&s[vs..ve], n).next().map(|k| (vs + k, n.len()))
        }),
        (Lang::Css, Target::Class(n) | Target::Id(n)) => {
            let pre = if matches!(t, Target::Class(_)) { b'.' } else { b'#' } as u16;
            words(s, n)
                .find(|&p| {
                    p > 0
                        && s[p - 1] == pre
                        && s[p + n.len()..].iter().take(LIMIT).find(|&&ch| matches!(ch, 0x7B | 0x7D | 0x3B)) == Some(&0x7B)
                })
                .map(|p| (p - 1, n.len() + 1))
        }
        (Lang::Js, Target::Id(n) | Target::Class(n)) => {
            let pre = if matches!(t, Target::Class(_)) { b'.' } else { b'#' } as u16;
            words(s, n)
                .find(|&p| {
                    let e = p + n.len();
                    let quoted = p > 0 && quote(s[p - 1]) && s.get(e) == Some(&s[p - 1]);
                    let marked = p > 1 && s[p - 1] == pre && (quote(s[p - 2]) || matches!(s[p - 2], 0x20 | 0x3E | 0x2B | 0x7E | 0x2C));
                    quoted || marked
                })
                .map(|p| (p, n.len()))
        }
        (Lang::Js, Target::Func(n)) => {
            let def = |p: usize| {
                let before = &s[p.saturating_sub(16)..p];
                let b = String::from_utf16_lossy(before);
                let b = b.trim_end();
                let after = s[p + n.len()..].iter().find(|&&ch| !space(ch)).copied();
                b.ends_with("function") || b.ends_with("const") || b.ends_with("let") || b.ends_with("var") || after == Some(b'=' as u16)
            };
            words(s, n).find(|&p| def(p)).or_else(|| words(s, n).next()).map(|p| (p, n.len()))
        }
        _ => None,
    }
}

fn set_mark(new: Option<(HWND, usize, usize)>) {
    let s = sp();
    let old = s.mark;
    if old == new {
        return;
    }
    s.mark = new;
    for (h, p, _) in old.into_iter().chain(new) {
        invalidate_row(h, p);
    }
}

fn invalidate_row(h: HWND, p: usize) {
    if unsafe { IsWindow(h) } == 0 {
        return;
    }
    let pt = sm(h, EM_POSFROMCHAR, p, 0);
    unsafe {
        if pt == -1 {
            InvalidateRect(h, null(), 0);
            return;
        }
        let y = ((pt >> 16) & 0xFFFF) as i16 as i32;
        let mut r: RECT = zeroed();
        GetClientRect(h, &mut r);
        let rr = RECT { top: y, bottom: y + app().line_h.max(1), ..r };
        InvalidateRect(h, &rr, 0);
    }
}

/// Scroll pane `h` so position `p` is on screen, a third of the way down, if it isn't already.
fn reveal(h: HWND, p: usize) {
    let lh = app().line_h.max(1);
    let line = sm(h, EM_LINEFROMCHAR, p, 0);
    let first = sm(h, EM_GETFIRSTVISIBLELINE, 0, 0);
    let mut r: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(h, &mut r) };
    let rows = (r.bottom / lh).max(1) as isize;
    if line < first || line >= first + rows - 1 {
        sm(h, EM_LINESCROLL, 0, line - first - rows / 3);
    }
}

/// The caret moved in the focused pane: show where its class, id or function is in the other pane.
pub fn follow() {
    let a = app();
    let s = sp();
    if !is_open() || s.following || s.depth > 0 {
        return;
    }
    let Some(od) = other_doc() else { return };
    s.following = true;
    let t = target_here();
    let key = (a.docs[od].sid, a.docs[od].rev);
    let same = matches!(&s.last, Some((lt, k)) if *lt == t && *k == key);
    if !same {
        s.last = Some((t.clone(), key));
        let lang = syntax::lang_of(od);
        let found = match &t {
            Some(Target::Link(_)) | None => None,
            Some(t) => doc_text(od).and_then(|tx| find_in(tx.s(), lang, t)),
        };
        set_mark(found.map(|(p, n)| (s.h, p, n)));
        if let Some((p, _)) = found {
            reveal(s.h, p);
        }
    }
    s.following = false;
}

/// The focused document changed: its outline (if follow drew one there) is out of date.
pub fn on_change() {
    let a = app();
    if sp().mark.is_some_and(|(h, _, _)| h == a.edit) {
        set_mark(None);
    }
}

/// Outline what follow found, when painting pane `h` (client rows y0..y1).
pub fn draw_mark(dc: HDC, h: HWND, y0: i32, y1: i32) {
    if let Some((mh, p, n)) = sp().mark
        && mh == h
    {
        markup::outline(dc, h, (p, n), pal().accent, scale(2).max(2) / 2 + 1, y0, y1);
    }
}

/// Ctrl+click in a page: a link to a local text file opens beside, once the click is over (the open
/// sends the other pane its own messages, which mustn't run inside this one's).
pub fn click_link(lp: LPARAM) {
    let a = app();
    if a.cur >= a.docs.len() || syntax::lang_of(a.cur) != Lang::Html {
        return;
    }
    if let Some(p) = char_under(lp).and_then(|(i, _, _)| link_path(i)) {
        sp().pending = Some(p);
        unsafe { PostMessageW(a.hwnd, WM_COMMAND, ID_BESIDE as usize, 0) };
    }
}

pub fn open_pending() {
    if let Some(p) = sp().pending.take() {
        open_beside(&p);
    }
}

/// Ctrl went down or up over pane `h`: the pointer turns into a hand over a link, or back.
pub fn ctrl_changed(h: HWND) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        if WindowFromPoint(pt) == h {
            SendMessageW(h, WM_SETCURSOR, h as usize, (HTCLIENT | (WM_MOUSEMOVE << 16)) as isize);
        }
    }
}

/// The local file the link at position `i` of the focused page points to.
fn link_path(i: usize) -> Option<Vec<u16>> {
    let a = app();
    let dir = dir_of(&a.docs[a.cur].path);
    let t = Text::get(a.edit);
    let s = t.s();
    match html_target(s, i)? {
        Target::Link((vs, ve)) => resolve(&dir, &s[vs..ve]),
        _ => None,
    }
}

/// Ctrl held over a link to a local file: the hand cursor. True when it set it.
pub fn link_cursor() -> bool {
    let a = app();
    if a.cur >= a.docs.len() || syntax::lang_of(a.cur) != Lang::Html || unsafe { GetKeyState(VK_CONTROL as i32) } >= 0 {
        return false;
    }
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
        ScreenToClient(a.edit, &mut pt);
    }
    let lp = ((pt.y as u16 as isize) << 16) | pt.x as u16 as isize;
    let on = char_under(lp).and_then(|(i, _, _)| link_path(i)).is_some();
    if on {
        unsafe { SetCursor(LoadCursorW(null_mut(), IDC_HAND)) };
    }
    on
}

/// F12: open the link under the caret beside, or find its class, id or function: beside first, then in
/// the files the page links to.
pub fn go_definition() {
    let a = app();
    let Some(t) = target_here() else {
        report(false, "F12 works on a link, a class, an id or a function name".into());
        return;
    };
    if let Target::Link(_) = t {
        let (ss, _) = get_sel();
        match link_path(ss) {
            Some(p) => open_beside(&p),
            None => report(false, "That link isn't a text file next to this page".into()),
        }
        return;
    }
    if let Some(od) = other_doc() {
        let hit = doc_text(od).and_then(|tx| find_in(tx.s(), syntax::lang_of(od), &t));
        if hit.is_some() {
            sp().last = None;
            follow();
            return;
        }
    }
    refresh_links_for(page_doc());
    for l in sp().links.clone() {
        let ext = String::from_utf16_lossy(&l).rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        let lang = match ext.as_str() {
            "css" => Lang::Css,
            "js" | "mjs" | "cjs" | "ts" => Lang::Js,
            "html" | "htm" | "xhtml" => Lang::Html,
            _ => continue,
        };
        // an open tab is read where it is; a file on disk only for this search
        let hit = match a.docs.iter().position(|d| eq_path(&d.path, &l)).and_then(doc_text) {
            Some(tx) => find_in(tx.s(), lang, &t).is_some(),
            None => {
                let Ok(bytes) = std::fs::read(String::from_utf16_lossy(&l)) else { continue };
                let n = bytes.len().min(LIMIT * 2);
                let text: Vec<u16> = String::from_utf8_lossy(&bytes[..n]).encode_utf16().collect();
                find_in(&text, lang, &t).is_some()
            }
        };
        if hit {
            open_beside(&l);
            return;
        }
    }
    report(false, "Not found beside or in the files this page links to".into());
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn at(s: &str) -> (Vec<u16>, usize) {
        (u(&s.replace('|', "")), s.find('|').unwrap())
    }
    fn name(t: Option<Target>) -> String {
        match t {
            Some(Target::Class(n)) => format!("class {}", String::from_utf16_lossy(&n)),
            Some(Target::Id(n)) => format!("id {}", String::from_utf16_lossy(&n)),
            Some(Target::Func(n)) => format!("func {}", String::from_utf16_lossy(&n)),
            Some(Target::Link(_)) => "link".into(),
            None => "none".into(),
        }
    }
    #[test]
    fn targets() {
        let (s, c) = at("<div class=\"card wi|de\" id=main>");
        assert_eq!(name(html_target(&s, c)), "class wide");
        let (s, c) = at("<div class=\"card\" id=ma|in>");
        assert_eq!(name(html_target(&s, c)), "id main");
        let (s, c) = at("<button onclick=\"sa|ve(1)\">");
        assert_eq!(name(html_target(&s, c)), "func save");
        let (s, c) = at("<link rel=stylesheet href=\"st|yle.css\">");
        assert_eq!(name(html_target(&s, c)), "link");
        let (s, c) = at(".card > .ti|tle:hover { color: #fff; }");
        assert_eq!(name(css_target(&s, c)), "class title");
        let (s, c) = at("a { color: #f|ff; }");
        assert_eq!(name(css_target(&s, c)), "none");
        let (s, c) = at("document.getElementById('ma|in').classList.add(\"wide\")");
        assert_eq!(name(js_target(&s, c)), "id main");
        let (s, c) = at("el.classList.add(\"wi|de\")");
        assert_eq!(name(js_target(&s, c)), "class wide");
        let (s, c) = at("document.querySelector('.ca|rd')");
        assert_eq!(name(js_target(&s, c)), "class card");
        let (s, c) = at("function sa|ve(n) {}");
        assert_eq!(name(js_target(&s, c)), "func save");
    }
    #[test]
    fn finding() {
        // where `pat` starts in `s`, plus `k`
        let pos = |s: &str, pat: &str, k: usize| s.find(pat).unwrap() + k;
        let p = "<div class=\"card wide\" id=\"main\"><button onclick=\"save(1)\">x</button></div>";
        let page = u(p);
        assert_eq!(find_in(&page, Lang::Html, &Target::Class(u("wide"))), Some((pos(p, "wide", 0), 4)));
        assert_eq!(find_in(&page, Lang::Html, &Target::Id(u("main"))), Some((pos(p, "main", 0), 4)));
        assert_eq!(find_in(&page, Lang::Html, &Target::Func(u("save"))), Some((pos(p, "save", 0), 4)));
        assert_eq!(find_in(&page, Lang::Html, &Target::Class(u("car"))), None);
        let c = "a { color: #main; }\n.cards {}\n.card:hover, #main { x: y }";
        let css = u(c);
        assert_eq!(find_in(&css, Lang::Css, &Target::Class(u("card"))), Some((pos(c, ".card:", 0), 5)));
        assert_eq!(find_in(&css, Lang::Css, &Target::Id(u("main"))), Some((pos(c, "#main {", 0), 5)));
        let j = "const main = 1;\nfunction save() {}\nel.querySelector('.card')\ndocument.getElementById(\"main\")";
        let js = u(j);
        assert_eq!(find_in(&js, Lang::Js, &Target::Func(u("save"))), Some((pos(j, "save", 0), 4)));
        assert_eq!(find_in(&js, Lang::Js, &Target::Class(u("card"))), Some((pos(j, "card", 0), 4)));
        assert_eq!(find_in(&js, Lang::Js, &Target::Id(u("main"))), Some((pos(j, "\"main", 1), 4)));
    }
    #[test]
    fn paths() {
        assert_eq!(normalize("C:\\a\\b\\..\\c\\.\\d.css"), "C:\\a\\c\\d.css");
        assert_eq!(normalize("\\\\srv\\share\\x\\..\\y.js"), "\\\\srv\\share\\y.js");
        assert_eq!(pct_decode("my%20file.css"), "my file.css");
        assert_eq!(pct_decode("a%zé%"), "a%zé%");
        assert!(resolve(&u("C:\\x"), &u("https://a.com/s.css")).is_none());
        assert!(resolve(&u("C:\\x"), &u("mailto:a@b.c")).is_none());
        assert!(resolve(&u("C:\\x"), &u("img.png")).is_none());
    }
}
