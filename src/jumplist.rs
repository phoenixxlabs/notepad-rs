//! The taskbar's jump list (a right click on Notepad's button there): the files opened last, and New
//! window.
//!
//! The list is kept by the shell, and talking to the shell loads a lot of it into the process that
//! does: so a helper process does the talking (`notepad-rs.exe --helper jumplist <file>...`), a few
//! seconds after the list of recent files has changed, and is gone again (src/helper.rs has the reasons).
//! What was sent last is remembered in the registry, so nothing is started when nothing changed.

use super::*;
use core::mem::transmute_copy;
use std::process::{Command, Stdio};

pub const TIMER: usize = 0x4A4C;
/// How many files the list shows.
const SHOWN: usize = 10;

type Hr = i32;
pub type Obj = *mut c_void;

#[repr(C)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

const CLSID_LIST: Guid = Guid(0x77f10cf0, 0x3db5, 0x4966, [0xb5, 0x20, 0xb7, 0xc5, 0x4f, 0xd3, 0x5e, 0xd6]);
const IID_LIST: Guid = Guid(0x6332debf, 0x87b5, 0x4670, [0x90, 0xc0, 0x5e, 0x57, 0xb4, 0x08, 0xa4, 0x9e]);
const CLSID_COLLECTION: Guid = Guid(0x2d3468c1, 0x36a7, 0x43b6, [0xac, 0x24, 0xd3, 0xf0, 0x2f, 0xd9, 0x60, 0x7a]);
const IID_COLLECTION: Guid = Guid(0x5632b1a4, 0xe38a, 0x400a, [0x92, 0x8a, 0xd4, 0xcd, 0x63, 0x23, 0x02, 0x95]);
const IID_ARRAY: Guid = Guid(0x92ca9dcd, 0x5622, 0x4bba, [0xa8, 0x05, 0x5e, 0x9f, 0x54, 0x1b, 0xd8, 0xc9]);
const CLSID_LINK: Guid = Guid(0x00021401, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_LINK: Guid = Guid(0x000214f9, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_STORE: Guid = Guid(0x886d8eeb, 0x8cf2, 0x4446, [0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99]);

/// PKEY_Title: the name a link is shown under.
#[repr(C)]
struct Key(Guid, u32);
const TITLE: Key = Key(Guid(0xf29f85e0, 0x4ff9, 0x1068, [0xab, 0x91, 0x08, 0x00, 0x2b, 0x27, 0xb3, 0xd9]), 2);

/// A PROPVARIANT holding a string (VT_LPWSTR).
#[repr(C)]
struct Variant {
    vt: u16,
    pad: [u16; 3],
    text: *const u16,
    more: usize,
}

/// Method `slot` of COM object `obj`.
pub unsafe fn vt<T: Copy>(obj: Obj, slot: usize) -> T {
    unsafe { transmute_copy(&*(*(obj as *const *const *const c_void)).add(slot)) }
}

/// Releases a COM object when it goes out of scope.
pub struct Com(pub Obj);

impl Drop for Com {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let release: unsafe extern "system" fn(Obj) -> u32 = vt(self.0, 2);
                release(self.0);
            }
        }
    }
}

pub type Create = unsafe extern "system" fn(*const Guid, Obj, u32, *const Guid, *mut Obj) -> Hr;
type Query = unsafe extern "system" fn(Obj, *const Guid, *mut Obj) -> Hr;
type SetText = unsafe extern "system" fn(Obj, *const u16) -> Hr;

pub unsafe fn make(create: Create, class: &Guid, iid: &Guid) -> Option<Com> {
    let mut o = Com(null_mut());
    (unsafe { create(class, null_mut(), 1, iid, &mut o.0) } >= 0 && !o.0.is_null()).then_some(o)
}

/// A link that starts this program with `args`, shown as `title`.
unsafe fn link(create: Create, exe: &[u16], args: &[u16], title: &[u16], tip: &[u16]) -> Option<Com> {
    unsafe {
        let l = make(create, &CLSID_LINK, &IID_LINK)?;
        let set_args: SetText = vt(l.0, 11);
        let set_tip: SetText = vt(l.0, 7);
        let set_path: SetText = vt(l.0, 20);
        let set_icon: unsafe extern "system" fn(Obj, *const u16, i32) -> Hr = vt(l.0, 17);
        if set_path(l.0, zt(exe).as_ptr()) < 0 {
            return None;
        }
        set_args(l.0, zt(args).as_ptr());
        set_icon(l.0, zt(exe).as_ptr(), 0);
        // a tip is no longer than 260
        let tip: Vec<u16> = tip.iter().copied().take(259).collect();
        set_tip(l.0, zt(&tip).as_ptr());
        let query: Query = vt(l.0, 0);
        let mut store = Com(null_mut());
        if query(l.0, &IID_STORE, &mut store.0) >= 0 && !store.0.is_null() {
            let name = zt(title);
            let v = Variant { vt: 31, pad: [0; 3], text: name.as_ptr(), more: 0 };
            let set_value: unsafe extern "system" fn(Obj, *const Key, *const Variant) -> Hr = vt(store.0, 6);
            let commit: unsafe extern "system" fn(Obj) -> Hr = vt(store.0, 7);
            if set_value(store.0, &TITLE, &v) < 0 || commit(store.0) < 0 {
                return None;
            }
        }
        Some(l)
    }
}

/// What the links in `array` start this program with: the files the user took off the list. They must
/// not be put back on it (the shell refuses the whole list if one is).
unsafe fn removed(array: Obj) -> Vec<Vec<u16>> {
    let mut out = Vec::new();
    if array.is_null() {
        return out;
    }
    unsafe {
        let count: unsafe extern "system" fn(Obj, *mut u32) -> Hr = vt(array, 3);
        let at: unsafe extern "system" fn(Obj, u32, *const Guid, *mut Obj) -> Hr = vt(array, 4);
        let mut n = 0u32;
        if count(array, &mut n) < 0 {
            return out;
        }
        for i in 0..n.min(200) {
            let mut l = Com(null_mut());
            if at(array, i, &IID_LINK, &mut l.0) < 0 || l.0.is_null() {
                continue;
            }
            let get_args: unsafe extern "system" fn(Obj, *mut u16, i32) -> Hr = vt(l.0, 10);
            let mut buf = [0u16; 1024];
            if get_args(l.0, buf.as_mut_ptr(), 1024) >= 0 {
                out.push(buf[..wlen(buf.as_ptr()).min(1023)].to_vec());
            }
        }
    }
    out
}

/// The command line that opens `path`.
fn quoted(path: &[u16]) -> Vec<u16> {
    let mut v = vec![b'"' as u16];
    v.extend_from_slice(path);
    v.push(b'"' as u16);
    v
}

/// Give the shell the list: New window, and `files`. With `clear`, take the list away instead. Says
/// what went wrong, if anything did.
fn apply(files: &[Vec<u16>], clear: bool) -> Result<(), String> {
    unsafe {
        let co_init: unsafe extern "system" fn(*const c_void, u32) -> Hr =
            transmute(sys_proc("ole32.dll", b"CoInitializeEx\0").ok_or("no COM")?);
        let create: Create = transmute(sys_proc("ole32.dll", b"CoCreateInstance\0").ok_or("no COM")?);
        co_init(null(), 2);
        let mut exe = [0u16; 1024];
        GetModuleFileNameW(null_mut(), exe.as_mut_ptr(), 1024);
        let exe = &exe[..wlen(exe.as_ptr())];
        let list = make(create, &CLSID_LIST, &IID_LIST).ok_or("the shell has no jump lists")?;
        if clear {
            let delete: SetText = vt(list.0, 10);
            let hr = delete(list.0, null());
            return if hr >= 0 { Ok(()) } else { Err(format!("DeleteList {hr:#x}")) };
        }
        let begin: unsafe extern "system" fn(Obj, *mut u32, *const Guid, *mut Obj) -> Hr = vt(list.0, 4);
        let mut slots = 0u32;
        let mut gone = Com(null_mut());
        let hr = begin(list.0, &mut slots, &IID_ARRAY, &mut gone.0);
        if hr < 0 {
            return Err(format!("BeginList {hr:#x}"));
        }
        let gone = removed(gone.0);
        type Add = unsafe extern "system" fn(Obj, Obj) -> Hr;
        let text = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        // the files
        let recent = make(create, &CLSID_COLLECTION, &IID_COLLECTION).ok_or("no collection")?;
        let add: Add = vt(recent.0, 5);
        let mut shown = 0;
        for f in files.iter().filter(|f| !f.is_empty()) {
            let args = quoted(f);
            if shown >= SHOWN.min(slots.max(1) as usize) || gone.iter().any(|g| eq_path(g, &args)) {
                continue;
            }
            let name: Vec<u16> = file_name(f).encode_utf16().collect();
            if let Some(l) = link(create, exe, &args, &name, f) {
                shown += (add(recent.0, l.0) >= 0) as usize;
            }
        }
        if shown > 0 {
            let append: unsafe extern "system" fn(Obj, *const u16, Obj) -> Hr = vt(list.0, 5);
            // (refused when Windows is set not to show recent items at all: the rest of the list still goes)
            append(list.0, w("Recent").as_ptr(), recent.0);
        }
        // and what can always be done
        let tasks = make(create, &CLSID_COLLECTION, &IID_COLLECTION).ok_or("no collection")?;
        let new_window = link(create, exe, &text("/new"), &text("New window"), &text("Open another Notepad window")).ok_or("no link")?;
        let add: Add = vt(tasks.0, 5);
        add(tasks.0, new_window.0);
        let add_tasks: unsafe extern "system" fn(Obj, Obj) -> Hr = vt(list.0, 7);
        let hr = add_tasks(list.0, tasks.0);
        if hr < 0 {
            return Err(format!("AddUserTasks {hr:#x}"));
        }
        let commit: unsafe extern "system" fn(Obj) -> Hr = vt(list.0, 8);
        let hr = commit(list.0);
        if hr < 0 {
            return Err(format!("CommitList {hr:#x}"));
        }
        Ok(())
    }
}

/// Take this program's list away (it is being uninstalled).
pub fn clear() {
    let _ = apply(&[], true);
}

/// `--helper jumplist [--clear] <file>...`: says `ok` or what went wrong on stdout.
pub fn helper(a: &[String]) {
    use std::io::Write;
    let clear = a.get(3).is_some_and(|s| s == "--clear");
    let files: Vec<Vec<u16>> = a.iter().skip(3).filter(|s| *s != "--clear").map(|s| s.encode_utf16().collect()).collect();
    let said = match apply(&files, clear) {
        Ok(()) => "ok".to_string(),
        Err(why) => format!("error {why}"),
    };
    let _ = std::io::stdout().write_all(said.as_bytes());
}

// ---- in Notepad ----------------------------------------------------------------------------------------

/// A number that changes when the list would: the program's place, and the files in their order.
fn stamp(exe: &[u16], files: &[Vec<u16>]) -> u32 {
    let mut h = 0x811C9DC5u32;
    let mut eat = |s: &[u16]| {
        for &c in s.iter().chain(Some(&0)) {
            h = (h ^ findbar::fold(c) as u32).wrapping_mul(0x01000193);
        }
    };
    eat(exe);
    for f in files.iter().take(SHOWN) {
        eat(f);
    }
    h | 1 // (never the 0 of "not sent yet")
}

/// The list of recent files has changed (or Notepad has just started): send the jump list in a few
/// seconds, when the opening and saving is over.
pub fn later() {
    let a = app();
    // (a window of its own profile is a test, or somebody trying something: the list is the real one's)
    // Nor is it a portable Notepad's to write in, or anybody's where an administrator says no.
    let may = !place::get().portable && !place::forbids(place::NO_JUMP_LIST);
    if may && !a.hwnd.is_null() && a.persistent && std::env::var_os("NOTEPAD_RS_PROFILE").is_none() {
        unsafe { SetTimer(a.hwnd, TIMER, 4000, None) };
    }
}

/// The few seconds are over: send the list, unless it is the one that was sent last.
pub fn on_timer() {
    let a = app();
    unsafe { KillTimer(a.hwnd, TIMER) };
    if place::get().portable || place::forbids(place::NO_JUMP_LIST) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let exe16: Vec<u16> = exe.to_string_lossy().encode_utf16().collect();
    let now = stamp(&exe16, &a.recent);
    if reg_dword("JumpList") == Some(now) {
        return;
    }
    use std::os::windows::process::CommandExt;
    let files: Vec<String> = a.recent.iter().take(SHOWN).map(|f| String::from_utf16_lossy(f)).collect();
    let started = Command::new(exe)
        .args(["--helper", "jumplist"])
        .args(files)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    if started.is_ok() {
        reg_set("JumpList", REG_DWORD, &now as *const u32 as *const c_void, 4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn the_stamp_follows_the_list() {
        let exe = u(r"C:\Programs\notepad-rs.exe");
        let files = vec![u(r"C:\a.txt"), u(r"C:\b.txt")];
        let s = stamp(&exe, &files);
        assert_ne!(s, 0);
        assert_eq!(s, stamp(&exe, &files.clone()));
        assert_eq!(s, stamp(&u(r"c:\programs\NOTEPAD-RS.EXE"), &files), "capitals in a path are no change");
        assert_ne!(s, stamp(&exe, &[files[1].clone(), files[0].clone()]), "the order is");
        assert_ne!(s, stamp(&exe, &files[..1]));
        assert_ne!(s, stamp(&u(r"D:\notepad-rs.exe"), &files), "and so is the program moving");
        assert_ne!(stamp(&exe, &[u("ab"), u("c")]), stamp(&exe, &[u("a"), u("bc")]));
        // only the files that are shown count
        let many: Vec<Vec<u16>> = (0..15).map(|i| u(&format!("f{i}"))).collect();
        assert_eq!(stamp(&exe, &many), stamp(&exe, &many[..SHOWN]));
    }

    #[test]
    fn a_path_is_quoted() {
        assert_eq!(quoted(&u(r"C:\my notes\a b.txt")), u(r#""C:\my notes\a b.txt""#));
    }
}
