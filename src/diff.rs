//! Two texts side by side, with what differs between them marked: for Version history (a version
//! against the text as it is now, or against the version before it) and for File > Compare with (a
//! tab against another tab, or against its file on disk).
//!
//! The lines are matched up in two steps. Lines that occur just once in each text are sure signposts:
//! the longest run of them that keeps its order pins the two texts together (the "patience" method).
//! Between two signposts the lines are few, and Myers' method finds the fewest lines to add and remove.
//! If two stretches have next to nothing in common that search is given up, and they are shown as one
//! stretch replaced by the other.
//!
//! Nothing here stays in memory: the comparison lives as long as its window.

use super::*;
use std::collections::BTreeMap;
use windows_sys::Win32::UI::Controls::SetScrollInfo;

const NONE: u32 = u32::MAX;
/// How many lines two stretches may differ by and still be matched up line by line.
const MAX_D: usize = 1200;
/// No more of a line than this is drawn.
const MAX_DRAW: usize = 1000;
/// Lines shown above a change that is jumped to.
const CONTEXT: i32 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Same,
    /// A line on the left that became the line on the right.
    Changed,
    /// Only on the left.
    Removed,
    /// Only on the right.
    Added,
}

/// One row of the comparison: a line of the left text, of the right text, or of both (line numbers
/// from 0; `NONE` for the side that has nothing here).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Row {
    pub kind: Kind,
    pub l: u32,
    pub r: u32,
}

/// Where the lines of `t` start and end (without their breaks).
pub fn spans(t: &[u16]) -> Vec<(u32, u32)> {
    let mut v = Vec::new();
    let mut a = 0;
    for (i, &c) in t.iter().enumerate() {
        if c == LF {
            let e = if i > a && t[i - 1] == CR { i - 1 } else { i };
            v.push((a as u32, e as u32));
            a = i + 1;
        }
    }
    v.push((a as u32, t.len() as u32));
    v
}

// ---- matching the lines up -----------------------------------------------------------------------------

/// Where diagonal `k` gets to in a round of Myers' search, from where its neighbours got to in the round
/// before: by a line of `b` put in (down, from `k + 1`) or a line of `a` left out (right, from `k - 1`),
/// whichever gets further. Gives how far along `a` that is, and whether it was the step down.
fn reach(above: i32, below: i32, k: isize, n: usize, m: usize) -> Option<(usize, bool)> {
    let down = (above >= 0 && above as isize - k <= m as isize).then_some(above as usize);
    let right = (below >= 0 && (below as usize) < n).then(|| below as usize + 1);
    match (down, right) {
        (Some(d), Some(r)) => Some(if d >= r { (d, true) } else { (r, false) }),
        (Some(d), None) => Some((d, true)),
        (None, Some(r)) => Some((r, false)),
        (None, None) => None,
    }
}

/// Myers' method: the lines `a` and `b` have in common, when as few as can be are left out and put in,
/// as runs (first in `a`, first in `b`, how many), added to `out` with `at` added to where they are.
/// Gives up, adding nothing, if more than `max_d` lines would have to go and come.
fn myers(a: &[u32], b: &[u32], at: (u32, u32), max_d: usize, out: &mut Vec<(u32, u32, u32)>) {
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return;
    }
    let dmax = (n + m).min(max_d);
    let off = dmax + 1;
    let mut v = vec![-1i32; 2 * dmax + 3];
    v[off + 1] = 0;
    // what `v` was before each round, to walk the way back
    let mut trace: Vec<Vec<i32>> = Vec::new();
    let mut done = None;
    'search: for d in 0..=dmax {
        trace.push(v[off - d - 1..=off + d + 1].to_vec());
        let mut k = -(d as isize);
        while k <= d as isize {
            let ki = (off as isize + k) as usize;
            match reach(v[ki + 1], v[ki - 1], k, n, m) {
                Some((mut x, _)) => {
                    let mut y = (x as isize - k) as usize;
                    while x < n && y < m && a[x] == b[y] {
                        x += 1;
                        y += 1;
                    }
                    v[ki] = x as i32;
                    if x >= n && y >= m {
                        done = Some(d);
                        break 'search;
                    }
                }
                None => v[ki] = -1,
            }
            k += 2;
        }
    }
    let Some(last) = done else { return };
    let from = out.len();
    let (mut x, mut y) = (n, m);
    for d in (0..=last).rev() {
        let before = &trace[d];
        let k = x as isize - y as isize;
        // `before` holds the diagonals -d-1 ..= d+1
        let ki = (k + d as isize + 1) as usize;
        let get = |i: usize| before.get(i).copied().unwrap_or(-1);
        let Some((start, down)) = reach(get(ki + 1), get(ki.wrapping_sub(1)), k, n, m) else { break };
        let ys = (start as isize - k) as usize;
        if x > start {
            out.push((at.0 + start as u32, at.1 + ys as u32, (x - start) as u32));
        }
        if d == 0 {
            break;
        }
        (x, y) = if down { (start, ys.saturating_sub(1)) } else { (start.saturating_sub(1), ys) };
    }
    out[from..].reverse();
}

/// The lines two stretches have in common, their common start and end first.
fn stretch(a: &[u32], b: &[u32], at: (u32, u32), max_d: usize, out: &mut Vec<(u32, u32, u32)>) {
    let mut s = 0;
    while s < a.len() && s < b.len() && a[s] == b[s] {
        s += 1;
    }
    let mut e = 0;
    while e < a.len() - s && e < b.len() - s && a[a.len() - 1 - e] == b[b.len() - 1 - e] {
        e += 1;
    }
    if s > 0 {
        out.push((at.0, at.1, s as u32));
    }
    myers(&a[s..a.len() - e], &b[s..b.len() - e], (at.0 + s as u32, at.1 + s as u32), max_d, out);
    if e > 0 {
        out.push((at.0 + (a.len() - e) as u32, at.1 + (b.len() - e) as u32, e as u32));
    }
}

/// The lines of `a` and `b` (as numbers: the same number, the same line) that match up, as runs in
/// order: (first in `a`, first in `b`, how many). `kinds` is how many different lines there are.
fn align(a: &[u32], b: &[u32], kinds: usize, max_d: usize) -> Vec<(u32, u32, u32)> {
    // lines that are there once on each side, as (where in a, where in b), in the order of a
    let mut seen = vec![(0u32, 0u32, 0u32); kinds]; // times in a, times in b, where in b
    for &x in a {
        if let Some(s) = seen.get_mut(x as usize) {
            s.0 += 1;
        }
    }
    for (j, &x) in b.iter().enumerate() {
        if let Some(s) = seen.get_mut(x as usize) {
            s.1 += 1;
            s.2 = j as u32;
        }
    }
    let posts: Vec<(u32, u32)> =
        a.iter().enumerate().filter_map(|(i, &x)| seen.get(x as usize).filter(|s| s.0 == 1 && s.1 == 1).map(|s| (i as u32, s.2))).collect();
    drop(seen);
    // the longest run of them that is in order on the right too
    let mut tails: Vec<usize> = Vec::new();
    let mut prev = vec![usize::MAX; posts.len()];
    for (i, p) in posts.iter().enumerate() {
        let at = tails.partition_point(|&t| posts[t].1 < p.1);
        if at > 0 {
            prev[i] = tails[at - 1];
        }
        if at == tails.len() {
            tails.push(i);
        } else {
            tails[at] = i;
        }
    }
    let mut keep = Vec::with_capacity(tails.len());
    let mut i = tails.last().copied().unwrap_or(usize::MAX);
    while let Some(p) = posts.get(i) {
        keep.push(*p);
        i = prev[i];
    }
    keep.reverse();
    // and between each two, the fewest lines out and in
    let mut out = Vec::new();
    let (mut pa, mut pb) = (0usize, 0usize);
    for (x, y) in keep.into_iter().chain(Some((a.len() as u32, b.len() as u32))) {
        let (x, y) = (x as usize, y as usize);
        stretch(&a[pa..x], &b[pb..y], (pa as u32, pb as u32), max_d, &mut out);
        if x < a.len() {
            out.push((x as u32, y as u32, 1));
        }
        (pa, pb) = (x + 1, y + 1);
        if pa > a.len() || pb > b.len() {
            break;
        }
    }
    // runs that touch are one run
    let mut merged: Vec<(u32, u32, u32)> = Vec::with_capacity(out.len());
    for r in out {
        match merged.last_mut() {
            Some(l) if l.0 + l.2 == r.0 && l.1 + l.2 == r.1 => l.2 += r.2,
            _ => merged.push(r),
        }
    }
    merged
}

/// The comparison of text `a` (lines `la`) with text `b` (lines `lb`), row by row.
pub fn rows(a: &[u16], la: &[(u32, u32)], b: &[u16], lb: &[(u32, u32)]) -> Vec<Row> {
    rows_with(a, la, b, lb, MAX_D)
}

fn rows_with(a: &[u16], la: &[(u32, u32)], b: &[u16], lb: &[(u32, u32)], max_d: usize) -> Vec<Row> {
    // a number for every different line
    fn number<'t>(ids: &mut BTreeMap<&'t [u16], u32>, t: &'t [u16], l: &[(u32, u32)]) -> Vec<u32> {
        l.iter()
            .map(|&(s, e)| {
                let n = ids.len() as u32;
                *ids.entry(t.get(s as usize..e as usize).unwrap_or(&[])).or_insert(n)
            })
            .collect()
    }
    let mut ids = BTreeMap::new();
    let (ia, ib) = (number(&mut ids, a, la), number(&mut ids, b, lb));
    let kinds = ids.len();
    drop(ids);
    let runs = align(&ia, &ib, kinds, max_d);
    let mut out = Vec::with_capacity(la.len().max(lb.len()));
    let (mut pa, mut pb) = (0u32, 0u32);
    let ends = (la.len() as u32, lb.len() as u32, 0u32);
    for (x, y, n) in runs.into_iter().chain(Some(ends)) {
        // what lies between two runs: as many lines changed as there are on both sides, the rest
        // removed or added
        let (gone, come) = (x - pa, y - pb);
        for i in 0..gone.max(come) {
            out.push(if i < gone && i < come {
                Row { kind: Kind::Changed, l: pa + i, r: pb + i }
            } else if i < gone {
                Row { kind: Kind::Removed, l: pa + i, r: NONE }
            } else {
                Row { kind: Kind::Added, l: NONE, r: pb + i }
            });
        }
        for i in 0..n {
            out.push(Row { kind: Kind::Same, l: x + i, r: y + i });
        }
        (pa, pb) = (x + n, y + n);
    }
    out
}

/// What differs between two lines once their common start and end are set aside: the part of each.
pub fn inner(a: &[u16], b: &[u16]) -> ((usize, usize), (usize, usize)) {
    let mut s = 0;
    while s < a.len() && s < b.len() && a[s] == b[s] {
        s += 1;
    }
    let mut e = 0;
    while e < a.len() - s && e < b.len() - s && a[a.len() - 1 - e] == b[b.len() - 1 - e] {
        e += 1;
    }
    ((s, a.len() - e), (s, b.len() - e))
}

// ---- the window ----------------------------------------------------------------------------------------

const D_INFO: i32 = 301;
const D_PREV: i32 = 302;
const D_NEXT: i32 = 303;
const D_VIEW: i32 = 304;

struct View {
    titles: [String; 2],
    text: [Vec<u16>; 2],
    lines: [Vec<(u32, u32)>; 2],
    rows: Vec<Row>,
    /// The row each change starts at.
    changes: Vec<u32>,
    /// Lines added, lines removed.
    stats: (usize, usize),
    top: i32,
    left: i32,
    cur: Option<usize>,
    /// The widest line, in pixels (roughly).
    wide: i32,
    digit_w: i32,
}
static mut DV: Option<View> = None;

fn dv() -> Option<&'static mut View> {
    unsafe { DV.as_mut() }
}

impl View {
    fn line(&self, side: usize, n: u32) -> &[u16] {
        match self.lines[side].get(n as usize) {
            Some(&(s, e)) => {
                let e = e.min(s + MAX_DRAW as u32);
                self.text[side].get(s as usize..e as usize).unwrap_or(&[])
            }
            None => &[],
        }
    }
}

struct Geo {
    head: i32,
    lh: i32,
    /// Where the line between the two sides is.
    mid: i32,
    /// The width of the line numbers.
    gw: i32,
    /// Whole rows that fit.
    page: i32,
    /// The width a line has to show in.
    text_w: i32,
}

fn geo(v: &View, h: HWND) -> Geo {
    let a = app();
    let mut cr: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(h, &mut cr) };
    let head = a.ui_h + scale(14);
    let lh = a.line_h.max(1);
    let mid = cr.right / 2;
    let digits = v.lines[0].len().max(v.lines[1].len()).to_string().len().max(3) as i32;
    let gw = digits * v.digit_w + scale(18);
    Geo { head, lh, mid, gw, page: ((cr.bottom - head) / lh).max(1), text_w: (mid - gw - scale(8)).max(1) }
}

fn mix(a: COLORREF, b: COLORREF, pct: u32) -> COLORREF {
    let ch = |s: u32| (((a >> s) & 255) * (100 - pct) + ((b >> s) & 255) * pct) / 100;
    ch(0) | ch(8) << 8 | ch(16) << 16
}

fn tabbed_width(dc: HDC, s: &[u16]) -> i32 {
    if s.is_empty() { 0 } else { (unsafe { GetTabbedTextExtentW(dc, s.as_ptr(), s.len() as i32, 0, null()) } & 0xFFFF) as i32 }
}

fn paint(h: HWND) {
    let a = app();
    unsafe {
        let mut ps: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(h, &mut ps);
        let mut cr: RECT = zeroed();
        GetClientRect(h, &mut cr);
        if let Some(v) = dv() {
            let g = geo(v, h);
            buffered(dc, &cr, |dc| {
                let p = pal();
                let green = if a.dark { 0x5FCB6C } else { 0x107C10 };
                let (del, del_hi) = (mix(p.editor, p.bad, 16), mix(p.editor, p.bad, 40));
                let (add, add_hi) = (mix(p.editor, green, 16), mix(p.editor, green, 40));
                let none = mix(p.editor, p.dim, 9);
                fill(dc, &cr, p.editor);
                // the names of the two sides
                let hr = RECT { bottom: g.head, ..cr };
                fill(dc, &hr, p.chrome);
                fill(dc, &RECT { top: g.head - 1, ..hr }, p.border);
                let pad = scale(12);
                for (side, x0, x1) in [(0, 0, g.mid), (1, g.mid + 1, cr.right)] {
                    let r = RECT { left: x0 + pad, right: x1 - pad, top: 0, bottom: g.head - 1 };
                    text_out(
                        dc,
                        &v.titles[side],
                        &r,
                        p.text,
                        a.ui_bold,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
                let old = SelectObject(dc, a.font as HGDIOBJ);
                SetBkMode(dc, TRANSPARENT as i32);
                // the rows of the change the buttons are on
                let cur = v.cur.and_then(|c| v.changes.get(c)).map(|&r| r as usize);
                let cur_end = cur.map_or(0, |c| c + v.rows.get(c..).unwrap_or(&[]).iter().take_while(|r| r.kind != Kind::Same).count());
                for i in 0..=g.page {
                    let k = (v.top + i) as usize;
                    let Some(row) = v.rows.get(k) else { break };
                    let y = g.head + i * g.lh;
                    for (side, x0, x1) in [(0usize, 0, g.mid), (1, g.mid + 1, cr.right)] {
                        let n = if side == 0 { row.l } else { row.r };
                        let rr = RECT { left: x0, right: x1, top: y, bottom: y + g.lh };
                        let bg = match (row.kind, side, n == NONE) {
                            (Kind::Same, ..) => p.editor,
                            (_, _, true) => none,
                            (_, 0, _) => del,
                            _ => add,
                        };
                        if bg != p.editor {
                            fill(dc, &rr, bg);
                        }
                        if n == NONE {
                            continue;
                        }
                        let num = (n + 1).to_string();
                        let nr = RECT { left: x0, right: x0 + g.gw - scale(10), top: y, bottom: y + g.lh };
                        text_out(dc, &num, &nr, p.dim, a.font, DT_RIGHT | DT_SINGLELINE | DT_NOPREFIX);
                        let line = v.line(side, n);
                        let saved = SaveDC(dc);
                        IntersectClipRect(dc, x0 + g.gw, y, x1, y + g.lh);
                        let x = x0 + g.gw + scale(4) - v.left;
                        if row.kind == Kind::Changed {
                            let other = v.line(1 - side, if side == 0 { row.r } else { row.l });
                            let (mine, _) = if side == 0 {
                                inner(line, other)
                            } else {
                                let (o, m) = inner(other, line);
                                (m, o)
                            };
                            if mine.1 > mine.0 {
                                let from = x + tabbed_width(dc, &line[..mine.0]);
                                let to = x + tabbed_width(dc, &line[..mine.1]);
                                fill(
                                    dc,
                                    &RECT { left: from, right: to, top: y, bottom: y + g.lh },
                                    if side == 0 { del_hi } else { add_hi },
                                );
                            }
                        }
                        SetTextColor(dc, p.editor_text);
                        if !line.is_empty() {
                            TabbedTextOutW(dc, x, y, line.as_ptr(), line.len() as i32, 0, null(), x);
                        }
                        RestoreDC(dc, saved);
                    }
                    if cur.is_some_and(|c| k >= c && k < cur_end) {
                        fill(dc, &RECT { left: g.mid - scale(1), right: g.mid + scale(2), top: y, bottom: y + g.lh }, p.accent);
                    }
                }
                SelectObject(dc, old);
                fill(dc, &RECT { left: g.mid, right: g.mid + 1, top: g.head, bottom: cr.bottom }, p.border);
            });
        }
        EndPaint(h, &ps);
    }
}

/// Keep the scrolling inside the text, and the two scroll bars in step with it.
fn scrolls(h: HWND) {
    let Some(v) = dv() else { return };
    let g = geo(v, h);
    v.top = v.top.clamp(0, (v.rows.len() as i32 - g.page).max(0));
    v.left = v.left.clamp(0, (v.wide - g.text_w).max(0));
    unsafe {
        let mut si: SCROLLINFO = zeroed();
        si.cbSize = size_of::<SCROLLINFO>() as u32;
        si.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
        si.nMax = v.rows.len() as i32 - 1;
        si.nPage = g.page as u32;
        si.nPos = v.top;
        SetScrollInfo(h, SB_VERT, &si, 1);
        si.nMax = v.wide;
        si.nPage = g.text_w as u32;
        si.nPos = v.left;
        SetScrollInfo(h, SB_HORZ, &si, 1);
        InvalidateRect(h, null(), 0);
    }
}

fn info(dlg: HWND) {
    let Some(v) = dv() else { return };
    let s = if v.changes.is_empty() {
        "No differences".to_string()
    } else {
        let n = v.changes.len();
        let at = v.cur.map_or(format!("{} change{}", n, if n == 1 { "" } else { "s" }), |c| format!("Change {} of {}", c + 1, n));
        format!("{} · +{} −{} lines", at, v.stats.0, v.stats.1)
    };
    unsafe { SetDlgItemTextW(dlg, D_INFO, w(&s).as_ptr()) };
}

/// Go to the next change, or the one before.
fn step(h: HWND, fwd: bool) {
    let Some(v) = dv() else { return };
    let n = v.changes.len();
    if n == 0 {
        return;
    }
    let page = geo(v, h).page;
    let shown = |c: usize| v.changes.get(c).is_some_and(|&r| r as i32 >= v.top && (r as i32) < v.top + page);
    let to = match v.cur {
        Some(c) if shown(c) => {
            if fwd {
                (c + 1).min(n - 1)
            } else {
                c.saturating_sub(1)
            }
        }
        // scrolled away from it: the nearest one in the direction asked for
        _ if fwd => v.changes.iter().position(|&r| r as i32 >= v.top).unwrap_or(n - 1),
        _ => v.changes.iter().rposition(|&r| (r as i32) < v.top).unwrap_or(0),
    };
    v.cur = Some(to);
    v.top = v.changes[to] as i32 - CONTEXT;
    scrolls(h);
    info(unsafe { GetParent(h) });
}

unsafe extern "system" fn view_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let moved = |h: HWND, by_rows: i32, by_px: i32| {
            if let Some(v) = dv() {
                v.top += by_rows;
                v.left += by_px;
            }
            scrolls(h);
        };
        match m {
            WM_PAINT => {
                paint(h);
                0
            }
            WM_ERASEBKGND => 1,
            WM_SIZE => {
                scrolls(h);
                0
            }
            WM_GETDLGCODE => (DLGC_WANTARROWS | DLGC_WANTCHARS) as LRESULT,
            WM_LBUTTONDOWN => {
                SetFocus(h);
                0
            }
            WM_MOUSEWHEEL => {
                let notches = ((wp >> 16) as i16 as i32) / 120;
                if GetKeyState(VK_SHIFT as i32) < 0 {
                    moved(h, 0, -notches * scale(60))
                } else {
                    moved(h, -notches * 3, 0)
                }
                0
            }
            WM_VSCROLL | WM_HSCROLL => {
                let Some(v) = dv() else { return 0 };
                let g = geo(v, h);
                let vert = m == WM_VSCROLL;
                let mut si: SCROLLINFO = zeroed();
                si.cbSize = size_of::<SCROLLINFO>() as u32;
                si.fMask = SIF_TRACKPOS;
                GetScrollInfo(h, if vert { SB_VERT } else { SB_HORZ }, &mut si);
                let (line, page, pos) = if vert { (1, g.page - 1, &mut v.top) } else { (scale(40), g.text_w - scale(40), &mut v.left) };
                match (wp & 0xFFFF) as i32 {
                    0 => *pos -= line,
                    1 => *pos += line,
                    2 => *pos -= page.max(1),
                    3 => *pos += page.max(1),
                    4 | 5 => *pos = si.nTrackPos,
                    6 => *pos = 0,
                    7 => *pos = i32::MAX / 2,
                    _ => {}
                }
                scrolls(h);
                0
            }
            WM_KEYDOWN => {
                let page = dv().map_or(1, |v| geo(v, h).page - 1).max(1);
                match wp as u16 {
                    VK_UP => moved(h, -1, 0),
                    VK_DOWN => moved(h, 1, 0),
                    VK_PRIOR => moved(h, -page, 0),
                    VK_NEXT => moved(h, page, 0),
                    VK_LEFT => moved(h, 0, -scale(40)),
                    VK_RIGHT => moved(h, 0, scale(40)),
                    VK_HOME => moved(h, -(i32::MAX / 2), -(i32::MAX / 2)),
                    VK_END => moved(h, i32::MAX / 2, 0),
                    VK_F7 => step(h, GetKeyState(VK_SHIFT as i32) >= 0),
                    _ => return DefWindowProcW(h, m, wp, lp),
                }
                0
            }
            _ => DefWindowProcW(h, m, wp, lp),
        }
    }
}

/// Put the view and the row of buttons where the size of the window says.
fn layout(h: HWND) {
    unsafe {
        let mut cr: RECT = zeroed();
        GetClientRect(h, &mut cr);
        let (bar, pad, bh) = (scale(48), scale(10), scale(28));
        let y = cr.bottom - bar + (bar - bh) / 2;
        MoveWindow(GetDlgItem(h, D_VIEW), 0, 0, cr.right, (cr.bottom - bar).max(0), 1);
        let mut x = cr.right - pad;
        for (id, wd) in [(IDCANCEL, scale(90)), (D_NEXT, scale(120)), (D_PREV, scale(130))] {
            x -= wd;
            MoveWindow(GetDlgItem(h, id), x, y, wd, bh, 1);
            x -= scale(8);
        }
        let ih = app().ui_h + scale(2);
        MoveWindow(GetDlgItem(h, D_INFO), pad + scale(2), cr.bottom - bar + (bar - ih) / 2, (x - pad).max(0), ih, 1);
        InvalidateRect(h, null(), 1);
    }
}

unsafe extern "system" fn dlg_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if let Some(b) = dlg::dlg_color(m, wp) {
        return b;
    }
    unsafe {
        match m {
            WM_INITDIALOG => {
                let a = app();
                let cls = w("NpDiffView");
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(view_proc),
                    hInstance: a.inst,
                    hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                    lpszClassName: cls.as_ptr(),
                    ..zeroed()
                };
                RegisterClassExW(&wc); // (again is no harm)
                let view = CreateWindowExW(
                    0,
                    cls.as_ptr(),
                    null(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WS_HSCROLL,
                    0,
                    0,
                    0,
                    0,
                    h,
                    D_VIEW as usize as HMENU,
                    a.inst,
                    null(),
                );
                dlg::dark_dialog(h);
                allow_dark(view, a.dark);
                set_theme(view, if a.dark { Some("DarkMode_Explorer") } else { None });
                // a window to size, most of the screen to start with
                let style = GetWindowLongPtrW(h, GWL_STYLE) | (WS_THICKFRAME | WS_MAXIMIZEBOX) as isize;
                SetWindowLongPtrW(h, GWL_STYLE, style);
                let mut mi: MONITORINFO = zeroed();
                mi.cbSize = size_of::<MONITORINFO>() as u32;
                GetMonitorInfoW(MonitorFromWindow(lp as HWND, MONITOR_DEFAULTTONEAREST), &mut mi);
                let wk = mi.rcWork;
                let (ww, wh) = (((wk.right - wk.left) * 86 / 100).min(scale(1500)), ((wk.bottom - wk.top) * 84 / 100).min(scale(1000)));
                let (x, y) = ((wk.left + wk.right - ww) / 2, (wk.top + wk.bottom - wh) / 2);
                SetWindowPos(h, null_mut(), x, y, ww, wh, SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE);
                layout(h);
                if let Some(v) = dv() {
                    let none = v.changes.is_empty();
                    EnableWindow(GetDlgItem(h, D_PREV), !none as BOOL);
                    EnableWindow(GetDlgItem(h, D_NEXT), !none as BOOL);
                    if !none {
                        v.cur = Some(0);
                        v.top = v.changes[0] as i32 - CONTEXT;
                    }
                }
                scrolls(view);
                info(h);
                SetFocus(view);
                0
            }
            WM_SIZE => {
                layout(h);
                0
            }
            WM_GETMINMAXINFO => {
                let mm = &mut *(lp as *mut MINMAXINFO);
                mm.ptMinTrackSize = POINT { x: scale(640), y: scale(360) };
                0
            }
            WM_COMMAND => {
                let view = GetDlgItem(h, D_VIEW);
                match (wp & 0xFFFF) as i32 {
                    D_PREV => step(view, false),
                    D_NEXT => step(view, true),
                    IDCANCEL | IDOK => {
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

/// Show `left` beside `right`, each under its name, until the window is closed.
pub fn show(owner: HWND, title: &str, left: (&str, Vec<u16>), right: (&str, Vec<u16>)) {
    let a = app();
    let lines = [spans(&left.1), spans(&right.1)];
    let rows = rows(&left.1, &lines[0], &right.1, &lines[1]);
    let mut changes = Vec::new();
    let mut stats = (0, 0);
    let mut in_change = false;
    for (i, r) in rows.iter().enumerate() {
        if r.kind != Kind::Same && !in_change {
            changes.push(i as u32);
        }
        in_change = r.kind != Kind::Same;
        stats.0 += (in_change && r.r != NONE) as usize;
        stats.1 += (in_change && r.l != NONE) as usize;
    }
    // how wide the widest line is, and a digit: the line that takes the most columns is measured
    let longest = |t: &[u16], l: &[(u32, u32)]| -> (usize, (usize, usize)) {
        l.iter()
            .map(|&(s, e)| {
                let (s, e) = (s as usize, (e.min(s + MAX_DRAW as u32)) as usize);
                let line = t.get(s..e).unwrap_or(&[]);
                // a tab can be eight columns, and the letters of the far east are two each
                (
                    line.iter()
                        .map(|&c| {
                            if c == 9 {
                                8
                            } else if c >= 0x2E80 {
                                2
                            } else {
                                1
                            }
                        })
                        .sum::<usize>(),
                    (s, e),
                )
            })
            .max()
            .unwrap_or((0, (0, 0)))
    };
    let (mut digit_w, mut wide) = (8, 0);
    unsafe {
        let dc = GetDC(null_mut());
        let old = SelectObject(dc, a.font as HGDIOBJ);
        let mut sz: SIZE = zeroed();
        if GetTextExtentPoint32W(dc, w("0").as_ptr(), 1, &mut sz) != 0 {
            digit_w = sz.cx.max(1);
        }
        let mut tm: TEXTMETRICW = zeroed();
        GetTextMetricsW(dc, &mut tm);
        for (t, l) in [(&left.1, &lines[0]), (&right.1, &lines[1])] {
            let (cols, (s, e)) = longest(t, l);
            let measured = tabbed_width(dc, t.get(s..e).unwrap_or(&[]));
            wide = wide.max(measured).max((cols as i32).saturating_mul(tm.tmAveCharWidth.max(1)).min(60000));
        }
        SelectObject(dc, old);
        ReleaseDC(null_mut(), dc);
    }
    wide += scale(24);
    unsafe {
        DV = Some(View {
            titles: [left.0.to_string(), right.0.to_string()],
            text: [left.1, right.1],
            lines,
            rows,
            changes,
            stats,
            top: 0,
            left: 0,
            cur: None,
            wide,
            digit_w,
        });
    }
    dlg::Tmpl::new(title, 520, 300)
        .item(dlg::C_STATIC, D_INFO as u16, "", [7, 284, 200, 10], 0, 0)
        .item(dlg::C_BUTTON, D_PREV as u16, "&Previous change", [300, 282, 70, 14], WS_TABSTOP, 0)
        .item(dlg::C_BUTTON, D_NEXT as u16, "&Next change", [374, 282, 70, 14], WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0)
        .item(dlg::C_BUTTON, IDCANCEL as u16, "Close", [448, 282, 64, 14], WS_TABSTOP, 0)
        .run(owner, Some(dlg_proc), owner as isize);
    unsafe { DV = None };
    trim_ws();
}

/// The text of tab `i`, wherever it is just now.
pub fn tab_text(i: usize) -> Option<Vec<u16>> {
    let a = app();
    if let Some(t) = doc_text(i) {
        return Some(t.s().to_vec());
    }
    // a tab that was never looked at since Notepad started still is its file
    let d = a.docs.get(i)?;
    (d.lazy && !d.path.is_empty()).then(|| disk_text(&d.path)).flatten()
}

fn disk_text(path: &[u16]) -> Option<Vec<u16>> {
    let (_, _, h) = read_file(path).ok()?;
    let v = Text::of(h).s().to_vec();
    unsafe { LocalFree(h) };
    Some(v)
}

/// File > Compare with > a tab: this tab on the left, that one on the right.
pub fn with_tab(i: usize) {
    let a = app();
    if i >= a.docs.len() || i == a.cur {
        return;
    }
    let (Some(left), Some(right)) = (tab_text(a.cur), tab_text(i)) else {
        report(false, "That tab could not be read".into());
        return;
    };
    let (ln, rn) = (doc_title(a.cur), doc_title(i));
    show(a.hwnd, &format!("Compare — {ln} and {rn}"), (&ln, left), (&rn, right));
    focus_edit();
}

/// File > Compare with > The saved file: the file as it is on disk on the left, this tab on the right.
pub fn with_saved() {
    let a = app();
    let path = cur_doc().path.clone();
    if path.is_empty() {
        return;
    }
    let (Some(left), Some(right)) = (disk_text(&path), tab_text(a.cur)) else {
        report(false, "The file could not be read".into());
        return;
    };
    let name = doc_title(a.cur);
    show(a.hwnd, &format!("Compare — {name}"), ("The saved file", left), ("This tab", right));
    focus_edit();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.replace('\n', "\r\n").encode_utf16().collect()
    }

    /// The comparison of two texts as one letter a row: `=` same, `~` changed, `-` removed, `+` added.
    fn shape_with(a: &str, b: &str, max_d: usize) -> String {
        let (a, b) = (u(a), u(b));
        let (la, lb) = (spans(&a), spans(&b));
        let rows = rows_with(&a, &la, &b, &lb, max_d);
        check(&a, &la, &b, &lb, &rows);
        rows.iter()
            .map(|r| match r.kind {
                Kind::Same => '=',
                Kind::Changed => '~',
                Kind::Removed => '-',
                Kind::Added => '+',
            })
            .collect()
    }

    fn shape(a: &str, b: &str) -> String {
        shape_with(a, b, MAX_D)
    }

    /// Every line of both sides is there once and in order, and the rows called the same are the same.
    fn check(a: &[u16], la: &[(u32, u32)], b: &[u16], lb: &[(u32, u32)], rows: &[Row]) {
        let line = |t: &[u16], l: &[(u32, u32)], n: u32| t[l[n as usize].0 as usize..l[n as usize].1 as usize].to_vec();
        let left: Vec<u32> = rows.iter().filter(|r| r.l != NONE).map(|r| r.l).collect();
        let right: Vec<u32> = rows.iter().filter(|r| r.r != NONE).map(|r| r.r).collect();
        assert_eq!(left, (0..la.len() as u32).collect::<Vec<_>>());
        assert_eq!(right, (0..lb.len() as u32).collect::<Vec<_>>());
        for r in rows {
            match r.kind {
                Kind::Same => assert_eq!(line(a, la, r.l), line(b, lb, r.r)),
                Kind::Changed => assert!(r.l != NONE && r.r != NONE),
                Kind::Removed => assert!(r.l != NONE && r.r == NONE),
                Kind::Added => assert!(r.l == NONE && r.r != NONE),
            }
        }
    }

    #[test]
    fn lines() {
        assert_eq!(spans(&u("")), [(0, 0)]);
        assert_eq!(spans(&u("ab")), [(0, 2)]);
        assert_eq!(spans(&u("ab\n")), [(0, 2), (4, 4)]);
        assert_eq!(spans(&u("a\n\nbc")), [(0, 1), (3, 3), (5, 7)]);
        let bare: Vec<u16> = "a\nb".encode_utf16().collect();
        assert_eq!(spans(&bare), [(0, 1), (2, 3)]);
    }

    #[test]
    fn shapes() {
        assert_eq!(shape("a\nb\nc", "a\nb\nc"), "===");
        assert_eq!(shape("a\nb\nc", "a\nx\nc"), "=~=");
        assert_eq!(shape("a\nc", "a\nb\nc"), "=+=");
        assert_eq!(shape("a\nb\nc", "a\nc"), "=-=");
        assert_eq!(shape("a\nb\nc", "c"), "--=");
        assert_eq!(shape("c", "a\nb\nc"), "++=");
        assert_eq!(shape("a\nb", "a\nb\nc\nd"), "==++");
        assert_eq!(shape("a\nb\nc\nd", "a\nB\nC\nd\ne"), "=~~=+");
        assert_eq!(shape("a\nb\nc", "x\ny"), "~~-");
        assert_eq!(shape("", ""), "=");
        assert_eq!(shape("", "a"), "~");
        assert_eq!(shape("a\n", "a"), "=-");
        // lines that are there more than once match up too
        assert_eq!(shape("x\nx\nx", "x\nx"), "==-");
        let s = shape("{\na\n}\n{\nb\n}", "{\na\n}\n{\nnew\n}\n{\nb\n}");
        assert_eq!((s.matches('=').count(), s.matches('+').count(), s.len()), (6, 3, 9), "{s}");
    }

    #[test]
    fn a_function_moved_is_a_removal_and_an_addition() {
        let a = "one\ntwo\nthree\nfour\nfive\nsix";
        let b = "four\nfive\none\ntwo\nthree\nsix";
        let s = shape(a, b);
        assert_eq!(s.matches('=').count(), 4, "{s}");
    }

    #[test]
    fn too_different_is_given_up_not_got_wrong() {
        let mut out = Vec::new();
        myers(&[1, 2, 3, 1, 2], &[2, 3, 1, 2, 9, 9], (10, 20), 10, &mut out);
        assert_eq!(out, [(11, 20, 4)]);
        out.clear();
        myers(&[1, 2, 3, 1, 2], &[2, 3, 1, 2, 9, 9], (10, 20), 1, &mut out);
        assert_eq!(out, [], "three lines apart is more than the one allowed");
        // lines that are there more than once, so that nothing pins the two together: with no room to
        // search, what they have in common in the middle goes unseen, but no line is lost
        let (a, b) = ("x\ny\nx\ny\nq", "y\nx\ny\nx\nq\nq");
        assert_eq!(shape_with(a, b, 1), "~~~~+=");
        let s = shape_with(a, b, MAX_D);
        assert_eq!(s.matches('=').count(), 4, "{s}");
        // lines that are there once pin them, however little room there is
        assert_eq!(shape_with("a\nq\nb\nc\nd\nz", "a\nb\nr\nc\nd\ns\nz", 1), "=-=+==+=");
    }

    #[test]
    fn as_few_changes_as_can_be() {
        // against the plain table method, on small texts of a few letters
        let mut seed = 12345u32;
        let mut rnd = |n: u32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) % n
        };
        for round in 0..400 {
            let alphabet = 2 + round % 4;
            let mut make = || {
                let n = rnd(12);
                (0..n).map(|_| ((b'a' + rnd(alphabet) as u8) as char).to_string()).collect::<Vec<_>>().join("\n")
            };
            let (ta, tb) = (make(), make());
            let (a, b) = (u(&ta), u(&tb));
            let (la, lb) = (spans(&a), spans(&b));
            let rows = rows_with(&a, &la, &b, &lb, MAX_D);
            check(&a, &la, &b, &lb, &rows);
            // the longest run of lines in common, the slow sure way
            let l = |t: &[u16], s: &(u32, u32)| t[s.0 as usize..s.1 as usize].to_vec();
            let (xa, xb): (Vec<_>, Vec<_>) = (la.iter().map(|s| l(&a, s)).collect(), lb.iter().map(|s| l(&b, s)).collect());
            let mut t = vec![vec![0u32; xb.len() + 1]; xa.len() + 1];
            for i in 0..xa.len() {
                for j in 0..xb.len() {
                    t[i + 1][j + 1] = if xa[i] == xb[j] { t[i][j] + 1 } else { t[i][j + 1].max(t[i + 1][j]) };
                }
            }
            let same = rows.iter().filter(|r| r.kind == Kind::Same).count() as u32;
            let best = t[xa.len()][xb.len()];
            assert!(same <= best, "{ta:?} / {tb:?}");
            // (a line that is there once on each side is always kept, which can cost a line now and then:
            // without such lines the answer is the best there is)
            if !xa.iter().any(|x| xa.iter().filter(|y| *y == x).count() == 1 && xb.iter().filter(|y| *y == x).count() == 1) {
                assert_eq!(same, best, "{ta:?} / {tb:?}: {same} lines kept of {best}");
            }
        }
    }

    #[test]
    fn inside_a_line() {
        let f = |a: &str, b: &str| inner(&u(a), &u(b));
        assert_eq!(f("let x = 1;", "let x = 22;"), ((8, 9), (8, 10)));
        assert_eq!(f("abc", "abc"), ((3, 3), (3, 3)));
        assert_eq!(f("abc", "abXc"), ((2, 2), (2, 3)));
        assert_eq!(f("", "x"), ((0, 0), (0, 1)));
        assert_eq!(f("aaa", "aa"), ((2, 3), (2, 2)));
    }

    #[test]
    fn big_texts_are_quick() {
        // 20,000 lines with one in fifty changed, one in two hundred dropped, a few put in
        let a: Vec<String> = (0..20000).map(|i| format!("line number {i}")).collect();
        let mut b: Vec<String> = Vec::new();
        for (i, l) in a.iter().enumerate() {
            if i % 200 == 7 {
                continue;
            }
            b.push(if i % 50 == 3 { format!("{l} changed") } else { l.clone() });
            if i % 333 == 1 {
                b.push("something new".into());
            }
        }
        let (ta, tb) = (u(&a.join("\n")), u(&b.join("\n")));
        let (la, lb) = (spans(&ta), spans(&tb));
        let t0 = std::time::Instant::now();
        let rows = rows(&ta, &la, &tb, &lb);
        check(&ta, &la, &tb, &lb, &rows);
        let same = rows.iter().filter(|r| r.kind == Kind::Same).count();
        assert_eq!(same, 20000 - 400 - 100, "every line that was left alone is seen to be");
        assert!(t0.elapsed().as_secs() < 5);
    }
}
