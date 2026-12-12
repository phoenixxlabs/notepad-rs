//! Format document for languages whose blocks open and close with words: Lua (`function` ... `end`),
//! Ruby (`def` ... `end`), the shell (`if` ... `fi`, `do` ... `done`, `case` ... `esac`) and CMake
//! (`if()` ... `endif()`); and for batch files, whose blocks are in brackets.
//!
//! In these languages the blank a line starts with means nothing, so that is all this changes: each
//! line is indented by the blocks and brackets it is in. Nothing else moves. Strings, here-documents
//! and comments that run over lines are one token each and are copied as they are.
//!
//! Every opening word must find its closing word. If one does not (a word this took for a keyword and
//! was not, or the other way round), the text is left exactly as it was; so is it if the result does
//! not read back as the same tokens on the same lines.
//!
//! Nothing is kept: the token list and the result are freed (or handed over) when `run` returns.

use crate::bracefmt::same;
use crate::code::{Fail, K, Profile, Tok, blank, has_word, tokens};

const CR: u16 = 13;
const LF: u16 = 10;
const SP: u16 = 0x20;
const TAB: u16 = 9;
const NO_OPEN: &str = "a word or bracket that closes a block which was never opened";
const NO_CLOSE: &str = "a block that is never closed";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Lua,
    Ruby,
    Shell,
    CMake,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    None,
    Open,
    /// Opens a block that a `case` word started (Ruby): `when` sits level with it.
    OpenCase,
    Close,
    /// `else`: belongs to the block it is in, and sits level with the word that opened it.
    Mid,
    /// `when`: the same, but only in a `case`.
    MidCase,
}

#[derive(Clone, Copy)]
struct Frame {
    /// `w` a block opened by a word, `c` a shell `case`, `p` the commands after one of its patterns,
    /// or the bracket that opened it.
    kind: u8,
    /// The indent of the line it was opened on.
    base: i32,
    at: u32,
    /// Ruby: opened by `case`. Shell `case`: its `in` has been passed.
    flag: bool,
    /// Shell `case`: brackets open inside a pattern, and whether the pattern has begun.
    nest: u16,
    begun: bool,
}

fn comment(t: &Tok) -> bool {
    matches!(t.k, K::LineC | K::BlockC)
}

fn word(s: &[u16], t: &Tok, set: &str, nocase: bool) -> bool {
    t.k == K::Word && has_word(set, t.text(s), nocase)
}

fn one_of(s: &[u16], t: &Tok, set: &[&str]) -> bool {
    matches!(t.k, K::P | K::Word) && set.iter().any(|w| t.is(s, w))
}

fn glued(a: &Tok, b: &Tok) -> bool {
    a.b == b.a
}

fn bracket(s: &[u16], t: &Tok) -> u8 {
    if t.k == K::P && t.b - t.a == 1 && s[t.a as usize] < 128 { s[t.a as usize] as u8 } else { 0 }
}

// ---- Ruby ---------------------------------------------------------------------------------------------

/// `def name = value` and `def name(a) = value` have no `end`.
fn ruby_endless(s: &[u16], v: &[Tok], i: usize) -> bool {
    let mut j = i + 1;
    if v.get(j + 1).is_some_and(|n| n.p(s, ".")) {
        j += 2;
    }
    if !v.get(j).is_some_and(|n| n.k == K::Word && n.nl == 0) {
        return false;
    }
    j += 1;
    if v.get(j).is_some_and(|n| (n.p(s, "?") || n.p(s, "!")) && glued(&v[j - 1], n)) {
        j += 1;
    }
    // `def name=(value)` sets: that one has an `end`
    if v.get(j).is_some_and(|n| n.p(s, "=") && glued(&v[j - 1], n)) && v.get(j + 1).is_some_and(|n| n.p(s, "(") && glued(&v[j], n)) {
        return false;
    }
    if v.get(j).is_some_and(|n| n.p(s, "(") && n.nl == 0) {
        let mut depth = 0;
        while let Some(n) = v.get(j) {
            match bracket(s, n) {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            j += 1;
            if depth == 0 {
                break;
            }
        }
    }
    v.get(j).is_some_and(|n| n.nl == 0 && n.p(s, "="))
}

fn ruby_role(s: &[u16], v: &[Tok], i: usize, first: bool, loop_do: &mut bool) -> Role {
    let t = &v[i];
    if t.k != K::Word {
        return Role::None;
    }
    let prev = if first { None } else { Some(&v[i - 1]) };
    // names that only look like keywords: `x.class`, `:end`, `def end`, `if: 1`
    if let Some(a) = prev
        && ((a.k == K::P && (a.is(s, ".") || a.is(s, "&.") || a.is(s, "::")))
            || (a.p(s, ":") && glued(a, t))
            || (a.k == K::Word && a.is(s, "def")))
    {
        return Role::None;
    }
    if v.get(i + 1).is_some_and(|n| n.nl == 0 && n.p(s, ":") && glued(t, n)) {
        return Role::None;
    }
    if t.is(s, "end") {
        return Role::Close;
    }
    if first && one_of(s, t, &["else", "elsif", "rescue", "ensure"]) {
        return Role::Mid;
    }
    if first && one_of(s, t, &["when", "in"]) {
        return Role::MidCase;
    }
    if t.is(s, "do") {
        if *loop_do {
            *loop_do = false;
            return Role::None;
        }
        return Role::Open;
    }
    if t.is(s, "def") {
        return if ruby_endless(s, v, i) { Role::None } else { Role::Open };
    }
    if t.is(s, "case") {
        return Role::OpenCase;
    }
    if one_of(s, t, &["class", "module", "begin"]) {
        return Role::Open;
    }
    if one_of(s, t, &["if", "unless", "while", "until", "for"]) {
        // after a value these only say when the line before them runs: `return if done`
        let opens = match prev {
            None => true,
            Some(a) if a.k == K::P => {
                let suffix = (a.is(s, "?") || a.is(s, "!")) && i >= 2 && v[i - 2].k == K::Word && glued(&v[i - 2], a);
                !matches!(bracket(s, a), b')' | b']' | b'}') && !suffix
            }
            Some(a) => a.k == K::Word && one_of(s, a, &["then", "else", "do", "begin"]),
        };
        if opens {
            *loop_do = !t.is(s, "if") && !t.is(s, "unless");
            return Role::Open;
        }
    }
    Role::None
}

// ---- the lines ------------------------------------------------------------------------------------------

fn goes_on(lang: Lang, s: &[u16], a: &Tok, t: &Tok, top: Option<&Frame>) -> bool {
    let in_bracket = top.is_some_and(|f| matches!(f.kind, b'(' | b'[' | b'{'));
    match lang {
        Lang::CMake => false,
        Lang::Shell => {
            const JOIN: &[&str] = &["|", "&&", "||", "|&"];
            !top.is_some_and(|f| f.kind == b'c') && (one_of(s, a, JOIN) || a.p(s, "\\") || one_of(s, t, JOIN))
        }
        Lang::Lua => {
            const ENDS: &[&str] = &["=", "..", "+", "-", "*", "/", "==", "~=", "<", ">", "<=", ">=", "and", "or", "not"];
            const STARTS: &[&str] = &[".", ":", "..", "and", "or"];
            one_of(s, a, ENDS) || one_of(s, t, STARTS) || (a.p(s, ",") && !in_bracket)
        }
        Lang::Ruby => {
            const ENDS: &[&str] =
                &["=", "+=", "-=", "||=", "&&=", "+", "-", "*", "&&", "||", "and", "or", "not", ".", "&.", "\\", "==", "=>", "<<"];
            const STARTS: &[&str] = &[".", "&.", "&&", "||"];
            one_of(s, a, ENDS) || one_of(s, t, STARTS) || (a.p(s, ",") && !in_bracket)
        }
    }
}

/// The indent of every line, in steps (kept at the line's first token).
fn indents(lang: Lang, p: &Profile, s: &[u16], v: &[Tok]) -> Result<Vec<i32>, Fail> {
    let mut ind = vec![0i32; v.len()];
    let mut st: Vec<Frame> = Vec::new();
    let (mut line, mut line_ind, mut leading) = (0usize, 0i32, false);
    let mut loop_do = false;
    let mut sig: Option<usize> = None;
    // the shell: the token after a pattern's `)` starts a command; tokens of a `;;` to pass over
    let (mut after_pattern, mut skip) = (usize::MAX, 0usize);
    let nocase = lang == Lang::CMake;
    for i in 0..v.len() {
        let t = &v[i];
        let first = i == 0 || t.nl > 0;
        let level = st.last().map_or(0, |f| f.base + 1);
        if first {
            line = i;
            loop_do = false;
            line_ind = level;
            leading = !comment(t);
            if !comment(t)
                && let Some(k) = sig
                && goes_on(lang, s, &v[k], t, st.last())
            {
                line_ind += 1;
            }
        }
        if comment(t) {
            ind[line] = line_ind;
            continue;
        }
        sig = Some(i);
        if i < skip {
            continue;
        }
        let frame = |kind: u8, flag: bool, base: i32| Frame { kind, base, at: t.a, flag, nest: 0, begun: false };
        let mut role = Role::None;
        match lang {
            Lang::Lua => {
                if word(s, t, "function if do repeat", false) {
                    role = Role::Open;
                } else if word(s, t, "end until", false) {
                    role = Role::Close;
                } else if first && word(s, t, "else elseif", false) {
                    role = Role::Mid;
                }
            }
            Lang::CMake => {
                if first && t.k == K::Word && v.get(i + 1).is_some_and(|n| n.p(s, "(")) {
                    if word(s, t, "if foreach while function macro block", nocase) {
                        role = Role::Open;
                    } else if word(s, t, "endif endforeach endwhile endfunction endmacro endblock", nocase) {
                        role = Role::Close;
                    } else if word(s, t, "else elseif", nocase) {
                        role = Role::Mid;
                    }
                }
            }
            Lang::Ruby => role = ruby_role(s, v, i, first, &mut loop_do),
            Lang::Shell => {
                // inside `case ... in`, up to each pattern's `)`
                if let Some(f) = st.last_mut().filter(|f| f.kind == b'c') {
                    if !f.flag {
                        f.flag = t.k == K::Word && t.is(s, "in");
                        leading = false;
                    } else if t.k == K::Word && t.is(s, "esac") {
                        role = Role::Close;
                    } else {
                        match bracket(s, t) {
                            b'(' if !f.begun => {}
                            b'(' => f.nest += 1,
                            b')' if f.nest > 0 => f.nest -= 1,
                            b')' => {
                                f.begun = false;
                                st.push(frame(b'p', false, line_ind));
                                after_pattern = i + 1;
                                ind[line] = line_ind;
                                leading = false;
                                continue;
                            }
                            _ => {}
                        }
                        f.begun = true;
                        leading = false;
                    }
                    if role == Role::None {
                        ind[line] = line_ind;
                        continue;
                    }
                } else {
                    // `;;`, `;&`, `;;&` end the commands of a pattern
                    if t.p(s, ";") && v.get(i + 1).is_some_and(|n| glued(t, n) && (n.p(s, ";") || n.p(s, "&"))) {
                        let mut e = i + 2;
                        while v.get(e).is_some_and(|n| glued(&v[e - 1], n) && n.p(s, "&")) {
                            e += 1;
                        }
                        match st.pop() {
                            Some(f) if f.kind == b'p' => {}
                            _ => return Err((t.a as usize, NO_OPEN)),
                        }
                        skip = e;
                        leading = false;
                        ind[line] = line_ind;
                        continue;
                    }
                    let command = first
                        || i == after_pattern
                        || one_of(
                            s,
                            &v[i - 1],
                            &[";", "&&", "||", "|", "&", "(", "{", "!", "then", "do", "else", "elif", "if", "while", "until", "time"],
                        );
                    if command && t.k == K::Word {
                        if t.is(s, "if") {
                            role = Role::Open;
                        } else if t.is(s, "case") {
                            role = Role::OpenCase;
                        } else if t.is(s, "do") {
                            if first {
                                line_ind = level;
                            }
                            role = Role::Open;
                        } else if first && one_of(s, t, &["then", "else", "elif"]) {
                            role = Role::Mid;
                        } else if one_of(s, t, &["fi", "done", "esac"]) {
                            role = Role::Close;
                        }
                    }
                }
            }
        }
        match role {
            Role::Open => {
                st.push(frame(b'w', false, line_ind));
                leading = false;
            }
            Role::OpenCase => {
                st.push(frame(if lang == Lang::Shell { b'c' } else { b'w' }, lang == Lang::Ruby, line_ind));
                leading = false;
            }
            Role::Close => {
                // `esac` also ends the commands of the last pattern
                if lang == Lang::Shell && t.is(s, "esac") {
                    if st.last().is_some_and(|f| f.kind == b'p') {
                        st.pop();
                    }
                    if !st.last().is_some_and(|f| f.kind == b'c') {
                        return Err((t.a as usize, NO_OPEN));
                    }
                } else if !st.last().is_some_and(|f| f.kind == b'w') {
                    return Err((t.a as usize, NO_OPEN));
                }
                let f = st.pop().ok_or((t.a as usize, NO_OPEN))?;
                if leading {
                    line_ind = f.base;
                }
            }
            Role::Mid | Role::MidCase => {
                match st.last() {
                    Some(f) if f.kind == b'w' && (role == Role::Mid || f.flag) => line_ind = f.base,
                    Some(_) if role == Role::MidCase => {}
                    _ if lang == Lang::Ruby => {}
                    _ => return Err((t.a as usize, NO_OPEN)),
                }
                leading = false;
            }
            Role::None => match bracket(s, t) {
                b @ (b'(' | b'[' | b'{') => {
                    st.push(frame(b, false, line_ind));
                    leading = false;
                }
                b @ (b')' | b']' | b'}') => {
                    let want = match b {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    match st.pop() {
                        Some(f) if f.kind == want => {
                            if leading {
                                line_ind = f.base;
                            }
                        }
                        _ => return Err((t.a as usize, NO_OPEN)),
                    }
                }
                _ => leading = false,
            },
        }
        ind[line] = line_ind;
    }
    let _ = p;
    match st.last() {
        Some(f) => Err((f.at as usize, NO_CLOSE)),
        None => Ok(ind),
    }
}

fn lead(s: &[u16], a: usize) -> Option<&[u16]> {
    let mut i = a;
    while i > 0 && blank(s[i - 1]) {
        i -= 1;
    }
    (i == 0 || s[i - 1] == LF).then(|| &s[i..a])
}

/// The indent step of the text: a tab, or the smallest run of spaces a line starts with.
fn unit(p: &Profile, s: &[u16], v: &[Tok]) -> Vec<u16> {
    let mut least = usize::MAX;
    for (i, t) in v.iter().enumerate().take(4000) {
        if (i == 0 || t.nl > 0)
            && let Some(w) = lead(s, t.a as usize)
            && !w.is_empty()
        {
            if w[0] == TAB {
                return vec![TAB];
            }
            if w.iter().all(|&c| c == SP) {
                least = least.min(w.len());
            }
        }
    }
    match least {
        2..=8 => vec![SP; least],
        _ if p.indent == 0 => vec![TAB],
        _ => vec![SP; p.indent as usize],
    }
}

pub fn run(p: &Profile, s: &[u16]) -> Result<Vec<u16>, Fail> {
    let lang = match p.name {
        "Lua" => Lang::Lua,
        "Ruby" => Lang::Ruby,
        "Shell" => Lang::Shell,
        "CMake" => Lang::CMake,
        _ => return Err((0, "there is no formatter for this language")),
    };
    let v = tokens(p, s)?;
    if v.is_empty() {
        return Ok(s.to_vec());
    }
    // Ruby: what follows a line `__END__` is not program
    let n = if lang == Lang::Ruby {
        v.iter().enumerate().position(|(i, t)| (i == 0 || t.nl > 0) && t.k == K::Word && t.is(s, "__END__")).unwrap_or(v.len())
    } else {
        v.len()
    };
    let ind = indents(lang, p, s, &v[..n])?;
    let unit = unit(p, s, &v[..n]);
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + s.len() / 8 + 16);
    for (i, t) in v[..n].iter().enumerate() {
        if i == 0 || t.nl > 0 {
            for _ in 0..if i == 0 { 0 } else { t.nl } {
                out.extend_from_slice(&[CR, LF]);
            }
            for _ in 0..ind[i].max(0) {
                out.extend_from_slice(&unit);
            }
        } else {
            out.extend_from_slice(&s[v[i - 1].b as usize..t.a as usize]);
        }
        let text = t.text(s);
        let e = if t.k == K::LineC { text.len() - text.iter().rev().take_while(|&&c| blank(c) || c == CR).count() } else { text.len() };
        out.extend_from_slice(&text[..e]);
    }
    if n < v.len() {
        if n > 0 {
            for _ in 0..v[n].nl {
                out.extend_from_slice(&[CR, LF]);
            }
        }
        out.extend_from_slice(&s[v[n].a as usize..]);
    } else {
        out.extend_from_slice(&[CR, LF]);
    }
    same(p, s, &v, &out)?;
    Ok(out)
}

// ---- batch files ----------------------------------------------------------------------------------------

/// Batch files: the lines of a `( ... )` block are indented one step more than the line that opens
/// it. A block is one whose `(` ends a line and whose `)` starts one; nothing else is read into the
/// brackets, and nothing but the blank lines start with changes (a space at the end of a line can be
/// part of a `set`). Lines that carry on after a `^` are left alone.
pub fn batch(s: &[u16]) -> Result<Vec<u16>, Fail> {
    let lines: Vec<(usize, usize)> = crate::datafmt::lines(s).collect();
    let text = |i: usize| -> &[u16] {
        let l = &s[lines[i].0..lines[i].1];
        &l[l.iter().position(|&c| !blank(c)).unwrap_or(l.len())..]
    };
    let starts =
        |t: &[u16], w: &str| t.len() >= w.len() && t.iter().zip(w.bytes()).all(|(&c, b)| c < 128 && (c as u8).eq_ignore_ascii_case(&b));
    let note = |t: &[u16]| {
        let t = t.strip_prefix(&[b'@' as u16]).unwrap_or(t);
        starts(t, "::") || (starts(t, "rem") && t.get(3).is_none_or(|&c| blank(c)))
    };
    // the step: what the first line inside a block has more than the line that opens it
    let mut step: Option<Vec<u16>> = None;
    for i in 0..lines.len().saturating_sub(1) {
        let (a, b) = (&s[lines[i].0..lines[i].1], &s[lines[i + 1].0..lines[i + 1].1]);
        let la = &a[..a.len() - text(i).len()];
        let lb = &b[..b.len() - text(i + 1).len()];
        if a.last() == Some(&(b'(' as u16)) && lb.len() > la.len() && lb.starts_with(la) && !text(i + 1).is_empty() {
            step = Some(lb[la.len()..].to_vec());
            break;
        }
    }
    let step = step.unwrap_or_else(|| vec![SP; 4]);
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + s.len() / 8 + 16);
    // the blank before the line that opened each block
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut carried = false;
    for i in 0..lines.len() {
        let l = &s[lines[i].0..lines[i].1];
        let t = text(i);
        let was_carried = carried;
        carried = !note(t) && t.iter().rev().take_while(|&&c| c == b'^' as u16).count() % 2 == 1;
        if was_carried || t.is_empty() {
            out.extend_from_slice(l);
            out.extend_from_slice(&[CR, LF]);
            continue;
        }
        let remark = note(t);
        if !remark && t[0] == b')' as u16 && open.pop().is_none() {
            return Err((lines[i].0, NO_OPEN));
        }
        let from = out.len();
        match open.last() {
            // inside a block: the opening line's blank, and a step for each block open since
            Some(_) => {
                let (a, e) = open[0];
                out.extend_from_within(a..e);
                for _ in 0..open.len() {
                    out.extend_from_slice(&step);
                }
            }
            None => out.extend_from_slice(&l[..l.len() - t.len()]),
        }
        let lead_end = out.len();
        out.extend_from_slice(t);
        out.extend_from_slice(&[CR, LF]);
        if !remark && !carried && crate::datafmt::trim_end(t).last() == Some(&(b'(' as u16)) {
            open.push(if open.is_empty() { (from, lead_end) } else { open[0] });
        }
    }
    if !open.is_empty() {
        return Err((s.len(), NO_CLOSE));
    }
    if !s.ends_with(&[LF]) && out.len() >= 2 {
        out.truncate(out.len() - 2);
    }
    // read it back: the same lines, but for the blank they start with
    let after: Vec<(usize, usize)> = crate::datafmt::lines(&out).collect();
    let cut = |t: &[u16]| t.iter().position(|&c| !blank(c)).unwrap_or(t.len());
    let same = after.len() == lines.len()
        && lines.iter().zip(&after).all(|(&(a, e), &(c, d))| {
            let (x, y) = (&s[a..e], &out[c..d]);
            x[cut(x)..] == y[cut(y)..]
        });
    if !same {
        return Err((0, "the result did not read back the same, so nothing was changed"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tests::{prof, u};

    fn f(name: &str, src: &str) -> String {
        let p = prof(name);
        let o = run(p, &u(src)).unwrap_or_else(|e| panic!("{e:?}"));
        let again = run(p, &o).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(String::from_utf16_lossy(&o), String::from_utf16_lossy(&again), "formatting twice changed it again");
        String::from_utf16_lossy(&o).replace("\r\n", "\n")
    }

    #[test]
    fn lua() {
        assert_eq!(
            f(
                "Lua",
                "local function f(a)\nif a then\nreturn 1\nelseif b then\nfor i = 1, 2 do\nprint(i)\nend\nelse\nrepeat\nx()\nuntil y\nend\nend\nt = {\na = 1,\nf = function()\nreturn 2\nend,\n}\n"
            ),
            "local function f(a)\n    if a then\n        return 1\n    elseif b then\n        for i = 1, 2 do\n            print(i)\n        end\n    else\n        repeat\n            x()\n        until y\n    end\nend\nt = {\n    a = 1,\n    f = function()\n        return 2\n    end,\n}\n"
        );
    }

    #[test]
    fn ruby() {
        assert_eq!(
            f(
                "Ruby",
                "class A\ndef b(x)\nreturn 1 if x.nil?\nc = if x\n2\nelse\n3\nend\n[1].each do |i|\nputs i\nend\ncase c\nwhen 2\nd\nend\nend\ndef e = 5\ndef f=(v)\n@f = v\nend\nend\n"
            ),
            "class A\n  def b(x)\n    return 1 if x.nil?\n    c = if x\n      2\n    else\n      3\n    end\n    [1].each do |i|\n      puts i\n    end\n    case c\n    when 2\n      d\n    end\n  end\n  def e = 5\n  def f=(v)\n    @f = v\n  end\nend\n"
        );
    }

    #[test]
    fn shell() {
        assert_eq!(
            f(
                "Shell",
                "#!/bin/sh\nif [ -f a ]; then\necho done\nelif b\nthen\nfor x in 1 2\ndo\ncase $x in\n1|2)\necho \\) ${y#\\\"}\n;;\n*) z ;;\nesac\ndone\nfi\ncat <<EOF\n  kept\nEOF\nf() {\ng |\nh\n}\n"
            ),
            "#!/bin/sh\nif [ -f a ]; then\n    echo done\nelif b\nthen\n    for x in 1 2\n    do\n        case $x in\n            1|2)\n                echo \\) ${y#\\\"}\n                ;;\n            *) z ;;\n        esac\n    done\nfi\ncat <<EOF\n  kept\nEOF\nf() {\n    g |\n        h\n}\n"
        );
    }

    #[test]
    fn cmake() {
        assert_eq!(
            f("CMake", "if(A)\nforeach(x IN LISTS y)\nmessage(\n${x}\n)\nendforeach()\nelse()\nset(if 1)\nendif()\n"),
            "if(A)\n  foreach(x IN LISTS y)\n    message(\n      ${x}\n    )\n  endforeach()\nelse()\n  set(if 1)\nendif()\n"
        );
    }

    #[test]
    fn what_does_not_pair_is_left_alone() {
        assert!(run(prof("Lua"), &u("if a then\nb()\n")).is_err());
        assert!(run(prof("Shell"), &u("fi\n")).is_err());
    }

    #[test]
    fn batch_blocks() {
        let s = u("@echo off\nif exist a (\necho (one)\nfor %%i in (1 2) do (\necho %%i ^\n   more\n)\n) else (\nrem (\necho b\n)\n");
        let o = batch(&s).unwrap();
        assert_eq!(
            String::from_utf16_lossy(&o).replace("\r\n", "\n"),
            "@echo off\nif exist a (\n    echo (one)\n    for %%i in (1 2) do (\n        echo %%i ^\n   more\n    )\n) else (\n    rem (\n    echo b\n)\n"
        );
        assert_eq!(batch(&o).unwrap(), o);
        assert!(batch(&u("echo (\n")).is_err());
    }
}
