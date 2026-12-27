<div align="center">
  <img src="./banner.png" width="500" alt="Iron programming language logo" />
</div>

**Ferrite** is a portable, cargo-inspired build system for Iron, written in Iron.

## Building Ferrite

Ferrite is an ordinary Iron program; build it with `ironc` from the repository
root:

```bash
ironc ferrite/src/root.fe -o ferrite/ferrite
```

On Windows the output binary is `ferrite/ferrite.exe`.

## Commands

Run `ferrite` from anywhere inside a project (it walks up to the nearest
`ferrite.json`) or pass a path to `init`.

```bash
ferrite init                 # initialize the current directory
ferrite init ~/my_project    # initialize a new directory
ferrite build                # build the primary target (debug)
ferrite build --release      # optimized build
ferrite build --target app   # build a specific target
ferrite run                  # build and run the primary binary target
ferrite run -- --flag value  # pass arguments to the program
ferrite test                 # run `@test` functions for the primary target
ferrite test --target core   # test a specific target
ferrite publish              # not implemented yet
```

`build`, `run` and `test` accept `--target <name>` / `-t <name>`,
`--release` / `-r`, `--debug` and `--verbose` / `-v`. Without `--target` they
use the manifest's `primary` target.

Ferrite invokes `ironc` from `PATH`. Set `IRONC` or `IRON_COMPILER` to use a
specific compiler path. The compiler runs with the project root as its working
directory, so its incremental cache lives in `<project>/build/`.

## Project layout

`ferrite init` creates:

```text
my_project/
  ferrite.json
  src/root.fe
```

Build artifacts are written to `target/debug/` or `target/release/` (with
`.exe` on Windows). A target's `output` field overrides the artifact path.
Test executables use `<target>-test` names under the same directory.

## Manifest (`ferrite.json`)

```json
{
  "name": "my_project",
  "version": "0.1.0",
  "primary": "app",
  "targets": {
    "mathlib": {
      "kind": "lib",
      "library": "static",
      "root": "src/mathlib.fe"
    },
    "app": {
      "kind": "bin",
      "root": "src/root.fe",
      "dependencies": ["mathlib"]
    }
  }
}
```

Top-level fields:

| Field | Meaning |
| --- | --- |
| `name` | Project name (defaults to the project directory name) |
| `version` | Project version (default `0.1.0`) |
| `primary` | Default target name; if omitted, `main`, the project name, or the first target is used |
| `targets` | Map of target names to definitions, or an array of definitions with `name` fields |
| `dependencies` | Optional dependency list shared by every target |
| `modulePaths` | Extra `--module-path` directories for every target |
| `flags` / `compilerArgs` | Extra compiler arguments for every target |
| `packages` | Optional package table (`{"pkg": "1.0.0"}`) used to resolve unversioned dependencies |

Target fields (common aliases such as `path` for `root`, `type` for `kind`,
`deps` for `dependencies`, and `includes` for `modulePaths` are accepted):

| Field | Meaning |
| --- | --- |
| `root` | Required path to the target's `.fe` entry file |
| `kind` | `bin` (default), `lib`, `static`/`staticlib`, or `shared`/`sharedlib` |
| `library` | For `kind: "lib"`: `static` (default) or `shared` |
| `output` | Optional explicit output file path |
| `dependencies` | Array or map of target and package dependencies |
| `modulePaths` / `includes` | Extra `--module-path` directories |
| `flags` / `compilerArgs` | Extra compiler arguments (e.g. `--target`, `--leak-check` flags) |
| `linkLibs` / `libs` | Native libraries passed as `--link-lib` |
| `linkPaths` | Native library search paths passed as `--link-path` |
| `leakCheck` | Pass `--leak-check` to `ironc` |

### Dependencies

A dependency is either another target in the same manifest or a versioned
package. Supported forms:

```json
"dependencies": ["mathlib", "logger@1.2.0"]
```

```json
"dependencies": {
  "mathlib": true,
  "logger": "1.2.0"
}
```

```json
"dependencies": [
  { "target": "mathlib" },
  { "package": "logger", "version": "1.2.0" }
]
```

An unversioned name resolves to a target with that name first, then to an entry
in the top-level `packages` table; otherwise manifest parsing reports an error.
Target dependencies are built first in topological order (cycles are reported).
Library target dependencies add their output directory to the link path and
their name to the link libraries, so a dependent target can call their exported
functions.

Package dependencies are parsed, validated for a version, and reported with a
warning during builds; fetching and linking packages is not implemented yet.
`ferrite publish` currently reports that it is not implemented and exits
nonzero.
