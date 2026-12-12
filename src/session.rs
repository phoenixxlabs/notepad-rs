//! Session persistence (every tab survives closing the window, like Windows 11
//! Notepad), "recently closed" tabs, and the importer for Windows Notepad's
//! own tab state.
//!
//! Layout under %LOCALAPPDATA%\notepad-rs\session:
//!   index.nri         tab order + active tab
//!   t<id>.nrs         one per open tab (text only if it isn't on disk)
//!   c<id>.nrs         recently closed tabs holding unsaved text (newest 40)

use super::*;
use std::ffi::OsString;
use std::fs;
use std::io::{BufWriter, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_CLOSED: usize = 200;
static COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn new_id() -> u64 {
    let mut ft: FILETIME = unsafe { zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut ft) };
    let t = ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64) / 10_000; // ms
    (t << 16) | ((unsafe { GetCurrentProcessId() } as u64 & 0xFF) << 8) | (COUNTER.fetch_add(1, Ordering::Relaxed) & 0xFF)
}

pub fn now_ft() -> u64 {
    let mut ft: FILETIME = unsafe { zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut ft) };
    (ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64
}

pub fn local_appdata() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

pub fn dir() -> PathBuf {
    let d = crate::place::get().data.join("session");
    let _ = fs::create_dir_all(&d);
    d
}

fn wpath(p: &[u16]) -> PathBuf {
    PathBuf::from(OsString::from_wide(p))
}

// ------------------------------------------------------------ record format

struct Rec {
    page: Option<paged::Page>,
    path: Vec<u16>,
    enc: Enc,
    eol: Eol,
    detected_enc: Option<Enc>,
    detected_eol: Option<Eol>,
    modified: bool,
    sel: (usize, usize),
    first_line: usize,
    time: u64,
    text: Option<Vec<u16>>,
    /// Original tab id (keeps version history attached after reopening).
    sid: Option<u64>,
    /// Last journal entry contained in the text (0 for older records).
    seq: u64,
    /// The file's stamp when the tab last read or wrote it (watch.rs); None in older records.
    disk: Option<(u64, u64)>,
    readonly: bool,
    /// Syntax chosen in Format > Syntax (0: automatic).
    lang: u8,
    marks: Vec<u32>,
}

fn enc_code(e: Enc) -> u8 {
    ENCS.iter().position(|x| x.0 == e).unwrap_or(0) as u8
}
fn eol_code(e: Eol) -> u8 {
    EOLS.iter().position(|x| x.0 == e).unwrap_or(0) as u8
}

fn as_bytes(t: &[u16]) -> &[u8] {
    unsafe { core::slice::from_raw_parts(t.as_ptr() as *const u8, t.len() * 2) }
}

/// Write a record atomically (temp + rename), streaming the text straight
/// from the caller's buffer.
#[allow(clippy::too_many_arguments)]
fn write_rec(
    file: &std::path::Path,
    d: &Doc,
    time: u64,
    text: Option<&[u16]>,
    sel: (usize, usize),
    first_line: usize,
    modified: bool,
    seq: u64,
) -> bool {
    let tmp = file.with_extension("tmp");
    let r = (|| -> std::io::Result<()> {
        let mut f = BufWriter::new(fs::File::create(&tmp)?);
        f.write_all(b"NRS1")?;
        // Upper bits are zero for automatic mode, otherwise one plus the original format.
        let flags = modified as u8
            | (text.is_some() as u8) << 1
            | (d.readonly as u8) << 2
            | (d.detected_enc.map_or(0, |e| enc_code(e) + 1) << 3)
            | (d.detected_eol.map_or(0, |e| eol_code(e) + 1) << 6);
        f.write_all(&[enc_code(d.enc), eol_code(d.eol), flags, d.lang])?;
        for v in [sel.0 as u32, sel.1 as u32, first_line as u32] {
            f.write_all(&v.to_le_bytes())?;
        }
        f.write_all(&time.to_le_bytes())?;
        // Never expose partial text as the complete file to an older build.
        // Without a valid section trailer this can only reopen as a scratch note.
        let partial = d.page.filter(|_| text.is_some());
        let path = if partial.is_some() { &[][..] } else { &d.path[..] };
        f.write_all(&(path.len() as u32).to_le_bytes())?;
        f.write_all(as_bytes(path))?;
        let t = text.unwrap_or(&[]);
        f.write_all(&(t.len() as u32).to_le_bytes())?;
        f.write_all(as_bytes(t))?;
        f.write_all(&d.sid.to_le_bytes())?;
        // the last journal entry this snapshot contains (journal.rs)
        f.write_all(&seq.to_le_bytes())?;
        // the file as this tab last saw it, then the bookmarks
        f.write_all(&d.disk.0.to_le_bytes())?;
        f.write_all(&d.disk.1.to_le_bytes())?;
        f.write_all(&(d.marks.len() as u32).to_le_bytes())?;
        for m in &d.marks {
            f.write_all(&m.to_le_bytes())?;
        }
        if let Some(page) = d.page {
            f.write_all(b"NPG1")?;
            for offset in [page.start, page.end, page.bom] {
                f.write_all(&offset.to_le_bytes())?;
            }
            f.write_all(as_bytes(&d.path))?;
        }
        f.flush()?;
        f.get_ref().sync_all()?;
        Ok(())
    })();
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    durable_rename(&tmp, file)
}

/// Replace `to` with `from` and make the rename itself reach the disk before returning, so a power
/// cut leaves either the old record or the new one, never neither.
fn durable_rename(from: &std::path::Path, to: &std::path::Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let z = |p: &std::path::Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    unsafe { MoveFileExW(z(from).as_ptr(), z(to).as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) != 0 }
}

fn read_rec(file: &PathBuf, with_text: bool) -> Option<Rec> {
    let f = fs::File::open(file).ok()?;
    let size = usize::try_from(f.metadata().ok()?.len()).ok()?;
    read_record(std::io::BufReader::with_capacity(4096, f), size, with_text)
}

// Read directly into the owned UTF-16 vector. In particular, listing closed
// notes must not allocate or read a multi-megabyte body for a two-line preview.
fn read_record(mut f: impl std::io::Read + std::io::Seek, size: usize, with_text: bool) -> Option<Rec> {
    fn units(f: &mut impl std::io::Read, n: usize) -> Option<Vec<u16>> {
        let mut v = Vec::<u16>::new();
        v.try_reserve_exact(n).ok()?;
        v.resize(n, 0);
        // Windows is little endian. Every bit pattern is a valid u16,
        // including the unpaired surrogates allowed in native paths.
        let bytes = unsafe { core::slice::from_raw_parts_mut(v.as_mut_ptr().cast::<u8>(), n * 2) };
        f.read_exact(bytes).ok()?;
        Some(v)
    }
    let mut header = [0; 32];
    f.read_exact(&mut header).ok()?;
    if &header[..4] != b"NRS1" {
        return None;
    }
    let u32_at = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap()) as usize;
    let enc = ENCS.get(header[4] as usize).map_or(Enc::Utf8, |x| x.0);
    let eol = EOLS.get(header[5] as usize).map_or(Eol::Crlf, |x| x.0);
    let flags = header[6];
    let sel = (u32_at(8), u32_at(12));
    let first_line = u32_at(16);
    let time = u64::from_le_bytes(header[20..28].try_into().ok()?);
    let pl = u32_at(28);
    let data_start = 36usize.checked_add(pl.checked_mul(2)?)?;
    if data_start > size {
        return None;
    }
    let path = units(&mut f, pl)?;
    let mut length = [0; 4];
    f.read_exact(&mut length).ok()?;
    let tl = u32::from_le_bytes(length) as usize;
    let trailer = data_start.checked_add(tl.checked_mul(2)?)?;
    if trailer > size {
        return None;
    }
    let want = if flags & 2 == 0 {
        0
    } else if with_text {
        tl
    } else {
        tl.min(2048)
    };
    let text = if flags & 2 != 0 { Some(units(&mut f, want)?) } else { None };
    if want < tl {
        f.seek(std::io::SeekFrom::Start(trailer as u64)).ok()?;
    }
    let mut b = Vec::new();
    b.try_reserve_exact(size - trailer).ok()?;
    b.resize(size - trailer, 0);
    f.read_exact(&mut b).ok()?;
    let u64_at = |k: usize| b.get(k..k + 8).map(|x| u64::from_le_bytes(x.try_into().unwrap()));
    let sid = u64_at(0);
    let seq = u64_at(8).unwrap_or(0);
    let o = 16;
    let disk = u64_at(o).zip(u64_at(o + 8));
    let mut marks = Vec::new();
    if let Some(n) = b.get(o + 16..o + 20).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize) {
        for k in 0..n.min(4096) {
            match b.get(o + 20 + k * 4..o + 24 + k * 4) {
                Some(x) => marks.push(u32::from_le_bytes(x.try_into().unwrap())),
                None => break,
            }
        }
    }
    let lang = if header[7] as usize <= syntax::lang_count() { header[7] } else { 0 };
    let page = (|| {
        let at = o + 20 + u32::from_le_bytes(b.get(o + 16..o + 20)?.try_into().ok()?) as usize * 4;
        if b.get(at..at + 4)? != b"NPG1" || path.is_empty() != text.is_some() {
            return None;
        }
        let p = paged::Page { start: u64_at(at + 4)?, end: u64_at(at + 12)?, bom: u64_at(at + 20)? };
        if p.bom > 3 || p.bom > p.start || p.start > p.end || p.end > disk?.1 {
            return None;
        }
        let saved_path = b.get(at + 28..)?;
        if !path.is_empty() && as_bytes(&path) != saved_path {
            return None;
        }
        Some((p, saved_path))
    })();
    let (page, path) = match page {
        Some((p, bytes)) if !bytes.is_empty() && bytes.len() % 2 == 0 => (Some(p), u16s(bytes)),
        _ => (None, path),
    };
    Some(Rec {
        page,
        path,
        enc,
        eol,
        detected_enc: ((flags >> 3) & 7).checked_sub(1).and_then(|i| ENCS.get(i as usize)).map(|x| x.0),
        detected_eol: (flags >> 6).checked_sub(1).and_then(|i| EOLS.get(i as usize)).map(|x| x.0),
        modified: flags & 1 != 0,
        sel,
        first_line,
        time,
        text,
        sid,
        seq,
        disk,
        readonly: flags & 4 != 0,
        lang,
        marks,
    })
}

fn tab_file(sid: u64) -> PathBuf {
    dir().join(format!("t{:016x}.nrs", sid))
}

// ------------------------------------------------------------- open tabs

fn save_doc(i: usize) -> bool {
    if write_doc(i) {
        let d = &mut app().docs[i];
        d.snap_gen = d.rev;
        true
    } else {
        // Keep the journal and retry, even when a forced checkpoint failed.
        touch(i);
        false
    }
}

fn write_doc(i: usize) -> bool {
    let a = app();
    let d = &a.docs[i];
    let live = if d.lazy { None } else { live_edit(i) };
    let (sel, fl) = match live {
        Some(h) => (sel_of(h), sm(h, EM_GETFIRSTVISIBLELINE, 0, 0) as usize),
        None => (d.sel, d.first_line),
    };
    let modified = doc_modified(i);
    let need_text = !d.lazy && (modified || d.path.is_empty());
    let file = tab_file(d.sid);
    if need_text {
        // Only a record holding the text may retire journal entries; without the text, keep them.
        if let Some(t) = doc_text(i) {
            let ok = write_rec(&file, d, now_ft(), Some(t.s()), sel, fl, modified, d.jseq);
            drop(t);
            if ok {
                journal::snapshotted(i, true);
            }
            return ok;
        }
        return false;
    }
    if write_rec(&file, d, now_ft(), None, sel, fl, modified, d.jseq) {
        journal::snapshotted(i, false);
        return true;
    }
    false
}

/// Something the record holds besides the text changed (read-only, syntax, bookmarks): it is written
/// again at the next session save.
pub fn touch(i: usize) {
    if let Some(d) = app().docs.get_mut(i) {
        d.snap_gen = d.rev.wrapping_sub(1);
        schedule_session();
    }
}

/// Write tab `i` to disk now (a change the journal couldn't take, or its first edit).
pub fn checkpoint(i: usize) {
    let a = app();
    if !a.persistent {
        return;
    }
    save_doc(i);
    save_index();
}

pub fn save_index() {
    let a = app();
    if !a.persistent {
        return;
    }
    let mut b = Vec::with_capacity(12 + a.docs.len() * 8);
    b.extend_from_slice(b"NRI1");
    b.extend_from_slice(&(a.docs.len() as u32).to_le_bytes());
    b.extend_from_slice(&(a.cur as u32).to_le_bytes());
    for d in &a.docs {
        b.extend_from_slice(&d.sid.to_le_bytes());
    }
    let f = dir().join("index.nri");
    let tmp = dir().join("index.tmp");
    let ok = fs::File::create(&tmp).and_then(|mut h| {
        h.write_all(&b)?;
        h.sync_all()
    });
    a.index_retry = ok.is_err() || !durable_rename(&tmp, &f);
    if a.index_retry {
        schedule_session();
    }
}

/// A timer must yield to input between durable writes. A failed record
/// gets the normal retry deadline rather than a fast retry loop. Forced
/// shutdown and minimize still use save_all to finish synchronously.
pub fn save_due() {
    let a = app();
    if !a.persistent {
        return;
    }
    let mut changed = a.index_retry;
    let started = std::time::Instant::now();
    let start = a.session_cursor.min(a.docs.len());
    for i in start..a.docs.len() {
        let d = &a.docs[i];
        if d.rev != d.snap_gen {
            if i > start && started.elapsed().as_millis() >= 8 {
                a.session_cursor = i;
                schedule_after(30);
                // The last batch publishes the index. First edits already
                // checkpoint both record and index synchronously.
                a.index_retry = true;
                return;
            }
            save_doc(i);
            changed = true;
        }
    }
    a.session_cursor = 0;
    // A tab may move or change behind the cursor between batches.
    if start != 0 && a.docs.iter().any(|d| d.rev != d.snap_gen) {
        schedule_session();
    }
    if changed {
        save_index();
    }
}

/// Snapshot every tab that changed since the last snapshot (all if `force`).
pub fn save_all(force: bool) -> bool {
    let a = app();
    if !a.persistent {
        return true;
    }
    let mut ok = true;
    let mut any = a.index_retry;
    for i in 0..a.docs.len() {
        let d = &a.docs[i];
        if force || d.rev != d.snap_gen {
            ok &= save_doc(i);
            any = true;
        }
    }
    if any || force {
        save_index();
    }
    ok && !a.index_retry
}

pub fn forget(sid: u64) {
    if app().persistent {
        let _ = fs::remove_file(tab_file(sid));
        journal::forget(sid);
    }
}

/// Rebuild the tab list from disk.
pub fn restore() {
    let a = app();
    let Ok(b) = fs::read(dir().join("index.nri")) else { return };
    if b.len() < 12 || &b[..4] != b"NRI1" {
        return;
    }
    let n = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    let cur = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    let mut keep = std::collections::BTreeSet::new();
    for k in 0..n {
        let o = 12 + k * 8;
        if b.len() < o + 8 {
            break;
        }
        let sid = u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let Some(r) = read_rec(&tab_file(sid), true) else { continue };
        keep.insert(sid);
        let mut d = Doc::new(null_mut());
        d.sid = sid;
        d.path = r.path;
        d.page = r.page;
        d.enc = r.enc;
        d.eol = r.eol;
        d.detected_enc = r.detected_enc;
        d.detected_eol = r.detected_eol;
        d.modified = r.modified;
        d.sel = r.sel;
        d.first_line = r.first_line;
        d.readonly = r.readonly;
        d.lang = r.lang;
        d.marks = r.marks;
        // unsaved text of a file: what the file was when this tab last saw it, so a change made
        // while Notepad was closed is noticed (older records don't say: the file as it is now)
        d.disk = match r.disk {
            Some(s) if r.text.is_some() => s,
            _ => watch::stamp(&d.path),
        };
        if r.text.is_none() && d.page.is_some() && r.disk != Some(d.disk) {
            d.page = None;
            d.sel = (0, 0);
            d.first_line = 0;
            d.marks.clear();
        }
        let mut replayed = false;
        match r.text {
            Some(mut t) => {
                // edits made after this snapshot, up to the moment of a crash
                let seq = journal::replay(sid, r.seq, &mut t);
                replayed = seq > r.seq;
                d.jseq = seq;
                d.jbase = true;
                d.emoji = emoji::may_have(&t);
                d.buf = alloc_text(&t);
                if r.modified || replayed {
                    d.modified = true;
                    d.hist.reset(true);
                }
            }
            None if !d.path.is_empty() => {
                if !file_exists(&d.path) {
                    // nothing unsaved and the file is gone: drop the tab quietly
                    let _ = fs::remove_file(tab_file(sid));
                    keep.remove(&sid);
                    continue;
                }
                d.lazy = true
            }
            None => d.buf = alloc_text(&[]),
        }
        if !d.jbase {
            journal::forget(sid);
        }
        // replayed text isn't in the snapshot yet: the next session save writes it
        d.snap_gen = if replayed { d.rev.wrapping_sub(1) } else { d.rev };
        a.docs.push(d);
    }
    a.cur = cur.min(a.docs.len().saturating_sub(1));
    // drop tab files a crash left behind
    if let Ok(rd) = fs::read_dir(dir()) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(hex) = name.strip_prefix('t').and_then(|s| s.strip_suffix(".nrs"))
                && let Ok(sid) = u64::from_str_radix(hex, 16)
                && !keep.contains(&sid)
            {
                // keep its text rather than lose it: move to closed
                let _ = fs::rename(e.path(), dir().join(format!("c{:016x}.nrs", sid)));
            }
        }
    }
}

// --------------------------------------------------------- recently closed

pub struct Closed {
    pub file: PathBuf,
    pub title: String,
    #[allow(dead_code)]
    pub path: Vec<u16>,
    pub preview: String,
    pub time: u64,
}

static mut CLOSED_CACHE: Option<Vec<Closed>> = None;

/// Park a tab's unsaved text before it closes.
pub fn stash_closed(i: usize) -> bool {
    let a = app();
    let d = &a.docs[i];
    let sel = match if d.lazy { None } else { live_edit(i) } {
        Some(h) => sel_of(h),
        None => d.sel,
    };
    let Some(t) = doc_text(i) else { return false };
    let file = dir().join(format!("c{:016x}.nrs", new_id()));
    if !write_rec(&file, d, now_ft(), Some(t.s()), sel, 0, true, 0) {
        return false;
    }
    drop(t);
    unsafe { CLOSED_CACHE = None };
    prune_closed();
    true
}

fn closed_files() -> Vec<(u64, PathBuf)> {
    let mut v: Vec<(u64, PathBuf)> = fs::read_dir(dir())
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    let id = u64::from_str_radix(n.strip_prefix('c')?.strip_suffix(".nrs")?, 16).ok()?;
                    Some((id, e.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|v| core::cmp::Reverse(v.0));
    v
}

fn prune_closed() {
    for (_, p) in closed_files().into_iter().skip(MAX_CLOSED) {
        let _ = fs::remove_file(p);
    }
}

pub fn has_closed() -> bool {
    !list_closed().is_empty()
}

pub fn list_closed() -> &'static Vec<Closed> {
    unsafe {
        if CLOSED_CACHE.is_none() {
            let mut v = Vec::new();
            for (_, p) in closed_files() {
                if let Some(r) = read_rec(&p, false) {
                    let text = r.text.unwrap_or_default();
                    let title =
                        if !r.path.is_empty() { file_name(&r.path) } else { first_line(&text, 48).unwrap_or_else(|| "Untitled".into()) };
                    let preview = second_line(&text).unwrap_or_default();
                    v.push(Closed { file: p, title, path: r.path, preview, time: r.time });
                }
            }
            CLOSED_CACHE = Some(v);
        }
        CLOSED_CACHE.as_ref().unwrap()
    }
}

/// Second non-empty line (preview under a title taken from the first).
pub fn second_line(s: &[u16]) -> Option<String> {
    let st = s.iter().position(|&c| c != b' ' as u16 && c != b'\t' as u16 && c != CR && c != LF)?;
    let nl = s[st..].iter().position(|&c| c == LF)? + st + 1;
    first_line(&s[nl..], 80)
}

/// Reopen the newest closed tab, or a specific one.
pub fn reopen_closed(file: Option<&PathBuf>) {
    let target = match file {
        Some(f) => f.clone(),
        None => match closed_files().into_iter().next() {
            Some((_, p)) => p,
            None => return,
        },
    };
    let Some(r) = read_rec(&target, true) else { return };
    let text = r.text.unwrap_or_default();
    let i = push_doc(r.path, &text, true);
    {
        let d = &mut app().docs[i];
        d.enc = r.enc;
        d.eol = r.eol;
        d.detected_enc = r.detected_enc;
        d.detected_eol = r.detected_eol;
        d.sel = r.sel;
        d.lang = r.lang;
        d.marks = r.marks;
        d.page = r.page;
        d.disk = if d.page.is_some() { r.disk.unwrap_or_default() } else { watch::stamp(&d.path) };
        if let Some(sid) = r.sid
            && !app().docs.iter().any(|x| x.sid == sid)
        {
            d.sid = sid;
        }
    }
    switch_to(i);
    // Keep the closed record until the replacement is durably indexed.
    if save_all(false) {
        let _ = fs::remove_file(&target);
        unsafe { CLOSED_CACHE = None };
    }
    home::refresh(true);
}

pub fn forget_closed(file: &PathBuf) {
    let _ = fs::remove_file(file);
    unsafe { CLOSED_CACHE = None };
    home::refresh(true);
}

// ------------------------------------------------ Windows Notepad import

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    let mut s = 0;
    loop {
        let c = *b.get(*i)?;
        *i += 1;
        v |= ((c & 0x7F) as u64) << s;
        if c < 0x80 {
            return Some(v);
        }
        s += 7;
        if s > 63 {
            return None;
        }
    }
}

fn u16s(b: &[u8]) -> Vec<u16> {
    b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

pub struct WinTab {
    pub path: Vec<u16>,
    pub text: Option<Vec<u16>>, // Some = unsaved content
    pub enc: Enc,
    pub eol: Eol,
    pub sel: (usize, usize),
}

/// Parse one Windows Notepad TabState file (CRC-checked), replaying its
/// appended edit log.
pub fn parse_win_tab(b: &[u8]) -> Result<WinTab, String> {
    if b.len() < 8 || &b[..2] != b"NP" {
        return Err("not a Notepad tab file".into());
    }
    let mut i = 2;
    varint(b, &mut i).ok_or("truncated")?; // sequence number
    let crc_from = i;
    let saved = *b.get(i).ok_or("truncated")?;
    i += 1;
    let mut path = Vec::new();
    let (mut enc, mut eol) = (Enc::Utf8, Eol::Crlf);
    if saved == 1 {
        let n = varint(b, &mut i).ok_or("truncated")? as usize;
        path = u16s(b.get(i..i + n * 2).ok_or("truncated")?);
        i += n * 2;
        varint(b, &mut i).ok_or("truncated")?; // saved length
        enc = match b.get(i) {
            Some(1) => Enc::Ansi,
            Some(2) => Enc::Utf16Le,
            Some(3) => Enc::Utf16Be,
            Some(4) => Enc::Utf8Bom,
            _ => Enc::Utf8,
        };
        eol = match b.get(i + 1) {
            Some(2) => Eol::Cr,
            Some(3) => Eol::Lf,
            _ => Eol::Crlf,
        };
        i += 2;
        varint(b, &mut i).ok_or("truncated")?; // timestamp
        i += 32 + 2; // sha256 + 2 unknown bytes
    } else {
        i += 1;
    }
    let s = varint(b, &mut i).ok_or("truncated")? as usize;
    let e = varint(b, &mut i).ok_or("truncated")? as usize;
    i += 3; // word wrap, rtl, show unicode
    let nopt = varint(b, &mut i).ok_or("truncated")? as usize;
    i += nopt;
    let n = varint(b, &mut i).ok_or("truncated")? as usize;
    let mut text = u16s(b.get(i..i + n * 2).ok_or("truncated content")?);
    i += n * 2;
    let unsaved_flag = *b.get(i).ok_or("truncated")?;
    i += 1;
    let crc = u32::from_be_bytes(b.get(i..i + 4).ok_or("truncated")?.try_into().unwrap());
    if crc32(&b[crc_from..i]) != crc {
        return Err("checksum mismatch".into());
    }
    i += 4;
    let mut chunks = 0;
    while i < b.len() {
        let st = i;
        let (Some(pos), Some(del), Some(add)) = (varint(b, &mut i), varint(b, &mut i), varint(b, &mut i)) else { break };
        let (pos, del, add) = (pos as usize, del as usize, add as usize);
        let Some(ins) = b.get(i..i + add * 2) else { break };
        i += add * 2;
        let Some(cb) = b.get(i..i + 4) else { break };
        if crc32(&b[st..i]) != u32::from_be_bytes(cb.try_into().unwrap()) {
            break; // torn write at the end: keep what verified
        }
        i += 4;
        let pos = pos.min(text.len());
        let end = (pos + del).min(text.len());
        text.splice(pos..end, u16s(ins));
        chunks += 1;
    }
    let has_unsaved = saved == 0 || unsaved_flag != 0 || chunks > 0 || !text.is_empty();
    Ok(WinTab { path, text: has_unsaved.then(|| to_crlf(&text)), enc, eol, sel: (s.min(e), s.max(e)) })
}

fn guid_name(g: &[u8]) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        u32::from_le_bytes(g[0..4].try_into().unwrap()),
        u16::from_le_bytes(g[4..6].try_into().unwrap()),
        u16::from_le_bytes(g[6..8].try_into().unwrap()),
        g[8],
        g[9],
        g[10],
        g[11],
        g[12],
        g[13],
        g[14],
        g[15]
    )
}

/// Tab ids in window order (newest window state wins per window).
fn win_tab_order(base: &std::path::Path) -> Vec<String> {
    let mut best: std::collections::BTreeMap<String, (u64, std::time::SystemTime, Vec<String>)> = Default::default();
    if let Ok(rd) = fs::read_dir(base.join("WindowState")) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(win) = name.split('.').next().map(str::to_string) else { continue };
            let Ok(b) = fs::read(e.path()) else { continue };
            if b.len() < 6 || &b[..2] != b"NP" {
                continue;
            }
            let mut i = 2;
            let Some(seq) = varint(&b, &mut i) else { continue };
            if varint(&b, &mut i).is_none() {
                continue;
            }
            i += 1;
            let Some(n) = varint(&b, &mut i) else { continue };
            let mut tabs = Vec::new();
            for k in 0..n as usize {
                if let Some(g) = b.get(i + k * 16..i + k * 16 + 16) {
                    tabs.push(guid_name(g));
                }
            }
            let mtime = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            if best.get(&win).is_none_or(|(s, _, _)| seq > *s) {
                best.insert(win, (seq, mtime, tabs));
            }
        }
    }
    let mut wins: Vec<_> = best.into_values().collect();
    wins.sort_by_key(|w| w.1);
    wins.into_iter().flat_map(|w| w.2).collect()
}

pub fn import_windows_notepad() -> String {
    let base = local_appdata().join("Packages").join("Microsoft.WindowsNotepad_8wekyb3d8bbwe").join("LocalState");
    let tabdir = base.join("TabState");
    if !tabdir.exists() {
        return "No Windows Notepad tabs were found.".into();
    }
    let mut order = win_tab_order(&base);
    // tabs not listed by any window (still worth rescuing), oldest first
    let mut extra: Vec<(std::time::SystemTime, String)> = fs::read_dir(&tabdir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    let id = n.strip_suffix(".bin")?;
                    if id.contains('.') {
                        return None;
                    }
                    Some((e.metadata().ok()?.modified().ok()?, id.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    extra.sort();
    for (_, id) in extra {
        if !order.contains(&id) {
            order.push(id);
        }
    }
    let a = app();
    let (mut notes, mut files, mut dup, mut missing, mut bad) = (0, 0, 0, 0, 0);
    let mut seen = std::collections::BTreeSet::new();
    for id in order {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Ok(b) = fs::read(tabdir.join(format!("{}.bin", id))) else { continue };
        let t = match parse_win_tab(&b) {
            Ok(t) => t,
            Err(_) => {
                bad += 1;
                continue;
            }
        };
        if !t.path.is_empty() {
            if a.docs.iter().any(|d| eq_path(&d.path, &t.path)) {
                dup += 1;
                continue;
            }
            match t.text {
                Some(text) => {
                    let i = push_doc(t.path, &text, true);
                    let d = &mut a.docs[i];
                    d.enc = t.enc;
                    d.eol = t.eol;
                    d.sel = t.sel;
                }
                None => {
                    if !wpath(&t.path).exists() {
                        missing += 1;
                        continue;
                    }
                    let mut d = Doc::new(null_mut());
                    d.path = t.path;
                    d.lazy = true;
                    d.sel = t.sel;
                    a.docs.push(d);
                }
            }
            files += 1;
        } else {
            let text = t.text.unwrap_or_default();
            if text.is_empty() {
                continue;
            }
            let same = (0..a.docs.len()).any(|i| a.docs[i].path.is_empty() && doc_text(i).is_some_and(|x| x.s() == &text[..]));
            if same {
                dup += 1;
                continue;
            }
            let i = push_doc(Vec::new(), &text, true);
            a.docs[i].sel = t.sel;
            notes += 1;
        }
    }
    // drop the empty starter tab if we imported anything
    if notes + files > 0
        && a.docs.len() > 1
        && a.docs[a.cur].path.is_empty()
        && doc_text(a.cur).is_some_and(|t| t.len == 0)
        && !doc_modified(a.cur)
    {
        close_tab(a.cur);
    }
    save_all(true);
    invalidate_tabs();
    home::refresh(true);
    let mut s = format!(
        "Imported {} unsaved note{} and {} file tab{} from Windows Notepad.",
        notes,
        if notes == 1 { "" } else { "s" },
        files,
        if files == 1 { "" } else { "s" }
    );
    if dup > 0 {
        s += &format!("\n{} already open here (skipped).", dup);
    }
    if missing > 0 {
        s += &format!("\n{} file tab{} pointed at files that no longer exist (skipped).", missing, if missing == 1 { "" } else { "s" });
    }
    if bad > 0 {
        s += &format!("\n{} tab file{} failed the checksum and were left untouched.", bad, if bad == 1 { "" } else { "s" });
    }
    s
}

#[allow(dead_code)]
pub fn os(p: &std::path::Path) -> Vec<u16> {
    p.as_os_str().encode_wide().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_skips_body_and_preserves_section_metadata() {
        use std::io::{Cursor, Read, Seek, SeekFrom};
        struct Counted(Cursor<Vec<u8>>, usize);
        impl Read for Counted {
            fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(dst)?;
                self.1 += n;
                Ok(n)
            }
        }
        impl Seek for Counted {
            fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
                self.0.seek(pos)
            }
        }
        let mut record = vec![0; 32];
        record[..4].copy_from_slice(b"NRS1");
        record[6] = 3;
        let text: Vec<u16> = "hello\r\nworld\n".repeat(100_000).encode_utf16().collect();
        record.extend((text.len() as u32).to_le_bytes());
        record.extend(as_bytes(&text));
        let base = record.len();
        for x in [123u64, 42, 1, 10_000_000] {
            record.extend(x.to_le_bytes());
        }
        record.extend(1u32.to_le_bytes());
        record.extend(55u32.to_le_bytes());
        record.extend(b"NPG1");
        for x in [8192u64, 12288, 0] {
            record.extend(x.to_le_bytes());
        }
        let path: Vec<_> = "test.txt".encode_utf16().collect();
        record.extend(as_bytes(&path));
        let size = record.len();
        let mut src = Counted(Cursor::new(record), 0);
        let preview = read_record(&mut src, size, false).unwrap();
        assert!(src.1 < 5000);
        assert_eq!(preview.text.unwrap(), &text[..2048]);
        assert_eq!(preview.path, path);
        assert_eq!(preview.page.unwrap().start, 8192);
        assert_eq!(preview.marks, vec![55]);
        assert_eq!(preview.seq, 42);
        src.rewind().unwrap();
        let full = read_record(&mut src, size, true).unwrap();
        assert_eq!(full.text.unwrap(), text);
        assert_eq!(full.page.unwrap().end, 12288);
        src.rewind().unwrap();
        assert!(read_record(&mut src, base - 1, false).is_none());
        src.rewind().unwrap();
        assert_eq!(read_record(&mut src, base, true).unwrap().text.unwrap(), text);
    }

    /// Parses every TabState file under $NP_TABSTATE_DIR (if set); prints
    /// only sizes, never content.
    #[test]
    fn parse_real_tabstate() {
        let Some(d) = std::env::var_os("NP_TABSTATE_DIR") else { return };
        let (mut ok, mut bad) = (0, 0);
        for e in fs::read_dir(d).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if !n.ends_with(".bin") || n.matches('.').count() > 1 {
                continue;
            }
            let b = fs::read(e.path()).unwrap();
            match parse_win_tab(&b) {
                Ok(t) => {
                    ok += 1;
                    println!("{} path={} unsaved={:?}", &n[..8], !t.path.is_empty(), t.text.as_ref().map(|x| x.len()));
                }
                Err(er) => {
                    bad += 1;
                    println!("{} ERR {}", &n[..8], er);
                }
            }
        }
        println!("ok={} bad={}", ok, bad);
        assert_eq!(bad, 0);
    }
}
