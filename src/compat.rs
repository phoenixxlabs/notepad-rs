//! Windows 7 SP1 and later. Resolve newer APIs only when present. The
//! embedded manifest opts in to the best scaling mode the OS understands.
use super::*;
use std::sync::OnceLock;
use windows_sys::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOW};

pub const WIN8: u32 = 9200;
pub const WIN81: u32 = 9600;
pub const WIN10: u32 = 10240;
pub const DARK_MODE: u32 = 18362;

// The manifest declares every supported Windows generation. Use the build
// number for OS behaviours without a named export (e.g. theme ordinals).
pub fn build() -> u32 {
    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(|| unsafe {
        let mut info: OSVERSIONINFOW = zeroed();
        info.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
        if GetVersionExW(&mut info) != 0 { info.dwBuildNumber } else { 0 }
    })
}

type WindowDpi = unsafe extern "system" fn(HWND) -> u32;
type MonitorDpi = unsafe extern "system" fn(HMONITOR, i32, *mut u32, *mut u32) -> i32;
type Metric = unsafe extern "system" fn(i32, u32) -> i32;
type Parameters = unsafe extern "system" fn(u32, u32, *mut c_void, u32, u32) -> BOOL;

#[derive(Default)]
struct Display {
    window: Option<WindowDpi>,
    monitor: Option<MonitorDpi>,
    metric: Option<Metric>,
    parameters: Option<Parameters>,
}

fn display() -> &'static Display {
    static API: OnceLock<Display> = OnceLock::new();
    API.get_or_init(|| for_build(build()))
}

fn for_build(build: u32) -> Display {
    if build < WIN81 {
        return Display::default();
    }
    unsafe {
        let mut api = Display::default();
        // Per-window APIs arrived with Windows 10 version 1607. Still
        // check each export independently on reduced Windows editions.
        if build >= 14393 {
            api.window = std::mem::transmute::<FARPROC, Option<WindowDpi>>(sys_proc("user32.dll", b"GetDpiForWindow\0"));
            api.metric = std::mem::transmute::<FARPROC, Option<Metric>>(sys_proc("user32.dll", b"GetSystemMetricsForDpi\0"));
            api.parameters = std::mem::transmute::<FARPROC, Option<Parameters>>(sys_proc("user32.dll", b"SystemParametersInfoForDpi\0"));
        }
        if api.window.is_none() {
            api.monitor = std::mem::transmute::<FARPROC, Option<MonitorDpi>>(sys_proc("shcore.dll", b"GetDpiForMonitor\0"));
        }
        api
    }
}

fn system_dpi() -> u32 {
    unsafe {
        let dc = GetDC(null_mut());
        if dc.is_null() {
            return 96;
        }
        let dpi = GetDeviceCaps(dc, LOGPIXELSY as i32);
        ReleaseDC(null_mut(), dc);
        if dpi > 0 { dpi as u32 } else { 96 }
    }
}

fn rescale(v: i32, from: u32, to: u32) -> i32 {
    let from = i64::from(from.max(1));
    let n = i64::from(v) * i64::from(to);
    ((n + n.signum() * (from / 2)) / from) as i32
}

impl Display {
    fn dpi(&self, h: HWND) -> u32 {
        unsafe {
            if let Some(get) = self.window {
                let dpi = get(h);
                if dpi != 0 {
                    return dpi;
                }
            }
            if let Some(get) = self.monitor {
                let m = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
                let (mut x, mut y) = (0, 0);
                if !m.is_null() && get(m, 0, &mut x, &mut y) == 0 && y != 0 {
                    return y;
                }
            }
        }
        system_dpi()
    }

    fn metric(&self, index: i32, dpi: u32) -> i32 {
        unsafe {
            if let Some(get) = self.metric {
                return get(index, dpi);
            }
            rescale(GetSystemMetrics(index), system_dpi(), dpi)
        }
    }

    fn font(&self, dpi: u32) -> LOGFONTW {
        unsafe {
            let mut n: NONCLIENTMETRICSW = zeroed();
            n.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
            let ptr = (&mut n as *mut NONCLIENTMETRICSW).cast();
            if let Some(get) = self.parameters
                && get(SPI_GETNONCLIENTMETRICS, n.cbSize, ptr, 0, dpi) != 0
            {
                return n.lfMessageFont;
            }
            if SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, n.cbSize, ptr, 0) != 0 {
                let mut f = n.lfMessageFont;
                let base = system_dpi();
                f.lfHeight = rescale(f.lfHeight, base, dpi);
                f.lfWidth = rescale(f.lfWidth, base, dpi);
                return f;
            }
            let mut fallback: LOGFONTW = zeroed();
            fallback.lfHeight = -rescale(12, 96, dpi);
            fallback.lfWeight = 400;
            for (unit, c) in fallback.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
                *unit = c;
            }
            fallback
        }
    }
}

pub fn window_dpi(h: HWND) -> u32 {
    display().dpi(h)
}
pub fn metric(index: i32, dpi: u32) -> i32 {
    display().metric(index, dpi)
}
pub fn message_font(dpi: u32) -> LOGFONTW {
    display().font(dpi)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classic_display_without_modern_exports() {
        let api = for_build(7601);
        assert!(api.window.is_none() && api.monitor.is_none() && api.metric.is_none() && api.parameters.is_none());
        let dpi = api.dpi(null_mut());
        assert!(dpi > 0);
        assert_eq!(api.metric(SM_CYFRAME, dpi), unsafe { GetSystemMetrics(SM_CYFRAME) });
        let f = api.font(dpi);
        assert_ne!(f.lfHeight, 0);
        assert_eq!(api.font(2 * dpi).lfHeight, 2 * f.lfHeight);
        assert_eq!(rescale(-13, 96, 144), -20);
        assert_eq!(rescale(4, 96, 120), 5);
    }
    #[test]
    fn windows_display_generations() {
        for ver in [7601, WIN8, WIN81, WIN10, 14393, 19045, 22631] {
            let api = for_build(ver);
            if ver < 14393 {
                assert!(api.window.is_none() && api.metric.is_none() && api.parameters.is_none());
            }
            if ver < WIN81 {
                assert!(api.monitor.is_none());
            }
            let dpi = api.dpi(unsafe { GetDesktopWindow() });
            assert!(dpi > 0);
            assert_ne!(api.font(dpi).lfHeight, 0);
            assert!(api.metric(SM_CYFRAME, dpi) > 0);
        }
    }

    #[test]
    fn monitor_without_window_dpi() {
        unsafe extern "system" fn monitor(_: HMONITOR, _: i32, _: *mut u32, y: *mut u32) -> i32 {
            unsafe {
                *y = 144;
            }
            0
        }
        let api = Display { monitor: Some(monitor), ..Default::default() };
        assert_eq!(api.dpi(unsafe { GetDesktopWindow() }), 144);
    }
}
