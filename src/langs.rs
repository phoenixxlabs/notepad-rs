//! Colouring for YAML, TOML, INI and other settings files, PowerShell, batch files, Python and logs.
//!
//! The same contract as the lexers in src/syntax.rs: `syntax::lex` hands each of these a range that
//! starts at the start of a line, and a state word that carries what one line can leave open for the
//! next (a triple-quoted string, a here-string, a block comment, a YAML block scalar). Tokens come out
//! in order and never overlap. Nothing is kept between calls.

use crate::syntax::{
    M_NORMAL, T, at, at_ci, ch, depth, eol_from, find, is_alpha, is_digit, is_eol, is_ident, is_space, is_upper, mode, next_nonspace,
    scan_string, set_depth, set_mode, word_in,
};

// modes 0-5 are src/syntax.rs's
const M_PY3D: u32 = 6; // Python """
const M_PY3S: u32 = 7; // Python '''
const M_PSBLOCK: u32 = 8; // PowerShell <# #>
const M_PSHERE_D: u32 = 9; // @" ... "@
const M_PSHERE_S: u32 = 10; // @' ... '@
const M_PS_DQ: u32 = 11; // "..." over several lines
const M_PS_SQ: u32 = 12; // '...' over several lines
const M_TOML3D: u32 = 13; // TOML """
const M_TOML3S: u32 = 14; // TOML '''
const M_YBLOCK: u32 = 15; // YAML block scalar; the indent of the node it belongs to is in the depth bits

type Emit<'a> = &'a mut dyn FnMut(usize, usize, T);

fn c8(c: u16) -> u8 {
    if c < 128 { c as u8 } else { 0xFF }
}

fn is(w: &[u16], lit: &str) -> bool {
    w.len() == lit.len() && at(w, 0, lit)
}

fn is_ci(w: &[u16], lit: &str) -> bool {
    w.len() == lit.len() && at_ci(w, 0, lit)
}

fn skip_eols(s: &[u16], mut i: usize, end: usize) -> usize {
    while i < end && is_eol(s[i]) {
        i += 1;
    }
    i
}

fn skip_spaces(s: &[u16], mut i: usize, end: usize) -> usize {
    while i < end && is_space(s[i]) {
        i += 1;
    }
    i
}

/// Is `i` the first thing on its line?
fn first_on_line(s: &[u16], i: usize) -> bool {
    let mut k = i;
    while k > 0 && is_space(s[k - 1]) {
        k -= 1;
    }
    k == 0 || is_eol(s[k - 1])
}

/// The end of a number that starts at `i`: digits, letters (hex, suffixes), `_`, a fraction and an
/// exponent. Stops before `..` (a range).
fn number(s: &[u16], i: usize, end: usize) -> usize {
    let hex = matches!(ch(s, i + 1), 0x78 | 0x58);
    let mut j = i + 1;
    while j < end && ((s[j] < 128 && is_ident(s[j])) || s[j] == b'.' as u16) {
        if s[j] == b'.' as u16 && !(is_digit(ch(s, j + 1)) && j + 1 < end) {
            break;
        }
        if !hex && matches!(s[j], 0x65 | 0x45) && matches!(ch(s, j + 1), 0x2B | 0x2D) && is_digit(ch(s, j + 2)) && j + 2 < end {
            j += 1; // the sign of an exponent
        }
        j += 1;
    }
    j
}

/// Is all of `w` one number? `12`, `-1.5`, `1e9`, `0x1F`, `1_000`.
fn plain_number(w: &[u16]) -> bool {
    let n = w.len();
    let c = |k: usize| w.get(k).copied().unwrap_or(0);
    let mut i = 0;
    if matches!(c(0), 0x2B | 0x2D) {
        i = 1;
    }
    if c(i) == b'0' as u16 && matches!(c(i + 1) | 0x20, 0x78 | 0x6F | 0x62) && n > i + 2 {
        return w[i + 2..].iter().all(|&x| x == b'_' as u16 || (x < 128 && (x as u8).is_ascii_hexdigit()));
    }
    if !is_digit(c(i)) && !(c(i) == b'.' as u16 && is_digit(c(i + 1))) {
        return false;
    }
    while i < n && (is_digit(w[i]) || w[i] == b'_' as u16) {
        i += 1;
    }
    if c(i) == b'.' as u16 {
        i += 1;
        while i < n && is_digit(w[i]) {
            i += 1;
        }
    }
    if i < n && c(i) | 0x20 == 0x65 {
        i += 1;
        if matches!(c(i), 0x2B | 0x2D) {
            i += 1;
        }
        let e = i;
        while i < n && is_digit(w[i]) {
            i += 1;
        }
        if i == e {
            return false;
        }
    }
    i == n
}

/// Where a triple-quoted string that is open at `j` ends: just after its closing quotes, if they come
/// before `end`.
fn triple_end(s: &[u16], mut j: usize, end: usize, q: u16, backslash: bool) -> Option<usize> {
    while j + 3 <= end {
        let c = s[j];
        if backslash && c == b'\\' as u16 {
            j += 2;
            continue;
        }
        if c == q && s[j + 1] == q && s[j + 2] == q {
            return Some(j + 3);
        }
        j += 1;
    }
    None
}

// ---- Python --------------------------------------------------------------------------------------------

const PY_KW: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "case", "class", "continue", "def", "del", "elif", "else",
    "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "match", "nonlocal", "not", "or", "pass", "raise",
    "return", "try", "while", "with", "yield",
];

/// A string whose text starts at `start` (a prefix such as `r` or `f` may come first) and whose quote
/// is at `q_at`. Gives where lexing goes on; that is `end` when the string stays open.
fn py_string(s: &[u16], start: usize, q_at: usize, end: usize, st: &mut u32, emit: Emit) -> usize {
    let q = s[q_at];
    if q_at + 2 < end && s[q_at + 1] == q && s[q_at + 2] == q {
        match triple_end(s, q_at + 3, end, q, true) {
            Some(j) => {
                emit(start, j, T::Str);
                j
            }
            None => {
                emit(start, end, T::Str);
                set_mode(st, if q == b'"' as u16 { M_PY3D } else { M_PY3S });
                end
            }
        }
    } else {
        let (j, _) = scan_string(s, q_at + 1, end, q, true, false);
        emit(start, j, T::Str);
        j
    }
}

pub fn python(s: &[u16], mut i: usize, end: usize, st: &mut u32, emit: Emit) {
    let m = mode(*st);
    if m == M_PY3D || m == M_PY3S {
        let q = if m == M_PY3D { b'"' } else { b'\'' } as u16;
        match triple_end(s, i, end, q, true) {
            Some(j) => {
                emit(i, j, T::Str);
                i = j;
                set_mode(st, M_NORMAL);
            }
            None => {
                emit(i, end, T::Str);
                return;
            }
        }
    }
    let mut after = 0u8; // the next word is a name being defined: 1 after `def`, 2 after `class`
    while i < end {
        let c = s[i];
        match c8(c) {
            b' ' | b'\t' | 13 | 10 => i += 1,
            b'#' => {
                let j = eol_from(s, i, end);
                emit(i, j, T::Comment);
                i = j;
            }
            b'"' | b'\'' => i = py_string(s, i, i, end, st, emit),
            b'0'..=b'9' => {
                let j = number(s, i, end);
                emit(i, j, T::Num);
                i = j;
            }
            b'.' if is_digit(ch(s, i + 1)) && i + 1 < end => {
                let j = number(s, i + 1, end);
                emit(i, j, T::Num);
                i = j;
            }
            b'@' if is_alpha(ch(s, i + 1)) && first_on_line(s, i) => {
                // a decorator
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || s[j] == b'.' as u16) {
                    j += 1;
                }
                emit(i, j, T::Func);
                i = j;
            }
            b'{' | b'}' | b'[' | b']' | b'(' | b')' | b':' | b';' | b',' | b'.' | b'=' | b'<' | b'>' | b'+' | b'*' | b'!' | b'&' | b'|'
            | b'%' | b'^' | b'~' | b'-' | b'/' | b'@' => {
                emit(i, i + 1, T::Punct);
                i += 1;
            }
            _ if is_alpha(c) => {
                let mut j = i + 1;
                while j < end && is_ident(s[j]) {
                    j += 1;
                }
                let w = &s[i..j];
                // r"..", b'..', f"..", rb"..": the letters belong to the string
                if j < end
                    && matches!(c8(s[j]), b'"' | b'\'')
                    && w.len() <= 2
                    && w.iter().all(|&x| matches!(c8(x) | 0x20, b'r' | b'b' | b'f' | b'u'))
                {
                    i = py_string(s, i, j, end, st, emit);
                    continue;
                }
                let member = i > 0 && s[i - 1] == b'.' as u16;
                let call = next_nonspace(s, j, end) == b'(' as u16;
                // `match` and `case` are only keywords where they can't be names
                let soft = (is(w, "match") || is(w, "case")) && (call || !first_on_line(s, i));
                let t = if after == 1 {
                    Some(T::Func)
                } else if after == 2 {
                    Some(T::Tag)
                } else if !member && !soft && word_in(w, PY_KW, false) {
                    Some(T::Kw)
                } else if !member && (is(w, "self") || is(w, "cls")) {
                    Some(T::Key)
                } else if call {
                    Some(T::Func)
                } else if is_upper(w[0]) && w.iter().any(|&x| (b'a' as u16..=b'z' as u16).contains(&x)) {
                    Some(T::Tag)
                } else {
                    None
                };
                after = match t {
                    Some(T::Kw) if is(w, "def") => 1,
                    Some(T::Kw) if is(w, "class") => 2,
                    _ => 0,
                };
                if let Some(t) = t {
                    emit(i, j, t);
                }
                i = j;
            }
            _ => i += 1,
        }
    }
}

// ---- PowerShell ----------------------------------------------------------------------------------------

const PS_KW: &[&str] = &[
    "BEGIN",
    "BREAK",
    "CATCH",
    "CLASS",
    "CONTINUE",
    "DATA",
    "DEFINE",
    "DO",
    "DYNAMICPARAM",
    "ELSE",
    "ELSEIF",
    "END",
    "ENUM",
    "EXIT",
    "FILTER",
    "FINALLY",
    "FOR",
    "FOREACH",
    "FROM",
    "FUNCTION",
    "HIDDEN",
    "IF",
    "IN",
    "PARAM",
    "PROCESS",
    "RETURN",
    "STATIC",
    "SWITCH",
    "THROW",
    "TRAP",
    "TRY",
    "UNTIL",
    "USING",
    "VAR",
    "WHILE",
    "WORKFLOW",
];

/// The words after a dash that are operators, not parameters.
const PS_OPS: &[&str] = &[
    "AND",
    "AS",
    "BAND",
    "BNOT",
    "BOR",
    "BXOR",
    "CCONTAINS",
    "CEQ",
    "CGE",
    "CGT",
    "CIN",
    "CLE",
    "CLIKE",
    "CLT",
    "CMATCH",
    "CNE",
    "CNOTCONTAINS",
    "CNOTIN",
    "CNOTLIKE",
    "CNOTMATCH",
    "CONTAINS",
    "CREPLACE",
    "CSPLIT",
    "EQ",
    "F",
    "GE",
    "GT",
    "ICONTAINS",
    "IEQ",
    "IGE",
    "IGT",
    "IIN",
    "ILE",
    "ILIKE",
    "ILT",
    "IMATCH",
    "IN",
    "INE",
    "INOTCONTAINS",
    "INOTIN",
    "INOTLIKE",
    "INOTMATCH",
    "IREPLACE",
    "IS",
    "ISNOT",
    "ISPLIT",
    "JOIN",
    "LE",
    "LIKE",
    "LT",
    "MATCH",
    "NE",
    "NOT",
    "NOTCONTAINS",
    "NOTIN",
    "NOTLIKE",
    "NOTMATCH",
    "OR",
    "REPLACE",
    "SHL",
    "SHR",
    "SPLIT",
    "XOR",
];

/// The body of a quoted string from `j`: (where it ends, whether it closed). A doubled quote is a
/// quote inside the string; in double quotes a backtick escapes the next character.
fn ps_string(s: &[u16], mut j: usize, end: usize, q: u16) -> (usize, bool) {
    while j < end {
        let c = s[j];
        if c == q {
            if j + 1 < end && s[j + 1] == q {
                j += 2;
                continue;
            }
            return (j + 1, true);
        }
        if q == b'"' as u16 && c == b'`' as u16 {
            j += 1;
        }
        j += 1;
    }
    (end, false)
}

/// Where a here-string ends, looking from the line start `i`: after a `"@` (or `'@`) that starts a line.
fn here_end(s: &[u16], mut i: usize, end: usize, close: &str) -> Option<usize> {
    while i < end {
        if at(s, i, close) && i + 2 <= end {
            return Some(i + 2);
        }
        i = skip_eols(s, eol_from(s, i, end), end);
    }
    None
}

pub fn powershell(s: &[u16], mut i: usize, end: usize, st: &mut u32, emit: Emit) {
    match mode(*st) {
        M_PSBLOCK => match find(s, i, end, "#>") {
            Some(j) => {
                emit(i, j + 2, T::Comment);
                i = j + 2;
                set_mode(st, M_NORMAL);
            }
            None => {
                emit(i, end, T::Comment);
                return;
            }
        },
        m @ (M_PSHERE_D | M_PSHERE_S) => match here_end(s, i, end, if m == M_PSHERE_D { "\"@" } else { "'@" }) {
            Some(j) => {
                emit(i, j, T::Str);
                i = j;
                set_mode(st, M_NORMAL);
            }
            None => {
                emit(i, end, T::Str);
                return;
            }
        },
        m @ (M_PS_DQ | M_PS_SQ) => {
            let (j, closed) = ps_string(s, i, end, if m == M_PS_DQ { b'"' } else { b'\'' } as u16);
            emit(i, j, T::Str);
            if !closed {
                return;
            }
            i = j;
            set_mode(st, M_NORMAL);
        }
        _ => {}
    }
    let mut after = 0u8; // the next word is a name being defined: 1 a function, 2 a class or an enum
    while i < end {
        let c = s[i];
        let prev = if i > 0 { s[i - 1] } else { 10 };
        match c8(c) {
            b' ' | b'\t' | 13 | 10 => i += 1,
            b'<' if ch(s, i + 1) == b'#' as u16 && i + 1 < end => match find(s, i + 2, end, "#>") {
                Some(j) => {
                    emit(i, j + 2, T::Comment);
                    i = j + 2;
                }
                None => {
                    emit(i, end, T::Comment);
                    set_mode(st, M_PSBLOCK);
                    return;
                }
            },
            b'#' => {
                let j = eol_from(s, i, end);
                emit(i, j, T::Comment);
                i = j;
            }
            b'@' if i + 1 < end && matches!(c8(s[i + 1]), b'"' | b'\'') && {
                let le = eol_from(s, i, end);
                s[i + 2..le].iter().all(|&x| is_space(x))
            } =>
            {
                // a here-string: it starts on the next line and ends at a line that begins "@
                let double = s[i + 1] == b'"' as u16;
                let mut ls = eol_from(s, i, end);
                if ls < end && s[ls] == 13 {
                    ls += 1;
                }
                if ls < end && s[ls] == 10 {
                    ls += 1;
                }
                match here_end(s, ls, end, if double { "\"@" } else { "'@" }) {
                    Some(j) => {
                        emit(i, j, T::Str);
                        i = j;
                    }
                    None => {
                        emit(i, end, T::Str);
                        set_mode(st, if double { M_PSHERE_D } else { M_PSHERE_S });
                        return;
                    }
                }
            }
            b'"' | b'\'' => {
                let (j, closed) = ps_string(s, i + 1, end, c);
                emit(i, j, T::Str);
                if !closed {
                    set_mode(st, if c == b'"' as u16 { M_PS_DQ } else { M_PS_SQ });
                    return;
                }
                i = j;
            }
            b'$' => {
                // $name, $scope:name, ${any name}, $_, $$, $?, $^
                let n = ch(s, i + 1);
                let mut j = i + 1;
                if j < end {
                    if n == b'{' as u16 {
                        j = (i + 2..eol_from(s, i, end)).find(|&k| s[k] == b'}' as u16).map_or(i + 1, |k| k + 1);
                    } else if is_ident(n) {
                        while j < end && is_ident(s[j]) {
                            j += 1;
                        }
                        if j + 1 < end && s[j] == b':' as u16 && is_ident(s[j + 1]) {
                            j += 1;
                            while j < end && is_ident(s[j]) {
                                j += 1;
                            }
                        }
                    } else if matches!(c8(n), b'$' | b'?' | b'^') {
                        j = i + 2;
                    }
                }
                if j == i + 1 {
                    emit(i, j, T::Punct);
                } else {
                    emit(i, j, if word_in(&s[i + 1..j], &["TRUE", "FALSE", "NULL"], true) { T::Kw } else { T::Key });
                }
                i = j;
            }
            // [int], [System.IO.Path], [string[]], [Parameter(Mandatory)]; not $a[index]
            b'[' if is_alpha(ch(s, i + 1)) && i + 1 < end && !(is_ident(prev) || matches!(c8(prev), b']' | b')' | b'}' | b'"' | b'\'')) => {
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || s[j] == b'.' as u16) {
                    j += 1;
                }
                emit(i, i + 1, T::Punct);
                if matches!(c8(ch(s, j)), b']' | b'[' | b'(' | b',') {
                    emit(i + 1, j, T::Tag);
                }
                i = j;
            }
            // -Parameter or -operator
            b'-' if is_alpha(ch(s, i + 1))
                && i + 1 < end
                && (is_space(prev) || is_eol(prev) || matches!(c8(prev), b'(' | b'{' | b'|' | b';' | b',' | b'=' | b'!')) =>
            {
                let mut j = i + 1;
                while j < end && is_ident(s[j]) {
                    j += 1;
                }
                emit(i, j, if word_in(&s[i + 1..j], PS_OPS, true) { T::Kw } else { T::Attr });
                i = j;
            }
            b'0'..=b'9' => {
                let j = number(s, i, end);
                emit(i, j, T::Num);
                i = j;
            }
            b'{' | b'}' | b'[' | b']' | b'(' | b')' | b':' | b';' | b',' | b'.' | b'=' | b'<' | b'>' | b'+' | b'*' | b'!' | b'&' | b'|'
            | b'%' | b'^' | b'~' | b'-' | b'/' | b'@' | b'?' | b'`' => {
                emit(i, i + 1, T::Punct);
                i += 1;
            }
            _ if is_alpha(c) => {
                // a word; a dash joins it to the next one (Get-ChildItem)
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || (s[j] == b'-' as u16 && j + 1 < end && is_alpha(s[j + 1]))) {
                    j += 1;
                }
                let w = &s[i..j];
                let member = matches!(c8(prev), b'.' | b':');
                let dashed = w.contains(&(b'-' as u16));
                let kw = !member && !dashed && word_in(w, PS_KW, true);
                let t = if after == 1 {
                    Some(T::Func)
                } else if after == 2 {
                    Some(T::Tag)
                } else if kw {
                    Some(T::Kw)
                } else if (dashed && !member) || (member && ch(s, j) == b'(' as u16 && j < end) {
                    Some(T::Func)
                } else {
                    None
                };
                after = if !kw {
                    0
                } else if is_ci(w, "function") || is_ci(w, "filter") {
                    1
                } else if is_ci(w, "class") || is_ci(w, "enum") {
                    2
                } else {
                    0
                };
                if let Some(t) = t {
                    emit(i, j, t);
                }
                i = j;
            }
            _ => i += 1,
        }
    }
}

// ---- batch files ---------------------------------------------------------------------------------------

/// Words that steer a batch file, wherever they stand.
const BAT_KW: &[&str] = &[
    "CALL",
    "CMDEXTVERSION",
    "DEFINED",
    "DO",
    "ELSE",
    "ENDLOCAL",
    "EQU",
    "ERRORLEVEL",
    "EXIST",
    "EXIT",
    "FOR",
    "GEQ",
    "GOTO",
    "GTR",
    "IF",
    "IN",
    "LEQ",
    "LSS",
    "NEQ",
    "NOT",
    "PAUSE",
    "SET",
    "SETLOCAL",
    "SHIFT",
];

/// Commands, coloured where a command is expected.
const BAT_CMD: &[&str] = &[
    "ASSOC", "BREAK", "CD", "CHCP", "CHDIR", "CHOICE", "CLS", "COLOR", "COPY", "DATE", "DEL", "DIR", "ERASE", "FIND", "FINDSTR", "FTYPE",
    "MD", "MKDIR", "MKLINK", "MORE", "MOVE", "PATH", "POPD", "PROMPT", "PUSHD", "RD", "REG", "REN", "RENAME", "RMDIR", "ROBOCOPY", "SORT",
    "START", "TASKKILL", "TASKLIST", "TIME", "TIMEOUT", "TITLE", "TYPE", "VER", "VERIFY", "VOL", "WHERE", "XCOPY",
];

/// A variable at `i`, which holds `%` or `!`: `%NAME%`, `%1`, `%*`, `%~dp0`, `%%i`, `%%~nxi`, `!NAME!`.
/// Gives where it ends, if it is one.
fn bat_var(s: &[u16], i: usize, le: usize) -> Option<usize> {
    if i + 1 >= le {
        return None;
    }
    let n = s[i + 1];
    if s[i] == b'!' as u16 {
        let j = (i + 1..le.min(i + 128)).find(|&k| s[k] == b'!' as u16)?;
        return (is_alpha(n) && !s[i + 1..j].iter().any(|&x| is_space(x))).then_some(j + 1);
    }
    if n == b'%' as u16 {
        let mut j = i + 2;
        if ch(s, j) == b'~' as u16 {
            j += 1;
            while j + 1 < le && is_alpha(s[j]) && is_alpha(s[j + 1]) {
                j += 1;
            }
        }
        return (j < le && is_ident(s[j])).then_some(j + 1);
    }
    if is_digit(n) || n == b'*' as u16 {
        return Some(i + 2);
    }
    if n == b'~' as u16 {
        let mut j = i + 2;
        while j < le && (is_alpha(s[j]) || matches!(c8(s[j]), b'$' | b':')) {
            j += 1;
        }
        return (j < le && is_digit(s[j])).then_some(j + 1);
    }
    let j = (i + 1..le.min(i + 128)).find(|&k| s[k] == b'%' as u16)?;
    (j > i + 1 && !is_space(n)).then_some(j + 1)
}

/// `s[i..j)` with its variables as keys and the text between them as `base`.
fn bat_text(s: &[u16], mut i: usize, j: usize, base: Option<T>, emit: Emit) {
    let mut from = i;
    while i < j {
        if matches!(c8(s[i]), b'%' | b'!')
            && let Some(e) = bat_var(s, i, j)
        {
            if let Some(b) = base
                && from < i
            {
                emit(from, i, b);
            }
            emit(i, e, T::Key);
            i = e;
            from = e;
        } else {
            i += 1;
        }
    }
    if let Some(b) = base
        && from < j
    {
        emit(from, j, b);
    }
}

/// Where the text of a command ends: at `&`, `|`, `<` or `>` that isn't escaped with `^`.
fn bat_text_end(s: &[u16], mut e: usize, le: usize) -> usize {
    while e < le && !matches!(c8(s[e]), b'&' | b'|' | b'<' | b'>') {
        if s[e] == b'^' as u16 {
            e += 1;
        }
        e += 1;
    }
    e.min(le)
}

pub fn batch(s: &[u16], mut i: usize, end: usize, emit: Emit) {
    while i < end {
        let le = eol_from(s, i, end);
        bat_line(s, i, le, emit);
        i = skip_eols(s, le, end);
    }
}

fn bat_line(s: &[u16], k: usize, le: usize, emit: Emit) {
    let mut k = skip_spaces(s, k, le);
    if k < le && s[k] == b'@' as u16 {
        emit(k, k + 1, T::Punct);
        k += 1;
    }
    if k >= le {
        return;
    }
    if s[k] == b':' as u16 {
        if ch(s, k + 1) == b':' as u16 {
            emit(k, le, T::Comment);
        } else {
            let mut j = k + 1;
            while j < le && !is_space(s[j]) {
                j += 1;
            }
            emit(k, j, T::Tag);
        }
        return;
    }
    let mut cmd = true; // a command name is expected here
    let mut cond = 0u8; // in an `if`: 1 its test is being read, 2 the test's last operand is next, 3 it is being read
    let mut label = false; // the next word is a label (after goto, or call :name)
    while k < le {
        let c = s[k];
        if is_space(c) {
            if cond == 3 {
                // the test is over: what follows is the command
                cond = 0;
                cmd = true;
            }
            k += 1;
            continue;
        }
        match c8(c) {
            b'"' => {
                let j = (k + 1..le).find(|&x| s[x] == b'"' as u16).map_or(le, |x| x + 1);
                bat_text(s, k, j, Some(T::Str), emit);
                k = j;
                cmd = false;
                if cond == 2 {
                    cond = 3;
                }
            }
            b'%' | b'!' if bat_var(s, k, le).is_some() => {
                let e = bat_var(s, k, le).unwrap_or(k + 1);
                emit(k, e, T::Key);
                k = e;
                cmd = false;
                if cond == 2 {
                    cond = 3;
                }
            }
            b'&' | b'|' | b'(' => {
                emit(k, k + 1, T::Punct);
                k += 1;
                cmd = true;
                cond = 0;
            }
            b')' | b'<' | b'>' => {
                emit(k, k + 1, T::Punct);
                k += 1;
            }
            b'=' => {
                let n = if ch(s, k + 1) == b'=' as u16 && k + 1 < le { 2 } else { 1 };
                emit(k, k + n, T::Punct);
                k += n;
                if n == 2 && cond == 1 {
                    cond = 2;
                }
            }
            b'^' => k += 2,
            b'/' if k + 1 < le && (is_ident(s[k + 1]) || s[k + 1] == b'?' as u16) && (k == 0 || is_space(s[k - 1])) => {
                // a switch
                let mut j = k + 2;
                while j < le && is_ident(s[j]) {
                    j += 1;
                }
                emit(k, j, T::Attr);
                k = j;
            }
            _ => {
                // a word: up to a space or a character that means something
                let mut j = k;
                while j < le
                    && !is_space(s[j])
                    && !matches!(c8(s[j]), b'"' | b'%' | b'!' | b'&' | b'|' | b'(' | b')' | b'<' | b'>' | b'=' | b'^')
                {
                    j += 1;
                }
                if j == k {
                    k += 1;
                    continue;
                }
                let w = &s[k..j];
                if label {
                    emit(k, j, T::Tag);
                    label = false;
                    k = j;
                    continue;
                }
                // `echo.` and `echo:` are echo too
                let name = &w[..w.iter().position(|&x| !is_ident(x)).unwrap_or(w.len())];
                if cmd && is_ci(w, "rem") {
                    emit(k, le, T::Comment);
                    return;
                }
                if is_ci(name, "echo") {
                    // what echo prints is text, not commands
                    emit(k, k + 4, T::Func);
                    let e = bat_text_end(s, k + 4, le);
                    let said = skip_spaces(s, k + 4, e);
                    if is_ci(&s[said..e], "off") || is_ci(&s[said..e], "on") {
                        emit(said, e, T::Kw);
                    } else {
                        bat_text(s, k + 4, e, None, emit);
                    }
                    k = e;
                    cmd = false;
                    continue;
                }
                if cmd && is_ci(w, "set") {
                    // set [/a | /p] NAME=text
                    emit(k, j, T::Kw);
                    k = skip_spaces(s, j, le);
                    while k + 1 < le && s[k] == b'/' as u16 && is_alpha(s[k + 1]) {
                        emit(k, k + 2, T::Attr);
                        k = skip_spaces(s, k + 2, le);
                    }
                    let quoted = k < le && s[k] == b'"' as u16;
                    let e = if quoted { (k + 1..le).find(|&x| s[x] == b'"' as u16).map_or(le, |x| x + 1) } else { bat_text_end(s, k, le) };
                    let from = k + quoted as usize;
                    match (from..e).find(|&x| s[x] == b'=' as u16) {
                        Some(eq) => {
                            if eq > from {
                                emit(from, eq, T::Key);
                            }
                            emit(eq, eq + 1, T::Punct);
                            bat_text(s, eq + 1, e, None, emit);
                        }
                        None => bat_text(s, from, e, None, emit),
                    }
                    k = e;
                    cmd = false;
                    continue;
                }
                if word_in(w, BAT_KW, true) {
                    emit(k, j, T::Kw);
                    let up = |lit: &str| is_ci(w, lit);
                    if up("if") {
                        cond = 1;
                        cmd = false;
                    } else if up("else") || up("do") {
                        cmd = true;
                    } else if up("goto") {
                        label = true;
                        cmd = false;
                    } else if up("call") {
                        cmd = true;
                        label = next_nonspace(s, j, le) == b':' as u16;
                    } else if cond == 1 && !up("not") {
                        cond = 2; // exist, defined, errorlevel, equ, ...: one operand to go
                    } else if !up("not") {
                        cmd = false;
                    }
                } else {
                    if cmd && word_in(w, BAT_CMD, true) {
                        emit(k, j, T::Func);
                    }
                    cmd = false;
                    if cond == 2 {
                        cond = 3;
                    }
                }
                k = j;
            }
        }
    }
}

// ---- INI and other "name = value" files ----------------------------------------------------------------

pub fn ini(s: &[u16], mut i: usize, end: usize, emit: Emit) {
    while i < end {
        let le = eol_from(s, i, end);
        let k = skip_spaces(s, i, le);
        if k < le {
            match c8(s[k]) {
                b';' | b'#' => emit(k, le, T::Comment),
                b'[' => {
                    let j = (k..le).find(|&x| s[x] == b']' as u16).map_or(le, |x| x + 1);
                    emit(k, j, T::Tag);
                    let r = skip_spaces(s, j, le);
                    if r < le && matches!(c8(s[r]), b';' | b'#') {
                        emit(r, le, T::Comment);
                    }
                }
                _ => ini_pair(s, k, le, emit),
            }
        }
        i = skip_eols(s, le, end);
    }
}

fn ini_pair(s: &[u16], k: usize, le: usize, emit: Emit) {
    // the separator: the first `=` outside quotes, else a colon with a space after it
    let (mut q, mut eq, mut colon) = (false, None, None);
    for x in k..le {
        let c = s[x];
        if c == b'"' as u16 {
            q = !q;
        }
        if q {
            continue;
        }
        if c == b'=' as u16 {
            eq = Some(x);
            break;
        }
        if c == b':' as u16 && colon.is_none() && (x + 1 == le || is_space(s[x + 1])) {
            colon = Some(x);
        }
    }
    let Some(sep) = eq.or(colon) else { return };
    let mut ke = sep;
    while ke > k && is_space(s[ke - 1]) {
        ke -= 1;
    }
    if ke > k {
        emit(k, ke, T::Key);
    }
    emit(sep, sep + 1, T::Punct);
    let v = skip_spaces(s, sep + 1, le);
    let mut ve = le;
    while ve > v && is_space(s[ve - 1]) {
        ve -= 1;
    }
    if v >= ve {
        return;
    }
    let w = &s[v..ve];
    if matches!(c8(s[v]), b'"' | b'\'') {
        let (j, _) = scan_string(s, v + 1, ve, s[v], true, false);
        emit(v, j, T::Str);
    } else if plain_number(w) {
        emit(v, ve, T::Num);
    } else if word_in(w, &["TRUE", "FALSE", "YES", "NO", "ON", "OFF", "NULL", "NONE"], true) {
        emit(v, ve, T::Kw);
    } else if (at_ci(s, v, "dword:") || at_ci(s, v, "qword:") || at_ci(s, v, "hex:") || at_ci(s, v, "hex("))
        && let Some(c) = (v..ve).find(|&x| s[x] == b':' as u16)
    {
        // registry files
        emit(v, c, T::Kw);
        if c + 1 < ve {
            emit(c + 1, ve, T::Num);
        }
    }
}

// ---- TOML ----------------------------------------------------------------------------------------------

/// The `=` of a `key = value` line that starts at `k`, if it is one.
fn toml_eq(s: &[u16], k: usize, le: usize) -> Option<usize> {
    let mut q = 0u16;
    for x in k..le {
        let c = s[x];
        if q != 0 {
            if c == q {
                q = 0;
            }
            continue;
        }
        match c8(c) {
            b'"' | b'\'' => q = c,
            b'=' => return Some(x),
            b'#' | b'[' | b'{' | b',' => return None,
            _ => {}
        }
    }
    None
}

/// The key `s[k..eq)`: bare or quoted names with dots between them.
fn toml_key(s: &[u16], mut k: usize, eq: usize, emit: Emit) {
    while k < eq {
        let c = s[k];
        if is_space(c) {
            k += 1;
        } else if c == b'.' as u16 {
            emit(k, k + 1, T::Punct);
            k += 1;
        } else if matches!(c8(c), b'"' | b'\'') {
            let j = (k + 1..eq).find(|&x| s[x] == c).map_or(eq, |x| x + 1);
            emit(k, j, T::Key);
            k = j;
        } else {
            let mut j = k;
            while j < eq && !is_space(s[j]) && s[j] != b'.' as u16 {
                j += 1;
            }
            emit(k, j, T::Key);
            k = j;
        }
    }
}

pub fn toml(s: &[u16], mut i: usize, end: usize, st: &mut u32, emit: Emit) {
    let mut bol = true;
    let m = mode(*st);
    if m == M_TOML3D || m == M_TOML3S {
        let q = if m == M_TOML3D { b'"' } else { b'\'' } as u16;
        match triple_end(s, i, end, q, m == M_TOML3D) {
            Some(j) => {
                emit(i, j, T::Str);
                i = j;
                set_mode(st, M_NORMAL);
                bol = false;
            }
            None => {
                emit(i, end, T::Str);
                return;
            }
        }
    }
    while i < end {
        if bol {
            bol = false;
            let le = eol_from(s, i, end);
            let k = skip_spaces(s, i, le);
            // inside an array that runs over several lines, a line is values, not a table or a key
            if depth(*st) == 0 && k < le {
                if s[k] == b'[' as u16 {
                    let mut e = (k..le).find(|&x| s[x] == b']' as u16).map_or(le, |x| x + 1);
                    if e < le && s[e] == b']' as u16 {
                        e += 1;
                    }
                    emit(k, e, T::Tag);
                    i = e;
                    continue;
                }
                if let Some(eq) = toml_eq(s, k, le) {
                    toml_key(s, k, eq, emit);
                    emit(eq, eq + 1, T::Punct);
                    i = eq + 1;
                    continue;
                }
            }
            i = k;
            continue;
        }
        let c = s[i];
        match c8(c) {
            13 | 10 => {
                i = skip_eols(s, i, end);
                bol = true;
            }
            b' ' | b'\t' => i += 1,
            b'#' => {
                let j = eol_from(s, i, end);
                emit(i, j, T::Comment);
                i = j;
            }
            b'"' | b'\'' => {
                let basic = c == b'"' as u16;
                if i + 2 < end && s[i + 1] == c && s[i + 2] == c {
                    match triple_end(s, i + 3, end, c, basic) {
                        Some(j) => {
                            emit(i, j, T::Str);
                            i = j;
                        }
                        None => {
                            emit(i, end, T::Str);
                            set_mode(st, if basic { M_TOML3D } else { M_TOML3S });
                            return;
                        }
                    }
                } else {
                    let j = if basic {
                        scan_string(s, i + 1, end, c, true, false).0
                    } else {
                        (i + 1..eol_from(s, i, end)).find(|&x| s[x] == c).map_or(eol_from(s, i, end), |x| x + 1)
                    };
                    emit(i, j, T::Str);
                    i = j;
                }
            }
            b'0'..=b'9' | b'+' | b'-' if is_digit(c) || is_digit(ch(s, i + 1)) || at(s, i + 1, "inf") || at(s, i + 1, "nan") => {
                // a number, a date or a time
                let mut j = i + 1;
                while j < end
                    && s[j] < 128
                    && (is_ident(s[j]) || (matches!(c8(s[j]), b'.' | b':' | b'+' | b'-') && is_digit(ch(s, j + 1)) && j + 1 < end))
                {
                    j += 1;
                }
                emit(i, j, T::Num);
                i = j;
            }
            b'[' | b'{' => {
                emit(i, i + 1, T::Punct);
                set_depth(st, depth(*st) + 1);
                i += 1;
            }
            b']' | b'}' => {
                emit(i, i + 1, T::Punct);
                set_depth(st, depth(*st).saturating_sub(1));
                i += 1;
            }
            b',' | b'=' | b'.' => {
                emit(i, i + 1, T::Punct);
                i += 1;
            }
            _ if is_alpha(c) => {
                let mut j = i + 1;
                while j < end && (is_ident(s[j]) || s[j] == b'-' as u16) {
                    j += 1;
                }
                let w = &s[i..j];
                if is(w, "true") || is(w, "false") {
                    emit(i, j, T::Kw);
                } else if is(w, "inf") || is(w, "nan") {
                    emit(i, j, T::Num);
                } else if matches!(c8(next_nonspace(s, j, eol_from(s, j, end))), b'=' | b'.') {
                    emit(i, j, T::Key); // a key of an inline table
                }
                i = j;
            }
            _ => i += 1,
        }
    }
}

// ---- YAML ----------------------------------------------------------------------------------------------
// state: bits 16-23 (the depth bits) hold the indent of the node a block scalar belongs to; bits 24-27
// how many flow collections ([ ] and { }) are open.

fn flow(st: u32) -> u32 {
    (st >> 24) & 15
}
fn set_flow(st: &mut u32, v: u32) {
    *st = (*st & !(15 << 24)) | (v.min(15) << 24);
}

/// The end of a block scalar's indicator at `k` (`|`, `>`, `|-`, `>+`, `|2`), if nothing but a comment
/// follows it on the line.
fn block_header(s: &[u16], k: usize, le: usize) -> Option<usize> {
    let mut j = k + 1;
    while j < le && j - k <= 2 && (is_digit(s[j]) || matches!(c8(s[j]), b'+' | b'-')) {
        j += 1;
    }
    let r = skip_spaces(s, j, le);
    (r == le || s[r] == b'#' as u16).then_some(j)
}

/// What a plain scalar is, when it is a number or one of the words YAML reads as a value.
fn yaml_scalar(w: &[u16]) -> Option<T> {
    if is(w, "~") || word_in(w, &["TRUE", "FALSE", "NULL", "YES", "NO", "ON", "OFF"], true) {
        Some(T::Kw)
    } else if plain_number(w) || is_ci(w, ".inf") || is_ci(w, "-.inf") || is_ci(w, "+.inf") || is_ci(w, ".nan") {
        Some(T::Num)
    } else {
        None
    }
}

/// Does the colon at `j` end a key? It does before a space or the end of the line, and inside a flow
/// collection also before `,`, `]` and `}`.
fn key_colon(s: &[u16], j: usize, le: usize, fl: u32) -> bool {
    j < le && s[j] == b':' as u16 && (j + 1 == le || is_space(s[j + 1]) || (fl > 0 && matches!(c8(s[j + 1]), b',' | b']' | b'}')))
}

pub fn yaml(s: &[u16], mut i: usize, end: usize, st: &mut u32, emit: Emit) {
    while i < end {
        let le = eol_from(s, i, end);
        let mut k = i;
        while k < le && s[k] == b' ' as u16 {
            k += 1;
        }
        if mode(*st) == M_YBLOCK {
            if k == le {
                // an empty line stays inside the scalar
            } else if (k - i) as u32 > depth(*st) {
                emit(k, le, T::Str);
            } else {
                set_mode(st, M_NORMAL);
                set_depth(st, 0);
            }
        }
        if mode(*st) != M_YBLOCK && k < le {
            yaml_line(s, i, k, le, st, emit);
        }
        i = skip_eols(s, le, end);
    }
}

fn yaml_line(s: &[u16], ls: usize, mut k: usize, le: usize, st: &mut u32, emit: Emit) {
    let mut fl = flow(*st);
    let mut parent = k - ls; // the indent a block scalar on this line must be deeper than
    let mut has_key = false;
    if fl == 0 {
        if k == ls && (at(s, k, "---") || at(s, k, "...")) && (k + 3 >= le || is_space(s[k + 3])) {
            emit(k, k + 3, T::Marker);
            k += 3;
        } else if k == ls && s[k] == b'%' as u16 {
            emit(k, le, T::Marker);
            return;
        }
        // "- " list items, and "? " for a key written out
        loop {
            k = skip_spaces(s, k, le);
            if k < le && matches!(c8(s[k]), b'-' | b'?') && (k + 1 == le || is_space(s[k + 1])) {
                emit(k, k + 1, T::Marker);
                parent = k - ls;
                k += 1;
            } else {
                break;
            }
        }
    }
    let node = k - ls;
    while k < le {
        let c = s[k];
        if is_space(c) {
            k += 1;
            continue;
        }
        match c8(c) {
            b'#' if k == ls || is_space(s[k - 1]) => {
                emit(k, le, T::Comment);
                break;
            }
            b'"' | b'\'' => {
                let (j, _) = scan_string(s, k + 1, le, c, c == b'"' as u16, false);
                let key = key_colon(s, skip_spaces(s, j, le), le, fl);
                emit(k, j, if key { T::Key } else { T::Str });
                has_key |= key;
                k = j;
            }
            b'&' | b'*' if k + 1 < le && is_ident(s[k + 1]) => {
                // an anchor or an alias
                let mut j = k + 1;
                while j < le && !is_space(s[j]) && !matches!(c8(s[j]), b',' | b']' | b'}') {
                    j += 1;
                }
                emit(k, j, T::Func);
                k = j;
            }
            b'!' => {
                // a tag
                let mut j = k + 1;
                while j < le && !is_space(s[j]) {
                    j += 1;
                }
                emit(k, j, T::Tag);
                k = j;
            }
            b'|' | b'>' if fl == 0 && block_header(s, k, le).is_some() => {
                let j = block_header(s, k, le).unwrap_or(k + 1);
                emit(k, j, T::Punct);
                let r = skip_spaces(s, j, le);
                if r < le {
                    emit(r, le, T::Comment);
                }
                set_mode(st, M_YBLOCK);
                set_depth(st, if has_key { node } else { parent } as u32);
                break;
            }
            b'[' | b'{' => {
                emit(k, k + 1, T::Punct);
                fl += 1;
                k += 1;
            }
            b']' | b'}' => {
                emit(k, k + 1, T::Punct);
                fl = fl.saturating_sub(1);
                k += 1;
            }
            b',' if fl > 0 => {
                emit(k, k + 1, T::Punct);
                k += 1;
            }
            b':' if key_colon(s, k, le, fl) => {
                emit(k, k + 1, T::Punct);
                k += 1;
            }
            _ => {
                // a plain scalar: to a ": " (it was a key), a " #", or in a flow collection its next item
                let start = k;
                let mut j = k;
                let mut key = false;
                while j < le {
                    let d = s[j];
                    if key_colon(s, j, le, fl) {
                        key = true;
                        break;
                    }
                    if d == b'#' as u16 && j > start && is_space(s[j - 1]) {
                        break;
                    }
                    if fl > 0 && matches!(c8(d), b',' | b']' | b'}' | b'[' | b'{') {
                        break;
                    }
                    j += 1;
                }
                let mut e = j;
                while e > start && is_space(s[e - 1]) {
                    e -= 1;
                }
                if e > start {
                    if key {
                        emit(start, e, T::Key);
                        has_key = true;
                    } else if let Some(t) = yaml_scalar(&s[start..e]) {
                        emit(start, e, t);
                    }
                }
                k = j.max(start + (j == start) as usize);
            }
        }
    }
    set_flow(st, fl);
}

// ---- logs ----------------------------------------------------------------------------------------------

fn ends_with(w: &[u16], lit: &str) -> bool {
    w.len() > lit.len() && at(w, w.len() - lit.len(), lit)
}

/// The colour of a word that says how serious a line is.
fn level(w: &[u16]) -> Option<T> {
    if word_in(
        w,
        &["ERROR", "ERRORS", "ERR", "FATAL", "CRITICAL", "CRIT", "SEVERE", "PANIC", "FAIL", "FAILED", "FAILURE", "EXCEPTION", "EMERG"],
        true,
    ) {
        Some(T::Bad)
    } else if word_in(w, &["WARN", "WARNING", "WARNINGS", "WRN", "DEPRECATED"], true) {
        Some(T::Warn)
    } else if word_in(w, &["INFO", "NOTICE", "INFORMATION"], true) {
        Some(T::Kw)
    } else if word_in(w, &["DEBUG", "DBG", "TRACE", "VERBOSE"], true) {
        Some(T::Marker)
    } else if word_in(w, &["SUCCESS", "SUCCEEDED", "PASSED", "OK"], true) {
        Some(T::Num)
    } else if is_upper(w[0]) && (ends_with(w, "Exception") || ends_with(w, "Error")) {
        Some(T::Bad) // IOException, TypeError
    } else {
        None
    }
}

pub fn log(s: &[u16], mut i: usize, end: usize, emit: Emit) {
    while i < end {
        let c = s[i];
        if is_digit(c) {
            // a date, a time or a number
            let mut j = i + 1;
            let (mut colon, mut dash) = (false, false);
            while j < end {
                let d = s[j];
                if is_digit(d) {
                    j += 1;
                } else if j + 1 < end && is_digit(s[j + 1]) && matches!(c8(d), b'-' | b':' | b'.' | b',' | b'/' | b'T' | b'+') {
                    colon |= d == b':' as u16;
                    dash |= matches!(c8(d), b'-' | b'/');
                    j += 1;
                } else {
                    break;
                }
            }
            if colon && ch(s, j) == b'Z' as u16 && j < end && !is_ident(ch(s, j + 1)) {
                j += 1;
            }
            if j < end && is_ident(s[j]) {
                // digits that run on into letters: 0x1F is a number, 12ms a number with its unit, and
                // anything else (a hash, an id) is left alone
                let mut e = j;
                while e < end && is_ident(s[e]) {
                    e += 1;
                }
                if at_ci(s, i, "0x") || (e - j <= 3 && s[j..e].iter().all(|&x| x < 128 && is_alpha(x) && x != b'_' as u16)) {
                    emit(i, if at_ci(s, i, "0x") { e } else { j }, T::Num);
                }
                i = e;
            } else {
                emit(i, j, if colon || (dash && j - i >= 8) { T::Marker } else { T::Num });
                i = j;
            }
        } else if is_alpha(c) {
            let mut j = i + 1;
            while j < end && is_ident(s[j]) {
                j += 1;
            }
            if at_ci(s, i, "http://") || at_ci(s, i, "https://") {
                let e = (j..end)
                    .find(|&k| is_space(s[k]) || is_eol(s[k]) || matches!(c8(s[k]), b'"' | b'\'' | b'>' | b')' | b']'))
                    .unwrap_or(end);
                emit(i, e, T::Link);
                i = e;
            } else {
                if let Some(t) = level(&s[i..j]) {
                    emit(i, j, t);
                }
                i = j;
            }
        } else if c == b'"' as u16 {
            // a quoted string, if it closes on its line
            let le = eol_from(s, i + 1, end);
            match (i + 1..le).find(|&k| s[k] == b'"' as u16 && s[k - 1] != b'\\' as u16) {
                Some(e) => {
                    emit(i, e + 1, T::Str);
                    i = e + 1;
                }
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{Lang, lex};

    fn toks(lang: Lang, src: &str) -> Vec<(String, T)> {
        let s: Vec<u16> = src.replace('\n', "\r\n").encode_utf16().collect();
        let mut out = Vec::new();
        let mut st = 0;
        let mut last = 0;
        lex(lang, &s, 0, s.len(), &mut st, &mut |i, j, t| {
            assert!(i >= last && j > i && j <= s.len(), "tokens in order, not empty, inside the text: {i}..{j} after {last}");
            last = j;
            out.push((String::from_utf16_lossy(&s[i..j]).replace("\r\n", "\n"), t));
        });
        out
    }
    fn has(v: &[(String, T)], s: &str, t: T) -> bool {
        v.iter().any(|(x, k)| x == s && *k == t)
    }
    fn none(v: &[(String, T)], s: &str) -> bool {
        !v.iter().any(|(x, _)| x == s)
    }
    /// Lexing line by line, with the state carried over, gives what lexing in one go gives.
    fn same_by_line(lang: Lang, src: &str) {
        let s: Vec<u16> = src.replace('\n', "\r\n").encode_utf16().collect();
        let mut whole = vec![None; s.len()];
        let mut st = 0;
        lex(lang, &s, 0, s.len(), &mut st, &mut |i, j, t| whole[i..j].fill(Some(t)));
        let mut parts = vec![None; s.len()];
        let (mut st, mut from) = (0, 0);
        while from < s.len() {
            let to = (from..s.len() - 1).find(|&k| s[k] == 13 && s[k + 1] == 10).map_or(s.len(), |k| k + 2);
            lex(lang, &s, from, to, &mut st, &mut |i, j, t| parts[i..j.min(s.len())].fill(Some(t)));
            from = to;
        }
        for k in 0..s.len() {
            assert_eq!(whole[k], parts[k], "at {k} in {:?}", String::from_utf16_lossy(&s[k.saturating_sub(12)..(k + 12).min(s.len())]));
        }
    }

    #[test]
    fn python_tokens() {
        let src = "import os\n@app.route('/x')\ndef go(self, n=0x1F):\n    \"\"\"Doc\n    more\"\"\"\n    x = rb'\\d+' + f\"{n}\"  # note\n    return Thing(1.5e-3) if n is None else re.match(n)\nclass Big(Base): pass\nmatch cmd:\n    case 1: pass\n";
        let v = toks(Lang::Python, src);
        assert!(has(&v, "import", T::Kw));
        assert!(has(&v, "@app.route", T::Func));
        assert!(has(&v, "'/x'", T::Str));
        assert!(has(&v, "def", T::Kw) && has(&v, "go", T::Func));
        assert!(has(&v, "self", T::Key));
        assert!(has(&v, "0x1F", T::Num) && has(&v, "1.5e-3", T::Num));
        assert!(has(&v, "\"\"\"Doc\n    more\"\"\"", T::Str));
        assert!(has(&v, "rb'\\d+'", T::Str) && has(&v, "f\"{n}\"", T::Str));
        assert!(has(&v, "# note", T::Comment));
        assert!(has(&v, "Thing", T::Func) && has(&v, "None", T::Kw) && has(&v, "is", T::Kw));
        assert!(has(&v, "match", T::Func), "re.match( is a call");
        assert!(has(&v, "class", T::Kw) && has(&v, "Big", T::Tag));
        assert!(has(&v, "match", T::Kw) && has(&v, "case", T::Kw));
        same_by_line(Lang::Python, src);
        same_by_line(Lang::Python, "a = '''x\n# not a comment\n''' + 1\nb = \"\"\"\\\"\"\"\ny\"\"\"\n");
    }

    #[test]
    fn powershell_tokens() {
        let src = "<# block\n comment #>\nparam([string]$Name, [int[]]$Ids)\nfunction Get-Thing {\n  if ($Name -eq 'it''s' -and $env:PATH) { Get-ChildItem -Path $x | Out-Null }\n  $s = @\"\nhere $x\n\"@\n  [System.IO.Path]::GetFullPath(\"a`\"b\") # c\n  $true; $a[0]; 1..10; 5kb\n}\n";
        let v = toks(Lang::PowerShell, src);
        assert!(has(&v, "<# block\n comment #>", T::Comment));
        assert!(has(&v, "param", T::Kw) && has(&v, "string", T::Tag) && has(&v, "int", T::Tag));
        assert!(has(&v, "$Name", T::Key) && has(&v, "$env:PATH", T::Key));
        assert!(has(&v, "function", T::Kw) && has(&v, "Get-Thing", T::Func));
        assert!(has(&v, "-eq", T::Kw) && has(&v, "-and", T::Kw) && has(&v, "-Path", T::Attr));
        assert!(has(&v, "'it''s'", T::Str));
        assert!(has(&v, "Get-ChildItem", T::Func) && has(&v, "Out-Null", T::Func));
        assert!(has(&v, "@\"\nhere $x\n\"@", T::Str));
        assert!(has(&v, "System.IO.Path", T::Tag) && has(&v, "GetFullPath", T::Func));
        assert!(has(&v, "\"a`\"b\"", T::Str) && has(&v, "# c", T::Comment));
        assert!(has(&v, "$true", T::Kw) && has(&v, "1", T::Num) && has(&v, "10", T::Num) && has(&v, "5kb", T::Num));
        same_by_line(Lang::PowerShell, src);
        same_by_line(Lang::PowerShell, "$a = \"two\nlines\" + 'and\nmore'\n$b = @'\nraw \"@ still\n'@\n# end\n");
    }

    #[test]
    fn batch_tokens() {
        let src = "@echo off\nrem a note\n:: another\n:start\nsetlocal EnableDelayedExpansion\nset \"NAME=if not now\"\nset /a N=%1+1\nif /i \"%NAME%\"==\"x\" echo if you do & goto :eof\nif not exist \"%~dp0out\" mkdir \"%~dp0out\"\nfor %%f in (*.txt) do copy %%f !DEST! >nul\nif errorlevel 1 del /q time.txt\ncall :start arg\n";
        let v = toks(Lang::Batch, src);
        assert!(has(&v, "echo", T::Func) && has(&v, "off", T::Kw));
        assert!(has(&v, "rem a note", T::Comment) && has(&v, ":: another", T::Comment));
        assert!(has(&v, ":start", T::Tag) && has(&v, ":eof", T::Tag));
        assert!(has(&v, "setlocal", T::Kw) && has(&v, "set", T::Kw));
        assert!(has(&v, "NAME", T::Key));
        assert_eq!(v.iter().filter(|(x, _)| x == "not").count(), 1, "the text of a set isn't commands");
        assert!(has(&v, "/a", T::Attr) && has(&v, "N", T::Key) && has(&v, "%1", T::Key));
        assert!(has(&v, "if", T::Kw) && has(&v, "/i", T::Attr) && has(&v, "%NAME%", T::Key) && has(&v, "\"x\"", T::Str));
        assert_eq!(v.iter().filter(|(x, _)| x == "if").count(), 3, "the `if` that echo prints is text");
        assert!(has(&v, "goto", T::Kw));
        assert!(has(&v, "exist", T::Kw) && has(&v, "mkdir", T::Func) && has(&v, "%~dp0", T::Key));
        assert!(
            has(&v, "for", T::Kw) && has(&v, "%%f", T::Key) && has(&v, "in", T::Kw) && has(&v, "do", T::Kw) && has(&v, "copy", T::Func)
        );
        assert!(has(&v, "!DEST!", T::Key));
        assert!(has(&v, "errorlevel", T::Kw) && has(&v, "del", T::Func) && has(&v, "/q", T::Attr));
        assert!(none(&v, "time.txt"), "a file name is not a command");
        assert!(has(&v, "call", T::Kw));
        same_by_line(Lang::Batch, src);
    }

    #[test]
    fn ini_tokens() {
        let src = "; note\n# also\n[core] ; why\nname = value with spaces\nport=8080\nflag = yes\npath=\"C:\\\\x y\"\nurl: http://a/b\nplain line\n\"Start\"=dword:00000002\n";
        let v = toks(Lang::Ini, src);
        assert!(has(&v, "; note", T::Comment) && has(&v, "# also", T::Comment) && has(&v, "; why", T::Comment));
        assert!(has(&v, "[core]", T::Tag));
        assert!(has(&v, "name", T::Key) && none(&v, "value with spaces"));
        assert!(has(&v, "port", T::Key) && has(&v, "8080", T::Num));
        assert!(has(&v, "yes", T::Kw) && has(&v, "\"C:\\\\x y\"", T::Str));
        assert!(has(&v, "url", T::Key) && none(&v, "plain line"));
        assert!(has(&v, "\"Start\"", T::Key) && has(&v, "dword", T::Kw) && has(&v, "00000002", T::Num));
        same_by_line(Lang::Ini, src);
    }

    #[test]
    fn toml_tokens() {
        let src = "# top\n[package]\nname = \"x\" # why\nversion.major = 1\n\"quoted key\" = 'lit'\n[[bin]]\nwhen = 1979-05-27T07:32:00Z\nok = true\nlist = [\n  [1, 2],\n  \"a\",\n]\ndep = { version = \"1\", features = [\"a\"] }\ntext = \"\"\"\nmany # lines\n\"\"\"\nneg = -1.5e3\n";
        let v = toks(Lang::Toml, src);
        assert!(has(&v, "# top", T::Comment) && has(&v, "# why", T::Comment));
        assert!(has(&v, "[package]", T::Tag) && has(&v, "[[bin]]", T::Tag));
        assert!(has(&v, "name", T::Key) && has(&v, "\"x\"", T::Str));
        assert!(has(&v, "version", T::Key) && has(&v, "major", T::Key));
        assert!(has(&v, "\"quoted key\"", T::Key) && has(&v, "'lit'", T::Str));
        assert!(has(&v, "1979-05-27T07:32:00Z", T::Num) && has(&v, "true", T::Kw) && has(&v, "-1.5e3", T::Num));
        assert!(none(&v, "[1, 2]") && has(&v, "2", T::Num), "an array inside an array is not a table");
        assert!(has(&v, "features", T::Key) && has(&v, "\"a\"", T::Str));
        assert!(has(&v, "\"\"\"\nmany # lines\n\"\"\"", T::Str));
        same_by_line(Lang::Toml, src);
    }

    #[test]
    fn yaml_tokens() {
        let src = "%YAML 1.2\n---\n# note\nname: my app # why\n\"quoted\": 'it''s'\nport: 8080\non: yes\nurl: http://a/b:c\nitems:\n  - one\n  - key: |\n      text: not a key\n\n      # not a comment\n    next: 1.5\n  - &a [1, two, {k: v}]\n  - *a\ntext: >-\n  folded\nlast: !!str x\n";
        let v = toks(Lang::Yaml, src);
        assert!(has(&v, "%YAML 1.2", T::Marker) && has(&v, "---", T::Marker));
        assert!(has(&v, "# note", T::Comment) && has(&v, "# why", T::Comment));
        assert!(has(&v, "name", T::Key) && none(&v, "my app"));
        assert!(has(&v, "\"quoted\"", T::Key) && has(&v, "'it''s'", T::Str));
        assert!(has(&v, "8080", T::Num) && has(&v, "yes", T::Kw) && has(&v, "on", T::Key));
        assert!(has(&v, "url", T::Key) && none(&v, "http"), "a colon inside a value doesn't make a key");
        assert!(has(&v, "-", T::Marker) && has(&v, "key", T::Key) && has(&v, "|", T::Punct));
        assert!(has(&v, "text: not a key", T::Str) && has(&v, "# not a comment", T::Str));
        assert!(has(&v, "next", T::Key) && has(&v, "1.5", T::Num), "a key at the scalar's own indent ends it");
        assert!(has(&v, "&a", T::Func) && has(&v, "*a", T::Func) && has(&v, "1", T::Num) && has(&v, "k", T::Key));
        assert!(has(&v, ">-", T::Punct) && has(&v, "folded", T::Str));
        assert!(has(&v, "last", T::Key) && has(&v, "!!str", T::Tag));
        same_by_line(Lang::Yaml, src);
    }

    #[test]
    fn log_tokens() {
        let src = "2024-05-01 12:30:45,123 ERROR [main] Failed to open \"C:\\x\" after 3 tries (12ms)\n[2024-05-01T12:30:45.5Z] warn: see https://a.b/c?d=1 id=3fa9c2\n12:00:01 INFO done OK 0x1F 192.168.0.1\n  at app.Main: java.io.IOException\nDEBUG nothing\n";
        let v = toks(Lang::Log, src);
        assert!(has(&v, "2024-05-01", T::Marker) && has(&v, "12:30:45,123", T::Marker) && has(&v, "2024-05-01T12:30:45.5Z", T::Marker));
        assert!(has(&v, "ERROR", T::Bad) && has(&v, "Failed", T::Bad) && has(&v, "IOException", T::Bad));
        assert!(has(&v, "warn", T::Warn) && has(&v, "INFO", T::Kw) && has(&v, "DEBUG", T::Marker) && has(&v, "OK", T::Num));
        assert!(has(&v, "\"C:\\x\"", T::Str) && has(&v, "https://a.b/c?d=1", T::Link));
        assert!(has(&v, "3", T::Num) && has(&v, "12", T::Num) && none(&v, "ms") && none(&v, "3fa9c2"));
        assert!(has(&v, "0x1F", T::Num) && has(&v, "192.168.0.1", T::Num));
        same_by_line(Lang::Log, src);
    }

    #[test]
    fn numbers() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        for ok in ["0", "12", "-1.5", "+3", "1e9", "1.5E-3", "0x1F", "0o17", "1_000", ".5"] {
            assert!(plain_number(&w(ok)), "{ok}");
        }
        for no in ["", "-", "1.2.3", "1e", "abc", "12ab", "0x", "2024-01-01", "_1"] {
            assert!(!plain_number(&w(no)), "{no}");
        }
    }

    /// Whatever the text, the lexers stay inside it and keep their tokens in order.
    #[test]
    fn any_text_is_safe() {
        let nasty = [
            "\"",
            "'",
            "\"\"\"",
            "'''",
            "@\"",
            "@'\n",
            "<#",
            "$",
            "${",
            "$a:",
            "[",
            "[a",
            "-",
            "%",
            "%%",
            "%~",
            "!",
            "!a",
            "^",
            "set",
            "set \"",
            "echo",
            "if",
            "x: |",
            "x: >\n",
            "- - -",
            "? ",
            "[a",
            "[[",
            "a = \"\"\"",
            "a = [",
            "0x",
            "1e+",
            "1..",
            "é: ü",
            "\u{1F600} = \u{1F600}",
            "key:",
            ":",
            "::",
            "=",
            "a=",
            "=b",
            "#",
            ";",
            "/",
            "/?",
            "&",
            "|",
            ">",
            "\\",
            "r\"",
            "f'''",
            "@",
            "@x",
            "\r",
            "\n",
            "\r\n\r\n",
            "2024-",
            "12:",
            "1,",
            "0x1",
            "http://",
            "*a",
            "&",
            "!",
            "!!",
            "{",
            "}",
            "]",
            "a: [b, {c: d",
            "\t- x",
        ];
        for lang in [Lang::Yaml, Lang::Toml, Lang::Ini, Lang::PowerShell, Lang::Batch, Lang::Python, Lang::Log] {
            for a in nasty {
                for b in nasty {
                    let src = format!("{a}{b}\n{b} {a}");
                    let s: Vec<u16> = src.encode_utf16().collect();
                    // in one go, and cut anywhere
                    for cut in 0..=s.len() {
                        let mut st = 0;
                        let last = core::cell::Cell::new(0);
                        let mut check = |i: usize, j: usize, _t: T| {
                            assert!(
                                i >= last.get() && j > i && j <= s.len(),
                                "{lang:?} {src:?} cut at {cut}: {i}..{j} after {}",
                                last.get()
                            );
                            last.set(j);
                        };
                        lex(lang, &s, 0, cut, &mut st, &mut check);
                        last.set(last.get().min(cut));
                        lex(lang, &s, cut, s.len(), &mut st, &mut check);
                    }
                }
            }
        }
    }
}
