//! Which language is this text? For notes without a name, and for files whose name doesn't say.
//!
//! Memory rule: nothing is allocated, here or by the caller. The text is read where it lies (the first
//! `WINDOW` characters, line by line); the scores are a few small arrays on the stack; the signals are
//! a table of constants in the program file. What a tab remembers of all this is five bytes: the
//! answer, and a check sum of the characters it was worked out from, so the work is done again only
//! when those characters change (see `syntax::lang_of`).
//!
//! How it decides:
//! 1. What a file says about itself on its first lines wins: `#!`, `<!DOCTYPE`, `<?xml`, `<?php`,
//!    `@echo off`, a `[section]` over `key = value`, an opening `{` or `[`, lines that open with a date.
//! 2. Otherwise every line is held against the table of signals. A signal is something one language
//!    writes and (almost) no other does: `elif `, `fn `, `:=`, `$this->`, `fi` alone on a line. Each
//!    counts at most three times, so a long list of one thing proves little.
//! 3. A language is named only when the evidence is strong (`ENOUGH`), comes from more than one kind
//!    of signal (or one that is decisive on its own), and is clear of the runner-up by `LEAD`.
//!    Anything less is plain text: no colours is a better mistake than wrong colours.
//! 4. Sentences are not evidence. A line of words that ends in a full stop is skipped, and a text that
//!    is mostly such lines can only be Markdown or plain.
//! 5. An answer once given is kept while it still has support, so the colours don't flip between two
//!    close languages while a note is being typed.

use crate::syntax::{self, Lang};

/// How much of the text is looked at.
const WINDOW: usize = 4096;
const MAX_LINES: usize = 120;
/// Longer lines are read up to here.
const LINE: usize = 240;

/// The evidence a language needs.
const ENOUGH: i32 = 8;
/// One signal with this weight is enough alone.
const DECISIVE: u8 = 8;
/// By how much the best must beat the second.
const LEAD: i32 = 3;

/// A check sum of the characters `detect` looks at (never 0).
pub fn key(s: &[u16]) -> u32 {
    let w = &s[..s.len().min(WINDOW)];
    let mut h: u32 = 0x811C_9DC5;
    for &c in w {
        h = (h ^ c as u32).wrapping_mul(0x0100_0193);
    }
    (h ^ w.len() as u32).max(1)
}

#[derive(Clone, Copy, PartialEq)]
#[repr(u8)]
enum L {
    Py,
    Js,
    C,
    Cpp,
    Cs,
    Java,
    Kt,
    Go,
    Rs,
    Swift,
    Php,
    Rb,
    Lua,
    Sh,
    Ps,
    Bat,
    Sql,
    Html,
    Css,
    Yaml,
    Md,
    Docker,
    Make,
    Cmake,
    Perl,
    Dart,
    Scala,
    Hs,
    R,
    Zig,
    Sol,
    Proto,
    Tf,
    Gql,
    Objc,
    Groovy,
    Glsl,
    Toml,
    Ini,
    /// A language this program has no colours for (MATLAB, LaTeX, Lisp, Pascal, a diff...). When it
    /// wins, the text is plain: knowing what it is not keeps it from being taken for a neighbour.
    Other,
}
const NL: usize = L::Other as usize + 1;
const ALL: [L; NL] = [
    L::Py,
    L::Js,
    L::C,
    L::Cpp,
    L::Cs,
    L::Java,
    L::Kt,
    L::Go,
    L::Rs,
    L::Swift,
    L::Php,
    L::Rb,
    L::Lua,
    L::Sh,
    L::Ps,
    L::Bat,
    L::Sql,
    L::Html,
    L::Css,
    L::Yaml,
    L::Md,
    L::Docker,
    L::Make,
    L::Cmake,
    L::Perl,
    L::Dart,
    L::Scala,
    L::Hs,
    L::R,
    L::Zig,
    L::Sol,
    L::Proto,
    L::Tf,
    L::Gql,
    L::Objc,
    L::Groovy,
    L::Glsl,
    L::Toml,
    L::Ini,
    L::Other,
];

fn code(name: &str) -> Lang {
    crate::code::PROFILES.iter().position(|p| p.name == name).map_or(Lang::Plain, |i| Lang::Code(i as u8))
}

fn lang(l: L) -> Lang {
    match l {
        L::Py => Lang::Python,
        L::Js => Lang::Js,
        L::Ps => Lang::PowerShell,
        L::Bat => Lang::Batch,
        L::Sql => Lang::Sql,
        L::Html => Lang::Html,
        L::Css => Lang::Css,
        L::Yaml => Lang::Yaml,
        L::Md => Lang::Markdown,
        L::C => code("C"),
        L::Cpp => code("C++"),
        L::Cs => code("C#"),
        L::Java => code("Java"),
        L::Kt => code("Kotlin"),
        L::Go => code("Go"),
        L::Rs => code("Rust"),
        L::Swift => code("Swift"),
        L::Php => code("PHP"),
        L::Rb => code("Ruby"),
        L::Lua => code("Lua"),
        L::Sh => code("Shell"),
        L::Docker => code("Dockerfile"),
        L::Make => code("Makefile"),
        L::Cmake => code("CMake"),
        L::Perl => code("Perl"),
        L::Dart => code("Dart"),
        L::Scala => code("Scala"),
        L::Hs => code("Haskell"),
        L::R => code("R"),
        L::Zig => code("Zig"),
        L::Sol => code("Solidity"),
        L::Proto => code("Protocol Buffers"),
        L::Tf => code("Terraform"),
        L::Gql => code("GraphQL"),
        L::Objc => code("Objective-C"),
        L::Groovy => code("Groovy"),
        L::Glsl => code("Shader"),
        L::Toml => Lang::Toml,
        L::Ini => Lang::Ini,
        L::Other => Lang::Plain,
    }
}

// ---- the signals ----------------------------------------------------------------------------------------

/// Where a signal is looked for in a line (its indent and trailing blank are not part of the line).
type Kind = u8;
/// The line starts with it. (When it ends in a letter, a word must end there too.)
const S: Kind = 0;
/// The same, in any case.
const SI: Kind = 1;
/// It is somewhere in the line.
const H: Kind = 2;
const HI: Kind = 3;
/// The line ends with it.
const E: Kind = 4;
/// It is the whole line.
const W: Kind = 5;
const WI: Kind = 6;

type Sig = (L, Kind, &'static str, u8);

#[rustfmt::skip]
const TABLE: &[Sig] = &[
    // Python
    (L::Py, S, "elif ", 8), (L::Py, W, "else:", 5), (L::Py, W, "try:", 5), (L::Py, S, "except ", 6), (L::Py, W, "except:", 6),
    (L::Py, W, "finally:", 5), (L::Py, H, "self.", 3), (L::Py, S, "print(", 2), (L::Py, H, "__name__", 8), (L::Py, H, "__init__", 8),
    (L::Py, H, " None", 2), (L::Py, S, "@staticmethod", 8), (L::Py, S, "@property", 6), (L::Py, H, " is not ", 3),
    (L::Py, H, "range(", 3), (L::Py, H, "len(", 2), (L::Py, S, "raise ", 4), (L::Py, H, " lambda ", 3), (L::Py, S, "pass", 3),
    (L::Py, H, "f\"", 2), (L::Py, H, "f'", 2), (L::Py, S, "async def ", 9), (L::Py, H, ".append(", 3),
    // JavaScript and TypeScript
    (L::Js, H, "=> {", 2), (L::Js, H, ".forEach(", 6), (L::Js, H, ") => {", 3), (L::Cs, H, ") => {", 2), (L::Dart, H, ") => {", 2),
    (L::Js, S, "alert(", 6), (L::Js, S, "return ", 0), (L::Rs, H, "=> {", 1), (L::Js, H, "console.", 8),
    (L::Js, H, "require(", 3), (L::Lua, H, "require(", 2), (L::Js, H, "document.", 5), (L::Js, H, "window.", 4), (L::Js, H, " === ", 4),
    (L::Php, H, " === ", 2), (L::Js, H, " !== ", 4), (L::Php, H, " !== ", 2), (L::Js, S, "async function ", 9), (L::Js, S, "var ", 1),
    (L::Js, H, "JSON.", 5), (L::Js, H, "addEventListener", 8), (L::Js, H, "module.exports", 9), (L::Js, H, ": string", 3),
    (L::Js, H, ": number", 4), (L::Js, H, "useState(", 8), (L::Js, H, "undefined", 3), (L::Js, S, "interface ", 3),
    (L::Js, H, ".then(", 4), (L::Js, H, "=> ", 1), (L::Js, H, "new Promise(", 9), (L::Js, H, "typeof ", 4), (L::Js, H, ".map(", 2),
    (L::Js, H, "getElementById", 9), (L::Js, H, "querySelector", 9), (L::Js, H, ": boolean", 5), (L::Js, H, "await fetch(", 9),
    // C and C++
    (L::C, S, "#include ", 8), (L::Cpp, S, "#include ", 8), (L::Objc, S, "#include ", 2), (L::C, S, "#define ", 4), (L::Cpp, S, "#define ", 4),
    (L::C, S, "#ifndef ", 4), (L::Cpp, S, "#ifndef ", 4), (L::C, S, "#ifdef ", 4), (L::Cpp, S, "#ifdef ", 4), (L::C, S, "#endif", 4),
    (L::Cpp, S, "#endif", 4), (L::C, S, "int main(", 5), (L::Cpp, S, "int main(", 5), (L::C, H, "printf(", 4), (L::Cpp, H, "printf(", 2),
    (L::Php, H, "printf(", 1), (L::C, S, "typedef ", 4), (L::Cpp, S, "typedef ", 3), (L::C, H, "malloc(", 6), (L::Cpp, H, "malloc(", 2),
    (L::C, H, "NULL", 2), (L::C, H, "sizeof(", 5), (L::Cpp, H, "sizeof(", 4), (L::C, S, "struct ", 2), (L::Cpp, S, "struct ", 2),
    (L::C, S, "void ", 2), (L::Cpp, S, "void ", 2), (L::Java, S, "void ", 1), (L::Cs, S, "void ", 1), (L::C, S, "unsigned ", 5),
    (L::Cpp, S, "unsigned ", 5), (L::C, H, "char *", 4), (L::Cpp, H, "char *", 3), (L::C, H, "char* ", 3), (L::Cpp, H, "char* ", 3),
    (L::C, H, "uint32_t", 4), (L::Cpp, H, "uint32_t", 4), (L::C, H, "size_t", 4), (L::Cpp, H, "size_t", 4), (L::C, S, "union ", 3),
    (L::C, S, "static int ", 4), (L::Cpp, S, "static int ", 3), (L::C, S, "return 0;", 2), (L::Cpp, S, "return 0;", 2),
    (L::Cpp, H, "std::", 9), (L::Cpp, S, "using namespace ", 9), (L::Cpp, S, "template<", 8), (L::Cpp, S, "template <", 8),
    (L::Cpp, H, "cout <<", 9), (L::Cpp, H, "nullptr", 6), (L::Cpp, W, "public:", 6), (L::Cpp, W, "private:", 6), (L::Cpp, W, "protected:", 6),
    (L::Cpp, H, "<iostream>", 9), (L::Cpp, S, "namespace ", 2), (L::Cpp, H, "const auto", 6), (L::Cpp, H, "static_cast<", 9),
    (L::Cpp, S, "#pragma once", 6), (L::C, S, "#pragma once", 4), (L::Cpp, H, "virtual ", 4), (L::Cpp, H, "constexpr ", 8),
    // C#
    (L::Cs, S, "using System", 9), (L::Cs, H, "Console.Write", 9), (L::Cs, S, "namespace ", 3), (L::Cs, H, "static void Main(", 9),
    (L::Cs, H, "{ get; set; }", 9), (L::Cs, H, "string[] args", 5), (L::Java, S, "private String ", 8), (L::Java, S, "public String ", 8), (L::Cs, S, "private string ", 8), (L::Cs, S, "public string ", 6),
    (L::Java, S, "private ", 2), (L::Cs, S, "private ", 2), (L::Java, S, "protected ", 2), (L::Cs, S, "protected ", 2),
    (L::Cs, H, " async Task", 8), (L::Cs, S, "[HttpGet", 6), (L::Cs, S, "[Test]", 5), (L::Cs, S, "[Fact]", 6), (L::Cs, S, "internal ", 5),
    (L::Cs, H, "private readonly ", 9), (L::Cs, S, "public override ", 6), (L::Cs, H, "IEnumerable<", 8), (L::Cs, H, "List<string>", 4),
    (L::Cs, S, "public string ", 3), (L::Cs, S, "public int ", 2), (L::Java, S, "public int ", 2), (L::Cs, H, "nameof(", 8),
    (L::Cs, S, "public async ", 6), (L::Cs, H, " => ", 1), (L::Cs, S, "#region", 8), (L::Cs, H, "string.Format(", 6),
    // Java
    (L::Java, H, "System.out.", 9), (L::Java, H, "public static void main(String", 9), (L::Java, S, "@Override", 6), (L::Java, H, "private final ", 5),
    (L::Java, H, " throws ", 3), (L::Swift, H, " throws ", 2), (L::Java, H, "new ArrayList<", 8), (L::Java, S, "public interface ", 3), (L::Java, H, ".equals(", 4),
    (L::Java, H, "String[] args", 6), (L::Java, S, "private static final ", 8), (L::Java, S, "public static final ", 6), (L::Java, H, " extends ", 1),
    (L::Java, H, " implements ", 3), (L::Java, S, "@Autowired", 9), (L::Java, S, "@Test", 4), (L::Java, H, "HashMap<", 5),
    (L::Java, S, "public void ", 3), (L::Cs, S, "public void ", 3), (L::Java, S, "private void ", 3), (L::Cs, S, "private void ", 3),
    (L::Java, H, "String ", 1), (L::Java, H, "boolean ", 3),
    // Kotlin
    (L::Kt, S, "fun ", 8), (L::Kt, S, "val ", 3), (L::Scala, S, "val ", 3), (L::Kt, S, "data class ", 9), (L::Kt, S, "when (", 5),
    (L::Kt, H, "println(", 1), (L::Scala, H, "println(", 1), (L::Kt, S, "override fun ", 9), (L::Kt, S, "private fun ", 9),
    (L::Kt, S, "suspend fun ", 9), (L::Kt, S, "internal fun ", 9), (L::Kt, S, "companion object", 9), (L::Kt, H, "listOf(", 8),
    (L::Kt, H, "mutableListOf(", 9), (L::Kt, H, "?.let {", 9), (L::Kt, S, "private val ", 6), (L::Kt, S, "lateinit var ", 9),
    (L::Kt, H, ": String", 2), (L::Kt, H, ": Int", 3), (L::Kt, S, "sealed class ", 5), (L::Kt, H, " ?: ", 4), (L::Kt, H, "it.", 1),
    // Go
    (L::Go, S, "func ", 4), (L::Swift, S, "func ", 4), (L::Go, H, ":= ", 4), (L::Go, H, "fmt.", 6), (L::Go, H, "err != nil", 9),
    (L::Go, S, "defer ", 6), (L::Swift, S, "defer ", 3), (L::Zig, S, "defer ", 4), (L::Go, S, "go func", 9), (L::Go, H, "chan ", 5),
    (L::Go, H, "make(", 3), (L::Go, S, "func main() {", 3), (L::Go, H, "[]string", 6), (L::Go, H, "[]byte", 8), (L::Go, H, "map[string]", 9),
    (L::Go, H, " error {", 8), (L::Go, H, "interface{}", 9), (L::Go, S, "return nil", 4), (L::Go, H, "context.Context", 9),
    // Rust
    (L::Rs, S, "fn ", 8), (L::Zig, S, "fn ", 3), (L::Rs, H, ": i32", 6), (L::Zig, H, ": i32", 5), (L::Rb, E, " do", 3), (L::Rb, H, " => ", 2), (L::Rs, H, ": u64", 6), (L::Rs, H, ": String,", 6),
    (L::Rs, H, ": bool,", 4), (L::Rs, H, ": f64", 5), (L::Rs, H, ": i64", 6), (L::Rs, S, "pub fn ", 6), (L::Zig, S, "pub fn ", 5), (L::Rs, H, "let mut ", 9),
    (L::Rs, S, "use std::", 9), (L::Rs, S, "use crate::", 9), (L::Rs, S, "use super::", 9), (L::Rs, S, "impl ", 7), (L::Rs, S, "impl<", 8),
    (L::Rs, H, "println!(", 9), (L::Rs, S, "#[derive(", 9), (L::Rs, S, "#[", 4), (L::Rs, S, "pub struct ", 7), (L::Rs, S, "pub enum ", 7),
    (L::Rs, S, "pub(crate) ", 9), (L::Rs, H, "&str", 6), (L::Rs, H, "&mut ", 7), (L::Rs, H, "Vec<", 6), (L::Rs, H, "Option<", 5),
    (L::Rs, H, "unwrap()", 8), (L::Rs, H, ".iter()", 4), (L::Swift, S, "let ", 1), (L::Rs, H, "if let ", 3),
    (L::Swift, H, "if let ", 3), (L::Rs, S, "trait ", 5), (L::Scala, S, "trait ", 5), (L::Php, S, "trait ", 3), (L::Rs, H, "Result<", 6),
    (L::Rs, H, "Some(", 4), (L::Rs, H, "vec![", 9), (L::Rs, S, "pub mod ", 8), (L::Rs, H, "String::from(", 9), (L::Rs, H, "&self", 8),
    (L::Rs, H, ".clone()", 3), (L::Rs, H, "format!(", 9), (L::Rs, S, "#![", 8), (L::Rs, H, "Ok(())", 9),
    // Swift
    (L::Swift, H, "guard let ", 9), (L::Swift, S, "guard ", 6), (L::Swift, S, "@IBOutlet", 9), (L::Swift, S, "@IBAction", 9),
    (L::Swift, S, "@State ", 9), (L::Swift, S, "@objc ", 9), (L::Swift, H, ": some View", 9), (L::Swift, S, "extension ", 6),
    (L::Dart, S, "extension ", 3), (L::Swift, S, "protocol ", 7), (L::Swift, H, "self?.", 5), (L::Swift, H, " -> Void", 7),
    (L::Swift, H, "DispatchQueue.", 9), (L::Swift, S, "override func ", 9), (L::Swift, S, "private func ", 9), (L::Swift, S, "private var ", 4),
    (L::Swift, H, ": String", 2), (L::Swift, H, ": Int", 2), (L::Swift, H, "[weak self]", 9), (L::Swift, S, "@Published ", 9),
    (L::Swift, H, "print(\"", 1), (L::Swift, S, "struct ", 2), (L::Swift, S, "enum ", 2), (L::Swift, H, " -> ", 1),
    // PHP
    (L::Php, S, "<?php", 9), (L::Php, H, "$this->", 9), (L::Php, S, "echo ", 2), (L::Sh, S, "echo ", 2), (L::Bat, SI, "echo ", 2),
    (L::Php, H, "array(", 4), (L::Php, S, "public function ", 9), (L::Php, S, "private function ", 9), (L::Php, S, "protected function ", 9),
    (L::Php, S, "require_once ", 8), (L::Php, S, "namespace ", 3), (L::Php, H, " as $", 8), (L::Php, H, "$_POST", 9), (L::Php, H, "$_GET", 9),
    (L::Php, H, "isset(", 6), (L::Php, H, "?>", 3),
    // Ruby
    (L::Rb, W, "end", 2), (L::Lua, W, "end", 2), (L::Rb, S, "require '", 5), (L::Rb, S, "require \"", 4), (L::Lua, S, "require \"", 2),
    (L::Rb, S, "require_relative ", 9), (L::Rb, S, "puts ", 6), (L::Rb, S, "attr_accessor ", 9), (L::Rb, S, "attr_reader ", 9),
    (L::Rb, S, "attr_writer ", 9), (L::Rb, H, " do |", 9), (L::Rb, H, "{ |", 6), (L::Rb, S, "module ", 3), (L::Rb, S, "elsif ", 8),
    (L::Perl, S, "elsif ", 6), (L::Rb, H, ".each ", 4), (L::Rb, H, ".each do", 9), (L::Rb, S, "unless ", 5), (L::Perl, S, "unless ", 4),
    (L::Rb, S, "gem '", 8), (L::Rb, H, ".new(", 2), (L::Rb, S, "describe ", 3), (L::Rb, S, "it '", 4), (L::Rb, H, ".nil?", 9),
    (L::Rb, H, "#{", 3),
    // Lua
    (L::Lua, S, "local function ", 9), (L::Lua, S, "elseif ", 4), (L::Php, S, "elseif ", 3), (L::Ps, S, "elseif ", 3), (L::Lua, S, "--[[", 9),
    (L::Lua, S, "-- ", 2), (L::Sql, S, "-- ", 2), (L::Hs, S, "-- ", 2), (L::Lua, H, "~=", 6), (L::Lua, H, " .. ", 4), (L::Lua, H, "pairs(", 8),
    (L::Lua, H, "string.format(", 6), (L::Lua, H, "table.insert(", 9), (L::Lua, S, "until ", 3), (L::Lua, H, " == nil", 5),
    (L::Lua, E, " do", 2), (L::Lua, H, "function(", 2),
    // Shell
    (L::Sh, W, "fi", 8), (L::Sh, W, "done", 6), (L::Sh, W, "esac", 9), (L::Sh, W, "then", 5), (L::Sh, E, "; do", 6), (L::Sh, S, "if [ ", 8),
    (L::Sh, S, "if [[ ", 8), (L::Sh, S, "while [ ", 7), (L::Sh, S, "while read ", 7), (L::Sh, H, "$(", 3), (L::Ps, H, "$(", 2),
    (L::Make, H, "$(", 2), (L::Sh, H, "${", 3), (L::Sh, S, "set -e", 9), (L::Sh, S, "set -x", 9), (L::Sh, S, "set -u", 9),
    (L::Sh, S, "set -o ", 9), (L::Sh, S, "echo \"$", 6), (L::Sh, W, ";;", 6), (L::Sh, S, "sudo ", 5), (L::Sh, S, "apt-get ", 5),
    (L::Sh, S, "apt install", 5), (L::Sh, S, "chmod ", 5), (L::Sh, S, "mkdir -p ", 5), (L::Sh, S, "curl -", 4), (L::Sh, S, "grep -", 4),
    (L::Sh, S, "cd /", 3), (L::Sh, S, "source ", 4), (L::Sh, H, " | grep ", 6), (L::Sh, H, " 2>&1", 6), (L::Bat, H, " 2>&1", 3),
    (L::Sh, H, "/dev/null", 9), (L::Sh, H, "\"$", 3), (L::Ps, H, "\"$", 2), (L::Sh, H, "$1", 4), (L::Sh, H, "$@", 5), (L::Make, H, "$@", 4),
    (L::Sh, H, "$?", 5), (L::Sh, H, " -eq ", 2), (L::Sh, H, " -ne ", 2), (L::Sh, H, " -gt ", 2), (L::Sh, H, " -lt ", 2), (L::Sh, S, "elif [", 9),
    (L::Sh, S, "git ", 2), (L::Sh, S, "npm ", 2), (L::Sh, S, "docker ", 2), (L::Sh, S, "ssh ", 2), (L::Sh, S, "ls -", 3), (L::Sh, S, "rm -", 4),
    (L::Sh, H, " | awk ", 8), (L::Sh, H, " | sed ", 8), (L::Sh, H, " | xargs ", 8), (L::Sh, S, "systemctl ", 5), (L::Sh, S, "pip install ", 3),
    (L::Sh, H, " && ", 1), (L::Sh, S, "exit ", 2),
    // PowerShell
    (L::Ps, SI, "param(", 6), (L::Ps, H, "$_", 6), (L::Perl, H, "$_", 4), (L::Ps, HI, " -eq ", 5), (L::Ps, HI, " -ne ", 5), (L::Ps, HI, " -and ", 6),
    (L::Ps, HI, " -or ", 6), (L::Ps, HI, " -not ", 6), (L::Ps, HI, " -like ", 8), (L::Ps, HI, " -match ", 8), (L::Ps, HI, " -gt ", 5),
    (L::Ps, HI, " -lt ", 5), (L::Ps, HI, "$env:", 9), (L::Ps, HI, "$true", 8), (L::Ps, HI, "$false", 8), (L::Ps, HI, "$null", 8),
    (L::Ps, HI, "[string]$", 9), (L::Ps, HI, "[int]$", 9), (L::Ps, HI, "[switch]$", 9), (L::Ps, HI, "$PSScriptRoot", 9),
    (L::Ps, HI, "$PSVersionTable", 9), (L::Ps, H, "$args", 4), (L::Ps, SI, "foreach ($", 8), (L::Php, S, "foreach ($", 5), (L::Ps, H, "@{", 3),
    (L::Ps, HI, "-ErrorAction", 9), (L::Ps, HI, "[CmdletBinding(", 9), (L::Ps, HI, "[Parameter(", 9), (L::Ps, HI, "| %", 4),
    (L::Ps, HI, "-ForegroundColor", 9), (L::Ps, HI, "-Path ", 5), (L::Ps, HI, "-Recurse", 8), (L::Ps, HI, "-Force", 4),
    // Batch files
    (L::Bat, SI, "rem ", 3), (L::Bat, SI, "goto ", 5), (L::Bat, SI, "if exist ", 8), (L::Bat, SI, "if not exist ", 8),
    (L::Bat, SI, "if errorlevel ", 9), (L::Bat, SI, "if not errorlevel ", 9), (L::Bat, SI, "if \"%", 8), (L::Bat, SI, "if /i ", 8),
    (L::Bat, SI, "echo.", 6), (L::Bat, WI, "pause", 5), (L::Bat, SI, "setlocal", 9), (L::Bat, SI, "endlocal", 9), (L::Bat, SI, "call :", 8),
    (L::Bat, SI, "for %%", 9), (L::Bat, SI, "for /f ", 9), (L::Bat, SI, "exit /b", 9), (L::Bat, SI, "@echo ", 6), (L::Bat, SI, "start \"\"", 6),
    (L::Bat, HI, "%~dp0", 9), (L::Bat, SI, "cd /d ", 9), (L::Bat, SI, "del /", 5), (L::Bat, SI, "copy /", 5), (L::Bat, SI, "xcopy ", 5),
    (L::Bat, SI, "robocopy ", 5), (L::Bat, H, "%%", 3), (L::Bat, SI, "title ", 3), (L::Bat, SI, "timeout /t", 9), (L::Bat, SI, "taskkill ", 6),
    (L::Bat, SI, "set /p ", 9), (L::Bat, SI, "set /a ", 9), (L::Bat, SI, "::", 2), (L::Bat, HI, " >nul", 9), (L::Bat, SI, "reg add ", 8),
    // SQL: written in capitals it is unmistakable; in small letters it has to add up
    (L::Sql, S, "SELECT ", 8), (L::Sql, S, "INSERT INTO ", 9), (L::Sql, S, "UPDATE ", 6), (L::Sql, S, "DELETE FROM ", 9), (L::Sql, S, "CREATE ", 6),
    (L::Sql, S, "ALTER TABLE ", 9), (L::Sql, S, "DROP ", 5), (L::Sql, S, "FROM ", 2), (L::Docker, S, "FROM ", 4), (L::Sql, S, "WHERE ", 3),
    (L::Sql, S, "WITH ", 2), (L::Sql, S, "GRANT ", 6), (L::Sql, S, "BEGIN", 3), (L::Sql, S, "COMMIT", 4),
    (L::Sql, SI, "select ", 3), (L::Sql, SI, "from ", 2), (L::Sql, SI, "where ", 2), (L::Sql, SI, "insert into ", 6), (L::Sql, SI, "create table ", 8),
    (L::Sql, SI, "delete from ", 6), (L::Sql, SI, "alter table ", 8), (L::Sql, SI, "drop table ", 8), (L::Sql, SI, "group by ", 5),
    (L::Sql, SI, "order by ", 5), (L::Sql, SI, "inner join ", 6), (L::Sql, SI, "left join ", 6), (L::Sql, SI, "join ", 3), (L::Sql, HI, " from ", 3),
    (L::Sql, HI, " where ", 2), (L::Sql, HI, "select *", 6), (L::Sql, SI, "values ", 3), (L::Sql, HI, " join ", 2), (L::Sql, HI, " group by ", 5),
    (L::Sql, HI, " order by ", 5), (L::Sql, HI, "primary key", 8), (L::Sql, HI, " varchar(", 9), (L::Sql, HI, "not null", 5),
    (L::Sql, HI, "count(*)", 8), (L::Sql, HI, " left join ", 6), (L::Sql, HI, " inner join ", 6), (L::Sql, HI, " limit ", 2),
    (L::Sql, SI, "create index ", 8), (L::Sql, SI, "create view ", 8), (L::Sql, SI, "create or replace ", 8), (L::Sql, SI, "union all", 8),
    // HTML (and XML: see `tag_line`)
    (L::Html, SI, "<div", 5), (L::Html, SI, "<span", 5), (L::Html, SI, "<p>", 5), (L::Html, SI, "<a href", 6), (L::Html, SI, "<script", 6),
    (L::Html, SI, "<style", 6), (L::Html, SI, "<head", 6), (L::Html, SI, "<body", 6), (L::Html, SI, "<ul", 5), (L::Html, SI, "<li", 5),
    (L::Html, SI, "<h1", 5), (L::Html, SI, "<h2", 5), (L::Html, SI, "<table", 5), (L::Html, SI, "<img ", 5), (L::Html, SI, "<link ", 6),
    (L::Html, SI, "<meta ", 6), (L::Html, SI, "<br", 4), (L::Html, SI, "<form", 5), (L::Html, SI, "<input", 5), (L::Html, SI, "<button", 5),
    (L::Html, SI, "<svg", 6), (L::Html, SI, "<title>", 6), (L::Html, SI, "<section", 5), (L::Html, SI, "<nav", 5), (L::Html, SI, "<footer", 5),
    // CSS (and see `css_rule`)
    (L::Css, S, "@media ", 7), (L::Css, S, "@import url", 6), (L::Css, H, "!important", 6), (L::Css, S, "@keyframes ", 9),
    (L::Css, S, "@font-face", 9), (L::Css, S, ":root {", 9), (L::Css, S, "body {", 5), (L::Css, S, "html {", 5), (L::Css, E, "px;", 3),
    (L::Css, E, "rem;", 3), (L::Css, S, "margin: ", 3), (L::Css, S, "padding: ", 3), (L::Css, S, "display: ", 4), (L::Css, S, "color: ", 2),
    (L::Css, S, "background", 2), (L::Css, S, "font-size: ", 4), (L::Css, S, "font-family: ", 4), (L::Css, H, ":hover", 5),
    (L::Css, S, "* {", 6), (L::Css, H, "var(--", 8), (L::Css, S, "--", 1),
    // YAML (and see the count of keys after the loop)
    (L::Yaml, S, "apiVersion: ", 9), (L::Yaml, S, "runs-on: ", 9), (L::Yaml, W, "jobs:", 4), (L::Yaml, W, "steps:", 4), (L::Yaml, W, "services:", 4),
    (L::Yaml, W, "metadata:", 4), (L::Yaml, W, "spec:", 4), (L::Yaml, S, "- name: ", 5), (L::Yaml, S, "image: ", 3), (L::Yaml, S, "uses: ", 5),
    (L::Yaml, W, "---", 2), (L::Yaml, W, "volumes:", 4), (L::Yaml, W, "ports:", 4), (L::Yaml, W, "environment:", 4), (L::Yaml, W, "dependencies:", 3),
    (L::Yaml, S, "version: ", 2), (L::Yaml, S, "name: ", 1), (L::Yaml, W, "on:", 3),
    // Markdown (and see `# `)
    (L::Md, S, "## ", 8), (L::Md, S, "### ", 6), (L::Md, S, "#### ", 6), (L::Md, S, "- [ ] ", 8), (L::Md, S, "- [x] ", 8), (L::Md, S, "```", 6),
    (L::Md, H, "](http", 8), (L::Md, H, "](", 3), (L::Md, S, "> ", 3), (L::Md, S, "* ", 1), (L::Md, S, "- ", 1), (L::Md, S, "+ ", 1),
    (L::Md, S, "1. ", 2), (L::Md, S, "2. ", 2), (L::Md, H, "|---", 8), (L::Md, H, "| ---", 8), (L::Md, H, "|:--", 8), (L::Md, S, "![", 8),
    // Dockerfiles
    (L::Docker, S, "RUN ", 5), (L::Docker, S, "COPY ", 4), (L::Docker, S, "WORKDIR ", 8), (L::Docker, S, "ENTRYPOINT ", 8), (L::Docker, S, "EXPOSE ", 8),
    (L::Docker, S, "CMD [", 8), (L::Docker, S, "CMD ", 3), (L::Docker, S, "ENV ", 3), (L::Docker, S, "ARG ", 3), (L::Docker, S, "ADD ", 2),
    (L::Docker, S, "LABEL ", 3), (L::Docker, S, "HEALTHCHECK ", 8), (L::Docker, S, "VOLUME ", 4), (L::Docker, S, "USER ", 3),
    // Makefiles (and see `target`)
    (L::Make, S, ".PHONY:", 9), (L::Make, H, "$<", 6), (L::Make, H, "$(MAKE)", 9), (L::Make, S, "CFLAGS", 8), (L::Make, S, "LDFLAGS", 8),
    (L::Make, S, "CC = ", 8), (L::Make, S, "CC=", 8), (L::Make, H, " := ", 3), (L::Make, H, " ?= ", 8), (L::Make, S, "ifeq (", 8), (L::Make, S, "ifneq (", 8),
    (L::Make, W, "endif", 5), (L::Make, H, "$(CC)", 9), (L::Make, H, "$^", 6),
    // CMake
    (L::Cmake, SI, "cmake_minimum_required(", 9), (L::Cmake, SI, "project(", 4), (L::Cmake, SI, "add_executable(", 9), (L::Cmake, SI, "add_library(", 9),
    (L::Cmake, SI, "target_link_libraries(", 9), (L::Cmake, SI, "target_include_directories(", 9), (L::Cmake, SI, "find_package(", 9),
    (L::Cmake, SI, "add_subdirectory(", 9), (L::Cmake, SI, "set(CMAKE_", 9), (L::Cmake, SI, "endif()", 8), (L::Cmake, SI, "endforeach()", 9),
    (L::Cmake, SI, "message(STATUS", 9), (L::Cmake, SI, "include_directories(", 9), (L::Cmake, SI, "set(", 2), (L::Cmake, SI, "install(TARGETS", 9),
    (L::Cmake, SI, "elseif(", 5), (L::Cmake, SI, "option(", 4), (L::Cmake, SI, "endfunction()", 9), (L::Cmake, SI, "endmacro()", 9),
    // Perl
    (L::Perl, S, "use strict", 9), (L::Perl, S, "use warnings", 9), (L::Perl, S, "my $", 7), (L::Perl, S, "my @", 8), (L::Perl, S, "my %", 8),
    (L::Perl, S, "my (", 8), (L::Perl, H, "=~ ", 4), (L::Rb, H, "=~ ", 3), (L::Sh, H, "=~ ", 2), (L::Perl, H, "@ARGV", 9), (L::Perl, H, "<STDIN>", 9),
    (L::Perl, S, "foreach my ", 9), (L::Perl, H, "->{", 6), (L::Perl, H, "qw(", 8), (L::Perl, W, "1;", 6), (L::Perl, H, "chomp", 8),
    (L::Perl, H, "scalar(", 5), (L::Perl, H, "die \"", 8), (L::Perl, S, "print \"", 2),
    // Dart
    (L::Dart, S, "void main() {", 2), (L::Dart, H, "Widget build(", 9), (L::Dart, S, "@override", 8), (L::Dart, H, "StatelessWidget", 9),
    (L::Dart, H, "StatefulWidget", 9), (L::Dart, H, "BuildContext", 9), (L::Dart, S, "final ", 2), (L::Java, S, "final ", 1), (L::Dart, H, "setState(", 5),
    (L::Dart, H, "Future<", 5), (L::Dart, S, "late ", 6), (L::Dart, H, "runApp(", 9), (L::Dart, H, "print('", 2), (L::Dart, H, "const EdgeInsets", 9),
    // Scala
    (L::Scala, S, "case class ", 9), (L::Scala, H, " match {", 7), (L::Scala, S, "sealed trait ", 9), (L::Scala, S, "implicit ", 9),
    (L::Scala, H, "Option[", 6), (L::Scala, H, "List[", 6), (L::Scala, H, "Seq[", 6), (L::Scala, H, "Map[", 6), (L::Scala, H, " <- ", 3),
    (L::Hs, H, " <- ", 3), (L::R, H, " <- ", 4), (L::Go, H, " <- ", 2), (L::Scala, S, "case object ", 9), (L::Scala, H, " extends App", 9),
    (L::Scala, H, ": Unit", 6), (L::Kt, H, ": Unit", 4),
    // Haskell
    (L::Hs, S, "instance ", 6), (L::Hs, S, "main = do", 9), (L::Hs, S, "main :: IO ()", 9), (L::Hs, S, "newtype ", 8), (L::Hs, S, "{-# LANGUAGE", 9),
    (L::Hs, W, "where", 3), (L::Hs, S, "data ", 2), (L::Hs, H, " deriving ", 8), (L::Hs, H, "putStrLn ", 9), (L::Hs, H, " <$> ", 8),
    // R
    (L::R, S, "library(", 7), (L::R, H, "<- function(", 9), (L::R, H, "%>%", 9), (L::R, H, "data.frame(", 8), (L::R, H, "ggplot(", 9),
    (L::R, S, "install.packages(", 9), (L::R, H, "read.csv(", 8), (L::R, S, "setwd(", 9), (L::R, H, "paste0(", 8), (L::R, H, "paste(", 4),
    (L::R, H, "nrow(", 5), (L::R, H, "is.na(", 8), (L::R, H, " <- c(", 9), (L::R, H, "TRUE", 1), (L::R, H, "FALSE", 1),
    // Zig
    (L::Zig, H, "@import(\"", 9), (L::Zig, S, "const std = ", 9), (L::Zig, H, "comptime ", 9), (L::Zig, H, "!void", 9), (L::Zig, H, "std.debug.print(", 9),
    (L::Zig, S, "test \"", 6), (L::Zig, H, "@intCast(", 9), (L::Zig, H, "@as(", 9), (L::Zig, H, "allocator", 2), (L::Zig, H, "try ", 1),
    // Solidity
    (L::Sol, S, "pragma solidity", 9), (L::Sol, H, "msg.sender", 9), (L::Sol, H, "uint256", 7), (L::Sol, H, "address payable", 9), (L::Sol, H, "mapping(", 8),
    (L::Sol, S, "// SPDX-License-Identifier", 9), (L::Sol, H, " external ", 3), (L::Sol, H, " public view ", 9), (L::Sol, H, " returns (", 3), (L::Sol, S, "abstract contract ", 9),
    (L::Sol, H, " memory ", 6), (L::Sol, H, " calldata ", 9), (L::Sol, H, "bytes32", 7), (L::Sol, H, ".sol\";", 9),
    (L::Sol, S, "event ", 4), (L::Sol, S, "modifier ", 5), (L::Sol, S, "emit ", 5), (L::Sol, H, "require(", 2),
    // Protocol Buffers
    (L::Proto, S, "syntax = \"proto", 9), (L::Proto, S, "repeated ", 8), (L::Proto, S, "rpc ", 8), (L::Proto, S, "option java_package", 9),
    (L::Proto, S, "option go_package", 9), (L::Proto, S, "oneof ", 9),
    // Terraform
    (L::Tf, S, "resource \"", 9), (L::Tf, S, "variable \"", 9), (L::Tf, S, "provider \"", 9), (L::Tf, S, "module \"", 9), (L::Tf, S, "output \"", 9),
    (L::Tf, S, "data \"", 9), (L::Tf, S, "terraform {", 9), (L::Tf, S, "locals {", 9), (L::Tf, H, "var.", 4), (L::Tf, H, "aws_", 3),
    (L::Tf, S, "source = \"", 5), (L::Tf, S, "source  = \"", 6),
    // GraphQL
    (L::Gql, W, "query {", 8), (L::Gql, W, "mutation {", 8), (L::Gql, S, "schema {", 9), (L::Gql, S, "scalar ", 8), (L::Gql, H, "!]", 4),
    (L::Gql, H, ": ID", 5), (L::Gql, H, ": String", 3), (L::Gql, S, "extend type ", 9), (L::Gql, S, "directive @", 9), (L::Gql, H, ": Int!", 8),
    (L::Gql, H, ": String!", 8), (L::Gql, H, ": Boolean", 4),
    // Objective-C
    (L::Objc, S, "#import <", 9), (L::Objc, S, "#import \"", 9), (L::Objc, S, "@interface ", 9), (L::Objc, S, "@implementation ", 9),
    (L::Objc, S, "@property ", 9), (L::Objc, W, "@end", 9), (L::Objc, S, "@protocol ", 9), (L::Objc, H, "NSString", 9), (L::Objc, H, "NSArray", 9),
    (L::Objc, H, "NSLog(", 9), (L::Objc, H, " alloc]", 9), (L::Objc, S, "- (", 4), (L::Objc, S, "+ (", 4), (L::Objc, H, "@\"", 5),
    (L::Objc, H, "@selector(", 9), (L::Objc, H, "YES;", 4),
    // Groovy and Gradle
    (L::Groovy, S, "apply plugin:", 9), (L::Groovy, S, "plugins {", 7), (L::Groovy, S, "dependencies {", 7), (L::Groovy, S, "implementation '", 8),
    (L::Groovy, S, "implementation \"", 8), (L::Groovy, S, "testImplementation ", 8), (L::Groovy, S, "compile '", 8), (L::Groovy, S, "android {", 8),
    (L::Groovy, S, "repositories {", 8), (L::Groovy, H, "mavenCentral()", 9), (L::Groovy, S, "println ", 5), (L::Groovy, S, "pipeline {", 8),
    (L::Groovy, S, "stage('", 8), (L::Groovy, S, "task ", 4), (L::Groovy, H, ".each {", 6), (L::Groovy, S, "node {", 5),
    // Shaders
    (L::Glsl, S, "#version ", 8), (L::Glsl, H, "gl_Position", 9), (L::Glsl, H, "gl_FragColor", 9), (L::Glsl, H, "gl_FragCoord", 9), (L::Glsl, S, "uniform ", 7),
    (L::Glsl, S, "varying ", 8), (L::Glsl, S, "attribute ", 5), (L::Glsl, H, "vec2 ", 4), (L::Glsl, H, "vec3 ", 4), (L::Glsl, H, "vec4 ", 4),
    (L::Glsl, H, "mat4 ", 4), (L::Glsl, S, "precision mediump", 9), (L::Glsl, S, "precision highp", 9), (L::Glsl, S, "layout(", 8),
    (L::Glsl, S, "layout (", 8), (L::Glsl, H, "sampler2D", 9), (L::Glsl, S, "in vec", 8), (L::Glsl, S, "out vec", 8), (L::Glsl, H, "texture2D(", 9),
    (L::Glsl, H, "float4 ", 5), (L::Glsl, H, "float3 ", 5), (L::Glsl, H, "SV_Target", 9), (L::Glsl, H, "SV_POSITION", 9), (L::Glsl, S, "void main()", 3),
    (L::C, S, "void main()", 2), (L::Cpp, S, "void main()", 2),
    // more of Swift
    (L::Swift, S, "final class ", 4), (L::Java, S, "final class ", 2), (L::Swift, H, " func ", 4), (L::Swift, S, "public func ", 8),
    (L::Swift, H, "XCTAssert", 9), (L::Swift, S, "@testable import", 9), (L::Swift, S, "public struct ", 3), (L::Swift, S, "init(", 6),
    (L::Swift, S, "case .", 6), (L::Swift, H, "try await ", 5), (L::Swift, S, "fileprivate ", 9), (L::Swift, S, "static func ", 8),
    (L::Swift, S, "public var ", 3), (L::Swift, S, "public init(", 9), (L::Swift, S, "deinit", 8), (L::Swift, S, "public let ", 6),
    (L::Swift, S, "static let ", 6), (L::Swift, S, "internal func ", 9), (L::Swift, S, "public extension ", 9), (L::Swift, S, "#if os(", 9),
    (L::Swift, S, "mutating func ", 9), (L::Swift, S, "public protocol ", 9), (L::Swift, S, "public enum ", 3), (L::Swift, S, "typealias ", 6),
    (L::Kt, S, "typealias ", 4), (L::Swift, S, "public final class ", 6), (L::Swift, S, "open class ", 5), (L::Kt, S, "open class ", 5),
    // more of CMake
    (L::Cmake, SI, "endif(", 8), (L::Cmake, SI, "else()", 8), (L::Cmake, SI, "foreach(", 3), (L::Cmake, SI, "include(", 4), (L::Cmake, SI, "macro(", 6),
    (L::Cmake, SI, "string(", 3), (L::Cmake, SI, "list(APPEND", 9), (L::Cmake, SI, "message(", 4), (L::Cmake, SI, "unset(", 6), (L::Cmake, SI, "return()", 5),
    (L::Cmake, SI, "if(NOT ", 8), (L::Cmake, SI, "if (NOT ", 8), (L::Cmake, H, "${CMAKE_", 9), (L::Cmake, SI, "mark_as_advanced(", 9),
    (L::Cmake, SI, "cmake_policy(", 9), (L::Cmake, SI, "get_filename_component(", 9), (L::Cmake, SI, "file(", 3), (L::Cmake, SI, "target_", 4),
    (L::Cmake, SI, "endwhile()", 9), (L::Cmake, SI, "find_program(", 9), (L::Cmake, SI, "find_library(", 9), (L::Cmake, SI, "find_path(", 9),
    (L::Cmake, SI, "execute_process(", 9), (L::Cmake, SI, "configure_file(", 9), (L::Cmake, SI, "add_custom_command(", 9),
    (L::Cmake, SI, "add_custom_target(", 9), (L::Cmake, SI, "add_definitions(", 9), (L::Cmake, SI, "add_test(", 6), (L::Cmake, SI, "enable_testing()", 9),
    (L::Cmake, SI, "set_property(", 9), (L::Cmake, SI, "set_target_properties(", 9), (L::Cmake, SI, "include_guard(", 9), (L::Cmake, SI, "if(", 2),
    (L::Cmake, SI, "function(", 2), (L::Cmake, H, " STREQUAL ", 9), (L::Cmake, H, " MATCHES ", 6), (L::Cmake, SI, "__", 1),
    // more of Scala
    (L::Scala, H, " implicit ", 6), (L::Scala, S, "private[", 9), (L::Scala, H, "[F[_]", 9), (L::Scala, H, ": F[", 6), (L::Scala, S, "override def ", 9),
    (L::Scala, S, "private def ", 6), (L::Groovy, S, "private def ", 4), (L::Scala, S, "final def ", 8), (L::Scala, S, "lazy val ", 9),
    (L::Scala, S, "abstract class ", 2), (L::Scala, E, "._", 8), (L::Scala, H, "[A]", 3), (L::Scala, H, "[A, B]", 6), (L::Scala, S, "final class ", 1),
    (L::Scala, S, "sealed abstract class ", 9), (L::Scala, S, "protected def ", 8), (L::Scala, S, "package object ", 9),
    // more of Zig
    (L::Zig, H, "= struct {", 9), (L::Zig, H, "@This()", 9), (L::Zig, H, "@TypeOf(", 9), (L::Zig, S, "pub const ", 4), (L::Rs, S, "pub const ", 6),
    (L::Zig, H, "orelse ", 9), (L::Zig, H, "anytype", 9), (L::Zig, H, "[]const u8", 9), (L::Zig, S, "//! ", 4), (L::Rs, S, "//! ", 6),
    (L::Zig, H, ": usize", 3), (L::Rs, H, ": usize", 3), (L::Zig, H, ": u8", 3), (L::Rs, H, ": u8", 3), (L::Zig, H, " catch ", 3),
    // more of Rust
    (L::Rs, S, "pub type ", 7), (L::Rs, S, "pub use ", 8), (L::Rs, S, "pub static ", 6), (L::Rs, H, ": u32", 4), (L::Rs, H, ": i32", 4),
    (L::Rs, H, "c_int", 5), (L::Rs, S, "extern \"C\"", 8), (L::Cpp, S, "extern \"C\"", 4), (L::Rs, S, "pub ", 3), (L::Zig, S, "pub ", 2),
    (L::Rs, S, "unsafe ", 6), (L::Rs, S, "macro_rules! ", 9), (L::Rs, H, "::new(", 3), (L::Rs, S, "#[cfg(", 9), (L::Rs, S, "#[test]", 9),
    (L::Rs, S, "mod ", 3), (L::Rs, S, "const ", 1), (L::Rs, S, "static ", 1), (L::Rs, H, "-> Self", 9), (L::Rs, H, "assert_eq!(", 9),
    (L::Rs, S, "enum ", 2), (L::Rs, S, "struct ", 2), (L::Rs, H, "<'a>", 9), (L::Rs, H, "&'static ", 9), (L::Rs, H, "dyn ", 4),
    // more of PowerShell
    (L::Ps, HI, "$PSCmdlet", 9), (L::Ps, SI, "Describe \"", 5), (L::Ps, SI, "Describe '", 5), (L::Ps, SI, "It \"", 5), (L::Ps, SI, "It '", 5),
    (L::Ps, SI, "Context \"", 5), (L::Ps, HI, " | Should ", 9), (L::Ps, S, "<#", 8), (L::Ps, SI, ".SYNOPSIS", 9), (L::Ps, HI, "$script:", 9),
    (L::Ps, HI, "$global:", 9), (L::Ps, SI, "param (", 6), (L::Ps, SI, "begin {", 5), (L::Ps, SI, "process {", 6), (L::Ps, HI, "[void]", 6),
    (L::Ps, HI, "::new(", 2), (L::Ps, HI, "$($", 6), (L::Ps, SI, "try {", 1), (L::Ps, SI, "} catch {", 1), (L::Ps, HI, "-eq $", 9),
    // more of Groovy (and Spock)
    (L::Groovy, S, "def \"", 9), (L::Groovy, S, "def '", 9), (L::Groovy, W, "given:", 6), (L::Groovy, W, "when:", 6), (L::Groovy, W, "then:", 6),
    (L::Groovy, W, "expect:", 6), (L::Groovy, W, "where:", 6), (L::Groovy, W, "setup:", 5), (L::Groovy, W, "cleanup:", 5),
    (L::Groovy, H, " extends Specification", 9), (L::Groovy, S, "import spock.", 9), (L::Groovy, S, "import groovy.", 9), (L::Groovy, S, "@Issue(", 6),
    (L::Groovy, S, "@Unroll", 8), (L::Groovy, H, " as List", 5), (L::Groovy, H, "assert ", 2),
    // more of Perl, Lua, Go
    (L::Perl, S, "use ", 1), (L::Perl, S, "sub ", 3), (L::Perl, H, " = shift;", 9), (L::Perl, H, "$self->", 9), (L::Perl, S, "=head1", 9),
    (L::Perl, S, "=cut", 8), (L::Perl, S, "=pod", 9), (L::Perl, S, "=item", 8), (L::Perl, S, "__END__", 6), (L::Perl, H, " eq ", 3), (L::Perl, H, " ne ", 3),
    (L::Perl, H, "@_", 8), (L::Perl, S, "our $", 9), (L::Perl, S, "our @", 9), (L::Perl, S, "require ", 1), (L::Perl, S, "local $", 8),
    (L::Perl, H, "$#", 5), (L::Perl, S, "BEGIN {", 8), (L::Perl, H, "} elsif (", 9), (L::Perl, S, "printf(", 1), (L::Perl, H, "defined ", 4),
    (L::Perl, S, "die ", 5), (L::Perl, H, " or die", 9), (L::Perl, H, "open(", 3), (L::Perl, S, "while (<", 9), (L::Perl, H, "@{", 4), (L::Perl, H, "%{", 4),
    (L::Lua, H, " = function(", 6), (L::Lua, S, "local ", 2), (L::Lua, H, " then", 1),
    (L::Lua, H, "setmetatable(", 9), (L::Lua, H, ":gsub(", 9), (L::Lua, H, "ipairs(", 9), (L::Lua, H, "tostring(", 5), (L::Lua, H, "\tend", 0),
    (L::Go, S, "type ", 1), (L::Go, S, "var ", 1), (L::Go, S, "const (", 9), (L::Go, S, "var (", 9), (L::Go, H, "func(", 3), (L::Go, H, " string", 1),
    (L::Go, H, "t *testing.T", 9), (L::Go, S, "//go:", 9), (L::Go, H, " int64", 2), (L::Go, H, " uint", 2),
    (L::Go, H, "errors.New(", 9), (L::Go, S, "package ", 1),
    // more of R, YAML, Dart
    (L::R, H, " <- ", 1), (L::R, S, "#' ", 9), (L::R, H, "function(x", 3), (L::R, H, "stopifnot(", 9), (L::R, H, "seq_along(", 9), (L::R, H, "NULL", 1),
    (L::R, H, "if (is.", 6), (L::R, H, "length(", 2), (L::R, H, "names(", 4), (L::R, H, "test_that(", 9), (L::R, H, "expect_equal(", 9),
    (L::Dart, S, "part of ", 9), (L::Dart, S, "part '", 9), (L::Dart, S, "library ", 2), (L::Dart, H, "?? ", 2), (L::Dart, S, "export '", 9),
    (L::Dart, S, "typedef ", 2), (L::Dart, S, "abstract class ", 2), (L::Dart, S, "factory ", 9), (L::Dart, H, "required this.", 9),
    (L::Dart, H, " async {", 6), (L::Dart, H, "@Deprecated(", 4), (L::Dart, H, "String? ", 5), (L::Dart, H, "int? ", 5), (L::Dart, S, "mixin ", 8),
    // what this program has no colours for
    (L::Other, S, "% ", 4), (L::Other, S, "%% ", 6), (L::Other, S, "function [", 9), (L::Other, W, "end;", 4), (L::Other, H, "fprintf(", 5),
    (L::Other, S, "\\documentclass", 9), (L::Other, S, "\\begin{", 9), (L::Other, S, "\\section{", 9), (L::Other, S, "\\usepackage", 9),
    (L::Other, S, "(defun ", 9), (L::Other, S, "(define ", 9), (L::Other, S, "(ns ", 9), (L::Other, S, "(def ", 9), (L::Other, S, "(defn ", 9),
    (L::Other, S, "-module(", 9), (L::Other, S, "-export(", 9), (L::Other, SI, "Dim ", 8), (L::Other, SI, "End Sub", 9), (L::Other, SI, "End Function", 9),
    (L::Other, SI, "Sub ", 5), (L::Other, S, "proc ", 6), (L::Other, S, "diff --git ", 9), (L::Other, S, "@@ -", 9), (L::Other, S, "+++ ", 8),
    (L::Other, S, "--- a/", 9), (L::Other, SI, "program ", 5), (L::Other, SI, "begin", 2), (L::Other, S, "defmodule ", 9), (L::Other, S, "open System", 9),
    (L::Other, S, "let rec ", 9), (L::Other, S, "(* ", 6), (L::Other, SI, "procedure ", 6), (L::Other, S, "section .", 8), (L::Other, S, "global _", 8),
    (L::Other, S, "using Pkg", 9), (L::Other, S, "julia> ", 9), (L::Other, S, ">>> ", 6), (L::Other, S, "$ ", 3), (L::Other, S, "PS C:\\", 9),
    (L::Other, S, "C:\\", 3), (L::Other, S, "Traceback (most recent call last)", 9), (L::Other, S, "at ", 2), (L::Other, S, "BEGIN:VCALENDAR", 9),
    (L::Other, S, "-----BEGIN ", 9), (L::Other, S, "From: ", 5), (L::Other, S, "Subject: ", 6), (L::Other, S, "To: ", 4),
    (L::Other, S, "classdef ", 9), (L::Other, S, "endfunction", 6),
];

/// Rules that need more than one look at a line each count under a number of their own.
const CUSTOM: usize = 64;
const SLOTS: usize = TABLE.len() + CUSTOM;

/// Languages where a line that starts with `#` is a comment (so `# words` there is no heading).
const HASH: [L; 11] = [L::Py, L::Sh, L::Rb, L::Yaml, L::Ps, L::R, L::Perl, L::Make, L::Docker, L::Cmake, L::Tf];

/// Two languages that share most of what they write: evidence for both is evidence for the first.
const FAMILY: [(L, L); 4] = [(L::C, L::Cpp), (L::C, L::Objc), (L::C, L::Glsl), (L::Java, L::Cs)];

// ---- characters -----------------------------------------------------------------------------------------

fn low(c: u16) -> u16 {
    if (0x41..=0x5A).contains(&c) { c + 32 } else { c }
}
fn alpha(c: u16) -> bool {
    matches!(c, 0x41..=0x5A | 0x61..=0x7A)
}
fn digit(c: u16) -> bool {
    (0x30..=0x39).contains(&c)
}
fn word(c: u16) -> bool {
    alpha(c) || digit(c) || c == 0x5F
}
fn blank(c: u16) -> bool {
    c == 0x20 || c == 0x09
}
fn ch(l: &[u16], i: usize) -> u16 {
    l.get(i).copied().unwrap_or(0)
}
fn at(l: &[u16], i: usize, p: &str, nc: bool) -> bool {
    let p = p.as_bytes();
    i + p.len() <= l.len() && p.iter().enumerate().all(|(k, &b)| if nc { low(l[i + k]) == low(b as u16) } else { l[i + k] == b as u16 })
}
/// Starts with `p`; when `p` ends in a letter, the word ends there.
fn st_(l: &[u16], p: &str, nc: bool) -> bool {
    at(l, 0, p, nc) && !(p.as_bytes().last().is_some_and(|&b| word(b as u16)) && word(ch(l, p.len())))
}
fn st(l: &[u16], p: &str) -> bool {
    st_(l, p, false)
}
fn en(l: &[u16], p: &str) -> bool {
    l.len() >= p.len() && at(l, l.len() - p.len(), p, false)
}
fn has_(l: &[u16], p: &str, nc: bool) -> bool {
    let n = p.len();
    n <= l.len() && (0..=l.len() - n).any(|i| at(l, i, p, nc))
}
fn has(l: &[u16], p: &str) -> bool {
    has_(l, p, false)
}
fn is(l: &[u16], p: &str) -> bool {
    l.len() == p.len() && at(l, 0, p, false)
}
/// Which of the characters below 128 a line has (so that most signals are ruled out in one step).
fn mask(l: &[u16]) -> u128 {
    l.iter().fold(0u128, |m, &c| if c < 128 { m | (1u128 << c) } else { m })
}
fn in_mask(m: u128, b: u8, nc: bool) -> bool {
    let bit = |b: u8| m & (1u128 << (b & 127)) != 0;
    bit(b) || (nc && (bit(b.to_ascii_lowercase()) || bit(b.to_ascii_uppercase())))
}

/// The lines of `s`: (the line without its indent and trailing blank, how wide the indent is, does
/// the indent have a tab).
fn lines(s: &[u16]) -> impl Iterator<Item = (&[u16], usize, bool)> {
    s.split(|&c| c == 0x0A).take(MAX_LINES).map(|l| {
        let l = l.strip_suffix(&[0x0D]).unwrap_or(l);
        let a = l.iter().position(|&c| !blank(c)).unwrap_or(l.len());
        let b = l.iter().rposition(|&c| !blank(c)).map_or(a, |k| k + 1);
        let body = &l[a..b];
        (&body[..body.len().min(LINE)], a, l[..a].contains(&0x09))
    })
}

// ---- what a text says about itself ----------------------------------------------------------------------

/// The program a `#!` line names.
fn shebang(first: &[u16]) -> Lang {
    // the last word of the path, and after `env` the word that follows; digits and dots don't count
    let runs = |w: &str| {
        first.split(|&c| c == 0x2F || blank(c)).any(|x| {
            let e = x.iter().rposition(|&c| !(digit(c) || c == 0x2E)).map_or(0, |k| k + 1);
            is(&x[..e], w)
        })
    };
    if runs("python") || runs("pypy") {
        Lang::Python
    } else if runs("sh") || runs("bash") || runs("zsh") || runs("ksh") || runs("dash") || runs("ash") {
        code("Shell")
    } else if runs("ruby") {
        code("Ruby")
    } else if runs("lua") || runs("luajit") {
        code("Lua")
    } else if runs("perl") {
        code("Perl")
    } else if runs("node") || runs("deno") || runs("bun") {
        Lang::Js
    } else if runs("pwsh") || runs("powershell") {
        Lang::PowerShell
    } else if runs("php") {
        code("PHP")
    } else {
        Lang::Plain
    }
}

/// A line that opens with a date and a time: `2024-05-01 12:30:45` or `[2024-05-01T12:30:45`.
fn stamped(l: &[u16]) -> bool {
    let l = l.strip_prefix(&[0x5B]).unwrap_or(l);
    l.len() >= 19
        && l[..4].iter().all(|&c| digit(c))
        && l[4] == 0x2D
        && l[7] == 0x2D
        && matches!(l[10], 0x20 | 0x54)
        && l[13] == 0x3A
        && l[16] == 0x3A
}

fn declared(s: &[u16]) -> Option<Lang> {
    let mut first: [&[u16]; 3] = [&[]; 3];
    let mut n = 0;
    for (l, _, _) in lines(s) {
        if !l.is_empty() {
            first[n] = l;
            n += 1;
            if n == 3 {
                break;
            }
        }
    }
    if n == 0 {
        return None;
    }
    let (a, b) = (first[0], first[1]);
    let any = |l: &[u16], set: &[u16]| l.iter().any(|c| set.contains(c));
    // "[section]" over "name = value" is a settings file, not a JSON array
    if n >= 2
        && a[0] == 0x5B
        && a[a.len() - 1] == 0x5D
        && !any(a, &[0x22, 0x7B, 0x2C, 0x27])
        && let Some(eq) = b.iter().position(|&c| c == 0x3D)
        && eq > 0
        && !any(&b[..eq], &[0x7B, 0x5B, 0x22])
    {
        let v = b[eq + 1..].iter().find(|&&c| !blank(c)).copied().unwrap_or(0);
        return Some(if matches!(v, 0x22 | 0x27 | 0x5B | 0x7B) { Lang::Toml } else { Lang::Ini });
    }
    // `{` or `[` and then what JSON goes on with (not `[![badge]`, `[CmdletBinding()]`, `[[table]]` of TOML)
    let after = a[1..].iter().find(|&&c| !blank(c)).copied();
    let json = match a[0] {
        0x7B => after.is_none_or(|c| matches!(c, 0x22 | 0x7D)),
        0x5B => {
            after.is_none_or(|c| matches!(c, 0x7B | 0x22 | 0x5D | 0x2D) || digit(c) || (c == 0x5B && !a[2..].iter().any(|&x| alpha(x))))
        }
        _ => false,
    };
    if json {
        let records = n >= 2 && first[..n].iter().all(|l| l[0] == 0x7B && l[l.len() - 1] == 0x7D);
        return Some(if records { Lang::Jsonl } else { Lang::Json });
    }
    if at(a, 0, "<!doctype", true) || at(a, 0, "<html", true) || at(a, 0, "<?xml", true) {
        return Some(Lang::Html);
    }
    // `#!/bin/sh`, `#! /usr/bin/env python` (not `#![no_std]` of Rust)
    if at(a, 0, "#!/", false) || at(a, 0, "#! /", false) {
        return Some(shebang(a));
    }
    if at(a, 0, "<?php", true) {
        return Some(code("PHP"));
    }
    if at(a, 0, "@echo off", true) || at(a, 0, "@echo on", true) {
        return Some(Lang::Batch);
    }
    if n >= 2 && stamped(a) && stamped(b) {
        return Some(Lang::Log);
    }
    None
}

// ---- the count ------------------------------------------------------------------------------------------

/// `--helper detect` with a third argument says which signals spoke.
static TRACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Count {
    score: [i32; NL],
    /// How many different signals spoke for a language, and the strongest of them.
    kinds: [u8; NL],
    top: [u8; NL],
    hits: [u8; SLOTS],
    /// Did the line being read give anything?
    line_hit: bool,
}

impl Count {
    fn add(&mut self, l: L, w: u8, slot: usize) {
        if w == 0 || self.hits[slot] >= 3 {
            return;
        }
        let i = l as usize;
        if self.hits[slot] == 0 {
            self.kinds[i] = self.kinds[i].saturating_add(1);
        }
        self.hits[slot] += 1;
        if TRACE.load(std::sync::atomic::Ordering::Relaxed) {
            let what = TABLE.get(slot).map_or(format!("rule {}", slot - TABLE.len()), |t| format!("{:?}", t.2));
            eprintln!("  +{w} language {i} by {what}");
        }
        self.score[i] += w as i32;
        self.top[i] = self.top[i].max(w);
        self.line_hit = true;
    }
    /// A rule of this file: `n` is its own number.
    fn rule(&mut self, n: usize, l: L, w: u8) {
        self.add(l, w, TABLE.len() + n);
    }
}

/// A sentence: words, and a full stop. Nothing a program is written with.
fn prose(l: &[u16]) -> bool {
    let first = l[0];
    if !(alpha(first) || first >= 0x80) || !matches!(l[l.len() - 1], 0x2E | 0x3F | 0x21) {
        return false;
    }
    let spaces = l.iter().filter(|&&c| c == 0x20).count();
    spaces >= 3
        && !l
            .iter()
            .any(|&c| matches!(c, 0x3B | 0x7B | 0x7D | 0x3D | 0x5B | 0x5D | 0x3C | 0x3E | 0x24 | 0x60 | 0x7C | 0x5C | 0x5F | 0x23 | 0x40))
}

/// A line of running text, wherever it stops: five words or more and none of the marks of a program.
/// (Not a line that opens with a word in capitals or with the first word of an SQL statement: `RUN apt
/// install a b c` and `select name from users where id is null` are words only, too.)
fn words(l: &[u16]) -> bool {
    if !(alpha(l[0]) || l[0] >= 0x80) || l.iter().filter(|&&c| c == 0x20).count() < 4 {
        return false;
    }
    let e = l.iter().position(|&c| !word(c)).unwrap_or(l.len());
    let first = &l[..e];
    if (e >= 2 && first.iter().all(|&c| (0x41..=0x5A).contains(&c) || c == 0x5F))
        || ["select", "insert", "update", "delete", "create", "alter", "drop", "with", "from", "where"].iter().any(|w| is(first, w))
    {
        return false;
    }
    !l.iter().enumerate().any(|(i, &c)| {
        matches!(c, 0x3B | 0x7B | 0x7D | 0x3D | 0x5B | 0x5D | 0x3C | 0x3E | 0x24 | 0x60 | 0x7C | 0x5C | 0x5F | 0x23 | 0x40 | 0x2A | 0x25)
            || (c == 0x28 && i > 0 && word(l[i - 1]))
            || (c == 0x3A && ch(l, i + 1) == 0x3A)
            || (c == 0x2E && word(ch(l, i + 1)) && i > 0 && word(l[i - 1]))
    })
}

const PS_VERBS: &str = "Get Set New Remove Write Read Add Start Stop Invoke Import Export Test Select Where ForEach Out ConvertTo ConvertFrom \
    Join Split Copy Move Rename Clear Enable Disable Install Uninstall Update Restart Wait Format Sort Measure Compare Push Pop Resolve Register \
    Unregister Send Receive Show Hide Enter Exit Find Save Use Expand Compress";

/// `Get-ChildItem`: a verb PowerShell knows, a dash, a noun with a capital.
fn verb_noun(l: &[u16]) -> bool {
    let mut i = 0;
    while i < l.len() {
        if (0x41..=0x5A).contains(&l[i]) && (i == 0 || !word(l[i - 1])) {
            let mut e = i;
            while e < l.len() && alpha(l[e]) {
                e += 1;
            }
            if ch(l, e) == 0x2D && (0x41..=0x5A).contains(&ch(l, e + 1)) && PS_VERBS.split_ascii_whitespace().any(|v| is(&l[i..e], v)) {
                return true;
            }
            i = e.max(i + 1);
        } else {
            i += 1;
        }
    }
    false
}

/// `%name%` as batch files write a variable.
fn percent_var(l: &[u16]) -> bool {
    let mut i = 0;
    while i + 2 < l.len() {
        if l[i] == 0x25 && (alpha(l[i + 1]) || l[i + 1] == 0x7E) {
            let mut e = i + 1;
            while e < l.len() && (word(l[e]) || matches!(l[e], 0x7E | 0x3A)) {
                e += 1;
            }
            if ch(l, e) == 0x25 {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// `name` then `=` with nothing between and a value straight after: `PATH=/usr/bin`. The end of the name.
fn assign(l: &[u16]) -> Option<usize> {
    let e = l.iter().position(|&c| !word(c))?;
    (e > 0 && !digit(l[0]) && l[e] == 0x3D && !matches!(ch(l, e + 1), 0x3D | 0x20 | 0x09 | 0x3E)).then_some(e)
}

/// `key:` or `key: value` as YAML writes it (after `- ` too). Is the value missing?
fn yaml_key(l: &[u16]) -> Option<bool> {
    let l = if at(l, 0, "- ", false) { &l[2..] } else { l };
    let e = l.iter().position(|&c| !(word(c) || matches!(c, 0x2D..=0x2F)))?;
    if e == 0 || l[e] != 0x3A || !(e + 1 == l.len() || l[e + 1] == 0x20) {
        return None;
    }
    (!matches!(l[l.len() - 1], 0x3B | 0x7B | 0x2C)).then_some(e + 1 == l.len())
}

/// `property: value;` as a style sheet writes it.
fn css_decl(l: &[u16]) -> bool {
    let e = l.iter().position(|&c| !((0x61..=0x7A).contains(&c) || c == 0x2D)).unwrap_or(0);
    e > 1 && l[e] == 0x3A && l[l.len() - 1] == 0x3B && ch(l, e + 1) != 0x3A
}

/// A line that can open a rule of a style sheet: a selector, then `{`.
fn css_open(l: &[u16]) -> bool {
    const NOT: &str = "interface class struct type enum impl trait namespace module object message service resource if for while switch \
        else do try function fn func def public private static export const let var return";
    let e = l.iter().position(|&c| !word(c)).unwrap_or(l.len());
    l.len() > 1
        && l[l.len() - 1] == 0x7B
        && (alpha(l[0]) || matches!(l[0], 0x2E | 0x23 | 0x2A | 0x3A | 0x5B))
        && !l.iter().any(|&c| matches!(c, 0x28 | 0x3D | 0x3B))
        && !NOT.split_ascii_whitespace().any(|w| is(&l[..e], w))
}

/// A line that is a tag: `<name ...>`, `</name>`, `<!-- -->`.
fn tag_line(l: &[u16]) -> bool {
    l[0] == 0x3C && (alpha(ch(l, 1)) || (ch(l, 1) == 0x2F && alpha(ch(l, 2))) || at(l, 0, "<!--", false)) && l.contains(&0x3E)
}

/// The rules that look at more than one thing in a line. `next`: the line after it.
fn rules(c: &mut Count, l: &[u16], indent: usize, next: (&[u16], usize, bool), tags: bool) {
    let last = l[l.len() - 1];
    let ends = |b: u8| last == b as u16;
    if st(l, "def ") {
        let paren = l.iter().position(|&x| x == 0x28);
        let eq = l.iter().position(|&x| x == 0x3D);
        if ends(b':') {
            c.rule(0, L::Py, 8);
        } else if eq.is_some() && paren.is_none_or(|p| eq.is_some_and(|e| e < p)) {
            // `def x = 1`
            c.rule(0, L::Groovy, 5);
            c.rule(1, L::Scala, 3);
        } else if has(l, "): ") || has(l, "]: ") || (eq.is_some() && has(l, ": ")) {
            c.rule(0, L::Scala, 5);
        } else if ends(b'{') {
            c.rule(0, L::Groovy, 5);
            c.rule(1, L::Scala, 2);
        } else if eq.is_none() {
            c.rule(0, L::Rb, 4);
        }
    }
    if st(l, "from ") && has(l, " import ") {
        c.rule(2, L::Py, 9);
    }
    if st(l, "import ") {
        let r = &l[7..];
        let semi = ends(b';');
        if at(r, 0, "'package:", false) || at(r, 0, "'dart:", false) {
            c.rule(3, L::Dart, 9);
        } else if has(r, ".sol\"") || has(r, ".sol'") {
            c.rule(3, L::Sol, 9);
        } else if (has(r, " from ") && (r.contains(&0x27) || r.contains(&0x22))) || ch(r, 0) == 0x7B {
            c.rule(3, L::Js, 9);
        } else if r.contains(&0x7B) && r.contains(&0x2E) && !semi {
            // `import a.b.{C, D}`
            c.rule(3, L::Scala, 8);
        } else if ch(r, 0) == 0x28 {
            c.rule(3, L::Go, 9);
        } else if ch(r, 0) == 0x22 && !semi {
            c.rule(3, L::Go, 5);
        } else if at(r, 0, "qualified ", false) {
            c.rule(3, L::Hs, 9);
        } else if at(r, 0, "static ", false) {
            c.rule(3, L::Java, 8);
        } else if at(r, 0, "scala.", false) {
            c.rule(3, L::Scala, 9);
        } else if ["Foundation", "UIKit", "SwiftUI", "Combine", "Cocoa", "AppKit"].iter().any(|w| is(r, w)) {
            c.rule(3, L::Swift, 9);
        } else if semi {
            if ["java.", "javax.", "android.", "org.", "com.", "io.", "net."].iter().any(|w| at(r, 0, w, false)) {
                c.rule(3, L::Java, 9);
            }
        } else if r.iter().all(|&x| word(x) || matches!(x, 0x2E | 0x2C | 0x20 | 0x2A)) {
            let dotted = r.contains(&0x2E);
            if (0x41..=0x5A).contains(&r[0]) {
                c.rule(3, if dotted { L::Hs } else { L::Swift }, if dotted { 4 } else { 2 });
            } else {
                c.rule(3, L::Py, if has(r, " as ") || !dotted { 4 } else { 3 });
                if dotted {
                    c.rule(4, L::Kt, 3);
                }
            }
        }
    }
    if ends(b':') && !l.contains(&0x7B) {
        if st(l, "class ") {
            c.rule(5, L::Py, 8);
        } else if ["if ", "for ", "while ", "with "].iter().any(|w| st(l, w)) {
            c.rule(5, L::Py, 5);
        }
    }
    // `const a = 1;` and `let b = 2;`: JavaScript, and Rust writes the second the same way
    if (st(l, "const ") || st(l, "let ")) && has(l, " = ") {
        let eq = l.windows(3).position(|w| w == [0x20, 0x3D, 0x20]).unwrap_or(0);
        let typed = l[..eq].contains(&0x3A);
        let konst = l[0] == 0x63;
        if ends(b';') && !typed && !has(l, "let mut ") {
            c.rule(if konst { 48 } else { 50 }, L::Js, if konst { 5 } else { 3 });
            c.rule(if konst { 49 } else { 51 }, if konst { L::Zig } else { L::Rs }, if konst { 4 } else { 3 });
            if konst {
                c.rule(53, L::Dart, 3);
            }
        } else if !ends(b';') && !typed {
            c.rule(52, L::Js, 2);
            c.rule(53, L::Swift, if konst { 0 } else { 2 });
        } else if typed && !konst {
            c.rule(54, L::Rs, 3);
            c.rule(55, L::Js, 2);
            c.rule(56, L::Swift, 2);
        } else if typed {
            c.rule(57, L::Rs, 4);
            c.rule(58, L::Js, 2);
            c.rule(56, L::Zig, 4);
        }
    }
    // a class with nothing else on its line
    if st(l, "public class ") {
        // (C# puts the brace on the next line)
        c.rule(59, L::Java, 8);
        c.rule(60, L::Cs, if ends(b'{') { 5 } else { 6 });
    }
    if st(l, "class ") && (0x41..=0x5A).contains(&ch(l, 6)) && l[6..].iter().all(|&x| word(x)) && indent == 0 {
        c.rule(61, L::Rb, 4);
    }
    if st(l, "namespace ") && l[10..].iter().all(|&x| word(x) || x == 0x2E) {
        if (0x41..=0x5A).contains(&ch(l, 10)) {
            c.rule(62, L::Cs, 8);
        } else {
            c.rule(62, L::Cpp, 4);
        }
    }
    if is(l, "package main") {
        c.rule(63, L::Go, 9);
    }
    if st(l, "function ") {
        // (the brace may not have been typed yet, or its closer has just been added after it)
        let pair = l.len() > 2 && l[l.len() - 2..] == [0x7B, 0x7D];
        if ends(b'{') || pair || (ends(b')') && l[9..].iter().filter(|&&x| x == 0x28).count() == 1) {
            let name = &l[9..];
            let e = name.iter().position(|&x| !(word(x) || x == 0x2D)).unwrap_or(name.len());
            if name[..e].contains(&0x2D) {
                c.rule(6, L::Ps, 9);
            } else {
                // `function f(a, b) {`: JavaScript (a shell writes `function f {` or `f() {`)
                let paren = name.iter().position(|&x| x == 0x28);
                let args = paren.is_some_and(|p| ch(name, p + 1) != 0x29);
                if name.contains(&0x24) {
                    // `function f($a) {`
                    c.rule(6, L::Ps, 6);
                    c.rule(7, L::Php, 6);
                } else if paren.is_none() {
                    c.rule(6, L::Ps, 4);
                    c.rule(8, L::Sh, 4);
                } else {
                    c.rule(6, L::Js, 8);
                    c.rule(7, L::Php, 2);
                    c.rule(8, L::Sh, if args { 0 } else { 4 });
                }
            }
        } else if ends(b')') {
            c.rule(6, L::Lua, 5);
        } else if l[9..].contains(&0x2D) && l[9..].iter().all(|&x| word(x) || x == 0x2D) {
            // `function Get-Thing`, its brace on the next line
            c.rule(6, L::Ps, 9);
        }
    }
    if st(l, "#include <") && !has(l, ".h>") {
        c.rule(9, L::Cpp, 3);
    }
    if st(l, "package ") {
        let r = &l[8..];
        if ends(b';') {
            if has(r, "::") {
                c.rule(10, L::Perl, 6);
            } else {
                c.rule(10, L::Java, if r.contains(&0x2E) { 8 } else { 5 });
                c.rule(11, L::Proto, 2);
            }
        } else if r.iter().all(|&x| word(x)) {
            c.rule(10, L::Go, 4);
            c.rule(11, L::Kt, 2);
            c.rule(42, L::Scala, 2);
        } else if r.iter().all(|&x| word(x) || x == 0x2E) {
            c.rule(10, L::Kt, 5);
            c.rule(11, L::Scala, 3);
        }
    }
    // `fn f() void {`: Zig names what comes back without an arrow
    if (st(l, "fn ") || st(l, "pub fn ") || st(l, "export fn ")) && ends(b'{') && !has(l, "->") {
        let after = l.iter().rposition(|&x| x == 0x29).map_or(&l[..0], |p| &l[p + 1..l.len() - 1]);
        let after = &after[after.iter().position(|&x| !blank(x)).unwrap_or(after.len())..];
        if !after.is_empty() && !st(after, "where") {
            c.rule(12, L::Zig, 9);
        }
    }
    if st(l, "func (") {
        c.rule(12, L::Go, 9);
    }
    if st(l, "type ") {
        if en(l, "struct {") || en(l, "interface {") {
            c.rule(13, L::Go, 9);
        } else if ends(b'{') && !l.contains(&0x3D) {
            c.rule(13, L::Gql, 5);
        }
    }
    if st(l, "use ") && (ends(b';') || ends(b'{') || ends(b',')) {
        if has(l, "::") {
            c.rule(14, L::Rs, 5);
            c.rule(15, L::Perl, 3);
        } else if l.contains(&0x5C) {
            c.rule(14, L::Php, 6);
        }
    }
    if st(l, "match ") && ends(b'{') {
        c.rule(16, L::Rs, 4);
    }
    if l[0] == 0x24 && alpha(ch(l, 1)) && has(l, " = ") {
        if ends(b';') {
            c.rule(17, L::Php, 3);
            c.rule(18, L::Perl, 2);
        } else {
            c.rule(17, L::Ps, 4);
        }
    }
    if st(l, "class ") && has(l, " < ") && !ends(b'{') {
        c.rule(19, L::Rb, 8);
    }
    if st(l, "local ") {
        if has(l, " = ") {
            c.rule(20, L::Lua, 5);
        } else if l.contains(&0x3D) {
            c.rule(20, L::Sh, 5);
        }
    }
    if en(l, "; then") {
        c.rule(21, L::Sh, 6);
    } else if en(l, " then") {
        c.rule(21, L::Lua, 3);
    }
    if st(l, "export ") {
        let r = &l[7..];
        if ["default", "const", "function", "class", "type", "interface", "async", "let", "var", "enum", "abstract"]
            .iter()
            .any(|w| st(r, w))
            || matches!(ch(r, 0), 0x7B | 0x2A)
        {
            c.rule(22, L::Js, 9);
        } else if assign(r).is_some() {
            c.rule(22, L::Sh, 5);
        }
    }
    if indent == 0 && assign(l).is_some() {
        c.rule(23, L::Sh, 2);
    }
    if verb_noun(l) {
        c.rule(24, L::Ps, 6);
    }
    if percent_var(l) {
        c.rule(25, L::Bat, 5);
    }
    if l[0] == 0x3A && l.len() > 1 && alpha(l[1]) && l[1..].iter().all(|&x| word(x)) {
        c.rule(26, L::Bat, 3);
    }
    if st_(l, "set ", true) && assign(&l[4..]).is_some() {
        c.rule(27, L::Bat, 3);
    }
    if tags && tag_line(l) {
        c.rule(if l[1] == 0x2F { 44 } else { 28 }, L::Html, 4);
    }
    if css_open(l) && !next.0.is_empty() && css_decl(next.0) {
        c.rule(29, L::Css, 6);
    }
    // a bold word
    if l.windows(2).filter(|w| w[0] == 0x2A && w[1] == 0x2A).count() >= 2 {
        c.rule(30, L::Md, 4);
    }
    // `target: what it needs`, then a recipe under a tab
    if indent == 0 && next.2 && !next.0.is_empty() {
        let e = l.iter().position(|&x| !(word(x) || matches!(x, 0x2E | 0x25 | 0x2F | 0x2D))).unwrap_or(l.len());
        if e > 0
            && ch(l, e) == 0x3A
            && ch(l, e + 1) != 0x3D
            && !["else", "try", "finally", "default", "public", "private", "protected"].iter().any(|w| is(&l[..e], w))
        {
            c.rule(31, L::Make, 6);
        }
    }
    if st(l, "sub ") && ends(b'{') {
        c.rule(32, L::Perl, 5);
    }
    if ends(b'{') {
        if st(l, "contract ") {
            c.rule(33, L::Sol, 6);
        } else if st(l, "message ") {
            c.rule(33, L::Proto, 6);
        } else if st(l, "service ") {
            c.rule(33, L::Proto, 4);
        } else if st(l, "query ") || st(l, "mutation ") || st(l, "subscription ") || st(l, "input ") {
            c.rule(33, L::Gql, 6);
        }
    }
    if indent == 0 && alpha(l[0]) {
        let e = l.iter().position(|&x| !(word(x) || x == 0x27)).unwrap_or(l.len());
        if at(l, e, " :: ", false) {
            c.rule(34, L::Hs, 5);
        }
    }
    if st(l, "module ") && en(l, " where") {
        c.rule(35, L::Hs, 9);
    }
    if st(l, "fragment ") && has(l, " on ") {
        c.rule(36, L::Gql, 9);
    }
    // `@name(` in the middle of a line: one of Zig's own functions
    if let Some(k) = l.iter().skip(1).position(|&x| x == 0x40).map(|k| k + 1)
        && (0x61..=0x7A).contains(&ch(l, k + 1))
        && !word(l[k - 1])
    {
        let e = l[k + 1..].iter().position(|&x| !alpha(x)).map_or(l.len(), |e| k + 1 + e);
        if ch(l, e) == 0x28 {
            c.rule(40, L::Zig, 4);
        }
    }
    // `string name = 1;`: a field of a message
    if ends(b';')
        && l.len() > 4
        && digit(l[l.len() - 2])
        && ["string", "int32", "int64", "uint32", "uint64", "sint32", "sint64", "bytes", "repeated", "optional", "fixed32", "fixed64"]
            .iter()
            .any(|w| st(l, w))
    {
        let d = l[..l.len() - 1].iter().rposition(|&x| !digit(x)).unwrap_or(0);
        if d >= 2
            && at(l, d - 2, " = ", false)
            && !l[..d - 2].iter().any(|&x| matches!(x, 0x3D | 0x3A | 0x28))
            && l[..d - 2].contains(&0x20)
        {
            c.rule(41, L::Proto, 5);
        }
    }
    if st(l, "object ") {
        c.rule(37, L::Scala, 4);
        c.rule(43, L::Kt, 2);
    }
}

/// The language of `s` as a place in Format > Syntax (`syntax::lang_at`), 0 for none. `prev`: what
/// was said the last time for this text, which is kept while it still has support.
pub fn detect(s: &[u16], prev: u8) -> u8 {
    let s = &s[..s.len().min(WINDOW)];
    let s = s.strip_prefix(&[0xFEFF]).unwrap_or(s);
    if let Some(l) = declared(s) {
        return syntax::place_of(l);
    }
    let mut c = Count { score: [0; NL], kinds: [0; NL], top: [0; NL], hits: [0; SLOTS], line_hit: false };
    // lines of text, of sentences, and lines that gave a signal
    let (mut total, mut sentences, mut telling) = (0u32, 0u32, 0u32);
    // lines that are not comments
    let mut said = 0u32;
    // `# words`: a heading, unless this is a language that comments so
    let mut headings = 0i32;
    // YAML: lines that are `key: value`, keys with their value on the lines under them
    let (mut keys, mut nests) = (0u32, 0u32);
    // settings: every line is `NAME=value` or a comment
    let (mut pairs, mut only_pairs) = (0u32, true);
    // settings files: `[section]` lines, `key = value` lines, and those whose value is written as TOML does
    let (mut sections, mut settings, mut typed) = (0u32, 0u32, 0u32);
    // lines with the marks programs are written with
    let mut codey = 0u32;
    let (mut fenced, mut fences) = (false, 0u32);
    let mut quoted = false;
    let mut tags = false;
    let mut prev_blank = true;
    let mut it = lines(s).peekable();
    while let Some((l, indent, _)) = it.next() {
        let next = it.peek().copied().unwrap_or((&[], 0, false));
        if l.is_empty() {
            prev_blank = true;
            continue;
        }
        let was_blank = std::mem::replace(&mut prev_blank, false);
        if total == 0 {
            // only a text that opens with a tag is a page (a script may hold tags too)
            tags = tag_line(l);
        }
        total += 1;
        // the text between `"""` is words about the program
        let marks = (0..l.len()).filter(|&i| at(l, i, "\"\"\"", false) || at(l, i, "'''", false)).count();
        if marks % 2 == 1 {
            quoted = !quoted;
            continue;
        }
        if quoted {
            continue;
        }
        // a line drawn with one character, under a title or between two parts
        if l.len() >= 3 && !word(l[0]) && !matches!(l[0], 0x60 | 0x7E) && l.iter().all(|&x| x == l[0]) {
            continue;
        }
        // a code fence of Markdown: what is in it is some other language
        if at(l, 0, "```", false) || at(l, 0, "~~~", false) {
            fenced = !fenced;
            fences += 1;
            continue;
        }
        if fenced {
            continue;
        }
        if prose(l) {
            sentences += 1;
            continue;
        }
        if words(l) && yaml_key(l).is_none() {
            continue;
        }
        if l.iter().any(|&x| matches!(x, 0x3D | 0x28 | 0x7B | 0x3B)) {
            codey += 1;
        }
        // a comment says which language it is by how it starts, not by its words
        let comment = at(l, 0, "//", false)
            || at(l, 0, "/*", false)
            || at(l, 0, "* ", false)
            || is(l, "*")
            || at(l, 0, "*/", false)
            || at(l, 0, "# ", false)
            || at(l, 0, "-- ", false)
            || at(l, 0, "; ", false)
            || at(l, 0, "% ", false)
            || st_(l, "rem ", true)
            || at(l, 0, "<!--", false);
        match assign(l) {
            Some(_) if indent == 0 => pairs += 1,
            _ if matches!(l[0], 0x23 | 0x3B) => {}
            _ => only_pairs = false,
        }
        // a line that is part of what a settings file is built from
        let mut part = false;
        if let Some(open) = yaml_key(l) {
            part = true;
            keys += 1;
            if open && !next.0.is_empty() && next.1 > indent && !next.2 {
                nests += 1;
            }
        }
        if at(l, 0, "# ", false) && l.len() > 2 && (was_blank || total == 1) && next.0.is_empty() {
            headings += 1;
        }
        if l[0] == 0x5B
            && l[l.len() - 1] == 0x5D
            && l.len() > 2
            && l[1..l.len() - 1].iter().all(|&x| word(x) || matches!(x, 0x2E | 0x2D | 0x5B | 0x5D | 0x20 | 0x22 | 0x3A))
        {
            sections += 1;
            part = true;
        }
        if let Some(eq) = l.iter().position(|&x| x == 0x3D)
            && eq > 0
            && l[..eq].iter().all(|&x| word(x) || matches!(x, 0x2E | 0x2D | 0x20 | 0x22))
            && !matches!(l[l.len() - 1], 0x3B | 0x7B | 0x28)
        {
            settings += 1;
            part = true;
            let v = l[eq + 1..].iter().find(|&&x| !blank(x)).copied().unwrap_or(0);
            if matches!(v, 0x22 | 0x27 | 0x5B | 0x7B) || at(l, eq + 1, " true", false) || at(l, eq + 1, " false", false) {
                typed += 1;
            }
        }
        c.line_hit = false;
        let m = mask(l);
        for (slot, &(lang, kind, p, w)) in TABLE.iter().enumerate() {
            if c.hits[slot] >= 3 {
                continue;
            }
            let b = p.as_bytes();
            let nc = matches!(kind, SI | HI | WI);
            // (most signals are for the start of a line: one look at its first character settles them)
            if matches!(kind, S | SI | W | WI) && low(l[0]) != low(b[0] as u16) {
                continue;
            }
            if !in_mask(m, b[0], nc) || !in_mask(m, b[b.len() - 1], nc) {
                continue;
            }
            if comment && !(matches!(kind, S | SI | W | WI) && b[0] as u16 == l[0]) {
                continue;
            }
            let hit = match kind {
                S | SI => st_(l, p, nc),
                H | HI => has_(l, p, nc),
                E => en(l, p),
                _ => l.len() == p.len() && at(l, 0, p, nc),
            };
            if hit {
                c.add(lang, w, slot);
            }
        }
        if !comment {
            rules(&mut c, l, indent, next, tags);
        }
        if c.line_hit || part {
            telling += 1;
        }
        if !comment {
            said += 1;
        }
    }
    if total == 0 {
        return 0;
    }
    if keys >= 3 && nests >= 1 {
        c.score[L::Yaml as usize] += 6 + 2 * nests.min(6) as i32 + keys.min(12) as i32 / 2;
        c.kinds[L::Yaml as usize] += 2;
    }
    if sections >= 1 && settings >= 2 {
        let l = if typed * 2 >= settings { L::Toml } else { L::Ini };
        c.score[l as usize] += 6 + 2 * sections.min(4) as i32 + settings.min(12) as i32 / 2;
        c.kinds[l as usize] += 2;
    }
    if fences >= 2 {
        c.score[L::Md as usize] += 4 * fences.min(4) as i32;
        c.kinds[L::Md as usize] += 2;
    }
    // a heading over text: Markdown, when nothing that comments with `#` is in sight
    if headings > 0 && !HASH.iter().any(|&h| c.score[h as usize] >= 4) && codey < 3 {
        c.score[L::Md as usize] += 3 * headings.min(3);
        c.kinds[L::Md as usize] += 1;
        c.top[L::Md as usize] = c.top[L::Md as usize].max(if s.first() == Some(&0x23) { DECISIVE } else { 3 });
        c.score[L::Md as usize] += if s.first() == Some(&0x23) { 5 } else { 0 };
    }
    // C++ and the others of a family are written with all that C is
    let mut best: Option<L> = None;
    let mut second = 0i32;
    for &l in &ALL {
        let v = c.score[l as usize];
        match best {
            Some(b) if v <= c.score[b as usize] => {
                let kin = FAMILY.iter().any(|&(x, y)| (x == b && y == l) || (x == l && y == b));
                if !kin {
                    second = second.max(v);
                }
            }
            Some(b) => {
                let kin = FAMILY.iter().any(|&(x, y)| (x == b && y == l) || (x == l && y == b));
                if !kin {
                    second = second.max(c.score[b as usize]);
                }
                best = Some(l);
            }
            None => best = Some(l),
        }
    }
    let strong = |l: L| {
        let i = l as usize;
        // (one signal alone, however clear, in a text that is otherwise something else: no)
        c.score[i] >= ENOUGH && (c.kinds[i] >= 2 || ((c.top[i] >= DECISIVE || c.top[i] >= 4) && telling * 3 >= said))
    };
    // mostly sentences: a text, whatever words it uses
    // or lines with nothing of a program in them, bar one here and there
    let wordy = (sentences >= 3 && sentences >= telling) || telling * 8 < said;
    let allowed = |l: L| !wordy || l == L::Md;
    let mut pick = best.filter(|&b| strong(b) && c.score[b as usize] - second >= LEAD && allowed(b));
    // what was said before stays while it holds up and the new answer is not far ahead
    if prev != 0
        && let Some(p) = ALL.iter().copied().find(|&l| syntax::place_of(lang(l)) == prev)
        && allowed(p)
        && c.score[p as usize] >= ENOUGH - 2
        && pick.is_none_or(|b| b == p || c.score[b as usize] - c.score[p as usize] < LEAD + 1)
    {
        pick = Some(p);
    }
    if let Some(b) = pick {
        return syntax::place_of(lang(b));
    }
    // nothing but `NAME=value` lines: a settings file
    if only_pairs && pairs >= 2 && !wordy {
        return syntax::place_of(Lang::Ini);
    }
    0
}

/// `notepad-rs.exe --helper detect <file>` or `@<list of files>`: the language each text is taken for,
/// going by the text alone. For checking the detector against whole source trees.
pub fn helper(args: &[String]) {
    use std::io::Write;
    let out = std::io::stdout();
    let mut out = out.lock();
    TRACE.store(args.len() > 4, std::sync::atomic::Ordering::Relaxed);
    let mut one = |f: &str| {
        let Ok(bytes) = std::fs::read(f) else { return };
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(3 * WINDOW)]);
        let s: Vec<u16> = text.encode_utf16().collect();
        let name = syntax::lang_at(detect(&s, 0) as usize).map_or("-", |l| l.name());
        let _ = writeln!(out, "{name}	{f}");
    };
    let arg = args.get(3).cloned().unwrap_or_default();
    match arg.strip_prefix('@') {
        Some(list) => std::fs::read_to_string(list).unwrap_or_default().lines().for_each(&mut one),
        None => one(&arg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(t: &str) -> String {
        let s: Vec<u16> = t.replace('\n', "\r\n").encode_utf16().collect();
        syntax::lang_at(detect(&s, 0) as usize).map_or("-".to_string(), |l| l.name().to_string())
    }

    #[test]
    fn what_a_text_says_about_itself() {
        assert_eq!(d("#!/usr/bin/env python3\nprint(1)"), "Python");
        assert_eq!(d("#!/bin/bash\necho hi"), "Shell");
        assert_eq!(d("#!/usr/bin/env node\nx()"), "JavaScript");
        assert_eq!(d("<?php\necho 1;"), "PHP");
        assert_eq!(d("  {\"a\":1}"), "JSON");
        assert_eq!(d("{\"a\":1}\n{\"a\":2}\n"), "JSON Lines");
        assert_eq!(d("[core]\n\teditor = vim\n"), "INI");
        assert_eq!(d("[package]\nname = \"x\"\n"), "TOML");
        assert_eq!(d("@ECHO OFF\ndir"), "Batch");
        assert_eq!(d("<!DOCTYPE html>\n<p>x"), "HTML");
        assert_eq!(d("2024-05-01 12:30:45 INFO a\n2024-05-01 12:30:46 WARN b\n"), "Log");
        // not what they look like at the first character
        assert_eq!(d("#![no_std]\nuse core::fmt;\npub fn f() {}\n"), "Rust");
        assert_eq!(d("[![Build](https://x.y/b.svg)](https://x.y)\n\n## Use\n\nWords.\n"), "Markdown");
        assert_eq!(d("[CmdletBinding()]\nparam([string]$Name)\nWrite-Host $Name\n"), "PowerShell");
    }

    #[test]
    fn programs() {
        let cases: &[(&str, &str)] = &[
            ("import os\n\ndef main():\n    for x in range(3):\n        print(x)\n\nif __name__ == '__main__':\n    main()\n", "Python"),
            ("def f(a, b):\n    return a + b\n", "Python"),
            ("const a = require('fs');\nfunction f(x) {\n  console.log(x);\n}\n", "JavaScript"),
            (
                "import React from 'react';\n\nexport default function App() {\n  return (\n    <div className=\"a\">hi</div>\n  );\n}\n",
                "JavaScript",
            ),
            ("interface User {\n  name: string;\n  age: number;\n}\n", "JavaScript"),
            ("#include <stdio.h>\n\nint main(void) {\n    printf(\"hi\\n\");\n    return 0;\n}\n", "C"),
            ("#include <iostream>\n\nint main() {\n    std::cout << \"hi\" << std::endl;\n}\n", "C++"),
            ("using System;\n\nclass P {\n    static void Main(string[] args) {\n        Console.WriteLine(1);\n    }\n}\n", "C#"),
            (
                "package com.x;\n\nimport java.util.List;\n\npublic class A {\n    public static void main(String[] args) {\n    }\n}\n",
                "Java",
            ),
            ("package com.x\n\nfun main() {\n    val a = listOf(1, 2)\n    println(a)\n}\n", "Kotlin"),
            ("package main\n\nimport \"fmt\"\n\nfunc main() {\n\tfmt.Println(1)\n}\n", "Go"),
            ("use std::fmt;\n\nfn main() {\n    let mut x = 1;\n    println!(\"{}\", x);\n}\n", "Rust"),
            ("import SwiftUI\n\nstruct A: View {\n    var body: some View {\n        Text(\"a\")\n    }\n}\n", "Swift"),
            ("class A < B\n  def f(x)\n    puts x\n  end\nend\n", "Ruby"),
            ("local t = {}\nfunction f(a)\n  if a then\n    return 1\n  end\nend\n", "Lua"),
            ("set -e\nif [ -f x ]; then\n  echo \"$1\"\nfi\n", "Shell"),
            ("$items = Get-ChildItem -Path . -Recurse\nforeach ($i in $items) {\n    Write-Host $i.Name\n}\n", "PowerShell"),
            ("set NAME=x\nif exist a.txt (\n  echo %NAME%\n)\ngoto end\n:end\n", "Batch"),
            ("SELECT 1", "SQL"),
            ("select id, name\nfrom users\nwhere age > 3\norder by name;\n", "SQL"),
            ("<div class=\"a\">\n  <p>hi</p>\n</div>\n", "HTML"),
            ("<note>\n  <to>x</to>\n  <from>y</from>\n</note>\n", "HTML"),
            (".a {\n  color: red;\n  margin: 0;\n}\n\nbody {\n  padding: 1px;\n}\n", "CSS"),
            ("version: '3'\nservices:\n  web:\n    image: nginx\n    ports:\n      - 80\n", "YAML"),
            ("# Title\n\nSome words here.\n\n- one\n- two\n", "Markdown"),
            ("Notes\n\n## Plan\n\nSee [this](http://x.y) and **that**.\n", "Markdown"),
            ("FROM node:20\nWORKDIR /app\nCOPY . .\nRUN npm ci\nCMD [\"node\", \"a.js\"]\n", "Dockerfile"),
            ("CC = gcc\n\nall: a.o\n\t$(CC) -o a a.o\n\n.PHONY: all\n", "Makefile"),
            ("cmake_minimum_required(VERSION 3.10)\nproject(x)\nadd_executable(x main.c)\n", "CMake"),
            ("use strict;\nuse warnings;\nmy $x = 1;\nprint \"$x\\n\";\n", "Perl"),
            ("resource \"aws_s3_bucket\" \"b\" {\n  bucket = \"x\"\n}\n", "Terraform"),
            ("syntax = \"proto3\";\n\nmessage A {\n  string name = 1;\n}\n", "Protocol Buffers"),
            ("library(dplyr)\nx <- c(1, 2)\ny <- x %>% sum()\n", "R"),
            ("API_KEY=abc\nDEBUG=1\n# note\nHOST=localhost\n", "INI"),
        ];
        let wrong: Vec<String> = cases.iter().filter(|(t, w)| d(t) != *w).map(|(t, w)| format!("{w}: got {} for {t:?}", d(t))).collect();
        assert!(
            wrong.is_empty(),
            "{}",
            wrong.join(
                "
"
            )
        );
    }

    #[test]
    fn words_stay_words() {
        for t in [
            "hello",
            "2024-05-01 is the date",
            "Buy milk\nCall the bank\nBook the flight\n",
            "Select the files from the folder where they are.\nThen delete them from the disk.\n",
            "Dear Sam,\n\nI will import the goods from Spain for the shop.\nLet me know if that is fine.\nThanks.\n",
            "Name: Sam\nPhone: 123\nEmail: a@b.c\nCity: Oslo\n",
            "- eggs\n- flour\n- sugar\n",
            "1 + 1 = 2\nx = 5\n",
            "TODO: fix the door\nNOTE: call first\n",
            "If the class is full, return the form to the office.\nUse the public entrance and wait for the end.\n",
            "function of the liver\nlet us go then, you and I\nfor the time being\n",
            "Anglo-Saxon and Coca-Cola are names.\n",
            "The price went up 50% then 20% more\n",
            "Usage\n=====\n\nRun the tool with the name of the file\nand wait for it to end\n",
            "PERMISSION IS HEREBY GRANTED TO USE THIS SOFTWARE\nWITH REGARD TO ALL WARRANTIES\nFROM THE AUTHORS\n",
            "function [y] = f(x)\n% doubles x\ny = 2 * x;\nend\n",
            "\\documentclass{article}\n\\begin{document}\nHello\n\\end{document}\n",
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-let a = 1;\n+let a = 2;\n",
        ] {
            assert_eq!(d(t), "-", "{t}");
        }
    }

    #[test]
    fn an_answer_holds_while_typing() {
        let w = |t: &str| t.replace('\n', "\r\n").encode_utf16().collect::<Vec<u16>>();
        let c_text = w("#include <stdio.h>\n\nint main(void) {\n    printf(\"hi\\n\");\n}\n");
        let c = detect(&c_text, 0);
        assert_eq!(syntax::lang_at(c as usize).map(|l| l.name()), Some("C"));
        // a line that could be C++ too: still C
        let more = w("#include <stdio.h>\n#include <string>\n\nint main(void) {\n    printf(\"hi\\n\");\n}\n");
        assert_eq!(detect(&more, c), c);
        // the evidence is gone: so is the answer
        assert_eq!(detect(&w("hello there\n"), c), 0);
    }

    /// `cargo test --release detect::tests::how_long -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn how_long() {
        let mut t = String::new();
        while t.len() < WINDOW {
            t += "use std::fmt;\n\nfn main() {\n    let mut x = 1;\n    println!(\"{}\", x);\n    // a comment about the thing\n}\n\n";
        }
        let s: Vec<u16> = t.replace('\n', "\r\n").encode_utf16().collect();
        let n = 2000;
        let at = std::time::Instant::now();
        let mut sum = 0u32;
        for _ in 0..n {
            sum += detect(std::hint::black_box(&s), 0) as u32;
        }
        let whole = at.elapsed().as_secs_f64() * 1e6 / n as f64;
        let at = std::time::Instant::now();
        for _ in 0..n {
            sum = sum.wrapping_add(key(std::hint::black_box(&s)));
        }
        let check = at.elapsed().as_secs_f64() * 1e6 / n as f64;
        println!("detect: {whole:.1} us for a full window; key: {check:.2} us ({sum})");
    }

    /// Programs as they are typed, from the top. Each is named by the line given here at the latest.
    const TYPED: &[(&str, usize, &str)] = &[
        ("Java", 1, "public class Main {\n    public static void main(String[] args) {\n        System.out.println(\"hi\");\n    }\n}\n"),
        ("Java", 2, "import java.util.List;\nimport java.util.ArrayList;\n\npublic class A {\n    private int x;\n}\n"),
        ("Java", 2, "class Dog {\n    private String name;\n    int age;\n    void bark() {\n    }\n}\n"),
        ("Java", 2, "package com.example.app;\n\npublic class A {\n}\n"),
        ("Python", 1, "def main():\n    x = 1\n"),
        ("Python", 2, "import os\nimport sys\n\nx = os.getcwd()\n"),
        ("Python", 2, "x = 5\nfor i in range(x):\n    print(i)\n"),
        ("Python", 1, "class Dog:\n    def bark(self):\n        pass\n"),
        ("JavaScript", 2, "const a = 1;\nlet b = 2;\nfunction f() {\n  return a + b;\n}\n"),
        ("JavaScript", 1, "function hello(name) {\n  return name;\n}\n"),
        ("JavaScript", 1, "console.log('hi');\n"),
        ("JavaScript", 1, "import { useState } from 'react';\n"),
        ("JavaScript", 2, "const items = [1, 2, 3];\nitems.forEach((x) => {\n  alert(x);\n});\n"),
        ("C", 2, "#include <stdio.h>\n\nint main() {\n    return 0;\n}\n"),
        ("C++", 2, "#include <iostream>\nusing namespace std;\n\nint main() {\n}\n"),
        ("C#", 1, "using System;\n\nnamespace App {\n    class P {\n    }\n}\n"),
        (
            "C#",
            2,
            "namespace App\n{\n    public class Program\n    {\n        static void Main(string[] args)\n        {\n        }\n    }\n}\n",
        ),
        ("Kotlin", 1, "fun main() {\n    println(\"hi\")\n}\n"),
        ("Kotlin", 2, "class A(val x: Int) {\n    fun f(): Int = x\n}\n"),
        ("Go", 2, "package main\n\nfunc main() {\n}\n"),
        ("Rust", 1, "fn main() {\n    let x = 1;\n}\n"),
        ("Rust", 2, "struct A {\n    x: i32,\n}\n\nimpl A {\n}\n"),
        ("Swift", 2, "import Foundation\n\nfunc f() -> Int {\n    return 1\n}\n"),
        ("PHP", 1, "<?php\necho 1;\n"),
        ("Ruby", 2, "class Dog\n  def bark\n    puts 'woof'\n  end\nend\n"),
        ("Lua", 2, "local x = 1\nlocal function f()\nend\n"),
        ("Shell", 2, "cd /tmp\nif [ -f x ]; then\n  echo hi\nfi\n"),
        ("PowerShell", 1, "$x = Get-ChildItem\n"),
        ("PowerShell", 2, "$name = \"a\"\nWrite-Host $name\n"),
        ("Batch", 2, "set X=1\necho %X%\n"),
        ("SQL", 1, "SELECT * FROM users;\n"),
        ("SQL", 1, "select * from users where id = 1;\n"),
        ("SQL", 1, "CREATE TABLE t (id int);\n"),
        ("HTML", 2, "<div>\n  <p>hi</p>\n</div>\n"),
        ("HTML", 1, "<html>\n<body>\n"),
        ("CSS", 2, "body {\n  margin: 0;\n}\n"),
        ("CSS", 2, ".card {\n  color: red;\n}\n"),
        ("YAML", 3, "name: x\nservices:\n  web:\n    image: a\n"),
        ("TOML", 2, "[package]\nname = \"x\"\n"),
        ("Markdown", 1, "# Title\n\nwords\n"),
        ("Markdown", 3, "Shopping\n\n## Food\n\n- [ ] eggs\n"),
        ("Dockerfile", 2, "FROM node:20\nRUN npm ci\n"),
        ("JSON", 1, "{\n  \"a\": 1\n}\n"),
    ];

    /// The line at which each of `TYPED` is first named, typing it a line at a time (and keeping the
    /// answer of the line before, as the editor does).
    fn named_at(text: &str, want: &str) -> (Option<usize>, Vec<String>) {
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let (mut prev, mut first, mut seen) = (0u8, None, Vec::new());
        for n in 1..=lines.len() {
            let s: Vec<u16> = lines[..n].concat().replace('\n', "\r\n").encode_utf16().collect();
            prev = detect(&s, prev);
            let name = syntax::lang_at(prev as usize).map_or("-", |l| l.name());
            seen.push(name.to_string());
            if name == want && first.is_none() {
                first = Some(n);
            }
        }
        (first, seen)
    }

    #[test]
    fn named_while_typing() {
        let mut late = Vec::new();
        for &(want, by, text) in TYPED {
            let (first, seen) = named_at(text, want);
            // named in time, and nothing else is said on the way or after
            let other = seen.iter().any(|x| x != "-" && x != want);
            if first.is_none_or(|n| n > by) || other {
                late.push(format!("{want} by line {by}: {seen:?} for {text:?}"));
            }
        }
        assert!(late.is_empty(), "\n{}", late.join("\n"));
    }

    #[test]
    fn key_follows_the_window() {
        let a: Vec<u16> = "abc".encode_utf16().collect();
        let b: Vec<u16> = "abd".encode_utf16().collect();
        assert_ne!(key(&a), key(&b));
        assert_ne!(key(&[]), 0);
        let mut long = vec![0x61u16; WINDOW + 10];
        let k = key(&long);
        long[WINDOW + 5] = 0x62;
        assert_eq!(key(&long), k);
    }
}
