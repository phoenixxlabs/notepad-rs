//! Format document for Python.
//!
//! In Python the indentation is the program, so this formatter changes less than the others and checks
//! more. What it does:
//!
//! * every block is indented one step more than the line that opens it: four spaces, or a tab in a
//!   file that is indented with tabs. Lines inside brackets move with the line they belong to;
//! * a space after each comma, none before it; none just inside brackets; a space each side of
//!   comparisons and assignments; two spaces before a comment at the end of a line;
//! * blank at the ends of lines goes; no more than two blank lines in a row (one inside a block); two
//!   blank lines round a top-level `def` or `class`, one round a nested one.
//!
//! Strings and comments are never touched, and no line is joined or split. The result is read again:
//! it must be the same tokens, on the same lines, in the same blocks. If not, nothing is changed.
//!
//! Nothing is kept: the token list and the result are freed (or handed over) when `run` returns.

use crate::code::Fail;

const TAB: u16 = 9;
const LF: u16 = 10;
const FF: u16 = 12;
const CR: u16 = 13;
const SP: u16 = 32;
const BSL: u16 = 0x5C;
const NEVER: &str = "a string that never ends";
const DIFFERENT: &str = "the result did not read back the same, so nothing was changed";

#[derive(Clone, Copy, PartialEq, Eq)]
enum K {
    Name,
    Num,
    Str,
    Comment,
    Op,
    /// A backslash: the line goes on.
    Bs,
}

#[derive(Clone, Copy)]
struct T {
    k: K,
    a: u32,
    b: u32,
    /// Line breaks between the token before and this one.
    nl: u32,
    /// First on a line that is the rest of the line above (inside brackets, or after a backslash).
    cont: bool,
    /// An operator that takes a space each side.
    sp: bool,
    /// The width of the blank before it, when it is first on its line (a tab goes to the next 8).
    col: u32,
    /// The block level of the line it starts; -1 when it starts none.
    level: i16,
}

impl T {
    fn text<'a>(&self, s: &'a [u16]) -> &'a [u16] {
        &s[self.a as usize..self.b as usize]
    }
    fn is(&self, s: &[u16], w: &str) -> bool {
        let t = self.text(s);
        t.len() == w.len() && t.iter().zip(w.bytes()).all(|(&a, b)| a == b as u16)
    }
    /// The character of a one-character operator, else 0.
    fn ch(&self, s: &[u16]) -> u8 {
        if self.k == K::Op && self.b - self.a == 1 && s[self.a as usize] < 128 { s[self.a as usize] as u8 } else { 0 }
    }
}

fn name_start(c: u16) -> bool {
    c == b'_' as u16 || c >= 128 || (c as u8).is_ascii_alphabetic()
}

fn name_char(c: u16) -> bool {
    name_start(c) || (c < 128 && (c as u8).is_ascii_digit())
}

fn digit(c: u16) -> bool {
    c < 128 && (c as u8).is_ascii_digit()
}

fn quote(c: u16) -> bool {
    c == b'"' as u16 || c == b'\'' as u16
}

/// The end of the string whose first quote is at `q`. `f`: it is an f-string, so `{...}` is code.
fn string(s: &[u16], q: usize, f: bool, deep: u8) -> Result<usize, Fail> {
    let n = s.len();
    let ch = s[q];
    let triple = q + 2 < n && s[q + 1] == ch && s[q + 2] == ch;
    let mut i = q + if triple { 3 } else { 1 };
    while i < n {
        let c = s[i];
        if c == BSL {
            i += 1;
            if i < n {
                i += if s[i] == CR && i + 1 < n && s[i + 1] == LF { 2 } else { 1 };
            }
            continue;
        }
        if c == ch {
            if !triple {
                return Ok(i + 1);
            }
            if i + 2 < n && s[i + 1] == ch && s[i + 2] == ch {
                return Ok(i + 3);
            }
        } else if c == LF && !triple {
            break;
        } else if f && c == b'{' as u16 {
            if i + 1 < n && s[i + 1] == c {
                i += 2;
            } else {
                i = field(s, i, triple, deep)?;
            }
            continue;
        }
        i += 1;
    }
    Err((q, NEVER))
}

/// A `{...}` of an f-string, from its `{`: the place after its `}`. It holds an expression (which may
/// hold strings, since 3.12 with the same quotes as the string round it) and then, after a `:`, how to
/// show it (where a quote is just a character).
fn field(s: &[u16], open: usize, triple: bool, deep: u8) -> Result<usize, Fail> {
    if deep > 6 {
        return Err((open, NEVER));
    }
    let n = s.len();
    let mut i = open + 1;
    let mut inside = 0i32;
    let mut spec = false;
    while i < n {
        let c = s[i];
        if c == LF && !triple && spec {
            break;
        }
        if c >= 128 {
            i += 1;
            continue;
        }
        match c as u8 {
            b'{' if spec => {
                i = field(s, i, triple, deep + 1)?;
                continue;
            }
            b'}' if spec => return Ok(i + 1),
            _ if spec => {}
            b'(' | b'[' | b'{' => inside += 1,
            b')' | b']' => inside -= 1,
            b'}' => {
                if inside <= 0 {
                    return Ok(i + 1);
                }
                inside -= 1;
            }
            b':' if inside == 0 => spec = true,
            b'"' | b'\'' => {
                let mut j = i;
                let mut f = false;
                while j > open + 1 && i - j < 3 && name_start(s[j - 1]) {
                    j -= 1;
                    f |= matches!(s[j] as u8, b'f' | b'F' | b't' | b'T');
                }
                i = string(s, i, f, deep + 1)?;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    Err((open, NEVER))
}

const OPS3: &[&str] = &["**=", "//=", ">>=", "<<=", "..."];
const OPS2: &[&str] =
    &["**", "//", ">>", "<<", "==", "!=", "<=", ">=", "<>", "->", ":=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "@="];
/// Operators that are never anything but one thing between two others.
const SPACED: &[&str] =
    &["==", "!=", "<=", ">=", "<>", "<", ">", "->", ":=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "@=", "**=", "//=", ">>=", "<<="];

fn at(s: &[u16], i: usize, w: &str) -> bool {
    s.len() >= i + w.len() && w.bytes().enumerate().all(|(k, b)| s[i + k] == b as u16)
}

fn tokens(s: &[u16]) -> Result<Vec<T>, Fail> {
    let n = s.len();
    let mut v: Vec<T> = Vec::with_capacity(n / 5 + 8);
    let mut open: Vec<(u8, usize)> = Vec::new();
    // the bracket depths at which a `lambda` waits for its colon
    let mut lambdas: Vec<usize> = Vec::new();
    let (mut i, mut nl, mut col, mut bs) = (0usize, 0u32, 0u32, false);
    loop {
        while i < n {
            match s[i] {
                SP => col += 1,
                TAB => col = (col / 8 + 1) * 8,
                FF | CR => {}
                LF => {
                    nl += 1;
                    col = 0;
                }
                _ => break,
            }
            i += 1;
        }
        if i >= n {
            break;
        }
        let a = i;
        let c = s[i];
        let first = nl > 0 || v.is_empty();
        let cont = first && (!open.is_empty() || bs);
        let mut sp = false;
        let k;
        if c == b'#' as u16 {
            while i < n && s[i] != LF {
                i += 1;
            }
            while i > a && matches!(s[i - 1], SP | TAB | CR | FF) {
                i -= 1;
            }
            k = K::Comment;
        } else if c == BSL {
            // (with the blank after it, if there is any: that is an error in Python, and stays one)
            i += 1;
            while i < n && matches!(s[i], SP | TAB) {
                i += 1;
            }
            k = K::Bs;
        } else if quote(c) {
            i = string(s, i, false, 0)?;
            k = K::Str;
        } else if name_start(c) {
            // letters stuck to the front of a string say what kind it is
            let mut j = i;
            let mut f = false;
            while j < n && j - i < 3 && c < 128 && matches!(s[j] as u8 | 0x20, b'r' | b'b' | b'u' | b'f' | b't') && s[j] < 128 {
                f |= matches!(s[j] as u8 | 0x20, b'f' | b't');
                j += 1;
            }
            if j > i && j < n && quote(s[j]) {
                i = string(s, j, f, 0)?;
                k = K::Str;
            } else {
                while i < n && name_char(s[i]) {
                    i += 1;
                }
                k = K::Name;
                if at(s, a, "lambda") && i - a == 6 {
                    lambdas.push(open.len());
                }
            }
        } else if digit(c) || (c == b'.' as u16 && i + 1 < n && digit(s[i + 1])) {
            let hex = at(s, i, "0x") || at(s, i, "0X");
            i += 1;
            while i < n {
                let d = s[i];
                let sign = (d == b'+' as u16 || d == b'-' as u16) && !hex && matches!(s[i - 1] as u8, b'e' | b'E') && s[i - 1] < 128;
                if (d < 128 && ((d as u8).is_ascii_alphanumeric() || d == b'_' as u16 || d == b'.' as u16)) || sign {
                    i += 1;
                } else {
                    break;
                }
            }
            k = K::Num;
        } else {
            k = K::Op;
            let len = if OPS3.iter().any(|o| at(s, i, o)) {
                3
            } else if OPS2.iter().any(|o| at(s, i, o)) {
                2
            } else {
                1
            };
            i += len;
            let depth = open.len();
            if len == 1 && c < 128 {
                match c as u8 {
                    b'(' | b'[' | b'{' => open.push((c as u8, a)),
                    b')' | b']' | b'}' => {
                        let want = match c as u8 {
                            b')' => b'(',
                            b']' => b'[',
                            _ => b'{',
                        };
                        match open.pop() {
                            None => return Err((a, "a bracket that closes nothing")),
                            Some((o, _)) if o != want => return Err((a, "a bracket that doesn't match the one it closes")),
                            _ => {}
                        }
                        while lambdas.last().is_some_and(|&d| d > open.len()) {
                            lambdas.pop();
                        }
                    }
                    b':' => {
                        if lambdas.last() == Some(&depth) {
                            lambdas.pop();
                        }
                    }
                    b'=' => sp = depth == 0 && lambdas.is_empty(),
                    b'<' | b'>' => sp = true,
                    _ => {}
                }
            } else if len > 1 {
                sp = SPACED.iter().any(|o| o.len() == len && at(s, a, o));
            }
        }
        v.push(T { k, a: a as u32, b: i as u32, nl, cont, sp, col: if first { col } else { 0 }, level: -1 });
        bs = k == K::Bs;
        nl = 0;
    }
    if let Some(&(_, at)) = open.last() {
        return Err((at, "a bracket that is never closed"));
    }
    Ok(v)
}

/// Give every line that starts a statement, and every comment on a line of its own, its block level.
fn levels(s: &[u16], v: &mut [T]) -> Result<(), Fail> {
    let mut widths: Vec<u32> = vec![0];
    // comments wait for the statement after them: (token, level by its own width, deepest it may be)
    let mut waiting: Vec<(usize, i16, i16)> = Vec::new();
    for i in 0..v.len() {
        let t = v[i];
        if !(i == 0 || t.nl > 0) || t.cont {
            continue;
        }
        if t.k == K::Comment {
            // does the statement above open a block?
            let mut j = i;
            while j > 0 && v[j - 1].k == K::Comment {
                j -= 1;
            }
            let opens = j > 0 && v[j - 1].ch(s) == b':';
            let here = widths.len() as i16 - 1;
            let mut own = widths.iter().filter(|&&w| w <= t.col).count() as i16 - 1;
            if opens && t.col > *widths.last().unwrap_or(&0) {
                own = here + 1;
            }
            waiting.push((i, own.max(0), here + opens as i16));
            continue;
        }
        let top = *widths.last().unwrap_or(&0);
        if t.col > top {
            widths.push(t.col);
        } else {
            while widths.last().is_some_and(|&w| w > t.col) {
                widths.pop();
            }
            if widths.last() != Some(&t.col) {
                return Err((t.a as usize, "this line is indented like no line above it"));
            }
        }
        let level = widths.len() as i16 - 1;
        v[i].level = level;
        for (j, own, cap) in waiting.drain(..) {
            v[j].level = if level >= cap { level } else { own.clamp(level, cap) };
        }
    }
    for (j, own, cap) in waiting {
        v[j].level = own.clamp(0, cap.max(0));
    }
    Ok(())
}

fn lead_of(s: &[u16], a: usize) -> &[u16] {
    let mut i = a;
    while i > 0 && matches!(s[i - 1], SP | TAB | FF) {
        i -= 1;
    }
    &s[i..a]
}

fn starts_def(s: &[u16], v: &[T], i: usize) -> bool {
    let t = &v[i];
    t.k == K::Name
        && (t.is(s, "def") || t.is(s, "class") || (t.is(s, "async") && v.get(i + 1).is_some_and(|n| n.nl == 0 && n.is(s, "def"))))
}

/// Does a `def`, a `class` or a decorator start here, or the comments that sit right on top of one?
fn def_group(s: &[u16], v: &[T], mut i: usize) -> bool {
    loop {
        let t = &v[i];
        if t.k != K::Comment {
            return starts_def(s, v, i) || t.ch(s) == b'@';
        }
        match v.get(i + 1) {
            Some(n) if n.nl == 1 && n.level == t.level => i += 1,
            _ => return false,
        }
    }
}

/// An open bracket, while the lines inside it are written.
struct Br {
    /// Nothing follows it on its line: the lines inside are indented from the line it is on.
    hang: bool,
    /// The blank before the line it is on, as it was and as it is now.
    line: (i64, i64),
    /// Its own column, as it was and as it is now.
    own: (i64, i64),
}

fn gap(s: &[u16], p: &T, t: &T, was: &[u16], out: &mut Vec<u16>) {
    if t.k == K::Comment {
        if was.len() < 2 {
            out.extend_from_slice(&[SP, SP]);
        } else {
            out.extend_from_slice(was);
        }
        return;
    }
    if p.k == K::Bs || t.k == K::Bs {
        out.extend_from_slice(was);
        return;
    }
    let (pc, tc) = (p.ch(s), t.ch(s));
    if tc == b',' || matches!(pc, b'(' | b'[' | b'{') || matches!(tc, b')' | b']' | b'}') {
        return;
    }
    if (pc == b',' || p.sp || t.sp) && was.is_empty() {
        out.push(SP);
        return;
    }
    out.extend_from_slice(was);
}

fn write(s: &[u16], v: &[T], stubs: bool) -> Vec<u16> {
    let tabs = v.iter().find(|t| t.level > 0 && t.k != K::Comment).is_some_and(|t| lead_of(s, t.a as usize).first() == Some(&TAB));
    // the step the file was written with
    let was_step = v.iter().find(|t| t.level == 1 && t.k != K::Comment).map_or(0, |t| t.col as i64);
    let step: i64 = if tabs { 8 } else { 4 };
    let scale = |rel: i64| if !tabs && was_step > 0 && was_step != 4 && rel > 0 && rel % was_step == 0 { rel / was_step * 4 } else { rel };

    let mut out: Vec<u16> = Vec::with_capacity(s.len() + s.len() / 8 + 16);
    let mut br: Vec<Br> = Vec::new();
    // this line: the blank before it (as it was, as it is), and where its text starts (in s, in out)
    let (mut lo, mut ln, mut to, mut tn) = (0i64, 0i64, 0usize, 0usize);
    // the statement this line belongs to
    let (mut so, mut sn) = (0i64, 0i64);
    let mut defs: Vec<i16> = Vec::new();
    let mut decorated = false;
    let mut code_level: i16 = -1;
    let mut item: Option<usize> = None;
    for (i, t) in v.iter().enumerate() {
        let text = t.text(s);
        if i == 0 || t.nl > 0 {
            let new;
            let breaks;
            if t.level >= 0 {
                let l = t.level;
                let cap: u32 = if l == 0 { 2 } else { 1 };
                let mut want = t.nl.saturating_sub(1).min(cap);
                let mut left = false;
                while defs.last().is_some_and(|&d| d >= l) {
                    defs.pop();
                    left = true;
                }
                let attached = t.nl == 1 && item.is_some_and(|j| v[j].k == K::Comment && v[j].level == l);
                if decorated {
                    want = 0;
                } else if def_group(s, v, i) {
                    if !attached && !stubs && code_level >= l {
                        want = cap;
                    }
                } else if left
                    && !stubs
                    && !(t.k == K::Name && (t.is(s, "else") || t.is(s, "elif") || t.is(s, "except") || t.is(s, "finally")))
                {
                    want = cap;
                }
                if t.k != K::Comment {
                    decorated = t.ch(s) == b'@';
                    if starts_def(s, v, i) {
                        defs.push(l);
                    }
                    code_level = l;
                }
                item = Some(i);
                breaks = if i == 0 { 0 } else { want + 1 };
                new = l as i64 * step;
                so = t.col as i64;
                sn = new;
            } else {
                breaks = t.nl.min(2);
                let col = t.col as i64;
                new = match br.last() {
                    Some(b) if b.hang => b.line.1 + scale(col - b.line.0),
                    Some(b) => col + b.own.1 - b.own.0,
                    None => sn + scale(col - so),
                }
                .max(0);
            }
            for _ in 0..breaks {
                out.extend_from_slice(&[CR, LF]);
            }
            if tabs {
                let old = lead_of(s, t.a as usize);
                let all = t.level >= 0 || (!old.is_empty() && old.iter().all(|&c| c == TAB) && new % 8 == 0);
                let n = if all { new / 8 } else { (new / 8).min(sn / 8) };
                out.extend(std::iter::repeat_n(TAB, n as usize));
                out.extend(std::iter::repeat_n(SP, (new - n * 8) as usize));
            } else {
                out.extend(std::iter::repeat_n(SP, new as usize));
            }
            lo = t.col as i64;
            ln = new;
            to = t.a as usize;
            tn = out.len();
        } else {
            let p = &v[i - 1];
            gap(s, p, t, &s[p.b as usize..t.a as usize], &mut out);
        }
        match t.ch(s) {
            b'(' | b'[' | b'{' => {
                let hang = match v.get(i + 1) {
                    None => true,
                    Some(n) if n.k == K::Comment && n.nl == 0 => v.get(i + 2).is_none_or(|m| m.nl > 0),
                    Some(n) => n.nl > 0,
                };
                br.push(Br { hang, line: (lo, ln), own: (lo + (t.a as usize - to) as i64, ln + (out.len() - tn) as i64) });
            }
            b')' | b']' | b'}' => {
                br.pop();
            }
            _ => {}
        }
        out.extend_from_slice(text);
        if t.k == K::Str
            && let Some(k) = text.iter().rposition(|&c| c == LF)
        {
            lo = 0;
            ln = 0;
            to = t.a as usize + k + 1;
            tn = out.len() - (text.len() - k - 1);
        }
    }
    out.extend_from_slice(&[CR, LF]);
    out
}

/// Format a Python file. `stubs`: a `.pyi` file, where definitions sit close together.
pub fn run(s: &[u16], stubs: bool) -> Result<Vec<u16>, Fail> {
    let mut v = tokens(s)?;
    if v.is_empty() {
        return Ok(s.to_vec());
    }
    levels(s, &mut v)?;
    let out = write(s, &v, stubs);
    // read it back: the same tokens, on the same lines, in the same blocks
    let mut w = tokens(&out).map_err(|_| (0, DIFFERENT))?;
    levels(&out, &mut w).map_err(|_| (0, DIFFERENT))?;
    if v.len() != w.len() {
        return Err((0, DIFFERENT));
    }
    for (i, (x, y)) in v.iter().zip(&w).enumerate() {
        let lines = if i == 0 {
            true
        } else if x.cont {
            x.nl.min(2) == y.nl.min(2)
        } else {
            (x.nl > 0) == (y.nl > 0)
        };
        if x.k != y.k || x.text(s) != y.text(&out) || x.level != y.level || x.cont != y.cont || !lines {
            return Err((x.a as usize, DIFFERENT));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(src: &str) -> String {
        let s: Vec<u16> = src.replace('\n', "\r\n").encode_utf16().collect();
        let o = run(&s, false).unwrap_or_else(|e| panic!("{e:?}"));
        let again = run(&o, false).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(String::from_utf16_lossy(&o), String::from_utf16_lossy(&again), "formatting twice changed it again");
        String::from_utf16_lossy(&o).replace("\r\n", "\n")
    }

    #[test]
    fn indents_and_spaces() {
        assert_eq!(
            f("def f(a,b):\n  if a==b:\n      return [ a ,b ]\n  x=1 # c\n  return x\n"),
            "def f(a, b):\n    if a == b:\n        return [a, b]\n    x = 1  # c\n    return x\n"
        );
        assert_eq!(f("f(a=1, b = 2)\nx = lambda a=1: a\n"), "f(a=1, b = 2)\nx = lambda a=1: a\n");
        assert_eq!(f("if a:\n\tb = 1\n\tif c:\n\t\td = 2\n"), "if a:\n\tb = 1\n\tif c:\n\t\td = 2\n");
    }

    #[test]
    fn lines_inside_brackets_move_with_their_statement() {
        assert_eq!(
            f("if a:\n  x = foo(\n    1,\n    2,\n  )\n  y = bar(1,\n          2)\n"),
            "if a:\n    x = foo(\n        1,\n        2,\n    )\n    y = bar(1,\n            2)\n"
        );
    }

    #[test]
    fn strings_are_not_touched() {
        let src = "x = f\"{a['k']:>{w}} {b!r}\"\ny = '''a ,b\n  c==d'''\nz = rb'\\'' + f'{x[\",\"]}'\n";
        assert_eq!(f(src), src);
    }

    #[test]
    fn blank_lines() {
        assert_eq!(f("import a\ndef f():\n    pass\nx = 1\n\n\n\n\ny = 2\n"), "import a\n\n\ndef f():\n    pass\n\n\nx = 1\n\n\ny = 2\n");
        assert_eq!(
            f("class A:\n    a = 1\n    # about f\n    @deco\n\n    def f(self):\n        pass\n    def g(self):\n        pass\n"),
            "class A:\n    a = 1\n\n    # about f\n    @deco\n    def f(self):\n        pass\n\n    def g(self):\n        pass\n"
        );
    }

    #[test]
    fn comments_keep_their_block() {
        assert_eq!(
            f("if a:\n    b()\n    # still inside\nelse:\n    c()\n# outside\nd()\n"),
            "if a:\n    b()\n    # still inside\nelse:\n    c()\n# outside\nd()\n"
        );
    }

    #[test]
    fn what_it_will_not_touch() {
        let bad: Vec<u16> = "if a:\n        b()\n    c()\n".replace('\n', "\r\n").encode_utf16().collect();
        assert!(run(&bad, false).is_err());
    }
}
