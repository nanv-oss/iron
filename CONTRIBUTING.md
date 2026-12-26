# Contributing to Iron

Iron is a source-first language: the compiler, runtime, standard library, examples and tools
are all built and tested together from source. Contributions should keep that model intact,
keep `ironc`/`ironlint` diagnostics and `ironfmt`/`ironlsp` output honest, and update tests and documentation alongside
behavior changes.

## Where everything is

| Path | What lives there |
| --- | --- |
| `compiler/src/` | The `ironc` library and binaries. |
| `compiler/src/lexer.rs`, `token.rs` | Hand-written lexer, spans, token definitions. |
| `compiler/src/parser.rs`, `ast.rs` | Recursive-descent/Pratt parser and AST. |
| `compiler/src/module.rs` | Root-file module resolver, search paths, in-memory overrides and the embedded `STD_SOURCES` list. |
| `compiler/src/types.rs` | Semantic types (`Ty`), `Copy`/drop predicates, type formatting. |
| `compiler/src/checker.rs` | Declarations/imports, type resolution, monomorphization, body checking, moves/drop flags, NLL-style loans, reference/slice origins and lifetimes, TIR lowering and semantic info. |
| `compiler/src/tir.rs` | Typed IR definitions, including ownership/drop and pattern-matching metadata. |
| `compiler/src/ir.rs` | Per-file TIR serialization (`CACHE_MAGIC`), cache merge, dead/redundant-code optimization. |
| `compiler/src/codegen.rs` | C backend: types, drop glue, vtables, collection helpers, `main`/test wrappers and runtime glue. |
| `compiler/src/intel.rs` | Built-in type/member metadata used by hover, completion and signature help. |
| `compiler/src/analyzer.rs`, `json.rs` | Persistent JSON-lines analyzer server (model, completion, references, rename, semantic tokens, formatting) and its minimal JSON codec. |
| `compiler/src/lsp.rs` | Standard LSP JSON-RPC adapter over the analyzer/formatter engine. |
| `compiler/src/formatter.rs` | Token-based source formatter shared by `ironfmt`, analyzer `format` and LSP formatting. |
| `compiler/src/linter.rs` | AST linter rules, JSON output and the `ironlint` CLI. |
| `compiler/src/driver.rs` | `ironc` CLI, build cache fingerprints, C toolchain invocation and output handling. |
| `compiler/src/diag.rs` | User-facing `Diagnostic` type and rendering. |
| `compiler/src/main.rs`, `bin/ironlint.rs`, `bin/ironfmt.rs`, `bin/ironlsp.rs` | Thin binary entry points for `ironc`, `ironlint`, `ironfmt` and `ironlsp`. |
| `compiler/tests/e2e.rs` | End-to-end tests that compile Iron through C to native binaries, plus analyzer/linter/CLI coverage. |
| `tests/` | Focused fixture projects (`pass/`, `compile_fail/`, `module_path/`, `c_interop/`) for borrow checks, modules and C interop. |
| `runtime/include/ironrt.h` | Runtime C declarations shared by runtime sources and generated C. |
| `runtime/src/` | Thin native runtime primitives: allocation and leak tracking (`memory.c`), strings/formatting (`strings.c`), IO (`io.c`), panics (`panic.c`), tagged `any` values (`any.c`), Win32/POSIX platform services (`platform.c`), async tasks (`async.c`), crypto primitives (`crypto.c`), regex engine (`regex.c`), logger globals (`log.c`) and sockets (`net.c`). |
| `std/*.fe` | Standard library sources embedded into the compiler: prelude, fs, io, env, time, process, thread, json, marshal, mem, math, async, crypto, regex, log, cli, net and http. |
| `examples/` | Runnable Iron example programs. |
| `benchmarks/` | Matched Iron and C benchmark programs plus `run.ps1`. |
| `editors/vscode/` | Dependency-free VS Code extension: `extension.js`, TextMate grammar, snippets and language configuration. |
| `.github/workflows/ci.yml` | CI build, test, lint, benchmark, VSIX packaging and release jobs. |
| `IRONBOOK.md` | Authoritative language, runtime, standard library, tooling and architecture reference. |
| `README.md` | Project overview, quick start, highlights, benchmarks and doc links. |
| `philosphy.md` | Design philosophy and source-first build rationale (the file name is kept for existing links). |
| `CONTRIBUTING.md` | This guide. |

`compiler/src/module.rs` embeds every `std/*.fe` file at compile time through `STD_SOURCES`.
There is no separate runtime library archive: the runtime and standard library are compiled
into each program for its target and configuration.

## Build and test

### Requirements

- Rust stable and Cargo.
- A C compiler: MSVC on Windows (auto-detected through `vswhere`), or `cc` / `clang` / `gcc`
  elsewhere. Set `IRON_CC` to override compiler discovery.
- Optional environment overrides: `IRON_AR` (static-library archiver), `IRON_RUNTIME` (custom
  runtime directory), `IRON_PATH` (module search paths), `IRON_LEAK_VERBOSE=1` (print successful
  leak-check runs).

### Commands

```bash
# Build ironc, ironlint, ironfmt and ironlsp
cargo build --release --locked -p ironc

# Full test suite (unit + end-to-end)
cargo test --locked

# Fast compiler unit tests only
cargo test --locked -p ironc --lib

# Lint all examples
cargo run --release --locked --bin ironlint -- examples
# or: target/release/ironlint examples

# List lint rule codes
cargo run --release --locked --bin ironlint -- --list

# Format Iron sources (check-only or rewrite)
cargo run --release --locked --bin ironfmt -- --check path/to/root.fe
cargo run --release --locked --bin ironfmt -- path/to/root.fe

# Benchmarks (Windows/MSVC; see benchmarks/run.ps1)
powershell -ExecutionPolicy Bypass -File benchmarks/run.ps1
```

`ironlsp` (or `ironc --lsp`) is built by `cargo build --release --locked -p ironc` and speaks
standard LSP JSON-RPC on stdin/stdout; the existing `ironc --analyze-server` protocol remains
available for editor-specific integrations.

The e2e tests skip native compile/run cases when no C compiler is available; on CI both Linux
and Windows have toolchains. Compiler unit tests cover parser/checker/IR/linter/analyzer
behavior without invoking a C compiler.

### VS Code extension checks

The extension has no npm runtime dependencies—only `vscode` and Node built-ins
(`child_process`, `path`, `fs`). When Node is available:

```bash
node --check editors/vscode/extension.js
cd editors/vscode && npm run lint
npx --yes @vscode/vsce@4.1.1 package --allow-missing-repository
```

Always validate JSON files after editing them (`package.json`, `language-configuration.json`,
`snippets/iron.json`, `syntaxes/iron.tmLanguage.json`). The CI packages the extension on the
Windows job.

## Code style

### Rust compiler and tooling

- Use `cargo fmt` and keep code idiomatic and warning-free.
- Prefer returning `Result<_, Diagnostic>` for source/compiler-facing failures rather than
  panicking on user input. Use `Diagnostic::error`/`bare` with spans so errors render useful
  source context.
- Keep compiler stages separated: parse to AST, resolve/check/instantiate in `checker.rs`, lower
  to `tir.rs`, serialize/optimize in `ir.rs`, emit C in `codegen.rs`, and invoke the C compiler
  from `driver.rs`.
- Preserve deterministic behavior where it matters for diagnostics, semantic info, drop order
  and generated code. Do not silently change ownership, drop-flag, lifetime or ABI semantics in
  a refactor.
- Add focused unit tests for parser/checker/IR/linter helpers and e2e tests for anything that
  must run as a native program or changes the CLI/analyzer protocol.
- Keep `CACHE_MAGIC` in `compiler/src/ir.rs` current when changing TIR/IR serialization; stale
  caches must be rejected rather than misread.
- Avoid adding dependencies casually. The compiler deliberately has a small dependency set.

### Iron standard library, examples and benchmarks

- Four-space indentation. Follow Iron naming conventions: `snake_case` for functions,
  methods, variables, fields, modules and macros; `CamelCase` for types, traits, variants and
  generic parameters; `SCREAMING_SNAKE_CASE` for constants and extern statics.
- Prefer `Result`/`Option` with `?` over sentinel values; keep public APIs documented and
  intentional (`pub` only where needed). Avoid unnecessary `mut` and keep ownership clear.
- Use owning types (`String`, `Vec`, `HashMap`, custom `Drop`) for ordinary resources. Access
  resources through `Drop` or explicit `close`/`free` methods as appropriate.
- Put standard-library logic in `std/*.fe`; add small `extern "C"` declarations only where an
  OS/allocator primitive is required. `std::mem::alloc`/`free` are intentionally unchecked raw
  operations—document their caller-managed contract and do not claim compiler-enforced safety.
- `unsafe { ... }` is a boundary marker for foreign/raw-pointer code; it does not relax
  checking. Keep such blocks small and auditable.
- Add or update e2e tests for new std modules/APIs, especially ownership, drop and
  `--leak-check` behavior.

### C runtime

- Use portable C11/C17 with explicit `_WIN32` and POSIX paths; keep generated C and runtime C
  compatible with MSVC, gcc and clang.
- The runtime should contain thin primitives, not high-level library policy. Prefer implementing
  standard-library behavior in Iron and exposing only minimal helpers here.
- Use `iron_alloc`, `iron_realloc` and `iron_free` for tracked allocations; keep
  `runtime/include/ironrt.h` synchronized with runtime definitions and generated prototypes.
- Preserve the `IRON_TRACK_ALLOC` leak-check paths and their diagnostics (including
  allocated/freed counts and invalid/double-free detection). Normal builds should keep the
  no-header fast path.
- Avoid undefined behavior, compiler-specific extensions and leaks; test both Windows and Linux
  behavior when touching platform code.

### VS Code extension

- Keep `extension.js` dependency-free CommonJS and compatible with the declared VS Code engine.
- Preserve the analyzer JSON-lines protocol and keep request fields (`root`, `file`, `text`,
  `line`, `column`, `overrides`, `modulePaths`) in sync with `compiler/src/analyzer.rs`.
- Preserve server completion ordering, guard asynchronous process events across restarts, and
  clean up pending requests/timeouts.
- Update the TextMate grammar and snippets when syntax or common forms change, and document
  user-facing behavior in `editors/vscode/README.md` and `IRONBOOK.md`.
- Validate JSON and run `node --check` when Node is installed.

### Documentation

- `IRONBOOK.md` is the authoritative reference: update it for language semantics, ownership/
  borrow/lifetime rules, standard library, CLI options, analyzer protocol, linter rules and
  compiler architecture changes.
- Keep `README.md` and `editors/vscode/README.md` concise and consistent with the book.
- Update `philosphy.md` when a design principle or honest limitation changes. Keep its existing
  filename so links do not break.
- Document checked guarantees and unchecked boundaries precisely. Distinguish compiler-enforced
  lifetime/ownership safety from `std::mem` raw allocation, `unsafe` markers and leak-check-only
  diagnostics.

## Common change workflows

### Language or ownership/lifetime changes

1. Update lexer/parser/AST if syntax changes.
2. Update `types.rs`/`checker.rs` (and `intel.rs` for built-ins/tooling) for type, move, loan,
   origin, lifetime or drop rules.
3. If TIR shape changes, update `tir.rs`, `ir.rs` (including `CACHE_MAGIC`), optimizer passes
   and `codegen.rs`; check drop flags and cleanup on every scope exit path.
4. Add parser/checker unit tests and e2e compile-fail or compile-run/leak-check tests.
5. Update `IRONBOOK.md` (especially Chapter 3), `README.md` highlights and `philosphy.md` if the
   safety model or limits changed.

### Adding or changing a standard-library module

1. Add/edit `std/<name>.fe`.
2. Register it in `STD_SOURCES` in `compiler/src/module.rs` (standard library sources are
   embedded at compiler build time; `std` is a reserved module name).
3. Add any thin runtime primitive to `runtime/src/` and `runtime/include/ironrt.h`, and wrap it
   from Iron with `extern "C"`.
4. Add e2e tests, including leak-check coverage for owned resources.
5. Update the module table and notes in `IRONBOOK.md`, plus docs/README where relevant.

### Syntax or keyword changes

1. Update `token.rs`, `lexer.rs`, `parser.rs` and any affected AST lowering, including targeted
   diagnostics for removed forms (for example `match` -> `when`, `impl` -> `extend`).
2. Migrate `std/*.fe`, `examples/`, `benchmarks/iron/`, test fixtures and inline e2e source
   strings; add parser/lexer tests for new syntax and legacy diagnostics.
3. Update analyzer keyword/completion lists, linter assumptions, VS Code grammar and snippets.
4. Update `IRONBOOK.md` (grammar reference and syntax-changes table) and sweep every markdown
   code block for stale syntax.

### Analyzer, LSP, formatter, linter or VS Code changes

- **Analyzer**: update `analyzer.rs`/`intel.rs` and `editors/vscode/extension.js` together,
  keep the protocol documented in `IRONBOOK.md` section 6.2, and add analyzer e2e tests.
- **LSP**: keep `lsp.rs` capabilities/handlers in sync with analyzer methods and formatter
  behavior; add protocol-level e2e tests for initialize/diagnostics/requests/shutdown.
- **Formatter**: update `formatter.rs` and `ironfmt` tests; keep the formatter idempotent and
  preserve comments/strings/macro token trees. It is shared by analyzer `format` and LSP.
- **Linter**: add/adjust rules in `linter.rs`, keep CLI `--list` output accurate, add unit/e2e
  tests, and update the rule table in `IRONBOOK.md`.
- **VS Code**: update grammar/snippets/package configuration and both extension docs; keep
  analyzer requests compatible with older/newer `ironc` payload fields. Register providers for
  new analyzer features (references, rename, semantic tokens, formatting) as they are added.

### Runtime or C interop changes

- Keep project/runtime inputs source-first; do not introduce precompiled project libraries.
- Update `ironrt.h`, runtime C, Iron wrappers and e2e/c_interop coverage together.
- Verify `--emit-obj`, `--library static|shared` and C interop tests when changing exports,
  linking or runtime layout.

## Pull request checklist

- [ ] `cargo test --locked` passes (unit + e2e; e2e requires a C compiler).
- [ ] `cargo build --release --locked -p ironc` succeeds.
- [ ] `ironlint examples` reports no issues.
- [ ] New/changed language or std behavior has unit and/or e2e and leak-check coverage.
- [ ] Analyzer/linter/VS Code changes keep protocol, grammar, snippets and docs synchronized.
- [ ] Changed TIR/IR serialization bumps `CACHE_MAGIC` and existing cache tests pass.
- [ ] VS Code JSON validates; `node --check editors/vscode/extension.js` passes when Node is
  available.
- [ ] Documentation (`IRONBOOK.md`, `README.md`, `editors/vscode/README.md`, `philosphy.md` as
  applicable) is updated.
- [ ] `git diff --check` is clean and no generated artifacts (`target/`, `build/`, `dist/`,
  `benchmarks/out/`, generated C/objects/libraries) are committed unless intentionally part of
  the change.
- [ ] Commits use concise imperative subjects and group related changes together.

## Safety boundaries to preserve

- Ordinary owning values are moved/dropped deterministically with per-place drop flags; partial
  and conditional moves follow the rules in `IRONBOOK.md` Chapter 3.
- Borrow checking is NLL-style and field-precise; reference/slice origins and lifetimes are
  boundary-checked and propagated through locals, temporaries and calls (including rejecting
  returns of local/temporary slices). Do not weaken these checks incidentally.
- `std::mem::alloc`/`free` are unchecked raw allocation wrappers: no automatic drop, bounds,
  initialization or use-after-free/double-free checking outside `--leak-check`. Do not document
  or implement guarantees that contradict this.
- `unsafe { ... }` currently marks a boundary but does not change checking.
- Panics abort without unwinding, so destructors do not run for values live at a panic.
- `std::mem::drop`/`drop(value)` is explicit destruction of an owned value, distinct from
  `std::mem::free` on a raw pointer.
