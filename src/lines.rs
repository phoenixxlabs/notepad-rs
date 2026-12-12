//! Line tools: sort, remove duplicates, trim, change case, duplicate, move, join, delete.
//!
//! Each one is a single replacement of the text it touches, so it is one undo step. They work on the
//! selected lines (a line counts as soon as any of it is selected) or on the caret's line; sorting,
//! removing duplicates and trimming take the whole text when nothing is selected, and changing case
//! takes the word at the caret.
//!
//! A line ends at CR LF, which is the only line break the EDIT control knows.
//!
//! Memory: the lines are slices of the control's own text; the only copy made is the replacement
//! text, freed as soon as the control has taken it.

use super::*;
use core::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Op {
    SortAz,
    SortZa,
    Dedup,
    Trim,
    Dup,
    Up,
    Down,
    Join,
    Delete,
    Upper,
    Lower,
    Title,
}

/// Menu order: command `ID_LINE0 + n` runs `OPS[n]`.
pub const OPS: [Op; 12] =
    [Op::SortAz, Op::SortZa, Op::Dedup, Op::Trim, Op::Dup, Op::Up, Op::Down, Op::Join, Op::Delete, Op::Upper, Op::Lower, Op::Title];

/// One replacement: `text` goes where `a..b` was, then `sel` is selected. `said` is shown in the menu row.
#[derive(Debug, PartialEq)]
pub struct Edit {
    pub a: usize,
    pub b: usize,
    pub text: Vec<u16>,
    pub sel: (usize, usize),
    pub said: Option<String>,
}

const SP: u16 = b' ' as u16;
const TAB: u16 = 9;

fn blank(c: u16) -> bool {
    c == SP || c == TAB
}

/// Start of the line holding position `i`.
pub fn line_start(t: &[u16], i: usize) -> usize {
    let mut i = i.min(t.len());
    while i > 0 && !(t[i - 1] == LF && i >= 2 && t[i - 2] == CR) {
        i -= 1;
    }
    i
}

/// End of the line holding position `i`: its CR, or the end of the text.
pub fn line_end(t: &[u16], i: usize) -> usize {
    let mut i = i.min(t.len());
    // inside a CR LF pair, the line that ends there is meant
    if i > 0 && i < t.len() && t[i] == LF && t[i - 1] == CR {
        return i - 1;
    }
    while i < t.len() && !(t[i] == CR && t.get(i + 1) == Some(&LF)) {
        i += 1;
    }
    i
}

/// The whole lines a selection touches, without the last one's line break. A selection that ends at the
/// start of a line doesn't touch that line.
pub fn block(t: &[u16], s: usize, e: usize) -> (usize, usize) {
    let (s, e) = (s.min(t.len()), e.min(t.len()));
    let a = line_start(t, s);
    let e = if e > s && e >= 2 && line_start(t, e) == e { e - 2 } else { e };
    (a, line_end(t, e.max(a)))
}

/// Everything, leaving a final line break where it is.
fn whole(t: &[u16]) -> (usize, usize) {
    let n = t.len();
    (0, if n >= 2 && t[n - 2] == CR && t[n - 1] == LF { n - 2 } else { n })
}

fn split(t: &[u16]) -> Vec<&[u16]> {
    let mut v = Vec::new();
    let mut from = 0;
    let mut i = 0;
    while i + 1 < t.len() {
        if t[i] == CR && t[i + 1] == LF {
            v.push(&t[from..i]);
            i += 2;
            from = i;
        } else {
            i += 1;
        }
    }
    v.push(&t[from..]);
    v
}

fn join(v: &[&[u16]]) -> Vec<u16> {
    let mut o = Vec::with_capacity(v.iter().map(|l| l.len() + 2).sum());
    for (k, l) in v.iter().enumerate() {
        if k > 0 {
            o.extend([CR, LF]);
        }
        o.extend_from_slice(l);
    }
    o
}

/// The order Explorer lists names in: by the rules of the user's language, with runs of digits read as
/// numbers ("line 2" before "line 10"). Lines the language holds equal fall back to their code units,
/// so the result never depends on the order they came in.
fn order(a: &[u16], b: &[u16]) -> Ordering {
    const SORT_DIGITSASNUMBERS: u32 = 8;
    if a.is_empty() || b.is_empty() {
        return a.len().cmp(&b.len());
    }
    let r =
        unsafe { CompareStringEx(null(), SORT_DIGITSASNUMBERS, a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, null(), null(), 0) };
    match r {
        1 => Ordering::Less,
        3 => Ordering::Greater,
        _ => a.cmp(b),
    }
}

pub fn sort(t: &[u16], descending: bool) -> Vec<u16> {
    let mut v = split(t);
    if descending {
        v.sort_by(|a, b| order(b, a));
    } else {
        v.sort_by(|a, b| order(a, b));
    }
    join(&v)
}

/// Every line once, the first of each kept where it is. Gives the text and how many lines went.
pub fn dedup(t: &[u16]) -> (Vec<u16>, usize) {
    let v = split(t);
    let mut seen = std::collections::BTreeSet::new();
    let kept: Vec<&[u16]> = v.iter().copied().filter(|l| seen.insert(*l)).collect();
    (join(&kept), v.len() - kept.len())
}

/// Spaces and tabs at the ends of lines removed. Gives the text and how many lines had some.
pub fn trim(t: &[u16]) -> (Vec<u16>, usize) {
    let mut n = 0;
    let v: Vec<&[u16]> = split(t)
        .into_iter()
        .map(|l| {
            let end = l.iter().rposition(|&c| !blank(c)).map_or(0, |p| p + 1);
            n += (end < l.len()) as usize;
            &l[..end]
        })
        .collect();
    (join(&v), n)
}

fn upper(t: &mut [u16]) {
    unsafe { CharUpperBuffW(t.as_mut_ptr(), t.len() as u32) };
}

fn lower(t: &mut [u16]) {
    unsafe { CharLowerBuffW(t.as_mut_ptr(), t.len() as u32) };
}

fn letter(c: u16) -> bool {
    unsafe { IsCharAlphaW(c) != 0 }
}

/// Each word with a capital first and the rest small. An apostrophe inside a word doesn't start a new
/// one ("don't" becomes "Don't").
fn title(t: &mut [u16]) {
    lower(t);
    let mut inside = false;
    for i in 0..t.len() {
        let c = t[i];
        if letter(c) {
            if !inside {
                upper(&mut t[i..i + 1]);
            }
            inside = true;
        } else {
            let apostrophe = (c == 0x27 || c == 0x2019) && inside && t.get(i + 1).is_some_and(|&n| letter(n));
            inside = apostrophe || (inside && unsafe { IsCharAlphaNumericW(c) != 0 });
        }
    }
}

/// The word around position `i`, if it is in or beside one.
fn word_at(t: &[u16], i: usize) -> Option<(usize, usize)> {
    let i = i.min(t.len());
    let (mut a, mut b) = (i, i);
    while a > 0 && is_word(t[a - 1]) {
        a -= 1;
    }
    while b < t.len() && is_word(t[b]) {
        b += 1;
    }
    (b > a).then_some((a, b))
}

fn count(n: usize, what: &str) -> String {
    format!("{} {}{}", n, what, if n == 1 { "" } else { "s" })
}

/// What `op` does to text `t` with `s..e` selected, or None when there is nothing for it to do.
pub fn plan(op: Op, t: &[u16], s: usize, e: usize) -> Option<Edit> {
    let (s, e) = (s.min(t.len()), e.min(t.len()));
    let (s, e) = (s.min(e), s.max(e));
    let len = t.len();
    match op {
        Op::SortAz | Op::SortZa | Op::Dedup | Op::Trim => {
            let (a, b) = if s == e { whole(t) } else { block(t, s, e) };
            let old = &t[a..b];
            let (text, said) = match op {
                Op::Dedup => {
                    let (o, n) = dedup(old);
                    (o, format!("Removed {}", count(n, "duplicate line")))
                }
                Op::Trim => {
                    let (o, n) = trim(old);
                    (o, format!("Trimmed {}", count(n, "line")))
                }
                _ => {
                    let o = sort(old, op == Op::SortZa);
                    let n = split(old).len();
                    (o, format!("Sorted {}", count(n, "line")))
                }
            };
            if text == old {
                return None;
            }
            // a selection stays on the lines it was on; a caret stays where it was
            let sel = if s == e {
                let at = s.min(a + text.len() + (len - b));
                (at, at)
            } else {
                (a, a + text.len())
            };
            Some(Edit { a, b, text, sel, said: Some(said) })
        }
        Op::Upper | Op::Lower | Op::Title => {
            let (a, b) = if s == e { word_at(t, s)? } else { (s, e) };
            let mut text = t[a..b].to_vec();
            match op {
                Op::Upper => upper(&mut text),
                Op::Lower => lower(&mut text),
                _ => title(&mut text),
            }
            if text == t[a..b] {
                return None;
            }
            Some(Edit { a, b, text, sel: (s, e), said: None })
        }
        Op::Dup => {
            let (a, b) = block(t, s, e);
            let mut text = vec![CR, LF];
            text.extend_from_slice(&t[a..b]);
            let by = text.len();
            Some(Edit { a: b, b, text, sel: (s + by, e + by), said: None })
        }
        Op::Up => {
            let (a, b) = block(t, s, e);
            if a < 2 {
                return None;
            }
            let pa = line_start(t, a - 2);
            let mut text = t[a..b].to_vec();
            text.extend([CR, LF]);
            text.extend_from_slice(&t[pa..a - 2]);
            let by = a - pa;
            Some(Edit { a: pa, b, text, sel: (s - by, e.min(b) - by), said: None })
        }
        Op::Down => {
            let (a, b) = block(t, s, e);
            if b + 2 > len {
                return None;
            }
            let nb = line_end(t, b + 2);
            let mut text = t[b + 2..nb].to_vec();
            text.extend([CR, LF]);
            text.extend_from_slice(&t[a..b]);
            let by = nb - b;
            Some(Edit { a, b: nb, text, sel: (s + by, e.min(b) + by), said: None })
        }
        Op::Join => {
            // one line: with the next one; several: all of them
            let (a, mut b) = block(t, s, e);
            if line_end(t, a) == b {
                if b + 2 > len {
                    return None;
                }
                b = line_end(t, b + 2);
            }
            let mut text: Vec<u16> = Vec::with_capacity(b - a);
            for (k, l) in split(&t[a..b]).into_iter().enumerate() {
                let st = if k == 0 { 0 } else { l.iter().position(|&c| !blank(c)).unwrap_or(l.len()) };
                let l = &l[st..];
                if k > 0 && !l.is_empty() && text.last().is_some_and(|&c| !blank(c)) {
                    text.push(SP);
                }
                text.extend_from_slice(l);
            }
            let sel = if s == e { (s.min(a + text.len()), s.min(a + text.len())) } else { (a, a + text.len()) };
            Some(Edit { a, b, text, sel, said: None })
        }
        Op::Delete => {
            let (a, b) = block(t, s, e);
            // with the line break after it, or the one before when it is the last line
            let (a, b) = if b + 2 <= len {
                (a, b + 2)
            } else if a >= 2 {
                (a - 2, b)
            } else {
                (a, b)
            };
            if a == b {
                return None;
            }
            let at = if b == len && a > 0 { line_start(t, a) } else { a };
            Some(Edit { a, b, text: Vec::new(), sel: (at, at), said: None })
        }
    }
}

/// Run a line tool on the focused editor.
pub fn run(op: Op) {
    let a = app();
    if unsafe { GetFocus() } != a.edit && unsafe { !GetFocus().is_null() } {
        return; // the keyboard is in the find bar or the search box
    }
    if locked(true) {
        return;
    }
    let (s, e) = get_sel();
    let Some(ed) = ({
        let t = Text::get(a.edit);
        plan(op, t.s(), s, e)
    }) else {
        return;
    };
    cur_doc().hist.seal();
    paint::held(|| {
        sm(a.edit, EM_SETSEL, ed.a, ed.b as isize);
        replace_sel(&ed.text);
        let len = unsafe { GetWindowTextLengthW(a.edit) } as usize;
        sm(a.edit, EM_SETSEL, ed.sel.0.min(len), ed.sel.1.min(len) as isize);
        sm(a.edit, EM_SCROLLCARET, 0, 0);
    });
    cur_doc().hist.seal();
    if let Some(said) = ed.said {
        report(true, said);
    }
    update_pos();
    if ed.text.len() > 1 << 20 {
        heap_trim();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.replace('\n', "\r\n").encode_utf16().collect()
    }

    /// Run `op` on a text where `|` is the caret, or `[` `]` bound the selection; the result is marked
    /// the same way. "-" when there was nothing to do.
    fn go(op: Op, src: &str) -> String {
        let src: Vec<u16> = src.replace('\n', "\r\n").encode_utf16().collect();
        let find = |c: char| src.iter().position(|&x| x == c as u16);
        let (mut t, s, e) = (src.clone(), find('[').or(find('|')), find(']'));
        t.retain(|&c| c != '[' as u16 && c != ']' as u16 && c != '|' as u16);
        let s = s.unwrap_or(0);
        let e = e.map_or(s, |e| e - 1);
        let Some(ed) = plan(op, &t, s, e) else { return "-".into() };
        let mut o = t[..ed.a].to_vec();
        o.extend_from_slice(&ed.text);
        o.extend_from_slice(&t[ed.b..]);
        let (x, y) = (ed.sel.0.min(o.len()), ed.sel.1.min(o.len()));
        if x == y {
            o.insert(x, '|' as u16);
        } else {
            o.insert(y, ']' as u16);
            o.insert(x, '[' as u16);
        }
        String::from_utf16_lossy(&o).replace("\r\n", "\n")
    }

    #[test]
    fn bounds() {
        let t = u("ab\ncd\n\nef");
        assert_eq!(line_start(&t, 0), 0);
        assert_eq!(line_start(&t, 5), 4);
        assert_eq!(line_end(&t, 5), 6);
        assert_eq!(line_end(&t, 3), 2, "between CR and LF is still the first line");
        assert_eq!(block(&t, 1, 1), (0, 2));
        assert_eq!(block(&t, 1, 5), (0, 6));
        assert_eq!(block(&t, 0, 4), (0, 2), "a selection ending at a line start leaves that line out");
        assert_eq!(block(&t, 8, 8), (8, 8), "an empty line");
        assert_eq!(block(&t, t.len(), t.len()), (10, 12));
    }

    #[test]
    fn sorting() {
        assert_eq!(go(Op::SortAz, "pear\napple\nfig|"), "apple\nfig\npear|");
        assert_eq!(go(Op::SortZa, "|pear\napple\nfig"), "|pear\nfig\napple");
        assert_eq!(go(Op::SortAz, "line 10\nline 2\nline 1\n"), "|line 1\nline 2\nline 10\n", "digits as numbers; the last break stays");
        assert_eq!(go(Op::SortAz, "b\nB\na\nA"), "|a\nA\nb\nB");
        assert_eq!(go(Op::SortAz, "z\n[c\nb\na]\ny"), "z\n[a\nb\nc]\ny", "only the selected lines");
        assert_eq!(go(Op::SortAz, "z\n[c\nb\n]a"), "z\n[b\nc]\na");
        assert_eq!(go(Op::SortAz, "a\nb\nc"), "-");
        assert_eq!(go(Op::SortAz, "b\n\na"), "|\na\nb", "empty lines first");
    }

    #[test]
    fn duplicates_and_trimming() {
        assert_eq!(go(Op::Dedup, "a\nb\na\nc\nb\n"), "|a\nb\nc\n");
        assert_eq!(go(Op::Dedup, "a\nA\na "), "-", "exact lines only");
        assert_eq!(go(Op::Trim, "a  \n\tb\t \nc|"), "a\n\tb\nc|");
        assert_eq!(go(Op::Trim, "a\nb"), "-");
        let t = u("x \ny\t\nz");
        assert_eq!(trim(&t).1, 2);
        assert_eq!(dedup(&u("a\na\na")).1, 2);
    }

    #[test]
    fn case() {
        assert_eq!(go(Op::Upper, "say [hello wörld] now"), "say [HELLO WÖRLD] now");
        assert_eq!(go(Op::Lower, "[ÉCOLE Ab]"), "[école ab]");
        assert_eq!(go(Op::Title, "[the QUICK brown fox don't stop]"), "[The Quick Brown Fox Don't Stop]");
        assert_eq!(go(Op::Upper, "one tw|o three"), "one TW|O three", "the word at the caret");
        assert_eq!(go(Op::Upper, "one | two"), "-");
        assert_eq!(go(Op::Upper, "[ABC]"), "-");
    }

    #[test]
    fn duplicate_and_move() {
        assert_eq!(go(Op::Dup, "a\nb|c\nd"), "a\nbc\nb|c\nd");
        assert_eq!(go(Op::Dup, "a\n[b\nc]\nd"), "a\nb\nc\n[b\nc]\nd");
        assert_eq!(go(Op::Dup, "last|"), "last\nlast|");
        assert_eq!(go(Op::Up, "a\nb|c\nd"), "b|c\na\nd");
        assert_eq!(go(Op::Up, "a|\nb"), "-");
        assert_eq!(go(Op::Up, "a\nb\n[c\nd]"), "a\n[c\nd]\nb");
        assert_eq!(go(Op::Down, "a\nb|c\nd"), "a\nd\nb|c");
        assert_eq!(go(Op::Down, "a\nb|"), "-");
        assert_eq!(go(Op::Down, "[a\nb]\nc\nd"), "c\n[a\nb]\nd");
        assert_eq!(go(Op::Down, "x|\n\ny"), "\nx|\ny", "over an empty line");
        assert_eq!(go(Op::Up, "x\n\n|y"), "x\n|y\n");
    }

    #[test]
    fn join_and_delete() {
        assert_eq!(go(Op::Join, "one|\n   two\nthree"), "one| two\nthree");
        assert_eq!(go(Op::Join, "[a\n  b\n\nc]\nd"), "[a b c]\nd");
        assert_eq!(go(Op::Join, "a \n b|"), "-");
        assert_eq!(go(Op::Join, "a |\n b"), "a |b", "no second space");
        assert_eq!(go(Op::Delete, "a\nb|c\nd"), "a\n|d");
        assert_eq!(go(Op::Delete, "a\nb|"), "|a", "the last line takes the break before it");
        assert_eq!(go(Op::Delete, "[a\nb]\nc"), "|c");
        assert_eq!(go(Op::Delete, "|"), "-");
        assert_eq!(go(Op::Delete, "only|"), "|");
    }
}
