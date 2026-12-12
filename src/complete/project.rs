//! The other files of the project, for a class the file itself doesn't declare: `Dog d` lists the
//! members of the `Dog` in `Dog.java` next door.
//!
//! Safety. Files are only ever read, as text, and nothing in them is run, loaded or followed:
//! - only a saved file on a fixed local drive has a project (never a network share or a stick);
//! - the search stays inside the project: the nearest folder above the file that holds a project
//!   marker (`.git`, `pom.xml`, `package.json`, `Cargo.toml`, ...), at most six levels up and never
//!   a drive's root. With no marker, only the file's own folder is looked at;
//! - links and junctions are never followed, so the search can't leave the project or go round;
//!   hidden folders, dependency and build folders are skipped;
//! - everything is bounded: file size, files read, folders walked, and the time one list may take.
//!
//! Memory. A file is read into pages asked of Windows directly and handed back as soon as the list
//! has been worked out. While the list is open only the place of what was found is remembered, so
//! narrowing it as you type doesn't search again. Nothing is indexed and nothing outlives the list.

use super::*;
use std::cell::{Cell, RefCell, UnsafeCell};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

/// The largest file read.
const FILE_MAX: u64 = 256 * 1024;
/// The most folder entries looked at for one list.
const ENTRIES: usize = 4000;
/// How deep below the project's folder the search goes.
const DEPTH: usize = 8;
/// The most time one list may spend on other files, in milliseconds.
const BUDGET: u64 = 150;
/// The most files held at once.
const LOADS: usize = 6;
// Input bytes, including the file being decoded. Each byte needs at most
// three bytes of temporary storage (raw input and UTF-16 output).
const HELD_MAX: usize = 384 * 1024;
const READ_MAX: usize = 1024 * 1024;
/// The most files of the same folder read when no file is named after the class.
const SIBLINGS: usize = 40;

const MARKERS: &[&str] = &[
    ".git",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "package.json",
    "Cargo.toml",
    "go.mod",
    "pyproject.toml",
    "setup.py",
    "CMakeLists.txt",
    "pubspec.yaml",
    "Package.swift",
    "composer.json",
    "Gemfile",
];
const SKIPPED: &[&str] = &[
    "node_modules",
    "target",
    "build",
    "dist",
    "out",
    "bin",
    "obj",
    "__pycache__",
    "venv",
    "env",
    "vendor",
    "Pods",
    "DerivedData",
    "site-packages",
];
/// Extensions that are one language's files.
const FAMILIES: &[&[&str]] = &[
    &["java", "kt", "kts", "groovy", "scala"],
    &["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"],
    &["c", "h", "cpp", "cc", "cxx", "hpp", "hh", "hxx", "m", "mm"],
    &["py", "pyi"],
];

/// What one open list remembers of the project: where a class was found, and what wasn't.
pub(super) struct Memo {
    miss: [u32; 12],
    misses: u8,
    hit: [u32; 2],
    len: [u16; 2],
    path: [[u16; 260]; 2],
    next: u8,
}

impl Memo {
    pub(super) fn clear(&mut self) {
        self.misses = 0;
        self.hit = [0; 2];
        self.next = 0;
    }
}

pub(super) struct Proj<'m> {
    file: PathBuf,
    local: std::cell::OnceCell<bool>,
    held: Cell<usize>,
    read_bytes: Cell<usize>,
    memo: RefCell<&'m mut Memo>,
    deadline: u64,
    /// The files read for this list: base address and input byte count.
    loads: UnsafeCell<[(*mut u16, usize); LOADS]>,
    n: Cell<usize>,
    seen: Cell<usize>,
}

impl Drop for Proj<'_> {
    fn drop(&mut self) {
        let loads = self.loads.get_mut();
        for l in loads.iter().take(self.n.get()) {
            unsafe { VirtualFree(l.0 as *mut c_void, 0, MEM_RELEASE) };
        }
    }
}

fn hash(name: &[u16]) -> u32 {
    let mut h = 0x811C_9DC5u32;
    for &c in name {
        h = (h ^ c as u32).wrapping_mul(0x0100_0193);
    }
    h | 1
}

/// `DogHouse` as a file would be named in Rust, Python, Go or Ruby: `dog_house`.
fn snake(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

impl<'m> Proj<'m> {
    /// Prepare the path. Drive and folder checks wait for an unresolved type.
    pub(super) fn open(path: &[u16], memo: &'m mut Memo) -> Option<Self> {
        let p = String::from_utf16(path).ok()?;

        Some(Proj {
            file: PathBuf::from(p),
            local: std::cell::OnceCell::new(),
            held: Cell::new(0),
            read_bytes: Cell::new(0),
            memo: RefCell::new(memo),
            deadline: unsafe { GetTickCount64() } + BUDGET,
            loads: UnsafeCell::new([(null_mut(), 0); LOADS]),
            n: Cell::new(0),
            seen: Cell::new(0),
        })
    }

    fn late(&self) -> bool {
        (unsafe { GetTickCount64() }) > self.deadline
    }

    /// The same language as the file being edited?
    fn kin(&self, other: &Path) -> bool {
        let ext = |p: &Path| p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        let (Some(a), Some(b)) = (ext(&self.file), ext(other)) else { return false };
        a == b || FAMILIES.iter().any(|f| f.contains(&a.as_str()) && f.contains(&b.as_str()))
    }

    /// Read a file as text. The text lives until this project is dropped.
    fn read(&self, path: &Path) -> Option<&[u16]> {
        let k = self.n.get();
        if k == LOADS || path == self.file || self.late() {
            return None;
        }
        let m = fs::symlink_metadata(path).ok()?;
        if !packages::ordinary(&m) || !m.is_file() || m.len() == 0 || m.len() > FILE_MAX {
            return None;
        }
        // (opened as the link itself, should it have become one since: then it is refused)
        let file = OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL).open(path).ok()?;
        let m = file.metadata().ok()?;
        if !packages::ordinary(&m) || !m.is_file() || m.len() == 0 || m.len() > FILE_MAX {
            return None;
        }
        let len = m.len() as usize;
        if self.held.get() + len > HELD_MAX || self.read_bytes.get() + len > READ_MAX {
            return None;
        }
        self.read_bytes.set(self.read_bytes.get() + len);
        // the text, then the bytes it is made from
        let base = unsafe { VirtualAlloc(null(), len * 3, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        if base.is_null() {
            return None;
        }
        let bytes = unsafe { core::slice::from_raw_parts_mut(base.add(len * 2), len) };
        let text = unsafe { core::slice::from_raw_parts_mut(base as *mut u16, len) };
        let n = if (&file).read_exact(bytes).is_ok() { decode(bytes, text) } else { None };
        let Some(n) = n else {
            unsafe { VirtualFree(base as *mut c_void, 0, MEM_RELEASE) };
            return None;
        };
        unsafe { (*self.loads.get())[k] = (base as *mut u16, len) };
        self.held.set(self.held.get() + len);
        self.n.set(k + 1);
        Some(&text[..n])
    }

    /// Give back the file read last: it wasn't the one.
    fn unread(&self) {
        let k = self.n.get();
        if k > 0 {
            let (base, len) = unsafe { (*self.loads.get())[k - 1] };
            self.held.set(self.held.get() - len);
            unsafe { VirtualFree(base as *mut c_void, 0, MEM_RELEASE) };
            self.n.set(k - 1);
        }
    }

    /// The text of the file that declares `class`, as `declares` judges it.
    pub(super) fn find(&self, class: &[u16], declares: &dyn Fn(&[u16]) -> bool) -> Option<&[u16]> {
        let h = hash(class);
        let mut borrowed = self.memo.try_borrow_mut().ok()?;
        let memo = &mut **borrowed;
        if memo.miss[..memo.misses as usize].contains(&h) {
            return None;
        }
        // No drive or metadata queries for builtins, in-file declarations
        // or cached misses. Validate before any access to another file.
        if self.late() || !*self.local.get_or_init(|| self.file.to_str().is_some_and(packages::local)) {
            return None;
        }
        // found for this list before: straight to it
        for k in 0..2 {
            if memo.hit[k] == h {
                let path = PathBuf::from(String::from_utf16_lossy(&memo.path[k][..memo.len[k] as usize]));
                if let Some(t) = self.read(&path) {
                    if declares(t) {
                        return Some(t);
                    }
                    self.unread();
                }
            }
        }
        let name = String::from_utf16(class).ok()?;
        let mut found = None;
        self.candidates(&name, &mut |path| {
            let Some(t) = self.read(path) else { return false };
            if declares(t) {
                found = Some((path.to_path_buf(), t.as_ptr(), t.len()));
                return true;
            }
            self.unread();
            false
        });
        match found {
            Some((path, p, n)) => {
                let w: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
                if w.len() <= 260 {
                    let k = (memo.next % 2) as usize;
                    memo.next = memo.next.wrapping_add(1);
                    memo.hit[k] = h;
                    memo.len[k] = w.len() as u16;
                    memo.path[k][..w.len()].copy_from_slice(&w);
                }
                Some(unsafe { core::slice::from_raw_parts(p, n) })
            }
            None => {
                if (memo.misses as usize) < memo.miss.len() {
                    memo.miss[memo.misses as usize] = h;
                    memo.misses += 1;
                }
                None
            }
        }
    }

    /// The files that might declare `name`, likeliest first, until `take` says it has its file.
    fn candidates(&self, name: &str, take: &mut dyn FnMut(&Path) -> bool) {
        let Some(dir) = self.file.parent() else { return };
        let low = snake(name);
        let named =
            |p: &Path| p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(name) || s.eq_ignore_ascii_case(&low));
        // 1. a file of this folder named after it
        if self.folder(dir, &mut |p, is_dir| !is_dir && named(p) && self.kin(p) && take(p)) {
            return;
        }
        // 2. one anywhere in the project
        if !self.exhausted()
            && let Some(root) = root(dir)
            && self.walk(&root, 0, &mut |p| named(p) && self.kin(p) && take(p))
        {
            return;
        }
        // 3. any file of this folder: one file may hold many classes
        let mut tried = 0;
        self.folder(dir, &mut |p, is_dir| {
            if is_dir || named(p) || !self.kin(p) || tried == SIBLINGS {
                return false;
            }
            tried += 1;
            take(p)
        });
    }

    fn exhausted(&self) -> bool {
        self.seen.get() >= ENTRIES || self.n.get() >= LOADS || self.read_bytes.get() >= READ_MAX || self.late()
    }

    // Depth-first traversal retains only the current ancestry, even for a
    // folder with thousands of subdirectories. Stop opening folders at the budget.
    fn walk(&self, dir: &Path, depth: usize, take: &mut dyn FnMut(&Path) -> bool) -> bool {
        self.folder(dir, &mut |p, is_dir| {
            if is_dir { depth < DEPTH && self.walk(p, depth + 1, take) } else { self.file.parent() != Some(dir) && take(p) }
        })
    }

    /// Go through a folder's own entries, in the order Windows gives them. True when `each` said
    /// to stop. Links, hidden entries and folders that are not source are passed over.
    fn folder(&self, dir: &Path, each: &mut dyn FnMut(&Path, bool) -> bool) -> bool {
        if self.exhausted() {
            return false;
        }
        let Ok(entries) = fs::read_dir(dir) else { return false };
        for entry in entries.flatten() {
            if self.exhausted() {
                return false;
            }
            self.seen.set(self.seen.get() + 1);
            let Ok(m) = entry.metadata() else { continue };
            if !packages::ordinary(&m) {
                continue;
            }
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0 {
                continue;
            }
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            if name.starts_with('.') || (m.is_dir() && SKIPPED.iter().any(|s| s.eq_ignore_ascii_case(name))) {
                continue;
            }
            if each(&path, m.is_dir()) {
                return true;
            }
        }
        false
    }
}

/// The folder the project lives in: the nearest one above `dir` with a project marker.
fn root(dir: &Path) -> Option<PathBuf> {
    for parent in dir.ancestors().take(6) {
        parent.parent()?;
        if MARKERS.iter().any(|m| fs::symlink_metadata(parent.join(m)).is_ok()) {
            return Some(parent.to_path_buf());
        }
    }
    None
}

/// UTF-8 into UTF-16. None for what isn't text (a zero byte, or UTF-16 itself).
fn decode(bytes: &[u8], out: &mut [u16]) -> Option<usize> {
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if b.starts_with(&[0xFF, 0xFE]) || b.starts_with(&[0xFE, 0xFF]) {
        return None;
    }
    let (mut i, mut n) = (0, 0);
    while i < b.len() {
        let c = b[i];
        if c == 0 {
            return None;
        }
        let (len, mut cp) = match c {
            0..=0x7F => (1, c as u32),
            0xC0..=0xDF => (2, (c & 0x1F) as u32),
            0xE0..=0xEF => (3, (c & 0x0F) as u32),
            0xF0..=0xF7 => (4, (c & 0x07) as u32),
            _ => (1, 0xFFFD),
        };
        if len > 1 {
            if i + len > b.len() || !b[i + 1..i + len].iter().all(|&x| x & 0xC0 == 0x80) {
                cp = 0xFFFD;
                i += 1;
            } else {
                for &x in &b[i + 1..i + len] {
                    cp = (cp << 6) | (x & 0x3F) as u32;
                }
                i += len;
            }
        } else {
            i += 1;
        }
        // (a unit for every byte at most, so there is always room)
        if cp >= 0x10000 {
            let v = cp - 0x10000;
            out[n] = 0xD800 + (v >> 10) as u16;
            out[n + 1] = 0xDC00 + (v & 0x3FF) as u16;
            n += 2;
        } else {
            out[n] = cp as u16;
            n += 1;
        }
    }
    Some(n)
}

#[test]
fn temporary_source_limits_and_lazy_lookup() {
    let mut memo: Memo = unsafe { std::mem::zeroed() };
    let dir = std::env::temp_dir().join(format!("nprs-budget-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("A.java");
    let other = dir.join("B.java");
    fs::write(&file, "class A {}").unwrap();
    fs::write(&other, vec![b'x'; FILE_MAX as usize]).unwrap();
    {
        let path = file.to_string_lossy().encode_utf16().collect::<Vec<_>>();
        let mut p = Proj::open(&path, &mut memo).unwrap();
        assert!(p.local.get().is_none());
        p.deadline = u64::MAX;
        assert!(p.read(&other).is_some());
        assert!(p.read(&other).is_none());
        p.unread();
        assert_eq!(p.held.get(), 0);
        for _ in 1..(READ_MAX / FILE_MAX as usize) {
            assert!(p.read(&other).is_some());
            p.unread();
        }
        assert!(p.read(&other).is_none());
        assert!(p.exhausted());
    }
    fs::remove_file(other).unwrap();
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
}
