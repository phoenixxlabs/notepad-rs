//! One short-lived parser per settled Java revision. Read the EDIT's UTF-16
//! buffer in place. The syntax tree and all scope information die on return.
use super::{BUILTINS, Error, UNRESOLVED, code, syntax};
use std::ops::ControlFlow;
use std::time::{Duration, Instant};
use tree_sitter::{Node, ParseOptions, Parser};

pub(super) const LIMIT: usize = 48 * 1024;
pub(super) const IMPORT: &str = "Import unverified in open sources. Check the package or project dependencies.";
const MAX_NAMES: usize = 256;

fn text<'a>(s: &'a [u16], n: Node<'_>) -> &'a [u16] {
    &s[n.start_byte() / 2..n.end_byte() / 2]
}

fn word(s: &[u16], n: Node<'_>, w: &str) -> bool {
    code::is_word(s, n.start_byte() / 2, n.end_byte() / 2, w)
}

fn anchor(s: &[u16], mut p: usize) -> usize {
    while p > 0 && syntax::is_space(s[p - 1]) {
        p -= 1;
    }
    p = p.saturating_sub(1);
    if s.get(p).is_some_and(|&c| syntax::is_ident(c)) {
        while p > 0 && syntax::is_ident(s[p - 1]) {
            p -= 1;
        }
    }
    p
}

fn missing(kind: &str) -> &'static str {
    match kind {
        ";" => "Expected ';' at the end of the statement",
        "," => "Expected ',' between items",
        "(" => "Expected '('",
        ")" => "Expected ')'",
        "{" => "Expected a block starting with '{'",
        "}" => "Expected '}' to close this block",
        "]" => "Expected ']'",
        ">" => "Expected '>' after the type arguments",
        "identifier" => "Expected an identifier",
        "type_identifier" => "Expected a type name",
        ":" => "Expected ':'",
        _ => "Incomplete Java syntax here",
    }
}

fn literal_error(s: &[u16], ty: Node<'_>, value: Node<'_>) -> Option<&'static str> {
    let primitive = matches!(ty.kind(), "integral_type" | "floating_point_type" | "boolean_type");
    match value.kind() {
        "null_literal" if primitive => Some("A primitive cannot hold null"),
        "true" | "false" if primitive && !word(s, ty, "boolean") => Some("A boolean cannot be used as a number"),
        "decimal_integer_literal"
        | "hex_integer_literal"
        | "octal_integer_literal"
        | "binary_integer_literal"
        | "decimal_floating_point_literal"
        | "hex_floating_point_literal"
            if word(s, ty, "boolean") =>
        {
            Some("Expected a boolean value")
        }
        "decimal_floating_point_literal" | "hex_floating_point_literal" if ty.kind() == "integral_type" => {
            Some("A floating-point value needs an explicit conversion to an integer")
        }
        "string_literal" if primitive => Some("A String cannot be used as a primitive value"),
        "character_literal" if word(s, ty, "boolean") => Some("A character cannot be used as a boolean"),
        _ => None,
    }
}

fn syntax_message(parent: &str) -> &'static str {
    match parent {
        "formal_parameters" | "method_declaration" | "constructor_declaration" => "Check the parameter list and method declaration",
        "argument_list" | "method_invocation" => "Expected a valid method argument or separator",
        "class_body" | "interface_body" => "Expected a field, method or nested type declaration",
        "class_declaration" | "interface_declaration" => "Invalid type declaration",
        "variable_declarator" | "local_variable_declaration" | "field_declaration" => "Invalid variable declaration or initializer",
        "binary_expression" | "assignment_expression" | "expression_statement" => "Expected a valid expression",
        "if_statement" | "while_statement" | "parenthesized_expression" => "Expected a valid condition",
        "block" => "Unexpected token in a statement",
        _ => "Unexpected token in Java source",
    }
}

#[derive(Default)]
struct Symbols<'a> {
    names: Vec<&'a [u16]>,
    types: Vec<usize>,
    uncertain: bool,
    // scope start, position, text. Only compare declarations in the same scope.
    declared: Vec<(usize, &'a [u16])>,
    values: Vec<&'a [u16]>,
    methods: Vec<&'a [u16]>,
    uses: Vec<(usize, &'a [u16], bool)>,
    external_members: bool,
}
impl<'a> Symbols<'a> {
    // Resolve forward references after the walk. Leave inherited members,
    // static imports and unfamiliar binding constructs to a compiler.
    fn binding(&mut self, s: &'a [u16], n: Node<'_>, parent: Node<'_>) {
        if self.external_members {
            return;
        }
        let name = text(s, n);
        let is_name = || parent.child_by_field_name("name") == Some(n);
        let mut usage = false;
        let mut method = false;
        match parent.kind() {
            "method_declaration" if is_name() => self.methods.push(name),
            "variable_declarator"
            | "formal_parameter"
            | "catch_formal_parameter"
            | "enhanced_for_statement"
            | "resource"
            | "enum_constant"
                if is_name() =>
            {
                self.values.push(name)
            }
            "inferred_parameters" | "instanceof_expression" | "type_pattern" | "lambda_expression" => self.values.push(name),
            "method_invocation" if is_name() && parent.child_by_field_name("object").is_none() => {
                method = true;
                usage = !code::has_word("toString equals hashCode getClass clone finalize wait notify notifyAll", name, false);
            }
            "variable_declarator"
            | "assignment_expression"
            | "argument_list"
            | "binary_expression"
            | "return_statement"
            | "update_expression"
            | "unary_expression"
            | "throw_statement"
            | "ternary_expression" => usage = true,
            _ => {}
        }
        if usage && self.uses.len() < 128 {
            self.uses.push((n.start_byte() / 2, name, method));
        }
        if self.methods.len() + self.values.len() >= MAX_NAMES {
            self.external_members = true;
        }
    }
    fn remember(&mut self, name: &'a [u16]) {
        if self.names.len() < MAX_NAMES {
            self.names.push(name);
        } else {
            self.uncertain = true;
        }
    }
    fn duplicate(&mut self, scope: usize, name: &'a [u16]) -> bool {
        if self.declared.len() == MAX_NAMES {
            return false;
        }
        if self.declared.contains(&(scope, name)) {
            return true;
        }
        self.declared.push((scope, name));
        false
    }
}

fn issue(out: &mut Vec<Error>, pos: usize, msg: &'static str) {
    if out.len() < 64 && !out.iter().any(|e| e.pos == pos) {
        out.push(Error { pos, msg });
    }
}

// Shared parsing budget for inline checks and first-save suggestions.
const BUDGET: Duration = Duration::from_millis(if cfg!(all(test, debug_assertions)) { 500 } else { 20 });

fn parse(s: &[u16], started: Instant) -> Option<tree_sitter::Tree> {
    if s.is_empty() || s.len() > LIMIT {
        return None;
    }
    // Very dense generated input can cost much more per byte than ordinary
    // source. Stop before allocating the parser for a wall of punctuation.
    if s.len() > 8192 && s.iter().filter(|&&c| !syntax::is_ident(c) && !syntax::is_space(c)).take(8193).count() > 8192 {
        return None;
    }
    let mut parser = Parser::new();
    if parser.set_language(&tree_sitter_java::LANGUAGE.into()).is_err() {
        return None;
    }
    let mut cancel = |_: &tree_sitter::ParseState| {
        if started.elapsed() >= BUDGET { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    };
    let options = ParseOptions::new().progress_callback(&mut cancel);
    parser.parse_utf16_le_with_options(&mut |i, _| s.get(i..).unwrap_or_default(), None, Some(options))
}

// Only top-level declarations can determine a compilation unit's filename.
// Use the same bounded parser as diagnostics, even with inline checks off.
pub(crate) fn java_stem(s: &[u16]) -> Option<String> {
    let s = &s[..s.len().min(LIMIT)];
    let tree = parse(s, Instant::now())?;
    let root = tree.root_node();
    let mut cursor = root.walk();
    let mut first = None;
    let mut package = false;
    for node in root.named_children(&mut cursor) {
        let name = match node.kind() {
            // Before the opening brace the parser exposes the declaration
            // as an error with individual keyword and identifier children.
            "ERROR" => {
                let mut children = node.walk();
                let mut tokens = node.children(&mut children).filter(|n| !n.is_extra() && n.kind() != "modifiers");
                if !tokens.next().is_some_and(|n| matches!(n.kind(), "class" | "enum" | "interface" | "record")) {
                    continue;
                }
                tokens.next().filter(|n| n.kind() == "identifier")
            }
            "module_declaration" => return Some("module-info".into()),
            "package_declaration" => {
                package = true;
                continue;
            }
            "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration" | "annotation_type_declaration" => {
                node.child_by_field_name("name")
            }
            _ => continue,
        };
        let Some(name) = name else { continue };
        if name.is_missing() || text(s, name).len() > 240 {
            continue;
        }
        let public = node
            .named_child(0)
            .is_some_and(|mods| mods.kind() == "modifiers" && mods.children(&mut mods.walk()).any(|m| m.kind() == "public"));
        if public {
            return Some(String::from_utf16_lossy(text(s, name)));
        }
        first.get_or_insert(name);
    }
    first
        .map(|name| String::from_utf16_lossy(text(s, name)))
        .or_else(|| (package && !root.has_error() && s.len() < LIMIT && root.named_child_count() == 1).then(|| "package-info".into()))
}

pub(super) fn analyze(s: &[u16], out: &mut Vec<Error>, mut available: impl FnMut(&[u16]) -> bool) -> bool {
    let started = Instant::now();
    let Some(tree) = parse(s, started) else { return false };
    let mut cursor = tree.walk();
    let mut path: Vec<Node<'_>> = Vec::new();
    let mut symbols = Symbols::default();
    let mut package_root = None;
    let mut imports = Vec::new();
    let mut visits = 0;
    'walk: loop {
        visits += 1;
        if visits % 128 == 0 && started.elapsed() >= BUDGET {
            return false;
        }
        if out.len() >= 64 {
            return true;
        }
        let n = cursor.node();
        let kind = n.kind();
        let pos = n.start_byte() / 2;
        let parent = path.last().map_or("", |p| p.kind());
        if n.is_missing() {
            issue(out, anchor(s, pos), missing(kind));
        } else if n.is_error() {
            if !out.iter().any(|e| e.pos >= pos && e.pos < n.end_byte() / 2) {
                issue(out, pos, syntax_message(parent));
            }
        } else if n.is_named() {
            match kind {
                "identifier" if !path.is_empty() => symbols.binding(s, n, *path.last().unwrap()),
                "superclass" | "super_interfaces" | "extends_interfaces" | "spread_parameter" | "record_declaration"
                | "enum_declaration" => {
                    symbols.external_members = true;
                    if let Some(id) = n.child_by_field_name("name") {
                        symbols.remember(text(s, id));
                    }
                }
                "package_declaration" => {
                    let mut c = n.walk();
                    if let Some(q) = n.named_children(&mut c).find(|v| matches!(v.kind(), "identifier" | "scoped_identifier")) {
                        package_root = text(s, q).split(|&c| c == 46).next();
                    }
                }
                "import_declaration" => {
                    let part = text(s, n);
                    if part.windows(6).any(|w| code::starts(w, 0, "static")) {
                        symbols.external_members = true;
                    }
                    if part.contains(&42) {
                        symbols.uncertain = true;
                    }
                    if let Some(q) = n.named_child(0) {
                        let full = text(s, q);
                        let name = full.rsplit(|&c| c == 46).next().unwrap_or_default();
                        symbols.remember(name);
                        // A shared package root is a hint only. An external JAR
                        // could supply this type even when no buffer declares it.
                        if imports.len() < 16
                            && !n.has_error()
                            && !part.contains(&42)
                            && !part.windows(6).any(|w| code::starts(w, 0, "static"))
                            && full.len() <= 256
                            && full.contains(&46)
                            && full.split(|&c| c == 46).next() == package_root
                        {
                            imports.push((q.end_byte() / 2 - name.len(), full));
                        }
                    }
                }
                "class_declaration" | "interface_declaration" | "annotation_type_declaration" => {
                    if let Some(id) = n.child_by_field_name("name") {
                        symbols.remember(text(s, id));
                    }
                }
                "type_parameter" => {
                    if let Some(id) = n.named_child(0) {
                        symbols.remember(text(s, id));
                    }
                }
                "type_identifier" if parent != "scoped_type_identifier" && parent != "type_parameter" && symbols.types.len() < 64 => {
                    if !word(s, n, "var") && !code::has_word(BUILTINS, text(s, n), false) {
                        symbols.types.push(pos);
                    }
                }
                "variable_declarator" if !n.has_error() => {
                    if let Some(id) = n.child_by_field_name("name")
                        && let Some(scope) = path.iter().rev().nth(1)
                        && matches!(scope.kind(), "block" | "class_body" | "interface_body" | "constructor_body")
                        && symbols.duplicate(scope.start_byte(), text(s, id))
                    {
                        issue(out, id.start_byte() / 2, "Duplicate declaration in this scope");
                    }
                    if let (Some(ty), Some(value)) =
                        (path.last().and_then(|p| p.child_by_field_name("type")), n.child_by_field_name("value"))
                    {
                        if word(s, ty, "var") && value.kind() == "null_literal" {
                            issue(out, value.start_byte() / 2, "Cannot infer the type of 'var' from null");
                        }
                        if n.child_by_field_name("dimensions").is_none()
                            && let Some(msg) = literal_error(s, ty, value)
                        {
                            issue(out, value.start_byte() / 2, msg);
                        }
                    } else if path.last().and_then(|p| p.child_by_field_name("type")).is_some_and(|t| word(s, t, "var")) {
                        issue(out, pos, "'var' requires an initializer");
                    }
                }
                "formal_parameter" if parent == "formal_parameters" => {
                    if let Some(id) = n.child_by_field_name("name")
                        && symbols.duplicate(path.last().unwrap().start_byte(), text(s, id))
                    {
                        issue(out, id.start_byte() / 2, "Duplicate parameter name");
                    }
                }
                "return_statement" if !n.has_error() => {
                    if let Some(owner) = path
                        .iter()
                        .rev()
                        .find(|p| matches!(p.kind(), "method_declaration" | "lambda_expression" | "constructor_declaration"))
                    {
                        let mut children = n.walk();
                        let value = n.named_children(&mut children).find(|c| !c.is_extra());
                        if let Some(ty) = owner.child_by_field_name("type") {
                            match value {
                                Some(_) if ty.kind() == "void_type" => issue(out, pos, "A void method cannot return a value"),
                                None if ty.kind() != "void_type" => issue(out, pos, "This method must return a value"),
                                Some(v) => {
                                    if let Some(msg) = literal_error(s, ty, v) {
                                        issue(out, v.start_byte() / 2, msg);
                                    }
                                }
                                _ => {}
                            }
                        } else if owner.kind() == "constructor_declaration" && value.is_some() {
                            issue(out, pos, "A constructor cannot return a value");
                        }
                    }
                }
                "break_statement" | "continue_statement"
                    if n.named_child_count() == 0
                        && !path
                            .iter()
                            .rev()
                            .take_while(|p| !matches!(p.kind(), "method_declaration" | "lambda_expression" | "class_body"))
                            .any(|p| {
                                matches!(p.kind(), "for_statement" | "enhanced_for_statement" | "while_statement" | "do_statement")
                                    || (kind == "break_statement" && p.kind() == "switch_expression")
                            }) =>
                {
                    issue(
                        out,
                        pos,
                        if kind == "break_statement" {
                            "'break' needs an enclosing loop or switch"
                        } else {
                            "'continue' needs an enclosing loop"
                        },
                    );
                }
                _ => {}
            }
        }
        if path.len() >= 128 {
            return false;
        }
        if cursor.goto_first_child() {
            path.push(n);
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
            path.pop();
        }
    }
    if !symbols.uncertain {
        for &pos in &symbols.types {
            let end = s[pos..].iter().position(|&c| !syntax::is_ident(c) && c != 36).map_or(s.len(), |i| pos + i);
            if end > pos && !symbols.names.contains(&&s[pos..end]) {
                issue(out, pos, UNRESOLVED);
            }
        }
    }
    if !symbols.external_members && !tree.root_node().has_error() {
        for (pos, name, method) in symbols.uses {
            if method && !symbols.methods.contains(&name) {
                issue(out, pos, "No matching method name declared in this file");
            } else if !method && !symbols.values.contains(&name) {
                issue(out, pos, "No declaration found for this variable in this file");
            }
        }
    }
    for (pos, full) in imports {
        if !available(full) {
            issue(out, pos, IMPORT);
            let name = full.rsplit(|&c| c == 46).next().unwrap_or_default();
            for &at in &symbols.types {
                let end = at + name.len();
                if s.get(at..end) == Some(name) && s.get(end).is_none_or(|&c| !syntax::is_ident(c) && c != 36) {
                    issue(out, at, IMPORT);
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn issues(src: &str) -> Vec<(usize, &'static str)> {
        let s = src.encode_utf16().collect::<Vec<_>>();
        let mut errors = vec![];
        assert!(analyze(&s, &mut errors, |_| false));
        errors.into_iter().map(|e| (e.pos, e.msg)).collect()
    }

    #[test]
    fn broken_syntax_and_scopes() {
        for src in [
            "class A { void run(int x,, int y) {} }",
            "class A { void run() { if (x > ) {} } }",
            "class A { void run() { call(x,,y); } }",
            "class A { void run() { int x=2 int y=3; } }",
            "class A { void run() { for (int i=0 i<10; i++) {} } }",
            "class A { void run() { break; } }",
            "class A { int run(){ return; } }",
            "class A { void run(){return 42;} }",
            "class A { int run(){ return true; } }",
            "class A { int count=null; }",
            "class A { void run(){var v=null;} }",
            "class A { int a; int a; }",
            "class A { void run(int x, int x) {} }",
            "class A { void run(){ String a; int a; } }",
            "class A { Unknown get(Missing param) { return null; } }",
            "class A { int f(){ return missing; } }",
            "class A { void f(){ callMissing(); } }",
            "class A { void f(){ unknown=1; } }",
        ] {
            assert!(!issues(src).is_empty(), "{src}");
        }
    }
    #[test]
    fn valid_syntax_and_scopes() {
        for src in [
            "package testing.core; import org.bukkit.plugin.java.JavaPlugin; public class main extends JavaPlugin {}",
            "class A { int[] x=null; boolean b=false; void run(){while(true){break;} return;} }",
            "class A<T> { T value; void f(T data){} void g(T data){} }",
            "class A { int x; void f(){int x=4;} void g(){int x=6;} }",
            "import java.util.List; class A { List<String> data; java.time.Instant time; }",
            "class A { Foo make(){return new Foo();} } class Foo {}",
            "class A { void run(){ String s=\"return 42;\"; /* int x=null; */ } }",
            "class A { void run(){ Runnable r=()->{return;}; } }",
            "class A { int f(int n){ return twice(n); } int twice(int v){return v+v;} }",
            "class A { void f(){ System.out.println(later); } int later; }",
            "class A extends Thread { void f(){ start(); } }",
        ] {
            assert_eq!(issues(src), [], "{src}");
        }
    }
    #[test]
    fn utf16_offsets_and_limits() {
        let src = "class A { String s=\"\u{1f980}\"; Mystery field; }";
        assert_eq!(issues(src), [(src.split("Mystery").next().unwrap().encode_utf16().count(), UNRESOLVED)]);
        let mut out = Vec::new();
        assert!(!analyze(&vec![32; LIMIT + 1], &mut out, |_| false));
        assert!(!analyze(&vec![59; 9000], &mut out, |_| false));
        assert!(out.is_empty());
    }
}

#[cfg(test)]
mod metrics {
    use super::*;
    use windows_sys::Win32::System::{ProcessStatus::*, Threading::GetCurrentProcess};
    fn sample() -> (usize, usize, usize) {
        unsafe {
            let mut m = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
            assert_ne!(K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut m).cast(), m.cb), 0);
            (m.PrivateUsage / 1024, m.WorkingSetSize / 1024, m.PeakWorkingSetSize / 1024)
        }
    }
    #[test]
    fn repeated_java_checks() {
        let source = format!(
            "public class Example {{ {} }}",
            (0..120).map(|i| format!("int f{i}(int n) {{ int value = n + 1; return value; }}\n")).collect::<String>()
        );
        let s = source.encode_utf16().collect::<Vec<_>>();
        let start = Instant::now();
        eprintln!("{} units. KiB (private, working set, peak working set) before {:?}", s.len(), sample());
        for pass in 1..=40 {
            let mut out = Vec::new();
            assert!(analyze(&s, &mut out, |_| false));
            assert!(out.is_empty());
            if matches!(pass, 1 | 10 | 40) {
                eprintln!("pass {pass} {:?}, elapsed {:?}", sample(), start.elapsed());
            }
        }
    }
}
