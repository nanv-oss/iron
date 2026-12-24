//! Command-line driver: argument parsing, build orchestration and native
//! C compiler invocation.

use crate::checker;
use crate::codegen;
use crate::module;
use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
struct Options {
    root: Option<PathBuf>,
    output: Option<PathBuf>,
    emit_c: bool,
    emit_ir: bool,
    check_only: bool,
    run: bool,
    release: bool,
    verbose: bool,
    clean: bool,
    test_mode: bool,
    emit_obj: bool,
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
            "--emit-obj" => options.emit_obj = true,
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
                // Optimization levels are passed through to the C compiler by
                // the build profile; accepted for compatibility.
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
         \x20       --emit-obj        Compile to a relocatable object instead of an executable\n\
         \x20       --run             Compile and run the executable\n\
         \x20       --release         Optimized build\n\
         \x20       --debug           Debug build (default)\n\
         \x20       --leak-check      Build the runtime with allocation tracking and report leaks\n\
         \x20       --target <TRIPLE> Target triple (reserved; forwarded where possible)\n\
         \x20   -M, --module-path <DIR> Add a directory to search for `mod name;` files (repeatable)\n\
         \x20   -l, --link-lib <LIB>  Link a native library when building (repeatable)\n\
         \x20   -L, --link-path <DIR> Add a native library search directory (repeatable)\n\
         \x20       --clean           Remove build artifacts\n\
         \x20       --verbose         Show each compilation stage\n\
         \x20       --version         Print the compiler version\n\
         \x20       --help            Show this help\n",
        VERSION
    );
}

fn build(options: Options) -> Result<i32, String> {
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
    let root_dir = root.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mode = if options.release { "release" } else { "debug" };
    let build_dir = root_dir.join("build").join(mode);

    if options.clean {
        if build_dir.exists() {
            std::fs::remove_dir_all(&build_dir)
                .map_err(|e| format!("error: could not clean build directory: {}", e))?;
        }
        if options.root.is_none() {
            return Ok(0);
        }
    }

    let verbose = options.verbose;
    let stage = |message: &str| {
        if verbose {
            println!("{}", message);
        }
    };

    stage(&format!("Resolving {}...", root.display()));
    let search_paths = effective_module_paths(&options, &root_dir);
    let tree = module::load_project(&root, &search_paths)?;

    stage("Checking types...");
    let program = checker::check(&tree).map_err(|d| d.render_context())?;

    if options.emit_ir {
        let ir_dir = build_dir.join("generated");
        std::fs::create_dir_all(&ir_dir)
            .map_err(|e| format!("error: could not create build directory: {}", e))?;
        let ir_path = ir_dir.join(format!("{}.tir", compute_stem(&root, options.output.as_deref())));
        std::fs::write(&ir_path, format!("{:#?}\n", program))
            .map_err(|e| format!("error: could not write `{}`: {}", ir_path.display(), e))?;
        println!("Generated IR: {}", ir_path.display());
    }

    stage("Generating C...");
    let c_source =
        codegen::generate(&program, options.test_mode, options.emit_obj)
            .map_err(|d| d.render_context())?;

    let stem = compute_stem(&root, options.output.as_deref());
    let exe_path = options.output.clone().unwrap_or_else(|| {
        root_dir.join(if cfg!(windows) {
            format!("{}.exe", stem)
        } else {
            stem.clone()
        })
    });
    let generated_dir = build_dir.join("generated");
    std::fs::create_dir_all(&generated_dir)
        .map_err(|e| format!("error: could not create build directory: {}", e))?;
    let c_path = generated_dir.join(format!("{}__generated.c", stem));
    std::fs::write(&c_path, &c_source)
        .map_err(|e| format!("error: could not write `{}`: {}", c_path.display(), e))?;

    if options.emit_c {
        println!("Generated C: {}", c_path.display());
    }

    if options.check_only {
        println!("Check successful.");
        return Ok(0);
    }

    if options.emit_obj {
        let runtime = find_runtime_dir()?;
        let obj_path = options
            .output
            .clone()
            .unwrap_or_else(|| root_dir.join(format!("{}.obj", stem)));
        stage("Invoking native compiler (object)...");
        compile_object(&c_path, &obj_path, &runtime, &options)?;
        println!("Object: {}", obj_path.display());
        return Ok(0);
    }

    stage("Invoking native compiler...");
    let runtime = find_runtime_dir()?;
    compile_c(&c_path, &exe_path, &build_dir, &runtime, &options, &program.links)?;

    println!("Build successful.");
    if verbose {
        println!("Target: {}", options.target.as_deref().unwrap_or("native"));
        println!("Mode: {}", mode);
        println!("Backend: C17");
    }
    println!("Output: {}", exe_path.display());

    if options.test_mode {
        let tests: Vec<(String, String)> = program
            .fns
            .iter()
            .filter(|f| f.is_test)
            .map(|f| (f.name.clone(), f.source_name.clone()))
            .collect();
        if tests.is_empty() {
            println!("No tests found.");
            return Ok(0);
        }
        let mut passed = 0;
        let mut failed = 0;
        for (c_name, source_name) in &tests {
            let status = Command::new(&exe_path)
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
        let status = Command::new(&exe_path)
            .current_dir(&root_dir)
            .status()
            .map_err(|e| format!("error: could not run `{}`: {}", exe_path.display(), e))?;
        return Ok(status.code().unwrap_or(1));
    }
    Ok(0)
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

fn compute_stem(root: &Path, output: Option<&Path>) -> String {    if let Some(output) = output {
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
) -> Result<(), String> {
    if let Ok(cc) = std::env::var("IRON_CC") {
        return compile_with_cc(&cc, c_path, exe_path, runtime, options, links, false);
    }
    if cfg!(windows) {
        let cl = find_msvc()?;
        return compile_with_msvc(&cl, c_path, exe_path, build_dir, runtime, options, links);
    }
    for cc in ["cc", "clang", "gcc"] {
        if which(cc) {
            return compile_with_cc(cc, c_path, exe_path, runtime, options, links, true);
        }
    }
    Err("error: no C compiler found; install clang/gcc or set IRON_CC".to_string())
}

fn compile_with_cc(
    cc: &str,
    c_path: &Path,
    exe_path: &Path,
    runtime: &Path,
    options: &Options,
    links: &[String],
    add_math: bool,
) -> Result<(), String> {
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
    cmd.arg("-o").arg(exe_path);
    for lib in links {
        cmd.arg(format!("-l{}", lib));
    }
    for lib in &options.link_libs {
        cmd.arg(format!("-l{}", lib));
    }
    if add_math {
        cmd.arg("-lm");
    }
    let status = cmd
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
) -> Result<(), String> {
    let objects = build_dir.join("objects");
    std::fs::create_dir_all(&objects)
        .map_err(|e| format!("error: could not create object directory: {}", e))?;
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
    for lib in links.iter().chain(options.link_libs.iter()) {
        if lib.ends_with(".lib") || lib.ends_with(".a") || lib.ends_with(".so") {
            cl.push(quote(lib));
        } else {
            cl.push(format!("{}.lib", lib));
        }
    }
    if options.leak_check {
        cl.push("/DIRON_TRACK_ALLOC".into());
    }
    cl.push(format!("/Fe:{}", quote(&exe_path.to_string_lossy())));
    cl.push(format!("/Fo:{}\\", quote(&objects.to_string_lossy())));
    if options.release {
        cl.push("/link".into());
        cl.push("/LTCG".into());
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
