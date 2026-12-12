//! In-app HTML preview: a pane beside the editor that shows the page, drawn by the app's own engine
//! (webdom.rs parses, webcss.rs styles, weblayout.rs lays out and paints). No browser is involved and
//! scripts don't run; View > Open preview in browser is there for that.
//!
//! Memory rule: the pane reads the page straight from the tab's text. It keeps a tree of small nodes,
//! the distinct styles and one box per block, all freed when it closes. Only once the tab is edited
//! does it copy the text it was drawn from, until the next refresh (save or Ctrl+R). Pictures are
//! decoded in a helper process (webimg.rs) at the size they are shown, and only those in view.

use super::*;
use crate::webcss::{Cascade, Env, Sheet};
use crate::webdom::{NONE, Tag, attr, attr_str};
use crate::weblayout::{Hit, Page, Res};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use windows_sys::Win32::UI::Controls::SetScrollInfo;

const TIMER_RENDER: usize = 1;
const TIMER_LAYOUT: usize = 2;
const WM_PUMP: u32 = WM_APP + 0x61;
/// Tests ask the main window what the pane holds.
pub const WM_PROBE: u32 = WM_APP + 0x62;
pub const IMG_HELLO: usize = 0x494D_4700;
pub const IMG_REQ: usize = 0x494D_4701;
pub const IMG_DONE: usize = 0x494D_4702;
pub const IMG_BYE: usize = 0x494D_4703;
/// The most the decoded pictures may hold; beyond it, those out of view are dropped.
const PIC_CAP: usize = 24 << 20;
/// Pages longer than this many characters aren't drawn.
const MAX_PAGE: usize = 6_000_000;

pub struct Web {
    pub visible: bool,
    hwnd: HWND,
    /// The tab shown, and its revision when it was drawn.
    sid: u64,
    rev: u32,
    /// How long the text the page was drawn from is: the page is only ever read against that text.
    len: usize,
    page: Page,
    /// The text the page was drawn from, kept once the tab has been edited since.
    snap: Option<Vec<u16>>,
    hits: Vec<Hit>,
    sx: i32,
    sy: i32,
    last_first: usize,
    /// The address under the pointer, if it is on a link.
    hover: String,
    pics: Pics,
}

impl Web {
    pub fn new() -> Web {
        Web {
            visible: false,
            hwnd: null_mut(),
            sid: 0,
            rev: 0,
            len: 0,
            page: Page::new(),
            snap: None,
            hits: Vec::new(),
            sx: 0,
            sy: 0,
            last_first: usize::MAX,
            hover: String::new(),
            pics: Pics::new(),
        }
    }
}

fn web() -> &'static mut Web {
    &mut app().web
}

// ---- pictures -------------------------------------------------------------------------------------

struct Pic {
    id: u32,
    /// The file, or `data:` and a hash for a picture written into the page.
    key: Vec<u16>,
    /// The bytes of a picture written into the page, until the helper has them.
    data: Vec<u8>,
    stamp: u64,
    /// 0 new, 1 size asked for, 2 size known, 3 pixels asked for, 4 ready, 5 can't be shown.
    state: u8,
    nat: (i32, i32),
    bmp: HBITMAP,
    size: (i32, i32),
    want: (i32, i32),
    used: u32,
    seen: bool,
}

pub struct Pics {
    v: Vec<Pic>,
    /// (image element, its picture), by element.
    by_node: Vec<(u32, u32)>,
    helper: HWND,
    pid: u32,
    next_id: u32,
    tick: u32,
}

impl Pics {
    fn new() -> Pics {
        Pics { v: Vec::new(), by_node: Vec::new(), helper: null_mut(), pid: 0, next_id: 1, tick: 0 }
    }

    fn of(&mut self, n: u32) -> Option<&mut Pic> {
        let k = self.by_node.binary_search_by_key(&n, |e| e.0).ok()?;
        self.v.get_mut(self.by_node[k].1 as usize)
    }

    fn bytes(&self) -> usize {
        self.v.iter().filter(|p| !p.bmp.is_null()).map(|p| (p.size.0 * p.size.1 * 4) as usize).sum()
    }

    fn free(&mut self) {
        for p in self.v.drain(..) {
            if !p.bmp.is_null() {
                unsafe { DeleteObject(p.bmp as HGDIOBJ) };
            }
        }
        self.v = Vec::new();
        self.by_node = Vec::new();
        if !self.helper.is_null() {
            unsafe { PostMessageW(self.helper, WM_APP, IMG_BYE, 0) };
        }
        self.helper = null_mut();
        self.pid = 0;
    }

    /// Ask the helper for what is wanted and not yet asked for.
    fn pump(&mut self) {
        if !self.v.iter().any(|p| p.state == 0 || (p.state == 2 && p.want.0 > 0)) {
            return;
        }
        let owner = app().hwnd;
        if self.helper.is_null() || unsafe { IsWindow(self.helper) } == 0 {
            // (re)start it; it says hello when it is ready, and what was asked of the last one is asked again
            for p in &mut self.v {
                p.state = match p.state {
                    1 => 0,
                    3 => 2,
                    s => s,
                };
            }
            if self.pid == 0 || !self.helper.is_null() {
                self.helper = null_mut();
                self.pid = helper::img(owner).unwrap_or(0);
            }
            return;
        }
        for p in &mut self.v {
            let (max, next) = match p.state {
                0 => ((0, 0), 1),
                2 if p.want.0 > 0 => (p.want, 3),
                _ => continue,
            };
            let mut msg: Vec<u8> = Vec::with_capacity(16 + p.key.len() * 2 + p.data.len());
            let inline = !p.data.is_empty();
            for v in [p.id, max.0 as u32, max.1 as u32, inline as u32] {
                msg.extend_from_slice(&v.to_le_bytes());
            }
            if inline {
                msg.extend_from_slice(&p.data);
            } else {
                msg.extend(p.key.iter().flat_map(|c| c.to_le_bytes()));
            }
            let cds = COPYDATASTRUCT { dwData: IMG_REQ, cbData: msg.len() as u32, lpData: msg.as_ptr() as *mut _ };
            let mut res = 0usize;
            let sent = unsafe {
                SendMessageTimeoutW(self.helper, WM_COPYDATA, owner as usize, &cds as *const _ as isize, SMTO_ABORTIFHUNG, 2000, &mut res)
            };
            if sent == 0 {
                break;
            }
            p.state = next;
        }
    }

    /// Past the cap: the pictures not on screen give their pixels back.
    fn trim(&mut self) {
        if self.bytes() <= PIC_CAP {
            return;
        }
        let tick = self.tick;
        for p in self.v.iter_mut().filter(|p| p.used != tick && !p.bmp.is_null()) {
            unsafe { DeleteObject(p.bmp as HGDIOBJ) };
            p.bmp = null_mut();
            p.size = (0, 0);
            p.want = (0, 0);
            if p.state == 4 {
                p.state = 2;
            }
        }
    }
}

impl Res for Pics {
    fn size(&mut self, n: u32) -> Option<(i32, i32)> {
        let p = self.of(n)?;
        (p.nat.0 > 0 && p.state != 5).then_some(p.nat)
    }

    fn draw(&mut self, dc: HDC, n: u32, rc: &RECT) -> bool {
        let tick = self.tick;
        let Some(p) = self.of(n) else { return false };
        if p.state == 5 || p.nat.0 <= 0 {
            return false;
        }
        p.used = tick;
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        // as many pixels as are shown, never more than the picture has
        let need = (w.min(p.nat.0).max(1), h.min(p.nat.1).max(1));
        let sharp = !p.bmp.is_null() && p.size.0 * 5 >= need.0 * 4 && p.size.0 <= need.0 * 2;
        if !sharp && p.state != 3 {
            p.want = need;
            if p.state == 4 {
                p.state = 2;
            }
            unsafe { PostMessageW(web().hwnd, WM_PUMP, 0, 0) };
        }
        if p.bmp.is_null() {
            // on its way: a quiet placeholder
            fill(dc, rc, 0xEEEEEE);
            return true;
        }
        unsafe {
            let mdc = CreateCompatibleDC(dc);
            let old = SelectObject(mdc, p.bmp as HGDIOBJ);
            SetStretchBltMode(dc, HALFTONE);
            let bf = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 1 };
            GdiAlphaBlend(dc, rc.left, rc.top, w, h, mdc, 0, 0, p.size.0, p.size.1, bf);
            SelectObject(mdc, old);
            DeleteDC(mdc);
        }
        true
    }
}

/// A message from the picture helper. True if it was one.
pub fn on_copydata(from: HWND, cds: &COPYDATASTRUCT) -> bool {
    if !matches!(cds.dwData, IMG_HELLO | IMG_DONE) {
        return false;
    }
    let w = web();
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(from, &mut pid) };
    if !w.visible || pid == 0 || pid != w.pics.pid {
        // a helper that is ready after the pane closed (or was replaced) isn't wanted: it may go
        if cds.dwData == IMG_HELLO {
            unsafe { PostMessageW(from, WM_APP, IMG_BYE, 0) };
        }
        return true;
    }
    let _heap = crate::arena::enter();
    if cds.dwData == IMG_HELLO {
        w.pics.helper = from;
        w.pics.pump();
        return true;
    }
    let data: &[u8] =
        if cds.lpData.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) } };
    if data.len() < 20 {
        return true;
    }
    let num = |k: usize| u32::from_le_bytes([data[k * 4], data[k * 4 + 1], data[k * 4 + 2], data[k * 4 + 3]]);
    let (id, nat, size) = (num(0), (num(1) as i32, num(2) as i32), (num(3) as i32, num(4) as i32));
    let Some(p) = w.pics.v.iter_mut().find(|p| p.id == id) else { return true };
    p.data = Vec::new();
    if nat.0 <= 0 || nat.1 <= 0 || nat.0 > 65_535 || nat.1 > 65_535 {
        p.state = 5;
        unsafe { SetTimer(w.hwnd, TIMER_LAYOUT, 30, None) };
        return true;
    }
    let known = p.nat == nat;
    p.nat = nat;
    let px = &data[20..];
    if size.0 > 0 && size.1 > 0 && px.len() >= (size.0 as usize) * (size.1 as usize) * 4 {
        unsafe {
            let mut bi: BITMAPINFO = zeroed();
            bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = size.0;
            bi.bmiHeader.biHeight = -size.1;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            let mut bits = null_mut();
            let bmp = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if !bmp.is_null() && !bits.is_null() {
                core::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, (size.0 * size.1 * 4) as usize);
                if !p.bmp.is_null() {
                    DeleteObject(p.bmp as HGDIOBJ);
                }
                p.bmp = bmp;
                p.size = size;
            }
            InvalidateRect(w.hwnd, null(), 0);
        }
        p.state = 4;
        p.want = (0, 0);
    } else {
        p.state = 2;
    }
    if !known {
        // its size is news: the page is laid out again shortly (several pictures, one layout)
        unsafe { SetTimer(w.hwnd, TIMER_LAYOUT, 30, None) };
    }
    w.pics.pump();
    true
}

// ---- files ----------------------------------------------------------------------------------------

fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The local file `href` names, seen from folder `base`. None for anything on the network.
fn resolve(base: Option<&Path>, href: &str) -> Option<PathBuf> {
    let href = href.trim();
    let href = href.split(['#', '?']).next().unwrap_or("");
    if href.is_empty() {
        return None;
    }
    let low = href.to_ascii_lowercase();
    if let Some(rest) = low.strip_prefix("file:///").map(|r| &href[href.len() - r.len()..]) {
        return Some(normalize(Path::new(&percent_decode(rest).replace('/', "\\"))));
    }
    if low.starts_with("//")
        || low.split(['/', '\\']).next().is_some_and(|s| s.len() > 1 && s.ends_with(':'))
            && !low.as_bytes().get(1).is_some_and(|&c| c == b':')
    {
        return None; // a scheme: http:, data:, mailto:, javascript:...
    }
    let rel = percent_decode(href).replace('/', "\\");
    let p = Path::new(&rel);
    if p.is_absolute() {
        return Some(normalize(p));
    }
    Some(normalize(&base?.join(rel.trim_start_matches('\\'))))
}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().collect()
}

/// The text of a file the page uses: from its tab if it is open in one, else from disk.
fn load_text(p: &Path) -> Option<String> {
    let a = app();
    let wp = wide(p);
    if let Some(i) = a.docs.iter().position(|d| eq_path(&d.path, &wp))
        && let Some(t) = doc_text(i)
    {
        return Some(String::from_utf16_lossy(t.s()));
    }
    let meta = std::fs::metadata(p).ok()?;
    if !meta.is_file() || meta.len() > 16 << 20 {
        return None;
    }
    let bytes = std::fs::read(p).ok()?;
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    Some(String::from_utf8_lossy(bytes).into_owned())
}

fn base64(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

// ---- building the page ----------------------------------------------------------------------------

/// Add a style sheet, the sheets it imports first.
fn add_css(sheet: &mut Sheet, css: &str, base: Option<&Path>, env: &Env, load: &mut dyn FnMut(&Path) -> Option<String>, depth: u32) {
    // imports are followed five sheets deep, no further
    let mut rest = if depth < 5 { css.trim_start() } else { "" };
    loop {
        if let Some(r) = rest.strip_prefix("/*") {
            rest = r.find("*/").map_or("", |k| r[k + 2..].trim_start());
            continue;
        }
        let Some(r) = rest.strip_prefix("@import") else { break };
        let end = r.find(';').unwrap_or(r.len());
        let url = r[..end].trim().trim_start_matches("url(").trim_start_matches(['"', '\'', ' ']);
        let url = url.split(['"', '\'', ')', ' ']).next().unwrap_or("");
        if let Some(p) = resolve(base, url)
            && let Some(text) = load(&p)
        {
            add_css(sheet, &text, p.parent(), env, load, depth + 1);
        }
        rest = r[end..].trim_start_matches(';').trim_start();
    }
    sheet.add(css, env);
    sheet.imports.clear();
}

/// Parse `src`, style it and lay it out into `page`, for a view of `vw` by `vh` device pixels.
#[allow(clippy::too_many_arguments)]
pub fn compose(
    page: &mut Page,
    src: &[u16],
    dc: HDC,
    vw: i32,
    vh: i32,
    k: f32,
    dark: bool,
    base: Option<&Path>,
    load: &mut dyn FnMut(&Path) -> Option<String>,
    res: &mut dyn Res,
    parsed: bool,
) {
    page.drop_fonts();
    page.k = k;
    if !parsed {
        page.nodes = webdom::parse(src);
    }
    page.grids = Vec::new();
    let mono = if mdview::font_exists("Cascadia Mono") { "Cascadia Mono" } else { "Consolas" };
    page.families = ["Times New Roman", "Arial", mono, "Segoe UI", "Comic Sans MS", "Impact"].map(String::from).to_vec();
    let env = Env { vw: vw as f32 / k, vh: vh as f32 / k, dark };
    let mut sheet = Sheet::default();
    for i in 0..page.nodes.len() {
        let n = page.nodes[i];
        let screen = |n: &webdom::Node| attr_str(src, n, "media").is_none_or(|m| webcss::media(&m, &env));
        if n.tag == Tag::Style && n.first != NONE && screen(&n) {
            let t = page.nodes[n.first as usize];
            add_css(&mut sheet, &String::from_utf16_lossy(&src[t.a as usize..t.b as usize]), base, &env, load, 0);
        } else if n.tag == Tag::Link
            && attr_str(src, &n, "rel").is_some_and(|r| r.to_ascii_lowercase().split_whitespace().any(|w| w == "stylesheet"))
            && screen(&n)
            && let Some(p) = attr_str(src, &n, "href").and_then(|h| resolve(base, &h))
            && let Some(text) = load(&p)
        {
            add_css(&mut sheet, &text, p.parent(), &env, load, 0);
        }
    }
    {
        let has = |name: &str| mdview::font_exists(name);
        let mut c = Cascade::new(src, &mut page.nodes, &sheet, env, k, &mut page.families, &mut page.grids, &has);
        c.run();
        page.styles = core::mem::take(&mut c.styles);
    }
    drop(sheet);
    page.styles.shrink_to_fit();
    page.layout(src, dc, vw, vh, res);
}

/// The folder the page's own files are found from.
fn base_of(i: usize) -> Option<PathBuf> {
    let p = &app().docs[i].path;
    if p.is_empty() {
        return None;
    }
    PathBuf::from(std::ffi::OsString::from_wide(p)).parent().map(Path::to_path_buf)
}

/// Run `f` on the text the page was drawn from.
fn with_src<R>(f: impl FnOnce(&[u16], &mut Web) -> R) -> Option<R> {
    let a = app();
    let w = web();
    let i = a.docs.iter().position(|d| d.sid == w.sid)?;
    let snap = w.snap.take();
    let r = match &snap {
        Some(s) => Some(f(s, w)),
        // the tab's own text, as long as it is still the text the page was drawn from
        None if a.docs[i].rev == w.rev => {
            let t = doc_text(i);
            let src: &[u16] = t.as_ref().map_or(&[], |t| if t.len > MAX_PAGE { &[] } else { t.s() });
            (src.len() == w.len).then(|| f(src, w))
        }
        None => None,
    };
    w.snap = snap;
    r
}

/// Find the pictures the page uses and what is already known about them.
fn find_pics(src: &[u16], nodes: &[webdom::Node], pics: &mut Pics, base: Option<&Path>) {
    pics.by_node.clear();
    for p in &mut pics.v {
        p.seen = false;
    }
    for (i, n) in nodes.iter().enumerate() {
        if n.tag != Tag::Img {
            continue;
        }
        let Some(href) = attr_str(src, n, "src") else { continue };
        let (key, data, stamp) = if let Some(rest) = href.strip_prefix("data:") {
            let Some((head, body)) = rest.split_once(',') else { continue };
            if !head.contains("base64") || head.contains("svg") {
                continue;
            }
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for b in body.bytes() {
                h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
            }
            (format!("data:{h:016x}:{}", body.len()).encode_utf16().collect::<Vec<u16>>(), base64(body), 0)
        } else {
            let Some(p) = resolve(base, &href) else { continue };
            let Ok(meta) = std::fs::metadata(&p) else { continue };
            let stamp = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(1, |d| d.as_nanos() as u64)
                ^ meta.len();
            (wide(&p), Vec::new(), stamp)
        };
        let k = match pics.v.iter().position(|p| p.key == key) {
            Some(k) => {
                let p = &mut pics.v[k];
                if p.stamp != stamp {
                    // the file changed: look again
                    if !p.bmp.is_null() {
                        unsafe { DeleteObject(p.bmp as HGDIOBJ) };
                    }
                    (p.bmp, p.state, p.size, p.want, p.stamp) = (null_mut(), 0, (0, 0), (0, 0), stamp);
                }
                k
            }
            None => {
                pics.next_id += 1;
                pics.v.push(Pic {
                    id: pics.next_id,
                    key,
                    data,
                    stamp,
                    state: 0,
                    nat: (0, 0),
                    bmp: null_mut(),
                    size: (0, 0),
                    want: (0, 0),
                    used: 0,
                    seen: true,
                });
                pics.v.len() - 1
            }
        };
        pics.v[k].seen = true;
        pics.by_node.push((i as u32, k as u32));
    }
    // forget the pictures the page no longer shows
    if pics.v.iter().any(|p| !p.seen) {
        let mut map = vec![u32::MAX; pics.v.len()];
        let mut kept = 0;
        for (k, p) in pics.v.iter().enumerate() {
            if p.seen {
                map[k] = kept;
                kept += 1;
            } else if !p.bmp.is_null() {
                unsafe { DeleteObject(p.bmp as HGDIOBJ) };
            }
        }
        pics.v.retain(|p| p.seen);
        for e in &mut pics.by_node {
            e.1 = map[e.1 as usize];
        }
    }
    pics.v.shrink_to_fit();
    pics.by_node.shrink_to_fit();
}

fn client() -> RECT {
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(web().hwnd, &mut rc) };
    rc
}

/// Draw the page afresh from the tab's text as it is now.
pub fn render() {
    let w = web();
    if !w.visible || w.hwnd.is_null() {
        return;
    }
    let a = app();
    unsafe { KillTimer(w.hwnd, TIMER_RENDER) };
    let Some(i) = a.docs.iter().position(|d| d.sid == w.sid) else {
        close();
        return;
    };
    let _heap = crate::arena::enter();
    w.snap = None;
    w.rev = a.docs[i].rev;
    w.hits.clear();
    let rc = client();
    let k = a.dpi as f32 / 96.0;
    let base = base_of(i);
    let text = doc_text(i);
    // a page too large to be worth drawing here is left blank (the browser preview still shows it)
    let src: &[u16] = text.as_ref().map_or(&[], |t| if t.len > MAX_PAGE { &[] } else { t.s() });
    w.len = src.len();
    let mut page = core::mem::replace(&mut w.page, Page::new());
    unsafe {
        let dc = GetDC(w.hwnd);
        page.nodes = webdom::parse(src);
        find_pics(src, &page.nodes, &mut w.pics, base.as_deref());
        compose(
            &mut page,
            src,
            dc,
            (rc.right - 1).max(1),
            rc.bottom.max(1),
            k,
            a.dark,
            base.as_deref(),
            &mut |p| load_text(p),
            &mut w.pics,
            true,
        );
        ReleaseDC(w.hwnd, dc);
    }
    drop(text);
    w.page = page;
    w.pics.pump();
    set_scroll(w.sx, w.sy, true);
    heap_trim();
}

/// Lay the page out again as it is (the pictures' sizes arrived).
fn relayout() {
    let _heap = crate::arena::enter();
    let rc = client();
    with_src(|src, w| unsafe {
        let dc = GetDC(w.hwnd);
        let mut page = core::mem::replace(&mut w.page, Page::new());
        page.layout(src, dc, (rc.right - 1).max(1), rc.bottom.max(1), &mut w.pics);
        w.page = page;
        ReleaseDC(w.hwnd, dc);
    });
    let w = web();
    set_scroll(w.sx, w.sy, true);
}

/// Is what the pane holds still the tab's text? If not (it changed in a way nobody described), the
/// page is drawn afresh.
fn fresh() -> bool {
    let w = web();
    let a = app();
    match a.docs.iter().position(|d| d.sid == w.sid) {
        None => {
            close();
            false
        }
        Some(i) if w.snap.is_none() && a.docs[i].rev != w.rev => {
            render();
            false
        }
        Some(_) => true,
    }
}

// ---- the editor's side ----------------------------------------------------------------------------

/// The current tab is about to change in one piece: keep the text the page was drawn from.
pub fn will_edit() {
    if synced() {
        let t = Text::get(app().edit);
        let w = web();
        if t.len == w.len {
            let _heap = crate::arena::enter();
            w.snap = Some(t.s().to_vec());
        }
    }
}

/// Is the page drawn from the current tab's text exactly as it is now? (Asked before an edit.)
pub fn synced() -> bool {
    let w = web();
    w.visible && w.snap.is_none() && !app().docs.is_empty() && cur_doc().sid == w.sid && cur_doc().rev == w.rev
}

/// The current tab changed at `pos`: `removed` went, `inserted` characters came. Keeps the text the
/// page was drawn from (by undoing that one change on a copy), so the preview stays as it is until
/// it is refreshed.
///
/// `was_synced` is what [`synced`] said before the change. Without it, or if the text rebuilt isn't
/// as long as the one the page was drawn from, nothing is kept and the page is drawn anew instead.
pub fn edited(was_synced: bool, pos: usize, removed: &[u16], inserted: usize) {
    let w = web();
    if !was_synced || !w.visible || w.snap.is_some() || app().docs.is_empty() || cur_doc().sid != w.sid {
        return;
    }
    let t = Text::get(app().edit);
    let t = t.s();
    if pos + inserted > t.len() || t.len() - inserted + removed.len() != w.len {
        return;
    }
    let _heap = crate::arena::enter();
    let mut old = Vec::with_capacity(w.len);
    old.extend_from_slice(&t[..pos]);
    old.extend_from_slice(removed);
    old.extend_from_slice(&t[pos + inserted..]);
    w.snap = Some(old);
}

/// Tab `sid` is closing or was loaded anew.
pub fn forget(sid: u64, gone: bool) {
    if gone && livepreview::running() && app().live.sid == sid {
        livepreview::stop();
    }
    let w = web();
    if !w.visible || w.sid != sid {
        return;
    }
    if gone {
        close();
    } else {
        w.snap = None;
        w.rev = w.rev.wrapping_sub(1);
        unsafe { InvalidateRect(w.hwnd, null(), 0) };
    }
}

/// Save or Ctrl+R: show the page as its text is now.
pub fn refresh() {
    render();
}

pub fn toggle() {
    if web().visible {
        close();
    } else {
        open();
    }
}

fn open() {
    let a = app();
    if a.docs.is_empty() || syntax::lang_of(a.cur) != syntax::Lang::Html {
        return;
    }
    if a.md.visible {
        mdview::toggle();
    }
    unsafe {
        let cls = w("NpWeb");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(proc_),
            hInstance: a.inst,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc); // fails harmlessly once registered
        let hwnd =
            CreateWindowExW(0, cls.as_ptr(), null(), WS_CHILD | WS_VSCROLL | WS_HSCROLL, 0, 0, 0, 0, a.hwnd, null_mut(), a.inst, null());
        if hwnd.is_null() {
            return;
        }
        let w = web();
        w.visible = true;
        w.hwnd = hwnd;
        w.sid = cur_doc().sid;
        (w.sx, w.sy, w.last_first) = (0, 0, usize::MAX);
        allow_dark(hwnd, a.dark);
        set_theme(hwnd, if a.dark { Some("DarkMode_Explorer") } else { None });
    }
    layout();
    render();
}

/// Closing the pane gives back everything it held.
pub fn close() {
    let w = web();
    if !w.visible {
        return;
    }
    w.visible = false;
    let hwnd = core::mem::replace(&mut w.hwnd, null_mut());
    unsafe { DestroyWindow(hwnd) };
    w.page.clear();
    w.pics.free();
    w.hits = Vec::new();
    w.snap = None;
    w.hover = String::new();
    layout();
    // everything the page was made of lived in a heap of its own, which goes back whole
    crate::arena::release();
    trim_ws();
}

/// Lay the pane out (called from `layout`).
pub fn place(x: i32, y: i32, wdt: i32, h: i32) {
    let w = web();
    if !w.visible || w.hwnd.is_null() {
        return;
    }
    unsafe {
        let before = client().right;
        MoveWindow(w.hwnd, x, y, wdt.max(0), h.max(0), 1);
        ShowWindow(w.hwnd, if wdt > 0 { SW_SHOWNA } else { SW_HIDE });
        if client().right != before && !w.page.nodes.is_empty() {
            // a new width is a new layout (and may be new styles): once the resizing settles
            SetTimer(w.hwnd, TIMER_RENDER, 60, None);
        }
    }
}

/// A preview belongs to the tab that requested it. A passive split load
/// temporarily swaps the editors without changing the focused document.
pub fn on_switch() {
    let a = app();
    if a.split.busy || split::passive() || (!a.web.visible && !livepreview::running()) {
        return;
    }
    let owner = a.docs.get(a.cur).map(|d| d.sid);
    let html = owner.is_some() && syntax::lang_of(a.cur) == syntax::Lang::Html;
    if a.web.visible && (!html || owner != Some(a.web.sid)) {
        close();
    }
    if livepreview::running() && (!html || owner != Some(a.live.sid)) {
        livepreview::stop();
    }
}

pub fn on_theme() {
    let w = web();
    if w.visible {
        let a = app();
        allow_dark(w.hwnd, a.dark);
        set_theme(w.hwnd, if a.dark { Some("DarkMode_Explorer") } else { None });
        render(); // pages may style themselves for light and for dark
    }
}

pub fn on_dpi() {
    if web().visible {
        render();
    }
}

/// Keep the preview roughly level with the editor.
pub fn sync() {
    let w = web();
    if !w.visible || w.hwnd.is_null() || w.page.boxes.is_empty() || w.snap.is_some() || crate::split::passive() {
        return;
    }
    let a = app();
    if a.docs.is_empty() || cur_doc().sid != w.sid || cur_doc().rev != w.rev {
        return;
    }
    let first = sm(a.edit, EM_GETFIRSTVISIBLELINE, 0, 0) as usize;
    if first == w.last_first {
        return;
    }
    let was = core::mem::replace(&mut w.last_first, first);
    if was == usize::MAX {
        return;
    }
    let c = sm(a.edit, EM_LINEINDEX, first, 0).max(0) as u32;
    let y = if first == 0 {
        0
    } else {
        // the first box that comes from at or after the first line in view
        let at = |b: &weblayout::Bx| w.page.nodes[if b.kind == 1 { b.a } else { b.node } as usize].a;
        w.page.boxes.iter().find(|b| b.h > 0 && at(b) >= c).map_or(w.sy, |b| b.y - scale(8))
    };
    set_scroll(w.sx, y, false);
}

// ---- the pane -------------------------------------------------------------------------------------

fn set_scroll(x: i32, y: i32, force: bool) {
    let w = web();
    if w.hwnd.is_null() {
        return;
    }
    let rc = client();
    let x = x.clamp(0, (w.page.width + 1 - rc.right).max(0));
    let y = y.clamp(0, (w.page.height - rc.bottom).max(0));
    if x == w.sx && y == w.sy && !force {
        return;
    }
    (w.sx, w.sy) = (x, y);
    unsafe {
        let mut si = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL | SIF_DISABLENOSCROLL,
            nMin: 0,
            nMax: (w.page.height - 1).max(0),
            nPage: rc.bottom.max(0) as u32,
            nPos: y,
            nTrackPos: 0,
        };
        SetScrollInfo(w.hwnd, SB_VERT, &si, 1);
        si.fMask = SIF_ALL;
        (si.nMax, si.nPage, si.nPos) = (w.page.width.max(0), rc.right.max(0) as u32, x);
        SetScrollInfo(w.hwnd, SB_HORZ, &si, 1);
        InvalidateRect(w.hwnd, null(), 0);
    }
}

fn paint(hw: HWND) {
    fresh();
    let w = web();
    if !w.visible {
        return;
    }
    let _heap = crate::arena::enter();
    unsafe {
        let mut ps: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(hw, &mut ps);
        let rc = client();
        let (sx, sy) = (w.sx, w.sy);
        w.pics.tick = w.pics.tick.wrapping_add(1);
        with_src(|src, w| {
            let (page, hits, pics) = (&mut w.page, &mut w.hits, &mut w.pics);
            hits.clear();
            buffered(dc, &rc, |mdc| {
                fill(mdc, &rc, page.canvas & 0xFF_FFFF);
                SetViewportOrgEx(mdc, 1 - sx, -sy, null_mut());
                page.paint(src, mdc, sy, sy + rc.bottom, pics, hits);
                SetViewportOrgEx(mdc, 0, 0, null_mut());
                fill(mdc, &RECT { left: 0, right: 1, ..rc }, pal().border);
            });
        });
        // where the link under the pointer leads, as a browser shows it; or that the page was cut short
        let note: &str = if !w.hover.is_empty() {
            &w.hover
        } else if w.page.cut {
            "Preview cut short: this page takes too long to lay out"
        } else {
            ""
        };
        if !note.is_empty() {
            let a = app();
            let p = pal();
            let label = RECT { left: 1, top: rc.bottom - a.ui_h - scale(6), right: rc.right.min(scale(520)), bottom: rc.bottom };
            let mut m: RECT = label;
            let ws = crate::w(note);
            let old = SelectObject(dc, a.ui_font as HGDIOBJ);
            DrawTextW(dc, ws.as_ptr(), -1, &mut m, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(dc, old);
            let label = RECT { right: (m.right + scale(14)).min(label.right), ..label };
            fill(dc, &label, p.box_bg);
            fill(dc, &RECT { bottom: label.top + 1, ..label }, p.border);
            fill(dc, &RECT { left: label.right - 1, ..label }, p.border);
            text_out(
                dc,
                note,
                &RECT { left: label.left + scale(6), right: label.right - scale(6), ..label },
                p.dim,
                a.ui_font,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
        }
        EndPaint(hw, &ps);
        w.pics.trim();
    }
}

/// The topmost thing painted at pane point (x, y).
fn hit_at(x: i32, y: i32) -> Option<u32> {
    let w = web();
    let (px, py) = (x - 1 + w.sx, y + w.sy);
    w.hits.iter().rev().find(|h| px >= h.rc.left && px < h.rc.right && py >= h.rc.top && py < h.rc.bottom).map(|h| h.node)
}

/// The link the element is in, as written.
fn link_of(src: &[u16], w: &Web, mut n: u32) -> Option<String> {
    while n != NONE && (n as usize) < w.page.nodes.len() {
        let node = &w.page.nodes[n as usize];
        if node.tag == Tag::A
            && let Some(h) = attr_str(src, node, "href")
        {
            return Some(h);
        }
        n = node.parent;
    }
    None
}

fn follow(href: &str) {
    let href = href.trim();
    let a = app();
    if let Some(frag) = href.strip_prefix('#') {
        // a place on this page
        let y = with_src(|src, w| {
            let mut n = weblayout::find_anchor(src, &w.page.nodes, &percent_decode(frag))?;
            loop {
                if let Some(b) = w.page.boxes.iter().find(|b| b.node == n && b.kind != 1) {
                    return Some(b.y);
                }
                n = w.page.nodes[n as usize].parent;
                if n == NONE {
                    return None;
                }
            }
        })
        .flatten();
        if let Some(y) = y.or(frag.is_empty().then_some(0)) {
            set_scroll(web().sx, y, false);
        }
        return;
    }
    let low = href.to_ascii_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("mailto:") {
        open_url(a.hwnd, href);
        return;
    }
    // another local page or file: in a tab
    let Some(i) = a.docs.iter().position(|d| d.sid == web().sid) else { return };
    let Some(p) = resolve(base_of(i).as_deref(), href) else { return };
    let text = matches!(
        p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str(),
        "html" | "htm" | "xhtml" | "css" | "js" | "mjs" | "json" | "txt" | "md" | "xml" | "svg" | "csv"
    );
    if text && p.is_file() {
        open_in_tab(&wide(&p));
    }
}

/// Show where element `n` is written.
fn to_source(n: u32) {
    let w = web();
    let a = app();
    if w.snap.is_some() || n as usize >= w.page.nodes.len() {
        return; // the text has moved on since the page was drawn
    }
    let Some(i) = a.docs.iter().position(|d| d.sid == w.sid) else { return };
    if a.docs[i].rev != w.rev {
        return;
    }
    let node = w.page.nodes[n as usize];
    if node.a == node.b && node.tag != Tag::Text && node.a == 0 {
        return; // not written: the page left it out
    }
    let (s, e) = if node.tag == Tag::Text {
        // without the white space around the words
        let t = doc_text(i);
        let t = t.as_ref().map_or(&[][..], |t| t.s());
        let (mut s, mut e) = ((node.a as usize).min(t.len()), (node.b as usize).min(t.len()));
        while s < e && webdom::is_ws(t[s]) {
            s += 1;
        }
        while e > s && webdom::is_ws(t[e - 1]) {
            e -= 1;
        }
        (s, e)
    } else {
        let name = node.tag.name().len();
        ((node.a as usize).saturating_sub(if node.tag == Tag::Unknown { 0 } else { name + 1 }), node.b as usize + 1)
    };
    if i != a.cur && !split::shows(i) {
        switch_to(i);
    }
    let Some(edit) = live_edit(i) else { return };
    unsafe {
        sm(edit, EM_SETSEL, s, e as isize);
        sm(edit, EM_SCROLLCARET, 0, 0);
        // the click was in our window, so taking the keyboard there steals nothing
        if GetForegroundWindow() == a.hwnd {
            SetFocus(edit);
        }
    }
}

unsafe extern "system" fn proc_(hw: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let w = web();
    let pt = || ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    unsafe {
        match msg {
            WM_PAINT => {
                paint(hw);
                0
            }
            WM_ERASEBKGND => 1,
            WM_TIMER if wp == TIMER_RENDER => {
                render();
                0
            }
            WM_TIMER if wp == TIMER_LAYOUT => {
                KillTimer(hw, TIMER_LAYOUT);
                relayout();
                0
            }
            WM_PUMP => {
                w.pics.pump();
                0
            }
            WM_MOUSEWHEEL | 0x020E => {
                let d = (wp >> 16) as u16 as i16 as i32 * scale(96) / 120;
                if msg == 0x020E {
                    set_scroll(w.sx + d, w.sy, false);
                } else if wp & 0x0004 != 0 {
                    set_scroll(w.sx - d, w.sy, false);
                } else {
                    set_scroll(w.sx, w.sy - d, false);
                }
                0
            }
            WM_VSCROLL | WM_HSCROLL => {
                let rc = client();
                let vert = msg == WM_VSCROLL;
                let (pos, page, total) = if vert { (w.sy, rc.bottom, w.page.height) } else { (w.sx, rc.right, w.page.width) };
                let line = scale(40);
                let to = match (wp & 0xFFFF) as i32 {
                    x if x == SB_LINEUP => pos - line,
                    x if x == SB_LINEDOWN => pos + line,
                    x if x == SB_PAGEUP => pos - page,
                    x if x == SB_PAGEDOWN => pos + page,
                    x if x == SB_TOP => 0,
                    x if x == SB_BOTTOM => total,
                    x if x == SB_THUMBTRACK || x == SB_THUMBPOSITION => {
                        let mut si: SCROLLINFO = zeroed();
                        si.cbSize = size_of::<SCROLLINFO>() as u32;
                        si.fMask = SIF_TRACKPOS;
                        GetScrollInfo(hw, if vert { SB_VERT } else { SB_HORZ }, &mut si);
                        si.nTrackPos
                    }
                    _ => pos,
                };
                if vert {
                    set_scroll(w.sx, to, false);
                } else {
                    set_scroll(to, w.sy, false);
                }
                0
            }
            WM_MOUSEMOVE => {
                let (x, y) = pt();
                let url = hit_at(x, y).and_then(|n| with_src(|src, w| link_of(src, w, n)).flatten()).unwrap_or_default();
                if url != w.hover {
                    w.hover = url;
                    let mut tme =
                        TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hw, dwHoverTime: 0 };
                    TrackMouseEvent(&mut tme);
                    InvalidateRect(hw, null(), 0);
                }
                0
            }
            0x02A3 => {
                // the pointer left the pane
                if !w.hover.is_empty() {
                    w.hover = String::new();
                    InvalidateRect(hw, null(), 0);
                }
                0
            }
            WM_SETCURSOR if (lp & 0xFFFF) as u32 == HTCLIENT => {
                SetCursor(LoadCursorW(null_mut(), if w.hover.is_empty() { IDC_ARROW } else { IDC_HAND }));
                1
            }
            WM_LBUTTONUP => {
                let (x, y) = pt();
                if fresh()
                    && let Some(n) = hit_at(x, y)
                    && let Some(href) = with_src(|src, w| link_of(src, w, n)).flatten()
                {
                    follow(&href);
                }
                0
            }
            WM_LBUTTONDBLCLK => {
                let (x, y) = pt();
                if fresh()
                    && let Some(n) = hit_at(x, y)
                    && with_src(|src, w| link_of(src, w, n)).flatten().is_none()
                {
                    to_source(n);
                }
                0
            }
            _ => DefWindowProcW(hw, msg, wp, lp),
        }
    }
}

/// `--helper web-dump <file> [width]`: lay a page out without a window and print its boxes (a
/// diagnostic: what ended up where).
pub fn dump(path: &str, width: i32) {
    let Ok(bytes) = std::fs::read(path) else { return };
    let src: Vec<u16> = String::from_utf8_lossy(&bytes).encode_utf16().collect();
    let mut page = Page::new();
    let base = Path::new(path).parent().map(Path::to_path_buf);
    let mut none = NoPics;
    let t0 = std::time::Instant::now();
    unsafe {
        let dc = GetDC(null_mut());
        let mut load = |p: &Path| std::fs::read(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned());
        compose(&mut page, &src, dc, width, 800, 1.0, false, base.as_deref(), &mut load, &mut none, false);
        ReleaseDC(null_mut(), dc);
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mut depth: Vec<u32> = Vec::new();
    for (i, b) in page.boxes.iter().enumerate() {
        while depth.last().is_some_and(|&e| i as u32 >= e) {
            depth.pop();
        }
        let n = &page.nodes[b.node as usize];
        let id = attr(&src, n, "id").map(|v| format!("#{}", String::from_utf16_lossy(v))).unwrap_or_default();
        let kind = ["block", "lines", "atom"][b.kind as usize % 3];
        println!("{}{kind} {}{id} x={} y={} w={} h={}", "  ".repeat(depth.len()), n.tag.name(), b.x, b.y, b.w, b.h);
        depth.push(b.end);
    }
    println!(
        "{} nodes, {} styles, {} boxes, page {}x{}, {ms:.1} ms",
        page.nodes.len(),
        page.styles.len(),
        page.boxes.len(),
        page.width,
        page.height
    );
    page.clear();
}

/// For tests: 0 boxes (-1 if the pane is closed), 1 page height, 2 scroll, 3 pictures ready,
/// 4 whether the page is drawn from a kept copy, 5 page width, 6 nodes, 7 bytes held by pictures,
/// 8 sideways scroll, 9 whether layout was cut short; 100 + n: where on the page the box of the
/// n-th element with an id is (-1 if it has none); 200 + n: the middle of the n-th link painted.
pub fn probe(k: usize) -> isize {
    if k == 10 {
        return crate::arena::live() as isize;
    }
    if k == 11 || k == 12 {
        // the process heap: bytes in use, or blocks in use
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapLock, HeapUnlock, HeapWalk, PROCESS_HEAP_ENTRY};
        let (mut bytes, mut blocks) = (0isize, 0isize);
        unsafe {
            let heap = GetProcessHeap();
            HeapLock(heap);
            let mut e: PROCESS_HEAP_ENTRY = zeroed();
            while HeapWalk(heap, &mut e) != 0 {
                if e.wFlags & 4 != 0 {
                    bytes += e.cbData as isize;
                    blocks += 1;
                }
            }
            HeapUnlock(heap);
        }
        return if k == 11 { bytes } else { blocks };
    }
    let w = web();
    if !w.visible {
        return -1;
    }
    match k {
        0 => w.page.boxes.len() as isize,
        1 => w.page.height as isize,
        2 => w.sy as isize,
        3 => w.pics.v.iter().filter(|p| p.state == 4).count() as isize,
        4 => w.snap.is_some() as isize,
        5 => w.page.width as isize,
        6 => w.page.nodes.len() as isize,
        7 => w.pics.bytes() as isize,
        8 => w.sx as isize,
        9 => w.page.cut as isize,
        // the middle of the n-th link painted, in the pane
        200.. => with_src(|src, w| {
            let mut seen: Vec<u32> = Vec::new();
            for h in &w.hits {
                let mut n = h.node;
                while n != NONE && w.page.nodes[n as usize].tag != Tag::A {
                    n = w.page.nodes[n as usize].parent;
                }
                if n != NONE && attr(src, &w.page.nodes[n as usize], "href").is_some() && !seen.contains(&n) {
                    seen.push(n);
                    if seen.len() == k - 199 {
                        let (x, y) = ((h.rc.left + h.rc.right) / 2 + 1 - w.sx, (h.rc.top + h.rc.bottom) / 2 - w.sy);
                        return Some(((y as isize) << 16) | (x as isize & 0xFFFF));
                    }
                }
            }
            None
        })
        .flatten()
        .unwrap_or(-1),
        _ => with_src(|src, w| {
            let n = w
                .page
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.tag != Tag::Text && attr(src, n, "id").is_some())
                .nth(k.checked_sub(100)?)
                .map(|(i, _)| i as u32)?;
            w.page.boxes.iter().find(|b| b.node == n && b.kind != 1).map(|b| ((b.y as isize) << 16) | (b.x as isize & 0xFFFF))
        })
        .flatten()
        .unwrap_or(-1),
    }
}

/// No pictures (tests and the dump).
pub struct NoPics;

impl Res for NoPics {
    fn size(&mut self, _: u32) -> Option<(i32, i32)> {
        None
    }
    fn draw(&mut self, _: HDC, _: u32, _: &RECT) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::weblayout::Bx;

    /// Lay `html` out for a view `width` wide and give the box of each element that has an id.
    fn lay(html: &str, width: i32) -> impl Fn(&str) -> Bx {
        let src: Vec<u16> = html.encode_utf16().collect();
        let mut page = Page::new();
        unsafe {
            let dc = GetDC(null_mut());
            compose(&mut page, &src, dc, width, 600, 1.0, false, None, &mut |_| None, &mut NoPics, false);
            ReleaseDC(null_mut(), dc);
        }
        let boxes: Vec<(String, Bx)> = page
            .boxes
            .iter()
            .filter(|b| b.kind != 1)
            .filter_map(|b| attr_str(&src, &page.nodes[b.node as usize], "id").map(|id| (id, *b)))
            .collect();
        page.clear();
        move |id: &str| boxes.iter().find(|(k, _)| k == id).unwrap_or_else(|| panic!("no box for #{id}")).1
    }

    #[test]
    fn margins_collapse() {
        let b = lay(
            "<body style='margin:0'><h1 id=h style='margin:20px 0;font-size:20px'>a</h1><p id=p style='margin:30px 0'>b</p><div id=d style='padding:1px'><p id=q style='margin:10px 0'>c</p></div>",
            400,
        );
        // the heading's margin passes through the body; between the two the larger margin wins
        assert_eq!(b("h").y, 20);
        assert_eq!(b("p").y - (b("h").y + b("h").h), 30);
        assert_eq!(b("d").y - (b("p").y + b("p").h), 30);
        // padding keeps a child's margin inside
        assert_eq!(b("q").y - b("d").y, 11);
        assert_eq!(b("h").w, 400);
    }

    #[test]
    fn widths_and_centring() {
        let b = lay(
            "<body style='margin:0'><div id=a style='width:50%;margin:0 auto;height:10px'></div><div id=b style='max-width:100px;margin-left:auto;padding:5px;border:2px solid red'>x</div><div id=c style='width:200px;box-sizing:border-box;padding:10px'><div id=d style='width:50%'>y</div></div><div style='display:none' id=gone>z</div>",
            400,
        );
        assert_eq!((b("a").x, b("a").w, b("a").h), (100, 200, 10));
        assert_eq!((b("b").w, b("b").x), (114, 286));
        assert_eq!((b("c").w, b("d").w, b("d").x), (200, 90, 10));
        assert!(std::panic::catch_unwind(|| b("gone")).is_err());
    }

    #[test]
    fn lines_wrap() {
        let one =
            lay("<body style='margin:0;font:16px/20px Arial'><p id=p style='margin:0'>word word word word word word word word</p>", 1000);
        let narrow = lay(
            "<body style='margin:0;font:16px/20px Arial'><p id=p style='margin:0'>word word word word word word word word</p><p id=n style='margin:0;white-space:nowrap'>word word word word word word word word</p><p id=br style='margin:0'>a<br>b<br>c</p>",
            120,
        );
        assert_eq!(one("p").h, 20);
        assert!(narrow("p").h >= 60 && narrow("p").h % 20 == 0, "{}", narrow("p").h);
        assert_eq!(narrow("n").h, 20);
        assert_eq!(narrow("br").h, 60);
    }

    #[test]
    fn flex_and_grid() {
        let b = lay(
            "<body style='margin:0'><div id=f style='display:flex;gap:10px;width:320px'><div id=f1 style='flex:1'>a</div><div id=f2 style='flex:2'>b<br>c</div><div id=f3 style='width:50px'>d</div></div>
             <div style='display:flex;justify-content:space-between;width:300px'><div id=j1 style='width:50px'>a</div><div id=j2 style='width:50px'>b</div></div>
             <div style='display:flex;width:300px'><div id=m1 style='width:50px'>a</div><div id=m2 style='width:50px;margin-left:auto'>b</div></div>
             <div style='display:flex;flex-direction:column;align-items:center;width:300px'><div id=c1 style='width:100px'>a</div></div>
             <div style='display:grid;grid-template-columns:1fr 1fr 100px;gap:10px;width:320px'><div id=g1>a</div><div id=g2>b</div><div id=g3>c</div><div id=g4>d</div></div>",
            800,
        );
        // 320 - 2 gaps - 50 = 250, shared 1 : 2
        assert_eq!((b("f1").w, b("f2").w, b("f3").w), (83, 167, 50));
        assert_eq!((b("f2").x, b("f3").x), (93, 270));
        // the row's items are all as tall as the tallest
        assert_eq!(b("f1").h, b("f2").h);
        assert_eq!((b("j1").x, b("j2").x), (0, 250));
        assert_eq!(b("m2").x, 250);
        assert_eq!(b("c1").x, 100);
        assert_eq!((b("g1").w, b("g2").w, b("g3").w), (100, 100, 100));
        assert_eq!((b("g2").x, b("g3").x, b("g4").x), (110, 220, 0));
        assert!(b("g4").y > b("g1").y);
    }

    #[test]
    fn tables() {
        let b = lay(
            "<body style='margin:0'><table id=t style='width:300px;border-spacing:0'><tr><td id=a style='padding:0'>one</td><td id=b style='padding:0'>two two two</td></tr><tr><td id=c colspan=2 style='padding:0'>wide</td></tr></table>
             <table id=u style='border-collapse:collapse'><tr><td id=x style='border:1px solid;padding:4px'>x</td><td id=y style='border:1px solid;padding:4px'>y</td></tr></table>",
            800,
        );
        assert_eq!(b("t").w, 300);
        assert_eq!(b("a").w + b("b").w, 300);
        assert!(b("b").w > b("a").w);
        assert_eq!((b("a").y, b("a").h), (b("b").y, b("b").h));
        assert_eq!((b("c").x, b("c").w), (0, 300));
        assert_eq!(b("c").y, b("a").y + b("a").h);
        // collapsed borders share one line
        assert_eq!(b("y").x, b("x").x + b("x").w - 1);
        // an auto table is as wide as its content, not the page
        assert!(b("u").w < 100);
    }

    #[test]
    fn floats_and_positions() {
        let b = lay(
            "<body style='margin:0'><div id=box style='width:300px'><div id=fr style='float:right;width:100px;height:50px'></div><div id=fl style='float:left;width:60px;height:30px'></div><p id=p style='margin:0'>text</p></div>
             <div id=rel style='position:relative;width:200px;height:100px;border:5px solid'><div id=ab style='position:absolute;right:10px;bottom:20px;width:30px;height:40px'></div><div id=tl style='position:absolute;top:0;left:0;right:0;height:5px'></div></div>
             <span id=ib style='display:inline-block;width:40px;height:40px'></span>",
            800,
        );
        assert_eq!((b("fr").x, b("fr").y), (200, 0));
        assert_eq!((b("fl").x, b("fl").y), (0, 0));
        assert_eq!(b("p").x, 0); // the block isn't narrowed; its lines are
        let r = b("rel");
        assert_eq!((b("ab").x, b("ab").y), (r.x + 5 + 200 - 10 - 30, r.y + 5 + 100 - 20 - 40));
        assert_eq!((b("tl").x, b("tl").w), (r.x + 5, 200));
        assert_eq!((b("ib").w, b("ib").h), (40, 40));
    }

    /// What is painted last is on top: floats above the blocks they sit beside, positioned boxes above both.
    #[test]
    fn paint_order() {
        let html = "<body style='margin:0'><div id=rel style='position:relative;height:10px;background:red'></div><div id=fl style='float:left;width:50px;height:50px;background:blue'><b id=in>x</b></div>                    <p id=p style='background:#eee;margin:0'>text beside the float</p><div id=ab style='position:absolute;top:0;left:0;width:5px;height:5px'></div><p id=q style='background:#ddd'>after</p>";
        let src: Vec<u16> = html.encode_utf16().collect();
        with_dcs(|dc, mem| {
            let mut page = Page::new();
            let mut hits = Vec::new();
            compose(&mut page, &src, dc, 400, 300, 1.0, false, None, &mut |_| None, &mut NoPics, false);
            page.paint(&src, mem, 0, 300, &mut NoPics, &mut hits);
            let order: Vec<String> = hits.iter().filter_map(|h| attr_str(&src, &page.nodes[h.node as usize], "id")).collect();
            let at = |id: &str| order.iter().position(|o| o == id).unwrap_or_else(|| panic!("#{id} not painted: {order:?}"));
            assert!(at("p") < at("fl") && at("q") < at("fl"), "{order:?}");
            assert!(at("fl") < at("rel") && at("fl") < at("ab"), "{order:?}");
            assert!(at("rel") < at("ab"), "{order:?}");
            page.clear();
        });
    }

    /// A small random-number generator, the same every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 20) as u32
        }

        fn pick<'a>(&mut self, v: &[&'a str]) -> &'a str {
            v[self.next() as usize % v.len()]
        }

        fn chance(&mut self, of: u32) -> bool {
            self.next().is_multiple_of(of)
        }
    }

    const TAGS: &[&str] = &[
        "div",
        "p",
        "span",
        "b",
        "i",
        "a",
        "ul",
        "ol",
        "li",
        "table",
        "tr",
        "td",
        "th",
        "tbody",
        "thead",
        "caption",
        "h1",
        "h3",
        "pre",
        "code",
        "img",
        "br",
        "hr",
        "input",
        "button",
        "select",
        "option",
        "textarea",
        "blockquote",
        "details",
        "summary",
        "dl",
        "dt",
        "dd",
        "section",
        "label",
        "sub",
        "sup",
        "center",
        "font",
        "svg",
        "iframe",
        "html",
        "body",
        "head",
        "style",
        "script",
        "title",
        "colgroup",
        "col",
        "fieldset",
        "legend",
    ];
    const PROPS: &[&str] = &[
        "display",
        "position",
        "float",
        "clear",
        "width",
        "height",
        "min-width",
        "max-width",
        "min-height",
        "max-height",
        "margin",
        "margin-left",
        "margin-top",
        "padding",
        "border",
        "border-left",
        "border-radius",
        "background",
        "color",
        "font",
        "font-size",
        "line-height",
        "text-align",
        "white-space",
        "vertical-align",
        "top",
        "left",
        "right",
        "bottom",
        "flex",
        "flex-direction",
        "flex-wrap",
        "flex-basis",
        "justify-content",
        "align-items",
        "align-self",
        "gap",
        "grid-template-columns",
        "grid-column",
        "box-sizing",
        "border-collapse",
        "border-spacing",
        "list-style",
        "text-transform",
        "word-break",
        "overflow-wrap",
        "text-decoration",
        "visibility",
        "font-weight",
        "text-indent",
        "letter-spacing",
        "--x",
    ];
    const VALUES: &[&str] = &[
        "none",
        "block",
        "inline",
        "inline-block",
        "flex",
        "inline-flex",
        "grid",
        "table",
        "table-row",
        "table-cell",
        "list-item",
        "relative",
        "absolute",
        "fixed",
        "left",
        "right",
        "both",
        "center",
        "auto",
        "0",
        "1",
        "-1",
        "3px",
        "-20px",
        "50%",
        "150%",
        "1e9px",
        "-1e9px",
        "99999999999px",
        "2em",
        "0.5",
        "100vw",
        "1fr",
        "1fr 2fr",
        "repeat(3, 1fr)",
        "repeat(auto-fit, minmax(40px, 1fr))",
        "repeat(99999, 1px)",
        "span 2",
        "span 9999",
        "1 1 0",
        "column",
        "row",
        "wrap",
        "nowrap",
        "pre",
        "pre-wrap",
        "space-between",
        "space-around",
        "flex-end",
        "stretch",
        "baseline",
        "border-box",
        "collapse",
        "red",
        "#abc",
        "rgba(0,0,0,.3)",
        "transparent",
        "1px solid red",
        "9px dashed",
        "linear-gradient(to right, red, blue)",
        "bold 12px/1 Arial",
        "0/0 x",
        "calc(100% - 20px)",
        "calc(1px / 0)",
        "var(--x)",
        "var(--x, 5px)",
        "min(10px, 50%)",
        "clamp(1px, 50%, 9px)",
        "uppercase",
        "break-all",
        "anywhere",
        "hidden",
        "999",
        "top",
        "middle",
        "10px 20px 30px",
        "inherit",
        "initial",
        "!important",
        "",
        ")",
        "((",
        "url(x.png)",
    ];
    const WORDS: &[&str] = &[
        "word",
        "a",
        " ",
        "  ",
        "\n",
        "\t",
        "Averyveryverylongwordwithoutanybreakinitatallnotone",
        "&amp;",
        "&nbsp;",
        "&#x1F600;",
        "&bogus;",
        "&#99999999;",
        "\u{4e2d}\u{6587}\u{5b57}",
        "\u{1F600}",
        "e\u{301}",
        "\u{200b}",
        "x-y",
        "1,000.50",
        "http://a.b/c?d=e",
        "<",
        ">",
        "&",
        "\"",
        "'",
        "\u{feff}",
        "\u{ad}",
        "\u{202e}",
    ];
    const ATTRS: &[&str] = &[
        "id=a",
        "class=k",
        "class='k m'",
        "href=#a",
        "href='x.html'",
        "src=p.png",
        "src='data:image/png;base64,AAAA'",
        "width=50",
        "width=100%",
        "height=-4",
        "colspan=3",
        "colspan=0",
        "colspan=99999",
        "rowspan=4",
        "rowspan=0",
        "rowspan=65535",
        "border=1",
        "cellpadding=9",
        "cellspacing=3",
        "align=center",
        "valign=bottom",
        "bgcolor=#eee",
        "start=-5",
        "value=7",
        "type=checkbox",
        "type=radio",
        "type=range",
        "type=hidden",
        "type=submit",
        "size=3",
        "size=99999",
        "rows=4",
        "cols=30",
        "hidden",
        "open",
        "checked",
        "disabled",
        "span=3",
        "alt='some text'",
        "placeholder=hi",
        "multiple",
        "nowrap",
        "dir=rtl",
        "a=",
        "=",
        "x='",
    ];

    /// A page of random markup: tags opened and closed in no order, random styles, odd text.
    fn random_page(r: &mut Rng, size: u32) -> String {
        let mut s = String::new();
        if r.chance(3) {
            s.push_str("<style>");
            for _ in 0..r.next() % 6 {
                s.push_str(r.pick(&[
                    "*",
                    "div",
                    "p b",
                    "td",
                    ".k",
                    "#a",
                    "div > span",
                    "li + li",
                    "a:hover",
                    "tr:nth-child(2n+1)",
                    ":root",
                    "p:first-child",
                    ":not(b)",
                    "table td.k",
                    "@media (max-width: 300px) { div",
                    ",",
                ]));
                s.push('{');
                for _ in 0..r.next() % 5 {
                    s.push_str(&format!("{}:{};", r.pick(PROPS), r.pick(VALUES)));
                }
                s.push('}');
            }
            s.push_str(r.pick(&["</style>", "</style>", ""]));
        }
        let mut open: Vec<&str> = Vec::new();
        for _ in 0..size {
            match r.next() % 10 {
                0..=3 => {
                    let t = r.pick(TAGS);
                    s.push('<');
                    s.push_str(t);
                    for _ in 0..r.next() % 3 {
                        s.push(' ');
                        s.push_str(r.pick(ATTRS));
                    }
                    if r.chance(2) {
                        s.push_str(" style=\"");
                        for _ in 0..1 + r.next() % 4 {
                            s.push_str(&format!("{}:{};", r.pick(PROPS), r.pick(VALUES)));
                        }
                        s.push('"');
                    }
                    s.push_str(r.pick(&[">", ">", ">", "/>", ""]));
                    open.push(t);
                }
                4..=5 => {
                    // mostly the innermost tag, sometimes any
                    let t = if r.chance(4) || open.is_empty() { r.pick(TAGS) } else { open.pop().unwrap() };
                    s.push_str(&format!("</{t}>"));
                }
                _ => {
                    for _ in 0..1 + r.next() % 6 {
                        s.push_str(r.pick(WORDS));
                        if r.chance(2) {
                            s.push(' ');
                        }
                    }
                }
            }
        }
        s
    }

    /// Lay out and paint `html` at each of `widths`. Gives the page heights.
    fn exercise(html: &str, widths: &[i32], dc: HDC, mem: HDC) -> Vec<i32> {
        let src: Vec<u16> = html.encode_utf16().collect();
        let mut heights = Vec::new();
        for &width in widths {
            let mut page = Page::new();
            let mut hits = Vec::new();
            compose(&mut page, &src, dc, width, 300, 1.0, width % 2 == 1, None, &mut |_| None, &mut NoPics, false);
            assert!(page.height >= 0 && page.width >= 0, "size {}x{}", page.width, page.height);
            for b in &page.boxes {
                assert!((b.node as usize) < page.nodes.len() && b.end as usize <= page.boxes.len(), "box out of range");
            }
            // the top, the middle and the bottom of the page, and all of it at once
            let h = page.height;
            for (top, bottom) in [(0, 300), (h / 2, h / 2 + 300), ((h - 300).max(0), h), (0, h.min(20_000))] {
                unsafe { SetViewportOrgEx(mem, 0, -top, null_mut()) };
                page.paint(&src, mem, top, bottom, &mut NoPics, &mut hits);
            }
            // painting again shows the same things
            let seen = hits.len();
            hits.clear();
            unsafe { SetViewportOrgEx(mem, 0, 0, null_mut()) };
            page.paint(&src, mem, 0, h.min(20_000), &mut NoPics, &mut hits);
            let again = hits.len();
            hits.clear();
            page.paint(&src, mem, 0, h.min(20_000), &mut NoPics, &mut hits);
            assert_eq!(again, hits.len());
            let _ = seen;
            heights.push(h);
            page.clear();
        }
        heights
    }

    fn with_dcs(f: impl FnOnce(HDC, HDC)) {
        unsafe {
            let dc = GetDC(null_mut());
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, 400, 300);
            let old = SelectObject(mem, bmp as HGDIOBJ);
            f(dc, mem);
            SelectObject(mem, old);
            DeleteObject(bmp as HGDIOBJ);
            DeleteDC(mem);
            ReleaseDC(null_mut(), dc);
        }
    }

    /// Nothing a page says may crash the editor: random pages are laid out and painted.
    #[test]
    fn random_pages_survive() {
        let rounds: u32 = std::env::var("WEB_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
        with_dcs(|dc, mem| {
            let mut r = Rng(0x9E37_79B9_7F4A_7C15);
            for round in 0..rounds {
                let html = random_page(&mut r, 5 + round % 120);
                let seed = r.0;
                let got = std::panic::catch_unwind(|| exercise(&html, &[1, 97, 640], dc, mem));
                if got.is_err() {
                    std::fs::write(std::env::temp_dir().join("nprs-web-fuzz.html"), &html).ok();
                    panic!("round {round} (seed {seed:#x}) failed; page saved to %TEMP%\\nprs-web-fuzz.html");
                }
            }
        });
    }

    /// Pages that are broken, empty, cut short or very deep.
    #[test]
    fn odd_pages_survive() {
        let deep = "<div>".repeat(3000) + "x";
        let deep_inline = "<b><i>".repeat(2000) + "x";
        let deep_table = "<table><tr><td>".repeat(400) + "x";
        let long = "word ".repeat(40_000);
        let unbroken = "x".repeat(60_000);
        let many = "<p>a</p>".repeat(8000);
        let wide_table = format!("<table><tr>{}</tr></table>", "<td>c</td>".repeat(1500));
        let big_span = "<table><tr><td colspan=1000 rowspan=1000>x</td></tr><tr><td>y</td></tr></table>".to_string();
        let lists = "<ul><li>".repeat(300) + "x";
        let flexes = "<div style='display:flex'>".repeat(200) + "x";
        let grids = "<div style='display:grid;grid-template-columns:1fr 1fr'>".repeat(200) + "x";
        let floats = "<div style='float:left;width:30%'>f</div>".repeat(600) + "text";
        // sizes that add up past what a 32-bit number holds
        let tall = "<p style='margin:1e9px 0;height:1e9px;padding:1e9px'>a</p>".repeat(5000);
        let wide_line =
            "<div style='white-space:nowrap'>".to_string() + &"<span style='padding:0 1e9px;margin:0 1e9px'>a</span>".repeat(5000);
        let wide_atoms = "<div style='white-space:nowrap'>".to_string() + &"<img width=99999999 height=99999999>".repeat(5000);
        let tall_rows = format!("<table>{}</table>", "<tr><td style='height:1e9px;padding:1e9px'>x</td></tr>".repeat(5000));
        let wide_cells =
            format!("<table style='border-spacing:1e9px'><tr>{}</tr></table>", "<td style='width:1e9px;padding:1e9px'>x</td>".repeat(5000));
        let tall_flex = format!(
            "<div style='display:flex;flex-direction:column;gap:1e9px'>{}</div>",
            "<div style='height:1e9px;margin:1e9px'>x</div>".repeat(5000)
        );
        let wide_flex = format!(
            "<div style='display:flex;gap:1e9px'>{}</div>",
            "<div style='width:1e9px;flex-shrink:0;margin:1e9px'>x</div>".repeat(5000)
        );
        let wrap_flex = format!(
            "<div style='display:flex;flex-wrap:wrap;gap:1e9px'>{}</div>",
            "<div style='width:1e9px;height:1e9px;flex-shrink:0'>x</div>".repeat(5000)
        );
        let tall_grid = format!(
            "<div style='display:grid;gap:1e9px;grid-template-columns:1fr 1fr'>{}</div>",
            "<div style='height:1e9px'>x</div>".repeat(5000)
        );
        let tall_floats = "<div style='float:left;width:60%;height:1e9px;margin:1e9px'>f</div>".repeat(5000) + "text";
        let tall_lines = "<div style='line-height:1e9px'>".to_string() + &"a<br>".repeat(200_000);
        let far = "<div style='position:relative;top:1e9px;left:1e9px'>".repeat(140)
            + "<div style='position:absolute;top:1e9px;left:1e9px;right:-1e9px;bottom:-1e9px'>x";
        let nested_pad = "<div style='padding:1e9px;margin:1e9px;border:1e9px solid'>".repeat(140) + "x";
        let nested_inline = "<div style='display:inline-block;padding:1e9px;margin:1e9px'>".repeat(140) + "x";
        let nested_cells = "<table style='border-spacing:1e9px'><tr><td style='padding:1e9px'>".repeat(60) + "x";
        let nested_lists = "<ul style='padding-left:1e9px'><li>".repeat(140) + "x";
        let huge_text =
            "<p style='font-size:1e9px;letter-spacing:1e9px;text-indent:1e9px;white-space:nowrap'>".to_string() + &"W".repeat(20_000);
        let pages: Vec<&str> = vec![
            "",
            " ",
            "<",
            "<<<<",
            "</",
            "</>",
            "<!",
            "<!--",
            "<!-- x",
            "<!doctype",
            "<a",
            "<a href",
            "<a href=",
            "<a href='",
            "<p style='",
            "<style>",
            "<style>a{",
            "<style>a{b:",
            "<style>@media (",
            "<style>@import",
            "<script>",
            "<textarea>",
            "<title>",
            "&",
            "&#",
            "&#x",
            "&#xFFFFFFFFF;",
            "<table>",
            "<tr>",
            "<td>",
            "<table><td>",
            "<select>",
            "<select><option>",
            "<ol start=2147483647><li>x",
            "<ol start=-2147483648><li>x",
            "<body><body><html><head>",
            "</body>x</html>y",
            "<p><div><p></div></p>",
            "<img>",
            "<img width=99999999 height=99999999>",
            "<input size=999999999>",
            "<hr width=0>",
            "<br><br><br>",
            "<div style='width:1e30px;height:1e30px'>x",
            "<div style='margin:-1e30px'>x",
            "<div style='font-size:0'>x",
            "<div style='font-size:1e9px'>x",
            "<div style='line-height:0'>x<br>y",
            "<div style='line-height:-5'>x",
            "<div style='padding:50%'>x",
            "<div style='width:-50%'>x",
            "<p style='text-indent:-9999px'>x",
            "<div style='position:absolute'><div style='position:absolute;left:50%;top:50%'>x",
            "<div style='display:flex;gap:1e9px'><b>a</b><b>b</b>",
            "<div style='display:grid;gap:1e9px;grid-template-columns:repeat(4,1fr)'><b>a</b><b>b</b>",
            "<span style='display:table-cell'>x</span>",
            "<div style='display:table-row'>x</div>",
            "<li>loose",
            "<dd>loose",
            "<caption>loose",
            "<tbody>loose",
            "<option>loose",
            "<summary>loose",
            "<details><details open><summary>",
            "\u{0}\u{0}",
            "\u{d7ff}",
            "\r\n\r\n\t",
            &deep,
            &deep_inline,
            &deep_table,
            &long,
            &unbroken,
            &many,
            &wide_table,
            &big_span,
            &lists,
            &flexes,
            &grids,
            &floats,
            &tall,
            &wide_line,
            &wide_atoms,
            &tall_rows,
            &wide_cells,
            &tall_flex,
            &wide_flex,
            &wrap_flex,
            &tall_grid,
            &tall_floats,
            &tall_lines,
            &far,
            &nested_pad,
            &nested_inline,
            &nested_cells,
            &nested_lists,
            &huge_text,
        ];
        with_dcs(|dc, mem| {
            for (k, html) in pages.iter().enumerate() {
                let t0 = std::time::Instant::now();
                if std::env::var("WEB_ODD").is_ok_and(|v| v.parse() != Ok(k)) {
                    continue;
                }
                eprintln!("page {k}: {} chars, starts {:?}", html.len(), html.chars().take(60).collect::<String>());
                exercise(html, &[1, 300, 1200], dc, mem);
                eprintln!("page {k}: {:?}", t0.elapsed());
                assert!(t0.elapsed().as_secs() < 20, "page {k} took {:?}", t0.elapsed());
            }
        });
    }

    /// Every cut of a real page, as when someone is half way through typing it.
    #[test]
    fn half_typed_pages_survive() {
        let page = "<!DOCTYPE html><html><head><style>.a > b { color: red; margin: 0 auto } @media (min-width: 10px) { p { float: left } }</style></head><body><table border=1><tr><td colspan=2 style=\"width:50%\">x &amp; y</td></tr></table><ul><li>one<li>two</ul><div style='display:flex;gap:4px'><img src=\"a.png\" width=10><input type=checkbox checked></div><p class=a>\u{1F600} caf\u{e9}</p></body></html>";
        let chars: Vec<char> = page.chars().collect();
        with_dcs(|dc, mem| {
            for cut in 0..=chars.len() {
                let part: String = chars[..cut].iter().collect();
                exercise(&part, &[200], dc, mem);
            }
        });
    }
}
