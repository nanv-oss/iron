<div align="center">
  <img src="./banner.png" width="500" alt="Iron programming language logo" />
</div>

**Iron** is a statically typed, Rust-inspired language that compiles through portable C to
native machine code. It uses a source-first build model: the `ironc` compiler (written in
Rust), small C runtime, standard library, examples and tools are all built and tested together
from source.

This repository contains the compiler, runtime, standard library, linter, formatter, LSP
adapter, VS Code extension, examples, benchmarks and end-to-end tests.

## Install from release

Linux (x86_64):

```bash
curl -fsSL https://raw.githubusercontent.com/nanv-oss/iron/master/ironup.sh | bash
```

Windows (PowerShell):

```powershell
Invoke-WebRequest -UseBasicParsing https://raw.githubusercontent.com/nanv-oss/iron/master/ironup.ps1 | Select-Object -ExpandProperty Content | Invoke-Expression
```

`ironup` shows a menu to install/update or uninstall Iron and Ferrite. Installing or updating
lets you choose the latest stable release or the latest prerelease, then installs `ironc`,
`ironlint`, `ironfmt`, `ironlsp` and `ferrite` into `~/.iron/bin` on Linux or
`%LOCALAPPDATA%\Programs\Iron\bin` on Windows and adds that directory to `PATH`. The Iron
runtime is installed alongside it under `runtime/`. Set `IRON_INSTALL_DIR` to choose a
different install prefix or `IRON_VERSION` to install a specific release tag.

## Quick start

`hello.fe`:

```rust
fn main() {
    println!("Hello, Iron!");
}
```

```bash
cargo build --release --locked -p ironc   # builds ironc, ironlint, ironfmt and ironlsp
ironc hello.fe --run                      # compile C, run native binary
```

Requires Rust and a C compiler (MSVC on Windows, or `cc` / `clang` / `gcc`; set `IRON_CC` to
override compiler discovery).

## Highlights

- **Language**: Rust-inspired `let`/`mut`, `fn`, `struct`, `enum`, `extend ... with ...`, traits,
  generics, `when`, `?`, modules, capturing `fn` closures, `@` attributes and
  `@derive(Debug, Clone, Default, PartialEq, Eq, Hash)`, `defer`, `class` sugar, hygienic
  named-parameter macros and token-tree `macro_rules!` pattern macros.
- **Types**: `String`/`&str`, `Vec<T>`, `HashMap<K, V>`, arrays, slices, tuples, references,
  raw pointers, function pointers, `Option`/`Result`, `dyn Trait`, `any`.
- **Memory safety without a GC**: moves with per-place drop flags for conditional and partial
  moves, NLL-style field-precise borrow checking, origin-based reference and slice lifetimes
  (including returned local/temporary slice rejection), deterministic drops, custom `Drop`,
  explicit `drop(value)` and `--leak-check` allocation verification. Raw `std::mem::alloc` /
  `free` are available as explicitly unchecked low-level escape hatches.
- **Standard library**: written in Iron over thin C interop — filesystem, paths and streams
  (`std::fs`), JSON, marshaling, raw allocation, math, networking (`std::net`), HTTP/1.1
  client/server (`std::http`), crypto (`std::crypto`), regex (`std::regex`), logging
  (`std::log`), CLI parsing (`std::cli`), thread-backed async/await (`std::async`), plus IO,
  environment, time, processes, threads and extended `String`/`str` helpers. See
  **[The Iron Book](IRONBOOK.md#5-standard-library)** for the complete API reference.
- **C interop**: `extern "C"` declarations and exports, C type aliases, `c"..."` strings,
  variadic calls, `@impl("file.c")` attached C source compilation/linking, `--emit-obj`,
  `--library static|shared` and native library linking.
- **Tooling**: `ironc` CLI with progress tree and per-file IR cache, dead-code and
  redundant-code elimination, `ironlint`, `ironfmt` formatter, `ironlsp` standard LSP adapter
  (also `ironc --lsp`), built-in test runner and a VS Code extension with diagnostics,
  IntelliSense, outline/workspace symbols, references, rename, semantic highlighting and
  formatting.
- **Performance**: monomorphization and a C backend with release LTO; roughly at parity with
  equivalent C on the benchmark suite.

## Benchmarks

`benchmarks/run.ps1` compiles matched Iron and C programs with the same optimizer
(`cl /O2 /GL ... /link /LTCG`) and reports best-of-5 wall time. Latest run on Windows 11,
Intel i5-9600KF, MSVC 19.52 x64:

| benchmark | Iron (ms) | C (ms) | Iron/C |
| --- | ---: | ---: | ---: |
| fib (recursive) | 81.7 | 86.9 | 0.94 |
| loop_sum (200M iterations) | 58.4 | 64.8 | 0.90 |
| vec_sum (5M push + sum) | 55.2 | 54.8 | 1.01 |
| sieve (primes below 1M) | 33.3 | 33.0 | 1.01 |
| hashmap (1M get/insert) | 34.2 | 39.6 | 0.86 |
| string_build (2MB appends) | 31.1 | 31.4 | 0.99 |
| insertion_sort (10k) | 42.9 | 42.5 | 1.01 |

## Documentation

**[The Iron Book](IRONBOOK.md)** is the complete reference: language guide, ownership and drop
rules, C interoperability, standard library, compiler architecture, CLI and analyzer protocol,
limits and roadmap. **[CONTRIBUTING.md](CONTRIBUTING.md)** covers the project layout, build and
test commands, code style and contribution workflow. The VS Code extension has its own
**[README](editors/vscode/README.md)**.
