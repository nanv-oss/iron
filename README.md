<div align="center">
  <img src="./banner.png" width="500" alt="Iron programming language logo" />
</div>

**Iron** is a statically typed, Rust-inspired language that compiles through portable C to
native machine code. This repository contains the `ironc` compiler (written in Rust), a small C
runtime, a standard library written in Iron, a linter, a VS Code extension, examples, benchmarks
and end-to-end tests.

## Quick start

`hello.fe`:

```rust
fn main() {
    println!("Hello, Iron!");
}
```

```bash
cargo build --release -p ironc   # builds ironc and ironlint
ironc hello.fe --run             # compile C, run native binary
```

Requires Rust and a C compiler (MSVC on Windows, or `cc`/`clang`/`gcc` / `IRON_CC` elsewhere).

## Highlights

- **Language**: Rust-style `let`, `fn`, `struct`, `enum`, `impl`, traits, generics, `match`,
  `?`, modules, closures, `defer`, `class` sugar and hygienic expression macros.
- **Types**: `String`/`&str`, `Vec<T>`, `HashMap<K, V>`, arrays, slices, tuples, references,
  raw pointers, function pointers, `Option`/`Result`, `dyn Trait`, `any`.
- **Memory safety without a GC**: moves with per-place drop flags for conditional/partial
  moves, NLL-style field-precise borrow checking, checked reference lifetimes, deterministic
  drops, custom `Drop`, explicit `drop(value)` and `--leak-check` allocation verification.
- **Standard library**: streaming/recursive file APIs (`std::fs`), JSON (`std::json`),
  C-string and UTF-16 marshaling (`std::marshal`), IO, environment, time, processes and threads,
  plus extended `String`/`str` helpers.
- **C interop**: `extern "C"` declarations and exports, C type aliases, `c"..."` strings,
  variadic calls, `--emit-obj`, `--library static|shared` and native library linking.
- **Tooling**: `ironc` CLI with progress tree and per-file IR cache, dead-code and
  redundant-code elimination, `ironlint`, built-in test runner and a VS Code extension with
  diagnostics and IntelliSense.
- **Performance**: monomorphization and a C backend with release LTO; roughly at parity with
  equivalent C on the benchmark suite.

## Benchmarks

`benchmarks/run.ps1` compiles matched Iron and C programs with the same optimizer
(`cl /O2 /GL ... /link /LTCG`) and reports best-of-5 wall time. Latest run on Windows 11,
Intel i5-9600KF, MSVC 19.52 x64:

| benchmark | Iron (ms) | C (ms) | Iron/C |
| --- | ---: | ---: | ---: |
| fib (recursive) | 105.0 | 101.8 | 1.03 |
| loop_sum (200M iterations) | 103.2 | 88.7 | 1.16 |
| vec_sum (5M push + sum) | 70.1 | 69.4 | 1.01 |
| sieve (primes below 1M) | 48.6 | 46.8 | 1.04 |
| hashmap (1M get/insert) | 57.4 | 56.6 | 1.02 |
| string_build (2MB appends) | 45.5 | 46.6 | 0.98 |
| insertion_sort (10k) | 58.0 | 56.5 | 1.03 |

## Documentation

**[The Iron Book](IRONBOOK.md)** is the complete reference: language guide, ownership and drop
rules, C interoperability, standard library, compiler architecture, CLI and analyzer protocol,
limits and roadmap.

See also: **[The Iron Philosophy](philosphy.md)** for the design principles behind the
language and its source-first build model.
