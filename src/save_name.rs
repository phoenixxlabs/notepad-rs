//! Suggestions only. Let the common dialog handle final paths and overwrite prompts.
use super::{
    code, diagnostics, first_line,
    syntax::{self, Lang},
    w,
};

fn safe_stem(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|c| !c.is_control() && !r#"\/:*?"<>|…"#.contains(*c) && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .collect();
    let clean = clean.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if clean.is_empty() {
        return "Untitled".into();
    }
    let base = clean.split('.').next().unwrap().trim_end().to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$")
        || base
            .strip_prefix("COM")
            .or_else(|| base.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    {
        return format!("_{clean}");
    }
    clean.into()
}

pub fn suggest(lang: Lang, s: &[u16]) -> String {
    let head = &s[..s.len().min(4096)];
    let mut stem = None;
    let ext = match lang {
        Lang::Plain => {
            stem = first_line(head, 48);
            "txt"
        }
        Lang::Json => "json",
        Lang::Jsonl => "jsonl",
        Lang::Sql => "sql",
        Lang::Markdown => {
            stem = first_line(head, 48).and_then(|l| l.strip_prefix("# ").map(str::to_owned));
            "md"
        }
        Lang::Html => {
            let prefix = String::from_utf16_lossy(head);
            let prefix = prefix.trim_start_matches('\u{feff}').trim_start();
            if prefix.starts_with("<svg") {
                "svg"
            } else if prefix.starts_with("<?xml") {
                "xml"
            } else {
                "html"
            }
        }
        Lang::Css => "css",
        Lang::Js => {
            let prefix = String::from_utf16_lossy(head);
            if prefix.lines().any(|line| {
                let l = line.trim_start();
                let l = l.strip_prefix("export ").unwrap_or(l);
                l.starts_with("interface ") || l.starts_with("import type ") || (l.starts_with("type ") && l.contains('='))
            }) {
                "ts"
            } else {
                "js"
            }
        }
        Lang::Yaml => "yaml",
        Lang::Toml => "toml",
        Lang::Ini => "ini",
        Lang::PowerShell => "ps1",
        Lang::Batch => "bat",
        Lang::Python => "py",
        Lang::Log => "log",
        Lang::Code(i) => {
            let profile = &code::PROFILES[i as usize];
            match profile.name {
                "Java" => stem = diagnostics::java_stem(s),
                "Makefile" | "Dockerfile" => return profile.name.into(),
                _ => {}
            }
            profile.exts.first().copied().unwrap_or("txt")
        }
    };
    let stem = safe_stem(stem.as_deref().unwrap_or("Untitled"));
    format!("{stem}.{ext}")
}

// Only a simple extension can enter an Explorer wildcard pattern. Keep
// extensionless files and dotfiles extensionless when using Save As.
pub fn filters(save: bool, initial: &str) -> (Vec<u16>, Vec<u16>) {
    const ALL: &str = "All Files (*.*)\0*.*\0\0";
    const TXT: &str = "Text Documents (*.txt)\0*.txt\0";
    let ext = if save { std::path::Path::new(initial).extension().and_then(|s| s.to_str()) } else { Some("txt") };
    let Some(ext) =
        ext.filter(|e| !e.is_empty() && e.len() <= 32 && e.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'_')))
    else {
        return (ALL.encode_utf16().collect(), vec![]);
    };
    let mut filter = String::new();
    if !ext.eq_ignore_ascii_case("txt") {
        let lang = syntax::from_path(&initial.encode_utf16().collect::<Vec<_>>());
        let label = match ext.to_ascii_lowercase().as_str() {
            "ts" | "tsx" => "TypeScript",
            "svg" => "SVG",
            "xml" => "XML",
            _ if lang == Lang::Plain => "Files",
            _ => lang.name(),
        };
        filter.push_str(&format!("{label} (*.{ext})\0*.{ext}\0"));
    }
    filter.push_str(TXT);
    filter.push_str(ALL);
    (filter.encode_utf16().collect(), w(ext))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn auto(source: &str) -> String {
        let s = source.encode_utf16().collect::<Vec<_>>();
        let lang = syntax::lang_at(crate::detect::detect(&s, 0) as usize).unwrap_or(Lang::Plain);
        suggest(lang, &s)
    }
    #[test]
    fn java_first_save() {
        for (src, name) in [
            ("package testing.core;\r\n\r\npublic class main extends JavaPlugin {\r\n\r\n}", "main.java"),
            ("package testing.core;\nimport testing.Test;\npublic class main extends Test {}", "main.java"),
            ("package testing.core;\npublic class main extends {}", "main.java"),
            ("public class Main {}", "Main.java"),
            ("public class main extends JavaPlugin {\n}", "main.java"),
            ("package testing.core;\npublic class InProgress", "InProgress.java"),
            ("package testing.core;", "package-info.java"),
            (
                "package testing.core;\n/* public class Fake {} */ class Helper {public class Nested {}}\n@Deprecated public final class Real {}",
                "Real.java",
            ),
        ] {
            assert_eq!(auto(src), name, "{src}");
        }
    }
    #[test]
    fn explicit_modes() {
        let java = syntax::from_path(&[65, 46, 106, 97, 118, 97]);
        for (src, name) in [
            ("public record Point(int x) {}", "Point.java"),
            ("public enum Color {}", "Color.java"),
            ("public interface API {}", "API.java"),
            ("public @interface Marker {}", "Marker.java"),
            ("module sample.app {}", "module-info.java"),
            ("class CON {}", "_CON.java"),
            ("class Café {}", "Café.java"),
            ("", "Untitled.java"),
        ] {
            assert_eq!(suggest(java, &src.encode_utf16().collect::<Vec<_>>()), name);
        }
        for i in 1..=syntax::lang_count() {
            let lang = syntax::lang_at(i).unwrap();
            let name = suggest(lang, &[]);
            assert_eq!(syntax::from_path(&name.encode_utf16().collect::<Vec<_>>()), lang, "{name}");
        }
        assert_eq!(suggest(Lang::Plain, &"public class X {}".encode_utf16().collect::<Vec<_>>()), "public class X {}.txt");
        assert_eq!(safe_stem("../a:b*?<c>|"), "abc");
    }
    #[test]
    fn dialog_defaults() {
        let (f, e) = filters(true, "main.java");
        assert_eq!(e, w("java"));
        assert_eq!(String::from_utf16_lossy(&f), "Java (*.java)\0*.java\0Text Documents (*.txt)\0*.txt\0All Files (*.*)\0*.*\0\0");
        for name in ["Dockerfile", r"C:\folder.name\Makefile", ".env", "a.x;y"] {
            assert!(filters(true, name).1.is_empty());
        }
        assert_eq!(filters(false, "").1, w("txt"));
        assert_eq!(filters(true, r"C:\folder\existing.JAVA").1, w("JAVA"));
    }
}
