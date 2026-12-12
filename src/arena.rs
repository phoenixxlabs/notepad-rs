//! A heap of its own for work that comes and goes (the web preview).
//!
//! Freed memory only goes back to Windows a whole page at a time, and in the process heap a page that
//! held a thousand of the preview's blocks usually also holds one small thing that is still alive, so
//! the page stays. Measured: a few hundred KB kept for good after one preview of an ordinary page.
//!
//! So while a [`Scope`] is open on a thread, what that thread allocates comes from a second heap that
//! lives in one reserved range of addresses. Blocks are told apart by address when they are freed, so
//! nothing has to remember where it came from. When the preview closes and nothing in the range is
//! alive any more, [`release`] destroys the heap: every page goes back at once.
//!
//! The heap is a fixed-size one, which is what keeps it in a single range. Windows doesn't hand out
//! large blocks from such a heap, and large blocks are returned whole by the process heap anyway, so
//! those keep going there, as does everything when the range is full.

use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::alloc::System;
use windows_sys::Win32::System::Memory::{HEAP_ZERO_MEMORY, HeapAlloc, HeapCreate, HeapDestroy, HeapFree, HeapReAlloc};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// The addresses reserved (not memory: pages are committed as they are used).
const SPAN: usize = 64 << 20;
/// Blocks larger than this come from the process heap.
const LARGEST: usize = 128 << 10;

/// Where the range starts (the heap's handle), or 0 while there is none.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// Blocks alive in the range.
static LIVE: AtomicUsize = AtomicUsize::new(0);
/// The thread with a scope open, or 0.
static THREAD: AtomicU32 = AtomicU32::new(0);
/// Set if Windows ever hands out a block outside the range: the second heap is then left alone.
static OFF: AtomicBool = AtomicBool::new(false);

pub struct Routed;

#[inline]
fn within(base: usize, p: *mut u8) -> bool {
    base != 0 && (p as usize).wrapping_sub(base) < SPAN
}

/// A block from the range, if a scope is open on this thread and the block is one it can hold.
#[inline]
unsafe fn take(l: Layout, flags: u32) -> *mut u8 {
    let t = THREAD.load(Relaxed);
    if t == 0 || l.size() > LARGEST || l.align() > 16 || t != unsafe { GetCurrentThreadId() } {
        return core::ptr::null_mut();
    }
    let base = BASE.load(Relaxed);
    if base == 0 {
        return core::ptr::null_mut();
    }
    let p = unsafe { HeapAlloc(base as *mut c_void, flags, l.size()) } as *mut u8;
    if p.is_null() {
        return p;
    }
    if !within(base, p) {
        // not where a fixed-size heap keeps its blocks: it couldn't be told apart later
        unsafe { HeapFree(base as *mut c_void, 0, p as *const c_void) };
        OFF.store(true, Relaxed);
        THREAD.store(0, Relaxed);
        return core::ptr::null_mut();
    }
    LIVE.fetch_add(1, Relaxed);
    p
}

unsafe impl GlobalAlloc for Routed {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { take(l, 0) };
        if p.is_null() { unsafe { System.alloc(l) } } else { p }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { take(l, HEAP_ZERO_MEMORY) };
        if p.is_null() { unsafe { System.alloc_zeroed(l) } } else { p }
    }

    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let base = BASE.load(Relaxed);
        if within(base, p) {
            unsafe { HeapFree(base as *mut c_void, 0, p as *const c_void) };
            LIVE.fetch_sub(1, Relaxed);
        } else {
            unsafe { System.dealloc(p, l) }
        }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let base = BASE.load(Relaxed);
        if !within(base, p) {
            return unsafe { System.realloc(p, l, new) };
        }
        if new <= LARGEST {
            let q = unsafe { HeapReAlloc(base as *mut c_void, 0, p as *const c_void, new) } as *mut u8;
            if !q.is_null() {
                return q;
            }
        }
        // it outgrew the range (or the range is full): it moves to the process heap
        let q = unsafe { System.alloc(Layout::from_size_align_unchecked(new, l.align())) };
        if !q.is_null() {
            unsafe {
                core::ptr::copy_nonoverlapping(p, q, l.size().min(new));
                HeapFree(base as *mut c_void, 0, p as *const c_void);
            }
            LIVE.fetch_sub(1, Relaxed);
        }
        q
    }
}

/// While this lives, what the thread allocates comes from the second heap.
pub struct Scope(u32);

/// Open a scope. Only around work whose results are all dropped before [`release`] is called: a block
/// that outlives the preview keeps the whole range.
pub fn enter() -> Scope {
    let was = THREAD.load(Relaxed);
    if OFF.load(Relaxed) {
        return Scope(was);
    }
    if BASE.load(Relaxed) == 0 {
        let h = unsafe { HeapCreate(0, 0, SPAN) };
        if h.is_null() {
            return Scope(was);
        }
        BASE.store(h as usize, Relaxed);
    }
    THREAD.store(unsafe { GetCurrentThreadId() }, Relaxed);
    Scope(was)
}

impl Drop for Scope {
    fn drop(&mut self) {
        THREAD.store(self.0, Relaxed);
    }
}

/// Give the range back, if nothing in it is alive. Says whether there is no range any more.
pub fn release() -> bool {
    if THREAD.load(Relaxed) != 0 || LIVE.load(Relaxed) != 0 {
        return BASE.load(Relaxed) == 0;
    }
    let base = BASE.swap(0, Relaxed);
    if base != 0 {
        unsafe { HeapDestroy(base as *mut c_void) };
    }
    true
}

/// Blocks alive in the range (for the tests).
pub fn live() -> usize {
    LIVE.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    // One test: the scope belongs to a thread, and the range to the process.
    #[test]
    fn blocks_come_from_the_range_and_go_back() {
        assert!(release());
        let outside = vec![1u8; 100];
        {
            let _s = enter();
            let base = BASE.load(Relaxed);
            assert!(base != 0);
            let mut v: Vec<u32> = Vec::new();
            for i in 0..1000 {
                v.push(i);
            }
            assert!(within(base, v.as_ptr() as *mut u8));
            let s = String::from("in the range");
            assert!(within(base, s.as_ptr() as *mut u8));
            assert!(!within(base, outside.as_ptr() as *mut u8));
            let z = vec![0u64; 64];
            assert!(within(base, z.as_ptr() as *mut u8) && z.iter().all(|&x| x == 0));
            // a block that grows past the largest size moves out, with what it held
            let mut big: Vec<u8> = Vec::with_capacity(1000);
            big.extend(core::iter::repeat_n(7u8, 1000));
            assert!(within(base, big.as_ptr() as *mut u8));
            big.resize(LARGEST * 2, 9);
            assert!(!within(base, big.as_ptr() as *mut u8));
            assert!(big[..1000].iter().all(|&x| x == 7) && big[1000..].iter().all(|&x| x == 9));
            // other threads are left alone
            std::thread::spawn(move || {
                let v = [3u8; 64];
                assert!(!within(base, v.as_ptr() as *mut u8));
            })
            .join()
            .unwrap();
            assert!(live() >= 3);
            assert!(!release() && BASE.load(Relaxed) == base, "a scope is open");
            // nested scopes close in order
            {
                let _t = enter();
            }
            assert!(THREAD.load(Relaxed) != 0);
            drop((v, s, z, big));
        }
        // freed after the scope closed: still told apart by address
        assert_eq!(THREAD.load(Relaxed), 0);
        let after = [2u8; 100];
        assert!(!within(BASE.load(Relaxed), after.as_ptr() as *mut u8));
        assert_eq!(live(), 0);
        assert!(release());
        assert_eq!(BASE.load(Relaxed), 0);
        drop(outside);
    }
}
