//! One table of programming languages, and one scanner that reads them all.
//!
//! A language is a row in `PROFILES`: its file names, its words, how its comments and strings are
//! written, and how Format document may lay it out. The scanner turns text into tokens by that row.
//! Colouring (`colour`) and Format document (`tokens`, used by src/bracefmt.rs and src/blockfmt.rs)
//! read the same tokens, so what is coloured as a string is exactly what the formatter leaves alone.
//!
//! Nothing is kept between calls, and nothing here allocates except `tokens`, whose list is freed by
//! the formatter that asked for it.

use crate::syntax::{M_NORMAL, T, mode, set_mode};

pub type Fail = (usize, &'static str);

const CR: u16 = 13;
const LF: u16 = 10;

// ---- how a language is written (Profile::lex) ---------------------------------------------------------

/// `'x'` is a character.
pub const SQ_CHAR: u32 = 1 << 0;
/// `'...'` is a string.
pub const SQ_STR: u32 = 1 << 1;
/// `'name` is a word of its own (a Rust lifetime, a Scala symbol).
pub const LIFETIME: u32 = 1 << 2;
/// `` `...` `` is a string or a quoted name; it may run over lines.
pub const BT: u32 = 1 << 3;
/// `"""..."""` (and `'''...'''` where `'` makes strings).
pub const TRIPLE: u32 = 1 << 4;
/// Inside `"""` a backslash is just a backslash (Kotlin, Scala).
pub const TRIPLE_RAW: u32 = 1 << 5;
/// `r"..."`, `r#"..."#`, `br"..."` (Rust).
pub const RAW_RUST: u32 = 1 << 6;
/// `R"tag(...)tag"` and `1'000` (C++).
pub const RAW_CPP: u32 = 1 << 7;
/// `@"..."`, `$"...{x}..."`, `"""..."""` with any number of quotes (C#).
pub const CS_STR: u32 = 1 << 8;
/// `r'...'` and `r"..."` (Dart, Python).
pub const RAW_R: u32 = 1 << 9;
/// `#"..."#`, `\(...)` inside strings, `#/.../#` (Swift).
pub const SWIFT_STR: u32 = 1 << 10;
/// `\\` starts a string that runs to the end of the line (Zig).
pub const ZIG_STR: u32 = 1 << 11;
/// `${...}` inside `"..."` is code, with its own strings.
pub const INTERP: u32 = 1 << 12;
/// ... and inside `'...'` too (Dart).
pub const INTERP_SQ: u32 = 1 << 13;
/// ... but only in a string that has a word stuck to its front: `s"..."` (Scala).
pub const INTERP_PREFIX: u32 = 1 << 14;
/// `{$...}` inside strings, `<<<ID` here-documents, `<?php` and `?>`, `#[` is not a comment (PHP).
pub const PHP: u32 = 1 << 15;
/// `<<ID` and `<<-ID` here-documents.
pub const HEREDOC: u32 = 1 << 16;
/// A line that starts with `#` is a directive, and may go on after a backslash.
pub const PREPROC: u32 = 1 << 17;
/// Block comments nest.
pub const NEST: u32 = 1 << 18;
/// `$` is a letter.
pub const DOLLAR: u32 = 1 << 19;
/// `/.../` is a string where a value may start (Groovy).
pub const SLASHY: u32 = 1 << 20;
/// Any run of operator characters is one operator (Swift, Scala).
pub const OPCHARS: u32 = 1 << 21;
/// `"..."` may run over lines.
pub const ML_STR: u32 = 1 << 22;
/// `-` is a letter inside a word (HCL, CSS-like names).
pub const DASH: u32 = 1 << 23;
/// Words are matched without regard to case.
pub const NOCASE: u32 = 1 << 24;
/// `r"(...)"` (R).
pub const RAW_PAREN: u32 = 1 << 25;
/// `[[...]]`, `[=[...]=]` strings and `--[[...]]` comments (Lua).
pub const LUA: u32 = 1 << 26;
/// A string ends at the end of its line if it is not closed (so one odd quote can't run away).
pub const STR_EOL: u32 = 1 << 27;
/// `"` is doubled to write one inside a string, and a backslash is a backslash.
pub const DOUBLED: u32 = 1 << 28;
/// `%` words and here-documents of Ruby, `=begin` ... `=end`.
pub const RUBY: u32 = 1 << 29;
/// The shell: `$(...)`, `${...}`, here-documents, `#` only after a blank.
pub const SHELL: u32 = 1 << 30;
/// `@"..."@` here-strings, `` ` `` escapes, `$(...)` in strings (PowerShell).
pub const POSH: u32 = 1 << 31;

// ---- how Format document may lay it out (Profile::fmt) --------------------------------------------------

/// Statements end with `;`, and a line break means nothing: lines may be split after `;`, `{`, `}`.
pub const SEMI: u32 = 1 << 0;
/// `case` sits at the level of its `switch` (Go, Swift).
pub const CASE_FLAT: u32 = 1 << 1;
/// `public:` sits one step out (C++).
pub const ACCESS: u32 = 1 << 2;
/// Directives are indented with the code (C#).
pub const PRE_INDENT: u32 = 1 << 3;
/// One space after a comma, none before; none before `;`.
pub const SP_COMMA: u32 = 1 << 4;
/// A space each side of assignment, comparison and logical operators.
pub const SP_OPS: u32 = 1 << 5;
/// No space just inside `(...)` and `[...]`.
pub const SP_INNER: u32 = 1 << 6;
/// A space between `if`, `for`, `while`... and `(`.
pub const SP_KW: u32 = 1 << 7;
/// A space before `{` after `)` or a keyword, and between `}` and a word.
pub const SP_BRACE: u32 = 1 << 8;
/// A line that starts with `+` or `-` is not the rest of the line above (Objective-C methods).
pub const NO_PM: u32 = 1 << 9;
/// A line that starts with `|` is not the rest of the line above (Rust closures and patterns).
pub const NO_BAR: u32 = 1 << 10;
/// `switch` has no `case` labels to set out (PowerShell).
pub const NO_CASE: u32 = 1 << 11;
pub const SPACING: u32 = SP_COMMA | SP_OPS | SP_INNER | SP_KW | SP_BRACE;

/// Which formatter lays a language out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    /// Colours only.
    None,
    /// Blocks are in braces (src/bracefmt.rs).
    Brace,
    /// Blocks open and close with words: `do` ... `end`, `if` ... `fi` (src/blockfmt.rs).
    Words,
}

pub struct Profile {
    pub name: &'static str,
    /// For the Format > Syntax menu.
    pub menu: &'static str,
    /// File extensions, lower case, without the dot.
    pub exts: &'static [&'static str],
    /// Whole file names, lower case.
    pub files: &'static [&'static str],
    /// Keywords, with a space between.
    pub kw: &'static str,
    /// Built-in types and values.
    pub ty: &'static str,
    pub line: &'static [&'static str],
    pub block: &'static [(&'static str, &'static str)],
    pub lex: u32,
    pub engine: Engine,
    pub fmt: u32,
    /// Operators that get a space each side.
    pub spaced: &'static [&'static str],
    /// Words that take a space before `(` and whose one-line body is indented.
    pub ctrl: &'static str,
    /// The indent step when the file shows none: 0 is a tab, else that many spaces.
    pub indent: u8,
}

impl Profile {
    pub fn has(&self, f: u32) -> bool {
        self.lex & f != 0
    }
    pub fn lays(&self, f: u32) -> bool {
        self.fmt & f != 0
    }
}

const OPS_C: &[&str] = &[
    "=", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "=>", "===", "!==", "??", "??=",
];
const OPS_CPP: &[&str] = &["=", "==", "!=", "<=", ">=", "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>="];
const OPS_ARROW: &[&str] = &[
    "=", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", ">>>=", "=>", "->", "===",
    "!==", "??", "?:", ":=",
];
const OPS_RUST: &[&str] = &["=", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "=>", "->"];
const CTRL_C: &str = "if for while switch catch";

const C_KW: &str = "auto break case const continue default do else enum extern for goto if inline register restrict return sizeof static \
                    struct switch typedef union volatile while _Alignas _Alignof _Atomic _Generic _Noreturn _Static_assert _Thread_local";
const C_TY: &str = "void char short int long float double signed unsigned bool _Bool size_t ssize_t int8_t int16_t int32_t int64_t uint8_t \
                    uint16_t uint32_t uint64_t uintptr_t intptr_t ptrdiff_t wchar_t FILE NULL true false";
const CPP_KW: &str = "alignas alignof and and_eq asm auto bitand bitor break case catch class co_await co_return co_yield compl concept const \
                      const_cast consteval constexpr constinit continue decltype default delete do dynamic_cast else enum explicit export \
                      extern final for friend goto if import inline module mutable namespace new noexcept not not_eq operator or or_eq \
                      override private protected public register reinterpret_cast requires return sizeof static static_assert static_cast \
                      struct switch template this thread_local throw try typedef typeid typename union using virtual volatile while xor xor_eq";
const CPP_TY: &str = "void char char8_t char16_t char32_t wchar_t short int long float double signed unsigned bool size_t int8_t int16_t \
                      int32_t int64_t uint8_t uint16_t uint32_t uint64_t uintptr_t intptr_t ptrdiff_t nullptr NULL true false std string \
                      vector map set";
const CS_KW: &str = "abstract add alias and as ascending async await base break case catch checked class const continue default delegate \
                     descending do else enum event explicit extern finally fixed for foreach from get global goto group if implicit in init \
                     interface internal into is join let lock nameof namespace new not notnull on operator or orderby out override params \
                     partial private protected public readonly record ref remove required return scoped sealed select set sizeof stackalloc \
                     static struct switch this throw try typeof unchecked unmanaged unsafe using value var virtual volatile when where while \
                     with yield";
const CS_TY: &str = "bool byte char decimal double dynamic float int long nint nuint object sbyte short string uint ulong ushort void null \
                     true false";
const JAVA_KW: &str = "abstract assert break case catch class const continue default do else enum exports extends final finally for goto if \
                       implements import instanceof interface module native new non-sealed open opens package permits private protected \
                       provides public record requires return sealed static strictfp super switch synchronized this throw throws to \
                       transient transitive try uses var volatile while with yield";
const JAVA_TY: &str = "boolean byte char double float int long short void null true false String Object Integer Long Double Boolean";
const KOTLIN_KW: &str = "abstract actual annotation as break by catch class companion const constructor continue crossinline data delegate \
                         do dynamic else enum expect external field file final finally for fun get if import in infix init inline inner \
                         interface internal is it lateinit noinline object open operator out override package param private property \
                         protected public receiver reified return sealed set setparam super suspend tailrec this throw try typealias \
                         typeof val value var vararg when where while";
const KOTLIN_TY: &str = "Any Array Boolean Byte Char Double Float Int List Long Map MutableList MutableMap MutableSet Nothing Pair Set Short \
                         String Unit null true false";
const GO_KW: &str = "break case chan const continue default defer else fallthrough for func go goto if import interface map package range \
                     return select struct switch type var";
const GO_TY: &str = "any bool byte comparable complex128 complex64 error float32 float64 int int16 int32 int64 int8 rune string uint uint16 \
                     uint32 uint64 uint8 uintptr nil true false iota append cap close copy delete len make new panic print println recover";
const RUST_KW: &str = "as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref \
                       return self Self static struct super trait type union unsafe use where while macro_rules";
const RUST_TY: &str = "bool char f32 f64 i128 i16 i32 i64 i8 isize str u128 u16 u32 u64 u8 usize String Vec Option Result Box Some None Ok \
                       Err true false";
const SWIFT_KW: &str = "actor any as associatedtype async await break case catch class continue convenience default defer deinit didSet do \
                        dynamic else enum extension fallthrough fileprivate final for func get guard if import in indirect infix init inout \
                        internal is lazy let mutating nonisolated nonmutating open operator optional override postfix precedencegroup \
                        prefix private protocol public repeat required rethrows return self Self set some static struct subscript super \
                        switch throw throws try typealias unowned var weak where while willSet";
const SWIFT_TY: &str = "Any AnyObject Array Bool Character Dictionary Double Float Int Int16 Int32 Int64 Int8 Never Optional Set String UInt \
                        UInt16 UInt32 UInt64 UInt8 Void nil true false";
const DART_KW: &str = "abstract as assert async await base break case catch class const continue covariant default deferred do dynamic else \
                       enum export extends extension external factory final finally for Function get hide if implements import in \
                       interface is late library mixin new on operator part required rethrow return sealed set show static super switch \
                       sync this throw try typedef var when while with yield";
const DART_TY: &str = "bool double dynamic int List Map Never Null num Object Set String void null true false";
const SCALA_KW: &str = "abstract case catch class def derives do else end enum export extends extension final finally for forSome given if \
                        implicit import inline lazy match new object opaque open override package private protected return sealed super \
                        then this throw trait transparent try type using val var while with yield";
const SCALA_TY: &str = "Any AnyRef AnyVal Array Boolean Byte Char Double Float Int List Long Map Nil None Nothing Null Option Seq Set Short \
                        Some String Unit null true false";
const PHP_KW: &str = "abstract and array as break callable case catch class clone const continue declare default do echo else elseif empty \
                      enddeclare endfor endforeach endif endswitch endwhile enum eval exit extends final finally fn for foreach function \
                      global goto if implements include include_once instanceof insteadof interface isset list match namespace new or \
                      print private protected public readonly require require_once return static switch throw trait try unset use var \
                      while xor yield";
const PHP_TY: &str = "bool false float int iterable mixed never null object self parent string true void NULL TRUE FALSE";
const GROOVY_KW: &str = "abstract as assert break case catch class const continue def default do else enum extends final finally for goto if \
                         implements import in instanceof interface native new package private protected public return static super switch \
                         synchronized this throw throws trait transient try var volatile while";
const OBJC_KW: &str = "auto break case const continue default do else enum extern for goto if inline register restrict return sizeof static \
                       struct switch typedef union volatile while self super in out inout bycopy byref oneway interface implementation \
                       protocol end private protected public package property synthesize dynamic optional required class selector \
                       encode try catch finally throw synchronized autoreleasepool import";
const OBJC_TY: &str = "void char short int long float double signed unsigned BOOL bool id instancetype Class SEL IMP NSInteger NSUInteger \
                       CGFloat NSString NSArray NSDictionary NSObject nil Nil NULL YES NO true false";
const ZIG_KW: &str = "addrspace align allowzero and anyframe anytype asm async await break callconv catch comptime const continue defer else \
                      enum errdefer error export extern fn for if inline linksection noalias noinline nosuspend opaque or orelse packed pub \
                      resume return struct suspend switch test threadlocal try union unreachable usingnamespace var volatile while";
const ZIG_TY: &str = "anyerror anyopaque bool c_int c_long c_uint c_ulong comptime_float comptime_int f16 f32 f64 f128 i8 i16 i32 i64 i128 \
                      isize noreturn type u8 u16 u32 u64 u128 usize void null undefined true false";
const GLSL_KW: &str = "attribute break case cbuffer centroid const continue default discard do else flat for highp if in inout invariant \
                       layout lowp mediump noperspective out precision register return smooth struct switch technique pass uniform varying \
                       while fn let var loop";
const GLSL_TY: &str = "bool bvec2 bvec3 bvec4 double dvec2 dvec3 dvec4 float float2 float3 float4 float4x4 float3x3 half int ivec2 ivec3 \
                       ivec4 mat2 mat3 mat4 sampler1D sampler2D sampler3D samplerCube sampler2DShadow Texture2D SamplerState uint uvec2 \
                       uvec3 uvec4 vec2 vec3 vec4 void true false f32 i32 u32";
const PROTO_KW: &str = "enum extend extensions group import map message oneof option optional package public repeated required reserved \
                        returns rpc service stream syntax to weak edition";
const PROTO_TY: &str =
    "bool bytes double fixed32 fixed64 float int32 int64 sfixed32 sfixed64 sint32 sint64 string uint32 uint64 true false";
const GQL_KW: &str = "directive enum extend fragment implements input interface mutation on query repeatable scalar schema subscription \
                      type union";
const GQL_TY: &str = "Boolean Float ID Int String true false null";
const HCL_KW: &str = "data dynamic for_each in locals module moved output provider resource terraform variable if for else endif endfor \
                      import check";
const HCL_TY: &str = "any bool list map number object set string tuple null true false";
const SOL_KW: &str = "abstract anonymous as assembly break calldata catch constant constructor continue contract delete do else emit enum \
                      error event external fallback for from function if immutable import indexed interface internal is library mapping \
                      memory modifier new override payable pragma private public pure receive return returns revert storage struct this \
                      throw try type unchecked using view virtual while";
const SOL_TY: &str = "address bool bytes bytes32 int int256 string uint uint256 uint8 true false";
const R_KW: &str = "break else for function if in next repeat return while library require";
const R_TY: &str = "TRUE FALSE NULL NA NaN Inf T F";

const LUA_KW: &str = "and break do else elseif end for function goto if in local not or repeat return then until while";
const LUA_TY: &str = "nil true false self string table math io os coroutine pairs ipairs print require tostring tonumber type setmetatable \
                      getmetatable pcall error assert select next unpack";
const RUBY_KW: &str = "alias and begin BEGIN break case class def defined? do else elsif end END ensure for if in module next not or redo \
                       rescue retry return self super then undef unless until when while yield require require_relative include extend \
                       attr_reader attr_writer attr_accessor private protected public raise loop lambda proc puts";
const RUBY_TY: &str = "nil true false Array Hash String Symbol Integer Float Object Kernel Struct Proc Range Regexp Time Comparable \
                       Enumerable __FILE__ __LINE__ __dir__ __method__";
const SH_KW: &str = "if then else elif fi for while until do done case esac in select function time coproc return exit break continue \
                     local export readonly declare typeset unset shift source alias eval exec trap set";
const SH_TY: &str = "echo printf read cd pwd test true false";
const CMAKE_KW: &str = "if elseif else endif foreach endforeach while endwhile function endfunction macro endmacro block endblock return \
                        break continue set unset option include project cmake_minimum_required add_executable add_library \
                        add_subdirectory add_custom_command add_custom_target add_dependencies add_definitions add_compile_options \
                        add_compile_definitions add_test target_link_libraries target_include_directories target_compile_definitions \
                        target_compile_options target_compile_features target_sources find_package find_library find_path find_program \
                        message install configure_file list string file math get_filename_component set_target_properties \
                        set_property get_property include_directories link_directories link_libraries enable_testing enable_language";
const CMAKE_TY: &str = "ON OFF TRUE FALSE AND OR NOT STREQUAL MATCHES EQUAL LESS GREATER DEFINED EXISTS VERSION_LESS VERSION_GREATER \
                        VERSION_EQUAL PUBLIC PRIVATE INTERFACE REQUIRED STATIC SHARED MODULE OBJECT TARGET COMMAND IN LISTS ITEMS \
                        CACHE STRING BOOL PATH FILEPATH INTERNAL FORCE PARENT_SCOPE STATUS WARNING FATAL_ERROR APPEND";
const PERL_KW: &str = "and cmp continue do else elsif eq for foreach ge gt if last le local lt my ne next no not or our package redo \
                       require return sub unless until use while xor print die warn shift push pop keys values defined ref bless";
const MAKE_KW: &str = "ifeq ifneq ifdef ifndef else endif include define endef export unexport override vpath";
const DOCKER_KW: &str = "FROM RUN CMD LABEL MAINTAINER EXPOSE ENV ADD COPY ENTRYPOINT VOLUME USER WORKDIR ARG ONBUILD STOPSIGNAL \
                         HEALTHCHECK SHELL AS";
const HASKELL_KW: &str = "case class data default deriving do else forall foreign if import in infix infixl infixr instance let module \
                          newtype of qualified then type where as hiding family";
const HASKELL_TY: &str = "Bool Char Double Either Float IO Int Integer Maybe Ordering String True False Nothing Just Left Right";
const PS_KW: &str = "begin break catch class continue data do dynamicparam else elseif end enum exit filter finally for foreach \
                     function if in param process return switch throw trap try until using while";

/// PowerShell has its own colours (src/langs.rs); this is how its formatter reads it.
pub static POWERSHELL: Profile = Profile {
    name: "PowerShell",
    menu: "",
    exts: &[],
    files: &[],
    kw: PS_KW,
    ty: "",
    line: &["#"],
    block: &[("<#", "#>")],
    lex: POSH | SQ_STR | ML_STR | NOCASE | DASH | DOLLAR,
    engine: Engine::Brace,
    fmt: NO_PM | NO_CASE | SP_KW | SP_BRACE,
    spaced: &[],
    ctrl: "if elseif while for foreach switch catch",
    indent: 4,
};

/// The languages, in the order of the Format > Syntax menu after the built-in ones. A tab's choice is
/// kept in its session record as a place in that menu, so new languages go at the end.
pub static PROFILES: &[Profile] = &[
    Profile {
        name: "C",
        menu: "C",
        exts: &["c"],
        files: &[],
        kw: C_KW,
        ty: C_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_CHAR | PREPROC,
        engine: Engine::Brace,
        fmt: SEMI | SPACING,
        spaced: OPS_CPP,
        ctrl: CTRL_C,
        indent: 4,
    },
    Profile {
        name: "C++",
        menu: "C++",
        exts: &["cpp", "cc", "cxx", "c++", "hpp", "hh", "hxx", "h++", "h", "inl", "ipp", "tpp", "ino", "cu", "cuh"],
        files: &[],
        kw: CPP_KW,
        ty: CPP_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_CHAR | PREPROC | RAW_CPP,
        engine: Engine::Brace,
        fmt: SEMI | SPACING | ACCESS,
        spaced: OPS_CPP,
        ctrl: CTRL_C,
        indent: 4,
    },
    Profile {
        name: "C#",
        menu: "C#",
        exts: &["cs", "csx"],
        files: &[],
        kw: CS_KW,
        ty: CS_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_CHAR | PREPROC | CS_STR,
        engine: Engine::Brace,
        fmt: SEMI | SPACING | PRE_INDENT,
        spaced: OPS_C,
        ctrl: "if for foreach while switch catch lock using fixed",
        indent: 4,
    },
    Profile {
        name: "Java",
        menu: "Java",
        exts: &["java", "jav"],
        files: &[],
        kw: JAVA_KW,
        ty: JAVA_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_CHAR | TRIPLE | DOLLAR,
        engine: Engine::Brace,
        fmt: SEMI | SPACING,
        spaced: OPS_ARROW,
        ctrl: "if for while switch catch synchronized",
        indent: 4,
    },
    Profile {
        name: "Kotlin",
        menu: "Kotlin",
        exts: &["kt", "kts", "ktm"],
        files: &[],
        kw: KOTLIN_KW,
        ty: KOTLIN_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_CHAR | TRIPLE | TRIPLE_RAW | INTERP | NEST | BT | STR_EOL,
        engine: Engine::Brace,
        fmt: SPACING,
        spaced: OPS_ARROW,
        ctrl: "if for while when catch",
        indent: 4,
    },
    Profile {
        name: "Go",
        menu: "Go",
        exts: &["go"],
        files: &[],
        kw: GO_KW,
        ty: GO_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_CHAR | BT,
        engine: Engine::Brace,
        fmt: CASE_FLAT | SP_COMMA | SP_OPS | SP_INNER,
        spaced: &["=", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", ":="],
        ctrl: "",
        indent: 0,
    },
    Profile {
        name: "Rust",
        menu: "Rust",
        exts: &["rs"],
        files: &[],
        kw: RUST_KW,
        ty: RUST_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_CHAR | LIFETIME | RAW_RUST | NEST | ML_STR,
        engine: Engine::Brace,
        fmt: SEMI | SPACING | NO_BAR,
        spaced: OPS_RUST,
        ctrl: "",
        indent: 4,
    },
    Profile {
        name: "Swift",
        menu: "Swift",
        exts: &["swift"],
        files: &[],
        kw: SWIFT_KW,
        ty: SWIFT_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: TRIPLE | SWIFT_STR | NEST | OPCHARS | BT | STR_EOL,
        engine: Engine::Brace,
        fmt: CASE_FLAT | SPACING,
        spaced: &["=", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "->", "??", "===", "!=="],
        ctrl: "if for while switch catch guard",
        indent: 4,
    },
    Profile {
        name: "Dart",
        menu: "Dart",
        exts: &["dart"],
        files: &[],
        kw: DART_KW,
        ty: DART_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_STR | TRIPLE | RAW_R | INTERP | INTERP_SQ | NEST | DOLLAR,
        engine: Engine::Brace,
        fmt: SEMI | SPACING,
        spaced: OPS_C,
        ctrl: CTRL_C,
        indent: 2,
    },
    Profile {
        name: "Scala",
        menu: "Scala",
        exts: &["scala", "sc", "sbt"],
        files: &[],
        kw: SCALA_KW,
        ty: SCALA_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_CHAR | LIFETIME | TRIPLE | TRIPLE_RAW | INTERP | INTERP_PREFIX | NEST | OPCHARS | BT | DOLLAR,
        engine: Engine::Brace,
        fmt: SP_COMMA | SP_INNER | SP_KW | SP_BRACE,
        spaced: &[],
        ctrl: "if for while match catch",
        indent: 2,
    },
    Profile {
        name: "PHP",
        menu: "PHP",
        exts: &["php", "php3", "php4", "php5", "php7", "php8", "phtml", "phpt"],
        files: &[],
        kw: PHP_KW,
        ty: PHP_TY,
        line: &["//", "#"],
        block: &[("/*", "*/")],
        lex: SQ_STR | PHP | DOLLAR | ML_STR,
        engine: Engine::Brace,
        fmt: SEMI | SPACING,
        spaced: &[
            "=", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", ".=", "&=", "|=", "^=", "<<=", ">>=", "=>", "===",
            "!==", "??", "??=", "<=>",
        ],
        ctrl: "if elseif for foreach while switch catch match",
        indent: 4,
    },
    Profile {
        name: "Groovy",
        menu: "Groovy / Gradle",
        exts: &["groovy", "gradle", "gvy", "gy", "gsh"],
        files: &["jenkinsfile"],
        kw: GROOVY_KW,
        ty: JAVA_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_STR | TRIPLE | INTERP | DOLLAR | SLASHY,
        engine: Engine::Brace,
        fmt: SP_COMMA | SP_INNER | SP_KW | SP_BRACE,
        spaced: &[],
        ctrl: "if for while switch catch",
        indent: 4,
    },
    Profile {
        name: "Objective-C",
        menu: "Objective-C",
        exts: &["m", "mm"],
        files: &[],
        kw: OBJC_KW,
        ty: OBJC_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_CHAR | PREPROC,
        engine: Engine::Brace,
        fmt: SEMI | SPACING | NO_PM,
        spaced: OPS_CPP,
        ctrl: CTRL_C,
        indent: 4,
    },
    Profile {
        name: "Zig",
        menu: "Zig",
        exts: &["zig", "zon"],
        files: &[],
        kw: ZIG_KW,
        ty: ZIG_TY,
        line: &["//"],
        block: &[],
        lex: SQ_CHAR | ZIG_STR,
        engine: Engine::Brace,
        fmt: SEMI | SPACING,
        spaced: OPS_RUST,
        ctrl: "if for while switch catch",
        indent: 4,
    },
    Profile {
        name: "Shader",
        menu: "Shader (GLSL / HLSL / WGSL)",
        exts: &[
            "glsl", "vert", "frag", "geom", "comp", "tesc", "tese", "vsh", "fsh", "hlsl", "hlsli", "fx", "fxh", "wgsl", "metal", "shader",
            "cg", "cginc",
        ],
        files: &[],
        kw: GLSL_KW,
        ty: GLSL_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: PREPROC,
        engine: Engine::Brace,
        fmt: SEMI | SPACING,
        spaced: OPS_CPP,
        ctrl: CTRL_C,
        indent: 4,
    },
    Profile {
        name: "Protocol Buffers",
        menu: "Protocol Buffers",
        exts: &["proto"],
        files: &[],
        kw: PROTO_KW,
        ty: PROTO_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_STR,
        engine: Engine::Brace,
        fmt: SEMI | SP_COMMA | SP_OPS | SP_INNER | SP_BRACE,
        spaced: &["="],
        ctrl: "",
        indent: 2,
    },
    Profile {
        name: "GraphQL",
        menu: "GraphQL",
        exts: &["graphql", "gql", "graphqls"],
        files: &[],
        kw: GQL_KW,
        ty: GQL_TY,
        line: &["#"],
        block: &[],
        lex: TRIPLE,
        engine: Engine::Brace,
        fmt: SP_COMMA | SP_OPS | SP_INNER | SP_BRACE,
        spaced: &["="],
        ctrl: "",
        indent: 2,
    },
    Profile {
        name: "Terraform",
        menu: "Terraform / HCL",
        exts: &["tf", "tfvars", "hcl", "nomad"],
        files: &[],
        kw: HCL_KW,
        ty: HCL_TY,
        line: &["#", "//"],
        block: &[("/*", "*/")],
        lex: INTERP | HEREDOC | DASH,
        engine: Engine::Brace,
        fmt: SP_COMMA | SP_INNER | SP_BRACE,
        spaced: &[],
        ctrl: "",
        indent: 2,
    },
    Profile {
        name: "Solidity",
        menu: "Solidity",
        exts: &["sol"],
        files: &[],
        kw: SOL_KW,
        ty: SOL_TY,
        line: &["//"],
        block: &[("/*", "*/")],
        lex: SQ_STR,
        engine: Engine::Brace,
        fmt: SEMI | SPACING,
        spaced: OPS_CPP,
        ctrl: CTRL_C,
        indent: 4,
    },
    Profile {
        name: "R",
        menu: "R",
        exts: &["r", "rprofile"],
        files: &[".rprofile"],
        kw: R_KW,
        ty: R_TY,
        line: &["#"],
        block: &[],
        lex: SQ_STR | ML_STR | BT | RAW_PAREN,
        engine: Engine::Brace,
        fmt: SP_COMMA | SP_KW,
        spaced: &[],
        ctrl: "if for while",
        indent: 2,
    },
    Profile {
        name: "Lua",
        menu: "Lua",
        exts: &["lua", "luau", "rockspec"],
        files: &[],
        kw: LUA_KW,
        ty: LUA_TY,
        line: &["--"],
        block: &[],
        lex: SQ_STR | LUA,
        engine: Engine::Words,
        fmt: 0,
        spaced: &[],
        ctrl: "",
        indent: 4,
    },
    Profile {
        name: "Ruby",
        menu: "Ruby",
        exts: &["rb", "rake", "gemspec", "ru", "podspec"],
        files: &["rakefile", "gemfile", "podfile", "vagrantfile", "fastfile", "brewfile"],
        kw: RUBY_KW,
        ty: RUBY_TY,
        line: &["#"],
        block: &[],
        lex: SQ_STR | ML_STR | BT | RUBY | HEREDOC | SLASHY,
        engine: Engine::Words,
        fmt: 0,
        spaced: &[],
        ctrl: "",
        indent: 2,
    },
    Profile {
        name: "Shell",
        menu: "Shell script",
        exts: &["sh", "bash", "zsh", "ksh", "bashrc", "zshrc", "profile", "bash_profile", "bash_aliases", "zprofile", "zshenv"],
        files: &[".bashrc", ".zshrc", ".profile", ".bash_profile", ".bash_aliases", ".zprofile", ".zshenv", "pkgbuild", "apkbuild"],
        kw: SH_KW,
        ty: SH_TY,
        line: &["#"],
        block: &[],
        lex: SHELL | HEREDOC | SQ_STR | ML_STR | BT | DOLLAR | DASH,
        engine: Engine::Words,
        fmt: 0,
        spaced: &[],
        ctrl: "",
        indent: 4,
    },
    Profile {
        name: "CMake",
        menu: "CMake",
        exts: &["cmake"],
        files: &["cmakelists.txt"],
        kw: CMAKE_KW,
        ty: CMAKE_TY,
        line: &["#"],
        block: &[],
        lex: ML_STR | NOCASE | LUA,
        engine: Engine::Words,
        fmt: 0,
        spaced: &[],
        ctrl: "",
        indent: 2,
    },
    Profile {
        name: "Perl",
        menu: "Perl",
        exts: &["pl", "pm", "t"],
        files: &[],
        kw: PERL_KW,
        ty: "",
        line: &["#"],
        block: &[],
        lex: SQ_STR | STR_EOL | DOLLAR,
        engine: Engine::None,
        fmt: 0,
        spaced: &[],
        ctrl: "",
        indent: 4,
    },
    Profile {
        name: "Makefile",
        menu: "Makefile",
        exts: &["mk", "mak", "make"],
        files: &["makefile", "gnumakefile"],
        kw: MAKE_KW,
        ty: "",
        line: &["#"],
        block: &[],
        lex: SQ_STR | STR_EOL | DASH,
        engine: Engine::None,
        fmt: 0,
        spaced: &[],
        ctrl: "",
        indent: 0,
    },
    Profile {
        name: "Dockerfile",
        menu: "Dockerfile",
        exts: &["dockerfile", "containerfile"],
        files: &["dockerfile", "containerfile"],
        kw: DOCKER_KW,
        ty: "",
        line: &["#"],
        block: &[],
        lex: SQ_STR | STR_EOL | DASH,
        engine: Engine::None,
        fmt: 0,
        spaced: &[],
        ctrl: "",
        indent: 4,
    },
    Profile {
        name: "Haskell",
        menu: "Haskell",
        exts: &["hs", "lhs"],
        files: &[],
        kw: HASKELL_KW,
        ty: HASKELL_TY,
        line: &["--"],
        block: &[("{-", "-}")],
        lex: SQ_CHAR | NEST | STR_EOL,
        engine: Engine::None,
        fmt: 0,
        spaced: &[],
        ctrl: "",
        indent: 2,
    },
];

/// The language of a file name (lower case), if it is one of these.
pub fn by_name(name: &str, ext: &str) -> Option<u8> {
    PROFILES.iter().position(|p| (!ext.is_empty() && p.exts.contains(&ext)) || p.files.contains(&name)).map(|i| i as u8)
}

// ---- characters -----------------------------------------------------------------------------------------

pub fn c(s: &[u16], i: usize) -> u16 {
    s.get(i).copied().unwrap_or(0)
}
pub fn starts(s: &[u16], i: usize, w: &str) -> bool {
    w.bytes().enumerate().all(|(k, b)| s.get(i + k) == Some(&(b as u16)))
}
fn starts_nc(s: &[u16], i: usize, w: &str) -> bool {
    w.bytes().enumerate().all(|(k, b)| s.get(i + k).is_some_and(|&x| x < 128 && (x as u8).eq_ignore_ascii_case(&b)))
}
/// Blank inside a line.
pub fn blank(ch: u16) -> bool {
    matches!(ch, 0x20 | 0x09 | 0x0B | 0x0C | 0xA0 | 0xFEFF)
}
pub fn eol(ch: u16) -> bool {
    ch == CR || ch == LF
}
fn digit(ch: u16) -> bool {
    (0x30..=0x39).contains(&ch)
}
fn alnum(ch: u16) -> bool {
    ch < 128 && (ch as u8).is_ascii_alphanumeric()
}
fn id_start(p: &Profile, ch: u16) -> bool {
    (ch < 128 && ((ch as u8).is_ascii_alphabetic() || ch == b'_' as u16 || (ch == b'$' as u16 && p.has(DOLLAR))))
        || (ch >= 0x80 && !blank(ch) && ch != 0x2028 && ch != 0x2029)
}
fn id_char(p: &Profile, ch: u16) -> bool {
    id_start(p, ch) || digit(ch)
}
fn line_end(s: &[u16], i: usize, lim: usize) -> usize {
    (i..lim.min(s.len())).find(|&k| eol(s[k])).unwrap_or(lim.min(s.len()))
}

/// Is `w` one of the words of `list` (words with a space between)?
pub fn has_word(list: &str, s: &[u16], nocase: bool) -> bool {
    if s.is_empty() || s.len() > 32 {
        return false;
    }
    list.split(' ').any(|k| {
        k.len() == s.len()
            && k.bytes().zip(s).all(|(x, &y)| y < 128 && if nocase { x.eq_ignore_ascii_case(&(y as u8)) } else { x == y as u8 })
    })
}
pub fn is_word(s: &[u16], a: usize, b: usize, w: &str) -> bool {
    b - a == w.len() && starts(s, a, w)
}

// ---- tokens ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum K {
    Word,
    Num,
    Str,
    /// A comment that ends with its line.
    LineC,
    BlockC,
    /// A directive: one whole line (and the lines it continues on), kept as it is.
    Pre,
    P,
}

#[derive(Clone, Copy, Debug)]
pub struct Tok {
    pub k: K,
    pub a: u32,
    pub b: u32,
    /// line breaks before it (2 = a blank line or more)
    pub nl: u8,
    /// blanks before it
    pub sp: bool,
}

impl Tok {
    pub fn text<'a>(&self, s: &'a [u16]) -> &'a [u16] {
        &s[self.a as usize..self.b as usize]
    }
    pub fn is(&self, s: &[u16], w: &str) -> bool {
        is_word(s, self.a as usize, self.b as usize, w)
    }
    pub fn p(&self, s: &[u16], w: &str) -> bool {
        self.k == K::P && self.is(s, w)
    }
}

const NEVER_STR: &str = "a string that never ends";
const NEVER_COMMENT: &str = "a comment that never ends";
const TOO_DEEP: &str = "strings inside strings, too deep to read";

/// Operators of more than one character, longest first.
const OPS: &[&str] = &[
    ">>>=", "<<<=", "...", "..=", "..<", "===", "!==", "**=", "&&=", "||=", "??=", "<=>", "<<=", ">>=", ">>>", "==~", "//=", "->", "=>",
    "==", "!=", "<=", ">=", "&&", "||", "??", "?.", "?:", "!!", "::", "..", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    ".=", "<<", ">>", ":=", "<-", "**", "|>", "=~", "!~", "~=", "<>",
];

/// What the scanner needs to know about the place it is at.
#[derive(Clone, Copy)]
pub struct At {
    /// first thing on its line
    pub bol: bool,
    /// may a value start here (so `/` opens a regular expression)?
    pub value: bool,
    /// was there a blank or a line break before it?
    pub gap: bool,
}

struct Lx<'a> {
    p: &'a Profile,
    s: &'a [u16],
    /// reading stops here: past it a construct counts as not closed
    lim: usize,
}

impl Lx<'_> {
    fn c(&self, i: usize) -> u16 {
        if i < self.lim { self.s[i] } else { 0 }
    }
    fn starts(&self, i: usize, w: &str) -> bool {
        i + w.len() <= self.lim && starts(self.s, i, w)
    }
    fn eol(&self, i: usize) -> usize {
        line_end(self.s, i, self.lim)
    }
    fn find(&self, from: usize, w: &str) -> Option<usize> {
        (from..self.lim).find(|&k| self.starts(k, w))
    }

    /// Past code up to the `close` that matches: `${ ... }` in a string, with strings of its own.
    fn balanced(&self, mut i: usize, open: u16, close: u16, depth: u8) -> Result<usize, Fail> {
        if depth > 12 {
            return Err((i, TOO_DEEP));
        }
        let from = i;
        let mut n = 0usize;
        while i < self.lim {
            let ch = self.s[i];
            if blank(ch) || eol(ch) {
                i += 1;
                continue;
            }
            if ch == close {
                if n == 0 {
                    return Ok(i + 1);
                }
                n -= 1;
                i += 1;
                continue;
            }
            if ch == open {
                n += 1;
                i += 1;
                continue;
            }
            let gap = i == from || blank(self.s[i - 1]) || eol(self.s[i - 1]);
            let (_, e) = self.token(i, At { bol: false, value: true, gap }, depth + 1)?;
            i = e.max(i + 1);
        }
        Err((from, NEVER_STR))
    }

    /// The end of a shell's `${...}`, from just inside it.
    fn shell_brace(&self, from: usize) -> Result<usize, Fail> {
        let s = self.s;
        let (mut k, mut n) = (from, 1usize);
        while k < self.lim {
            match s[k] {
                0x5C => k += 1,
                0x7B => n += 1,
                0x7D => {
                    n -= 1;
                    if n == 0 {
                        return Ok(k + 1);
                    }
                }
                q @ (0x22 | 0x27) => {
                    k += 1;
                    while k < self.lim && s[k] != q {
                        k += if s[k] == 0x5C && q == 0x22 { 2 } else { 1 };
                    }
                }
                _ => {}
            }
            k += 1;
        }
        Err((from, NEVER_STR))
    }

    /// A quoted string from its opening quote at `i`. `multi`: may it run over lines? `esc`: is a
    /// backslash an escape? `interp`: is `${...}` code?
    fn quoted(&self, i: usize, q: u16, multi: bool, esc: bool, interp: bool, depth: u8) -> Result<usize, Fail> {
        let p = self.p;
        let mut j = i + 1;
        while j < self.lim {
            let ch = self.s[j];
            if ch == q {
                if p.has(DOUBLED) && self.c(j + 1) == q {
                    j += 2;
                    continue;
                }
                return Ok(j + 1);
            }
            if eol(ch) && !multi {
                return if p.has(STR_EOL) { Ok(j) } else { Err((i, NEVER_STR)) };
            }
            if ch == 0x5C && esc {
                if p.has(SWIFT_STR) && self.c(j + 1) == b'(' as u16 {
                    j = self.balanced(j + 2, b'(' as u16, b')' as u16, depth)?;
                    continue;
                }
                j += if self.c(j + 1) == CR && self.c(j + 2) == LF { 3 } else { 2 };
                continue;
            }
            if ch == 0x60 && p.has(POSH) && q == b'"' as u16 {
                j += 2;
                continue;
            }
            if interp && ch == b'$' as u16 && self.c(j + 1) == b'{' as u16 {
                j = if p.has(SHELL) { self.shell_brace(j + 2)? } else { self.balanced(j + 2, b'{' as u16, b'}' as u16, depth)? };
                continue;
            }
            if interp && ch == b'%' as u16 && self.c(j + 1) == b'{' as u16 && p.has(HEREDOC) {
                j = self.balanced(j + 2, b'{' as u16, b'}' as u16, depth)?;
                continue;
            }
            if interp && ch == b'$' as u16 && self.c(j + 1) == b'(' as u16 && (p.has(SHELL) || p.has(POSH)) {
                j = self.balanced(j + 2, b'(' as u16, b')' as u16, depth)?;
                continue;
            }
            if interp && ch == b'`' as u16 && p.has(SHELL) {
                j = (j + 1..self.lim).find(|&k| self.s[k] == b'`' as u16 && self.s[k - 1] != 0x5C).ok_or((i, NEVER_STR))? + 1;
                continue;
            }
            if ch == b'{' as u16 && self.c(j + 1) == b'$' as u16 && p.has(PHP) && q == b'"' as u16 {
                j = self.balanced(j + 1, b'{' as u16, b'}' as u16, depth)?;
                continue;
            }
            if ch == b'#' as u16 && self.c(j + 1) == b'{' as u16 && p.has(RUBY) && interp {
                j = self.balanced(j + 2, b'{' as u16, b'}' as u16, depth)?;
                continue;
            }
            j += 1;
        }
        Err((i, NEVER_STR))
    }

    /// `"""..."""` from its first quote.
    fn triple(&self, i: usize, q: u16, depth: u8) -> Result<usize, Fail> {
        let p = self.p;
        let raw = p.has(TRIPLE_RAW);
        let interp = (q == b'"' as u16 && p.has(INTERP) && !p.has(INTERP_PREFIX))
            || (q == b'\'' as u16 && p.has(INTERP_SQ))
            || (p.has(INTERP_PREFIX) && i > 0 && id_char(p, self.s[i - 1]));
        let mut j = i + 3;
        while j < self.lim {
            let ch = self.s[j];
            if ch == q && self.c(j + 1) == q && self.c(j + 2) == q {
                j += 3;
                if raw {
                    while self.c(j) == q {
                        j += 1;
                    }
                }
                return Ok(j);
            }
            if ch == 0x5C && !raw {
                if p.has(SWIFT_STR) && self.c(j + 1) == b'(' as u16 {
                    j = self.balanced(j + 2, b'(' as u16, b')' as u16, depth)?;
                    continue;
                }
                j += 2;
                continue;
            }
            if interp && ch == b'$' as u16 && self.c(j + 1) == b'{' as u16 {
                j = self.balanced(j + 2, b'{' as u16, b'}' as u16, depth)?;
                continue;
            }
            j += 1;
        }
        Err((i, NEVER_STR))
    }

    /// A here-document whose name starts at `name` (after `<<`, `<<-`, `<<~`, `<<<` and any quote).
    /// It ends after the line that holds only that name.
    fn heredoc(&self, i: usize, name: usize) -> Option<usize> {
        let p = self.p;
        let mut e = name;
        while e < self.lim && (id_char(p, self.s[e]) && self.s[e] != b'$' as u16) {
            e += 1;
        }
        if e == name {
            return None;
        }
        let id = &self.s[name..e];
        let mut ls = self.eol(e);
        while ls < self.lim {
            // the start of the next line
            ls += if self.c(ls) == CR && self.c(ls + 1) == LF { 2 } else { 1 };
            let mut k = ls;
            while k < self.lim && blank(self.s[k]) {
                k += 1;
            }
            let le = self.eol(k);
            if le - k >= id.len() && &self.s[k..k + id.len()] == id && !self.s.get(k + id.len()).is_some_and(|&x| id_char(p, x)) {
                return Some(k + id.len());
            }
            ls = le;
        }
        let _ = i;
        None
    }

    fn number(&self, i: usize) -> usize {
        let hex = self.c(i) == b'0' as u16 && matches!(self.c(i + 1), 0x78 | 0x58);
        let mut j = i;
        while j < self.lim {
            let ch = self.s[j];
            if alnum(ch) || ch == b'_' as u16 {
                let exp = if hex { matches!(ch, 0x70 | 0x50) } else { matches!(ch, 0x65 | 0x45) };
                j += 1;
                if exp && matches!(self.c(j), 0x2B | 0x2D) && digit(self.c(j + 1)) {
                    j += 1;
                }
            } else if (ch == b'.' as u16 && digit(self.c(j + 1)) && (j == i || self.s[j - 1] != b'.' as u16))
                || (ch == b'\'' as u16 && self.p.has(RAW_CPP) && j > i && alnum(self.c(j + 1)))
            {
                j += 1;
            } else {
                break;
            }
        }
        j.max(i + 1)
    }

    /// The token at `i`, which is not a blank. `Ok((kind, end))`.
    fn token(&self, i: usize, at: At, depth: u8) -> Result<(K, usize), Fail> {
        let (p, s) = (self.p, self.s);
        let ch = s[i];
        let nx = self.c(i + 1);
        let c8 = if ch < 128 { ch as u8 } else { 0 };

        // "#!" on the first line
        if c8 == b'#' && nx == b'!' as u16 && self.c(i + 2) != b'[' as u16 && s[..i].iter().all(|&x| x == 0xFEFF) {
            return Ok((K::LineC, self.eol(i)));
        }
        if p.has(SHELL) {
            // `\x` is the character x and nothing else; a backslash at the end of a line joins lines
            if c8 == b'\\' && !eol(nx) && i + 1 < self.lim {
                return Ok((K::Word, i + 2));
            }
            // $'...' has backslash escapes
            if c8 == b'$' && nx == b'\'' as u16 {
                let mut k = i + 2;
                while k < self.lim && s[k] != nx {
                    k += if s[k] == 0x5C { 2 } else { 1 };
                }
                return if k < self.lim { Ok((K::Str, k + 1)) } else { Err((i, NEVER_STR)) };
            }
            // ${...} is one word, whatever is in it
            if c8 == b'$' && nx == b'{' as u16 {
                return Ok((K::Word, self.shell_brace(i + 2)?));
            }
        }
        // PowerShell: a backtick and the character after it are that character (so "` " at the end of a
        // line is a space, not "the line goes on")
        if p.has(POSH) && c8 == b'`' && !eol(nx) && i + 1 < self.lim {
            return Ok((K::Word, i + 2));
        }
        // ${a name} is one variable
        if p.has(POSH) && c8 == b'$' && nx == b'{' as u16 {
            let mut k = i + 2;
            while k < self.lim && s[k] != b'}' as u16 {
                k += if s[k] == b'`' as u16 { 2 } else { 1 };
            }
            return if k < self.lim { Ok((K::Word, k + 1)) } else { Err((i, NEVER_STR)) };
        }
        if p.has(RUBY) {
            // %w[...], %i(...), %q{...}, %r{...}, %(...)
            let letter = matches!(nx, 0x77 | 0x57 | 0x69 | 0x49 | 0x71 | 0x51 | 0x72 | 0x73 | 0x78);
            let d = self.c(i + 1 + letter as usize);
            if c8 == b'%'
                && d > 0x20
                && d < 0x7F
                && !alnum(d)
                && d != b'=' as u16
                && (at.value || (at.gap && !blank(self.c(i + 2 + letter as usize))))
            {
                let close = match d {
                    0x28 => 0x29,
                    0x5B => 0x5D,
                    0x7B => 0x7D,
                    0x3C => 0x3E,
                    x => x,
                };
                let (mut k, mut n) = (i + 2 + letter as usize, 1usize);
                while k < self.lim {
                    if s[k] == 0x5C {
                        k += 1;
                    } else if s[k] == close {
                        n -= 1;
                        if n == 0 {
                            return Ok((K::Str, k + 1));
                        }
                    } else if s[k] == d {
                        n += 1;
                    }
                    k += 1;
                }
                return Err((i, NEVER_STR));
            }
            // ?a is the character a
            if c8 == b'?' && at.value && at.gap && nx > 0x20 && !id_char(p, self.c(i + 2)) && self.c(i + 2) != b':' as u16 {
                return Ok((K::Str, i + 2));
            }
        }
        if p.has(PHP) {
            if c8 == b'<' && nx == b'?' as u16 {
                let mut e = i + 2;
                if self.c(e) == b'=' as u16 {
                    e += 1;
                } else {
                    while alnum(self.c(e)) {
                        e += 1;
                    }
                }
                return Ok((K::Pre, e));
            }
            if c8 == b'?' && nx == b'>' as u16 {
                // the page's own text, up to where PHP starts again
                // (the blank after a last `?>` is not part of it)
                let mut e = self.find(i + 2, "<?").unwrap_or(self.lim);
                if e == self.lim {
                    while e > i + 2 && (blank(s[e - 1]) || eol(s[e - 1])) {
                        e -= 1;
                    }
                }
                return Ok((K::Pre, e));
            }
        }
        if p.has(RUBY) && at.bol && self.starts(i, "=begin") && (i == 0 || eol(s[i - 1])) {
            let e = (i..self.lim).find(|&k| self.starts(k, "=end") && eol(s[k - 1])).ok_or((i, NEVER_COMMENT))?;
            return Ok((K::BlockC, self.eol(e)));
        }
        // CMake: #[[ ... ]] and #[==[ ... ]==]
        if p.has(LUA)
            && p.has(NOCASE)
            && c8 == b'#'
            && nx == b'[' as u16
            && let Some(e) = self.lua_long(i + 1)
        {
            return Ok((K::BlockC, e?));
        }
        if p.has(LUA)
            && c8 == b'-'
            && nx == b'-' as u16
            && let Some(e) = self.lua_long(i + 2)
        {
            return Ok((K::BlockC, e?));
        }
        for &(open, close) in p.block {
            if self.starts(i, open) {
                let mut j = i + open.len();
                let mut n = 1usize;
                while j < self.lim {
                    if self.starts(j, close) {
                        j += close.len();
                        n -= 1;
                        if n == 0 {
                            return Ok((K::BlockC, j));
                        }
                    } else if p.has(NEST) && self.starts(j, open) {
                        j += open.len();
                        n += 1;
                    } else {
                        j += 1;
                    }
                }
                return Err((i, NEVER_COMMENT));
            }
        }
        for &lc in p.line {
            let hit = if p.has(NOCASE) { i + lc.len() <= self.lim && starts_nc(s, i, lc) } else { self.starts(i, lc) };
            if hit {
                if lc == "#" && p.has(PHP) && nx == b'[' as u16 {
                    continue;
                }
                if lc == "#" && p.has(SHELL) && !at.gap && !at.bol {
                    continue; // $#, ${x#y}, a#b
                }
                // a comment that is a word ("REM") needs the word to end there
                if lc.as_bytes()[0].is_ascii_alphabetic() && alnum(self.c(i + lc.len())) {
                    continue;
                }
                return Ok((K::LineC, self.eol(i)));
            }
        }
        if c8 == b'#' && at.bol && p.has(PREPROC) {
            let mut j = i + 1;
            loop {
                let le = self.eol(j);
                // a block comment that starts on this line may go on
                let mut k = j;
                let mut jumped = false;
                while k + 1 < le {
                    if s[k] == b'"' as u16 {
                        k += 1;
                        while k < le && s[k] != b'"' as u16 {
                            k += if s[k] == 0x5C { 2 } else { 1 };
                        }
                        k += 1;
                    } else if s[k] == b'/' as u16 && s[k + 1] == b'/' as u16 {
                        break;
                    } else if s[k] == b'/' as u16 && s[k + 1] == b'*' as u16 {
                        match self.find(k + 2, "*/") {
                            Some(e) if e + 2 > le => {
                                j = e + 2;
                                jumped = true;
                                break;
                            }
                            Some(e) => k = e + 2,
                            None => return Err((k, NEVER_COMMENT)),
                        }
                    } else {
                        k += 1;
                    }
                }
                if jumped {
                    continue;
                }
                if le > j && s[le - 1] == 0x5C && le < self.lim {
                    j = le + if self.c(le) == CR && self.c(le + 1) == LF { 2 } else { 1 };
                    continue;
                }
                return Ok((K::Pre, le));
            }
        }

        // strings with something in front
        if p.has(RAW_RUST) && matches!(c8, b'r' | b'b' | b'c') {
            let mut j = i + if matches!(c8, b'b' | b'c') && nx == b'r' as u16 { 2 } else { 1 };
            if c8 == b'r' || j == i + 2 {
                let h0 = j;
                while self.c(j) == b'#' as u16 {
                    j += 1;
                }
                if self.c(j) == b'"' as u16 {
                    let n = j - h0;
                    let mut k = j + 1;
                    while k < self.lim {
                        if s[k] == b'"' as u16 && (0..n).all(|d| self.c(k + 1 + d) == b'#' as u16) {
                            return Ok((K::Str, k + 1 + n));
                        }
                        k += 1;
                    }
                    return Err((i, NEVER_STR));
                }
            }
        }
        if p.has(RAW_CPP) && matches!(c8, b'R' | b'u' | b'U' | b'L') {
            let mut j = i;
            if c8 != b'R' {
                j += if self.starts(i, "u8") { 2 } else { 1 };
            }
            if self.c(j) == b'R' as u16 && self.c(j + 1) == b'"' as u16 {
                let d0 = j + 2;
                let mut d1 = d0;
                while d1 < self.lim && d1 - d0 <= 16 && s[d1] != b'(' as u16 && !eol(s[d1]) && s[d1] != b'"' as u16 {
                    d1 += 1;
                }
                if self.c(d1) == b'(' as u16 {
                    let tag = &s[d0..d1];
                    let mut k = d1 + 1;
                    while k < self.lim {
                        if s[k] == b')' as u16 && s[k + 1..].starts_with(tag) && self.c(k + 1 + tag.len()) == b'"' as u16 {
                            return Ok((K::Str, k + 2 + tag.len()));
                        }
                        k += 1;
                    }
                    return Err((i, NEVER_STR));
                }
            }
        }
        if (p.has(RAW_R) || p.has(RAW_PAREN)) && matches!(c8, b'r' | b'R') && matches!(nx, 0x22 | 0x27) && (i == 0 || !id_char(p, s[i - 1]))
        {
            if p.has(RAW_PAREN) {
                // r"(...)", r"---[...]---"
                let mut k = i + 2;
                while self.c(k) == b'-' as u16 {
                    k += 1;
                }
                let dashes = k - (i + 2);
                let close = match self.c(k) {
                    0x28 => b')',
                    0x5B => b']',
                    0x7B => b'}',
                    _ => 0,
                };
                if close != 0 {
                    let mut e = k + 1;
                    while e < self.lim {
                        if s[e] == close as u16 && (0..dashes).all(|d| self.c(e + 1 + d) == b'-' as u16) && self.c(e + 1 + dashes) == nx {
                            return Ok((K::Str, e + 2 + dashes));
                        }
                        e += 1;
                    }
                    return Err((i, NEVER_STR));
                }
            } else if p.has(TRIPLE) && self.c(i + 2) == nx && self.c(i + 3) == nx {
                let e = (i + 4..self.lim).find(|&k| s[k] == nx && self.c(k + 1) == nx && self.c(k + 2) == nx).ok_or((i, NEVER_STR))?;
                return Ok((K::Str, e + 3));
            } else {
                let e = (i + 2..self.lim).find(|&k| s[k] == nx || eol(s[k])).ok_or((i, NEVER_STR))?;
                if s[e] != nx {
                    return Err((i, NEVER_STR));
                }
                return Ok((K::Str, e + 1));
            }
        }
        if p.has(CS_STR) && matches!(c8, b'$' | b'@' | b'"') {
            let mut j = i;
            let (mut dollars, mut verb) = (0usize, false);
            while matches!(self.c(j), 0x24 | 0x40) {
                if s[j] == b'$' as u16 {
                    dollars += 1;
                } else {
                    verb = true;
                }
                j += 1;
            }
            if self.c(j) == b'"' as u16 && (j > i || self.starts(j, "\"\"\"")) {
                if self.starts(j, "\"\"\"") && !verb {
                    let mut n = 0;
                    while self.c(j + n) == b'"' as u16 {
                        n += 1;
                    }
                    let mut k = j + n;
                    while k < self.lim {
                        if s[k] == b'"' as u16 && (0..n).all(|d| self.c(k + d) == b'"' as u16) {
                            let mut e = k + n;
                            while self.c(e) == b'"' as u16 {
                                e += 1;
                            }
                            return Ok((K::Str, e));
                        }
                        if dollars > 0 && s[k] == b'{' as u16 {
                            let mut b = 0;
                            while self.c(k + b) == b'{' as u16 {
                                b += 1;
                            }
                            if b >= dollars && b < dollars * 2 {
                                k = self.balanced(k + b, b'{' as u16, b'}' as u16, depth)?;
                                while self.c(k) == b'}' as u16 {
                                    k += 1;
                                }
                                continue;
                            }
                            k += b;
                            continue;
                        }
                        k += 1;
                    }
                    return Err((i, NEVER_STR));
                }
                let mut k = j + 1;
                while k < self.lim {
                    let d = s[k];
                    if d == b'"' as u16 {
                        if verb && self.c(k + 1) == b'"' as u16 {
                            k += 2;
                            continue;
                        }
                        return Ok((K::Str, k + 1));
                    }
                    if eol(d) && !verb {
                        return Err((i, NEVER_STR));
                    }
                    if d == 0x5C && !verb {
                        k += 2;
                        continue;
                    }
                    if dollars > 0 && d == b'{' as u16 {
                        if self.c(k + 1) == b'{' as u16 {
                            k += 2;
                            continue;
                        }
                        k = self.balanced(k + 1, b'{' as u16, b'}' as u16, depth)?;
                        continue;
                    }
                    k += 1;
                }
                return Err((i, NEVER_STR));
            }
        }
        if p.has(SWIFT_STR) && c8 == b'#' {
            let mut j = i;
            while self.c(j) == b'#' as u16 {
                j += 1;
            }
            let n = j - i;
            if self.c(j) == b'"' as u16 {
                let three = self.starts(j, "\"\"\"");
                let mut k = j + if three { 3 } else { 1 };
                while k < self.lim {
                    if s[k] == b'"' as u16
                        && (!three || (self.c(k + 1) == b'"' as u16 && self.c(k + 2) == b'"' as u16))
                        && (0..n).all(|d| self.c(k + if three { 3 } else { 1 } + d) == b'#' as u16)
                    {
                        return Ok((K::Str, k + if three { 3 } else { 1 } + n));
                    }
                    if eol(s[k]) && !three {
                        return Err((i, NEVER_STR));
                    }
                    k += 1;
                }
                return Err((i, NEVER_STR));
            }
            if self.c(j) == b'/' as u16 && n == 1 {
                // #/ ... /# on one line
                let le = self.eol(j);
                if let Some(e) = (j + 1..le.saturating_sub(1)).find(|&k| s[k] == b'/' as u16 && s[k + 1] == b'#' as u16) {
                    return Ok((K::Str, e + 2));
                }
            }
        }
        if p.has(ZIG_STR) && c8 == b'\\' && nx == 0x5C {
            return Ok((K::Str, self.eol(i)));
        }
        if p.has(PHP) && self.starts(i, "<<<") {
            let mut n = i + 3;
            while blank(self.c(n)) {
                n += 1;
            }
            if matches!(self.c(n), 0x22 | 0x27) {
                n += 1;
            }
            if let Some(e) = self.heredoc(i, n) {
                return Ok((K::Str, e));
            }
        }
        if p.has(HEREDOC) && self.starts(i, "<<") && self.c(i + 2) != b'<' as u16 {
            let mut n = i + 2;
            let marked = matches!(self.c(n), 0x2D | 0x7E);
            n += marked as usize;
            if p.has(SHELL) {
                while blank(self.c(n)) {
                    n += 1;
                }
                n += (self.c(n) == 0x5C) as usize;
            }
            let quoted = matches!(self.c(n), 0x22 | 0x27) && (p.has(SHELL) || p.has(RUBY));
            n += quoted as usize;
            // in Ruby `a <<b` also appends: a here-document is marked, quoted or named in capitals
            let ruby = !p.has(RUBY) || marked || quoted || (self.c(n) < 128 && (self.c(n) as u8).is_ascii_uppercase());
            if id_start(p, self.c(n))
                && ruby
                && let Some(e) = self.heredoc(i, n)
            {
                return Ok((K::Str, e));
            }
        }
        if p.has(POSH)
            && c8 == b'@'
            && matches!(nx, 0x22 | 0x27)
            && eol(self.c(self.eol(i + 2)))
            && self.eol(i + 2) == self.skip_blanks(i + 2)
        {
            // @" ... "@ : the closing mark starts a line
            let mut ls = self.eol(i + 2);
            while ls < self.lim {
                ls += if self.c(ls) == CR && self.c(ls + 1) == LF { 2 } else { 1 };
                if self.c(ls) == nx && self.c(ls + 1) == b'@' as u16 {
                    return Ok((K::Str, ls + 2));
                }
                ls = self.eol(ls);
            }
            return Err((i, NEVER_STR));
        }
        if p.has(LUA)
            && c8 == b'['
            && let Some(e) = self.lua_long(i)
        {
            return Ok((K::Str, e?));
        }

        match c8 {
            b'"' => {
                if p.has(TRIPLE) && nx == b'"' as u16 && self.c(i + 2) == b'"' as u16 {
                    return Ok((K::Str, self.triple(i, ch, depth)?));
                }
                let interp = (p.has(INTERP) && (!p.has(INTERP_PREFIX) || (i > 0 && id_char(p, s[i - 1]))))
                    || p.has(SHELL)
                    || p.has(POSH)
                    || p.has(RUBY);
                let esc = !p.has(DOUBLED) && !p.has(POSH);
                return Ok((K::Str, self.quoted(i, ch, p.has(ML_STR), esc, interp, depth)?));
            }
            b'\'' => {
                if p.has(SQ_STR) {
                    if p.has(TRIPLE) && nx == ch && self.c(i + 2) == ch {
                        return Ok((K::Str, self.triple(i, ch, depth)?));
                    }
                    // in the shell and PowerShell nothing is an escape between single quotes
                    let esc = !p.has(SHELL) && !p.has(POSH) && !p.has(DOUBLED);
                    if p.has(POSH) {
                        // '' is a quote
                        let mut k = i + 1;
                        while k < self.lim {
                            if s[k] == ch {
                                if self.c(k + 1) == ch {
                                    k += 2;
                                    continue;
                                }
                                return Ok((K::Str, k + 1));
                            }
                            k += 1;
                        }
                        return Err((i, NEVER_STR));
                    }
                    return Ok((K::Str, self.quoted(i, ch, p.has(ML_STR) || p.has(SHELL), esc, p.has(INTERP_SQ), depth)?));
                }
                if p.has(LIFETIME) {
                    if nx == 0x5C {
                        // the escaped character may itself be a quote or a backslash
                        let le = self.eol(i);
                        let mut k = i + 3;
                        while k < le && s[k] != ch {
                            k += 1;
                        }
                        return if k < le { Ok((K::Str, k + 1)) } else { Ok((K::P, i + 1)) };
                    }
                    if self.c(i + 2) == ch && nx != ch {
                        return Ok((K::Str, i + 3));
                    }
                    if (0xD800..0xDC00).contains(&nx) && self.c(i + 3) == ch {
                        return Ok((K::Str, i + 4));
                    }
                    if id_start(p, nx) {
                        let mut k = i + 1;
                        while k < self.lim && id_char(p, s[k]) {
                            k += 1;
                        }
                        return Ok((K::Word, k));
                    }
                    return Ok((K::P, i + 1));
                }
                if p.has(SQ_CHAR) {
                    let le = self.eol(i);
                    let mut k = i + 1;
                    while k < le && s[k] != ch {
                        k += if s[k] == 0x5C { 2 } else { 1 };
                    }
                    return if k < le && k > i + 1 { Ok((K::Str, k + 1)) } else { Ok((K::P, i + 1)) };
                }
                return Ok((K::P, i + 1));
            }
            b'`' if p.has(BT) => {
                let e = (i + 1..self.lim).find(|&k| s[k] == ch).ok_or((i, NEVER_STR))?;
                return Ok((K::Str, e + 1));
            }
            b'$' if p.has(SLASHY) && !p.has(RUBY) && nx == b'/' as u16 => {
                if let Some(e) = self.find(i + 2, "/$") {
                    return Ok((K::Str, e + 2));
                }
            }
            b'/' if p.has(SLASHY) && (at.value || (p.has(RUBY) && at.gap)) && nx != b'=' as u16 && !blank(nx) => {
                // on one line, or it is a division
                let le = self.eol(i);
                let mut k = i + 1;
                while k < le && s[k] != ch {
                    k += if s[k] == 0x5C { 2 } else { 1 };
                }
                if k < le {
                    return Ok((K::Str, k + 1));
                }
            }
            _ => {}
        }

        if digit(ch) || (c8 == b'.' && digit(nx)) {
            return Ok((K::Num, self.number(i)));
        }
        if id_start(p, ch) {
            let mut k = i + 1;
            while k < self.lim && (id_char(p, s[k]) || (s[k] == b'-' as u16 && p.has(DASH) && id_char(p, self.c(k + 1)))) {
                k += 1;
            }
            return Ok((K::Word, k));
        }
        if p.has(OPCHARS) && ch < 128 && b"/=-+!*%<>&|^~?".contains(&c8) {
            let mut k = i + 1;
            while k < self.lim && s[k] < 128 && b"/=-+!*%<>&|^~?".contains(&(s[k] as u8)) {
                // a comment starts inside the run
                if s[k] == b'/' as u16 && matches!(self.c(k + 1), 0x2F | 0x2A) {
                    break;
                }
                k += 1;
            }
            return Ok((K::P, k));
        }
        if let Some(w) = OPS.iter().find(|w| self.starts(i, w)) {
            return Ok((K::P, i + w.len()));
        }
        // a pair of surrogates is one character
        let n = if (0xD800..0xDC00).contains(&ch) && (0xDC00..0xE000).contains(&nx) { 2 } else { 1 };
        Ok((K::P, i + n))
    }

    fn skip_blanks(&self, mut i: usize) -> usize {
        while i < self.lim && blank(self.s[i]) {
            i += 1;
        }
        i
    }

    /// Lua's long bracket at `i`: `[[`, `[=[`... `None` if there is none; else where it ends.
    fn lua_long(&self, i: usize) -> Option<Result<usize, Fail>> {
        if self.c(i) != b'[' as u16 {
            return None;
        }
        let mut j = i + 1;
        while self.c(j) == b'=' as u16 {
            j += 1;
        }
        if self.c(j) != b'[' as u16 {
            return None;
        }
        let n = j - (i + 1);
        let mut k = j + 1;
        while k < self.lim {
            if self.s[k] == b']' as u16 && (0..n).all(|d| self.c(k + 1 + d) == b'=' as u16) && self.c(k + 1 + n) == b']' as u16 {
                return Some(Ok(k + 2 + n));
            }
            k += 1;
        }
        Some(Err((i, NEVER_STR)))
    }
}

/// May a value start after this token (so that `/` there opens a regular expression)?
fn value_after(p: &Profile, s: &[u16], prev: Option<&Tok>) -> bool {
    match prev {
        None => true,
        Some(t) => match t.k {
            K::P => !matches!(s[t.a as usize], 0x29 | 0x5D | 0x7D),
            K::Word => has_word(p.kw, t.text(s), p.has(NOCASE)),
            _ => false,
        },
    }
}

/// All the tokens of `s`, or where it can't be read.
pub fn tokens(p: &Profile, s: &[u16]) -> Result<Vec<Tok>, Fail> {
    let mut v: Vec<Tok> = Vec::with_capacity(s.len() / 5 + 4);
    visit(p, s, |t| v.push(t))?;
    Ok(v)
}

/// Diagnostics need only a few preceding tokens, even for a very large file.
pub fn visit(p: &Profile, s: &[u16], mut emit: impl FnMut(Tok)) -> Result<(), Fail> {
    let lx = Lx { p, s, lim: s.len() };
    let (mut i, mut nl, mut sp) = (0usize, 0u8, false);
    let mut sig: Option<Tok> = None;
    let mut bol = true;
    // where the text of the here-documents announced on this line ends
    let mut body = 0usize;
    let split = p.has(SHELL) || p.has(RUBY);
    while i < s.len() {
        let ch = s[i];
        if body > i && eol(ch) {
            // the lines of a here-document: one token, from the end of the line that announced it
            let token = Tok { k: K::Str, a: i as u32, b: body as u32, nl: 0, sp };
            emit(token);
            sig = Some(token);
            i = body;
            body = 0;
            sp = false;
            continue;
        }
        if ch == LF || (ch == CR && c(s, i + 1) != LF) {
            nl = (nl + 1).min(2);
            bol = true;
            i += 1;
            continue;
        }
        if ch == CR || blank(ch) {
            sp = true;
            i += 1;
            continue;
        }
        if ch == 0x2028 || ch == 0x2029 || ch == 0 {
            return Err((i, "a character that can't be in a program"));
        }
        let at = At { bol, value: value_after(p, s, sig.as_ref()), gap: sp || nl > 0 || i == 0 };
        let (k, e) = lx.token(i, at, 0)?;
        let mut e = e.max(i + 1).min(s.len());
        if split && k == K::Str && starts(s, i, "<<") && s[i..e].contains(&LF) {
            // `<<NAME`: the rest of its line is program, the text starts on the next line
            body = body.max(e);
            let mut j = i + 2;
            j += matches!(c(s, j), 0x2D | 0x7E) as usize;
            while p.has(SHELL) && blank(c(s, j)) {
                j += 1;
            }
            j += (c(s, j) == 0x5C) as usize;
            let q = c(s, j);
            j += matches!(q, 0x22 | 0x27) as usize;
            while j < e && id_char(p, s[j]) && s[j] != b'$' as u16 {
                j += 1;
            }
            j += (matches!(q, 0x22 | 0x27) && c(s, j) == q) as usize;
            e = j.min(e);
        }
        let token = Tok { k, a: i as u32, b: e as u32, nl, sp };
        if !matches!(k, K::LineC | K::BlockC | K::Pre) {
            sig = Some(token);
        }
        emit(token);
        nl = 0;
        sp = false;
        bol = false;
        i = e;
    }
    Ok(())
}

// ---- colours --------------------------------------------------------------------------------------------

/// A comment was open at the end of the range (modes 0-15 are taken by the other lexers).
const M_OPEN: u32 = 16;
/// How far past the range a string or comment is followed before it counts as open.
const AHEAD: usize = 64 * 1024;

/// Colour `s[i..end)`, which starts at the start of a line.
pub fn colour(p: &Profile, s: &[u16], mut i: usize, end: usize, st: &mut u32, emit: &mut dyn FnMut(usize, usize, T)) {
    let lx = Lx { p, s, lim: (end + AHEAD).min(s.len()) };
    if mode(*st) == M_OPEN {
        // the rest of a block comment: its end is the first closing mark
        let close = p.block.first().map_or("*/", |b| b.1);
        match (i..end).find(|&k| starts(s, k, close)) {
            Some(k) => {
                emit(i, k + close.len(), T::Comment);
                i = k + close.len();
                set_mode(st, M_NORMAL);
            }
            None => {
                emit(i, end, T::Comment);
                return;
            }
        }
    }
    if p.has(PHP) && i == 0 && !starts(s, s.iter().take_while(|&&x| x == 0xFEFF || blank(x) || eol(x)).count(), "<?") {
        // the page before the first <?php
        i = (0..end).find(|&k| starts(s, k, "<?")).unwrap_or(end);
    }
    let nocase = p.has(NOCASE);
    let mut bol = true;
    let mut gap = true;
    let mut prev: Option<Tok> = None;
    while i < end {
        let ch = s[i];
        if eol(ch) {
            bol = true;
            gap = true;
            i += 1;
            continue;
        }
        if blank(ch) {
            gap = true;
            i += 1;
            continue;
        }
        let at = At { bol, value: value_after(p, s, prev.as_ref()), gap };
        match lx.token(i, at, 0) {
            Ok((k, e)) => {
                let e = e.max(i + 1);
                let stop = e.min(end);
                match k {
                    K::LineC | K::BlockC => emit(i, stop, T::Comment),
                    K::Str => emit(i, stop, T::Str),
                    K::Num => emit(i, stop, T::Num),
                    K::Pre => emit(i, stop, T::Attr),
                    K::Word => {
                        let w = &s[i..e];
                        let after_at = prev.is_some_and(|t| t.k == K::P && t.b as usize == i && s[t.a as usize] == b'@' as u16);
                        if after_at {
                            emit(i - 1, stop, T::Attr);
                        } else if w[0] == b'\'' as u16 {
                            emit(i, stop, T::Key);
                        } else if has_word(p.kw, w, nocase) {
                            emit(i, stop, T::Kw);
                        } else if has_word(p.ty, w, nocase) {
                            emit(i, stop, T::Key);
                        } else if matches!(c(s, e), 0x28) || (c(s, e) == b'!' as u16 && p.has(RAW_RUST) && c(s, e + 1) != b'=' as u16) {
                            emit(i, stop, T::Func);
                        } else if p.has(DOLLAR) && p.has(PHP) && w[0] == b'$' as u16 {
                            emit(i, stop, T::Attr);
                        }
                    }
                    K::P => {}
                }
                if e > end {
                    if k == K::BlockC {
                        set_mode(st, M_OPEN);
                    }
                    return;
                }
                if !matches!(k, K::LineC | K::BlockC | K::Pre) {
                    prev = Some(Tok { k, a: i as u32, b: e as u32, nl: 0, sp: false });
                }
                bol = false;
                gap = false;
                i = e;
            }
            Err((_, msg)) => {
                let comment = msg == NEVER_COMMENT;
                emit(i, end, if comment { T::Comment } else { T::Str });
                if comment {
                    set_mode(st, M_OPEN);
                }
                return;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn u(t: &str) -> Vec<u16> {
        t.encode_utf16().collect()
    }
    pub fn prof(name: &str) -> &'static Profile {
        PROFILES.iter().find(|p| p.name == name).expect("language")
    }
    fn kinds(lang: &str, t: &str) -> Vec<(K, String)> {
        let s = u(t);
        tokens(prof(lang), &s).expect("tokens").iter().map(|t| (t.k, String::from_utf16_lossy(t.text(&s)))).collect()
    }
    fn strs(lang: &str, t: &str) -> Vec<String> {
        kinds(lang, t).into_iter().filter(|(k, _)| *k == K::Str).map(|(_, w)| w).collect()
    }

    #[test]
    fn strings_of_each_language() {
        assert_eq!(
            strs("Rust", r###"let a = r#"x "y" z"#; let b = 'c'; let d: &'a str = "q\"r"; let e = b'\'';"###),
            [r###"r#"x "y" z"#"###, "'c'", r#""q\"r""#, r"'\''"]
        );
        assert_eq!(
            strs("Kotlin", r#"val a = "x ${b["k"]} y"; val c = """a\"""; val d = '"'"#),
            [r#""x ${b["k"]} y""#, r#""""a\""""#, r#"'"'"#]
        );
        assert_eq!(
            strs("C#", r#"var a = @"c:\x ""q"" "; var b = $"{d["k"]} {{e}}"; var c = '"';"#),
            [r#"@"c:\x ""q"" ""#, r#"$"{d["k"]} {{e}}""#, r#"'"'"#]
        );
        assert_eq!(strs("C++", "auto a = R\"x(a \" )\" b)x\"; int n = 1'000; char c = '\\'';"), ["R\"x(a \" )\" b)x\"", "'\\''"]);
        assert_eq!(strs("Swift", r##"let a = "x \(b["k"]) y"; let c = #"a "q" b"#"##), [r#""x \(b["k"]) y""#, r##"#"a "q" b"#"##]);
        assert_eq!(strs("Go", "a := `x \" y`; b := '\"'; c := \"d\""), ["`x \" y`", "'\"'", "\"d\""]);
        assert_eq!(strs("PHP", "<?php $a = \"x {$b[\"k\"]} y\"; $c = 'it\\'s';"), ["\"x {$b[\"k\"]} y\"", "'it\\'s'"]);
        assert_eq!(strs("Dart", "var a = 'x ${b['k']} y'; var c = r'a\\';"), ["'x ${b['k']} y'", "r'a\\'"]);
        assert_eq!(strs("Terraform", "a = <<EOT\n  x \"y\n  EOT\nb = \"c\""), ["<<EOT\n  x \"y\n  EOT", "\"c\""]);
    }

    #[test]
    fn comments_and_directives() {
        let k = kinds("Rust", "/* a /* b */ c */ x // y\nz");
        assert_eq!(k[0], (K::BlockC, "/* a /* b */ c */".into()));
        assert_eq!(k[2], (K::LineC, "// y".into()));
        let k = kinds("C", "#define A(x) \\\n  x /* c\n d */\nint a; # b");
        assert_eq!(k[0], (K::Pre, "#define A(x) \\\n  x /* c\n d */".into()));
        assert_eq!(k.last().unwrap().0, K::Word);
        let k = kinds("PHP", "<?php #[Attr] # c\n$a;");
        assert_eq!(k[1], (K::P, "#".into()));
        assert!(k.contains(&(K::LineC, "# c".into())));
    }

    #[test]
    fn a_lifetime_is_not_a_character() {
        let k = kinds("Rust", "fn f<'a>(x: &'a str) -> char { 'a' }");
        assert_eq!(k.iter().filter(|(k, w)| *k == K::Word && w == "'a").count(), 2);
        assert_eq!(k.iter().filter(|(k, _)| *k == K::Str).count(), 1);
    }

    #[test]
    fn numbers_stop_before_a_range_and_a_call() {
        let k = kinds("Kotlin", "for (i in 1..10) 2.toString(); 1.5e-3f; 0x1F");
        let nums: Vec<String> = k.into_iter().filter(|(k, _)| *k == K::Num).map(|(_, w)| w).collect();
        assert_eq!(nums, ["1", "10", "2", "1.5e-3f", "0x1F"]);
    }

    #[test]
    fn what_never_ends_is_said() {
        assert_eq!(tokens(prof("Java"), &u("int a; /* b")).unwrap_err(), (7, NEVER_COMMENT));
        assert_eq!(tokens(prof("Java"), &u("String a = \"b;\nint c;")).unwrap_err(), (11, NEVER_STR));
    }
}
