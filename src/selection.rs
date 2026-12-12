//! Word and logical-line selection. No timer: compare the next click to the
//! double-click using Windows' configured time and rectangle.
use super::*;

#[derive(Clone, Copy)]
pub struct DoubleClick {
    editor: HWND,
    when: u32,
    x: i32,
    y: i32,
}

impl DoubleClick {
    fn follows(self, old: Self, time: u32, width: i32, height: i32) -> bool {
        self.editor == old.editor
            && self.when.wrapping_sub(old.when) <= time
            && (self.x - old.x).abs() <= width / 2
            && (self.y - old.y).abs() <= height / 2
    }
}

#[derive(Clone, Copy)]
pub struct Drag {
    start: usize,
    end: usize,
    whole_line: bool,
}

fn range(s: &[u16], (i, ls, le): (usize, usize, usize), whole_line: bool) -> (usize, usize) {
    if !whole_line {
        return autoedit::word_at(s, ls, le, i);
    }
    // line_start/end work in document coordinates, even on a wrapped row.
    let start = lines::line_start(s, i);
    let end = lines::line_end(s, i);
    (start, (end + 2).min(s.len()))
}

// EM_POSFROMCHAR has no position past the last character of a document.
// In that case measure only the final glyph, never the entire line.
pub fn on_text(h: HWND, lp: LPARAM, lh: i32, s: &[u16], (i, ls, le): (usize, usize, usize)) -> bool {
    if i >= le || le > s.len() {
        return false;
    }
    let x = lp as i16 as i32;
    let y = (lp >> 16) as i16 as i32;
    let mut r: RECT = unsafe { zeroed() };
    sm(h, EM_GETRECT, 0, &mut r as *mut _ as isize);
    if x < r.left || y < r.top {
        return false;
    }
    let pos = sm(h, EM_POSFROMCHAR, i, 0);
    if pos == -1 {
        return false;
    }
    let left = pos as i16 as i32;
    let top = (pos >> 16) as i16 as i32;
    if i == ls && y >= top + lh && i + 1 < le {
        // EDIT can report a wrap point at the end of the preceding row.
        let next = sm(h, EM_POSFROMCHAR, i + 1, 0);
        if next != -1 && y < (next >> 16) as i16 as i32 + lh {
            return true;
        }
    }
    if x < left || y < top || y >= top + lh {
        return false;
    }
    if i + 1 < le {
        return true;
    }
    let end = sm(h, EM_POSFROMCHAR, le, 0);
    if end != -1 && (end >> 16) as i16 as i32 == top {
        return x < end as i16 as i32;
    }
    unsafe {
        let dc = GetDC(h);
        let font = sm(h, WM_GETFONT, 0, 0) as HGDIOBJ;
        let old = SelectObject(dc, font);
        let mut size: SIZE = zeroed();
        let k = if i > ls && (0xdc00..=0xdfff).contains(&s[i]) { i - 1 } else { i };
        GetTextExtentPoint32W(dc, s[k..].as_ptr(), (le - k) as i32, &mut size);
        SelectObject(dc, old);
        ReleaseDC(h, dc);
        x < left + size.cx
    }
}

fn pick(h: HWND, lh: i32, lp: LPARAM, line: bool) -> Option<Drag> {
    let hit = char_at_point(h, lh, lp)?;
    let t = Text::get(h);
    let s = t.s();
    let whole_line = line || !on_text(h, lp, lh, s, hit) || matches!(s.get(hit.0), Some(9 | 32));
    let (start, end) = range(s, hit, whole_line);
    Some(Drag { start, end, whole_line })
}

pub fn begin(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> bool {
    let now = DoubleClick { editor: h, when: unsafe { GetMessageTime() } as u32, x: lp as i16 as i32, y: (lp >> 16) as i16 as i32 };
    let last = app().last_double.take();
    let triple = m == WM_LBUTTONDOWN
        && wp & (MK_CONTROL | MK_SHIFT) == 0
        && last.is_some_and(|old| unsafe {
            now.follows(old, GetDoubleClickTime(), GetSystemMetrics(SM_CXDOUBLECLK), GetSystemMetrics(SM_CYDOUBLECLK))
        });
    let line = triple || gutter::hit(h, lp);
    if !line && m != WM_LBUTTONDBLCLK {
        return false;
    }
    let Some(drag) = pick(h, app().line_h.max(1), lp, line) else { return false };
    cur_doc().hist.seal();
    unsafe {
        SetFocus(h);
    }
    sm(h, EM_SETSEL, drag.start, drag.end as isize);
    unsafe {
        SetCapture(h);
    }
    app().drag_selection = Some(drag);
    if m == WM_LBUTTONDBLCLK && !drag.whole_line {
        app().last_double = Some(now);
    }
    true
}

impl Drag {
    fn through(self, (s, e): (usize, usize)) -> (usize, usize) {
        if s < self.start { (self.end, s) } else { (self.start, e.max(self.end)) }
    }
}

pub fn extend(h: HWND, lp: LPARAM) {
    let Some(drag) = app().drag_selection else { return };
    let Some(hit) = char_under(lp) else { return };
    let (start, end) = drag.through(range(Text::get(h).s(), hit, drag.whole_line));
    if (start, end) != (drag.start, drag.end) {
        app().last_double = None;
    }
    if sel_of(h) != (start.min(end), start.max(end)) {
        sm(h, EM_SETSEL, start, end as isize);
        sm(h, EM_SCROLLCARET, 0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triple_click_respects_windows_rectangle_and_clock_wrap() {
        let click = DoubleClick { editor: null_mut(), when: u32::MAX - 40, x: 25, y: 30 };
        let next = DoubleClick { when: 20, x: 27, ..click };
        assert!(next.follows(click, 100, 4, 4));
        assert!(!next.follows(click, 50, 4, 4));
        assert!(!next.follows(click, 100, 2, 4));
        assert!(!DoubleClick { y: 35, ..next }.follows(click, 100, 4, 4));
    }

    #[test]
    fn drag_includes_blank_lines_and_logical_wrapped_rows() {
        let s = "abc\r\n\r\nlong wrapped line\r\nlast".encode_utf16().collect::<Vec<_>>();
        let d = Drag { start: 5, end: 7, whole_line: true };
        assert_eq!(range(&s, (5, 5, 5), true), (5, 7));
        assert_eq!(d.through(range(&s, (1, 0, 3), true)), (7, 0));
        assert_eq!(d.through(range(&s, (14, 12, 20), true)), (5, 26));
        assert_eq!(range(&s, (29, 26, 30), true), (26, 30));
    }

    #[test]
    fn native_edit_word_gutter_and_empty_space() {
        unsafe {
            let h = CreateWindowExW(
                0,
                w("EDIT").as_ptr(),
                w("class Test {}\r\nlast Test").as_ptr(),
                WS_POPUP | ES_MULTILINE | ES_AUTOHSCROLL,
                0,
                0,
                800,
                200,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!h.is_null());
            let font = GetStockObject(ANSI_FIXED_FONT) as HFONT;
            sm(h, WM_SETFONT, font as usize, 0);
            let lh = text_height(font);
            let check = |i, offset, line, expected| {
                let pt = sm(h, EM_POSFROMCHAR, i, 0) + ((lh as isize / 2) << 16) + offset;
                let d = pick(h, lh, pt, line).unwrap();
                assert_eq!((d.start, d.end, d.whole_line), expected);
            };
            for i in 6..10 {
                check(i, 1, false, (6, 10, false));
                check(i, 1, true, (0, 15, true));
            }
            check(5, 1, false, (0, 15, true));
            check(12, 200, false, (0, 15, true));
            check(23, 1, false, (20, 24, false));
            check(23, 200, false, (15, 24, true));
            DestroyWindow(h);
        }
    }
}
