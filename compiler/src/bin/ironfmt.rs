//! The `ironfmt` source formatter.

use ironc::formatter;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut check = false;
    let mut stdout = false;
    let mut quiet = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--help" | "-h" => {
                println!(
                    "ironfmt [OPTIONS] <FILE|DIR>...\n\n\
                     OPTIONS:\n\
                     \x20   --check    Exit 1 if any file would change\n\
                     \x20   --stdout   Print formatted output instead of rewriting files\n\
                     \x20   -q, --quiet Do not print changed files\n\
                     \x20   --help     Show this help"
                );
                return 0;
            }
            "--check" => check = true,
            "--stdout" => stdout = true,
            "-q" | "--quiet" => quiet = true,
            other if other.starts_with('-') => {
                eprintln!("ironfmt: unknown option `{}`", other);
                return 2;
            }
            other => paths.push(PathBuf::from(other)),
        }
    }
    if paths.is_empty() {
        eprintln!("ironfmt: expected at least one file or directory");
        return 2;
    }
    let mut files = Vec::new();
    for path in paths {
        if let Err(err) = collect_files(&path, &mut files) {
            eprintln!("ironfmt: {}: {}", path.display(), err);
            return 2;
        }
    }
    files.sort();
    let mut changed = 0usize;
    let mut errors = 0usize;
    for file in files {
        let source = match fs::read_to_string(&file) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("ironfmt: {}: {}", file.display(), err);
                errors += 1;
                continue;
            }
        };
        let formatted = formatter::format_source(&source);
        if stdout {
            print!("{}", formatted);
            continue;
        }
        if formatted != source {
            changed += 1;
            if check {
                if !quiet {
                    println!("would format {}", file.display());
                }
            } else {
                if let Err(err) = fs::write(&file, formatted) {
                    eprintln!("ironfmt: {}: {}", file.display(), err);
                    errors += 1;
                    continue;
                }
                if !quiet {
                    println!("formatted {}", file.display());
                }
            }
        }
    }
    if errors > 0 {
        return 2;
    }
    if check && changed > 0 {
        1
    } else {
        0
    }
}

fn collect_files(path: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if name == "build" || name == "target" || name.starts_with('.') {
                    continue;
                }
                collect_files(&p, out)?;
            } else if p.extension().and_then(|e| e.to_str()) == Some("fe") {
                out.push(p);
            }
        }
    } else if path.is_file() {
        out.push(path.to_path_buf());
    } else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no such file or directory",
        ));
    }
    Ok(())
}
