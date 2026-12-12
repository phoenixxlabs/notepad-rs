//! What the completion list (src/complete.rs) knows about each language: the members of its
//! everyday types, and how it writes a declaration. All of it is constant text in the exe: nothing
//! is built from it at start-up and nothing is kept.
//!
//! A table is `(names, members)`. The names are a type and its other spellings, with `|` between.
//! The members are `|`-separated too, each one `name`, `name Type`, `name(params)` or
//! `name(params) Type`; a `*` in front marks one that is reached through the type itself
//! (`Math.max`) and not through a value. The table named "" holds the functions that need no
//! receiver, for what they give back (`open()` is a file).

use crate::syntax::Lang;

/// `String name`: the type comes first.
pub const PREFIX: u32 = 1;
/// `name: String`.
pub const COLON: u32 = 2;
/// `name String`, and methods written `func (r *T) name()`.
pub const GO: u32 = 4;
/// `Type::member`.
pub const SCOPE: u32 = 8;
/// `pointer->member`.
pub const ARROW: u32 = 16;
/// A class body is told by its indent or runs to `end` (Python, Ruby).
pub const LINES: u32 = 32;
/// A call of a capitalised name makes one of that type: `Dog()`.
pub const CTOR: u32 = 64;

#[derive(Clone, Copy)]
pub struct Cfg {
    pub tables: &'static [(&'static str, &'static str)],
    /// The types of a string, a list, a map and a number written out in the text.
    pub lit: [&'static str; 4],
    pub flags: u32,
}

impl Cfg {
    pub fn has(&self, f: u32) -> bool {
        self.flags & f != 0
    }
}

const NONE: [&str; 4] = ["", "", "", ""];

pub fn cfg(l: Lang) -> Cfg {
    let name = match l {
        Lang::Code(i) => crate::code::PROFILES.get(i as usize).map_or("", |p| p.name),
        Lang::Js => "JavaScript",
        Lang::Python => "Python",
        Lang::PowerShell => "PowerShell",
        _ => "",
    };
    let c = |tables, lit, flags| Cfg { tables, lit, flags };
    match name {
        "Java" => c(JAVA, ["String", "", "", ""], PREFIX),
        "Groovy" => c(JAVA, ["String", "List", "Map", ""], PREFIX | CTOR),
        "C#" => c(CSHARP, ["string", "", "", ""], PREFIX),
        "JavaScript" => c(JS, ["String", "Array", "", "Number"], COLON),
        "Python" => c(PYTHON, ["str", "list", "dict", ""], COLON | LINES | CTOR),
        "Kotlin" => c(KOTLIN, ["String", "", "", ""], COLON | CTOR),
        "Scala" => c(&[], NONE, COLON | CTOR),
        "Rust" => c(RUST, ["str", "", "", ""], COLON | SCOPE),
        "Go" => c(GOLANG, NONE, GO),
        "C++" => c(CPP, NONE, PREFIX | SCOPE | ARROW | CTOR),
        "C" | "Objective-C" | "Shader" => c(&[], NONE, PREFIX | ARROW),
        "Swift" => c(SWIFT, ["String", "Array", "", ""], COLON | CTOR),
        "Dart" => c(DART, ["String", "List", "Map", ""], PREFIX | CTOR),
        "PHP" => c(&[], NONE, ARROW | SCOPE),
        "Ruby" => c(RUBY, ["String", "Array", "Hash", "Integer"], LINES),
        "Lua" => c(LUA, ["string", "", "", ""], 0),
        "Zig" => c(&[], NONE, COLON),
        "Solidity" => c(&[], NONE, PREFIX),
        "PowerShell" => c(POWERSHELL, ["string", "", "", ""], 0),
        _ => c(&[], NONE, 0),
    }
}

const JAVA: &[(&str, &str)] = &[
    (
        "String|CharSequence",
        "length() int|charAt(int index) char|isEmpty() boolean|isBlank() boolean|equals(Object other) boolean|equalsIgnoreCase(String other) boolean|contains(CharSequence s) boolean|startsWith(String prefix) boolean|endsWith(String suffix) boolean|indexOf(String s) int|lastIndexOf(String s) int|substring(int begin, int end) String|trim() String|strip() String|toLowerCase() String|toUpperCase() String|replace(CharSequence a, CharSequence b) String|replaceAll(String regex, String with) String|split(String regex) []|concat(String s) String|compareTo(String other) int|compareToIgnoreCase(String other) int|matches(String regex) boolean|repeat(int count) String|toCharArray() []|chars() Stream|lines() Stream|getBytes() []|hashCode() int|intern() String|toString() String|*valueOf(Object o) String|*format(String format, Object... args) String|*join(CharSequence sep, CharSequence... parts) String",
    ),
    (
        "StringBuilder|StringBuffer",
        "append(Object o) StringBuilder|insert(int at, Object o) StringBuilder|delete(int start, int end) StringBuilder|deleteCharAt(int index) StringBuilder|reverse() StringBuilder|replace(int start, int end, String s) StringBuilder|setLength(int n)|setCharAt(int index, char c)|length() int|charAt(int index) char|indexOf(String s) int|substring(int begin, int end) String|isEmpty() boolean|toString() String",
    ),
    (
        "List|ArrayList|LinkedList|Collection|Deque|ArrayDeque|Queue|Vector",
        "add(E e) boolean|addAll(Collection c) boolean|get(int index)|set(int index, E e)|remove(int index)|contains(Object o) boolean|indexOf(Object o) int|size() int|isEmpty() boolean|clear()|forEach(Consumer action)|stream() Stream|iterator() Iterator|sort(Comparator c)|subList(int from, int to) List|toArray() []|removeIf(Predicate p) boolean|addFirst(E e)|addLast(E e)|getFirst()|getLast()|removeFirst()|removeLast()|peek()|poll()|push(E e)|pop()|equals(Object o) boolean|hashCode() int|toString() String|*of(E... items) List|*copyOf(Collection c) List",
    ),
    (
        "Map|HashMap|TreeMap|LinkedHashMap",
        "put(K key, V value)|get(Object key)|getOrDefault(Object key, V other)|containsKey(Object key) boolean|containsValue(Object value) boolean|remove(Object key)|size() int|isEmpty() boolean|clear()|keySet() Set|values() Collection|entrySet() Set|putIfAbsent(K key, V value)|putAll(Map m)|computeIfAbsent(K key, Function f)|merge(K key, V value, BiFunction f)|forEach(BiConsumer action)|toString() String|*of(K key, V value) Map|*entry(K key, V value) Entry",
    ),
    (
        "Set|HashSet|TreeSet|LinkedHashSet",
        "add(E e) boolean|addAll(Collection c) boolean|remove(Object o) boolean|contains(Object o) boolean|size() int|isEmpty() boolean|clear()|forEach(Consumer action)|stream() Stream|iterator() Iterator|retainAll(Collection c) boolean|removeAll(Collection c) boolean|toArray() []|toString() String|*of(E... items) Set",
    ),
    ("Entry", "getKey()|getValue()|setValue(V value)"),
    ("Iterator", "hasNext() boolean|next()|remove()"),
    ("[]", "length int|clone() []"),
    (
        "Optional",
        "isPresent() boolean|isEmpty() boolean|get()|orElse(T other)|orElseGet(Supplier s)|orElseThrow()|ifPresent(Consumer action)|map(Function f) Optional|filter(Predicate p) Optional|*of(T value) Optional|*ofNullable(T value) Optional|*empty() Optional",
    ),
    (
        "Stream|IntStream",
        "filter(Predicate p) Stream|map(Function f) Stream|mapToInt(ToIntFunction f) Stream|flatMap(Function f) Stream|forEach(Consumer action)|collect(Collector c)|toList() List|sorted() Stream|distinct() Stream|limit(long n) Stream|skip(long n) Stream|count() long|sum() int|findFirst() Optional|findAny() Optional|anyMatch(Predicate p) boolean|allMatch(Predicate p) boolean|noneMatch(Predicate p) boolean|reduce(T identity, BinaryOperator op)|min(Comparator c) Optional|max(Comparator c) Optional|boxed() Stream|toArray() []|*of(T... items) Stream|*range(int from, int to) Stream",
    ),
    (
        "Collectors",
        "*toList() Collector|*toSet() Collector|*toMap(Function key, Function value) Collector|*joining(CharSequence sep) Collector|*groupingBy(Function f) Collector|*counting() Collector",
    ),
    (
        "Integer",
        "intValue() int|compareTo(Integer other) int|equals(Object o) boolean|toString() String|*parseInt(String s) int|*valueOf(String s) Integer|*toString(int i) String|*max(int a, int b) int|*min(int a, int b) int|*sum(int a, int b) int|*compare(int a, int b) int|*MAX_VALUE int|*MIN_VALUE int",
    ),
    ("Long", "longValue() long|toString() String|*parseLong(String s) long|*valueOf(String s) Long|*MAX_VALUE long|*MIN_VALUE long"),
    (
        "Double|Float",
        "doubleValue() double|isNaN() boolean|toString() String|*parseDouble(String s) double|*valueOf(String s) Double|*compare(double a, double b) int|*MAX_VALUE double",
    ),
    ("Boolean", "booleanValue() boolean|toString() String|*parseBoolean(String s) boolean|*TRUE Boolean|*FALSE Boolean"),
    (
        "Character",
        "*isDigit(char c) boolean|*isLetter(char c) boolean|*isLetterOrDigit(char c) boolean|*isWhitespace(char c) boolean|*isUpperCase(char c) boolean|*isLowerCase(char c) boolean|*toUpperCase(char c) char|*toLowerCase(char c) char|*getNumericValue(char c) int",
    ),
    (
        "Math",
        "*abs(int a) int|*max(int a, int b) int|*min(int a, int b) int|*pow(double a, double b) double|*sqrt(double a) double|*round(double a) long|*floor(double a) double|*ceil(double a) double|*random() double|*sin(double a) double|*cos(double a) double|*tan(double a) double|*log(double a) double|*log10(double a) double|*exp(double a) double|*floorMod(int x, int y) int|*hypot(double x, double y) double|*PI double|*E double",
    ),
    (
        "System",
        "*out PrintStream|*err PrintStream|*in InputStream|*currentTimeMillis() long|*nanoTime() long|*exit(int status)|*getenv(String name) String|*getProperty(String key) String|*lineSeparator() String|*arraycopy(Object src, int srcPos, Object dest, int destPos, int length)",
    ),
    (
        "PrintStream|PrintWriter",
        "println(Object x)|print(Object x)|printf(String format, Object... args)|format(String format, Object... args)|flush()|close()",
    ),
    (
        "Scanner",
        "nextLine() String|next() String|nextInt() int|nextDouble() double|nextLong() long|nextBoolean() boolean|hasNext() boolean|hasNextLine() boolean|hasNextInt() boolean|close()",
    ),
    (
        "Arrays",
        "*asList(T... items) List|*sort(Object[] a)|*toString(Object[] a) String|*fill(Object[] a, Object value)|*copyOf(T[] a, int length) []|*copyOfRange(T[] a, int from, int to) []|*stream(T[] a) Stream|*equals(Object[] a, Object[] b) boolean|*binarySearch(Object[] a, Object key) int|*deepToString(Object[] a) String",
    ),
    (
        "Collections",
        "*sort(List list)|*reverse(List list)|*shuffle(List list)|*max(Collection c)|*min(Collection c)|*emptyList() List|*emptyMap() Map|*unmodifiableList(List list) List|*singletonList(T item) List|*swap(List list, int i, int j)|*frequency(Collection c, Object o) int",
    ),
    (
        "Objects",
        "*equals(Object a, Object b) boolean|*hash(Object... values) int|*requireNonNull(T obj)|*isNull(Object obj) boolean|*nonNull(Object obj) boolean|*toString(Object o) String",
    ),
    (
        "Thread",
        "start()|run()|join()|interrupt()|isAlive() boolean|getName() String|setName(String name)|setDaemon(boolean on)|*sleep(long millis)|*currentThread() Thread",
    ),
    (
        "File",
        "exists() boolean|isFile() boolean|isDirectory() boolean|getName() String|getPath() String|getAbsolutePath() String|getParent() String|length() long|delete() boolean|mkdir() boolean|mkdirs() boolean|createNewFile() boolean|listFiles() []|list() []|toPath() Path|canRead() boolean|canWrite() boolean|renameTo(File dest) boolean",
    ),
    (
        "Files",
        "*readString(Path path) String|*readAllLines(Path path) List|*writeString(Path path, CharSequence text) Path|*write(Path path, byte[] bytes) Path|*exists(Path path) boolean|*isDirectory(Path path) boolean|*createDirectories(Path dir) Path|*delete(Path path)|*copy(Path from, Path to) Path|*move(Path from, Path to) Path|*lines(Path path) Stream|*list(Path dir) Stream|*size(Path path) long",
    ),
    (
        "Path",
        "toString() String|getFileName() Path|getParent() Path|resolve(String other) Path|toFile() File|toAbsolutePath() Path|normalize() Path|startsWith(String other) boolean|endsWith(String other) boolean|*of(String first, String... more) Path",
    ),
    ("Paths", "*get(String first, String... more) Path"),
    ("Random", "nextInt(int bound) int|nextDouble() double|nextBoolean() boolean|nextLong() long|nextGaussian() double"),
    (
        "LocalDate|LocalDateTime",
        "getYear() int|getMonthValue() int|getDayOfMonth() int|getDayOfWeek()|plusDays(long n) LocalDate|minusDays(long n) LocalDate|plusMonths(long n) LocalDate|plusYears(long n) LocalDate|isBefore(LocalDate other) boolean|isAfter(LocalDate other) boolean|format(DateTimeFormatter f) String|toString() String|*now() LocalDate|*of(int year, int month, int day) LocalDate|*parse(CharSequence text) LocalDate",
    ),
    (
        "Exception|Throwable|RuntimeException|IOException|Error",
        "getMessage() String|getCause() Throwable|printStackTrace()|getStackTrace() []|toString() String|getLocalizedMessage() String",
    ),
    ("Object", "equals(Object other) boolean|hashCode() int|toString() String|getClass() Class"),
    ("Class", "getName() String|getSimpleName() String"),
];

const CSHARP: &[(&str, &str)] = &[
    (
        "string|String",
        "Length int|Contains(string value) bool|StartsWith(string value) bool|EndsWith(string value) bool|IndexOf(string value) int|LastIndexOf(string value) int|Substring(int start, int length) string|Trim() string|TrimStart() string|TrimEnd() string|ToLower() string|ToUpper() string|Replace(string old, string with) string|Split(char separator) []|Insert(int index, string value) string|Remove(int start, int count) string|PadLeft(int width) string|PadRight(int width) string|Equals(string other) bool|CompareTo(string other) int|ToCharArray() []|ToString() string|*IsNullOrEmpty(string s) bool|*IsNullOrWhiteSpace(string s) bool|*Join(string separator, IEnumerable values) string|*Format(string format, params object[] args) string|*Concat(string a, string b) string|*Empty string",
    ),
    (
        "StringBuilder",
        "Append(object value) StringBuilder|AppendLine(string value) StringBuilder|Insert(int index, object value) StringBuilder|Remove(int start, int length) StringBuilder|Replace(string old, string with) StringBuilder|Clear() StringBuilder|Length int|ToString() string",
    ),
    (
        "List|IList|IEnumerable|ICollection|IReadOnlyList",
        "Add(T item)|AddRange(IEnumerable items)|Insert(int index, T item)|Remove(T item) bool|RemoveAt(int index)|RemoveAll(Predicate match) int|Clear()|Contains(T item) bool|IndexOf(T item) int|Count int|Sort()|Reverse()|Find(Predicate match)|FindAll(Predicate match) List|ForEach(Action action)|ToArray() []|Where(Func predicate) List|Select(Func selector) List|First()|FirstOrDefault()|Last()|LastOrDefault()|Single()|Any() bool|All(Func predicate) bool|Count() int|Sum() int|Max()|Min()|Average() double|OrderBy(Func key) List|OrderByDescending(Func key) List|GroupBy(Func key) List|Distinct() List|Skip(int count) List|Take(int count) List|ToList() List|ToDictionary(Func key) Dictionary|Aggregate(Func f)",
    ),
    (
        "[]|Array",
        "Length int|Contains(T item) bool|Where(Func predicate) List|Select(Func selector) List|First()|Last()|Any() bool|Count() int|ToList() List|Clone() object|CopyTo(Array dest, int index)|*Sort(Array a)|*Reverse(Array a)|*IndexOf(Array a, object value) int|*Empty() []",
    ),
    (
        "Dictionary|IDictionary",
        "Add(TKey key, TValue value)|Remove(TKey key) bool|ContainsKey(TKey key) bool|ContainsValue(TValue value) bool|TryGetValue(TKey key, out TValue value) bool|Clear()|Count int|Keys List|Values List",
    ),
    (
        "HashSet",
        "Add(T item) bool|Remove(T item) bool|Contains(T item) bool|Clear()|Count int|UnionWith(IEnumerable other)|IntersectWith(IEnumerable other)",
    ),
    (
        "Console",
        "*WriteLine(string value)|*Write(string value)|*ReadLine() string|*ReadKey() ConsoleKeyInfo|*Clear()|*Beep()|*ForegroundColor ConsoleColor|*BackgroundColor ConsoleColor|*ResetColor()|*Title string",
    ),
    (
        "Math",
        "*Abs(double value) double|*Max(int a, int b) int|*Min(int a, int b) int|*Pow(double x, double y) double|*Sqrt(double d) double|*Round(double value) double|*Floor(double d) double|*Ceiling(double d) double|*Sin(double a) double|*Cos(double a) double|*Log(double d) double|*Clamp(int value, int min, int max) int|*PI double|*E double",
    ),
    (
        "int|Int32|long|double|decimal|float",
        "ToString() string|CompareTo(int other) int|Equals(int other) bool|*Parse(string s) int|*TryParse(string s, out int result) bool|*MaxValue int|*MinValue int",
    ),
    (
        "Convert",
        "*ToInt32(object value) int|*ToDouble(object value) double|*ToString(object value) string|*ToBoolean(object value) bool|*ToDecimal(object value) decimal|*ToBase64String(byte[] bytes) string|*FromBase64String(string s) []",
    ),
    (
        "DateTime",
        "Year int|Month int|Day int|Hour int|Minute int|Second int|DayOfWeek DayOfWeek|Date DateTime|AddDays(double value) DateTime|AddHours(double value) DateTime|AddMinutes(double value) DateTime|AddMonths(int months) DateTime|AddYears(int value) DateTime|ToString(string format) string|ToShortDateString() string|*Now DateTime|*UtcNow DateTime|*Today DateTime|*Parse(string s) DateTime",
    ),
    (
        "File",
        "*ReadAllText(string path) string|*ReadAllLines(string path) []|*WriteAllText(string path, string contents)|*WriteAllLines(string path, IEnumerable lines)|*AppendAllText(string path, string contents)|*Exists(string path) bool|*Delete(string path)|*Copy(string from, string to)|*Move(string from, string to)",
    ),
    (
        "Path",
        "*Combine(string a, string b) string|*GetFileName(string path) string|*GetExtension(string path) string|*GetDirectoryName(string path) string|*GetFileNameWithoutExtension(string path) string|*GetFullPath(string path) string|*GetTempPath() string",
    ),
    (
        "Task",
        "Wait()|Result|ContinueWith(Action next) Task|IsCompleted bool|*Run(Action action) Task|*Delay(int milliseconds) Task|*WhenAll(params Task[] tasks) Task|*WhenAny(params Task[] tasks) Task|*FromResult(T result) Task|*CompletedTask Task",
    ),
    ("Guid", "ToString() string|*NewGuid() Guid|*Parse(string s) Guid|*Empty Guid"),
    ("Exception", "Message string|StackTrace string|InnerException Exception|ToString() string"),
    ("object", "ToString() string|Equals(object other) bool|GetHashCode() int|GetType() Type"),
];

const JS: &[(&str, &str)] = &[
    ("", "fetch() Promise|parseInt() Number|parseFloat() Number|Number() Number|String() String|Array() Array|require()"),
    (
        "String|string",
        "length Number|charAt(index) String|at(index) String|includes(text) Boolean|startsWith(text) Boolean|endsWith(text) Boolean|indexOf(text) Number|lastIndexOf(text) Number|slice(start, end) String|substring(start, end) String|trim() String|trimStart() String|trimEnd() String|toLowerCase() String|toUpperCase() String|replace(what, by) String|replaceAll(what, by) String|split(separator) Array|concat(text) String|repeat(count) String|padStart(length, fill) String|padEnd(length, fill) String|match(regexp) Array|matchAll(regexp)|search(regexp) Number|charCodeAt(index) Number|codePointAt(index) Number|localeCompare(other) Number|normalize() String|toString() String|*fromCharCode(code) String|*raw(strings) String",
    ),
    (
        "Array",
        "length Number|push(item) Number|pop()|shift()|unshift(item) Number|map(fn) Array|filter(fn) Array|forEach(fn)|reduce(fn, start)|find(fn)|findIndex(fn) Number|findLast(fn)|some(fn) Boolean|every(fn) Boolean|includes(item) Boolean|indexOf(item) Number|lastIndexOf(item) Number|join(separator) String|slice(start, end) Array|splice(start, count) Array|concat(other) Array|sort(compare) Array|reverse() Array|flat(depth) Array|flatMap(fn) Array|fill(value) Array|at(index)|keys()|values()|entries()|toSorted(compare) Array|toReversed() Array|toString() String|*isArray(value) Boolean|*from(items) Array|*of(items) Array",
    ),
    (
        "Object",
        "hasOwnProperty(key) Boolean|toString() String|valueOf()|*keys(obj) Array|*values(obj) Array|*entries(obj) Array|*assign(target, source)|*freeze(obj)|*fromEntries(entries)|*create(proto)|*defineProperty(obj, key, descriptor)|*getOwnPropertyNames(obj) Array",
    ),
    (
        "Number|number",
        "toFixed(digits) String|toString(radix) String|toPrecision(digits) String|toLocaleString() String|*isInteger(value) Boolean|*isNaN(value) Boolean|*isFinite(value) Boolean|*parseFloat(text) Number|*parseInt(text, radix) Number|*MAX_SAFE_INTEGER Number|*EPSILON Number",
    ),
    (
        "Math",
        "*abs(x) Number|*max(a, b) Number|*min(a, b) Number|*round(x) Number|*floor(x) Number|*ceil(x) Number|*trunc(x) Number|*sqrt(x) Number|*pow(x, y) Number|*random() Number|*sign(x) Number|*sin(x) Number|*cos(x) Number|*tan(x) Number|*atan2(y, x) Number|*log(x) Number|*log2(x) Number|*log10(x) Number|*exp(x) Number|*hypot(a, b) Number|*PI Number|*E Number",
    ),
    ("JSON", "*parse(text)|*stringify(value, replacer, space) String"),
    (
        "console",
        "*log(message)|*error(message)|*warn(message)|*info(message)|*debug(message)|*table(data)|*dir(obj)|*time(label)|*timeEnd(label)|*trace()|*assert(condition, message)|*group(label)|*groupEnd()|*clear()|*count(label)",
    ),
    (
        "Promise",
        "then(fn) Promise|catch(fn) Promise|finally(fn) Promise|*all(promises) Promise|*allSettled(promises) Promise|*race(promises) Promise|*any(promises) Promise|*resolve(value) Promise|*reject(reason) Promise",
    ),
    ("Map", "set(key, value) Map|get(key)|has(key) Boolean|delete(key) Boolean|clear()|size Number|forEach(fn)|keys()|values()|entries()"),
    ("Set", "add(value) Set|has(value) Boolean|delete(value) Boolean|clear()|size Number|forEach(fn)|values()"),
    (
        "Date",
        "getFullYear() Number|getMonth() Number|getDate() Number|getDay() Number|getHours() Number|getMinutes() Number|getSeconds() Number|getMilliseconds() Number|getTime() Number|setFullYear(year)|setMonth(month)|setDate(day)|setHours(hours)|toISOString() String|toLocaleDateString() String|toLocaleTimeString() String|toLocaleString() String|toString() String|*now() Number|*parse(text) Number",
    ),
    ("RegExp", "test(text) Boolean|exec(text) Array|source String|flags String|lastIndex Number"),
    (
        "document",
        "*getElementById(id) Element|*querySelector(selector) Element|*querySelectorAll(selector) Array|*createElement(tag) Element|*createTextNode(text)|*addEventListener(type, fn)|*removeEventListener(type, fn)|*getElementsByClassName(name) Array|*getElementsByTagName(name) Array|*body Element|*head Element|*documentElement Element|*title String|*cookie String|*location|*activeElement Element",
    ),
    (
        "Element|HTMLElement",
        "textContent String|innerHTML String|innerText String|id String|className String|classList|style|value String|children Array|parentElement Element|firstElementChild Element|nextElementSibling Element|dataset|addEventListener(type, fn)|removeEventListener(type, fn)|appendChild(node)|append(node)|prepend(node)|remove()|removeChild(node)|replaceWith(node)|querySelector(selector) Element|querySelectorAll(selector) Array|getAttribute(name) String|setAttribute(name, value)|removeAttribute(name)|hasAttribute(name) Boolean|closest(selector) Element|matches(selector) Boolean|getBoundingClientRect()|focus()|blur()|click()|scrollIntoView()|cloneNode(deep) Element|insertAdjacentHTML(position, html)",
    ),
    (
        "window",
        "*addEventListener(type, fn)|*removeEventListener(type, fn)|*setTimeout(fn, ms) Number|*setInterval(fn, ms) Number|*clearTimeout(id)|*clearInterval(id)|*requestAnimationFrame(fn) Number|*alert(message)|*confirm(message) Boolean|*prompt(message) String|*open(url)|*fetch(url) Promise|*innerWidth Number|*innerHeight Number|*scrollTo(x, y)|*location|*localStorage localStorage|*sessionStorage localStorage|*document document|*navigator|*history",
    ),
    (
        "localStorage|sessionStorage",
        "*getItem(key) String|*setItem(key, value)|*removeItem(key)|*clear()|*length Number|*key(index) String",
    ),
    ("Response", "json() Promise|text() Promise|blob() Promise|ok Boolean|status Number|statusText String|headers|url String"),
    ("process", "*argv Array|*env|*exit(code)|*cwd() String|*platform String|*stdout|*stdin|*on(event, fn)|*nextTick(fn)|*memoryUsage()"),
];

const PYTHON: &[(&str, &str)] = &[
    (
        "",
        "open() file|input() str|str() str|repr() str|list() list|dict() dict|set() set|tuple() tuple|sorted() list|range() range|len() int|int() int|float() float|format() str|chr() str|bytes() bytes",
    ),
    (
        "str",
        "upper() str|lower() str|strip(chars) str|lstrip(chars) str|rstrip(chars) str|split(sep) list|rsplit(sep) list|splitlines() list|join(items) str|replace(old, new) str|find(sub) int|rfind(sub) int|index(sub) int|count(sub) int|startswith(prefix) bool|endswith(suffix) bool|format(*args) str|title() str|capitalize() str|swapcase() str|casefold() str|center(width) str|ljust(width) str|rjust(width) str|zfill(width) str|partition(sep) tuple|rpartition(sep) tuple|removeprefix(prefix) str|removesuffix(suffix) str|encode(encoding) bytes|isdigit() bool|isalpha() bool|isalnum() bool|isspace() bool|isupper() bool|islower() bool|isnumeric() bool|expandtabs(size) str|translate(table) str",
    ),
    (
        "list|List",
        "append(item)|extend(items)|insert(index, item)|remove(item)|pop(index)|clear()|index(item) int|count(item) int|sort(key)|reverse()|copy() list",
    ),
    (
        "dict|Dict",
        "get(key, default)|keys()|values()|items()|pop(key)|popitem() tuple|update(other)|setdefault(key, default)|clear()|copy() dict|fromkeys(keys) dict",
    ),
    (
        "set|Set",
        "add(item)|remove(item)|discard(item)|pop()|clear()|union(other) set|intersection(other) set|difference(other) set|symmetric_difference(other) set|update(other)|issubset(other) bool|issuperset(other) bool|isdisjoint(other) bool|copy() set",
    ),
    ("tuple", "count(item) int|index(item) int"),
    ("bytes", "decode(encoding) str|hex() str|split(sep) list|strip() bytes|startswith(prefix) bool|endswith(suffix) bool"),
    ("int|float", "bit_length() int|to_bytes(length, byteorder) bytes|is_integer() bool|as_integer_ratio() tuple|real|imag"),
    (
        "file",
        "read() str|readline() str|readlines() list|write(text) int|writelines(lines)|close()|seek(offset)|tell() int|flush()|name str|closed bool|mode str",
    ),
    (
        "os",
        "*getcwd() str|*listdir(path) list|*mkdir(path)|*makedirs(path)|*remove(path)|*rename(src, dst)|*rmdir(path)|*getenv(key) str|*environ dict|*path path|*system(command) int|*walk(top)|*chdir(path)|*sep str|*linesep str|*name str|*getpid() int|*scandir(path)|*stat(path)|*cpu_count() int|*urandom(n) bytes",
    ),
    (
        "path",
        "*join(a, b) str|*exists(path) bool|*isfile(path) bool|*isdir(path) bool|*basename(path) str|*dirname(path) str|*abspath(path) str|*splitext(path) tuple|*split(path) tuple|*getsize(path) int|*expanduser(path) str|*normpath(path) str|*relpath(path) str|*getmtime(path) float",
    ),
    (
        "sys",
        "*argv list|*exit(code)|*path list|*stdin file|*stdout file|*stderr file|*platform str|*version str|*version_info|*modules dict|*executable str|*maxsize int|*getsizeof(obj) int",
    ),
    (
        "math",
        "*sqrt(x) float|*floor(x) int|*ceil(x) int|*pow(x, y) float|*sin(x) float|*cos(x) float|*tan(x) float|*atan2(y, x) float|*log(x) float|*log2(x) float|*log10(x) float|*exp(x) float|*fabs(x) float|*gcd(a, b) int|*factorial(n) int|*isnan(x) bool|*isinf(x) bool|*radians(x) float|*degrees(x) float|*hypot(x, y) float|*trunc(x) int|*pi float|*e float|*inf float",
    ),
    ("json", "*loads(text)|*dumps(obj) str|*load(file)|*dump(obj, file)"),
    (
        "re",
        "*match(pattern, text) Match|*search(pattern, text) Match|*fullmatch(pattern, text) Match|*findall(pattern, text) list|*finditer(pattern, text)|*sub(pattern, repl, text) str|*split(pattern, text) list|*compile(pattern) Pattern|*escape(text) str|*IGNORECASE|*MULTILINE|*DOTALL",
    ),
    ("Match", "group(n) str|groups() tuple|groupdict() dict|start() int|end() int|span() tuple"),
    (
        "Pattern",
        "match(text) Match|search(text) Match|fullmatch(text) Match|findall(text) list|finditer(text)|sub(repl, text) str|split(text) list",
    ),
    (
        "random",
        "*random() float|*randint(a, b) int|*choice(items)|*choices(items, k) list|*shuffle(items)|*sample(items, k) list|*uniform(a, b) float|*seed(value)|*randrange(start, stop) int",
    ),
    (
        "time",
        "*time() float|*sleep(seconds)|*strftime(format) str|*perf_counter() float|*monotonic() float|*localtime()|*gmtime()|*time_ns() int",
    ),
    (
        "datetime",
        "year int|month int|day int|hour int|minute int|second int|date() datetime|time()|weekday() int|isoformat() str|strftime(format) str|timestamp() float|replace(year) datetime|*now() datetime|*today() datetime|*utcnow() datetime|*strptime(text, format) datetime|*fromisoformat(text) datetime|*fromtimestamp(ts) datetime",
    ),
    (
        "Path",
        "exists() bool|is_file() bool|is_dir() bool|read_text() str|write_text(text) int|read_bytes() bytes|mkdir(parents)|unlink()|rename(target) Path|iterdir()|glob(pattern)|rglob(pattern)|resolve() Path|joinpath(other) Path|with_suffix(suffix) Path|with_name(name) Path|open(mode) file|stat()|name str|stem str|suffix str|parent Path|parts tuple|*cwd() Path|*home() Path",
    ),
];

const KOTLIN: &[(&str, &str)] = &[
    (
        "",
        "listOf() List|mutableListOf() List|arrayListOf() List|emptyList() List|mapOf() Map|mutableMapOf() Map|hashMapOf() Map|setOf() Set|mutableSetOf() Set|readLine() String|readln() String|arrayOf() List|buildString() String",
    ),
    (
        "String|CharSequence",
        "length Int|isEmpty() Boolean|isNotEmpty() Boolean|isBlank() Boolean|isNotBlank() Boolean|contains(other: String) Boolean|startsWith(prefix: String) Boolean|endsWith(suffix: String) Boolean|indexOf(s: String) Int|lastIndexOf(s: String) Int|substring(start: Int, end: Int) String|substringBefore(delimiter: String) String|substringAfter(delimiter: String) String|trim() String|lowercase() String|uppercase() String|replace(old: String, new: String) String|split(delimiter: String) List|lines() List|toInt() Int|toIntOrNull() Int|toDouble() Double|toLong() Long|toBoolean() Boolean|toCharArray()|reversed() String|repeat(n: Int) String|padStart(length: Int) String|padEnd(length: Int) String|first() Char|last() Char|take(n: Int) String|drop(n: Int) String|removePrefix(prefix: String) String|removeSuffix(suffix: String) String|format(args) String|equals(other: String) Boolean|compareTo(other: String) Int|toRegex() Regex|filter(predicate) String|count() Int|forEach(action)|capitalize() String",
    ),
    (
        "List|MutableList|ArrayList|Collection|Iterable|Array|Sequence",
        "size Int|indices|lastIndex Int|add(element) Boolean|addAll(elements) Boolean|remove(element) Boolean|removeAt(index: Int)|clear()|get(index: Int)|set(index: Int, element)|contains(element) Boolean|indexOf(element) Int|isEmpty() Boolean|isNotEmpty() Boolean|first()|firstOrNull()|last()|lastOrNull()|getOrNull(index: Int)|map(transform) List|mapNotNull(transform) List|mapIndexed(transform) List|filter(predicate) List|filterNot(predicate) List|filterNotNull() List|forEach(action)|forEachIndexed(action)|find(predicate)|any(predicate) Boolean|all(predicate) Boolean|none(predicate) Boolean|count() Int|sum() Int|sumOf(selector) Int|maxOrNull()|minOrNull()|sorted() List|sortedBy(selector) List|sortedDescending() List|reversed() List|distinct() List|take(n: Int) List|drop(n: Int) List|joinToString(separator: String) String|toMutableList() List|toList() List|toSet() Set|groupBy(keySelector) Map|associateBy(keySelector) Map|zip(other) List|flatMap(transform) List|flatten() List|fold(initial, operation)|reduce(operation)|partition(predicate)|chunked(size: Int) List|windowed(size: Int) List|shuffled() List|random()|sort()|sortBy(selector)|subList(from: Int, to: Int) List|plus(element) List|minus(element) List|withIndex()|asSequence() List",
    ),
    (
        "Map|MutableMap|HashMap",
        "size Int|keys Set|values List|entries Set|get(key)|getOrDefault(key, default)|getOrElse(key, default)|getValue(key)|put(key, value)|remove(key)|containsKey(key) Boolean|containsValue(value) Boolean|isEmpty() Boolean|isNotEmpty() Boolean|clear()|forEach(action)|map(transform) List|filter(predicate) Map|filterKeys(predicate) Map|filterValues(predicate) Map|mapValues(transform) Map|mapKeys(transform) Map|toMutableMap() Map|toList() List|getOrPut(key, default)|putAll(from)",
    ),
    (
        "Set|MutableSet|HashSet",
        "size Int|add(element) Boolean|remove(element) Boolean|contains(element) Boolean|isEmpty() Boolean|clear()|forEach(action)|map(transform) List|filter(predicate) List|union(other) Set|intersect(other) Set|subtract(other) Set|toList() List|toMutableSet() Set",
    ),
    (
        "Int|Long|Double|Float",
        "toString() String|toInt() Int|toLong() Long|toDouble() Double|toFloat() Float|toChar() Char|coerceIn(min, max) Int|coerceAtLeast(min) Int|coerceAtMost(max) Int|compareTo(other) Int|until(to)|downTo(to)|rangeTo(other)|*MAX_VALUE Int|*MIN_VALUE Int",
    ),
    (
        "StringBuilder",
        "append(value) StringBuilder|appendLine(value) StringBuilder|insert(index: Int, value) StringBuilder|clear() StringBuilder|reverse() StringBuilder|length Int|toString() String",
    ),
    (
        "Regex",
        "matches(input: String) Boolean|find(input: String)|findAll(input: String)|replace(input: String, replacement: String) String|containsMatchIn(input: String) Boolean|split(input: String) List",
    ),
    (
        "Math",
        "*abs(a) Int|*max(a, b) Int|*min(a, b) Int|*sqrt(a) Double|*pow(a, b) Double|*round(a) Long|*floor(a) Double|*ceil(a) Double|*random() Double|*PI Double",
    ),
    (
        "System",
        "*currentTimeMillis() Long|*nanoTime() Long|*getenv(name: String) String|*exit(status: Int)|*out PrintStream|*err PrintStream",
    ),
    ("PrintStream", "println(x)|print(x)|printf(format: String, args)"),
];

const RUST: &[(&str, &str)] = &[
    ("", "format!() String|vec!() Vec|String() String"),
    (
        "String|str",
        "len() usize|is_empty() bool|push_str(s: &str)|push(c: char)|pop() Option|clear()|as_str() str|as_bytes()|to_string() String|to_owned() String|to_uppercase() String|to_lowercase() String|trim() str|trim_start() str|trim_end() str|contains(pat) bool|starts_with(pat) bool|ends_with(pat) bool|find(pat) Option|rfind(pat) Option|replace(from, to: &str) String|replacen(from, to: &str, count: usize) String|split(pat) Iterator|split_whitespace() Iterator|splitn(n: usize, pat) Iterator|split_once(pat) Option|lines() Iterator|chars() Iterator|bytes() Iterator|char_indices() Iterator|parse() Result|repeat(n: usize) String|insert(idx: usize, c: char)|insert_str(idx: usize, s: &str)|remove(idx: usize) char|truncate(len: usize)|strip_prefix(prefix) Option|strip_suffix(suffix) Option|eq_ignore_ascii_case(other: &str) bool|is_char_boundary(idx: usize) bool|capacity() usize|into_bytes() Vec|clone() String|*new() String|*from(s: &str) String|*with_capacity(n: usize) String|*from_utf8(v: Vec<u8>) Result|*from_utf8_lossy(v: &[u8])",
    ),
    (
        "Vec|VecDeque",
        "len() usize|is_empty() bool|push(value)|pop() Option|insert(index: usize, value)|remove(index: usize)|clear()|get(index: usize) Option|get_mut(index: usize) Option|first() Option|last() Option|iter() Iterator|iter_mut() Iterator|into_iter() Iterator|contains(x) bool|sort()|sort_by(compare)|sort_by_key(key)|sort_unstable()|dedup()|reverse()|extend(iter)|truncate(len: usize)|retain(keep)|drain(range) Iterator|join(sep: &str) String|concat()|capacity() usize|reserve(additional: usize)|as_slice()|to_vec() Vec|split_at(mid: usize)|chunks(size: usize) Iterator|windows(size: usize) Iterator|binary_search(x) Result|swap(a: usize, b: usize)|append(other: &mut Vec)|starts_with(needle) bool|push_back(value)|push_front(value)|pop_front() Option|pop_back() Option|clone() Vec|*new() Vec|*with_capacity(n: usize) Vec|*from(a) Vec",
    ),
    (
        "Option",
        "is_some() bool|is_none() bool|unwrap()|expect(msg: &str)|unwrap_or(default)|unwrap_or_default()|unwrap_or_else(f)|map(f) Option|and_then(f) Option|ok_or(err) Result|ok_or_else(f) Result|filter(predicate) Option|or(other) Option|or_else(f) Option|take() Option|as_ref() Option|as_mut() Option|as_deref() Option|cloned() Option|copied() Option|is_some_and(f) bool|iter() Iterator|zip(other) Option|unwrap_unchecked()|clone() Option",
    ),
    (
        "Result",
        "is_ok() bool|is_err() bool|unwrap()|expect(msg: &str)|unwrap_or(default)|unwrap_or_default()|unwrap_or_else(f)|unwrap_err()|map(f) Result|map_err(f) Result|and_then(f) Result|ok() Option|err() Option|or_else(f) Result|as_ref() Result|is_ok_and(f) bool",
    ),
    (
        "HashMap|BTreeMap",
        "insert(key, value) Option|get(key) Option|get_mut(key) Option|remove(key) Option|contains_key(key) bool|len() usize|is_empty() bool|clear()|entry(key) Entry|keys() Iterator|values() Iterator|values_mut() Iterator|iter() Iterator|iter_mut() Iterator|into_iter() Iterator|extend(iter)|retain(keep)|get_or_insert_with(key, f)|first_key_value() Option|last_key_value() Option|range(range) Iterator|clone() HashMap|*new() HashMap|*with_capacity(n: usize) HashMap|*from(a) HashMap",
    ),
    ("Entry", "or_insert(default)|or_insert_with(f)|or_default()|and_modify(f) Entry|key()"),
    (
        "HashSet|BTreeSet",
        "insert(value) bool|remove(value) bool|contains(value) bool|len() usize|is_empty() bool|clear()|iter() Iterator|union(other) Iterator|intersection(other) Iterator|difference(other) Iterator|is_subset(other) bool|extend(iter)|retain(keep)|*new() HashSet",
    ),
    (
        "Iterator",
        "map(f) Iterator|filter(predicate) Iterator|filter_map(f) Iterator|flat_map(f) Iterator|flatten() Iterator|enumerate() Iterator|zip(other) Iterator|chain(other) Iterator|rev() Iterator|skip(n: usize) Iterator|take(n: usize) Iterator|skip_while(predicate) Iterator|take_while(predicate) Iterator|step_by(step: usize) Iterator|peekable() Iterator|cloned() Iterator|copied() Iterator|inspect(f) Iterator|collect()|count() usize|sum()|product()|min() Option|max() Option|min_by_key(f) Option|max_by_key(f) Option|next() Option|last() Option|nth(n: usize) Option|find(predicate) Option|position(predicate) Option|any(predicate) bool|all(predicate) bool|fold(init, f)|for_each(f)|partition(predicate)|unzip()|by_ref() Iterator",
    ),
    ("Box|Rc|Arc", "as_ref()|clone()|*new(value) Box"),
    (
        "PathBuf|Path",
        "exists() bool|is_file() bool|is_dir() bool|join(path) PathBuf|push(path)|pop() bool|parent() Option|file_name() Option|file_stem() Option|extension() Option|with_extension(ext) PathBuf|to_str() Option|to_string_lossy()|display()|as_path() Path|to_path_buf() PathBuf|read_dir() Result|metadata() Result|canonicalize() Result|*new(s) Path|*from(s) PathBuf",
    ),
];

const GOLANG: &[(&str, &str)] = &[
    (
        "fmt",
        "*Println(a ...any)|*Printf(format string, a ...any)|*Print(a ...any)|*Sprintf(format string, a ...any) string|*Sprint(a ...any) string|*Sprintln(a ...any) string|*Errorf(format string, a ...any) error|*Fprintf(w io.Writer, format string, a ...any)|*Fprintln(w io.Writer, a ...any)|*Fprint(w io.Writer, a ...any)|*Scanln(a ...any)|*Scanf(format string, a ...any)|*Scan(a ...any)|*Sscanf(str string, format string, a ...any)",
    ),
    (
        "strings",
        "*Contains(s, substr string) bool|*HasPrefix(s, prefix string) bool|*HasSuffix(s, suffix string) bool|*Index(s, substr string) int|*LastIndex(s, substr string) int|*Split(s, sep string) []string|*Join(elems []string, sep string) string|*Replace(s, old, new string, n int) string|*ReplaceAll(s, old, new string) string|*ToLower(s string) string|*ToUpper(s string) string|*TrimSpace(s string) string|*Trim(s, cutset string) string|*TrimPrefix(s, prefix string) string|*TrimSuffix(s, suffix string) string|*TrimLeft(s, cutset string) string|*TrimRight(s, cutset string) string|*Fields(s string) []string|*Repeat(s string, count int) string|*Count(s, substr string) int|*EqualFold(s, t string) bool|*Title(s string) string|*Cut(s, sep string)|*SplitN(s, sep string, n int) []string|*NewReader(s string)|*NewReplacer(oldnew ...string)|*Builder",
    ),
    (
        "strconv",
        "*Itoa(i int) string|*Atoi(s string)|*ParseInt(s string, base int, bitSize int)|*ParseFloat(s string, bitSize int)|*ParseBool(str string)|*FormatInt(i int64, base int) string|*FormatFloat(f float64, fmt byte, prec, bitSize int) string|*Quote(s string) string|*Unquote(s string)",
    ),
    (
        "os",
        "*Args []string|*Exit(code int)|*Getenv(key string) string|*Setenv(key, value string) error|*ReadFile(name string)|*WriteFile(name string, data []byte, perm FileMode) error|*Open(name string)|*Create(name string)|*OpenFile(name string, flag int, perm FileMode)|*Remove(name string) error|*RemoveAll(path string) error|*Mkdir(name string, perm FileMode) error|*MkdirAll(path string, perm FileMode) error|*Rename(oldpath, newpath string) error|*Stat(name string)|*Getwd()|*Chdir(dir string) error|*ReadDir(name string)|*Stdin|*Stdout|*Stderr|*IsNotExist(err error) bool|*Hostname()|*UserHomeDir()",
    ),
    (
        "time",
        "*Now() Time|*Since(t Time) Duration|*Until(t Time) Duration|*Sleep(d Duration)|*Parse(layout, value string)|*After(d Duration)|*Tick(d Duration)|*NewTimer(d Duration)|*NewTicker(d Duration)|*Unix(sec int64, nsec int64) Time|*Second Duration|*Millisecond Duration|*Minute Duration|*Hour Duration|*RFC3339 string",
    ),
    (
        "Time",
        "Format(layout string) string|Unix() int64|UnixMilli() int64|Add(d Duration) Time|Sub(u Time) Duration|Before(u Time) bool|After(u Time) bool|Equal(u Time) bool|Year() int|Month()|Day() int|Hour() int|Minute() int|Second() int|Weekday()|IsZero() bool|UTC() Time|Local() Time|Truncate(d Duration) Time|AddDate(years, months, days int) Time|String() string",
    ),
    ("Duration", "Seconds() float64|Milliseconds() int64|Minutes() float64|Hours() float64|String() string|Round(m Duration) Duration"),
    (
        "math",
        "*Abs(x float64) float64|*Max(x, y float64) float64|*Min(x, y float64) float64|*Sqrt(x float64) float64|*Pow(x, y float64) float64|*Floor(x float64) float64|*Ceil(x float64) float64|*Round(x float64) float64|*Trunc(x float64) float64|*Sin(x float64) float64|*Cos(x float64) float64|*Log(x float64) float64|*Mod(x, y float64) float64|*Inf(sign int) float64|*IsNaN(f float64) bool|*Pi|*MaxInt64|*MaxInt",
    ),
    (
        "errors",
        "*New(text string) error|*Is(err, target error) bool|*As(err error, target any) bool|*Unwrap(err error) error|*Join(errs ...error) error",
    ),
    ("error", "Error() string"),
    (
        "sort",
        "*Ints(x []int)|*Strings(x []string)|*Float64s(x []float64)|*Slice(x any, less func(i, j int) bool)|*SliceStable(x any, less func(i, j int) bool)|*Search(n int, f func(int) bool) int|*SearchInts(a []int, x int) int",
    ),
    (
        "json",
        "*Marshal(v any)|*MarshalIndent(v any, prefix, indent string)|*Unmarshal(data []byte, v any) error|*NewDecoder(r io.Reader)|*NewEncoder(w io.Writer)|*Valid(data []byte) bool",
    ),
    (
        "http",
        "*Get(url string)|*Post(url, contentType string, body io.Reader)|*HandleFunc(pattern string, handler func(ResponseWriter, *Request))|*Handle(pattern string, handler Handler)|*ListenAndServe(addr string, handler Handler) error|*NewRequest(method, url string, body io.Reader)|*Error(w ResponseWriter, error string, code int)|*Redirect(w ResponseWriter, r *Request, url string, code int)|*NewServeMux()|*FileServer(root FileSystem)|*StatusOK|*StatusNotFound|*StatusBadRequest|*StatusInternalServerError|*MethodGet|*MethodPost|*DefaultClient",
    ),
    ("io", "*ReadAll(r Reader)|*Copy(dst Writer, src Reader)|*WriteString(w Writer, s string)|*EOF error|*Discard|*NopCloser(r Reader)"),
    (
        "bytes",
        "*Contains(b, subslice []byte) bool|*Equal(a, b []byte) bool|*Split(s, sep []byte)|*Join(s [][]byte, sep []byte) []byte|*TrimSpace(s []byte) []byte|*NewBuffer(buf []byte)|*NewReader(b []byte)|*Buffer",
    ),
    (
        "log",
        "*Println(v ...any)|*Printf(format string, v ...any)|*Print(v ...any)|*Fatal(v ...any)|*Fatalf(format string, v ...any)|*Fatalln(v ...any)|*Panic(v ...any)|*Panicf(format string, v ...any)|*SetFlags(flag int)|*SetPrefix(prefix string)|*New(out io.Writer, prefix string, flag int)",
    ),
    (
        "filepath",
        "*Join(elem ...string) string|*Base(path string) string|*Dir(path string) string|*Ext(path string) string|*Abs(path string)|*Walk(root string, fn WalkFunc) error|*WalkDir(root string, fn fs.WalkDirFunc) error|*Glob(pattern string)|*Clean(path string) string|*Rel(basepath, targpath string)|*Split(path string)",
    ),
    ("sync", "*WaitGroup|*Mutex|*RWMutex|*Once|*Map|*Pool"),
    ("WaitGroup", "Add(delta int)|Done()|Wait()|Go(f func())"),
    ("Mutex|RWMutex", "Lock()|Unlock()|TryLock() bool|RLock()|RUnlock()"),
    (
        "context",
        "*Background() Context|*TODO() Context|*WithCancel(parent Context)|*WithTimeout(parent Context, timeout time.Duration)|*WithDeadline(parent Context, d time.Time)|*WithValue(parent Context, key, val any) Context",
    ),
    ("Context", "Done()|Err() error|Value(key any)|Deadline()"),
    ("rand", "*Intn(n int) int|*Int() int|*Float64() float64|*Perm(n int) []int|*Shuffle(n int, swap func(i, j int))|*Seed(seed int64)"),
    ("regexp", "*MustCompile(str string) Regexp|*Compile(expr string)|*MatchString(pattern string, s string)|*QuoteMeta(s string) string"),
    (
        "Regexp",
        "MatchString(s string) bool|FindString(s string) string|FindAllString(s string, n int) []string|FindStringSubmatch(s string) []string|ReplaceAllString(src, repl string) string|Split(s string, n int) []string|String() string",
    ),
];

const CPP: &[(&str, &str)] = &[
    (
        "string|wstring|string_view",
        "size() size_t|length() size_t|empty() bool|clear()|c_str()|data()|at(size_t pos)|front()|back()|push_back(char c)|pop_back()|append(const string& s) string|substr(size_t pos, size_t len) string|find(const string& s) size_t|rfind(const string& s) size_t|find_first_of(const string& s) size_t|find_last_of(const string& s) size_t|replace(size_t pos, size_t len, const string& s) string|insert(size_t pos, const string& s) string|erase(size_t pos, size_t len) string|compare(const string& s) int|starts_with(const string& s) bool|ends_with(const string& s) bool|contains(const string& s) bool|begin()|end()|rbegin()|rend()|resize(size_t n)|reserve(size_t n)|capacity() size_t|swap(string& other)|*npos size_t",
    ),
    (
        "vector|deque|list|array",
        "size() size_t|empty() bool|push_back(const T& value)|emplace_back(Args&&... args)|pop_back()|front()|back()|at(size_t pos)|clear()|begin()|end()|rbegin()|rend()|cbegin()|cend()|insert(iterator pos, const T& value)|erase(iterator pos)|resize(size_t n)|reserve(size_t n)|capacity() size_t|data()|swap(vector& other)|assign(size_t n, const T& value)|shrink_to_fit()|push_front(const T& value)|pop_front()",
    ),
    (
        "map|unordered_map|multimap",
        "size() size_t|empty() bool|insert(const value_type& value)|emplace(Args&&... args)|erase(const Key& key)|find(const Key& key)|count(const Key& key) size_t|contains(const Key& key) bool|at(const Key& key)|clear()|begin()|end()|try_emplace(const Key& key, Args&&... args)|insert_or_assign(const Key& key, T&& value)|lower_bound(const Key& key)|upper_bound(const Key& key)",
    ),
    (
        "set|unordered_set|multiset",
        "size() size_t|empty() bool|insert(const T& value)|emplace(Args&&... args)|erase(const T& value)|find(const T& value)|count(const T& value) size_t|contains(const T& value) bool|clear()|begin()|end()",
    ),
    ("unique_ptr|shared_ptr|weak_ptr", "get()|reset()|release()|swap(unique_ptr& other)|use_count() long|lock() shared_ptr|expired() bool"),
    ("optional", "has_value() bool|value()|value_or(T&& other)|reset()|emplace(Args&&... args)"),
    ("pair", "first|second|swap(pair& other)"),
    ("stack|queue|priority_queue", "push(const T& value)|pop()|top()|front()|back()|empty() bool|size() size_t|emplace(Args&&... args)"),
    (
        "ifstream|ofstream|fstream|stringstream|ostringstream|istringstream",
        "open(const char* filename)|close()|is_open() bool|good() bool|eof() bool|fail() bool|str() string|clear()|get()|getline(char* s, streamsize n)|read(char* s, streamsize n)|write(const char* s, streamsize n)|flush()|seekg(streampos pos)|tellg()",
    ),
    ("thread", "join()|detach()|joinable() bool|get_id()"),
    ("mutex", "lock()|unlock()|try_lock() bool"),
    (
        "std",
        "*cout|*cin|*cerr|*endl|*string|*vector|*map|*unordered_map|*set|*unordered_set|*pair|*tuple|*optional|*variant|*array|*deque|*list|*queue|*stack|*unique_ptr|*shared_ptr|*make_unique()|*make_shared()|*move()|*forward()|*swap()|*sort()|*find()|*find_if()|*count()|*for_each()|*transform()|*accumulate()|*reverse()|*min()|*max()|*abs()|*to_string() string|*stoi() int|*stod() double|*getline()|*function|*thread|*mutex|*lock_guard|*chrono|*size_t|*begin()|*end()|*distance()|*make_pair()|*numeric_limits|*runtime_error|*exception|*ifstream|*ofstream|*stringstream|*string_view|*nullopt|*format() string|*println()",
    ),
];

const SWIFT: &[(&str, &str)] = &[
    (
        "String|Substring",
        "count Int|isEmpty Bool|first|last|startIndex|endIndex|hasPrefix(_ prefix: String) Bool|hasSuffix(_ suffix: String) Bool|contains(_ other: String) Bool|uppercased() String|lowercased() String|capitalized String|append(_ other: String)|insert(_ c: Character, at: Index)|removeAll()|removeFirst()|removeLast()|split(separator: Character) Array|components(separatedBy: String) Array|replacingOccurrences(of: String, with: String) String|trimmingCharacters(in: CharacterSet) String|prefix(_ maxLength: Int) String|suffix(_ maxLength: Int) String|dropFirst() String|dropLast() String|reversed() Array|map(_ transform) Array|filter(_ isIncluded) String|firstIndex(of: Character)|utf8|unicodeScalars|description String|isNumber Bool",
    ),
    (
        "Array|Set",
        "count Int|isEmpty Bool|first|last|indices|append(_ newElement)|append(contentsOf:)|insert(_ newElement, at: Int)|remove(at: Int)|removeAll()|removeFirst()|removeLast()|popLast()|contains(_ element) Bool|firstIndex(of:)|map(_ transform) Array|compactMap(_ transform) Array|flatMap(_ transform) Array|filter(_ isIncluded) Array|reduce(_ initial, _ next)|forEach(_ body)|sorted() Array|sorted(by:) Array|sort()|reversed() Array|shuffled() Array|joined(separator: String) String|enumerated()|prefix(_ maxLength: Int) Array|suffix(_ maxLength: Int) Array|dropFirst() Array|dropLast() Array|min()|max()|first(where:)|allSatisfy(_ predicate) Bool|randomElement()|swapAt(_ i: Int, _ j: Int)|union(_ other) Set|intersection(_ other) Set|subtracting(_ other) Set",
    ),
    (
        "Dictionary",
        "count Int|isEmpty Bool|keys|values|removeValue(forKey:)|updateValue(_ value, forKey:)|removeAll()|mapValues(_ transform) Dictionary|filter(_ isIncluded) Dictionary|forEach(_ body)|sorted(by:) Array|merge(_ other, uniquingKeysWith:)|first|contains(where:) Bool",
    ),
    (
        "Int|Double|Float",
        "description String|magnitude|isMultiple(of: Int) Bool|rounded() Double|squareRoot() Double|isNaN Bool|*random(in: Range) Int|*max Int|*min Int|*pi Double|*zero Int",
    ),
    ("Optional", "map(_ transform)|flatMap(_ transform)"),
];

const DART: &[(&str, &str)] = &[
    (
        "String",
        "length int|isEmpty bool|isNotEmpty bool|contains(Pattern other) bool|startsWith(Pattern pattern) bool|endsWith(String other) bool|indexOf(Pattern pattern) int|lastIndexOf(Pattern pattern) int|substring(int start, int end) String|trim() String|trimLeft() String|trimRight() String|toLowerCase() String|toUpperCase() String|replaceAll(Pattern from, String replace) String|replaceFirst(Pattern from, String to) String|split(Pattern pattern) List|padLeft(int width) String|padRight(int width) String|compareTo(String other) int|codeUnitAt(int index) int|codeUnits List|runes|toString() String",
    ),
    (
        "List|Iterable|Set",
        "length int|isEmpty bool|isNotEmpty bool|first|last|reversed List|add(E value)|addAll(Iterable iterable)|insert(int index, E element)|remove(Object value) bool|removeAt(int index)|removeLast()|removeWhere(bool test(E element))|clear()|contains(Object element) bool|indexOf(E element) int|map(T f(E e)) List|where(bool test(E element)) List|forEach(void f(E element))|fold(T initial, T combine(T previous, E element))|reduce(E combine(E value, E element))|any(bool test(E element)) bool|every(bool test(E element)) bool|firstWhere(bool test(E element))|join(String separator) String|sort()|sublist(int start, int end) List|toList() List|toSet() Set|take(int count) List|skip(int count) List|expand(Iterable f(E element)) List|shuffle()|asMap() Map|*from(Iterable elements) List|*generate(int length, E generator(int index)) List|*filled(int length, E fill) List",
    ),
    (
        "Map",
        "length int|isEmpty bool|isNotEmpty bool|keys List|values List|entries List|containsKey(Object key) bool|containsValue(Object value) bool|remove(Object key)|clear()|forEach(void f(K key, V value))|putIfAbsent(K key, V ifAbsent())|addAll(Map other)|update(K key, V update(V value))|map(MapEntry f(K key, V value)) Map|removeWhere(bool test(K key, V value))",
    ),
    (
        "int|double|num",
        "abs() int|round() int|floor() int|ceil() int|toInt() int|toDouble() double|toString() String|toStringAsFixed(int digits) String|clamp(num lower, num upper) num|compareTo(num other) int|isEven bool|isOdd bool|isNaN bool|isNegative bool|*parse(String source) int|*tryParse(String source) int",
    ),
    (
        "Future",
        "then(FutureOr f(T value)) Future|catchError(Function onError) Future|whenComplete(FutureOr action()) Future|timeout(Duration limit) Future|*delayed(Duration duration) Future|*value(T value) Future|*wait(Iterable futures) Future",
    ),
    (
        "DateTime",
        "year int|month int|day int|hour int|minute int|second int|weekday int|millisecondsSinceEpoch int|add(Duration duration) DateTime|subtract(Duration duration) DateTime|difference(DateTime other) Duration|isBefore(DateTime other) bool|isAfter(DateTime other) bool|toIso8601String() String|toLocal() DateTime|toUtc() DateTime|*now() DateTime|*parse(String text) DateTime",
    ),
];

const RUBY: &[(&str, &str)] = &[
    (
        "String",
        "length Integer|size Integer|upcase String|downcase String|capitalize String|swapcase String|strip String|lstrip String|rstrip String|chomp String|chop String|reverse String|include?(other)|start_with?(prefix)|end_with?(suffix)|empty?|index(substring) Integer|split(pattern) Array|sub(pattern, replacement) String|gsub(pattern, replacement) String|chars Array|lines Array|bytes Array|to_i Integer|to_f Float|to_s String|to_sym Symbol|center(width) String|ljust(width) String|rjust(width) String|each_char|each_line|match(pattern)|match?(pattern)|scan(pattern) Array|tr(from, to) String|delete(chars) String|squeeze String|count(chars) Integer|concat(other) String|freeze String|frozen?|encoding|force_encoding(encoding) String|unpack(format) Array|format(args) String|*new(str) String",
    ),
    (
        "Array",
        "length Integer|size Integer|count Integer|first|last|push(item) Array|pop|shift|unshift(item) Array|insert(index, item) Array|each|each_with_index|map Array|select Array|reject Array|find|find_index(item) Integer|include?(item)|index(item) Integer|empty?|any?|all?|none?|sort Array|sort_by Array|reverse Array|uniq Array|compact Array|flatten Array|join(separator) String|sum|min|max|take(n) Array|drop(n) Array|sample|shuffle Array|zip(other) Array|reduce(initial)|inject(initial)|group_by Hash|partition Array|each_slice(n)|delete(item)|delete_at(index)|delete_if Array|clear Array|concat(other) Array|flat_map Array|tally Hash|to_h Hash|*new(size) Array",
    ),
    (
        "Hash",
        "keys Array|values Array|length Integer|size Integer|each|each_pair|each_key|each_value|map Array|select Hash|reject Hash|key?(key)|has_key?(key)|value?(value)|fetch(key, default)|dig(key)|merge(other) Hash|merge!(other) Hash|delete(key)|empty?|any?|to_a Array|sort_by Array|min_by|max_by|transform_values Hash|transform_keys Hash|invert Hash|count Integer|find|group_by Hash|sum|store(key, value)|clear Hash|compact Hash|slice(keys) Hash|filter_map Array|*new(default) Hash",
    ),
    (
        "Integer|Float",
        "times|upto(limit)|downto(limit)|to_s String|to_f Float|to_i Integer|abs Integer|even?|odd?|zero?|positive?|negative?|round Integer|floor Integer|ceil Integer|succ Integer|pred Integer|digits Array|gcd(other) Integer|divmod(other) Array|clamp(min, max) Integer|between?(min, max)",
    ),
    (
        "File",
        "*read(path) String|*write(path, text) Integer|*open(path, mode) File|*exist?(path)|*file?(path)|*directory?(path)|*delete(path)|*basename(path) String|*dirname(path) String|*extname(path) String|*join(parts) String|*readlines(path) Array|*foreach(path)|*size(path) Integer|*expand_path(path) String|*rename(old, new)",
    ),
];

const LUA: &[(&str, &str)] = &[
    (
        "string",
        "*format(fmt, ...) string|*sub(s, i, j) string|*gsub(s, pattern, repl) string|*find(s, pattern)|*match(s, pattern) string|*gmatch(s, pattern)|*len(s)|*lower(s) string|*upper(s) string|*rep(s, n) string|*reverse(s) string|*byte(s, i)|*char(...) string|len()|sub(i, j) string|upper() string|lower() string|find(pattern)|match(pattern) string|gmatch(pattern)|gsub(pattern, repl) string|format(...) string|rep(n) string|reverse() string|byte(i)",
    ),
    ("table", "*insert(t, value)|*remove(t, pos)|*concat(t, sep) string|*sort(t, comp)|*unpack(t)|*pack(...)|*move(a1, f, e, t)"),
    (
        "math",
        "*floor(x)|*ceil(x)|*abs(x)|*max(x, ...)|*min(x, ...)|*sqrt(x)|*random(m, n)|*randomseed(x)|*sin(x)|*cos(x)|*tan(x)|*log(x)|*exp(x)|*fmod(x, y)|*tointeger(x)|*pi|*huge|*maxinteger",
    ),
    ("io", "*write(...)|*read(fmt) string|*open(filename, mode)|*lines(filename)|*close(file)|*stdout|*stdin|*stderr"),
    (
        "os",
        "*time()|*date(format) string|*clock()|*getenv(name) string|*exit(code)|*remove(filename)|*rename(old, new)|*execute(command)|*tmpname() string",
    ),
];

const POWERSHELL: &[(&str, &str)] = &[(
    "string",
    "Length int|Contains(value) bool|StartsWith(value) bool|EndsWith(value) bool|IndexOf(value) int|LastIndexOf(value) int|Substring(start, length) string|Trim() string|TrimStart() string|TrimEnd() string|ToLower() string|ToUpper() string|Replace(old, new) string|Split(separator)|Insert(index, value) string|Remove(start, count) string|PadLeft(width) string|PadRight(width) string|Equals(other) bool|CompareTo(other) int|ToCharArray()|ToString() string",
)];
