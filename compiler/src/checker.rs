//! Semantic analysis: name resolution, type checking and lowering to TIR.

#![allow(dead_code)]

use crate::ast::*;
use crate::diag::{Diagnostic, Result};
use crate::intel::*;
use crate::module::ModuleTree;
use crate::tir::{
    self, AnyTag, FormatPiece, TArm, TBlock, TClosure, TEnum, TExpr, TExprKind, TFn, TField, TLit,
    TParam, TPat, TStmt, TStruct, TVariant,
};
use crate::token::{Span, Token, TokenKind};
use crate::types::{FloatTy, IntTy, Ty};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path as FsPath, PathBuf};

pub fn check(tree: &ModuleTree) -> Result<tir::Program> {
    let (program, diag, _info) = check_detailed(tree);
    match program {
        Some(p) if diag.is_none() => Ok(p),
        _ => Err(diag.unwrap_or_else(|| Diagnostic::bare("compilation failed"))),
    }
}

/// Run the full check and return the program (if successful), the first
/// diagnostic (if any) and the semantic information collected for editor
/// tooling. Semantic info is available even when a checking error occurs
/// after some code has been analysed.
pub fn check_detailed(tree: &ModuleTree) -> (Option<tir::Program>, Option<Diagnostic>, SemanticInfo) {
    let mut checker = Checker::new();
    let result = (|| -> Result<tir::Program> {
        checker.collect(tree)?;
        if let Err(d) = checker.resolve_imports() {
            return Err(checker.attach_root(d));
        }
        checker.check_all()
    })();
    if result.is_err() {
        // Even when checking stopped at an error (for example a half-typed
        // method call), collect project items and members for completion.
        checker.collect_semantic_items();
    }
    let info = std::mem::take(&mut checker.semantic);
    match result {
        Ok(program) => (Some(program), None, info),
        Err(diag) => (None, Some(diag), info),
    }
}

// ---------------------------------------------------------------------------
// Declarations
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum Decl {
    Fn(String),
    Struct(String),
    Enum(String),
    Trait(String),
    Alias(String),
    Const(String),
    Module(String),
    Variant { enum_path: String, variant: String },
    Macro(String),
}

#[derive(Clone, Debug, Default)]
struct ModuleScope {
    names: HashMap<String, Decl>,
}

#[derive(Clone, Debug)]
struct FnBase {
    path: String,
    name: String,
    module: Vec<String>,
    decl: FnDecl,
    name_span: Span,
    is_extern: bool,
    no_mangle: bool,
    exported: bool,
    is_test: bool,
    volatile: bool,
    vis: Visibility,
}

#[derive(Clone, Debug)]
struct StructBase {
    path: String,
    name: String,
    module: Vec<String>,
    generics: Vec<String>,
    fields: Vec<(String, TypeExpr)>,
    /// Declaration spans of the named fields (parallel to `fields`).
    field_spans: Vec<Span>,
    name_span: Span,
    tuple: bool,
    volatile: bool,
    packed: bool,
    vis: Visibility,
}

#[derive(Clone, Debug)]
struct EnumBase {
    path: String,
    name: String,
    module: Vec<String>,
    generics: Vec<String>,
    variants: Vec<(String, FieldList)>,
    variant_spans: Vec<Span>,
    name_span: Span,
    volatile: bool,
    vis: Visibility,
}

#[derive(Clone, Debug)]
struct AliasBase {
    path: String,
    name: String,
    module: Vec<String>,
    generics: Vec<String>,
    ty: TypeExpr,
    name_span: Span,
    vis: Visibility,
}

#[derive(Clone, Debug)]
struct ConstBase {
    path: String,
    name: String,
    module: Vec<String>,
    decl: ConstDecl,
    name_span: Span,
    vis: Visibility,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct TraitBase {
    path: String,
    name: String,
    module: Vec<String>,
    decl: TraitDecl,
    name_span: Span,
    vis: Visibility,
}

#[derive(Clone, Debug)]
enum MacroKind {
    Params { params: Vec<Ident>, body: Block },
    Rules(Vec<MacroRule>),
}

#[derive(Clone, Debug)]
struct MacroBase {
    path: String,
    name: String,
    module: Vec<String>,
    kind: MacroKind,
    name_span: Span,
    vis: Visibility,
}

/// One active macro expansion's parameter bindings. Parameter references in
/// the expanded body are lowered as synthetic placeholder paths; lowering a
/// placeholder switches back to the caller's module and lowers the original
/// argument expression, preserving expected-type inference and caller-local
/// resolution.
#[derive(Clone, Debug)]
struct MacroArgFrame {
    caller_module: Vec<String>,
    args: HashMap<String, Expr>,
    /// First local scope belonging to the macro body. Unqualified local lookup
    /// stops at this floor so macro bodies cannot capture caller locals;
    /// argument placeholders temporarily lower with the caller's scope floor.
    scope_floor: usize,
}

#[derive(Clone, Debug)]
struct StructDef {
    canonical: String,
    base: String,
    ty: Ty,
    fields: Vec<(String, Ty)>,
    field_spans: Vec<Span>,
    tuple: bool,
    volatile: bool,
    packed: bool,
}

#[derive(Clone, Debug)]
struct VariantDef {
    name: String,
    name_span: Span,
    fields: Vec<(Option<String>, Ty)>,
    /// Declaration spans of named fields (parallel to `fields`).
    field_spans: Vec<Option<Span>>,
}

#[derive(Clone, Debug)]
struct EnumDef {
    canonical: String,
    base: String,
    ty: Ty,
    variants: Vec<VariantDef>,
    volatile: bool,
}

#[derive(Clone, Debug)]
struct EvaluatedConst {
    ty: Ty,
    value: ConstValue,
}

#[derive(Clone, Debug)]
enum ConstValue {
    Int(i128),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(String),
    Unit,
}

#[derive(Clone, Debug)]
struct MethodMatch {
    impl_block: ImplBlock,
    method: FnDecl,
    module: Vec<String>,
    subst: HashMap<String, Ty>,
    receiver: Option<Receiver>,
    trait_path: Option<String>,
    self_ty: Ty,
}

#[derive(Clone, Debug)]
struct FnSig {
    generics: Vec<String>,
    params: Vec<ParamSig>,
    ret: Ty,
    variadic: bool,
    /// Inner return type of an `async fn` (the value stored in its `Future`).
    async_inner_ret: Option<Ty>,
}

#[derive(Clone, Debug)]
struct ParamSig {
    name: String,
    ty: Ty,
    default: Option<Expr>,
    receiver: Option<Receiver>,
}

#[derive(Clone, Debug)]
struct Instance {
    c_name: String,
    source_name: String,
    module: Vec<String>,
    generics: Vec<String>,
    subst: HashMap<String, Ty>,
    params: Vec<(String, Ty)>,
    ret: Ty,
    receiver: Option<Receiver>,
    self_ty: Option<Ty>,
    decl: FnDecl,
    /// Lifetime parameters inherited from the enclosing extend block.
    impl_lifetimes: Vec<String>,
    is_test: bool,
    no_mangle: bool,
    exported: bool,
    volatile: bool,
    path: String,
    /// Inner return type of an `async fn`, before wrapping in `Future<T>`.
    async_inner_ret: Option<Ty>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum MoveState {
    #[default]
    Live,
    MaybeMoved,
    Moved,
}

fn merge_move_states(a: MoveState, b: MoveState) -> MoveState {
    match (a, b) {
        (MoveState::Moved, _) | (_, MoveState::Moved) => MoveState::Moved,
        (MoveState::MaybeMoved, _) | (_, MoveState::MaybeMoved) => MoveState::MaybeMoved,
        _ => MoveState::Live,
    }
}

fn merge_branch_move_states(a: MoveState, b: MoveState) -> MoveState {
    if a == b {
        a
    } else {
        MoveState::MaybeMoved
    }
}

fn paths_overlap(a: &[usize], b: &[usize]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RefOrigin {
    /// Borrows a local place in the current function.
    Local(String, Vec<usize>),
    /// Borrows through a function/method parameter with this lifetime label.
    Param(String),
    /// String literal, raw pointer/extern data, or static data.
    Static,
}

#[derive(Clone, Debug, Default)]
struct LifetimeInfo {
    declared: HashSet<String>,
    /// Lifetime label for each declaration parameter (including receiver).
    param_labels: Vec<Option<String>>,
    /// Resolved label for a returned reference-bearing type.
    ret_label: Option<String>,
    ret_ref_like: bool,
}

#[derive(Clone, Debug, Default)]
struct LocalVar {
    c_name: String,
    /// Source-level name, for diagnostics.
    source: String,
    ty: Ty,
    mutable: bool,
    /// Ownership state for this local and its field/tuple subplaces.
    /// An absent path is live; paths use struct/tuple field indices.
    place_states: HashMap<Vec<usize>, MoveState>,
    /// Reference provenance when this local holds a reference/string view.
    origins: Vec<RefOrigin>,
    /// Declaration span of the variable's name for go-to-definition.
    def_span: Span,
}

impl LocalVar {
    fn place_state(&self, path: &[usize]) -> MoveState {
        let mut state = MoveState::Live;
        for (moved_path, moved_state) in &self.place_states {
            if paths_overlap(moved_path, path) {
                state = merge_move_states(state, *moved_state);
            }
        }
        state
    }

    fn whole_state(&self) -> MoveState {
        self.place_states
            .get(&Vec::new())
            .copied()
            .unwrap_or(MoveState::Live)
    }

    fn exact_state(&self, path: &[usize]) -> MoveState {
        self.place_states
            .get(path)
            .copied()
            .unwrap_or(MoveState::Live)
    }

    fn mark_moved(&mut self, path: &[usize]) {
        self.place_states
            .retain(|p, _| !(p.len() >= path.len() && &p[..path.len()] == path));
        self.place_states.insert(path.to_vec(), MoveState::Moved);
    }

    fn mark_live(&mut self, path: &[usize]) {
        self.place_states
            .retain(|p, _| !(p.len() >= path.len() && &p[..path.len()] == path));
    }
}

#[derive(Clone, Debug)]
struct PendingMove {
    root: String,
    path: Vec<usize>,
    ty: Ty,
}

#[derive(Clone, Debug)]
struct CaptureVar {
    source_c_name: String,
    ty: Ty,
    mutable: bool,
}

/// An active borrow of a local variable.
#[derive(Clone, Debug)]
struct Loan {
    target: String,
    path: Vec<usize>,
    mutable: bool,
    /// Local that stores the reference, if any. Temporary borrows have no
    /// holder and end with the enclosing statement.
    holder: Option<String>,
}

#[derive(Default)]
struct FnState {
    module: Vec<String>,
    /// Module recorded on semantic info (hover/defs/...). Differs from
    /// `module` while lowering a macro body: names resolve in the macro's
    /// module, but spans belong to the caller's file.
    semantic_module: Option<Vec<String>>,
    subst: HashMap<String, Ty>,
    self_ty: Option<Ty>,
    ret_ty: Ty,
    scopes: Vec<HashMap<String, LocalVar>>,
    block_bufs: Vec<Vec<TStmt>>,
    loop_depth: usize,
    fn_c_name: String,
    /// Scope index that separates a closure's own bindings from captured
    /// (outer) scopes.
    capture_boundary: Option<usize>,
    /// Outer locals captured by value by the closure currently being lowered.
    captures: Vec<CaptureVar>,
    loans: Vec<Loan>,
    /// Locals moved since the last statement boundary; they are zeroed right
    /// after the consuming statement so drops never double-free.
    pending_moves: Vec<PendingMove>,
    /// Nonzero while lowering the base of a field/tuple place without
    /// rejecting partially moved siblings.
    place_base_depth: usize,
    /// Nonzero while lowering the target of an assignment.
    lvalue_depth: usize,
    /// Last source byte offset where each bare local name is used (for NLL).
    last_uses: HashMap<String, usize>,
    /// Lifetime signature metadata of the function currently being checked.
    lifetime_info: LifetimeInfo,
    /// Provenance of reference-producing call expressions, keyed by span.
    call_origins: HashMap<(usize, usize), Vec<RefOrigin>>,
    /// Provenance of compiler temporaries that hold references.
    temp_origins: HashMap<String, Vec<RefOrigin>>,
    /// Source span of each active lexical scope (parallel to `scopes`).
    scope_spans: Vec<Span>,
    /// Deferred action bodies for the enclosing function/closure.
    defers: Vec<TBlock>,
    /// Nonzero while lowering the body of a `defer` action.
    in_defer: usize,
    /// Locals from nested blocks that are out of scope at function exit;
    /// deferred actions may not reference them.
    defer_nested_locals: Option<HashSet<String>>,
    /// Highest scope index whose locals are visible at function exit.
    exit_scope_max: usize,
    /// True while lowering the body of an `async fn`.
    in_async: bool,
}

// ---------------------------------------------------------------------------
// Checker
// ---------------------------------------------------------------------------

pub struct Checker {
    scopes: HashMap<String, ModuleScope>,
    module_vis: HashMap<String, Visibility>,
    module_files: HashMap<String, String>,
    module_units: HashMap<String, String>,
    /// Module key -> (parent module path, name span of its `mod` declaration).
    module_decls: HashMap<String, (Vec<String>, Span)>,
    fn_bases: HashMap<String, FnBase>,
    struct_bases: HashMap<String, StructBase>,
    enum_bases: HashMap<String, EnumBase>,
    alias_bases: HashMap<String, AliasBase>,
    const_bases: HashMap<String, ConstBase>,
    trait_bases: HashMap<String, TraitBase>,
    macro_bases: HashMap<String, MacroBase>,
    /// Paths of user macros currently being expanded (cycle detection).
    macro_stack: Vec<String>,
    macro_args: Vec<MacroArgFrame>,
    macro_arg_seq: usize,
    impls: Vec<(ImplBlock, Vec<String>)>,
    uses: Vec<(UseDecl, Vec<String>)>,
    fn_order: Vec<String>,

    struct_defs: HashMap<String, StructDef>,
    enum_defs: HashMap<String, EnumDef>,
    /// Built-in derive macros requested per struct/enum/class base path.
    derived_traits: HashMap<String, HashSet<String>>,
    /// Base paths of structs/enums that have an `impl Drop` block.
    custom_drop_bases: HashSet<String>,
    /// Concrete ADT canonical key -> C name of its instantiated `Drop::drop`.
    drop_methods: HashMap<String, String>,
    instances: HashMap<String, Instance>,
    queue: Vec<String>,
    checked: HashSet<String>,
    extern_emitted: HashSet<String>,
    program: tir::Program,
    cur: FnState,
    counter: usize,
    const_cache: HashMap<String, EvaluatedConst>,
    const_stack: HashSet<String>,
    pub semantic: SemanticInfo,
}

impl Checker {
    fn new() -> Self {
        Self {
            scopes: HashMap::new(),
            module_vis: HashMap::new(),
            module_files: HashMap::new(),
            module_units: HashMap::new(),
            module_decls: HashMap::new(),
            fn_bases: HashMap::new(),
            struct_bases: HashMap::new(),
            enum_bases: HashMap::new(),
            alias_bases: HashMap::new(),
            const_bases: HashMap::new(),
            trait_bases: HashMap::new(),
            macro_bases: HashMap::new(),
            macro_stack: Vec::new(),
            macro_args: Vec::new(),
            macro_arg_seq: 0,
            impls: Vec::new(),
            uses: Vec::new(),
            fn_order: Vec::new(),
            struct_defs: HashMap::new(),
            enum_defs: HashMap::new(),
            derived_traits: HashMap::new(),
            custom_drop_bases: HashSet::new(),
            drop_methods: HashMap::new(),
            instances: HashMap::new(),
            queue: Vec::new(),
            checked: HashSet::new(),
            extern_emitted: HashSet::new(),
            program: tir::Program::default(),
            cur: FnState::default(),
            counter: 0,
            const_cache: HashMap::new(),
            const_stack: HashSet::new(),
            semantic: SemanticInfo::default(),
        }
    }

    // -----------------------------------------------------------------
    // Collection and imports
    // -----------------------------------------------------------------

    fn collect(&mut self, tree: &ModuleTree) -> Result<()> {
        self.register_module_files(&tree.root);
        self.register_module(&tree.root)
    }

    /// Seed file and visibility metadata for every module before item
    /// registration so declarations (for example `mod` targets and `@impl`
    /// paths) can resolve child files.
    fn register_module_files(&mut self, module: &crate::module::Module) {
        let key = mod_key(&module.path);
        self.module_vis.insert(key.clone(), module.vis);
        if let Some(file) = &module.file {
            let unit = file.display().to_string();
            self.module_files.insert(key.clone(), unit.clone());
            self.module_units.insert(key.clone(), unit);
        } else if module.path.first().map(|s| s.as_str()) == Some("std")
            && module.path.len() == 2
        {
            let unit = format!("(std)/{}.fe", module.path[1]);
            self.module_units.insert(key, unit);
        } else if !key.is_empty() {
            let parent_key = mod_key(&module.path[..module.path.len() - 1]);
            if let Some(parent_file) = self.module_files.get(&parent_key).cloned() {
                self.module_files.insert(key.clone(), parent_file);
            }
            if let Some(parent_unit) = self.module_units.get(&parent_key).cloned() {
                self.module_units.insert(key, parent_unit);
            }
        }
        for child in &module.children {
            self.register_module_files(child);
        }
    }

    fn register_module(&mut self, module: &crate::module::Module) -> Result<()> {
        let key = mod_key(&module.path);
        let mut scope = ModuleScope::default();
        self.seed_prelude(&mut scope);
        for (name, span) in &module.mod_decls {
            let mut decl_path = module.path.clone();
            decl_path.push(name.clone());
            self.module_decls
                .insert(mod_key(&decl_path), (module.path.clone(), *span));
            let child = module.children.iter().find(|c| c.name == *name);
            if child.map(|c| c.file.is_some()).unwrap_or(false) {
                let child_path = child.unwrap().path.clone();
                self.record_def_in(
                    &module.path,
                    *span,
                    &child_path,
                    Span::new(0, 1, 1, 1),
                    name,
                    "module",
                );
            } else {
                self.record_self_def(&module.path, *span, name, "module");
            }
        }

        for child in &module.children {
            let child_key = mod_key(&child.path);
            self.check_duplicate(&mut scope, &child.name, Decl::Module(child_key), module)?;
        }
        for item in &module.items {
            self.register_item(item, &module.path, &mut scope)?;
        }
        self.scopes.insert(key, scope);

        for child in &module.children {
            self.register_module(child)?;
        }
        Ok(())
    }

    fn seed_prelude(&self, scope: &mut ModuleScope) {
        let prelude = "std::prelude";
        for (name, decl) in [
            ("Option", Decl::Enum(format!("{}::Option", prelude))),
            ("Result", Decl::Enum(format!("{}::Result", prelude))),
            (
                "Some",
                Decl::Variant {
                    enum_path: format!("{}::Option", prelude),
                    variant: "Some".into(),
                },
            ),
            (
                "None",
                Decl::Variant {
                    enum_path: format!("{}::Option", prelude),
                    variant: "None".into(),
                },
            ),
            (
                "Ok",
                Decl::Variant {
                    enum_path: format!("{}::Result", prelude),
                    variant: "Ok".into(),
                },
            ),
            (
                "Err",
                Decl::Variant {
                    enum_path: format!("{}::Result", prelude),
                    variant: "Err".into(),
                },
            ),
        ] {
            scope.names.insert(name.to_string(), decl);
        }
    }

    fn check_duplicate(
        &self,
        scope: &mut ModuleScope,
        name: &str,
        decl: Decl,
        module: &crate::module::Module,
    ) -> Result<()> {
        if let Some(existing) = scope.names.get(name) {
            if existing != &decl {
                return Err(Diagnostic::bare(format!(
                    "the name `{}` is defined more than once in module `{}`",
                    name,
                    if module.path.is_empty() {
                        "crate".to_string()
                    } else {
                        module.path.join("::")
                    }
                )));
            }
        }
        scope.names.insert(name.to_string(), decl);
        Ok(())
    }

    fn record_derives(&mut self, base_path: &str, attrs: &[Attr], span: Span) -> Result<()> {
        for attr in attrs {
            if attr.name.last().map(|s| s.name.as_str()) != Some("derive") {
                continue;
            }
            for arg in &attr.args {
                let name = match arg {
                    AttrArg::Ident(n) => n.clone(),
                    AttrArg::Path(p) => p
                        .last()
                        .map(|i| i.name.clone())
                        .unwrap_or_default(),
                    _ => {
                        return Err(Diagnostic::error(
                            "derive trait names must be identifiers",
                            attr.span,
                        ))
                    }
                };
                if !matches!(
                    name.as_str(),
                    "Debug" | "Clone" | "Default" | "PartialEq" | "Eq" | "Hash"
                ) {
                    return Err(Diagnostic::error(
                        format!(
                            "unknown derive macro `{}` (supported: Debug, Clone, Default, PartialEq, Eq, Hash)",
                            name
                        ),
                        attr.span,
                    ));
                }
                self.derived_traits
                    .entry(base_path.to_string())
                    .or_default()
                    .insert(name);
            }
        }
        let _ = span;
        Ok(())
    }

    fn type_has_derive(&self, ty: &Ty, name: &str) -> bool {
        match ty {
            Ty::Adt { base, .. } => self
                .derived_traits
                .get(base)
                .map(|set| set.contains(name))
                .unwrap_or(false),
            _ => false,
        }
    }

    fn register_item(
        &mut self,
        item: &Item,
        module: &[String],
        scope: &mut ModuleScope,
    ) -> Result<()> {
        let has_derive_attr = item
            .attrs
            .iter()
            .any(|a| a.name.last().map(|s| s.name.as_str()) == Some("derive"));
        if has_derive_attr
            && !matches!(
                &item.kind,
                ItemKind::Struct(_) | ItemKind::Enum(_) | ItemKind::Class(_)
            )
        {
            return Err(Diagnostic::error(
                "`@derive` can only be applied to structs, enums or classes",
                item.span,
            ));
        }
        for attr in &item.attrs {
            let attr_name = attr.name.last().map(|s| s.name.as_str()).unwrap_or("");
            match attr_name {
                "link" => {
                    if let Some(AttrArg::Str(lib)) = attr.args.first() {
                        if !self.program.links.contains(lib) {
                            self.program.links.push(lib.clone());
                        }
                    }
                }
                "impl" => {
                    if !matches!(&item.kind, ItemKind::ExternBlock(_)) {
                        return Err(Diagnostic::error(
                            "`@impl` can only be applied to an `extern` block",
                            attr.span,
                        ));
                    }
                    if attr.args.len() != 1 {
                        return Err(Diagnostic::error(
                            "`@impl` expects exactly one string path argument, e.g. `@impl(\"file.c\")`",
                            attr.span,
                        ));
                    }
                    let raw = match &attr.args[0] {
                        AttrArg::Str(value) => value.clone(),
                        _ => {
                            return Err(Diagnostic::error(
                                "`@impl` expects a string path argument, e.g. `@impl(\"file.c\")`",
                                attr.span,
                            ))
                        }
                    };
                    if raw.trim().is_empty() {
                        return Err(Diagnostic::error(
                            "`@impl` path cannot be empty",
                            attr.span,
                        ));
                    }
                    let resolved = self.resolve_c_impl_path(&raw, module, attr.span)?;
                    if !self.program.c_impls.contains(&resolved) {
                        self.program.c_impls.push(resolved);
                    }
                }
                _ => {}
            }
        }
        match &item.kind {
            ItemKind::Fn(decl) => {
                let path = join_path(module, &decl.name.name);
                // `#[no_mangle]` only disables C name mangling; `extern "C" fn`
                // exports the symbol with external linkage and the source name.
                let exported = decl.abi.is_some();
                let no_mangle = has_attr(&item.attrs, "no_mangle") || exported;
                if no_mangle && !decl.generics.params.is_empty() {
                    return Err(Diagnostic::error(
                        "C-exported functions cannot be generic",
                        decl.name.span,
                    ));
                }
                let is_test = has_attr(&item.attrs, "test");
                let volatile = has_attr(&item.attrs, "volatile") || has_attr(&item.attrs, "keep");
                let base = FnBase {
                    path: path.clone(),
                    name: decl.name.name.clone(),
                    module: module.to_vec(),
                    decl: decl.clone(),
                    name_span: decl.name.span,
                    is_extern: decl.body.is_none(),
                    no_mangle,
                    exported,
                    is_test,
                    volatile,
                    vis: item.vis,
                };
                self.fn_bases.insert(path.clone(), base);
                self.fn_order.push(path.clone());
                self.record_self_def(module, decl.name.span, &decl.name.name, "function");
                scope.names.insert(decl.name.name.clone(), Decl::Fn(path));
            }
            ItemKind::Struct(decl) => {
                let path = join_path(module, &decl.name.name);
                self.record_derives(&path, &item.attrs, decl.name.span)?;
                let (fields, tuple) = flatten_fields(&decl.fields);
                let field_spans = field_list_spans(&decl.fields);
                self.struct_bases.insert(
                    path.clone(),
                    StructBase {
                        path: path.clone(),
                        name: decl.name.name.clone(),
                        module: module.to_vec(),
                        generics: generic_names(&decl.generics),
                        fields,
                        field_spans,
                        name_span: decl.name.span,
                        tuple,
                        volatile: has_attr(&item.attrs, "volatile") || has_attr(&item.attrs, "keep"),
                        packed: has_repr_packed(&item.attrs),
                        vis: item.vis,
                    },
                );
                self.record_self_def(module, decl.name.span, &decl.name.name, "struct");
                self.record_field_self_defs(module, &decl.fields, "field");
                scope.names.insert(decl.name.name.clone(), Decl::Struct(path));
            }
            ItemKind::Enum(decl) => {
                let path = join_path(module, &decl.name.name);
                self.record_derives(&path, &item.attrs, decl.name.span)?;
                self.enum_bases.insert(
                    path.clone(),
                    EnumBase {
                        path: path.clone(),
                        name: decl.name.name.clone(),
                        module: module.to_vec(),
                        generics: generic_names(&decl.generics),
                        variants: decl
                            .variants
                            .iter()
                            .map(|v| (v.name.name.clone(), v.fields.clone()))
                            .collect(),
                        variant_spans: decl.variants.iter().map(|v| v.name.span).collect(),
                        name_span: decl.name.span,
                        volatile: has_attr(&item.attrs, "volatile") || has_attr(&item.attrs, "keep"),
                        vis: item.vis,
                    },
                );
                self.record_self_def(module, decl.name.span, &decl.name.name, "enum");
                for v in &decl.variants {
                    self.record_self_def(module, v.name.span, &v.name.name, "variant");
                    self.record_field_self_defs(module, &v.fields, "field");
                }
                scope.names.insert(decl.name.name.clone(), Decl::Enum(path));
            }
            ItemKind::Trait(decl) => {
                let path = join_path(module, &decl.name.name);
                self.trait_bases.insert(
                    path.clone(),
                    TraitBase {
                        path: path.clone(),
                        name: decl.name.name.clone(),
                        module: module.to_vec(),
                        decl: decl.clone(),
                        name_span: decl.name.span,
                        vis: item.vis,
                    },
                );
                self.record_self_def(module, decl.name.span, &decl.name.name, "trait");
                for it in &decl.items {
                    if let ItemKind::Fn(f) = &it.kind {
                        self.record_self_def(module, f.name.span, &f.name.name, "method");
                    }
                }
                scope.names.insert(decl.name.name.clone(), Decl::Trait(path));
            }
            ItemKind::TypeAlias(decl) => {
                let path = join_path(module, &decl.name.name);
                self.alias_bases.insert(
                    path.clone(),
                    AliasBase {
                        path: path.clone(),
                        name: decl.name.name.clone(),
                        module: module.to_vec(),
                        generics: generic_names(&decl.generics),
                        ty: decl.ty.clone(),
                        name_span: decl.name.span,
                        vis: item.vis,
                    },
                );
                self.record_self_def(module, decl.name.span, &decl.name.name, "type");
                scope.names.insert(decl.name.name.clone(), Decl::Alias(path));
            }
            ItemKind::Const(decl) => {
                let path = join_path(module, &decl.name.name);
                self.const_bases.insert(
                    path.clone(),
                    ConstBase {
                        path: path.clone(),
                        name: decl.name.name.clone(),
                        module: module.to_vec(),
                        decl: decl.clone(),
                        name_span: decl.name.span,
                        vis: item.vis,
                    },
                );
                self.record_self_def(module, decl.name.span, &decl.name.name, "constant");
                scope.names.insert(decl.name.name.clone(), Decl::Const(path));
            }
            ItemKind::Impl(_) => {
                let block = match &item.kind {
                    ItemKind::Impl(i) => i.clone(),
                    _ => unreachable!(),
                };
                for it in &block.items {
                    if let ItemKind::Fn(f) = &it.kind {
                        self.record_self_def(module, f.name.span, &f.name.name, "method");
                    }
                }
                self.impls.push((block, module.to_vec()));
            }
            ItemKind::Use(u) => {
                self.uses.push((u.clone(), module.to_vec()));
            }
            ItemKind::ExternBlock(block) => {
                for ext in &block.items {
                    if let ExternItem::Fn(decl) = ext {
                        let path = join_path(module, &decl.name.name);
                        let base = FnBase {
                            path: path.clone(),
                            name: decl.name.name.clone(),
                            module: module.to_vec(),
                            decl: decl.clone(),
                            name_span: decl.name.span,
                            is_extern: true,
                            no_mangle: true,
                            exported: false,
                            is_test: false,
                            volatile: false,
                            // `pub extern "C" { ... }` exposes its declarations to
                            // other modules; a plain `extern` block stays private.
                            vis: item.vis,
                        };
                        self.fn_bases.insert(path.clone(), base);
                        self.fn_order.push(path.clone());
                        self.record_self_def(module, decl.name.span, &decl.name.name, "function");
                        scope.names.insert(decl.name.name.clone(), Decl::Fn(path));
                    }
                }
            }
            ItemKind::Mod(_) => {
                // Modules are handled by module.rs and registered as children.
            }
            ItemKind::Class(decl) => {
                let path = join_path(module, &decl.name.name);
                self.record_derives(&path, &item.attrs, decl.name.span)?;
                let fields: Vec<(String, TypeExpr)> = decl
                    .fields
                    .iter()
                    .map(|f| {
                        (
                            f.name
                                .as_ref()
                                .map(|n| n.name.clone())
                                .unwrap_or_default(),
                            f.ty.clone(),
                        )
                    })
                    .collect();
                let field_spans: Vec<Span> = decl
                    .fields
                    .iter()
                    .map(|f| f.name.as_ref().map(|n| n.span).unwrap_or_default())
                    .collect();
                self.struct_bases.insert(
                    path.clone(),
                    StructBase {
                        path: path.clone(),
                        name: decl.name.name.clone(),
                        module: module.to_vec(),
                        generics: generic_names(&decl.generics),
                        fields,
                        field_spans,
                        name_span: decl.name.span,
                        tuple: false,
                        volatile: has_attr(&item.attrs, "volatile") || has_attr(&item.attrs, "keep"),
                        packed: has_repr_packed(&item.attrs),
                        vis: item.vis,
                    },
                );
                scope.names.insert(decl.name.name.clone(), Decl::Struct(path));
                self.record_self_def(module, decl.name.span, &decl.name.name, "struct");
                for f in &decl.fields {
                    if let Some(n) = &f.name {
                        self.record_self_def(module, n.span, &n.name, "field");
                    }
                }
                for it in &decl.methods {
                    if let ItemKind::Fn(f) = &it.kind {
                        self.record_self_def(module, f.name.span, &f.name.name, "method");
                    }
                }
                let self_ty = TypeExpr {
                    kind: TypeExprKind::Path {
                        path: Path {
                            leading_colons: false,
                            segments: vec![decl.name.clone()],
                        },
                        args: Vec::new(),
                    },
                    span: decl.name.span,
                };
                self.impls.push((
                    ImplBlock {
                        generics: decl.generics.clone(),
                        trait_path: None,
                        self_ty,
                        items: decl.methods.clone(),
                    },
                    module.to_vec(),
                ));
            }
            ItemKind::Macro(decl) => {
                let path = join_path(module, &decl.name.name);
                let mut seen = HashSet::new();
                for param in &decl.params {
                    if !seen.insert(param.name.clone()) {
                        return Err(Diagnostic::error(
                            format!(
                                "macro `{}` has duplicate parameter `{}`",
                                decl.name.name, param.name
                            ),
                            param.span,
                        ));
                    }
                }
                self.macro_bases.insert(
                    path.clone(),
                    MacroBase {
                        path: path.clone(),
                        name: decl.name.name.clone(),
                        module: module.to_vec(),
                        kind: MacroKind::Params {
                            params: decl.params.clone(),
                            body: decl.body.clone(),
                        },
                        name_span: decl.name.span,
                        vis: item.vis,
                    },
                );
                self.record_self_def(module, decl.name.span, &decl.name.name, "macro");
                scope.names.insert(decl.name.name.clone(), Decl::Macro(path));
            }
            ItemKind::MacroRules(decl) => {
                let path = join_path(module, &decl.name.name);
                if decl.rules.is_empty() {
                    return Err(Diagnostic::error(
                        format!("macro_rules `{}` must have at least one rule", decl.name.name),
                        decl.name.span,
                    ));
                }
                self.macro_bases.insert(
                    path.clone(),
                    MacroBase {
                        path: path.clone(),
                        name: decl.name.name.clone(),
                        module: module.to_vec(),
                        kind: MacroKind::Rules(decl.rules.clone()),
                        name_span: decl.name.span,
                        vis: item.vis,
                    },
                );
                self.record_self_def(module, decl.name.span, &decl.name.name, "macro");
                scope.names.insert(decl.name.name.clone(), Decl::Macro(path));
            }
        }
        Ok(())
    }

    fn resolve_imports(&mut self) -> Result<()> {
        let uses = self.uses.clone();
        for (use_decl, module) in uses {
            self.import_tree(&use_decl.tree, &module)?;
        }
        Ok(())
    }

    fn import_tree(&mut self, tree: &UseTree, module: &[String]) -> Result<()> {
        match &tree.kind {
            UseTreeKind::Path(path) => {
                let decl = self.resolve_use_path(module, path)?;
                let name = path
                    .segments
                    .last()
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                self.insert_import(module, &name, decl, tree.span)
            }
            UseTreeKind::Alias { path, alias } => {
                let decl = self.resolve_use_path(module, path)?;
                self.insert_import(module, &alias.name, decl, tree.span)
            }
            UseTreeKind::Glob(path) => {
                let decl = self.resolve_use_path(module, path)?;
                let Decl::Module(target) = decl else {
                    return Err(Diagnostic::error("glob import requires a module", tree.span));
                };
                let names: Vec<(String, Decl)> = self
                    .scopes
                    .get(&target)
                    .map(|s| s.names.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                    .unwrap_or_default();
                let target_path = split_mod_key(&target);
                for (name, decl) in names {
                    if !self.accessible_from(module, &target_path, self.decl_vis(&decl)) {
                        continue;
                    }
                    self.insert_import(module, &name, decl, tree.span)?;
                }
                Ok(())
            }
            UseTreeKind::Group { items, .. } => {
                for item in items {
                    self.import_tree(item, module)?;
                }
                Ok(())
            }
        }
    }

    fn insert_import(
        &mut self,
        module: &[String],
        name: &str,
        decl: Decl,
        span: Span,
    ) -> Result<()> {
        let key = mod_key(module);
        let scope = self.scopes.get_mut(&key).expect("module scope");
        if let Some(existing) = scope.names.get(name) {
            if existing != &decl {
                return Err(Diagnostic::error(
                    format!("the name `{}` is imported more than once", name),
                    span,
                ));
            }
        }
        scope.names.insert(name.to_string(), decl);
        Ok(())
    }

    fn resolve_use_path(&mut self, module: &[String], path: &Path) -> Result<Decl> {
        let mut segs: Vec<String> = path.segments.iter().map(|s| s.name.clone()).collect();
        let mut current: Vec<String> = Vec::new();
        let mut seg_offset = 0usize;
        if !segs.is_empty() {
            match segs[0].as_str() {
                "crate" => {
                    segs.remove(0);
                    seg_offset += 1;
                }
                "self" => {
                    segs.remove(0);
                    seg_offset += 1;
                    current = module.to_vec();
                }
                "super" => {
                    while segs.first().map(|s| s.as_str()) == Some("super") {
                        segs.remove(0);
                        seg_offset += 1;
                        current.pop();
                    }
                }
                _ => {}
            }
        }
        if segs.is_empty() {
            return Err(Diagnostic::error("empty use path", path_span(path)));
        }
        for (i, seg) in segs.iter().enumerate() {
            let decl = {
                let scope = self.scopes.get(&mod_key(&current)).ok_or_else(|| {
                    Diagnostic::error(
                        format!("cannot find module `{}`", mod_display(&current)),
                        path_span(path),
                    )
                })?;
                scope.names.get(seg).cloned().ok_or_else(|| {
                    Diagnostic::error(
                        format!(
                            "cannot find `{}` in module `{}`",
                            seg,
                            if current.is_empty() {
                                "crate".to_string()
                            } else {
                                current.join("::")
                            }
                        ),
                        path_span(path),
                    )
                })?
            };
            self.check_access(module, &current, seg, &decl, path_span(path))?;
            let usage_span = path
                .segments
                .get(seg_offset + i)
                .map(|s| s.span)
                .unwrap_or_default();
            self.record_decl_def(module, usage_span, &decl);
            if i + 1 == segs.len() {
                return Ok(decl);
            }
            match decl {
                Decl::Module(path) => current = split_mod_key(&path),
                _ => {
                    return Err(Diagnostic::error(
                        format!("`{}` is not a module", seg),
                        path_span(path),
                    ))
                }
            }
        }
        Err(Diagnostic::error("invalid use path", path_span(path)))
    }

    // -----------------------------------------------------------------
    // Types
    // -----------------------------------------------------------------

    fn resolve_type(&mut self, ty: &TypeExpr) -> Result<Ty> {
        let subst = self.cur.subst.clone();
        let module = self.cur.module.clone();
        let self_ty = self.cur.self_ty.clone();
        self.resolve_type_in(ty, &subst, &module, self_ty.as_ref())
    }

    fn resolve_type_in(
        &mut self,
        ty: &TypeExpr,
        subst: &HashMap<String, Ty>,
        module: &[String],
        self_ty: Option<&Ty>,
    ) -> Result<Ty> {
        match &ty.kind {
            TypeExprKind::Path { path, args } => {
                let arg_tys = self.resolve_generic_type_args(args, subst, module, self_ty)?;
                if path.segments.len() == 1 {
                    let name = path.segments[0].name.as_str();
                    if let Some(t) = subst.get(name) {
                        return Ok(t.clone());
                    }
                    if name == "Self" {
                        return self_ty.cloned().ok_or_else(|| {
                            Diagnostic::error("`Self` is only valid inside an impl", ty.span)
                        });
                    }
                    if let Some(prim) = primitive_type(name) {
                        return Ok(prim);
                    }
                    if name == "Vec" {
                        if arg_tys.len() != 1 {
                            return Err(Diagnostic::error(
                                "`Vec` requires exactly one type argument",
                                ty.span,
                            ));
                        }
                        return Ok(Ty::Vec(Box::new(arg_tys.into_iter().next().unwrap())));
                    }
                    if name == "HashMap" {
                        if arg_tys.len() != 2 {
                            return Err(Diagnostic::error(
                                "`HashMap` requires exactly two type arguments",
                                ty.span,
                            ));
                        }
                        let mut it = arg_tys.into_iter();
                        return Ok(Ty::HashMap(
                            Box::new(it.next().unwrap()),
                            Box::new(it.next().unwrap()),
                        ));
                    }
                    if name == "str" {
                        return Ok(Ty::Str);
                    }
                    if name == "String" {
                        return Ok(Ty::String);
                    }
                    if name == "any" {
                        return Ok(Ty::Any);
                    }
                    if name == "void" {
                        return Ok(Ty::Unit);
                    }
                }
                let decl = self.resolve_decl_path(module, path)?;
                match decl {
                    Decl::Struct(base) => self.instantiate_struct(&base, arg_tys),
                    Decl::Enum(base) => self.instantiate_enum(&base, arg_tys),
                    Decl::Alias(path) => self.resolve_alias(&path, arg_tys, ty.span),
                    _ => Err(Diagnostic::error(
                        format!("expected a type, found `{}`", path.display()),
                        ty.span,
                    )),
                }
            }
            TypeExprKind::Ref {
                mutable,
                lifetime: _,
                inner,
            } => {
                let inner = self.resolve_type_in(inner, subst, module, self_ty)?;
                if inner == Ty::Str {
                    Ok(Ty::Str)
                } else if let Ty::Slice(_) = inner {
                    // A slice is already a borrowed view.
                    Ok(inner)
                } else if matches!(inner, Ty::Dyn(_)) {
                    // `&dyn Trait` is a fat pointer represented by the trait
                    // object itself.
                    Ok(inner)
                } else {
                    Ok(Ty::Ref(*mutable, Box::new(inner)))
                }
            }
            TypeExprKind::RawPtr { mutable, inner } => {
                let inner = self.resolve_type_in(inner, subst, module, self_ty)?;
                Ok(Ty::RawPtr(*mutable, Box::new(inner)))
            }
            TypeExprKind::Array { elem, len } => {
                let elem = self.resolve_type_in(elem, subst, module, self_ty)?;
                let len = match len {
                    Some(expr) => self.eval_const_usize_in(expr, module)?,
                    None => {
                        return Err(Diagnostic::error(
                            "array type requires a length",
                            ty.span,
                        ))
                    }
                };
                Ok(Ty::Array(Box::new(elem), len))
            }
            TypeExprKind::Slice(elem) => {
                let elem = self.resolve_type_in(elem, subst, module, self_ty)?;
                Ok(Ty::Slice(Box::new(elem)))
            }
            TypeExprKind::Tuple(items) => {
                let mut tys = Vec::new();
                for item in items {
                    tys.push(self.resolve_type_in(item, subst, module, self_ty)?);
                }
                Ok(Ty::Tuple(tys))
            }
            TypeExprKind::FnPtr { params, ret } => {
                let mut ps = Vec::new();
                for p in params {
                    ps.push(self.resolve_type_in(p, subst, module, self_ty)?);
                }
                let r = self.resolve_type_in(ret, subst, module, self_ty)?;
                Ok(Ty::FnPtr(ps, Box::new(r)))
            }
            TypeExprKind::Dyn(path) => {
                let trait_path = self.resolve_trait_path(path, module)?;
                self.ensure_dyn_trait(&trait_path)?;
                Ok(Ty::Dyn(trait_path))
            }
            TypeExprKind::Infer => Err(Diagnostic::error(
                "`_` is not allowed in this type position",
                ty.span,
            )),
            TypeExprKind::Never => Ok(Ty::Never),
            TypeExprKind::Unit => Ok(Ty::Unit),
        }
    }

    fn resolve_generic_type_args(
        &mut self,
        args: &[GenericArg],
        subst: &HashMap<String, Ty>,
        module: &[String],
        self_ty: Option<&Ty>,
    ) -> Result<Vec<Ty>> {
        let mut out = Vec::new();
        for arg in args {
            match arg {
                GenericArg::Type(t) => out.push(self.resolve_type_in(t, subst, module, self_ty)?),
                GenericArg::Lifetime(_) => {}
                GenericArg::Const(e) => {
                    let n = self.eval_const_usize(e)?;
                    out.push(Ty::Int(IntTy::Usize));
                    let _ = n;
                }
            }
        }
        Ok(out)
    }

    fn resolve_alias(&mut self, path: &str, args: Vec<Ty>, span: Span) -> Result<Ty> {
        let base = self
            .alias_bases
            .get(path)
            .cloned()
            .ok_or_else(|| Diagnostic::error(format!("unknown type alias `{}`", path), span))?;
        if base.generics.len() != args.len() {
            return Err(Diagnostic::error(
                format!(
                    "type alias `{}` expects {} arguments, found {}",
                    base.name,
                    base.generics.len(),
                    args.len()
                ),
                span,
            ));
        }
        let subst: HashMap<String, Ty> =
            base.generics.iter().cloned().zip(args).collect();
        let module = base.module.clone();
        self.resolve_type_in(&base.ty, &subst, &module, None)
    }

    fn instantiate_struct(&mut self, base_path: &str, args: Vec<Ty>) -> Result<Ty> {
        let base = self
            .struct_bases
            .get(base_path)
            .cloned()
            .ok_or_else(|| Diagnostic::bare(format!("unknown struct `{}`", base_path)))?;
        if base.generics.len() != args.len() {
            return Err(Diagnostic::bare(format!(
                "struct `{}` expects {} type arguments, found {}",
                base.name,
                base.generics.len(),
                args.len()
            )));
        }
        for arg in &args {
            self.ensure_type(arg)?;
        }
        let key = Ty::adt_key(base_path, &args);
        if self.struct_defs.contains_key(&key) {
            return Ok(Ty::adt(base_path, args));
        }
        // Insert a placeholder first so recursive types terminate.
        self.struct_defs.insert(
            key.clone(),
            StructDef {
                canonical: key.clone(),
                base: base_path.to_string(),
                ty: Ty::adt(base_path, args.clone()),
                fields: Vec::new(),
                field_spans: base.field_spans.clone(),
                tuple: base.tuple,
                volatile: base.volatile,
                packed: base.packed,
            },
        );
        let subst: HashMap<String, Ty> = base.generics.iter().cloned().zip(args.iter().cloned()).collect();
        let mut fields = Vec::new();
        for (name, texpr) in &base.fields {
            let ty = self.resolve_type_in(texpr, &subst, &base.module, None)?;
            self.ensure_type(&ty)?;
            fields.push((name.clone(), ty));
        }
        if let Some(def) = self.struct_defs.get_mut(&key) {
            def.fields = fields;
        }
        Ok(Ty::adt(base_path, args))
    }

    fn instantiate_enum(&mut self, base_path: &str, args: Vec<Ty>) -> Result<Ty> {
        let base = self
            .enum_bases
            .get(base_path)
            .cloned()
            .ok_or_else(|| Diagnostic::bare(format!("unknown enum `{}`", base_path)))?;
        if base.generics.len() != args.len() {
            return Err(Diagnostic::bare(format!(
                "enum `{}` expects {} type arguments, found {}",
                base.name,
                base.generics.len(),
                args.len()
            )));
        }
        for arg in &args {
            self.ensure_type(arg)?;
        }
        let key = Ty::adt_key(base_path, &args);
        if self.enum_defs.contains_key(&key) {
            return Ok(Ty::adt(base_path, args));
        }
        self.enum_defs.insert(
            key.clone(),
            EnumDef {
                canonical: key.clone(),
                base: base_path.to_string(),
                ty: Ty::adt(base_path, args.clone()),
                variants: Vec::new(),
                volatile: base.volatile,
            },
        );
        let subst: HashMap<String, Ty> = base.generics.iter().cloned().zip(args.iter().cloned()).collect();
        let mut variants = Vec::new();
        for (vi, (name, fields)) in base.variants.iter().enumerate() {
            let mut out = Vec::new();
            let mut out_spans = Vec::new();
            match fields {
                FieldList::Unit => {}
                FieldList::Named(list) => {
                    for f in list {
                        let ty = self.resolve_type_in(&f.ty, &subst, &base.module, None)?;
                        self.ensure_type(&ty)?;
                        out.push((f.name.as_ref().map(|n| n.name.clone()), ty));
                        out_spans.push(f.name.as_ref().map(|n| n.span));
                    }
                }
                FieldList::Tuple(list) => {
                    for f in list {
                        let ty = self.resolve_type_in(&f.ty, &subst, &base.module, None)?;
                        self.ensure_type(&ty)?;
                        out.push((None, ty));
                        out_spans.push(None);
                    }
                }
            }
            variants.push(VariantDef {
                name: name.clone(),
                name_span: base.variant_spans.get(vi).copied().unwrap_or_default(),
                fields: out,
                field_spans: out_spans,
            });
        }
        if let Some(def) = self.enum_defs.get_mut(&key) {
            def.variants = variants;
        }
        Ok(Ty::adt(base_path, args))
    }

    fn option_of(&mut self, elem: Ty) -> Result<Ty> {
        let ty = Ty::adt("std::prelude::Option", vec![elem]);
        self.ensure_type(&ty)?;
        Ok(ty)
    }

    fn ensure_dyn_trait(&mut self, trait_path: &str) -> Result<()> {
        if self.program.dyn_traits.iter().any(|d| d.name == trait_path) {
            return Ok(());
        }
        let base = self
            .trait_bases
            .get(trait_path)
            .cloned()
            .ok_or_else(|| Diagnostic::bare(format!("unknown trait `{}`", trait_path)))?;
        // Placeholder first so self-referential method signatures terminate.
        self.program.dyn_traits.push(tir::DynTraitDef {
            name: trait_path.to_string(),
            methods: Vec::new(),
        });
        let self_ty = Ty::Dyn(trait_path.to_string());
        let mut methods = Vec::new();
        for item in &base.decl.items {
            let ItemKind::Fn(decl) = &item.kind else {
                continue;
            };
            let Some(receiver) = decl.params.first().and_then(|p| p.receiver) else {
                continue;
            };
            if receiver == Receiver::Value {
                return Err(Diagnostic::error(
                    format!(
                        "trait `{}` is not object-safe: `{}` takes `self` by value",
                        base.name, decl.name.name
                    ),
                    decl.name.span,
                ));
            }
            if !decl.generics.params.is_empty() {
                return Err(Diagnostic::error(
                    format!(
                        "trait `{}` is not object-safe: `{}` has generic parameters",
                        base.name, decl.name.name
                    ),
                    decl.name.span,
                ));
            }
            let sig = self.resolve_sig(
                decl,
                &base.module,
                Some(&self_ty),
                &[],
                &HashMap::new(),
            )?;
            let params: Vec<(String, Ty)> = sig
                .params
                .iter()
                .skip(1)
                .map(|p| (p.name.clone(), p.ty.clone()))
                .collect();
            methods.push(tir::DynMethodDef {
                name: decl.name.name.clone(),
                params,
                ret: sig.ret,
                mutable_receiver: receiver == Receiver::RefMut,
            });
        }
        if let Some(def) = self
            .program
            .dyn_traits
            .iter_mut()
            .find(|d| d.name == trait_path)
        {
            def.methods = methods;
        }
        Ok(())
    }

    fn dyn_vtable_methods(
        &mut self,
        concrete: &Ty,
        trait_path: &str,
        source_mutable: bool,
        span: Span,
    ) -> Result<Vec<String>> {
        self.ensure_dyn_trait(trait_path)?;
        let def = self
            .program
            .dyn_traits
            .iter()
            .find(|d| d.name == trait_path)
            .cloned()
            .ok_or_else(|| Diagnostic::bare("unknown trait object type"))?;
        let mut out = Vec::new();
        for method in &def.methods {
            if method.mutable_receiver && !source_mutable {
                return Err(Diagnostic::error(
                    format!(
                        "cannot coerce an immutable reference to `dyn {}`: `{}` requires `&mut self`",
                        trait_path, method.name
                    ),
                    span,
                ));
            }
            let Some(m) = self.find_method(concrete, &method.name, Some(true))? else {
                return Err(Diagnostic::error(
                    format!(
                        "`{}` does not implement `{}` (missing `{}`)",
                        concrete, trait_path, method.name
                    ),
                    span,
                ));
            };
            let c_name = self.method_c_name(&m, &[]);
            self.instantiate_method(&m, &m.subst, c_name.clone())?;
            out.push(c_name);
        }
        Ok(out)
    }

    fn is_stable_place(&self, e: &TExpr) -> bool {
        match &e.kind {
            TExprKind::Var(name) => self.is_local_c_name(name),
            TExprKind::EnvField { .. } => true,
            TExprKind::Field { base, .. }
            | TExprKind::TupleField { base, .. }
            | TExprKind::Index { base, .. } => self.is_stable_place(base),
            TExprKind::VecIndex { vec, .. } => self.is_stable_place(vec),
            TExprKind::Deref(_) => true,
            _ => false,
        }
    }

    /// For borrowed parameters: keep an owned temporary argument in a
    /// droppable local so it is freed at scope exit.
    fn borrow_temp(&mut self, e: TExpr) -> Result<TExpr> {
        if self.needs_drop(&e.ty) && !self.is_stable_place(&e) {
            let ty = e.ty.clone();
            let span = e.span;
            let tmp = self.declare_local("_arg", ty.clone(), false, span);
            self.emit(TStmt::Let {
                name: tmp.clone(),
                ty: ty.clone(),
                init: Some(e),
                owned: true,
            });
            self.cur
                .temp_origins
                .insert(tmp.clone(), vec![RefOrigin::Local(tmp.clone(), Vec::new())]);
            Ok(TExpr::new(TExprKind::Var(tmp), ty, span))
        } else {
            Ok(e)
        }
    }

    fn string_view(&self, e: TExpr, span: Span) -> TExpr {
        if e.ty == Ty::Str {
            return e;
        }
        TExpr::new(
            TExprKind::Call {
                func: "iron_string_as_str".into(),
                args: vec![e],
            },
            Ty::Str,
            span,
        )
    }

    /// Make sure every concrete ADT mentioned in `ty` has a definition.
    fn ensure_type(&mut self, ty: &Ty) -> Result<()> {
        match ty {
            Ty::Adt { base, args } => {
                for arg in args {
                    self.ensure_type(arg)?;
                }
                let key = Ty::adt_key(base, args);
                if self.struct_defs.contains_key(&key) || self.enum_defs.contains_key(&key) {
                    return Ok(());
                }
                if self.struct_bases.contains_key(base) {
                    self.instantiate_struct(base, args.clone())?;
                } else if self.enum_bases.contains_key(base) {
                    self.instantiate_enum(base, args.clone())?;
                } else {
                    return Err(Diagnostic::bare(format!("unknown type `{}`", key)));
                }
                Ok(())
            }
            Ty::Vec(inner) | Ty::Slice(inner) | Ty::Ref(_, inner) | Ty::RawPtr(_, inner) => {
                self.ensure_type(inner)
            }
            Ty::HashMap(k, v) => {
                self.ensure_type(k)?;
                self.ensure_type(v)
            }
            Ty::Array(inner, _) => self.ensure_type(inner),
            Ty::Tuple(items) => {
                for item in items {
                    self.ensure_type(item)?;
                }
                Ok(())
            }
            Ty::FnPtr(params, ret) => {
                for p in params {
                    self.ensure_type(p)?;
                }
                self.ensure_type(ret)
            }
            _ => Ok(()),
        }
    }

    fn eval_const_usize(&mut self, expr: &Expr) -> Result<usize> {
        let module = self.cur.module.clone();
        self.eval_const_usize_in(expr, &module)
    }

    fn eval_const_usize_in(&mut self, expr: &Expr, module: &[String]) -> Result<usize> {
        let c = self.eval_const_expr(expr, Some(&Ty::usize()), module)?;
        match c.value {
            ConstValue::Int(v) if v >= 0 => Ok(v as usize),
            _ => Err(Diagnostic::error(
                "array length must be a non-negative integer constant",
                expr.span,
            )),
        }
    }

    fn eval_const(&mut self, path: &str) -> Result<EvaluatedConst> {
        if let Some(c) = self.const_cache.get(path) {
            return Ok(c.clone());
        }
        if self.const_stack.contains(path) {
            return Err(Diagnostic::bare(format!(
                "cyclic constant definition `{}`",
                path
            )));
        }
        let base = self
            .const_bases
            .get(path)
            .cloned()
            .ok_or_else(|| Diagnostic::bare(format!("unknown constant `{}`", path)))?;
        self.const_stack.insert(path.to_string());
        let expected = match &base.decl.ty {
            Some(te) => Some(self.resolve_type_in(te, &HashMap::new(), &base.module, None)?),
            None => None,
        };
        let result = self.eval_const_expr(&base.decl.value, expected.as_ref(), &base.module)?;
        self.const_stack.remove(path);
        self.const_cache.insert(path.to_string(), result.clone());
        Ok(result)
    }

    fn eval_const_expr(
        &mut self,
        expr: &Expr,
        expected: Option<&Ty>,
        module: &[String],
    ) -> Result<EvaluatedConst> {
        let check_expected = |ty: &Ty, span: Span| -> Result<()> {
            if let Some(exp) = expected {
                if ty != exp && !exp.is_error() {
                    return Err(Diagnostic::error(
                        format!("expected `{}`, found `{}`", exp, ty),
                        span,
                    ));
                }
            }
            Ok(())
        };
        match &expr.kind {
            ExprKind::Int { value, suffix } => {
                let e = self.lower_int(*value, suffix.as_deref(), expected, expr.span)?;
                match e.kind {
                    TExprKind::Int(v) => Ok(EvaluatedConst {
                        ty: e.ty,
                        value: ConstValue::Int(v),
                    }),
                    TExprKind::Float(v) => Ok(EvaluatedConst {
                        ty: e.ty,
                        value: ConstValue::Float(v),
                    }),
                    _ => unreachable!(),
                }
            }
            ExprKind::Float { value, suffix } => {
                let e = self.lower_float(*value, suffix.as_deref(), expected, expr.span)?;
                Ok(EvaluatedConst {
                    ty: e.ty,
                    value: ConstValue::Float(*value),
                })
            }
            ExprKind::Bool(b) => {
                check_expected(&Ty::Bool, expr.span)?;
                Ok(EvaluatedConst {
                    ty: Ty::Bool,
                    value: ConstValue::Bool(*b),
                })
            }
            ExprKind::Char(c) => {
                check_expected(&Ty::Char, expr.span)?;
                Ok(EvaluatedConst {
                    ty: Ty::Char,
                    value: ConstValue::Char(*c),
                })
            }
            ExprKind::Str(s) => {
                check_expected(&Ty::Str, expr.span)?;
                Ok(EvaluatedConst {
                    ty: Ty::Str,
                    value: ConstValue::Str(s.clone()),
                })
            }
            ExprKind::Unit => Ok(EvaluatedConst {
                ty: Ty::Unit,
                value: ConstValue::Unit,
            }),
            ExprKind::Path(path) => {
                let (decl, rest) = self.resolve_prefix(module, path)?;
                if !rest.is_empty() {
                    return self.err("invalid constant path", expr.span);
                }
                match decl {
                    Decl::Const(p) => {
                        let c = self.eval_const(&p)?;
                        check_expected(&c.ty, expr.span)?;
                        Ok(c)
                    }
                    _ => self.err("path does not name a constant", expr.span),
                }
            }
            ExprKind::Unary { op, expr: inner } => {
                let v = self.eval_const_expr(inner, expected, module)?;
                match (op, v.value) {
                    (UnOp::Neg, ConstValue::Int(n)) => {
                        let Ty::Int(it) = v.ty else {
                            return self.err("cannot negate this constant", expr.span);
                        };
                        if !fits_int(-n, it) {
                            return self.err("constant overflow", expr.span);
                        }
                        Ok(EvaluatedConst {
                            ty: v.ty,
                            value: ConstValue::Int(-n),
                        })
                    }
                    (UnOp::Neg, ConstValue::Float(f)) => Ok(EvaluatedConst {
                        ty: v.ty,
                        value: ConstValue::Float(-f),
                    }),
                    (UnOp::Not, ConstValue::Bool(b)) => Ok(EvaluatedConst {
                        ty: Ty::Bool,
                        value: ConstValue::Bool(!b),
                    }),
                    (UnOp::BitNot, ConstValue::Int(n)) => {
                        let Ty::Int(it) = v.ty else {
                            return self.err("`~` requires an integer", expr.span);
                        };
                        Ok(EvaluatedConst {
                            ty: v.ty,
                            value: ConstValue::Int(truncate_int(!n, it)),
                        })
                    }
                    _ => self.err("invalid constant unary operation", expr.span),
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let lhs_expected = if matches!(
                    op,
                    BinOp::Eq
                        | BinOp::Ne
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                        | BinOp::And
                        | BinOp::Or
                ) {
                    None
                } else {
                    expected
                };
                let l = self.eval_const_expr(lhs, lhs_expected, module)?;
                let r = self.eval_const_expr(rhs, Some(&l.ty), module)?;
                let (ty, value) = self.eval_const_binary(*op, &l, &r, expr.span)?;
                check_expected(&ty, expr.span)?;
                Ok(EvaluatedConst { ty, value })
            }
            ExprKind::Cast { expr: inner, ty } => {
                let target = self.resolve_type_in(ty, &HashMap::new(), module, None)?;
                let v = self.eval_const_expr(inner, None, module)?;
                let value = match (&v.value, &target) {
                    (ConstValue::Int(n), Ty::Int(it)) => ConstValue::Int(truncate_int(*n, *it)),
                    (ConstValue::Int(n), Ty::Float(_)) => ConstValue::Float(*n as f64),
                    (ConstValue::Float(f), Ty::Int(it)) => {
                        ConstValue::Int(truncate_int(*f as i128, *it))
                    }
                    (ConstValue::Float(f), Ty::Float(_)) => ConstValue::Float(*f),
                    (ConstValue::Bool(b), Ty::Int(it)) => {
                        ConstValue::Int(truncate_int(*b as i128, *it))
                    }
                    (ConstValue::Char(c), Ty::Int(it)) => {
                        ConstValue::Int(truncate_int(*c as i128, *it))
                    }
                    _ => return self.err("unsupported constant cast", expr.span),
                };
                Ok(EvaluatedConst {
                    ty: target,
                    value,
                })
            }
            _ => self.err(
                "this expression is not supported in constants yet",
                expr.span,
            ),
        }
    }

    fn eval_const_binary(
        &self,
        op: BinOp,
        l: &EvaluatedConst,
        r: &EvaluatedConst,
        span: Span,
    ) -> Result<(Ty, ConstValue)> {
        use BinOp::*;
        use ConstValue::*;
        match (&l.value, &r.value) {
            (Int(a), Int(b)) => {
                let Ty::Int(it) = l.ty else {
                    return Err(Diagnostic::error("integer constant expected", span));
                };
                let (a, b) = (*a, *b);
                let arith = |v: i128| -> Result<ConstValue> {
                    if !fits_int(v, it) {
                        return Err(Diagnostic::error("constant overflow", span));
                    }
                    Ok(Int(v))
                };
                let value = match op {
                    Add => arith(a.checked_add(b).ok_or_else(|| Diagnostic::error("constant overflow", span))?)?,
                    Sub => arith(a.checked_sub(b).ok_or_else(|| Diagnostic::error("constant overflow", span))?)?,
                    Mul => arith(a.checked_mul(b).ok_or_else(|| Diagnostic::error("constant overflow", span))?)?,
                    Div => {
                        if b == 0 {
                            return Err(Diagnostic::error("division by zero in constant", span));
                        }
                        arith(a / b)?
                    }
                    Rem => {
                        if b == 0 {
                            return Err(Diagnostic::error("division by zero in constant", span));
                        }
                        arith(a % b)?
                    }
                    BitAnd => arith(a & b)?,
                    BitOr => arith(a | b)?,
                    BitXor => arith(a ^ b)?,
                    Shl => {
                        if b < 0 || b as u32 >= it.bit_width() {
                            return Err(Diagnostic::error("invalid shift in constant", span));
                        }
                        arith((a as u128).wrapping_shl(b as u32) as i128)?
                    }
                    Shr => {
                        if b < 0 || b as u32 >= it.bit_width() {
                            return Err(Diagnostic::error("invalid shift in constant", span));
                        }
                        arith(a >> b)?
                    }
                    Eq => return Ok((Ty::Bool, Bool(a == b))),
                    Ne => return Ok((Ty::Bool, Bool(a != b))),
                    Lt => return Ok((Ty::Bool, Bool(a < b))),
                    Le => return Ok((Ty::Bool, Bool(a <= b))),
                    Gt => return Ok((Ty::Bool, Bool(a > b))),
                    Ge => return Ok((Ty::Bool, Bool(a >= b))),
                    And | Or => {
                        return Err(Diagnostic::error("logical operators require bool", span))
                    }
                };
                Ok((l.ty.clone(), value))
            }
            (Float(a), Float(b)) => {
                let (a, b) = (*a, *b);
                let value = match op {
                    Add => Float(a + b),
                    Sub => Float(a - b),
                    Mul => Float(a * b),
                    Div => Float(a / b),
                    Rem => Float(a % b),
                    Eq => return Ok((Ty::Bool, Bool(a == b))),
                    Ne => return Ok((Ty::Bool, Bool(a != b))),
                    Lt => return Ok((Ty::Bool, Bool(a < b))),
                    Le => return Ok((Ty::Bool, Bool(a <= b))),
                    Gt => return Ok((Ty::Bool, Bool(a > b))),
                    Ge => return Ok((Ty::Bool, Bool(a >= b))),
                    _ => return Err(Diagnostic::error("invalid float operation", span)),
                };
                Ok((l.ty.clone(), value))
            }
            (Bool(a), Bool(b)) => {
                let (a, b) = (*a, *b);
                Ok((
                    Ty::Bool,
                    match op {
                        And | BitAnd => Bool(a && b),
                        Or | BitOr => Bool(a || b),
                        BitXor => Bool(a ^ b),
                        Eq => Bool(a == b),
                        Ne => Bool(a != b),
                        _ => return Err(Diagnostic::error("invalid bool operation", span)),
                    },
                ))
            }
            (Str(a), Str(b)) => match op {
                Eq => Ok((Ty::Bool, Bool(a == b))),
                Ne => Ok((Ty::Bool, Bool(a != b))),
                _ => Err(Diagnostic::error("invalid string operation", span)),
            },
            (Char(a), Char(b)) => match op {
                Eq => Ok((Ty::Bool, Bool(a == b))),
                Ne => Ok((Ty::Bool, Bool(a != b))),
                Lt => Ok((Ty::Bool, Bool(a < b))),
                Le => Ok((Ty::Bool, Bool(a <= b))),
                Gt => Ok((Ty::Bool, Bool(a > b))),
                Ge => Ok((Ty::Bool, Bool(a >= b))),
                _ => Err(Diagnostic::error("invalid char operation", span)),
            },
            _ => Err(Diagnostic::error(
                "constant operands have incompatible types",
                span,
            )),
        }
    }

    fn const_to_expr(&self, c: EvaluatedConst, span: Span) -> TExpr {
        let kind = match c.value {
            ConstValue::Int(v) => TExprKind::Int(v),
            ConstValue::Float(v) => TExprKind::Float(v),
            ConstValue::Bool(v) => TExprKind::Bool(v),
            ConstValue::Char(v) => TExprKind::Char(v),
            ConstValue::Str(v) => TExprKind::Str(v),
            ConstValue::Unit => TExprKind::Unit,
        };
        TExpr::new(kind, c.ty, span)
    }

    fn resolve_decl_path(&mut self, module: &[String], path: &Path) -> Result<Decl> {
        let (decl, rest) = self.resolve_prefix(module, path)?;
        if rest.is_empty() {
            Ok(decl)
        } else {
            Err(Diagnostic::error(
                format!(
                    "unexpected path segment `{}` after `{}`",
                    rest[0],
                    path.display()
                ),
                path_span(path),
            ))
        }
    }

    fn decl_vis(&self, decl: &Decl) -> Visibility {
        match decl {
            Decl::Fn(p) => self.fn_bases.get(p).map(|b| b.vis).unwrap_or(Visibility::Private),
            Decl::Struct(p) => self.struct_bases.get(p).map(|b| b.vis).unwrap_or(Visibility::Private),
            Decl::Enum(p) => self.enum_bases.get(p).map(|b| b.vis).unwrap_or(Visibility::Private),
            Decl::Trait(p) => self.trait_bases.get(p).map(|b| b.vis).unwrap_or(Visibility::Private),
            Decl::Alias(p) => self.alias_bases.get(p).map(|b| b.vis).unwrap_or(Visibility::Private),
            Decl::Const(p) => self.const_bases.get(p).map(|b| b.vis).unwrap_or(Visibility::Private),
            Decl::Module(p) => self.module_vis.get(p).copied().unwrap_or(Visibility::Private),
            Decl::Variant { .. } => Visibility::Pub,
            Decl::Macro(p) => self.macro_bases.get(p).map(|b| b.vis).unwrap_or(Visibility::Private),
        }
    }

    fn accessible_from(
        &self,
        from: &[String],
        defined_in: &[String],
        vis: Visibility,
    ) -> bool {
        match vis {
            Visibility::Pub | Visibility::PubCrate => true,
            Visibility::Private => from.starts_with(defined_in),
        }
    }

    fn check_access(
        &self,
        from: &[String],
        defined_in: &[String],
        name: &str,
        decl: &Decl,
        span: Span,
    ) -> Result<()> {
        if self.accessible_from(from, defined_in, self.decl_vis(decl)) {
            Ok(())
        } else {
            Err(Diagnostic::error(format!("`{}` is private", name), span))
        }
    }

    /// Resolve as much of a path as possible; returns the declaration reached
    /// and the remaining segments (for associated items and enum variants).
    /// Every resolved path segment is recorded for editor go-to-definition.
    fn resolve_prefix(&mut self, module: &[String], path: &Path) -> Result<(Decl, Vec<String>)> {
        let mut segs: Vec<String> = path.segments.iter().map(|s| s.name.clone()).collect();
        let mut current = module.to_vec();
        let mut seg_offset = 0usize;
        if !segs.is_empty() {
            match segs[0].as_str() {
                "crate" => {
                    segs.remove(0);
                    seg_offset += 1;
                    current = Vec::new();
                }
                "self" => {
                    segs.remove(0);
                    seg_offset += 1;
                }
                "super" => {
                    while segs.first().map(|s| s.as_str()) == Some("super") {
                        segs.remove(0);
                        seg_offset += 1;
                        current.pop();
                    }
                }
                _ => {}
            }
        }
        if segs.is_empty() {
            return Err(Diagnostic::error("empty path", path_span(path)));
        }
        let mut i = 0;
        loop {
            let decl = {
                let scope = self.scopes.get(&mod_key(&current)).ok_or_else(|| {
                    Diagnostic::error(
                        format!("cannot find module `{}`", mod_display(&current)),
                        path_span(path),
                    )
                })?;
                scope.names.get(&segs[i]).cloned().ok_or_else(|| {
                    Diagnostic::error(
                        format!(
                            "cannot find `{}` in module `{}`",
                            segs[i],
                            if current.is_empty() {
                                "crate".to_string()
                            } else {
                                current.join("::")
                            }
                        ),
                        path_span(path),
                    )
                })?
            };
            self.check_access(module, &current, &segs[i], &decl, path_span(path))?;
            let usage_span = path
                .segments
                .get(seg_offset + i)
                .map(|s| s.span)
                .unwrap_or_default();
            self.record_decl_def(module, usage_span, &decl);
            i += 1;
            if i == segs.len() {
                return Ok((decl, Vec::new()));
            }
            match decl {
                Decl::Module(m) => {
                    current = split_mod_key(&m);
                }
                other => {
                    return Ok((other, segs[i..].to_vec()));
                }
            }
        }
    }

    // -----------------------------------------------------------------
    // Signatures and instances
    // -----------------------------------------------------------------

    fn resolve_sig(
        &mut self,
        decl: &FnDecl,
        module: &[String],
        self_ty: Option<&Ty>,
        extra_generics: &[String],
        base_subst: &HashMap<String, Ty>,
    ) -> Result<FnSig> {
        let mut subst = base_subst.clone();
        let mut generics: Vec<String> = extra_generics.to_vec();
        for g in &decl.generics.params {
            generics.push(g.name.name.clone());
        }
        for g in &generics {
            subst.entry(g.clone()).or_insert_with(|| Ty::Param(g.clone()));
        }
        let mut params = Vec::new();
        for p in &decl.params {
            if let Some(receiver) = p.receiver {
                let st = self_ty.cloned().ok_or_else(|| {
                    Diagnostic::error("`self` is only valid in a method", p.name.span)
                })?;
                let ty = match receiver {
                    Receiver::Value => st,
                    Receiver::Ref => Ty::Ref(false, Box::new(st)),
                    Receiver::RefMut => Ty::Ref(true, Box::new(st)),
                };
                params.push(ParamSig {
                    name: "self".into(),
                    ty,
                    default: None,
                    receiver: Some(receiver),
                });
            } else {
                let te = p.ty.as_ref().ok_or_else(|| {
                    Diagnostic::error("parameter requires a type annotation", p.name.span)
                })?;
                let ty = self.resolve_type_in(te, &subst, module, self_ty)?;
                params.push(ParamSig {
                    name: p.name.name.clone(),
                    ty,
                    default: p.default.clone(),
                    receiver: None,
                });
            }
        }
        if decl.variadic && decl.body.is_some() {
            return Err(Diagnostic::error(
                "variadic functions are only supported for `extern` declarations",
                decl.name.span,
            ));
        }
        if decl.variadic && params.is_empty() {
            return Err(Diagnostic::error(
                "variadic functions require at least one named parameter",
                decl.name.span,
            ));
        }
        let inner_ret = match &decl.ret {
            Some(t) => self.resolve_type_in(t, &subst, module, self_ty)?,
            None => Ty::Unit,
        };
        let (ret, async_inner_ret) = if decl.is_async {
            let future = Ty::adt("std::async::Future", vec![inner_ret.clone()]);
            self.ensure_type(&future)?;
            (future, Some(inner_ret))
        } else {
            (inner_ret, None)
        };
        Ok(FnSig {
            generics,
            params,
            ret,
            variadic: decl.variadic,
            async_inner_ret,
        })
    }

    fn unify(
        &mut self,
        pattern: &Ty,
        actual: &Ty,
        subst: &mut HashMap<String, Ty>,
    ) -> std::result::Result<(), String> {
        match (pattern, actual) {
            (Ty::Param(name), actual) => {
                if let Some(existing) = subst.get(name).cloned() {
                    if &existing == actual {
                        Ok(())
                    } else if existing == Ty::Param(name.clone()) {
                        // An unresolved self-mapping: replace it.
                        subst.insert(name.clone(), actual.clone());
                        Ok(())
                    } else if existing.contains_param() {
                        self.unify(&existing, actual, subst)
                    } else {
                        Err(format!("expected `{}`, found `{}`", existing, actual))
                    }
                } else {
                    subst.insert(name.clone(), actual.clone());
                    Ok(())
                }
            }
            (Ty::Vec(a), Ty::Vec(b)) => self.unify(a, b, subst),
            (Ty::Array(a, n), Ty::Array(b, m)) if n == m => self.unify(a, b, subst),
            (Ty::Slice(a), Ty::Slice(b)) => self.unify(a, b, subst),
            (
                Ty::Adt {
                    base: b1,
                    args: a1,
                },
                Ty::Adt {
                    base: b2,
                    args: a2,
                },
            ) if b1 == b2 && a1.len() == a2.len() => {
                for (x, y) in a1.iter().zip(a2) {
                    self.unify(x, y, subst)?;
                }
                Ok(())
            }
            (Ty::Tuple(a), Ty::Tuple(b)) if a.len() == b.len() => {
                for (x, y) in a.iter().zip(b) {
                    self.unify(x, y, subst)?;
                }
                Ok(())
            }
            (Ty::Ref(m1, a), Ty::Ref(m2, b)) if m1 == m2 => self.unify(a, b, subst),
            (Ty::RawPtr(m1, a), Ty::RawPtr(m2, b)) if m1 == m2 => self.unify(a, b, subst),
            (Ty::FnPtr(p1, r1), Ty::FnPtr(p2, r2)) if p1.len() == p2.len() => {
                for (x, y) in p1.iter().zip(p2) {
                    self.unify(x, y, subst)?;
                }
                self.unify(r1, r2, subst)
            }
            _ if pattern == actual => Ok(()),
            _ => Err(format!("expected `{}`, found `{}`", pattern, actual)),
        }
    }

    fn ensure_generics_resolved(
        &self,
        generics: &[String],
        subst: &HashMap<String, Ty>,
        span: Span,
    ) -> Result<()> {
        for g in generics {
            match subst.get(g) {
                Some(t) if !t.contains_param() => {}
                Some(t) => {
                    return Err(Diagnostic::error(
                        format!("cannot infer type parameter `{}` (still `{}`)", g, t),
                        span,
                    ))
                }
                None => {
                    return Err(Diagnostic::error(
                        format!("cannot infer type parameter `{}`", g),
                        span,
                    ))
                }
            }
        }
        Ok(())
    }

    fn queue_instance(&mut self, instance: Instance) -> String {
        let c_name = instance.c_name.clone();
        if !self.instances.contains_key(&c_name) {
            self.queue.push(c_name.clone());
            self.instances.insert(c_name.clone(), instance);
        }
        c_name
    }

    fn check_all(&mut self) -> Result<tir::Program> {
        self.collect_drop_impls()?;
        self.instantiate_volatile_types()?;
        let order = self.fn_order.clone();
        for path in order {
            let base = self.fn_bases.get(&path).cloned().unwrap();
            if base.is_extern {
                continue;
            }
            if base.decl.generics.params.is_empty() {
                let subst = HashMap::new();
                self.instantiate_free(&path, &subst, None, None)
                    .map_err(|d| self.attach_file(d, &base.module))?;
            }
        }
        self.process_queue()?;
        // Instantiate Drop::drop for every concrete type that has a Drop impl.
        // Method bodies may in turn instantiate more concrete types.
        loop {
            let before_methods = self.drop_methods.len();
            let before_defs = self.struct_defs.len() + self.enum_defs.len();
            self.instantiate_drop_methods()?;
            self.process_queue()?;
            if self.drop_methods.len() == before_methods
                && self.struct_defs.len() + self.enum_defs.len() == before_defs
            {
                break;
            }
        }
        self.program.custom_drops = self.drop_methods.clone();
        self.finish_program();
        Ok(std::mem::take(&mut self.program))
    }

    /// Instantiate non-generic types marked `@volatile` so they survive
    /// dead-code elimination even when nothing references them.
    fn instantiate_volatile_types(&mut self) -> Result<()> {
        let structs: Vec<(String, bool)> = self
            .struct_bases
            .iter()
            .map(|(path, base)| (path.clone(), base.generics.is_empty()))
            .filter(|(path, _)| {
                self.struct_bases
                    .get(path)
                    .map(|b| b.volatile)
                    .unwrap_or(false)
            })
            .collect();
        for (path, concrete) in structs {
            if concrete {
                self.instantiate_struct(&path, Vec::new())?;
            }
        }
        let enums: Vec<(String, bool)> = self
            .enum_bases
            .iter()
            .map(|(path, base)| (path.clone(), base.generics.is_empty()))
            .filter(|(path, _)| {
                self.enum_bases
                    .get(path)
                    .map(|b| b.volatile)
                    .unwrap_or(false)
            })
            .collect();
        for (path, concrete) in enums {
            if concrete {
                self.instantiate_enum(&path, Vec::new())?;
            }
        }
        Ok(())
    }

    fn process_queue(&mut self) -> Result<()> {
        let mut i = 0;
        while i < self.queue.len() {
            let key = self.queue[i].clone();
            i += 1;
            if self.checked.contains(&key) {
                continue;
            }
            self.checked.insert(key.clone());
            let instance = self.instances.get(&key).cloned().unwrap();
            self.check_instance(&instance)
                .map_err(|d| self.attach_file(d, &instance.module))?;
        }
        Ok(())
    }

    fn attach_file(&self, d: Diagnostic, module: &[String]) -> Diagnostic {
        if d.file.is_some() {
            return d;
        }
        match self.module_files.get(&mod_key(module)) {
            Some(file) => d.with_file(file.clone()),
            None => d,
        }
    }

    fn attach_root(&self, d: Diagnostic) -> Diagnostic {
        self.attach_file(d, &[])
    }

    fn instantiate_free(
        &mut self,
        path: &str,
        subst: &HashMap<String, Ty>,
        _args: Option<&[TExpr]>,
        _expected: Option<&Ty>,
    ) -> Result<String> {
        let base = self.fn_bases.get(path).cloned().unwrap();
        if base.is_extern {
            return Ok(base.name.clone());
        }
        let generics: Vec<String> = base
            .decl
            .generics
            .params
            .iter()
            .map(|g| g.name.name.clone())
            .collect();
        let sig = self.resolve_sig(&base.decl, &base.module, None, &[], &HashMap::new())?;
        self.ensure_generics_resolved(&sig.generics, subst, base.decl.name.span)?;
        self.check_bounds(&base.decl.generics, subst, &base.module, base.decl.name.span)?;
        let arg_tys: Vec<Ty> = sig
            .generics
            .iter()
            .map(|g| subst.get(g).cloned().unwrap())
            .collect();
        let c_name = if base.no_mangle {
            base.name.clone()
        } else {
            c_fn_name(&base.path, &arg_tys)
        };
        let params: Vec<(String, Ty)> = sig
            .params
            .iter()
            .map(|p| (p.name.clone(), p.ty.substitute(subst)))
            .collect();
        let ret = sig.ret.substitute(subst);
        self.ensure_type(&ret)?;
        for (_, ty) in &params {
            self.ensure_type(ty)?;
        }
        let _ = generics;
        let instance = Instance {
            c_name: c_name.clone(),
            source_name: base.name.clone(),
            module: base.module.clone(),
            generics: sig.generics.clone(),
            subst: subst.clone(),
            params,
            ret,
            receiver: None,
            self_ty: None,
            decl: base.decl.clone(),
            impl_lifetimes: base
                .decl
                .generics
                .lifetimes
                .iter()
                .map(|l| l.name.clone())
                .collect(),
            is_test: base.is_test,
            no_mangle: base.no_mangle,
            exported: base.exported,
            volatile: base.volatile,
            path: base.path.clone(),
            async_inner_ret: sig
                .async_inner_ret
                .as_ref()
                .map(|t| t.substitute(subst)),
        };
        self.queue_instance(instance);
        Ok(c_name)
    }

    fn instantiate_method(
        &mut self,
        m: &MethodMatch,
        fn_subst: &HashMap<String, Ty>,
        c_name: String,
    ) -> Result<()> {
        let mut subst = m.subst.clone();
        for (k, v) in fn_subst {
            subst.insert(k.clone(), v.clone());
        }
        let sig = self.resolve_sig(
            &m.method,
            &m.module,
            Some(&m.self_ty),
            &generic_names_from_block(&m.impl_block),
            &m.subst,
        )?;
        self.ensure_generics_resolved(&sig.generics, &subst, m.method.name.span)?;
        self.check_bounds(&m.impl_block.generics, &subst, &m.module, m.method.name.span)?;
        self.check_bounds(&m.method.generics, &subst, &m.module, m.method.name.span)?;
        let params: Vec<(String, Ty)> = sig
            .params
            .iter()
            .map(|p| (p.name.clone(), p.ty.substitute(&subst)))
            .collect();
        let ret = sig.ret.substitute(&subst);
        self.ensure_type(&ret)?;
        for (_, ty) in &params {
            self.ensure_type(ty)?;
        }
        let async_inner_ret = sig
            .async_inner_ret
            .as_ref()
            .map(|t| t.substitute(&subst));
        let instance = Instance {
            c_name: c_name.clone(),
            source_name: m.method.name.name.clone(),
            module: m.module.clone(),
            generics: sig.generics,
            subst,
            params,
            ret,
            receiver: m.receiver,
            self_ty: Some(m.self_ty.clone()),
            decl: m.method.clone(),
            impl_lifetimes: m
                .impl_block
                .generics
                .lifetimes
                .iter()
                .map(|l| l.name.clone())
                .collect(),
            is_test: false,
            no_mangle: false,
            exported: false,
            volatile: false,
            path: m.self_ty.to_string(),
            async_inner_ret,
        };
        self.queue_instance(instance);
        Ok(())
    }

    fn check_instance(&mut self, inst: &Instance) -> Result<()> {
        if inst.is_test {
            if !inst.params.is_empty() {
                return Err(Diagnostic::error(
                    "test functions must not take parameters",
                    inst.decl.name.span,
                ));
            }
            if inst.ret != Ty::Unit {
                return Err(Diagnostic::error(
                    "test functions must return `()`",
                    inst.decl.name.span,
                ));
            }
        }
        let body = inst
            .decl
            .body
            .as_ref()
            .ok_or_else(|| Diagnostic::error("function has no body", inst.decl.name.span))?;
        let body_ret = inst
            .async_inner_ret
            .clone()
            .unwrap_or_else(|| inst.ret.clone());
        let lifetime_info = self.lifetime_info_for(&inst.decl, &inst.impl_lifetimes)?;
        let mut last_uses = HashMap::new();
        collect_last_uses_block(body, &mut last_uses, false);
        self.cur = FnState {
            module: inst.module.clone(),
            semantic_module: None,
            subst: inst.subst.clone(),
            self_ty: inst.self_ty.clone(),
            ret_ty: body_ret.clone(),
            scopes: vec![HashMap::new()],
            block_bufs: vec![Vec::new()],
            loop_depth: 0,
            fn_c_name: inst.c_name.clone(),
            capture_boundary: None,
            captures: Vec::new(),
            loans: Vec::new(),
            pending_moves: Vec::new(),
            place_base_depth: 0,
            lvalue_depth: 0,
            last_uses,
            lifetime_info: lifetime_info.clone(),
            call_origins: HashMap::new(),
            temp_origins: HashMap::new(),
            scope_spans: vec![body.span],
            defers: Vec::new(),
            in_defer: 0,
            defer_nested_locals: None,
            exit_scope_max: 1,
            in_async: inst.async_inner_ret.is_some()
                || (inst.module.len() == 2
                    && inst.module[0] == "std"
                    && inst.module[1] == "async"
                    && inst.source_name == "block_on"),
        };
        let mut c_params = Vec::new();
        for (index, (name, ty)) in inst.params.iter().enumerate() {
            let param_span = inst
                .decl
                .params
                .get(index)
                .map(|p| p.name.span)
                .unwrap_or(body.span);
            let c_name = self.declare_local(name, ty.clone(), true, param_span);
            if let Some(Some(label)) = lifetime_info.param_labels.get(index) {
                self.set_local_origins(&c_name, vec![RefOrigin::Param(label.clone())]);
            }
            self.record_binding_at(name, ty, false, param_span, true);
            self.record_hover(
                param_span,
                "variable",
                format!("{}: {}", name, ty),
                "parameter".to_string(),
            );
            let module = self.current_semantic_module();
            self.record_self_def(&module, param_span, name, "variable");
            c_params.push(TParam {
                name: c_name,
                ty: ty.clone(),
            });
        }
        let mut block = self.lower_block(body, Some(&body_ret))?;
        if let Some(tail) = block.tail.take() {
            let coerced = self.coerce_expr(*tail, &body_ret, body.span)?;
            self.check_return_lifetime(&coerced, body.span)?;
            if body_ret == Ty::Unit || coerced.ty.is_never() {
                block.stmts.push(TStmt::Expr(coerced));
            } else {
                block.stmts.push(TStmt::Return(Some(coerced)));
            }
        } else if body_ret != Ty::Unit && !block_diverges(&block) {
            return Err(Diagnostic::error(
                format!(
                    "function `{}` may not return a value of type `{}`",
                    inst.source_name, body_ret
                ),
                body.span,
            ));
        }
        let defers = std::mem::take(&mut self.cur.defers);
        let tf = TFn {
            name: inst.c_name.clone(),
            source_name: inst.source_name.clone(),
            params: c_params,
            ret: body_ret.clone(),
            body: block,
            is_test: inst.is_test,
            no_mangle: inst.no_mangle,
            exported: inst.exported,
            volatile: inst.volatile,
            unit: self.unit_for_module(&inst.module),
            defers,
            closure_env: None,
            is_async: inst.async_inner_ret.is_some(),
        };
        self.program.fns.push(tf);
        Ok(())
    }

    // -----------------------------------------------------------------
    // Methods
    // -----------------------------------------------------------------

    fn collect_drop_impls(&mut self) -> Result<()> {
        let impls = self.impls.clone();
        let mut seen: HashSet<String> = HashSet::new();
        for (block, module) in &impls {
            let Some(tp) = &block.trait_path else {
                continue;
            };
            if !trait_is_drop_path(tp) {
                continue;
            }
            let impl_generics = generic_names_from_block(block);
            let base_subst: HashMap<String, Ty> = impl_generics
                .iter()
                .map(|g| (g.clone(), Ty::Param(g.clone())))
                .collect();
            let pattern = self
                .resolve_type_in(&block.self_ty, &base_subst, module, None)
                .map_err(|d| self.attach_file(d, module))?;
            let Ty::Adt { base, .. } = &pattern else {
                return Err(Diagnostic::error(
                    "`Drop` can only be implemented for a struct or enum",
                    block.self_ty.span,
                ));
            };
            if !seen.insert(base.clone()) {
                return Err(Diagnostic::error(
                    format!("type `{}` has more than one `Drop` implementation", base),
                    block.self_ty.span,
                ));
            }
            let mut found = false;
            for item in &block.items {
                let ItemKind::Fn(decl) = &item.kind else {
                    continue;
                };
                if decl.name.name != "drop" {
                    continue;
                }
                found = true;
                let receiver = decl.params.first().and_then(|p| p.receiver);
                if decl.params.len() != 1 || receiver != Some(Receiver::RefMut) {
                    return Err(Diagnostic::error(
                        "`Drop::drop` must have the signature `fn drop(&mut self)`",
                        decl.name.span,
                    ));
                }
                if !decl.generics.params.is_empty() {
                    return Err(Diagnostic::error(
                        "`Drop::drop` cannot be generic",
                        decl.name.span,
                    ));
                }
                let sig = self
                    .resolve_sig(decl, module, Some(&pattern), &impl_generics, &base_subst)
                    .map_err(|d| self.attach_file(d, module))?;
                if sig.ret != Ty::Unit {
                    return Err(Diagnostic::error(
                        "`Drop::drop` must return `()`",
                        decl.name.span,
                    ));
                }
            }
            if !found {
                return Err(Diagnostic::error(
                    format!(
                        "`Drop` implementation for `{}` must define `fn drop(&mut self)`",
                        base
                    ),
                    block.self_ty.span,
                ));
            }
            self.custom_drop_bases.insert(base.clone());
        }
        Ok(())
    }

    fn find_drop_method(&mut self, ty: &Ty) -> Result<Option<MethodMatch>> {
        let impls = self.impls.clone();
        for (impl_block, module) in &impls {
            let Some(tp) = &impl_block.trait_path else {
                continue;
            };
            if !trait_is_drop_path(tp) {
                continue;
            }
            let impl_generics = generic_names_from_block(impl_block);
            let base_subst: HashMap<String, Ty> = impl_generics
                .iter()
                .map(|g| (g.clone(), Ty::Param(g.clone())))
                .collect();
            let pattern_self = self
                .resolve_type_in(&impl_block.self_ty, &base_subst, module, None)?;
            let mut subst = HashMap::new();
            if self.unify(&pattern_self, ty, &mut subst).is_err() {
                continue;
            }
            for item in &impl_block.items {
                let ItemKind::Fn(decl) = &item.kind else {
                    continue;
                };
                if decl.name.name != "drop" {
                    continue;
                }
                let receiver = decl.params.first().and_then(|p| p.receiver);
                return Ok(Some(MethodMatch {
                    impl_block: impl_block.clone(),
                    method: decl.clone(),
                    module: module.clone(),
                    subst,
                    receiver,
                    trait_path: Some(tp.display()),
                    self_ty: ty.clone(),
                }));
            }
        }
        Ok(None)
    }

    fn instantiate_drop_methods(&mut self) -> Result<()> {
        let mut types: Vec<Ty> = Vec::new();
        for def in self.struct_defs.values() {
            if !def.ty.contains_param() {
                types.push(def.ty.clone());
            }
        }
        for def in self.enum_defs.values() {
            if !def.ty.contains_param() {
                types.push(def.ty.clone());
            }
        }
        types.sort_by_key(|t| t.to_string());
        for ty in types {
            let Ty::Adt { base, args } = &ty else {
                continue;
            };
            if !self.custom_drop_bases.contains(base) {
                continue;
            }
            let key = Ty::adt_key(base, args);
            if self.drop_methods.contains_key(&key) {
                continue;
            }
            let Some(m) = self.find_drop_method(&ty)? else {
                return Err(Diagnostic::error(
                    format!("`{}` has a `Drop` implementation without a `drop` method", ty),
                    Span::default(),
                ));
            };
            let c_name = self.method_c_name(&m, &[]);
            self.instantiate_method(&m, &m.subst, c_name.clone())
                .map_err(|d| self.attach_file(d, &m.module))?;
            self.drop_methods.insert(key, c_name);
        }
        Ok(())
    }

    fn check_bounds(
        &mut self,
        generics: &Generics,
        subst: &HashMap<String, Ty>,
        module: &[String],
        span: Span,
    ) -> Result<()> {
        for g in &generics.params {
            if g.bounds.is_empty() {
                continue;
            }
            let Some(concrete) = subst.get(&g.name.name).cloned() else {
                continue;
            };
            if concrete.contains_param() {
                continue;
            }
            for bound in &g.bounds {
                let Ok(trait_path) = self.resolve_trait_path(bound, module) else {
                    continue;
                };
                if !self.type_implements(&concrete, &trait_path) {
                    return Err(Diagnostic::error(
                        format!("the trait bound `{}: {}` is not satisfied", concrete, bound.display()),
                        span,
                    ));
                }
            }
        }
        if !generics.where_clause.is_empty() {
            let param_subst: HashMap<String, Ty> = generics
                .params
                .iter()
                .map(|g| {
                    (
                        g.name.name.clone(),
                        subst
                            .get(&g.name.name)
                            .cloned()
                            .unwrap_or(Ty::Param(g.name.name.clone())),
                    )
                })
                .collect();
            for pred in &generics.where_clause {
                let pred_ty = self.resolve_type_in(&pred.ty, &param_subst, module, None)?;
                let concrete = match &pred_ty {
                    Ty::Param(name) => match subst.get(name) {
                        Some(t) => t.clone(),
                        None => continue,
                    },
                    other => other.clone(),
                };
                if concrete.contains_param() {
                    continue;
                }
                for bound in &pred.bounds {
                    if let Ok(trait_path) = self.resolve_trait_path(bound, module) {
                        if !self.type_implements(&concrete, &trait_path) {
                            return Err(Diagnostic::error(
                                format!(
                                    "the trait bound `{}: {}` is not satisfied",
                                    concrete,
                                    bound.display()
                                ),
                                span,
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn resolve_trait_path(&mut self, path: &Path, module: &[String]) -> Result<String> {
        match self.resolve_decl_path(module, path)? {
            Decl::Trait(p) => Ok(p),
            _ => Err(Diagnostic::error(
                format!("`{}` is not a trait", path.display()),
                path_span(path),
            )),
        }
    }

    fn type_implements(&mut self, ty: &Ty, trait_path: &str) -> bool {
        if builtin_trait(trait_path) {
            return self.builtin_impl(ty, trait_path);
        }
        let impls = self.impls.clone();
        for (block, module) in &impls {
            let Some(tp) = &block.trait_path else {
                continue;
            };
            let Ok(decl) = self.resolve_decl_path(module, tp) else {
                continue;
            };
            let Decl::Trait(impl_trait) = decl else {
                continue;
            };
            if impl_trait != trait_path {
                continue;
            }
            let impl_generics = generic_names_from_block(block);
            let base_subst: HashMap<String, Ty> = impl_generics
                .iter()
                .map(|g| (g.clone(), Ty::Param(g.clone())))
                .collect();
            let Ok(pattern) =
                self.resolve_type_in(&block.self_ty, &base_subst, module, None)
            else {
                continue;
            };
            let mut s = HashMap::new();
            if self.unify(&pattern, ty, &mut s).is_ok() {
                return true;
            }
        }
        false
    }

    fn builtin_impl(&self, ty: &Ty, trait_path: &str) -> bool {
        let name = trait_path.rsplit("::").next().unwrap_or(trait_path);
        match name {
            "Send" | "Sync" | "Sized" | "Debug" | "Display" | "Default" | "Drop" => true,
            "Copy" => self.is_copy_ty(ty),
            "Clone" => self.is_copy_ty(ty) || self.type_has_derive(ty, "Clone"),
            "PartialEq" | "Eq" | "Hash" => true,
            _ => false,
        }
    }

    fn is_copy_ty(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Adt { base, args } => {
                if self.custom_drop_bases.contains(base) {
                    return false;
                }
                let key = Ty::adt_key(base, args);
                if let Some(def) = self.struct_defs.get(&key) {
                    def.fields.iter().all(|(_, t)| self.is_copy_ty(t))
                } else if let Some(def) = self.enum_defs.get(&key) {
                    def.variants
                        .iter()
                        .all(|v| v.fields.iter().all(|(_, t)| self.is_copy_ty(t)))
                } else {
                    false
                }
            }
            Ty::Vec(_) | Ty::String | Ty::HashMap(..) | Ty::Any => false,
            Ty::Array(inner, _) => self.is_copy_ty(inner),
            Ty::Tuple(items) => items.iter().all(|t| self.is_copy_ty(t)),
            Ty::Ref(..) | Ty::RawPtr(..) => true,
            Ty::Param(_) => false,
            _ => ty.is_copy(),
        }
    }

    fn find_method(
        &mut self,
        self_ty: &Ty,
        name: &str,
        want_receiver: Option<bool>, // Some(true) = method, Some(false) = associated fn
    ) -> Result<Option<MethodMatch>> {
        let impls = self.impls.clone();
        let mut trait_matches = Vec::new();
        let mut default_matches = Vec::new();
        for (impl_block, module) in &impls {
            let impl_generics = generic_names_from_block(impl_block);
            let base_subst: HashMap<String, Ty> = impl_generics
                .iter()
                .map(|g| (g.clone(), Ty::Param(g.clone())))
                .collect();
            let pattern_self =
                self.resolve_type_in(&impl_block.self_ty, &base_subst, module, None)?;
            let mut subst = HashMap::new();
            if self.unify(&pattern_self, self_ty, &mut subst).is_err() {
                continue;
            }
            for item in &impl_block.items {
                let ItemKind::Fn(decl) = &item.kind else {
                    continue;
                };
                if decl.name.name != name {
                    continue;
                }
                let receiver = decl.params.first().and_then(|p| p.receiver);
                if let Some(want) = want_receiver {
                    // want == true: a method with a receiver.
                    // want == false: an associated function.
                    if want != receiver.is_some() {
                        continue;
                    }
                }
                let m = MethodMatch {
                    impl_block: impl_block.clone(),
                    method: decl.clone(),
                    module: module.clone(),
                    subst: subst.clone(),
                    receiver,
                    trait_path: impl_block.trait_path.as_ref().map(|p| p.display()),
                    self_ty: self_ty.clone(),
                };
                if impl_block.trait_path.is_none() {
                    return Ok(Some(m));
                }
                trait_matches.push(m);
            }
            // Default methods from the trait declaration.
            if let Some(tp) = &impl_block.trait_path {
                if let Ok(Decl::Trait(trait_path)) = self.resolve_decl_path(module, tp) {
                    if let Some(tb) = self.trait_bases.get(&trait_path).cloned() {
                        for trait_item in &tb.decl.items {
                            let ItemKind::Fn(default_fn) = &trait_item.kind else {
                                continue;
                            };
                            if default_fn.name.name != name || default_fn.body.is_none() {
                                continue;
                            }
                            let receiver = default_fn.params.first().and_then(|p| p.receiver);
                            if let Some(want) = want_receiver {
                                if want != receiver.is_some() {
                                    continue;
                                }
                            }
                            default_matches.push(MethodMatch {
                                impl_block: impl_block.clone(),
                                method: default_fn.clone(),
                                module: tb.module.clone(),
                                subst: subst.clone(),
                                receiver,
                                trait_path: Some(tp.display()),
                                self_ty: self_ty.clone(),
                            });
                        }
                    }
                }
            }
        }
        Ok(trait_matches
            .into_iter()
            .next()
            .or_else(|| default_matches.into_iter().next()))
    }

    fn method_c_name(&self, m: &MethodMatch, fn_generics: &[Ty]) -> String {
        let base = c_type_name(&m.self_ty);
        let mut name = format!("{}__{}", base, m.method.name.name);
        if let Some(tr) = &m.trait_path {
            name.push_str("__");
            name.push_str(&sanitize_ident(tr));
        }
        for ty in fn_generics {
            name.push_str("__");
            name.push_str(&sanitize_ident(&ty.to_string()));
        }
        name
    }

    // -----------------------------------------------------------------
    // Function-body state helpers
    // -----------------------------------------------------------------

    fn declare_local(&mut self, source: &str, ty: Ty, mutable: bool, def_span: Span) -> String {
        self.counter += 1;
        let c_name = format!("{}_{}", sanitize_ident(source), self.counter);
        let var = LocalVar {
            c_name: c_name.clone(),
            source: source.to_string(),
            ty,
            mutable,
            place_states: HashMap::new(),
            origins: Vec::new(),
            def_span,
        };
        if let Some(scope) = self.cur.scopes.last_mut() {
            scope.insert(source.to_string(), var);
        }
        c_name
    }

    fn lookup_local_mut(&mut self, name: &str) -> Option<&mut LocalVar> {
        self.cur.scopes.iter_mut().rev().find_map(|s| s.get_mut(name))
    }

    fn lookup_local_by_c_mut(&mut self, c_name: &str) -> Option<&mut LocalVar> {
        for scope in self.cur.scopes.iter_mut().rev() {
            if let Some(v) = scope.values_mut().find(|v| v.c_name == c_name) {
                return Some(v);
            }
        }
        None
    }

    fn place_path_from_expr(e: &TExpr) -> Option<(String, Vec<usize>)> {
        match &e.kind {
            TExprKind::Var(name) => Some((name.clone(), Vec::new())),
            TExprKind::Field { base, index } | TExprKind::TupleField { base, index } => {
                let (root, mut path) = Self::place_path_from_expr(base)?;
                path.push(*index);
                Some((root, path))
            }
            _ => None,
        }
    }

    fn field_type_at_path(&self, ty: &Ty, index: usize) -> Option<Ty> {
        match ty {
            Ty::Tuple(items) => items.get(index).cloned(),
            Ty::Adt { base, args } => {
                let key = ty.adt_key_of()?;
                if let Some(def) = self.struct_defs.get(&key) {
                    return def.fields.get(index).map(|(_, t)| t.clone());
                }
                if let Some(def) = self.enum_defs.get(&key) {
                    // Enum fields are only moved through match subjects.
                    let _ = def;
                }
                let _ = (base, args);
                None
            }
            _ => None,
        }
    }

    fn path_crosses_custom_drop(&self, ty: &Ty, path: &[usize]) -> bool {
        let mut current = ty.clone();
        for &idx in path {
            if let Ty::Adt { base, .. } = &current {
                if self.custom_drop_bases.contains(base) {
                    return true;
                }
            }
            let Some(next) = self.field_type_at_path(&current, idx) else {
                return true;
            };
            current = next;
        }
        false
    }

    fn check_place_state(&self, root: &str, path: &[usize], span: Span) -> Result<()> {
        let Some(local) = self.lookup_local_by_c(root) else {
            return Ok(());
        };
        match local.place_state(path) {
            MoveState::Live => Ok(()),
            MoveState::Moved => Err(Diagnostic::error(
                format!("use of moved value `{}`", self.source_name_for(root)),
                span,
            )),
            MoveState::MaybeMoved => Err(Diagnostic::error(
                format!(
                    "use of possibly moved value `{}`",
                    self.source_name_for(root)
                ),
                span,
            )),
        }
    }

    /// Mark the value as moved if it is (or contains) a non-Copy local.
    fn consume_value(&mut self, e: &TExpr) -> Result<()> {
        match &e.kind {
            TExprKind::Var(_)
            | TExprKind::Field { .. }
            | TExprKind::TupleField { .. } => {
                if self.is_copy_ty(&e.ty) {
                    return Ok(());
                }
                let Some((root, path)) = Self::place_path_from_expr(e) else {
                    return Err(Diagnostic::error(
                        "cannot move an owned value out of a field or reference; clone it or bind the whole value",
                        e.span,
                    ));
                };
                let Some(local_ty) = self.lookup_local_by_c(&root).map(|l| l.ty.clone()) else {
                    if matches!(e.kind, TExprKind::Var(_)) {
                        return Ok(());
                    }
                    return Err(Diagnostic::error(
                        "cannot move an owned value out of a field or reference; clone it or bind the whole value",
                        e.span,
                    ));
                };
                if matches!(local_ty, Ty::Ref(..) | Ty::RawPtr(..)) {
                    return Err(Diagnostic::error(
                        "cannot move an owned value out of a field or reference; clone it or bind the whole value",
                        e.span,
                    ));
                }
                self.check_place_state(&root, &path, e.span)?;
                self.check_move_allowed(&root, &path, e.span)?;
                if let Some(local) = self.lookup_local_by_c_mut(&root) {
                    local.mark_moved(&path);
                }
                self.cur.pending_moves.push(PendingMove {
                    root,
                    path,
                    ty: e.ty.clone(),
                });
                Ok(())
            }
            TExprKind::Index { .. }
            | TExprKind::VecIndex { .. }
            | TExprKind::Deref(_)
            | TExprKind::EnvField { .. } => {
                if !self.is_copy_ty(&e.ty) && !matches!(e.kind, TExprKind::EnvField { .. }) {
                    return Err(Diagnostic::error(
                        "cannot move an owned value out of a field or reference; clone it or bind the whole value",
                        e.span,
                    ));
                }
                Ok(())
            }
            // Aggregate literals already consumed their field expressions when
            // they were lowered; consuming them again here would treat the
            // same move as a second use.
            TExprKind::StructLit { .. }
            | TExprKind::EnumLit { .. }
            | TExprKind::Tuple(_)
            | TExprKind::ArrayLit(_) => Ok(()),
            _ => Ok(()),
        }
    }

    /// Whether a value of this type owns resources that must be released.
    fn needs_drop(&self, ty: &Ty) -> bool {
        match ty {
            Ty::String | Ty::Vec(_) | Ty::HashMap(..) | Ty::Any | Ty::FnPtr(..) => true,
            Ty::Tuple(items) => items.iter().any(|t| self.needs_drop(t)),
            Ty::Array(inner, _) => self.needs_drop(inner),
            Ty::Adt { base, args } => {
                if self.custom_drop_bases.contains(base) {
                    return true;
                }
                let key = Ty::adt_key(base, args);
                if let Some(def) = self.struct_defs.get(&key) {
                    def.fields.iter().any(|(_, t)| self.needs_drop(t))
                } else if let Some(def) = self.enum_defs.get(&key) {
                    def.variants
                        .iter()
                        .any(|v| v.fields.iter().any(|(_, t)| self.needs_drop(t)))
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    fn check_read_allowed(&self, target: &str, path: &[usize], span: Span) -> Result<()> {
        if self
            .cur
            .loans
            .iter()
            .any(|l| l.target == target && l.mutable && paths_overlap(&l.path, path))
        {
            return Err(Diagnostic::error(
                format!(
                    "cannot use `{}` while it is mutably borrowed",
                    self.source_name_for(target)
                ),
                span,
            ));
        }
        Ok(())
    }

    fn check_move_allowed(&self, target: &str, path: &[usize], span: Span) -> Result<()> {
        if self
            .cur
            .loans
            .iter()
            .any(|l| l.target == target && paths_overlap(&l.path, path))
        {
            return Err(Diagnostic::error(
                format!(
                    "cannot move `{}` while it is borrowed",
                    self.source_name_for(target)
                ),
                span,
            ));
        }
        Ok(())
    }

    fn check_write_allowed(&self, target: &str, path: &[usize], span: Span) -> Result<()> {
        if self
            .cur
            .loans
            .iter()
            .any(|l| l.target == target && paths_overlap(&l.path, path))
        {
            return Err(Diagnostic::error(
                format!(
                    "cannot assign to `{}` while it is borrowed",
                    self.source_name_for(target)
                ),
                span,
            ));
        }
        Ok(())
    }

    fn check_mutation_allowed(&self, place: &TExpr, span: Span) -> Result<()> {
        if let Some((root, path)) = Self::place_path_from_expr(place) {
            if self.lookup_local_by_c(&root).is_some() {
                self.check_write_allowed(&root, &path, span)?;
            }
        }
        Ok(())
    }

    fn check_new_loan(
        &self,
        target: &str,
        path: &[usize],
        mutable: bool,
        span: Span,
    ) -> Result<()> {
        if mutable {
            if let Some(loan) = self
                .cur
                .loans
                .iter()
                .find(|l| l.target == target && paths_overlap(&l.path, path))
            {
                return Err(Diagnostic::error(
                    format!(
                        "cannot borrow `{}` as mutable because it is already borrowed as {}",
                        self.source_name_for(target),
                        if loan.mutable { "mutable" } else { "immutable" }
                    ),
                    span,
                ));
            }
        } else if self
            .cur
            .loans
            .iter()
            .any(|l| l.target == target && l.mutable && paths_overlap(&l.path, path))
        {
            return Err(Diagnostic::error(
                format!(
                    "cannot borrow `{}` as immutable because it is also borrowed as mutable",
                    self.source_name_for(target)
                ),
                span,
            ));
        }
        Ok(())
    }

    fn source_name_for(&self, c_name: &str) -> String {
        self.cur
            .scopes
            .iter()
            .rev()
            .flat_map(|s| s.values())
            .find(|v| v.c_name == c_name)
            .map(|v| v.source.clone())
            .unwrap_or_else(|| c_name.to_string())
    }

    fn release_temp_loans(&mut self) {
        self.cur.loans.retain(|l| l.holder.is_some());
    }

    fn release_loans_held_by(&mut self, holder: &str) {
        self.cur
            .loans
            .retain(|l| l.holder.as_deref() != Some(holder));
    }

    /// NLL-style early release: drop loans whose holder will not be used at or
    /// after `at_pos` (source byte offset). Loans inside loops stay live to
    /// avoid unsound early release across back-edges.
    fn release_expired_loans(&mut self, at_pos: usize) {
        if self.cur.loop_depth > 0 {
            return;
        }
        let last_uses = self.cur.last_uses.clone();
        let holders: HashMap<String, usize> = self
            .cur
            .loans
            .iter()
            .filter_map(|l| l.holder.clone())
            .map(|h| {
                let source = self
                    .lookup_local_by_c(&h)
                    .map(|v| v.source.clone())
                    .unwrap_or_else(|| h.clone());
                let end = last_uses.get(&source).copied().unwrap_or(0);
                (h, end)
            })
            .collect();
        self.cur.loans.retain(|l| match &l.holder {
            Some(h) => holders.get(h).copied().unwrap_or(0) > at_pos,
            None => true,
        });
    }

    /// Associate temporary borrows created by a `let` initializer with the
    /// local that stores them.
    fn attach_loans(&mut self, e: &TExpr, holder: &str) {
        match &e.kind {
            TExprKind::Ref { expr, mutable } => {
                if let Some((root, path)) = Self::place_path_from_expr(expr) {
                    if let Some(loan) = self
                        .cur
                        .loans
                        .iter_mut()
                        .rev()
                        .find(|l| {
                            l.holder.is_none()
                                && l.target == root
                                && l.path == path
                                && l.mutable == *mutable
                        })
                    {
                        loan.holder = Some(holder.to_string());
                    }
                }
                self.attach_loans(expr, holder);
            }
            TExprKind::Var(name) => {
                let copied: Vec<Loan> = self
                    .cur
                    .loans
                    .iter()
                    .filter(|l| l.holder.as_deref() == Some(name.as_str()))
                    .cloned()
                    .collect();
                for mut loan in copied {
                    loan.holder = Some(holder.to_string());
                    self.cur.loans.push(loan);
                }
            }
            TExprKind::Tuple(items) => {
                for i in items {
                    self.attach_loans(i, holder);
                }
            }
            TExprKind::StructLit { fields, .. } => {
                for (_, f) in fields {
                    self.attach_loans(f, holder);
                }
            }
            TExprKind::Call { .. }
            | TExprKind::CallIndirect { .. }
            | TExprKind::DynCall { .. } => {
                let origins = self.expr_origins(e);
                for origin in origins {
                    if let RefOrigin::Local(root, path) = origin {
                        let already = self.cur.loans.iter().any(|l| {
                            l.holder.as_deref() == Some(holder)
                                && l.target == root
                                && l.path == path
                        });
                        if !already {
                            self.cur.loans.push(Loan {
                                target: root,
                                path,
                                mutable: false,
                                holder: Some(holder.to_string()),
                            });
                        }
                    }
                }
            }
            TExprKind::EnumLit { fields, .. } => {
                for f in fields {
                    self.attach_loans(f, holder);
                }
            }
            _ => {}
        }
    }

    fn ty_contains_ref(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Str | Ty::Ref(..) | Ty::Slice(_) => true,
            Ty::Vec(inner) | Ty::Array(inner, _) | Ty::RawPtr(_, inner) => {
                self.ty_contains_ref(inner)
            }
            Ty::Tuple(items) => items.iter().any(|t| self.ty_contains_ref(t)),
            Ty::HashMap(k, v) => self.ty_contains_ref(k) || self.ty_contains_ref(v),
            Ty::Adt { args, .. } => args.iter().any(|t| self.ty_contains_ref(t)),
            _ => false,
        }
    }

    fn borrow_origins_of_expr(&self, e: &TExpr) -> Vec<RefOrigin> {
        if let TExprKind::Var(name) = &e.kind {
            if self.lookup_local_by_c(name).is_none() {
                if let Some(o) = self.cur.temp_origins.get(name) {
                    return o.clone();
                }
            }
        }
        if let Some((root, path)) = Self::place_path_from_expr(e) {
            if let Some(local) = self.lookup_local_by_c(&root) {
                if matches!(local.ty, Ty::Ref(..) | Ty::RawPtr(..) | Ty::Slice(_)) {
                    if !local.origins.is_empty() {
                        return local.origins.clone();
                    }
                    if matches!(local.ty, Ty::RawPtr(..)) {
                        return vec![RefOrigin::Static];
                    }
                    if matches!(local.ty, Ty::Slice(_)) {
                        return vec![RefOrigin::Local(root, path)];
                    }
                } else {
                    return vec![RefOrigin::Local(root, path)];
                }
            }
        }
        let origins = self.expr_origins(e);
        if !origins.is_empty() {
            return origins;
        }
        if matches!(e.kind, TExprKind::Str(_)) {
            vec![RefOrigin::Static]
        } else {
            Vec::new()
        }
    }

    fn expr_origins(&self, e: &TExpr) -> Vec<RefOrigin> {
        if !self.ty_contains_ref(&e.ty) {
            return Vec::new();
        }
        match &e.kind {
            TExprKind::Ref { expr, .. } => self.borrow_origins_of_expr(expr),
            TExprKind::Str(_) => vec![RefOrigin::Static],
            TExprKind::Var(name) => {
                if let Some(local) = self.lookup_local_by_c(name) {
                    if !local.origins.is_empty() {
                        return local.origins.clone();
                    }
                }
                self.cur
                    .temp_origins
                    .get(name)
                    .cloned()
                    .unwrap_or_default()
            }
            TExprKind::Field { base, .. } | TExprKind::TupleField { base, .. } => {
                if matches!(base.ty, Ty::Ref(..)) || self.ty_contains_ref(&base.ty) {
                    let origins = self.expr_origins(base);
                    if !origins.is_empty() {
                        return origins;
                    }
                }
                if let Some((root, path)) = Self::place_path_from_expr(e) {
                    if let Some(local) = self.lookup_local_by_c(&root) {
                        if matches!(local.ty, Ty::Ref(..) | Ty::RawPtr(..)) {
                            if !local.origins.is_empty() {
                                return local.origins.clone();
                            }
                            return vec![RefOrigin::Static];
                        }
                        return vec![RefOrigin::Local(root, path)];
                    }
                }
                Vec::new()
            }
            TExprKind::EnumLit { fields, .. } => {
                let mut out = Vec::new();
                for f in fields {
                    merge_ref_origins(&mut out, self.expr_origins(f));
                }
                out
            }
            TExprKind::StructLit { fields, .. } => {
                let mut out = Vec::new();
                for (_, f) in fields {
                    merge_ref_origins(&mut out, self.expr_origins(f));
                }
                out
            }
            TExprKind::Tuple(items) | TExprKind::ArrayLit(items) => {
                let mut out = Vec::new();
                for item in items {
                    merge_ref_origins(&mut out, self.expr_origins(item));
                }
                out
            }
            TExprKind::Call { .. }
            | TExprKind::CallIndirect { .. }
            | TExprKind::DynCall { .. } => self
                .cur
                .call_origins
                .get(&(e.span.start, e.span.end))
                .cloned()
                .unwrap_or_default(),
            TExprKind::VecAsSlice { vec, .. } => self.borrow_origins_of_expr(vec),
            TExprKind::ArrayAsSlice { array, .. } => self.borrow_origins_of_expr(array),
            TExprKind::Deref(inner) => self.expr_origins(inner),
            _ => Vec::new(),
        }
    }

    fn set_local_origins(&mut self, c_name: &str, origins: Vec<RefOrigin>) {
        if let Some(local) = self.lookup_local_by_c_mut(c_name) {
            local.origins = origins;
        }
    }

    fn lifetime_info_for(
        &self,
        decl: &FnDecl,
        extra_lifetimes: &[String],
    ) -> Result<LifetimeInfo> {
        let mut declared: HashSet<String> = extra_lifetimes.iter().cloned().collect();
        for l in &decl.generics.lifetimes {
            declared.insert(l.name.clone());
        }
        let mut explicit = Vec::new();
        for p in &decl.params {
            if let Some(l) = &p.receiver_lifetime {
                explicit.push(l.clone());
            }
            if let Some(te) = &p.ty {
                collect_type_expr_explicit_lifetimes(te, &mut explicit);
            }
        }
        if let Some(ret) = &decl.ret {
            collect_type_expr_explicit_lifetimes(ret, &mut explicit);
        }
        for l in explicit {
            if l != "static" && !declared.contains(&l) {
                return Err(Diagnostic::error(
                    format!("use of undeclared lifetime `'{}'`", l),
                    decl.name.span,
                ));
            }
        }
        let mut param_labels: Vec<Option<String>> = Vec::new();
        for (i, p) in decl.params.iter().enumerate() {
            let label = if let Some(r) = p.receiver {
                if r == Receiver::Value {
                    None
                } else {
                    Some(
                        p.receiver_lifetime
                            .clone()
                            .unwrap_or_else(|| format!("$self{}", i)),
                    )
                }
            } else if let Some(te) = &p.ty {
                if type_expr_contains_ref(te) {
                    let mut refs = Vec::new();
                    collect_type_expr_ref_lifetimes(te, &mut refs);
                    let explicit = refs.into_iter().flatten().next();
                    Some(explicit.unwrap_or_else(|| format!("$param{}", i)))
                } else {
                    None
                }
            } else {
                None
            };
            param_labels.push(label);
        }
        let mut ret_ref_like = false;
        let mut ret_label = None;
        if let Some(ret) = &decl.ret {
            if type_expr_contains_ref(ret) {
                ret_ref_like = true;
                let mut refs = Vec::new();
                collect_type_expr_ref_lifetimes(ret, &mut refs);
                let explicit = refs.into_iter().flatten().next();
                let label = if let Some(l) = explicit {
                    l
                } else {
                    let recv_label = decl.params.iter().enumerate().find_map(|(i, p)| {
                        if p.receiver.is_some() {
                            param_labels.get(i).and_then(|x| x.clone())
                        } else {
                            None
                        }
                    });
                    if let Some(l) = recv_label {
                        l
                    } else {
                        let mut inputs: Vec<String> =
                            param_labels.iter().flatten().cloned().collect();
                        inputs.sort();
                        inputs.dedup();
                        if inputs.len() == 1 {
                            inputs[0].clone()
                        } else if inputs.is_empty() {
                            "static".to_string()
                        } else {
                            return Err(Diagnostic::error(
                                "missing lifetime specifier for return reference",
                                ret.span,
                            ));
                        }
                    }
                };
                ret_label = Some(label);
            }
        }
        Ok(LifetimeInfo {
            declared,
            param_labels,
            ret_label,
            ret_ref_like,
        })
    }

    fn call_result_origins(
        &self,
        decl: &FnDecl,
        extra_lifetimes: &[String],
        args: &[TExpr],
        ret_ty: &Ty,
    ) -> Result<Vec<RefOrigin>> {
        if !self.ty_contains_ref(ret_ty) {
            return Ok(Vec::new());
        }
        let info = self.lifetime_info_for(decl, extra_lifetimes)?;
        if !info.ret_ref_like {
            return Ok(Vec::new());
        }
        let expected = info.ret_label.clone().unwrap_or_else(|| "static".into());
        if expected == "static" {
            return Ok(vec![RefOrigin::Static]);
        }
        let mut out = Vec::new();
        for (i, label) in info.param_labels.iter().enumerate() {
            if label.as_deref() != Some(expected.as_str()) {
                continue;
            }
            let Some(arg) = args.get(i) else {
                continue;
            };
            let origins = if decl.params[i].receiver.is_some() {
                self.borrow_origins_of_expr(arg)
            } else {
                let direct = self.expr_origins(arg);
                if !direct.is_empty() {
                    direct
                } else {
                    self.borrow_origins_of_expr(arg)
                }
            };
            merge_ref_origins(&mut out, origins);
        }
        if out.is_empty() {
            out.push(RefOrigin::Static);
        }
        Ok(out)
    }

    fn record_call_origins(&mut self, span: Span, origins: Vec<RefOrigin>) {
        if !origins.is_empty() {
            self.cur
                .call_origins
                .insert((span.start, span.end), origins);
        }
    }

    fn record_temp_origins(&mut self, tmp: &TExpr, origins: Vec<RefOrigin>) {
        if !origins.is_empty() {
            if let TExprKind::Var(name) = &tmp.kind {
                self.cur.temp_origins.insert(name.clone(), origins);
            }
        }
    }

    fn check_return_lifetime(&mut self, e: &TExpr, span: Span) -> Result<()> {
        if !self.ty_contains_ref(&e.ty) {
            return Ok(());
        }
        let info = self.cur.lifetime_info.clone();
        if !info.ret_ref_like {
            return Ok(());
        }
        let expected = info.ret_label.clone().unwrap_or_else(|| "static".into());
        let origins = self.expr_origins(e);
        for origin in origins {
            match origin {
                RefOrigin::Local(root, _) => {
                    return Err(Diagnostic::error(
                        format!(
                            "cannot return reference to local value `{}`: its lifetime ends at function exit",
                            self.source_name_for(&root)
                        ),
                        span,
                    ));
                }
                RefOrigin::Param(label) => {
                    if expected == "static" || label != expected {
                        return Err(Diagnostic::error(
                            format!(
                                "lifetime mismatch: returning reference with lifetime `'{}'` where `'{}'` is required",
                                label, expected
                            ),
                            span,
                        ));
                    }
                }
                RefOrigin::Static => {}
            }
        }
        Ok(())
    }

    fn lookup_local(&self, name: &str) -> Option<&LocalVar> {
        self.cur.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn lookup_local_by_c(&self, c_name: &str) -> Option<&LocalVar> {
        self.cur
            .scopes
            .iter()
            .rev()
            .flat_map(|s| s.values())
            .find(|v| v.c_name == c_name)
    }

    fn push_scope(&mut self) {
        self.cur.scopes.push(HashMap::new());
        self.cur.scope_spans.push(Span::default());
    }

    fn push_scope_span(&mut self, span: Span) {
        self.push_scope();
        if let Some(last) = self.cur.scope_spans.last_mut() {
            if span.line != 0 {
                *last = span;
            }
        }
    }

    fn pop_scope(&mut self) {
        self.cur.scopes.pop();
        self.cur.scope_spans.pop();
        let live: HashSet<String> = self
            .cur
            .scopes
            .iter()
            .flat_map(|s| s.values())
            .map(|v| v.c_name.clone())
            .collect();
        self.cur.loans.retain(|l| match &l.holder {
            Some(h) => live.contains(h),
            None => true,
        });
    }

    fn snapshot_scopes(&self) -> Vec<HashMap<String, LocalVar>> {
        self.cur.scopes.clone()
    }

    fn restore_scopes(&mut self, snapshot: Vec<HashMap<String, LocalVar>>) {
        self.cur.scopes = snapshot;
    }

    fn local_in_snapshot<'a>(
        snapshot: &'a [HashMap<String, LocalVar>],
        c_name: &str,
    ) -> Option<&'a LocalVar> {
        snapshot
            .iter()
            .flat_map(|s| s.values())
            .find(|v| v.c_name == c_name)
    }

    /// Merge ownership states from multiple branch snapshots into `base`.
    fn merge_ownership_states(
        &mut self,
        base: Vec<HashMap<String, LocalVar>>,
        branches: &[Vec<HashMap<String, LocalVar>>],
    ) {
        self.cur.scopes = base;
        if branches.is_empty() {
            return;
        }
        for scope in &mut self.cur.scopes {
            for local in scope.values_mut() {
                let mut keys: BTreeSet<Vec<usize>> = BTreeSet::new();
                for branch in branches {
                    if let Some(v) = Self::local_in_snapshot(branch, &local.c_name) {
                        for key in v.place_states.keys() {
                            keys.insert(key.clone());
                        }
                    }
                }
                let mut merged: HashMap<Vec<usize>, MoveState> = HashMap::new();
                for key in keys {
                    let mut state: Option<MoveState> = None;
                    for branch in branches {
                        let bstate = Self::local_in_snapshot(branch, &local.c_name)
                            .and_then(|v| v.place_states.get(&key).copied())
                            .unwrap_or(MoveState::Live);
                        state = Some(match state {
                            None => bstate,
                            Some(prev) => merge_branch_move_states(prev, bstate),
                        });
                    }
                    if let Some(st) = state {
                        if st != MoveState::Live {
                            merged.insert(key, st);
                        }
                    }
                }
                local.place_states = merged;
            }
        }
    }

    // -----------------------------------------------------------------
    // Semantic info for editor tooling
    // -----------------------------------------------------------------

    fn unit_for_module(&self, module: &[String]) -> String {
        self.module_units
            .get(&mod_key(module))
            .cloned()
            .unwrap_or_default()
    }

    fn unit_for_path(&self, path: &str) -> String {
        match path.rsplit_once("::") {
            Some((module, _)) => {
                let parts: Vec<String> = module.split("::").map(|s| s.to_string()).collect();
                self.unit_for_module(&parts)
            }
            None => self.unit_for_module(&[]),
        }
    }

    fn resolve_c_impl_path(
        &self,
        raw: &str,
        module: &[String],
        span: Span,
    ) -> Result<String> {
        let raw_path = FsPath::new(raw);
        let mut candidates: Vec<PathBuf> = Vec::new();
        if raw_path.is_absolute() {
            candidates.push(raw_path.to_path_buf());
        } else {
            if let Some(file) = self.module_files.get(&mod_key(module)) {
                candidates.push(
                    FsPath::new(file)
                        .parent()
                        .unwrap_or_else(|| FsPath::new("."))
                        .join(raw_path),
                );
            }
            if let Some(root_file) = self.module_files.get("") {
                let root_candidate = FsPath::new(root_file)
                    .parent()
                    .unwrap_or_else(|| FsPath::new("."))
                    .join(raw_path);
                if !candidates.contains(&root_candidate) {
                    candidates.push(root_candidate);
                }
            }
            if candidates.is_empty() {
                candidates.push(raw_path.to_path_buf());
            }
        }
        let mut saw_non_file = false;
        for candidate in candidates {
            if !candidate.exists() {
                continue;
            }
            if !candidate.is_file() {
                saw_non_file = true;
                continue;
            }
            let canonical = candidate.canonicalize().map_err(|_| {
                Diagnostic::error(format!("`@impl` C file `{}` was not found", raw), span)
            })?;
            let text = canonical.to_string_lossy();
            let cleaned: PathBuf = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
                PathBuf::from(format!(r"\\{}", rest))
            } else if let Some(rest) = text.strip_prefix(r"\\?\") {
                PathBuf::from(rest)
            } else {
                PathBuf::from(text.as_ref())
            };
            return Ok(cleaned.to_string_lossy().to_string());
        }
        if saw_non_file {
            return Err(Diagnostic::error(
                format!("`@impl` path `{}` is not a file", raw),
                span,
            ));
        }
        Err(Diagnostic::error(
            format!("`@impl` C file `{}` was not found", raw),
            span,
        ))
    }

    fn current_semantic_module(&self) -> Vec<String> {
        self.cur
            .semantic_module
            .clone()
            .unwrap_or_else(|| self.cur.module.clone())
    }

    fn current_module_key(&self) -> String {
        self.current_semantic_module().join("::")
    }

    fn is_macro_placeholder(&self, name: &str) -> bool {
        self.macro_args
            .iter()
            .rev()
            .any(|frame| frame.args.contains_key(name))
    }

    fn lookup_macro_arg(&self, name: &str) -> Option<(Expr, usize)> {
        for (idx, frame) in self.macro_args.iter().enumerate().rev() {
            if let Some(expr) = frame.args.get(name) {
                return Some((expr.clone(), idx));
            }
        }
        None
    }

    fn active_scope_floor(&self) -> usize {
        self.macro_args
            .iter()
            .map(|f| f.scope_floor)
            .max()
            .unwrap_or(0)
    }

    fn record_def_in(
        &mut self,
        usage_module: &[String],
        usage_span: Span,
        target_module: &[String],
        target_span: Span,
        name: &str,
        kind: &str,
    ) {
        if usage_span.line == 0 || target_span.line == 0 {
            return;
        }
        let target_key = mod_key(target_module);
        let Some(file) = self.module_files.get(&target_key).cloned() else {
            return;
        };
        self.semantic.defs.push(DefInfo {
            module: mod_key(usage_module),
            span: usage_span,
            file,
            target_span,
            name: name.to_string(),
            kind: kind.to_string(),
        });
    }

    fn record_self_def(&mut self, module: &[String], span: Span, name: &str, kind: &str) {
        self.record_def_in(module, span, module, span, name, kind);
    }

    fn record_field_self_defs(
        &mut self,
        module: &[String],
        fields: &FieldList,
        kind: &str,
    ) {
        if let FieldList::Named(list) = fields {
            for f in list {
                if let Some(n) = &f.name {
                    self.record_self_def(module, n.span, &n.name, kind);
                }
            }
        }
    }

    fn record_target_def(
        &mut self,
        usage_span: Span,
        target_module: &[String],
        target_span: Span,
        name: &str,
        kind: &str,
    ) {
        let usage_module = self.current_semantic_module();
        self.record_def_in(
            &usage_module,
            usage_span,
            target_module,
            target_span,
            name,
            kind,
        );
    }

    fn record_local_def(&mut self, usage_span: Span, local: &LocalVar, name: &str) {
        let module = self.current_semantic_module();
        self.record_def_in(
            &module,
            usage_span,
            &module,
            local.def_span,
            name,
            "variable",
        );
    }

    fn record_decl_def(&mut self, usage_module: &[String], usage_span: Span, decl: &Decl) {
        let recorded_module = self
            .cur
            .semantic_module
            .clone()
            .unwrap_or_else(|| usage_module.to_vec());
        let usage_module = recorded_module.as_slice();
        match decl {
            Decl::Fn(path) => {
                if let Some(b) = self.fn_bases.get(path) {
                    let (module, span, name) =
                        (b.module.clone(), b.name_span, b.name.clone());
                    self.record_def_in(
                        usage_module,
                        usage_span,
                        &module,
                        span,
                        &name,
                        "function",
                    );
                }
            }
            Decl::Struct(path) => {
                if let Some(b) = self.struct_bases.get(path) {
                    let (module, span, name) =
                        (b.module.clone(), b.name_span, b.name.clone());
                    self.record_def_in(
                        usage_module,
                        usage_span,
                        &module,
                        span,
                        &name,
                        "struct",
                    );
                }
            }
            Decl::Enum(path) => {
                if let Some(b) = self.enum_bases.get(path) {
                    let (module, span, name) =
                        (b.module.clone(), b.name_span, b.name.clone());
                    self.record_def_in(
                        usage_module,
                        usage_span,
                        &module,
                        span,
                        &name,
                        "enum",
                    );
                }
            }
            Decl::Trait(path) => {
                if let Some(b) = self.trait_bases.get(path) {
                    let (module, span, name) =
                        (b.module.clone(), b.name_span, b.name.clone());
                    self.record_def_in(
                        usage_module,
                        usage_span,
                        &module,
                        span,
                        &name,
                        "trait",
                    );
                }
            }
            Decl::Alias(path) => {
                if let Some(b) = self.alias_bases.get(path) {
                    let (module, span, name) =
                        (b.module.clone(), b.name_span, b.name.clone());
                    self.record_def_in(
                        usage_module,
                        usage_span,
                        &module,
                        span,
                        &name,
                        "type",
                    );
                }
            }
            Decl::Const(path) => {
                if let Some(b) = self.const_bases.get(path) {
                    let (module, span, name) =
                        (b.module.clone(), b.name_span, b.name.clone());
                    self.record_def_in(
                        usage_module,
                        usage_span,
                        &module,
                        span,
                        &name,
                        "constant",
                    );
                }
            }
            Decl::Variant { enum_path, variant } => {
                let found = self.enum_bases.get(enum_path).and_then(|b| {
                    b.variants
                        .iter()
                        .position(|(n, _)| n == variant)
                        .map(|idx| {
                            (
                                b.module.clone(),
                                b.variant_spans.get(idx).copied().unwrap_or_default(),
                            )
                        })
                });
                if let Some((module, span)) = found {
                    self.record_def_in(
                        usage_module,
                        usage_span,
                        &module,
                        span,
                        variant,
                        "variant",
                    );
                }
            }
            Decl::Module(path) => {
                let target = self.module_decls.get(path).and_then(|(parent, span)| {
                    let key = path.rsplit("::").next().unwrap_or(path).to_string();
                    let parent_key = mod_key(parent);
                    let external = match (
                        self.module_files.get(&parent_key),
                        self.module_files.get(path),
                    ) {
                        (Some(parent_file), Some(child_file)) => parent_file != child_file,
                        _ => false,
                    };
                    if external {
                        Some((split_mod_key(path), Span::new(0, 1, 1, 1), key))
                    } else {
                        Some((parent.clone(), *span, key))
                    }
                });
                if let Some((target_module, span, name)) = target {
                    self.record_def_in(
                        usage_module,
                        usage_span,
                        &target_module,
                        span,
                        &name,
                        "module",
                    );
                }
            }
            Decl::Macro(path) => {
                if let Some(b) = self.macro_bases.get(path) {
                    let (module, span, name) =
                        (b.module.clone(), b.name_span, b.name.clone());
                    self.record_def_in(
                        usage_module,
                        usage_span,
                        &module,
                        span,
                        &name,
                        "macro",
                    );
                }
            }
        }
    }

    fn record_variant_def(&mut self, usage_span: Span, enum_path: &str, variant_name: &str) {
        let Some(base) = self.enum_bases.get(enum_path).cloned() else {
            return;
        };
        let Some(idx) = base.variants.iter().position(|(n, _)| n == variant_name) else {
            return;
        };
        let target_span = base.variant_spans.get(idx).copied().unwrap_or_default();
        self.record_target_def(usage_span, &base.module, target_span, variant_name, "variant");
    }

    fn record_hover(&mut self, span: Span, kind: &str, title: impl Into<String>, detail: impl Into<String>) {
        if span.line == 0 {
            return;
        }
        let module = self.current_module_key();
        self.semantic.hovers.push(SymbolHover {
            module,
            span,
            kind: kind.to_string(),
            title: title.into(),
            detail: detail.into(),
        });
    }

    fn record_binding_at(&mut self, name: &str, ty: &Ty, mutable: bool, span: Span, is_param: bool) {
        if span.line == 0 {
            return;
        }
        let module = self.current_module_key();
        let scope = self
            .cur
            .scope_spans
            .iter()
            .rev()
            .find(|s| s.line != 0)
            .copied()
            .unwrap_or(span);
        self.semantic.bindings.push(BindingInfo {
            module,
            name: name.to_string(),
            ty: ty.to_string(),
            mutable,
            is_param,
            span,
            scope,
        });
    }

    fn record_expr_type(&mut self, span: Span, ty: &Ty) {
        if span.line == 0 || ty.is_error() {
            return;
        }
        let module = self.current_module_key();
        self.semantic.expr_types.push(ExprTypeInfo {
            module,
            span,
            ty: ty.to_string(),
        });
    }

    fn record_call(
        &mut self,
        span: Span,
        name_span: Span,
        name: &str,
        params: Vec<String>,
        ret: &Ty,
        receiver: Option<String>,
    ) {
        if span.line == 0 {
            return;
        }
        let module = self.current_module_key();
        self.semantic.calls.push(CallInfo {
            module,
            span,
            name_span,
            name: name.to_string(),
            params,
            ret: ret.to_string(),
            receiver,
        });
    }

    fn fn_signature_text(name: &str, params: &[String], ret: &Ty) -> String {
        if ret.is_unit() {
            format!("fn {}({})", name, params.join(", "))
        } else {
            format!("fn {}({}) -> {}", name, params.join(", "), ret)
        }
    }

    fn push_buf(&mut self) {
        self.cur.block_bufs.push(Vec::new());
    }

    fn pop_buf(&mut self) -> Vec<TStmt> {
        self.cur.block_bufs.pop().unwrap_or_default()
    }

    fn emit(&mut self, stmt: TStmt) {
        if let Some(buf) = self.cur.block_bufs.last_mut() {
            buf.push(stmt);
        }
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{}_{}", prefix, self.counter)
    }

    fn take_pending_move_stmts(&mut self) -> Vec<TStmt> {
        let pending = std::mem::take(&mut self.cur.pending_moves);
        let mut out = Vec::new();
        for mv in pending {
            if mv.path.is_empty() {
                out.push(TStmt::Forget {
                    name: mv.root,
                    ty: mv.ty,
                });
            } else {
                out.push(TStmt::ForgetPlace {
                    root: mv.root,
                    path: mv.path,
                    ty: mv.ty,
                });
            }
        }
        out
    }

    fn flush_pending_moves(&mut self) {
        for stmt in self.take_pending_move_stmts() {
            self.emit(stmt);
        }
    }

    fn temp_var(&mut self, ty: &Ty, span: Span) -> TExpr {
        let name = self.fresh("_t");
        self.emit(TStmt::Let {
            name: name.clone(),
            ty: ty.clone(),
            init: None,
            owned: false,
        });
        TExpr::new(TExprKind::Var(name), ty.clone(), span)
    }

    fn err<T>(&self, message: impl Into<String>, span: Span) -> Result<T> {
        Err(Diagnostic::error(message, span))
    }

    // -----------------------------------------------------------------
    // Blocks and statements
    // -----------------------------------------------------------------

    fn lower_block(&mut self, block: &Block, expected: Option<&Ty>) -> Result<TBlock> {
        // Pending moves belong to the statement that created them. A nested
        // block must not flush moves that belong to an enclosing expression
        // (for example the scrutinee of a `match` whose arm is being lowered).
        let saved_pending = std::mem::take(&mut self.cur.pending_moves);
        self.push_scope_span(block.span);
        self.push_buf();
        let mut tail = None;
        let count = block.stmts.len();
        for (i, stmt) in block.stmts.iter().enumerate() {
            let stmt_start = match stmt {
                Stmt::Let { span, .. } | Stmt::Defer { span, .. } => span.start,
                Stmt::Expr { expr, .. } => expr.span.start,
                Stmt::Item(item) => item.span.start,
            };
            self.release_expired_loans(stmt_start);
            match stmt {
                Stmt::Let {
                    attrs,
                    pat,
                    ty,
                    init,
                    span,
                } => {
                    let volatile = has_attr(attrs, "volatile") || has_attr(attrs, "keep");
                    self.lower_let(pat, ty.as_ref(), init.as_ref(), *span, volatile)?;
                    self.flush_pending_moves();
                }
                Stmt::Expr { expr, semi } => {
                    let is_tail = i + 1 == count && !*semi;
                    if is_tail {
                        let e = self.lower_expr(expr, expected)?;
                        let e = self.materialize_tail(e)?;
                        tail = Some(Box::new(e));
                    } else {
                        let e = self.lower_expr(expr, None)?;
                        self.discard_value(e)?;
                        self.flush_pending_moves();
                    }
                }
                Stmt::Defer { body, span } => {
                    self.lower_defer(body, *span)?;
                    self.flush_pending_moves();
                }
                Stmt::Item(item) => {
                    return self.err(
                        "nested items are not supported in this compiler version",
                        item.span,
                    )
                }
            }
            if tail.is_none() {
                self.release_temp_loans();
            }
        }
        let stmts = self.pop_buf();
        if let Some(t) = &tail {
            if let Some(exp) = expected {
                if self.ty_contains_ref(exp) && self.cur.lifetime_info.ret_ref_like {
                    self.check_return_lifetime(t, t.span)?;
                }
            }
        }
        self.pop_scope();
        self.cur.pending_moves = saved_pending;
        Ok(TBlock { stmts, tail })
    }

    fn lower_defer(&mut self, body: &Block, span: Span) -> Result<()> {
        if self.cur.in_defer > 0 {
            return self.err("cannot nest `defer` inside a deferred action", span);
        }
        let mut nested: HashSet<String> = HashSet::new();
        for scope in self.cur.scopes.iter().skip(self.cur.exit_scope_max + 1) {
            for local in scope.values() {
                nested.insert(local.c_name.clone());
            }
        }
        self.cur.in_defer += 1;
        self.cur.defer_nested_locals = Some(nested);
        let lowered = self.lower_block(body, None);
        self.cur.defer_nested_locals = None;
        self.cur.in_defer -= 1;
        let mut block = lowered?;
        if let Some(tail) = block.tail.take() {
            if tail.ty.is_unit() || tail.ty.is_never() {
                block.stmts.push(TStmt::Expr(*tail));
            } else if self.needs_drop(&tail.ty) {
                let ty = tail.ty.clone();
                let tmp = self.fresh("_defer_discard");
                block.stmts.push(TStmt::Let {
                    name: tmp.clone(),
                    ty: ty.clone(),
                    init: Some(*tail),
                    owned: false,
                });
                block.stmts.push(TStmt::Drop {
                    value: TExpr::new(TExprKind::Var(tmp), ty, span),
                });
            } else {
                block.stmts.push(TStmt::Expr(*tail));
            }
        }
        let id = self.cur.defers.len();
        self.cur.defers.push(block);
        self.emit(TStmt::Defer { id });
        Ok(())
    }

    /// Lower a block used as an expression. The block gets its own C scope so
    /// locals are dropped when the block ends; a value-producing tail is
    /// assigned to a non-owning temporary before the block's drops run.
    fn lower_block_expr(
        &mut self,
        block: &Block,
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let TBlock { mut stmts, tail } = self.lower_block(block, expected)?;
        match tail {
            None => {
                self.emit(TStmt::Block(TBlock { stmts, tail: None }));
                Ok(TExpr::new(TExprKind::Unit, Ty::Unit, span))
            }
            Some(t) if t.ty.is_unit() || t.ty.is_never() => {
                let ty = t.ty.clone();
                self.emit(TStmt::Block(TBlock {
                    stmts,
                    tail: Some(t),
                }));
                Ok(TExpr::new(TExprKind::Unit, ty, span))
            }
            Some(t) => {
                let ty = t.ty.clone();
                let origins = self.expr_origins(&t);
                let tmp = self.temp_var(&ty, span);
                self.record_temp_origins(&tmp, origins);
                self.consume_value(&t)?;
                stmts.push(TStmt::Assign {
                    target: tmp.clone(),
                    op: None,
                    value: *t,
                });
                self.emit(TStmt::Block(TBlock { stmts, tail: None }));
                Ok(tmp)
            }
        }
    }

    /// Drop an owned value that was evaluated only for its side effects.
    fn discard_value(&mut self, e: TExpr) -> Result<()> {
        if e.ty.is_unit() || e.ty.is_never() {
            self.emit(TStmt::Expr(e));
            return Ok(());
        }
        if self.needs_drop(&e.ty) {
            self.consume_value(&e)?;
            let ty = e.ty.clone();
            let tmp = self.fresh("_discard");
            self.emit(TStmt::Let {
                name: tmp.clone(),
                ty: ty.clone(),
                init: Some(e),
                owned: false,
            });
            self.emit(TStmt::Drop {
                value: TExpr::new(TExprKind::Var(tmp), ty, Span::default()),
            });
        } else {
            self.emit(TStmt::Expr(e));
        }
        Ok(())
    }

    fn is_local_c_name(&self, c_name: &str) -> bool {
        self.cur
            .scopes
            .iter()
            .any(|scope| scope.values().any(|v| v.c_name == c_name))
    }

    /// Move a block's tail value into a non-droppable temporary so that any
    /// locals moved while producing it can be reset inside this block.
    fn materialize_tail(&mut self, e: TExpr) -> Result<TExpr> {
        if e.ty.is_unit() || e.ty.is_never() {
            // The expression has already been evaluated as a statement (for
            // example a unit-valued `match`); reset anything it moved.
            self.flush_pending_moves();
            return Ok(e);
        }
        let pending = !self.cur.pending_moves.is_empty();
        if !pending && self.is_copy_ty(&e.ty) {
            return Ok(e);
        }
        let origins = self.expr_origins(&e);
        self.consume_value(&e)?;
        let ty = e.ty.clone();
        let tmp = self.fresh("_val");
        self.emit(TStmt::Let {
            name: tmp.clone(),
            ty: ty.clone(),
            init: Some(e),
            owned: false,
        });
        self.flush_pending_moves();
        let tmp_expr = TExpr::new(TExprKind::Var(tmp), ty, Span::default());
        self.record_temp_origins(&tmp_expr, origins);
        Ok(tmp_expr)
    }

    fn lower_let(
        &mut self,
        pat: &Pat,
        ty: Option<&TypeExpr>,
        init: Option<&Expr>,
        span: Span,
        volatile: bool,
    ) -> Result<()> {
        let uninitialized = init.is_none();
        let expected = match ty {
            Some(t) => Some(self.resolve_type(t)?),
            None => None,
        };
        let value = match init {
            Some(expr) => {
                let e = self.lower_expr(expr, expected.as_ref())?;
                match &expected {
                    Some(exp) => self.coerce_expr(e, exp, expr.span)?,
                    None => e,
                }
            }
            None => {
                let Some(t) = expected.clone() else {
                    return self.err(
                        "`let` without an initializer requires a type annotation",
                        span,
                    );
                };
                let name = self.fresh("_uninit");
                self.emit(TStmt::Let {
                    name: name.clone(),
                    ty: t.clone(),
                    init: None,
                    owned: false,
                });
                TExpr::new(TExprKind::Var(name), t, span)
            }
        };
        let partial_root = matches!(
            &pat.kind,
            PatKind::Tuple(_) | PatKind::Struct { .. }
        ) && matches!(&value.kind, TExprKind::Var(name) if self
            .lookup_local_by_c(name)
            .map(|l| !matches!(l.ty, Ty::Ref(..) | Ty::RawPtr(..)))
            .unwrap_or(false));
        if !partial_root {
            self.consume_value(&value)?;
        }
        let value_for_loans = value.clone();
        let value_origins = self.expr_origins(&value_for_loans);
        self.bind_pattern(pat, value, partial_root)?;
        if volatile {
            let mut names = Vec::new();
            pattern_bound_names(pat, &mut names);
            for name in names {
                if let Some(local) = self.lookup_local(&name).cloned() {
                    self.emit(TStmt::Keep(local.c_name));
                }
            }
        }
        if let PatKind::Binding { name, .. } = &pat.kind {
            if let Some(local) = self.lookup_local(&name.name).cloned() {
                self.attach_loans(&value_for_loans, &local.c_name);
                if !value_origins.is_empty() {
                    self.set_local_origins(&local.c_name, value_origins.clone());
                }
                if uninitialized {
                    // `let x: T;` starts uninitialized: clear it and disarm its
                    // drop flag until an assignment initializes it.
                    let (c_name, ty) = (local.c_name.clone(), local.ty.clone());
                    self.emit(TStmt::Forget { name: c_name, ty });
                    if let Some(local) = self
                        .cur
                        .scopes
                        .iter_mut()
                        .rev()
                        .flat_map(|s| s.values_mut())
                        .find(|v| v.c_name == local.c_name)
                    {
                        local.mark_moved(&[]);
                    }
                }
            }
        }
        Ok(())
    }

    fn bind_pattern(&mut self, pat: &Pat, value: TExpr, partial_root: bool) -> Result<()> {
        match &pat.kind {
            PatKind::Wild => {
                if partial_root {
                    return Ok(());
                }
                if self.needs_drop(&value.ty) {
                    let ty = value.ty.clone();
                    let tmp = self.fresh("_discard");
                    self.emit(TStmt::Let {
                        name: tmp.clone(),
                        ty: ty.clone(),
                        init: Some(value),
                        owned: false,
                    });
                    self.emit(TStmt::Drop {
                        value: TExpr::new(TExprKind::Var(tmp), ty, Span::default()),
                    });
                } else if !matches!(value.kind, TExprKind::Var(_)) {
                    self.emit(TStmt::Expr(value));
                }
                Ok(())
            }
            PatKind::Binding { name, mutable } => {
                if partial_root {
                    self.consume_value(&value)?;
                }
                let ty = value.ty.clone();
                let c_name = self.declare_local(&name.name, ty.clone(), *mutable, name.span);
                self.record_binding_at(&name.name, &ty, *mutable, name.span, false);
                self.record_hover(
                    name.span,
                    "variable",
                    format!(
                        "{}{}: {}",
                        if *mutable { "mut " } else { "" },
                        name.name,
                        ty
                    ),
                    String::new(),
                );
                if self.cur.semantic_module.is_none() {
                    let module = self.current_semantic_module();
                    self.record_self_def(&module, name.span, &name.name, "variable");
                }
                self.emit(TStmt::Let {
                    name: c_name,
                    ty,
                    init: Some(value),
                    owned: true,
                });
                Ok(())
            }
            PatKind::Tuple(items) => {
                let base = self.ensure_place(value)?;
                let Ty::Tuple(tys) = base.ty.clone() else {
                    return self.err("tuple pattern requires a tuple value", pat.span);
                };
                if items.len() != tys.len() {
                    return self.err(
                        format!(
                            "tuple pattern has {} elements but value has {}",
                            items.len(),
                            tys.len()
                        ),
                        pat.span,
                    );
                }
                for (i, item) in items.iter().enumerate() {
                    let ty = tys[i].clone();
                    let field = TExpr::new(
                        TExprKind::TupleField {
                            base: Box::new(base.clone()),
                            index: i,
                        },
                        ty,
                        pat.span,
                    );
                    self.bind_pattern(item, field, partial_root)?;
                }
                Ok(())
            }
            PatKind::Struct { path: _, fields, rest } => {
                let base = self.ensure_place(value)?;
                let Ty::Adt { base: base_path, .. } = base.ty.clone() else {
                    return self.err("struct pattern requires a struct value", pat.span);
                };
                let def = self
                    .struct_defs
                    .get(&base.ty.adt_key_of().unwrap_or_default())
                    .cloned()
                    .ok_or_else(|| {
                        Diagnostic::error(
                            format!("`{}` is not a struct", base_path),
                            pat.span,
                        )
                    })?;
                let mut seen = HashSet::new();
                let field_module = self
                    .struct_bases
                    .get(&def.base)
                    .map(|b| b.module.clone());
                for (name, subpat) in fields {
                    let idx = def
                        .fields
                        .iter()
                        .position(|(f, _)| f == &name.name)
                        .ok_or_else(|| {
                            Diagnostic::error(
                                format!("struct `{}` has no field `{}`", def.canonical, name.name),
                                name.span,
                            )
                        })?;
                    seen.insert(idx);
                    let field_span = def.field_spans.get(idx).copied().unwrap_or_default();
                    if let Some(m) = &field_module {
                        self.record_target_def(name.span, m, field_span, &name.name, "field");
                    }
                    let ty = def.fields[idx].1.clone();
                    let field = TExpr::new(
                        TExprKind::Field {
                            base: Box::new(base.clone()),
                            index: idx,
                        },
                        ty,
                        pat.span,
                    );
                    match subpat {
                        Some(p) => self.bind_pattern(p, field, partial_root)?,
                        None => {
                            if partial_root {
                                self.consume_value(&field)?;
                            }
                            let c_name = self.declare_local(&name.name, field.ty.clone(), false, name.span);
                            self.record_binding_at(&name.name, &field.ty, false, name.span, false);
                            self.emit(TStmt::Let {
                                name: c_name,
                                ty: field.ty.clone(),
                                init: Some(field),
                                owned: true,
                            });
                        }
                    }
                }
                if !rest && seen.len() != def.fields.len() {
                    return self.err(
                        format!("pattern does not mention all fields of `{}`", def.canonical),
                        pat.span,
                    );
                }
                if *rest && !partial_root {
                    for (idx, (_, fty)) in def.fields.iter().enumerate() {
                        if !seen.contains(&idx) && self.needs_drop(fty) {
                            let field = TExpr::new(
                                TExprKind::Field {
                                    base: Box::new(base.clone()),
                                    index: idx,
                                },
                                fty.clone(),
                                pat.span,
                            );
                            self.emit(TStmt::Drop { value: field });
                        }
                    }
                }
                Ok(())
            }
            _ => self.err(
                "this pattern is not supported in `let` bindings yet",
                pat.span,
            ),
        }
    }

    fn ensure_place(&mut self, value: TExpr) -> Result<TExpr> {
        match &value.kind {
            TExprKind::Var(_)
            | TExprKind::EnvField { .. }
            | TExprKind::Field { .. }
            | TExprKind::TupleField { .. }
            | TExprKind::Index { .. } => Ok(value),
            TExprKind::Deref(_) => Ok(value),
            _ => {
                let name = self.fresh("_tmp");
                let ty = value.ty.clone();
                self.emit(TStmt::Let {
                    name: name.clone(),
                    ty: ty.clone(),
                    init: Some(value),
                    owned: false,
                });
                Ok(TExpr::new(TExprKind::Var(name), ty, Span::default()))
            }
        }
    }

    // -----------------------------------------------------------------
    // Expressions
    // -----------------------------------------------------------------

    fn lower_expr(&mut self, expr: &Expr, expected: Option<&Ty>) -> Result<TExpr> {
        let result = self.lower_expr_inner(expr, expected)?;
        self.record_expr_type(expr.span, &result.ty);
        Ok(result)
    }

    fn lower_expr_inner(&mut self, expr: &Expr, expected: Option<&Ty>) -> Result<TExpr> {
        match &expr.kind {
            ExprKind::Int { value, suffix } => {
                self.lower_int(*value, suffix.as_deref(), expected, expr.span)
            }
            ExprKind::Float { value, suffix } => {
                self.lower_float(*value, suffix.as_deref(), expected, expr.span)
            }
            ExprKind::Str(s) => Ok(TExpr::new(
                TExprKind::Str(s.clone()),
                Ty::Str,
                expr.span,
            )),
            ExprKind::CStr(s) => Ok(TExpr::new(
                TExprKind::CStr(s.clone()),
                Ty::RawPtr(false, Box::new(Ty::Int(IntTy::I8))),
                expr.span,
            )),
            ExprKind::Char(c) => Ok(TExpr::new(TExprKind::Char(*c), Ty::Char, expr.span)),
            ExprKind::Bool(b) => Ok(TExpr::new(TExprKind::Bool(*b), Ty::Bool, expr.span)),
            ExprKind::Path(path) => self.lower_path_value(path, expected, expr.span),
            ExprKind::Unary { op, expr: inner } => {
                let e = self.lower_expr(inner, expected)?;
                let ty = e.ty.clone();
                match op {
                    UnOp::Neg => {
                        if !ty.is_numeric() {
                            return self.err(
                                format!("cannot negate a value of type `{}`", ty),
                                expr.span,
                            );
                        }
                    }
                    UnOp::Not => {
                        if ty != Ty::Bool {
                            return self.err("`!` requires a boolean", expr.span);
                        }
                    }
                    UnOp::BitNot => {
                        if !ty.is_integer() {
                            return self.err("`~` requires an integer", expr.span);
                        }
                    }
                }
                Ok(TExpr::new(
                    TExprKind::Unary {
                        op: *op,
                        expr: Box::new(e),
                    },
                    ty,
                    expr.span,
                ))
            }
            ExprKind::Deref(inner) => {
                let e = self.lower_expr(inner, None)?;
                let ty = match e.ty.clone() {
                    Ty::Ref(_, inner) => *inner,
                    Ty::RawPtr(_, inner) => *inner,
                    other => {
                        return self.err(
                            format!("cannot dereference a value of type `{}`", other),
                            expr.span,
                        )
                    }
                };
                Ok(TExpr::new(TExprKind::Deref(Box::new(e)), ty, expr.span))
            }
            ExprKind::Binary { op, lhs, rhs } => {
                self.lower_binary(*op, lhs, rhs, expected, expr.span)
            }
            ExprKind::Assign { op, target, value } => {
                self.lower_assign(*op, target, value, expr.span)
            }
            ExprKind::Cast { expr: inner, ty } => {
                let target = self.resolve_type(ty)?;
                let e = self.lower_expr(inner, None)?;
                let from = e.ty.clone();
                if !(from.is_numeric()
                    || from == Ty::Bool
                    || from == Ty::Char
                    || matches!(from, Ty::RawPtr(..)))
                    || !(target.is_numeric() || target == Ty::Char || matches!(target, Ty::RawPtr(..)))
                {
                    return self.err(
                        format!("cannot cast `{}` to `{}`", from, target),
                        expr.span,
                    );
                }
                Ok(TExpr::new(
                    TExprKind::Cast {
                        expr: Box::new(e),
                        from,
                        to: target.clone(),
                    },
                    target,
                    expr.span,
                ))
            }
            ExprKind::Call { callee, args } => self.lower_call(callee, args, expected, expr.span),
            ExprKind::MethodCall {
                receiver,
                method,
                generic_args,
                args,
            } => self.lower_method_call(receiver, method, generic_args, args, expected, expr.span),
            ExprKind::Field { base, field } => self.lower_field(base, field, expr.span),
            ExprKind::Index { base, index } => self.lower_index(base, index, expr.span),
            ExprKind::Ref {
                mutable,
                expr: inner,
            } => {
                let e = self.lower_expr(inner, None)?;
                if e.ty == Ty::Str {
                    return Ok(e);
                }
                if *mutable && !self.place_is_mutable(&e) {
                    return self.err("cannot take a mutable borrow of this value", expr.span);
                }
                let e = self.borrow_temp(e)?;
                let place = self.ensure_place(e)?;
                let inner_ty = place.ty.clone();
                if let Some(root) = root_var(&place) {
                    let path = Self::place_path_from_expr(&place)
                        .filter(|(r, _)| r == &root)
                        .map(|(_, p)| p)
                        .unwrap_or_default();
                    self.check_new_loan(&root, &path, *mutable, expr.span)?;
                    self.cur.loans.push(Loan {
                        target: root,
                        path,
                        mutable: *mutable,
                        holder: None,
                    });
                }
                Ok(TExpr::new(
                    TExprKind::Ref {
                        mutable: *mutable,
                        expr: Box::new(place),
                    },
                    Ty::Ref(*mutable, Box::new(inner_ty)),
                    expr.span,
                ))
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => self.lower_if(cond, then_branch, else_branch.as_deref(), expected, expr.span),
            ExprKind::Block(block) => self.lower_block_expr(block, expected, expr.span),
            ExprKind::While { cond, body } => {
                // Lower the condition into its own buffer so any temporaries
                // it needs are re-evaluated on every iteration.
                self.push_buf();
                let c = self.lower_expr(cond, Some(&Ty::Bool))?;
                self.expect_ty(&c.ty, &Ty::Bool, cond.span)?;
                self.flush_pending_moves();
                self.release_temp_loans();
                let cond_stmts = self.pop_buf();
                let pre_scopes = self.snapshot_scopes();
                self.cur.loop_depth += 1;
                let b = self.lower_block(body, None)?;
                self.cur.loop_depth -= 1;
                let post_scopes = self.snapshot_scopes();
                self.merge_ownership_states(
                    pre_scopes.clone(),
                    &[pre_scopes.clone(), post_scopes],
                );
                if cond_stmts.is_empty() {
                    self.emit(TStmt::While { cond: c, body: b });
                } else {
                    let mut loop_stmts = cond_stmts;
                    loop_stmts.push(TStmt::If {
                        cond: c,
                        then_branch: b,
                        else_branch: Some(TBlock {
                            stmts: vec![TStmt::Break(None)],
                            tail: None,
                        }),
                    });
                    self.emit(TStmt::Loop {
                        body: TBlock {
                            stmts: loop_stmts,
                            tail: None,
                        },
                    });
                }
                Ok(TExpr::new(TExprKind::Unit, Ty::Unit, expr.span))
            }
            ExprKind::Loop { body } => {
                let pre_scopes = self.snapshot_scopes();
                self.cur.loop_depth += 1;
                let b = self.lower_block(body, None)?;
                self.cur.loop_depth -= 1;
                let post_scopes = self.snapshot_scopes();
                self.merge_ownership_states(
                    pre_scopes.clone(),
                    &[pre_scopes.clone(), post_scopes],
                );
                self.emit(TStmt::Loop { body: b });
                Ok(TExpr::new(TExprKind::Unit, Ty::Unit, expr.span))
            }
            ExprKind::For { pat, iter, body } => self.lower_for(pat, iter, body, expr.span),
            ExprKind::Range { .. } => {
                self.err("range expressions are only supported in `for` loops", expr.span)
            }
            ExprKind::StructLit { path, fields, rest } => {
                self.lower_struct_lit(path, fields, rest.as_deref(), expected, expr.span)
            }
            ExprKind::Tuple(items) => {
                let expected_items = match expected {
                    Some(Ty::Tuple(tys)) => Some(tys.clone()),
                    _ => None,
                };
                let mut out = Vec::new();
                let mut tys = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    let exp = expected_items.as_ref().and_then(|t| t.get(i));
                    let e = self.lower_expr(item, exp)?;
                    tys.push(e.ty.clone());
                    self.consume_value(&e)?;
                    out.push(e);
                }
                Ok(TExpr::new(TExprKind::Tuple(out), Ty::Tuple(tys), expr.span))
            }
            ExprKind::Array(items) => {
                let expected_elem = match expected {
                    Some(Ty::Array(elem, n)) if *n == items.len() => Some((**elem).clone()),
                    _ => None,
                };
                let mut out = Vec::new();
                let mut elem_ty = expected_elem;
                for item in items {
                    let e = self.lower_expr(item, elem_ty.as_ref())?;
                    if elem_ty.is_none() {
                        elem_ty = Some(e.ty.clone());
                    } else if let Some(t) = &elem_ty {
                        self.expect_ty(&e.ty, t, item.span)?;
                    }
                    self.consume_value(&e)?;
                    out.push(e);
                }
                let Some(elem) = elem_ty else {
                    return self.err("cannot infer the element type of an empty array", expr.span);
                };
                let n = out.len();
                Ok(TExpr::new(
                    TExprKind::ArrayLit(out),
                    Ty::Array(Box::new(elem), n),
                    expr.span,
                ))
            }
            ExprKind::RepeatArray { value, len } => {
                let expected_elem = match expected {
                    Some(Ty::Array(elem, _)) => Some((**elem).clone()),
                    _ => None,
                };
                let v = self.lower_expr(value, expected_elem.as_ref())?;
                let n = self.eval_const_usize(len)?;
                let ty = Ty::Array(Box::new(v.ty.clone()), n);
                Ok(TExpr::new(
                    TExprKind::RepeatArray {
                        value: Box::new(v),
                        len: n,
                    },
                    ty,
                    expr.span,
                ))
            }
            ExprKind::MacroCall {
                path,
                args,
                delimiter: _,
                tokens,
            } => self.lower_macro(path, args, tokens, expected, expr.span),
            ExprKind::Closure { params, ret, body } => {
                self.lower_closure(params, ret.as_ref(), body, expr.span)
            }
            ExprKind::Match { scrutinee, arms } => {
                self.lower_match(scrutinee, arms, expected, expr.span)
            }
            ExprKind::Try(inner) => self.lower_try(inner, expr.span),
            ExprKind::Await(inner) => self.lower_await(inner, expr.span),
            ExprKind::Return(value) => {
                if self.cur.in_defer > 0 {
                    return self.err("`return` is not allowed inside a deferred action", expr.span);
                }
                let ret = self.cur.ret_ty.clone();
                let v = match value {
                    Some(e) => {
                        let t = self.lower_expr(e, Some(&ret))?;
                        Some(self.coerce_expr(t, &ret, e.span)?)
                    }
                    None => {
                        if ret != Ty::Unit {
                            return self.err(
                                format!("`return;` in a function returning `{}`", ret),
                                expr.span,
                            );
                        }
                        None
                    }
                };
                if let Some(val) = &v {
                    self.check_return_lifetime(val, expr.span)?;
                    self.consume_value(val)?;
                    if !self.cur.pending_moves.is_empty()
                        && !val.ty.is_unit()
                        && !val.ty.is_never()
                    {
                        // Evaluate the return value before zeroing moved-from
                        // locals, so `return s;` returns the owned value and
                        // the local is reset for the function-exit drops.
                        let ty = val.ty.clone();
                        let tmp = self.fresh("_ret");
                        self.emit(TStmt::Let {
                            name: tmp.clone(),
                            ty: ty.clone(),
                            init: Some(val.clone()),
                            owned: false,
                        });
                        self.flush_pending_moves();
                        self.emit(TStmt::Return(Some(TExpr::new(
                            TExprKind::Var(tmp),
                            ty,
                            expr.span,
                        ))));
                    } else {
                        self.flush_pending_moves();
                        self.emit(TStmt::Return(v));
                    }
                } else {
                    self.emit(TStmt::Return(None));
                }
                Ok(TExpr::new(TExprKind::Unit, Ty::Never, expr.span))
            }
            ExprKind::Break(value) => {
                if self.cur.in_defer > 0 {
                    return self.err("`break` is not allowed inside a deferred action", expr.span);
                }
                if self.cur.loop_depth == 0 {
                    return self.err("`break` outside of a loop", expr.span);
                }
                if value.is_some() {
                    return self.err("`break` with a value is not supported yet", expr.span);
                }
                self.emit(TStmt::Break(None));
                Ok(TExpr::new(TExprKind::Unit, Ty::Never, expr.span))
            }
            ExprKind::Continue => {
                if self.cur.in_defer > 0 {
                    return self.err(
                        "`continue` is not allowed inside a deferred action",
                        expr.span,
                    );
                }
                if self.cur.loop_depth == 0 {
                    return self.err("`continue` outside of a loop", expr.span);
                }
                self.emit(TStmt::Continue);
                Ok(TExpr::new(TExprKind::Unit, Ty::Never, expr.span))
            }
            ExprKind::UnsafeBlock(block) => self.lower_block_expr(block, expected, expr.span),
            ExprKind::Unit => Ok(TExpr::new(TExprKind::Unit, Ty::Unit, expr.span)),
        }
    }

    fn lower_int(
        &self,
        value: u128,
        suffix: Option<&str>,
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let ty = if let Some(sfx) = suffix {
            if let Some(it) = IntTy::from_suffix(sfx) {
                Ty::Int(it)
            } else if let Some(ft) = FloatTy::from_suffix(sfx) {
                return Ok(TExpr::new(
                    TExprKind::Float(value as f64),
                    Ty::Float(ft),
                    span,
                ));
            } else {
                return self.err(format!("invalid integer suffix `{}`", sfx), span);
            }
        } else {
            match expected {
                Some(Ty::Int(it)) => Ty::Int(*it),
                Some(Ty::Float(ft)) => {
                    return Ok(TExpr::new(
                        TExprKind::Float(value as f64),
                        Ty::Float(*ft),
                        span,
                    ))
                }
                _ => Ty::i32(),
            }
        };
        let Ty::Int(it) = ty else { unreachable!() };
        let v = value as i128;
        let fits = if it.is_signed() {
            let bits = it.bit_width();
            if bits >= 128 {
                true
            } else {
                let max = (1i128 << (bits - 1)) - 1;
                v >= -max - 1 && v <= max
            }
        } else {
            let bits = it.bit_width();
            if bits >= 128 {
                true
            } else {
                v >= 0 && v <= (1i128 << bits) - 1
            }
        };
        if !fits {
            return self.err(
                format!("integer literal `{}` does not fit in `{}`", value, it.name()),
                span,
            );
        }
        Ok(TExpr::new(TExprKind::Int(v), Ty::Int(it), span))
    }

    fn lower_float(
        &self,
        value: f64,
        suffix: Option<&str>,
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let ty = if let Some(sfx) = suffix {
            match FloatTy::from_suffix(sfx) {
                Some(ft) => Ty::Float(ft),
                None => return self.err(format!("invalid float suffix `{}`", sfx), span),
            }
        } else {
            match expected {
                Some(Ty::Float(ft)) => Ty::Float(*ft),
                _ => Ty::Float(FloatTy::F64),
            }
        };
        Ok(TExpr::new(TExprKind::Float(value), ty, span))
    }

    fn lower_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        use BinOp::*;
        match op {
            And | Or => {
                let l = self.lower_expr(lhs, Some(&Ty::Bool))?;
                self.expect_ty(&l.ty, &Ty::Bool, lhs.span)?;
                let r = self.lower_expr(rhs, Some(&Ty::Bool))?;
                self.expect_ty(&r.ty, &Ty::Bool, rhs.span)?;
                Ok(TExpr::new(
                    TExprKind::Binary {
                        op,
                        lhs: Box::new(l),
                        rhs: Box::new(r),
                    },
                    Ty::Bool,
                    span,
                ))
            }
            Eq | Ne | Lt | Le | Gt | Ge => {
                let l = self.lower_expr(lhs, None)?;
                let r = self.lower_expr(rhs, Some(&l.ty))?;
                if is_string_like(&l.ty) && is_string_like(&r.ty) {
                    let l = if l.ty == Ty::String {
                        self.borrow_temp(l)?
                    } else {
                        l
                    };
                    let r = if r.ty == Ty::String {
                        self.borrow_temp(r)?
                    } else {
                        r
                    };
                    return self.string_compare_call(op, l, r, span);
                }
                if let Ty::Adt { .. } = &l.ty {
                    if r.ty != l.ty {
                        return self.err(
                            format!("cannot compare `{}` with `{}`", l.ty, r.ty),
                            span,
                        );
                    }
                    if !self.type_has_derive(&l.ty, "PartialEq")
                        && !self.type_has_derive(&l.ty, "Eq")
                    {
                        return self.err(
                            format!(
                                "`{}` does not implement `PartialEq`; add `@derive(PartialEq)`",
                                l.ty
                            ),
                            span,
                        );
                    }
                    return Ok(TExpr::new(
                        TExprKind::DerivedEq {
                            lhs: Box::new(l),
                            rhs: Box::new(r),
                            negate: op == Ne,
                        },
                        Ty::Bool,
                        span,
                    ));
                }
                let (l, r, _) = if l.ty != r.ty {
                    self.promote_numeric(l, r, span)?
                } else {
                    (l, r, Ty::Unit)
                };
                Ok(TExpr::new(
                    TExprKind::Binary {
                        op,
                        lhs: Box::new(l),
                        rhs: Box::new(r),
                    },
                    Ty::Bool,
                    span,
                ))
            }
            Shl | Shr => {
                let l = self.lower_expr(lhs, expected)?;
                if !l.ty.is_integer() {
                    return self.err("shift requires an integer", lhs.span);
                }
                let r = self.lower_expr(rhs, None)?;
                if !r.ty.is_integer() {
                    return self.err("shift amount must be an integer", rhs.span);
                }
                let ty = l.ty.clone();
                Ok(TExpr::new(
                    TExprKind::Binary {
                        op,
                        lhs: Box::new(l),
                        rhs: Box::new(r),
                    },
                    ty,
                    span,
                ))
            }
            Add | Sub | Mul | Div | Rem | BitAnd | BitOr | BitXor => {
                let exp = expected.filter(|t| t.is_numeric());
                let l = self.lower_expr(lhs, exp)?;
                if !(l.ty.is_numeric()
                    || (matches!(op, BitAnd | BitOr | BitXor) && l.ty == Ty::Bool))
                {
                    return self.err(
                        format!("operator `{}` cannot be applied to `{}`", op.text(), l.ty),
                        lhs.span,
                    );
                }
                let r = self.lower_expr(rhs, Some(&l.ty))?;
                let (l, r, ty) = if l.ty != r.ty {
                    self.promote_numeric(l, r, span)?
                } else {
                    let ty = l.ty.clone();
                    (l, r, ty)
                };
                Ok(TExpr::new(
                    TExprKind::Binary {
                        op,
                        lhs: Box::new(l),
                        rhs: Box::new(r),
                    },
                    ty,
                    span,
                ))
            }
        }
    }

    fn cast_expr(&self, e: TExpr, to: &Ty, span: Span) -> Result<TExpr> {
        let from = e.ty.clone();
        Ok(TExpr::new(
            TExprKind::Cast {
                expr: Box::new(e),
                from,
                to: to.clone(),
            },
            to.clone(),
            span,
        ))
    }

    /// Bring two numeric operands to a common type with an explicit cast in
    /// the generated C. Returns the original third field for callers that only
    /// need the operands.
    fn promote_numeric(&mut self, l: TExpr, r: TExpr, span: Span) -> Result<(TExpr, TExpr, Ty)> {
        match (&l.ty, &r.ty) {
            (Ty::Int(a), Ty::Int(b)) => {
                if a.rank() == b.rank() && a.is_signed() != b.is_signed() {
                    return self.err(
                        format!(
                            "cannot mix `{}` and `{}` without an explicit cast",
                            l.ty, r.ty
                        ),
                        span,
                    );
                }
                if a.rank() >= b.rank() {
                    let target = l.ty.clone();
                    let r = self.cast_expr(r, &target, span)?;
                    Ok((l, r, target))
                } else {
                    let target = r.ty.clone();
                    let l = self.cast_expr(l, &target, span)?;
                    Ok((l, r, target))
                }
            }
            (Ty::Float(a), Ty::Float(b)) => {
                if a == b {
                    let target = l.ty.clone();
                    Ok((l, r, target))
                } else {
                    let target = Ty::Float(crate::types::FloatTy::F64);
                    let l = self.cast_expr(l, &target, span)?;
                    let r = self.cast_expr(r, &target, span)?;
                    Ok((l, r, target))
                }
            }
            (Ty::Int(_), Ty::Float(_)) => {
                let target = r.ty.clone();
                let l = self.cast_expr(l, &target, span)?;
                Ok((l, r, target))
            }
            (Ty::Float(_), Ty::Int(_)) => {
                let target = l.ty.clone();
                let r = self.cast_expr(r, &target, span)?;
                Ok((l, r, target))
            }
            _ => self.err(
                format!("cannot combine `{}` and `{}`", l.ty, r.ty),
                span,
            ),
        }
    }

    fn string_compare_call(
        &mut self,
        op: BinOp,
        l: TExpr,
        r: TExpr,
        span: Span,
    ) -> Result<TExpr> {
        if !matches!(op, BinOp::Eq | BinOp::Ne) {
            return self.err(
                "ordering comparisons for strings are not supported yet",
                span,
            );
        }
        let func = match (&l.ty, &r.ty) {
            (Ty::String, Ty::String) => "iron_string_eq",
            (Ty::String, Ty::Str) | (Ty::String, _) => "iron_string_eq_str",
            (Ty::Str, Ty::String) => "iron_string_eq_str",
            _ => "iron_str_eq",
        };
        let args = if matches!(func, "iron_string_eq_str") && l.ty == Ty::Str {
            vec![r, l]
        } else {
            vec![l, r]
        };
        let call = TExpr::new(
            TExprKind::Call {
                func: func.to_string(),
                args,
            },
            Ty::Bool,
            span,
        );
        if op == BinOp::Ne {
            Ok(TExpr::new(
                TExprKind::Unary {
                    op: UnOp::Not,
                    expr: Box::new(call),
                },
                Ty::Bool,
                span,
            ))
        } else {
            Ok(call)
        }
    }

    fn lower_assign(
        &mut self,
        op: Option<BinOp>,
        target: &Expr,
        value: &Expr,
        span: Span,
    ) -> Result<TExpr> {
        self.cur.lvalue_depth += 1;
        let target_res = self.lower_expr(target, None);
        self.cur.lvalue_depth -= 1;
        let t = target_res?;
        if !self.place_is_mutable(&t) {
            return self.err("cannot assign to an immutable place", target.span);
        }
        let target_path = Self::place_path_from_expr(&t);
        if op.is_none() {
            if let Some((root, path)) = &target_path {
                if let Some(local) = self.lookup_local_by_c(root).cloned() {
                    if !path.is_empty() {
                        for len in 0..path.len() {
                            match local.exact_state(&path[..len]) {
                                MoveState::Live => {}
                                MoveState::Moved => {
                                    return self.err(
                                        format!(
                                            "use of moved value `{}`",
                                            local.source
                                        ),
                                        target.span,
                                    )
                                }
                                MoveState::MaybeMoved => {
                                    return self.err(
                                        format!(
                                            "use of possibly moved value `{}`",
                                            local.source
                                        ),
                                        target.span,
                                    )
                                }
                            }
                        }
                    }
                    self.check_write_allowed(root, path, span)?;
                }
            }
        }
        if op.is_none() {
            if let Some((root, path)) = &target_path {
                if path.is_empty() {
                    self.release_loans_held_by(root);
                }
            }
        }
        let v = self.lower_expr(value, Some(&t.ty))?;
        let v = self.coerce_expr(v, &t.ty, value.span)?;
        if op.is_some() && !t.ty.is_numeric() {
            return self.err("compound assignment requires a numeric type", span);
        }
        self.consume_value(&v)?;
        let v_for_loans = v.clone();
        let v_origins = self.expr_origins(&v_for_loans);
        self.emit(TStmt::Assign {
            target: t,
            op,
            value: v,
        });
        if op.is_none() {
            if let Some((root, path)) = &target_path {
                if path.is_empty() {
                    self.attach_loans(&v_for_loans, root);
                }
                if let Some(local) = self.lookup_local_by_c_mut(root) {
                    local.mark_live(path);
                    if path.is_empty() {
                        local.origins = v_origins;
                    }
                }
            }
        }
        Ok(TExpr::new(TExprKind::Unit, Ty::Unit, span))
    }

    fn place_is_mutable(&self, e: &TExpr) -> bool {
        match &e.kind {
            TExprKind::Var(name) => self
                .lookup_local_by_c(name)
                .map(|l| l.mutable)
                .unwrap_or(true),
            TExprKind::EnvField { mutable, .. } => *mutable,
            TExprKind::Field { base, .. } | TExprKind::TupleField { base, .. } => {
                self.place_is_mutable(base)
            }
            TExprKind::Index { base, .. } => self.place_is_mutable(base),
            TExprKind::VecIndex { vec, .. } => self.place_is_mutable(vec),
            TExprKind::Deref(inner) => {
                matches!(inner.ty, Ty::Ref(true, _) | Ty::RawPtr(true, _))
            }
            _ => false,
        }
    }

    fn lower_if(
        &mut self,
        cond: &Expr,
        then_branch: &Block,
        else_branch: Option<&Expr>,
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let c = self.lower_expr(cond, Some(&Ty::Bool))?;
        self.expect_ty(&c.ty, &Ty::Bool, cond.span)?;
        let base_scopes = self.snapshot_scopes();

        let then_block = self.lower_block(then_branch, expected)?;
        let then_scopes = self.snapshot_scopes();
        let then_ty = then_block
            .tail
            .as_ref()
            .map(|t| t.ty.clone())
            .unwrap_or(Ty::Unit);

        self.restore_scopes(base_scopes.clone());
        let else_block = match else_branch {
            Some(e) => {
                let exp = if then_ty == Ty::Unit { None } else { Some(&then_ty) };
                Some(self.lower_to_block(e, exp.or(expected))?)
            }
            None => None,
        };
        let else_ty = else_block
            .as_ref()
            .and_then(|b| b.tail.as_ref().map(|t| t.ty.clone()));
        let else_scopes = self.snapshot_scopes();
        let branches = if else_branch.is_some() {
            vec![then_scopes, else_scopes]
        } else {
            vec![then_scopes, base_scopes.clone()]
        };
        self.merge_ownership_states(base_scopes, &branches);

        let ty = match (&else_ty, &then_ty) {
            (None, _) => Ty::Unit,
            (Some(ety), tty) => {
                if tty.is_never() {
                    ety.clone()
                } else if ety.is_never() {
                    tty.clone()
                } else if tty == ety {
                    tty.clone()
                } else if is_numeric_pair(tty, ety) {
                    tty.clone()
                } else {
                    return self.err(
                        format!(
                            "`if` branches have incompatible types `{}` and `{}`",
                            tty, ety
                        ),
                        span,
                    );
                }
            }
        };

        if ty == Ty::Unit {
            self.emit(TStmt::If {
                cond: c,
                then_branch: then_block,
                else_branch: else_block,
            });
            return Ok(TExpr::new(TExprKind::Unit, Ty::Unit, span));
        }

        let Some(else_block) = else_block else {
            return self.err("value-producing `if` requires an `else` branch", span);
        };
        let mut result_origins = Vec::new();
        if let Some(tail) = &then_block.tail {
            merge_ref_origins(&mut result_origins, self.expr_origins(tail));
        }
        if let Some(tail) = &else_block.tail {
            merge_ref_origins(&mut result_origins, self.expr_origins(tail));
        }
        let tmp = self.temp_var(&ty, span);
        self.record_temp_origins(&tmp, result_origins);
        let then_block = self.coerce_and_assign(then_block, &tmp, span)?;
        let else_block = self.coerce_and_assign(else_block, &tmp, span)?;
        self.emit(TStmt::If {
            cond: c,
            then_branch: then_block,
            else_branch: Some(else_block),
        });
        Ok(tmp)
    }

    fn coerce_and_assign(
        &mut self,
        mut block: TBlock,
        target: &TExpr,
        span: Span,
    ) -> Result<TBlock> {
        if let Some(tail) = block.tail.take() {
            if tail.ty.is_never() {
                block.stmts.push(TStmt::Expr(*tail));
            } else {
                let target_ty = target.ty.clone();
                let value = self.coerce_expr(*tail, &target_ty, span)?;
                block.stmts.push(TStmt::Assign {
                    target: target.clone(),
                    op: None,
                    value,
                });
            }
        } else if target.ty != Ty::Unit {
            return self.err("`if` branch does not produce a value", span);
        }
        Ok(block)
    }

    fn lower_to_block(&mut self, expr: &Expr, expected: Option<&Ty>) -> Result<TBlock> {
        self.push_buf();
        let e = self.lower_expr(expr, expected)?;
        let stmts = self.pop_buf();
        Ok(TBlock {
            stmts,
            tail: Some(Box::new(e)),
        })
    }

    fn lower_for(
        &mut self,
        pat: &Pat,
        iter: &Expr,
        body: &Block,
        span: Span,
    ) -> Result<TExpr> {
        if let ExprKind::Range {
            start,
            end,
            inclusive,
        } = &iter.kind
        {
            let start_expr = match start {
                Some(e) => e,
                None => {
                    return self.err("open ranges are not supported in `for` loops", span)
                }
            };
            let end_expr = match end {
                Some(e) => e,
                None => {
                    return self.err("open ranges are not supported in `for` loops", span)
                }
            };
            let mut s = self.lower_expr(start_expr, None)?;
            let mut e = self.lower_expr(end_expr, None)?;
            if s.ty != e.ty {
                if is_int_literal(start_expr) {
                    s = self.lower_expr(start_expr, Some(&e.ty))?;
                } else if is_int_literal(end_expr) {
                    e = self.lower_expr(end_expr, Some(&s.ty))?;
                }
            }
            if !s.ty.is_integer() {
                return self.err("range bounds must be integers", span);
            }
            self.expect_ty(&e.ty, &s.ty, span)?;
            let (name, mutable, ty) = self.bind_loop_pat(pat, s.ty.clone())?;
            let pre_scopes = self.snapshot_scopes();
            self.cur.loop_depth += 1;
            self.push_scope_span(body.span);
            let c_name = self.declare_local(&name.name, ty.clone(), mutable, name.span);
            self.record_binding_at(&name.name, &ty, mutable, name.span, false);
            let body = self.lower_block(body, None)?;
            self.pop_scope();
            self.cur.loop_depth -= 1;
            let post_scopes = self.snapshot_scopes();
            self.merge_ownership_states(
                pre_scopes.clone(),
                &[pre_scopes.clone(), post_scopes],
            );
            self.emit(TStmt::ForRange {
                var: c_name,
                ty,
                start: s,
                end: e,
                inclusive: *inclusive,
                body,
            });
            return Ok(TExpr::new(TExprKind::Unit, Ty::Unit, span));
        }

        let iter_expr = self.lower_expr(iter, None)?;
        let (iter_expr, elem_ty, by_ref) = match iter_expr.ty.clone() {
            Ty::Vec(inner) => (iter_expr, *inner, false),
            Ty::Ref(false, inner) if matches!(*inner, Ty::Vec(_)) => {
                let Ty::Vec(elem) = *inner else { unreachable!() };
                let deref = TExpr::new(
                    TExprKind::Deref(Box::new(iter_expr)),
                    Ty::Vec(elem.clone()),
                    span,
                );
                (deref, *elem, true)
            }
            Ty::Array(inner, _) => (iter_expr, *inner, false),
            Ty::Ref(false, inner) if matches!(*inner, Ty::Array(..)) => {
                let Ty::Array(elem, len) = *inner else { unreachable!() };
                let deref = TExpr::new(
                    TExprKind::Deref(Box::new(iter_expr)),
                    Ty::Array(elem.clone(), len),
                    span,
                );
                (deref, *elem, true)
            }
            Ty::Slice(inner) => (iter_expr, *inner, true),
            other => {
                return self.err(
                    format!("cannot iterate over a value of type `{}`", other),
                    iter.span,
                )
            }
        };
        let (name, mutable, _) = self.bind_loop_pat(pat, if by_ref {
            Ty::Ref(false, Box::new(elem_ty.clone()))
        } else {
            elem_ty.clone()
        })?;
        if !by_ref && !self.is_copy_ty(&elem_ty) {
            return self.err(
                "cannot move non-Copy elements out of a collection in a `for` loop; iterate over `&collection` instead",
                iter.span,
            );
        }
        let iter_expr = self.borrow_temp(iter_expr)?;
        let iter_place = self.ensure_place(iter_expr)?;
        let pre_scopes = self.snapshot_scopes();
        self.cur.loop_depth += 1;
        self.push_scope_span(body.span);
        let bind_ty = if by_ref {
            Ty::Ref(false, Box::new(elem_ty.clone()))
        } else {
            elem_ty.clone()
        };
        let c_name = self.declare_local(&name.name, bind_ty.clone(), mutable, name.span);
        self.record_binding_at(&name.name, &bind_ty, mutable, name.span, false);
        let body = self.lower_block(body, None)?;
        self.pop_scope();
        self.cur.loop_depth -= 1;
        let post_scopes = self.snapshot_scopes();
        self.merge_ownership_states(
            pre_scopes.clone(),
            &[pre_scopes.clone(), post_scopes],
        );
        self.emit(TStmt::ForEach {
            var: c_name,
            elem: elem_ty,
            iter: iter_place,
            body,
            by_ref,
        });
        Ok(TExpr::new(TExprKind::Unit, Ty::Unit, span))
    }

    fn bind_loop_pat(&mut self, pat: &Pat, ty: Ty) -> Result<(Ident, bool, Ty)> {
        match &pat.kind {
            PatKind::Binding { name, mutable } => Ok((name.clone(), *mutable, ty)),
            PatKind::Wild => Ok((Ident::new("_", pat.span), false, ty)),
            _ => self.err(
                "only simple bindings are supported as loop variables yet",
                pat.span,
            ),
        }
    }

    fn lower_path_value(
        &mut self,
        path: &Path,
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        if path.segments.len() == 1 && !path.leading_colons {
            let name = path.segments[0].name.clone();
            if let Some((arg_expr, frame_idx)) = self.lookup_macro_arg(&name) {
                let (caller_module, saved_floor) = {
                    let frame = &mut self.macro_args[frame_idx];
                    (
                        frame.caller_module.clone(),
                        std::mem::replace(&mut frame.scope_floor, 0),
                    )
                };
                let saved_module = std::mem::replace(&mut self.cur.module, caller_module);
                // Hide the macro body's local scopes while lowering the
                // caller-supplied argument expression, then restore them.
                let hidden_scopes = self.cur.scopes.split_off(saved_floor);
                let hidden_spans = self
                    .cur
                    .scope_spans
                    .split_off(saved_floor.min(self.cur.scope_spans.len()));
                let result = self.lower_expr(&arg_expr, expected);
                self.cur.scopes.extend(hidden_scopes);
                self.cur.scope_spans.extend(hidden_spans);
                self.macro_args[frame_idx].scope_floor = saved_floor;
                self.cur.module = saved_module;
                return result;
            }
            let mut found: Option<LocalVar> = None;
            let mut captured = false;
            let floor = self.active_scope_floor();
            for (idx, scope) in self.cur.scopes.iter().enumerate().rev() {
                if idx < floor {
                    break;
                }
                if let Some(var) = scope.get(&name) {
                    if let Some(boundary) = self.cur.capture_boundary {
                        if idx < boundary {
                            captured = true;
                        }
                    }
                    found = Some(var.clone());
                    break;
                }
            }
            if let Some(local) = found {
                if let Some(nested) = &self.cur.defer_nested_locals {
                    if nested.contains(&local.c_name) {
                        return self.err(
                            format!(
                                "deferred action cannot reference `{}` declared in a nested block",
                                name
                            ),
                            span,
                        );
                    }
                }
                if self.cur.place_base_depth == 0 && self.cur.lvalue_depth == 0 {
                    match local.place_state(&[]) {
                        MoveState::Live => {}
                        MoveState::Moved => {
                            return self.err(format!("use of moved value `{}`", name), span)
                        }
                        MoveState::MaybeMoved => {
                            return self
                                .err(format!("use of possibly moved value `{}`", name), span)
                        }
                    }
                    self.check_read_allowed(&local.c_name, &[], span)?;
                }
                self.record_hover(
                    path.segments[0].span,
                    "variable",
                    format!("{}: {}", name, local.ty),
                    if local.mutable {
                        "mutable local variable".to_string()
                    } else {
                        "local variable".to_string()
                    },
                );
                self.record_local_def(path.segments[0].span, &local, &name);
                if captured {
                    let index = if let Some(pos) = self
                        .cur
                        .captures
                        .iter()
                        .position(|c| c.source_c_name == local.c_name)
                    {
                        pos
                    } else {
                        self.cur.captures.push(CaptureVar {
                            source_c_name: local.c_name.clone(),
                            ty: local.ty.clone(),
                            mutable: local.mutable,
                        });
                        self.cur.captures.len() - 1
                    };
                    return Ok(TExpr::new(
                        TExprKind::EnvField {
                            index,
                            mutable: local.mutable,
                        },
                        local.ty,
                        span,
                    ));
                }
                return Ok(TExpr::new(TExprKind::Var(local.c_name), local.ty, span));
            }
        }
        let module = self.cur.module.clone();
        let (decl, rest) = self.resolve_prefix(&module, path)?;
        match decl {
            Decl::Variant { enum_path, variant } => {
                if !rest.is_empty() {
                    return self.err(
                        format!("unexpected path segment `{}`", rest[0]),
                        span,
                    );
                }
                self.lower_enum_variant(&enum_path, &variant, &[], None, expected, span)
            }
            Decl::Enum(base) => {
                if rest.len() == 1 {
                    let vspan = path
                        .segments
                        .last()
                        .map(|s| s.span)
                        .unwrap_or_default();
                    self.record_variant_def(vspan, &base, &rest[0]);
                    self.lower_enum_variant(&base, &rest[0], &[], None, expected, span)
                } else {
                    self.err("expected a value, found a type", span)
                }
            }
            Decl::Const(path) => {
                let c = self.eval_const(&path)?;
                Ok(self.const_to_expr(c, span))
            }
            Decl::Fn(base_path) => {
                let base = self
                    .fn_bases
                    .get(&base_path)
                    .cloned()
                    .ok_or_else(|| Diagnostic::error("unknown function", span))?;
                if !base.decl.generics.params.is_empty() {
                    return self.err("generic functions cannot be used as values yet", span);
                }
                let sig =
                    self.resolve_sig(&base.decl, &base.module, None, &[], &HashMap::new())?;
                let c_name = if base.no_mangle {
                    base.name.clone()
                } else {
                    c_fn_name(&base.path, &[])
                };
                if !base.is_extern {
                    self.instantiate_free(&base_path, &HashMap::new(), None, None)?;
                }
                let param_tys: Vec<Ty> = sig.params.iter().map(|p| p.ty.clone()).collect();
                Ok(TExpr::new(
                    TExprKind::FnRef { func: c_name },
                    Ty::FnPtr(param_tys, Box::new(sig.ret)),
                    span,
                ))
            }
            Decl::Struct(base) => {
                // Unit struct constructor.
                let ty = self.instantiate_struct(&base, Vec::new())?;
                let key = ty.adt_key_of().unwrap_or_default();
                let def = self.struct_defs.get(&key).cloned().unwrap();
                if def.fields.is_empty() {
                    Ok(TExpr::new(
                        TExprKind::StructLit {
                            name: key,
                            fields: Vec::new(),
                        },
                        ty,
                        span,
                    ))
                } else {
                    self.err("expected a value, found a type", span)
                }
            }
            other => self.err(format!("`{:?}` is not a value", other), span),
        }
    }

    fn lower_field(&mut self, base: &Expr, field: &Ident, span: Span) -> Result<TExpr> {
        self.cur.place_base_depth += 1;
        let b = self.lower_expr(base, None);
        self.cur.place_base_depth -= 1;
        let b = b?;
        let lookup_ty = match &b.ty {
            Ty::Ref(_, inner) => (**inner).clone(),
            other => other.clone(),
        };
        let result = match lookup_ty {
            Ty::Adt { .. } => {
                let key = lookup_ty.adt_key_of().unwrap();
                let def = self.struct_defs.get(&key).cloned().ok_or_else(|| {
                    Diagnostic::error(format!("`{}` is not a struct", lookup_ty), field.span)
                })?;
                let idx = def
                    .fields
                    .iter()
                    .position(|(n, _)| n == &field.name)
                    .ok_or_else(|| {
                        Diagnostic::error(
                            format!("struct `{}` has no field `{}`", def.canonical, field.name),
                            field.span,
                        )
                    })?;
                let ty = def.fields[idx].1.clone();
                self.record_hover(
                    field.span,
                    "field",
                    format!("{}: {}", field.name, ty),
                    format!("field of `{}`", lookup_ty),
                );
                let field_span = def.field_spans.get(idx).copied().unwrap_or_default();
                if let Some(module) = self.struct_bases.get(&def.base).map(|b| b.module.clone()) {
                    self.record_target_def(field.span, &module, field_span, &field.name, "field");
                }
                TExpr::new(
                    TExprKind::Field {
                        base: Box::new(b),
                        index: idx,
                    },
                    ty,
                    span,
                )
            }
            Ty::Tuple(items) => {
                let idx: usize = field.name.parse().map_err(|_| {
                    Diagnostic::error(
                        format!("tuple field must be a number, found `{}`", field.name),
                        field.span,
                    )
                })?;
                let ty = items.get(idx).cloned().ok_or_else(|| {
                    Diagnostic::error(
                        format!("tuple has no field `{}`", idx),
                        field.span,
                    )
                })?;
                TExpr::new(
                    TExprKind::TupleField {
                        base: Box::new(b),
                        index: idx,
                    },
                    ty,
                    span,
                )
            }
            other => {
                return self.err(
                    format!("cannot access field `{}` on `{}`", field.name, other),
                    span,
                )
            }
        };
        if self.cur.place_base_depth == 0 && self.cur.lvalue_depth == 0 {
            if let Some((root, path)) = Self::place_path_from_expr(&result) {
                self.check_place_state(&root, &path, span)?;
                self.check_read_allowed(&root, &path, span)?;
            }
        }
        Ok(result)
    }

    fn lower_index(&mut self, base: &Expr, index: &Expr, span: Span) -> Result<TExpr> {
        let b = self.lower_expr(base, None)?;
        let i = self.lower_expr(index, Some(&Ty::usize()))?;
        if !i.ty.is_integer() {
            return self.err("index must be an integer", index.span);
        }
        match b.ty.clone() {
            Ty::Array(elem, _) => Ok(TExpr::new(
                TExprKind::Index {
                    base: Box::new(b),
                    index: Box::new(i),
                },
                *elem,
                span,
            )),
            Ty::Vec(elem) => {
                let place = self.borrow_temp(b)?;
                let place = self.ensure_place(place)?;
                Ok(TExpr::new(
                    TExprKind::VecIndex {
                        vec: Box::new(place),
                        index: Box::new(i),
                        elem: (*elem).clone(),
                    },
                    *elem,
                    span,
                ))
            }
            Ty::Slice(elem) => Ok(TExpr::new(
                TExprKind::Index {
                    base: Box::new(b),
                    index: Box::new(i),
                },
                *elem,
                span,
            )),
            other => self.err(format!("cannot index a value of type `{}`", other), span),
        }
    }

    fn lower_struct_lit(
        &mut self,
        path: &Path,
        fields: &[(Ident, Expr)],
        rest: Option<&Expr>,
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let module = self.cur.module.clone();
        let (base, explicit_ty): (String, Option<Ty>) =
            if path.segments.len() == 1 && !path.leading_colons && path.segments[0].name == "Self" {
                let self_ty = self.cur.self_ty.clone().ok_or_else(|| {
                    Diagnostic::error("`Self` is only valid inside an impl", span)
                })?;
                let Ty::Adt { base, .. } = &self_ty else {
                    return self.err("`Self` does not name an aggregate type", span);
                };
                (base.clone(), Some(self_ty))
            } else {
                let (decl, rest_path) = self.resolve_prefix(&module, path)?;
                match decl {
                    Decl::Struct(base) => {
                        if !rest_path.is_empty() {
                            return self.err("invalid struct path", span);
                        }
                        (base, None)
                    }
                    Decl::Enum(base) if rest_path.len() == 1 => {
                        let vspan = path
                            .segments
                            .last()
                            .map(|s| s.span)
                            .unwrap_or_default();
                        self.record_variant_def(vspan, &base, &rest_path[0]);
                        return self.lower_enum_variant(
                            &base,
                            &rest_path[0],
                            &[],
                            Some(fields),
                            expected,
                            span,
                        );
                    }
                    Decl::Variant { enum_path, variant } if rest_path.is_empty() => {
                        return self.lower_enum_variant(
                            &enum_path,
                            &variant,
                            &[],
                            Some(fields),
                            expected,
                            span,
                        );
                    }
                    _ => return self.err("expected a struct or enum variant name", span),
                }
            };
        let ty = match expected {
            Some(t @ Ty::Adt { base: b, .. }) if b == &base => t.clone(),
            _ => match explicit_ty {
                Some(t) => t,
                None => self.instantiate_struct(&base, Vec::new())?,
            },
        };
        let key = ty.adt_key_of().unwrap();
        let def = self.struct_defs.get(&key).cloned().unwrap();
        if def.tuple {
            return self.err("tuple structs must be constructed with call syntax", span);
        }
        let mut out: Vec<(usize, TExpr)> = Vec::new();
        let mut seen = HashSet::new();
        let field_module = self
            .struct_bases
            .get(&def.base)
            .map(|b| b.module.clone());
        for (name, value) in fields {
            let idx = def
                .fields
                .iter()
                .position(|(n, _)| n == &name.name)
                .ok_or_else(|| {
                    Diagnostic::error(
                        format!("struct `{}` has no field `{}`", def.canonical, name.name),
                        name.span,
                    )
                })?;
            if !seen.insert(idx) {
                return self.err(format!("field `{}` specified twice", name.name), name.span);
            }
            let field_span = def.field_spans.get(idx).copied().unwrap_or_default();
            if let Some(m) = &field_module {
                self.record_target_def(name.span, m, field_span, &name.name, "field");
            }
            let expected_field = def.fields[idx].1.clone();
            let v = self.lower_expr(value, Some(&expected_field))?;
            let v = self.coerce_expr(v, &expected_field, value.span)?;
            self.consume_value(&v)?;
            out.push((idx, v));
        }
        if let Some(rest_expr) = rest {
            let r = self.lower_expr(rest_expr, Some(&ty))?;
            self.expect_ty(&r.ty, &ty, rest_expr.span)?;
            if self.custom_drop_bases.contains(&def.base) {
                return self.err(
                    "cannot use struct update syntax on a type that implements `Drop`",
                    rest_expr.span,
                );
            }
            let missing_owned = def
                .fields
                .iter()
                .enumerate()
                .any(|(idx, (_, fty))| !seen.contains(&idx) && self.needs_drop(fty));
            let rest_is_place = is_place_expr(&r);
            if missing_owned && rest_is_place && !matches!(r.kind, TExprKind::Var(_)) {
                return self.err(
                    "cannot move owned fields out of a field or reference with struct update syntax",
                    rest_expr.span,
                );
            }
            let source_consumed = !rest_is_place || matches!(r.kind, TExprKind::Var(_));
            let place = if rest_is_place {
                r
            } else {
                self.ensure_place(r)?
            };
            if source_consumed {
                // Fields overridden by explicit values are dropped now. Fields
                // taken from `..source` are bitwise moved below, and the source
                // local is reset after this statement so it is not dropped again.
                for (idx, (_, fty)) in def.fields.iter().enumerate() {
                    if seen.contains(&idx) && self.needs_drop(fty) {
                        let field = TExpr::new(
                            TExprKind::Field {
                                base: Box::new(place.clone()),
                                index: idx,
                            },
                            fty.clone(),
                            span,
                        );
                        self.emit(TStmt::Drop { value: field });
                    }
                }
                self.consume_value(&place)?;
            }
            for (idx, (_, fty)) in def.fields.iter().enumerate() {
                if seen.contains(&idx) {
                    continue;
                }
                let field = TExpr::new(
                    TExprKind::Field {
                        base: Box::new(place.clone()),
                        index: idx,
                    },
                    fty.clone(),
                    span,
                );
                if self.needs_drop(fty) {
                    // Materialize each moved field into a non-owning temporary so
                    // the new struct takes ownership and the source can be reset.
                    let tmp = self.fresh("_move");
                    self.emit(TStmt::Let {
                        name: tmp.clone(),
                        ty: fty.clone(),
                        init: Some(field),
                        owned: false,
                    });
                    out.push((
                        idx,
                        TExpr::new(TExprKind::Var(tmp), fty.clone(), span),
                    ));
                } else {
                    out.push((idx, field));
                }
            }
        } else if seen.len() != def.fields.len() {
            let missing: Vec<_> = def
                .fields
                .iter()
                .enumerate()
                .filter(|(i, _)| !seen.contains(i))
                .map(|(_, (n, _))| n.clone())
                .collect();
            return self.err(
                format!("missing fields in struct literal: {}", missing.join(", ")),
                span,
            );
        }
        out.sort_by_key(|(i, _)| *i);
        Ok(TExpr::new(
            TExprKind::StructLit {
                name: key,
                fields: out,
            },
            ty,
            span,
        ))
    }

    fn lower_call(
        &mut self,
        callee: &Expr,
        args: &[CallArg],
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        if let ExprKind::Path(path) = &callee.kind {
            if path.segments.len() == 1 && !path.leading_colons {
                if self.is_macro_placeholder(&path.segments[0].name) {
                    let value = self.lower_path_value(path, None, callee.span)?;
                    return self.lower_indirect_call(value, args, span);
                }
                if self.lookup_local(&path.segments[0].name).is_some() {
                    let value = self.lower_path_value(path, None, callee.span)?;
                    return self.lower_indirect_call(value, args, span);
                }
            }
        } else {
            let value = self.lower_expr(callee, None)?;
            return self.lower_indirect_call(value, args, span);
        }
        let ExprKind::Path(path) = &callee.kind else {
            unreachable!()
        };
        if let Some(result) = self.try_builtin_static(path, args, expected, span)? {
            return Ok(result);
        }
        let module = self.cur.module.clone();
        let (decl, rest) = self.resolve_prefix(&module, path)?;
        match decl {
            Decl::Fn(base_path) => {
                self.lower_free_fn_call(&base_path, args, expected, span, callee.span)
            }
            Decl::Struct(base_path) => {
                if rest.is_empty() {
                    self.lower_tuple_struct_ctor(&base_path, args, expected, span)
                } else if rest.len() == 1 {
                    let name_span = path
                        .segments
                        .last()
                        .map(|s| s.span)
                        .unwrap_or(span);
                    self.lower_assoc_fn_call(
                        &base_path, &rest[0], name_span, args, expected, span,
                    )
                } else {
                    self.err("invalid associated function path", span)
                }
            }
            Decl::Variant { enum_path, variant } => {
                if !rest.is_empty() {
                    return self.err(
                        format!("unexpected path segment `{}`", rest[0]),
                        span,
                    );
                }
                self.lower_enum_variant(&enum_path, &variant, args, None, expected, span)
            }
            Decl::Enum(base) => {
                if rest.len() == 1 {
                    let name = rest[0].clone();
                    if name == "default"
                        && args.is_empty()
                        && self
                            .derived_traits
                            .get(&base)
                            .map(|set| set.contains("Default"))
                            .unwrap_or(false)
                    {
                        let ty = match expected {
                            Some(t @ Ty::Adt { base: b, .. }) if b == &base => t.clone(),
                            _ => self.instantiate_enum(&base, Vec::new())?,
                        };
                        return Ok(TExpr::new(
                            TExprKind::DerivedDefault { ty: ty.clone() },
                            ty,
                            span,
                        ));
                    }
                    let vspan = path
                        .segments
                        .last()
                        .map(|s| s.span)
                        .unwrap_or(span);
                    self.record_variant_def(vspan, &base, &rest[0]);
                    self.lower_enum_variant(&base, &rest[0], args, None, expected, span)
                } else {
                    self.err("expected an enum variant", span)
                }
            }
            _ => self.err("this path does not name a callable item", span),
        }
    }

    fn try_builtin_static(
        &mut self,
        path: &Path,
        args: &[CallArg],
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<Option<TExpr>> {
        let segs: Vec<&str> = path.segments.iter().map(|s| s.name.as_str()).collect();
        match segs.as_slice() {
            ["drop"] | ["std", "mem", "drop"] | ["mem", "drop"] => {
                if args.len() != 1 {
                    return self.err("`drop` takes one argument", span);
                }
                if args[0].name.is_some() {
                    return self.err("`drop` does not accept named arguments", args[0].value.span);
                }
                let mut e = self.lower_expr(&args[0].value, None)?;
                let ty = e.ty.clone();
                if self.needs_drop(&ty) {
                    if !is_place_expr(&e) {
                        let tmp = self.fresh("_drop");
                        self.emit(TStmt::Let {
                            name: tmp.clone(),
                            ty: ty.clone(),
                            init: Some(e),
                            owned: false,
                        });
                        e = TExpr::new(TExprKind::Var(tmp), ty, args[0].value.span);
                    } else {
                        self.consume_value(&e)?;
                    }
                    self.emit(TStmt::Drop { value: e });
                }
                Ok(Some(TExpr::new(TExprKind::Unit, Ty::Unit, span)))
            }
            ["String", "from"] => {
                if args.len() != 1 {
                    return self.err("`String::from` takes one argument", span);
                }
                let v = self.lower_expr(&args[0].value, Some(&Ty::Str))?;
                let v = match v.ty {
                    Ty::Str => v,
                    Ty::String => {
                        // from an owned string: identity
                        return Ok(Some(v));
                    }
                    other => {
                        return self.err(
                            format!("`String::from` expects `&str`, found `{}`", other),
                            args[0].value.span,
                        )
                    }
                };
                Ok(Some(TExpr::new(
                    TExprKind::StringFrom { value: Box::new(v) },
                    Ty::String,
                    span,
                )))
            }
            ["String", "new"] => {
                if !args.is_empty() {
                    return self.err("`String::new` takes no arguments", span);
                }
                Ok(Some(TExpr::new(
                    TExprKind::Call {
                        func: "iron_string_new".into(),
                        args: Vec::new(),
                    },
                    Ty::String,
                    span,
                )))
            }
            ["String", "with_capacity"] => {
                if args.len() != 1 {
                    return self.err("`String::with_capacity` takes one argument", span);
                }
                let capacity = self.lower_expr(&args[0].value, Some(&Ty::usize()))?;
                let capacity =
                    self.coerce_expr(capacity, &Ty::usize(), args[0].value.span)?;
                Ok(Some(TExpr::new(
                    TExprKind::Call {
                        func: "iron_string_with_capacity".into(),
                        args: vec![capacity],
                    },
                    Ty::String,
                    span,
                )))
            }
            ["Vec", "new"] => {
                let elem = match expected {
                    Some(Ty::Vec(e)) => (**e).clone(),
                    _ => {
                        return self.err(
                            "cannot infer the element type of `Vec::new`; add a type annotation",
                            span,
                        )
                    }
                };
                let vec_ty = Ty::Vec(Box::new(elem.clone()));
                Ok(Some(TExpr::new(
                    TExprKind::VecNew { elem },
                    vec_ty,
                    span,
                )))
            }
            ["HashMap", "new"] => {
                let (key, value) = match expected {
                    Some(Ty::HashMap(k, v)) => ((**k).clone(), (**v).clone()),
                    _ => {
                        return self.err(
                            "cannot infer the types of `HashMap::new`; add a type annotation",
                            span,
                        )
                    }
                };
                let map_ty = Ty::HashMap(Box::new(key.clone()), Box::new(value.clone()));
                Ok(Some(TExpr::new(
                    TExprKind::HashMapNew { key, value },
                    map_ty,
                    span,
                )))
            }
            _ => Ok(None),
        }
    }

    fn lower_indirect_call(
        &mut self,
        callee: TExpr,
        args: &[CallArg],
        span: Span,
    ) -> Result<TExpr> {
        let Ty::FnPtr(params, ret) = callee.ty.clone() else {
            return self.err(
                format!("cannot call a value of type `{}`", callee.ty),
                span,
            );
        };
        if params.len() != args.len() {
            return self.err(
                format!(
                    "function pointer expects {} arguments, found {}",
                    params.len(),
                    args.len()
                ),
                span,
            );
        }
        let mut lowered = Vec::new();
        for (arg, param_ty) in args.iter().zip(params.iter()) {
            if arg.name.is_some() {
                return self.err(
                    "named arguments are not supported for function pointers",
                    arg.value.span,
                );
            }
            let e = self.lower_expr(&arg.value, Some(param_ty))?;
            let e = self.coerce_expr(e, param_ty, arg.value.span)?;
            self.consume_value(&e)?;
            lowered.push(e);
        }
        self.release_temp_loans();
        Ok(TExpr::new(
            TExprKind::CallIndirect {
                callee: Box::new(callee),
                args: lowered,
            },
            *ret,
            span,
        ))
    }

    fn lower_closure(
        &mut self,
        params: &[ClosureParam],
        ret: Option<&TypeExpr>,
        body: &Expr,
        span: Span,
    ) -> Result<TExpr> {
        let saved = std::mem::take(&mut self.cur);
        let mut state = FnState::default();
        state.module = saved.module.clone();
        state.subst = saved.subst.clone();
        state.self_ty = saved.self_ty.clone();
        state.scopes = saved.scopes.clone();
        state.scope_spans = saved.scope_spans.clone();
        state.capture_boundary = Some(state.scopes.len());
        state.block_bufs = vec![Vec::new()];
        state.fn_c_name = self.fresh("iron_closure");
        collect_last_uses_expr(body, &mut state.last_uses, false);
        self.cur = state;
        self.push_scope_span(body.span);

        let mut tir_params = Vec::new();
        let mut param_tys = Vec::new();
        for p in params {
            let Some(te) = &p.ty else {
                return self.err("closure parameters need type annotations", p.pat.span);
            };
            let ty = self.resolve_type(te)?;
            let (name, mutable) = match &p.pat.kind {
                PatKind::Binding { name, mutable } => (name.clone(), *mutable),
                PatKind::Wild => (Ident::new("_", p.pat.span), false),
                _ => {
                    return self.err(
                        "only simple bindings are supported as closure parameters",
                        p.pat.span,
                    )
                }
            };
            let c_name = self.declare_local(&name.name, ty.clone(), mutable, name.span);
            self.record_binding_at(&name.name, &ty, mutable, name.span, true);
            param_tys.push(ty.clone());
            tir_params.push(TParam { name: c_name, ty });
        }
        let annotated_ret = match ret {
            Some(te) => Some(self.resolve_type(te)?),
            None => None,
        };
        self.cur.ret_ty = annotated_ret.clone().unwrap_or(Ty::Unit);

        let mut stmts;
        let final_ret;
        if let ExprKind::Block(block) = &body.kind {
            // Keep closure-body locals in the function's top-level C scope so
            // deferred actions can refer to them at closure exit.
            self.cur.exit_scope_max = self.cur.scopes.len();
            let mut tb = self.lower_block(block, annotated_ret.as_ref())?;
            match annotated_ret.clone() {
                Some(rt) => {
                    if let Some(tail) = tb.tail.take() {
                        let coerced = self.coerce_expr(*tail, &rt, block.span)?;
                        if rt == Ty::Unit || coerced.ty.is_never() {
                            tb.stmts.push(TStmt::Expr(coerced));
                        } else {
                            tb.stmts.push(TStmt::Return(Some(coerced)));
                        }
                    } else if rt != Ty::Unit && !block_diverges(&tb) {
                        return self.err(
                            format!("closure may not return a value of type `{}`", rt),
                            block.span,
                        );
                    }
                    final_ret = rt;
                }
                None => {
                    if let Some(tail) = tb.tail.take() {
                        let t = *tail;
                        if t.ty.is_never() || t.ty.is_unit() {
                            tb.stmts.push(TStmt::Expr(t));
                            final_ret = Ty::Unit;
                        } else {
                            let ty = t.ty.clone();
                            tb.stmts.push(TStmt::Return(Some(t)));
                            final_ret = ty;
                        }
                    } else {
                        final_ret = Ty::Unit;
                    }
                }
            }
            stmts = tb.stmts;
        } else {
            self.cur.exit_scope_max = self.cur.scopes.len().saturating_sub(1);
            let body_expr = self.lower_expr(body, annotated_ret.as_ref())?;
            let body_expr = match &annotated_ret {
                Some(rt) => self.coerce_expr(body_expr, rt, body.span)?,
                None => body_expr,
            };
            final_ret = match annotated_ret {
                Some(rt) => rt,
                None => {
                    if body_expr.ty.is_never() {
                        Ty::Unit
                    } else {
                        body_expr.ty.clone()
                    }
                }
            };
            stmts = self.pop_buf();
            if final_ret == Ty::Unit || body_expr.ty.is_never() {
                stmts.push(TStmt::Expr(body_expr));
            } else {
                stmts.push(TStmt::Return(Some(body_expr)));
            }
        }
        let defers = std::mem::take(&mut self.cur.defers);
        let fn_name = self.cur.fn_c_name.clone();
        let closure_unit = self.unit_for_module(&self.cur.module);
        let captures = std::mem::take(&mut self.cur.captures);
        self.cur = saved;
        let capture_params: Vec<TParam> = captures
            .iter()
            .enumerate()
            .map(|(i, c)| TParam {
                name: format!("f{}", i),
                ty: c.ty.clone(),
            })
            .collect();
        let mut capture_exprs = Vec::new();
        for cap in &captures {
            let capture_expr = if let Some(pos) = self
                .cur
                .captures
                .iter()
                .position(|outer| outer.source_c_name == cap.source_c_name)
            {
                TExpr::new(
                    TExprKind::EnvField {
                        index: pos,
                        mutable: cap.mutable,
                    },
                    cap.ty.clone(),
                    span,
                )
            } else {
                let e = TExpr::new(
                    TExprKind::Var(cap.source_c_name.clone()),
                    cap.ty.clone(),
                    span,
                );
                if !self.is_copy_ty(&cap.ty) {
                    self.consume_value(&e)?;
                }
                e
            };
            capture_exprs.push(capture_expr);
        }
        let mut all_params = vec![TParam {
            name: "__iron_env".into(),
            ty: Ty::RawPtr(false, Box::new(Ty::Unit)),
        }];
        all_params.extend(tir_params);
        let body_block = TBlock {
            stmts,
            tail: None,
        };
        self.program.closures.push(TClosure {
            thunk: fn_name.clone(),
            captures: capture_params.clone(),
        });
        self.program.fns.push(TFn {
            name: fn_name.clone(),
            source_name: "<closure>".into(),
            params: all_params,
            ret: final_ret.clone(),
            body: body_block,
            is_test: false,
            no_mangle: false,
            exported: false,
            volatile: false,
            unit: closure_unit,
            defers,
            closure_env: Some(capture_params),
            is_async: false,
        });
        Ok(TExpr::new(
            TExprKind::ClosureLit {
                thunk: fn_name,
                captures: capture_exprs,
            },
            Ty::FnPtr(param_tys, Box::new(final_ret)),
            span,
        ))
    }

    fn lower_free_fn_call(
        &mut self,
        base_path: &str,
        args: &[CallArg],
        expected: Option<&Ty>,
        span: Span,
        callee_span: Span,
    ) -> Result<TExpr> {
        let base = self.fn_bases.get(base_path).cloned().unwrap();
        let sig = self.resolve_sig(&base.decl, &base.module, None, &[], &HashMap::new())?;
        let mut subst = HashMap::new();
        let lowered = self.lower_sig_args(&sig, args, &mut subst, expected, span)?;
        let ret = sig.ret.substitute(&subst);
        if let Some(exp) = expected {
            if !exp.contains_param() && !exp.is_error() {
                // Give the return context a chance to resolve remaining params.
                let _ = self.unify(&sig.ret, exp, &mut subst);
            }
        }
        self.ensure_generics_resolved(&sig.generics, &subst, span)?;
        let final_ret = sig.ret.substitute(&subst);
        self.ensure_type(&final_ret)?;
        let call_origins =
            self.call_result_origins(&base.decl, &[], &lowered, &final_ret)?;
        self.record_call_origins(span, call_origins);
        let mut params_text: Vec<String> = sig
            .params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.ty.substitute(&subst)))
            .collect();
        if sig.variadic {
            params_text.push("...".to_string());
        }
        self.record_hover(
            callee_span,
            "function",
            Self::fn_signature_text(&base.name, &params_text, &final_ret),
            base.path.clone(),
        );
        self.record_call(
            span,
            callee_span,
            &base.name,
            params_text,
            &final_ret,
            None,
        );
        if base.is_extern {
            self.emit_extern(&base, &sig, &subst)?;
            self.release_temp_loans();
            return Ok(TExpr::new(
                TExprKind::Call {
                    func: base.name.clone(),
                    args: lowered,
                },
                final_ret,
                span,
            ));
        }
        let _ = ret;
        let arg_tys: Vec<Ty> = sig
            .generics
            .iter()
            .map(|g| subst.get(g).cloned().unwrap())
            .collect();
        let c_name = if base.no_mangle {
            base.name.clone()
        } else {
            c_fn_name(&base.path, &arg_tys)
        };
        self.instantiate_free(&base.path, &subst, None, None)?;
        self.release_temp_loans();
        Ok(TExpr::new(
            TExprKind::Call {
                func: c_name,
                args: lowered,
            },
            final_ret,
            span,
        ))
    }

    fn emit_extern(
        &mut self,
        base: &FnBase,
        sig: &FnSig,
        subst: &HashMap<String, Ty>,
    ) -> Result<()> {
        if self.extern_emitted.insert(base.path.clone()) {
            self.program.externs.push(tir::TExtern {
                name: base.name.clone(),
                params: sig
                    .params
                    .iter()
                    .map(|p| TParam {
                        name: p.name.clone(),
                        ty: p.ty.substitute(subst),
                    })
                    .collect(),
                ret: sig.ret.substitute(subst),
                variadic: base.decl.variadic,
                unit: self.unit_for_module(&base.module),
            });
        }
        Ok(())
    }

    fn lower_tuple_struct_ctor(
        &mut self,
        base_path: &str,
        args: &[CallArg],
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let ty = match expected {
            Some(t @ Ty::Adt { base, .. }) if base == base_path => t.clone(),
            _ => self.instantiate_struct(base_path, Vec::new())?,
        };
        let key = ty.adt_key_of().unwrap();
        let def = self.struct_defs.get(&key).cloned().unwrap();
        if !def.tuple {
            return self.err("this struct is not a tuple struct", span);
        }
        if args.len() != def.fields.len() {
            return self.err(
                format!(
                    "tuple struct `{}` expects {} fields, found {}",
                    def.canonical,
                    def.fields.len(),
                    args.len()
                ),
                span,
            );
        }
        let mut fields = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let fty = def.fields[i].1.clone();
            let v = self.lower_expr(&arg.value, Some(&fty))?;
            let v = self.coerce_expr(v, &fty, arg.value.span)?;
            fields.push((i, v));
        }
        Ok(TExpr::new(
            TExprKind::StructLit {
                name: key,
                fields,
            },
            ty,
            span,
        ))
    }

    fn lower_assoc_fn_call(
        &mut self,
        base_path: &str,
        name: &str,
        name_span: Span,
        args: &[CallArg],
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let generics = self
            .struct_bases
            .get(base_path)
            .map(|b| b.generics.clone())
            .unwrap_or_default();
        if name == "default"
            && args.is_empty()
            && self
                .derived_traits
                .get(base_path)
                .map(|set| set.contains("Default"))
                .unwrap_or(false)
        {
            let ty = match expected {
                Some(t @ Ty::Adt { base, .. }) if base == base_path => t.clone(),
                _ if generics.is_empty() => self.instantiate_struct(base_path, Vec::new())?,
                _ => {
                    return self.err(
                        format!(
                            "`{}::default()` needs a concrete type annotation for its generic arguments",
                            base_path
                        ),
                        span,
                    )
                }
            };
            return Ok(TExpr::new(
                TExprKind::DerivedDefault { ty: ty.clone() },
                ty,
                span,
            ));
        }
        let placeholder_args: Vec<Ty> =
            generics.iter().map(|g| Ty::Param(g.clone())).collect();
        let self_ty = self.instantiate_struct(base_path, placeholder_args)?;
        let Some(m) = self.find_method(&self_ty, name, Some(false))? else {
            return self.err(
                format!("`{}` has no associated function `{}`", self_ty, name),
                span,
            );
        };
        self.lower_method_match(m, None, args, expected, span, name_span)
    }

    fn lower_method_call(
        &mut self,
        receiver: &Expr,
        method: &Ident,
        _generic_args: &[GenericArg],
        args: &[CallArg],
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let mut recv = self.lower_expr(receiver, None)?;
        if matches!(recv.ty, Ty::Vec(_) | Ty::HashMap(..) | Ty::String) {
            recv = self.borrow_temp(recv)?;
        }
        let builtin_recv_origins = self.borrow_origins_of_expr(&recv);
        if let Some(result) = self.lower_builtin_method(recv.clone(), &method.name, args, span)? {
            if self.ty_contains_ref(&result.ty) {
                self.record_call_origins(span, builtin_recv_origins);
            }
            self.record_builtin_method_hover(&recv.ty, method, &result, span);
            return Ok(result);
        }
        if let Ty::Dyn(trait_path) = recv.ty.clone() {
            return self.lower_dyn_method(recv, &trait_path, method, args, span);
        }
        if let Ty::Ref(_, inner) = recv.ty.clone() {
            let deref = TExpr::new(
                TExprKind::Deref(Box::new(recv.clone())),
                (*inner).clone(),
                span,
            );
            if let Some(result) =
                self.lower_builtin_method(deref, &method.name, args, span)?
            {
                if self.ty_contains_ref(&result.ty) {
                    let orig = self.borrow_origins_of_expr(&recv);
                    self.record_call_origins(span, orig);
                }
                self.record_builtin_method_hover(&recv.ty, method, &result, span);
                return Ok(result);
            }
        }
        // Auto-deref one level for method lookup.
        let (lookup_ty, recv) = match recv.ty.clone() {
            Ty::Ref(_, inner) => ((*inner).clone(), recv),
            _ => (recv.ty.clone(), recv),
        };
        if method.name == "clone"
            && args.is_empty()
            && self.type_has_derive(&lookup_ty, "Clone")
        {
            let value = if recv.ty == lookup_ty {
                recv
            } else {
                TExpr::new(
                    TExprKind::Deref(Box::new(recv)),
                    lookup_ty.clone(),
                    span,
                )
            };
            self.record_call(
                span,
                method.span,
                "clone",
                Vec::new(),
                &lookup_ty,
                Some(lookup_ty.to_string()),
            );
            return Ok(TExpr::new(
                TExprKind::DerivedClone {
                    value: Box::new(value),
                },
                lookup_ty,
                span,
            ));
        }
        let Some(m) = self.find_method(&lookup_ty, &method.name, Some(true))? else {
            return self.err(
                format!("no method `{}` found for type `{}`", method.name, lookup_ty),
                method.span,
            );
        };
        if let Some(tp) = &m.trait_path {
            if tp.rsplit("::").next() == Some("Drop") {
                return self.err(
                    "`Drop::drop` cannot be called directly; use `drop(value)` or let the owner drop it",
                    method.span,
                );
            }
        }
        self.lower_method_match(m, Some(recv), args, expected, span, method.span)
    }

    fn record_builtin_method_hover(
        &mut self,
        recv_ty: &Ty,
        method: &Ident,
        result: &TExpr,
        span: Span,
    ) {
        if let Some((params, doc)) = builtin_method_signature(&recv_ty.to_string(), &method.name) {
            let ret = &result.ty;
            self.record_hover(
                method.span,
                "method",
                Self::fn_signature_text(&method.name, &params, ret),
                doc,
            );
            self.record_call(
                span,
                method.span,
                &method.name,
                params,
                ret,
                Some(recv_ty.to_string()),
            );
        }
    }

    fn lower_dyn_method(
        &mut self,
        recv: TExpr,
        trait_path: &str,
        method: &Ident,
        args: &[CallArg],
        span: Span,
    ) -> Result<TExpr> {
        self.ensure_dyn_trait(trait_path)?;
        let trait_method = self.trait_bases.get(trait_path).and_then(|tb| {
            tb.decl.items.iter().find_map(|it| match &it.kind {
                ItemKind::Fn(f) if f.name.name == method.name => {
                    Some((tb.module.clone(), f.name.span))
                }
                _ => None,
            })
        });
        if let Some((module, method_span)) = trait_method {
            self.record_target_def(
                method.span,
                &module,
                method_span,
                &method.name,
                "method",
            );
        }
        let def = self
            .program
            .dyn_traits
            .iter()
            .find(|d| d.name == trait_path)
            .cloned()
            .ok_or_else(|| Diagnostic::bare("unknown trait object type"))?;
        let idx = def
            .methods
            .iter()
            .position(|m| m.name == method.name)
            .ok_or_else(|| {
                Diagnostic::error(
                    format!("trait `{}` has no method `{}`", trait_path, method.name),
                    method.span,
                )
            })?;
        let method_def = def.methods[idx].clone();
        if args.len() != method_def.params.len() {
            return self.err(
                format!(
                    "`{}` expects {} arguments, found {}",
                    method_def.name,
                    method_def.params.len(),
                    args.len()
                ),
                span,
            );
        }
        let object = self.ensure_place(recv)?;
        let mut lowered = Vec::new();
        for (arg, (_, param_ty)) in args.iter().zip(method_def.params.iter()) {
            if arg.name.is_some() {
                return self.err("named arguments are not supported for trait objects", arg.value.span);
            }
            let e = self.lower_expr(&arg.value, Some(param_ty))?;
            let e = self.coerce_expr(e, param_ty, arg.value.span)?;
            self.consume_value(&e)?;
            lowered.push(e);
        }
        let params_text: Vec<String> = method_def
            .params
            .iter()
            .map(|(n, t)| format!("{}: {}", n, t))
            .collect();
        self.record_hover(
            method.span,
            "method",
            Self::fn_signature_text(&method.name, &params_text, &method_def.ret),
            format!("trait method from `{}`", trait_path),
        );
        self.record_call(
            span,
            method.span,
            &method.name,
            params_text,
            &method_def.ret,
            Some(format!("dyn {}", trait_path)),
        );
        Ok(TExpr::new(
            TExprKind::DynCall {
                object: Box::new(object),
                trait_path: trait_path.to_string(),
                method: idx,
                args: lowered,
            },
            method_def.ret,
            span,
        ))
    }

    fn lower_method_match(
        &mut self,
        m: MethodMatch,
        receiver: Option<TExpr>,
        args: &[CallArg],
        expected: Option<&Ty>,
        span: Span,
        name_span: Span,
    ) -> Result<TExpr> {
        let impl_generics = generic_names_from_block(&m.impl_block);
        let sig = self.resolve_sig(
            &m.method,
            &m.module,
            Some(&m.self_ty),
            &impl_generics,
            &HashMap::new(),
        )?;
        let mut subst = m.subst.clone();
        let mut lowered = Vec::new();
        if let (Some(recv), Some(recv_param)) = (&receiver, sig.params.first()) {
            let adjusted = self.adjust_receiver(recv.clone(), m.receiver, &recv_param.ty, span)?;
            let _ = self.unify(&recv_param.ty, &adjusted.ty, &mut subst);
            self.consume_value(&adjusted)?;
            lowered.push(adjusted);
        }
        let sig_without_receiver = FnSig {
            generics: sig.generics.clone(),
            params: sig.params.iter().skip(if receiver.is_some() { 1 } else { 0 }).cloned().collect(),
            ret: sig.ret.clone(),
            variadic: false,
            async_inner_ret: sig.async_inner_ret.clone(),
        };
        let mut arg_exprs =
            self.lower_sig_args(&sig_without_receiver, args, &mut subst, expected, span)?;
        lowered.append(&mut arg_exprs);
        if let Some(exp) = expected {
            if !exp.contains_param() && !exp.is_error() {
                let _ = self.unify(&sig.ret, exp, &mut subst);
            }
        }
        self.ensure_generics_resolved(&sig.generics, &subst, span)?;
        let concrete_self = m.self_ty.substitute(&subst);
        self.ensure_type(&concrete_self)?;
        let final_ret = sig.ret.substitute(&subst);
        self.ensure_type(&final_ret)?;
        let extra_lifetimes: Vec<String> = m
            .impl_block
            .generics
            .lifetimes
            .iter()
            .map(|l| l.name.clone())
            .collect();
        let call_origins =
            self.call_result_origins(&m.method, &extra_lifetimes, &lowered, &final_ret)?;
        self.record_call_origins(span, call_origins);
        let generic_arg_tys: Vec<Ty> = sig
            .generics
            .iter()
            .filter(|g| !m.subst.contains_key(*g))
            .map(|g| subst.get(g).cloned().unwrap())
            .collect();
        let mut concrete_match = m.clone();
        concrete_match.self_ty = concrete_self;
        let params_text: Vec<String> = sig_without_receiver
            .params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.ty.substitute(&subst)))
            .collect();
        let signature = Self::fn_signature_text(&m.method.name.name, &params_text, &final_ret);
        let receiver_ty = if receiver.is_some() {
            Some(format!(
                "{}{}",
                match m.receiver {
                    Some(Receiver::Ref) => "&",
                    Some(Receiver::RefMut) => "&mut ",
                    _ => "",
                },
                concrete_match.self_ty
            ))
        } else {
            None
        };
        self.record_hover(
            name_span,
            if receiver.is_some() { "method" } else { "function" },
            signature,
            match &m.trait_path {
                Some(tp) => format!("trait method from `{}` implemented for `{}`", tp, concrete_match.self_ty),
                None => format!("inherent method on `{}`", concrete_match.self_ty),
            },
        );
        let method_module = m.module.clone();
        let method_decl_span = m.method.name.span;
        let method_decl_name = m.method.name.name.clone();
        self.record_target_def(
            name_span,
            &method_module,
            method_decl_span,
            &method_decl_name,
            "method",
        );
        self.record_call(
            span,
            name_span,
            &m.method.name.name,
            params_text,
            &final_ret,
            receiver_ty,
        );
        let c_name = self.method_c_name(&concrete_match, &generic_arg_tys);
        self.instantiate_method(&concrete_match, &subst, c_name.clone())?;
        self.release_temp_loans();
        Ok(TExpr::new(
            TExprKind::Call {
                func: c_name,
                args: lowered,
            },
            final_ret,
            span,
        ))
    }

    fn adjust_receiver(
        &mut self,
        recv: TExpr,
        receiver: Option<Receiver>,
        _expected: &Ty,
        span: Span,
    ) -> Result<TExpr> {
        let receiver = receiver.unwrap_or(Receiver::Value);
        match receiver {
            Receiver::Value => {
                if let Ty::Ref(_, inner) = &recv.ty {
                    let inner = (**inner).clone();
                    Ok(TExpr::new(TExprKind::Deref(Box::new(recv)), inner, span))
                } else {
                    Ok(recv)
                }
            }
            Receiver::Ref | Receiver::RefMut => {
                let required_mut = receiver == Receiver::RefMut;
                if let Ty::Ref(m, _) = &recv.ty {
                    if required_mut && !*m {
                        return self.err("cannot borrow an immutable reference as mutable", span);
                    }
                    return Ok(recv);
                }
                if required_mut && !self.place_is_mutable(&recv) {
                    return self.err("cannot take a mutable borrow of this value", span);
                }
                let recv = self.borrow_temp(recv)?;
                let place = self.ensure_place(recv)?;
                let ty = place.ty.clone();
                if let Some((root, path)) = Self::place_path_from_expr(&place) {
                    if self.lookup_local_by_c(&root).is_some() {
                        self.check_new_loan(&root, &path, required_mut, span)?;
                        self.cur.loans.push(Loan {
                            target: root,
                            path,
                            mutable: required_mut,
                            holder: None,
                        });
                    }
                }
                Ok(TExpr::new(
                    TExprKind::Ref {
                        mutable: required_mut,
                        expr: Box::new(place),
                    },
                    Ty::Ref(required_mut, Box::new(ty)),
                    span,
                ))
            }
        }
    }

    fn lower_builtin_str_arg(&mut self, args: &[CallArg], index: usize) -> Result<TExpr> {
        let arg = self.lower_expr(&args[index].value, Some(&Ty::Str))?;
        self.coerce_expr(arg, &Ty::Str, args[index].value.span)
    }

    fn lower_builtin_usize_arg(&mut self, args: &[CallArg], index: usize) -> Result<TExpr> {
        let arg = self.lower_expr(&args[index].value, Some(&Ty::usize()))?;
        self.coerce_expr(arg, &Ty::usize(), args[index].value.span)
    }

    fn lower_builtin_method(
        &mut self,
        recv: TExpr,
        method: &str,
        args: &[CallArg],
        span: Span,
    ) -> Result<Option<TExpr>> {
        match recv.ty.clone() {
            Ty::Vec(elem) => {
                let elem = *elem;
                match method {
                    "push" => {
                        if args.len() != 1 {
                            return self.err("`push` takes one argument", span);
                        }
                        if !self.place_is_mutable(&recv) {
                            return self.err("cannot push to an immutable Vec", span);
                        }
                        self.check_mutation_allowed(&recv, span)?;
                        let value = self.lower_expr(&args[0].value, Some(&elem))?;
                        let value = self.coerce_expr(value, &elem, args[0].value.span)?;
                        self.consume_value(&value)?;
                        Ok(Some(TExpr::new(
                            TExprKind::VecPush {
                                vec: Box::new(recv),
                                value: Box::new(value),
                                elem,
                            },
                            Ty::Unit,
                            span,
                        )))
                    }
                    "len" => Ok(Some(TExpr::new(
                        TExprKind::VecLen {
                            vec: Box::new(recv),
                            elem,
                        },
                        Ty::usize(),
                        span,
                    ))),
                    "is_empty" => {
                        let len = TExpr::new(
                            TExprKind::VecLen {
                                vec: Box::new(recv),
                                elem,
                            },
                            Ty::usize(),
                            span,
                        );
                        let zero = TExpr::new(TExprKind::Int(0), Ty::usize(), span);
                        Ok(Some(TExpr::new(
                            TExprKind::Binary {
                                op: BinOp::Eq,
                                lhs: Box::new(len),
                                rhs: Box::new(zero),
                            },
                            Ty::Bool,
                            span,
                        )))
                    }
                    "clear" => {
                        if !self.place_is_mutable(&recv) {
                            return self.err("cannot clear an immutable Vec", span);
                        }
                        self.check_mutation_allowed(&recv, span)?;
                        Ok(Some(TExpr::new(
                            TExprKind::Call {
                                func: format!("{}__clear", c_type_name(&Ty::Vec(Box::new(elem.clone())))),
                                args: vec![recv],
                            },
                            Ty::Unit,
                            span,
                        )))
                    }
                    "as_slice" => Ok(Some(TExpr::new(
                        TExprKind::VecAsSlice {
                            vec: Box::new(recv),
                            elem: elem.clone(),
                        },
                        Ty::Slice(Box::new(elem)),
                        span,
                    ))),
                    "pop" => {
                        if !self.place_is_mutable(&recv) {
                            return self.err("cannot pop from an immutable Vec", span);
                        }
                        self.check_mutation_allowed(&recv, span)?;
                        let opt = self.option_of(elem.clone())?;
                        Ok(Some(TExpr::new(
                            TExprKind::VecPop {
                                vec: Box::new(recv),
                                elem,
                            },
                            opt,
                            span,
                        )))
                    }
                    "get" => {
                        if args.len() != 1 {
                            return self.err("`get` takes one argument", span);
                        }
                        if !self.is_copy_ty(&elem) {
                            return self.err(
                                "`Vec::get` returns a copy, which is only allowed for Copy elements; use indexing or `pop`/`remove` for owning elements",
                                span,
                            );
                        }
                        let index = self.lower_expr(&args[0].value, Some(&Ty::usize()))?;
                        let index = self.coerce_expr(index, &Ty::usize(), args[0].value.span)?;
                        let opt = self.option_of(elem.clone())?;
                        Ok(Some(TExpr::new(
                            TExprKind::VecGet {
                                vec: Box::new(recv),
                                index: Box::new(index),
                                elem,
                            },
                            opt,
                            span,
                        )))
                    }
                    "first" | "last" => {
                        if !self.is_copy_ty(&elem) {
                            return self.err(
                                "`Vec::first`/`last` return a copy, which is only allowed for Copy elements; use indexing or `pop`/`remove` for owning elements",
                                span,
                            );
                        }
                        let opt = self.option_of(elem.clone())?;
                        let kind = if method == "first" {
                            TExprKind::VecFirst {
                                vec: Box::new(recv),
                                elem,
                            }
                        } else {
                            TExprKind::VecLast {
                                vec: Box::new(recv),
                                elem,
                            }
                        };
                        Ok(Some(TExpr::new(kind, opt, span)))
                    }
                    "remove" => {
                        if !self.place_is_mutable(&recv) {
                            return self.err("cannot remove from an immutable Vec", span);
                        }
                        self.check_mutation_allowed(&recv, span)?;
                        if args.len() != 1 {
                            return self.err("`remove` takes one argument", span);
                        }
                        let index = self.lower_expr(&args[0].value, Some(&Ty::usize()))?;
                        let index = self.coerce_expr(index, &Ty::usize(), args[0].value.span)?;
                        Ok(Some(TExpr::new(
                            TExprKind::VecRemove {
                                vec: Box::new(recv),
                                index: Box::new(index),
                                elem: elem.clone(),
                            },
                            elem,
                            span,
                        )))
                    }
                    "insert" => {
                        if !self.place_is_mutable(&recv) {
                            return self.err("cannot insert into an immutable Vec", span);
                        }
                        self.check_mutation_allowed(&recv, span)?;
                        if args.len() != 2 {
                            return self.err("`insert` takes two arguments", span);
                        }
                        let index = self.lower_expr(&args[0].value, Some(&Ty::usize()))?;
                        let index = self.coerce_expr(index, &Ty::usize(), args[0].value.span)?;
                        let value = self.lower_expr(&args[1].value, Some(&elem))?;
                        let value = self.coerce_expr(value, &elem, args[1].value.span)?;
                        self.consume_value(&value)?;
                        Ok(Some(TExpr::new(
                            TExprKind::VecInsert {
                                vec: Box::new(recv),
                                index: Box::new(index),
                                value: Box::new(value),
                                elem,
                            },
                            Ty::Unit,
                            span,
                        )))
                    }
                    "truncate" => {
                        if !self.place_is_mutable(&recv) {
                            return self.err("cannot truncate an immutable Vec", span);
                        }
                        self.check_mutation_allowed(&recv, span)?;
                        if args.len() != 1 {
                            return self.err("`truncate` takes one argument", span);
                        }
                        let len = self.lower_expr(&args[0].value, Some(&Ty::usize()))?;
                        let len = self.coerce_expr(len, &Ty::usize(), args[0].value.span)?;
                        Ok(Some(TExpr::new(
                            TExprKind::VecTruncate {
                                vec: Box::new(recv),
                                len: Box::new(len),
                                elem,
                            },
                            Ty::Unit,
                            span,
                        )))
                    }
                    "reserve" => {
                        if !self.place_is_mutable(&recv) {
                            return self.err("cannot reserve on an immutable Vec", span);
                        }
                        self.check_mutation_allowed(&recv, span)?;
                        if args.len() != 1 {
                            return self.err("`reserve` takes one argument", span);
                        }
                        let additional = self.lower_expr(&args[0].value, Some(&Ty::usize()))?;
                        let additional =
                            self.coerce_expr(additional, &Ty::usize(), args[0].value.span)?;
                        Ok(Some(TExpr::new(
                            TExprKind::VecReserve {
                                vec: Box::new(recv),
                                additional: Box::new(additional),
                                elem,
                            },
                            Ty::Unit,
                            span,
                        )))
                    }
                    _ => Ok(None),
                }
            }
            Ty::HashMap(key, value) => {
                let key_ty = *key;
                let value_ty = *value;
                match method {
                    "insert" => {
                        if args.len() != 2 {
                            return self.err("`insert` takes two arguments", span);
                        }
                        if !self.place_is_mutable(&recv) {
                            return self.err("cannot insert into an immutable HashMap", span);
                        }
                        self.check_mutation_allowed(&recv, span)?;
                        let k = self.lower_expr(&args[0].value, Some(&key_ty))?;
                        let k = self.coerce_expr(k, &key_ty, args[0].value.span)?;
                        let v = self.lower_expr(&args[1].value, Some(&value_ty))?;
                        let v = self.coerce_expr(v, &value_ty, args[1].value.span)?;
                        self.consume_value(&k)?;
                        self.consume_value(&v)?;
                        let opt = self.option_of(value_ty.clone())?;
                        Ok(Some(TExpr::new(
                            TExprKind::HashMapInsert {
                                map: Box::new(recv),
                                key: Box::new(k),
                                value: Box::new(v),
                                key_ty,
                                value_ty,
                            },
                            opt,
                            span,
                        )))
                    }
                    "get" => {
                        if args.len() != 1 {
                            return self.err("`get` takes one argument", span);
                        }
                        if !self.is_copy_ty(&value_ty) {
                            return self.err(
                                "`HashMap::get` returns a copy, which is only allowed for Copy values; use `contains_key`, `remove`, or a Copy value type",
                                span,
                            );
                        }
                        let k = self.lower_expr(&args[0].value, Some(&key_ty))?;
                        let k = self.coerce_expr(k, &key_ty, args[0].value.span)?;
                        let k = self.borrow_temp(k)?;
                        let opt = self.option_of(value_ty.clone())?;
                        Ok(Some(TExpr::new(
                            TExprKind::HashMapGet {
                                map: Box::new(recv),
                                key: Box::new(k),
                                key_ty,
                                value_ty,
                            },
                            opt,
                            span,
                        )))
                    }
                    "contains_key" => {
                        if args.len() != 1 {
                            return self.err("`contains_key` takes one argument", span);
                        }
                        let k = self.lower_expr(&args[0].value, Some(&key_ty))?;
                        let k = self.coerce_expr(k, &key_ty, args[0].value.span)?;
                        let k = self.borrow_temp(k)?;
                        Ok(Some(TExpr::new(
                            TExprKind::HashMapContains {
                                map: Box::new(recv),
                                key: Box::new(k),
                                key_ty,
                                value_ty,
                            },
                            Ty::Bool,
                            span,
                        )))
                    }
                    "len" => Ok(Some(TExpr::new(
                        TExprKind::HashMapLen {
                            map: Box::new(recv),
                            key_ty,
                            value_ty,
                        },
                        Ty::usize(),
                        span,
                    ))),
                    "is_empty" => {
                        let len = TExpr::new(
                            TExprKind::HashMapLen {
                                map: Box::new(recv),
                                key_ty,
                                value_ty,
                            },
                            Ty::usize(),
                            span,
                        );
                        let zero = TExpr::new(TExprKind::Int(0), Ty::usize(), span);
                        Ok(Some(TExpr::new(
                            TExprKind::Binary {
                                op: BinOp::Eq,
                                lhs: Box::new(len),
                                rhs: Box::new(zero),
                            },
                            Ty::Bool,
                            span,
                        )))
                    }
                    "remove" => {
                        if args.len() != 1 {
                            return self.err("`remove` takes one argument", span);
                        }
                        if !self.place_is_mutable(&recv) {
                            return self.err("cannot remove from an immutable HashMap", span);
                        }
                        self.check_mutation_allowed(&recv, span)?;
                        let k = self.lower_expr(&args[0].value, Some(&key_ty))?;
                        let k = self.coerce_expr(k, &key_ty, args[0].value.span)?;
                        let k = self.borrow_temp(k)?;
                        let opt = self.option_of(value_ty.clone())?;
                        Ok(Some(TExpr::new(
                            TExprKind::HashMapRemove {
                                map: Box::new(recv),
                                key: Box::new(k),
                                key_ty,
                                value_ty,
                            },
                            opt,
                            span,
                        )))
                    }
                    "clear" => {
                        if !self.place_is_mutable(&recv) {
                            return self.err("cannot clear an immutable HashMap", span);
                        }
                        self.check_mutation_allowed(&recv, span)?;
                        Ok(Some(TExpr::new(
                            TExprKind::HashMapClear {
                                map: Box::new(recv),
                                key_ty,
                                value_ty,
                            },
                            Ty::Unit,
                            span,
                        )))
                    }
                    _ => Ok(None),
                }
            }
            Ty::Array(elem, n) => {
                let elem = *elem;
                match method {
                    "len" => Ok(Some(TExpr::new(
                        TExprKind::Int(n as i128),
                        Ty::usize(),
                        span,
                    ))),
                    "as_slice" => Ok(Some(TExpr::new(
                        TExprKind::ArrayAsSlice {
                            array: Box::new(recv),
                            elem: elem.clone(),
                            len: n,
                        },
                        Ty::Slice(Box::new(elem)),
                        span,
                    ))),
                    _ => Ok(None),
                }
            }
            Ty::Slice(_) => match method {
                "len" => Ok(Some(TExpr::new(
                    TExprKind::SliceLen {
                        slice: Box::new(recv),
                    },
                    Ty::usize(),
                    span,
                ))),
                "is_empty" => {
                    let len = TExpr::new(
                        TExprKind::SliceLen {
                            slice: Box::new(recv),
                        },
                        Ty::usize(),
                        span,
                    );
                    let zero = TExpr::new(TExprKind::Int(0), Ty::usize(), span);
                    Ok(Some(TExpr::new(
                        TExprKind::Binary {
                            op: BinOp::Eq,
                            lhs: Box::new(len),
                            rhs: Box::new(zero),
                        },
                        Ty::Bool,
                        span,
                    )))
                }
                _ => Ok(None),
            },
            Ty::String => match method {
                "len" => Ok(Some(TExpr::new(
                    TExprKind::StringLen {
                        value: Box::new(recv),
                    },
                    Ty::usize(),
                    span,
                ))),
                "is_empty" => {
                    let len = TExpr::new(
                        TExprKind::StringLen { value: Box::new(recv) },
                        Ty::usize(),
                        span,
                    );
                    let zero = TExpr::new(TExprKind::Int(0), Ty::usize(), span);
                    Ok(Some(TExpr::new(
                        TExprKind::Binary {
                            op: BinOp::Eq,
                            lhs: Box::new(len),
                            rhs: Box::new(zero),
                        },
                        Ty::Bool,
                        span,
                    )))
                }
                "as_str" => Ok(Some(TExpr::new(
                    TExprKind::Call {
                        func: "iron_string_as_str".into(),
                        args: vec![recv],
                    },
                    Ty::Str,
                    span,
                ))),
                "push_str" => {
                    if args.len() != 1 {
                        return self.err("`push_str` takes one argument", span);
                    }
                    if !self.place_is_mutable(&recv) {
                        return self.err("cannot mutate an immutable String", span);
                    }
                    self.check_mutation_allowed(&recv, span)?;
                    let v = self.lower_expr(&args[0].value, Some(&Ty::Str))?;
                    let v = self.coerce_expr(v, &Ty::Str, args[0].value.span)?;
                    Ok(Some(TExpr::new(
                        TExprKind::StringPushStr {
                            string: Box::new(recv),
                            value: Box::new(v),
                        },
                        Ty::Unit,
                        span,
                    )))
                }
                "push" => {
                    if args.len() != 1 {
                        return self.err("`push` takes one argument", span);
                    }
                    if !self.place_is_mutable(&recv) {
                        return self.err("cannot mutate an immutable String", span);
                    }
                    self.check_mutation_allowed(&recv, span)?;
                    let v = self.lower_expr(&args[0].value, Some(&Ty::Char))?;
                    let v = self.coerce_expr(v, &Ty::Char, args[0].value.span)?;
                    Ok(Some(TExpr::new(
                        TExprKind::StringPushChar {
                            string: Box::new(recv),
                            value: Box::new(v),
                        },
                        Ty::Unit,
                        span,
                    )))
                }
                "clear" => {
                    if !self.place_is_mutable(&recv) {
                        return self.err("cannot mutate an immutable String", span);
                    }
                    self.check_mutation_allowed(&recv, span)?;
                    Ok(Some(TExpr::new(
                        TExprKind::StringClear {
                            string: Box::new(recv),
                        },
                        Ty::Unit,
                        span,
                    )))
                }
                "starts_with" | "ends_with" | "contains" => {
                    if args.len() != 1 {
                        return self.err("this method takes one argument", span);
                    }
                    let arg = self.lower_expr(&args[0].value, Some(&Ty::Str))?;
                    let arg = self.coerce_expr(arg, &Ty::Str, args[0].value.span)?;
                    let view = self.string_view(recv, span);
                    let func = match method {
                        "starts_with" => "iron_str_starts_with",
                        "ends_with" => "iron_str_ends_with",
                        _ => "iron_str_contains",
                    };
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: func.into(),
                            args: vec![view, arg],
                        },
                        Ty::Bool,
                        span,
                    )))
                }
                "trim" => {
                    let view = self.string_view(recv, span);
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_str_trim".into(),
                            args: vec![view],
                        },
                        Ty::Str,
                        span,
                    )))
                }
                "trim_start" | "trim_end" => {
                    let view = self.string_view(recv, span);
                    let func = if method == "trim_start" {
                        "iron_str_trim_start"
                    } else {
                        "iron_str_trim_end"
                    };
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: func.into(),
                            args: vec![view],
                        },
                        Ty::Str,
                        span,
                    )))
                }
                "find" | "rfind" => {
                    if args.len() != 1 {
                        return self.err(format!("`{}` takes one argument", method), span);
                    }
                    let needle = self.lower_builtin_str_arg(args, 0)?;
                    let view = self.string_view(recv, span);
                    let func = if method == "find" {
                        "iron_str_find"
                    } else {
                        "iron_str_rfind"
                    };
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: func.into(),
                            args: vec![view, needle],
                        },
                        Ty::Int(IntTy::I64),
                        span,
                    )))
                }
                "slice" | "substring" => {
                    if args.len() != 2 {
                        return self.err(format!("`{}` takes two arguments", method), span);
                    }
                    let start = self.lower_builtin_usize_arg(args, 0)?;
                    let end = self.lower_builtin_usize_arg(args, 1)?;
                    let view = self.string_view(recv, span);
                    let (func, ty) = if method == "slice" {
                        ("iron_str_slice", Ty::Str)
                    } else {
                        ("iron_str_substring", Ty::String)
                    };
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: func.into(),
                            args: vec![view, start, end],
                        },
                        ty,
                        span,
                    )))
                }
                "replace" => {
                    if args.len() != 2 {
                        return self.err("`replace` takes two arguments", span);
                    }
                    let from = self.lower_builtin_str_arg(args, 0)?;
                    let to = self.lower_builtin_str_arg(args, 1)?;
                    let view = self.string_view(recv, span);
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_string_replace".into(),
                            args: vec![view, from, to],
                        },
                        Ty::String,
                        span,
                    )))
                }
                "repeat" => {
                    if args.len() != 1 {
                        return self.err("`repeat` takes one argument", span);
                    }
                    let count = self.lower_builtin_usize_arg(args, 0)?;
                    let view = self.string_view(recv, span);
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_string_repeat".into(),
                            args: vec![view, count],
                        },
                        Ty::String,
                        span,
                    )))
                }
                "reverse" => {
                    if !args.is_empty() {
                        return self.err("`reverse` takes no arguments", span);
                    }
                    let view = self.string_view(recv, span);
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_string_reverse".into(),
                            args: vec![view],
                        },
                        Ty::String,
                        span,
                    )))
                }
                "char_len" => {
                    if !args.is_empty() {
                        return self.err("`char_len` takes no arguments", span);
                    }
                    let view = self.string_view(recv, span);
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_str_char_len".into(),
                            args: vec![view],
                        },
                        Ty::usize(),
                        span,
                    )))
                }
                "char_at" => {
                    if args.len() != 1 {
                        return self.err("`char_at` takes one argument", span);
                    }
                    let index = self.lower_builtin_usize_arg(args, 0)?;
                    let view = self.string_view(recv, span);
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_str_char_at".into(),
                            args: vec![view, index],
                        },
                        Ty::Int(IntTy::I64),
                        span,
                    )))
                }
                "byte_at" => {
                    if args.len() != 1 {
                        return self.err("`byte_at` takes one argument", span);
                    }
                    let index = self.lower_builtin_usize_arg(args, 0)?;
                    let view = self.string_view(recv, span);
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_str_byte_at".into(),
                            args: vec![view, index],
                        },
                        Ty::Int(IntTy::U8),
                        span,
                    )))
                }
                "to_uppercase" | "to_lowercase" => {
                    let view = self.string_view(recv, span);
                    let func = if method == "to_uppercase" {
                        "iron_string_uppercase"
                    } else {
                        "iron_string_lowercase"
                    };
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: func.into(),
                            args: vec![view],
                        },
                        Ty::String,
                        span,
                    )))
                }
                "to_string" | "clone" => {
                    // Deep copy: the receiver keeps ownership of its buffer.
                    let view = self.string_view(recv, span);
                    Ok(Some(TExpr::new(
                        TExprKind::StringFrom { value: Box::new(view) },
                        Ty::String,
                        span,
                    )))
                }
                _ => Ok(None),
            },
            Ty::Str => match method {
                "len" => Ok(Some(TExpr::new(
                    TExprKind::Call {
                        func: "iron_str_len".into(),
                        args: vec![recv],
                    },
                    Ty::usize(),
                    span,
                ))),
                "is_empty" => {
                    let len = TExpr::new(
                        TExprKind::Call {
                            func: "iron_str_len".into(),
                            args: vec![recv],
                        },
                        Ty::usize(),
                        span,
                    );
                    let zero = TExpr::new(TExprKind::Int(0), Ty::usize(), span);
                    Ok(Some(TExpr::new(
                        TExprKind::Binary {
                            op: BinOp::Eq,
                            lhs: Box::new(len),
                            rhs: Box::new(zero),
                        },
                        Ty::Bool,
                        span,
                    )))
                }
                "to_string" => Ok(Some(TExpr::new(
                    TExprKind::StringFrom { value: Box::new(recv) },
                    Ty::String,
                    span,
                ))),
                "starts_with" | "ends_with" | "contains" => {
                    if args.len() != 1 {
                        return self.err("this method takes one argument", span);
                    }
                    let arg = self.lower_expr(&args[0].value, Some(&Ty::Str))?;
                    let arg = self.coerce_expr(arg, &Ty::Str, args[0].value.span)?;
                    let func = match method {
                        "starts_with" => "iron_str_starts_with",
                        "ends_with" => "iron_str_ends_with",
                        _ => "iron_str_contains",
                    };
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: func.into(),
                            args: vec![recv, arg],
                        },
                        Ty::Bool,
                        span,
                    )))
                }
                "trim" => Ok(Some(TExpr::new(
                    TExprKind::Call {
                        func: "iron_str_trim".into(),
                        args: vec![recv],
                    },
                    Ty::Str,
                    span,
                ))),
                "trim_start" | "trim_end" => {
                    let func = if method == "trim_start" {
                        "iron_str_trim_start"
                    } else {
                        "iron_str_trim_end"
                    };
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: func.into(),
                            args: vec![recv],
                        },
                        Ty::Str,
                        span,
                    )))
                }
                "find" | "rfind" => {
                    if args.len() != 1 {
                        return self.err(format!("`{}` takes one argument", method), span);
                    }
                    let needle = self.lower_builtin_str_arg(args, 0)?;
                    let func = if method == "find" {
                        "iron_str_find"
                    } else {
                        "iron_str_rfind"
                    };
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: func.into(),
                            args: vec![recv, needle],
                        },
                        Ty::Int(IntTy::I64),
                        span,
                    )))
                }
                "slice" | "substring" => {
                    if args.len() != 2 {
                        return self.err(format!("`{}` takes two arguments", method), span);
                    }
                    let start = self.lower_builtin_usize_arg(args, 0)?;
                    let end = self.lower_builtin_usize_arg(args, 1)?;
                    let (func, ty) = if method == "slice" {
                        ("iron_str_slice", Ty::Str)
                    } else {
                        ("iron_str_substring", Ty::String)
                    };
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: func.into(),
                            args: vec![recv, start, end],
                        },
                        ty,
                        span,
                    )))
                }
                "replace" => {
                    if args.len() != 2 {
                        return self.err("`replace` takes two arguments", span);
                    }
                    let from = self.lower_builtin_str_arg(args, 0)?;
                    let to = self.lower_builtin_str_arg(args, 1)?;
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_string_replace".into(),
                            args: vec![recv, from, to],
                        },
                        Ty::String,
                        span,
                    )))
                }
                "repeat" => {
                    if args.len() != 1 {
                        return self.err("`repeat` takes one argument", span);
                    }
                    let count = self.lower_builtin_usize_arg(args, 0)?;
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_string_repeat".into(),
                            args: vec![recv, count],
                        },
                        Ty::String,
                        span,
                    )))
                }
                "reverse" => {
                    if !args.is_empty() {
                        return self.err("`reverse` takes no arguments", span);
                    }
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_string_reverse".into(),
                            args: vec![recv],
                        },
                        Ty::String,
                        span,
                    )))
                }
                "char_len" => {
                    if !args.is_empty() {
                        return self.err("`char_len` takes no arguments", span);
                    }
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_str_char_len".into(),
                            args: vec![recv],
                        },
                        Ty::usize(),
                        span,
                    )))
                }
                "char_at" => {
                    if args.len() != 1 {
                        return self.err("`char_at` takes one argument", span);
                    }
                    let index = self.lower_builtin_usize_arg(args, 0)?;
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_str_char_at".into(),
                            args: vec![recv, index],
                        },
                        Ty::Int(IntTy::I64),
                        span,
                    )))
                }
                "byte_at" => {
                    if args.len() != 1 {
                        return self.err("`byte_at` takes one argument", span);
                    }
                    let index = self.lower_builtin_usize_arg(args, 0)?;
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: "iron_str_byte_at".into(),
                            args: vec![recv, index],
                        },
                        Ty::Int(IntTy::U8),
                        span,
                    )))
                }
                "to_uppercase" | "to_lowercase" => {
                    let func = if method == "to_uppercase" {
                        "iron_string_uppercase"
                    } else {
                        "iron_string_lowercase"
                    };
                    Ok(Some(TExpr::new(
                        TExprKind::Call {
                            func: func.into(),
                            args: vec![recv],
                        },
                        Ty::String,
                        span,
                    )))
                }
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    fn lower_sig_args(
        &mut self,
        sig: &FnSig,
        args: &[CallArg],
        subst: &mut HashMap<String, Ty>,
        expected_ret: Option<&Ty>,
        span: Span,
    ) -> Result<Vec<TExpr>> {
        let params = sig.params.clone();
        // Positional and named argument mapping.
        let mut slots: Vec<Option<&CallArg>> = vec![None; params.len()];
        let mut extra: Vec<&CallArg> = Vec::new();
        let mut positional = 0usize;
        for arg in args {
            if let Some(name) = &arg.name {
                let idx = params
                    .iter()
                    .position(|p| p.name == name.name)
                    .ok_or_else(|| {
                        Diagnostic::error(
                            format!("no parameter named `{}`", name.name),
                            name.span,
                        )
                    })?;
                if slots[idx].is_some() {
                    return self.err(format!("argument `{}` given twice", name.name), name.span);
                }
                slots[idx] = Some(arg);
            } else {
                while positional < slots.len() && slots[positional].is_some() {
                    positional += 1;
                }
                if positional >= slots.len() {
                    if sig.variadic {
                        extra.push(arg);
                        continue;
                    }
                    return self.err("too many arguments", arg.value.span);
                }
                slots[positional] = Some(arg);
                positional += 1;
            }
        }
        let mut out = Vec::new();
        for (i, slot) in slots.iter().enumerate() {
            let param = &params[i];
            match slot {
                Some(arg) => {
                    let param_ty = param.ty.substitute(subst);
                    let expected = if !param_ty.contains_param() {
                        Some(param_ty.clone())
                    } else {
                        None
                    };
                    let mut e = self.lower_expr(&arg.value, expected.as_ref())?;
                    if param_ty == Ty::Str && e.ty == Ty::String {
                        e = self.borrow_temp(e)?;
                        e = TExpr::new(
                            TExprKind::Call {
                                func: "iron_string_as_str".into(),
                                args: vec![e],
                            },
                            Ty::Str,
                            arg.value.span,
                        );
                    }
                    if let Err(msg) = self.unify(&param.ty, &e.ty, subst) {
                        match self.coerce_expr(e.clone(), &param_ty, arg.value.span) {
                            Ok(coerced) => {
                                self.unify(&param.ty, &coerced.ty, subst).map_err(|m| {
                                    Diagnostic::error(
                                        format!("argument `{}`: {}", param.name, m),
                                        arg.value.span,
                                    )
                                })?;
                                e = coerced;
                            }
                            Err(_) => {
                                return self.err(
                                    format!("argument `{}`: {}", param.name, msg),
                                    arg.value.span,
                                )
                            }
                        }
                    }
                    self.consume_value(&e)?;
                    out.push(e);
                }
                None => match &param.default {
                    Some(default) => {
                        let expected = Some(param.ty.substitute(subst));
                        let e = self.lower_expr(default, expected.as_ref())?;
                        self.consume_value(&e)?;
                        out.push(e);
                    }
                    None => {
                        return self.err(
                            format!("missing argument `{}`", param.name),
                            span,
                        )
                    }
                },
            }
        }
        for arg in extra {
            if arg.name.is_some() {
                return self.err(
                    "named arguments cannot be passed to variadic parameters",
                    arg.value.span,
                );
            }
            let e = self.lower_expr(&arg.value, None)?;
            if !self.is_copy_ty(&e.ty) {
                return self.err(
                    "variadic arguments must be Copy scalar or pointer values; pass `c\"...\"` for C strings and borrow owning values explicitly",
                    arg.value.span,
                );
            }
            out.push(e);
        }
        let _ = expected_ret;
        Ok(out)
    }

    fn coerce_expr(&mut self, e: TExpr, expected: &Ty, span: Span) -> Result<TExpr> {
        if &e.ty == expected || e.ty.is_never() || expected.is_error() || e.ty.is_error() {
            return Ok(e);
        }
        if expected == &Ty::Str && e.ty == Ty::String {
            let e = self.borrow_temp(e)?;
            return Ok(TExpr::new(
                TExprKind::Call {
                    func: "iron_string_as_str".into(),
                    args: vec![e],
                },
                Ty::Str,
                span,
            ));
        }
        if expected == &Ty::Any && e.ty != Ty::Any {
            let supported = matches!(
                e.ty,
                Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Char | Ty::Str | Ty::String
            );
            if supported {
                // `any` takes ownership of an owned payload; the source local
                // is reset after the enclosing statement.
                self.consume_value(&e)?;
                return Ok(TExpr::new(
                    TExprKind::MakeAny {
                        value: Box::new(e),
                    },
                    Ty::Any,
                    span,
                ));
            }
        }
        if let Ty::Dyn(target_trait) = expected {
            let found = e.ty.clone();
            match &found {
                Ty::Dyn(t) if t == target_trait => return Ok(e),
                Ty::Ref(m, inner) => {
                    let concrete = (**inner).clone();
                    let source_mutable = *m;
                    if !self.type_implements(&concrete, target_trait) {
                        return Err(Diagnostic::error(
                            format!("`{}` does not implement `{}`", concrete, target_trait),
                            span,
                        ));
                    }
                    let methods =
                        self.dyn_vtable_methods(&concrete, target_trait, source_mutable, span)?;
                    return Ok(TExpr::new(
                        TExprKind::MakeDyn {
                            value: Box::new(e),
                            concrete,
                            trait_path: target_trait.clone(),
                            methods,
                        },
                        expected.clone(),
                        span,
                    ));
                }
                _ => {}
            }
        }
        if let Ty::Slice(elem) = expected {
            let found = e.ty.clone();
            match &found {
                Ty::Vec(inner) if inner == elem => {
                    return Ok(TExpr::new(
                        TExprKind::VecAsSlice {
                            vec: Box::new(e),
                            elem: (**elem).clone(),
                        },
                        expected.clone(),
                        span,
                    ));
                }
                Ty::Array(inner, n) if inner == elem => {
                    return Ok(TExpr::new(
                        TExprKind::ArrayAsSlice {
                            array: Box::new(e),
                            elem: (**elem).clone(),
                            len: *n,
                        },
                        expected.clone(),
                        span,
                    ));
                }
                Ty::Ref(_, inner) => {
                    if let Ty::Vec(v) = &**inner {
                        if v == elem {
                            let deref = TExpr::new(
                                TExprKind::Deref(Box::new(e)),
                                Ty::Vec(v.clone()),
                                span,
                            );
                            return Ok(TExpr::new(
                                TExprKind::VecAsSlice {
                                    vec: Box::new(deref),
                                    elem: (**elem).clone(),
                                },
                                expected.clone(),
                                span,
                            ));
                        }
                    }
                    if let Ty::Array(a, n) = &**inner {
                        if a == elem {
                            let len = *n;
                            let deref = TExpr::new(
                                TExprKind::Deref(Box::new(e)),
                                Ty::Array(a.clone(), len),
                                span,
                            );
                            return Ok(TExpr::new(
                                TExprKind::ArrayAsSlice {
                                    array: Box::new(deref),
                                    elem: (**elem).clone(),
                                    len,
                                },
                                expected.clone(),
                                span,
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        if let Ty::Ref(m1, i1) = expected {
            if let Ty::Ref(m2, i2) = &e.ty {
                if i1 == i2 && (m1 == m2 || !*m1) {
                    return Ok(e);
                }
            }
        }
        if let Ty::RawPtr(m1, i1) = expected {
            if let Ty::RawPtr(m2, i2) = &e.ty {
                let inner_ok = i1 == i2 || **i1 == Ty::Unit || **i2 == Ty::Unit;
                if inner_ok && (m1 == m2 || !*m1) {
                    return Ok(e);
                }
            }
        }
        if e.ty.is_numeric() && expected.is_numeric() {
            let allowed = match (&e.ty, expected) {
                (Ty::Int(a), Ty::Int(b)) => a.rank() <= b.rank(),
                (Ty::Float(_), Ty::Float(_)) => true,
                (Ty::Int(_), Ty::Float(_)) => true,
                _ => false,
            };
            if allowed {
                return self.cast_expr(e, expected, span);
            }
        }
        Err(Diagnostic::error(
            format!("expected `{}`, found `{}`", expected, e.ty),
            span,
        ))
    }

    fn expect_ty(&self, found: &Ty, expected: &Ty, span: Span) -> Result<()> {
        if found == expected || found.is_never() || found.is_error() {
            Ok(())
        } else {
            Err(Diagnostic::error(
                format!("expected `{}`, found `{}`", expected, found),
                span,
            ))
        }
    }

    // -----------------------------------------------------------------
    // Macros
    // -----------------------------------------------------------------

    fn lower_macro(
        &mut self,
        path: &Path,
        args: &[Expr],
        tokens: &[MacroTree],
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        // User-defined macros live in module scopes and may be imported or
        // qualified with a module path. Built-ins are the fallback for plain
        // single-segment names (`println!`, `vec!`, ...).
        let module = self.cur.module.clone();
        match self.resolve_decl_path(&module, path) {
            Ok(Decl::Macro(macro_path)) => {
                let base = self
                    .macro_bases
                    .get(&macro_path)
                    .cloned()
                    .ok_or_else(|| Diagnostic::error("unknown macro", span))?;
                let sig = match &base.kind {
                    MacroKind::Params { params, .. } => format!(
                        "macro {}!({})",
                        base.name,
                        params
                            .iter()
                            .map(|p| p.name.clone())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    MacroKind::Rules(_) => format!("macro_rules! {} {{ ... }}", base.name),
                };
                let detail = if base.module.is_empty() {
                    "user-defined macro in `crate`".to_string()
                } else {
                    format!("user-defined macro in `{}`", base.module.join("::"))
                };
                self.record_hover(path_span(path), "macro", sig, detail);
                return match &base.kind {
                    MacroKind::Params { .. } => {
                        self.expand_macro(&macro_path, args, expected, span)
                    }
                    MacroKind::Rules(_) => {
                        self.expand_macro_rules(&macro_path, tokens, expected, span)
                    }
                };
            }
            Ok(_) => {
                return self.err(format!("`{}` is not a macro", path.display()), span);
            }
            Err(_) => {}
        }
        if path.leading_colons || path.segments.len() != 1 {
            return self.err(format!("unknown macro `{}!`", path.display()), span);
        }
        let name = path.last().map(|s| s.name.as_str()).unwrap_or("");
        if !is_builtin_macro(name) {
            return self.err(format!("unknown macro `{}!`", name), span);
        }
        self.record_hover(
            path_span(path),
            "macro",
            format!("macro {}!(..)", name),
            "built-in macro",
        );
        match name {
            "println" | "print" | "eprintln" | "eprint" | "format" => {
                self.lower_format_macro(name, args, span)
            }
            "vec" => self.lower_vec_macro(args, expected, span),
            "panic" => {
                if args.is_empty() {
                    return Ok(TExpr::new(
                        TExprKind::Call {
                            func: "iron_panic".into(),
                            args: vec![TExpr::new(TExprKind::Str("panic".into()), Ty::Str, span)],
                        },
                        Ty::Never,
                        span,
                    ));
                }
                let formatted = self.lower_format_macro("format", args, span)?;
                let msg = match formatted.ty {
                    Ty::Str => formatted,
                    Ty::String => TExpr::new(
                        TExprKind::Call {
                            func: "iron_string_as_str".into(),
                            args: vec![formatted],
                        },
                        Ty::Str,
                        span,
                    ),
                    _ => return self.err("`panic!` requires a string message", span),
                };
                Ok(TExpr::new(
                    TExprKind::Call {
                        func: "iron_panic".into(),
                        args: vec![msg],
                    },
                    Ty::Never,
                    span,
                ))
            }
            "assert" => {
                let Some(cond) = args.first() else {
                    return self.err("`assert!` requires a condition", span);
                };
                let c = self.lower_expr(cond, Some(&Ty::Bool))?;
                self.expect_ty(&c.ty, &Ty::Bool, cond.span)?;
                self.emit_failure_if(true, c, "assertion failed", span)?;
                Ok(TExpr::new(TExprKind::Unit, Ty::Unit, span))
            }
            "assert_eq" | "assert_ne" => {
                if args.len() != 2 {
                    return self.err(format!("`{}!` requires two arguments", name), span);
                }
                let mut l = self.lower_expr(&args[0], None)?;
                let mut r = self.lower_expr(&args[1], Some(&l.ty))?;
                if l.ty == Ty::String {
                    l = self.borrow_temp(l)?;
                }
                if r.ty == Ty::String {
                    r = self.borrow_temp(r)?;
                }
                let eq = if is_string_like(&l.ty) && is_string_like(&r.ty) {
                    self.string_compare_call(BinOp::Eq, l, r, span)?
                } else {
                    self.expect_ty(&r.ty, &l.ty, args[1].span)?;
                    TExpr::new(
                        TExprKind::Binary {
                            op: BinOp::Eq,
                            lhs: Box::new(l),
                            rhs: Box::new(r),
                        },
                        Ty::Bool,
                        span,
                    )
                };
                let cond = if name == "assert_eq" {
                    eq
                } else {
                    TExpr::new(
                        TExprKind::Unary {
                            op: UnOp::Not,
                            expr: Box::new(eq),
                        },
                        Ty::Bool,
                        span,
                    )
                };
                self.emit_failure_if(true, cond, "assertion failed", span)?;
                Ok(TExpr::new(TExprKind::Unit, Ty::Unit, span))
            }
            other => self.err(format!("unknown macro `{}!`", other), span),
        }
    }

    fn expand_macro(
        &mut self,
        macro_path: &str,
        args: &[Expr],
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let base = self
            .macro_bases
            .get(macro_path)
            .cloned()
            .ok_or_else(|| Diagnostic::error("unknown macro", span))?;
        let MacroKind::Params { params, body } = &base.kind else {
            return self.err(
                format!("macro `{}` uses token-tree rules", base.name),
                span,
            );
        };
        if args.len() != params.len() {
            return self.err(
                format!(
                    "macro `{}!` expects {} argument{}, found {}",
                    base.name,
                    params.len(),
                    if params.len() == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            );
        }
        if self.macro_stack.iter().any(|p| p == macro_path) {
            return self.err(
                format!("recursive macro expansion of `{}!`", base.name),
                span,
            );
        }
        if self.macro_stack.len() >= MAX_MACRO_DEPTH {
            return self.err(
                format!(
                    "macro expansion is nested too deeply while expanding `{}!`",
                    base.name
                ),
                span,
            );
        }
        let caller_module = self.cur.module.clone();
        let semantic_module = self
            .cur
            .semantic_module
            .clone()
            .unwrap_or_else(|| caller_module.clone());
        let mut frame_args: HashMap<String, Expr> = HashMap::new();
        let mut env: HashMap<String, Expr> = HashMap::new();
        for (param, arg) in params.iter().zip(args.iter()) {
            self.macro_arg_seq += 1;
            let placeholder = format!("__iron_macro_arg_{}", self.macro_arg_seq);
            frame_args.insert(placeholder.clone(), arg.clone());
            let path = Path {
                leading_colons: false,
                segments: vec![Ident::new(placeholder, span)],
            };
            env.insert(
                param.name.clone(),
                Expr {
                    kind: ExprKind::Path(path),
                    span,
                },
            );
        }
        // Rewrite the body so parameter references become placeholder paths
        // and body-originated nodes are re-spanned to the invocation. Argument
        // expressions stay untouched until a placeholder is lowered in the
        // caller's module context.
        let expanded = macro_subst_block(body, &env, span);
        let scope_floor = self.cur.scopes.len();
        self.push_scope_span(span);
        self.macro_args.push(MacroArgFrame {
            caller_module: caller_module.clone(),
            args: frame_args,
            scope_floor,
        });
        let prev_module = std::mem::replace(&mut self.cur.module, base.module.clone());
        let prev_semantic =
            std::mem::replace(&mut self.cur.semantic_module, Some(semantic_module));
        self.macro_stack.push(macro_path.to_string());
        let result = self.lower_block(&expanded, expected);
        self.macro_stack.pop();
        self.cur.module = prev_module;
        self.cur.semantic_module = prev_semantic;
        self.macro_args.pop();
        self.pop_scope();
        let TBlock { stmts, tail } = result?;
        for stmt in stmts {
            self.emit(stmt);
        }
        Ok(match tail {
            Some(t) => *t,
            None => TExpr::new(TExprKind::Unit, Ty::Unit, span),
        })
    }

    fn expand_macro_rules(
        &mut self,
        macro_path: &str,
        tokens: &[MacroTree],
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let base = self
            .macro_bases
            .get(macro_path)
            .cloned()
            .ok_or_else(|| Diagnostic::error("unknown macro", span))?;
        let MacroKind::Rules(rules) = &base.kind else {
            return self.err(format!("macro `{}` is not a macro_rules macro", base.name), span);
        };
        if self.macro_stack.iter().any(|p| p == macro_path) {
            return self.err(
                format!("recursive macro expansion of `{}!`", base.name),
                span,
            );
        }
        if self.macro_stack.len() >= MAX_MACRO_DEPTH {
            return self.err(
                format!(
                    "macro expansion is nested too deeply while expanding `{}!`",
                    base.name
                ),
                span,
            );
        }
        let mut expanded_expr: Option<Expr> = None;
        for rule in rules {
            if let Some(binds) = macro_match_rule(&rule.pattern, tokens) {
                let template = macro_expand_template(&rule.template, &binds, &[], rule.span)?;
                let mut out_tokens = Vec::new();
                macro_tree_to_tokens(&template, &mut out_tokens);
                out_tokens.push(Token::new(TokenKind::Eof, span));
                expanded_expr = Some(crate::parser::parse_expr_tokens(out_tokens)?);
                break;
            }
        }
        let Some(expr) = expanded_expr else {
            return self.err(
                format!("no rule in `{}!` matched this invocation", base.name),
                span,
            );
        };
        self.macro_stack.push(macro_path.to_string());
        let result = self.lower_expr(&expr, expected);
        self.macro_stack.pop();
        result
    }

    fn emit_failure_if(
        &mut self,
        negate: bool,
        cond: TExpr,
        message: &str,
        span: Span,
    ) -> Result<()> {
        let check = if negate {
            TExpr::new(
                TExprKind::Unary {
                    op: UnOp::Not,
                    expr: Box::new(cond),
                },
                Ty::Bool,
                span,
            )
        } else {
            cond
        };
        let panic = TExpr::new(
            TExprKind::Call {
                func: "iron_panic".into(),
                args: vec![TExpr::new(
                    TExprKind::Str(message.to_string()),
                    Ty::Str,
                    span,
                )],
            },
            Ty::Never,
            span,
        );
        self.emit(TStmt::If {
            cond: check,
            then_branch: TBlock {
                stmts: vec![TStmt::Expr(panic)],
                tail: None,
            },
            else_branch: None,
        });
        Ok(())
    }

    fn lower_vec_macro(
        &mut self,
        args: &[Expr],
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        // Determine the element type up front when possible.
        let mut pre_lowered: Option<TExpr> = None;
        let (elem, start) = match expected {
            Some(Ty::Vec(e)) => ((**e).clone(), 0),
            _ => match args.first() {
                Some(first) => {
                    let e = self.lower_expr(first, None)?;
                    let ty = e.ty.clone();
                    pre_lowered = Some(e);
                    (ty, 1)
                }
                None => {
                    return self.err(
                        "cannot infer the element type of an empty `vec![]`; add a type annotation",
                        span,
                    )
                }
            },
        };
        let vec_ty = Ty::Vec(Box::new(elem.clone()));
        let name = self.declare_local("_vec", vec_ty.clone(), true, span);
        self.emit(TStmt::Let {
            name: name.clone(),
            ty: vec_ty.clone(),
            init: Some(TExpr::new(
                TExprKind::VecNew { elem: elem.clone() },
                vec_ty.clone(),
                span,
            )),
            owned: true,
        });
        let mut elements: Vec<(TExpr, Span)> = Vec::new();
        if let Some(e) = pre_lowered {
            let e = self.coerce_expr(e, &elem, args[0].span)?;
            elements.push((e, args[0].span));
        }
        for arg in &args[start..] {
            let v = self.lower_expr(arg, Some(&elem))?;
            let v = self.coerce_expr(v, &elem, arg.span)?;
            elements.push((v, arg.span));
        }
        for (v, _) in elements {
            // The vector takes ownership of each element.
            self.consume_value(&v)?;
            self.emit(TStmt::Expr(TExpr::new(
                TExprKind::VecPush {
                    vec: Box::new(TExpr::new(
                        TExprKind::Var(name.clone()),
                        vec_ty.clone(),
                        span,
                    )),
                    value: Box::new(v),
                    elem: elem.clone(),
                },
                Ty::Unit,
                span,
            )));
        }
        Ok(TExpr::new(TExprKind::Var(name), vec_ty, span))
    }

    fn lower_format_macro(
        &mut self,
        name: &str,
        args: &[Expr],
        span: Span,
    ) -> Result<TExpr> {
        let (fmt_text, value_args) = match args.first() {
            Some(Expr {
                kind: ExprKind::Str(s),
                ..
            }) => (s.clone(), &args[1..]),
            Some(other) => {
                return self.err(
                    "format string must be a string literal",
                    other.span,
                )
            }
            None => (String::new(), &args[0..0]),
        };
        let raw = parse_format_string(&fmt_text, span)?;
        let placeholder_count = raw
            .iter()
            .filter(|p| matches!(p, RawFormatItem::Arg { .. }))
            .count();
        if placeholder_count != value_args.len() {
            return self.err(
                format!(
                    "format string has {} placeholders but {} arguments were supplied",
                    placeholder_count,
                    value_args.len()
                ),
                span,
            );
        }
        let mut pieces = Vec::new();
        let mut lowered_args = Vec::new();
        let mut arg_index = 0;
        for item in raw {
            match item {
                RawFormatItem::Text(t) => pieces.push(FormatPiece::Text(t)),
                RawFormatItem::Arg { debug } => {
                    let mut e = self.lower_expr(&value_args[arg_index], None)?;
                    if !is_formattable(&e.ty, debug) {
                        return self.err(
                            format!("`{}` cannot be formatted", e.ty),
                            value_args[arg_index].span,
                        );
                    }
                    // Formatting only borrows its arguments. If an argument is
                    // an owned temporary, keep it in a droppable local so it is
                    // released at scope exit.
                    e = self.borrow_temp(e)?;
                    pieces.push(FormatPiece::Arg {
                        index: arg_index,
                        debug,
                    });
                    lowered_args.push(e);
                    arg_index += 1;
                }
            }
        }
        let kind = if name == "format" {
            TExprKind::Format {
                pieces,
                args: lowered_args,
            }
        } else {
            TExprKind::Print {
                pieces,
                args: lowered_args,
                newline: name == "println" || name == "eprintln",
                stderr: name.starts_with('e'),
            }
        };
        let ty = if name == "format" {
            Ty::String
        } else {
            Ty::Unit
        };
        Ok(TExpr::new(kind, ty, span))
    }

    // -----------------------------------------------------------------
    // Enums, matching and error propagation
    // -----------------------------------------------------------------

    fn lower_enum_variant(
        &mut self,
        enum_path: &str,
        variant_name: &str,
        args: &[CallArg],
        named_fields: Option<&[(Ident, Expr)]>,
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let base = self
            .enum_bases
            .get(enum_path)
            .cloned()
            .ok_or_else(|| Diagnostic::error(format!("unknown enum `{}`", enum_path), span))?;
        let placeholder_args: Vec<Ty> = base
            .generics
            .iter()
            .map(|g| Ty::Param(g.clone()))
            .collect();
        let generic_ty = self.instantiate_enum(enum_path, placeholder_args)?;
        let key = generic_ty.adt_key_of().unwrap();
        let def = self
            .enum_defs
            .get(&key)
            .cloned()
            .ok_or_else(|| Diagnostic::error("unknown enum definition", span))?;
        let variant_idx = def
            .variants
            .iter()
            .position(|v| v.name == variant_name)
            .ok_or_else(|| {
                Diagnostic::error(
                    format!("enum `{}` has no variant `{}`", base.name, variant_name),
                    span,
                )
            })?;
        let fields = def.variants[variant_idx].fields.clone();
        let mut subst: HashMap<String, Ty> = HashMap::new();
        if let Some(exp) = expected {
            if let Ty::Adt { base: b, .. } = exp {
                if b == enum_path {
                    let _ = self.unify(&generic_ty, exp, &mut subst);
                }
            }
        }
        let mut lowered: Vec<Option<TExpr>> = vec![None; fields.len()];
        match named_fields {
            Some(named) => {
                if fields.iter().any(|(n, _)| n.is_none()) {
                    return self.err("this enum variant does not have named fields", span);
                }
                let variant_field_spans = def.variants[variant_idx].field_spans.clone();
                for (name, expr) in named {
                    let idx = fields
                        .iter()
                        .position(|(n, _)| n.as_deref() == Some(name.name.as_str()))
                        .ok_or_else(|| {
                            Diagnostic::error(
                                format!("variant `{}` has no field `{}`", variant_name, name.name),
                                name.span,
                            )
                        })?;
                    if lowered[idx].is_some() {
                        return self.err(format!("field `{}` given twice", name.name), name.span);
                    }
                    let fspan = variant_field_spans
                        .get(idx)
                        .copied()
                        .flatten()
                        .unwrap_or_default();
                    self.record_target_def(
                        name.span,
                        &base.module,
                        fspan,
                        &name.name,
                        "field",
                    );
                    let fty = fields[idx].1.substitute(&subst);
                    let expected_field = if fty.contains_param() {
                        None
                    } else {
                        Some(fty.clone())
                    };
                    let mut e = self.lower_expr(expr, expected_field.as_ref())?;
                    if let Err(m) = self.unify(&fields[idx].1, &e.ty, &mut subst) {
                        match self.coerce_expr(e.clone(), &fty, expr.span) {
                            Ok(coerced) => {
                                let _ = self.unify(&fields[idx].1, &coerced.ty, &mut subst);
                                e = coerced;
                            }
                            Err(_) => {
                                return self.err(format!("field `{}`: {}", name.name, m), expr.span)
                            }
                        }
                    }
                    self.consume_value(&e)?;
                    lowered[idx] = Some(e);
                }
                if lowered.iter().any(|f| f.is_none()) {
                    return self.err("missing fields in enum variant", span);
                }
            }
            None => {
                if args.len() != fields.len() {
                    return self.err(
                        format!(
                            "variant `{}` expects {} fields, found {}",
                            variant_name,
                            fields.len(),
                            args.len()
                        ),
                        span,
                    );
                }
                for (i, arg) in args.iter().enumerate() {
                    if arg.name.is_some() {
                        return self.err(
                            "named arguments are not supported for tuple variants",
                            arg.value.span,
                        );
                    }
                    let fty = fields[i].1.substitute(&subst);
                    let expected_field = if fty.contains_param() {
                        None
                    } else {
                        Some(fty.clone())
                    };
                    let mut e = self.lower_expr(&arg.value, expected_field.as_ref())?;
                    if let Err(m) = self.unify(&fields[i].1, &e.ty, &mut subst) {
                        match self.coerce_expr(e.clone(), &fty, arg.value.span) {
                            Ok(coerced) => {
                                let _ = self.unify(&fields[i].1, &coerced.ty, &mut subst);
                                e = coerced;
                            }
                            Err(_) => {
                                return self.err(format!("argument {}: {}", i + 1, m), arg.value.span)
                            }
                        }
                    }
                    self.consume_value(&e)?;
                    lowered[i] = Some(e);
                }
            }
        }
        self.ensure_generics_resolved(&base.generics, &subst, span)?;
        let concrete = generic_ty.substitute(&subst);
        self.ensure_type(&concrete)?;
        let concrete_key = concrete.adt_key_of().unwrap();
        let fields_out: Vec<TExpr> = lowered.into_iter().map(|f| f.unwrap()).collect();
        Ok(TExpr::new(
            TExprKind::EnumLit {
                enum_name: concrete_key,
                variant: variant_idx,
                fields: fields_out,
            },
            concrete,
            span,
        ))
    }

    fn lower_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        expected: Option<&Ty>,
        span: Span,
    ) -> Result<TExpr> {
        let scrut = self.lower_expr(scrutinee, None)?;
        let was_ref = matches!(scrut.ty, Ty::Ref(..));
        let scrutinee_ref_origins = if was_ref {
            self.expr_origins(&scrut)
        } else {
            Vec::new()
        };
        let (scrut, match_ty) = match scrut.ty.clone() {
            Ty::Ref(_, inner) => (
                TExpr::new(TExprKind::Deref(Box::new(scrut)), (*inner).clone(), span),
                *inner,
            ),
            t => (scrut, t),
        };
        if !was_ref {
            self.consume_value(&scrut)?;
        }
        let base_arm_scopes = self.snapshot_scopes();
        let base_arm_loans = self.cur.loans.clone();
        let mut arm_scopes_list: Vec<Vec<HashMap<String, LocalVar>>> = Vec::new();
        let mut result_ty: Option<Ty> = expected.filter(|t| !t.is_unit()).cloned();
        let mut t_arms = Vec::new();
        for arm in arms {
            self.restore_scopes(base_arm_scopes.clone());
            self.cur.loans = base_arm_loans.clone();
            self.push_scope_span(arm.body.span);
            let mut bindings = Vec::new();
            let pat = if arm.pats.len() == 1 {
                self.check_pattern(&arm.pats[0], &match_ty, true, was_ref, &mut bindings)?
            } else {
                let mut alts = Vec::new();
                for p in &arm.pats {
                    alts.push(self.check_pattern(p, &match_ty, false, was_ref, &mut bindings)?);
                }
                TPat::Or(alts)
            };
            if was_ref && !scrutinee_ref_origins.is_empty() {
                for (c_name, bty) in &bindings {
                    if self.ty_contains_ref(bty) {
                        self.set_local_origins(c_name, scrutinee_ref_origins.clone());
                    }
                }
            }
            let outer_pending = std::mem::take(&mut self.cur.pending_moves);
            let (guard, guard_stmts) = match &arm.guard {
                Some(g) => {
                    let e = self.lower_expr(g, Some(&Ty::Bool))?;
                    self.expect_ty(&e.ty, &Ty::Bool, g.span)?;
                    let stmts = self.take_pending_move_stmts();
                    (Some(e), stmts)
                }
                None => (None, Vec::new()),
            };
            self.push_buf();
            let body_expr = self.lower_expr(&arm.body, result_ty.as_ref())?;
            let body_expr = self.materialize_tail(body_expr)?;
            let body_stmts = self.pop_buf();
            self.cur.pending_moves = outer_pending;
            let body_ty = body_expr.ty.clone();
            if result_ty.is_none() && !body_ty.is_unit() && !body_ty.is_never() {
                result_ty = Some(body_ty.clone());
            }
            if let Some(rt) = &result_ty {
                if !body_ty.is_never() && &body_ty != rt {
                    return self.err(
                        format!(
                            "when arms have incompatible types `{}` and `{}`",
                            rt, body_ty
                        ),
                        arm.body.span,
                    );
                }
            }
            let body = TBlock {
                stmts: body_stmts,
                tail: Some(Box::new(body_expr)),
            };
            t_arms.push(TArm {
                pat,
                guard,
                guard_stmts,
                body,
            });
            self.pop_scope();
            arm_scopes_list.push(self.snapshot_scopes());
        }
        self.merge_ownership_states(base_arm_scopes, &arm_scopes_list);
        self.cur.loans = base_arm_loans;
        self.check_match_exhaustive(&match_ty, &t_arms, span)?;
        let ty = result_ty.unwrap_or(Ty::Unit);
        if ty == Ty::Unit {
            for arm in &mut t_arms {
                if let Some(tail) = arm.body.tail.take() {
                    arm.body.stmts.push(TStmt::Expr(*tail));
                }
            }
            self.emit(TStmt::Match {
                scrutinee: scrut,
                arms: t_arms,
                owned: !was_ref,
            });
            return Ok(TExpr::new(TExprKind::Unit, Ty::Unit, span));
        }
        let mut result_origins = Vec::new();
        for arm in &t_arms {
            if let Some(tail) = &arm.body.tail {
                merge_ref_origins(&mut result_origins, self.expr_origins(tail));
            }
        }
        let tmp = self.temp_var(&ty, span);
        self.record_temp_origins(&tmp, result_origins);
        for arm in &mut t_arms {
            if let Some(tail) = arm.body.tail.take() {
                if tail.ty.is_never() {
                    arm.body.stmts.push(TStmt::Expr(*tail));
                } else {
                    let target_ty = tmp.ty.clone();
                    let value = self.coerce_expr(*tail, &target_ty, span)?;
                    arm.body.stmts.push(TStmt::Assign {
                        target: tmp.clone(),
                        op: None,
                        value,
                    });
                }
            }
        }
        self.emit(TStmt::Match {
            scrutinee: scrut,
            arms: t_arms,
            owned: !was_ref,
        });
        Ok(tmp)
    }

    #[inline(never)]
    fn lower_await(&mut self, inner: &Expr, span: Span) -> Result<TExpr> {
        let future = self.lower_expr(inner, None)?;
        let inner_ty = match &future.ty {
            Ty::Adt { base, args } if base == "std::async::Future" && args.len() == 1 => {
                args[0].clone()
            }
            other => {
                return self.err(
                    format!("`await` expects a `Future<T>`, found `{}`", other),
                    span,
                )
            }
        };
        if !self.cur.in_async {
            return self.err(
                "`await` is only allowed inside `async` functions or `block_on`",
                span,
            );
        }
        self.consume_value(&future)?;
        Ok(TExpr::new(
            TExprKind::Await {
                future: Box::new(future),
            },
            inner_ty,
            span,
        ))
    }

    fn lower_try(&mut self, inner: &Expr, span: Span) -> Result<TExpr> {
        if self.cur.in_defer > 0 {
            return self.err("`?` is not allowed inside a deferred action", span);
        }
        let e = self.lower_expr(inner, None)?;
        self.consume_value(&e)?;
        let Ty::Adt { base, args } = e.ty.clone() else {
            return self.err("`?` requires an Option or Result", span);
        };
        let is_option = base == "std::prelude::Option";
        let is_result = base == "std::prelude::Result";
        if !is_option && !is_result {
            return self.err("`?` requires an Option or Result", span);
        }
        let ret_ty = self.cur.ret_ty.clone();
        let Ty::Adt {
            base: ret_base,
            args: ret_args,
        } = ret_ty.clone()
        else {
            return self.err(
                format!("`?` in a function returning `{}`", ret_ty),
                span,
            );
        };
        if ret_base != base {
            return self.err(
                format!("`?` requires the function to return `{}`", e.ty),
                span,
            );
        }
        let key = e.ty.adt_key_of().unwrap();
        let def = self
            .enum_defs
            .get(&key)
            .cloned()
            .ok_or_else(|| Diagnostic::error("unknown enum definition", span))?;
        let ret_key = ret_ty.adt_key_of().unwrap();
        let tmp_ty = args[0].clone();
        let tmp = self.temp_var(&tmp_ty, span);
        let ok_bind = self.fresh("_ok");
        let err_bind = self.fresh("_err");
        let (ok_variant, err_variant) = if is_result {
            if args.len() != 2 || ret_args.len() != 2 {
                return self.err("malformed Result type", span);
            }
            if args[1] != ret_args[1] {
                return self.err(
                    format!(
                        "`?` cannot convert error type `{}` into `{}` (no `From` impls yet)",
                        args[1], ret_args[1]
                    ),
                    span,
                );
            }
            (
                def.variants.iter().position(|v| v.name == "Ok").unwrap(),
                def.variants.iter().position(|v| v.name == "Err").unwrap(),
            )
        } else {
            if args.len() != 1 || ret_args.len() != 1 {
                return self.err("malformed Option type", span);
            }
            (
                def.variants.iter().position(|v| v.name == "Some").unwrap(),
                def.variants.iter().position(|v| v.name == "None").unwrap(),
            )
        };
        let ok_arm = TArm {
            pat: TPat::Enum {
                enum_name: key.clone(),
                variant: ok_variant,
                fields: vec![TPat::Binding {
                    name: ok_bind.clone(),
                    ty: args[0].clone(),
                    mutable: false,
                    by_ref: false,
                }],
            },
            guard: None,
            guard_stmts: Vec::new(),
            body: TBlock {
                stmts: vec![
                    TStmt::Assign {
                        target: tmp.clone(),
                        op: None,
                        value: TExpr::new(TExprKind::Var(ok_bind.clone()), args[0].clone(), span),
                    },
                    TStmt::Forget {
                        name: ok_bind.clone(),
                        ty: args[0].clone(),
                    },
                ],
                tail: None,
            },
        };
        let fail_arm = if is_result {
            // Move the error binding into the returned `Err` before the arm's
            // bindings are dropped.
            let err_ret_tmp = self.fresh("_errret");
            TArm {
                pat: TPat::Enum {
                    enum_name: key,
                    variant: err_variant,
                    fields: vec![TPat::Binding {
                        name: err_bind.clone(),
                        ty: args[1].clone(),
                        mutable: false,
                        by_ref: false,
                    }],
                },
                guard: None,
                guard_stmts: Vec::new(),
                body: TBlock {
                    stmts: vec![
                        TStmt::Let {
                            name: err_ret_tmp.clone(),
                            ty: ret_ty.clone(),
                            init: Some(TExpr::new(
                                TExprKind::EnumLit {
                                    enum_name: ret_key,
                                    variant: err_variant,
                                    fields: vec![TExpr::new(
                                        TExprKind::Var(err_bind.clone()),
                                        args[1].clone(),
                                        span,
                                    )],
                                },
                                ret_ty.clone(),
                                span,
                            )),
                            owned: false,
                        },
                        TStmt::Forget {
                            name: err_bind.clone(),
                            ty: args[1].clone(),
                        },
                        TStmt::Return(Some(TExpr::new(
                            TExprKind::Var(err_ret_tmp),
                            ret_ty.clone(),
                            span,
                        ))),
                    ],
                    tail: None,
                },
            }
        } else {
            TArm {
                pat: TPat::Enum {
                    enum_name: key,
                    variant: err_variant,
                    fields: Vec::new(),
                },
                guard: None,
                guard_stmts: Vec::new(),
                body: TBlock {
                    stmts: vec![TStmt::Return(Some(TExpr::new(
                        TExprKind::EnumLit {
                            enum_name: ret_key,
                            variant: err_variant,
                            fields: Vec::new(),
                        },
                        ret_ty.clone(),
                        span,
                    )))],
                    tail: None,
                },
            }
        };
        self.emit(TStmt::Match {
            scrutinee: e,
            arms: vec![ok_arm, fail_arm],
            owned: true,
        });
        Ok(tmp)
    }

    fn check_pattern(
        &mut self,
        pat: &Pat,
        ty: &Ty,
        allow_bindings: bool,
        bind_by_ref: bool,
        bindings: &mut Vec<(String, Ty)>,
    ) -> Result<TPat> {
        match &pat.kind {
            PatKind::Wild => Ok(TPat::Wild),
            PatKind::Binding { name, mutable } => {
                if let Some((enum_name, variant)) = self.unit_variant_named(ty, &name.name) {
                    return Ok(TPat::Enum {
                        enum_name,
                        variant,
                        fields: Vec::new(),
                    });
                }
                if !allow_bindings {
                    return self.err("bindings are not allowed here", name.span);
                }
                let binding_by_ref = bind_by_ref && !self.is_copy_ty(ty);
                let binding_ty = if binding_by_ref {
                    Ty::Ref(false, Box::new(ty.clone()))
                } else {
                    ty.clone()
                };
                let c_name = self.declare_local(&name.name, binding_ty.clone(), *mutable, name.span);
                self.record_binding_at(&name.name, &binding_ty, *mutable, name.span, false);
                self.record_hover(
                    name.span,
                    "variable",
                    format!(
                        "{}{}: {}",
                        if *mutable { "mut " } else { "" },
                        name.name,
                        binding_ty
                    ),
                    "pattern binding".to_string(),
                );
                bindings.push((c_name.clone(), binding_ty.clone()));
                Ok(TPat::Binding {
                    name: c_name,
                    ty: binding_ty,
                    mutable: *mutable,
                    by_ref: binding_by_ref,
                })
            }
            PatKind::Literal(lit) => Ok(TPat::Literal(self.check_lit(lit, ty, pat.span)?)),
            PatKind::Path(path) => {
                if path.segments.len() == 2 && path.segments[0].name == "any" {
                    if ty != &Ty::Any {
                        return self.err("`any::...` pattern requires an `any` value", pat.span);
                    }
                    let tag = any_tag(&path.segments[1].name).ok_or_else(|| {
                        Diagnostic::error(
                            format!("unknown `any` variant `{}`", path.segments[1].name),
                            path.segments[1].span,
                        )
                    })?;
                    return Ok(TPat::Any { tag, field: None });
                }
                let (enum_name, variant) = self.resolve_variant_path(path, ty)?;
                Ok(TPat::Enum {
                    enum_name,
                    variant,
                    fields: Vec::new(),
                })
            }
            PatKind::TupleStruct { path, items } => {
                if path.segments.len() == 2 && path.segments[0].name == "any" {
                    if ty != &Ty::Any {
                        return self.err("`any::...` pattern requires an `any` value", pat.span);
                    }
                    let tag = any_tag(&path.segments[1].name).ok_or_else(|| {
                        Diagnostic::error(
                            format!("unknown `any` variant `{}`", path.segments[1].name),
                            path.segments[1].span,
                        )
                    })?;
                    if items.len() != 1 {
                        return self.err("`any` patterns take exactly one binding", pat.span);
                    }
                    let payload_ty = tag.payload_ty();
                    let sub = self.check_pattern(
                        &items[0],
                        &payload_ty,
                        allow_bindings,
                        bind_by_ref,
                        bindings,
                    )?;
                    return Ok(TPat::Any {
                        tag,
                        field: Some(Box::new(sub)),
                    });
                }
                let module = self.cur.module.clone();
                let (decl, rest) = self.resolve_prefix(&module, path)?;
                match decl {
                    Decl::Enum(base) if rest.len() == 1 => {
                        let key = self.enum_key_for_ty(ty).ok_or_else(|| {
                            Diagnostic::error("enum pattern used on a non-enum value", pat.span)
                        })?;
                        let def = self.enum_defs.get(&key).cloned().unwrap();
                        let idx = def
                            .variants
                            .iter()
                            .position(|v| v.name == rest[0])
                            .ok_or_else(|| {
                                Diagnostic::error(
                                    format!("enum `{}` has no variant `{}`", base, rest[0]),
                                    pat.span,
                                )
                            })?;
                        let vspan = path
                            .segments
                            .last()
                            .map(|s| s.span)
                            .unwrap_or(pat.span);
                        self.record_variant_def(vspan, &base, &rest[0]);
                        self.enum_pattern_fields(&key, idx, items, bind_by_ref, bindings)
                    }
                    Decl::Variant { enum_path, variant } if rest.is_empty() => {
                        self.require_enum_ty(ty, &enum_path, pat.span)?;
                        let key = self.enum_key_for_ty(ty).unwrap();
                        let idx = self
                            .enum_defs
                            .get(&key)
                            .and_then(|d| d.variants.iter().position(|v| v.name == variant))
                            .ok_or_else(|| {
                                Diagnostic::error("unknown enum variant", pat.span)
                            })?;
                        self.enum_pattern_fields(&key, idx, items, bind_by_ref, bindings)
                    }
                    Decl::Struct(_) => {
                        let key = ty.adt_key_of().ok_or_else(|| {
                            Diagnostic::error("tuple pattern used on a non-struct value", pat.span)
                        })?;
                        let def = self.struct_defs.get(&key).cloned().ok_or_else(|| {
                            Diagnostic::error("unknown struct in pattern", pat.span)
                        })?;
                        if !def.tuple {
                            return self.err("this struct does not have tuple fields", pat.span);
                        }
                        if items.len() != def.fields.len() {
                            return self.err(
                                format!(
                                    "tuple struct pattern expects {} fields, found {}",
                                    def.fields.len(),
                                    items.len()
                                ),
                                pat.span,
                            );
                        }
                        let mut fields = Vec::new();
                        for (i, item) in items.iter().enumerate() {
                            let sub = self.check_pattern(
                                item,
                                &def.fields[i].1,
                                allow_bindings,
                                bind_by_ref,
                                bindings,
                            )?;
                            fields.push((i, sub));
                        }
                        Ok(TPat::Struct {
                            name: key,
                            fields,
                            rest: false,
                        })
                    }
                    _ => self.err("expected an enum variant or tuple struct", pat.span),
                }
            }
            PatKind::Struct { path, fields, rest } => {
                let module = self.cur.module.clone();
                let (decl, rest_path) = self.resolve_prefix(&module, path)?;
                match decl {
                    Decl::Enum(_) if rest_path.len() == 1 => {
                        let key = self.enum_key_for_ty(ty).ok_or_else(|| {
                            Diagnostic::error("enum pattern used on a non-enum value", pat.span)
                        })?;
                        let def = self.enum_defs.get(&key).cloned().unwrap();
                        let idx = def
                            .variants
                            .iter()
                            .position(|v| v.name == rest_path[0])
                            .ok_or_else(|| {
                                Diagnostic::error("unknown enum variant", pat.span)
                            })?;
                        let enum_base = def.base.clone();
                        let vspan = path
                            .segments
                            .last()
                            .map(|s| s.span)
                            .unwrap_or(pat.span);
                        self.record_variant_def(vspan, &enum_base, &rest_path[0]);
                        self.enum_struct_pattern(
                            &key, idx, fields, *rest, bind_by_ref, bindings,
                        )
                    }
                    Decl::Variant { enum_path, variant } if rest_path.is_empty() => {
                        self.require_enum_ty(ty, &enum_path, pat.span)?;
                        let key = self.enum_key_for_ty(ty).unwrap();
                        let idx = self
                            .enum_defs
                            .get(&key)
                            .and_then(|d| d.variants.iter().position(|v| v.name == variant))
                            .ok_or_else(|| {
                                Diagnostic::error("unknown enum variant", pat.span)
                            })?;
                        self.enum_struct_pattern(&key, idx, fields, *rest, bind_by_ref, bindings)
                    }
                    Decl::Struct(_) => {
                        let key = ty.adt_key_of().ok_or_else(|| {
                            Diagnostic::error("struct pattern used on a non-struct value", pat.span)
                        })?;
                        let def = self.struct_defs.get(&key).cloned().ok_or_else(|| {
                            Diagnostic::error("unknown struct in pattern", pat.span)
                        })?;
                        let mut out = Vec::new();
                        let mut seen = HashSet::new();
                        let field_module = self
                            .struct_bases
                            .get(&def.base)
                            .map(|b| b.module.clone());
                        for (name, sub) in fields {
                            let idx = def
                                .fields
                                .iter()
                                .position(|(n, _)| n == &name.name)
                                .ok_or_else(|| {
                                    Diagnostic::error(
                                        format!(
                                            "struct `{}` has no field `{}`",
                                            def.canonical, name.name
                                        ),
                                        name.span,
                                    )
                                })?;
                            seen.insert(idx);
                            let field_span =
                                def.field_spans.get(idx).copied().unwrap_or_default();
                            if let Some(m) = &field_module {
                                self.record_target_def(
                                    name.span,
                                    m,
                                    field_span,
                                    &name.name,
                                    "field",
                                );
                            }
                            let fty = def.fields[idx].1.clone();
                            let sub = match sub {
                                Some(p) => self.check_pattern(
                                    p,
                                    &fty,
                                    allow_bindings,
                                    bind_by_ref,
                                    bindings,
                                )?,
                                None => self.shorthand_binding(name, &fty, bind_by_ref)?,
                            };
                            out.push((idx, sub));
                        }
                        if !rest && seen.len() != def.fields.len() {
                            return self.err(
                                format!(
                                    "pattern does not mention all fields of `{}`",
                                    def.canonical
                                ),
                                pat.span,
                            );
                        }
                        Ok(TPat::Struct {
                            name: key,
                            fields: out,
                            rest: *rest,
                        })
                    }
                    _ => self.err("expected a struct or enum variant", pat.span),
                }
            }
            PatKind::Tuple(items) => {
                let Ty::Tuple(tys) = ty else {
                    return self.err("tuple pattern used on a non-tuple value", pat.span);
                };
                if items.len() != tys.len() {
                    return self.err("tuple pattern arity mismatch", pat.span);
                }
                let mut out = Vec::new();
                for (item, ty) in items.iter().zip(tys) {
                    out.push(self.check_pattern(
                        item,
                        ty,
                        allow_bindings,
                        bind_by_ref,
                        bindings,
                    )?);
                }
                Ok(TPat::Tuple(out))
            }
            PatKind::Range {
                start,
                end,
                inclusive,
            } => {
                if !matches!(ty, Ty::Int(_) | Ty::Char) {
                    return self.err("range patterns require an integer or char", pat.span);
                }
                let start = match start {
                    Some(p) => Some(self.pattern_lit(p, ty)?),
                    None => None,
                };
                let end = match end {
                    Some(p) => Some(self.pattern_lit(p, ty)?),
                    None => None,
                };
                if start.is_none() && end.is_none() {
                    return self.err("empty range pattern", pat.span);
                }
                Ok(TPat::Range {
                    start,
                    end,
                    inclusive: *inclusive,
                })
            }
            PatKind::Or(pats) => {
                let mut alts = Vec::new();
                for p in pats {
                    self.push_scope();
                    let t = self.check_pattern(p, ty, false, bind_by_ref, bindings)?;
                    self.pop_scope();
                    alts.push(t);
                }
                Ok(TPat::Or(alts))
            }
        }
    }

    fn enum_pattern_fields(
        &mut self,
        key: &str,
        variant: usize,
        items: &[Pat],
        bind_by_ref: bool,
        bindings: &mut Vec<(String, Ty)>,
    ) -> Result<TPat> {
        let def = self
            .enum_defs
            .get(key)
            .cloned()
            .ok_or_else(|| Diagnostic::bare("unknown enum definition"))?;
        let fields = def.variants[variant].fields.clone();
        if items.len() != fields.len() {
            return self.err(
                format!(
                    "variant pattern expects {} fields, found {}",
                    fields.len(),
                    items.len()
                ),
                Span::default(),
            );
        }
        let mut out = Vec::new();
        for (item, (_, fty)) in items.iter().zip(fields) {
            out.push(self.check_pattern(item, &fty, true, bind_by_ref, bindings)?);
        }
        Ok(TPat::Enum {
            enum_name: key.to_string(),
            variant,
            fields: out,
        })
    }

    fn enum_struct_pattern(
        &mut self,
        key: &str,
        variant: usize,
        fields: &[(Ident, Option<Pat>)],
        rest: bool,
        bind_by_ref: bool,
        bindings: &mut Vec<(String, Ty)>,
    ) -> Result<TPat> {
        let def = self
            .enum_defs
            .get(key)
            .cloned()
            .ok_or_else(|| Diagnostic::bare("unknown enum definition"))?;
        let field_defs = def.variants[variant].fields.clone();
        let field_module = self
            .enum_bases
            .get(&def.base)
            .map(|b| b.module.clone());
        let field_spans = def.variants[variant].field_spans.clone();
        let mut slots: Vec<Option<TPat>> = vec![None; field_defs.len()];
        for (name, sub) in fields {
            let idx = field_defs
                .iter()
                .position(|(n, _)| n.as_deref() == Some(name.name.as_str()))
                .ok_or_else(|| {
                    Diagnostic::error(
                        format!("variant has no field `{}`", name.name),
                        name.span,
                    )
                })?;
            if let Some(m) = &field_module {
                let fspan = field_spans
                    .get(idx)
                    .copied()
                    .flatten()
                    .unwrap_or_default();
                self.record_target_def(name.span, m, fspan, &name.name, "field");
            }
            let fty = field_defs[idx].1.clone();
            let sub = match sub {
                Some(p) => self.check_pattern(p, &fty, true, bind_by_ref, bindings)?,
                None => self.shorthand_binding(name, &fty, bind_by_ref)?,
            };
            slots[idx] = Some(sub);
        }
        if !rest && slots.iter().any(|s| s.is_none()) {
            return self.err("pattern does not mention all fields", Span::default());
        }
        Ok(TPat::Enum {
            enum_name: key.to_string(),
            variant,
            fields: slots
                .into_iter()
                .map(|s| s.unwrap_or(TPat::Wild))
                .collect(),
        })
    }

    fn shorthand_binding(&mut self, name: &Ident, ty: &Ty, bind_by_ref: bool) -> Result<TPat> {
        let binding_by_ref = bind_by_ref && !self.is_copy_ty(ty);
        let binding_ty = if binding_by_ref {
            Ty::Ref(false, Box::new(ty.clone()))
        } else {
            ty.clone()
        };
        let c_name = self.declare_local(&name.name, binding_ty.clone(), false, name.span);
        Ok(TPat::Binding {
            name: c_name,
            ty: binding_ty,
            mutable: false,
            by_ref: binding_by_ref,
        })
    }

    fn check_lit(&self, lit: &Lit, ty: &Ty, span: Span) -> Result<TLit> {
        match lit {
            Lit::Int(value, _) => match ty {
                Ty::Int(it) => {
                    if !int_fits(*value, *it) {
                        return Err(Diagnostic::error(
                            format!("integer pattern does not fit in `{}`", it.name()),
                            span,
                        ));
                    }
                    Ok(TLit::Int(*value as i128))
                }
                Ty::Float(_) => Ok(TLit::Float(*value as f64)),
                Ty::Char => Ok(TLit::Char(
                    char::from_u32(*value as u32)
                        .ok_or_else(|| Diagnostic::error("invalid char pattern", span))?,
                )),
                other => Err(Diagnostic::error(
                    format!("cannot match an integer against `{}`", other),
                    span,
                )),
            },
            Lit::Float(v, _) => match ty {
                Ty::Float(_) => Ok(TLit::Float(*v)),
                other => Err(Diagnostic::error(
                    format!("cannot match a float against `{}`", other),
                    span,
                )),
            },
            Lit::Str(s) => match ty {
                Ty::Str => Ok(TLit::Str(s.clone())),
                other => Err(Diagnostic::error(
                    format!("cannot match a string against `{}`", other),
                    span,
                )),
            },
            Lit::Char(c) => match ty {
                Ty::Char => Ok(TLit::Char(*c)),
                other => Err(Diagnostic::error(
                    format!("cannot match a char against `{}`", other),
                    span,
                )),
            },
            Lit::Bool(b) => match ty {
                Ty::Bool => Ok(TLit::Bool(*b)),
                other => Err(Diagnostic::error(
                    format!("cannot match a bool against `{}`", other),
                    span,
                )),
            },
        }
    }

    fn pattern_lit(&self, pat: &Pat, ty: &Ty) -> Result<TLit> {
        match &pat.kind {
            PatKind::Literal(lit) => self.check_lit(lit, ty, pat.span),
            _ => Err(Diagnostic::error(
                "range patterns require literal bounds",
                pat.span,
            )),
        }
    }

    fn enum_key_for_ty(&self, ty: &Ty) -> Option<String> {
        if let Ty::Adt { base, .. } = ty {
            if self.enum_bases.contains_key(base) {
                return ty.adt_key_of();
            }
        }
        None
    }

    fn unit_variant_named(&self, ty: &Ty, name: &str) -> Option<(String, usize)> {
        let key = self.enum_key_for_ty(ty)?;
        let def = self.enum_defs.get(&key)?;
        let idx = def
            .variants
            .iter()
            .position(|v| v.name == name && v.fields.is_empty())?;
        Some((key, idx))
    }

    fn require_enum_ty(&self, ty: &Ty, base: &str, span: Span) -> Result<()> {
        match ty {
            Ty::Adt { base: b, .. } if b == base => Ok(()),
            _ => Err(Diagnostic::error(
                format!("pattern does not match the scrutinee type `{}`", ty),
                span,
            )),
        }
    }

    fn resolve_variant_path(&mut self, path: &Path, ty: &Ty) -> Result<(String, usize)> {
        let module = self.cur.module.clone();
        let (decl, rest) = self.resolve_prefix(&module, path)?;
        let key = self
            .enum_key_for_ty(ty)
            .ok_or_else(|| Diagnostic::error("enum pattern used on a non-enum value", path_span(path)))?;
        let def = self.enum_defs.get(&key).cloned().unwrap();
        let (variant_name, expected_base) = match decl {
            Decl::Enum(base) => {
                if rest.len() != 1 {
                    return self.err("expected a single variant name", path_span(path));
                }
                (rest[0].clone(), base)
            }
            Decl::Variant { enum_path, variant } => {
                if !rest.is_empty() {
                    return self.err("unexpected path segment", path_span(path));
                }
                (variant, enum_path)
            }
            _ => return self.err("expected an enum variant", path_span(path)),
        };
        self.require_enum_ty(ty, &expected_base, path_span(path))?;
        let idx = def
            .variants
            .iter()
            .position(|v| v.name == variant_name)
            .ok_or_else(|| {
                Diagnostic::error(
                    format!("enum has no variant `{}`", variant_name),
                    path_span(path),
                )
            })?;
        let vspan = path
            .segments
            .last()
            .map(|s| s.span)
            .unwrap_or_else(|| path_span(path));
        self.record_variant_def(vspan, &expected_base, &variant_name);
        Ok((key, idx))
    }

    fn check_match_exhaustive(&self, ty: &Ty, arms: &[TArm], span: Span) -> Result<()> {
        let mut wildcard = false;
        let mut variants = HashSet::new();
        let mut bools = HashSet::new();
        for arm in arms {
            if arm.guard.is_some() {
                continue;
            }
            self.collect_coverage(&arm.pat, &mut wildcard, &mut variants, &mut bools);
        }
        if wildcard {
            return Ok(());
        }
        match ty {
            Ty::Bool => {
                if bools.len() == 2 {
                    Ok(())
                } else {
                    Err(Diagnostic::error(
                        "non-exhaustive when: cover `true` and `false` or add `_`",
                        span,
                    ))
                }
            }
            Ty::Adt { .. } if self.enum_key_for_ty(ty).is_some() => {
                let key = ty.adt_key_of().unwrap();
                let def = self.enum_defs.get(&key).unwrap();
                let missing: Vec<&str> = def
                    .variants
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !variants.contains(i))
                    .map(|(_, v)| v.name.as_str())
                    .collect();
                if missing.is_empty() {
                    Ok(())
                } else {
                    Err(Diagnostic::error(
                        format!("non-exhaustive when: missing {}", missing.join(", ")),
                        span,
                    ))
                }
            }
            Ty::Unit => Ok(()),
            _ => Err(Diagnostic::error(
                "non-exhaustive when: add a `_` arm",
                span,
            )),
        }
    }

    fn collect_coverage(
        &self,
        pat: &TPat,
        wildcard: &mut bool,
        variants: &mut HashSet<usize>,
        bools: &mut HashSet<bool>,
    ) {
        match pat {
            TPat::Wild | TPat::Binding { .. } => *wildcard = true,
            TPat::Enum {
                variant, fields, ..
            } => {
                if fields.iter().all(|f| self.pat_irrefutable(f)) {
                    variants.insert(*variant);
                }
            }
            TPat::Literal(TLit::Bool(b)) => {
                bools.insert(*b);
            }
            TPat::Or(pats) => {
                for p in pats {
                    self.collect_coverage(p, wildcard, variants, bools);
                }
            }
            TPat::Tuple(items) => {
                if items.iter().all(|p| self.pat_irrefutable(p)) {
                    *wildcard = true;
                }
            }
            TPat::Struct { fields, .. } => {
                if fields.iter().all(|(_, p)| self.pat_irrefutable(p)) {
                    *wildcard = true;
                }
            }
            _ => {}
        }
    }

    fn pat_irrefutable(&self, pat: &TPat) -> bool {
        match pat {
            TPat::Wild | TPat::Binding { .. } => true,
            TPat::Tuple(items) => items.iter().all(|p| self.pat_irrefutable(p)),
            TPat::Struct { fields, .. } => fields.iter().all(|(_, p)| self.pat_irrefutable(p)),
            _ => false,
        }
    }


    fn finish_program(&mut self) {
        let mut structs: Vec<TStruct> = Vec::new();
        let mut enums: Vec<TEnum> = Vec::new();
        for def in self.struct_defs.values() {
            if def.fields.iter().any(|(_, t)| t.contains_param()) {
                continue;
            }
            structs.push(TStruct {
                name: def.canonical.clone(),
                fields: def
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(i, (label, ty))| TField {
                        name: format!("f{}", i),
                        label: label.clone(),
                        ty: ty.clone(),
                    })
                    .collect(),
                volatile: def.volatile,
                packed: def.packed,
                unit: self.unit_for_path(&def.base),
            });
        }
        for def in self.enum_defs.values() {
            if def
                .variants
                .iter()
                .any(|v| v.fields.iter().any(|(_, t)| t.contains_param()))
            {
                continue;
            }
            enums.push(TEnum {
                name: def.canonical.clone(),
                variants: def
                    .variants
                    .iter()
                    .map(|v| TVariant {
                        name: v.name.clone(),
                        fields: v
                            .fields
                            .iter()
                            .enumerate()
                            .map(|(i, (label, ty))| TField {
                                name: format!("f{}", i),
                                label: label.clone().unwrap_or_else(|| i.to_string()),
                                ty: ty.clone(),
                            })
                            .collect(),
                    })
                    .collect(),
                volatile: def.volatile,
                unit: self.unit_for_path(&def.base),
            });
        }
        structs.sort_by(|a, b| a.name.cmp(&b.name));
        enums.sort_by(|a, b| a.name.cmp(&b.name));
        self.program.structs = structs;
        self.program.enums = enums;

        // Collect Vec element types used anywhere.
        let mut vecs = BTreeSet::new();
        let mut types: Vec<Ty> = Vec::new();
        for s in &self.program.structs {
            for f in &s.fields {
                types.push(f.ty.clone());
            }
        }
        for e in &self.program.enums {
            for v in &e.variants {
                for f in &v.fields {
                    types.push(f.ty.clone());
                }
            }
        }
        for f in &self.program.fns {
            for p in &f.params {
                types.push(p.ty.clone());
            }
            types.push(f.ret.clone());
            collect_block_types(&f.body, &mut types);
            for d in &f.defers {
                collect_block_types(d, &mut types);
            }
        }
        for g in &self.program.globals {
            types.push(g.ty.clone());
        }
        for ty in types {
            collect_vec_types(&ty, &mut vecs);
        }
        self.program.vec_types = vecs.into_iter().collect();
        self.collect_semantic_items();
    }

    // -----------------------------------------------------------------
    // Semantic info: project items, type members, enum variants
    // -----------------------------------------------------------------

    fn collect_semantic_items(&mut self) {
        let mut items: Vec<ItemInfo> = Vec::new();

        let mut module_paths: Vec<String> = self.module_vis.keys().cloned().collect();
        module_paths.sort();
        for path in module_paths {
            if path.is_empty() {
                continue;
            }
            let label = path.rsplit("::").next().unwrap_or(&path).to_string();
            let is_pub = self
                .module_vis
                .get(&path)
                .map(|v| *v != Visibility::Private)
                .unwrap_or(false);
            items.push(ItemInfo {
                label,
                path: path.clone(),
                kind: "module".to_string(),
                detail: format!("module {}", path),
                documentation: format!("module `{}`", path),
                is_pub,
            });
        }

        // Functions (including extern declarations and the embedded std).
        let mut fn_paths: Vec<String> = self.fn_bases.keys().cloned().collect();
        fn_paths.sort();
        for path in fn_paths {
            let base = self.fn_bases.get(&path).cloned().unwrap();
            if path.starts_with("std::") && (base.is_extern || base.vis == Visibility::Private) {
                continue;
            }
            let sig = self.resolve_sig(&base.decl, &base.module, None, &[], &HashMap::new());
            let detail = match &sig {
                Ok(sig) => {
                    let params: Vec<String> = sig
                        .params
                        .iter()
                        .map(|p| format!("{}: {}", p.name, p.ty))
                        .collect();
                    Self::fn_signature_text(&base.name, &params, &sig.ret)
                }
                Err(_) => format!("fn {}", base.name),
            };
            let what = if base.is_extern {
                "extern \"C\" function"
            } else {
                "function"
            };
            items.push(ItemInfo {
                label: base.name.clone(),
                path: base.path.clone(),
                kind: "function".to_string(),
                detail,
                documentation: format!("{} `{}`", what, base.path),
                is_pub: base.vis != Visibility::Private,
            });
        }

        let mut struct_names: Vec<String> = self.struct_bases.keys().cloned().collect();
        struct_names.sort();
        for path in struct_names {
            let base = self.struct_bases[&path].clone();
            items.push(ItemInfo {
                label: base.name.clone(),
                path: path.clone(),
                kind: "struct".to_string(),
                detail: format!("struct {}", base.name),
                documentation: format!("struct `{}`", path),
                is_pub: base.vis != Visibility::Private,
            });
        }

        let mut enum_names: Vec<String> = self.enum_bases.keys().cloned().collect();
        enum_names.sort();
        for path in enum_names {
            let base = self.enum_bases[&path].clone();
            items.push(ItemInfo {
                label: base.name.clone(),
                path: path.clone(),
                kind: "enum".to_string(),
                detail: format!("enum {}", base.name),
                documentation: format!("enum `{}`", path),
                is_pub: base.vis != Visibility::Private,
            });
            self.semantic.enum_variants.push(EnumVariants {
                name: base.name.clone(),
                path: path.clone(),
                variants: base.variants.iter().map(|(n, _)| n.clone()).collect(),
            });
        }

        let mut trait_names: Vec<String> = self.trait_bases.keys().cloned().collect();
        trait_names.sort();
        for path in trait_names {
            let base = self.trait_bases[&path].clone();
            items.push(ItemInfo {
                label: base.name.clone(),
                path: path.clone(),
                kind: "interface".to_string(),
                detail: format!("trait {}", base.name),
                documentation: format!("trait `{}`", path),
                is_pub: base.vis != Visibility::Private,
            });
        }

        let mut alias_names: Vec<String> = self.alias_bases.keys().cloned().collect();
        alias_names.sort();
        for path in alias_names {
            let base = self.alias_bases[&path].clone();
            items.push(ItemInfo {
                label: base.name.clone(),
                path: path.clone(),
                kind: "type".to_string(),
                detail: format!("type {}", base.name),
                documentation: format!("type alias `{}`", path),
                is_pub: base.vis != Visibility::Private,
            });
        }

        let mut const_names: Vec<String> = self.const_bases.keys().cloned().collect();
        const_names.sort();
        for path in const_names {
            let base = self.const_bases[&path].clone();
            items.push(ItemInfo {
                label: base.name.clone(),
                path: path.clone(),
                kind: "constant".to_string(),
                detail: format!("const {}", base.name),
                documentation: format!("constant `{}`", path),
                is_pub: base.vis != Visibility::Private,
            });
        }

        let mut macro_names: Vec<String> = self.macro_bases.keys().cloned().collect();
        macro_names.sort();
        for path in macro_names {
            let base = self.macro_bases[&path].clone();
            let detail = match &base.kind {
                MacroKind::Params { params, .. } => {
                    let params: Vec<String> =
                        params.iter().map(|p| p.name.clone()).collect();
                    format!("macro {}!({})", base.name, params.join(", "))
                }
                MacroKind::Rules(_) => format!("macro_rules! {} {{ ... }}", base.name),
            };
            items.push(ItemInfo {
                label: format!("{}!", base.name),
                path: path.clone(),
                kind: "macro".to_string(),
                detail,
                documentation: format!("user-defined macro `{}`", path),
                is_pub: base.vis != Visibility::Private,
            });
        }
        self.semantic.project_items = items;

        // Concrete ADT members.
        let mut adt_types: Vec<Ty> = Vec::new();
        for def in self.struct_defs.values() {
            if !def.ty.contains_param() {
                adt_types.push(def.ty.clone());
            }
        }
        for def in self.enum_defs.values() {
            if !def.ty.contains_param() {
                adt_types.push(def.ty.clone());
            }
        }
        let mut seen = HashSet::new();
        for ty in adt_types {
            let key = ty.to_string();
            if !seen.insert(key.clone()) {
                continue;
            }
            let mut fields = Vec::new();
            if let Ty::Adt { base, args } = &ty {
                let canonical = Ty::adt_key(base, args);
                if let Some(def) = self.struct_defs.get(&canonical) {
                    fields = def
                        .fields
                        .iter()
                        .map(|(name, fty)| FieldInfo {
                            name: name.clone(),
                            ty: fty.to_string(),
                        })
                        .collect();
                }
                if let Some(def) = self.enum_defs.get(&canonical) {
                    for (vi, variant) in def.variants.iter().enumerate() {
                        let _ = vi;
                        let _ = variant;
                    }
                }
            }
            let methods = self.collect_impl_methods(&ty);
            self.semantic.members.push(TypeMembers {
                ty: key,
                fields,
                methods,
            });
        }

        // Trait object members.
        let trait_paths: Vec<String> = self.trait_bases.keys().cloned().collect();
        for trait_path in trait_paths {
            let dyn_ty = Ty::Dyn(trait_path.clone());
            let methods = self.collect_impl_methods(&dyn_ty);
            if !methods.is_empty() {
                self.semantic.members.push(TypeMembers {
                    ty: dyn_ty.to_string(),
                    fields: Vec::new(),
                    methods,
                });
            }
        }
    }

    fn collect_impl_methods(&mut self, self_ty: &Ty) -> Vec<MethodInfo> {
        let mut out: Vec<MethodInfo> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        if let Ty::Dyn(trait_path) = self_ty {
            if let Some(tb) = self.trait_bases.get(trait_path).cloned() {
                for item in &tb.decl.items {
                    if let ItemKind::Fn(decl) = &item.kind {
                        let recv = decl.params.first().and_then(|p| p.receiver);
                        if let Ok(sig) = self.resolve_sig(
                            decl,
                            &tb.module,
                            Some(self_ty),
                            &[],
                            &HashMap::new(),
                        ) {
                            let params: Vec<String> = sig
                                .params
                                .iter()
                                .skip(if recv.is_some() { 1 } else { 0 })
                                .map(|p| format!("{}: {}", p.name, p.ty))
                                .collect();
                            let ret = sig.ret.to_string();
                            seen.insert(decl.name.name.clone());
                            out.push(MethodInfo {
                                name: decl.name.name.clone(),
                                detail: Self::fn_signature_text(
                                    &decl.name.name,
                                    &params,
                                    &sig.ret,
                                ),
                                params,
                                ret,
                                receiver: "dyn".to_string(),
                                documentation: format!(
                                    "trait method from `{}`",
                                    trait_path
                                ),
                            });
                        }
                    }
                }
            }
            return out;
        }

        let impls = self.impls.clone();
        for (block, module) in &impls {
            let impl_generics = generic_names_from_block(block);
            let base_subst: HashMap<String, Ty> = impl_generics
                .iter()
                .map(|g| (g.clone(), Ty::Param(g.clone())))
                .collect();
            let Ok(pattern_self) =
                self.resolve_type_in(&block.self_ty, &base_subst, module, None)
            else {
                continue;
            };
            let mut subst = HashMap::new();
            if self.unify(&pattern_self, self_ty, &mut subst).is_err() {
                continue;
            }
            let mut own_methods: HashSet<String> = HashSet::new();
            for item in &block.items {
                let ItemKind::Fn(decl) = &item.kind else {
                    continue;
                };
                let recv = decl.params.first().and_then(|p| p.receiver);
                let Ok(sig) = self.resolve_sig(
                    decl,
                    module,
                    Some(self_ty),
                    &impl_generics,
                    &HashMap::new(),
                ) else {
                    continue;
                };
                let params: Vec<String> = sig
                    .params
                    .iter()
                    .skip(if recv.is_some() { 1 } else { 0 })
                    .map(|p| format!("{}: {}", p.name, p.ty.substitute(&subst)))
                    .collect();
                let ret_ty = sig.ret.substitute(&subst);
                own_methods.insert(decl.name.name.clone());
                if seen.insert(decl.name.name.clone()) {
                    let doc = match &block.trait_path {
                        Some(tp) => format!(
                            "trait method `{}` from `{}`",
                            decl.name.name,
                            tp.display()
                        ),
                        None => format!("inherent method on `{}`", self_ty),
                    };
                    out.push(MethodInfo {
                        name: decl.name.name.clone(),
                        detail: Self::fn_signature_text(
                            &decl.name.name,
                            &params,
                            &ret_ty,
                        ),
                        params,
                        ret: ret_ty.to_string(),
                        receiver: match recv {
                            Some(Receiver::Ref) => "&self".to_string(),
                            Some(Receiver::RefMut) => "&mut self".to_string(),
                            Some(Receiver::Value) => "self".to_string(),
                            None => "associated fn".to_string(),
                        },
                        documentation: doc,
                    });
                }
            }
            // Default methods from the trait declaration.
            if let Some(tp) = &block.trait_path {
                if let Ok(Decl::Trait(trait_path)) = self.resolve_decl_path(module, tp) {
                    if let Some(tb) = self.trait_bases.get(&trait_path).cloned() {
                        for item in &tb.decl.items {
                            let ItemKind::Fn(decl) = &item.kind else {
                                continue;
                            };
                            if decl.body.is_none()
                                || own_methods.contains(&decl.name.name)
                                || seen.contains(&decl.name.name)
                            {
                                continue;
                            }
                            let recv = decl.params.first().and_then(|p| p.receiver);
                            let Ok(sig) = self.resolve_sig(
                                decl,
                                &tb.module,
                                Some(self_ty),
                                &[],
                                &HashMap::new(),
                            ) else {
                                continue;
                            };
                            let params: Vec<String> = sig
                                .params
                                .iter()
                                .skip(if recv.is_some() { 1 } else { 0 })
                                .map(|p| format!("{}: {}", p.name, p.ty))
                                .collect();
                            let ret_ty = sig.ret.clone();
                            seen.insert(decl.name.name.clone());
                            out.push(MethodInfo {
                                name: decl.name.name.clone(),
                                detail: Self::fn_signature_text(
                                    &decl.name.name,
                                    &params,
                                    &ret_ty,
                                ),
                                params,
                                ret: ret_ty.to_string(),
                                receiver: "default method".to_string(),
                                documentation: format!(
                                    "default method from trait `{}`",
                                    trait_path
                                ),
                            });
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

// ---------------------------------------------------------------------------
// Free helpers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// User-defined macro expansion helpers
// ---------------------------------------------------------------------------

const MAX_MACRO_DEPTH: usize = 8;

#[derive(Clone, Debug)]
struct MacroBind {
    kind: String,
    tokens: Vec<MacroTree>,
    repeated: bool,
    iterations: Vec<MacroBind>,
}

struct MacroRep {
    inner: Vec<MacroTree>,
    separator: Option<TokenKind>,
    min_count: usize,
    next: usize,
}

fn macro_detect_rep(pats: &[MacroTree], p: usize) -> Option<MacroRep> {
    match pats.get(p) {
        Some(MacroTree::Token(TokenKind::Dollar, _)) => {}
        _ => return None,
    }
    let inner = match pats.get(p + 1) {
        Some(MacroTree::Group(_, children, _)) => children.clone(),
        _ => return None,
    };
    let mut q = p + 2;
    if let Some(MacroTree::Token(kind, _)) = pats.get(q) {
        if matches!(kind, TokenKind::Star) || matches!(kind, TokenKind::Plus) {
            return Some(MacroRep {
                inner,
                separator: None,
                min_count: if matches!(kind, TokenKind::Plus) { 1 } else { 0 },
                next: q + 1,
            });
        }
    }
    let separator = match pats.get(q) {
        Some(MacroTree::Token(kind, _)) => kind.clone(),
        _ => return None,
    };
    q += 1;
    match pats.get(q) {
        Some(MacroTree::Token(TokenKind::Star, _)) => Some(MacroRep {
            inner,
            separator: Some(separator),
            min_count: 0,
            next: q + 1,
        }),
        Some(MacroTree::Token(TokenKind::Plus, _)) => Some(MacroRep {
            inner,
            separator: Some(separator),
            min_count: 1,
            next: q + 1,
        }),
        _ => None,
    }
}

fn macro_collect_meta_decls(pats: &[MacroTree], out: &mut Vec<String>) {
    let mut i = 0usize;
    while i < pats.len() {
        if let (
            Some(MacroTree::Token(TokenKind::Dollar, _)),
            Some(MacroTree::Token(TokenKind::Ident(name), _)),
            Some(MacroTree::Token(TokenKind::Colon, _)),
            Some(MacroTree::Token(TokenKind::Ident(_), _)),
        ) = (pats.get(i), pats.get(i + 1), pats.get(i + 2), pats.get(i + 3))
        {
            if !out.iter().any(|n| n == name) {
                out.push(name.clone());
            }
            i += 4;
            continue;
        }
        if let Some(MacroTree::Group(_, children, _)) = pats.get(i) {
            macro_collect_meta_decls(children, out);
        }
        i += 1;
    }
}

fn macro_collect_template_metas(template: &[MacroTree], out: &mut Vec<String>) {
    let mut i = 0usize;
    while i < template.len() {
        if matches!(template.get(i), Some(MacroTree::Token(TokenKind::Dollar, _))) {
            if let Some(MacroTree::Token(TokenKind::Ident(name), _)) = template.get(i + 1) {
                if !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
                i += 2;
                continue;
            }
        }
        if let Some(MacroTree::Group(_, children, _)) = template.get(i) {
            macro_collect_template_metas(children, out);
        }
        i += 1;
    }
}

fn macro_match_rule(pattern: &MacroTree, input: &[MacroTree]) -> Option<HashMap<String, MacroBind>> {
    let MacroTree::Group(_, pats, _) = pattern else {
        return None;
    };
    let mut binds = HashMap::new();
    let mut pos = 0usize;
    if macro_match_seq(pats, input, &mut pos, &mut binds) && pos == input.len() {
        Some(binds)
    } else {
        None
    }
}

fn macro_match_seq(
    pats: &[MacroTree],
    input: &[MacroTree],
    pos: &mut usize,
    binds: &mut HashMap<String, MacroBind>,
) -> bool {
    if pats.is_empty() {
        return *pos == input.len();
    }
    let mut p = 0usize;
    while p < pats.len() {
        if let Some(rep) = macro_detect_rep(pats, p) {
            let acc: HashMap<String, Vec<MacroBind>> = HashMap::new();
            match macro_match_repeat(
                &rep.inner,
                rep.separator.as_ref(),
                rep.min_count,
                &pats[rep.next..],
                input,
                *pos,
                binds,
                &acc,
                0,
            ) {
                Some((next_pos, next_binds)) => {
                    *pos = next_pos;
                    *binds = next_binds;
                    return true;
                }
                None => return false,
            }
        }
        let meta = match (&pats[p], pats.get(p + 1), pats.get(p + 2), pats.get(p + 3)) {
            (
                MacroTree::Token(TokenKind::Dollar, _),
                Some(MacroTree::Token(TokenKind::Ident(name), _)),
                Some(MacroTree::Token(TokenKind::Colon, _)),
                Some(MacroTree::Token(TokenKind::Ident(kind), _)),
            ) => Some((name.clone(), kind.clone())),
            _ => None,
        };
        if let Some((name, kind)) = meta {
            p += 4;
            let saved = binds.get(&name).cloned();
            if kind == "ident" {
                if *pos >= input.len() {
                    return false;
                }
                if !matches!(input[*pos], MacroTree::Token(TokenKind::Ident(_), _)) {
                    return false;
                }
            }
            if kind == "block" && *pos < input.len() {
                if !matches!(input[*pos], MacroTree::Group(Delim::Brace, _, _)) {
                    return false;
                }
            }
            for end in (*pos + 1)..=input.len() {
                while end > *pos + 1 && (kind == "ident" || kind == "tt" || kind == "block") {
                    break;
                }
                if (kind == "ident" || kind == "tt" || kind == "block") && end != *pos + 1 {
                    break;
                }
                binds.insert(
                    name.clone(),
                    MacroBind {
                        kind: kind.clone(),
                        tokens: input[*pos..end].to_vec(),
                        repeated: false,
                        iterations: Vec::new(),
                    },
                );
                let mut next_pos = end;
                if macro_match_seq(&pats[p..], input, &mut next_pos, binds) {
                    *pos = next_pos;
                    return true;
                }
            }
            match saved {
                Some(v) => {
                    binds.insert(name, v);
                }
                None => {
                    binds.remove(&name);
                }
            }
            return false;
        }
        if *pos >= input.len() {
            return false;
        }
        let ok = match (&pats[p], &input[*pos]) {
            (MacroTree::Token(a, _), MacroTree::Token(b, _)) => a == b,
            (MacroTree::Group(_, a, _), MacroTree::Group(_, b, _)) => {
                let mut sub_pos = 0usize;
                let mut sub_binds = binds.clone();
                if macro_match_seq(a, b, &mut sub_pos, &mut sub_binds) && sub_pos == b.len() {
                    *binds = sub_binds;
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if !ok {
            return false;
        }
        *pos += 1;
        p += 1;
    }
    true
}

fn macro_match_repeat(
    inner: &[MacroTree],
    separator: Option<&TokenKind>,
    min_count: usize,
    rest: &[MacroTree],
    input: &[MacroTree],
    pos: usize,
    outer_binds: &HashMap<String, MacroBind>,
    acc: &HashMap<String, Vec<MacroBind>>,
    count: usize,
) -> Option<(usize, HashMap<String, MacroBind>)> {
    let mut declared: Vec<String> = Vec::new();
    macro_collect_meta_decls(inner, &mut declared);
    if count >= min_count {
        let mut trial = outer_binds.clone();
        for (name, values) in acc {
            if let Some(first) = values.first() {
                if !values.is_empty() {
                    trial.insert(
                        name.clone(),
                        MacroBind {
                            kind: first.kind.clone(),
                            tokens: Vec::new(),
                            repeated: true,
                            iterations: values.clone(),
                        },
                    );
                }
            }
        }
        for name in &declared {
            if !trial.contains_key(name) {
                trial.insert(
                    name.clone(),
                    MacroBind {
                        kind: String::from("tt"),
                        tokens: Vec::new(),
                        repeated: true,
                        iterations: Vec::new(),
                    },
                );
            }
        }
        let mut next_pos = pos;
        if macro_match_seq(rest, input, &mut next_pos, &mut trial) {
            return Some((next_pos, trial));
        }
    }

    let iter_start = if count == 0 {
        pos
    } else if let Some(sep) = separator {
        if pos >= input.len() {
            return None;
        }
        match &input[pos] {
            MacroTree::Token(token, _) if token == sep => pos + 1,
            _ => return None,
        }
    } else {
        pos
    };

    for end in (iter_start + 1)..=input.len() {
        let slice = &input[iter_start..end];
        let mut iter_binds = outer_binds.clone();
        let mut sub_pos = 0usize;
        if !macro_match_seq(inner, slice, &mut sub_pos, &mut iter_binds)
            || sub_pos != slice.len()
        {
            continue;
        }
        let mut next_acc = acc.clone();
        let mut ok = true;
        for name in &declared {
            match iter_binds.get(name) {
                Some(bound) => {
                    next_acc.entry(name.clone()).or_default().push(bound.clone());
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        if let Some(result) = macro_match_repeat(
            inner,
            separator,
            min_count,
            rest,
            input,
            end,
            outer_binds,
            &next_acc,
            count + 1,
        ) {
            return Some(result);
        }
    }
    None
}

fn macro_repeat_count(
    binds: &HashMap<String, MacroBind>,
    name: &str,
    path: &[usize],
) -> std::result::Result<Option<usize>, String> {
    let Some(root) = binds.get(name) else {
        return Ok(None);
    };
    if !root.repeated {
        return Ok(None);
    }
    let mut current = root;
    for idx in path {
        if !current.repeated {
            return Ok(None);
        }
        current = match current.iterations.get(*idx) {
            Some(item) => item,
            None => {
                return Err(format!(
                    "repeated metavariable `${}` index out of range",
                    name
                ))
            }
        };
    }
    if current.repeated {
        Ok(Some(current.iterations.len()))
    } else {
        Ok(None)
    }
}

fn macro_expand_template(
    tree: &MacroTree,
    binds: &HashMap<String, MacroBind>,
    path: &[usize],
    call_span: Span,
) -> Result<MacroTree> {
    match tree {
        MacroTree::Token(kind, _) => Ok(MacroTree::Token(kind.clone(), call_span)),
        MacroTree::Group(delim, children, _) => {
            let mut out = Vec::new();
            let mut i = 0usize;
            while i < children.len() {
                if let Some(rep) = macro_detect_rep(children, i) {
                    let mut names: Vec<String> = Vec::new();
                    macro_collect_template_metas(&rep.inner, &mut names);
                    let mut repeat_count: Option<usize> = None;
                    for name in &names {
                        let count = macro_repeat_count(binds, name, path)
                            .map_err(|message| Diagnostic::error(message, call_span))?;
                        if let Some(count) = count {
                            if let Some(existing) = repeat_count {
                                if existing != count {
                                    return Err(Diagnostic::error(
                                        "repeated metavariables in the same template group have different lengths",
                                        call_span,
                                    ));
                                }
                            } else {
                                repeat_count = Some(count);
                            }
                        }
                    }
                    let count = match repeat_count {
                        Some(n) => n,
                        None => {
                            return Err(Diagnostic::error(
                                "template repetition does not reference a repeated metavariable",
                                call_span,
                            ))
                        }
                    };
                    for idx in 0..count {
                        if idx > 0 {
                            if let Some(sep) = &rep.separator {
                                out.push(MacroTree::Token(sep.clone(), call_span));
                            }
                        }
                        let mut next_path = path.to_vec();
                        next_path.push(idx);
                        let group = MacroTree::Group(
                            *delim,
                            rep.inner.clone(),
                            call_span,
                        );
                        let expanded =
                            macro_expand_template(&group, binds, &next_path, call_span)?;
                        if let MacroTree::Group(_, expanded_children, _) = expanded {
                            out.extend(expanded_children);
                        }
                    }
                    i = rep.next;
                    continue;
                }
                if let MacroTree::Token(TokenKind::Dollar, _) = &children[i] {
                    if let Some(MacroTree::Token(TokenKind::Ident(name), _)) =
                        children.get(i + 1)
                    {
                        if let Some(bound) = binds.get(name) {
                            let mut selected = bound;
                            if bound.repeated {
                                for idx in path {
                                    if !selected.repeated {
                                        break;
                                    }
                                    selected = match selected.iterations.get(*idx) {
                                        Some(item) => item,
                                        None => {
                                            return Err(Diagnostic::error(
                                                format!(
                                                    "repeated metavariable `${}` index out of range",
                                                    name
                                                ),
                                                call_span,
                                            ))
                                        }
                                    };
                                }
                                if selected.repeated {
                                    return Err(Diagnostic::error(
                                        format!(
                                            "repeated metavariable `${}` used outside repetition",
                                            name
                                        ),
                                        call_span,
                                    ));
                                }
                            }
                            if selected.kind == "expr" {
                                out.push(MacroTree::Group(
                                    Delim::Paren,
                                    selected.tokens.clone(),
                                    call_span,
                                ));
                            } else {
                                out.extend(selected.tokens.iter().cloned());
                            }
                            i += 2;
                            continue;
                        }
                        return Err(Diagnostic::error(
                            format!("unbound macro metavariable `${}`", name),
                            call_span,
                        ));
                    }
                }
                out.push(macro_expand_template(
                    &children[i],
                    binds,
                    path,
                    call_span,
                )?);
                i += 1;
            }
            Ok(MacroTree::Group(*delim, out, call_span))
        }
    }
}

fn macro_tree_to_tokens(tree: &MacroTree, out: &mut Vec<Token>) {
    match tree {
        MacroTree::Token(kind, span) => out.push(Token::new(kind.clone(), *span)),
        MacroTree::Group(delim, children, span) => {
            let (open, close) = match delim {
                Delim::Paren => (TokenKind::LParen, TokenKind::RParen),
                Delim::Bracket => (TokenKind::LBracket, TokenKind::RBracket),
                Delim::Brace => (TokenKind::LBrace, TokenKind::RBrace),
            };
            out.push(Token::new(open, *span));
            for child in children {
                macro_tree_to_tokens(child, out);
            }
            out.push(Token::new(close, *span));
        }
    }
}

fn is_builtin_macro(name: &str) -> bool {
    matches!(
        name,
        "println"
            | "print"
            | "eprintln"
            | "eprint"
            | "format"
            | "vec"
            | "panic"
            | "assert"
            | "assert_eq"
            | "assert_ne"
    )
}

fn macro_stamp_ident(ident: &Ident, call: Span) -> Ident {
    Ident {
        name: ident.name.clone(),
        span: call,
    }
}

fn macro_stamp_path(path: &Path, call: Span) -> Path {
    Path {
        leading_colons: path.leading_colons,
        segments: path
            .segments
            .iter()
            .map(|s| macro_stamp_ident(s, call))
            .collect(),
    }
}

/// Rewrite a macro body for one expansion: body-originated nodes are
/// re-spanned to `call`, and parameter references are replaced by the
/// corresponding argument expressions (whose spans are left untouched).
/// Inner binders (`let`, patterns, closure parameters, loop variables) shadow
/// parameters lexically.
fn macro_subst_block(block: &Block, env: &HashMap<String, Expr>, call: Span) -> Block {
    let mut local = env.clone();
    let mut stmts = Vec::with_capacity(block.stmts.len());
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { attrs, pat, ty, init, .. } => {
                let init = init
                    .as_ref()
                    .map(|e| macro_subst_expr(e, &local, call));
                let ty = ty.as_ref().map(|t| macro_subst_type(t, &local, call));
                let new_pat = macro_stamp_pat(pat, call);
                let mut bound = Vec::new();
                pattern_bound_names(pat, &mut bound);
                for name in bound {
                    local.remove(&name);
                }
                stmts.push(Stmt::Let {
                    attrs: attrs.clone(),
                    pat: new_pat,
                    ty,
                    init,
                    span: call,
                });
            }
            Stmt::Expr { expr, semi } => {
                stmts.push(Stmt::Expr {
                    expr: macro_subst_expr(expr, &local, call),
                    semi: *semi,
                });
            }
            Stmt::Defer { body, .. } => {
                stmts.push(Stmt::Defer {
                    body: macro_subst_block(body, &local, call),
                    span: call,
                });
            }
            Stmt::Item(item) => {
                let mut item = item.clone();
                item.span = call;
                stmts.push(Stmt::Item(item));
            }
        }
    }
    Block {
        stmts,
        span: call,
    }
}

fn macro_subst_call_args(
    args: &[CallArg],
    env: &HashMap<String, Expr>,
    call: Span,
) -> Vec<CallArg> {
    args.iter()
        .map(|arg| CallArg {
            name: arg.name.as_ref().map(|n| macro_stamp_ident(n, call)),
            value: macro_subst_expr(&arg.value, env, call),
        })
        .collect()
}

fn macro_subst_generic_arg(
    arg: &GenericArg,
    env: &HashMap<String, Expr>,
    call: Span,
) -> GenericArg {
    match arg {
        GenericArg::Type(t) => GenericArg::Type(macro_subst_type(t, env, call)),
        GenericArg::Lifetime(l) => GenericArg::Lifetime(l.clone()),
        GenericArg::Const(e) => GenericArg::Const(macro_subst_expr(e, env, call)),
    }
}

fn macro_subst_type(ty: &TypeExpr, env: &HashMap<String, Expr>, call: Span) -> TypeExpr {
    use TypeExprKind::*;
    let kind = match &ty.kind {
        Path { path, args } => Path {
            path: macro_stamp_path(path, call),
            args: args
                .iter()
                .map(|a| macro_subst_generic_arg(a, env, call))
                .collect(),
        },
        Ref {
            mutable,
            lifetime,
            inner,
        } => Ref {
            mutable: *mutable,
            lifetime: lifetime.clone(),
            inner: Box::new(macro_subst_type(inner, env, call)),
        },
        RawPtr { mutable, inner } => RawPtr {
            mutable: *mutable,
            inner: Box::new(macro_subst_type(inner, env, call)),
        },
        Array { elem, len } => Array {
            elem: Box::new(macro_subst_type(elem, env, call)),
            len: len
                .as_ref()
                .map(|e| Box::new(macro_subst_expr(e, env, call))),
        },
        Slice(inner) => Slice(Box::new(macro_subst_type(inner, env, call))),
        Tuple(items) => Tuple(
            items
                .iter()
                .map(|t| macro_subst_type(t, env, call))
                .collect(),
        ),
        FnPtr { params, ret } => FnPtr {
            params: params
                .iter()
                .map(|p| macro_subst_type(p, env, call))
                .collect(),
            ret: Box::new(macro_subst_type(ret, env, call)),
        },
        Dyn(path) => Dyn(macro_stamp_path(path, call)),
        Infer => Infer,
        Never => Never,
        Unit => Unit,
    };
    TypeExpr { kind, span: call }
}

fn macro_subst_expr(expr: &Expr, env: &HashMap<String, Expr>, call: Span) -> Expr {
    if let ExprKind::Path(path) = &expr.kind {
        if !path.leading_colons && path.segments.len() == 1 {
            if let Some(arg) = env.get(&path.segments[0].name) {
                return arg.clone();
            }
        }
    }
    use ExprKind::*;
    let kind = match &expr.kind {
        Int { value, suffix } => Int {
            value: *value,
            suffix: suffix.clone(),
        },
        Float { value, suffix } => Float {
            value: *value,
            suffix: suffix.clone(),
        },
        Str(s) => Str(s.clone()),
        CStr(s) => CStr(s.clone()),
        Char(c) => Char(*c),
        Bool(b) => Bool(*b),
        Path(path) => Path(macro_stamp_path(path, call)),
        Unary { op, expr } => Unary {
            op: *op,
            expr: Box::new(macro_subst_expr(expr, env, call)),
        },
        Binary { op, lhs, rhs } => Binary {
            op: *op,
            lhs: Box::new(macro_subst_expr(lhs, env, call)),
            rhs: Box::new(macro_subst_expr(rhs, env, call)),
        },
        Assign { op, target, value } => Assign {
            op: *op,
            target: Box::new(macro_subst_expr(target, env, call)),
            value: Box::new(macro_subst_expr(value, env, call)),
        },
        Cast { expr, ty } => Cast {
            expr: Box::new(macro_subst_expr(expr, env, call)),
            ty: macro_subst_type(ty, env, call),
        },
        Call { callee, args } => Call {
            callee: Box::new(macro_subst_expr(callee, env, call)),
            args: macro_subst_call_args(args, env, call),
        },
        MethodCall {
            receiver,
            method,
            generic_args,
            args,
        } => MethodCall {
            receiver: Box::new(macro_subst_expr(receiver, env, call)),
            method: macro_stamp_ident(method, call),
            generic_args: generic_args
                .iter()
                .map(|a| macro_subst_generic_arg(a, env, call))
                .collect(),
            args: macro_subst_call_args(args, env, call),
        },
        Field { base, field } => Field {
            base: Box::new(macro_subst_expr(base, env, call)),
            field: macro_stamp_ident(field, call),
        },
        Index { base, index } => Index {
            base: Box::new(macro_subst_expr(base, env, call)),
            index: Box::new(macro_subst_expr(index, env, call)),
        },
        Ref { mutable, expr } => Ref {
            mutable: *mutable,
            expr: Box::new(macro_subst_expr(expr, env, call)),
        },
        Deref(expr) => Deref(Box::new(macro_subst_expr(expr, env, call))),
        If {
            cond,
            then_branch,
            else_branch,
        } => If {
            cond: Box::new(macro_subst_expr(cond, env, call)),
            then_branch: macro_subst_block(then_branch, env, call),
            else_branch: else_branch
                .as_ref()
                .map(|e| Box::new(macro_subst_expr(e, env, call))),
        },
        Match { scrutinee, arms } => {
            let arms: Vec<MatchArm> = arms
                .iter()
                .map(|arm| {
                    let mut bound = Vec::new();
                    for p in &arm.pats {
                        pattern_bound_names(p, &mut bound);
                    }
                    let mut arm_env = env.clone();
                    for name in bound {
                        arm_env.remove(&name);
                    }
                    MatchArm {
                        pats: arm.pats.iter().map(|p| macro_stamp_pat(p, call)).collect(),
                        guard: arm
                            .guard
                            .as_ref()
                            .map(|g| macro_subst_expr(g, &arm_env, call)),
                        body: macro_subst_expr(&arm.body, &arm_env, call),
                    }
                })
                .collect();
            Match {
                scrutinee: Box::new(macro_subst_expr(scrutinee, env, call)),
                arms,
            }
        }
        Block(block) => Block(macro_subst_block(block, env, call)),
        While { cond, body } => While {
            cond: Box::new(macro_subst_expr(cond, env, call)),
            body: macro_subst_block(body, env, call),
        },
        Loop { body } => Loop {
            body: macro_subst_block(body, env, call),
        },
        For { pat, iter, body } => {
            let iter = Box::new(macro_subst_expr(iter, env, call));
            let new_pat = macro_stamp_pat(pat, call);
            let mut bound = Vec::new();
            pattern_bound_names(pat, &mut bound);
            let mut body_env = env.clone();
            for name in bound {
                body_env.remove(&name);
            }
            For {
                pat: new_pat,
                iter,
                body: macro_subst_block(body, &body_env, call),
            }
        }
        Range {
            start,
            end,
            inclusive,
        } => Range {
            start: start
                .as_ref()
                .map(|e| Box::new(macro_subst_expr(e, env, call))),
            end: end
                .as_ref()
                .map(|e| Box::new(macro_subst_expr(e, env, call))),
            inclusive: *inclusive,
        },
        StructLit { path, fields, rest } => StructLit {
            path: macro_stamp_path(path, call),
            fields: fields
                .iter()
                .map(|(name, value)| {
                    (
                        macro_stamp_ident(name, call),
                        macro_subst_expr(value, env, call),
                    )
                })
                .collect(),
            rest: rest
                .as_ref()
                .map(|e| Box::new(macro_subst_expr(e, env, call))),
        },
        Tuple(items) => Tuple(
            items
                .iter()
                .map(|e| macro_subst_expr(e, env, call))
                .collect(),
        ),
        Array(items) => Array(
            items
                .iter()
                .map(|e| macro_subst_expr(e, env, call))
                .collect(),
        ),
        RepeatArray { value, len } => RepeatArray {
            value: Box::new(macro_subst_expr(value, env, call)),
            len: Box::new(macro_subst_expr(len, env, call)),
        },
        MacroCall {
            path,
            args,
            delimiter,
            tokens,
        } => MacroCall {
            path: macro_stamp_path(path, call),
            args: args
                .iter()
                .map(|e| macro_subst_expr(e, env, call))
                .collect(),
            delimiter: *delimiter,
            tokens: tokens.clone(),
        },
        Closure { params, ret, body } => {
            let mut bound = Vec::new();
            let params: Vec<ClosureParam> = params
                .iter()
                .map(|p| {
                    pattern_bound_names(&p.pat, &mut bound);
                    ClosureParam {
                        pat: macro_stamp_pat(&p.pat, call),
                        ty: p.ty.as_ref().map(|t| macro_subst_type(t, env, call)),
                    }
                })
                .collect();
            let mut body_env = env.clone();
            for name in bound {
                body_env.remove(&name);
            }
            Closure {
                params,
                ret: ret.as_ref().map(|t| macro_subst_type(t, env, call)),
                body: Box::new(macro_subst_expr(body, &body_env, call)),
            }
        }
        Return(value) => Return(
            value
                .as_ref()
                .map(|e| Box::new(macro_subst_expr(e, env, call))),
        ),
        Break(value) => Break(
            value
                .as_ref()
                .map(|e| Box::new(macro_subst_expr(e, env, call))),
        ),
        Continue => Continue,
        Try(expr) => Try(Box::new(macro_subst_expr(expr, env, call))),
        Await(expr) => Await(Box::new(macro_subst_expr(expr, env, call))),
        UnsafeBlock(block) => UnsafeBlock(macro_subst_block(block, env, call)),
        Unit => Unit,
    };
    Expr { kind, span: call }
}

fn macro_stamp_pat(pat: &Pat, call: Span) -> Pat {
    use PatKind::*;
    let kind = match &pat.kind {
        Wild => Wild,
        Binding { name, mutable } => Binding {
            name: macro_stamp_ident(name, call),
            mutable: *mutable,
        },
        Literal(lit) => Literal(lit.clone()),
        Path(path) => Path(macro_stamp_path(path, call)),
        TupleStruct { path, items } => TupleStruct {
            path: macro_stamp_path(path, call),
            items: items.iter().map(|p| macro_stamp_pat(p, call)).collect(),
        },
        Tuple(items) => Tuple(items.iter().map(|p| macro_stamp_pat(p, call)).collect()),
        Struct { path, fields, rest } => Struct {
            path: macro_stamp_path(path, call),
            fields: fields
                .iter()
                .map(|(name, sub)| {
                    (
                        macro_stamp_ident(name, call),
                        sub.as_ref().map(|p| macro_stamp_pat(p, call)),
                    )
                })
                .collect(),
            rest: *rest,
        },
        Range {
            start,
            end,
            inclusive,
        } => Range {
            start: start.as_ref().map(|p| Box::new(macro_stamp_pat(p, call))),
            end: end.as_ref().map(|p| Box::new(macro_stamp_pat(p, call))),
            inclusive: *inclusive,
        },
        Or(items) => Or(items.iter().map(|p| macro_stamp_pat(p, call)).collect()),
    };
    Pat { kind, span: call }
}

fn pattern_bound_names(pat: &Pat, out: &mut Vec<String>) {
    match &pat.kind {
        PatKind::Binding { name, .. } => out.push(name.name.clone()),
        PatKind::TupleStruct { items, .. } | PatKind::Tuple(items) | PatKind::Or(items) => {
            for item in items {
                pattern_bound_names(item, out);
            }
        }
        PatKind::Struct { fields, .. } => {
            for (name, sub) in fields {
                match sub {
                    Some(p) => pattern_bound_names(p, out),
                    None => out.push(name.name.clone()),
                }
            }
        }
        PatKind::Range { start, end, .. } => {
            if let Some(s) = start {
                pattern_bound_names(s, out);
            }
            if let Some(e) = end {
                pattern_bound_names(e, out);
            }
        }
        PatKind::Wild | PatKind::Literal(_) | PatKind::Path(_) => {}
    }
}

fn has_attr(attrs: &[Attr], name: &str) -> bool {
    attrs.iter().any(|a| a.name.last().map(|s| s.name == name).unwrap_or(false))
}

fn has_repr_packed(attrs: &[Attr]) -> bool {
    attrs.iter().any(|attr| {
        if attr.name.last().map(|s| s.name.as_str()) != Some("repr") {
            return false;
        }
        attr.args.iter().any(|arg| match arg {
            AttrArg::Ident(name) => name == "packed",
            AttrArg::Str(name) => name == "packed",
            _ => false,
        })
    })
}

fn is_place_expr(e: &TExpr) -> bool {
    matches!(
        e.kind,
        TExprKind::Var(_)
            | TExprKind::Field { .. }
            | TExprKind::TupleField { .. }
            | TExprKind::Index { .. }
            | TExprKind::VecIndex { .. }
            | TExprKind::Deref(_)
    )
}

fn tpat_has_binding(pat: &TPat) -> bool {
    match pat {
        TPat::Binding { .. } => true,
        TPat::Enum { fields, .. } => fields.iter().any(tpat_has_binding),
        TPat::Any { field, .. } => field.as_deref().map(tpat_has_binding).unwrap_or(false),
        TPat::Tuple(items) => items.iter().any(tpat_has_binding),
        TPat::Struct { fields, .. } => fields.iter().any(|(_, p)| tpat_has_binding(p)),
        TPat::Or(alts) => alts.iter().any(tpat_has_binding),
        _ => false,
    }
}

fn pat_has_owned_binding(pat: &TPat, is_copy: &dyn Fn(&Ty) -> bool) -> bool {
    match pat {
        TPat::Binding { ty, by_ref, .. } => !*by_ref && !is_copy(ty),
        TPat::Enum { fields, .. } | TPat::Tuple(fields) => {
            fields.iter().any(|p| pat_has_owned_binding(p, is_copy))
        }
        TPat::Struct { fields, .. } => fields
            .iter()
            .any(|(_, p)| pat_has_owned_binding(p, is_copy)),
        TPat::Any { field, .. } => match field {
            Some(p) => pat_has_owned_binding(p, is_copy),
            None => false,
        },
        TPat::Or(alts) => alts.iter().any(|p| pat_has_owned_binding(p, is_copy)),
        _ => false,
    }
}

fn root_var(e: &TExpr) -> Option<String> {    match &e.kind {
        TExprKind::Var(name) => Some(name.clone()),
        TExprKind::Field { base, .. }
        | TExprKind::TupleField { base, .. }
        | TExprKind::Index { base, .. } => root_var(base),
        TExprKind::VecIndex { vec, .. } => root_var(vec),
        _ => None,
    }
}

fn trait_is_drop_path(path: &Path) -> bool {
    path.segments
        .last()
        .map(|s| s.name == "Drop")
        .unwrap_or(false)
}

fn builtin_trait(path: &str) -> bool {
    let name = path.rsplit("::").next().unwrap_or(path);
    matches!(
        name,
        "Send"
            | "Sync"
            | "Copy"
            | "Clone"
            | "Debug"
            | "Display"
            | "Default"
            | "PartialEq"
            | "Eq"
            | "Hash"
            | "Drop"
            | "Sized"
    )
}

fn int_fits(value: u128, ty: IntTy) -> bool {
    let bits = ty.bit_width();
    if ty.is_signed() {
        if bits >= 128 {
            value <= i128::MAX as u128
        } else {
            value <= (1u128 << (bits - 1)) - 1
        }
    } else if bits >= 128 {
        true
    } else {
        value <= (1u128 << bits) - 1
    }
}

fn fits_int(v: i128, ty: IntTy) -> bool {
    let bits = ty.bit_width();
    if ty.is_signed() {
        if bits >= 128 {
            true
        } else {
            let min = -(1i128 << (bits - 1));
            let max = (1i128 << (bits - 1)) - 1;
            v >= min && v <= max
        }
    } else if v < 0 {
        false
    } else if bits >= 128 {
        true
    } else {
        v <= (1i128 << bits) - 1
    }
}

fn truncate_int(v: i128, ty: IntTy) -> i128 {
    let bits = ty.bit_width();
    if bits >= 128 {
        return v;
    }
    let mask = (1u128 << bits) - 1;
    let raw = (v as u128) & mask;
    if ty.is_signed() && raw & (1u128 << (bits - 1)) != 0 {
        (raw as i128).wrapping_sub(1i128 << bits)
    } else {
        raw as i128
    }
}

fn flatten_fields(fields: &FieldList) -> (Vec<(String, TypeExpr)>, bool) {
    match fields {
        FieldList::Named(list) => (
            list.iter()
                .map(|f| {
                    (
                        f.name.as_ref().map(|n| n.name.clone()).unwrap_or_default(),
                        f.ty.clone(),
                    )
                })
                .collect(),
            false,
        ),
        FieldList::Tuple(list) => (
            list.iter()
                .enumerate()
                .map(|(i, f)| (i.to_string(), f.ty.clone()))
                .collect(),
            true,
        ),
        FieldList::Unit => (Vec::new(), false),
    }
}

fn field_list_spans(fields: &FieldList) -> Vec<Span> {
    match fields {
        FieldList::Named(list) => list
            .iter()
            .map(|f| f.name.as_ref().map(|n| n.span).unwrap_or_default())
            .collect(),
        FieldList::Tuple(list) => vec![Span::default(); list.len()],
        FieldList::Unit => Vec::new(),
    }
}

fn record_last_use_name(
    name: &str,
    end: usize,
    map: &mut HashMap<String, usize>,
    force_end: bool,
) {
    if force_end {
        map.insert(name.to_string(), usize::MAX);
    } else {
        let entry = map.entry(name.to_string()).or_insert(0);
        if end > *entry {
            *entry = end;
        }
    }
}

fn collect_last_uses_block(block: &Block, map: &mut HashMap<String, usize>, force: bool) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { init, .. } => {
                if let Some(e) = init {
                    collect_last_uses_expr(e, map, force);
                }
            }
            Stmt::Expr { expr, .. } => collect_last_uses_expr(expr, map, force),
            Stmt::Defer { body, .. } => collect_last_uses_block(body, map, true),
            Stmt::Item(_) => {}
        }
    }
}

fn collect_last_uses_expr(expr: &Expr, map: &mut HashMap<String, usize>, force: bool) {
    match &expr.kind {
        ExprKind::Path(path) => {
            if !path.leading_colons && path.segments.len() == 1 {
                record_last_use_name(
                    &path.segments[0].name,
                    expr.span.end,
                    map,
                    force,
                );
            }
        }
        ExprKind::Unary { expr, .. }
        | ExprKind::Cast { expr, .. }
        | ExprKind::Field { base: expr, .. }
        | ExprKind::Deref(expr)
        | ExprKind::Try(expr)
        | ExprKind::Await(expr)
        | ExprKind::Range { start: Some(expr), end: None, .. }
        | ExprKind::Range { start: None, end: Some(expr), .. } => {
            collect_last_uses_expr(expr, map, force);
        }
        ExprKind::Binary { lhs, rhs, .. }
        | ExprKind::Assign {
            target: lhs,
            value: rhs,
            ..
        } => {
            collect_last_uses_expr(lhs, map, force);
            collect_last_uses_expr(rhs, map, force);
        }
        ExprKind::Call { callee, args } => {
            collect_last_uses_expr(callee, map, force);
            for arg in args {
                collect_last_uses_expr(&arg.value, map, force);
            }
        }
        ExprKind::MethodCall {
            receiver,
            args,
            ..
        } => {
            collect_last_uses_expr(receiver, map, force);
            for arg in args {
                collect_last_uses_expr(&arg.value, map, force);
            }
        }
        ExprKind::Index { base, index } => {
            collect_last_uses_expr(base, map, force);
            collect_last_uses_expr(index, map, force);
        }
        ExprKind::Ref { expr, .. } => collect_last_uses_expr(expr, map, force),
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_last_uses_expr(cond, map, force);
            collect_last_uses_block(then_branch, map, force);
            if let Some(e) = else_branch {
                collect_last_uses_expr(e, map, force);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_last_uses_expr(scrutinee, map, force);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_last_uses_expr(g, map, force);
                }
                collect_last_uses_expr(&arm.body, map, force);
            }
        }
        ExprKind::Block(block) | ExprKind::UnsafeBlock(block) => {
            collect_last_uses_block(block, map, force);
        }
        ExprKind::While { cond, body } => {
            collect_last_uses_expr(cond, map, force);
            collect_last_uses_block(body, map, force);
        }
        ExprKind::Loop { body } => collect_last_uses_block(body, map, force),
        ExprKind::For { iter, body, .. } => {
            collect_last_uses_expr(iter, map, force);
            collect_last_uses_block(body, map, force);
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_last_uses_expr(s, map, force);
            }
            if let Some(e) = end {
                collect_last_uses_expr(e, map, force);
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for (_, e) in fields {
                collect_last_uses_expr(e, map, force);
            }
            if let Some(r) = rest {
                collect_last_uses_expr(r, map, force);
            }
        }
        ExprKind::Tuple(items) | ExprKind::Array(items) => {
            for e in items {
                collect_last_uses_expr(e, map, force);
            }
        }
        ExprKind::RepeatArray { value, len } => {
            collect_last_uses_expr(value, map, force);
            collect_last_uses_expr(len, map, force);
        }
        ExprKind::MacroCall { args, .. } => {
            for e in args {
                collect_last_uses_expr(e, map, force);
            }
        }
        // Closures cannot capture outer locals; their bodies are analyzed with
        // their own function state when lowered.
        ExprKind::Closure { .. } => {}
        ExprKind::Return(value) | ExprKind::Break(value) => {
            if let Some(e) = value {
                collect_last_uses_expr(e, map, force);
            }
        }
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

fn type_expr_contains_ref(te: &TypeExpr) -> bool {
    match &te.kind {
        TypeExprKind::Ref { .. } => true,
        TypeExprKind::Path { args, .. } => args.iter().any(|a| match a {
            GenericArg::Type(t) => type_expr_contains_ref(t),
            _ => false,
        }),
        TypeExprKind::RawPtr { inner, .. } => type_expr_contains_ref(inner),
        TypeExprKind::Slice(_) => true,
        TypeExprKind::Array { elem, .. } => type_expr_contains_ref(elem),
        TypeExprKind::Tuple(items) => items.iter().any(type_expr_contains_ref),
        TypeExprKind::FnPtr { params, ret } => {
            params.iter().any(type_expr_contains_ref) || type_expr_contains_ref(ret)
        }
        TypeExprKind::Dyn(_)
        | TypeExprKind::Infer
        | TypeExprKind::Never
        | TypeExprKind::Unit => false,
    }
}

fn collect_type_expr_ref_lifetimes(te: &TypeExpr, out: &mut Vec<Option<String>>) {
    match &te.kind {
        TypeExprKind::Ref {
            lifetime, inner, ..
        } => {
            out.push(lifetime.clone());
            collect_type_expr_ref_lifetimes(inner, out);
        }
        TypeExprKind::Path { args, .. } => {
            for a in args {
                if let GenericArg::Type(t) = a {
                    collect_type_expr_ref_lifetimes(t, out);
                }
            }
        }
        TypeExprKind::RawPtr { inner, .. } => {
            collect_type_expr_ref_lifetimes(inner, out);
        }
        TypeExprKind::Array { elem, .. } | TypeExprKind::Slice(elem) => {
            collect_type_expr_ref_lifetimes(elem, out);
        }
        TypeExprKind::Tuple(items) => {
            for item in items {
                collect_type_expr_ref_lifetimes(item, out);
            }
        }
        TypeExprKind::FnPtr { params, ret } => {
            for p in params {
                collect_type_expr_ref_lifetimes(p, out);
            }
            collect_type_expr_ref_lifetimes(ret, out);
        }
        TypeExprKind::Dyn(_)
        | TypeExprKind::Infer
        | TypeExprKind::Never
        | TypeExprKind::Unit => {}
    }
}

fn collect_type_expr_explicit_lifetimes(te: &TypeExpr, out: &mut Vec<String>) {
    match &te.kind {
        TypeExprKind::Ref {
            lifetime, inner, ..
        } => {
            if let Some(l) = lifetime {
                out.push(l.clone());
            }
            collect_type_expr_explicit_lifetimes(inner, out);
        }
        TypeExprKind::Path { args, .. } => {
            for a in args {
                match a {
                    GenericArg::Type(t) => collect_type_expr_explicit_lifetimes(t, out),
                    GenericArg::Lifetime(l) => out.push(l.clone()),
                    GenericArg::Const(_) => {}
                }
            }
        }
        TypeExprKind::RawPtr { inner, .. } => {
            collect_type_expr_explicit_lifetimes(inner, out);
        }
        TypeExprKind::Array { elem, .. } | TypeExprKind::Slice(elem) => {
            collect_type_expr_explicit_lifetimes(elem, out);
        }
        TypeExprKind::Tuple(items) => {
            for item in items {
                collect_type_expr_explicit_lifetimes(item, out);
            }
        }
        TypeExprKind::FnPtr { params, ret } => {
            for p in params {
                collect_type_expr_explicit_lifetimes(p, out);
            }
            collect_type_expr_explicit_lifetimes(ret, out);
        }
        TypeExprKind::Dyn(_)
        | TypeExprKind::Infer
        | TypeExprKind::Never
        | TypeExprKind::Unit => {}
    }
}

fn merge_ref_origins(a: &mut Vec<RefOrigin>, b: Vec<RefOrigin>) {
    for o in b {
        if !a.contains(&o) {
            a.push(o);
        }
    }
}

fn generic_names(g: &Generics) -> Vec<String> {
    g.params.iter().map(|p| p.name.name.clone()).collect()
}

fn generic_names_from_block(b: &ImplBlock) -> Vec<String> {
    generic_names(&b.generics)
}

fn join_path(module: &[String], name: &str) -> String {
    if module.is_empty() {
        name.to_string()
    } else {
        format!("{}::{}", module.join("::"), name)
    }
}

fn mod_key(path: &[String]) -> String {
    path.join("::")
}

fn split_mod_key(key: &str) -> Vec<String> {
    if key.is_empty() {
        Vec::new()
    } else {
        key.split("::").map(|s| s.to_string()).collect()
    }
}

fn mod_display(path: &[String]) -> String {
    if path.is_empty() {
        "crate".to_string()
    } else {
        path.join("::")
    }
}

fn path_span(path: &Path) -> Span {
    path.segments
        .first()
        .map(|s| s.span)
        .unwrap_or_default()
}

fn primitive_type(name: &str) -> Option<Ty> {
    Some(match name {
        "i8" | "c_char" | "c_schar" => Ty::Int(IntTy::I8),
        "i16" | "c_short" => Ty::Int(IntTy::I16),
        "i32" | "c_int" => Ty::Int(IntTy::I32),
        "i64" | "c_longlong" => Ty::Int(IntTy::I64),
        "i128" => Ty::Int(IntTy::I128),
        "u8" | "c_uchar" => Ty::Int(IntTy::U8),
        "u16" | "c_ushort" => Ty::Int(IntTy::U16),
        "u32" | "c_uint" => Ty::Int(IntTy::U32),
        "u64" | "c_ulonglong" => Ty::Int(IntTy::U64),
        "u128" => Ty::Int(IntTy::U128),
        "usize" | "c_size_t" => Ty::Int(IntTy::Usize),
        "isize" | "c_ssize_t" => Ty::Int(IntTy::Isize),
        // C `long` is 32-bit on Windows (LLP64) and 64-bit on Unix (LP64).
        "c_long" => Ty::Int(if cfg!(windows) { IntTy::I32 } else { IntTy::I64 }),
        "c_ulong" => Ty::Int(if cfg!(windows) { IntTy::U32 } else { IntTy::U64 }),
        "f32" | "c_float" => Ty::Float(FloatTy::F32),
        "f64" | "c_double" => Ty::Float(FloatTy::F64),
        "bool" => Ty::Bool,
        "char" => Ty::Char,
        "c_void" => Ty::Unit,
        _ => return None,
    })
}

pub fn sanitize_ident(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => out.push(c),
            ':' => out.push('_'),
            '<' | '>' | ',' | ' ' | '&' | '\'' | '(' | ')' | '[' | ']' | ';' | '*' | '.' | '=' => {
                out.push('_')
            }
            _ => out.push('_'),
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        out.push('_');
    }
    out
}

pub fn c_fn_name(path: &str, generic_args: &[Ty]) -> String {
    let mut s = format!("Iron_{}", sanitize_ident(path));
    for arg in generic_args {
        s.push_str("__");
        s.push_str(&sanitize_ident(&arg.to_string()));
    }
    s
}

pub fn c_type_name(ty: &Ty) -> String {
    format!("Iron_{}", sanitize_ident(&ty.to_string()))
}

fn is_string_like(ty: &Ty) -> bool {
    matches!(ty, Ty::Str | Ty::String)
}

fn is_numeric_pair(a: &Ty, b: &Ty) -> bool {
    a.is_numeric() && b.is_numeric()
}

fn is_true_literal(expr: &Expr) -> bool {
    matches!(expr.kind, ExprKind::Bool(true))
}

fn is_int_literal(expr: &Expr) -> bool {
    matches!(expr.kind, ExprKind::Int { .. })
}

fn is_formattable(ty: &Ty, debug: bool) -> bool {
    match ty {
        Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Char | Ty::Str | Ty::String => true,
        Ty::Ref(_, inner) => is_formattable(inner, debug),
        _ => debug && matches!(ty, Ty::Adt { .. } | Ty::Vec(_) | Ty::Any),
    }
}

fn any_tag(name: &str) -> Option<AnyTag> {
    Some(match name {
        "Int" => AnyTag::Int,
        "Float" => AnyTag::Float,
        "Bool" => AnyTag::Bool,
        "Char" => AnyTag::Char,
        "Str" => AnyTag::Str,
        "String" => AnyTag::String,
        _ => return None,
    })
}

enum RawFormatItem {
    Text(String),
    Arg { debug: bool },
}

fn parse_format_string(fmt: &str, span: Span) -> Result<Vec<RawFormatItem>> {
    let mut items = Vec::new();
    let mut text = String::new();
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => {
                if chars.peek() == Some(&'{') {
                    chars.next();
                    text.push('{');
                } else {
                    if !text.is_empty() {
                        items.push(RawFormatItem::Text(std::mem::take(&mut text)));
                    }
                    let mut spec = String::new();
                    loop {
                        match chars.next() {
                            Some('}') => break,
                            Some(c) => spec.push(c),
                            None => {
                                return Err(Diagnostic::error(
                                    "unclosed `{` in format string",
                                    span,
                                ))
                            }
                        }
                    }
                    let debug = match spec.strip_prefix(':').unwrap_or(&spec) {
                        "" => false,
                        "?" => true,
                        other => {
                            return Err(Diagnostic::error(
                                format!("unsupported format specifier `{{:{}}}`", other),
                                span,
                            ))
                        }
                    };
                    items.push(RawFormatItem::Arg { debug });
                }
            }
            '}' => {
                if chars.peek() == Some(&'}') {
                    chars.next();
                    text.push('}');
                } else {
                    return Err(Diagnostic::error(
                        "single `}` in format string (use `}}`)",
                        span,
                    ));
                }
            }
            c => text.push(c),
        }
    }
    if !text.is_empty() {
        items.push(RawFormatItem::Text(text));
    }
    Ok(items)
}

fn block_diverges(block: &TBlock) -> bool {
    if let Some(tail) = &block.tail {
        if tail.ty.is_never() {
            return true;
        }
    }
    match block.stmts.last() {
        Some(TStmt::Return(_)) => true,
        Some(TStmt::Expr(e)) => e.ty.is_never(),
        Some(TStmt::If {
            then_branch,
            else_branch: Some(else_branch),
            ..
        }) => block_diverges(then_branch) && block_diverges(else_branch),
        Some(TStmt::Block(b)) => block_diverges(b),
        _ => false,
    }
}

fn collect_vec_types(ty: &Ty, out: &mut BTreeSet<Ty>) {
    match ty {
        Ty::Vec(inner) => {
            out.insert((**inner).clone());
            collect_vec_types(inner, out);
        }
        Ty::Adt { args, .. } => {
            for a in args {
                collect_vec_types(a, out);
            }
        }
        Ty::HashMap(k, v) => {
            collect_vec_types(k, out);
            collect_vec_types(v, out);
        }
        Ty::Array(inner, _) | Ty::Slice(inner) => collect_vec_types(inner, out),
        Ty::Ref(_, inner) | Ty::RawPtr(_, inner) => collect_vec_types(inner, out),
        Ty::Tuple(items) => {
            for i in items {
                collect_vec_types(i, out);
            }
        }
        Ty::FnPtr(params, ret) => {
            for p in params {
                collect_vec_types(p, out);
            }
            collect_vec_types(ret, out);
        }
        _ => {}
    }
}

fn collect_block_types(block: &TBlock, out: &mut Vec<Ty>) {
    for stmt in &block.stmts {
        match stmt {
            TStmt::Let { ty, init, .. } => {
                out.push(ty.clone());
                if let Some(e) = init {
                    collect_expr_types(e, out);
                }
            }
            TStmt::Forget { ty, .. } => out.push(ty.clone()),
            TStmt::ForgetPlace { ty, .. } => out.push(ty.clone()),
            TStmt::Drop { value } => collect_expr_types(value, out),
            TStmt::Defer { .. } => {}
            TStmt::Expr(e) => collect_expr_types(e, out),
            TStmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                collect_expr_types(cond, out);
                collect_block_types(then_branch, out);
                if let Some(b) = else_branch {
                    collect_block_types(b, out);
                }
            }
            TStmt::While { cond, body } => {
                collect_expr_types(cond, out);
                collect_block_types(body, out);
            }
            TStmt::Loop { body } => collect_block_types(body, out),
            TStmt::ForRange {
                ty,
                start,
                end,
                body,
                ..
            } => {
                out.push(ty.clone());
                collect_expr_types(start, out);
                collect_expr_types(end, out);
                collect_block_types(body, out);
            }
            TStmt::ForEach {
                elem,
                iter,
                body,
                ..
            } => {
                out.push(elem.clone());
                collect_expr_types(iter, out);
                collect_block_types(body, out);
            }
            TStmt::Break(e) => {
                if let Some(e) = e {
                    collect_expr_types(e, out);
                }
            }
            TStmt::Assign { target, value, .. } => {
                collect_expr_types(target, out);
                collect_expr_types(value, out);
            }
            TStmt::Return(e) => {
                if let Some(e) = e {
                    collect_expr_types(e, out);
                }
            }
            TStmt::Match { scrutinee, arms, .. } => {
                collect_expr_types(scrutinee, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        collect_expr_types(g, out);
                    }
                    let guard_stmts = TBlock {
                        stmts: arm.guard_stmts.clone(),
                        tail: None,
                    };
                    collect_block_types(&guard_stmts, out);
                    collect_block_types(&arm.body, out);
                }
            }
            TStmt::Block(b) => collect_block_types(b, out),
            TStmt::Continue => {}
            TStmt::Keep(_) => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_expr_types(tail, out);
    }
}

fn collect_expr_types(e: &TExpr, out: &mut Vec<Ty>) {
    out.push(e.ty.clone());
    match &e.kind {
        TExprKind::Unary { expr, .. } => collect_expr_types(expr, out),
        TExprKind::Binary { lhs, rhs, .. } => {
            collect_expr_types(lhs, out);
            collect_expr_types(rhs, out);
        }
        TExprKind::Call { args, .. } => {
            for a in args {
                collect_expr_types(a, out);
            }
        }
        TExprKind::StructLit { fields, .. } => {
            for (_, f) in fields {
                collect_expr_types(f, out);
            }
        }
        TExprKind::EnumLit { fields, .. } => {
            for f in fields {
                collect_expr_types(f, out);
            }
        }
        TExprKind::Field { base, .. } | TExprKind::TupleField { base, .. } => {
            collect_expr_types(base, out)
        }
        TExprKind::Index { base, index } => {
            collect_expr_types(base, out);
            collect_expr_types(index, out);
        }
        TExprKind::Ref { expr, .. } | TExprKind::Deref(expr) => collect_expr_types(expr, out),
        TExprKind::Cast { expr, .. } => collect_expr_types(expr, out),
        TExprKind::Tuple(items) | TExprKind::ArrayLit(items) => {
            for i in items {
                collect_expr_types(i, out);
            }
        }
        TExprKind::RepeatArray { value, .. } => collect_expr_types(value, out),
        TExprKind::Format { args, .. } | TExprKind::Print { args, .. } => {
            for a in args {
                collect_expr_types(a, out);
            }
        }
        TExprKind::VecPush { vec, value, .. } => {
            collect_expr_types(vec, out);
            collect_expr_types(value, out);
        }
        TExprKind::VecLen { vec, .. } => collect_expr_types(vec, out),
        TExprKind::VecGet { vec, index, .. } | TExprKind::VecIndex { vec, index, .. } => {
            collect_expr_types(vec, out);
            collect_expr_types(index, out);
        }
        TExprKind::StringFrom { value } => collect_expr_types(value, out),
        TExprKind::StringLen { value } => collect_expr_types(value, out),
        TExprKind::StringPushStr { string, value } => {
            collect_expr_types(string, out);
            collect_expr_types(value, out);
        }
        _ => {}
    }
}
