//! Regular expressions for Find and Replace: a small matcher of its own, no library.
//!
//! The pattern becomes a little program and the text is walked once, keeping every way the pattern
//! could still match side by side (Pike's method). The time a search takes grows with the text and
//! with the pattern, never with how they happen to combine, so no pattern can hang the editor the way
//! `(a*)*b` hangs a matcher that tries one way after another.
//!
//! What it knows: literals; `.`; `[a-z]` `[^...]`; `\d \w \s` and `\D \W \S`; `\b \B`; `^ $` (of a
//! line); `( )` groups, `(?: )` without a number; `|`; `* + ? {n} {n,} {n,m}`, each lazy with a `?`
//! after it; `\t \n \xHH \uHHHH`, and `\` before any sign to mean the sign. Not: back-references
//! inside a pattern and looking ahead or behind, which is what the one-walk method gives up.
//!
//! The editor's line break is CR LF. Here it is one character, `\n`: a match never starts or ends
//! between the two.
//!
//! In a replacement: `$1`..`$9` a group, `$0` or `$&` the whole match, `$$` a dollar; `\n` a line
//! break, `\t` a tab, `\\` a backslash.

use super::*;

const MAX_PROG: usize = 20_000;
const MAX_DEPTH: usize = 64;
const MAX_REPEAT: u32 = 1000;
const NONE: usize = usize::MAX;
const EOT: u32 = u32::MAX;

#[derive(Clone, Copy)]
enum Item {
    Range(u32, u32),
    Digit(bool),
    Word(bool),
    Space(bool),
}

struct Class {
    neg: bool,
    items: Vec<Item>,
}

#[derive(Clone, Copy)]
enum Inst {
    Char(u32),
    Any,
    Class(u32),
    /// Go on at both, the first by preference.
    Split(u32, u32),
    Jmp(u32),
    Save(u32),
    Bol,
    Eol,
    /// A word boundary (true), or not one.
    Edge(bool),
    Match,
}

enum Node {
    Empty,
    Char(u32),
    Any,
    Class(u32),
    Bol,
    Eol,
    Edge(bool),
    Cat(Vec<Node>),
    Alt(Vec<Node>),
    /// The inside, and its number if it has one.
    Group(Box<Node>, Option<u32>),
    /// The inside, at least, at most (u32::MAX: no limit), greedy.
    Repeat(Box<Node>, u32, u32, bool),
}

// Conservative UTF-16 bounds for overlapping, sectioned searches.
// A match may consume two units per character (CRLF or a surrogate pair).
impl Node {
    fn width(&self) -> (usize, usize) {
        match self {
            Self::Empty | Self::Bol | Self::Eol | Self::Edge(_) => (0, 0),
            Self::Any | Self::Char(_) | Self::Class(_) => (1, 2),
            Self::Group(n, _) => n.width(),
            Self::Cat(nodes) => {
                nodes.iter().map(Node::width).fold((0usize, 0usize), |(a, b), (c, d)| (a.saturating_add(c), b.saturating_add(d)))
            }
            Self::Alt(nodes) => nodes.iter().map(Node::width).fold((usize::MAX, 0usize), |(a, b), (c, d)| (a.min(c), b.max(d))),
            Self::Repeat(n, min, max, _) => {
                let (a, b) = n.width();
                (a.saturating_mul(*min as usize), b.saturating_mul(*max as usize))
            }
        }
    }
}

pub struct Regex {
    pub(crate) width: (usize, usize),
    prog: Vec<Inst>,
    classes: Vec<Class>,
    groups: usize,
    case: bool,
    /// The unit every match starts with, when there is just one.
    first: Option<u16>,
}

// ---- reading the pattern -------------------------------------------------------------------------------

struct Parser<'a> {
    p: &'a [u16],
    i: usize,
    groups: u32,
    classes: Vec<Class>,
    depth: usize,
}

fn is_space(c: u32) -> bool {
    matches!(c, 9..=13 | 32 | 0x85 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000)
}

fn wordy(c: u32) -> bool {
    c < 0x10000 && is_word(c as u16)
}

fn hex(c: u16) -> Option<u32> {
    char::from_u32(c as u32).and_then(|c| c.to_digit(16))
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.p.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c as u16);
        self.i += hit as usize;
        hit
    }

    /// One character of the pattern, a surrogate pair as one.
    fn next_char(&mut self) -> Option<u32> {
        let c = self.peek()? as u32;
        self.i += 1;
        if (0xD800..0xDC00).contains(&c)
            && let Some(lo) = self.peek()
            && (0xDC00..0xE000).contains(&lo)
        {
            self.i += 1;
            return Some(0x10000 + ((c - 0xD800) << 10) + (lo as u32 - 0xDC00));
        }
        Some(c)
    }

    fn alt(&mut self) -> Result<Node, &'static str> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("Too deep");
        }
        let mut arms = vec![self.cat()?];
        while self.eat(b'|') {
            arms.push(self.cat()?);
        }
        self.depth -= 1;
        Ok(if arms.len() == 1 { arms.pop().unwrap_or(Node::Empty) } else { Node::Alt(arms) })
    }

    fn cat(&mut self) -> Result<Node, &'static str> {
        let mut seq = Vec::new();
        while let Some(c) = self.peek() {
            if c == b'|' as u16 || c == b')' as u16 {
                break;
            }
            let atom = self.atom()?;
            seq.push(self.quant(atom)?);
        }
        Ok(match seq.len() {
            0 => Node::Empty,
            1 => seq.pop().unwrap_or(Node::Empty),
            _ => Node::Cat(seq),
        })
    }

    fn number(&mut self) -> Option<u32> {
        let from = self.i;
        let mut n = 0u32;
        while let Some(d) = self.peek().and_then(|c| (c as u8 as char).to_digit(10).filter(|_| c < 128)) {
            n = (n * 10 + d).min(1_000_000);
            self.i += 1;
        }
        (self.i > from).then_some(n)
    }

    /// `{n}`, `{n,}` or `{n,m}` at the cursor; anything else leaves the brace to be a plain one.
    fn braces(&mut self) -> Option<(u32, u32)> {
        let at = self.i;
        let got = (|| {
            if !self.eat(b'{') {
                return None;
            }
            let lo = self.number()?;
            let hi = if self.eat(b',') { if self.peek() == Some(b'}' as u16) { u32::MAX } else { self.number()? } } else { lo };
            self.eat(b'}').then_some((lo, hi))
        })();
        if got.is_none() {
            self.i = at;
        }
        got
    }

    fn quant(&mut self, atom: Node) -> Result<Node, &'static str> {
        let (lo, hi) = if self.eat(b'*') {
            (0, u32::MAX)
        } else if self.eat(b'+') {
            (1, u32::MAX)
        } else if self.eat(b'?') {
            (0, 1)
        } else if let Some(r) = self.braces() {
            r
        } else {
            return Ok(atom);
        };
        if hi < lo || lo > MAX_REPEAT || (hi != u32::MAX && hi > MAX_REPEAT) {
            return Err("A count in { } is not valid");
        }
        let greedy = !self.eat(b'?');
        // a count of a count says nothing this matcher would do differently: more likely a slip
        let more = self.peek().is_some_and(|c| c == b'*' as u16 || c == b'+' as u16 || c == b'?' as u16);
        if more || self.braces().is_some() {
            return Err("Nothing to repeat");
        }
        Ok(Node::Repeat(Box::new(atom), lo, hi, greedy))
    }

    fn class_of(&mut self, item: Item) -> Node {
        self.classes.push(Class { neg: false, items: vec![item] });
        Node::Class(self.classes.len() as u32 - 1)
    }

    /// What follows a backslash that both a pattern and a class read the same way: one character.
    fn escape_char(&mut self) -> Result<u32, &'static str> {
        let c = self.next_char().ok_or("Ends with a lone \\")?;
        Ok(match if c < 128 { c as u8 } else { 0 } {
            b't' => 9,
            b'n' => 10,
            b'r' => 13,
            b'f' => 12,
            b'v' => 11,
            b'e' => 27,
            b'0' => 0,
            k @ (b'x' | b'u') => {
                let mut v = 0;
                for _ in 0..if k == b'x' { 2 } else { 4 } {
                    v = v * 16 + self.peek().and_then(hex).ok_or("\\x takes 2 hex digits, \\u takes 4")?;
                    self.i += 1;
                }
                v
            }
            k if k.is_ascii_alphanumeric() => return Err("Unknown code after \\"),
            _ => c,
        })
    }

    fn atom(&mut self) -> Result<Node, &'static str> {
        let c = self.next_char().ok_or("Empty")?;
        Ok(match if c < 128 { c as u8 } else { 0 } {
            b'(' => {
                let n = if self.p[self.i..].starts_with(&[b'?' as u16, b':' as u16]) {
                    self.i += 2;
                    None
                } else if self.peek() == Some(b'?' as u16) {
                    return Err("(? groups are not supported");
                } else {
                    self.groups += 1;
                    Some(self.groups)
                };
                let inner = self.alt()?;
                if !self.eat(b')') {
                    return Err("A ( is never closed");
                }
                Node::Group(Box::new(inner), n)
            }
            b')' => return Err("A ) has no ( before it"),
            b'[' => self.class()?,
            b'.' => Node::Any,
            b'^' => Node::Bol,
            b'$' => Node::Eol,
            b'*' | b'+' | b'?' => return Err("Nothing to repeat"),
            b'\\' => {
                let k = self.peek().ok_or("Ends with a lone \\")?;
                let item = match if k < 128 { k as u8 } else { 0 } {
                    b'd' => Some(Item::Digit(true)),
                    b'D' => Some(Item::Digit(false)),
                    b'w' => Some(Item::Word(true)),
                    b'W' => Some(Item::Word(false)),
                    b's' => Some(Item::Space(true)),
                    b'S' => Some(Item::Space(false)),
                    _ => None,
                };
                if let Some(item) = item {
                    self.i += 1;
                    return Ok(self.class_of(item));
                }
                if k == b'b' as u16 || k == b'B' as u16 {
                    self.i += 1;
                    return Ok(Node::Edge(k == b'b' as u16));
                }
                let c = self.escape_char()?;
                // the editor's line break is the one character \n: \r\n means the same
                if c == 13 && self.p[self.i..].starts_with(&[b'\\' as u16, b'n' as u16]) {
                    self.i += 2;
                    return Ok(Node::Char(10));
                }
                Node::Char(c)
            }
            _ => Node::Char(c),
        })
    }

    fn class(&mut self) -> Result<Node, &'static str> {
        let neg = self.eat(b'^');
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let c = self.next_char().ok_or("A [ is never closed")?;
            if c == b']' as u32 && !first {
                break;
            }
            first = false;
            let lo = if c == b'\\' as u32 {
                let k = self.peek().ok_or("A [ is never closed")?;
                let item = match if k < 128 { k as u8 } else { 0 } {
                    b'd' => Some(Item::Digit(true)),
                    b'D' => Some(Item::Digit(false)),
                    b'w' => Some(Item::Word(true)),
                    b'W' => Some(Item::Word(false)),
                    b's' => Some(Item::Space(true)),
                    b'S' => Some(Item::Space(false)),
                    _ => None,
                };
                if let Some(item) = item {
                    self.i += 1;
                    items.push(item);
                    continue;
                }
                if k == b'b' as u16 {
                    self.i += 1;
                    8
                } else {
                    self.escape_char()?
                }
            } else {
                c
            };
            // a range, unless the dash is the last thing in the class
            if self.peek() == Some(b'-' as u16) && self.p.get(self.i + 1).is_some_and(|&n| n != b']' as u16) {
                self.i += 1;
                let c = self.next_char().ok_or("A [ is never closed")?;
                let hi = if c == b'\\' as u32 { self.escape_char()? } else { c };
                if hi < lo {
                    return Err("A range in [ ] is backwards");
                }
                items.push(Item::Range(lo, hi));
            } else {
                items.push(Item::Range(lo, lo));
            }
        }
        self.classes.push(Class { neg, items });
        Ok(Node::Class(self.classes.len() as u32 - 1))
    }
}

// ---- the program ---------------------------------------------------------------------------------------

fn push(prog: &mut Vec<Inst>, i: Inst) -> Result<u32, &'static str> {
    if prog.len() >= MAX_PROG {
        return Err("Too complex");
    }
    prog.push(i);
    Ok(prog.len() as u32 - 1)
}

fn emit(n: &Node, prog: &mut Vec<Inst>, case: bool) -> Result<(), &'static str> {
    match n {
        Node::Empty => {}
        Node::Char(c) => {
            push(prog, Inst::Char(if case { *c } else { lower(*c) }))?;
        }
        Node::Any => {
            push(prog, Inst::Any)?;
        }
        Node::Class(k) => {
            push(prog, Inst::Class(*k))?;
        }
        Node::Bol => {
            push(prog, Inst::Bol)?;
        }
        Node::Eol => {
            push(prog, Inst::Eol)?;
        }
        Node::Edge(b) => {
            push(prog, Inst::Edge(*b))?;
        }
        Node::Cat(v) => {
            for x in v {
                emit(x, prog, case)?;
            }
        }
        Node::Alt(v) => {
            // split a, b: a; jmp end; b: split ...
            let mut ends = Vec::new();
            for (k, x) in v.iter().enumerate() {
                if k + 1 < v.len() {
                    let s = push(prog, Inst::Split(0, 0))?;
                    emit(x, prog, case)?;
                    ends.push(push(prog, Inst::Jmp(0))?);
                    prog[s as usize] = Inst::Split(s + 1, prog.len() as u32);
                } else {
                    emit(x, prog, case)?;
                }
            }
            let end = prog.len() as u32;
            for e in ends {
                prog[e as usize] = Inst::Jmp(end);
            }
        }
        Node::Group(x, n) => match n {
            Some(n) => {
                push(prog, Inst::Save(n * 2))?;
                emit(x, prog, case)?;
                push(prog, Inst::Save(n * 2 + 1))?;
            }
            None => emit(x, prog, case)?,
        },
        Node::Repeat(x, lo, hi, greedy) => {
            let fork = |a: u32, b: u32| if *greedy { Inst::Split(a, b) } else { Inst::Split(b, a) };
            for _ in 0..*lo {
                emit(x, prog, case)?;
            }
            if *hi == u32::MAX {
                // L: split in, out; in: x; jmp L; out:
                let s = push(prog, Inst::Split(0, 0))?;
                emit(x, prog, case)?;
                push(prog, Inst::Jmp(s))?;
                prog[s as usize] = fork(s + 1, prog.len() as u32);
            } else {
                // each further one may be left out, and with it all that follow
                let mut forks = Vec::new();
                for _ in *lo..*hi {
                    forks.push(push(prog, Inst::Split(0, 0))?);
                    emit(x, prog, case)?;
                }
                let end = prog.len() as u32;
                for s in forks {
                    prog[s as usize] = fork(s + 1, end);
                }
            }
        }
    }
    Ok(())
}

fn lower(c: u32) -> u32 {
    if c < 0x10000 { findbar::fold(c as u16) as u32 } else { c }
}

fn upper(c: u32) -> u32 {
    if c < 128 {
        (c as u8).to_ascii_uppercase() as u32
    } else if c < 0x10000 {
        unsafe { CharUpperW(c as usize as PWSTR) as usize as u32 }
    } else {
        c
    }
}

/// Make a pattern into a program. `case`: capitals matter. `whole`: only whole words match.
pub fn compile(pat: &[u16], case: bool, whole: bool) -> Result<Regex, &'static str> {
    let mut p = Parser { p: pat, i: 0, groups: 0, classes: Vec::new(), depth: 0 };
    let tree = p.alt()?;
    if p.i < pat.len() {
        return Err("A ) has no ( before it");
    }
    let mut prog = Vec::new();
    push(&mut prog, Inst::Save(0))?;
    if whole {
        push(&mut prog, Inst::Edge(true))?;
    }
    emit(&tree, &mut prog, case)?;
    if whole {
        push(&mut prog, Inst::Edge(true))?;
    }
    push(&mut prog, Inst::Save(1))?;
    push(&mut prog, Inst::Match)?;
    // what every match starts with, to get over the text between matches quickly
    let mut first = None;
    for i in &prog[1..] {
        match i {
            Inst::Save(_) | Inst::Edge(_) | Inst::Bol => continue,
            Inst::Char(c) if *c < 0xD800 && *c != 10 && (case || (lower(*c) == *c && upper(*c) == *c)) => first = Some(*c as u16),
            _ => {}
        }
        break;
    }
    Ok(Regex { width: tree.width(), prog, classes: p.classes, groups: p.groups as usize, case, first })
}

// ---- running it ----------------------------------------------------------------------------------------

/// The threads of one step: which instructions are live, in order of preference, and what each has saved.
struct List {
    pcs: Vec<u32>,
    /// Where each instruction is in `pcs`, to tell at once whether it is there.
    at: Vec<u32>,
    caps: Vec<usize>,
}

impl List {
    fn has(&self, pc: u32) -> bool {
        let k = self.at[pc as usize] as usize;
        k < self.pcs.len() && self.pcs[k] == pc
    }
}

/// Working room for searches, to be used again from one search to the next.
pub struct Vm {
    now: List,
    next: List,
    stack: Vec<(u32, u32, usize)>,
    tmp: Vec<usize>,
}

impl Vm {
    pub fn new() -> Vm {
        let list = || List { pcs: Vec::new(), at: Vec::new(), caps: Vec::new() };
        Vm { now: list(), next: list(), stack: Vec::new(), tmp: Vec::new() }
    }
}

/// The character at `i` and how many units it takes: CR LF is the one character LF, a surrogate pair
/// is one character.
fn char_at(t: &[u16], i: usize) -> (u32, usize) {
    let Some(&c) = t.get(i) else { return (EOT, 0) };
    let n = t.get(i + 1).copied().unwrap_or(0);
    if c == CR && n == LF {
        (10, 2)
    } else if (0xD800..0xDC00).contains(&c) && (0xDC00..0xE000).contains(&n) {
        (0x10000 + ((c as u32 - 0xD800) << 10) + (n as u32 - 0xDC00), 2)
    } else {
        (c as u32, 1)
    }
}

impl Regex {
    fn in_class(&self, k: u32, c: u32) -> bool {
        let cl = &self.classes[k as usize];
        let one = |c: u32| {
            cl.items.iter().any(|it| match *it {
                Item::Range(a, b) => a <= c && c <= b,
                Item::Digit(yes) => (b'0' as u32..=b'9' as u32).contains(&c) == yes,
                Item::Word(yes) => wordy(c) == yes,
                Item::Space(yes) => is_space(c) == yes,
            })
        };
        (one(c) || (!self.case && (one(lower(c)) || one(upper(c))))) != cl.neg
    }

    /// Put instruction `pc` on the list, and all it leads to without reading a character.
    fn add(&self, l: &mut List, stack: &mut Vec<(u32, u32, usize)>, caps: &mut [usize], pc: u32, t: &[u16], i: usize) {
        const RESTORE: u32 = u32::MAX;
        let slots = caps.len();
        stack.push((pc, 0, 0));
        while let Some((pc, slot, old)) = stack.pop() {
            if pc == RESTORE {
                caps[slot as usize] = old;
                continue;
            }
            let mut pc = pc;
            loop {
                if l.has(pc) {
                    break;
                }
                let k = l.pcs.len();
                l.at[pc as usize] = k as u32;
                l.pcs.push(pc);
                l.caps.extend_from_slice(caps);
                match self.prog[pc as usize] {
                    Inst::Jmp(to) => pc = to,
                    Inst::Split(a, b) => {
                        stack.push((b, 0, 0));
                        pc = a;
                    }
                    Inst::Save(s) => {
                        let s = s as usize;
                        if s < slots {
                            stack.push((RESTORE, s as u32, caps[s]));
                            caps[s] = i;
                        }
                        pc += 1;
                    }
                    Inst::Bol => {
                        if i == 0 || t[i - 1] == LF {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Eol => {
                        let c = char_at(t, i).0;
                        if c == EOT || c == 10 {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Edge(want) => {
                        let before = i > 0 && is_word(t[i - 1]);
                        let after = i < t.len() && is_word(t[i]);
                        if (before != after) == want {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Char(_) | Inst::Any | Inst::Class(_) | Inst::Match => break,
                }
            }
        }
    }

    /// The first match that starts at `from` or after it: where it starts and ends. `caps` gets the
    /// bounds of the whole match and of each group, two numbers each, `usize::MAX` for a group that
    /// took no part. Of the matches that start at the same place, the one the pattern prefers.
    pub fn find(&self, vm: &mut Vm, t: &[u16], from: usize, caps: &mut Vec<usize>) -> Option<(usize, usize)> {
        if from > t.len() {
            return None;
        }
        let slots = 2 * (self.groups + 1);
        let n = self.prog.len();
        for l in [&mut vm.now, &mut vm.next] {
            l.pcs.clear();
            l.caps.clear();
            l.at.resize(n, 0);
        }
        vm.tmp.clear();
        vm.tmp.resize(slots, NONE);
        let mut found = false;
        let mut i = from.min(t.len());
        // never from between a CR and its LF, or the halves of a pair
        if i > 0 && i < t.len() && char_at(t, i - 1).1 == 2 {
            i += 1;
        }
        loop {
            if !found {
                if vm.now.pcs.is_empty()
                    && let Some(f) = self.first
                {
                    // nothing is under way: straight to where a match can start
                    match t[i..].iter().position(|&c| c == f) {
                        Some(k) => i += k,
                        None => break,
                    }
                }
                vm.tmp.fill(NONE);
                self.add(&mut vm.now, &mut vm.stack, &mut vm.tmp, 0, t, i);
            }
            if vm.now.pcs.is_empty() {
                break;
            }
            let (c, width) = char_at(t, i);
            let folded = if self.case { c } else { lower(c) };
            for k in 0..vm.now.pcs.len() {
                let pc = vm.now.pcs[k];
                let hit = match self.prog[pc as usize] {
                    Inst::Char(x) => c != EOT && (x == c || x == folded),
                    Inst::Any => c != EOT && c != 10 && c != 13,
                    Inst::Class(x) => c != EOT && self.in_class(x, c),
                    Inst::Match => {
                        caps.clear();
                        caps.extend_from_slice(&vm.now.caps[k * slots..(k + 1) * slots]);
                        found = true;
                        break; // the threads after this one are ways the pattern likes less
                    }
                    _ => false,
                };
                if hit {
                    vm.tmp.copy_from_slice(&vm.now.caps[k * slots..(k + 1) * slots]);
                    self.add(&mut vm.next, &mut vm.stack, &mut vm.tmp, pc + 1, t, i + width);
                }
            }
            core::mem::swap(&mut vm.now, &mut vm.next);
            vm.next.pcs.clear();
            vm.next.caps.clear();
            if c == EOT {
                break;
            }
            i += width;
        }
        found.then(|| (caps[0], caps[1]))
    }
}

/// Where to look for the next match after the match `m`: at its end, or one character on if it was
/// empty (or the same empty match would be found for ever).
pub fn after(t: &[u16], m: (usize, usize)) -> usize {
    if m.1 > m.0 { m.1 } else { m.1 + char_at(t, m.1).1.max(1) }
}

/// The replacement for one match: `repl` with its `$` and `\` codes worked out.
pub fn expand(repl: &[u16], t: &[u16], caps: &[usize], out: &mut Vec<u16>) {
    let group = |n: usize, out: &mut Vec<u16>| {
        if let (Some(&a), Some(&b)) = (caps.get(n * 2), caps.get(n * 2 + 1))
            && a <= b
            && b <= t.len()
        {
            out.extend_from_slice(&t[a..b]);
        }
    };
    let is = |c: u16, k: u8| c == k as u16;
    let mut i = 0;
    while i < repl.len() {
        let c = repl[i];
        let n = repl.get(i + 1).copied().unwrap_or(0);
        i += 2;
        if is(c, b'$') && (b'0' as u16..=b'9' as u16).contains(&n) {
            group((n - b'0' as u16) as usize, out);
        } else if is(c, b'$') && is(n, b'&') {
            group(0, out);
        } else if (is(c, b'$') && is(n, b'$')) || (is(c, b'\\') && is(n, b'\\')) {
            out.push(c);
        } else if is(c, b'\\') && is(n, b'n') {
            out.extend([CR, LF]);
        } else if is(c, b'\\') && is(n, b't') {
            out.push(9);
        } else {
            out.push(c);
            i -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// Every match of `pat` in `text`, as text.
    fn all(pat: &str, text: &str) -> Vec<String> {
        all_with(pat, text, true, false)
    }

    fn all_with(pat: &str, text: &str, case: bool, whole: bool) -> Vec<String> {
        let re = compile(&u(pat), case, whole).unwrap_or_else(|e| panic!("{pat}: {e}"));
        let t = u(text);
        let (mut vm, mut caps, mut out, mut i) = (Vm::new(), Vec::new(), Vec::new(), 0);
        while let Some(m) = re.find(&mut vm, &t, i, &mut caps) {
            out.push(String::from_utf16_lossy(&t[m.0..m.1]));
            i = after(&t, m);
            if i > t.len() {
                break;
            }
        }
        out
    }

    /// The groups of the first match, `-` for one that took no part.
    fn groups(pat: &str, text: &str) -> Vec<String> {
        let re = compile(&u(pat), true, false).unwrap();
        let t = u(text);
        let mut caps = Vec::new();
        re.find(&mut Vm::new(), &t, 0, &mut caps).expect("a match");
        caps.chunks(2).map(|c| if c[0] == NONE { "-".into() } else { String::from_utf16_lossy(&t[c[0]..c[1]]) }).collect()
    }

    fn sub(pat: &str, text: &str, repl: &str) -> String {
        let re = compile(&u(pat), true, false).unwrap();
        let (t, r) = (u(text), u(repl));
        let (mut vm, mut caps, mut out, mut i, mut seg) = (Vm::new(), Vec::new(), Vec::new(), 0, 0);
        while let Some(m) = re.find(&mut vm, &t, i, &mut caps) {
            out.extend_from_slice(&t[seg..m.0]);
            expand(&r, &t, &caps, &mut out);
            seg = m.1;
            i = after(&t, m);
            if i > t.len() {
                break;
            }
        }
        out.extend_from_slice(&t[seg..]);
        String::from_utf16_lossy(&out)
    }

    #[test]
    fn literals_and_classes() {
        assert_eq!(all("cat", "cat concat cart"), ["cat", "cat"]);
        assert_eq!(all("c.t", "cat cot c\r\nt"), ["cat", "cot"]);
        assert_eq!(all("[a-c]+", "abcdcba"), ["abc", "cba"]);
        assert_eq!(all("[^a-c ]+", "abc def cab xyz"), ["def", "xyz"]);
        assert_eq!(all(r"\d+", "a1 b22 c333"), ["1", "22", "333"]);
        assert_eq!(all(r"\w+", "one_two three-4"), ["one_two", "three", "4"]);
        assert_eq!(all(r"\S+", "a  bc\td"), ["a", "bc", "d"]);
        assert_eq!(all(r"[\d.]+", "v1.25 and 3"), ["1.25", "3"]);
        assert_eq!(all(r"[]a]+", "a]b"), ["a]"], "a ] first in a class is a plain one");
        assert_eq!(all(r"[a-]+", "a-b"), ["a-"], "a dash last in a class is a plain one");
        assert_eq!(all(r"\.\*\(", "a.*(b"), [".*("]);
        assert_eq!(all(r"\x41é", "Aé"), ["Aé"]);
        assert_eq!(all("a{2}", "a{2} aa"), ["aa"]);
        assert_eq!(all("a{x", "a{x"), ["a{x"], "a brace that is no count is a plain one");
    }

    #[test]
    fn repeats() {
        assert_eq!(all("ab*", "a ab abbb"), ["a", "ab", "abbb"]);
        assert_eq!(all("ab+?", "abbb"), ["ab"]);
        assert_eq!(all("<.+>", "<a><b>"), ["<a><b>"]);
        assert_eq!(all("<.+?>", "<a><b>"), ["<a>", "<b>"]);
        assert_eq!(all("colou?r", "color colour"), ["color", "colour"]);
        assert_eq!(all("a{2,3}", "a aa aaa aaaa"), ["aa", "aaa", "aaa"]);
        assert_eq!(all("a{2,}", "a aa aaaaa"), ["aa", "aaaaa"]);
        assert_eq!(all("a{2,3}?", "aaaa"), ["aa", "aa"]);
        assert_eq!(all("(ab){2}", "ababab"), ["abab"]);
        assert_eq!(all("x*", "ab"), ["", "", ""], "an empty match at every place, once");
    }

    #[test]
    fn choices_and_groups() {
        assert_eq!(all("cat|dog|bird", "dog cat fish bird"), ["dog", "cat", "bird"]);
        assert_eq!(all("gr(a|e)y", "gray grey groy"), ["gray", "grey"]);
        assert_eq!(all("a|ab", "ab"), ["a"], "the first choice that matches, as in Perl");
        assert_eq!(groups(r"(\w+)@(\w+)\.com", "to me@home.com now"), ["me@home.com", "me", "home"]);
        assert_eq!(groups("(a)|(b)", "b"), ["b", "-", "b"]);
        assert_eq!(groups("(?:a|b)(c)", "bc"), ["bc", "c"]);
        assert_eq!(groups("(a+)(a*)", "aaa"), ["aaa", "aaa", ""]);
        assert_eq!(groups("(a+?)(a*)", "aaa"), ["aaa", "a", "aa"]);
        assert_eq!(groups("((a)|b)+", "ab"), ["ab", "b", "a"]);
    }

    #[test]
    fn lines_and_words() {
        let t = "one\r\ntwo\r\n\r\nfour";
        assert_eq!(all("^.", t), ["o", "t", "f"]);
        assert_eq!(all(".$", t), ["e", "o", "r"]);
        assert_eq!(all("^$", t), [""]);
        assert_eq!(all(r"e\nt", t), ["e\r\nt"], "\\n is the line break");
        assert_eq!(all(r"e\r\nt", t), ["e\r\nt"], "and so is \\r\\n");
        assert_eq!(all(r"\n+", t), ["\r\n", "\r\n\r\n"]);
        assert_eq!(all(r"o\s+f", t), ["o\r\n\r\nf"]);
        assert_eq!(all(r"[^a-z]+", t), ["\r\n", "\r\n\r\n"]);
        assert_eq!(all(r"\bcat\b", "cat concat cat's"), ["cat", "cat"]);
        assert_eq!(all(r"\Bcat", "cat concat"), ["cat"]);
        assert_eq!(all_with("cat|con", "cat concat con", true, true), ["cat", "con"], "whole words only");
        assert_eq!(all_with("straSSe|É", "STRASSE é", false, false), ["STRASSE", "é"]);
        assert_eq!(all_with("[a-c]+", "xABCx", false, false), ["ABC"]);
        assert_eq!(all_with("[A-C]+", "xabcx", false, false), ["abc"]);
    }

    #[test]
    fn replacing() {
        assert_eq!(sub(r"(\w+) (\w+)", "hello world", "$2 $1"), "world hello");
        assert_eq!(sub("^", "a\r\nb", "> "), "> a\r\n> b");
        assert_eq!(sub("$", "a\r\nb", ";"), "a;\r\nb;");
        assert_eq!(sub(r"\n", "a\r\nb", ", "), "a, b");
        assert_eq!(sub(", ", "a, b", r"\n"), "a\r\nb");
        assert_eq!(sub("x*", "ab\r\nc", "-"), "-a-b-\r\n-c-", "never between a CR and its LF");
        assert_eq!(sub("b", "abc", r"[$&$0] $$1 \\ \t$9$"), "a[bb] $1 \\ \t$c");
        assert_eq!(sub(".", "a\u{1F600}b", "x"), "xxx", "a pair of surrogates is one character");
        assert_eq!(sub(r"[ \t]+$", "a  \r\nb\t\r\n", ""), "a\r\nb\r\n");
        assert_eq!(sub(r"\s+$", "a  \r\nb\t\r\n", ""), "a\r\nb", "\\s takes line breaks too, as everywhere");
    }

    #[test]
    fn bad_patterns() {
        for p in ["(", "a)", "[a", "*a", "a**", "a{3,2}", r"\q", "a\\", "(?=a)", "[z-a]", "a{2000}", r"\x4"] {
            assert!(compile(&u(p), true, false).is_err(), "{p} should be refused");
        }
        let deep = "(".repeat(100) + "a" + &")".repeat(100);
        assert!(compile(&u(&deep), true, false).is_err());
        assert!(compile(&u("((a{1000}){1000}){1000}"), true, false).is_err(), "too big a program is refused");
        assert!(compile(&u(""), true, false).is_ok());
    }

    #[test]
    fn no_pattern_takes_for_ever() {
        // each of these makes a matcher that tries one way after another take years
        let t = u(&("a".repeat(3000) + "!"));
        for p in ["(a*)*b", "(a+)+$", "(a|aa)+$", "(a|a)*b", "(.*)*x", "a*a*a*a*a*b"] {
            let re = compile(&u(p), true, false).unwrap();
            let mut caps = Vec::new();
            assert_eq!(re.find(&mut Vm::new(), &t, 0, &mut caps), None, "{p}");
        }
        assert_eq!(all("(a*)*", "aa!"), ["aa", "", ""]);
    }

    #[test]
    fn any_text_is_safe() {
        let pats = ["", "a", ".", "x*", "^", "$", r"\b", r"\n", "[^a]", "(a|)+", r"\s*$", "(?:)*", "a{0,3}b?"];
        let texts = ["", "\r", "\n", "\r\n", "a\r", "\r\na", "\u{1F600}", "a\r\n\r\nb", "\n\r"];
        for p in pats {
            for t in texts {
                let mut t16 = u(t);
                t16.push(0xD83D); // half a pair at the end
                let re = compile(&u(p), false, false).unwrap();
                let (mut vm, mut caps, mut i, mut n) = (Vm::new(), Vec::new(), 0, 0);
                while let Some(m) = re.find(&mut vm, &t16, i, &mut caps) {
                    assert!(m.0 <= m.1 && m.1 <= t16.len() && m.0 >= i, "{p:?} on {t:?}: {m:?} from {i}");
                    for at in [m.0, m.1] {
                        assert!(!(at > 0 && at < t16.len() && t16[at - 1] == CR && t16[at] == LF), "{p:?} on {t:?}: inside a line break");
                    }
                    i = after(&t16, m);
                    n += 1;
                    assert!(n < 100, "{p:?} on {t:?} goes on for ever");
                    if i > t16.len() {
                        break;
                    }
                }
            }
        }
    }
}
