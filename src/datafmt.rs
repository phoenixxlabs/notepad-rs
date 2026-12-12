//! Format document for settings files: TOML, INI and YAML.
//!
//! These are data, so the rule is stricter than for code: nothing but blank may change. Each formatter
//! reads its own result back and gives the text up unless the two say the same thing.
//!
//! Nothing is kept: what a formatter allocates is freed (or handed over) when it returns.

use crate::code::Fail;

const TAB: u16 = 9;
const LF: u16 = 10;
const CR: u16 = 13;
const SP: u16 = 32;
const DIFFERENT: &str = "the result did not read back the same, so nothing was changed";

pub(crate) fn blank(c: u16) -> bool {
    c == SP || c == TAB
}

fn ch(c: u16) -> u8 {
    if c < 128 { c as u8 } else { 0 }
}

/// The lines of `s`, each without its line break.
pub(crate) fn lines(s: &[u16]) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut a = 0;
    std::iter::from_fn(move || {
        if a >= s.len() {
            return None;
        }
        let end = s[a..].iter().position(|&c| c == LF).map_or(s.len(), |k| a + k);
        let e = if end > a && s[end - 1] == CR { end - 1 } else { end };
        let r = (a, e);
        a = end + 1;
        Some(r)
    })
}

pub(crate) fn trim(t: &[u16]) -> &[u16] {
    let a = t.iter().position(|&c| !blank(c)).unwrap_or(t.len());
    let e = t.iter().rposition(|&c| !blank(c)).map_or(a, |k| k + 1);
    &t[a..e]
}

pub(crate) fn trim_end(t: &[u16]) -> &[u16] {
    &t[..t.iter().rposition(|&c| !blank(c)).map_or(0, |k| k + 1)]
}

fn pop_blank(out: &mut Vec<u16>) {
    while out.last().is_some_and(|&c| blank(c)) {
        out.pop();
    }
}

pub(crate) fn br(out: &mut Vec<u16>) {
    out.extend_from_slice(&[CR, LF]);
}

/// Take the blank lines off the end and close the last line.
fn finish(mut out: Vec<u16>) -> Vec<u16> {
    while out.last().is_some_and(|&c| c == CR || c == LF || blank(c)) {
        out.pop();
    }
    if !out.is_empty() {
        br(&mut out);
    }
    out
}

fn ends_blank_line(out: &[u16]) -> bool {
    out.is_empty() || out.ends_with(&[CR, LF, CR, LF])
}

// ---- TOML -------------------------------------------------------------------------------------------------

/// What a TOML text says, with the blank that means nothing left out: strings and comments whole,
/// everything else without spaces, and one line break where there were any.
fn toml_sig(s: &[u16]) -> Vec<u16> {
    let mut v = Vec::with_capacity(s.len());
    let n = s.len();
    let mut i = 0;
    while i < n {
        let c = s[i];
        match ch(c) {
            b'#' => {
                while i < n && s[i] != LF {
                    v.push(s[i]);
                    i += 1;
                }
                while v.last().is_some_and(|&c| blank(c) || c == CR) {
                    v.pop();
                }
                continue;
            }
            q @ (b'"' | b'\'') => {
                let e = toml_string(s, i, q as u16).unwrap_or(n);
                v.extend_from_slice(&s[i..e]);
                i = e;
                continue;
            }
            _ if c == LF => {
                if v.last().is_some_and(|&l| l != LF) {
                    v.push(LF);
                }
            }
            _ if blank(c) || c == CR => {}
            _ => v.push(c),
        }
        i += 1;
    }
    while v.last() == Some(&LF) {
        v.pop();
    }
    v
}

/// The end of the string that starts at `i`; `None` if it never ends.
fn toml_string(s: &[u16], i: usize, q: u16) -> Option<usize> {
    let n = s.len();
    let triple = i + 2 < n && s[i + 1] == q && s[i + 2] == q;
    let mut j = i + if triple { 3 } else { 1 };
    while j < n {
        let c = s[j];
        if c == 0x5C && q == b'"' as u16 {
            j += 2;
            continue;
        }
        if c == q {
            if !triple {
                return Some(j + 1);
            }
            if j + 2 < n && s[j + 1] == q && s[j + 2] == q {
                // up to two more quotes may belong to the text
                let mut e = j + 3;
                while e < n && s[e] == q && e < j + 5 {
                    e += 1;
                }
                return Some(e);
            }
        } else if c == LF && !triple {
            return None;
        }
        j += 1;
    }
    None
}

/// TOML: tables and keys start at the margin, `key = value`, a space after each comma, what is inside
/// an array that runs over lines is indented, one blank line before each table and never two.
pub fn toml(s: &[u16]) -> Result<Vec<u16>, Fail> {
    let n = s.len();
    let mut out: Vec<u16> = Vec::with_capacity(n + n / 8 + 16);
    // the brackets that are open: `[` or `{`
    let mut open: Vec<u8> = Vec::new();
    let mut i = 0;
    let mut blanks = 0;
    while i < n {
        // one line
        let ends = |from: usize| {
            let lf = s[from..].iter().position(|&c| c == LF).map_or(n, |k| from + k);
            (if lf > from && s[lf - 1] == CR { lf - 1 } else { lf }, lf + 1)
        };
        let (end, mut next) = ends(i);
        let mut p = i;
        while p < end && blank(s[p]) {
            p += 1;
        }
        if p >= end {
            blanks += 1;
            i = next;
            continue;
        }
        let first = ch(s[p]);
        let header = open.is_empty() && first == b'[';
        if !out.is_empty() {
            let last_line = {
                let e = out.len().saturating_sub(2);
                let a = out[..e].iter().rposition(|&c| c == LF).map_or(0, |k| k + 1);
                trim(&out[a..e])
            };
            let after_entry = !last_line.is_empty() && !matches!(ch(last_line[0]), b'#' | b'[');
            if (blanks > 0 || (header && after_entry)) && !ends_blank_line(&out) {
                br(&mut out);
            }
        }
        blanks = 0;
        // closers at the start of the line step out first
        let mut closing = 0;
        let mut q = p;
        while q < end && matches!(ch(s[q]), b']' | b'}') && closing < open.len() {
            closing += 1;
            q += 1;
            while q < end && blank(s[q]) {
                q += 1;
            }
        }
        out.extend(std::iter::repeat_n(SP, 4 * (open.len() - closing)));
        if header {
            // a table's name: as it is
            let mut e = p;
            while e < end && s[e] != b'#' as u16 {
                if matches!(ch(s[e]), b'"' | b'\'') {
                    e = toml_string(s, e, s[e]).filter(|&x| x <= end).ok_or((e, "a string that never ends"))?;
                } else {
                    e += 1;
                }
            }
            out.extend_from_slice(trim_end(&s[p..e]));
            if e < end {
                out.push(SP);
                out.extend_from_slice(trim_end(&s[e..end]));
            }
            br(&mut out);
            i = next;
            continue;
        }
        // has the `=` of this line been passed (in a table, of this key)?
        let mut valued = !open.is_empty() && open.last() == Some(&b'[');
        let mut k = p;
        let mut stop = end;
        while k < stop {
            let c = s[k];
            match ch(c) {
                b'#' => {
                    if out.last().is_some_and(|&l| l != LF && !blank(l)) {
                        out.push(SP);
                    }
                    out.extend_from_slice(&s[k..stop]);
                    k = stop;
                }
                b'"' | b'\'' => {
                    let e = toml_string(s, k, c).ok_or((k, "a string that never ends"))?;
                    out.extend_from_slice(&s[k..e]);
                    k = e;
                    if e > stop {
                        // a string over several lines: the line ends where the string's last line does
                        (stop, next) = ends(e);
                    }
                }
                b'=' if !valued => {
                    valued = true;
                    if !out.last().is_some_and(|&l| blank(l)) {
                        out.push(SP);
                    }
                    out.push(c);
                    k += 1;
                    if k < stop && !blank(s[k]) {
                        out.push(SP);
                    }
                }
                b'[' | b'{' => {
                    open.push(ch(c));
                    valued = ch(c) == b'[';
                    out.push(c);
                    k += 1;
                }
                b']' | b'}' => {
                    if open.pop().is_none() {
                        return Err((k, "a bracket that closes nothing"));
                    }
                    valued = true;
                    out.push(c);
                    k += 1;
                }
                b',' => {
                    pop_blank(&mut out);
                    out.push(c);
                    k += 1;
                    valued = open.last() == Some(&b'[');
                    if k < stop && !blank(s[k]) {
                        out.push(SP);
                    }
                }
                _ => {
                    out.push(c);
                    k += 1;
                }
            }
        }
        pop_blank(&mut out);
        br(&mut out);
        i = next;
    }
    if !open.is_empty() {
        return Err((n, "a bracket that is never closed"));
    }
    let out = finish(out);
    if toml_sig(s) != toml_sig(&out) {
        return Err((0, DIFFERENT));
    }
    Ok(out)
}

// ---- INI --------------------------------------------------------------------------------------------------

/// The settings files whose spaces round `=` mean nothing. In the others (`.env`, `.reg`, `.inf`,
/// `.conf`, `.url`...) a space can be part of a value, so those are not reformatted at all.
pub fn ini_known(ext: &str) -> bool {
    matches!(ext, "" | "ini" | "cfg" | "editorconfig" | "gitconfig" | "gitmodules" | "gitattributes")
}

/// INI: `key = value`, one blank line before each `[section]` and never two, no blank at line ends.
/// Indented lines are left alone: in many of these files they carry on the value above.
pub fn ini(s: &[u16]) -> Result<Vec<u16>, Fail> {
    let sections = lines(s).any(|(a, e)| trim(&s[a..e]).first() == Some(&(b'[' as u16)));
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + s.len() / 8 + 16);
    let mut blanks = 0;
    let mut entry_before = false;
    for (a, e) in lines(s) {
        let line = trim_end(&s[a..e]);
        if line.is_empty() {
            blanks += 1;
            continue;
        }
        let first = ch(line[0]);
        if !out.is_empty() && (blanks > 0 || (first == b'[' && entry_before)) && !ends_blank_line(&out) {
            br(&mut out);
        }
        blanks = 0;
        entry_before = !matches!(first, b';' | b'#' | b'[');
        let eq = line.iter().position(|&c| c == b'=' as u16);
        match eq {
            Some(k)
                if sections && entry_before && !blank(line[0]) && !line[..k].contains(&(b'"' as u16)) && !trim(&line[..k]).is_empty() =>
            {
                out.extend_from_slice(&line[..k]);
                if !blank(line[k - 1]) {
                    out.push(SP);
                }
                out.push(line[k]);
                if k + 1 < line.len() && !blank(line[k + 1]) {
                    out.push(SP);
                }
                out.extend_from_slice(&line[k + 1..]);
            }
            _ => out.extend_from_slice(line),
        }
        br(&mut out);
    }
    let out = finish(out);
    let sig = |t: &[u16]| -> Vec<u16> {
        let mut v = Vec::with_capacity(t.len());
        for (a, e) in lines(t) {
            let l = trim_end(&t[a..e]);
            if l.is_empty() {
                continue;
            }
            // the blank a line starts with is kept: it can mean "the value goes on"
            let lead = l.iter().position(|&c| !blank(c)).unwrap_or(0);
            v.extend_from_slice(&l[..lead]);
            v.extend(l[lead..].iter().filter(|&&c| !blank(c)));
            v.push(LF);
        }
        v
    };
    if sig(s) != sig(&out) {
        return Err((0, DIFFERENT));
    }
    Ok(out)
}

// ---- YAML -------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Y {
    Blank,
    Comment,
    /// A line of the document's tree.
    Node,
    /// The rest of a quoted text or of `[...]`, `{...}` that began on a line above.
    Cont,
    /// A line of a `|` or `>` text.
    Text,
    /// `---`, `...`, `%YAML`.
    Marker,
}

struct YLine {
    a: usize,
    e: usize,
    /// The spaces it starts with, and how many it gets.
    lead: usize,
    new: usize,
    kind: Y,
    /// How it sits in the tree: levels closed, and whether it opened one.
    shape: (u16, bool),
    /// The blank at its end means nothing.
    trim: bool,
}

enum Mode {
    Normal,
    Quoted { q: u16, delta: isize },
    Flow { depth: i32, q: u16, delta: isize },
    Block { parent: isize, first: Option<usize>, fixed: Option<isize>, target: usize, shift: isize },
}

/// The place after the quote that closes a quoted text, looking from `from`.
fn y_close(t: &[u16], from: usize, q: u16) -> Option<usize> {
    let mut i = from;
    while i < t.len() {
        if t[i] == 0x5C && q == b'"' as u16 {
            i += 2;
            continue;
        }
        if t[i] == q {
            if q == b'\'' as u16 && t.get(i + 1) == Some(&q) {
                i += 2;
                continue;
            }
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// Walk a line of `[...]` / `{...}` from `from`.
fn y_flow(t: &[u16], from: usize, depth: &mut i32, q: &mut u16) {
    let mut i = from;
    while i < t.len() {
        let c = t[i];
        if *q != 0 {
            match y_close(t, i, *q) {
                Some(e) => {
                    *q = 0;
                    i = e;
                    continue;
                }
                None => return,
            }
        }
        match ch(c) {
            b'#' if i == 0 || blank(t[i - 1]) => return,
            b'"' | b'\'' => {
                // a quote opens a text only where a value can start
                let before = t[..i].iter().rev().find(|&&x| !blank(x)).map_or(b',', |&x| ch(x));
                if matches!(before, b'[' | b'{' | b',' | b':') {
                    *q = c;
                }
            }
            b'[' | b'{' => *depth += 1,
            b']' | b'}' => {
                *depth -= 1;
                if *depth <= 0 {
                    return;
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// Is a `|` or `>` text announced at `v`? `Some(true)`: with its indent written out (`|2`).
fn y_block(t: &[u16], v: usize) -> Option<bool> {
    if !matches!(t.get(v).map(|&c| ch(c)), Some(b'|' | b'>')) {
        return None;
    }
    let mut j = v + 1;
    let mut explicit = false;
    while j < t.len() && matches!(ch(t[j]), b'+' | b'-' | b'0'..=b'9') {
        explicit |= matches!(ch(t[j]), b'1'..=b'9');
        j += 1;
    }
    let rest = &t[j..];
    let r = trim(rest);
    (r.is_empty() || (r[0] == b'#' as u16 && rest.first().is_some_and(|&c| blank(c)))).then_some(explicit)
}

fn yaml_scan(s: &[u16]) -> Result<Vec<YLine>, Fail> {
    let mut v: Vec<YLine> = Vec::with_capacity(s.len() / 24 + 8);
    // the indents that are open: (as it was, as it will be)
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut waiting: Vec<usize> = Vec::new();
    let mut mode = Mode::Normal;
    for (a, e) in lines(s) {
        let lead = s[a..e].iter().position(|&c| c != SP).unwrap_or(e - a);
        let t = &s[a + lead..e];
        let empty = t.iter().all(|&c| blank(c));
        let mut line = YLine { a, e, lead, new: lead, kind: Y::Node, shape: (0, false), trim: true };
        let marker = lead == 0
            && t.len() >= 3
            && (t.starts_with(&[45, 45, 45]) || t.starts_with(&[46, 46, 46]))
            && t.get(3).is_none_or(|&c| blank(c));
        // inside a `|` text?
        if let Mode::Block { parent, first, fixed, target, shift } = &mut mode {
            let inside = if empty {
                true
            } else if marker && *parent < 0 {
                false
            } else {
                match *first {
                    Some(f) => lead >= f,
                    None => lead as isize > *parent,
                }
            };
            if inside {
                if first.is_none() && !empty {
                    let f = if fixed.is_some() { (*parent + 1) as usize } else { lead };
                    *first = Some(f);
                    *shift = fixed.unwrap_or(*target as isize - lead as isize);
                }
                line.kind = Y::Text;
                line.trim = false;
                line.new = match *first {
                    Some(f) if lead >= f => (lead as isize + *shift).max(0) as usize,
                    _ => 0,
                };
                if empty && line.new == 0 {
                    line.lead = e - a;
                }
                v.push(line);
                continue;
            }
            mode = Mode::Normal;
        }
        if empty {
            line.kind = Y::Blank;
            line.lead = e - a;
            line.new = 0;
            if !matches!(mode, Mode::Normal) {
                // a blank line inside a quoted text is a line break of that text
                line.kind = Y::Cont;
            }
            v.push(line);
            continue;
        }
        match &mut mode {
            Mode::Quoted { q, delta } => {
                line.kind = Y::Cont;
                line.new = (lead as isize + *delta).max(0) as usize;
                line.trim = false;
                if y_close(t, 0, *q).is_some() {
                    mode = Mode::Normal;
                }
                v.push(line);
                continue;
            }
            Mode::Flow { depth, q, delta } => {
                line.kind = Y::Cont;
                line.new = (lead as isize + *delta).max(0) as usize;
                let was_quoted = *q != 0;
                y_flow(t, 0, depth, q);
                line.trim = !was_quoted && *q == 0;
                if *depth <= 0 && *q == 0 {
                    mode = Mode::Normal;
                }
                v.push(line);
                continue;
            }
            _ => {}
        }
        if t[0] == TAB {
            return Err((a, "a tab indents this line, which YAML does not allow"));
        }
        if t[0] == b'#' as u16 {
            line.kind = Y::Comment;
            match stack.iter().rev().find(|x| x.0 == lead) {
                Some(x) => line.new = x.1,
                None => waiting.push(v.len()),
            }
            v.push(line);
            continue;
        }
        if marker || (lead == 0 && t[0] == b'%' as u16) {
            line.kind = Y::Marker;
            stack.clear();
            for j in waiting.drain(..) {
                v[j].new = 0;
            }
            // `--- |` announces a text that may start at the margin
            if marker {
                let mut p = 3;
                while p < t.len() && blank(t[p]) {
                    p += 1;
                }
                if y_block(t, p).is_some() {
                    mode = Mode::Block { parent: -1, first: None, fixed: Some(0), target: 0, shift: 0 };
                }
            }
            v.push(line);
            continue;
        }
        // a line of the tree
        let mut pops = 0u16;
        while stack.last().is_some_and(|x| x.0 > lead) {
            stack.pop();
            pops += 1;
        }
        let mut pushed = false;
        let new = match stack.last() {
            Some(x) if x.0 == lead => x.1,
            top => {
                let n = top.map_or(0, |x| x.1 + 2);
                stack.push((lead, n));
                pushed = true;
                n
            }
        };
        line.new = new;
        let delta = new as isize - lead as isize;
        for j in waiting.drain(..) {
            v[j].new = new;
        }
        // `- `, `? `, `: ` each open an indent of their own, where the text after them starts
        let mut p = 0;
        let mut inner = (lead, new);
        let mut dashes = 0u16;
        while p < t.len() && matches!(ch(t[p]), b'-' | b'?' | b':') && t.get(p + 1).is_none_or(|&c| c == SP) {
            let mut q = p + 1;
            while q < t.len() && t[q] == SP {
                q += 1;
            }
            dashes += 1;
            if q >= t.len() {
                p = q;
                break;
            }
            inner = (lead + p, new + p);
            stack.push((lead + q, new + q));
            p = q;
        }
        line.shape = (pops, pushed);
        line.shape.0 += dashes << 8;
        if p >= t.len() {
            v.push(line);
            continue;
        }
        // what starts here: a text announced by `|`, a key, or a value
        let mut start = p;
        let mut key = false;
        if y_block(t, p).is_none() {
            let c = ch(t[p]);
            if c == b'"' || c == b'\'' {
                match y_close(t, p + 1, t[p]) {
                    None => {
                        mode = Mode::Quoted { q: t[p], delta };
                        line.trim = false;
                        v.push(line);
                        continue;
                    }
                    Some(r) => {
                        let mut r2 = r;
                        while r2 < t.len() && blank(t[r2]) {
                            r2 += 1;
                        }
                        if r2 < t.len() && t[r2] == b':' as u16 && t.get(r2 + 1).is_none_or(|&c| blank(c)) {
                            key = true;
                            start = r2 + 1;
                        } else {
                            v.push(line);
                            continue;
                        }
                    }
                }
            } else if c == b'[' || c == b'{' {
                let (mut depth, mut q) = (0, 0);
                y_flow(t, p, &mut depth, &mut q);
                if depth > 0 || q != 0 {
                    mode = Mode::Flow { depth, q, delta };
                    line.trim = q == 0;
                }
                v.push(line);
                continue;
            } else {
                let mut i = p;
                while i < t.len() {
                    if t[i] == b'#' as u16 && i > p && blank(t[i - 1]) {
                        break;
                    }
                    if t[i] == b':' as u16 && t.get(i + 1).is_none_or(|&c| blank(c)) {
                        key = true;
                        start = i + 1;
                        break;
                    }
                    i += 1;
                }
                if !key {
                    v.push(line);
                    continue;
                }
            }
        }
        if key {
            inner = (lead + p, new + p);
        }
        // after the key: anchors and tags, then the value
        let mut x = start;
        loop {
            while x < t.len() && blank(t[x]) {
                x += 1;
            }
            if x < t.len() && matches!(ch(t[x]), b'&' | b'!') {
                while x < t.len() && !blank(t[x]) {
                    x += 1;
                }
            } else {
                break;
            }
        }
        if x < t.len() {
            if let Some(explicit) = y_block(t, x) {
                mode =
                    Mode::Block { parent: inner.0 as isize, first: None, fixed: explicit.then_some(delta), target: inner.1 + 2, shift: 0 };
            } else if matches!(ch(t[x]), b'"' | b'\'') {
                if y_close(t, x + 1, t[x]).is_none() {
                    mode = Mode::Quoted { q: t[x], delta };
                    line.trim = false;
                }
            } else if matches!(ch(t[x]), b'[' | b'{') {
                let (mut depth, mut q) = (0, 0);
                y_flow(t, x, &mut depth, &mut q);
                if depth > 0 || q != 0 {
                    mode = Mode::Flow { depth, q, delta };
                    line.trim = q == 0;
                }
            }
        }
        v.push(line);
    }
    for j in waiting {
        v[j].new = 0;
    }
    Ok(v)
}

/// YAML: every level is indented two spaces more than the one it is in (a list may stay level with its
/// key, as it was); no blank at line ends. Only the spaces lines start with change: the text of a `|`
/// block moves as one piece, and what is inside quotes is never touched.
pub fn yaml(s: &[u16]) -> Result<Vec<u16>, Fail> {
    let v = yaml_scan(s)?;
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + s.len() / 8 + 16);
    for l in &v {
        let t = &s[l.a + l.lead.min(l.e - l.a)..l.e];
        if l.kind != Y::Blank {
            out.extend(std::iter::repeat_n(SP, l.new));
            out.extend_from_slice(if l.trim { trim_end(t) } else { t });
        }
        br(&mut out);
    }
    // the end of the file belongs to a `|` text that ends there
    let last = v.iter().rev().find(|l| l.kind != Y::Blank).map(|l| l.kind);
    if last == Some(Y::Text) {
        if !s.ends_with(&[LF]) {
            out.truncate(out.len() - 2);
        }
    } else {
        out = finish(out);
    }
    // read it back: the same lines, in the same places of the tree, and nothing left to move
    let w = yaml_scan(&out).map_err(|_| (0, DIFFERENT))?;
    let mut b = w.iter();
    for x in v.iter() {
        if x.kind == Y::Blank && last != Some(Y::Text) {
            continue;
        }
        let y = loop {
            match b.next() {
                Some(y) if y.kind == Y::Blank && last != Some(Y::Text) => continue,
                Some(y) => break y,
                None => return Err((x.a, DIFFERENT)),
            }
        };
        let tx = &s[x.a + x.lead.min(x.e - x.a)..x.e];
        let ty = &out[y.a + y.lead.min(y.e - y.a)..y.e];
        let same = if x.trim { trim_end(tx) == trim_end(ty) } else { tx == ty };
        if x.kind != y.kind || x.shape != y.shape || !same || (y.kind != Y::Blank && (y.new != y.lead || y.lead != x.new)) {
            return Err((x.a, DIFFERENT));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(t: &str) -> Vec<u16> {
        t.replace('\n', "\r\n").encode_utf16().collect()
    }
    fn run(f: fn(&[u16]) -> Result<Vec<u16>, Fail>, t: &str) -> String {
        let o = f(&u(t)).unwrap_or_else(|e| panic!("{e:?}"));
        let again = f(&o).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(String::from_utf16_lossy(&o), String::from_utf16_lossy(&again), "formatting twice changed it again");
        String::from_utf16_lossy(&o).replace("\r\n", "\n")
    }

    #[test]
    fn toml_layout() {
        assert_eq!(
            run(
                toml,
                "  [package]\nname=\"a\"   \nversion   = \"1\"\n\n\n\n[deps]\nx={version=\"1\",features=[\"a\",\"b\"]}\ny = [\n\"a\",   # one\n  \"b\"\n]\n"
            ),
            "[package]\nname = \"a\"\nversion   = \"1\"\n\n[deps]\nx = {version = \"1\", features = [\"a\", \"b\"]}\ny = [\n    \"a\",   # one\n    \"b\"\n]\n"
        );
        let keep = "a = \"\"\"\n  x = 1 ,2\n\"\"\"\nb = 'c=d,e'\n";
        assert_eq!(run(toml, keep), keep);
    }

    #[test]
    fn ini_layout() {
        assert_eq!(
            run(ini, "[a]\nx=1\ny =2  \n[b]\n; note\nz= 3\n\n\n\nlong = a\n   b\n"),
            "[a]\nx = 1\ny = 2\n\n[b]\n; note\nz = 3\n\nlong = a\n   b\n"
        );
        // no section: these may be read by a shell
        assert_eq!(run(ini, "A=1\nB=2\n"), "A=1\nB=2\n");
    }

    #[test]
    fn yaml_layout() {
        assert_eq!(
            run(
                yaml,
                "a:\n    b: 1   \n    c:\n        - x\n        -   y: 1\n            z: 2\n    # note\n    d: |\n        text\n          more\n\n        end\ne:\n- 1\n- 2\n"
            ),
            "a:\n  b: 1\n  c:\n    - x\n    -   y: 1\n        z: 2\n  # note\n  d: |\n    text\n      more\n\n    end\ne:\n- 1\n- 2\n"
        );
        let keep = "a: \"one\n    two\"\nb: [1,\n  2]\nc: |2\n    kept\n";
        assert_eq!(run(yaml, keep), keep);
    }

    #[test]
    fn yaml_that_is_left_alone() {
        assert!(yaml(&u("a:\n\tb: 1\n")).is_err());
    }
}
