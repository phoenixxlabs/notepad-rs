//! Layout and painting for the in-app preview (webpane.rs): block flow with collapsing margins, line
//! boxes, floats, positioned boxes, lists, tables, flexbox and grid, drawn with plain GDI.
//!
//! Memory rule: what stays between paints is one 44-byte box per block (where it is and which node it
//! is for), the floats, and the fonts in use. Lines of text are never stored: the paragraphs on screen
//! are flowed again each time they are painted, straight from the page's source.

use crate::webcss::{Display, Len, Style, Track, replaced};
use crate::webdom::{self, NONE, Node, Tag, attr, attr_str, eq16};
use core::mem::{take, zeroed};
use core::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

const BLOCK: u8 = 0;
const LINES: u8 = 1;
const ATOM: u8 = 2;
/// Box flag: the box is a formatting context of its own (floats inside stay inside).
const ROOT: u8 = 1;
/// A float, and a box that is positioned: both are painted after what is in the flow.
const FLOATED: u8 = 2;
const PLACED: u8 = 4;
/// The most characters measured in one call.
const CHUNK: usize = 1024;
/// "As wide as it likes": the container width used when measuring.
const WIDE: i32 = 1 << 24;
/// Milliseconds layout may take before the rest of the page is left out.
const BUDGET: u64 = 4000;
/// The furthest any place on a page is from its start. Running sums are held inside it, so that a
/// page of absurd sizes ends at a limit rather than wrapping round, and the sum of two places (or a
/// place and a size) always fits a 32-bit number.
const EDGE: i32 = 1 << 28;

/// The flag of a box whose element is positioned.
fn placed(st: &Style) -> u8 {
    if st.position != 0 { PLACED } else { 0 }
}

/// `at` moved on by `by`, never past the edge.
fn go(at: i32, by: i32) -> i32 {
    at.saturating_add(by).clamp(-EDGE, EDGE)
}

/// The widest anything asks to be: sums of a few of these stay inside a 32-bit number.
const WIDEST: i32 = 1 << 22;

/// One laid-out box, in page coordinates. Boxes are stored parent first; `end` is the index after the
/// last box inside this one.
#[derive(Clone, Copy)]
pub struct Bx {
    pub node: u32,
    pub end: u32,
    /// The border box (for lines: the area the lines flow in).
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// The vertical reach of the box and everything in it.
    pub lo: i32,
    pub hi: i32,
    /// Lines: the first child node of the run and the one it stops before. Block: the list item's
    /// number. Atom: `b` is the baseline, from the top of the margin box.
    pub a: u32,
    pub b: u32,
    pub kind: u8,
    pub flags: u8,
}

pub struct Float {
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
    left: bool,
    /// The box whose formatting context the float belongs to.
    bfc: u32,
}

pub struct Font {
    key: u64,
    h: HFONT,
    asc: i32,
    desc: i32,
}

/// Something painted that can be pointed at.
#[derive(Clone, Copy)]
pub struct Hit {
    pub rc: RECT,
    pub node: u32,
}

/// Pictures come from outside the engine.
pub trait Res {
    /// The natural size of image element `n` in CSS px, once known.
    fn size(&mut self, n: u32) -> Option<(i32, i32)>;
    /// Draw image element `n` into `rc`. False if there is no picture to draw.
    fn draw(&mut self, dc: HDC, n: u32, rc: &RECT) -> bool;
}

pub struct Page {
    pub nodes: Vec<Node>,
    pub styles: Vec<Style>,
    pub families: Vec<String>,
    pub grids: Vec<Vec<Track>>,
    pub boxes: Vec<Bx>,
    pub floats: Vec<Float>,
    pub fonts: Vec<Font>,
    /// Device pixels per CSS px.
    pub k: f32,
    pub width: i32,
    pub height: i32,
    /// The colour behind everything, and the element it came from (not painted twice).
    pub canvas: u32,
    pub canvas_node: u32,
    /// Layout ran out of time and left the rest of the page out.
    pub cut: bool,
}

impl Page {
    pub fn new() -> Page {
        Page {
            nodes: Vec::new(),
            styles: Vec::new(),
            families: Vec::new(),
            grids: Vec::new(),
            boxes: Vec::new(),
            floats: Vec::new(),
            fonts: Vec::new(),
            k: 1.0,
            width: 0,
            height: 0,
            canvas: 0xFFFF_FFFF,
            canvas_node: NONE,
            cut: false,
        }
    }

    pub fn drop_fonts(&mut self) {
        for f in self.fonts.drain(..) {
            unsafe { DeleteObject(f.h as HGDIOBJ) };
        }
        self.fonts = Vec::new();
    }

    pub fn clear(&mut self) {
        self.drop_fonts();
        *self = Page::new();
    }

    pub fn style(&self, n: u32) -> &Style {
        &self.styles[self.nodes[n as usize].style as usize]
    }

    /// Lay the page out for a view `vw` wide and `vh` high.
    pub fn layout(&mut self, src: &[u16], dc: HDC, vw: i32, vh: i32, res: &mut dyn Res) {
        self.boxes.clear();
        self.floats.clear();
        self.width = vw;
        self.height = 0;
        self.cut = false;
        if self.nodes.len() < 2 || self.styles.is_empty() {
            return;
        }
        // the page's background is the root's, or else the body's
        self.canvas = 0xFFFF_FFFF;
        self.canvas_node = NONE;
        let html = self.nodes[0].first;
        let mut c = html;
        for _ in 0..2 {
            if c == NONE {
                break;
            }
            let st = *self.style(c);
            if st.bg >> 24 != 0 || st.bg2 != 0 {
                self.canvas = blend(st.bg, 0xFFFF_FFFF);
                self.canvas_node = c;
                break;
            }
            let mut b = self.nodes[c as usize].first;
            while b != NONE && self.nodes[b as usize].tag != Tag::Body {
                b = self.nodes[b as usize].next;
            }
            c = b;
        }
        let mut e = Eng::new(self, src, dc, res, false);
        e.view = (vw, vh);
        e.until = unsafe { GetTickCount64() } + BUDGET;
        if html != NONE && e.st(html).display != Display::None {
            e.block(html, 0, 0, vw, None);
            e.place_abs(0);
            e.p.boxes[0].end = e.p.boxes.len() as u32;
        }
        let (right, cut) = (e.right, e.late);
        drop(e);
        self.cut = cut;
        if !self.boxes.is_empty() {
            let (_, hi) = extent(&mut self.boxes, 0);
            self.height = hi;
        }
        self.width = self.boxes.iter().map(|b| b.x + b.w).max().unwrap_or(vw).max(right).max(vw);
        self.boxes.shrink_to_fit();
        self.floats.shrink_to_fit();
    }

    /// Paint what lies between page rows `top` and `bottom`. The DC's origin is the page's.
    pub fn paint(&mut self, src: &[u16], dc: HDC, top: i32, bottom: i32, res: &mut dyn Res, hits: &mut Vec<Hit>) {
        let canvas = self.canvas;
        let mut e = Eng::new(self, src, dc, res, true);
        e.clip = (top, bottom);
        e.backdrop = canvas;
        e.hits = take(hits);
        let n = e.p.boxes.len() as u32;
        e.layer(0, n, 0, canvas, 0);
        *hits = take(&mut e.hits);
    }
}

impl Eng<'_> {
    /// Paint boxes `from..to`, in the order CSS gives things that overlap: first what is in the
    /// flow, then the floats, then what is positioned. A float or a positioned box met on the way
    /// (other than `from` itself) waits its turn, and is then painted whole, the same way.
    fn layer(&mut self, from: u32, to: u32, bfc0: u32, backdrop0: u32, depth: u32) {
        let (top, bottom) = self.clip;
        // the boxes that contain the one being painted: (end, formatting context, backdrop)
        let mut stack: Vec<(u32, u32, u32)> = Vec::new();
        // those that wait: (box, formatting context, backdrop)
        let mut floats: Vec<(u32, u32, u32)> = Vec::new();
        let mut placed: Vec<(u32, u32, u32)> = Vec::new();
        let mut i = from;
        while i < to {
            while stack.last().is_some_and(|s| i >= s.0) {
                stack.pop();
            }
            let b = self.p.boxes[i as usize];
            if b.hi <= top || b.lo >= bottom {
                i = b.end.max(i + 1);
                continue;
            }
            let (mut bfc, mut backdrop) = stack.last().map_or((bfc0, backdrop0), |s| (s.1, s.2));
            if i != from && b.flags & (FLOATED | PLACED) != 0 && depth < 200 {
                if b.flags & PLACED != 0 { &mut placed } else { &mut floats }.push((i, bfc, backdrop));
                i = b.end.max(i + 1);
                continue;
            }
            let node = self.p.nodes[b.node as usize];
            let st = self.st(b.node);
            if b.kind == LINES {
                self.bfc = bfc;
                self.backdrop = backdrop;
                self.flow(b.node, b.a, b.b, b.x, b.y, b.w, i);
            } else {
                let rc = RECT { left: b.x, top: b.y, right: b.x + b.w, bottom: b.y + b.h };
                if !st.hidden && rc.bottom > top && rc.top < bottom {
                    self.backdrop = backdrop;
                    self.decorate(&rc, &st, b.node == self.p.canvas_node);
                    if b.node != self.p.canvas_node && (st.bg >> 24 != 0 || st.bg2 != 0) {
                        let over = if st.bg2 > 1 { mix(st.bg, st.bg2) } else { st.bg };
                        backdrop = blend(over, backdrop);
                        self.backdrop = backdrop;
                    }
                    if b.kind == ATOM {
                        self.draw_atom(&b, &node, &st);
                    } else if st.display == Display::ListItem && st.list != 0 {
                        self.marker(&b, &node, &st);
                    }
                    self.hits.push(Hit { rc, node: b.node });
                }
                if b.flags & ROOT != 0 {
                    bfc = i;
                }
            }
            stack.push((b.end, bfc, backdrop));
            i += 1;
        }
        drop(stack);
        for (f, bfc, backdrop) in floats.into_iter().chain(placed) {
            let end = self.p.boxes[f as usize].end.max(f + 1).min(to);
            self.layer(f, end, bfc, backdrop, depth + 1);
        }
    }
}

/// Fill in `lo`/`hi` for box `i` and everything inside it.
fn extent(v: &mut [Bx], i: usize) -> (i32, i32) {
    let (mut lo, mut hi) = (v[i].y, v[i].y + v[i].h);
    let end = (v[i].end as usize).min(v.len());
    let mut c = i + 1;
    while c < end {
        let (l, h) = extent(v, c);
        lo = lo.min(l);
        hi = hi.max(h);
        c = (v[c].end as usize).max(c + 1);
    }
    v[i].lo = lo;
    v[i].hi = hi;
    (lo, hi)
}

/// `over` (0xAABBGGRR) painted on the opaque colour `under`.
pub fn blend(over: u32, under: u32) -> u32 {
    let a = over >> 24;
    if a >= 255 {
        return over;
    }
    let ch = |s: u32| (((over >> s) & 255) * a + ((under >> s) & 255) * (255 - a) + 127) / 255;
    0xFF00_0000 | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

fn mix(a: u32, b: u32) -> u32 {
    let ch = |s: u32| (((a >> s) & 255) + ((b >> s) & 255)) / 2;
    (ch(24) << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

fn rgb(c: u32) -> COLORREF {
    c & 0x00FF_FFFF
}

/// A collapsing margin: the largest positive and the most negative of those that met.
#[derive(Clone, Copy, Default)]
struct M {
    pos: i32,
    neg: i32,
}

impl M {
    fn of(v: i32) -> M {
        M { pos: v.max(0), neg: v.min(0) }
    }
    fn join(self, o: M) -> M {
        M { pos: self.pos.max(o.pos), neg: self.neg.min(o.neg) }
    }
    fn get(self) -> i32 {
        self.pos + self.neg
    }
}

/// The margins, borders and padding of a box in px: top, right, bottom, left.
#[derive(Clone, Copy, Default)]
struct Edges {
    m: [i32; 4],
    b: [i32; 4],
    p: [i32; 4],
    auto: [bool; 4],
}

impl Edges {
    fn h(&self) -> i32 {
        self.b[1] + self.b[3] + self.p[1] + self.p[3]
    }
    fn v(&self) -> i32 {
        self.b[0] + self.b[2] + self.p[0] + self.p[2]
    }
}

#[derive(Clone, Copy)]
enum It {
    Text { node: u32, a: u32, b: u32 },
    Open(u32),
    Close(u32),
    Atom(u32),
    Blk(u32),
    Float(u32),
    Abs(u32),
    Br,
}

/// A piece of one line: a run of text in one style, or an atom (`bx` is its box).
#[derive(Clone, Copy)]
struct Frag {
    node: u32,
    a: u32,
    b: u32,
    x: i32,
    w: i32,
    above: i32,
    below: i32,
    font: u16,
    bx: u32,
    shift: i32,
}

/// The part of an inline element (one with a background, border or padding) on one line.
#[derive(Clone, Copy)]
struct IBox {
    node: u32,
    x0: i32,
    x1: i32,
    first: bool,
    last: bool,
}

/// Working space for one run of lines.
#[derive(Default)]
struct Scratch {
    txt: Vec<u16>,
    items: Vec<It>,
    frags: Vec<Frag>,
    ibox: Vec<IBox>,
    /// The inline elements open at this point: (node, its entry in `ibox` or NONE).
    open: Vec<(u32, u32)>,
    snap: Vec<(u32, u32)>,
    /// Floats met in the middle of a line: placed when it ends.
    pend: Vec<u32>,
    dx: Vec<i32>,
    space: bool,
}

/// The last place the line could be broken.
#[derive(Clone, Copy)]
struct Brk {
    item: usize,
    pos: u32,
    nfrag: usize,
    last: (u32, i32),
    x: i32,
    nibox: usize,
    nopen: usize,
}

struct Flow {
    /// The area the lines flow in.
    x: i32,
    w: i32,
    /// Top of the current line, and its span between the floats.
    cy: i32,
    x0: i32,
    x1: i32,
    /// Where the next piece goes.
    cx: i32,
    has: bool,
    /// The container's own font above and below the baseline: every line is at least that.
    sa: i32,
    sb: i32,
    align: u8,
    /// Draw: the next box inside the lines box.
    kid: u32,
    brk: Option<Brk>,
}

struct Abs {
    node: u32,
    x: i32,
    y: i32,
    cb: u32,
}

struct Eng<'a> {
    p: &'a mut Page,
    src: &'a [u16],
    dc: HDC,
    res: &'a mut dyn Res,
    draw: bool,
    view: (i32, i32),
    clip: (i32, i32),
    /// The formatting context and the positioned box layout is inside.
    bfc: u32,
    cb: u32,
    abs: Vec<Abs>,
    item_no: u32,
    /// Baseline of the last line laid out (page coordinates).
    base: Option<i32>,
    right: i32,
    backdrop: u32,
    hits: Vec<Hit>,
    pool: Vec<Scratch>,
    font0: HGDIOBJ,
    cur_font: usize,
    /// A small bitmap for blending: its DC, the bitmap, the pixels and its side.
    dib: (HDC, HBITMAP, *mut u32, i32),
    /// When layout must be done by (a tick count), and whether that time has passed.
    until: u64,
    late: bool,
}

impl Drop for Eng<'_> {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.font0);
            SetTextAlign(self.dc, TA_TOP | TA_LEFT);
            if !self.dib.0.is_null() {
                DeleteDC(self.dib.0);
                DeleteObject(self.dib.1 as HGDIOBJ);
            }
        }
    }
}

fn is_ws(c: u16) -> bool {
    webdom::is_ws(c)
}

fn cjk(c: u16) -> bool {
    (0x2E80..=0x9FFF).contains(&c) || (0xAC00..=0xD7AF).contains(&c) || (0xF900..=0xFAFF).contains(&c) || (0xFF00..=0xFF60).contains(&c)
}

/// May a line end just before `t[q]`?
fn can_break(t: &[u16], q: usize) -> bool {
    if q == 0 || q >= t.len() {
        return true;
    }
    let (p, c) = (t[q - 1], t[q]);
    p == 0x20
        || p == 0x200B
        || p == 0xFFFC
        || c == 0xFFFC
        || (p == 0x2D && c > 0x40)
        || ((cjk(p) || cjk(c)) && c != 0x20 && !(0x3001..=0x3002).contains(&c))
}

fn roman(mut n: u32, out: &mut String) {
    for (v, s) in [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ] {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
}

fn alpha(mut n: u32, out: &mut String) {
    let mut s = Vec::new();
    while n > 0 {
        n -= 1;
        s.push(b'a' + (n % 26) as u8);
        n /= 26;
    }
    s.reverse();
    out.push_str(core::str::from_utf8(&s).unwrap_or(""));
}

/// What kind of `<input>`: 0 text, 1 checkbox, 2 radio, 3 button, 4 range, 5 colour, 6 file.
fn input_kind(src: &[u16], n: &Node) -> u8 {
    match attr_str(src, n, "type").unwrap_or_default().to_ascii_lowercase().as_str() {
        "checkbox" => 1,
        "radio" => 2,
        "submit" | "reset" | "button" | "image" => 3,
        "range" => 4,
        "color" => 5,
        "file" => 6,
        _ => 0,
    }
}

impl<'a> Eng<'a> {
    fn new(p: &'a mut Page, src: &'a [u16], dc: HDC, res: &'a mut dyn Res, draw: bool) -> Eng<'a> {
        let font0 = unsafe { GetCurrentObject(dc, OBJ_FONT as u32) };
        unsafe {
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextAlign(dc, TA_BASELINE | TA_LEFT);
        }
        Eng {
            p,
            src,
            dc,
            res,
            draw,
            view: (0, 0),
            clip: (0, 0),
            bfc: 0,
            cb: 0,
            abs: Vec::new(),
            item_no: 0,
            base: None,
            right: 0,
            backdrop: 0xFFFF_FFFF,
            hits: Vec::new(),
            pool: Vec::new(),
            font0,
            cur_font: usize::MAX,
            dib: (null_mut(), null_mut(), null_mut(), 0),
            until: u64::MAX,
            late: false,
        }
    }

    /// Has layout run out of time? The editor must never freeze over a page, so what is left of one
    /// that takes too long is left out.
    fn late(&mut self) -> bool {
        if !self.late && unsafe { GetTickCount64() } > self.until {
            self.late = true;
        }
        self.late
    }

    fn st(&self, n: u32) -> Style {
        self.p.styles[self.p.nodes[n as usize].style as usize]
    }

    /// Characters `a..b` of the page's text (less if the text is shorter than the page thinks).
    fn span(&self, a: u32, b: u32) -> &'a [u16] {
        let len = self.src.len();
        let (a, b) = ((a as usize).min(len), (b as usize).min(len));
        &self.src[a..b.max(a)]
    }

    fn node(&self, n: u32) -> Node {
        self.p.nodes[n as usize]
    }

    // ---- fonts and text ---------------------------------------------------------------------------

    fn font(&mut self, st: &Style) -> usize {
        let px = (st.size.round() as i32).clamp(1, 2000);
        let weight = (st.weight as i32).clamp(1, 1000);
        let key = (st.family as u64) << 40 | (px as u64) << 16 | (weight as u64) << 1 | st.italic as u64;
        if let Some(i) = self.p.fonts.iter().position(|f| f.key == key) {
            return i;
        }
        unsafe {
            let mut lf: LOGFONTW = zeroed();
            lf.lfHeight = -px;
            lf.lfWeight = weight;
            lf.lfItalic = st.italic as u8;
            lf.lfQuality = CLEARTYPE_QUALITY;
            lf.lfCharSet = DEFAULT_CHARSET;
            let face: Vec<u16> =
                self.p.families.get(st.family as usize).map_or("Times New Roman", String::as_str).encode_utf16().take(31).collect();
            lf.lfFaceName[..face.len()].copy_from_slice(&face);
            let h = CreateFontIndirectW(&lf);
            let old = SelectObject(self.dc, h as HGDIOBJ);
            let mut tm: TEXTMETRICW = zeroed();
            GetTextMetricsW(self.dc, &mut tm);
            SelectObject(self.dc, old);
            self.cur_font = usize::MAX;
            self.p.fonts.push(Font { key, h, asc: tm.tmAscent, desc: tm.tmDescent });
        }
        self.p.fonts.len() - 1
    }

    fn select(&mut self, f: usize) {
        if self.cur_font != f {
            unsafe { SelectObject(self.dc, self.p.fonts[f].h as HGDIOBJ) };
            self.cur_font = f;
        }
    }

    /// Above and below the baseline for text in style `st`: the font's own reach plus half the
    /// extra line height on each side.
    fn reach(&mut self, st: &Style) -> (usize, i32, i32) {
        let f = self.font(st);
        let (a, d) = (self.p.fonts[f].asc, self.p.fonts[f].desc);
        let lh = st.line_height(a + d);
        let above = a + (lh - a - d).div_euclid(2);
        (f, above, lh - above)
    }

    /// The running widths of `t` in the selected font, into `dx`.
    fn measure(&mut self, t: &[u16], dx: &mut Vec<i32>) {
        dx.clear();
        dx.resize(t.len(), 0);
        let mut done = 0;
        let mut base = 0;
        while done < t.len() {
            let mut n = (t.len() - done).min(CHUNK);
            // never between the halves of a pair
            if done + n < t.len() && (0xD800..0xDC00).contains(&t[done + n - 1]) {
                n -= 1;
            }
            let n = n.max(1);
            let (mut fit, mut sz) = (0i32, SIZE { cx: 0, cy: 0 });
            unsafe {
                GetTextExtentExPointW(self.dc, t[done..].as_ptr(), n as i32, i32::MAX / 4, &mut fit, dx[done..].as_mut_ptr(), &mut sz)
            };
            for v in &mut dx[done..done + n] {
                *v += base;
            }
            base = dx[done + n - 1];
            done += n;
        }
    }

    fn text_width(&mut self, t: &[u16]) -> i32 {
        if t.is_empty() {
            return 0;
        }
        let mut sz = SIZE { cx: 0, cy: 0 };
        unsafe { GetTextExtentPoint32W(self.dc, t.as_ptr(), t.len().min(4000) as i32, &mut sz) };
        sz.cx
    }

    fn out(&mut self, x: i32, y: i32, t: &[u16], color: u32) {
        if t.is_empty() {
            return;
        }
        unsafe {
            SetTextColor(self.dc, rgb(blend(color, self.backdrop)));
            ExtTextOutW(self.dc, x, y, 0, null(), t.as_ptr(), t.len() as u32, null());
        }
    }

    // ---- sizes ------------------------------------------------------------------------------------

    fn px(&self, l: Len, base: i32) -> Option<i32> {
        (!l.auto).then(|| l.at(base))
    }

    fn edges(&self, st: &Style, cw: i32) -> Edges {
        let cw = if cw >= WIDE { 0 } else { cw };
        let mut e = Edges::default();
        for i in 0..4 {
            e.auto[i] = st.margin[i].auto;
            e.m[i] = if st.margin[i].auto { 0 } else { st.margin[i].at(cw) };
            e.b[i] = st.border(i);
            e.p[i] = st.padding[i].at(cw).max(0);
        }
        e
    }

    /// A formatting context of its own: floats inside stay inside, margins don't pass through.
    fn is_root(&self, n: u32, st: &Style) -> bool {
        use Display::*;
        let node = self.node(n);
        if node.tag == Tag::Html
            || st.float != 0
            || st.position == 2
            || matches!(st.display, InlineBlock | Flex | InlineFlex | Grid | Table | Cell | Caption)
        {
            return true;
        }
        node.parent != NONE && matches!(self.st(node.parent).display, Flex | InlineFlex | Grid)
    }

    /// Do the margins of the first and of the last child pass through the box's top and bottom?
    fn through(&self, st: &Style, root: bool) -> (bool, bool) {
        let flow = !root && matches!(st.display, Display::Block | Display::ListItem);
        let open = |i: usize| st.border(i) == 0 && st.padding[i] == Len::ZERO;
        (flow && open(0), flow && open(2) && st.height.auto && st.min_h == Len::ZERO)
    }

    fn blank(&self, n: &Node) -> bool {
        let t = &self.src[(n.a as usize).min(self.src.len())..(n.b as usize).min(self.src.len())];
        t.iter().all(|&c| is_ws(c)) && !matches!(self.p.styles[n.style as usize].ws, 2 | 3)
    }

    /// The first (or last) child that is a block in the flow, if nothing inline comes before (after).
    fn edge_block(&self, n: u32, last: bool) -> Option<u32> {
        let mut found = None;
        let mut c = self.node(n).first;
        while c != NONE {
            let node = self.node(c);
            if node.tag == Tag::Text {
                if !self.blank(&node) {
                    if !last {
                        return None;
                    }
                    found = None;
                }
            } else {
                let st = self.p.style(c);
                if st.display != Display::None && st.position != 2 && st.float != 0 {
                    // out of the flow
                } else if st.display != Display::None && st.position != 2 {
                    if st.block_level() {
                        if !last {
                            return Some(c);
                        }
                        found = Some(c);
                    } else {
                        if !last {
                            return None;
                        }
                        found = None;
                    }
                }
            }
            c = node.next;
        }
        found
    }

    /// The top margin of `n` together with those that collapse into it.
    fn mt(&self, n: u32, cw: i32, depth: u32) -> M {
        let st = self.st(n);
        let mut m = M::of(if st.margin[0].auto { 0 } else { st.margin[0].at(cw) });
        if depth < 64
            && self.through(&st, self.is_root(n, &st)).0
            && let Some(c) = self.edge_block(n, false)
        {
            m = m.join(self.mt(c, cw, depth + 1));
        }
        m
    }

    fn mb(&self, n: u32, cw: i32, depth: u32) -> M {
        let st = self.st(n);
        let mut m = M::of(if st.margin[2].auto { 0 } else { st.margin[2].at(cw) });
        if depth < 64
            && self.through(&st, self.is_root(n, &st)).1
            && let Some(c) = self.edge_block(n, true)
        {
            m = m.join(self.mb(c, cw, depth + 1));
        }
        m
    }

    // ---- floats -----------------------------------------------------------------------------------

    /// The free span of `[x0, x1)` between the floats that touch rows `[y, y + h)`.
    fn band(&self, y: i32, h: i32, mut x0: i32, mut x1: i32) -> (i32, i32) {
        for f in &self.p.floats {
            if f.bfc == self.bfc && f.y0 < y + h.max(1) && f.y1 > y {
                if f.left {
                    x0 = x0.max(f.x1);
                } else {
                    x1 = x1.min(f.x0);
                }
            }
        }
        (x0, x1.max(x0))
    }

    /// The next row below `y` where a float ends.
    fn float_end(&self, y: i32, all: bool) -> Option<i32> {
        let it = self.p.floats.iter().filter(|f| f.bfc == self.bfc && f.y1 > y).map(|f| f.y1);
        if all { it.max() } else { it.min() }
    }

    fn shift(&mut self, b0: u32, b1: u32, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        for b in &mut self.p.boxes[b0 as usize..b1 as usize] {
            b.x = go(b.x, dx);
            b.y = go(b.y, dy);
        }
        for f in &mut self.p.floats {
            if f.bfc >= b0 && f.bfc < b1 {
                f.x0 = go(f.x0, dx);
                f.x1 = go(f.x1, dx);
                f.y0 = go(f.y0, dy);
                f.y1 = go(f.y1, dy);
            }
        }
    }

    /// Lay out `n` on its own at the origin, as wide as it wants up to `avail`: the content of a
    /// float, an inline block or a positioned box. Returns its box and border-box size.
    fn island(&mut self, n: u32, avail: i32, cw: i32) -> (u32, i32, i32) {
        let st = self.st(n);
        let node = self.node(n);
        let b0 = self.p.boxes.len() as u32;
        if replaced(node.tag) {
            let e = self.edges(&st, cw);
            let (w, h) = self.replaced_size(n, &st, cw);
            let (bw, bh) = (w + e.h(), h + e.v());
            // a control's text sits on the line; anything else stands on it
            let text = match node.tag {
                Tag::Input => !matches!(input_kind(self.src, &node), 1 | 2 | 4 | 5),
                Tag::Select => true,
                _ => false,
            };
            let base = if text {
                let fi = self.font(&st);
                let (a, d) = (self.p.fonts[fi].asc, self.p.fonts[fi].desc);
                (e.b[0] + e.p[0] + (h - a - d) / 2 + a) as u32
            } else {
                u32::MAX
            };
            self.p.boxes.push(Bx {
                node: n,
                end: b0 + 1,
                x: 0,
                y: 0,
                w: bw,
                h: bh,
                lo: 0,
                hi: 0,
                a: 0,
                b: base,
                kind: ATOM,
                flags: placed(&st),
            });
            return (b0, bw, bh);
        }
        let e = self.edges(&st, cw);
        let w = match self.px(st.width, cw) {
            Some(w) => (if st.border_box { w } else { w + e.h() }).max(0),
            None if st.display == Display::Table => avail,
            None => {
                let (min, max) = self.intrinsic(n);
                max.min(avail).max(min)
            }
        };
        let w = self.clamp_w(&st, w, cw, e.h());
        let (base, bfc) = (self.base.take(), self.bfc);
        let h = self.block(n, 0, 0, cw, Some(w));
        let inner = self.base.take();
        self.base = base;
        self.bfc = bfc;
        self.p.boxes[b0 as usize].b = inner.map_or(u32::MAX, |b| b as u32);
        (b0, self.p.boxes[b0 as usize].w, h)
    }

    fn clamp_w(&self, st: &Style, mut w: i32, cw: i32, extras: i32) -> i32 {
        let add = if st.border_box { 0 } else { extras };
        if let Some(mx) = self.px(st.max_w, cw) {
            w = w.min(mx + add);
        }
        if let Some(mn) = self.px(st.min_w, cw) {
            w = w.max(mn + add);
        }
        w.max(0)
    }

    /// Place float `n` at or below `y` in the span `[x, x + w)`.
    fn float(&mut self, n: u32, x: i32, y: i32, w: i32) {
        let st = self.st(n);
        let e = self.edges(&st, w);
        let (b0, bw, bh) = self.island(n, (w - e.m[1] - e.m[3]).max(0), w);
        let (fw, fh) = (bw + e.m[1] + e.m[3], bh + e.m[0] + e.m[2]);
        // a float is never higher than one before it, so the search starts there, not at the top
        let mut fy = self.p.floats.iter().rev().find(|f| f.bfc == self.bfc).map_or(y, |f| f.y0.max(y));
        let (mut x0, mut x1) = self.band(fy, fh, x, x + w);
        while x1 - x0 < fw && (x0 > x || x1 < x + w) {
            match self.float_end(fy, false) {
                Some(ny) if ny > fy => fy = ny,
                _ => break,
            }
            (x0, x1) = self.band(fy, fh, x, x + w);
        }
        let left = st.float == 1;
        let fx = if left { x0 } else { x1 - fw };
        let end = self.p.boxes[b0 as usize].end;
        self.shift(b0, end, fx + e.m[3], fy + e.m[0]);
        self.p.boxes[b0 as usize].flags |= FLOATED;
        self.p.floats.push(Float { x0: fx, x1: fx + fw, y0: fy, y1: go(fy, fh.max(0)), left, bfc: self.bfc });
    }

    /// Lay out the positioned boxes whose containing block is `bi`, now that its size is known.
    fn place_abs(&mut self, bi: u32) {
        let mut guard = 0;
        while let Some(k) = self.abs.iter().position(|a| a.cb == bi) {
            let a = self.abs.remove(k);
            guard += 1;
            if guard > 4096 {
                break;
            }
            let cbx = self.p.boxes[bi as usize];
            let pst = self.st(cbx.node);
            let (pl, pt) = (cbx.x + pst.border(3), cbx.y + pst.border(0));
            let (pw, ph) = ((cbx.w - pst.border(3) - pst.border(1)).max(0), (cbx.h - pst.border(0) - pst.border(2)).max(0));
            let st = self.st(a.node);
            let e = self.edges(&st, pw);
            let (l, r) = (self.px(st.inset[3], pw), self.px(st.inset[1], pw));
            let (t, b) = (self.px(st.inset[0], ph), self.px(st.inset[2], ph));
            let avail = match (l, r) {
                (Some(l), Some(r)) => pw - l - r,
                (Some(l), None) => pw - l,
                (None, Some(r)) => pw - r,
                _ => pw - (a.x - pl).max(0),
            } - e.m[1]
                - e.m[3];
            let (cb, bfc) = (self.cb, self.bfc);
            let stretch = l.is_some() && r.is_some() && st.width.auto && !replaced(self.node(a.node).tag);
            let (b0, bw, bh) = if stretch {
                let b0 = self.p.boxes.len() as u32;
                let h = self.block(a.node, 0, 0, pw, Some(avail.max(0)));
                (b0, avail.max(0), h)
            } else {
                self.island(a.node, avail.max(0), pw)
            };
            self.cb = cb;
            self.bfc = bfc;
            let x = match (l, r) {
                (Some(l), _) => pl + l + e.m[3],
                (None, Some(r)) => pl + pw - r - bw - e.m[1],
                _ => a.x + e.m[3],
            };
            let y = match (t, b) {
                (Some(t), _) => pt + t + e.m[0],
                (None, Some(b)) => pt + ph - b - bh - e.m[2],
                _ => a.y + e.m[0],
            };
            let end = self.p.boxes[b0 as usize].end;
            self.shift(b0, end, x, y);
        }
    }

    // ---- blocks -----------------------------------------------------------------------------------

    /// Lay out element `n` as a block in a container `cw` wide. `y` is the top of its border box and
    /// `x` the left of its margin box; with a forced width `fw`, `x` is the left of the border box.
    /// Returns the height of the border box.
    fn block(&mut self, n: u32, x: i32, y: i32, cw: i32, fw: Option<i32>) -> i32 {
        let node = self.node(n);
        let st = self.st(n);
        let e = self.edges(&st, cw);
        let bi = self.p.boxes.len() as u32;
        let number = take(&mut self.item_no);
        if self.late() {
            self.p.boxes.push(Bx { node: n, end: bi + 1, x, y, w: 0, h: 0, lo: 0, hi: 0, a: 0, b: 0, kind: BLOCK, flags: 0 });
            return 0;
        }
        if replaced(node.tag) {
            let (w, h) = self.replaced_size(n, &st, cw);
            let (mut bw, mut bh) = (w + e.h(), h + e.v());
            if let Some(f) = fw {
                if w > 0 && st.height.auto {
                    bh = (h as i64 * (f - e.h()).max(0) as i64 / w as i64) as i32 + e.v();
                }
                bw = f;
            }
            let room = cw - bw - e.m[1] - e.m[3];
            let ml = e.m[3] + if fw.is_some() || room <= 0 { 0 } else { (e.auto[3] as i32) * room / (1 + e.auto[1] as i32) };
            let bx = if fw.is_some() { x } else { x + ml };
            self.p.boxes.push(Bx {
                node: n,
                end: bi + 1,
                x: bx,
                y,
                w: bw,
                h: bh,
                lo: 0,
                hi: 0,
                a: 0,
                b: 0,
                kind: ATOM,
                flags: placed(&st),
            });
            return bh;
        }
        let root = self.is_root(n, &st);
        let table = st.display == Display::Table;
        let (bw, ml) = match fw {
            Some(w) => (w.max(0), 0),
            None => {
                let fill = cw - e.m[1] - e.m[3];
                let w = match self.px(st.width, cw) {
                    Some(v) => (if st.border_box { v } else { v + e.h() }).max(0),
                    None => fill,
                };
                let w = self.clamp_w(&st, w, cw, e.h()).max(e.h());
                // margins set to auto take the room that is left
                let room = cw - w - e.m[1] - e.m[3];
                let ml = e.m[3] + if room <= 0 || table { 0 } else { (e.auto[3] as i32) * room / (1 + e.auto[1] as i32) };
                (w, ml)
            }
        };
        let bx = if fw.is_some() { x } else { x + ml };
        self.p.boxes.push(Bx {
            node: n,
            end: bi + 1,
            x: bx,
            y,
            w: bw,
            h: 0,
            lo: 0,
            hi: 0,
            a: number,
            b: 0,
            kind: BLOCK,
            flags: root as u8 | placed(&st),
        });
        let (bfc, cb) = (self.bfc, self.cb);
        if root {
            self.bfc = bi;
        }
        let positioned = st.position != 0 || node.tag == Tag::Html;
        if positioned {
            self.cb = bi;
        }
        let (cx, cy, cwid) = (bx + e.b[3] + e.p[3], y + e.b[0] + e.p[0], (bw - e.h()).max(0));
        let hspec = st.height.fixed().map(|h| if st.border_box { (h - e.v()).max(0) } else { h });
        let mut top = 0;
        let mut ch = match st.display {
            Display::Table => {
                let avail = if fw.is_some() { bw } else { cw - e.m[1] - e.m[3] };
                let spec = if fw.is_some() { Some(bw) } else { self.px(st.width, cw).map(|v| if st.border_box { v } else { v + e.h() }) };
                let (tw, th, cap) = self.table(n, bx, y, avail, spec, &st, &e);
                top = cap;
                self.p.boxes[bi as usize].w = tw;
                self.p.boxes[bi as usize].y = y + cap;
                // centred by auto margins (or align=center)
                let room = cw - tw - e.m[1] - e.m[3];
                if fw.is_none() && room > 0 && e.auto[3] {
                    let dx = room / (1 + e.auto[1] as i32);
                    let end = self.p.boxes.len() as u32;
                    self.shift(bi, end, dx, 0);
                }
                th - e.v()
            }
            Display::Flex | Display::InlineFlex => self.flex(n, cx, cy, cwid, hspec, &st),
            Display::Grid => self.grid(n, cx, cy, cwid, &st),
            _ => {
                let (ct, cb) = self.through(&st, root);
                self.children(n, cx, cy, cwid, ct, cb)
            }
        };
        if root && let Some(fb) = self.p.floats.iter().filter(|f| f.bfc == bi).map(|f| f.y1).max() {
            ch = ch.max(fb - cy);
        }
        let mut h = hspec.unwrap_or(ch);
        if let Some(mx) = st.max_h.fixed() {
            h = h.min(if st.border_box { mx - e.v() } else { mx });
        }
        if let Some(mn) = st.min_h.fixed() {
            h = h.max(if st.border_box { mn - e.v() } else { mn });
        }
        let bh = h.max(0) + e.v();
        self.p.boxes[bi as usize].h = bh;
        if positioned {
            self.place_abs(bi);
        }
        let end = self.p.boxes.len() as u32;
        self.p.boxes[bi as usize].end = end;
        self.bfc = bfc;
        self.cb = cb;
        if st.position == 1 {
            let dx = self.px(st.inset[3], cw).or(self.px(st.inset[1], cw).map(|v| -v)).unwrap_or(0);
            let dy = st.inset[0].fixed().or(st.inset[2].fixed().map(|v| -v)).unwrap_or(0);
            self.shift(bi, end, dx, dy);
        }
        bh + top
    }

    /// Lay out the children of block container `n` in the content box at (x, y), `w` wide. `ct`/`cb`:
    /// the first child's top margin and the last child's bottom margin pass through to the parent.
    /// Returns the height of the content.
    fn children(&mut self, n: u32, x: i32, y: i32, w: i32, ct: bool, cb: bool) -> i32 {
        let mut cy = y;
        let mut pend = M::default();
        let mut first = true;
        let mut run = NONE;
        let mut counter = attr_str(self.src, &self.node(n), "start").and_then(|s| s.trim().parse::<i32>().ok()).unwrap_or(1);
        let mut c = self.node(n).first;
        while c != NONE {
            let node = self.node(c);
            let next = node.next;
            if node.tag == Tag::Text {
                if run == NONE && !self.blank(&node) {
                    run = c;
                }
                c = next;
                continue;
            }
            let st = self.st(c);
            if st.display == Display::None {
            } else if st.position == 2 {
                if run == NONE {
                    self.abs.push(Abs { node: c, x, y: cy + pend.get(), cb: self.cb });
                }
            } else if st.float != 0 {
                if run == NONE {
                    if st.clear
                        && let Some(fy) = self.float_end(cy, true)
                    {
                        cy = cy.max(fy);
                    }
                    self.float(c, x, cy + pend.get(), w);
                }
            } else if !st.block_level() {
                if run == NONE {
                    run = c;
                }
            } else {
                if run != NONE {
                    cy = go(cy, take(&mut pend).get());
                    cy = go(cy, self.lines(n, run, c, x, cy, w));
                    run = NONE;
                    first = false;
                }
                let hoist = first && ct;
                if !hoist {
                    pend = pend.join(self.mt(c, w, 0));
                }
                if st.clear
                    && let Some(fy) = self.float_end(cy, true)
                    && fy > cy + pend.get()
                {
                    cy = fy;
                    pend = M::default();
                }
                let by = cy + if hoist { 0 } else { pend.get() };
                if st.display == Display::ListItem {
                    if let Some(v) = attr_str(self.src, &node, "value").and_then(|s| s.trim().parse::<i32>().ok()) {
                        counter = v;
                    }
                    self.item_no = counter as u32;
                    counter = counter.wrapping_add(1);
                }
                // a block that makes its own context sits beside the floats, not under them
                let (mut bx, mut bw) = (x, w);
                let narrow = self.is_root(c, &st) && self.p.floats.iter().any(|f| f.bfc == self.bfc && f.y1 > by);
                if narrow {
                    let (x0, x1) = self.band(by, 1, x, x + w);
                    (bx, bw) = (x0, x1 - x0);
                }
                let h = self.block(c, bx, by, bw, None);
                let below = self.mb(c, w, 0);
                if h == 0 {
                    // nothing to it: its margins meet each other
                    pend = if hoist { below } else { pend.join(below) };
                } else {
                    cy = by + h;
                    pend = below;
                }
                first = false;
            }
            c = next;
        }
        if run != NONE {
            cy = go(cy, take(&mut pend).get());
            cy = go(cy, self.lines(n, run, NONE, x, cy, w));
        }
        if !cb {
            cy = go(cy, pend.get());
        }
        cy - y
    }

    /// The inline children of `n` from `first` up to `stop`, as lines in the area at (x, y).
    fn lines(&mut self, n: u32, first: u32, stop: u32, x: i32, y: i32, w: i32) -> i32 {
        let bi = self.p.boxes.len() as u32;
        self.p.boxes.push(Bx { node: n, end: bi + 1, x, y, w, h: 0, lo: 0, hi: 0, a: first, b: stop, kind: LINES, flags: 0 });
        let h = self.flow(n, first, stop, x, y, w, bi);
        self.p.boxes[bi as usize].h = h;
        self.p.boxes[bi as usize].end = self.p.boxes.len() as u32;
        h
    }

    // ---- lines ------------------------------------------------------------------------------------

    /// Gather what the lines are made of: text (white space collapsed, entities decoded), the starts
    /// and ends of inline elements, atoms, breaks.
    fn collect(&mut self, sc: &mut Scratch, first: u32, stop: u32, depth: u32) {
        let mut c = first;
        while c != NONE && c != stop {
            let n = self.node(c);
            if n.tag == Tag::Text {
                self.text(sc, c, &n);
            } else {
                let st = self.st(c);
                if st.display == Display::None {
                } else if st.position == 2 {
                    sc.items.push(It::Abs(c));
                } else if st.float != 0 {
                    sc.items.push(It::Float(c));
                } else if n.tag == Tag::Br {
                    sc.items.push(It::Br);
                    sc.space = true;
                } else if n.tag == Tag::Wbr {
                    let a = sc.txt.len() as u32;
                    sc.txt.push(0x200B);
                    sc.items.push(It::Text { node: c, a, b: a + 1 });
                } else if st.display == Display::Inline && !replaced(n.tag) && depth < 100 {
                    sc.items.push(It::Open(c));
                    self.collect(sc, n.first, NONE, depth + 1);
                    sc.items.push(It::Close(c));
                } else if st.block_level() {
                    sc.items.push(It::Blk(c));
                    sc.space = true;
                } else {
                    sc.items.push(It::Atom(c));
                    sc.txt.push(0xFFFC);
                    sc.space = false;
                }
            }
            c = n.next;
        }
    }

    fn text(&mut self, sc: &mut Scratch, c: u32, n: &Node) {
        let st = self.p.styles[n.style as usize];
        let raw = &self.src[(n.a as usize).min(self.src.len())..(n.b as usize).min(self.src.len())];
        let decoded;
        let raw = if raw.contains(&0x26) {
            let mut d = Vec::with_capacity(raw.len());
            webdom::decode(raw, &mut d);
            decoded = d;
            &decoded[..]
        } else {
            raw
        };
        let mut a = sc.txt.len();
        let pre = matches!(st.ws, 2 | 3);
        let mut col = 0;
        let mut word_start = true;
        for &ch in raw {
            if ch == 0xAD || ch == 0xFEFF {
                continue; // soft hyphen, byte order mark
            }
            if is_ws(ch) {
                if (pre || st.ws == 4) && ch == 10 {
                    if st.ws == 4 && sc.txt.len() > a && sc.txt[sc.txt.len() - 1] == 0x20 {
                        sc.txt.pop();
                    }
                    if sc.txt.len() > a {
                        sc.items.push(It::Text { node: c, a: a as u32, b: sc.txt.len() as u32 });
                    }
                    sc.items.push(It::Br);
                    a = sc.txt.len();
                    col = 0;
                    sc.space = true;
                } else if pre {
                    if ch == 9 {
                        let n = 8 - col % 8;
                        sc.txt.extend(core::iter::repeat_n(0x20, n));
                        col += n;
                    } else if ch != 13 {
                        sc.txt.push(0x20);
                        col += 1;
                    }
                } else if !sc.space {
                    sc.txt.push(0x20);
                    sc.space = true;
                }
                word_start = true;
                continue;
            }
            sc.space = false;
            col += 1;
            let upper = st.transform == 1 || (st.transform == 3 && word_start);
            word_start = false;
            if (upper || st.transform == 2)
                && !(0xD800..0xE000).contains(&ch)
                && let Some(chr) = char::from_u32(ch as u32)
            {
                let mut buf = [0u16; 2];
                if upper {
                    for u in chr.to_uppercase() {
                        sc.txt.extend_from_slice(u.encode_utf16(&mut buf));
                    }
                } else {
                    for u in chr.to_lowercase() {
                        sc.txt.extend_from_slice(u.encode_utf16(&mut buf));
                    }
                }
            } else {
                sc.txt.push(ch);
            }
        }
        if sc.txt.len() > a {
            sc.items.push(It::Text { node: c, a: a as u32, b: sc.txt.len() as u32 });
        }
    }

    /// The horizontal room an inline element takes before (`end` false) or after its content.
    fn inline_edge(&self, st: &Style, end: bool) -> (i32, i32) {
        let i = if end { 1 } else { 3 };
        let m = if st.margin[i].auto { 0 } else { st.margin[i].at(0) };
        (m, st.border(i) + st.padding[i].at(0).max(0))
    }

    fn decorated(st: &Style) -> bool {
        st.bg >> 24 != 0 || st.bg2 != 0 || (0..4).any(|i| st.border(i) > 0)
    }

    /// The size an atom takes on a line: its box, the width and height of its margin box, and how
    /// much of that height is above the baseline.
    fn atom_dims(&mut self, c: u32, b: u32, f: &Flow) -> (i32, i32, i32) {
        let st = self.st(c);
        let e = self.edges(&st, f.w);
        let bx = self.p.boxes[b as usize];
        let (w, h) = (bx.w + e.m[1] + e.m[3], bx.h + e.m[0] + e.m[2]);
        let base = if bx.b == u32::MAX { h } else { (bx.b as i32 + e.m[0]).clamp(0, h.max(0)) };
        let above = match st.valign {
            3 => h / 2 + f.sa / 4,
            4 => f.sa,
            5 => h - f.sb,
            1 => base - (st.size * 0.2) as i32,
            2 => base + (st.size * 0.35) as i32,
            _ => base,
        };
        (w, h, above)
    }

    /// Begin a line at `f.cy`.
    fn line_start(&mut self, sc: &mut Scratch, f: &mut Flow) {
        (f.x0, f.x1) = self.band(f.cy, f.sa + f.sb, f.x, f.x + f.w);
        f.cx = f.x0;
        f.has = false;
        f.brk = None;
        sc.frags.clear();
        sc.ibox.clear();
        // inline elements still open carry on
        for k in 0..sc.open.len() {
            if sc.open[k].1 != NONE {
                sc.open[k].1 = sc.ibox.len() as u32;
                sc.ibox.push(IBox { node: sc.open[k].0, x0: f.cx, x1: f.cx, first: false, last: false });
            }
        }
    }

    /// End the line: align it, draw it or put its atoms in place, and move down.
    fn line_end(&mut self, sc: &mut Scratch, f: &mut Flow) {
        // a space the line ends in hangs off its end
        if let Some(last) = sc.frags.last_mut()
            && last.bx == NONE
            && last.b > last.a
            && sc.txt[last.b as usize - 1] == 0x20
            && !matches!(self.p.styles[self.p.nodes[last.node as usize].style as usize].ws, 2 | 3)
        {
            let fi = last.font as usize;
            let (a, b) = (last.a as usize, last.b as usize);
            self.select(fi);
            let w = self.text_width(&sc.txt[a..b - 1]);
            let last = sc.frags.last_mut().unwrap();
            f.cx = go(f.cx, -(last.w - w));
            last.w = w;
            last.b -= 1;
        }
        for &(_, ib) in &sc.open {
            if ib != NONE {
                sc.ibox[ib as usize].x1 = f.cx;
            }
        }
        let (mut above, mut below) = (f.sa, f.sb);
        for fr in &sc.frags {
            above = above.max(fr.above);
            below = below.max(fr.below);
        }
        let base = f.cy + above;
        let room = (f.x1 - f.x0) - (f.cx - f.x0);
        let off = match f.align {
            1 => room / 2,
            2 => room,
            _ => 0,
        }
        .max(0);
        self.right = self.right.max(f.cx + off);
        if self.draw {
            if base + below > self.clip.0 && base - above < self.clip.1 {
                self.draw_line(sc, base, off);
            }
        } else {
            for fr in &sc.frags {
                if fr.bx != NONE {
                    let st = self.st(fr.node);
                    let e = self.edges(&st, f.w);
                    let end = self.p.boxes[fr.bx as usize].end;
                    self.shift(fr.bx, end, fr.x + off + e.m[3], base - fr.above + e.m[0]);
                }
            }
            self.base = Some(base);
        }
        f.cy = go(f.cy, above + below);
        for k in 0..sc.pend.len() {
            let c = sc.pend[k];
            self.out_float(c, f);
        }
        sc.pend.clear();
        self.line_start(sc, f);
    }

    fn out_float(&mut self, c: u32, f: &mut Flow) {
        if self.draw {
            f.kid = self.p.boxes.get(f.kid as usize).map_or(f.kid, |b| b.end);
        } else {
            self.float(c, f.x, f.cy, f.w);
        }
    }

    fn draw_line(&mut self, sc: &Scratch, base: i32, off: i32) {
        for ib in &sc.ibox {
            let st = self.st(ib.node);
            if st.hidden || ib.x1 <= ib.x0 {
                continue;
            }
            let (_, above, below) = self.reach(&st);
            let pad = |i: usize| st.border(i) + st.padding[i].at(0).max(0);
            let fi = self.font(&st);
            let (a, d) = (self.p.fonts[fi].asc, self.p.fonts[fi].desc);
            let _ = (above, below);
            let rc = RECT { left: ib.x0 + off, top: base - a - pad(0), right: ib.x1 + off, bottom: base + d + pad(2) };
            let mut s = st;
            if !ib.first {
                s.bstyle[3] = 0;
            }
            if !ib.last {
                s.bstyle[1] = 0;
            }
            self.decorate(&rc, &s, false);
        }
        for fr in &sc.frags {
            if fr.bx != NONE {
                continue;
            }
            let st = self.p.styles[self.p.nodes[fr.node as usize].style as usize];
            let rc = RECT { left: fr.x + off, top: base - fr.above, right: fr.x + off + fr.w, bottom: base + fr.below };
            self.hits.push(Hit { rc, node: fr.node });
            if st.hidden {
                continue;
            }
            self.select(fr.font as usize);
            let y = base - fr.shift;
            // the nearest background under the text, for colours that let it show through
            let save = self.backdrop;
            let mut p = self.p.nodes[fr.node as usize].parent;
            while p != NONE {
                let ps = self.p.style(p);
                if ps.display != Display::Inline {
                    break;
                }
                if ps.bg >> 24 != 0 {
                    self.backdrop = blend(ps.bg, save);
                    break;
                }
                p = self.p.nodes[p as usize].parent;
            }
            self.out(fr.x + off, y, &sc.txt[fr.a as usize..fr.b as usize], st.color);
            if st.deco != 0 {
                let t = ((st.size / 14.0).round() as i32).max(1);
                let col = rgb(blend(st.color, self.backdrop));
                if st.deco & 1 != 0 {
                    crate::fill(self.dc, &RECT { left: rc.left, top: y + t, right: rc.right, bottom: y + 2 * t }, col);
                }
                if st.deco & 2 != 0 {
                    let m = y - (self.p.fonts[fr.font as usize].asc as f32 * 0.3) as i32;
                    crate::fill(self.dc, &RECT { left: rc.left, top: m, right: rc.right, bottom: m + t }, col);
                }
            }
            self.backdrop = save;
        }
    }

    /// Flow the inline children of `n` from `first` up to `stop` as lines in the area at (x, y), `w`
    /// wide. Laying out, it adds the boxes of the atoms and floats inside and returns the height;
    /// drawing, it draws the lines that are in view. `me` is the lines' own box.
    #[allow(clippy::too_many_arguments)]
    fn flow(&mut self, n: u32, first: u32, stop: u32, x: i32, y: i32, w: i32, me: u32) -> i32 {
        let mut sc = self.pool.pop().unwrap_or_default();
        sc.space = true;
        self.collect(&mut sc, first, stop, 0);
        let st = self.st(n);
        let (_, sa, sb) = self.reach(&st);
        let mut f = Flow { x, w, cy: y, x0: x, x1: x + w, cx: x, has: false, sa, sb, align: st.align, kid: me + 1, brk: None };
        let wraps = |ws: u8| matches!(ws, 0 | 3 | 4);
        self.line_start(&mut sc, &mut f);
        let mut i = 0;
        let mut resume = 0u32;
        let mut any = false;
        'items: while i < sc.items.len() {
            if self.draw && f.cy >= self.clip.1 {
                break;
            }
            match sc.items[i] {
                It::Text { node, a, b } => {
                    let ts = self.p.styles[self.p.nodes[node as usize].style as usize];
                    let (fi, mut above, mut below) = self.reach(&ts);
                    let shift = match ts.valign {
                        1 => -(ts.size * 0.2) as i32,
                        2 => (ts.size * 0.35) as i32,
                        _ => 0,
                    };
                    above += shift;
                    below -= shift;
                    self.select(fi);
                    let wrap = wraps(ts.ws);
                    let keep = matches!(ts.ws, 2 | 3);
                    let mut dx = take(&mut sc.dx);
                    self.measure(&sc.txt[a as usize..b as usize], &mut dx);
                    let at = |q: u32| if q <= a { 0 } else { dx[(q - a - 1) as usize] };
                    let mut q0 = resume.max(a);
                    resume = 0;
                    any = true;
                    while q0 < b {
                        if !f.has && !keep && sc.txt[q0 as usize] == 0x20 {
                            q0 += 1;
                            continue;
                        }
                        // the piece up to the next place a line may end
                        let mut r = q0 + 1;
                        while r < b && !(wrap && can_break(&sc.txt, r as usize)) {
                            r += 1;
                        }
                        let allowed = !f.has || (wrap && can_break(&sc.txt, q0 as usize));
                        if allowed {
                            sc.snap.clear();
                            sc.snap.extend_from_slice(&sc.open);
                            f.brk = Some(Brk {
                                item: i,
                                pos: q0,
                                nfrag: sc.frags.len(),
                                last: sc.frags.last().map_or((0, 0), |l| (l.b, l.w)),
                                x: f.cx,
                                nibox: sc.ibox.len(),
                                nopen: sc.open.len(),
                            });
                        }
                        let full = at(r) - at(q0);
                        let fit = if !keep && sc.txt[r as usize - 1] == 0x20 { at(r - 1) - at(q0) } else { full };
                        if wrap && f.cx + fit > f.x1 {
                            if f.has {
                                if !allowed && let Some(bk) = f.brk.filter(|bk| bk.nopen == sc.snap.len() && bk.nfrag > 0 || bk.x > f.x0) {
                                    // go back to the last place the line could end
                                    sc.frags.truncate(bk.nfrag);
                                    if let Some(l) = sc.frags.last_mut()
                                        && l.bx == NONE
                                    {
                                        (l.b, l.w) = bk.last;
                                    }
                                    sc.ibox.truncate(bk.nibox);
                                    sc.open.clear();
                                    sc.open.extend_from_slice(&sc.snap);
                                    f.cx = bk.x;
                                    sc.dx = dx;
                                    self.line_end(&mut sc, &mut f);
                                    i = bk.item;
                                    resume = bk.pos;
                                    continue 'items;
                                }
                                self.line_end(&mut sc, &mut f);
                                continue;
                            }
                            if f.x1 - f.x0 < f.w
                                && let Some(ny) = self.float_end(f.cy, false)
                                && ny > f.cy
                            {
                                // too narrow beside the floats: go below the next one
                                f.cy = ny;
                                self.line_start(&mut sc, &mut f);
                                continue;
                            }
                            if ts.break_any {
                                let room = f.x1 - f.cx;
                                let mut cut = q0 + 1;
                                while cut < r && at(cut + 1) - at(q0) <= room {
                                    cut += 1;
                                }
                                if cut < r && (0xDC00..0xE000).contains(&sc.txt[cut as usize]) {
                                    cut += 1;
                                }
                                r = cut.min(r);
                            }
                        }
                        let wdt = at(r) - at(q0);
                        match sc.frags.last_mut() {
                            Some(l) if l.bx == NONE && l.node == node && l.b == q0 => {
                                l.b = r;
                                l.w = go(l.w, wdt);
                            }
                            _ => sc.frags.push(Frag { node, a: q0, b: r, x: f.cx, w: wdt, above, below, font: fi as u16, bx: NONE, shift }),
                        }
                        f.cx = go(f.cx, wdt);
                        f.has = true;
                        q0 = r;
                    }
                    sc.dx = dx;
                }
                It::Open(c) => {
                    let s = self.st(c);
                    let (m, pad) = self.inline_edge(&s, false);
                    f.cx = go(f.cx, m);
                    let ib = if Self::decorated(&s) {
                        sc.ibox.push(IBox { node: c, x0: f.cx, x1: f.cx, first: true, last: false });
                        sc.ibox.len() as u32 - 1
                    } else {
                        NONE
                    };
                    sc.open.push((c, ib));
                    f.cx = go(f.cx, pad);
                }
                It::Close(_) => {
                    if let Some((c, ib)) = sc.open.pop() {
                        let s = self.st(c);
                        let (m, pad) = self.inline_edge(&s, true);
                        f.cx = go(f.cx, pad);
                        if ib != NONE {
                            sc.ibox[ib as usize].x1 = f.cx;
                            sc.ibox[ib as usize].last = true;
                        }
                        f.cx = go(f.cx, m);
                    }
                }
                It::Atom(c) => {
                    let bx = if self.draw {
                        let b = f.kid;
                        if b as usize >= self.p.boxes.len() {
                            break;
                        }
                        f.kid = self.p.boxes[b as usize].end;
                        b
                    } else {
                        let s = self.st(c);
                        let e = self.edges(&s, w);
                        self.island(c, (w - e.m[1] - e.m[3]).max(0), w).0
                    };
                    let (aw, ah, above) = self.atom_dims(c, bx, &f);
                    if f.has && f.cx + aw > f.x1 && wraps(st.ws) {
                        self.line_end(&mut sc, &mut f);
                    }
                    sc.frags.push(Frag { node: c, a: 0, b: 0, x: f.cx, w: aw, above, below: ah - above, font: 0, bx, shift: 0 });
                    f.cx = go(f.cx, aw);
                    f.has = true;
                    f.brk = None;
                    any = true;
                }
                It::Blk(c) => {
                    if f.has || !sc.frags.is_empty() {
                        self.line_end(&mut sc, &mut f);
                    }
                    if self.draw {
                        let b = f.kid;
                        if b as usize >= self.p.boxes.len() {
                            break;
                        }
                        let bx = self.p.boxes[b as usize];
                        f.kid = bx.end;
                        f.cy = bx.y + bx.h + self.mb(c, w, 0).get();
                    } else {
                        let mt = self.mt(c, w, 0).get();
                        let h = self.block(c, x, f.cy + mt, w, None);
                        f.cy = go(f.cy, mt + h + self.mb(c, w, 0).get());
                    }
                    self.line_start(&mut sc, &mut f);
                }
                It::Float(c) => {
                    f.brk = None;
                    if f.has {
                        sc.pend.push(c);
                    } else {
                        self.out_float(c, &mut f);
                        let cx = f.cx - f.x0;
                        (f.x0, f.x1) = self.band(f.cy, f.sa + f.sb, f.x, f.x + f.w);
                        f.cx = f.x0 + cx;
                    }
                }
                It::Abs(c) => {
                    f.brk = None;
                    if !self.draw {
                        self.abs.push(Abs { node: c, x: f.cx, y: f.cy, cb: self.cb });
                    }
                }
                It::Br => {
                    self.line_end(&mut sc, &mut f);
                    any = true;
                }
            }
            i += 1;
        }
        if f.has || !sc.frags.is_empty() {
            self.line_end(&mut sc, &mut f);
        } else {
            for k in 0..sc.pend.len() {
                let c = sc.pend[k];
                self.out_float(c, &mut f);
            }
        }
        let h = if any { f.cy - y } else { 0 };
        sc.txt.clear();
        sc.items.clear();
        sc.frags.clear();
        sc.ibox.clear();
        sc.open.clear();
        sc.pend.clear();
        if self.pool.len() < 8 {
            self.pool.push(sc);
        }
        h
    }

    // ---- widths that content asks for -------------------------------------------------------------

    /// The narrowest and the widest the inline run would like to be.
    fn run_mm(&mut self, first: u32, stop: u32) -> (i32, i32) {
        let mut sc = self.pool.pop().unwrap_or_default();
        sc.space = true;
        self.collect(&mut sc, first, stop, 0);
        let (mut min, mut max, mut cur, mut word) = (0i32, 0i32, 0i32, 0i32);
        for i in 0..sc.items.len() {
            match sc.items[i] {
                It::Text { node, a, b } => {
                    let ts = self.p.styles[self.p.nodes[node as usize].style as usize];
                    let fi = self.font(&ts);
                    self.select(fi);
                    let wrap = matches!(ts.ws, 0 | 3 | 4);
                    let mut dx = take(&mut sc.dx);
                    self.measure(&sc.txt[a as usize..b as usize], &mut dx);
                    let mut prev = 0;
                    for q in a..b {
                        let wq = dx[(q - a) as usize].wrapping_sub(prev);
                        prev = dx[(q - a) as usize];
                        if wrap && can_break(&sc.txt, q as usize) && (q > 0 || cur == 0) {
                            min = min.max(word);
                            word = 0;
                        }
                        // the space a word ends in doesn't make it wider
                        if !(wrap && sc.txt[q as usize] == 0x20) {
                            word = word.saturating_add(wq);
                        } else {
                            min = min.max(word);
                            word = 0;
                        }
                        cur = cur.saturating_add(wq);
                    }
                    sc.dx = dx;
                }
                It::Open(c) | It::Close(c) => {
                    let s = self.st(c);
                    let (m, pad) = self.inline_edge(&s, matches!(sc.items[i], It::Close(_)));
                    cur = cur.saturating_add(m + pad);
                    word = word.saturating_add(m + pad);
                }
                It::Atom(c) | It::Float(c) => {
                    let s = self.st(c);
                    let e = self.edges(&s, 0);
                    let (amin, amax) = self.intrinsic(c);
                    let m = e.m[1] + e.m[3];
                    min = min.max(word).max(amin + m);
                    word = 0;
                    cur = cur.saturating_add(amax + m);
                }
                It::Blk(c) => {
                    let s = self.st(c);
                    let e = self.edges(&s, 0);
                    let (bmin, bmax) = self.intrinsic(c);
                    let m = e.m[1] + e.m[3];
                    min = min.max(word).max(bmin + m);
                    max = max.max(cur).max(bmax + m);
                    (word, cur) = (0, 0);
                }
                It::Br => {
                    min = min.max(word);
                    max = max.max(cur);
                    (word, cur) = (0, 0);
                }
                It::Abs(_) => {}
            }
        }
        min = min.max(word);
        max = max.max(cur);
        sc.txt.clear();
        sc.items.clear();
        if self.pool.len() < 8 {
            self.pool.push(sc);
        }
        (min.clamp(0, WIDEST), max.clamp(0, WIDEST))
    }

    /// The narrowest and the widest the content of block container `n` would like to be.
    fn content_mm(&mut self, n: u32) -> (i32, i32) {
        let (mut min, mut max) = (0, 0);
        let mut run = NONE;
        let mut c = self.node(n).first;
        let close = |me: &mut Self, run: &mut u32, stop: u32, min: &mut i32, max: &mut i32| {
            if *run != NONE {
                let (a, b) = me.run_mm(*run, stop);
                *min = (*min).max(a);
                *max = (*max).max(b);
                *run = NONE;
            }
        };
        while c != NONE {
            let node = self.node(c);
            if node.tag == Tag::Text {
                if run == NONE && !self.blank(&node) {
                    run = c;
                }
            } else {
                let st = self.st(c);
                if st.display == Display::None || st.position == 2 {
                } else if st.block_level() && st.float == 0 {
                    close(self, &mut run, c, &mut min, &mut max);
                    let e = self.edges(&st, 0);
                    let (a, b) = self.intrinsic(c);
                    min = min.max(a + e.m[1] + e.m[3]);
                    max = max.max(b + e.m[1] + e.m[3]);
                } else if run == NONE {
                    run = c;
                }
            }
            c = node.next;
        }
        close(self, &mut run, NONE, &mut min, &mut max);
        (min, max)
    }

    /// The narrowest and the widest the border box of `n` would like to be.
    fn intrinsic(&mut self, n: u32) -> (i32, i32) {
        if self.late() {
            return (0, 0);
        }
        let st = self.st(n);
        let node = self.node(n);
        let e = self.edges(&st, 0);
        let extras = e.h();
        if replaced(node.tag) {
            let (w, _) = self.replaced_size(n, &st, WIDE);
            let w = w + extras;
            // a picture that may shrink with its container asks for nothing
            let min = if st.max_w.pct > 0.0 || st.width.pct > 0.0 { extras } else { w };
            return (min, w);
        }
        let fixed = st.width.fixed().map(|w| if st.border_box { w } else { w + extras });
        if let Some(w) = fixed
            && st.display != Display::Cell
            && st.display != Display::Table
        {
            return (w, w);
        }
        let (mut min, mut max) = match st.display {
            Display::Table => {
                let g = self.table_grid(n, &st);
                let fx = g.fixed.saturating_add(extras);
                let sum = |v: &[i32]| v.iter().fold(fx, |a, &b| a.saturating_add(b));
                (sum(&g.min), sum(&g.max))
            }
            Display::Flex | Display::InlineFlex => {
                let items = self.flex_items(n);
                let gap = (st.gap[1 - st.column as usize].round() as i32).saturating_mul((items.len() as i32 - 1).max(0));
                let (mut smin, mut smax, mut mmin, mut mmax) = (0i32, 0i32, 0, 0);
                for it in &items {
                    let m = it.m[1] + it.m[3];
                    smin = smin.saturating_add(it.min + m);
                    smax = smax.saturating_add(it.max + m);
                    mmin = mmin.max(it.min + m);
                    mmax = mmax.max(it.max + m);
                }
                if st.column {
                    (mmin + extras, mmax + extras)
                } else {
                    (
                        if st.wrap { mmin } else { smin.saturating_add(gap) }.saturating_add(extras),
                        smax.saturating_add(gap).saturating_add(extras),
                    )
                }
            }
            Display::Grid => {
                let (mut mmin, mut mmax, mut count) = (0, 0, 0);
                let mut c = node.first;
                while c != NONE {
                    let cn = self.node(c);
                    if cn.tag != Tag::Text && self.st(c).display != Display::None {
                        let (a, b) = self.intrinsic(c);
                        mmin = mmin.max(a);
                        mmax = mmax.max(b);
                        count += 1;
                    }
                    c = cn.next;
                }
                let cols = if st.grid == 0 { 1 } else { self.p.grids[st.grid as usize - 1].len().max(1) as i32 }.min(count.max(1));
                let gap = (st.gap[1].round() as i32).saturating_mul(cols - 1);
                (mmin + extras, mmax.saturating_mul(cols).saturating_add(gap).saturating_add(extras))
            }
            _ => {
                let (a, b) = self.content_mm(n);
                (a + extras, b + extras)
            }
        };
        if let Some(w) = fixed {
            // a cell's width is a wish: its content still sets the least
            max = w.max(min);
            if st.display == Display::Table {
                min = min.max(w);
            }
        }
        if let Some(mx) = st.max_w.fixed() {
            let mx = if st.border_box { mx } else { mx + extras };
            min = min.min(mx);
            max = max.min(mx);
        }
        if let Some(mn) = st.min_w.fixed() {
            let mn = if st.border_box { mn } else { mn + extras };
            min = min.max(mn);
            max = max.max(mn);
        }
        let min = min.clamp(0, WIDEST);
        (min, max.clamp(min, WIDEST))
    }

    // ---- pictures and controls --------------------------------------------------------------------

    /// The content size of a replaced element.
    fn replaced_size(&mut self, n: u32, st: &Style, cw: i32) -> (i32, i32) {
        let node = self.node(n);
        let k = self.p.k;
        let px = |v: f32| (v * k).round() as i32;
        let base = if cw >= WIDE { 0 } else { cw };
        let e = self.edges(st, cw);
        let inner = |v: i32, extra: i32| if st.border_box { (v - extra).max(0) } else { v };
        let w = self.px(st.width, base).filter(|_| st.width.pct == 0.0 || cw < WIDE).map(|v| inner(v, e.h()));
        let h = st.height.fixed().map(|v| inner(v, e.v()));
        let fi = self.font(st);
        let (fa, fd) = (self.p.fonts[fi].asc, self.p.fonts[fi].desc);
        let natural: Option<(i32, i32)> = match node.tag {
            Tag::Img => self.res.size(n).map(|(a, b)| (px(a as f32), px(b as f32))),
            Tag::Input => {
                self.select(fi);
                Some(match input_kind(self.src, &node) {
                    1 | 2 => (px(13.0), px(13.0)),
                    3 => {
                        let label = self.input_label(&node);
                        (self.text_width(&label).max(px(8.0)), fa + fd)
                    }
                    4 => (px(129.0), px(16.0)),
                    5 => (px(44.0), px(23.0)),
                    6 => (px(240.0), fa + fd),
                    _ => {
                        let size = attr_str(self.src, &node, "size").and_then(|s| s.parse::<i32>().ok()).unwrap_or(20).clamp(1, 200);
                        (size * px(7.3) + px(1.0), fa + fd)
                    }
                })
            }
            Tag::Select => {
                self.select(fi);
                let mut wmax = px(20.0);
                let mut c = node.first;
                let mut depth = 0;
                while c != NONE && depth < 500 {
                    let o = self.node(c);
                    if o.tag == Tag::Option && o.first != NONE {
                        let t = self.node(o.first);
                        let s: Vec<u16> = self.span(t.a, t.b).iter().copied().filter(|&c| !matches!(c, 9 | 10 | 13)).collect();
                        wmax = wmax.max(self.text_width(&s));
                    }
                    c = if o.tag == Tag::Optgroup && o.first != NONE {
                        o.first
                    } else if o.next != NONE || o.parent == n {
                        o.next
                    } else {
                        self.node(o.parent).next
                    };
                    depth += 1;
                }
                Some((wmax + px(24.0), fa + fd))
            }
            Tag::Textarea => {
                let num =
                    |name: &str, d: i32| attr_str(self.src, &node, name).and_then(|s| s.parse::<i32>().ok()).unwrap_or(d).clamp(1, 500);
                Some((num("cols", 20) * px(7.3), num("rows", 2) * (fa + fd)))
            }
            Tag::Audio => Some((px(300.0), px(54.0))),
            Tag::Svg => {
                // no size given: as the viewBox says
                let vb = attr_str(self.src, &node, "viewbox")
                    .map(|s| s.split([' ', ',']).filter_map(|p| p.parse::<f32>().ok()).collect::<Vec<f32>>());
                match vb {
                    Some(v) if v.len() == 4 && v[2] > 0.0 && v[3] > 0.0 => Some((px(v[2]), px(v[3]))),
                    _ => Some((px(300.0), px(150.0))),
                }
            }
            _ => Some((px(300.0), px(150.0))),
        };
        let (mut cw_, mut ch_) = match (w, h, natural) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some((nw, nh))) if nw > 0 => (w, (nh as i64 * w as i64 / nw as i64) as i32),
            (None, Some(h), Some((nw, nh))) if nh > 0 => ((nw as i64 * h as i64 / nh as i64) as i32, h),
            (Some(w), None, _) => (w, 0),
            (None, Some(h), _) => (0, h),
            (None, None, Some(nat)) => nat,
            (None, None, None) => {
                // a picture that isn't there shows its alt text
                self.select(fi);
                let alt: Vec<u16> = attr_str(self.src, &node, "alt").unwrap_or_default().encode_utf16().collect();
                if alt.is_empty() { (px(16.0), px(16.0)) } else { (self.text_width(&alt) + px(22.0), (fa + fd).max(px(16.0))) }
            }
        };
        // never wider than allowed; the height follows
        let limit = match self.px(st.max_w, base) {
            Some(mx) if st.max_w.pct == 0.0 || cw < WIDE => Some(inner(mx, e.h())),
            _ => None,
        };
        if let Some(mx) = limit
            && cw_ > mx
        {
            if h.is_none() && cw_ > 0 {
                ch_ = (ch_ as i64 * mx as i64 / cw_ as i64) as i32;
            }
            cw_ = mx;
        }
        if let Some(mn) = st.min_w.fixed() {
            cw_ = cw_.max(mn);
        }
        if let Some(mx) = st.max_h.fixed().map(|v| inner(v, e.v()))
            && ch_ > mx
        {
            if w.is_none() && ch_ > 0 {
                cw_ = (cw_ as i64 * mx as i64 / ch_ as i64) as i32;
            }
            ch_ = mx;
        }
        (cw_.max(0), ch_.max(0))
    }

    fn input_label(&self, node: &Node) -> Vec<u16> {
        let s = attr_str(self.src, node, "value").unwrap_or_else(|| {
            match attr_str(self.src, node, "type").unwrap_or_default().to_ascii_lowercase().as_str() {
                "submit" => "Submit".into(),
                "reset" => "Reset".into(),
                _ => String::new(),
            }
        });
        s.encode_utf16().collect()
    }

    fn draw_atom(&mut self, b: &Bx, node: &Node, st: &Style) {
        let e = self.edges(st, b.w);
        let rc = RECT {
            left: b.x + e.b[3] + e.p[3],
            top: b.y + e.b[0] + e.p[0],
            right: b.x + b.w - e.b[1] - e.p[1],
            bottom: b.y + b.h - e.b[2] - e.p[2],
        };
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        if w <= 0 || h <= 0 {
            return;
        }
        let k = self.p.k;
        let px = |v: f32| (v * k).round() as i32;
        let fi = self.font(st);
        self.select(fi);
        let (fa, fd) = (self.p.fonts[fi].asc, self.p.fonts[fi].desc);
        let base = rc.top + (h - fa - fd) / 2 + fa;
        let dc = self.dc;
        let clip_text = |me: &mut Self, t: &[u16], x: i32, color: u32| unsafe {
            let save = SaveDC(dc);
            IntersectClipRect(dc, rc.left, rc.top, rc.right, rc.bottom);
            me.out(x, base, t, color);
            RestoreDC(dc, save);
        };
        const ACCENT: u32 = 0xFFD4_7800;
        match node.tag {
            Tag::Img => {
                if !self.res.draw(dc, b.node, &rc) {
                    let alt: Vec<u16> = attr_str(self.src, node, "alt").unwrap_or_default().encode_utf16().collect();
                    let s = px(12.0).min(h).min(w);
                    let ic = RECT {
                        left: rc.left + px(2.0),
                        top: rc.top + (h - s) / 2,
                        right: rc.left + px(2.0) + s,
                        bottom: rc.top + (h - s) / 2 + s,
                    };
                    self.rounded(&ic, px(2.0), 0, 1, 0xFF9A_9A9A);
                    clip_text(self, &alt, rc.left + s + px(6.0), st.color);
                }
            }
            Tag::Input => match input_kind(self.src, node) {
                kind @ (1 | 2) => {
                    let on = attr(self.src, node, "checked").is_some();
                    let r = if kind == 2 { w / 2 } else { px(2.0) };
                    self.backdrop = 0xFFFF_FFFF;
                    self.rounded(&rc, r, if on { ACCENT } else { 0xFFFF_FFFF }, 1, if on { ACCENT } else { 0xFF76_7676 });
                    if on && kind == 2 {
                        let d = w / 4;
                        self.rounded(
                            &RECT { left: rc.left + d, top: rc.top + d, right: rc.right - d, bottom: rc.bottom - d },
                            w,
                            0xFFFF_FFFF,
                            0,
                            0,
                        );
                    } else if on {
                        unsafe {
                            let pen = CreatePen(PS_SOLID, px(1.6).max(1), 0xFF_FFFF);
                            let old = SelectObject(dc, pen as HGDIOBJ);
                            let pts = [
                                POINT { x: rc.left + w * 22 / 100, y: rc.top + h * 52 / 100 },
                                POINT { x: rc.left + w * 42 / 100, y: rc.top + h * 72 / 100 },
                                POINT { x: rc.left + w * 78 / 100, y: rc.top + h * 28 / 100 },
                            ];
                            Polyline(dc, pts.as_ptr(), 3);
                            SelectObject(dc, old);
                            DeleteObject(pen as HGDIOBJ);
                        }
                    }
                }
                3 => {
                    let t = self.input_label(node);
                    let tw = self.text_width(&t);
                    clip_text(self, &t, rc.left + (w - tw) / 2, st.color);
                }
                4 => {
                    let num = |name: &str, d: f32| attr_str(self.src, node, name).and_then(|s| s.parse::<f32>().ok()).unwrap_or(d);
                    let (lo, hi) = (num("min", 0.0), num("max", 100.0));
                    let v = ((num("value", (lo + hi) / 2.0) - lo) / (hi - lo).max(0.001)).clamp(0.0, 1.0);
                    let (mid, t, r) = (rc.top + h / 2, px(2.0), h / 2);
                    let tx = rc.left + r + ((w - 2 * r) as f32 * v) as i32;
                    self.rounded(&RECT { left: rc.left, top: mid - t, right: rc.right, bottom: mid + t }, t, 0xFFEF_EFEF, 1, 0xFFB2_B2B2);
                    self.rounded(&RECT { left: rc.left, top: mid - t, right: tx, bottom: mid + t }, t, ACCENT, 0, 0);
                    self.rounded(&RECT { left: tx - r, top: mid - r, right: tx + r, bottom: mid + r }, r, ACCENT, 0, 0);
                }
                5 => {
                    let c = attr_str(self.src, node, "value").and_then(|v| crate::webcss::color(&v)).unwrap_or(crate::webcss::BLACK);
                    crate::fill(
                        dc,
                        &RECT { left: rc.left + px(2.0), top: rc.top + px(2.0), right: rc.right - px(2.0), bottom: rc.bottom - px(2.0) },
                        rgb(c),
                    );
                }
                6 => {
                    let t: Vec<u16> = "Choose File   No file chosen".encode_utf16().collect();
                    clip_text(self, &t, rc.left, st.color);
                }
                _ => {
                    let password = attr_str(self.src, node, "type").is_some_and(|t| t.eq_ignore_ascii_case("password"));
                    match attr_str(self.src, node, "value").filter(|v| !v.is_empty()) {
                        Some(v) => {
                            let t: Vec<u16> = if password { v.chars().map(|_| 0x2022).collect() } else { v.encode_utf16().collect() };
                            clip_text(self, &t, rc.left, st.color);
                        }
                        None => {
                            let t: Vec<u16> = attr_str(self.src, node, "placeholder").unwrap_or_default().encode_utf16().collect();
                            clip_text(self, &t, rc.left, 0xFF75_7575);
                        }
                    }
                }
            },
            Tag::Select => {
                // the chosen option, or the first
                let (mut pick, mut c, mut steps) = (NONE, node.first, 0);
                while c != NONE && steps < 2000 {
                    let o = self.node(c);
                    if o.tag == Tag::Option {
                        if pick == NONE {
                            pick = c;
                        }
                        if attr(self.src, &o, "selected").is_some() {
                            pick = c;
                            break;
                        }
                    }
                    c = if o.tag == Tag::Optgroup && o.first != NONE {
                        o.first
                    } else if o.next != NONE || o.parent == b.node {
                        o.next
                    } else {
                        self.node(o.parent).next
                    };
                    steps += 1;
                }
                if pick != NONE && self.node(pick).first != NONE {
                    let t = self.node(self.node(pick).first);
                    let mut s = Vec::new();
                    webdom::decode(self.span(t.a, t.b), &mut s);
                    let s: Vec<u16> =
                        String::from_utf16_lossy(&s).split_whitespace().collect::<Vec<_>>().join(" ").encode_utf16().collect();
                    clip_text(self, &s, rc.left + px(2.0), st.color);
                }
                unsafe {
                    let pen = CreatePen(PS_SOLID, px(1.3).max(1), rgb(st.color));
                    let old = SelectObject(dc, pen as HGDIOBJ);
                    let (cx, cy, d) = (rc.right - px(10.0), rc.top + h / 2, px(3.5));
                    let pts =
                        [POINT { x: cx - d, y: cy - d / 2 }, POINT { x: cx, y: cy + d / 2 }, POINT { x: cx + d + 1, y: cy - d / 2 - 1 }];
                    Polyline(dc, pts.as_ptr(), 3);
                    SelectObject(dc, old);
                    DeleteObject(pen as HGDIOBJ);
                }
            }
            Tag::Textarea => {
                let (t, dim) = match node.first {
                    c if c != NONE => (self.span(self.node(c).a, self.node(c).b).to_vec(), false),
                    _ => (attr_str(self.src, node, "placeholder").unwrap_or_default().encode_utf16().collect(), true),
                };
                if !t.is_empty() {
                    unsafe {
                        SetTextAlign(dc, TA_TOP | TA_LEFT);
                        SetTextColor(dc, if dim { 0x75_7575 } else { rgb(st.color) });
                        let mut r = rc;
                        DrawTextW(dc, t.as_ptr(), t.len() as i32, &mut r, DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL);
                        SetTextAlign(dc, TA_BASELINE | TA_LEFT);
                    }
                }
            }
            _ => {
                // what can't be shown here: a quiet frame with its name
                if st.bg >> 24 == 0 {
                    self.fill_a(&rc, 0x14_808080);
                }
                let name: Vec<u16> = format!("<{}>", node.tag.name()).encode_utf16().collect();
                let tw = self.text_width(&name);
                if tw + px(8.0) < w && fa + fd < h {
                    clip_text(self, &name, rc.left + (w - tw) / 2, 0xFF90_9090);
                }
            }
        }
    }

    /// The bullet or number of a list item, left of its first line.
    fn marker(&mut self, b: &Bx, node: &Node, st: &Style) {
        let e = self.edges(st, b.w);
        let (fi, above, _) = self.reach(st);
        self.select(fi);
        let asc = self.p.fonts[fi].asc;
        let base = b.y + e.b[0] + e.p[0] + above;
        let left = b.x + e.b[3] + e.p[3];
        let em = st.size.round() as i32;
        let col = blend(st.color, self.backdrop);
        match st.list {
            1..=3 => {
                let d = (em * 3 / 8).max(3);
                let (x, y) = (left - em * 5 / 8 - d, base - asc * 2 / 5 - d / 2);
                let rc = RECT { left: x, top: y, right: x + d, bottom: y + d };
                match st.list {
                    1 => self.rounded(&rc, d, col, 0, 0),
                    2 => self.rounded(&rc, d, 0, 1, col),
                    _ => crate::fill(self.dc, &rc, rgb(col)),
                }
            }
            9 => {
                let open = node.parent != NONE && attr(self.src, &self.node(node.parent), "open").is_some();
                let t = [if open { 0x25BE } else { 0x25B8 }];
                let w = self.text_width(&t);
                self.out(left - w - em / 4, base, &t, st.color);
            }
            _ => {
                let mut s = String::new();
                let n = b.a.max(1);
                match st.list {
                    5 => alpha(n, &mut s),
                    6 => {
                        alpha(n, &mut s);
                        s = s.to_uppercase();
                    }
                    7 => roman(n, &mut s),
                    8 => {
                        roman(n, &mut s);
                        s = s.to_uppercase();
                    }
                    _ => s = (b.a as i32).to_string(),
                }
                s.push('.');
                let t: Vec<u16> = s.encode_utf16().collect();
                let w = self.text_width(&t);
                self.out(left - w - em * 2 / 5, base, &t, st.color);
            }
        }
    }

    // ---- painting boxes ---------------------------------------------------------------------------

    fn dib(&mut self, side: i32) -> *mut u32 {
        if self.dib.3 < side {
            unsafe {
                if !self.dib.0.is_null() {
                    DeleteDC(self.dib.0);
                    DeleteObject(self.dib.1 as HGDIOBJ);
                }
                let side = side.max(32);
                let mut bi: BITMAPINFO = zeroed();
                bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = side;
                bi.bmiHeader.biHeight = -side;
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                let mut bits = null_mut();
                let bmp = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                let dc = CreateCompatibleDC(null_mut());
                SelectObject(dc, bmp as HGDIOBJ);
                self.dib = (dc, bmp, bits as *mut u32, if bits.is_null() { 0 } else { side });
            }
        }
        self.dib.2
    }

    /// Fill with a colour that may let what is under it show through.
    fn fill_a(&mut self, rc: &RECT, c: u32) {
        let a = c >> 24;
        if a == 0 || rc.right <= rc.left || rc.bottom <= rc.top {
            return;
        }
        if a == 255 {
            crate::fill(self.dc, rc, rgb(c));
            return;
        }
        let p = self.dib(1);
        if p.is_null() {
            return;
        }
        unsafe {
            *p = premul(c, 255);
            let bf = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 1 };
            GdiAlphaBlend(self.dc, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, self.dib.0, 0, 0, 1, 1, bf);
        }
    }

    /// A rectangle with round corners, smooth at the edges: filled with `fill`, with a border `bw`
    /// wide in `bc` inside its edge.
    fn rounded(&mut self, rc: &RECT, r: i32, fill: u32, bw: i32, bc: u32) {
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        if w <= 0 || h <= 0 {
            return;
        }
        let r = r.min(w / 2).min(h / 2).clamp(0, 512);
        let bw = if bc >> 24 == 0 { 0 } else { bw.min(w / 2).min(h / 2) };
        // the straight parts
        self.fill_a(&RECT { left: rc.left + r, top: rc.top + bw, right: rc.right - r, bottom: rc.top + r }, fill);
        self.fill_a(&RECT { left: rc.left + bw, top: rc.top + r, right: rc.right - bw, bottom: rc.bottom - r }, fill);
        self.fill_a(&RECT { left: rc.left + r, top: rc.bottom - r, right: rc.right - r, bottom: rc.bottom - bw }, fill);
        if bw > 0 {
            self.fill_a(&RECT { left: rc.left + r, top: rc.top, right: rc.right - r, bottom: rc.top + bw }, bc);
            self.fill_a(&RECT { left: rc.left + r, top: rc.bottom - bw, right: rc.right - r, bottom: rc.bottom }, bc);
            self.fill_a(&RECT { left: rc.left, top: rc.top + r, right: rc.left + bw, bottom: rc.bottom - r }, bc);
            self.fill_a(&RECT { left: rc.right - bw, top: rc.top + r, right: rc.right, bottom: rc.bottom - r }, bc);
        }
        if r == 0 {
            return;
        }
        // the corners, by how much of each pixel the shape covers
        let p = self.dib(r);
        if p.is_null() {
            return;
        }
        let side = self.dib.3 as usize;
        let (rf, ri) = (r as f32, (r - bw) as f32);
        for corner in 0..4 {
            let (right, bottom) = (corner & 1 == 1, corner & 2 == 2);
            for j in 0..r {
                for i in 0..r {
                    let dx = rf - (if right { r - 1 - i } else { i } as f32 + 0.5);
                    let dy = rf - (if bottom { r - 1 - j } else { j } as f32 + 0.5);
                    let d = (dx * dx + dy * dy).sqrt();
                    let co = (rf - d + 0.5).clamp(0.0, 1.0);
                    let ci = if bw == 0 {
                        co
                    } else if ri <= 0.0 {
                        0.0
                    } else {
                        (ri - d + 0.5).clamp(0.0, 1.0)
                    };
                    let px = add(premul(fill, (ci * 255.0) as u32), premul(bc, ((co - ci) * 255.0) as u32));
                    unsafe { *p.add(j as usize * side + i as usize) = px };
                }
            }
            let (x, y) = (if right { rc.right - r } else { rc.left }, if bottom { rc.bottom - r } else { rc.top });
            let bf = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 1 };
            unsafe { GdiAlphaBlend(self.dc, x, y, r, r, self.dib.0, 0, 0, r, r, bf) };
        }
    }

    /// The background and borders of a box.
    fn decorate(&mut self, rc: &RECT, st: &Style, no_bg: bool) {
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        if w <= 0 || h <= 0 {
            return;
        }
        let bws = [st.border(0), st.border(1), st.border(2), st.border(3)];
        let r = (st.radius.round() as i32).min(w / 2).min(h / 2);
        let uniform = bws.iter().all(|&b| b == bws[0]) && st.bc.iter().all(|&c| c == st.bc[0]) && st.bstyle.iter().all(|&s| s == 1);
        let bg = if no_bg { 0 } else { st.bg };
        if st.bg2 != 0 && !no_bg {
            // a gradient: from one colour to the other
            let (c0, c1) = (blend(st.bg, self.backdrop), blend(if st.bg2 == 1 { 0 } else { st.bg2 }, self.backdrop));
            let v = |x: i32, y: i32, c: u32| TRIVERTEX {
                x,
                y,
                Red: ((c & 255) << 8) as u16,
                Green: (c & 0xFF00) as u16,
                Blue: ((c >> 8) & 0xFF00) as u16,
                Alpha: 0,
            };
            let verts = [v(rc.left, rc.top, c0), v(rc.right, rc.bottom, c1)];
            let mesh = GRADIENT_RECT { UpperLeft: 0, LowerRight: 1 };
            unsafe {
                let save = SaveDC(self.dc);
                if r > 0 {
                    // region coordinates are the device's
                    let mut org = POINT { x: 0, y: 0 };
                    GetViewportOrgEx(self.dc, &mut org);
                    let rgn =
                        CreateRoundRectRgn(rc.left + org.x, rc.top + org.y, rc.right + org.x + 1, rc.bottom + org.y + 1, r * 2, r * 2);
                    ExtSelectClipRgn(self.dc, rgn, RGN_AND);
                    DeleteObject(rgn as HGDIOBJ);
                }
                GdiGradientFill(
                    self.dc,
                    verts.as_ptr(),
                    2,
                    &mesh as *const _ as *const _,
                    1,
                    if st.grad_h { GRADIENT_FILL_RECT_H } else { GRADIENT_FILL_RECT_V },
                );
                RestoreDC(self.dc, save);
            }
            if r > 0 && uniform && bws[0] > 0 {
                self.rounded(rc, r, 0, bws[0], st.bc[0]);
                return;
            }
        } else if r > 0 {
            self.rounded(rc, r, bg, if uniform { bws[0] } else { 0 }, st.bc[0]);
            if uniform {
                return;
            }
        } else {
            self.fill_a(rc, bg);
        }
        // straight borders, side by side
        for i in 0..4 {
            let bw = bws[i];
            if bw == 0 || st.bc[i] >> 24 == 0 {
                continue;
            }
            let side = match i {
                0 => RECT { bottom: rc.top + bw, ..*rc },
                1 => RECT { left: rc.right - bw, ..*rc },
                2 => RECT { top: rc.bottom - bw, ..*rc },
                _ => RECT { right: rc.left + bw, ..*rc },
            };
            if st.bstyle[i] == 1 {
                self.fill_a(&side, st.bc[i]);
                continue;
            }
            // dashes or dots along the side
            let (on, gap) = if st.bstyle[i] == 2 { (bw * 3, bw * 2) } else { (bw, bw) };
            let horizontal = i % 2 == 0;
            let (mut at, end) = if horizontal { (side.left, side.right) } else { (side.top, side.bottom) };
            while at < end {
                let to = (at + on).min(end);
                let piece = if horizontal { RECT { left: at, right: to, ..side } } else { RECT { top: at, bottom: to, ..side } };
                self.fill_a(&piece, st.bc[i]);
                at = go(at, on + gap);
            }
        }
    }

    // ---- tables -----------------------------------------------------------------------------------

    /// The cells of table `n` in their grid, and what width each column asks for.
    fn table_grid(&mut self, n: u32, st: &Style) -> Grid {
        let mut g = Grid::default();
        let (mut head, mut body, mut foot) = (Vec::new(), Vec::new(), Vec::new());
        let mut c = self.node(n).first;
        while c != NONE {
            let node = self.node(c);
            if node.tag != Tag::Text {
                match self.st(c).display {
                    Display::Caption => g.caps.push(c),
                    Display::Row => body.push(c),
                    Display::RowGroup => {
                        let into = match node.tag {
                            Tag::Thead => &mut head,
                            Tag::Tfoot => &mut foot,
                            _ => &mut body,
                        };
                        let mut r = node.first;
                        while r != NONE {
                            let rn = self.node(r);
                            if rn.tag != Tag::Text && self.st(r).display == Display::Row {
                                into.push(r);
                            }
                            r = rn.next;
                        }
                    }
                    _ => {}
                }
            }
            c = node.next;
        }
        g.rows = head;
        g.rows.append(&mut body);
        g.rows.append(&mut foot);
        // rows each column is still taken for by a cell from above
        let mut taken: Vec<u32> = Vec::new();
        for r in 0..g.rows.len() {
            let mut col = 0usize;
            let mut c = self.node(g.rows[r]).first;
            while c != NONE {
                let node = self.node(c);
                if node.tag != Tag::Text && self.st(c).display == Display::Cell {
                    while col < taken.len() && taken[col] > 0 {
                        col += 1;
                    }
                    let num = |name: &str| attr_str(self.src, &node, name).and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(1);
                    let span = num("colspan").clamp(1, 200) as usize;
                    let rspan = match num("rowspan") {
                        0 => (g.rows.len() - r) as u32,
                        v => v.min((g.rows.len() - r) as u32),
                    };
                    let (min, max) = self.intrinsic(c);
                    let pct = self.st(c).width.pct;
                    g.cells.push(Cell { node: c, col: col as u32, span: span as u32, row: r as u32, rspan, min, max, pct, bx: 0, h: 0 });
                    if taken.len() < col + span {
                        taken.resize(col + span, 0);
                    }
                    for t in &mut taken[col..col + span] {
                        *t = rspan;
                    }
                    col += span;
                }
                c = node.next;
            }
            for t in &mut taken {
                *t = t.saturating_sub(1);
            }
        }
        let ncols = taken.len();
        g.min = vec![0; ncols];
        g.max = vec![0; ncols];
        g.pct = vec![0.0; ncols];
        g.collapse = st.collapse;
        g.sp = if st.collapse { 0 } else { st.spacing.round() as i32 };
        if let Some(first) = g.cells.first() {
            let cs = self.st(first.node);
            g.ov = if st.collapse { (cs.border(3), cs.border(0)) } else { (0, 0) };
        }
        let join = if st.collapse { -g.ov.0 } else { g.sp };
        for cell in g.cells.iter().filter(|c| c.span == 1) {
            let k = cell.col as usize;
            g.min[k] = g.min[k].max(cell.min);
            g.max[k] = g.max[k].max(cell.max);
            g.pct[k] = g.pct[k].max(cell.pct);
        }
        // a cell over several columns widens them if they are too narrow for it
        for cell in g.cells.iter().filter(|c| c.span > 1) {
            let (a, b) = (cell.col as usize, (cell.col + cell.span) as usize);
            let between = join * (cell.span as i32 - 1);
            for (have, need) in [(&mut g.min, cell.min), (&mut g.max, cell.max)] {
                let lack = need - have[a..b].iter().sum::<i32>() - between;
                if lack > 0 {
                    let each = lack / cell.span as i32 + 1;
                    for v in &mut have[a..b] {
                        *v = go(*v, each);
                    }
                }
            }
        }
        for k in 0..ncols {
            g.max[k] = g.max[k].max(g.min[k]);
        }
        let e = self.edges(st, 0);
        g.fixed = if st.collapse { -(g.ov.0 * (ncols as i32 - 1).max(0)) } else { g.sp * (ncols as i32 + 1) + e.h() };
        g
    }

    /// Lay out table `n`, whose border box starts at (x, y). Returns its width, its height and the
    /// height of the captions above it.
    #[allow(clippy::too_many_arguments)]
    fn table(&mut self, n: u32, x: i32, y: i32, avail: i32, spec: Option<i32>, st: &Style, e: &Edges) -> (i32, i32, i32) {
        let mut g = self.table_grid(n, st);
        let ncols = g.min.len();
        let (smin, smax) = (g.min.iter().sum::<i32>(), g.max.iter().sum::<i32>());
        let tw = match spec {
            Some(w) => w.max(smin + g.fixed),
            None => (smax + g.fixed).min(avail).max(smin + g.fixed),
        };
        // share the width among the columns
        let room = tw - g.fixed;
        let mut cw: Vec<i32> = vec![0; ncols];
        if room >= smax {
            let extra = room - smax;
            for k in 0..ncols {
                cw[k] =
                    g.max[k] + if smax > 0 { (extra as i64 * g.max[k] as i64 / smax as i64) as i32 } else { extra / ncols.max(1) as i32 };
            }
        } else {
            let range = (smax - smin).max(1);
            for k in 0..ncols {
                cw[k] = g.min[k] + ((g.max[k] - g.min[k]) as i64 * (room - smin).max(0) as i64 / range as i64) as i32;
            }
        }
        // columns given as a share of the table take it from the others
        if g.pct.iter().any(|&p| p > 0.0) {
            let mut left = room;
            let mut free = 0;
            for k in 0..ncols {
                if g.pct[k] > 0.0 {
                    cw[k] = ((room as f32 * g.pct[k] / 100.0) as i32).max(g.min[k]);
                    left = go(left, -(cw[k]));
                } else {
                    free = go(free, cw[k]);
                }
            }
            if free > 0 && left > 0 {
                for k in 0..ncols {
                    if g.pct[k] == 0.0 {
                        cw[k] = ((cw[k] as i64 * left as i64 / free as i64) as i32).max(g.min[k]);
                    }
                }
            }
        }
        if ncols > 0 {
            // whatever rounding left over
            let used: i32 = cw.iter().sum::<i32>();
            let k = ncols - 1;
            cw[k] = (cw[k] + room - used).max(g.min[k]);
        }
        let join = if g.collapse { -g.ov.0 } else { g.sp };
        let left = if g.collapse { x } else { x + e.b[3] + e.p[3] + g.sp };
        let mut colx = vec![left; ncols + 1];
        for k in 0..ncols {
            colx[k + 1] = colx[k] + cw[k] + join;
        }
        let tw = if g.collapse { (colx[ncols] - join - x).max(tw.min(avail.max(0))).max(0) } else { tw };
        // captions go above, as wide as the table
        let mut cy = y;
        for k in 0..g.caps.len() {
            let c = g.caps[k];
            let m = self.edges(&self.st(c), tw);
            cy = go(cy, m.m[0]);
            cy = go(cy, self.block(c, x, cy, tw, Some(tw)) + m.m[2]);
        }
        let cap = cy - y;
        let top = cy;
        cy = go(cy, if g.collapse { 0 } else { e.b[0] + e.p[0] + g.sp });
        let grid_w = if ncols == 0 { 0 } else { colx[ncols] - join - colx[0] };
        let mut rowh = vec![0; g.rows.len()];
        let mut rowy = vec![0; g.rows.len() + 1];
        // the rows' own boxes (their backgrounds) come first, so that a cell reaching down from a row
        // above is painted over the rows it crosses
        let r0 = self.p.boxes.len();
        for (r, &tr) in g.rows.iter().enumerate() {
            let ri = (r0 + r) as u32;
            self.p.boxes.push(Bx {
                node: tr,
                end: ri + 1,
                x: colx[0],
                y: cy,
                w: grid_w,
                h: 0,
                lo: 0,
                hi: 0,
                a: 0,
                b: 0,
                kind: BLOCK,
                flags: 0,
            });
        }
        for r in 0..g.rows.len() {
            let tr = g.rows[r];
            rowy[r] = cy;
            let ri = (r0 + r) as u32;
            self.p.boxes[ri as usize].y = cy;
            let mut hmax = self.st(tr).height.fixed().unwrap_or(0);
            for k in 0..g.cells.len() {
                let cell = g.cells[k];
                if cell.row as usize == r {
                    let (a, b) = (cell.col as usize, (cell.col + cell.span) as usize);
                    let w = colx[b] - join - colx[a];
                    g.cells[k].bx = self.p.boxes.len() as u32;
                    g.cells[k].h = self.block(cell.node, colx[a], cy, w, Some(w));
                    if cell.rspan == 1 {
                        hmax = hmax.max(g.cells[k].h);
                    }
                }
                // a tall cell that ends here needs the rows it spans to add up to it
                let c = g.cells[k];
                if c.rspan > 1 && (c.row + c.rspan - 1) as usize == r {
                    hmax = hmax.max(c.h - (cy - rowy[c.row as usize]));
                }
            }
            rowh[r] = hmax;
            self.p.boxes[ri as usize].h = hmax;
            cy = go(cy, hmax + if g.collapse { -g.ov.1 } else { g.sp });
        }
        rowy[g.rows.len()] = cy;
        let vjoin = if g.collapse { -g.ov.1 } else { g.sp };
        // every cell is as tall as its rows; its content sits where vertical-align says
        for cell in &g.cells {
            let last = (cell.row + cell.rspan) as usize;
            let full = rowy[last] - vjoin - rowy[cell.row as usize];
            let b = cell.bx as usize;
            let dy = match self.st(cell.node).valign {
                4 | 0 => 0,
                5 => full - cell.h,
                _ => (full - cell.h) / 2,
            };
            self.p.boxes[b].h = full.max(cell.h);
            let end = self.p.boxes[b].end;
            if dy > 0 {
                self.shift(cell.bx + 1, end, 0, dy);
            }
        }
        if !g.rows.is_empty() && g.collapse {
            cy = go(cy, g.ov.1);
        }
        let bottom = cy + if g.collapse { 0 } else { e.b[2] + e.p[2] };
        (tw, (bottom - top).max(0), cap)
    }

    // ---- flexbox and grid -------------------------------------------------------------------------

    fn flex_items(&mut self, n: u32) -> Vec<FlexItem> {
        let mut v = Vec::new();
        let mut run = NONE;
        let mut c = self.node(n).first;
        loop {
            let node = if c == NONE { None } else { Some(self.node(c)) };
            let inline = match &node {
                Some(nd) if nd.tag == Tag::Text => !self.blank(nd) || run != NONE,
                _ => false,
            };
            if inline {
                if run == NONE {
                    run = c;
                }
            } else {
                if run != NONE {
                    // text straight inside the container is an item of its own
                    let (min, max) = self.run_mm(run, c);
                    v.push(FlexItem {
                        node: NONE,
                        first: run,
                        stop: c,
                        min,
                        max,
                        base: max,
                        m: [0; 4],
                        auto: [false; 4],
                        grow: 0.0,
                        shrink: 1.0,
                        align: 255,
                        size: 0,
                        b0: 0,
                        h: 0,
                        hauto: true,
                    });
                    run = NONE;
                }
                let Some(nd) = node else { break };
                let st = self.st(c);
                if st.display == Display::None {
                } else if st.position == 2 {
                    if !self.draw {
                        v.push(FlexItem {
                            node: c,
                            first: NONE,
                            stop: NONE,
                            min: 0,
                            max: 0,
                            base: 0,
                            m: [0; 4],
                            auto: [false; 4],
                            grow: -1.0,
                            shrink: 0.0,
                            align: 0,
                            size: 0,
                            b0: 0,
                            h: 0,
                            hauto: false,
                        });
                    }
                } else if nd.tag != Tag::Text {
                    let e = self.edges(&st, 0);
                    let (min, max) = self.intrinsic(c);
                    v.push(FlexItem {
                        node: c,
                        first: NONE,
                        stop: NONE,
                        min,
                        max,
                        base: max,
                        m: e.m,
                        auto: e.auto,
                        grow: st.grow,
                        shrink: st.shrink,
                        align: st.self_,
                        size: 0,
                        b0: 0,
                        h: 0,
                        hauto: st.height.auto,
                    });
                }
            }
            if c == NONE {
                break;
            }
            c = self.node(c).next;
        }
        v
    }

    fn flex_item(&mut self, it: &mut FlexItem, n: u32, x: i32, y: i32, w: i32) {
        it.b0 = self.p.boxes.len() as u32;
        it.h = if it.node == NONE { self.lines(n, it.first, it.stop, x, y, w) } else { self.block(it.node, x, y, w, Some(w)) };
    }

    /// Lay out the children of flex container `n` in the content box at (x, y). Returns its height.
    fn flex(&mut self, n: u32, x: i32, y: i32, w: i32, hdef: Option<i32>, st: &Style) -> i32 {
        let mut items = self.flex_items(n);
        // positioned children are placed later, against their containing block
        items.retain(|it| {
            if it.grow < 0.0 {
                self.abs.push(Abs { node: it.node, x, y, cb: self.cb });
            }
            it.grow >= 0.0
        });
        let (rgap, cgap) = (st.gap[0].round() as i32, st.gap[1].round() as i32);
        if st.column {
            let mut cy = y;
            for k in 0..items.len() {
                let mut it = items[k];
                let ist = if it.node == NONE { None } else { Some(self.st(it.node)) };
                let align = if it.align != 255 { it.align } else { st.items };
                let room = (w - it.m[1] - it.m[3]).max(0);
                let iw = match &ist {
                    Some(s) if !s.width.auto => {
                        let e = self.edges(s, w);
                        let v = s.width.at(w);
                        self.clamp_w(s, if s.border_box { v } else { v + e.h() }, w, e.h())
                    }
                    Some(s) if align == 0 && !it.auto[1] && !it.auto[3] => {
                        let e = self.edges(s, w);
                        self.clamp_w(s, room, w, e.h())
                    }
                    Some(_) => it.max.min(room).max(it.min.min(room)),
                    None => room,
                };
                let free = (room - iw).max(0);
                let off = if it.auto[3] && it.auto[1] {
                    free / 2
                } else if it.auto[3] {
                    free
                } else if it.auto[1] {
                    0
                } else {
                    match align {
                        2 => free / 2,
                        3 => free,
                        _ => 0,
                    }
                };
                cy = go(cy, it.m[0]);
                let ix = x + it.m[3] + off;
                self.flex_item(&mut it, n, ix, cy, iw);
                cy = go(cy, it.h + it.m[2] + rgap);
                items[k] = it;
            }
            let total = if items.is_empty() { 0 } else { cy - y - rgap };
            // with a set height: stretch or move the items along it
            if let Some(hd) = hdef
                && hd > total
            {
                let free = hd - total;
                let grow: f32 = items.iter().map(|it| it.grow).sum();
                let count = items.len() as i32;
                let (mut lead, mut between) = (0, 0);
                if grow <= 0.0 {
                    match st.justify {
                        1 => lead = free / 2,
                        2 => lead = free,
                        3 if count > 1 => between = free / (count - 1),
                        4 => (lead, between) = (free / count.max(1) / 2, free / count.max(1)),
                        5 => (lead, between) = (free / (count + 1), free / (count + 1)),
                        _ => {}
                    }
                }
                let mut moved = lead;
                let (mut upto, mut given) = (0.0f32, 0);
                for it in &items {
                    let end = self.p.boxes[it.b0 as usize].end;
                    self.shift(it.b0, end, 0, moved);
                    if grow > 0.0 && it.grow > 0.0 {
                        upto += it.grow;
                        let to = (free as f32 * upto / grow.max(1.0)).round() as i32;
                        self.p.boxes[it.b0 as usize].h = go(self.p.boxes[it.b0 as usize].h, to - given);
                        moved = go(moved, to - given);
                        given = to;
                    }
                    moved = go(moved, between);
                }
                return hd;
            }
            return total;
        }
        // rows: where items don't fit side by side and may wrap, a new line starts
        for it in &mut items {
            if it.node != NONE {
                let s = self.st(it.node);
                let e = self.edges(&s, w);
                let own = |v: i32| if s.border_box { v } else { v + e.h() };
                if let Some(b) = self.px(s.basis, w) {
                    it.base = own(b);
                } else if let Some(v) = self.px(s.width, w) {
                    it.base = own(v);
                }
                it.base = self.clamp_w(&s, it.base, w, e.h());
                // an item can shrink to its content's least, or to a width it was given below that
                it.min = it.min.min(it.base);
                if let Some(mn) = self.px(s.min_w, w) {
                    it.min = own(mn);
                }
            }
        }
        let mut cy = y;
        let mut start = 0;
        while start < items.len() {
            let mut end = start + 1;
            let mut sum = items[start].base + items[start].m[1] + items[start].m[3];
            while end < items.len() {
                let next = items[end].base + items[end].m[1] + items[end].m[3] + cgap;
                if st.wrap && sum + next > w {
                    break;
                }
                sum = go(sum, next);
                end += 1;
            }
            let line = &mut items[start..end];
            let count = line.len() as i32;
            let mut free = w - sum;
            for it in line.iter_mut() {
                it.size = it.base;
            }
            if free > 0 {
                let grow: f32 = line.iter().map(|it| it.grow).sum();
                if grow > 0.0 {
                    // shared out running-total first, so that rounding loses no pixel
                    let (mut upto, mut given) = (0.0f32, 0);
                    for it in line.iter_mut() {
                        upto += it.grow;
                        let to = (free as f32 * upto / grow.max(1.0)).round() as i32;
                        it.size = go(it.size, to - given);
                        given = to;
                    }
                }
            } else if free < 0 {
                // shrink, each by its share, none below its least; what one can't give the others do
                for _ in 0..4 {
                    let weight: f32 = line.iter().filter(|it| it.size > it.min).map(|it| it.shrink * it.base.max(1) as f32).sum();
                    let over = line.iter().map(|it| it.size + it.m[1] + it.m[3]).sum::<i32>() + cgap * (count - 1) - w;
                    if weight <= 0.0 || over <= 0 {
                        break;
                    }
                    for it in line.iter_mut().filter(|it| it.size > it.min) {
                        let cut = (over as f32 * it.shrink * it.base.max(1) as f32 / weight).ceil() as i32;
                        it.size = (it.size - cut).max(it.min);
                    }
                }
            }
            free = w - line.iter().map(|it| it.size + it.m[1] + it.m[3]).sum::<i32>() - cgap * (count - 1);
            // margins set to auto take the free room before justify-content sees it
            let autos = line.iter().map(|it| it.auto[1] as i32 + it.auto[3] as i32).sum::<i32>();
            let per_auto = if autos > 0 && free > 0 { free / autos } else { 0 };
            if autos > 0 {
                free = 0;
            }
            let free = free.max(0);
            let (mut lead, mut between) = (0, cgap);
            match st.justify {
                1 => lead = free / 2,
                2 => lead = free,
                3 if count > 1 => between += free / (count - 1),
                4 => {
                    lead = free / count / 2;
                    between += free / count;
                }
                5 => {
                    lead = free / (count + 1);
                    between += free / (count + 1);
                }
                _ => {}
            }
            let mut cx = x + lead;
            let mut line_h = 0;
            for it in line.iter_mut() {
                cx = go(cx, it.m[3] + if it.auto[3] { per_auto } else { 0 });
                let mut item = *it;
                self.flex_item(&mut item, n, cx, cy + it.m[0], it.size);
                *it = item;
                cx = go(cx, it.size + it.m[1] + if it.auto[1] { per_auto } else { 0 } + between);
                line_h = line_h.max(it.h + it.m[0] + it.m[2]);
            }
            if let Some(hd) = hdef
                && !st.wrap
            {
                line_h = line_h.max(hd);
            }
            for it in line.iter() {
                let outer = it.h + it.m[0] + it.m[2];
                let align = if it.align != 255 { it.align } else { st.items };
                let b = it.b0 as usize;
                let end_box = self.p.boxes[b].end;
                match align {
                    0 if it.hauto && it.node != NONE && !it.auto[0] && !it.auto[2] => {
                        self.p.boxes[b].h = go(self.p.boxes[b].h, line_h - outer)
                    }
                    2 => self.shift(it.b0, end_box, 0, (line_h - outer) / 2),
                    3 => self.shift(it.b0, end_box, 0, line_h - outer),
                    _ if it.auto[0] && it.auto[2] => self.shift(it.b0, end_box, 0, (line_h - outer) / 2),
                    _ if it.auto[0] => self.shift(it.b0, end_box, 0, line_h - outer),
                    _ => {}
                }
            }
            cy = go(cy, line_h + rgap);
            start = end;
        }
        if items.is_empty() { 0 } else { cy - y - rgap }
    }

    /// Lay out the children of grid container `n` in its columns, row after row.
    fn grid(&mut self, n: u32, x: i32, y: i32, w: i32, st: &Style) -> i32 {
        let (rgap, cgap) = (st.gap[0].round() as i32, st.gap[1].round() as i32);
        let mut tracks: Vec<Track> =
            if st.grid == 0 { vec![Track { v: 1.0, unit: 1 }] } else { self.p.grids[st.grid as usize - 1].clone() };
        if let Some(t) = tracks.iter().find(|t| t.unit == 4).copied() {
            // as many columns of at least that width as fit
            let least = t.v.round() as i32;
            let count = ((w + cgap) / (least + cgap).max(1)).clamp(1, 64) as usize;
            tracks = vec![Track { v: 1.0, unit: 1 }; count];
        }
        let ncols = tracks.len().max(1);
        let gaps = cgap * (ncols as i32 - 1);
        let mut cw = vec![0; ncols];
        let (mut used, mut fr) = (0, 0.0);
        for (k, t) in tracks.iter().enumerate() {
            match t.unit {
                0 => cw[k] = t.v.round() as i32,
                2 => cw[k] = ((w - gaps) as f32 * t.v / 100.0) as i32,
                _ => fr += t.v,
            }
            used = go(used, cw[k]);
        }
        let room = (w - gaps - used).max(0);
        for (k, t) in tracks.iter().enumerate() {
            if t.unit == 1 {
                cw[k] = (room as f32 * t.v / fr.max(0.01)) as i32;
            }
        }
        let mut colx = vec![x; ncols + 1];
        for k in 0..ncols {
            colx[k + 1] = colx[k] + cw[k] + cgap;
        }
        let (mut cy, mut col, mut row_h) = (y, 0usize, 0);
        let mut row: Vec<(u32, i32, bool)> = Vec::new();
        let mut any = false;
        let mut c = self.node(n).first;
        loop {
            let node = if c == NONE { None } else { Some(self.node(c)) };
            let item = match &node {
                Some(nd) if nd.tag != Tag::Text => {
                    let s = self.st(c);
                    if s.position == 2 && s.display != Display::None {
                        self.abs.push(Abs { node: c, x, y: cy, cb: self.cb });
                    }
                    (s.display != Display::None && s.position != 2).then_some(s)
                }
                _ => None,
            };
            let span = item.as_ref().map_or(0, |s| if s.span == 255 { ncols } else { (s.span as usize).min(ncols) });
            if c == NONE || (item.is_some() && col + span > ncols) {
                // the row is full: its items are all as tall as the tallest
                for &(b0, h, hauto) in &row {
                    if hauto && st.items == 0 {
                        self.p.boxes[b0 as usize].h = go(self.p.boxes[b0 as usize].h, row_h - h);
                    }
                }
                if !row.is_empty() {
                    cy = go(cy, row_h + rgap);
                }
                row.clear();
                (col, row_h) = (0, 0);
            }
            let Some(nd) = node else { break };
            if let Some(s) = item {
                let e = self.edges(&s, w);
                let iw = (colx[col + span] - cgap - colx[col] - e.m[1] - e.m[3]).max(0);
                let b0 = self.p.boxes.len() as u32;
                let h = self.block(c, colx[col] + e.m[3], cy + e.m[0], iw, Some(iw));
                let outer = h + e.m[0] + e.m[2];
                row.push((b0, outer, s.height.auto));
                row_h = row_h.max(outer);
                col += span;
                any = true;
            }
            c = nd.next;
        }
        if any { cy - y - rgap } else { 0 }
    }
}

#[derive(Default)]
struct Grid {
    cells: Vec<Cell>,
    rows: Vec<u32>,
    caps: Vec<u32>,
    min: Vec<i32>,
    max: Vec<i32>,
    pct: Vec<f32>,
    collapse: bool,
    /// The space between cells, and how far collapsed borders overlap (across, down).
    sp: i32,
    ov: (i32, i32),
    /// The part of the table's width that isn't columns.
    fixed: i32,
}

#[derive(Clone, Copy)]
struct Cell {
    node: u32,
    col: u32,
    span: u32,
    row: u32,
    rspan: u32,
    min: i32,
    max: i32,
    pct: f32,
    bx: u32,
    h: i32,
}

#[derive(Clone, Copy)]
struct FlexItem {
    /// The element, or NONE for a run of text from `first` up to `stop`.
    node: u32,
    first: u32,
    stop: u32,
    min: i32,
    max: i32,
    base: i32,
    m: [i32; 4],
    auto: [bool; 4],
    grow: f32,
    shrink: f32,
    align: u8,
    size: i32,
    b0: u32,
    h: i32,
    hauto: bool,
}

/// `c` (0xAABBGGRR) as a premultiplied BGRA pixel, at `cover`/255 of its strength.
fn premul(c: u32, cover: u32) -> u32 {
    let a = (c >> 24) * cover.min(255) / 255;
    let ch = |s: u32| ((c >> s) & 255) * a / 255;
    (a << 24) | (ch(0) << 16) | (ch(8) << 8) | ch(16)
}

fn add(a: u32, b: u32) -> u32 {
    let ch = |s: u32| (((a >> s) & 255) + ((b >> s) & 255)).min(255) << s;
    ch(24) | ch(16) | ch(8) | ch(0)
}

/// Which element's `id` or `name` is `frag`?
pub fn find_anchor(src: &[u16], nodes: &[Node], frag: &str) -> Option<u32> {
    nodes
        .iter()
        .position(|n| {
            n.tag != Tag::Text
                && n.tag != Tag::Root
                && (attr(src, n, "id").is_some_and(|v| eq16(v, frag))
                    || (n.tag == Tag::A && attr(src, n, "name").is_some_and(|v| eq16(v, frag))))
        })
        .map(|i| i as u32)
}
