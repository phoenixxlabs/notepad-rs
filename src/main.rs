//! notepad-rs: a featherweight Win32 Notepad in Rust.
//!
//! RAM strategy:
//!  * ONE system EDIT control for every tab; inactive tabs keep only their
//!    LocalAlloc text block (swapped in/out with EM_SETHANDLE, no copies), and
//!    restored file tabs stay unloaded until first shown;
//!  * files are memory-mapped and decoded straight into that block;
//!  * saving streams out of the control's buffer through a 32K staging buffer;
//!  * our own compact undo history replaces the control's (whose copy is
//!    emptied after every edit), trimmed and held to a fixed budget;
//!  * comdlg32 / shell32 / d2d1 / dwrite are loaded only when first needed;
//!  * segment heap (manifest) + working-set trim after dialogs and on minimise.
//!
//! Nothing ever asks "save changes?": the window keeps every tab in its
//! session, and closed tabs with unsaved text go to Home > Recently closed.
#![windows_subsystem = "windows"]
// Win32 handles (HWND, HDC, ...) are opaque pointer types that are passed to the OS,
// never dereferenced here, so `not_unsafe_ptr_arg_deref` is a false positive.
#![allow(non_snake_case, static_mut_refs, clippy::missing_safety_doc, clippy::not_unsafe_ptr_arg_deref, clippy::needless_range_loop)]

mod arena;
mod autoedit;
mod blockfmt;
mod bracefmt;
mod code;
mod codefmt;
mod compat;
mod complete;
mod datafmt;
mod detect;
mod diagnostics;
mod diff;
mod dlg;
mod emmet;
mod emoji;
mod findall;
mod findbar;
mod format;
mod gutter;
mod helper;
mod history;
mod home;
mod install;
mod journal;
mod jumplist;
mod langs;
mod lines;
mod livepreview;
mod markup;
mod mdfmt;
mod mdview;
mod members;
mod paged;
mod paint;
mod place;
mod print;
mod pyfmt;
mod reformat;
mod regex;
mod save_name;
mod selection;
mod session;
mod spell;
mod split;
mod syntax;
mod undo;
mod update;
mod watch;
mod webcss;
mod webdom;
mod webimg;
mod weblayout;
mod webpane;

use core::{
    ffi::c_void,
    mem::{size_of, transmute, zeroed},
    ptr::{null, null_mut},
};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Globalization::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::DataExchange::{COPYDATASTRUCT, IsClipboardFormatAvailable};
use windows_sys::Win32::System::Diagnostics::Debug::{FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS, FormatMessageW};
use windows_sys::Win32::System::Environment::GetCommandLineW;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{BOOL, PCWSTR, PWSTR};

// ---------------------------------------------------------------- constants

const APP: &str = "Notepad";
/// Settings key. `NOTEPAD_RS_PROFILE=name` uses a separate key, so test runs
/// and side-by-side profiles never touch the real settings.
fn reg_key() -> String {
    match std::env::var("NOTEPAD_RS_PROFILE") {
        Ok(p) if !p.is_empty() => format!("Software\\notepad-rs-{}", p),
        _ => "Software\\notepad-rs".into(),
    }
}
const CLASS: &str = "NotepadRs";

const EM_GETSEL: u32 = 0xB0;
const EM_SETSEL: u32 = 0xB1;
const EM_GETRECT: u32 = 0xB2;
const EM_LINESCROLL: u32 = 0xB6;
const EM_SCROLLCARET: u32 = 0xB7;
const EM_GETMODIFY: u32 = 0xB8;
const EM_SETMODIFY: u32 = 0xB9;
const EM_GETLINECOUNT: u32 = 0xBA;
const EM_LINEINDEX: u32 = 0xBB;
const EM_SETHANDLE: u32 = 0xBC;
const EM_GETHANDLE: u32 = 0xBD;
const EM_LINELENGTH: u32 = 0xC1;
const EM_REPLACESEL: u32 = 0xC2;
const EM_SETLIMITTEXT: u32 = 0xC5;
const EM_SETREADONLY: u32 = 0xCF;
const EM_UNDO: u32 = 0xC7;
const EM_LINEFROMCHAR: u32 = 0xC9;
const EM_EMPTYUNDOBUFFER: u32 = 0xCD;
const EM_GETFIRSTVISIBLELINE: u32 = 0xCE;
const EM_SETMARGINS: u32 = 0xD3;
const EM_POSFROMCHAR: u32 = 0xD6;
const EM_SETCUEBANNER: u32 = 0x1501;

const ES_MULTILINE: u32 = 0x4;
const ES_AUTOVSCROLL: u32 = 0x40;
const ES_AUTOHSCROLL: u32 = 0x80;
const ES_NOHIDESEL: u32 = 0x100;
const ES_READONLY: u32 = 0x800;
const ES_NUMBER: u32 = 0x2000;
const EN_SETFOCUS: u32 = 0x100;
const EN_KILLFOCUS: u32 = 0x200;
const EN_CHANGE: u32 = 0x300;
const EN_ERRSPACE: u32 = 0x500;
const EN_MAXTEXT: u32 = 0x501;

const MK_CONTROL: usize = 8;
const MK_SHIFT: usize = 4;
const MK_LBUTTON: usize = 1;
const WM_MOUSELEAVE: u32 = 0x2A3;
const WM_IME_CHAR: u32 = 0x286;
const COPY_OPEN: usize = 0x4E50;
const COPY_IMPORT: usize = 0x4E51;
const TIMER_SESSION: usize = 1;

// Coalesce metadata, history and retries without polling an idle window.
// Never push an existing deadline back while typing.
fn schedule_session() {
    schedule_after(15_000);
}

fn schedule_after(delay: u32) {
    let a = app();
    let due = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() } + u64::from(delay);
    if !a.hwnd.is_null() && (a.session_due == 0 || due < a.session_due) && unsafe { SetTimer(a.hwnd, TIMER_SESSION, delay, None) } != 0 {
        a.session_due = due;
    }
}

const WM_JCHECK: u32 = WM_APP + 0x52;
/// Fires once, a moment after typing stops: unsaved work goes to disk (crash-safe) within ~1 s.
const TIMER_AUTOSAVE: usize = 0x5341;
/// One-shot, shortly after startup: hand back what startup allocated and freed.
const TIMER_SETTLE: usize = 0x5354;
const ID_EDIT: usize = 1;
const ID_NEW: u16 = 100;
const ID_NEWWIN: u16 = 101;
const ID_OPEN: u16 = 102;
const ID_SAVE: u16 = 103;
const ID_SAVEAS: u16 = 104;
const ID_EXIT: u16 = 105;
const ID_SAVEALL: u16 = 106;
const ID_CLOSETAB: u16 = 107;
const ID_IMPORT: u16 = 108;
const ID_REOPEN: u16 = 109;
const ID_HISTORY: u16 = 110;
const ID_UPDATES: u16 = 111;
const ID_RELOAD: u16 = 112;
const ID_READONLY: u16 = 113;
const ID_PAGESETUP: u16 = 114;
const ID_PRINT: u16 = 115;
const ID_UNDO: u16 = 200;
const ID_CUT: u16 = 201;
const ID_COPY: u16 = 202;
const ID_PASTE: u16 = 203;
const ID_DELETE: u16 = 204;
const ID_FIND: u16 = 205;
const ID_FINDNEXT: u16 = 206;
const ID_FINDPREV: u16 = 207;
const ID_REPLACE: u16 = 208;
const ID_GOTO: u16 = 209;
const ID_SELALL: u16 = 210;
const ID_TIMEDATE: u16 = 211;
const ID_REDO: u16 = 212;
const ID_FINDALL: u16 = 213;
const ID_LINE0: u16 = 220; // 220.. = lines::OPS
const ID_MARK: u16 = 240;
const ID_MARK_NEXT: u16 = 241;
const ID_MARK_PREV: u16 = 242;
const ID_MARK_CLEAR: u16 = 243;
const ID_WRAP: u16 = 300;
const ID_FONT: u16 = 301;
const ID_FMT_DOC: u16 = 302;
const ID_FMT_MIN: u16 = 303;
const ID_CHECK: u16 = 304;
const ID_FMT_OPEN: u16 = 305;
const ID_PACKAGES: u16 = 306;
const ID_VERSION: u16 = 307;
const ID_NEXT_ISSUE: u16 = 308;
const ID_PREV_ISSUE: u16 = 309;
const ID_LANG0: u16 = 330; // 330 = automatic, 331.. = syntax::LANGS
const ID_ENC0: u16 = 310;
const ID_ENC_AUTO: u16 = 315;
const ID_INLINE: u16 = 316;
const ID_EOL0: u16 = 320;
const ID_EOL_AUTO: u16 = 323;
const ID_ZOOMIN: u16 = 400;
const ID_ZOOMOUT: u16 = 401;
const ID_ZOOMRESET: u16 = 402;
const ID_STATUS: u16 = 403;
const ID_HOME: u16 = 404;
const ID_MDPREVIEW: u16 = 405;
const ID_LIVE: u16 = 406;
const ID_REFRESH: u16 = 407;
const ID_SPLIT: u16 = 408;
const ID_PANE: u16 = 409;
const ID_THEME0: u16 = 410;
const ID_LINENUMS: u16 = 420;
const ID_WHITESPACE: u16 = 421;
const ID_ONTOP: u16 = 422;
const ID_NEXTTAB: u16 = 500;
const ID_PREVTAB: u16 = 501;
const ID_ESC: u16 = 502;
const ID_DEF: u16 = 503;
const ID_SPELL: u16 = 505;
pub const ID_BESIDE: u16 = 504;
const ID_TAB0: u16 = 510; // Ctrl+1..9
const ID_CMP_SAVED: u16 = 530;
const ID_CMP0: u16 = 531; // + the number of a tab, up to CMP_TABS of them
const CMP_TABS: u16 = 60;

const CR: u16 = b'\r' as u16;
const LF: u16 = b'\n' as u16;

const G_HOME: u16 = 0xE700;
const G_ADD: u16 = 0xE710;
const G_CLOSE: u16 = 0xE711;
pub const G_DOWN: u16 = 0xE70D;
pub const G_UP: u16 = 0xE70E;
pub const G_RIGHT: u16 = 0xE76C;
pub const G_LEFT: u16 = 0xE76B;
const G_CHECK: u16 = 0xE73E;
const G_MIN: u16 = 0xE921;
const G_MAX: u16 = 0xE922;
const G_RESTORE: u16 = 0xE923;
const G_X: u16 = 0xE8BB;

#[derive(Clone, Copy, PartialEq)]
pub enum Enc {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Ansi,
}
const ENCS: [(Enc, &str); 5] =
    [(Enc::Utf8, "UTF-8"), (Enc::Utf8Bom, "UTF-8 with BOM"), (Enc::Utf16Le, "UTF-16 LE"), (Enc::Utf16Be, "UTF-16 BE"), (Enc::Ansi, "ANSI")];

#[derive(Clone, Copy, PartialEq)]
pub enum Eol {
    Crlf,
    Lf,
    Cr,
}
const EOLS: [(Eol, &str); 3] = [(Eol::Crlf, "Windows (CRLF)"), (Eol::Lf, "Unix (LF)"), (Eol::Cr, "Macintosh (CR)")];
const THEMES: [&str; 3] = ["&System setting", "&Light", "&Dark"];

// ------------------------------------------------------------------- state

pub struct Doc {
    pub page: Option<paged::Page>,
    pub path: Vec<u16>,
    pub enc: Enc,
    pub eol: Eol,
    // Present only when a manual override is active. Keep the detected
    // format so switching back to Automatic needs no disk read.
    detected_enc: Option<Enc>,
    detected_eol: Option<Eol>,
    /// Text block while the tab is inactive (null while active or unloaded).
    pub buf: HLOCAL,
    /// File tab restored from the session whose text isn't loaded yet.
    pub lazy: bool,
    pub sel: (usize, usize),
    pub first_line: usize,
    pub modified: bool,
    pub hist: undo::History,
    pub emoji: bool,
    pub rev: u32,
    pub snap_gen: u32,
    /// `rev` at the last version-history snapshot.
    pub hist_rev: u32,
    pub sid: u64,
    /// Syntax chosen in Format > Syntax: 0 = automatic, else 1 + index into `syntax::LANGS`.
    pub lang: u8,
    target: Option<(syntax::Lang, u32)>,
    /// The language worked out from the text (a place in Format > Syntax, 0 for none), and the check
    /// sum of the characters it was worked out from (src/detect.rs).
    pub guess: u8,
    pub guess_key: u32,
    /// Edit journal (journal.rs): open file, last entry written, whether a full-text snapshot exists
    /// to replay onto, and the `rev` the journal last accounted for.
    pub jfile: Option<journal::Journal>,
    pub jseq: u64,
    pub jbase: bool,
    pub jrev: u32,
    /// The file's last write time and size when it was last read or written here (watch.rs);
    /// (0, 0) while there is no file.
    pub disk: (u64, u64),
    /// The file changed (watch::NOTE_CHANGED) or went away (NOTE_GONE) while this tab had text of its
    /// own: said in the menu row until the tab is saved or reloaded.
    pub disk_note: u8,
    /// Edits are refused (File > Read-only).
    pub readonly: bool,
    /// Bookmarks: a character position inside each bookmarked line, ascending (gutter.rs).
    pub marks: Vec<u32>,
}

impl Doc {
    fn bump_revision(&mut self) {
        self.rev = self.rev.wrapping_add(1);
        schedule_session();
    }

    pub fn new(buf: HLOCAL) -> Doc {
        Doc {
            page: None,
            path: Vec::new(),
            enc: Enc::Utf8,
            eol: Eol::Crlf,
            detected_enc: None,
            detected_eol: None,
            buf,
            lazy: false,
            sel: (0, 0),
            first_line: 0,
            modified: false,
            hist: undo::History::new(),
            emoji: false,
            rev: 1,
            snap_gen: 0,
            hist_rev: 0,
            sid: session::new_id(),
            lang: 0,
            target: None,
            guess: 0,
            guess_key: 0,
            jfile: None,
            jseq: 0,
            jbase: false,
            jrev: 1,
            disk: (0, 0),
            disk_note: 0,
            readonly: false,
            marks: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Hit {
    None,
    Home,
    Tab(usize),
    Close(usize),
    Plus,
    ScrollL,
    ScrollR,
    Menu(usize),
    Check,
}

#[derive(Clone, Copy)]
pub struct Pal {
    pub chrome: COLORREF,
    pub text: COLORREF,
    pub dim: COLORREF,
    pub border: COLORREF,
    pub hover: COLORREF,
    pub editor: COLORREF,
    pub editor_text: COLORREF,
    pub box_bg: COLORREF,
    pub accent: COLORREF,
    pub bad: COLORREF,
}

pub struct App {
    pub inst: HINSTANCE,
    pub hwnd: HWND,
    pub edit: HWND,
    pub edit_proc: WNDPROC,
    pub accel: HACCEL,
    pub font: HFONT,
    pub ui_font: HFONT,
    pub ui_bold: HFONT,
    pub dpi: u32,
    pub status_h: i32,
    pub ui_h: i32,
    pub line_h: i32,
    pub font_px: i32,
    // persisted
    pub face: [u16; 32],
    pub pt10: i32,
    pub weight: i32,
    pub italic: u8,
    pub charset: u8,
    pub wrap: bool,
    pub packages: bool,
    inline_checks: bool,
    /// JSON, JSON Lines, SQL and HTML files are formatted once as they open.
    pub fmt_open: bool,
    pub show_status: bool,
    pub theme: u32,
    pub recent: Vec<Vec<u16>>,
    // documents
    pub docs: Vec<Doc>,
    pub cur: usize,
    pub zoom: i32,
    pub last_pos: (usize, usize),
    last_caption: String,
    /// Primary window: owns the session (restored on next start).
    pub persistent: bool,
    // tab strip
    pub hover: Hit,
    pub tab_scroll: i32,
    pub menus: Vec<HMENU>,
    /// File > Compare with: filled in each time it opens.
    pub cmp_menu: HMENU,
    /// The Find in all tabs window while it is open: the message loop hands it its keys.
    pub results: HWND,
    pub menu_open: Option<usize>,
    pub drag: Option<usize>,
    pub tracking: bool,
    // theming
    pub dark: bool,
    pub br_editor: HBRUSH,
    pub br_chrome: HBRUSH,
    pub br_box: HBRUSH,
    // undo recording
    pub changed: bool,
    pub undo_busy: bool,
    session_due: u64,
    session_cursor: usize,
    history_cursor: usize,
    index_retry: bool,
    pub find: findbar::Find,
    pub home: home::Home,
    pub md: mdview::Md,
    pub live: livepreview::Live,
    pub web: webpane::Web,
    /// Closers typed for you (auto-close), waiting to be stepped over.
    pub ac: autoedit::State,
    /// The completion list, while it is open (src/complete.rs). Nothing otherwise.
    pub comp: Option<Box<complete::Pop>>,
    tip: Option<Box<diagnostics::Tip>>,
    pending_tip: Option<diagnostics::Target>,
    diagnostic_marks: Option<diagnostics::InlineMarks>,
    drag_selection: Option<selection::Drag>,
    last_double: Option<selection::DoubleClick>,
    /// A change the EDIT would draw is under way: its own drawing is held off the screen (src/paint.rs).
    pub hold: paint::Hold,
    /// The tag name the caret is in and the name of the tag it pairs with, outlined on screen.
    pub tag_pair: Option<((usize, usize), (usize, usize))>,
    /// The second editor of a split view (src/split.rs).
    pub split: split::Split,
    /// Caption button under the mouse and the one being pressed (HTMINBUTTON, HTMAXBUTTON, HTCLOSE, or 0).
    pub cap_hover: u32,
    pub cap_down: u32,
    pub nc_tracking: bool,
    /// The window is the active one: caption glyphs are dimmed when it isn't.
    pub active: bool,
    /// The last Check syntax result, shown until the text changes.
    pub check: Option<Checked>,
    /// Misspelt words of the tab that was last spell-checked (src/spell.rs).
    pub spell: spell::Spell,
    /// The program itself is replacing text (a reload from disk): a read-only tab takes it.
    pub sys_edit: bool,
    /// View > Line numbers, View > Show whitespace (src/gutter.rs).
    pub line_nums: bool,
    pub show_ws: bool,
    /// View > Always on top.
    pub on_top: bool,
    pub gut: gutter::Gutter,
}

pub struct Checked {
    pub sid: u64,
    pub rev: u32,
    pub ok: bool,
    pub msg: String,
}

static mut STATE: *mut App = null_mut();

#[inline(always)]
pub fn app() -> &'static mut App {
    unsafe { &mut *STATE }
}

pub fn cur_doc() -> &'static mut Doc {
    let a = app();
    &mut a.docs[a.cur]
}

// ----------------------------------------------------------------- helpers

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn zt(s: &[u16]) -> Vec<u16> {
    s.iter().copied().chain(Some(0)).collect()
}

pub unsafe fn wlen(p: *const u16) -> usize {
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    n
}

pub fn sm(h: HWND, m: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendMessageW(h, m, wp, lp) }
}

pub fn scale(v: i32) -> i32 {
    (v as i64 * app().dpi as i64 / 96) as i32
}

pub fn msgbox(owner: HWND, text: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(owner, w(text).as_ptr(), w(APP).as_ptr(), flags) }
}

/// Give back heap pages that only held freed temporaries (every heap, including the
/// low-fragmentation buckets): they count as private memory until they are decommitted.
pub fn heap_trim() {
    let info: [u32; 2] = [1, 0]; // HEAP_OPTIMIZE_RESOURCES_INFORMATION { Version: 1, Flags: 0 }
    unsafe { HeapSetInformation(null_mut(), HeapOptimizeResources, info.as_ptr().cast(), 8) };
}

pub fn trim_ws() {
    heap_trim();
    unsafe {
        K32EmptyWorkingSet(GetCurrentProcess());
    }
}

pub fn sys_error(code: u32) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            null(),
            code,
            0,
            buf.as_mut_ptr(),
            buf.len() as u32,
            null(),
        )
    };
    String::from_utf16_lossy(&buf[..n as usize]).trim().to_string()
}

fn module(dll: &str) -> HMODULE {
    unsafe {
        let d = w(dll);
        let h = GetModuleHandleW(d.as_ptr());
        if !h.is_null() {
            return h;
        }
        // Unpatched Windows 7 lacks LOAD_LIBRARY_SEARCH_SYSTEM32.
        // Use a full system path there, never a bare DLL search.
        if compat::build() < compat::WIN8 {
            let mut dir = [0u16; 512];
            let len = windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) as usize;
            if len == 0 || len + 1 + d.len() > dir.len() {
                return null_mut();
            }
            dir[len] = 92;
            dir[len + 1..len + 1 + d.len()].copy_from_slice(&d);
            return LoadLibraryExW(dir.as_ptr(), null_mut(), 0);
        }
        LoadLibraryExW(d.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32)
    }
}

/// Load an export from a system DLL on first use.
pub fn sys_proc(dll: &str, name: &[u8]) -> FARPROC {
    let h = module(dll);
    if h.is_null() {
        return None;
    }
    unsafe { GetProcAddress(h, name.as_ptr()) }
}

fn ux_ord(ord: u16) -> FARPROC {
    if compat::build() < compat::DARK_MODE {
        return None;
    }
    let h = module("uxtheme.dll");
    if h.is_null() {
        return None;
    }
    unsafe { GetProcAddress(h, ord as usize as *const u8) }
}

pub fn allow_dark(h: HWND, on: bool) {
    if let Some(f) = ux_ord(133) {
        let f: unsafe extern "system" fn(HWND, BOOL) -> BOOL = unsafe { transmute(f) };
        unsafe { f(h, on as BOOL) };
    }
}

pub fn set_theme(h: HWND, name: Option<&str>) {
    if let Some(f) = sys_proc("uxtheme.dll", b"SetWindowTheme\0") {
        let f: unsafe extern "system" fn(HWND, PCWSTR, PCWSTR) -> i32 = unsafe { transmute(f) };
        let n = name.map(w);
        unsafe { f(h, n.as_ref().map_or(null(), |v| v.as_ptr()), null()) };
    }
}

pub fn dark_titlebar(h: HWND, on: bool) {
    if compat::build() < compat::DARK_MODE {
        return;
    }
    // Light is the default: don't load dwmapi just to say so.
    if !on && unsafe { GetModuleHandleW(w("dwmapi.dll").as_ptr()) }.is_null() {
        return;
    }
    if let Some(f) = sys_proc("dwmapi.dll", b"DwmSetWindowAttribute\0") {
        let f: unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32 = unsafe { transmute(f) };
        let v: BOOL = on as BOOL;
        unsafe { f(h, 20, &v as *const BOOL as *const c_void, 4) };
    }
}

/// Zero-copy view of a text block. Drop before the control is modified.
pub struct Text {
    h: HLOCAL,
    p: *const u16,
    pub len: usize,
}
impl Text {
    pub fn get(edit: HWND) -> Text {
        unsafe {
            let h = sm(edit, EM_GETHANDLE, 0, 0) as HLOCAL;
            let len = GetWindowTextLengthW(edit) as usize;
            let p = LocalLock(h) as *const u16;
            Text { h, p, len: if p.is_null() { 0 } else { len } }
        }
    }
    pub fn of(h: HLOCAL) -> Text {
        unsafe {
            let p = LocalLock(h) as *const u16;
            Text { h, p, len: if p.is_null() { 0 } else { wlen(p) } }
        }
    }
    pub fn s(&self) -> &[u16] {
        if self.len == 0 { &[] } else { unsafe { core::slice::from_raw_parts(self.p, self.len) } }
    }
}
impl Drop for Text {
    fn drop(&mut self) {
        unsafe {
            LocalUnlock(self.h);
        }
    }
}

/// The editor holding tab `i`'s text (the focused one, or the other pane of a split view), if one does.
pub fn live_edit(i: usize) -> Option<HWND> {
    let a = app();
    if i >= a.docs.len() || !a.docs[i].buf.is_null() {
        None
    } else if i == a.cur && !a.edit.is_null() {
        Some(a.edit)
    } else if split::shows(i) {
        Some(a.split.h)
    } else {
        None
    }
}

/// Text of any tab (None if it isn't loaded).
pub fn doc_text(i: usize) -> Option<Text> {
    let a = app();
    if let Some(h) = live_edit(i) {
        Some(Text::get(h))
    } else if !a.docs[i].buf.is_null() {
        Some(Text::of(a.docs[i].buf))
    } else {
        None
    }
}

// Keep room for typing proportional to the buffer. Large documents still
// get 64 KiB to avoid copying the entire file for the first few edits.
fn edit_capacity(units: usize) -> usize {
    units + 1 + (units / 8).clamp(64, 32768)
}

/// Moveable, NUL-terminated block for EM_SETHANDLE, with growth headroom so
/// the control doesn't reallocate (copy) it the moment it takes ownership.
pub fn alloc_text(t: &[u16]) -> HLOCAL {
    unsafe {
        let h = LocalAlloc(LMEM_MOVEABLE, edit_capacity(t.len()) * 2);
        if h.is_null() {
            return h;
        }
        let p = LocalLock(h) as *mut u16;
        core::ptr::copy_nonoverlapping(t.as_ptr(), p, t.len());
        *p.add(t.len()) = 0;
        LocalUnlock(h);
        h
    }
}

/// Convert any mix of CR / LF / CRLF to the CRLF the EDIT control expects.
pub fn to_crlf(t: &[u16]) -> Vec<u16> {
    let mut o = Vec::with_capacity(t.len() + t.len() / 16);
    let mut i = 0;
    while i < t.len() {
        let c = t[i];
        if c == CR {
            o.extend([CR, LF]);
            if i + 1 < t.len() && t[i + 1] == LF {
                i += 1;
            }
        } else if c == LF {
            o.extend([CR, LF]);
        } else {
            o.push(if c == 0 { b' ' as u16 } else { c });
        }
        i += 1;
    }
    o
}

pub fn get_sel() -> (usize, usize) {
    sel_of(app().edit)
}

pub fn sel_of(h: HWND) -> (usize, usize) {
    let (mut s, mut e) = (0u32, 0u32);
    sm(h, EM_GETSEL, &mut s as *mut u32 as usize, &mut e as *mut u32 as isize);
    (s as usize, e as usize)
}

/// Dark or light scroll bars for an editor.
pub fn style_edit(h: HWND) {
    let a = app();
    allow_dark(h, a.dark);
    set_theme(h, if a.dark { Some("DarkMode_Explorer") } else { None });
}

pub fn set_sel(s: usize, e: usize) {
    sm(app().edit, EM_SETSEL, s, e as isize);
    sm(app().edit, EM_SCROLLCARET, 0, 0);
}

pub fn replace_sel(text: &[u16]) {
    let z = zt(text);
    sm(app().edit, EM_REPLACESEL, 1, z.as_ptr() as isize);
}

pub fn file_name(path: &[u16]) -> String {
    let start = path.iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16).map_or(0, |i| i + 1);
    String::from_utf16_lossy(&path[start..])
}

pub fn is_modified() -> bool {
    sm(app().edit, EM_GETMODIFY, 0, 0) != 0
}

pub fn doc_modified(i: usize) -> bool {
    let a = app();
    match live_edit(i) {
        Some(h) if !a.docs[i].lazy => sm(h, EM_GETMODIFY, 0, 0) != 0,
        _ => a.docs[i].modified,
    }
}

/// First non-empty line of a text, trimmed and shortened.
pub fn first_line(s: &[u16], max: usize) -> Option<String> {
    let st = s.iter().position(|&c| c != b' ' as u16 && c != b'\t' as u16 && c != CR && c != LF)?;
    let end = s[st..].iter().take(200).position(|&c| c == CR || c == LF).map_or(s.len(), |e| st + e);
    let line = String::from_utf16_lossy(&s[st..end.min(st + 200)]);
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut out: String = line.chars().take(max).collect();
    if line.chars().count() > max {
        out.push('…');
    }
    Some(out)
}

/// Display title: file name, or the first line of an untitled note.
pub fn doc_title(i: usize) -> String {
    let d = &app().docs[i];
    if !d.path.is_empty() {
        if let Some(p) = d.page {
            return format!("[Section {}%] {}", p.start.saturating_mul(100) / d.disk.1.max(1), file_name(&d.path));
        }
        return file_name(&d.path);
    }
    doc_text(i).and_then(|t| first_line(t.s(), 48)).unwrap_or_else(|| "Untitled".into())
}

pub fn eq_path(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) == CSTR_EQUAL }
}

// ---------------------------------------------------------------- registry

// The settings are values of one key: in the registry, or for a portable Notepad in a file of its own
// (place.rs).

fn reg_dword(name: &str) -> Option<u32> {
    let (root, key) = place::settings()?;
    let mut v = 0u32;
    let mut cb = 4u32;
    let r = unsafe {
        RegGetValueW(root, key.as_ptr(), w(name).as_ptr(), RRF_RT_REG_DWORD, null_mut(), &mut v as *mut u32 as *mut c_void, &mut cb)
    };
    (r == 0).then_some(v)
}

fn reg_bin(name: &str, buf: &mut [u8], rt: u32) -> Option<usize> {
    let (root, key) = place::settings()?;
    let mut cb = buf.len() as u32;
    let r = unsafe { RegGetValueW(root, key.as_ptr(), w(name).as_ptr(), rt, null_mut(), buf.as_mut_ptr() as *mut c_void, &mut cb) };
    (r == 0).then_some(cb as usize)
}

fn reg_set(name: &str, ty: REG_VALUE_TYPE, data: *const c_void, cb: u32) {
    let Some((root, key)) = place::settings() else { return };
    unsafe {
        RegSetKeyValueW(root, key.as_ptr(), w(name).as_ptr(), ty, data, cb);
    }
}

fn load_settings() {
    let a = app();
    let mut face = [0u16; 32];
    if reg_bin("FaceName", unsafe { core::slice::from_raw_parts_mut(face.as_mut_ptr() as *mut u8, 64) }, RRF_RT_REG_SZ).is_some()
        && face[0] != 0
    {
        a.face = face;
    }
    if let Some(v) = reg_dword("PointSize10") {
        a.pt10 = (v as i32).clamp(10, 16380);
    }
    if let Some(v) = reg_dword("Weight") {
        a.weight = v as i32;
    }
    if let Some(v) = reg_dword("Italic") {
        a.italic = v as u8;
    }
    if let Some(v) = reg_dword("CharSet") {
        a.charset = v as u8;
    }
    a.packages = reg_dword("PackageSuggestions") != Some(0);
    a.inline_checks = reg_dword("InlineChecks") != Some(0);
    if let Some(v) = reg_dword("WordWrap") {
        a.wrap = v != 0;
    }
    if let Some(v) = reg_dword("FormatOnOpen") {
        a.fmt_open = v != 0;
    }
    if let Some(v) = reg_dword("StatusBar") {
        a.show_status = v != 0;
    }
    if let Some(v) = reg_dword("Theme") {
        a.theme = v.min(2);
    }
    if let Some(v) = reg_dword("FindFlags") {
        a.find.case = v & 1 != 0;
        a.find.word = v & 2 != 0;
        a.find.regex = v & 4 != 0;
    }
    if let Some(v) = reg_dword("Home") {
        a.home.visible = v != 0;
    }
    if let Some(v) = reg_dword("SplitRatio") {
        a.split.ratio = v.clamp(120, 880);
    }
    if let Some(v) = reg_dword("SplitStacked") {
        a.split.stacked = v != 0;
    }
    if let Some(v) = reg_dword("LineNumbers") {
        a.line_nums = v != 0;
    }
    if let Some(v) = reg_dword("Whitespace") {
        a.show_ws = v != 0;
    }
    if let Some(v) = reg_dword("OnTop") {
        a.on_top = v != 0;
    }
    let mut buf = vec![0u8; 65536];
    if let Some(n) = reg_bin("Recent", &mut buf, RRF_RT_REG_MULTI_SZ) {
        let u: Vec<u16> = buf[..n].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        a.recent = u.split(|&c| c == 0).filter(|s| !s.is_empty()).map(|s| s.to_vec()).collect();
        prune_recent();
    }
}

fn save_settings() {
    let a = app();
    let dw = |n: &str, v: u32| reg_set(n, REG_DWORD, &v as *const u32 as *const c_void, 4);
    let flen = unsafe { wlen(a.face.as_ptr()) };
    reg_set("FaceName", REG_SZ, a.face.as_ptr() as *const c_void, ((flen + 1) * 2) as u32);
    dw("PointSize10", a.pt10 as u32);
    dw("Weight", a.weight as u32);
    dw("Italic", a.italic as u32);
    dw("CharSet", a.charset as u32);
    dw("WordWrap", a.wrap as u32);
    dw("PackageSuggestions", a.packages as u32);
    dw("InlineChecks", a.inline_checks as u32);
    dw("FormatOnOpen", a.fmt_open as u32);
    dw("StatusBar", a.show_status as u32);
    dw("Theme", a.theme);
    dw("FindFlags", a.find.case as u32 | (a.find.word as u32) << 1 | (a.find.regex as u32) << 2);
    dw("Home", a.home.visible as u32);
    dw("SplitRatio", a.split.ratio);
    dw("SplitStacked", a.split.stacked as u32);
    dw("LineNumbers", a.line_nums as u32);
    dw("Whitespace", a.show_ws as u32);
    dw("OnTop", a.on_top as u32);
    let mut ms: Vec<u16> = Vec::new();
    for r in &a.recent {
        ms.extend_from_slice(r);
        ms.push(0);
    }
    ms.push(0);
    reg_set("Recent", REG_MULTI_SZ, ms.as_ptr() as *const c_void, (ms.len() * 2) as u32);
    if a.persistent {
        unsafe {
            let mut wp: WINDOWPLACEMENT = zeroed();
            wp.length = size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(a.hwnd, &mut wp) != 0 {
                reg_set("Placement", REG_BINARY, &wp as *const _ as *const c_void, wp.length);
            }
        }
    }
}

pub fn file_exists(path: &[u16]) -> bool {
    let z = zt(path);
    let attr = unsafe { GetFileAttributesW(z.as_ptr()) };
    attr != INVALID_FILE_ATTRIBUTES && attr & FILE_ATTRIBUTE_DIRECTORY == 0
}

/// Drop recent files that no longer exist (checked before they're shown,
/// so clicking one never ends in "file not found").
pub fn prune_recent() {
    app().recent.retain(|p| file_exists(p));
}

pub fn add_recent(path: &[u16]) {
    let a = app();
    a.recent.retain(|r| !eq_path(r, path));
    a.recent.insert(0, path.to_vec());
    a.recent.truncate(20);
    jumplist::later();
}

// ------------------------------------------------------------------- fonts

fn text_height(f: HFONT) -> i32 {
    unsafe {
        let dc = GetDC(null_mut());
        let old = SelectObject(dc, f as HGDIOBJ);
        let mut tm: TEXTMETRICW = zeroed();
        GetTextMetricsW(dc, &mut tm);
        SelectObject(dc, old);
        ReleaseDC(null_mut(), dc);
        tm.tmHeight
    }
}

fn swap_font(slot: &mut HFONT, f: HFONT) {
    if !slot.is_null() {
        unsafe { DeleteObject(*slot as HGDIOBJ) };
    }
    *slot = f;
}

pub fn rebuild_fonts() {
    let a = app();
    unsafe {
        let mut lf: LOGFONTW = zeroed();
        let h = a.pt10 as i64 * a.zoom as i64 * a.dpi as i64 / 72000;
        lf.lfHeight = -(h.max(1) as i32);
        lf.lfWeight = a.weight;
        lf.lfItalic = a.italic;
        lf.lfCharSet = a.charset;
        lf.lfQuality = CLEARTYPE_QUALITY;
        lf.lfFaceName = a.face;
        a.font_px = h.max(1) as i32;
        let f = CreateFontIndirectW(&lf);
        sm(a.edit, WM_SETFONT, f as usize, 1);
        swap_font(&mut a.font, f);
        a.line_h = text_height(f);
        if split::is_open() {
            sm(a.split.h, WM_SETFONT, f as usize, 1);
        }
        gutter::on_fonts();

        let mut ui = compat::message_font(a.dpi);
        swap_font(&mut a.ui_font, CreateFontIndirectW(&ui));
        ui.lfWeight = 600;
        swap_font(&mut a.ui_bold, CreateFontIndirectW(&ui));
        a.ui_h = text_height(a.ui_font);
        a.status_h = a.ui_h + scale(10);
        findbar::on_fonts();
        home::on_fonts();
    }
    layout();
}

fn set_zoom(z: i32) {
    let a = app();
    let z = z.clamp(10, 500);
    if z != a.zoom {
        a.zoom = z;
        rebuild_fonts();
        invalidate_status();
    }
}

// ------------------------------------------------------------- theming

pub fn pal() -> Pal {
    if app().dark {
        Pal {
            chrome: 0x202020,
            text: 0xE8E8E8,
            dim: 0x9E9E9E,
            border: 0x3C3C3C,
            hover: 0x383838,
            editor: 0x282828,
            editor_text: 0xE8E8E8,
            box_bg: 0x323232,
            accent: 0xFFC24C,
            bad: 0x8080FF,
        }
    } else {
        Pal {
            chrome: 0xF3F3F3,
            text: 0x1A1A1A,
            dim: 0x6B6B6B,
            border: 0xDCDCDC,
            hover: 0xE4E4E4,
            editor: 0xFFFFFF,
            editor_text: 0x000000,
            box_bg: 0xFFFFFF,
            accent: 0xB86700,
            bad: 0x1C2BC4,
        }
    }
}

fn system_dark() -> bool {
    let mut v = 1u32;
    let mut cb = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize").as_ptr(),
            w("AppsUseLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut v as *mut u32 as *mut c_void,
            &mut cb,
        );
    }
    v == 0
}

fn apply_theme() {
    diagnostics::close();
    let a = app();
    a.dark = match a.theme {
        1 => false,
        2 => true,
        _ => system_dark(),
    };
    unsafe {
        // uxtheme ordinals: 135 SetPreferredAppMode, 104 RefreshImmersiveColorPolicyState, 136 FlushMenuThemes
        if let Some(f) = ux_ord(135) {
            let f: unsafe extern "system" fn(i32) -> i32 = transmute(f);
            f(match a.theme {
                1 => 3,
                2 => 2,
                _ => 1,
            });
        }
        allow_dark(a.hwnd, a.dark);
        allow_dark(a.edit, a.dark);
        if split::is_open() {
            allow_dark(a.split.h, a.dark);
        }
        if let Some(f) = ux_ord(104) {
            let f: unsafe extern "system" fn() = transmute(f);
            f();
        }
        if let Some(f) = ux_ord(136) {
            let f: unsafe extern "system" fn() = transmute(f);
            f();
        }
        set_theme(a.edit, if a.dark { Some("DarkMode_Explorer") } else { None });
        if split::is_open() {
            set_theme(a.split.h, if a.dark { Some("DarkMode_Explorer") } else { None });
        }
        dark_titlebar(a.hwnd, a.dark);
        let p = pal();
        for (slot, c) in [(&mut a.br_editor, p.editor), (&mut a.br_chrome, p.chrome), (&mut a.br_box, p.box_bg)] {
            if !slot.is_null() {
                DeleteObject(*slot as HGDIOBJ);
            }
            *slot = CreateSolidBrush(c);
        }
        findbar::on_theme();
        home::on_theme();
        mdview::on_theme();
        webpane::on_theme();
        RedrawWindow(a.hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN | RDW_ERASE);
    }
}

pub fn fill(dc: HDC, rc: &RECT, c: COLORREF) {
    unsafe {
        SetDCBrushColor(dc, c);
        FillRect(dc, rc, GetStockObject(DC_BRUSH) as HBRUSH);
    }
}

pub fn round(dc: HDC, rc: &RECT, bg: COLORREF, border: COLORREF, r: i32) {
    unsafe {
        let ob = SelectObject(dc, GetStockObject(DC_BRUSH));
        let op = SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, bg);
        SetDCPenColor(dc, border);
        RoundRect(dc, rc.left, rc.top, rc.right, rc.bottom, r, r);
        SelectObject(dc, ob);
        SelectObject(dc, op);
    }
}

pub fn text_out(dc: HDC, s: &str, rc: &RECT, color: COLORREF, font: HFONT, flags: u32) {
    if s.is_empty() || rc.right <= rc.left {
        return; // DrawTextW reads through a dangling pointer for "" with ellipsis flags
    }
    unsafe {
        let ws: Vec<u16> = s.encode_utf16().collect();
        let old = SelectObject(dc, font as HGDIOBJ);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        let mut r = *rc;
        DrawTextW(dc, ws.as_ptr(), ws.len() as i32, &mut r, flags | DT_NOPREFIX);
        SelectObject(dc, old);
    }
}

/// Draw one of the few UI symbols as strokes. They are all straight lines at 0, 45 or 90 degrees,
/// which GDI draws crisply; an icon font for a dozen shapes costs ~100 KB of font cache per process.
pub fn glyph(dc: HDC, g: u16, rc: &RECT, color: COLORREF, small: bool) {
    let s = scale(if small { 4 } else { 5 }).max(3);
    let (cx, cy) = ((rc.left + rc.right) / 2, (rc.top + rc.bottom) / 2);
    let h = s / 2;
    let mut p = [pt(0, 0); 10];
    let mut set = |at: usize, v: &[POINT]| p[at..at + v.len()].copy_from_slice(v);
    let rect = |l: i32, t: i32, r: i32, b: i32| [pt(l, t), pt(r, t), pt(r, b), pt(l, b), pt(l, t)];
    let strokes: &[(usize, usize)] = match g {
        G_HOME => {
            let d = (s * 7 + 5) / 10;
            set(0, &[pt(cx - s, cy - d), pt(cx + s, cy - d), pt(cx - s, cy), pt(cx + s, cy), pt(cx - s, cy + d), pt(cx + s, cy + d)]);
            &[(0, 2), (2, 4), (4, 6)]
        }
        G_ADD => {
            set(0, &[pt(cx - s, cy), pt(cx + s, cy), pt(cx, cy - s), pt(cx, cy + s)]);
            &[(0, 2), (2, 4)]
        }
        G_CLOSE => {
            set(0, &[pt(cx - h - 1, cy - h - 1), pt(cx + h + 1, cy + h + 1), pt(cx - h - 1, cy + h + 1), pt(cx + h + 1, cy - h - 1)]);
            &[(0, 2), (2, 4)]
        }
        G_X => {
            set(0, &[pt(cx - s, cy - s), pt(cx + s, cy + s), pt(cx - s, cy + s), pt(cx + s, cy - s)]);
            &[(0, 2), (2, 4)]
        }
        G_MIN => {
            set(0, &[pt(cx - s, cy), pt(cx + s, cy)]);
            &[(0, 2)]
        }
        G_MAX => {
            set(0, &rect(cx - s, cy - s, cx + s, cy + s));
            &[(0, 5)]
        }
        G_RESTORE => {
            // a window in front, another peeking out behind it
            let o = (s * 2 + 2) / 5;
            set(0, &rect(cx - s, cy - s + o, cx + s - o, cy + s));
            set(
                5,
                &[
                    pt(cx - s + o, cy - s + o),
                    pt(cx - s + o, cy - s),
                    pt(cx + s, cy - s),
                    pt(cx + s, cy + s - o),
                    pt(cx + s - o, cy + s - o),
                ],
            );
            &[(0, 5), (5, 10)]
        }
        G_CHECK => {
            let k = (s * 2 + 1) / 3;
            set(0, &[pt(cx - s, cy), pt(cx - s + k, cy + k), pt(cx + s, cy + 2 * k - 2 * s)]);
            &[(0, 3)]
        }
        G_DOWN => {
            set(0, &[pt(cx - s, cy - h), pt(cx, cy + s - h), pt(cx + s, cy - h)]);
            &[(0, 3)]
        }
        G_UP => {
            set(0, &[pt(cx - s, cy + h), pt(cx, cy + h - s), pt(cx + s, cy + h)]);
            &[(0, 3)]
        }
        G_RIGHT => {
            set(0, &[pt(cx - h, cy - s), pt(cx + s - h, cy), pt(cx - h, cy + s)]);
            &[(0, 3)]
        }
        _ => {
            set(0, &[pt(cx + h, cy - s), pt(cx + h - s, cy), pt(cx + h, cy + s)]);
            &[(0, 3)]
        }
    };
    unsafe {
        let pen = CreatePen(PS_SOLID, scale(1).max(1), color);
        let old = SelectObject(dc, pen as HGDIOBJ);
        for &(a0, a1) in strokes {
            Polyline(dc, p[a0..a1].as_ptr(), (a1 - a0) as i32);
            let e = p[a1 - 1];
            SetPixelV(dc, e.x, e.y, color); // LineTo stops one pixel short
        }
        SelectObject(dc, old);
        DeleteObject(pen as HGDIOBJ);
    }
}

fn pt(x: i32, y: i32) -> POINT {
    POINT { x, y }
}

pub fn text_width(dc: HDC, s: &str, font: HFONT) -> i32 {
    unsafe {
        let ws: Vec<u16> = s.encode_utf16().collect();
        let old = SelectObject(dc, font as HGDIOBJ);
        let mut sz: SIZE = zeroed();
        GetTextExtentPoint32W(dc, ws.as_ptr(), ws.len() as i32, &mut sz);
        SelectObject(dc, old);
        sz.cx
    }
}

/// Double-buffered paint helper.
pub fn buffered(dc: HDC, rc: &RECT, f: impl FnOnce(HDC)) {
    unsafe {
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);
        let mdc = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, w, h);
        let ob = SelectObject(mdc, bmp as HGDIOBJ);
        SetViewportOrgEx(mdc, -rc.left, -rc.top, null_mut());
        f(mdc);
        SetViewportOrgEx(mdc, 0, 0, null_mut());
        BitBlt(dc, rc.left, rc.top, w, h, mdc, 0, 0, SRCCOPY);
        SelectObject(mdc, ob);
        DeleteObject(bmp as HGDIOBJ);
        DeleteDC(mdc);
    }
}

// ------------------------------------------------------------------ layout

fn status_rect() -> RECT {
    let a = app();
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(a.hwnd, &mut rc) };
    rc.top = rc.bottom - a.status_h;
    rc
}

pub fn invalidate_status() {
    let a = app();
    if a.show_status && !a.hwnd.is_null() {
        let rc = status_rect();
        unsafe { InvalidateRect(a.hwnd, &rc, 0) };
    }
}

pub fn invalidate_tabs() {
    let a = app();
    if a.hwnd.is_null() {
        return;
    }
    unsafe {
        let mut rc: RECT = zeroed();
        GetClientRect(a.hwnd, &mut rc);
        rc.bottom = chrome_h();
        InvalidateRect(a.hwnd, &rc, 0);
    }
}

pub fn layout() {
    let a = app();
    if a.hwnd.is_null() || a.edit.is_null() {
        return;
    }
    unsafe {
        let mut rc: RECT = zeroed();
        GetClientRect(a.hwnd, &mut rc);
        let sh = if a.show_status { a.status_h } else { 0 };
        let top = chrome_h();
        let bottom = (rc.bottom - sh).max(top);
        let hw = if a.home.visible { home::width() } else { 0 };
        home::place(0, top, hw, bottom - top);
        let mw = if a.md.visible || a.web.visible { mdview::width().min((rc.right - hw - scale(160)).max(0)) } else { 0 };
        let ew = (rc.right - hw - mw).max(0);
        let fh = findbar::height();
        findbar::place(hw, top, ew, fh);
        if split::is_open() {
            split::place(RECT { left: hw, top: top + fh, right: hw + ew, bottom: bottom.max(top + fh) });
        } else {
            MoveWindow(a.edit, hw, top + fh, ew, (bottom - top - fh).max(0), 1);
        }
        mdview::place(hw + ew, top, if a.md.visible { mw } else { 0 }, bottom - top);
        webpane::place(hw + ew, top, mw, bottom - top);
        ensure_tab_visible(a.cur);
        InvalidateRect(a.hwnd, null(), 0);
    }
}

pub fn caret_pos() -> (usize, usize) {
    let a = app();
    let (_, e) = get_sel();
    if a.wrap {
        // the control counts rows: with word wrap on, a line is more than one of those
        let (line, start) = gutter::line_at(e);
        return (line + 1, e.saturating_sub(start) + 1);
    }
    let line = sm(a.edit, EM_LINEFROMCHAR, e, 0) as usize;
    let start = sm(a.edit, EM_LINEINDEX, line, 0) as usize;
    (line + 1, e.saturating_sub(start) + 1)
}

/// Keep the window above the others, or let it go back among them, as View > Always on top says.
fn stay_on_top() {
    let a = app();
    let z = if a.on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
    unsafe { SetWindowPos(a.hwnd, z, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

fn update_pos() {
    let a = app();
    if !a.show_status || split::passive() {
        return;
    }
    let p = get_sel();
    if p != a.last_pos {
        a.last_pos = p;
        invalidate_status();
    }
}

pub fn update_title() {
    let a = app();
    if a.hwnd.is_null() {
        return;
    }
    let dirty = is_modified();
    a.docs[a.cur].modified = dirty;
    let t = format!("{}{} - {}", if dirty { "*" } else { "" }, doc_title(a.cur), APP);
    // Untitled notes use the first line. Do not notify the shell on every
    // subsequent character when the window caption has not changed.
    if t != a.last_caption && unsafe { SetWindowTextW(a.hwnd, w(&t).as_ptr()) } != 0 {
        a.last_caption = t;
    }
    invalidate_tabs();
    home::refresh(false);
}

// --------------------------------------------------------------- documents

/// Put the active tab's text away and show tab `i` in the editor.
pub fn switch_to(i: usize) {
    app().last_double = None;
    diagnostics::close();
    let a = app();
    if i >= a.docs.len() {
        return;
    }
    complete::close();
    let live = |d: &Doc| d.buf.is_null() && !d.lazy;
    if !a.split.busy && split::shows(i) {
        split::focus_other(); // it's on screen beside: go there
        return;
    }
    unsafe {
        if i == a.cur && live(&a.docs[i]) {
            return; // already showing
        }
        a.diagnostic_marks = None;
        // The editor's block is either the live text of the current tab
        // (stash it) or a throwaway (startup / just-closed): free it.
        let old = sm(a.edit, EM_GETHANDLE, 0, 0) as HLOCAL;
        let stash = i != a.cur && a.cur < a.docs.len() && live(&a.docs[a.cur]);
        if stash {
            let sel = get_sel();
            let fl = sm(a.edit, EM_GETFIRSTVISIBLELINE, 0, 0) as usize;
            let m = is_modified();
            let d = &mut a.docs[a.cur];
            d.sel = sel;
            d.first_line = fl;
            d.modified = m;
            d.buf = old;
            // Pending flushes own their own reference. Reopen on the next edit.
            d.jfile = None;
        }
        let nd = &mut a.docs[i];
        let h = if nd.buf.is_null() { alloc_text(&[]) } else { core::mem::replace(&mut nd.buf, null_mut()) };
        sm(a.edit, EM_SETHANDLE, h as usize, 0);
        if !stash {
            LocalFree(old);
        }
        a.cur = i;
        let nd = &mut a.docs[i];
        if nd.lazy {
            nd.lazy = false;
            let path = nd.path.clone();
            let (sel, fl) = (nd.sel, nd.first_line);
            let marks = core::mem::take(&mut nd.marks); // a restored tab's bookmarks outlive the load
            if let Err(e) = load_into_cur(&path) {
                // Never leave an empty, writable buffer pointing at an unreadable file.
                let failed = cur_doc();
                failed.path.clear();
                failed.page = None;
                failed.disk = (0, 0);
                msgbox(a.hwnd, &format!("{}\n\n{}", String::from_utf16_lossy(&path), e), MB_ICONWARNING);
            }
            let nd = &mut a.docs[i];
            nd.sel = sel;
            nd.first_line = fl;
            nd.marks = marks;
            gutter::clamp_marks();
        }
        gutter::fit(a.edit);
        let nd = &a.docs[i];
        sm(a.edit, EM_SETMODIFY, nd.modified as usize, 0);
        let (s, e, fl) = (nd.sel.0, nd.sel.1, nd.first_line);
        let len = GetWindowTextLengthW(a.edit) as usize;
        sm(a.edit, EM_SETSEL, s.min(len), e.min(len) as isize);
        let now = sm(a.edit, EM_GETFIRSTVISIBLELINE, 0, 0);
        sm(a.edit, EM_LINESCROLL, 0, fl as isize - now);
    }
    sync_readonly();
    unsafe { InvalidateRect(a.edit, null(), 1) };
    if a.split.busy {
        return; // filling the other pane: the title, status and previews stay with the focused one
    }
    a.last_pos = (usize::MAX, 0);
    ensure_tab_visible(i);
    update_title();
    update_pos();
    invalidate_status();
    home::refresh(true);
    mdview::on_switch();
    webpane::on_switch();
    split::on_switch();
    watch::check(i);
}

/// The active editor refuses typing exactly when its tab is read-only.
pub fn sync_readonly() {
    let a = app();
    if a.edit.is_null() || a.cur >= a.docs.len() {
        return;
    }
    let want = a.docs[a.cur].readonly;
    let is = unsafe { GetWindowLongW(a.edit, GWL_STYLE) } as u32 & ES_READONLY != 0;
    if want != is {
        sm(a.edit, EM_SETREADONLY, want as usize, 0);
    }
}

/// Give the editor the keyboard, if this window has it. In a window that isn't the active one,
/// SetFocus would activate it and could take the foreground from another program.
pub fn focus_edit() {
    if unsafe { !GetFocus().is_null() } {
        unsafe { SetFocus(app().edit) };
    }
}

/// Run an edit the program makes itself (a reload, formatting on open): a read-only tab takes it.
pub fn sys_edit<R>(f: impl FnOnce() -> R) -> R {
    let was = core::mem::replace(&mut app().sys_edit, true);
    let r = f();
    app().sys_edit = was;
    r
}

/// Is the focused tab closed to edits just now? Says so in the menu row when `say`.
pub fn locked(say: bool) -> bool {
    let a = app();
    let no = a.cur < a.docs.len() && a.docs[a.cur].readonly && !a.sys_edit;
    if no && say {
        report(false, "This tab is read-only (File > Read-only)".into());
    }
    no
}

pub fn new_tab() {
    let a = app();
    a.docs.push(Doc::new(alloc_text(&[])));
    schedule_session();
    let n = a.docs.len() - 1;
    switch_to(n);
    unsafe { SetFocus(a.edit) };
}

/// Add a tab holding `text` (already CRLF) without switching to it.
pub fn push_doc(path: Vec<u16>, text: &[u16], modified: bool) -> usize {
    let a = app();
    let mut d = Doc::new(alloc_text(text));
    d.path = path;
    d.modified = modified;
    if modified {
        d.hist.reset(true);
    }
    d.emoji = emoji::may_have(text);
    a.docs.push(d);
    schedule_session();
    a.docs.len() - 1
}

fn is_pristine(i: usize) -> bool {
    let a = app();
    let d = &a.docs[i];
    d.path.is_empty() && !d.lazy && !doc_modified(i) && doc_text(i).is_none_or(|t| t.len == 0)
}

/// Does this tab hold text that exists nowhere else (unsaved edits or an
/// untitled note)?
fn has_unsaved_text(i: usize) -> bool {
    let d = &app().docs[i];
    !d.lazy && (doc_modified(i) || (d.path.is_empty() && doc_text(i).is_some_and(|t| t.len > 0)))
}

/// Close a tab. Never asks: unsaved text goes to Home > Recently closed.
pub fn close_tab(i: usize) {
    let a = app();
    if i >= a.docs.len() {
        return;
    }
    history::snapshot(i, history::Why::Close, true);
    if has_unsaved_text(i) && !session::stash_closed(i) {
        recovery_warning();
        return;
    }
    if a.docs.len() == 1 {
        let sid = a.docs[0].sid;
        session::forget(sid);
        unsafe {
            let fresh = alloc_text(&[]);
            let old = sm(a.edit, EM_GETHANDLE, 0, 0) as HLOCAL;
            sm(a.edit, EM_SETHANDLE, fresh as usize, 0);
            LocalFree(old);
            if !a.docs[0].buf.is_null() {
                LocalFree(a.docs[0].buf);
            }
        }
        a.docs[0] = Doc::new(null_mut());
        schedule_session();
        sync_readonly();
        spell::forget(sid);
        webpane::forget(sid, true);
        mdview::on_switch();
        update_title();
        update_pos();
        invalidate_status();
        session::save_index();
        home::refresh(true);
        return;
    }
    split::removing(i);
    if i == a.cur {
        switch_to(if i + 1 < a.docs.len() { i + 1 } else { i - 1 });
    }
    let d = a.docs.remove(i);
    split::removed(i);
    if !d.buf.is_null() {
        unsafe { LocalFree(d.buf) };
    }
    session::forget(d.sid);
    spell::forget(d.sid);
    webpane::forget(d.sid, true);
    if a.cur > i {
        a.cur -= 1;
    }
    session::save_index();
    update_title();
    home::refresh(true);
}

pub fn open_in_tab(path: &[u16]) {
    let a = app();
    if let Some(i) = a.docs.iter().position(|d| eq_path(&d.path, path)) {
        switch_to(i);
        return;
    }
    let fresh = !is_pristine(a.cur);
    if fresh {
        a.docs.push(Doc::new(alloc_text(&[])));
        switch_to(a.docs.len() - 1);
    }
    match load_into_cur(path) {
        Ok(()) => add_recent(path),
        Err(e) => {
            msgbox(a.hwnd, &format!("{}\n\n{}", String::from_utf16_lossy(path), e), MB_ICONERROR);
            if fresh {
                close_tab(a.cur);
            }
        }
    }
    home::refresh(true);
}

// ------------------------------------------------------------- the editor

fn create_edit(parent: HWND) -> HWND {
    let a = app();
    let mut style = WS_CHILD | WS_VISIBLE | WS_VSCROLL | ES_MULTILINE | ES_AUTOVSCROLL | ES_NOHIDESEL;
    if !a.wrap {
        style |= WS_HSCROLL | ES_AUTOHSCROLL;
    }
    unsafe {
        let e = CreateWindowExW(WS_EX_ACCEPTFILES, w("EDIT").as_ptr(), null(), style, 0, 0, 0, 0, parent, ID_EDIT as HMENU, a.inst, null());
        // The EDIT class draws through its parent's clipping (CS_PARENTDC), which ignores the window
        // region that src/paint.rs uses to keep the control's own drawing off the screen.
        let cs = GetClassLongPtrW(e, GCL_STYLE);
        if cs & CS_PARENTDC as usize != 0 {
            SetClassLongPtrW(e, GCL_STYLE, (cs & !(CS_PARENTDC as usize)) as isize);
        }
        sm(e, EM_SETLIMITTEXT, 0, 0);
        let prev = SetWindowLongPtrW(e, GWLP_WNDPROC, edit_subproc as *const () as isize);
        if a.edit_proc.is_none() {
            a.edit_proc = transmute::<isize, WNDPROC>(prev);
        }
        if !a.font.is_null() {
            sm(e, WM_SETFONT, a.font as usize, 0);
            let m = scale(8) as usize;
            sm(e, EM_SETMARGINS, 3, (m | (m << 16)) as isize);
        }
        e
    }
}

/// Toggle word wrap by moving the text blocks to fresh controls (no copy).
fn set_wrap(on: bool) {
    let a = app();
    if a.wrap == on {
        return;
    }
    a.wrap = on;
    let other = a.split.h;
    let sel2 = (!other.is_null()).then(|| split::as_pane(other, renew_edit));
    let sel = renew_edit();
    apply_theme();
    layout();
    if let Some((s, e)) = sel2 {
        split::as_pane(a.split.h, || set_sel(s, e));
    }
    set_sel(sel.0, sel.1);
    // the old control had the focus (it went to the main window, which hands it on): only then
    if unsafe { !GetFocus().is_null() } {
        unsafe { SetFocus(a.edit) };
    }
}

/// Move the active editor's text block to a fresh control (wrapping is a style the EDIT can't change).
/// Gives the selection, to restore once the control is laid out.
fn renew_edit() -> (usize, usize) {
    let a = app();
    unsafe {
        let old = a.edit;
        let modified = sm(old, EM_GETMODIFY, 0, 0);
        let sel = get_sel();
        let h = sm(old, EM_GETHANDLE, 0, 0);
        let dummy = LocalAlloc(LMEM_MOVEABLE | LMEM_ZEROINIT, 2);
        sm(old, EM_SETHANDLE, dummy as usize, 0);
        let new = create_edit(a.hwnd);
        let fresh = sm(new, EM_GETHANDLE, 0, 0);
        sm(new, EM_SETHANDLE, h as usize, 0);
        LocalFree(fresh as HLOCAL);
        gutter::fit(new);
        sm(new, EM_SETMODIFY, modified as usize, 0);
        a.edit = new;
        split::replaced(old, new);
        DestroyWindow(old);
        sync_readonly();
        sel
    }
}

/// Run a message that may change the text and record it for undo.
unsafe fn recorded(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, kind: undo::Kind) -> LRESULT {
    let a = app();
    if a.undo_busy {
        return unsafe { CallWindowProcW(a.edit_proc, h, m, wp, lp) };
    }
    let (s, e) = get_sel();
    let len0 = unsafe { GetWindowTextLengthW(h) } as usize;
    let lo = s.saturating_sub(16);
    let hi = (e + 16).min(len0);
    let cap: Vec<u16> = {
        let t = Text::get(h);
        let t = t.s();
        t[lo.min(t.len())..hi.min(t.len())].to_vec()
    };
    a.changed = false;
    let web_synced = webpane::synced();
    let r = unsafe { CallWindowProcW(a.edit_proc, h, m, wp, lp) };
    if !a.changed {
        return r;
    }
    let len1 = unsafe { GetWindowTextLengthW(h) } as usize;
    let (_, c) = get_sel();
    let pos = s.min(c);
    let b_old = (c + len0) as isize - len1 as isize;
    let d = cur_doc();
    if b_old < pos as isize || pos < lo || (b_old as usize).saturating_sub(lo) > cap.len() {
        d.hist.reset(true);
        spell::forget(d.sid);
        gutter::clamp_marks();
    } else {
        let removed = cap[pos - lo..b_old as usize - lo].to_vec();
        let inserted = {
            let t = Text::get(h);
            let t = t.s();
            t[pos.min(t.len())..c.min(t.len())].to_vec()
        };
        if !d.emoji && emoji::may_have(&inserted) {
            d.emoji = true;
        }
        journal::record(pos, removed.len(), &inserted);
        spell::edited(pos, removed.len(), &inserted);
        webpane::edited(web_synced, pos, &removed, inserted.len());
        gutter::moved(pos);
        gutter::shift_marks(pos, &removed, &inserted);
        paint::touched(pos, c);
        cur_doc().hist.push(undo::Entry { pos, removed, inserted, sel: (s, e), kind, with_prev: false });
    }
    sm(h, EM_EMPTYUNDOBUFFER, 0, 0);
    r
}

fn apply_replace(s: usize, e: usize, text: &[u16]) {
    let a = app();
    autoedit::forget();
    a.undo_busy = true;
    webpane::will_edit();
    // For the bookmarks to follow (only read when there are any): the lines the change touches, as
    // they were and as they will be. Whole lines, so that a line that moved is seen to have moved.
    let marked: Option<(usize, Vec<u16>, Vec<u16>)> = (!cur_doc().marks.is_empty()).then(|| {
        let t = Text::get(a.edit);
        let t = t.s();
        let (s, e) = (s.min(t.len()), e.min(t.len()));
        let (ls, le) = (lines::line_start(t, s), lines::line_end(t, e).max(e));
        let (ls, le) = if s - ls + le - e <= 1 << 16 { (ls, le) } else { (s, e) };
        let mut new = t[ls..s].to_vec();
        new.extend_from_slice(text);
        new.extend_from_slice(&t[e..le]);
        (ls, t[ls..le].to_vec(), new)
    });
    sm(a.edit, EM_SETSEL, s, e as isize);
    let z = zt(text);
    sm(a.edit, EM_REPLACESEL, 0, z.as_ptr() as isize);
    sm(a.edit, EM_EMPTYUNDOBUFFER, 0, 0);
    a.undo_busy = false;
    gutter::moved(s);
    if let Some((at, old, new)) = marked {
        gutter::shift_marks(at, &old, &new);
    }
    paint::touched(s, s + text.len());
    journal::record(s, e - s, text);
    spell::edited(s, e - s, text);
    if emoji::may_have(text) {
        cur_doc().emoji = true;
    }
}

pub fn do_undo() {
    if locked(true) {
        return;
    }
    paint::held(|| {
        // steps joined to the one before them go back together
        while let Some(e) = cur_doc().hist.pop_undo() {
            apply_replace(e.pos, e.pos + e.inserted.len(), &e.removed);
            set_sel(e.sel.0, e.sel.1);
            let more = e.with_prev;
            cur_doc().hist.push_redo(e);
            if !more {
                break;
            }
        }
    });
    sync_history_modified();
    update_title();
    update_pos();
}

fn sync_history_modified() {
    let dirty = cur_doc().hist.modified();
    if dirty != is_modified() {
        sm(app().edit, EM_SETMODIFY, dirty as usize, 0);
        // A first edit can already have checkpointed the temporary flag.
        session::touch(app().cur);
    }
}

pub fn do_redo() {
    if locked(true) {
        return;
    }
    paint::held(|| {
        while let Some(e) = cur_doc().hist.pop_redo() {
            let c = e.pos + e.inserted.len();
            apply_replace(e.pos, e.pos + e.removed.len(), &e.inserted);
            set_sel(c, c);
            cur_doc().hist.push_undo_raw(e);
            if !cur_doc().hist.redo_joined() {
                break;
            }
        }
    });
    sync_history_modified();
    update_title();
    update_pos();
}

/// The character under a mouse position in the editor (client coordinates packed as in lParam), with
/// the bounds of its visual line: (index, line start, line end). Past the end of a line it is the
/// line end. Found from character positions, which the EDIT gives exactly (EM_CHARFROMPOS gives the
/// nearest gap between characters, and only 16 bits of it).
fn char_under(lp: LPARAM) -> Option<(usize, usize, usize)> {
    char_at_point(app().edit, app().line_h, lp)
}

fn char_at_point(h: HWND, line_h: i32, lp: LPARAM) -> Option<(usize, usize, usize)> {
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    let mut fr: RECT = unsafe { zeroed() };
    sm(h, EM_GETRECT, 0, &mut fr as *mut RECT as isize);
    let first = sm(h, EM_GETFIRSTVISIBLELINE, 0, 0);
    let count = sm(h, EM_GETLINECOUNT, 0, 0).max(1);
    let line = (first + (y - fr.top).div_euclid(line_h.max(1)) as isize).clamp(0, count - 1);
    let ls = sm(h, EM_LINEINDEX, line as usize, 0);
    if ls < 0 {
        return None;
    }
    let ls = ls as usize;
    let le = ls + sm(h, EM_LINELENGTH, ls, 0).max(0) as usize;
    let left = |k: usize| (sm(h, EM_POSFROMCHAR, k, 0) & 0xFFFF) as i16 as i32;
    if le == ls || x < left(ls) {
        return Some((ls, ls, le));
    }
    // the last character that starts at or left of x
    let (mut lo, mut hi) = (ls, le);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if left(mid) <= x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some((lo, ls, le))
}

unsafe extern "system" fn edit_subproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // A message for the other pane of a split view runs with that pane as the active editor.
    let r = split::as_pane(h, || unsafe { pane_msg(h, m, wp, lp) });
    // the caret moved: the other pane shows where its class, id or function is
    if matches!(m, WM_KEYDOWN | WM_CHAR | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK) {
        split::follow();
    }
    r
}

unsafe fn pane_msg(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    diagnostics::event(h, m, wp, lp);
    // A coloured document is painted off screen and shown in one go (src/paint.rs): the control's own
    // one-colour drawing never reaches the screen, so the text can't flash uncoloured.
    match m {
        WM_PAINT if paint::wanted() => {
            paint::on_paint(h);
            mdview::sync();
            webpane::sync();
            return 0;
        }
        WM_ERASEBKGND if paint::wanted() => return 1,
        _ => {}
    }
    let hold = paint::draws(m, wp);
    if hold {
        paint::begin(m);
    }
    let r = unsafe { edit_msg(h, m, wp, lp) };
    if hold {
        paint::end();
    }
    if m == WM_CHAR {
        complete::typed(h, wp as u16); // `name.` opens the list of what it has
    }
    r
}

unsafe fn edit_msg(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let a = app();
    if matches!(m, WM_KILLFOCUS | WM_KEYDOWN | WM_CHAR | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL | WM_SETTEXT | EM_SETHANDLE) {
        a.last_double = None;
    }
    // A read-only tab: the control refuses typing by itself (ES_READONLY); what this code would do
    // to the text on its behalf is refused here.
    if a.cur < a.docs.len() && a.docs[a.cur].readonly && !a.sys_edit {
        let edit = match m {
            WM_CHAR => wp != 3, // Ctrl+C still copies
            WM_KEYDOWN => matches!(wp as u16, VK_DELETE) || (wp as u16 == VK_INSERT && unsafe { GetKeyState(VK_SHIFT as i32) } < 0),
            WM_IME_CHAR | WM_PASTE | WM_CUT | WM_CLEAR | WM_UNDO => true,
            _ => m == EM_REPLACESEL || m == EM_UNDO,
        };
        if edit {
            locked(true); // say why nothing happened
            return 0;
        }
    }
    // Refuse an oversized clipboard operation as a whole, before the EDIT
    // or undo recorder copies it. Never silently insert a truncated prefix.
    if (m == WM_PASTE
        || (m == WM_CHAR && wp == 0x16)
        || (m == WM_KEYDOWN && wp == VK_INSERT as usize && unsafe { GetKeyState(VK_SHIFT as i32) } < 0))
        && a.cur < a.docs.len()
    {
        use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
        let bytes = unsafe {
            if OpenClipboard(h) == 0 {
                return 0;
            }
            let data = GetClipboardData(13);
            let size = if data.is_null() { 0 } else { GlobalSize(data) };
            CloseClipboard();
            size
        };
        let (s, e) = get_sel();
        let kept = (unsafe { GetWindowTextLengthW(h) } as usize).saturating_sub(e - s);
        let limit = if cur_doc().page.is_some() { 1 << 20 } else { 32 << 20 };
        if kept.saturating_add(bytes / 2).saturating_sub(1) > limit {
            report(false, "Paste too large. Save the text as a file and open it in sections.".into());
            return 0;
        }
    }
    // The completion list takes the arrow keys, Tab and Enter while it is open.
    if a.comp.is_some()
        && let Some(r) = complete::before(h, m, wp)
    {
        return r;
    }
    // Anything but typing (a click, the arrow keys, Delete, paste, undo, IME) means no closer that was
    // typed for you is waiting to be stepped over any more.
    match m {
        WM_KEYDOWN
            if matches!(
                wp as u16,
                VK_DELETE | VK_INSERT | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT
            ) =>
        {
            autoedit::forget()
        }
        WM_CHAR if matches!(wp, 0x7F | 0x1A | 0x19 | 0x16 | 0x18) => autoedit::forget(),
        // Ctrl held over a link: the hand pointer (on the first press, not the key's repeats)
        WM_KEYDOWN | WM_KEYUP if wp as u16 == VK_CONTROL && (m == WM_KEYUP || lp & (1 << 30) == 0) => split::ctrl_changed(h),
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_PASTE | WM_CUT | WM_CLEAR | WM_UNDO | WM_IME_CHAR | WM_SETTEXT => autoedit::forget(),
        _ if m == EM_REPLACESEL || m == EM_UNDO || m == EM_SETHANDLE => autoedit::forget(),
        _ => {}
    }
    let r = match m {
        WM_MOUSEWHEEL if (wp & MK_CONTROL) != 0 => {
            let d = (wp >> 16) as u16 as i16;
            set_zoom(a.zoom + if d > 0 { 10 } else { -10 });
            return 0;
        }
        WM_CHAR => match wp {
            0x7F => {
                delete_word(true);
                return 0;
            }
            0x1A => {
                do_undo();
                return 0;
            }
            0x19 => {
                do_redo();
                return 0;
            }
            c if autoedit::on_char(h, c as u16) => 0,
            8 => unsafe { recorded(h, m, wp, lp, undo::Kind::Back) },
            0x16 | 0x18 => unsafe { recorded(h, m, wp, lp, undo::Kind::Other) },
            c if c >= 0x20 || c == 9 || c == 0x0D || c == 0x0A => unsafe { recorded(h, m, wp, lp, undo::Kind::Type) },
            _ => unsafe { CallWindowProcW(a.edit_proc, h, m, wp, lp) },
        },
        WM_IME_CHAR => unsafe { recorded(h, m, wp, lp, undo::Kind::Type) },
        WM_KEYDOWN => {
            let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
            let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
            match wp as u16 {
                VK_DELETE if ctrl => {
                    delete_word(false);
                    return 0;
                }
                VK_SPACE if ctrl => {
                    if lp & (1 << 30) == 0 {
                        complete::invoke(h);
                    }
                    return 0;
                }
                VK_DELETE => unsafe { recorded(h, m, wp, lp, if shift { undo::Kind::Other } else { undo::Kind::Del }) },
                VK_INSERT if shift => unsafe { recorded(h, m, wp, lp, undo::Kind::Other) },
                VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT => {
                    cur_doc().hist.seal();
                    unsafe { CallWindowProcW(a.edit_proc, h, m, wp, lp) }
                }
                _ => unsafe { CallWindowProcW(a.edit_proc, h, m, wp, lp) },
            }
        }
        WM_PASTE | WM_CUT | WM_CLEAR | EM_REPLACESEL => unsafe { recorded(h, m, wp, lp, undo::Kind::Other) },
        WM_UNDO | EM_UNDO => {
            do_undo();
            return 1;
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if selection::begin(h, m, wp, lp) => 0,
        WM_LBUTTONDOWN => {
            cur_doc().hist.seal();
            if wp & MK_CONTROL != 0 {
                split::click_link(lp);
            }
            unsafe { CallWindowProcW(a.edit_proc, h, m, wp, lp) }
        }
        WM_SETCURSOR if split::link_cursor() => return 1,
        WM_MOUSEMOVE if a.drag_selection.is_some() && wp & MK_LBUTTON == 0 => {
            // the button came up without us seeing it: the drag is over
            a.drag_selection = None;
            unsafe { ReleaseCapture() };
            unsafe { CallWindowProcW(a.edit_proc, h, m, wp, lp) }
        }
        WM_MOUSEMOVE if a.drag_selection.is_some() => {
            selection::extend(h, lp);
            0
        }
        WM_LBUTTONUP if a.drag_selection.is_some() => {
            a.drag_selection = None;
            unsafe { ReleaseCapture() };
            0
        }
        WM_CAPTURECHANGED => {
            a.drag_selection = None;
            unsafe { CallWindowProcW(a.edit_proc, h, m, wp, lp) }
        }
        WM_DROPFILES => return sm(a.hwnd, m, wp, lp),
        WM_CONTEXTMENU => {
            context_menu(lp);
            return 0;
        }
        _ => unsafe { CallWindowProcW(a.edit_proc, h, m, wp, lp) },
    };
    match m {
        WM_KEYDOWN | WM_KEYUP | WM_CHAR | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_SETTEXT | WM_PASTE | WM_CUT | WM_CLEAR
        | WM_IME_CHAR => update_pos(),
        WM_MOUSEMOVE if wp & MK_LBUTTON != 0 => update_pos(),
        _ if m == EM_SETSEL || m == EM_REPLACESEL || m == EM_SETHANDLE => update_pos(),
        _ => {}
    }
    match m {
        // the Markdown preview follows the editor's scroll position
        WM_PAINT | WM_CHAR | WM_KEYDOWN | WM_VSCROLL | WM_HSCROLL | WM_MOUSEWHEEL | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP
        | WM_TIMER | WM_SIZE | WM_PASTE | WM_CUT | WM_CLEAR | WM_IME_CHAR => previews_sync(),
        WM_MOUSEMOVE if wp & MK_LBUTTON != 0 => previews_sync(),
        _ if m == EM_SETSEL || m == EM_REPLACESEL || m == EM_LINESCROLL || m == EM_SCROLLCARET || m == EM_SETHANDLE => previews_sync(),
        _ => {}
    }
    r
}

/// Format document / Minify for JSON, JSON Lines, SQL, HTML, CSS and JavaScript: one undoable replacement,
/// in place.
fn format_doc(minify: bool) {
    use syntax::Lang;
    let a = app();
    if locked(true) {
        return;
    }
    let lang = syntax::lang_of(a.cur);
    // (some formatters go by the kind of file: a .env is not laid out like an .ini)
    let ext = {
        let name = file_name(&a.docs[a.cur].path).to_ascii_lowercase();
        name.rsplit_once('.').map_or(String::new(), |(_, e)| e.to_string())
    };
    let res = {
        let t = Text::get(a.edit);
        let s = t.s();
        match (lang, minify) {
            (Lang::Json | Lang::Jsonl, _) => format::json_doc(s, !minify),
            (Lang::Sql, false) => Ok(format::sql(s)),
            (Lang::Html, false) => match syntax::markup(a.cur) {
                Some(xml) => format::html(s, xml),
                None => return,
            },
            (_, false) => match reformat::run(lang, &ext, s) {
                Some(r) => r,
                None => return,
            },
            _ => return,
        }
    };
    match res {
        Ok(o) => {
            let same = Text::get(a.edit).s() == &o[..];
            if !same {
                paint::held(|| {
                    sm(a.edit, EM_SETSEL, 0, -1);
                    replace_sel(&o);
                    set_sel(0, 0);
                    sm(a.edit, EM_SCROLLCARET, 0, 0);
                });
            }
        }
        Err(e) => show_syntax_error(&e),
    }
    trim_ws();
}

/// Select the problem and say where it is, beside the Check syntax button (no dialog).
fn show_syntax_error(e: &format::Error) {
    let a = app();
    let line = sm(a.edit, EM_LINEFROMCHAR, e.pos, 0) as usize;
    let col = e.pos.saturating_sub(sm(a.edit, EM_LINEINDEX, line, 0).max(0) as usize);
    set_sel(e.pos, e.pos + 1);
    report(false, format!("Line {}, column {}: {}", line + 1, col + 1, e.msg));
}

fn report(ok: bool, msg: String) {
    let a = app();
    let d = cur_doc();
    a.check = Some(Checked { sid: d.sid, rev: d.rev, ok, msg });
    invalidate_tabs();
}

/// Check syntax (F7 or the button): runs only when asked. It reads the text in place; the only memory
/// it keeps is the one-line result, dropped at the next edit.
fn check_syntax() {
    use format::Flavor;
    use syntax::Lang;
    let a = app();
    let lang = syntax::lang_of(a.cur);
    let res = {
        let t = Text::get(a.edit);
        let s = t.s();
        match lang {
            Lang::Json | Lang::Jsonl => {
                format::json_check(s).map(|n| if n == 1 { "Valid JSON".to_string() } else { format!("Valid JSON Lines: {n} records") })
            }
            Lang::Sql => format::balance_check(s, Flavor::Sql).map(|_| "No problems found".into()),
            Lang::Css => format::balance_check(s, Flavor::Css).map(|_| "No problems found".into()),
            Lang::Js => {
                format::balance_check(s, Flavor::Js).and_then(|_| diagnostics::check(lang, s, None)).map(|_| "Local checks passed".into())
            }
            Lang::Html => format::html_check(s).map(|_| "No problems found".into()),
            _ if diagnostics::supported(lang) => diagnostics::check(lang, s, None).map(|_| "Local checks passed".into()),
            _ => return,
        }
    };
    match res {
        Ok(msg) => report(true, msg),
        Err(e) => show_syntax_error(&e),
    }
    unsafe { SetFocus(a.edit) };
}

fn previews_sync() {
    mdview::sync();
    webpane::sync();
}

/// Previews show the text as it was when opened, last saved, or last refreshed (Ctrl+R): nothing is
/// re-rendered or re-served while you type.
fn refresh_previews() {
    webpane::on_switch();
    mdview::relayout();
    webpane::refresh();
    if !app().docs.is_empty() && livepreview::url_for(cur_doc().sid).is_some() {
        livepreview::snapshot();
    }
}

/// Open a web or mail link in the user's default app. The shell runs in a helper process: loading it
/// here would cost Notepad tens of MB for good.
pub fn open_url(_hwnd: HWND, url: &str) {
    let ok = url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:");
    if ok && !url.chars().any(|c| c.is_control() || c == '"') {
        helper::open(url);
    }
}

/// The editor's right-click menu; on a misspelt word its suggestions come first. True if something
/// was chosen.
pub fn context_menu(lp: LPARAM) -> bool {
    let a = app();
    unsafe {
        let m = CreatePopupMenu();
        let add = |id: u16, s: &str| {
            AppendMenuW(m, MF_STRING, id as usize, w(s).as_ptr());
        };
        add(ID_UNDO, "&Undo\tCtrl+Z");
        add(ID_REDO, "&Redo\tCtrl+Y");
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        add(ID_CUT, "Cu&t\tCtrl+X");
        add(ID_COPY, "&Copy\tCtrl+C");
        add(ID_PASTE, "&Paste\tCtrl+V");
        add(ID_DELETE, "&Delete\tDel");
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        add(ID_SELALL, "Select &all\tCtrl+A");
        let (mut x, mut y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
        // right-clicked a misspelt word, or the caret is on one
        let under = (lp != -1)
            .then(|| {
                let mut p = POINT { x, y };
                ScreenToClient(a.edit, &mut p);
                char_under(((p.y as u16 as isize) << 16) | p.x as u16 as isize).map(|c| c.0)
            })
            .flatten();
        let offer = if lp == -1 || under.is_some() { spell::menu(m, under) } else { None };
        init_menu(m);
        if lp == -1 {
            if offer.is_some() {
                // opened from the keyboard: the first suggestion is selected, so Enter takes it
                PostMessageW(a.hwnd, WM_KEYDOWN, VK_DOWN as usize, 0);
            }
            let (_, e) = get_sel();
            let pt = sm(a.edit, EM_POSFROMCHAR, e, 0);
            let mut p = POINT { x: (pt & 0xFFFF) as i16 as i32, y: ((pt >> 16) & 0xFFFF) as i16 as i32 + a.line_h };
            ClientToScreen(a.edit, &mut p);
            (x, y) = (p.x, p.y);
        }
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, 0, a.hwnd, null());
        DestroyMenu(m);
        if cmd != 0 && !offer.is_some_and(|o| spell::command(&o, cmd as u16)) {
            on_command(cmd as u16);
        }
        cmd != 0
    }
}

pub fn is_word(c: u16) -> bool {
    c == b'_' as u16 || unsafe { IsCharAlphaNumericW(c) != 0 }
}

/// Word boundary from `i` going back (`back`) or forward.
pub fn word_edge(t: &[u16], i: usize, back: bool) -> usize {
    let sp = |c: u16| c == b' ' as u16 || c == b'\t' as u16;
    let mut i = i.min(t.len());
    if back {
        if i > 0 && t[i - 1] == LF {
            i -= 1;
            if i > 0 && t[i - 1] == CR {
                i -= 1;
            }
            return i;
        }
        while i > 0 && sp(t[i - 1]) {
            i -= 1;
        }
        if i > 0 {
            let k = is_word(t[i - 1]);
            while i > 0 && !sp(t[i - 1]) && t[i - 1] != CR && t[i - 1] != LF && is_word(t[i - 1]) == k {
                i -= 1;
            }
        }
    } else {
        if i < t.len() && t[i] == CR {
            return (i + 2).min(t.len());
        }
        if i < t.len() && !sp(t[i]) {
            let k = is_word(t[i]);
            while i < t.len() && !sp(t[i]) && t[i] != CR && t[i] != LF && is_word(t[i]) == k {
                i += 1;
            }
        }
        while i < t.len() && sp(t[i]) {
            i += 1;
        }
    }
    i
}

/// Ctrl+Backspace / Ctrl+Delete (the stock control inserts a box glyph).
fn delete_word(back: bool) {
    let (s, e) = get_sel();
    if s != e {
        replace_sel(&[]);
        return;
    }
    let edge = {
        let t = Text::get(app().edit);
        word_edge(t.s(), s, back)
    };
    let (a, b) = if back { (edge, s) } else { (s, edge) };
    if a == b {
        return;
    }
    sm(app().edit, EM_SETSEL, a, b as isize);
    replace_sel(&[]);
}

// ------------------------------------------------------------- file I/O

/// Decode `bytes` straight into a moveable LocalAlloc block suitable for
/// EM_SETHANDLE, normalising line endings to CRLF in place.
fn decode(bytes: &[u8]) -> Result<(Enc, Eol, HLOCAL), &'static str> {
    unsafe {
        let (enc, body): (Enc, &[u8]) = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            (Enc::Utf8Bom, &bytes[3..])
        } else if bytes.starts_with(&[0xFF, 0xFE]) {
            (Enc::Utf16Le, &bytes[2..])
        } else if bytes.starts_with(&[0xFE, 0xFF]) {
            (Enc::Utf16Be, &bytes[2..])
        } else if let Some(order) = utf16_order(bytes) {
            (order, bytes)
        } else if bytes.is_empty()
            || MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, bytes.as_ptr(), bytes.len() as i32, null_mut(), 0) > 0
        {
            (Enc::Utf8, bytes)
        } else {
            (Enc::Ansi, bytes)
        };
        decode_body(enc, body)
    }
}

fn decode_body(enc: Enc, body: &[u8]) -> Result<(Enc, Eol, HLOCAL), &'static str> {
    unsafe {
        let wide = matches!(enc, Enc::Utf16Le | Enc::Utf16Be);
        if wide && !body.len().is_multiple_of(2) {
            return Err("Incomplete UTF-16 character at the end of the file.");
        }
        let cp = if enc == Enc::Ansi { CP_ACP } else { CP_UTF8 };
        let n = if wide {
            body.len() / 2
        } else if body.is_empty() {
            0
        } else {
            let count = MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, body.as_ptr(), body.len() as i32, null_mut(), 0);
            if count == 0 {
                return Err("The file could not be decoded without losing characters.");
            }
            count as usize
        };
        let unit = |i: usize| -> u16 {
            if wide {
                let (a, b) = (body[2 * i] as u16, body[2 * i + 1] as u16);
                if enc == Enc::Utf16Le { a | (b << 8) } else { (a << 8) | b }
            } else {
                body[i] as u16
            }
        };
        let units = if wide { n } else { body.len() };
        let mut extra = 0usize;
        let mut counts = [0usize; 3];
        let mut first = [usize::MAX; 3];
        let mut i = 0;
        while i < units {
            let c = unit(i);
            if c == CR || c == LF {
                let index = if c == LF {
                    1
                } else if i + 1 < units && unit(i + 1) == LF {
                    0
                } else {
                    2
                };
                first[index] = first[index].min(i);
                counts[index] += 1;
                if index == 0 {
                    i += 1;
                } else {
                    extra += 1;
                }
            }
            i += 1;
        }
        // Headroom so the EDIT control doesn't realloc (= copy the whole
        // buffer, doubling peak RAM) the moment it takes ownership.
        let total = edit_capacity(n + extra);
        let h = LocalAlloc(LMEM_MOVEABLE, total * 2);
        if h.is_null() {
            return Err("Not enough memory to open the file.");
        }
        let p = LocalLock(h) as *mut u16;
        let dst = p.add(extra);
        if wide {
            for i in 0..n {
                *dst.add(i) = unit(i);
            }
        } else if n > 0 {
            MultiByteToWideChar(cp, 0, body.as_ptr(), body.len() as i32, dst, n as i32);
        }
        // Expand bare CR / LF to CRLF in place: the write cursor never passes
        // the read cursor because the gap equals the number of pending bare EOLs.
        let end = extra + n;
        let (mut r, mut wi) = (extra, 0usize);
        while r < end {
            let c = *p.add(r);
            r += 1;
            if c == CR {
                *p.add(wi) = CR;
                wi += 1;
                if r < end && *p.add(r) == LF {
                    r += 1;
                }
                *p.add(wi) = LF;
                wi += 1;
            } else if c == LF {
                *p.add(wi) = CR;
                *p.add(wi + 1) = LF;
                wi += 2;
            } else {
                *p.add(wi) = if c == 0 { b' ' as u16 } else { c };
                wi += 1;
            }
        }
        *p.add(wi) = 0;
        LocalUnlock(h);
        let mut best = 0;
        for k in 1..3 {
            if counts[k] > counts[best] || (counts[k] == counts[best] && first[k] < first[best]) {
                best = k;
            }
        }
        Ok((enc, EOLS[best].0, h))
    }
}

fn utf16_order(b: &[u8]) -> Option<Enc> {
    let n = b.len().min(4096) & !1;
    if n < 4 {
        return None;
    }
    let (mut odd0, mut even0) = (0, 0);
    for i in (0..n).step_by(2) {
        if b[i] == 0 {
            even0 += 1;
        }
        if b[i + 1] == 0 {
            odd0 += 1;
        }
    }
    let pairs = n / 2;
    if odd0 * 10 > pairs * 4 && even0 * 20 < pairs {
        Some(Enc::Utf16Le)
    } else if even0 * 10 > pairs * 4 && odd0 * 20 < pairs {
        Some(Enc::Utf16Be)
    } else {
        None
    }
}

/// Hand a block to the editor (the active tab), freeing the old one.
fn set_buffer(h: HLOCAL) {
    let a = app();
    let old = sm(a.edit, EM_GETHANDLE, 0, 0);
    sm(a.edit, EM_SETHANDLE, h as usize, 0);
    if old != h as isize {
        unsafe { LocalFree(old as HLOCAL) };
    }
    gutter::fit(a.edit);
    sm(a.edit, EM_SETMODIFY, 0, 0);
}

pub fn read_file(path: &[u16]) -> Result<(Enc, Eol, HLOCAL), String> {
    unsafe {
        let pz = zt(path);
        let f = CreateFileW(
            pz.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_SEQUENTIAL_SCAN,
            null_mut(),
        );
        if f == INVALID_HANDLE_VALUE {
            return Err(sys_error(GetLastError()));
        }
        let mut size = 0i64;
        if GetFileSizeEx(f, &mut size) == 0 {
            let err = GetLastError();
            CloseHandle(f);
            return Err(sys_error(err));
        }
        if size >= paged::THRESHOLD as i64 {
            CloseHandle(f);
            return Err("Open this large file in sections using File > Open.".into());
        }
        let mut map = null_mut();
        let mut view = MEMORY_MAPPED_VIEW_ADDRESS { Value: null_mut() };
        if size > 0 {
            map = CreateFileMappingW(f, null(), PAGE_READONLY, 0, 0, null());
            if !map.is_null() {
                view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
            }
            if view.Value.is_null() {
                let e = GetLastError();
                if !map.is_null() {
                    CloseHandle(map);
                }
                CloseHandle(f);
                return Err(sys_error(e));
            }
        }
        let bytes: &[u8] = if size > 0 { core::slice::from_raw_parts(view.Value as *const u8, size as usize) } else { &[] };
        let res = decode(bytes);
        if !view.Value.is_null() {
            UnmapViewOfFile(view);
        }
        if !map.is_null() {
            CloseHandle(map);
        }
        CloseHandle(f);
        res.map_err(String::from)
    }
}

/// Load a file into the active tab.
fn load_into_cur(path: &[u16]) -> Result<(), String> {
    let disk = watch::stamp(path);
    let (page, enc, eol, h) = if disk.1 >= paged::THRESHOLD {
        let d = cur_doc();
        let resume = d.page.filter(|_| d.disk == disk && eq_path(&d.path, path)).map(|p| (p, d.enc));
        let (page, enc, eol, h) = paged::open_at(path, disk.1, resume)?;
        (Some(page), enc, eol, h)
    } else {
        let (enc, eol, h) = read_file(path)?;
        (None, enc, eol, h)
    };
    let emoji = {
        let t = Text::of(h);
        emoji::may_have(t.s())
    };
    set_buffer(h);
    let a = app();
    let d = cur_doc();
    d.page = page;
    d.jbase = false;
    d.jfile = None;
    d.enc = enc;
    d.eol = eol;
    d.detected_enc = d.detected_enc.map(|_| enc);
    d.detected_eol = d.detected_eol.map(|_| eol);
    d.path = path.to_vec();
    d.target = None;
    d.disk = disk;
    d.disk_note = 0;
    d.marks.clear();
    d.hist.reset(false);
    spell::forget(d.sid);
    webpane::forget(d.sid, false);
    d.emoji = emoji;
    d.modified = false;
    d.bump_revision();
    set_sel(0, 0);
    a.last_pos = (usize::MAX, 0);
    if page.is_none() {
        auto_format();
    }
    update_title();
    update_pos();
    invalidate_status();
    // Loading a file can change the syntax of a reused empty tab.
    webpane::on_switch();
    Ok(())
}

/// JSON, JSONL, SQL and HTML files open formatted (Format > Format files on open, on by default), with
/// the same rules as Format document. It is one undo
/// step, the file on disk is untouched, and the tab still counts as saved: it shows the same data.
/// Invalid JSON and very large files are left exactly as they are.
fn auto_format() {
    use syntax::Lang;
    const MAX: usize = 4 << 20; // UTF-16 units: past this, formatting would cost too much memory
    let a = app();
    let lang = syntax::lang_of(a.cur);
    if !a.fmt_open || !matches!(lang, Lang::Json | Lang::Jsonl | Lang::Sql | Lang::Html) {
        return;
    }
    // a language that was only guessed from the text doesn't rewrite a file (JSON can't be mistaken)
    if syntax::guessed(a.cur) && !matches!(lang, Lang::Json | Lang::Jsonl) {
        return;
    }
    let o = {
        let t = Text::get(a.edit);
        let s = t.s();
        if s.is_empty() || s.len() > MAX {
            return;
        }
        let r = match lang {
            Lang::Sql => Ok(format::sql(s)),
            Lang::Html if syntax::markup(a.cur) == Some(false) && !a.docs[a.cur].path.is_empty() => format::html(s, false),
            Lang::Html => return,
            _ => format::json_doc(s, true),
        };
        match r {
            Ok(o) if o[..] != *s => o,
            _ => return,
        }
    };
    sys_edit(|| {
        sm(a.edit, EM_SETSEL, 0, -1);
        replace_sel(&o);
    });
    set_sel(0, 0);
    sm(a.edit, EM_SCROLLCARET, 0, 0);
    let d = cur_doc();
    d.hist.mark_saved();
    d.modified = false;
    sm(a.edit, EM_SETMODIFY, 0, 0);
}

struct Writer {
    f: HANDLE,
    enc: Enc,
    stage: Vec<u16>,
    out: Vec<u8>,
    ok: bool,
}
impl Writer {
    fn raw(&mut self, b: &[u8]) {
        if !self.ok || b.is_empty() {
            return;
        }
        let mut done = 0u32;
        self.ok = unsafe { WriteFile(self.f, b.as_ptr(), b.len() as u32, &mut done, null_mut()) } != 0 && done as usize == b.len();
    }
    fn flush(&mut self, keep_surrogate: bool) {
        let mut carry = None;
        if keep_surrogate
            && let Some(&last) = self.stage.last()
            && (0xD800..0xDC00).contains(&last)
        {
            carry = self.stage.pop();
        }
        let s = &self.stage;
        self.out.clear();
        match self.enc {
            Enc::Utf16Le => s.iter().for_each(|c| self.out.extend(c.to_le_bytes())),
            Enc::Utf16Be => s.iter().for_each(|c| self.out.extend(c.to_be_bytes())),
            _ if !s.is_empty() => unsafe {
                let cp = if self.enc == Enc::Ansi { CP_ACP } else { CP_UTF8 };
                let need = WideCharToMultiByte(cp, 0, s.as_ptr(), s.len() as i32, null_mut(), 0, null(), null_mut());
                self.out.resize(need as usize, 0);
                if need == 0
                    || WideCharToMultiByte(cp, 0, s.as_ptr(), s.len() as i32, self.out.as_mut_ptr(), need, null(), null_mut()) != need
                {
                    self.ok = false;
                }
            },
            _ => {}
        }
        let out = core::mem::take(&mut self.out);
        self.raw(&out);
        self.out = out;
        self.stage.clear();
        if let Some(c) = carry {
            self.stage.push(c);
        }
    }
}

fn ansi_lossy(t: &[u16]) -> bool {
    if unsafe { GetACP() } == CP_UTF8 {
        return false;
    }
    t.chunks(32768).any(|c| unsafe {
        let mut used: BOOL = 0;
        let n = WideCharToMultiByte(CP_ACP, WC_NO_BEST_FIT_CHARS, c.as_ptr(), c.len() as i32, null_mut(), 0, null(), &mut used);
        n == 0 || used != 0
    })
}

/// Stage a complete sibling file, flush it and publish in one operation.
/// Never open the destination for writing, even when a rename fails.
fn atomic_save<T>(dest: &[u16], write: impl FnOnce(&mut std::fs::File) -> std::io::Result<T>) -> std::io::Result<T> {
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt};
    let target = std::path::PathBuf::from(std::ffi::OsString::from_wide(dest));
    let existed = target.try_exists()?;
    let original = watch::stamp(dest);
    if existed && original.0 == 0 {
        return Err(std::io::Error::other("Cannot verify the original file."));
    }
    let tmp = target.with_file_name(format!(".notepad-{:016x}.tmp", session::new_id()));
    let mut file = std::fs::OpenOptions::new().create_new(true).write(true).share_mode(0).open(&tmp)?;
    let result = (|| {
        let value = write(&mut file)?;
        file.sync_all()?;
        drop(file);
        let from = zt(&session::os(&tmp));
        let to = zt(dest);
        if existed {
            // A short sharing conflict can outlive the last reader. Only
            // retry errors that leave both files in place. Never truncate
            // the destination or publish over a detected external edit.
            let mut delays = [10, 25, 50, 100, 150].into_iter();
            loop {
                if watch::stamp(dest) != original {
                    return Err(std::io::Error::other("The destination changed during save."));
                }
                if unsafe { ReplaceFileW(to.as_ptr(), from.as_ptr(), null(), 0, null(), null()) } != 0 {
                    break;
                }
                let error = std::io::Error::last_os_error();
                let Some(ms) = delays.next() else { return Err(error) };
                if !matches!(error.raw_os_error(), Some(32 | 33 | 1175)) || !tmp.is_file() {
                    return Err(error);
                }
                std::thread::sleep(std::time::Duration::from_millis(ms));
            }
        } else if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(value)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

fn write_text(file: &mut std::fs::File, enc: Enc) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    let a = app();
    let d = cur_doc();
    {
        let f = file.as_raw_handle();
        let mut wr = Writer { f, enc, stage: Vec::with_capacity(32768), out: Vec::new(), ok: true };
        match enc {
            Enc::Utf8Bom => wr.raw(&[0xEF, 0xBB, 0xBF]),
            Enc::Utf16Le => wr.raw(&[0xFF, 0xFE]),
            Enc::Utf16Be => wr.raw(&[0xFE, 0xFF]),
            _ => {}
        }
        {
            let t = Text::get(a.edit);
            let t = t.s();
            let mut i = 0;
            while i < t.len() {
                let c = t[i];
                if c == CR || c == LF {
                    match d.eol {
                        Eol::Crlf => wr.stage.extend([CR, LF]),
                        Eol::Lf => wr.stage.push(LF),
                        Eol::Cr => wr.stage.push(CR),
                    }
                    i += if c == CR && t.get(i + 1) == Some(&LF) { 2 } else { 1 };
                } else {
                    wr.stage.push(c);
                    i += 1;
                }
                if wr.stage.len() >= 32760 {
                    wr.flush(true);
                }
            }
            wr.flush(false);
        }
        if wr.ok { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }
}

/// Save the active tab via a sibling temp file + ReplaceFile so a failed save
/// never truncates the original.
fn write_file(path: &[u16]) -> bool {
    if let Some(page) = cur_doc().page {
        return paged::save(path, page);
    }
    let a = app();
    let mut enc = cur_doc().enc;
    if enc == Enc::Ansi {
        let lossy = {
            let t = Text::get(a.edit);
            ansi_lossy(t.s())
        };
        if lossy && cur_doc().detected_enc.is_none() {
            enc = Enc::Utf8;
        } else if lossy
            && msgbox(
                a.hwnd,
                "This file contains characters that can't be represented in ANSI and will be lost.\n\nSave anyway? (Choose No and switch Format > Encoding to UTF-8 to keep them.)",
                MB_YESNO | MB_ICONWARNING,
            ) != IDYES
        {
            return false;
        }
    }
    watch::before_save(path);
    let result = atomic_save(path, |f| write_text(f, enc));
    match result {
        Ok(()) => {
            sm(a.edit, EM_SETMODIFY, 0, 0);
            let d = cur_doc();
            let renamed = !eq_path(&d.path, path);
            d.enc = enc;
            d.detected_enc = d.detected_enc.map(|_| enc);
            d.detected_eol = d.detected_eol.map(|_| d.eol);
            invalidate_status();
            d.path = path.to_vec();
            if renamed && d.target.is_some_and(|(_, v)| v != 0) {
                diagnostics::saved_as(d);
            } else if renamed {
                d.target = None;
            }
            d.hist.mark_saved();
            d.bump_revision();
            watch::seen(a.cur);
            add_recent(path);
            history::snapshot(a.cur, history::Why::Save, true);
            refresh_previews();
            update_title();
            true
        }
        Err(e) => {
            msgbox(a.hwnd, &format!("Couldn't save {}\n\n{}", String::from_utf16_lossy(path), e), MB_ICONERROR);
            false
        }
    }
}

/// The Open or Save dialog, shown by a helper process (see helper.rs) so the Explorer shell it loads
/// never lives in Notepad.
fn file_dialog(save: bool) -> Option<Vec<u16>> {
    let a = app();
    let init: Vec<u16> = if !save {
        Vec::new()
    } else {
        let d = cur_doc();
        if d.path.is_empty() {
            let lang = syntax::lang_of(a.cur);
            save_name::suggest(lang, Text::get(a.edit).s()).encode_utf16().collect()
        } else {
            d.path.clone()
        }
    };
    let r = helper::pick(save, &init);
    trim_ws();
    r
}

pub fn save() -> bool {
    let d = cur_doc();
    if d.path.is_empty() {
        save_as()
    } else {
        let p = d.path.clone();
        write_file(&p)
    }
}

fn save_as() -> bool {
    match file_dialog(true) {
        Some(p) => write_file(&p),
        None => false,
    }
}

fn save_all() {
    let a = app();
    let back = a.cur;
    for i in 0..a.docs.len() {
        if doc_modified(i) {
            switch_to(i);
            if !save() {
                return;
            }
        }
    }
    switch_to(back);
}

fn insert_time_date() {
    if locked(true) {
        return;
    }
    let mut tb = [0u16; 64];
    let mut db = [0u16; 64];
    unsafe {
        let tn = GetTimeFormatEx(null(), TIME_NOSECONDS, null(), null(), tb.as_mut_ptr(), 64);
        let dn = GetDateFormatEx(null(), DATE_SHORTDATE, null(), null(), db.as_mut_ptr(), 64, null());
        let mut s: Vec<u16> = tb[..(tn.max(1) - 1) as usize].to_vec();
        s.push(b' ' as u16);
        s.extend_from_slice(&db[..(dn.max(1) - 1) as usize]);
        replace_sel(&s);
    }
}

fn new_window() {
    unsafe {
        let mut path = [0u16; 1024];
        GetModuleFileNameW(null_mut(), path.as_mut_ptr(), path.len() as u32);
        let mut cl = w(&format!("\"{}\" /new", String::from_utf16_lossy(&path[..wlen(path.as_ptr())])));
        let mut si: STARTUPINFOW = zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = zeroed();
        if CreateProcessW(path.as_ptr(), cl.as_mut_ptr(), null(), null(), 0, 0, null(), null(), &si, &mut pi) != 0 {
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
    }
}

// --------------------------------------------------------------- tab strip
//
// Two chrome rows, Windows 11 style: the tab strip (on the chrome colour)
// and a flat menu row on the editor colour that the active tab flows into.

pub fn tab_h() -> i32 {
    scale(40)
}

pub fn menu_h() -> i32 {
    scale(36)
}

/// Height of all chrome above the editor.
pub fn chrome_h() -> i32 {
    tab_h() + menu_h()
}

pub fn home_btn_rect() -> RECT {
    let s = scale(32);
    let top = (tab_h() - s) / 2;
    RECT { left: scale(6), top, right: scale(6) + s, bottom: top + s }
}

struct Strip {
    /// Viewport the tabs scroll inside.
    area: RECT,
    rects: Vec<RECT>,
    plus: RECT,
    /// Scroll buttons, present only when the tabs overflow.
    left: Option<RECT>,
    right: Option<RECT>,
}

fn tab_min() -> i32 {
    scale(112) // always room for a title and the close button
}

fn strip() -> Strip {
    let a = app();
    let mut cr: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(a.hwnd, &mut cr) };
    let n = a.docs.len().max(1) as i32;
    let btn = scale(32);
    let top = scale(6);
    let bt = (tab_h() - btn) / 2 + scale(2);
    let x0 = home_btn_rect().right + scale(6);
    let x1 = cr.right - caption_w() - scale(40); // caption buttons, and room to drag the window by
    let fit = x1 - x0 - btn - scale(6);
    let sq = |x: i32, w: i32| RECT { left: x, top: bt, right: x + w, bottom: bt + btn };
    if fit / n >= tab_min() {
        a.tab_scroll = 0;
        let tw = (fit / n).min(scale(240));
        let rects = (0..n).map(|i| RECT { left: x0 + i * tw, top, right: x0 + (i + 1) * tw, bottom: tab_h() }).collect();
        let px = x0 + n * tw + scale(4);
        return Strip {
            area: RECT { left: x0, top: 0, right: x0 + n * tw, bottom: tab_h() },
            rects,
            plus: sq(px, btn),
            left: None,
            right: None,
        };
    }
    // overflow: [<] tabs… [>] [+]
    let arrow = scale(28);
    let plus = sq(x1 - btn, btn);
    let right = sq(plus.left - scale(4) - arrow, arrow);
    let left = sq(x0, arrow);
    let area = RECT { left: left.right + scale(2), top: 0, right: right.left - scale(2), bottom: tab_h() };
    let tw = tab_min();
    let max = (n * tw - (area.right - area.left)).max(0);
    a.tab_scroll = a.tab_scroll.clamp(0, max);
    let rects = (0..n)
        .map(|i| RECT { left: area.left - a.tab_scroll + i * tw, top, right: area.left - a.tab_scroll + (i + 1) * tw, bottom: tab_h() })
        .collect();
    Strip { area, rects, plus, left: Some(left), right: Some(right) }
}

/// Scroll the strip so tab `i` is fully visible.
pub fn ensure_tab_visible(i: usize) {
    let a = app();
    if a.hwnd.is_null() {
        return;
    }
    let s = strip();
    if s.left.is_none() || i >= s.rects.len() {
        return;
    }
    let r = s.rects[i];
    if r.left < s.area.left {
        a.tab_scroll -= s.area.left - r.left;
    } else if r.right > s.area.right {
        a.tab_scroll += r.right - s.area.right;
    }
    invalidate_tabs();
}

fn scroll_tabs(px: i32) {
    app().tab_scroll += px;
    let _ = strip(); // clamps
    invalidate_tabs();
}

fn close_rect(tab: &RECT) -> RECT {
    let s = scale(24);
    let cy = (tab.top + tab.bottom) / 2;
    RECT { left: tab.right - scale(8) - s, top: cy - s / 2, right: tab.right - scale(8), bottom: cy + s / 2 }
}

pub fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

const MENUS: [(&str, char); 4] = [("File", 'f'), ("Edit", 'e'), ("Format", 'o'), ("View", 'v')];

fn menu_btn_rects() -> Vec<RECT> {
    let a = app();
    let h = scale(30);
    let top = tab_h() + (menu_h() - h) / 2;
    let mut x = scale(6);
    unsafe {
        let dc = GetDC(a.hwnd);
        let v = MENUS
            .iter()
            .map(|(label, _)| {
                let wdt = text_width(dc, label, a.ui_font) + scale(24);
                let r = RECT { left: x, top, right: x + wdt, bottom: top + h };
                x += wdt + scale(2);
                r
            })
            .collect();
        ReleaseDC(a.hwnd, dc);
        v
    }
}

fn hit_test(x: i32, y: i32) -> Hit {
    if y >= tab_h() && y < chrome_h() {
        if let Some(i) = menu_btn_rects().iter().position(|r| pt_in(r, x, y)) {
            return Hit::Menu(i);
        }
        let mut cr: RECT = unsafe { zeroed() };
        unsafe { GetClientRect(app().hwnd, &mut cr) };
        return if check_btn_rect(cr.right).is_some_and(|r| pt_in(&r, x, y)) { Hit::Check } else { Hit::None };
    }
    if y >= tab_h() {
        return Hit::None;
    }
    if pt_in(&home_btn_rect(), x, y) {
        return Hit::Home;
    }
    let s = strip();
    if s.left.is_some_and(|r| pt_in(&r, x, y)) {
        return Hit::ScrollL;
    }
    if s.right.is_some_and(|r| pt_in(&r, x, y)) {
        return Hit::ScrollR;
    }
    if pt_in(&s.plus, x, y) {
        return Hit::Plus;
    }
    if pt_in(&s.area, x, y) {
        for (i, r) in s.rects.iter().enumerate() {
            if pt_in(r, x, y) {
                return if pt_in(&close_rect(r), x, y) { Hit::Close(i) } else { Hit::Tab(i) };
            }
        }
    }
    Hit::None
}

fn paint_chrome(dc: HDC, width: i32) {
    let a = app();
    let p = pal();
    fill(dc, &RECT { left: 0, top: 0, right: width, bottom: tab_h() }, p.chrome);
    let hb = home_btn_rect();
    if a.hover == Hit::Home || a.home.visible {
        round(dc, &hb, p.hover, p.hover, scale(8));
    }
    glyph(dc, G_HOME, &hb, if a.home.visible { p.accent } else { p.text }, false);

    let s = strip();
    unsafe {
        let clip = CreateRectRgn(s.area.left, 0, s.area.right, tab_h() + scale(12));
        SelectClipRgn(dc, clip);
        for (i, r) in s.rects.iter().enumerate() {
            if r.right < s.area.left || r.left > s.area.right {
                continue;
            }
            let active = i == a.cur;
            let hot = matches!(a.hover, Hit::Tab(j) | Hit::Close(j) if j == i);
            let beside = split::shows(i);
            let inner = RECT { left: r.left + scale(2), right: r.right - scale(2), ..*r };
            if active {
                round(dc, &RECT { bottom: r.bottom + scale(12), ..inner }, p.editor, p.editor, scale(16));
            } else if beside {
                // on screen in the other pane of a split view
                round(dc, &RECT { top: r.top + scale(2), bottom: r.bottom - scale(4), ..inner }, p.editor, p.border, scale(10));
            } else if hot {
                round(dc, &RECT { top: r.top + scale(2), bottom: r.bottom - scale(4), ..inner }, p.hover, p.hover, scale(10));
            } else if i + 1 != a.cur && i + 1 < s.rects.len() {
                let mid = (r.top + r.bottom) / 2;
                fill(dc, &RECT { left: r.right - 1, right: r.right, top: mid - scale(8), bottom: mid + scale(6) }, p.border);
            }
            let c = close_rect(r);
            let tr = RECT { left: r.left + scale(14), right: c.left - scale(4), bottom: r.bottom - scale(2), ..*r };
            let title = doc_title(i);
            text_out(
                dc,
                &title,
                &tr,
                if active || hot || beside { p.text } else { p.dim },
                if active { a.ui_bold } else { a.ui_font },
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
            let cr2 = RECT { top: c.top - scale(1), bottom: c.bottom - scale(1), ..c };
            let modified = doc_modified(i);
            if a.hover == Hit::Close(i) {
                round(dc, &cr2, p.border, p.border, scale(6));
            }
            if hot || (active && !modified) {
                glyph(dc, G_CLOSE, &cr2, p.text, true);
            } else if modified {
                let cx = (c.left + c.right) / 2;
                let cy = (cr2.top + cr2.bottom) / 2;
                let rad = scale(4);
                round(dc, &RECT { left: cx - rad, top: cy - rad, right: cx + rad, bottom: cy + rad }, p.dim, p.dim, rad * 2);
            }
        }
        SelectClipRgn(dc, null_mut());
        DeleteObject(clip as HGDIOBJ);
    }
    let btn = |dc: HDC, r: &RECT, hit: Hit, g: u16, enabled: bool| {
        if a.hover == hit && enabled {
            round(dc, r, p.hover, p.hover, scale(8));
        }
        glyph(dc, g, r, if enabled { p.text } else { p.border }, hit != Hit::Plus);
    };
    if let (Some(l), Some(r)) = (s.left, s.right) {
        let max_scroll = s.rects.last().map_or(0, |x| x.right) > s.area.right;
        btn(dc, &l, Hit::ScrollL, G_LEFT, a.tab_scroll > 0);
        btn(dc, &r, Hit::ScrollR, G_RIGHT, max_scroll);
    }
    btn(dc, &s.plus, Hit::Plus, G_ADD, true);

    // caption buttons: flat, like Windows 11's own, in the chrome colours
    for (ht, r) in cap_rects(width) {
        let hot = a.cap_hover == ht;
        let down = hot && a.cap_down == ht;
        let close = ht == HTCLOSE;
        if hot {
            let bg = match (close, down) {
                (true, false) => 0x1C2BC4, // #C42B1C
                (true, true) => 0x3140C8,
                (false, false) => p.hover,
                (false, true) => p.border,
            };
            fill(dc, &r, bg);
        }
        let g = match ht {
            HTMINBUTTON => G_MIN,
            HTMAXBUTTON if unsafe { IsZoomed(a.hwnd) } != 0 => G_RESTORE,
            HTMAXBUTTON => G_MAX,
            _ => G_X,
        };
        glyph(
            dc,
            g,
            &r,
            if close && hot {
                0xFFFFFF
            } else if a.active {
                p.text
            } else {
                p.dim
            },
            false,
        );
    }

    // menu row, on the editor colour so the active tab flows into it
    let row = RECT { left: 0, top: tab_h(), right: width, bottom: chrome_h() };
    fill(dc, &row, p.editor);
    fill(dc, &RECT { top: row.bottom - 1, ..row }, p.border);
    for (i, r) in menu_btn_rects().iter().enumerate() {
        let open = a.menu_open == Some(i);
        if open || a.hover == Hit::Menu(i) {
            round(dc, r, p.hover, p.hover, scale(8));
        }
        text_out(dc, MENUS[i].0, r, p.text, a.ui_font, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
    if let Some(r) = check_btn_rect(width) {
        if a.hover == Hit::Check {
            round(dc, &r, p.hover, p.hover, scale(8));
        }
        let ir = RECT { left: r.left + scale(8), right: r.left + scale(24), ..r };
        glyph(dc, G_CHECK, &ir, p.text, true);
        let tr = RECT { left: ir.right + scale(6), right: r.right - scale(8), ..r };
        text_out(dc, check_label(), &tr, p.text, a.ui_font, DT_SINGLELINE | DT_VCENTER);
        // the last result, for as long as the text is unchanged
        let d = cur_doc();
        let said = match &a.check {
            _ if update::busy() => Some(("Checking for updates...".into(), true)),
            Some(c) if c.sid == d.sid && c.rev == d.rev => Some((c.msg.clone(), c.ok)),
            _ => spell::status(),
        }
        .or_else(|| watch::note().map(|m| (m.to_string(), false)));
        if let Some((msg, ok)) = said {
            let start = menu_btn_rects().last().map_or(0, |m| m.right) + scale(16);
            let rr = RECT { left: start, right: r.left - scale(10), ..r };
            text_out(dc, &msg, &rr, if ok { p.accent } else { p.bad }, a.ui_font, DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS);
        }
    }
}

/// The button at the right of the menu row: Check syntax where there is a syntax, Check spelling in text.
fn check_label() -> &'static str {
    if checkable() { "Check syntax" } else { "Check spelling" }
}

/// The languages Check syntax knows.
fn checkable() -> bool {
    let a = app();
    !a.docs.is_empty() && diagnostics::supported(syntax::lang_of(a.cur))
}

/// The Check syntax button, right-aligned in the menu row; only for a language it can check, and only
/// when the window is wide enough to show it beside the menus.
fn check_btn_rect(width: i32) -> Option<RECT> {
    let a = app();
    if a.docs.is_empty() {
        return None;
    }
    let h = scale(30);
    let top = tab_h() + (menu_h() - h) / 2;
    let tw = unsafe {
        let dc = GetDC(a.hwnd);
        let w = text_width(dc, check_label(), a.ui_font);
        ReleaseDC(a.hwnd, dc);
        w
    };
    let w = tw + scale(46);
    let r = RECT { left: width - scale(8) - w, top, right: width - scale(8), bottom: top + h };
    let menus = menu_btn_rects().last().map_or(0, |m| m.right);
    (r.left > menus + scale(8)).then_some(r)
}

// ------------------------------------------------------------------ caption
//
// There is no system title bar: the tab strip is the title bar. Windows still does the dragging,
// snapping (including the Snap Layouts flyout on the maximize button), the system menu and the resize
// borders; this code only says which part of the strip is which and draws three buttons.

fn cap_w() -> i32 {
    scale(46)
}

fn caption_w() -> i32 {
    3 * cap_w()
}

/// Minimize, maximize/restore and close, right-aligned in the tab row.
fn cap_rects(width: i32) -> [(u32, RECT); 3] {
    let (w, h) = (cap_w(), tab_h());
    let r = |i: i32| RECT { left: width - (3 - i) * w, top: 0, right: width - (2 - i) * w, bottom: h };
    [(HTMINBUTTON, r(0)), (HTMAXBUTTON, r(1)), (HTCLOSE, r(2))]
}

fn is_cap(ht: u32) -> bool {
    matches!(ht, HTMINBUTTON | HTMAXBUTTON | HTCLOSE)
}

/// How far Windows hangs a maximized window off the screen at the top.
fn frame_y(hwnd: HWND) -> i32 {
    let dpi = compat::window_dpi(hwnd);
    compat::metric(SM_CYFRAME, dpi) + compat::metric(SM_CXPADDEDBORDER, dpi)
}

/// What a point in the client area is, for Windows: a caption button, the top resize border, the
/// draggable title area, or ours.
fn nc_hit(x: i32, y: i32) -> u32 {
    let a = app();
    if !(0..tab_h()).contains(&y) {
        return HTCLIENT;
    }
    let mut cr: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(a.hwnd, &mut cr) };
    if unsafe { IsZoomed(a.hwnd) } == 0 && y < compat::metric(SM_CYSIZEFRAME, a.dpi) {
        let corner = scale(16);
        return if x < corner {
            HTTOPLEFT
        } else if x >= cr.right - corner {
            HTTOPRIGHT
        } else {
            HTTOP
        };
    }
    if let Some((ht, _)) = cap_rects(cr.right).into_iter().find(|(_, r)| pt_in(r, x, y)) {
        return ht;
    }
    if hit_test(x, y) == Hit::None { HTCAPTION } else { HTCLIENT }
}

pub fn track_leave(h: HWND) {
    unsafe {
        let mut t: TRACKMOUSEEVENT = zeroed();
        t.cbSize = size_of::<TRACKMOUSEEVENT>() as u32;
        t.dwFlags = TME_LEAVE;
        t.hwndTrack = h;
        TrackMouseEvent(&mut t);
    }
}

fn chrome_mouse(m: u32, x: i32, y: i32) {
    let a = app();
    match m {
        WM_MOUSEMOVE => {
            if let Some(from) = a.drag {
                let s = strip();
                if let Some(to) = s.rects.iter().position(|r| x >= r.left && x < r.right)
                    && to != from
                    && to < a.docs.len()
                {
                    let d = a.docs.remove(from);
                    a.docs.insert(to, d);
                    split::moved(from, to);
                    a.cur = to;
                    a.drag = Some(to);
                    invalidate_tabs();
                    home::refresh(true);
                }
                if s.left.is_some() {
                    if x < s.area.left {
                        scroll_tabs(-scale(12));
                    } else if x > s.area.right {
                        scroll_tabs(scale(12));
                    }
                }
                return;
            }
            let h = hit_test(x, y);
            if h != a.hover {
                a.hover = h;
                invalidate_tabs();
            }
            if !a.tracking {
                a.tracking = true;
                track_leave(a.hwnd);
            }
        }
        WM_MOUSELEAVE => {
            a.tracking = false;
            if a.hover != Hit::None {
                a.hover = Hit::None;
                invalidate_tabs();
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => match hit_test(x, y) {
            Hit::Tab(i) => {
                switch_to(i);
                a.drag = Some(i);
                unsafe {
                    SetCapture(a.hwnd);
                    SetFocus(a.edit);
                }
            }
            Hit::Close(i) => close_tab(i),
            Hit::Plus => new_tab(),
            Hit::Home => on_command(ID_HOME),
            Hit::ScrollL => scroll_tabs(-tab_min()),
            Hit::ScrollR => scroll_tabs(tab_min()),
            Hit::Menu(i) => open_menu(i, false),
            Hit::Check => on_command(ID_CHECK),
            Hit::None => {}
        },
        WM_LBUTTONUP => {
            if a.drag.take().is_some() {
                unsafe { ReleaseCapture() };
                session::save_index();
            }
        }
        WM_MBUTTONUP => {
            if let Hit::Tab(i) | Hit::Close(i) = hit_test(x, y) {
                close_tab(i);
            }
        }
        WM_RBUTTONUP => {
            if let Hit::Tab(i) | Hit::Close(i) = hit_test(x, y) {
                tab_menu(i, x, y);
            }
        }
        _ => {}
    }
}

/// Right-click menu on a tab.
fn tab_menu(i: usize, x: i32, y: i32) {
    const CLOSE: usize = 1;
    const OTHERS: usize = 2;
    const RIGHT: usize = 3;
    const ALL: usize = 4;
    const REOPEN: usize = 5;
    const HISTORY: usize = 6;
    const COPY_PATH: usize = 7;
    const FOLDER: usize = 8;
    const DUP: usize = 9;
    const BESIDE: usize = 10;
    let a = app();
    let n = a.docs.len();
    let file = !a.docs[i].path.is_empty();
    let cmd = unsafe {
        let m = CreatePopupMenu();
        let add = |id: usize, s: &str, on: bool| {
            AppendMenuW(m, MF_STRING | if on { MF_ENABLED } else { MF_GRAYED }, id, w(s).as_ptr());
        };
        let sep = || {
            AppendMenuW(m, MF_SEPARATOR, 0, null());
        };
        add(CLOSE, "&Close tab\tCtrl+W", true);
        add(OTHERS, "Close &other tabs", n > 1);
        add(RIGHT, "Close tabs to the &right", i + 1 < n);
        add(ALL, "Close &all tabs", true);
        sep();
        add(REOPEN, "Reopen closed &tab\tCtrl+Shift+T", session::has_closed());
        add(DUP, "&Duplicate tab", !a.docs[i].lazy);
        add(BESIDE, "Open &beside", i != a.cur && !split::shows(i));
        sep();
        add(HISTORY, "Version &history...\tCtrl+Shift+H", true);
        if file {
            sep();
            add(COPY_PATH, "Copy file &path", true);
            add(FOLDER, "Open containing &folder", true);
        }
        let mut pt = POINT { x, y };
        ClientToScreen(a.hwnd, &mut pt);
        let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, a.hwnd, null());
        DestroyMenu(m);
        r as usize
    };
    match cmd {
        CLOSE => close_tab(i),
        OTHERS => {
            switch_to(i);
            for j in (0..a.docs.len()).rev() {
                if j != a.cur {
                    close_tab(j);
                }
            }
        }
        RIGHT => {
            for j in (i + 1..a.docs.len()).rev() {
                close_tab(j);
            }
        }
        ALL => {
            for j in (0..a.docs.len()).rev() {
                close_tab(j);
            }
        }
        REOPEN => session::reopen_closed(None),
        DUP => {
            let text: Vec<u16> = doc_text(i).map(|t| t.s().to_vec()).unwrap_or_default();
            let k = push_doc(Vec::new(), &text, true);
            let d = a.docs.remove(k);
            a.docs.insert(i + 1, d);
            split::moved(k, i + 1);
            if a.cur > i {
                a.cur += 1;
            }
            switch_to(i + 1);
        }
        HISTORY => history::show(i),
        BESIDE => split::show(i),
        COPY_PATH => set_clipboard(&a.docs[i].path.clone()),
        FOLDER => unsafe {
            let mut cl = w(&format!("explorer.exe /select,\"{}\"", String::from_utf16_lossy(&a.docs[i].path)));
            let mut si: STARTUPINFOW = zeroed();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = zeroed();
            if CreateProcessW(null(), cl.as_mut_ptr(), null(), null(), 0, 0, null(), null(), &si, &mut pi) != 0 {
                CloseHandle(pi.hProcess);
                CloseHandle(pi.hThread);
            }
        },
        _ => {}
    }
}

pub fn set_clipboard(t: &[u16]) {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    unsafe {
        if OpenClipboard(app().hwnd) == 0 {
            return;
        }
        EmptyClipboard();
        let g = GlobalAlloc(GMEM_MOVEABLE, (t.len() + 1) * 2);
        if !g.is_null() {
            let p = GlobalLock(g) as *mut u16;
            core::ptr::copy_nonoverlapping(t.as_ptr(), p, t.len());
            *p.add(t.len()) = 0;
            GlobalUnlock(g);
            if SetClipboardData(13, g as HANDLE).is_null() {
                GlobalFree(g);
            }
        }
        CloseClipboard();
    }
}

// ------------------------------------------------------------------ menus
//
// The menu row opens ordinary popup menus (themed, rounded on Windows 11).
// A message-filter hook makes them behave like a menu bar: hovering another
// button or pressing Left/Right moves to the neighbouring menu.

struct MenuTrack {
    cur: usize,
    root: HMENU,
    sel_menu: HMENU,
    sel_flags: u32,
    next: Option<(usize, bool)>,
}
static mut MT: MenuTrack = MenuTrack { cur: 0, root: null_mut(), sel_menu: null_mut(), sel_flags: 0, next: None };

unsafe extern "system" fn menu_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == MSGF_MENU as i32 {
        let a = app();
        let msg = unsafe { &*(lp as *const MSG) };
        let n = MENUS.len();
        let mt = unsafe { &mut MT };
        match msg.message {
            WM_MOUSEMOVE | WM_LBUTTONDOWN => {
                let mut pt = msg.pt;
                unsafe { ScreenToClient(a.hwnd, &mut pt) };
                if let Hit::Menu(j) = hit_test(pt.x, pt.y) {
                    if j != mt.cur {
                        mt.next = Some((j, false));
                        unsafe { EndMenu() };
                        return 1;
                    }
                    if msg.message == WM_LBUTTONDOWN {
                        unsafe { EndMenu() }; // click on the open button closes it
                        return 1;
                    }
                }
            }
            WM_KEYDOWN => match msg.wParam as u16 {
                VK_LEFT if mt.sel_menu.is_null() || mt.sel_menu == mt.root => {
                    mt.next = Some(((mt.cur + n - 1) % n, true));
                    unsafe { EndMenu() };
                    return 1;
                }
                VK_RIGHT if mt.sel_flags & MF_POPUP == 0 || mt.sel_flags == 0xFFFF => {
                    mt.next = Some(((mt.cur + 1) % n, true));
                    unsafe { EndMenu() };
                    return 1;
                }
                _ => {}
            },
            _ => {}
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

/// Open menu `i` under its button; `keyboard` pre-selects the first item.
fn open_menu(mut i: usize, mut keyboard: bool) {
    let a = app();
    // The custom menu bar draws its own labels. Only allocate popup
    // menus (including every language and command) on first use.
    if a.menus.is_empty() {
        a.menus = build_menus();
    }
    loop {
        let r = menu_btn_rects()[i];
        a.menu_open = Some(i);
        a.hover = Hit::None;
        invalidate_tabs();
        unsafe {
            UpdateWindow(a.hwnd);
            let mut tl = POINT { x: r.left, y: r.top };
            let mut br = POINT { x: r.right, y: r.bottom };
            ClientToScreen(a.hwnd, &mut tl);
            ClientToScreen(a.hwnd, &mut br);
            let tpm =
                TPMPARAMS { cbSize: size_of::<TPMPARAMS>() as u32, rcExclude: RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y } };
            MT = MenuTrack { cur: i, root: a.menus[i], sel_menu: null_mut(), sel_flags: 0, next: None };
            if keyboard {
                PostMessageW(a.hwnd, WM_KEYDOWN, VK_DOWN as usize, 0);
            }
            let hook = SetWindowsHookExW(WH_MSGFILTER, Some(menu_hook), null_mut(), GetCurrentThreadId());
            let cmd = TrackPopupMenuEx(
                a.menus[i],
                TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN | TPM_VERTICAL,
                tl.x,
                br.y + scale(2),
                a.hwnd,
                &tpm,
            );
            UnhookWindowsHookEx(hook);
            a.menu_open = None;
            invalidate_tabs();
            if cmd != 0 {
                on_command(cmd as u16);
                return;
            }
            match MT.next.take() {
                Some((j, k)) => {
                    i = j;
                    keyboard = k;
                }
                None => return,
            }
        }
    }
}

fn build_menus() -> Vec<HMENU> {
    unsafe {
        let add = |m: HMENU, id: u16, s: &str| {
            AppendMenuW(m, MF_STRING, id as usize, w(s).as_ptr());
        };
        let sep = |m: HMENU| {
            AppendMenuW(m, MF_SEPARATOR, 0, null());
        };
        let sub = |parent: HMENU, child: HMENU, s: &str| {
            AppendMenuW(parent, MF_POPUP, child as usize, w(s).as_ptr());
        };
        let file = CreatePopupMenu();
        add(file, ID_NEW, "&New tab\tCtrl+N");
        add(file, ID_NEWWIN, "New &window\tCtrl+Shift+N");
        add(file, ID_OPEN, "&Open...\tCtrl+O");
        add(file, ID_SAVE, "&Save\tCtrl+S");
        add(file, ID_SAVEAS, "Save &as...\tCtrl+Shift+S");
        add(file, ID_SAVEALL, "Save a&ll\tCtrl+Alt+S");
        add(file, ID_RELOAD, "Reloa&d from disk");
        add(file, ID_READONLY, "Read-onl&y");
        sep(file);
        add(file, ID_PAGESETUP, "Pa&ge setup...");
        add(file, ID_PRINT, "&Print...	Ctrl+P");
        sep(file);
        add(file, ID_REOPEN, "&Reopen closed tab\tCtrl+Shift+T");
        add(file, ID_HISTORY, "Version &history...\tCtrl+Shift+H");
        let cmp = CreatePopupMenu();
        app().cmp_menu = cmp;
        add(cmp, ID_CMP_SAVED, "The &saved file");
        sub(file, cmp, "Co&mpare with");
        add(file, ID_IMPORT, "&Import tabs from Windows Notepad");
        add(file, ID_UPDATES, "Check for &Updates...");
        sep(file);
        add(file, ID_CLOSETAB, "&Close tab\tCtrl+W");
        add(file, ID_EXIT, "E&xit");

        let edit = CreatePopupMenu();
        add(edit, ID_UNDO, "&Undo\tCtrl+Z");
        add(edit, ID_REDO, "&Redo\tCtrl+Y");
        sep(edit);
        add(edit, ID_CUT, "Cu&t\tCtrl+X");
        add(edit, ID_COPY, "&Copy\tCtrl+C");
        add(edit, ID_PASTE, "&Paste\tCtrl+V");
        add(edit, ID_DELETE, "De&lete\tDel");
        sep(edit);
        add(edit, ID_FIND, "&Find...\tCtrl+F");
        add(edit, ID_FINDNEXT, "Find &next\tF3");
        add(edit, ID_FINDPREV, "Find pre&vious\tShift+F3");
        add(edit, ID_REPLACE, "R&eplace...\tCtrl+H");
        add(edit, ID_FINDALL, "Find in all ta&bs...\tCtrl+Shift+F");
        let sections = CreatePopupMenu();
        add(sections, paged::FIRST, "First section\tCtrl+Alt+Home");
        add(sections, paged::PREV, "Previous section\tCtrl+Alt+PgUp");
        add(sections, paged::NEXT, "Next section\tCtrl+Alt+PgDn");
        add(sections, paged::LAST, "Last section\tCtrl+Alt+End");
        AppendMenuW(edit, MF_POPUP, sections as usize, w("Large file sections").as_ptr());
        add(edit, ID_GOTO, "&Go to...\tCtrl+G");
        sep(edit);
        add(edit, ID_SELALL, "Select &all\tCtrl+A");
        add(edit, ID_TIMEDATE, "Time/&date\tF5");
        let ln = CreatePopupMenu();
        let l = |op: lines::Op| ID_LINE0 + lines::OPS.iter().position(|&o| o == op).unwrap_or(0) as u16;
        add(ln, l(lines::Op::SortAz), "Sort &A to Z");
        add(ln, l(lines::Op::SortZa), "Sort &Z to A");
        add(ln, l(lines::Op::Dedup), "&Remove duplicate lines");
        add(ln, l(lines::Op::Trim), "&Trim trailing spaces");
        sep(ln);
        add(ln, l(lines::Op::Dup), "&Duplicate\tCtrl+D");
        add(ln, l(lines::Op::Up), "Move &up\tAlt+Up");
        add(ln, l(lines::Op::Down), "Move dow&n\tAlt+Down");
        add(ln, l(lines::Op::Join), "&Join\tCtrl+J");
        add(ln, l(lines::Op::Delete), "De&lete\tCtrl+Shift+K");
        sub(edit, ln, "L&ines");
        let case = CreatePopupMenu();
        add(case, l(lines::Op::Upper), "&UPPERCASE\tCtrl+Shift+U");
        add(case, l(lines::Op::Lower), "&lowercase\tCtrl+U");
        add(case, l(lines::Op::Title), "&Title Case");
        sub(edit, case, "C&hange case");
        let bm = CreatePopupMenu();
        add(bm, ID_MARK, "&Bookmark this line\tCtrl+F2");
        add(bm, ID_MARK_NEXT, "&Next bookmark\tF2");
        add(bm, ID_MARK_PREV, "&Previous bookmark\tShift+F2");
        add(bm, ID_MARK_CLEAR, "&Clear all bookmarks");
        sub(edit, bm, "Boo&kmarks");
        sep(edit);
        add(edit, ID_SPELL, "Check &spelling\tShift+F7");

        let fmt = CreatePopupMenu();
        add(fmt, ID_WRAP, "&Word wrap");
        add(fmt, ID_FONT, "&Font...");
        sep(fmt);
        add(fmt, ID_FMT_DOC, "Format &document\tShift+Alt+F");
        add(fmt, ID_FMT_MIN, "&Minify / compact");
        add(fmt, ID_CHECK, "&Check syntax\tF7");
        add(fmt, ID_INLINE, "Show problems while typing");
        add(fmt, ID_NEXT_ISSUE, "Next problem\tF8");
        add(fmt, ID_PREV_ISSUE, "Previous problem\tShift+F8");
        add(fmt, ID_FMT_OPEN, "Format files on &open");
        add(fmt, ID_PACKAGES, "Automatic local &package suggestions");
        add(fmt, ID_VERSION, "Language &version for this file...");
        let lang = CreatePopupMenu();
        add(lang, ID_LANG0, "&Automatic");
        AppendMenuW(lang, MF_SEPARATOR, 0, null());
        for (i, (_, n)) in syntax::LANGS.iter().enumerate() {
            add(lang, ID_LANG0 + 1 + i as u16, n);
        }
        // the languages of src/code.rs, by name, in a menu of their own (their places stay as they are)
        let more = CreatePopupMenu();
        let mut order: Vec<usize> = (0..code::PROFILES.len()).collect();
        order.sort_by_key(|&i| code::PROFILES[i].menu.to_ascii_lowercase());
        for (k, &i) in order.iter().enumerate() {
            let id = ID_LANG0 + 1 + (syntax::LANGS.len() + i) as u16;
            let name = w(code::PROFILES[i].menu);
            // a new column every 20, so the list fits a small screen
            let brk = if k > 0 && k % 20 == 0 { MF_MENUBARBREAK } else { 0 };
            AppendMenuW(more, MF_STRING | brk, id as usize, name.as_ptr());
        }
        AppendMenuW(lang, MF_SEPARATOR, 0, null());
        sub(lang, more, "M&ore languages");
        sub(fmt, lang, "&Syntax");
        sep(fmt);
        let enc = CreatePopupMenu();
        add(enc, ID_ENC_AUTO, "&Automatic (keep text lossless)");
        sep(enc);
        for (i, (_, n)) in ENCS.iter().enumerate() {
            add(enc, ID_ENC0 + i as u16, n);
        }
        sub(fmt, enc, "&Encoding");
        let eol = CreatePopupMenu();
        add(eol, ID_EOL_AUTO, "&Automatic (most common)");
        sep(eol);
        for (i, (_, n)) in EOLS.iter().enumerate() {
            add(eol, ID_EOL0 + i as u16, n);
        }
        sub(fmt, eol, "&Line endings");

        let view = CreatePopupMenu();
        add(view, ID_HOME, "&Home\tCtrl+E");
        add(view, ID_MDPREVIEW, "&Preview\tCtrl+Shift+V");
        add(view, ID_LIVE, "Open preview in &browser\tCtrl+Shift+B");
        add(view, ID_REFRESH, "&Refresh preview\tCtrl+R");
        sep(view);
        add(view, ID_SPLIT, "S&plit view\tCtrl+\\");
        add(view, ID_PANE, "Other p&ane\tF6");
        add(view, ID_DEF, "Go to &definition\tF12");
        sep(view);
        let zoom = CreatePopupMenu();
        add(zoom, ID_ZOOMIN, "Zoom &in\tCtrl+Plus");
        add(zoom, ID_ZOOMOUT, "Zoom &out\tCtrl+Minus");
        add(zoom, ID_ZOOMRESET, "&Restore default zoom\tCtrl+0");
        sub(view, zoom, "&Zoom");
        add(view, ID_LINENUMS, "Line &numbers");
        add(view, ID_WHITESPACE, "Show &whitespace");
        add(view, ID_STATUS, "&Status bar");
        add(view, ID_ONTOP, "&Always on top");
        let theme = CreatePopupMenu();
        for (i, n) in THEMES.iter().enumerate() {
            add(theme, ID_THEME0 + i as u16, n);
        }
        sub(view, theme, "&Theme");
        vec![file, edit, fmt, view]
    }
}

fn init_menu(m: HMENU) {
    let a = app();
    unsafe {
        let en = |id: u16, on: bool| {
            EnableMenuItem(m, id as u32, MF_BYCOMMAND | if on { MF_ENABLED } else { MF_GRAYED });
        };
        let ck = |id: u16, on: bool| {
            CheckMenuItem(m, id as u32, MF_BYCOMMAND | if on { MF_CHECKED } else { MF_UNCHECKED });
        };
        if m == a.cmp_menu {
            // what this tab can be compared with: its file, and every other tab
            while DeleteMenu(m, 0, MF_BYPOSITION) != 0 {}
            let add = |id: u16, s: &str, on: bool| {
                AppendMenuW(m, MF_STRING | if on { MF_ENABLED } else { MF_GRAYED }, id as usize, w(s).as_ptr());
            };
            add(ID_CMP_SAVED, "The &saved file", !cur_doc().path.is_empty());
            AppendMenuW(m, MF_SEPARATOR, 0, null());
            let mut any = false;
            for i in (0..a.docs.len().min(CMP_TABS as usize)).filter(|&i| i != a.cur) {
                add(ID_CMP0 + i as u16, &doc_title(i).replace('&', "&&"), true);
                any = true;
            }
            if !any {
                add(0, "No other tab is open", false);
            }
            return;
        }
        let (s, e) = get_sel();
        let d = cur_doc();
        en(ID_UNDO, d.hist.can_undo());
        en(ID_REDO, d.hist.can_redo());
        en(ID_CUT, s != e);
        en(ID_COPY, s != e);
        en(ID_DELETE, s != e);
        en(ID_PASTE, IsClipboardFormatAvailable(13) != 0);
        en(ID_REOPEN, session::has_closed());
        en(ID_UPDATES, !update::busy() && !place::forbids(place::NO_UPDATES));
        en(ID_HISTORY, !place::forbids(place::NO_HISTORY));
        en(ID_PRINT, !place::forbids(place::NO_PRINT));
        en(ID_PAGESETUP, !place::forbids(place::NO_PRINT));
        en(ID_RELOAD, !d.path.is_empty() && (d.page.is_none() || !is_modified()));
        for id in paged::FIRST..=paged::LAST {
            en(id, d.page.is_some());
        }
        ck(ID_READONLY, d.readonly);
        if !a.docs.is_empty() {
            use syntax::Lang;
            let lang = syntax::lang_of(a.cur);
            en(ID_FMT_DOC, reformat::can(lang) && (lang != Lang::Html || syntax::markup(a.cur).is_some()));
            en(ID_DEF, matches!(lang, Lang::Html | Lang::Css | Lang::Js));
            en(ID_FMT_MIN, matches!(lang, Lang::Json | Lang::Jsonl));
            en(ID_CHECK, checkable());
            en(ID_NEXT_ISSUE, diagnostics::supported(lang));
            en(ID_PREV_ISSUE, diagnostics::supported(lang));
            en(ID_VERSION, lang != Lang::Plain);
            en(ID_LIVE, lang == Lang::Html || livepreview::running());
            en(ID_REFRESH, a.md.visible || a.web.visible || livepreview::url_for(cur_doc().sid).is_some());
            let pick = cur_doc().lang as u32;
            CheckMenuRadioItem(m, ID_LANG0 as u32, ID_LANG0 as u32 + syntax::lang_count() as u32, ID_LANG0 as u32 + pick, MF_BYCOMMAND);
            en(ID_MDPREVIEW, matches!(lang, Lang::Html | Lang::Markdown) || a.md.visible || a.web.visible);
            CheckMenuItem(m, ID_MDPREVIEW as u32, if a.md.visible || a.web.visible { MF_CHECKED } else { MF_UNCHECKED });
            CheckMenuItem(m, ID_LIVE as u32, if livepreview::running() && a.live.sid == cur_doc().sid { MF_CHECKED } else { MF_UNCHECKED });
        }
        ck(ID_WRAP, a.wrap);
        ck(ID_FMT_OPEN, a.fmt_open);
        ck(ID_PACKAGES, a.packages);
        ck(ID_INLINE, a.inline_checks);
        ck(ID_STATUS, a.show_status);
        ck(ID_LINENUMS, a.line_nums);
        ck(ID_ONTOP, a.on_top);
        ck(ID_WHITESPACE, a.show_ws);
        en(ID_MARK_NEXT, !d.marks.is_empty());
        en(ID_MARK_PREV, !d.marks.is_empty());
        en(ID_MARK_CLEAR, !d.marks.is_empty());
        ck(ID_MARK, {
            let (ls, le) = {
                let t = Text::get(a.edit);
                lines::block(t.s(), e, e)
            };
            d.marks.iter().any(|&m| (ls..=le).contains(&(m as usize)))
        });
        ck(ID_HOME, a.home.visible);
        ck(ID_SPLIT, split::is_open());
        en(ID_PANE, split::is_open());
        let ei = ENCS.iter().position(|x| x.0 == d.enc).unwrap_or(0) as u32;
        let pick = if d.detected_enc.is_none() { ID_ENC_AUTO as u32 } else { ID_ENC0 as u32 + ei };
        CheckMenuRadioItem(m, ID_ENC0 as u32, ID_ENC_AUTO as u32, pick, MF_BYCOMMAND);
        let li = EOLS.iter().position(|x| x.0 == d.eol).unwrap_or(0) as u32;
        let pick = if d.detected_eol.is_none() { ID_EOL_AUTO as u32 } else { ID_EOL0 as u32 + li };
        CheckMenuRadioItem(m, ID_EOL0 as u32, ID_EOL_AUTO as u32, pick, MF_BYCOMMAND);
        CheckMenuRadioItem(m, ID_THEME0 as u32, ID_THEME0 as u32 + 2, ID_THEME0 as u32 + a.theme, MF_BYCOMMAND);
        if d.readonly {
            // nothing that changes the text
            for id in [ID_UNDO, ID_REDO, ID_CUT, ID_PASTE, ID_DELETE, ID_TIMEDATE, ID_FMT_DOC, ID_FMT_MIN] {
                en(id, false);
            }
            for id in (ID_ENC0..=ID_ENC_AUTO).chain(ID_EOL0..=ID_EOL_AUTO).chain(ID_LINE0..ID_LINE0 + lines::OPS.len() as u16) {
                en(id, false);
            }
        }
    }
}

fn build_accel() -> HACCEL {
    const V: u8 = FVIRTKEY;
    const C: u8 = FCONTROL;
    const S: u8 = FSHIFT;
    const A: u8 = FALT;
    let mut t: Vec<(u8, u16, u16)> = vec![
        (V | C, b'N' as u16, ID_NEW),
        (V | C, b'T' as u16, ID_NEW),
        (V | C | S, b'N' as u16, ID_NEWWIN),
        (V | C | S, b'T' as u16, ID_REOPEN),
        (V | C | S, b'H' as u16, ID_HISTORY),
        (V | C | S, b'F' as u16, ID_FINDALL),
        (V | C, b'O' as u16, ID_OPEN),
        (V | C, b'S' as u16, ID_SAVE),
        (V | C | S, b'S' as u16, ID_SAVEAS),
        (V | C | A, b'S' as u16, ID_SAVEALL),
        (V | C, b'W' as u16, ID_CLOSETAB),
        (V | C, VK_F4, ID_CLOSETAB),
        (V | C, b'F' as u16, ID_FIND),
        (V, VK_F3, ID_FINDNEXT),
        (V | S, VK_F3, ID_FINDPREV),
        (V | C, b'H' as u16, ID_REPLACE),
        (V | C, b'G' as u16, ID_GOTO),
        (V | C, b'A' as u16, ID_SELALL),
        (V | C, b'Z' as u16, ID_UNDO),
        (V | C, b'Y' as u16, ID_REDO),
        (V | C | S, b'Z' as u16, ID_REDO),
        (V | C, b'E' as u16, ID_HOME),
        (V | S | A, b'F' as u16, ID_FMT_DOC),
        (V | C | S, b'V' as u16, ID_MDPREVIEW),
        (V | C | S, b'B' as u16, ID_LIVE),
        (V | C, b'R' as u16, ID_REFRESH),
        (V, VK_F5, ID_TIMEDATE),
        (V, VK_F7, ID_CHECK),
        (V, VK_F8, ID_NEXT_ISSUE),
        (V | S, VK_F8, ID_PREV_ISSUE),
        (V | S, VK_F7, ID_SPELL),
        (V | C, VK_OEM_PLUS, ID_ZOOMIN),
        (V | C, VK_ADD, ID_ZOOMIN),
        (V | C, VK_OEM_MINUS, ID_ZOOMOUT),
        (V | C, VK_SUBTRACT, ID_ZOOMOUT),
        (V | C, b'0' as u16, ID_ZOOMRESET),
        (V | C, VK_NUMPAD0, ID_ZOOMRESET),
        (V | C, VK_TAB, ID_NEXTTAB),
        (V | C | S, VK_TAB, ID_PREVTAB),
        (V | C | A, VK_HOME, paged::FIRST),
        (V | C | A, VK_PRIOR, paged::PREV),
        (V | C | A, VK_NEXT, paged::NEXT),
        (V | C | A, VK_END, paged::LAST),
        (V | C, VK_NEXT, ID_NEXTTAB),
        (V | C, VK_PRIOR, ID_PREVTAB),
        (V, VK_ESCAPE, ID_ESC),
        (V | C, VK_OEM_5, ID_SPLIT),
        (V | C, VK_OEM_102, ID_SPLIT),
        (V, VK_F6, ID_PANE),
        (V, VK_F12, ID_DEF),
        (V | C, b'P' as u16, ID_PRINT),
        (V | C, VK_F2, ID_MARK),
        (V, VK_F2, ID_MARK_NEXT),
        (V | S, VK_F2, ID_MARK_PREV),
        (V | C, b'D' as u16, ID_LINE0 + 4),
        (V | A, VK_UP, ID_LINE0 + 5),
        (V | A, VK_DOWN, ID_LINE0 + 6),
        (V | C, b'J' as u16, ID_LINE0 + 7),
        (V | C | S, b'K' as u16, ID_LINE0 + 8),
        (V | C | S, b'U' as u16, ID_LINE0 + 9),
        (V | C, b'U' as u16, ID_LINE0 + 10),
    ];
    for k in 1..=9u16 {
        t.push((V | C, b'0' as u16 + k, ID_TAB0 + k));
    }
    let acc: Vec<ACCEL> = t.iter().map(|&(f, k, c)| ACCEL { fVirt: f, key: k, cmd: c }).collect();
    unsafe { CreateAcceleratorTableW(acc.as_ptr(), acc.len() as i32) }
}

/// The edit box keyboard edit commands should go to.
fn edit_target() -> HWND {
    let a = app();
    let f = unsafe { GetFocus() };
    if !f.is_null() && (f == a.find.find_edit || f == a.find.repl_edit || f == a.home.search) { f } else { a.edit }
}

pub fn on_command(id: u16) {
    let a = app();
    let e = a.edit;
    let t = edit_target();
    match id {
        ID_NEW => new_tab(),
        ID_NEWWIN => new_window(),
        ID_OPEN => {
            if let Some(p) = file_dialog(false) {
                open_in_tab(&p);
            }
        }
        ID_SAVE => {
            save();
        }
        ID_SAVEAS => {
            save_as();
        }
        ID_SAVEALL => save_all(),
        ID_CLOSETAB => close_tab(a.cur),
        ID_REOPEN => session::reopen_closed(None),
        ID_HISTORY => history::show(a.cur),
        ID_CMP_SAVED => diff::with_saved(),
        _ if (ID_CMP0..ID_CMP0 + CMP_TABS).contains(&id) => diff::with_tab((id - ID_CMP0) as usize),
        ID_UPDATES if place::forbids(place::NO_UPDATES) => report(false, place::SWITCHED_OFF.into()),
        ID_UPDATES => update::check(a.hwnd),
        ID_RELOAD => watch::reload(),
        ID_PAGESETUP => print::setup(),
        ID_PRINT => print::print(),
        ID_MARK => gutter::toggle_mark(),
        ID_MARK_NEXT => gutter::next_mark(false),
        ID_MARK_PREV => gutter::next_mark(true),
        ID_MARK_CLEAR => gutter::clear_marks(),
        ID_LINENUMS => {
            gutter::toggle_numbers();
            save_settings();
        }
        ID_ONTOP => {
            a.on_top = !a.on_top;
            stay_on_top();
            save_settings();
        }
        ID_WHITESPACE => {
            gutter::toggle_whitespace();
            save_settings();
        }
        _ if (ID_LINE0..ID_LINE0 + lines::OPS.len() as u16).contains(&id) => lines::run(lines::OPS[(id - ID_LINE0) as usize]),
        ID_READONLY => {
            let d = cur_doc();
            d.readonly = !d.readonly;
            session::touch(a.cur);
            sync_readonly();
            a.check = None;
            invalidate_tabs();
            invalidate_status();
            unsafe { InvalidateRect(a.edit, null(), 1) };
        }
        ID_FMT_DOC => format_doc(false),
        ID_FMT_MIN => format_doc(true),
        ID_CHECK if checkable() => check_syntax(),
        ID_NEXT_ISSUE | ID_PREV_ISSUE => diagnostics::navigate(id == ID_PREV_ISSUE),
        ID_VERSION => diagnostics::choose(),
        ID_CHECK | ID_SPELL => spell::check(),
        ID_MDPREVIEW => {
            if syntax::lang_of(a.cur) == syntax::Lang::Html || a.web.visible {
                webpane::toggle();
            } else {
                mdview::toggle();
            }
        }
        ID_LIVE => livepreview::toggle(),
        ID_REFRESH => refresh_previews(),
        _ if (ID_LANG0..=ID_LANG0 + syntax::lang_count() as u16).contains(&id) => {
            cur_doc().lang = (id - ID_LANG0) as u8;
            session::touch(a.cur);
            diagnostics::close();
            a.diagnostic_marks = None;
            webpane::on_switch();
            a.check = None;
            invalidate_status();
            mdview::on_switch();
            unsafe { InvalidateRect(a.edit, null(), 1) };
        }
        ID_IMPORT => {
            let r = session::import_windows_notepad();
            msgbox(a.hwnd, &r, MB_ICONINFORMATION);
        }
        ID_EXIT => unsafe {
            PostMessageW(a.hwnd, WM_CLOSE, 0, 0);
        },
        ID_UNDO if t != e => {
            sm(t, WM_UNDO, 0, 0);
        }
        ID_UNDO => do_undo(),
        ID_REDO if t == e => do_redo(),
        ID_CUT => {
            sm(t, WM_CUT, 0, 0);
        }
        ID_COPY => {
            sm(t, WM_COPY, 0, 0);
        }
        ID_PASTE => {
            sm(t, WM_PASTE, 0, 0);
        }
        ID_DELETE => {
            sm(t, WM_CLEAR, 0, 0);
        }
        ID_FIND => findbar::show(false),
        ID_REPLACE => findbar::show(true),
        ID_FINDALL => findall::show(),
        ID_FINDNEXT => {
            findbar::find_next(true, false);
        }
        ID_FINDPREV => {
            findbar::find_next(false, false);
        }
        paged::FIRST..=paged::LAST => paged::navigate(id),
        ID_GOTO => dlg::goto_line(),
        ID_SELALL => {
            sm(t, EM_SETSEL, 0, -1);
        }
        ID_TIMEDATE => insert_time_date(),
        ID_WRAP => set_wrap(!a.wrap),
        ID_INLINE => {
            a.inline_checks = !a.inline_checks;
            diagnostics::close();
            a.diagnostic_marks = None;
            a.split.diagnostic_marks = None;
            unsafe {
                if !a.split.h.is_null() {
                    InvalidateRect(a.split.h, null(), 0);
                }
                KillTimer(a.hwnd, diagnostics::TIMER);
                InvalidateRect(a.edit, null(), 0);
            }
            invalidate_status();
            save_settings();
        }
        ID_PACKAGES => {
            a.packages = !a.packages;
            complete::close();
            save_settings();
        }
        ID_FMT_OPEN => {
            a.fmt_open = !a.fmt_open;
            save_settings();
        }
        ID_SPLIT => split::toggle(),
        ID_PANE => split::focus_other(),
        ID_DEF => split::go_definition(),
        ID_BESIDE => split::open_pending(),
        ID_FONT => dlg::choose_font(),
        ID_ZOOMIN => set_zoom(a.zoom + 10),
        ID_ZOOMOUT => set_zoom(a.zoom - 10),
        ID_ZOOMRESET => set_zoom(100),
        ID_STATUS => {
            a.show_status = !a.show_status;
            layout();
            update_pos();
        }
        ID_HOME => home::toggle(),
        ID_NEXTTAB => switch_to((a.cur + 1) % a.docs.len()),
        ID_PREVTAB => switch_to((a.cur + a.docs.len() - 1) % a.docs.len()),
        ID_ESC => {
            if complete::is_open() {
                complete::close();
            } else if a.find.visible {
                findbar::hide();
            } else if spell::active() {
                spell::clear();
            } else if unsafe { GetFocus() } == a.home.search {
                unsafe { SetFocus(a.edit) };
            }
        }
        _ if (ID_TAB0 + 1..=ID_TAB0 + 9).contains(&id) => {
            let k = (id - ID_TAB0) as usize;
            switch_to(if k == 9 { a.docs.len() - 1 } else { (k - 1).min(a.docs.len() - 1) });
        }
        _ if cur_doc().page.is_some() && ((ID_ENC0..=ID_ENC_AUTO).contains(&id) || (ID_EOL0..=ID_EOL_AUTO).contains(&id)) => {
            report(false, "Sections preserve the original file format.".into());
        }
        _ if (ID_ENC0..=ID_ENC_AUTO).contains(&id) && locked(true) => {}
        _ if (ID_EOL0..=ID_EOL_AUTO).contains(&id) && locked(true) => {}
        ID_ENC_AUTO | ID_EOL_AUTO => {
            let d = cur_doc();
            let old = (d.enc, d.eol);
            if id == ID_ENC_AUTO {
                d.enc = d.detected_enc.take().unwrap_or(d.enc);
            } else {
                d.eol = d.detected_eol.take().unwrap_or(d.eol);
            }
            session::touch(a.cur);
            if old != (d.enc, d.eol) {
                d.hist.mark_dirty();
                d.bump_revision();
                sm(e, EM_SETMODIFY, 1, 0);
                update_title();
                invalidate_status();
            }
        }
        _ if (ID_ENC0..ID_ENC0 + 5).contains(&id) => {
            let d = cur_doc();
            d.detected_enc.get_or_insert(d.enc);
            d.enc = ENCS[(id - ID_ENC0) as usize].0;
            d.hist.mark_dirty();
            d.bump_revision();
            sm(e, EM_SETMODIFY, 1, 0);
            update_title();
            invalidate_status();
        }
        _ if (ID_EOL0..ID_EOL0 + 3).contains(&id) => {
            let d = cur_doc();
            d.detected_eol.get_or_insert(d.eol);
            d.eol = EOLS[(id - ID_EOL0) as usize].0;
            d.hist.mark_dirty();
            d.bump_revision();
            sm(e, EM_SETMODIFY, 1, 0);
            update_title();
            invalidate_status();
        }
        _ if (ID_THEME0..ID_THEME0 + 3).contains(&id) => {
            a.theme = (id - ID_THEME0) as u32;
            apply_theme();
        }
        _ => {}
    }
}

// ------------------------------------------------------------ status bar

fn paint_status(dc: HDC) {
    let a = app();
    let rc = status_rect();
    let p = pal();
    fill(dc, &rc, p.chrome);
    let pad = scale(14);
    let (line, col) = caret_pos();
    let (ss, se) = get_sel();
    a.last_pos = (ss, se);
    let body = RECT { top: rc.top + 1, ..rc };
    let f = DT_SINGLELINE | DT_VCENTER;
    let at = if let Some(p) = cur_doc().page {
        format!(
            "Section {}-{} of {} KiB   Ctrl+Alt+PgUp/PgDn   Ln {}, Col {}",
            p.start / 1024,
            p.end.div_ceil(1024),
            cur_doc().disk.1.div_ceil(1024),
            line,
            col
        )
    } else {
        format!("Ln {}, Col {}", line, col)
    };
    text_out(dc, &at, &RECT { left: rc.left + pad, ..body }, p.text, a.ui_font, f);
    let mut picked = String::new();
    if se > ss {
        let (chars, words, lines) = {
            let t = Text::get(a.edit);
            gutter::measure(t.s().get(ss..se).unwrap_or(&[]))
        };
        let n = |k: usize, what: &str| format!("{} {}{}", k, what, if k == 1 { "" } else { "s" });
        picked = n(chars, "character");
        if words > 0 {
            picked += &format!(", {}", n(words, "word"));
        }
        if lines > 1 {
            picked += &format!(", {}", n(lines, "line"));
        }
        picked += " selected";
    }
    let picked_at = rc.left + pad + text_width(dc, &at, a.ui_font) + pad;
    let d = cur_doc();
    let lang = syntax::lang_of(a.cur);
    let parts = [
        if d.readonly { "Read-only".to_string() } else { String::new() },
        match lang {
            syntax::Lang::Plain => String::new(),
            syntax::Lang::Html if syntax::markup(a.cur) == Some(true) => "XML".to_string(),
            _ => diagnostics::label(lang),
        },
        format!("{}%", a.zoom),
        EOLS.iter().find(|x| x.0 == d.eol).unwrap().1.to_string(),
        ENCS.iter().find(|x| x.0 == d.enc).unwrap().1.to_string(),
    ];
    let mut x = rc.right - pad;
    let mid = (rc.top + rc.bottom) / 2;
    let half = (rc.bottom - rc.top) / 4;
    let parts: Vec<&String> = parts.iter().filter(|p| !p.is_empty()).collect();
    for (i, s) in parts.iter().rev().enumerate() {
        let wdt = text_width(dc, s, a.ui_font);
        text_out(dc, s, &RECT { left: x - wdt, right: x, ..body }, p.text, a.ui_font, f);
        x -= wdt + pad;
        if i + 1 < parts.len() {
            fill(dc, &RECT { left: x, right: x + 1, top: mid - half, bottom: mid + half }, p.border);
            x -= pad;
        }
    }
    // what is selected, in the room that is left between the two ends
    let problems = diagnostics::count(d, lang);
    if problems > 0 && a.inline_checks {
        let label = if problems == 1 {
            "1 problem".into()
        } else if problems >= 64 {
            "64+ problems".into()
        } else {
            format!("{problems} problems")
        };
        let width = text_width(dc, &label, a.ui_font);
        if x - width - pad > picked_at {
            text_out(dc, &label, &RECT { left: x - width, right: x, ..body }, p.bad, a.ui_font, f);
            x -= width + pad;
        }
    }
    if !picked.is_empty() && x - pad > picked_at + pad + scale(40) {
        fill(dc, &RECT { left: picked_at, right: picked_at + 1, top: mid - half, bottom: mid + half }, p.border);
        text_out(dc, &picked, &RECT { left: picked_at + pad, right: x - pad, ..body }, p.dim, a.ui_font, f | DT_END_ELLIPSIS);
    }
}

// ------------------------------------------------------------ window proc

/// Window closing: keep everything, never ask.
fn recovery_warning() {
    msgbox(
        app().hwnd,
        "Could not save the recovery copy. Your work is still open. Check free disk space and folder access, or use Save As before closing.",
        MB_ICONWARNING,
    );
}

fn shutdown_docs() -> bool {
    let a = app();
    for i in 0..a.docs.len() {
        if a.docs[i].rev != a.docs[i].hist_rev {
            history::snapshot(i, history::Why::Close, true);
        }
    }
    if a.persistent {
        session::save_all(true)
    } else {
        // extra windows don't own a session: park their unsaved text in
        // Home > Recently closed of the main window
        for i in 0..a.docs.len() {
            if has_unsaved_text(i) && !session::stash_closed(i) {
                return false;
            }
        }
        true
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let a = app();
    let lx = (lp & 0xFFFF) as i16 as i32;
    let ly = ((lp >> 16) & 0xFFFF) as i16 as i32;
    // the completion list belongs to where the window and its text were
    if (a.tip.is_some() || a.pending_tip.is_some())
        && (matches!(m, WM_MOVE | WM_SIZE | WM_NCLBUTTONDOWN | WM_ACTIVATEAPP | WM_SYSCOMMAND | WM_DESTROY) || (m == WM_COMMAND && lp == 0))
    {
        diagnostics::close();
    }
    if a.comp.is_some() && matches!(m, WM_MOVE | WM_SIZE | WM_NCLBUTTONDOWN | WM_ACTIVATEAPP | WM_COMMAND | WM_SYSCOMMAND)
        // (a command from a menu or a key, not the editor saying its text changed)
        && !(m == WM_COMMAND && (lp != 0 || wp as u16 == ID_ESC))
    {
        complete::close();
    }
    unsafe {
        match m {
            update::WM_UPDATE => {
                update::done(hwnd);
                0
            }
            WM_CREATE => {
                a.hwnd = hwnd;
                a.dpi = compat::window_dpi(hwnd);
                a.edit = create_edit(hwnd);
                rebuild_fonts();
                // apply the caption-less frame (WM_NCCALCSIZE) from the first paint
                SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                0
            }
            WM_SIZE => {
                layout();
                if wp == SIZE_MINIMIZED as usize {
                    if a.persistent {
                        session::save_all(false);
                    }
                    trim_ws();
                }
                0
            }
            WM_SETFOCUS => {
                SetFocus(a.edit);
                0
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut cr: RECT = zeroed();
                GetClientRect(hwnd, &mut cr);
                let chrome = RECT { bottom: chrome_h(), ..cr };
                buffered(dc, &chrome, |d| paint_chrome(d, cr.right));
                split::paint(dc);
                if a.show_status {
                    let sr = status_rect();
                    buffered(dc, &sr, paint_status);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MBUTTONUP | WM_RBUTTONUP | WM_LBUTTONDBLCLK => {
                // the split view's strip and bar first; the tabs still hear every move, to drop a hover
                if !split::mouse(m, lx, ly) || m == WM_MOUSEMOVE {
                    chrome_mouse(m, lx, ly);
                }
                0
            }
            WM_CAPTURECHANGED => {
                split::mouse(m, lx, ly);
                DefWindowProcW(hwnd, m, wp, lp)
            }
            WM_SETCURSOR if wp as HWND == hwnd && split::cursor() => 1,
            WM_MOUSEWHEEL => {
                let mut pt = POINT { x: lx, y: ly };
                ScreenToClient(hwnd, &mut pt);
                if pt.y >= 0 && pt.y < tab_h() {
                    let d = (wp >> 16) as u16 as i16 as i32;
                    scroll_tabs(-d * tab_min() / 120);
                    return 0;
                }
                DefWindowProcW(hwnd, m, wp, lp)
            }
            WM_MOUSEHWHEEL => {
                let d = (wp >> 16) as u16 as i16 as i32;
                scroll_tabs(d * tab_min() / 120);
                0
            }
            WM_MENUSELECT => {
                MT.sel_flags = ((wp >> 16) & 0xFFFF) as u32;
                MT.sel_menu = lp as HMENU;
                0
            }
            WM_SYSCOMMAND if (wp & 0xFFF0) == SC_KEYMENU as usize => {
                // Alt / F10 / Alt+letter: drive the custom menu row
                let ch = (lp as u32 as u8 as char).to_ascii_lowercase();
                if lp == 0 {
                    open_menu(0, true);
                    0
                } else if let Some(i) = MENUS.iter().position(|mm| mm.1 == ch) {
                    open_menu(i, true);
                    0
                } else {
                    DefWindowProcW(hwnd, m, wp, lp)
                }
            }
            WM_COMMAND => {
                let id = (wp & 0xFFFF) as u16;
                let code = ((wp >> 16) & 0xFFFF) as u32;
                if lp != 0 && lp as HWND == a.edit {
                    match code {
                        EN_CHANGE => {
                            a.changed = true;
                            split::on_change();
                            let d = cur_doc();
                            d.bump_revision();
                            if a.check.take().is_some() {
                                invalidate_tabs(); // the result was for the text as it was
                            }
                            // after the edit is recorded: anything the journal missed is snapshotted
                            PostMessageW(hwnd, WM_JCHECK, 0, 0);
                            // The journal already records each edit. Compact after
                            // a pause, with TIMER_SESSION bounding continuous input.
                            SetTimer(hwnd, TIMER_AUTOSAVE, 1000, None);
                            let untitled = d.path.is_empty();
                            if is_modified() != d.modified || untitled {
                                update_title();
                            } else {
                                home::refresh(false);
                            }
                            update_pos();
                        }
                        EN_ERRSPACE | EN_MAXTEXT => {
                            msgbox(hwnd, "Not enough memory to complete this operation.", MB_ICONWARNING);
                        }
                        _ => {}
                    }
                } else if lp == 0 {
                    on_command(id);
                }
                0
            }
            WM_INITMENUPOPUP => {
                init_menu(wp as HMENU);
                0
            }
            watch::WM_WATCH => {
                watch::on_activate();
                0
            }
            WM_ACTIVATEAPP if wp != 0 => {
                // not from inside this message: a reload replaces the text block
                PostMessageW(hwnd, watch::WM_WATCH, 0, 0);
                DefWindowProcW(hwnd, m, wp, lp)
            }
            // a read-only editor asks for its colours as a static control does
            WM_CTLCOLORSTATIC if lp as HWND == a.edit || (split::is_open() && lp as HWND == a.split.h) => {
                let p = pal();
                let dc = wp as HDC;
                SetTextColor(dc, p.editor_text);
                SetBkColor(dc, p.editor);
                a.br_editor as LRESULT
            }
            WM_CTLCOLOREDIT => {
                let p = pal();
                let dc = wp as HDC;
                SetTextColor(dc, p.editor_text);
                SetBkColor(dc, p.editor);
                a.br_editor as LRESULT
            }
            WM_DROPFILES => {
                let hdrop = wp as *mut c_void;
                if let (Some(q), Some(fin)) = (sys_proc("shell32.dll", b"DragQueryFileW\0"), sys_proc("shell32.dll", b"DragFinish\0")) {
                    let q: unsafe extern "system" fn(*mut c_void, u32, PWSTR, u32) -> u32 = transmute(q);
                    let fin: unsafe extern "system" fn(*mut c_void) = transmute(fin);
                    let count = q(hdrop, u32::MAX, null_mut(), 0);
                    let mut paths = Vec::new();
                    for i in 0..count {
                        let mut buf = vec![0u16; 32768];
                        let n = q(hdrop, i, buf.as_mut_ptr(), buf.len() as u32) as usize;
                        buf.truncate(n);
                        paths.push(buf);
                    }
                    fin(hdrop);
                    SetForegroundWindow(hwnd);
                    for p in paths {
                        open_in_tab(&p);
                    }
                }
                0
            }
            WM_COPYDATA => {
                let cds = &*(lp as *const COPYDATASTRUCT);
                if spell::on_copydata(wp as HWND, cds) || webpane::on_copydata(wp as HWND, cds) {
                    return 1;
                }
                let data: Vec<u16> = if cds.cbData >= 2 && !cds.lpData.is_null() {
                    core::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2).to_vec()
                } else {
                    Vec::new()
                };
                bring_to_front();
                match cds.dwData {
                    COPY_OPEN => {
                        if data.is_empty() {
                            new_tab();
                        } else {
                            open_arg(&data);
                        }
                    }
                    COPY_IMPORT => {
                        let r = session::import_windows_notepad();
                        home::refresh(true);
                        let _ = r;
                    }
                    _ => {}
                }
                1
            }
            WM_JCHECK => {
                journal::resync();
                gutter::fit_all(); // a line count that grew a digit widens the numbers' margin
                0
            }
            spell::WM_PROBE => spell::probe(wp),
            webpane::WM_PROBE => webpane::probe(wp),
            spell::WM_GO => {
                spell::tick(true);
                0
            }
            WM_TIMER if wp == diagnostics::HOVER_TIMER => {
                diagnostics::show_pending();
                0
            }
            WM_TIMER if wp == diagnostics::TIMER => {
                diagnostics::settled();
                0
            }
            WM_TIMER if wp == spell::TIMER => {
                spell::tick(false);
                0
            }
            WM_TIMER if wp == jumplist::TIMER => {
                jumplist::on_timer();
                0
            }
            WM_TIMER if wp == TIMER_SETTLE => {
                KillTimer(hwnd, TIMER_SETTLE);
                // Never evict an active document three seconds into editing.
                if a.docs.len() == 1 && GetWindowTextLengthW(a.edit) == 0 {
                    trim_ws();
                } else {
                    heap_trim();
                }
                0
            }
            WM_ACTIVATEAPP if wp == 0 => {
                heap_trim();
                DefWindowProcW(hwnd, m, wp, lp)
            }
            WM_TIMER if wp == TIMER_AUTOSAVE => {
                KillTimer(hwnd, TIMER_AUTOSAVE);
                session::save_due();
                0
            }
            WM_TIMER if wp == TIMER_SESSION => {
                KillTimer(hwnd, TIMER_SESSION);
                a.session_due = 0;
                session::save_due();
                history::tick();
                0
            }
            WM_CLOSE => {
                if shutdown_docs() {
                    DestroyWindow(hwnd);
                } else {
                    recovery_warning();
                }
                0
            }
            WM_QUERYENDSESSION => shutdown_docs() as isize,
            WM_ENDSESSION => {
                if wp != 0 {
                    save_settings();
                }
                0
            }
            WM_DESTROY => {
                spell::clear();
                save_settings();
                PostQuitMessage(0);
                0
            }
            WM_DPICHANGED => {
                a.dpi = ((wp >> 16) & 0xFFFF) as u32;
                let r = &*(lp as *const RECT);
                SetWindowPos(hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                rebuild_fonts();
                mdview::on_dpi();
                webpane::on_dpi();
                0
            }
            WM_NCCALCSIZE => {
                // No system caption: the client area starts at the window's top edge, so the tab strip
                // is the title bar. Sides and bottom keep Windows' own borders (resizing, shadow). A
                // maximized window hangs off the screen by its frame, so its content starts below that.
                let r = &mut *(lp as *mut RECT); // NCCALCSIZE_PARAMS starts with this rectangle too
                let top = r.top;
                let res = DefWindowProcW(hwnd, m, wp, lp);
                r.top = top + if IsZoomed(hwnd) != 0 { frame_y(hwnd) } else { 0 };
                res
            }
            WM_NCHITTEST => {
                let r = DefWindowProcW(hwnd, m, wp, lp);
                if r != HTCLIENT as isize {
                    return r; // the side and bottom borders
                }
                let mut pt = POINT { x: lx, y: ly };
                ScreenToClient(hwnd, &mut pt);
                nc_hit(pt.x, pt.y) as isize
            }
            WM_NCACTIVATE => {
                a.active = wp != 0;
                invalidate_tabs();
                DefWindowProcW(hwnd, m, wp, -1) // -1: there is no system caption to repaint
            }
            WM_NCMOUSEMOVE => {
                let hot = if is_cap(wp as u32) { wp as u32 } else { 0 };
                if hot != a.cap_hover {
                    a.cap_hover = hot;
                    if hot != a.cap_down {
                        a.cap_down = 0;
                    }
                    invalidate_tabs();
                }
                if hot != 0 && !a.nc_tracking {
                    a.nc_tracking = true;
                    let mut t: TRACKMOUSEEVENT = zeroed();
                    t.cbSize = size_of::<TRACKMOUSEEVENT>() as u32;
                    t.dwFlags = TME_LEAVE | TME_NONCLIENT;
                    t.hwndTrack = hwnd;
                    TrackMouseEvent(&mut t);
                }
                DefWindowProcW(hwnd, m, wp, lp)
            }
            WM_NCMOUSELEAVE => {
                a.nc_tracking = false;
                if a.cap_hover != 0 || a.cap_down != 0 {
                    a.cap_hover = 0;
                    a.cap_down = 0;
                    invalidate_tabs();
                }
                0
            }
            // The caption buttons are ours to draw, so their clicks are ours too (Windows would draw
            // its classic buttons over them): act on release over the button that was pressed.
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if is_cap(wp as u32) => {
                a.cap_down = wp as u32;
                a.cap_hover = wp as u32;
                invalidate_tabs();
                0
            }
            WM_NCLBUTTONUP if is_cap(wp as u32) => {
                let ht = wp as u32;
                let pressed = core::mem::take(&mut a.cap_down) == ht;
                invalidate_tabs();
                if pressed {
                    let cmd = match ht {
                        HTMINBUTTON => SC_MINIMIZE,
                        HTMAXBUTTON if IsZoomed(hwnd) != 0 => SC_RESTORE,
                        HTMAXBUTTON => SC_MAXIMIZE,
                        _ => SC_CLOSE,
                    };
                    PostMessageW(hwnd, WM_SYSCOMMAND, cmd as usize, 0);
                }
                0
            }
            WM_SETTINGCHANGE => {
                if lp != 0 && a.theme == 0 {
                    let s = String::from_utf16_lossy(core::slice::from_raw_parts(lp as *const u16, wlen(lp as *const u16)));
                    if s == "ImmersiveColorSet" {
                        apply_theme();
                    }
                }
                DefWindowProcW(hwnd, m, wp, lp)
            }
            _ => DefWindowProcW(hwnd, m, wp, lp),
        }
    }
}

fn bring_to_front() {
    let a = app();
    unsafe {
        if IsIconic(a.hwnd) != 0 {
            ShowWindow(a.hwnd, SW_RESTORE);
        }
        SetForegroundWindow(a.hwnd);
    }
}

// ------------------------------------------------------------------ main

struct Args {
    path: Option<Vec<u16>>,
    new_window: bool,
    import: bool,
}

fn parse_args() -> Args {
    let mut out = Args { path: None, new_window: false, import: false };
    unsafe {
        let p = GetCommandLineW();
        let cl = core::slice::from_raw_parts(p, wlen(p));
        let sp = |c: u16| c == b' ' as u16 || c == b'\t' as u16;
        let mut toks: Vec<(Vec<u16>, usize)> = Vec::new(); // (token, offset)
        let mut i = 0;
        while i < cl.len() {
            while i < cl.len() && sp(cl[i]) {
                i += 1;
            }
            if i >= cl.len() {
                break;
            }
            let start = i;
            let mut t = Vec::new();
            let mut q = false;
            while i < cl.len() && (q || !sp(cl[i])) {
                if cl[i] == b'"' as u16 {
                    q = !q;
                } else {
                    t.push(cl[i]);
                }
                i += 1;
            }
            toks.push((t, start));
        }
        // skip our own exe, and (when launched through the notepad.exe
        // redirect) the original notepad.exe path the system passes first
        let mut k = 1;
        if let Some((t, _)) = toks.get(1)
            && String::from_utf16_lossy(t).to_lowercase().ends_with("notepad.exe")
        {
            k = 2;
        }
        while let Some((t, start)) = toks.get(k) {
            let low = String::from_utf16_lossy(t).to_lowercase();
            if low == "/new" {
                out.new_window = true;
            } else if low == "--import-windows-notepad" {
                out.import = true;
            } else if low.starts_with('/') && low.len() <= 3 {
                // notepad's /a /w /p style switches: ignore
            } else {
                // Notepad treats the whole remainder as one file name
                let rest: Vec<u16> = cl[*start..].iter().copied().filter(|&c| c != b'"' as u16).collect();
                let s = String::from_utf16_lossy(&rest);
                out.path = Some(s.trim().encode_utf16().collect());
                break;
            }
            k += 1;
        }
    }
    out
}

fn full_path(p: &[u16]) -> Vec<u16> {
    let z = zt(p);
    let mut full = vec![0u16; 32768];
    let n = unsafe { GetFullPathNameW(z.as_ptr(), full.len() as u32, full.as_mut_ptr(), null_mut()) } as usize;
    if n == 0 || n >= full.len() {
        return p.to_vec();
    }
    full.truncate(n);
    full
}

/// Open a command-line / forwarded path (a new tab for files that don't exist yet).
fn open_arg(p: &[u16]) {
    let p = full_path(p);
    let pz = zt(&p);
    if unsafe { GetFileAttributesW(pz.as_ptr()) } != INVALID_FILE_ATTRIBUTES {
        open_in_tab(&p);
    } else {
        let a = app();
        if !is_pristine(a.cur) {
            new_tab();
        }
        cur_doc().path = p;
        update_title();
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AddVectoredExceptionHandler(first: u32, h: unsafe extern "system" fn(*const *const u32) -> i32) -> *mut c_void;
}

/// Debug aid (NOTEPAD_RS_DEBUG=1): log a backtrace for fatal exceptions.
unsafe extern "system" fn veh(info: *const *const u32) -> i32 {
    let code = unsafe { **info };
    if code >= 0xC0000000 {
        let dir = place::get().data.clone();
        let _ = std::fs::create_dir_all(&dir);
        let bt = std::backtrace::Backtrace::force_capture();
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("crash.log")) {
            let _ = write!(
                f,
                "exception {:#x}
{}

",
                code, bt
            );
        }
    }
    0
}

#[global_allocator]
static HEAP: arena::Routed = arena::Routed;

fn main() {
    if std::env::var_os("NOTEPAD_RS_DEBUG").is_some() {
        unsafe { AddVectoredExceptionHandler(1, veh) };
    }
    std::panic::set_hook(Box::new(|info| {
        let dir = place::get().data.clone();
        let _ = std::fs::create_dir_all(&dir);
        let bt = std::backtrace::Backtrace::force_capture();
        let _ = std::fs::write(
            dir.join("crash.log"),
            format!(
                "{}
{}",
                info, bt
            ),
        );
    }));
    unsafe {
        if helper::run() {
            return;
        }
        if let Some(code) = install::run() {
            std::process::exit(code);
        }
        let args = parse_args();
        let cls = w(CLASS);

        // Single instance: hand the request to the running main window.
        // A test profile (NOTEPAD_RS_PROFILE) gets its own primary instance, apart from the real one.
        // And a portable Notepad is apart from an installed one, and from a portable one somewhere else.
        let mut profile = reg_key()["Software\\notepad-rs".len()..].to_string();
        let tag = place::get().tag;
        if tag != 0 {
            profile = format!("-portable-{tag:x}");
        }
        let _mutex = CreateMutexW(null(), 0, w(&format!("Local\\notepad-rs-primary{profile}")).as_ptr());
        let primary = GetLastError() != ERROR_ALREADY_EXISTS;
        if !args.new_window && !primary {
            // the main window of this Notepad: each carries the number of where it is from
            let mine = w("NpPlace");
            let mut other = null_mut();
            for _ in 0..50 {
                let mut h = null_mut();
                loop {
                    h = FindWindowExW(null_mut(), h, cls.as_ptr(), null());
                    if h.is_null() || GetPropW(h, mine.as_ptr()) as usize == tag {
                        break;
                    }
                }
                other = h;
                if !other.is_null() {
                    break;
                }
                Sleep(100);
            }
            if !other.is_null() {
                let mut pid = 0;
                GetWindowThreadProcessId(other, &mut pid);
                AllowSetForegroundWindow(pid);
                let data: Vec<u16> = args.path.as_ref().map(|p| full_path(p)).unwrap_or_default();
                let cds = COPYDATASTRUCT {
                    dwData: if args.import { COPY_IMPORT } else { COPY_OPEN },
                    cbData: (data.len() * 2) as u32,
                    lpData: data.as_ptr() as *mut c_void,
                };
                SendMessageW(other, WM_COPYDATA, 0, &cds as *const _ as isize);
                return;
            }
        }

        let inst = GetModuleHandleW(null());
        let mut face = [0u16; 32];
        for (i, c) in "Consolas".encode_utf16().enumerate() {
            face[i] = c;
        }
        STATE = Box::into_raw(Box::new(App {
            inst,
            hwnd: null_mut(),
            edit: null_mut(),
            edit_proc: None,
            accel: null_mut(),
            font: null_mut(),
            ui_font: null_mut(),
            ui_bold: null_mut(),
            dpi: 96,
            status_h: 0,
            ui_h: 16,
            line_h: 16,
            font_px: 15,
            face,
            pt10: 110,
            weight: 400,
            italic: 0,
            charset: 1,
            wrap: false,
            packages: true,
            inline_checks: true,
            fmt_open: true,
            show_status: true,
            theme: 0,
            recent: Vec::new(),
            docs: Vec::new(),
            cur: 0,
            zoom: 100,
            last_pos: (0, 0),
            last_caption: String::new(),
            persistent: primary && !args.new_window,
            hover: Hit::None,
            tab_scroll: 0,
            menus: Vec::new(),
            cmp_menu: null_mut(),
            results: null_mut(),
            menu_open: None,
            drag: None,
            tracking: false,
            dark: false,
            br_editor: null_mut(),
            br_chrome: null_mut(),
            br_box: null_mut(),
            changed: false,
            undo_busy: false,
            session_due: 0,
            session_cursor: 0,
            history_cursor: 0,
            index_retry: false,
            find: findbar::Find::new(),
            home: home::Home::new(),
            md: mdview::Md::new(),
            live: livepreview::Live::new(),
            web: webpane::Web::new(),
            ac: autoedit::State::new(),
            comp: None,
            tip: None,
            pending_tip: None,
            diagnostic_marks: None,
            drag_selection: None,
            last_double: None,
            hold: paint::Hold::new(),
            tag_pair: None,
            split: split::Split::new(),
            cap_hover: 0,
            cap_down: 0,
            nc_tracking: false,
            active: true,
            check: None,
            spell: spell::Spell::new(),
            sys_edit: false,
            line_nums: false,
            show_ws: false,
            on_top: false,
            gut: gutter::Gutter::new(),
        }));
        let a = app();
        load_settings();
        a.accel = build_accel();

        // Release the cold loader and settings pages once, before restoring
        // any documents. Do not evict editor buffers on a timer or on input.
        K32EmptyWorkingSet(GetCurrentProcess());

        // Native creation sends synchronous layout messages which expect
        // a current document. No text is owned by this placeholder.
        a.docs.push(Doc::new(null_mut()));

        let icon = LoadIconW(inst, 1 as PCWSTR);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: LoadImageW(inst, 1 as PCWSTR, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), 0) as HICON,
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_ACCEPTFILES,
            cls.as_ptr(),
            w(APP).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        if place::get().tag != 0 {
            SetPropW(hwnd, w("NpPlace").as_ptr(), place::get().tag as HANDLE);
        }
        apply_theme();
        a.docs.clear();
        // Documents: the restored session (main window) or one empty tab.
        if a.persistent {
            session::restore();
        }
        if a.docs.is_empty() {
            a.docs.push(Doc::new(alloc_text(&[])));
        }
        a.cur = a.cur.min(a.docs.len() - 1);

        // A small restored session can wait for the initial focus and input
        // framework setup before releasing startup pages. Finish this work
        // before opening a file or activating a large recovery buffer.
        let settle_after_focus = args.path.is_none()
            && !args.import
            && (!a.docs[a.cur].lazy || a.docs[a.cur].disk.1 <= 32 * 1024)
            && a.docs.iter().filter(|d| !d.buf.is_null()).map(|d| LocalSize(d.buf)).sum::<usize>() <= 128 * 1024;
        if !settle_after_focus {
            K32EmptyWorkingSet(GetCurrentProcess());
        }

        // show the active tab (frees the editor's startup block)
        let i = a.cur;
        switch_to(i);

        let mut wp: WINDOWPLACEMENT = zeroed();
        let mut show = SW_SHOWDEFAULT;
        let wpb = core::slice::from_raw_parts_mut(&mut wp as *mut _ as *mut u8, size_of::<WINDOWPLACEMENT>());
        if a.persistent && reg_bin("Placement", wpb, RRF_RT_REG_BINARY).is_some() && wp.length == size_of::<WINDOWPLACEMENT>() as u32 {
            let max = wp.showCmd == SW_SHOWMAXIMIZED as u32;
            wp.showCmd = SW_HIDE as u32;
            SetWindowPlacement(hwnd, &wp);
            if max {
                show = SW_SHOWMAXIMIZED;
            }
        }
        // launched hidden (tests, scripts): stay hidden
        let mut si: STARTUPINFOW = zeroed();
        GetStartupInfoW(&mut si);
        if si.dwFlags & STARTF_USESHOWWINDOW != 0 && si.wShowWindow == SW_HIDE as u16 {
            show = SW_HIDE;
        }
        if let Some(p) = &args.path {
            open_arg(p);
        }
        if args.import {
            session::import_windows_notepad();
        }
        update_title();
        layout();
        if a.on_top {
            stay_on_top();
        }
        ShowWindow(hwnd, show);
        if show != SW_HIDE {
            // (a hidden launch must not grab the foreground via SetFocus)
            UpdateWindow(hwnd);
            SetFocus(a.edit);
        }
        schedule_session();
        SetTimer(hwnd, TIMER_SETTLE, 3_000, None);
        jumplist::later();
        if a.persistent {
            session::save_all(false);
        }

        if settle_after_focus {
            K32EmptyWorkingSet(GetCurrentProcess());
        }
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let a = app();
            // the keys of the Find in all tabs window are its own, not the editor's shortcuts
            if !a.results.is_null() && (msg.hwnd == a.results || IsChild(a.results, msg.hwnd) != 0) {
                if IsDialogMessageW(a.results, &msg) == 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                continue;
            }
            if TranslateAcceleratorW(a.hwnd, a.accel, &msg) != 0 {
                continue;
            }
            // Do not translate the completion shortcut into text. A WM_CHAR
            // that already exists is text regardless of later modifier state.
            let completion = msg.message == WM_KEYDOWN
                && msg.wParam == VK_SPACE as usize
                && (msg.hwnd == a.edit || (split::is_open() && msg.hwnd == a.split.h))
                && GetKeyState(VK_CONTROL as i32) < 0;
            if !completion {
                TranslateMessage(&msg);
            }
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod format_detection_tests {
    use super::*;

    fn decoded(bytes: &[u8], enc: Enc, eol: Eol, expected: &str) {
        let (actual_enc, actual_eol, h) = decode(bytes).unwrap();
        assert!(actual_enc == enc && actual_eol == eol);
        assert_eq!(String::from_utf16_lossy(Text::of(h).s()), expected);
        unsafe {
            LocalFree(h);
        }
    }

    #[test]
    fn failed_publication_preserves_original_and_cleans_staging() {
        use std::io::{self, Write};
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("np-save-{}", session::new_id()));
        std::fs::create_dir(&dir).unwrap();
        let dest = dir.join("original.txt");
        let p = session::os(&dest);
        std::fs::write(&dest, b"original").unwrap();
        let failed: io::Result<()> = atomic_save(&p, |f| {
            f.write_all(b"partial")?;
            Err(io::Error::from_raw_os_error(112))
        });
        assert_eq!(failed.unwrap_err().raw_os_error(), Some(112));
        assert_eq!(std::fs::read(&dest).unwrap(), b"original");
        let lock = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(&dest).unwrap();
        assert!(atomic_save(&p, |f| f.write_all(b"blocked")).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"original");
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(35));
            drop(lock);
        });
        atomic_save(&p, |f| f.write_all(b"retried")).unwrap();
        release.join().unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"retried");
        let conflict = atomic_save(&p, |f| {
            f.write_all(b"ours")?;
            std::fs::write(&dest, b"external change")
        });
        assert!(conflict.is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"external change");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        atomic_save(&p, |f| f.write_all(b"complete")).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"complete");
        std::fs::remove_file(dest).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn native_edit_grows_small_restored_and_decoded_buffers() {
        assert_eq!(edit_capacity(1 << 20), (1 << 20) + 1 + 32768);
        unsafe {
            for buf in [alloc_text(&[65, 13, 10, 66]), decode(b"A\nB").unwrap().2] {
                assert!(LocalSize(buf) < 1024);
                let h = CreateWindowExW(
                    0,
                    w("EDIT").as_ptr(),
                    null(),
                    WS_POPUP | ES_MULTILINE | ES_AUTOHSCROLL,
                    0,
                    0,
                    500,
                    100,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                assert!(!h.is_null());
                let old = sm(h, EM_GETHANDLE, 0, 0) as HLOCAL;
                sm(h, EM_SETHANDLE, buf as usize, 0);
                LocalFree(old);
                sm(h, EM_SETSEL, 4, 4);
                let append = w(&"x".repeat(4096));
                sm(h, EM_REPLACESEL, 0, append.as_ptr() as isize);
                let t = Text::get(h);
                assert_eq!(&t.s()[..4], &[65, 13, 10, 66]);
                assert_eq!(&t.s()[4..], &append[..4096]);
                drop(t);
                DestroyWindow(h);
            }
        }
    }

    #[test]
    fn majority_and_ties() {
        decoded(b"a\r\nb\nc\n", Enc::Utf8, Eol::Lf, "a\r\nb\r\nc\r\n");
        decoded(b"a\nb\r\nc\r\n", Enc::Utf8, Eol::Crlf, "a\r\nb\r\nc\r\n");
        decoded(b"a\rb\nc\r", Enc::Utf8, Eol::Cr, "a\r\nb\r\nc\r\n");
        decoded(b"a\nb\r\n", Enc::Utf8, Eol::Lf, "a\r\nb\r\n");
        decoded(b"", Enc::Utf8, Eol::Crlf, "");
    }

    #[test]
    fn unicode_orders_and_invalid_input() {
        decoded(b"\xef\xbb\xbfabc\n", Enc::Utf8Bom, Eol::Lf, "abc\r\n");
        decoded(b"\x00a\x00b\x00\n", Enc::Utf16Be, Eol::Lf, "ab\r\n");
        decoded(b"a\x00b\x00\n\x00", Enc::Utf16Le, Eol::Lf, "ab\r\n");
        decoded(b"\xfe\xff\x00a\x00\r", Enc::Utf16Be, Eol::Cr, "a\r\n");
        assert!(decode(b"\xff\xfeA").is_err());
        assert!(decode(b"\xef\xbb\xbf\xff").is_err());
    }
}
