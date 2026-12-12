//! Format document, for every language that has a formatter: which one it is, and one way to run it.
//!
//! The editor asks `run` for the tab it shows. `notepad-rs.exe --helper format` asks it for files, with
//! no window: that is how the formatters are tested against real code, thousands of files at a time.
//!
//! Every formatter here works on a copy and gives it back or says why not. None keeps anything: what a
//! formatter allocates is freed before `run` returns.

use crate::format::Error;
use crate::syntax::Lang;
use crate::{autoedit, blockfmt, bracefmt, code, codefmt, datafmt, format, mdfmt, pyfmt};

/// Is there a formatter for this language?
pub fn can(lang: Lang) -> bool {
    match lang {
        Lang::Json
        | Lang::Jsonl
        | Lang::Sql
        | Lang::Css
        | Lang::Js
        | Lang::Html
        | Lang::Python
        | Lang::Toml
        | Lang::Ini
        | Lang::Yaml
        | Lang::Markdown
        | Lang::PowerShell
        | Lang::Batch => true,
        Lang::Code(i) => code::PROFILES[i as usize].engine != code::Engine::None,
        _ => false,
    }
}

/// How a markup file is laid out, by its name: `Some(false)` HTML, `Some(true)` XML, `None` for
/// templates whose markup isn't plain HTML.
pub fn markup_of(ext: &str, s: &[u16]) -> Option<bool> {
    match ext {
        "html" | "htm" | "xhtml" => Some(false),
        "vue" | "svelte" => None,
        "" => Some(String::from_utf16_lossy(&s[..s.len().min(64)]).trim_start_matches('\u{feff}').trim_start().starts_with("<?xml")),
        _ => Some(true),
    }
}

fn fail((pos, msg): (usize, &'static str)) -> Error {
    Error { pos, msg }
}

/// A file that ended with a line break keeps it.
fn keep_last_break(s: &[u16], mut o: Vec<u16>) -> Vec<u16> {
    if s.last() == Some(&0x0A) && o.last() != Some(&0x0A) {
        o.extend_from_slice(&[0x0D, 0x0A]);
    }
    o
}

/// Format `s` as `lang`. `ext` is the file's extension in lower case ("" for a note without a name).
/// `None`: there is no formatter for it.
pub fn run(lang: Lang, ext: &str, s: &[u16]) -> Option<Result<Vec<u16>, Error>> {
    Some(match lang {
        Lang::Json | Lang::Jsonl => format::json_doc(s, true),
        Lang::Sql => Ok(format::sql(s)),
        Lang::Html => format::html(s, markup_of(ext, s)?),
        Lang::Css | Lang::Js => {
            let (c, n) = autoedit::unit(s, lang);
            let unit = vec![c; n.max(1)];
            let r = if lang == Lang::Css { codefmt::css(s, &unit, 0) } else { codefmt::js(s, &unit, 0) };
            r.map(|o| keep_last_break(s, o)).map_err(fail)
        }
        Lang::Markdown => mdfmt::run(s).map_err(fail),
        Lang::PowerShell => bracefmt::run(&code::POWERSHELL, s).map_err(fail),
        Lang::Batch => blockfmt::batch(s).map_err(fail),
        Lang::Toml => datafmt::toml(s).map_err(fail),
        Lang::Yaml => datafmt::yaml(s).map_err(fail),
        Lang::Ini if datafmt::ini_known(ext) => datafmt::ini(s).map_err(fail),
        Lang::Ini => Err(fail((0, "this kind of settings file is left as it is: in it a space can be part of a value"))),
        Lang::Python => pyfmt::run(s, ext == "pyi").map_err(fail),
        Lang::Code(i) => {
            let p = &code::PROFILES[i as usize];
            match p.engine {
                code::Engine::Brace => bracefmt::run(p, s).map_err(fail),
                code::Engine::Words => blockfmt::run(p, s).map_err(fail),
                _ => return None,
            }
        }
        _ => return None,
    })
}

// ---- without a window ---------------------------------------------------------------------------------

fn ext_of(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase();
    name.rsplit_once('.').map_or(String::new(), |(_, e)| e.to_string())
}

/// Format the file `from` into `to`. The answer is one line: `ok`, `same`, `none` (no formatter),
/// `skip ...` (not text this can read) or `left <line>:<column> <why>`.
fn one(from: &str, to: &str, lang: Option<Lang>) -> String {
    let Ok(bytes) = std::fs::read(from) else { return "skip unreadable".into() };
    let Ok(text) = std::str::from_utf8(&bytes) else { return "skip not UTF-8".into() };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // the editor holds every line break as CR LF
    let crlf = text.contains("\r\n");
    if !crlf && text.contains('\r') {
        return "skip old Mac line ends".into();
    }
    let s: Vec<u16> = if crlf { text.encode_utf16().collect() } else { text.replace('\n', "\r\n").encode_utf16().collect() };
    let path: Vec<u16> = from.encode_utf16().collect();
    let lang = lang.unwrap_or_else(|| match crate::syntax::from_path(&path) {
        Lang::Plain => crate::syntax::sniff(&s),
        l => l,
    });
    match run(lang, &ext_of(from), &s) {
        None => "none".into(),
        Some(Err(e)) => {
            let before = &s[..e.pos.min(s.len())];
            let line = before.iter().filter(|&&c| c == 0x0A).count() + 1;
            let col = before.iter().rev().take_while(|&&c| c != 0x0A).count() + 1;
            format!("left {line}:{col} {}", e.msg)
        }
        Some(Ok(o)) => {
            let same = o == s;
            let out = String::from_utf16_lossy(&o);
            let out = if crlf { out } else { out.replace("\r\n", "\n") };
            if std::fs::write(to, out).is_err() {
                return "skip unwritable".into();
            }
            if same { "same".into() } else { "ok".into() }
        }
    }
}

/// `--helper format <from> <to> [language]`, or `--helper format @<list>` where each line of the list
/// is `<from><tab><to>`. One answer per file on stdout.
pub fn helper(args: &[String]) {
    use std::io::Write;
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    let named = |n: &str| -> Option<Lang> {
        if n.is_empty() {
            return None;
        }
        (1..=crate::syntax::lang_count()).filter_map(crate::syntax::lang_at).find(|l| l.name().eq_ignore_ascii_case(n))
    };
    let out = std::io::stdout();
    let mut out = out.lock();
    if let Some(list) = arg(3).strip_prefix('@') {
        let Ok(text) = std::fs::read_to_string(list) else { return };
        for line in text.lines() {
            let mut parts = line.split('\t');
            let (Some(from), Some(to)) = (parts.next(), parts.next()) else { continue };
            let lang = parts.next().and_then(named);
            let _ = writeln!(out, "{}\t{}", one(from, to, lang), from);
        }
    } else {
        let _ = writeln!(out, "{}", one(&arg(3), &arg(4), named(&arg(5))));
    }
}
