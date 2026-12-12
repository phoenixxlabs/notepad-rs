//! Emmet abbreviations in HTML: Tab after `ul>li.item$*3`, `nav#top>a[href=/]{Home}` or `!` writes
//! the markup, indented like the file, with the caret in the first empty attribute or element.
//!
//! Supported: element names (or none: `div`, or `li` in a list, `tr`/`td` in tables, `option` in a
//! select, `span` in inline elements), `#id`, `.class`, `[attr=value]`, `{text}`, `>` child, `+`
//! sibling, `^` climb up, `*N` repeat, `$` numbering (`$$` pads), `(...)` groups, `input:type`,
//! `lorem`/`loremN` filler text, and `!` for an HTML5 page. The result is built once, put in as one
//! undo step, and freed.

use crate::autoedit::{caret, line_start, put};
use crate::syntax::{self, Lang, Where};
use crate::undo::Kind;
use crate::*;

/// Most elements one abbreviation may write.
const MAX_NODES: usize = 2000;
/// Marks an empty slot for the caret while building; never left in the text.
const SLOT: char = '\u{1}';

const INLINE: [&str; 37] = [
    "a", "abbr", "acronym", "b", "bdi", "bdo", "big", "br", "button", "cite", "code", "data", "del", "dfn", "em", "i", "img", "input",
    "ins", "kbd", "label", "mark", "meter", "output", "progress", "q", "s", "samp", "select", "small", "span", "strong", "sub", "sup",
    "time", "u", "var",
];
const VOID: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
/// Single words that expand on their own (anything with an operator always does).
const KNOWN: [&str; 64] = [
    "a",
    "abbr",
    "address",
    "article",
    "aside",
    "audio",
    "b",
    "blockquote",
    "body",
    "br",
    "button",
    "canvas",
    "caption",
    "code",
    "dd",
    "details",
    "dialog",
    "div",
    "dl",
    "dt",
    "em",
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
    "head",
    "header",
    "hr",
    "html",
    "i",
    "iframe",
    "img",
    "input",
    "label",
    "legend",
    "li",
    "link",
    "main",
    "meta",
    "nav",
    "ol",
    "option",
    "p",
    "pre",
    "script",
    "section",
    "select",
    "small",
    "span",
    "strong",
    "style",
    "summary",
    "table",
    "td",
    "textarea",
    "th",
    "tr",
];
const LOREM: &str = "Lorem ipsum dolor sit amet consectetur adipisicing elit sed do eiusmod tempor incididunt ut labore et dolore \
    magna aliqua ut enim ad minim veniam quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat duis aute \
    irure dolor in reprehenderit in voluptate velit esse cillum dolore eu fugiat nulla pariatur";

#[derive(Default)]
struct N {
    name: String,
    id: String,
    classes: Vec<String>,
    attrs: Vec<(String, Option<String>)>,
    text: Option<String>,
    count: usize,
    group: bool,
    kids: Vec<usize>,
    parent: usize,
}

struct P {
    c: Vec<char>,
    i: usize,
    nodes: Vec<N>,
}

fn ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-_$@:".contains(c)
}

impl P {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }
    fn add(&mut self, parent: usize, n: N) -> usize {
        let id = self.nodes.len();
        self.nodes.push(N { parent, count: 1, ..n });
        self.nodes[parent].kids.push(id);
        id
    }
    fn ident(&mut self) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek().filter(|&c| ident_char(c)) {
            s.push(c);
            self.i += 1;
        }
        s
    }
    /// Siblings and their children into `into`, up to the end or a ')'.
    fn seq(&mut self, into: usize) -> Option<()> {
        let mut cur = into;
        loop {
            let node = if self.peek() == Some('(') {
                self.i += 1;
                let g = self.add(cur, N { group: true, ..N::default() });
                self.seq(g)?;
                if self.peek() != Some(')') {
                    return None;
                }
                self.i += 1;
                g
            } else {
                self.element(cur)?
            };
            if self.peek() == Some('*') {
                self.i += 1;
                let mut n = 0usize;
                while let Some(d) = self.peek().and_then(|c| c.to_digit(10)) {
                    n = (n * 10 + d as usize).min(MAX_NODES);
                    self.i += 1;
                }
                if n == 0 {
                    return None;
                }
                self.nodes[node].count = n;
            }
            match self.peek() {
                None | Some(')') => return Some(()),
                Some('>') => {
                    self.i += 1;
                    cur = node;
                }
                Some('+') => self.i += 1,
                Some('^') => {
                    while self.peek() == Some('^') {
                        self.i += 1;
                        if cur != into {
                            cur = self.nodes[cur].parent;
                        }
                    }
                }
                _ => return None,
            }
        }
    }
    fn element(&mut self, parent: usize) -> Option<usize> {
        let start = self.i;
        let mut n = N { name: self.ident(), ..N::default() };
        loop {
            match self.peek() {
                Some('#') => {
                    self.i += 1;
                    n.id = self.ident();
                    if n.id.is_empty() {
                        return None;
                    }
                }
                Some('.') => {
                    self.i += 1;
                    let c = self.ident();
                    if c.is_empty() {
                        return None;
                    }
                    n.classes.push(c);
                }
                Some('[') => {
                    self.i += 1;
                    self.attrs(&mut n)?;
                }
                Some('{') => {
                    self.i += 1;
                    let mut depth = 0;
                    let mut t = String::new();
                    loop {
                        let c = self.peek()?;
                        self.i += 1;
                        match c {
                            '{' => depth += 1,
                            '}' if depth == 0 => break,
                            '}' => depth -= 1,
                            _ => {}
                        }
                        t.push(c);
                    }
                    n.text = Some(t);
                }
                _ => break,
            }
        }
        if self.i == start {
            return None;
        }
        Some(self.add(parent, n))
    }
    fn attrs(&mut self, n: &mut N) -> Option<()> {
        loop {
            while self.peek() == Some(' ') {
                self.i += 1;
            }
            match self.peek()? {
                ']' => {
                    self.i += 1;
                    return Some(());
                }
                _ => {
                    let mut name = String::new();
                    while let Some(c) = self.peek().filter(|&c| !" =]".contains(c)) {
                        name.push(c);
                        self.i += 1;
                    }
                    if name.is_empty() {
                        return None;
                    }
                    let mut value = None;
                    if self.peek() == Some('=') {
                        self.i += 1;
                        let mut v = String::new();
                        match self.peek()? {
                            q @ ('"' | '\'') => {
                                self.i += 1;
                                loop {
                                    let c = self.peek()?;
                                    self.i += 1;
                                    if c == q {
                                        break;
                                    }
                                    v.push(c);
                                }
                            }
                            _ => {
                                while let Some(c) = self.peek().filter(|&c| c != ' ' && c != ']') {
                                    v.push(c);
                                    self.i += 1;
                                }
                            }
                        }
                        value = Some(v);
                    }
                    n.attrs.push((name, value));
                }
            }
        }
    }
}

/// `$` runs become the number, zero-padded to the run's length.
fn numbered(s: &str, num: usize) -> String {
    if !s.contains('$') {
        return s.to_string();
    }
    let mut out = String::new();
    let mut run = 0;
    for c in s.chars().chain(core::iter::once('\0')) {
        if c == '$' {
            run += 1;
            continue;
        }
        if run > 0 {
            out.push_str(&format!("{num:0run$}"));
            run = 0;
        }
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

fn escape_attr(s: &str) -> String {
    s.replace('"', "&quot;")
}

struct W<'a> {
    p: &'a P,
    unit: &'a str,
    out: String,
    count: usize,
}

impl W<'_> {
    fn name_of(&self, id: usize, parent: &str) -> String {
        let n = &self.p.nodes[id];
        if !n.name.is_empty() {
            return n.name.split(':').next().unwrap_or("").to_string();
        }
        match parent {
            "ul" | "ol" => "li",
            "table" | "tbody" | "thead" | "tfoot" => "tr",
            "tr" => "td",
            "select" | "optgroup" => "option",
            p if INLINE.contains(&p) => "span",
            _ => "div",
        }
        .to_string()
    }
    fn is_text(&self, id: usize) -> bool {
        let n = &self.p.nodes[id];
        let lorem = n.name.starts_with("lorem") && n.name[5..].chars().all(|c| c.is_ascii_digit());
        (n.name.is_empty() && n.id.is_empty() && n.classes.is_empty() && n.attrs.is_empty() && n.text.is_some() && n.kids.is_empty())
            || lorem
    }
    /// The kids as written out: groups opened up, repeats expanded, each with its number.
    fn expanded(&self, kids: &[usize], num: usize, out: &mut Vec<(usize, usize)>) {
        for &k in kids {
            let n = &self.p.nodes[k];
            for r in 1..=n.count {
                let num = if n.count > 1 { r } else { num };
                if n.group {
                    self.expanded(&n.kids, num, out);
                } else {
                    out.push((k, num));
                }
            }
        }
    }
    fn one_line(&self, id: usize, parent: &str) -> bool {
        let name = self.name_of(id, parent);
        let mut kids = Vec::new();
        self.expanded(&self.p.nodes[id].kids, 0, &mut kids);
        kids.iter().all(|&(k, _)| self.is_text(k) || (INLINE.contains(&self.name_of(k, &name).as_str()) && self.one_line(k, &name)))
    }
    fn indent(&mut self, d: usize) {
        self.out.push('\n');
        for _ in 0..d {
            self.out.push_str(self.unit);
        }
    }
    fn el(&mut self, id: usize, num: usize, parent: &str, depth: usize) -> Option<()> {
        self.count += 1;
        if self.count > MAX_NODES || self.out.len() > 1 << 20 {
            return None;
        }
        let n = &self.p.nodes[id];
        if self.is_text(id) {
            match n.text.as_deref() {
                Some(t) if !n.name.starts_with("lorem") => self.out.push_str(&numbered(t, num)),
                _ => {
                    let words: usize = n.name[5..].parse().unwrap_or(30);
                    let l: Vec<&str> = LOREM.split_whitespace().cycle().take(words.clamp(1, 500)).collect();
                    let mut t = l.join(" ");
                    t.push('.');
                    self.out.push_str(&t);
                }
            }
            return Some(());
        }
        let name = numbered(&self.name_of(id, parent), num);
        let kind = n.name.split_once(':').map(|(_, k)| k.to_string());
        self.out.push('<');
        self.out.push_str(&name);
        if !n.id.is_empty() {
            self.out.push_str(&format!(" id=\"{}\"", escape_attr(&numbered(&n.id, num))));
        }
        if !n.classes.is_empty() {
            let c: Vec<String> = n.classes.iter().map(|c| numbered(c, num)).collect();
            self.out.push_str(&format!(" class=\"{}\"", escape_attr(&c.join(" "))));
        }
        let mut attrs: Vec<(String, Option<String>)> = Vec::new();
        let defaults: &[(&str, &str)] = match (name.as_str(), kind.as_deref()) {
            ("a", Some("mail")) => &[("href", "mailto:")],
            ("a", _) => &[("href", "")],
            ("img", _) => &[("src", ""), ("alt", "")],
            ("input", _) => &[("type", "text")],
            ("link", _) => &[("rel", "stylesheet"), ("href", "")],
            ("script", Some("src")) => &[("src", "")],
            ("form", _) => &[("action", "")],
            ("label", _) => &[("for", "")],
            ("iframe", _) => &[("src", "")],
            _ => &[],
        };
        for (k, v) in defaults {
            let v = if name == "input" && *k == "type" { kind.clone().unwrap_or_else(|| v.to_string()) } else { v.to_string() };
            attrs.push((k.to_string(), Some(v)));
        }
        for (k, v) in &n.attrs {
            let v = v.as_ref().map(|v| numbered(v, num));
            match attrs.iter_mut().find(|(a, _)| a == k) {
                Some(slot) => slot.1 = v,
                None => attrs.push((numbered(k, num), v)),
            }
        }
        for (k, v) in attrs {
            match v {
                Some(v) if v.is_empty() => self.out.push_str(&format!(" {k}=\"{SLOT}\"")),
                Some(v) => self.out.push_str(&format!(" {k}=\"{}\"", escape_attr(&v))),
                None => self.out.push_str(&format!(" {k}")),
            }
        }
        self.out.push('>');
        if VOID.contains(&name.as_str()) {
            return Some(());
        }
        let n = &self.p.nodes[id];
        if let Some(t) = &n.text {
            self.out.push_str(&numbered(t, num));
        }
        let mut kids = Vec::new();
        self.expanded(&n.kids, num, &mut kids);
        if kids.is_empty() && n.text.is_none() {
            self.out.push(SLOT);
        } else if self.one_line(id, parent) {
            for (k, kn) in kids {
                self.el(k, kn, &name, depth)?;
            }
        } else {
            for (k, kn) in kids {
                self.indent(depth + 1);
                self.el(k, kn, &name, depth + 1)?;
            }
            self.indent(depth);
        }
        self.out.push_str(&format!("</{name}>"));
        Some(())
    }
}

/// The markup for `abbr` (lines joined by '\n', indented with `unit`), and where the caret goes in it
/// (in chars).
pub fn expand_abbr(abbr: &str, unit: &str) -> Option<(String, usize)> {
    let mut out = if abbr == "!" || abbr == "html:5" {
        format!(
            "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n{u}<meta charset=\"UTF-8\">\n{u}<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n{u}<title>Document</title>\n</head>\n<body>\n{u}{SLOT}\n</body>\n</html>",
            u = unit
        )
    } else {
        let mut p = P { c: abbr.chars().collect(), i: 0, nodes: vec![N { group: true, count: 1, ..N::default() }] };
        p.seq(0)?;
        if p.i != p.c.len() {
            return None;
        }
        let mut w = W { p: &p, unit, out: String::new(), count: 0 };
        let mut top = Vec::new();
        w.expanded(&p.nodes[0].kids, 1, &mut top);
        for (n, (k, num)) in top.into_iter().enumerate() {
            if n > 0 {
                w.indent(0);
            }
            w.el(k, num, "", 0)?;
        }
        w.out
    };
    let caret = out.find(SLOT).map_or(out.chars().count(), |b| out[..b].chars().count());
    out.retain(|c| c != SLOT);
    Some((out, caret))
}

/// Is `abbr` meant as an abbreviation, not a word that happens to come before Tab?
fn looks_like(abbr: &str) -> bool {
    abbr.chars().any(|c| ">+*.#[{(^!$".contains(c))
        || KNOWN.contains(&abbr)
        || abbr.starts_with("lorem") && abbr[5..].chars().all(|c| c.is_ascii_digit())
        || abbr.split_once(':').is_some_and(|(n, _)| matches!(n, "input" | "script" | "link" | "a"))
}

/// Where the abbreviation before `ss` starts: brackets, braces and groups may hold anything.
fn abbr_start(s: &[u16], ls: usize, ss: usize) -> Option<usize> {
    let mut i = ss;
    let mut depth = 0i32;
    while i > ls {
        let c = s[i - 1];
        let ch = if c < 128 { c as u8 as char } else { '\u{80}' };
        if depth > 0 {
            match ch {
                ')' | ']' | '}' => depth += 1,
                '(' | '[' | '{' => depth -= 1,
                _ => {}
            }
            i -= 1;
            continue;
        }
        match ch {
            ')' | ']' | '}' => depth += 1,
            c if c.is_ascii_alphanumeric() || ".#>+^*$@!:-_(".contains(c) => {}
            _ => break,
        }
        i -= 1;
    }
    (depth == 0 && i < ss).then_some(i)
}

/// Tab in HTML text: expand the abbreviation before the caret, if there is one.
pub fn expand(h: HWND, ss: usize) -> bool {
    let (from, text, at) = {
        let t = Text::get(h);
        let s = t.s();
        if ss > s.len() {
            return false;
        }
        let ls = line_start(s, ss);
        if ss - ls > 4096 {
            return false;
        }
        let Some(from) = abbr_start(s, ls, ss) else { return false };
        if from > ls && !matches!(s[from - 1], 0x20 | 0x09 | 0x3E) {
            return false;
        }
        let abbr = String::from_utf16_lossy(&s[from..ss]);
        if !looks_like(&abbr) || syntax::html_where(s, from) != Where::Text {
            return false;
        }
        let (uc, un) = crate::autoedit::unit(s, Lang::Html);
        let unit: String = core::iter::repeat_n(if uc == 9 { '\t' } else { ' ' }, un).collect();
        let base: String = String::from_utf16_lossy(&s[ls..ls + s[ls..ss].iter().take_while(|&&c| c == 0x20 || c == 0x09).count()]);
        let Some((out, caret_chars)) = expand_abbr(&abbr, &unit) else { return false };
        let mut v: Vec<u16> = Vec::with_capacity(out.len() + 16);
        let mut at = None;
        for (k, c) in out.chars().enumerate() {
            if k == caret_chars {
                at = Some(v.len());
            }
            if c == '\n' {
                v.extend_from_slice(&[13, 10]);
                v.extend(base.encode_utf16());
            } else {
                let mut b = [0u16; 2];
                v.extend_from_slice(c.encode_utf16(&mut b));
            }
        }
        let at = at.unwrap_or(v.len());
        (from, v, at)
    };
    put(h, from, ss, &text, Kind::Other);
    caret(h, from + at);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn x(a: &str) -> String {
        let (o, c) = expand_abbr(a, "  ").unwrap();
        let mut v: Vec<char> = o.chars().collect();
        v.insert(c, '|');
        v.into_iter().collect()
    }
    #[test]
    fn abbreviations() {
        assert_eq!(x("div"), "<div>|</div>");
        assert_eq!(
            x("ul>li.item$*3"),
            "<ul>\n  <li class=\"item1\">|</li>\n  <li class=\"item2\"></li>\n  <li class=\"item3\"></li>\n</ul>"
        );
        assert_eq!(x("nav#top>a[href=/]{Home}"), "<nav id=\"top\"><a href=\"/\">Home</a></nav>|");
        assert_eq!(x("p>span+em"), "<p><span>|</span><em></em></p>");
        assert_eq!(x("div>p^h2"), "<div>\n  <p>|</p>\n</div>\n<h2></h2>");
        assert_eq!(x(".card>img+.body"), "<div class=\"card\">\n  <img src=\"|\" alt=\"\">\n  <div class=\"body\"></div>\n</div>");
        assert_eq!(
            x("table>tr*2>td*2"),
            "<table>\n  <tr>\n    <td>|</td>\n    <td></td>\n  </tr>\n  <tr>\n    <td></td>\n    <td></td>\n  </tr>\n</table>"
        );
        assert_eq!(x("(h1+p)*2"), "<h1>|</h1>\n<p></p>\n<h1></h1>\n<p></p>");
        assert_eq!(x("input:email[required]"), "<input type=\"email\" required>|");
        assert_eq!(x("li#i$$*2"), "<li id=\"i01\">|</li>\n<li id=\"i02\"></li>");
        assert!(x("!").starts_with("<!DOCTYPE html>\n<html lang=\"en\">"));
        assert!(x("!").contains("<body>\n  |\n</body>"));
        assert!(x("p>lorem5").starts_with("<p>Lorem ipsum dolor sit amet.</p>"));
        assert!(expand_abbr("div>", "  ").is_none());
        assert!(expand_abbr("a[href", "  ").is_none());
        assert!(!looks_like("hello"));
        assert!(looks_like("section"));
    }
}
