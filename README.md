<div align="center">
  <img src="./banner.png" width="500" alt="Iron programming language logo" />
</div>

**Iron** is a statically typed, Rust-inspired general-purpose programming language that compiles
through portable C to native machine code. Its compiler is **`ironc`**, written in Rust.

Iron source files use the `.fe` extension. A project is compiled from a root file (`root.fe`),
which declares its module tree.

This repository contains the Iron compiler, a small C runtime (`ironrt`), a standard
library written in Iron, a linter (`ironlint`), a VS Code extension, examples, benchmarks and
an end-to-end test suite.

## Quick start

`hello.fe`:

```rust
fn main() {
    println!("Hello, Iron!");
}
```

```bash
cargo build --release -p ironc          # builds ironc and ironlint in target/release
ironc hello.fe --run                    # compile C, invoke MSVC/cc, run
```

Requirements: Rust and a C compiler (MSVC auto-detected on Windows; `cc`/`clang`/`gcc` or
`IRON_CC` elsewhere).

## Highlights

- **Front end**: Rust-style syntax — `let`/`let mut`, `fn`, `struct`, `enum`, `impl`, traits,
  generics, `match`, `?`, `mod`/`use`, closures (non-capturing), `defer` actions that run in
  LIFO order at function/closure exit, `class` sugar, and user-defined expression macros
  (`macro name(params) { body }`, called as `name!(args)`, hygienic with respect to caller
  locals).
- **Type system**: primitives, `String`/`&str`, `Vec<T>`, `HashMap<K, V>`, arrays, slices,
  tuples, references, raw pointers, function pointers, `Option`/`Result`, monomorphized
  generics, trait bounds, default methods and `dyn Trait` vtables, dynamic `any`.
- **Memory safety with no GC**: moves, lexical borrow checking, and **automatic destruction**
  (drop glue for strings, collections, structs, enums, tuples, arrays, `any`), custom
  `impl Drop` destructors, explicit `drop(value)` for deterministic release, immediate cleanup
  of discarded owning values and borrowed temporaries. A `--leak-check` build mode tracks
  allocations and verifies zero leaks in the test suite.
- **C interop**: C type aliases (`c_int`, ...),
  `c"..."` C string literals, `extern "C"` declarations including variadic `...` functions,
  `extern "C" fn` exports (`#[no_mangle]` only disables name mangling), `--emit-obj` to link Iron objects
  into C programs, `--library static|shared` to build static archives or shared libraries
  (with the runtime included; Windows shared builds also install the import library),
  `-l`/`-L` and `#[link("...")]` for native libraries.
- **Standard library**: prelude `Option`/`Result`, file system (`std::fs` with recursive
  directory operations, directory listing, and streaming `open`/`create`/append/read-write
  `Stream` handles), environment/process/threads/time, JSON parsing and serialization
  (`std::json`), C-string/UTF-16 marshaling (`std::marshal`), and extended `String`/`str`
  search, slicing, replacement, repeat, reverse and Unicode helpers.
- **Module search paths**: `-M` / `--module-path`, `IRON_PATH`, and an implicit `modules/`
  directory next to the root file, in addition to the declaring file's directory.
- **Incremental builds & optimization**: each source file's TIR is cached under
  `build/<mode>/.iron-cache/ir/` and reused by fingerprint; unchanged builds skip the checker
  entirely. Per-file IR is merged and optimized before C codegen with **dead-code
  elimination** (unreferenced functions, structs/enums, globals and trait tables, with
  `#[volatile]` / `#[keep]` roots) and **redundant-code elimination** (statements after
  terminators, constant `if`/`while` branches, constant integer/boolean/char expression
  folding, unused pure locals while preserving `volatile` locals).
- **Attributes**: `#[test]`, `#[link]`, `#[no_mangle]`, and
  `#[volatile]` / `#[keep]` to preserve otherwise unused functions, types, or local bindings.
- **Performance**: monomorphization, C backend with release LTO (`/O2 /GL /LTCG` or
  `-O3 -flto`), inlined fast paths for `Vec` growth, generated hashing/equality per key
  type, and IR optimization passes before codegen. Roughly at parity with equivalent C on
  the benchmark suite.
- **Tooling**: `ironc` CLI with a Zig-style progress tree and per-file cache hit/miss status
  (check, run, emit C/IR/object, leak check), `ironlint` static analysis (human and JSON
  output), a built-in test runner (`ironc test`), and a VS Code extension with syntax
  highlighting, live diagnostics, IntelliSense (hover, completion, signature help, Go to
  Definition via `F12`/`Ctrl+click`), snippets and build/run commands.

## Repository layout

```
Cargo.toml
compiler/
  src/
    lib.rs         library root (used by both binaries)
    main.rs        ironc CLI entry
    bin/ironlint.rs  linter CLI entry
    driver.rs      build orchestration, MSVC/cc invocation, CLI flags
    lexer.rs       source -> tokens
    parser.rs      tokens -> AST
    ast.rs         syntax tree
    module.rs      root-file module loading and search paths
    checker.rs     name/type/ownership analysis -> TIR
    tir.rs         typed, monomorphic IR
    ir.rs          per-file IR cache, unit merge, DCE and redundant-code elimination
    types.rs       semantic type representation
    codegen.rs     TIR -> C11/C17, drop glue, vtables, collection helpers
    analyzer.rs    persistent JSON-lines analyzer server for editors (analyze/complete/definition)
    intel.rs       semantic info model (hovers, bindings, calls, members, variants, defs)
    json.rs        minimal JSON parser/writer for the analyzer server
    linter.rs      AST linter + CLI
    diag.rs        diagnostics with source snippets
  tests/e2e.rs     end-to-end tests (compile, run, leak-check, lint, interop, analyzer)
runtime/
  include/ironrt.h runtime ABI
  src/             memory (with optional leak tracking), strings, I/O, any, platform, marshal, threads
std/
  prelude.fe       Option, Result and their methods
  fs.fe io.fe env.fe time.fe process.fe thread.fe json.fe marshal.fe
editors/vscode/    VS Code extension (IntelliSense, live diagnostics, grammar, snippets, commands)
examples/          25 runnable Iron programs
benchmarks/        matched Iron and C programs + run.ps1
tests/             pass/ and compile_fail/ sources, module-path sample, C interop caller
IRONBOOK.md        The Iron Book: complete language, ownership, interop, tooling and architecture docs
README.md          This overview
```

## Documentation

The complete documentation is **[The Iron Book](IRONBOOK.md)** — a single document covering:

- Getting started, project layout and module search paths
- The full language reference (syntax, types, strings, functions, structs/classes, enums and
  pattern matching, `Option`/`Result`/`?`, generics, traits and `dyn`, collections, control
  flow, `any`, attributes including `#[volatile]`/`#[keep]`)
- Ownership, memory safety, drop schedule and leak checking
- C interoperability (headers, C types, `c"..."`, variadic extern declarations, exports,
  `--emit-obj`, `--library static|shared`, native library linking)
- Standard library
- Tooling: `ironc` CLI progress tree and cache artifacts, the analyzer server protocol,
  `ironlint`, test runner, benchmarks and the VS Code extension
- Compiler architecture (per-file IR cache, IR merge, dead-code and redundant-code
  elimination), status, limits and roadmap

## Memory safety and ownership

Iron has no garbage collector. Owning values (`String`, `Vec`, `HashMap`, `any`, and aggregates
containing them) are **moved** rather than copied, and are dropped deterministically:

```rust
fn consume(s: String) -> usize {
    s.len()
}   // s is dropped here

fn main() {
    let text = String::from("hello");
    let n = consume(text);      // text is moved
    // println!("{}", text);    // error: use of moved value `text`

    let mut items: Vec<String> = Vec::new();
    items.push(String::from("a"));
    items.push(String::from("b"));
    for item in &items {        // borrowed iteration gives &String
        println!("{}", item);
    }
    let mut map: HashMap<String, i32> = HashMap::new();
    map.insert(String::from("key"), 42);
    println!("{}", map.get(String::from("key")).unwrap());
}   // items, map, map keys and values are all dropped here
```

The checker rejects use-after-move, moves while borrowed, conflicting borrows, and moving owned
values out of fields or references. Moved-from locals are zeroed after the consuming statement
and skipped by automatic drops; every lexical scope, loop iteration, `return`, `break`,
`continue` and match arm emits drops in reverse declaration order. `defer { ... }` /
`defer expr;` actions run in LIFO order at function or closure exit (including returns) before
automatic drops. Custom destructors use `impl Drop for T { fn drop(&mut self) { ... } }`
(run before fields are dropped), and `drop(value)` / `std::mem::drop(value)` destroys a value
immediately for deterministic
resource release. Discarded owning results and borrowed temporaries are freed automatically.
See [The Iron Book](IRONBOOK.md#3-ownership-memory-safety-and-leak-checking) for the exact
rules and current limits (lexical borrows, no panic unwinding, NLL/lifetimes not implemented).

### Leak checking

```bash
ironc root.fe --run --leak-check
```

With `--leak-check` the runtime records every allocation, detects double/invalid frees, and
reports live allocations at process exit (`IRON_LEAK_VERBOSE=1` prints a pass message). The
end-to-end suite includes leak-check tests covering strings, nested collections, enums with
owned payloads, loops, reassignment, formatting temporaries, discarded owning values,
temporary references and custom `Drop` impls; all examples pass cleanly.

## C interop

```rust
extern "C" {
    fn abs(value: c_int) -> c_int;
    fn puts(message: *const c_char) -> c_int;
    fn strlen(text: *const c_char) -> c_size_t;
}

extern "C" fn iron_add(a: c_int, b: c_int) -> c_int {
    a + b
}

extern "C" fn iron_square(n: c_longlong) -> c_longlong {
    n * n
}

fn main() {
    unsafe { puts(c"Hello from Iron"); }
    println!("{}", unsafe { abs(-7) });
    println!("{}", iron_add(2, 3));
}
```

- C headers cannot be included from Iron source; declare the C functions and types you need
  with `extern "C"` blocks and the `c_*` aliases below. The generated C includes the runtime
  and standard C headers it needs automatically.
- Use `c_int`, `c_char`, `c_longlong`, `c_size_t`, `*const c_char`, `*mut c_void`, ... to declare
  C functions and callbacks.
- `c"..."` is a NUL-terminated `*const c_char`; `"..."` is a borrowed `&str` (not NUL-terminated).
- `extern "C" fn` exports a function with its source name and external linkage.
  `#[no_mangle]` only disables C name mangling; it does not export the function.
- Variadic C declarations: `extern "C" { fn printf(format: *const c_char, ...) -> c_int; }`.
  Extra arguments must be `Copy` scalars or pointers; pass `c"..."` for C strings.
- Build a linkable object for C callers: `ironc examples/c_export.fe --emit-obj -o iron_export.obj`
  (see `tests/c_interop/caller.c`). Link `runtime/src/*.c` too if the object uses runtime
  helpers.
- Build a self-contained library with `--library static` or `--library shared`:

  ```bash
  ironc mathlib.fe --library static   # Unix: libmathlib.a;  Windows: mathlib.lib
  ironc mathlib.fe --library shared   # Unix: libmathlib.so; Windows: mathlib.dll (+ mathlib.lib)
  ```

  The runtime is compiled into the library, exported `extern "C" fn` functions are kept by
  dead-code elimination, and Windows shared builds install a matching import `.lib` next to
  the DLL.
- Link native libraries with `-l name`, `-L dir` or `#[link("name")]`.

See [The Iron Book](IRONBOOK.md#4-c-interoperability) for details and limitations (no C macros,
direct header struct import, or generated C headers yet).

## Module search paths

```bash
ironc app/root.fe --module-path shared --module-path vendor/lib --run
```

`mod name;` searches the declaring module's directory first, then each `--module-path` / `-M`
directory, then `IRON_PATH`, then a `modules/` directory next to the root file. In every
directory both `name.fe` and `name/mod.fe` are tried. Local files always win over search paths.
Missing-module errors list every path that was searched. See [The Iron Book](IRONBOOK.md#21-source-files-modules-and-search-paths).

---

## Linter

`ironlint` ships with the compiler and needs no C toolchain:

```bash
ironlint examples                    # human-readable
ironlint --json src/root.fe          # machine-readable output for tooling
ironlint --deny unused_variable src/ # promote a lint to an error (exit 1)
```

Lints: `unused_variable`, `unused_mut`, `unused_import`, `unused_function`, `unreachable_code`,
`non_snake_case`, `non_camel_case_types`, `non_upper_case_globals`. Findings include file, line
and column, with `--deny`/`--allow` per lint. Full reference in [The Iron Book](IRONBOOK.md#63-ironlint).

## VS Code extension

`editors/vscode/` contains a dependency-free extension (`iron-language`) backed by a
persistent analyzer process (`ironc --analyze-server`):

- **IntelliSense**:
  - Hover shows inferred types for variables, parameters and pattern bindings, field types,
    and full signatures for functions, methods, trait methods, built-ins and user-defined
    macros.
  - Completion lists locals/parameters in scope with their types, project items (including
    user-defined macros as `name!`), keywords, built-in types and macros; after `.` it lists
    fields and methods of the receiver's inferred type; after `::` it lists enum variants and
    module items.
  - Signature help inside calls tracks the active parameter and shows parameter names/types
    and return types (free functions, methods, trait objects, built-ins).
  - Go to Definition (`F12` / `Ctrl+click`) jumps to declarations for locals, parameters,
    fields, functions, methods, types, enum variants, constants, modules, imports, user macros
    and declaration identifiers, across files and inline modules.
- **Near-inline diagnostics**: errors and warnings from the compiler (type/ownership errors)
  and linter update 80 ms after typing stops, immediately on open/save, across open `.fe` files
  (unsaved buffers are analyzed in memory). A status bar item shows error/warning counts.
- **Syntax highlighting** for `.fe` (keywords, types, functions, macro definitions/calls,
  attributes, strings, C strings, chars/lifetimes, numbers, comments, operators).
- **Commands**: **Iron: Analyze File**, **Iron: Restart Analyzer Server**, **Iron: Check
  Program**, **Iron: Build (release)**, **Iron: Build and Run**, run in an "Iron" terminal
  using the nearest `root.fe`.
- **Snippets** for `main`, `fn`, `struct`, `enum`, `impl`, `match`, `for`, `class`, `extern`,
  tests and more; bracket/comment/indentation configuration.

Try it with `F5` from `editors/vscode` ("Run Extension"), or package with
`npx @vscode/vsce package` and install the VSIX. Settings: `iron.compilerPath` (also starts
the analyzer server), `iron.modulePaths`, `iron.lintOnOpen`, `iron.lintOnSave`,
`iron.lintOnType`, `iron.lintDelay` (default 80 ms), `iron.buildArgs`. See
[The Iron Book](IRONBOOK.md#66-vs-code-extension).

## CLI summary

```
ironc <root.fe> [OPTIONS]
ironc test <root.fe>
```

| Option | Description |
| --- | --- |
| `-o, --output <PATH>` | Output executable (or object with `--emit-obj`) |
| `--check` | Validate without generating C or linking |
| `--run` | Build and run; propagate exit code |
| `--release` / `--debug` | Optimized (`/O2 /GL /LTCG`, `-O3 -flto`) or debug build |
| `--emit-c`, `--emit-ir`, `--emit-obj` | Keep generated C, write typed IR, emit relocatable object |
| `--library <KIND>` | Build a `static` archive or `shared` library (no `main`; runtime included) |
| `--leak-check` | Runtime allocation tracking, leak/double-free report |
| `-M, --module-path <DIR>` | Add module search directory (repeatable) |
| `-l, --link-lib <NAME>`, `-L, --link-path <DIR>` | Native link inputs |
| `--clean`, `--verbose`, `--version`, `--help` | Housekeeping (`--verbose` adds build metadata) |

Builds print a tree showing runtime compilation, module resolution, per-file `cache hit` /
`cache miss` status, code generation, native compilation and installation. Artifacts go under
`build/<debug|release>/{.iron-cache/ir,generated,objects}/`; per-file IR units are cached in
`.iron-cache/ir/` and fingerprinted through `.iron-cache/manifest.txt`. See
[The Iron Book](IRONBOOK.md#6-tooling) for the full reference.

## Benchmarks

`benchmarks/run.ps1` compiles matched Iron and C implementations with the same optimizer
(`cl /O2 /GL ... /link /LTCG` on this machine) and reports best-of-5 wall time. Latest run on
Windows 11, Intel i5-9600KF, MSVC 19.52 x64:

| benchmark | Iron (ms) | C (ms) | Iron/C |
| --- | ---: | ---: | ---: |
| fib (recursive) | 105.0 | 101.8 | 1.03 |
| loop_sum (200M iterations) | 103.2 | 88.7 | 1.16 |
| vec_sum (5M push + sum) | 70.1 | 69.4 | 1.01 |
| sieve (primes below 1M) | 48.6 | 46.8 | 1.04 |
| hashmap (1M get/insert) | 57.4 | 56.6 | 1.02 |
| string_build (2MB appends) | 45.5 | 46.6 | 0.98 |
| insertion_sort (10k) | 58.0 | 56.5 | 1.03 |

Iron shares the optimizer with C, so most benchmarks sit within a few percent. The remaining
gaps come from bounds-checked `Vec` indexing (insertion sort) and small codegen differences in
tight integer loops. `vec_sum` gained its parity from an inlined capacity-check fast path in
generated `Vec::push`. Compiler check throughput: `ironc --check` on the multi-module example
takes about 49 ms per process invocation (release). Numbers are indicative single-machine
measurements, not a statistical benchmark.

## Tests

```bash
cargo test -p ironc
```

- Unit tests: lexer, parser, module loader, linter rules, IR split/merge, cache roundtrip,
  dead-code elimination, `#[volatile]` preservation, redundant-code elimination and constant
  folding.
- End-to-end tests: write Iron projects to temp dirs, compile, execute, and assert output;
  include leak-check, module paths, C interop (including variadic calls and static/shared
  library builds), closures, `dyn` traits, `any`, classes, `HashMap`, threads, std filesystem,
  user-defined macros (including hygiene), test runner, analyzer diagnostics/IntelliSense/Go to
  Definition and compile-fail cases (use after move, borrow conflicts, missing trait bounds,
  non-exhaustive match, private imports, macro arity and recursion errors).

The language's own test runner:

```rust
#[test]
fn addition_works() {
    assert_eq!(2 + 2, 4);
}
```

```bash
ironc test tests.fe
```

## Continuous integration

`.github/workflows/ci.yml` runs on pushes to `master`/`main` and `v*` tags, pull requests and
manual dispatches:

- **Linux**: release build, unit tests, `ironlint examples`, and an
  `ironc-linux-x86_64.tar.gz` artifact containing `ironc`, `ironlint`, the runtime sources
  and docs.
- **Windows**: release build, the full test suite, benchmarks (printed to the workflow step
  summary), `ironc-windows-x86_64.zip`, the packaged VS Code extension
  (`iron-language-vsix`), and the benchmark results (`benchmark-results`) as artifacts.
- Pushing a tag matching `v*` publishes a GitHub Release containing both platform archives,
  the VSIX and the benchmark results; re-running the workflow on an existing tag updates its
  assets.

## Current limits

See [The Iron Book](IRONBOOK.md#8-project-status-limits-and-roadmap)
for the complete list. The headline items: panics abort without unwinding (no destructor
unwinding), no capturing closures, no async/await, lexical (non-NLL) borrow checking, no
token-tree/derive/attribute macros (user-defined expression macros are supported; see
[The Iron Book](IRONBOOK.md#217-user-defined-macros)), no package manager/formatter/LSP, and
no generated C headers for exported APIs.
