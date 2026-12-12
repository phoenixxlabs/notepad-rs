//! Markdown preview: a side pane that renders the current tab with plain GDI.
//!
//! Memory rule: the pane keeps only a table of block positions (a few bytes per paragraph) and a
//! handful of fonts, all created when it opens and freed when it closes. Text is read from the edit
//! control's own buffer at paint time; only the blocks on screen are formatted.

use super::*;
use windows_sys::Win32::UI::Controls::SetScrollInfo;

const TIMER_RELAYOUT: usize = 1;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Heading(u8),
    Para,
    Code,
    Quote,
    Item { ordered: bool, num: u32, depth: u8, task: u8 }, // task: 0 none, 1 open, 2 done
    Rule,
    Table,
}

#[derive(Clone, Copy)]
struct Blk {
    kind: Kind,
    a: usize, // first char of the block's first line
    b: usize, // end of the block's last line
    y: i32,
    h: i32,
}

pub struct Md {
    pub hwnd: HWND,
    pub visible: bool,
    sid: u64,
    blocks: Vec<Blk>,
    fonts: Vec<(u32, HFONT)>,
    scroll: i32,
    total: i32,
    width: i32,
    links: Vec<(RECT, String)>,
    last_first: usize,
    hover_link: bool,
}

impl Md {
    pub fn new() -> Md {
        Md {
            hwnd: null_mut(),
            visible: false,
            sid: 0,
            blocks: Vec::new(),
            fonts: Vec::new(),
            scroll: 0,
            total: 0,
            width: 0,
            links: Vec::new(),
            last_first: usize::MAX,
            hover_link: false,
        }
    }
}

fn md() -> &'static mut Md {
    &mut app().md
}

pub fn width() -> i32 {
    let a = app();
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(a.hwnd, &mut rc) };
    let side = if a.home.visible { home::width() } else { 0 };
    ((rc.right - side) / 2).max(scale(220))
}

pub fn toggle() {
    if !md().visible {
        webpane::close();
    }
    let m = md();
    m.visible = !m.visible;
    unsafe {
        if m.visible {
            m.sid = cur_doc().sid;
            if m.hwnd.is_null() {
                create();
            }
            m.scroll = 0;
            m.last_first = usize::MAX;
        } else {
            free();
        }
    }
    layout();
    if m.visible {
        relayout();
    }
}

unsafe fn create() {
    let a = app();
    unsafe {
        let cls = w("NpMarkdown");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: a.inst,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc);
        md().hwnd = CreateWindowExW(0, cls.as_ptr(), null(), WS_CHILD | WS_VSCROLL, 0, 0, 0, 0, a.hwnd, null_mut(), a.inst, null());
        allow_dark(md().hwnd, a.dark);
        set_theme(md().hwnd, if a.dark { Some("DarkMode_Explorer") } else { None });
    }
}

/// Closing the pane gives back everything it held.
unsafe fn free() {
    let m = md();
    unsafe {
        if !m.hwnd.is_null() {
            DestroyWindow(m.hwnd);
            m.hwnd = null_mut();
        }
    }
    drop_fonts();
    m.blocks = Vec::new();
    m.links = Vec::new();
    trim_ws();
}

fn drop_fonts() {
    for (_, f) in md().fonts.drain(..) {
        unsafe { DeleteObject(f as HGDIOBJ) };
    }
    md().fonts = Vec::new();
}

pub fn on_theme() {
    let m = md();
    if !m.hwnd.is_null() {
        let a = app();
        allow_dark(m.hwnd, a.dark);
        set_theme(m.hwnd, if a.dark { Some("DarkMode_Explorer") } else { None });
        unsafe { InvalidateRect(m.hwnd, null(), 0) };
    }
}

pub fn on_dpi() {
    if md().visible {
        drop_fonts();
        relayout();
    }
}

pub fn place(x: i32, y: i32, wdt: i32, ht: i32) {
    let m = md();
    if m.hwnd.is_null() {
        return;
    }
    unsafe {
        if !m.visible || wdt <= 0 {
            ShowWindow(m.hwnd, SW_HIDE);
            return;
        }
        MoveWindow(m.hwnd, x, y, wdt, ht, 1);
        ShowWindow(m.hwnd, SW_SHOWNA);
    }
    if wdt != m.width {
        relayout();
    }
}

/// The text changed: re-layout shortly after typing pauses.
/// Another tab became current.
pub fn on_switch() {
    let m = md();
    if m.visible {
        if m.sid != cur_doc().sid || syntax::lang_of(app().cur) != syntax::Lang::Markdown {
            toggle();
            return;
        }
        m.scroll = 0;
        m.last_first = usize::MAX;
        relayout();
    }
}

/// Keep the preview roughly level with the editor.
pub fn sync() {
    let m = md();
    if !m.visible || crate::split::passive() || m.hwnd.is_null() || m.blocks.is_empty() {
        return;
    }
    let a = app();
    let first = sm(a.edit, EM_GETFIRSTVISIBLELINE, 0, 0) as usize;
    if first == m.last_first {
        return;
    }
    m.last_first = first;
    let c = sm(a.edit, EM_LINEINDEX, first, 0).max(0) as usize;
    let y = if first == 0 { 0 } else { m.blocks.iter().take_while(|b| b.a <= c).last().map_or(0, |b| b.y - scale(16)) };
    set_scroll(y);
}

fn set_scroll(y: i32) {
    let m = md();
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(m.hwnd, &mut rc) };
    let max = (m.total - rc.bottom).max(0);
    let y = y.clamp(0, max);
    if y != m.scroll {
        m.scroll = y;
        update_scrollbar();
        unsafe { InvalidateRect(m.hwnd, null(), 0) };
    }
}

fn update_scrollbar() {
    let m = md();
    unsafe {
        let mut rc: RECT = zeroed();
        GetClientRect(m.hwnd, &mut rc);
        let si = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL,
            nMin: 0,
            nMax: m.total.max(0),
            nPage: rc.bottom.max(0) as u32,
            nPos: m.scroll,
            nTrackPos: 0,
        };
        SetScrollInfo(m.hwnd, SB_VERT, &si, 1);
    }
}

// ---- fonts ----------------------------------------------------------------------------------------

const BOLD: u32 = 1;
const ITALIC: u32 = 2;
const CODE: u32 = 4;
const STRIKE: u32 = 8;
const LINK: u32 = 16;

fn body_px() -> i32 {
    scale(15)
}

/// size: 0 body, 1..=6 heading level.
fn font(size: u8, style: u32) -> HFONT {
    let key = (size as u32) << 8 | style;
    let m = md();
    if let Some(&(_, f)) = m.fonts.iter().find(|(k, _)| *k == key) {
        return f;
    }
    let base = body_px();
    let px = match size {
        1 => base * 2,
        2 => base * 3 / 2,
        3 => base * 5 / 4,
        4 => base * 11 / 10,
        6 => base * 9 / 10,
        _ => base,
    };
    let px = if style & CODE != 0 { px * 9 / 10 } else { px };
    let mut lf: LOGFONTW = unsafe { zeroed() };
    lf.lfHeight = -px;
    lf.lfWeight = if style & BOLD != 0 || size > 0 { 600 } else { 400 };
    lf.lfItalic = (style & ITALIC != 0) as u8;
    lf.lfUnderline = (style & LINK != 0) as u8;
    lf.lfStrikeOut = (style & STRIKE != 0) as u8;
    lf.lfQuality = CLEARTYPE_QUALITY;
    let face: Vec<u16> = w(if style & CODE != 0 { "Cascadia Mono" } else { "Segoe UI" });
    let face = if style & CODE != 0 && !font_exists("Cascadia Mono") { w("Consolas") } else { face };
    lf.lfFaceName[..face.len().min(32)].copy_from_slice(&face[..face.len().min(32)]);
    let f = unsafe { CreateFontIndirectW(&lf) };
    m.fonts.push((key, f));
    f
}

pub fn font_exists(name: &str) -> bool {
    unsafe extern "system" fn cb(_: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, found: LPARAM) -> i32 {
        unsafe { *(found as *mut bool) = true };
        0
    }
    let mut found = false;
    unsafe {
        let dc = GetDC(null_mut());
        let mut lf: LOGFONTW = zeroed();
        let n = w(name);
        lf.lfFaceName[..n.len().min(32)].copy_from_slice(&n[..n.len().min(32)]);
        lf.lfCharSet = DEFAULT_CHARSET;
        EnumFontFamiliesExW(dc, &lf, Some(cb), &mut found as *mut bool as LPARAM, 0);
        ReleaseDC(null_mut(), dc);
    }
    found
}

// ---- block parsing ------------------------------------------------------------------------------------

fn lines(s: &[u16], a: usize, b: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut i = a;
    core::iter::from_fn(move || {
        if i >= b {
            return None;
        }
        let st = i;
        let e = s[i..b].iter().position(|&c| c == CR || c == LF).map_or(b, |p| i + p);
        i = e;
        if i < b && s[i] == CR {
            i += 1;
        }
        if i < b && s[i] == LF {
            i += 1;
        }
        Some((st, e))
    })
}

fn indent(l: &[u16]) -> usize {
    let mut n = 0;
    for &c in l {
        match c {
            0x20 => n += 1,
            0x09 => n += 4,
            _ => break,
        }
    }
    n
}
fn trim(l: &[u16]) -> &[u16] {
    let a = l.iter().position(|&c| c != 0x20 && c != 0x09).unwrap_or(l.len());
    let b = l.iter().rposition(|&c| c != 0x20 && c != 0x09).map_or(a, |p| p + 1);
    &l[a..b.max(a)]
}
fn is_blank(l: &[u16]) -> bool {
    trim(l).is_empty()
}
fn fence(l: &[u16]) -> Option<(u16, usize)> {
    let t = trim(l);
    let c = *t.first()?;
    if indent(l) > 3 || (c != 0x60 && c != 0x7E) {
        return None;
    }
    let n = t.iter().take_while(|&&x| x == c).count();
    (n >= 3).then_some((c, n))
}
fn heading(l: &[u16]) -> Option<u8> {
    let t = trim(l);
    let n = t.iter().take_while(|&&c| c == 0x23).count();
    (indent(l) <= 3 && (1..=6).contains(&n) && (t.len() == n || t[n] == 0x20 || t[n] == 0x09)).then_some(n as u8)
}
fn rule(l: &[u16]) -> bool {
    let t = trim(l);
    let Some(&c) = t.first() else { return false };
    matches!(c, 0x2D | 0x2A | 0x5F) && t.iter().all(|&x| x == c || x == 0x20) && t.iter().filter(|&&x| x == c).count() >= 3
}
fn setext(l: &[u16]) -> Option<u8> {
    let t = trim(l);
    let c = *t.first()?;
    (matches!(c, 0x3D | 0x2D) && t.iter().all(|&x| x == c)).then_some(if c == 0x3D { 1 } else { 2 })
}
/// List marker: (ordered, number, content offset within the line).
fn list_marker(l: &[u16]) -> Option<(bool, u32, usize)> {
    let i = l.iter().position(|&c| c != 0x20 && c != 0x09)?;
    let c = l[i];
    if matches!(c, 0x2D | 0x2A | 0x2B) && l.get(i + 1).is_none_or(|&x| x == 0x20 || x == 0x09) {
        return Some((false, 0, (i + 2).min(l.len())));
    }
    let d = l[i..].iter().take_while(|&&x| (0x30..=0x39).contains(&x)).count();
    if (1..=9).contains(&d) && matches!(l.get(i + d), Some(0x2E | 0x29)) && l.get(i + d + 1).is_none_or(|&x| x == 0x20) {
        let num = String::from_utf16_lossy(&l[i..i + d]).parse().unwrap_or(1);
        return Some((true, num, (i + d + 2).min(l.len())));
    }
    None
}
fn quote(l: &[u16]) -> bool {
    indent(l) <= 3 && trim(l).first() == Some(&0x3E)
}
fn table_sep(l: &[u16]) -> bool {
    let t = trim(l);
    t.contains(&0x2D) && t.contains(&0x7C) && t.iter().all(|&c| matches!(c, 0x7C | 0x2D | 0x3A | 0x20 | 0x09))
}
fn starts_block(l: &[u16]) -> bool {
    heading(l).is_some() || fence(l).is_some() || quote(l) || rule(l) || list_marker(l).is_some()
}

fn parse(s: &[u16]) -> Vec<Blk> {
    let ls: Vec<(usize, usize)> = lines(s, 0, s.len()).collect();
    let mut v: Vec<Blk> = Vec::new();
    let line = |k: usize| &s[ls[k].0..ls[k].1];
    let mut k = 0;
    let push = |v: &mut Vec<Blk>, kind, a, b| v.push(Blk { kind, a, b, y: 0, h: 0 });
    while k < ls.len() {
        let l = line(k);
        if is_blank(l) {
            k += 1;
            continue;
        }
        if let Some((c, n)) = fence(l) {
            let start = k;
            k += 1;
            while k < ls.len() && !fence(line(k)).is_some_and(|(c2, n2)| c2 == c && n2 >= n) {
                k += 1;
            }
            let (a, b) = if start + 1 < ls.len() && start + 1 < k.max(start + 1) {
                (ls[start + 1].0, ls[k - 1].1)
            } else {
                (ls[start].1, ls[start].1)
            };
            push(&mut v, Kind::Code, a, b.max(a));
            k += 1;
            continue;
        }
        if let Some(n) = heading(l) {
            push(&mut v, Kind::Heading(n), ls[k].0, ls[k].1);
            k += 1;
            continue;
        }
        if rule(l) {
            push(&mut v, Kind::Rule, ls[k].0, ls[k].1);
            k += 1;
            continue;
        }
        if quote(l) {
            let a = ls[k].0;
            while k < ls.len() && (quote(line(k)) || (!is_blank(line(k)) && !starts_block(line(k)))) {
                k += 1;
            }
            push(&mut v, Kind::Quote, a, ls[k - 1].1);
            continue;
        }
        if let Some((ordered, num, off)) = list_marker(l) {
            let a = ls[k].0;
            let depth = (indent(l) / 2).min(6) as u8;
            let body = trim(&l[off.min(l.len())..]);
            let task = if body.starts_with(&[0x5B, 0x20, 0x5D]) {
                1
            } else if body.len() >= 3 && body[0] == 0x5B && (body[1] | 0x20) == 0x78 && body[2] == 0x5D {
                2
            } else {
                0
            };
            k += 1;
            while k < ls.len() && !is_blank(line(k)) && list_marker(line(k)).is_none() && !starts_block(line(k)) {
                k += 1;
            }
            push(&mut v, Kind::Item { ordered, num, depth, task }, a, ls[k - 1].1);
            continue;
        }
        if l.contains(&0x7C) && k + 1 < ls.len() && table_sep(line(k + 1)) {
            let a = ls[k].0;
            k += 2;
            while k < ls.len() && line(k).contains(&0x7C) && !is_blank(line(k)) {
                k += 1;
            }
            push(&mut v, Kind::Table, a, ls[k - 1].1);
            continue;
        }
        if indent(l) >= 4 {
            let a = ls[k].0;
            while k < ls.len() && (indent(line(k)) >= 4 || is_blank(line(k))) {
                k += 1;
            }
            while k > 0 && is_blank(line(k - 1)) {
                k -= 1;
            }
            push(&mut v, Kind::Code, a, ls[k - 1].1);
            continue;
        }
        // paragraph (maybe a setext heading)
        let a = ls[k].0;
        k += 1;
        let mut kind = Kind::Para;
        while k < ls.len() && !is_blank(line(k)) {
            if let Some(n) = setext(line(k)) {
                kind = Kind::Heading(n);
                break;
            }
            if starts_block(line(k)) {
                break;
            }
            k += 1;
        }
        let end = ls[k - 1].1;
        push(&mut v, kind, a, end);
        if kind != Kind::Para {
            k += 1; // skip the underline
        }
    }
    v
}

// ---- inline content -----------------------------------------------------------------------------------

struct Run {
    text: Vec<u16>,
    style: u32,
    url: Option<String>,
}

/// Text of a block with its markers removed. Soft line breaks become spaces, hard ones '\n'.
fn content(s: &[u16], b: &Blk) -> Vec<u16> {
    let mut out = Vec::new();
    let all: Vec<(usize, usize)> = lines(s, b.a, b.b).collect();
    for (n, &(x, y)) in all.iter().enumerate() {
        let l = &s[x..y];
        let body: &[u16] = match b.kind {
            Kind::Heading(_) => {
                let t = trim(l);
                if heading(l).is_some() {
                    let h = t.iter().take_while(|&&c| c == 0x23).count();
                    let t = trim(&t[h..]);
                    let close = t.iter().rposition(|&c| c != 0x23).map_or(0, |p| p + 1);
                    trim(&t[..close])
                } else {
                    t
                }
            }
            Kind::Quote => {
                let t = trim(l);
                let mut i = 0;
                while i < t.len() && (t[i] == 0x3E || t[i] == 0x20) {
                    i += 1;
                }
                &t[i..]
            }
            Kind::Item { task, .. } if n == 0 => {
                let off = list_marker(l).map_or(0, |m| m.2);
                let t = trim(&l[off.min(l.len())..]);
                if task > 0 { trim(&t[3.min(t.len())..]) } else { t }
            }
            _ => trim(l),
        };
        let hard = l.ends_with(&[0x20, 0x20]) || body.last() == Some(&0x5C);
        let body = if body.last() == Some(&0x5C) { &body[..body.len() - 1] } else { body };
        out.extend_from_slice(body);
        if n + 1 < all.len() {
            out.push(if hard { LF } else { 0x20 });
        }
    }
    out
}

fn inline(t: &[u16], style: u32, out: &mut Vec<Run>) {
    let mut plain: Vec<u16> = Vec::new();
    let flush = |plain: &mut Vec<u16>, out: &mut Vec<Run>| {
        if !plain.is_empty() {
            out.push(Run { text: core::mem::take(plain), style, url: None });
        }
    };
    let mut i = 0;
    while i < t.len() {
        let c = t[i];
        match c {
            0x5C if i + 1 < t.len() && (t[i + 1] < 128 && (t[i + 1] as u8).is_ascii_punctuation()) => {
                plain.push(t[i + 1]);
                i += 2;
            }
            0x60 => {
                let n = t[i..].iter().take_while(|&&x| x == 0x60).count();
                let rest = &t[i + n..];
                let close =
                    (0..rest.len()).find(|&k| rest[k..].iter().take_while(|&&x| x == 0x60).count() == n && (k == 0 || rest[k - 1] != 0x60));
                match close {
                    Some(k) => {
                        flush(&mut plain, out);
                        let inner = trim(&rest[..k]);
                        out.push(Run { text: inner.to_vec(), style: style | CODE, url: None });
                        i += n + k + n;
                    }
                    None => {
                        plain.extend_from_slice(&t[i..i + n]);
                        i += n;
                    }
                }
            }
            0x2A | 0x5F | 0x7E => {
                let n = t[i..].iter().take_while(|&&x| x == c).count().min(3);
                let intraword = c == 0x5F && i > 0 && t[i - 1] < 128 && (t[i - 1] as u8).is_ascii_alphanumeric();
                let ok = !intraword && t.get(i + n).is_some_and(|&x| x != 0x20) && (c != 0x7E || n == 2);
                let close = if ok { delim(t, i + n, c, n) } else { None };
                match close {
                    Some(e) => {
                        flush(&mut plain, out);
                        let st = match (c, n) {
                            (0x7E, _) => STRIKE,
                            (_, 1) => ITALIC,
                            (_, 2) => BOLD,
                            _ => BOLD | ITALIC,
                        };
                        inline(&t[i + n..e], style | st, out);
                        i = e + n;
                    }
                    None => {
                        plain.extend_from_slice(&t[i..i + n]);
                        i += n;
                    }
                }
            }
            0x21 | 0x5B => {
                let img = c == 0x21;
                let b = i + img as usize;
                if t.get(b) == Some(&0x5B)
                    && let Some(close) = bracket_close(t, b)
                    && t.get(close + 1) == Some(&0x28)
                    && let Some(pe) = (close + 2..t.len()).find(|&k| t[k] == 0x29)
                {
                    flush(&mut plain, out);
                    let label = &t[b + 1..close];
                    let target = String::from_utf16_lossy(trim(&t[close + 2..pe]));
                    let url = target.split_whitespace().next().unwrap_or("").trim_matches(['<', '>']).to_string();
                    if img {
                        let mut s: Vec<u16> = "[image".encode_utf16().collect();
                        if !label.is_empty() {
                            s.extend(": ".encode_utf16());
                            s.extend_from_slice(label);
                        }
                        s.push(0x5D);
                        out.push(Run { text: s, style: style | ITALIC, url: None });
                    } else {
                        let start = out.len();
                        inline(label, style | LINK, out);
                        for r in &mut out[start..] {
                            r.url = Some(url.clone());
                        }
                    }
                    i = pe + 1;
                    continue;
                }
                plain.push(c);
                i += 1;
            }
            0x3C if t[i + 1..].starts_with(&"http".encode_utf16().collect::<Vec<_>>()) => {
                let e = (i..t.len()).find(|&k| t[k] == 0x3E).unwrap_or(t.len());
                flush(&mut plain, out);
                let url = String::from_utf16_lossy(&t[i + 1..e]);
                out.push(Run { text: t[i + 1..e].to_vec(), style: style | LINK, url: Some(url) });
                i = (e + 1).min(t.len());
            }
            0x68 if style & LINK == 0
                && (starts(t, i, "https://") || starts(t, i, "http://"))
                && (i == 0 || !(t[i - 1] < 128 && (t[i - 1] as u8).is_ascii_alphanumeric())) =>
            {
                let mut e = (i..t.len()).find(|&k| matches!(t[k], 0x20 | 0x0A | 0x29 | 0x3E | 0x22)).unwrap_or(t.len());
                while e > i && matches!(t[e - 1], 0x2E | 0x2C | 0x3B | 0x3A) {
                    e -= 1;
                }
                flush(&mut plain, out);
                out.push(Run { text: t[i..e].to_vec(), style: style | LINK, url: Some(String::from_utf16_lossy(&t[i..e])) });
                i = e;
            }
            _ => {
                plain.push(c);
                i += 1;
            }
        }
    }
    flush(&mut plain, out);
}

fn starts(t: &[u16], i: usize, p: &str) -> bool {
    p.bytes().enumerate().all(|(k, b)| t.get(i + k) == Some(&(b as u16)))
}

fn bracket_close(t: &[u16], open: usize) -> Option<usize> {
    let mut d = 0;
    for (k, &c) in t.iter().enumerate().skip(open) {
        if c == 0x5B {
            d += 1;
        } else if c == 0x5D {
            d -= 1;
            if d == 0 {
                return Some(k);
            }
        }
    }
    None
}

fn delim(t: &[u16], from: usize, c: u16, n: usize) -> Option<usize> {
    let mut k = from;
    while k + n <= t.len() {
        if t[k] == 0x5C {
            k += 2;
            continue;
        }
        if t[k..k + n].iter().all(|&x| x == c) && t[k - 1] != 0x20 && t.get(k + n) != Some(&c) {
            if c == 0x5F && t.get(k + n).is_some_and(|&x| x < 128 && (x as u8).is_ascii_alphanumeric()) {
                k += 1;
                continue;
            }
            return Some(k);
        }
        k += 1;
    }
    None
}

// ---- layout and drawing ----------------------------------------------------------------------------

struct Ctx {
    dc: HDC,
    draw: bool,
    dy: i32, // scroll offset applied when drawing
    clip_top: i32,
    clip_bottom: i32,
}

#[derive(Clone, Copy)]
struct Colors {
    text: COLORREF,
    dim: COLORREF,
    link: COLORREF,
    code_bg: COLORREF,
    border: COLORREF,
    bg: COLORREF,
    heading: COLORREF,
}

fn colors() -> Colors {
    let p = pal();
    if app().dark {
        Colors { text: p.editor_text, dim: 0xA0A0A0, link: 0xFF9F4C, code_bg: 0x333333, border: 0x444444, bg: p.editor, heading: 0xFFFFFF }
    } else {
        Colors { text: 0x1F1F1F, dim: 0x666666, link: 0xC0650A, code_bg: 0xF4F4F4, border: 0xDEDEDE, bg: p.editor, heading: 0x000000 }
    }
}

fn extent(dc: HDC, t: &[u16], f: HFONT) -> (i32, i32) {
    unsafe {
        let o = SelectObject(dc, f as HGDIOBJ);
        let mut sz: SIZE = zeroed();
        GetTextExtentPoint32W(dc, t.as_ptr(), t.len() as i32, &mut sz);
        SelectObject(dc, o);
        (sz.cx, sz.cy)
    }
}

/// Word-wrap runs into [x, x+wdt) starting at y. Returns the height used.
#[allow(clippy::too_many_arguments)]
fn flow(cx: &mut Ctx, runs: &[Run], size: u8, x: i32, y: i32, wdt: i32, col: COLORREF, links: &mut Vec<(RECT, String)>) -> i32 {
    let c = colors();
    let lh = |f: HFONT| extent(cx.dc, &[0x48], f).1;
    let base_h = lh(font(size, 0));
    let line_h = base_h * 3 / 2;
    // split runs into words (keeping trailing spaces), remembering style
    let mut words: Vec<(usize, usize, usize)> = Vec::new(); // (run, start, end)
    for (r, run) in runs.iter().enumerate() {
        let t = &run.text;
        let mut i = 0;
        while i < t.len() {
            if t[i] == LF {
                words.push((r, i, i + 1));
                i += 1;
                continue;
            }
            let mut j = i;
            while j < t.len() && t[j] != 0x20 && t[j] != LF {
                j += 1;
            }
            while j < t.len() && t[j] == 0x20 {
                j += 1;
            }
            words.push((r, i, j.max(i + 1)));
            i = j.max(i + 1);
        }
    }
    let mut px = x;
    let mut py = y;
    let mut line_has = false;
    for &(r, i, j) in &words {
        let run = &runs[r];
        let t = &run.text[i..j];
        if t == [LF] {
            px = x;
            py += line_h;
            continue;
        }
        let f = font(size, run.style);
        let trimmed = &t[..t.iter().rposition(|&c| c != 0x20).map_or(0, |p| p + 1)];
        let (ww, _) = extent(cx.dc, trimmed, f);
        if line_has && px + ww > x + wdt {
            px = x;
            py += line_h;
        }
        let (full, _) = extent(cx.dc, t, f);
        if cx.draw && py + cx.dy + line_h >= cx.clip_top && py + cx.dy <= cx.clip_bottom {
            unsafe {
                let ty = py + cx.dy + (line_h - base_h) / 2;
                if run.style & CODE != 0 {
                    let pad = scale(3);
                    // a word followed by a space in the same code span joins the next word's box
                    let right = if t.len() > trimmed.len() { px + full + pad / 2 } else { px + ww + pad };
                    round(cx.dc, &RECT { left: px - pad / 2, top: ty, right, bottom: ty + base_h }, c.code_bg, c.code_bg, scale(4));
                }
                let o = SelectObject(cx.dc, f as HGDIOBJ);
                SetBkMode(cx.dc, TRANSPARENT as i32);
                SetTextColor(cx.dc, if run.style & LINK != 0 { c.link } else { col });
                let (_, fh) = extent(cx.dc, &[0x48], f);
                TextOutW(cx.dc, px, ty + (base_h - fh), trimmed.as_ptr(), trimmed.len() as i32);
                SelectObject(cx.dc, o);
                if let Some(u) = &run.url {
                    links.push((RECT { left: px, top: ty, right: px + ww, bottom: ty + base_h }, u.clone()));
                }
            }
        }
        px += full;
        line_has = true;
    }
    py + line_h - y
}

/// Measure (and when cx.draw, paint) one block. Returns its height including spacing below.
fn block(cx: &mut Ctx, s: &[u16], b: &Blk, x: i32, y: i32, wdt: i32, links: &mut Vec<(RECT, String)>) -> i32 {
    let c = colors();
    let gap = body_px() * 3 / 4;
    match b.kind {
        Kind::Heading(n) => {
            let top = if y == 0 { 0 } else { body_px() * if n <= 2 { 6 } else { 4 } / 5 };
            let mut runs = Vec::new();
            inline(&content(s, b), 0, &mut runs);
            let h = flow(cx, &runs, n, x, y + top, wdt, c.heading, links);
            let mut total = top + h;
            if n <= 2 {
                if cx.draw {
                    let ly = y + total + cx.dy + scale(2);
                    fill(cx.dc, &RECT { left: x, right: x + wdt, top: ly, bottom: ly + 1 }, c.border);
                }
                total += scale(6);
            }
            total + gap / 2
        }
        Kind::Para => {
            let mut runs = Vec::new();
            inline(&content(s, b), 0, &mut runs);
            flow(cx, &runs, 0, x, y, wdt, c.text, links) + gap
        }
        Kind::Quote => {
            let bar = scale(4);
            let mut runs = Vec::new();
            inline(&content(s, b), 0, &mut runs);
            let h = flow(cx, &runs, 0, x + bar + scale(14), y + scale(2), wdt - bar - scale(14), c.dim, links) + scale(4);
            if cx.draw {
                fill(cx.dc, &RECT { left: x, right: x + bar, top: y + cx.dy, bottom: y + cx.dy + h }, c.border);
            }
            h + gap
        }
        Kind::Item { ordered, num, depth, task } => {
            let ind = depth as i32 * scale(22);
            let mark_w = scale(24);
            let mut runs = Vec::new();
            inline(&content(s, b), 0, &mut runs);
            let tx = x + ind + mark_w;
            let h = flow(cx, &runs, 0, tx, y, wdt - ind - mark_w, if task == 2 { c.dim } else { c.text }, links);
            if cx.draw {
                let marker: String = if task == 1 {
                    "☐".into()
                } else if task == 2 {
                    "☑".into()
                } else if ordered {
                    format!("{num}.")
                } else {
                    ["•", "◦", "▪"][depth as usize % 3].into()
                };
                let base_h = extent(cx.dc, &[0x48], font(0, 0)).1;
                let ty = y + cx.dy + (base_h * 3 / 2 - base_h) / 2;
                text_out(
                    cx.dc,
                    &marker,
                    &RECT { left: x + ind, top: ty, right: tx - scale(6), bottom: ty + base_h },
                    c.dim,
                    font(0, 0),
                    DT_RIGHT | DT_SINGLELINE,
                );
            }
            h + scale(4)
        }
        Kind::Rule => {
            if cx.draw {
                let ly = y + cx.dy + gap / 2;
                fill(cx.dc, &RECT { left: x, right: x + wdt, top: ly, bottom: ly + scale(2) }, c.border);
            }
            gap + scale(2)
        }
        Kind::Code => {
            let f = font(0, CODE);
            let (_, ch) = extent(cx.dc, &[0x48], f);
            let lh = ch * 13 / 10;
            let pad = scale(12);
            let all: Vec<(usize, usize)> = lines(s, b.a, b.b).collect();
            let h = all.len().max(1) as i32 * lh + pad * 2;
            if cx.draw && y + cx.dy + h >= cx.clip_top && y + cx.dy <= cx.clip_bottom {
                let box_ = RECT { left: x, top: y + cx.dy, right: x + wdt, bottom: y + cx.dy + h };
                round(cx.dc, &box_, c.code_bg, c.border, scale(8));
                unsafe {
                    let save = SaveDC(cx.dc);
                    IntersectClipRect(cx.dc, box_.left + 1, box_.top + 1, box_.right - pad / 2, box_.bottom - 1);
                    let o = SelectObject(cx.dc, f as HGDIOBJ);
                    SetBkMode(cx.dc, TRANSPARENT as i32);
                    SetTextColor(cx.dc, c.text);
                    for (n, &(a0, b0)) in all.iter().enumerate() {
                        let ly = box_.top + pad + n as i32 * lh;
                        if ly + lh < cx.clip_top || ly > cx.clip_bottom {
                            continue;
                        }
                        let mut t: Vec<u16> = Vec::with_capacity(b0 - a0);
                        for &ch in &s[a0..b0] {
                            if ch == 9 {
                                t.extend([0x20; 4]);
                            } else {
                                t.push(ch);
                            }
                        }
                        TextOutW(cx.dc, box_.left + pad, ly, t.as_ptr(), t.len() as i32);
                    }
                    SelectObject(cx.dc, o);
                    RestoreDC(cx.dc, save);
                }
            }
            h + gap
        }
        Kind::Table => table(cx, s, b, x, y, wdt, links) + gap,
    }
}

fn cells(l: &[u16]) -> Vec<&[u16]> {
    let mut t = trim(l);
    if t.first() == Some(&0x7C) {
        t = &t[1..];
    }
    if t.last() == Some(&0x7C) {
        t = &t[..t.len() - 1];
    }
    let mut out = Vec::new();
    let mut st = 0;
    let mut i = 0;
    while i < t.len() {
        if t[i] == 0x5C {
            i += 2;
            continue;
        }
        if t[i] == 0x7C {
            out.push(trim(&t[st..i]));
            st = i + 1;
        }
        i += 1;
    }
    out.push(trim(&t[st.min(t.len())..]));
    out
}

fn table(cx: &mut Ctx, s: &[u16], b: &Blk, x: i32, y: i32, wdt: i32, links: &mut Vec<(RECT, String)>) -> i32 {
    let c = colors();
    let rows: Vec<(usize, usize)> = lines(s, b.a, b.b).collect();
    if rows.len() < 2 {
        return 0;
    }
    let align: Vec<u8> = cells(&s[rows[1].0..rows[1].1])
        .iter()
        .map(|c| match (c.first() == Some(&0x3A), c.last() == Some(&0x3A)) {
            (true, true) => 1,
            (false, true) => 2,
            _ => 0,
        })
        .collect();
    let body: Vec<Vec<&[u16]>> = rows.iter().enumerate().filter(|(n, _)| *n != 1).map(|(_, &(a, e))| cells(&s[a..e])).collect();
    let ncol = align.len().max(body.iter().map(|r| r.len()).max().unwrap_or(0)).max(1);
    let pad = scale(10);
    // natural column widths
    let mut cw = vec![scale(30); ncol];
    for (r, row) in body.iter().enumerate() {
        for (k, cell) in row.iter().enumerate().take(ncol) {
            let mut runs = Vec::new();
            inline(cell, if r == 0 { BOLD } else { 0 }, &mut runs);
            let w: i32 = runs.iter().map(|run| extent(cx.dc, &run.text, font(0, run.style)).0).sum();
            cw[k] = cw[k].max(w + pad * 2);
        }
    }
    let total: i32 = cw.iter().sum();
    if total > wdt {
        for w in cw.iter_mut() {
            *w = (*w as i64 * wdt as i64 / total as i64) as i32;
        }
    }
    let rh = extent(cx.dc, &[0x48], font(0, 0)).1 * 3 / 2 + scale(8);
    let h = rh * body.len() as i32;
    if cx.draw && y + cx.dy + h >= cx.clip_top && y + cx.dy <= cx.clip_bottom {
        let tw: i32 = cw.iter().sum();
        for (r, row) in body.iter().enumerate() {
            let ry = y + cx.dy + r as i32 * rh;
            if r == 0 || r % 2 == 0 {
                fill(cx.dc, &RECT { left: x, top: ry, right: x + tw, bottom: ry + rh }, if r == 0 { c.code_bg } else { c.bg });
            }
            let mut cx0 = x;
            for k in 0..ncol {
                let cell: &[u16] = row.get(k).copied().unwrap_or(&[]);
                let mut runs = Vec::new();
                inline(cell, if r == 0 { BOLD } else { 0 }, &mut runs);
                let wsum: i32 = runs.iter().map(|run| extent(cx.dc, &run.text, font(0, run.style)).0).sum();
                let inner = cw[k] - pad * 2;
                let off = match align.get(k) {
                    Some(1) => (inner - wsum).max(0) / 2,
                    Some(2) => (inner - wsum).max(0),
                    _ => 0,
                };
                unsafe {
                    let save = SaveDC(cx.dc);
                    IntersectClipRect(cx.dc, cx0, ry, cx0 + cw[k], ry + rh);
                    let mut px = cx0 + pad + off;
                    for run in &runs {
                        let f = font(0, run.style);
                        let (rw, fh) = extent(cx.dc, &run.text, f);
                        let o = SelectObject(cx.dc, f as HGDIOBJ);
                        SetBkMode(cx.dc, TRANSPARENT as i32);
                        SetTextColor(cx.dc, if run.style & LINK != 0 { c.link } else { c.text });
                        TextOutW(cx.dc, px, ry + (rh - fh) / 2, run.text.as_ptr(), run.text.len() as i32);
                        SelectObject(cx.dc, o);
                        if let Some(u) = &run.url {
                            links.push((RECT { left: px, top: ry, right: px + rw, bottom: ry + rh }, u.clone()));
                        }
                        px += rw;
                    }
                    RestoreDC(cx.dc, save);
                }
                cx0 += cw[k];
            }
        }
        // grid
        let mut gx = x;
        for k in 0..=ncol {
            fill(cx.dc, &RECT { left: gx, top: y + cx.dy, right: gx + 1, bottom: y + cx.dy + h }, c.border);
            if k < ncol {
                gx += cw[k];
            }
        }
        for r in 0..=body.len() {
            let ry = y + cx.dy + r as i32 * rh;
            fill(cx.dc, &RECT { left: x, top: ry, right: x + tw + 1, bottom: ry + 1 }, c.border);
        }
    }
    h
}

fn margins() -> (i32, i32) {
    (scale(28), scale(20))
}

/// Measure every block of the current tab (cheap: a few bytes per block are kept).
pub fn relayout() {
    let m = md();
    if !m.visible || m.hwnd.is_null() {
        return;
    }
    let a = app();
    unsafe {
        KillTimer(m.hwnd, TIMER_RELAYOUT);
        let mut rc: RECT = zeroed();
        GetClientRect(m.hwnd, &mut rc);
        m.width = rc.right;
        let (mx, my) = margins();
        let wdt = (rc.right - mx * 2).max(scale(80));
        let dc = GetDC(m.hwnd);
        let mut cx = Ctx { dc, draw: false, dy: 0, clip_top: 0, clip_bottom: 0 };
        let mut sink = Vec::new();
        if a.docs.is_empty() || syntax::lang_of(a.cur) != syntax::Lang::Markdown {
            m.blocks = Vec::new();
            m.total = 0;
        } else {
            let t = Text::get(a.edit);
            let s = t.s();
            let mut blocks = parse(s);
            let mut y = my;
            for b in blocks.iter_mut() {
                b.y = y;
                b.h = block(&mut cx, s, b, mx, y, wdt, &mut sink);
                y += b.h;
            }
            m.total = y + my;
            blocks.shrink_to_fit();
            m.blocks = blocks;
        }
        ReleaseDC(m.hwnd, dc);
        update_scrollbar();
        let max = (m.total - rc.bottom).max(0);
        m.scroll = m.scroll.min(max);
        InvalidateRect(m.hwnd, null(), 0);
    }
}

fn paint(hw: HWND) {
    let m = md();
    let a = app();
    unsafe {
        let mut ps: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(hw, &mut ps);
        let mut rc: RECT = zeroed();
        GetClientRect(hw, &mut rc);
        let c = colors();
        buffered(dc, &rc, |mdc| {
            fill(mdc, &rc, c.bg);
            fill(mdc, &RECT { left: 0, right: 1, ..rc }, pal().border);
            let (mx, _) = margins();
            let wdt = (rc.right - mx * 2).max(scale(80));
            m.links.clear();
            if a.docs.is_empty() || syntax::lang_of(a.cur) != syntax::Lang::Markdown {
                let msg = "The preview shows Markdown files (.md).\nChoose Format › Syntax › Markdown to preview this tab.";
                text_out(
                    mdc,
                    msg,
                    &RECT { left: mx, top: scale(40), right: rc.right - mx, bottom: rc.bottom },
                    c.dim,
                    a.ui_font,
                    DT_CENTER | DT_WORDBREAK,
                );
                return;
            }
            let t = Text::get(a.edit);
            let s = t.s();
            let mut cx = Ctx { dc: mdc, draw: true, dy: -m.scroll, clip_top: 0, clip_bottom: rc.bottom };
            let mut links = Vec::new();
            for b in &m.blocks {
                if b.y + b.h - m.scroll < 0 {
                    continue;
                }
                if b.y - m.scroll > rc.bottom {
                    break;
                }
                if b.b > s.len() {
                    break; // stale layout; a relayout is pending
                }
                block(&mut cx, s, b, mx, b.y, wdt, &mut links);
            }
            m.links = links;
        });
        EndPaint(hw, &ps);
    }
}

unsafe extern "system" fn proc_(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let m = md();
    unsafe {
        match msg {
            WM_PAINT => {
                paint(hw);
                0
            }
            WM_ERASEBKGND => 1,
            WM_TIMER if wp == TIMER_RELAYOUT => {
                relayout();
                0
            }
            WM_MOUSEWHEEL => {
                let d = (wp >> 16) as u16 as i16 as i32;
                set_scroll(m.scroll - d * body_px() * 4 / 120 * 3 / 2);
                0
            }
            WM_VSCROLL => {
                let mut rc: RECT = zeroed();
                GetClientRect(hw, &mut rc);
                let line = body_px() * 2;
                let y = match (wp & 0xFFFF) as i32 {
                    x if x == SB_LINEUP => m.scroll - line,
                    x if x == SB_LINEDOWN => m.scroll + line,
                    x if x == SB_PAGEUP => m.scroll - rc.bottom,
                    x if x == SB_PAGEDOWN => m.scroll + rc.bottom,
                    x if x == SB_TOP => 0,
                    x if x == SB_BOTTOM => m.total,
                    x if x == SB_THUMBTRACK || x == SB_THUMBPOSITION => {
                        let mut si: SCROLLINFO = zeroed();
                        si.cbSize = size_of::<SCROLLINFO>() as u32;
                        si.fMask = SIF_TRACKPOS;
                        GetScrollInfo(hw, SB_VERT, &mut si);
                        si.nTrackPos
                    }
                    _ => m.scroll,
                };
                set_scroll(y);
                0
            }
            WM_SIZE => {
                update_scrollbar();
                0
            }
            WM_MOUSEMOVE => {
                let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
                m.hover_link = m.links.iter().any(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
                0
            }
            WM_SETCURSOR if (lp & 0xFFFF) as u32 == HTCLIENT => {
                SetCursor(LoadCursorW(null_mut(), if m.hover_link { IDC_HAND } else { IDC_ARROW }));
                1
            }
            WM_LBUTTONUP => {
                let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
                if let Some((_, u)) = m.links.iter().find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom) {
                    open_url(a_hwnd(), u);
                }
                0
            }
            _ => DefWindowProcW(hw, msg, wp, lp),
        }
    }
}

fn a_hwnd() -> HWND {
    app().hwnd
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn blocks() {
        let s = u(
            "# Title\r\n\r\nPara one\r\ncontinues\r\n\r\n- a\r\n- [x] b\r\n  more\r\n1. c\r\n\r\n> quote\r\n\r\n```\r\ncode\r\n```\r\n\r\n| a | b |\r\n|---|:-:|\r\n| 1 | 2 |\r\n\r\n---\r\nSub\r\n===\r\n",
        );
        let v = parse(&s);
        let kinds: Vec<Kind> = v.iter().map(|b| b.kind).collect();
        assert!(kinds[0] == Kind::Heading(1));
        assert!(kinds[1] == Kind::Para);
        assert!(matches!(kinds[2], Kind::Item { ordered: false, task: 0, .. }));
        assert!(matches!(kinds[3], Kind::Item { task: 2, .. }));
        assert!(matches!(kinds[4], Kind::Item { ordered: true, num: 1, .. }));
        assert!(kinds[5] == Kind::Quote);
        assert!(kinds[6] == Kind::Code);
        assert!(kinds[7] == Kind::Table);
        assert!(kinds[8] == Kind::Rule);
        assert!(kinds[9] == Kind::Heading(1));
        assert_eq!(String::from_utf16_lossy(&content(&s, &v[1])), "Para one continues");
        assert_eq!(String::from_utf16_lossy(&content(&s, &v[3])), "b more");
        assert_eq!(String::from_utf16_lossy(&s[v[6].a..v[6].b]), "code");
    }

    #[test]
    fn inline_styles() {
        let mut runs = Vec::new();
        inline(&u("a **b _c_** `d` ~~e~~ [f](http://x) <https://y> https://z."), 0, &mut runs);
        let got: Vec<(String, u32)> = runs.iter().map(|r| (String::from_utf16_lossy(&r.text), r.style)).collect();
        assert!(got.contains(&("b ".into(), BOLD)));
        assert!(got.contains(&("c".into(), BOLD | ITALIC)));
        assert!(got.contains(&("d".into(), CODE)));
        assert!(got.contains(&("e".into(), STRIKE)));
        assert!(got.contains(&("f".into(), LINK)));
        assert!(got.contains(&("https://y".into(), LINK)));
        assert!(got.contains(&("https://z".into(), LINK)));
        assert_eq!(runs.iter().find(|r| r.text == u("f")).unwrap().url.as_deref(), Some("http://x"));
    }
}
