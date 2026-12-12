//! Printing.
//!
//! The print dialog, the printer drivers and the spooler's client side are heavy and stay loaded once
//! used, so none of it happens in Notepad: File > Print starts `notepad-rs.exe --helper print`, hands
//! it the text over a pipe, and the helper shows the dialog, lays the pages out and prints
//! (src/helper.rs has the reasons). Notepad is free again as soon as the dialog closes.
//!
//! Page setup is Notepad's own small dialog; what it sets is kept in the registry, where the helper
//! reads it.
//!
//! Header and footer codes, as in Windows Notepad: `&f` the file's name, `&p` the page number, `&d`
//! the date, `&t` the time, `&l` `&c` `&r` what follows goes to the left, the centre, the right, `&&`
//! an ampersand; and `&P`, the number of pages.

use super::*;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::process::{Command, Stdio};
use windows_sys::Win32::Storage::Xps::{DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};

const TAB: usize = 8;
/// The longest run of text measured for one row. No page is wide enough for more.
const MAX_ROW: usize = 2048;

/// What Page setup holds.
pub struct Page {
    /// Left, top, right, bottom, in tenths of a millimetre.
    pub margins: [u32; 4],
    pub landscape: bool,
    pub numbers: bool,
    pub header: Vec<u16>,
    pub footer: Vec<u16>,
}

fn reg_text(name: &str) -> Option<Vec<u16>> {
    let mut b = [0u16; 128];
    let n = reg_bin(name, unsafe { core::slice::from_raw_parts_mut(b.as_mut_ptr() as *mut u8, 256) }, RRF_RT_REG_SZ)?;
    let v = &b[..(n / 2).min(128)];
    Some(v[..v.iter().position(|&c| c == 0).unwrap_or(v.len())].to_vec())
}

impl Page {
    pub fn load() -> Page {
        let m = |n: &str, d: u32| reg_dword(n).unwrap_or(d).min(1000);
        Page {
            margins: [m("PrintLeft", 200), m("PrintTop", 250), m("PrintRight", 200), m("PrintBottom", 250)],
            landscape: reg_dword("PrintLandscape") == Some(1),
            numbers: reg_dword("PrintNumbers") == Some(1),
            header: reg_text("PrintHeader").unwrap_or_else(|| "&f".encode_utf16().collect()),
            footer: reg_text("PrintFooter").unwrap_or_else(|| "Page &p".encode_utf16().collect()),
        }
    }

    fn save(&self) {
        let dw = |n: &str, v: u32| reg_set(n, REG_DWORD, &v as *const u32 as *const c_void, 4);
        for (n, v) in ["PrintLeft", "PrintTop", "PrintRight", "PrintBottom"].iter().zip(self.margins) {
            dw(n, v);
        }
        dw("PrintLandscape", self.landscape as u32);
        dw("PrintNumbers", self.numbers as u32);
        for (n, v) in [("PrintHeader", &self.header), ("PrintFooter", &self.footer)] {
            let z = zt(v);
            reg_set(n, REG_SZ, z.as_ptr() as *const c_void, (z.len() * 2) as u32);
        }
    }
}

// ---- layout (no printer needed) ------------------------------------------------------------------------

/// A line with its tabs turned into spaces, up to the next multiple of eight columns.
fn expand(line: &[u16], out: &mut Vec<u16>) {
    out.clear();
    for &c in line {
        if c == 9 {
            let n = TAB - out.len() % TAB;
            out.extend(core::iter::repeat_n(b' ' as u16, n));
        } else {
            out.push(c);
        }
    }
}

/// Break one line into rows. `fit(s)` says how many units of `s` fit across the page. A row ends after
/// the last space that fits; a word longer than the page is cut where the page ends.
fn wrap(e: &[u16], fit: &mut dyn FnMut(&[u16]) -> usize, out: &mut Vec<(usize, usize)>) {
    out.clear();
    if e.is_empty() {
        out.push((0, 0));
        return;
    }
    let mut a = 0;
    while a < e.len() {
        let rest = &e[a..(a + MAX_ROW).min(e.len())];
        let mut b = a + fit(rest).clamp(1, rest.len());
        if b < e.len() {
            let sp = b' ' as u16;
            if e[b] == sp {
                // the spaces at the break stay on this row
                while b < e.len() && e[b] == sp {
                    b += 1;
                }
            } else if let Some(k) = e[a..b].iter().rposition(|&c| c == sp)
                && e[a..a + k].iter().any(|&c| c != sp)
            {
                b = a + k + 1; // after the last space, unless all before it is the line's indent
            } else if (0xDC00..0xE000).contains(&e[b]) && b - a > 1 {
                b -= 1; // never between the halves of a surrogate pair
            }
        }
        out.push((a, b));
        a = b;
    }
}

/// Walk the rows of `t` as they will be printed: `f(row, line, text)` gets each row's number from 0,
/// the number of the line it starts (0 on a row a long line wrapped onto) and its text. `f` returns
/// false to stop. Gives the number of rows walked.
fn walk(t: &[u16], fit: &mut dyn FnMut(&[u16]) -> usize, f: &mut dyn FnMut(usize, usize, &[u16]) -> bool) -> usize {
    let (mut row, mut line, mut i) = (0, 0, 0);
    let mut e = Vec::new();
    let mut parts = Vec::new();
    loop {
        let le = lines::line_end(t, i);
        line += 1;
        expand(&t[i..le], &mut e);
        wrap(&e, fit, &mut parts);
        for (k, &(a, b)) in parts.iter().enumerate() {
            if !f(row, if k == 0 { line } else { 0 }, &e[a..b]) {
                return row;
            }
            row += 1;
        }
        if le + 2 > t.len() {
            return row;
        }
        i = le + 2;
    }
}

/// A header or footer, as its left, centre and right parts.
fn head(fmt: &[u16], name: &[u16], page: usize, pages: usize, date: &[u16], time: &[u16]) -> [Vec<u16>; 3] {
    let mut out = [Vec::new(), Vec::new(), Vec::new()];
    let mut at = 1; // the centre, unless it says otherwise
    let mut i = 0;
    while i < fmt.len() {
        let c = fmt[i];
        if c != b'&' as u16 || i + 1 >= fmt.len() {
            out[at].push(c);
            i += 1;
            continue;
        }
        let code = fmt[i + 1];
        i += 2;
        match if code < 128 { code as u8 } else { 0 } {
            b'l' | b'L' => at = 0,
            b'c' | b'C' => at = 1,
            b'r' | b'R' => at = 2,
            b'f' | b'F' => out[at].extend_from_slice(name),
            b'p' => out[at].extend(page.to_string().encode_utf16()),
            b'P' => out[at].extend(pages.to_string().encode_utf16()),
            b'd' | b'D' => out[at].extend_from_slice(date),
            b't' | b'T' => out[at].extend_from_slice(time),
            b'&' => out[at].push(c),
            _ => out[at].extend([c, code]),
        }
    }
    out
}

/// Tenths of a millimetre from "20", "12.5" or "12,5". None if it isn't a length from 0 to 100 mm.
fn parse_mm(s: &str) -> Option<u32> {
    let v: f64 = s.trim().replace(',', ".").parse().ok()?;
    (0.0..=100.0).contains(&v).then(|| (v * 10.0).round() as u32)
}

fn show_mm(v: u32) -> String {
    if v.is_multiple_of(10) { format!("{}", v / 10) } else { format!("{}.{}", v / 10, v % 10) }
}

// ---- File > Print, in Notepad --------------------------------------------------------------------------

/// Print the active tab: the helper shows the dialog; this returns when the dialog closes.
pub fn print() {
    let a = app();
    if place::forbids(place::NO_PRINT) {
        report(false, place::SWITCHED_OFF.into());
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let (s, e) = get_sel();
    let face = String::from_utf16_lossy(&a.face[..unsafe { wlen(a.face.as_ptr()) }]);
    let spawned = Command::new(exe)
        .args(["--helper", "print"])
        .args([(a.hwnd as isize).to_string(), s.to_string(), e.to_string(), a.pt10.to_string(), a.weight.to_string(), a.italic.to_string()])
        .args([a.charset.to_string(), face, doc_title(a.cur)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else {
        report(false, "Printing could not be started".into());
        return;
    };
    // the text, straight from the editor's own block
    if let Some(mut pipe) = child.stdin.take() {
        let t = Text::get(a.edit);
        let s = t.s();
        let _ = pipe.write_all(unsafe { core::slice::from_raw_parts(s.as_ptr() as *const u8, s.len() * 2) });
    }
    let Some(mut out) = child.stdout.take() else { return };
    unsafe {
        AllowSetForegroundWindow(child.id());
        EnableWindow(a.hwnd, 0);
    }
    // The helper closes its end of the pipe when the dialog is done, and prints on its own after that.
    // Wait on a thread so this one keeps painting.
    let waiter = std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = out.read_to_end(&mut said);
        said
    });
    let h = waiter.as_raw_handle() as HANDLE;
    unsafe {
        loop {
            if MsgWaitForMultipleObjects(1, &h, 0, INFINITE, QS_ALLINPUT) == WAIT_OBJECT_0 {
                break;
            }
            let mut msg: MSG = zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    PostQuitMessage(msg.wParam as i32);
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        EnableWindow(a.hwnd, 1);
        // back in front, if the dialog was (and not if the user has gone to another program)
        let front = GetForegroundWindow();
        let mut owner = 0;
        GetWindowThreadProcessId(front, &mut owner);
        if front.is_null() || front == a.hwnd || owner == child.id() {
            SetForegroundWindow(a.hwnd);
        }
    }
    let said = waiter.join().unwrap_or_default();
    let said = String::from_utf8_lossy(&said);
    if let Some(printer) = said.strip_prefix("ok ") {
        report(true, format!("Printing on {}", printer.trim()));
    } else if let Some(why) = said.strip_prefix("error ") {
        report(false, why.trim().to_string());
    }
    focus_edit();
}

// ---- File > Page setup, in Notepad ---------------------------------------------------------------------

const C_COMBOBOX: u16 = 0x85;
const CB_ADDSTRING: u32 = 0x143;
const CB_GETCURSEL: u32 = 0x147;
const CB_SETCURSEL: u32 = 0x14E;
const CBS_DROPDOWNLIST: u32 = 3;
const BS_AUTOCHECKBOX: u32 = 3;
const BM_GETCHECK: u32 = 0xF0;
const BM_SETCHECK: u32 = 0xF1;
const SS_NOTIFY: u32 = 0x100;
const P_ORIENT: i32 = 100;
const P_MARGIN0: i32 = 101; // left, top, right, bottom
const P_HEADER: i32 = 105;
const P_FOOTER: i32 = 106;
const P_NUMBERS: i32 = 107;
const P_NUMBERS_L: i32 = 108;

pub fn setup() {
    use dlg::{C_BUTTON, C_EDIT, C_STATIC};
    if place::forbids(place::NO_PRINT) {
        report(false, place::SWITCHED_OFF.into());
        return;
    }
    let edit = WS_TABSTOP | ES_AUTOHSCROLL;
    dlg::Tmpl::new("Page setup", 236, 178)
        .item(C_STATIC, 0xFFFF, "&Orientation:", [7, 9, 52, 9], 0, 0)
        .item(C_COMBOBOX, P_ORIENT as u16, "", [62, 7, 80, 60], WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST, 0)
        .item(C_STATIC, 0xFFFF, "Margins, in millimetres", [7, 30, 222, 9], 0, 0)
        .item(C_STATIC, 0xFFFF, "&Left:", [7, 45, 30, 9], 0, 0)
        .item(C_EDIT, P_MARGIN0 as u16, "", [40, 43, 34, 13], edit, WS_EX_CLIENTEDGE)
        .item(C_STATIC, 0xFFFF, "&Top:", [126, 45, 34, 9], 0, 0)
        .item(C_EDIT, P_MARGIN0 as u16 + 1, "", [162, 43, 34, 13], edit, WS_EX_CLIENTEDGE)
        .item(C_STATIC, 0xFFFF, "&Right:", [7, 62, 30, 9], 0, 0)
        .item(C_EDIT, P_MARGIN0 as u16 + 2, "", [40, 60, 34, 13], edit, WS_EX_CLIENTEDGE)
        .item(C_STATIC, 0xFFFF, "&Bottom:", [126, 62, 34, 9], 0, 0)
        .item(C_EDIT, P_MARGIN0 as u16 + 3, "", [162, 60, 34, 13], edit, WS_EX_CLIENTEDGE)
        .item(C_STATIC, 0xFFFF, "&Header:", [7, 84, 30, 9], 0, 0)
        .item(C_EDIT, P_HEADER as u16, "", [40, 82, 189, 13], edit, WS_EX_CLIENTEDGE)
        .item(C_STATIC, 0xFFFF, "&Footer:", [7, 101, 30, 9], 0, 0)
        .item(C_EDIT, P_FOOTER as u16, "", [40, 99, 189, 13], edit, WS_EX_CLIENTEDGE)
        .item(C_STATIC, 0xFFFF, "&&f file name   &&p page   &&P pages   &&d date   &&t time", [40, 116, 189, 9], 0, 0)
        .item(C_STATIC, 0xFFFF, "&&l &&c &&r put what follows left, centre, right", [40, 126, 189, 9], 0, 0)
        .item(C_STATIC, P_NUMBERS_L as u16, "Print line &numbers", [20, 142, 120, 9], SS_NOTIFY, 0)
        .item(C_BUTTON, P_NUMBERS as u16, "", [7, 141, 10, 10], WS_TABSTOP | BS_AUTOCHECKBOX, 0)
        .item(C_BUTTON, IDOK as u16, "OK", [125, 157, 50, 14], WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0)
        .item(C_BUTTON, IDCANCEL as u16, "Cancel", [179, 157, 50, 14], WS_TABSTOP, 0)
        .run(app().hwnd, Some(setup_proc), 0);
    focus_edit();
}

unsafe fn item_text(h: HWND, id: i32) -> Vec<u16> {
    let mut b = [0u16; 128];
    let n = unsafe { GetDlgItemTextW(h, id, b.as_mut_ptr(), 128) } as usize;
    b[..n.min(127)].to_vec()
}

unsafe extern "system" fn setup_proc(h: HWND, m: u32, wp: WPARAM, _lp: LPARAM) -> isize {
    if let Some(b) = dlg::dlg_color(m, wp) {
        return b;
    }
    unsafe {
        match m {
            WM_INITDIALOG => {
                dlg::dark_dialog(h);
                let p = Page::load();
                for s in ["Portrait", "Landscape"] {
                    SendDlgItemMessageW(h, P_ORIENT, CB_ADDSTRING, 0, w(s).as_ptr() as isize);
                }
                SendDlgItemMessageW(h, P_ORIENT, CB_SETCURSEL, p.landscape as usize, 0);
                for (k, v) in p.margins.iter().enumerate() {
                    SetDlgItemTextW(h, P_MARGIN0 + k as i32, w(&show_mm(*v)).as_ptr());
                }
                SetDlgItemTextW(h, P_HEADER, zt(&p.header).as_ptr());
                SetDlgItemTextW(h, P_FOOTER, zt(&p.footer).as_ptr());
                SendDlgItemMessageW(h, P_NUMBERS, BM_SETCHECK, p.numbers as usize, 0);
                1
            }
            WM_COMMAND => {
                let id = (wp & 0xFFFF) as i32;
                match id {
                    IDOK => {
                        let mut p = Page::load();
                        for k in 0..4 {
                            let s = String::from_utf16_lossy(&item_text(h, P_MARGIN0 + k as i32));
                            match parse_mm(&s) {
                                Some(v) => p.margins[k] = v,
                                None => {
                                    msgbox(h, "A margin is a number of millimetres from 0 to 100.", MB_OK);
                                    SetFocus(GetDlgItem(h, P_MARGIN0 + k as i32));
                                    return 1;
                                }
                            }
                        }
                        p.landscape = SendDlgItemMessageW(h, P_ORIENT, CB_GETCURSEL, 0, 0) == 1;
                        p.numbers = SendDlgItemMessageW(h, P_NUMBERS, BM_GETCHECK, 0, 0) == 1;
                        p.header = item_text(h, P_HEADER);
                        p.footer = item_text(h, P_FOOTER);
                        p.save();
                        EndDialog(h, 1);
                        1
                    }
                    IDCANCEL => {
                        EndDialog(h, 0);
                        1
                    }
                    // the check box has no text of its own (a themed one can't be dark): its label works it
                    P_NUMBERS_L => {
                        let on = SendDlgItemMessageW(h, P_NUMBERS, BM_GETCHECK, 0, 0) == 1;
                        SendDlgItemMessageW(h, P_NUMBERS, BM_SETCHECK, !on as usize, 0);
                        1
                    }
                    _ => 0,
                }
            }
            _ => 0,
        }
    }
}

// ---- the helper's side ---------------------------------------------------------------------------------

/// The font the editor shows, for the helper.
pub struct Face {
    pub pt10: i32,
    pub weight: i32,
    pub italic: u8,
    pub charset: u8,
    pub name: Vec<u16>,
}

/// A sheet of paper, in the dots of whatever draws on it.
pub struct Sheet {
    /// Dots to the inch, across and down.
    pub dpi: (i32, i32),
    /// The whole sheet.
    pub size: (i32, i32),
    /// Where the part that can be printed on starts (drawing is measured from there), and how big it is.
    pub off: (i32, i32),
    pub area: (i32, i32),
}

impl Sheet {
    fn of(dc: HDC) -> Sheet {
        let cap = |i: u32| unsafe { GetDeviceCaps(dc, i as _) };
        Sheet {
            dpi: (cap(LOGPIXELSX).max(1), cap(LOGPIXELSY).max(1)),
            size: (cap(PHYSICALWIDTH), cap(PHYSICALHEIGHT)),
            off: (cap(PHYSICALOFFSETX), cap(PHYSICALOFFSETY)),
            area: (cap(HORZRES), cap(VERTRES)),
        }
    }
}

/// What `draw` asks of whatever takes the pages. Each answers whether it worked.
pub enum Step {
    /// There is something to print: the document starts.
    Start,
    /// A page starts.
    Page,
    /// Page n is drawn.
    PageDone(usize),
    /// That was the last page.
    Done,
}

fn width(dc: HDC, s: &[u16]) -> i32 {
    let mut sz: SIZE = unsafe { zeroed() };
    if !s.is_empty() {
        unsafe { GetTextExtentPoint32W(dc, s.as_ptr(), s.len() as i32, &mut sz) };
    }
    sz.cx
}

/// Draw `t` on `dc`, a page at a time: the pages in `ranges` (counted from 1), or all of them when it is
/// empty. `step` is told where the document and each page start and end. Gives the number of pages the
/// whole text takes, or None if a step failed.
fn draw(
    dc: HDC,
    sheet: &Sheet,
    document: (&[u16], &[u16]),
    face: &Face,
    page: &Page,
    ranges: &[(usize, usize)],
    step: &mut dyn FnMut(Step) -> bool,
) -> Option<usize> {
    let (t, title) = document;
    unsafe {
        let px = |mm10: u32, dpi: i32| (mm10 as i64 * dpi as i64 / 254) as i32;
        // the text's box, never outside what can be printed on
        let left = (px(page.margins[0], sheet.dpi.0) - sheet.off.0).max(0);
        let top = (px(page.margins[1], sheet.dpi.1) - sheet.off.1).max(0);
        let right = (sheet.size.0 - px(page.margins[2], sheet.dpi.0) - sheet.off.0).min(sheet.area.0).max(left + 1);
        let bottom = (sheet.size.1 - px(page.margins[3], sheet.dpi.1) - sheet.off.1).min(sheet.area.1).max(top + 1);

        let mut lf: LOGFONTW = zeroed();
        lf.lfHeight = -((face.pt10 as i64 * sheet.dpi.1 as i64 / 720).max(1) as i32);
        lf.lfWeight = face.weight;
        lf.lfItalic = face.italic;
        lf.lfCharSet = face.charset;
        let n = face.name.len().min(31);
        lf.lfFaceName[..n].copy_from_slice(&face.name[..n]);
        let font = CreateFontIndirectW(&lf);
        let old = SelectObject(dc, font as HGDIOBJ);
        let mut tm: TEXTMETRICW = zeroed();
        GetTextMetricsW(dc, &mut tm);
        let lh = (tm.tmHeight + tm.tmExternalLeading).max(1);
        let ave = tm.tmAveCharWidth.max(1);

        // room for the header and the footer: a line each, and half a line of air
        let head_h = if page.header.is_empty() { 0 } else { lh * 3 / 2 };
        let foot_h = if page.footer.is_empty() { 0 } else { lh * 3 / 2 };
        let per_page = ((bottom - top - head_h - foot_h) / lh).max(1) as usize;
        // and for the line numbers
        let lines = 1 + t.windows(2).filter(|x| x[0] == CR && x[1] == LF).count();
        let num_w = if page.numbers { ave * (lines.to_string().len().max(3) as i32 + 2) } else { 0 };
        let body_w = (right - left - num_w).max(ave);

        let mut fit = |s: &[u16]| {
            let (mut n, mut sz) = (0i32, zeroed::<SIZE>());
            GetTextExtentExPointW(dc, s.as_ptr(), s.len() as i32, body_w, &mut n, null_mut(), &mut sz);
            n.max(0) as usize
        };
        let rows = walk(t, &mut fit, &mut |_, _, _| true);
        let pages = rows.div_ceil(per_page).max(1);
        let want = |n: usize| ranges.is_empty() || ranges.iter().any(|r| r.0 <= n && n <= r.1);
        let last = ranges.iter().map(|r| r.1).max().unwrap_or(pages).min(pages);
        let mut ok = true;
        if (1..=last).any(want) {
            let (mut tb, mut db) = ([0u16; 64], [0u16; 64]);
            let tn = GetTimeFormatEx(null(), TIME_NOSECONDS, null(), null(), tb.as_mut_ptr(), 64);
            let dn = GetDateFormatEx(null(), DATE_SHORTDATE, null(), null(), db.as_mut_ptr(), 64, null());
            let (time, date) = (&tb[..(tn.max(1) - 1) as usize], &db[..(dn.max(1) - 1) as usize]);
            let band = |fmt: &[u16], y: i32, n: usize| {
                let parts = head(fmt, title, n, pages, date, time);
                TextOutW(dc, left, y, parts[0].as_ptr(), parts[0].len() as i32);
                TextOutW(dc, left + (right - left - width(dc, &parts[1])) / 2, y, parts[1].as_ptr(), parts[1].len() as i32);
                TextOutW(dc, right - width(dc, &parts[2]), y, parts[2].as_ptr(), parts[2].len() as i32);
            };
            ok = step(Step::Start);
            let mut open = 0; // the page being drawn, 0 between pages
            if ok {
                walk(t, &mut fit, &mut |row, line, text| {
                    let n = row / per_page + 1;
                    if n != open {
                        if open != 0 {
                            ok &= step(Step::PageDone(open));
                            open = 0;
                        }
                        if n > last || !ok {
                            return false;
                        }
                        if !want(n) {
                            return true;
                        }
                        if !step(Step::Page) {
                            ok = false;
                            return false;
                        }
                        open = n;
                        // a page starts with the printer's own settings
                        SelectObject(dc, font as HGDIOBJ);
                        SetBkMode(dc, TRANSPARENT as i32);
                        SetTextColor(dc, 0);
                        SetTextAlign(dc, TA_LEFT | TA_TOP);
                        if head_h > 0 {
                            band(&page.header, top, n);
                        }
                        if foot_h > 0 {
                            band(&page.footer, bottom - lh, n);
                        }
                    }
                    let y = top + head_h + (row % per_page) as i32 * lh;
                    if line != 0 && num_w > 0 {
                        let s: Vec<u16> = line.to_string().encode_utf16().collect();
                        SetTextColor(dc, 0x808080);
                        TextOutW(dc, left + num_w - ave * 2 - width(dc, &s), y, s.as_ptr(), s.len() as i32);
                        SetTextColor(dc, 0);
                    }
                    TextOutW(dc, left + num_w, y, text.as_ptr(), text.len() as i32);
                    true
                });
                if open != 0 {
                    ok &= step(Step::PageDone(open));
                }
                ok &= step(Step::Done);
            }
        }
        SelectObject(dc, old);
        DeleteObject(font as HGDIOBJ);
        ok.then_some(pages)
    }
}

/// Send `t` to the printer behind `dc` (into the file `output`, if there is one).
fn job(dc: HDC, t: &[u16], title: &[u16], face: &Face, page: &Page, ranges: &[(usize, usize)], output: Option<&[u16]>) -> Option<usize> {
    let name = zt(title);
    let out = output.map(zt);
    let mut di: DOCINFOW = unsafe { zeroed() };
    di.cbSize = size_of::<DOCINFOW>() as i32;
    di.lpszDocName = name.as_ptr();
    di.lpszOutput = out.as_ref().map_or(null(), |o| o.as_ptr());
    draw(dc, &Sheet::of(dc), (t, title), face, page, ranges, &mut |s| unsafe {
        match s {
            Step::Start => StartDocW(dc, &di) > 0,
            Step::Page => StartPage(dc) > 0,
            Step::PageDone(_) => EndPage(dc) > 0,
            Step::Done => EndDoc(dc) > 0,
        }
    })
}

fn arg_face(a: &[String], at: usize) -> Face {
    let n = |k: usize| a.get(at + k).and_then(|s| s.parse::<i32>().ok());
    let name: Vec<u16> = a.get(at + 4).map(|s| s.encode_utf16().collect()).unwrap_or_default();
    Face {
        pt10: n(0).unwrap_or(110).clamp(10, 16380),
        weight: n(1).unwrap_or(400),
        italic: n(2).unwrap_or(0) as u8,
        charset: n(3).unwrap_or(1) as u8,
        name: if name.is_empty() { "Consolas".encode_utf16().collect() } else { name },
    }
}

fn units(bytes: &[u8]) -> Vec<u16> {
    bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect()
}

/// `--helper print <owner> <sel from> <sel to> <pt10> <weight> <italic> <charset> <face> <title>`, with
/// the text (UTF-16) on stdin. Says `ok <printer>` on stdout, or nothing if the dialog was cancelled,
/// and closes it: that is when Notepad stops waiting. The printing itself comes after.
pub fn helper(a: &[String]) {
    type Pd = unsafe extern "system" fn(*mut PRINTDLGW) -> BOOL;
    type PdEx = unsafe extern "system" fn(*mut PRINTDLGEXW) -> i32;
    let mut bytes = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut bytes);
    let text = units(&bytes);
    drop(bytes);
    let arg = |i: usize| a.get(i).cloned().unwrap_or_default();
    let owner = arg(3).parse::<isize>().unwrap_or(0) as HWND;
    let (s, e) = (arg(4).parse::<usize>().unwrap_or(0).min(text.len()), arg(5).parse::<usize>().unwrap_or(0).min(text.len()));
    let (s, e) = (s.min(e), s.max(e));
    let face = arg_face(a, 6);
    let title: Vec<u16> = arg(11).encode_utf16().collect();
    let page = Page::load();
    let say = |s: &str| {
        let mut o = std::io::stdout();
        let _ = o.write_all(s.as_bytes());
        let _ = o.flush();
        unsafe { CloseHandle(o.as_raw_handle() as HANDLE) };
    };
    unsafe {
        let Some(f) = sys_proc("comdlg32.dll", b"PrintDlgExW\0") else { return };
        let f: PdEx = transmute(f);
        if IsWindow(owner) == 0 {
            return; // the dialog can't do without one
        }
        let mut pages = [PRINTPAGERANGE { nFromPage: 0, nToPage: 0 }; 8];
        let mut pd: PRINTDLGEXW = zeroed();
        pd.lStructSize = size_of::<PRINTDLGEXW>() as u32;
        pd.hwndOwner = owner;
        // the default printer's settings, turned the way Page setup says
        if let Some(d) = sys_proc("comdlg32.dll", b"PrintDlgW\0") {
            let d: Pd = transmute(d);
            let mut def: PRINTDLGW = zeroed();
            def.lStructSize = size_of::<PRINTDLGW>() as u32;
            def.Flags = PD_RETURNDEFAULT | PD_NOWARNING;
            if d(&mut def) != 0 && !def.hDevMode.is_null() {
                let dm = GlobalLock(def.hDevMode) as *mut DEVMODEW;
                if !dm.is_null() {
                    (*dm).Anonymous1.Anonymous1.dmOrientation = if page.landscape { 2 } else { 1 };
                    (*dm).dmFields |= DM_ORIENTATION;
                    GlobalUnlock(def.hDevMode);
                }
                pd.hDevMode = def.hDevMode;
                pd.hDevNames = def.hDevNames;
            }
        }
        pd.Flags = PD_RETURNDC | PD_NOCURRENTPAGE | PD_USEDEVMODECOPIESANDCOLLATE | if s == e { PD_NOSELECTION } else { 0 };
        pd.nMaxPageRanges = pages.len() as u32;
        pd.lpPageRanges = pages.as_mut_ptr();
        pd.nMinPage = 1;
        pd.nMaxPage = 9999;
        pd.nCopies = 1;
        pd.nStartPage = START_PAGE_GENERAL;
        if f(&mut pd) != 0 || pd.dwResultAction != PD_RESULT_PRINT || pd.hDC.is_null() {
            say("");
            return;
        }
        let mut printer = String::new();
        if !pd.hDevNames.is_null() {
            let dn = GlobalLock(pd.hDevNames) as *const u16;
            if !dn.is_null() {
                let p = dn.add(*dn.add(1) as usize); // DEVNAMES.wDeviceOffset
                printer = String::from_utf16_lossy(core::slice::from_raw_parts(p, wlen(p)));
                GlobalUnlock(pd.hDevNames);
            }
        }
        say(&format!("ok {printer}"));
        let body = if pd.Flags & PD_SELECTION != 0 { &text[s..e] } else { &text[..] };
        let mut ranges = Vec::new();
        if pd.Flags & PD_PAGENUMS != 0 {
            for r in &pages[..(pd.nPageRanges as usize).min(pages.len())] {
                ranges.push((r.nFromPage as usize, (r.nToPage as usize).max(r.nFromPage as usize)));
            }
        }
        if job(pd.hDC, body, &title, &face, &page, &ranges, None).is_none() {
            let why = format!("{} could not be printed: the printer did not take it.", String::from_utf16_lossy(&title));
            MessageBoxW(null_mut(), w(&why).as_ptr(), w(APP).as_ptr(), MB_OK | MB_ICONWARNING);
        }
        DeleteDC(pd.hDC);
    }
}

/// `--helper print-file <text file, UTF-16> <output> <printer> <pt10> <weight> <italic> <charset> <face>
/// <title> [<from page> <to page>]`: print with no dialog, into the file `<output>` (a PDF, with
/// "Microsoft Print to PDF"). With `:image` for the printer the pages are drawn as pictures instead, an
/// A4 sheet at 144 dots to the inch, to `<output>-<page>.bmp`. Says `pages N` on stdout. This is how the
/// tests print.
pub fn helper_file(a: &[String]) {
    let arg = |i: usize| a.get(i).cloned().unwrap_or_default();
    let Ok(bytes) = std::fs::read(arg(3)) else { return };
    let text = units(&bytes);
    let title: Vec<u16> = arg(11).encode_utf16().collect();
    let (face, page) = (arg_face(a, 6), Page::load());
    let ranges: Vec<(usize, usize)> = match (arg(12).parse(), arg(13).parse()) {
        (Ok(from), Ok(to)) => vec![(from, to)],
        _ => Vec::new(),
    };
    let done = if arg(5) == ":image" {
        image(&text, &title, &face, &page, &ranges, &arg(4))
    } else {
        let out: Vec<u16> = arg(4).encode_utf16().collect();
        unsafe {
            let dc = CreateDCW(null(), w(&arg(5)).as_ptr(), null(), null());
            if dc.is_null() {
                let _ = std::io::stdout().write_all(b"error no such printer");
                return;
            }
            let n = job(dc, &text, &title, &face, &page, &ranges, Some(&out));
            DeleteDC(dc);
            n
        }
    };
    let said = done.map_or("error the printer did not take it".to_string(), |n| format!("pages {n}"));
    let _ = std::io::stdout().write_all(said.as_bytes());
}

/// Pages as pictures: what a printer would be sent, drawn on a bitmap.
fn image(t: &[u16], title: &[u16], face: &Face, page: &Page, ranges: &[(usize, usize)], out: &str) -> Option<usize> {
    const DPI: i32 = 144;
    let (mut w, mut h) = (210 * DPI * 10 / 254, 297 * DPI * 10 / 254);
    if page.landscape {
        core::mem::swap(&mut w, &mut h);
    }
    // a printer can't reach the last few millimetres of the sheet: neither does this
    let edge = 4 * DPI * 10 / 254;
    let sheet = Sheet { dpi: (DPI, DPI), size: (w, h), off: (edge, edge), area: (w - 2 * edge, h - 2 * edge) };
    unsafe {
        let mut bi: BITMAPINFO = zeroed();
        bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = sheet.area.0;
        bi.bmiHeader.biHeight = sheet.area.1;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits: *mut c_void = null_mut();
        let dc = CreateCompatibleDC(null_mut());
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp as HGDIOBJ);
        let size = (sheet.area.0 * sheet.area.1 * 4) as usize;
        let n = draw(dc, &sheet, (t, title), face, page, ranges, &mut |s| match s {
            Step::Page => {
                core::slice::from_raw_parts_mut(bits as *mut u8, size).fill(255);
                true
            }
            Step::PageDone(n) => {
                GdiFlush();
                let mut f = Vec::with_capacity(54 + size);
                f.extend_from_slice(b"BM");
                f.extend_from_slice(&(54 + size as u32).to_le_bytes());
                f.extend_from_slice(&[0; 4]);
                f.extend_from_slice(&54u32.to_le_bytes());
                f.extend_from_slice(core::slice::from_raw_parts(&bi.bmiHeader as *const _ as *const u8, 40));
                f.extend_from_slice(core::slice::from_raw_parts(bits as *const u8, size));
                std::fs::write(format!("{out}-{n}.bmp"), f).is_ok()
            }
            _ => true,
        });
        SelectObject(dc, old);
        DeleteObject(bmp as HGDIOBJ);
        DeleteDC(dc);
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.replace('\n', "\r\n").encode_utf16().collect()
    }

    /// Rows of `src` on a page `cols` characters wide, as "line|text".
    fn rows(src: &str, cols: usize) -> Vec<String> {
        let mut out = Vec::new();
        walk(&u(src), &mut |s: &[u16]| s.len().min(cols), &mut |_, line, text| {
            out.push(format!("{}|{}", line, String::from_utf16_lossy(text)));
            true
        });
        out
    }

    #[test]
    fn wrapping() {
        assert_eq!(rows("one\n\nthree", 10), ["1|one", "2|", "3|three"]);
        assert_eq!(rows("the quick brown fox", 10), ["1|the quick ", "0|brown fox"]);
        assert_eq!(rows("aaaa bbbb", 4), ["1|aaaa ", "0|bbbb"], "the space at the break stays on its row");
        assert_eq!(rows("abcdefghij", 4), ["1|abcd", "0|efgh", "0|ij"], "a word longer than the page is cut");
        assert_eq!(rows("    abcdefghij", 8), ["1|    abcd", "0|efghij"], "and stays beside its indent");
        assert_eq!(rows("a\tb", 20), ["1|a       b"], "a tab goes to the next multiple of eight");
        assert_eq!(rows("12345678\tb", 20), ["1|12345678        b"]);
        assert_eq!(rows("", 10), ["1|"]);
        assert_eq!(rows("x\n", 10), ["1|x", "2|"]);
        // a surrogate pair is never split
        let v = rows("ab\u{1F600}cd", 3);
        assert_eq!(v, ["1|ab", "0|\u{1F600}c", "0|d"]);
    }

    #[test]
    fn stops_when_told() {
        let mut seen = 0;
        let n = walk(&u("a\nb\nc\nd"), &mut |s: &[u16]| s.len(), &mut |row, _, _| {
            seen += 1;
            row < 1
        });
        assert_eq!((n, seen), (1, 2));
    }

    #[test]
    fn headers() {
        let s = |v: &[Vec<u16>; 3]| v.clone().map(|x| String::from_utf16_lossy(&x));
        let h = |f: &str| s(&head(&u(f), &u("a.txt"), 2, 9, &u("10/12/2026"), &u("09:30")));
        assert_eq!(h("&f"), ["", "a.txt", ""]);
        assert_eq!(h("Page &p of &P"), ["", "Page 2 of 9", ""]);
        assert_eq!(h("&l&f&c&d &t&rPage &p"), ["a.txt", "10/12/2026 09:30", "Page 2"]);
        assert_eq!(h("Q&&A &x &"), ["", "Q&A &x &", ""]);
        assert_eq!(h(""), ["", "", ""]);
    }

    #[test]
    fn millimetres() {
        assert_eq!(parse_mm("20"), Some(200));
        assert_eq!(parse_mm(" 12.5 "), Some(125));
        assert_eq!(parse_mm("12,5"), Some(125));
        assert_eq!(parse_mm("0"), Some(0));
        assert_eq!(parse_mm("100.1"), None);
        assert_eq!(parse_mm("-1"), None);
        assert_eq!(parse_mm("wide"), None);
        assert_eq!(show_mm(200), "20");
        assert_eq!(show_mm(125), "12.5");
    }
}
