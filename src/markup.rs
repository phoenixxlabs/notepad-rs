//! HTML typing help that knows about tags:
//! - `>` that ends an opening tag adds its closing tag after the caret: `<div class="a">|</div>`.
//! - `/` typed after `<` finishes the innermost element still open: `</ul>`.
//! - With the caret in a tag, the tag it pairs with is outlined, and editing the name renames the
//!   partner too, as one undo step.
//!
//! Everything reads the text in place, on the keystroke or caret move that needs it, and keeps only
//! the two name ranges of the outlined pair. Finding a partner reads at most LIMIT units.

use crate::autoedit::{caret, line_start, put};
use crate::syntax::{self, Lang, Where};
use crate::undo::Kind;
use crate::*;

const LIMIT: usize = 1 << 20;
const LT: u16 = b'<' as u16;
const GT: u16 = b'>' as u16;
const SL: u16 = b'/' as u16;
const BS: u16 = 8;
/// How far back the tag the caret is in may start.
const TAG_SPAN: usize = 4096;
/// Elements whose content is text up to their closing tag.
const RAW: [&str; 4] = ["script", "style", "textarea", "title"];

pub type Span = (usize, usize);
/// A tag name and its partner's.
pub type Pair = (Span, Span);

fn lower(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c }
}
fn is_alpha(c: u16) -> bool {
    c < 128 && (c as u8).is_ascii_alphabetic()
}
pub fn is_name(c: u16) -> bool {
    c < 128 && ((c as u8).is_ascii_alphanumeric() || b"-_:.".contains(&(c as u8)))
}
fn same(s: &[u16], a: Span, b: Span, xml: bool) -> bool {
    a.1 == b.1 && (0..a.1).all(|k| if xml { s[a.0 + k] == s[b.0 + k] } else { lower(s[a.0 + k]) == lower(s[b.0 + k]) })
}
fn named(s: &[u16], n: Span, w: &str) -> bool {
    n.1 == w.len() && w.bytes().enumerate().all(|(k, b)| lower(s[n.0 + k]) == b as u16)
}
fn void(s: &[u16], n: Span, xml: bool) -> bool {
    !xml && crate::format::html_void(&s[n.0..n.0 + n.1])
}
fn starts(s: &[u16], i: usize, w: &str) -> bool {
    w.bytes().enumerate().all(|(k, b)| s.get(i + k).is_some_and(|&c| lower(c) == b as u16))
}

/// Is the open document XML rather than HTML (no void elements, names match exactly)?
pub fn xml_doc() -> bool {
    let a = app();
    a.cur < a.docs.len() && syntax::markup(a.cur) == Some(true)
}

#[derive(Clone, Copy)]
pub struct Tag {
    pub start: usize,
    pub end: usize,
    pub name: Span,
    pub close: bool,
    pub selfc: bool,
}

/// The tag that starts at `i` (where s[i] is '<'), if it is one: its name, and its end past quoted
/// attribute values. `stop` bounds the search.
pub fn tag_at(s: &[u16], i: usize, stop: usize) -> Option<Tag> {
    let stop = stop.min(s.len());
    let close = s.get(i + 1) == Some(&SL);
    let ns = i + 1 + close as usize;
    if !s.get(ns).is_some_and(|&c| is_alpha(c)) {
        return None;
    }
    let mut ne = ns;
    while ne < stop && is_name(s[ne]) {
        ne += 1;
    }
    let (mut k, mut q) = (ne, 0u16);
    while k < stop {
        let c = s[k];
        if q != 0 {
            if c == q {
                q = 0;
            }
        } else if c == b'"' as u16 || c == b'\'' as u16 {
            q = c;
        } else if c == GT {
            break;
        } else if c == LT {
            return None; // another tag starts first: this one was never finished
        }
        k += 1;
    }
    if k >= stop {
        return None;
    }
    Some(Tag { start: i, end: k + 1, name: (ns, ne - ns), close, selfc: s[k - 1] == SL })
}

/// The tags from `i` to `stop`, past comments, declarations and the text of raw elements.
pub struct Tags<'a> {
    pub s: &'a [u16],
    pub i: usize,
    pub stop: usize,
    /// inside this raw element: its text runs to its closing tag
    pub raw: Option<Span>,
}

impl Iterator for Tags<'_> {
    type Item = Tag;
    fn next(&mut self) -> Option<Tag> {
        let s = self.s;
        if let Some(n) = self.raw.take() {
            let mut k = self.i;
            loop {
                let p = (k..self.stop.saturating_sub(1)).find(|&p| s[p] == LT && s[p + 1] == SL)?;
                let at = p + 2;
                if at + n.1 <= s.len()
                    && (0..n.1).all(|x| lower(s[at + x]) == lower(s[n.0 + x]))
                    && !s.get(at + n.1).is_some_and(|&c| is_name(c))
                {
                    self.i = p;
                    break;
                }
                k = p + 2;
            }
        }
        while self.i < self.stop {
            let i = match s[self.i..self.stop].iter().position(|&c| c == LT) {
                Some(k) => self.i + k,
                None => {
                    self.i = self.stop;
                    return None;
                }
            };
            if starts(s, i, "<!--") {
                let e = (i + 4..self.stop.saturating_sub(2)).find(|&k| starts(s, k, "-->"));
                self.i = e.map_or(self.stop, |e| e + 3);
                continue;
            }
            if matches!(s.get(i + 1), Some(&c) if c == b'!' as u16 || c == b'?' as u16) {
                self.i = s[i..self.stop].iter().position(|&c| c == GT).map_or(self.stop, |k| i + k + 1);
                continue;
            }
            match tag_at(s, i, self.stop) {
                Some(t) => {
                    self.i = t.end;
                    if !t.close && !t.selfc && RAW.iter().any(|w| named(s, t.name, w)) {
                        self.raw = Some(t.name);
                    }
                    return Some(t);
                }
                None => self.i = i + 1,
            }
        }
        None
    }
}

/// Elements still open at `to`, reading from `from`: their names, innermost last, into `st`.
fn open_elements(s: &[u16], from: usize, to: usize, xml: bool, st: &mut [Span; 128]) -> usize {
    let mut n = 0;
    for t in (Tags { s, i: from, stop: to, raw: None }) {
        if t.close {
            if let Some(j) = (0..n).rev().find(|&j| same(s, st[j], t.name, xml)) {
                n = j;
            }
            continue;
        }
        if t.selfc || void(s, t.name, xml) {
            continue;
        }
        if !xml {
            while n > 0 && crate::format::implied(s, st[n - 1], t.name) {
                n -= 1;
            }
        }
        if n == st.len() {
            st.copy_within(1.., 0);
            n -= 1;
        }
        st[n] = t.name;
        n += 1;
    }
    n
}

/// Where reading for open elements starts: the document start, or a line start LIMIT units back.
fn scan_from(s: &[u16], to: usize) -> usize {
    if to <= LIMIT { 0 } else { line_start(s, to - LIMIT) }
}

/// The closing tag to add when `>` is typed at `ss`, if that `>` ends an opening tag.
pub fn closer_for(s: &[u16], ss: usize, xml: bool) -> Option<Vec<u16>> {
    if ss > s.len() {
        return None;
    }
    let lo = ss.saturating_sub(TAG_SPAN);
    let lt = (lo..ss).rev().find(|&k| s[k] == LT || s[k] == GT).filter(|&k| s[k] == LT)?;
    let body = &s[lt + 1..ss];
    if !body.first().is_some_and(|&c| is_alpha(c)) || body.last() == Some(&SL) {
        return None;
    }
    // not inside a quoted attribute value
    let mut q = 0u16;
    for &c in body {
        if q != 0 {
            if c == q {
                q = 0;
            }
        } else if c == b'"' as u16 || c == b'\'' as u16 {
            q = c;
        }
    }
    if q != 0 {
        return None;
    }
    let n = body.iter().take_while(|&&c| is_name(c)).count();
    let name = (lt + 1, n);
    if void(s, name, xml) || syntax::html_where(s, lt) != Where::Text {
        return None;
    }
    // already closed right there (typing over an existing tag)
    let after = &s[ss..];
    if after.len() >= n + 2 && after[0] == LT && after[1] == SL && (0..n).all(|k| lower(after[2 + k]) == lower(s[lt + 1 + k])) {
        return None;
    }
    let mut v = vec![GT, LT, SL];
    v.extend_from_slice(&s[lt + 1..lt + 1 + n]);
    v.push(GT);
    Some(v)
}

/// What to add when `/` is typed right after a `<` at `ss`: the rest of the innermost open element's
/// closing tag.
pub fn finish_for(s: &[u16], ss: usize, xml: bool) -> Option<Vec<u16>> {
    if ss == 0 || ss > s.len() || s[ss - 1] != LT || s.get(ss).is_some_and(|&c| is_name(c)) {
        return None;
    }
    if syntax::html_where(s, ss - 1) == Where::Comment {
        return None;
    }
    let mut st = [(0usize, 0usize); 128];
    let n = open_elements(s, scan_from(s, ss), ss - 1, xml, &mut st);
    let name = st[..n].last()?;
    let mut v = vec![SL];
    v.extend_from_slice(&s[name.0..name.0 + name.1]);
    v.push(GT);
    Some(v)
}

/// With the caret at `caret` inside a tag: (that tag's name, its partner's name).
pub fn pair_at(s: &[u16], caret: usize, xml: bool) -> Option<Pair> {
    let t = tag_around(s, caret)?;
    let lt = t.start;
    if t.close {
        let mut st = [(0usize, 0usize); 128];
        let n = open_elements(s, scan_from(s, lt), lt, xml, &mut st);
        let j = (0..n).rev().find(|&j| same(s, st[j], t.name, xml))?;
        return Some((t.name, st[j]));
    }
    if t.selfc || void(s, t.name, xml) {
        return None;
    }
    let raw = RAW.iter().any(|w| named(s, t.name, w)).then_some(t.name);
    let mut depth = 0usize;
    for u in (Tags { s, i: t.end, stop: (t.end + LIMIT).min(s.len()), raw }) {
        if !same(s, u.name, t.name, xml) {
            continue;
        }
        if u.close {
            if depth == 0 {
                return Some((t.name, u.name));
            }
            depth -= 1;
        } else if !u.selfc {
            depth += 1;
        }
    }
    None
}

/// The tag the caret is in (in the page's text, not a comment or script).
pub fn tag_around(s: &[u16], caret: usize) -> Option<Tag> {
    if caret == 0 || caret > s.len() {
        return None;
    }
    let lo = caret.saturating_sub(TAG_SPAN);
    let lt = (lo..caret).rev().find(|&k| s[k] == LT || s[k] == GT).filter(|&k| s[k] == LT)?;
    let t = tag_at(s, lt, (lt + TAG_SPAN).min(s.len()))?;
    (caret < t.end && syntax::html_where(s, lt) == Where::Text).then_some(t)
}

/// Each attribute of tag `t`: its name, and its value without quotes (None for a bare attribute).
/// Stops when `f` returns false.
pub fn attrs(s: &[u16], t: &Tag, mut f: impl FnMut(Span, Option<Span>) -> bool) {
    let sp = |c: u16| matches!(c, 0x20 | 0x09 | 0x0A | 0x0D | 0x0C);
    let end = t.end.saturating_sub(1).min(s.len());
    let mut i = t.name.0 + t.name.1;
    loop {
        while i < end && (sp(s[i]) || s[i] == SL) {
            i += 1;
        }
        if i >= end {
            return;
        }
        let ns = i;
        while i < end && !sp(s[i]) && !matches!(s[i], 0x3D | 0x3E | 0x2F) {
            i += 1;
        }
        let name = (ns, i - ns);
        let mut k = i;
        while k < end && sp(s[k]) {
            k += 1;
        }
        if k >= end || s[k] != b'=' as u16 {
            if name.1 == 0 {
                i += 1;
                continue;
            }
            if !f(name, None) {
                return;
            }
            continue;
        }
        k += 1;
        while k < end && sp(s[k]) {
            k += 1;
        }
        let (vs, ve, next) = if k < end && (s[k] == b'"' as u16 || s[k] == b'\'' as u16) {
            let q = s[k];
            let e = (k + 1..end).find(|&x| s[x] == q).unwrap_or(end);
            (k + 1, e, e + 1)
        } else {
            let e = (k..end).find(|&x| sp(s[x])).unwrap_or(end);
            (k, e, e)
        };
        if !f(name, Some((vs, ve))) {
            return;
        }
        i = next;
    }
}

/// Frame the text s[p..p+n] in editor `h` (one line only), for client rows y0..y1.
pub fn outline(dc: HDC, h: HWND, (p, n): Span, colour: u32, thick: i32, y0: i32, y1: i32) {
    let lh = app().line_h.max(1);
    let len = unsafe { GetWindowTextLengthW(h) } as usize;
    let end = p + n;
    if end >= len {
        return;
    }
    let at = |q: usize| {
        let pt = sm(h, EM_POSFROMCHAR, q, 0);
        (pt != -1).then_some(((pt & 0xFFFF) as i16 as i32, ((pt >> 16) & 0xFFFF) as i16 as i32))
    };
    let (Some((x0, y)), Some((x1, y2))) = (at(p), at(end)) else { return };
    if y != y2 || y + lh <= y0 || y >= y1 || x1 <= x0 {
        return;
    }
    unsafe {
        let br = CreateSolidBrush(colour);
        for k in 0..thick {
            let rc = RECT { left: x0 - 1 - k, top: y + k, right: x1 + 1 + k, bottom: y + lh - k };
            FrameRect(dc, &rc, br);
        }
        DeleteObject(br as HGDIOBJ);
    }
}

/// `>` typed: close the tag it ends.
pub fn close_tag(h: HWND, ss: usize) -> bool {
    let xml = xml_doc();
    let v = {
        let t = Text::get(h);
        closer_for(t.s(), ss, xml)
    };
    let Some(v) = v else { return false };
    put(h, ss, ss, &v, Kind::Type);
    caret(h, ss + 1);
    true
}

/// `/` typed after `<`: finish the closing tag of the innermost open element.
pub fn finish_tag(h: HWND, ss: usize) -> bool {
    let xml = xml_doc();
    let v = {
        let t = Text::get(h);
        finish_for(t.s(), ss, xml)
    };
    let Some(v) = v else { return false };
    put(h, ss, ss, &v, Kind::Type);
    caret(h, ss + v.len());
    true
}

/// Work out the pair for the caret again; the rows of an outline that moved are repainted.
pub fn refresh(h: HWND) -> (Option<Pair>, Option<Pair>) {
    let a = app();
    let old = a.tag_pair;
    let new = if a.cur < a.docs.len() && syntax::lang_of(a.cur) == Lang::Html {
        let (ss, se) = get_sel();
        if ss == se {
            let xml = xml_doc();
            let t = Text::get(h);
            pair_at(t.s(), ss, xml)
        } else {
            None
        }
    } else {
        None
    };
    a.tag_pair = new;
    (old, new)
}

/// Outline both names of the pair, for client rows y0..y1 of `dc`.
pub fn draw(dc: HDC, h: HWND, y0: i32, y1: i32) {
    let a = app();
    let Some((m, o)) = a.tag_pair else { return };
    let colour = if a.dark { 0x00707070 } else { 0x00B4B4B4 };
    for r in [m, o] {
        outline(dc, h, r, colour, 1, y0, y1);
    }
}

/// A letter or Backspace in a tag name that has a partner: the partner's name changes with it.
pub fn rename(h: HWND, c: u16, ss: usize, se: usize) -> bool {
    let Some((m, o)) = app().tag_pair else { return false };
    if ss != se || ss < m.0 || ss > m.0 + m.1 {
        return false;
    }
    let mut name: Vec<u16> = {
        let t = Text::get(h);
        let s = t.s();
        if m.0 + m.1 > s.len() || o.0 + o.1 > s.len() || !same(s, m, o, false) {
            return false;
        }
        s[m.0..m.0 + m.1].to_vec()
    };
    let k = ss - m.0;
    if c == BS {
        if k == 0 || m.1 == 1 {
            return false; // Backspace takes the '<' or '/', or would leave no name
        }
        name.remove(k - 1);
    } else if is_name(c) && (k > 0 || is_alpha(c)) {
        name.insert(k, c);
    } else {
        return false;
    }
    let d = cur_doc();
    d.hist.seal();
    let depth = d.hist.depth();
    // the partner first, then this tag, so the caret comes back here on undo
    put(h, o.0, o.0 + o.1, &name, Kind::Other);
    let shift = if o.0 < m.0 { name.len() as isize - m.1 as isize } else { 0 };
    let ms = (m.0 as isize + shift) as usize;
    put(h, ms, ms + m.1, &name, Kind::Other);
    let at = if c == BS { ss - 1 } else { ss + 1 };
    caret(h, (at as isize + shift) as usize);
    let d = cur_doc();
    if d.hist.depth() == depth + 2 {
        d.hist.join_newest((ss, ss));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn st(v: Option<Vec<u16>>) -> String {
        v.map(|v| String::from_utf16_lossy(&v)).unwrap_or_default()
    }
    // closer_for and finish_for call syntax::html_where, which only lexes: no window needed.
    #[test]
    fn closing_tags() {
        let at = |s: &str| (u(&s.replace('|', "")), s.find('|').unwrap());
        let (s, p) = at("<div class=\"a\"|");
        assert_eq!(st(closer_for(&s, p, false)), "></div>");
        let (s, p) = at("<br|");
        assert_eq!(st(closer_for(&s, p, false)), "");
        let (s, p) = at("<link|");
        assert_eq!(st(closer_for(&s, p, true)), "></link>"); // XML has no void elements
        let (s, p) = at("<a title=\"x|");
        assert_eq!(st(closer_for(&s, p, false)), "");
        let (s, p) = at("<img src=x /|");
        assert_eq!(st(closer_for(&s, p, false)), "");
        let (s, p) = at("<!-- <p| -->");
        assert_eq!(st(closer_for(&s, p, false)), "");
        let (s, p) = at("<script>if (a<b|</script>");
        assert_eq!(st(closer_for(&s, p, false)), "");
        let (s, p) = at("<p|</p>");
        assert_eq!(st(closer_for(&s, p, false)), "");
        let (s, p) = at("<ul><li>a<li>b<|");
        assert_eq!(st(finish_for(&s, p, false)), "/li>");
        let (s, p) = at("<ul><li>a</li><|");
        assert_eq!(st(finish_for(&s, p, false)), "/ul>");
        let (s, p) = at("<div><!-- <p> --><script>var x = '<b>';</script><|");
        assert_eq!(st(finish_for(&s, p, false)), "/div>");
        let (s, p) = at("<div><br><img src=x><|");
        assert_eq!(st(finish_for(&s, p, false)), "/div>");
    }
    #[test]
    fn pairs() {
        let s = u("<div><div class=\"a\">x</div><p>y</div>");
        // caret in the outer <div>: its partner is the last </div> (the <p> is closed for it)
        let p = pair_at(&s, 2, false).unwrap();
        assert_eq!((p.0.0, p.1.0), (1, 33));
        // caret in the inner closing tag
        let p = pair_at(&s, 25, false).unwrap();
        assert_eq!((p.0.0, p.1.0), (23, 6));
        assert!(pair_at(&s, 21, false).is_none()); // in the text
        let s = u("<br><img src=\"a>b\">");
        assert!(pair_at(&s, 2, false).is_none());
    }
}
