//! Module loading and resolution.
//!
//! Iron uses a root-file compilation model: compilation starts at `root.fe`
//! and every `mod name;` declaration loads `name.fe` or `name/mod.fe`
//! relative to the declaring file's module directory.

#![allow(dead_code)]

use crate::ast::{Item, ItemKind, Visibility};
use crate::parser::parse_source;
use crate::token::Span;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Module {
    pub name: String,
    /// Path from the crate root, e.g. `["models", "user"]`.
    pub path: Vec<String>,
    pub file: Option<PathBuf>,
    /// Source text of the module (empty for inline/standard modules without files).
    pub source: String,
    pub vis: Visibility,
    /// Items declared directly in this module (not including child modules).
    pub items: Vec<Item>,
    /// `mod name;` / `mod name { ... }` declarations: `(name, name span)`.
    pub mod_decls: Vec<(String, Span)>,
    pub children: Vec<Module>,
}

#[derive(Debug, Clone)]
pub struct ModuleTree {
    pub root: Module,
}

impl ModuleTree {
    pub fn walk(&self, f: &mut impl FnMut(&Module)) {
        fn visit(module: &Module, f: &mut impl FnMut(&Module)) {
            f(module);
            for child in &module.children {
                visit(child, f);
            }
        }
        visit(&self.root, f);
    }

    pub fn find(&self, path: &[String]) -> Option<&Module> {
        let mut current = &self.root;
        for segment in path {
            current = current.children.iter().find(|m| &m.name == segment)?;
        }
        Some(current)
    }
}

pub fn load_project(root_file: &Path, module_paths: &[PathBuf]) -> Result<ModuleTree, String> {
    load_project_with_overrides(root_file, module_paths, &HashMap::new())
}

/// Load the module tree, using in-memory `overrides` (canonical path -> source)
/// instead of reading those files from disk. Used by the analyzer server so
/// unsaved editor buffers can be type-checked.
pub fn load_project_with_overrides(
    root_file: &Path,
    module_paths: &[PathBuf],
    overrides: &HashMap<PathBuf, String>,
) -> Result<ModuleTree, String> {
    if !root_file.exists() && !overrides.contains_key(root_file) {
        return Err(format!(
            "error: could not find root file `{}`",
            root_file.display()
        ));
    }
    let mut visited = HashSet::new();
    let mut root = load_file_module(
        root_file,
        "crate".to_string(),
        Vec::new(),
        true,
        Visibility::Pub,
        module_paths,
        overrides,
        &mut visited,
    )?;
    // The standard library is embedded in the compiler. `std` is a reserved
    // module name for now.
    if root.children.iter().any(|m| m.name == "std") {
        return Err("error: the module name `std` is reserved".to_string());
    }
    const STD_SOURCES: &[(&str, &str)] = &[
        ("prelude", include_str!("../../std/prelude.fe")),
        ("fs", include_str!("../../std/fs.fe")),
        ("io", include_str!("../../std/io.fe")),
        ("env", include_str!("../../std/env.fe")),
        ("time", include_str!("../../std/time.fe")),
        ("process", include_str!("../../std/process.fe")),
        ("thread", include_str!("../../std/thread.fe")),
        ("json", include_str!("../../std/json.fe")),
        ("marshal", include_str!("../../std/marshal.fe")),
        ("mem", include_str!("../../std/mem.fe")),
        ("math", include_str!("../../std/math.fe")),
        ("async", include_str!("../../std/async.fe")),
        ("crypto", include_str!("../../std/crypto.fe")),
        ("regex", include_str!("../../std/regex.fe")),
        ("log", include_str!("../../std/log.fe")),
        ("cli", include_str!("../../std/cli.fe")),
        ("net", include_str!("../../std/net.fe")),
        ("http", include_str!("../../std/http.fe")),
    ];
    let base_dir = root_file
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let mut std_children = Vec::new();
    for (name, source) in STD_SOURCES {
        let items = parse_source(source)
            .map_err(|diag| diag.render(&format!("<std/{}.fe>", name), source))?;
        let child = build_module(
            name.to_string(),
            vec!["std".to_string(), name.to_string()],
            None,
            items,
            source.to_string(),
            Visibility::Pub,
            base_dir.clone(),
            module_paths,
            overrides,
            &mut visited,
        )?;
        std_children.push(child);
    }
    root.children.push(Module {
        name: "std".to_string(),
        path: vec!["std".to_string()],
        file: None,
        source: String::new(),
        vis: Visibility::Pub,
        items: Vec::new(),
        mod_decls: Vec::new(),
        children: std_children,
    });
    Ok(ModuleTree { root })
}

fn normalize_canonical(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{}", rest))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

fn load_file_module(
    path: &Path,
    name: String,
    module_path: Vec<String>,
    is_root: bool,
    vis: Visibility,
    search_paths: &[PathBuf],
    overrides: &HashMap<PathBuf, String>,
    visited: &mut HashSet<PathBuf>,
) -> Result<Module, String> {
    let canonical = normalize_canonical(
        path.canonicalize()
            .map_err(|e| format!("error: could not resolve `{}`: {}", path.display(), e))?,
    );
    if !visited.insert(canonical.clone()) {
        return Err(format!(
            "error: module file `{}` is included more than once; check for circular `mod` declarations",
            path.display()
        ));
    }
    let source = match overrides.get(&canonical) {
        Some(text) => text.clone(),
        None => std::fs::read_to_string(path)
            .map_err(|e| format!("error: could not read `{}`: {}", path.display(), e))?,
    };
    let items = parse_source(&source)
        .map_err(|diag| diag.render(&path.display().to_string(), &source))?;

    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let is_mod_file = file_name == "mod.fe";
    let base_dir = if is_root || is_mod_file {
        path.parent().unwrap_or(Path::new(".")).to_path_buf()
    } else {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        path.parent().unwrap_or(Path::new(".")).join(stem)
    };

    build_module(
        name,
        module_path,
        Some(path.to_path_buf()),
        items,
        source,
        vis,
        base_dir,
        search_paths,
        overrides,
        visited,
    )
}

fn build_module(
    name: String,
    module_path: Vec<String>,
    file: Option<PathBuf>,
    items: Vec<Item>,
    source: String,
    vis: Visibility,
    base_dir: PathBuf,
    search_paths: &[PathBuf],
    overrides: &HashMap<PathBuf, String>,
    visited: &mut HashSet<PathBuf>,
) -> Result<Module, String> {
    let mut module = Module {
        name,
        path: module_path,
        file,
        source,
        vis,
        items: Vec::new(),
        mod_decls: Vec::new(),
        children: Vec::new(),
    };

    for item in items {
        match item.kind {
            ItemKind::Mod(ref decl) => {
                let mod_name = decl.name.name.clone();
                module.mod_decls.push((mod_name.clone(), decl.name.span));
                let child_path = {
                    let mut p = module.path.clone();
                    p.push(mod_name.clone());
                    p
                };
                if let Some(inline_items) = &decl.items {
                    let child = build_module(
                        mod_name,
                        child_path,
                        None,
                        inline_items.clone(),
                        String::new(),
                        item.vis,
                        base_dir.clone(),
                        search_paths,
                        overrides,
                        visited,
                    )?;
                    module.children.push(child);
                } else {
                    let candidates = module_file_candidates(&base_dir, &mod_name, search_paths);
                    let file = candidates.iter().find(|p| p.is_file()).cloned().ok_or_else(|| {
                        let searched: Vec<String> = candidates
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect();
                        format!(
                            "error: could not find module `{}`; searched:\n  {}",
                            mod_name,
                            searched.join("\n  ")
                        )
                    })?;
                    let child = load_file_module(
                        &file,
                        mod_name,
                        child_path,
                        false,
                        item.vis,
                        search_paths,
                        overrides,
                        visited,
                    )?;
                    module.children.push(child);
                }
            }
            _ => module.items.push(item),
        }
    }

    let mut seen = HashSet::new();
    for child in &module.children {
        if !seen.insert(child.name.clone()) {
            return Err(format!(
                "error: module `{}` is declared more than once in `{}`",
                child.name,
                if module.path.is_empty() {
                    "crate root".to_string()
                } else {
                    module.path.join("::")
                }
            ));
        }
    }

    Ok(module)
}

/// Candidate paths for `mod name;`, in lookup order: the declaring module's
/// directory first, then each configured module search path.
fn module_file_candidates(base_dir: &Path, name: &str, search_paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![base_dir.to_path_buf()];
    for path in search_paths {
        if !dirs.contains(path) {
            dirs.push(path.clone());
        }
    }
    let mut out = Vec::new();
    for dir in dirs {
        out.push(dir.join(format!("{}.fe", name)));
        out.push(dir.join(name).join("mod.fe"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "iron_test_{}_{}",
            name,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loads_nested_modules() {
        let dir = temp_project("modules");
        fs::write(
            dir.join("root.fe"),
            "mod models;\nmod utils;\nfn main() {}",
        )
        .unwrap();
        fs::create_dir_all(dir.join("models")).unwrap();
        fs::write(dir.join("models").join("mod.fe"), "pub mod user;").unwrap();
        fs::write(
            dir.join("models").join("user.fe"),
            "pub struct User { pub name: String }",
        )
        .unwrap();
        fs::write(dir.join("utils.fe"), "pub fn helper() {}").unwrap();

        let tree = load_project(&dir.join("root.fe"), &[]).unwrap();
        assert!(tree.find(&["models".to_string()]).is_some());
        assert!(tree.find(&["utils".to_string()]).is_some());
        let models = tree.find(&["models".to_string()]).unwrap();
        assert_eq!(models.children.len(), 1);
        let user = tree
            .find(&["models".to_string(), "user".to_string()])
            .unwrap();
        assert_eq!(user.items.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_missing_module() {
        let dir = temp_project("missing");
        fs::write(dir.join("root.fe"), "mod nope;").unwrap();
        let err = load_project(&dir.join("root.fe"), &[]).unwrap_err();
        assert!(err.contains("could not find module `nope`"), "{}", err);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_duplicate_module() {
        let dir = temp_project("duplicate");
        fs::write(dir.join("root.fe"), "mod a;\nmod a;").unwrap();
        fs::write(dir.join("a.fe"), "fn f() {}").unwrap();
        let err = load_project(&dir.join("root.fe"), &[]).unwrap_err();
        assert!(err.contains("more than once") || err.contains("declared more than once"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_modules_on_search_paths() {
        let dir = temp_project("search_path");
        let libs = dir.join("libs");
        fs::create_dir_all(libs.join("shared")).unwrap();
        fs::write(dir.join("root.fe"), "mod helper;\nmod shared;\nfn main() {}").unwrap();
        fs::write(libs.join("helper.fe"), "pub fn help() {}").unwrap();
        fs::write(libs.join("shared").join("mod.fe"), "pub fn shared() {}").unwrap();
        // Not found without the search path.
        assert!(load_project(&dir.join("root.fe"), &[]).is_err());
        // Found with it, including `name/mod.fe` directories.
        let tree = load_project(&dir.join("root.fe"), &[libs.clone()]).unwrap();
        assert!(tree.find(&["helper".to_string()]).is_some());
        assert!(tree.find(&["shared".to_string()]).is_some());
        // Local modules take priority over search paths.
        fs::write(dir.join("helper.fe"), "pub fn local() {}").unwrap();
        let tree = load_project(&dir.join("root.fe"), &[libs.clone()]).unwrap();
        let helper = tree.find(&["helper".to_string()]).unwrap();
        assert!(helper.file.as_ref().unwrap().starts_with(&dir));
        let _ = fs::remove_dir_all(&dir);
    }
}
