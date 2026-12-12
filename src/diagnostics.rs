//! Local diagnostics. Never start a compiler, load a project, or keep a token index.
use super::*;
use code::{K, Tok};
use format::Error;
use syntax::Lang;
mod grammar;
pub(crate) use grammar::java_stem;
pub const TIMER: usize = 0x4a47;

pub fn supported(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::Code(_)
            | Lang::Python
            | Lang::PowerShell
            | Lang::Batch
            | Lang::Toml
            | Lang::Ini
            | Lang::Yaml
            | Lang::Js
            | Lang::Json
            | Lang::Jsonl
            | Lang::Html
            | Lang::Css
            | Lang::Sql
    )
}

// A target is a source language level, never a command or executable path.
fn parse(text: &str) -> Option<u32> {
    if text.is_empty() {
        return Some(0);
    }
    let (major, minor) = text.split_once('.').unwrap_or((text, "0"));
    if !major.bytes().chain(minor.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (a, b) = (major.parse::<u16>().ok()?, minor.parse::<u16>().ok()?);
    (a != 0 || b != 0).then_some((a as u32) << 16 | b as u32)
}

fn display(v: u32) -> String {
    if v == 0 {
        String::new()
    } else if v & 65535 == 0 {
        (v >> 16).to_string()
    } else {
        format!("{}.{}", v >> 16, v & 65535)
    }
}

fn key(path: &[u16], lang: Lang) -> String {
    let hash = path.iter().fold(0xcbf29ce484222325u64, |h, &c| (h ^ findbar::fold(c) as u64).wrapping_mul(0x100000001b3));
    format!("Target-{}-{hash:016x}", lang.name())
}

fn version(lang: Lang) -> u32 {
    let d = cur_doc();
    if let Some((l, v)) = d.target
        && l == lang
    {
        return v;
    }
    let v = if d.path.is_empty() { 0 } else { reg_dword(&key(&d.path, lang)).unwrap_or(0) };
    d.target = Some((lang, v));
    v
}

pub fn saved_as(d: &Doc) {
    if let Some((l, v)) = d.target
        && !d.path.is_empty()
    {
        reg_set(&key(&d.path, l), REG_DWORD, &v as *const u32 as *const c_void, 4);
    }
}

pub fn label(lang: Lang) -> String {
    let v = version(lang);
    if v == 0 { lang.name().into() } else { format!("{} {}", lang.name(), display(v)) }
}

pub fn choose() {
    use dlg::*;
    let lang = syntax::lang_of(app().cur);
    if lang == Lang::Plain {
        return;
    }
    let title = format!("{} version for this file", lang.name());
    let help = match lang.name() {
        "Java" => "Java release (e.g. 8, 11, 17, 21 or 25)",
        "JavaScript" => "ECMAScript year (e.g. 2015 or 2020)",
        "Rust" => "Rust edition (e.g. 2018 or 2021)",
        _ => "Language version (e.g. 3 or 3.12)",
    };
    let hint = if matches!(lang.name(), "Java" | "JavaScript" | "Python" | "Rust" | "Go" | "C#") {
        "Checks selected language features. Leave blank to clear the target."
    } else {
        "Shown in the status bar only. Leave blank to clear the target."
    };
    let result = Tmpl::new(&title, 226, 92)
        .item(C_STATIC, 0xffff, help, [9, 9, 208, 10], 0, 0)
        .item(C_EDIT, 100, "", [9, 22, 208, 15], WS_TABSTOP | ES_AUTOHSCROLL, WS_EX_CLIENTEDGE)
        .item(C_STATIC, 0xffff, hint, [9, 42, 208, 22], 0, 0)
        .item(C_BUTTON, IDOK as u16, "Apply", [111, 69, 50, 14], WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0)
        .item(C_BUTTON, IDCANCEL as u16, "Cancel", [167, 69, 50, 14], WS_TABSTOP, 0)
        .run(app().hwnd, Some(version_proc), version(lang) as isize);
    if result == 1 {
        saved_as(cur_doc());
        app().diagnostic_marks = None;
        unsafe {
            InvalidateRect(app().edit, null(), 0);
        }
        app().check = None;
        invalidate_tabs();
        invalidate_status();
    }
}

unsafe extern "system" fn version_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if let Some(r) = dlg::dlg_color(m, wp) {
        return r;
    }
    unsafe {
        match m {
            WM_INITDIALOG => {
                dlg::dark_dialog(h);
                SetDlgItemTextW(h, 100, w(&display(lp as u32)).as_ptr());
                SendDlgItemMessageW(h, 100, EM_SETSEL, 0, -1);
                1
            }
            WM_COMMAND if wp as u16 == IDOK as u16 => {
                let mut buf = [0; 32];
                let n = GetDlgItemTextW(h, 100, buf.as_mut_ptr(), 32);
                if let Some(v) = parse(String::from_utf16_lossy(&buf[..n as usize]).trim()) {
                    cur_doc().target = Some((syntax::lang_of(app().cur), v));
                    EndDialog(h, 1);
                } else {
                    msgbox(h, "Enter a version such as 17 or 3.12, or leave the field blank.", MB_OK);
                }
                1
            }
            WM_COMMAND if wp as u16 == IDCANCEL as u16 => {
                EndDialog(h, 0);
                1
            }
            _ => 0,
        }
    }
}

// Restrict hover results to this visual row. F7 takes the first issue anywhere.
struct Scan<'a> {
    inline: Option<&'a mut Vec<Error>>,
    row: Option<(usize, usize)>,
    error: Option<Error>,
    pairs: [(u16, usize); 256],
    depth: usize,
    overflow: usize,
}
impl Scan<'_> {
    fn issue(&mut self, pos: usize, msg: &'static str) {
        if let Some(items) = self.inline.as_mut()
            && items.len() < 64
        {
            items.push(Error { pos, msg });
        }
        if self.error.is_none() && self.row.is_none_or(|(a, b)| (a..=b).contains(&pos)) {
            self.error = Some(Error { pos, msg });
        }
    }
    fn bracket(&mut self, c: u16, pos: usize) {
        match c {
            40 | 91 | 123 => {
                if self.depth == self.pairs.len() {
                    self.overflow += 1;
                    return;
                }
                self.pairs[self.depth] = (if c == 40 { 41 } else { c + 2 }, pos);
                self.depth += 1;
            }
            41 | 93 | 125 => {
                if self.overflow > 0 {
                    self.overflow -= 1;
                    return;
                }
                if self.depth == 0 {
                    self.issue(pos, "Unexpected closing delimiter");
                    return;
                }
                self.depth -= 1;
                if self.pairs[self.depth].0 != c {
                    self.issue(pos, "Closing delimiter does not match the opening delimiter");
                }
            }
            _ => {}
        }
    }
    fn finish(mut self) -> Result<(), Error> {
        for i in (0..self.depth).rev() {
            let (c, pos) = self.pairs[i];
            self.issue(
                pos,
                match c {
                    41 => "Missing closing parenthesis ')'",
                    93 => "Missing closing bracket ']'",
                    _ => "Missing closing brace '}'",
                },
            );
        }
        self.error.map_or(Ok(()), Err)
    }
}

pub fn check(lang: Lang, s: &[u16], row: Option<(usize, usize)>) -> Result<(), Error> {
    if lang.name() == "Java" && s.len() <= INLINE_LIMIT {
        let items = current_marks(lang, s, true);
        if let Some((i, m)) = items.marks.iter().enumerate().find(|(_, m)| row.is_none_or(|(a, b)| (a..=b).contains(&(m.at as usize)))) {
            return Err(Error { pos: m.at as usize, msg: items.messages[i] });
        }
        return Ok(());
    }
    let name = file_name(&cur_doc().path);
    inspect(lang, s, row, version(lang), name.strip_suffix(".java"))
}

fn inspect(lang: Lang, s: &[u16], row: Option<(usize, usize)>, v: u32, stem: Option<&str>) -> Result<(), Error> {
    diagnose(lang, s, row, v, stem, None)
}

fn diagnose(
    lang: Lang,
    s: &[u16],
    row: Option<(usize, usize)>,
    v: u32,
    stem: Option<&str>,
    inline: Option<&mut Vec<Error>>,
) -> Result<(), Error> {
    let mut scan = Scan { inline, row, error: None, pairs: [(0, 0); 256], depth: 0, overflow: 0 };
    let name = lang.name();
    let older = |major: u32, minor: u32| v != 0 && v < (major << 16 | minor);
    let profile = match lang {
        Lang::Code(i) => Some(&code::PROFILES[i as usize]),
        Lang::PowerShell => Some(&code::POWERSHELL),
        _ => None,
    };
    if let Some(profile) = profile {
        let empty = Tok { k: K::P, a: 0, b: 0, nl: 0, sp: false };
        let mut prev = [empty; 4];
        let mut braces = 0usize;
        let mut java = JavaSyntax::default();
        // Keep return checks in the streaming pass even if the bounded
        // grammar parser declines a large or punctuation-heavy revision.
        let mut returns = [None; 256];
        let mut signature = None;
        let mut parameters = 0usize;
        let mut statement_blocks = [false; 256];
        let result = code::visit(profile, s, |t| {
            if matches!(t.k, K::LineC | K::BlockC | K::Pre) {
                return;
            }
            let [a, b, c, d] = prev;
            let pos = t.a as usize;
            if t.k == K::P && t.b == t.a + 1 && !matches!(name, "Shell" | "Makefile" | "Dockerfile") {
                scan.bracket(s[pos], pos);
                if t.is(s, "{") {
                    braces += 1;
                }
                if t.is(s, "}") {
                    braces = braces.saturating_sub(1);
                }
            }
            if name == "Java" {
                if t.is(s, "(") {
                    if parameters == 0 {
                        signature = if java_identifier(s, d)
                            && (java_identifier(s, c)
                                || c.is(s, "]")
                                || c.is(s, ">")
                                || code::has_word("void int long boolean char short float double byte", c.text(s), false))
                        {
                            Some(!c.is(s, "void"))
                        } else {
                            None
                        };
                    }
                    parameters += 1;
                } else if t.is(s, ")") {
                    parameters = parameters.saturating_sub(1);
                } else if t.is(s, "{") && (1..=returns.len()).contains(&braces) {
                    let parent = braces.checked_sub(2).and_then(|i| returns[i]);
                    returns[braces - 1] =
                        if d.is(s, "->") || (d.is(s, ">") && c.is(s, "-")) || java.header.is_some() { None } else { signature.or(parent) };
                    signature = None;
                } else if t.is(s, "}") {
                    signature = None;
                    parameters = 0;
                } else if d.is(s, "return") && (1..=returns.len()).contains(&braces) {
                    match returns[braces - 1] {
                        Some(true) if t.is(s, ";") => scan.issue(d.a as usize, "This method must return a value"),
                        Some(false) if !t.is(s, ";") => scan.issue(d.a as usize, "A void method cannot return a value"),
                        _ => {}
                    }
                }
                if t.is(s, ";") && parameters == 0 {
                    signature = None;
                }
                // A complete, single-literal initializer needs no tree or symbol table.
                // Do not diagnose the first operand of a longer expression.
                if (t.is(s, ";") || t.is(s, ","))
                    && c.is(s, "=")
                    && java_identifier(s, b)
                    && code::has_word("int long short byte char float double boolean", a.text(s), false)
                {
                    let boolean = a.is(s, "boolean");
                    let at = d.a as usize;
                    if d.is(s, "null") {
                        scan.issue(at, "A primitive cannot hold null");
                    } else if !boolean && (d.is(s, "true") || d.is(s, "false")) {
                        scan.issue(at, "A boolean cannot be used as a number");
                    } else if boolean && d.k == K::Num {
                        scan.issue(at, "Expected a boolean value");
                    } else if d.k == K::Str && s.get(at) == Some(&34) {
                        scan.issue(at, "A String cannot be used as a primitive value");
                    }
                }
                // Only require statement terminators inside executable blocks.
                // Enum constants and array initializers can legally end in ')'.
                if t.is(s, "{") && braces > 0 && braces <= statement_blocks.len() {
                    statement_blocks[braces - 1] = d.is(s, ")")
                        || d.is(s, "else")
                        || d.is(s, "try")
                        || d.is(s, "finally")
                        || d.is(s, "->")
                        || java.clause.is_some_and(|k| k.is(s, "throws"));
                }
                if t.is(s, "}")
                    && statement_blocks.get(braces) == Some(&true)
                    && (d.is(s, ")")
                        || d.is(s, "return")
                        || d.is(s, "break")
                        || d.is(s, "continue")
                        || (c.is(s, "return") && !d.is(s, ";")))
                {
                    scan.issue(d.a as usize, "Expected ';' after the statement");
                }
                java.token(s, d, t, &mut scan);
                if (t.is(s, "=") || t.is(s, ";") || t.is(s, "("))
                    && d.k == K::Word
                    && code::has_word("void int long boolean char short float double byte", d.text(s), false)
                {
                    scan.issue(d.a as usize, "Expected a name after the declared type");
                }
                if t.is(s, "}")
                    && d.k == K::Word
                    && code::has_word("int long boolean char short float double byte String", c.text(s), false)
                {
                    scan.issue(d.a as usize, "Expected ';' after the declaration");
                }
                if (d.is(s, "class") || d.is(s, "interface") || d.is(s, "enum") || (d.is(s, "record") && t.k == K::Word))
                    && !c.is(s, ".")
                    && braces == 0
                    && java_identifier(s, t)
                    && [a, b, c].iter().rev().take_while(|x| !x.is(s, ";") && !x.is(s, "}")).any(|x| x.is(s, "public"))
                    && stem.is_some_and(|file| !t.text(s).iter().copied().eq(file.encode_utf16()))
                {
                    scan.issue(pos, "A public top-level type must match the Java file name");
                }
                if d.is(s, "=") && (t.is(s, ";") || t.is(s, "}") || t.is(s, ")") || t.is(s, ",")) {
                    scan.issue(d.a as usize, "Expected an expression after '='");
                }
                if t.is(s, "}") && c.is(s, "=") && matches!(d.k, K::Str | K::Num | K::Word) {
                    scan.issue(d.a as usize, "Expected ';' after the assignment");
                }
                if older(8, 0) && t.is(s, "->") {
                    scan.issue(pos, "Lambda expressions require Java 8 or later");
                }
                if t.is(s, ";") && c.is(s, "=") && b.k == K::Word {
                    if d.k == K::Str
                        && d.text(s).first() == Some(&34)
                        && ["int", "long", "short", "byte", "float", "double", "boolean", "char"].iter().any(|w| a.is(s, w))
                    {
                        scan.issue(d.a as usize, "A String cannot be assigned to this primitive type");
                    }
                    if a.is(s, "boolean") && d.k == K::Num {
                        scan.issue(d.a as usize, "A number cannot be assigned to boolean");
                    }
                    if a.is(s, "String") && d.k == K::Num {
                        scan.issue(d.a as usize, "A number cannot be assigned directly to String");
                    }
                }
                if older(10, 0) && c.is(s, "var") && d.k == K::Word && t.is(s, "=") {
                    scan.issue(c.a as usize, "Local variable type inference requires Java 10 or later");
                }
                if older(16, 0) && c.is(s, "record") && d.k == K::Word && t.is(s, "(") {
                    scan.issue(c.a as usize, "Record declarations require Java 16 or later without preview features");
                }
                if older(17, 0) && d.is(s, "sealed") && (t.is(s, "class") || t.is(s, "interface")) {
                    scan.issue(d.a as usize, "Sealed types require Java 17 or later without preview features");
                }
                if older(15, 0) && t.k == K::Str && code::starts(s, pos, "\"\"\"") {
                    scan.issue(pos, "Text blocks require Java 15 or later without preview features");
                }
            }
            if name == "C#" && older(9, 0) && d.is(s, "record") && t.k == K::Word {
                scan.issue(d.a as usize, "Records require C# 9 or later");
            }
            if name == "Go" && older(1, 18) && c.is(s, "func") && d.k == K::Word && t.is(s, "[") {
                scan.issue(pos, "Generic functions require Go 1.18 or later");
            }
            if name == "Rust" && older(2018, 0) && d.is(s, "async") && t.is(s, "fn") {
                scan.issue(d.a as usize, "Async functions require Rust edition 2018 or later");
            }
            prev = [b, c, d, t];
        });
        if let Err((pos, msg)) = result {
            scan.issue(pos, msg);
            return scan.error.map_or(Ok(()), Err);
        }
        if name == "Java" {
            java.end(s, prev[3], &mut scan);
        }
    } else if matches!(lang, Lang::Ini | Lang::Yaml | Lang::Batch) {
        let mut start = 0;
        for line in s.split(|&c| c == 10) {
            let i = line.iter().position(|&c| !matches!(c, 9 | 13 | 32)).unwrap_or(line.len());
            let text = &line[i..];
            match lang {
                Lang::Ini if text.first() == Some(&91) && !text.contains(&93) => scan.issue(start + i, "Expected ']' after section name"),
                Lang::Yaml if !text.is_empty() && text[0] != 35 && line[..i].contains(&9) => {
                    scan.issue(start, "Use spaces for YAML indentation")
                }
                Lang::Batch if syntax::at_ci(text, 0, "goto") && text[4..].iter().all(|&c| matches!(c, 9 | 13 | 32)) => {
                    scan.issue(start + i, "Expected a label after GOTO")
                }
                _ => {}
            }
            start += line.len() + 1;
        }
    } else if lang != Lang::Js || older(2020, 0) {
        let mut start = 0;
        let mut segment = |start: usize, end: usize| {
            for pos in start..end {
                if lang != Lang::Js {
                    scan.bracket(s[pos], pos);
                }
                if lang == Lang::Js && older(2020, 0) && code::starts(s, pos, "?.") {
                    scan.issue(pos, "Optional chaining requires ECMAScript 2020 or later");
                }
                if lang == Lang::Python && older(3, 8) && code::starts(s, pos, ":=") {
                    scan.issue(pos, "Assignment expressions require Python 3.8 or later");
                }
                if lang == Lang::Python
                    && older(3, 10)
                    && code::starts(s, pos, "match ")
                    && s[..pos].iter().rev().find(|&&c| !matches!(c, 9 | 32)).is_none_or(|&c| c == 10)
                {
                    let rest = &s[pos + 6..syntax::eol_from(s, pos, s.len())];
                    if rest.iter().rev().find(|&&c| !matches!(c, 9 | 32)) == Some(&58) {
                        scan.issue(pos, "Structural pattern matching requires Python 3.10 or later");
                    }
                }
            }
        };
        // Stream the gaps between strings and comments, including plain identifiers.
        syntax::lex(lang, s, 0, s.len(), &mut 0, &mut |a, b, k| {
            if matches!(k, syntax::T::Str | syntax::T::Comment) {
                segment(start, a);
                start = start.max(b);
            }
        });
        segment(start, s.len());
    }
    scan.finish()
}

pub const HOVER_TIMER: usize = 0x4a48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    editor: HWND,
    sid: u64,
    rev: u32,
    at: u32,
}

pub struct Tip {
    target: Target,
    window: HWND,
    heading: String,
    detail: &'static str,
}

pub fn close() {
    if app().pending_tip.take().is_some() {
        unsafe {
            KillTimer(app().hwnd, HOVER_TIMER);
        }
    }
    if let Some(t) = app().tip.take() {
        unsafe {
            DestroyWindow(t.window);
        }
    }
}

pub fn event(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) {
    if !app().inline_checks {
        return;
    }
    if m == WM_SETFOCUS && app().diagnostic_marks.as_ref().is_some_and(|m| !m.checked) {
        unsafe {
            SetTimer(app().hwnd, TIMER, 300, None);
        }
    }
    if matches!(
        m,
        WM_LBUTTONDBLCLK
            | WM_MOUSELEAVE
            | WM_KILLFOCUS
            | WM_KEYDOWN
            | WM_CHAR
            | WM_VSCROLL
            | WM_HSCROLL
            | WM_MOUSEWHEEL
            | WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_PASTE
            | WM_CUT
            | WM_SETTEXT
            | WM_DESTROY
            | EM_REPLACESEL
            | EM_SETHANDLE
    ) {
        close();
    }
    if m == WM_MOUSEMOVE {
        if wp & (MK_LBUTTON | 2) != 0 || complete::is_open() {
            close();
        } else {
            arm(target_at(h, lp));
        }
    }
}

fn mark_index(items: &InlineMarks, at: usize) -> Option<usize> {
    let i = items.marks.partition_point(|m| m.at as usize <= at).checked_sub(1)?;
    let m = items.marks[i];
    (at < m.at as usize + m.len as usize).then_some(i)
}

fn target_at(h: HWND, lp: LPARAM) -> Option<Target> {
    let a = app();
    let items = a.diagnostic_marks.as_ref()?;
    let d = a.docs.get(a.cur)?;
    if items.marks.is_empty() || items.sid != d.sid || items.rev != d.rev {
        return None;
    }
    let hit = char_under(lp)?;
    let i = mark_index(items, hit.0)?;
    selection::on_text(h, lp, a.line_h.max(1), Text::get(h).s(), hit).then_some(Target {
        editor: h,
        sid: items.sid,
        rev: items.rev,
        at: items.marks[i].at,
    })
}

fn arm(target: Option<Target>) {
    if target == app().pending_tip.or_else(|| app().tip.as_ref().map(|t| t.target)) {
        return;
    }
    close();
    if let Some(target) = target {
        track_leave(target.editor);
        if unsafe { SetTimer(app().hwnd, HOVER_TIMER, 320, None) } != 0 {
            app().pending_tip = Some(target);
        }
    }
}

fn cursor_target(h: HWND) -> Option<Target> {
    unsafe {
        let mut pt = zeroed();
        if !app().inline_checks
            || complete::is_open()
            || GetForegroundWindow() != app().hwnd
            || !GetCapture().is_null()
            || GetCursorPos(&mut pt) == 0
            || WindowFromPoint(pt) != h
            || ScreenToClient(h, &mut pt) == 0
        {
            return None;
        }
        target_at(h, ((pt.y as isize) << 16) | pt.x as u16 as isize)
    }
}

pub fn show_pending() {
    unsafe {
        KillTimer(app().hwnd, HOVER_TIMER);
    }
    let Some(target) = app().pending_tip.take() else { return };
    let h = target.editor;
    if h != app().edit && h != app().split.h {
        return;
    }
    split::as_pane(h, || {
        if cursor_target(h) != Some(target) {
            return;
        }
        let Some(items) = app().diagnostic_marks.as_ref() else { return };
        let Some(i) = mark_index(items, target.at as usize) else { return };
        let lang = items.lang;
        let t = Text::get(h);
        let s = t.s();
        let m = items.marks[i];
        let msg = items.messages[i];
        let start = m.at as usize;
        let Some(word) = s.get(start..start + m.len as usize) else { return };
        let symbol = String::from_utf16_lossy(word);
        drop(t);
        let kind = if msg == UNRESOLVED {
            "Unresolved type"
        } else if msg == grammar::IMPORT {
            "Check import"
        } else {
            "Error"
        };
        show(target, format!("{}   /   {kind}: {}", label(lang), symbol), msg);
    });
}

fn show(target: Target, heading: String, detail: &'static str) {
    close();
    let a = app();
    unsafe {
        let class = w("NpDiagnostic");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(proc),
            hInstance: a.inst,
            lpszClassName: class.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc);
        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        let mut mon: MONITORINFO = zeroed();
        mon.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mon) == 0 {
            return;
        }
        let r = mon.rcWork;
        let dc = GetDC(a.edit);
        let width = (text_width(dc, detail, a.ui_font).max(text_width(dc, &heading, a.ui_bold)) + scale(28)).min(r.right - r.left);
        ReleaseDC(a.edit, dc);
        let height = 2 * a.ui_h + scale(24);
        let x = pt.x.min(r.right - width).max(r.left);
        let mut y = pt.y + scale(22);
        if y + height > r.bottom {
            y = pt.y - height - scale(8);
        }
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            null(),
            WS_POPUP,
            x,
            y,
            width,
            height,
            a.hwnd,
            null_mut(),
            a.inst,
            null(),
        );
        if window.is_null() {
            return;
        }
        a.tip = Some(Box::new(Tip { target, window, heading, detail }));
        SetWindowPos(window, HWND_TOP, x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        UpdateWindow(window);
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_NCHITTEST => HTTRANSPARENT as LRESULT,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = zeroed();
                let dc = BeginPaint(h, &mut ps);
                if let Some(t) = app().tip.as_ref() {
                    let p = pal();
                    let mut r: RECT = zeroed();
                    GetClientRect(h, &mut r);
                    fill(dc, &r, p.border);
                    InflateRect(&mut r, -1, -1);
                    fill(dc, &r, p.box_bg);
                    let accent = if t.detail == grammar::IMPORT { p.accent } else { p.bad };
                    fill(dc, &RECT { right: scale(3), ..r }, accent);
                    InflateRect(&mut r, -scale(12), -scale(8));
                    let mid = (r.top + r.bottom) / 2;
                    let flags = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
                    text_out(dc, &t.heading, &RECT { bottom: mid, ..r }, accent, app().ui_bold, flags);
                    text_out(dc, t.detail, &RECT { top: mid, ..r }, p.text, app().ui_font, flags);
                }
                EndPaint(h, &ps);
                0
            }
            _ => DefWindowProcW(h, m, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn run(file: &str, source: &str, v: &str) -> Result<(), Error> {
        inspect(syntax::from_path(&u(file)), &u(source), None, parse(v).unwrap(), file.strip_suffix(".java"))
    }
    #[test]
    fn independent_targets() {
        for v in ["", "8", "17", "3.10", "1.18", "2021"] {
            assert_eq!(display(parse(v).unwrap()), v);
        }
        for v in ["0", "65536", "..", "3.4.5", "-1", "foo", "17;cmd"] {
            assert_eq!(parse(v), None);
        }
        let l = syntax::from_path(&u("Example.java"));
        assert_ne!(key(&u("A.java"), l), key(&u("B.java"), l));
        assert_ne!(key(&u("A.java"), l), key(&u("A.java"), Lang::Python));
    }
    #[test]
    fn java_types_and_rows() {
        for source in [
            "public class Other {}",
            "class {}",
            "class A {int a = ;}",
            "class A {int a = 3}",
            "class A {boolean b=42;}",
            "class A {int a=\"text\";}",
            "class A { String a=42; }",
            "class A { /* x",
        ] {
            assert!(run("A.java", source, "17").is_err(), "{source}");
        }
        let s = u("public class Other {\r\n int x = \"bad\";\r\n int y = 42;\r\n}");
        let java = syntax::from_path(&u("A.java"));
        let err = inspect(java, &s, Some((22, 36)), 0, Some("A")).unwrap_err();
        assert_eq!(err.pos, 31);
        assert!(err.msg.contains("String"));
        assert!(inspect(java, &s, Some((39, 50)), 0, Some("A")).is_ok());
        run(
            "A.java",
            "// public class B {\npublic final class A { String x = \"record X( )\"; public class Nested {} Class<?> type = A.class; }",
            "8",
        )
        .unwrap();
    }
    #[test]
    fn feature_levels() {
        for (file, source, old, new) in [
            ("A.java", "record A(int a) {}", "11", "16"),
            ("A.java", "sealed class A {}", "16", "17"),
            ("A.java", "class A {void f(){var n=1;}}", "8", "10"),
            ("a.py", "if (n := 1): pass", "3.7", "3.8"),
            ("a.py", "match x:\n    case _: pass", "3.9", "3.10"),
            ("a.go", "func Foo[T any](x T) {}", "1.17", "1.18"),
            ("a.cs", "record Foo(int X);", "8", "9"),
            ("a.rs", "async fn f() {}", "2015", "2018"),
            ("a.js", "let a = obj?.value", "2019", "2020"),
        ] {
            assert!(run(file, source, old).is_err(), "{file} {old}");
            run(file, source, new).unwrap();
            run(file, source, "").unwrap();
        }
    }
    #[test]
    fn other_languages() {
        for (f, s) in [
            ("a.py", "foo(]"),
            ("a.c", "int f() {"),
            ("a.cpp", "/* open"),
            ("a.rs", "fn main(){]"),
            ("a.toml", "a = [1"),
            ("a.ini", "[broken"),
            ("a.yaml", "\ta: 3"),
            ("a.bat", "goto"),
        ] {
            assert!(run(f, s, "").is_err(), "{f}");
        }
        run("a.py", "print('[:=') # (", "3.7").unwrap();
        run("a.js", "const s = '?.'; // ?. ", "2019").unwrap();
        run("a.java", &format!("{}{}", "(".repeat(512), ")".repeat(512)), "").unwrap();
    }
}

// One bounded set of positions for the displayed revision. No source text or
// classpath is retained. Only names provable from the buffer can be resolved.
pub struct InlineMarks {
    lang: Lang,
    version: u32,
    checked: bool,
    sid: u64,
    rev: u32,
    marks: Vec<spell::Mark>,
    messages: Vec<&'static str>,
}
impl InlineMarks {
    fn matches(&self, sid: u64, rev: u32, lang: Lang) -> bool {
        self.sid == sid && self.rev == rev && self.lang == lang
    }
    pub fn visible(&self) -> bool {
        !self.marks.is_empty()
    }
}

pub fn count(d: &Doc, lang: Lang) -> usize {
    app().diagnostic_marks.as_ref().filter(|m| m.matches(d.sid, d.rev, lang)).map_or(0, |m| m.marks.len())
}

const UNRESOLVED: &str = "Type not found in this file or its imports. Check the package or classpath.";
const INLINE_LIMIT: usize = 256 * 1024;
const BUILTINS: &str = "boolean byte char double float int long short Object String StringBuilder StringBuffer Number Integer Long Short Byte Boolean Character Double Float Class Enum Record Error Exception RuntimeException Throwable Thread ThreadLocal ThreadGroup Runnable Comparable CharSequence Iterable AutoCloseable Cloneable Appendable Readable Process ProcessBuilder ClassLoader Math System Void StackTraceElement AssertionError IllegalArgumentException IllegalStateException NullPointerException IndexOutOfBoundsException UnsupportedOperationException InterruptedException ClassNotFoundException SecurityException ReflectiveOperationException ArithmeticException NumberFormatException IllegalAccessException OutOfMemoryError";

// A missing token has no pixels. Anchor the diagnostic to the preceding
// keyword or separator and use exactly the same span for hover and paint.
fn inline_marks(lang: Lang, s: &[u16], v: u32, stem: Option<&str>, sid: u64, rev: u32) -> InlineMarks {
    let java = lang.name() == "Java";
    let mut result = InlineMarks {
        lang,
        version: v,
        sid,
        rev,
        checked: s.is_empty() || s.len() > INLINE_LIMIT || (java && s.len() > grammar::LIMIT),
        marks: Vec::new(),
        messages: Vec::new(),
    };
    if s.len() > INLINE_LIMIT || !java {
        return result;
    }
    let mut errors = Vec::new();
    let _ = diagnose(lang, s, None, v, stem, Some(&mut errors));
    collect_marks(s, &mut result, errors);
    result
}

fn collect_marks(s: &[u16], result: &mut InlineMarks, mut errors: Vec<Error>) {
    result.marks.clear();
    result.messages.clear();
    errors.sort_by_key(|e| e.pos);
    let mut last = 0;
    for e in errors {
        let mut pos = e.pos.min(s.len());
        if pos == s.len() || syntax::is_space(s[pos]) {
            while pos > 0 && (pos == s.len() || syntax::is_space(s[pos])) {
                pos -= 1;
            }
        }
        if pos < last || pos >= s.len() || syntax::is_space(s[pos]) {
            continue;
        }
        let mut end = pos + 1;
        let word = |c| syntax::is_ident(c) || c == 36;
        if word(s[pos]) {
            while end < s.len() && end - pos < 128 && word(s[end]) {
                end += 1;
            }
        }
        let mut mark = spell::Mark::range(pos as u32, (end - pos) as u16);
        if e.msg == grammar::IMPORT {
            mark.hint();
        }
        result.marks.push(mark);
        result.messages.push(e.msg);
        last = end;
    }
}

fn enrich(s: &[u16], result: &mut InlineMarks) {
    if result.checked {
        return;
    }
    result.checked = true;
    let mut errors: Vec<_> = result.marks.iter().zip(&result.messages).map(|(m, &msg)| Error { pos: m.at as usize, msg }).collect();
    let n = errors.len();
    if result.lang.name() == "Java" {
        let mut sources = None;
        if !grammar::analyze(s, &mut errors, |full| {
            sources.get_or_insert_with(|| loaded_types(result.lang)).iter().any(|name| name == full)
        }) {
            return;
        }
    } else {
        let res = match result.lang {
            Lang::Json | Lang::Jsonl => format::json_check(s).map(|_| ()),
            Lang::Html => format::html_check(s),
            Lang::Sql => format::balance_check(s, format::Flavor::Sql),
            Lang::Css => format::balance_check(s, format::Flavor::Css),
            lang => {
                let _ = diagnose(lang, s, None, result.version, None, Some(&mut errors));
                if lang == Lang::Js { format::balance_check(s, format::Flavor::Js) } else { Ok(()) }
            }
        };
        if let Err(e) = res {
            errors.push(e);
        }
    }
    if errors.len() > n {
        collect_marks(s, result, errors);
    }
}

fn current_marks(lang: Lang, s: &[u16], deep: bool) -> &'static InlineMarks {
    let d = cur_doc();
    let (sid, rev) = (d.sid, d.rev);
    if app().diagnostic_marks.as_ref().is_none_or(|m| !m.matches(sid, rev, lang)) {
        let old = app().diagnostic_marks.as_ref().map_or(0, |m| m.marks.len());
        let name = file_name(&d.path);
        app().diagnostic_marks = Some(inline_marks(lang, s, version(lang), name.strip_suffix(".java"), sid, rev));
        if count(d, lang) != old {
            invalidate_status();
        }
        if !deep && !split::passive() && app().diagnostic_marks.as_ref().is_some_and(|m| !m.checked) {
            unsafe {
                SetTimer(app().hwnd, TIMER, 300, None);
            }
        }
    }
    if deep
        && let Some(m) = app().diagnostic_marks.as_mut()
        && !m.checked
    {
        let before = m.marks.len();
        enrich(s, m);
        if m.marks.len() != before {
            invalidate_status();
            unsafe {
                InvalidateRect(app().edit, null(), 0);
            }
        }
    }
    app().diagnostic_marks.as_ref().unwrap()
}

pub fn settled() {
    let a = app();
    unsafe {
        KillTimer(a.hwnd, TIMER);
    }
    if !a.inline_checks || a.cur >= a.docs.len() || unsafe { GetFocus() } != a.edit {
        return;
    }
    let d = &a.docs[a.cur];
    if !a.diagnostic_marks.as_ref().is_some_and(|m| !m.checked && m.sid == d.sid && m.rev == d.rev) {
        return;
    }
    let lang = syntax::lang_of(a.cur);
    if supported(lang) {
        current_marks(lang, Text::get(a.edit).s(), true);
        arm(cursor_target(a.edit));
    }
}

fn next_index(items: &[spell::Mark], at: usize, back: bool) -> usize {
    if back {
        items.partition_point(|m| (m.at as usize) < at).checked_sub(1).unwrap_or(items.len() - 1)
    } else {
        items.partition_point(|m| (m.at as usize) <= at) % items.len()
    }
}

pub fn navigate(back: bool) {
    let a = app();
    if a.cur >= a.docs.len() {
        return;
    }
    let lang = syntax::lang_of(a.cur);
    if !supported(lang) {
        return;
    }
    let t = Text::get(a.edit);
    if t.s().len() > INLINE_LIMIT {
        drop(t);
        check_syntax();
        return;
    }
    let m = current_marks(lang, t.s(), true);
    drop(t);
    if m.marks.is_empty() {
        report(true, "No local issues found".into());
        return;
    }
    let i = next_index(&m.marks, get_sel().0, back);
    let mark = m.marks[i];
    let msg = format!("{} of {}   {}", i + 1, m.marks.len(), m.messages[i]);
    set_sel(mark.at as usize, mark.at as usize + mark.len as usize);
    report(false, msg);
    unsafe {
        SetFocus(a.edit);
    }
}

pub fn draw(dc: HDC, h: HWND, y0: i32, y1: i32) {
    let a = app();
    if !a.inline_checks || a.cur >= a.docs.len() {
        return;
    }
    let lang = syntax::lang_of(a.cur);
    if !supported(lang) {
        a.diagnostic_marks = None;
        return;
    }
    let text = Text::get(h);
    let m = current_marks(lang, text.s(), false);
    drop(text);
    if !m.marks.is_empty() {
        spell::underline(dc, h, y0, y1, &m.marks);
    }
}

#[cfg(test)]
mod java_tests {
    use super::*;
    fn refs(source: &str) -> Vec<String> {
        let text = source.encode_utf16().collect::<Vec<_>>();
        let lang = syntax::from_path(&[65, 46, 106, 97, 118, 97]);
        inline_marks(lang, &text, 0, None, 1, 1)
            .marks
            .iter()
            .map(|m| String::from_utf16_lossy(&text[m.at as usize..m.at as usize + m.len as usize]))
            .collect()
    }
    #[test]
    fn unsaved_plugin() {
        let source = "package testing.core;\r\n\r\npublic class main extends JavaPlugin {\r\n\r\n}";
        let text = source.encode_utf16().collect::<Vec<_>>();
        let lang = syntax::lang_at(detect::detect(&text, 0) as usize).unwrap();
        assert_eq!(lang.name(), "Java");
        assert_eq!(refs(source), ["JavaPlugin"]);
        assert_eq!(inspect(lang, &text, Some((25, text.len())), 0, None).unwrap_err().msg, UNRESOLVED);
        assert!(refs(&source.replace("public class", "import org.bukkit.plugin.java.JavaPlugin; public class")).is_empty());
        assert!(refs(&format!("{source} class JavaPlugin {{}}")).is_empty());
    }
    #[test]
    fn java_reference_context() {
        assert_eq!(refs("class A extends Missing implements Runnable, Other { Foo x = new Broken(); }"), ["Missing", "Other", "Broken"]);
        assert!(refs("class A extends pkg.Base implements Runnable { String s=\"new Broken()\"; /* extends Wrong */ }").is_empty());
        assert!(refs("import pkg.*; class A extends Base {}").is_empty());
    }
}

// Stream significant tokens only. An unfinished clause survives whitespace,
// comments and line breaks, including when the user stops at end of file.
#[derive(Default)]
struct JavaSyntax {
    known: Vec<Tok>,
    refs: Vec<Tok>,
    pending: Option<Tok>,
    wildcard: bool,
    annotated: bool,
    required: Option<(usize, &'static str)>,
    header: Option<Tok>,
    clause: Option<Tok>,
    directive: Option<Tok>,
    angles: usize,
    parens: usize,
    after_name: bool,
    constructor: bool,
}

const EXTENDS: &str = "Expected a type name after 'extends'";
const IMPLEMENTS: &str = "Expected an interface name after 'implements'";
const THROWS: &str = "Expected an exception type after 'throws'";
const TYPE_NAME: &str = "Expected a name after the type declaration";
const BODY: &str = "Expected '{' to start the type body";
const JAVA_RESERVED: &str = "abstract assert boolean break byte case catch char class const continue default do double else enum extends final finally float for goto if implements import instanceof int interface long native new package private protected public return short static strictfp super switch synchronized this throw throws transient try void volatile while true false null _";

fn java_identifier(s: &[u16], t: Tok) -> bool {
    t.k == K::Word && !code::has_word(JAVA_RESERVED, t.text(s), false)
}

impl JavaSyntax {
    fn declare(&mut self, t: Tok) {
        if self.known.len() < 256 {
            self.known.push(t);
        }
    }
    fn flush_ref(&mut self, qualified: bool) {
        if let Some(t) = self.pending.take()
            && !qualified
            && self.refs.len() < 64
        {
            self.refs.push(t);
        }
    }
    fn token(&mut self, s: &[u16], prev: Tok, t: Tok, scan: &mut Scan<'_>) {
        let pos = t.a as usize;
        let is = |w| t.is(s, w);
        let was = |w| prev.is(s, w);
        self.flush_ref(is("."));
        if let Some(start) = self.directive {
            if is(";") {
                if start.is(s, "import") {
                    self.wildcard |= was("*");
                    if prev.k == K::Word {
                        self.declare(prev);
                    }
                }
                if was(".") || was("package") || was("import") || was("static") {
                    scan.issue(prev.a as usize, "Expected a name in this package or import declaration");
                }
                self.directive = None;
                return;
            }
            let ok = if (was("import") && is("static")) || (was(".") && is("*") && start.is(s, "import")) {
                true
            } else if was("package") || was("import") || was("static") || was(".") {
                java_identifier(s, t)
            } else {
                is(".") && !was("*")
            };
            if ok {
                return;
            }
            scan.issue(prev.a as usize, "Expected a qualified name and ';' after the declaration");
            self.directive = None;
        }
        if is("package") || is("import") {
            self.directive = Some(t);
            return;
        }
        if let Some((at, msg)) = self.required.take() {
            let primitive_array = was("new") && code::has_word("int short long boolean char byte float double", t.text(s), false);
            // Defer annotated types and explicit constructor type arguments.
            if !java_identifier(s, t) && !primitive_array && !is("@") && !(was("new") && is("<")) {
                scan.issue(at, msg);
            }
            self.after_name = msg == TYPE_NAME && java_identifier(s, t);
            if self.after_name {
                self.declare(t);
            } else if self.angles == 0 && java_identifier(s, t) && t.b - t.a <= 128 {
                self.pending = Some(t);
            }
        }
        if was("record") && t.k == K::Word {
            self.declare(t);
        }
        if self.header.is_some()
            && self.angles == 0
            && self.parens == 0
            && self.clause.is_some()
            && prev.k == K::Word
            && t.k == K::Word
            && !was("extends")
            && !was("implements")
            && !was("permits")
            && !is("implements")
            && !is("permits")
            && !is("extends")
            && !self.annotated
        {
            scan.issue(pos, "Unexpected name in the type declaration");
        }
        if is("@") {
            self.annotated = true;
        }
        if is("{") || is("}") || is(";") || is(",") {
            self.annotated = false;
        }
        if is("new") && !was("::") {
            self.required = Some((pos, "Expected a type after 'new'"));
            self.constructor = true;
            return;
        }
        if self.constructor && matches!(t.k, K::P) {
            if is(";") || is("}") {
                scan.issue(prev.a as usize, "Expected constructor arguments or array dimensions");
            }
            if is("(") || is("[") || is(";") || is("}") || is("<") {
                self.constructor = false;
            }
        }
        if (is("class") || is("interface") || is("enum")) && !was(".") {
            self.header = Some(t);
            self.clause = None;
            self.angles = 0;
            self.parens = 0;
            self.required = Some((pos, TYPE_NAME));
            self.after_name = false;
            return;
        }
        if is("{") || is("}") || is(";") {
            if self.header.is_some() && !is("{") {
                scan.issue(prev.a as usize, BODY);
            }
            if self.header.is_some() && self.angles != 0 {
                scan.issue(prev.a as usize, "Expected '>' to close the type arguments");
            }
            if was(".") && self.clause.is_some() {
                scan.issue(prev.a as usize, "Expected a type name after '.'");
            }
            self.header = None;
            self.clause = None;
            self.angles = 0;
            self.parens = 0;
            self.after_name = false;
            return;
        }
        if self.after_name && !was("class") && !was("enum") && !was("interface") {
            self.after_name = false;
            if !(is("<") || is("extends") || is("implements") || is("permits")) {
                scan.issue(pos, "Expected a type clause or '{' after the name");
            }
        }
        if self.header.is_some() || self.clause.is_some() {
            if is("<") {
                self.angles += 1;
            }
            if is(">") || is(">>") || is(">>>") {
                self.angles = self.angles.saturating_sub(t.text(s).len());
            }
            if is("(") {
                self.parens += 1;
            }
            if is(")") {
                self.parens = self.parens.saturating_sub(1);
            }
        }
        if is("extends") || is("implements") || is("throws") || (is("permits") && self.header.is_some() && !self.after_name) {
            let msg = if is("extends") {
                EXTENDS
            } else if is("implements") {
                IMPLEMENTS
            } else if is("throws") {
                THROWS
            } else {
                "Expected a permitted type after 'permits'"
            };
            self.required = Some((pos, msg));
            if self.angles == 0 && self.parens == 0 {
                if let Some(h) = self.header {
                    if is("extends") && h.is(s, "enum") {
                        scan.issue(pos, "Enums cannot declare a superclass");
                    }
                    if is("implements") && h.is(s, "interface") {
                        scan.issue(pos, "Interfaces extend other interfaces");
                    }
                    if is("extends") && self.clause.is_some() {
                        scan.issue(pos, "Unexpected or repeated 'extends' clause");
                    }
                    if is("implements") && self.clause.is_some_and(|c| c.is(s, "implements")) {
                        scan.issue(pos, "List implemented interfaces with commas");
                    }
                }
                self.clause = Some(t);
            }
        } else if is(",")
            && self.angles == 0
            && self.parens == 0
            && let Some(clause) = self.clause
        {
            if clause.is(s, "extends") && self.header.is_some_and(|h| h.is(s, "class")) {
                scan.issue(pos, "A class can extend only one superclass");
            }
            self.required = Some((pos, "Expected another type name after ','"));
        }
    }
    fn end(&mut self, s: &[u16], last: Tok, scan: &mut Scan<'_>) {
        if let Some((at, msg)) = self.required {
            scan.issue(at, msg);
        } else if self.directive.is_some() {
            scan.issue(last.a as usize, "Expected ';' after the package or import");
        } else if self.header.is_some() {
            scan.issue(last.a as usize, BODY);
        } else if last.is(s, "=") {
            scan.issue(last.a as usize, "Expected an expression after '='");
        }
        self.flush_ref(false);
        if !self.wildcard && self.known.len() < 256 {
            for t in &self.refs {
                let word = t.text(s);
                if !code::has_word(BUILTINS, word, false) && !self.known.iter().any(|k| k.text(s) == word) {
                    scan.issue(t.a as usize, UNRESOLVED);
                }
            }
        }
    }
}

#[cfg(test)]
mod inline_tests {
    use super::*;

    fn markers(src: &str) -> Vec<(String, &'static str)> {
        let units: Vec<_> = src.encode_utf16().collect();
        let lang = syntax::from_path(&"main.java".encode_utf16().collect::<Vec<_>>());
        let view = inline_marks(lang, &units, 0, None, 1, 1);
        view.marks
            .iter()
            .zip(view.messages)
            .map(|(m, msg)| {
                let start = m.at as usize;
                (String::from_utf16_lossy(&units[start..start + m.len as usize]), msg)
            })
            .collect()
    }

    #[test]
    fn literal_checks_ignore_parser_cutoffs() {
        for n in [49152, 49153, INLINE_LIMIT] {
            for (decl, expected) in [
                ("int n = true;", 1),
                ("boolean ok = 12;", 1),
                ("double d=null;", 1),
                ("boolean b=1 < 2;", 0),
                ("int n=true ? 1:2;", 0),
                ("int n=1;", 0),
            ] {
                let mut src = format!("class Main {{ {decl} }}");
                src.push_str(&" ".repeat(n - src.len()));
                assert_eq!(markers(&src).len(), expected, "{decl} at {n}");
            }
        }
    }

    #[test]
    fn returns_across_parser_budgets() {
        let lang = syntax::from_path(&"Main.java".encode_utf16().collect::<Vec<_>>());
        for n in [49151, 49152, 49153, INLINE_LIMIT, INLINE_LIMIT + 1] {
            let prefix = "class Main { int f(int x) { if(x>0){ return /* value */ ; } return x; } }";
            let src = format!("{}{}", prefix, " ".repeat(n - prefix.len()));
            let units: Vec<_> = src.encode_utf16().collect();
            let err = inspect(lang, &units, None, 0, None).unwrap_err();
            assert_eq!(err.pos, prefix.find("return").unwrap());
            if n <= INLINE_LIMIT {
                assert_eq!(markers(&src), [("return".into(), "This method must return a value")]);
            }
        }
        let dense = format!("class Main {{ void f() {{ {} return 42; }} }}", ";".repeat(9000));
        assert_eq!(markers(&dense), [("return".into(), "A void method cannot return a value")]);
        for src in [
            "class A { int f(){ Runnable r = () -> { return; }; return 1; } }",
            "class A { void f(){ if (true) { return; } } }",
            "class A { int f(){ class B { void g(){ return; } } return 2; } }",
        ] {
            assert!(markers(src).is_empty(), "{src}");
        }
    }

    #[test]
    fn actual_untitled_buffer() {
        let src = "package testing.core;\r\n\r\npublic class main extends {\r\n\r\n}";
        let s = src.encode_utf16().collect::<Vec<_>>();
        let lang = syntax::lang_at(detect::detect(&s, 0) as usize).unwrap();
        assert_eq!(lang.name(), "Java");
        let view = inline_marks(lang, &s, 0, None, 1, 1);
        assert_eq!(view.marks.len(), 1);
        assert_eq!(view.marks[0].at, src.find("extends").unwrap() as u32);
        assert_eq!(view.marks[0].len, 7);
        assert_eq!(view.messages, [EXTENDS]);
        let e = inspect(lang, &s, None, 0, None).unwrap_err();
        assert_eq!((e.pos, e.msg), (src.find("extends").unwrap(), EXTENDS));
        assert!(markers(&src.replace("extends {", "extends Object {")).is_empty());
        assert_eq!(markers(&src.replace("extends {", "extends JavaPlugin {")), [("JavaPlugin".into(), UNRESOLVED)]);
    }

    #[test]
    fn unfinished_and_malformed_java() {
        for (src, word) in [
            ("class Main extends", "extends"),
            ("class Main extends /* type */\n{ }", "extends"),
            ("import p.*; class Main extends {}", "extends"),
            ("class Main extends 42 {}", "extends"),
            ("class Main extends Object Extra {}", "Extra"),
            ("class Main extends Object extends Object {}", "extends"),
            ("class Main extends int {}", "extends"),
            ("class Main extends implements Runnable {}", "extends"),
            ("class Main implements { }", "implements"),
            ("interface A extends {}", "extends"),
            ("class Main implements Runnable, {}", ","),
            ("class Main extends Object, Object {}", ","),
            ("class Main extends p. {}", "."),
            ("interface A implements Runnable {}", "implements"),
            ("class Main", "Main"),
            ("public class {}", "class"),
            ("class extends A {}", "class"),
            ("class Test { void run() throws {} }", "throws"),
            ("class A { Object a = new ; }", "new"),
            ("class A { int x = ; boolean flag = 5; }", "="),
            ("class A { void run(){ System.out.println(1) } }", ")"),
            ("class A { void run(){ int = 1; } }", "int"),
            ("class A { String name }", "name"),
            ("class A { void run(){ return } }", "return"),
            ("class A { int x = \"wrong\"; }", "\""),
            ("import java.util.; class Main {}", "."),
            ("package testing.core\nclass Main {}", "core"),
            ("class A { void run(] {} }", "]"),
            ("class A {", "{"),
            ("class Main { /* unfinished", "/"),
        ] {
            let marks = markers(src);
            assert!(marks.iter().any(|(name, _)| name == word), "{src}: {marks:?}");
        }
        assert_eq!(markers("class A { int x = ; boolean y = 5; }").len(), 2);
    }

    #[test]
    fn valid_java_should_stay_clean() {
        for src in [
            "package testing.core; import org.bukkit.plugin.java.JavaPlugin; public class main extends JavaPlugin {}",
            "class A { Class<?> k = String.class; String s = \"extends {\"; /* implements */ }",
            "interface A extends Runnable, AutoCloseable {}",
            "class A<T extends Number> implements Comparable<T> { public int compareTo(T o) {return 0;} }",
            "import java.util.*; class A extends ArrayList<String> implements Runnable { public void run() {} }",
            "class A { Object a = new Object(); int[] b = new int[5]; }",
            "class A { void x() throws Exception, Error {} }",
            "import static java.lang.Math.*; class A {}",
            "class A { java.util.function.Supplier<String> factory = String::new; }",
            "class A extends @Deprecated Object {}",
            "enum Day { MON, TUE }",
            "enum Day { MON(1), TUE(2) }",
            "class A { void f(){ Object[] xs = { new Object() }; } }",
            "class A { void f(){ return; } }",
            "class A<T extends Comparable<T>, U> implements Runnable { @Override public void run() {} }",
            "record Point(int x, int y) {}",
        ] {
            assert!(markers(src).is_empty(), "{src}: {:?}", markers(src));
        }
    }
}

#[cfg(test)]
mod paint_tests {
    use super::*;
    // Exercise the actual Win32 EDIT positions and GDI wave, offscreen.
    #[test]
    fn missing_superclass_draws_red_pixels_under_extends() {
        unsafe {
            let source = "package testing.core;\r\n\r\npublic class main extends {\r\n\r\n}";
            let edit = CreateWindowExW(
                0,
                w("EDIT").as_ptr(),
                w(source).as_ptr(),
                WS_POPUP | ES_MULTILINE | ES_AUTOHSCROLL,
                0,
                0,
                800,
                200,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!edit.is_null());
            let font = GetStockObject(ANSI_FIXED_FONT) as HFONT;
            sm(edit, WM_SETFONT, font as usize, 0);
            let lh = text_height(font);
            let text = Text::get(edit);
            let s = text.s();
            assert_eq!(String::from_utf16_lossy(s), source);
            let lang = syntax::lang_at(detect::detect(s, 0) as usize).unwrap();
            let view = inline_marks(lang, s, 0, None, 1, 1);
            drop(text);
            let screen = GetDC(null_mut());
            let dc = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, 800, 200);
            let old = SelectObject(dc, bmp as HGDIOBJ);
            let pos = sm(edit, EM_POSFROMCHAR, source.find("extends").unwrap(), 0);
            let x = (pos & 0xffff) as i32;
            let y = (pos >> 16) as i32;
            let right = sm(edit, EM_POSFROMCHAR, source.find("extends").unwrap() + 7, 0) as i32 & 0xffff;
            let mut hits = Vec::new();
            for color in [0x8080FF, 0x1C2BC4] {
                PatBlt(dc, 0, 0, 800, 200, BLACKNESS);
                spell::underline_with(dc, edit, 0, 200, &view.marks, spell::WaveStyle { font, line_h: lh, dpi: 96, color });
                let count = (x..right).filter(|&i| (y + lh - 5..y + lh).any(|j| GetPixel(dc, i, j) == color)).count();
                hits.push(count);
            }
            SelectObject(dc, old);
            DeleteObject(bmp as HGDIOBJ);
            DeleteDC(dc);
            ReleaseDC(null_mut(), screen);
            DestroyWindow(edit);
            assert!(right > x && hits.iter().all(|&n| n >= ((right - x) / 2) as usize), "x={x}, y={y}, right={right}, hits={hits:?}");
        }
    }
}

#[cfg(test)]
mod integration {
    use super::*;

    #[test]
    fn marks_only_belong_to_one_buffer_and_revision() {
        let lang = syntax::from_path(&"main.java".encode_utf16().collect::<Vec<_>>());
        let mut view = inline_marks(lang, &"class Main { void f(){ int n=null; } }".encode_utf16().collect::<Vec<_>>(), 0, None, 8, 12);
        assert!(view.matches(8, 12, lang));
        assert!(!view.matches(9, 12, lang));
        assert!(!view.matches(8, 13, lang));
        assert!(!view.matches(8, 12, Lang::Python));
        let fixed = "class Main { void f(){ int n=0; } }".encode_utf16().collect::<Vec<_>>();
        view = inline_marks(lang, &fixed, 0, None, 8, 13);
        enrich(&fixed, &mut view);
        assert!(!view.visible());
    }

    #[test]
    fn delayed_checks_and_navigation() {
        for (file, code) in [
            ("Example.java", "class Example { int get(){ return; } void set(){ break; } }"),
            ("a.rs", "fn main() { let value = (3]; }"),
            ("a.py", "print(]"),
            ("a.js", "const x = {"),
            ("a.json", "{\"missing\": }"),
            ("a.html", "<div></span>"),
            ("a.sql", "select (1"),
            ("a.toml", "values = [1, 2"),
        ] {
            let lang = syntax::from_path(&file.encode_utf16().collect::<Vec<_>>());
            let s = code.encode_utf16().collect::<Vec<_>>();
            let mut view = inline_marks(lang, &s, 0, None, 1, 1);
            assert!(!view.checked);
            enrich(&s, &mut view);
            assert!(view.checked && view.visible(), "{file}");
            let old = view.marks.clone();
            enrich(&s, &mut view);
            assert_eq!(view.marks, old);
            if file.ends_with(".java") {
                assert_eq!(old.len(), 2);
                assert_eq!(next_index(&old, old[0].at as usize, false), 1);
                assert_eq!(next_index(&old, old[1].at as usize, false), 0);
                assert_eq!(next_index(&old, old[0].at as usize, true), 1);
                assert_eq!(next_index(&old, old[1].at as usize, true), 0);
            }
        }
    }
}

// Only called for a project-like import. Never wake lazy tabs or read disk.
// At most 32 tab headers, 16K UTF-16 units and 64 qualified names in total.
fn loaded_types(lang: Lang) -> Vec<Vec<u16>> {
    let a = app();
    let mut names = Vec::new();
    let mut budget = 16384;
    for (i, d) in a.docs.iter().enumerate().take(32) {
        if budget == 0 || names.len() >= 64 {
            break;
        }
        if i == a.cur || d.lazy || d.path.len() > 512 {
            continue;
        }
        let java = if d.lang != 0 {
            syntax::lang_at(d.lang as usize) == Some(lang)
        } else if d.path.is_empty() {
            syntax::lang_at(d.guess as usize) == Some(lang)
        } else {
            syntax::from_path(&d.path) == lang
        };
        if !java {
            continue;
        }
        if !d.buf.is_null() && unsafe { LocalSize(d.buf) } > 256 * 1024 {
            continue;
        }
        if let Some(text) = doc_text(i) {
            let len = text.s().len().min(4096).min(budget);
            declarations(lang, &text.s()[..len], &mut names);
            budget -= len;
        }
    }
    names
}

fn declarations(lang: Lang, s: &[u16], names: &mut Vec<Vec<u16>>) {
    let Lang::Code(index) = lang else { return };
    let mut package = Vec::new();
    let mut in_package = false;
    let mut depth = 0usize;
    let mut expect = false;
    let _ = code::visit(&code::PROFILES[index as usize], s, |t| {
        if matches!(t.k, K::LineC | K::BlockC) {
            return;
        }
        if t.is(s, "{") {
            depth += 1;
        }
        if t.is(s, "}") {
            depth = depth.saturating_sub(1);
        }
        if depth > 0 {
            return;
        }
        if in_package {
            if t.is(s, ";") {
                in_package = false;
            } else if package.len() + t.text(s).len() <= 256 {
                package.extend_from_slice(t.text(s));
            }
        } else if t.is(s, "package") {
            in_package = true;
        } else if expect {
            if t.k == K::Word && !package.is_empty() && names.len() < 64 && package.len() + t.text(s).len() < 256 {
                let mut full = package.clone();
                full.push(46);
                full.extend_from_slice(t.text(s));
                names.push(full);
            }
            expect = false;
        } else {
            expect = t.is(s, "class") || t.is(s, "interface") || t.is(s, "enum") || t.is(s, "record");
        }
    });
}

#[test]
fn project_imports_use_declarations_not_filenames() {
    let source = "package testing.core;\nimport testing.Test;\npublic class main extends Test {}".encode_utf16().collect::<Vec<_>>();
    let lang = syntax::lang_at(detect::detect(&source, 0) as usize).unwrap();
    let mut names = vec![];
    for (other, expected) in [
        ("package other; public class Test {}", 2),
        ("package testing; /*class Test {}*/ class Other {}", 2),
        ("package testing; public class Test {}", 0),
    ] {
        declarations(lang, &other.encode_utf16().collect::<Vec<_>>(), &mut names);
        let mut errors = vec![];
        assert!(grammar::analyze(&source, &mut errors, |full| names.iter().any(|n| n == full)));
        assert_eq!(errors.len(), expected);
        if expected > 0 {
            assert_eq!(errors[0].msg, grammar::IMPORT);
            let mut view = inline_marks(lang, &source, 0, None, 1, 1);
            collect_marks(&source, &mut view, errors);
            for (i, (start, _)) in String::from_utf16_lossy(&source).match_indices("Test").enumerate() {
                for at in start..start + 4 {
                    assert_eq!(mark_index(&view, at), Some(i));
                }
                assert_eq!(view.messages[i], grammar::IMPORT);
                assert_eq!(mark_index(&view, start + 4), None);
            }
        }
    }
}
