# Iron Language Support for VS Code

Syntax highlighting, IntelliSense, near-inline diagnostics, snippets and build commands for
the Iron programming language (`.fe`), backed by a persistent `ironc --analyze-server`
process.

## Features

- **Syntax highlighting** - keywords, primitive/C/built-in types, user types, functions, macro
  definitions (`macro name`) and macro calls, attributes (`@test`, `@link`, `@impl`,
  `@no_mangle`, `@volatile`, `@keep`, ...), line/doc/block comments, strings with format
  placeholders, `c"..."` C strings, characters and lifetimes, numeric literals with bases and
  suffixes, operators.
- **Hover** - inferred types for variables, parameters and pattern bindings; field types;
  function, method, trait-method, built-in and macro signatures (including user-defined
  macros) with short documentation.
- **Completion** - locals and parameters in scope with types, project functions/structs/enums/
  traits/constants/modules/user-defined macros (`name!`), keywords, built-in types, macros;
  after `.` fields and methods of the receiver's inferred type (structs, enums, generics,
  `dyn Trait`, `String`, `Vec`, `HashMap`, arrays, slices), including chained receivers such
  as `user.profile.` and `make_outer().inner.` and partially typed members such as
  `user.profile.na`; after `::` enum variants, module children, project items and built-in
  associated items (`String::from`, `Vec::new`, `HashMap::new`, `Option::Some`, ...);
  `use` paths (root, `self::`, `super::`, `crate::`, group imports and visibility filtering)
  and `mod` declarations (sibling `.fe` files, `<name>/mod.fe` directories and module search
  paths). Completion understands half-typed code such as `let x = value.`, `Shape::`,
  `let z = squ`, `use models::` and `mod `.
- **Signature help** - parameter names/types and return type inside calls, with the active
  parameter tracked while typing commas (including nested calls, strings, comments and
  character literals).
- **Go to Definition** - `F12` or `Ctrl+click` on a symbol jumps to its declaration across
  files and inline modules: locals, parameters, fields, functions, methods, types, enum
  variants, constants, modules, import path segments, user-defined macro calls and declarations
  themselves. `mod` declarations and module path segments jump to the external module file
  (`name.fe` or `name/mod.fe`).
- **Outline and workspace symbols** - document symbols populate the outline/breadcrumbs for
  modules, functions, structs/fields, enums/variants, traits, classes, constants, macros,
  extern blocks and inline modules; workspace symbol search (`Ctrl+T`) searches symbols across
  project files.
- **Find References and Rename** - `Shift+F12` lists the declaration and all usages across
  project files; `F2` renames locals, parameters, fields, functions, methods, types, variants,
  modules, macros and other resolved symbols (shadowed locals are handled independently).
- **Semantic highlighting** - full-document semantic tokens for keywords, types, functions,
  methods, parameters, variables, properties, namespaces, enum members, macros, strings,
  numbers and comments, layered over the TextMate grammar.
- **Formatting** - `Format Document` runs the analyzer's `ironfmt` formatter and preserves
  comments, strings, char/lifetime tokens and macro token trees while normalizing
  indentation and spacing.
- **Near-inline diagnostics** - compiler errors (types, ownership, names) and linter warnings
  update ~80 ms after typing stops, immediately on open/save, and across all open `.fe` files
  (unsaved buffers are analyzed in memory). Shown as squiggles, in Problems, and in a status
  bar item with error/warning counts for the active editor; the "Iron" output channel logs
  analysis latency.
- **Robust analyzer process** - requests time out instead of hanging or leaking pending state,
  server restarts never race stale process events, and status-bar diagnostics always reflect
  the active editor. The same analyzer engine is also available through the standard LSP
  adapter (`ironlsp` / `ironc --lsp`).
- **Commands** (Command Palette -> "Iron"):
  - `Iron: Analyze File`
  - `Iron: Restart Analyzer Server`
  - `Iron: Check Program` - `ironc --check`
  - `Iron: Build (release)` - `ironc --release`
  - `Iron: Build and Run` - `ironc --run`
  Commands run in an "Iron" terminal using the nearest `root.fe` above the active file,
  reuse the last build's arguments from `build/last-build.json` (or
  `build/<mode>/.iron-cache/build.json`) such as module paths, link libraries/search paths,
  target, mode and leak checking, and append configured module paths and build args.
  Analyzer requests also merge module paths from the last build with `iron.modulePaths`.
- **Snippets** - `main`, `mainres`, `fn`, `test`, `struct`, `enum`, `extend`, `extendwith`,
  `when`, `closure`, `for`, `println`, `class`, `extern`, `macro`, `defer`, `unsafe`.
- **Editing behavior** - bracket matching/auto-closing, `//` and `/* */` comment toggling,
  indentation rules, folding markers.

## Requirements

- Build the compiler and make sure `ironc` is on `PATH`, or set `iron.compilerPath`:

  ```bash
  cargo build --release -p ironc
  ```

  ```json
  {
    "iron.compilerPath": "C:/path/to/ironc.exe",
    "iron.modulePaths": ["C:/path/to/shared-modules"]
  }
  ```

The extension starts `ironc --analyze-server` once and reuses it for every edit. If it cannot
start, a one-time warning is shown; fix the path and run `Iron: Restart Analyzer Server`.

## Settings

| Setting | Default | Description |
| --- | --- | --- |
| `iron.compilerPath` | `ironc` | `ironc` executable (compiler commands and analyzer server) |
| `iron.modulePaths` | `[]` | Extra module search directories passed to analyzer requests and `ironc` commands (merged with last-build module paths) |
| `iron.lintOnOpen` | `true` | Analyze on open |
| `iron.lintOnSave` | `true` | Analyze on save |
| `iron.lintOnType` | `true` | Analyze while typing |
| `iron.lintDelay` | `80` | Delay in milliseconds before re-analyzing after a change |
| `iron.buildArgs` | `[]` | Extra arguments appended to `ironc` commands after last-build arguments |

## Development

Open this folder in VS Code and press `F5` to launch an Extension Development Host, or package
with `npx @vscode/vsce package` and install the generated `.vsix`.

There are no npm runtime dependencies; `extension.js` only uses `vscode` and Node built-ins
(`child_process`, `path`, `fs`). The analyzer protocol is documented in `IRONBOOK.md`
(section 6.2). See the repository's `CONTRIBUTING.md` for project layout, coding style and
verification commands.
