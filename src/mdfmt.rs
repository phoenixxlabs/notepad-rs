//! Format document for Markdown.
//!
//! Only what cannot change how the page reads:
//!
//! * tables are lined up, column under column;
//! * `#  Title` becomes `# Title`, with a blank line above and below a heading at the margin, and
//!   round a code fence at the margin;
//! * blank at line ends goes, except the two spaces that mean "break the line here";
//! * never more than one blank line in a row.
//!
//! Code (fenced or indented), HTML and a front-matter block are copied as they are. The result is
//! compared with the original line by line; if anything but blank and table rules differs, nothing
//! is changed.

use crate::code::Fail;
use crate::datafmt::{blank, br, lines, trim, trim_end};

const SP: u16 = 32;
const TAB: u16 = 9;
const CR: u16 = 13;
const LF: u16 = 10;
const PIPE: u16 = b'|' as u16;
const DASH: u16 = b'-' as u16;
const HASH: u16 = b'#' as u16;

fn ch(c: u16) -> u8 {
    if c < 128 { c as u8 } else { 0 }
}

/// The spaces a line starts with; 4 or more (or a tab) makes it code.
fn lead(l: &[u16]) -> usize {
    let n = l.iter().position(|&c| c != SP).unwrap_or(l.len());
    if l.get(n) == Some(&TAB) { 4 } else { n }
}

/// The line without its blank and its `>` quote marks.
fn core(l: &[u16]) -> &[u16] {
    let mut t = l;
    loop {
        let k = t.iter().position(|&c| !blank(c)).unwrap_or(t.len());
        t = &t[k..];
        if t.first() == Some(&(b'>' as u16)) {
            t = &t[1..];
        } else {
            return t;
        }
    }
}

/// Without list markers too: `- `, `* `, `1. `.
fn past_markers(mut t: &[u16]) -> &[u16] {
    loop {
        let k = t.iter().position(|&c| !blank(c)).unwrap_or(t.len());
        t = &t[k..];
        let digits = t.iter().position(|&c| !(c < 128 && (c as u8).is_ascii_digit())).unwrap_or(t.len());
        let after = if digits > 0 && matches!(t.get(digits).map(|&c| ch(c)), Some(b'.' | b')')) {
            digits + 1
        } else if matches!(t.first().map(|&c| ch(c)), Some(b'-' | b'*' | b'+')) {
            1
        } else {
            return t;
        };
        if t.get(after).is_some_and(|&c| blank(c)) {
            t = &t[after..];
        } else {
            return t;
        }
    }
}

fn fence_run(t: &[u16]) -> Option<(u16, usize)> {
    let c = *t.first()?;
    if c != b'`' as u16 && c != b'~' as u16 {
        return None;
    }
    let n = t.iter().position(|&x| x != c).unwrap_or(t.len());
    (n >= 3).then_some((c, n))
}

/// A line that opens a code fence. This guesses wide: taking a line for a fence only means the lines
/// after it are left alone.
fn fence_open(l: &[u16]) -> Option<(u16, usize)> {
    let t = past_markers(core(l));
    let (c, n) = fence_run(t)?;
    (c != b'`' as u16 || !t[n..].contains(&c)).then_some((c, n))
}

fn fence_close(l: &[u16], open: (u16, usize)) -> bool {
    let t = core(l);
    matches!(fence_run(t), Some((c, n)) if c == open.0 && n >= open.1 && t[n..].iter().all(|&x| blank(x)))
}

fn html_start(l: &[u16]) -> bool {
    let n = lead(l);
    n < 4
        && l.get(n) == Some(&(b'<' as u16))
        && l.get(n + 1).is_some_and(|&c| c < 128 && ((c as u8).is_ascii_alphabetic() || matches!(c as u8, b'/' | b'!' | b'?')))
}

/// HTML that runs to its own end mark, blank lines and all: that mark, in lower case.
fn raw_end(l: &[u16]) -> Option<&'static str> {
    let t = &l[lead(l).min(l.len())..];
    let starts = |w: &str| t.len() >= w.len() && t.iter().zip(w.bytes()).all(|(&c, b)| ch(c).to_ascii_lowercase() == b);
    [
        ("<pre", "</pre>"),
        ("<script", "</script>"),
        ("<style", "</style>"),
        ("<textarea", "</textarea>"),
        ("<!--", "-->"),
        ("<?", "?>"),
        ("<![cdata[", "]]>"),
    ]
    .iter()
    .find(|(a, _)| starts(a))
    .map(|&(_, b)| b)
}

fn has(l: &[u16], w: &str) -> bool {
    l.windows(w.len()).any(|x| x.iter().zip(w.bytes()).all(|(&c, b)| ch(c).to_ascii_lowercase() == b))
}

/// `# Title`: the number of `#`.
fn heading(l: &[u16]) -> Option<usize> {
    let n = lead(l);
    if n >= 4 {
        return None;
    }
    let t = &l[n..];
    let h = t.iter().position(|&c| c != HASH).unwrap_or(t.len());
    ((1..=6).contains(&h) && t.get(h).is_none_or(|&c| blank(c))).then_some(h)
}

/// The cells of a table row.
fn cells(l: &[u16]) -> Vec<&[u16]> {
    let mut t = trim(l);
    if t.first() == Some(&PIPE) {
        t = &t[1..];
    }
    let escaped = |t: &[u16], i: usize| t[..i].iter().rev().take_while(|&&c| c == 0x5C).count() % 2 == 1;
    if t.last() == Some(&PIPE) && !escaped(t, t.len() - 1) {
        t = &t[..t.len() - 1];
    }
    let mut v = Vec::new();
    let mut a = 0;
    for i in 0..t.len() {
        if t[i] == PIPE && !escaped(t, i) {
            v.push(trim(&t[a..i]));
            a = i + 1;
        }
    }
    v.push(trim(&t[a..]));
    v
}

/// The row under a table's head, `| --- | :-: |`: how each column is lined up (0 left, 1 right,
/// 2 middle, 3 not said).
fn rule(l: &[u16]) -> Option<Vec<u8>> {
    if lead(l) >= 4 || !l.contains(&DASH) {
        return None;
    }
    let mut v = Vec::new();
    for c in cells(l) {
        let left = c.first() == Some(&(b':' as u16));
        let right = c.len() > 1 && c.last() == Some(&(b':' as u16));
        let dashes = &c[left as usize..c.len() - right as usize];
        if dashes.is_empty() || dashes.iter().any(|&x| x != DASH) {
            return None;
        }
        v.push(match (left, right) {
            (true, true) => 2,
            (false, true) => 1,
            (true, false) => 0,
            _ => 3,
        });
    }
    Some(v)
}

/// How many columns of a fixed-width font a text takes.
fn width(t: &[u16]) -> usize {
    t.iter()
        .map(|&c| match c {
            0x300..=0x36F | 0x200B..=0x200D | 0xFE00..=0xFE0F | 0xDC00..=0xDFFF => 0,
            0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0xD800..=0xDBFF => 2,
            _ => 1,
        })
        .sum()
}

fn table(s: &[u16], rows: &[(usize, usize)], how: &[u8], out: &mut Vec<u16>) {
    let mut wide: Vec<usize> = vec![3; how.len()];
    for (k, &(a, e)) in rows.iter().enumerate() {
        if k == 1 {
            continue;
        }
        for (j, c) in cells(&s[a..e]).iter().enumerate().take(wide.len()) {
            wide[j] = wide[j].max(width(c));
        }
    }
    for (k, &(a, e)) in rows.iter().enumerate() {
        let l = &s[a..e];
        out.extend_from_slice(&l[..l.iter().position(|&c| c != SP).unwrap_or(0)]);
        out.push(PIPE);
        if k == 1 {
            for (j, &h) in how.iter().enumerate() {
                out.push(SP);
                let n = wide[j] - (h == 0 || h == 2) as usize - (h == 1 || h == 2) as usize;
                if h == 0 || h == 2 {
                    out.push(b':' as u16);
                }
                out.extend(std::iter::repeat_n(DASH, n));
                if h == 1 || h == 2 {
                    out.push(b':' as u16);
                }
                out.extend_from_slice(&[SP, PIPE]);
            }
        } else {
            for (j, c) in cells(l).iter().enumerate() {
                out.push(SP);
                let pad = wide.get(j).map_or(0, |&w| w.saturating_sub(width(c)));
                let before = match how.get(j) {
                    Some(1) => pad,
                    Some(2) => pad / 2,
                    _ => 0,
                };
                out.extend(std::iter::repeat_n(SP, before));
                out.extend_from_slice(c);
                out.extend(std::iter::repeat_n(SP, pad - before));
                out.extend_from_slice(&[SP, PIPE]);
            }
        }
        br(out);
    }
}

/// What a line says once blank, table rules and the bars at its ends are left out.
fn said(l: &[u16], v: &mut Vec<u16>) {
    let mut t = trim(l);
    while t.first() == Some(&PIPE) {
        t = trim(&t[1..]);
    }
    while t.last() == Some(&PIPE) {
        t = trim(&t[..t.len() - 1]);
    }
    for &c in t {
        if blank(c) || (c == DASH && v.last() == Some(&DASH)) {
            continue;
        }
        v.push(c);
    }
    v.push(LF);
}

pub fn run(s: &[u16]) -> Result<Vec<u16>, Fail> {
    let ls: Vec<(usize, usize)> = lines(s).collect();
    let line = |i: usize| &s[ls[i].0..ls[i].1];
    let is_blank = |i: usize| line(i).iter().all(|&c| blank(c));
    let mark = |i: usize, w: &str| trim_end(line(i)).iter().map(|&c| ch(c)).eq(w.bytes());
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + s.len() / 8 + 16);
    let mut fence: Option<(u16, usize)> = None;
    let mut html = false;
    let mut raw: Option<&'static str> = None;
    // inside `code` that began on a line above: there a space at the end of a line is part of the code
    let mut ticked = false;
    // a block of settings at the top, between two `---` lines
    let mut front = !ls.is_empty() && mark(0, "---") && (1..ls.len()).any(|j| mark(j, "---") || mark(j, "..."));
    let (mut blanks, mut blank_from, mut code_before, mut want_blank) = (0usize, 0usize, false, false);
    let mut i = 0;
    while i < ls.len() {
        let l = line(i);
        if front {
            out.extend_from_slice(l);
            br(&mut out);
            front = i == 0 || !(mark(i, "---") || mark(i, "..."));
            want_blank = false;
            i += 1;
            continue;
        }
        if let Some(end) = raw {
            out.extend_from_slice(l);
            br(&mut out);
            if has(l, end) {
                raw = None;
            }
            code_before = false;
            i += 1;
            continue;
        }
        if let Some(f) = fence {
            out.extend_from_slice(l);
            br(&mut out);
            code_before = lead(l) >= 4;
            if fence_close(l, f) {
                fence = None;
                want_blank = lead(l) == 0 && core(l).len() == l.len();
            }
            i += 1;
            continue;
        }
        if is_blank(i) {
            html = false;
            ticked = false;
            if blanks == 0 {
                blank_from = i;
            }
            blanks += 1;
            i += 1;
            continue;
        }
        let n = lead(l);
        let opens = if html { None } else { fence_open(l) };
        let code = !html && opens.is_none() && n >= 4;
        let was_html = html;
        if !html && opens.is_none() && !code && html_start(l) {
            html = true;
            raw = raw_end(l).filter(|end| !has(&l[n + 2..], end));
        }
        // (blank lines next to anything this deep may be lines of code)
        let deep = n >= 4;
        let plain = !html && opens.is_none() && !code;
        let head = if plain { heading(l) } else { None };
        // a table: a row with a bar in it, and a rule under it with as many cells
        let how = if plain && head.is_none() && l.contains(&PIPE) && i + 1 < ls.len() {
            rule(line(i + 1)).filter(|h| h.len() == cells(l).len())
        } else {
            None
        };
        let at_margin = n == 0 && core(l).len() == l.len();
        let mut nb = blanks;
        if out.is_empty() {
            nb = 0;
        } else if (nb > 1 && !code_before && !deep)
            || (nb == 0 && !was_html && (want_blank || (at_margin && (head.is_some() || opens.is_some()))))
        {
            nb = 1;
        }
        if nb == blanks && nb > 0 && (code_before || deep) {
            // blank lines in code are code: the spaces on them stay
            for j in blank_from..i {
                out.extend_from_slice(line(j));
                br(&mut out);
            }
        } else {
            for _ in 0..nb {
                br(&mut out);
            }
        }
        blanks = 0;
        want_blank = false;
        code_before = deep;
        if !plain || head.is_some() || how.is_some() {
            ticked = false;
        }
        if let Some(h) = how {
            let mut e = i + 2;
            while e < ls.len()
                && !is_blank(e)
                && lead(line(e)) < 4
                && line(e).contains(&PIPE)
                && fence_open(line(e)).is_none()
                && heading(line(e)).is_none()
            {
                e += 1;
            }
            table(s, &ls[i..e], &h, &mut out);
            i = e;
            continue;
        }
        if let Some(h) = head {
            let t = &l[n..];
            out.extend_from_slice(&l[..n + h]);
            let text = trim(&t[h..]);
            if !text.is_empty() {
                out.push(SP);
                out.extend_from_slice(text);
            }
            want_blank = at_margin;
        } else if plain
            && l.last() != Some(&TAB)
            && !{
                let before = ticked;
                ticked ^= l.iter().filter(|&&c| c == b'`' as u16).count() % 2 == 1;
                before || ticked
            }
        {
            let body = trim_end(l);
            out.extend_from_slice(body);
            // two spaces at the end of a line break it there
            let spaces = l.iter().rev().take_while(|&&c| c == SP).count();
            let goes_on = i + 1 < ls.len() && !is_blank(i + 1) && {
                let next = line(i + 1);
                !(lead(next) == 0 && (heading(next).is_some() || fence_open(next).is_some_and(|_| core(next).len() == next.len())))
            };
            if spaces >= 2 && spaces == l.len() - body.len() && goes_on {
                out.extend_from_slice(&[SP, SP]);
            }
        } else {
            out.extend_from_slice(l);
            fence = opens;
        }
        br(&mut out);
        i += 1;
    }
    if fence.is_none() {
        while out.ends_with(&[CR, LF, CR, LF]) {
            out.truncate(out.len() - 2);
        }
    } else if !s.ends_with(&[LF]) && out.len() >= 2 {
        out.truncate(out.len() - 2);
    }
    let sig = |t: &[u16]| {
        let mut v = Vec::with_capacity(t.len());
        for (a, e) in lines(t) {
            if !t[a..e].iter().all(|&c| blank(c)) {
                said(&t[a..e], &mut v);
            }
        }
        v
    };
    if sig(s) != sig(&out) {
        return Err((0, "the result did not read back the same, so nothing was changed"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(t: &str) -> String {
        let s: Vec<u16> = t.replace('\n', "\r\n").encode_utf16().collect();
        let o = run(&s).unwrap_or_else(|e| panic!("{e:?}"));
        let again = run(&o).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(String::from_utf16_lossy(&o), String::from_utf16_lossy(&again), "formatting twice changed it again");
        String::from_utf16_lossy(&o).replace("\r\n", "\n")
    }

    #[test]
    fn tables_line_up() {
        assert_eq!(
            f("a|b|c\n-|:-:|--:\nlong cell|x|1\n\\|y|22|333\n"),
            "| a         |  b  |   c |\n| --------- | :-: | --: |\n| long cell |  x  |   1 |\n| \\|y       | 22  | 333 |\n"
        );
    }

    #[test]
    fn headings_breaks_and_blank_lines() {
        assert_eq!(f("#   Title  \ntext  \nmore \n\n\n\n## Two ##\n- a\n"), "# Title\n\ntext  \nmore\n\n## Two ##\n\n- a\n");
    }

    #[test]
    fn code_html_and_front_matter_are_kept() {
        let keep = "---\ntitle:   x  \n---\n\n```sh\na  |  b   \n\n\n# not a heading\n```\n\n<div>\n# raw\n</div>\n\n    indented   \n\n\n    code\n";
        assert_eq!(f(keep), keep);
    }
}
