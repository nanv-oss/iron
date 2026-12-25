//! `ironlint`: static analysis for Iron source files.
//!
//! The linter works on the AST only, so it never needs a C toolchain. It
//! reports style and correctness smells such as unused variables, unused
//! imports, unreachable code and naming convention violations.

use crate::ast::*;
use crate::parser::parse_source;
use crate::token::Span;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

type AstPath = crate::ast::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub struct Lint {
    pub code: &'static str,
    pub message: String,
    pub span: Span,
    pub severity: Severity,
}

struct LintOptions {
    paths: Vec<PathBuf>,
    deny: HashSet<String>,
    allow: HashSet<String>,
    json: bool,
    quiet: bool,
    list: bool,
}

const LINT_RULES: &[(&str, &str)] = &[
    ("unused_variable", "unused let/when/closure binding or parameter"),
    ("unused_mut", "mut binding that is never mutated"),
    ("unused_import", "use import whose name is never referenced"),
    ("unused_function", "private free function that is never called or used"),
    ("unreachable_code", "statement after a diverging expression"),
    ("non_snake_case", "function, method, field, module or macro name is not snake_case"),
    ("non_camel_case_types", "type, variant or generic parameter is not CamelCase"),
    ("non_upper_case_globals", "constant or extern static is not SCREAMING_SNAKE_CASE"),
];

pub fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut options = LintOptions {
        paths: Vec::new(),
        deny: HashSet::new(),
        allow: HashSet::new(),
        json: false,
        quiet: false,
        list: false,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                print_usage();
                return 0;
            }
            "--version" | "-V" => {
                println!("ironlint {}", env!("CARGO_PKG_VERSION"));
                return 0;
            }
            "--json" => options.json = true,
            "--quiet" | "-q" => options.quiet = true,
            "--list" | "--rules" => options.list = true,
            "--deny" => {
                i += 1;
                match args.get(i) {
                    Some(code) => {
                        options.deny.insert(code.clone());
                    }
                    None => {
                        eprintln!("error: `--deny` requires a lint name");
                        return 2;
                    }
                }
            }
            "--allow" => {
                i += 1;
                match args.get(i) {
                    Some(code) => {
                        options.allow.insert(code.clone());
                    }
                    None => {
                        eprintln!("error: `--allow` requires a lint name");
                        return 2;
                    }
                }
            }
            flag if flag.starts_with('-') => {
                eprintln!("error: unknown option `{}`", flag);
                return 2;
            }
            path => options.paths.push(PathBuf::from(path)),
        }
        i += 1;
    }
    if options.list {
        for (code, description) in LINT_RULES {
            println!("{}: {}", code, description);
        }
        return 0;
    }
    if options.paths.is_empty() {
        print_usage();
        return 2;
    }
    let mut files = Vec::new();
    for path in &options.paths {
        if path.is_dir() {
            collect_fe_files(path, &mut files);
        } else if path.is_file() {
            files.push(path.clone());
        } else {
            eprintln!("error: `{}` does not exist", path.display());
            return 2;
        }
    }
    files.sort();
    files.dedup();

    let mut all: Vec<(PathBuf, Lint)> = Vec::new();
    let mut had_error = false;
    for file in &files {
        let source = match std::fs::read_to_string(file) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: could not read `{}`: {}", file.display(), e);
                had_error = true;
                continue;
            }
        };
        match lint_source(&source) {
            Ok(lints) => {
                for mut lint in lints {
                    if options.allow.contains(lint.code) {
                        continue;
                    }
                    if options.deny.contains(lint.code) {
                        lint.severity = Severity::Error;
                    }
                    if lint.severity == Severity::Error {
                        had_error = true;
                    }
                    all.push((file.clone(), lint));
                }
            }
            Err(diag) => {
                eprintln!("{}", diag.render(&file.display().to_string(), &source));
                had_error = true;
            }
        }
    }

    if options.json {
        print_json(&all);
    } else {
        for (file, lint) in &all {
            print_lint(file, lint, options.quiet);
        }
        if all.is_empty() && !options.quiet {
            println!("{} file(s) checked: no issues found", files.len());
        }
    }
    if had_error {
        1
    } else {
        0
    }
}

/// Lint one source string without any filesystem access.
pub fn lint_source(source: &str) -> Result<Vec<Lint>, crate::diag::Diagnostic> {
    let items = parse_source(source)?;
    let mut linter = Linter::new();
    linter.file_items(&items);
    Ok(linter.lints)
}

fn collect_fe_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for entry in entries {
        if entry.is_dir() {
            let name = entry.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "build" || name == "target" || name.starts_with('.') {
                continue;
            }
            collect_fe_files(&entry, out);
        } else if entry.extension().and_then(|e| e.to_str()) == Some("fe") {
            out.push(entry);
        }
    }
}

fn print_usage() {
    println!(
        "ironlint {}\n\
         \n\
         USAGE:\n\
         \x20   ironlint [OPTIONS] <FILE|DIR>...\n\
         \n\
         OPTIONS:\n\
         \x20   --deny <LINT>    Promote a lint to an error\n\
         \x20   --allow <LINT>   Suppress a lint\n\
         \x20   --json           Machine-readable output\n\
         \x20   --list           List available lint rules\n\
         \x20   -q, --quiet      Only print findings\n\
         \x20   --version        Print the linter version\n\
         \x20   --help           Show this help\n",
        env!("CARGO_PKG_VERSION")
    );
}

fn print_lint(file: &Path, lint: &Lint, quiet: bool) {
    let _ = quiet;
    let severity = match lint.severity {
        Severity::Warning => "warning",
        Severity::Error => "error",
    };
    println!(
        "{}: {} [{}]\n --> {}:{}:{}",
        severity,
        lint.message,
        lint.code,
        file.display(),
        lint.span.line,
        lint.span.col
    );
}

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn print_json(all: &[(PathBuf, Lint)]) {
    let mut out = String::from("[");
    for (i, (file, lint)) in all.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"file\":\"{}\",\"line\":{},\"column\":{},\"end_line\":{},\"end_column\":{},\"severity\":\"{}\",\"code\":\"{}\",\"message\":\"{}\"}}",
            json_escape(&file.display().to_string()),
            lint.span.line,
            lint.span.col,
            lint.span.line,
            lint.span.col + (lint.span.end.saturating_sub(lint.span.start) as u32).max(1),
            match lint.severity {
                Severity::Warning => "warning",
                Severity::Error => "error",
            },
            lint.code,
            json_escape(&lint.message)
        ));
    }
    out.push(']');
    println!("{}", out);
}

// ---------------------------------------------------------------------------
// The linter proper
// ---------------------------------------------------------------------------

#[derive(Default)]
struct BindingInfo {
    name: String,
    span: Span,
    mutable: bool,
    used: bool,
    mutated: bool,
}

struct Linter {
    lints: Vec<Lint>,
    /// Stack of binding tables, one per function. The last entry wins on
    /// shadowing; shadowed bindings are reported immediately.
    frames: Vec<Vec<BindingInfo>>,
    /// Identifiers referenced anywhere in the file (for unused imports).
    referenced: HashSet<String>,
    imports: Vec<(String, Span)>,
    declared_fns: Vec<(String, Span, bool)>,
    called_fns: HashSet<String>,
    /// Method names declared with a `&mut self` receiver.
    mutating_methods: HashSet<String>,
    /// Method names declared only with `&self` / `self` receivers.
    readonly_methods: HashSet<String>,
    /// True while visiting methods inside an extend/trait/class.
    in_impl: bool,
}

impl Linter {
    fn new() -> Self {
        Self {
            lints: Vec::new(),
            frames: Vec::new(),
            referenced: HashSet::new(),
            imports: Vec::new(),
            declared_fns: Vec::new(),
            called_fns: HashSet::new(),
            mutating_methods: HashSet::new(),
            readonly_methods: HashSet::new(),
            in_impl: false,
        }
    }

    /// Collect method receiver kinds before checking bodies so callers can be
    /// checked even when the extend block appears later in the file.
    fn collect_method_kinds(&mut self, items: &[Item]) {
        for item in items {
            match &item.kind {
                ItemKind::Fn(f) => {
                    if let Some(receiver) = f.params.iter().find_map(|p| p.receiver) {
                        if receiver == Receiver::RefMut {
                            self.mutating_methods.insert(f.name.name.clone());
                        } else if !self.mutating_methods.contains(&f.name.name) {
                            self.readonly_methods.insert(f.name.name.clone());
                        }
                    }
                }
                ItemKind::Impl(imp) => self.collect_method_kinds(&imp.items),
                ItemKind::Trait(trait_decl) => self.collect_method_kinds(&trait_decl.items),
                ItemKind::Mod(module) => {
                    if let Some(inner) = &module.items {
                        self.collect_method_kinds(inner);
                    }
                }
                ItemKind::Class(class) => self.collect_method_kinds(&class.methods),
                _ => {}
            }
        }
    }

    fn method_is_readonly(&self, name: &str) -> bool {
        if self.mutating_methods.contains(name) {
            return false;
        }
        if self.readonly_methods.contains(name) {
            return true;
        }
        is_builtin_readonly_method(name)
    }

    fn warn(&mut self, code: &'static str, message: impl Into<String>, span: Span) {
        self.lints.push(Lint {
            code,
            message: message.into(),
            span,
            severity: Severity::Warning,
        });
    }

    // -----------------------------------------------------------------
    // Items
    // -----------------------------------------------------------------

    fn file_items(&mut self, items: &[Item]) {
        self.collect_method_kinds(items);
        for item in items {
            self.item(item);
        }
        // Unused imports.
        let imports = std::mem::take(&mut self.imports);
        for (name, span) in imports {
            if name == "_" || name == "self" {
                continue;
            }
            if !self.referenced.contains(&name) {
                self.warn(
                    "unused_import",
                    format!("unused import `{}`", name),
                    span,
                );
            }
        }
        // Unused private functions.
        let declared = std::mem::take(&mut self.declared_fns);
        for (name, span, is_pub) in declared {
            if !is_pub && !self.called_fns.contains(&name) && name != "main" {
                self.warn(
                    "unused_function",
                    format!("function `{}` is never used", name),
                    span,
                );
            }
        }
    }

    fn item(&mut self, item: &Item) {
        match &item.kind {
            ItemKind::Fn(f) => self.function(f, item.vis, &item.attrs),
            ItemKind::Struct(s) => {
                self.check_camel_case(&s.name, "struct");
                self.generic_params(&s.generics);
                match &s.fields {
                    FieldList::Named(fields) => {
                        for field in fields {
                            if let Some(name) = &field.name {
                                self.check_snake_case(name, "field");
                            }
                            self.ty(&field.ty);
                        }
                    }
                    FieldList::Tuple(fields) => {
                        for field in fields {
                            self.ty(&field.ty);
                        }
                    }
                    FieldList::Unit => {}
                }
            }
            ItemKind::Enum(e) => {
                self.check_camel_case(&e.name, "enum");
                self.generic_params(&e.generics);
                for variant in &e.variants {
                    self.check_camel_case(&variant.name, "enum variant");
                    match &variant.fields {
                        FieldList::Named(fields) => {
                            for field in fields {
                                if let Some(name) = &field.name {
                                    self.check_snake_case(name, "field");
                                }
                                self.ty(&field.ty);
                            }
                        }
                        FieldList::Tuple(fields) => {
                            for field in fields {
                                self.ty(&field.ty);
                            }
                        }
                        FieldList::Unit => {}
                    }
                }
            }
            ItemKind::Trait(t) => {
                self.check_camel_case(&t.name, "trait");
                self.generic_params(&t.generics);
                let saved = self.in_impl;
                self.in_impl = true;
                for child in &t.items {
                    self.item(child);
                }
                self.in_impl = saved;
            }
            ItemKind::Impl(imp) => {
                self.generic_params(&imp.generics);
                self.ty(&imp.self_ty);
                let saved = self.in_impl;
                self.in_impl = true;
                for child in &imp.items {
                    self.item(child);
                }
                self.in_impl = saved;
            }
            ItemKind::Mod(m) => {
                self.check_snake_case(&m.name, "module");
                if let Some(items) = &m.items {
                    for child in items {
                        self.item(child);
                    }
                }
            }
            ItemKind::Use(u) => self.use_tree(&u.tree),
            ItemKind::Const(c) => {
                self.check_screaming_snake_case(&c.name, "constant");
                if let Some(ty) = &c.ty {
                    self.ty(ty);
                }
                self.expr(&c.value);
            }
            ItemKind::TypeAlias(t) => {
                self.check_camel_case(&t.name, "type alias");
                self.generic_params(&t.generics);
                self.ty(&t.ty);
            }
            ItemKind::ExternBlock(block) => {
                for ext in &block.items {
                    match ext {
                        ExternItem::Fn(f) => {
                            self.declared_fns.push((f.name.name.clone(), f.name.span, true));
                            // Extern declarations mirror native C symbol names,
                            // which need not follow Iron's snake_case style.
                            for param in &f.params {
                                if let Some(ty) = &param.ty {
                                    self.ty(ty);
                                }
                            }
                            if let Some(ret) = &f.ret {
                                self.ty(ret);
                            }
                        }
                        ExternItem::Static { name, ty, .. } => {
                            self.check_screaming_snake_case(name, "static");
                            self.ty(ty);
                        }
                    }
                }
            }
            ItemKind::Class(c) => {
                self.check_camel_case(&c.name, "class");
                self.generic_params(&c.generics);
                for field in &c.fields {
                    if let Some(name) = &field.name {
                        self.check_snake_case(name, "field");
                    }
                    self.ty(&field.ty);
                }
                for method in &c.methods {
                    let saved = self.in_impl;
                    self.in_impl = true;
                    self.item(method);
                    self.in_impl = saved;
                }
            }
            ItemKind::MacroRules(m) => {
                self.check_snake_case(&m.name, "macro");
            }
            ItemKind::Macro(m) => {
                self.check_snake_case(&m.name, "macro");
                self.frames.push(Vec::new());
                for param in &m.params {
                    self.frames.last_mut().unwrap().push(BindingInfo {
                        name: param.name.clone(),
                        span: param.span,
                        mutable: false,
                        used: true,
                        mutated: false,
                    });
                }
                self.block(&m.body);
                let frame = self.frames.pop().unwrap_or_default();
                for binding in frame {
                    if binding.used {
                        if binding.mutable && !binding.mutated {
                            self.warn(
                                "unused_mut",
                                format!(
                                    "variable `{}` does not need to be mutable",
                                    binding.name
                                ),
                                binding.span,
                            );
                        }
                    } else if !binding.name.starts_with('_') {
                        self.warn(
                            "unused_variable",
                            format!("unused variable `{}`", binding.name),
                            binding.span,
                        );
                    }
                }
            }
        }
    }

    fn function(&mut self, f: &FnDecl, vis: Visibility, attrs: &[Attr]) {
        self.check_snake_case(&f.name, "function");
        let is_test = attrs
            .iter()
            .any(|a| a.name.last().map(|s| s.name == "test").unwrap_or(false));
        let is_exported = f.abi.is_some();
        if !self.in_impl && !is_test && !is_exported {
            self.declared_fns
                .push((f.name.name.clone(), f.name.span, vis != Visibility::Private));
        }
        self.generic_params(&f.generics);
        self.frames.push(Vec::new());
        for param in &f.params {
            if param.receiver.is_some() {
                if let Some(ty) = &param.ty {
                    self.ty(ty);
                }
                continue;
            }
            if let Some(ty) = &param.ty {
                self.ty(ty);
            }
            if let Some(default) = &param.default {
                self.expr(default);
            }
            self.frames.last_mut().unwrap().push(BindingInfo {
                name: param.name.name.clone(),
                span: param.name.span,
                mutable: false,
                used: false,
                mutated: false,
            });
        }
        if let Some(ret) = &f.ret {
            self.ty(ret);
        }
        if let Some(body) = &f.body {
            self.block(body);
        }
        let frame = self.frames.pop().unwrap_or_default();
        for binding in frame {
            if binding.used {
                if binding.mutable && !binding.mutated {
                    self.warn(
                        "unused_mut",
                        format!(
                            "variable `{}` does not need to be mutable",
                            binding.name
                        ),
                        binding.span,
                    );
                }
            } else if !binding.name.starts_with('_') {
                self.warn(
                    "unused_variable",
                    format!("unused variable `{}`", binding.name),
                    binding.span,
                );
            }
        }
    }

    fn use_tree(&mut self, tree: &UseTree) {
        match &tree.kind {
            UseTreeKind::Path(path) => {
                if let Some(last) = path.segments.last() {
                    self.imports.push((last.name.clone(), last.span));
                }
            }
            UseTreeKind::Alias { path, alias } => {
                let _ = path;
                self.imports.push((alias.name.clone(), alias.span));
            }
            UseTreeKind::Glob(_) => {}
            UseTreeKind::Group { items, .. } => {
                for item in items {
                    self.use_tree(item);
                }
            }
        }
    }

    // -----------------------------------------------------------------
    // Types
    // -----------------------------------------------------------------

    fn ty(&mut self, ty: &TypeExpr) {
        match &ty.kind {
            TypeExprKind::Path { path, args } => {
                self.ast_path(path);
                for arg in args {
                    if let GenericArg::Type(t) = arg {
                        self.ty(t);
                    }
                }
            }
            TypeExprKind::Ref { inner, .. } => self.ty(inner),
            TypeExprKind::RawPtr { inner, .. } => self.ty(inner),
            TypeExprKind::Array { elem, len } => {
                self.ty(elem);
                if let Some(len) = len {
                    self.expr(len);
                }
            }
            TypeExprKind::Slice(inner) => self.ty(inner),
            TypeExprKind::Tuple(items) => {
                for item in items {
                    self.ty(item);
                }
            }
            TypeExprKind::FnPtr { params, ret } => {
                for p in params {
                    self.ty(p);
                }
                self.ty(ret);
            }
            TypeExprKind::Dyn(path) => self.ast_path(path),
            TypeExprKind::Infer | TypeExprKind::Never | TypeExprKind::Unit => {}
        }
    }

    fn ast_path(&mut self, path: &AstPath) {
        if let Some(first) = path.segments.first() {
            self.referenced.insert(first.name.clone());
        }
        for segment in &path.segments {
            self.referenced.insert(segment.name.clone());
        }
    }

    // -----------------------------------------------------------------
    // Statements and expressions
    // -----------------------------------------------------------------

    fn block(&mut self, block: &Block) {
        let mut diverged = false;
        for stmt in &block.stmts {
            if diverged {
                self.warn(
                    "unreachable_code",
                    "unreachable statement",
                    stmt_span(stmt),
                );
                // Still walk for references.
            }
            match stmt {
                Stmt::Let { pat, ty, init, .. } => {
                    if let Some(ty) = ty {
                        self.ty(ty);
                    }
                    if let Some(init) = init {
                        self.expr(init);
                    }
                    self.pattern_bindings(pat);
                }
                Stmt::Expr { expr, .. } => {
                    self.expr(expr);
                    if expr_diverges(expr) {
                        diverged = true;
                    }
                }
                Stmt::Defer { body, .. } => self.block(body),
                Stmt::Item(item) => self.item(item),
            }
        }
    }

    fn pattern_bindings(&mut self, pat: &Pat) {
        match &pat.kind {
            PatKind::Binding { name, mutable } => {
                // Single-segment enum variants such as `None` are parsed as
                // bindings; an uppercase name is a path reference, not a
                // variable.
                if name
                    .name
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_uppercase())
                {
                    self.referenced.insert(name.name.clone());
                    return;
                }
                // Shadowing: report the old binding if unused.
                let shadowed = {
                    let frame = self.frames.last_mut().unwrap();
                    match frame.iter().position(|b| b.name == name.name) {
                        Some(pos) => Some(frame.remove(pos)),
                        None => None,
                    }
                };
                if let Some(old) = shadowed {
                    if !old.used && !old.name.starts_with('_') {
                        let msg = format!("unused variable `{}`", old.name);
                        self.warn("unused_variable", msg, old.span);
                    }
                }
                self.frames.last_mut().unwrap().push(BindingInfo {
                    name: name.name.clone(),
                    span: name.span,
                    mutable: *mutable,
                    used: false,
                    mutated: false,
                });
            }
            PatKind::Tuple(items) => {
                for item in items {
                    self.pattern_bindings(item);
                }
            }
            PatKind::TupleStruct { items, .. } => {
                for item in items {
                    self.pattern_bindings(item);
                }
            }
            PatKind::Struct { fields, .. } => {
                for (name, sub) in fields {
                    match sub {
                        Some(p) => self.pattern_bindings(p),
                        None => self.pattern_bindings(&Pat {
                            kind: PatKind::Binding {
                                name: name.clone(),
                                mutable: false,
                            },
                            span: name.span,
                        }),
                    }
                }
            }
            PatKind::Or(items) => {
                for item in items {
                    self.pattern_bindings(item);
                }
            }
            PatKind::Literal(lit) => self.lit(lit),
            PatKind::Path(path) => self.ast_path(path),
            PatKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.pattern_bindings(s);
                }
                if let Some(e) = end {
                    self.pattern_bindings(e);
                }
            }
            PatKind::Wild => {}
        }
    }

    fn lit(&mut self, lit: &Lit) {
        match lit {
            Lit::Str(s) => {
                let _ = s;
            }
            Lit::Char(_) | Lit::Bool(_) | Lit::Int(..) | Lit::Float(..) => {}
        }
    }

    fn assign_target(&mut self, target: &Expr) {
        match &target.kind {
            ExprKind::Path(path)
                if path.segments.len() == 1 && !path.leading_colons =>
            {
                self.mark_mutated(&path.segments[0].name);
            }
            ExprKind::Path(path) => self.ast_path(path),
            ExprKind::Field { base, .. } => self.assign_target(base),
            ExprKind::Index { base, index } => {
                self.assign_target(base);
                self.expr(index);
            }
            ExprKind::Deref(inner) => self.expr(inner),
            _ => self.expr(target),
        }
    }

    fn mark_used(&mut self, name: &str) {
        self.referenced.insert(name.to_string());
        for frame in self.frames.iter_mut().rev() {
            if let Some(binding) = frame.iter_mut().rev().find(|b| b.name == name) {
                binding.used = true;
                return;
            }
        }
    }

    fn mark_mutated(&mut self, name: &str) {
        self.referenced.insert(name.to_string());
        for frame in self.frames.iter_mut().rev() {
            if let Some(binding) = frame.iter_mut().rev().find(|b| b.name == name) {
                binding.used = true;
                binding.mutated = true;
                return;
            }
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Path(path) => {
                if let Some(last) = path.segments.last() {
                    // Function values passed around (`apply(add_one, x)`) count
                    // as uses, not just direct calls.
                    self.called_fns.insert(last.name.clone());
                }
                if path.segments.len() == 1 && !path.leading_colons {
                    self.mark_used(&path.segments[0].name);
                } else {
                    self.ast_path(path);
                    if let Some(first) = path.segments.first() {
                        for frame in self.frames.iter_mut().rev() {
                            if let Some(binding) =
                                frame.iter_mut().rev().find(|b| b.name == first.name)
                            {
                                binding.used = true;
                                break;
                            }
                        }
                    }
                }
            }
            ExprKind::Unary { expr, .. } => self.expr(expr),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Assign { target, value, .. } => {
                self.assign_target(target);
                self.expr(value);
            }
            ExprKind::Cast { expr, ty } => {
                self.expr(expr);
                self.ty(ty);
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Path(path) = &callee.kind {
                    if let Some(last) = path.segments.last() {
                        self.called_fns.insert(last.name.clone());
                    }
                }
                self.expr(callee);
                for arg in args {
                    self.expr(&arg.value);
                }
            }
            ExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                self.called_fns.insert(method.name.clone());
                self.expr(receiver);
                if !self.method_is_readonly(&method.name) {
                    if let Some(name) = root_binding_name(receiver) {
                        self.mark_mutated(name);
                    }
                }
                for arg in args {
                    self.expr(&arg.value);
                }
            }
            ExprKind::Field { base, .. } => self.expr(base),
            ExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            ExprKind::Ref { expr, mutable } => {
                if *mutable {
                    if let ExprKind::Path(path) = &expr.kind {
                        if path.segments.len() == 1 && !path.leading_colons {
                            self.mark_mutated(&path.segments[0].name);
                            return;
                        }
                    }
                }
                self.expr(expr);
            }
            ExprKind::Deref(expr) => self.expr(expr),
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond);
                self.block(then_branch);
                if let Some(else_branch) = else_branch {
                    self.expr(else_branch);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    for pat in &arm.pats {
                        self.pattern_bindings(pat);
                    }
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&arm.body);
                }
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            ExprKind::Loop { body } => self.block(body),
            ExprKind::For { pat, iter, body } => {
                self.pattern_bindings(pat);
                self.expr(iter);
                self.block(body);
            }
            ExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.expr(s);
                }
                if let Some(e) = end {
                    self.expr(e);
                }
            }
            ExprKind::StructLit { path, fields, rest } => {
                self.ast_path(path);
                for (_, value) in fields {
                    self.expr(value);
                }
                if let Some(rest) = rest {
                    self.expr(rest);
                }
            }
            ExprKind::Tuple(items) | ExprKind::Array(items) => {
                for item in items {
                    self.expr(item);
                }
            }
            ExprKind::RepeatArray { value, len } => {
                self.expr(value);
                self.expr(len);
            }
            ExprKind::MacroCall { path, args, .. } => {
                self.ast_path(path);
                for arg in args {
                    self.expr(arg);
                }
            }
            ExprKind::Closure { params, ret, body } => {
                for param in params {
                    if let Some(ty) = &param.ty {
                        self.ty(ty);
                    }
                    self.pattern_bindings(&param.pat);
                }
                if let Some(ret) = ret {
                    self.ty(ret);
                }
                self.expr(body);
            }
            ExprKind::Return(value) | ExprKind::Break(value) => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            ExprKind::Try(expr) | ExprKind::Await(expr) => self.expr(expr),
            ExprKind::UnsafeBlock(block) => self.block(block),
            ExprKind::Int { .. }
            | ExprKind::Float { .. }
            | ExprKind::Str(_)
            | ExprKind::CStr(_)
            | ExprKind::Char(_)
            | ExprKind::Bool(_)
            | ExprKind::Continue
            | ExprKind::Unit => {}
        }
    }

    // -----------------------------------------------------------------
    // Naming conventions
    // -----------------------------------------------------------------

    fn generic_params(&mut self, generics: &Generics) {
        for param in &generics.params {
            let name = &param.name;
            let chars: Vec<char> = name.name.chars().collect();
            let ok = (chars.len() == 1 && chars[0].is_ascii_uppercase())
                || (chars.first().is_some_and(|c| c.is_uppercase())
                    && chars.iter().all(|c| c.is_alphanumeric() || *c == '_'));
            if !ok {
                self.warn(
                    "non_camel_case_types",
                    format!(
                        "type parameter `{}` should be CamelCase (e.g. `T`)",
                        name.name
                    ),
                    name.span,
                );
            }
        }
    }

    fn check_snake_case(&mut self, ident: &Ident, what: &str) {
        if !is_snake_case(&ident.name) {
            self.warn(
                "non_snake_case",
                format!(
                    "{} `{}` should be snake_case",
                    what, ident.name
                ),
                ident.span,
            );
        }
    }

    fn check_camel_case(&mut self, ident: &Ident, what: &str) {
        if !is_camel_case(&ident.name) {
            self.warn(
                "non_camel_case_types",
                format!("{} `{}` should be CamelCase", what, ident.name),
                ident.span,
            );
        }
    }

    fn check_screaming_snake_case(&mut self, ident: &Ident, what: &str) {
        if !is_screaming_snake_case(&ident.name) {
            self.warn(
                "non_upper_case_globals",
                format!(
                    "{} `{}` should be SCREAMING_SNAKE_CASE",
                    what, ident.name
                ),
                ident.span,
            );
        }
    }
}

fn stmt_span(stmt: &Stmt) -> Span {
    match stmt {
        Stmt::Let { span, .. } => *span,
        Stmt::Expr { expr, .. } => expr.span,
        Stmt::Defer { span, .. } => *span,
        Stmt::Item(item) => item.span,
    }
}

fn expr_diverges(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Return(_) | ExprKind::Break(_) | ExprKind::Continue => true,
        ExprKind::MacroCall { path, .. } => path
            .segments
            .last()
            .is_some_and(|segment| segment.name == "panic"),
        _ => false,
    }
}

fn root_binding_name(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Path(path) if path.segments.len() == 1 && !path.leading_colons => {
            Some(&path.segments[0].name)
        }
        ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => {
            root_binding_name(base)
        }
        _ => None,
    }
}

fn is_builtin_readonly_method(name: &str) -> bool {
    matches!(
        name,
        "len"
            | "is_empty"
            | "as_str"
            | "as_slice"
            | "as_ptr"
            | "starts_with"
            | "ends_with"
            | "contains"
            | "trim"
            | "trim_start"
            | "trim_end"
            | "find"
            | "rfind"
            | "slice"
            | "substring"
            | "replace"
            | "repeat"
            | "reverse"
            | "char_len"
            | "char_at"
            | "byte_at"
            | "to_uppercase"
            | "to_lowercase"
            | "clone"
            | "to_string"
            | "get"
            | "first"
            | "last"
            | "contains_key"
            | "is_some"
            | "is_none"
            | "is_ok"
            | "is_err"
            | "ok"
            | "err"
            | "ok_or"
            | "map"
            | "map_err"
            | "or"
            | "unwrap"
            | "unwrap_or"
            | "unwrap_err"
            | "expect"
            | "is_null"
            | "as_bool"
            | "as_f64"
            | "as_i64"
            | "as_array"
            | "as_object"
            | "stringify"
            | "is_open"
    )
}

fn is_snake_case(name: &str) -> bool {
    let mut prev_lower_or_digit = false;
    for c in name.chars() {
        if c.is_uppercase() && prev_lower_or_digit {
            return false;
        }
        if !(c.is_lowercase() || c.is_ascii_digit() || c == '_' || c.is_uppercase()) {
            return false;
        }
        prev_lower_or_digit = c.is_lowercase() || c.is_ascii_digit();
    }
    !name.is_empty() && !name.starts_with("__")
}

fn is_camel_case(name: &str) -> bool {
    !name.is_empty()
        && name.chars().next().is_some_and(|c| c.is_uppercase())
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !name.contains("__")
}

fn is_screaming_snake_case(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_uppercase() || c.is_ascii_digit() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(source: &str) -> Vec<&'static str> {
        lint_source(source).unwrap().into_iter().map(|l| l.code).collect()
    }

    #[test]
    fn flags_unused_variable() {
        let lints = codes("fn main() {\n    let unused = 1;\n}\n");
        assert!(lints.contains(&"unused_variable"), "{:?}", lints);
    }

    #[test]
    fn uses_variable() {
        let lints = codes("fn main() {\n    let used = 1;\n    println!(\"{}\", used);\n}\n");
        assert!(!lints.contains(&"unused_variable"), "{:?}", lints);
    }

    #[test]
    fn lints_macro_definitions_and_bodies() {
        let lints = codes(
            "macro BadName(x) {\n    let unused = x;\n}\nfn main() {\n    let _ = BadName!(1);\n}\n",
        );
        assert!(lints.contains(&"non_snake_case"), "{:?}", lints);
        assert!(lints.contains(&"unused_variable"), "{:?}", lints);
    }

    #[test]
    fn flags_unused_mut() {
        let lints = codes("fn main() {\n    let mut x = 1;\n    println!(\"{}\", x);\n}\n");
        assert!(lints.contains(&"unused_mut"), "{:?}", lints);
    }

    #[test]
    fn allows_used_mut() {
        let lints = codes("fn main() {\n    let mut x = 1;\n    x += 1;\n    println!(\"{}\", x);\n}\n");
        assert!(!lints.contains(&"unused_mut"), "{:?}", lints);
    }

    #[test]
    fn flags_unused_import() {
        let lints = codes("use std::collections::HashMap;\n\nfn main() {}\n");
        assert!(lints.contains(&"unused_import"), "{:?}", lints);
    }

    #[test]
    fn allows_used_import() {
        let lints = codes(
            "use std::fs;\n\nfn main() {\n    let _ = fs::exists(\"x\");\n}\n",
        );
        assert!(!lints.contains(&"unused_import"), "{:?}", lints);
    }

    #[test]
    fn flags_unreachable_code() {
        let lints = codes(
            "fn f() -> i32 {\n    return 1;\n    let x = 2;\n    x\n}\n",
        );
        assert!(lints.contains(&"unreachable_code"), "{:?}", lints);
    }

    #[test]
    fn flags_bad_names() {
        let lints = codes("fn BadName() {}\nstruct lower_case;\nconst lowerConst: i32 = 1;\nfn main() {}\n");
        assert!(lints.contains(&"non_snake_case"), "{:?}", lints);
        assert!(lints.contains(&"non_camel_case_types"), "{:?}", lints);
        assert!(lints.contains(&"non_upper_case_globals"), "{:?}", lints);
    }

    #[test]
    fn flags_unused_function() {
        let lints = codes("fn helper() {}\nfn main() {}\n");
        assert!(lints.contains(&"unused_function"), "{:?}", lints);
    }

    #[test]
    fn readonly_method_calls_do_not_mark_mutated() {
        let lints = codes(
            "fn main() {\n    let mut s = String::from(\"abc\");\n    println!(\"{}\", s.len());\n}\n",
        );
        assert!(lints.contains(&"unused_mut"), "{:?}", lints);
    }

    #[test]
    fn mutating_method_calls_mark_mutated() {
        let lints = codes(
            "fn main() {\n    let mut s = String::from(\"abc\");\n    s.push('!');\n    println!(\"{}\", s);\n}\n",
        );
        assert!(!lints.contains(&"unused_mut"), "{:?}", lints);
    }

    #[test]
    fn tracks_user_method_receivers() {
        let lints = codes(
            "struct S { value: i32 }\nextend S {\n    fn get(&self) -> i32 { self.value }\n    fn bump(&mut self) { self.value += 1; }\n}\nfn main() {\n    let mut s = S { value: 1 };\n    println!(\"{}\", s.get());\n}\n",
        );
        assert!(lints.contains(&"unused_mut"), "{:?}", lints);
        let used = codes(
            "struct S { value: i32 }\nextend S {\n    fn bump(&mut self) { self.value += 1; }\n}\nfn main() {\n    let mut s = S { value: 1 };\n    s.bump();\n    println!(\"{}\", s.value);\n}\n",
        );
        assert!(!used.contains(&"unused_mut"), "{:?}", used);
    }

    #[test]
    fn index_in_assignment_counts_as_used() {
        let lints = codes(
            "fn main() {\n    let index = 0;\n    let mut values = [1, 2];\n    values[index] = 3;\n    println!(\"{}\", values[0]);\n}\n",
        );
        assert!(!lints.contains(&"unused_variable"), "{:?}", lints);
    }

    #[test]
    fn flags_unreachable_after_panic() {
        let lints = codes(
            "fn main() {\n    panic!(\"stop\");\n    let x = 1;\n}\n",
        );
        assert!(lints.contains(&"unreachable_code"), "{:?}", lints);
    }

    #[test]
    fn test_attribute_exempts_unused_function() {
        let lints = codes("@test\nfn works() {}\nfn main() {}\n");
        assert!(!lints.contains(&"unused_function"), "{:?}", lints);
    }

    #[test]
    fn clean_code_has_no_lints() {
        let src = r#"
struct Point {
    x: i32,
    y: i32,
}

extend Point {
    fn sum(&self) -> i32 {
        self.x + self.y
    }
}

fn main() {
    let p = Point { x: 1, y: 2 };
    let mut total = p.sum();
    total += 1;
    println!("{}", total);
}
"#;
        assert_eq!(codes(src), Vec::<&str>::new());
    }
}
