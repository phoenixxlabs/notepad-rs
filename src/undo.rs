//! Multi-level undo/redo. Every change to the EDIT control is reduced to a
//! single "replace [pos, pos+removed) with inserted" record; consecutive typing,
//! backspacing and deleting are coalesced word-by-word like Windows 11 Notepad.
//! Records are trimmed to the bytes that actually changed and the whole
//! history is held to a fixed memory budget (oldest steps fall off first).

use super::{CR, LF};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Type,
    Back,
    Del,
    Other,
}

pub struct Entry {
    pub pos: usize,
    pub removed: Vec<u16>,
    pub inserted: Vec<u16>,
    pub sel: (usize, usize),
    pub kind: Kind,
    /// Undone and redone together with the step before it (a tag renamed with its partner).
    pub with_prev: bool,
}

impl Entry {
    fn units(&self) -> usize {
        self.removed.len() + self.inserted.len() + 16
    }
}

/// UTF-16 units kept across undo + redo (16 MB).
const BUDGET: usize = 8 << 20;

pub struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    units: usize,
    save: Option<usize>,
    seal: bool,
}

impl History {
    pub fn new() -> Self {
        History { undo: Vec::new(), redo: Vec::new(), units: 0, save: Some(0), seal: false }
    }

    /// Drop all history; `dirty` = whether the current text differs from disk.
    pub fn reset(&mut self, dirty: bool) {
        *self = Self::new();
        if dirty {
            self.save = None;
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn modified(&self) -> bool {
        self.save != Some(self.undo.len())
    }
    pub fn mark_saved(&mut self) {
        self.save = Some(self.undo.len());
        self.seal = true;
    }
    pub fn mark_dirty(&mut self) {
        self.save = None;
    }
    /// Next change starts a new undo step (caret moved, undo/redo, ...).
    pub fn seal(&mut self) {
        self.seal = true;
    }

    /// Steps on the undo stack: more after a change than before it means the change started a step.
    pub fn depth(&self) -> usize {
        self.undo.len()
    }

    /// Undoing the newest step puts back `sel`: where the caret was before an edit that replaced more
    /// than what was selected (typing help adding a comma before the caret, say).
    pub fn set_newest_sel(&mut self, sel: (usize, usize)) {
        if let Some(e) = self.undo.last_mut() {
            e.sel = sel;
        }
    }

    pub fn push(&mut self, mut e: Entry) {
        let p = e.removed.iter().zip(&e.inserted).take_while(|(a, b)| a == b).count();
        if p > 0 {
            e.removed.drain(..p);
            e.inserted.drain(..p);
            e.pos += p;
        }
        let s = e.removed.iter().rev().zip(e.inserted.iter().rev()).take_while(|(a, b)| a == b).count();
        if s > 0 {
            e.removed.truncate(e.removed.len() - s);
            e.inserted.truncate(e.inserted.len() - s);
        }
        if e.removed.is_empty() && e.inserted.is_empty() {
            return;
        }
        for r in self.redo.drain(..) {
            self.units -= r.units();
        }
        if let Some(sp) = self.save
            && sp > self.undo.len()
        {
            self.save = None; // the saved state lived on the redo branch
        }
        if !self.seal
            && self.save != Some(self.undo.len())
            && let Some(top) = self.undo.last_mut()
        {
            let before = top.units();
            if merge(top, &e) {
                self.units = self.units - before + top.units();
                self.enforce_budget();
                return;
            }
        }
        self.seal = false;
        self.units += e.units();
        self.undo.push(e);
        self.enforce_budget();
    }

    fn enforce_budget(&mut self) {
        while self.units > BUDGET && self.undo.len() > 1 {
            let old = self.undo.remove(0);
            self.units -= old.units();
            self.save = match self.save {
                Some(0) | None => None,
                Some(n) => Some(n - 1),
            };
        }
    }

    pub fn pop_undo(&mut self) -> Option<Entry> {
        self.seal = true;
        self.undo.pop()
    }
    pub fn pop_redo(&mut self) -> Option<Entry> {
        self.seal = true;
        self.redo.pop()
    }
    pub fn push_redo(&mut self, e: Entry) {
        self.redo.push(e);
    }
    pub fn push_undo_raw(&mut self, e: Entry) {
        self.undo.push(e);
    }
    /// The newest step goes with the one before it, and undoing both puts the caret at `sel`.
    pub fn join_newest(&mut self, sel: (usize, usize)) {
        let n = self.undo.len();
        if n >= 2 {
            self.undo[n - 1].with_prev = true;
            self.undo[n - 1].sel = sel;
            self.undo[n - 2].sel = sel;
        }
        self.seal = true;
    }
    /// The next step to redo goes with the one just redone.
    pub fn redo_joined(&self) -> bool {
        self.redo.last().is_some_and(|e| e.with_prev)
    }
}

fn is_space(c: u16) -> bool {
    c == b' ' as u16 || c == b'\t' as u16
}

fn merge(top: &mut Entry, e: &Entry) -> bool {
    match (top.kind, e.kind) {
        (Kind::Type, Kind::Type) if e.removed.is_empty() && !e.inserted.is_empty() && e.pos == top.pos + top.inserted.len() => {
            let Some(&last) = top.inserted.last() else { return false };
            let c = e.inserted[0];
            if c == CR || c == LF || last == LF || (is_space(last) && !is_space(c)) {
                return false;
            }
            top.inserted.extend_from_slice(&e.inserted);
            true
        }
        (Kind::Back, Kind::Back) if e.inserted.is_empty() && top.inserted.is_empty() && e.pos + e.removed.len() == top.pos => {
            let mut r = e.removed.clone();
            r.extend_from_slice(&top.removed);
            top.removed = r;
            top.pos = e.pos;
            true
        }
        (Kind::Del, Kind::Del) if e.inserted.is_empty() && top.inserted.is_empty() && e.pos == top.pos => {
            top.removed.extend_from_slice(&e.removed);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn ty(pos: usize, s: &str) -> Entry {
        Entry { pos, removed: vec![], inserted: w(s), sel: (pos, pos), kind: Kind::Type, with_prev: false }
    }

    #[test]
    fn typing_groups_by_word() {
        let mut h = History::new();
        for (i, c) in "hello world".chars().enumerate() {
            h.push(ty(i, &c.to_string()));
        }
        assert_eq!(h.undo.len(), 2);
        assert_eq!(String::from_utf16_lossy(&h.undo[0].inserted), "hello ");
        assert_eq!(String::from_utf16_lossy(&h.undo[1].inserted), "world");
    }

    #[test]
    fn backspace_coalesces_and_save_point() {
        let mut h = History::new();
        h.push(ty(0, "abc"));
        h.mark_saved();
        assert!(!h.modified());
        for p in (0..3).rev() {
            h.push(Entry {
                pos: p,
                removed: w(&"abc"[p..p + 1]),
                inserted: vec![],
                sel: (p + 1, p + 1),
                kind: Kind::Back,
                with_prev: false,
            });
        }
        assert_eq!(h.undo.len(), 2, "saved state must not be merged into");
        assert_eq!(String::from_utf16_lossy(&h.undo[1].removed), "abc");
        assert!(h.modified());
        let e = h.pop_undo().unwrap();
        h.push_redo(e);
        assert!(!h.modified());
    }

    #[test]
    fn replace_trims_common_affixes() {
        let mut h = History::new();
        h.push(Entry { pos: 10, removed: w("the cat sat"), inserted: w("the dog sat"), sel: (0, 0), kind: Kind::Other, with_prev: false });
        let e = &h.undo[0];
        assert_eq!((e.pos, String::from_utf16_lossy(&e.removed), String::from_utf16_lossy(&e.inserted)), (14, "cat".into(), "dog".into()));
    }

    #[test]
    fn new_edit_after_undo_drops_saved_redo_branch() {
        let mut h = History::new();
        h.push(ty(0, "a"));
        h.mark_saved();
        let e = h.pop_undo().unwrap();
        h.push_redo(e);
        h.push(ty(0, "b"));
        assert!(h.modified());
        assert!(!h.can_redo());
    }
}
