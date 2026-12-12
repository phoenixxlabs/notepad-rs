//! The native EDIT owns contiguous UTF-16. Give it only one byte range
//! of a large file, and splice that range back by streaming the rest.
use super::*;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;

// Bound the simultaneous mapped input + editable UTF-16 allocation.
pub const THRESHOLD: u64 = 1 << 20;
const MAX_SECTION: u64 = 8 << 20;
const BLOCK: u64 = 256 << 10;
// Searches keep the visible section alive. Limit the second raw + UTF-16
// buffer and leave room for the longest supported match across a cut.
const SCAN: u64 = 64 << 10;
pub const FIRST: u16 = 506;
pub const PREV: u16 = 507;
pub const NEXT: u16 = 508;
pub const LAST: u16 = 509;

#[derive(Clone, Copy, Debug)]
pub struct Page {
    pub start: u64,
    pub end: u64,
    pub bom: u64,
}

fn path(p: &[u16]) -> PathBuf {
    std::ffi::OsString::from_wide(p).into()
}

fn wide(enc: Enc) -> bool {
    matches!(enc, Enc::Utf16Le | Enc::Utf16Be)
}

fn read_at(file: &mut File, at: u64, n: usize) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut data = vec![0; n];
    file.read_exact(&mut data)?;
    Ok(data)
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

// Advance a proposed boundary past a split code point or CRLF pair.
fn cut(file: &mut File, size: u64, at: u64, enc: Enc) -> io::Result<u64> {
    if at == 0 || at >= size {
        return Ok(at.min(size));
    }
    if wide(enc) {
        let at = at & !1;
        if at == 0 {
            return Ok(0);
        }
        let b = read_at(file, at - 2, 4)?;
        let unit = |x| if enc == Enc::Utf16Le { u16::from_le_bytes(x) } else { u16::from_be_bytes(x) };
        let (a, b) = (unit([b[0], b[1]]), unit([b[2], b[3]]));
        return Ok(if (a == CR && b == LF) || (0xd800..0xdc00).contains(&a) { at + 2 } else { at });
    }
    let b = read_at(file, at - 1, (size - at + 1).min(5) as usize)?;
    if b.starts_with(b"\r\n") {
        return Ok(at + 1);
    }
    let skip = b[1..].iter().take_while(|&&x| x & 0xc0 == 0x80).count();
    if skip > 3 {
        return Err(invalid("Invalid character boundary in large file."));
    }
    Ok(at + skip as u64)
}

fn load(path16: &[u16], size: u64, old: Option<(Page, Enc)>, action: u16) -> io::Result<(Page, Enc, Eol, HLOCAL)> {
    let mut f = File::open(path(path16))?;
    if f.metadata()?.len() != size {
        return Err(invalid("File size changed. Reopen the file."));
    }
    let header = read_at(&mut f, 0, size.min(4096) as usize)?;
    let (enc, bom) = if header.starts_with(&[0xff, 0xfe]) {
        (Enc::Utf16Le, 2)
    } else if header.starts_with(&[0xfe, 0xff]) {
        (Enc::Utf16Be, 2)
    } else if header.starts_with(&[0xef, 0xbb, 0xbf]) {
        (Enc::Utf8Bom, 3)
    } else {
        (old.map(|(_, e)| e).or_else(|| utf16_order(&header)).unwrap_or(Enc::Utf8), 0)
    };
    if wide(enc) && !size.is_multiple_of(2) {
        return Err(invalid("Incomplete UTF-16 character."));
    }
    let (start, end) = match (action, old) {
        (0, Some((p, _))) if p.bom == bom && p.start >= bom && p.end <= size && p.start <= p.end && p.end - p.start <= MAX_SECTION => {
            (p.start, p.end)
        }
        (PREV, Some((p, _))) => (if p.start <= bom + BLOCK + 4 { bom } else { cut(&mut f, size, p.start - BLOCK, enc)? }, p.start),
        (NEXT, Some((p, _))) => (p.end, cut(&mut f, size, p.end.saturating_add(BLOCK), enc)?),
        (LAST, _) => (cut(&mut f, size, size.saturating_sub(BLOCK).max(bom), enc)?, size),
        _ => (bom, cut(&mut f, size, bom + BLOCK, enc)?),
    };
    if end < start || end > size || end - start > MAX_SECTION {
        return Err(invalid("Invalid section range."));
    }
    let (eol, h) = section(&mut f, start, end, enc)?;
    Ok((Page { start, end, bom }, enc, eol, h))
}

fn section(f: &mut File, start: u64, end: u64, enc: Enc) -> io::Result<(Eol, HLOCAL)> {
    let raw = read_at(f, start, (end - start) as usize)?;
    decode_section(&raw, enc)
}
fn decode_section(raw: &[u8], enc: Enc) -> io::Result<(Eol, HLOCAL)> {
    let (_, eol, h) = decode_body(enc, raw).map_err(invalid)?;
    Ok((eol, h))
}

pub fn open_at(p: &[u16], size: u64, resume: Option<(Page, Enc)>) -> Result<(Page, Enc, Eol, HLOCAL), String> {
    load(p, size, resume, 0).map_err(|e| e.to_string())
}

pub fn navigate(action: u16) {
    let d = cur_doc();
    let Some(page) = d.page else { return };
    if is_modified() {
        report(false, "Save this section with Ctrl+S before moving to another section.".into());
        return;
    }
    if (action == PREV && page.start == page.bom) || (action == NEXT && page.end == d.disk.1) {
        return;
    }
    if watch::stamp(&d.path) != d.disk {
        report(false, "File changed on disk. Close and reopen it.".into());
        return;
    }
    let (part, enc, eol, h) = match load(&d.path, d.disk.1, Some((page, d.enc)), action) {
        Ok(x) => x,
        Err(e) => {
            report(false, e.to_string());
            return;
        }
    };
    display(part, enc, eol, h);
    focus_edit();
}

fn display(part: Page, enc: Enc, eol: Eol, h: HLOCAL) {
    complete::close();
    diagnostics::close();
    set_buffer(h);
    let d = cur_doc();
    d.page = Some(part);
    d.enc = enc;
    d.eol = eol;
    d.jbase = false;
    d.jfile = None;
    d.modified = false;
    d.hist.reset(false);
    d.marks.clear();
    d.emoji = emoji::may_have(Text::of(h).s());
    d.bump_revision();
    spell::forget(d.sid);
    app().diagnostic_marks = None;
    set_sel(0, 0);
    update_title();
    invalidate_status();
}

// Return the number of source bytes and EDIT units through the requested
// position. Never split a normalized newline or a supplementary character.
fn advance(raw: &[u8], enc: Enc, limit: usize) -> (usize, usize) {
    let mut bytes = 0;
    let mut units = 0;
    let step = if wide(enc) { 2 } else { 1 };
    let unit = |i: usize| match enc {
        Enc::Utf16Le => u16::from_le_bytes([raw[i], raw[i + 1]]),
        Enc::Utf16Be => u16::from_be_bytes([raw[i], raw[i + 1]]),
        _ => raw[i] as u16,
    };
    while bytes + step <= raw.len() && units < limit {
        let u = unit(bytes);
        bytes += step;
        if u == CR || u == LF {
            if u == CR && bytes + step <= raw.len() && unit(bytes) == LF {
                bytes += step;
            }
            units += 2;
        } else if step == 1 && u >= 0xc0 {
            bytes += if u >= 0xf0 {
                3
            } else if u >= 0xe0 {
                2
            } else {
                1
            };
            units += if u >= 0xf0 { 2 } else { 1 };
        } else {
            if step == 2 && (0xd800..0xdc00).contains(&u) && bytes + 2 <= raw.len() && (0xdc00..0xe000).contains(&unit(bytes)) {
                bytes += 2;
                units += 1;
            }
            units += 1;
        }
    }
    (bytes.min(raw.len()), units)
}

// Each window owns match STARTS in [lo,hi). The small lookbehind and
// bounded lookahead give word boundaries and regex anchors real context.
struct Window {
    page: Page,
    raw: Vec<u8>,
    h: HLOCAL,
    eol: Eol,
    from: usize,
    until: usize,
}
impl Drop for Window {
    fn drop(&mut self) {
        if !self.h.is_null() {
            unsafe {
                LocalFree(self.h);
            }
        }
    }
}
impl Window {
    fn read(f: &mut File, enc: Enc, bom: u64, size: u64, lo: u64, hi: u64, width: usize) -> io::Result<Self> {
        let start = cut(f, size, lo.saturating_sub(12).max(bom), enc)?;
        let end = cut(f, size, hi.saturating_add(4 * width as u64 + 12), enc)?;
        if start > lo || lo >= hi || hi > end || end - start > SCAN + 4 * 32768 + 32 {
            return Err(invalid("Invalid search range."));
        }
        let raw = read_at(f, start, (end - start) as usize)?;
        let from = advance(&raw[..(lo - start) as usize], enc, usize::MAX).1;
        let until = advance(&raw[..(hi - start) as usize], enc, usize::MAX).1;
        let (eol, h) = decode_section(&raw, enc)?;
        Ok(Self { page: Page { start, end, bom }, raw, h, eol, from, until })
    }
}

fn check_stamp(name: &[u16], stamp: (u64, u64)) -> io::Result<()> {
    if watch::stamp(name) != stamp {
        return Err(invalid("File changed on disk. Reload first."));
    }
    Ok(())
}

pub fn search(hunt: &mut findbar::Hunt, pos: usize, down: bool) -> io::Result<bool> {
    let d = cur_doc();
    let Some(page) = d.page else { return Ok(false) };
    let Some(width) = hunt.section_width() else { return Ok(false) };
    let (name, enc, stamp) = (d.path.clone(), d.enc, d.disk);
    check_stamp(&name, stamp)?;
    let mut f = File::open(path(&name))?;
    let size = stamp.1;
    let cursor = if pos == 0 {
        page.start
    } else {
        let body = read_at(&mut f, page.start, (page.end - page.start) as usize)?;
        page.start + advance(&body, enc, pos).0 as u64
    };
    // Search to the end, then wrap exactly once. Backward search reverses both ranges.
    let mut ranges = [(cursor, size), (page.bom, cursor)];
    if !down {
        ranges.reverse();
    }
    for (mut lo, mut hi) in ranges {
        while lo < hi {
            let (a, b) = if down {
                (lo, cut(&mut f, size, (lo + SCAN).min(hi), enc)?)
            } else {
                (cut(&mut f, size, hi.saturating_sub(SCAN).max(lo), enc)?, hi)
            };
            let mut w = Window::read(&mut f, enc, page.bom, size, a, b, width)?;
            let hit = {
                let text = Text::of(w.h);
                if down { hunt.next(text.s(), w.from) } else { hunt.prev(text.s(), w.until) }
            };
            if let Some((p, q)) = hit
                && p >= w.from
                && p < w.until
            {
                check_stamp(&name, stamp)?;
                // Preserve the current section and its undo history for local hits.
                let (offset, _) = advance(&w.raw, enc, p);
                let absolute = w.page.start + offset as u64;
                let stop = w.page.start + advance(&w.raw, enc, q).0 as u64;
                if absolute >= page.start && stop <= page.end {
                    let local = if page.start >= w.page.start {
                        p - advance(&w.raw[..(page.start - w.page.start) as usize], enc, usize::MAX).1
                    } else {
                        let raw = read_at(&mut f, page.start, (absolute - page.start) as usize)?;
                        advance(&raw, enc, usize::MAX).1
                    };
                    set_sel(local, local + (q - p));
                } else {
                    display(w.page, enc, w.eol, core::mem::replace(&mut w.h, null_mut()));
                    set_sel(p, q);
                }
                return Ok(true);
            }
            if down {
                lo = b;
            } else {
                hi = a;
            }
        }
    }
    Ok(false)
}

// Stream non-overlapping matches to the staged file. Original bytes are
// copied verbatim between matches, even for mixed CR/CRLF/LF sources.
fn replace_stream(
    f: &mut File,
    out: &mut impl Write,
    enc: Enc,
    bom: u64,
    size: u64,
    hunt: &mut findbar::Hunt,
    repl: &[u16],
) -> io::Result<usize> {
    let width = hunt.section_width().ok_or_else(|| invalid("Bounded pattern required."))?;
    if repl.len() > 32768 || (repl.iter().filter(|&&c| c == 36).count() + 1) * width > 1 << 20 {
        return Err(invalid("Replacement too large."));
    }
    let mut lo = bom;
    out.write_all(&read_at(f, 0, bom as usize)?)?;
    let mut count = 0;
    let mut replacement = Vec::new();
    while lo < size {
        let hi = cut(f, size, (lo + SCAN).min(size), enc)?;
        let w = Window::read(f, enc, bom, size, lo, hi, width)?;
        let text = Text::of(w.h);
        let t = text.s();
        let mut i = w.from;
        let mut byte = (lo - w.page.start) as usize;
        while let Some(m) = hunt.next(t, i) {
            if m.0 >= w.until {
                break;
            }
            let (skip, units) = advance(&w.raw[byte..], enc, m.0 - i);
            if units != m.0 - i {
                return Err(invalid("Match splits a character."));
            }
            out.write_all(&w.raw[byte..byte + skip])?;
            byte += skip;
            let (len, units) = advance(&w.raw[byte..], enc, m.1 - m.0);
            if units != m.1 - m.0 || units == 0 {
                return Err(invalid("Invalid match boundary."));
            }
            replacement.clear();
            hunt.replacement(repl, t, &mut replacement);
            if replacement.as_slice() == &t[m.0..m.1] {
                out.write_all(&w.raw[byte..byte + len])?;
            } else {
                splice(out, &w.raw[byte..byte + len], enc, w.eol, &replacement)?;
            }
            byte += len;
            i = m.1;
            count += 1;
        }
        let end = (hi - w.page.start) as usize;
        if byte < end {
            out.write_all(&w.raw[byte..end])?;
        }
        lo = w.page.start + byte.max(end) as u64;
    }
    Ok(count)
}

pub fn replace_all(hunt: &mut findbar::Hunt, repl: &[u16]) -> io::Result<usize> {
    let d = cur_doc();
    let page = d.page.ok_or_else(|| invalid("No section."))?;
    let (name, stamp, enc) = (d.path.clone(), d.disk, d.enc);
    check_stamp(&name, stamp)?;
    let mut f = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE).open(path(&name))?;
    let count = atomic_save(&name, |out| {
        let mut buf = io::BufWriter::new(out);
        let n = replace_stream(&mut f, &mut buf, enc, page.bom, stamp.1, hunt, repl)?;
        if n == 0 {
            return Err(invalid("No results in file."));
        }
        buf.flush()?;
        drop(f);
        check_stamp(&name, stamp)?;
        Ok(n)
    })?;
    load_into_cur(&name).map_err(|_| invalid("Saved. Reopen the file to refresh."))?;
    session::checkpoint(app().cur);
    Ok(count)
}

// Compare from each end in the EDIT's normalized coordinates. Each
// token is a complete character or line ending, with its original byte
// length. No per-character offset table or decoded copy of the page.
fn matching_edge(input: impl Iterator<Item = (u32, usize)>, text: &[u16], backwards: bool) -> (usize, usize) {
    let mut input = input.peekable();
    let mut bytes = 0;
    let mut units = 0;
    while let Some((c, mut width)) = input.next() {
        let mut buf = [0u16; 2];
        let token: &[u16] = if c == CR as u32 || c == LF as u32 {
            let (a, b) = if backwards { (LF, CR) } else { (CR, LF) };
            if c == a as u32
                && let Some((_, w)) = input.next_if(|&(x, _)| x == b as u32)
            {
                width += w;
            }
            &[CR, LF]
        } else if (0xd800..0xe000).contains(&c) {
            // The UTF-16 source iterator yields individual code units.
            let high = |x| (0xd800..0xdc00).contains(&x);
            let low = |x| (0xdc00..0xe000).contains(&x);
            if let Some((other, w)) = input.next_if(|&(x, _)| if backwards { low(c) && high(x) } else { high(c) && low(x) }) {
                width += w;
                buf = if backwards { [other as u16, c as u16] } else { [c as u16, other as u16] };
                &buf
            } else {
                buf[0] = c as u16;
                &buf[..1]
            }
        } else {
            char::from_u32(c).unwrap().encode_utf16(&mut buf)
        };
        if units + token.len() > text.len() {
            break;
        }
        let start = if backwards { text.len() - units - token.len() } else { units };
        if &text[start..start + token.len()] != token {
            break;
        }
        units += token.len();
        bytes += width;
    }
    (bytes, units)
}

fn edges(raw: &[u8], enc: Enc, edited: &[u16]) -> io::Result<(usize, usize, usize, usize)> {
    let ((prefix, a), (suffix, b)) = if wide(enc) {
        let (pairs, odd) = raw.as_chunks::<2>();
        if !odd.is_empty() {
            return Err(invalid("Incomplete UTF-16 character."));
        }
        let decode = |&x: &[u8; 2]| (if enc == Enc::Utf16Le { u16::from_le_bytes(x) } else { u16::from_be_bytes(x) } as u32, 2usize);
        if pairs.contains(&[0, 0]) {
            return Err(invalid("Cannot edit a binary section."));
        }
        let front = matching_edge(pairs.iter().map(decode), edited, false);
        let back = matching_edge(pairs[front.0 / 2..].iter().rev().map(decode), &edited[front.1..], true);
        (front, back)
    } else {
        let text = std::str::from_utf8(raw).map_err(|_| invalid("Expected UTF-8."))?;
        if raw.contains(&0) {
            return Err(invalid("Cannot edit a binary section."));
        }
        let decode = |c: char| (c as u32, c.len_utf8());
        let front = matching_edge(text.chars().map(decode), edited, false);
        let back = matching_edge(text[front.0..].chars().rev().map(decode), &edited[front.1..], true);
        (front, back)
    };
    Ok((prefix, a, suffix, b))
}

fn splice(out: &mut impl Write, raw: &[u8], enc: Enc, eol: Eol, edited: &[u16]) -> io::Result<()> {
    let (prefix, a, suffix, b) = edges(raw, enc, edited)?;
    out.write_all(&raw[..prefix])?;
    let changed = &edited[a..edited.len() - b];
    // The EDIT normalizes line breaks. Consume the original endings in
    // order inside the edited span too, without a per-line allocation.
    let source = &raw[prefix..raw.len() - suffix];
    let mut input = source
        .chunks_exact(if wide(enc) { 2 } else { 1 })
        .map(|pair| match enc {
            Enc::Utf16Le => u16::from_le_bytes([pair[0], pair[1]]),
            Enc::Utf16Be => u16::from_be_bytes([pair[0], pair[1]]),
            _ => pair[0] as u16,
        })
        .peekable();
    let mut next_eol = || match input.find(|&u| u == CR || u == LF) {
        Some(CR) if input.next_if_eq(&LF).is_some() => Eol::Crlf,
        Some(CR) => Eol::Cr,
        Some(LF) => Eol::Lf,
        _ => eol,
    };
    let mut skip_lf = false;
    for c in char::decode_utf16(changed.iter().copied()) {
        let c = c.map_err(|_| invalid("Incomplete character in edited section."))?;
        if skip_lf && c == '\n' {
            skip_lf = false;
            continue;
        }
        skip_lf = c == '\r';
        let mut buf = [0; 4];
        let s: &str = if matches!(c, '\r' | '\n') {
            match next_eol() {
                Eol::Crlf => "\r\n",
                Eol::Cr => "\r",
                Eol::Lf => "\n",
            }
        } else {
            c.encode_utf8(&mut buf)
        };
        if wide(enc) {
            for u in s.encode_utf16() {
                out.write_all(&if enc == Enc::Utf16Le { u.to_le_bytes() } else { u.to_be_bytes() })?;
            }
        } else {
            out.write_all(s.as_bytes())?;
        }
    }
    out.write_all(&raw[raw.len() - suffix..])
}

fn commit(source: &[u16], dest: &[u16], stamp: (u64, u64), page: Page, enc: Enc, eol: Eol, text: &[u16]) -> io::Result<Page> {
    if page.start < page.bom
        || page.end < page.start
        || page.end > stamp.1
        || page.end - page.start > MAX_SECTION
        || watch::stamp(source) != stamp
    {
        return Err(invalid("The original changed or is missing. Your edits remain in the tab."));
    }
    let mut f = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE).open(path(source))?;
    let raw = read_at(&mut f, page.start, (page.end - page.start) as usize)?;
    atomic_save(dest, |mut out| {
        f.rewind()?;
        if io::copy(&mut (&mut f).take(page.start), &mut out)? != page.start {
            return Err(invalid("Incomplete prefix."));
        }
        {
            let mut buffered = io::BufWriter::new(&mut out);
            splice(&mut buffered, &raw, enc, eol, text)?;
            buffered.flush()?;
        }
        drop(raw);
        let end = out.stream_position()?;
        if end - page.start > MAX_SECTION {
            return Err(invalid("This section is too large. Undo the large insertion."));
        }
        f.seek(SeekFrom::Start(page.end))?;
        if io::copy(&mut f, &mut out)? != stamp.1 - page.end {
            return Err(invalid("Incomplete suffix."));
        }
        drop(f);
        if watch::stamp(source) != stamp {
            return Err(invalid("File changed during save."));
        }
        Ok(Page { end, ..page })
    })
}

pub fn save(dest: &[u16], page: Page) -> bool {
    let d = cur_doc();
    if !is_modified() && eq_path(dest, &d.path) {
        return true;
    }
    let result = commit(&d.path, dest, d.disk, page, d.enc, d.eol, Text::get(app().edit).s());
    match result {
        Err(e) => {
            msgbox(app().hwnd, &format!("Could not save the large file.\n\n{e}"), MB_ICONERROR);
            false
        }
        Ok(new) => {
            sm(app().edit, EM_SETMODIFY, 0, 0);
            d.path = dest.to_vec();
            d.disk = watch::stamp(dest);
            d.page = Some(new);
            d.modified = false;
            d.hist.mark_saved();
            d.bump_revision();
            d.jbase = false;
            session::checkpoint(app().cur);
            add_recent(dest);
            update_title();
            invalidate_status();
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn splice(raw: &[u8], enc: Enc, eol: Eol, edited: &[u16]) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        super::splice(&mut bytes, raw, enc, eol, edited)?;
        Ok(bytes)
    }

    #[test]
    fn edge_alignment_preserves_complete_characters() {
        for (before, after, expected) in [
            ("\u{1f980}\nX", "\u{1f981}\r\nX", "\u{1f981}\nX"),
            ("x\r\r\ny", "x\r\n!\r\ny", "x\r!\r\ny"),
            ("abc", "", ""),
            ("", "abc", "abc"),
            ("aa", "aaa", "aaa"),
            ("aaa", "aa", "aa"),
            ("a\nb\rc", "a\r\nb\r\nc", "a\nb\rc"),
        ] {
            for enc in [Enc::Utf8, Enc::Utf16Le, Enc::Utf16Be] {
                let encode = |s: &str| {
                    if wide(enc) {
                        s.encode_utf16()
                            .flat_map(|u| if enc == Enc::Utf16Le { u.to_le_bytes() } else { u.to_be_bytes() })
                            .collect::<Vec<_>>()
                    } else {
                        s.as_bytes().to_vec()
                    }
                };
                assert_eq!(splice(&encode(before), enc, Eol::Crlf, &units(after)).unwrap(), encode(expected));
            }
        }
        assert!(splice(b"x\0y", Enc::Utf8, Eol::Lf, &[]).is_err());
    }

    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    #[test]
    fn untouched_bytes_are_exact() {
        let input = "one\rtwo\nthree\r\n\u{1f980}";
        let edited = units("Zone\r\ntwo!\r\nthree\r\n\u{1f980}!");
        let expected = "Zone\rtwo!\nthree\r\n\u{1f980}!";
        assert_eq!(splice(input.as_bytes(), Enc::Utf8, Eol::Crlf, &edited).unwrap(), expected.as_bytes());
        for enc in [Enc::Utf16Le, Enc::Utf16Be] {
            let encode = |s: &str| {
                s.encode_utf16().flat_map(|u| if enc == Enc::Utf16Le { u.to_le_bytes() } else { u.to_be_bytes() }).collect::<Vec<_>>()
            };
            assert_eq!(splice(&encode(input), enc, Eol::Crlf, &edited).unwrap(), encode(expected));
        }
        assert_eq!(splice(b"a\nb", Enc::Utf8, Eol::Lf, &units("a\r\nb\r\nc")).unwrap(), b"a\nb\nc");
        assert!(splice(b"a", Enc::Utf8, Eol::Lf, &[0xd800]).is_err());
    }
    #[test]
    fn streaming_replace_handles_crossings_and_encodings() {
        let file = std::env::temp_dir().join(format!("np-stream-{}", session::new_id()));
        for enc in [Enc::Utf8Bom, Enc::Utf16Le, Enc::Utf16Be] {
            let encode = |s: &str| match enc {
                Enc::Utf16Le => s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>(),
                Enc::Utf16Be => s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<_>>(),
                _ => s.as_bytes().to_vec(),
            };
            let bom = encode("\u{feff}");
            let prefix = "a".repeat(SCAN as usize / if wide(enc) { 2 } else { 1 } - 3);
            let segment = "TAG12\r\n\u{1f980}\nTAG34\rfinalTAG56";
            let mut raw = bom.clone();
            raw.extend(encode(&prefix));
            raw.extend(encode(segment));
            std::fs::write(&file, &raw).unwrap();
            let mut f = File::open(&file).unwrap();
            for (pattern, re, with, expected, count) in [
                ("TAG([0-9]{2})", true, "<$1>", "<12>\r\n\u{1f980}\n<34>\rfinal<56>", 3),
                ("TAG12", false, "X", "X\r\n\u{1f980}\nTAG34\rfinalTAG56", 1),
                ("TAG", false, "", "\u{31}2\r\n\u{1f980}\n34\rfinal56", 3),
            ] {
                let mut hunt = findbar::Hunt::new(&units(pattern), true, false, re).unwrap();
                let mut result = Vec::new();
                assert_eq!(
                    replace_stream(&mut f, &mut result, enc, bom.len() as u64, raw.len() as u64, &mut hunt, &units(with)).unwrap(),
                    count
                );
                let mut want = bom.clone();
                want.extend(encode(&prefix));
                want.extend(encode(expected));
                assert!(result == want, "{pattern}");
            }
        }
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn section_boundaries_and_atomic_save() {
        let file = std::env::temp_dir().join(format!("section-{}-{}.txt", std::process::id(), session::new_id()));
        let p = session::os(&file);
        let mut b = vec![65; BLOCK as usize - 1];
        b.extend_from_slice("\u{1f980}\r\nsuffix".as_bytes());
        std::fs::write(&file, &b).unwrap();
        let stamp = watch::stamp(&p);
        let (first, enc, _, h) = open_at(&p, stamp.1, None).unwrap();
        assert_eq!(first.end, BLOCK + 3);
        unsafe {
            LocalFree(h);
        }
        let (next, _, eol, h) = load(&p, stamp.1, Some((first, enc)), NEXT).unwrap();
        assert_eq!(Text::of(h).s(), units("\r\nsuffix"));
        unsafe {
            LocalFree(h);
        }
        let (prev, _, _, h) = load(&p, stamp.1, Some((next, enc)), PREV).unwrap();
        assert_eq!((prev.start, prev.end), (0, first.end));
        unsafe {
            LocalFree(h);
        }
        commit(&p, &p, stamp, next, enc, eol, &units("\r\nsuffix!")).unwrap();
        b.push(b'!');
        assert_eq!(std::fs::read(&file).unwrap(), b);
        assert!(commit(&p, &p, stamp, next, enc, eol, &[]).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b);
        std::fs::remove_file(file).unwrap();
    }
}
