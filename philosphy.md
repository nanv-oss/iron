# The Iron Philosophy

Iron exists to make systems programming feel direct again.

It should be **fast**, **safe**, and **quiet**: fast enough that you reach for it when
performance matters, safe enough that ordinary mistakes are caught before they become
mysterious crashes, and quiet enough that the language gets out of your way when you already
know what you are doing.

But under those three ideas there is one structural rule that shapes almost everything else:

> **Never ship precompiled libraries with a project. When you build, compile everything for
> that build and that target.**

This is not a packaging footnote. It is the core design commitment. It determines how Iron
programs are organized, how the standard library is delivered, how the runtime is built, how
optimization works, how safety checks stay consistent, and why cross-boundary code can be tuned
for the machine and platform in front of it.

Precompiled *binaries* still exist. You will ship an executable, a static archive, or a shared
library when you distribute software. That is the product. The rule is about the **inputs to a
build**: the libraries, runtime, and project components you develop against are source that is
compiled as part of your build, not opaque binaries handed to the linker.

---

## 1. The central rule: libraries are source, not artifacts

A project is a source graph. A build is a transformation from that graph into native code for a
specific target and configuration.

When you build an Iron project:

- Every Iron module in the project is compiled together.
- The standard library is compiled from its source as part of the program.
- The runtime is compiled from its C sources as part of the program.
- Project dependencies are compiled from source into the same build.
- Optimization, target settings, ABI conventions, debug information, and safety instrumentation
  apply consistently across all of those pieces.
- The final executable or library is produced from those freshly compiled pieces.

No `vendor/libfoo.a`, `libbar.so`, `foo.lib`, `bar.dll`, or precompiled Iron package is treated
as a normal project input. Libraries travel as source, declarations, and build metadata. The
build produces object files and link outputs as disposable or distributable results; those
results are not copied back into the source graph as dependencies.

This is a strong rule, and it is intentional.

### What this does not mean

The rule is about project libraries, not about pretending compiled tools do not exist.

- **Shipping a program as a binary is fine.** Users of an application usually receive an
  executable or library built for their platform. That is a precompiled *output*, and it is the
  normal way software is delivered.
- **The compiler and OS libraries are allowed to be precompiled.** `ironc`, the C compiler,
  libc, the C runtime, and platform libraries such as Win32 or POSIX system libraries are part
  of the toolchain or the operating system. They are not project libraries bundled as opaque
  blobs.
- **Build caches are allowed.** Incremental compilation can reuse generated objects or cached
  IR when it is safe to do so. A cache is derived state keyed by source and configuration; it
  can always be deleted and rebuilt from source. It is never the source of truth.
- **Escape hatches exist.** Low-level work sometimes requires linking an external system
  service or using a platform API. Being explicit about that boundary is different from making
  precompiled project libraries the default ecosystem model.

The moment a precompiled blob becomes part of the project's source inputs, the guarantees below
start to leak.

### Why compiling everything makes sense

#### It can be tuned to the target

A precompiled library was compiled somewhere else, for some assumed collection of CPU features,
calling conventions, C runtime, standard library, struct layout, endianness, optimization
profile, and ABI. Those assumptions are often invisible until they fail.

When everything is rebuilt for the target:

- Target-specific code generation flags apply to every unit, not just the units you happened to
  recompile.
- The runtime and standard library use the same target ABI as the program.
- Whole-program optimization and link-time optimization can see across module boundaries.
- `--release`, debug builds, and `--leak-check` builds can apply their settings uniformly rather
  than mixing objects with incompatible assumptions.
- Cross-compilation means rebuilding the source for the chosen target, not reusing binaries
  built for another machine.
- Dead code elimination can remove unused functions, types, and trait tables from the whole
  program, including the runtime and standard library, instead of being limited to one
  compilation unit.

"Fine-tuned to your target" is not just a compiler flag. It is a property of the entire build
being one coherent whole.

#### It makes safety consistent

Iron's safety model relies on knowing the layout, ownership, and lifetime rules of values. A
precompiled library breaks that knowledge at the boundary: the compiler cannot see its
internals, cannot specialize its generics, cannot verify its ABI declarations, cannot
instrument its allocations for leak checking, and cannot apply the same drop behavior.

When the runtime and libraries are compiled with the program:

- The runtime's allocation functions can be swapped for leak-checked versions without rebuilding
  every dependency by hand.
- Generated C, runtime C, and any project C sources are compiled with the same headers,
  types, and calling conventions.
- Generic Iron code can be monomorphized for the concrete types the program actually uses.
- The compiler sees the whole source graph when performing ownership checks and dead-code
  removal.
- A bug in a library can be fixed at the source level and rebuilt for the same target, instead
  of waiting for a vendor to publish a matching binary for your platform.

Safety that depends on hidden binary compatibility is fragile. Source-level builds make the
assumptions visible and consistent.

#### It makes programs fast for the right reasons

Iron does not get its speed from a JIT, a huge runtime, or a library of hand-tuned magic
binaries. It gets speed from:

- a direct, statically typed, monomorphized program;
- a C backend with portable native code generation;
- release optimization and link-time optimization across the compiled program;
- whole-program dead-code and redundant-code elimination;
- direct control over memory layout and ownership;
- a small runtime that is compiled into the build instead of sitting behind a general-purpose
  abstraction layer.

Because all libraries are compiled in the same build, optimization is not blocked by an opaque
archive. The compiler can remove what is unused, specialize what is known, and feed the target
compiler one coherent program.

#### It makes builds understandable and auditable

A source-first build is inspectable. You can read every input, reproduce the build, inspect the
generated C or typed IR, and see which compiler flags were used. There is no mystery binary
quietly supplying behavior, no hidden dependency compiled for a different CRT, and no
mismatch between the source you read and the machine code you run.

The compiler tries to keep its own process transparent too: builds print a progress tree, report
cache hits and misses, and can emit generated C, typed IR, objects, and libraries. Complexity
should be visible and debuggable, not hidden behind a wall of tooling.

---

## 2. Fast

Fast means more than a good benchmark number. A fast language should:

- produce native code with predictable performance;
- avoid mandatory garbage collection pauses;
- avoid hidden allocations in normal control flow;
- allow generic code to become concrete code through monomorphization;
- produce a small runtime footprint;
- optimize the whole program, not just isolated translation units;
- compile quickly enough for a tight edit-build-run loop.

Iron's C backend makes the generated program a first-class native citizen. There is no VM
between the program and the operating system. Collections store inline metadata and data
buffers, strings are contiguous UTF-8 buffers, ownership is resolved statically, and the
compiler emits direct C for the operations it understands.

This does not mean every feature is zero-cost by definition. Performance is an engineering
discipline: measure, inspect the generated code, and improve the fast paths that matter. The
benchmark suite exists to keep the implementation honest. The goal is not to win synthetic
contests; it is to make ordinary Iron code land close to equivalent C, and to make sure the
language does not introduce accidental slowness into straightforward programs.

Fast also means small: no precompiled library stack with layers of generic dispatch, no
unnecessary runtime services dragged into every binary, and no hidden global allocator
framework. If a program does not use a feature, whole-program compilation can remove it.

---

## 3. Safe

Iron gives you memory safety without a garbage collector.

Owning values are moved rather than silently copied. The compiler tracks moves and per-place
drop flags (including conditional and partial moves), NLL-style field-precise borrows,
reference and slice origins, and lifetimes, then inserts deterministic cleanup at the right
scope exits. `Drop` implementations run before their remaining fields are dropped, and
explicit `drop(value)` gives you immediate control when scope-based cleanup is not precise
enough. Returned references and slices are checked against the locals and temporaries they
borrow from, so a view cannot outlive its storage. The optional `--leak-check` build
instruments runtime allocations—including `std::mem::alloc` blocks—and reports leaks and
invalid frees.

Safety is not an add-on. It is the reason the language can be both expressive and predictable:

- You can pass ownership explicitly and know exactly when resources are released.
- You can move whole values or individual fields; moved-out places are tracked and dropped at
  most once.
- You can borrow data without copying it and have the compiler reject conflicting accesses,
  including overlapping field borrows, and release loans after their last use.
- You can return references and borrowed slices when their origin is valid, while local values
  and temporaries cannot escape as borrowed views.
- You can write generic, reusable code without giving up static checks.
- You can inspect and test cleanup behavior with leak checking.
- You can combine ordinary safe Iron with explicit low-level code at the boundary.

`std::mem::alloc` and `std::mem::free` are explicit escape hatches for untyped heap memory.
They are unchecked: the compiler does not track pointer lifetimes, run destructors, check
bounds or initialization, or diagnose use-after-free and double-free in ordinary builds.
`unsafe { ... }` marks that boundary in source but does not change which checks run. Raw
pointers and manual allocation are available when the machine requires them, but they are
deliberately outside the default ownership guarantees.

Safety does not mean hiding the machine forever. It means the default path is safe, and leaving
the default path is deliberate.

---

## 4. Get out of your way when you need it

A language should help when you are learning, catch mistakes when you make them, and then step
back when you know the exact behavior you want.

Iron tries to keep ceremony low:

- familiar `let`/`mut` bindings and semicolons with Iron's own `when`, `extend`, `@`
  attributes and `fn` closures, without requiring a framework to get started;
- a root-file module model that works with the compiler directly;
- named arguments and default parameters where they clarify call sites;
- pattern matching, `Option`/`Result`, and `?` for direct control flow;
- macros for repetitive expression-level constructs;
- `class` sugar and plain structs/`extend` blocks when you want either style;
- concise standard modules and a standard library written in Iron itself.

When you need to go lower, Iron gives you explicit tools instead of a lecture:

- raw pointers and pointer casts, plus `std::mem::alloc`/`free` for manual untyped memory;
- `unsafe { ... }` as an explicit boundary marker around foreign or low-level code;
- `extern "C"` declarations and exported functions;
- C string literals and C type aliases;
- variadic C declarations when the platform API requires them;
- direct native linking attributes for system libraries.

Those tools are intentionally visible. They localize risk: a careful block of foreign calls or
pointer manipulation is auditable, while the rest of the program remains ordinary checked Iron.
Raw allocation is not made safe by syntax: it is an explicit hand-off of lifetime and bounds
responsibility to the programmer.

The philosophy is not "safety at any cost to usefulness." It is "safe by default, controllable
by explicit request." The compiler should tell you clearly when something is checked, and it
should not stand between you and the machine when you deliberately step outside the checked
subset.

This is also why Iron is compiled through C rather than owned by a closed runtime. C is the
portable systems lingua franca. It keeps the backend inspectable, makes interop natural, and
lets the language grow where systems work actually happens.

---

## 5. A small standard library, built with the program

The standard library is part of the source graph, not a precompiled monolith.

Iron's standard library is deliberately modest and written in Iron wherever it can be. It
covers the core things a program usually needs—`Option` and `Result`, file-system access
including streaming file handles, IO, environment, time, processes, threads, JSON, string and
C-string/UTF-16 helpers, networking sockets, a plain HTTP/1.1 client/server, hashing/HMAC/
PBKDF2/encodings/randomness, regular expressions, logging, CLI parsing and thread-backed
async/await—without pretending to be an entire operating system abstraction. High-level
filesystem, JSON, HTTP, CLI, logging, crypto, regex, networking and environment logic lives in
Iron over thin `extern "C"` primitives; `std::mem` exposes the runtime allocator's raw
`alloc`/`free` pair for explicit low-level work, while ordinary owning types remain the default.
Database drivers are intentionally outside the standard library; use C interop or source
modules for those. See [The Iron Book](IRONBOOK.md#5-standard-library) for the module reference.

Everything in it follows the source-first rule. The standard library and runtime are compiled
into the program with the same settings, target, and optimization pipeline. If your program
does not use JSON, JSON does not belong in the final executable. If you build with leak
checking, the runtime's allocation paths—including direct `std::mem` allocations—participate.
If you target a different platform, the same source is rebuilt for that platform.

A small library is not a limitation for its own sake. It keeps the core understandable, makes
bugs fixable at the source level, keeps build times reasonable, and leaves room for the
language itself to stay out of the way. Users can build on a clear foundation instead of
fighting a framework.

---

## 6. Source-first C interoperability

C interop is central to Iron, and it follows the same source-first discipline.

Declare what you need, compile it in the same build, and keep the boundary explicit. Project C
sources belong to the program's build. The runtime C sources are compiled as part of every
build. There is no separately downloaded Iron runtime archive whose ABI may or may not match
the compiler you are using.

System libraries are different: an operating system's libraries are part of the target
platform. Using Win32, POSIX, or another platform API is using the machine's contract, not
smuggling an opaque project dependency into the source tree. Calling platform APIs through
`extern "C"` and `@link("...")` is explicit and local.

The ideal is simple: if it is part of the project, it is source you build. If it is part of the
target platform, it is part of the environment you target. Nothing in between should be an
unexamined binary blob.

---

## 7. Transparency and engineering taste

Iron favors tools that explain themselves.

- Diagnostics point to source with useful spans.
- The build shows its stages and cache behavior.
- Generated C and typed IR can be emitted for inspection.
- The linter and analyzer server expose checks and semantic information directly.
- The compiler favors simple, predictable transformations over clever hidden magic.
- Tests exercise the whole path: source, compiler, C backend, native binary, runtime behavior,
  leak checking, interop, and diagnostics.

Taste matters in a language. A feature should earn its complexity. Error messages should say
what happened and where. Abstractions should make the common case shorter without making the
exceptional case impossible. Performance work should be measured. Safety rules should have
clear reasons. The build system should do real work, not require a ceremony of generated
project files for every small program.

When there is a choice between a complicated mechanism that hides behavior and a simple one
that exposes it, Iron prefers the simple, inspectable option.

---

## 8. What the philosophy rejects

Iron is shaped as much by what it refuses as by what it includes.

It rejects:

- **opaque precompiled project libraries** as the normal way to depend on code;
- **GC pauses and runtime mystery** in a systems language;
- **frameworks that own your program** before you have written any logic;
- **safety that makes low-level work impossible** instead of explicit;
- **build systems that hide compilation** behind generated artifacts you cannot inspect;
- **binary compatibility as the central contract** between libraries and programs;
- **complexity added for its own sake** in syntax, diagnostics, or library layers.

It does not reject binaries. It rejects *unexamined inputs*. It does not reject C. It rejects
opaque C blobs that cannot be rebuilt with the program. It does not reject convenience. It
rejects convenience that costs predictability.

---

## 9. Trade-offs and honest boundaries

A philosophy without trade-offs is marketing.

Compiling everything from source has real costs:

- Builds are slower than linking a prebuilt blob, especially as the source graph grows.
- Every dependency must be available as source and must actually build on the target.
- Toolchain differences matter and cannot be hidden behind a single precompiled artifact.
- Incremental compilation and caching become essential parts of the developer experience.
- Platform and system libraries remain necessary exceptions, and their boundaries must be
  documented clearly.

These costs are worth paying because the alternative is a stack of hidden assumptions. Iron
addresses the cost with per-file IR caching, whole-program optimization, dead-code removal, a
small runtime, and a compiler designed to be invoked directly on a project root.

Iron is also still growing. It does not yet have a package manager, generated C headers,
user-defined procedural/derive macros, or full generic lifetime subtyping. Its borrow
checker is NLL-style and field-precise, loans are released after their last use, and
reference/slice origins are checked at function boundaries and through calls and temporaries;
early release is conservative across loop back-edges. Closures capture outer variables by
value (Copy values copied, owned values moved into the closure environment); token-tree
`macro_rules!` macros cover literal/group/metavariable rules without repetition syntax.
Panics abort without unwinding, so destructors do not run at panic points. `std::mem::alloc`
and `free` are unchecked raw operations with no compiler use-after-free or bounds guarantees,
and invalid frees are only diagnosed in `--leak-check` builds. The standard library is
intentionally compact, the formatter is token-based, and the standard LSP adapter covers the
core editor features. Those are current limits, documented in [The Iron Book](IRONBOOK.md),
not permanent excuses. The direction is clear: add capability without sacrificing the
source-first model or the safety defaults.

---

## 10. A practical checklist

When adding a feature, library, or build path to Iron, ask:

1. **Is this a source input or a derived artifact?** If it is a library, it belongs as source.
2. **Will it compile with the program?** The runtime, standard library, and project modules
   should all participate in the same build.
3. **Can it be tuned to the target?** Target ABI, CPU settings, optimization profile, debug
   mode, and leak checking must apply consistently.
4. **Is the safe path the default?** Dangerous operations should be explicit and localized.
5. **Does it get out of the way?** Cleverness must not make ordinary code harder to write.
6. **Is it explainable?** Diagnostics, generated output, cache behavior, and build steps should
   be inspectable.
7. **Is the complexity earned?** Every feature should solve a real problem without becoming
   framework ceremony.
8. **Are the trade-offs documented?** Limits and escape hatches belong in the book, not in
   folklore.

---

## The North Star

**Fast. Safe. Out of your way when you need it. Built from source for the target in front of
you.**

Iron is an attempt to make a language that respects both the machine and the person writing
the code. The machine gets direct native code, deterministic resources, and no unnecessary
runtime. The person gets strong defaults, clear boundaries, predictable builds, and an explicit
door to the lower level whenever the job calls for it. And the whole project always knows where
its code came from: source, compiled for this build, tuned for this target.

Ship the binary. Build the program from source. Keep the boundary clear.
