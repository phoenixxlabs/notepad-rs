//! Format document: pretty-print or minify JSON, compact or view JSON Lines, lay out SQL, indent HTML/XML
//! (with the page's own CSS and JavaScript formatted by codefmt).
//! Everything streams from the text into one output buffer (no syntax tree), which is freed as soon
//! as the edit control has taken the result. All changes are a single, undoable replacement.

const CR: u16 = 13;
const LF: u16 = 10;
const INDENT: usize = 2;

#[derive(Debug)]
pub struct Error {
    pub pos: usize,
    pub msg: &'static str,
}

fn err<T>(pos: usize, msg: &'static str) -> Result<T, Error> {
    Err(Error { pos, msg })
}

// ---- JSON --------------------------------------------------------------------------------------------

struct Json<'a> {
    s: &'a [u16],
    i: usize,
    out: &'a mut Vec<u16>,
    pretty: bool,
    /// Validate only: nothing is written, so a check allocates nothing.
    check: bool,
}

impl Json<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], 0x20 | 0x09 | 0x0A | 0x0D | 0xFEFF) {
            self.i += 1;
        }
    }
    fn peek(&self) -> u16 {
        self.s.get(self.i).copied().unwrap_or(0)
    }
    fn put(&mut self, c: u16) {
        if !self.check {
            self.out.push(c);
        }
    }
    fn put_s(&mut self, s: &[u16]) {
        if !self.check {
            self.out.extend_from_slice(s);
        }
    }
    fn push(&mut self, t: &str) {
        if !self.check {
            self.out.extend(t.encode_utf16());
        }
    }
    fn newline(&mut self, depth: usize) {
        if self.pretty && !self.check {
            self.out.extend([CR, LF]);
            self.out.extend(core::iter::repeat_n(b' ' as u16, depth * INDENT));
        }
    }
    fn value(&mut self, depth: usize) -> Result<(), Error> {
        if depth > 512 {
            return err(self.i, "The JSON is nested too deeply.");
        }
        self.ws();
        match self.peek() {
            0x7B => self.container(depth, 0x7D),
            0x5B => self.container(depth, 0x5D),
            0x22 => self.string(),
            0x2D | 0x30..=0x39 => self.number(),
            0x74 => self.literal("true"),
            0x66 => self.literal("false"),
            0x6E => self.literal("null"),
            0x2F => err(self.i, "Comments aren't allowed in JSON."),
            0 if self.i >= self.s.len() => err(self.i, "The JSON ends unexpectedly."),
            _ => err(self.i, "Expected a value here."),
        }
    }
    fn container(&mut self, depth: usize, close: u16) -> Result<(), Error> {
        let object = close == 0x7D;
        let c = self.s[self.i];
        self.put(c);
        self.i += 1;
        self.ws();
        if self.peek() == close {
            self.put(close);
            self.i += 1;
            return Ok(());
        }
        loop {
            self.newline(depth + 1);
            if object {
                self.ws();
                if self.peek() != 0x22 {
                    return err(self.i, "Expected a property name in double quotes.");
                }
                self.string()?;
                self.ws();
                if self.peek() != 0x3A {
                    return err(self.i, "Expected ':' after the property name.");
                }
                self.i += 1;
                self.push(if self.pretty { ": " } else { ":" });
            }
            self.value(depth + 1)?;
            self.ws();
            match self.peek() {
                0x2C => {
                    self.i += 1;
                    self.put(0x2C);
                    self.ws();
                    if self.peek() == close {
                        return err(self.i - 1, "Trailing commas aren't allowed in JSON.");
                    }
                }
                c if c == close => {
                    self.i += 1;
                    self.newline(depth);
                    self.put(close);
                    return Ok(());
                }
                _ if self.i >= self.s.len() => return err(self.i, "The JSON ends unexpectedly."),
                _ => return err(self.i, if object { "Expected ',' or '}'." } else { "Expected ',' or ']'." }),
            }
        }
    }
    fn string(&mut self) -> Result<(), Error> {
        let start = self.i;
        let mut j = self.i + 1;
        loop {
            match self.s.get(j).copied() {
                None | Some(CR) | Some(LF) => return err(start, "This string is never closed."),
                Some(0x22) => break,
                Some(0x5C) => match self.s.get(j + 1).copied() {
                    Some(0x22 | 0x5C | 0x2F | 0x62 | 0x66 | 0x6E | 0x72 | 0x74) => j += 2,
                    Some(0x75)
                        if self
                            .s
                            .get(j + 2..j + 6)
                            .is_some_and(|h| h.iter().all(|&c| (c as u8 as char).is_ascii_hexdigit() && c < 128)) =>
                    {
                        j += 6
                    }
                    _ => return err(j, "Invalid escape sequence in a string."),
                },
                Some(c) if c < 0x20 => return err(j, "Control characters must be escaped in JSON strings."),
                Some(_) => j += 1,
            }
        }
        let s = self.s;
        self.put_s(&s[start..=j]);
        self.i = j + 1;
        Ok(())
    }
    fn number(&mut self) -> Result<(), Error> {
        let s = self.s;
        let start = self.i;
        let mut j = start;
        let digits = |mut k: usize| {
            while k < s.len() && (0x30..=0x39).contains(&s[k]) {
                k += 1;
            }
            k
        };
        if s.get(j) == Some(&0x2D) {
            j += 1;
        }
        match s.get(j) {
            Some(0x30) => j += 1,
            Some(0x31..=0x39) => j = digits(j),
            _ => return err(j, "Invalid number."),
        }
        if s.get(j) == Some(&0x2E) {
            let k = digits(j + 1);
            if k == j + 1 {
                return err(j, "Invalid number: digits must follow the decimal point.");
            }
            j = k;
        }
        if matches!(s.get(j), Some(0x65 | 0x45)) {
            j += 1;
            if matches!(s.get(j), Some(0x2B | 0x2D)) {
                j += 1;
            }
            let k = digits(j);
            if k == j {
                return err(j, "Invalid number: the exponent has no digits.");
            }
            j = k;
        }
        if s.get(j).is_some_and(|&c| (c as u8 as char).is_ascii_alphanumeric() && c < 128) {
            return err(j, "Invalid number.");
        }
        self.put_s(&s[start..j]);
        self.i = j;
        Ok(())
    }
    fn literal(&mut self, w: &str) -> Result<(), Error> {
        let ok = w.encode_utf16().enumerate().all(|(k, c)| self.s.get(self.i + k) == Some(&c));
        if !ok {
            return err(self.i, "Expected a value here (strings need double quotes).");
        }
        self.push(w);
        self.i += w.len();
        Ok(())
    }
}

/// Format one JSON value spanning `s` (surrounding whitespace allowed).
#[cfg(test)]
pub fn json(s: &[u16], pretty: bool, depth: usize, out: &mut Vec<u16>) -> Result<(), Error> {
    let mut p = Json { s, i: 0, out, pretty, check: false };
    p.ws();
    if p.i >= s.len() {
        return err(0, "The document is empty.");
    }
    p.value(depth)?;
    p.ws();
    if p.i < s.len() {
        return err(p.i, "Unexpected text after the end of the JSON value.");
    }
    Ok(())
}

/// Format every JSON value in `s`, in place of the document. One value is the usual JSON file; several
/// values separated by whitespace are JSON Lines (or JSON Lines saved as .json). Pretty output puts a
/// blank line between records; compact output puts one record per line, which is valid JSON Lines.
pub fn json_doc(s: &[u16], pretty: bool) -> Result<Vec<u16>, Error> {
    let mut out = Vec::with_capacity(if pretty { s.len() + s.len() / 2 } else { s.len() });
    let mut p = Json { s, i: 0, out: &mut out, pretty, check: false };
    p.ws();
    if p.i >= s.len() {
        return err(0, "The document is empty.");
    }
    let mut n = 0;
    while p.i < s.len() {
        if n > 0 {
            p.out.extend(if pretty { &[CR, LF, CR, LF][..] } else { &[CR, LF][..] });
        }
        if !matches!(p.peek(), 0x7B | 0x5B) && n > 0 {
            return err(p.i, "Unexpected text after the end of the JSON value.");
        }
        p.value(0)?;
        p.ws();
        n += 1;
    }
    if pretty || n > 1 {
        out.extend([CR, LF]);
    }
    Ok(out)
}

/// Check that `s` is valid JSON (or JSON Lines) without writing anything: no allocation. Returns the
/// number of top-level values.
pub fn json_check(s: &[u16]) -> Result<usize, Error> {
    let mut sink = Vec::new(); // never written in check mode, so never allocated
    let mut p = Json { s, i: 0, out: &mut sink, pretty: false, check: true };
    p.ws();
    if p.i >= s.len() {
        return err(0, "The document is empty.");
    }
    let mut n = 0;
    while p.i < s.len() {
        if !matches!(p.peek(), 0x7B | 0x5B) && n > 0 {
            return err(p.i, "Unexpected text after the end of the JSON value.");
        }
        p.value(0)?;
        p.ws();
        n += 1;
    }
    Ok(n)
}

// ---- Syntax check for SQL, CSS, JavaScript and HTML ---------------------------------------------------
// These languages are too loose to validate fully in a text editor, so the check finds what breaks
// them: brackets, strings and comments that are never closed or close the wrong thing, and (HTML)
// elements that are never closed. Fixed-size stacks on the stack: no allocation.

#[derive(Clone, Copy, PartialEq)]
pub enum Flavor {
    Sql,
    Css,
    Js,
}

const DEEP: usize = 512;

pub fn balance_check(s: &[u16], f: Flavor) -> Result<(), Error> {
    let mut stack = [(0u16, 0usize); DEEP];
    let mut n = 0usize;
    let mut i = 0usize;
    let at = |k: usize| s.get(k).copied().unwrap_or(0);
    // Last significant character, to tell a JavaScript regex from a division.
    let mut last: u16 = 0;
    while i < s.len() {
        let c = s[i];
        let next = at(i + 1);
        // comments
        if c == b'/' as u16 && next == b'*' as u16 {
            match (i + 2..s.len().saturating_sub(1)).find(|&k| s[k] == b'*' as u16 && s[k + 1] == b'/' as u16) {
                Some(k) => i = k + 2,
                None => return err(i, "This comment is never closed."),
            }
            continue;
        }
        if (f == Flavor::Js && c == b'/' as u16 && next == b'/' as u16) || (f == Flavor::Sql && c == b'-' as u16 && next == b'-' as u16) {
            while i < s.len() && s[i] != LF {
                i += 1;
            }
            continue;
        }
        // strings
        let quote = match f {
            Flavor::Sql => c == b'\'' as u16 || c == b'"' as u16 || c == b'`' as u16,
            Flavor::Css => c == b'\'' as u16 || c == b'"' as u16,
            Flavor::Js => c == b'\'' as u16 || c == b'"' as u16 || c == b'`' as u16,
        };
        if quote {
            let start = i;
            let multiline = f == Flavor::Sql || c == b'`' as u16;
            i += 1;
            loop {
                let d = at(i);
                if i >= s.len() || (!multiline && (d == LF || d == CR)) {
                    return err(start, "This string is never closed.");
                }
                if d == b'\\' as u16 && f != Flavor::Sql {
                    i += 2;
                    continue;
                }
                if d == c {
                    if f == Flavor::Sql && at(i + 1) == c {
                        i += 2; // '' inside a SQL string
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            last = c;
            continue;
        }
        // JavaScript regex literal
        if f == Flavor::Js && c == b'/' as u16 && (last == 0 || b"(,=:[!&|?{};+-*%<>~^".contains(&(last as u8)) && last < 128) {
            let start = i;
            let mut class = false;
            i += 1;
            loop {
                let d = at(i);
                if i >= s.len() || d == LF || d == CR {
                    return err(start, "This regular expression is never closed.");
                }
                if d == b'\\' as u16 {
                    i += 2;
                    continue;
                }
                if d == b'[' as u16 {
                    class = true;
                } else if d == b']' as u16 {
                    class = false;
                } else if d == b'/' as u16 && !class {
                    i += 1;
                    break;
                }
                i += 1;
            }
            last = b'a' as u16;
            continue;
        }
        match c {
            0x28 | 0x5B | 0x7B => {
                if n == DEEP {
                    return err(i, "Brackets are nested too deeply to check.");
                }
                stack[n] = (c, i);
                n += 1;
            }
            0x29 | 0x5D | 0x7D => {
                let want = match c {
                    0x29 => 0x28,
                    0x5D => 0x5B,
                    _ => 0x7B,
                };
                if n == 0 {
                    return err(i, "This closing bracket has no opening bracket.");
                }
                if stack[n - 1].0 != want {
                    return err(i, "This closing bracket doesn't match the open one before it.");
                }
                n -= 1;
            }
            _ => {}
        }
        if !matches!(c, 0x20 | 0x09 | CR | LF) {
            last = c;
        }
        i += 1;
    }
    if n > 0 {
        return err(stack[n - 1].1, "This bracket is never closed.");
    }
    Ok(())
}

fn lower(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c }
}

/// Is `name` an HTML element that never has a closing tag (`br`, `img`, ...)?
pub fn html_void(name: &[u16]) -> bool {
    VOID.iter().any(|w| name_is(name, (0, name.len()), w))
}

fn name_is(s: &[u16], (a, l): (usize, usize), w: &str) -> bool {
    l == w.len() && w.bytes().enumerate().all(|(k, b)| lower(s[a + k]) == b as u16)
}

const VOID: [&str; 15] =
    ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr", "!doctype"];
/// Elements HTML lets you leave open (the parser closes them for you).
const OPTIONAL: [&str; 19] = [
    "p", "li", "td", "th", "tr", "option", "optgroup", "dt", "dd", "thead", "tbody", "tfoot", "colgroup", "html", "head", "body", "rp",
    "rt", "caption",
];

pub fn html_check(s: &[u16]) -> Result<(), Error> {
    let mut stack = [(0usize, 0usize); DEEP];
    let mut n = 0usize;
    let mut i = 0usize;
    let starts = |k: usize, w: &str| w.bytes().enumerate().all(|(j, b)| s.get(k + j).is_some_and(|&c| lower(c) == b as u16));
    while i < s.len() {
        if s[i] != b'<' as u16 {
            i += 1;
            continue;
        }
        if starts(i, "<!--") {
            match (i + 4..s.len().saturating_sub(2)).find(|&k| starts(k, "-->")) {
                Some(k) => i = k + 3,
                None => return err(i, "This comment is never closed."),
            }
            continue;
        }
        let close = s.get(i + 1) == Some(&(b'/' as u16));
        let ns = i + 1 + close as usize;
        let is_name = |c: u16| c < 128 && ((c as u8).is_ascii_alphanumeric() || b"-_:.!".contains(&(c as u8)));
        if !s.get(ns).is_some_and(|&c| c < 128 && ((c as u8).is_ascii_alphabetic() || c == b'!' as u16)) {
            i += 1; // a lone '<' in text
            continue;
        }
        let mut ne = ns;
        while ne < s.len() && is_name(s[ne]) {
            ne += 1;
        }
        let name = (ns, ne - ns);
        // find the end of the tag, skipping quoted attribute values
        let mut k = ne;
        let mut q = 0u16;
        while k < s.len() {
            let c = s[k];
            if q != 0 {
                if c == q {
                    q = 0;
                }
            } else if c == b'"' as u16 || c == b'\'' as u16 {
                q = c;
            } else if c == b'>' as u16 {
                break;
            }
            k += 1;
        }
        if k >= s.len() {
            return err(i, if q != 0 { "An attribute value in this tag is never closed." } else { "This tag is never closed (no '>')." });
        }
        let self_closing = k > 0 && s[k - 1] == b'/' as u16;
        let tag_start = i;
        i = k + 1;
        if close {
            // pop to the matching element; only elements HTML lets you leave open may be skipped
            let Some(m) = (0..n).rev().find(|&j| {
                let (a, l) = stack[j];
                l == name.1 && (0..l).all(|x| lower(s[a + x]) == lower(s[name.0 + x]))
            }) else {
                return err(tag_start, "This closing tag has no matching opening tag.");
            };
            if let Some(j) = (m + 1..n).rev().find(|&j| !OPTIONAL.iter().any(|w| name_is(s, stack[j], w))) {
                return err(stack[j].0 - 1, "This element is never closed.");
            }
            n = m;
            continue;
        }
        if self_closing || VOID.iter().any(|w| name_is(s, name, w)) {
            continue;
        }
        // raw text: skip to the closing tag
        if name_is(s, name, "script") || name_is(s, name, "style") {
            let end = if name_is(s, name, "script") { "</script" } else { "</style" };
            match (i..s.len()).find(|&k| starts(k, end)) {
                Some(k) => i = k,
                None => return err(tag_start, "This element is never closed."),
            }
        }
        if n == DEEP {
            return err(tag_start, "Elements are nested too deeply to check.");
        }
        stack[n] = name;
        n += 1;
    }
    if let Some(j) = (0..n).rev().find(|&j| !OPTIONAL.iter().any(|w| name_is(s, stack[j], w))) {
        return err(stack[j].0 - 1, "This element is never closed.");
    }
    Ok(())
}

// ---- HTML / XML layout ------------------------------------------------------------------------------
//
// Format document for markup. Whitespace in HTML can show on the page, so a line break is only added
// where the browser ignores it: next to a block-level element (div, p, li, table parts, head content),
// or where the source already had whitespace. Text and inline elements keep their own line breaks and
// are only re-indented. `pre`, `textarea`, `title`, multi-line attribute values and CDATA are copied
// exactly; script and style bodies are shifted as a whole (and left alone if they hold a template
// literal, whose text would change). XML (and SVG/MathML inside HTML) breaks only element-only content.

#[derive(Clone, Copy, PartialEq)]
enum Nk {
    Root,
    Elem,
    Text,
    Comment,
    Decl,
}

struct Node {
    k: Nk,
    start: usize,
    end: usize,
    /// Elem: just past the opening tag's '>'
    open_end: usize,
    /// Elem: where the closing tag starts (`end` when it has none)
    close: usize,
    name: (usize, usize),
    kids: Vec<usize>,
    parent: usize,
    /// Elem: holds a block-level element somewhere inside
    blk_inside: bool,
}

const BLOCK: [&str; 62] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frameset",
    "frame",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "legend",
    "li",
    "main",
    "menu",
    "nav",
    "ol",
    "optgroup",
    "option",
    "p",
    "pre",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
    "noframes",
    "datalist",
    "track",
    "source",
    "picture",
    "video",
    "audio",
];
/// Not shown on the page: a line break next to them is only safe where whitespace already was.
const HIDDEN: [&str; 8] = ["script", "style", "meta", "link", "title", "base", "template", "noscript"];
/// Contents are text, up to the matching closing tag.
const RAW: [&str; 4] = ["script", "style", "textarea", "title"];
/// Opening one of these closes an open `p`.
const CLOSES_P: [&str; 30] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];

fn is_space(c: u16) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0A | 0x0D | 0x0C)
}

fn any_name(s: &[u16], n: (usize, usize), set: &[&str]) -> bool {
    set.iter().any(|w| name_is(s, n, w))
}

/// Does opening `new` close the open optional element `top` (HTML's implied end tags)?
pub fn implied(s: &[u16], top: (usize, usize), new: (usize, usize)) -> bool {
    let t = |w: &str| name_is(s, top, w);
    let n = |set: &[&str]| any_name(s, new, set);
    (t("li") && n(&["li"]))
        || (t("p") && n(&CLOSES_P))
        || ((t("dt") || t("dd")) && n(&["dt", "dd"]))
        || (t("option") && n(&["option", "optgroup"]))
        || (t("optgroup") && n(&["optgroup"]))
        || ((t("td") || t("th")) && n(&["td", "th", "tr", "tbody", "tfoot", "thead"]))
        || (t("tr") && n(&["tr", "tbody", "tfoot", "thead"]))
        || ((t("thead") || t("tbody") || t("tfoot")) && n(&["tbody", "tfoot"]))
        || (t("head") && n(&["body"]))
        || ((t("rt") || t("rp")) && n(&["rt", "rp"]))
}

struct Tree {
    nodes: Vec<Node>,
    /// Ranges copied exactly (pre, textarea, title, CDATA, multi-line attribute values), in order.
    verb: Vec<(usize, usize)>,
}

fn starts_ci(s: &[u16], k: usize, w: &str) -> bool {
    w.bytes().enumerate().all(|(j, b)| s.get(k + j).is_some_and(|&c| lower(c) == b as u16))
}

fn find_ci(s: &[u16], from: usize, w: &str) -> Option<usize> {
    (from..s.len()).find(|&k| starts_ci(s, k, w))
}

fn same_name(s: &[u16], a: (usize, usize), b: (usize, usize), xml: bool) -> bool {
    a.1 == b.1 && (0..a.1).all(|x| if xml { s[a.0 + x] == s[b.0 + x] } else { lower(s[a.0 + x]) == lower(s[b.0 + x]) })
}

fn parse_markup(s: &[u16], xml: bool) -> Result<Tree, Error> {
    let mut nodes = vec![Node {
        k: Nk::Root,
        start: 0,
        end: s.len(),
        open_end: 0,
        close: s.len(),
        name: (0, 0),
        kids: Vec::new(),
        parent: 0,
        blk_inside: false,
    }];
    let mut verb = Vec::new();
    let mut stack = vec![0usize];
    let mut text_from = 0;
    let mut i = 0;
    let is_name = |c: u16| c < 128 && ((c as u8).is_ascii_alphanumeric() || b"-_:.".contains(&(c as u8)));
    let alpha = |k: usize| s.get(k).is_some_and(|&c| c < 128 && (c as u8).is_ascii_alphabetic());
    fn add(nodes: &mut Vec<Node>, parent: usize, k: Nk, start: usize, end: usize) -> usize {
        let id = nodes.len();
        nodes.push(Node { k, start, end, open_end: end, close: end, name: (0, 0), kids: Vec::new(), parent, blk_inside: false });
        nodes[parent].kids.push(id);
        id
    }
    // close the element at stack[j] and everything above it, at `at`
    fn pop_to(nodes: &mut [Node], stack: &mut Vec<usize>, j: usize, at: usize) {
        while stack.len() > j {
            let e = stack.pop().unwrap();
            nodes[e].close = at;
            nodes[e].end = at;
        }
    }
    while i < s.len() {
        if s[i] != b'<' as u16 {
            i += 1;
            continue;
        }
        let t0 = i;
        let top = *stack.last().unwrap();
        let flush = |nodes: &mut Vec<Node>, from: usize| {
            if from < t0 {
                add(nodes, top, Nk::Text, from, t0);
            }
        };
        if starts_ci(s, i, "<!--") {
            let end = find_ci(s, i + 4, "-->").map_or(s.len(), |k| k + 3);
            flush(&mut nodes, text_from);
            add(&mut nodes, top, Nk::Comment, t0, end);
            i = end;
            text_from = i;
            continue;
        }
        if starts_ci(s, i, "<![cdata[") {
            let end = find_ci(s, i + 9, "]]>").map_or(s.len(), |k| k + 3);
            verb.push((t0, end));
            i = end; // stays part of the text around it
            continue;
        }
        if matches!(s.get(i + 1), Some(&c) if c == b'!' as u16 || c == b'?' as u16) {
            let end = if s[i + 1] == b'?' as u16 { find_ci(s, i + 2, "?>").map(|k| k + 2) } else { find_ci(s, i + 2, ">").map(|k| k + 1) };
            let end = end.unwrap_or(s.len());
            flush(&mut nodes, text_from);
            add(&mut nodes, top, Nk::Decl, t0, end);
            i = end;
            text_from = i;
            continue;
        }
        let close = s.get(i + 1) == Some(&(b'/' as u16));
        let ns = i + 1 + close as usize;
        if !alpha(ns) {
            i += 1; // a lone '<' in text
            continue;
        }
        let mut ne = ns;
        while ne < s.len() && is_name(s[ne]) {
            ne += 1;
        }
        let name = (ns, ne - ns);
        // the end of the tag, past quoted attribute values
        let mut k = ne;
        let mut q = 0u16;
        let mut qs = 0;
        while k < s.len() {
            let c = s[k];
            if q != 0 {
                if c == q {
                    if s[qs..k].contains(&LF) {
                        verb.push((qs, k));
                    }
                    q = 0;
                }
            } else if c == b'"' as u16 || c == b'\'' as u16 {
                q = c;
                qs = k + 1;
            } else if c == b'>' as u16 {
                break;
            }
            k += 1;
        }
        if k >= s.len() {
            return err(t0, "This tag is never closed (no '>').");
        }
        let tag_end = k + 1;
        flush(&mut nodes, text_from);
        if close {
            match (1..stack.len()).rev().find(|&j| same_name(s, nodes[stack[j]].name, name, xml)) {
                Some(j) => {
                    if xml && j != stack.len() - 1 {
                        return err(nodes[stack[stack.len() - 1]].start, "This element is never closed.");
                    }
                    pop_to(&mut nodes, &mut stack, j + 1, t0);
                    let e = stack.pop().unwrap();
                    nodes[e].close = t0;
                    nodes[e].end = tag_end;
                    if !xml && name_is(s, name, "pre") {
                        verb.push((nodes[e].start, tag_end));
                    }
                }
                None if xml => return err(t0, "This closing tag has no matching opening tag."),
                None => {
                    add(&mut nodes, top, Nk::Text, t0, tag_end); // a stray closing tag stays where it is
                }
            }
            i = tag_end;
            text_from = i;
            continue;
        }
        if !xml {
            while stack.len() > 1 && implied(s, nodes[*stack.last().unwrap()].name, name) {
                let j = stack.len() - 1;
                pop_to(&mut nodes, &mut stack, j, t0);
            }
        }
        let parent = *stack.last().unwrap();
        let e = add(&mut nodes, parent, Nk::Elem, t0, tag_end);
        nodes[e].name = name;
        let self_closing = s[k - 1] == b'/' as u16;
        if self_closing || (!xml && html_void(&s[name.0..name.0 + name.1])) {
            i = tag_end;
            text_from = i;
            continue;
        }
        if !xml && any_name(s, name, &RAW) {
            let mut end_tag = vec![b'<' as u16, b'/' as u16];
            end_tag.extend(s[name.0..name.0 + name.1].iter().map(|&c| lower(c)));
            let w: String = end_tag.iter().map(|&c| c as u8 as char).collect();
            let (cl, end) = match find_ci(s, tag_end, &w) {
                Some(c) => (c, (c..s.len()).find(|&x| s[x] == b'>' as u16).map_or(s.len(), |x| x + 1)),
                None => (s.len(), s.len()),
            };
            nodes[e].close = cl;
            nodes[e].end = end;
            if name_is(s, name, "textarea") || name_is(s, name, "title") {
                verb.push((tag_end, cl));
            }
            i = end;
            text_from = i;
            continue;
        }
        stack.push(e);
        i = tag_end;
        text_from = i;
    }
    let top = *stack.last().unwrap();
    if text_from < s.len() {
        add(&mut nodes, top, Nk::Text, text_from, s.len());
    }
    if xml && stack.len() > 1 {
        return err(nodes[stack[stack.len() - 1]].start, "This element is never closed.");
    }
    pop_to(&mut nodes, &mut stack, 1, s.len());
    // nodes come in document order, so children are done before their parents when walked backwards
    for n in (1..nodes.len()).rev() {
        if nodes[n].k == Nk::Elem {
            let b = nodes[n].blk_inside || any_name(s, nodes[n].name, &BLOCK);
            let p = nodes[n].parent;
            nodes[p].blk_inside |= b;
        }
    }
    verb.sort_unstable();
    Ok(Tree { nodes, verb })
}

struct Out<'a> {
    s: &'a [u16],
    t: Tree,
    unit: Vec<u16>,
    out: Vec<u16>,
    /// Line breaks written by the layout (not the ones copied from exact ranges)
    breaks: usize,
    /// style="" values written as formatted declarations: (start, end, text), in order
    subs: Vec<(usize, usize, Vec<u16>)>,
    next_sub: usize,
}

/// The value of attribute `name` in the tag s[a..b] (a at its '<'), without its quotes; and its quote.
pub fn attr_value(s: &[u16], a: usize, b: usize, name: &str) -> Option<(usize, usize, u16)> {
    let mut i = a + 1;
    while i < b && !is_space(s[i]) && s[i] != b'>' as u16 && s[i] != b'/' as u16 {
        i += 1;
    }
    loop {
        while i < b && (is_space(s[i]) || s[i] == b'/' as u16) {
            i += 1;
        }
        if i >= b || s[i] == b'>' as u16 {
            return None;
        }
        let ns = i;
        while i < b && !is_space(s[i]) && !matches!(s[i], 0x3D | 0x3E | 0x2F) {
            i += 1;
        }
        let n = (ns, i - ns);
        while i < b && is_space(s[i]) {
            i += 1;
        }
        if i >= b || s[i] != b'=' as u16 {
            if name_is(s, n, name) {
                return None;
            }
            continue;
        }
        i += 1;
        while i < b && is_space(s[i]) {
            i += 1;
        }
        let (vs, ve, q) = if i < b && (s[i] == b'"' as u16 || s[i] == b'\'' as u16) {
            let q = s[i];
            let e = (i + 1..b).find(|&k| s[k] == q)?;
            (i + 1, e, q)
        } else {
            let e = (i..b).find(|&k| is_space(s[k]) || s[k] == b'>' as u16).unwrap_or(b);
            (i, e, 0)
        };
        if name_is(s, n, name) {
            return Some((vs, ve, q));
        }
        i = ve + (q != 0) as usize;
    }
}

/// What a <script> holds, from its type attribute.
#[derive(PartialEq)]
enum Code {
    Js,
    Json,
    Other,
}

fn script_kind(s: &[u16], a: usize, b: usize) -> Code {
    let Some((vs, ve, _)) = attr_value(s, a, b, "type") else { return Code::Js };
    let t: String = String::from_utf16_lossy(&s[vs..ve]).trim().to_ascii_lowercase();
    match t.split(';').next().unwrap_or("").trim() {
        ""
        | "text/javascript"
        | "application/javascript"
        | "module"
        | "text/ecmascript"
        | "application/ecmascript"
        | "text/jscript"
        | "application/x-javascript" => Code::Js,
        "application/json" | "application/ld+json" | "importmap" | "speculationrules" => Code::Json,
        _ => Code::Other,
    }
}

#[derive(Clone, Copy)]
enum Item {
    Block(usize),
    /// kids[a..=b] of one parent, written as they are
    Run(usize, usize),
}

impl Out<'_> {
    fn verbatim(&self, p: usize) -> bool {
        let v = &self.t.verb;
        let k = v.partition_point(|r| r.0 <= p);
        k > 0 && p < v[k - 1].1
    }
    fn indent(&mut self, d: usize) {
        for _ in 0..d {
            self.out.extend_from_slice(&self.unit);
        }
    }
    fn newline(&mut self, d: usize) {
        self.breaks += 1;
        self.trim_end();
        self.out.extend_from_slice(&[CR, LF]);
        self.indent(d);
    }
    fn trim_end(&mut self) {
        while matches!(self.out.last(), Some(&c) if c == 0x20 || c == 0x09) {
            self.out.pop();
        }
    }
    /// Copy s[a..b]; every line break outside the exact ranges starts a fresh line at depth `d` (a line
    /// that starts with '>' or '/>' at `d - 1`: the end of a tag written over several lines).
    fn lines(&mut self, a: usize, b: usize, d: usize, tag: bool) {
        let s = self.s;
        let mut i = a;
        while self.next_sub < self.subs.len() && self.subs[self.next_sub].0 < a {
            self.next_sub += 1;
        }
        while i < b {
            if let Some((x, y, _)) = self.subs.get(self.next_sub)
                && *x == i
                && *y <= b
            {
                let (y, n) = (*y, self.next_sub);
                let t = core::mem::take(&mut self.subs[n].2);
                self.out.extend_from_slice(&t);
                self.next_sub += 1;
                i = y;
                continue;
            }
            let c = s[i];
            if (c == LF || c == CR) && !self.verbatim(i) {
                if c == CR && s.get(i + 1) == Some(&LF) {
                    i += 1;
                }
                i += 1;
                if !self.verbatim(i) {
                    while i < b && (s[i] == 0x20 || s[i] == 0x09) {
                        i += 1;
                    }
                }
                let back = tag && d > 0 && i < b && (s[i] == b'>' as u16 || s[i..b.min(i + 2)] == [b'/' as u16, b'>' as u16]);
                self.newline(if back { d - 1 } else { d });
                continue;
            }
            self.out.push(c);
            i += 1;
        }
    }
    fn space_only(&self, n: usize) -> bool {
        let x = &self.t.nodes[n];
        x.k == Nk::Text && self.s[x.start..x.end].iter().all(|&c| is_space(c))
    }
    fn name_in(&self, n: usize, set: &[&str]) -> bool {
        let x = &self.t.nodes[n];
        x.k == Nk::Elem && any_name(self.s, x.name, set)
    }
    /// Whitespace at the edge of a block box is not shown: a line break there is safe.
    fn block_edge(&self, n: usize) -> bool {
        let x = &self.t.nodes[n];
        matches!(x.k, Nk::Root | Nk::Decl) || self.name_in(n, &BLOCK) || (x.k == Nk::Elem && x.blk_inside)
    }
    /// A line break before and after kid `j` of `p` is invisible: a block neighbour or edge, or whitespace
    /// that is already there.
    fn separated(&self, p: usize, j: usize) -> bool {
        if self.name_in(p, &["head", "html"]) {
            return true; // nothing in the head is shown
        }
        let kids = &self.t.nodes[p].kids;
        let n = &self.t.nodes[kids[j]];
        let before = match (0..j).rev().find(|&k| !self.space_only(kids[k])) {
            None => self.block_edge(p) || n.start == 0 || is_space(self.s[n.start - 1]),
            Some(k) => self.block_edge(kids[k]) || (n.start > 0 && is_space(self.s[n.start - 1])),
        };
        let after = match (j + 1..kids.len()).find(|&k| !self.space_only(kids[k])) {
            None => self.block_edge(p) || n.end >= self.s.len() || is_space(self.s[n.end]),
            Some(k) => self.block_edge(kids[k]) || (n.end < self.s.len() && is_space(self.s[n.end])),
        };
        before && after
    }
    fn items(&self, p: usize, xml: bool) -> Vec<Item> {
        let kids = &self.t.nodes[p].kids;
        let s = self.s;
        // XML: only element-only content may be broken up
        let elem_only = xml && kids.iter().all(|&k| self.t.nodes[k].k != Nk::Text || self.space_only(k));
        let mut items: Vec<Item> = Vec::new();
        for (j, &k) in kids.iter().enumerate() {
            if self.space_only(k) {
                continue;
            }
            let n = &self.t.nodes[k];
            let block = match n.k {
                Nk::Decl => true,
                _ if xml => elem_only,
                Nk::Comment => {
                    let own = |a: usize, b: usize| s[a..b].iter().rev().take_while(|&&c| is_space(c)).any(|&c| c == LF);
                    let pre = own(self.t.nodes[p].open_end.min(n.start), n.start);
                    let nxt = s[n.end..].iter().take_while(|&&c| is_space(c)).any(|&c| c == LF) || n.end == s.len();
                    (pre || j == 0) && (nxt || j + 1 == kids.len())
                }
                Nk::Elem => {
                    if self.name_in(k, &HIDDEN) || self.name_in(k, &["svg", "math"]) || (!self.name_in(k, &BLOCK) && n.blk_inside) {
                        self.separated(p, j)
                    } else {
                        self.name_in(k, &BLOCK)
                    }
                }
                _ => false,
            };
            match (block, items.last_mut()) {
                (true, _) => items.push(Item::Block(j)),
                (false, Some(Item::Run(_, b))) if *b + 1 == j || (*b + 1..j).all(|x| self.space_only(kids[x])) => *b = j,
                (false, _) => items.push(Item::Run(j, j)),
            }
        }
        items
    }
    fn item_start(&self, p: usize, it: Item) -> usize {
        let kids = &self.t.nodes[p].kids;
        let j = match it {
            Item::Block(j) | Item::Run(j, _) => j,
        };
        self.t.nodes[kids[j]].start
    }
    /// Kids a..=b of `p`, as written; `trim` drops the whitespace at both ends (only where it can't show).
    fn run(&mut self, p: usize, a: usize, b: usize, d: usize, trim: bool) {
        let (x, y) = {
            let kids = &self.t.nodes[p].kids;
            (self.t.nodes[kids[a]].start, self.t.nodes[kids[b]].end)
        };
        let s = self.s;
        let mut x = x;
        let mut y = y;
        while trim && x < y && is_space(s[x]) && !self.verbatim(x) {
            x += 1;
        }
        while trim && y > x && is_space(s[y - 1]) && !self.verbatim(y - 1) {
            y -= 1;
        }
        self.lines(x, y, d, false);
    }
    fn kids(&mut self, p: usize, d: usize, xml: bool) {
        let items = self.items(p, xml);
        for (n, &it) in items.iter().enumerate() {
            if n > 0 {
                // keep one blank line where the source had at least one
                let st = self.item_start(p, it);
                let gap = self.s[..st].iter().rev().take_while(|&&c| is_space(c)).filter(|&&c| c == LF).count();
                if gap >= 2 {
                    self.trim_end();
                    self.out.extend_from_slice(&[CR, LF]);
                }
            }
            self.newline(d);
            match it {
                Item::Run(a, b) => self.run(p, a, b, d, true),
                Item::Block(j) => {
                    let k = self.t.nodes[p].kids[j];
                    self.node(k, d, xml);
                }
            }
        }
    }
    fn node(&mut self, k: usize, d: usize, xml: bool) {
        let s = self.s;
        let (kind, start, end, open_end, close) = {
            let n = &self.t.nodes[k];
            (n.k, n.start, n.end, n.open_end, n.close)
        };
        if kind != Nk::Elem {
            self.lines(start, end, d, false);
            return;
        }
        if !xml && self.name_in(k, &["pre", "textarea", "title"]) {
            self.lines(start, open_end, d + 1, true);
            self.out.extend_from_slice(&s[open_end..end]);
            return;
        }
        self.lines(start, open_end, d + 1, true);
        if open_end == end {
            return; // void or self-closing
        }
        if !xml && self.name_in(k, &["script", "style"]) {
            let kind = if self.name_in(k, &["style"]) { None } else { Some(script_kind(s, start, open_end)) };
            self.body(open_end, close, d, kind);
            self.out.extend_from_slice(&s[close..end]);
            return;
        }
        let cxml = xml || self.name_in(k, &["svg", "math"]);
        let items = self.items(k, cxml);
        if items.is_empty() {
            self.out.extend_from_slice(&s[close..end]);
            return;
        }
        if let [Item::Run(a, b)] = items[..] {
            let (m, br) = (self.out.len(), self.breaks);
            let edge = self.block_edge(k);
            self.run(k, a, b, d + 1, edge);
            if self.breaks == br {
                self.out.extend_from_slice(&s[close..end]);
                return;
            }
            self.out.truncate(m);
        }
        self.kids(k, d + 1, cxml);
        if close < end {
            self.newline(d);
            self.out.extend_from_slice(&s[close..end]);
        }
    }
    /// A script or style body, formatted as CSS, JavaScript or JSON one step in from its tags. Code the
    /// formatters don't take (another script type, JSX, a template) keeps its lines: one line stays as it
    /// is, several are shifted as a block.
    fn body(&mut self, a: usize, b: usize, d: usize, kind: Option<Code>) {
        let s = self.s;
        let t = &s[a..b];
        if t.iter().all(|&c| is_space(c)) {
            return;
        }
        let code = match kind {
            None => crate::codefmt::css(t, &self.unit, d + 1).ok(),
            Some(Code::Js) => crate::codefmt::js(t, &self.unit, d + 1).ok(),
            Some(Code::Json) => json_doc(t, true).ok().map(|j| {
                let mut v = Vec::with_capacity(j.len() + j.len() / 4);
                let lines: Vec<&[u16]> = j.split(|&c| c == LF).map(|l| l.strip_suffix(&[CR]).unwrap_or(l)).collect();
                let n = lines.iter().rposition(|l| !l.is_empty()).map_or(0, |k| k + 1);
                for (k, l) in lines[..n].iter().enumerate() {
                    if k > 0 {
                        v.extend_from_slice(&[CR, LF]);
                    }
                    if !l.is_empty() {
                        for _ in 0..d + 1 {
                            v.extend_from_slice(&self.unit);
                        }
                        v.extend_from_slice(l);
                    }
                }
                v
            }),
            Some(Code::Other) => None,
        };
        if let Some(o) = code {
            if !t.contains(&LF) && !o.contains(&LF) {
                // one line in, one line out: it stays beside its tags
                let lead = o.iter().take_while(|&&c| c == 0x20 || c == 0x09).count();
                self.out.extend_from_slice(&o[lead..]);
            } else {
                self.breaks += 1;
                self.trim_end();
                self.out.extend_from_slice(&[CR, LF]);
                self.out.extend_from_slice(&o);
                self.newline(d);
            }
            return;
        }
        if !t.contains(&LF) || t.contains(&(b'`' as u16)) {
            self.out.extend_from_slice(t);
            return;
        }
        let lines: Vec<&[u16]> = t.split(|&c| c == LF).map(|l| l.strip_suffix(&[CR]).unwrap_or(l)).collect();
        let blank = |l: &[u16]| l.iter().all(|&c| is_space(c));
        let first = lines.iter().position(|l| !blank(l)).unwrap_or(0);
        let last = lines.iter().rposition(|l| !blank(l)).unwrap_or(0);
        let lead = |l: &[u16]| l.iter().take_while(|&&c| c == 0x20 || c == 0x09).count();
        let base = lines[first..=last].iter().filter(|l| !blank(l)).map(|l| lead(l)).min().unwrap_or(0);
        // only a common prefix of identical whitespace is taken off
        let pre = &lines[first][..base.min(lead(lines[first]))];
        if !lines[first..=last].iter().filter(|l| !blank(l)).all(|l| l.starts_with(pre)) {
            self.out.extend_from_slice(t); // tabs and spaces mixed: leave it exactly as it is
            return;
        }
        for l in &lines[first..=last] {
            if blank(l) {
                self.trim_end();
                self.out.extend_from_slice(&[CR, LF]);
                continue;
            }
            self.newline(d + 1);
            self.out.extend_from_slice(&l[pre.len()..]);
            self.trim_end();
        }
        self.newline(d);
    }
}

/// The file's own indent step, from its first lines outside the exact ranges: a tab, or the smallest
/// indent seen (2 when there is none).
fn markup_step(s: &[u16], verb: &[(usize, usize)]) -> Vec<u16> {
    let mut least = usize::MAX;
    let mut at = 0;
    for _ in 0..400 {
        if at >= s.len() {
            break;
        }
        let end = s[at..].iter().position(|&c| c == LF).map_or(s.len(), |i| at + i);
        let line = &s[at..end];
        let exact = verb.iter().any(|&(a, b)| a < at && at < b);
        let n = line.iter().take_while(|&&c| c == 0x20).count();
        if !exact && n < line.len() && !is_space(line[n]) {
            if line.first() == Some(&0x09) {
                return vec![0x09];
            }
            if n > 0 {
                least = least.min(n);
            }
        }
        at = end + 1;
    }
    let n = if least == usize::MAX || least % 2 != 0 || least > 8 {
        2
    } else if least % 4 == 0 {
        4
    } else {
        2
    };
    vec![0x20; n]
}

/// Format document for HTML (and, with `xml`, XML): the same markup, re-indented, with block elements on
/// their own lines.
pub fn html(s: &[u16], xml: bool) -> Result<Vec<u16>, Error> {
    if !xml {
        html_check(s)?;
    }
    let t = parse_markup(s, xml)?;
    let unit = markup_step(s, &t.verb);
    // style="" values on one line, as plain declarations (values with entities in them stay as they are)
    let mut subs = Vec::new();
    if !xml {
        for n in &t.nodes {
            if n.k != Nk::Elem || n.open_end <= n.start {
                continue;
            }
            if let Some((vs, ve, q)) = attr_value(s, n.start, n.open_end, "style") {
                let v = &s[vs..ve];
                if q == 0 || v.contains(&(b'&' as u16)) || v.contains(&LF) {
                    continue;
                }
                if let Some(f) = crate::codefmt::css_inline(v)
                    && f[..] != *v
                {
                    subs.push((vs, ve, f));
                }
            }
        }
        subs.sort_unstable_by_key(|x| x.0);
    }
    let mut o = Out { s, t, unit, out: Vec::with_capacity(s.len() + s.len() / 8), breaks: 0, subs, next_sub: 0 };
    o.kids(0, 0, xml);
    let mut out = o.out;
    // the first item went on a fresh line
    let lead = out.iter().take_while(|&&c| c == CR || c == LF).count();
    out.drain(..lead);
    while matches!(out.last(), Some(&c) if is_space(c)) {
        out.pop();
    }
    if s.last() == Some(&LF) {
        out.extend_from_slice(&[CR, LF]);
    }
    Ok(out)
}

// ---- SQL ----------------------------------------------------------------------------------------------

#[derive(PartialEq, Clone, Copy)]
enum K {
    Word,
    Str,
    Num,
    LineComment,
    BlockComment,
    Open,
    Close,
    Comma,
    Semi,
    Op,
}

fn sql_tokens(s: &[u16]) -> Vec<(K, usize, usize)> {
    let mut v = Vec::new();
    let mut i = 0;
    let at = |i: usize, a: u16, b: u16| s.get(i) == Some(&a) && s.get(i + 1) == Some(&b);
    while i < s.len() {
        let c = s[i];
        let start = i;
        let k = if matches!(c, 0x20 | 0x09 | CR | LF) {
            i += 1;
            continue;
        } else if at(i, 0x2D, 0x2D) {
            i = s[i..].iter().position(|&c| c == CR || c == LF).map_or(s.len(), |p| i + p);
            K::LineComment
        } else if at(i, 0x2F, 0x2A) {
            i = (i + 2..s.len().saturating_sub(1)).find(|&k| at(k, 0x2A, 0x2F)).map_or(s.len(), |k| k + 2);
            K::BlockComment
        } else if matches!(c, 0x27 | 0x22 | 0x60) {
            let mut j = i + 1;
            while j < s.len() {
                if s[j] == c {
                    if s.get(j + 1) == Some(&c) {
                        j += 2;
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            i = (j + 1).min(s.len());
            K::Str
        } else if c == 0x28 {
            i += 1;
            K::Open
        } else if c == 0x29 {
            i += 1;
            K::Close
        } else if c == 0x2C {
            i += 1;
            K::Comma
        } else if c == 0x3B {
            i += 1;
            K::Semi
        } else if (0x30..=0x39).contains(&c) {
            while i < s.len() && ((s[i] as u8 as char).is_ascii_alphanumeric() || s[i] == 0x2E) && s[i] < 128 {
                i += 1;
            }
            K::Num
        } else if (c < 128 && ((c as u8).is_ascii_alphabetic() || c == 0x5F || c == 0x40 || c == 0x24 || c == 0x3A)) || c >= 128 {
            i += 1;
            while i < s.len() && (s[i] >= 128 || (s[i] as u8).is_ascii_alphanumeric() || matches!(s[i], 0x5F | 0x24 | 0x2E | 0x40)) {
                i += 1;
            }
            K::Word
        } else {
            i += 1;
            while i < s.len() && matches!(s[i], 0x3C | 0x3E | 0x3D | 0x21 | 0x7C | 0x3A) {
                i += 1;
            }
            K::Op
        };
        v.push((k, start, i));
    }
    v
}

fn upper(s: &[u16]) -> String {
    String::from_utf16_lossy(s).to_ascii_uppercase()
}

/// Lay out SQL: keywords upper-cased, one clause per line, select lists and AND/OR conditions
/// indented, sub-queries nested. Strings, identifiers and comments are kept exactly.
pub fn sql(s: &[u16]) -> Vec<u16> {
    const CLAUSE: &[&str] = &[
        "SELECT",
        "FROM",
        "WHERE",
        "GROUP",
        "ORDER",
        "HAVING",
        "LIMIT",
        "OFFSET",
        "UNION",
        "INTERSECT",
        "EXCEPT",
        "INSERT",
        "VALUES",
        "UPDATE",
        "SET",
        "DELETE",
        "WITH",
        "RETURNING",
        "WINDOW",
        "JOIN",
        "LEFT",
        "RIGHT",
        "INNER",
        "OUTER",
        "FULL",
        "CROSS",
        "ON",
        "CREATE",
        "ALTER",
        "DROP",
        "FETCH",
    ];
    let toks = sql_tokens(s);
    let mut out = String::with_capacity(s.len() + s.len() / 4);
    let mut base = 0usize; // indent of the current statement / sub-query
    let mut stack: Vec<(usize, bool)> = Vec::new(); // (saved base, is sub-query)
    let mut list = false; // inside a SELECT/SET list at this level
    let mut prev_upper = String::new();
    let nl = |out: &mut String, n: usize| {
        while out.ends_with(' ') {
            out.pop();
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str("\r\n");
        }
        out.extend(core::iter::repeat_n(' ', n * INDENT));
    };
    let sp = |out: &mut String| {
        if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') && !out.ends_with('(') && !out.ends_with('.') {
            out.push(' ');
        }
    };
    for (n, &(k, a, b)) in toks.iter().enumerate() {
        let raw = String::from_utf16_lossy(&s[a..b]);
        let next = toks.get(n + 1).map(|t| upper(&s[t.1..t.2])).unwrap_or_default();
        match k {
            K::Word => {
                let up = raw.to_ascii_uppercase();
                let kw = crate::syntax::is_sql_keyword(&s[a..b]);
                let word = if kw { up.clone() } else { raw.clone() };
                let joins_prev = matches!(prev_upper.as_str(), "LEFT" | "RIGHT" | "INNER" | "OUTER" | "FULL" | "CROSS" | "NATURAL");
                let after_by = matches!(prev_upper.as_str(), "GROUP" | "ORDER" | "PARTITION");
                let clause = kw
                    && CLAUSE.contains(&up.as_str())
                    && !(up == "JOIN" && joins_prev)
                    && !(up == "OUTER" && joins_prev)
                    && !(prev_upper == "UNION" && up == "ALL")
                    && !(up == "SET" && prev_upper == "CHARACTER");
                if (up == "AND" || up == "OR") && !list && prev_upper != "BETWEEN" {
                    nl(&mut out, base + 1);
                    out.push_str(&word);
                } else if clause {
                    list = matches!(up.as_str(), "SELECT" | "SET" | "RETURNING") || (up == "GROUP" || up == "ORDER") && next == "BY";
                    nl(&mut out, base + usize::from(up == "ON"));
                    out.push_str(&word);
                    if matches!(up.as_str(), "SELECT" | "SET" | "RETURNING") && !matches!(next.as_str(), "DISTINCT" | "TOP" | "ALL") {
                        nl(&mut out, base + 1);
                    }
                } else if after_by && up == "BY" {
                    sp(&mut out);
                    out.push_str(&word);
                    nl(&mut out, base + 1);
                } else if matches!(prev_upper.as_str(), "DISTINCT" | "ALL")
                    && list
                    && stack.last().is_none_or(|&(_, sub)| sub)
                    && out.trim_end().ends_with(&prev_upper)
                {
                    nl(&mut out, base + 1);
                    out.push_str(&word);
                } else {
                    if up == "FROM" || up == "WHERE" {
                        list = false;
                    }
                    sp(&mut out);
                    out.push_str(&word);
                }
                prev_upper = up;
                continue;
            }
            K::Open => {
                let sub = next == "SELECT" || next == "WITH";
                sp(&mut out);
                if prev_upper.is_empty() || out.ends_with(' ') && !sub {
                    // keep "count(" tight
                }
                if out.ends_with(' ')
                    && !sub
                    && !matches!(prev_upper.as_str(), "IN" | "VALUES" | "AS" | "ON" | "AND" | "OR" | "NOT" | "EXISTS")
                {
                    out.pop();
                }
                out.push('(');
                stack.push((base, sub));
                if sub {
                    base += 1;
                }
                list = list && !sub;
            }
            K::Close => {
                let (saved, sub) = stack.pop().unwrap_or((base, false));
                if sub {
                    nl(&mut out, saved);
                } else {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                }
                out.push(')');
                base = saved;
            }
            K::Comma => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(',');
                let top = stack.last().is_none_or(|&(_, sub)| sub);
                if list && top {
                    nl(&mut out, base + 1);
                } else {
                    out.push(' ');
                }
            }
            K::Semi => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push_str(";\r\n");
                base = 0;
                stack.clear();
                list = false;
            }
            K::LineComment => {
                sp(&mut out);
                out.push_str(raw.trim_end());
                out.push_str("\r\n");
                out.extend(core::iter::repeat_n(' ', (base + usize::from(list)) * INDENT));
            }
            K::Op if raw == "." || raw == "::" => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push_str(&raw);
            }
            _ => {
                sp(&mut out);
                out.push_str(&raw);
            }
        }
        prev_upper.clear();
    }
    while out.ends_with([' ', '\r', '\n']) {
        out.pop();
    }
    out.push_str("\r\n");
    out.encode_utf16().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn st(v: &[u16]) -> String {
        String::from_utf16_lossy(v)
    }

    #[test]
    fn pretty_and_minify() {
        let src = u(r#" {"a":[1,2,{"b":null}],"s":"x\"y","e":{},"n":-0.5e+3} "#);
        let mut out = Vec::new();
        json(&src, true, 0, &mut out).unwrap();
        assert_eq!(
            st(&out),
            "{\r\n  \"a\": [\r\n    1,\r\n    2,\r\n    {\r\n      \"b\": null\r\n    }\r\n  ],\r\n  \"s\": \"x\\\"y\",\r\n  \"e\": {},\r\n  \"n\": -0.5e+3\r\n}"
        );
        let mut min = Vec::new();
        json(&out, false, 0, &mut min).unwrap();
        assert_eq!(st(&min), r#"{"a":[1,2,{"b":null}],"s":"x\"y","e":{},"n":-0.5e+3}"#);
    }

    #[test]
    fn errors_point_at_the_problem() {
        let mut o = Vec::new();
        let e = json(&u(r#"{"a": 1,}"#), true, 0, &mut o).unwrap_err();
        assert_eq!((e.pos, e.msg), (7, "Trailing commas aren't allowed in JSON."));
        let e = json(&u("{'a': 1}"), true, 0, &mut Vec::new()).unwrap_err();
        assert_eq!(e.pos, 1);
        let e = json(&u("[1 2]"), true, 0, &mut Vec::new()).unwrap_err();
        assert_eq!(e.pos, 3);
        assert!(json(&u("01"), true, 0, &mut Vec::new()).is_err());
        assert!(json(&u("{} x"), true, 0, &mut Vec::new()).is_err());
    }

    #[test]
    fn json_lines_and_streams() {
        let crlf = |t: &str| t.replace('\n', "\r\n");
        let src = u(&crlf("{\"a\": 1}\n\n{ \"b\" : [ 2 ] }\n"));
        assert_eq!(st(&json_doc(&src, false).unwrap()), crlf("{\"a\":1}\n{\"b\":[2]}\n"));
        let pretty = json_doc(&src, true).unwrap();
        assert_eq!(st(&pretty), crlf("{\n  \"a\": 1\n}\n\n{\n  \"b\": [\n    2\n  ]\n}\n"));
        // and back again
        assert_eq!(st(&json_doc(&pretty, false).unwrap()), crlf("{\"a\":1}\n{\"b\":[2]}\n"));
        // a single value minifies without a trailing newline
        assert_eq!(st(&json_doc(&u(" [1, 2] "), false).unwrap()), "[1,2]");
        let e = json_doc(&u(&crlf("{\"a\":1}\n{bad}\n")), false).unwrap_err();
        assert_eq!(e.pos, 10);
        assert!(json_doc(&u("{} x"), true).is_err());
    }

    #[test]
    fn sql_layout() {
        let out = st(&sql(&u(
            "select a, count(*) as n from users u left join orders o on o.uid = u.id where a = 'x' and b > 2 group by a order by n desc;",
        )));
        assert_eq!(
            out,
            "SELECT\r\n  a,\r\n  count(*) AS n\r\nFROM users u\r\nLEFT JOIN orders o\r\n  ON o.uid = u.id\r\nWHERE a = 'x'\r\n  AND b > 2\r\nGROUP BY\r\n  a\r\nORDER BY\r\n  n DESC;\r\n"
        );
        let d = st(&sql(&u("select count(distinct u.id) as n, distinct_flag from u")));
        assert_eq!(d, "SELECT\r\n  count(DISTINCT u.id) AS n,\r\n  distinct_flag\r\nFROM u\r\n");
        let sub = st(&sql(&u("select * from t where id in (select id from x)")));
        assert_eq!(sub, "SELECT\r\n  *\r\nFROM t\r\nWHERE id IN (\r\n  SELECT\r\n    id\r\n  FROM x\r\n)\r\n");
    }
}

#[cfg(test)]
mod check_tests {
    use super::*;
    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    #[test]
    fn json() {
        assert_eq!(json_check(&u(r#"{"a":[1,2,{"b":null}]}"#)).unwrap(), 1);
        assert_eq!(json_check(&u("{\"a\":1}\n{\"a\":2}\n")).unwrap(), 2);
        assert_eq!(json_check(&u(r#"{"a":1,}"#)).unwrap_err().pos, 6);
        assert!(json_check(&u(r#"{"a":"x}"#)).is_err());
    }
    #[test]
    fn balance() {
        assert!(balance_check(&u("select f(a, ')') from t -- (\n/* [ */ where x in (1,2);"), Flavor::Sql).is_ok());
        assert!(balance_check(&u("select 'it''s' from t"), Flavor::Sql).is_ok());
        assert_eq!(balance_check(&u("select (a from t"), Flavor::Sql).unwrap_err().pos, 7);
        assert!(balance_check(&u("a { color: red; } b { x: url(\"a)b\") }"), Flavor::Css).is_ok());
        assert!(balance_check(&u("a { color: red; "), Flavor::Css).is_err());
        assert!(balance_check(&u("const r = /[)}]/g; f(`x ${y}`, 'a\\'b'); // )\nlet z = a / b / c;"), Flavor::Js).is_ok());
        assert_eq!(balance_check(&u("f(a]"), Flavor::Js).unwrap_err().pos, 3);
        assert!(balance_check(&u("let s = 'abc\nx'"), Flavor::Js).is_err());
    }
    fn html_samples() -> Vec<(&'static str, bool)> {
        vec![
            // a whole page on one line
            (
                "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>T  x</title><link rel=stylesheet href=a.css></head><body><div class=\"a\"><p>Hello <b>world</b>, again</p><ul><li>one<li>two</ul></div></body></html>\n",
                false,
            ),
            // inline text with its own line breaks, a pre and a textarea that must not change
            (
                "<body>\n<div>\n      Some text that\n         wraps <a href=\"#\">over\n   lines</a> here.\n<pre>  keep\n    this  </pre>\n<p>Type: <textarea>\n  raw\n</textarea> done</p>\n</div>\n</body>\n",
                false,
            ),
            // script and style bodies shift as a block; a template literal stays as it is
            (
                "<div>\n<script>\n        if (a) {\n            go();\n        }\n</script>\n<style>\n  p { color: red; }\n</style>\n<script>const t = `\n  keep\n`;</script>\n</div>\n",
                false,
            ),
            // no whitespace around inline elements: nothing may be added there
            ("<p>a<span>b</span>c<script>x()</script>d</p><div><span>x</span><span>y</span></div>", false),
            // an inline element wrapping blocks, with spaces around it
            ("<section> <a href=\"/x\"><div>card</div><p>text</p></a> </section>", false),
            // a multi-line tag and attribute value
            ("<div\n        class=\"a\"\n   data-x=\"one\n     two\"\n>\n<img src=x\n alt=y>\n</div>", false),
            // comments, blank lines kept (one), svg inside html
            (
                "<div>\n<!-- a note -->\n<p>x</p>\n\n\n\n<p>y</p>\n<svg viewBox=\"0 0 1 1\"><g><path d=\"M0 0\"/><text>hi</text></g></svg>\n</div>",
                false,
            ),
            // tables with optional end tags
            ("<table><tr><td>1<td>2<tr><td>3</table>", false),
            // XML
            (
                "<?xml version=\"1.0\"?><project><item id=\"1\"><name>A b</name><tags><tag>x</tag><tag>y</tag></tags></item><![CDATA[\n  keep\n]]></project>",
                true,
            ),
            // broken
            ("<root>\n<a x=\"1\">\n<b/>\n<c>text</c>\n</a>\n<!-- n -->\n</root>", true),
            ("<div><span></div>", false),
            ("<a><b></a>", true),
        ]
    }

    #[test]
    #[ignore]
    fn html_show() {
        for (src, xml) in html_samples() {
            let o =
                super::html(&u(src), xml).map(|v| String::from_utf16_lossy(&v)).unwrap_or_else(|e| format!("ERR {} at {}", e.msg, e.pos));
            println!("=== in:\n{src}\n--- out:\n{}\n", o.replace('\r', ""));
        }
    }

    /// Formats every file listed in HTML_CORPUS into HTML_OUT (n.html), and checks a second pass changes
    /// nothing. The pages are then compared rendered (scratchpad render-cmp.py).
    #[test]
    #[ignore]
    fn html_corpus() {
        let (Ok(list), Ok(out)) = (std::env::var("HTML_CORPUS"), std::env::var("HTML_OUT")) else { return };
        for (n, path) in std::fs::read_to_string(list).unwrap().lines().enumerate() {
            let Ok(b) = std::fs::read(path) else {
                println!("{n} unreadable {path}");
                continue;
            };
            let src: Vec<u16> = String::from_utf8_lossy(&b).replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().collect();
            let t = std::time::Instant::now();
            match super::html(&src, false) {
                Ok(o) => {
                    let ms = t.elapsed().as_secs_f64() * 1e3;
                    let stable = super::html(&o, false).map(|p| p == o).unwrap_or(false);
                    std::fs::write(format!("{out}/{n}.html"), String::from_utf16_lossy(&o)).unwrap();
                    println!("{n} ok {:.1} ms {} -> {} units stable={stable} {path}", ms, src.len(), o.len());
                }
                Err(e) => println!("{n} ERR {} at {} {path}", e.msg, e.pos),
            }
        }
    }

    #[test]
    fn html_layout() {
        let f = |s: &str, xml: bool| String::from_utf16_lossy(&super::html(&u(s), xml).unwrap()).replace('\r', "");
        // formatting twice changes nothing
        for (src, xml) in html_samples() {
            if let Ok(o) = super::html(&u(src), xml) {
                assert_eq!(super::html(&o, xml).unwrap(), o, "not stable: {src}");
            }
        }
        assert_eq!(
            f(
                "<!DOCTYPE html><html><head><meta charset=utf-8><title>T  x</title></head><body><p>Hello <b>w</b></p><ul><li>1<li>2</ul></body></html>\n",
                false
            ),
            "<!DOCTYPE html>\n<html>\n  <head>\n    <meta charset=utf-8>\n    <title>T  x</title>\n  </head>\n  <body>\n    <p>Hello <b>w</b></p>\n    <ul>\n      <li>1\n      <li>2\n    </ul>\n  </body>\n</html>\n"
        );
        // nothing is added where whitespace would show
        assert_eq!(f("<p>a<span>b</span>c<script>x()</script>d</p>", false), "<p>a<span>b</span>c<script>x()</script>d</p>");
        assert_eq!(f("<div><span>x</span><span>y</span></div>", false), "<div><span>x</span><span>y</span></div>");
        // exact ranges stay exact
        assert_eq!(f("<div><pre>  a\n    b  </pre></div>", false), "<div>\n  <pre>  a\n    b  </pre>\n</div>");
        assert_eq!(
            f("<div><p>T: <textarea>\n  raw\n</textarea> x</p></div>", false),
            "<div>\n  <p>T: <textarea>\n  raw\n</textarea> x</p>\n</div>"
        );
        // scripts and styles are formatted one step in from their tags; a template literal stays exact
        assert_eq!(
            f("<div><script>const t = `\n  k\n`;</script></div>", false),
            "<div>\n  <script>\n    const t = `\n  k\n`;\n  </script>\n</div>"
        );
        assert_eq!(
            f("<div><script>\n      a();\n        b();\n</script></div>", false),
            "<div>\n  <script>\n    a();\n    b();\n  </script>\n</div>"
        );
        assert_eq!(
            f("<head><style>a{color:red}b{x:1}</style><script>if(a){b()}</script></head>", false),
            "<head>\n  <style>\n    a {\n      color: red;\n    }\n    b {\n      x: 1;\n    }\n  </style>\n  <script>\n    if (a) {\n      b()\n    }\n  </script>\n</head>"
        );
        // JSON-LD as JSON; a template script and JSX stay as they are
        assert_eq!(
            f("<head><script type=\"application/ld+json\">{\"a\":[1,2]}</script></head>", false),
            "<head>\n  <script type=\"application/ld+json\">\n    {\n      \"a\": [\n        1,\n        2\n      ]\n    }\n  </script>\n</head>"
        );
        assert_eq!(
            f("<head><script type=\"text/template\"><b>{{x}}</b></script></head>", false),
            "<head>\n  <script type=\"text/template\"><b>{{x}}</b></script>\n</head>"
        );
        assert_eq!(
            f("<div><script type=\"text/babel\">let a = <b>x</b>;</script></div>", false),
            "<div>\n  <script type=\"text/babel\">let a = <b>x</b>;</script>\n</div>"
        );
        // one-line code stays beside its tags
        assert_eq!(f("<div><script>go( 1 )</script></div>", false), "<div>\n  <script>go(1)</script>\n</div>");
        // style attributes: plain declarations; entities left alone
        assert_eq!(f("<div style=\"color:red;margin:0\">x</div>", false), "<div style=\"color: red; margin: 0\">x</div>");
        assert_eq!(f("<p>a <span style='font-weight:bold'>b</span></p>", false), "<p>a <span style='font-weight: bold'>b</span></p>");
        assert_eq!(
            f("<div style=\"font-family:&quot;A&quot;;x:y\">x</div>", false),
            "<div style=\"font-family:&quot;A&quot;;x:y\">x</div>"
        );
        // XML breaks element-only content only
        assert_eq!(f("<r><a x=\"1\"><b/><c>t u</c></a></r>", true), "<r>\n  <a x=\"1\">\n    <b/>\n    <c>t u</c>\n  </a>\n</r>");
        assert!(super::html(&u("<a><b></a>"), true).is_err());
        assert!(super::html(&u("<div><span></div>"), false).is_err());
    }

    #[test]
    fn html() {
        assert!(html_check(&u("<!DOCTYPE html><html><head><meta charset=utf-8><title>x</title></head><body><p>a<p>b<br><img src=\"a>b\"><ul><li>1<li>2</ul><script>if (a<b) {}</script></body></html>")).is_ok());
        assert!(html_check(&u("<div><span></div>")).is_err());
        assert!(html_check(&u("<div>")).is_err());
        assert!(html_check(&u("</div>")).is_err());
        assert!(html_check(&u("a < b and <!-- c")).is_err());
        assert!(html_check(&u("<svg><path d=\"M0 0\"/></svg>")).is_ok());
    }
}
