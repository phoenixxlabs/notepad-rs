//! Manual updater. Networking only lives in the short-lived child started
//! by File > Check for Updates. No timer, polling, cached response or installer.
use crate::{msgbox, sys_proc, w};
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, Ordering};
use std::io::{Read, Write};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{BOOL, PCWSTR};

pub const WM_UPDATE: u32 = WM_APP + 0x51;
const HOST: &str = "cdn.phoenixxlabs.com";
const PATH: &str = "/notepad-rs/latest.json";
const RELEASES: &str = "https://github.com/phoenixxlabs/rust-notepad/releases/latest";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Feed {
    #[default]
    Cdn,
    Official,
}

impl Feed {
    fn endpoint(self) -> (&'static str, &'static str) {
        match self {
            Self::Cdn => (HOST, PATH),
            Self::Official => ("phoenixxlabs.com", "/latest.json"),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Cdn => "PhoenixxLabs CDN",
            Self::Official => "PhoenixxLabs website",
        }
    }
}

const DOWNLOAD: &str = "https://cdn.phoenixxlabs.com/notepad-rs/";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const LIMIT: usize = 64 * 1024;
const CHECK: &[u8] = b"check\n";
static BUSY: AtomicBool = AtomicBool::new(false);
// A window message only signals completion. It never supplies a pointer.
static RESULT: Mutex<Option<Result<Latest, String>>> = Mutex::new(None);

pub fn busy() -> bool {
    BUSY.load(Ordering::Relaxed)
}

#[derive(serde::Deserialize, Debug)]
struct Latest {
    #[serde(skip)]
    source: Feed,
    version: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    notes: String,
}

pub fn check(hwnd: HWND) {
    if crate::place::forbids(crate::place::NO_UPDATES) || BUSY.swap(true, Ordering::Relaxed) {
        return;
    }
    crate::invalidate_tabs();
    let h = hwnd as usize;
    if std::thread::Builder::new()
        .spawn(move || {
            let result = request();
            *RESULT.lock().unwrap() = Some(result);
            if unsafe { PostMessageW(h as HWND, WM_UPDATE, 0, 0) } == 0 {
                RESULT.lock().unwrap().take();
                BUSY.store(false, Ordering::Relaxed);
            }
        })
        .is_err()
    {
        BUSY.store(false, Ordering::Relaxed);
        crate::invalidate_tabs();
        msgbox(hwnd, "Couldn't start the update check.", MB_OK | MB_ICONWARNING);
    }
}

fn request() -> Result<Latest, String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let fail = |_: std::io::Error| "Couldn't run the update helper.".to_string();
    let mut child = Command::new(std::env::current_exe().map_err(fail)?)
        .args(["--helper", "check-update"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(fail)?;
    child.stdin.take().unwrap().write_all(CHECK).map_err(fail)?;
    let output = child.wait_with_output().map_err(fail)?;
    if !output.status.success() {
        return Err("The update helper stopped unexpectedly.".into());
    }
    decode_reply(&output.stdout)
}

fn decode_reply(reply: &[u8]) -> Result<Latest, String> {
    match reply.split_first() {
        Some((1, body)) => parse(body, Feed::Cdn),
        Some((2, body)) => parse(body, Feed::Official),
        Some((0, error)) => Err(String::from_utf8_lossy(error).into_owned()),
        _ => Err("No response from the update helper.".into()),
    }
}

// The helper name alone never triggers a request. The caller also sends
// a fixed command on its private input pipe, never a URL or document.
pub fn helper() {
    if !crate::place::forbids(crate::place::NO_UPDATES) {
        answer(std::io::stdin().lock(), std::io::stdout().lock(), fetch_one);
    }
}

fn answer(mut input: impl Read, mut output: impl Write, mut fetch: impl FnMut(Feed) -> Result<Option<String>, String>) {
    let mut command = [0; CHECK.len()];
    if input.read_exact(&mut command).is_err() || command != CHECK {
        return;
    }
    // Only a missing manifest (HTTP 404) warrants a second GET. A bad
    // response, transport failure or redirect must remain visible.
    let result = match fetch(Feed::Cdn) {
        Ok(Some(body)) => Ok((1, body)),
        Ok(None) => fetch(Feed::Official).and_then(|body| {
            body.map(|s| (2, s)).ok_or_else(|| "The update manifest is missing on both PhoenixxLabs servers (HTTP 404).".to_string())
        }),
        Err(e) => Err(e),
    };
    let (status, body) = match result {
        Ok(reply) => reply,
        Err(e) => (0, e),
    };
    let _ = output.write_all(&[status]).and_then(|_| output.write_all(body.as_bytes()));
}

pub fn done(hwnd: HWND) {
    let Some(result) = RESULT.lock().unwrap().take() else { return };
    BUSY.store(false, Ordering::Relaxed);
    crate::invalidate_tabs();
    match result {
        Err(e) => {
            msgbox(hwnd, &format!("Couldn't check for updates.\n\n{e}"), MB_OK | MB_ICONWARNING);
        }
        Ok(l) if newer(&l.version, VERSION) => {
            let notes = if l.notes.is_empty() { String::new() } else { format!("\n\n{}", l.notes) };
            let message = format!(
                "notepad-rs {} is available. You have {VERSION}.{notes}\n\nOpen this release in your browser?\n{}\n\nYou choose whether to run the installer.",
                l.version, l.url
            );
            if msgbox(hwnd, &message, MB_YESNO | MB_DEFBUTTON2 | MB_ICONINFORMATION) == IDYES {
                crate::open_url(hwnd, &l.url);
            }
        }
        Ok(l) => {
            msgbox(
                hwnd,
                &format!(
                    "No newer version is available.\n\nInstalled version  {VERSION}\nAvailable version  {}\nSource  {}",
                    l.version,
                    l.source.label()
                ),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }
}

fn version(s: &str) -> Option<semver::Version> {
    let s = s.strip_prefix('v').unwrap_or(s);
    if s.len() > 64 {
        return None;
    }
    if s.split_once('.').is_some_and(|(a, b)| [a, b].iter().all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))) {
        return semver::Version::parse(&format!("{s}.0")).ok();
    }
    semver::Version::parse(s).ok()
}

fn newer(a: &str, b: &str) -> bool {
    version(a).zip(version(b)).is_some_and(|(x, y)| x.cmp_precedence(&y).is_gt())
}

fn download_url(s: &str) -> bool {
    s.len() <= 512
        && s.strip_prefix(DOWNLOAD).is_some_and(|path| {
            path.split('/')
                .all(|part| !matches!(part, "" | "." | "..") && part.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.+".contains(&c)))
        })
}

fn parse(bytes: &[u8], source: Feed) -> Result<Latest, String> {
    let invalid = || format!("The {} returned invalid update information.", source.label());
    if bytes.len() > LIMIT {
        return Err(invalid());
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if bytes.trim_ascii_start().first() != Some(&b'{') {
        return Err(invalid());
    }
    let mut info: Latest = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if version(&info.version).is_none() {
        return Err(invalid());
    }
    info.source = source;
    let official_release = source == Feed::Official && info.url == RELEASES;
    if newer(&info.version, VERSION) && !official_release && !download_url(&info.url) {
        return Err("The update has no valid PhoenixxLabs release link.".into());
    }
    info.notes = info
        .notes
        .chars()
        .filter(|c| (*c == '\n' || !c.is_control()) && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(600)
        .collect();
    Ok(info)
}

/// Used locally by scripts/make-setup.ps1. No network involved.
pub fn manifest() {
    let _ = writeln!(std::io::stdout(), r#"{{"version":"{VERSION}","url":"{DOWNLOAD}{VERSION}/notepad-rs-setup.exe","notes":""}}"#);
}

// ---- WinHTTP, resolved on first use ----------------------------------------------------------------

type H = *mut c_void;

fn api<T>(name: &[u8]) -> Result<T, String> {
    match sys_proc("winhttp.dll", name) {
        Some(f) => Ok(unsafe { core::mem::transmute_copy(&f) }),
        None => Err("Windows networking (WinHTTP) isn't available.".into()),
    }
}

// None represents a 404 only. Every other failure is returned unchanged.
fn fetch_one(feed: Feed) -> Result<Option<String>, String> {
    let (host, path) = feed.endpoint();
    type Open = unsafe extern "system" fn(PCWSTR, u32, PCWSTR, PCWSTR, u32) -> H;
    type Timeouts = unsafe extern "system" fn(H, i32, i32, i32, i32) -> BOOL;
    type Connect = unsafe extern "system" fn(H, PCWSTR, u16, u32) -> H;
    type OpenReq = unsafe extern "system" fn(H, PCWSTR, PCWSTR, PCWSTR, PCWSTR, *const PCWSTR, u32) -> H;
    type SetOption = unsafe extern "system" fn(H, u32, *mut c_void, u32) -> BOOL;
    type Send = unsafe extern "system" fn(H, PCWSTR, u32, *const c_void, u32, u32, usize) -> BOOL;
    type Receive = unsafe extern "system" fn(H, *mut c_void) -> BOOL;
    type Query = unsafe extern "system" fn(H, u32, PCWSTR, *mut c_void, *mut u32, *mut u32) -> BOOL;
    type Read = unsafe extern "system" fn(H, *mut c_void, u32, *mut u32) -> BOOL;
    type Close = unsafe extern "system" fn(H) -> BOOL;

    let open: Open = api(b"WinHttpOpen\0")?;
    let timeouts: Timeouts = api(b"WinHttpSetTimeouts\0")?;
    let connect: Connect = api(b"WinHttpConnect\0")?;
    let open_req: OpenReq = api(b"WinHttpOpenRequest\0")?;
    let set_option: SetOption = api(b"WinHttpSetOption\0")?;
    let send: Send = api(b"WinHttpSendRequest\0")?;
    let receive: Receive = api(b"WinHttpReceiveResponse\0")?;
    let query: Query = api(b"WinHttpQueryHeaders\0")?;
    let read: Read = api(b"WinHttpReadData\0")?;
    let close: Close = api(b"WinHttpCloseHandle\0")?;

    const DEFAULT_PROXY: u32 = 0;
    const DISABLE_FEATURE: u32 = 63;
    const NO_COOKIES_REDIRECTS_AUTH: u32 = 1 | 2 | 4;
    const SECURE: u32 = 0x0080_0000;
    const QUERY_STATUS_CODE: u32 = 19;
    const QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
    let offline = || "No connection to the update server. Check your internet connection and try again.".to_string();

    unsafe {
        let agent = w(&format!("notepad-rs/{VERSION}"));
        let session = open(agent.as_ptr(), DEFAULT_PROXY, null(), null(), 0);
        if session.is_null() {
            return Err(offline());
        }
        if timeouts(session, 5000, 5000, 5000, 8000) == 0 {
            close(session);
            return Err(offline());
        }
        if crate::compat::build() < crate::compat::WIN10 {
            // Older WinHTTP defaults may omit TLS 1.2.
            const SECURE_PROTOCOLS: u32 = 84;
            let mut tls12 = 0x800u32;
            if set_option(session, SECURE_PROTOCOLS, (&mut tls12 as *mut u32).cast(), 4) == 0 {
                close(session);
                return Err("Windows could not enable TLS 1.2 for the update check.".into());
            }
        }
        let conn = connect(session, w(host).as_ptr(), 443, 0);
        let req =
            if conn.is_null() { null_mut() } else { open_req(conn, w("GET").as_ptr(), w(path).as_ptr(), null(), null(), null(), SECURE) };
        let result = (|| {
            let mut disabled = NO_COOKIES_REDIRECTS_AUTH;
            if req.is_null()
                || set_option(req, DISABLE_FEATURE, (&mut disabled as *mut u32).cast(), 4) == 0
                || send(req, null(), 0, null(), 0, 0, 0) == 0
                || receive(req, null_mut()) == 0
            {
                return Err(offline());
            }
            let mut status = 0u32;
            let mut len = 4u32;
            if query(req, QUERY_STATUS_CODE | QUERY_FLAG_NUMBER, null(), &mut status as *mut u32 as *mut c_void, &mut len, null_mut()) == 0
            {
                return Err("Windows could not read the update server response.".into());
            }
            if status == 404 {
                return Ok(None);
            }
            if status != 200 {
                return Err(format!("The {} returned HTTP {status}.", feed.label()));
            }
            let start = std::time::Instant::now();
            let mut body = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let mut got = 0u32;
                if read(req, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut got) == 0 {
                    return Err(offline());
                }
                if got == 0 {
                    break;
                }
                if start.elapsed().as_secs() >= 15 {
                    return Err("The update server took too long to respond.".into());
                }
                if body.len() + got as usize > LIMIT {
                    return Err("The update information was unexpectedly large.".into());
                }
                body.extend_from_slice(&buf[..got as usize]);
            }
            String::from_utf8(body).map(Some).map_err(|_| "The update information was not valid text.".to_string())
        })();
        for h in [req, conn, session] {
            if !h.is_null() {
                close(h);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(bytes: &[u8]) -> Result<Latest, String> {
        super::parse(bytes, Feed::Cdn)
    }

    #[test]
    fn fallback_only_for_404() {
        let mut calls = Vec::new();
        let mut out = Vec::new();
        let legacy = format!(r#"{{"version":"99.0.0","url":"{RELEASES}","notes":""}}"#);
        answer(CHECK, &mut out, |feed| {
            calls.push(feed.endpoint());
            Ok((feed == Feed::Official).then(|| legacy.clone()))
        });
        assert_eq!(calls, [(HOST, PATH), ("phoenixxlabs.com", "/latest.json")]);
        let info = decode_reply(&out).unwrap();
        assert_eq!(info.source, Feed::Official);
        assert_eq!(info.url, RELEASES);
        assert!(parse(legacy.as_bytes()).is_err());
        assert!(super::parse(legacy.replace(RELEASES, &format!("{RELEASES}/other")).as_bytes(), Feed::Official).is_err());
        for response in
            [Err("HTTP 500".into()), Err("timeout".into()), Ok(Some("bad json".into())), Ok(Some(r#"{"version":"0.3.0"}"#.into()))]
        {
            out.clear();
            let mut count = 0;
            answer(CHECK, &mut out, |feed| {
                count += 1;
                assert_eq!(feed, Feed::Cdn);
                response.clone()
            });
            assert_eq!(count, 1);
        }
        out.clear();
        answer(CHECK, &mut out, |_| Ok(None));
        assert!(decode_reply(&out).unwrap_err().contains("404"));
    }
    #[test]
    fn only_explicit_checks_fetch() {
        let mut out = Vec::new();
        for input in [b"".as_slice(), b"other!", b"check"] {
            answer(input, &mut out, |_| panic!("unrequested fetch"));
            assert!(out.is_empty());
        }
        answer(CHECK, &mut out, |_| Ok(Some(format!(r#"{{"version":"{VERSION}"}}"#))));
        assert_eq!(decode_reply(&out).unwrap().version, VERSION);
        out.clear();
        answer(CHECK, &mut out, |_| Err("offline".into()));
        assert_eq!(decode_reply(&out).unwrap_err(), "offline");
    }

    #[test]
    fn versions() {
        assert!(newer("0.4.0", "0.3.0"));
        assert!(newer("1.0", "0.9.9"));
        assert!(newer("v0.3.10", "0.3.9"));
        assert!(newer("1.0.0", "1.0.0-rc.1"));
        assert!(!newer("0.3.0-beta", "0.3.0"));
        assert!(!newer("0.3.0+foo", "0.3.0+bar"));
        assert!(!newer("0.2.9", "0.3.0"));
        assert!(!newer(VERSION, VERSION));
        assert!(version(VERSION).is_some());
    }
    #[test]
    fn manifest_contract() {
        assert_eq!(format!("https://{HOST}{PATH}"), format!("{DOWNLOAD}latest.json"));
        let got=parse(br#"{"notes":"A \"fix\"\nand \u00e9","url":"https://cdn.phoenixxlabs.com/notepad-rs/99.0.0/notepad-rs-setup.exe","version":"99.0.0"}"#).unwrap();
        assert_eq!(got.notes, "A \"fix\"\nand \u{e9}");
        assert!(newer(&got.version, VERSION));
        assert!(parse(format!(r#"{{"version":"{VERSION}"}}"#).as_bytes()).is_ok());
        for invalid in [
            r#"{"version":"v"}"#,
            r#"{"version":"99.0.0"}"#,
            r#"{"version":"1.2.bogus"}"#,
            r#"{"version":"0.0.0","version":"0.1.1"}"#,
            r#"{"version":"0.0.0"} trailing"#,
            r#"{"nested":{"version":"0.0.1"}}"#,
            r#"["0.1.1","a","b"]"#,
            "<html>",
        ] {
            assert!(parse(invalid.as_bytes()).is_err(), "{invalid}");
        }
        assert!(parse(&vec![b' '; LIMIT + 1]).is_err());
    }
    #[test]
    fn restrict_download() {
        for s in [
            "http://cdn.phoenixxlabs.com/notepad-rs/x",
            "https://other.example/a",
            "https://cdn.phoenixxlabs.com.evil.test/notepad-rs/a",
            "https://cdn.phoenixxlabs.com/notepad-rs/../x",
            "https://cdn.phoenixxlabs.com/notepad-rs/a\nb",
            "https://cdn.phoenixxlabs.com/notepad-rs/%2e%2e/x",
        ] {
            assert!(!download_url(s));
        }
    }
}
