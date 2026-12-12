//! Edit journal: nothing typed is lost, even to a crash or a power cut.
//!
//! Every change to a tab (position, length removed, text inserted) is appended to `t<id>.nrj` next
//! to the tab's session record and pushed to the disk at once by a small background thread, so
//! typing never waits on the disk. Each entry carries a sequence number and a checksum. The full
//! snapshot (`t<id>.nrs`, written by session.rs about a second after a change) stores the last
//! sequence number it contains and then empties the journal. On start, entries newer than the
//! snapshot are replayed; replay stops at the first torn or damaged entry.
//!
//! A change that doesn't come through the edit recorder (and so can't be journaled precisely)
//! takes a full snapshot straight away instead. Memory: an append handle for the active editor and one
//! parked thread, both created on the first edit.

use super::*;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

// A synchronous Windows file object serializes writes behind FlushFileBuffers,
// even across threads. Use a separate write-capable open for durability and
// truncation. A duplicated handle would still share the file object.
pub struct Journal {
    append: File,
    flush: Arc<File>,
}

impl Journal {
    fn open(sid: u64) -> std::io::Result<Self> {
        let p = path(sid);
        let append = OpenOptions::new().append(true).create(true).open(&p)?;
        let flush = Arc::new(OpenOptions::new().write(true).open(&p)?);
        Ok(Self { append, flush })
    }
}

struct Flusher {
    dirty: Mutex<Vec<Arc<File>>>,
    wake: Condvar,
}

static FLUSHER: OnceLock<Option<Arc<Flusher>>> = OnceLock::new();

fn flush_soon(f: &Arc<File>) {
    let Some(fl) = FLUSHER.get_or_init(|| {
        let fl = Arc::new(Flusher { dirty: Mutex::new(Vec::new()), wake: Condvar::new() });
        let g = fl.clone();
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                loop {
                    let batch = {
                        let mut d = g.dirty.lock().unwrap_or_else(|e| e.into_inner());
                        while d.is_empty() {
                            d = g.wake.wait(d).unwrap_or_else(|e| e.into_inner());
                        }
                        core::mem::take(&mut *d)
                    };
                    for f in batch {
                        let _ = f.sync_data();
                    }
                }
            })
            .ok()?;
        Some(fl)
    }) else {
        // No consumer means no queue. Preserve durability on low resources.
        let _ = f.sync_data();
        return;
    };
    // Coalesce before enqueueing so a slow disk cannot accumulate one
    // reference per keystroke. The worker takes the batch before syncing.
    let mut pending = fl.dirty.lock().unwrap_or_else(|e| e.into_inner());
    if pending.iter().any(|queued| Arc::ptr_eq(queued, f)) {
        return;
    }
    pending.push(f.clone());
    drop(pending);
    fl.wake.notify_one();
}

pub fn path(sid: u64) -> PathBuf {
    session::dir().join(format!("t{sid:016x}.nrj"))
}

fn fnv(b: &[u8]) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for &x in b {
        h ^= x as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn entry(seq: u64, pos: usize, del: usize, ins: &[u16]) -> Vec<u8> {
    let mut b = Vec::with_capacity(24 + ins.len() * 2);
    b.extend_from_slice(&seq.to_le_bytes());
    b.extend_from_slice(&(pos as u32).to_le_bytes());
    b.extend_from_slice(&(del as u32).to_le_bytes());
    b.extend_from_slice(&(ins.len() as u32).to_le_bytes());
    for &c in ins {
        b.extend_from_slice(&c.to_le_bytes());
    }
    let h = fnv(&b);
    b.extend_from_slice(&h.to_le_bytes());
    b
}

/// The current tab changed: `del` units at `pos` were replaced by `ins`.
pub fn record(pos: usize, del: usize, ins: &[u16]) {
    let a = app();
    if !a.persistent || a.docs.is_empty() {
        return;
    }
    let i = a.cur;
    let d = &mut a.docs[i];
    // Reload and format-on-open replace text before the EDIT's temporary
    // modified flag is cleared. Let WM_JCHECK snapshot the final state.
    // An intervening keystroke must checkpoint against the new text.
    if a.sys_edit {
        d.jbase = false;
        return;
    }
    d.jrev = d.rev;
    if !d.jbase {
        // No full-text snapshot to replay onto yet (first edit of a saved file): take one now.
        session::checkpoint(i);
        return;
    }
    if d.jfile.is_none() {
        d.jfile = Journal::open(d.sid).ok();
    }
    let seq = d.jseq + 1;
    let ok = d.jfile.as_ref().is_some_and(|f| (&f.append).write_all(&entry(seq, pos, del, ins)).is_ok());
    if !ok {
        session::checkpoint(i);
        return;
    }
    d.jseq = seq;
    if let Some(f) = &d.jfile {
        flush_soon(&f.flush);
    }
}

/// A change to the current tab that `record` didn't see: snapshot it now.
pub fn resync() {
    let a = app();
    if a.persistent && !a.docs.is_empty() {
        let d = cur_doc();
        if d.jrev != d.rev {
            d.jrev = d.rev;
            session::checkpoint(a.cur);
        }
    }
}

/// A snapshot of tab `i` was written: with its full text (journal entries up to `jseq` are in it)
/// or without (the file on disk is the text; the journal is no longer needed).
pub fn snapshotted(i: usize, with_text: bool) {
    let d = &mut app().docs[i];
    d.jbase = with_text;
    if with_text {
        if let Some(f) = d.jfile.take() {
            let _ = f.flush.set_len(0);
        } else if d.jseq != 0 {
            // The tab may have been stashed before its checkpoint.
            // Do not create a journal just to truncate it.
            let _ = OpenOptions::new().write(true).truncate(true).open(path(d.sid));
        }
    } else {
        d.jfile = None;
        let _ = std::fs::remove_file(path(d.sid));
    }
}

pub fn forget(sid: u64) {
    let _ = std::fs::remove_file(path(sid));
}

/// Apply journal entries newer than `seq` to `t`. Returns the last sequence number applied (`seq`
/// if none were).
pub fn replay(sid: u64, seq: u64, t: &mut Vec<u16>) -> u64 {
    let Ok(b) = std::fs::read(path(sid)) else { return seq };
    apply(&b, seq, t)
}

fn apply(b: &[u8], mut seq: u64, t: &mut Vec<u16>) -> u64 {
    let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize;
    let mut i = 0;
    while i + 24 <= b.len() {
        let n = u32_at(i + 16);
        let end = i + 20 + n * 2;
        if end + 4 > b.len() || fnv(&b[i..end]) != u32_at(end) as u32 {
            break; // torn or damaged: everything after it is unreliable
        }
        let s = u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let (pos, del) = (u32_at(i + 8), u32_at(i + 12));
        if s > seq {
            if s != seq + 1 || pos + del > t.len() {
                break;
            }
            let ins: Vec<u16> = b[i + 20..end].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            t.splice(pos..pos + del, ins);
            seq = s;
        }
        i = end + 4;
    }
    seq
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn replays_in_order_and_stops_at_damage() {
        let mut j = Vec::new();
        j.extend(entry(1, 5, 0, &u(" world")));
        j.extend(entry(2, 0, 1, &u("J")));
        j.extend(entry(3, 11, 0, &u("!")));
        let mut t = u("hello");
        assert_eq!(apply(&j, 0, &mut t), 3);
        assert_eq!(String::from_utf16_lossy(&t), "Jello world!");
        // entries already in the snapshot are skipped
        let mut t = u("Jello world");
        assert_eq!(apply(&j, 2, &mut t), 3);
        assert_eq!(String::from_utf16_lossy(&t), "Jello world!");
        // a torn last entry (power cut mid-write) is ignored, earlier ones still apply
        let torn = &j[..j.len() - 3];
        let mut t = u("hello");
        assert_eq!(apply(torn, 0, &mut t), 2);
        assert_eq!(String::from_utf16_lossy(&t), "Jello world");
        // a damaged entry stops replay there
        let mut bad = j.clone();
        bad[30] ^= 0xFF;
        let mut t = u("hello");
        assert_eq!(apply(&bad, 0, &mut t), 0);
        assert_eq!(String::from_utf16_lossy(&t), "hello");
    }
}
