//! Line numbers, bookmarks and visible whitespace.
//!
//! All three are drawn in the composed paint (src/paint.rs), over what the EDIT control painted, in
//! the same off-screen pass as the syntax colours: they can't lag behind the text or flash.
//!
//! - Line numbers live in the control's own left margin, which is widened to hold them. A line that
//!   wraps is numbered once, on its first row.
//! - A bookmark is a mark on a line (Ctrl+F2), shown as a bar at the left edge; F2 and Shift+F2 go to
//!   the next and the previous one. Bookmarks move with their lines as the text is edited, and are
//!   kept in the session.
//! - Whitespace (View > Show whitespace): a dot for a space, an arrow for a tab, a pilcrow where a
//!   line ends.
//!
//! Memory: no table of line starts. The number of the first row on screen is counted from the text,
//! and the count is carried from one paint to the next (two numbers per pane), so scrolling and
//! typing count only the lines they move over. A bookmark is one u32.

use super::*;

const EM_GETMARGINS: u32 = 0xD4;

/// Where counting last stood in a document: `lines` line breaks come before character `pos`.
#[derive(Clone, Copy)]
struct Memo {
    sid: u64,
    rev: u32,
    len: usize,
    pos: usize,
    lines: usize,
}

pub struct Gutter {
    memo: [Memo; 2],
    next: usize,
    /// Width of a digit in the editor font.
    pub digit_w: i32,
}

impl Gutter {
    pub const fn new() -> Gutter {
        Gutter { memo: [Memo { sid: 0, rev: 0, len: 0, pos: 0, lines: 0 }; 2], next: 0, digit_w: 8 }
    }
}

/// CR LF pairs that end inside `s[a..b]`.
fn breaks(s: &[u16], a: usize, b: usize) -> usize {
    let (a, b) = (a.min(s.len()), b.min(s.len()));
    if a >= b {
        return 0;
    }
    let mut n = s[a..b].windows(2).filter(|w| w[0] == CR && w[1] == LF).count();
    // a pair that straddles the start: its LF is inside
    if a > 0 && s[a] == LF && s[a - 1] == CR {
        n += 1;
    }
    n
}

/// Is position `m` on the line that starts at `at`? Reads no further than that line.
fn same_line(s: &[u16], at: usize, m: usize) -> bool {
    m >= at && !s[at.min(s.len())..(m + 1).min(s.len())].windows(2).any(|w| w[0] == CR && w[1] == LF)
}

/// The row that carries the number of the line holding `pos`: the first row of that line. Looks no
/// further up than 4096 rows (a line wrapped onto more rows than that has scrolled its number away).
fn number_row_in(h: HWND, s: &[u16], pos: usize) -> isize {
    let mut row = sm(h, EM_LINEFROMCHAR, pos, 0);
    for _ in 0..4096 {
        let at = sm(h, EM_LINEINDEX, row as usize, 0);
        if row <= 0 || at < 0 || starts_line(s, at as usize) {
            break;
        }
        row -= 1;
    }
    row
}

pub fn number_row(h: HWND, pos: usize) -> isize {
    let t = Text::get(h);
    number_row_in(h, t.s(), pos)
}

/// Is `i` the start of a line (not a row a long line wrapped onto)?
fn starts_line(s: &[u16], i: usize) -> bool {
    i == 0 || (i >= 2 && i <= s.len() && s[i - 1] == LF && s[i - 2] == CR)
}

/// Line breaks before position `pos` in the active document, counted from where the last count stood.
fn lines_before(s: &[u16], pos: usize) -> usize {
    let a = app();
    let d = &a.docs[a.cur];
    let g = &mut a.gut;
    let slot = match g.memo.iter().position(|m| m.sid == d.sid) {
        Some(k) => k,
        None => {
            g.next ^= 1;
            g.memo[g.next] = Memo { sid: d.sid, rev: d.rev, len: s.len(), pos: 0, lines: 0 };
            g.next
        }
    };
    let m = &mut g.memo[slot];
    if m.rev != d.rev || m.len != s.len() || m.pos > s.len() {
        *m = Memo { sid: d.sid, rev: d.rev, len: s.len(), pos: 0, lines: 0 };
    }
    if pos >= m.pos {
        m.lines += breaks(s, m.pos, pos);
    } else {
        m.lines -= breaks(s, pos, m.pos).min(m.lines);
    }
    m.pos = pos;
    m.lines
}

/// The line (from 0) of the active document that position `pos` is in, and where that line starts:
/// the line of the text, not the row a long line wraps onto.
pub fn line_at(pos: usize) -> (usize, usize) {
    let t = Text::get(app().edit);
    let s = t.s();
    let start = crate::lines::line_start(s, pos.min(s.len()));
    (lines_before(s, start), start)
}

/// How many lines the active document has.
pub fn line_count() -> usize {
    let t = Text::get(app().edit);
    1 + breaks(t.s(), 0, t.len)
}

/// Where line `n` (from 0) of the active document starts, if it has that many.
pub fn line_start_of(n: usize) -> Option<usize> {
    let t = Text::get(app().edit);
    let s = t.s();
    if n == 0 {
        return Some(0);
    }
    s.windows(2).enumerate().filter(|(_, w)| w[0] == CR && w[1] == LF).nth(n - 1).map(|(i, _)| i + 2)
}

/// What a selection holds, for the status bar: characters (a line break is one, and so is a pair of
/// surrogates), words, and the lines it touches. Words are left out (0) of a very long selection.
pub fn measure(s: &[u16]) -> (usize, usize, usize) {
    let mut chars = s.len();
    let mut lines = 1;
    for w in s.windows(2) {
        if w[0] == CR && w[1] == LF {
            chars -= 1;
            lines += 1;
        } else if (0xD800..0xDC00).contains(&w[0]) && (0xDC00..0xE000).contains(&w[1]) {
            chars -= 1;
        }
    }
    // a selection that ends at the start of a line does not hold that line
    if lines > 1 && s.ends_with(&[CR, LF]) {
        lines -= 1;
    }
    let mut words = 0;
    if s.len() <= 2_000_000 {
        let mut inside = false;
        for &c in s {
            let w = if c < 128 { c == b'_' as u16 || (c as u8).is_ascii_alphanumeric() } else { is_word(c) };
            words += (w && !inside) as usize;
            inside = w;
        }
    }
    (chars, words, lines)
}

/// The active document's text changed at `pos`: a count that stood before it still holds.
pub fn moved(pos: usize) {
    let a = app();
    if a.cur >= a.docs.len() {
        return;
    }
    let d = &a.docs[a.cur];
    let len = unsafe { GetWindowTextLengthW(a.edit) } as usize;
    for m in a.gut.memo.iter_mut().filter(|m| m.sid == d.sid) {
        if pos >= m.pos {
            m.rev = d.rev;
            m.len = len;
        } else {
            m.sid = 0;
        }
    }
}

// ---- the margin ----------------------------------------------------------------------------------------

fn digits(mut n: usize) -> i32 {
    let mut d = 1;
    while n >= 10 {
        n /= 10;
        d += 1;
    }
    d
}

/// The left margin editor `h` should have: room for its line numbers, or the plain 8 pixels.
fn margin_for(h: HWND) -> i32 {
    let a = app();
    if !a.line_nums {
        return scale(8);
    }
    let rows = sm(h, EM_GETLINECOUNT, 0, 0).max(1) as usize;
    scale(10) + digits(rows).max(3) * a.gut.digit_w + scale(14)
}

/// Give editor `h` the margins it should have, if it doesn't have them (changing them makes the control
/// lay its text out again).
pub fn fit(h: HWND) {
    if h.is_null() {
        return;
    }
    let want = margin_for(h);
    let right = scale(8);
    let now = sm(h, EM_GETMARGINS, 0, 0);
    if (now & 0xFFFF) as i32 != want || ((now >> 16) & 0xFFFF) as i32 != right {
        set_margins(h, want);
    }
}

/// Set editor `h`'s margins. The control takes new margins without wrapping its lines again (they
/// would run under the right edge), so with word wrap on it is told its size once more, which it
/// answers by laying the text out afresh.
fn set_margins(h: HWND, left: i32) {
    sm(h, EM_SETMARGINS, 3, (left as usize | (scale(8) as usize) << 16) as isize);
    if app().wrap {
        let mut r: RECT = unsafe { zeroed() };
        unsafe { GetClientRect(h, &mut r) };
        if r.right > 0 && r.bottom > 0 {
            sm(h, WM_SIZE, 0, (r.right as usize | (r.bottom as usize) << 16) as isize);
        }
    }
}

/// Both panes.
pub fn fit_all() {
    let a = app();
    fit(a.edit);
    if split::is_open() {
        fit(a.split.h);
    }
}

/// The fonts were rebuilt: measure a digit, and set the margins again (a new font resets them).
pub fn on_fonts() {
    let a = app();
    unsafe {
        let dc = GetDC(a.hwnd);
        a.gut.digit_w = text_width(dc, "0", a.font).max(1);
        ReleaseDC(a.hwnd, dc);
    }
    for h in [a.edit, a.split.h] {
        if !h.is_null() {
            set_margins(h, margin_for(h));
        }
    }
}

pub fn toggle_numbers() {
    let a = app();
    a.line_nums = !a.line_nums;
    paint::held(fit_all);
    for h in [a.edit, a.split.h] {
        if !h.is_null() {
            unsafe { InvalidateRect(h, null(), 1) };
        }
    }
}

pub fn toggle_whitespace() {
    let a = app();
    a.show_ws = !a.show_ws;
    for h in [a.edit, a.split.h] {
        if !h.is_null() {
            unsafe { InvalidateRect(h, null(), 1) };
        }
    }
}

/// Does this point hit a line number or its continuation row?
pub fn hit(h: HWND, lp: LPARAM) -> bool {
    let a = app();
    if !a.line_nums {
        return false;
    }
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    let mut fr: RECT = unsafe { zeroed() };
    sm(h, EM_GETRECT, 0, &mut fr as *mut RECT as isize);
    if x >= fr.left - scale(8) || y < fr.top {
        return false;
    }
    let row = sm(h, EM_GETFIRSTVISIBLELINE, 0, 0) + ((y - fr.top) / a.line_h.max(1)) as isize;
    sm(h, EM_LINEINDEX, row as usize, 0) >= 0
}

// ---- bookmarks -----------------------------------------------------------------------------------------

/// The bookmarks on the line `ls..=le`, as a range of `marks`.
fn on_line(marks: &[u32], ls: usize, le: usize) -> (usize, usize) {
    (marks.partition_point(|&m| (m as usize) < ls), marks.partition_point(|&m| m as usize <= le))
}

fn caret_line() -> (usize, usize) {
    let (_, e) = get_sel();
    let t = Text::get(app().edit);
    lines::block(t.s(), e, e)
}

/// Ctrl+F2: bookmark the caret's line, or take its bookmark away.
pub fn toggle_mark() {
    let a = app();
    let (ls, le) = caret_line();
    let d = cur_doc();
    let (i, j) = on_line(&d.marks, ls, le);
    if i < j {
        d.marks.drain(i..j);
    } else if d.marks.len() < 4096 {
        d.marks.insert(i, ls as u32);
    }
    session::touch(a.cur);
    row_changed(ls);
}

/// F2 / Shift+F2: the caret goes to the next (or previous) bookmarked line, round and round.
pub fn next_mark(back: bool) {
    let a = app();
    let (ls, le) = caret_line();
    let d = cur_doc();
    if d.marks.is_empty() {
        report(false, "No bookmarks: Ctrl+F2 marks a line".into());
        return;
    }
    let (i, j) = on_line(&d.marks, ls, le);
    let n = d.marks.len();
    let k = if back { (i + n - 1) % n } else { j % n };
    let m = d.marks[k] as usize;
    let at = {
        let t = Text::get(a.edit);
        lines::line_start(t.s(), m.min(t.len))
    };
    d.hist.seal();
    set_sel(at, at);
    update_pos();
}

pub fn clear_marks() {
    let a = app();
    let d = cur_doc();
    if !d.marks.is_empty() {
        d.marks = Vec::new();
        session::touch(a.cur);
        unsafe { InvalidateRect(a.edit, null(), 1) };
    }
}

fn row_changed(pos: usize) {
    let a = app();
    let h = a.edit;
    let pt = sm(h, EM_POSFROMCHAR, pos, 0);
    let (mut cr, lh) = (unsafe { zeroed::<RECT>() }, a.line_h.max(1));
    unsafe { GetClientRect(h, &mut cr) };
    if pt == -1 {
        // an empty last line has no character to ask about: repaint the lot
        unsafe { InvalidateRect(h, null(), 1) };
        return;
    }
    let y = ((pt >> 16) & 0xFFFF) as i16 as i32;
    let r = RECT { left: 0, top: y, right: cr.right, bottom: y + lh };
    unsafe { InvalidateRect(h, &r, 1) };
}

/// Where `rem` splits into two runs of lines that changed places to give `ins`: `rem` is X, a line
/// break, Y and `ins` is Y, a line break, X. Gives the length of X and its break. (Move line up/down,
/// and undoing them.) Only the first and the last break are tried: one of the two runs is one line.
fn rotation(rem: &[u16], ins: &[u16]) -> Option<usize> {
    if rem.len() != ins.len() || rem.len() < 2 || rem == ins {
        return None;
    }
    let brk = |i: usize| rem[i] == CR && rem[i + 1] == LF;
    let first = (0..rem.len() - 1).find(|&i| brk(i))?;
    let last = (0..rem.len() - 1).rev().find(|&i| brk(i))?;
    [first, last].into_iter().map(|i| i + 2).find(|&k| {
        let (x, y) = (&rem[..k - 2], &rem[k..]);
        ins[..y.len()] == *y && ins[y.len()..y.len() + 2] == [CR, LF] && ins[y.len() + 2..] == *x
    })
}

/// Where the bookmarks at `marks` go when `removed` at `pos` becomes `inserted`. `at_line_start`: `pos`
/// (after the part both texts share) starts a line; `to_end`: the change reaches the end of the text.
///
/// - A bookmark stays on its line: before the change it doesn't move, after it it moves with the text.
/// - Two runs of lines that change places (Move line up/down) take their bookmarks along.
/// - A bookmark whose whole line is deleted goes with it.
/// - Otherwise a bookmark inside the replaced text goes to the same line of the new text, counted from
///   where the change starts (so formatting or sorting a document keeps them by line number).
fn shifted(marks: &mut Vec<u32>, pos: usize, removed: &[u16], inserted: &[u16], line_start: impl Fn(usize) -> bool, new_len: usize) {
    const GONE: u32 = u32::MAX;
    if let Some(k) = rotation(removed, inserted) {
        let len = removed.len();
        for m in marks.iter_mut() {
            let x = *m as usize;
            if x >= pos && x < pos + k {
                *m = (x + len - k + 2).min(pos + len) as u32;
            } else if x >= pos + k && x <= pos + len {
                *m = (x - k) as u32;
            }
        }
        marks.sort_unstable();
        marks.dedup();
        return;
    }
    let p = removed.iter().zip(inserted).take_while(|(a, b)| a == b).count();
    let (rem, ins) = (&removed[p..], &inserted[p..]);
    let q = rem.iter().rev().zip(ins.iter().rev()).take_while(|(a, b)| a == b).count();
    let (rem, ins) = (&rem[..rem.len() - q], &ins[..ins.len() - q]);
    let pos = pos + p;
    let (del, add) = (rem.len(), ins.len());
    for m in marks.iter_mut() {
        let x = *m as usize;
        if x < pos {
            continue;
        }
        if x >= pos + del {
            *m = (x + add - del) as u32;
            continue;
        }
        let line = breaks(rem, 0, x - pos);
        if add == 0 {
            // deleted text: the bookmark goes with its line if all of the line went
            let ends = breaks(rem, x - pos, del) > 0;
            let gone = if line > 0 { ends || pos == new_len } else { ends && line_start(pos) };
            *m = if gone { GONE } else { pos as u32 };
            continue;
        }
        let mut at = 0;
        let mut seen = 0;
        let mut i = 0;
        while seen < line && i + 1 < ins.len() {
            if ins[i] == CR && ins[i + 1] == LF {
                seen += 1;
                at = i + 2;
                i += 2;
            } else {
                i += 1;
            }
        }
        *m = (pos + at) as u32;
    }
    marks.retain(|&m| m != GONE);
    marks.sort_unstable();
    marks.dedup();
}

/// The active document had `removed` at `pos` replaced by `inserted` (the control already holds the new
/// text): its bookmarks follow.
pub fn shift_marks(pos: usize, removed: &[u16], inserted: &[u16]) {
    let a = app();
    if cur_doc().marks.is_empty() {
        return;
    }
    let mut marks = core::mem::take(&mut cur_doc().marks);
    {
        let t = Text::get(a.edit);
        let s = t.s();
        shifted(&mut marks, pos, removed, inserted, |i| starts_line(s, i), s.len());
    }
    cur_doc().marks = marks;
    session::touch(a.cur);
}

/// A change that couldn't be followed: the bookmarks stay where they are, inside the text.
pub fn clamp_marks() {
    let a = app();
    let len = unsafe { GetWindowTextLengthW(a.edit) } as u32;
    let d = cur_doc();
    if !d.marks.is_empty() {
        d.marks.iter_mut().for_each(|m| *m = (*m).min(len));
        d.marks.dedup();
    }
}

// ---- drawing -------------------------------------------------------------------------------------------

/// Something of this module is drawn over the active document.
pub fn wanted() -> bool {
    let a = app();
    a.line_nums || a.show_ws || (a.cur < a.docs.len() && !a.docs[a.cur].marks.is_empty())
}

/// Draw numbers, bookmarks and whitespace for the rows of editor `h` that meet client y in [y0, y1).
pub fn draw(dc: HDC, h: HWND, y0: i32, y1: i32) {
    let a = app();
    if a.docs.is_empty() || a.cur >= a.docs.len() || !wanted() {
        return;
    }
    let marks = !a.docs[a.cur].marks.is_empty();
    let p = pal();
    unsafe {
        let first = sm(h, EM_GETFIRSTVISIBLELINE, 0, 0) as usize;
        let mut fr: RECT = zeroed();
        sm(h, EM_GETRECT, 0, &mut fr as *mut RECT as isize);
        let lh = a.line_h.max(1);
        let r0 = ((y0 - fr.top).max(0) / lh) as usize;
        let r1 = (((y1 - fr.top).max(0) + lh - 1) / lh) as usize;
        let (_, caret) = sel_of(h);
        let t = Text::get(h);
        let s = t.s();
        let caret_row = if a.line_nums { number_row_in(h, s, caret) } else { -1 };
        let of = SelectObject(dc, a.font as HGDIOBJ);
        SetBkMode(dc, TRANSPARENT as i32);
        let mut number = 0usize;
        for r in r0..r1 {
            let at = sm(h, EM_LINEINDEX, first + r, 0);
            if at < 0 {
                break;
            }
            let at = (at as usize).min(s.len());
            let y = fr.top + r as i32 * lh;
            let line_start = starts_line(s, at);
            if a.line_nums || marks {
                if number == 0 {
                    // the row's line, 1-based: a wrapped row belongs to the line it continues
                    number = lines_before(s, at) + 1;
                } else if line_start {
                    number += 1;
                }
            }
            if line_start && a.line_nums {
                let mut b = [0u16; 12];
                let mut n = number;
                let mut k = b.len();
                loop {
                    k -= 1;
                    b[k] = b'0' as u16 + (n % 10) as u16;
                    n /= 10;
                    if n == 0 || k == 0 {
                        break;
                    }
                }
                let mut sz: SIZE = zeroed();
                GetTextExtentPoint32W(dc, b[k..].as_ptr(), (b.len() - k) as i32, &mut sz);
                SetTextColor(dc, if (first + r) as isize == caret_row { p.text } else { p.dim });
                TextOutW(dc, fr.left - scale(14) - sz.cx, y, b[k..].as_ptr(), (b.len() - k) as i32);
            }
            if line_start && marks {
                let d = &a.docs[a.cur];
                let i = d.marks.partition_point(|&m| (m as usize) < at);
                if d.marks.get(i).is_some_and(|&m| same_line(s, at, m as usize)) {
                    let bar = RECT { left: scale(2), top: y + scale(2), right: scale(5), bottom: y + lh - scale(2) };
                    round(dc, &bar, p.accent, p.accent, scale(3));
                }
            }
            if a.show_ws {
                let next = sm(h, EM_LINEINDEX, first + r + 1, 0);
                let end = if next < 0 { s.len() } else { (next as usize).min(s.len()) };
                whitespace(dc, h, s, at..end, y, &fr, half(p.dim, p.editor));
            }
        }
        SelectObject(dc, of);
    }
}

/// The colour halfway between two.
fn half(a: COLORREF, b: COLORREF) -> COLORREF {
    let ch = |sh: u32| ((((a >> sh) & 0xFF) + ((b >> sh) & 0xFF)) / 2) << sh;
    ch(0) | ch(8) | ch(16)
}

/// Marks for the spaces, tabs and line end of the row `s[at..end]`, whose top is client y.
unsafe fn whitespace(dc: HDC, h: HWND, s: &[u16], range: std::ops::Range<usize>, y: i32, fr: &RECT, color: COLORREF) {
    const MAX_ROW: usize = 4096;
    let a = app();
    let at = range.start;
    let end = range.end.min(at + MAX_ROW);
    let row = &s[at..end];
    if !row.iter().any(|&c| c == b' ' as u16 || c == 9 || c == CR) {
        return;
    }
    let lh = a.line_h.max(1);
    let raw = |k: usize| {
        let pt = sm(h, EM_POSFROMCHAR, k, 0);
        (pt != -1).then_some(((pt & 0xFFFF) as i16 as i32, ((pt >> 16) & 0xFFFF) as i16 as i32))
    };
    let ext = |i: usize, j: usize| {
        let mut sz: SIZE = unsafe { zeroed() };
        if j > i {
            unsafe { GetTextExtentPoint32W(dc, row[i..].as_ptr(), (j - i) as i32, &mut sz) };
        }
        sz.cx
    };
    // Where character `k` of the row is. The first character of a row a line wrapped onto also ends
    // the row above, and the control reports it there: it is placed from the one after it.
    let x_at = |k: usize| -> Option<i32> {
        let (x, yy) = raw(at + k)?;
        if yy == y {
            return Some(x);
        }
        if k + 1 >= row.len() {
            return None;
        }
        let (x1, y1) = raw(at + k + 1)?;
        (y1 == y).then(|| x1 - ext(k, k + 1))
    };
    unsafe {
        let saved = SaveDC(dc);
        IntersectClipRect(dc, fr.left, fr.top, fr.right, fr.bottom);
        let dot = scale(2).max(1);
        let mid = y + lh / 2;
        let pen = CreatePen(PS_SOLID, scale(1).max(1), color);
        let old = SelectObject(dc, pen as HGDIOBJ);
        SetTextColor(dc, color);
        // A run of plain ASCII is laid out by simple advances, so it is measured from the last place
        // the control was asked about; after a tab (tab stops) or any other character (font fallback,
        // complex scripts) the control is asked again.
        let mut known: Option<(usize, i32)> = None;
        for k in 0..row.len() {
            let c = row[k];
            let end = c == CR && row.get(k + 1) == Some(&LF);
            if c != 0x20 && c != 9 && !end {
                if !(0x20..0x7F).contains(&c) {
                    known = None;
                }
                continue;
            }
            let x = match known {
                Some((i, x)) => Some(x + ext(i, k)),
                None => x_at(k),
            };
            let Some(x) = x else {
                known = None;
                continue;
            };
            if x > fr.right {
                break;
            }
            known = Some((k, x));
            if end {
                let mark = [0xB6u16];
                TextOutW(dc, x + scale(1), y, mark.as_ptr(), 1);
                break;
            }
            if c == 0x20 {
                let cx = x + ext(k, k + 1) / 2;
                fill(dc, &RECT { left: cx - dot / 2, top: mid - dot / 2, right: cx - dot / 2 + dot, bottom: mid - dot / 2 + dot }, color);
                continue;
            }
            // a tab: an arrow from where it starts to where the next character stands
            let r = raw(at + k + 1).filter(|&(r, yy)| yy == y && r > x).map(|v| v.0);
            known = r.map(|r| (k + 1, r));
            let r = r.unwrap_or(x + a.gut.digit_w * 2);
            let (x1, x2) = (x + scale(2), (r - scale(3)).max(x + scale(4)));
            let hd = scale(3).max(2);
            let line = [POINT { x: x1, y: mid }, POINT { x: x2, y: mid }];
            Polyline(dc, line.as_ptr(), 2);
            let head = [POINT { x: x2 - hd, y: mid - hd }, POINT { x: x2, y: mid }, POINT { x: x2 - hd, y: mid + hd }];
            Polyline(dc, head.as_ptr(), 3);
            SetPixelV(dc, x2, mid, color);
        }
        SelectObject(dc, old);
        DeleteObject(pen as HGDIOBJ);
        RestoreDC(dc, saved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.replace('\n', "\r\n").encode_utf16().collect()
    }

    #[test]
    fn measuring() {
        let m = |s: &str| measure(&u(s));
        assert_eq!(m("hello world"), (11, 2, 1));
        assert_eq!(m("one\ntwo"), (7, 2, 2));
        assert_eq!(m("one\n"), (4, 1, 1), "a selection ending at a line start holds one line");
        assert_eq!(m("one\ntwo\n"), (8, 2, 2));
        assert_eq!(m("\n"), (1, 0, 1));
        assert_eq!(m("a\u{1F600}b"), (3, 2, 1), "a pair of surrogates is one character");
        assert_eq!(m("don't snake_case 42"), (19, 4, 1));
        assert_eq!(m(""), (0, 0, 1));
        assert_eq!(m("  \u{e9}t\u{e9}  "), (7, 1, 1));
    }

    #[test]
    fn counting() {
        let t = u("a\nbb\n\nc");
        assert_eq!(breaks(&t, 0, t.len()), 3);
        assert_eq!(breaks(&t, 0, 2), 0, "the CR alone isn't a break yet");
        assert_eq!(breaks(&t, 0, 3), 1);
        assert_eq!(breaks(&t, 2, 3), 1, "a pair that straddles the start");
        assert_eq!(breaks(&t, 3, 7), 1);
        assert_eq!(breaks(&t, 5, 5), 0);
        assert!(starts_line(&t, 0) && starts_line(&t, 3) && starts_line(&t, 7) && starts_line(&t, 9));
        assert!(!starts_line(&t, 1) && !starts_line(&t, 2) && !starts_line(&t, 4));
        assert_eq!(digits(0), 1);
        assert_eq!(digits(999), 3);
        assert_eq!(digits(1000), 4);
    }

    fn moved(marks: &[u32], pos: usize, old: &str, rem: &str, ins: &str) -> Vec<u32> {
        // `old` is the whole text before; the change replaces `rem` at `pos` by `ins`
        let (old, rem, ins) = (u(old), u(rem), u(ins));
        assert_eq!(&old[pos..pos + rem.len()], &rem[..]);
        let mut new = old[..pos].to_vec();
        new.extend_from_slice(&ins);
        new.extend_from_slice(&old[pos + rem.len()..]);
        let mut m = marks.to_vec();
        shifted(&mut m, pos, &rem, &ins, |i| starts_line(&new, i), new.len());
        m
    }

    #[test]
    fn marks_follow_edits() {
        // "aa\r\nbb\r\ncc\r\ndd": lines start at 0, 4, 8, 12
        let t = "aa\nbb\ncc\ndd";
        assert_eq!(moved(&[4, 8], 0, t, "", "x"), [5, 9], "typing before");
        assert_eq!(moved(&[4, 8], 6, t, "", "x"), [4, 9], "typing in a marked line");
        assert_eq!(moved(&[4], 4, t, "", "\n"), [6], "Enter at the start of a marked line: the mark goes down with the text");
        assert_eq!(moved(&[4], 5, t, "", "\n"), [4], "Enter inside it: the mark stays on the first half");
        assert_eq!(moved(&[4], 2, t, "\n", ""), [2], "joined to the line above");
        assert_eq!(moved(&[4, 8], 4, t, "bb\n", ""), [4], "its line deleted: the mark goes, the next one moves up");
        assert_eq!(moved(&[5], 4, t, "bb\n", ""), [] as [u32; 0]);
        assert_eq!(moved(&[12], 10, t, "\ndd", ""), [] as [u32; 0], "the last line deleted");
        assert_eq!(moved(&[12], 12, t, "dd", ""), [12], "emptied, not deleted");
        assert_eq!(moved(&[4], 4, t, "bb", ""), [4]);
        assert_eq!(moved(&[4, 8], 5, t, "b\nc", ""), [4, 5], "the tail of a line and the head of the next");
        assert_eq!(moved(&[0, 8], 0, t, "aa\nbb\ncc\ndd", ""), [] as [u32; 0], "everything deleted");
        // move line up / down: the marks travel with their lines
        assert_eq!(moved(&[4], 0, t, "aa\nbb", "bb\naa"), [0], "bb moved up");
        assert_eq!(moved(&[0], 0, t, "aa\nbb", "bb\naa"), [4], "aa moved down");
        assert_eq!(moved(&[4, 8, 12], 4, t, "bb\ncc\ndd", "cc\ndd\nbb"), [4, 8, 12]);
        assert_eq!(moved(&[5], 4, t, "bb\ncc\ndd", "cc\ndd\nbb"), [13]);
        assert_eq!(moved(&[13], 4, t, "bb\ncc\ndd", "dd\nbb\ncc"), [5], "the last line moved up over two");
        // a rewrite keeps marks by line number
        assert_eq!(moved(&[4, 12], 0, t, "aa\nbb\ncc\ndd", "dddd\nc\nbbbbb\na"), [6, 16]);
        assert_eq!(moved(&[12], 0, t, "aa\nbb\ncc\ndd", "one line"), [0]);
    }

    #[test]
    fn rotations() {
        assert_eq!(rotation(&u("a\nbb"), &u("bb\na")), Some(3));
        assert_eq!(rotation(&u("a\nb\nc"), &u("b\nc\na")), Some(3));
        assert_eq!(rotation(&u("a\nb\nc"), &u("c\na\nb")), Some(6));
        assert_eq!(rotation(&u("a\nb"), &u("a\nb")), None);
        assert_eq!(rotation(&u("ab"), &u("ba")), None);
        assert_eq!(rotation(&u("a\nb"), &u("b\nc")), None);
    }

    #[test]
    fn marks_on_a_line() {
        let m = [3u32, 10, 11, 40];
        assert_eq!(on_line(&m, 0, 2), (0, 0));
        assert_eq!(on_line(&m, 3, 5), (0, 1));
        assert_eq!(on_line(&m, 9, 12), (1, 3));
        assert_eq!(on_line(&m, 41, 50), (4, 4));
    }
}
