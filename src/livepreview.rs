//! Live preview for HTML (with its CSS, JS and images): the in-app pane (webpane.rs) and the user's
//! own browser both load the page from this local server.
//!
//! Memory rule: rendering stays in the browser. Notepad runs a tiny local web server only while a
//! preview is on: one listener thread plus a short-lived thread per request, and one copy of the
//! previewed page's text. Winsock is delay-loaded, so none of this exists until the feature is used.
//!
//! Security: listens on 127.0.0.1 only, on a random port, under a random path token, and refuses
//! requests whose Host header isn't that address (no DNS rebinding). Files are served only from the
//! page's own folder and below.

use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

struct Shared {
    page: Mutex<Vec<u8>>,
    version: Mutex<u64>,
    changed: Condvar,
    stop: AtomicBool,
}

pub struct Live {
    shared: Option<Arc<Shared>>,
    pub sid: u64,
    port: u16,
    token: String,
    name: String,
    root: Option<PathBuf>,
}

impl Live {
    pub fn new() -> Live {
        Live { shared: None, sid: 0, port: 0, token: String::new(), name: String::new(), root: None }
    }
}

fn live() -> &'static mut Live {
    &mut app().live
}

pub fn running() -> bool {
    live().shared.is_some()
}

static SEQ: AtomicU64 = AtomicU64::new(0);

fn random_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    h.write_u64(SEQ.fetch_add(1, Ordering::Relaxed));
    let a = h.finish();
    let mut h = RandomState::new().build_hasher();
    h.write_u64(a);
    format!("{:016x}{:016x}", a, h.finish())
}

/// View > Open in browser: show the current tab in the default browser (starting the server if
/// needed), or stop the server if this tab's preview is only in the browser.
pub fn toggle() {
    let a = app();
    if a.cur >= a.docs.len() || syntax::lang_of(a.cur) != syntax::Lang::Html {
        return;
    }
    if running() && live().sid == cur_doc().sid {
        stop();
        return;
    }
    let Some(url) = start() else { return };
    // Tests: write the address to a file instead of opening a browser.
    match std::env::var_os("NOTEPAD_RS_PREVIEW_URL_FILE") {
        Some(f) => {
            let _ = std::fs::write(f, &url);
        }
        None => open_url(a.hwnd, &url),
    }
}

/// The address of the running preview of tab `sid`, if there is one.
pub fn url_for(sid: u64) -> Option<String> {
    let l = live();
    (running() && l.sid == sid).then(|| format!("http://127.0.0.1:{}/{}/{}", l.port, l.token, encode(&l.name)))
}

/// Serve the current tab (stopping any other preview) and return its address.
pub fn start() -> Option<String> {
    let a = app();
    if let Some(u) = url_for(cur_doc().sid) {
        return Some(u);
    }
    stop();
    let d = cur_doc();
    let path = String::from_utf16_lossy(&d.path);
    let (root, name) = if path.is_empty() {
        (None, "index.html".to_string())
    } else {
        let p = Path::new(&path);
        (p.parent().map(Path::to_path_buf), p.file_name().map_or("index.html".into(), |n| n.to_string_lossy().into_owned()))
    };
    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(l) => l,
        Err(e) => {
            msgbox(a.hwnd, &format!("Couldn't start the live preview.\n\n{e}"), MB_OK | MB_ICONWARNING);
            return None;
        }
    };
    let port = listener.local_addr().map(|x| x.port()).unwrap_or(0);
    let shared =
        Arc::new(Shared { page: Mutex::new(Vec::new()), version: Mutex::new(1), changed: Condvar::new(), stop: AtomicBool::new(false) });
    let l = live();
    *l = Live { shared: Some(shared.clone()), sid: d.sid, port, token: random_token(), name, root };
    snapshot();
    let ctx = Arc::new((shared, l.token.clone(), l.name.clone(), l.root.clone(), port));
    let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || {
        for conn in listener.incoming() {
            if ctx.0.stop.load(Ordering::Relaxed) {
                break;
            }
            if let Ok(s) = conn {
                let ctx = ctx.clone();
                let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || {
                    let _ = serve(s, &ctx.0, &ctx.1, &ctx.2, ctx.3.as_deref(), ctx.4);
                });
            }
        }
    });
    url_for(d.sid)
}

pub fn stop() {
    let l = live();
    if let Some(sh) = l.shared.take() {
        sh.stop.store(true, Ordering::Relaxed);
        sh.changed.notify_all();
        let _ = TcpStream::connect_timeout(&(std::net::Ipv4Addr::LOCALHOST, l.port).into(), Duration::from_millis(200));
        *l = Live::new();
        trim_ws();
    }
}

/// Copy the previewed tab's text for the server and tell open pages to reload.
pub fn snapshot() {
    let l = live();
    let Some(sh) = &l.shared else { return };
    let a = app();
    let Some(i) = a.docs.iter().position(|d| d.sid == l.sid) else {
        stop();
        return;
    };
    let Some(t) = doc_text(i) else { return };
    let text = String::from_utf16_lossy(t.s()).into_bytes();
    drop(t);
    *sh.page.lock().unwrap() = text;
    bump(sh);
}

fn bump(sh: &Shared) {
    *sh.version.lock().unwrap() += 1;
    sh.changed.notify_all();
}

/// A file was saved: pages may use it (CSS, JS), so reload them.
fn encode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

fn decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

const RELOAD: &str = "<script>/* notepad-rs live preview */(function(){var v=%V%;function p(){fetch('%BASE%__version?v='+v,{cache:'no-store'}).then(function(r){return r.text()}).then(function(t){if(+t!==v){location.reload()}else{p()}}).catch(function(){setTimeout(p,1500)})}p()})()</script>";

fn mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" | "xhtml" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "txt" | "md" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

fn respond(s: &mut TcpStream, code: &str, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {code}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body)
}

fn serve(mut s: TcpStream, sh: &Shared, token: &str, name: &str, root: Option<&Path>, port: u16) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buf = [0u8; 8192];
    let mut n = 0;
    loop {
        let k = s.read(&mut buf[n..])?;
        if k == 0 {
            break;
        }
        n += k;
        if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") || n == buf.len() {
            break;
        }
    }
    if sh.stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut lines = req.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split(' ');
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let host_ok = lines.any(|l| {
        let (k, v) = l.split_once(':').unwrap_or(("", ""));
        k.eq_ignore_ascii_case("host") && (v.trim() == format!("127.0.0.1:{port}") || v.trim() == format!("localhost:{port}"))
    });
    if method != "GET" && method != "HEAD" {
        return respond(&mut s, "405 Method Not Allowed", "text/plain", b"");
    }
    let prefix = format!("/{token}/");
    if !host_ok || !target.starts_with(&prefix) {
        return respond(&mut s, "404 Not Found", "text/plain", b"Not found");
    }
    let rel = &target[prefix.len()..];
    let (path, query) = rel.split_once('?').unwrap_or((rel, ""));
    let base = format!("/{token}/");

    if path == "__version" {
        let seen: u64 = query.strip_prefix("v=").and_then(|v| v.parse().ok()).unwrap_or(0);
        let g = sh.version.lock().unwrap();
        let (g, _) = sh.changed.wait_timeout_while(g, Duration::from_secs(25), |v| *v == seen && !sh.stop.load(Ordering::Relaxed)).unwrap();
        let v = *g;
        drop(g);
        return respond(&mut s, "200 OK", "text/plain", v.to_string().as_bytes());
    }

    let Some(path) = decode(path) else { return respond(&mut s, "400 Bad Request", "text/plain", b"") };
    if path.is_empty() || path == name {
        let page = sh.page.lock().unwrap().clone();
        let v = *sh.version.lock().unwrap();
        let script = RELOAD.replace("%V%", &v.to_string()).replace("%BASE%", &base);
        let mut html = page;
        let lower = String::from_utf8_lossy(&html).to_ascii_lowercase();
        match lower.rfind("</body>") {
            Some(at) => {
                html.splice(at..at, script.bytes());
            }
            None => html.extend_from_slice(script.as_bytes()),
        }
        return respond(&mut s, "200 OK", mime(name).replace("application/xml", "text/html; charset=utf-8").as_str(), &html);
    }
    // sibling files, from disk, never outside the page's folder
    let Some(root) = root else { return respond(&mut s, "404 Not Found", "text/plain", b"Save the page to load files next to it.") };
    if path.split(['/', '\\']).any(|p| p == ".." || p.contains(':')) {
        return respond(&mut s, "403 Forbidden", "text/plain", b"");
    }
    let full = root.join(path.replace('/', "\\"));
    let ok = full.canonicalize().ok().zip(root.canonicalize().ok()).is_some_and(|(f, r)| f.starts_with(r));
    match (ok, std::fs::metadata(&full)) {
        (true, Ok(m)) if m.is_file() && m.len() <= 256 * 1024 * 1024 => {
            let body = std::fs::read(&full)?;
            respond(&mut s, "200 OK", mime(&path), &body)
        }
        _ => respond(&mut s, "404 Not Found", "text/plain", b"Not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_coding() {
        assert_eq!(encode("my page.html"), "my%20page.html");
        assert_eq!(decode("my%20page.html").unwrap(), "my page.html");
        assert_eq!(decode("css/site.css").unwrap(), "css/site.css");
        assert!(decode("%zz").is_none());
        assert_ne!(random_token(), random_token());
    }
}
