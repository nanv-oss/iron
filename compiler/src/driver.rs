//! Command-line driver: argument parsing, build orchestration, incremental
//! IR caching and native C compiler invocation.

use crate::checker;
use crate::codegen;
use crate::ir::{self, IrUnit};
use crate::module;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq, Eq)]
enum LibraryKind {
    Static,
    Shared,
}

impl LibraryKind {
    fn name(self) -> &'static str {
        match self {
            LibraryKind::Static => "static",
            LibraryKind::Shared => "shared",
        }
    }
}

fn parse_library_kind(value: &str) -> Result<LibraryKind, String> {
    match value {
        "static" => Ok(LibraryKind::Static),
        "shared" => Ok(LibraryKind::Shared),
        other => Err(format!(
            "unknown library kind `{}` (expected `static` or `shared`)",
            other
        )),
    }
}

#[derive(Default, Clone)]
struct Options {
    root: Option<PathBuf>,
    output: Option<PathBuf>,
    emit_c: bool,
    emit_ir: bool,
    emit_header: Option<PathBuf>,
    check_only: bool,
    run: bool,
    release: bool,
    verbose: bool,
    clean: bool,
    test_mode: bool,
    emit_obj: bool,
    library: Option<LibraryKind>,
    target: Option<String>,
    module_paths: Vec<PathBuf>,
    link_libs: Vec<String>,
    link_paths: Vec<PathBuf>,
    leak_check: bool,
}

pub fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|s| s.as_str()) == Some("--analyze-server") {
        return crate::analyzer::run_server();
    }
    if args.first().map(|s| s.as_str()) == Some("--lsp") {
        return crate::lsp::run_lsp_server();
    }
    let options = match parse_args(&args) {
        Ok(Some(options)) => options,
        Ok(None) => return 0,
        Err(message) => {
            eprintln!("error: {}", message);
            eprintln!();
            print_usage();
            return 2;
        }
    };
    match build(options) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{}", message);
            1
        }
    }
}

fn parse_args(args: &[String]) -> Result<Option<Options>, String> {
    let mut options = Options::default();
    let mut i = 0;
    if args.first().map(|s| s.as_str()) == Some("test") {
        options.test_mode = true;
        i = 1;
    }
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--version" | "-V" => {
                println!("Iron Compiler {}", VERSION);
                return Ok(None);
            }
            "--help" | "-h" => {
                print_usage();
                return Ok(None);
            }
            "--emit-c" => options.emit_c = true,
            "--emit-ir" => options.emit_ir = true,
            "--emit-header" | "--header" => {
                if let Some(value) = args.get(i + 1) {
                    if !value.starts_with('-') {
                        i += 1;
                        options.emit_header = Some(PathBuf::from(value));
                    } else {
                        options.emit_header = Some(PathBuf::new());
                    }
                } else {
                    options.emit_header = Some(PathBuf::new());
                }
            }
            other if other.starts_with("--emit-header=") => {
                let value = &other["--emit-header=".len()..];
                if value.is_empty() {
                    return Err("`--emit-header` requires a path".to_string());
                }
                options.emit_header = Some(PathBuf::from(value));
            }
            other if other.starts_with("--header=") => {
                let value = &other["--header=".len()..];
                if value.is_empty() {
                    return Err("`--emit-header` requires a path".to_string());
                }
                options.emit_header = Some(PathBuf::from(value));
            }
            "--emit-obj" => options.emit_obj = true,
            "--library" | "--lib" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or("`--library` requires `static` or `shared`")?;
                options.library = Some(parse_library_kind(value)?);
            }
            other if other.starts_with("--library=") => {
                let value = &other["--library=".len()..];
                options.library = Some(parse_library_kind(value)?);
            }
            "--leak-check" => options.leak_check = true,
            "--check" => options.check_only = true,
            "--run" => options.run = true,
            "--release" => options.release = true,
            "--debug" => options.release = false,
            "--verbose" | "-v" => options.verbose = true,
            "--clean" => options.clean = true,
            "-o" | "--output" => {
                i += 1;
                let value = args.get(i).ok_or("`-o` requires a path")?;
                options.output = Some(PathBuf::from(value));
            }
            "--target" => {
                i += 1;
                let value = args.get(i).ok_or("`--target` requires a triple")?;
                options.target = Some(value.clone());
            }
            "--module-path" | "-M" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or("`--module-path` requires a directory")?;
                options.module_paths.push(PathBuf::from(value));
            }
            other if other.starts_with("--module-path=") => {
                let value = &other["--module-path=".len()..];
                if value.is_empty() {
                    return Err("`--module-path` requires a directory".to_string());
                }
                options.module_paths.push(PathBuf::from(value));
            }
            "--jobs" | "-j" => {
                i += 1;
                let _ = args.get(i).ok_or("`--jobs` requires a number")?;
            }
            "--link-lib" | "-l" => {
                i += 1;
                let value = args.get(i).ok_or("`--link-lib` requires a library name")?;
                options.link_libs.push(value.clone());
            }
            "--link-path" | "-L" => {
                i += 1;
                let value = args.get(i).ok_or("`--link-path` requires a directory")?;
                options.link_paths.push(PathBuf::from(value));
            }
            other if other.starts_with("--link-lib=") => {
                options
                    .link_libs
                    .push(other["--link-lib=".len()..].to_string());
            }
            other if other.starts_with("--link-path=") => {
                options
                    .link_paths
                    .push(PathBuf::from(&other["--link-path=".len()..]));
            }
            "-O0" | "-O1" | "-O2" | "-O3" | "-Os" => {
                // Optimization levels are handled by the build profile.
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{}`", other));
            }
            other => {
                if options.root.is_some() {
                    return Err(format!("unexpected extra input `{}`", other));
                }
                options.root = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    if options.emit_obj && options.library.is_some() {
        return Err("`--emit-obj` cannot be combined with `--library`".to_string());
    }
    if options.test_mode && options.library.is_some() {
        return Err("`ironc test` cannot be combined with `--library`".to_string());
    }
    if options.run && options.library.is_some() {
        return Err("`--run` cannot be used with `--library`".to_string());
    }
    Ok(Some(options))
}

fn print_usage() {
    println!(
        "Iron Compiler {}\n\
         \n\
         USAGE:\n\
         \x20   ironc <root.fe> [OPTIONS]\n\
         \x20   ironc test <root.fe>\n\
         \n\
         OPTIONS:\n\
         \x20   -o, --output <PATH>   Output executable path\n\
         \x20       --check           Validate the program without generating code\n\
         \x20       --emit-c          Keep and report the generated C file\n\
         \x20       --emit-ir         Write the typed IR to the build directory\n\
         \x20       --emit-header [PATH] Write a C header for exported functions\n\
         \x20       --emit-obj        Compile to a relocatable object instead of an executable\n\
         \x20       --library <KIND>  Build a static or shared library instead of an executable\n\
         \x20       --run             Compile and run the executable\n\
         \x20       --release         Optimized build\n\
         \x20       --debug           Debug build (default)\n\
         \x20       --leak-check      Build the runtime with allocation tracking and report leaks\n\
         \x20       --target <TRIPLE> Target triple (reserved; forwarded where possible)\n\
         \x20   -M, --module-path <DIR> Add a directory to search for `mod name;` files (repeatable)\n\
         \x20   -l, --link-lib <LIB>  Link a native library when building (repeatable)\n\
         \x20   -L, --link-path <DIR> Add a native library search directory (repeatable)\n\
         \x20       --clean           Remove build artifacts\n\
         \x20       --verbose         Show extra build information\n\
         \x20       --version         Print the compiler version\n\
         \x20       --help            Show this help\n",
        VERSION
    );
}

#[derive(Clone, Copy)]
enum StepState {
    Done,
    Cached,
}

impl StepState {
    fn label(self) -> &'static str {
        match self {
            StepState::Done => "Done",
            StepState::Cached => "Cached",
        }
    }
}

struct Ui {
    color: bool,
}

impl Ui {
    fn new() -> Self {
        let color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
        Self { color }
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{}m{}\x1b[0m", code, text)
        } else {
            text.to_string()
        }
    }

    fn heading(&self, text: &str) {
        println!();
        println!("{}", self.paint("1;36", text));
    }

    fn section(&self, prefix: &str, name: &str, last: bool) {
        let branch = if last { "└─" } else { "├─" };
        println!("{}{} {}", prefix, branch, self.paint("1", name));
    }

    fn step(&self, prefix: &str, last: bool, state: StepState, detail: &str) {
        let branch = if last { "└─" } else { "├─" };
        let tag = match state {
            StepState::Done => self.paint("1;32", state.label()),
            StepState::Cached => self.paint("1;34", state.label()),
        };
        println!("{}{} [{}] {}", prefix, branch, tag, detail);
    }

    fn finish(&self, prefix: &str, last: bool) {
        let branch = if last { "└─" } else { "├─" };
        println!("{}{} {}", prefix, branch, self.paint("2", "Finished!"));
    }
}

#[derive(Default, Clone)]
struct BuildCache {
    files: BTreeMap<String, String>,
    config: String,
}

impl BuildCache {
    fn load(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut files = BTreeMap::new();
        let mut config = String::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("config\t") {
                config = rest.to_string();
            } else if let Some((k, v)) = line.split_once('\t') {
                files.insert(k.to_string(), v.to_string());
            }
        }
        Self { files, config }
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("error: could not create cache directory: {}", e))?;
        }
        let mut out = String::new();
        out.push_str("config\t");
        out.push_str(&self.config);
        out.push('\n');
        for (k, v) in &self.files {
            out.push_str(k);
            out.push('\t');
            out.push_str(v);
            out.push('\n');
        }
        fs::write(path, out).map_err(|e| format!("error: could not write cache: {}", e))
    }

    fn file_changed(&self, key: &str, hash: &str) -> bool {
        self.files.get(key).map(|v| v.as_str()) != Some(hash)
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.files.get(key).map(|s| s.as_str())
    }

    fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.files.insert(key.into(), value.into());
    }
}

fn hash_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path)
        .map_err(|e| format!("error: could not read `{}` for cache: {}", path.display(), e))?;
    Ok(ir::hash_bytes(&bytes))
}

fn manifest_key(prefix: &str, id: &str) -> String {
    format!("{}:{}", prefix, ir::hash_bytes(id.as_bytes()))
}

fn config_hash(options: &Options, mode: &str, stem: &str, runtime: &Path, root: &Path) -> String {
    let mut text = String::new();
    text.push_str(VERSION);
    text.push('\n');
    text.push_str(mode);
    text.push('\n');
    text.push_str(stem);
    text.push('\n');
    text.push_str(&root.display().to_string());
    text.push('\n');
    text.push_str(if options.test_mode { "test" } else { "build" });
    text.push('\n');
    match options.library {
        Some(LibraryKind::Static) => text.push_str("static-lib"),
        Some(LibraryKind::Shared) => text.push_str("shared-lib"),
        None => text.push_str(if options.emit_obj { "obj" } else { "exe" }),
    }
    text.push('\n');
    text.push_str(if options.leak_check { "leak" } else { "noleak" });
    text.push('\n');
    text.push_str(options.target.as_deref().unwrap_or("native"));
    text.push('\n');
    text.push_str(&runtime.display().to_string());
    text.push('\n');
    for p in &options.link_paths {
        text.push_str("L:");
        text.push_str(&p.display().to_string());
        text.push('\n');
    }
    for l in &options.link_libs {
        text.push_str("l:");
        text.push_str(l);
        text.push('\n');
    }
    ir::hash_bytes(text.as_bytes())
}

fn rel_display(path: &Path, root_dir: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(root_dir) {
        let s = rel.display().to_string().replace('\\', "/");
        if !s.is_empty() {
            return s;
        }
    }
    path.file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

fn resolved_path(path: &Path, base: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

fn json_string_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&crate::json::quote(item));
    }
    out.push(']');
    out
}

fn write_build_info(
    options: &Options,
    root: &Path,
    work_dir: &Path,
    root_dir: &Path,
    mode: &str,
    search_paths: &[PathBuf],
) -> Result<(), String> {
    let module_paths: Vec<String> = search_paths
        .iter()
        .map(|p| resolved_path(p, work_dir).display().to_string())
        .collect();
    let explicit_module_paths: Vec<String> = options
        .module_paths
        .iter()
        .map(|p| resolved_path(p, work_dir).display().to_string())
        .collect();
    let link_paths: Vec<String> = options
        .link_paths
        .iter()
        .map(|p| resolved_path(p, work_dir).display().to_string())
        .collect();
    let output = options
        .output
        .as_ref()
        .map(|p| resolved_path(p, work_dir).display().to_string());
    let library = match options.library {
        Some(kind) => Some(kind.name().to_string()),
        None => None,
    };
    let mut args: Vec<String> = Vec::new();
    if options.release {
        args.push("--release".to_string());
    }
    for p in &explicit_module_paths {
        args.push("--module-path".to_string());
        args.push(p.clone());
    }
    for lib in &options.link_libs {
        args.push("--link-lib".to_string());
        args.push(lib.clone());
    }
    for p in &link_paths {
        args.push("--link-path".to_string());
        args.push(p.clone());
    }
    if let Some(target) = &options.target {
        args.push("--target".to_string());
        args.push(target.clone());
    }
    if options.leak_check {
        args.push("--leak-check".to_string());
    }
    if let Some(output) = &output {
        args.push("--output".to_string());
        args.push(output.clone());
    }
    let mut text = String::new();
    text.push_str("{\n");
    text.push_str(&format!(
        "  \"compilerVersion\": {},\n",
        crate::json::quote(VERSION)
    ));
    text.push_str(&format!(
        "  \"root\": {},\n",
        crate::json::quote(&root.display().to_string())
    ));
    text.push_str(&format!(
        "  \"rootDir\": {},\n",
        crate::json::quote(&root_dir.display().to_string())
    ));
    text.push_str(&format!(
        "  \"workingDirectory\": {},\n",
        crate::json::quote(&work_dir.display().to_string())
    ));
    text.push_str(&format!("  \"mode\": {},\n", crate::json::quote(mode)));
    text.push_str(&format!("  \"release\": {},\n", options.release));
    text.push_str(&format!("  \"checkOnly\": {},\n", options.check_only));
    text.push_str(&format!("  \"test\": {},\n", options.test_mode));
    text.push_str(&format!("  \"emitObj\": {},\n", options.emit_obj));
    text.push_str(&format!("  \"leakCheck\": {},\n", options.leak_check));
    match &library {
        Some(kind) => text.push_str(&format!(
            "  \"library\": {},\n",
            crate::json::quote(kind)
        )),
        None => text.push_str("  \"library\": null,\n"),
    }
    match &options.target {
        Some(target) => text.push_str(&format!(
            "  \"target\": {},\n",
            crate::json::quote(target)
        )),
        None => text.push_str("  \"target\": null,\n"),
    }
    match &output {
        Some(path) => text.push_str(&format!(
            "  \"output\": {},\n",
            crate::json::quote(path)
        )),
        None => text.push_str("  \"output\": null,\n"),
    }
    text.push_str(&format!(
        "  \"modulePaths\": {},\n",
        json_string_array(&module_paths)
    ));
    text.push_str(&format!(
        "  \"explicitModulePaths\": {},\n",
        json_string_array(&explicit_module_paths)
    ));
    text.push_str(&format!(
        "  \"linkLibs\": {},\n",
        json_string_array(&options.link_libs)
    ));
    text.push_str(&format!(
        "  \"linkPaths\": {},\n",
        json_string_array(&link_paths)
    ));
    text.push_str(&format!("  \"args\": {}\n", json_string_array(&args)));
    text.push_str("}\n");
    let outputs = [
        work_dir.join("build").join("last-build.json"),
        work_dir
            .join("build")
            .join(mode)
            .join(".iron-cache")
            .join("build.json"),
    ];
    for path in outputs {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("error: could not create build directory: {}", e))?;
        }
        fs::write(&path, &text)
            .map_err(|e| format!("error: could not write `{}`: {}", path.display(), e))?;
    }
    Ok(())
}

struct SourceUnit {
    key: String,
    display: String,
    hash: String,
}

fn collect_source_units(tree: &module::ModuleTree, root_dir: &Path) -> Result<Vec<SourceUnit>, String> {
    let mut units: Vec<SourceUnit> = Vec::new();
    let mut error: Option<String> = None;
    tree.walk(&mut |m| {
        if error.is_some() {
            return;
        }
        if let Some(file) = &m.file {
            let key = file.display().to_string();
            if units.iter().any(|u| u.key == key) {
                return;
            }
            match hash_file(file) {
                Ok(hash) => units.push(SourceUnit {
                    key,
                    display: rel_display(file, root_dir),
                    hash,
                }),
                Err(e) => error = Some(e),
            }
        } else if m.path.first().map(|s| s.as_str()) == Some("std") && m.path.len() == 2 {
            let key = format!("(std)/{}.fe", m.path[1]);
            let hash = ir::hash_bytes(m.source.as_bytes());
            units.push(SourceUnit {
                key: key.clone(),
                display: key,
                hash,
            });
        }
    });
    if let Some(e) = error {
        return Err(e);
    }
    Ok(units)
}

fn build(options: Options) -> Result<i32, String> {
    let ui = Ui::new();
    let root_input = options
        .root
        .clone()
        .ok_or_else(|| "error: no input file (expected `root.fe`)".to_string())?;
    if !root_input.exists() {
        return Err(format!(
            "error: could not find root file `{}`",
            root_input.display()
        ));
    }
    let root = root_input
        .canonicalize()
        .map_err(|e| format!("error: could not resolve `{}`: {}", root_input.display(), e))?;
    let root = strip_verbatim_prefix(&root);
    let work_dir = strip_verbatim_prefix(
        &std::env::current_dir()
            .map_err(|e| format!("error: could not determine working directory: {}", e))?,
    );
    let root_dir = root.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mode = if options.release { "release" } else { "debug" };
    let build_dir = work_dir.join("build").join(mode);
    let stem = compute_stem(&root, options.output.as_deref());

    let display_root = root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| root.display().to_string());
    ui.heading(&format!("Building {}", display_root));

    if options.clean {
        ui.section("", "Clean", false);
        if build_dir.exists() {
            fs::remove_dir_all(&build_dir)
                .map_err(|e| format!("error: could not clean build directory: {}", e))?;
            ui.step(
                "│   ",
                false,
                StepState::Done,
                &format!("Remove {}", rel_display(&build_dir, &work_dir)),
            );
        } else {
            ui.step("│   ", false, StepState::Cached, "Nothing to clean");
        }
        ui.finish("│   ", true);
    }

    let search_paths = effective_module_paths(&options, &root_dir);
    let runtime = find_runtime_dir()?;
    let cache_dir = build_dir.join(".iron-cache");
    let ir_cache_dir = cache_dir.join("ir");
    let cache_path = cache_dir.join("manifest.txt");
    let old_cache = BuildCache::load(&cache_path);
    let mut new_cache = old_cache.clone();
    new_cache.config = config_hash(&options, mode, &stem, &runtime, &root);
    let config_changed = old_cache.config != new_cache.config;

    // --- Compile Runtime ---
    ui.section("", "Compile Runtime", false);
    let runtime_sources = runtime_sources(&runtime)?;
    let mut runtime_changed = config_changed;
    let mut seen_runtime_keys = std::collections::HashSet::new();
    for src in &runtime_sources {
        let h = hash_file(src)?;
        let key = manifest_key("runtime", &src.display().to_string());
        if old_cache.file_changed(&key, &h) {
            runtime_changed = true;
        }
        seen_runtime_keys.insert(key.clone());
        new_cache.set(key, h);
    }
    for key in old_cache.files.keys() {
        if key.starts_with("runtime:") && !seen_runtime_keys.contains(key) {
            runtime_changed = true;
            break;
        }
    }
    new_cache
        .files
        .retain(|k, _| !k.starts_with("runtime:") || seen_runtime_keys.contains(k));
    let runtime_state = if runtime_changed {
        StepState::Done
    } else {
        StepState::Cached
    };
    ui.step("│   ", false, runtime_state, "Compile");
    ui.finish("│   ", true);

    // --- Compile Iron Sources ---
    let has_install = !options.check_only;
    let src_prefix = if has_install { "│   " } else { "    " };
    ui.section("", "Compile Iron Sources", !has_install);
    ui.step(src_prefix, false, StepState::Done, "Resolve modules");
    let tree = module::load_project(&root, &search_paths)?;
    ui.step(src_prefix, false, StepState::Done, "Assemble graph");

    let source_units = collect_source_units(&tree, &root_dir)?;
    let mut source_hits: HashMap<String, bool> = HashMap::new();
    let mut all_sources_hit = !config_changed;
    for unit in &source_units {
        let key = manifest_key("src", &unit.key);
        let hit = !config_changed && !old_cache.file_changed(&key, &unit.hash);
        source_hits.insert(unit.key.clone(), hit);
        if !hit {
            all_sources_hit = false;
        }
        new_cache.set(key, unit.hash.clone());
    }
    let mut seen_src_keys = std::collections::HashSet::new();
    for unit in &source_units {
        seen_src_keys.insert(manifest_key("src", &unit.key));
    }
    let global_src_key = manifest_key("src", ir::GLOBAL_UNIT);
    for key in old_cache.files.keys() {
        if key.starts_with("src:") && !seen_src_keys.contains(key) && *key != global_src_key {
            all_sources_hit = false;
        }
    }
    new_cache.files.retain(|k, _| {
        !k.starts_with("src:") || seen_src_keys.contains(k) || *k == global_src_key
    });

    let generated_dir = build_dir.join("generated");
    let c_path = generated_dir.join(format!("{}__generated.c", stem));
    let ir_path = generated_dir.join(format!("{}.tir", stem));

    let mut units: Vec<IrUnit> = Vec::new();
    let mut program: crate::tir::Program;
    let mut units_loaded_from_cache = false;

    if all_sources_hit {
        // Fast incremental path: reload every per-file IR unit from cache.
        // A `--check` run can stop here; builds merge and optimize the cached
        // units before regenerating C if the generated file is missing.
        let mut loaded_ok = true;
        let mut loaded = Vec::new();
        for unit in &source_units {
            match ir::load_unit(&ir_cache_dir, &unit.key, &unit.hash, &new_cache.config) {
                Some(u) => loaded.push(u),
                None => {
                    loaded_ok = false;
                    break;
                }
            }
        }
        if loaded_ok {
            let global_key = manifest_key("src", ir::GLOBAL_UNIT);
            let global_src_hash = old_cache.get(&global_key).map(|s| s.to_string());
            match global_src_hash.and_then(|h| {
                ir::load_unit(&ir_cache_dir, ir::GLOBAL_UNIT, &h, &new_cache.config)
            }) {
                Some(global) => {
                    loaded.push(global);
                    units = loaded;
                    units_loaded_from_cache = true;
                }
                None => loaded_ok = false,
            }
        }
        let _ = loaded_ok;
    }

    if units_loaded_from_cache {
        for unit in &source_units {
            ui.step(
                src_prefix,
                false,
                StepState::Cached,
                &format!("Compile \"{}\" (cache hit)", unit.display),
            );
        }
        program = ir::merge(units.clone());
        ir::optimize_for_build(&mut program, options.test_mode);
    } else {
        // Print per-file progress based on source fingerprint hits.
        for unit in &source_units {
            let hit = *source_hits.get(&unit.key).unwrap_or(&false);
            let state = if hit {
                StepState::Cached
            } else {
                StepState::Done
            };
            let note = if hit { "cache hit" } else { "cache miss" };
            ui.step(
                src_prefix,
                false,
                state,
                &format!("Compile \"{}\" ({})", unit.display, note),
            );
        }
        let program_fresh = checker::check(&tree).map_err(|d| d.render_context())?;

        let mut fresh_units = ir::split(program_fresh);
        // Files that produce no TIR items (comments/imports/const-only modules)
        // still get an empty cached unit so the fast path can hit later.
        for su in &source_units {
            if !fresh_units.iter().any(|u| u.unit == su.key) {
                fresh_units.push(IrUnit::new(
                    su.key.clone(),
                    crate::tir::Program::default(),
                ));
            }
        }
        let combined_src_hash = {
            let mut text = String::new();
            for unit in &source_units {
                text.push_str(&unit.key);
                text.push('\t');
                text.push_str(&unit.hash);
                text.push('\n');
            }
            ir::hash_bytes(text.as_bytes())
        };
        let mut unit_by_key: HashMap<String, &SourceUnit> = source_units
            .iter()
            .map(|u| (u.key.clone(), u))
            .collect();
        let global_src_hash_key = manifest_key("src", ir::GLOBAL_UNIT);
        new_cache.set(global_src_hash_key, combined_src_hash.clone());

        let mut merged_units: Vec<IrUnit> = Vec::new();
        let mut seen_ir_keys = std::collections::HashSet::new();
        for fresh in fresh_units {
            let (src_hash, cache_conf) = if fresh.unit == ir::GLOBAL_UNIT {
                (combined_src_hash.clone(), new_cache.config.clone())
            } else {
                match unit_by_key.remove(&fresh.unit) {
                    Some(u) => (u.hash.clone(), new_cache.config.clone()),
                    None => {
                        // Should not happen, but keep unknown units cacheable.
                        (ir::hash_bytes(fresh.unit.as_bytes()), new_cache.config.clone())
                    }
                }
            };
            let fresh_ir_hash = ir::unit_hash(&fresh)?;
            let ir_manifest_key = manifest_key("ir", &fresh.unit);
            seen_ir_keys.insert(ir_manifest_key.clone());
            let mut reuse = false;
            if old_cache.get(&ir_manifest_key) == Some(fresh_ir_hash.as_str()) {
                if let Some(cached) = ir::load_unit(&ir_cache_dir, &fresh.unit, &src_hash, &cache_conf)
                {
                    merged_units.push(cached);
                    reuse = true;
                }
            }
            if !reuse {
                ir::save_unit(&ir_cache_dir, &src_hash, &cache_conf, &fresh)?;
                merged_units.push(fresh);
            }
            new_cache.set(ir_manifest_key, fresh_ir_hash);
        }
        new_cache
            .files
            .retain(|k, _| !k.starts_with("ir:") || seen_ir_keys.contains(k));
        units = merged_units;
        program = ir::merge(units.clone());
        ir::optimize_for_build(&mut program, options.test_mode);
    }

    if options.emit_ir {
        fs::create_dir_all(&generated_dir)
            .map_err(|e| format!("error: could not create build directory: {}", e))?;
        fs::write(&ir_path, format!("{:#?}\n", program))
            .map_err(|e| format!("error: could not write `{}`: {}", ir_path.display(), e))?;
        ui.step(
            src_prefix,
            false,
            StepState::Done,
            &format!("Write IR ({})", rel_display(&ir_path, &work_dir)),
        );
    }

    write_build_info(
        &options,
        &root,
        &work_dir,
        &root_dir,
        mode,
        &search_paths,
    )?;

    let c_impl_sources: Vec<PathBuf> = program
        .c_impls
        .iter()
        .map(PathBuf::from)
        .collect();
    for path in &c_impl_sources {
        if !path.is_file() {
            return Err(format!(
                "error: `@impl` C file `{}` was not found",
                path.display()
            ));
        }
    }

    if let Some(header_opt) = &options.emit_header {
        let header_path = if header_opt.as_os_str().is_empty() {
            match &options.output {
                Some(out) => out.with_extension("h"),
                None => root_dir.join(format!("{}.h", stem)),
            }
        } else {
            header_opt.clone()
        };
        if let Some(parent) = header_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("error: could not create header directory: {}", e))?;
            }
        }
        let guard_stem = header_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(stem.as_str());
        let header = codegen::generate_header(&program, guard_stem)
            .map_err(|d| d.render_context())?;
        fs::write(&header_path, header)
            .map_err(|e| format!("error: could not write `{}`: {}", header_path.display(), e))?;
        println!("Generated C header: {}", header_path.display());
    }

    if options.check_only {
        new_cache.save(&cache_path)?;
        ui.finish(src_prefix, true);
        println!();
        println!("Check successful.");
        return Ok(0);
    }

    let mut impl_changed = false;
    let mut seen_impl_keys = std::collections::HashSet::new();
    for path in &c_impl_sources {
        let h = hash_file(path)?;
        let key = manifest_key("impl", &path.display().to_string());
        if old_cache.file_changed(&key, &h) {
            impl_changed = true;
        }
        seen_impl_keys.insert(key.clone());
        new_cache.set(key, h);
    }
    for key in old_cache.files.keys() {
        if key.starts_with("impl:") && !seen_impl_keys.contains(key) {
            impl_changed = true;
            break;
        }
    }
    new_cache.files.retain(|k, _| {
        !k.starts_with("impl:") || seen_impl_keys.contains(k)
    });

    let c_manifest_key = manifest_key("c", &c_path.display().to_string());
    let mut c_changed = config_changed || runtime_changed || !units_loaded_from_cache;
    if units_loaded_from_cache && c_path.exists() {
        if let Some(c_hash) = old_cache.get(&c_manifest_key).map(|s| s.to_string()) {
            new_cache.set(c_manifest_key.clone(), c_hash);
            c_changed = false;
        }
    }
    if c_changed || !c_path.exists() {
        ui.step(
            src_prefix,
            false,
            StepState::Done,
            &format!("Generating code ({})", rel_display(&c_path, &work_dir)),
        );
        fs::create_dir_all(&generated_dir)
            .map_err(|e| format!("error: could not create build directory: {}", e))?;
        let no_main = options.emit_obj || options.library.is_some();
        let c_source = codegen::generate(&program, options.test_mode, no_main)
            .map_err(|d| d.render_context())?;
        let c_hash = ir::hash_bytes(c_source.as_bytes());
        let changed_against_manifest = old_cache.file_changed(&c_manifest_key, &c_hash);
        let needs_write = changed_against_manifest || !c_path.exists();
        new_cache.set(c_manifest_key.clone(), c_hash);
        if needs_write {
            fs::write(&c_path, &c_source)
                .map_err(|e| format!("error: could not write `{}`: {}", c_path.display(), e))?;
        }
        c_changed = needs_write;
        if options.emit_c {
            println!("Generated C: {}", c_path.display());
        }
    } else {
        ui.step(
            src_prefix,
            false,
            StepState::Cached,
            &format!("Generating code ({})", rel_display(&c_path, &work_dir)),
        );
        if options.emit_c {
            println!("Generated C: {}", c_path.display());
        }
    }

    let c_display = rel_display(&c_path, &work_dir);
    if let Some(kind) = options.library {
        let built_lib = generated_dir.join(library_built_name(&stem, kind));
        let final_lib = options
            .output
            .clone()
            .unwrap_or_else(|| root_dir.join(library_output_name(&stem, kind)));
        let needs_build = c_changed || runtime_changed || config_changed || impl_changed || !built_lib.exists();
        if needs_build {
            ui.step(
                src_prefix,
                false,
                StepState::Done,
                &format!(
                    "Compile \"{}\" ({} library)",
                    c_display,
                    kind.name()
                ),
            );
            compile_library(
                &c_path,
                &built_lib,
                &build_dir,
                &runtime,
                &options,
                &program.links,
                &c_impl_sources,
                kind,
            )?;
        } else {
            ui.step(
                src_prefix,
                false,
                StepState::Cached,
                &format!("Compile \"{}\" (cache hit)", c_display),
            );
        }
        ui.finish(src_prefix, true);
        ui.section("", "Install binaries", true);
        let copied = install_file(&built_lib, &final_lib)?;
        let display_to = final_lib
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| final_lib.display().to_string());
        ui.step(
            "    ",
            false,
            if copied { StepState::Done } else { StepState::Cached },
            &format!(
                "Copy {} -> {}",
                rel_display(&built_lib, &work_dir),
                display_to
            ),
        );
        if cfg!(windows) && kind == LibraryKind::Shared {
            let import_src = build_dir
                .join("library_objects")
                .join(format!("{}__generated.lib", stem));
            if import_src.is_file() {
                let import_dst = final_lib.with_extension("lib");
                let copied_import = install_file(&import_src, &import_dst)?;
                let import_name = import_dst
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| import_dst.display().to_string());
                ui.step(
                    "    ",
                    false,
                    if copied_import {
                        StepState::Done
                    } else {
                        StepState::Cached
                    },
                    &format!(
                        "Copy {} -> {}",
                        rel_display(&import_src, &work_dir),
                        import_name
                    ),
                );
            }
        }
        ui.finish("    ", true);
        new_cache.save(&cache_path)?;
        if options.verbose {
            println!();
            println!("Target: {}", options.target.as_deref().unwrap_or("native"));
            println!("Mode: {}", mode);
            println!("Backend: C17");
            println!("Library: {} ({})", kind.name(), final_lib.display());
        }
        return Ok(0);
    }
    if options.emit_obj {
        let obj_suffix = if cfg!(windows) { "obj" } else { "o" };
        let built_obj = generated_dir.join(format!("{}__generated.{}", stem, obj_suffix));
        let final_obj = options
            .output
            .clone()
            .unwrap_or_else(|| root_dir.join(format!("{}.{}", stem, obj_suffix)));
        let needs_compile = c_changed || runtime_changed || config_changed || !built_obj.exists();
        if needs_compile {
            ui.step(
                src_prefix,
                false,
                StepState::Done,
                &format!("Compile \"{}\"", c_display),
            );
            compile_object(&c_path, &built_obj, &runtime, &options)?;
        } else {
            ui.step(
                src_prefix,
                false,
                StepState::Cached,
                &format!("Compile \"{}\" (cache hit)", c_display),
            );
        }
        ui.finish(src_prefix, true);
        ui.section("", "Install binaries", true);
        let copied = install_file(&built_obj, &final_obj)?;
        let display_to = final_obj
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| final_obj.display().to_string());
        ui.step(
            "    ",
            false,
            if copied { StepState::Done } else { StepState::Cached },
            &format!("Copy {} -> {}", rel_display(&built_obj, &work_dir), display_to),
        );
        ui.finish("    ", true);
        new_cache.save(&cache_path)?;
        return Ok(0);
    }

    let exe_suffix = if cfg!(windows) { "exe" } else { "" };
    let built_exe = if exe_suffix.is_empty() {
        generated_dir.join(format!("{}__generated", stem))
    } else {
        generated_dir.join(format!("{}__generated.{}", stem, exe_suffix))
    };
    let final_exe = options.output.clone().unwrap_or_else(|| {
        if exe_suffix.is_empty() {
            root_dir.join(&stem)
        } else {
            root_dir.join(format!("{}.{}", stem, exe_suffix))
        }
    });
    let needs_link = c_changed || runtime_changed || config_changed || impl_changed || !built_exe.exists();
    if needs_link {
        ui.step(
            src_prefix,
            false,
            StepState::Done,
            &format!("Compile \"{}\"", c_display),
        );
        compile_c(
            &c_path,
            &built_exe,
            &build_dir,
            &runtime,
            &options,
            &program.links,
            &c_impl_sources,
        )?;
    } else {
        ui.step(
            src_prefix,
            false,
            StepState::Cached,
            &format!("Compile \"{}\" (cache hit)", c_display),
        );
    }
    ui.finish(src_prefix, true);

    // --- Install binaries ---
    ui.section("", "Install binaries", true);
    let copied = install_file(&built_exe, &final_exe)?;
    let display_to = final_exe
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| final_exe.display().to_string());
    ui.step(
        "    ",
        false,
        if copied || needs_link {
            StepState::Done
        } else {
            StepState::Cached
        },
        &format!(
            "Copy {} -> {}",
            rel_display(&built_exe, &work_dir),
            display_to
        ),
    );
    ui.finish("    ", true);
    new_cache.save(&cache_path)?;

    if options.verbose {
        println!();
        println!("Target: {}", options.target.as_deref().unwrap_or("native"));
        println!("Mode: {}", mode);
        println!("Backend: C17");
        println!("Output: {}", final_exe.display());
    }

    if options.test_mode {
        let tests: Vec<(String, String)> = program
            .fns
            .iter()
            .filter(|f| f.is_test)
            .map(|f| (f.name.clone(), f.source_name.clone()))
            .collect();
        if tests.is_empty() {
            println!();
            println!("No tests found.");
            return Ok(0);
        }
        println!();
        let mut passed = 0;
        let mut failed = 0;
        for (c_name, source_name) in &tests {
            let status = Command::new(&final_exe)
                .arg(c_name)
                .current_dir(&root_dir)
                .status()
                .map_err(|e| format!("error: could not run test executable: {}", e))?;
            if status.success() {
                println!("PASS {}", source_name);
                passed += 1;
            } else {
                println!("FAIL {}", source_name);
                failed += 1;
            }
        }
        println!("\n{} passed, {} failed", passed, failed);
        return Ok(if failed > 0 { 1 } else { 0 });
    }

    if options.run {
        println!();
        let status = Command::new(&final_exe)
            .current_dir(&root_dir)
            .status()
            .map_err(|e| format!("error: could not run `{}`: {}", final_exe.display(), e))?;
        return Ok(status.code().unwrap_or(1));
    }
    Ok(0)
}

fn install_file(from: &Path, to: &Path) -> Result<bool, String> {
    let same = match (from.canonicalize(), to.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => from == to,
    };
    if same {
        return Ok(false);
    }
    if to.is_file() {
        if let (Ok(a), Ok(b)) = (fs::read(from), fs::read(to)) {
            if a == b {
                return Ok(false);
            }
        }
    }
    if let Some(parent) = to.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("error: could not create `{}`: {}", parent.display(), e))?;
        }
    }
    fs::copy(from, to).map_err(|e| {
        format!(
            "error: could not copy `{}` to `{}`: {}",
            from.display(),
            to.display(),
            e
        )
    })?;
    Ok(true)
}
/// Module search order: `--module-path` flags, then `IRON_PATH`
/// (platform path separator), then an optional `modules/` directory next to
/// the root file.
fn effective_module_paths(options: &Options, root_dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = options.module_paths.clone();
    if let Ok(env_paths) = std::env::var("IRON_PATH") {
        for part in std::env::split_paths(&env_paths) {
            if !part.as_os_str().is_empty() {
                paths.push(part);
            }
        }
    }
    let local_modules = root_dir.join("modules");
    if local_modules.is_dir() {
        paths.push(local_modules);
    }
    // Make relative paths independent of the process working directory.
    paths
        .into_iter()
        .map(|p| {
            if p.is_absolute() {
                p
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(&p))
                    .unwrap_or(p)
            }
        })
        .collect()
}

fn compute_stem(root: &Path, output: Option<&Path>) -> String {
    if let Some(output) = output {
        return output
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "app".to_string());
    }
    let stem = root
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "app".to_string());
    if stem == "root" {
        root.parent()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or(stem)
    } else {
        stem
    }
}

fn find_runtime_dir() -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("IRON_RUNTIME") {
        candidates.push(PathBuf::from(dir));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("runtime"));
            candidates.push(dir.join("..").join("runtime"));
            candidates.push(dir.join("..").join("..").join("runtime"));
        }
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("runtime"),
    );
    for candidate in candidates {
        if candidate.join("include").join("ironrt.h").is_file() {
            return Ok(candidate);
        }
    }
    Err("error: could not locate the Iron runtime (`ironrt`); set IRON_RUNTIME".to_string())
}

fn library_built_name(stem: &str, kind: LibraryKind) -> String {
    match kind {
        LibraryKind::Static => {
            if cfg!(windows) {
                format!("{}__generated.lib", stem)
            } else {
                format!("lib{}__generated.a", stem)
            }
        }
        LibraryKind::Shared => {
            if cfg!(windows) {
                // Keep the DLL basename equal to the final output name so the
                // generated import library references the installed DLL.
                format!("{}.dll", stem)
            } else if cfg!(target_os = "macos") {
                format!("lib{}__generated.dylib", stem)
            } else {
                format!("lib{}__generated.so", stem)
            }
        }
    }
}

fn library_output_name(stem: &str, kind: LibraryKind) -> String {
    match kind {
        LibraryKind::Static => {
            if cfg!(windows) {
                format!("{}.lib", stem)
            } else {
                format!("lib{}.a", stem)
            }
        }
        LibraryKind::Shared => {
            if cfg!(windows) {
                format!("{}.dll", stem)
            } else if cfg!(target_os = "macos") {
                format!("lib{}.dylib", stem)
            } else {
                format!("lib{}.so", stem)
            }
        }
    }
}

fn impl_object_path(build_dir: &Path, src: &Path) -> PathBuf {
    let dir = build_dir.join("c_impl_objects");
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("impl");
    let sanitized: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let hash = ir::hash_bytes(src.to_string_lossy().as_bytes());
    let ext = if cfg!(windows) { "obj" } else { "o" };
    dir.join(format!("{}_{}.{}", sanitized, &hash[..12], ext))
}

fn compile_impl_cc(
    cc: &str,
    src: &Path,
    obj: &Path,
    runtime: &Path,
    options: &Options,
    lto: bool,
    debug_info: bool,
    pic: bool,
) -> Result<(), String> {
    if let Some(parent) = obj.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("error: could not create `{}`: {}", parent.display(), e))?;
        }
    }
    let mut cmd = Command::new(cc);
    cmd.arg("-std=c17");
    cmd.arg(if options.release { "-O3" } else { "-O0" });
    cmd.arg("-Wall");
    if lto && options.release {
        cmd.arg("-flto");
    }
    if debug_info && !options.release {
        cmd.arg("-g");
    }
    if pic {
        cmd.arg("-fPIC");
    }
    cmd.arg("-I").arg(runtime.join("include"));
    if options.leak_check {
        cmd.arg("-DIRON_TRACK_ALLOC");
    }
    cmd.arg("-c").arg(src).arg("-o").arg(obj);
    let status = cmd
        .stdout(Stdio::null())
        .status()
        .map_err(|e| format!("error: could not invoke `{}`: {}", cc, e))?;
    if success(&status) {
        Ok(())
    } else {
        Err("error: the C compiler failed".to_string())
    }
}

fn compile_impl_msvc(
    msvc: &Msvc,
    src: &Path,
    obj: &Path,
    runtime: &Path,
    options: &Options,
    lto: bool,
) -> Result<(), String> {
    if let Some(parent) = obj.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("error: could not create `{}`: {}", parent.display(), e))?;
        }
    }
    let mut cl: Vec<String> = vec![
        quote(&msvc.cl.to_string_lossy()),
        "/nologo".into(),
        "/std:c17".into(),
        "/utf-8".into(),
        "/W3".into(),
        if options.release { "/O2".into() } else { "/Od".into() },
        format!("/I{}", quote(&runtime.join("include").to_string_lossy())),
    ];
    if lto && options.release {
        cl.push("/GL".into());
    }
    if options.leak_check {
        cl.push("/DIRON_TRACK_ALLOC".into());
    }
    cl.push("/c".into());
    cl.push(quote(&src.to_string_lossy()));
    cl.push(format!("/Fo:{}", quote(&obj.to_string_lossy())));
    let bat = obj.with_extension("bat");
    let script = format!(
        "@echo off\r\ncall \"{}\" >nul\r\nif errorlevel 1 exit /b 1\r\n{}\r\nif errorlevel 1 exit /b 1\r\n",
        msvc.vcvars.display(),
        cl.join(" ")
    );
    fs::write(&bat, script)
        .map_err(|e| format!("error: could not write compiler script: {}", e))?;
    let status = Command::new("cmd")
        .args(["/C", &bat.to_string_lossy()])
        .stdout(Stdio::null())
        .status()
        .map_err(|e| format!("error: could not invoke MSVC: {}", e))?;
    if success(&status) {
        Ok(())
    } else {
        Err("error: the C compiler failed".to_string())
    }
}

fn compile_library(
    c_path: &Path,
    out_path: &Path,
    build_dir: &Path,
    runtime: &Path,
    options: &Options,
    links: &[String],
    impl_sources: &[PathBuf],
    kind: LibraryKind,
) -> Result<(), String> {
    if let Ok(cc) = std::env::var("IRON_CC") {
        return compile_library_cc(
            &cc, c_path, out_path, build_dir, runtime, options, links, impl_sources, kind,
        );
    }
    if cfg!(windows) {
        let msvc = find_msvc()?;
        return compile_library_msvc(
            &msvc, c_path, out_path, build_dir, runtime, options, links, impl_sources, kind,
        );
    }
    for cc in ["cc", "clang", "gcc"] {
        if which(cc) {
            return compile_library_cc(
                cc, c_path, out_path, build_dir, runtime, options, links, impl_sources, kind,
            );
        }
    }
    Err("error: no C compiler found; install clang/gcc or set IRON_CC".to_string())
}

fn compile_library_cc(
    cc: &str,
    c_path: &Path,
    out_path: &Path,
    build_dir: &Path,
    runtime: &Path,
    options: &Options,
    links: &[String],
    impl_sources: &[PathBuf],
    kind: LibraryKind,
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("error: could not create `{}`: {}", parent.display(), e))?;
        }
    }
    let objects = build_dir.join("library_objects");
    fs::create_dir_all(&objects)
        .map_err(|e| format!("error: could not create library object directory: {}", e))?;
    let mut sources = vec![c_path.to_path_buf()];
    let mut runtime_srcs = runtime_sources(runtime)?;
    runtime_srcs.sort();
    sources.extend(runtime_srcs);
    let mut objects_out = Vec::new();
    for src in &sources {
        let stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "source".to_string());
        let obj = objects.join(format!("{}.o", stem));
        let mut cmd = Command::new(cc);
        cmd.arg("-std=c17");
        cmd.arg(if options.release { "-O3" } else { "-O0" });
        cmd.arg("-Wall");
        cmd.arg("-fPIC");
        if options.leak_check {
            cmd.arg("-DIRON_TRACK_ALLOC");
        }
        cmd.arg("-I").arg(runtime.join("include"));
        cmd.arg("-c").arg(src).arg("-o").arg(&obj);
        let status = cmd
            .stdout(Stdio::null())
            .status()
            .map_err(|e| format!("error: could not invoke `{}`: {}", cc, e))?;
        if !success(&status) {
            return Err("error: the C compiler failed".to_string());
        }
        objects_out.push(obj);
    }
    for src in impl_sources {
        let obj = impl_object_path(build_dir, src);
        compile_impl_cc(cc, src, &obj, runtime, options, false, false, true)?;
        objects_out.push(obj);
    }
    match kind {
        LibraryKind::Static => {
            let _ = fs::remove_file(out_path);
            let ar = std::env::var("IRON_AR").unwrap_or_else(|_| "ar".to_string());
            let mut cmd = Command::new(&ar);
            cmd.arg("rcs").arg(out_path);
            for obj in &objects_out {
                cmd.arg(obj);
            }
            let status = cmd
                .stdout(Stdio::null())
                .status()
                .map_err(|e| format!("error: could not invoke `{}`: {}", ar, e))?;
            if !success(&status) {
                return Err("error: the archiver failed".to_string());
            }
        }
        LibraryKind::Shared => {
            let mut cmd = Command::new(cc);
            if cfg!(target_os = "macos") {
                cmd.arg("-dynamiclib");
            } else {
                cmd.arg("-shared");
            }
            cmd.arg("-o").arg(out_path);
            for obj in &objects_out {
                cmd.arg(obj);
            }
            for dir in &options.link_paths {
                cmd.arg("-L").arg(dir);
            }
            for lib in links.iter().chain(options.link_libs.iter()) {
                cmd.arg(format!("-l{}", lib));
            }
            if cfg!(windows) {
                cmd.arg("-lws2_32");
            }
            if !cfg!(windows) {
                cmd.arg("-lm");
            }
            let status = cmd
                .stdout(Stdio::null())
                .status()
                .map_err(|e| format!("error: could not invoke `{}`: {}", cc, e))?;
            if !success(&status) {
                return Err("error: the C compiler failed".to_string());
            }
        }
    }
    Ok(())
}

fn compile_library_msvc(
    msvc: &Msvc,
    c_path: &Path,
    out_path: &Path,
    build_dir: &Path,
    runtime: &Path,
    options: &Options,
    links: &[String],
    impl_sources: &[PathBuf],
    kind: LibraryKind,
) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("error: could not create `{}`: {}", parent.display(), e))?;
        }
    }
    let objects = build_dir.join("library_objects");
    fs::create_dir_all(&objects)
        .map_err(|e| format!("error: could not create library object directory: {}", e))?;
    let mut runtime_srcs = runtime_sources(runtime)?;
    runtime_srcs.sort();
    let mut cl: Vec<String> = vec![
        quote(&msvc.cl.to_string_lossy()),
        "/nologo".into(),
        "/std:c17".into(),
        "/utf-8".into(),
        "/W3".into(),
        if options.release { "/O2".into() } else { "/Od".into() },
        format!("/I{}", quote(&runtime.join("include").to_string_lossy())),
    ];
    if options.leak_check {
        cl.push("/DIRON_TRACK_ALLOC".into());
    }
    let mut impl_objects: Vec<PathBuf> = Vec::new();
    for src in impl_sources {
        let obj = impl_object_path(build_dir, src);
        compile_impl_msvc(msvc, src, &obj, runtime, options, false)?;
        impl_objects.push(obj);
    }
    match kind {
        LibraryKind::Static => {
            cl.push("/c".into());
            cl.push(quote(&c_path.to_string_lossy()));
            for src in &runtime_srcs {
                cl.push(quote(&src.to_string_lossy()));
            }
            cl.push(format!("/Fo:{}\\", quote(&objects.to_string_lossy())));
            let mut obj_paths = vec![objects.join(format!(
                "{}.obj",
                c_path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "generated".to_string())
            ))];
            for src in &runtime_srcs {
                obj_paths.push(objects.join(format!(
                    "{}.obj",
                    src.file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "source".to_string())
                )));
            }
            obj_paths.extend(impl_objects.iter().cloned());
            let mut lib_cmd = format!("lib /nologo /OUT:{}", quote(&out_path.to_string_lossy()));
            for obj in &obj_paths {
                lib_cmd.push(' ');
                lib_cmd.push_str(&quote(&obj.to_string_lossy()));
            }
            let script = format!(
                "@echo off\r\ncall \"{}\" >nul\r\nif errorlevel 1 exit /b 1\r\n{}\r\nif errorlevel 1 exit /b 1\r\n{}\r\n",
                msvc.vcvars.display(),
                cl.join(" "),
                lib_cmd
            );
            let bat = build_dir.join("compile_library.bat");
            fs::write(&bat, script)
                .map_err(|e| format!("error: could not write compiler script: {}", e))?;
            let status = Command::new("cmd")
                .args(["/C", &bat.to_string_lossy()])
                .stdout(Stdio::null())
                .status()
                .map_err(|e| format!("error: could not invoke MSVC: {}", e))?;
            if success(&status) {
                Ok(())
            } else {
                Err("error: the C compiler failed".to_string())
            }
        }
        LibraryKind::Shared => {
            cl.push("/LD".into());
            cl.push("/DIRON_BUILD_SHARED".into());
            cl.push(quote(&c_path.to_string_lossy()));
            for src in &runtime_srcs {
                cl.push(quote(&src.to_string_lossy()));
            }
            for obj in &impl_objects {
                cl.push(quote(&obj.to_string_lossy()));
            }
            for lib in links.iter().chain(options.link_libs.iter()) {
                if lib.ends_with(".lib") || lib.ends_with(".a") || lib.ends_with(".so") {
                    cl.push(quote(lib));
                } else {
                    cl.push(format!("{}.lib", lib));
                }
            }
            cl.push("ws2_32.lib".into());
            cl.push(format!("/Fe:{}", quote(&out_path.to_string_lossy())));
            cl.push(format!("/Fo:{}\\", quote(&objects.to_string_lossy())));
            cl.push("/link".into());
            cl.push(format!("/OUT:{}", quote(&out_path.to_string_lossy())));
            for dir in &options.link_paths {
                cl.push(format!("/LIBPATH:{}", quote(&dir.to_string_lossy())));
            }
            cl.push(format!(
                "/IMPLIB:{}",
                quote(
                    &objects
                        .join(format!(
                            "{}.lib",
                            c_path
                                .file_stem()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| "generated".to_string())
                        ))
                        .to_string_lossy()
                )
            ));
            let script = format!(
                "@echo off\r\ncall \"{}\" >nul\r\nif errorlevel 1 exit /b 1\r\n{}\r\nif errorlevel 1 exit /b 1\r\n",
                msvc.vcvars.display(),
                cl.join(" ")
            );
            let bat = build_dir.join("compile_library.bat");
            fs::write(&bat, script)
                .map_err(|e| format!("error: could not write compiler script: {}", e))?;
            let status = Command::new("cmd")
                .args(["/C", &bat.to_string_lossy()])
                .stdout(Stdio::null())
                .status()
                .map_err(|e| format!("error: could not invoke MSVC: {}", e))?;
            if success(&status) {
                Ok(())
            } else {
                Err("error: the C compiler failed".to_string())
            }
        }
    }
}

fn compile_object(
    c_path: &Path,
    obj_path: &Path,
    runtime: &Path,
    options: &Options,
) -> Result<(), String> {
    if let Some(parent) = obj_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("error: could not create `{}`: {}", parent.display(), e))?;
        }
    }
    if let Ok(cc) = std::env::var("IRON_CC") {
        let status = Command::new(&cc)
            .arg("-std=c17")
            .arg(if options.release { "-O2" } else { "-O0" })
            .arg("-I")
            .arg(runtime.join("include"))
            .arg("-c")
            .arg(c_path)
            .arg("-o")
            .arg(obj_path)
            .stdout(Stdio::null())
            .status()
            .map_err(|e| format!("error: could not invoke `{}`: {}", cc, e))?;
        return if success(&status) {
            Ok(())
        } else {
            Err("error: the C compiler failed".to_string())
        };
    }
    if cfg!(windows) {
        let msvc = find_msvc()?;
        let bat = std::env::temp_dir().join(format!("iron_obj_{}.bat", std::process::id()));
        let _ = std::fs::create_dir_all(msvc.vcvars.parent().unwrap_or(Path::new(".")));
        let script = format!(
            "@echo off\r\ncall \"{}\" >nul\r\n{} /nologo /std:c17 /utf-8 /W3 {} /I\"{}\" /c \"{}\" /Fo:\"{}\"\r\n",
            msvc.vcvars.display(),
            quote(&msvc.cl.to_string_lossy()),
            if options.release { "/O2" } else { "/Od" },
            runtime.join("include").display(),
            c_path.display(),
            obj_path.display()
        );
        std::fs::write(&bat, script)
            .map_err(|e| format!("error: could not write compiler script: {}", e))?;
        let status = Command::new("cmd")
            .args(["/C", &bat.to_string_lossy()])
            .stdout(Stdio::null())
            .status()
            .map_err(|e| format!("error: could not invoke MSVC: {}", e))?;
        let _ = std::fs::remove_file(&bat);
        return if success(&status) {
            Ok(())
        } else {
            Err("error: the C compiler failed".to_string())
        };
    }
    for cc in ["cc", "clang", "gcc"] {
        if which(cc) {
            let status = Command::new(cc)
                .arg("-std=c17")
                .arg(if options.release { "-O2" } else { "-O0" })
                .arg("-I")
                .arg(runtime.join("include"))
                .arg("-c")
                .arg(c_path)
                .arg("-o")
                .arg(obj_path)
                .stdout(Stdio::null())
                .status()
                .map_err(|e| format!("error: could not invoke `{}`: {}", cc, e))?;
            return if success(&status) {
                Ok(())
            } else {
                Err("error: the C compiler failed".to_string())
            };
        }
    }
    Err("error: no C compiler found; install clang/gcc or set IRON_CC".to_string())
}

fn compile_c(
    c_path: &Path,
    exe_path: &Path,
    build_dir: &Path,
    runtime: &Path,
    options: &Options,
    links: &[String],
    impl_sources: &[PathBuf],
) -> Result<(), String> {
    if let Ok(cc) = std::env::var("IRON_CC") {
        return compile_with_cc(
            &cc,
            c_path,
            exe_path,
            build_dir,
            runtime,
            options,
            links,
            impl_sources,
            !cfg!(windows),
        );
    }
    if cfg!(windows) {
        let cl = find_msvc()?;
        return compile_with_msvc(
            &cl,
            c_path,
            exe_path,
            build_dir,
            runtime,
            options,
            links,
            impl_sources,
        );
    }
    for cc in ["cc", "clang", "gcc"] {
        if which(cc) {
            return compile_with_cc(
                cc,
                c_path,
                exe_path,
                build_dir,
                runtime,
                options,
                links,
                impl_sources,
                true,
            );
        }
    }
    Err("error: no C compiler found; install clang/gcc or set IRON_CC".to_string())
}

fn compile_with_cc(
    cc: &str,
    c_path: &Path,
    exe_path: &Path,
    build_dir: &Path,
    runtime: &Path,
    options: &Options,
    links: &[String],
    impl_sources: &[PathBuf],
    add_math: bool,
) -> Result<(), String> {
    let mut impl_objects: Vec<PathBuf> = Vec::new();
    for src in impl_sources {
        let obj = impl_object_path(build_dir, src);
        compile_impl_cc(
            cc,
            src,
            &obj,
            runtime,
            options,
            options.release,
            !options.release,
            false,
        )?;
        impl_objects.push(obj);
    }
    let mut cmd = Command::new(cc);
    cmd.arg("-std=c17");
    cmd.arg(if options.release { "-O3" } else { "-O0" });
    cmd.arg("-Wall");
    if options.release {
        cmd.arg("-flto");
    }
    if !options.release {
        cmd.arg("-g");
    }
    cmd.arg("-I").arg(runtime.join("include"));
    if options.leak_check {
        cmd.arg("-DIRON_TRACK_ALLOC");
    }
    for dir in &options.link_paths {
        cmd.arg("-L").arg(dir);
    }
    cmd.arg(c_path);
    let mut runtime_sources = runtime_sources(runtime)?;
    runtime_sources.sort();
    for src in runtime_sources {
        cmd.arg(src);
    }
    for obj in &impl_objects {
        cmd.arg(obj);
    }
    cmd.arg("-o").arg(exe_path);
    for lib in links {
        cmd.arg(format!("-l{}", lib));
    }
    for lib in &options.link_libs {
        cmd.arg(format!("-l{}", lib));
    }
    if cfg!(windows) {
        cmd.arg("-lws2_32");
    }
    if add_math {
        cmd.arg("-lm");
    }
    let status = cmd
        .stdout(Stdio::null())
        .status()
        .map_err(|e| format!("error: could not invoke `{}`: {}", cc, e))?;
    if success(&status) {
        Ok(())
    } else {
        Err("error: the C compiler failed".to_string())
    }
}

struct Msvc {
    cl: PathBuf,
    vcvars: PathBuf,
}

fn find_msvc() -> Result<Msvc, String> {
    let vswhere = PathBuf::from(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
    if !vswhere.is_file() {
        return Err("error: could not find Visual Studio (`vswhere.exe`); set IRON_CC to a C compiler".to_string());
    }
    let output = Command::new(&vswhere)
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ])
        .output()
        .map_err(|e| format!("error: could not run vswhere: {}", e))?;
    let install = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if install.is_empty() {
        return Err("error: no Visual Studio C++ toolchain installed".to_string());
    }
    let install = PathBuf::from(install);
    let vcvars = install
        .join("VC")
        .join("Auxiliary")
        .join("Build")
        .join("vcvars64.bat");
    if !vcvars.is_file() {
        return Err(format!(
            "error: could not find `{}`",
            vcvars.display()
        ));
    }
    let tools = install.join("VC").join("Tools").join("MSVC");
    let mut cl = None;
    if let Ok(entries) = std::fs::read_dir(&tools) {
        let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        versions.sort();
        versions.reverse();
        for version in versions {
            let candidate = version.join("bin").join("Hostx64").join("x64").join("cl.exe");
            if candidate.is_file() {
                cl = Some(candidate);
                break;
            }
        }
    }
    let cl = cl.ok_or_else(|| "error: could not find `cl.exe`".to_string())?;
    Ok(Msvc { cl, vcvars })
}

fn compile_with_msvc(
    msvc: &Msvc,
    c_path: &Path,
    exe_path: &Path,
    build_dir: &Path,
    runtime: &Path,
    options: &Options,
    links: &[String],
    impl_sources: &[PathBuf],
) -> Result<(), String> {
    let objects = build_dir.join("objects");
    std::fs::create_dir_all(&objects)
        .map_err(|e| format!("error: could not create object directory: {}", e))?;
    let mut impl_objects: Vec<PathBuf> = Vec::new();
    for src in impl_sources {
        let obj = impl_object_path(build_dir, src);
        compile_impl_msvc(msvc, src, &obj, runtime, options, options.release)?;
        impl_objects.push(obj);
    }
    let mut cl: Vec<String> = vec![
        quote(&msvc.cl.to_string_lossy()),
        "/nologo".into(),
        "/std:c17".into(),
        "/utf-8".into(),
        "/W3".into(),
        if options.release { "/O2".into() } else { "/Od".into() },
        format!("/I{}", quote(&runtime.join("include").to_string_lossy())),
        quote(&c_path.to_string_lossy()),
    ];
    if options.release {
        cl.push("/GL".into());
    }
    let mut runtime_sources = runtime_sources(runtime)?;
    runtime_sources.sort();
    for src in runtime_sources {
        cl.push(quote(&src.to_string_lossy()));
    }
    for obj in &impl_objects {
        cl.push(quote(&obj.to_string_lossy()));
    }
    for lib in links.iter().chain(options.link_libs.iter()) {
        if lib.ends_with(".lib") || lib.ends_with(".a") || lib.ends_with(".so") {
            cl.push(quote(lib));
        } else {
            cl.push(format!("{}.lib", lib));
        }
    }
    cl.push("ws2_32.lib".into());
    if options.leak_check {
        cl.push("/DIRON_TRACK_ALLOC".into());
    }
    cl.push(format!("/Fe:{}", quote(&exe_path.to_string_lossy())));
    cl.push(format!("/Fo:{}\\", quote(&objects.to_string_lossy())));
    if options.release || !options.link_paths.is_empty() {
        cl.push("/link".into());
        for dir in &options.link_paths {
            cl.push(format!("/LIBPATH:{}", quote(&dir.to_string_lossy())));
        }
        if options.release {
            cl.push("/LTCG".into());
        }
    }
    let bat = build_dir.join("compile.bat");
    let script = format!(
        "@echo off\r\ncall \"{}\" >nul\r\n{}\r\n",
        msvc.vcvars.display(),
        cl.join(" ")
    );
    std::fs::write(&bat, script)
        .map_err(|e| format!("error: could not write compiler script: {}", e))?;
    let status = Command::new("cmd")
        .args(["/C", &bat.to_string_lossy()])
        .stdout(Stdio::null())
        .status()
        .map_err(|e| format!("error: could not invoke MSVC: {}", e))?;
    if success(&status) {
        Ok(())
    } else {
        Err("error: the C compiler failed".to_string())
    }
}

fn runtime_sources(runtime: &Path) -> Result<Vec<PathBuf>, String> {
    let src = runtime.join("src");
    let mut out = Vec::new();
    let entries = std::fs::read_dir(&src)
        .map_err(|e| format!("error: could not read runtime sources `{}`: {}", src.display(), e))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("c") {
            out.push(path);
        }
    }
    if out.is_empty() {
        return Err(format!(
            "error: no runtime sources found in `{}`",
            src.display()
        ));
    }
    Ok(out)
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s)
}

/// `fs::canonicalize` yields `\\?\C:\...` on Windows; many native tools do not
/// understand the verbatim prefix, so remove it.
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{}", rest))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn which(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn success(status: &std::process::ExitStatus) -> bool {
    status.success()
}
