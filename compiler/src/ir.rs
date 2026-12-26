//! Per-file IR units, persistent IR caching, merging and optimization.
//!
//! The checker lowers a whole Iron program to a monomorphic typed IR
//! (`tir::Program`). This module splits that IR into independent per-file
//! units so each file can be cached on disk and reloaded on incremental
//! builds, merges the units back into a program, and runs the whole-program
//! optimization passes:
//!
//! * dead code elimination (unreachable functions, types, globals and trait
//!   tables), with `@volatile` / `@keep` acting as reachability roots;
//! * redundant code elimination (unreachable statements, constant branch
//!   folding, unused pure local bindings), again preserving `@volatile`
//!   locals.

use crate::ast::{BinOp, UnOp};
use crate::tir::*;
use crate::types::Ty;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Synthetic unit that carries program-wide metadata (links, trait tables,
/// drop tables and derived type lists).
pub const GLOBAL_UNIT: &str = "<global>";
const CACHE_MAGIC: &str = "iron-ir-v7";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IrUnit {
    /// Logical source unit name (usually the source file path, or
    /// `(std)/name.fe` for embedded standard library modules).
    pub unit: String,
    pub program: Program,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedUnit {
    magic: String,
    source_hash: String,
    config_hash: String,
    unit: IrUnit,
}

impl IrUnit {
    pub fn new(unit: impl Into<String>, program: Program) -> Self {
        Self {
            unit: unit.into(),
            program,
        }
    }
}

/// Split a checked program into one IR unit per source file plus a global
/// metadata unit.
pub fn split(program: Program) -> Vec<IrUnit> {
    let Program {
        structs,
        enums,
        fns,
        externs,
        globals,
        vec_types,
        dyn_traits,
        custom_drops,
        links,
        c_impls,
        closures,
    } = program;

    let mut units: BTreeMap<String, Program> = BTreeMap::new();
    for f in fns {
        let key = if f.unit.is_empty() {
            GLOBAL_UNIT.to_string()
        } else {
            f.unit.clone()
        };
        units.entry(key).or_default().fns.push(f);
    }
    for s in structs {
        let key = if s.unit.is_empty() {
            GLOBAL_UNIT.to_string()
        } else {
            s.unit.clone()
        };
        units.entry(key).or_default().structs.push(s);
    }
    for e in enums {
        let key = if e.unit.is_empty() {
            GLOBAL_UNIT.to_string()
        } else {
            e.unit.clone()
        };
        units.entry(key).or_default().enums.push(e);
    }
    for x in externs {
        let key = if x.unit.is_empty() {
            GLOBAL_UNIT.to_string()
        } else {
            x.unit.clone()
        };
        units.entry(key).or_default().externs.push(x);
    }
    for g in globals {
        let key = if g.unit.is_empty() {
            GLOBAL_UNIT.to_string()
        } else {
            g.unit.clone()
        };
        units.entry(key).or_default().globals.push(g);
    }

    let global = units.entry(GLOBAL_UNIT.to_string()).or_default();
    global.vec_types = vec_types;
    global.dyn_traits = dyn_traits;
    global.custom_drops = custom_drops;
    global.links = links;
    global.c_impls = c_impls;
    global.closures = closures;

    units
        .into_iter()
        .map(|(unit, program)| IrUnit { unit, program })
        .collect()
}

/// Merge per-file IR units back into a single program.
pub fn merge(mut units: Vec<IrUnit>) -> Program {
    units.sort_by(|a, b| a.unit.cmp(&b.unit));
    let mut out = Program::default();
    let mut seen_traits: HashSet<String> = HashSet::new();
    let mut seen_vecs: BTreeSet<Ty> = BTreeSet::new();
    for unit in units {
        let p = unit.program;
        out.structs.extend(p.structs);
        out.enums.extend(p.enums);
        out.fns.extend(p.fns);
        out.externs.extend(p.externs);
        out.globals.extend(p.globals);
        for ty in p.vec_types {
            if seen_vecs.insert(ty.clone()) {
                out.vec_types.push(ty);
            }
        }
        for t in p.dyn_traits {
            if seen_traits.insert(t.name.clone()) {
                out.dyn_traits.push(t);
            }
        }
        out.custom_drops.extend(p.custom_drops);
        out.closures.extend(p.closures);
        for link in p.links {
            if !out.links.contains(&link) {
                out.links.push(link);
            }
        }
        for file in p.c_impls {
            if !out.c_impls.contains(&file) {
                out.c_impls.push(file);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Persistent cache
// ---------------------------------------------------------------------------

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in bytes {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn hash_bytes(bytes: &[u8]) -> String {
    format!("{:016x}", fnv1a(bytes))
}

pub fn unit_cache_path(dir: &Path, unit: &str) -> PathBuf {
    dir.join(format!("{:016x}.ir", fnv1a(unit.as_bytes())))
}

pub fn encode_unit(unit: &IrUnit) -> Result<Vec<u8>, String> {
    bincode::serialize(unit).map_err(|e| format!("error: could not encode IR: {}", e))
}

pub fn unit_hash(unit: &IrUnit) -> Result<String, String> {
    Ok(hash_bytes(&encode_unit(unit)?))
}

pub fn save_unit(
    dir: &Path,
    source_hash: &str,
    config_hash: &str,
    unit: &IrUnit,
) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("error: could not create IR cache directory: {}", e))?;
    let envelope = CachedUnit {
        magic: CACHE_MAGIC.to_string(),
        source_hash: source_hash.to_string(),
        config_hash: config_hash.to_string(),
        unit: unit.clone(),
    };
    let bytes = bincode::serialize(&envelope)
        .map_err(|e| format!("error: could not encode IR cache entry: {}", e))?;
    let path = unit_cache_path(dir, &unit.unit);
    std::fs::write(&path, bytes)
        .map_err(|e| format!("error: could not write IR cache `{}`: {}", path.display(), e))
}

pub fn load_unit(
    dir: &Path,
    unit: &str,
    source_hash: &str,
    config_hash: &str,
) -> Option<IrUnit> {
    let path = unit_cache_path(dir, unit);
    let bytes = std::fs::read(path).ok()?;
    let cached: CachedUnit = bincode::deserialize(&bytes).ok()?;
    if cached.magic != CACHE_MAGIC
        || cached.source_hash != source_hash
        || cached.config_hash != config_hash
        || cached.unit.unit != unit
    {
        return None;
    }
    Some(cached.unit)
}

// ---------------------------------------------------------------------------
// Optimization
// ---------------------------------------------------------------------------

/// Run dead-code and redundant-code elimination on a merged program.
pub fn optimize(program: &mut Program, preserve_tests: bool) {
    eliminate_dead_code(program, preserve_tests);
    eliminate_redundant(program);
    recompute_vec_types(program);
}

/// Configuration for a program-level optimization run.
pub fn optimize_for_build(program: &mut Program, test_mode: bool) {
    optimize(program, test_mode);
}

fn eliminate_dead_code(program: &mut Program, preserve_tests: bool) {
    let fn_names: HashSet<String> = program.fns.iter().map(|f| f.name.clone()).collect();
    let extern_names: HashSet<String> = program.externs.iter().map(|e| e.name.clone()).collect();
    let global_names: HashSet<String> = program.globals.iter().map(|g| g.name.clone()).collect();

    let mut live_fns: HashSet<String> = HashSet::new();
    let mut live_globals: HashSet<String> = HashSet::new();
    let mut live_types: HashSet<String> = HashSet::new();
    let mut live_traits: HashSet<String> = HashSet::new();
    let mut processed_fns: HashSet<String> = HashSet::new();
    let mut processed_globals: HashSet<String> = HashSet::new();
    let mut processed_types: HashSet<String> = HashSet::new();
    let mut processed_traits: HashSet<String> = HashSet::new();

    for f in &program.fns {
        if f.volatile || f.exported || f.source_name == "main" || (preserve_tests && f.is_test) {
            live_fns.insert(f.name.clone());
        }
    }
    for g in &program.globals {
        if g.volatile {
            live_globals.insert(g.name.clone());
        }
    }
    for s in &program.structs {
        if s.volatile {
            live_types.insert(s.name.clone());
        }
    }
    for e in &program.enums {
        if e.volatile {
            live_types.insert(e.name.clone());
        }
    }
    // Extern declarations keep their signatures' types alive.
    {
        let mut refs = Refs::default();
        for ext in &program.externs {
            for p in &ext.params {
                refs.ty(&p.ty);
            }
            refs.ty(&ext.ret);
        }
        merge_refs(&mut live_types, &mut live_traits, &refs);
    }

    let struct_map: HashMap<String, TStruct> = program
        .structs
        .iter()
        .cloned()
        .map(|s| (s.name.clone(), s))
        .collect();
    let enum_map: HashMap<String, TEnum> = program
        .enums
        .iter()
        .cloned()
        .map(|e| (e.name.clone(), e))
        .collect();
    let global_map: HashMap<String, TGlobal> = program
        .globals
        .iter()
        .cloned()
        .map(|g| (g.name.clone(), g))
        .collect();
    let trait_map: HashMap<String, DynTraitDef> = program
        .dyn_traits
        .iter()
        .cloned()
        .map(|t| (t.name.clone(), t))
        .collect();

    loop {
        let mut changed = false;

        let pending_fns: Vec<String> = live_fns
            .iter()
            .filter(|n| !processed_fns.contains(*n))
            .cloned()
            .collect();
        for name in pending_fns {
            processed_fns.insert(name.clone());
            if let Some(f) = program.fns.iter().find(|f| f.name == name) {
                let mut refs = Refs::default();
                for p in &f.params {
                    refs.ty(&p.ty);
                }
                refs.ty(&f.ret);
                refs.block(&f.body);
                for d in &f.defers {
                    refs.block(d);
                }
                for n in &refs.names {
                    if fn_names.contains(n) && live_fns.insert(n.clone()) {
                        changed = true;
                    }
                    if extern_names.contains(n) {
                        // Externs are emitted unconditionally, but keep their
                        // symbolic use recorded for clarity.
                    }
                    if global_names.contains(n) && live_globals.insert(n.clone()) {
                        changed = true;
                    }
                }
                for t in &refs.types {
                    if live_types.insert(t.clone()) {
                        changed = true;
                    }
                }
                for t in &refs.traits {
                    if live_traits.insert(t.clone()) {
                        changed = true;
                    }
                }
            }
        }

        let pending_globals: Vec<String> = live_globals
            .iter()
            .filter(|n| !processed_globals.contains(*n))
            .cloned()
            .collect();
        for name in pending_globals {
            processed_globals.insert(name.clone());
            if let Some(g) = global_map.get(&name) {
                let mut refs = Refs::default();
                refs.ty(&g.ty);
                refs.expr(&g.init);
                for n in &refs.names {
                    if fn_names.contains(n) && live_fns.insert(n.clone()) {
                        changed = true;
                    }
                    if global_names.contains(n) && live_globals.insert(n.clone()) {
                        changed = true;
                    }
                }
                for t in &refs.types {
                    if live_types.insert(t.clone()) {
                        changed = true;
                    }
                }
                for t in &refs.traits {
                    if live_traits.insert(t.clone()) {
                        changed = true;
                    }
                }
            }
        }

        let pending_types: Vec<String> = live_types
            .iter()
            .filter(|n| !processed_types.contains(*n))
            .cloned()
            .collect();
        for name in pending_types {
            processed_types.insert(name.clone());
            let mut refs = Refs::default();
            if let Some(s) = struct_map.get(&name) {
                for f in &s.fields {
                    refs.ty(&f.ty);
                }
            }
            if let Some(e) = enum_map.get(&name) {
                for v in &e.variants {
                    for f in &v.fields {
                        refs.ty(&f.ty);
                    }
                }
            }
            if let Some(drop_fn) = program.custom_drops.get(&name).cloned() {
                if live_fns.insert(drop_fn) {
                    changed = true;
                }
            }
            for t in &refs.types {
                if live_types.insert(t.clone()) {
                    changed = true;
                }
            }
            for t in &refs.traits {
                if live_traits.insert(t.clone()) {
                    changed = true;
                }
            }
        }

        let pending_traits: Vec<String> = live_traits
            .iter()
            .filter(|n| !processed_traits.contains(*n))
            .cloned()
            .collect();
        for name in pending_traits {
            processed_traits.insert(name.clone());
            if let Some(trait_def) = trait_map.get(&name) {
                for m in &trait_def.methods {
                    for (_, ty) in &m.params {
                        let mut refs = Refs::default();
                        refs.ty(ty);
                        for t in refs.types {
                            if live_types.insert(t) {
                                changed = true;
                            }
                        }
                        for tr in refs.traits {
                            if live_traits.insert(tr) {
                                changed = true;
                            }
                        }
                    }
                    let mut refs = Refs::default();
                    refs.ty(&m.ret);
                    for t in refs.types {
                        if live_types.insert(t) {
                            changed = true;
                        }
                    }
                    for tr in refs.traits {
                        if live_traits.insert(tr) {
                            changed = true;
                        }
                    }
                }
            }
        }

        if !changed {
            break;
        }
    }

    program.fns.retain(|f| live_fns.contains(&f.name));
    program.structs.retain(|s| live_types.contains(&s.name));
    program.enums.retain(|e| live_types.contains(&e.name));
    program.globals.retain(|g| live_globals.contains(&g.name));
    program
        .dyn_traits
        .retain(|t| live_traits.contains(&t.name));
    program
        .custom_drops
        .retain(|key, _| live_types.contains(key));
}

fn merge_refs(live_types: &mut HashSet<String>, live_traits: &mut HashSet<String>, refs: &Refs) {
    for t in &refs.types {
        live_types.insert(t.clone());
    }
    for t in &refs.traits {
        live_traits.insert(t.clone());
    }
}

// ---------------------------------------------------------------------------
// Reference collection
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Refs {
    names: HashSet<String>,
    types: HashSet<String>,
    traits: HashSet<String>,
}

impl Refs {
    fn ty(&mut self, ty: &Ty) {
        match ty {
            Ty::Adt { base, args } => {
                self.types.insert(Ty::adt_key(base, args));
                for a in args {
                    self.ty(a);
                }
            }
            Ty::Vec(inner) | Ty::Array(inner, _) | Ty::Slice(inner) => self.ty(inner),
            Ty::HashMap(k, v) => {
                self.ty(k);
                self.ty(v);
            }
            Ty::Tuple(items) => {
                for item in items {
                    self.ty(item);
                }
            }
            Ty::Ref(_, inner) | Ty::RawPtr(_, inner) => self.ty(inner),
            Ty::FnPtr(params, ret) => {
                for p in params {
                    self.ty(p);
                }
                self.ty(ret);
            }
            Ty::Dyn(path) => {
                self.traits.insert(path.clone());
            }
            _ => {}
        }
    }

    fn block(&mut self, block: &TBlock) {
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.expr(tail);
        }
    }

    fn pat(&mut self, pat: &TPat) {
        match pat {
            TPat::Wild | TPat::Literal(_) | TPat::Range { .. } => {}
            TPat::Binding { name, ty, .. } => {
                self.names.insert(name.clone());
                self.ty(ty);
            }
            TPat::Enum {
                enum_name,
                fields,
                ..
            } => {
                self.types.insert(enum_name.clone());
                for f in fields {
                    self.pat(f);
                }
            }
            TPat::Any { field, .. } => {
                if let Some(f) = field {
                    self.pat(f);
                }
            }
            TPat::Tuple(items) | TPat::Or(items) => {
                for p in items {
                    self.pat(p);
                }
            }
            TPat::Struct { name, fields, .. } => {
                self.types.insert(name.clone());
                for (_, p) in fields {
                    self.pat(p);
                }
            }
        }
    }

    fn stmt(&mut self, stmt: &TStmt) {
        match stmt {
            TStmt::Let { name, ty, init, .. } => {
                let _ = name;
                self.ty(ty);
                if let Some(e) = init {
                    self.expr(e);
                }
            }
            TStmt::Forget { name, ty } => {
                self.names.insert(name.clone());
                self.ty(ty);
            }
            TStmt::ForgetPlace { root, ty, .. } => {
                self.names.insert(root.clone());
                self.ty(ty);
            }
            TStmt::Drop { value } => self.expr(value),
            TStmt::Defer { .. } => {}
            TStmt::Expr(e) => self.expr(e),
            TStmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond);
                self.block(then_branch);
                if let Some(b) = else_branch {
                    self.block(b);
                }
            }
            TStmt::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            TStmt::Loop { body } => self.block(body),
            TStmt::ForRange {
                var,
                ty,
                start,
                end,
                body,
                ..
            } => {
                self.names.insert(var.clone());
                self.ty(ty);
                self.expr(start);
                self.expr(end);
                self.block(body);
            }
            TStmt::ForEach {
                var,
                elem,
                iter,
                body,
                ..
            } => {
                self.names.insert(var.clone());
                self.ty(elem);
                self.expr(iter);
                self.block(body);
            }
            TStmt::Break(value) => {
                if let Some(e) = value {
                    self.expr(e);
                }
            }
            TStmt::Continue => {}
            TStmt::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            TStmt::Return(value) => {
                if let Some(e) = value {
                    self.expr(e);
                }
            }
            TStmt::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                for arm in arms {
                    self.pat(&arm.pat);
                    if let Some(g) = &arm.guard {
                        self.expr(g);
                    }
                    for s in &arm.guard_stmts {
                        self.stmt(s);
                    }
                    self.block(&arm.body);
                }
            }
            TStmt::Block(block) => self.block(block),
            TStmt::Keep(name) => {
                self.names.insert(name.clone());
            }
        }
    }

    fn expr(&mut self, expr: &TExpr) {
        self.ty(&expr.ty);
        match &expr.kind {
            TExprKind::Int(_)
            | TExprKind::Float(_)
            | TExprKind::Bool(_)
            | TExprKind::Char(_)
            | TExprKind::Str(_)
            | TExprKind::CStr(_)
            | TExprKind::Unit => {}
            TExprKind::Var(name) => {
                self.names.insert(name.clone());
            }
            TExprKind::EnvField { .. } => {}
            TExprKind::FnRef { func } => {
                self.names.insert(func.clone());
            }
            TExprKind::ClosureLit { thunk, captures } => {
                self.names.insert(thunk.clone());
                for c in captures {
                    self.expr(c);
                }
            }
            TExprKind::DerivedClone { value } => self.expr(value),
            TExprKind::DerivedDefault { ty } => self.ty(ty),
            TExprKind::DerivedEq { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            TExprKind::Unary { expr, .. } => self.expr(expr),
            TExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            TExprKind::Call { func, args } => {
                self.names.insert(func.clone());
                for a in args {
                    self.expr(a);
                }
            }
            TExprKind::CallIndirect { callee, args } => {
                self.expr(callee);
                for a in args {
                    self.expr(a);
                }
            }
            TExprKind::MakeDyn {
                value,
                concrete,
                trait_path,
                methods,
            } => {
                self.expr(value);
                self.ty(concrete);
                self.traits.insert(trait_path.clone());
                for m in methods {
                    self.names.insert(m.clone());
                }
            }
            TExprKind::DynCall {
                object,
                trait_path,
                args,
                ..
            } => {
                self.expr(object);
                self.traits.insert(trait_path.clone());
                for a in args {
                    self.expr(a);
                }
            }
            TExprKind::StructLit { name, fields } => {
                self.types.insert(name.clone());
                for (_, f) in fields {
                    self.expr(f);
                }
            }
            TExprKind::EnumLit {
                enum_name, fields, ..
            } => {
                self.types.insert(enum_name.clone());
                for f in fields {
                    self.expr(f);
                }
            }
            TExprKind::Field { base, .. } | TExprKind::TupleField { base, .. } => {
                self.expr(base)
            }
            TExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            TExprKind::Ref { expr, .. } | TExprKind::Deref(expr) => self.expr(expr),
            TExprKind::Cast { expr, from, to } => {
                self.expr(expr);
                self.ty(from);
                self.ty(to);
            }
            TExprKind::Tuple(items) | TExprKind::ArrayLit(items) => {
                for i in items {
                    self.expr(i);
                }
            }
            TExprKind::RepeatArray { value, .. } => self.expr(value),
            TExprKind::Format { args, .. } | TExprKind::Print { args, .. } => {
                for a in args {
                    self.expr(a);
                }
            }
            TExprKind::VecNew { elem } => self.ty(elem),
            TExprKind::VecPush { vec, value, elem } => {
                self.expr(vec);
                self.expr(value);
                self.ty(elem);
            }
            TExprKind::VecInsert {
                vec,
                index,
                value,
                elem,
            } => {
                self.expr(vec);
                self.expr(index);
                self.expr(value);
                self.ty(elem);
            }
            TExprKind::VecLen { vec, elem }
            | TExprKind::VecAsSlice { vec, elem }
            | TExprKind::VecPop { vec, elem }
            | TExprKind::VecFirst { vec, elem }
            | TExprKind::VecLast { vec, elem } => {
                self.expr(vec);
                self.ty(elem);
            }
            TExprKind::VecIndex { vec, index, elem }
            | TExprKind::VecGet { vec, index, elem }
            | TExprKind::VecRemove { vec, index, elem } => {
                self.expr(vec);
                self.expr(index);
                self.ty(elem);
            }
            TExprKind::VecTruncate { vec, len, elem } => {
                self.expr(vec);
                self.expr(len);
                self.ty(elem);
            }
            TExprKind::VecReserve {
                vec,
                additional,
                elem,
            } => {
                self.expr(vec);
                self.expr(additional);
                self.ty(elem);
            }
            TExprKind::HashMapNew { key, value } => {
                self.ty(key);
                self.ty(value);
            }
            TExprKind::HashMapInsert {
                map,
                key,
                value,
                key_ty,
                value_ty,
            } => {
                self.expr(map);
                self.expr(key);
                self.expr(value);
                self.ty(key_ty);
                self.ty(value_ty);
            }
            TExprKind::HashMapGet {
                map,
                key,
                key_ty,
                value_ty,
            }
            | TExprKind::HashMapContains {
                map,
                key,
                key_ty,
                value_ty,
            }
            | TExprKind::HashMapRemove {
                map,
                key,
                key_ty,
                value_ty,
            } => {
                self.expr(map);
                self.expr(key);
                self.ty(key_ty);
                self.ty(value_ty);
            }
            TExprKind::HashMapLen {
                map,
                key_ty,
                value_ty,
            }
            | TExprKind::HashMapClear {
                map,
                key_ty,
                value_ty,
            } => {
                self.expr(map);
                self.ty(key_ty);
                self.ty(value_ty);
            }
            TExprKind::ArrayAsSlice { array, elem, .. } => {
                self.expr(array);
                self.ty(elem);
            }
            TExprKind::SliceLen { slice } => self.expr(slice),
            TExprKind::StringFrom { value }
            | TExprKind::StringLen { value } => self.expr(value),
            TExprKind::StringPushStr { string, value } => {
                self.expr(string);
                self.expr(value);
            }
            TExprKind::StringPushChar { string, value } => {
                self.expr(string);
                self.expr(value);
            }
            TExprKind::StringClear { string } => self.expr(string),
            TExprKind::MakeAny { value } => self.expr(value),
            TExprKind::Await { future } => self.expr(future),
        }
    }
}

// ---------------------------------------------------------------------------
// Redundant code elimination
// ---------------------------------------------------------------------------

fn eliminate_redundant(program: &mut Program) {
    for f in &mut program.fns {
        simplify_block(&mut f.body);
        for d in &mut f.defers {
            simplify_block(d);
        }
        let mut keep = HashSet::new();
        let mut used = HashSet::new();
        collect_local_usage(&f.body, &mut keep, &mut used, true);
        for d in &f.defers {
            collect_local_usage(d, &mut keep, &mut used, true);
        }
        remove_dead_locals(&mut f.body, &keep, &used);
        for d in &mut f.defers {
            remove_dead_locals(d, &keep, &used);
        }
        strip_keep_stmts(&mut f.body);
        for d in &mut f.defers {
            strip_keep_stmts(d);
        }
    }
    for g in &mut program.globals {
        // Global initializers are expressions; nothing local to simplify there.
        let _ = &mut g.init;
    }
}

fn simplify_block(block: &mut TBlock) {
    for stmt in &mut block.stmts {
        simplify_stmt(stmt);
    }
    block
        .stmts
        .retain(|stmt| !matches!(stmt, TStmt::Expr(e) if matches!(e.kind, TExprKind::Unit)));
    truncate_after_terminator(block);
}

fn truncate_after_terminator(block: &mut TBlock) {
    if let Some(pos) = block.stmts.iter().position(stmt_terminates) {
        block.stmts.truncate(pos + 1);
        block.tail = None;
    }
}

fn stmt_terminates(stmt: &TStmt) -> bool {
    match stmt {
        TStmt::Return(_) | TStmt::Break(_) | TStmt::Continue => true,
        TStmt::Expr(e) => e.ty.is_never(),
        _ => false,
    }
}

fn simplify_stmt(stmt: &mut TStmt) {
    match stmt {
        TStmt::Let { init, .. } => {
            if let Some(e) = init {
                simplify_expr(e);
            }
        }
        TStmt::Drop { value } => simplify_expr(value),
        TStmt::Expr(e) => simplify_expr(e),
        TStmt::If {
            cond,
            then_branch,
            else_branch,
        } => {
            simplify_expr(cond);
            simplify_block(then_branch);
            if let Some(b) = else_branch {
                simplify_block(b);
            }
            let folded = match &cond.kind {
                TExprKind::Bool(true) => Some((true, None)),
                TExprKind::Bool(false) => Some((false, else_branch.take())),
                _ => None,
            };
            if let Some((is_true, replacement)) = folded {
                if is_true {
                    let taken = std::mem::take(then_branch);
                    *stmt = TStmt::Block(taken);
                } else if let Some(mut taken) = replacement {
                    simplify_block(&mut taken);
                    *stmt = TStmt::Block(taken);
                } else {
                    *stmt = TStmt::Expr(TExpr::new(
                        TExprKind::Unit,
                        crate::types::Ty::Unit,
                        crate::token::Span::default(),
                    ));
                }
            }
        }
        TStmt::While { cond, body } => {
            simplify_expr(cond);
            simplify_block(body);
            if matches!(cond.kind, TExprKind::Bool(false)) {
                *stmt = TStmt::Expr(TExpr::new(
                    TExprKind::Unit,
                    crate::types::Ty::Unit,
                    crate::token::Span::default(),
                ));
            }
        }
        TStmt::Loop { body } => simplify_block(body),
        TStmt::ForRange {
            start, end, body, ..
        } => {
            simplify_expr(start);
            simplify_expr(end);
            simplify_block(body);
        }
        TStmt::ForEach { iter, body, .. } => {
            simplify_expr(iter);
            simplify_block(body);
        }
        TStmt::Break(Some(e)) => simplify_expr(e),
        TStmt::Assign { target, value, .. } => {
            simplify_expr(target);
            simplify_expr(value);
        }
        TStmt::Return(Some(e)) => simplify_expr(e),
        TStmt::Match {
            scrutinee, arms, ..
        } => {
            simplify_expr(scrutinee);
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    simplify_expr(g);
                }
                for s in &mut arm.guard_stmts {
                    simplify_stmt(s);
                }
                simplify_block(&mut arm.body);
            }
        }
        TStmt::Block(b) => simplify_block(b),
        _ => {}
    }
}

fn simplify_expr(expr: &mut TExpr) {
    simplify_expr_children(expr);
    if let Some(kind) = fold_constant(expr) {
        expr.kind = kind;
    }
}

fn simplify_expr_children(expr: &mut TExpr) {
    match &mut expr.kind {
        TExprKind::Unary { expr, .. } => simplify_expr(expr),
        TExprKind::Binary { lhs, rhs, .. } => {
            simplify_expr(lhs);
            simplify_expr(rhs);
        }
        TExprKind::Call { args, .. } => {
            for a in args {
                simplify_expr(a);
            }
        }
        TExprKind::CallIndirect { callee, args } => {
            simplify_expr(callee);
            for a in args {
                simplify_expr(a);
            }
        }
        TExprKind::StructLit { fields, .. } => {
            for (_, f) in fields {
                simplify_expr(f);
            }
        }
        TExprKind::EnumLit { fields, .. } => {
            for f in fields {
                simplify_expr(f);
            }
        }
        TExprKind::Field { base, .. } | TExprKind::TupleField { base, .. } => {
            simplify_expr(base)
        }
        TExprKind::Index { base, index } => {
            simplify_expr(base);
            simplify_expr(index);
        }
        TExprKind::Ref { expr, .. } | TExprKind::Deref(expr) => simplify_expr(expr),
        TExprKind::Cast { expr, .. } => simplify_expr(expr),
        TExprKind::Tuple(items) | TExprKind::ArrayLit(items) => {
            for i in items {
                simplify_expr(i);
            }
        }
        TExprKind::RepeatArray { value, .. } => simplify_expr(value),
        TExprKind::VecPush { vec, value, .. } => {
            simplify_expr(vec);
            simplify_expr(value);
        }
        TExprKind::VecIndex { vec, index, .. } | TExprKind::VecGet { vec, index, .. } => {
            simplify_expr(vec);
            simplify_expr(index);
        }
        TExprKind::VecRemove { vec, index, .. } => {
            simplify_expr(vec);
            simplify_expr(index);
        }
        TExprKind::VecInsert {
            vec, index, value, ..
        } => {
            simplify_expr(vec);
            simplify_expr(index);
            simplify_expr(value);
        }
        TExprKind::VecTruncate { vec, len, .. } => {
            simplify_expr(vec);
            simplify_expr(len);
        }
        TExprKind::VecReserve {
            vec, additional, ..
        } => {
            simplify_expr(vec);
            simplify_expr(additional);
        }
        TExprKind::HashMapInsert {
            map, key, value, ..
        } => {
            simplify_expr(map);
            simplify_expr(key);
            simplify_expr(value);
        }
        TExprKind::HashMapGet { map, key, .. }
        | TExprKind::HashMapContains { map, key, .. }
        | TExprKind::HashMapRemove { map, key, .. } => {
            simplify_expr(map);
            simplify_expr(key);
        }
        TExprKind::HashMapLen { map, .. } | TExprKind::HashMapClear { map, .. } => {
            simplify_expr(map)
        }
        TExprKind::ArrayAsSlice { array, .. } => simplify_expr(array),
        TExprKind::SliceLen { slice } => simplify_expr(slice),
        TExprKind::StringFrom { value } | TExprKind::StringLen { value } => {
            simplify_expr(value)
        }
        TExprKind::StringPushStr { string, value } => {
            simplify_expr(string);
            simplify_expr(value);
        }
        TExprKind::StringPushChar { string, value } => {
            simplify_expr(string);
            simplify_expr(value);
        }
        TExprKind::StringClear { string } => simplify_expr(string),
        TExprKind::MakeAny { value } => simplify_expr(value),
        TExprKind::Await { future } => simplify_expr(future),
        TExprKind::DynCall { object, args, .. } => {
            simplify_expr(object);
            for a in args {
                simplify_expr(a);
            }
        }
        TExprKind::Format { args, .. } | TExprKind::Print { args, .. } => {
            for a in args {
                simplify_expr(a);
            }
        }
        TExprKind::MakeDyn { value, .. } => simplify_expr(value),
        TExprKind::VecLen { vec, .. }
        | TExprKind::VecAsSlice { vec, .. }
        | TExprKind::VecPop { vec, .. }
        | TExprKind::VecFirst { vec, .. }
        | TExprKind::VecLast { vec, .. } => simplify_expr(vec),
        _ => {}
    }
}

fn int_const(e: &TExpr) -> Option<i128> {
    match e.kind {
        TExprKind::Int(v) => Some(v),
        _ => None,
    }
}

fn bool_const(e: &TExpr) -> Option<bool> {
    match e.kind {
        TExprKind::Bool(b) => Some(b),
        _ => None,
    }
}

fn char_const(e: &TExpr) -> Option<char> {
    match e.kind {
        TExprKind::Char(c) => Some(c),
        _ => None,
    }
}

fn fits_ty(ty: &Ty, value: i128) -> bool {
    match ty {
        Ty::Int(it) => {
            let bits = it.bit_width();
            if it.is_signed() {
                if bits >= 128 {
                    true
                } else {
                    let min = -(1i128 << (bits - 1));
                    let max = (1i128 << (bits - 1)) - 1;
                    value >= min && value <= max
                }
            } else if value < 0 {
                false
            } else if bits >= 128 {
                true
            } else {
                value < (1i128 << bits)
            }
        }
        Ty::Char => (0..=0x10FFFF).contains(&value),
        _ => false,
    }
}

/// Fold constant integer/boolean/char unary and binary expressions. Results
/// are only folded when they are exactly representable in the expression's
/// declared type, so C overflow and truncation semantics are preserved.
fn fold_constant(expr: &TExpr) -> Option<TExprKind> {
    match &expr.kind {
        TExprKind::Unary { op, expr: inner } => match op {
            UnOp::Neg => {
                let v = int_const(inner)?.checked_neg()?;
                if fits_ty(&expr.ty, v) {
                    Some(TExprKind::Int(v))
                } else {
                    None
                }
            }
            UnOp::Not => Some(TExprKind::Bool(!bool_const(inner)?)),
            UnOp::BitNot => None,
        },
        TExprKind::Binary { op, lhs, rhs } => {
            if let (Some(a), Some(b)) = (bool_const(lhs), bool_const(rhs)) {
                return match op {
                    BinOp::And => Some(TExprKind::Bool(a && b)),
                    BinOp::Or => Some(TExprKind::Bool(a || b)),
                    BinOp::Eq => Some(TExprKind::Bool(a == b)),
                    BinOp::Ne => Some(TExprKind::Bool(a != b)),
                    _ => None,
                };
            }
            if let (Some(a), Some(b)) = (char_const(lhs), char_const(rhs)) {
                return match op {
                    BinOp::Eq => Some(TExprKind::Bool(a == b)),
                    BinOp::Ne => Some(TExprKind::Bool(a != b)),
                    BinOp::Lt => Some(TExprKind::Bool(a < b)),
                    BinOp::Le => Some(TExprKind::Bool(a <= b)),
                    BinOp::Gt => Some(TExprKind::Bool(a > b)),
                    BinOp::Ge => Some(TExprKind::Bool(a >= b)),
                    _ => None,
                };
            }
            let (a, b) = (int_const(lhs)?, int_const(rhs)?);
            let operand_ty = if matches!(expr.ty, Ty::Int(_)) {
                &expr.ty
            } else {
                &lhs.ty
            };
            if !matches!(operand_ty, Ty::Int(_)) {
                return None;
            }
            let fold_arith = |v: i128| {
                if fits_ty(operand_ty, v) {
                    Some(TExprKind::Int(v))
                } else {
                    None
                }
            };
            match op {
                BinOp::Add => fold_arith(a.checked_add(b)?),
                BinOp::Sub => fold_arith(a.checked_sub(b)?),
                BinOp::Mul => fold_arith(a.checked_mul(b)?),
                BinOp::Div => {
                    if b == 0 || (a == i128::MIN && b == -1) {
                        return None;
                    }
                    fold_arith(a / b)
                }
                BinOp::Rem => {
                    if b == 0 || (a == i128::MIN && b == -1) {
                        return None;
                    }
                    fold_arith(a % b)
                }
                BinOp::BitAnd => fold_arith(a & b),
                BinOp::BitOr => fold_arith(a | b),
                BinOp::BitXor => fold_arith(a ^ b),
                BinOp::Shl => {
                    if !(0..128).contains(&b) {
                        return None;
                    }
                    fold_arith(a.checked_shl(b as u32)?)
                }
                BinOp::Shr => {
                    if a < 0 || !(0..128).contains(&b) {
                        return None;
                    }
                    fold_arith(a >> b)
                }
                BinOp::Eq => Some(TExprKind::Bool(a == b)),
                BinOp::Ne => Some(TExprKind::Bool(a != b)),
                BinOp::Lt => Some(TExprKind::Bool(a < b)),
                BinOp::Le => Some(TExprKind::Bool(a <= b)),
                BinOp::Gt => Some(TExprKind::Bool(a > b)),
                BinOp::Ge => Some(TExprKind::Bool(a >= b)),
                BinOp::And | BinOp::Or => None,
            }
        }
        _ => None,
    }
}

fn collect_local_usage(
    block: &TBlock,
    keep: &mut HashSet<String>,
    used: &mut HashSet<String>,
    include_keep: bool,
) {
    for stmt in &block.stmts {
        match stmt {
            TStmt::Let { name, init, .. } => {
                // The binding itself is not a use; references in its
                // initializer are.
                let _ = name;
                if let Some(e) = init {
                    collect_expr_names(e, used);
                }
            }
            TStmt::Keep(name) if include_keep => {
                keep.insert(name.clone());
                used.insert(name.clone());
            }
            TStmt::Keep(_) => {}
            TStmt::Forget { name, .. } => {
                used.insert(name.clone());
            }
            TStmt::ForgetPlace { root, .. } => {
                used.insert(root.clone());
            }
            TStmt::Drop { value } => collect_expr_names(value, used),
            TStmt::Expr(e) => collect_expr_names(e, used),
            TStmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                collect_expr_names(cond, used);
                collect_local_usage(then_branch, keep, used, include_keep);
                if let Some(b) = else_branch {
                    collect_local_usage(b, keep, used, include_keep);
                }
            }
            TStmt::While { cond, body } => {
                collect_expr_names(cond, used);
                collect_local_usage(body, keep, used, include_keep);
            }
            TStmt::Loop { body } => collect_local_usage(body, keep, used, include_keep),
            TStmt::ForRange {
                var, start, end, body, ..
            } => {
                used.insert(var.clone());
                collect_expr_names(start, used);
                collect_expr_names(end, used);
                collect_local_usage(body, keep, used, include_keep);
            }
            TStmt::ForEach {
                var, iter, body, ..
            } => {
                used.insert(var.clone());
                collect_expr_names(iter, used);
                collect_local_usage(body, keep, used, include_keep);
            }
            TStmt::Break(Some(e)) => collect_expr_names(e, used),
            TStmt::Assign { target, value, .. } => {
                collect_expr_names(target, used);
                collect_expr_names(value, used);
            }
            TStmt::Return(Some(e)) => collect_expr_names(e, used),
            TStmt::Match {
                scrutinee, arms, ..
            } => {
                collect_expr_names(scrutinee, used);
                for arm in arms {
                    collect_pat_names(&arm.pat, used);
                    if let Some(g) = &arm.guard {
                        collect_expr_names(g, used);
                    }
                    let guard_block = TBlock {
                        stmts: arm.guard_stmts.clone(),
                        tail: None,
                    };
                    collect_local_usage(&guard_block, keep, used, include_keep);
                    collect_local_usage(&arm.body, keep, used, include_keep);
                }
            }
            TStmt::Block(b) => collect_local_usage(b, keep, used, include_keep),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_expr_names(tail, used);
    }
}

fn collect_pat_names(pat: &TPat, used: &mut HashSet<String>) {
    match pat {
        TPat::Binding { name, .. } => {
            used.insert(name.clone());
        }
        TPat::Enum { fields, .. } => {
            for f in fields {
                collect_pat_names(f, used);
            }
        }
        TPat::Any { field, .. } => {
            if let Some(f) = field {
                collect_pat_names(f, used);
            }
        }
        TPat::Tuple(items) | TPat::Or(items) => {
            for p in items {
                collect_pat_names(p, used);
            }
        }
        TPat::Struct { fields, .. } => {
            for (_, p) in fields {
                collect_pat_names(p, used);
            }
        }
        _ => {}
    }
}

fn collect_expr_names(expr: &TExpr, used: &mut HashSet<String>) {
    match &expr.kind {
        TExprKind::Var(name) => {
            used.insert(name.clone());
        }
        TExprKind::EnvField { .. } | TExprKind::FnRef { .. } | TExprKind::DerivedDefault { .. } => {}
        TExprKind::ClosureLit { captures, .. } => {
            for c in captures {
                collect_expr_names(c, used);
            }
        }
        TExprKind::DerivedClone { value } => collect_expr_names(value, used),
        TExprKind::DerivedEq { lhs, rhs, .. } => {
            collect_expr_names(lhs, used);
            collect_expr_names(rhs, used);
        }
        TExprKind::Unary { expr, .. } => collect_expr_names(expr, used),
        TExprKind::Binary { lhs, rhs, .. } => {
            collect_expr_names(lhs, used);
            collect_expr_names(rhs, used);
        }
        TExprKind::Call { args, .. } => {
            for a in args {
                collect_expr_names(a, used);
            }
        }
        TExprKind::CallIndirect { callee, args } => {
            collect_expr_names(callee, used);
            for a in args {
                collect_expr_names(a, used);
            }
        }
        TExprKind::MakeDyn { value, .. } => collect_expr_names(value, used),
        TExprKind::DynCall { object, args, .. } => {
            collect_expr_names(object, used);
            for a in args {
                collect_expr_names(a, used);
            }
        }
        TExprKind::StructLit { fields, .. } => {
            for (_, f) in fields {
                collect_expr_names(f, used);
            }
        }
        TExprKind::EnumLit { fields, .. } => {
            for f in fields {
                collect_expr_names(f, used);
            }
        }
        TExprKind::Field { base, .. } | TExprKind::TupleField { base, .. } => {
            collect_expr_names(base, used)
        }
        TExprKind::Index { base, index } => {
            collect_expr_names(base, used);
            collect_expr_names(index, used);
        }
        TExprKind::Ref { expr, .. } | TExprKind::Deref(expr) => collect_expr_names(expr, used),
        TExprKind::Cast { expr, .. } => collect_expr_names(expr, used),
        TExprKind::Tuple(items) | TExprKind::ArrayLit(items) => {
            for i in items {
                collect_expr_names(i, used);
            }
        }
        TExprKind::RepeatArray { value, .. } => collect_expr_names(value, used),
        TExprKind::Format { args, .. } | TExprKind::Print { args, .. } => {
            for a in args {
                collect_expr_names(a, used);
            }
        }
        TExprKind::VecPush { vec, value, .. } => {
            collect_expr_names(vec, used);
            collect_expr_names(value, used);
        }
        TExprKind::VecIndex { vec, index, .. } | TExprKind::VecGet { vec, index, .. } => {
            collect_expr_names(vec, used);
            collect_expr_names(index, used);
        }
        TExprKind::VecRemove { vec, index, .. } => {
            collect_expr_names(vec, used);
            collect_expr_names(index, used);
        }
        TExprKind::VecInsert {
            vec, index, value, ..
        } => {
            collect_expr_names(vec, used);
            collect_expr_names(index, used);
            collect_expr_names(value, used);
        }
        TExprKind::VecTruncate { vec, len, .. } => {
            collect_expr_names(vec, used);
            collect_expr_names(len, used);
        }
        TExprKind::VecReserve {
            vec, additional, ..
        } => {
            collect_expr_names(vec, used);
            collect_expr_names(additional, used);
        }
        TExprKind::HashMapInsert {
            map, key, value, ..
        } => {
            collect_expr_names(map, used);
            collect_expr_names(key, used);
            collect_expr_names(value, used);
        }
        TExprKind::HashMapGet { map, key, .. }
        | TExprKind::HashMapContains { map, key, .. }
        | TExprKind::HashMapRemove { map, key, .. } => {
            collect_expr_names(map, used);
            collect_expr_names(key, used);
        }
        TExprKind::HashMapLen { map, .. } | TExprKind::HashMapClear { map, .. } => {
            collect_expr_names(map, used)
        }
        TExprKind::ArrayAsSlice { array, .. } => collect_expr_names(array, used),
        TExprKind::SliceLen { slice } => collect_expr_names(slice, used),
        TExprKind::StringFrom { value } | TExprKind::StringLen { value } => {
            collect_expr_names(value, used)
        }
        TExprKind::StringPushStr { string, value } => {
            collect_expr_names(string, used);
            collect_expr_names(value, used);
        }
        TExprKind::StringPushChar { string, value } => {
            collect_expr_names(string, used);
            collect_expr_names(value, used);
        }
        TExprKind::StringClear { string } => collect_expr_names(string, used),
        TExprKind::MakeAny { value } => collect_expr_names(value, used),
        TExprKind::Await { future } => collect_expr_names(future, used),
        TExprKind::VecLen { vec, .. }
        | TExprKind::VecAsSlice { vec, .. }
        | TExprKind::VecPop { vec, .. }
        | TExprKind::VecFirst { vec, .. }
        | TExprKind::VecLast { vec, .. } => collect_expr_names(vec, used),
        _ => {}
    }
}

fn remove_dead_locals(block: &mut TBlock, keep: &HashSet<String>, used: &HashSet<String>) {
    block.stmts.retain(|stmt| match stmt {
        TStmt::Let { name, ty, init, owned, .. } => {
            if used.contains(name) || keep.contains(name) {
                return true;
            }
            !can_remove_let(*owned, ty, init.as_ref())
        }
        _ => true,
    });
    for stmt in &mut block.stmts {
        match stmt {
            TStmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                remove_dead_locals(then_branch, keep, used);
                if let Some(b) = else_branch {
                    remove_dead_locals(b, keep, used);
                }
            }
            TStmt::While { body, .. } | TStmt::Loop { body } | TStmt::ForRange { body, .. }
            | TStmt::ForEach { body, .. } => remove_dead_locals(body, keep, used),
            TStmt::Match { arms, .. } => {
                for arm in arms {
                    remove_dead_locals(&mut arm.body, keep, used);
                }
            }
            TStmt::Block(b) => remove_dead_locals(b, keep, used),
            _ => {}
        }
    }
}

fn can_remove_let(owned: bool, ty: &Ty, init: Option<&TExpr>) -> bool {
    let init = match init {
        Some(e) => e,
        None => return !owned,
    };
    if !is_pure_expr(init) {
        return false;
    }
    if owned && may_need_drop(ty) {
        return false;
    }
    true
}

/// Conservative purity check: expressions that cannot observe or change state
/// (and cannot panic or allocate).
fn is_pure_expr(expr: &TExpr) -> bool {
    match &expr.kind {
        TExprKind::Int(_)
        | TExprKind::Float(_)
        | TExprKind::Bool(_)
        | TExprKind::Char(_)
        | TExprKind::Str(_)
        | TExprKind::CStr(_)
        | TExprKind::Var(_)
        | TExprKind::EnvField { .. }
        | TExprKind::FnRef { .. }
        | TExprKind::Unit => true,
        TExprKind::Unary { expr, .. } => is_pure_expr(expr),
        TExprKind::Binary { lhs, rhs, .. } => is_pure_expr(lhs) && is_pure_expr(rhs),
        TExprKind::Cast { expr, .. } => is_pure_expr(expr),
        TExprKind::Tuple(items) | TExprKind::ArrayLit(items) => items.iter().all(is_pure_expr),
        TExprKind::RepeatArray { value, .. } => is_pure_expr(value),
        TExprKind::Field { base, .. } | TExprKind::TupleField { base, .. } => is_pure_expr(base),
        TExprKind::StructLit { fields, .. } => fields.iter().all(|(_, f)| is_pure_expr(f)),
        TExprKind::EnumLit { fields, .. } => fields.iter().all(is_pure_expr),
        TExprKind::Ref { expr, .. } => is_pure_expr(expr),
        _ => false,
    }
}

/// Conservative interpretation of `type_needs_drop` from the C backend.
fn may_need_drop(ty: &Ty) -> bool {
    match ty {
        Ty::String | Ty::Vec(_) | Ty::HashMap(..) | Ty::Any | Ty::Dyn(_) | Ty::FnPtr(..) => true,
        Ty::Tuple(items) => items.iter().any(may_need_drop),
        Ty::Array(inner, _) => may_need_drop(inner),
        Ty::Adt { .. } => true,
        _ => false,
    }
}

fn strip_keep_stmts(block: &mut TBlock) {
    block.stmts.retain(|stmt| !matches!(stmt, TStmt::Keep(_)));
    for stmt in &mut block.stmts {
        match stmt {
            TStmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                strip_keep_stmts(then_branch);
                if let Some(b) = else_branch {
                    strip_keep_stmts(b);
                }
            }
            TStmt::While { body, .. } | TStmt::Loop { body } | TStmt::ForRange { body, .. }
            | TStmt::ForEach { body, .. } => strip_keep_stmts(body),
            TStmt::Match { arms, .. } => {
                for arm in arms {
                    strip_keep_stmts(&mut arm.body);
                }
            }
            TStmt::Block(b) => strip_keep_stmts(b),
            _ => {}
        }
    }
}

fn recompute_vec_types(program: &mut Program) {
    let mut vecs: BTreeSet<Ty> = BTreeSet::new();
    let mut types: Vec<Ty> = Vec::new();
    for s in &program.structs {
        for f in &s.fields {
            types.push(f.ty.clone());
        }
    }
    for e in &program.enums {
        for v in &e.variants {
            for f in &v.fields {
                types.push(f.ty.clone());
            }
        }
    }
    for f in &program.fns {
        for p in &f.params {
            types.push(p.ty.clone());
        }
        types.push(f.ret.clone());
        collect_block_types(&f.body, &mut types);
        for d in &f.defers {
            collect_block_types(d, &mut types);
        }
    }
    for g in &program.globals {
        types.push(g.ty.clone());
        collect_expr_types(&g.init, &mut types);
    }
    for ty in types {
        collect_vec_types(&ty, &mut vecs);
    }
    program.vec_types = vecs.into_iter().collect();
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
            TStmt::Match {
                scrutinee, arms, ..
            } => {
                collect_expr_types(scrutinee, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        collect_expr_types(g, out);
                    }
                    let guard_block = TBlock {
                        stmts: arm.guard_stmts.clone(),
                        tail: None,
                    };
                    collect_block_types(&guard_block, out);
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

fn collect_expr_types(expr: &TExpr, out: &mut Vec<Ty>) {
    out.push(expr.ty.clone());
    match &expr.kind {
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
        TExprKind::CallIndirect { callee, args } => {
            collect_expr_types(callee, out);
            for a in args {
                collect_expr_types(a, out);
            }
        }
        TExprKind::MakeDyn { value, concrete, .. } => {
            collect_expr_types(value, out);
            out.push(concrete.clone());
        }
        TExprKind::DynCall { object, args, .. } => {
            collect_expr_types(object, out);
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
        TExprKind::Cast { expr, from, to } => {
            collect_expr_types(expr, out);
            out.push(from.clone());
            out.push(to.clone());
        }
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
        TExprKind::VecPush { vec, value, elem, .. } => {
            collect_expr_types(vec, out);
            collect_expr_types(value, out);
            out.push(elem.clone());
        }
        TExprKind::VecLen { vec, elem } => {
            collect_expr_types(vec, out);
            out.push(elem.clone());
        }
        TExprKind::VecGet { vec, index, elem }
        | TExprKind::VecIndex { vec, index, elem } => {
            collect_expr_types(vec, out);
            collect_expr_types(index, out);
            out.push(elem.clone());
        }
        TExprKind::VecRemove { vec, index, elem } => {
            collect_expr_types(vec, out);
            collect_expr_types(index, out);
            out.push(elem.clone());
        }
        TExprKind::VecInsert {
            vec, index, value, elem, ..
        } => {
            collect_expr_types(vec, out);
            collect_expr_types(index, out);
            collect_expr_types(value, out);
            out.push(elem.clone());
        }
        TExprKind::VecTruncate { vec, len, elem } => {
            collect_expr_types(vec, out);
            collect_expr_types(len, out);
            out.push(elem.clone());
        }
        TExprKind::VecReserve {
            vec, additional, elem,
        } => {
            collect_expr_types(vec, out);
            collect_expr_types(additional, out);
            out.push(elem.clone());
        }
        TExprKind::StringFrom { value } | TExprKind::StringLen { value } => {
            collect_expr_types(value, out)
        }
        TExprKind::StringPushStr { string, value } | TExprKind::StringPushChar { string, value } => {
            collect_expr_types(string, out);
            collect_expr_types(value, out);
        }
        TExprKind::StringClear { string } => collect_expr_types(string, out),
        TExprKind::MakeAny { value } => collect_expr_types(value, out),
        TExprKind::Await { future } => collect_expr_types(future, out),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checker;
    use crate::module;
    use std::fs;

    fn check_source(source: &str) -> Program {
        let dir = std::env::temp_dir().join(format!(
            "iron_ir_test_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let root = dir.join("root.fe");
        fs::write(&root, source).unwrap();
        let tree = module::load_project(&root, &[]).unwrap();
        let program = checker::check(&tree).unwrap();
        let _ = fs::remove_dir_all(&dir);
        program
    }

    #[test]
    fn split_and_merge_roundtrip() {
        let program = check_source(
            "fn used() -> i32 { 1 }\n\
             fn dead() -> i32 { 2 }\n\
             fn main() -> i32 { used() }\n",
        );
        let units = split(program);
        assert!(units.iter().any(|u| u.unit == GLOBAL_UNIT));
        assert!(units.iter().any(|u| u.unit.ends_with("root.fe")));
        let merged = merge(units);
        let names: Vec<&str> = merged.fns.iter().map(|f| f.name.as_str()).collect();
        assert!(names.iter().any(|n| n.contains("used")));
        assert!(names.iter().any(|n| n.contains("dead")));
    }

    #[test]
    fn dce_removes_dead_functions_but_keeps_volatile() {
        let mut program = check_source(
            "fn used() -> i32 { 1 }\n\
             fn dead() -> i32 { 2 }\n\
             @volatile\n\
             fn kept() -> i32 { 3 }\n\
             fn main() -> i32 { used() }\n",
        );
        optimize(&mut program, false);
        let names: Vec<&str> = program.fns.iter().map(|f| f.name.as_str()).collect();
        assert!(names.iter().any(|n| n.contains("used")));
        assert!(names.iter().any(|n| n.contains("kept")), "{:?}", names);
        assert!(names.iter().any(|n| n.contains("main")), "{:?}", names);
        assert!(!names.iter().any(|n| n.contains("dead")), "{:?}", names);
    }

    #[test]
    fn dce_removes_unused_types_but_keeps_volatile_types() {
        let mut program = check_source(
            "struct Dead { x: i32 }\n\
             @volatile\n\
             struct Kept { x: i32 }\n\
             struct Used { x: i32 }\n\
             fn main() { let u = Used { x: 1 }; let _ = u.x; }\n",
        );
        optimize(&mut program, false);
        let names: Vec<&str> = program.structs.iter().map(|s| s.name.as_str()).collect();
        assert!(names.iter().any(|n| n.ends_with("Used")), "{:?}", names);
        assert!(names.iter().any(|n| n.ends_with("Kept")), "{:?}", names);
        assert!(!names.iter().any(|n| n.ends_with("Dead")), "{:?}", names);
    }

    #[test]
    fn redundant_elimination_drops_unused_locals_and_unreachable_code() {
        let mut program = check_source(
            "fn main() -> i32 {\n\
                 let unused = 1 + 2;\n\
                 @volatile\n\
                 let kept = 7;\n\
                 while true { return 4; let after = 9; }\n\
                 return 5;\n\
             }\n",
        );
        optimize(&mut program, false);
        let main = program.fns.iter().find(|f| f.source_name == "main").unwrap();
        let lets: Vec<&str> = main
            .body
            .stmts
            .iter()
            .filter_map(|s| match s {
                TStmt::Let { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert!(!lets.iter().any(|n| n.contains("unused")), "{:?}", lets);
        assert!(lets.iter().any(|n| n.contains("kept")), "{:?}", lets);
        assert!(!lets.iter().any(|n| n.contains("after")), "{:?}", lets);
        assert!(matches!(main.body.stmts.last(), Some(TStmt::Return(_))));
    }

    #[test]
    fn folds_constant_conditionals() {
        let mut program = check_source(
            "fn main() -> i32 {\n\
                 if true { return 1; }\n\
                 return 2;\n\
             }\n",
        );
        optimize(&mut program, false);
        let main = program.fns.iter().find(|f| f.source_name == "main").unwrap();
        assert!(matches!(main.body.stmts.first(), Some(TStmt::Block(_))));
    }

    #[test]
    fn folds_constant_arithmetic_and_comparisons() {
        let mut program = check_source(
            "fn main() -> i32 {\n\
                 let x = (2 + 3) * 4;\n\
                 if 5 < 4 { return 0; }\n\
                 return x;\n\
             }\n",
        );
        optimize(&mut program, false);
        let main = program.fns.iter().find(|f| f.source_name == "main").unwrap();
        let first_let = main
            .body
            .stmts
            .iter()
            .find_map(|s| match s {
                TStmt::Let { init: Some(e), .. } => Some(e),
                _ => None,
            })
            .unwrap();
        assert!(matches!(first_let.kind, TExprKind::Int(20)), "{:?}", first_let.kind);
        // The constant-false conditional is removed entirely.
        assert!(!main
            .body
            .stmts
            .iter()
            .any(|s| matches!(s, TStmt::If { .. })), "{:?}", main.body.stmts);
        assert!(matches!(main.body.stmts.last(), Some(TStmt::Return(Some(_)))));
    }

    #[test]
    fn cache_roundtrip_rejects_stale_entries() {
        let dir = std::env::temp_dir().join(format!("iron_ir_cache_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let program = check_source("fn main() {}\n");
        let unit = split(program)
            .into_iter()
            .find(|u| u.unit.ends_with("root.fe"))
            .unwrap();
        save_unit(&dir, "hash1", "cfg1", &unit).unwrap();
        let loaded = load_unit(&dir, &unit.unit, "hash1", "cfg1").unwrap();
        assert_eq!(loaded.unit, unit.unit);
        assert!(load_unit(&dir, &unit.unit, "hash2", "cfg1").is_none());
        assert!(load_unit(&dir, &unit.unit, "hash1", "cfg2").is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
