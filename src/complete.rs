//! The completion list: type `testing.` and the members of whatever `testing` is are offered, and
//! Ctrl+Space offers the names in the file.
//!
//! What a name is gets worked out from the text each time, nothing is indexed or remembered: the
//! declaration is looked for backwards from the caret (`String testing`, `testing: String`,
//! `testing = "..."`, `testing := f()`), its type is looked up in the tables of src/members.rs or,
//! failing that, among the classes of the file itself, and a chain (`a.trim().split(",")`) is
//! followed through what each member gives back. When the type can't be told, the names that follow
//! a dot elsewhere in the file are offered instead.
//!
//! Memory: nothing while the list is closed. Opening it takes one block (the list and its little
//! window), which is freed the moment it closes. All the working out happens in place on the text
//! and on the stack.

use super::*;
use crate::members::{self, ARROW, COLON, CTOR, Cfg, GO, LINES, PREFIX, SCOPE};
use crate::syntax::Lang;
mod packages;
mod project;

/// The most names a list holds, and the room for their text.
const ITEMS: usize = 320;
const CHARS: usize = 14000;
/// Rows shown at once.
const ROWS: usize = 9;
/// How far from the caret a declaration or a name is looked for.
const SCAN: usize = 400_000;
/// How much of a class body is read.
const BODY: usize = 200_000;
/// How much of a file is searched for a class or a function.
const FILE: usize = 4_000_000;

/// Takes brackets when it is put in.
const CALL: u8 = 1;
/// Takes something between them.
const ARGS: u8 = 2;
/// Reached through the type itself, not through a value.
const STATIC: u8 = 4;

#[derive(Clone, Copy)]
struct Item {
    off: u16,
    name: u8,
    sig: u8,
    ret: u8,
    flags: u8,
    rank: u8,
}

struct List {
    n: usize,
    used: usize,
    /// What has been typed of the name so far: only what matches it is kept.
    prefix: [u16; 48],
    plen: usize,
    items: [Item; ITEMS],
    buf: [u16; CHARS],
}

pub struct Pop {
    hwnd: HWND,
    edit: HWND,
    /// Where the name being completed starts.
    anchor: usize,
    members: bool,
    packages: bool,
    /// Where classes of other files were found for this list (src/complete/project.rs).
    memo: project::Memo,
    // Automatically opened suggestions must not swallow a normal newline.
    automatic: bool,
    sel: usize,
    top: usize,
    row_h: i32,
    list: List,
}

// ------------------------------------------------------------------ text

fn at(s: &[u16], i: usize) -> u16 {
    s.get(i).copied().unwrap_or(0)
}

fn wd(c: u16) -> bool {
    c == 0x5F || c == 0x24 || (c < 128 && (c as u8).is_ascii_alphanumeric()) || c >= 128
}

fn alpha(c: u16) -> bool {
    c == 0x5F || c == 0x24 || (c < 128 && (c as u8).is_ascii_alphabetic()) || c >= 128
}

fn upper(c: u16) -> bool {
    (0x41..=0x5A).contains(&c)
}

fn blank(c: u16) -> bool {
    c == 0x20 || c == 9
}

fn space(c: u16) -> bool {
    c == 0x20 || c == 9 || c == 13 || c == 10
}

fn eq(a: &[u16], b: &str) -> bool {
    a.len() == b.len() && a.iter().zip(b.bytes()).all(|(&x, y)| x == y as u16)
}

fn one_of(a: &[u16], set: &[&str]) -> bool {
    set.iter().any(|w| eq(a, w))
}

fn word_back(s: &[u16], e: usize) -> usize {
    let mut i = e.min(s.len());
    while i > 0 && wd(s[i - 1]) {
        i -= 1;
    }
    i
}

fn word_fwd(s: &[u16], st: usize) -> usize {
    let mut i = st;
    while i < s.len() && wd(s[i]) {
        i += 1;
    }
    i
}

fn sp_back(s: &[u16], e: usize) -> usize {
    let mut i = e.min(s.len());
    while i > 0 && blank(s[i - 1]) {
        i -= 1;
    }
    i
}

fn ws_back(s: &[u16], e: usize) -> usize {
    let mut i = e.min(s.len());
    while i > 0 && space(s[i - 1]) {
        i -= 1;
    }
    i
}

fn sp_fwd(s: &[u16], st: usize) -> usize {
    let mut i = st;
    while i < s.len() && blank(s[i]) {
        i += 1;
    }
    i
}

fn ws_fwd(s: &[u16], st: usize) -> usize {
    let mut i = st;
    while i < s.len() && space(s[i]) {
        i += 1;
    }
    i
}

fn line_start(s: &[u16], i: usize) -> usize {
    let mut k = i.min(s.len());
    while k > 0 && s[k - 1] != 10 {
        k -= 1;
    }
    k
}

fn line_end(s: &[u16], i: usize) -> usize {
    let mut k = i.min(s.len());
    while k < s.len() && s[k] != 13 && s[k] != 10 {
        k += 1;
    }
    k
}

/// The opener of the bracket that closes at `i`.
fn match_back(s: &[u16], i: usize) -> Option<usize> {
    let close = at(s, i);
    let open = match close {
        0x29 => 0x28,
        0x5D => 0x5B,
        0x3E => 0x3C,
        0x7D => 0x7B,
        _ => return None,
    };
    let (mut depth, mut k) = (0usize, i);
    let lo = i.saturating_sub(4000);
    loop {
        let c = s[k];
        if c == close {
            depth += 1;
        } else if c == open {
            depth -= 1;
            if depth == 0 {
                return Some(k);
            }
        } else if close == 0x3E && matches!(c, 0x3B | 0x7B | 0x7D | 0x28 | 0x29 | 0x3D) {
            return None; // not a type's angle brackets after all
        }
        if k == lo {
            return None;
        }
        k -= 1;
    }
}

/// The closer of the bracket that opens at `i`.
fn match_fwd(s: &[u16], i: usize) -> Option<usize> {
    let open = at(s, i);
    let close = match open {
        0x28 => 0x29,
        0x5B => 0x5D,
        0x3C => 0x3E,
        0x7B => 0x7D,
        _ => return None,
    };
    let mut depth = 0usize;
    let hi = (i + 4000).min(s.len());
    for (k, &c) in s.iter().enumerate().take(hi).skip(i) {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(k);
            }
        } else if open == 0x3C && matches!(c, 0x3B | 0x7B | 0x7D | 0x29) {
            return None;
        }
    }
    None
}

/// The last whole-word `name` that starts in [lo, before).
fn rfind_word(s: &[u16], lo: usize, before: usize, name: &[u16]) -> Option<usize> {
    let n = name.len();
    if n == 0 || before < n {
        return None;
    }
    let mut q = (before - 1).min(s.len().saturating_sub(n));
    loop {
        if q < lo {
            return None;
        }
        if s[q] == name[0] && s[q..q + n] == *name && !(q > 0 && wd(s[q - 1])) && !wd(at(s, q + n)) {
            return Some(q);
        }
        if q == 0 {
            return None;
        }
        q -= 1;
    }
}

/// The first whole-word `name` that starts in [from, hi).
fn find_word(s: &[u16], from: usize, hi: usize, name: &[u16]) -> Option<usize> {
    let n = name.len();
    if n == 0 || s.len() < n {
        return None;
    }
    let hi = hi.min(s.len() - n + 1);
    let mut q = from;
    while q < hi {
        if s[q] == name[0] && s[q..q + n] == *name && !(q > 0 && wd(s[q - 1])) && !wd(at(s, q + n)) {
            return Some(q);
        }
        q += 1;
    }
    None
}

// ------------------------------------------------------------------ types

/// The name of a type, short enough for the stack.
#[derive(Clone, Copy)]
struct Ty {
    b: [u16; 40],
    n: usize,
    /// The type itself is what stands before the dot (`Math.`), not a value of it.
    stat: bool,
}

impl Ty {
    fn of(s: &[u16]) -> Option<Ty> {
        if s.is_empty() || s.len() > 40 {
            return None;
        }
        let mut t = Ty { b: [0; 40], n: s.len(), stat: false };
        t.b[..s.len()].copy_from_slice(s);
        Some(t)
    }
    fn lit(s: &str) -> Option<Ty> {
        if s.is_empty() || s.len() > 40 {
            return None;
        }
        let mut t = Ty { b: [0; 40], n: s.len(), stat: false };
        for (k, c) in s.bytes().enumerate() {
            t.b[k] = c as u16;
        }
        Some(t)
    }
    fn s(&self) -> &[u16] {
        &self.b[..self.n]
    }
    fn fixed(mut self, stat: bool) -> Ty {
        self.stat = stat;
        self
    }
}

struct Cx<'a, 'm> {
    s: &'a [u16],
    cfg: Cfg,
    /// The other files of the project, when they may be read.
    proj: Option<&'a project::Proj<'m>>,
    /// How far up a line of parents the search has gone.
    up: core::cell::Cell<u8>,
}

impl<'a, 'm> Cx<'a, 'm> {
    fn new(s: &'a [u16], cfg: Cfg, proj: Option<&'a project::Proj<'m>>) -> Self {
        Cx { s, cfg, proj, up: core::cell::Cell::new(0) }
    }
}

struct Entry {
    name: &'static str,
    /// `(params)`, or nothing for a field.
    sig: &'static str,
    ret: &'static str,
    stat: bool,
}

fn entry(e: &'static str) -> Entry {
    let (stat, e) = match e.strip_prefix('*') {
        Some(r) => (true, r),
        None => (false, e),
    };
    let end = e.find(['(', ' ']).unwrap_or(e.len());
    let name = &e[..end];
    if e[end..].starts_with('(') {
        let close = e.rfind(')').unwrap_or(e.len() - 1);
        Entry { name, sig: &e[end..=close], ret: e[close + 1..].trim(), stat }
    } else {
        Entry { name, sig: "", ret: e[end..].trim(), stat }
    }
}

fn table(cfg: &Cfg, name: &[u16]) -> Option<&'static str> {
    cfg.tables.iter().find(|t| !t.0.is_empty() && t.0.split('|').any(|x| eq(name, x))).map(|t| t.1)
}

/// What a function that needs no receiver gives back.
fn global(cfg: &Cfg, name: &[u16]) -> Option<Ty> {
    let t = cfg.tables.iter().find(|t| t.0.is_empty())?.1;
    t.split('|').map(entry).find(|e| eq(name, e.name)).and_then(|e| Ty::lit(e.ret))
}

const CLASS_WORDS: &[&str] =
    &["class", "struct", "interface", "enum", "trait", "impl", "record", "object", "union", "extension", "protocol", "contract"];

/// The class a line declares, as a range of `s`: `public final class Dog extends Animal {`.
fn class_in_line(cx: &Cx, ls: usize, le: usize) -> Option<(usize, usize)> {
    let s = cx.s;
    let mut i = sp_fwd(s, ls);
    while i < le {
        if !alpha(s[i]) {
            return None; // only words may come before it
        }
        let e = word_fwd(s, i);
        let w = &s[i..e];
        let kw = one_of(w, CLASS_WORDS) || (cx.cfg.has(GO) && eq(w, "type"));
        if kw && e < le && blank(s[e]) {
            let mut a = sp_fwd(s, e);
            if eq(w, "impl") {
                if at(s, a) == 0x3C {
                    a = sp_fwd(s, match_fwd(s, a)? + 1);
                }
                // `impl Display for Dog`
                let mut k = a;
                while k + 5 < le {
                    if blank(s[k]) && eq(&s[k + 1..k + 4], "for") && blank(s[k + 4]) {
                        a = sp_fwd(s, k + 4);
                        break;
                    }
                    k += 1;
                }
            }
            let b = word_fwd(s, a);
            if b > a && b <= le && alpha(s[a]) && !(eq(w, "enum") && one_of(&s[a..b], &["class", "struct"])) {
                return Some((a, b));
            }
            i = a;
            continue;
        }
        i = sp_fwd(s, e);
        if i == e {
            return None;
        }
    }
    None
}

const NOT_METHODS: &[&str] = &[
    "if",
    "for",
    "while",
    "switch",
    "catch",
    "return",
    "sizeof",
    "constructor",
    "init",
    "super",
    "this",
    "when",
    "match",
    "throw",
    "else",
    "do",
    "try",
    "foreach",
    "using",
    "lock",
    "synchronized",
    "assert",
    "typeof",
    "delete",
    "await",
    "fn",
    "fun",
    "func",
    "def",
    "function",
    "operator",
];
const MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "internal",
    "static",
    "final",
    "abstract",
    "virtual",
    "override",
    "async",
    "inline",
    "const",
    "explicit",
    "friend",
    "void",
    "readonly",
    "sealed",
    "extern",
    "unsafe",
    "partial",
    "synchronized",
    "native",
    "default",
    "export",
    "open",
    "suspend",
    "var",
    "val",
    "let",
    "new",
    "return",
    "volatile",
    "transient",
    "mutable",
    "constexpr",
    "pub",
    "mut",
    "lateinit",
    "declare",
    "get",
    "set",
    "func",
    "fn",
    "fun",
    "def",
    "function",
];
const NOT_FIELDS: &[&str] = &[
    "return",
    "import",
    "package",
    "using",
    "namespace",
    "typedef",
    "friend",
    "case",
    "default",
    "break",
    "continue",
    "throw",
    "goto",
    "else",
    "use",
    "mod",
    "extern",
    "include",
    "export",
    "from",
    "yield",
    "await",
    "delete",
    "type",
    "enum",
    "class",
    "struct",
    "interface",
    "if",
    "for",
    "while",
];

/// The type that ends at `p` (the type of `String name`, read backwards from the name).
fn type_back(s: &[u16], p: usize) -> Option<(usize, usize, bool)> {
    if p == 0 {
        return None;
    }
    let c = s[p - 1];
    if c == 0x5D {
        if p >= 2 && s[p - 2] == 0x5B {
            let (a, b, _) = type_back(s, p - 2)?;
            return Some((a, b, true));
        }
        return None;
    }
    if c == 0x3E {
        let o = match_back(s, p - 1)?;
        let a = word_back(s, o);
        return (a < o).then_some((a, o, false));
    }
    if c == 0x2A || c == 0x26 {
        let mut b = p;
        while b > 0 && matches!(s[b - 1], 0x2A | 0x26 | 0x20) {
            b -= 1;
        }
        let a = word_back(s, b);
        return (a < b).then_some((a, b, false));
    }
    let a = word_back(s, p);
    (a < p && alpha(s[a])).then_some((a, p, false))
}

/// The type that starts at `i` (the type of `name: String`).
fn type_fwd(cx: &Cx, mut i: usize) -> Option<Ty> {
    let s = cx.s;
    loop {
        i = sp_fwd(s, i);
        let c = at(s, i);
        if matches!(c, 0x26 | 0x2A | 0x3F) {
            i += 1;
        } else if c == 0x27 {
            i = word_fwd(s, i + 1); // a lifetime
        } else if alpha(c) {
            let e = word_fwd(s, i);
            if one_of(&s[i..e], &["mut", "const", "dyn", "impl", "inout", "readonly", "final"]) && blank(at(s, e)) {
                i = e;
            } else {
                break;
            }
        } else {
            break;
        }
    }
    if at(s, i) == 0x5B {
        return Ty::lit(cx.cfg.lit[1]); // `[]T`, `[T]`
    }
    let (mut st, mut e) = (i, word_fwd(s, i));
    if e == st || !alpha(s[st]) {
        return None;
    }
    // `std::collections::HashMap`, `time.Time`: the last part names it
    loop {
        let skip = if at(s, e) == 0x2E && alpha(at(s, e + 1)) {
            1
        } else if at(s, e) == 0x3A && at(s, e + 1) == 0x3A && alpha(at(s, e + 2)) {
            2
        } else {
            break;
        };
        st = e + skip;
        e = word_fwd(s, st);
    }
    if at(s, e) == 0x5B && at(s, e + 1) == 0x5D {
        return Ty::lit(cx.cfg.lit[1]); // `string[]`
    }
    Ty::of(&s[st..e])
}

/// What a function gives back, read after the bracket that closes its parameters.
fn ret_after(cx: &Cx, close: usize) -> Option<Ty> {
    let s = cx.s;
    let i = sp_fwd(s, close + 1);
    let c = at(s, i);
    if c == 0x3A && at(s, i + 1) != 0x3A {
        type_fwd(cx, i + 1)
    } else if c == 0x2D && at(s, i + 1) == 0x3E {
        type_fwd(cx, i + 2)
    } else if cx.cfg.has(GO) && (alpha(c) || c == 0x2A || c == 0x5B) {
        type_fwd(cx, i)
    } else {
        None
    }
}

/// What a method of a `Type name(...)` language gives back, read before its name.
fn ret_before(s: &[u16], name: usize) -> Option<Ty> {
    let p = sp_back(s, name);
    if p == name {
        return None;
    }
    let (a, b, arr) = type_back(s, p)?;
    if one_of(&s[a..b], MODIFIERS) {
        return None;
    }
    if arr { Ty::lit("[]") } else { Ty::of(&s[a..b]) }
}

type Visit<'f> = &'f mut dyn FnMut(&[u16], &[u16], &[u16], bool);

/// The members of the class `class` as the file itself declares them. False when it declares no
/// such class.
fn user_members(cx: &Cx, class: &[u16], f: Visit) -> bool {
    if local_members(cx, class, f) {
        return true;
    }
    // not in this file: the file of the project that declares it (a type's name starts with a capital)
    let Some(p) = cx.proj else { return false };
    if class.len() < 2 || !upper(class[0]) {
        return false;
    }
    let declares = |t: &[u16]| local_members(&Cx::new(t, cx.cfg, None), class, &mut |_, _, _, _| {});
    match p.find(class, &declares) {
        Some(t) => {
            let there = Cx::new(t, cx.cfg, cx.proj);
            there.up.set(cx.up.get());
            local_members(&there, class, f)
        }
        None => false,
    }
}

/// The class a class is made from: `class Dog extends Animal`, `class Dog : Animal`,
/// `class Dog(Animal):`, `class Dog < Animal`. `from` is where the name of the class ends.
fn parent_of(cx: &Cx, from: usize) -> Option<(usize, usize)> {
    let s = cx.s;
    let lines = cx.cfg.has(LINES);
    let stop = if lines { line_end(s, from) } else { (from + 300).min(s.len()) };
    let mut i = from;
    if at(s, i) == 0x3C && !lines {
        i = match_fwd(s, i)? + 1; // `class Box<T>`
    }
    let name = |a: usize| {
        let mut a = sp_fwd(s, a);
        loop {
            let e = word_fwd(s, a);
            if e == a || !alpha(s[a]) {
                return None;
            }
            if one_of(&s[a..e], &["public", "private", "protected", "virtual"]) {
                a = sp_fwd(s, e);
            } else if (at(s, e) == 0x2E && alpha(at(s, e + 1))) || (at(s, e) == 0x3A && at(s, e + 1) == 0x3A) {
                a = if s[e] == 0x2E { e + 1 } else { e + 2 }; // `pkg.Animal`, `ns::Animal`
            } else {
                return Some((a, e));
            }
        }
    };
    if lines {
        i = sp_fwd(s, i);
        return if matches!(at(s, i), 0x28 | 0x3C) { name(i + 1) } else { None };
    }
    while i < stop {
        let c = s[i];
        if c == 0x7B || c == 0x3B {
            return None;
        }
        if c == 0x28 {
            i = match_fwd(s, i)?; // `(val name: String)`
        } else if c == 0x3A && at(s, i + 1) != 0x3A && !cx.cfg.has(GO) {
            return name(i + 1);
        } else if alpha(c) {
            let e = word_fwd(s, i);
            if eq(&s[i..e], "extends") {
                return name(e);
            }
            i = e;
            continue;
        }
        i += 1;
    }
    None
}

/// The members of `class` as the text of `cx` declares them, and after them those of the classes
/// it is made from.
fn local_members(cx: &Cx, class: &[u16], f: Visit) -> bool {
    let s = cx.s;
    if class.is_empty() || !alpha(class[0]) {
        return false;
    }
    let hi = s.len().min(FILE);
    let (mut from, mut found) = (0, false);
    let mut parent: Option<(usize, usize)> = None;
    while let Some(q) = find_word(s, from, hi, class) {
        from = q + class.len();
        let (ls, le) = (line_start(s, q), line_end(s, q));
        if class_in_line(cx, ls, le) != Some((q, q + class.len())) {
            continue;
        }
        found = true;
        if parent.is_none() {
            parent = parent_of(cx, from);
        }
        if cx.cfg.has(LINES) {
            lines_body(cx, ls, le, f);
            continue;
        }
        // up to the body, past `(val x: Int)` and `extends Animal`
        let mut i = from;
        let stop = (i + 600).min(s.len());
        while i < stop && s[i] != 0x7B && s[i] != 0x3B {
            if s[i] == 0x28 {
                let Some(close) = match_fwd(s, i) else { break };
                header(cx, i + 1, close, f);
                i = close;
            }
            i += 1;
        }
        if i < stop && s[i] == 0x7B {
            body(cx, i, class, f);
        }
    }
    if cx.cfg.has(GO) && found {
        go_methods(cx, class, f);
    }
    // what it inherits, its own members first (so what it overrides is its own)
    if let Some((a, b)) = parent
        && cx.up.get() < 4
        && s[a..b] != *class
    {
        cx.up.set(cx.up.get() + 1);
        user_members(cx, &s[a..b], f);
        cx.up.set(cx.up.get() - 1);
    }
    found
}

/// `class Point(val x: Int, val y: Int)` and `record Point(int x, int y)`: what the brackets declare.
fn header(cx: &Cx, a: usize, b: usize, f: Visit) {
    let s = cx.s;
    let (mut st, mut depth) = (a, 0i32);
    for i in a..=b {
        let c = if i == b { 0x2C } else { s[i] };
        match c {
            0x28 | 0x3C | 0x5B => depth += 1,
            0x29 | 0x3E | 0x5D => depth -= 1,
            0x2C if depth <= 0 => {
                let piece = &s[st..i];
                let named = cx.cfg.has(PREFIX) || piece.windows(4).any(|w| eq(&w[..3], "val") || eq(&w[..3], "var") && blank(w[3]));
                if named {
                    let end = piece.iter().position(|&c| c == 0x3D).map_or(i, |p| st + p);
                    field(cx, st, end, f);
                }
                st = i + 1;
            }
            _ => {}
        }
    }
}

/// A class body in braces: what it declares at its own level.
fn body(cx: &Cx, open: usize, class: &[u16], f: Visit) {
    let s = cx.s;
    let end = s.len().min(open + BODY);
    let (mut i, mut depth, mut stmt, mut done) = (open + 1, 1usize, open + 1, false);
    while i < end {
        let c = s[i];
        // comments and strings say nothing
        if c == 0x2F && at(s, i + 1) == 0x2F {
            i = line_end(s, i);
            continue;
        }
        if c == 0x2F && at(s, i + 1) == 0x2A {
            i += 2;
            while i < end && !(s[i] == 0x2A && at(s, i + 1) == 0x2F) {
                i += 1;
            }
            i += 2;
            if depth == 1 && !done {
                stmt = i;
            }
            continue;
        }
        if c == 0x22 || c == 0x60 || (c == 0x27 && (at(s, i + 2) == 0x27 || at(s, i + 3) == 0x27)) {
            let le = if c == 0x60 { end } else { line_end(s, i) };
            i += 1;
            while i < le && s[i] != c {
                i += if s[i] == 0x5C { 2 } else { 1 };
            }
            i += 1;
            continue;
        }
        if depth > 1 {
            match c {
                0x7B => depth += 1,
                0x7D => {
                    depth -= 1;
                    if depth == 1 {
                        stmt = i + 1;
                        done = false;
                    }
                }
                _ => {}
            }
            i += 1;
            continue;
        }
        match c {
            0x28 => {
                let Some(close) = match_fwd(s, i) else { return };
                if !done {
                    let e = sp_back(s, i);
                    let a = word_back(s, e);
                    if a > 0 && s[a - 1] == 0x40 {
                        // `@Annotation(...)`: the declaration is still to come
                        stmt = close + 1;
                    } else {
                        if a < e && alpha(s[a]) && !one_of(&s[a..e], NOT_METHODS) && s[a..e] != *class {
                            method(cx, stmt, a, e, i, close, f);
                        }
                        done = true;
                    }
                }
                i = close;
            }
            0x3D if !done && at(s, i + 1) != 0x3D && at(s, i + 1) != 0x3E => {
                field(cx, stmt, i, f);
                done = true;
            }
            0x3B | 0x0A | 0x2C => {
                if !done {
                    field(cx, stmt, i, f);
                }
                if c != 0x2C || !done {
                    stmt = i + 1;
                    done = false;
                }
            }
            0x7B => {
                if !done {
                    field(cx, stmt, i, f); // `public int Count { get; set; }`
                }
                done = true;
                depth += 1;
            }
            0x7D => return,
            _ => {}
        }
        i += 1;
    }
}

fn has_word(t: &[u16], w: &str) -> bool {
    let n = w.len();
    (0..t.len().saturating_sub(n - 1)).any(|i| eq(&t[i..i + n], w) && !(i > 0 && wd(t[i - 1])) && !wd(at(t, i + n)))
}

/// A method: its name is s[a..e], its parameters are in s[open..=close].
fn method(cx: &Cx, stmt: usize, a: usize, e: usize, open: usize, close: usize, f: Visit) {
    let s = cx.s;
    let ret = if cx.cfg.has(PREFIX) { ret_before(s, a) } else { ret_after(cx, close) };
    let head = &s[stmt.min(a)..a];
    let params = &s[open + 1..close];
    let stat = has_word(head, "static") || (cx.cfg.has(SCOPE) && cx.cfg.has(COLON) && !has_word(params, "self"));
    f(&s[a..e], &s[open..=close], ret.as_ref().map_or(&[], |t| t.s()), stat);
}

/// A field declared in s[stmt..end].
fn field(cx: &Cx, stmt: usize, end: usize, f: Visit) {
    let s = cx.s;
    let st = ws_fwd(s, stmt);
    let end = ws_back(s, end);
    if st >= end || !alpha(s[st]) {
        return;
    }
    let t = &s[st..end];
    let first = &s[st..word_fwd(s, st)];
    if one_of(first, NOT_FIELDS) || t.contains(&0x28) {
        return;
    }
    let stat = has_word(t, "static");
    if cx.cfg.has(GO) {
        // `Name string`
        let e = word_fwd(s, st);
        let a = sp_fwd(s, e);
        if a > e && a < end {
            let ty = type_fwd(cx, a);
            f(first, &[], ty.as_ref().map_or(&[], |t| t.s()), false);
        }
        return;
    }
    if !cx.cfg.has(PREFIX) {
        // `name: Type`
        if let Some(p) = t.iter().position(|&c| c == 0x3A) {
            let e = sp_back(s, st + p);
            let a = word_back(s, e);
            if a < e && a >= st && alpha(s[a]) && at(s, st + p + 1) != 0x3A {
                let ty = type_fwd(cx, st + p + 1);
                f(&s[a..e], &[], ty.as_ref().map_or(&[], |t| t.s()), stat);
            }
            return;
        }
    }
    // `Type name`, `val name`, or a bare `name` that is given a value
    let a = word_back(s, end);
    if a >= end || !alpha(s[a]) || one_of(&s[a..end], MODIFIERS) {
        return;
    }
    if a == st {
        if !cx.cfg.has(PREFIX) && at(s, ws_fwd(s, end)) == 0x3D {
            f(&s[a..end], &[], &[], stat);
        }
        return;
    }
    let ty = if cx.cfg.has(PREFIX) { ret_before(s, a) } else { None };
    if cx.cfg.has(PREFIX)
        && ty.is_none()
        && !one_of(&s[word_back(s, sp_back(s, a))..sp_back(s, a)], &["var", "auto", "final", "const", "static"])
    {
        return;
    }
    f(&s[a..end], &[], ty.as_ref().map_or(&[], |t| t.s()), stat);
}

/// `func (d *Dog) Bark() string`: the methods Go hangs on a type from anywhere in the file.
fn go_methods(cx: &Cx, class: &[u16], f: Visit) {
    let s = cx.s;
    let hi = s.len().min(FILE);
    let func: [u16; 4] = [0x66, 0x75, 0x6E, 0x63];
    let mut from = 0;
    while let Some(q) = find_word(s, from, hi, &func) {
        from = q + 4;
        let open = sp_fwd(s, q + 4);
        if at(s, open) != 0x28 || line_start(s, q) != q {
            continue;
        }
        let Some(close) = match_fwd(s, open) else { continue };
        let a = word_back(s, close);
        if s[a..close] != *class {
            continue;
        }
        let n = sp_fwd(s, close + 1);
        let e = word_fwd(s, n);
        let p = sp_fwd(s, e);
        if e == n || at(s, p) != 0x28 {
            continue;
        }
        let Some(pc) = match_fwd(s, p) else { continue };
        let ret = ret_after(cx, pc);
        f(&s[n..e], &s[p..=pc], ret.as_ref().map_or(&[], |t| t.s()), false);
    }
}

/// A class whose body is told by its indent (Python) or runs to its `end` (Ruby).
fn lines_body(cx: &Cx, ls: usize, le: usize, f: Visit) {
    let s = cx.s;
    let python = cx.cfg.has(COLON);
    let own = sp_fwd(s, ls) - ls;
    let end = s.len().min(ls + BODY);
    let mut inner = usize::MAX;
    let mut i = le;
    while i < end {
        let a = if at(s, i) == 13 { i + 2 } else { i + 1 };
        if a >= end {
            return;
        }
        let e = line_end(s, a);
        i = e;
        let t = sp_fwd(s, a);
        if t >= e || s[t] == 0x23 {
            continue;
        }
        let ind = t - a;
        if ind <= own {
            return; // the class is over
        }
        let line = &s[t..e];
        let def = if line.len() > 4 && eq(&line[..4], "def ") {
            4
        } else if line.len() > 10 && eq(&line[..10], "async def ") {
            10
        } else {
            0
        };
        if def > 0 {
            if inner == usize::MAX {
                inner = ind;
            }
            if ind != inner {
                continue;
            }
            let mut n = t + def;
            let stat = !python && eq(&s[n..(n + 5).min(e)], "self.");
            if stat {
                n += 5;
            }
            let mut ne = word_fwd(s, n);
            if !python && matches!(at(s, ne), 0x3F | 0x21 | 0x3D) {
                ne += 1; // `empty?`, `save!`
            }
            if ne == n {
                continue;
            }
            if at(s, ne) != 0x28 {
                f(&s[n..ne], &[], &[], stat);
                continue;
            }
            let Some(close) = match_fwd(s, ne) else { continue };
            // (what the method is called on is not something you pass)
            let mut p = sp_fwd(s, ne + 1);
            let pe = word_fwd(s, p);
            let own_arg = python && one_of(&s[p..pe], &["self", "cls"]);
            if own_arg {
                p = sp_fwd(s, pe);
                if at(s, p) == 0x2C {
                    p = sp_fwd(s, p + 1);
                }
            }
            let mut sig = [0u16; 96];
            let k = (close - p).min(94);
            sig[0] = 0x28;
            sig[1..1 + k].copy_from_slice(&s[p..p + k]);
            sig[1 + k] = 0x29;
            let ret = ret_after(cx, close);
            f(&s[n..ne], &sig[..k + 2], ret.as_ref().map_or(&[], |t| t.s()), python && !own_arg);
            continue;
        }
        if python {
            // `self.name = ...` in a method, `name: str` or `name = 0` in the class itself
            let mut k = 0;
            while k + 6 < line.len() {
                if eq(&line[k..k + 5], "self.") && !(k > 0 && wd(line[k - 1])) {
                    let (a2, e2) = (t + k + 5, word_fwd(s, t + k + 5));
                    let after = sp_fwd(s, e2);
                    if e2 > a2 && at(s, after) == 0x3D && at(s, after + 1) != 0x3D {
                        f(&s[a2..e2], &[], &[], false);
                    }
                }
                k += 1;
            }
            if inner == usize::MAX || ind == inner {
                let e2 = word_fwd(s, t);
                let after = at(s, sp_fwd(s, e2));
                if e2 > t
                    && alpha(s[t])
                    && (after == 0x3A || after == 0x3D)
                    && !one_of(&s[t..e2], &["if", "for", "while", "try", "else", "with", "class", "return", "pass"])
                {
                    if inner == usize::MAX {
                        inner = ind;
                    }
                    f(&s[t..e2], &[], &[], false);
                }
            }
        } else if line.len() > 5 && (eq(&line[..5], "attr_")) {
            // `attr_accessor :name, :age`
            let mut k = t;
            while k < e {
                if s[k] == 0x3A && alpha(at(s, k + 1)) {
                    let e2 = word_fwd(s, k + 1);
                    f(&s[k + 1..e2], &[], &[], false);
                    k = e2;
                } else {
                    k += 1;
                }
            }
        }
    }
}

/// The class the caret is in: what `this` and `self` are.
fn enclosing(cx: &Cx, pos: usize) -> Option<Ty> {
    let s = cx.s;
    let lo = pos.saturating_sub(SCAN);
    let mut ls = line_start(s, pos);
    loop {
        let le = line_end(s, ls);
        if let Some((a, b)) = class_in_line(cx, ls, le) {
            return Ty::of(&s[a..b]);
        }
        if ls == 0 || ls <= lo {
            return None;
        }
        ls = line_start(s, ls - 1);
    }
}

/// What the function `name` of the file gives back.
fn fn_ret(cx: &Cx, name: &[u16]) -> Option<Ty> {
    let s = cx.s;
    let hi = s.len().min(FILE);
    let mut from = 0;
    while let Some(q) = find_word(s, from, hi, name) {
        from = q + name.len();
        let open = sp_fwd(s, from);
        if at(s, open) != 0x28 {
            continue;
        }
        let Some(close) = match_fwd(s, open) else { continue };
        let p = sp_back(s, q);
        if cx.cfg.has(PREFIX) {
            let after = ws_fwd(s, close + 1);
            let e = word_fwd(s, after);
            if (at(s, after) == 0x7B || one_of(&s[after..e], &["throws", "const", "override", "noexcept", "async", "where"]))
                && let Some(t) = ret_before(s, q)
            {
                return Some(t);
            }
        } else {
            let w = &s[word_back(s, p)..p];
            if (one_of(w, &["fun", "fn", "func", "def", "function"]) || (cx.cfg.has(GO) && p > 0 && s[p - 1] == 0x29))
                && let Some(t) = ret_after(cx, close)
            {
                return Some(t);
            }
        }
    }
    None
}

// ------------------------------------------------------------------ expressions

const K_ID: u8 = 0;
const K_STR: u8 = 1;
const K_LIST: u8 = 2;
const K_MAP: u8 = 3;
const K_NUM: u8 = 4;
/// `new Dog()`, `Dog {}`: the name is the type.
const K_NEW: u8 = 5;

#[derive(Clone, Copy, Default)]
struct Seg {
    a: usize,
    b: usize,
    call: bool,
    index: bool,
    kind: u8,
}

/// What stands before the dot at `dot`, read backwards: `list.get(0).trim()` is three parts.
fn chain_back(s: &[u16], dot: usize) -> Option<([Seg; 8], usize)> {
    let mut segs = [Seg::default(); 8];
    let (mut n, mut e) = (0, dot.min(s.len()));
    loop {
        if n == 8 {
            return None;
        }
        while e > 0 && matches!(s[e - 1], 0x3F | 0x21) {
            e -= 1; // `a?.b`, `a!!.b`
        }
        if e == 0 {
            return None;
        }
        let mut seg = Seg::default();
        if s[e - 1] == 0x5D {
            let o = match_back(s, e - 1)?;
            if o > 0 && (wd(s[o - 1]) || matches!(s[o - 1], 0x29 | 0x5D)) {
                seg.index = true;
                e = o;
            } else {
                segs[n] = Seg { a: o, b: e, kind: K_LIST, ..seg };
                n += 1;
                break;
            }
        }
        if s[e - 1] == 0x29 {
            e = match_back(s, e - 1)?;
            seg.call = true;
        }
        if e == 0 {
            return None;
        }
        let c = s[e - 1];
        if matches!(c, 0x22 | 0x27 | 0x60) && !seg.call && !seg.index {
            segs[n] = Seg { a: e - 1, b: e, kind: K_STR, ..seg };
            n += 1;
            break;
        }
        let b = e;
        if seg.call && c == 0x21 {
            e -= 1; // `format!(...)`
        }
        let st = word_back(s, e);
        if st == e || !alpha(s[st]) {
            return None; // a number, or something in brackets
        }
        segs[n] = Seg { a: st, b, ..seg };
        n += 1;
        let q = ws_back(s, st);
        if q > 0 && s[q - 1] == 0x2E && !(q > 1 && s[q - 2] == 0x2E) {
            e = ws_back(s, q - 1);
            continue;
        }
        if q >= 2 && ((s[q - 1] == 0x3A && s[q - 2] == 0x3A) || (s[q - 1] == 0x3E && s[q - 2] == 0x2D)) {
            e = q - 2;
            continue;
        }
        let q = sp_back(s, st);
        if q < st && eq(&s[word_back(s, q)..q], "new") {
            segs[n - 1].kind = K_NEW;
        }
        break;
    }
    segs[..n].reverse();
    Some((segs, n))
}

/// The same, read forwards from the start of an expression: what a variable is given.
fn chain_fwd(cx: &Cx, mut i: usize) -> Option<([Seg; 8], usize)> {
    let s = cx.s;
    let mut segs = [Seg::default(); 8];
    let mut n = 0;
    loop {
        if n == 8 {
            return None;
        }
        let st = i;
        let mut e = word_fwd(s, st);
        if e == st || !alpha(s[st]) {
            return None;
        }
        let mut seg = Seg { a: st, b: e, ..Seg::default() };
        if n == 0 && eq(&s[st..e], "new") && blank(at(s, e)) {
            let a = sp_fwd(s, e);
            let mut b = word_fwd(s, a);
            // `new java.util.ArrayList<>()`
            let mut a2 = a;
            while at(s, b) == 0x2E && alpha(at(s, b + 1)) {
                a2 = b + 1;
                b = word_fwd(s, a2);
            }
            if b == a2 {
                return None;
            }
            seg = Seg { a: a2, b, kind: K_NEW, ..Seg::default() };
            e = b;
        }
        i = e;
        if at(s, i) == 0x21 && matches!(at(s, i + 1), 0x28 | 0x5B) {
            i += 1;
            seg.b = i; // `vec![...]`
        }
        if at(s, i) == 0x3A && at(s, i + 1) == 0x3A && at(s, i + 2) == 0x3C {
            i += 2; // `collect::<Vec<_>>()`
        }
        if at(s, i) == 0x3C
            && (seg.kind == K_NEW || upper(s[seg.a]) || at(s, i - 1) == 0x3A)
            && let Some(c) = match_fwd(s, i)
        {
            i = c + 1;
        }
        if matches!(at(s, i), 0x28) || (at(s, i) == 0x5B && at(s, i - 1) == 0x21) {
            i = match_fwd(s, i)? + 1;
            seg.call = seg.kind != K_NEW;
        }
        while at(s, i) == 0x5B {
            i = match_fwd(s, i)? + 1;
            seg.index = true;
        }
        // `Dog{...}` and `Dog { ... }` make one
        if n == 0
            && seg.kind == K_ID
            && !seg.call
            && upper(s[seg.a])
            && (cx.cfg.has(GO) || cx.cfg.has(SCOPE))
            && at(s, sp_fwd(s, i)) == 0x7B
        {
            seg.kind = K_NEW;
        }
        segs[n] = seg;
        n += 1;
        while matches!(at(s, i), 0x3F | 0x21) && at(s, i + 1) == 0x2E {
            i += 1;
        }
        if at(s, i) == 0x2E && alpha(at(s, i + 1)) {
            i += 1;
        } else if (at(s, i) == 0x3A && at(s, i + 1) == 0x3A || at(s, i) == 0x2D && at(s, i + 1) == 0x3E) && alpha(at(s, i + 2)) {
            i += 2;
        } else {
            break;
        }
    }
    Some((segs, n))
}

/// The type of the expression that starts at `i`.
fn expr_type(cx: &Cx, i: usize, depth: u32) -> Option<Ty> {
    let s = cx.s;
    if depth > 3 {
        return None;
    }
    let mut i = sp_fwd(s, i);
    loop {
        let c = at(s, i);
        let e = word_fwd(s, i);
        if matches!(c, 0x26 | 0x2A) {
            i += 1;
        } else if one_of(&s[i..e], &["await", "mut"]) && blank(at(s, e)) {
            i = sp_fwd(s, e);
        } else {
            break;
        }
    }
    let c = at(s, i);
    let lit = &cx.cfg.lit;
    if matches!(c, 0x22 | 0x27 | 0x60) || (matches!(c, 0x66 | 0x72 | 0x62 | 0x75) && matches!(at(s, i + 1), 0x22 | 0x27)) {
        return Ty::lit(lit[0]);
    }
    if c == 0x5B {
        return Ty::lit(lit[1]);
    }
    if c == 0x7B {
        return Ty::lit(lit[2]);
    }
    if c < 128 && (c as u8).is_ascii_digit() {
        return Ty::lit(lit[3]);
    }
    let (segs, n) = chain_fwd(cx, i)?;
    resolve(cx, &segs[..n], depth)
}

const INFERRED: &[&str] = &["var", "auto", "let", "val", "const", "final", "def", "dynamic", "late"];
const NOT_TYPES: &[&str] = &[
    "return",
    "new",
    "throw",
    "else",
    "case",
    "in",
    "instanceof",
    "import",
    "package",
    "goto",
    "typeof",
    "delete",
    "await",
    "yield",
    "not",
    "and",
    "or",
    "is",
    "as",
    "using",
    "namespace",
    "if",
    "while",
    "for",
    "do",
    "switch",
    "public",
    "private",
    "protected",
    "static",
    "void",
    "class",
    "struct",
    "enum",
    "extends",
    "implements",
    "break",
    "continue",
    "typename",
    "template",
    "unsigned",
    "signed",
];

/// The type a name is declared with at s[q..e], if that is a declaration at all.
fn decl_type(cx: &Cx, q: usize, e: usize, depth: u32) -> Option<Ty> {
    let s = cx.s;
    let cfg = &cx.cfg;
    let a = sp_fwd(s, e);
    let after = at(s, a);
    let p = sp_back(s, q);
    let assigned = after == 0x3D && !matches!(at(s, a + 1), 0x3D | 0x3E);
    // `with open(path) as f:`
    if p < q && eq(&s[word_back(s, p)..p], "as") && cfg.has(LINES) {
        let end = sp_back(s, word_back(s, p));
        let (segs, n) = chain_back(s, end)?;
        return resolve(cx, &segs[..n], depth + 1);
    }
    if cfg.has(PREFIX)
        && p < q
        && p > 0
        && (assigned || matches!(after, 0x3B | 0x2C | 0x29 | 0x3A))
        && let Some((ta, tb, arr)) = type_back(s, p)
    {
        let w = &s[ta..tb];
        if one_of(w, INFERRED) {
            return if assigned { expr_type(cx, a + 1, depth + 1) } else { None };
        }
        if !one_of(w, NOT_TYPES) {
            return if arr { Ty::lit("[]") } else { Ty::of(w) };
        }
    }
    if cfg.has(COLON) && after == 0x3A && !matches!(at(s, a + 1), 0x3A | 0x3D) {
        return type_fwd(cx, a + 1);
    }
    if cfg.has(GO) {
        if after == 0x3A && at(s, a + 1) == 0x3D {
            return expr_type(cx, a + 2, depth + 1);
        }
        if a > e && (alpha(after) || matches!(after, 0x2A | 0x5B)) {
            let pc = if p > 0 { s[p - 1] } else { 0 };
            if matches!(pc, 0x28 | 0x2C) || eq(&s[word_back(s, p)..p], "var") {
                return type_fwd(cx, a);
            }
        }
    }
    if assigned {
        return expr_type(cx, a + 1, depth + 1);
    }
    None
}

fn known(cx: &Cx, t: &Ty) -> bool {
    table(&cx.cfg, t.s()).is_some() || user_members(cx, t.s(), &mut |_, _, _, _| {})
}

/// The type of the variable `name`, from the nearest declaration before `before`.
fn var_type(cx: &Cx, before: usize, name: &[u16], depth: u32) -> Option<Ty> {
    let s = cx.s;
    if depth > 3 {
        return None;
    }
    let lo = before.saturating_sub(SCAN);
    let (mut i, mut tries) = (before, 0);
    while let Some(q) = rfind_word(s, lo, i, name) {
        i = q;
        tries += 1;
        if tries > 200 {
            return None;
        }
        if q > 0 && s[q - 1] == 0x2E {
            continue;
        }
        if let Some(t) = decl_type(cx, q, q + name.len(), depth)
            && known(cx, &t)
        {
            return Some(t);
        }
    }
    None
}

/// What a member of a type gives back.
fn member_ret(cx: &Cx, ty: &Ty, name: &[u16], call: bool) -> Option<Ty> {
    let makes = || {
        (ty.stat && (call || eq(name, "new")) && one_of(name, &["new", "from", "default", "of", "create", "with_capacity", "getInstance"]))
            .then(|| ty.fixed(false))
    };
    if let Some(t) = table(&cx.cfg, ty.s()) {
        return match t.split('|').map(entry).find(|e| eq(name, e.name)) {
            Some(e) => Ty::lit(e.ret),
            None => makes(),
        };
    }
    let mut out = None;
    user_members(cx, ty.s(), &mut |n, _, r, _| {
        if n == name && out.is_none() {
            out = Ty::of(r);
        }
    });
    out.or_else(makes)
}

/// The type of a chain of parts.
fn resolve(cx: &Cx, segs: &[Seg], depth: u32) -> Option<Ty> {
    let s = cx.s;
    let f = *segs.first()?;
    let name = &s[f.a..f.b];
    let lit = &cx.cfg.lit;
    let mut ty = match f.kind {
        K_STR => Ty::lit(lit[0])?,
        K_LIST => Ty::lit(lit[1])?,
        K_MAP => Ty::lit(lit[2])?,
        K_NUM => Ty::lit(lit[3])?,
        K_NEW => Ty::of(name)?,
        _ if f.call => global(&cx.cfg, name)
            .or_else(|| (upper(name[0]) && cx.cfg.has(CTOR)).then(|| Ty::of(name)).flatten())
            .or_else(|| fn_ret(cx, name))?,
        _ if one_of(name, &["this", "self", "Self", "$this", "super"]) => enclosing(cx, f.a)?,
        _ => var_type(cx, f.a, name, depth).or_else(|| {
            let t = Ty::of(name)?;
            (table(&cx.cfg, name).is_some() || (upper(name[0]) && known(cx, &t))).then_some(t.fixed(true))
        })?,
    };
    if f.index && f.kind == K_ID {
        return None; // what a list holds isn't known
    }
    for g in &segs[1..] {
        ty = member_ret(cx, &ty, &s[g.a..g.b], g.call)?;
        if g.index {
            return None;
        }
    }
    Some(ty)
}

// ------------------------------------------------------------------ the list

impl List {
    fn clear(&mut self, prefix: &[u16]) {
        self.n = 0;
        self.used = 0;
        self.plen = prefix.len().min(48);
        self.prefix[..self.plen].copy_from_slice(&prefix[..self.plen]);
    }

    fn name(&self, it: &Item) -> &[u16] {
        &self.buf[it.off as usize..it.off as usize + it.name as usize]
    }
    fn sig(&self, it: &Item) -> &[u16] {
        let a = it.off as usize + it.name as usize;
        &self.buf[a..a + it.sig as usize]
    }
    fn ret(&self, it: &Item) -> &[u16] {
        let a = it.off as usize + it.name as usize + it.sig as usize;
        &self.buf[a..a + it.ret as usize]
    }

    /// How well a name fits what has been typed: 0 is best, None is not at all.
    fn fits(&self, name: &[u16]) -> Option<u8> {
        let p = &self.prefix[..self.plen];
        if p.is_empty() {
            return Some(0);
        }
        if name.len() < p.len() {
            return None;
        }
        let low = |c: u16| if upper(c) { c + 32 } else { c };
        if name[..p.len()] == *p {
            return Some(0);
        }
        if name.iter().zip(p).all(|(&a, &b)| low(a) == low(b)) {
            return Some(1);
        }
        name.windows(p.len()).any(|w| w.iter().zip(p).all(|(&a, &b)| low(a) == low(b))).then_some(2)
    }

    fn add(&mut self, name: &[u16], sig: &[u16], ret: &[u16], flags: u8) {
        let Some(rank) = self.fits(name) else { return };
        if name.is_empty() || name.len() > 60 || self.n == ITEMS {
            return;
        }
        if self.items[..self.n].iter().any(|it| self.name(it) == name) {
            return;
        }
        let (sig, ret) = (&sig[..sig.len().min(90)], &ret[..ret.len().min(40)]);
        let total = name.len() + sig.len() + ret.len();
        if self.used + total > CHARS {
            return;
        }
        let off = self.used;
        for part in [name, sig, ret] {
            for &c in part {
                self.buf[self.used] = if c < 0x20 { 0x20 } else { c };
                self.used += 1;
            }
        }
        let mut flags = flags;
        if !sig.is_empty() {
            flags |= CALL;
            if sig.len() > 2 {
                flags |= ARGS;
            }
        }
        self.items[self.n] = Item { off: off as u16, name: name.len() as u8, sig: sig.len() as u8, ret: ret.len() as u8, flags, rank };
        self.n += 1;
    }

    fn add_str(&mut self, name: &str, sig: &str, ret: &str, flags: u8) {
        let mut b = [0u16; 192];
        let mut k = 0;
        let mut ends = [0usize; 3];
        for (j, part) in [name, sig, ret].into_iter().enumerate() {
            for c in part.bytes() {
                if k < b.len() {
                    b[k] = c as u16;
                    k += 1;
                }
            }
            ends[j] = k;
        }
        self.add(&b[..ends[0]], &b[ends[0]..ends[1]], &b[ends[1]..ends[2]], flags);
    }

    fn retain(&mut self, keep: impl Fn(&Item) -> bool) {
        let mut k = 0;
        for i in 0..self.n {
            if keep(&self.items[i]) {
                self.items[k] = self.items[i];
                k += 1;
            }
        }
        self.n = k;
    }

    /// The best fits first, each group in the order it was found.
    fn sort(&mut self) {
        for i in 1..self.n {
            let it = self.items[i];
            let mut k = i;
            while k > 0 && self.items[k - 1].rank > it.rank {
                self.items[k] = self.items[k - 1];
                k -= 1;
            }
            self.items[k] = it;
        }
    }
}

/// The members of a type into the list. False when the type is not known.
fn members_of(cx: &Cx, ty: &Ty, list: &mut List) -> bool {
    let found = if let Some(t) = table(&cx.cfg, ty.s()) {
        for e in t.split('|').map(entry) {
            // (an array is `[]` in the tables)
            list.add_str(e.name, e.sig, if e.ret == "[]" { "array" } else { e.ret }, if e.stat { STATIC } else { 0 });
        }
        true
    } else {
        user_members(cx, ty.s(), &mut |n, sig, r, stat| list.add(n, sig, r, if stat { STATIC } else { 0 }))
    };
    // through the type, what belongs to the type; through a value, the rest
    let statics = list.items[..list.n].iter().filter(|it| it.flags & STATIC != 0).count();
    if ty.stat && statics > 0 {
        list.retain(|it| it.flags & STATIC != 0);
    } else if !ty.stat && statics < list.n {
        list.retain(|it| it.flags & STATIC == 0);
    }
    found
}

/// What can follow the `.`, `::` or `->` that ends at `anchor`.
fn collect_members(cx: &Cx, anchor: usize, list: &mut List) {
    let s = cx.s;
    if anchor == 0 || anchor > s.len() {
        return;
    }
    let dot = if s[anchor - 1] == 0x2E { anchor - 1 } else { anchor.saturating_sub(2) };
    let Some((segs, n)) = chain_back(s, dot) else { return };
    if let Some(ty) = resolve(cx, &segs[..n], 0)
        && members_of(cx, &ty, list)
    {
        return;
    }
    // Not known: the names the file itself puts after a dot.
    let lo = anchor.saturating_sub(SCAN);
    let hi = s.len().min(anchor + SCAN);
    let mut i = lo;
    while i + 1 < hi {
        if s[i] == 0x2E && alpha(s[i + 1]) && i + 1 != anchor && i > 0 && (wd(s[i - 1]) || matches!(s[i - 1], 0x29 | 0x5D | 0x3F | 0x21)) {
            let e = word_fwd(s, i + 1);
            let call: &[u16] =
                if at(s, e) == 0x28 { if at(s, e + 1) == 0x29 { &[0x28, 0x29] } else { &[0x28, 0x2026, 0x29] } } else { &[] };
            list.add(&s[i + 1..e], call, &[], 0);
            i = e;
        } else {
            i += 1;
        }
    }
}

/// The names of the file, nearest first, then the words of the language.
fn collect_words(cx: &Cx, l: Lang, anchor: usize, caret: usize, list: &mut List) {
    let s = cx.s;
    let take = |a: usize, e: usize, list: &mut List| {
        if e - a >= 2 && alpha(s[a]) && !(a == anchor) {
            list.add(&s[a..e], &[], &[], 0);
        }
    };
    let lo = anchor.saturating_sub(SCAN);
    let mut e = anchor;
    while e > lo && list.n < ITEMS {
        if wd(s[e - 1]) {
            let a = word_back(s, e);
            take(a, e, list);
            e = a;
        } else {
            e -= 1;
        }
    }
    let hi = s.len().min(caret + SCAN);
    let mut a = word_fwd(s, caret);
    while a < hi && list.n < ITEMS {
        if wd(s[a]) {
            let e = word_fwd(s, a);
            take(a, e, list);
            a = e;
        } else {
            a += 1;
        }
    }
    if let Lang::Code(i) = l
        && let Some(p) = crate::code::PROFILES.get(i as usize)
    {
        for w in p.kw.split(' ').chain(p.ty.split(' ')) {
            list.add_str(w, "", "", 0);
        }
    }
    for t in cx.cfg.tables {
        if t.0.is_empty() {
            for e in t.1.split('|').map(entry) {
                list.add_str(e.name, e.sig, e.ret, 0);
            }
        } else if let Some(n) = t.0.split('|').next()
            && n != "[]"
        {
            list.add_str(n, "", "", 0);
        }
    }
}

/// Languages where a dot reaches into something.
fn dotted(l: Lang) -> bool {
    match l {
        Lang::Js | Lang::Python | Lang::PowerShell | Lang::Sql => true,
        Lang::Code(i) => crate::code::PROFILES.get(i as usize).is_some_and(|p| {
            !matches!(p.name, "Shell" | "CMake" | "Makefile" | "Dockerfile" | "Protocol Buffers" | "GraphQL" | "Haskell" | "Perl" | "R")
        }),
        _ => false,
    }
}

fn fill(list: &mut List, s: &[u16], l: Lang, anchor: usize, caret: usize, members: bool, proj: Option<&project::Proj>) {
    let cx = Cx::new(s, members::cfg(l), proj);
    list.clear(&s[anchor..caret]);
    if members {
        collect_members(&cx, anchor, list);
    } else {
        collect_words(&cx, l, anchor, caret, list);
    }
    list.sort();
    // nothing to offer when the one name left is already typed out
    if list.n == 1 && list.name(&list.items[0]) == &s[anchor..caret] {
        list.n = 0;
    }
}

// ------------------------------------------------------------------ the window

fn pop() -> Option<&'static mut Pop> {
    app().comp.as_deref_mut()
}

pub fn is_open() -> bool {
    app().comp.is_some()
}

/// Close the list and give back everything it took.
pub fn close() {
    if let Some(p) = app().comp.take()
        && !p.hwnd.is_null()
    {
        unsafe { DestroyWindow(p.hwnd) };
    }
}

// Allocate large, zero-valid completion buffers in place on Rust 1.88.
// SAFETY: callers must ensure all-zero bytes represent a valid T.
unsafe fn zeroed_box<T>() -> Box<T> {
    let mut buf = Box::<T>::new_uninit();
    unsafe {
        buf.as_mut_ptr().write_bytes(0, 1);
        buf.assume_init()
    }
}

fn popup() -> &'static mut Pop {
    // Every field is valid as zeroes. Allocate directly on the heap.
    app().comp.get_or_insert_with(|| unsafe { zeroed_box() })
}

/// Work the list out for the name that starts at `anchor`, and show it. False when there is
/// nothing to offer.
fn show(h: HWND, anchor: usize, members: bool) -> bool {
    let Some(l) = autoedit::code_lang() else {
        close();
        return false;
    };
    let p = popup();
    if p.hwnd.is_null() || p.edit != h || p.anchor != anchor || p.packages {
        p.memo.clear(); // another list: what the last one found is forgotten
    }
    p.edit = h;
    p.anchor = anchor;
    p.members = members;
    p.packages = false;
    p.automatic = false;
    // The other files of the project, if the option is on and this is a saved file on this computer.
    let proj =
        if members && app().packages && !cur_doc().path.is_empty() { project::Proj::open(&cur_doc().path, &mut p.memo) } else { None };
    let ok = {
        let t = Text::get(h);
        let s = t.s();
        let (_, caret) = get_sel();
        if anchor > caret || caret > s.len() || !s[anchor..caret].iter().all(|&c| wd(c)) {
            false
        } else {
            fill(&mut p.list, s, l, anchor, caret, members, proj.as_ref());
            p.list.n > 0
        }
    };
    drop(proj);
    if !ok {
        close();
        return false;
    }
    p.sel = 0;
    p.top = 0;
    place(p);
    true
}

fn scale(v: i32) -> i32 {
    v * app().dpi.max(96) as i32 / 96
}

/// Size the window to its names and put it under the name being typed.
fn place(p: &mut Pop) {
    let a = app();
    unsafe {
        if p.hwnd.is_null() {
            let cls = w("NpComplete");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DROPSHADOW,
                lpfnWndProc: Some(pop_proc),
                hInstance: a.inst,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: cls.as_ptr(),
                ..zeroed()
            };
            RegisterClassExW(&wc);
            p.hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                a.hwnd,
                null_mut(),
                a.inst,
                null(),
            );
            if p.hwnd.is_null() {
                return;
            }
        }
        // as wide as its widest row
        let dc = GetDC(p.hwnd);
        let of = SelectObject(dc, a.font as HGDIOBJ);
        let ext = |t: &[u16]| {
            let mut sz: SIZE = zeroed();
            if !t.is_empty() {
                GetTextExtentPoint32W(dc, t.as_ptr(), t.len() as i32, &mut sz);
            }
            sz.cx
        };
        let gap = scale(18);
        let mut wide = scale(150);
        for it in &p.list.items[..p.list.n] {
            let ret = ext(p.list.ret(it));
            wide = wide.max(ext(p.list.name(it)) + ext(p.list.sig(it)) + if ret > 0 { gap + ret } else { 0 });
        }
        SelectObject(dc, of);
        ReleaseDC(p.hwnd, dc);
        let pad = scale(8);
        p.row_h = a.line_h.max(8) + scale(4);
        let rows = p.list.n.min(ROWS) as i32;
        let (cw, ch) = ((wide + pad * 2 + scale(6)).min(scale(640)), rows * p.row_h + 2);
        // under the first letter of the name
        let (_, caret) = get_sel();
        let pt = sm(p.edit, EM_POSFROMCHAR, p.anchor, 0);
        let mut at = POINT { x: (pt & 0xFFFF) as i16 as i32, y: ((pt >> 16) & 0xFFFF) as i16 as i32 };
        if pt == -1 {
            // (the control has no place for the very end of the text)
            if p.anchor == caret && GetFocus() == p.edit && GetCaretPos(&mut at) != 0 {
            } else if p.anchor > 0 {
                let q = sm(p.edit, EM_POSFROMCHAR, p.anchor - 1, 0);
                at = POINT { x: (q & 0xFFFF) as i16 as i32 + a.font_px / 2, y: ((q >> 16) & 0xFFFF) as i16 as i32 };
            } else {
                at = POINT { x: 0, y: 0 };
            }
        }
        ClientToScreen(p.edit, &mut at);
        let (mut x, mut y) = (at.x - pad - 1, at.y + a.line_h);
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut mi) != 0 {
            if y + ch > mi.rcWork.bottom {
                y = at.y - ch; // no room below: above the line
            }
            x = x.min(mi.rcWork.right - cw).max(mi.rcWork.left);
        }
        SetWindowPos(p.hwnd, HWND_TOP, x, y, cw, ch, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        InvalidateRect(p.hwnd, null(), 0);
    }
}

fn step(p: &mut Pop, by: isize) {
    p.automatic = false;
    let n = p.list.n as isize;
    if n == 0 {
        return;
    }
    let s = p.sel as isize + by;
    // one step past an end goes round; a page stops at it
    p.sel = if by.abs() == 1 { s.rem_euclid(n) } else { s.clamp(0, n - 1) } as usize;
    if p.sel < p.top {
        p.top = p.sel;
    } else if p.sel >= p.top + ROWS {
        p.top = p.sel + 1 - ROWS;
    }
    unsafe { InvalidateRect(p.hwnd, null(), 0) };
}

/// Put the chosen name in.
fn accept() {
    let Some(p) = pop() else { return };
    let (h, anchor) = (p.edit, p.anchor);
    let Some(it) = p.list.items[..p.list.n].get(p.sel).copied() else {
        close();
        return;
    };
    let mut b = [0u16; 64];
    let n = it.name as usize;
    b[..n].copy_from_slice(p.list.name(&it));
    close();
    split::as_pane(h, || {
        let (_, caret) = get_sel();
        let next = {
            let t = Text::get(h);
            if caret < anchor || caret > t.s().len() {
                return;
            }
            at(t.s(), caret)
        };
        let mut k = n;
        let call = it.flags & CALL != 0 && next != 0x28;
        if call {
            b[k] = 0x28;
            b[k + 1] = 0x29;
            k += 2;
        }
        autoedit::put(h, anchor, caret, &b[..k], undo::Kind::Type);
        if call && it.flags & ARGS != 0 {
            // between the brackets, and typing `)` steps over the one that was added
            autoedit::caret(h, anchor + n + 1);
            autoedit::expect(anchor + n + 1, 0x29);
        } else {
            autoedit::caret(h, anchor + k);
        }
        sm(h, EM_SCROLLCARET, 0, 0);
    });
}

/// A message on its way to the editor while the list is open. Some(result) when the list took it.
pub fn before(h: HWND, m: u32, wp: WPARAM) -> Option<LRESULT> {
    let p = pop()?;
    if p.edit != h {
        return None;
    }
    match m {
        WM_KEYDOWN => match wp as u16 {
            VK_DOWN => step(p, 1),
            VK_UP => step(p, -1),
            VK_NEXT => step(p, ROWS as isize),
            VK_PRIOR => step(p, -(ROWS as isize)),
            VK_ESCAPE => close(),
            VK_LEFT | VK_RIGHT | VK_HOME | VK_END | VK_DELETE => {
                close();
                return None;
            }
            _ => return None,
        },
        WM_CHAR if wp == 13 && p.automatic => {
            close();
            return None;
        }
        WM_CHAR if wp == 9 || wp == 13 => accept(),
        WM_KILLFOCUS | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL | WM_VSCROLL | WM_HSCROLL | WM_PASTE | WM_CUT
        | WM_CLEAR | WM_UNDO | WM_SETTEXT => {
            close();
            return None;
        }
        _ if m == EM_SETHANDLE || m == EM_UNDO => {
            close();
            return None;
        }
        _ => return None,
    }
    Some(0)
}

/// A character has just been typed into `h`.
pub fn typed(h: HWND, c: u16) {
    let (ss, se) = get_sel();
    if let Some(p) = pop() {
        if p.packages {
            packages::narrow(p, h, c, ss, se);
            return;
        }
        if p.edit == h && ss == se && (wd(c) || c == 8) {
            let (anchor, members) = (p.anchor, p.members);
            // rubbing out the dot, or the whole of a word, ends it
            if se < anchor || (!members && se == anchor) {
                close();
            } else {
                show(h, anchor, members);
            }
            return;
        }
        close();
    }
    if ss != se || se == 0 {
        return;
    }
    if matches!(c, 0x20 | 0x22 | 0x27) {
        if app().packages && !cur_doc().readonly && unsafe { GetKeyState(VK_CONTROL as i32) } >= 0 {
            packages::suggest(h, se, Some(c));
        }
        return;
    }
    if !matches!(c, 0x2E | 0x3A | 0x3E) {
        return;
    }
    let Some(l) = autoedit::code_lang() else { return };
    if !dotted(l) {
        return;
    }
    let ok = {
        let t = Text::get(h);
        let s = t.s();
        if se > s.len() || s[se - 1] != c {
            return;
        }
        let cfg = members::cfg(l);
        let before = at(s, se.wrapping_sub(2));
        let trigger = match c {
            0x2E => before != 0x2E,
            0x3A => cfg.has(SCOPE) && before == 0x3A,
            _ => cfg.has(ARROW) && before == 0x2D,
        };
        let ls = line_start(s, se);
        trigger && autoedit::in_code(&s[ls..se - 1], l)
    };
    if ok {
        show(h, se, true);
    }
}

/// Ctrl+Space: the list for whatever is at the caret.
pub fn invoke(h: HWND) {
    let (ss, se) = get_sel();
    if ss != se {
        return;
    }
    if app().packages && !cur_doc().readonly && packages::suggest(h, se, None) {
        return;
    }
    let (anchor, members) = {
        let t = Text::get(h);
        let s = t.s();
        if se > s.len() {
            return;
        }
        let a = word_back(s, se);
        let dot = a > 0 && (s[a - 1] == 0x2E || (a > 1 && matches!((s[a - 2], s[a - 1]), (0x3A, 0x3A) | (0x2D, 0x3E))));
        (a, dot)
    };
    if !(members && show(h, anchor, true)) {
        show(h, anchor, false);
    }
}

unsafe extern "system" fn pop_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                if let Some(p) = pop() {
                    paint(p, hwnd, dc);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_LBUTTONDOWN => {
                if let Some(p) = pop() {
                    let row = p.top + (((lp >> 16) & 0xFFFF) as i16 as i32 / p.row_h.max(1)).max(0) as usize;
                    if row < p.list.n {
                        p.sel = row;
                        accept();
                    }
                }
                0
            }
            WM_MOUSEWHEEL => {
                if let Some(p) = pop() {
                    let up = ((wp >> 16) as u16 as i16) > 0;
                    let last = p.list.n.saturating_sub(ROWS);
                    p.top = if up { p.top.saturating_sub(3) } else { (p.top + 3).min(last) };
                    p.sel = p.sel.clamp(p.top, (p.top + ROWS - 1).min(p.list.n.saturating_sub(1)));
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            _ => DefWindowProcW(hwnd, m, wp, lp),
        }
    }
}

unsafe fn paint(p: &Pop, hwnd: HWND, screen: HDC) {
    let a = app();
    let pl = pal();
    unsafe {
        let mut rc: RECT = zeroed();
        GetClientRect(hwnd, &mut rc);
        // drawn off screen and shown in one go
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, rc.right, rc.bottom);
        let ob = SelectObject(dc, bmp as HGDIOBJ);
        let of = SelectObject(dc, a.font as HGDIOBJ);
        SetBkMode(dc, TRANSPARENT as i32);
        let fill = |r: &RECT, c: COLORREF| {
            let b = CreateSolidBrush(c);
            FillRect(dc, r, b);
            DeleteObject(b as HGDIOBJ);
        };
        fill(&rc, pl.border);
        fill(&RECT { left: 1, top: 1, right: rc.right - 1, bottom: rc.bottom - 1 }, pl.box_bg);
        let pad = scale(8);
        let ext = |t: &[u16]| {
            let mut sz: SIZE = zeroed();
            if !t.is_empty() {
                GetTextExtentPoint32W(dc, t.as_ptr(), t.len() as i32, &mut sz);
            }
            sz.cx
        };
        let more = p.list.n > ROWS;
        let right = rc.right - 1 - if more { scale(6) } else { 0 };
        for (row, it) in p.list.items[..p.list.n].iter().enumerate().skip(p.top).take(ROWS) {
            let y = 1 + (row - p.top) as i32 * p.row_h;
            let r = RECT { left: 1, top: y, right: rc.right - 1, bottom: y + p.row_h };
            if row == p.sel {
                fill(&r, pl.hover);
                fill(&RECT { right: 1 + scale(3), ..r }, pl.accent);
            }
            let ty = y + (p.row_h - a.line_h) / 2;
            let clip = RECT { left: pad, top: y, right: right - pad / 2, bottom: y + p.row_h };
            let name = p.list.name(it);
            let mut x = pad + 1;
            // what has been typed of it stands out
            let hit = if it.rank <= 1 { p.list.plen.min(name.len()) } else { 0 };
            for (part, colour) in [(&name[..hit], pl.accent), (&name[hit..], pl.editor_text), (p.list.sig(it), pl.dim)] {
                if !part.is_empty() {
                    SetTextColor(dc, colour);
                    ExtTextOutW(dc, x, ty, ETO_CLIPPED, &clip, part.as_ptr(), part.len() as u32, null());
                    x += ext(part);
                }
            }
            let ret = p.list.ret(it);
            let rw = ext(ret);
            if rw > 0 && x + scale(12) + rw <= clip.right {
                SetTextColor(dc, pl.dim);
                ExtTextOutW(dc, clip.right - rw, ty, ETO_CLIPPED, &clip, ret.as_ptr(), ret.len() as u32, null());
            }
        }
        if more {
            // where the rows shown are in the whole list
            let h = rc.bottom - 2;
            let (n, bar) = (p.list.n as i32, scale(3));
            let (t, len) = (1 + h * p.top as i32 / n, (h * ROWS as i32 / n).max(scale(10)));
            fill(&RECT { left: rc.right - 1 - bar - 1, top: t, right: rc.right - 2, bottom: (t + len).min(rc.bottom - 1) }, pl.dim);
        }
        BitBlt(screen, 0, 0, rc.right, rc.bottom, dc, 0, 0, SRCCOPY);
        SelectObject(dc, of);
        SelectObject(dc, ob);
        DeleteObject(bmp as HGDIOBJ);
        DeleteDC(dc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lang(name: &str) -> Lang {
        match name {
            "JavaScript" => Lang::Js,
            "Python" => Lang::Python,
            _ => Lang::Code(crate::code::PROFILES.iter().position(|p| p.name == name).expect("a language") as u8),
        }
    }

    /// The names offered at the `|` of `text`.
    fn offered(name: &str, text: &str) -> Vec<String> {
        let caret = text.find('|').expect("a caret");
        let s: Vec<u16> = text.replace('|', "").replace('\n', "\r\n").encode_utf16().collect();
        let caret = text[..caret].replace('\n', "\r\n").encode_utf16().count();
        let anchor = word_back(&s, caret);
        let mut list = unsafe { zeroed_box::<List>() };
        fill(&mut list, &s, lang(name), anchor, caret, true, None);
        list.items[..list.n].iter().map(|it| String::from_utf16_lossy(list.name(it))).collect()
    }

    fn has(name: &str, text: &str, want: &[&str], not: &[&str]) {
        let got = offered(name, text);
        for w in want {
            assert!(got.iter().any(|g| g == w), "{name}: {w} is missing from {got:?} for {text:?}");
        }
        for w in not {
            assert!(!got.iter().any(|g| g == w), "{name}: {w} should not be in {got:?} for {text:?}");
        }
    }

    #[test]
    fn java() {
        has("Java", "public void hello(String testing) {\n    testing.|\n}", &["length", "trim", "substring"], &["valueOf", "println"]);
        has("Java", "String s = \"a\";\ns.trim().|", &["toUpperCase"], &[]);
        has("Java", "String s;\ns.le|", &["length"], &["trim", "toLowerCase"]);
        has("Java", "System.out.|", &["println", "printf"], &["exit"]);
        has("Java", "Math.|", &["max", "sqrt", "PI"], &[]);
        has("Java", "String.|", &["valueOf", "format"], &["trim"]);
        has("Java", "List<String> names = new ArrayList<>();\nnames.|", &["add", "size", "stream"], &["of"]);
        has("Java", "var names = new ArrayList<String>();\nnames.|", &["add", "size"], &[]);
        has("Java", "Map<String, Integer> m = new HashMap<>();\nm.keySet().|", &["contains"], &["put"]);
        has("Java", "String[] parts = s.split(\",\");\nparts.|", &["length"], &["trim"]);
        has("Java", "\"abc\".|", &["length"], &[]);
        has("Java", "for (String line : lines) {\n    line.|", &["isEmpty"], &[]);
        has("Java", "double x = 3.|", &[], &["length"]);
    }

    #[test]
    fn classes_of_the_file() {
        let dog = "public class Dog {\n    private String name;\n    int age;\n    static int count;\n\n    public Dog(String name) {\n        this.name = name;\n    }\n\n    @Override\n    public String toString() {\n        return name;\n    }\n\n    public void bark(int times) {\n    }\n\n    static Dog create() {\n        return null;\n    }\n}\n";
        has(
            "Java",
            &format!("{dog}class Main {{\n    void f() {{\n        Dog d = new Dog(\"a\");\n        d.|\n    }}\n}}"),
            &["name", "age", "bark", "toString"],
            &["Dog", "create", "count", "f"],
        );
        has("Java", &format!("{dog}class Main {{\n    void f() {{\n        Dog.|\n    }}\n}}"), &["create", "count"], &["bark"]);
        has("Java", &format!("{dog}class Main {{\n    void f(Dog d) {{\n        d.toString().|\n    }}\n}}"), &["length"], &[]);
        has("Java", "class A {\n    private int total;\n    void add(int n) {\n        this.|\n    }\n}", &["total", "add"], &[]);
        has(
            "C#",
            "class Dog {\n    public string Name { get; set; }\n    public int Age;\n    public void Bark() { }\n}\nclass P {\n    void F() {\n        var d = new Dog();\n        d.|\n    }\n}",
            &["Name", "Age", "Bark"],
            &["F"],
        );
        has(
            "Kotlin",
            "class Dog(val name: String, var age: Int) {\n    fun bark(times: Int): String {\n        return \"\"\n    }\n}\nfun main() {\n    val d = Dog(\"a\", 1)\n    d.|\n}",
            &["name", "age", "bark"],
            &["main"],
        );
        has(
            "Kotlin",
            "class Dog(val name: String) {\n    fun bark(): String = name\n}\nfun main() {\n    val d = Dog(\"a\")\n    d.bark().|\n}",
            &["uppercase"],
            &[],
        );
        has(
            "Rust",
            "struct Dog {\n    name: String,\n    age: u32,\n}\n\nimpl Dog {\n    fn new(name: &str) -> Dog {\n        todo!()\n    }\n    fn bark(&self) -> String {\n        String::new()\n    }\n}\n\nfn main() {\n    let d = Dog::new(\"a\");\n    d.|\n}",
            &["name", "age", "bark"],
            &["new"],
        );
        has(
            "Rust",
            "struct Dog {\n    name: String,\n}\nimpl Dog {\n    fn new() -> Dog { todo!() }\n    fn bark(&self) {}\n}\nfn main() {\n    Dog::|\n}",
            &["new"],
            &["bark"],
        );
        has(
            "Go",
            "type Dog struct {\n\tName string\n\tAge  int\n}\n\nfunc (d *Dog) Bark() string {\n\treturn d.Name\n}\n\nfunc main() {\n\td := Dog{Name: \"a\"}\n\td.|\n}",
            &["Name", "Age", "Bark"],
            &[],
        );
        has("Go", "type Dog struct {\n\tName string\n}\n\nfunc (d *Dog) Bark() string {\n\treturn d.|\n}", &["Name", "Bark"], &[]);
        has(
            "Python",
            "class Dog:\n    kind = \"dog\"\n\n    def __init__(self, name):\n        self.name = name\n        self.age = 0\n\n    def bark(self, times) -> str:\n        return \"\"\n\nd = Dog(\"a\")\nd.|",
            &["name", "age", "bark", "kind"],
            &[],
        );
        has(
            "Python",
            "class Dog:\n    def __init__(self, name):\n        self.name = name\n\n    def bark(self):\n        self.|",
            &["name", "bark"],
            &[],
        );
        has(
            "JavaScript",
            "class Dog {\n  count = 0;\n  constructor(name) {\n    this.name = name;\n  }\n  bark(times) {\n    return 1;\n  }\n  static create() {}\n}\nconst d = new Dog('a');\nd.|",
            &["count", "bark"],
            &["constructor", "create"],
        );
        has(
            "C++",
            "class Dog {\npublic:\n    std::string name;\n    int age;\n    void bark(int times);\n};\nint main() {\n    Dog d;\n    d.|\n}",
            &["name", "age", "bark"],
            &[],
        );
        has(
            "Ruby",
            "class Dog\n  attr_accessor :name, :age\n  def bark(times)\n  end\n  def self.create\n  end\nend\nd = Dog.new\nd.|",
            &["name", "age", "bark"],
            &["create"],
        );
        has(
            "Swift",
            "struct Dog {\n    var name: String\n    let age: Int\n    func bark(times: Int) -> String {\n        return \"\"\n    }\n}\nlet d = Dog(name: \"a\", age: 1)\nd.|",
            &["name", "age", "bark"],
            &[],
        );
    }

    #[test]
    fn other_languages() {
        has("Python", "name = \"sam\"\nname.|", &["upper", "split", "startswith"], &[]);
        has("Python", "def f(s: str):\n    s.|", &["strip"], &[]);
        has("Python", "items = []\nitems.|", &["append", "sort"], &["upper"]);
        has("Python", "import os\nos.path.|", &["join", "exists"], &["getcwd"]);
        has("Python", "with open(p) as f:\n    f.|", &["read", "readlines"], &[]);
        has("Python", "\", \".|", &["join"], &[]);
        has("Python", "d = {}\nd.|", &["items", "keys"], &["append"]);
        has("JavaScript", "const name = 'sam';\nname.|", &["toUpperCase", "length"], &["fromCharCode"]);
        has("JavaScript", "const xs = [1, 2];\nxs.map(x => x).|", &["filter", "join"], &[]);
        has("JavaScript", "console.|", &["log", "error"], &[]);
        has("JavaScript", "document.getElementById('a').|", &["textContent", "addEventListener"], &[]);
        has("JavaScript", "function f(s: string, n: number[]) {\n  s.|", &["trim"], &[]);
        has("JavaScript", "JSON.|", &["parse", "stringify"], &[]);
        has("C#", "string s = \"a\";\ns.|", &["Length", "Trim", "Substring"], &["IsNullOrEmpty"]);
        has("C#", "var xs = new List<int>();\nxs.Where(x => x > 1).|", &["ToList", "Count"], &[]);
        has("C#", "Console.|", &["WriteLine"], &[]);
        has("Kotlin", "val s = \"a\"\ns.|", &["length", "uppercase"], &[]);
        has("Kotlin", "fun f(names: List<String>) {\n    names.|", &["map", "filter", "size"], &[]);
        has("Kotlin", "val xs = mutableListOf(1)\nxs.|", &["add"], &[]);
        has("Rust", "let s = String::new();\ns.|", &["push_str", "len"], &["new", "from"]);
        has("Rust", "fn f(v: &mut Vec<u8>, name: &str) {\n    name.|", &["trim", "len"], &[]);
        has("Rust", "let v = vec![1, 2];\nv.iter().|", &["map", "collect"], &["push"]);
        has("Rust", "let mut m: HashMap<String, u32> = HashMap::new();\nm.|", &["insert", "get"], &[]);
        has("Rust", "String::|", &["new", "from"], &["len"]);
        has("Go", "fmt.|", &["Println", "Sprintf"], &[]);
        has("Go", "start := time.Now()\nstart.|", &["Sub", "Format"], &["Now"]);
        has("Go", "if err != nil {\n\treturn err\n}\nfunc f(err error) {\n\terr.|", &["Error"], &[]);
        has("C++", "std::string s;\ns.|", &["size", "substr"], &[]);
        has("C++", "std::vector<int> v;\nv.|", &["push_back", "size"], &[]);
        has("C++", "std::|", &["cout", "vector"], &[]);
        has("Swift", "let s = \"a\"\ns.|", &["count", "uppercased"], &[]);
        has("Dart", "String s = 'a';\ns.|", &["length", "trim"], &[]);
        has("Ruby", "s = \"a\"\ns.|", &["upcase", "length"], &[]);
        has("Lua", "string.|", &["format", "sub"], &[]);
    }

    #[test]
    fn what_is_not_known_falls_back_on_the_file() {
        has("Java", "Customer c = load();\nc.getName();\nc.setAge(3);\nc.|", &["getName", "setAge"], &[]);
        has("JavaScript", "function f(req) {\n  req.body.id;\n  req.|", &["body", "id"], &[]);
        assert!(offered("Java", "c.|").is_empty());
    }

    #[test]
    fn the_names_of_the_file() {
        let text = "int totalCount = 0;
String title;
void show() {
    to|
}";
        let caret = text.find('|').unwrap();
        let s: Vec<u16> = text.replace('|', "").encode_utf16().collect();
        let mut list = unsafe { zeroed_box::<List>() };
        fill(&mut list, &s, lang("Java"), caret - 2, caret, false, None);
        let got: Vec<String> = list.items[..list.n].iter().map(|it| String::from_utf16_lossy(list.name(it))).collect();
        assert_eq!(got.first().map(String::as_str), Some("totalCount"), "{got:?}");
        assert!(!got.iter().any(|g| g == "title"), "{got:?}");
    }

    /// The names offered at the `|` of `text`, were it the saved file `file`.
    fn offered_in(file: &std::path::Path, name: &str, text: &str) -> Vec<String> {
        let caret = text.find('|').expect("a caret");
        let s: Vec<u16> = text.replace('|', "").encode_utf16().collect();
        let anchor = word_back(&s, caret);
        let path: Vec<u16> = file.to_string_lossy().encode_utf16().collect();
        let mut memo: Box<project::Memo> = unsafe { zeroed_box() };
        let mut list = unsafe { zeroed_box::<List>() };
        let proj = project::Proj::open(&path, &mut memo);
        assert!(proj.is_some(), "{file:?} has no project");
        fill(&mut list, &s, lang(name), anchor, caret, true, proj.as_ref());
        // narrowing the list asks again: the same answer, from what was remembered
        let mut again = unsafe { zeroed_box::<List>() };
        drop(proj);
        let proj2 = project::Proj::open(&path, &mut memo);
        fill(&mut again, &s, lang(name), anchor, caret, true, proj2.as_ref());
        assert_eq!(list.n, again.n);
        list.items[..list.n].iter().map(|it| String::from_utf16_lossy(list.name(it))).collect()
    }

    #[test]
    fn classes_of_other_files() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("nprs-proj-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let put = |rel: &str, text: &str| {
            let p = root.join(rel.replace('/', "\\"));
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, text).unwrap();
            p
        };
        put("pom.xml", "<project/>");
        let main = put("src/main/java/app/Main.java", "x");
        put(
            "src/main/java/model/Dog.java",
            "package model;

public class Dog extends Animal {
    private String name;
    public String getName() { return name; }
    public void bark(int times) {}
    public static Dog create() { return null; }
}
",
        );
        put(
            "src/main/java/model/Animal.java",
            "package model;

public abstract class Animal {
    protected int age;
    public int getAge() { return age; }
}
",
        );
        put("node_modules/x/Cat.java", "public class Cat { public void hidden() {} }");
        put(".secret/Cat.java", "public class Cat { public void hidden() {} }");
        put(
            "src/main/java/model/Huge.java",
            &format!(
                "public class Huge {{ public void big() {{}} }}
{}",
                "// pad
"
                .repeat(60_000)
            ),
        );
        let has = |text: &str, want: &[&str], not: &[&str]| {
            let got = offered_in(&main, "Java", text);
            for w in want {
                assert!(got.iter().any(|g| g == w), "{w} is missing from {got:?} for {text:?}");
            }
            for w in not {
                assert!(!got.iter().any(|g| g == w), "{w} should not be in {got:?} for {text:?}");
            }
        };
        // a class of another folder, and what it inherits from a third file
        has(
            "class Main {
    void f(Dog d) {
        d.|
    }
}",
            &["name", "getName", "bark", "age", "getAge"],
            &["create"],
        );
        has(
            "class Main {
    void f() {
        Dog.|
    }
}",
            &["create"],
            &["bark"],
        );
        has(
            "class Main {
    void f(Dog d) {
        d.getName().|
    }
}",
            &["length", "trim"],
            &[],
        );
        // dependency folders, hidden folders and files that are too large are never read
        has(
            "class Main {
    void f(Cat c) {
        c.|
    }
}",
            &[],
            &["hidden"],
        );
        has(
            "class Main {
    void f(Huge h) {
        h.|
    }
}",
            &[],
            &["big"],
        );
        // a file with no project marker above it: its own folder only
        let lone = std::env::temp_dir().join(format!("nprs-lone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&lone);
        fs::create_dir_all(lone.join("sub")).unwrap();
        fs::write(lone.join("main.py"), "x").unwrap();
        fs::write(
            lone.join("dog_house.py"),
            "class DogHouse:
    def open(self, wide):
        self.size = 1
",
        )
        .unwrap();
        fs::write(
            lone.join("sub").join("cat.py"),
            "class Cat:
    def purr(self):
        pass
",
        )
        .unwrap();
        let got = offered_in(
            &lone.join("main.py"),
            "Python",
            "h = DogHouse()
h.|",
        );
        assert!(got.iter().any(|g| g == "open") && got.iter().any(|g| g == "size"), "{got:?}");
        let got = offered_in(
            &lone.join("main.py"),
            "Python",
            "c = Cat()
c.|",
        );
        assert!(!got.iter().any(|g| g == "purr"), "{got:?}");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&lone);
    }

    #[test]
    fn parents_in_the_same_file() {
        has(
            "Java",
            "class Animal {
    int age;
    void eat() {}
}
class Dog extends Animal {
    void bark() {}
}
class M {
    void f(Dog d) {
        d.|
    }
}",
            &["bark", "age", "eat"],
            &[],
        );
        has(
            "Kotlin",
            "open class Animal(val age: Int) {
    fun eat() {}
}
class Dog(val name: String) : Animal(1) {
    fun bark() {}
}
fun main() {
    val d = Dog(\"a\")
    d.|
}",
            &["bark", "name", "age", "eat"],
            &[],
        );
        has(
            "Python",
            "class Animal:
    def eat(self):
        pass

class Dog(Animal):
    def bark(self):
        pass

d = Dog()
d.|",
            &["bark", "eat"],
            &[],
        );
        has(
            "C#",
            "class Animal {
    public int Age;
}
class Dog : Animal {
    public void Bark() { }
}
class P {
    void F(Dog d) {
        d.|
    }
}",
            &["Bark", "Age"],
            &[],
        );
        has(
            "JavaScript",
            "class Animal {
  eat() {}
}
class Dog extends Animal {
  bark() {}
}
const d = new Dog();
d.|",
            &["bark", "eat"],
            &[],
        );
        // a class made from itself goes nowhere
        has(
            "Java",
            "class A extends A {
    void f() {}
}
class M {
    void g(A a) {
        a.|
    }
}",
            &["f"],
            &[],
        );
    }

    #[test]
    fn nothing_panics_on_odd_text() {
        for t in [
            "|",
            ".|",
            "a.|",
            ").|",
            "].|",
            "(.|",
            "a..|",
            "\"\".|",
            "new .|",
            "this.|",
            "x = .|",
            "class\n.|",
            "a::|",
            "->|",
            "class A {\n.|",
            "def (:\n  self.|",
            "((((.|",
            "a.b.c.d.e.f.g.h.i.j.k.|",
        ] {
            for l in ["Java", "Python", "Rust", "Go", "JavaScript", "C++", "Ruby", "Kotlin"] {
                offered(l, t);
            }
        }
    }
}
