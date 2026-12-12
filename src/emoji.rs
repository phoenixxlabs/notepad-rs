//! Colour emoji. GDI (and therefore the EDIT control) can only draw emoji as
//! monochrome outlines, so after the control paints we redraw each visible
//! emoji cluster in colour with Direct2D/DirectWrite on top of it.
//! d2d1.dll and dwrite.dll are only loaded once an emoji actually appears.

use core::ffi::c_void;
use core::ptr::null_mut;
use windows::Win32::Foundation::RECT as WRECT;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::HDC as WHDC;
use windows::core::{GUID, HRESULT, Interface, w};

pub struct Item {
    pub rect: [i32; 4],
    pub text: Vec<u16>,
    pub bg: u32,
    pub fg: u32,
}

struct D2 {
    _factory: ID2D1Factory,
    dw: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
    fmt: Option<(f32, IDWriteTextFormat)>,
}

static mut D2S: Option<D2> = None;
static mut FAILED: bool = false;

fn color(c: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: (c & 0xFF) as f32 / 255.0, g: ((c >> 8) & 0xFF) as f32 / 255.0, b: ((c >> 16) & 0xFF) as f32 / 255.0, a: 1.0 }
}

#[allow(static_mut_refs)]
unsafe fn init() -> Option<&'static mut D2> {
    unsafe {
        if FAILED {
            return None;
        }
        if D2S.is_none() {
            let r = (|| -> Option<D2> {
                type D2Create =
                    unsafe extern "system" fn(D2D1_FACTORY_TYPE, *const GUID, *const D2D1_FACTORY_OPTIONS, *mut *mut c_void) -> HRESULT;
                type DwCreate = unsafe extern "system" fn(DWRITE_FACTORY_TYPE, *const GUID, *mut *mut c_void) -> HRESULT;
                let c2: D2Create = core::mem::transmute(super::sys_proc("d2d1.dll", b"D2D1CreateFactory\0")?);
                let cw: DwCreate = core::mem::transmute(super::sys_proc("dwrite.dll", b"DWriteCreateFactory\0")?);
                let mut p = null_mut();
                let opts = D2D1_FACTORY_OPTIONS::default();
                c2(D2D1_FACTORY_TYPE_SINGLE_THREADED, &ID2D1Factory::IID, &opts, &mut p).ok().ok()?;
                let factory = ID2D1Factory::from_raw(p);
                let mut q = null_mut();
                cw(DWRITE_FACTORY_TYPE_SHARED, &IDWriteFactory::IID, &mut q).ok().ok()?;
                let dw = IDWriteFactory::from_raw(q);
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE, // no D3D device: the GPU driver costs ~60 MB private
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    usage: D2D1_RENDER_TARGET_USAGE_NONE,
                    minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
                };
                let rt = factory.CreateDCRenderTarget(&props).ok()?;
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                Some(D2 { _factory: factory, dw, rt, fmt: None })
            })();
            match r {
                Some(d) => D2S = Some(d),
                None => {
                    FAILED = true;
                    return None;
                }
            }
        }
        D2S.as_mut()
    }
}

/// Paint `items` onto `hdc` (client rect `client`, clipped to `clip`).
#[allow(static_mut_refs)]
pub fn draw(hdc: *mut c_void, client: [i32; 4], clip: [i32; 4], items: &[Item], em_px: f32) {
    unsafe {
        // Leave the native text intact on systems without colour fonts.
        if crate::compat::build() < crate::compat::WIN81 {
            return;
        }
        let Some(d) = init() else { return };
        if d.fmt.as_ref().map(|f| f.0) != Some(em_px) {
            let Ok(f) = d.dw.CreateTextFormat(
                w!("Segoe UI Emoji"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                em_px,
                w!(""),
            ) else {
                return;
            };
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            d.fmt = Some((em_px, f));
        }
        let fmt = &d.fmt.as_ref().unwrap().1;
        let rc = WRECT { left: client[0], top: client[1], right: client[2], bottom: client[3] };
        if d.rt.BindDC(WHDC(hdc), &rc).is_err() {
            return;
        }
        let Ok(brush) = d.rt.CreateSolidColorBrush(&color(0), None) else { return };
        d.rt.BeginDraw();
        let cl = D2D_RECT_F { left: clip[0] as f32, top: clip[1] as f32, right: clip[2] as f32, bottom: clip[3] as f32 };
        d.rt.PushAxisAlignedClip(&cl, D2D1_ANTIALIAS_MODE_ALIASED);
        for it in items {
            let r = D2D_RECT_F { left: it.rect[0] as f32, top: it.rect[1] as f32, right: it.rect[2] as f32, bottom: it.rect[3] as f32 };
            brush.SetColor(&color(it.bg));
            d.rt.FillRectangle(&r, &brush);
            brush.SetColor(&color(it.fg));
            // let the glyph overhang the GDI cell a little on the right
            let tr = D2D_RECT_F { right: r.right + em_px, ..r };
            d.rt.DrawText(&it.text, fmt, &tr, &brush, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, DWRITE_MEASURING_MODE_NATURAL);
        }
        d.rt.PopAxisAlignedClip();
        if d.rt.EndDraw(None, None).is_err() {
            D2S = None; // device lost: rebuild next time
        }
    }
}

// ---------------------------------------------------------------- segmentation

fn bmp_default_emoji(c: u32) -> bool {
    matches!(c,
        0x231A..=0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3 | 0x25FD..=0x25FE | 0x2614..=0x2615
        | 0x2648..=0x2653 | 0x267F | 0x2693 | 0x26A1 | 0x26AA..=0x26AB | 0x26BD..=0x26BE
        | 0x26C4..=0x26C5 | 0x26CE | 0x26D4 | 0x26EA | 0x26F2..=0x26F3 | 0x26F5 | 0x26FA | 0x26FD
        | 0x2705 | 0x270A..=0x270B | 0x2728 | 0x274C | 0x274E | 0x2753..=0x2755 | 0x2757
        | 0x2795..=0x2797 | 0x27B0 | 0x27BF | 0x2B1B..=0x2B1C | 0x2B50 | 0x2B55)
}

fn text_default_emoji(c: u32) -> bool {
    matches!(c, 0xA9 | 0xAE | 0x203C | 0x2049 | 0x2122 | 0x2139 | 0x2194..=0x21AA | 0x2300..=0x23FF
        | 0x24C2 | 0x25AA..=0x25FE | 0x2600..=0x27BF | 0x2934..=0x2935 | 0x2B05..=0x2B55 | 0x3030 | 0x303D | 0x3297 | 0x3299)
}

fn wide_emoji(c: u32) -> bool {
    (0x1F000..=0x1FAFF).contains(&c)
}

fn cp_at(t: &[u16], i: usize) -> (u32, usize) {
    if i >= t.len() {
        return (0, 0);
    }
    let a = t[i] as u32;
    if (0xD800..0xDC00).contains(&a) && i + 1 < t.len() {
        let b = t[i + 1] as u32;
        if (0xDC00..0xE000).contains(&b) {
            return (0x10000 + ((a - 0xD800) << 10) + (b - 0xDC00), 2);
        }
    }
    (a, 1)
}

/// Cheap test: could this text contain an emoji at all?
pub fn may_have(t: &[u16]) -> bool {
    t.iter().any(|&c| (0xD83C..=0xD83E).contains(&c) || c == 0xFE0F || bmp_default_emoji(c as u32))
}

/// Emoji clusters in `t` as (start, end) offsets.
pub fn clusters(t: &[u16], out: &mut Vec<(usize, usize)>) {
    let mut i = 0;
    while i < t.len() {
        let (cp, l) = cp_at(t, i);
        let start = i;
        let (nx, nl) = cp_at(t, i + l);
        let keycap = (cp == '#' as u32 || cp == '*' as u32 || (0x30..=0x39).contains(&cp))
            && (nx == 0x20E3 || (nx == 0xFE0F && cp_at(t, i + l + nl).0 == 0x20E3));
        let emoji = wide_emoji(cp) || bmp_default_emoji(cp) || keycap || (text_default_emoji(cp) && nx == 0xFE0F);
        i += l;
        if !emoji {
            continue;
        }
        let regional = (0x1F1E6..=0x1F1FF).contains(&cp);
        let mut first = true;
        loop {
            let (c2, l2) = cp_at(t, i);
            if l2 == 0 {
                break;
            }
            if c2 == 0xFE0F || c2 == 0x20E3 || (0x1F3FB..=0x1F3FF).contains(&c2) || (0xE0020..=0xE007F).contains(&c2) {
                i += l2;
            } else if c2 == 0x200D {
                let (c3, l3) = cp_at(t, i + l2);
                if wide_emoji(c3) || bmp_default_emoji(c3) || text_default_emoji(c3) {
                    i += l2 + l3;
                } else {
                    break;
                }
            } else if regional && first && (0x1F1E6..=0x1F1FF).contains(&c2) {
                i += l2;
            } else {
                break;
            }
            first = false;
        }
        out.push((start, i));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn segs(s: &str) -> Vec<String> {
        let t: Vec<u16> = s.encode_utf16().collect();
        let mut v = Vec::new();
        clusters(&t, &mut v);
        v.into_iter().map(|(a, b)| String::from_utf16_lossy(&t[a..b])).collect()
    }
    #[test]
    fn segments() {
        assert_eq!(segs("hi 🎄 there"), vec!["🎄"]);
        assert_eq!(segs("👍🏽👨‍👩‍👧"), vec!["👍🏽", "👨‍👩‍👧"]);
        assert_eq!(segs("🇬🇧🇯🇵"), vec!["🇬🇧", "🇯🇵"]);
        assert_eq!(segs("❤️ ❤ ⭐ 1️⃣ 12"), vec!["❤️", "⭐", "1️⃣"]);
        assert!(segs("plain © text").is_empty());
    }
}
