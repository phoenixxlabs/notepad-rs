//! In-memory dialog templates (no resource compiler), dark-mode styling for
//! dialogs, and the Go To / Font dialogs.

use super::*;

pub const C_BUTTON: u16 = 0x80;
pub const C_EDIT: u16 = 0x81;
pub const C_STATIC: u16 = 0x82;
pub const C_LISTBOX: u16 = 0x83;

pub struct Tmpl {
    t: Vec<u16>,
    n: u16,
}

impl Tmpl {
    pub fn new(title: &str, cx: i16, cy: i16) -> Tmpl {
        let mut t = Vec::new();
        let style = DS_MODALFRAME as u32 | DS_SETFONT as u32 | DS_CENTER as u32 | WS_POPUP | WS_CAPTION | WS_SYSMENU;
        t.extend([style as u16, (style >> 16) as u16, 0, 0, 0, 0, 0, cx as u16, cy as u16, 0, 0]);
        t.extend(title.encode_utf16().chain(Some(0)));
        t.push(9);
        t.extend("Segoe UI".encode_utf16().chain(Some(0)));
        Tmpl { t, n: 0 }
    }

    pub fn item(&mut self, class: u16, id: u16, text: &str, r: [i16; 4], style: u32, ex: u32) -> &mut Self {
        let t = &mut self.t;
        if !t.len().is_multiple_of(2) {
            t.push(0);
        }
        let style = style | WS_CHILD | WS_VISIBLE;
        t.extend([style as u16, (style >> 16) as u16, ex as u16, (ex >> 16) as u16]);
        t.extend(r.map(|v| v as u16));
        t.push(id);
        t.extend([0xFFFF, class]);
        t.extend(text.encode_utf16().chain(Some(0)));
        t.push(0);
        self.n += 1;
        self
    }

    pub fn run(&mut self, owner: HWND, proc: DLGPROC, lp: isize) -> isize {
        self.t[4] = self.n;
        let mut aligned = vec![0u32; self.t.len().div_ceil(2)];
        unsafe {
            core::ptr::copy_nonoverlapping(self.t.as_ptr(), aligned.as_mut_ptr() as *mut u16, self.t.len());
            DialogBoxIndirectParamW(GetModuleHandleW(null()), aligned.as_ptr() as *const DLGTEMPLATE, owner, proc, lp)
        }
    }

    /// The dialog as a window that stays open beside its owner (the message loop has to know of it:
    /// see `App::results`). Hidden until it is shown.
    pub fn create(&mut self, owner: HWND, proc: DLGPROC, lp: isize) -> HWND {
        self.t[4] = self.n;
        let mut aligned = vec![0u32; self.t.len().div_ceil(2)];
        unsafe {
            core::ptr::copy_nonoverlapping(self.t.as_ptr(), aligned.as_mut_ptr() as *mut u16, self.t.len());
            CreateDialogIndirectParamW(GetModuleHandleW(null()), aligned.as_ptr() as *const DLGTEMPLATE, owner, proc, lp)
        }
    }
}

unsafe extern "system" fn theme_child(h: HWND, _: LPARAM) -> BOOL {
    unsafe {
        let mut cls = [0u16; 32];
        let n = GetClassNameW(h, cls.as_mut_ptr(), 32) as usize;
        let c = String::from_utf16_lossy(&cls[..n]).to_ascii_lowercase();
        allow_dark(h, true);
        match c.as_str() {
            "edit" | "combobox" => set_theme(h, Some("DarkMode_CFD")),
            _ => set_theme(h, Some("DarkMode_Explorer")),
        }
        SendMessageW(h, WM_THEMECHANGED, 0, 0);
    }
    1
}

/// Apply dark styling to a dialog and its children (no-op in light mode).
pub fn dark_dialog(h: HWND) {
    if !app().dark {
        return;
    }
    allow_dark(h, true);
    dark_titlebar(h, true);
    unsafe {
        EnumChildWindows(h, Some(theme_child), 0);
    }
}

/// WM_CTLCOLOR* handling for dark dialogs. Returns the brush to use.
pub fn dlg_color(m: u32, wp: WPARAM) -> Option<isize> {
    let a = app();
    if !a.dark {
        return None;
    }
    let p = pal();
    let dc = wp as HDC;
    unsafe {
        match m {
            WM_CTLCOLORDLG | WM_CTLCOLORBTN => Some(a.br_chrome as isize),
            WM_CTLCOLORSTATIC => {
                SetTextColor(dc, p.text);
                SetBkColor(dc, p.chrome);
                Some(a.br_chrome as isize)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                SetTextColor(dc, p.text);
                SetBkColor(dc, p.box_bg);
                Some(a.br_box as isize)
            }
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ Go To

pub fn goto_line() {
    let a = app();
    let line = Tmpl::new("Go To Line", 180, 60)
        .item(C_STATIC, 0xFFFF, "&Line number:", [7, 7, 166, 9], 0, 0)
        .item(C_EDIT, 100, "", [7, 18, 166, 13], WS_TABSTOP | ES_NUMBER | ES_AUTOHSCROLL, WS_EX_CLIENTEDGE)
        .item(C_BUTTON, IDOK as u16, "Go To", [69, 39, 50, 14], WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0)
        .item(C_BUTTON, IDCANCEL as u16, "Cancel", [123, 39, 50, 14], WS_TABSTOP, 0)
        .run(a.hwnd, Some(goto_proc), caret_pos().0 as isize);
    if line > 0 {
        // (with word wrap on the control's own lines are rows: the line of the text is found here)
        let idx = if a.wrap {
            gutter::line_start_of(line as usize - 1)
        } else {
            usize::try_from(sm(a.edit, EM_LINEINDEX, (line - 1) as usize, 0)).ok()
        };
        if let Some(idx) = idx {
            set_sel(idx, idx);
        }
    }
}

unsafe extern "system" fn goto_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if let Some(b) = dlg_color(m, wp) {
        return b;
    }
    unsafe {
        match m {
            WM_INITDIALOG => {
                dark_dialog(h);
                SetDlgItemInt(h, 100, lp as u32, 0);
                SendDlgItemMessageW(h, 100, EM_SETSEL, 0, -1);
                1
            }
            WM_COMMAND => {
                let id = (wp & 0xFFFF) as i32;
                if id == IDOK {
                    let mut ok = 0;
                    let n = GetDlgItemInt(h, 100, &mut ok, 0);
                    let max = if app().wrap { gutter::line_count() as u32 } else { sm(app().edit, EM_GETLINECOUNT, 0, 0) as u32 };
                    if ok == 0 || n < 1 || n > max {
                        msgbox(h, "The line number is beyond the total number of lines.", MB_OK);
                    } else {
                        EndDialog(h, n as isize);
                    }
                    1
                } else if id == IDCANCEL {
                    EndDialog(h, 0);
                    1
                } else {
                    0
                }
            }
            _ => 0,
        }
    }
}

// ------------------------------------------------------------------- Font

const F_FACE_E: i32 = 101;
const F_FACE_L: i32 = 102;
const F_STYLE_L: i32 = 104;
const F_SIZE_E: i32 = 105;
const F_SIZE_L: i32 = 106;
const F_SAMPLE: i32 = 107;
const LB_ADDSTRING: u32 = 0x180;
const LB_SETCURSEL: u32 = 0x186;
const LB_GETCURSEL: u32 = 0x188;
const LB_GETTEXT: u32 = 0x189;
const LB_SETTOPINDEX: u32 = 0x197;
const LB_FINDSTRING: u32 = 0x18F;
const LB_FINDSTRINGEXACT: u32 = 0x1A2;
const LBS_NOTIFY: u32 = 1;
const LBS_HASSTRINGS: u32 = 0x40;
const LBS_NOINTEGRALHEIGHT: u32 = 0x100;
const LBN_SELCHANGE: u32 = 1;
const LBN_DBLCLK: u32 = 2;
const SS_OWNERDRAW: u32 = 0xD;
const STYLES: [&str; 4] = ["Regular", "Italic", "Bold", "Bold Italic"];
const SIZES: [&str; 16] = ["8", "9", "10", "11", "12", "14", "16", "18", "20", "22", "24", "26", "28", "36", "48", "72"];

struct FontState {
    syncing: bool,
    sample: HFONT,
    result: Option<(Vec<u16>, i32, i32, u8)>,
}
static mut FS: FontState = FontState { syncing: false, sample: null_mut(), result: None };

unsafe extern "system" fn enum_face(lf: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, lp: LPARAM) -> i32 {
    unsafe {
        let v = &mut *(lp as *mut Vec<Vec<u16>>);
        let f = &(*lf).lfFaceName;
        let n = f.iter().position(|&c| c == 0).unwrap_or(32);
        if n > 0 && f[0] != b'@' as u16 {
            v.push(f[..n].to_vec());
        }
    }
    1
}

pub fn font_families() -> Vec<Vec<u16>> {
    let mut v: Vec<Vec<u16>> = Vec::new();
    unsafe {
        let dc = GetDC(null_mut());
        let mut lf: LOGFONTW = zeroed();
        lf.lfCharSet = 1; // DEFAULT_CHARSET
        EnumFontFamiliesExW(dc, &lf, Some(enum_face), &mut v as *mut _ as isize, 0);
        ReleaseDC(null_mut(), dc);
    }
    v.sort_by_key(|f| String::from_utf16_lossy(f).to_lowercase());
    v.dedup();
    v
}

fn item_text(h: HWND, id: i32) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetDlgItemTextW(h, id, b.as_mut_ptr(), 128) } as usize;
    String::from_utf16_lossy(&b[..n])
}

fn list_text(h: HWND, id: i32, i: isize) -> Vec<u16> {
    let mut b = [0u16; 128];
    unsafe { SendDlgItemMessageW(h, id, LB_GETTEXT, i as usize, b.as_mut_ptr() as isize) };
    let n = b.iter().position(|&c| c == 0).unwrap_or(0);
    b[..n].to_vec()
}

fn parse_size(s: &str) -> Option<i32> {
    let v: f32 = s.trim().parse().ok()?;
    let t = (v * 10.0).round() as i32;
    (10..=16380).contains(&t).then_some(t)
}

fn fmt_size(pt10: i32) -> String {
    if pt10 % 10 == 0 { format!("{}", pt10 / 10) } else { format!("{}.{}", pt10 / 10, pt10 % 10) }
}

fn sel_style(h: HWND) -> (i32, u8) {
    let i = unsafe { SendDlgItemMessageW(h, F_STYLE_L, LB_GETCURSEL, 0, 0) }.max(0);
    (if i >= 2 { 700 } else { 400 }, (i % 2) as u8)
}

fn update_sample(h: HWND) {
    unsafe {
        let face: Vec<u16> = item_text(h, F_FACE_E).encode_utf16().collect();
        let pt10 = parse_size(&item_text(h, F_SIZE_E)).unwrap_or(110);
        let (weight, italic) = sel_style(h);
        let mut lf: LOGFONTW = zeroed();
        lf.lfHeight = -((pt10 as i64 * compat::window_dpi(h) as i64 / 720).max(1) as i32);
        lf.lfWeight = weight;
        lf.lfItalic = italic;
        lf.lfCharSet = 1;
        lf.lfQuality = CLEARTYPE_QUALITY;
        let n = face.len().min(31);
        lf.lfFaceName[..n].copy_from_slice(&face[..n]);
        let f = CreateFontIndirectW(&lf);
        if !FS.sample.is_null() {
            DeleteObject(FS.sample as HGDIOBJ);
        }
        FS.sample = f;
        InvalidateRect(GetDlgItem(h, F_SAMPLE), null(), 1);
    }
}

pub fn choose_font() {
    let a = app();
    let r = Tmpl::new("Font", 290, 196)
        .item(C_STATIC, 0xFFFF, "&Font:", [7, 7, 140, 9], 0, 0)
        .item(C_EDIT, F_FACE_E as u16, "", [7, 17, 140, 13], WS_TABSTOP | ES_AUTOHSCROLL, WS_EX_CLIENTEDGE)
        .item(
            C_LISTBOX,
            F_FACE_L as u16,
            "",
            [7, 31, 140, 84],
            WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT,
            WS_EX_CLIENTEDGE,
        )
        .item(C_STATIC, 0xFFFF, "Font st&yle:", [154, 7, 70, 9], 0, 0)
        .item(
            C_LISTBOX,
            F_STYLE_L as u16,
            "",
            [154, 17, 70, 98],
            WS_TABSTOP | LBS_NOTIFY | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT,
            WS_EX_CLIENTEDGE,
        )
        .item(C_STATIC, 0xFFFF, "&Size:", [231, 7, 52, 9], 0, 0)
        .item(C_EDIT, F_SIZE_E as u16, "", [231, 17, 52, 13], WS_TABSTOP | ES_AUTOHSCROLL, WS_EX_CLIENTEDGE)
        .item(
            C_LISTBOX,
            F_SIZE_L as u16,
            "",
            [231, 31, 52, 84],
            WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT,
            WS_EX_CLIENTEDGE,
        )
        .item(C_STATIC, 0xFFFF, "Sample", [7, 122, 60, 9], 0, 0)
        .item(C_STATIC, F_SAMPLE as u16, "", [7, 132, 276, 36], SS_OWNERDRAW, 0)
        .item(C_BUTTON, IDOK as u16, "OK", [177, 175, 50, 14], WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0)
        .item(C_BUTTON, IDCANCEL as u16, "Cancel", [233, 175, 50, 14], WS_TABSTOP, 0)
        .run(a.hwnd, Some(font_proc), 0);
    unsafe {
        if r == 1
            && let Some((face, pt10, weight, italic)) = FS.result.take()
        {
            a.face = [0; 32];
            let n = face.len().min(31);
            a.face[..n].copy_from_slice(&face[..n]);
            a.pt10 = pt10;
            a.weight = weight;
            a.italic = italic;
            a.charset = 1;
            rebuild_fonts();
        }
        if !FS.sample.is_null() {
            DeleteObject(FS.sample as HGDIOBJ);
            FS.sample = null_mut();
        }
    }
    trim_ws();
}

unsafe extern "system" fn font_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if let Some(b) = dlg_color(m, wp) {
        return b;
    }
    unsafe {
        match m {
            WM_INITDIALOG => {
                let a = app();
                dark_dialog(h);
                let fl = GetDlgItem(h, F_FACE_L);
                SendMessageW(fl, WM_SETREDRAW, 0, 0);
                for f in font_families() {
                    let z = zt(&f);
                    SendMessageW(fl, LB_ADDSTRING, 0, z.as_ptr() as isize);
                }
                SendMessageW(fl, WM_SETREDRAW, 1, 0);
                for s in STYLES {
                    SendDlgItemMessageW(h, F_STYLE_L, LB_ADDSTRING, 0, w(s).as_ptr() as isize);
                }
                for s in SIZES {
                    SendDlgItemMessageW(h, F_SIZE_L, LB_ADDSTRING, 0, w(s).as_ptr() as isize);
                }
                FS.syncing = true;
                let face = &a.face[..wlen(a.face.as_ptr())];
                SetDlgItemTextW(h, F_FACE_E, zt(face).as_ptr());
                let i = SendMessageW(fl, LB_FINDSTRINGEXACT, usize::MAX, zt(face).as_ptr() as isize);
                SendMessageW(fl, LB_SETCURSEL, i as usize, 0);
                SendMessageW(fl, LB_SETTOPINDEX, i.max(0) as usize, 0);
                let st = (a.weight >= 600) as usize * 2 + a.italic.min(1) as usize;
                SendDlgItemMessageW(h, F_STYLE_L, LB_SETCURSEL, st, 0);
                let sz = fmt_size(a.pt10);
                SetDlgItemTextW(h, F_SIZE_E, w(&sz).as_ptr());
                let j = SendDlgItemMessageW(h, F_SIZE_L, LB_FINDSTRINGEXACT, usize::MAX, w(&sz).as_ptr() as isize);
                SendDlgItemMessageW(h, F_SIZE_L, LB_SETCURSEL, j as usize, 0);
                FS.syncing = false;
                update_sample(h);
                SetFocus(GetDlgItem(h, F_FACE_E));
                SendDlgItemMessageW(h, F_FACE_E, EM_SETSEL, 0, -1);
                0
            }
            WM_COMMAND => {
                let id = (wp & 0xFFFF) as i32;
                let code = ((wp >> 16) & 0xFFFF) as u32;
                match (id, code) {
                    (F_FACE_E, EN_CHANGE) if !FS.syncing => {
                        let t = w(&item_text(h, F_FACE_E));
                        let i = SendDlgItemMessageW(h, F_FACE_L, LB_FINDSTRING, usize::MAX, t.as_ptr() as isize);
                        if i >= 0 {
                            SendDlgItemMessageW(h, F_FACE_L, LB_SETCURSEL, i as usize, 0);
                            SendDlgItemMessageW(h, F_FACE_L, LB_SETTOPINDEX, i as usize, 0);
                        }
                        update_sample(h);
                    }
                    (F_FACE_L, LBN_SELCHANGE) | (F_SIZE_L, LBN_SELCHANGE) => {
                        let (e, l) = if id == F_FACE_L { (F_FACE_E, F_FACE_L) } else { (F_SIZE_E, F_SIZE_L) };
                        let i = SendDlgItemMessageW(h, l, LB_GETCURSEL, 0, 0);
                        if i >= 0 {
                            FS.syncing = true;
                            SetDlgItemTextW(h, e, zt(&list_text(h, l, i)).as_ptr());
                            FS.syncing = false;
                        }
                        update_sample(h);
                    }
                    (F_SIZE_E, EN_CHANGE) if !FS.syncing => {
                        let t = w(&item_text(h, F_SIZE_E));
                        let i = SendDlgItemMessageW(h, F_SIZE_L, LB_FINDSTRINGEXACT, usize::MAX, t.as_ptr() as isize);
                        SendDlgItemMessageW(h, F_SIZE_L, LB_SETCURSEL, i as usize, 0);
                        update_sample(h);
                    }
                    (F_STYLE_L, LBN_SELCHANGE) => update_sample(h),
                    (F_FACE_L, LBN_DBLCLK) | (IDOK, _) => {
                        let face = item_text(h, F_FACE_E);
                        let fw = w(&face);
                        let exact = SendDlgItemMessageW(h, F_FACE_L, LB_FINDSTRINGEXACT, usize::MAX, fw.as_ptr() as isize);
                        let Some(pt10) = parse_size(&item_text(h, F_SIZE_E)) else {
                            msgbox(h, "Size must be a number between 1 and 1638.", MB_ICONWARNING);
                            return 1;
                        };
                        if exact < 0 {
                            msgbox(h, "There is no font with that name.\nChoose a font from the list of fonts.", MB_ICONWARNING);
                            return 1;
                        }
                        let (weight, italic) = sel_style(h);
                        FS.result = Some((list_text(h, F_FACE_L, exact), pt10, weight, italic));
                        EndDialog(h, 1);
                    }
                    (IDCANCEL, _) => {
                        EndDialog(h, 0);
                    }
                    _ => return 0,
                }
                1
            }
            WM_DRAWITEM if wp == F_SAMPLE as usize => {
                let di = &*(lp as *const DRAWITEMSTRUCT);
                let p = pal();
                let dc = di.hDC;
                let rc = di.rcItem;
                fill(dc, &rc, p.border);
                let inner = RECT { left: rc.left + 1, top: rc.top + 1, right: rc.right - 1, bottom: rc.bottom - 1 };
                fill(dc, &inner, p.editor);
                let old = SelectObject(dc, FS.sample as HGDIOBJ);
                SetBkMode(dc, TRANSPARENT as i32);
                SetTextColor(dc, p.editor_text);
                let s = w("AaBbYyZz 0123 — The quick brown fox");
                let mut r = inner;
                DrawTextW(dc, s.as_ptr(), -1, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
                SelectObject(dc, old);
                1
            }
            _ => 0,
        }
    }
}
