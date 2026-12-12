//! Format document for the languages whose blocks are in braces: C, C++, C#, Java, Kotlin, Go, Rust,
//! Swift, Dart, Scala, PHP and the rest of that family (the rows of src/code.rs with `Engine::Brace`).
//!
//! What it does, and no more:
//! - Every line is indented by the brackets it is inside. A line that goes on from the one above (it
//!   starts with an operator, or the line above ends with one) gets one more step, and so does the
//!   one-line body of an `if`, `for` or `while` without braces.
//! - Spacing changes only where it can't matter: after commas, around assignment and comparison, just
//!   inside brackets, after `if` and friends, before `{`. Arithmetic, `<` `>`, `*` and `&` stay as
//!   written: they may be generics, pointers or unary. Runs of spaces that align things are kept.
//! - Every line break already there stays. In a language where statements end with `;`, lines are also
//!   split after `;` and around the braces of a block written on one line. Where a line break can end
//!   a statement (Go, Kotlin, Swift, Scala...) none is ever added.
//! - Strings, comments and directives are copied exactly; a comment over several lines moves as one.
//!
//! Every result is read back before it is used: it must give the same tokens in the same order, with
//! line breaks where they were (and, where they can end a statement, nowhere else). If the brackets
//! don't match, or anything is off, the text is left exactly as it was.
//!
//! Memory: the token list of the input, a few flags per token and the token list of the check, all
//! freed on return.

use crate::code::*;

const CR: u16 = 13;
const LF: u16 = 10;
const SP: u16 = 0x20;
const TAB: u16 = 9;

const NONE: u32 = u32::MAX;

fn opener(s: &[u16], t: &Tok) -> bool {
    t.k == K::P && t.b - t.a == 1 && matches!(s[t.a as usize], 0x7B | 0x28 | 0x5B)
}
fn closer(s: &[u16], t: &Tok) -> bool {
    t.k == K::P && t.b - t.a == 1 && matches!(s[t.a as usize], 0x7D | 0x29 | 0x5D)
}
fn comment(t: &Tok) -> bool {
    matches!(t.k, K::LineC | K::BlockC)
}
fn one_of(s: &[u16], t: &Tok, set: &[&str]) -> bool {
    set.iter().any(|w| t.is(s, w))
}

/// The name of a directive: `if` for `#  if`, `# ifdef`...
fn directive<'a>(s: &'a [u16], t: &Tok) -> &'a [u16] {
    let mut a = t.a as usize + 1;
    while a < t.b as usize && blank(s[a]) {
        a += 1;
    }
    let mut b = a;
    while b < t.b as usize && s[b] < 128 && (s[b] as u8).is_ascii_alphabetic() {
        b += 1;
    }
    &s[a..b]
}
fn dir_is(d: &[u16], w: &str) -> bool {
    d.len() == w.len() && starts(d, 0, w)
}
fn dir_starts(d: &[u16], w: &str) -> bool {
    d.len() >= w.len() && starts(d, 0, w)
}

/// What is known of each token before anything is written.
struct Plan {
    /// the bracket that matches (for brackets)
    pair: Vec<u32>,
    /// a line break must come before this token
    brk: Vec<bool>,
}

struct Open {
    at: usize,
    semi: bool,
    grew: bool,
    nl: bool,
}

/// Match the brackets, and (where a line break means nothing) decide which lines to split.
fn plan(p: &Profile, s: &[u16], v: &[Tok]) -> Result<Plan, Fail> {
    let n = v.len();
    let mut pair = vec![NONE; n];
    let mut brk = vec![false; n];
    // a brace that is written on one line and is opened out
    let mut grown = vec![false; n];
    // a brace (or the file) whose statements are each on a line
    let mut multi = vec![false; n];
    let mut st: Vec<Open> = Vec::new();
    let mut saved: Vec<Vec<usize>> = Vec::new();
    let semi = p.lays(SEMI);
    for i in 0..n {
        let t = &v[i];
        if t.nl > 0 {
            for f in st.iter_mut() {
                f.nl = true;
            }
        }
        if t.k == K::Pre && p.has(PREPROC) {
            // the branches of #if ... #else ... #endif each start from the brackets open at the #if
            let d = directive(s, t);
            if dir_starts(d, "if") {
                saved.push(st.iter().map(|f| f.at).collect());
            } else if dir_starts(d, "el") {
                if let Some(keep) = saved.last() {
                    st.retain(|f| keep.contains(&f.at));
                    for &at in keep {
                        if !st.iter().any(|f| f.at == at) {
                            st.push(Open { at, semi: false, grew: false, nl: true });
                        }
                    }
                    st.sort_by_key(|f| f.at);
                }
            } else if dir_starts(d, "endif") {
                saved.pop();
            }
            continue;
        }
        if t.k != K::P {
            continue;
        }
        if opener(s, t) {
            st.push(Open { at: i, semi: false, grew: false, nl: false });
        } else if closer(s, t) {
            let want = match s[t.a as usize] {
                0x7D => 0x7B,
                0x29 => 0x28,
                _ => 0x5B,
            };
            let f = st.pop().ok_or((t.a as usize, "a bracket that closes nothing"))?;
            if s[v[f.at].a as usize] != want {
                return Err((t.a as usize, "a bracket that doesn't match the one it closes"));
            }
            // across the branches of an #if a bracket may close twice: the first pairing stays
            if pair[f.at] == NONE {
                pair[f.at] = i as u32;
                pair[i] = f.at as u32;
            }
            let brace = want == 0x7B;
            let grow = semi && brace && !f.nl && (f.semi || f.grew) && i > f.at + 1;
            if grow {
                grown[f.at] = true;
            }
            if brace && (f.nl || grow) {
                multi[f.at] = true;
            }
            if let Some(up) = st.last_mut() {
                up.grew |= grow || f.grew;
            }
        } else if t.is(s, ";")
            && let Some(f) = st.last_mut()
        {
            f.semi = true;
        }
    }
    if let Some(f) = st.last() {
        return Err((v[f.at].a as usize, "a bracket that is never closed"));
    }
    if !semi {
        return Ok(Plan { pair, brk });
    }
    // which lines to split
    let mut owner: Vec<u32> = Vec::new();
    for i in 0..n {
        let t = &v[i];
        if t.k != K::P {
            continue;
        }
        if opener(s, t) {
            owner.push(i as u32);
            if grown[i] {
                brk[i + 1] = true;
            }
        } else if closer(s, t) {
            let o = owner.pop().unwrap_or(NONE) as usize;
            if o < n && grown[o] {
                brk[i] = true;
                // what follows the block that was opened out, unless it belongs to it
                if let Some(nx) = v.get(i + 1)
                    && nx.nl == 0
                    && nx.k == K::Word
                    && !one_of(s, nx, &["else", "catch", "finally", "while"])
                    && o > 0
                    && (v[o - 1].p(s, ")") || one_of(s, &v[o - 1], &["else", "try", "do", "finally"]))
                {
                    brk[i + 1] = true;
                }
            }
        } else if t.is(s, ";") {
            let inside = owner.last().copied();
            let block = match inside {
                None => true,
                Some(o) => s[v[o as usize].a as usize] == 0x7B && multi[o as usize],
            };
            if block && let Some(nx) = v.get(i + 1) {
                let trailing = nx.k == K::LineC || (nx.k == K::BlockC && v.get(i + 2).is_none_or(|t| t.nl > 0));
                if nx.nl == 0 && !trailing && !closer(s, nx) {
                    brk[i + 1] = true;
                }
            }
        }
    }
    Ok(Plan { pair, brk })
}

struct Frame {
    /// the indent of the line it was opened on
    base: i32,
    brace: bool,
    /// a switch's block, and has a `case` been seen in it
    sw: bool,
    cased: bool,
    /// the parentheses of `if (...)`, `for (...)`...
    ctrl: bool,
    /// what is inside starts on the line of the bracket, so later lines already hang
    hang: bool,
    at: usize,
}

const STARTS: &[&str] = &[
    ".", "?.", "?", ":", "&&", "||", "==", "!=", "<=", ">=", "=", "+=", "-=", "*=", "/=", "->", "=>", "??", "?:", "|>", "<<", ">>", "/",
    "%", "^", "and", "or",
];
const ENDS: &[&str] = &[
    "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", ":=", "??=", "==", "!=", "<=", ">=", "===", "!==", "&&", "||", "??",
    "?:", "+", "-", "/", "%", "&", "|", "^", "<<", "->", "=>", ".", "?.", "::", "<-", "|>", "..", "and", "or", "`",
];

/// The indent step of the text: a tab or so many spaces. It is read off the first line that follows
/// a `{`: how much further in it is than the line of that brace (lines inside strings and comments,
/// and lines that only go on from the one above, say nothing about the step).
pub fn unit(p: &Profile, s: &[u16], v: &[Tok]) -> Vec<u16> {
    let mut line: Option<&[u16]> = Some(&[]);
    for (i, t) in v.iter().enumerate().take(20000) {
        if t.nl == 0 && i > 0 {
            continue;
        }
        let w = lead(s, t.a as usize);
        if i > 0
            && v[i - 1].p(s, "{")
            && !closer(s, t)
            && t.k != K::Pre
            && !v.get(i + 1).is_some_and(|n| n.p(s, ":"))
            && let (Some(a), Some(b)) = (line, w)
            && b.len() > a.len()
            && b.starts_with(a)
        {
            let more = &b[a.len()..];
            if more[0] == TAB {
                return vec![TAB];
            }
            if more.iter().all(|&x| x == SP) && more.len() <= 8 {
                return vec![SP; more.len()];
            }
        }
        if t.k != K::Pre {
            line = w;
        }
    }
    if p.indent == 0 { vec![TAB] } else { vec![SP; p.indent as usize] }
}

fn put_indent(out: &mut Vec<u16>, unit: &[u16], n: i32) {
    for _ in 0..n.max(0) {
        out.extend_from_slice(unit);
    }
}

/// Is the token at `i` an operator with a value on each side, written so that spaces can be added?
fn binary(p: &Profile, s: &[u16], v: &[Tok], i: usize) -> bool {
    let t = &v[i];
    if t.k != K::P || !p.spaced.iter().any(|w| t.is(s, w)) || i == 0 || i + 1 >= v.len() {
        return false;
    }
    let (a, b) = (&v[i - 1], &v[i + 1]);
    if b.nl > 0 {
        // the operator ends its line: only the space before it is ours
        return operand_end(s, a) && !(a.k == K::P && !t.sp);
    }
    let left = operand_end(s, a);
    // stuck to another operator on either side: it may be part of one this table doesn't know
    let glued = (a.k == K::P && !t.sp && !closer(s, a)) || (b.k == K::P && !b.sp && !opener(s, b));
    let right = !(closer(s, b) || b.p(s, ",") || b.p(s, ";") || comment(b) || b.k == K::Pre);
    left && right && !glued
}
/// Is token `i` a `+`, `-` or `/` stuck between two operands on one line (`a+1`)? After a name or a
/// number it can only be the operator with two sides. (Not after a `)` where that may be a cast, as in
/// `(int)-1`; not after a keyword, as in `return -1`.)
fn sum(p: &Profile, s: &[u16], v: &[Tok], i: usize) -> bool {
    let t = &v[i];
    if t.k != K::P || t.b - t.a != 1 || !matches!(s[t.a as usize], 0x2B | 0x2D | 0x2F) || i == 0 || i + 1 >= v.len() {
        return false;
    }
    let (a, b) = (&v[i - 1], &v[i + 1]);
    if t.sp || b.sp || t.nl > 0 || b.nl > 0 {
        return false;
    }
    let casts = p.has(PREPROC) || matches!(p.name, "C#" | "Java" | "PHP" | "Groovy" | "Shader");
    let left = match a.k {
        K::Word => !has_word(p.kw, a.text(s), false) && !has_word(p.ctrl, a.text(s), false) && !a.is(s, "operator"),
        K::Num => true,
        K::P => a.p(s, "]") || (a.p(s, ")") && !casts),
        _ => false,
    };
    let right = match b.k {
        K::Word | K::Num => true,
        K::P => b.p(s, "("),
        _ => false,
    };
    left && right
}
fn operand_end(s: &[u16], a: &Tok) -> bool {
    match a.k {
        K::Word => !a.is(s, "operator"),
        K::Num | K::Str => true,
        K::P => a.b - a.a == 1 && matches!(s[a.a as usize], 0x29 | 0x5D | 0x7D),
        _ => false,
    }
}

#[derive(PartialEq)]
enum Gap {
    Keep,
    None,
    One,
}

fn gap(p: &Profile, s: &[u16], v: &[Tok], i: usize) -> Gap {
    let (a, b) = (&v[i - 1], &v[i]);
    if comment(a) || comment(b) || a.k == K::Pre || b.k == K::Pre {
        return Gap::Keep;
    }
    let ch = |t: &Tok| if t.k == K::P && t.b - t.a == 1 { s[t.a as usize] as u8 } else { 0 };
    let (ca, cb) = (ch(a), ch(b));
    if p.lays(SP_INNER) && (matches!(ca, b'(' | b'[') || matches!(cb, b')' | b']')) {
        return Gap::None;
    }
    if p.lays(SP_COMMA) {
        if cb == b',' || (cb == b';' && ca != b';') {
            return Gap::None;
        }
        if (ca == b',' || ca == b';') && cb != b'}' && cb != b',' {
            return Gap::One;
        }
    }
    if p.lays(SP_KW) && cb == b'(' && a.k == K::Word && has_word(p.ctrl, a.text(s), false) {
        return Gap::One;
    }
    if p.lays(SP_BRACE) {
        if cb == b'{' && (ca == b')' || (a.k == K::Word && (has_word(p.kw, a.text(s), false) || has_word(p.ctrl, a.text(s), false)))) {
            return Gap::One;
        }
        if ca == b'}' && b.k == K::Word {
            return Gap::One;
        }
        // `class A{` at the end of a line opens a block. (Not where a name stuck to a brace is how a
        // value is written: `T{` in Go, Zig and C++, `.ForEach{` in PowerShell.)
        if cb == b'{'
            && !b.sp
            && matches!(a.k, K::Word | K::Num | K::Str)
            && v.get(i + 1).is_none_or(|n| n.nl > 0)
            && !p.has(PREPROC)
            && !matches!(p.name, "Go" | "Zig" | "PowerShell")
            && !a.text(s).starts_with(&[b'$' as u16])
        {
            return Gap::One;
        }
    }
    if p.lays(SP_OPS) && !p.lays(NO_PM) && p.spaced.len() > 4 && p.name != "Go" && (sum(p, s, v, i) || sum(p, s, v, i - 1)) {
        return Gap::One;
    }
    if p.lays(SP_OPS) && (binary(p, s, v, i) || binary(p, s, v, i - 1)) {
        return Gap::One;
    }
    Gap::Keep
}

/// Write a comment that runs over several lines so that it moves with its first line: `old` is the
/// blank the first line had before it.
fn put_comment(out: &mut Vec<u16>, text: &[u16], old: &[u16], unit: &[u16], n: i32) {
    let mut first = true;
    for line in text.split(|&x| x == LF) {
        let line = line.strip_suffix(&[CR]).unwrap_or(line);
        if !first {
            while matches!(out.last(), Some(&x) if x == SP || x == TAB) {
                out.pop();
            }
            out.extend_from_slice(&[CR, LF]);
            match line.strip_prefix(old) {
                Some(rest) if !rest.is_empty() => {
                    put_indent(out, unit, n);
                    out.extend_from_slice(rest);
                }
                Some(_) => {}
                None => out.extend_from_slice(line),
            }
        } else {
            out.extend_from_slice(line);
        }
        first = false;
    }
}

/// The blank before the token at `a` on its own line, if only blank is before it there.
fn lead(s: &[u16], a: usize) -> Option<&[u16]> {
    let mut k = a;
    while k > 0 && blank(s[k - 1]) {
        k -= 1;
    }
    (k == 0 || eol(s[k - 1])).then(|| &s[k..a])
}

/// Does the line that starts with token `i` go on from the line that ended with token `k`?
fn goes_on(p: &Profile, s: &[u16], v: &[Tok], k: usize, i: usize) -> bool {
    let (a, t) = (&v[k], &v[i]);
    let a_ch = if a.k == K::P && a.b - a.a == 1 { s[a.a as usize] as u8 } else { 0 };
    let fresh = matches!(a_ch, b',' | b';' | b'{' | b'(' | b'[' | b'}');
    let starts_op = (t.k == K::P
        && (one_of(s, t, STARTS) || (!p.lays(NO_PM) && (t.is(s, "+") || t.is(s, "-"))) || (!p.lays(NO_BAR) && t.is(s, "|")))
        && !(p.lays(NO_BAR) && t.is(s, "||")))
        || (t.k == K::Word && has_word("extends implements throws", t.text(s), false));
    // (`import a.*` ends with a star that is no operator, and so does `char *`)
    let ends_op = (a.k == K::P && one_of(s, a, ENDS)) || (a.k == K::P && a.is(s, "*") && k > 0 && v[k - 1].k != K::P && !p.has(PREPROC));
    (starts_op && !fresh) || ends_op
}

/// How many indent steps the blank `w` is, if it is made of whole steps.
fn steps(w: &[u16], unit: &[u16]) -> Option<i32> {
    (w.len().is_multiple_of(unit.len()) && w.chunks(unit.len()).all(|c| c == unit)).then_some((w.len() / unit.len()) as i32)
}

/// Write the tokens out. `step`: how many indent steps a line that goes on gets. `votes[n]` counts the
/// lines that go on which the text had `n` steps in.
fn write(p: &Profile, s: &[u16], v: &[Tok], pl: &Plan, unit: &[u16], step: i32, votes: &mut [u32; 3]) -> Vec<u16> {
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + s.len() / 8 + 16);
    let mut st: Vec<Frame> = Vec::new();
    let mut saved: Vec<Vec<Frame>> = Vec::new();
    let mut line_indent = 0i32;
    // the indent that a bracket opened on this line counts from: the line's own, or that of the line
    // where a bracket closed on this line was opened
    let mut line_base = 0i32;
    // the last token that is not a comment or a directive
    let mut sig: Option<usize> = None;
    // how deep in one-line bodies of if/for/while the line above was
    let mut ctrl = 0i32;
    let mut ctrl_close: Option<usize> = None;
    // after a line that is `where`: its lines, up to the `{` or `;`
    let mut wherein = false;
    let has_where = has_word(p.kw, &[0x77, 0x68, 0x65, 0x72, 0x65], false);
    // the steps the text had before the line its statement starts on, and the steps it gets
    let mut stmt_was: Option<(i32, i32, usize)> = None;
    // the end of the last token written: blank at the end of a line is dropped, but never a token's own
    let mut floor = 0usize;
    for i in 0..v.len() {
        let t = &v[i];
        let text = t.text(s);
        let newline = i == 0 || t.nl > 0 || pl.brk[i];
        if newline {
            let after_open = sig.is_some_and(|k| k + 1 == i && opener(s, &v[k]));
            if i > 0 {
                while out.len() > floor && matches!(out.last(), Some(&x) if x == SP || x == TAB) {
                    out.pop();
                }
                out.extend_from_slice(&[CR, LF]);
                if t.nl >= 2 && !after_open && !closer(s, t) {
                    out.extend_from_slice(&[CR, LF]);
                }
            }
            if t.k == K::Pre && !p.lays(PRE_INDENT) && !p.has(PHP) {
                // a directive stays in its own column
                if let Some(w) = lead(s, t.a as usize) {
                    out.extend_from_slice(w);
                }
                out.extend_from_slice(text);
                floor = out.len();
                continue_pre(p, s, t, &mut st, &mut saved);
                continue;
            }
            // a comment on its own line is indented like the code after it
            let mut lead_tok = i;
            if comment(t) {
                let mut j = i + 1;
                while j < v.len() && comment(&v[j]) && v[j].nl > 0 {
                    j += 1;
                }
                if j < v.len() && v[j].nl > 0 && v[j].k != K::Pre && !closer(s, &v[j]) {
                    // (a comment set deeper than the `case` after it belongs to the case before)
                    let deeper = v[j].k == K::Word
                        && (v[j].is(s, "case") || v[j].is(s, "default"))
                        && matches!((lead(s, t.a as usize), lead(s, v[j].a as usize)), (Some(a), Some(b)) if a.len() > b.len());
                    if !deeper {
                        lead_tok = j;
                    }
                }
            }
            let own = lead_tok == i && !comment(t);
            let lt = &v[lead_tok];
            let hang = st.last().is_some_and(|f| !f.brace && f.hang);
            let mut ind;
            let mut label = false;
            if closer(s, t) {
                ind = st.last().map_or(0, |f| f.base);
                ctrl = 0;
            } else {
                ind = st.last().map_or(0, |f| f.base + 1);
                if let Some(f) = st.last_mut() {
                    if f.sw && f.brace {
                        let flat = p.lays(CASE_FLAT);
                        if lt.k == K::Word && (lt.is(s, "case") || lt.is(s, "default")) {
                            if own {
                                f.cased = true;
                            }
                            label = true;
                            ind = f.base + if flat { 0 } else { 1 };
                        } else if f.cased {
                            ind = f.base + if flat { 1 } else { 2 };
                        }
                    }
                    if p.lays(ACCESS)
                        && f.brace
                        && lt.k == K::Word
                        && one_of(s, lt, &["public", "private", "protected", "signals", "slots", "Q_SIGNALS", "Q_SLOTS"])
                        && v.get(lead_tok + 1)
                            .is_some_and(|n| n.p(s, ":") || (n.k == K::Word && v.get(lead_tok + 2).is_some_and(|m| m.p(s, ":"))))
                    {
                        label = true;
                        ind = f.base;
                    }
                }
                if !comment(lt) && lt.k != K::Pre && !label {
                    let mut go_on = false;
                    let mut body = 0;
                    if let Some(k) = sig {
                        let a = &v[k];
                        let a_ch = if a.k == K::P && a.b - a.a == 1 { s[a.a as usize] as u8 } else { 0 };
                        go_on = goes_on(p, s, v, k, lead_tok);
                        // `{ a, b ->` opens a lambda: what follows is its body, not the rest of a line
                        if a.is(s, "->") && st.last().is_some_and(|f| f.brace && (f.at + 1..=k).all(|j| v[j].nl == 0 && !pl.brk[j])) {
                            go_on = false;
                        }
                        // the one-line body of if (...), else, do
                        let header =
                            (Some(k) == ctrl_close) || (a.k == K::Word && (a.is(s, "else") || a.is(s, "do")) && !p.ctrl.is_empty());
                        body = if header && !lt.p(s, "{") { ctrl + 1 } else { 0 };
                        if has_where {
                            let mut w = wherein;
                            if a.k == K::Word && a.is(s, "where") {
                                w = true;
                            } else if matches!(a_ch, b';' | b'{' | b'}') || lt.p(s, "{") {
                                w = false;
                            }
                            if own {
                                wherein = w;
                            }
                            go_on |= w && !lt.p(s, "{");
                        }
                    }
                    if own {
                        ctrl = body;
                        let was = lead(s, t.a as usize).and_then(|w| steps(w, unit));
                        if go_on && !hang {
                            // how many steps more than a line that does not go on did the text give it?
                            // (only against a line inside the same bracket: the two are then
                            // indented from the same place whatever the step is)
                            if let (Some((a, a_now, inside)), Some(b)) = (stmt_was, was) {
                                let more = (b - a) - (ind + body - a_now);
                                if (1..=2).contains(&more) && inside == st.last().map_or(usize::MAX, |f| f.at) {
                                    votes[more as usize] += 1;
                                }
                            }
                        } else if !go_on {
                            stmt_was = was.map(|w| (w, ind + body, st.last().map_or(usize::MAX, |f| f.at)));
                        }
                    }
                    if go_on && !hang {
                        ind += step;
                    }
                    ind += body;
                }
            }
            if label && own {
                stmt_was = lead(s, t.a as usize).and_then(|w| steps(w, unit)).map(|w| (w, ind, st.last().map_or(usize::MAX, |f| f.at)));
            }
            put_indent(&mut out, unit, ind);
            line_indent = ind;
            line_base = ind;
            // a comment over several lines moves as one
            if t.k == K::BlockC && text.contains(&LF) {
                match lead(s, t.a as usize) {
                    Some(old) => put_comment(&mut out, text, old, unit, ind),
                    None => out.extend_from_slice(text),
                }
            } else if t.k == K::LineC {
                let e = text.len() - text.iter().rev().take_while(|&&x| blank(x)).count();
                out.extend_from_slice(&text[..e]);
            } else {
                out.extend_from_slice(text);
            }
        } else {
            let before = &s[v[i - 1].b as usize..t.a as usize];
            // (the text of a here-document starts at the end of a line: nothing goes before it)
            match if text.first().is_some_and(|&c| c == CR || c == LF) { Gap::Keep } else { gap(p, s, v, i) } {
                Gap::None => {}
                Gap::One if before.is_empty() => out.push(SP),
                _ => out.extend_from_slice(before),
            }
            if t.k == K::LineC {
                let e = text.len() - text.iter().rev().take_while(|&&x| blank(x)).count();
                out.extend_from_slice(&text[..e]);
            } else {
                out.extend_from_slice(text);
            }
        }
        floor = out.len();
        if t.k == K::Pre {
            continue_pre(p, s, t, &mut st, &mut saved);
            continue;
        }
        if comment(t) {
            continue;
        }
        if opener(s, t) {
            let brace = s[t.a as usize] == 0x7B;
            let before = sig.map(|k| &v[k]);
            let is_ctrl = !brace && before.is_some_and(|a| a.k == K::Word && has_word(p.ctrl, a.text(s), false));
            // a switch: the word is on the line of its brace
            let mut sw = false;
            if brace && !p.lays(NO_CASE) {
                let mut k = i;
                while k > 0 {
                    k -= 1;
                    if v[k].k == K::Word && (v[k].is(s, "switch") || v[k].is(s, "select")) {
                        sw = true;
                        break;
                    }
                    if v[k].nl > 0 || pl.brk[k] || (v[k].k == K::P && matches!(s[v[k].a as usize], 0x7B | 0x7D)) {
                        break;
                    }
                }
            }
            let hang = v.get(i + 1).is_some_and(|n| n.nl == 0 && !pl.brk[i + 1]);
            st.push(Frame { base: line_base, brace, sw, cased: false, ctrl: is_ctrl, hang, at: i });
        } else if closer(s, t) {
            // (the plan has made sure there is one)
            if let Some(f) = st.pop() {
                ctrl_close = (f.ctrl && pl.pair[f.at] == i as u32).then_some(i);
                line_base = line_base.min(f.base);
            }
        }
        sig = Some(i);
    }
    let _ = line_indent;
    while out.len() > floor && matches!(out.last(), Some(&x) if x == SP || x == TAB) {
        out.pop();
    }
    if s.last().is_some_and(|&x| eol(x)) {
        out.extend_from_slice(&[CR, LF]);
    }
    out
}

// A directive has been written: `#if` remembers the open brackets, `#else` goes back to them.
fn continue_pre(p: &Profile, s: &[u16], t: &Tok, st: &mut Vec<Frame>, saved: &mut Vec<Vec<Frame>>) {
    if !p.has(PREPROC) {
        return;
    }
    let d = directive(s, t);
    let copy = |st: &Vec<Frame>| -> Vec<Frame> {
        st.iter().map(|f| Frame { base: f.base, brace: f.brace, sw: f.sw, cased: f.cased, ctrl: f.ctrl, hang: f.hang, at: f.at }).collect()
    };
    if dir_starts(d, "if") {
        saved.push(copy(st));
    } else if dir_starts(d, "el") {
        if let Some(keep) = saved.last() {
            *st = copy(keep);
        }
    } else if dir_is(d, "endif") {
        saved.pop();
    }
}

/// The lines of a comment, without the blank at either end of each.
fn same_comment(x: &[u16], y: &[u16]) -> bool {
    let lines = |t: &[u16]| -> Vec<(usize, usize)> {
        let mut v = Vec::new();
        let mut at = 0;
        for l in t.split(|&x| x == LF) {
            let l2 = l.strip_suffix(&[CR]).unwrap_or(l);
            let a = l2.iter().take_while(|&&x| blank(x)).count();
            let b = l2.len() - l2.iter().rev().take_while(|&&x| blank(x)).count();
            v.push((at + a.min(b), at + b));
            at += l.len() + 1;
        }
        v
    };
    let (lx, ly) = (lines(x), lines(y));
    lx.len() == ly.len() && lx.iter().zip(&ly).all(|(&(a, b), &(c, d))| x[a..b] == y[c..d])
}

/// Is `o` the same program as `s`? The same tokens, and line breaks where they must be.
pub(crate) fn same(p: &Profile, s: &[u16], v: &[Tok], o: &[u16]) -> Result<(), Fail> {
    let off = (0, "the result did not read back the same, so nothing was changed");
    let w = tokens(p, o).map_err(|_| off)?;
    if w.len() != v.len() {
        return Err(off);
    }
    let semi = p.lays(SEMI);
    for (n, (x, y)) in v.iter().zip(&w).enumerate() {
        let (tx, ty) = (x.text(s), y.text(o));
        let text = match x.k {
            K::LineC | K::BlockC => same_comment(tx, ty),
            K::Pre => {
                let end = |t: &[u16]| t.len() - t.iter().rev().take_while(|&&c| blank(c)).count();
                tx[..end(tx)] == ty[..end(ty)]
            }
            _ => tx == ty,
        };
        // (blank lines before the first token are dropped)
        let lines = n == 0 || if semi { x.nl == 0 || y.nl > 0 } else { (x.nl > 0) == (y.nl > 0) };
        if x.k != y.k || !text || !lines {
            return Err((x.a as usize, off.1));
        }
    }
    Ok(())
}

/// Format `s`. The result is `s` laid out again, or why it was left alone.
pub fn run(p: &Profile, s: &[u16]) -> Result<Vec<u16>, Fail> {
    let v = tokens(p, s)?;
    if p.has(PHP) {
        // only a file that is PHP from its first line to its last
        let first = v.first().ok_or((0, "nothing to format"))?;
        if first.k != K::Pre || !starts(s, first.a as usize, "<?") {
            return Err((0, "this page is HTML with PHP inside: only a file of PHP alone can be formatted"));
        }
        for t in &v[1..] {
            if t.k == K::Pre && (starts(s, t.a as usize, "<?") || t.text(s)[2..].iter().any(|&x| !blank(x) && !eol(x))) {
                return Err((t.a as usize, "this page is HTML with PHP inside: only a file of PHP alone can be formatted"));
            }
        }
    }
    // ".m" is also MATLAB and MUMPS, ".r" also Rebol and Rez: those are left alone
    if p.name == "Objective-C" {
        let objc = v.iter().enumerate().any(|(i, t)| {
            (t.k == K::Pre && (starts(s, t.a as usize, "#import") || starts(s, t.a as usize, "#include")))
                || (t.p(s, "@")
                    && v.get(i + 1).is_some_and(|n| one_of(s, n, &["interface", "implementation", "end", "protocol", "import"])))
        });
        if !objc {
            return Err((0, "this does not look like Objective-C, so nothing was changed"));
        }
    }
    if p.name == "R" && v.iter().take(40).any(|t| t.k == K::Word && (t.is(s, "REBOL") || t.is(s, "Rebol") || t.is(s, "resource"))) {
        return Err((0, "this does not look like R, so nothing was changed"));
    }
    let pl = plan(p, s, &v)?;
    let unit = unit(p, s, &v);
    let mut votes = [0u32; 3];
    let mut o = write(p, s, &v, &pl, &unit, 1, &mut votes);
    if votes[2] > votes[1] {
        // this text gives a line that goes on two steps: so do we
        o = write(p, s, &v, &pl, &unit, 2, &mut [0; 3]);
    }
    same(p, s, &v, &o)?;
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{prof, u};

    fn f(lang: &str, t: &str) -> String {
        let s = u(&t.replace('\n', "\r\n"));
        match run(prof(lang), &s) {
            Ok(o) => {
                // formatting what is formatted changes nothing
                let again = run(prof(lang), &o).expect("again");
                assert_eq!(String::from_utf16_lossy(&again), String::from_utf16_lossy(&o), "not stable");
                String::from_utf16_lossy(&o).replace("\r\n", "\n")
            }
            Err((pos, msg)) => format!("ERR {pos} {msg}"),
        }
    }

    #[test]
    fn spaces_what_reads_one_way() {
        assert_eq!(
            f(
                "Java",
                "class A{
int f(int a){
return a+1;
}
}
"
            ),
            "class A {
    int f(int a) {
        return a + 1;
    }
}
"
        );
        // a cast, a sign after a keyword, a value written with a brace: as they are
        assert_eq!(
            f(
                "C",
                "int f(){
return (int)-1;
}
"
            ),
            "int f() {
    return (int)-1;
}
"
        );
        assert_eq!(
            f(
                "Rust",
                "fn f() -> i32 {
return -1;
}
"
            ),
            "fn f() -> i32 {
    return -1;
}
"
        );
        assert_eq!(
            f(
                "Go",
                "func f() {
x := T{
a+b,
}
}
"
            ),
            "func f() {
	x := T{
		a+b,
	}
}
"
        );
    }

    #[test]
    fn indents_by_brackets() {
        assert_eq!(
            f("Kotlin", "class A {\nfun f(x: Int): Int {\nreturn foo(\nx,\ny\n)\n}\n}\n"),
            "class A {\n    fun f(x: Int): Int {\n        return foo(\n            x,\n            y\n        )\n    }\n}\n"
        );
        assert_eq!(f("Go", "func f() {\nif a {\nb()\n}\n}\n"), "func f() {\n\tif a {\n\t\tb()\n\t}\n}\n");
    }

    #[test]
    fn a_line_that_goes_on_gets_a_step() {
        assert_eq!(
            f("Java", "class A {\nint x =\n1 +\n2;\nString s = a\n.b()\n.c();\n}\n"),
            "class A {\n    int x =\n        1 +\n        2;\n    String s = a\n        .b()\n        .c();\n}\n"
        );
        assert_eq!(
            f("C", "void f() {\nif (a)\nb();\nelse\nc();\nd();\n}\n"),
            "void f() {\n    if (a)\n        b();\n    else\n        c();\n    d();\n}\n"
        );
    }

    #[test]
    fn spacing_only_where_it_cannot_matter() {
        assert_eq!(
            f("Java", "int f(int a,int b){\nif(a==b){ return a ; }\nx=a - -b;\n}\n"),
            "int f(int a, int b) {\n    if (a == b) {\n        return a;\n    }\n    x = a - -b;\n}\n"
        );
        assert_eq!(
            f("C++", "auto f = [=](int a){ return a; };\nbool operator==(const A& a);\nx=-1;\n"),
            "auto f = [=](int a) {\n    return a;\n};\nbool operator==(const A& a);\nx=-1;\n"
        );
        assert_eq!(f("Kotlin", "val a=b?:c\nfoo( 1,2 )\n"), "val a = b ?: c\nfoo(1, 2)\n");
    }

    #[test]
    fn lines_are_split_only_where_a_break_means_nothing() {
        assert_eq!(
            f("C", "int main(){int a=1;if(a){a=2;}return a;}"),
            "int main() {\n    int a = 1;\n    if (a) {\n        a = 2;\n    }\n    return a;\n}"
        );
        // a struct literal has no statement in it
        assert_eq!(f("Rust", "let p = Point { x: 1, y: 2 };\nlet a = [0; 4];\n"), "let p = Point { x: 1, y: 2 };\nlet a = [0; 4];\n");
        // in Go a line break ends a statement
        assert_eq!(f("Go", "func f() { a(); b() }\n"), "func f() { a(); b() }\n");
    }

    #[test]
    fn switch_and_access() {
        assert_eq!(
            f("Java", "switch (a) {\ncase 1:\nb();\nbreak;\ndefault:\nc();\n}\n"),
            "switch (a) {\n    case 1:\n        b();\n        break;\n    default:\n        c();\n}\n"
        );
        assert_eq!(f("Go", "switch a {\ncase 1:\nb()\n}\n"), "switch a {\ncase 1:\n\tb()\n}\n");
        assert_eq!(f("C++", "class A {\npublic:\nint a;\n};\n"), "class A {\npublic:\n    int a;\n};\n");
    }

    #[test]
    fn strings_comments_and_directives_stay() {
        assert_eq!(
            f("C", "void f() {\n#ifdef A\nif (a) {\n#else\nif (b) {\n#endif\nc( \"a,b\" );\n}\n}\n"),
            "void f() {\n#ifdef A\n    if (a) {\n#else\n    if (b) {\n#endif\n        c(\"a,b\");\n    }\n}\n"
        );
        assert_eq!(
            f("Kotlin", "fun f() {\nval s = \"\"\"\n  a,b\n\"\"\"\n/* one\n   two */\n}\n"),
            "fun f() {\n    val s = \"\"\"\n  a,b\n\"\"\"\n    /* one\n       two */\n}\n"
        );
    }

    #[test]
    fn brackets_that_do_not_match_change_nothing() {
        assert!(f("Java", "class A { void f() { }").starts_with("ERR 8 a bracket that is never closed"));
        assert!(f("Java", "a(b];").starts_with("ERR 3 "));
    }
}
