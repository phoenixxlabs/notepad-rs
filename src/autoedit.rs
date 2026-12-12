//! Typing help for code: JSON, JSON Lines, SQL, HTML, CSS, JavaScript, Python, PowerShell, batch
//! files, YAML, TOML and every language of src/code.rs (never plain text, Markdown or a log). A note
//! without a name gets it once its language has been worked out from its text (src/detect.rs).
//!
//! - Quotes and brackets close themselves: `"name": [` gives `"name": [|]`. Typing the closer steps
//!   over the one that was added for you, and Backspace between the two removes both. A closer you
//!   typed yourself is never stepped over. Nothing is paired inside a string or a comment.
//! - With text selected, a quote or bracket wraps the selection instead of replacing it.
//! - Enter keeps the line's indent, adds a step after an opening bracket (or an HTML opening tag), and
//!   puts the closer on its own line when you press it between a pair. A line left holding only
//!   indentation is emptied.
//! - A closing bracket typed at the start of an indented line steps back one level.
//! - Tab inserts spaces up to the next indent stop; Tab / Shift+Tab over several lines indents or
//!   outdents them; Backspace in leading spaces goes back one stop. JSON is always indented with
//!   spaces; other files keep the indent they already use (tabs or a number of spaces).
//! - JSON commas: a value started where another member or element follows gets its comma after it
//!   (`"new": [|],` before `"next": ...`), and a key or element started after one that has no comma
//!   gets one there. Typing `,` steps over a comma that was added for you, Enter carries it to the end
//!   of the line, and Backspace that empties the new value takes its commas away again.
//!
//! Memory: the text is read in place and each insertion is built in a stack buffer. The only heap use
//! is while wrapping or re-indenting a selection too big for that buffer: one buffer the size of the
//! selection, freed as soon as the edit is made. Every edit goes through the normal undo recording,
//! the journal and autosave, as typing does.

use crate::syntax::{self, Lang};
use crate::undo::Kind;
use crate::*;

const CR: u16 = 13;
const LF: u16 = 10;
const SP: u16 = 32;
const TAB: u16 = 9;
const BS: u16 = 8;
const QUOTE: u16 = 0x22;
const COMMA: u16 = 0x2C;
const COLON: u16 = 0x3A;
/// In the waiting list: a comma that was added together with the space after it.
const COMMA_SP: u16 = 0xFFFF;
const BUF: usize = 512;
/// Longest line (UTF-16 units) the helpers will read on a keystroke. Past it they stay out of the way.
const SCAN: usize = 64 * 1024;

/// Closers (and JSON commas) typed for you, innermost last: typing one of these steps over it.
pub struct State {
    sid: u64,
    n: usize,
    at: [(usize, u16); 32],
    /// A comma added before the item being typed: (where the comma is, where the item starts). Taken
    /// away again if Backspace empties the item.
    lead: Option<(usize, usize)>,
}

impl State {
    pub const fn new() -> Self {
        State { sid: 0, n: 0, at: [(0, 0); 32], lead: None }
    }
}

/// Something other than typing changed the text or moved the caret: nothing is waiting any more.
pub fn forget() {
    let s = &mut app().ac;
    s.n = 0;
    s.lead = None;
}

fn st() -> &'static mut State {
    &mut app().ac
}

/// Text in [start, end) was replaced by `len` units: move the waiting closers after it, drop any inside.
fn edited(start: usize, end: usize, len: usize) {
    let s = st();
    if s.lead.is_some_and(|(_, item)| start < item) {
        s.lead = None;
    }
    let mut k = 0;
    for j in 0..s.n {
        let (p, c) = s.at[j];
        if p >= start && p < end {
            continue;
        }
        s.at[k] = (if p >= end { p - (end - start) + len } else { p }, c);
        k += 1;
    }
    s.n = k;
}

fn waiting(pos: usize, c: u16) -> bool {
    let s = st();
    s.n > 0 && s.at[s.n - 1] == (pos, c)
}

/// The comma added for you at `pos`, if one is waiting there: Some(true) when a space came with it.
fn auto_comma(pos: usize) -> Option<bool> {
    let s = st();
    s.at[..s.n].iter().rev().find(|e| e.0 == pos && matches!(e.1, COMMA | COMMA_SP)).map(|e| e.1 == COMMA_SP)
}

/// A closer was put at `pos` for the user: typing it steps over it.
pub fn expect(pos: usize, c: u16) {
    wait(pos, c);
}

/// Is the end of `line` in code, not in a string or a comment?
pub fn in_code(line: &[u16], l: Lang) -> bool {
    context(line, l) == Ctx::Code
}

fn wait(pos: usize, c: u16) {
    let s = st();
    if s.n == s.at.len() {
        s.at.copy_within(1.., 0);
        s.n -= 1;
    }
    s.at[s.n] = (pos, c);
    s.n += 1;
}

/// A short piece of text on the stack.
struct Buf {
    b: [u16; BUF],
    n: usize,
}

impl Buf {
    fn new() -> Self {
        Buf { b: [0; BUF], n: 0 }
    }
    /// Append, always leaving room for the NUL that EM_REPLACESEL needs (the buffer starts zeroed).
    fn push(&mut self, s: &[u16]) -> bool {
        if self.n + s.len() >= BUF {
            return false;
        }
        self.b[self.n..self.n + s.len()].copy_from_slice(s);
        self.n += s.len();
        true
    }
    fn fill(&mut self, c: u16, k: usize) -> bool {
        if self.n + k >= BUF {
            return false;
        }
        self.b[self.n..self.n + k].fill(c);
        self.n += k;
        true
    }
    fn text(&self) -> &[u16] {
        &self.b[..self.n]
    }
}

/// Replace [s, e) with `t` (short) as one recorded edit, exactly as if it had been typed.
pub fn put(h: HWND, s: usize, e: usize, t: &[u16], kind: Kind) {
    let mut z = Buf::new();
    if z.push(t) {
        put_z(h, s, e, z.b.as_ptr(), t.len(), kind);
    } else {
        put_vec(h, s, e, t.to_vec(), kind);
    }
}

/// Replace [s, e) with `v`; the buffer is freed as soon as the edit is made.
pub fn put_vec(h: HWND, s: usize, e: usize, mut v: Vec<u16>, kind: Kind) {
    let n = v.len();
    v.push(0);
    put_z(h, s, e, v.as_ptr(), n, kind);
}

/// `p` points at `n` units followed by a NUL. Undo puts the caret (or selection) back where it was,
/// even when the edit replaced more than that.
fn put_z(h: HWND, s: usize, e: usize, p: *const u16, n: usize, kind: Kind) {
    let user = get_sel();
    let depth = cur_doc().hist.depth();
    sm(h, EM_SETSEL, s, e as isize);
    unsafe { crate::recorded(h, EM_REPLACESEL, 1, p as isize, kind) };
    if (s, e) != user && cur_doc().hist.depth() > depth {
        cur_doc().hist.set_newest_sel(user);
    }
    edited(s, e, n);
}

pub fn caret(h: HWND, p: usize) {
    sm(h, EM_SETSEL, p, p as isize);
}

/// The tab's language, if typing help applies to it. A file whose extension says it is plain text
/// (.txt, .log, ...) never gets it, even when its content looks like code.
pub fn code_lang() -> Option<Lang> {
    let d = cur_doc();
    if d.lang == 0 && !d.path.is_empty() && syntax::from_path(&d.path) == Lang::Plain {
        return None;
    }
    let l = syntax::lang_of(app().cur);
    matches!(
        l,
        Lang::Json
            | Lang::Jsonl
            | Lang::Sql
            | Lang::Html
            | Lang::Css
            | Lang::Js
            | Lang::Python
            | Lang::PowerShell
            | Lang::Batch
            | Lang::Yaml
            | Lang::Toml
            | Lang::Code(_)
    )
    .then_some(l)
}

/// The name of a language of src/code.rs ("" for the others).
fn code_name(l: Lang) -> &'static str {
    match l {
        Lang::Code(i) => crate::code::PROFILES.get(i as usize).map_or("", |p| p.name),
        _ => "",
    }
}

fn closer(o: u16) -> Option<u16> {
    match o {
        0x7B => Some(0x7D), // { }
        0x5B => Some(0x5D), // [ ]
        0x28 => Some(0x29), // ( )
        _ => None,
    }
}

fn opener(c: u16) -> Option<u16> {
    match c {
        0x7D => Some(0x7B),
        0x5D => Some(0x5B),
        0x29 => Some(0x28),
        _ => None,
    }
}

/// The quotes and brackets that close themselves in `l`.
fn pairs(l: Lang) -> &'static [u8] {
    match l {
        Lang::Json | Lang::Jsonl => b"\"{[",
        Lang::Sql => b"'\"(",
        Lang::Html => b"\"'",
        Lang::Css => b"\"'{[(",
        Lang::Js => b"\"'`{[(",
        Lang::Batch => b"\"(",
        Lang::Yaml | Lang::Toml => b"\"'{[",
        Lang::Code(_) => match code_name(l) {
            // `'a` is a lifetime, `x'` a name
            "Rust" | "Haskell" => b"\"{[(",
            // a backtick opens a string or a command
            "Go" | "Kotlin" | "Scala" | "Shell" | "Ruby" | "Perl" | "R" => b"\"'`{[(",
            "Makefile" | "Dockerfile" | "CMake" => b"\"{[(",
            _ => b"\"'{[(",
        },
        // (PowerShell's backtick is its escape character)
        _ => b"\"'{[(",
    }
}

/// The characters that open and close a string in `l`.
fn quotes(l: Lang) -> &'static [u8] {
    match l {
        Lang::Json | Lang::Jsonl => b"\"",
        Lang::Sql | Lang::Js => b"'\"`",
        Lang::Batch => b"\"",
        Lang::Code(_) => match code_name(l) {
            "Rust" | "Haskell" | "Makefile" | "Dockerfile" | "CMake" => b"\"",
            "Go" | "Kotlin" | "Scala" | "Shell" | "Ruby" | "Perl" | "R" => b"'\"`",
            _ => b"'\"",
        },
        _ => b"'\"",
    }
}

/// Does a comment that runs to the end of the line start at `i`?
fn line_comment(line: &[u16], i: usize, l: Lang) -> bool {
    let at = |w: &str| w.bytes().enumerate().all(|(k, b)| line.get(i + k) == Some(&(b as u16)));
    // `#` only where a word could start: `${#x}` and `$#` are not comments
    let hash = || at("#") && (i == 0 || is_blank(line[i - 1]));
    match l {
        Lang::Js => at("//"),
        Lang::Sql => at("--"),
        Lang::Python | Lang::PowerShell | Lang::Yaml | Lang::Toml => hash(),
        Lang::Code(n) => {
            crate::code::PROFILES.get(n as usize).is_some_and(|p| p.line.iter().any(|w| if *w == "#" { hash() } else { at(w) }))
        }
        _ => false,
    }
}

/// Does `l` write comments as `/* ... */`?
fn block_comments(l: Lang) -> bool {
    match l {
        Lang::Js | Lang::Css | Lang::Sql => true,
        Lang::Code(n) => crate::code::PROFILES.get(n as usize).is_some_and(|p| p.block.iter().any(|b| b.0 == "/*")),
        _ => false,
    }
}

/// The indent step of `l` when the text shows none: a tab, or a number of spaces.
fn default_unit(l: Lang) -> (u16, usize) {
    match l {
        Lang::Python | Lang::PowerShell | Lang::Batch => (SP, 4),
        Lang::Code(n) => match crate::code::PROFILES.get(n as usize).map_or(2, |p| p.indent) {
            0 => (TAB, 1),
            k => (SP, k as usize),
        },
        _ => (SP, 2),
    }
}

fn is_word(c: u16) -> bool {
    c == b'_' as u16 || char::from_u32(c as u32).is_some_and(char::is_alphanumeric)
}

fn is_blank(c: u16) -> bool {
    c == SP || c == TAB
}

pub fn line_start(s: &[u16], pos: usize) -> usize {
    s[..pos].iter().rposition(|&c| c == LF).map_or(0, |i| i + 1)
}

fn line_end(s: &[u16], pos: usize) -> usize {
    s[pos..].iter().position(|&c| c == CR || c == LF).map_or(s.len(), |i| pos + i)
}

/// The document's indent step: whatever its first indented line uses (a tab, or 2 or 4 spaces), else
/// two spaces (what Format document writes). JSON is always indented with spaces.
pub fn unit(s: &[u16], l: Lang) -> (u16, usize) {
    let s = &s[..s.len().min(SCAN)];
    let json = matches!(l, Lang::Json | Lang::Jsonl);
    let mut at = 0;
    for _ in 0..400 {
        if at >= s.len() {
            break;
        }
        let end = s[at..].iter().position(|&c| c == LF).map_or(s.len(), |i| at + i);
        let line = &s[at..end];
        if line.first() == Some(&TAB) && line.len() > 1 && !json {
            return (TAB, 1);
        }
        let n = line.iter().take_while(|&&c| c == SP).count();
        if n > 0 && n < line.len() && !matches!(line[n], CR | 0x2A) {
            if n % 4 == 0 {
                return (SP, 4);
            }
            if n % 2 == 0 {
                return (SP, 2);
            }
        }
        at = end + 1;
    }
    default_unit(l)
}

/// Visual column of the end of `line` (tabs advance to the next stop of `un`).
fn column(line: &[u16], un: usize) -> usize {
    line.iter().fold(0, |col, &c| if c == TAB { col + un - col % un } else { col + 1 })
}

#[derive(PartialEq)]
enum Ctx {
    Code,
    Str(u16),
    Comment,
    /// The line is too long to read on a keystroke.
    Unknown,
}

/// Where the caret is, reading the line up to it: in code, in a string, or in a comment. Strings and
/// block comments that began on an earlier line aren't seen; inside one, at worst a pair is added that
/// a single Backspace removes.
fn context(line: &[u16], l: Lang) -> Ctx {
    if line.len() > SCAN {
        return Ctx::Unknown;
    }
    let mut line = line;
    if l == Lang::Html {
        // Only inside a tag do quotes delimit anything; text between tags is prose.
        let lt = line.iter().rposition(|&c| c == b'<' as u16);
        let gt = line.iter().rposition(|&c| c == b'>' as u16);
        match (lt, gt) {
            (Some(a), b) if b.is_none_or(|b| b < a) => line = &line[a..],
            _ => return Ctx::Code,
        }
    }
    let q_set = quotes(l);
    let backslash = l != Lang::Sql;
    let blocks = block_comments(l);
    let (mut i, mut q, mut block) = (0, 0u16, false);
    while i < line.len() {
        let c = line[i];
        let n = line.get(i + 1).copied().unwrap_or(0);
        if block {
            if c == b'*' as u16 && n == b'/' as u16 {
                block = false;
                i += 1;
            }
        } else if q != 0 {
            if backslash && c == b'\\' as u16 {
                i += 1;
            } else if c == q {
                if !backslash && n == q {
                    i += 1; // '' inside a SQL string
                } else {
                    q = 0;
                }
            }
        } else if line_comment(line, i, l) {
            return Ctx::Comment;
        } else if blocks && c == b'/' as u16 && n == b'*' as u16 {
            block = true;
            i += 1;
        } else if c < 128 && q_set.contains(&(c as u8)) {
            q = c;
        }
        i += 1;
    }
    if block {
        Ctx::Comment
    } else if q != 0 {
        Ctx::Str(q)
    } else {
        Ctx::Code
    }
}

/// Does `before` end with an HTML opening tag whose element needs closing?
fn html_open_tag(before: &[u16]) -> bool {
    if before.last() != Some(&(b'>' as u16)) {
        return false;
    }
    let Some(lt) = before.iter().rposition(|&c| c == b'<' as u16) else { return false };
    let tag = &before[lt + 1..before.len() - 1];
    if !tag.first().is_some_and(|&c| c < 128 && (c as u8).is_ascii_alphabetic()) || tag.last() == Some(&(b'/' as u16)) {
        return false;
    }
    let name = tag.iter().take_while(|&&c| c < 128 && ((c as u8).is_ascii_alphanumeric() || c == b'-' as u16)).count();
    !crate::format::html_void(&tag[..name])
}

// ------------------------------------------------------------------ JSON commas
//
// Everything here reads a few tokens either side of the caret, in place. JSON strings never span
// lines, so a string is always found within its line; JSON Lines never looks past the current line.

fn is_json(l: Lang) -> bool {
    matches!(l, Lang::Json | Lang::Jsonl)
}

fn is_ws(c: u16) -> bool {
    matches!(c, SP | TAB | CR | LF)
}

fn is_digit(c: u16) -> bool {
    (0x30..=0x39).contains(&c)
}

/// Can a JSON value start with `c`: a string, object, array, number, true, false or null?
fn value_start(c: u16) -> bool {
    matches!(c, QUOTE | 0x7B | 0x5B | 0x2D | 0x74 | 0x66 | 0x6E) || is_digit(c)
}

fn prev_sig(s: &[u16], pos: usize, floor: usize) -> Option<usize> {
    (floor..pos).rev().find(|&i| !is_ws(s[i]))
}

fn next_sig(s: &[u16], pos: usize, ceil: usize) -> Option<usize> {
    (pos..ceil).find(|&i| !is_ws(s[i]))
}

/// The opening quote of the string whose closing quote is at `q`.
fn string_open(s: &[u16], q: usize) -> Option<usize> {
    let mut i = q;
    while i > 0 {
        i -= 1;
        match s[i] {
            CR | LF => return None,
            QUOTE if s[..i].iter().rev().take_while(|&&c| c == b'\\' as u16).count() % 2 == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

/// Just past the closing quote of the string that opens at `q`.
fn string_close(s: &[u16], q: usize, ceil: usize) -> Option<usize> {
    let mut i = q + 1;
    while i < ceil {
        match s[i] {
            CR | LF => return None,
            0x5C => i += 1,
            QUOTE => return Some(i + 1),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Is the string opening at `q` a key (a colon follows it)?
fn is_key(s: &[u16], q: usize, ceil: usize) -> bool {
    string_close(s, q, ceil).and_then(|e| next_sig(s, e, ceil)).is_some_and(|j| s[j] == COLON)
}

/// Does a number, true, false or null end at `p`?
fn literal_ends(s: &[u16], p: usize, floor: usize) -> bool {
    let tok = |c: u16| c < 128 && ((c as u8).is_ascii_alphanumeric() || matches!(c as u8, b'.' | b'-' | b'+'));
    let mut a = p + 1;
    while a > floor && tok(s[a - 1]) {
        a -= 1;
    }
    let w = &s[a..=p];
    let is = |lit: &[u8]| w.len() == lit.len() && w.iter().zip(lit).all(|(&x, &y)| x == y as u16);
    is(b"true") || is(b"false") || is(b"null") || is_digit(w[0]) || (w[0] == 0x2D && w.len() > 1 && is_digit(w[1]))
}

/// The bracket directly around `pos`, `{` or `[`. What follows says it when the text goes on (a key
/// means an object; another value, an array; or the closing bracket itself); otherwise walk back to
/// the bracket that is still open.
fn container(s: &[u16], pos: usize, floor: usize, ceil: usize) -> Option<u16> {
    if let Some(j) = next_sig(s, pos, ceil) {
        match s[j] {
            0x7D => return Some(0x7B),
            0x5D => return Some(0x5B),
            QUOTE => return Some(if is_key(s, j, ceil) { 0x7B } else { 0x5B }),
            c if value_start(c) => return Some(0x5B),
            _ => {}
        }
    }
    let mut depth = 0usize;
    let mut i = pos;
    while i > floor {
        i -= 1;
        match s[i] {
            QUOTE => i = string_open(s, i)?,
            0x7D | 0x5D => depth += 1,
            0x7B | 0x5B if depth == 0 => return Some(s[i]),
            0x7B | 0x5B => depth -= 1,
            _ => {}
        }
    }
    None // the top level, where values take no commas, or too far back to tell
}

/// The commas a new key or value needs when its first character, `c`, is typed at `pos`.
#[derive(Clone, Copy, Default)]
struct Plan {
    /// A comma goes here, right after the previous value, which has none.
    before: Option<usize>,
    /// After the new value: COMMA, or COMMA_SP when the next item is right against the caret.
    after: u16,
    /// A key typed right against the next key: pairing its quotes is safe (the comma comes with the value).
    key_room: bool,
}

fn plan(s: &[u16], pos: usize, l: Lang, c: u16) -> Plan {
    let none = Plan::default();
    let (floor, ceil) =
        if l == Lang::Jsonl { (line_start(s, pos), line_end(s, pos)) } else { (pos.saturating_sub(SCAN), (pos + SCAN).min(s.len())) };
    let Some(p) = prev_sig(s, pos, floor) else { return none };
    let mut before = None;
    // What goes at `pos`: an object's value (Some(true)), an array element (Some(false)), or a key (None).
    let slot = match s[p] {
        COLON => Some(true),
        0x5B => Some(false),
        0x7B => None,
        COMMA => match container(s, pos, floor, ceil) {
            Some(0x5B) => Some(false),
            Some(_) => None,
            None => return none,
        },
        pc => {
            // Right after a complete value that has no comma (typing against it is still that value).
            if p + 1 == pos {
                return none;
            }
            let complete = match pc {
                0x7D | 0x5D => true,
                QUOTE => match string_open(s, p).and_then(|o| prev_sig(s, o, floor)).map(|i| s[i]) {
                    Some(0x7B) => false, // a key, still waiting for its colon
                    Some(COMMA) => container(s, pos, floor, ceil) == Some(0x5B),
                    Some(_) => true,
                    None => false,
                },
                _ => literal_ends(s, p, floor),
            };
            if !complete {
                return none;
            }
            before = Some(p + 1);
            match container(s, pos, floor, ceil) {
                Some(0x5B) => Some(false),
                Some(_) => None,
                None => return none,
            }
        }
    };
    match slot {
        None if c != QUOTE => return none,
        Some(_) if !value_start(c) => return none,
        _ => {}
    }
    let next = next_sig(s, pos, ceil);
    let mut after = 0;
    let mut key_room = false;
    if let Some(j) = next {
        let key_next = s[j] == QUOTE && is_key(s, j, ceil);
        match slot {
            Some(obj) if (obj && key_next) || (!obj && value_start(s[j])) => after = if j == pos { COMMA_SP } else { COMMA },
            None => key_room = j == pos && key_next,
            _ => {}
        }
    }
    Plan { before, after, key_room }
}

/// Build `[, + the blanks up to pos]` + `item` + `[the comma after]` into `b`, for an edit from the
/// returned position to `pos`. Returns that position and where in `b` the item starts.
fn with_commas(b: &mut Buf, s: &[u16], pos: usize, pl: &Plan, item: &[u16]) -> Option<(usize, usize)> {
    let from = match pl.before {
        Some(at) if b.push(&[COMMA]) && b.push(&s[at..pos]) => at,
        _ => {
            b.n = 0;
            pos
        }
    };
    let at = b.n;
    let tail: &[u16] = match pl.after {
        COMMA => &[COMMA],
        COMMA_SP => &[COMMA, SP],
        _ => &[],
    };
    (b.push(item) && b.push(tail)).then_some((from, at))
}

/// Remember the commas `with_commas` added: the one after waits to be stepped over, the one before is
/// taken away if the item is deleted.
fn note_commas(pl: &Plan, from: usize, item_at: usize, comma_at: usize) {
    if pl.after != 0 {
        wait(comma_at, pl.after);
    }
    if from < item_at && pl.before.is_some() {
        st().lead = Some((from, item_at));
    }
}

/// One typed character. Returns true when it was handled here (the EDIT never sees it).
pub fn on_char(h: HWND, c: u16) -> bool {
    let (ss, se) = get_sel();
    {
        let s = st();
        let sid = cur_doc().sid;
        if s.sid != sid {
            *s = State::new();
            s.sid = sid;
        }
        while s.n > 0 && s.at[s.n - 1].0 < ss {
            s.n -= 1; // the caret has moved past it
        }
        if s.lead.is_some_and(|(_, item)| ss < item) {
            s.lead = None;
        }
    }
    // Only these keys can do anything here, so other letters never even look up the language. The
    // digits, '-', 't', 'f', 'n' and ',' matter only in JSON, where they start or end a value.
    let relevant = matches!(c, BS | TAB | CR) || (c < 128 && b"\"'`{[()]},-tfn0123456789>/".contains(&(c as u8)));
    if app().tag_pair.is_some() && crate::markup::rename(h, c, ss, se) {
        return true;
    }
    let handled = relevant
        && code_lang().is_some_and(|l| match c {
            0x3E if l == Lang::Html && ss == se => crate::markup::close_tag(h, ss),
            0x2F if l == Lang::Html && ss == se => crate::markup::finish_tag(h, ss),
            CR => enter(h, l, ss, se),
            TAB => {
                (l == Lang::Html && ss == se && unsafe { GetKeyState(VK_SHIFT as i32) } >= 0 && crate::emmet::expand(h, ss))
                    || tab(h, l, ss, se)
            }
            BS => ss == se && backspace(h, l, ss),
            _ if ss != se => pairs(l).contains(&(c as u8)) && wrap(h, c, ss, se),
            0x7D | 0x5D | 0x29 => close(h, l, c, ss),
            _ if pairs(l).contains(&(c as u8)) => open(h, l, c, ss),
            COMMA => is_json(l) && comma(h, ss),
            _ => is_json(l) && scalar(h, l, c, ss),
        });
    if !handled {
        // The EDIT will make the edit: keep the waiting closers in step with it.
        match c {
            BS if ss == se => {
                if ss > 0 {
                    edited(ss - 1, ss, 0);
                }
            }
            BS => edited(ss, se, 0),
            CR | LF => edited(ss, se, 2),
            c if c >= 0x20 || c == TAB => edited(ss, se, 1),
            _ => {}
        }
    }
    handled
}

fn enter(h: HWND, l: Lang, ss: usize, se: usize) -> bool {
    let mut b = Buf::new();
    let (start, at, end) = {
        let t = Text::get(h);
        let s = t.s();
        if se > s.len() {
            return false;
        }
        let ls = line_start(s, ss);
        if ss - ls > SCAN {
            return false;
        }
        let line = &s[ls..ss];
        let ind = line.iter().take_while(|&&c| is_blank(c)).count();
        let indent = &line[..ind];
        let mut body = &line[ind..];
        while body.last().is_some_and(|&c| is_blank(c)) {
            body = &body[..body.len() - 1];
        }
        let le = line_end(s, se);
        let rest = &s[se..le];
        let next = rest.iter().copied().find(|&c| !is_blank(c));
        let (open, split) = match body.last().copied().and_then(closer) {
            Some(cl) => (true, next == Some(cl)),
            None if l == Lang::Html && html_open_tag(body) => (true, rest.starts_with(&[b'<' as u16, b'/' as u16])),
            // `def f():` and `key:` open a block that is told by its indent alone
            None if matches!(l, Lang::Python | Lang::Yaml) && body.last() == Some(&COLON) && context(line, l) == Ctx::Code => (true, false),
            None => (false, false),
        };
        // In JSON, a comma right after the caret belongs to the value before it: it stays on this line,
        // and the blanks after it don't start the next one.
        let carry = is_json(l) && ss == se && rest.first() == Some(&COMMA) && context(line, l) == Ctx::Code;
        let eat = if carry { 1 + rest[1..].iter().take_while(|&&c| is_blank(c)).count() } else { 0 };
        // Blanks just before the caret would be left as trailing whitespace: drop them.
        let start = if body.is_empty() { ls } else { ls + ind + body.len() };
        if !open && !carry && indent.is_empty() && start == ss {
            return false; // a plain line break, exactly what the EDIT does
        }
        let (uc, un) = unit(s, l);
        let ok = (!carry || b.push(&[COMMA])) && b.push(&[CR, LF]) && b.push(indent) && (!open || b.fill(uc, un));
        let at = b.n;
        if !ok || (split && !(b.push(&[CR, LF]) && b.push(indent))) {
            return false;
        }
        (start, at, se + eat)
    };
    put(h, start, end, b.text(), Kind::Type);
    caret(h, start + at);
    true
}

fn tab(h: HWND, l: Lang, ss: usize, se: usize) -> bool {
    let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
    let t = Text::get(h);
    let s = t.s();
    if se > s.len() {
        return false;
    }
    let (uc, un) = unit(s, l);
    let ls = line_start(s, ss);
    let multi = s[ss..se].contains(&LF);
    if !multi && !shift {
        if uc == TAB || ss - ls > SCAN {
            return false; // the EDIT types the tab
        }
        // Spaces up to the next indent stop (replacing any selection, as Tab does).
        let col = column(&s[ls..ss], un);
        let k = un - col % un;
        drop(t);
        let mut b = Buf::new();
        b.fill(SP, k);
        put(h, ss, se, b.text(), Kind::Type);
        return true;
    }
    // Indent or outdent every line the selection touches, as one undo step.
    let last = if se > ss && s[se - 1] == LF { se - 1 } else { se };
    let le = line_end(s, last);
    let block = &s[ls..le];
    let mut out: Vec<u16> = Vec::new();
    let mut first_delta = 0isize;
    let mut i = 0;
    loop {
        let e = block[i..].iter().position(|&c| c == LF).map_or(block.len(), |k| i + k);
        let line = &block[i..e];
        let delta = if shift {
            let n = if line.first() == Some(&TAB) { 1 } else { line.iter().take(un).take_while(|&&c| c == SP).count() };
            out.extend_from_slice(&line[n..]);
            -(n as isize)
        } else if line.iter().all(|&c| c == CR) {
            out.extend_from_slice(line); // leave empty lines empty
            0
        } else {
            out.extend(core::iter::repeat_n(uc, un));
            out.extend_from_slice(line);
            un as isize
        };
        if i == 0 {
            first_delta = delta;
        }
        if e >= block.len() {
            break;
        }
        out.push(LF);
        i = e + 1;
    }
    let same = out[..] == *block;
    drop(t);
    if same {
        return true;
    }
    forget();
    let n = out.len();
    put_vec(h, ls, le, out, Kind::Other);
    if multi {
        sm(h, EM_SETSEL, ls, (ls + n) as isize);
    } else {
        let mv = |p: usize| (p as isize + first_delta).max(ls as isize) as usize;
        sm(h, EM_SETSEL, mv(ss), mv(se) as isize);
    }
    true
}

fn backspace(h: HWND, l: Lang, ss: usize) -> bool {
    let mut b = Buf::new();
    let (from, to) = {
        let t = Text::get(h);
        let s = t.s();
        if ss == 0 || ss > s.len() {
            return false;
        }
        let p = s[ss - 1];
        let ls = line_start(s, ss);
        let line = &s[ls..ss];
        let (uc, un) = unit(s, l);
        let (mut from, mut to, mut ours) = if let Some(&n) = s.get(ss)
            && waiting(ss, n)
            && (opener(n) == Some(p) || p == n)
        {
            (ss - 1, ss + 1, true) // an empty pair that was closed for you: remove both
        } else if uc == SP && line.len() >= 2 && line.len() <= SCAN && line.iter().all(|&c| c == SP) {
            let k = match line.len() % un {
                0 => un,
                k => k,
            };
            (ss - k, ss, true) // back one indent stop
        } else {
            // What the EDIT would delete: one character (both halves of a surrogate pair).
            let two = ss >= 2 && (0xDC00..0xE000).contains(&p) && (0xD800..0xDC00).contains(&s[ss - 2]);
            (ss - if two { 2 } else { 1 }, ss, false)
        };
        if is_json(l) && !is_ws(s[from]) {
            // That empties the value: the comma added after it goes too ...
            let empty = from == 0 || matches!(s[from - 1], SP | TAB | CR | LF | COLON | COMMA | 0x5B | 0x7B);
            if empty
                && s.get(to) == Some(&COMMA)
                && let Some(sp) = auto_comma(to)
            {
                to += if sp && s.get(to + 1) == Some(&SP) { 2 } else { 1 };
                ours = true;
            }
            // ... and so does the one added before it, if nothing else is left of the item.
            if let Some((cm, item)) = st().lead
                && from == item
                && s.get(cm) == Some(&COMMA)
                && s[to..line_end(s, to)].iter().find(|&&c| !is_blank(c)).is_none_or(|&c| c == 0x7D || c == 0x5D)
                && b.push(&s[cm + 1..from])
            {
                from = cm; // keep the line break and indent that were between them
                ours = true;
            }
        }
        if !ours {
            return false;
        }
        (from, to)
    };
    put(h, from, to, b.text(), Kind::Back);
    true
}

fn close(h: HWND, l: Lang, c: u16, ss: usize) -> bool {
    let mut b = Buf::new();
    let ls = {
        let t = Text::get(h);
        let s = t.s();
        if ss > s.len() {
            return false;
        }
        if s.get(ss) == Some(&c) && waiting(ss, c) {
            drop(t);
            st().n -= 1;
            caret(h, ss + 1); // step over the closer that was added for you
            return true;
        }
        let ls = line_start(s, ss);
        let line = &s[ls..ss];
        if line.is_empty() || line.len() > SCAN || !line.iter().all(|&c| is_blank(c)) {
            return false;
        }
        // A closer that starts a line steps back one indent.
        let (uc, un) = unit(s, l);
        let keep = if line.last() == Some(&TAB) && uc == TAB {
            line.len() - 1
        } else {
            line.len() - line.iter().rev().take(un).take_while(|&&c| c == SP).count()
        };
        if !(b.push(&line[..keep]) && b.push(&[c])) {
            return false;
        }
        ls
    };
    put(h, ls, ss, b.text(), Kind::Type);
    true
}

fn open(h: HWND, l: Lang, c: u16, ss: usize) -> bool {
    let close = closer(c).unwrap_or(c);
    let quote = close == c;
    let mut b = Buf::new();
    let (pl, from, at) = {
        let t = Text::get(h);
        let s = t.s();
        if ss > s.len() {
            return false;
        }
        let next = s.get(ss).copied();
        if quote && next == Some(c) && waiting(ss, c) {
            drop(t);
            st().n -= 1;
            caret(h, ss + 1); // step over the closing quote that was added for you
            return true;
        }
        let ls = line_start(s, ss);
        if context(&s[ls..ss], l) != Ctx::Code {
            return false; // in a string or a comment: type it as it is
        }
        let prev = if ss > ls { Some(s[ss - 1]) } else { None };
        if quote {
            if prev.is_some_and(|p| is_word(p) || p == c || p == b'\\' as u16) {
                return false; // an apostrophe in a word, an escape, or a doubled quote
            }
            if l == Lang::Html && prev != Some(b'=' as u16) {
                return false; // in HTML, quotes pair only for an attribute value
            }
        }
        let pl = if is_json(l) { plan(s, ss, l, c) } else { Plan::default() };
        // Pair only where nothing would end up inside: before a space, the line end, or a closer; in
        // JSON also right against the next item, which the new one is kept apart from.
        let free = next.is_none_or(|n| n == CR || n == LF || is_blank(n) || (n < 128 && b",;:)]}>".contains(&(n as u8))))
            || pl.after == COMMA_SP
            || pl.key_room;
        if !free {
            return false;
        }
        let Some((from, at)) = with_commas(&mut b, s, ss, &pl, &[c, close]) else { return false };
        (pl, from, at)
    };
    put(h, from, ss, b.text(), Kind::Type);
    let inside = from + at + 1;
    caret(h, inside);
    note_commas(&pl, from, from + at, inside + 1);
    wait(inside, close);
    true
}

/// The first character of a JSON number, true, false or null: add the commas the new value needs.
fn scalar(h: HWND, l: Lang, c: u16, ss: usize) -> bool {
    if !value_start(c) || matches!(c, QUOTE | 0x7B | 0x5B) {
        return false;
    }
    let mut b = Buf::new();
    let (pl, from, at) = {
        let t = Text::get(h);
        let s = t.s();
        if ss > s.len() {
            return false;
        }
        // Only where a value starts: never in the middle of a word or a number.
        let prev_ok = ss == 0 || matches!(s[ss - 1], SP | TAB | CR | LF | COLON | COMMA | 0x5B);
        let next_ok = s.get(ss).is_none_or(|&n| is_ws(n) || matches!(n, COMMA | 0x7D | 0x5D | QUOTE | 0x7B | 0x5B));
        if !prev_ok || !next_ok || context(&s[line_start(s, ss)..ss], l) != Ctx::Code {
            return false;
        }
        let pl = plan(s, ss, l, c);
        if pl.before.is_none() && pl.after == 0 {
            return false; // nothing to add: the EDIT types it
        }
        let Some((from, at)) = with_commas(&mut b, s, ss, &pl, &[c]) else { return false };
        (pl, from, at)
    };
    put(h, from, ss, b.text(), Kind::Type);
    let end = from + at + 1;
    caret(h, end);
    note_commas(&pl, from, from + at, end);
    true
}

/// `,` typed where a comma was added for you: step over it (and the space that came with it).
fn comma(h: HWND, ss: usize) -> bool {
    let step = {
        let t = Text::get(h);
        let s = t.s();
        if s.get(ss) != Some(&COMMA) {
            return false;
        }
        match auto_comma(ss) {
            None => return false,
            Some(sp) => 1 + usize::from(sp && s.get(ss + 1) == Some(&SP)),
        }
    };
    let s = st();
    s.n = s.at[..s.n].iter().rposition(|e| e.0 == ss).unwrap_or(s.n); // it and anything inside it
    caret(h, ss + step);
    true
}

/// The word a double-click at character `i` selects, within the visual line [ls, le): a run of
/// letters, digits and underscores (a number keeps its dots and minus sign: 1.68, -3, 127.0.0.1), a
/// run of spaces, or one symbol. The EDIT's own takes everything between spaces, a trailing space
/// with it, and from the left half of a character the word before it.
pub fn word_at(s: &[u16], ls: usize, le: usize, i: usize) -> (usize, usize) {
    if le <= ls || le > s.len() {
        return (ls.min(s.len()), ls.min(s.len()));
    }
    let i = i.clamp(ls, le - 1);
    let class = |c: u16| -> u8 {
        match c {
            SP | TAB | 0xA0 | 0x2000..=0x200A | 0x3000 => 0,
            0x5F => 1,
            _ if c < 128 => {
                if (c as u8).is_ascii_alphanumeric() {
                    1
                } else {
                    2
                }
            }
            0x200B | 0x200C | 0x200E..=0x206F | 0x3001..=0x303F | 0xFF01..=0xFF0F | 0xFF1A..=0xFF20 => 2,
            _ => 1, // letters, marks and emoji (both halves of a surrogate pair, and the joiner)
        }
    };
    let num_dot = |j: usize| s[j] == b'.' as u16 && j > ls && j + 1 < le && is_digit(s[j - 1]) && is_digit(s[j + 1]);
    let k = if num_dot(i) { 1 } else { class(s[i]) };
    if k == 2 {
        return (i, i + 1);
    }
    let same = |j: usize| class(s[j]) == k || (k == 1 && num_dot(j));
    let mut a = i;
    while a > ls && same(a - 1) {
        a -= 1;
    }
    let mut b = i + 1;
    while b < le && same(b) {
        b += 1;
    }
    if k == 1 && a > ls && s[a - 1] == b'-' as u16 && is_digit(s[a]) && (a - 1 == ls || class(s[a - 2]) != 1) {
        a -= 1; // the minus sign of a number
    }
    (a, b)
}

/// A quote or bracket typed over a selection wraps it, keeping the text inside selected.
fn wrap(h: HWND, c: u16, ss: usize, se: usize) -> bool {
    let close = closer(c).unwrap_or(c);
    let mut b = Buf::new();
    let big = {
        let t = Text::get(h);
        let s = t.s();
        if se > s.len() {
            return false;
        }
        let inner = &s[ss..se];
        if b.push(&[c]) && b.push(inner) && b.push(&[close]) {
            None
        } else {
            let mut v = Vec::with_capacity(inner.len() + 3);
            v.push(c);
            v.extend_from_slice(inner);
            v.push(close);
            Some(v)
        }
    };
    match big {
        None => put(h, ss, se, b.text(), Kind::Other),
        Some(v) => put_vec(h, ss, se, v, Kind::Other),
    }
    sm(h, EM_SETSEL, ss + 1, (se + 1) as isize);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// The commas for typing `c` at the `|` in `src`, as (before, after) with the before position
    /// shown as the text up to it.
    fn commas(src: &str, c: char, l: Lang) -> (Option<String>, &'static str) {
        let at = src.find('|').unwrap();
        let s = u(&src.replace('|', ""));
        let p = plan(&s, at, l, c as u16);
        let before = p.before.map(|b| String::from_utf16_lossy(&s[..b]));
        let after = match p.after {
            COMMA => ",",
            COMMA_SP => ", ",
            _ => "",
        };
        (before, after)
    }

    #[test]
    fn comma_after_new_value() {
        let j = Lang::Json;
        assert_eq!(commas("{\"a\": |\n  \"b\": 1}", '[', j), (None, ","));
        assert_eq!(commas("{\"test\": {}, \"new\": |\"test2\": {}}", '{', j), (None, ", "));
        assert_eq!(commas("{\"a\": |}", '[', j), (None, ""));
        assert_eq!(commas("[|\n  2]", '1', j), (None, ","));
        assert_eq!(commas("[1, |]", '2', j), (None, ""));
        // keys get theirs with the value
        assert_eq!(commas("{\"a\": 1, |\"b\": 2}", '"', j), (None, ""));
        // an object value followed by a value (not a key) is a value being replaced, not a new member
        assert_eq!(commas("{\"a\": |{\"b\": 1}}", '[', j), (None, ""));
    }

    #[test]
    fn comma_before_new_item() {
        let j = Lang::Json;
        assert_eq!(commas("{\n  \"a\": 1\n  |\n}", '"', j), (Some("{\n  \"a\": 1".into()), ""));
        assert_eq!(commas("{\"a\": {} |}", '"', j), (Some("{\"a\": {}".into()), ""));
        assert_eq!(commas("{\"a\": \"x\" |}", '"', j), (Some("{\"a\": \"x\"".into()), ""));
        assert_eq!(commas("[1, 2 |]", '3', j), (Some("[1, 2".into()), ""));
        assert_eq!(commas("[true |]", 'f', j), (Some("[true".into()), ""));
        // a key still waiting for its colon, a non-key after a value in an object, a word that isn't JSON
        assert_eq!(commas("{\"a\" |}", '"', j), (None, ""));
        assert_eq!(commas("{\"a\": 1 |}", '2', j), (None, ""));
        assert_eq!(commas("{\"a\": nope |}", '"', j), (None, ""));
        // right against the previous value is still that value
        assert_eq!(commas("[1|]", '2', j), (None, ""));
    }

    #[test]
    fn no_commas_at_top_level_or_across_records() {
        assert_eq!(commas("{\"a\": 1} |", '{', Lang::Jsonl), (None, ""));
        assert_eq!(commas("{\"a\": 1}\n|", '{', Lang::Jsonl), (None, ""));
        assert_eq!(commas("{\"a\": |\n{\"b\": 2}", '1', Lang::Jsonl), (None, ""));
        assert_eq!(commas("|", '{', Lang::Json), (None, ""));
    }

    #[test]
    fn strings_with_escapes_and_containers_far_back() {
        let j = Lang::Json;
        assert_eq!(commas("[\"a\\\"]\" |]", '1', j), (Some("[\"a\\\"]\"".into()), ""));
        assert_eq!(commas("{\"k\": [\n  1,\n  |", '2', j), (None, ""));
        assert_eq!(commas("{\"k\": [\n  1\n  |", '2', j), (Some("{\"k\": [\n  1".into()), ""));
    }

    fn word(line: &str, at: usize) -> String {
        let s = u(line);
        let (a, b) = word_at(&s, 0, s.len(), at);
        String::from_utf16_lossy(&s[a..b])
    }

    #[test]
    fn double_click_words() {
        let l = "  \"private\": true, \"v\": \"0.4.0\", \"n\": -1.68, \"id\": notepad-rs, \"ip\": \"127.0.0.1\"";
        let at = |pat: &str, k: usize| l.find(pat).unwrap() + k;
        assert_eq!(word(l, at("private", 0)), "private");
        assert_eq!(word(l, at("true", 0)), "true");
        assert_eq!(word(l, at("true", 3)), "true");
        assert_eq!(word(l, at("0.4.0", 2)), "0.4.0");
        assert_eq!(word(l, at("1.68", 1)), "-1.68");
        assert_eq!(word(l, at("notepad", 2)), "notepad");
        assert_eq!(word(l, at("-rs", 0)), "-");
        assert_eq!(word(l, at("127", 0)), "127.0.0.1");
        assert_eq!(word(l, 0), "  ");
        assert_eq!(word(l, at(": true", 0)), ":");
        assert_eq!(word(l, l.len() + 5), "\"");
        assert_eq!(word("a.b", 0), "a");
        assert_eq!(word("x-1", 2), "1");
        assert_eq!(word("idle_mb", 3), "idle_mb");
        assert_eq!(word("", 0), "");
        let e = "ok 😀🎉 go";
        assert_eq!(word(e, 3), "😀🎉"); // never splits a surrogate pair
    }
}
