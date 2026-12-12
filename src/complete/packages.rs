//! One lookup at the start of an import or on Ctrl+Space. No worker or cache.
use super::*;
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::*;

const LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Js,
    Python,
    Rust,
    Go,
}

impl Kind {
    fn manifest(self) -> &'static str {
        match self {
            Self::Js => "package.json",
            Self::Python => "requirements.txt",
            Self::Rust => "Cargo.toml",
            Self::Go => "go.mod",
        }
    }
}

fn valid(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"_-./@".contains(&c)
}

// Only replace a simple module specifier, including a scope or relative prefix.
fn context(kind: Kind, line: &str) -> Option<&str> {
    let line = line.trim_start();
    let prefix = match kind {
        Kind::Js | Kind::Go => {
            let (head, tail) = line.rsplit_once(['"', '\''])?;
            let head = head.trim_end();
            let call = head.strip_suffix("require(").or_else(|| head.strip_suffix("import("));
            let import = head == "import"
                || (kind == Kind::Js
                    && (call
                        .is_some_and(|s| !s.trim_start().starts_with("//") && !s.ends_with(|c: char| c.is_alphanumeric() || c == '_'))
                        || ((head.starts_with("import ") || head.starts_with("export ")) && head.ends_with(" from"))));
            if !import {
                return None;
            }
            tail
        }
        Kind::Python => line.strip_prefix("from ").or_else(|| line.strip_prefix("import "))?.trim_start(),
        Kind::Rust => line.strip_prefix("use ").or_else(|| line.strip_prefix("pub use "))?.trim_start(),
    };
    (prefix.len() <= 48 && prefix.bytes().all(valid)).then_some(prefix)
}

pub(super) fn ordinary(m: &Metadata) -> bool {
    m.file_attributes()
        & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN)
        == 0
}

pub(super) fn local(path: &str) -> bool {
    let b = path.as_bytes();
    if b.len() < 4
        || !b[0].is_ascii_alphabetic()
        || &b[1..3] != b":\\"
        || path[3..].contains([':', '/', '\0'])
        || path[3..].split('\\').any(|p| p.is_empty() || p.ends_with(['.', ' ']))
    {
        return false;
    }
    let drive = [b[0] as u16, 58, 92, 0];
    const FIXED: u32 = 3;
    if unsafe { GetDriveTypeW(drive.as_ptr()) } != FIXED {
        return false;
    }
    let file = Path::new(path);
    let mut current = std::path::PathBuf::new();
    // Check from the root down so we don't walk through a junction.
    for part in file.components() {
        current.push(part);
        if !current.has_root() {
            continue;
        }
        if !fs::symlink_metadata(&current).is_ok_and(|m| ordinary(&m) && if current == file { m.is_file() } else { m.is_dir() }) {
            return false;
        }
    }
    true
}

fn nearest(dir: &Path, kind: Kind) -> Option<String> {
    for parent in dir.ancestors().take(6) {
        if parent.parent().is_none() || parent.ends_with("node_modules") {
            break;
        }
        let path = parent.join(kind.manifest());
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !matches!(fs::symlink_metadata(parent.join(".git")), Err(e) if e.kind() == io::ErrorKind::NotFound) {
                    break;
                }
                continue;
            }
            Ok(m) if ordinary(&m) && m.is_file() && m.len() <= LIMIT as u64 => {}
            _ => break,
        }
        let file = OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL).open(path).ok()?;
        let m = file.metadata().ok()?;
        if !ordinary(&m) || !m.is_file() || m.len() > LIMIT as u64 {
            break;
        }
        let mut bytes = vec![0; m.len() as usize];
        (&file).read_exact(&mut bytes).ok()?;
        return String::from_utf8(bytes).ok();
    }
    None
}

// Scan quoted keys only at the expected object depth. Skip strings atomically,
// including escaped quotes. Never interpret values as paths or commands.
fn npm(text: &str, mut emit: impl FnMut(&str)) {
    let b = text.as_bytes();
    let (mut depth, mut deps, mut i) = (0usize, false, 0);
    while i < b.len() {
        match b[i] {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                if depth < 2 {
                    deps = false;
                }
            }
            b'"' => {
                i += 1;
                let start = i;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                if i >= b.len() {
                    return;
                }
                let key = &text[start..i];
                if let Some(value) = text[i + 1..].trim_start().strip_prefix(':') {
                    if depth == 1 {
                        deps = matches!(key, "dependencies" | "devDependencies" | "peerDependencies" | "optionalDependencies")
                            && value.trim_start().starts_with('{');
                    } else if depth == 2 && deps {
                        emit(key);
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
}

fn dependencies(kind: Kind, text: &str, mut emit: impl FnMut(&str)) {
    if kind == Kind::Js {
        return npm(text, emit);
    }
    let mut group = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        match kind {
            Kind::Rust => {
                if line.starts_with('[') {
                    group = matches!(line, "[dependencies]" | "[dev-dependencies]" | "[build-dependencies]");
                } else if group && let Some((key, _)) = line.split_once('=') {
                    emit(key.trim().trim_matches('"'));
                }
            }
            Kind::Python => {
                let name = line.split(['<', '>', '=', '!', '~', '[', ';', ' ', '\t', '@']).next().unwrap_or("");
                if !name.starts_with(['-', '.']) && !name.contains('/') {
                    emit(name);
                }
            }
            Kind::Go => {
                let mut words = line.split_whitespace();
                let Some(mut name) = words.next() else { continue };
                if name == ")" {
                    group = false;
                    continue;
                }
                if name == "require" {
                    let Some(module) = words.next() else { continue };
                    if module == "(" {
                        group = true;
                        continue;
                    }
                    name = module;
                } else if !group {
                    continue;
                }
                if words.next().is_some_and(|v| v.starts_with('v')) {
                    emit(name);
                }
            }
            Kind::Js => unreachable!(),
        }
    }
}

fn collect(file: &Path, kind: Kind, list: &mut List) {
    let Some(dir) = file.parent() else { return };
    if let Some(text) = nearest(dir, kind) {
        dependencies(kind, &text, |key| {
            if key.is_empty() || key.len() > 60 || !key.bytes().all(valid) || key.contains("..") {
                return;
            }
            if matches!(kind, Kind::Python | Kind::Rust) {
                if key.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)) {
                    list.add_str(&key.replace('-', "_"), "", kind.manifest(), 0);
                }
            } else {
                list.add_str(key, "", kind.manifest(), 0);
            }
        });
    }
    if kind == Kind::Go {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.take(128).flatten() {
        let path = entry.path();
        if path == file || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        if stem.is_empty()
            || stem.len() > 58
            || !stem.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || (kind == Kind::Js && b".-".contains(&c)))
        {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        match kind {
            Kind::Js if matches!(ext, "js" | "ts" | "tsx" | "jsx" | "mjs" | "cjs" | "mts" | "cts") && !stem.ends_with(".d") => {
                let name = if matches!(ext, "js" | "mjs" | "cjs") { format!("./{stem}.{ext}") } else { format!("./{stem}") };
                list.add_str(&name, "", "nearby", 0);
            }
            Kind::Python if ext == "py" && stem != "__init__" => list.add_str(stem, "", "nearby", 0),
            Kind::Rust if ext == "rs" && !matches!(stem, "mod" | "lib" | "main") => list.add_str(stem, "", "nearby", 0),
            _ => {}
        }
    }
}

// Reject ordinary spaces and quotes before allocating strings or looking up the language.
fn trigger(before: &[u16], c: u16) -> bool {
    if before.last() != Some(&c) {
        return false;
    }
    let mut head = &before[before.len().saturating_sub(512)..before.len() - 1];
    match c {
        0x20 => ["import", "from", "use"].iter().any(|s| head.len() >= s.len() && eq(&head[head.len() - s.len()..], s)),
        0x22 | 0x27 => {
            while head.last().is_some_and(|&v| blank(v)) {
                head = &head[..head.len() - 1];
            }
            matches!(head.last(), Some(0x28 | 0x74 | 0x6d)) // '(', import, from
        }
        _ => false,
    }
}

fn import_prefix(kind: Kind, lang: Lang, line: &[u16], automatic: bool) -> Option<usize> {
    let text = String::from_utf16_lossy(line);
    let prefix = context(kind, &text)?;
    if automatic && !prefix.is_empty() {
        return None;
    }
    if matches!(kind, Kind::Js | Kind::Go) {
        let quote = line.len().checked_sub(prefix.len() + 1)?;
        if (kind == Kind::Go && line[quote] != 0x22) || !autoedit::in_code(&line[..quote], lang) {
            return None;
        }
    }
    Some(prefix.len())
}

pub(super) fn suggest(h: HWND, caret: usize, typed: Option<u16>) -> bool {
    if h != app().edit || cur_doc().path.is_empty() || cur_doc().path.len() > 512 || unsafe { GetFocus() } != h {
        return false;
    }
    if let Some(c) = typed {
        let t = Text::get(h);
        let Some(before) = t.s().get(..caret) else { return false };
        if !trigger(before, c) || t.s().get(caret).is_some_and(|&next| wd(next) || matches!(next, 0x2e | 0x2f | 0x40)) {
            return false;
        }
    }
    let lang = syntax::from_path(&cur_doc().path);
    if cur_doc().lang != 0 && syntax::lang_of(app().cur) != lang {
        return false;
    }
    let kind = match lang.name() {
        "JavaScript" => Kind::Js,
        "Python" => Kind::Python,
        "Rust" => Kind::Rust,
        "Go" => Kind::Go,
        _ => return false,
    };
    let prefix = {
        let t = Text::get(h);
        let Some(before) = t.s().get(..caret) else { return false };
        let window = &before[caret.saturating_sub(512)..];
        let start = line_start(window, window.len());
        if start == 0 && caret > 512 {
            return false;
        }
        let Some(len) = import_prefix(kind, lang, &window[start..], typed.is_some()) else { return false };
        before[caret - len..].to_vec()
    };
    let Ok(path) = String::from_utf16(&cur_doc().path) else { return false };
    if !local(&path) {
        return false;
    }
    let p = popup();
    p.edit = h;
    p.anchor = caret - prefix.len();
    p.packages = true;
    p.automatic = typed.is_some();
    p.list.clear(&prefix);
    collect(Path::new(&path), kind, &mut p.list);
    if p.list.n == 0 {
        close();
        return false;
    }
    p.list.sort();
    p.top = 0;
    p.sel = 0;
    place(p);
    true
}

// Narrow the existing rows only. Backspace closes the list, since discarded
// candidates would otherwise require another disk lookup.
pub(super) fn narrow(p: &mut Pop, h: HWND, c: u16, ss: usize, se: usize) {
    let list = &mut p.list;
    if h != p.edit || ss != se || se != p.anchor + list.plen + 1 || list.plen == 48 || c > 127 || !valid(c as u8) {
        close();
        return;
    }
    list.prefix[list.plen] = c;
    list.plen += 1;
    let mut n = 0;
    for i in 0..list.n {
        let mut item = list.items[i];
        if let Some(rank) = list.fits(list.name(&item)) {
            item.rank = rank;
            list.items[n] = item;
            n += 1;
        }
    }
    list.n = n;
    if n == 0 {
        close();
        return;
    }
    list.sort();
    p.top = 0;
    p.sel = 0;
    place(p);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_only_at_import_start() {
        for (file, kind, line, expected) in [
            ("a.js", Kind::Js, "import x from '", true),
            ("a.ts", Kind::Js, "const x = require(\"", true),
            ("a.js", Kind::Js, "const x = '\"", false),
            ("a.js", Kind::Js, "let x = 1; // require('", false),
            ("a.js", Kind::Js, "import 'react'", false),
            ("a.js", Kind::Js, "import ", false),
            ("a.go", Kind::Go, "import \"", true),
            ("a.go", Kind::Go, "import '", false),
            ("a.rs", Kind::Rust, "    pub use ", true),
            ("a.rs", Kind::Rust, "// use ", false),
            ("a.py", Kind::Python, "  import ", true),
            ("a.py", Kind::Python, "from ", true),
            ("a.py", Kind::Python, "from x import ", false),
            ("a.py", Kind::Python, "import  ", false),
            ("a.py", Kind::Python, "import foo ", false),
            ("a.py", Kind::Python, "import f", false),
        ] {
            let lang = syntax::from_path(&file.encode_utf16().collect::<Vec<_>>());
            let units = line.encode_utf16().collect::<Vec<_>>();
            let starts = trigger(&units, *units.last().unwrap()) && import_prefix(kind, lang, &units, true) == Some(0);
            assert_eq!(starts, expected, "{line:?}");
        }
    }

    #[test]
    fn import_contexts() {
        assert_eq!(context(Kind::Js, "import { x } from '@org/li"), Some("@org/li"));
        assert_eq!(context(Kind::Js, "const s = require(\"./"), Some("./"));
        assert_eq!(context(Kind::Go, "import \"example.com/x"), Some("example.com/x"));
        assert_eq!(context(Kind::Python, "  from foo"), Some("foo"));
        assert_eq!(context(Kind::Rust, "pub use "), Some(""));
        assert_eq!(context(Kind::Js, "console.log('foo"), None);
        assert_eq!(context(Kind::Js, "// require('foo"), None);
        assert_eq!(context(Kind::Js, "myrequire('foo"), None);
        assert_eq!(context(Kind::Js, "import 'foo'"), None);
        assert_eq!(context(Kind::Python, "from foo import bar"), None);
        assert_eq!(context(Kind::Rust, "use foo::"), None);
    }

    #[test]
    fn only_dependency_names() {
        for (kind, text, expected) in [
            (
                Kind::Js,
                r#"{"scripts":{"dependencies":{"bad":"x"}},"dependencies":{"@org/a":"file:../x"},"devDependencies":{"b":"*"},"other":{"c":1}}"#,
                vec!["@org/a", "b"],
            ),
            (Kind::Rust, "[package]\nname='x'\n[dependencies]\nmy-lib={ path='../x' }\n[profile.release]\nlto=true", vec!["my-lib"]),
            (Kind::Go, "module x\nrequire (\nexample.com/foo v1.0.0\n)\nrequire bar v2.0.0", vec!["example.com/foo", "bar"]),
            (Kind::Python, "-r other.txt\n# comment\nfoo[bar]>=1\nbaz==2", vec!["foo", "baz"]),
        ] {
            let mut names = vec![];
            dependencies(kind, text, |s| {
                if !s.is_empty() {
                    names.push(s.to_owned())
                }
            });
            assert_eq!(names, expected);
        }
    }

    #[test]
    fn local_only_and_bounded() {
        assert!(!local(r"\\server\share\x.js"));
        assert!(!local(r"\\?\C:\x.js"));
        assert!(!local(r"C:\tmp\..\x.js"));
        assert!(!local(r"C:\tmp\x.js:stream"));
        let root = std::env::temp_dir().join(format!(
            "np-packages-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let dir = root.join("src");
        fs::create_dir(&dir).unwrap();
        let file = dir.join("index.ts");
        assert!(!local(file.to_str().unwrap()));
        fs::write(&file, "").unwrap();
        assert!(local(file.to_str().unwrap()));
        fs::write(dir.join("helper.ts"), "").unwrap();
        fs::write(root.join("package.json"), r#"{"dependencies":{"react":"18","../escape":"1","evil;cmd":"2"}}"#).unwrap();
        assert!(size_of::<Pop>() <= 32 * 1024);
        let mut list: List = unsafe { zeroed() };
        collect(&file, Kind::Js, &mut list);
        assert_eq!(list.n, 2);
        assert_eq!(String::from_utf16_lossy(list.name(&list.items[0])), "react");
        assert_eq!(String::from_utf16_lossy(list.name(&list.items[1])), "./helper");
        fs::create_dir(dir.join(".git")).unwrap();
        assert!(nearest(&dir, Kind::Js).is_none());
        fs::write(dir.join("package.json"), vec![b' '; LIMIT + 1]).unwrap();
        assert!(nearest(&dir, Kind::Js).is_none());
        fs::write(dir.join("package.json"), "{}").unwrap();
        assert_eq!(nearest(&dir, Kind::Js).as_deref(), Some("{}"));
        fs::remove_dir_all(root).unwrap();
    }
}
