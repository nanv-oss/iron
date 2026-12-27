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
ferrite build                # build the project (debug)
ferrite build --release      # optimized build
ferrite run                  # build and run the project
ferrite run -- --flag value  # pass arguments to the program
ferrite test                 # run the project's `@test` functions
ferrite publish              # not implemented yet
```

`build`, `run` and `test` accept `--release` / `-r`, `--debug` and
`--verbose` / `-v`.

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
`.exe` on Windows), named after the project. The `output` field overrides the
artifact path. Test executables use `<project>-test` names under the same
directory.

## Manifest (`ferrite.json`)

Ferrite builds one project per manifest:

```json
{
  "name": "my_project",
  "version": "0.1.0",
  "kind": "bin",
  "root": "src/root.fe",
  "dependencies": []
}
```

Fields (common aliases such as `path` for `root`, `type` for `kind`, `deps` for
`dependencies`, and `includes` for `modulePaths` are accepted):

| Field | Meaning |
| --- | --- |
| `name` | Project name and default artifact name (defaults to the project directory name) |
| `version` | Project version (default `0.1.0`) |
| `root` | Required path to the `.fe` entry file |
| `kind` | `bin` (default), `lib`, `static`/`staticlib`, or `shared`/`sharedlib` |
| `library` | For libraries: `static` (default) or `shared` |
| `output` | Optional explicit output file path |
| `dependencies` | Optional list or map of package dependencies |
| `modulePaths` / `includes` | Extra `--module-path` directories |
| `flags` / `compilerArgs` | Extra compiler arguments (e.g. `--target`, `--leak-check` flags) |
| `linkLibs` / `libs` | Native libraries passed as `--link-lib` |
| `linkPaths` | Native library search paths passed as `--link-path` |
| `leakCheck` | Pass `--leak-check` to `ironc` |

Multi-target manifests (`targets`, `primary`) and target-to-target dependencies
are not supported.

### Dependencies

Dependencies are packages with a name and version. Supported forms:

```json
"dependencies": ["logger@1.2.0"]
```

```json
"dependencies": {
  "logger": "1.2.0"
}
```

```json
"dependencies": [
  { "package": "logger", "version": "1.2.0" }
]
```

A dependency without a version (or an old `target`/`path` dependency) is
rejected during manifest parsing. Package dependencies are parsed, validated,
and reported with a warning during builds; fetching and linking packages is not
implemented yet. `ferrite publish` currently reports that it is not implemented
and exits nonzero.
