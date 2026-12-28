# The Iron Book

**The complete documentation for the Iron programming language, its compiler `ironc`, its
runtime, standard library and tooling.**

Iron is a statically typed, Rust-inspired general-purpose language with optional dynamic
typing. It compiles through portable C11/C17 to native machine code, with no garbage collector
required for ordinary values.

> Rust's syntax and safety. Python's ergonomics. Zig's control. C's portability.

---

## Table of contents

1. [Getting started](#1-getting-started)
2. [Language reference](#2-language-reference)
   - [2.1 Source files, modules and search paths](#21-source-files-modules-and-search-paths)
   - [2.2 Lexical structure and literals](#22-lexical-structure-and-literals)
   - [2.3 Variables, constants and mutability](#23-variables-constants-and-mutability)
   - [2.4 Types](#24-types)
   - [2.5 Strings](#25-strings)
   - [2.6 Functions, named arguments and closures](#26-functions-named-arguments-and-closures)
   - [2.7 Structs, methods and classes](#27-structs-methods-and-classes)
   - [2.8 Enums and pattern matching](#28-enums-and-pattern-matching)
   - [2.9 Option, Result and `?`](#29-option-result-and-)
   - [2.10 Generics](#210-generics)
   - [2.11 Traits and dynamic dispatch](#211-traits-and-dynamic-dispatch)
   - [2.12 Collections: Vec, HashMap, arrays and slices](#212-collections-vec-hashmap-arrays-and-slices)
   - [2.13 Control flow and operators](#213-control-flow-and-operators)
   - [2.14 Formatting and assertions](#214-formatting-and-assertions)
   - [2.15 Dynamic typing with `any`](#215-dynamic-typing-with-any)
   - [2.16 Attributes](#216-attributes)
   - [2.17 User-defined macros](#217-user-defined-macros)
   - [2.18 Syntax changes](#218-syntax-changes)
3. [Ownership, memory safety and leak checking](#3-ownership-memory-safety-and-leak-checking)
4. [C interoperability](#4-c-interoperability)
5. [Standard library](#5-standard-library)
6. [Tooling](#6-tooling)
   - [6.1 `ironc` command line](#61-ironc-command-line)
   - [6.2 The analyzer server and IntelliSense protocol](#62-the-analyzer-server-and-intellisense-protocol)
   - [6.3 `ironlint`](#63-ironlint)
   - [6.4 Test runner](#64-test-runner)
   - [6.5 Benchmarks](#65-benchmarks)
   - [6.6 VS Code extension](#66-vs-code-extension)
   - [6.7 `ironfmt` source formatter](#67-ironfmt-source-formatter)
   - [6.8 Standard LSP adapter (`ironlsp`)](#68-standard-lsp-adapter-ironlsp)
7. [Compiler architecture](#7-compiler-architecture)
8. [Project status, limits and roadmap](#8-project-status-limits-and-roadmap)

---

# 1. Getting started

## Requirements

- Rust (stable) and Cargo to build the compiler.
- A native C compiler: MSVC on Windows (auto-detected via `vswhere`), or `cc` / `clang` /
  `gcc`. Set `IRON_CC` to override compiler discovery.

## Build

```bash
cargo build --release --locked -p ironc
```

This produces four binaries in `target/release`:

- `ironc` (or `ironc.exe`) — the compiler, driver and analyzer server (also `--lsp`).
- `ironlint` (or `ironlint.exe`) — the standalone linter.
- `ironfmt` (or `ironfmt.exe`) — the source formatter.
- `ironlsp` (or `ironlsp.exe`) — the standard LSP stdio adapter.

## Hello, Iron

`hello.fe`:

```rust
fn main() {
    println!("Hello, Iron!");
}
```

```bash
ironc hello.fe --run
```

`ironc` resolves modules, type-checks, lowers each file to cached TIR, merges and optimizes the
IR, writes `<working-directory>/build/debug/generated/hello__generated.c`, invokes the C
compiler and runs the executable. The build directory lives in the compiler's current working
directory (not next to the root file), and the build prints a progress tree with per-file cache
hits/misses.

## A larger taste

```rust
struct User {
    name: String,
    age: u32,
}

extend User {
    fn new(name: &str, age: u32) -> Self {
        Self { name: String::from(name), age }
    }

    fn greet(&self) -> String {
        format!("Hello, {}!", self.name)
    }

    fn birthday(&mut self) {
        self.age += 1;
    }
}

fn main() {
    let mut user = User::new("Alice", 25);
    user.birthday();
    println!("{} ({})", user.greet(), user.age);
    // `user` and its `name` String are freed automatically here.
}
```

## Repository map

```
compiler/src/       ironc library + binaries (lexer, parser, checker, TIR, IR cache/optimizer, codegen, linter, analyzer)
runtime/            ironrt: memory, strings, I/O, dynamic values, platform, threads
std/                standard library written in Iron (prelude, fs, io, env, time, process, thread, json, marshal, mem, math, async, crypto, regex, log, cli, net, http)
editors/vscode/     VS Code extension (syntax, IntelliSense, diagnostics, commands, snippets)
examples/           runnable example programs
benchmarks/         matched Iron and C benchmarks + run.ps1
tests/              pass/, compile_fail/, module_path/, c_interop/
CONTRIBUTING.md     project layout, build commands, coding style and contribution workflow
```

---

# 2. Language reference

## 2.1 Source files, modules and search paths

- Source files use `.fe`. Compilation starts at a root file (usually `root.fe`).
- `fn main()` is the entry point. It may return `()`, an integer, `bool`, or `Result<(), E>`
  (an `Err` result prints a message to stderr and exits with 1).
- Modules are declared and imported with `mod` and `use`:

```rust
mod models;
mod inline { pub fn helper() -> i32 { 1 } }

use models::user::User;
use models::{user::User, product::Product};
use network::client::Client as HttpClient;
use utils::*;
```

- `pub`, `pub(crate)` and private visibility are enforced for items and modules. Private items
  are visible in their defining module and descendants only.
- `std` is a reserved module name; `std::prelude` is imported into every module.

### How `mod name;` finds files

For a module declared in a file:

| Declaring file | Base directory for child modules |
| --- | --- |
| `root.fe` | directory of `root.fe` |
| `foo/mod.fe` | `foo/` |
| `foo.fe` | `foo/` (a subdirectory named after its stem) |

For each candidate directory the compiler tries `name.fe` and `name/mod.fe`. Candidate
directories are searched in this order:

1. the declaring module's base directory,
2. each `--module-path` / `-M` directory, in the order given,
3. each entry of the `IRON_PATH` environment variable (platform path separator),
4. a `modules/` directory next to the root file, if it exists.

Local modules win over search paths. Missing modules produce an error listing every path
that was searched. Circular `mod` includes and duplicate module declarations are errors.

```bash
ironc app/root.fe --module-path shared --module-path vendor/lib --run
IRON_PATH="shared;vendor/lib" ironc app/root.fe --run      # Windows
IRON_PATH="shared:vendor/lib" ironc app/root.fe --run      # Unix
```

## 2.2 Lexical structure and literals

Comments: `// line`, `/// doc`, `/* block /* nested */ */`.

```rust
42                 // integer (i32 when unconstrained)
0xFF 0b1010 0o755 1_000_000
42u64 7i8          // integer suffixes
3.14 1e9 2.0f32    // floats (f64 when unconstrained)
true false
'x' '\n' '\u{1F600}'   // char: Unicode scalar value
"hello\n{}"        // &str (borrowed string slice)
c"hello"           // NUL-terminated C string (*const c_char)
```

Statements end with `;`. A block's final expression without a semicolon is its value:

```rust
let result = {
    let a = 10;
    let b = 20;
    a + b
};
```

Block-like expressions (`if`, `when`, `loop`, `while`, `for`, blocks) can be statements
without a trailing semicolon.

## 2.3 Variables, constants and mutability

```rust
let name = "Iron";          // immutable, type inferred
let mut count: i32 = 0;     // mutable, annotated
count += 1;
let count = "shadowed";     // shadowing creates a new binding

const MAX: usize = 1024;    // compile-time constant
const GREETING: &str = "hi";
```

Bindings are immutable by default. Constants support literals, arithmetic, comparisons,
boolean operators, casts, other constants, and can be used as array lengths. `let` without an
initializer requires a type annotation (`let x: i32;`) and must be assigned before use.

## 2.4 Types

| Category | Types |
| --- | --- |
| Signed integers | `i8`, `i16`, `i32`, `i64`, `i128`, `isize` |
| Unsigned integers | `u8`, `u16`, `u32`, `u64`, `u128`, `usize` |
| Floats | `f32`, `f64` |
| Other primitives | `bool`, `char`, `str`, `String`, `void`/`()`, `any` |
| C aliases | `c_char`, `c_schar`, `c_uchar`, `c_short`, `c_ushort`, `c_int`, `c_uint`, `c_long`, `c_ulong`, `c_longlong`, `c_ulonglong`, `c_float`, `c_double`, `c_size_t`, `c_ssize_t`, `c_void` |

`i128`/`u128` exist in the front end but the default MSVC backend cannot emit 128-bit
arithmetic. `c_long`/`c_ulong` are 32-bit on Windows and 64-bit on Unix, matching the host C
ABI. `c_void` is used behind pointers.

Compound types:

```rust
let point: (i32, i32) = (1, 2);          // tuple; access with point.0 / point.1
let fixed: [i32; 4] = [1, 2, 3, 4];      // array, compile-time length
let zeros = [0; 16];                      // repeated array
let slice: &[i32] = &fixed;               // slice view
let r: &i32 = &value;                     // shared reference
let m: &mut i32 = &mut value;             // mutable reference
let p: *const u8 = ...;                   // raw pointer
let f: fn(i32) -> i32 = ...;              // function pointer
let d: &dyn Drawable = &circle;           // trait object
let v: Vec<String> = Vec::new();
let h: HashMap<String, i32> = HashMap::new();
let a: any = 42;                          // dynamic value

type UserId = u64;                        // type alias
type Callback = fn(i32) -> i32;
```

### Integer and float inference

- Unannotated integer literals default to `i32`; unannotated float literals to `f64`.
- Literals take their type from annotations, parameters, returns, struct fields and call
  arguments.
- Mixed-width numeric operands promote to the wider operand type via an explicit cast in
  generated C. Mixing signed and unsigned of the same rank requires an explicit `as` cast.
- `as` casts between numeric types, `bool`/`char` and integers, and raw pointers.
- Integer literals are range-checked against their type.

## 2.5 Strings

- `&str` (written `str` in type position, usually `&str`) is a borrowed view
  `{ const char* data; size_t len; }`. It is not guaranteed NUL-terminated.
- `String` is an owned, growable, NUL-terminated UTF-8 buffer.

```rust
let borrowed: &str = "hello";
let shared: &String = &String::from("hi");   // coerces to &str in calls/returns
let mut s = String::from("Iron");
let mut buf = String::with_capacity(16);
s.push_str(" language");     // &str
s.push('!');                 // char
s.len(); s.is_empty();
s.as_str();                  // &str view
s.starts_with("Iron"); s.ends_with("!"); s.contains("lang");
s.trim();                    // &str (leading/trailing whitespace removed)
s.trim_start(); s.trim_end();
s.find("Iron"); s.rfind("l"); // i64 byte offset, -1 when absent
s.slice(1, 4);               // &str byte range (clamped to bounds)
s.substring(1, 4);           // owned String byte range
s.replace("Iron", "Rust");   // owned String with every occurrence replaced
"ab".repeat(3);              // owned String
s.reverse();                 // owned String with Unicode scalar values reversed
s.char_len();                // Unicode scalar value count
s.char_at(0);                // i64 Unicode scalar value, or -1 out of bounds
s.byte_at(0);                // u8 byte, or 0 out of bounds
s.to_uppercase(); s.to_lowercase();  // owned String
s.clone(); s.to_string();    // deep copy
s.clear();
```

The same non-mutating methods are available on `str`. `slice` and `substring` take byte
offsets and clamp out-of-range bounds; `char_len` and `char_at` count Unicode scalar values.

`String` and `&str` compare with `==` / `!=` across both types. `&str` is a copyable borrowed
view: its origin and lifetime are tracked by the borrow checker (Section 3.4), so returning a
view that borrows a local or temporary `String` is rejected.

## 2.6 Functions, named arguments and closures

```rust
fn add(a: i32, b: i32) -> i32 {
    a + b
}

fn connect(host: &str, port: u16 = 8080) -> i32 { 0 }

connect(host: "localhost", port: 3000);   // named arguments
connect("localhost");                      // default value evaluated at the call site
```

- Parameters are immutable bindings and require type annotations.
- Functions without `-> T` return `()`.
- `return` exits early; the trailing expression is the implicit return value.

Anonymous functions (closures) and function values:

```rust
let add = fn(a: i32, b: i32) -> i32 { a + b };
let square = fn(x: i32) { x * x };          // return type inferred

fn apply(f: fn(i32) -> i32, x: i32) -> i32 { f(x) }
apply(square, 5);
apply(add_one, 10);                   // named functions coerce to fn pointers
```

Anonymous functions use the same `fn` keyword as named functions: `fn(params) -> Ret { body }`,
with parameter and return types optional when they can be inferred. The body is always a block.
Parameter types must be annotated when they cannot be inferred from context.

Closures may capture variables from enclosing scopes by value:

```rust
let base = 10;
let add = fn(x: i32) { x + base };
let mut counter = 0;
let bump = fn(step: i32) -> i32 {
    counter += step;
    counter
};
println!("{}", add(5));          // 15
println!("{} {}", bump(2), bump(3)); // mutates the closure's captured copy
```

- `Copy` captures are copied into the closure environment; non-`Copy` captures are moved into
  it (the outer binding cannot be used afterwards). The environment is owned by the closure
  value and its captured values are dropped when the closure is dropped.
- Mutations inside a closure affect its captured environment copy and persist across calls to
  that closure; they do not modify the original outer binding. `move fn(...) { ... }` is
  accepted as a spelling of the same by-value capture semantics.
- All function values—named function items and closures—use the runtime `IronClosure`
  representation (invoke function, environment, environment destructor). A named function
  reference creates a non-owning closure value; a closure with captures allocates its
  environment and releases it on drop. `fn` values are owning, non-`Copy` values.
- `std::thread::spawn` accepts capturing closures as well as named functions; closure
  environments are released after the thread body finishes.

### Async functions and `await`

```rust
use std::async::{block_on, sleep};

async fn compute(id: i32) -> i32 {
    sleep(5).await;
    id * 2
}

fn main() {
    let task = compute(21);        // starts immediately on a worker task
    let value = block_on(task);    // joins the task and returns its result
    println!("{}", value);         // 42
}
```

- `async fn f(args) -> T` compiles to an eager task wrapper that starts the body on an OS
  thread and returns `Future<T>`. The caller can keep doing work until it awaits or drops the
  future.
- `.await` joins the task and moves out its result. It is allowed inside `async fn` bodies and
  in `std::async::block_on`; using it in a regular function is a compile error.
- `Future<T>` owns the task handle and implements `Drop`: an unawaited future is joined and
  its result is released when the future goes out of scope. `std::async::sleep(ms)` pauses the
  current task; `yield_now()` yields a timeslice.
- The runtime uses one OS thread per task (not a single-threaded reactor), so blocking work
  inside a task does not stall other tasks unless it touches shared data.

## 2.7 Structs, methods and classes

```rust
struct User {
    name: String,
    age: u32,
}

extend User {
    fn new(name: String, age: u32) -> Self { Self { name, age } }
    fn greet(&self) -> String { format!("Hello, {}!", self.name) }
    fn birthday(&mut self) { self.age += 1; }
}

let mut u = User::new(String::from("Alice"), 25);
u.birthday();
```

- `extend` blocks hold methods (`&self`, `&mut self`, `self`) and associated functions;
  trait extensions use `extend Type with Trait { ... }`.
- `Self { ... }` constructs the extended type; field shorthand `Self { x, y }` works.
- Field access and method calls auto-dereference references (`&T`, `&String`, ...).
- Struct update syntax `User { name: ..., ..old }` takes the remaining fields from `old`,
  moving owned fields and dropping overridden fields of a consumed source. It is not allowed
  on types that implement `Drop`.
- Tuple structs: `struct Pair(i32, i32);` constructed with `Pair(1, 2)`; fields via `.0`, `.1`.
- Unit structs (`struct Marker;`) are constructed by naming them.

### Classes

`class` is an ergonomic alternative that lowers to a struct plus an inherent extend block:

```rust
class Counter {
    value: i32,

    fn new() -> Self { Self { value: 0 } }
    fn add(&mut self, n: i32) { self.value += n; }
    fn get(&self) -> i32 { self.value }
}
```

Classes have no inheritance; traits provide interfaces.

## 2.8 Enums and pattern matching

```rust
enum Shape {
    Empty,
    Circle(f64),
    Rect { width: f64, height: f64 },
}

fn area(shape: Shape) -> f64 {
    when shape {
        Shape::Empty => 0.0,
        Shape::Circle(r) => 3.14159 * r * r,
        Shape::Rect { width, height } => width * height,
    }
}
```

Pattern forms:

- literals: `0`, `"ok"`, `true`, `'a'`
- ranges: `1..=9`, `'a'..='z'`, `0..10`
- wildcard `_`, bindings `x`, `mut x`
- enum variants: unit, tuple, named fields
- struct patterns `Point { x, y }`, `Point { x, .. }`
- tuple patterns `(a, b)`
- or-patterns `1 | 2 | 3`, `Color::Red | Color::Blue`
- guards: `n if n < 0 => ...`

`when` must be exhaustive: every enum variant, both booleans, integers need `_`. Exhaustive
matching on an enum frees unbound owning fields automatically (see Chapter 3).

`if let` and `while let` desugar to `when`/`loop`:

```rust
if let Some(value) = maybe {
    println!("{}", value);
}
while let Some(n) = numbers.get(i) {
    i += 1;
}
```

A `when` on an owned value moves it into the `when` (and cleans it up afterwards). A `when` on a
reference (`when &value` or `when self`) borrows: non-`Copy` bindings become references to the
matched fields, `Copy` bindings remain values, and the borrowed value is not dropped. Guards may
bind non-`Copy` values and read/borrow them, but cannot move owned values. An owned `when` on a
type that implements `Drop` cannot move fields out in the pattern; use a reference or wildcards
so the value can be dropped normally.

## 2.9 Option, Result and `?`

`Option<T>` and `Result<T, E>` are ordinary generic enums in `std::prelude`:

```rust
enum Option<T> { None, Some(T) }
enum Result<T, E> { Ok(T), Err(E) }
```

Methods implemented in the prelude (in Iron):

- `Option`: `is_some`, `is_none`, `unwrap`, `expect`, `unwrap_or`, `ok_or`, `map`, `or`
- `Result`: `is_ok`, `is_err`, `unwrap`, `unwrap_err`, `unwrap_or`, `expect`, `ok`, `err`,
  `map`, `map_err`

The `?` operator propagates `None` or `Err(e)` from the current function. The function must
return the same `Option`/`Result` shape and the same error type (no automatic error
conversion yet).

```rust
fn half(n: i32) -> Result<i32, String> {
    if n % 2 != 0 {
        return Err(String::from("odd"));
    }
    Ok(n / 2)
}

fn quarter(n: i32) -> Result<i32, String> {
    let h = half(n)?;
    half(h)
}
```

## 2.10 Generics

```rust
struct Pair<A, B> {
    first: A,
    second: B,
}

extend<A, B> Pair<A, B> {
    fn new(first: A, second: B) -> Self { Self { first, second } }
    fn swap(self) -> Pair<B, A> {
        Pair { first: self.second, second: self.first }
    }
}

fn identity<T>(value: T) -> T { value }
```

- Generic functions, methods, structs and enums are monomorphized: each concrete
  instantiation becomes a specialized C function/type.
- Type arguments are inferred from arguments, expected types and the return context.
- `Vec::new()` and `HashMap::new()` need an expected type (variable annotation, parameter,
  return type or field type).
- Const generics are not implemented; array lengths use `const` expressions.

## 2.11 Traits and dynamic dispatch

```rust
trait Drawable {
    fn draw(&self);
    fn name(&self) -> String {
        String::from("shape")          // default method
    }
}

extend Circle with Drawable {
    fn draw(&self) { println!("circle"); }
}

fn render<T: Drawable>(shape: &T) { shape.draw(); }   // static dispatch
fn show(shape: &dyn Drawable) { shape.draw(); }       // vtable dispatch
```

- Generic bounds (`<T: Drawable + Clone>`) and `where` clauses are checked against trait
  extensions.
- A `&Concrete` coerces to `&dyn Trait` through a generated vtable with thunks.
- Recursive trait-method calls on `self` inside default methods are supported.
- Built-in marker/derive traits recognized in bounds: `Send`, `Sync`, `Copy`, `Clone`,
  `Debug`, `Display`, `Default`, `PartialEq`, `Eq`, `Hash`, `Sized` (they act as bounds and do
  not generate methods). `Drop` is special: `extend T with Drop { fn drop(&mut self) { ... } }`
  registers a custom destructor invoked before fields are dropped (see Chapter 3).
- Trait objects do not support associated types or generic methods; a by-value `self` method
  makes a trait non-object-safe.

## 2.12 Collections: Vec, HashMap, arrays and slices

### `Vec<T>`

```rust
let mut v: Vec<i32> = Vec::new();
v.push(1);
let w = vec![1, 2, 3];
let s = "abc";
let chars = vec!['a', 'b'];
let names = vec![String::from("a"), String::from("b")];
```

Methods: `push`, `pop`, `get`, `first`, `last`, `insert`, `remove`, `truncate`, `reserve`,
`clear`, `len`, `is_empty`, `as_slice`; indexing `v[i]` with bounds checking.

- `get`, `first`, `last` return `Option<T>` copies and require `T: Copy`.
- `pop` and `remove` transfer ownership out and work with owning element types.
- `vec![a, b, c]` takes ownership of its elements.
- Iterating `for x in &vec` yields `&T`; `for x in vec` requires `T: Copy`.

### `HashMap<K, V>`

```rust
let mut counts: HashMap<String, i32> = HashMap::new();
counts.insert(String::from("a"), 1);
counts.get(String::from("a"));        // Option<V> (V must be Copy)
counts.contains_key(String::from("a"));
counts.remove(String::from("a"));     // Option<V>
counts.len(); counts.is_empty(); counts.clear();
```

- Open addressing with linear probing; grows at 75% load.
- Hashing and equality helpers are generated per concrete key type (integers, floats, bool,
  char, strings, tuples, arrays, `Vec`, `HashMap`, structs, enums, `any`). Integer and char
  keys use fast multiplicative hashing.
- Keys and values with destructors are dropped correctly on replace, remove and map drop.
- Keys are passed by value for lookups (`get`/`contains_key`/`remove`); owned temporary key
  arguments are freed automatically.

### Arrays, slices and iteration

```rust
for i in 0..10 { }           // exclusive range
for i in 0..=10 { }          // inclusive range
for n in &vec { }            // &T items
for n in slice { }           // &T items
for n in vec { }             // T items (T: Copy)
for n in array { }           // T items (T: Copy)
for n in &array { }          // &T items
```

Arrays have `len()` and `as_slice()`. Slices have `len()`, `is_empty()`, indexing and `for`
iteration. `&Vec<T>` and `&[T; N]` coerce to `&[T]` in arguments and returns.

## 2.13 Control flow and operators

- `if` / `else if` / `else` as statements or value-producing expressions (branches must agree
  in type; numeric widths promote).
- `if let`, `while let`.
- `while` loops, `loop` with `break`/`continue` (loop values via `break value` are not
  supported yet).
- `for` over ranges, `Vec`, arrays, slices, and references to collections.
- `when` expressions/statements.

### Deferred cleanup (`defer`)

`defer` registers a statement or expression to run when the enclosing function or closure
exits. Deferred actions run in reverse (LIFO) order, before automatic local drops, both on
normal fallthrough and on every `return`:

```rust
fn with_resource() -> i32 {
    let name = String::from("demo");
    defer println!("closing {}", name);
    defer { println!("second cleanup"); }
    if name.len() > 0 {
        return 7;             // prints "second cleanup", then "closing demo"
    }
    0
}
```

- Both `defer { ... }` and `defer expr;` are accepted; block-like expressions such as
  `defer unsafe { ... }` may omit the trailing semicolon.
- A deferred action runs only if its `defer` statement was reached at runtime. Deferred
  actions in loops are registered by statement site (a site runs at most once at exit).
- Function/closure parameters and locals in the body's top-level scope are visible to
  deferred actions; locals declared in nested blocks are out of scope and rejected.
- `return`, `break`, `continue`, `?` and nested `defer` are not allowed inside a deferred
  action.

Operator precedence, highest to lowest:

1. paths, calls, indexing, field/method access, `?`, `.await`
2. unary `- ! ~ * & &mut`
3. `as`
4. `* / %`
5. `+ -`
6. `<< >>`
7. `&`
8. `^`
9. `|`
10. `== != < <= > >=`
11. `&&`
12. `||`
13. `.. ..=` ranges
14. assignment `= += -= *= /= %= &= |= ^= <<= >>=`

## 2.14 Formatting and assertions

- `println!`, `print!`, `eprintln!`, `eprint!`, `format!` accept `{}` (display) and `{:?}`
  (debug). `{{` and `}}` escape braces. The first argument must be a string literal.
- Display supports integers, floats, `bool`, `char`, `&str`, `String`, and references to them.
- Debug additionally supports structs, enums, tuples, `Vec<T>`, `any`.
- `assert!`, `assert_eq!`, `assert_ne!` panic on failure; `panic!` accepts a plain string or a
  format string and has type `!` (`Never`).
- Formatting borrows its arguments; owned temporaries used as format arguments are freed.

## 2.15 Dynamic typing with `any`

```rust
fn describe(value: any) -> String {
    when value {
        any::Int(n) => format!("int {}", n),
        any::Float(f) => format!("float {}", f),
        any::Bool(b) => format!("bool {}", b),
        any::Char(c) => format!("char {}", c),
        any::Str(s) => format!("str {}", s),
        any::String(s) => format!("string {}", s),
        _ => String::from("unknown"),
    }
}

let mut value: any = 100;
value = "hello";          // assigning a different runtime type is allowed
value = true;
println!("{:?}", value);  // Bool(true)
```

- `any` is a tagged union: `Int(i64)`, `Float(f64)`, `Bool(bool)`, `Char(char)`, `Str(&str)`,
  `String(String)`.
- `any` is linear: passing by value moves it; assigning reinitializes it. Use `&any` to
  inspect without moving. An `any` holding a `String` frees it on drop.
- `{:?}` formats dynamic values; `{}` does not accept `any`.
- Statically typed code does not pay for tagging.

## 2.16 Attributes

Attributes use `@name` or `@name(args)` and apply to the following item or binding:

```rust
@test
fn addition_works() {
    assert_eq!(2 + 2, 4);
}

@link("user32")
@no_mangle
fn platform_entry() {}
```

| Attribute | Meaning |
| --- | --- |
| `@test` | Marks a test function for `ironc test` |
| `@link("lib")` | Links a native library (same as `-l`) |
| `@impl("file.c")` | Attaches an external C source file to an `extern "C"` block; compiled and linked automatically (searched relative to the declaring Iron file, then relative to the root file) |
| `@no_mangle` | Disables C name mangling; does not export the function (use `extern "C" fn` to export) |
| `@derive(...)` | Generates built-in derive support (`Debug`, `Clone`, `Default`, `PartialEq`, `Eq`, `Hash`) |
| `@repr(C)`, `@repr(packed)` | Structs already use C layout; `@repr(packed)` emits byte-packed layout (`#pragma pack(push, 1)` / `pop`) in generated C and headers |
| `@volatile` / `@keep` | Keeps a function, struct/enum or local binding alive through IR optimization passes |

Unreferenced functions, structs/enums and pure local `let` bindings are removed from the
optimized IR before code generation (see [Chapter 7](#7-compiler-architecture)). Mark a
function, struct/enum, or local binding `@volatile` (or its alias `@keep`) to keep it as a
reachability root or prevent an unused local from being eliminated.

Attributes cannot be written with the old `#[...]` form; the compiler reports a targeted
migration error. Attribute arguments use `(...)`, strings, integers, identifiers, paths and
`key = value` pairs.

### Derive macros

`@derive(...)` on a struct, enum or class requests built-in derive macros:

```rust
@derive(Debug, Clone, Default, PartialEq, Eq, Hash)
struct Point {
    x: i32,
    name: String,
    tags: Vec<i32>,
}

let p = Point { x: 1, name: String::from("a"), tags: vec![2, 3] };
let q = p.clone();
let same = p == q;
let origin = Point::default();
println!("{:?}", origin);
```

- `Debug` enables `{:?}` debug formatting for aggregate values.
- `Clone` provides `.clone()`, which deep-copies owned fields (`String`, `Vec`, nested derived
  aggregates, arrays, tuples and references). Fields of function/closure, `HashMap`, `dyn` or
  `any` types are not cloneable yet and produce a diagnostic.
- `Default` generates `Type::default()`. Primitive fields default to zero/false, `String` to
  an empty string, `Vec` to empty; struct fields are defaulted recursively, and an enum picks
  its first variant when all its fields can be defaulted. Generic `Type::default()` needs a
  concrete type annotation.
- `PartialEq` / `Eq` enable `==` and `!=` on the derived type, comparing fields/variants
  recursively (compiler codegen also provides the equality helper used by hash tables).
- `Hash` is accepted for trait bounds and hash-based collections; hash helpers are generated
  for concrete field layouts as needed.
- Unknown derive names, derives on non-type items, and duplicate/incompatible uses produce
  compile-time diagnostics.

`unsafe { ... }` blocks are parsed and lowered as an explicit boundary marker for foreign or
raw-pointer code; they do not currently disable or enable ownership/borrow checks. Raw pointer
operations and `std::mem` allocation remain the programmer's responsibility.

## 2.17 User-defined macros and `macro_rules!`

Iron supports two expression-level macro forms.

### Named-parameter macros

User-defined expression macros with named parameters:

```rust
macro square(x) {
    x * x
}

macro max(a, b) {
    if a > b { a } else { b }
}

fn main() {
    let n = square!(3 + 1);   // 16
    println!("{}", max!(n, 10));
}
```

Syntax:

- Definition (module item): `[pub] macro name(param1, param2, ...) { body }`. The body is a
  block: it may contain `let` bindings, statements, control flow and a trailing expression
  (or no trailing expression for `()`).
- Invocation (expression): `name!(arg1, arg2, ...)`, `module::name!(...)` or an imported
  macro name; `(...)`, `[...]` and `{...}` delimiters are accepted, like built-in macros.
- `macro` is a reserved keyword. Macro names follow `snake_case` (also checked by `ironlint`).
- Macros live in module scopes: `pub macro` can be imported with `use` or called through a
  module path (`math::plus_one!(x)`), while private macros are only visible in their module
  and descendants.

Semantics:

- Arguments are AST expressions, not tokens. A parameter reference in the body is replaced by
  the argument expression and lowered in the caller's context, so types and expected-type
  inference flow naturally (`let total: i64 = id!(1);` infers `1` as `i64`).
- Substitution is call-by-name: a parameter used twice evaluates its argument twice, and an
  unused parameter does not evaluate it. Bind an argument to a local inside the body if it
  must be evaluated once (`let v = x; ...`).
- Local bindings inside the body (`let`, pattern arm bindings, loop variables, closure
  parameters) shadow parameters lexically. Argument expressions are never rewritten by the
  macro; only references in the macro body are substituted.
- Module-level names in the body resolve in the macro's defining module, including private
  functions, types, constants, imports and nested macros; `self::`/`super::` are relative to
  that module. Macro bodies are hygienic with respect to caller locals: a free identifier in
  the body cannot see a local from the call site, so caller values must be passed as
  arguments. (Argument expressions are lowered in the caller's own scope and can of course
  reference caller locals.)
- The body is checked at each call site. Diagnostics and editor spans for body-originated
  code point at the invocation; argument expressions keep their own spans.
- Direct or mutual recursive expansion is rejected (`recursive macro expansion`), and
  non-recursive nesting is limited to 8 active macro expansions. Arity and duplicate
  parameter names are checked at definition/use time.
- Built-in macros (`println!`, `format!`, `vec!`, `assert!`, ...) are still available, and a
  user-defined macro with the same name in scope shadows the built-in.

Example with a helper defined in another module:

```rust
// math.fe
fn inc(x: i32) -> i32 { x + 1 }

pub macro plus_one(x) {
    inc(x)          // resolves in math.fe, even though the macro is called elsewhere
}

// root.fe
mod math;

fn main() {
    println!("{}", math::plus_one!(41)); // 42
}
```

### Token-tree `macro_rules!`

Token-tree/pattern-matching macros use a Rust-style shape:

```rust
macro_rules! square {
    ($x:expr) => { $x * $x };
}

macro_rules! pick {
    (zero) => { 10 };
    ($x:expr) => { $x + 1 };
}

macro_rules! add {
    ($a:expr, $b:expr) => { $a + $b };
}

fn main() {
    println!("{}", square!(3 + 1)); // 16 (expr metavariables are grouped)
    println!("{}", pick!(zero));    // 10
    println!("{}", add!(2, 5));     // 7
}
```

- Definition: `[pub] macro_rules! name { (pattern) => { template }; ... }`. Each rule has a
  delimiter group pattern, `=>`, and a delimiter group template; rules are tried in order and
  the first matching rule expands. Parentheses, brackets and braces are accepted as group
  delimiters, and groups nest as token trees.
- Metavariables use `$name:kind` in patterns and `$name` in templates. Supported kinds are
  `ident`, `expr`, `pat`, `path`, `ty`, `block`, `literal` and `tt`; `$name:expr`
  substitutions are wrapped in parentheses to preserve precedence when inserted into a
  template. A template may contain literal tokens, groups and metavariable substitutions.
- Patterns support literal token matching, nested groups, metavariables, repetition
  (`$(...)*` / `$(...)+`, optionally with separators such as `$(...),*` or `$(...);+`,
  including nested repetitions), and multiple rules. Repeated metavariables expand inside
  matching template repetitions; placeholders are inserted between repeated template items.
  Item-position macro expansion is not yet supported.
- Invocation uses `name!(...)`, `name![...]`, `name!{...}`, or a module-qualified path, and
  expands to an expression checked at the call site. Token-tree expansion is call-site
  resolved and is not hygienic for template-introduced local names; use the named-parameter
  form or pass values explicitly when hygiene matters. Recursive expansion is rejected and
  nesting is limited to 8 active expansions.
- The existing named-parameter `macro name(params) { body }` form remains available and
  retains its AST-expression substitution, call-by-name evaluation and caller-hygiene rules.

Attribute macros, derive-like user procedural macros and item-generating macros are not
implemented. Built-in `@derive(...)` macros are described in Section 2.16.

## 2.18 Syntax changes

Iron's syntax uses `when` for pattern matching, `extend` for method and trait blocks, `@` for
attributes, and `fn` for anonymous functions. Bindings still use `let`/`mut`, statements still
end in `;`, and braces remain explicit.

| Earlier syntax | Current syntax |
| --- | --- |
| `match value { ... }` | `when value { ... }` |
| `impl Type { ... }` | `extend Type { ... }` |
| `impl Trait for Type { ... }` | `extend Type with Trait { ... }` |
| `#[test]`, `#[link("user32")]` | `@test`, `@link("user32")` |
| bar-delimited closure, expression body | `fn(x: i32) { x * x }` |
| bar-delimited closure with return type | `fn(x: i32) -> i32 { x + 1 }` |

Old closures were written `|params| expr` or `|params| -> T { ... }`; the current form is
`fn(params) -> T { body }`. The compiler reports targeted errors for `match`, `impl`, `#[...]`
and bar-delimited closures instead of silently accepting the old forms. Closures now always
use a block body, matching named functions.

---

# 3. Ownership, memory safety and leak checking

Iron has no garbage collector. Owning values are moved, not aliased, and destroyed
deterministically.

## 3.1 What owns memory

A type is **owning** (needs a destructor) if it is, or contains:

| Type | Resource | Drop action |
| --- | --- | --- |
| `String` | heap buffer | free buffer and clear fields |
| `Vec<T>` | heap array | drop every live element, free the array |
| `HashMap<K, V>` | entry table | drop occupied keys/values, free table |
| `any` | may own a `String` | free the string payload if the tag is `String` |
| `fn(...) -> ...` closure value | optional heap environment | run captured destructors, free environment |
| tuple / array | elements | drop each element |
| struct | fields | drop fields in order |
| enum | active variant | switch on tag, drop active variant fields |
| struct/enum with custom `Drop` | custom destructor | call `drop(&mut self)`, then drop fields |

`Copy` types include primitives (`i*`, `u*`, `f*`, `bool`, `char`, `()` and `!`), `&str`,
references (`&T`, `&mut T`), raw pointers, `&dyn Trait`, slices and other borrowed views (such
as `&[T]`), and tuples, arrays, structs and enums whose fields are all `Copy` and which have
no custom `Drop` implementation. Copying a reference or slice copies only the borrowed view;
it does not extend the lifetime of the data it points to. `String`, `Vec<T>`,
`HashMap<K, V>`, `any`, function/closure values (`fn(...) -> ...`), and every type with a
`Drop` implementation are owning and not `Copy`.

Custom destructors are declared with the built-in `Drop` trait:

```rust
struct Buffer {
    data: String,
}

extend Buffer with Drop {
    fn drop(&mut self) {
        println!("releasing {}", self.data);
    }
}
```

A type with a `Drop` implementation is always owning and never `Copy`, even if all fields are `Copy`.
`Drop::drop` must be a non-generic method with the signature `fn drop(&mut self)` returning
`()`, and a type may have at most one `Drop` implementation. The custom method runs before the fields are
dropped automatically. It cannot be called directly (`value.drop()` is rejected); use the
explicit `drop(value)` function described below.

## 3.2 Moves

Using a non-`Copy` value in an owning position **moves** it:

- `let b = a;`
- passing `a` to a function/method parameter (or by-value receiver)
- returning `a` (explicitly or as tail expression)
- assigning `a` to an existing variable (the old value is dropped first)
- constructing a struct/enum/tuple/array with `a`, `vec![a]`, `v.push(a)`, `map.insert(k, v)`
- the scrutinee of `when a { ... }` (matching `&a`/`self` borrows instead)
- destructuring `let (x, y) = pair;`

For a local variable (or field/tuple subplace of a local), a move:

1. marks the place moved — later uses are the error `use of moved value` (or `use of
   possibly moved value` when a conditional branch may have moved it);
2. is rejected while the place is borrowed (`cannot move ... while it is borrowed`);
3. emits a reset of the moved-from place to all-zero bytes after the consuming statement and
   clears its runtime drop flag. The destination owns the resource, so destructors do not run
   again on moved values. Resetting happens after the destination is evaluated, so
   `return s;` returns the owned value and then resets `s` before function-exit drops run.

Each owning local has per-place runtime drop flags (`_alive_*`). Moving a field clears only
that field's flag, so remaining fields still drop normally. Conditional moves inside `if`,
loop or `when` arms also update flags at runtime; a value moved on only one path is tracked as
possibly moved and cannot be used unconditionally afterwards. Reassignment
(`x = new_value;` or `user.name = new_name;`) reinitializes the place and re-arms its drop
flags. Dropping a partially moved aggregate skips moved fields, including fields with custom
`Drop` implementations.

Explicit destruction uses the built-in `drop(value)` function (also available as
`std::mem::drop(value)`): it takes ownership, runs the destructor immediately, and marks a
moved local as moved, so later use is rejected and scope exit does not drop it again.

```rust
let file = Buffer { data: String::from("log") };
drop(file);                    // destructor runs here, deterministically
// file is moved; using it now is a compile error
```

Owned temporaries in expression statements and `let _ = expr;` (for example a discarded
`String` or the ignored `Option` returned by `HashMap::insert`) are destroyed immediately at
the end of the statement instead of waiting for scope exit.

### Partial moves and rejected moves

Moving an owning field or tuple field out of an owned local is allowed and tracked with drop
flags:

```rust
let mut user = User { name: String::from("Ada"), tags: vec![String::from("a")] };
let name = user.name;          // moves the field; `user.name` is now moved
println!("{}", user.tags.len()); // sibling fields remain usable
user.name = String::from("Grace"); // assigning the field reinitializes it
```

Moving out of a reference or through `&self` remains rejected to prevent aliasing:

```rust
fn take(&self) {
    let v = self.vec;          // error: cannot move an owned value out of a field or reference
}
```

Lookup APIs returning copies require `Copy` (`Vec::get/first/last`, `HashMap::get`, by-value
`for`). Use `clone()`, bind the whole value, or borrow the field instead.

### Borrowed arguments

APIs that only borrow do not move a local passed directly, and keep owned *temporary*
arguments in hidden droppable locals:

- `println!("{}", make_string())` — the temporary is stored and freed at scope exit.
- `map.get(String::from("key"))`, `contains_key`, `remove` — temporary keys are freed; stored
  keys are dropped on replace/remove/map drop.
- `let a: any = String::from("x");` — transfers the owned `String` into the `any`.

## 3.3 Drop schedule

Drops emit in reverse declaration order for each lexical scope:

- **Blocks**: function bodies, `if`/`else` branches, `when` arm bodies, loop bodies, nested
  blocks — locals declared in a block are dropped at its end.
- **Deferred actions**: `defer` bodies run in reverse registration order at function or
  closure exit and on `return`, before automatic drops of local variables.
- **Loop iterations**: each loop body is its own drop scope; body locals are freed every
  iteration.
- **`break` / `continue`**: drop locals of all scopes exited up to and including the loop
  body, then jump.
- **`return`**: evaluate the return value into a temporary, drop all active scopes (inner
  blocks, loops, parameters and body locals), then return the temporary.
- **`when`**: an owned scrutinee is copied into a hidden subject with per-field drop flags.
  Arm bindings move fields out and clear their flags; guard expressions may move owned values
  (cleanup after the guard runs only when the guard succeeds); bindings are dropped at arm
  end; after the arms, the subject is dropped, freeing fields not moved by the pattern.
- **Assignment** `x = value` or `user.field = value`: the old live part of the place is
  dropped before storing the new one and its drop flags are re-armed; assigning to a moved
  variable or field reinitializes it.
- **Parameters**: owning parameters are dropped at function exit (unless moved out).
- **Results in `main`**: a returned `Result` is dropped by the wrapper after inspection.
- **Discarded values**: owning results of expression statements and `let _ = expr;` are dropped
  immediately at the end of the statement, including ignored `Option`s from `insert`/`remove`.
- **Borrowed temporaries**: owned temporaries passed by reference (format arguments, `&expr`,
  borrowed receivers, temporary map keys, temporary method receivers) are kept in hidden
  droppable locals and released at scope exit.
- **Custom destructors**: drop glue calls a type's `Drop::drop(&mut self)` method first,
  then drops its remaining fields (or active enum variant fields) according to per-field drop
  flags. Owned patterns may move fields out of a `Drop` type; moved fields are skipped and
  the destructor observes zeroed storage for them.
- **Explicit drop**: `drop(value)` / `std::mem::drop(value)` runs the destructor immediately;
  the value is consumed and a moved local is reset so it is not dropped twice.
- **Closure environments**: dropping a closure value releases its environment and runs
  destructors for owned captured values; named-function closure values have no environment.

Destructors are generated on demand as functions named `iron_glue_drop_<type>`; custom drop
methods are monomorphized per concrete type and invoked from that glue. Per-place drop flags,
conditional branch merging and move zeroing ensure destructors execute exactly once for live
values and not for moved-out fields.

## 3.4 Borrow checking, references and slice lifetimes

Borrow checking is **NLL-style** and **field-precise**:

- `&x` creates a shared loan; `&mut x` creates a mutable loan.
- Loans track a place path (`x`, `x.field`, `x.field.nested`). Disjoint fields can be
  borrowed independently — `&mut s.a` and `&s.b` coexist — while operations on the whole value
  or overlapping paths conflict.
- A mutable loan conflicts with any overlapping loan or overlapping use. A shared loan
  conflicts with overlapping mutable borrows, moves and assignments, but allows reads and
  further shared borrows.
- Loans stored in a `let` binding (directly or inside aggregates/results) end after the last
  use of that binding (NLL-style early release), as well as at scope exit. Reassigning a
  reference variable releases its previous loans. Temporary borrows end with the
  statement/call. Loop back-edges are treated conservatively so early release is not unsound.
- Calls returning references propagate borrow origins from the matching input arguments, so
  mutating a borrowed place before the result's last use is rejected.
- References and borrowed slices (`&str`, `&[T]`) are `Copy` views: copying one copies the
  pointer/length or pointer, not the underlying data. Loans still track the borrowed place,
  and copying a view does not detach it from lifetime/origin checks.

Reference and slice lifetimes are checked at function/method boundaries and propagated through
locals and temporaries:

- Lifetime parameters (`<'a, 'b>`), `&'a T`, `&'a mut T`, `&'a self`, and `'static` are parsed
  and validated. Undeclared lifetimes and ambiguous elided return lifetimes are errors.
- Elision follows the usual rules: a method return reference is tied to the receiver; a free
  function with one reference input ties it to that input; a function returning a literal with
  no reference inputs may use `'static` (or an elided return treated as static).
- Returned references and borrowed slices (`&str`, `&[T]`) are tracked by origin. Returning one
  that borrows a local value (directly, through a variable or temporary such as
  `utf8_to_utf16(...).as_slice()`, `values.as_slice()`, method call, or block result) is
  rejected. Returning a parameter reference with a different lifetime than the declared return
  lifetime is a lifetime mismatch. Temporary owning values promoted to support a local slice
  stay alive for the enclosing scope.
- Slice/string-view creation (`Vec::as_slice`, array `as_slice`, `String::as_str`) propagates
  the origin of its source, and calls returning references or slices inherit the origins of
  arguments matching the return lifetime. A returned slice or reference borrowed from a
  caller's local is rejected if that local dies before the return.
- Copying a slice or reference into a local, aggregate, or call argument keeps the same origin;
  the copied view is not treated as `'static` or independent of the original owner.

```rust
let mut v = 1;
let r = &v;
println!("{}", r);
v = 2;            // fine: the borrow ended at the last use of `r`

let mut v = 1;
let r = &v;
v = 2;            // error: `r` is still used below
println!("{}", r);

fn first<'a>(x: &'a str, _y: &str) -> &'a str { x } // valid
fn bad() -> &str { let s = String::from("x"); s.as_str() } // error: local reference
fn bad_slice() -> &[u16] { marshal::utf8_to_utf16("x").as_slice() } // error: temporary slice
```

## 3.5 Raw allocation with `std::mem`

For low-level code that must manage untyped heap memory directly, `std::mem` exposes thin
wrappers over the runtime allocator:

```rust
use std::mem;

fn main() {
    let raw = mem::alloc(4) as *mut u8;
    // Initialize, read and write the block manually through raw pointers while it is live.
    mem::free(raw as *mut c_void);
    mem::free(0 as *mut c_void); // freeing null is a no-op
}
```

- `alloc(size)` returns a pointer to `size` bytes of uninitialized heap memory; allocation
  failure panics with `out of memory`. `free(ptr)` releases a block previously returned by
  `alloc`; passing a null pointer is a no-op.
- These are deliberately **unchecked** low-level operations. The compiler does not track the
  pointer as an owner, does not run a destructor, and does not check bounds, initialization,
  casts, use-after-free, or double-free. Passing an invalid pointer to `free` or using a
  freed pointer is undefined behavior in normal builds.
- Under `--leak-check`, allocations carry tracking headers, live blocks are counted at exit,
  and `free` validates the header so invalid/double-free calls panic with
  `double free or invalid free`. Do not rely on leak-check instrumentation as a safety
  guarantee.
- `unsafe { ... }` is the conventional boundary marker for raw-pointer operations; it does
  not disable or enable ownership/borrow checking. Prefer `String`, `Vec`, `HashMap`, and
  other owning types unless manual memory layout is genuinely required (for example at an FFI
  boundary).
- Explicit destruction of an owned value is `drop(value)` (also accepted as
  `std::mem::drop(value)`), which is distinct from `std::mem::free(ptr)` for raw allocations.

## 3.6 Leak checking

```bash
ironc root.fe --run --leak-check
IRON_LEAK_VERBOSE=1 ironc root.fe --run --leak-check   # print success too
```

With `--leak-check` the runtime is compiled with `IRON_TRACK_ALLOC`:

- every allocation through `iron_alloc` (owning types such as `String`, `Vec`, `HashMap`,
  `std::marshal` buffers, and direct `std::mem::alloc` blocks) stores a header with size and
  a magic value,
- `iron_free` validates the magic (double/invalid free panics immediately with
  `double free or invalid free`),
- an `atexit` handler prints `ironrt: leak check failed: N allocation(s), M byte(s) still live`
  to stderr if anything is live; `IRON_LEAK_VERBOSE=1` prints a success message too.

The end-to-end test suite includes leak-check tests (strings, nested
`HashMap<String, Vec<String>>`, enums with owned payloads, loops, reassignment, formatting
temporaries and `std::mem::alloc`/`free`) asserting zero live allocations. All examples pass
the leak check. Without `--leak-check`, allocations have no header or tracking overhead and
invalid/double frees are unchecked.

## 3.7 Limits

- Destructors do not run during a panic: panics abort without unwinding. Use `Result` for
  recoverable errors; abort-on-panic is intentional.
- Struct update syntax (`..base`) is not allowed on types that implement `Drop`; owned
  `when` patterns with moved fields are tracked with drop flags.
- `&mut dyn Trait` mutability is not tracked precisely.
- NLL early release is conservative inside loop bodies (loans survive the loop back-edge).
- `any` is linear (not `Copy`); pass `&any` to inspect.
- Closures capture variables by value only (no by-reference captures); moving a captured
  non-`Copy` value into a closure invalidates the outer binding.
- Reference and slice lifetime checking is boundary-based (parameters, returns, methods,
  slice creation and calls); it does not provide full generic lifetime subtyping for arbitrary
  stored references.
- `std::mem::alloc`/`free` are raw unchecked memory operations with no compiler-enforced
  lifetime, bounds, initialization, or invalid/double-free checks (and no automatic drops).
- `unsafe { ... }` is parsed and lowered as a boundary marker; it does not currently change
  which checks are performed. Raw pointers and foreign calls remain the programmer's
  responsibility.

---

# 4. C interoperability

Iron compiles to C, so calling C and being called from C is direct.

## 4.1 Declaring and calling C functions

```rust
extern "C" {
    fn abs(value: c_int) -> c_int;
    fn puts(message: *const c_char) -> c_int;
    fn strlen(text: *const c_char) -> c_size_t;
    fn qsort(
        base: *mut c_void,
        count: c_size_t,
        size: c_size_t,
        compare: fn(*const c_void, *const c_void) -> c_int,
    );
}

fn main() {
    let n = unsafe { abs(-7) };
    println!("{}", n);
}
```

C headers cannot be included from Iron source; declare the C functions and types you need
directly in `extern "C"` blocks. The generated C automatically includes its runtime and the
standard C headers it requires. Structs declared in Iron use C layout (fields in declaration
order) and can be passed by pointer to C code expecting a layout-compatible struct.

C variadic declarations use `...` after at least one named parameter:

```rust
extern "C" {
    fn printf(format: *const c_char, ...) -> c_int;
}

fn main() {
    unsafe { printf(c"answer = %d\n", 42); }
}
```

Extra variadic arguments must be `Copy` scalar or pointer values (`c_int`, integers, floats,
raw pointers, `c"..."`); pass `c"..."` for C strings and explicitly borrow or convert owning
Iron values. Fixed-arity calls keep full type checking and coercion. Variadic declarations are
supported for `extern` functions; variadic definitions and `ironc`-defined variadic functions
are rejected.

- Parameter names and types are required (except method `self` receivers).
- Extern functions have no body and are resolved by the C linker.
- Mark an extern block `pub extern "C" { ... }` to make its declarations importable from other
  modules; a plain `extern "C"` block stays private to its module.
- `unsafe { ... }` is the conventional boundary marker; it is accepted without changing
  ownership/borrow checking. Raw-pointer and `std::mem` memory management remain manual.

C type aliases: `c_char`/`c_schar` → `int8_t`, `c_uchar` → `uint8_t`, `c_short`/`c_ushort` →
16-bit, `c_int`/`c_uint` → 32-bit, `c_long`/`c_ulong` → host `long` (32-bit Windows, 64-bit
Unix), `c_longlong`/`c_ulonglong` → 64-bit, `c_float`/`c_double`, `c_size_t` → `size_t`,
`c_ssize_t` → `ptrdiff_t`, `c_void` only behind pointers. `*const T` → `const T*`, `*mut T` →
`T*`, `&T`/`&mut T` → `T*`.

### Attaching C source files with `@impl`

An `extern "C"` block can carry one or more `@impl("path.c")` attributes to compile and link
C source files stored alongside the Iron project:

```rust
@impl("native/square.c")
extern "C" {
    fn native_square(value: i32) -> i32;
}

fn main() {
    println!("{}", native_square(7));
}
```

`native/square.c`:

```c
#include "ironrt.h"

int32_t native_square(int32_t value) {
    return value * value;
}
```

- Relative paths are searched first relative to the Iron source file containing the `extern`
  block, then relative to the root file's directory; absolute paths are used as-is. Missing
  paths or non-files are compile errors.
- Multiple `@impl` attributes may be attached to the same block; duplicate paths are compiled
  once.
- Attached C files are compiled by the same C toolchain and with the same optimization/debug
  and `--leak-check` settings as generated C, with `runtime/include` on the include path so
  `#include "ironrt.h"` works. Their objects are linked into executables, static libraries and
  shared libraries.
- Combine `@impl` with `@link("lib")` (or `-l`) when the attached C code calls functions from
  a native library, for example `@link("m")` on Unix-like systems for math library calls.
- C file contents are fingerprinted in the build cache, so changing an attached C file triggers
  a rebuild/relink. `--emit-obj` emits only the generated Iron object and does not include
  attached C files.

## 4.2 C string literals

`c"..."` is a NUL-terminated static C string of type `*const c_char`:

```rust
let len = unsafe { strlen(c"hello") };
unsafe { puts(c"Hello from Iron"); }
```

`"..."` remains a borrowed `&str` (`IronStr`) and is not NUL-terminated in general.

## 4.3 Exporting Iron functions

Mark exported functions with `extern "C" fn`:

```rust
extern "C" fn iron_add(a: c_int, b: c_int) -> c_int {
    a + b
}

extern "C" fn iron_clamp(value: c_int, lo: c_int, hi: c_int) -> c_int {
    if value < lo { lo } else if value > hi { hi } else { value }
}

extern "C" fn iron_square(n: c_longlong) -> c_longlong {
    n * n
}
```

Exported functions keep their source name, get external linkage (no `static`), and are
callable from Iron normally. `@no_mangle` only disables C name mangling; without
`extern "C" fn` the function stays internal to the generated C file and is not exported.
Generic functions cannot be exported. Use C-compatible parameter and return types.

Build a relocatable object for C callers (no Iron `main` wrapper):

```bash
ironc examples/c_export.fe --emit-obj -o iron_export.obj
```

C caller (`tests/c_interop/caller.c`):

```c
#include <stdint.h>
#include <stdio.h>

int32_t iron_add(int32_t a, int32_t b);
int64_t iron_square(int64_t n);
int64_t iron_sum_to(int32_t n);

int main(void) {
    printf("%d\n", iron_add(2, 3));
    printf("%lld\n", (long long)iron_square(9));
    printf("%lld\n", (long long)iron_sum_to(100));
    return 0;
}
```

MSVC (developer command prompt):

```bat
ironc examples/c_export.fe --emit-obj -o iron_export.obj
cl caller.c iron_export.obj /Fe:caller.exe
caller.exe
```

GCC/Clang:

```bash
ironc examples/c_export.fe --emit-obj -o iron_export.o
cc caller.c iron_export.o -o caller
./caller
```

The object contains only your Iron code. If exported functions use runtime helpers
(`println!`, `String`, `Vec`, ...) or other translation units, link the runtime sources
(`runtime/src/*.c`, include `runtime/include`) as well. Self-contained functions like
arithmetic need no runtime.

### Static and shared libraries

Use `--library static` or `--library shared` to build a library without an Iron `main`
wrapper. The runtime sources are compiled into the library so exported functions can use
runtime helpers; `extern "C" fn` exports are kept by dead-code elimination and exported from
shared libraries on Windows via `dllexport`.

```bash
ironc mathlib.fe --library static     # Unix: libmathlib.a;  Windows: mathlib.lib
ironc mathlib.fe --library shared     # Unix: libmathlib.so; Windows: mathlib.dll (+ mathlib.lib import lib)
```

Default output names are `lib<stem>.a` / `lib<stem>.so` (macOS `.dylib`) on Unix and
`<stem>.lib` / `<stem>.dll` on Windows. On Windows a shared-library build also installs the
import library as `<output stem>.lib` next to the DLL, so C callers can link against it:

```bat
cl caller.c mathlib.lib /Fe:caller.exe
caller.exe
```

The build still writes generated C under `build/<mode>/generated/` and reuses per-file IR and
native artifacts incrementally.

## 4.5 Generated C headers

`--emit-header [PATH]` writes a C header declaring exported `extern "C" fn` functions and
the generated companion types reachable from their signatures:

```bash
ironc mathlib.fe --library static --emit-header mathlib.h
```

The header includes `"ironrt.h"`, standard integer/bool headers and C++ `extern "C"`
guards. Without an explicit path, the header is written beside the output (or next to the
root file when no output is set) using the build stem with a `.h` extension.

## 4.6 Linking native libraries

```rust
@link("user32")        // library attribute
fn main() { /* ... */ }
```

```bash
ironc root.fe -l sqlite3 -L path/to/lib --run
```

- `-l, --link-lib <NAME>` passes `-lNAME` to gcc/clang and `NAME.lib` (or the exact file for
  `.lib`/`.a`/`.so`) to MSVC.
- `-L, --link-path <DIR>` adds a library search directory.
- `@link("name")` attributes merge with `-l` flags.

## 4.7 Limits

- Variadic C functions (`printf`-style) are supported for `extern` declarations, but extra
  variadic arguments must be `Copy` scalars or pointers; owning Iron values and formatted
  `&str` values are not passed through C varargs automatically (use `c"..."`).
- C function-like macros are not callable from Iron; wrap in a C helper.
- C structs/unions cannot be imported directly from headers; declare a layout-compatible Iron
  struct and pass pointers. `--emit-header` generates headers for exported APIs, but C headers
  cannot be parsed for imports.
- `bool` maps to C `bool`; do not mix with C `int` booleans.
- String ownership does not cross automatically (`IronStr`/`IronString` are runtime types).
  Use `c"..."` for constants and raw pointers for C-allocated buffers; `std::marshal` provides
  owned NUL-terminated `CString` values and UTF-8/UTF-16 conversion helpers.
- No C++ interop and no exported globals.

---

# 5. Standard library

The standard library is written in Iron (`std/`) and embedded in the compiler. `std::prelude`
is imported into every module. Runnable examples for each module live in `examples/std_*.fe`
(for example `std_fs.fe`, `std_crypto.fe`, `std_cli.fe`, `std_net.fe` and `std_http.fe`).

| Module | Contents |
| --- | --- |
| `std::prelude` | `Option<T>`, `Result<T, E>` and their methods |
| `std::fs` | Whole-file helpers: `read_to_string`, `read_bytes`, `read_lines`, `write`, `write_bytes`, `write_lines`, `append`, `append_bytes`, `exists`, `is_file`, `is_dir`, `is_symlink`, `is_readonly`, `set_readonly`, `metadata`, `file_size`, `modified_millis`, `copy`, `rename`, `remove`, `create_dir`, `create_dir_all`, `remove_file`, `remove_dir`, `remove_dir_all`, `read_dir` (sorted names), `read_dir_entries` / `entries` (`DirEntry` with `path`, `file_name`/`name`, `to_path`, `is_file`, `is_dir`, `is_symlink`, `metadata`, `open`, `create`, `read_to_string`, `read_bytes`, `remove`), `walk_dir`, `list_files`; paths: `Path` (`new`, `from_string`, `as_str`, `to_string`, `into_string`, `clone`, `is_absolute`, `is_relative`, `join`, `join_path`, `push`, `pop`, `parent`, `file_name`, `file_stem`, `extension`, `with_extension`, `with_file_name`, `normalize`, `components`, `absolute`, `canonicalize`, and chained fs operations), free helpers `join`, `parent`, `file_name`, `file_stem`, `extension`, `with_extension`, `with_file_name`, `components`, `normalize`, `is_absolute`, `absolute`, `canonicalize`, `current_dir`, `set_current_dir`, `temp_dir`; streams: `open`, `create`, `open_append`, `open_read_write`, `open_mode` (`OpenMode`), `open_with` (`OpenOptions` builder with `read`, `write`, `append`, `create`, `create_new`, `truncate`), `Stream`/`File` with `read_to_string`, `read_bytes`, `read_line`, `read_lines`, `write`, `write_line`, `write_bytes`, `flush`, `seek`, `seek_from_current`, `seek_from_end`, `rewind`, `tell`, `close`, `is_open`, automatic `Drop`; `Metadata` (`len`, `is_empty`, `modified_millis`, `is_file`, `is_dir`, `is_symlink`, `is_readonly`, `clone`). `str` and `String` gain convenience methods (`exists`, `read_to_string`, `write`, `append`, `open`, `join`, `entries`, `walk`, `canonicalize`, ...) |
| `std::io` | `read_line() -> String` (reads stdin without the trailing newline) |
| `std::env` | `args() -> Vec<String>`, `var(name: &str) -> Option<String>` |
| `std::time` | `now_millis() -> i64` (Unix epoch ms), `sleep_millis(ms: u64)` |
| `std::process` | `exit(code: i32)`, `Command` (`new`, `arg`, `args`, `current_dir`, `program`, `arguments`, `working_dir`, `run`, `status`), `run(program, arguments, cwd)`; executes child processes directly (no shell), inheriting stdin/stdout/stderr and returning the exit code |
| `std::thread` | `thread::JoinHandle` (`join(&self)`), `spawn(f: fn()) -> JoinHandle` |
| `std::json` | `Json` (`Null`, `Bool(bool)`, `Number(f64)`, `String(String)`, `Array(Vec<Json>)`, `Object(Vec<(String, Json)>)`), `parse(input) -> Result<Json, String>`, `stringify(value) -> String`; accessors `is_null`, `as_bool`, `as_f64`, `as_i64`, `as_str`, `as_array`, `as_object` and methods `parse`, `stringify`, `to_string` |
| `std::marshal` | `CString` (`new`, `as_ptr`, `as_str`, `len`, `is_empty`, `to_string`, `into_string`, automatic `Drop`), `string_from_cstr`, `str_from_cstr`, `utf8_to_utf16(&str) -> Vec<u16>`, `utf16_to_utf8(&[u16]) -> Result<String, String>` |
| `std::mem` | `alloc(size: usize) -> *mut c_void` for uninitialized heap memory and `free(ptr: *mut c_void)` to release it; low-level unchecked allocation with no use-after-free checking (blocks are tracked by `--leak-check`) |
| `std::math` | `f64` math helpers over the platform C math library: constants (`PI`, `TAU`, `E`, `SQRT_2`, `FRAC_PI_2/3/4/6`, `LN_2`, `LN_10`, `LOG2_E`, `LOG10_E`, `BIG_*`, `SMALL_*`, `EPSILON_*`, `MAX_*`, `MIN_*`, `MIN_POSITIVE_*`); trig/hyperbolic (`sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh`); powers/logs (`sqrt`, `cbrt`, `pow`, `hypot`, `exp`, `exp2`, `expm1`, `ln`, `log`, `log10`, `log2`, `log1p`, `log_base`); rounding/sign (`abs`, `fabs`, `floor`, `ceil`, `round`, `trunc`, `fract`, `signum`, `fmod`, `remainder`, `copysign`, `fma`, `min`, `max`, `clamp`); angles (`deg_to_rad`, `rad_to_deg`, `to_radians`, `to_degrees`); predicates/approximation (`is_nan`, `is_infinite`, `is_finite`, `approx_eq`, `approx_eq_f32`) |
| `std::async` | `Future<T>` (automatic `Drop` joins and cleans up unawaited tasks), `sleep(ms)`, `yield_now()`, `block_on(future)`; `async fn` syntax |
| `std::crypto` | Portable C17 primitives: `bytes`, `str::as_bytes`/`String::as_bytes`, `md5`/`sha1`/`sha256`/`sha512` (+`_hex`), `hmac_sha1`/`hmac_sha256`/`hmac_sha512` (+`_hex`), `hmac_sha256_text`/`_hex`, `pbkdf2_sha256`/`_hex`, `hex_encode`/`hex_decode`, `base64_encode`/`base64_decode`, `base64url_encode` (unpadded)/`base64url_decode`, `random_bytes`/`random_hex` (OS entropy), `constant_time_eq` |
| `std::regex` | Backtracking engine: `Regex` (`new`, `with_flags`, `case_insensitive`, `multiline`, `dotall`, `find`, `find_from`, `find_all`, `is_match`, `captures`, `captures_from`, `replace`, `replace_all`, `split`, `count`, `capture_len`), `Match` (`start`, `end`, `len`, `is_empty`, `text`, `as_str`), `Captures` (`len`, `span`, `group`), flags `CASE_INSENSITIVE`, `MULTILINE`, `DOTALL`, `escape`. Supports UTF-8 literals, `.`, `^`/`$`, classes/ranges/shorthands (`\d \D \w \W \s \S`), word boundaries, capturing and `(?:...)` groups, alternation, greedy/lazy `* + ? {n,m}`, backreferences and `\x`/`\u` escapes; replacements expand `$0`..`$9`, `${n}`, `$$` |
| `std::log` | `Level` (`Debug`, `Info`, `Warn`, `Error`, `Off`; `as_str`, `label`, `rank`, `allows`), `parse_level`, `Output` (`Stderr`, `Stdout`, `File`), `Logger` (`new`, `stderr`, `stdout`, `file`, `with_output`/`with_level`/`with_timestamps`/`with_target`, `enabled`, `format_line`, `log`, `debug`/`info`/`warn`/`error`); process-wide defaults via `level`/`set_level`, `output`/`set_output`, `timestamps`/`set_timestamps`, `logger`, `log`/`debug`/`info`/`warn`/`error`, `enabled`, `format_timestamp`, `init_from_env` (`IRON_LOG_LEVEL`, `IRON_LOG_FILE`, `IRON_LOG_TIMESTAMPS`) |
| `std::cli` | `Command` builder (`new`, `about`, `version`, `flag`, `option`, `required_option`, `multi_option`, `positional`, `variadic_positional`, `subcommand`, `usage`, `help`, `version_text`, `parse`, `parse_env`, `parse_or_exit`, `parse_env_or_exit`), `ParseOutcome` (`Parsed`, `Help`, `Version`), `Matches` getters (`flag`/`has_flag`, `flag_count`, `value`, `value_or`, `require_value`, `values`, `value_i64`/`u64`/`f64`/`bool`, positional and subcommand accessors); typed helpers `parse_i64`, `parse_u64`, `parse_f64`, `parse_bool`. Supports `--flag`, `-f`, `--opt=value`, `--opt value`, bundled short flags, `-oVALUE`, `--`, defaults, required checks, variadic positionals and subcommands |
| `std::net` | `resolve(host, port)`, `bytes`/`bytes_to_string`; `TcpListener` (`bind`, `accept`, `accept_timeout`, `local_addr`, `set_nonblocking`, `is_open`, `close`, `Drop`); `TcpStream` (`connect`, `connect_timeout`, `read`/`read_some`, `read_to_end`, `read_to_string`, `read_line`, `read_lines`, `write`, `write_bytes`, `write_line`, `shutdown_read`/`shutdown_write`/`shutdown`, `set_timeout_ms`, `set_nodelay`, `set_nonblocking`, `local_addr`, `peer_addr`, `is_open`, `close`, `Drop`); `UdpSocket` (`bind`, `connect`, `send`, `send_to`, `recv`, `recv_from`, `set_timeout_ms`, `set_nonblocking`, `local_addr`, `peer_addr`, `is_open`, `close`, `Drop`), `Datagram` (`data`, `from`, `len`, `is_empty`). Addresses use `host:port` with `[::1]:port` for IPv6 |
| `std::http` | Plain HTTP/1.1 over `std::net`: `Method`, `parse_method`, `status_text`, `Header`, `Headers` (`add`, `set`, `get`, `get_all`, `contains`, `remove`, `push_header`, `clear`, `len`, `is_empty`, `clone_headers`), `Url` (`parse`, `request_target`, `host_header`, `socket_addr`, `query_param`), `QueryPair`/`parse_query`, `percent_encode`/`percent_decode`; `Request` and `Response` builders plus `serialize`, `body_bytes`, status predicates; `Client` (`new`, `with_timeout_ms`, `with_follow_redirects`, `with_max_redirects`, `with_header`, `request`, `get`, `get_with_headers`, `post`, `put`, `delete`, `head`) and `get`/`post` helpers; `Server`, `Connection` (`read_request`, `write_response`, `handle`, `serve`, `stream`, `close`), `read_request`, `read_response`, `write_response`. Client handles `Content-Length`, chunked responses and automatic redirects (301/302/303/307/308, default limit 5, relative and absolute `Location`, GET switching on 301/302/303); server connections support sequential keep-alive requests via `Connection::serve`, and `serve_forever` loops connections |

`drop(value)` and `std::mem::drop(value)` are compiler-provided explicit-drop operations: they
consume an owning value and run its destructor immediately. `std::mem::alloc`/`free` are raw,
unchecked allocator wrappers and are separate from owned values and explicit drop (see
[3.5 Raw allocation with `std::mem`](#35-raw-allocation-with-stdmem)).

Example:

```rust
use std::fs;
use std::json;

fn main() -> Result<(), String> {
    fs::write("data.txt", "{\"iron\": true}")?;
    let text = fs::read_to_string("data.txt")?;
    let value = json::parse(text.as_str())?;
    println!("json = {}", value.to_string());
    fs::remove_file("data.txt")?;
    Ok(())
}
```

`std::json` rejects malformed syntax, invalid escapes, unpaired UTF-16 surrogates, leading
zeros, trailing commas and out-of-range numbers. JSON parsing, decimal parsing and number
formatting are implemented entirely in Iron with no runtime JSON helpers. `stringify` emits
compact JSON and writes non-finite `Number` values as `null`; `std::marshal` owns C strings
safely and validates UTF-16 surrogate pairs, with its allocation and conversion logic
implemented in Iron over the runtime allocator and C-string interop primitives. `std::mem`
wraps `iron_alloc`/`iron_free` for manual raw allocation without adding safety checks.
`std::math` exposes `f64` wrappers around the C math library (linked automatically as `libm` on
Unix-like systems) plus angle helpers, sign/rounding helpers, `is_nan`/`is_infinite`/`is_finite`
predicates and scaled `approx_eq`/`approx_eq_f32` comparisons; its constants use the `F64`/`F32`
suffixes to distinguish precision (`EPSILON_F64` defaults to `1e-10`, `EPSILON_F32` to `1e-5`).
High-level `std::fs` operations (`read_to_string`, `write`, `append`, `copy`,
`create_dir_all`, `remove_dir_all`), line input, environment lookup/arguments and process exit
are also implemented in Iron using `extern "C"` interop over thin OS and stream primitives.

File streams are opened with `fs::open` (read-only), `fs::create` (create/truncate for
writing), `fs::open_append`, `fs::open_read_write`, or `fs::open_mode` with
`OpenMode::{Read, Write, Append, ReadWrite}`:

```rust
use std::fs;

fn main() -> Result<(), String> {
    let mut out = fs::create("data.txt")?;
    out.write("alpha\nbeta\n")?;
    out.close()?;

    let mut input = fs::open("data.txt")?;
    while let Some(line) = input.read_line()? {
        println!("{}", line);
    }
    Ok(())
}
```

`Stream::read_line` returns `Ok(None)` at end of file and strips trailing newlines.
`write` writes all bytes, `write_line` appends a newline, `write_bytes`/`read_bytes` are
binary-safe, `flush` flushes buffered output, `seek(offset)` moves from the start, and
`seek_from_current`/`seek_from_end`/`rewind` move relative to the current position or end.
`tell` returns the current byte offset. Streams close automatically when dropped; calling
`close` explicitly marks the stream closed and makes later operations return an error.

For explicit control over opening, use `OpenOptions`:

```rust
use std::fs;

fn main() -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open("data.txt")?;
    file.write("hello")?;
    file.rewind()?;
    println!("{}", file.read_to_string()?);
    Ok(())
}
```

`OpenOptions::create_new(true)` fails when the file already exists; `append(true)` without
`create(true)` requires an existing file. The original `fs::write`, `fs::open`,
`fs::create`, `fs::open_append`, `fs::open_read_write`, `fs::open_mode` helpers remain
available and unchanged in signature.

### Paths, metadata and directory walking

`fs::Path` owns a path and chains operations without manual string plumbing. Strings and
`&str` also expose convenience methods such as `write`, `read_to_string`, `exists`, `open` and
`join`.

```rust
use std::fs;

fn main() -> Result<(), String> {
    let root = fs::Path::new("build").join("notes");
    root.create_dir_all()?;
    let report = root.join("report.txt");
    report.write("hello")?;
    report.append(" world")?;

    let meta = report.metadata()?;
    println!("{} bytes, modified={}", meta.len(), meta.modified_millis());

    for entry in root.entries()? {
        println!("{} file={} size={}", entry.file_name(), entry.is_file(), entry.metadata()?.len());
    }
    for file in root.list_files()? {
        println!("found {}", file);
    }
    root.remove_dir_all()?;
    Ok(())
}
```

- `Path` supports `parent`, `file_name`, `file_stem`, `extension`, `with_extension`,
  `with_file_name`, `normalize`, `components`, `absolute`, `canonicalize`, `push`, `pop`, and
  every filesystem operation (`read_to_string`, `write`, `open`, `create_dir_all`, `entries`,
  `list_files`, `remove`, ...). `fs::join`, `fs::parent`, `fs::file_name`, `fs::file_stem`,
  `fs::extension`, `fs::with_extension`, `fs::normalize`, `fs::current_dir`,
  `fs::set_current_dir` and `fs::temp_dir` are also available as free functions.
- `read_dir` returns sorted entry names; `read_dir_entries`/`entries` return `DirEntry` values
  with full paths and metadata. `walk_dir` returns the root plus descendants in sorted
  depth-first order (listing but not following directory symlinks), and `list_files` filters
  that walk to regular files.
- `metadata(path)` returns `Metadata` (`len`, `is_empty`, `modified_millis`, `is_file`,
  `is_dir`, `is_symlink`, `is_readonly`); `set_readonly` toggles the read-only flag, and
  `remove_file` clears a read-only flag before retrying removal. `copy` copies binary data
  directly, and `remove`/`remove_dir_all` handle files, symlinks and directory trees.
- `write_bytes(path, &[u8])`, `append_bytes`, `read_bytes`, `write_lines` and `read_lines`
  provide byte/text conveniences without manual stream loops; binary values may include NUL
  and arbitrary bytes.

### Networking, HTTP, crypto, regex, logging, CLI and async

Most of these modules are thin Iron layers over small C runtime primitives: `std::net` uses
Winsock 2 on Windows (linked automatically as `ws2_32`) or BSD sockets on POSIX,
`std::crypto` contains portable C17 hash/HMAC/PBKDF2/encoding primitives, `std::regex` uses a
portable bytecode backtracking engine with a step budget, and `std::async` uses OS threads with
explicit joins. `std::log`, `std::cli` and `std::http` are implemented in Iron.

```rust
use std::async::block_on;
use std::http::{Client, Request, Response, Server};

fn handler(_request: &Request) -> Response {
    Response::json("{\"ok\":true}")
}

async fn serve_once(server: Server) -> Result<(), String> {
    server.serve_one(handler)
}

fn main() -> Result<(), String> {
    let server = Server::bind("127.0.0.1:8080")?;
    let addr = server.local_addr()?;
    let task = serve_once(server);
    let response = Client::new().get(format!("http://{}/health", addr.as_str()).as_str())?;
    println!("{} {}", response.status, response.body.as_str());
    block_on(task)
}
```

```rust
use std::crypto;
use std::log;
use std::regex::Regex;

fn main() {
    let digest = crypto::sha256_hex("hello".as_bytes().as_slice());
    let re = Regex::new("(\\w+)=(\\d+)").unwrap();
    let caps = re.captures("count=42").unwrap();
    log::set_timestamps(false);
    log::info("started");
    println!("{} {}", digest.as_str(), caps.group(1, "count=42").unwrap().as_str());
}
```

Limitations and behavior notes:

- `std::http` is plain HTTP/1.1 only (`http://`); HTTPS/TLS is not implemented. The server
  supports one-shot `serve_one`/`Connection::handle` and sequential keep-alive connections
  via `Connection::serve`/`serve_forever`; the client sends `Connection: close` by default,
  supports `Content-Length` and chunked response bodies, follows 301/302/303/307/308
  redirects by default (configurable with `with_follow_redirects`/`with_max_redirects`), and
  uses blocking sockets with configurable timeouts.
- `std::net` sockets are blocking by default with optional timeouts, non-blocking mode and
  shutdown helpers; there is no event loop or DNS-SRV/Unix-domain socket support. Resolved
  numeric addresses are returned as `host:port` strings.
- `std::async` tasks run eagerly on OS threads; `.await`/`block_on` join them. There is no
  work-stealing scheduler or cancellation protocol, and panics abort the process.
- `std::regex` is a backtracking engine (no look-around or inline flag groups); use
  `(?:...)` for non-capturing groups and `\x`/`\u` escapes. Long-running matches are bounded by
  an internal step budget and fail to match rather than hanging.
- `std::log` uses a process-wide default configuration plus explicit `Logger` values; output
  files are appended per line. `init_from_env` reads `IRON_LOG_LEVEL`, `IRON_LOG_FILE` and
  `IRON_LOG_TIMESTAMPS`.
- `std::cli` parses `--flag`, `-f`, bundled short flags, `--opt=value`, `--opt value`,
  `-oVALUE`, `--` terminators, repeated flags/options, required options, defaults, variadic
  positionals and one level of subcommands; parse errors do not print automatically unless
  `parse_or_exit`/`parse_env_or_exit` is used.
- `std::crypto` provides hashing, HMAC, PBKDF2-HMAC-SHA256, hex/base64/base64url encodings,
  OS-backed random bytes and constant-time equality. It is not a TLS or password-storage
  framework.
- **Database clients are intentionally not part of the standard library**; projects can use
  `extern "C"`/native library linking or source modules. See the
  [limits and roadmap](#8-project-status-limits-and-roadmap) for the full list of boundaries.

---

# 6. Tooling

## 6.1 `ironc` command line

```
ironc <root.fe> [OPTIONS]
ironc test <root.fe> [OPTIONS]
ironc --analyze-server
ironc --lsp
```

| Option | Description |
| --- | --- |
| `-o, --output <PATH>` | Output executable (or object with `--emit-obj`) |
| `--check` | Modules + type/ownership checks only; no C generation or linking |
| `--run` | Build, then execute from the project directory and propagate the exit code |
| `--release` | Optimized build (`/O2 /GL` + `/LTCG` on MSVC; `-O3 -flto` on gcc/clang) |
| `--debug` | Unoptimized build with debug info (default) |
| `--emit-c` | Print the path of the generated C file |
| `--emit-ir` | Write the optimized typed IR (`build/<mode>/generated/<stem>.tir`) |
| `--emit-header [PATH]` | Write a C header for exported `extern "C"` functions and companion types |
| `--emit-obj` | Compile only generated C to a relocatable object (no `main`, no runtime) |
| `--library <KIND>` / `--lib <KIND>` | Build a `static` or `shared` library (no `main`; runtime included; Windows shared also installs an import `.lib`) |
| `--leak-check` | Build runtime with allocation tracking (including `std::mem` blocks); report leaks and invalid/double frees at exit |
| `-M, --module-path <DIR>` | Add a `mod name;` search directory (repeatable) |
| `-l, --link-lib <NAME>` | Link a native library (repeatable) |
| `-L, --link-path <DIR>` | Native library search directory (repeatable) |
| `--target <TRIPLE>` | Accepted for compatibility; native host compilation only |
| `--jobs <N>` | Accepted for compatibility; compilation is single-process |
| `--clean` | Remove `build/<mode>/` in the current working directory before building |
| `-v, --verbose` | Print extra build metadata after the progress tree |
| `--analyze-server` | Start the newline-delimited analyzer JSON protocol server |
| `--lsp` | Start the standard LSP adapter on stdin/stdout (same as `ironlsp`) |
| `--version`, `--help` | Version / usage |

`--flag=value` forms are accepted for `--module-path`, `--link-lib`, `--link-path`, and
`--library`. Environment: `IRON_CC` (C compiler command), `IRON_AR` (archiver used for
`--library static` with a cc-style toolchain, default `ar`), `IRON_RUNTIME` (custom runtime
dir), `IRON_PATH` (module search paths), `IRON_LEAK_VERBOSE=1` (print leak-check success).

Every build prints a progress tree showing the runtime, module resolution, per-file compile
steps (`cache hit` / `cache miss`), code generation, native compilation and installation:

```
Building test.fe
├─ Compile Runtime
│   ├─ [Cached] Compile
│   └─ Finished!
├─ Compile Iron Sources
│   ├─ [Done] Resolve modules
│   ├─ [Done] Assemble graph
│   ├─ [Done] Compile "test.fe" (cache miss)
│   ├─ [Cached] Compile "(std)/prelude.fe" (cache hit)
│   ├─ [Done] Generating code (build/debug/generated/test__generated.c)
│   ├─ [Done] Compile "build/debug/generated/test__generated.c"
│   └─ Finished!
└─ Install binaries
    ├─ [Done] Copy build/debug/generated/test__generated.exe -> test.exe
    └─ Finished!
```

### Build artifacts

```
<working-directory>/
  build/
    last-build.json               (last root/mode/branch arguments for editor tooling)
    <debug|release>/
      build.json                  (per-mode copy of build metadata)
      .iron-cache/
        manifest.txt              (source/runtime/@impl/config/root fingerprints)
        ir/<hash>.ir              (per-file cached IR units)
      generated/<stem>__generated.c
      generated/<stem>__generated.exe / .obj   (copied to the output path)
      generated/lib<stem>__generated.a / .so / <stem>.dll   (library builds)
      generated/<stem>.tir        (with --emit-ir, after optimization)
      objects/                    (MSVC object files)
      c_impl_objects/             (objects/scripts for @impl C files)
      library_objects/            (objects/import libs for --library builds)
      compile.bat / compile_library.bat  (MSVC build scripts)
  <root-dir>/<stem>.exe / <stem>  (default executable next to root file, or -o path)
  <root-dir>/lib<stem>.a / lib<stem>.so / <stem>.lib / <stem>.dll (libraries, or -o path)
```

The `build/` directory is created in the directory where `ironc` is invoked (the compiler
working directory), not next to the root file. `build/last-build.json` and
`build/<mode>/.iron-cache/build.json` record the root, working directory, mode, module paths,
link flags, target, output and reusable compiler arguments so editors can reuse the previous
build configuration. Per-file IR units are written as files change and merged with cached units
of unchanged files on subsequent builds. If no source, runtime or configuration fingerprint
changed, the build reuses the cached IR and generated C and only copies/link-checks the output.
The `__generated` suffix prevents generated C from colliding with runtime source file names.

## 6.2 The analyzer server and IntelliSense protocol

`ironc --analyze-server` is a persistent process that speaks newline-delimited JSON on
stdin/stdout. The VS Code extension starts one server and talks to it for every edit, which
keeps analysis in the low milliseconds after startup.

### `analyze`

Request:

```json
{
  "id": 1,
  "method": "analyze",
  "root": "D:/app/root.fe",
  "file": "D:/app/models/user.fe",
  "text": "<current buffer text>",
  "overrides": { "D:/app/models/user.fe": "<current buffer text>" },
  "modulePaths": ["D:/app/shared"]
}
```

- `root` is the project entry (nearest `root.fe`); if it does not contain `file`, the server
  analyzes `file` as its own root.
- `overrides` maps file paths to in-memory contents for unsaved buffers; the active `text` is
  applied to `file` automatically.
- `modulePaths` (optional) adds module search directories, matching `--module-path`.

Response:

```json
{
  "id": 1,
  "ok": true,
  "diagnostics": [
    {
      "file": "D:/app/models/user.fe",
      "line": 12, "column": 9, "endLine": 12, "endColumn": 14,
      "severity": "error",
      "code": "E0001",
      "source": "ironc",
      "message": "expected `i32`, found `str`"
    }
  ],
  "model": {
    "hovers": [
      { "line": 12, "column": 9, "endLine": 12, "endColumn": 14,
        "kind": "variable", "title": "user: User", "detail": "local variable" }
    ],
    "calls": [
      { "line": 12, "column": 16, "endLine": 12, "endColumn": 31,
        "openLine": 12, "openColumn": 20,
        "name": "greet", "params": [], "ret": "String", "receiver": "&User" }
    ],
    "projectItems": [
      { "label": "User", "path": "models::user::User", "kind": "struct",
        "detail": "struct User", "documentation": "struct `models::user::User`" }
    ],
    "members": {
      "User": {
        "fields": [ { "label": "name", "detail": "name: String", "documentation": "field of `User`" } ],
        "methods": [ { "label": "greet", "detail": "fn greet() -> String", "documentation": "inherent method on `User`" } ]
      }
    },
    "defs": [
      { "line": 12, "column": 16, "endLine": 12, "endColumn": 21,
        "targetFile": "D:/app/models/user.fe",
        "targetLine": 8, "targetColumn": 9, "targetEndLine": 8, "targetEndColumn": 14,
        "name": "greet", "kind": "method" }
    ]
  }
}
```

- Positions are 1-based lines and 1-based Unicode-scalar (char) columns.
- `diagnostics` include compiler/type/ownership errors (`source: "ironc"`, one at a time) and
  lint warnings (`source: "ironlint"` with rule codes), across project files when applicable.
- Semantic info is collected while lowering, so `hovers`, `calls`, `members`, `defs` and
  partial diagnostics remain available even when checking stops at an error (useful while
  typing). `projectItems` includes user-defined macros with their call label (`name!`).
- `defs` maps each resolved usage span in the active file (locals, parameters, fields,
  functions, methods, types, enum variants, modules, imports, user-defined macro calls and
  the declaration identifiers themselves) to the declaration's file and span (`targetFile`,
  `targetLine`, `targetColumn`, ...). Entries inside inline modules inherit the enclosing file.

### `complete`

Request adds a cursor position (1-based line/char column):

```json
{ "id": 2, "method": "complete", "root": "...", "file": "...", "text": "...",
  "line": 12, "column": 18, "overrides": {} }
```

Response:

```json
{ "id": 2, "items": [
  { "label": "greet", "kind": "method", "detail": "fn greet() -> String",
    "documentation": "inherent method on `User`" }
] }
```

Completion kinds and behaviour:

- After `.`: the server patches the cursor with a placeholder expression, re-analyzes,
  discovers the receiver expression's inferred type from the semantic model, and returns its
  fields and methods. Works for structs, enums, generic ADTs, trait objects (`dyn Trait`),
  `String`, `str`, `Vec<T>`, `HashMap<K, V>`, arrays and slices, including chained receivers
  such as `user.profile.` and `make_outer().inner.` and partially typed member prefixes such as
  `user.profile.na`. Built-in methods include signatures and short documentation.
- After `::`: enum variants for the named enum, items directly inside the qualifier module
  (for example `fs::` → `std::fs` functions), and built-in associated items such as
  `String::from`, `Vec::new`, `HashMap::new`, `Option::Some` and `Result::Ok`.
- Otherwise: locals and parameters in scope (with declared/inferred types and mutability),
  project functions/structs/enums/traits/type aliases/constants, user-defined macros
  (`name!`), keywords, built-in types and built-in macros, filtered by the typed prefix.
- General completion patches the cursor with a placeholder identifier and re-analyzes, so
  half-typed statements such as `let z = squ` still list matching project items. If a patched
  expression does not parse (for example an unfinished `let x = value.`), the server retries
  with a semicolon after the placeholder.

### `definition`

Request (1-based line/char column of the cursor, same fields as `complete`):

```json
{ "id": 3, "method": "definition", "root": "...", "file": "D:/app/root.fe", "text": "...",
  "line": 12, "column": 18, "overrides": {} }
```

Response — the target declaration location, or `null` when the cursor is not on a resolved
identifier:

```json
{ "id": 3, "location": {
    "file": "D:/app/models/user.fe",
    "line": 8, "column": 9, "endLine": 8, "endColumn": 14
} }
```

`definition` resolves locals and parameters, fields (access, struct literals and patterns),
functions, methods (inherent, trait and trait-object calls), types, enum variants, constants,
modules, resolved path segments in `use` imports, and user-defined macro calls. A `mod name;`
declaration and module segments in `use`/qualified paths jump to the external module file
(`name.fe` or `name/mod.fe`); inline modules resolve inside their enclosing file. Clicking a
declaration identifier resolves to itself. Cross-file locations are
resolved against open overrides first, then the file on disk; the returned range uses the same
1-based line/char-column convention (the VS Code client converts to UTF-16 range positions).
Inline modules inherit their enclosing file so definitions inside them work.

Hover and signature help are rendered by the client from the `analyze` model; Go to Definition
calls the `definition` method.

### `documentSymbols` and `workspaceSymbols`

Requests return a hierarchical symbol list for one file or a flat searchable list for the
project:

```json
{ "id": 8, "method": "documentSymbols", "root": "...", "file": "D:/app/models/user.fe",
  "text": "...", "overrides": {} }
```

```json
{ "id": 9, "method": "workspaceSymbols", "root": "D:/app/root.fe",
  "file": "D:/app/root.fe", "text": "", "overrides": {}, "query": "user" }
```

`documentSymbols` returns `{"id":8,"symbols":[...]}` where each symbol has `name`, `detail`,
`kind`, full `line`/`column`/`endLine`/`endColumn`, `selection*` ranges, and `children`;
`workspaceSymbols` returns flat entries with `file` and `containerName`. They power the VS Code
outline/breadcrumbs and workspace symbol search, and the LSP adapter's
`textDocument/documentSymbol` and `workspace/symbol` requests.

### `references`, `prepareRename` and `rename`

Requests take the same project/buffer fields and a cursor position:

```json
{ "id": 4, "method": "references", "root": "...", "file": "D:/app/root.fe", "text": "...",
  "line": 12, "column": 18, "overrides": {} }
```

```json
{ "id": 5, "method": "rename", "root": "...", "file": "D:/app/root.fe", "text": "...",
  "line": 12, "column": 18, "newName": "greeting", "overrides": {} }
```

Responses:

```json
{ "id": 4, "locations": [
  { "file": "D:/app/models/user.fe", "line": 8, "column": 9,
    "endLine": 8, "endColumn": 14, "name": "greet", "kind": "method" }
] }
```

```json
{ "id": 5, "edits": [
  { "file": "D:/app/models/user.fe", "line": 8, "column": 9,
    "endLine": 8, "endColumn": 14, "newText": "greeting" }
] }
```

`prepareRename` returns the identifier range at the cursor plus its current name
(`{"range": {...}, "name": "greet"}`) or `null`. References include the resolved declaration
and all recorded usages across project modules; rename returns the corresponding edits after
validating the new name and rejecting standard-library declarations. Local bindings and
parameters are tracked per declaration, so shadowed names are renamed independently.

### `semanticTokens`

Request:

```json
{ "id": 6, "method": "semanticTokens", "root": "...", "file": "...", "text": "...",
  "overrides": {} }
```

Response:

```json
{ "id": 6, "tokens": [
  { "line": 1, "column": 1, "length": 2, "type": "keyword", "modifiers": [] },
  { "line": 1, "column": 4, "length": 3, "type": "function", "modifiers": [] }
] }
```

Tokens cover keywords, type/function/method/parameter/variable/property/namespace/enum-member/
macro identifiers, strings, numbers and line/block comments. Positions use 1-based char
columns; the standard LSP adapter converts them to UTF-16 delta-encoded semantic tokens.

### `format`

`{"id":7,"method":"format","text":"..."}` returns `{"id":7,"text":"<formatted>"}` using the
same source formatter as `ironfmt`.

## 6.3 `ironlint`

`ironlint` is built alongside `ironc` and needs no C toolchain.

```bash
ironlint [OPTIONS] <FILE|DIR>...
ironlint examples
ironlint --json src/root.fe
ironlint --deny unused_variable --allow non_snake_case src/
```

Directories are scanned recursively for `.fe` files (skipping `build/`, `target/`, hidden
directories). Options: `--deny <LINT>` (promote to error, exit 1), `--allow <LINT>`,
`--json` (JSON array), `--list` / `--rules` (list rule codes and descriptions),
`-q/--quiet`, `--version`, `--help`.

| Code | Severity | Reports |
| --- | --- | --- |
| `unused_variable` | warning | Unused `let`/`when`/closure binding or parameter (names starting with `_` exempt) |
| `unused_mut` | warning | `mut` binding never mutated (writes, `&mut`, mutating methods and user methods with `&mut self` count; read-only methods do not) |
| `unused_import` | warning | `use` import whose name is never referenced (globs not checked) |
| `unused_function` | warning | Private free function never called or used as a value (`main`, `@test`, exported and methods exempt) |
| `unreachable_code` | warning | Statement after `return`/`break`/`continue` or `panic!` in a block |
| `non_snake_case` | warning | Functions, methods, fields, modules, macros with non-snake_case names |
| `non_camel_case_types` | warning | Structs, enums, variants, traits, aliases, classes or generic parameters not CamelCase |
| `non_upper_case_globals` | warning | `const` / extern `static` not SCREAMING_SNAKE_CASE |

JSON output item:

```json
{ "file": "src/root.fe", "line": 4, "column": 9, "end_line": 4, "end_column": 15,
  "severity": "warning", "code": "unused_variable", "message": "unused variable `unused`" }
```

The linter recognizes enum variants parsed as bindings (`None` is not reported as an unused
variable), function values passed as arguments, methods inside `extend`/trait/class blocks,
shorthand struct patterns, exported functions and `@test` functions. Method receivers are
pre-scanned across the file: calls to `&self` / value-receiver methods and read-only built-in
methods mark the receiver as used but not mutated, while `&mut self` and mutating built-in
methods mark the root local as mutated (including field/index receivers and assignment
targets). Macro definitions are checked for naming style and their bodies are linted
(`unused_variable`, `unused_mut`, unreachable code, ...) with parameters treated as used.
Exit codes: `0` no errors, `1` an error-level finding or a file that failed to parse/read,
`2` usage error.

## 6.4 Test runner

```rust
@test
fn addition_works() {
    assert_eq!(2 + 2, 4);
}

@test
fn strings_work() {
    let name = String::from("Iron");
    assert_eq!(name, "Iron");
}
```

```bash
ironc test tests.fe
```

`ironc test` builds a dispatcher `main` and runs each `@test` in its own process, printing
`PASS`/`FAIL` lines and a summary (`N passed, M failed`; exit code 1 on failure). Test
functions take no parameters and return `()`. A panicking test does not stop the others.

## 6.5 Benchmarks

```powershell
powershell -ExecutionPolicy Bypass -File benchmarks/run.ps1
```

Compiles matched C (`benchmarks/c/*.c`) and Iron (`benchmarks/iron/*.fe`) programs with the
same optimizer (MSVC `/O2 /GL` + `/link /LTCG`; the script targets MSVC and can be adapted to
gcc/clang), times each best-of-5, prints the ratio, and measures `ironc --check` latency. A
typical run on Windows 11, Intel i5-9600KF, MSVC 19.52 x64:

| benchmark | Iron (ms) | C (ms) | Iron/C |
| --- | ---: | ---: | ---: |
| fib (recursive) | 81.7 | 86.9 | 0.94 |
| loop_sum (200M iterations) | 58.4 | 64.8 | 0.90 |
| vec_sum (5M push + sum) | 55.2 | 54.8 | 1.01 |
| sieve (primes below 1M) | 33.3 | 33.0 | 1.01 |
| hashmap (1M get/insert) | 34.2 | 39.6 | 0.86 |
| string_build (2MB appends) | 31.1 | 31.4 | 0.99 |
| insertion_sort (10k) | 42.9 | 42.5 | 1.01 |

`ironc --check` on the multi-module example takes about 39 ms per cached process invocation
(release); a cold cache adds one full check. Performance features include monomorphization,
release LTO, an inlined fast path for `Vec::push` growth, pointer-based `Vec` indexing helpers,
per-key-type hash/equality helpers (fast multiplicative hashing for integer/char keys),
per-file IR caching for incremental builds and cached `--check` runs, dead-code and
redundant-code elimination (including constant expression folding) before code generation, and
removing dead unit statements. Benchmarks are indicative single-machine measurements.

## 6.6 VS Code extension

Source: `editors/vscode/` (dependency-free CommonJS extension + TextMate grammar + snippets).

### Features

- **Syntax highlighting**: keywords, primitive/C/built-in types, user types, function
  definitions/calls, macro definitions (`macro name`) and macro calls, attributes, comments
  (line/doc/block), strings with `{}` placeholders, `c"..."` C strings, chars and lifetimes,
  numbers (dec/hex/bin/oct, suffixes), operators.
- **Near-inline diagnostics**: a persistent `ironc --analyze-server` process analyzes the
  active buffer (plus all other open `.fe` files as in-memory overrides) on open, on save and
  80 ms after typing stops. Compiler/type/ownership errors (`ironc`) and lint warnings
  (`ironlint`) appear as squiggles, in the Problems panel and in the status bar item
  (errors/warnings counts; click to analyze immediately). The output channel "Iron" logs
  per-analysis latency.
- **IntelliSense**:
  - *Hover* on variables, parameters, pattern bindings, fields, functions, methods, trait
    methods, built-in functions and built-in/user-defined macros shows the inferred
    type/signature and context (parameter, local, field of `T`, inherent/trait method, ...).
  - *Completion* lists locals/parameters in scope with types, project items (modules,
    functions, structs, enums, traits, aliases, constants, user-defined macros as `name!`),
    keywords, built-in types and macros; after `.` it lists fields and methods of the receiver's
    inferred type, including chained expressions such as `user.profile.` and
    `make_outer().inner.`; after `::` it lists enum variants, module children, project items
    and built-in associated items (`String::from`, `Vec::new`, `HashMap::new`,
    `Option::Some`, ...). In `use` declarations it suggests visible modules/items for root,
    `self::`, `super::`, `crate::` and `{...}` group paths; in `mod` declarations it suggests
    sibling `.fe` files, `<name>/mod.fe` directories and configured module search paths.
  - *Signature help* pops up inside calls (free functions, methods, trait-object methods,
    built-in methods) with the active parameter tracked across nested calls, strings and
    comments.
  - *Go to Definition* (`F12` or `Ctrl+click`) on a symbol jumps to its declaration: locals and
    parameters, fields, functions, methods, types, enum variants, constants, import path
    segments, user-defined macro calls and declaration identifiers themselves, across files and
    inline modules. `mod` declarations and module path segments jump to the external module
    file. Placing the cursor on a declaration identifier selects it.
  - *Outline and workspace symbols*: document symbols provide hierarchical breadcrumbs/outline
    entries for modules, functions, types, fields, variants, methods, constants, macros and
    inline modules; workspace symbol search searches project symbols across files.
  - *Find References / Rename*: `Shift+F12` lists declaration and usages across project files;
    `F2` renames locals, parameters, fields, functions, methods, types, variants, modules,
    macros and other resolved symbols across files (shadowed locals are handled independently).
  - *Semantic tokens*: full-document semantic highlighting for keywords, types, functions,
    methods, parameters, variables, properties, namespaces, enum members, macros, strings,
    numbers and comments, layered over the TextMate grammar.
  - *Formatting*: `Format Document` runs the analyzer's `ironfmt` formatter and replaces the
    buffer with normalized indentation/spacing while preserving comments, strings and macro
    token trees.
  - *Code actions*: lint quick fixes remove unnecessary `mut` bindings (`unused_mut`) and
    prefix unused bindings with `_` (`unused_variable`).
  - *Call hierarchy*: prepare/incoming/outgoing call hierarchy requests resolve function and
    method calls within the analyzed module graph.
  - *Incremental sync*: `textDocument/didChange` applies ranged UTF-16 edits sequentially to
    the in-memory document buffer (full-text changes remain supported).
- **Commands** (Command Palette → "Iron" or editor context menu): **Analyze File**,
  **Restart Analyzer Server**, **Check Program** (`ironc --check`), **Build (release)**
  (`ironc --release`), **Build and Run** (`ironc --run`). Compiler commands run in an "Iron"
  terminal using the nearest `root.fe` above the active file and reuse the last build's
  module/link/target/mode/leak-check arguments recorded in `build/last-build.json` (falling back
  to configured `modulePaths` and `buildArgs`); analyzer requests merge the same last-build
  module paths with `iron.modulePaths`.
- **Snippets**: `main`, `mainres`, `fn`, `test`, `struct`, `enum`, `extend`, `extendwith`,
  `when`, `closure`, `for`, `println`, `class`, `extern`, `macro`, `defer`, `unsafe`.
- **Editing**: bracket matching/auto-closing, `//` and `/* */` comment toggle, indentation,
  folding markers.

### Settings

| Setting | Default | Description |
| --- | --- | --- |
| `iron.compilerPath` | `ironc` | `ironc` executable (also starts `ironc --analyze-server`) |
| `iron.modulePaths` | `[]` | Extra module search directories for analyzer requests and compiler commands; merged with module paths from the last build |
| `iron.lintOnOpen` | `true` | Analyze on open |
| `iron.lintOnSave` | `true` | Analyze on save |
| `iron.lintOnType` | `true` | Analyze while typing |
| `iron.lintDelay` | `80` | Debounce delay in milliseconds after a change |
| `iron.buildArgs` | `[]` | Extra arguments appended to `ironc` commands |

(`ironlint` is still available as a standalone CLI; the extension gets lint findings from the
analyzer server so there is one analysis path.)

### Installing / trying it

1. Build and put `ironc` on `PATH`, or point `iron.compilerPath` at it:

   ```bash
   cargo build --release -p ironc
   ```

2. Load the extension:
   - **Development host**: open `editors/vscode` in VS Code, press `F5` ("Run Extension").
   - **VSIX**: `npx @vscode/vsce package` in `editors/vscode`, then
     `code --install-extension iron-language-0.1.1.vsix`.
   - **Copy**: copy `editors/vscode` to `~/.vscode/extensions/iron-language-0.1.1/`.

3. Open any `.fe` file. Hover, completion, signature help, Go to Definition (`F12` /
   `Ctrl+click`), Find References, Rename, semantic highlighting and formatting work as you
   type with live diagnostics;
   if `ironc` cannot be started the extension shows a one-time warning and `Iron: Restart
   Analyzer Server` retries after fixing `iron.compilerPath`.

## 6.7 `ironfmt` source formatter

`ironfmt` is built alongside `ironc` and formats Iron source files using a lexer-level token
pass that preserves comments, strings, char/lifetime tokens and macro token trees:

```bash
ironfmt src/                 # rewrite all .fe files in place
ironfmt --check src/         # exit 1 if any file would change
ironfmt --stdout root.fe     # print formatted source without rewriting
ironfmt -q src/              # quiet mode (still exits 1 with --check if changed)
```

Directories are scanned recursively for `.fe` files, skipping `build/`, `target/` and hidden
directories. The formatter normalizes statement/newline layout, brace indentation (4 spaces),
operator/argument spacing, struct/enum/when list formatting and blank lines (at most one),
and is idempotent. It is also available through the analyzer `format` method, the VS Code
extension's Format Document provider and the LSP adapter's `textDocument/formatting`.
It does not currently rewrite comments or canonicalize macro token trees beyond whitespace.

## 6.8 Standard LSP adapter (`ironlsp`)

`ironlsp` (or `ironc --lsp`) exposes the compiler/analyzer engine over standard LSP JSON-RPC
2.0 with `Content-Length` framing on stdin/stdout. It supports:

- `initialize` / `initialized` / `shutdown` / `exit`, full-document sync
  (`textDocument/didOpen`, `didChange`, `didSave`, `didClose`) and
  `textDocument/publishDiagnostics`;
- `textDocument/hover`, `completion`, `signatureHelp`, `definition`, `references`,
  `prepareRename`, `rename`, `semanticTokens/full` and `formatting`;
- workspace root discovery from `rootUri`/`rootPath`/`workspaceFolders` and optional
  `initializationOptions.modulePaths`.

The adapter uses the same in-memory open-document overrides and module search paths as the
analyzer server; unsaved buffers are analyzed directly. Clients that want the richer Iron
semantic model can still use `ironc --analyze-server`; standard editors can launch
`ironlsp` directly on stdio and use the LSP capabilities directly.

---

# 7. Compiler architecture

```
root.fe
   |
   v
module resolver  (module.rs)   <- --module-path / IRON_PATH / modules/ / in-memory overrides
   |
   v
lexer            (lexer.rs)    source -> tokens
   |
   v
parser -> AST     (parser.rs, ast.rs)
   |
   v
checker           (checker.rs, types.rs, intel.rs)
   |   declarations, imports, type resolution, instantiation/monomorphization,
   |   body checking, patterns, moves/loans, lowering to TIR, semantic info
   v
TIR               (tir.rs)  per-file units tagged with their source file
   |
   v
IR cache + merge  (ir.rs)   <- build/<mode>/.iron-cache/ir/*.ir (source + config hashed)
   |   split per file, reuse unchanged cached units, merge into one Program
   v
IR optimizer      (ir.rs)   -> dead-code elimination + redundant-code elimination
   |                            (@volatile / @keep roots and kept locals are preserved)
   v
C code generator  (codegen.rs) -> types, drop glue, vtables, collection helpers, functions
   |
   v
native C compiler (clang / gcc / MSVC)  -> executable or object (--emit-obj)
```

- **Lexer**: hand-written, spans with 1-based lines and character columns; nested comments,
  numeric bases/suffixes, `c"..."` literals, lifetimes vs chars.
- **Parser**: recursive descent with Pratt expressions; `if let`/`while let` desugar to
  `when`/`loop`; `when` expressions, `extend`/`extend ... with ...` blocks, `@` attributes,
  `fn(...) { ... }` closures, `extern "C" {}` blocks, `extern "C" fn` definitions, `class`
  blocks, `macro name(params) { body }` expression macros and token-tree `macro_rules!`
  definitions/invocations. Old `match`, `impl`, `#[...]` and `|...|` forms produce targeted
  migration diagnostics.
- **Module resolver**: root-file model, `name.fe` / `name/mod.fe` candidates in declaring
  dir + search paths, duplicate/circular detection, embedded `std` modules, in-memory
  overrides for the analyzer server. Module nodes keep their source text for editor tooling.
- **Checker**: collects declarations and visibility; resolves `use` trees with privacy checks;
  resolves types (C aliases, trait objects, generic instantiation with placeholder-first
  recursion handling); eagerly checks non-generic functions and instantiates generics on demand
  via unification + trait-bound checks; checks bodies and lowers to TIR; checks patterns and
  exhaustiveness; tracks per-place moves and drop flags (`Forget` / `ForgetPlace` resets
  after consuming statements, partial field moves, conditional branch state merging),
  NLL/field-precise loans with reference-origin and lifetime checks, expands both
  named-parameter macros (AST placeholder frames) and token-tree `macro_rules!` rules
  (token substitution parsed as expressions with cycle/nesting guards), collects
  `@derive(...)` traits and checks closure captures, and records semantic info
  (hovers, bindings with scopes, expression types, call signatures, project items including
  modules, concrete type members, enum variants, definition bindings, and module declaration
  file targets). `check_detailed` returns partial semantic info even on error.
- **TIR**: monomorphic, C-shaped; `TStmt::{Let{owned}, Forget, ForgetPlace, Assign, If, While, Loop,
  ForRange, ForEach, Match{owned}, Return, Break, Continue, Expr, Block}` plus an internal
  `Keep` marker for `@volatile` locals that is removed after optimization. Built-in
  operations have dedicated `TExpr` variants, including closure literals/environment fields,
  named function references, derived Clone/Default/Equality operations and collection helpers.
  `Program.closures` carries generated environment layouts. Every function, struct/enum,
  extern and global records its originating source unit, and the IR is serializable for
  per-file caching (`CACHE_MAGIC` bumped for closure/derive metadata).
- **IR cache and optimizer** (`ir.rs`): splits TIR into per-file units stored as
  `build/<mode>/.iron-cache/ir/<hash>.ir` keyed by source and configuration fingerprints,
  reuses cached units with matching IR hashes, and merges units back into a `Program` before
  code generation. If all inputs and configuration are unchanged, the checker is skipped and
  cached IR is reused: `--check` skips code generation and linking, while builds merge and
  optimize the cached units (reusing generated C when present). The optimizer performs:
  - **dead-code elimination**: unreachable functions, structs/enums (including their trait
    tables and drop methods), globals and unused trait definitions are removed based on
    reachability from `main`, `@test` functions (in test builds), exported/no-mangle
    functions and `@volatile` / `@keep` items;
  - **redundant-code elimination**: statements after a terminator are dropped, constant
    `if`/`while` conditions and constant integer/boolean/char unary and binary expressions are
    folded (only when the result is exactly representable in its type), empty unit
    expressions are removed, and unused pure local bindings are removed unless named by
    `@volatile` / `@keep` or owning values with possible destructors.
- **C backend**: emits the required runtime/standard C headers, type definitions in dependency order
  (structs, enums, Vec, slices, arrays, tuples, HashMap, trait-object vtables), Vec/HashMap and
  hash/eq helpers, closure environment structs and env-first thunks, function-reference
  thunks, indirect-call helpers, derived clone/default/equality helpers, extern prototypes,
  globals, function prototypes, generated helpers (drop glue `iron_glue_drop_<type>`,
  formatting/debug helpers, vtable thunks/tables, slice casts), function bodies, `main` or
  test dispatcher. Function values use the `IronClosure` value from `ironrt.h`. Owns the
  drop-scope stack, loop exit drops, `when` subject cleanup, assignment drops and
  `break`/`continue`/`return` unwinding. Release optimizations: macOS/Linux `-O3 -flto`,
  MSVC `/O2 /GL` + `/LTCG`; inlined Vec push capacity check, pointer-based Vec index, no dead
  unit statements.
- **Runtime (`ironrt`)**: `memory.c` (allocator + vector growth + optional leak tracking under
  `IRON_TRACK_ALLOC`; `std::mem::alloc/free` wrap `iron_alloc`/`iron_free`), `strings.c`
  (IronStr/IronString, formatting, search/trim/case, debug escaping, C-string view), `io.c`,
  `panic.c`, `any.c` (tagged values + drop), `platform.c` (low-level OS/file-stream, env, time
  and thread primitives: Win32 and POSIX paths; threads accept `IronClosure` and release
  captured environments), `async.c` (thread-backed tasks with join/drop callbacks),
  `crypto.c` (portable hashing/HMAC/PBKDF2/encodings/OS randomness), `regex.c` (backtracking
  regex compiler/VM), `log.c` (process-wide logger defaults) and `net.c` (Winsock 2/POSIX
  TCP/UDP sockets, timeouts, address formatting and resolution). `IronClosure` is defined in
  `ironrt.h`. Standard library logic lives in `std/*.fe`; JSON, HTTP, CLI, logging, regex
  wrappers, networking types, marshaling, UTF-8/UTF-16 conversion, line input, env
  arguments/variables, process exit and high-level filesystem operations use `extern "C"`
  interop over these thin primitives. Without `--leak-check`, the allocator does no header or
  liveness validation; `std::mem` pointers are entirely caller-managed.
- **Analyzer server** (`analyzer.rs`, `json.rs`): persistent JSON-lines process implementing
  `analyze`, `complete`, `definition`, `references`, `prepareRename`, `rename`,
  `documentSymbols`, `workspaceSymbols`, `semanticTokens` and `format` using the compiler
  front end with in-memory overrides, caller/callee spans and patched completion text.
- **Formatter** (`formatter.rs`, `bin/ironfmt.rs`): token-based comment-preserving source
  formatter shared by `ironfmt`, the analyzer `format` method and the LSP adapter.
- **LSP adapter** (`lsp.rs`, `bin/ironlsp.rs`, also `ironc --lsp`): standard JSON-RPC 2.0
  server with diagnostics, hover, completion, signature help, definition, references,
  document/workspace symbols, prepareRename/rename, semantic tokens and formatting.
- **Linter** (`linter.rs`): AST-only rules + CLI; also called by the analyzer server for the
  active buffer.

### Driver

`driver.rs` parses options, canonicalizes paths (stripping Windows verbatim prefixes),
gathers module paths (`-M`, `IRON_PATH`, `<root>/modules`), places `build/<mode>/` in the
current working directory, fingerprints runtime, source and `@impl` files against
`build/<mode>/.iron-cache/manifest.txt`, writes `build/last-build.json` and per-mode build
metadata, loads cached per-file IR units or runs the checker, merges and optimizes the IR,
optionally emits optimized TIR, generates C, invokes the C toolchain (MSVC located via
`vswhere` with a generated `compile.bat` calling `vcvars64.bat`, or `cc`/`clang`/`gcc`, or
`IRON_CC`), and copies the built binary/object/library to its final output path. It renders the
build progress tree with `[Done]` / `[Cached]` steps and per-file cache hits/misses.
`@link`/`-l`/`-L` are forwarded; `@impl` C files are fingerprinted, compiled to separate
objects (including for libraries) and linked alongside generated/runtime C. `--emit-obj`
compiles generated C only to an object (no `main`, no runtime). `--library static|shared`
builds an archive or shared library with the runtime compiled in (`cl /LD`/`lib` on MSVC,
`cc -shared` and `ar` otherwise). `--analyze-server` starts the analyzer server loop.

---

# 8. Project status, limits and roadmap

## Implemented

- Front end: lexer, parser, module resolver with search paths and overrides, AST, diagnostics.
- Type system: primitives, C aliases, strings, Vec, HashMap, arrays, slices, tuples, refs, raw
  pointers, fn pointers, Option/Result, `?`, generics with monomorphization, traits (bounds,
  default methods, `dyn Trait` vtables), `any` (tagged, owned, matchable), `class` sugar.
- Ownership: moves with reset, per-place runtime drop flags for conditional/partial moves
  (including fields with custom `Drop` implementations), customized drop ordering with custom
  `Drop` methods executing before remaining field drops, explicit `drop(x)` / `std::mem::drop(x)`,
  immediate cleanup of discarded owning results and borrowed temporaries, guards that can
  move owned values, borrowed matches binding non-`Copy` fields by reference, owned patterns
  moving fields out of `Drop` types, owned-field struct update, generated drop glue, drops on
  scope/loop/return/break/continue/assignment/`when` cleanup, `--leak-check` runtime tracking
  for runtime and direct `std::mem::alloc` blocks, invalid/double-free detection under
  leak checking, leak-check e2e tests and all examples clean. Raw `std::mem::alloc/free`
  blocks are unchecked and caller-managed outside leak-check instrumentation.
- Borrow checking and lifetimes: NLL-style early loan release after last use, field-precise
  loans on field/tuple paths, reference-origin tracking across calls, locals, temporaries and
  slice creation (`Vec::as_slice`, array `as_slice`), lifetime parameter parsing/validation,
  elision rules, local-reference and local/temporary slice return rejection, copyable borrowed
  views, and lifetime-mismatch diagnostics.
- Control flow: `defer` actions run in LIFO order at function/closure exit (including early
  returns), with deferred actions in functions and closures.
- C interop: C type aliases, `c"..."`, extern declarations including variadic
  `...` functions, `extern "C" fn` exports (`@no_mangle` disables mangling only),
  `@impl("file.c")` attached C source compilation/linking (current-file then root-file
  relative search, cache fingerprints, executables and libraries), `--emit-header` C API
  header generation, `@repr(packed)` packed struct layouts, `--emit-obj` verified
  with a C caller, `--library static|shared` (with Windows import library), library linking.
- Tooling: `ironc` CLI, test runner, `ironlint` with 8 rules + JSON, `ironfmt` source
  formatter, `ironlsp`/`ironc --lsp` standard LSP adapter with incremental document sync,
  lint quick-fix code actions, call hierarchy, benchmarks, analyzer server
  (hover/completion/signature/definition/references/rename/symbols/semanticTokens/format
  model), VS Code extension with live diagnostics, IntelliSense, outline/workspace symbols,
  Go to Definition (including `use`/`mod` module files), Find References, Rename, semantic
  highlighting, formatting, snippets and commands that reuse last-build compiler arguments.
- Closures: named, anonymous and capturing `fn(...) { ... }` values with by-value captured
  environments, owned/dropped capture storage, mutable closure-local state and `std::thread`
  support; named functions and closures share the `IronClosure` callable representation.
- Macros and derives: named-parameter expression macros (`macro name(params) { body }`) and
  token-tree `macro_rules!` rules with literal/group/metavariable matching, nested repetition
  and token substitution; built-in `@derive(Debug, Clone, Default, PartialEq, Eq, Hash)`
  support with generated clone/default/equality code and diagnostics for unsupported derives.
- User-defined expression macros: `[pub] macro name(params) { body }`, invoked as
  `name!(args)`/`module::name!(args)`, imported with `use`, checked and monomorphized per call
  site, hygienic with respect to caller locals, with recursion/nesting guards, module-scoped
  name resolution, hover/completion/go-to-definition support and linter checks.
- Optimizer: constant folding for integer/boolean/char expressions in addition to branch,
  unreachable-statement and unused-local elimination.
- Async/await: `async fn` lowering with worker/wrapper functions, `Future<T>` handles,
  `.await` joins with move-out results, `block_on`, `sleep`/`yield_now`, automatic drop of
  unawaited tasks and result-drop callbacks in the thread-backed runtime.
- Standard library: `std::fs` (paths, metadata, directory walking, options, streams), JSON,
  marshaling, raw allocation, math, `std::net` TCP/UDP/resolve, plain HTTP/1.1 `std::http`
  client/server with redirect following, `std::crypto`, `std::regex`, `std::log`, `std::cli`,
  `std::async`, IO, env, time, process, thread and string extensions, all covered by
  leak-checked e2e tests.
- Incremental compilation and optimization: per-file TIR cache with source/config
  fingerprints, IR merge before codegen, dead-code elimination for unreferenced
  functions/types/globals/traits with `@volatile` / `@keep` roots, redundant-code
  elimination (unreachable statements, constant branches, unused pure locals), and a
  progress tree showing cache hits/misses.
- Docs: this book.

## Known limitations

1. Panics abort without unwinding, so destructors do not run for values live at the panic
   point; struct update syntax is not allowed on `Drop` types.
   Capturing closures capture by value (not by reference) and do not support capturing
   borrowed references with lifetime checking beyond their source scope.
2. `i128`/`u128` not supported by the MSVC backend; Iron-level optimization is limited to
   dead-code elimination, redundant-code elimination (unreachable statements, constant branch
   and expression folding, unused pure locals) and codegen fast paths; there is no Iron-level
   loop optimizer or inliner before the C compiler's LTO.
3. Incremental builds cache per-file IR and skip the checker when no inputs changed, but type
   checking is still whole-program whenever a source file changes. No package manager. The
   formatter is token-based rather than AST-based and does not reflow comments; LSP coverage
   includes diagnostics, completion, hover, signature help, navigation, rename, semantic
   tokens, full-document formatting, incremental sync, lint code actions and call hierarchy.
4. C interop lacks C macro invocation, direct header struct import, C++ interop, and generated
   C headers; variadic extern calls accept only Copy scalar/pointer extra arguments.
5. `Vec::get/first/last` and `HashMap::get` require `Copy` element/value types; by-value `for`
   requires `Copy` items.
6. Module paths apply to `mod name;` resolution; `use` paths resolve against declared modules.
7. `std` covers prelude, fs, io, env, time, process, thread, json, marshal, mem, math, async,
   crypto, regex, log, cli, net and http. It intentionally has no database module; use
   `extern "C"`/native library linking or source modules. `std::http` is plain HTTP/1.1 only
   (no TLS/HTTPS), networking sockets are blocking-style with optional timeouts/non-blocking
   mode and no event loop, async tasks run on OS threads rather than a cooperative reactor,
   and regex matching is backtracking with a step budget.
8. Named-parameter macros are expression-level and call-by-name; token-tree `macro_rules!`
   supports literal/group/metavariable matching, nested repetition (`$(...)*` / `$(...)+`
   with optional separators), and multiple rules but not item-position expansions, and
   token-tree expansion resolves template names at the call site without full hygiene.
   Attribute macros and user procedural/derive macros are unsupported; built-in `@derive`
   supports Debug, Clone, Default, PartialEq, Eq and Hash
   with the field-type limits documented in Section 2.16. Recursive expansion is rejected and
   nesting is capped at 8 active expansions. Built-in/prelude `std` modules have no source
   file, so Go to Definition is unavailable for them.
9. `std::mem::alloc/free` are raw unchecked operations: the compiler does not enforce
   lifetimes, bounds, initialization, or use-after-free/double-free safety for those pointers
   (invalid frees and leaks are only diagnosed in `--leak-check` builds). `unsafe { ... }` is
   a boundary marker and does not change checking.

## Roadmap

1. Unwinding destructors on panic (currently abort-on-panic by design).
2. Richer closure capture modes (by-reference captures) and cooperative async scheduling.
3. Richer C interop helpers (importing C headers, exported globals and additional type
   bridges).
4. Item-position macro expansion, user-defined derive/procedural macros and formatter/AST
   reflow refinements.
5. TLS/HTTPS support for `std::http`, non-blocking/event-driven networking conveniences and
   additional standard-library protocols.

---

*The Iron Book — end of document.*
