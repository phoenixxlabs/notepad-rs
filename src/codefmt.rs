//! Format document for CSS and JavaScript (and TypeScript), alone or as the <style> and <script> of an
//! HTML page.
//!
//! Both work on tokens, so code keeps its meaning:
//! - Line breaks are added only where a statement, declaration or rule ends, or where a block opens or
//!   closes. Every line break already there stays, because JavaScript reads some of them as
//!   semicolons.
//! - Spacing changes only where it can't matter: after commas, around `=` and the logical operators,
//!   before `{`, after keywords, and inside brackets. Arithmetic and `<` `>` stay as written, since in
//!   TypeScript they may be generics.
//! - Strings, template literals and regular expressions are copied exactly.
//!
//! Every result is read back before it is used. It must give the same tokens in the same order, keep
//! every old line break, and add none where JavaScript would read it as the end of a statement (after
//! `return`, `throw`, `break`, `continue` or `yield`, or before `++`, `--` or `=>`). In CSS, the
//! spacing between selector parts must not change. If anything is off, the code is left exactly as it
//! was.
//!
//! Memory: one token list for the input and one for the check, both freed on return.

const CR: u16 = 13;
const LF: u16 = 10;
const SP: u16 = 0x20;

pub type Fail = (usize, &'static str);

fn sp_char(c: u16) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0B | 0x0C | 0xA0 | 0xFEFF)
}
fn ident(c: u16) -> bool {
    (c < 128 && ((c as u8).is_ascii_alphanumeric() || c == b'_' as u16 || c == b'$' as u16 || c == b'\\' as u16))
        || (c >= 128 && !sp_char(c) && c != 0x2028 && c != 0x2029)
}
fn eq(s: &[u16], a: u32, b: u32, w: &str) -> bool {
    (b - a) as usize == w.len() && w.bytes().zip(&s[a as usize..b as usize]).all(|(x, &y)| x as u16 == y)
}
fn starts(s: &[u16], i: usize, w: &str) -> bool {
    w.bytes().enumerate().all(|(k, b)| s.get(i + k) == Some(&(b as u16)))
}
fn indent(out: &mut Vec<u16>, unit: &[u16], n: isize) {
    for _ in 0..n.max(0) {
        out.extend_from_slice(unit);
    }
}
fn trim_end(out: &mut Vec<u16>) {
    while matches!(out.last(), Some(&c) if c == SP || c == 9) {
        out.pop();
    }
}
fn newline(out: &mut Vec<u16>, unit: &[u16], n: isize, blank: bool) {
    trim_end(out);
    out.extend_from_slice(&[CR, LF]);
    if blank {
        out.extend_from_slice(&[CR, LF]);
    }
    indent(out, unit, n);
}

/// A comment written over several lines, moved with its first line: `col` is where it started (the
/// whitespace before it on its own line, or None when code came first, which leaves it as it is).
fn comment(out: &mut Vec<u16>, s: &[u16], a: usize, b: usize, old: Option<&[u16]>, unit: &[u16], n: isize) {
    let t = &s[a..b];
    let Some(old) = old.filter(|_| t.contains(&LF)) else {
        out.extend_from_slice(t);
        return;
    };
    let mut first = true;
    for line in t.split(|&c| c == LF) {
        let line = line.strip_suffix(&[CR]).unwrap_or(line);
        if !first {
            trim_end(out);
            out.extend_from_slice(&[CR, LF]);
            match line.strip_prefix(old) {
                Some(rest) => {
                    indent(out, unit, n);
                    out.extend_from_slice(rest);
                }
                None => out.extend_from_slice(line),
            }
        } else {
            out.extend_from_slice(line);
        }
        first = false;
    }
}

/// The whitespace before `a` on its line, if nothing else comes before it there.
fn own_line(s: &[u16], a: usize) -> Option<&[u16]> {
    let ls = s[..a].iter().rposition(|&c| c == LF).map_or(0, |i| i + 1);
    s[ls..a].iter().all(|&c| sp_char(c)).then_some(&s[ls..a])
}

/// Comments compare with each line's leading whitespace and trailing spaces left out.
fn same_comment(x: &[u16], y: &[u16]) -> bool {
    let lines = |t: &[u16]| -> Vec<Vec<u16>> {
        t.split(|&c| c == LF)
            .map(|l| {
                let l = l.strip_suffix(&[CR]).unwrap_or(l);
                let a = l.iter().take_while(|&&c| sp_char(c)).count();
                let b = l.len() - l.iter().rev().take_while(|&&c| sp_char(c)).count();
                l[a.min(b)..b].to_vec()
            })
            .collect()
    };
    lines(x) == lines(y)
}

// ---- JavaScript ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum T {
    Word,
    Num,
    Str,
    Tmpl,
    Re,
    P,
    LineC,
    BlockC,
}

// bracket kinds, in Tok::bk
const BLOCK: u8 = 1;
const OBJ: u8 = 2;
const PAREN: u8 = 3;
const BRACKET: u8 = 4;
// Tok::fl bits
const TERN: u8 = 1; // a ternary '?' or ':'
const CTRL: u8 = 2; // the parentheses of if/for/while/with/switch/catch
const SWITCH: u8 = 4; // a switch's block
const EXPAND: u8 = 8; // an object literal written over several lines
const CASE: u8 = 16; // the ':' of a case or default label
const DO: u8 = 32; // a do-while's block
const HAS_NL: u8 = 64; // (while reading) a line break inside
const HAS_BLOCK: u8 = 128; // (while reading) a non-empty block inside

#[derive(Clone, Copy)]
struct Tok {
    k: T,
    a: u32,
    b: u32,
    /// the matching bracket
    pair: u32,
    /// line breaks before it (2 = a blank line or more)
    nl: u8,
    /// whitespace before it
    sp: bool,
    bk: u8,
    fl: u8,
}

const PUNCT: [&str; 52] = [
    ">>>=", "...", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "=>", "==", "!=", "<=", ">=", "&&", "||", "??", "?.",
    "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "**", "<<", ">>", "{", "}", "(", ")", "[", "]", ";", ",", "<", ">", "+",
    "-", "*", "%", "&", "|", "^", "!", "~",
];
const PUNCT1: &str = "?:=./@#";

fn is_kw(s: &[u16], t: &Tok, set: &[&str]) -> bool {
    t.k == T::Word && set.iter().any(|w| eq(s, t.a, t.b, w))
}
fn is_p(s: &[u16], t: &Tok, w: &str) -> bool {
    t.k == T::P && eq(s, t.a, t.b, w)
}
fn p_in(s: &[u16], t: &Tok, set: &[&str]) -> bool {
    t.k == T::P && set.iter().any(|w| eq(s, t.a, t.b, w))
}

/// Words after which an expression starts (so `/` is a regular expression and `{` an object).
const EXPR_KW: [&str; 16] = [
    "return",
    "typeof",
    "instanceof",
    "in",
    "of",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "do",
    "else",
    "yield",
    "await",
    "default",
    "extends",
];
/// Words that keep a space before a bracket: `const [a, b]`, `return [x]`, `if (x)`.
const KW_SPACE: [&str; 27] = [
    "if",
    "for",
    "while",
    "switch",
    "catch",
    "with",
    "return",
    "typeof",
    "void",
    "delete",
    "await",
    "yield",
    "in",
    "of",
    "instanceof",
    "case",
    "do",
    "else",
    "new",
    "throw",
    "const",
    "let",
    "var",
    "export",
    "default",
    "extends",
    "as",
];
const ASSIGN: [&str; 17] = ["=", "+=", "-=", "*=", "/=", "%=", "**=", "<<=", ">>=", ">>>=", "&=", "|=", "^=", "&&=", "||=", "??=", "=>"];
const LOGIC: [&str; 7] = ["==", "===", "!=", "!==", "&&", "||", "??"];

/// The end of a template literal starting at `i` (a backtick), past nested `${...}` and templates.
fn template_end(s: &[u16], mut i: usize, depth: usize) -> Option<usize> {
    if depth > 32 {
        return None;
    }
    i += 1;
    while i < s.len() {
        match s[i] {
            0x5C => i += 2,
            0x60 => return Some(i + 1),
            0x24 if s.get(i + 1) == Some(&0x7B) => {
                // an expression: braces, strings, comments and templates inside it
                i += 2;
                let mut b = 0usize;
                loop {
                    let c = *s.get(i)?;
                    match c {
                        0x7B => b += 1,
                        0x7D if b == 0 => break,
                        0x7D => b -= 1,
                        0x22 | 0x27 => {
                            i += 1;
                            while *s.get(i)? != c {
                                if s[i] == 0x5C {
                                    i += 1;
                                }
                                i += 1;
                            }
                        }
                        0x60 => {
                            i = template_end(s, i, depth + 1)?;
                            continue;
                        }
                        0x2F if s.get(i + 1) == Some(&0x2A) => {
                            i = (i + 2..s.len().saturating_sub(1)).find(|&k| s[k] == 0x2A && s[k + 1] == 0x2F)? + 1;
                        }
                        0x2F if s.get(i + 1) == Some(&0x2F) => {
                            i = (i..s.len()).find(|&k| s[k] == LF)?;
                        }
                        _ => {}
                    }
                    i += 1;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

struct Frame {
    at: usize,
    bk: u8,
    q: u16,
    case: bool,
}

fn js_tokens(s: &[u16]) -> Result<Vec<Tok>, Fail> {
    let mut v: Vec<Tok> = Vec::with_capacity(s.len() / 5 + 4);
    let mut st: Vec<Frame> = vec![Frame { at: usize::MAX, bk: BLOCK, q: 0, case: false }];
    let (mut i, mut nl, mut sp) = (0usize, 0u8, false);
    let mut sig: Option<usize> = None; // the last token that isn't a comment
    while i < s.len() {
        let c = s[i];
        if c == LF || (c == CR && s.get(i + 1) != Some(&LF)) {
            nl = (nl + 1).min(2);
            sp = true;
            i += 1;
            continue;
        }
        if c == CR || sp_char(c) {
            sp = true;
            i += 1;
            continue;
        }
        if c == 0x2028 || c == 0x2029 {
            return Err((i, "a Unicode line separator outside a string"));
        }
        let start = i;
        let nx = s.get(i + 1).copied().unwrap_or(0);
        let prev = sig.map(|k| v[k]);
        let k = if c == b'/' as u16 && nx == b'/' as u16 || (i == 0 && c == b'#' as u16 && nx == b'!' as u16) {
            i = (i..s.len()).find(|&k| s[k] == LF || s[k] == CR).unwrap_or(s.len());
            T::LineC
        } else if c == b'/' as u16 && nx == b'*' as u16 {
            i = (i + 2..s.len().saturating_sub(1))
                .find(|&k| s[k] == b'*' as u16 && s[k + 1] == b'/' as u16)
                .ok_or((i, "a comment that never ends"))?
                + 2;
            T::BlockC
        } else if starts(s, i, "<!--") || (starts(s, i, "-->") && nl > 0) {
            return Err((i, "an HTML comment inside the script"));
        } else if c == b'"' as u16 || c == b'\'' as u16 {
            i += 1;
            loop {
                let d = *s.get(i).ok_or((start, "a string that never ends"))?;
                if d == c {
                    i += 1;
                    break;
                }
                if d == LF || d == CR {
                    return Err((start, "a string that never ends"));
                }
                i += if d == 0x5C { if s.get(i + 1) == Some(&CR) && s.get(i + 2) == Some(&LF) { 3 } else { 2 } } else { 1 };
            }
            T::Str
        } else if c == b'`' as u16 {
            i = template_end(s, i, 0).ok_or((start, "a template literal that never ends"))?;
            T::Tmpl
        } else if (c < 128 && (c as u8).is_ascii_digit()) || (c == b'.' as u16 && nx < 128 && (nx as u8).is_ascii_digit()) {
            let hex = c == b'0' as u16 && matches!(nx, 0x78 | 0x58 | 0x62 | 0x42 | 0x6F | 0x4F);
            while i < s.len() && (ident(s[i]) && s[i] < 128 || s[i] == b'.' as u16) {
                let e = matches!(s[i], 0x65 | 0x45);
                i += 1;
                if e && !hex && matches!(s.get(i), Some(&0x2B) | Some(&0x2D)) {
                    i += 1;
                }
            }
            T::Num
        } else if ident(c) || (c == b'#' as u16 && ident(nx)) {
            i += 1;
            while i < s.len() && ident(s[i]) {
                i += if s[i] == 0x5C { 2 } else { 1 };
            }
            T::Word
        } else if c == b'/' as u16 && regex_here(s, &v, prev) {
            i += 1;
            let mut class = false;
            loop {
                let d = *s.get(i).ok_or((start, "a regular expression that never ends"))?;
                if d == LF || d == CR {
                    return Err((start, "a regular expression that never ends"));
                }
                i += 1;
                match d {
                    0x5C => i += 1,
                    0x5B => class = true,
                    0x5D => class = false,
                    0x2F if !class => break,
                    _ => {}
                }
            }
            while i < s.len() && ident(s[i]) {
                i += 1;
            }
            T::Re
        } else {
            let n = PUNCT.iter().find(|w| starts(s, i, w)).map(|w| w.len());
            match n {
                // `?.5` is a ternary before a number
                Some(2) if starts(s, i, "?.") && s.get(i + 2).is_some_and(|&d| d < 128 && (d as u8).is_ascii_digit()) => i += 1,
                Some(n) => i += n,
                None if c < 128 && PUNCT1.contains(c as u8 as char) => i += 1,
                None => return Err((i, "a character the formatter doesn't know")),
            }
            T::P
        };
        let mut t = Tok { k, a: start as u32, b: i as u32, pair: 0, nl, sp, bk: 0, fl: 0 };
        nl = 0;
        sp = false;
        let idx = v.len();
        if t.nl > 0 {
            for f in st.iter_mut() {
                if f.at != usize::MAX {
                    v[f.at].fl |= HAS_NL;
                }
            }
        }
        if k == T::P {
            let top = st.last_mut().expect("frame");
            match s[start] {
                0x7B /* { */ => {
                    t.bk = brace_kind(s, prev, top);
                    if t.bk == BLOCK && prev.is_some_and(|p| is_kw(s, &p, &["do"])) {
                        t.fl |= DO;
                    }
                    if prev.is_some_and(|p| is_p(s, &p, ")") && v[p.pair as usize].fl & SWITCH != 0) {
                        t.fl |= SWITCH;
                    }
                    st.push(Frame { at: idx, bk: t.bk, q: 0, case: false });
                }
                0x28 /* ( */ => {
                    t.bk = PAREN;
                    if let Some(p) = prev {
                        if is_kw(s, &p, &["if", "for", "while", "with", "switch", "catch"]) {
                            t.fl |= CTRL;
                        }
                        if is_kw(s, &p, &["switch"]) {
                            t.fl |= SWITCH;
                        }
                    }
                    st.push(Frame { at: idx, bk: PAREN, q: 0, case: false });
                }
                0x5B /* [ */ => {
                    t.bk = BRACKET;
                    st.push(Frame { at: idx, bk: BRACKET, q: 0, case: false });
                }
                0x7D | 0x29 | 0x5D if i - start == 1 => {
                    let want = match s[start] {
                        0x7D => [BLOCK, OBJ],
                        0x29 => [PAREN, PAREN],
                        _ => [BRACKET, BRACKET],
                    };
                    let f = st.pop().filter(|f| f.at != usize::MAX && want.contains(&f.bk)).ok_or((start, "a closing bracket that doesn't match"))?;
                    let o = f.at;
                    t.bk = f.bk;
                    t.pair = o as u32;
                    v[o].pair = idx as u32;
                    t.fl |= v[o].fl & (CTRL | SWITCH | DO);
                    let inner = v[o].fl;
                    if f.bk == OBJ && inner & (HAS_NL | HAS_BLOCK) != 0 {
                        v[o].fl |= EXPAND;
                        t.fl |= EXPAND;
                    }
                    // a non-empty block, or anything that holds one, opens up the objects around it
                    let block = (f.bk == BLOCK && o + 1 != idx) || inner & HAS_BLOCK != 0;
                    if let Some(up) = st.last()
                        && block && up.at != usize::MAX {
                            v[up.at].fl |= HAS_BLOCK;
                        }
                    v[o].fl &= !(HAS_NL | HAS_BLOCK);
                }
                0x3F /* ? */ if i - start == 1 => {
                    let mut k = i;
                    while k < s.len() && (sp_char(s[k]) || s[k] == LF || s[k] == CR) {
                        k += 1;
                    }
                    // `a?: T`, `a?)`, `a?,` and `a?=` are TypeScript's optional marks
                    if !matches!(s.get(k).copied(), Some(0x3A | 0x29 | 0x2C | 0x3D | 0x3B | 0x5D | 0x7D) | None) {
                        t.fl |= TERN;
                        top.q += 1;
                    }
                }
                0x3A /* : */ => {
                    if top.q > 0 {
                        top.q -= 1;
                        t.fl |= TERN;
                    } else if top.case {
                        top.case = false;
                        t.fl |= CASE;
                    }
                }
                _ => {}
            }
        } else if k == T::Word {
            let top = st.last_mut().expect("frame");
            if top.bk == BLOCK
                && (eq(s, t.a, t.b, "case")
                    || (eq(s, t.a, t.b, "default") && s[i..].iter().find(|&&c| !sp_char(c) && c != LF && c != CR) == Some(&0x3A)))
            {
                top.case = true;
            }
        }
        v.push(t);
        if !matches!(k, T::LineC | T::BlockC) {
            sig = Some(idx);
        }
    }
    if st.len() != 1 {
        let at = st.last().map_or(0, |f| v[f.at].a as usize);
        return Err((at, "a bracket that is never closed"));
    }
    Ok(v)
}

/// After `prev`, does `/` start a regular expression (rather than divide)?
fn regex_here(s: &[u16], v: &[Tok], prev: Option<Tok>) -> bool {
    let Some(p) = prev else { return true };
    match p.k {
        T::Num | T::Str | T::Tmpl | T::Re => false,
        T::Word => is_kw(s, &p, &EXPR_KW),
        T::P => {
            if p_in(s, &p, &[")", "]", "++", "--"]) {
                false
            } else if is_p(s, &p, "}") {
                v[p.pair as usize].bk == BLOCK
            } else {
                true
            }
        }
        _ => true,
    }
}

fn brace_kind(s: &[u16], prev: Option<Tok>, top: &Frame) -> u8 {
    let Some(p) = prev else { return BLOCK };
    match p.k {
        T::P => {
            if p_in(s, &p, &[")", "=>", ";", "{", "}", "]", ">"]) {
                BLOCK
            } else if is_p(s, &p, ":") {
                if p.fl & CASE != 0 || (p.fl & TERN == 0 && top.bk == BLOCK) { BLOCK } else { OBJ }
            } else {
                OBJ
            }
        }
        T::Word => {
            if is_kw(s, &p, &EXPR_KW) && !is_kw(s, &p, &["do", "else", "extends"]) || is_kw(s, &p, &["import", "export"]) {
                OBJ
            } else {
                BLOCK
            }
        }
        _ => OBJ,
    }
}

/// JSX (or a TypeScript cast or generic arrow, which read the same): a `<` where an expression starts.
fn jsx_like(s: &[u16], v: &[Tok]) -> Option<usize> {
    let mut prev: Option<&Tok> = None;
    for (n, t) in v.iter().enumerate() {
        if matches!(t.k, T::LineC | T::BlockC) {
            continue;
        }
        if is_p(s, t, "<") {
            let starts_expr = match prev {
                None => true,
                Some(p) => {
                    (p.k == T::P && !p_in(s, p, &[")", "]", "}", "++", "--"]))
                        || is_kw(s, p, &["return", "yield", "await", "default", "case"])
                }
            };
            let next_ok = v.get(n + 1).is_some_and(|x| x.k == T::Word || is_p(s, x, ">"));
            if starts_expr && next_ok {
                return Some(t.a as usize);
            }
        }
        prev = Some(t);
    }
    None
}

fn starts_cont(s: &[u16], t: &Tok) -> bool {
    (t.k == T::P
        && (p_in(s, t, &[".", "?.", "+", "-", "*", "/", "%", "**", "<", ">", "<=", ">=", "|", "&", "^", "<<", ">>", ">>>", "?", ":", ","])
            || p_in(s, t, &ASSIGN)
            || p_in(s, t, &LOGIC)))
        || is_kw(s, t, &["instanceof", "in", "of", "as", "satisfies"])
}

struct JsOut<'a> {
    s: &'a [u16],
    v: &'a [Tok],
    unit: &'a [u16],
    out: Vec<u16>,
}

struct F {
    bk: u8,
    base: isize,
    sw: bool,
    in_case: bool,
    /// an object literal written over several lines: one property per line
    expand: bool,
}

impl JsOut<'_> {
    /// Does the line that starts with `t` carry on the statement before it?
    fn cont(&self, f: &F, ps: Option<&Tok>, t: &Tok) -> bool {
        let s = self.s;
        let Some(p) = ps else { return false };
        if f.bk == BLOCK {
            match p.k {
                T::P => {
                    if p_in(s, p, &[";", "{"]) {
                        false
                    } else if is_p(s, p, "}") {
                        if p.bk == BLOCK { p_in(s, t, &[".", "?."]) } else { starts_cont(s, t) }
                    } else if is_p(s, p, ")") {
                        p.fl & CTRL != 0 && !is_p(s, t, "{") || starts_cont(s, t)
                    } else if p_in(s, p, &["]", "++", "--"]) {
                        starts_cont(s, t)
                    } else if is_p(s, p, ":") {
                        p.fl & TERN != 0
                    } else {
                        true
                    }
                }
                T::Word if is_kw(s, p, &["else", "do"]) => !is_p(s, t, "{"),
                T::Word if is_kw(s, p, &["typeof", "instanceof", "in", "of", "new", "await", "extends", "void", "delete", "as"]) => true,
                _ => starts_cont(s, t),
            }
        } else {
            let opener = p.k == T::P && p.bk != 0 && !p_in(s, p, &["}", ")", "]"]);
            !(opener || p_in(s, p, &[",", ";"]) || p.k == T::LineC || is_p(s, t, ","))
        }
    }

    /// A line break where the source has none: after `{` and `;`, around `}`, after a case label.
    fn forced(&self, f: &F, ps: Option<&Tok>, i: usize, col: usize) -> bool {
        let s = self.s;
        let t = &self.v[i];
        let Some(p) = ps else { return false };
        if matches!(t.k, T::LineC | T::BlockC) {
            return false;
        }
        let open = |x: &Tok| x.bk == BLOCK || x.fl & EXPAND != 0;
        if is_p(s, p, "{") && open(p) && p.pair as usize != i {
            return true;
        }
        if is_p(s, t, "}") && open(t) && self.v[t.pair as usize].b != p.b {
            return true;
        }
        if is_p(s, p, ";") && f.bk == BLOCK {
            return true;
        }
        if is_p(s, p, ",") && ((f.bk == OBJ && f.expand) || (f.bk == BLOCK && col > 80)) {
            return true; // one property per line; a long `var a = 1, b = 2, ...` one per line too
        }
        if p.k == T::P && p.fl & CASE != 0 {
            return !is_p(s, t, "{");
        }
        if is_p(s, p, "}") && p.bk == BLOCK && f.bk == BLOCK {
            let next_stmt = match t.k {
                T::Word => {
                    !is_kw(s, t, &["else", "catch", "finally", "instanceof", "in", "of", "as", "satisfies"])
                        && !(p.fl & DO != 0 && is_kw(s, t, &["while"]))
                }
                T::Str | T::Num | T::Tmpl | T::Re => true,
                T::P => p_in(s, t, &["{", "!", "~", "@"]),
                _ => false,
            };
            return next_stmt;
        }
        false
    }

    /// One space between `p` and `t` on the same line?
    fn space(&self, p: &Tok, t: &Tok) -> bool {
        let s = self.s;
        if matches!(p.k, T::BlockC) || matches!(t.k, T::BlockC | T::LineC) {
            return t.sp;
        }
        if t.k == T::P {
            if p_in(s, t, &[",", ";", ")", "]"]) {
                return false;
            }
            if is_p(s, t, "}") {
                return !is_p(s, p, "{");
            }
            if p_in(s, t, &[".", "?."]) {
                return p.k == T::Num && t.sp;
            }
            if is_p(s, t, "(") {
                match p.k {
                    T::Word if is_kw(s, p, &KW_SPACE) => return true,
                    T::Word if is_kw(s, p, &["function", "async", "get", "set"]) => return t.sp,
                    T::Word => return false,
                    T::P if p_in(s, p, &[")", "]"]) => return false,
                    T::P if p.bk != 0 || p_in(s, p, &[".", "?.", "...", "!", "~"]) => return t.sp && !p_in(s, p, &["(", "["]),
                    T::P => {}
                    _ => return t.sp,
                }
            }
            if is_p(s, t, "[") {
                match p.k {
                    T::Word => return is_kw(s, p, &KW_SPACE),
                    T::P if p_in(s, p, &[")", "]"]) => return false,
                    _ => {}
                }
            }
            if is_p(s, t, "{") {
                return !p_in(s, p, &["(", "[", "...", "!", ".", "?."]);
            }
            if p_in(s, t, &ASSIGN) || p_in(s, t, &LOGIC) {
                return true;
            }
            if p_in(s, t, &["?", ":"]) {
                return if t.fl & TERN != 0 {
                    true
                } else if is_p(s, t, ":") {
                    false
                } else {
                    t.sp
                };
            }
        }
        if p.k == T::P {
            if p_in(s, p, &[",", ";"]) {
                return true;
            }
            if p_in(s, p, &["(", "[", ".", "?.", "..."]) {
                return false;
            }
            if is_p(s, p, "{") {
                return true;
            }
            if p_in(s, p, &ASSIGN) || p_in(s, p, &LOGIC) {
                return true;
            }
            if is_p(s, p, "?") {
                return p.fl & TERN != 0 || t.sp;
            }
            if is_p(s, p, ":") {
                return true;
            }
            if p_in(s, p, &[")", "]", "}"]) && matches!(t.k, T::Word | T::Num | T::Str | T::Re) {
                return true;
            }
            return t.sp;
        }
        if matches!(p.k, T::Word | T::Num | T::Str | T::Re) && matches!(t.k, T::Word | T::Num | T::Str | T::Re) {
            return true;
        }
        t.sp
    }

    fn run(&mut self, base: usize) {
        let (s, v) = (self.s, self.v);
        let mut st: Vec<F> = vec![F { bk: BLOCK, base: base as isize - 1, sw: false, in_case: false, expand: false }];
        let mut line: isize = base as isize;
        let mut ps: Option<usize> = None;
        for i in 0..v.len() {
            let t = v[i];
            let f = st.last().expect("frame");
            let closer = t.k == T::P && t.bk != 0 && p_in(s, &t, &["}", ")", "]"]);
            let psig = ps.map(|k| &v[k]);
            let mut brk = t.nl;
            let col = self.out.len() - self.out.iter().rposition(|&c| c == LF).map_or(0, |k| k + 1);
            if i > 0 && brk == 0 && self.forced(f, psig, i, col) {
                brk = 1;
            }
            if brk >= 2 && (closer || psig.is_some_and(|p| p.k == T::P && p.bk != 0 && !p_in(s, p, &["}", ")", "]"]))) {
                brk = 1;
            }
            if i == 0 || brk > 0 {
                let mut ind = if closer {
                    f.base
                } else {
                    let mut n = f.base + 1;
                    if f.sw && f.in_case && !is_kw(s, &t, &["case", "default"]) {
                        n += 1;
                    }
                    if self.cont(f, psig, &t) {
                        n += 1;
                    }
                    n
                };
                if i == 0 {
                    ind = base as isize;
                    indent(&mut self.out, self.unit, ind);
                } else {
                    newline(&mut self.out, self.unit, ind, brk >= 2);
                }
                line = ind;
            } else if self.space(&v[i - 1], &t) || joins(s, &v[i - 1], &t) {
                self.out.push(SP);
            }
            if t.k == T::BlockC {
                comment(
                    &mut self.out,
                    s,
                    t.a as usize,
                    t.b as usize,
                    if brk > 0 || i == 0 { own_line(s, t.a as usize) } else { None },
                    self.unit,
                    line,
                );
            } else {
                self.out.extend_from_slice(&s[t.a as usize..t.b as usize]);
            }
            if closer {
                st.pop();
            } else if t.k == T::P && t.bk != 0 {
                st.push(F { bk: t.bk, base: line, sw: t.fl & SWITCH != 0 && t.bk == BLOCK, in_case: false, expand: t.fl & EXPAND != 0 });
            }
            if t.k == T::P
                && t.fl & CASE != 0
                && let Some(f) = st.last_mut()
            {
                f.in_case = true;
            }
            if !matches!(t.k, T::LineC | T::BlockC) {
                ps = Some(i);
            }
        }
    }
}

/// Would `p` and `t` read as one token if nothing came between them?
fn joins(s: &[u16], p: &Tok, t: &Tok) -> bool {
    let (x, y) = (s[p.b as usize - 1], s[t.a as usize]);
    let ch = |c: u16| if c < 128 { c as u8 as char } else { 'a' };
    (ident(x) && ident(y))
        || matches!(
            (ch(x), ch(y)),
            ('+', '+') | ('-', '-') | ('/', '/') | ('/', '*') | ('*', '/') | ('<', '!') | ('-', '>') | ('?', '.') | ('.', '.')
        )
        || (p.k == T::Num && ch(y) == '.')
        || (ch(x) == '.' && t.k == T::Num)
        || (p.k == T::P && t.k == T::P && PUNCT.iter().any(|w| w.len() > 1 && starts(&[x, y], 0, &w[..2])))
}

/// Restricted productions: a line break here would end the statement.
fn newline_ok(s: &[u16], v: &[Tok], i: usize) -> bool {
    let Some(p) = v[..i].iter().rev().find(|t| !matches!(t.k, T::BlockC)) else { return true };
    // `return }` reads the same over two lines: nothing could have been its value
    let ends = p_in(s, &v[i], &["}", ";", ")", "]", ","]);
    // `++`/`--` after a value would be postfix; after `{`, `;` or an operator they are prefix either way
    let value = matches!(p.k, T::Word | T::Num | T::Str | T::Tmpl | T::Re) || p_in(s, p, &[")", "]"]);
    !((!ends && is_kw(s, p, &["return", "throw", "break", "continue", "yield", "async", "let", "get", "set", "static"]))
        || (value && p_in(s, &v[i], &["++", "--"]))
        || is_p(s, &v[i], "=>"))
}

fn same_js(s: &[u16], a: &[Tok], o: &[u16], b: &[Tok]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).enumerate().all(|(i, (x, y))| {
            let (tx, ty) = (&s[x.a as usize..x.b as usize], &o[y.a as usize..y.b as usize]);
            x.k == y.k
                && (if matches!(x.k, T::BlockC | T::LineC) { same_comment(tx, ty) } else { tx == ty })
                && (i == 0 || x.nl == 0 || y.nl > 0)
                && (y.nl == 0 || x.nl > 0 || newline_ok(s, a, i))
        })
}

/// Format JavaScript or TypeScript. Every line, the first too, is indented by `base` steps of `unit`;
/// no line break at either end.
pub fn js(s: &[u16], unit: &[u16], base: usize) -> Result<Vec<u16>, Fail> {
    let v = js_tokens(s)?;
    if let Some(at) = jsx_like(s, &v) {
        return Err((at, "JSX or a type cast (`<` where a value starts) isn't formatted"));
    }
    let mut o = JsOut { s, v: &v, unit, out: Vec::with_capacity(s.len() + s.len() / 4 + 16) };
    if !v.is_empty() {
        o.run(base);
    }
    let out = o.out;
    let back = js_tokens(&out).map_err(|_| (0usize, "the formatted code read differently, so it was left as it was"))?;
    if !same_js(s, &v, &out, &back) {
        return Err((0, "the formatted code read differently, so it was left as it was"));
    }
    Ok(out)
}

// ---- CSS ----------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum C {
    Word,
    Str,
    Url,
    Open,
    Close,
    Semi,
    Colon,
    Comma,
    LPar,
    RPar,
    Comment,
}

#[derive(Clone, Copy)]
struct Ct {
    k: C,
    a: u32,
    b: u32,
    nl: u8,
    sp: bool,
}

fn css_tokens(s: &[u16]) -> Result<Vec<Ct>, Fail> {
    let mut v: Vec<Ct> = Vec::with_capacity(s.len() / 4 + 4);
    let (mut i, mut nl, mut sp) = (0usize, 0u8, false);
    let (mut braces, mut parens) = (0i32, 0i32);
    while i < s.len() {
        let c = s[i];
        if c == LF || (c == CR && s.get(i + 1) != Some(&LF)) {
            nl = (nl + 1).min(2);
            sp = true;
            i += 1;
            continue;
        }
        if c == CR || sp_char(c) {
            sp = true;
            i += 1;
            continue;
        }
        let start = i;
        let k = match c {
            0x2F if s.get(i + 1) == Some(&0x2A) => {
                i = (i + 2..s.len().saturating_sub(1))
                    .find(|&k| s[k] == 0x2A && s[k + 1] == 0x2F)
                    .ok_or((i, "a comment that never ends"))?
                    + 2;
                C::Comment
            }
            0x22 | 0x27 => {
                i += 1;
                loop {
                    let d = *s.get(i).ok_or((start, "a string that never ends"))?;
                    if d == c {
                        i += 1;
                        break;
                    }
                    if d == LF || d == CR {
                        return Err((start, "a string that never ends"));
                    }
                    i += if d == 0x5C { if s.get(i + 1) == Some(&CR) && s.get(i + 2) == Some(&LF) { 3 } else { 2 } } else { 1 };
                }
                C::Str
            }
            0x7B => {
                i += 1;
                braces += 1;
                C::Open
            }
            0x7D => {
                i += 1;
                braces -= 1;
                if braces < 0 {
                    return Err((start, "a '}' with no '{' before it"));
                }
                C::Close
            }
            0x3B => {
                i += 1;
                C::Semi
            }
            0x3A => {
                i += 1;
                C::Colon
            }
            0x2C => {
                i += 1;
                C::Comma
            }
            0x28 => {
                i += 1;
                parens += 1;
                C::LPar
            }
            0x29 => {
                i += 1;
                parens -= 1;
                if parens < 0 {
                    return Err((start, "a ')' with no '(' before it"));
                }
                C::RPar
            }
            _ => {
                if starts(s, i, "<!--") || starts(s, i, "-->") {
                    return Err((i, "an HTML comment inside the style sheet"));
                }
                while i < s.len() {
                    let d = s[i];
                    if d == 0x5C {
                        i += 2;
                        continue;
                    }
                    if sp_char(d)
                        || d == LF
                        || d == CR
                        || matches!(d, 0x7B | 0x7D | 0x3B | 0x3A | 0x2C | 0x28 | 0x29 | 0x22 | 0x27)
                        || (d == 0x2F && s.get(i + 1) == Some(&0x2A))
                    {
                        break;
                    }
                    i += 1;
                }
                i = i.min(s.len());
                // url( with an unquoted address is one token up to its ')'
                let w = &s[start..i];
                if w.len() == 3 && w.iter().zip(b"url").all(|(&x, &y)| x | 0x20 == y as u16) && s.get(i) == Some(&0x28) {
                    let mut k = i + 1;
                    while k < s.len() && (sp_char(s[k]) || s[k] == LF || s[k] == CR) {
                        k += 1;
                    }
                    if !matches!(s.get(k), Some(&0x22) | Some(&0x27)) {
                        while k < s.len() && s[k] != 0x29 {
                            k += if s[k] == 0x5C { 2 } else { 1 };
                        }
                        if k >= s.len() {
                            return Err((start, "a url( that never ends"));
                        }
                        i = k + 1;
                        let t = Ct { k: C::Url, a: start as u32, b: i as u32, nl, sp };
                        v.push(t);
                        nl = 0;
                        sp = false;
                        continue;
                    }
                }
                if i == start {
                    return Err((i, "a character the formatter doesn't know"));
                }
                C::Word
            }
        };
        v.push(Ct { k, a: start as u32, b: i as u32, nl, sp });
        nl = 0;
        sp = false;
    }
    if braces != 0 {
        return Err((s.len(), "a '{' that is never closed"));
    }
    if parens != 0 {
        return Err((s.len(), "a '(' that is never closed"));
    }
    Ok(v)
}

struct CssOut<'a> {
    s: &'a [u16],
    v: &'a [Ct],
    unit: &'a [u16],
    out: Vec<u16>,
}

impl CssOut<'_> {
    fn text(&mut self, t: Ct) {
        self.out.extend_from_slice(&self.s[t.a as usize..t.b as usize]);
    }
    /// Where the statement starting at `i` ends: its ';', '{' or '}' (outside parentheses), or the end.
    fn stmt_end(&self, mut i: usize) -> usize {
        let mut depth = 0;
        while i < self.v.len() {
            match self.v[i].k {
                C::LPar => depth += 1,
                C::RPar => depth -= 1,
                C::Semi | C::Open | C::Close if depth == 0 => return i,
                _ => {}
            }
            i += 1;
        }
        i
    }
    fn matching(&self, open: usize) -> usize {
        let mut depth = 0;
        for k in open..self.v.len() {
            match self.v[k].k {
                C::Open => depth += 1,
                C::Close => {
                    depth -= 1;
                    if depth == 0 {
                        return k;
                    }
                }
                _ => {}
            }
        }
        self.v.len()
    }
    /// The tokens a..b on one line: whitespace becomes one space, commas get one after them.
    fn inline(&mut self, a: usize, b: usize, sel: Option<isize>) {
        let mut depth = 0;
        for k in a..b {
            let t = self.v[k];
            if k > a {
                let p = self.v[k - 1];
                if p.k == C::Comma {
                    match sel {
                        Some(d) if depth == 0 => newline(&mut self.out, self.unit, d, false),
                        _ => self.out.push(SP),
                    }
                } else if (t.sp && !matches!(t.k, C::Comma | C::Semi)) || bang(self.s, t) {
                    self.out.push(SP);
                }
            }
            match t.k {
                C::LPar => depth += 1,
                C::RPar => depth -= 1,
                _ => {}
            }
            self.text(t);
        }
    }
    /// A declaration `prop: value` (tokens a..b), or an at-rule statement.
    fn decl(&mut self, a: usize, b: usize, d: isize) {
        let v = self.v;
        if b >= a + 2 && v[a].k == C::Word && v[a + 1].k == C::Colon {
            self.text(v[a]);
            self.text(v[a + 1]);
            if b == a + 2 {
                return;
            }
            let custom = self.s[v[a].a as usize..].starts_with(&[0x2D, 0x2D]);
            if custom {
                // a custom property keeps its value exactly
                self.out.push(SP);
                let (x, y) = (v[a + 2].a as usize, v[b - 1].b as usize);
                self.out.extend_from_slice(&self.s[x..y]);
                return;
            }
            self.out.push(SP);
            let lines = (a + 3..b).any(|k| v[k].nl > 0);
            if !lines {
                self.inline(a + 2, b, None);
                return;
            }
            // a value written over several lines (grid areas, long lists) keeps its lines
            for k in a + 2..b {
                if k > a + 2 {
                    if v[k].nl > 0 {
                        newline(&mut self.out, self.unit, d + 1, false);
                    } else if v[k].sp || v[k - 1].k == C::Comma {
                        self.out.push(SP);
                    }
                }
                self.text(v[k]);
            }
        } else {
            self.inline(a, b, None);
        }
    }
    fn block(&mut self, mut i: usize, end: usize, d: isize, first_line: bool) {
        let v = self.v;
        let mut first = true;
        while i < end {
            let t = v[i];
            let blank = !first && t.nl >= 2;
            if t.k == C::Comment {
                if t.nl > 0 || first || i == 0 {
                    if first && first_line && self.out.is_empty() {
                        indent(&mut self.out, self.unit, d);
                    } else {
                        newline(&mut self.out, self.unit, d, blank);
                    }
                    comment(&mut self.out, self.s, t.a as usize, t.b as usize, own_line(self.s, t.a as usize), self.unit, d);
                } else {
                    self.out.push(SP);
                    self.text(t);
                }
                i += 1;
                first = false;
                continue;
            }
            if t.k == C::Semi {
                i += 1;
                continue; // an empty statement
            }
            let j = self.stmt_end(i);
            if first && first_line && self.out.is_empty() {
                indent(&mut self.out, self.unit, d);
            } else {
                newline(&mut self.out, self.unit, d, blank);
            }
            first = false;
            if j < end && v[j].k == C::Open {
                let close = self.matching(j);
                let custom = self.s[t.a as usize..].starts_with(&[0x2D, 0x2D]) && v[i + 1..j].iter().any(|x| x.k == C::Colon);
                if custom {
                    let stop = if close + 1 < end && v[close + 1].k == C::Semi { close + 2 } else { close + 1 };
                    let (x, y) = (t.a as usize, v[stop - 1].b as usize);
                    self.out.extend_from_slice(&self.s[x..y]);
                    i = stop;
                    continue;
                }
                let at = self.s[t.a as usize] == b'@' as u16;
                self.inline(i, j, if at { None } else { Some(d) });
                self.out.extend_from_slice(&[SP, b'{' as u16]);
                if close == j + 1 {
                    self.out.push(b'}' as u16);
                } else {
                    self.block(j + 1, close, d + 1, false);
                    newline(&mut self.out, self.unit, d, false);
                    self.out.push(b'}' as u16);
                }
                i = close + 1;
            } else {
                self.decl(i, j, d);
                self.out.push(b';' as u16);
                i = if j < end && v[j].k == C::Semi { j + 1 } else { j };
            }
        }
    }
}

/// `!important`: the space before it can't matter.
fn bang(s: &[u16], t: Ct) -> bool {
    t.k == C::Word && s[t.a as usize] == b'!' as u16
}

/// Semicolons that change nothing: before '}' or another ';', after '{', and at the end.
fn css_canon(v: &[Ct]) -> Vec<usize> {
    let mut keep = Vec::with_capacity(v.len());
    for (i, t) in v.iter().enumerate() {
        if t.k == C::Semi {
            let next = v[i + 1..].iter().find(|x| x.k != C::Comment).map(|x| x.k);
            let prev = keep.last().map(|&k: &usize| v[k].k);
            if matches!(next, None | Some(C::Close) | Some(C::Semi)) || matches!(prev, None | Some(C::Open) | Some(C::Semi)) {
                continue;
            }
        }
        keep.push(i);
    }
    keep
}

fn same_css(s: &[u16], a: &[Ct], o: &[u16], b: &[Ct]) -> bool {
    let (ka, kb) = (css_canon(a), css_canon(b));
    if ka.len() != kb.len() {
        return false;
    }
    let free = |k: C| matches!(k, C::Open | C::Close | C::Semi | C::Comma | C::Comment);
    for n in 0..ka.len() {
        let (x, y) = (a[ka[n]], b[kb[n]]);
        let (tx, ty) = (&s[x.a as usize..x.b as usize], &o[y.a as usize..y.b as usize]);
        if x.k != y.k || !(if x.k == C::Comment { same_comment(tx, ty) } else { tx == ty }) {
            return false;
        }
        // the space between selector parts and values is part of their meaning
        if n > 0 && ka[n - 1] + 1 == ka[n] && kb[n - 1] + 1 == kb[n] {
            let p = a[ka[n - 1]].k;
            // a declaration's colon has a space after it; a selector's (a:hover) never does
            let decl_colon = x.k == C::Colon && b.get(kb[n] + 1).is_some_and(|z| z.sp || z.nl > 0);
            if !free(p) && !free(x.k) && p != C::Colon && !decl_colon && !bang(s, x) && (x.sp || x.nl > 0) != (y.sp || y.nl > 0) {
                return false;
            }
        }
    }
    true
}

/// Format a style sheet; every line indented by `base` steps of `unit`, no line break at either end.
pub fn css(s: &[u16], unit: &[u16], base: usize) -> Result<Vec<u16>, Fail> {
    let v = css_tokens(s)?;
    let mut o = CssOut { s, v: &v, unit, out: Vec::with_capacity(s.len() + s.len() / 4 + 16) };
    o.block(0, v.len(), base as isize, true);
    let out = o.out;
    let back = css_tokens(&out).map_err(|_| (0usize, "the formatted style sheet read differently, so it was left as it was"))?;
    if !same_css(s, &v, &out, &back) {
        return Err((0, "the formatted style sheet read differently, so it was left as it was"));
    }
    Ok(out)
}

/// A style="" value on one line: `color: red; margin: 0`. None when it isn't plain declarations.
pub fn css_inline(s: &[u16]) -> Option<Vec<u16>> {
    if s.contains(&LF) || s.contains(&CR) {
        return None;
    }
    let v = css_tokens(s).ok()?;
    if v.iter().any(|t| matches!(t.k, C::Open | C::Close | C::Comment)) {
        return None;
    }
    let mut o = CssOut { s, v: &v, unit: &[], out: Vec::with_capacity(s.len() + 8) };
    let mut i = 0;
    let trailing = v.last().is_some_and(|t| t.k == C::Semi);
    while i < v.len() {
        if v[i].k == C::Semi {
            i += 1;
            continue;
        }
        let j = o.stmt_end(i);
        if !o.out.is_empty() {
            o.out.extend_from_slice(&[b';' as u16, SP]);
        }
        o.decl(i, j, 0);
        i = j + 1;
    }
    if trailing && !o.out.is_empty() {
        o.out.push(b';' as u16);
    }
    let out = o.out;
    let back = css_tokens(&out).ok()?;
    same_css(s, &v, &out, &back).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn js2(s: &str) -> String {
        match js(&u(s), &u("  "), 0) {
            Ok(v) => String::from_utf16_lossy(&v).replace("\r\n", "\n"),
            Err(e) => format!("ERR {} {}", e.0, e.1),
        }
    }
    fn css2(s: &str) -> String {
        match css(&u(s), &u("  "), 0) {
            Ok(v) => String::from_utf16_lossy(&v).replace("\r\n", "\n"),
            Err(e) => format!("ERR {} {}", e.0, e.1),
        }
    }
    #[test]
    fn javascript() {
        assert_eq!(
            js2("function f(a,b){if(a){return b}else{return a}}"),
            "function f(a, b) {\n  if (a) {\n    return b\n  } else {\n    return a\n  }\n}"
        );
        assert_eq!(js2("var a=1;var b={x:1,y:[1,2]};"), "var a = 1;\nvar b = { x: 1, y: [1, 2] };");
        // an object with a function in it opens up; a template literal stays exactly as it is
        assert_eq!(
            js2("x={a:function(){go()},b:`\n  keep ${y}\n`}"),
            "x = {\n  a: function() {\n    go()\n  },\n  b: `\n  keep ${y}\n`\n}"
        );
        // line breaks already there stay (no semicolons here), and continuation lines step in
        assert_eq!(
            js2("const a = 1\nconst b = a\n  .map(x => x*2)\n  .filter(Boolean)"),
            "const a = 1\nconst b = a\n  .map(x => x*2)\n  .filter(Boolean)"
        );
        assert_eq!(js2("switch(x){case 1:a();break;default:b()}"), "switch (x) {\n  case 1:\n    a();\n    break;\n  default:\n    b()\n}");
        // regular expressions and division
        assert_eq!(js2("a=b/2/c;r=/=+,/g.test(s)"), "a = b/2/c;\nr = /=+,/g.test(s)");
        assert_eq!(js2("for(let i=0;i<n;i++){}"), "for (let i = 0; i<n; i++) {}");
        assert_eq!(js2("a ? b : c; x = y?.z ?? 1"), "a ? b : c;\nx = y?.z ?? 1");
        assert_eq!(js2("if (a) b()\nelse c()"), "if (a) b()\nelse c()");
        assert_eq!(js2("if (a)\nb()"), "if (a)\n  b()");
        // TypeScript
        assert_eq!(
            js2("function f<T>(a?: T, b: number = 1): Map<string,T> {return new Map<string,T>()}"),
            "function f<T>(a?: T, b: number = 1): Map<string, T> {\n  return new Map<string, T>()\n}"
        );
        assert_eq!(js2("interface A {a: string; b?: number}"), "interface A {\n  a: string;\n  b?: number\n}");
        // comments stay where they are
        assert_eq!(js2("a(); // one\n/* two\n   lines */\nb()"), "a(); // one\n/* two\n   lines */\nb()");
        assert_eq!(js2("  if (x) {\n    /**\n     * doc\n     */\n    y()\n  }"), "if (x) {\n  /**\n   * doc\n   */\n  y()\n}");
        assert_eq!(js2("return <div/>").split(' ').next(), Some("ERR"));
        assert_eq!(js2("a = 'x").split(' ').next(), Some("ERR"));
        assert_eq!(js2("a = 1 .toString(); b = a - -c; d = a + +e"), "a = 1 .toString();\nb = a - -c;\nd = a + +e");
        assert_eq!(
            js2("class A extends B{constructor(){super();this.x=1}get y(){return 2}}"),
            "class A extends B {\n  constructor() {\n    super();\n    this.x = 1\n  }\n  get y() {\n    return 2\n  }\n}"
        );
        assert_eq!(js2("do{x++}while(x<5)"), "do {\n  x++\n} while (x<5)");
        assert_eq!(js2("try{a()}catch(e){b(e)}finally{c()}"), "try {\n  a()\n} catch (e) {\n  b(e)\n} finally {\n  c()\n}");
        assert_eq!(js2("import {a,b} from 'x';export default {name:'y'}"), "import { a, b } from 'x';\nexport default { name: 'y' }");
        assert_eq!(js2("(function(){var a=1})();"), "(function() {\n  var a = 1\n})();");
        assert_eq!(js2("label: for(;;){break label}"), "label: for (;;) {\n  break label\n}");
    }
    #[test]
    fn stylesheets() {
        assert_eq!(css2("a{color:red;margin:0 auto}b,i>em{x:1}"), "a {\n  color: red;\n  margin: 0 auto;\n}\nb,\ni>em {\n  x: 1;\n}");
        assert_eq!(
            css2("@media (min-width:600px){.a:hover{color:rgba(0,0,0,.5)!important}}"),
            "@media (min-width:600px) {\n  .a:hover {\n    color: rgba(0, 0, 0, .5) !important;\n  }\n}"
        );
        assert_eq!(css2(":root{--x: a,b;--y:{a:b}}"), ":root {\n  --x: a,b;\n  --y:{a:b}\n}");
        assert_eq!(
            css2("a{background:url(data:image/png;base64,AAA=) no-repeat}"),
            "a {\n  background: url(data:image/png;base64,AAA=) no-repeat;\n}"
        );
        assert_eq!(css2("/* top */\na {}\n\n\nb { c: d } /* after */"), "/* top */\na {}\n\nb {\n  c: d;\n} /* after */");
        assert_eq!(css2("div p{a:b}"), "div p {\n  a: b;\n}");
        assert_eq!(css2(".g{grid-template-areas:\n  \"a b\"\n  \"c d\";}"), ".g {\n  grid-template-areas: \"a b\"\n    \"c d\";\n}");
        assert_eq!(css2("a{b:c"), "ERR 5 a '{' that is never closed");
        assert_eq!(String::from_utf16_lossy(&css_inline(&u("color:red;margin:0 auto;")).unwrap()), "color: red; margin: 0 auto;");
        assert_eq!(String::from_utf16_lossy(&css_inline(&u("width:calc(100% - 2px)")).unwrap()), "width: calc(100% - 2px)");
    }

    /// CODE_CORPUS = a file listing paths; CODE_OUT = a folder for the results. Every file must format
    /// or give a reason, and formatting the result again must change nothing.
    #[test]
    #[ignore]
    fn code_corpus() {
        let list = std::fs::read_to_string(std::env::var("CODE_CORPUS").unwrap()).unwrap();
        let out = std::env::var("CODE_OUT").ok();
        let (mut ok, mut bad, mut unstable) = (0, 0, 0);
        for (n, path) in list.lines().filter(|l| !l.trim().is_empty()).enumerate() {
            let Ok(bytes) = std::fs::read(path) else { continue };
            let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n").replace('\n', "\r\n");
            let s = u(&text);
            let is_css = path.ends_with(".css");
            let t0 = std::time::Instant::now();
            let r = if is_css { css(&s, &u("  "), 0) } else { js(&s, &u("  "), 0) };
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            match r {
                Ok(o) => {
                    ok += 1;
                    let again = if is_css { css(&o, &u("  "), 0) } else { js(&o, &u("  "), 0) };
                    let stable = again.as_ref().is_ok_and(|x| *x == o);
                    if !stable {
                        unstable += 1;
                    }
                    println!("OK{} {:>8.2}ms {:>8} -> {:>8} {}", if stable { "  " } else { " UNSTABLE" }, ms, s.len(), o.len(), path);
                    if let Some(dir) = &out {
                        std::fs::write(format!("{dir}/{n}.{}", if is_css { "css" } else { "js" }), String::from_utf16_lossy(&o)).unwrap();
                        if !stable && let Ok(x) = again {
                            std::fs::write(format!("{dir}/{n}.again.{}", if is_css { "css" } else { "js" }), String::from_utf16_lossy(&x))
                                .unwrap();
                        }
                    }
                }
                Err((at, why)) => {
                    bad += 1;
                    if !is_css && at == 0 {
                        // where the read-back first differs
                        let v = js_tokens(&s).unwrap();
                        let mut o = JsOut { s: &s, v: &v, unit: &u("  "), out: Vec::new() };
                        o.run(0);
                        let back = js_tokens(&o.out);
                        match back {
                            Err((p, w)) => {
                                let a = p.saturating_sub(60);
                                println!("  reread fails: {w} near {:?}", String::from_utf16_lossy(&o.out[a..(p + 60).min(o.out.len())]));
                            }
                            Ok(b) => {
                                let k = (0..v.len().min(b.len()))
                                    .find(|&i| {
                                        let (x, y) = (&v[i], &b[i]);
                                        x.k != y.k
                                            || s[x.a as usize..x.b as usize] != o.out[y.a as usize..y.b as usize]
                                            || (x.nl > 0 && y.nl == 0)
                                            || (y.nl > 0 && x.nl == 0 && !newline_ok(&s, &v, i))
                                    })
                                    .unwrap_or(v.len().min(b.len()));
                                let ctx = |q: usize, t: &[u16]| String::from_utf16_lossy(&t[q.saturating_sub(70)..(q + 50).min(t.len())]);
                                if k < v.len() && k < b.len() {
                                    println!(
                                        "  token {k}: src {:?} {:?}\n    src: {:?}\n    out: {:?}",
                                        v[k].k,
                                        b[k].k,
                                        ctx(v[k].a as usize, &s),
                                        ctx(b[k].a as usize, &o.out)
                                    );
                                } else {
                                    println!("  token count {} vs {}", v.len(), b.len());
                                }
                            }
                        }
                    }
                    let line = s[..at.min(s.len())].iter().filter(|&&c| c == LF).count() + 1;
                    println!("ERR line {line}: {why} {path}");
                }
            }
        }
        println!("ok {ok}, refused {bad}, unstable {unstable}");
    }
}
