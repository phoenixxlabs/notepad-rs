//! Syntax colouring for JSON, JSON Lines, SQL, Markdown, HTML, CSS and JavaScript. The lexers for
//! YAML, TOML, INI, PowerShell, batch files, Python and logs are in src/langs.rs.
//!
//! Memory rule: nothing is cached. When the editor is composed (src/paint.rs), `paint` lexes only the
//! lines on screen (plus a bounded look-back to learn whether they start inside a comment, string or
//! code fence) and draws the coloured runs with GDI in the control's own font over what the control
//! painted. No tokens, no copies.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Plain,
    Json,
    Jsonl,
    Sql,
    Markdown,
    Html,
    Css,
    Js,
    Yaml,
    Toml,
    Ini,
    PowerShell,
    Batch,
    Python,
    Log,
    /// One of the languages of src/code.rs: its place in `code::PROFILES`.
    Code(u8),
}

/// Menu order for Format > Syntax (index 0 is "Auto"). A tab's choice is kept in its session record as
/// a place in this list, so new languages go at the end.
pub const LANGS: [(Lang, &str); 15] = [
    (Lang::Plain, "&Plain text"),
    (Lang::Json, "&JSON"),
    (Lang::Jsonl, "JSON &Lines"),
    (Lang::Sql, "&SQL"),
    (Lang::Markdown, "&Markdown"),
    (Lang::Html, "&HTML / XML"),
    (Lang::Css, "&CSS"),
    (Lang::Js, "Java&Script / TypeScript"),
    (Lang::Yaml, "&YAML"),
    (Lang::Toml, "&TOML"),
    (Lang::Ini, "&INI / settings file"),
    (Lang::PowerShell, "Po&werShell"),
    (Lang::Batch, "&Batch file"),
    (Lang::Python, "Pytho&n"),
    (Lang::Log, "L&og file"),
];

impl Lang {
    pub fn name(self) -> &'static str {
        match self {
            Lang::Plain => "Plain text",
            Lang::Json => "JSON",
            Lang::Jsonl => "JSON Lines",
            Lang::Sql => "SQL",
            Lang::Markdown => "Markdown",
            Lang::Html => "HTML",
            Lang::Css => "CSS",
            Lang::Js => "JavaScript",
            Lang::Yaml => "YAML",
            Lang::Toml => "TOML",
            Lang::Ini => "INI",
            Lang::PowerShell => "PowerShell",
            Lang::Batch => "Batch",
            Lang::Python => "Python",
            Lang::Log => "Log",
            Lang::Code(i) => crate::code::PROFILES[i as usize].name,
        }
    }
}

/// How many languages Format > Syntax offers (after "Automatic").
pub fn lang_count() -> usize {
    LANGS.len() + crate::code::PROFILES.len()
}

/// The language at place `n` of Format > Syntax, counted from 1.
pub fn lang_at(n: usize) -> Option<Lang> {
    match n {
        0 => None,
        n if n <= LANGS.len() => Some(LANGS[n - 1].0),
        n if n <= lang_count() => Some(Lang::Code((n - 1 - LANGS.len()) as u8)),
        _ => None,
    }
}

pub fn from_path(path: &[u16]) -> Lang {
    let name = file_name(path).to_ascii_lowercase();
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    if let Some(i) = crate::code::by_name(&name, ext) {
        return Lang::Code(i);
    }
    match ext {
        "json" | "jsonc" | "json5" | "geojson" | "webmanifest" | "har" => Lang::Json,
        "jsonl" | "ndjson" | "jsonlines" => Lang::Jsonl,
        "sql" | "psql" | "pgsql" | "mysql" | "ddl" => Lang::Sql,
        "md" | "markdown" | "mdown" | "mkd" | "mkdn" | "mdx" => Lang::Markdown,
        "html" | "htm" | "xhtml" | "xml" | "svg" | "xaml" | "csproj" | "vcxproj" | "props" | "config" | "plist" | "vue" | "svelte"
        | "xsd" | "xsl" | "xslt" | "resx" | "wxs" | "nuspec" | "targets" | "manifest" | "rss" | "atom" | "kml" | "gpx" | "wsdl"
        | "fsproj" | "vbproj" | "sqlproj" | "ruleset" | "xlf" | "edmx" => Lang::Html,
        "css" | "scss" | "less" => Lang::Css,
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" => Lang::Js,
        "yml" | "yaml" | "clang-format" => Lang::Yaml,
        "toml" => Lang::Toml,
        "ini" | "cfg" | "conf" | "cnf" | "properties" | "inf" | "reg" | "env" | "desktop" | "service" | "editorconfig" | "gitconfig"
        | "gitmodules" | "npmrc" | "url" => Lang::Ini,
        "ps1" | "psm1" | "psd1" => Lang::PowerShell,
        "bat" | "cmd" => Lang::Batch,
        "py" | "pyw" | "pyi" => Lang::Python,
        "log" => Lang::Log,
        _ => match name.as_str() {
            "cargo.lock" | "pipfile" | "poetry.lock" | "uv.lock" => Lang::Toml,
            _ if name.starts_with(".env") => Lang::Ini,
            _ if name.contains(".log.") => Lang::Log, // rotated: app.log.1
            _ => Lang::Plain,
        },
    }
}

/// How a markup tab is laid out by Format document: `Some(false)` HTML, `Some(true)` XML (SVG, XAML,
/// project files...), `None` for templates (Vue, Svelte) whose markup isn't plain HTML.
pub fn markup(i: usize) -> Option<bool> {
    let d = &app().docs[i];
    let name = file_name(&d.path).to_ascii_lowercase();
    match name.rsplit_once('.').map_or("", |(_, e)| e) {
        "html" | "htm" | "xhtml" => Some(false),
        "vue" | "svelte" => None,
        "" => Some(doc_text(i).is_some_and(|t| {
            let s = t.s();
            String::from_utf16_lossy(&s[..s.len().min(64)]).trim_start_matches('\u{feff}').trim_start().starts_with("<?xml")
        })),
        _ => Some(true),
    }
}

/// Where a position is in HTML, read with the same look-back the colours use.
#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Where {
    Text,
    Tag,
    Comment,
    /// the text of a script or style
    Raw,
}

pub fn html_where(s: &[u16], pos: usize) -> Where {
    let pos = pos.min(s.len());
    let ls = line_start(s, pos, LONG_LINE);
    let from = line_start(s, ls.saturating_sub(LOOKBACK), 4096);
    let mut st = 0u32;
    lex(Lang::Html, s, from, pos, &mut st, &mut |_, _, _| {});
    if sub(st) != 0 {
        Where::Raw
    } else {
        match mode(st) {
            M_HCOMMENT => Where::Comment,
            M_TAG => Where::Tag,
            _ => Where::Text,
        }
    }
}

/// Guess the language of a text from its first characters (src/detect.rs).
pub fn sniff(s: &[u16]) -> Lang {
    lang_at(crate::detect::detect(s, 0) as usize).unwrap_or(Lang::Plain)
}

/// The place of a language in Format > Syntax, counted from 1 (0 for plain text): what `lang_at` takes.
pub fn place_of(l: Lang) -> u8 {
    match l {
        Lang::Plain => 0,
        Lang::Code(i) => (LANGS.len() + 1 + i as usize) as u8,
        _ => LANGS.iter().position(|x| x.0 == l).map_or(0, |i| i as u8 + 1),
    }
}

/// Was the language of this tab worked out from its text (not chosen, not said by its name)?
pub fn guessed(i: usize) -> bool {
    let d = &app().docs[i];
    d.lang == 0 && (d.path.is_empty() || from_path(&d.path) == Lang::Plain)
}

/// The effective language of a tab: the user's choice, else the file extension, else a guess.
pub fn lang_of(i: usize) -> Lang {
    let d = &app().docs[i];
    if d.page.is_some() {
        return Lang::Plain;
    }
    if d.lang > 0 {
        return lang_at(d.lang as usize).unwrap_or(Lang::Plain);
    }
    if !d.path.is_empty() {
        let l = from_path(&d.path);
        if l != Lang::Plain {
            return l;
        }
    }
    // a guess: worked out again only when the characters it was made from have changed
    let Some(t) = doc_text(i) else { return Lang::Plain };
    let s = t.s();
    let key = crate::detect::key(s);
    let d = &mut app().docs[i];
    if d.guess_key != key {
        let was = d.guess;
        d.guess = crate::detect::detect(s, was);
        d.guess_key = key;
        if d.guess != was {
            // every line on screen is coloured anew, at once, and the status bar names the language
            crate::paint::language_changed(i);
        }
    }
    lang_at(d.guess as usize).unwrap_or(Lang::Plain)
}

// ---- tokens and colours -----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum T {
    Key,
    Str,
    Num,
    Kw,
    Comment,
    Punct,
    Func,
    Tag,
    Attr,
    Heading,
    Emph,
    Code,
    Link,
    Marker,
    /// An error, in a log.
    Bad,
    /// A warning, in a log.
    Warn,
}

fn colour(t: T, dark: bool) -> COLORREF {
    // COLORREF is 0x00BBGGRR
    if dark {
        match t {
            T::Key | T::Attr => 0xFEDC9C,
            T::Str | T::Code => 0x7891CE,
            T::Num => 0xA8CEB5,
            T::Kw => 0xD69C56,
            T::Comment => 0x55996A,
            T::Punct | T::Marker => 0x9A9A9A,
            T::Func => 0xAADCDC,
            T::Tag => 0xD69C56,
            T::Heading => 0xFFC14F,
            T::Emph => 0xC086C5,
            T::Link => 0xFF9437,
            T::Bad => 0x4747F4,
            T::Warn => 0x50AADC,
        }
    } else {
        match t {
            T::Key | T::Attr => 0xA55104,
            T::Str | T::Code => 0x1515A3,
            T::Num => 0x588609,
            T::Kw => 0xFF0000,
            T::Comment => 0x008000,
            T::Punct | T::Marker => 0x707070,
            T::Func => 0x265E79,
            T::Tag => 0x000080,
            T::Heading => 0x9F3D00,
            T::Emph => 0xDB00AF,
            T::Link => 0xB16A00,
            T::Bad => 0x2020C8,
            T::Warn => 0x0068A8,
        }
    }
}

// ---- lexer state ------------------------------------------------------------------------------------
// bits 0-7: mode, 8-9: embedded language in HTML (1 css, 2 js), 10-11: pending embedded language
// (set by an opening <style>/<script> tag until its '>'), 16-23: CSS brace depth.

pub(crate) const M_NORMAL: u32 = 0;
const M_BLOCK: u32 = 1;
const M_TEMPLATE: u32 = 2;
const M_FENCE: u32 = 3;
const M_TAG: u32 = 4;
const M_HCOMMENT: u32 = 5;

pub(crate) fn mode(st: u32) -> u32 {
    st & 0xFF
}
pub(crate) fn set_mode(st: &mut u32, m: u32) {
    *st = (*st & !0xFF) | m;
}
fn sub(st: u32) -> u32 {
    (st >> 8) & 3
}
fn set_sub(st: &mut u32, v: u32) {
    *st = (*st & !(3 << 8)) | (v << 8);
}
fn pending(st: u32) -> u32 {
    (st >> 10) & 3
}
fn set_pending(st: &mut u32, v: u32) {
    *st = (*st & !(3 << 10)) | (v << 10);
}
pub(crate) fn depth(st: u32) -> u32 {
    (st >> 16) & 0xFF
}
pub(crate) fn set_depth(st: &mut u32, v: u32) {
    *st = (*st & !(0xFF << 16)) | (v.min(255) << 16);
}

const CR: u16 = 13;
const LF: u16 = 10;

pub(crate) fn is_eol(c: u16) -> bool {
    c == CR || c == LF
}
pub(crate) fn is_space(c: u16) -> bool {
    c == b' ' as u16 || c == b'\t' as u16
}
pub(crate) fn is_digit(c: u16) -> bool {
    (b'0' as u16..=b'9' as u16).contains(&c)
}
pub(crate) fn is_alpha(c: u16) -> bool {
    (b'a' as u16..=b'z' as u16).contains(&c) || (b'A' as u16..=b'Z' as u16).contains(&c) || c == b'_' as u16 || c >= 0x80
}
pub(crate) fn is_ident(c: u16) -> bool {
    is_alpha(c) || is_digit(c)
}
pub(crate) fn ch(s: &[u16], i: usize) -> u16 {
    s.get(i).copied().unwrap_or(0)
}
/// ASCII prefix match, case-insensitive.
pub(crate) fn at_ci(s: &[u16], i: usize, pat: &str) -> bool {
    pat.bytes().enumerate().all(|(k, b)| s.get(i + k).is_some_and(|&c| c < 128 && (c as u8).eq_ignore_ascii_case(&b)))
}
pub(crate) fn at(s: &[u16], i: usize, pat: &str) -> bool {
    pat.bytes().enumerate().all(|(k, b)| s.get(i + k) == Some(&(b as u16)))
}
pub(crate) fn eol_from(s: &[u16], i: usize, end: usize) -> usize {
    if i >= end {
        return i;
    }
    s[i..end].iter().position(|&c| is_eol(c)).map_or(end, |p| i + p)
}
pub(crate) fn find(s: &[u16], i: usize, end: usize, pat: &str) -> Option<usize> {
    (i..end).find(|&k| at(s, k, pat))
}
pub(crate) fn next_nonspace(s: &[u16], mut i: usize, end: usize) -> u16 {
    while i < end && is_space(s[i]) {
        i += 1;
    }
    if i < end { s[i] } else { 0 }
}

// ---- keywords -----------------------------------------------------------------------------------------

const SQL_KW: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "AUTO_INCREMENT",
    "AUTOINCREMENT",
    "BEGIN",
    "BETWEEN",
    "BIGINT",
    "BINARY",
    "BLOB",
    "BOOLEAN",
    "BOTH",
    "BY",
    "CASCADE",
    "CASE",
    "CAST",
    "CHAR",
    "CHECK",
    "COLLATE",
    "COLUMN",
    "COMMIT",
    "CONFLICT",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CURRENT_DATE",
    "CURRENT_TIMESTAMP",
    "DATABASE",
    "DATE",
    "DATETIME",
    "DECIMAL",
    "DECLARE",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DISTINCT",
    "DO",
    "DOUBLE",
    "DROP",
    "ELSE",
    "END",
    "ENUM",
    "ESCAPE",
    "EXCEPT",
    "EXEC",
    "EXISTS",
    "EXPLAIN",
    "FALSE",
    "FETCH",
    "FLOAT",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "FUNCTION",
    "GO",
    "GRANT",
    "GROUP",
    "HAVING",
    "IF",
    "IGNORE",
    "ILIKE",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INT",
    "INTEGER",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "IS",
    "JOIN",
    "JSON",
    "JSONB",
    "KEY",
    "LATERAL",
    "LEFT",
    "LIKE",
    "LIMIT",
    "MERGE",
    "NATURAL",
    "NOT",
    "NOTHING",
    "NULL",
    "NUMERIC",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PARTITION",
    "PRIMARY",
    "PROCEDURE",
    "REAL",
    "RECURSIVE",
    "REFERENCES",
    "RENAME",
    "REPLACE",
    "RETURN",
    "RETURNING",
    "RETURNS",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROW",
    "ROWS",
    "SCHEMA",
    "SELECT",
    "SERIAL",
    "SET",
    "SMALLINT",
    "TABLE",
    "TEMP",
    "TEMPORARY",
    "TEXT",
    "THEN",
    "TIME",
    "TIMESTAMP",
    "TO",
    "TOP",
    "TRANSACTION",
    "TRIGGER",
    "TRUE",
    "TRUNCATE",
    "UNION",
    "UNIQUE",
    "UNSIGNED",
    "UPDATE",
    "UPSERT",
    "USING",
    "UUID",
    "VALUES",
    "VARCHAR",
    "VIEW",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
    "WITHOUT",
];

const JS_KW: &[&str] = &[
    "abstract",
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "constructor",
    "continue",
    "debugger",
    "declare",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "get",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "keyof",
    "let",
    "namespace",
    "new",
    "null",
    "of",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "satisfies",
    "set",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

pub fn is_sql_keyword(w: &[u16]) -> bool {
    word_in(w, SQL_KW, true)
}

pub(crate) fn word_in(s: &[u16], list: &[&str], ci: bool) -> bool {
    if s.len() > 24 || s.iter().any(|&c| c >= 128) {
        return false;
    }
    let mut b = [0u8; 24];
    for (k, &c) in s.iter().enumerate() {
        b[k] = if ci { (c as u8).to_ascii_uppercase() } else { c as u8 };
    }
    let w = &b[..s.len()];
    list.iter().any(|k| k.as_bytes() == w)
}

// ---- C-like lexer: JSON, SQL, CSS, JavaScript -------------------------------------------------------

/// Lex `s[i..end)`. In HTML, `stop` ends the embedded language at `</style` or `</script`; the return
/// value is where lexing stopped.
fn clike(
    lang: Lang,
    s: &[u16],
    mut i: usize,
    end: usize,
    st: &mut u32,
    stop: Option<&str>,
    emit: &mut dyn FnMut(usize, usize, T),
) -> usize {
    // resume a construct that began on an earlier line
    match mode(*st) {
        M_BLOCK => {
            let j = find(s, i, end, "*/").map(|j| j + 2);
            emit(i, j.unwrap_or(end), T::Comment);
            match j {
                Some(j) => {
                    i = j;
                    set_mode(st, M_NORMAL);
                }
                None => return end,
            }
        }
        M_TEMPLATE => {
            let (j, closed) = scan_string(s, i, end, b'`' as u16, true, true);
            emit(i, j, T::Str);
            i = j;
            if closed {
                set_mode(st, M_NORMAL);
            } else {
                return end;
            }
        }
        _ => {}
    }
    while i < end {
        let c = s[i];
        if let Some(stop) = stop
            && c == b'<' as u16
            && at_ci(s, i, stop)
        {
            return i;
        }
        let c8 = if c < 128 { c as u8 } else { 0xFF };
        match c8 {
            b' ' | b'\t' | 13 | 10 => i += 1,
            b'/' if ch(s, i + 1) == b'*' as u16 => {
                let j = find(s, i + 2, end, "*/").map(|j| j + 2);
                emit(i, j.unwrap_or(end), T::Comment);
                match j {
                    Some(j) => i = j,
                    None => {
                        set_mode(st, M_BLOCK);
                        return end;
                    }
                }
            }
            b'/' if ch(s, i + 1) == b'/' as u16 && matches!(lang, Lang::Js | Lang::Json | Lang::Jsonl) => {
                let j = eol_from(s, i, end);
                emit(i, j, T::Comment);
                i = j;
            }
            b'-' if lang == Lang::Sql && ch(s, i + 1) == b'-' as u16 => {
                let j = eol_from(s, i, end);
                emit(i, j, T::Comment);
                i = j;
            }
            b'#' if lang == Lang::Sql => {
                let j = eol_from(s, i, end);
                emit(i, j, T::Comment);
                i = j;
            }
            b'"' | b'\'' | b'`' => {
                let quote_ok = match lang {
                    Lang::Js => true,
                    Lang::Css => c8 != b'`',
                    Lang::Json | Lang::Jsonl => c8 == b'"',
                    Lang::Sql => true,
                    _ => false,
                };
                if !quote_ok {
                    i += 1;
                    continue;
                }
                let template = lang == Lang::Js && c8 == b'`';
                let (j, closed) = scan_string(s, i + 1, end, c, lang != Lang::Sql, template);
                let t = match lang {
                    Lang::Json | Lang::Jsonl if next_nonspace(s, j, end) == b':' as u16 => T::Key,
                    Lang::Sql if c8 != b'\'' => T::Key,
                    _ => T::Str,
                };
                emit(i, j, t);
                if template && !closed {
                    set_mode(st, M_TEMPLATE);
                    return end;
                }
                i = j;
            }
            b'0'..=b'9' => {
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || s[j] == b'.' as u16 || (lang == Lang::Css && s[j] == b'%' as u16)) {
                    if matches!(s[j], 0x65 | 0x45) && matches!(ch(s, j + 1), 0x2B | 0x2D) && lang != Lang::Css {
                        j += 1; // exponent sign
                    }
                    j += 1;
                }
                emit(i, j, T::Num);
                i = j;
            }
            b'-' if matches!(lang, Lang::Json | Lang::Jsonl) && is_digit(ch(s, i + 1)) => {
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || matches!(s[j], 0x2E | 0x2B | 0x2D)) {
                    j += 1;
                }
                emit(i, j, T::Num);
                i = j;
            }
            b'#' if lang == Lang::Css => {
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || s[j] == b'-' as u16) {
                    j += 1;
                }
                emit(i, j, if depth(*st) > 0 { T::Num } else { T::Tag });
                i = j;
            }
            b'@' if lang == Lang::Css => {
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || s[j] == b'-' as u16) {
                    j += 1;
                }
                emit(i, j, T::Kw);
                i = j;
            }
            b'@' | b'$' | b':' if lang == Lang::Sql && is_alpha(ch(s, i + 1)) => {
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || s[j] == b'@' as u16) {
                    j += 1;
                }
                emit(i, j, T::Func);
                i = j;
            }
            b'.' if lang == Lang::Css && depth(*st) == 0 && is_alpha(ch(s, i + 1)) => {
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || s[j] == b'-' as u16) {
                    j += 1;
                }
                emit(i, j, T::Tag);
                i = j;
            }
            b':' if lang == Lang::Css && depth(*st) == 0 => {
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || s[j] == b'-' as u16 || s[j] == b':' as u16) {
                    j += 1;
                }
                emit(i, j, T::Func);
                i = j;
            }
            b'{' | b'}' | b'[' | b']' | b'(' | b')' | b':' | b';' | b',' | b'.' | b'=' | b'<' | b'>' | b'+' | b'*' | b'!' | b'?' | b'&'
            | b'|' | b'%' | b'^' | b'~' | b'-' | b'/' => {
                if lang == Lang::Css {
                    if c8 == b'{' {
                        set_depth(st, depth(*st) + 1);
                    } else if c8 == b'}' {
                        set_depth(st, depth(*st).saturating_sub(1));
                    } else if c8 == b'!' && at_ci(s, i, "!important") {
                        emit(i, i + 10, T::Kw);
                        i += 10;
                        continue;
                    }
                }
                emit(i, i + 1, T::Punct);
                i += 1;
            }
            _ if is_alpha(c) || (c8 == b'$' && lang == Lang::Js) || (c8 == b'-' && lang == Lang::Css) => {
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || (s[j] == b'$' as u16 && lang == Lang::Js) || (s[j] == b'-' as u16 && lang == Lang::Css))
                {
                    j += 1;
                }
                let w = &s[i..j];
                let call = next_nonspace(s, j, end) == b'(' as u16;
                let t = match lang {
                    Lang::Json | Lang::Jsonl => word_in(w, &["true", "false", "null"], false).then_some(T::Kw),
                    Lang::Sql if word_in(w, SQL_KW, true) => Some(T::Kw),
                    Lang::Js if word_in(w, JS_KW, false) => Some(T::Kw),
                    Lang::Sql | Lang::Js if call => Some(T::Func),
                    Lang::Js if is_upper(w[0]) => Some(T::Tag),
                    Lang::Css if depth(*st) == 0 => Some(T::Tag),
                    Lang::Css if next_nonspace(s, j, end) == b':' as u16 && css_prop_start(s, i) => Some(T::Key),
                    Lang::Css if call => Some(T::Func),
                    _ => None,
                };
                if let Some(t) = t {
                    emit(i, j, t);
                }
                i = j;
            }
            _ => i += 1,
        }
    }
    end
}

pub(crate) fn is_upper(c: u16) -> bool {
    (b'A' as u16..=b'Z' as u16).contains(&c)
}

/// Is the word at `i` the first thing in a CSS declaration (after `{`, `;` or a line start)?
fn css_prop_start(s: &[u16], i: usize) -> bool {
    let mut k = i;
    while k > 0 {
        k -= 1;
        let c = s[k];
        if is_space(c) {
            continue;
        }
        return matches!(c, 0x7B | 0x3B | 13 | 10);
    }
    true
}

/// Scan a string body starting after the opening quote. Returns (end, closed).
pub(crate) fn scan_string(s: &[u16], mut j: usize, end: usize, q: u16, backslash: bool, multiline: bool) -> (usize, bool) {
    while j < end {
        let c = s[j];
        if c == q {
            if !backslash && ch(s, j + 1) == q {
                j += 2; // SQL '' escape
                continue;
            }
            return (j + 1, true);
        }
        if is_eol(c) && !multiline {
            return (j, true);
        }
        if backslash && c == b'\\' as u16 {
            j += 1;
        }
        j += 1;
    }
    (end.min(s.len()), false)
}

// ---- HTML ----------------------------------------------------------------------------------------------

fn html(s: &[u16], mut i: usize, end: usize, st: &mut u32, emit: &mut dyn FnMut(usize, usize, T)) {
    while i < end {
        // inside <style> or <script>
        match sub(*st) {
            1 | 2 => {
                let (lang, stop) = if sub(*st) == 1 { (Lang::Css, "</style") } else { (Lang::Js, "</script") };
                i = clike(lang, s, i, end, st, Some(stop), emit);
                if i >= end {
                    return;
                }
                set_sub(st, 0);
                set_mode(st, M_NORMAL);
                set_depth(st, 0);
                continue;
            }
            _ => {}
        }
        match mode(*st) {
            M_HCOMMENT => {
                let j = find(s, i, end, "-->").map(|j| j + 3);
                emit(i, j.unwrap_or(end), T::Comment);
                match j {
                    Some(j) => {
                        i = j;
                        set_mode(st, M_NORMAL);
                    }
                    None => return,
                }
            }
            M_TAG => {
                let c = s[i];
                if is_space(c) || is_eol(c) {
                    i += 1;
                } else if c == b'>' as u16 || (c == b'/' as u16 && ch(s, i + 1) == b'>' as u16) {
                    let n = if c == b'>' as u16 { 1 } else { 2 };
                    emit(i, i + n, T::Punct);
                    i += n;
                    set_mode(st, M_NORMAL);
                    if n == 1 && pending(*st) != 0 {
                        set_sub(st, pending(*st));
                    }
                    set_pending(st, 0);
                } else if c == b'"' as u16 || c == b'\'' as u16 {
                    let (j, _) = scan_string(s, i + 1, end, c, false, false);
                    emit(i, j, T::Str);
                    i = j;
                } else if c == b'=' as u16 {
                    emit(i, i + 1, T::Punct);
                    i += 1;
                } else {
                    let mut j = i + 1;
                    while j < end && !is_space(s[j]) && !is_eol(s[j]) && !matches!(s[j], 0x3D | 0x3E | 0x2F | 0x22 | 0x27) {
                        j += 1;
                    }
                    emit(i, j, T::Attr);
                    i = j;
                }
            }
            _ => {
                let c = s[i];
                if c == b'<' as u16 {
                    if at(s, i, "<!--") {
                        set_mode(st, M_HCOMMENT);
                        continue;
                    }
                    if ch(s, i + 1) == b'!' as u16 || ch(s, i + 1) == b'?' as u16 {
                        let j = find(s, i, end, ">").map_or(end, |j| j + 1);
                        emit(i, j, T::Marker);
                        i = j;
                        continue;
                    }
                    let close = ch(s, i + 1) == b'/' as u16;
                    let ns = i + 1 + close as usize;
                    if !is_alpha(ch(s, ns)) {
                        i += 1;
                        continue;
                    }
                    let mut j = ns;
                    while j < end && (is_ident(s[j]) || matches!(s[j], 0x2D | 0x3A | 0x2E)) {
                        j += 1;
                    }
                    emit(i, ns, T::Punct);
                    emit(ns, j, T::Tag);
                    if !close {
                        if at_ci(s, ns, "style") && j - ns == 5 {
                            set_pending(st, 1);
                        } else if at_ci(s, ns, "script") && j - ns == 6 {
                            set_pending(st, 2);
                        }
                    }
                    set_mode(st, M_TAG);
                    i = j;
                } else if c == b'&' as u16 {
                    let mut j = i + 1;
                    while j < end && j - i < 12 && (is_ident(s[j]) || s[j] == b'#' as u16) {
                        j += 1;
                    }
                    if ch(s, j) == b';' as u16 {
                        emit(i, j + 1, T::Kw);
                        i = j + 1;
                    } else {
                        i += 1;
                    }
                } else {
                    i += 1;
                }
            }
        }
    }
}

// ---- Markdown (editor colouring) --------------------------------------------------------------------

fn fence_at(s: &[u16], i: usize, end: usize) -> Option<(u16, usize)> {
    let mut k = i;
    while k < end && k - i < 3 && s[k] == b' ' as u16 {
        k += 1;
    }
    let c = ch(s, k);
    if c != b'`' as u16 && c != b'~' as u16 {
        return None;
    }
    let n = s[k..end].iter().take_while(|&&x| x == c).count();
    (n >= 3).then_some((c, n))
}

fn markdown(s: &[u16], mut i: usize, end: usize, st: &mut u32, emit: &mut dyn FnMut(usize, usize, T)) {
    while i < end {
        let le = eol_from(s, i, end);
        if mode(*st) == M_FENCE {
            if fence_at(s, i, le).is_some() {
                emit(i, le, T::Marker);
                set_mode(st, M_NORMAL);
            } else {
                emit(i, le, T::Code);
            }
        } else if fence_at(s, i, le).is_some() {
            emit(i, le, T::Marker);
            set_mode(st, M_FENCE);
        } else {
            md_line(s, i, le, emit);
        }
        i = le;
        while i < end && is_eol(s[i]) {
            i += 1;
        }
    }
}

fn md_line(s: &[u16], i: usize, le: usize, emit: &mut dyn FnMut(usize, usize, T)) {
    let mut k = i;
    while k < le && is_space(s[k]) {
        k += 1;
    }
    if k >= le {
        return;
    }
    let c = s[k];
    // heading
    if c == b'#' as u16 {
        let n = s[k..le].iter().take_while(|&&x| x == b'#' as u16).count();
        if n <= 6 && (k + n == le || is_space(ch(s, k + n))) {
            emit(k, le, T::Heading);
            return;
        }
    }
    // horizontal rule / setext underline
    if matches!(c, 0x2D | 0x2A | 0x5F | 0x3D) {
        let only = s[k..le].iter().all(|&x| x == c || is_space(x));
        if only && s[k..le].iter().filter(|&&x| x == c).count() >= 3 {
            emit(k, le, T::Marker);
            return;
        }
    }
    // blockquote
    if c == b'>' as u16 {
        let mut j = k;
        while j < le && (s[j] == b'>' as u16 || is_space(s[j])) {
            j += 1;
        }
        emit(k, j, T::Marker);
        md_inline(s, j, le, emit);
        return;
    }
    // list item
    let mut j = k;
    if matches!(c, 0x2D | 0x2A | 0x2B) && is_space(ch(s, k + 1)) {
        j = k + 1;
    } else if is_digit(c) {
        let mut d = k;
        while d < le && is_digit(s[d]) && d - k < 9 {
            d += 1;
        }
        if matches!(ch(s, d), 0x2E | 0x29) && (d + 1 == le || is_space(ch(s, d + 1))) {
            j = d + 1;
        }
    }
    if j > k {
        emit(k, j, T::Marker);
        let mut t = j;
        while t < le && is_space(s[t]) {
            t += 1;
        }
        if at(s, t, "[ ]") || at_ci(s, t, "[x]") {
            emit(t, t + 3, T::Marker);
            t += 3;
        }
        md_inline(s, t, le, emit);
        return;
    }
    // table row
    if c == b'|' as u16 {
        let sep = s[k..le].iter().all(|&x| matches!(x, 0x7C | 0x2D | 0x3A | 0x20 | 0x09));
        if sep {
            emit(k, le, T::Marker);
            return;
        }
    }
    md_inline(s, k, le, emit);
}

fn md_inline(s: &[u16], mut i: usize, le: usize, emit: &mut dyn FnMut(usize, usize, T)) {
    while i < le {
        let c = s[i];
        match c {
            0x5C => i += 2, // backslash escape
            0x60 => {
                // `code`
                let n = s[i..le].iter().take_while(|&&x| x == 0x60).count();
                let mut j = i + n;
                let mut close = None;
                while j < le {
                    if s[j] == 0x60 {
                        let m = s[j..le].iter().take_while(|&&x| x == 0x60).count();
                        if m == n {
                            close = Some(j + m);
                            break;
                        }
                        j += m;
                    } else {
                        j += 1;
                    }
                }
                match close {
                    Some(e) => {
                        emit(i, e, T::Code);
                        i = e;
                    }
                    None => i += n,
                }
            }
            0x2A | 0x5F | 0x7E => {
                // *em*, **strong**, _em_, ~~strike~~
                let n = s[i..le].iter().take_while(|&&x| x == c).count().min(3);
                let intraword = c == 0x5F && i > 0 && is_ident(s[i - 1]);
                let opener_ok = !intraword && i + n < le && !is_space(s[i + n]) && (c != 0x7E || n == 2);
                let close = if opener_ok { find_delim(s, i + n, le, c, n) } else { None };
                match close {
                    Some(e) => {
                        emit(i, e + n, if c == 0x7E { T::Marker } else { T::Emph });
                        i = e + n;
                    }
                    None => i += n,
                }
            }
            0x21 | 0x5B => {
                // [text](url) or ![alt](url)
                let b = if c == 0x21 { i + 1 } else { i };
                if ch(s, b) != 0x5B {
                    i += 1;
                    continue;
                }
                if let Some(close) = (b + 1..le).find(|&k| s[k] == 0x5D)
                    && ch(s, close + 1) == 0x28
                    && let Some(pe) = (close + 2..le).find(|&k| s[k] == 0x29)
                {
                    emit(i, close + 1, T::Link);
                    emit(close + 1, pe + 1, T::Marker);
                    i = pe + 1;
                    continue;
                }
                i += 1;
            }
            0x3C if at_ci(s, i + 1, "http") => {
                let e = (i..le).find(|&k| s[k] == 0x3E).map_or(le, |k| k + 1);
                emit(i, e, T::Link);
                i = e;
            }
            0x68 | 0x48 if (at_ci(s, i, "https://") || at_ci(s, i, "http://")) && (i == 0 || !is_ident(s[i - 1])) => {
                let e = (i..le).find(|&k| is_space(s[k]) || matches!(s[k], 0x29 | 0x3E | 0x22)).unwrap_or(le);
                emit(i, e, T::Link);
                i = e;
            }
            _ => i += 1,
        }
    }
}

fn find_delim(s: &[u16], from: usize, le: usize, c: u16, n: usize) -> Option<usize> {
    let mut k = from;
    while k + n <= le {
        if s[k] == 0x5C {
            k += 2;
            continue;
        }
        if s[k..k + n].iter().all(|&x| x == c) && !is_space(s[k - 1]) && ch(s, k + n) != c {
            if c == 0x5F && is_ident(ch(s, k + n)) {
                k += 1;
                continue;
            }
            return Some(k);
        }
        k += 1;
    }
    None
}

// ---- entry points -----------------------------------------------------------------------------------

/// Lex `s[from..to)` starting in state `st` (which is updated).
pub fn lex(lang: Lang, s: &[u16], from: usize, to: usize, st: &mut u32, emit: &mut dyn FnMut(usize, usize, T)) {
    let to = to.min(s.len());
    if from >= to {
        return;
    }
    match lang {
        Lang::Plain => {}
        Lang::Markdown => markdown(s, from, to, st, emit),
        Lang::Html => html(s, from, to, st, emit),
        Lang::Yaml => crate::langs::yaml(s, from, to, st, emit),
        Lang::Toml => crate::langs::toml(s, from, to, st, emit),
        Lang::Ini => crate::langs::ini(s, from, to, emit),
        Lang::PowerShell => crate::langs::powershell(s, from, to, st, emit),
        Lang::Batch => crate::langs::batch(s, from, to, emit),
        Lang::Python => crate::langs::python(s, from, to, st, emit),
        Lang::Log => crate::langs::log(s, from, to, emit),
        Lang::Code(i) => crate::code::colour(&crate::code::PROFILES[i as usize], s, from, to, st, emit),
        _ => {
            clike(lang, s, from, to, st, None, emit);
        }
    }
}

/// How far back to look for the state at the top of the screen.
const LOOKBACK: usize = 256 * 1024;
/// How far back along one long line to look for its start (minified files, JSON Lines records).
/// Lexing runs at about 500 characters a microsecond, so this is ~8 ms in the worst case.
const LONG_LINE: usize = 4_000_000;
/// How much of a long line after the top of the screen is coloured.
const SCREEN_SPAN: usize = 200_000;

fn line_start(s: &[u16], mut i: usize, limit: usize) -> usize {
    let stop = i.saturating_sub(limit);
    while i > stop && !is_eol(s[i - 1]) {
        i -= 1;
    }
    i
}

/// Colour the editor rows that meet client y in [y0, y1), drawing into `dc` (in the control's own
/// client coordinates) over what the control painted there. `paint::compose` calls it off screen.
pub fn paint(dc: HDC, y0: i32, y1: i32) {
    let a = app();
    if a.docs.is_empty() || a.edit.is_null() {
        return;
    }
    let lang = lang_of(a.cur);
    if lang == Lang::Plain {
        return;
    }
    let h = a.edit;
    unsafe {
        let first = sm(h, EM_GETFIRSTVISIBLELINE, 0, 0) as usize;
        let mut fr: RECT = zeroed();
        sm(h, EM_GETRECT, 0, &mut fr as *mut RECT as isize);
        let line_h = a.line_h.max(1);
        // the screen rows wanted: r0 is the first, `rows` of them
        let screen = ((fr.bottom - fr.top) / line_h) as usize + 2;
        let r0 = ((y0 - fr.top).max(0) / line_h) as usize;
        let r1 = ((((y1 - fr.top).max(0) + line_h - 1) / line_h) as usize).min(screen);
        if r0 >= r1 {
            return;
        }
        let rows = r1 - r0;
        let vstart = sm(h, EM_LINEINDEX, first + r0, 0);
        if vstart < 0 {
            return;
        }
        let vstart = vstart as usize;
        // visual line starts (word wrap makes these differ from logical lines)
        let mut vl: Vec<usize> = Vec::with_capacity(rows + 1);
        for k in 0..=rows {
            let x = sm(h, EM_LINEINDEX, first + r0 + k, 0);
            if x < 0 {
                break;
            }
            vl.push(x as usize);
        }

        let mut runs: Vec<(usize, usize, T)> = Vec::new();
        {
            let t = Text::get(h);
            let s = t.s();
            if vstart > s.len() {
                return;
            }
            let vend = if vl.len() > rows { vl[rows] } else { s.len() }.min(s.len());
            // lex on to the bottom of the screen even when fewer rows are wanted: whether a string is
            // a key can depend on a ':' further on, and every part of the screen must agree
            let send = sm(h, EM_LINEINDEX, first + screen, 0);
            let send = if send < 0 { s.len() } else { (send as usize).min(s.len()) }.max(vend);
            // learn the lexer state at the start of the first visible logical line
            let ls = line_start(s, vstart, LONG_LINE);
            let mut st = 0u32;
            let scan_from = line_start(s, ls.saturating_sub(LOOKBACK), 4096);
            lex(lang, s, scan_from, ls, &mut st, &mut |_, _, _| {});
            let to = send.min(vstart + SCREEN_SPAN);
            lex(lang, s, ls, to, &mut st, &mut |i, j, tk| {
                if j > vstart && i < vend && j > i {
                    runs.push((i.max(vstart), j.min(vend), tk));
                }
            });
        }
        if runs.is_empty() {
            return;
        }

        let (ss, se) = get_sel();
        let dark = a.dark;
        let p = pal();
        let of = SelectObject(dc, a.font as HGDIOBJ);
        IntersectClipRect(dc, fr.left, fr.top, fr.right, fr.bottom);
        SetBkMode(dc, OPAQUE as i32);
        SetBkColor(dc, p.editor);
        let t = Text::get(h);
        let s = t.s();
        // Where runs go. A character that starts a row (a wrap point, or the control's 1024-character
        // break of a long unwrapped line) also ends the row above, and EM_POSFROMCHAR reports it there:
        // such a character is placed from the one after it.
        let pos = |k: usize| {
            let pt = sm(h, EM_POSFROMCHAR, k, 0);
            (pt != -1).then_some(((pt & 0xFFFF) as i16 as i32, ((pt >> 16) & 0xFFFF) as i16 as i32))
        };
        let ext = |i: usize, j: usize| {
            let mut sz: SIZE = zeroed();
            if j > i {
                GetTextExtentPoint32W(dc, s[i..].as_ptr(), (j - i) as i32, &mut sz);
            }
            sz.cx
        };
        let x_at = |k: usize, want_y: i32| -> Option<i32> {
            let (x, y) = pos(k)?;
            if y == want_y {
                return Some(x);
            }
            let (x1, y1) = if k + 1 < s.len() { pos(k + 1)? } else { return None };
            (y1 == want_y).then(|| x1 - ext(k, k + 1))
        };
        // Asking the control costs a round trip per run, so on a row of plain ASCII only its first run
        // is placed that way and the rest follow by GDI advances, as the control lays them out. A tab
        // in between (tab stops) or any other character (font fallback, complex scripts) is left to the
        // control: those runs are placed by asking.
        let mut row = usize::MAX;
        let mut ascii = false;
        let mut want_y = 0;
        let mut walk: Option<(usize, i32)> = None; // (character, its x) the next run is measured from
        let mut past = false; // the rest of this row is right of the view
        let mut v = 0usize;
        for (i, j, tk) in runs {
            // split at visual line breaks, tabs, line ends and the selection
            let mut a0 = i;
            while a0 < j {
                while v + 1 < vl.len() && vl[v + 1] <= a0 {
                    v += 1;
                }
                let mut b = j;
                if v + 1 < vl.len() {
                    b = b.min(vl[v + 1]);
                }
                if let Some(k) = s[a0..b].iter().position(|&c| c == 9 || is_eol(c)) {
                    b = a0 + k;
                }
                if ss < se {
                    if a0 < ss {
                        b = b.min(ss);
                    } else if a0 < se {
                        // selected text keeps the control's own highlight: skip past it
                        a0 = se.min(j);
                        continue;
                    }
                }
                if b <= a0 {
                    a0 += 1;
                    continue;
                }
                if v != row {
                    row = v;
                    want_y = fr.top + (r0 + v) as i32 * line_h;
                    let rs = vl[v].min(s.len());
                    let re = if v + 1 < vl.len() {
                        vl[v + 1].min(s.len())
                    } else {
                        (rs..s.len().min(rs + 4096)).find(|&k| is_eol(s[k])).unwrap_or(s.len().min(rs + 4096))
                    };
                    ascii = s[rs.min(re)..re].iter().all(|&c| (0x20..0x7F).contains(&c) || c == 9 || is_eol(c));
                    walk = None;
                    past = false;
                }
                if !past {
                    let x = match walk {
                        Some((ci, cx)) if ascii && !s[ci..a0].contains(&9) => Some(cx + ext(ci, a0)),
                        _ => x_at(a0, want_y),
                    };
                    match x {
                        Some(x) if x > fr.right => past = true,
                        Some(x) => {
                            SetTextColor(dc, colour(tk, dark));
                            TextOutW(dc, x, want_y, s[a0..].as_ptr(), (b - a0) as i32);
                            walk = ascii.then(|| (b, x + ext(a0, b)));
                        }
                        None => walk = None,
                    }
                }
                a0 = b;
            }
        }
        drop(t);
        SelectObject(dc, of);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(lang: Lang, src: &str) -> Vec<(String, T)> {
        let s: Vec<u16> = src.encode_utf16().collect();
        let mut out = Vec::new();
        let mut st = 0;
        lex(lang, &s, 0, s.len(), &mut st, &mut |i, j, t| out.push((String::from_utf16_lossy(&s[i..j]), t)));
        out
    }
    fn has(v: &[(String, T)], s: &str, t: T) -> bool {
        v.iter().any(|(x, k)| x == s && *k == t)
    }

    #[test]
    fn json() {
        let v = toks(Lang::Json, r#"{"name": "x\"y", "n": -1.5e3, "ok": true, "z": null}"#);
        assert!(has(&v, "\"name\"", T::Key));
        assert!(has(&v, "\"x\\\"y\"", T::Str));
        assert!(has(&v, "-1.5e3", T::Num));
        assert!(has(&v, "true", T::Kw));
        assert!(has(&v, "null", T::Kw));
    }

    #[test]
    fn sql() {
        let v = toks(Lang::Sql, "select COUNT(*) from users where name = 'O''Brien' -- hi\n/* multi\nline */");
        assert!(has(&v, "select", T::Kw));
        assert!(has(&v, "COUNT", T::Func));
        assert!(has(&v, "'O''Brien'", T::Str));
        assert!(has(&v, "-- hi", T::Comment));
        assert!(has(&v, "/* multi\nline */", T::Comment));
    }

    #[test]
    fn block_comment_carries() {
        let s: Vec<u16> = "/* start\nmiddle\nend */ select".encode_utf16().collect();
        let mut st = 0;
        lex(Lang::Sql, &s, 0, 9, &mut st, &mut |_, _, _| {});
        assert_eq!(mode(st), M_BLOCK);
        let mut out = Vec::new();
        lex(Lang::Sql, &s, 9, s.len(), &mut st, &mut |i, j, t| out.push((String::from_utf16_lossy(&s[i..j]), t)));
        assert_eq!(out[0], ("middle\nend */".to_string(), T::Comment));
        assert!(has(&out, "select", T::Kw));
    }

    #[test]
    fn html_with_embedded() {
        let v = toks(Lang::Html, "<!-- c --><a href=\"x\">t</a><style>p { color: #fff; }</style><script>const x = `a`;</script>");
        assert!(has(&v, "<!-- c -->", T::Comment));
        assert!(has(&v, "a", T::Tag));
        assert!(has(&v, "href", T::Attr));
        assert!(has(&v, "\"x\"", T::Str));
        assert!(has(&v, "color", T::Key));
        assert!(has(&v, "#fff", T::Num));
        assert!(has(&v, "const", T::Kw));
        assert!(has(&v, "`a`", T::Str));
        assert!(has(&v, "script", T::Tag));
    }

    #[test]
    fn markdown_lines() {
        let v = toks(Lang::Markdown, "# Title\n- item with **bold** and `code`\n```rust\nlet x;\n```\n[link](http://a)");
        assert!(has(&v, "# Title", T::Heading));
        assert!(has(&v, "-", T::Marker));
        assert!(has(&v, "**bold**", T::Emph));
        assert!(has(&v, "`code`", T::Code));
        assert!(has(&v, "let x;", T::Code));
        assert!(has(&v, "[link]", T::Link));
    }

    #[test]
    fn detect() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(from_path(&w(r"C:\a\b.JSONL")), Lang::Jsonl);
        assert_eq!(from_path(&w("x.tsx")), Lang::Js);
        assert_eq!(sniff(&w("  {\"a\":1}")), Lang::Json);
        assert_eq!(sniff(&w("{\"a\":1}\n{\"a\":2}\n")), Lang::Jsonl);
        assert_eq!(sniff(&w("SELECT 1")), Lang::Sql);
        assert_eq!(sniff(&w("hello")), Lang::Plain);
        assert_eq!(from_path(&w(r"C:\a\docker-compose.YML")), Lang::Yaml);
        assert_eq!(from_path(&w("Cargo.lock")), Lang::Toml);
        assert_eq!(from_path(&w(".env.local")), Lang::Ini);
        assert_eq!(from_path(&w(".gitconfig")), Lang::Ini);
        assert_eq!(from_path(&w("build.cmd")), Lang::Batch);
        assert_eq!(from_path(&w("x.ps1")), Lang::PowerShell);
        assert_eq!(from_path(&w("app.log.3")), Lang::Log);
        assert_eq!(from_path(&w("a.resx")), Lang::Html);
        assert_eq!(sniff(&w("[core]\n\teditor = vim\n")), Lang::Ini);
        assert_eq!(sniff(&w("[package]\nname = \"x\"\n")), Lang::Toml);
        assert_eq!(sniff(&w("[1, 2]\n")), Lang::Json);
        assert_eq!(sniff(&w("[\n  {\"a\": 1}\n]")), Lang::Json);
        assert_eq!(sniff(&w("#!/usr/bin/env python3\nprint(1)")), Lang::Python);
        assert_eq!(sniff(&w("@ECHO OFF\r\ndir")), Lang::Batch);
        assert_eq!(sniff(&w("2024-05-01 12:30:45 INFO a\n2024-05-01 12:30:46 WARN b\n")), Lang::Log);
        assert_eq!(sniff(&w("2024-05-01 is the date")), Lang::Plain);
    }
}
