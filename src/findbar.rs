//! Inline Find / Replace bar (Windows 11 style), fully themed: search as you
//! type, match case / whole word / regular expression toggles, results shown in
//! the bar instead of message boxes.

use super::*;

const B_EXPAND: i32 = 1;
const B_CASE: i32 = 2;
const B_WORD: i32 = 3;
const B_PREV: i32 = 4;
const B_NEXT: i32 = 5;
const B_CLOSE: i32 = 6;
const B_REPL: i32 = 7;
const B_REPLALL: i32 = 8;
const B_REGEX: i32 = 9;
const BOX_FIND: i32 = 20;
const BOX_REPL: i32 = 21;
const STATUS: i32 = 30;

pub struct Find {
    pub hwnd: HWND,
    pub find_edit: HWND,
    pub repl_edit: HWND,
    pub visible: bool,
    pub replace: bool,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    hover: i32,
    press: i32,
    status: String,
    status_bad: bool,
    edit_proc: WNDPROC,
    tracking: bool,
    syncing: bool,
}

impl Find {
    pub fn new() -> Find {
        Find {
            hwnd: null_mut(),
            find_edit: null_mut(),
            repl_edit: null_mut(),
            visible: false,
            replace: false,
            case: false,
            word: false,
            regex: false,
            hover: 0,
            press: 0,
            status: String::new(),
            status_bad: false,
            edit_proc: None,
            tracking: false,
            syncing: false,
        }
    }
}

fn f() -> &'static mut Find {
    &mut app().find
}

fn row_h() -> i32 {
    scale(44)
}

pub fn height() -> i32 {
    let f = f();
    if !f.visible { 0 } else { row_h() * if f.replace { 2 } else { 1 } }
}

fn create(parent: HWND) {
    let a = app();
    unsafe {
        let cls = w("NpFindBar");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(bar_proc),
            hInstance: a.inst,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc);
        let f = f();
        f.hwnd = CreateWindowExW(0, cls.as_ptr(), null(), WS_CHILD | WS_CLIPCHILDREN, 0, 0, 0, 0, parent, null_mut(), a.inst, null());
        for (slot, cue) in [(&mut f.find_edit, "Find"), (&mut f.repl_edit, "Replace with")] {
            let e = CreateWindowExW(
                0,
                w("EDIT").as_ptr(),
                null(),
                WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL,
                0,
                0,
                0,
                0,
                f.hwnd,
                null_mut(),
                a.inst,
                null(),
            );
            sm(e, EM_SETCUEBANNER, 1, w(cue).as_ptr() as isize);
            let prev = SetWindowLongPtrW(e, GWLP_WNDPROC, field_proc as *const () as isize);
            f.edit_proc = transmute::<isize, WNDPROC>(prev);
            *slot = e;
        }
    }
}

pub fn on_fonts() {
    let a = app();
    let f = f();
    for e in [f.find_edit, f.repl_edit] {
        if !e.is_null() {
            sm(e, WM_SETFONT, a.ui_font as usize, 0);
        }
    }
}

pub fn on_theme() {
    let a = app();
    let f = f();
    for e in [f.find_edit, f.repl_edit] {
        if !e.is_null() {
            allow_dark(e, a.dark);
            set_theme(e, if a.dark { Some("DarkMode_CFD") } else { None });
        }
    }
    if !f.hwnd.is_null() {
        unsafe { InvalidateRect(f.hwnd, null(), 0) };
    }
}

/// Rectangles for every control in the bar (bar-relative).
fn items(width: i32) -> Vec<(i32, RECT)> {
    let ff = f();
    let pad = scale(8);
    let b = scale(30);
    let gap = scale(4);
    let rh = row_h();
    let by = (rh - b) / 2;
    let sq = |x: i32, y0: i32| RECT { left: x, top: y0 + by, right: x + b, bottom: y0 + by + b };
    let fixed = pad + b + gap + 5 * (b + gap) + gap + scale(110) + b + 2 * pad;
    let box_w = (width - fixed).clamp(scale(140), scale(380));
    let mut v = Vec::new();
    let mut x = pad;
    v.push((B_EXPAND, sq(x, 0)));
    x += b + gap;
    let bx = x;
    v.push((BOX_FIND, RECT { left: x, top: by, right: x + box_w, bottom: by + b }));
    x += box_w + gap * 2;
    for id in [B_CASE, B_WORD, B_REGEX, B_PREV, B_NEXT] {
        v.push((id, sq(x, 0)));
        x += b + gap;
    }
    // the status has all the room up to the close button: what is wrong with a pattern takes a few words
    let room = (width - pad - b - gap).max(x + gap + scale(110));
    v.push((STATUS, RECT { left: x + gap, top: by, right: room, bottom: by + b }));
    v.push((B_CLOSE, sq(width - pad - b, 0)));
    if ff.replace {
        let y0 = rh;
        v.push((BOX_REPL, RECT { left: bx, top: y0 + by, right: bx + box_w, bottom: y0 + by + b }));
        let mut x = bx + box_w + gap * 2;
        let w1 = scale(84);
        let w2 = scale(100);
        v.push((B_REPL, RECT { left: x, top: y0 + by, right: x + w1, bottom: y0 + by + b }));
        x += w1 + gap;
        v.push((B_REPLALL, RECT { left: x, top: y0 + by, right: x + w2, bottom: y0 + by + b }));
    }
    v
}

pub fn place(x: i32, y: i32, wdt: i32, h: i32) {
    let ff = f();
    if ff.hwnd.is_null() {
        return;
    }
    unsafe {
        if !ff.visible {
            ShowWindow(ff.hwnd, SW_HIDE);
            return;
        }
        MoveWindow(ff.hwnd, x, y, wdt, h, 1);
        ShowWindow(ff.hwnd, SW_SHOWNA);
        let ih = app().ui_h;
        for (id, e) in [(BOX_FIND, ff.find_edit), (BOX_REPL, ff.repl_edit)] {
            match items(wdt).into_iter().find(|i| i.0 == id) {
                Some((_, r)) => {
                    let top = (r.top + r.bottom - ih) / 2;
                    MoveWindow(e, r.left + scale(10), top, r.right - r.left - scale(20), ih, 1);
                    ShowWindow(e, SW_SHOWNA);
                }
                None => {
                    ShowWindow(e, SW_HIDE);
                }
            }
        }
        InvalidateRect(ff.hwnd, null(), 0);
    }
}

pub fn show(replace: bool) {
    let a = app();
    let ff = f();
    if ff.hwnd.is_null() {
        create(a.hwnd);
        on_fonts();
        on_theme();
    }
    let was = ff.visible;
    ff.visible = true;
    if replace || !was {
        ff.replace = replace;
    }
    // seed with a short single-line selection
    let (s, e) = get_sel();
    if e > s && e - s < 256 {
        let sel = {
            let t = Text::get(a.edit);
            t.s()[s.min(t.len)..e.min(t.len)].to_vec()
        };
        if !sel.contains(&CR) && !sel.contains(&LF) {
            ff.syncing = true;
            unsafe { SetWindowTextW(ff.find_edit, zt(&sel).as_ptr()) };
            ff.syncing = false;
        }
    }
    layout();
    unsafe {
        SetFocus(ff.find_edit);
    }
    sm(ff.find_edit, EM_SETSEL, 0, -1);
}

pub fn hide() {
    let ff = f();
    ff.visible = false;
    ff.status.clear();
    layout();
    unsafe { SetFocus(app().edit) };
}

fn text_of(e: HWND) -> Vec<u16> {
    if e.is_null() {
        return Vec::new();
    }
    unsafe {
        let n = GetWindowTextLengthW(e) as usize;
        let mut b = vec![0u16; n + 1];
        GetWindowTextW(e, b.as_mut_ptr(), (n + 1) as i32);
        b.truncate(n);
        b
    }
}

/// What the Find box holds.
pub fn needle() -> Vec<u16> {
    text_of(f().find_edit)
}

fn set_status(s: &str, bad: bool) {
    let ff = f();
    ff.status = s.into();
    ff.status_bad = bad;
    if !ff.hwnd.is_null() {
        unsafe { InvalidateRect(ff.hwnd, null(), 0) };
    }
}

#[inline]
pub fn fold(c: u16) -> u16 {
    if c < 128 { (c as u8).to_ascii_lowercase() as u16 } else { unsafe { CharLowerW(c as usize as PWSTR) as usize as u16 } }
}

fn match_at(t: &[u16], i: usize, n: &[u16], case: bool, whole: bool) -> bool {
    if i + n.len() > t.len() {
        return false;
    }
    let hit = if case { &t[i..i + n.len()] == n } else { t[i..i + n.len()].iter().zip(n).all(|(&a, &b)| a == b || fold(a) == fold(b)) };
    hit && (!whole || ((i == 0 || !is_word(t[i - 1])) && (i + n.len() == t.len() || !is_word(t[i + n.len()]))))
}

pub fn search(t: &[u16], n: &[u16], from: usize, down: bool, case: bool, whole: bool) -> Option<usize> {
    if n.is_empty() || n.len() > t.len() {
        return None;
    }
    let last = t.len() - n.len();
    let first = n[0];
    let f0 = if case { first } else { fold(first) };
    let quick = |i: usize| {
        let c = t[i];
        (c == first || (!case && fold(c) == f0)) && match_at(t, i, n, case, whole)
    };
    let from = from.min(last + 1);
    if down {
        (from..=last).find(|&i| quick(i)).or_else(|| (0..from).find(|&i| quick(i)))
    } else {
        (0..from).rev().find(|&i| quick(i)).or_else(|| (from..=last).rev().find(|&i| quick(i)))
    }
}

/// What is being looked for: the text of the Find box, read the way the buttons say.
pub struct Hunt {
    n: Vec<u16>,
    case: bool,
    word: bool,
    re: Option<regex::Regex>,
    vm: regex::Vm,
    /// The bounds of the groups of the match last found (regular expressions only).
    caps: Vec<usize>,
}

impl Hunt {
    pub fn section_width(&self) -> Option<usize> {
        let (min, max) = self.re.as_ref().map_or((self.n.len(), self.n.len()), |r| r.width);
        (min > 0 && max <= 32768).then_some(max)
    }

    /// Fails with what is wrong when `re` is set and `n` is no regular expression.
    pub fn new(n: &[u16], case: bool, word: bool, re: bool) -> Result<Hunt, &'static str> {
        let re = if re { Some(regex::compile(n, case, word)?) } else { None };
        Ok(Hunt { n: n.to_vec(), case, word, re, vm: regex::Vm::new(), caps: Vec::new() })
    }

    /// The first match that starts at `from` or after it, as where it starts and ends.
    pub fn next(&mut self, t: &[u16], from: usize) -> Option<(usize, usize)> {
        if let Some(re) = &self.re {
            return re.find(&mut self.vm, t, from, &mut self.caps);
        }
        let n = &self.n;
        if n.is_empty() || n.len() > t.len() {
            return None;
        }
        let f0 = if self.case { n[0] } else { fold(n[0]) };
        (from..=t.len() - n.len())
            .find(|&i| (t[i] == n[0] || (!self.case && fold(t[i]) == f0)) && match_at(t, i, n, self.case, self.word))
            .map(|i| (i, i + n.len()))
    }

    /// The last match that starts before `before`.
    pub fn prev(&mut self, t: &[u16], before: usize) -> Option<(usize, usize)> {
        if self.re.is_none() {
            let n = &self.n;
            if n.is_empty() || n.len() > t.len() {
                return None;
            }
            let top = before.min(t.len() - n.len() + 1);
            return (0..top).rev().find(|&i| match_at(t, i, n, self.case, self.word)).map(|i| (i, i + n.len()));
        }
        // a pattern is only read forwards: walk the matches from the top and keep the last one
        let (mut last, mut i) = (None, 0);
        while let Some(m) = self.next(t, i) {
            if m.0 >= before {
                break;
            }
            last = Some(m);
            i = self.after(t, m);
        }
        // (found once more, so that the groups are its own)
        last.and_then(|m| self.next(t, m.0))
    }

    /// Where to look for the match after `m`.
    pub fn after(&self, t: &[u16], m: (usize, usize)) -> usize {
        if self.re.is_some() { regex::after(t, m) } else { m.1.max(m.0 + 1) }
    }

    /// How many matches there are (shown as "N matches").
    pub fn count(&mut self, t: &[u16]) -> usize {
        let (mut c, mut i) = (0, 0);
        while let Some(m) = self.next(t, i) {
            c += 1;
            i = self.after(t, m);
        }
        c
    }

    /// What the match last found is replaced with: `repl` as it stands, or, for a pattern, with its
    /// `$1` and `\n` worked out.
    pub fn replacement(&self, repl: &[u16], t: &[u16], out: &mut Vec<u16>) {
        if self.re.is_some() { regex::expand(repl, t, &self.caps, out) } else { out.extend_from_slice(repl) }
    }
}

/// The search the bar is set to. None, and the reason in the bar, if its pattern is a bad one.
fn hunt(n: &[u16]) -> Option<Hunt> {
    let ff = f();
    match Hunt::new(n, ff.case, ff.word, ff.regex) {
        Ok(h) => Some(h),
        Err(why) => {
            set_status(why, true);
            None
        }
    }
}

/// Find the next match. `incremental` = re-search from the selection start
/// (typing in the box extends the current match).
pub fn find_next(down: bool, incremental: bool) -> bool {
    let a = app();
    let ff = f();
    let n = text_of(ff.find_edit);
    if n.is_empty() {
        if !incremental {
            show(false);
        }
        set_status("", false);
        return false;
    }
    let Some(mut hunt) = hunt(&n) else {
        if !ff.visible {
            show(false);
        }
        return false;
    };
    let (s, e) = get_sel();
    let section = cur_doc().page.is_some();
    let across = section && !is_modified() && hunt.section_width().is_some();
    if across && !incremental {
        match paged::search(&mut hunt, if down { e } else { s }, down) {
            Ok(true) => {
                set_status("Found in file", false);
                return true;
            }
            Ok(false) => {
                set_status("No results in file", true);
                return false;
            }
            Err(err) => {
                set_status(&err.to_string(), true);
                return false;
            }
        }
    }
    let (hit, total) = {
        let t = Text::get(a.edit);
        let t = t.s();
        let h = if down {
            let mut h = hunt.next(t, if incremental { s } else { e }).or_else(|| hunt.next(t, 0));
            // a pattern can match nothing at all, right where the caret is: then on to the one after
            if !incremental && s == e && h == Some((s, e)) {
                h = hunt.next(t, hunt.after(t, (s, e))).or_else(|| hunt.next(t, 0));
            }
            h
        } else {
            hunt.prev(t, s).or_else(|| hunt.prev(t, t.len() + 1))
        };
        let c = if t.len() < 4_000_000 { hunt.count(t) } else { usize::from(h.is_some()) };
        (h, c)
    };
    match hit {
        Some((p, q)) => {
            set_sel(p, q);
            set_status(
                &format!("{} match{}{}", total, if total == 1 { "" } else { "es" }, if section { " in section" } else { "" }),
                false,
            );
            true
        }
        None => {
            if !ff.visible {
                show(false);
            }
            set_status(
                if across && incremental {
                    "Section only - F3 to continue"
                } else if section {
                    "No results in section"
                } else {
                    "No results"
                },
                true,
            );
            false
        }
    }
}

fn replace_one() {
    let a = app();
    let ff = f();
    let n = text_of(ff.find_edit);
    if n.is_empty() {
        return;
    }
    if locked(true) {
        return;
    }
    let Some(mut hunt) = hunt(&n) else { return };
    let (s, e) = get_sel();
    // only what is selected, and only if it is a match
    let with = {
        let t = Text::get(a.edit);
        (hunt.next(t.s(), s) == Some((s, e))).then(|| {
            let mut out = Vec::new();
            hunt.replacement(&text_of(ff.repl_edit), t.s(), &mut out);
            out
        })
    };
    if let Some(with) = with {
        replace_sel(&with);
    }
    find_next(true, false);
}

fn replace_all() {
    let a = app();
    let ff = f();
    let n = text_of(ff.find_edit);
    if n.is_empty() {
        return;
    }
    if locked(true) {
        return;
    }
    let Some(mut hunt) = hunt(&n) else { return };
    let r = text_of(ff.repl_edit);
    if cur_doc().page.is_some() {
        if !is_modified() && hunt.section_width().is_some() && r.len() <= 32768 {
            match msgbox(
                a.hwnd,
                "Replace throughout the entire file and save now?\n\nYes saves the full file immediately without undo.\nNo edits only this section, with undo.\nCancel leaves everything unchanged.",
                MB_YESNOCANCEL | MB_DEFBUTTON3 | MB_ICONWARNING,
            ) {
                IDYES => {
                    match paged::replace_all(&mut hunt, &r) {
                        Ok(n) => set_status(&format!("Replaced {n} in file"), false),
                        Err(e) => set_status(&e.to_string(), true),
                    }
                    return;
                }
                IDNO => {}
                _ => return,
            }
        } else if msgbox(
            a.hwnd,
            "This search is limited to the current section. Whole-file replacement requires saved text and a bounded, nonempty pattern.\n\nReplace in this section only?",
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) != IDYES
        {
            return;
        }
    }
    let (out, cnt) = {
        let t = Text::get(a.edit);
        let t = t.s();
        let mut out: Vec<u16> = Vec::new();
        let (mut cnt, mut i, mut seg) = (0, 0, 0);
        while let Some(m) = hunt.next(t, i) {
            if cnt == 0 {
                out.reserve(t.len() + 1);
            }
            out.extend_from_slice(&t[seg..m.0]);
            hunt.replacement(&r, t, &mut out);
            if out.len() > 16 << 20 || (cur_doc().page.is_some() && out.len() > 1 << 20) {
                set_status("Replacement too large", true);
                return;
            }
            seg = m.1;
            i = hunt.after(t, m);
            cnt += 1;
        }
        if cnt > 0 {
            out.extend_from_slice(&t[seg..]);
        }
        (out, cnt)
    };
    if cnt == 0 {
        set_status("No results", true);
        return;
    }
    sm(a.edit, EM_SETSEL, 0, -1);
    replace_sel(&out);
    drop(out);
    set_sel(0, 0);
    set_status(&format!("Replaced {}{}", cnt, if cur_doc().page.is_some() { " in section" } else { "" }), false);
}

fn click(id: i32) {
    let ff = f();
    match id {
        B_EXPAND => {
            ff.replace = !ff.replace;
            layout();
            unsafe { SetFocus(if ff.replace { ff.repl_edit } else { ff.find_edit }) };
        }
        B_CASE => {
            ff.case = !ff.case;
            find_next(true, true);
        }
        B_WORD => {
            ff.word = !ff.word;
            find_next(true, true);
        }
        B_REGEX => {
            ff.regex = !ff.regex;
            find_next(true, true);
        }
        B_PREV => {
            find_next(false, false);
        }
        B_NEXT => {
            find_next(true, false);
        }
        B_CLOSE => hide(),
        B_REPL => replace_one(),
        B_REPLALL => replace_all(),
        BOX_FIND => unsafe {
            SetFocus(ff.find_edit);
        },
        BOX_REPL => unsafe {
            SetFocus(ff.repl_edit);
        },
        _ => {}
    }
    unsafe { InvalidateRect(ff.hwnd, null(), 0) };
}

fn paint(h: HWND) {
    let a = app();
    let ff = f();
    unsafe {
        let mut ps: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(h, &mut ps);
        let mut cr: RECT = zeroed();
        GetClientRect(h, &mut cr);
        buffered(dc, &cr, |dc| {
            let p = pal();
            fill(dc, &cr, p.editor);
            fill(dc, &RECT { top: cr.bottom - 1, ..cr }, p.border);
            let focus = GetFocus();
            for (id, r) in items(cr.right) {
                let hot = ff.hover == id;
                let pressed = ff.press == id && hot;
                let btn_bg = |dc: HDC, on: bool| {
                    if pressed || hot || on {
                        round(dc, &r, if pressed { p.border } else { p.hover }, if pressed { p.border } else { p.hover }, scale(8));
                    }
                };
                match id {
                    BOX_FIND | BOX_REPL => {
                        let e = if id == BOX_FIND { ff.find_edit } else { ff.repl_edit };
                        round(dc, &r, p.box_bg, p.border, scale(8));
                        if focus == e {
                            fill(
                                dc,
                                &RECT { left: r.left + scale(6), right: r.right - scale(6), top: r.bottom - scale(2), bottom: r.bottom },
                                p.accent,
                            );
                        }
                    }
                    B_EXPAND => {
                        btn_bg(dc, false);
                        glyph(dc, if ff.replace { crate::G_DOWN } else { crate::G_RIGHT }, &r, p.text, true);
                    }
                    B_CASE => {
                        btn_bg(dc, ff.case);
                        text_out(dc, "Aa", &r, if ff.case { p.accent } else { p.text }, a.ui_font, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    }
                    B_WORD => {
                        btn_bg(dc, ff.word);
                        let c = if ff.word { p.accent } else { p.text };
                        text_out(
                            dc,
                            "ab",
                            &RECT { bottom: r.bottom - scale(3), ..r },
                            c,
                            a.ui_font,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                        let mid = (r.left + r.right) / 2;
                        let y = r.bottom - scale(8);
                        fill(dc, &RECT { left: mid - scale(8), right: mid + scale(8), top: y, bottom: y + 1 }, c);
                        fill(dc, &RECT { left: mid - scale(8), right: mid - scale(7), top: y - scale(3), bottom: y + 1 }, c);
                        fill(dc, &RECT { left: mid + scale(7), right: mid + scale(8), top: y - scale(3), bottom: y + 1 }, c);
                    }
                    B_REGEX => {
                        btn_bg(dc, ff.regex);
                        text_out(dc, ".*", &r, if ff.regex { p.accent } else { p.text }, a.ui_font, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    }
                    B_PREV | B_NEXT | B_CLOSE => {
                        btn_bg(dc, false);
                        let g = match id {
                            B_PREV => crate::G_UP,
                            B_NEXT => crate::G_DOWN,
                            _ => G_CLOSE,
                        };
                        glyph(dc, g, &r, p.text, true);
                    }
                    B_REPL | B_REPLALL => {
                        round(
                            dc,
                            &r,
                            if pressed {
                                p.border
                            } else if hot {
                                p.hover
                            } else {
                                p.box_bg
                            },
                            p.border,
                            scale(8),
                        );
                        let label = if id == B_REPL { "Replace" } else { "Replace all" };
                        text_out(dc, label, &r, p.text, a.ui_font, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    }
                    STATUS => {
                        text_out(
                            dc,
                            &ff.status,
                            &r,
                            if ff.status_bad { p.bad } else { p.dim },
                            a.ui_font,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        );
                    }
                    _ => {}
                }
            }
        });
        EndPaint(h, &ps);
    }
}

fn hit(x: i32, y: i32) -> i32 {
    let mut cr: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(f().hwnd, &mut cr) };
    items(cr.right).into_iter().find(|(id, r)| *id != STATUS && pt_in(r, x, y)).map_or(0, |i| i.0)
}

unsafe extern "system" fn bar_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ff = f();
    let x = (lp & 0xFFFF) as i16 as i32;
    let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
    unsafe {
        match m {
            WM_PAINT => {
                paint(h);
                0
            }
            WM_ERASEBKGND => 1,
            WM_MOUSEMOVE => {
                let id = hit(x, y);
                if id != ff.hover {
                    ff.hover = id;
                    InvalidateRect(h, null(), 0);
                }
                if !ff.tracking {
                    ff.tracking = true;
                    track_leave(h);
                }
                0
            }
            WM_MOUSELEAVE => {
                ff.tracking = false;
                ff.hover = 0;
                InvalidateRect(h, null(), 0);
                0
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                ff.press = hit(x, y);
                SetCapture(h);
                InvalidateRect(h, null(), 0);
                0
            }
            WM_LBUTTONUP => {
                ReleaseCapture();
                let id = hit(x, y);
                let p = core::mem::replace(&mut ff.press, 0);
                if id != 0 && id == p {
                    click(id);
                }
                InvalidateRect(h, null(), 0);
                0
            }
            WM_CTLCOLOREDIT => {
                let p = pal();
                let dc = wp as HDC;
                SetTextColor(dc, p.text);
                SetBkColor(dc, p.box_bg);
                app().br_box as LRESULT
            }
            WM_COMMAND => {
                let code = ((wp >> 16) & 0xFFFF) as u32;
                let src = lp as HWND;
                if code == EN_CHANGE && src == ff.find_edit && !ff.syncing {
                    find_next(true, true);
                }
                if code == EN_SETFOCUS || code == EN_KILLFOCUS {
                    InvalidateRect(h, null(), 0);
                }
                0
            }
            _ => DefWindowProcW(h, m, wp, lp),
        }
    }
}

unsafe extern "system" fn field_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ff = f();
    let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
    match m {
        WM_KEYDOWN if wp as u16 == VK_RETURN => {
            if h == ff.repl_edit {
                if unsafe { GetKeyState(VK_CONTROL as i32) } < 0 { replace_all() } else { replace_one() }
            } else {
                find_next(!shift, false);
            }
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_TAB => {
            let to = if ff.replace { if h == ff.find_edit { ff.repl_edit } else { ff.find_edit } } else { app().edit };
            unsafe { SetFocus(to) };
            return 0;
        }
        WM_CHAR if wp == 0x0D || wp == 0x09 || wp == 0x1B => return 0,
        WM_CHAR if wp == 0x7F => {
            // Ctrl+Backspace deletes a word here too
            let mut s = 0u32;
            sm(h, EM_GETSEL, &mut s as *mut u32 as usize, 0);
            let t = text_of(h);
            let edge = word_edge(&t, s as usize, true);
            sm(h, EM_SETSEL, edge, s as isize);
            sm(h, EM_REPLACESEL, 1, w("").as_ptr() as isize);
            return 0;
        }
        _ => {}
    }
    unsafe { CallWindowProcW(ff.edit_proc, h, m, wp, lp) }
}
