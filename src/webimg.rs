//! Pictures for the preview pane, decoded in a helper process (`--helper img <owner window>`).
//!
//! Memory rule: Windows' codecs (WIC) and whole decoded pictures never enter Notepad. The pane asks
//! for a picture's size, then for its pixels at the size it is shown; the helper answers with just
//! those. It exits when the pane closes, when the owner goes away, or after two idle minutes.
//!
//! Requests arrive by WM_COPYDATA and are answered from the message loop, not from inside the
//! handler: COM refuses outgoing calls while a cross-process SendMessage is being answered.

use super::*;
use crate::webpane::{IMG_BYE, IMG_DONE, IMG_HELLO, IMG_REQ};
use core::ffi::c_void;
use core::mem::transmute_copy;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

type Hr = i32;
type Obj = *mut c_void;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const CLSID_FACTORY: Guid = Guid(0xcacaf262, 0x9370, 0x4615, [0xa1, 0x3b, 0x9f, 0x55, 0x39, 0xda, 0x4c, 0x0a]);
const IID_FACTORY: Guid = Guid(0xec5ec8a9, 0xc395, 0x4314, [0x9c, 0x77, 0x54, 0xd7, 0xa9, 0x35, 0xff, 0x70]);
/// 32 bits a pixel: blue, green, red, alpha, colours already multiplied by alpha.
const PBGRA: Guid = Guid(0x6fddc324, 0x4e03, 0x4bfe, [0xb1, 0x85, 0x3d, 0x77, 0x76, 0x8d, 0xc9, 0x10]);

/// Method `slot` of COM object `obj`.
unsafe fn vt<T: Copy>(obj: Obj, slot: usize) -> T {
    unsafe { transmute_copy(&*(*(obj as *const *const *const c_void)).add(slot)) }
}

/// Releases a COM object when it goes out of scope.
struct Com(Obj);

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

struct Serve {
    factory: Com,
    owner: HWND,
    last: u64,
    queue: Vec<Vec<u8>>,
}

static mut SERVE: *mut Serve = null_mut();

/// A picture's natural size, the size it was scaled to, and those pixels.
type Decoded = ((u32, u32), (u32, u32), Vec<u8>);

/// One request: the picture's natural size, and its pixels scaled to fit `max` (none if `max` is 0).
unsafe fn decode(factory: Obj, max: (u32, u32), inline: bool, data: &[u8]) -> Option<Decoded> {
    unsafe {
        let mut dec = Com(null_mut());
        let mut stream = Com(null_mut());
        let path: Vec<u16>;
        if inline {
            let create: unsafe extern "system" fn(Obj, *mut Obj) -> Hr = vt(factory, 14);
            if create(factory, &mut stream.0) < 0 {
                return None;
            }
            let init: unsafe extern "system" fn(Obj, *const u8, u32) -> Hr = vt(stream.0, 16);
            if init(stream.0, data.as_ptr(), data.len() as u32) < 0 {
                return None;
            }
            let open: unsafe extern "system" fn(Obj, Obj, *const Guid, i32, *mut Obj) -> Hr = vt(factory, 4);
            if open(factory, stream.0, null(), 0, &mut dec.0) < 0 {
                return None;
            }
        } else {
            path = data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).chain([0]).collect();
            let open: unsafe extern "system" fn(Obj, *const u16, *const Guid, u32, i32, *mut Obj) -> Hr = vt(factory, 3);
            if open(factory, path.as_ptr(), null(), 0x8000_0000, 0, &mut dec.0) < 0 {
                return None;
            }
        }
        let mut frame = Com(null_mut());
        let get_frame: unsafe extern "system" fn(Obj, u32, *mut Obj) -> Hr = vt(dec.0, 13);
        if get_frame(dec.0, 0, &mut frame.0) < 0 {
            return None;
        }
        let (mut w, mut h) = (0u32, 0u32);
        let get_size: unsafe extern "system" fn(Obj, *mut u32, *mut u32) -> Hr = vt(frame.0, 3);
        if get_size(frame.0, &mut w, &mut h) < 0 || w == 0 || h == 0 {
            return None;
        }
        if max.0 == 0 || max.1 == 0 {
            return Some(((w, h), (0, 0), Vec::new()));
        }
        let (tw, th) = (max.0.min(w).clamp(1, 8192), max.1.min(h).clamp(1, 8192));
        let mut conv = Com(null_mut());
        let make_conv: unsafe extern "system" fn(Obj, *mut Obj) -> Hr = vt(factory, 10);
        if make_conv(factory, &mut conv.0) < 0 {
            return None;
        }
        let init: unsafe extern "system" fn(Obj, Obj, *const Guid, i32, Obj, f64, i32) -> Hr = vt(conv.0, 8);
        if init(conv.0, frame.0, &PBGRA, 0, null_mut(), 0.0, 0) < 0 {
            return None;
        }
        let mut scaler = Com(null_mut());
        let mut from = conv.0;
        if (tw, th) != (w, h) {
            let make: unsafe extern "system" fn(Obj, *mut Obj) -> Hr = vt(factory, 11);
            if make(factory, &mut scaler.0) < 0 {
                return None;
            }
            let init: unsafe extern "system" fn(Obj, Obj, u32, u32, i32) -> Hr = vt(scaler.0, 8);
            if init(scaler.0, conv.0, tw, th, 3) < 0 {
                return None;
            }
            from = scaler.0;
        }
        let mut px = vec![0u8; (tw * th * 4) as usize];
        let copy: unsafe extern "system" fn(Obj, *const c_void, u32, u32, *mut u8) -> Hr = vt(from, 7);
        if copy(from, null(), tw * 4, px.len() as u32, px.as_mut_ptr()) < 0 {
            return None;
        }
        Some(((w, h), (tw, th), px))
    }
}

fn answer(owner: HWND, me: HWND, req: &[u8]) {
    if req.len() < 16 {
        return;
    }
    let num = |k: usize| u32::from_le_bytes([req[k * 4], req[k * 4 + 1], req[k * 4 + 2], req[k * 4 + 3]]);
    let (id, max, inline) = (num(0), (num(1), num(2)), num(3) != 0);
    let got = unsafe { decode((*SERVE).factory.0, max, inline, &req[16..]) };
    let ((nw, nh), (w, h), px) = got.unwrap_or(((0, 0), (0, 0), Vec::new()));
    let mut out: Vec<u8> = Vec::with_capacity(20 + px.len());
    for v in [id, nw, nh, w, h] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&px);
    let cds = COPYDATASTRUCT { dwData: IMG_DONE, cbData: out.len() as u32, lpData: out.as_ptr() as *mut c_void };
    let mut res = 0usize;
    unsafe { SendMessageTimeoutW(owner, WM_COPYDATA, me as usize, &cds as *const _ as isize, SMTO_ABORTIFHUNG, 5000, &mut res) };
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_COPYDATA if !SERVE.is_null() && wp as HWND == (*SERVE).owner => {
                let cds = &*(lp as *const COPYDATASTRUCT);
                if cds.dwData == IMG_REQ && !cds.lpData.is_null() {
                    (*SERVE).queue.push(core::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize).to_vec());
                    PostMessageW(h, WM_APP, 0, 0);
                }
                1
            }
            WM_APP if wp == IMG_BYE => {
                PostQuitMessage(0);
                0
            }
            WM_APP if !SERVE.is_null() => {
                let sv = &mut *SERVE;
                if !sv.queue.is_empty() {
                    let req = sv.queue.remove(0);
                    sv.last = GetTickCount64();
                    answer(sv.owner, h, &req);
                }
                0
            }
            // the owner is gone, or nothing was asked for two minutes
            WM_TIMER => {
                if SERVE.is_null() || IsWindow((*SERVE).owner) == 0 || GetTickCount64() - (*SERVE).last > 120_000 {
                    PostQuitMessage(0);
                }
                0
            }
            _ => DefWindowProcW(h, m, wp, lp),
        }
    }
}

fn factory() -> Option<Com> {
    unsafe {
        let co_init: unsafe extern "system" fn(*const c_void, u32) -> Hr = transmute(sys_proc("ole32.dll", b"CoInitializeEx\0")?);
        let create: unsafe extern "system" fn(*const Guid, Obj, u32, *const Guid, *mut Obj) -> Hr =
            transmute(sys_proc("ole32.dll", b"CoCreateInstance\0")?);
        co_init(null(), 2);
        let mut f = Com(null_mut());
        (create(&CLSID_FACTORY, null_mut(), 1, &IID_FACTORY, &mut f.0) >= 0 && !f.0.is_null()).then_some(f)
    }
}

/// `--helper img <owner hwnd>`: answer the owner's requests until it says bye or goes away.
pub fn serve(owner: HWND) {
    unsafe {
        if IsWindow(owner) == 0 {
            return;
        }
        let Some(factory) = factory() else { return };
        SERVE = Box::into_raw(Box::new(Serve { factory, owner, last: GetTickCount64(), queue: Vec::new() }));
        let inst = GetModuleHandleW(null());
        let cls = w("NotepadRsImg");
        let mut wc: WNDCLASSEXW = zeroed();
        wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(proc);
        wc.hInstance = inst;
        wc.lpszClassName = cls.as_ptr();
        RegisterClassExW(&wc);
        let hw = CreateWindowExW(0, cls.as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), inst, null());
        if hw.is_null() {
            return;
        }
        let cds = COPYDATASTRUCT { dwData: IMG_HELLO, cbData: 0, lpData: null_mut() };
        let mut res = 0usize;
        SendMessageTimeoutW(owner, WM_COPYDATA, hw as usize, &cds as *const _ as isize, SMTO_ABORTIFHUNG, 5000, &mut res);
        SetTimer(hw, 1, 5000, None);
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// `--helper img-dump <file>`: decode a picture and print what came of it (a diagnostic).
pub fn dump(path: &str) {
    let Some(f) = factory() else {
        println!("no codecs");
        return;
    };
    let data: Vec<u8> = path.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    match unsafe { decode(f.0, (64, 64), false, &data) } {
        Some((nat, size, px)) => {
            let opaque = px.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).count();
            println!("natural {}x{}, scaled {}x{}, {} bytes, {} opaque pixels", nat.0, nat.1, size.0, size.1, px.len(), opaque);
        }
        None => println!("can't decode"),
    }
}
