//! HTML for the in-app preview (webpane.rs): a forgiving parser into a compact tree.
//!
//! Memory rule: a node is 28 bytes and owns no text. Text nodes and attributes are ranges of the
//! page's source, read where they stand; entities are decoded only as text is laid out.

pub const NONE: u32 = u32::MAX;

macro_rules! tags {
    ($($id:ident $name:literal),* $(,)?) => {
        #[allow(dead_code)]
        #[repr(u16)]
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Tag { $($id),* }
        const NAMES: &[&str] = &[$($name),*];
        const ALL: &[Tag] = &[$(Tag::$id),*];
    };
}

tags! {
    Text "#text", Root "#root", Unknown "?",
    A "a", Abbr "abbr", Address "address", Article "article", Aside "aside", Audio "audio", B "b", Base "base",
    Big "big", Blockquote "blockquote", Body "body", Br "br", Button "button", Canvas "canvas", Caption "caption",
    Center "center", Cite "cite", Code "code", Col "col", Colgroup "colgroup", Dd "dd", Del "del", Details "details",
    Dfn "dfn", Div "div", Dl "dl", Dt "dt", Em "em", Embed "embed", Fieldset "fieldset", Figcaption "figcaption",
    Figure "figure", Font "font", Footer "footer", Form "form", H1 "h1", H2 "h2", H3 "h3", H4 "h4", H5 "h5", H6 "h6",
    Head "head", Header "header", Hr "hr", Html "html", I "i", Iframe "iframe", Img "img", Input "input", Ins "ins",
    Kbd "kbd", Label "label", Legend "legend", Li "li", Link "link", Main "main", Mark "mark", Meta "meta", Nav "nav",
    Noscript "noscript", Object "object", Ol "ol", Optgroup "optgroup", Option "option", P "p", Picture "picture",
    Pre "pre", Q "q", S "s", Samp "samp", Script "script", Section "section", Select "select", Small "small",
    Source "source", Span "span", Strike "strike", Strong "strong", Style "style", Sub "sub", Summary "summary",
    Sup "sup", Svg "svg", Table "table", Tbody "tbody", Td "td", Template "template", Textarea "textarea",
    Tfoot "tfoot", Th "th", Thead "thead", Title "title", Tr "tr", Track "track", Tt "tt", U "u", Ul "ul", Var "var",
    Video "video", Wbr "wbr",
}

impl Tag {
    pub fn name(self) -> &'static str {
        NAMES[self as usize]
    }

    pub fn of(name: &[u16]) -> Tag {
        for (i, n) in NAMES.iter().enumerate().skip(3) {
            if eq_ci(name, n) {
                return ALL[i];
            }
        }
        Tag::Unknown
    }

    pub fn void(self) -> bool {
        use Tag::*;
        matches!(self, Base | Br | Col | Embed | Hr | Img | Input | Link | Meta | Source | Track | Wbr)
    }

    /// Starting one of these ends an open paragraph.
    fn ends_p(self) -> bool {
        use Tag::*;
        matches!(
            self,
            Address
                | Article
                | Aside
                | Blockquote
                | Center
                | Details
                | Div
                | Dl
                | Fieldset
                | Figcaption
                | Figure
                | Footer
                | Form
                | H1
                | H2
                | H3
                | H4
                | H5
                | H6
                | Header
                | Hr
                | Main
                | Nav
                | Ol
                | P
                | Pre
                | Section
                | Table
                | Ul
                | Summary
        )
    }

    fn heading(self) -> bool {
        use Tag::*;
        matches!(self, H1 | H2 | H3 | H4 | H5 | H6)
    }
}

#[derive(Clone, Copy)]
pub struct Node {
    pub tag: Tag,
    /// Index of the computed style (elements; webcss.rs).
    pub style: u16,
    pub parent: u32,
    pub first: u32,
    pub last: u32,
    pub next: u32,
    /// Text: its range of the source. Element: the range of its attributes inside the start tag.
    pub a: u32,
    pub b: u32,
}

pub fn eq_ci(s: &[u16], w: &str) -> bool {
    s.len() == w.len() && s.iter().zip(w.bytes()).all(|(&c, b)| c < 128 && (c as u8).to_ascii_lowercase() == b)
}

pub fn eq16(s: &[u16], w: &str) -> bool {
    let mut it = s.iter();
    for c in w.encode_utf16() {
        if it.next() != Some(&c) {
            return false;
        }
    }
    it.next().is_none()
}

pub fn is_ws(c: u16) -> bool {
    matches!(c, 0x20 | 9 | 10 | 12 | 13)
}

fn alpha(c: u16) -> bool {
    c < 128 && (c as u8).is_ascii_alphabetic()
}

fn name_char(c: u16) -> bool {
    c < 128 && ((c as u8).is_ascii_alphanumeric() || c == b'-' as u16 || c == b':' as u16 || c == b'_' as u16)
}

fn find_ci(s: &[u16], from: usize, pat: &str) -> Option<usize> {
    let n = pat.len();
    (from..s.len().saturating_sub(n - 1)).find(|&k| eq_ci(&s[k..k + n], pat))
}

/// From just after a tag's name: (end of the attributes, position after the closing `>`).
fn tag_end(s: &[u16], mut i: usize) -> (usize, usize) {
    let n = s.len();
    while i < n {
        match s[i] {
            0x3E => return (if i > 0 && s[i - 1] == 0x2F { i - 1 } else { i }, i + 1),
            q @ (0x22 | 0x27) => {
                i += 1;
                while i < n && s[i] != q {
                    i += 1;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    (n, n)
}

struct Builder {
    nodes: Vec<Node>,
    /// The open elements, innermost last.
    open: Vec<u32>,
    /// The page's `html` and `body` elements, once they exist.
    html: u32,
    body: u32,
}

impl Builder {
    fn add(&mut self, tag: Tag, a: usize, b: usize) -> u32 {
        let parent = *self.open.last().unwrap_or(&0);
        let i = self.nodes.len() as u32;
        self.nodes.push(Node { tag, style: 0, parent, first: NONE, last: NONE, next: NONE, a: a as u32, b: b as u32 });
        let last = self.nodes[parent as usize].last;
        if last == NONE {
            self.nodes[parent as usize].first = i;
        } else {
            self.nodes[last as usize].next = i;
        }
        self.nodes[parent as usize].last = i;
        i
    }

    /// Every page has an `html` element, written or not.
    fn need_html(&mut self) {
        if self.html == NONE {
            self.open.truncate(1);
            self.html = self.add(Tag::Html, 0, 0);
            self.open.push(self.html);
        }
    }

    /// Content starts the `body` (and ends the head) where the page didn't.
    fn need_body(&mut self) {
        self.need_html();
        if self.body == NONE {
            self.open.truncate(2);
            self.body = self.add(Tag::Body, 0, 0);
            self.open.push(self.body);
        }
    }

    fn top(&self) -> Tag {
        self.nodes[*self.open.last().unwrap_or(&0) as usize].tag
    }

    /// Close the innermost open element that is one of `which`, looking no further out than a `stop`.
    fn close(&mut self, which: &[Tag], stop: &[Tag]) -> bool {
        for k in (1..self.open.len()).rev() {
            let t = self.nodes[self.open[k] as usize].tag;
            if which.contains(&t) {
                self.open.truncate(k);
                return true;
            }
            if stop.contains(&t) {
                break;
            }
        }
        false
    }
}

/// Parse `s` into a tree whose root is node 0.
pub fn parse(s: &[u16]) -> Vec<Node> {
    use Tag::*;
    const CELL: [Tag; 6] = [Td, Th, Caption, Table, Button, Object];
    let root = Node { tag: Root, style: 0, parent: NONE, first: NONE, last: NONE, next: NONE, a: 0, b: 0 };
    let mut b = Builder { nodes: vec![root], open: vec![0], html: NONE, body: NONE };
    let n = s.len();
    let mut i = 0;
    while i < n {
        let tagish = |k: usize| s[k] == 0x3C && k + 1 < n && (alpha(s[k + 1]) || matches!(s[k + 1], 0x2F | 0x21 | 0x3F));
        if !tagish(i) {
            let mut j = i + 1;
            while j < n && !tagish(j) {
                j += 1;
            }
            // white space between the parts of a table, a list or the page itself is nothing
            let blank = s[i..j].iter().all(|&c| is_ws(c));
            let structural = matches!(b.top(), Root | Html | Head | Table | Thead | Tbody | Tfoot | Tr | Ul | Ol | Dl | Select | Colgroup);
            if !(blank && structural) {
                if !blank {
                    b.need_body();
                }
                b.add(Text, i, j);
            }
            i = j;
            continue;
        }
        if s[i + 1] == 0x21 || s[i + 1] == 0x3F {
            // comment, doctype, processing instruction
            i = if s[i..n.min(i + 4)] == [0x3C, 0x21, 0x2D, 0x2D] {
                (i + 4..n.saturating_sub(2)).find(|&k| s[k] == 0x2D && s[k + 1] == 0x2D && s[k + 2] == 0x3E).map_or(n, |k| k + 3)
            } else {
                (i..n).find(|&k| s[k] == 0x3E).map_or(n, |k| k + 1)
            };
            continue;
        }
        let close = s[i + 1] == 0x2F;
        let ns = i + 1 + close as usize;
        let mut ne = ns;
        while ne < n && name_char(s[ne]) {
            ne += 1;
        }
        let tag = Tag::of(&s[ns..ne]);
        let (ae, end) = tag_end(s, ne);
        i = end;
        if close {
            match tag {
                Unknown | Br | Html | Body => {}
                // a table part closes whatever is open inside it; anything else stays inside its cell
                Table | Thead | Tbody | Tfoot | Tr | Td | Th | Caption => {
                    b.close(&[tag], &[Table]);
                }
                _ => {
                    b.close(&[tag], &CELL);
                }
            }
            continue;
        }
        // what starting this element ends
        match tag {
            Html | Body => {
                // written late or twice: its attributes still count
                let had = if tag == Html { b.html } else { b.body };
                if had == NONE {
                    if tag == Body {
                        b.need_html();
                        b.open.truncate(2);
                    }
                    let node = b.add(tag, ne, ae);
                    b.open.push(node);
                    if tag == Html { b.html = node } else { b.body = node }
                } else if b.nodes[had as usize].a == b.nodes[had as usize].b {
                    (b.nodes[had as usize].a, b.nodes[had as usize].b) = (ne as u32, ae as u32);
                }
                continue;
            }
            Head => {
                b.need_html();
                if b.body != NONE || b.nodes.iter().any(|x| x.tag == Head) {
                    continue;
                }
            }
            Title | Meta | Link | Style | Script | Base | Template if b.body == NONE => b.need_html(),
            _ => b.need_body(),
        }
        match tag {
            Li => {
                b.close(&[Li], &[Ul, Ol, Td, Th, Table]);
            }
            Dt | Dd => {
                b.close(&[Dt, Dd], &[Dl, Td, Th, Table]);
            }
            Tr => {
                b.close(&[Tr], &[Table]);
            }
            Td | Th => {
                b.close(&[Td, Th], &[Tr, Table]);
            }
            Thead | Tbody | Tfoot => {
                b.close(&[Thead, Tbody, Tfoot], &[Table]);
            }
            Option | Optgroup if b.top() == Option => {
                b.open.pop();
            }
            _ => {}
        }
        if tag.ends_p() {
            b.close(&[P], &CELL);
        }
        if tag.heading() && b.top().heading() {
            b.open.pop();
        }
        let node = b.add(tag, ne, ae);
        if tag.void() {
            continue;
        }
        if matches!(tag, Script | Style | Textarea | Title) {
            // raw text up to the closing tag
            let stop = find_ci(s, i, &format!("</{}", tag.name())).unwrap_or(n);
            if tag != Script && stop > i {
                b.open.push(node);
                b.add(Text, i, stop);
                b.open.pop();
            }
            i = tag_end(s, (stop + 2 + tag.name().len()).min(n)).1;
            continue;
        }
        // <x/> closes itself only where HTML doesn't know the element (SVG, custom elements)
        if tag == Unknown && ae < end && s[ae] == 0x2F {
            continue;
        }
        b.open.push(node);
    }
    b.nodes.shrink_to_fit();
    b.nodes
}

/// The attributes in `s[a..b)`: (name, value) pairs, values as written (entities and all).
pub fn attrs(s: &[u16], a: u32, b: u32) -> impl Iterator<Item = (&[u16], &[u16])> {
    let end = (b as usize).min(s.len());
    let mut i = (a as usize).min(end);
    core::iter::from_fn(move || {
        while i < end && (is_ws(s[i]) || s[i] == 0x2F) {
            i += 1;
        }
        if i >= end {
            return None;
        }
        let ns = i;
        while i < end && !is_ws(s[i]) && s[i] != 0x3D && s[i] != 0x2F {
            i += 1;
        }
        let name = &s[ns..i];
        while i < end && is_ws(s[i]) {
            i += 1;
        }
        if i >= end || s[i] != 0x3D {
            return Some((name, &s[i..i]));
        }
        i += 1;
        while i < end && is_ws(s[i]) {
            i += 1;
        }
        let v = if i < end && (s[i] == 0x22 || s[i] == 0x27) {
            let q = s[i];
            let vs = i + 1;
            i = vs;
            while i < end && s[i] != q {
                i += 1;
            }
            let v = &s[vs..i];
            i = (i + 1).min(end);
            v
        } else {
            let vs = i;
            while i < end && !is_ws(s[i]) {
                i += 1;
            }
            &s[vs..i]
        };
        Some((name, v))
    })
}

pub fn attr<'a>(s: &'a [u16], n: &Node, name: &str) -> Option<&'a [u16]> {
    attrs(s, n.a, n.b).find(|(k, _)| eq_ci(k, name)).map(|(_, v)| v)
}

/// An attribute's value as text, entities decoded.
pub fn attr_str(s: &[u16], n: &Node, name: &str) -> Option<String> {
    attr(s, n, name).map(|v| {
        let mut out = Vec::with_capacity(v.len());
        decode(v, &mut out);
        String::from_utf16_lossy(&out)
    })
}

const ENTITIES: &[(&str, u32)] = &[
    ("amp", 38),
    ("lt", 60),
    ("gt", 62),
    ("quot", 34),
    ("apos", 39),
    ("nbsp", 160),
    ("copy", 169),
    ("reg", 174),
    ("trade", 8482),
    ("mdash", 8212),
    ("ndash", 8211),
    ("hellip", 8230),
    ("laquo", 171),
    ("raquo", 187),
    ("lsquo", 8216),
    ("rsquo", 8217),
    ("ldquo", 8220),
    ("rdquo", 8221),
    ("bull", 8226),
    ("middot", 183),
    ("times", 215),
    ("divide", 247),
    ("larr", 8592),
    ("rarr", 8594),
    ("uarr", 8593),
    ("darr", 8595),
    ("harr", 8596),
    ("euro", 8364),
    ("pound", 163),
    ("yen", 165),
    ("cent", 162),
    ("deg", 176),
    ("plusmn", 177),
    ("micro", 181),
    ("para", 182),
    ("sect", 167),
    ("frac12", 189),
    ("frac14", 188),
    ("frac34", 190),
    ("sup2", 178),
    ("sup3", 179),
    ("check", 10003),
    ("cross", 10007),
    ("star", 9734),
    ("hearts", 9829),
    ("infin", 8734),
    ("ne", 8800),
    ("le", 8804),
    ("ge", 8805),
    ("asymp", 8776),
    ("minus", 8722),
    ("shy", 173),
    ("ensp", 8194),
    ("emsp", 8195),
    ("thinsp", 8201),
    ("zwj", 8205),
    ("zwnj", 8204),
    ("eacute", 233),
    ("egrave", 232),
    ("agrave", 224),
    ("aacute", 225),
    ("ouml", 246),
    ("uuml", 252),
    ("auml", 228),
    ("szlig", 223),
    ("ccedil", 231),
    ("ntilde", 241),
    ("iexcl", 161),
    ("iquest", 191),
    ("lang", 10216),
    ("rang", 10217),
];

/// Append `s` to `out` with its character references replaced.
pub fn decode(s: &[u16], out: &mut Vec<u16>) {
    let n = s.len();
    let mut i = 0;
    while i < n {
        if s[i] != 0x26 {
            out.push(s[i]);
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < n && j - i < 12 && (name_char(s[j]) || s[j] == 0x23) && s[j] != 0x3A {
            j += 1;
        }
        let name = String::from_utf16_lossy(&s[i + 1..j]);
        let code = if let Some(num) = name.strip_prefix('#') {
            match num.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => num.parse().ok(),
            }
        } else {
            ENTITIES.iter().find(|(k, _)| *k == name).map(|&(_, v)| v)
        };
        match code.and_then(char::from_u32) {
            Some(c) => {
                let mut b = [0u16; 2];
                out.extend_from_slice(c.encode_utf16(&mut b));
                i = if j < n && s[j] == 0x3B { j + 1 } else { j };
            }
            None => {
                out.push(s[i]);
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// The tree as text: `tag(children)` and `"text"`.
    fn show(s: &[u16], v: &[Node], i: u32) -> String {
        let n = &v[i as usize];
        if n.tag == Tag::Text {
            return format!("\"{}\"", String::from_utf16_lossy(&s[n.a as usize..n.b as usize]));
        }
        let mut kids = Vec::new();
        let mut c = n.first;
        while c != NONE {
            kids.push(show(s, v, c));
            c = v[c as usize].next;
        }
        if kids.is_empty() { n.tag.name().to_string() } else { format!("{}({})", n.tag.name(), kids.join(" ")) }
    }

    /// The whole tree if the expectation shows it, else just what is in the body.
    fn tree(src: &str) -> String {
        let s = u(src);
        let v = parse(&s);
        let all = show(&s, &v, 0);
        match all.strip_prefix("#root(html(body(") {
            Some(inner) if !src.contains("<html") && !src.contains("<head") && !src.contains("<style") => {
                inner[..inner.len() - 3].to_string()
            }
            _ => all,
        }
    }

    #[test]
    fn trees() {
        assert_eq!(tree("<p>a<b>b</b></p>"), "p(\"a\" b(\"b\"))");
        // implied ends: paragraphs, list items, table parts
        assert_eq!(tree("<p>one<p>two<div>x</div>"), "p(\"one\") p(\"two\") div(\"x\")");
        assert_eq!(tree("<ul><li>a<li>b<ul><li>c</ul><li>d</ul>"), "ul(li(\"a\") li(\"b\" ul(li(\"c\"))) li(\"d\"))");
        assert_eq!(tree("<table><tr><td>1<td>2<tr><th>3</table>x"), "table(tr(td(\"1\") td(\"2\")) tr(th(\"3\"))) \"x\"");
        // void elements, comments, a stray end tag and a stray <
        assert_eq!(tree("a<br>b<!-- c --><img src=x></span> 1 < 2"), "\"a\" br \"b\" img \" 1 < 2\"");
        // raw text
        assert_eq!(
            tree("<style>a > b {}</style><script>if (a<b) {}</script><p>x"),
            "#root(html(style(\"a > b {}\") script body(p(\"x\"))))"
        );
        assert_eq!(
            tree("<!DOCTYPE html><html><head><title>T</title></head><body><h1>H</h1></body></html>"),
            "#root(html(head(title(\"T\")) body(h1(\"H\"))))"
        );
        // the head ends by itself, and a div inside a cell can't close one outside the table
        assert_eq!(tree("<head><meta charset=utf-8><p>x"), "#root(html(head(meta) body(p(\"x\"))))");
        // html and body are there even when they come late or not at all
        assert_eq!(tree("<p>x<body class=b>y"), "p(\"x\" \"y\")");
        assert_eq!(tree("<div><table><tr><td></div>x</table>"), "div(table(tr(td(\"x\"))))");
    }

    #[test]
    fn attributes() {
        let s = u("<a href=\"x?a=1&amp;b=2\" CLASS='one two' hidden data-x=3>");
        let v = parse(&s);
        let a = v.iter().find(|n| n.tag == Tag::A).unwrap();
        assert_eq!(attr_str(&s, a, "href").as_deref(), Some("x?a=1&b=2"));
        assert_eq!(attr_str(&s, a, "class").as_deref(), Some("one two"));
        assert_eq!(attr_str(&s, a, "hidden").as_deref(), Some(""));
        assert_eq!(attr_str(&s, a, "data-x").as_deref(), Some("3"));
        assert!(attr(&s, a, "nope").is_none());
        let mut out = Vec::new();
        decode(&u("a &lt; b &amp;&amp; c &#65;&#x42; &nope; &copy 5"), &mut out);
        assert_eq!(String::from_utf16_lossy(&out), "a < b && c AB &nope; \u{a9} 5");
    }
}
