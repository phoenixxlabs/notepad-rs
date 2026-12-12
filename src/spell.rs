//! Spell check, only when you ask for it: F7 in text and Markdown, Shift+F7 anywhere, or the button.
//!
//! Memory rule: Notepad never loads a dictionary, COM or the Windows spelling service. A check starts
//! a short-lived copy of notepad-rs (`--helper spell`, the `engine` half of this file) that asks
//! Windows' own spell checker, in the languages you type in, and answers over WM_COPYDATA. Notepad
//! sends it the prose a few thousand characters at a time, straight from the edit control's buffer,
//! between your keystrokes. All it keeps is the list of misspelt words (8 bytes each), which follows
//! your edits and is freed when you press Esc, fix the last one or close the tab. The helper leaves
//! with it, or by itself after two idle minutes (it comes back when a suggestion is wanted).
//!
//! What is checked depends on the file: all of a text file; the prose of Markdown (not code or link
//! targets); the text, comments and alt/title texts of HTML; comments and strings of JavaScript and
//! SQL; comments of CSS; string values of JSON. Links, paths, e-mail addresses, identifiers, numbers
//! and ALL-CAPS words are never sent.

use super::*;
use syntax::{Lang, T};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

const SP_HELLO: usize = 0x5350_0000;
const SP_CHECK: usize = 0x5350_0001;
const SP_MARKS: usize = 0x5350_0002;
const SP_SUGGEST: usize = 0x5350_0003;
const SP_WORDS: usize = 0x5350_0004;
const SP_IGNORE: usize = 0x5350_0005;
const SP_ADD: usize = 0x5350_0006;
const SP_BYE: usize = 0x5350_0007;

pub const TIMER: usize = 0x5350;
/// Asks the main window what the check found (the tests look through this): wParam 0 gives the
/// number of marks, or -1 while a check runs; wParam k gives mark k as start | length << 32.
pub const WM_PROBE: u32 = WM_APP + 0x53;
/// Posted to the main window to carry a check on (see `go_on`).
pub const WM_GO: u32 = WM_APP + 0x54;
/// Menu commands of the suggestions menu: ID_SUG0.. are the suggestions.
pub const ID_SUG0: u16 = 620;
const MAX_SUG: usize = 8;
pub const ID_IGNORE: u16 = 630;
pub const ID_ADD: u16 = 631;
pub const ID_DELETE: u16 = 632;
pub const ID_HIDE: u16 = 633;

/// Text sent per request, and how much further a line may run before it is cut (or, in code, skipped).
const CHUNK: usize = 3000;
const SLACK: usize = 26000;
/// More marks than this aren't spelling mistakes, they are a file that isn't prose.
const MAX_MARKS: usize = 20000;
const SP: u16 = b' ' as u16;
/// Stands where something was left out, so the words on either side aren't read as neighbours
/// ("the `x` the" is not a repeated word).
const BAR: u16 = b'|' as u16;
/// Fills a buffer before the prose is copied in.
const HOLE: u16 = 0xFFFF;

/// Blank `t`, leaving a bar.
fn blank(t: &mut [u16]) {
    t.fill(SP);
    match t.len() {
        0 => {}
        1 | 2 => t[0] = BAR,
        _ => t[1] = BAR,
    }
}

/// A repeated word ("the the"): the fix is to delete it.
const K_REPEAT: u16 = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Mark {
    pub at: u32,
    pub len: u16,
    kind: u16,
}

impl Mark {
    pub fn hint(&mut self) {
        self.kind = u16::MAX;
    }
    pub fn range(at: u32, len: u16) -> Self {
        Self { at, len, kind: 0 }
    }
}

struct Scan {
    next: usize,
    /// Lexer state at `next` (syntax.rs), and the HTML scanner's.
    st: u32,
    hs: u16,
    /// The text and selection when the check was asked for: untouched at the end, the first mistake
    /// is shown straight away.
    jump: Option<(u32, (usize, usize))>,
    edited: bool,
}

pub struct Spell {
    /// The tab the marks belong to (`Doc::sid`); 0 when nothing was checked.
    sid: u64,
    marks: Vec<Mark>,
    scan: Option<Scan>,
    /// The check ran to the end, for the text at `rev`.
    done: bool,
    rev: u32,
    more: bool,
    err: bool,
    helper: HWND,
    pid: u32,
    /// Where the answer to the request that is out starts in the document.
    base: usize,
    langs: String,
    /// A request is out (or the helper is starting): its answer moves the check on.
    waiting: bool,
    /// The text of the unit that is out was edited: its answer no longer fits.
    stale: bool,
    /// The answer to `ask` has come.
    got: bool,
    reply: Vec<u16>,
    /// Words ignored this session, told again to a helper that had to be restarted.
    ignored: Vec<Vec<u16>>,
}

impl Spell {
    pub fn new() -> Spell {
        Spell {
            sid: 0,
            marks: Vec::new(),
            scan: None,
            done: false,
            rev: 0,
            more: false,
            err: false,
            helper: null_mut(),
            pid: 0,
            base: 0,
            langs: String::new(),
            waiting: false,
            stale: false,
            got: false,
            reply: Vec::new(),
            ignored: Vec::new(),
        }
    }
}

fn sp() -> &'static mut Spell {
    &mut app().spell
}

fn is_eol(c: u16) -> bool {
    c == 13 || c == 10
}

fn is_ws(c: u16) -> bool {
    matches!(c, 0 | 9 | 10 | 13 | 0x20 | 0xA0 | 0x3000)
}

// ---- what is prose --------------------------------------------------------------------------------------

/// Where the unit starting at `base` ends, and whether it is skipped (a very long line of code).
/// Units end at line ends, so no word and no lexer construct is cut; a long paragraph of prose is cut
/// at a space instead.
fn unit_end(t: &[u16], base: usize, prose: bool) -> (usize, bool) {
    let len = t.len();
    let lim = base + CHUNK;
    if lim >= len {
        return (len, false);
    }
    let mut e = lim;
    while e > base && !is_eol(t[e - 1]) {
        e -= 1;
    }
    if e > base {
        return (e, false);
    }
    // one line longer than CHUNK: all of it, if it ends soon
    let stop = (lim + SLACK).min(len);
    let mut e = lim;
    while e < stop && !is_eol(t[e]) {
        e += 1;
    }
    if e < stop || e == len {
        while e < len && is_eol(t[e]) {
            e += 1;
        }
        return (e, false);
    }
    if prose {
        let mut c = lim;
        while c > base + 1 && !is_ws(t[c - 1]) {
            c -= 1;
        }
        return (if c > base + 1 { c } else { lim }, false);
    }
    while e < len && !is_eol(t[e]) {
        e += 1;
    }
    while e < len && is_eol(t[e]) {
        e += 1;
    }
    (e, true)
}

fn eq_ci(s: &[u16], w: &str) -> bool {
    s.len() == w.len() && s.iter().zip(w.bytes()).all(|(&c, b)| c < 128 && (c as u8).to_ascii_lowercase() == b)
}

fn alpha(c: u16) -> bool {
    c < 128 && (c as u8).is_ascii_alphabetic()
}

/// Elements whose text isn't prose.
const RAW: [&str; 6] = ["script", "style", "code", "pre", "kbd", "samp"];
/// Attributes whose value is.
const PROSE_ATTR: [&str; 5] = ["alt", "title", "placeholder", "aria-label", "aria-description"];

/// Copy the prose of HTML `t[base..e)` into `buf`: text, comments and the texts of alt/title
/// attributes. `hs` carries the state from unit to unit: mode (0 text, 1 tag, 2 comment, 3 raw
/// element), the open quote, whether the attribute being read is prose, and which raw element.
fn html_mask(t: &[u16], base: usize, e: usize, hs: &mut u16, buf: &mut [u16]) {
    let (mut mode, mut quote, mut keep, mut raw) = (*hs & 7, (*hs >> 3) & 3, *hs & 32 != 0, (*hs >> 6) & 15);
    let find = |from: usize, c: u16| (from..e).find(|&k| t[k] == c).unwrap_or(e);
    let mut i = base;
    while i < e {
        match mode {
            0 => {
                let j = find(i, b'<' as u16);
                buf[i - base..j - base].copy_from_slice(&t[i..j]);
                i = j;
                if i >= e {
                    break;
                }
                if t[i..e.min(i + 4)] == [0x3C, 0x21, 0x2D, 0x2D] {
                    mode = 2;
                    i += 4;
                    continue;
                }
                let close = t.get(i + 1) == Some(&(b'/' as u16));
                let ns = i + 1 + close as usize;
                if ns < t.len() && (alpha(t[ns]) || matches!(t[ns], 0x21 | 0x3F)) {
                    let mut j = ns;
                    while j < t.len() && (alpha(t[j]) || (j > ns && (t[j] < 128 && (t[j] as u8).is_ascii_digit() || t[j] == 0x2D))) {
                        j += 1;
                    }
                    raw = if close { 0 } else { RAW.iter().position(|n| eq_ci(&t[ns..j], n)).map_or(0, |k| k as u16 + 1) };
                    mode = 1;
                    quote = 0;
                    keep = false;
                    i = j.min(e);
                } else {
                    i += 1;
                }
            }
            1 => {
                let c = t[i];
                if quote != 0 {
                    let j = find(i, if quote == 1 { b'"' as u16 } else { b'\'' as u16 });
                    if keep {
                        buf[i - base..j - base].copy_from_slice(&t[i..j]);
                    }
                    i = j;
                    if i < e {
                        quote = 0;
                        keep = false;
                        i += 1;
                    }
                } else if c == b'>' as u16 {
                    mode = if raw != 0 { 3 } else { 0 };
                    i += 1;
                } else if c == b'"' as u16 || c == b'\'' as u16 {
                    quote = if c == b'"' as u16 { 1 } else { 2 };
                    i += 1;
                } else if alpha(c) {
                    let mut j = i;
                    while j < e && (alpha(t[j]) || matches!(t[j], 0x2D | 0x5F | 0x3A) || (t[j] < 128 && (t[j] as u8).is_ascii_digit())) {
                        j += 1;
                    }
                    keep = PROSE_ATTR.iter().any(|n| eq_ci(&t[i..j], n));
                    i = j;
                } else {
                    i += 1;
                }
            }
            2 => {
                let j = (i..e).find(|&k| t[k] == 0x2D && t[k..t.len().min(k + 3)] == [0x2D, 0x2D, 0x3E]);
                let to = j.unwrap_or(e);
                buf[i - base..to - base].copy_from_slice(&t[i..to]);
                match j {
                    Some(j) => {
                        mode = 0;
                        i = (j + 3).min(e);
                    }
                    None => i = e,
                }
            }
            _ => {
                // to the element's closing tag, which the text mode then reads
                let name = RAW[(raw as usize).clamp(1, RAW.len()) - 1];
                let j = (i..e).find(|&k| {
                    t[k] == 0x3C
                        && t.get(k + 1) == Some(&0x2F)
                        && k + 2 + name.len() <= t.len()
                        && eq_ci(&t[k + 2..k + 2 + name.len()], name)
                });
                match j {
                    Some(j) => {
                        mode = 0;
                        raw = 0;
                        i = j;
                    }
                    None => i = e,
                }
            }
        }
    }
    *hs = mode | (quote << 3) | ((keep as u16) << 5) | (raw << 6);
}

/// Copy the prose of `t[base..e)` into `buf` (which starts as spaces), by the colouring lexer's tokens.
fn lex_mask(lang: Lang, t: &[u16], base: usize, e: usize, st: &mut u32, buf: &mut [u16]) {
    // in Markdown everything is prose but code, markers and link targets; elsewhere only some tokens are
    let gaps = lang == Lang::Markdown;
    let mut last = base;
    let mut put = |a: usize, b: usize| {
        let (a, b) = (a.max(base), b.min(e));
        if a < b {
            buf[a - base..b - base].copy_from_slice(&t[a..b]);
        }
    };
    syntax::lex(lang, t, base, e, st, &mut |a, b, tk| {
        if gaps {
            put(last, a);
        }
        let ok = match lang {
            Lang::Markdown => matches!(tk, T::Heading | T::Emph) || (tk == T::Link && matches!(t[a], 0x5B | 0x21)),
            Lang::Css => tk == T::Comment,
            _ => matches!(tk, T::Comment | T::Str),
        };
        if ok {
            put(a, b);
        }
        last = last.max(b);
    });
    if gaps {
        put(last, e);
    }
}

/// The prose of `t[base..e)`, everything else blanked, same length (so positions carry over).
fn mask(lang: Lang, t: &[u16], base: usize, e: usize, st: &mut u32, hs: &mut u16) -> Vec<u16> {
    if lang == Lang::Plain {
        return t[base..e].to_vec();
    }
    let mut buf = vec![HOLE; e - base];
    if lang == Lang::Html {
        html_mask(t, base, e, hs, &mut buf);
    } else {
        lex_mask(lang, t, base, e, st, &mut buf);
    }
    let mut i = 0;
    while i < buf.len() {
        if buf[i] != HOLE {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < buf.len() && buf[j] == HOLE {
            j += 1;
        }
        blank(&mut buf[i..j]);
        i = j;
    }
    buf
}

// ---- Notepad's side -------------------------------------------------------------------------------------

/// Tab `i` has marks to draw.
pub fn shown(i: usize) -> bool {
    let s = sp();
    !s.marks.is_empty() && app().docs.get(i).is_some_and(|d| d.sid == s.sid)
}

/// Something Esc would dismiss: marks, a check under way, or its result.
pub fn active() -> bool {
    let s = sp();
    s.sid != 0 && !app().docs.is_empty() && cur_doc().sid == s.sid && (s.scan.is_some() || !s.marks.is_empty() || status().is_some())
}

fn doc_index() -> Option<usize> {
    let sid = sp().sid;
    app().docs.iter().position(|d| d.sid == sid)
}

fn alive() -> bool {
    let s = sp();
    !s.helper.is_null() && unsafe { IsWindow(s.helper) } != 0
}

fn repaint() {
    if let Some(h) = doc_index().and_then(live_edit) {
        unsafe { InvalidateRect(h, null(), 0) };
    }
    invalidate_tabs();
}

/// Hand the helper a request. It only queues it (a process can't call the spell checker from inside
/// another's SendMessage); the answer comes as a message of its own.
fn request(code: usize, data: &[u16]) -> bool {
    let s = sp();
    if !alive() {
        return false;
    }
    let cds = COPYDATASTRUCT { dwData: code, cbData: (data.len() * 2) as u32, lpData: data.as_ptr() as *mut c_void };
    let mut res = 0usize;
    unsafe {
        SendMessageTimeoutW(s.helper, WM_COPYDATA, app().hwnd as usize, &cds as *const _ as isize, SMTO_ABORTIFHUNG, 5000, &mut res) != 0
            && res == 1
    }
}

/// Let messages sent to this thread in (the helper's answers are), until `done` or `ms` have passed.
fn wait(ms: u64, done: impl Fn(&Spell) -> bool) -> bool {
    const PM_QS_SENDMESSAGE: u32 = QS_SENDMESSAGE << 16;
    let t0 = unsafe { GetTickCount64() };
    while !done(sp()) {
        if unsafe { GetTickCount64() } - t0 >= ms {
            return false;
        }
        unsafe {
            MsgWaitForMultipleObjects(0, null(), 0, 30, QS_SENDMESSAGE);
            let mut msg: MSG = zeroed();
            PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
        }
    }
    true
}

/// A request whose answer is wanted now (suggestions): it is in `reply` when this gives true.
fn ask(code: usize, data: &[u16]) -> bool {
    sp().got = false;
    request(code, data) && wait(3000, |s| s.got)
}

/// Carry the check on, once the message that is being handled is over.
fn go_on() {
    unsafe { PostMessageW(app().hwnd, WM_GO, 0, 0) };
}

fn bye() {
    let s = sp();
    if alive() {
        unsafe { PostMessageW(s.helper, WM_APP, SP_BYE, 0) };
    }
    s.helper = null_mut();
    s.pid = 0;
}

/// Forget the check: the marks, a scan under way and the helper.
pub fn clear() {
    let s = sp();
    if s.sid == 0 {
        return;
    }
    unsafe { KillTimer(app().hwnd, TIMER) };
    let h = doc_index().and_then(live_edit);
    s.sid = 0;
    s.marks = Vec::new();
    s.scan = None;
    s.done = false;
    s.more = false;
    s.err = false;
    s.waiting = false;
    s.stale = false;
    bye();
    if let Some(h) = h {
        unsafe { InvalidateRect(h, null(), 0) };
    }
    invalidate_tabs();
    heap_trim();
}

/// Tab `sid` is gone or its text was replaced as a whole.
pub fn forget(sid: u64) {
    if sp().sid == sid {
        clear();
    }
}

/// Check spelling: start a check, or step to the next mistake of the one that is current.
pub fn check() {
    if compat::build() < compat::WIN8 {
        report(false, "Windows spell checking requires Windows 8 or later.".into());
        return;
    }
    let a = app();
    if a.docs.is_empty() {
        return;
    }
    let s = sp();
    let d = cur_doc();
    if s.sid == d.sid {
        if s.scan.is_some() {
            return;
        }
        if s.done && s.rev == d.rev && !s.marks.is_empty() {
            walk();
            return;
        }
    }
    clear();
    s.sid = d.sid;
    s.scan = Some(Scan { next: 0, st: 0, hs: 0, jump: Some((d.rev, get_sel())), edited: false });
    invalidate_tabs();
    if alive() {
        go_on();
    } else {
        s.pid = helper::spell(a.hwnd).unwrap_or(0);
        if s.pid == 0 {
            fail();
        } else {
            // it says hello when it is ready; if it never does, the check ends as failed
            s.waiting = true;
            unsafe { SetTimer(a.hwnd, TIMER, 8000, None) };
        }
    }
}

fn fail() {
    let s = sp();
    unsafe { KillTimer(app().hwnd, TIMER) };
    s.scan = None;
    s.marks = Vec::new();
    s.done = false;
    s.err = true;
    s.waiting = false;
    s.stale = false;
    if !app().docs.is_empty()
        && let Some(i) = doc_index()
    {
        s.rev = app().docs[i].rev;
    }
    bye();
    repaint();
}

/// The line for the menu row: (text, good news?).
pub fn status() -> Option<(String, bool)> {
    let a = app();
    let s = sp();
    if a.docs.is_empty() || s.sid == 0 || cur_doc().sid != s.sid {
        return None;
    }
    let d = cur_doc();
    if let Some(sc) = &s.scan {
        let len = doc_text(a.cur).map_or(0, |t| t.len).max(1);
        return Some((format!("Checking spelling\u{2026} {}%", (sc.next.min(len) * 100 / len).min(99)), true));
    }
    if s.err {
        return (s.rev == d.rev).then(|| {
            (
                if s.langs.is_empty() {
                    "No spelling dictionary: add one in Windows Settings > Time & language".to_string()
                } else {
                    "The spell checker didn't answer".to_string()
                },
                false,
            )
        });
    }
    if !s.done {
        return None;
    }
    let lang = if s.langs.is_empty() { String::new() } else { format!(" \u{00B7} {}", s.langs) };
    match s.marks.len() {
        0 => (s.rev == d.rev).then(|| (format!("No spelling mistakes{lang}"), true)),
        1 => Some((format!("1 spelling mistake{lang}"), false)),
        n => Some((format!("{n}{} spelling mistakes{lang}", if s.more { "+" } else { "" }), false)),
    }
}

pub fn probe(k: usize) -> isize {
    let s = sp();
    match k {
        0 if s.scan.is_some() => -1,
        0 => s.marks.len() as isize,
        k => s.marks.get(k - 1).map_or(-1, |m| m.at as isize | ((m.len as isize) << 32)),
    }
}

/// A WM_COPYDATA for the spell check (from the helper)? Then it is handled here.
pub fn on_copydata(from: HWND, cds: &COPYDATASTRUCT) -> bool {
    if !(SP_HELLO..=SP_BYE).contains(&cds.dwData) {
        return false;
    }
    let s = sp();
    let data: &[u16] = if cds.cbData >= 2 && !cds.lpData.is_null() {
        unsafe { core::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2) }
    } else {
        &[]
    };
    match cds.dwData {
        SP_HELLO => {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(from, &mut pid) };
            if pid == 0 || pid != s.pid {
                return true;
            }
            s.helper = from;
            s.langs = String::from_utf16_lossy(data);
            s.waiting = false;
            for w in &s.ignored {
                request(SP_IGNORE, w);
            }
            go_on();
        }
        SP_MARKS if from == s.helper && s.scan.is_some() && s.waiting => {
            s.waiting = false;
            if !core::mem::take(&mut s.stale) {
                for m in data.as_chunks::<3>().0 {
                    if s.marks.len() >= MAX_MARKS {
                        s.more = true;
                        break;
                    }
                    s.marks.push(Mark { at: (s.base + m[0] as usize) as u32, len: m[1], kind: m[2] });
                }
                if !data.is_empty() {
                    repaint();
                }
            }
            go_on();
        }
        SP_WORDS if from == s.helper => {
            s.reply.clear();
            s.reply.extend_from_slice(data);
            s.got = true;
        }
        _ => {}
    }
    true
}

/// The check moves on: the helper is ready or has answered (`posted`), or it has taken too long (the
/// timer itself).
pub fn tick(posted: bool) {
    let a = app();
    let s = sp();
    if s.scan.is_none() {
        unsafe { KillTimer(a.hwnd, TIMER) };
        return;
    }
    if s.waiting {
        if !posted {
            fail();
        }
        return;
    }
    unsafe { KillTimer(a.hwnd, TIMER) };
    if !alive() || s.langs.is_empty() {
        fail();
        return;
    }
    let Some(i) = doc_index() else {
        clear();
        return;
    };
    let t0 = unsafe { GetTickCount64() };
    loop {
        match unit(i) {
            // the helper has it: its answer carries on from here
            Step::Sent => {
                s.waiting = true;
                unsafe { SetTimer(a.hwnd, TIMER, 8000, None) };
                break;
            }
            // nothing to check in that piece
            Step::Skipped => {
                if unsafe { GetTickCount64() } - t0 >= 20 {
                    go_on();
                    break;
                }
            }
            Step::End => {
                finish(i);
                return;
            }
            Step::Failed => {
                fail();
                return;
            }
        }
    }
    invalidate_tabs();
}

enum Step {
    Sent,
    Skipped,
    End,
    Failed,
}

/// Send the next piece of tab `i`.
fn unit(i: usize) -> Step {
    let lang = syntax::lang_of(i);
    let s = sp();
    let prose = matches!(lang, Lang::Plain | Lang::Markdown);
    let (buf, base) = {
        let Some(t) = doc_text(i) else { return Step::Failed };
        let txt = t.s();
        let Some(sc) = s.scan.as_mut() else { return Step::Failed };
        let base = sc.next;
        if base >= txt.len() || s.more {
            return Step::End;
        }
        let (e, skip) = unit_end(txt, base, prose);
        sc.next = e;
        let buf = if skip {
            // keep the lexer's place
            if lang != Lang::Html {
                syntax::lex(lang, txt, base, e, &mut sc.st, &mut |_, _, _| {});
            }
            Vec::new()
        } else {
            mask(lang, txt, base, e, &mut sc.st, &mut sc.hs)
        };
        (buf, base)
    };
    if !buf.iter().any(|&c| !is_ws(c) && c != BAR) {
        return Step::Skipped;
    }
    s.base = base;
    s.stale = false;
    if request(SP_CHECK, &buf) { Step::Sent } else { Step::Failed }
}

fn finish(i: usize) {
    let a = app();
    let s = sp();
    let Some(sc) = s.scan.take() else { return };
    let d = &a.docs[i];
    s.done = true;
    s.err = false;
    // typed in while it ran: the next check starts again
    s.rev = if sc.edited { d.rev.wrapping_sub(1) } else { d.rev };
    if s.marks.is_empty() {
        bye();
    }
    s.marks.shrink_to_fit();
    repaint();
    let here = i == a.cur && sc.jump == Some((d.rev, get_sel()));
    if here && !s.marks.is_empty() && unsafe { GetForegroundWindow() == a.hwnd && GetFocus() == a.edit } {
        walk();
    }
}

/// The document was edited: `del` characters at `pos` became `ins`. Marks after the edit move with
/// the text; a mark the edit touched is dropped, since its word is no longer the word that was checked.
pub fn edited(pos: usize, del: usize, ins: &[u16]) {
    let a = app();
    let s = sp();
    if s.sid == 0 || a.cur >= a.docs.len() || a.docs[a.cur].sid != s.sid {
        return;
    }
    let d = ins.len() as isize - del as isize;
    if let Some(sc) = &mut s.scan {
        sc.jump = None;
        sc.edited = true;
        if s.waiting {
            // the piece that is out: before it the answer still fits (it moves along), in it it doesn't
            if pos + del <= s.base {
                s.base = (s.base as isize + d) as usize;
            } else if pos < sc.next {
                s.stale = true;
            }
        }
        if pos < sc.next {
            sc.next = if pos + del <= sc.next { (sc.next as isize + d) as usize } else { pos + ins.len() };
        }
    }
    if s.marks.is_empty() {
        return;
    }
    let joins = |c: u16| is_word(c) || matches!(c, 0x27 | 0x2019 | 0x2D);
    let n0 = s.marks.len();
    s.marks.retain_mut(|m| {
        let (p, q) = (m.at as usize, m.at as usize + m.len as usize);
        if q < pos || (q == pos && ins.first().is_some_and(|&c| !joins(c))) {
            return true;
        }
        if p > pos + del || (p == pos + del && ins.last().is_some_and(|&c| !joins(c))) {
            m.at = (p as isize + d) as u32;
            return true;
        }
        false
    });
    if s.marks.len() != n0 {
        if s.marks.is_empty() && s.scan.is_none() {
            // the last one is fixed
            s.done = false;
            s.sid = 0;
            bye();
        }
        invalidate_tabs();
    }
}

// ---- squiggles ------------------------------------------------------------------------------------------

/// Underline the marks in pane `h`, for client rows y0..y1 of `dc`.
pub fn draw(dc: HDC, h: HWND, y0: i32, y1: i32) {
    let a = app();
    let s = sp();
    if s.marks.is_empty() || a.cur >= a.docs.len() || a.docs[a.cur].sid != s.sid {
        return;
    }
    underline(dc, h, y0, y1, &s.marks);
}

pub(crate) fn underline(dc: HDC, h: HWND, y0: i32, y1: i32, marks: &[Mark]) {
    let a = app();
    underline_with(dc, h, y0, y1, marks, WaveStyle { font: a.font, line_h: a.line_h, dpi: a.dpi, color: pal().bad });
}

pub(crate) struct WaveStyle {
    pub font: HFONT,
    pub line_h: i32,
    pub dpi: u32,
    pub color: COLORREF,
}

pub(crate) fn underline_with(dc: HDC, h: HWND, y0: i32, y1: i32, marks: &[Mark], a: WaveStyle) {
    unsafe {
        let lh = a.line_h.max(1);
        let first = sm(h, EM_GETFIRSTVISIBLELINE, 0, 0) as usize;
        let mut fr: RECT = zeroed();
        sm(h, EM_GETRECT, 0, &mut fr as *mut RECT as isize);
        let r0 = ((y0 - fr.top).max(0) / lh) as usize;
        let r1 = (((y1 - fr.top).max(0) + lh - 1) / lh) as usize;
        let lo = sm(h, EM_LINEINDEX, first + r0, 0);
        if lo < 0 {
            return;
        }
        let hi = sm(h, EM_LINEINDEX, first + r1, 0);
        let hi = if hi < 0 { usize::MAX } else { hi as usize };
        let k = marks.partition_point(|m| ((m.at as usize) + m.len as usize) < lo as usize);
        if k >= marks.len() || marks[k].at as usize >= hi {
            return;
        }
        let t = Text::get(h);
        let txt = t.s();
        let saved = SaveDC(dc);
        IntersectClipRect(dc, fr.left, fr.top.max(y0), fr.right, fr.bottom.min(y1));
        SelectObject(dc, a.font as HGDIOBJ);
        // one device pixel per 96 dpi: a 2-pixel wave at 100%, thicker and taller as the screen scales
        let u = ((a.dpi as i32 + 48) / 96).max(1);
        let pen = CreatePen(PS_SOLID, u, a.color);
        let hint = if marks.iter().any(|m| m.kind == u16::MAX) { CreatePen(PS_SOLID, u, pal().accent) } else { null_mut() };
        let old = SelectObject(dc, pen as HGDIOBJ);
        let pos = |q: usize| {
            let pt = sm(h, EM_POSFROMCHAR, q, 0);
            (pt != -1).then_some(((pt & 0xFFFF) as i16 as i32, ((pt >> 16) & 0xFFFF) as i16 as i32))
        };
        let ext = |p: usize, q: usize| {
            let mut sz: SIZE = zeroed();
            GetTextExtentPoint32W(dc, txt[p..].as_ptr(), (q - p) as i32, &mut sz);
            sz.cx
        };
        let mut pts: Vec<POINT> = Vec::new();
        for m in &marks[k..] {
            let (p, q) = (m.at as usize, m.at as usize + m.len as usize);
            if p >= hi || q > txt.len() {
                break;
            }
            let Some((mut x, mut y)) = pos(p) else { continue };
            // a word that starts a wrapped row is reported at the end of the row above
            if let Some((x1, y1)) = pos(p + 1)
                && y1 != y
            {
                (x, y) = (x1 - ext(p, p + 1), y1);
            }
            if y + lh <= y0 || y >= y1 {
                continue;
            }
            let x1 = x + ext(p, q);
            let yb = y + lh - u - 1;
            pts.clear();
            let mut cx = x;
            let mut up = false;
            while cx < x1 {
                pts.push(POINT { x: cx, y: if up { yb - 2 * u } else { yb } });
                cx += 2 * u;
                up = !up;
            }
            pts.push(POINT { x: x1, y: if up { yb - 2 * u } else { yb } });
            if pts.len() >= 2 {
                if m.kind == u16::MAX {
                    SelectObject(dc, hint as HGDIOBJ);
                }
                Polyline(dc, pts.as_ptr(), pts.len() as i32);
                if m.kind == u16::MAX {
                    SelectObject(dc, pen as HGDIOBJ);
                }
            }
        }
        SelectObject(dc, old);
        DeleteObject(pen as HGDIOBJ);
        if !hint.is_null() {
            DeleteObject(hint as HGDIOBJ);
        }
        RestoreDC(dc, saved);
    }
}

// ---- the suggestions menu -----------------------------------------------------------------------------

/// The mark the caret or the selection is in.
fn mark_at(p: usize, q: usize) -> Option<usize> {
    let s = sp();
    let k = s.marks.partition_point(|m| ((m.at as usize) + m.len as usize) < p);
    (k < s.marks.len() && (s.marks[k].at as usize) <= q).then_some(k)
}

fn word_of(k: usize) -> Vec<u16> {
    let a = app();
    let m = sp().marks[k];
    let t = Text::get(a.edit);
    let s = t.s();
    let (p, q) = (m.at as usize, m.at as usize + m.len as usize);
    if q <= s.len() { s[p..q].to_vec() } else { Vec::new() }
}

/// The helper, started again if it left while the marks stayed (it waits to hear from it).
fn ensure() -> bool {
    if alive() {
        return true;
    }
    let s = sp();
    s.helper = null_mut();
    s.pid = helper::spell(app().hwnd).unwrap_or(0);
    s.pid != 0 && wait(6000, |s| !s.helper.is_null()) && alive()
}

/// What the menu offers for a mark.
pub struct Offer {
    k: usize,
    word: Vec<u16>,
    sugg: Vec<Vec<u16>>,
}

/// The caret (or a right-click at character `at`) is on a misspelt word: select it and put its
/// suggestions at the top of menu `m`.
pub fn menu(m: HMENU, at: Option<usize>) -> Option<Offer> {
    let a = app();
    let s = sp();
    if s.marks.is_empty() || a.docs.is_empty() || cur_doc().sid != s.sid {
        return None;
    }
    let (ss, se) = get_sel();
    let k = match at {
        Some(i) => mark_at(i, i)?,
        None => mark_at(ss, se)?,
    };
    let mk = s.marks[k];
    let word = word_of(k);
    if word.is_empty() {
        return None;
    }
    set_sel(mk.at as usize, mk.at as usize + mk.len as usize);
    let mut sugg: Vec<Vec<u16>> = Vec::new();
    if mk.kind != K_REPEAT && ensure() && ask(SP_SUGGEST, &word) {
        sugg = sp().reply.split(|&c| c == 0).filter(|w| !w.is_empty()).take(MAX_SUG).map(|w| w.to_vec()).collect();
    }
    unsafe {
        let mut n = 0u32;
        let mut ins = |id: u16, text: &str, flags: u32| {
            InsertMenuW(m, n, MF_BYPOSITION | MF_STRING | flags, id as usize, w(text).as_ptr());
            n += 1;
        };
        if mk.kind == K_REPEAT {
            ins(ID_DELETE, "&Delete repeated word", 0);
        } else if sugg.is_empty() {
            ins(0, "(no suggestions)", MF_GRAYED);
        } else {
            for (i, sg) in sugg.iter().enumerate() {
                // '&' would underline the next letter
                ins(ID_SUG0 + i as u16, &String::from_utf16_lossy(sg).replace('&', "&&"), 0);
            }
            // the first suggestion is what Enter picks
            SetMenuDefaultItem(m, 0, 1);
        }
        InsertMenuW(m, n, MF_BYPOSITION | MF_SEPARATOR, 0, null());
        n += 1;
        let mut ins = |id: u16, text: &str| {
            InsertMenuW(m, n, MF_BYPOSITION | MF_STRING, id as usize, w(text).as_ptr());
            n += 1;
        };
        ins(ID_IGNORE, "&Ignore all");
        if mk.kind != K_REPEAT {
            ins(ID_ADD, "Add to &dictionary");
        }
        ins(ID_HIDE, "&Hide spelling marks\tEsc");
        InsertMenuW(m, n, MF_BYPOSITION | MF_SEPARATOR, 0, null());
    }
    Some(Offer { k, word, sugg })
}

/// Drop every mark on `word` (the one at `k` whatever its text).
fn drop_word(k: usize, word: &[u16]) {
    let a = app();
    let s = sp();
    let keep: Vec<bool> = {
        let t = Text::get(a.edit);
        let txt = t.s();
        s.marks
            .iter()
            .enumerate()
            .map(|(j, m)| {
                let (p, q) = (m.at as usize, m.at as usize + m.len as usize);
                j != k && !(q <= txt.len() && txt[p..q] == *word)
            })
            .collect()
    };
    let mut it = keep.iter();
    s.marks.retain(|_| *it.next().unwrap_or(&true));
    if s.marks.is_empty() {
        clear();
    } else {
        repaint();
    }
}

/// A command of the suggestions menu. True if it was one.
pub fn command(o: &Offer, cmd: u16) -> bool {
    let s = sp();
    if o.k >= s.marks.len() {
        return false;
    }
    let mk = s.marks[o.k];
    let (p, q) = (mk.at as usize, mk.at as usize + mk.len as usize);
    match cmd {
        _ if (ID_SUG0..ID_SUG0 + MAX_SUG as u16).contains(&cmd) => {
            let Some(sg) = o.sugg.get((cmd - ID_SUG0) as usize) else { return true };
            set_sel(p, q);
            replace_sel(sg);
            // a word from the dictionary: the marks are still complete
            if sp().sid != 0 {
                sp().rev = cur_doc().rev;
            }
        }
        ID_DELETE => {
            // with the space before it
            let from = {
                let t = Text::get(app().edit);
                if p > 0 && t.s().get(p - 1) == Some(&SP) { p - 1 } else { p }
            };
            set_sel(from, q);
            replace_sel(&[]);
            if sp().sid != 0 {
                sp().rev = cur_doc().rev;
            }
        }
        ID_IGNORE | ID_ADD => {
            if mk.kind != K_REPEAT && ensure() {
                request(if cmd == ID_ADD { SP_ADD } else { SP_IGNORE }, &o.word);
                if cmd == ID_IGNORE && !s.ignored.contains(&o.word) {
                    s.ignored.push(o.word.clone());
                }
            }
            drop_word(o.k, &o.word);
            let (_, e) = get_sel();
            set_sel(e, e);
        }
        ID_HIDE => clear(),
        _ => return false,
    }
    true
}

/// Go to the next mistake after the caret (round to the first) and offer its fixes; a fix moves on to
/// the one after.
fn walk() {
    let a = app();
    loop {
        let s = sp();
        if s.marks.is_empty() || a.docs.is_empty() || cur_doc().sid != s.sid {
            return;
        }
        let (ss, se) = get_sel();
        // a mark that is selected already is the one just visited
        let from = if ss != se && mark_at(ss, se).is_some_and(|k| s.marks[k].at as usize == ss) { se + 1 } else { ss };
        let k = s.marks.partition_point(|m| (m.at as usize) < from);
        let k = if k >= s.marks.len() { 0 } else { k };
        let m = s.marks[k];
        let (p, q) = (m.at as usize, m.at as usize + m.len as usize);
        // on screen, a third of the way down
        let h = a.edit;
        let lh = a.line_h.max(1);
        let line = sm(h, EM_LINEFROMCHAR, p, 0);
        let first = sm(h, EM_GETFIRSTVISIBLELINE, 0, 0);
        let mut r: RECT = unsafe { zeroed() };
        unsafe { GetClientRect(h, &mut r) };
        let rows = (r.bottom / lh).max(1) as isize;
        if line < first || line >= first + rows - 1 {
            sm(h, EM_LINESCROLL, 0, line - first - rows / 3);
        }
        set_sel(p, q);
        sm(h, EM_SCROLLCARET, 0, 0);
        unsafe { UpdateWindow(h) };
        if !context_menu(-1) {
            return;
        }
    }
}

// ---- the helper: Windows' spell checker ---------------------------------------------------------------

pub mod engine {
    use super::*;

    type Hr = i32;
    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);
    const CLSID_FACTORY: Guid = Guid(0x7ab36653, 0x1796, 0x484b, [0xbd, 0xfa, 0xe7, 0x4f, 0x1d, 0xb7, 0xc1, 0xdc]);
    const IID_FACTORY: Guid = Guid(0x8e018a9d, 0x2415, 0x4677, [0xbf, 0x08, 0x79, 0x4e, 0xa6, 0x1f, 0x94, 0xbb]);

    type StrOut = unsafe extern "system" fn(*mut c_void, PCWSTR, *mut *mut c_void) -> Hr;
    type StrIn = unsafe extern "system" fn(*mut c_void, PCWSTR) -> Hr;
    type GetU32 = unsafe extern "system" fn(*mut c_void, *mut u32) -> Hr;

    /// Call slot `n` of a COM object's vtable.
    unsafe fn slot<F: Copy>(obj: *mut c_void, n: usize) -> F {
        unsafe {
            let vtbl = *(obj as *const *const usize);
            core::mem::transmute_copy(&*vtbl.add(n))
        }
    }

    unsafe fn release(obj: *mut c_void) {
        if !obj.is_null() {
            let f: unsafe extern "system" fn(*mut c_void) -> u32 = unsafe { slot(obj, 2) };
            unsafe { f(obj) };
        }
    }

    const LATIN: u8 = 0;
    const OTHER: u8 = 255;

    fn script_of(c: u16) -> u8 {
        match c {
            0x41..=0x5A | 0x61..=0x7A | 0xC0..=0x24F | 0x1E00..=0x1EFF => LATIN,
            0x370..=0x3FF | 0x1F00..=0x1FFF => 1,
            0x400..=0x52F => 2,
            0x530..=0x58F => 3,
            0x590..=0x5FF => 4,
            0x600..=0x6FF | 0x750..=0x77F => 5,
            0x900..=0x97F => 6,
            0xE00..=0xE7F => 7,
            _ => OTHER,
        }
    }

    fn script_of_tag(tag: &str) -> u8 {
        let t = tag.to_ascii_lowercase();
        if t.contains("-latn") {
            return LATIN;
        }
        if t.contains("-cyrl") {
            return 2;
        }
        match t.split('-').next().unwrap_or("") {
            "el" => 1,
            "ru" | "uk" | "bg" | "be" | "mk" | "sr" | "kk" | "ky" | "mn" | "tg" => 2,
            "hy" => 3,
            "he" => 4,
            "ar" | "fa" | "ur" | "ps" => 5,
            "hi" | "mr" | "ne" => 6,
            "th" => 7,
            _ => LATIN,
        }
    }

    fn letter(c: u16) -> bool {
        unsafe { IsCharAlphaW(c) != 0 }
    }

    fn digit(c: u16) -> bool {
        c < 128 && (c as u8).is_ascii_digit()
    }

    fn alnum(c: u16) -> bool {
        digit(c) || letter(c)
    }

    fn upper(c: u16) -> bool {
        unsafe { IsCharUpperW(c) != 0 }
    }

    fn lower(c: u16) -> bool {
        letter(c) && !upper(c)
    }

    fn has(w: &[u16], pat: &str) -> bool {
        let p: Vec<u16> = pat.encode_utf16().collect();
        w.windows(p.len()).any(|x| x == p)
    }

    /// Is this run of non-blanks ordinary writing? Not a link, a path, an address, an option, a tag, a
    /// call, a key=value, an identifier or a number.
    fn wordlike(w: &[u16]) -> bool {
        let n = w.len();
        if n > 64 {
            return false;
        }
        let at = |i: usize| if i < n { w[i] } else { 0 };
        let c = |ch: u8| ch as u16;
        if has(w, "://") || w.contains(&c(b'\\')) || (n > 4 && eq_ci(&w[..4], "www.")) {
            return false;
        }
        let lead = match w[0] as u8 as char {
            _ if w[0] >= 128 => false,
            '/' | '#' | '$' | '%' | '.' | '<' | '&' | '@' => alnum(at(1)) || (w[0] == c(b'<') && at(1) == c(b'/')),
            '~' => at(1) == c(b'/'),
            '-' => letter(at(1)) || (at(1) == c(b'-') && letter(at(2))),
            _ => false,
        };
        if lead || w.iter().filter(|&&x| x == c(b'/')).count() >= 2 {
            return false;
        }
        for i in 1..n.saturating_sub(1) {
            let (a, b) = (alnum(w[i - 1]), alnum(w[i + 1]));
            match w[i] as u8 as char {
                _ if w[i] >= 128 => {}
                '.' | ':' | '=' | '@' | '_' if a && b => return false,
                '(' | '[' | '{' if a => return false,
                _ => {}
            }
        }
        // the word itself, without the punctuation around it
        let (mut p, mut q) = (0, n);
        while p < q && !alnum(w[p]) {
            p += 1;
        }
        while q > p && !alnum(w[q - 1]) {
            q -= 1;
        }
        let core = &w[p..q];
        if core.iter().any(|&x| digit(x) || x == c(b'_')) {
            return false;
        }
        // camelCase and PascalCase are names
        !core.windows(2).any(|x| lower(x[0]) && upper(x[1]))
    }

    /// Blank what isn't prose in `t`, in place: whole runs that aren't `wordlike`, and ALL-CAPS words.
    pub fn filter(t: &mut [u16]) {
        let n = t.len();
        let mut i = 0;
        while i < n {
            if is_ws(t[i]) {
                if t[i] == 0 {
                    t[i] = SP; // the text ends at a NUL for the checker
                }
                i += 1;
                continue;
            }
            let mut j = i;
            while j < n && !is_ws(t[j]) {
                j += 1;
            }
            if !wordlike(&t[i..j]) {
                blank(&mut t[i..j]);
            } else {
                let mut p = i;
                while p < j {
                    if !letter(t[p]) {
                        p += 1;
                        continue;
                    }
                    let mut q = p;
                    while q < j && letter(t[q]) {
                        q += 1;
                    }
                    if q - p >= 2 && t[p..q].iter().all(|&x| upper(x)) {
                        blank(&mut t[p..q]);
                    }
                    p = q;
                }
            }
            i = j;
        }
    }

    /// Blank the words of `t` that aren't in script `sc`. True if a word is left.
    fn only_script(t: &mut [u16], sc: u8) -> bool {
        let n = t.len();
        let mut any = false;
        let mut i = 0;
        while i < n {
            if !letter(t[i]) {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < n && (letter(t[j]) || (matches!(t[j], 0x27 | 0x2019) && j + 1 < n && letter(t[j + 1]))) {
                j += 1;
            }
            if script_of(t[i]) == sc {
                any = true;
            } else {
                blank(&mut t[i..j]);
            }
            i = j;
        }
        any
    }

    struct Checker {
        p: *mut c_void,
        script: u8,
        tag: String,
    }

    pub struct Engine {
        list: Vec<Checker>,
        free: Option<unsafe extern "system" fn(*mut c_void)>,
    }

    /// The languages you write in: the keyboards', then the regional format's, then the display
    /// language's.
    fn candidates() -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        let mut push = |s: String| {
            if !s.is_empty() && !v.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                v.push(s);
            }
        };
        let mut buf = [0u16; 85];
        let mut name = |lcid: u32| unsafe {
            let n = LCIDToLocaleName(lcid, buf.as_mut_ptr(), 85, 0);
            if n > 1 { String::from_utf16_lossy(&buf[..n as usize - 1]) } else { String::new() }
        };
        unsafe {
            push(name((GetKeyboardLayout(0) as usize & 0xFFFF) as u32));
            let mut hk = [null_mut(); 16];
            let n = GetKeyboardLayoutList(16, hk.as_mut_ptr());
            for h in &hk[..(n.max(0) as usize).min(16)] {
                push(name((*h as usize & 0xFFFF) as u32));
            }
            let mut b = [0u16; 85];
            let n = GetUserDefaultLocaleName(b.as_mut_ptr(), 85);
            if n > 1 {
                push(String::from_utf16_lossy(&b[..n as usize - 1]));
            }
            let (mut num, mut size) = (0u32, 0u32);
            GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut num, null_mut(), &mut size);
            let mut m = vec![0u16; size as usize];
            if size > 0 && GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut num, m.as_mut_ptr(), &mut size) != 0 {
                for s in m.split(|&c| c == 0).filter(|s| !s.is_empty()) {
                    push(String::from_utf16_lossy(s));
                }
            }
        }
        v
    }

    impl Engine {
        pub fn new() -> Option<Engine> {
            unsafe {
                let co_init: unsafe extern "system" fn(*const c_void, u32) -> Hr = transmute(sys_proc("ole32.dll", b"CoInitializeEx\0")?);
                let create: unsafe extern "system" fn(*const Guid, *mut c_void, u32, *const Guid, *mut *mut c_void) -> Hr =
                    transmute(sys_proc("ole32.dll", b"CoCreateInstance\0")?);
                let free = sys_proc("ole32.dll", b"CoTaskMemFree\0").map(|f| transmute(f));
                co_init(null(), 2); // COINIT_APARTMENTTHREADED
                let mut f = null_mut();
                if create(&CLSID_FACTORY, null_mut(), 1, &IID_FACTORY, &mut f) < 0 || f.is_null() {
                    return None;
                }
                let supported: unsafe extern "system" fn(*mut c_void, PCWSTR, *mut BOOL) -> Hr = slot(f, 4);
                let make: StrOut = slot(f, 5);
                let mut list: Vec<Checker> = Vec::new();
                let add = |tag: &str, list: &mut Vec<Checker>| {
                    let z = w(tag);
                    let mut ok: BOOL = 0;
                    let mut p = null_mut();
                    if list.len() < 4
                        && !list.iter().any(|c| c.tag.eq_ignore_ascii_case(tag))
                        && supported(f, z.as_ptr(), &mut ok) >= 0
                        && ok != 0
                        && make(f, z.as_ptr(), &mut p) >= 0
                        && !p.is_null()
                    {
                        list.push(Checker { p, script: script_of_tag(tag), tag: tag.to_string() });
                    }
                };
                for tag in candidates() {
                    add(&tag, &mut list);
                }
                if list.is_empty() {
                    add("en-US", &mut list);
                    add("en-GB", &mut list);
                }
                release(f);
                Some(Engine { list, free })
            }
        }

        pub fn langs(&self) -> String {
            self.list.iter().map(|c| c.tag.as_str()).collect::<Vec<_>>().join(", ")
        }

        /// What checker `p` finds in NUL-terminated `z`: (start, length, corrective action).
        unsafe fn errors(&self, p: *mut c_void, z: &[u16]) -> Vec<(u32, u32, u32)> {
            let mut v = Vec::new();
            unsafe {
                let check: StrOut = slot(p, 4);
                let mut en = null_mut();
                if check(p, z.as_ptr(), &mut en) < 0 || en.is_null() {
                    return v;
                }
                let next: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hr = slot(en, 3);
                loop {
                    let mut e = null_mut();
                    if next(en, &mut e) != 0 || e.is_null() {
                        break;
                    }
                    let (gs, gl, ga): (GetU32, GetU32, GetU32) = (slot(e, 3), slot(e, 4), slot(e, 5));
                    let (mut s, mut l, mut a) = (0u32, 0u32, 0u32);
                    gs(e, &mut s);
                    gl(e, &mut l);
                    ga(e, &mut a);
                    release(e);
                    // a word repeated across a line break is a list, not a slip
                    let wrapped = a == K_REPEAT as u32 && z[..s as usize].iter().rev().take_while(|&&c| is_ws(c)).any(|&c| is_eol(c));
                    if l > 0 && a != 0 && !wrapped {
                        v.push((s, l, a));
                    }
                }
                release(en);
            }
            v
        }

        /// The misspelt words of `text` (which is filtered in place): a word counts when every
        /// dictionary of its script rejects it, and words in a script without one aren't judged.
        pub fn check(&self, text: &mut [u16]) -> Vec<(u32, u32, u32)> {
            filter(text);
            let mut scripts: Vec<u8> = self.list.iter().map(|c| c.script).collect();
            scripts.sort_unstable();
            scripts.dedup();
            let mut out = Vec::new();
            let mut view: Vec<u16> = Vec::with_capacity(text.len() + 1);
            for sc in scripts {
                view.clear();
                view.extend_from_slice(text);
                if !only_script(&mut view, sc) {
                    continue;
                }
                view.push(0);
                let mut acc: Option<Vec<(u32, u32, u32)>> = None;
                for c in self.list.iter().filter(|c| c.script == sc) {
                    let e = unsafe { self.errors(c.p, &view) };
                    acc = Some(match acc {
                        None => e,
                        Some(a) => a.into_iter().filter(|x| e.iter().any(|y| y.0 < x.0 + x.1 && x.0 < y.0 + y.1)).collect(),
                    });
                }
                out.extend(acc.unwrap_or_default());
            }
            out.sort_unstable();
            out
        }

        fn for_word(&self, word: &[u16]) -> impl Iterator<Item = &Checker> {
            let sc = word.iter().find(|&&c| letter(c)).map_or(LATIN, |&c| script_of(c));
            self.list.iter().filter(move |c| c.script == sc)
        }

        pub fn suggest(&self, word: &[u16]) -> Vec<Vec<u16>> {
            let z = zt(word);
            let mut out: Vec<Vec<u16>> = Vec::new();
            for c in self.for_word(word) {
                unsafe {
                    let sug: StrOut = slot(c.p, 5);
                    let mut en = null_mut();
                    if sug(c.p, z.as_ptr(), &mut en) < 0 || en.is_null() {
                        continue;
                    }
                    let next: unsafe extern "system" fn(*mut c_void, u32, *mut PWSTR, *mut u32) -> Hr = slot(en, 3);
                    loop {
                        let mut p: PWSTR = null_mut();
                        let mut got = 0u32;
                        if next(en, 1, &mut p, &mut got) != 0 || got == 0 || p.is_null() {
                            break;
                        }
                        let s = core::slice::from_raw_parts(p, wlen(p)).to_vec();
                        if let Some(free) = self.free {
                            free(p as *mut c_void);
                        }
                        if !s.is_empty() && s != word && !out.contains(&s) && out.len() < MAX_SUG {
                            out.push(s);
                        }
                    }
                    release(en);
                }
            }
            out
        }

        /// ISpellChecker::Add (the user's dictionary, kept by Windows) or ::Ignore (this session).
        pub fn learn(&self, word: &[u16], add: bool) {
            let z = zt(word);
            for c in self.for_word(word) {
                unsafe {
                    let f: StrIn = slot(c.p, if add { 6 } else { 7 });
                    f(c.p, z.as_ptr());
                }
            }
        }
    }

    /// The helper's state: the checkers, who is asking, when it last did, and the requests waiting to
    /// be answered. The spell checker can't be called from inside the owner's SendMessage (COM refuses
    /// outgoing calls there), so each request is queued and answered from the message loop.
    struct Serve {
        engine: Engine,
        owner: HWND,
        last: u64,
        queue: Vec<(usize, Vec<u16>)>,
    }
    static mut SERVE: *mut Serve = null_mut();

    fn send(to: HWND, from: HWND, code: usize, data: &[u16]) {
        let cds = COPYDATASTRUCT { dwData: code, cbData: (data.len() * 2) as u32, lpData: data.as_ptr() as *mut c_void };
        let mut res = 0usize;
        unsafe { SendMessageTimeoutW(to, WM_COPYDATA, from as usize, &cds as *const _ as isize, SMTO_ABORTIFHUNG, 5000, &mut res) };
    }

    unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match m {
                WM_COPYDATA if !SERVE.is_null() && wp as HWND == (*SERVE).owner => {
                    let cds = &*(lp as *const COPYDATASTRUCT);
                    let data: Vec<u16> = if cds.cbData >= 2 && !cds.lpData.is_null() {
                        core::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2).to_vec()
                    } else {
                        Vec::new()
                    };
                    (*SERVE).queue.push((cds.dwData, data));
                    PostMessageW(h, WM_APP, 0, 0);
                    1
                }
                WM_APP if wp == SP_BYE => {
                    PostQuitMessage(0);
                    0
                }
                WM_APP if !SERVE.is_null() => {
                    let sv = &mut *SERVE;
                    if sv.queue.is_empty() {
                        return 0;
                    }
                    let (code, mut data) = sv.queue.remove(0);
                    sv.last = GetTickCount64();
                    let (eng, owner) = (&sv.engine, sv.owner);
                    match code {
                        SP_CHECK => {
                            let mut out: Vec<u16> = Vec::new();
                            for (s, l, a) in eng.check(&mut data) {
                                if s <= u16::MAX as u32 && l <= u16::MAX as u32 {
                                    out.extend_from_slice(&[s as u16, l as u16, a as u16]);
                                }
                            }
                            send(owner, h, SP_MARKS, &out);
                        }
                        SP_SUGGEST => {
                            let mut out: Vec<u16> = Vec::new();
                            for s in eng.suggest(&data) {
                                out.extend_from_slice(&s);
                                out.push(0);
                            }
                            send(owner, h, SP_WORDS, &out);
                        }
                        SP_IGNORE => eng.learn(&data, false),
                        SP_ADD => eng.learn(&data, true),
                        _ => {}
                    }
                    0
                }
                // the owner is gone, or nothing was asked for two minutes
                WM_TIMER => {
                    if SERVE.is_null() || IsWindow((*SERVE).owner) == 0 || GetTickCount64() - (*SERVE).last > 120_000 {
                        PostQuitMessage(0);
                    }
                    0
                }
                _ => DefWindowProcW(h, m, wp, lp),
            }
        }
    }

    /// `--helper spell <owner hwnd>`: answer the owner's requests until it says bye or goes away.
    pub fn serve(owner: HWND) {
        unsafe {
            if IsWindow(owner) == 0 {
                return;
            }
            let eng = Engine::new();
            let langs = eng.as_ref().map(|e| e.langs()).unwrap_or_default();
            let ok = !langs.is_empty();
            if let Some(engine) = eng {
                SERVE = Box::into_raw(Box::new(Serve { engine, owner, last: GetTickCount64(), queue: Vec::new() }));
            }
            let inst = GetModuleHandleW(null());
            let cls = w("NotepadRsSpell");
            let mut wc: WNDCLASSEXW = zeroed();
            wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
            wc.lpfnWndProc = Some(proc);
            wc.hInstance = inst;
            wc.lpszClassName = cls.as_ptr();
            RegisterClassExW(&wc);
            let hw = CreateWindowExW(0, cls.as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), inst, null());
            if hw.is_null() {
                return;
            }
            let l: Vec<u16> = langs.encode_utf16().collect();
            send(owner, hw, SP_HELLO, &l);
            if !ok {
                return;
            }
            SetTimer(hw, 1, 5000, None);
            let mut msg: MSG = zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    /// `--helper spell-dump <file>`: check a UTF-8 file as plain text and print what is found (a
    /// diagnostic: which languages, which words, how long it took).
    pub fn dump(path: &str) {
        let Ok(bytes) = std::fs::read(path) else { return };
        let mut t: Vec<u16> = String::from_utf8_lossy(&bytes).encode_utf16().collect();
        let Some(eng) = Engine::new() else {
            println!("no spell checker");
            return;
        };
        println!("languages: {}", eng.langs());
        let orig = t.clone();
        let t0 = std::time::Instant::now();
        let found = eng.check(&mut t);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        for (s, l, a) in &found {
            let word = String::from_utf16_lossy(&orig[*s as usize..(*s + *l) as usize]);
            let sugg: Vec<String> =
                eng.suggest(&orig[*s as usize..(*s + *l) as usize]).iter().map(|x| String::from_utf16_lossy(x)).collect();
            println!("{s}\t{l}\t{a}\t{word}\t{}", sugg.join("|"));
        }
        println!("{} found in {} characters, {ms:.1} ms", found.len(), orig.len());
    }
}

#[cfg(test)]
mod tests {
    use super::engine::filter;
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn filtered(s: &str) -> String {
        let mut t = u(s);
        filter(&mut t);
        String::from_utf16_lossy(&t)
    }

    #[test]
    fn filter_keeps_prose() {
        for s in ["Hello wrold, this is a tset.", "don't stop (really) \u{2014} well-known and/or \"quoted\"", "Ein schönes Bücherregal"]
        {
            assert_eq!(filtered(s), s);
        }
    }

    #[test]
    fn filter_blanks_what_is_not_prose() {
        let blank = |s: &str, gone: &str| {
            let f = filtered(s);
            assert_eq!(f.len(), s.len(), "{s}");
            assert!(!f.contains(gone), "{s} -> {f}");
        };
        blank("see https://example.com/pagee now", "pagee");
        blank("mail bob@exmaple.org today", "exmaple");
        blank("open C:\\Usres\\me\\file.txt", "Usres");
        blank("edit src/mian.rs please", "mian");
        blank("call getElementByIdd now", "getElementByIdd");
        blank("the snake_caes name", "caes");
        blank("version abc123x here", "abc123x");
        blank("an HTMLL page", "HTMLL");
        blank("run --noconfrim twice", "noconfrim");
        blank("colour #ffeedd and .clas", "clas");
        blank("width=devicee here", "devicee");
        blank("foo(barr) call", "barr");
        blank("www.exmaple.org", "exmaple");
        assert!(filtered("USA-based teem").contains("based teem"));
        assert!(filtered("note: tset").contains("note: tset"));
    }

    #[test]
    fn units() {
        let line = "word ".repeat(100) + "\r\n";
        let t = u(&line.repeat(40)); // 502 * 40
        let (e, skip) = unit_end(&t, 0, false);
        assert!(!skip && e <= CHUNK && e % 502 == 0 && e > CHUNK - 502);
        // a long paragraph of prose is cut at a space, a long line of code is skipped whole
        let long = u(&("word ".repeat(20000) + "\r\ntail"));
        let (e, skip) = unit_end(&long, 0, true);
        assert!(!skip && e <= CHUNK && long[e - 1] == SP);
        let (e, skip) = unit_end(&long, 0, false);
        assert!(skip && e == 100_002);
        assert_eq!(unit_end(&u("short"), 0, false), (5, false));
    }

    fn masked(lang: Lang, s: &str) -> String {
        let t = u(s);
        let (mut st, mut hs) = (0, 0);
        String::from_utf16_lossy(&mask(lang, &t, 0, t.len(), &mut st, &mut hs))
    }

    #[test]
    fn html_prose() {
        let m = masked(
            Lang::Html,
            "<p class=\"clss\">Helo <b>wrld</b></p><!-- commnt --><img alt=\"a pictur\" src=\"x.png\"><script>var jss = 1;</script><code>cdd</code> aftr",
        );
        for w in ["Helo", "wrld", "commnt", "a pictur", "aftr"] {
            assert!(m.contains(w), "{w} in {m}");
        }
        for w in ["clss", "class", "jss", "cdd", "png", "script", "img"] {
            assert!(!m.contains(w), "{w} in {m}");
        }
        // a tag and a comment that run over the end of a unit
        let t = u("<a title=\"linkk\"\r\n href=\"hreff\">textt</a><!-- one\r\ntwoo -->");
        let cut = 18;
        let (mut st, mut hs) = (0, 0);
        let mut m = mask(Lang::Html, &t, 0, cut, &mut st, &mut hs);
        m.extend(mask(Lang::Html, &t, cut, t.len(), &mut st, &mut hs));
        let m = String::from_utf16_lossy(&m);
        assert!(m.contains("linkk") && m.contains("textt") && m.contains("twoo") && !m.contains("hreff"), "{m}");
    }

    #[test]
    fn code_prose() {
        let m = masked(Lang::Js, "// a commnt\nconst nme = 'a strng'; /* blok */ callIt(nme);");
        assert!(m.contains("a commnt") && m.contains("a strng") && m.contains("blok"), "{m}");
        assert!(!m.contains("nme") && !m.contains("const") && !m.contains("callIt"), "{m}");
        let m = masked(Lang::Css, "/* a commnt */ .clss { font-family: \"Segoe\"; }");
        assert!(m.contains("a commnt") && !m.contains("clss") && !m.contains("Segoe"), "{m}");
        let m = masked(Lang::Json, "{\"kee\": \"a valu\", \"n\": 12}");
        assert!(m.contains("a valu") && !m.contains("kee"), "{m}");
        let m = masked(Lang::Markdown, "# A hedding\n\nSome *emphasiss* and `cod` and [a lnk](http://exmpl.org/pth).\n\n```\nfencd\n```\n");
        for w in ["A hedding", "Some", "emphasiss", "a lnk"] {
            assert!(m.contains(w), "{w} in {m}");
        }
        for w in ["cod", "exmpl", "fencd"] {
            assert!(!m.contains(w), "{w} in {m}");
        }
    }
}
