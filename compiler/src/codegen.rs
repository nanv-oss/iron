//! The C11/C17 code generator.
//!
//! Consumes the typed, monomorphic TIR and produces portable C. All types are
//! emitted in dependency order; the small runtime (`ironrt`) provides strings,
//! dynamic-array growth, printing and panics.

use crate::ast::{BinOp, UnOp};
use crate::checker::{c_type_name, sanitize_ident};
use crate::diag::{Diagnostic, Result};
use crate::tir::*;
use crate::types::{IntTy, Ty};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;

pub fn generate(program: &Program, test_mode: bool, no_main: bool) -> Result<String> {
    let mut cg = Codegen::new(program, test_mode, no_main);
    cg.run()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum TypeNode {
    Agg(String),
    Special(Ty),
}

impl TypeNode {
    fn key(&self) -> String {
        match self {
            TypeNode::Agg(name) => format!("agg:{}", name),
            TypeNode::Special(ty) => format!("ty:{}", ty),
        }
    }
}

struct Codegen<'a> {
    program: &'a Program,
    struct_map: HashMap<String, &'a TStruct>,
    enum_map: HashMap<String, &'a TEnum>,
    helpers: Vec<String>,
    helper_protos: Vec<String>,
    helper_id: usize,
    tmp_id: usize,
    loop_id: usize,
    match_id: usize,
    special_types: BTreeSet<Ty>,
    type_order: Vec<TypeNode>,
    emitted_helpers: HashSet<String>,
    test_mode: bool,
    no_main: bool,
    /// Stack of lexical drop scopes; each entry lists (c_name, type) for
    /// owned locals that must be dropped at scope exit, in declaration order.
    drop_scopes: Vec<Vec<(String, Ty)>>,
    /// Drop-scope depth of each enclosing loop body, used by `break`/`continue`.
    loop_drop_depths: Vec<usize>,
    /// Names of locals in the current function that own droppable values.
    droppable: HashSet<String>,
    /// Locals with a runtime drop flag (`_alive_<name>`) for conditional moves.
    alive_vars: HashSet<String>,
    /// Declared alive-flag paths for each droppable local root.
    alive_flag_keys: HashMap<String, HashSet<String>>,
    /// Deferred action bodies of the function currently being emitted.
    cur_defers: Vec<TBlock>,
    /// C expression for the current closure environment (inside a thunk).
    cur_closure_env: Option<String>,
    /// Named function -> generated env-first thunk function name.
    fn_thunks: HashMap<String, String>,
    /// Signature key -> generated indirect-call helper name.
    indirect_calls: HashMap<String, String>,
    helper_idx: usize,
    /// Inside an async worker, the `IronTask*` completing the current task.
    async_task_var: Option<String>,
}

impl<'a> Codegen<'a> {
    fn new(program: &'a Program, test_mode: bool, no_main: bool) -> Self {
        Self {
            program,
            struct_map: program
                .structs
                .iter()
                .map(|s| (s.name.clone(), s))
                .collect(),
            enum_map: program
                .enums
                .iter()
                .map(|e| (e.name.clone(), e))
                .collect(),
            helpers: Vec::new(),
            helper_protos: Vec::new(),
            helper_id: 0,
            tmp_id: 0,
            loop_id: 0,
            match_id: 0,
            special_types: BTreeSet::new(),
            type_order: Vec::new(),
            emitted_helpers: HashSet::new(),
            test_mode,
            no_main,
            drop_scopes: Vec::new(),
            loop_drop_depths: Vec::new(),
            droppable: HashSet::new(),
            alive_vars: HashSet::new(),
            alive_flag_keys: HashMap::new(),
            cur_defers: Vec::new(),
            cur_closure_env: None,
            fn_thunks: HashMap::new(),
            indirect_calls: HashMap::new(),
            helper_idx: 0,
            async_task_var: None,
        }
    }

    fn run(&mut self) -> Result<String> {
        self.collect_program_types()?;
        self.order_types()?;

        let mut prelude = String::new();
        self.emit_type_forward_decls(&mut prelude);
        for node in self.type_order.clone() {
            self.emit_type_node(&node, &mut prelude)?;
        }

        // Closure environment structs and destructor helpers.
        for closure in self.program.closures.clone() {
            let env_ty = closure_env_struct_name(&closure.thunk);
            let _ = writeln!(prelude, "typedef struct {} {{", env_ty);
            if closure.captures.is_empty() {
                let _ = writeln!(prelude, "    uint8_t _dummy;");
            }
            for (i, cap) in closure.captures.iter().enumerate() {
                let _ = writeln!(prelude, "    {} f{};", self.c_ty(&cap.ty), i);
            }
            let _ = writeln!(prelude, "}} {};\n", env_ty);
            let drop_name = closure_drop_env_name(&closure.thunk);
            self.helper_protos
                .push(format!("static void {}(void* raw);", drop_name));
            let mut body = format!(
                "static void {}(void* raw) {{\n    {}* env = ({}*)raw;\n",
                drop_name, env_ty, env_ty
            );
            for (i, cap) in closure.captures.iter().enumerate() {
                if let Some(drop_fn) = self.emit_drop_fn(&cap.ty)? {
                    let _ = writeln!(body, "    {}(&env->f{});", drop_fn, i);
                }
            }
            let _ = writeln!(body, "    iron_free(raw);\n}}");
            self.helpers.push(body);
        }

        // HashMap support functions (hash/eq helpers, operations).
        let maps: Vec<Ty> = self
            .special_types
            .iter()
            .filter(|t| matches!(t, Ty::HashMap(..)))
            .cloned()
            .collect();
        for map in &maps {
            self.emit_hashmap_helpers(map)?;
        }

        // Vec helper functions.
        let vecs: Vec<Ty> = self
            .special_types
            .iter()
            .filter(|t| matches!(t, Ty::Vec(_)))
            .cloned()
            .collect();
        for ty in &vecs {
            self.emit_vec_helpers(ty, &mut prelude)?;
        }

        // Extern prototypes.
        for ext in &self.program.externs {
            let mut parts: Vec<String> = ext
                .params
                .iter()
                .map(|p| format!("{} {}", self.c_ty(&p.ty), p.name))
                .collect();
            if ext.variadic {
                parts.push("...".to_string());
            }
            let params = if parts.is_empty() {
                "void".to_string()
            } else {
                parts.join(", ")
            };
            let _ = writeln!(
                prelude,
                "{} {}({});",
                self.c_ret_ty(&ext.ret),
                ext.name,
                params
            );
        }

        // Globals.
        for g in &self.program.globals {
            let init = self.emit_expr(&g.init)?;
            let _ = writeln!(prelude, "static {} {} = {};", self.c_ty(&g.ty), g.name, init);
        }

        let mut fn_protos = String::new();
        // Prototypes for all functions so definition order is irrelevant.
        for f in &self.program.fns {
            let params = if f.params.is_empty() {
                "void".to_string()
            } else {
                f.params
                    .iter()
                    .map(|p| format!("{} {}", self.c_ty(&p.ty), p.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let storage = if f.exported { "" } else { "static " };
            let export = if f.exported { "IRON_SHARED_EXPORT " } else { "" };
            let _ = writeln!(
                fn_protos,
                "{}{}{} {}({});",
                storage,
                export,
                self.c_ret_ty(&self.fn_exposed_ret(f)),
                f.name,
                params
            );
        }

        // Function bodies. Helpers (formatting, debug, vtables) are collected
        // while emitting bodies and are placed after the prototypes below.
        let mut fn_bodies = String::new();
        for f in &self.program.fns {
            self.emit_fn(f, &mut fn_bodies)?;
        }

        let mut tail = String::new();
        if self.test_mode {
            self.emit_test_main(&mut tail)?;
        } else if !self.no_main {
            self.emit_main_wrapper(&mut tail)?;
        }

        let mut out = String::new();
        out.push_str("/* Generated by ironc. Do not edit. */\n");
        out.push_str("#include \"ironrt.h\"\n");
        out.push_str("#include <stdint.h>\n");
        out.push_str("#include <stddef.h>\n");
        out.push_str("#include <stdbool.h>\n");
        out.push_str("#include <stdio.h>\n");
        out.push_str("#include <string.h>\n");
        out.push_str("#include <math.h>\n");
        out.push_str("#if defined(_WIN32) && defined(IRON_BUILD_SHARED)\n");
        out.push_str("#define IRON_SHARED_EXPORT __declspec(dllexport)\n");
        out.push_str("#else\n");
        out.push_str("#define IRON_SHARED_EXPORT\n");
        out.push_str("#endif\n");
        out.push_str("\n");
        out.push_str(&prelude);
        out.push_str(&fn_protos);
        out.push('\n');
        for proto in &self.helper_protos {
            out.push_str(proto);
            out.push('\n');
        }
        if !self.helper_protos.is_empty() {
            out.push('\n');
        }
        for helper in &self.helpers {
            out.push_str(helper);
            out.push('\n');
        }
        out.push_str(&fn_bodies);
        out.push_str(&tail);
        out.push('\n');
        Ok(out)
    }

    // -----------------------------------------------------------------
    // Type collection and ordering
    // -----------------------------------------------------------------

    fn collect_program_types(&mut self) -> Result<()> {
        let mut raw: Vec<Ty> = Vec::new();
        for s in &self.program.structs {
            for f in &s.fields {
                raw.push(f.ty.clone());
            }
        }
        for e in &self.program.enums {
            for v in &e.variants {
                for f in &v.fields {
                    raw.push(f.ty.clone());
                }
            }
        }
        for f in &self.program.fns {
            for p in &f.params {
                raw.push(p.ty.clone());
            }
            raw.push(f.ret.clone());
            collect_block_tys(&f.body, &mut raw);
            for d in &f.defers {
                collect_block_tys(d, &mut raw);
            }
        }
        for e in &self.program.externs {
            for p in &e.params {
                raw.push(p.ty.clone());
            }
            raw.push(e.ret.clone());
        }
        for g in &self.program.globals {
            raw.push(g.ty.clone());
        }
        for closure in &self.program.closures {
            for cap in &closure.captures {
                raw.push(cap.ty.clone());
            }
        }
        for ty in raw {
            collect_special_types(&ty, &mut self.special_types);
        }
        // Trait-object vtable signatures may introduce more special types.
        loop {
            let before = self.special_types.len();
            let dyn_types: Vec<Ty> = self
                .special_types
                .iter()
                .filter(|t| matches!(t, Ty::Dyn(_)))
                .cloned()
                .collect();
            for d in dyn_types {
                if let Ty::Dyn(tp) = d {
                    if let Some(def) = self
                        .program
                        .dyn_traits
                        .iter()
                        .find(|x| x.name == tp)
                        .cloned()
                    {
                        for m in &def.methods {
                            for (_, t) in &m.params {
                                collect_special_types(t, &mut self.special_types);
                            }
                            collect_special_types(&m.ret, &mut self.special_types);
                        }
                    }
                }
            }
            if self.special_types.len() == before {
                break;
            }
        }
        Ok(())
    }

    fn all_nodes(&self) -> BTreeSet<TypeNode> {
        let mut nodes = BTreeSet::new();
        for s in &self.program.structs {
            nodes.insert(TypeNode::Agg(s.name.clone()));
        }
        for e in &self.program.enums {
            nodes.insert(TypeNode::Agg(e.name.clone()));
        }
        for ty in &self.special_types {
            nodes.insert(TypeNode::Special(ty.clone()));
        }
        nodes
    }

    fn node_deps(&self, node: &TypeNode) -> Vec<TypeNode> {
        match node {
            TypeNode::Agg(name) => {
                let mut deps = Vec::new();
                if let Some(s) = self.struct_map.get(name) {
                    for f in &s.fields {
                        deps.extend(self.complete_deps(&f.ty));
                    }
                } else if let Some(e) = self.enum_map.get(name) {
                    for v in &e.variants {
                        for f in &v.fields {
                            deps.extend(self.complete_deps(&f.ty));
                        }
                    }
                }
                deps
            }
            TypeNode::Special(ty) => match ty {
                Ty::Vec(_) | Ty::Slice(_) => Vec::new(),
                Ty::HashMap(k, v) => {
                    let mut deps = self.complete_deps(k);
                    deps.extend(self.complete_deps(v));
                    deps
                }
                Ty::Array(inner, _) => self.complete_deps(inner),
                Ty::Tuple(items) => items
                    .iter()
                    .flat_map(|t| self.complete_deps(t))
                    .collect(),
                Ty::FnPtr(params, ret) => {
                    let mut deps = Vec::new();
                    for p in params {
                        deps.extend(self.complete_deps(p));
                    }
                    deps.extend(self.complete_deps(ret));
                    deps
                }
                Ty::Dyn(trait_path) => {
                    let mut deps = Vec::new();
                    if let Some(def) = self
                        .program
                        .dyn_traits
                        .iter()
                        .find(|d| &d.name == trait_path)
                    {
                        for m in &def.methods {
                            for (_, t) in &m.params {
                                deps.extend(self.complete_deps(t));
                            }
                            deps.extend(self.complete_deps(&m.ret));
                        }
                    }
                    deps
                }
                _ => Vec::new(),
            },
        }
    }

    fn complete_deps(&self, ty: &Ty) -> Vec<TypeNode> {
        match ty {
            Ty::Adt { base, args } => vec![TypeNode::Agg(Ty::adt_key(base, args))],
            Ty::Vec(_) | Ty::Slice(_) | Ty::Array(..) | Ty::Tuple(_) | Ty::FnPtr(..) | Ty::Dyn(_)
            | Ty::HashMap(..) => vec![TypeNode::Special(ty.clone())],
            _ => Vec::new(),
        }
    }

    fn order_types(&mut self) -> Result<()> {
        let mut nodes = self.all_nodes();
        // Close over dependencies.
        let mut stack: Vec<TypeNode> = nodes.iter().cloned().collect();
        while let Some(node) = stack.pop() {
            for dep in self.node_deps(&node) {
                if nodes.insert(dep.clone()) {
                    stack.push(dep);
                }
            }
        }
        let mut state: HashMap<String, u8> = HashMap::new(); // 1 = visiting, 2 = done
        let mut order = Vec::new();
        for node in nodes.iter() {
            self.visit_node(node, &nodes, &mut state, &mut order)?;
        }
        self.type_order = order;
        Ok(())
    }

    fn visit_node(
        &self,
        node: &TypeNode,
        nodes: &BTreeSet<TypeNode>,
        state: &mut HashMap<String, u8>,
        order: &mut Vec<TypeNode>,
    ) -> Result<()> {
        let key = node.key();
        match state.get(&key).copied() {
            Some(2) => return Ok(()),
            Some(1) => {
                return Err(Diagnostic::bare(format!(
                    "recursive type `{}` has infinite size",
                    match node {
                        TypeNode::Agg(n) => n.clone(),
                        TypeNode::Special(t) => t.to_string(),
                    }
                )))
            }
            _ => {}
        }
        state.insert(key.clone(), 1);
        for dep in self.node_deps(node) {
            if nodes.contains(&dep) {
                self.visit_node(&dep, nodes, state, order)?;
            }
        }
        state.insert(key, 2);
        order.push(node.clone());
        Ok(())
    }

    fn node_name(&self, node: &TypeNode) -> String {
        match node {
            TypeNode::Agg(name) => c_adt_name(name),
            TypeNode::Special(ty) => c_type_name(ty),
        }
    }

    fn emit_type_forward_decls(&self, out: &mut String) {
        for node in &self.type_order {
            if matches!(node, TypeNode::Special(Ty::FnPtr(..))) {
                continue;
            }
            let name = self.node_name(node);
            let _ = writeln!(out, "typedef struct {} {};", name, name);
        }
        out.push('\n');
    }

    fn emit_type_node(&mut self, node: &TypeNode, out: &mut String) -> Result<()> {
        match node {
            TypeNode::Agg(name) => {
                if let Some(s) = self.struct_map.get(name).copied() {
                    let cname = c_adt_name(name);
                    let _ = writeln!(out, "struct {} {{", cname);
                    if s.fields.is_empty() {
                        let _ = writeln!(out, "    uint8_t _dummy;");
                    }
                    for f in &s.fields {
                        let _ = writeln!(out, "    {} {};", self.c_ty(&f.ty), f.name);
                    }
                    let _ = writeln!(out, "}};\n");
                } else if let Some(e) = self.enum_map.get(name).copied() {
                    let cname = c_adt_name(name);
                    let tag = format!("{}_Tag", cname);
                    let _ = writeln!(out, "typedef enum {} {{", tag);
                    for (i, v) in e.variants.iter().enumerate() {
                        let _ = writeln!(out, "    {}__V{} = {},", cname, i, i);
                        let _ = v;
                    }
                    let _ = writeln!(out, "}} {};", tag);
                    let _ = writeln!(out, "struct {} {{", cname);
                    let _ = writeln!(out, "    {} tag;", tag);
                    let payload_variants: Vec<_> = e
                        .variants
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| !v.fields.is_empty())
                        .collect();
                    if !payload_variants.is_empty() {
                        let _ = writeln!(out, "    union {{");
                        for (i, v) in payload_variants {
                            let _ = writeln!(out, "        struct {{");
                            for f in &v.fields {
                                let _ = writeln!(out, "            {} {};", self.c_ty(&f.ty), f.name);
                            }
                            let _ = writeln!(out, "        }} v{};", i);
                        }
                        let _ = writeln!(out, "    }} payload;");
                    }
                    let _ = writeln!(out, "}};\n");
                }
            }
            TypeNode::Special(ty) => {
                let name = c_type_name(ty);
                match ty {
                    Ty::Vec(inner) => {
                        let elem = self.c_ty(inner);
                        let _ = writeln!(out, "struct {} {{", name);
                        let _ = writeln!(out, "    {}* data;", elem);
                        let _ = writeln!(out, "    size_t len;");
                        let _ = writeln!(out, "    size_t cap;");
                        let _ = writeln!(out, "}};\n");
                    }
                    Ty::Slice(inner) => {
                        let elem = self.c_ty(inner);
                        let _ = writeln!(out, "struct {} {{", name);
                        let _ = writeln!(out, "    {}* data;", elem);
                        let _ = writeln!(out, "    size_t len;");
                        let _ = writeln!(out, "}};\n");
                    }
                    Ty::Array(inner, n) => {
                        let _ = writeln!(out, "struct {} {{", name);
                        if *n == 0 {
                            let _ = writeln!(out, "    uint8_t _dummy;");
                        } else {
                            let _ = writeln!(out, "    {} data[{}];", self.c_ty(inner), n);
                        }
                        let _ = writeln!(out, "}};\n");
                    }
                    Ty::Tuple(items) => {
                        let _ = writeln!(out, "struct {} {{", name);
                        if items.is_empty() {
                            let _ = writeln!(out, "    uint8_t _dummy;");
                        }
                        for (i, item) in items.iter().enumerate() {
                            let _ = writeln!(out, "    {} f{};", self.c_ty(item), i);
                        }
                        let _ = writeln!(out, "}};\n");
                    }
                    Ty::FnPtr(..) => {
                        // Function values use the universal `IronClosure`
                        // struct declared in ironrt.h.
                    }
                    Ty::HashMap(k, v) => {
                        let map_name = name.clone();
                        let entry = format!("{}_Entry", map_name);
                        let kt = self.c_ty(k);
                        let vt = self.c_ty(v);
                        let _ = writeln!(
                            out,
                            "typedef struct {{ {} key; {} value; bool occupied; }} {};",
                            kt, vt, entry
                        );
                        let _ = writeln!(out, "struct {} {{", map_name);
                        let _ = writeln!(out, "    {}* entries;", entry);
                        let _ = writeln!(out, "    size_t len;");
                        let _ = writeln!(out, "    size_t cap;");
                        let _ = writeln!(out, "}};\n");
                    }
                    Ty::Dyn(trait_path) => {
                        let def = self
                            .program
                            .dyn_traits
                            .iter()
                            .find(|d| &d.name == trait_path)
                            .ok_or_else(|| {
                                Diagnostic::bare(format!(
                                    "missing trait object metadata for `{}`",
                                    trait_path
                                ))
                            })?;
                        let vtable = format!("{}_VTable", name);
                        let _ = writeln!(out, "typedef struct {} {{", vtable);
                        for (i, m) in def.methods.iter().enumerate() {
                            let ret = self.c_ret_ty(&m.ret);
                            let mut params = vec!["void* self".to_string()];
                            for (pname, pty) in &m.params {
                                params.push(format!("{} {}", self.c_ty(pty), pname));
                            }
                            let _ = writeln!(
                                out,
                                "    {} (*m{})({});",
                                ret,
                                i,
                                params.join(", ")
                            );
                        }
                        let _ = writeln!(out, "}} {};", vtable);
                        let _ = writeln!(out, "struct {} {{", name);
                        let _ = writeln!(out, "    void* data;");
                        let _ = writeln!(out, "    const {}* vtable;", vtable);
                        let _ = writeln!(out, "}};\n");
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn emit_vec_helpers(&mut self, ty: &Ty, out: &mut String) -> Result<()> {
        let Ty::Vec(inner) = ty else {
            return Ok(());
        };
        let name = c_type_name(ty);
        if !self.emitted_helpers.insert(name.clone()) {
            return Ok(());
        }
        let elem = self.c_ty(inner);
        let _ = writeln!(out, "static {} {}__new(void) {{", name, name);
        let _ = writeln!(out, "    {} v = {{ NULL, 0, 0 }};", name);
        let _ = writeln!(out, "    return v;");
        let _ = writeln!(out, "}}");
        let _ = writeln!(
            out,
            "static void {}__push({}* v, {} value) {{",
            name, name, elem
        );
        let _ = writeln!(
            out,
            "    if (v->len == v->cap) iron_vec_reserve((void**)&v->data, &v->cap, sizeof({}), v->len + 1);",
            elem
        );
        let _ = writeln!(out, "    v->data[v->len++] = value;");
        let _ = writeln!(out, "}}");
        let _ = writeln!(out, "static size_t {}__len({} v) {{", name, name);
        let _ = writeln!(out, "    return v.len;");
        let _ = writeln!(out, "}}");
        let _ = writeln!(
            out,
            "static {}* {}__index({}* v, size_t i) {{",
            elem, name, name
        );
        let _ = writeln!(
            out,
            "    if (i >= v->len) iron_panic(iron_str_cstr(\"index out of bounds\"));"
        );
        let _ = writeln!(out, "    return &v->data[i];");
        let _ = writeln!(out, "}}");
        let _ = writeln!(out, "static void {}__clear({}* v) {{", name, name);
        let _ = writeln!(out, "    v->len = 0;");
        let _ = writeln!(out, "}}");

        // Option-returning helpers are only needed when Option<T> exists.
        let option_key = Ty::adt_key("std::prelude::Option", std::slice::from_ref(inner));
        if let Some(opt) = self.enum_map.get(&option_key).cloned() {
            let opt_c = c_adt_name(&option_key);
            let none_idx = opt.variants.iter().position(|v| v.name == "None");
            let some_idx = opt.variants.iter().position(|v| v.name == "Some");
            if let (Some(none_idx), Some(some_idx)) = (none_idx, some_idx) {
                let _ = writeln!(out, "static {} {}__pop({}* v) {{", opt_c, name, name);
                let _ = writeln!(out, "    if (v->len == 0) return ({}){{ .tag = {}__V{} }};", opt_c, opt_c, none_idx);
                let _ = writeln!(out, "    v->len--;");
                let _ = writeln!(out, "    return ({}){{ .tag = {}__V{}, .payload.v{}.f0 = v->data[v->len] }};", opt_c, opt_c, some_idx, some_idx);
                let _ = writeln!(out, "}}");

                let _ = writeln!(out, "static {} {}__get({} v, size_t i) {{", opt_c, name, name);
                let _ = writeln!(out, "    if (i >= v.len) return ({}){{ .tag = {}__V{} }};", opt_c, opt_c, none_idx);
                let _ = writeln!(out, "    return ({}){{ .tag = {}__V{}, .payload.v{}.f0 = v.data[i] }};", opt_c, opt_c, some_idx, some_idx);
                let _ = writeln!(out, "}}");

                let _ = writeln!(out, "static {} {}__first({} v) {{", opt_c, name, name);
                let _ = writeln!(out, "    if (v.len == 0) return ({}){{ .tag = {}__V{} }};", opt_c, opt_c, none_idx);
                let _ = writeln!(out, "    return ({}){{ .tag = {}__V{}, .payload.v{}.f0 = v.data[0] }};", opt_c, opt_c, some_idx, some_idx);
                let _ = writeln!(out, "}}");

                let _ = writeln!(out, "static {} {}__last({} v) {{", opt_c, name, name);
                let _ = writeln!(out, "    if (v.len == 0) return ({}){{ .tag = {}__V{} }};", opt_c, opt_c, none_idx);
                let _ = writeln!(out, "    return ({}){{ .tag = {}__V{}, .payload.v{}.f0 = v.data[v.len - 1] }};", opt_c, opt_c, some_idx, some_idx);
                let _ = writeln!(out, "}}");
            }
        }

        let _ = writeln!(out, "static {} {}__remove({}* v, size_t i) {{", elem, name, name);
        let _ = writeln!(out, "    if (i >= v->len) iron_panic(iron_str_cstr(\"index out of bounds\"));");
        let _ = writeln!(out, "    {} value = v->data[i];", elem);
        let _ = writeln!(out, "    for (size_t j = i; j + 1 < v->len; j++) v->data[j] = v->data[j + 1];");
        let _ = writeln!(out, "    v->len--;");
        let _ = writeln!(out, "    return value;");
        let _ = writeln!(out, "}}");

        let _ = writeln!(out, "static void {}__insert({}* v, size_t i, {} value) {{", name, name, elem);
        let _ = writeln!(out, "    if (i > v->len) iron_panic(iron_str_cstr(\"index out of bounds\"));");
        let _ = writeln!(out, "    iron_vec_reserve((void**)&v->data, &v->cap, sizeof({}), v->len + 1);", elem);
        let _ = writeln!(out, "    for (size_t j = v->len; j > i; j--) v->data[j] = v->data[j - 1];");
        let _ = writeln!(out, "    v->data[i] = value;");
        let _ = writeln!(out, "    v->len++;");
        let _ = writeln!(out, "}}");

        let _ = writeln!(out, "static void {}__truncate({}* v, size_t n) {{", name, name);
        let _ = writeln!(out, "    if (n < v->len) v->len = n;");
        let _ = writeln!(out, "}}");

        let _ = writeln!(out, "static void {}__reserve({}* v, size_t additional) {{", name, name);
        let _ = writeln!(out, "    iron_vec_reserve((void**)&v->data, &v->cap, sizeof({}), v->len + additional);", elem);
        let _ = writeln!(out, "}}");
        out.push('\n');
        // Nested Vec element types need their helpers too.
        if let Ty::Vec(_) = **inner {
            self.emit_vec_helpers(inner, out)?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // C types
    // -----------------------------------------------------------------

    fn c_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => "uint8_t".into(),
            Ty::Never => "uint8_t".into(),
            Ty::Bool => "bool".into(),
            Ty::Char => "uint32_t".into(),
            Ty::Str => "IronStr".into(),
            Ty::String => "IronString".into(),
            Ty::Any => "IronAny".into(),
            Ty::Int(IntTy::I8) => "int8_t".into(),
            Ty::Int(IntTy::I16) => "int16_t".into(),
            Ty::Int(IntTy::I32) => "int32_t".into(),
            Ty::Int(IntTy::I64) => "int64_t".into(),
            Ty::Int(IntTy::I128) => "int128_unsupported".into(),
            Ty::Int(IntTy::U8) => "uint8_t".into(),
            Ty::Int(IntTy::U16) => "uint16_t".into(),
            Ty::Int(IntTy::U32) => "uint32_t".into(),
            Ty::Int(IntTy::U64) => "uint64_t".into(),
            Ty::Int(IntTy::U128) => "uint128_unsupported".into(),
            Ty::Int(IntTy::Usize) => "size_t".into(),
            Ty::Int(IntTy::Isize) => "ptrdiff_t".into(),
            Ty::Float(crate::types::FloatTy::F32) => "float".into(),
            Ty::Float(crate::types::FloatTy::F64) => "double".into(),
            Ty::Adt { .. }
            | Ty::Vec(_)
            | Ty::HashMap(..)
            | Ty::Array(..)
            | Ty::Slice(_)
            | Ty::Tuple(_)
            | Ty::Dyn(_) => c_type_name(ty),
            Ty::Ref(_, inner) | Ty::RawPtr(_, inner) => {
                if **inner == Ty::Unit {
                    "void*".to_string()
                } else {
                    format!("{}*", self.c_ty(inner))
                }
            }
            Ty::FnPtr(..) => "IronClosure".into(),
            Ty::Param(name) => format!("iron_param_{}", sanitize_ident(name)),
            Ty::Error => "uint8_t".into(),
        }
    }

    fn c_ret_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit | Ty::Never => "void".into(),
            _ => self.c_ty(ty),
        }
    }

    // -----------------------------------------------------------------
    // Functions
    // -----------------------------------------------------------------

    fn fn_exposed_ret(&self, f: &TFn) -> Ty {
        if f.is_async {
            Ty::adt("std::async::Future", vec![f.ret.clone()])
        } else {
            f.ret.clone()
        }
    }

    fn emit_fn(&mut self, f: &TFn, out: &mut String) -> Result<()> {
        if f.is_async {
            return self.emit_async_fn(f, out);
        }
        let params = if f.params.is_empty() {
            "void".to_string()
        } else {
            f.params
                .iter()
                .map(|p| format!("{} {}", self.c_ty(&p.ty), p.name))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let storage = if f.exported { "" } else { "static " };
        let export = if f.exported { "IRON_SHARED_EXPORT " } else { "" };
        let _ = writeln!(
            out,
            "{}{}{} {}({}) {{",
            storage,
            export,
            self.c_ret_ty(&f.ret),
            f.name,
            params
        );
        self.drop_scopes.clear();
        self.loop_drop_depths.clear();
        self.droppable.clear();
        self.alive_vars.clear();
        self.alive_flag_keys.clear();
        self.cur_defers = f.defers.clone();
        self.cur_closure_env = None;
        self.drop_scopes.push(Vec::new());
        let mut body = String::new();
        if f.closure_env.is_some() {
            let env_ty = closure_env_struct_name(&f.name);
            let raw = f
                .params
                .first()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "__iron_env".to_string());
            let _ = writeln!(
                body,
                "    {}* __iron_env_ptr = ({}*){};",
                env_ty, env_ty, raw
            );
            self.cur_closure_env = Some("__iron_env_ptr".to_string());
        }
        for id in 0..f.defers.len() {
            self.indent(&mut body, 1);
            let _ = writeln!(body, "bool {} = false;", defer_flag_name(id));
        }
        for p in &f.params {
            if self.type_needs_drop(&p.ty) {
                self.droppable.insert(p.name.clone());
                self.declare_alive_flags(&p.name, &p.ty, &mut body, 1)?;
                self.drop_scopes[0].push((p.name.clone(), p.ty.clone()));
            }
        }
        // The function body is the function's top-level C scope (no extra
        // braces), so deferred actions can see body locals at exit.
        self.drop_scopes.push(Vec::new());
        self.emit_block_contents(&f.body, &mut body, 1)?;
        self.emit_all_defers(&mut body, 1)?;
        self.emit_scope_drops(1, &mut body, 1)?;
        self.drop_scopes.pop();
        self.emit_scope_drops(0, &mut body, 1)?;
        self.drop_scopes.pop();
        self.cur_defers.clear();
        self.cur_closure_env = None;
        out.push_str(&body);
        let _ = writeln!(out, "}}\n");
        Ok(())
    }

    fn emit_async_fn(&mut self, f: &TFn, out: &mut String) -> Result<()> {
        let inner = f.ret.clone();
        let future_ty = Ty::adt("std::async::Future", vec![inner.clone()]);
        let future_c = self.c_ty(&future_ty);
        let inner_c = self.c_ty(&inner);
        let worker = format!("{}__worker", f.name);
        let env_ty = format!("__iron_async_env_{}", sanitize_ident(&f.name));

        if !f.params.is_empty() {
            let _ = writeln!(out, "typedef struct {} {{", env_ty);
            for (i, p) in f.params.iter().enumerate() {
                let _ = writeln!(out, "    {} f{};", self.c_ty(&p.ty), i);
            }
            let _ = writeln!(out, "}} {};\n", env_ty);
        }

        // Worker: unpack moved arguments from the environment, then run the
        // body. Returns complete the task through `iron_task_complete`.
        let _ = writeln!(
            out,
            "static void {}(void* __raw, IronTask* __iron_task) {{",
            worker
        );
        let mut body = String::new();
        if !f.params.is_empty() {
            let _ = writeln!(body, "    {}* __env = ({}*)__raw;", env_ty, env_ty);
            for (i, p) in f.params.iter().enumerate() {
                let _ = writeln!(
                    body,
                    "    {} {} = __env->f{};",
                    self.c_ty(&p.ty),
                    p.name,
                    i
                );
            }
            let _ = writeln!(body, "    iron_free(__raw);");
        }
        self.drop_scopes.clear();
        self.loop_drop_depths.clear();
        self.droppable.clear();
        self.alive_vars.clear();
        self.alive_flag_keys.clear();
        self.cur_defers = f.defers.clone();
        self.cur_closure_env = None;
        self.async_task_var = Some("__iron_task".to_string());
        self.drop_scopes.push(Vec::new());
        for id in 0..f.defers.len() {
            let _ = writeln!(body, "    bool {} = false;", defer_flag_name(id));
        }
        for p in &f.params {
            if self.type_needs_drop(&p.ty) {
                self.droppable.insert(p.name.clone());
                self.declare_alive_flags(&p.name, &p.ty, &mut body, 1)?;
                self.drop_scopes[0].push((p.name.clone(), p.ty.clone()));
            }
        }
        self.drop_scopes.push(Vec::new());
        self.emit_block_contents(&f.body, &mut body, 1)?;
        if inner == Ty::Unit {
            self.indent(&mut body, 1);
            let _ = writeln!(body, "iron_task_complete(__iron_task, NULL);");
        }
        self.emit_all_defers(&mut body, 1)?;
        self.emit_scope_drops(1, &mut body, 1)?;
        self.drop_scopes.pop();
        self.emit_scope_drops(0, &mut body, 1)?;
        self.drop_scopes.pop();
        self.async_task_var = None;
        self.cur_defers.clear();
        out.push_str(&body);
        let _ = writeln!(out, "}}\n");

        // Wrapper: move arguments into an environment and eagerly spawn.
        let params = if f.params.is_empty() {
            "void".to_string()
        } else {
            f.params
                .iter()
                .map(|p| format!("{} {}", self.c_ty(&p.ty), p.name))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let storage = if f.exported { "" } else { "static " };
        let export = if f.exported { "IRON_SHARED_EXPORT " } else { "" };
        let _ = writeln!(
            out,
            "{}{}{} {}({}) {{",
            storage, export, future_c, f.name, params
        );
        if !f.params.is_empty() {
            let _ = writeln!(
                out,
                "    {}* __env = ({}*)iron_alloc(sizeof({}));",
                env_ty, env_ty, env_ty
            );
            for (i, p) in f.params.iter().enumerate() {
                let _ = writeln!(out, "    __env->f{} = {};", i, p.name);
            }
        }
        let env_arg = if f.params.is_empty() { "NULL" } else { "__env" };
        let result_size = if inner == Ty::Unit {
            "0".to_string()
        } else {
            format!("sizeof({})", inner_c)
        };
        let result_drop = self.emit_async_result_drop(&inner)?;
        let drop_arg = result_drop.as_deref().unwrap_or("NULL");
        let _ = writeln!(
            out,
            "    IronTask* __task = iron_task_spawn({}, {}, {}, {});",
            worker, env_arg, result_size, drop_arg
        );
        let _ = writeln!(out, "    {} __future;", future_c);
        let _ = writeln!(out, "    __future.f0 = (size_t)__task;");
        let _ = writeln!(out, "    return __future;");
        let _ = writeln!(out, "}}\n");
        Ok(())
    }

    fn emit_async_result_drop(&mut self, inner: &Ty) -> Result<Option<String>> {
        let Some(drop_fn) = self.emit_drop_fn(inner)? else {
            return Ok(None);
        };
        let cty = self.c_ty(inner);
        let name = format!("iron_async_drop_{}", sanitize_ident(&c_type_name(inner)));
        let key = format!("async_result_drop:{}", inner);
        if self.emitted_helpers.insert(key) {
            let mut f = String::new();
            let _ = writeln!(f, "static void {}(void* raw) {{", name);
            let _ = writeln!(f, "    {}(({}*)raw);", drop_fn, cty);
            let _ = writeln!(f, "}}");
            self.helper_protos
                .push(format!("static void {}(void* raw);", name));
            self.helpers.push(f);
        }
        Ok(Some(name))
    }

    fn emit_await_helper(&mut self, inner: &Ty) -> Result<String> {
        let key = format!("await:{}", inner);
        let name = format!(
            "iron_await_{}",
            sanitize_ident(&c_type_name(inner))
        );
        if self.emitted_helpers.insert(key) {
            let future_ty = Ty::adt("std::async::Future", vec![inner.clone()]);
            let future_c = self.c_ty(&future_ty);
            let inner_c = self.c_ty(inner);
            let mut f = String::new();
            if *inner == Ty::Unit {
                let _ = writeln!(f, "static uint8_t {}({} f) {{", name, future_c);
                let _ = writeln!(
                    f,
                    "    iron_task_wait_into((IronTask*)f.f0, NULL, 0);"
                );
                let _ = writeln!(f, "    return 0;");
                let _ = writeln!(f, "}}");
                self.helper_protos
                    .push(format!("static uint8_t {}({} f);", name, future_c));
            } else {
                let _ = writeln!(f, "static {} {}({} f) {{", inner_c, name, future_c);
                let _ = writeln!(f, "    {} out;", inner_c);
                let _ = writeln!(f, "    memset(&out, 0, sizeof(out));");
                let _ = writeln!(
                    f,
                    "    iron_task_wait_into((IronTask*)f.f0, &out, sizeof(out));"
                );
                let _ = writeln!(f, "    return out;");
                let _ = writeln!(f, "}}");
                self.helper_protos
                    .push(format!("static {} {}({} f);", inner_c, name, future_c));
            }
            self.helpers.push(f);
        }
        Ok(name)
    }

    fn emit_block(
        &mut self,
        block: &TBlock,
        out: &mut String,
        indent: usize,
        _ret_ty: &Ty,
        _fn_body: bool,
    ) -> Result<()> {
        self.drop_scopes.push(Vec::new());
        self.emit_block_contents(block, out, indent)?;
        let depth = self.drop_scopes.len() - 1;
        self.emit_scope_drops(depth, out, indent)?;
        self.drop_scopes.pop();
        Ok(())
    }

    fn emit_block_contents(
        &mut self,
        block: &TBlock,
        out: &mut String,
        indent: usize,
    ) -> Result<()> {
        for stmt in &block.stmts {
            self.emit_stmt(stmt, out, indent)?;
        }
        if let Some(tail) = &block.tail {
            let expr = self.emit_expr(tail)?;
            if !expr.is_empty() {
                self.indent(out, indent);
                let _ = writeln!(out, "{};", expr);
            }
        }
        Ok(())
    }

    /// Emit drops for the loop body (with its own drop scope and loop marker).
    fn emit_loop_body(&mut self, body: &TBlock, out: &mut String, indent: usize) -> Result<()> {
        self.drop_scopes.push(Vec::new());
        let depth = self.drop_scopes.len();
        self.loop_drop_depths.push(depth);
        self.emit_block_contents(body, out, indent)?;
        self.emit_scope_drops(depth - 1, out, indent)?;
        self.loop_drop_depths.pop();
        self.drop_scopes.pop();
        Ok(())
    }

    fn join_alive_key(prefix: &str, segment: &str) -> String {
        if prefix.is_empty() {
            segment.to_string()
        } else if segment.is_empty() {
            prefix.to_string()
        } else {
            format!("{}_{}", prefix, segment)
        }
    }

    fn path_key(path: &[usize]) -> String {
        path.iter()
            .map(|i| format!("f{}", i))
            .collect::<Vec<_>>()
            .join("_")
    }

    fn place_path_parts(e: &TExpr) -> Option<(String, Vec<usize>)> {
        match &e.kind {
            TExprKind::Var(name) => Some((name.clone(), Vec::new())),
            TExprKind::Field { base, index } | TExprKind::TupleField { base, index } => {
                let (root, mut path) = Self::place_path_parts(base)?;
                path.push(*index);
                Some((root, path))
            }
            _ => None,
        }
    }

    fn place_c_expr(root: &str, path: &[usize]) -> String {
        let mut out = root.to_string();
        for idx in path {
            let _ = write!(out, ".f{}", idx);
        }
        out
    }

    fn collect_drop_paths_into(&self, ty: &Ty, key: &str, out: &mut Vec<(String, Ty)>) {
        if !self.type_needs_drop(ty) {
            return;
        }
        out.push((key.to_string(), ty.clone()));
        match ty {
            Ty::Tuple(items) => {
                for (i, item) in items.iter().enumerate() {
                    let child_key = Self::join_alive_key(key, &format!("f{}", i));
                    self.collect_drop_paths_into(item, &child_key, out);
                }
            }
            Ty::Adt { .. } => {
                let Some(adt_key) = ty.adt_key_of() else {
                    return;
                };
                if let Some(s) = self.struct_map.get(&adt_key) {
                    let fields = s.fields.clone();
                    for (i, field) in fields.iter().enumerate() {
                        let child_key = Self::join_alive_key(key, &format!("f{}", i));
                        self.collect_drop_paths_into(&field.ty, &child_key, out);
                    }
                } else if let Some(e) = self.enum_map.get(&adt_key) {
                    let variants = e.variants.clone();
                    for (vi, variant) in variants.iter().enumerate() {
                        for (fi, field) in variant.fields.iter().enumerate() {
                            let child_key = Self::join_alive_key(
                                key,
                                &format!("v{}_f{}", vi, fi),
                            );
                            self.collect_drop_paths_into(&field.ty, &child_key, out);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn collect_drop_paths(&self, ty: &Ty) -> Vec<(String, Ty)> {
        let mut out = Vec::new();
        self.collect_drop_paths_into(ty, "", &mut out);
        out
    }

    fn declare_alive_flags(
        &mut self,
        root: &str,
        ty: &Ty,
        out: &mut String,
        indent: usize,
    ) -> Result<()> {
        if !self.type_needs_drop(ty) {
            return Ok(());
        }
        let paths = self.collect_drop_paths(ty);
        let mut keys = HashSet::new();
        for (key, _) in paths {
            keys.insert(key.clone());
            self.indent(out, indent);
            let _ = writeln!(out, "bool {} = true;", alive_place_name(root, &key));
        }
        self.alive_vars.insert(root.to_string());
        self.alive_flag_keys.insert(root.to_string(), keys);
        Ok(())
    }

    fn reset_alive_flags(
        &mut self,
        root: &str,
        key_prefix: &str,
        ty: &Ty,
        out: &mut String,
        indent: usize,
    ) -> Result<()> {
        let Some(keys) = self.alive_flag_keys.get(root).cloned() else {
            return Ok(());
        };
        let paths = self.collect_drop_paths(ty);
        for (rel, _) in paths {
            let full = if rel.is_empty() {
                key_prefix.to_string()
            } else {
                Self::join_alive_key(key_prefix, &rel)
            };
            if keys.contains(&full) {
                self.indent(out, indent);
                let _ = writeln!(out, "{} = true;", alive_place_name(root, &full));
            }
        }
        Ok(())
    }

    fn emit_drop_guarded(
        &mut self,
        place: &str,
        root: &str,
        key: &str,
        ty: &Ty,
        out: &mut String,
        indent: usize,
    ) -> Result<()> {
        if !self.type_needs_drop(ty) {
            return Ok(());
        }
        let flag = alive_place_name(root, key);
        self.indent(out, indent);
        let _ = writeln!(out, "if ({}) {{", flag);
        self.emit_drop_contents(place, root, key, ty, out, indent + 1)?;
        self.indent(out, indent + 1);
        let _ = writeln!(out, "{} = false;", flag);
        self.indent(out, indent);
        let _ = writeln!(out, "}}");
        Ok(())
    }

    fn emit_drop_contents(
        &mut self,
        place: &str,
        root: &str,
        key: &str,
        ty: &Ty,
        out: &mut String,
        indent: usize,
    ) -> Result<()> {
        if !self.type_needs_drop(ty) {
            return Ok(());
        }
        if let Ty::Adt { .. } = ty {
            if let Some(key) = ty.adt_key_of() {
                if let Some(custom) = self.program.custom_drops.get(&key).cloned() {
                    self.indent(out, indent);
                    let _ = writeln!(out, "{}(&({}));", custom, place);
                }
            }
        }
        match ty {
            Ty::Tuple(items) => {
                let items = items.clone();
                for (i, item) in items.iter().enumerate() {
                    if self.type_needs_drop(item) {
                        let child_place = format!("({}).f{}", place, i);
                        let child_key =
                            Self::join_alive_key(key, &format!("f{}", i));
                        self.emit_drop_guarded(
                            &child_place,
                            root,
                            &child_key,
                            item,
                            out,
                            indent,
                        )?;
                    }
                }
                Ok(())
            }
            Ty::Adt { .. } => {
                let Some(adt_key) = ty.adt_key_of() else {
                    return Ok(());
                };
                if let Some(s) = self.struct_map.get(&adt_key) {
                    let fields = s.fields.clone();
                    for (i, field) in fields.iter().enumerate() {
                        if self.type_needs_drop(&field.ty) {
                            let child_place = format!("({}).f{}", place, i);
                            let child_key =
                                Self::join_alive_key(key, &format!("f{}", i));
                            self.emit_drop_guarded(
                                &child_place,
                                root,
                                &child_key,
                                &field.ty,
                                out,
                                indent,
                            )?;
                        }
                    }
                    Ok(())
                } else if let Some(e) = self.enum_map.get(&adt_key) {
                    let cname = c_adt_name(&adt_key);
                    let variants = e.variants.clone();
                    self.indent(out, indent);
                    let _ = writeln!(out, "switch (({}).tag) {{", place);
                    for (vi, variant) in variants.iter().enumerate() {
                        self.indent(out, indent);
                        let _ = writeln!(out, "case {}__V{}:", cname, vi);
                        for (fi, field) in variant.fields.iter().enumerate() {
                            if self.type_needs_drop(&field.ty) {
                                let child_place = format!(
                                    "({}).payload.v{}.f{}",
                                    place, vi, fi
                                );
                                let child_key = Self::join_alive_key(
                                    key,
                                    &format!("v{}_f{}", vi, fi),
                                );
                                self.emit_drop_guarded(
                                    &child_place,
                                    root,
                                    &child_key,
                                    &field.ty,
                                    out,
                                    indent + 1,
                                )?;
                            }
                        }
                        self.indent(out, indent + 1);
                        let _ = writeln!(out, "break;");
                    }
                    self.indent(out, indent);
                    let _ = writeln!(out, "}}");
                    Ok(())
                } else if let Some(drop_fn) = self.emit_drop_fn(ty)? {
                    self.indent(out, indent);
                    let _ = writeln!(out, "{}(&({}));", drop_fn, place);
                    Ok(())
                } else {
                    Ok(())
                }
            }
            _ => {
                if let Some(drop_fn) = self.emit_drop_fn(ty)? {
                    self.indent(out, indent);
                    let _ = writeln!(out, "{}(&({}));", drop_fn, place);
                }
                Ok(())
            }
        }
    }

    fn emit_scope_drops(&mut self, depth: usize, out: &mut String, indent: usize) -> Result<()> {
        let entries = match self.drop_scopes.get(depth) {
            Some(e) => e.clone(),
            None => return Ok(()),
        };
        for (name, ty) in entries.iter().rev() {
            if !self.type_needs_drop(ty) {
                continue;
            }
            if self.alive_vars.contains(name) {
                self.emit_drop_guarded(name, name, "", ty, out, indent)?;
            } else if let Some(drop_fn) = self.emit_drop_fn(ty)? {
                self.indent(out, indent);
                let _ = writeln!(out, "{}(&{});", drop_fn, name);
            }
        }
        Ok(())
    }

    fn emit_all_drops(&mut self, out: &mut String, indent: usize) -> Result<()> {
        for depth in (0..self.drop_scopes.len()).rev() {
            self.emit_scope_drops(depth, out, indent)?;
        }
        Ok(())
    }

    fn emit_all_defers(&mut self, out: &mut String, indent: usize) -> Result<()> {
        for id in (0..self.cur_defers.len()).rev() {
            let flag = defer_flag_name(id);
            let body = self.cur_defers[id].clone();
            self.indent(out, indent);
            let _ = writeln!(out, "if ({}) {{", flag);
            self.indent(out, indent + 1);
            let _ = writeln!(out, "{} = false;", flag);
            self.emit_block(&body, out, indent + 1, &Ty::Unit, false)?;
            self.indent(out, indent);
            let _ = writeln!(out, "}}");
        }
        Ok(())
    }

    fn emit_loop_exit_drops(&mut self, out: &mut String, indent: usize) -> Result<()> {
        let target = self.loop_drop_depths.last().copied().unwrap_or(0);
        if target == 0 {
            return Ok(());
        }
        for depth in (target - 1..self.drop_scopes.len()).rev() {
            self.emit_scope_drops(depth, out, indent)?;
        }
        Ok(())
    }

    fn type_needs_drop(&self, ty: &Ty) -> bool {
        match ty {
            Ty::String | Ty::Vec(_) | Ty::HashMap(..) | Ty::Any | Ty::FnPtr(..) => true,
            Ty::Tuple(items) => items.iter().any(|t| self.type_needs_drop(t)),
            Ty::Array(inner, _) => self.type_needs_drop(inner),
            Ty::Adt { base, args } => {
                let key = Ty::adt_key(base, args);
                if self.program.custom_drops.contains_key(&key) {
                    return true;
                }
                if let Some(s) = self.struct_map.get(&key) {
                    s.fields.iter().any(|f| self.type_needs_drop(&f.ty))
                } else if let Some(e) = self.enum_map.get(&key) {
                    e.variants
                        .iter()
                        .any(|v| v.fields.iter().any(|f| self.type_needs_drop(&f.ty)))
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// Generate (or reuse) a destructor for `ty`, returning its C name.
    fn emit_drop_fn(&mut self, ty: &Ty) -> Result<Option<String>> {
        if !self.type_needs_drop(ty) {
            return Ok(None);
        }
        let cty = self.c_ty(ty);
        let (name, key) = if matches!(ty, Ty::FnPtr(..)) {
            (
                "iron_glue_drop_IronClosure".to_string(),
                "glue_drop:IronClosure".to_string(),
            )
        } else {
            (
                format!("iron_glue_drop_{}", sanitize_ident(&cty)),
                format!("glue_drop:{}", ty),
            )
        };
        if !self.emitted_helpers.insert(key) {
            return Ok(Some(name));
        }
        self.helper_protos
            .push(format!("static void {}({}* v);", name, cty));
        let mut f = String::new();
        let _ = writeln!(f, "static void {}({}* v) {{", name, cty);
        match ty {
            Ty::String => {
                let _ = writeln!(f, "    iron_string_free(v);");
            }
            Ty::Vec(inner) => {
                if let Some(sub) = self.emit_drop_fn(inner)? {
                    let _ = writeln!(
                        f,
                        "    for (size_t i = 0; i < v->len; i++) {}(&v->data[i]);",
                        sub
                    );
                }
                let _ = writeln!(f, "    iron_free(v->data);");
                let _ = writeln!(f, "    v->data = NULL; v->len = 0; v->cap = 0;");
            }
            Ty::HashMap(k, val) => {
                let kd = self.emit_drop_fn(k)?;
                let vd = self.emit_drop_fn(val)?;
                if kd.is_some() || vd.is_some() {
                    let _ = writeln!(f, "    if (v->entries != NULL) {{");
                    let _ = writeln!(f, "        for (size_t i = 0; i < v->cap; i++) {{");
                    let _ = writeln!(f, "            if (!v->entries[i].occupied) continue;");
                    if let Some(sub) = &kd {
                        let _ = writeln!(f, "            {}(&v->entries[i].key);", sub);
                    }
                    if let Some(sub) = &vd {
                        let _ = writeln!(f, "            {}(&v->entries[i].value);", sub);
                    }
                    let _ = writeln!(f, "        }}");
                    let _ = writeln!(f, "    }}");
                }
                let _ = writeln!(f, "    iron_free(v->entries);");
                let _ = writeln!(f, "    v->entries = NULL; v->len = 0; v->cap = 0;");
            }
            Ty::Any => {
                let _ = writeln!(f, "    iron_any_drop(v);");
            }
            Ty::FnPtr(..) => {
                let _ = writeln!(f, "    if (v->env != NULL) {{");
                let _ = writeln!(f, "        if (v->drop_env != NULL) v->drop_env(v->env);");
                let _ = writeln!(f, "        v->env = NULL;");
                let _ = writeln!(f, "    }}");
            }
            Ty::Tuple(items) => {
                for (i, item) in items.iter().enumerate() {
                    if let Some(sub) = self.emit_drop_fn(item)? {
                        let _ = writeln!(f, "    {}(&v->f{});", sub, i);
                    }
                }
            }
            Ty::Array(inner, _) => {
                if let Some(sub) = self.emit_drop_fn(inner)? {
                    let _ = writeln!(
                        f,
                        "    for (size_t i = 0; i < sizeof(v->data) / sizeof(v->data[0]); i++) {}(&v->data[i]);",
                        sub
                    );
                }
            }
            Ty::Adt { base, args } => {
                let adt_key = Ty::adt_key(base, args);
                if let Some(custom) = self.program.custom_drops.get(&adt_key).cloned() {
                    let _ = writeln!(f, "    {}(v);", custom);
                }
                if let Some(s) = self.struct_map.get(&adt_key).cloned() {
                    for (i, field) in s.fields.iter().enumerate() {
                        if let Some(sub) = self.emit_drop_fn(&field.ty)? {
                            let _ = writeln!(f, "    {}(&v->f{});", sub, i);
                        }
                    }
                } else if let Some(e) = self.enum_map.get(&adt_key).cloned() {
                    let cname = c_adt_name(&adt_key);
                    let _ = writeln!(f, "    switch (v->tag) {{");
                    for (vi, variant) in e.variants.iter().enumerate() {
                        let _ = writeln!(f, "    case {}__V{}:", cname, vi);
                        for (fi, field) in variant.fields.iter().enumerate() {
                            if let Some(sub) = self.emit_drop_fn(&field.ty)? {
                                let _ = writeln!(
                                    f,
                                    "        {}(&v->payload.v{}.f{});",
                                    sub, vi, fi
                                );
                            }
                        }
                        let _ = writeln!(f, "        break;");
                    }
                    let _ = writeln!(f, "    }}");
                }
            }
            _ => {}
        }
        let _ = writeln!(f, "}}");
        self.helpers.push(f);
        Ok(Some(name))
    }

    fn emit_stmt(&mut self, stmt: &TStmt, out: &mut String, indent: usize) -> Result<()> {
        match stmt {
            TStmt::Let {
                name,
                ty,
                init,
                owned,
            } => {
                self.indent(out, indent);
                match init {
                    Some(e) => {
                        let value = self.emit_expr(e)?;
                        let _ = writeln!(out, "{} {} = {};", self.c_ty(ty), name, value);
                    }
                    None => {
                        let _ = writeln!(out, "{} {};", self.c_ty(ty), name);
                        self.indent(out, indent);
                        let _ = writeln!(out, "memset(&{}, 0, sizeof({}));", name, name);
                    }
                }
                if *owned && self.type_needs_drop(ty) {
                    self.droppable.insert(name.clone());
                    self.declare_alive_flags(name, ty, out, indent)?;
                    if let Some(scope) = self.drop_scopes.last_mut() {
                        scope.push((name.clone(), ty.clone()));
                    }
                }
            }
            TStmt::Forget { name, .. } => {
                self.indent(out, indent);
                let _ = writeln!(out, "memset(&{}, 0, sizeof({}));", name, name);
                if self.alive_vars.contains(name) {
                    self.indent(out, indent);
                    let _ = writeln!(out, "{} = false;", alive_name(name));
                }
            }
            TStmt::ForgetPlace { root, path, ty: _ } => {
                let place = Self::place_c_expr(root, path);
                self.indent(out, indent);
                let _ = writeln!(
                    out,
                    "memset(&({}), 0, sizeof({}));",
                    place, place
                );
                if self.alive_vars.contains(root) {
                    let key = Self::path_key(path);
                    self.indent(out, indent);
                    let _ = writeln!(
                        out,
                        "{} = false;",
                        alive_place_name(root, &key)
                    );
                }
            }
            TStmt::Defer { id } => {
                self.indent(out, indent);
                let _ = writeln!(out, "{} = true;", defer_flag_name(*id));
            }
            TStmt::Drop { value } => {
                if self.type_needs_drop(&value.ty) {
                    let v = self.emit_expr(value)?;
                    if let Some((root, path)) = Self::place_path_parts(value) {
                        let key = Self::path_key(&path);
                        if self.alive_vars.contains(&root)
                            && self
                                .alive_flag_keys
                                .get(&root)
                                .map(|keys| keys.contains(&key))
                                .unwrap_or(false)
                        {
                            self.emit_drop_guarded(
                                &v,
                                &root,
                                &key,
                                &value.ty,
                                out,
                                indent,
                            )?;
                        } else if let Some(drop_fn) = self.emit_drop_fn(&value.ty)? {
                            self.indent(out, indent);
                            let _ = writeln!(out, "{}(&({}));", drop_fn, v);
                        }
                    } else if let Some(drop_fn) = self.emit_drop_fn(&value.ty)? {
                        self.indent(out, indent);
                        let _ = writeln!(out, "{}(&({}));", drop_fn, v);
                    }
                }
            }
            TStmt::Expr(e) => {
                if matches!(e.kind, TExprKind::Unit) {
                    return Ok(());
                }
                let value = self.emit_expr(e)?;
                if !value.is_empty() {
                    self.indent(out, indent);
                    let _ = writeln!(out, "{};", value);
                }
            }
            TStmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c = self.emit_expr(cond)?;
                self.indent(out, indent);
                let _ = writeln!(out, "if ({}) {{", c);
                self.emit_block(then_branch, out, indent + 1, &Ty::Unit, false)?;
                self.indent(out, indent);
                if let Some(else_branch) = else_branch {
                    let _ = writeln!(out, "}} else {{");
                    self.emit_block(else_branch, out, indent + 1, &Ty::Unit, false)?;
                    self.indent(out, indent);
                }
                let _ = writeln!(out, "}}");
            }
            TStmt::While { cond, body } => {
                let c = self.emit_expr(cond)?;
                self.indent(out, indent);
                let _ = writeln!(out, "while ({}) {{", c);
                self.emit_loop_body(body, out, indent + 1)?;
                self.indent(out, indent);
                let _ = writeln!(out, "}}");
            }
            TStmt::Loop { body } => {
                self.indent(out, indent);
                let _ = writeln!(out, "for (;;) {{");
                self.emit_loop_body(body, out, indent + 1)?;
                self.indent(out, indent);
                let _ = writeln!(out, "}}");
            }
            TStmt::ForRange {
                var,
                ty,
                start,
                end,
                inclusive,
                body,
            } => {
                self.loop_id += 1;
                let id = self.loop_id;
                let start_var = format!("_start_{}", id);
                let end_var = format!("_end_{}", id);
                let cty = self.c_ty(ty);
                let s = self.emit_expr(start)?;
                let e = self.emit_expr(end)?;
                self.indent(out, indent);
                let _ = writeln!(out, "{{");
                self.indent(out, indent + 1);
                let _ = writeln!(out, "{} {} = {};", cty, start_var, s);
                self.indent(out, indent + 1);
                let _ = writeln!(out, "{} {} = {};", cty, end_var, e);
                self.indent(out, indent + 1);
                let op = if *inclusive { "<=" } else { "<" };
                let _ = writeln!(
                    out,
                    "for ({} {} = {}; {} {} {}; {}++) {{",
                    cty, var, start_var, var, op, end_var, var
                );
                self.emit_loop_body(body, out, indent + 2)?;
                self.indent(out, indent + 1);
                let _ = writeln!(out, "}}");
                self.indent(out, indent);
                let _ = writeln!(out, "}}");
            }
            TStmt::ForEach {
                var,
                elem,
                iter,
                body,
                by_ref,
            } => {
                self.loop_id += 1;
                let id = self.loop_id;
                let iter_var = format!("_iter_{}", id);
                let index_var = format!("_i_{}", id);
                let iter_ty = iter.ty.clone();
                let value = self.emit_expr(iter)?;
                let cty = self.c_ty(&iter_ty);
                self.indent(out, indent);
                let _ = writeln!(out, "{{");
                self.indent(out, indent + 1);
                let _ = writeln!(out, "{} {} = {};", cty, iter_var, value);
                let len = match &iter_ty {
                    Ty::Array(_, n) => n.to_string(),
                    _ => format!("{}.len", iter_var),
                };                self.indent(out, indent + 1);
                let _ = writeln!(
                    out,
                    "for (size_t {} = 0; {} < {}; {}++) {{",
                    index_var, index_var, len, index_var
                );
                let elem_ty = self.c_ty(elem);
                self.indent(out, indent + 2);
                if *by_ref {
                    let _ = writeln!(
                        out,
                        "{}* {} = &{}.data[{}];",
                        elem_ty, var, iter_var, index_var
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{} {} = {}.data[{}];",
                        elem_ty, var, iter_var, index_var
                    );
                }
                self.emit_loop_body(body, out, indent + 2)?;
                self.indent(out, indent + 1);
                let _ = writeln!(out, "}}");
                self.indent(out, indent);
                let _ = writeln!(out, "}}");
            }
            TStmt::Break(value) => {
                self.emit_loop_exit_drops(out, indent)?;
                self.indent(out, indent);
                match value {
                    Some(v) => {
                        let e = self.emit_expr(v)?;
                        let _ = writeln!(out, "return {}; /* break with value */", e);
                    }
                    None => {
                        let _ = writeln!(out, "break;");
                    }
                }
            }
            TStmt::Continue => {
                self.emit_loop_exit_drops(out, indent)?;
                self.indent(out, indent);
                let _ = writeln!(out, "continue;");
            }
            TStmt::Keep(_) => {}
            TStmt::Assign { target, op, value } => {
                let t = self.emit_expr(target)?;
                let v = self.emit_expr(value)?;
                match op {
                    Some(op) => {
                        self.indent(out, indent);
                        let _ = writeln!(out, "{} {}= {};", t, op.text(), v);
                    }
                    None => {
                        let target_parts = Self::place_path_parts(target);
                        let tracked_target = target_parts.as_ref().and_then(|(root, path)| {
                            if self.alive_vars.contains(root) {
                                Some((root.clone(), Self::path_key(path)))
                            } else {
                                None
                            }
                        });
                        if let Some((root, key)) = &tracked_target {
                            if self.type_needs_drop(&target.ty)
                                && self
                                    .alive_flag_keys
                                    .get(root)
                                    .map(|keys| keys.contains(key))
                                    .unwrap_or(false)
                            {
                                self.emit_drop_guarded(
                                    &t,
                                    root,
                                    key,
                                    &target.ty,
                                    out,
                                    indent,
                                )?;
                            }
                        } else {
                            let root = root_place_var(target);
                            let owning_place = self.type_needs_drop(&target.ty)
                                && root
                                    .as_ref()
                                    .map(|n| self.droppable.contains(n))
                                    .unwrap_or(false);
                            if owning_place {
                                if let Some(drop_fn) = self.emit_drop_fn(&target.ty)? {
                                    match root.filter(|n| self.alive_vars.contains(n)) {
                                        Some(name) => {
                                            self.indent(out, indent);
                                            let _ = writeln!(out, "if ({}) {{", alive_name(&name));
                                            self.indent(out, indent + 1);
                                            let _ = writeln!(out, "{}(&({}));", drop_fn, t);
                                            self.indent(out, indent);
                                            let _ = writeln!(out, "}}");
                                        }
                                        None => {
                                            self.indent(out, indent);
                                            let _ = writeln!(out, "{}(&({}));", drop_fn, t);
                                        }
                                    }
                                }
                            }
                        }
                        self.indent(out, indent);
                        let _ = writeln!(out, "{} = {};", t, v);
                        if let Some((root, key)) = &tracked_target {
                            if self.type_needs_drop(&target.ty) {
                                self.reset_alive_flags(
                                    root,
                                    key,
                                    &target.ty,
                                    out,
                                    indent,
                                )?;
                            }
                        } else if let TExprKind::Var(name) = &target.kind {
                            if self.type_needs_drop(&target.ty)
                                && self.alive_vars.contains(name)
                            {
                                self.indent(out, indent);
                                let _ = writeln!(out, "{} = true;", alive_name(name));
                            }
                        }
                    }
                }
            }
            TStmt::Return(value) => {
                if let Some(task) = self.async_task_var.clone() {
                    match value {
                        Some(v) => {
                            let e = self.emit_expr(v)?;
                            if v.ty.is_never() {
                                self.indent(out, indent);
                                let _ = writeln!(out, "{};", e);
                                self.emit_all_defers(out, indent)?;
                                self.emit_all_drops(out, indent)?;
                                self.indent(out, indent);
                                let _ = writeln!(out, "iron_task_complete({}, NULL);", task);
                                self.indent(out, indent);
                                let _ = writeln!(out, "return;");
                            } else if v.ty.is_unit() {
                                self.indent(out, indent);
                                let _ = writeln!(out, "{};", e);
                                self.emit_all_defers(out, indent)?;
                                self.emit_all_drops(out, indent)?;
                                self.indent(out, indent);
                                let _ = writeln!(out, "iron_task_complete({}, NULL);", task);
                                self.indent(out, indent);
                                let _ = writeln!(out, "return;");
                            } else {
                                self.tmp_id += 1;
                                let tmp = format!("_retval_{}", self.tmp_id);
                                self.indent(out, indent);
                                let _ = writeln!(out, "{} {} = {};", self.c_ty(&v.ty), tmp, e);
                                self.emit_all_defers(out, indent)?;
                                self.emit_all_drops(out, indent)?;
                                self.indent(out, indent);
                                let _ = writeln!(out, "iron_task_complete({}, &{});", task, tmp);
                                self.indent(out, indent);
                                let _ = writeln!(out, "return;");
                            }
                        }
                        None => {
                            self.emit_all_defers(out, indent)?;
                            self.emit_all_drops(out, indent)?;
                            self.indent(out, indent);
                            let _ = writeln!(out, "iron_task_complete({}, NULL);", task);
                            self.indent(out, indent);
                            let _ = writeln!(out, "return;");
                        }
                    }
                } else {
                match value {
                    Some(v) => {
                        let e = self.emit_expr(v)?;
                        if v.ty.is_never() {
                            self.indent(out, indent);
                            let _ = writeln!(out, "{};", e);
                            self.emit_all_defers(out, indent)?;
                            self.emit_all_drops(out, indent)?;
                        } else if v.ty.is_unit() {
                            self.indent(out, indent);
                            let _ = writeln!(out, "{};", e);
                            self.emit_all_defers(out, indent)?;
                            self.emit_all_drops(out, indent)?;
                            self.indent(out, indent);
                            let _ = writeln!(out, "return;");
                        } else {
                            self.tmp_id += 1;
                            let tmp = format!("_retval_{}", self.tmp_id);
                            self.indent(out, indent);
                            let _ = writeln!(out, "{} {} = {};", self.c_ty(&v.ty), tmp, e);
                            self.emit_all_defers(out, indent)?;
                            self.emit_all_drops(out, indent)?;
                            self.indent(out, indent);
                            let _ = writeln!(out, "return {};", tmp);
                        }
                    }
                    None => {
                        self.emit_all_defers(out, indent)?;
                        self.emit_all_drops(out, indent)?;
                        self.indent(out, indent);
                        let _ = writeln!(out, "return;");
                    }
                }
                }
            }
            TStmt::Match { scrutinee, arms, owned } => {
                self.emit_match(scrutinee, arms, *owned, out, indent)?;
            }
            TStmt::Block(block) => {
                self.indent(out, indent);
                let _ = writeln!(out, "{{");
                self.emit_block(block, out, indent + 1, &Ty::Unit, false)?;
                self.indent(out, indent);
                let _ = writeln!(out, "}}");
            }
        }
        Ok(())
    }

    fn emit_match(
        &mut self,
        scrutinee: &TExpr,
        arms: &[TArm],
        owned: bool,
        out: &mut String,
        indent: usize,
    ) -> Result<()> {
        self.match_id += 1;
        let id = self.match_id;
        let subject_var = format!("_m_{}", id);
        let value = self.emit_expr(scrutinee)?;
        self.indent(out, indent);
        let _ = writeln!(out, "{{");
        self.indent(out, indent + 1);
        let subject = if owned {
            let _ = writeln!(
                out,
                "{} {} = {};",
                self.c_ty(&scrutinee.ty),
                subject_var,
                value
            );
            subject_var.clone()
        } else {
            // Borrowing matches inspect the original place; copying the
            // scrutinee would leave references bound in arm results dangling.
            let _ = writeln!(
                out,
                "{}* {} = &({});",
                self.c_ty(&scrutinee.ty),
                subject_var,
                value
            );
            format!("(*{})", subject_var)
        };
        self.indent(out, indent + 1);
        let matched = format!("_matched_{}", id);
        let _ = writeln!(out, "bool {} = false;", matched);
        // The subject owns the scrutinee until arm bindings move fields out of
        // it (the moved slots are zeroed); it is dropped after the arms.
        self.drop_scopes.push(Vec::new());
        if owned && self.type_needs_drop(&scrutinee.ty) {
            self.declare_alive_flags(&subject_var, &scrutinee.ty, out, indent + 1)?;
            self.drop_scopes
                .last_mut()
                .unwrap()
                .push((subject_var.clone(), scrutinee.ty.clone()));
        }
        for arm in arms {
            let mut cond = String::new();
            let mut bindings: Vec<(String, Ty, String, String)> = Vec::new();
            self.emit_pattern(&arm.pat, &subject, &scrutinee.ty, "", &mut cond, &mut bindings)?;
            if cond.is_empty() {
                cond = "true".to_string();
            }
            self.indent(out, indent + 1);
            let _ = writeln!(out, "if (!{} && ({})) {{", matched, cond);
            self.drop_scopes.push(Vec::new());
            for (name, ty, init, _) in &bindings {
                self.indent(out, indent + 2);
                let _ = writeln!(out, "{} {} = {};", self.c_ty(ty), name, init);
                if self.type_needs_drop(ty) {
                    self.declare_alive_flags(name, ty, out, indent + 2)?;
                    self.drop_scopes
                        .last_mut()
                        .unwrap()
                        .push((name.clone(), ty.clone()));
                }
            }
            let guard = match &arm.guard {
                Some(g) => Some(self.emit_expr(g)?),
                None => None,
            };
            match guard {
                Some(g) => {
                    self.indent(out, indent + 2);
                    let _ = writeln!(out, "if ({}) {{", g);
                    for stmt in &arm.guard_stmts {
                        self.emit_stmt(stmt, out, indent + 3)?;
                    }
                    // Owned bindings moved from the subject are only transferred
                    // after the guard succeeds; on failure the subject stays intact
                    // for later arms and the aliases are not dropped.
                    self.emit_binding_moves(&bindings, &subject, owned, out, indent + 3);
                    self.indent(out, indent + 3);
                    let _ = writeln!(out, "{} = true;", matched);
                    self.emit_block(&arm.body, out, indent + 3, &Ty::Unit, false)?;
                    let depth = self.drop_scopes.len() - 1;
                    self.emit_scope_drops(depth, out, indent + 3)?;
                    self.indent(out, indent + 2);
                    let _ = writeln!(out, "}}");
                }
                None => {
                    self.emit_binding_moves(&bindings, &subject, owned, out, indent + 2);
                    self.indent(out, indent + 2);
                    let _ = writeln!(out, "{} = true;", matched);
                    self.emit_block(&arm.body, out, indent + 2, &Ty::Unit, false)?;
                    let depth = self.drop_scopes.len() - 1;
                    self.emit_scope_drops(depth, out, indent + 2)?;
                }
            }
            self.drop_scopes.pop();
            self.indent(out, indent + 1);
            let _ = writeln!(out, "}}");
        }
        self.indent(out, indent + 1);
        let _ = writeln!(out, "if (!{}) {{", matched);
        self.indent(out, indent + 2);
        let _ = writeln!(
            out,
            "iron_panic(iron_str_cstr(\"non-exhaustive when\"));"
        );
        self.indent(out, indent + 1);
        let _ = writeln!(out, "}}");
        let depth = self.drop_scopes.len() - 1;
        self.emit_scope_drops(depth, out, indent + 1)?;
        self.drop_scopes.pop();
        self.indent(out, indent);
        let _ = writeln!(out, "}}");
        Ok(())
    }

    fn emit_binding_moves(
        &mut self,
        bindings: &[(String, Ty, String, String)],
        subject: &str,
        owned: bool,
        out: &mut String,
        indent: usize,
    ) {
        if !owned {
            return;
        }
        for (_, ty, init, path_key) in bindings {
            if self.type_needs_drop(ty) && init.starts_with(subject) {
                self.indent(out, indent);
                let _ = writeln!(out, "memset(&({}), 0, sizeof({}));", init, init);
                if self.alive_vars.contains(subject)
                    && self
                        .alive_flag_keys
                        .get(subject)
                        .map(|keys| keys.contains(path_key))
                        .unwrap_or(false)
                {
                    self.indent(out, indent);
                    let _ = writeln!(
                        out,
                        "{} = false;",
                        alive_place_name(subject, path_key)
                    );
                }
            }
        }
    }

    fn emit_pattern(
        &mut self,
        pat: &TPat,
        subject: &str,
        subject_ty: &Ty,
        path_key: &str,
        cond: &mut String,
        bindings: &mut Vec<(String, Ty, String, String)>,
    ) -> Result<()> {
        match pat {
            TPat::Wild => {
                cond.push_str("true");
            }
            TPat::Binding {
                name,
                ty,
                by_ref,
                ..
            } => {
                let init = if *by_ref {
                    format!("&({})", subject)
                } else {
                    subject.to_string()
                };
                bindings.push((name.clone(), ty.clone(), init, path_key.to_string()));
                cond.push_str("true");
            }
            TPat::Literal(lit) => {
                if let TLit::Str(s) = lit {
                    match subject_ty {
                        Ty::Str => {
                            let _ = write!(
                                cond,
                                "iron_str_eq({}, (IronStr){{ {}, {} }})",
                                subject,
                                c_string_lit(s),
                                s.len()
                            );
                        }
                        Ty::String => {
                            let _ = write!(
                                cond,
                                "iron_string_eq_str({}, (IronStr){{ {}, {} }})",
                                subject,
                                c_string_lit(s),
                                s.len()
                            );
                        }
                        other => {
                            return Err(Diagnostic::bare(format!(
                                "cannot match a string against `{}`",
                                other
                            )))
                        }
                    }
                } else {
                    let value = self.lit_expr(lit, subject_ty)?;
                    let _ = write!(cond, "({} == {})", subject, value);
                }
            }
            TPat::Enum {
                enum_name,
                variant,
                fields,
            } => {
                let cname = c_adt_name(enum_name);
                let _ = write!(cond, "({}.tag == {}__V{})", subject, cname, variant);
                for (i, field) in fields.iter().enumerate() {
                    let sub = format!("{}.payload.v{}.f{}", subject, variant, i);
                    let sub_ty = self.enum_variant_field_ty(enum_name, *variant, i)?;
                    let mut sub_cond = String::new();
                    let child_key =
                        Self::join_alive_key(path_key, &format!("v{}_f{}", variant, i));
                    self.emit_pattern(
                        field,
                        &sub,
                        &sub_ty,
                        &child_key,
                        &mut sub_cond,
                        bindings,
                    )?;
                    if sub_cond != "true" {
                        let _ = write!(cond, " && ({})", sub_cond);
                    }
                }
            }
            TPat::Any { tag, field } => {
                let _ = write!(cond, "({}.tag == {})", subject, tag.c_constant());
                if let Some(f) = field {
                    let sub = format!("{}.data.{}", subject, tag.payload_field());
                    let sub_ty = tag.payload_ty();
                    let mut sub_cond = String::new();
                    let child_key = Self::join_alive_key(path_key, "any_payload");
                    self.emit_pattern(f, &sub, &sub_ty, &child_key, &mut sub_cond, bindings)?;
                    if !sub_cond.is_empty() && sub_cond != "true" {
                        let _ = write!(cond, " && ({})", sub_cond);
                    }
                }
            }
            TPat::Tuple(items) => {
                for (i, item) in items.iter().enumerate() {
                    let sub = format!("{}.f{}", subject, i);
                    let sub_ty = match subject_ty {
                        Ty::Tuple(tys) => tys
                            .get(i)
                            .cloned()
                            .ok_or_else(|| Diagnostic::bare("tuple pattern arity mismatch"))?,
                        _ => subject_ty.clone(),
                    };
                    let mut sub_cond = String::new();
                    let child_key = Self::join_alive_key(path_key, &format!("f{}", i));
                    self.emit_pattern(
                        item,
                        &sub,
                        &sub_ty,
                        &child_key,
                        &mut sub_cond,
                        bindings,
                    )?;
                    if sub_cond != "true" {
                        if !cond.is_empty() && cond != "true" {
                            cond.push_str(" && ");
                        }
                        cond.push_str(&format!("({})", sub_cond));
                    }
                }
                if cond.is_empty() {
                    cond.push_str("true");
                }
            }
            TPat::Struct { name, fields, .. } => {
                let def = self
                    .struct_map
                    .get(name)
                    .copied()
                    .ok_or_else(|| Diagnostic::bare(format!("unknown struct `{}`", name)))?;
                for (idx, subpat) in fields {
                    let sub = format!("{}.f{}", subject, idx);
                    let sub_ty = def
                        .fields
                        .get(*idx)
                        .map(|f| f.ty.clone())
                        .ok_or_else(|| Diagnostic::bare("struct pattern field out of range"))?;
                    let mut sub_cond = String::new();
                    let child_key =
                        Self::join_alive_key(path_key, &format!("f{}", idx));
                    self.emit_pattern(
                        subpat,
                        &sub,
                        &sub_ty,
                        &child_key,
                        &mut sub_cond,
                        bindings,
                    )?;
                    if sub_cond != "true" {
                        if !cond.is_empty() && cond != "true" {
                            cond.push_str(" && ");
                        }
                        cond.push_str(&format!("({})", sub_cond));
                    }
                }
                if cond.is_empty() {
                    cond.push_str("true");
                }
            }
            TPat::Range {
                start,
                end,
                inclusive,
            } => {
                let mut parts = Vec::new();
                if let Some(s) = start {
                    parts.push(format!("({} >= {})", subject, self.lit_expr(s, subject_ty)?));
                }
                if let Some(e) = end {
                    let op = if *inclusive { "<=" } else { "<" };
                    parts.push(format!("({} {} {})", subject, op, self.lit_expr(e, subject_ty)?));
                }
                cond.push_str(&parts.join(" && "));
            }
            TPat::Or(pats) => {
                let mut parts = Vec::new();
                for p in pats {
                    let mut c = String::new();
                    let mut b = Vec::new();
                    self.emit_pattern(p, subject, subject_ty, path_key, &mut c, &mut b)?;
                    if !b.is_empty() {
                        return Err(Diagnostic::bare(
                            "bindings in or-patterns are not supported yet",
                        ));
                    }
                    parts.push(c);
                }
                let _ = write!(cond, "({})", parts.join(" || "));
            }
        }
        Ok(())
    }

    fn enum_variant_field_ty(&self, enum_name: &str, variant: usize, field: usize) -> Result<Ty> {
        let def = self
            .enum_map
            .get(enum_name)
            .ok_or_else(|| Diagnostic::bare(format!("unknown enum `{}`", enum_name)))?;
        def.variants
            .get(variant)
            .and_then(|v| v.fields.get(field))
            .map(|f| f.ty.clone())
            .ok_or_else(|| Diagnostic::bare("enum pattern field out of range"))
    }

    fn lit_expr(&self, lit: &TLit, ty: &Ty) -> Result<String> {
        Ok(match lit {
            TLit::Int(v) => self.int_literal(*v, ty),
            TLit::Float(v) => format!("{}", v),
            TLit::Str(s) => format!("(IronStr){{ {}, {} }}", c_string_lit(s), s.len()),
            TLit::Char(c) => format!("(uint32_t){}", *c as u32),
            TLit::Bool(b) => b.to_string(),
        })
    }

    // -----------------------------------------------------------------
    // Expressions
    // -----------------------------------------------------------------

    fn emit_expr(&mut self, expr: &TExpr) -> Result<String> {
        Ok(match &expr.kind {
            TExprKind::Int(v) => self.int_literal(*v as u128 as i128, &expr.ty),
            TExprKind::Float(v) => self.float_literal(*v, &expr.ty),
            TExprKind::Bool(b) => b.to_string(),
            TExprKind::Char(c) => format!("(uint32_t){}", *c as u32),
            TExprKind::Str(s) => {
                format!("(IronStr){{ {}, {} }}", c_string_lit(s), s.len())
            }
            TExprKind::CStr(s) => format!("(const char*){}", c_string_lit(s)),
            TExprKind::Var(name) => name.clone(),
            TExprKind::EnvField { index, .. } => {
                let env = self
                    .cur_closure_env
                    .as_deref()
                    .unwrap_or("__iron_env_ptr");
                format!("{}->f{}", env, index)
            }
            TExprKind::FnRef { func } => self.emit_fn_ref(func, &expr.ty)?,
            TExprKind::ClosureLit { thunk, captures } => {
                self.emit_closure_lit(thunk, captures)?
            }
            TExprKind::DerivedClone { value } => {
                let helper = self.emit_clone_helper(&expr.ty)?;
                let v = self.emit_expr(value)?;
                format!("{}({})", helper, v)
            }
            TExprKind::DerivedDefault { ty } => {
                let helper = self.emit_default_helper(ty)?;
                format!("{}()", helper)
            }
            TExprKind::DerivedEq { lhs, rhs, negate } => {
                let helper = self.emit_eq_helper(&lhs.ty)?;
                let l = self.emit_expr(lhs)?;
                let r = self.emit_expr(rhs)?;
                if *negate {
                    format!("!{}({}, {})", helper, l, r)
                } else {
                    format!("{}({}, {})", helper, l, r)
                }
            }
            TExprKind::Unary { op, expr: inner } => {
                let e = self.emit_expr(inner)?;
                match op {
                    UnOp::Neg => format!("(-{})", e),
                    UnOp::Not => format!("(!{})", e),
                    UnOp::BitNot => format!("(~{})", e),
                }
            }
            TExprKind::Binary { op, lhs, rhs } => {
                let l = self.emit_expr(lhs)?;
                let r = self.emit_expr(rhs)?;
                if *op == BinOp::Rem && lhs.ty.is_float() {
                    format!("fmod({}, {})", l, r)
                } else {
                    format!("({} {} {})", l, op.text(), r)
                }
            }
            TExprKind::Call { func, args } => {
                let mut parts = Vec::new();
                for a in args {
                    parts.push(self.emit_expr(a)?);
                }
                format!("{}({})", func, parts.join(", "))
            }
            TExprKind::CallIndirect { callee, args } => {
                let c = self.emit_expr(callee)?;
                let mut parts = vec![c];
                for a in args {
                    parts.push(self.emit_expr(a)?);
                }
                let helper = self.emit_indirect_call_helper(&expr.ty, &args.iter().map(|a| a.ty.clone()).collect::<Vec<_>>())?;
                format!("{}({})", helper, parts.join(", "))
            }
            TExprKind::MakeDyn {
                value,
                concrete,
                trait_path,
                methods,
            } => {
                let v = self.emit_expr(value)?;
                let vtable = self.emit_dyn_vtable(concrete, trait_path, methods)?;
                let dyn_c = c_type_name(&Ty::Dyn(trait_path.clone()));
                format!(
                    "({}){{ .data = (void*)({}), .vtable = &{} }}",
                    dyn_c, v, vtable
                )
            }
            TExprKind::DynCall {
                object,
                method,
                args,
                ..
            } => {
                let obj = self.emit_expr(object)?;
                let mut parts = vec![format!("{}.data", obj)];
                for a in args {
                    parts.push(self.emit_expr(a)?);
                }
                format!("({}).vtable->m{}({})", obj, method, parts.join(", "))
            }
            TExprKind::StructLit { name, fields } => {
                let cname = c_adt_name(name);
                if fields.is_empty() {
                    format!("({}){{0}}", cname)
                } else {
                    let mut parts = Vec::new();
                    for (idx, field) in fields {
                        parts.push(format!(".f{} = {}", idx, self.emit_expr(field)?));
                    }
                    format!("({}){{ {} }}", cname, parts.join(", "))
                }
            }
            TExprKind::EnumLit {
                enum_name,
                variant,
                fields,
            } => {
                let cname = c_adt_name(enum_name);
                if fields.is_empty() {
                    format!("({}){{ .tag = {}__V{} }}", cname, cname, variant)
                } else {
                    let mut parts = Vec::new();
                    for (i, field) in fields.iter().enumerate() {
                        parts.push(format!(".f{} = {}", i, self.emit_expr(field)?));
                    }
                    format!(
                        "({}){{ .tag = {}__V{}, .payload.v{} = {{ {} }} }}",
                        cname,
                        cname,
                        variant,
                        variant,
                        parts.join(", ")
                    )
                }
            }
            TExprKind::Field { base, index } => {
                let b = self.emit_expr(base)?;
                if matches!(base.ty, Ty::Ref(..)) {
                    format!("{}->f{}", b, index)
                } else {
                    format!("{}.f{}", b, index)
                }
            }
            TExprKind::TupleField { base, index } => {
                let b = self.emit_expr(base)?;
                if matches!(base.ty, Ty::Ref(..)) {
                    format!("{}->f{}", b, index)
                } else {
                    format!("{}.f{}", b, index)
                }
            }
            TExprKind::Index { base, index } => {
                let b = self.emit_expr(base)?;
                let i = self.emit_expr(index)?;
                match &base.ty {
                    Ty::Array(..) | Ty::Slice(_) => format!("{}.data[{}]", b, i),
                    _ => format!("{}[{}]", b, i),
                }
            }
            TExprKind::Ref { expr: inner, .. } => {
                let e = self.emit_expr(inner)?;
                format!("&({})", e)
            }
            TExprKind::Deref(inner) => {
                let e = self.emit_expr(inner)?;
                format!("(*({}))", e)
            }
            TExprKind::Cast { expr: inner, to, .. } => {
                let e = self.emit_expr(inner)?;
                format!("(({})({}))", self.c_ty(to), e)
            }
            TExprKind::Tuple(items) => {
                let cname = c_type_name(&expr.ty);
                let mut parts = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    parts.push(format!(".f{} = {}", i, self.emit_expr(item)?));
                }
                format!("({}){{ {} }}", cname, parts.join(", "))
            }
            TExprKind::ArrayLit(items) => {
                let cname = c_type_name(&expr.ty);
                let mut parts = Vec::new();
                for item in items {
                    parts.push(self.emit_expr(item)?);
                }
                if parts.is_empty() {
                    format!("({}){{0}}", cname)
                } else {
                    format!("({}){{ .data = {{ {} }} }}", cname, parts.join(", "))
                }
            }
            TExprKind::RepeatArray { value, len } => {
                let cname = c_type_name(&expr.ty);
                let v = self.emit_expr(value)?;
                if *len == 0 {
                    format!("({}){{0}}", cname)
                } else {
                    let items = vec![v; *len].join(", ");
                    format!("({}){{ .data = {{ {} }} }}", cname, items)
                }
            }
            TExprKind::Format { pieces, args } => {
                self.format_helper(pieces, args, None)?
            }
            TExprKind::Print {
                pieces,
                args,
                newline,
                stderr,
            } => self.format_helper(pieces, args, Some((*newline, *stderr)))?,
            TExprKind::VecNew { elem } => {
                format!("{}__new()", c_type_name(&Ty::Vec(Box::new(elem.clone()))))
            }
            TExprKind::VecPush { vec, value, elem } => {
                let v = self.emit_expr(vec)?;
                let val = self.emit_expr(value)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("({}__push(&({}), {}), 0)", name, v, val)
            }
            TExprKind::VecLen { vec, elem } => {
                let v = self.emit_expr(vec)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("{}__len({})", name, v)
            }
            TExprKind::VecIndex { vec, index, elem } => {
                let v = self.emit_expr(vec)?;
                let i = self.emit_expr(index)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("(*{}__index(&({}), {}))", name, v, i)
            }
            TExprKind::VecAsSlice { vec, elem } => {
                let v = self.emit_expr(vec)?;
                let func = self.slice_from_vec_helper(elem)?;
                format!("{}({})", func, v)
            }
            TExprKind::VecPop { vec, elem } => {
                let v = self.emit_expr(vec)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("{}__pop(&({}))", name, v)
            }
            TExprKind::VecGet { vec, index, elem } => {
                let v = self.emit_expr(vec)?;
                let i = self.emit_expr(index)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("{}__get({}, {})", name, v, i)
            }
            TExprKind::VecFirst { vec, elem } => {
                let v = self.emit_expr(vec)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("{}__first({})", name, v)
            }
            TExprKind::VecLast { vec, elem } => {
                let v = self.emit_expr(vec)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("{}__last({})", name, v)
            }
            TExprKind::VecRemove { vec, index, elem } => {
                let v = self.emit_expr(vec)?;
                let i = self.emit_expr(index)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("{}__remove(&({}), {})", name, v, i)
            }
            TExprKind::VecInsert { vec, index, value, elem } => {
                let v = self.emit_expr(vec)?;
                let i = self.emit_expr(index)?;
                let val = self.emit_expr(value)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("({}__insert(&({}), {}, {}), 0)", name, v, i, val)
            }
            TExprKind::VecTruncate { vec, len, elem } => {
                let v = self.emit_expr(vec)?;
                let n = self.emit_expr(len)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("({}__truncate(&({}), {}), 0)", name, v, n)
            }
            TExprKind::VecReserve { vec, additional, elem } => {
                let v = self.emit_expr(vec)?;
                let n = self.emit_expr(additional)?;
                let name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
                format!("({}__reserve(&({}), {}), 0)", name, v, n)
            }
            TExprKind::HashMapNew { key, value } => {
                let map_ty = Ty::HashMap(Box::new(key.clone()), Box::new(value.clone()));
                format!("{}__new()", c_type_name(&map_ty))
            }
            TExprKind::HashMapInsert {
                map,
                key,
                value,
                key_ty,
                value_ty,
            } => {
                let m = self.emit_expr(map)?;
                let k = self.emit_expr(key)?;
                let v = self.emit_expr(value)?;
                let map_ty = Ty::HashMap(Box::new(key_ty.clone()), Box::new(value_ty.clone()));
                format!("{}__insert(&({}), {}, {})", c_type_name(&map_ty), m, k, v)
            }
            TExprKind::HashMapGet {
                map,
                key,
                key_ty,
                value_ty,
            } => {
                let m = self.emit_expr(map)?;
                let k = self.emit_expr(key)?;
                let map_ty = Ty::HashMap(Box::new(key_ty.clone()), Box::new(value_ty.clone()));
                format!("{}__get({}, {})", c_type_name(&map_ty), m, k)
            }
            TExprKind::HashMapContains {
                map,
                key,
                key_ty,
                value_ty,
            } => {
                let m = self.emit_expr(map)?;
                let k = self.emit_expr(key)?;
                let map_ty = Ty::HashMap(Box::new(key_ty.clone()), Box::new(value_ty.clone()));
                format!("{}__contains_key({}, {})", c_type_name(&map_ty), m, k)
            }
            TExprKind::HashMapLen {
                map,
                key_ty,
                value_ty,
            } => {
                let m = self.emit_expr(map)?;
                let map_ty = Ty::HashMap(Box::new(key_ty.clone()), Box::new(value_ty.clone()));
                format!("{}__len({})", c_type_name(&map_ty), m)
            }
            TExprKind::HashMapRemove {
                map,
                key,
                key_ty,
                value_ty,
            } => {
                let m = self.emit_expr(map)?;
                let k = self.emit_expr(key)?;
                let map_ty = Ty::HashMap(Box::new(key_ty.clone()), Box::new(value_ty.clone()));
                format!("{}__remove(&({}), {})", c_type_name(&map_ty), m, k)
            }
            TExprKind::HashMapClear {
                map,
                key_ty,
                value_ty,
            } => {
                let m = self.emit_expr(map)?;
                let map_ty = Ty::HashMap(Box::new(key_ty.clone()), Box::new(value_ty.clone()));
                format!("({}__clear(&({})), 0)", c_type_name(&map_ty), m)
            }
            TExprKind::ArrayAsSlice { array, elem, len } => {
                let a = self.emit_expr(array)?;
                let func = self.slice_from_array_helper(elem, *len)?;
                format!("{}(&({}))", func, a)
            }
            TExprKind::SliceLen { slice } => {
                let s = self.emit_expr(slice)?;
                format!("({}).len", s)
            }
            TExprKind::StringFrom { value } => {
                format!("iron_string_from_str({})", self.emit_expr(value)?)
            }
            TExprKind::StringLen { value } => {
                format!("({}).len", self.emit_expr(value)?)
            }
            TExprKind::StringPushStr { string, value } => {
                let s = self.emit_expr(string)?;
                let v = self.emit_expr(value)?;
                format!("(iron_string_append_str(&({}), {}), 0)", s, v)
            }
            TExprKind::StringPushChar { string, value } => {
                let s = self.emit_expr(string)?;
                let v = self.emit_expr(value)?;
                format!("(iron_string_push_char(&({}), {}), 0)", s, v)
            }
            TExprKind::StringClear { string } => {
                let s = self.emit_expr(string)?;
                format!("(iron_string_clear(&({})), 0)", s)
            }
            TExprKind::MakeAny { value } => {
                let v = self.emit_expr(value)?;
                match &value.ty {
                    Ty::Int(_) => format!("iron_any_from_i64((int64_t)({}))", v),
                    Ty::Float(_) => format!("iron_any_from_f64((double)({}))", v),
                    Ty::Bool => format!("iron_any_from_bool({})", v),
                    Ty::Char => format!("iron_any_from_char({})", v),
                    Ty::Str => format!("iron_any_from_str({})", v),
                    Ty::String => format!("iron_any_from_string({})", v),
                    Ty::Any => v,
                    other => {
                        return Err(Diagnostic::bare(format!(
                            "cannot convert `{}` to `any`",
                            other
                        )))
                    }
                }
            }
            TExprKind::Await { future } => {
                let f = self.emit_expr(future)?;
                let helper = self.emit_await_helper(&expr.ty)?;
                format!("{}({})", helper, f)
            }
            TExprKind::Unit => "((uint8_t)0)".into(),
        })
    }

    fn emit_fn_ref(&mut self, func: &str, ty: &Ty) -> Result<String> {
        let Ty::FnPtr(params, ret) = ty else {
            return Err(Diagnostic::bare("function reference must have a closure type"));
        };
        let thunk = if let Some(existing) = self.fn_thunks.get(func) {
            existing.clone()
        } else {
            self.helper_idx += 1;
            let thunk = format!("iron_fn_thunk_{}_{}", sanitize_ident(func), self.helper_idx);
            let mut sig = vec!["void* __env".to_string()];
            for (i, p) in params.iter().enumerate() {
                sig.push(format!("{} p{}", self.c_ty(p), i));
            }
            let call_args = (0..params.len())
                .map(|i| format!("p{}", i))
                .collect::<Vec<_>>()
                .join(", ");
            let ret_ty = self.c_ret_ty(ret);
            let body = if ret.is_unit() {
                format!(
                    "static {} {}({}) {{\n    (void)__env;\n    {}({});\n}}\n",
                    ret_ty,
                    thunk,
                    sig.join(", "),
                    func,
                    call_args
                )
            } else {
                format!(
                    "static {} {}({}) {{\n    (void)__env;\n    return {}({});\n}}\n",
                    ret_ty,
                    thunk,
                    sig.join(", "),
                    func,
                    call_args
                )
            };
            self.helpers.push(body);
            self.fn_thunks.insert(func.to_string(), thunk.clone());
            thunk
        };
        Ok(format!(
            "(IronClosure){{ .invoke = (void*)&{}, .env = NULL, .drop_env = NULL }}",
            thunk
        ))
    }

    fn emit_closure_lit(&mut self, thunk: &str, captures: &[TExpr]) -> Result<String> {
        if captures.is_empty() {
            return Ok(format!(
                "(IronClosure){{ .invoke = (void*)&{}, .env = NULL, .drop_env = NULL }}",
                thunk
            ));
        }
        let make_name = format!("iron_make_{}", sanitize_ident(thunk));
        let key = format!("closure_make:{}", thunk);
        if self.emitted_helpers.insert(key) {
            let cap_tys = self
                .program
                .closures
                .iter()
                .find(|c| c.thunk == thunk)
                .map(|c| c.captures.clone())
                .unwrap_or_default();
            let mut sig = Vec::new();
            for (i, cap) in cap_tys.iter().enumerate() {
                sig.push(format!("{} p{}", self.c_ty(&cap.ty), i));
            }
            let env_ty = closure_env_struct_name(thunk);
            let drop_name = closure_drop_env_name(thunk);
            let mut body = format!(
                "static IronClosure {}({}) {{\n",
                make_name,
                if sig.is_empty() {
                    "void".to_string()
                } else {
                    sig.join(", ")
                }
            );
            let _ = writeln!(
                body,
                "    {}* env = ({}*)iron_alloc(sizeof({}));",
                env_ty, env_ty, env_ty
            );
            for i in 0..cap_tys.len() {
                let _ = writeln!(body, "    env->f{} = p{};", i, i);
            }
            let _ = writeln!(
                body,
                "    return (IronClosure){{ .invoke = (void*)&{}, .env = (void*)env, .drop_env = &{} }};",
                thunk, drop_name
            );
            let _ = writeln!(body, "}}");
            self.helpers.push(body);
        }
        let mut parts = vec![make_name];
        for c in captures {
            parts.push(self.emit_expr(c)?);
        }
        Ok(format!("{}({})", parts[0], parts[1..].join(", ")))
    }

    fn emit_indirect_call_helper(&mut self, ret: &Ty, args: &[Ty]) -> Result<String> {
        let key = format!(
            "{}|{}",
            ret,
            args.iter()
                .map(|t| t.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        if let Some(existing) = self.indirect_calls.get(&key) {
            return Ok(existing.clone());
        }
        self.helper_idx += 1;
        let name = format!("iron_call_{}", self.helper_idx);
        let ret_ty = self.c_ret_ty(ret);
        let mut sig = vec!["IronClosure f".to_string()];
        for (i, ty) in args.iter().enumerate() {
            sig.push(format!("{} a{}", self.c_ty(ty), i));
        }
        let mut params = vec!["void*".to_string()];
        for ty in args {
            params.push(self.c_ty(ty));
        }
        let fnptr = format!("{} (*)({})", ret_ty, params.join(", "));
        let mut call_args = vec!["f.env".to_string()];
        for i in 0..args.len() {
            call_args.push(format!("a{}", i));
        }
        let call = format!(
            "(({})f.invoke)({})",
            fnptr,
            call_args.join(", ")
        );
        let body = if ret.is_unit() {
            format!(
                "static {} {}({}) {{\n    {};\n}}\n",
                ret_ty,
                name,
                sig.join(", "),
                call
            )
        } else {
            format!(
                "static {} {}({}) {{\n    return {};\n}}\n",
                ret_ty,
                name,
                sig.join(", "),
                call
            )
        };
        self.helpers.push(body);
        self.indirect_calls.insert(key, name.clone());
        Ok(name)
    }

    fn emit_clone_helper(&mut self, ty: &Ty) -> Result<String> {
        let key = format!("clone:{}", ty);
        let name = format!("iron_clone_{}", sanitize_ident(&c_type_name(ty)));
        if self.emitted_helpers.contains(&key) {
            return Ok(name);
        }
        if matches!(ty, Ty::FnPtr(..) | Ty::HashMap(..) | Ty::Dyn(_) | Ty::Any) {
            return Err(Diagnostic::bare(format!(
                "cannot derive Clone for fields of type `{}`",
                ty
            )));
        }
        self.emitted_helpers.insert(key);
        let cty = self.c_ty(ty);
        self.helper_protos
            .push(format!("static {} {}({} v);", cty, name, cty));
        let mut body = format!("static {} {}({} v) {{\n", cty, name, cty);
        match ty {
            Ty::Vec(inner) => {
                let _ = writeln!(body, "    {} out = {}__new();", cty, cty);
                let _ = writeln!(body, "    {}__reserve(&out, v.len);", cty);
                let elem = self.emit_clone_expr(inner, "v.data[_i]")?;
                let _ = writeln!(body, "    for (size_t _i = 0; _i < v.len; _i++) {{");
                let _ = writeln!(body, "        {}__push(&out, {});", cty, elem);
                let _ = writeln!(body, "    }}");
                let _ = writeln!(body, "    return out;");
            }
            Ty::Array(inner, _) => {
                let _ = writeln!(body, "    {} out;", cty);
                let _ = writeln!(body, "    memset(&out, 0, sizeof(out));");
                let elem = self.emit_clone_expr(inner, "v.data[_i]")?;
                let _ = writeln!(
                    body,
                    "    for (size_t _i = 0; _i < sizeof(v.data) / sizeof(v.data[0]); _i++) out.data[_i] = {};",
                    elem
                );
                let _ = writeln!(body, "    return out;");
            }
            Ty::Tuple(items) => {
                let _ = writeln!(body, "    {} out;", cty);
                let _ = writeln!(body, "    memset(&out, 0, sizeof(out));");
                for (i, item) in items.iter().enumerate() {
                    let elem = self.emit_clone_expr(item, &format!("v.f{}", i))?;
                    let _ = writeln!(body, "    out.f{} = {};", i, elem);
                }
                let _ = writeln!(body, "    return out;");
            }
            Ty::Adt { base, args } => {
                let adt_key = Ty::adt_key(base, args);
                let _ = writeln!(body, "    {} out;", cty);
                let _ = writeln!(body, "    memset(&out, 0, sizeof(out));");
                if let Some(s) = self.struct_map.get(&adt_key).copied() {
                    let fields = s.fields.clone();
                    for (i, field) in fields.iter().enumerate() {
                        let elem = self.emit_clone_expr(&field.ty, &format!("v.f{}", i))?;
                        let _ = writeln!(body, "    out.f{} = {};", i, elem);
                    }
                } else if let Some(e) = self.enum_map.get(&adt_key).copied() {
                    let variants = e.variants.clone();
                    let cname = c_adt_name(&adt_key);
                    let _ = writeln!(body, "    out.tag = v.tag;");
                    let _ = writeln!(body, "    switch (v.tag) {{");
                    for (vi, variant) in variants.iter().enumerate() {
                        let _ = writeln!(body, "    case {}__V{}:", cname, vi);
                        for (fi, field) in variant.fields.iter().enumerate() {
                            let elem = self.emit_clone_expr(
                                &field.ty,
                                &format!("v.payload.v{}.f{}", vi, fi),
                            )?;
                            let _ = writeln!(
                                body,
                                "        out.payload.v{}.f{} = {};",
                                vi, fi, elem
                            );
                        }
                        let _ = writeln!(body, "        break;");
                    }
                    let _ = writeln!(body, "    }}");
                }
                let _ = writeln!(body, "    return out;");
            }
            _ => {
                let _ = writeln!(body, "    return v;");
            }
        }
        let _ = writeln!(body, "}}\n");
        self.helpers.push(body);
        Ok(name)
    }

    fn emit_clone_expr(&mut self, ty: &Ty, expr: &str) -> Result<String> {
        match ty {
            Ty::Unit
            | Ty::Never
            | Ty::Bool
            | Ty::Char
            | Ty::Int(_)
            | Ty::Float(_)
            | Ty::Str
            | Ty::Ref(..)
            | Ty::RawPtr(..) => Ok(expr.to_string()),
            Ty::String => Ok(format!(
                "iron_string_from_str(iron_string_as_str({}))",
                expr
            )),
            Ty::Vec(_) | Ty::Array(..) | Ty::Tuple(_) | Ty::Adt { .. } => {
                let helper = self.emit_clone_helper(ty)?;
                Ok(format!("{}({})", helper, expr))
            }
            _ => Err(Diagnostic::bare(format!(
                "cannot derive Clone for fields of type `{}`",
                ty
            ))),
        }
    }

    fn emit_default_expr(&mut self, ty: &Ty) -> Result<String> {
        match ty {
            Ty::Unit | Ty::Never => Ok("((uint8_t)0)".into()),
            Ty::Bool => Ok("false".into()),
            Ty::Char => Ok("((uint32_t)0)".into()),
            Ty::Int(_) | Ty::Float(_) => Ok("0".into()),
            Ty::Str => Ok("(IronStr){ \"\", 0 }".into()),
            Ty::String => Ok("iron_string_new()".into()),
            Ty::Vec(_) => Ok(format!("{}__new()", self.c_ty(ty))),
            Ty::Array(..) | Ty::Tuple(_) => Ok(format!("({}){{0}}", self.c_ty(ty))),
            Ty::Adt { base, args } => {
                if self.type_tracks_default(ty) || self.has_default_fields(ty) {
                    let helper = self.emit_default_helper(ty)?;
                    Ok(format!("{}()", helper))
                } else if base.ends_with("Option") && args.len() == 1 {
                    let cname = c_adt_name(&Ty::adt_key(base, args));
                    Ok(format!("({}){{ .tag = {}__V0 }}", cname, cname))
                } else {
                    Err(Diagnostic::bare(format!(
                        "cannot derive Default for field type `{}`",
                        ty
                    )))
                }
            }
            _ => Err(Diagnostic::bare(format!(
                "cannot derive Default for field type `{}`",
                ty
            ))),
        }
    }

    fn type_tracks_default(&self, _ty: &Ty) -> bool {
        true
    }

    fn has_default_fields(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Adt { .. } | Ty::Array(..) | Ty::Tuple(_) | Ty::Vec(_))
    }

    fn emit_default_helper(&mut self, ty: &Ty) -> Result<String> {
        let key = format!("default:{}", ty);
        let name = format!("iron_default_{}", sanitize_ident(&c_type_name(ty)));
        if self.emitted_helpers.contains(&key) {
            return Ok(name);
        }
        let Ty::Adt { base, args } = ty else {
            return Err(Diagnostic::bare("internal: default helper requires ADT"));
        };
        self.emitted_helpers.insert(key);
        let cty = self.c_ty(ty);
        let adt_key = Ty::adt_key(base, args);
        self.helper_protos
            .push(format!("static {} {}(void);", cty, name));
        let mut body = format!("static {} {}(void) {{\n", cty, name);
        let _ = writeln!(body, "    {} out;", cty);
        let _ = writeln!(body, "    memset(&out, 0, sizeof(out));");
        if let Some(s) = self.struct_map.get(&adt_key).copied() {
            let fields = s.fields.clone();
            for (i, field) in fields.iter().enumerate() {
                let val = self.emit_default_expr(&field.ty)?;
                let _ = writeln!(body, "    out.f{} = {};", i, val);
            }
        } else if let Some(e) = self.enum_map.get(&adt_key).copied() {
            let cname = c_adt_name(&adt_key);
            let Some(variant) = e.variants.first() else {
                return Err(Diagnostic::bare(format!(
                    "cannot derive Default for empty enum `{}`",
                    adt_key
                )));
            };
            let fields = variant.fields.clone();
            let _ = writeln!(body, "    out.tag = {}__V0;", cname);
            for (fi, field) in fields.iter().enumerate() {
                let val = self.emit_default_expr(&field.ty)?;
                let _ = writeln!(body, "    out.payload.v0.f{} = {};", fi, val);
            }
        }
        let _ = writeln!(body, "    return out;");
        let _ = writeln!(body, "}}\n");
        self.helpers.push(body);
        Ok(name)
    }

    fn int_literal(&self, v: i128, ty: &Ty) -> String {
        match ty {
            Ty::Int(it) if it.bit_width() == 64 => {
                if it.is_signed() {
                    format!("{}LL", v)
                } else {
                    format!("{}ULL", v as u128)
                }
            }
            Ty::Int(IntTy::Usize) => format!("((size_t){})", v),
            Ty::Int(IntTy::Isize) => format!("((ptrdiff_t){})", v),
            _ => format!("{}", v),
        }
    }

    fn float_literal(&self, v: f64, ty: &Ty) -> String {
        let text = if v.is_nan() {
            "NAN".to_string()
        } else if v.is_infinite() {
            if v.is_sign_negative() {
                "-INFINITY".to_string()
            } else {
                "INFINITY".to_string()
            }
        } else if v.fract() == 0.0 {
            format!("{:.1}", v)
        } else {
            format!("{}", v)
        };
        match ty {
            Ty::Float(crate::types::FloatTy::F32) => format!("{}f", text),
            _ => text,
        }
    }

    fn emit_hashmap_helpers(&mut self, ty: &Ty) -> Result<()> {
        let Ty::HashMap(key, value) = ty else {
            return Ok(());
        };
        let map_name = c_type_name(ty);
        let entry = format!("{}_Entry", map_name);
        let key_c = self.c_ty(key);
        let val_c = self.c_ty(value);
        let hash_fn = self.emit_hash_helper(key)?;
        let eq_fn = self.emit_eq_helper(key)?;
        let key_drop = self.emit_drop_fn(key)?;
        let opt_key = Ty::adt_key("std::prelude::Option", std::slice::from_ref(value));
        let opt_info = self.enum_map.get(&opt_key).and_then(|e| {
            let none = e.variants.iter().position(|v| v.name == "None")?;
            let some = e.variants.iter().position(|v| v.name == "Some")?;
            Some((c_adt_name(&opt_key), none, some))
        });

        self.helper_protos
            .push(format!("static {} {}__new(void);", map_name, map_name));
        self.helpers.push(format!(
            "static {} {}__new(void) {{\n    {} m = {{ NULL, 0, 0 }};\n    return m;\n}}\n",
            map_name, map_name, map_name
        ));

        self.helper_protos.push(format!(
            "static void {}__reserve({}* m, size_t min_cap);",
            map_name, map_name
        ));
        let mut f = String::new();
        let _ = writeln!(
            f,
            "static void {}__reserve({}* m, size_t min_cap) {{",
            map_name, map_name
        );
        let _ = writeln!(f, "    if (m->cap >= min_cap) return;");
        let _ = writeln!(f, "    size_t new_cap = m->cap ? m->cap : 8;");
        let _ = writeln!(f, "    while (new_cap < min_cap) new_cap *= 2;");
        let _ = writeln!(f, "    {}* old = m->entries;", entry);
        let _ = writeln!(f, "    size_t old_cap = m->cap;");
        let _ = writeln!(
            f,
            "    {}* entries = ({}*)iron_alloc(new_cap * sizeof({}));",
            entry, entry, entry
        );
        let _ = writeln!(f, "    memset(entries, 0, new_cap * sizeof({}));", entry);
        let _ = writeln!(f, "    m->entries = entries;");
        let _ = writeln!(f, "    m->cap = new_cap;");
        let _ = writeln!(f, "    m->len = 0;");
        let _ = writeln!(f, "    if (old != NULL) {{");
        let _ = writeln!(f, "        for (size_t i = 0; i < old_cap; i++) {{");
        let _ = writeln!(f, "            if (!old[i].occupied) continue;");
        let _ = writeln!(
            f,
            "            size_t j = (size_t)({}(old[i].key) & (new_cap - 1));",
            hash_fn
        );
        let _ = writeln!(
            f,
            "            while (entries[j].occupied) j = (j + 1) & (new_cap - 1);"
        );
        let _ = writeln!(f, "            entries[j] = old[i];");
        let _ = writeln!(f, "            m->len++;");
        let _ = writeln!(f, "        }}");
        let _ = writeln!(f, "        iron_free(old);");
        let _ = writeln!(f, "    }}");
        let _ = writeln!(f, "}}");
        self.helpers.push(f);

        if let Some((opt_c, none_idx, some_idx)) = &opt_info {
            // insert
            self.helper_protos.push(format!(
                "static {} {}__insert({}* m, {} key, {} value);",
                opt_c, map_name, map_name, key_c, val_c
            ));
            let mut f = String::new();
            let _ = writeln!(
                f,
                "static {} {}__insert({}* m, {} key, {} value) {{",
                opt_c, map_name, map_name, key_c, val_c
            );
            let _ = writeln!(
                f,
                "    if (m->cap == 0 || (m->len + 1) * 4 >= m->cap * 3) {}__reserve(m, (m->len + 1) * 2);",
                map_name
            );
            let _ = writeln!(
                f,
                "    size_t i = (size_t)({}(key) & (m->cap - 1));",
                hash_fn
            );
            let _ = writeln!(f, "    while (m->entries[i].occupied) {{");
            let _ = writeln!(
                f,
                "        if ({}(m->entries[i].key, key)) {{",
                eq_fn
            );
            let _ = writeln!(f, "            {} old = m->entries[i].value;", val_c);
            if let Some(kd) = &key_drop {
                let _ = writeln!(f, "            {}(&key);", kd);
            }
            let _ = writeln!(f, "            m->entries[i].value = value;");
            let _ = writeln!(
                f,
                "            return ({}){{ .tag = {}__V{}, .payload.v{}.f0 = old }};",
                opt_c, opt_c, some_idx, some_idx
            );
            let _ = writeln!(f, "        }}");
            let _ = writeln!(f, "        i = (i + 1) & (m->cap - 1);");
            let _ = writeln!(f, "    }}");
            let _ = writeln!(f, "    m->entries[i].occupied = true;");
            let _ = writeln!(f, "    m->entries[i].key = key;");
            let _ = writeln!(f, "    m->entries[i].value = value;");
            let _ = writeln!(f, "    m->len++;");
            let _ = writeln!(
                f,
                "    return ({}){{ .tag = {}__V{} }};",
                opt_c, opt_c, none_idx
            );
            let _ = writeln!(f, "}}");
            self.helpers.push(f);

            // get
            self.helper_protos.push(format!(
                "static {} {}__get({} m, {} key);",
                opt_c, map_name, map_name, key_c
            ));
            let mut f = String::new();
            let _ = writeln!(
                f,
                "static {} {}__get({} m, {} key) {{",
                opt_c, map_name, map_name, key_c
            );
            let _ = writeln!(
                f,
                "    if (m.cap == 0) return ({}){{ .tag = {}__V{} }};",
                opt_c, opt_c, none_idx
            );
            let _ = writeln!(
                f,
                "    size_t i = (size_t)({}(key) & (m.cap - 1));",
                hash_fn
            );
            let _ = writeln!(f, "    while (m.entries[i].occupied) {{");
            let _ = writeln!(f, "        if ({}(m.entries[i].key, key))", eq_fn);
            let _ = writeln!(
                f,
                "            return ({}){{ .tag = {}__V{}, .payload.v{}.f0 = m.entries[i].value }};",
                opt_c, opt_c, some_idx, some_idx
            );
            let _ = writeln!(f, "        i = (i + 1) & (m.cap - 1);");
            let _ = writeln!(f, "    }}");
            let _ = writeln!(
                f,
                "    return ({}){{ .tag = {}__V{} }};",
                opt_c, opt_c, none_idx
            );
            let _ = writeln!(f, "}}");
            self.helpers.push(f);

            // remove
            self.helper_protos.push(format!(
                "static {} {}__remove({}* m, {} key);",
                opt_c, map_name, map_name, key_c
            ));
            let mut f = String::new();
            let _ = writeln!(
                f,
                "static {} {}__remove({}* m, {} key) {{",
                opt_c, map_name, map_name, key_c
            );
            let _ = writeln!(
                f,
                "    if (m->cap == 0) return ({}){{ .tag = {}__V{} }};",
                opt_c, opt_c, none_idx
            );
            let _ = writeln!(
                f,
                "    size_t i = (size_t)({}(key) & (m->cap - 1));",
                hash_fn
            );
            let _ = writeln!(f, "    while (m->entries[i].occupied) {{");
            let _ = writeln!(f, "        if ({}(m->entries[i].key, key)) {{", eq_fn);
            let _ = writeln!(f, "            {} old = m->entries[i].value;", val_c);
            if let Some(kd) = &key_drop {
                let _ = writeln!(f, "            {}(&m->entries[i].key);", kd);
            }
            let _ = writeln!(f, "            m->entries[i].occupied = false;");
            let _ = writeln!(f, "            m->len--;");
            let _ = writeln!(f, "            size_t j = i;");
            let _ = writeln!(f, "            for (;;) {{");
            let _ = writeln!(f, "                j = (j + 1) & (m->cap - 1);");
            let _ = writeln!(f, "                if (!m->entries[j].occupied) break;");
            let _ = writeln!(
                f,
                "                size_t k = (size_t)({}(m->entries[j].key) & (m->cap - 1));",
                hash_fn
            );
            let _ = writeln!(
                f,
                "                if ((j > i && (k <= i || k > j)) || (j < i && (k <= i && k > j))) {{"
            );
            let _ = writeln!(f, "                    m->entries[i] = m->entries[j];");
            let _ = writeln!(f, "                    m->entries[j].occupied = false;");
            let _ = writeln!(f, "                    i = j;");
            let _ = writeln!(f, "                }}");
            let _ = writeln!(f, "            }}");
            let _ = writeln!(
                f,
                "            return ({}){{ .tag = {}__V{}, .payload.v{}.f0 = old }};",
                opt_c, opt_c, some_idx, some_idx
            );
            let _ = writeln!(f, "        }}");
            let _ = writeln!(f, "        i = (i + 1) & (m->cap - 1);");
            let _ = writeln!(f, "    }}");
            let _ = writeln!(
                f,
                "    return ({}){{ .tag = {}__V{} }};",
                opt_c, opt_c, none_idx
            );
            let _ = writeln!(f, "}}");
            self.helpers.push(f);
        }

        // contains_key
        self.helper_protos.push(format!(
            "static bool {}__contains_key({} m, {} key);",
            map_name, map_name, key_c
        ));
        let mut f = String::new();
        let _ = writeln!(
            f,
            "static bool {}__contains_key({} m, {} key) {{",
            map_name, map_name, key_c
        );
        let _ = writeln!(f, "    if (m.cap == 0) return false;");
        let _ = writeln!(
            f,
            "    size_t i = (size_t)({}(key) & (m.cap - 1));",
            hash_fn
        );
        let _ = writeln!(f, "    while (m.entries[i].occupied) {{");
        let _ = writeln!(f, "        if ({}(m.entries[i].key, key)) return true;", eq_fn);
        let _ = writeln!(f, "        i = (i + 1) & (m.cap - 1);");
        let _ = writeln!(f, "    }}");
        let _ = writeln!(f, "    return false;");
        let _ = writeln!(f, "}}");
        self.helpers.push(f);

        // len
        self.helper_protos
            .push(format!("static size_t {}__len({} m);", map_name, map_name));
        self.helpers.push(format!(
            "static size_t {}__len({} m) {{\n    return m.len;\n}}\n",
            map_name, map_name
        ));

        // clear
        self.helper_protos
            .push(format!("static void {}__clear({}* m);", map_name, map_name));
        self.helpers.push(format!(
            "static void {}__clear({}* m) {{\n    if (m->entries != NULL) memset(m->entries, 0, m->cap * sizeof({}));\n    m->len = 0;\n}}\n",
            map_name, map_name, entry
        ));
        Ok(())
    }

    fn emit_hash_helper(&mut self, ty: &Ty) -> Result<String> {
        let name = format!("Iron_hash_{}", sanitize_ident(&ty.to_string()));
        let key = format!("hash:{}", ty);
        if self.emitted_helpers.contains(&key) {
            return Ok(name);
        }
        self.emitted_helpers.insert(key);
        let cty = self.c_ty(ty);
        self.helper_protos
            .push(format!("static uint64_t {}({} v);", name, cty));
        let mut f = String::new();
        let _ = writeln!(f, "static uint64_t {}({} v) {{", name, cty);
        match ty {
            Ty::Int(_) | Ty::Char => {
                // Multiplicative (Fibonacci) hashing: one multiply spreads
                // sequential integer keys evenly across the low index bits.
                let _ = writeln!(f, "    uint64_t x = (uint64_t)v * 0x9E3779B97F4A7C15ULL;");
                let _ = writeln!(f, "    return x >> 32;");
            }
            Ty::Bool => {
                let _ = writeln!(
                    f,
                    "    return v ? 0x9e3779b97f4a7c15ULL : 0x1234567890abcdefULL;"
                );
            }
            Ty::Float(crate::types::FloatTy::F32) => {
                let _ = writeln!(f, "    uint32_t bits = 0; memcpy(&bits, &v, sizeof(bits));");
                let _ = writeln!(f, "    uint64_t x = (uint64_t)bits; x ^= x >> 33; x *= 0xff51afd7ed558ccdULL; x ^= x >> 33;");
                let _ = writeln!(f, "    return x;");
            }
            Ty::Float(_) => {
                let _ = writeln!(f, "    uint64_t x = 0; memcpy(&x, &v, sizeof(x));");
                let _ = writeln!(f, "    x ^= x >> 33; x *= 0xff51afd7ed558ccdULL; x ^= x >> 33; x *= 0xc4ceb9fe1a85ec53ULL; x ^= x >> 33;");
                let _ = writeln!(f, "    return x;");
            }
            Ty::Str | Ty::String => {
                let (data, len) = if matches!(ty, Ty::Str) {
                    ("v.data", "v.len")
                } else {
                    ("v.data", "v.len")
                };
                let _ = writeln!(f, "    uint64_t h = 1469598103934665603ULL;");
                let _ = writeln!(
                    f,
                    "    for (size_t i = 0; i < {}; i++) {{ h ^= (uint64_t)(unsigned char){}[i]; h *= 1099511628211ULL; }}",
                    len, data
                );
                let _ = writeln!(f, "    return h;");
            }
            Ty::Ref(..) | Ty::RawPtr(..) => {
                let _ = writeln!(f, "    return (uint64_t)(uintptr_t)v;");
            }
            Ty::FnPtr(..) => {
                let _ = writeln!(f, "    uint64_t h = (uint64_t)(uintptr_t)v.invoke;");
                let _ = writeln!(f, "    h ^= (uint64_t)(uintptr_t)v.env * 0x9e3779b97f4a7c15ULL;");
                let _ = writeln!(f, "    return h;");
            }
            Ty::Tuple(items) => {
                let _ = writeln!(f, "    uint64_t h = 1469598103934665603ULL;");
                for (i, item) in items.iter().enumerate() {
                    let sub = self.emit_hash_helper(item)?;
                    let _ = writeln!(f, "    h ^= {}(v.f{}); h *= 1099511628211ULL;", sub, i);
                }
                let _ = writeln!(f, "    return h;");
            }
            Ty::Array(inner, n) => {
                let sub = self.emit_hash_helper(inner)?;
                let _ = writeln!(f, "    uint64_t h = 1469598103934665603ULL;");
                let _ = writeln!(f, "    for (size_t i = 0; i < {}; i++) {{ h ^= {}(v.data[i]); h *= 1099511628211ULL; }}", n, sub);
                let _ = writeln!(f, "    return h;");
            }
            Ty::Vec(inner) | Ty::Slice(inner) => {
                let sub = self.emit_hash_helper(inner)?;
                let _ = writeln!(f, "    uint64_t h = 1469598103934665603ULL;");
                let _ = writeln!(f, "    for (size_t i = 0; i < v.len; i++) {{ h ^= {}(v.data[i]); h *= 1099511628211ULL; }}", sub);
                let _ = writeln!(f, "    return h;");
            }
            Ty::HashMap(k, v) => {
                let hk = self.emit_hash_helper(k)?;
                let hv = self.emit_hash_helper(v)?;
                let _ = writeln!(f, "    uint64_t h = 1469598103934665603ULL;");
                let _ = writeln!(f, "    for (size_t i = 0; i < v.cap; i++) {{ if (v.entries[i].occupied) {{ h ^= {}(v.entries[i].key); h *= 1099511628211ULL; h ^= {}(v.entries[i].value); h *= 1099511628211ULL; }} }}", hk, hv);
                let _ = writeln!(f, "    return h;");
            }
            Ty::Adt { .. } => {
                let adt_key = ty.adt_key_of().unwrap();
                if let Some(s) = self.struct_map.get(&adt_key).cloned() {
                    let _ = writeln!(f, "    uint64_t h = 1469598103934665603ULL;");
                    for (i, field) in s.fields.iter().enumerate() {
                        let sub = self.emit_hash_helper(&field.ty)?;
                        let _ = writeln!(f, "    h ^= {}(v.f{}); h *= 1099511628211ULL;", sub, i);
                    }
                    let _ = writeln!(f, "    return h;");
                } else if let Some(e) = self.enum_map.get(&adt_key).cloned() {
                    let _ = writeln!(f, "    uint64_t h = 1469598103934665603ULL ^ (uint64_t)v.tag;");
                    let _ = writeln!(f, "    switch (v.tag) {{");
                    for (vi, variant) in e.variants.iter().enumerate() {
                        let _ = writeln!(f, "    case {}__V{}:", c_adt_name(&adt_key), vi);
                        for (fi, field) in variant.fields.iter().enumerate() {
                            let sub = self.emit_hash_helper(&field.ty)?;
                            let _ = writeln!(f, "        h ^= {}(v.payload.v{}.f{}); h *= 1099511628211ULL;", sub, vi, fi);
                        }
                        let _ = writeln!(f, "        break;");
                    }
                    let _ = writeln!(f, "    }}");
                    let _ = writeln!(f, "    return h;");
                } else {
                    let _ = writeln!(f, "    return 0;");
                }
            }
            Ty::Dyn(_) => {
                let _ = writeln!(f, "    return (uint64_t)(uintptr_t)v.data;");
            }
            Ty::Any => {
                let _ = writeln!(f, "    uint64_t h = (uint64_t)v.tag;");
                let _ = writeln!(f, "    if (v.tag == IRON_ANY_INT) h ^= (uint64_t)v.data.int_value;");
                let _ = writeln!(f, "    else if (v.tag == IRON_ANY_BOOL) h ^= (uint64_t)v.data.bool_value;");
                let _ = writeln!(f, "    else if (v.tag == IRON_ANY_CHAR) h ^= (uint64_t)v.data.char_value;");
                let _ = writeln!(f, "    else if (v.tag == IRON_ANY_STR) {{ for (size_t i = 0; i < v.data.str_value.len; i++) {{ h ^= (unsigned char)v.data.str_value.data[i]; h *= 1099511628211ULL; }} }}");
                let _ = writeln!(f, "    else if (v.tag == IRON_ANY_STRING) {{ for (size_t i = 0; i < v.data.string_value.len; i++) {{ h ^= (unsigned char)v.data.string_value.data[i]; h *= 1099511628211ULL; }} }}");
                let _ = writeln!(f, "    return h;");
            }
            Ty::Param(p) => {
                return Err(Diagnostic::bare(format!(
                    "cannot hash the generic parameter `{}`",
                    p
                )))
            }
            _ => {
                let _ = writeln!(f, "    return 0;");
            }
        }
        let _ = writeln!(f, "}}");
        self.helpers.push(f);
        Ok(name)
    }

    fn emit_eq_helper(&mut self, ty: &Ty) -> Result<String> {
        let name = format!("Iron_eq_{}", sanitize_ident(&ty.to_string()));
        let key = format!("eq:{}", ty);
        if self.emitted_helpers.contains(&key) {
            return Ok(name);
        }
        self.emitted_helpers.insert(key);
        let cty = self.c_ty(ty);
        self.helper_protos
            .push(format!("static bool {}({} a, {} b);", name, cty, cty));
        let mut f = String::new();
        let _ = writeln!(f, "static bool {}({} a, {} b) {{", name, cty, cty);
        match ty {
            Ty::Int(_) | Ty::Bool | Ty::Char | Ty::Float(_) => {
                let _ = writeln!(f, "    return a == b;");
            }
            Ty::Str => {
                let _ = writeln!(f, "    return iron_str_eq(a, b);");
            }
            Ty::String => {
                let _ = writeln!(f, "    return iron_string_eq(a, b);");
            }
            Ty::Ref(..) | Ty::RawPtr(..) => {
                let _ = writeln!(f, "    return a == b;");
            }
            Ty::FnPtr(..) => {
                let _ = writeln!(
                    f,
                    "    return a.invoke == b.invoke && a.env == b.env && a.drop_env == b.drop_env;"
                );
            }
            Ty::Dyn(_) => {
                let _ = writeln!(f, "    return a.data == b.data && a.vtable == b.vtable;");
            }
            Ty::Tuple(items) => {
                if items.is_empty() {
                    let _ = writeln!(f, "    return true;");
                } else {
                    let mut parts = Vec::new();
                    for (i, item) in items.iter().enumerate() {
                        let sub = self.emit_eq_helper(item)?;
                        parts.push(format!("{}(a.f{}, b.f{})", sub, i, i));
                    }
                    let _ = writeln!(f, "    return {};", parts.join(" && "));
                }
            }
            Ty::Array(inner, n) => {
                let sub = self.emit_eq_helper(inner)?;
                let _ = writeln!(f, "    for (size_t i = 0; i < {}; i++) {{ if (!{}(a.data[i], b.data[i])) return false; }}", n, sub);
                let _ = writeln!(f, "    return true;");
            }
            Ty::Vec(inner) | Ty::Slice(inner) => {
                let sub = self.emit_eq_helper(inner)?;
                let _ = writeln!(f, "    if (a.len != b.len) return false;");
                let _ = writeln!(f, "    for (size_t i = 0; i < a.len; i++) {{ if (!{}(a.data[i], b.data[i])) return false; }}", sub);
                let _ = writeln!(f, "    return true;");
            }
            Ty::HashMap(k, v) => {
                let hk = self.emit_hash_helper(k)?;
                let ek = self.emit_eq_helper(k)?;
                let ev = self.emit_eq_helper(v)?;
                let _ = writeln!(f, "    if (a.len != b.len) return false;");
                let _ = writeln!(f, "    for (size_t i = 0; i < a.cap; i++) {{");
                let _ = writeln!(f, "        if (!a.entries[i].occupied) continue;");
                let _ = writeln!(f, "        if (b.cap == 0) return false;");
                let _ = writeln!(f, "        size_t j = (size_t)({}(a.entries[i].key) & (b.cap - 1));", hk);
                let _ = writeln!(f, "        bool found = false;");
                let _ = writeln!(f, "        while (b.entries[j].occupied) {{");
                let _ = writeln!(f, "            if ({}(b.entries[j].key, a.entries[i].key)) {{ found = true; if (!{}(b.entries[j].value, a.entries[i].value)) return false; break; }}", ek, ev);
                let _ = writeln!(f, "            j = (j + 1) & (b.cap - 1);");
                let _ = writeln!(f, "        }}");
                let _ = writeln!(f, "        if (!found) return false;");
                let _ = writeln!(f, "    }}");
                let _ = writeln!(f, "    return true;");
            }
            Ty::Adt { .. } => {
                let adt_key = ty.adt_key_of().unwrap();
                if let Some(s) = self.struct_map.get(&adt_key).cloned() {
                    if s.fields.is_empty() {
                        let _ = writeln!(f, "    return true;");
                    } else {
                        let mut parts = Vec::new();
                        for (i, field) in s.fields.iter().enumerate() {
                            let sub = self.emit_eq_helper(&field.ty)?;
                            parts.push(format!("{}(a.f{}, b.f{})", sub, i, i));
                        }
                        let _ = writeln!(f, "    return {};", parts.join(" && "));
                    }
                } else if let Some(e) = self.enum_map.get(&adt_key).cloned() {
                    let _ = writeln!(f, "    if (a.tag != b.tag) return false;");
                    let _ = writeln!(f, "    switch (a.tag) {{");
                    for (vi, variant) in e.variants.iter().enumerate() {
                        let _ = writeln!(f, "    case {}__V{}:", c_adt_name(&adt_key), vi);
                        if variant.fields.is_empty() {
                            let _ = writeln!(f, "        return true;");
                        } else {
                            let mut parts = Vec::new();
                            for (fi, field) in variant.fields.iter().enumerate() {
                                let sub = self.emit_eq_helper(&field.ty)?;
                                parts.push(format!(
                                    "{}(a.payload.v{}.f{}, b.payload.v{}.f{})",
                                    sub, vi, fi, vi, fi
                                ));
                            }
                            let _ = writeln!(f, "        return {};", parts.join(" && "));
                        }
                    }
                    let _ = writeln!(f, "    }}");
                    let _ = writeln!(f, "    return true;");
                } else {
                    let _ = writeln!(f, "    return true;");
                }
            }
            Ty::Any => {
                let _ = writeln!(f, "    if (a.tag != b.tag) return false;");
                let _ = writeln!(f, "    switch (a.tag) {{");
                let _ = writeln!(f, "    case IRON_ANY_INT: return a.data.int_value == b.data.int_value;");
                let _ = writeln!(f, "    case IRON_ANY_FLOAT: return a.data.float_value == b.data.float_value;");
                let _ = writeln!(f, "    case IRON_ANY_BOOL: return a.data.bool_value == b.data.bool_value;");
                let _ = writeln!(f, "    case IRON_ANY_CHAR: return a.data.char_value == b.data.char_value;");
                let _ = writeln!(f, "    case IRON_ANY_STR: return iron_str_eq(a.data.str_value, b.data.str_value);");
                let _ = writeln!(f, "    case IRON_ANY_STRING: return iron_string_eq(a.data.string_value, b.data.string_value);");
                let _ = writeln!(f, "    default: return true;");
                let _ = writeln!(f, "    }}");
            }
            Ty::Param(p) => {
                return Err(Diagnostic::bare(format!(
                    "cannot compare the generic parameter `{}`",
                    p
                )))
            }
            _ => {
                let _ = writeln!(f, "    return true;");
            }
        }
        let _ = writeln!(f, "}}");
        self.helpers.push(f);
        Ok(name)
    }

    fn slice_from_vec_helper(&mut self, elem: &Ty) -> Result<String> {
        let slice_ty = Ty::Slice(Box::new(elem.clone()));
        let slice_name = c_type_name(&slice_ty);
        let vec_name = c_type_name(&Ty::Vec(Box::new(elem.clone())));
        let func = format!("{}__from_vec", slice_name);
        let key = format!("slice:{}:from_vec", slice_name);
        if self.emitted_helpers.insert(key) {
            self.helper_protos.push(format!(
                "static {} {}({} v);",
                slice_name, func, vec_name
            ));
            self.helpers.push(format!(
                "static {} {}({} v) {{\n    {} s = {{ v.data, v.len }};\n    return s;\n}}\n",
                slice_name, func, vec_name, slice_name
            ));
        }
        Ok(func)
    }

    fn slice_from_array_helper(&mut self, elem: &Ty, len: usize) -> Result<String> {
        let slice_ty = Ty::Slice(Box::new(elem.clone()));
        let slice_name = c_type_name(&slice_ty);
        let array_name = c_type_name(&Ty::Array(Box::new(elem.clone()), len));
        let func = format!("{}__from_array_{}", slice_name, len);
        let key = format!("slice:{}:from_array:{}", slice_name, len);
        if self.emitted_helpers.insert(key) {
            self.helper_protos.push(format!(
                "static {} {}({}* a);",
                slice_name, func, array_name
            ));
            if len == 0 {
                self.helpers.push(format!(
                    "static {} {}({}* a) {{\n    (void)a;\n    {} s = {{ NULL, 0 }};\n    return s;\n}}\n",
                    slice_name, func, array_name, slice_name
                ));
            } else {
                self.helpers.push(format!(
                    "static {} {}({}* a) {{\n    {} s = {{ a->data, {} }};\n    return s;\n}}\n",
                    slice_name, func, array_name, slice_name, len
                ));
            }
        }
        Ok(func)
    }

    fn emit_dyn_vtable(
        &mut self,
        concrete: &Ty,
        trait_path: &str,
        methods: &[String],
    ) -> Result<String> {
        let key = format!("dyn:{}:{}", trait_path, concrete);
        let vtable_name = format!(
            "{}__{}_vtable",
            c_type_name(concrete),
            sanitize_ident(trait_path)
        );
        if !self.emitted_helpers.insert(key) {
            return Ok(vtable_name);
        }
        let def = self
            .program
            .dyn_traits
            .iter()
            .find(|d| d.name == trait_path)
            .cloned()
            .ok_or_else(|| Diagnostic::bare("missing trait object metadata"))?;
        let dyn_c = c_type_name(&Ty::Dyn(trait_path.to_string()));
        let vtable_c = format!("{}_VTable", dyn_c);
        let concrete_c = c_type_name(concrete);
        let mut thunk_names = Vec::new();
        for (idx, (m, target)) in def.methods.iter().zip(methods.iter()).enumerate() {
            let thunk = format!(
                "{}__{}__thunk_{}",
                concrete_c,
                sanitize_ident(trait_path),
                idx
            );
            let ret = self.c_ret_ty(&m.ret);
            let mut params = vec!["void* self".to_string()];
            for (pname, pty) in &m.params {
                params.push(format!("{} {}", self.c_ty(pty), pname));
            }
            let mut helper = format!(
                "static {} {}({}) {{\n",
                ret,
                thunk,
                params.join(", ")
            );
            let mut call_args = vec![format!("({}*)self", concrete_c)];
            for (pname, _) in &m.params {
                call_args.push(pname.clone());
            }
            let call = format!("{}({})", target, call_args.join(", "));
            if m.ret.is_unit() {
                let _ = writeln!(helper, "    {};", call);
            } else {
                let _ = writeln!(helper, "    return {};", call);
            }
            let _ = writeln!(helper, "}}");
            self.helpers.push(helper);
            thunk_names.push(thunk);
        }
        self.helpers.push(format!(
            "static const {} {} = {{ {} }};\n",
            vtable_c,
            vtable_name,
            thunk_names.join(", ")
        ));
        Ok(vtable_name)
    }

    fn format_helper(
        &mut self,
        pieces: &[FormatPiece],
        args: &[TExpr],
        print: Option<(bool, bool)>,
    ) -> Result<String> {
        self.helper_id += 1;
        let id = self.helper_id;
        let name = if print.is_some() {
            format!("iron_print_{}", id)
        } else {
            format!("iron_fmt_{}", id)
        };
        let mut arg_exprs = Vec::new();
        let mut params = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            arg_exprs.push(self.emit_expr(arg)?);
            params.push(format!("{} a{}", self.c_ty(&arg.ty), i));
        }
        let params = if params.is_empty() {
            "void".to_string()
        } else {
            params.join(", ")
        };
        let ret = if print.is_some() {
            "uint8_t"
        } else {
            "IronString"
        };
        let mut helper = String::new();
        let _ = writeln!(helper, "static {} {}({}) {{", ret, name, params);
        let _ = writeln!(helper, "    IronString _s = iron_string_new();");
        for piece in pieces {
            match piece {
                FormatPiece::Text(t) => {
                    let _ = writeln!(
                        helper,
                        "    iron_string_append_cstr(&_s, {});",
                        c_string_lit(t)
                    );
                }
                FormatPiece::Arg { index, debug } => {
                    let ty = &args[*index].ty;
                    let arg = format!("a{}", index);
                    let line = self.append_arg(ty, &arg, *debug)?;
                    let _ = writeln!(helper, "    {};", line);
                }
            }
        }
        match print {
            Some((newline, stderr)) => {
                let func = match (newline, stderr) {
                    (true, false) => "iron_println_str",
                    (false, false) => "iron_print_str",
                    (true, true) => "iron_eprintln_str",
                    (false, true) => "iron_eprint_str",
                };
                let _ = writeln!(
                    helper,
                    "    {}(iron_string_as_str(_s));",
                    func
                );
                let _ = writeln!(helper, "    iron_string_free(&_s);");
                let _ = writeln!(helper, "    return 0;");
            }
            None => {
                let _ = writeln!(helper, "    return _s;");
            }
        }
        let _ = writeln!(helper, "}}");
        self.helpers.push(helper);
        Ok(format!("{}({})", name, arg_exprs.join(", ")))
    }

    fn append_arg(&mut self, ty: &Ty, arg: &str, debug: bool) -> Result<String> {
        Ok(match ty {
            Ty::Str => {
                if debug {
                    format!("iron_string_append_debug_str(&_s, {})", arg)
                } else {
                    format!("iron_string_append_str(&_s, {})", arg)
                }
            }
            Ty::String => {
                if debug {
                    format!("iron_string_append_debug_string(&_s, &{})", arg)
                } else {
                    format!("iron_string_append_string(&_s, &{})", arg)
                }
            }
            Ty::Ref(_, inner) if **inner == Ty::String => {
                if debug {
                    format!("iron_string_append_debug_string(&_s, {})", arg)
                } else {
                    format!("iron_string_append_string(&_s, {})", arg)
                }
            }
            Ty::Ref(_, inner) => {
                let deref = format!("(*({}))", arg);
                return self.append_arg(inner, &deref, debug);
            }
            Ty::Int(it) => {
                if it.is_signed() {
                    format!("iron_string_append_i64(&_s, (int64_t)({}))", arg)
                } else {
                    format!("iron_string_append_u64(&_s, (uint64_t)({}))", arg)
                }
            }
            Ty::Float(_) => format!("iron_string_append_f64(&_s, (double)({}))", arg),
            Ty::Bool => format!("iron_string_append_bool(&_s, {})", arg),
            Ty::Char => {
                if debug {
                    format!("iron_string_append_debug_char(&_s, {})", arg)
                } else {
                    format!("iron_string_append_char(&_s, {})", arg)
                }
            }
            Ty::Any if debug => format!("iron_string_append_any_debug(&_s, {})", arg),
            Ty::Adt { .. } if debug => {
                self.emit_debug_fn(ty)?;
                format!("{}__debug(&_s, {})", type_helper_name(ty), arg)
            }
            Ty::Vec(_) if debug => {
                self.emit_debug_fn(ty)?;
                format!("{}__debug(&_s, {})", type_helper_name(ty), arg)
            }
            other => {
                return Err(Diagnostic::bare(format!(
                    "cannot format a value of type `{}` in generated C",
                    other
                )))
            }
        })
    }

    /// Generate a `__debug` helper for an aggregate or Vec type.
    fn emit_debug_fn(&mut self, ty: &Ty) -> Result<()> {
        let key = format!("debug:{}", ty);
        if !self.emitted_helpers.insert(key.clone()) {
            return Ok(());
        }
        match ty {
            Ty::Adt { base, args } => {
                let canonical = Ty::adt_key(base, args);
                if let Some(def) = self.struct_map.get(&canonical).copied() {
                    let cname = c_adt_name(&canonical);
                    let short = short_type_name(&canonical);
                    let mut body = String::new();
                    let _ = writeln!(
                        body,
                        "static void {}__debug(IronString* _s, {} v) {{",
                        cname, cname
                    );
                    let _ = writeln!(
                        body,
                        "    iron_string_append_cstr(_s, {});",
                        c_string_lit(&format!("{} {{ ", short))
                    );
                    for (i, field) in def.fields.iter().enumerate() {
                        if i > 0 {
                            let _ = writeln!(body, "    iron_string_append_cstr(_s, \", \");");
                        }
                        let _ = writeln!(
                            body,
                            "    iron_string_append_cstr(_s, {});",
                            c_string_lit(&format!("{}: ", field.label))
                        );
                        self.append_debug_value(
                            &mut body,
                            &field.ty,
                            &format!("v.{}", field.name),
                        )?;
                    }
                    body.push_str("    iron_string_append_cstr(_s, \" }\");\n");
                    let _ = writeln!(body, "}}");
                    self.helper_protos.push(format!(
                        "static void {}__debug(IronString* _s, {} v);",
                        cname, cname
                    ));
                    self.helpers.push(body);
                } else if let Some(def) = self.enum_map.get(&canonical).copied() {
                    let cname = c_adt_name(&canonical);
                    let mut body = String::new();
                    let _ = writeln!(
                        body,
                        "static void {}__debug(IronString* _s, {} v) {{",
                        cname, cname
                    );
                    let _ = writeln!(body, "    switch (v.tag) {{");
                    for (vi, variant) in def.variants.iter().enumerate() {
                        let _ = writeln!(body, "        case {}__V{}:", cname, vi);
                        let tuple_style = variant
                            .fields
                            .iter()
                            .enumerate()
                            .all(|(i, f)| f.label == i.to_string());
                        let _ = writeln!(
                            body,
                            "            iron_string_append_cstr(_s, {});",
                            c_string_lit(&variant.name)
                        );
                        if !variant.fields.is_empty() {
                            let _ = writeln!(
                                body,
                                "            iron_string_append_cstr(_s, {});",
                                c_string_lit(if tuple_style { "(" } else { " { " })
                            );
                            for (fi, field) in variant.fields.iter().enumerate() {
                                if fi > 0 {
                                    let _ = writeln!(
                                        body,
                                        "            iron_string_append_cstr(_s, \", \");"
                                    );
                                }
                                if !tuple_style {
                                    let _ = writeln!(
                                        body,
                                        "            iron_string_append_cstr(_s, {});",
                                        c_string_lit(&format!("{}: ", field.label))
                                    );
                                }
                                self.append_debug_value(
                                    &mut body,
                                    &field.ty,
                                    &format!("v.payload.v{}.{}", vi, field.name),
                                )?;
                            }
                            let _ = writeln!(
                                body,
                                "            iron_string_append_cstr(_s, {});",
                                c_string_lit(if tuple_style { ")" } else { " }" })
                            );
                        }
                        let _ = writeln!(body, "            break;");
                    }
                    let _ = writeln!(body, "    }}");
                    let _ = writeln!(body, "}}");
                    self.helper_protos.push(format!(
                        "static void {}__debug(IronString* _s, {} v);",
                        cname, cname
                    ));
                    self.helpers.push(body);
                } else {
                    return Err(Diagnostic::bare(format!(
                        "cannot generate Debug for unknown type `{}`",
                        canonical
                    )));
                }
            }
            Ty::Vec(elem) => {
                let name = c_type_name(ty);
                let mut body = String::new();
                let _ = writeln!(
                    body,
                    "static void {}__debug(IronString* _s, {} v) {{",
                    name, name
                );
                let _ = writeln!(body, "    iron_string_append_char(_s, '[');");
                let _ = writeln!(
                    body,
                    "    for (size_t _i = 0; _i < v.len; _i++) {{"
                );
                let _ = writeln!(
                    body,
                    "        if (_i > 0) iron_string_append_cstr(_s, \", \");"
                );
                self.append_debug_value(&mut body, elem, "v.data[_i]")?;
                let _ = writeln!(body, "    }}");
                let _ = writeln!(body, "    iron_string_append_char(_s, ']');");
                let _ = writeln!(body, "}}");
                self.helper_protos.push(format!(
                    "static void {}__debug(IronString* _s, {} v);",
                    name, name
                ));
                self.helpers.push(body);
            }
            _ => {}
        }
        Ok(())
    }

    fn append_debug_value(&mut self, body: &mut String, ty: &Ty, expr: &str) -> Result<()> {
        match ty {
            Ty::Adt { .. } | Ty::Vec(_) => {
                self.emit_debug_fn(ty)?;
                let _ = writeln!(
                    body,
                    "    {}__debug(_s, {});",
                    type_helper_name(ty),
                    expr
                );
            }
            Ty::Ref(_, inner) if **inner == Ty::String => {
                let _ = writeln!(
                    body,
                    "    iron_string_append_debug_string(_s, {});",
                    expr
                );
            }
            Ty::Ref(_, inner) => {
                let deref = format!("(*({}))", expr);
                self.append_debug_value(body, inner, &deref)?;
            }
            Ty::Str => {
                let _ = writeln!(body, "    iron_string_append_debug_str(_s, {});", expr);
            }
            Ty::String => {
                let _ = writeln!(
                    body,
                    "    iron_string_append_debug_string(_s, &{});",
                    expr
                );
            }
            Ty::Char => {
                let _ = writeln!(body, "    iron_string_append_debug_char(_s, {});", expr);
            }
            Ty::Int(it) => {
                if it.is_signed() {
                    let _ = writeln!(
                        body,
                        "    iron_string_append_i64(_s, (int64_t)({}));",
                        expr
                    );
                } else {
                    let _ = writeln!(
                        body,
                        "    iron_string_append_u64(_s, (uint64_t)({}));",
                        expr
                    );
                }
            }
            Ty::Float(_) => {
                let _ = writeln!(body, "    iron_string_append_f64(_s, (double)({}));", expr);
            }
            Ty::Bool => {
                let _ = writeln!(body, "    iron_string_append_bool(_s, {});", expr);
            }
            other => {
                return Err(Diagnostic::bare(format!(
                    "cannot generate Debug for `{}`",
                    other
                )))
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // Entry point
    // -----------------------------------------------------------------

    fn emit_test_main(&mut self, out: &mut String) -> Result<()> {
        let tests: Vec<(String, String)> = self
            .program
            .fns
            .iter()
            .filter(|f| f.is_test)
            .map(|f| (f.name.clone(), f.source_name.clone()))
            .collect();
        let _ = writeln!(out, "int main(int argc, char** argv) {{");
        let _ = writeln!(out, "    iron_set_args(argc, argv);");
        let _ = writeln!(
            out,
            "    if (argc < 2) {{ fprintf(stderr, \"usage: %s <test name>\\n\", argv[0]); return 2; }}"
        );
        for (c_name, source_name) in &tests {
            let _ = writeln!(
                out,
                "    if (strcmp(argv[1], \"{}\") == 0) {{ {}(); return 0; }} /* {} */",
                c_name, c_name, source_name
            );
        }
        let _ = writeln!(out, "    fprintf(stderr, \"unknown test: %s\\n\", argv[1]);");
        let _ = writeln!(out, "    return 2;");
        let _ = writeln!(out, "}}");
        Ok(())
    }

    fn emit_main_wrapper(&mut self, out: &mut String) -> Result<()> {
        let Some(main) = self.program.fns.iter().find(|f| f.source_name == "main") else {
            return Ok(());
        };
        if !main.params.is_empty() {
            return Err(Diagnostic::bare(
                "`main` must not take parameters in this compiler version",
            ));
        }
        let _ = writeln!(out, "int main(int argc, char** argv) {{");
        let _ = writeln!(out, "    iron_set_args(argc, argv);");
        match &main.ret {
            Ty::Unit => {
                let _ = writeln!(out, "    {}();", main.name);
                let _ = writeln!(out, "    return 0;");
            }
            Ty::Int(_) => {
                let _ = writeln!(out, "    return (int){}();", main.name);
            }
            Ty::Bool => {
                let _ = writeln!(out, "    return {}() ? 0 : 1;", main.name);
            }
            Ty::Adt { .. } => {
                let key = main.ret.adt_key_of().unwrap_or_default();
                if key.starts_with("std::prelude::Result<") {
                    let cname = c_adt_name(&key);
                    let cty = self.c_ty(&main.ret);
                    let drop_fn = self.emit_drop_fn(&main.ret)?;
                    let _ = writeln!(out, "    {} _result = {}();", cty, main.name);
                    let _ = writeln!(out, "    int _code = 0;");
                    let _ = writeln!(out, "    if (_result.tag != {}__V0) {{", cname);
                    let _ = writeln!(out, "        fflush(stdout);");
                    let _ = writeln!(
                        out,
                        "        fprintf(stderr, \"error: unhandled error in main\\n\");"
                    );
                    let _ = writeln!(out, "        _code = 1;");
                    let _ = writeln!(out, "    }}");
                    if let Some(drop_fn) = drop_fn {
                        let _ = writeln!(out, "    {}(&_result);", drop_fn);
                    }
                    let _ = writeln!(out, "    return _code;");
                } else {
                    let _ = writeln!(out, "    {}();", main.name);
                    let _ = writeln!(out, "    return 0;");
                }
            }
            _ => {
                let _ = writeln!(out, "    {}();", main.name);
                let _ = writeln!(out, "    return 0;");
            }
        }
        let _ = writeln!(out, "}}");
        Ok(())
    }

    fn indent(&self, out: &mut String, level: usize) {
        for _ in 0..level {
            out.push_str("    ");
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn c_adt_name(canonical: &str) -> String {
    format!("Iron_{}", sanitize_ident(canonical))
}

fn short_type_name(canonical: &str) -> String {
    let last = canonical.rsplit("::").next().unwrap_or(canonical);
    last.split('<').next().unwrap_or(last).to_string()
}

fn type_helper_name(ty: &Ty) -> String {
    match ty {
        Ty::Adt { .. } => c_adt_name(&ty.adt_key_of().unwrap()),
        _ => c_type_name(ty),
    }
}

fn closure_env_struct_name(thunk: &str) -> String {
    format!("IronClosureEnv_{}", sanitize_ident(thunk))
}

fn closure_drop_env_name(thunk: &str) -> String {
    format!("iron_closure_drop_env_{}", sanitize_ident(thunk))
}

fn alive_name(name: &str) -> String {
    format!("_alive_{}", name)
}

fn alive_place_name(root: &str, key: &str) -> String {
    if key.is_empty() {
        alive_name(root)
    } else {
        format!("_alive_{}_{}", root, key)
    }
}

fn defer_flag_name(id: usize) -> String {
    format!("_iron_defer_{}_flag", id)
}

fn root_place_var(e: &TExpr) -> Option<String> {
    match &e.kind {
        TExprKind::Var(n) => Some(n.clone()),
        TExprKind::Field { base, .. }
        | TExprKind::TupleField { base, .. }
        | TExprKind::Index { base, .. } => root_place_var(base),
        TExprKind::VecIndex { vec, .. } => root_place_var(vec),
        _ => None,
    }
}

fn c_string_lit(s: &str) -> String {
    let mut out = String::from("\"");
    for byte in s.as_bytes() {
        match *byte {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(*byte as char),
            b => {
                let _ = write!(out, "\\{:03o}", b);
            }
        }
    }
    out.push('"');
    out
}

fn collect_special_types(ty: &Ty, out: &mut BTreeSet<Ty>) {
    match ty {
        Ty::Vec(inner) => {
            out.insert(ty.clone());
            collect_special_types(inner, out);
        }
        Ty::Array(inner, _) => {
            out.insert(ty.clone());
            collect_special_types(inner, out);
        }
        Ty::Slice(inner) => {
            out.insert(ty.clone());
            collect_special_types(inner, out);
        }
        Ty::Tuple(items) => {
            out.insert(ty.clone());
            for item in items {
                collect_special_types(item, out);
            }
        }
        Ty::Dyn(_) => {
            out.insert(ty.clone());
        }
        Ty::HashMap(k, v) => {
            out.insert(ty.clone());
            collect_special_types(k, out);
            collect_special_types(v, out);
        }
        Ty::Adt { args, .. } => {
            for arg in args {
                collect_special_types(arg, out);
            }
        }
        Ty::Ref(_, inner) | Ty::RawPtr(_, inner) => collect_special_types(inner, out),
        Ty::FnPtr(params, ret) => {
            out.insert(ty.clone());
            for p in params {
                collect_special_types(p, out);
            }
            collect_special_types(ret, out);
        }
        _ => {}
    }
}

fn collect_block_tys(block: &TBlock, out: &mut Vec<Ty>) {
    for stmt in &block.stmts {
        match stmt {
            TStmt::Let { ty, init, .. } => {
                out.push(ty.clone());
                if let Some(e) = init {
                    collect_expr_tys(e, out);
                }
            }
            TStmt::Forget { ty, .. } => out.push(ty.clone()),
            TStmt::ForgetPlace { ty, .. } => out.push(ty.clone()),
            TStmt::Drop { value } => collect_expr_tys(value, out),
            TStmt::Defer { .. } => {}
            TStmt::Expr(e) => collect_expr_tys(e, out),
            TStmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                collect_expr_tys(cond, out);
                collect_block_tys(then_branch, out);
                if let Some(b) = else_branch {
                    collect_block_tys(b, out);
                }
            }
            TStmt::While { cond, body } => {
                collect_expr_tys(cond, out);
                collect_block_tys(body, out);
            }
            TStmt::Loop { body } => collect_block_tys(body, out),
            TStmt::ForRange {
                ty,
                start,
                end,
                body,
                ..
            } => {
                out.push(ty.clone());
                collect_expr_tys(start, out);
                collect_expr_tys(end, out);
                collect_block_tys(body, out);
            }
            TStmt::ForEach {
                elem,
                iter,
                body,
                by_ref,
                ..
            } => {
                out.push(elem.clone());
                if *by_ref {
                    out.push(Ty::Ref(false, Box::new(elem.clone())));
                }
                collect_expr_tys(iter, out);
                collect_block_tys(body, out);
            }
            TStmt::Break(e) => {
                if let Some(e) = e {
                    collect_expr_tys(e, out);
                }
            }
            TStmt::Assign { target, value, .. } => {
                collect_expr_tys(target, out);
                collect_expr_tys(value, out);
            }
            TStmt::Return(e) => {
                if let Some(e) = e {
                    collect_expr_tys(e, out);
                }
            }
            TStmt::Match { scrutinee, arms, .. } => {
            collect_expr_tys(scrutinee, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        collect_expr_tys(g, out);
                    }
                    let guard_block = TBlock {
                        stmts: arm.guard_stmts.clone(),
                        tail: None,
                    };
                    collect_block_tys(&guard_block, out);
                    collect_block_tys(&arm.body, out);
                }
            }
            TStmt::Block(b) => collect_block_tys(b, out),
            TStmt::Continue => {}
            TStmt::Keep(_) => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_expr_tys(tail, out);
    }
}

fn collect_expr_tys(e: &TExpr, out: &mut Vec<Ty>) {
    out.push(e.ty.clone());
    match &e.kind {
        TExprKind::Unary { expr, .. } => collect_expr_tys(expr, out),
        TExprKind::Binary { lhs, rhs, .. } => {
            collect_expr_tys(lhs, out);
            collect_expr_tys(rhs, out);
        }
        TExprKind::Call { args, .. } => {
            for a in args {
                collect_expr_tys(a, out);
            }
        }
        TExprKind::CallIndirect { callee, args } => {
            collect_expr_tys(callee, out);
            for a in args {
                collect_expr_tys(a, out);
            }
        }
        TExprKind::EnvField { .. } | TExprKind::FnRef { .. } => {}
        TExprKind::ClosureLit { captures, .. } => {
            for c in captures {
                collect_expr_tys(c, out);
            }
        }
        TExprKind::DerivedClone { value } => collect_expr_tys(value, out),
        TExprKind::DerivedDefault { ty } => out.push(ty.clone()),
        TExprKind::DerivedEq { lhs, rhs, .. } => {
            collect_expr_tys(lhs, out);
            collect_expr_tys(rhs, out);
        }
        TExprKind::MakeDyn { value, .. } => collect_expr_tys(value, out),
        TExprKind::DynCall { object, args, .. } => {
            collect_expr_tys(object, out);
            for a in args {
                collect_expr_tys(a, out);
            }
        }
        TExprKind::StructLit { fields, .. } => {
            for (_, f) in fields {
                collect_expr_tys(f, out);
            }
        }
        TExprKind::EnumLit { fields, .. } => {
            for f in fields {
                collect_expr_tys(f, out);
            }
        }
        TExprKind::Field { base, .. } | TExprKind::TupleField { base, .. } => {
            collect_expr_tys(base, out)
        }
        TExprKind::Index { base, index } => {
            collect_expr_tys(base, out);
            collect_expr_tys(index, out);
        }
        TExprKind::Ref { expr, .. } | TExprKind::Deref(expr) => collect_expr_tys(expr, out),
        TExprKind::Cast { expr, .. } => collect_expr_tys(expr, out),
        TExprKind::Tuple(items) | TExprKind::ArrayLit(items) => {
            for i in items {
                collect_expr_tys(i, out);
            }
        }
        TExprKind::RepeatArray { value, .. } => collect_expr_tys(value, out),
        TExprKind::Format { args, .. } | TExprKind::Print { args, .. } => {
            for a in args {
                collect_expr_tys(a, out);
            }
        }
        TExprKind::VecPush { vec, value, .. } => {
            collect_expr_tys(vec, out);
            collect_expr_tys(value, out);
        }
        TExprKind::VecLen { vec, .. } => collect_expr_tys(vec, out),
        TExprKind::VecIndex { vec, index, .. } => {
            collect_expr_tys(vec, out);
            collect_expr_tys(index, out);
        }
        TExprKind::VecAsSlice { vec, .. } => collect_expr_tys(vec, out),
        TExprKind::ArrayAsSlice { array, .. } => collect_expr_tys(array, out),
        TExprKind::SliceLen { slice } => collect_expr_tys(slice, out),
        TExprKind::VecPop { vec, .. } => collect_expr_tys(vec, out),
        TExprKind::VecGet { vec, index, .. } => {
            collect_expr_tys(vec, out);
            collect_expr_tys(index, out);
        }
        TExprKind::VecFirst { vec, .. } | TExprKind::VecLast { vec, .. } => {
            collect_expr_tys(vec, out)
        }
        TExprKind::VecRemove { vec, index, .. } => {
            collect_expr_tys(vec, out);
            collect_expr_tys(index, out);
        }
        TExprKind::VecInsert {
            vec,
            index,
            value,
            ..
        } => {
            collect_expr_tys(vec, out);
            collect_expr_tys(index, out);
            collect_expr_tys(value, out);
        }
        TExprKind::VecTruncate { vec, len, .. } => {
            collect_expr_tys(vec, out);
            collect_expr_tys(len, out);
        }
        TExprKind::VecReserve {
            vec, additional, ..
        } => {
            collect_expr_tys(vec, out);
            collect_expr_tys(additional, out);
        }
        TExprKind::HashMapNew { .. } => {}
        TExprKind::HashMapInsert {
            map,
            key,
            value,
            ..
        } => {
            collect_expr_tys(map, out);
            collect_expr_tys(key, out);
            collect_expr_tys(value, out);
        }
        TExprKind::HashMapGet { map, key, .. }
        | TExprKind::HashMapContains { map, key, .. }
        | TExprKind::HashMapRemove { map, key, .. } => {
            collect_expr_tys(map, out);
            collect_expr_tys(key, out);
        }
        TExprKind::HashMapLen { map, .. } | TExprKind::HashMapClear { map, .. } => {
            collect_expr_tys(map, out)
        }
        TExprKind::StringFrom { value } => collect_expr_tys(value, out),
        TExprKind::StringLen { value } => collect_expr_tys(value, out),
        TExprKind::StringPushStr { string, value } => {
            collect_expr_tys(string, out);
            collect_expr_tys(value, out);
        }
        TExprKind::StringPushChar { string, value } => {
            collect_expr_tys(string, out);
            collect_expr_tys(value, out);
        }
        TExprKind::StringClear { string } => collect_expr_tys(string, out),
        TExprKind::MakeAny { value } => collect_expr_tys(value, out),
        TExprKind::Await { future } => collect_expr_tys(future, out),
        _ => {}
    }
}
