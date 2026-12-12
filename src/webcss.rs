//! CSS for the in-app preview (webpane.rs): style sheets, selectors, the cascade and computed styles.
//!
//! Memory rule: the sheets live only while the cascade runs. What stays is one computed `Style` per
//! distinct result (elements that come out the same share it) and a 2-byte index in each node.

use crate::webdom::{self, NONE, Node, Tag, attr, eq_ci, eq16};
use std::collections::BTreeMap;

/// Colours are 0xAABBGGRR (a COLORREF with alpha on top); 0 is transparent.
pub const BLACK: u32 = 0xFF00_0000;
/// A border colour that follows the text colour.
const CURRENT: u32 = 1;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Len {
    pub px: f32,
    pub pct: f32,
    pub auto: bool,
}

impl Len {
    pub const ZERO: Len = Len { px: 0.0, pct: 0.0, auto: false };
    pub const AUTO: Len = Len { px: 0.0, pct: 0.0, auto: true };
    pub fn px(v: f32) -> Len {
        Len { px: v, pct: 0.0, auto: false }
    }
    /// The length against `base` (what a percentage is of); auto is 0.
    pub fn at(self, base: i32) -> i32 {
        ((self.px + self.pct * base as f32 / 100.0).round() as i32).clamp(-FAR, FAR)
    }
    /// A length that doesn't depend on the container.
    pub fn fixed(self) -> Option<i32> {
        (!self.auto && self.pct == 0.0).then(|| (self.px.round() as i32).clamp(-FAR, FAR))
    }
}

/// No length is longer than this many pixels, whatever the page asks for: sums of lengths must
/// stay well inside a 32-bit number.
pub const FAR: i32 = 1 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Display {
    None,
    Inline,
    Block,
    InlineBlock,
    ListItem,
    Flex,
    InlineFlex,
    Grid,
    Table,
    RowGroup,
    Row,
    Cell,
    Caption,
}

/// A grid column: `v` in px, fr or percent. Unit 4 is auto-fit with a least width of `v`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Track {
    pub v: f32,
    pub unit: u8,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Style {
    pub display: Display,
    /// 0 static, 1 relative, 2 absolute or fixed.
    pub position: u8,
    /// 0 none, 1 left, 2 right.
    pub float: u8,
    pub clear: bool,
    pub hidden: bool,
    pub border_box: bool,
    pub color: u32,
    pub bg: u32,
    /// The far end of a gradient that starts at `bg` (0: a plain colour), left to right if `grad_h`.
    pub bg2: u32,
    pub grad_h: bool,
    /// Index into the page's font families.
    pub family: u16,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    /// 1 underline, 2 line-through.
    pub deco: u8,
    /// 1 uppercase, 2 lowercase, 3 capitalize.
    pub transform: u8,
    /// Line height: px if positive, a multiple of the font size if negative, 0 for normal.
    pub lh: f32,
    /// 0 left, 1 center, 2 right.
    pub align: u8,
    /// 0 normal, 1 nowrap, 2 pre, 3 pre-wrap, 4 pre-line.
    pub ws: u8,
    /// 0 baseline, 1 sub, 2 super, 3 middle, 4 top, 5 bottom.
    pub valign: u8,
    pub break_any: bool,
    /// Top, right, bottom, left.
    pub margin: [Len; 4],
    pub padding: [Len; 4],
    pub bw: [f32; 4],
    pub bstyle: [u8; 4],
    pub bc: [u32; 4],
    pub radius: f32,
    pub width: Len,
    pub height: Len,
    pub min_w: Len,
    pub max_w: Len,
    pub min_h: Len,
    pub max_h: Len,
    pub inset: [Len; 4],
    /// 0 none, 1 disc, 2 circle, 3 square, 4 decimal, 5 lower-alpha, 6 upper-alpha, 7 lower-roman, 8 upper-roman.
    pub list: u8,
    pub column: bool,
    pub wrap: bool,
    /// 0 start, 1 center, 2 end, 3 space-between, 4 space-around, 5 space-evenly.
    pub justify: u8,
    /// 0 stretch, 1 start, 2 center, 3 end; `self_` 255 is "as the container says".
    pub items: u8,
    pub self_: u8,
    pub gap: [f32; 2],
    pub grow: f32,
    pub shrink: f32,
    pub basis: Len,
    /// 1 + index into the page's grid templates; 0 for none.
    pub grid: u16,
    /// Grid columns spanned (255: the whole row).
    pub span: u8,
    pub collapse: bool,
    pub spacing: f32,
}

impl Style {
    pub fn initial(k: f32) -> Style {
        Style {
            display: Display::Inline,
            position: 0,
            float: 0,
            clear: false,
            hidden: false,
            border_box: false,
            color: BLACK,
            bg: 0,
            bg2: 0,
            grad_h: false,
            family: 0,
            size: 16.0 * k,
            weight: 400,
            italic: false,
            deco: 0,
            transform: 0,
            lh: 0.0,
            align: 0,
            ws: 0,
            valign: 0,
            break_any: false,
            margin: [Len::ZERO; 4],
            padding: [Len::ZERO; 4],
            bw: [3.0 * k; 4],
            bstyle: [0; 4],
            bc: [CURRENT; 4],
            radius: 0.0,
            width: Len::AUTO,
            height: Len::AUTO,
            min_w: Len::ZERO,
            max_w: Len::AUTO,
            min_h: Len::ZERO,
            max_h: Len::AUTO,
            inset: [Len::AUTO; 4],
            list: 1,
            column: false,
            wrap: false,
            justify: 0,
            items: 0,
            self_: 255,
            gap: [0.0; 2],
            grow: 0.0,
            shrink: 1.0,
            basis: Len::AUTO,
            grid: 0,
            span: 1,
            collapse: false,
            spacing: 0.0,
        }
    }

    /// The width of border `i` as drawn (none until it has a style).
    pub fn border(&self, i: usize) -> i32 {
        if self.bstyle[i] == 0 {
            0
        } else {
            let w = (self.bw[i].round() as i32).min(1 << 14);
            if self.bw[i] > 0.0 { w.max(1) } else { 0 }
        }
    }

    pub fn line_height(&self, natural: i32) -> i32 {
        if self.lh > 0.0 {
            (self.lh.round() as i32).min(1 << 14)
        } else if self.lh < 0.0 {
            ((-self.lh * self.size).round() as i32).min(1 << 14)
        } else {
            natural
        }
    }

    pub fn block_level(&self) -> bool {
        use Display::*;
        matches!(self.display, Block | ListItem | Flex | Grid | Table | RowGroup | Row | Cell | Caption)
    }

    fn inherit(&self, k: f32) -> Style {
        let mut s = Style::initial(k);
        s.color = self.color;
        s.family = self.family;
        s.size = self.size;
        s.weight = self.weight;
        s.italic = self.italic;
        s.deco = self.deco;
        s.transform = self.transform;
        s.lh = self.lh;
        s.align = self.align;
        s.ws = self.ws;
        s.break_any = self.break_any;
        s.list = self.list;
        s.hidden = self.hidden;
        s.collapse = self.collapse;
        s.spacing = self.spacing;
        s
    }

    fn key(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |v: u32| {
            h ^= v as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        };
        mix(self.display as u32);
        mix(self.color);
        mix(self.bg);
        mix(self.size.to_bits());
        mix(self.weight as u32 | (self.family as u32) << 16);
        mix(self.margin[0].px.to_bits());
        mix(self.margin[3].px.to_bits());
        mix(self.padding[0].px.to_bits());
        mix(self.padding[3].px.to_bits());
        mix(self.width.px.to_bits() ^ self.width.pct.to_bits());
        mix(self.bw[0].to_bits() ^ self.bstyle[0] as u32);
        mix(self.deco as u32 | (self.align as u32) << 8 | (self.italic as u32) << 16);
        h
    }
}

// ---- values ---------------------------------------------------------------------------------------------

const NAMED: &str = "black 000000 white ffffff red ff0000 green 008000 blue 0000ff yellow ffff00 gray 808080 grey 808080 \
silver c0c0c0 maroon 800000 olive 808000 lime 00ff00 aqua 00ffff cyan 00ffff teal 008080 navy 000080 fuchsia ff00ff \
magenta ff00ff purple 800080 orange ffa500 pink ffc0cb brown a52a2a gold ffd700 indigo 4b0082 violet ee82ee tan d2b48c \
beige f5f5dc ivory fffff0 khaki f0e68c coral ff7f50 salmon fa8072 tomato ff6347 crimson dc143c orchid da70d6 plum dda0dd \
lavender e6e6fa turquoise 40e0d0 skyblue 87ceeb steelblue 4682b4 royalblue 4169e1 slateblue 6a5acd slategray 708090 \
slategrey 708090 dimgray 696969 dimgrey 696969 darkgray a9a9a9 darkgrey a9a9a9 lightgray d3d3d3 lightgrey d3d3d3 \
gainsboro dcdcdc whitesmoke f5f5f5 snow fffafa linen faf0e6 seashell fff5ee aliceblue f0f8ff ghostwhite f8f8ff \
honeydew f0fff0 mintcream f5fffa azure f0ffff lightblue add8e6 lightgreen 90ee90 lightpink ffb6c1 lightyellow ffffe0 \
lightcyan e0ffff lightcoral f08080 lightsalmon ffa07a lightskyblue 87cefa lightsteelblue b0c4de lightseagreen 20b2aa \
lightslategray 778899 darkblue 00008b darkgreen 006400 darkred 8b0000 darkcyan 008b8b darkmagenta 8b008b \
darkorange ff8c00 darkviolet 9400d3 darkkhaki bdb76b darkolivegreen 556b2f darkorchid 9932cc darksalmon e9967a \
darkseagreen 8fbc8f darkslateblue 483d8b darkslategray 2f4f4f darkslategrey 2f4f4f darkturquoise 00ced1 \
darkgoldenrod b8860b deeppink ff1493 deepskyblue 00bfff dodgerblue 1e90ff firebrick b22222 forestgreen 228b22 \
goldenrod daa520 greenyellow adff2f hotpink ff69b4 indianred cd5c5c lawngreen 7cfc00 limegreen 32cd32 \
mediumblue 0000cd mediumpurple 9370db mediumseagreen 3cb371 mediumslateblue 7b68ee mediumturquoise 48d1cc \
mediumvioletred c71585 midnightblue 191970 mistyrose ffe4e1 moccasin ffe4b5 navajowhite ffdead oldlace fdf5e6 \
olivedrab 6b8e23 orangered ff4500 palegoldenrod eee8aa palegreen 98fb98 paleturquoise afeeee palevioletred db7093 \
papayawhip ffefd5 peachpuff ffdab9 peru cd853f powderblue b0e0e6 rosybrown bc8f8f saddlebrown 8b4513 sandybrown f4a460 \
seagreen 2e8b57 sienna a0522d springgreen 00ff7f thistle d8bfd8 wheat f5deb3 yellowgreen 9acd32 chocolate d2691e \
cadetblue 5f9ea0 cornflowerblue 6495ed cornsilk fff8dc burlywood deb887 blueviolet 8a2be2 bisque ffe4c4 \
blanchedalmond ffebcd antiquewhite faebd7 aquamarine 7fffd4 chartreuse 7fff00 floralwhite fffaf0 lemonchiffon fffacd \
lavenderblush fff0f5 mediumaquamarine 66cdaa mediumorchid ba55d3 mediumspringgreen 00fa9a rebeccapurple 663399";

fn rgba(r: f32, g: f32, b: f32, a: f32) -> u32 {
    let c = |v: f32| v.round().clamp(0.0, 255.0) as u32;
    (c(a * 255.0) << 24) | (c(b) << 16) | (c(g) << 8) | c(r)
}

/// The arguments of `name(...)` at the start of `v`.
fn func<'a>(v: &'a str, name: &str) -> Option<&'a str> {
    let rest = v.strip_prefix(name)?.strip_prefix('(')?;
    Some(rest.strip_suffix(')').unwrap_or(rest))
}

/// Split at top-level separators (outside parentheses and quotes).
fn split_top(v: &str, sep: impl Fn(char) -> bool) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start, mut quote) = (0i32, 0usize, None::<char>);
    for (i, c) in v.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '(' => depth += 1,
                ')' => depth -= 1,
                _ if depth == 0 && sep(c) => {
                    if i > start {
                        out.push(v[start..i].trim());
                    }
                    start = i + c.len_utf8();
                }
                _ => {}
            },
        }
    }
    if start < v.len() && !v[start..].trim().is_empty() {
        out.push(v[start..].trim());
    }
    out
}

fn words(v: &str) -> Vec<&str> {
    split_top(v, |c| c.is_whitespace())
}

pub fn color(v: &str) -> Option<u32> {
    let v = v.trim();
    let l = v.to_ascii_lowercase();
    if let Some(h) = l.strip_prefix('#') {
        let d: Vec<u32> = h.chars().map(|c| c.to_digit(16)).collect::<Option<_>>()?;
        let (r, g, b, a) = match d.len() {
            3 | 4 => (d[0] * 17, d[1] * 17, d[2] * 17, if d.len() == 4 { d[3] * 17 } else { 255 }),
            6 | 8 => (d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5], if d.len() == 8 { d[6] * 16 + d[7] } else { 255 }),
            _ => return None,
        };
        return Some((a << 24) | (b << 16) | (g << 8) | r);
    }
    if l == "transparent" {
        return Some(0);
    }
    for (name, hsl) in [("rgba", false), ("rgb", false), ("hsla", true), ("hsl", true)] {
        if let Some(args) = func(&l, name) {
            let p: Vec<&str> = split_top(args, |c| c == ',' || c == '/' || c.is_whitespace());
            if p.len() < 3 {
                return None;
            }
            let num = |s: &str, full: f32| -> Option<f32> {
                match s.strip_suffix('%') {
                    Some(n) => n.parse::<f32>().ok().map(|x| x * full / 100.0),
                    None => s.trim_end_matches("deg").parse::<f32>().ok(),
                }
            };
            let a = if p.len() > 3 { num(p[3], 1.0)? } else { 1.0 };
            if !hsl {
                return Some(rgba(num(p[0], 255.0)?, num(p[1], 255.0)?, num(p[2], 255.0)?, a));
            }
            let (h, s, li) =
                (num(p[0], 360.0)?.rem_euclid(360.0) / 360.0, num(p[1], 1.0)?.clamp(0.0, 1.0), num(p[2], 1.0)?.clamp(0.0, 1.0));
            let q = if li < 0.5 { li * (1.0 + s) } else { li + s - li * s };
            let pp = 2.0 * li - q;
            let hue = |mut t: f32| {
                t = t.rem_euclid(1.0);
                if t < 1.0 / 6.0 {
                    pp + (q - pp) * 6.0 * t
                } else if t < 0.5 {
                    q
                } else if t < 2.0 / 3.0 {
                    pp + (q - pp) * (2.0 / 3.0 - t) * 6.0
                } else {
                    pp
                }
            };
            return Some(rgba(hue(h + 1.0 / 3.0) * 255.0, hue(h) * 255.0, hue(h - 1.0 / 3.0) * 255.0, a));
        }
    }
    let mut it = NAMED.split_ascii_whitespace();
    while let (Some(n), Some(h)) = (it.next(), it.next()) {
        if n == l {
            let x = u32::from_str_radix(h, 16).ok()?;
            return Some(0xFF00_0000 | ((x & 0xFF) << 16) | (x & 0xFF00) | (x >> 16));
        }
    }
    None
}

// ---- selectors and sheets ------------------------------------------------------------------------------

#[derive(Debug)]
enum Pseudo {
    First,
    Last,
    Only,
    Nth(i32, i32, bool, bool), // an+b, from the end?, of its type?
    Root,
    Empty,
    Link,
    Not(Box<Simple>),
}

#[derive(Default, Debug)]
struct Simple {
    tag: Option<Tag>,
    /// The name, when the element isn't one the parser knows.
    name: String,
    id: String,
    classes: Vec<String>,
    /// (name, operator, value): 0 present, `=`, `~`, `^`, `$`, `*`, `|`.
    attrs: Vec<(String, u8, String)>,
    pseudo: Vec<Pseudo>,
}

struct Rule {
    /// The compound selectors from the right; each with how it relates to the one on its left:
    /// b' ' descendant, b'>' child, b'+' next sibling, b'~' later sibling.
    parts: Vec<(Simple, u8)>,
    spec: u32,
    d0: u32,
    d1: u32,
}

pub struct Decl {
    name: String,
    val: String,
    imp: bool,
}

/// What media queries are asked about.
#[derive(Clone, Copy)]
pub struct Env {
    /// The pane's width and height in CSS px.
    pub vw: f32,
    pub vh: f32,
    pub dark: bool,
}

#[derive(Default)]
pub struct Sheet {
    rules: Vec<Rule>,
    decls: Vec<Decl>,
    /// `@import`ed files, for the caller to load and add.
    pub imports: Vec<String>,
}

fn nth(arg: &str) -> Option<(i32, i32)> {
    let a = arg.replace(' ', "").to_ascii_lowercase();
    match a.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    match a.split_once('n') {
        None => a.parse().ok().map(|b| (0, b)),
        Some((x, y)) => {
            let x = match x {
                "" | "+" => 1,
                "-" => -1,
                _ => x.parse().ok()?,
            };
            let y = if y.is_empty() { 0 } else { y.parse().ok()? };
            Some((x, y))
        }
    }
}

/// One compound selector (`a.b#c[d]:e`). None if it can never match here (`:hover`, `::before`).
fn simple(s: &str) -> Option<Simple> {
    let mut out = Simple::default();
    let b = s.as_bytes();
    let ident = |from: usize| {
        let mut j = from;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'-' || b[j] == b'_' || b[j] >= 128 || b[j] == b'\\') {
            j += 1;
        }
        j
    };
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'*' => i += 1,
            b'#' => {
                let j = ident(i + 1);
                out.id = s[i + 1..j].replace('\\', "");
                i = j;
            }
            b'.' => {
                let j = ident(i + 1);
                out.classes.push(s[i + 1..j].replace('\\', ""));
                i = j;
            }
            b'[' => {
                let j = s[i..].find(']')? + i;
                let body = &s[i + 1..j];
                let (name, op, val) = match body.find('=') {
                    None => (body, 0u8, ""),
                    Some(e) => {
                        let (n, op) = match body.as_bytes()[e.saturating_sub(1)] {
                            c @ (b'~' | b'^' | b'$' | b'*' | b'|') if e > 0 => (&body[..e - 1], c),
                            _ => (&body[..e], b'='),
                        };
                        (n, op, body[e + 1..].trim().trim_end_matches(" i").trim_matches(['"', '\'']))
                    }
                };
                out.attrs.push((name.trim().to_ascii_lowercase(), op, val.to_string()));
                i = j + 1;
            }
            b':' => {
                if b.get(i + 1) == Some(&b':') {
                    return None;
                }
                let j = ident(i + 1);
                let name = s[i + 1..j].to_ascii_lowercase();
                let mut arg = "";
                i = j;
                if b.get(j) == Some(&b'(') {
                    let mut depth = 0;
                    let mut k = j;
                    while k < b.len() {
                        match b[k] {
                            b'(' => depth += 1,
                            b')' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        k += 1;
                    }
                    arg = s.get(j + 1..k)?;
                    i = (k + 1).min(b.len());
                }
                out.pseudo.push(match name.as_str() {
                    "first-child" => Pseudo::First,
                    "last-child" => Pseudo::Last,
                    "only-child" => Pseudo::Only,
                    "first-of-type" => Pseudo::Nth(0, 1, false, true),
                    "last-of-type" => Pseudo::Nth(0, 1, true, true),
                    "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                        let (x, y) = nth(arg.split(" of ").next().unwrap_or(arg))?;
                        Pseudo::Nth(x, y, name.contains("last"), name.contains("type"))
                    }
                    "root" => Pseudo::Root,
                    "empty" => Pseudo::Empty,
                    "link" | "any-link" => Pseudo::Link,
                    "not" => Pseudo::Not(Box::new(simple(arg.trim())?)),
                    // states a still picture is never in, and what isn't supported
                    _ => return None,
                });
            }
            _ => {
                let j = ident(i);
                if j == i {
                    return None;
                }
                let name = s[i..j].to_ascii_lowercase();
                let u: Vec<u16> = name.encode_utf16().collect();
                let t = Tag::of(&u);
                out.tag = Some(t);
                if t == Tag::Unknown {
                    out.name = name;
                }
                i = j;
            }
        }
    }
    Some(out)
}

/// A whole selector (`a > b c`), rightmost compound first, and its specificity.
fn selector(s: &str) -> Option<(Vec<(Simple, u8)>, u32)> {
    let s = s.trim();
    let mut parts: Vec<(Simple, u8)> = Vec::new();
    let mut comb = b' ';
    let (mut depth, mut start) = (0, 0);
    let b = s.as_bytes();
    let mut i = 0;
    let flush = |from: usize, to: usize, comb: u8, parts: &mut Vec<(Simple, u8)>| -> Option<()> {
        if to > from {
            let sm = simple(&s[from..to])?;
            // each part records its relation to the one before it (on its left)
            parts.push((sm, comb));
        }
        Some(())
    };
    while i <= b.len() {
        let c = if i < b.len() { b[i] } else { b' ' };
        match c {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'+' | b'~' if depth == 0 => {
                flush(start, i, comb, &mut parts)?;
                if i > start {
                    comb = b' ';
                }
                if c != b' ' && c != b'\t' && c != b'\n' && c != b'\r' {
                    comb = c;
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if parts.is_empty() {
        return None;
    }
    // parts[k].1 is the relation between part k and part k-1; turn the list round so that the
    // rightmost comes first and carries its relation to the next
    let n = parts.len();
    let mut spec = 0u32;
    for (sm, _) in &parts {
        spec += (!sm.id.is_empty()) as u32 * 0x10000
            + (sm.classes.len() + sm.attrs.len() + sm.pseudo.len()) as u32 * 0x100
            + sm.tag.is_some() as u32;
    }
    let combs: Vec<u8> = parts.iter().map(|p| p.1).collect();
    let mut out: Vec<(Simple, u8)> = Vec::with_capacity(n);
    for (k, (sm, _)) in parts.into_iter().enumerate().rev() {
        out.push((sm, combs[k]));
    }
    Some((out, spec))
}

/// `name: value; ...` into declarations.
pub fn declarations(block: &str, out: &mut Vec<Decl>) {
    for d in split_top(block, |c| c == ';') {
        let Some((name, val)) = d.split_once(':') else { continue };
        let name = name.trim();
        if name.is_empty() || val.contains('{') {
            continue;
        }
        let mut val = val.trim();
        let low = val.to_ascii_lowercase();
        let imp = low.ends_with("!important") || low.ends_with("! important");
        if imp {
            val = val[..val.rfind('!').unwrap_or(val.len())].trim();
        }
        let name = if name.starts_with("--") { name.to_string() } else { name.to_ascii_lowercase() };
        out.push(Decl { name, val: val.to_string(), imp });
    }
}

pub fn media(q: &str, env: &Env) -> bool {
    let q = q.to_ascii_lowercase();
    q.split(',').any(|one| {
        let one = one.trim();
        let (neg, one) = match one.strip_prefix("not ") {
            Some(r) => (true, r),
            None => (false, one.strip_prefix("only ").unwrap_or(one)),
        };
        let ok = one.split(" and ").all(|t| {
            let t = t.trim();
            match t {
                "" | "all" | "screen" => return true,
                "print" | "speech" => return false,
                _ => {}
            }
            let Some((f, v)) = t.trim_matches(['(', ')']).split_once(':') else { return false };
            let v = v.trim();
            let px = |v: &str| -> f32 {
                let n: f32 = v.trim_end_matches(|c: char| c.is_ascii_alphabetic()).trim().parse().unwrap_or(0.0);
                if v.ends_with("em") { n * 16.0 } else { n }
            };
            match f.trim() {
                "min-width" => env.vw >= px(v),
                "max-width" => env.vw <= px(v),
                "min-height" => env.vh >= px(v),
                "max-height" => env.vh <= px(v),
                "prefers-color-scheme" => (v == "dark") == env.dark,
                "orientation" => (v == "landscape") == (env.vw >= env.vh),
                "hover" | "any-hover" => v == "hover",
                "pointer" | "any-pointer" => v == "fine",
                _ => false,
            }
        });
        ok != neg
    })
}

impl Sheet {
    /// Add the rules of `css`.
    pub fn add(&mut self, css: &str, env: &Env) {
        // comments out first
        let mut text = String::with_capacity(css.len());
        let mut rest = css;
        while let Some(i) = rest.find("/*") {
            text.push_str(&rest[..i]);
            text.push(' ');
            rest = rest[i + 2..].find("*/").map_or("", |j| &rest[i + 2 + j + 2..]);
        }
        text.push_str(rest);
        self.block(&text, env, 0);
    }

    fn block(&mut self, text: &str, env: &Env, depth: u32) {
        let b = text.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i].is_ascii_whitespace() || b[i] == b'}' || b[i] == b';' {
                i += 1;
                continue;
            }
            // the prelude runs to a `{` or, for a statement, a `;`
            let mut j = i;
            let mut quote = 0u8;
            while j < b.len() && (quote != 0 || (b[j] != b'{' && b[j] != b';')) {
                if quote != 0 {
                    if b[j] == quote {
                        quote = 0;
                    }
                } else if b[j] == b'"' || b[j] == b'\'' {
                    quote = b[j];
                }
                j += 1;
            }
            let prelude = text[i..j].trim();
            if j >= b.len() || b[j] == b';' {
                if let Some(r) = prelude.strip_prefix("@import") {
                    let r =
                        r.trim().trim_start_matches("url(").trim_matches(|c: char| c == '"' || c == '\'' || c == ')' || c.is_whitespace());
                    let r = r.split(['"', '\'', ')']).next().unwrap_or(r);
                    self.imports.push(r.to_string());
                }
                i = j + 1;
                continue;
            }
            // the block, to its matching brace
            let mut k = j + 1;
            let mut level = 1;
            quote = 0;
            while k < b.len() && level > 0 {
                if quote != 0 {
                    if b[k] == quote {
                        quote = 0;
                    }
                } else {
                    match b[k] {
                        b'"' | b'\'' => quote = b[k],
                        b'{' => level += 1,
                        b'}' => level -= 1,
                        _ => {}
                    }
                }
                k += 1;
            }
            let inner = &text[j + 1..(k - (level == 0) as usize).max(j + 1)];
            i = k;
            if let Some(at) = prelude.strip_prefix('@') {
                let (name, cond) =
                    at.split_once(|c: char| c.is_whitespace() || c == '(').map_or((at, ""), |(n, _)| (n, at[n.len()..].trim()));
                let take = match name.to_ascii_lowercase().as_str() {
                    "media" => media(cond, env),
                    "supports" | "layer" => true,
                    _ => false,
                };
                if take && depth < 8 {
                    self.block(inner, env, depth + 1);
                }
                continue;
            }
            let d0 = self.decls.len() as u32;
            declarations(inner, &mut self.decls);
            let d1 = self.decls.len() as u32;
            if d1 == d0 {
                continue;
            }
            for sel in split_top(prelude, |c| c == ',') {
                if let Some((parts, spec)) = selector(sel) {
                    self.rules.push(Rule { parts, spec, d0, d1 });
                }
            }
        }
    }
}

// ---- the cascade ----------------------------------------------------------------------------------------

pub struct Cascade<'a> {
    pub src: &'a [u16],
    pub nodes: &'a mut Vec<Node>,
    pub sheet: &'a Sheet,
    pub env: Env,
    /// Device pixels per CSS px.
    pub k: f32,
    pub styles: Vec<Style>,
    pub families: &'a mut Vec<String>,
    pub grids: &'a mut Vec<Vec<Track>>,
    /// Is a font family installed?
    pub has_font: &'a dyn Fn(&str) -> bool,
    index: BTreeMap<u64, Vec<u16>>,
    by_id: BTreeMap<&'a str, Vec<u32>>,
    by_class: BTreeMap<&'a str, Vec<u32>>,
    by_tag: Vec<Vec<u32>>,
    any: Vec<u32>,
    /// Custom properties in scope, innermost last.
    vars: Vec<(&'a str, String)>,
    rem: f32,
    fonts_known: Vec<(String, bool)>,
}

impl<'a> Cascade<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        src: &'a [u16],
        nodes: &'a mut Vec<Node>,
        sheet: &'a Sheet,
        env: Env,
        k: f32,
        families: &'a mut Vec<String>,
        grids: &'a mut Vec<Vec<Track>>,
        has_font: &'a dyn Fn(&str) -> bool,
    ) -> Cascade<'a> {
        let mut c = Cascade {
            src,
            nodes,
            sheet,
            env,
            k,
            styles: Vec::new(),
            families,
            grids,
            has_font,
            index: BTreeMap::new(),
            by_id: BTreeMap::new(),
            by_class: BTreeMap::new(),
            by_tag: vec![Vec::new(); 128],
            any: Vec::new(),
            vars: Vec::new(),
            rem: 16.0 * k,
            fonts_known: Vec::new(),
        };
        for (i, r) in sheet.rules.iter().enumerate() {
            let sm = &r.parts[0].0;
            let i = i as u32;
            if !sm.id.is_empty() {
                c.by_id.entry(sm.id.as_str()).or_default().push(i);
            } else if let Some(cl) = sm.classes.first() {
                c.by_class.entry(cl.as_str()).or_default().push(i);
            } else if let Some(t) = sm.tag {
                c.by_tag[t as usize].push(i);
            } else {
                c.any.push(i);
            }
        }
        c
    }

    fn node(&self, i: u32) -> &Node {
        &self.nodes[i as usize]
    }

    fn element_before(&self, i: u32) -> Option<u32> {
        let p = self.node(i).parent;
        if p == NONE {
            return None;
        }
        let (mut c, mut prev) = (self.node(p).first, None);
        while c != NONE && c != i {
            if self.node(c).tag != Tag::Text {
                prev = Some(c);
            }
            c = self.node(c).next;
        }
        prev
    }

    /// The 1-based place of `i` among its parent's elements (of its own tag if `typed`), from the
    /// start or the end.
    fn place(&self, i: u32, from_end: bool, typed: bool) -> i32 {
        let n = self.node(i);
        if n.parent == NONE {
            return 1;
        }
        let (mut c, mut before, mut total) = (self.node(n.parent).first, 0, 0);
        let mut seen = false;
        while c != NONE {
            let x = self.node(c);
            if x.tag != Tag::Text && (!typed || x.tag == n.tag) {
                total += 1;
                if !seen {
                    before += 1;
                }
            }
            if c == i {
                seen = true;
            }
            c = x.next;
        }
        if from_end { total - before + 1 } else { before }
    }

    fn simple(&self, sm: &Simple, i: u32) -> bool {
        let n = self.node(i);
        if n.tag == Tag::Text || n.tag == Tag::Root {
            return false;
        }
        if let Some(t) = sm.tag {
            if t != n.tag {
                return false;
            }
            if t == Tag::Unknown {
                let a = n.a as usize;
                if a < sm.name.len() || a > self.src.len() || !eq_ci(&self.src[a - sm.name.len()..a], &sm.name) {
                    return false;
                }
            }
        }
        if !sm.id.is_empty() && !attr(self.src, n, "id").is_some_and(|v| eq16(v, &sm.id)) {
            return false;
        }
        if !sm.classes.is_empty() {
            let Some(cls) = attr(self.src, n, "class") else { return false };
            if !sm.classes.iter().all(|c| cls.split(|&x| webdom::is_ws(x)).any(|w| eq16(w, c))) {
                return false;
            }
        }
        for (name, op, val) in &sm.attrs {
            let Some(v) = attr(self.src, n, name) else { return false };
            let v = String::from_utf16_lossy(v);
            let ok = match op {
                0 => true,
                b'=' => v == *val,
                b'~' => v.split_whitespace().any(|w| w == val),
                b'^' => !val.is_empty() && v.starts_with(val.as_str()),
                b'$' => !val.is_empty() && v.ends_with(val.as_str()),
                b'*' => !val.is_empty() && v.contains(val.as_str()),
                _ => v == *val || v.starts_with(&format!("{val}-")),
            };
            if !ok {
                return false;
            }
        }
        sm.pseudo.iter().all(|p| match p {
            Pseudo::First => self.place(i, false, false) == 1,
            Pseudo::Last => self.place(i, true, false) == 1,
            Pseudo::Only => self.place(i, false, false) == 1 && self.place(i, true, false) == 1,
            Pseudo::Nth(a, b, end, typed) => {
                let k = self.place(i, *end, *typed) - b;
                if *a == 0 { k == 0 } else { k % a == 0 && k / a >= 0 }
            }
            Pseudo::Root => n.tag == Tag::Html,
            Pseudo::Empty => n.first == NONE,
            Pseudo::Link => n.tag == Tag::A && attr(self.src, n, "href").is_some(),
            Pseudo::Not(inner) => !self.simple(inner, i),
        })
    }

    /// Do the parts from `k` on match, given that part `k - 1` matched element `i`?
    fn rest(&self, parts: &[(Simple, u8)], k: usize, i: u32) -> bool {
        if k >= parts.len() {
            return true;
        }
        let sm = &parts[k].0;
        match parts[k - 1].1 {
            b'>' => {
                let p = self.node(i).parent;
                p != NONE && self.simple(sm, p) && self.rest(parts, k + 1, p)
            }
            b'+' => self.element_before(i).is_some_and(|p| self.simple(sm, p) && self.rest(parts, k + 1, p)),
            b'~' => {
                let mut c = self.element_before(i);
                while let Some(p) = c {
                    if self.simple(sm, p) && self.rest(parts, k + 1, p) {
                        return true;
                    }
                    c = self.element_before(p);
                }
                false
            }
            _ => {
                let mut p = self.node(i).parent;
                while p != NONE {
                    if self.simple(sm, p) && self.rest(parts, k + 1, p) {
                        return true;
                    }
                    p = self.node(p).parent;
                }
                false
            }
        }
    }

    fn intern(&mut self, st: Style) -> u16 {
        let key = st.key();
        if let Some(v) = self.index.get(&key) {
            for &i in v {
                if self.styles[i as usize] == st {
                    return i;
                }
            }
        }
        if self.styles.len() >= u16::MAX as usize {
            return 0;
        }
        self.styles.push(st);
        let i = (self.styles.len() - 1) as u16;
        self.index.entry(key).or_default().push(i);
        i
    }

    /// Compute every node's style, from the root down.
    pub fn run(&mut self) {
        let root = Style::initial(self.k);
        let i = self.intern(root);
        self.nodes[0].style = i;
        self.children(0, &root, 0);
    }

    fn children(&mut self, parent: u32, pst: &Style, depth: u32) {
        let pi = self.node(parent).style;
        let mut c = self.node(parent).first;
        while c != NONE {
            let next = self.node(c).next;
            if self.node(c).tag == Tag::Text {
                self.nodes[c as usize].style = pi;
            } else {
                let scope = self.vars.len();
                let mut st = self.element(c, pst);
                if depth >= 150 {
                    st.display = Display::None; // deeper than any real page: not shown
                }
                let i = self.intern(st);
                self.nodes[c as usize].style = i;
                if st.display != Display::None {
                    self.children(c, &st, depth + 1);
                }
                self.vars.truncate(scope);
            }
            c = next;
        }
    }

    fn element(&mut self, i: u32, pst: &Style) -> Style {
        let n = *self.node(i);
        let mut st = pst.inherit(self.k);
        self.ua(&mut st, pst, &n, i);
        let base = st;
        // the rules that match, in the order they apply
        let mut hits: Vec<(u32, u32)> = Vec::new();
        {
            let mut cand = |list: &Vec<u32>, this: &Self| {
                for &r in list {
                    let rule = &this.sheet.rules[r as usize];
                    if this.simple(&rule.parts[0].0, i) && this.rest(&rule.parts, 1, i) {
                        hits.push((rule.spec, r));
                    }
                }
            };
            if let Some(id) = attr(self.src, &n, "id") {
                let id = String::from_utf16_lossy(id);
                if let Some(l) = self.by_id.get(id.as_str()) {
                    cand(l, self);
                }
            }
            if let Some(cls) = attr(self.src, &n, "class") {
                for w in cls.split(|&x| webdom::is_ws(x)).filter(|w| !w.is_empty()) {
                    let w = String::from_utf16_lossy(w);
                    if let Some(l) = self.by_class.get(w.as_str()) {
                        cand(l, self);
                    }
                }
            }
            cand(&self.by_tag[n.tag as usize], self);
            cand(&self.any, self);
        }
        hits.sort_unstable();
        hits.dedup();
        let sheet = self.sheet;
        let mut inline: Vec<Decl> = Vec::new();
        if let Some(s) = attr(self.src, &n, "style") {
            let mut d = Vec::new();
            webdom::decode(s, &mut d);
            declarations(&String::from_utf16_lossy(&d), &mut inline);
        }
        // in cascade order: the sheets' declarations, the style attribute, then the same again for
        // what is marked !important
        let ordered = |imp: bool| {
            hits.iter()
                .flat_map(move |&(_, r)| {
                    let rule = &sheet.rules[r as usize];
                    sheet.decls[rule.d0 as usize..rule.d1 as usize].iter()
                })
                .filter(move |d| d.imp == imp)
        };
        // custom properties first (anything may use them), then the font size (em lengths need it)
        for d in ordered(false).chain(ordered(true)).filter(|d| d.name.starts_with("--")) {
            self.vars.push((d.name.as_str(), d.val.clone()));
        }
        let own: Vec<(String, String)> =
            inline.iter().filter(|d| d.name.starts_with("--")).map(|d| (d.name.clone(), d.val.clone())).collect();
        for pass in 0..2 {
            let font = |d: &&Decl| (d.name == "font-size" || d.name == "font") == (pass == 0) && !d.name.starts_with("--");
            for imp in [false, true] {
                for d in ordered(imp).filter(font) {
                    self.apply(&mut st, pst, &base, &d.name, &d.val, &own);
                }
                for d in inline.iter().filter(|d| d.imp == imp).filter(font) {
                    self.apply(&mut st, pst, &base, &d.name, &d.val, &own);
                }
            }
        }
        if n.tag == Tag::Html {
            self.rem = st.size;
        }
        // what the tree makes of it
        for c in &mut st.bc {
            if *c == CURRENT {
                *c = st.color;
            }
        }
        let inline_level = matches!(st.display, Display::Inline | Display::InlineBlock | Display::InlineFlex);
        let item = matches!(pst.display, Display::Flex | Display::InlineFlex | Display::Grid);
        if inline_level && (item || st.float != 0 || st.position == 2 || n.parent == 0) && !replaced(n.tag) {
            st.display = if st.display == Display::InlineFlex { Display::Flex } else { Display::Block };
        } else if replaced(n.tag) && st.display == Display::Inline {
            st.display = Display::InlineBlock;
        }
        // sizes a page can't mean (or that aren't numbers at all) are brought back to ones that can be drawn
        st.size = if st.size.is_finite() { st.size.clamp(1.0, 2000.0) } else { 16.0 };
        st.grow = if st.grow.is_finite() { st.grow.clamp(0.0, 10_000.0) } else { 0.0 };
        st.shrink = if st.shrink.is_finite() { st.shrink.clamp(0.0, 10_000.0) } else { 1.0 };
        let sane = |v: f32, most: f32| if v.is_finite() { v.clamp(0.0, most) } else { 0.0 };
        st.gap = [sane(st.gap[0], 65_536.0), sane(st.gap[1], 65_536.0)];
        st.spacing = sane(st.spacing, 4096.0);
        st.radius = sane(st.radius, 9999.0);
        for w in &mut st.bw {
            *w = sane(*w, 16_384.0);
        }
        st
    }

    /// The value of `--name`, innermost definition first.
    fn var(&self, name: &str, own: &[(String, String)]) -> Option<String> {
        own.iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .or_else(|| self.vars.iter().rev().find(|(k, _)| *k == name).map(|(_, v)| v.clone()))
    }

    /// Replace every `var(--x, fallback)` in `v`.
    fn subst(&self, v: &str, own: &[(String, String)], depth: u32) -> String {
        let Some(i) = v.find("var(") else { return v.to_string() };
        if depth > 8 {
            return String::new();
        }
        let b = v.as_bytes();
        let (mut k, mut level) = (i + 4, 1);
        while k < b.len() && level > 0 {
            match b[k] {
                b'(' => level += 1,
                b')' => level -= 1,
                _ => {}
            }
            k += 1;
        }
        let inner = &v[i + 4..k.saturating_sub(1).max(i + 4)];
        let (name, fallback) = inner.split_once(',').map_or((inner.trim(), None), |(n, f)| (n.trim(), Some(f.trim())));
        let val = self.var(name, own).or(fallback.map(str::to_string)).unwrap_or_default();
        let out = format!("{}{}{}", &v[..i], val, &v[k.min(v.len())..]);
        self.subst(&out, own, depth + 1)
    }

    /// A CSS length. `font` is what an em is; percentages stay percentages.
    fn len(&self, v: &str, font: f32) -> Option<Len> {
        let v = v.trim();
        let l = v.to_ascii_lowercase();
        if l == "auto" {
            return Some(Len::AUTO);
        }
        if let Some(args) = func(&l, "calc") {
            // sums and differences of lengths
            let mut total = Len::ZERO;
            let mut sign = 1.0;
            for t in words(args) {
                match t {
                    "+" => sign = 1.0,
                    "-" => sign = -1.0,
                    _ => {
                        let x = self.len(t, font)?;
                        total.px += sign * x.px;
                        total.pct += sign * x.pct;
                    }
                }
            }
            return Some(total);
        }
        for (name, pick) in [("min", 0), ("max", 1), ("clamp", 2)] {
            if let Some(args) = func(&l, name) {
                // against a nominal container: good enough to choose between fixed sizes
                let v: Vec<f32> = split_top(args, |c| c == ',')
                    .iter()
                    .filter_map(|a| self.len(a, font))
                    .map(|x| x.px + x.pct * self.env.vw * self.k / 100.0)
                    .collect();
                if v.is_empty() {
                    return None;
                }
                return Some(Len::px(match pick {
                    0 => v.iter().copied().fold(f32::MAX, f32::min),
                    1 => v.iter().copied().fold(f32::MIN, f32::max),
                    _ if v.len() == 3 => v[1].min(v[2]).max(v[0]),
                    _ => v[0],
                }));
            }
        }
        let split = l.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+')).unwrap_or(l.len());
        let n: f32 = l[..split].parse().ok()?;
        let k = self.k;
        Some(match &l[split..] {
            "px" => Len::px(n * k),
            "" if n == 0.0 => Len::ZERO,
            "%" => Len { px: 0.0, pct: n, auto: false },
            "em" => Len::px(n * font),
            "rem" => Len::px(n * self.rem),
            "ex" | "ch" => Len::px(n * font * 0.5),
            "pt" => Len::px(n * k * 96.0 / 72.0),
            "pc" => Len::px(n * k * 16.0),
            "in" => Len::px(n * k * 96.0),
            "cm" => Len::px(n * k * 96.0 / 2.54),
            "mm" => Len::px(n * k * 96.0 / 25.4),
            "vw" => Len::px(n * self.env.vw * k / 100.0),
            "vh" => Len::px(n * self.env.vh * k / 100.0),
            "vmin" => Len::px(n * self.env.vw.min(self.env.vh) * k / 100.0),
            "vmax" => Len::px(n * self.env.vw.max(self.env.vh) * k / 100.0),
            _ => return None,
        })
    }

    /// An HTML dimension attribute: a number of px, or a percentage.
    fn dim(&self, v: &[u16]) -> Option<Len> {
        let s = String::from_utf16_lossy(v);
        let s = s.trim();
        match s.strip_suffix('%') {
            Some(p) => p.trim().parse().ok().map(|pct| Len { px: 0.0, pct, auto: false }),
            None => s.trim_end_matches("px").parse::<f32>().ok().map(|n| Len::px(n * self.k)),
        }
    }

    fn family(&mut self, v: &str, keep: u16) -> u16 {
        for name in split_top(v, |c| c == ',') {
            let name = name.trim_matches(['"', '\'']).trim();
            let generic = match name.to_ascii_lowercase().as_str() {
                "serif" | "ui-serif" => Some(0),
                "sans-serif" => Some(1),
                "monospace" | "ui-monospace" => Some(2),
                "system-ui" | "-apple-system" | "blinkmacsystemfont" | "ui-sans-serif" | "ui-rounded" => Some(3),
                "cursive" => Some(4),
                "fantasy" => Some(5),
                _ => None,
            };
            if let Some(g) = generic {
                return g;
            }
            if let Some(i) = self.families.iter().position(|f| f.eq_ignore_ascii_case(name)) {
                return i as u16;
            }
            let known = match self.fonts_known.iter().find(|(f, _)| f.eq_ignore_ascii_case(name)) {
                Some(&(_, ok)) => ok,
                None => {
                    let ok = (self.has_font)(name);
                    self.fonts_known.push((name.to_string(), ok));
                    ok
                }
            };
            if known {
                self.families.push(name.to_string());
                return (self.families.len() - 1) as u16;
            }
        }
        keep
    }

    fn sides(&self, v: &str, font: f32) -> Option<[Len; 4]> {
        let w = words(v);
        let p: Vec<Len> = w.iter().map(|x| self.len(x, font)).collect::<Option<_>>()?;
        Some(match p.len() {
            1 => [p[0]; 4],
            2 => [p[0], p[1], p[0], p[1]],
            3 => [p[0], p[1], p[2], p[1]],
            4 => [p[0], p[1], p[2], p[3]],
            _ => return None,
        })
    }

    /// `1px solid red` in any order, onto the sides in `which`.
    fn border(&self, st: &mut Style, v: &str, which: &[usize]) {
        let (mut w, mut style, mut col) = (None, None, None);
        for t in words(v) {
            let l = t.to_ascii_lowercase();
            match l.as_str() {
                "none" | "hidden" => style = Some(0),
                "solid" | "inset" | "outset" | "groove" | "ridge" | "double" => style = Some(1),
                "dashed" => style = Some(2),
                "dotted" => style = Some(3),
                "thin" => w = Some(self.k),
                "medium" => w = Some(3.0 * self.k),
                "thick" => w = Some(5.0 * self.k),
                "currentcolor" => col = Some(CURRENT),
                _ => {
                    if let Some(c) = color(t) {
                        col = Some(c);
                    } else if let Some(x) = self.len(t, st.size) {
                        w = Some(x.px.max(0.0));
                    }
                }
            }
        }
        for &i in which {
            // a shorthand sets all three; what it leaves out goes back to its initial value
            st.bw[i] = w.unwrap_or(3.0 * self.k);
            st.bstyle[i] = style.unwrap_or(0);
            st.bc[i] = col.unwrap_or(CURRENT);
        }
    }

    fn apply(&mut self, st: &mut Style, pst: &Style, base: &Style, name: &str, val: &str, own: &[(String, String)]) {
        let val = if val.contains("var(") { self.subst(val, own, 0) } else { val.to_string() };
        let v = val.trim();
        let l = v.to_ascii_lowercase();
        let l = l.as_str();
        if matches!(l, "inherit" | "initial" | "unset" | "revert") {
            let inherited = matches!(
                name,
                "color"
                    | "font"
                    | "font-family"
                    | "font-size"
                    | "font-weight"
                    | "font-style"
                    | "line-height"
                    | "text-align"
                    | "white-space"
                    | "list-style"
                    | "list-style-type"
                    | "text-transform"
                    | "visibility"
            );
            let init = Style::initial(self.k);
            let from = match l {
                "inherit" => pst,
                "revert" => base,
                "unset" if inherited => pst,
                _ => &init,
            };
            copy(st, from, name);
            return;
        }
        let side = |n: &str| match n {
            "top" | "block-start" => Some(0),
            "right" | "inline-end" => Some(1),
            "bottom" | "block-end" => Some(2),
            "left" | "inline-start" => Some(3),
            _ => None,
        };
        let font = st.size;
        match name {
            "display" => {
                st.display = match l {
                    "none" => Display::None,
                    "block" | "flow-root" | "contents" => Display::Block,
                    "inline" => Display::Inline,
                    "inline-block" => Display::InlineBlock,
                    "list-item" => Display::ListItem,
                    "flex" => Display::Flex,
                    "inline-flex" => Display::InlineFlex,
                    "grid" | "inline-grid" => Display::Grid,
                    "table" | "inline-table" => Display::Table,
                    "table-row" => Display::Row,
                    "table-cell" => Display::Cell,
                    "table-row-group" | "table-header-group" | "table-footer-group" => Display::RowGroup,
                    "table-caption" => Display::Caption,
                    _ => return,
                }
            }
            "position" => st.position = matches!(l, "absolute" | "fixed") as u8 * 2 + (l == "relative") as u8,
            "float" => st.float = (l == "left") as u8 + (l == "right") as u8 * 2,
            "clear" => st.clear = l != "none",
            "visibility" => st.hidden = l != "visible",
            "box-sizing" => st.border_box = l == "border-box",
            "color" => {
                if let Some(c) = color(v) {
                    st.color = c;
                }
            }
            "background-color" => {
                if let Some(c) = color(v) {
                    st.bg = c;
                    st.bg2 = 0;
                }
            }
            "background" | "background-image" => {
                if let Some(g) = l.find("gradient(") {
                    // the first and last colours of the first gradient
                    let args = &v[g + 9..];
                    let parts = split_top(args.split_once(")").map_or(args, |_| &args[..close_paren(args)]), |c| c == ',');
                    let cols: Vec<u32> = parts.iter().filter_map(|p| words(p).first().and_then(|w| color(w))).collect();
                    if let (Some(&a), Some(&b)) = (cols.first(), cols.last()) {
                        let dir = parts.first().map(|p| p.to_ascii_lowercase()).unwrap_or_default();
                        st.grad_h = dir.contains("right") || dir.contains("left") || dir.starts_with("90deg") || dir.starts_with("270deg");
                        let rev = dir.contains("left") || dir.contains("top") || dir.starts_with("270deg") || dir.starts_with("0deg");
                        (st.bg, st.bg2) = if rev { (b, a) } else { (a, b) };
                        if st.bg2 == 0 {
                            st.bg2 = 1; // still a gradient: to (nearly) transparent
                        }
                    }
                } else if name == "background" {
                    st.bg2 = 0;
                    st.bg = words(v).iter().find_map(|w| color(w)).unwrap_or(0);
                } else if l == "none" {
                    st.bg2 = 0;
                }
            }
            "font-family" => st.family = self.family(v, st.family),
            "font-size" => {
                let k = self.k;
                st.size = match l {
                    "xx-small" => 9.0 * k,
                    "x-small" => 10.0 * k,
                    "small" => 13.0 * k,
                    "medium" => 16.0 * k,
                    "large" => 18.0 * k,
                    "x-large" => 24.0 * k,
                    "xx-large" => 32.0 * k,
                    "xxx-large" => 48.0 * k,
                    "smaller" => pst.size / 1.2,
                    "larger" => pst.size * 1.2,
                    _ => match self.len(v, pst.size) {
                        Some(x) if !x.auto => x.px + x.pct * pst.size / 100.0,
                        _ => return,
                    },
                }
            }
            "font-weight" => {
                st.weight = match l {
                    "normal" => 400,
                    "bold" => 700,
                    "bolder" => (pst.weight + 300).min(900),
                    "lighter" => pst.weight.saturating_sub(300).max(100),
                    _ => l.parse::<f32>().map_or(st.weight, |x| x as u16),
                }
            }
            "font-style" => st.italic = l.starts_with("italic") || l.starts_with("oblique"),
            "font" => {
                // [style] [weight] size[/line-height] family
                let w = words(v);
                let Some(at) =
                    w.iter().position(|t| t.split('/').next().is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit() || c == '.')))
                else {
                    return;
                };
                st.italic = false;
                st.weight = 400;
                for t in &w[..at] {
                    self.apply(st, pst, base, if t.contains("ital") || t.contains("obl") { "font-style" } else { "font-weight" }, t, own);
                }
                let (size, lh) = w[at].split_once('/').map_or((w[at], None), |(a, b)| (a, Some(b)));
                self.apply(st, pst, base, "font-size", size, own);
                st.lh = 0.0;
                if let Some(lh) = lh {
                    self.apply(st, pst, base, "line-height", lh, own);
                }
                if at + 1 < w.len() {
                    st.family = self.family(&w[at + 1..].join(" "), st.family);
                }
            }
            "line-height" => {
                st.lh = if l == "normal" {
                    0.0
                } else if let Ok(n) = l.parse::<f32>() {
                    -n
                } else {
                    match self.len(v, font) {
                        Some(x) if !x.auto => x.px + x.pct * font / 100.0,
                        _ => return,
                    }
                }
            }
            "text-align" => {
                st.align = match l {
                    "center" | "-webkit-center" => 1,
                    "right" | "end" => 2,
                    _ => 0,
                }
            }
            "text-decoration" | "text-decoration-line" => st.deco = l.contains("underline") as u8 | (l.contains("line-through") as u8) << 1,
            "text-transform" => st.transform = (l == "uppercase") as u8 + (l == "lowercase") as u8 * 2 + (l == "capitalize") as u8 * 3,
            "white-space" => {
                st.ws = match l {
                    "nowrap" => 1,
                    "pre" => 2,
                    "pre-wrap" | "break-spaces" => 3,
                    "pre-line" => 4,
                    _ => 0,
                }
            }
            "vertical-align" => {
                st.valign = match l {
                    "sub" => 1,
                    "super" => 2,
                    "middle" => 3,
                    "top" | "text-top" => 4,
                    "bottom" | "text-bottom" => 5,
                    _ => 0,
                }
            }
            "word-break" => st.break_any = l == "break-all" || l == "break-word",
            "overflow-wrap" | "word-wrap" => st.break_any = l != "normal",
            "margin" | "padding" | "inset" => {
                if let Some(s) = self.sides(v, font) {
                    match name {
                        "margin" => st.margin = s,
                        "padding" => st.padding = s,
                        _ => st.inset = s,
                    }
                }
            }
            "margin-inline" | "margin-block" | "padding-inline" | "padding-block" => {
                let w = words(v);
                let a = w.first().and_then(|x| self.len(x, font));
                let b = w.get(1).and_then(|x| self.len(x, font)).or(a);
                let (i, j) = if name.ends_with("inline") { (3, 1) } else { (0, 2) };
                let t = if name.starts_with('m') { &mut st.margin } else { &mut st.padding };
                if let (Some(a), Some(b)) = (a, b) {
                    t[i] = a;
                    t[j] = b;
                }
            }
            "top" | "right" | "bottom" | "left" => {
                if let (Some(i), Some(x)) = (side(name), self.len(v, font)) {
                    st.inset[i] = x;
                }
            }
            "border" => self.border(st, v, &[0, 1, 2, 3]),
            "border-width" => {
                if let Some(s) = self.sides(&l.replace("thin", "1px").replace("medium", "3px").replace("thick", "5px"), font) {
                    st.bw = s.map(|x| x.px.max(0.0));
                }
            }
            "border-style" => {
                let w: Vec<u8> = words(l)
                    .iter()
                    .map(|t| match *t {
                        "none" | "hidden" => 0,
                        "dashed" => 2,
                        "dotted" => 3,
                        _ => 1,
                    })
                    .collect();
                st.bstyle = match w.len() {
                    1 => [w[0]; 4],
                    2 => [w[0], w[1], w[0], w[1]],
                    3 => [w[0], w[1], w[2], w[1]],
                    4 => [w[0], w[1], w[2], w[3]],
                    _ => return,
                };
            }
            "border-color" => {
                let w: Vec<u32> =
                    words(v).iter().filter_map(|t| if t.eq_ignore_ascii_case("currentcolor") { Some(CURRENT) } else { color(t) }).collect();
                st.bc = match w.len() {
                    1 => [w[0]; 4],
                    2 => [w[0], w[1], w[0], w[1]],
                    3 => [w[0], w[1], w[2], w[1]],
                    4 => [w[0], w[1], w[2], w[3]],
                    _ => return,
                };
            }
            "border-radius" => {
                if let Some(x) = words(v).first().and_then(|t| self.len(t, font)) {
                    st.radius = if x.pct > 0.0 { 9999.0 } else { x.px.max(0.0) };
                }
            }
            "border-collapse" => st.collapse = l == "collapse",
            "border-spacing" => {
                if let Some(x) = words(v).first().and_then(|t| self.len(t, font)) {
                    st.spacing = x.px;
                }
            }
            "width" | "inline-size" => set_len(&mut st.width, self.len(v, font)),
            "height" | "block-size" => set_len(&mut st.height, self.len(v, font)),
            "min-width" => set_len(&mut st.min_w, if l == "auto" { Some(Len::ZERO) } else { self.len(v, font) }),
            "min-height" => set_len(&mut st.min_h, if l == "auto" { Some(Len::ZERO) } else { self.len(v, font) }),
            "max-width" => set_len(&mut st.max_w, if l == "none" { Some(Len::AUTO) } else { self.len(v, font) }),
            "max-height" => set_len(&mut st.max_h, if l == "none" { Some(Len::AUTO) } else { self.len(v, font) }),
            "list-style" | "list-style-type" => {
                for t in words(l) {
                    st.list = match t {
                        "none" => 0,
                        "disc" => 1,
                        "circle" => 2,
                        "square" => 3,
                        "decimal" | "decimal-leading-zero" => 4,
                        "lower-alpha" | "lower-latin" => 5,
                        "upper-alpha" | "upper-latin" => 6,
                        "lower-roman" => 7,
                        "upper-roman" => 8,
                        _ => continue,
                    };
                }
            }
            "flex-direction" => st.column = l.starts_with("column"),
            "flex-wrap" => st.wrap = l.starts_with("wrap"),
            "flex-flow" => {
                st.column = l.contains("column");
                st.wrap = l.contains("wrap") && !l.contains("nowrap");
            }
            "justify-content" | "place-content" => {
                st.justify = match words(l).last().copied().unwrap_or("") {
                    "center" => 1,
                    "flex-end" | "end" | "right" => 2,
                    "space-between" => 3,
                    "space-around" => 4,
                    "space-evenly" => 5,
                    _ => 0,
                }
            }
            "align-items" | "align-self" | "place-items" => {
                let x = match words(l).first().copied().unwrap_or("") {
                    "flex-start" | "start" | "baseline" | "self-start" => 1,
                    "center" => 2,
                    "flex-end" | "end" | "self-end" => 3,
                    "auto" if name == "align-self" => 255,
                    _ => 0,
                };
                if name == "align-self" {
                    st.self_ = x;
                } else {
                    st.items = x;
                }
            }
            "gap" | "grid-gap" => {
                let w: Vec<f32> = words(v).iter().filter_map(|t| self.len(t, font)).map(|x| x.px).collect();
                if let Some(&a) = w.first() {
                    st.gap = [a, *w.get(1).unwrap_or(&a)];
                }
            }
            "row-gap" | "column-gap" | "grid-row-gap" | "grid-column-gap" => {
                if let Some(x) = self.len(v, font) {
                    st.gap[name.contains("column") as usize] = x.px;
                }
            }
            "flex" => {
                let w = words(l);
                match w.as_slice() {
                    ["none"] => (st.grow, st.shrink, st.basis) = (0.0, 0.0, Len::AUTO),
                    ["auto"] => (st.grow, st.shrink, st.basis) = (1.0, 1.0, Len::AUTO),
                    _ => {
                        let nums: Vec<f32> = w.iter().map_while(|t| t.parse().ok()).collect();
                        st.grow = *nums.first().unwrap_or(&1.0);
                        st.shrink = *nums.get(1).unwrap_or(&1.0);
                        st.basis = w.get(nums.len()).and_then(|t| self.len(t, font)).unwrap_or(if nums.is_empty() {
                            Len::AUTO
                        } else {
                            Len::ZERO
                        });
                    }
                }
            }
            "flex-grow" => st.grow = l.parse().unwrap_or(st.grow),
            "flex-shrink" => st.shrink = l.parse().unwrap_or(st.shrink),
            "flex-basis" => set_len(&mut st.basis, self.len(v, font)),
            "grid-template-columns" => {
                let mut t = Vec::new();
                self.tracks(l, font, &mut t);
                st.grid = if t.is_empty() {
                    0
                } else {
                    self.grids.push(t);
                    self.grids.len().min(u16::MAX as usize) as u16
                };
            }
            "grid-column" | "grid-column-end" => {
                if let Some(n) = l.split("span").nth(1).and_then(|x| x.trim().split(' ').next()).and_then(|x| x.parse::<u8>().ok()) {
                    st.span = n.max(1);
                } else if l.replace(' ', "") == "1/-1" {
                    st.span = 255;
                }
            }
            _ => {
                // per-side longhands: margin-top, padding-left, border-top, border-left-width...
                let Some((group, rest)) = name.split_once('-') else { return };
                match group {
                    "margin" | "padding" => {
                        if let (Some(i), Some(x)) = (side(rest), self.len(v, font)) {
                            if group == "margin" {
                                st.margin[i] = x;
                            } else if !x.auto {
                                st.padding[i] = x;
                            }
                        }
                    }
                    "border" => {
                        let (s, prop) = rest
                            .rsplit_once('-')
                            .filter(|(_, p)| matches!(*p, "width" | "style" | "color"))
                            .map_or((rest, ""), |(s, p)| (s, p));
                        let which: Vec<usize> = match s {
                            "inline" => vec![1, 3],
                            "block" => vec![0, 2],
                            _ => side(s).into_iter().collect(),
                        };
                        if which.is_empty() {
                            return;
                        }
                        match prop {
                            "" => self.border(st, v, &which),
                            "width" => {
                                if let Some(x) = self.len(&l.replace("thin", "1px").replace("medium", "3px").replace("thick", "5px"), font)
                                {
                                    which.iter().for_each(|&i| st.bw[i] = x.px.max(0.0));
                                }
                            }
                            "style" => which.iter().for_each(|&i| {
                                st.bstyle[i] = match l {
                                    "none" | "hidden" => 0,
                                    "dashed" => 2,
                                    "dotted" => 3,
                                    _ => 1,
                                }
                            }),
                            _ => {
                                if let Some(c) = color(v) {
                                    which.iter().for_each(|&i| st.bc[i] = c);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn tracks(&self, l: &str, font: f32, out: &mut Vec<Track>) {
        for t in words(l) {
            if let Some(args) = func(t, "repeat") {
                let Some((count, what)) = args.split_once(',') else { continue };
                let count = count.trim();
                if count.starts_with("auto") {
                    let least = func(what.trim(), "minmax")
                        .and_then(|a| a.split(',').next().and_then(|x| self.len(x, font)))
                        .map_or(200.0 * self.k, |x| x.px);
                    out.push(Track { v: least.max(1.0), unit: 4 });
                } else if let Ok(n) = count.parse::<usize>() {
                    let mut inner = Vec::new();
                    self.tracks(what, font, &mut inner);
                    for _ in 0..n.min(64) {
                        out.extend_from_slice(&inner);
                    }
                }
                continue;
            }
            let t = func(t, "minmax").and_then(|a| a.split(',').nth(1)).map_or(t, str::trim);
            if let Some(fr) = t.strip_suffix("fr").and_then(|x| x.parse::<f32>().ok()) {
                out.push(Track { v: fr.max(0.01), unit: 1 });
            } else if let Some(x) = self.len(t, font).filter(|x| !x.auto) {
                out.push(if x.pct != 0.0 { Track { v: x.pct, unit: 2 } } else { Track { v: x.px, unit: 0 } });
            } else {
                out.push(Track { v: 1.0, unit: 1 });
            }
        }
    }

    /// The browser's own style sheet and the attributes that style (width, bgcolor, align...).
    fn ua(&mut self, st: &mut Style, pst: &Style, n: &Node, i: u32) {
        use Tag::*;
        let k = self.k;
        let s = self.src;
        let has = |name: &str| attr(s, n, name).is_some();
        match n.tag {
            Head | Title | Meta | Link | Style | Script | Template | Base | Source | Track | Col | Colgroup | Option | Optgroup => {
                st.display = Display::None
            }
            Html | Div | Article | Aside | Footer | Header | Main | Nav | Section | Form | Details | Dl | Dt | Figcaption | Legend
            | Noscript => st.display = Display::Block,
            Address => {
                st.display = Display::Block;
                st.italic = true;
            }
            Summary => {
                st.display = Display::ListItem;
                st.list = 9;
                st.padding[3] = Len::px(st.size);
            }
            Body => {
                st.display = Display::Block;
                st.margin = [Len::px(8.0 * k); 4];
            }
            Center => {
                st.display = Display::Block;
                st.align = 1;
            }
            P => {
                st.display = Display::Block;
                st.margin[0] = Len::px(1.0 * st.size);
                st.margin[2] = Len::px(1.0 * st.size);
            }
            H1 | H2 | H3 | H4 | H5 | H6 => {
                let (size, m) =
                    [(2.0, 0.67), (1.5, 0.83), (1.17, 1.0), (1.0, 1.33), (0.83, 1.67), (0.67, 2.33)][n.tag as usize - H1 as usize];
                st.display = Display::Block;
                st.weight = 700;
                st.size = pst.size * size;
                st.margin[0] = Len::px(st.size * m);
                st.margin[2] = Len::px(st.size * m);
            }
            Ul | Ol => {
                st.display = Display::Block;
                st.padding[3] = Len::px(40.0 * k);
                let mut depth = 0;
                let mut p = n.parent;
                while p != NONE {
                    depth += matches!(self.node(p).tag, Ul | Ol) as u32;
                    p = self.node(p).parent;
                }
                if depth == 0 {
                    st.margin[0] = Len::px(1.0 * st.size);
                    st.margin[2] = Len::px(1.0 * st.size);
                }
                st.list = if n.tag == Ol { 4 } else { [1, 2, 3][depth.min(2) as usize] };
                if let Some(t) = attr(s, n, "type") {
                    st.list = match String::from_utf16_lossy(t).as_str() {
                        "1" => 4,
                        "a" => 5,
                        "A" => 6,
                        "i" => 7,
                        "I" => 8,
                        "disc" => 1,
                        "circle" => 2,
                        "square" => 3,
                        "none" => 0,
                        _ => st.list,
                    };
                }
            }
            Li => st.display = Display::ListItem,
            Dd => {
                st.display = Display::Block;
                st.margin[3] = Len::px(40.0 * k);
            }
            Blockquote | Figure => {
                st.display = Display::Block;
                st.margin = [Len::px(1.0 * st.size), Len::px(40.0 * k), Len::px(1.0 * st.size), Len::px(40.0 * k)];
            }
            Pre => {
                st.display = Display::Block;
                st.ws = 2;
                st.family = 2;
                st.size = pst.size * 13.0 / 16.0;
                st.margin[0] = Len::px(1.0 * st.size);
                st.margin[2] = Len::px(1.0 * st.size);
            }
            Code | Kbd | Samp | Tt => {
                st.family = 2;
                if pst.family != 2 {
                    st.size = pst.size * 13.0 / 16.0;
                }
            }
            Hr => {
                st.display = Display::Block;
                st.margin = [Len::px(8.0 * k), Len::AUTO, Len::px(8.0 * k), Len::AUTO];
                st.bw = [k; 4];
                st.bstyle = [1; 4];
                st.bc = [0xFF9A_9A9A; 4];
                st.color = 0xFF9A_9A9A;
            }
            A if has("href") => {
                st.color = 0xFFEE_0000;
                st.deco |= 1;
            }
            B | Strong => st.weight = 700,
            I | Em | Cite | Var | Dfn => st.italic = true,
            U | Ins => st.deco |= 1,
            S | Strike | Del => st.deco |= 2,
            Small => st.size = pst.size / 1.2,
            Big => st.size = pst.size * 1.2,
            Sub | Sup => {
                st.size = pst.size / 1.2;
                st.valign = if n.tag == Sub { 1 } else { 2 };
            }
            Mark => {
                st.bg = 0xFF00_FFFF;
                st.color = BLACK;
            }
            Table => {
                st.display = Display::Table;
                st.spacing = 2.0 * k;
                st.collapse = false;
                st.bc = [0xFF80_8080; 4];
                st.align = 0;
                if let Some(b) = attr(s, n, "border") {
                    let w = String::from_utf16_lossy(b).trim().parse::<f32>().unwrap_or(1.0);
                    st.bw = [w * k; 4];
                    st.bstyle = [(w > 0.0) as u8; 4];
                }
                if let Some(x) = attr(s, n, "cellspacing").and_then(|v| self.dim(v)) {
                    st.spacing = x.px;
                }
            }
            Thead | Tbody | Tfoot => st.display = Display::RowGroup,
            Tr => st.display = Display::Row,
            Td | Th => {
                st.display = Display::Cell;
                st.padding = [Len::px(k); 4];
                st.valign = 3;
                if n.tag == Th {
                    st.weight = 700;
                    st.align = 1;
                }
                // the table's border and cellpadding attributes reach its cells
                let mut p = n.parent;
                for _ in 0..3 {
                    if p == NONE {
                        break;
                    }
                    let t = self.node(p);
                    if t.tag == Table {
                        if attr(s, t, "border").is_some_and(|b| !eq16(b, "0")) {
                            st.bw = [k; 4];
                            st.bstyle = [1; 4];
                            st.bc = [0xFF80_8080; 4];
                        }
                        if let Some(x) = attr(s, t, "cellpadding").and_then(|v| self.dim(v)) {
                            st.padding = [x; 4];
                        }
                        break;
                    }
                    p = t.parent;
                }
                if has("nowrap") {
                    st.ws = 1;
                }
            }
            Caption => {
                st.display = Display::Caption;
                st.align = 1;
            }
            Fieldset => {
                st.display = Display::Block;
                st.margin[1] = Len::px(2.0 * k);
                st.margin[3] = Len::px(2.0 * k);
                st.padding = [Len::px(0.35 * st.size), Len::px(0.75 * st.size), Len::px(0.625 * st.size), Len::px(0.75 * st.size)];
                st.bw = [2.0 * k; 4];
                st.bstyle = [1; 4];
                st.bc = [0xFFC0_C0C0; 4];
            }
            Input | Button | Select | Textarea => {
                st.display = Display::InlineBlock;
                st.family = if n.tag == Textarea { 2 } else { 1 };
                st.size = 13.333 * k;
                st.weight = 400;
                st.italic = false;
                st.color = BLACK;
                st.lh = 0.0;
                st.align = 0;
                st.ws = if n.tag == Textarea { 3 } else { 0 };
                st.transform = 0;
                let kind = attr(s, n, "type").map(|t| String::from_utf16_lossy(t).to_ascii_lowercase()).unwrap_or_default();
                let button = n.tag == Button || (n.tag == Input && matches!(kind.as_str(), "submit" | "button" | "reset"));
                if n.tag == Input && kind == "hidden" {
                    st.display = Display::None;
                } else if n.tag == Input && matches!(kind.as_str(), "checkbox" | "radio") {
                    st.margin = [Len::px(3.0 * k), Len::px(3.0 * k), Len::px(3.0 * k), Len::px(4.0 * k)];
                } else {
                    st.bw = [k; 4];
                    st.bstyle = [1; 4];
                    st.bc = [0xFF76_7676; 4];
                    st.radius = if button { 3.0 * k } else { 2.0 * k };
                    st.bg = if button { 0xFFEF_EFEF } else { 0xFFFF_FFFF };
                    st.padding = if button {
                        [Len::px(k), Len::px(6.0 * k), Len::px(k), Len::px(6.0 * k)]
                    } else {
                        [Len::px(k), Len::px(2.0 * k), Len::px(k), Len::px(2.0 * k)]
                    };
                    if button {
                        st.align = 1;
                    }
                }
            }
            Font => {
                if let Some(c) = attr(s, n, "color").and_then(|v| color(&String::from_utf16_lossy(v))) {
                    st.color = c;
                }
                if let Some(f) = attr(s, n, "face") {
                    st.family = self.family(&String::from_utf16_lossy(f), st.family);
                }
                if let Some(z) = attr(s, n, "size").and_then(|v| String::from_utf16_lossy(v).trim().parse::<i32>().ok()) {
                    st.size = [10.0, 13.0, 16.0, 18.0, 24.0, 32.0, 48.0][(z.clamp(1, 7) - 1) as usize] * k;
                }
            }
            _ => {}
        }
        // a closed <details> shows only its summary
        if n.parent != NONE && self.node(n.parent).tag == Details && n.tag != Summary && attr(s, self.node(n.parent), "open").is_none() {
            st.display = Display::None;
        }
        if has("hidden") {
            st.display = Display::None;
        }
        // attributes that style
        let sized = matches!(n.tag, Table | Td | Th | Img | Hr | Iframe | Canvas | Video | Svg | Embed | Object | Col);
        if sized {
            if let Some(x) = attr(s, n, "width").and_then(|v| self.dim(v)) {
                st.width = x;
            }
            if n.tag != Hr
                && let Some(x) = attr(s, n, "height").and_then(|v| self.dim(v))
            {
                st.height = x;
            }
        }
        if matches!(n.tag, Body | Table | Tr | Td | Th | Thead | Tbody | Tfoot)
            && let Some(c) = attr(s, n, "bgcolor").and_then(|v| color(&String::from_utf16_lossy(v)))
        {
            st.bg = c;
        }
        if n.tag == Body
            && let Some(c) = attr(s, n, "text").and_then(|v| color(&String::from_utf16_lossy(v)))
        {
            st.color = c;
        }
        if let Some(a) = attr(s, n, "align") {
            let a = String::from_utf16_lossy(a).to_ascii_lowercase();
            let x = (a == "center") as u8 + (a == "right") as u8 * 2;
            if n.tag == Table {
                if x == 1 {
                    st.margin[1] = Len::AUTO;
                    st.margin[3] = Len::AUTO;
                }
            } else if n.tag == Img {
                st.float = (a == "left") as u8 + (a == "right") as u8 * 2;
            } else if matches!(a.as_str(), "left" | "center" | "right") {
                st.align = x;
            }
        }
        if matches!(n.tag, Td | Th | Tr)
            && let Some(a) = attr(s, n, "valign")
        {
            st.valign = match String::from_utf16_lossy(a).to_ascii_lowercase().as_str() {
                "top" => 4,
                "bottom" => 5,
                _ => 3,
            };
        }
        let _ = i;
    }
}

/// Elements whose content is a picture or a control of a size of its own.
pub fn replaced(t: Tag) -> bool {
    use Tag::*;
    matches!(t, Img | Svg | Canvas | Video | Iframe | Embed | Object | Audio | Input | Select | Textarea)
}

fn set_len(to: &mut Len, v: Option<Len>) {
    if let Some(v) = v {
        *to = v;
    }
}

/// Index of the `)` that closes a function whose arguments start at `s[0]`.
fn close_paren(s: &str) -> usize {
    let mut level = 1;
    for (i, c) in s.char_indices() {
        match c {
            '(' => level += 1,
            ')' => {
                level -= 1;
                if level == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    s.len()
}

/// Property `name` of `st` takes its value from `from` (inherit, initial, unset, revert).
fn copy(st: &mut Style, from: &Style, name: &str) {
    match name {
        "color" => st.color = from.color,
        "background" | "background-color" => (st.bg, st.bg2) = (from.bg, from.bg2),
        "font-size" => st.size = from.size,
        "font-family" => st.family = from.family,
        "font-weight" => st.weight = from.weight,
        "font-style" => st.italic = from.italic,
        "line-height" => st.lh = from.lh,
        "font" => (st.size, st.family, st.weight, st.italic, st.lh) = (from.size, from.family, from.weight, from.italic, from.lh),
        "text-align" => st.align = from.align,
        "text-decoration" | "text-decoration-line" => st.deco = from.deco,
        "text-transform" => st.transform = from.transform,
        "white-space" => st.ws = from.ws,
        "display" => st.display = from.display,
        "margin" => st.margin = from.margin,
        "padding" => st.padding = from.padding,
        "border" => (st.bw, st.bstyle, st.bc) = (from.bw, from.bstyle, from.bc),
        "border-radius" => st.radius = from.radius,
        "width" => st.width = from.width,
        "height" => st.height = from.height,
        "max-width" => st.max_w = from.max_w,
        "min-width" => st.min_w = from.min_w,
        "list-style" | "list-style-type" => st.list = from.list,
        "visibility" => st.hidden = from.hidden,
        "position" => st.position = from.position,
        "float" => st.float = from.float,
        "all" => *st = *from,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// Style the page and give the computed style of the first element with the given id.
    fn styled(html: &str, id: &str) -> Style {
        let src = u(html);
        let mut nodes = webdom::parse(&src);
        let env = Env { vw: 800.0, vh: 600.0, dark: false };
        let mut sheet = Sheet::default();
        for i in 0..nodes.len() {
            if nodes[i].tag == Tag::Style && nodes[i].first != NONE {
                let t = nodes[nodes[i].first as usize];
                sheet.add(&String::from_utf16_lossy(&src[t.a as usize..t.b as usize]), &env);
            }
        }
        let mut fam = vec![
            "Times New Roman".to_string(),
            "Arial".into(),
            "Consolas".into(),
            "Segoe UI".into(),
            "Comic Sans MS".into(),
            "Impact".into(),
        ];
        let mut grids = Vec::new();
        let has = |_: &str| false;
        let styles = {
            let mut c = Cascade::new(&src, &mut nodes, &sheet, env, 1.0, &mut fam, &mut grids, &has);
            c.run();
            c.styles
        };
        let n = nodes.iter().find(|n| attr(&src, n, "id").is_some_and(|v| eq16(v, id))).expect("id");
        styles[n.style as usize]
    }

    #[test]
    fn colours() {
        assert_eq!(color("#f00"), Some(0xFF00_00FF));
        assert_eq!(color("#00ff0080"), Some(0x8000_FF00));
        assert_eq!(color("rgb(0, 0, 255)"), Some(0xFFFF_0000));
        assert_eq!(color("rgba(255 0 0 / 50%)"), Some(0x8000_00FF));
        assert_eq!(color("hsl(120, 100%, 50%)"), Some(0xFF00_FF00));
        assert_eq!(color("RebeccaPurple"), Some(0xFF99_3366));
        assert_eq!(color("transparent"), Some(0));
        assert_eq!(color("nope"), None);
    }

    #[test]
    fn cascade_order() {
        let page = "<style>p { color: red; margin: 1px 2px } .a { color: blue } #x { color: green } p.a { padding-left: 2em; font-size: 20px }
            div > p + p { text-align: center } p:first-child { font-weight: 700 } p:not(.a) { font-style: italic } .imp { color: black !important }
            li:nth-child(2n+1) { color: #123456 } [data-k^=\"ab\"] { width: 50% } @media (max-width: 500px) { #x { display: none } }
            @media (min-width: 500px) { #x { text-decoration: underline } } :root { --gap: 12px } #v { margin-top: var(--gap); padding: var(--none, 3px) }</style>
            <div><p id=first>1</p><p id=x class=a style='line-height: 1.5'>2</p><p id=y class='a imp' style='color: red'>3</p></div>
            <ul><li id=l1>a<li id=l2>b<li id=l3 data-k=abc>c</ul><span id=v>v</span><h1 id=h>h</h1><a id=lnk href=#>l</a>";
        let x = styled(page, "x");
        assert_eq!(x.color, color("green").unwrap()); // the id beats the class and the tag
        assert_eq!(x.size, 20.0);
        assert_eq!(x.padding[3].px, 40.0); // 2em of its own 20px
        assert_eq!(x.margin[0].px, 1.0);
        assert_eq!(x.margin[1].px, 2.0);
        assert_eq!(x.align, 1); // div > p + p
        assert_eq!(x.lh, -1.5);
        assert_eq!(x.deco, 1); // the min-width query holds, the max-width one doesn't
        assert_eq!(x.display, Display::Block);
        assert!(!x.italic && x.weight == 400);
        let first = styled(page, "first");
        assert!(first.italic && first.weight == 700 && first.align == 0);
        assert_eq!(styled(page, "y").color, BLACK); // !important beats the style attribute
        assert_eq!(styled(page, "l1").color, color("#123456").unwrap());
        assert_eq!(styled(page, "l2").color, BLACK);
        let l3 = styled(page, "l3");
        assert_eq!(l3.color, color("#123456").unwrap());
        assert_eq!(l3.width.pct, 50.0);
        assert_eq!(l3.display, Display::ListItem);
        let v = styled(page, "v");
        assert_eq!((v.margin[0].px, v.padding[0].px), (12.0, 3.0));
        let h = styled(page, "h");
        assert_eq!((h.size, h.weight, h.display), (32.0, 700, Display::Block));
        let lnk = styled(page, "lnk");
        assert_eq!((lnk.color, lnk.deco), (0xFFEE_0000, 1));
    }

    #[test]
    fn shorthands() {
        let page = "<style>#a { border: 2px solid #00f; border-bottom: none; font: italic bold 12px/2 Arial, sans-serif; background: #eee url(x.png);
            flex: 2 1 10px; margin: 0 auto; width: calc(100% - 20px); border-radius: 50% }
            #g { display: grid; grid-template-columns: repeat(3, 1fr) 100px; gap: 4px 8px } #f { display: flex; justify-content: space-between; align-items: center }
            #f > span { color: red }</style><div id=a></div><div id=g></div><div id=f><span id=it>x</span></div>";
        let a = styled(page, "a");
        assert_eq!((a.border(0), a.border(2), a.bc[0]), (2, 0, color("#00f").unwrap()));
        assert!(a.italic && a.weight == 700 && a.size == 12.0 && a.lh == -2.0 && a.family == 1);
        assert_eq!(a.bg, color("#eee").unwrap());
        assert_eq!((a.grow, a.shrink, a.basis.px), (2.0, 1.0, 10.0));
        assert!(a.margin[1].auto && a.margin[3].auto && a.margin[0].px == 0.0);
        assert_eq!((a.width.pct, a.width.px), (100.0, -20.0));
        assert_eq!(a.radius, 9999.0);
        let g = styled(page, "g");
        assert_eq!((g.display, g.grid, g.gap), (Display::Grid, 1, [4.0, 8.0]));
        let f = styled(page, "f");
        assert_eq!((f.display, f.justify, f.items), (Display::Flex, 3, 2));
        let it = styled(page, "it");
        assert_eq!((it.display, it.color), (Display::Block, color("red").unwrap())); // a flex item is a block
    }
}
