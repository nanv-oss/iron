//! Typed intermediate representation (TIR).
//!
//! The checker lowers the AST into this fully monomorphic IR. Control-flow
//! expressions are normalized into statements plus temporaries, so every
//! `TExpr` is a simple C-style expression. The C backend consumes only TIR.

#![allow(dead_code)]

use crate::ast::{BinOp, UnOp};
use crate::token::Span;
use crate::types::Ty;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct Program {
    pub structs: Vec<TStruct>,
    pub enums: Vec<TEnum>,
    pub fns: Vec<TFn>,
    pub externs: Vec<TExtern>,
    pub globals: Vec<TGlobal>,
    /// Monomorphized Vec element types that need runtime support.
    pub vec_types: Vec<Ty>,
    /// Trait metadata for every trait used as a trait object.
    pub dyn_traits: Vec<DynTraitDef>,
    /// Concrete ADT canonical key -> generated method C name for custom `Drop` impls.
    pub custom_drops: HashMap<String, String>,
    /// Native libraries requested with `@link("...")`.
    pub links: Vec<String>,
    /// External C source files attached with `@impl("...")`.
    #[serde(default)]
    pub c_impls: Vec<String>,
    /// Closure environments generated for capturing/anonymous functions.
    #[serde(default)]
    pub closures: Vec<TClosure>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TClosure {
    pub thunk: String,
    pub captures: Vec<TParam>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DynTraitDef {
    pub name: String,
    pub methods: Vec<DynMethodDef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DynMethodDef {
    pub name: String,
    /// Parameters after the receiver.
    pub params: Vec<(String, Ty)>,
    pub ret: Ty,
    pub mutable_receiver: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TStruct {
    pub name: String,
    pub fields: Vec<TField>,
    /// Kept even when unreferenced (`@volatile`).
    #[serde(default)]
    pub volatile: bool,
    /// Packed with byte alignment (`@repr(packed)`).
    #[serde(default)]
    pub packed: bool,
    /// Source unit (file) this definition originated from.
    #[serde(default)]
    pub unit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TField {
    /// C-safe field name (`f0`, `f1`, ...).
    pub name: String,
    /// Original source-level field name, used by Debug output.
    pub label: String,
    pub ty: Ty,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TEnum {
    pub name: String,
    pub variants: Vec<TVariant>,
    /// Kept even when unreferenced (`@volatile`).
    #[serde(default)]
    pub volatile: bool,
    /// Source unit (file) this definition originated from.
    #[serde(default)]
    pub unit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TVariant {
    pub name: String,
    pub fields: Vec<TField>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TFn {
    pub name: String,
    pub source_name: String,
    pub params: Vec<TParam>,
    pub ret: Ty,
    pub body: TBlock,
    pub is_test: bool,
    /// Uses the source name without C name mangling.
    pub no_mangle: bool,
    /// Exported with external linkage (`extern "C" fn`).
    #[serde(default)]
    pub exported: bool,
    /// Kept even when unreferenced (`@volatile`).
    #[serde(default)]
    pub volatile: bool,
    /// Source unit (file) this function originated from.
    #[serde(default)]
    pub unit: String,
    /// Deferred action bodies executed at function/closure exit in LIFO order.
    #[serde(default)]
    pub defers: Vec<TBlock>,
    /// Captured environment fields when this is a closure thunk function.
    #[serde(default)]
    pub closure_env: Option<Vec<TParam>>,
    /// `async fn`: emitted as a worker task plus a wrapper returning `Future<T>`.
    #[serde(default)]
    pub is_async: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TParam {
    pub name: String,
    pub ty: Ty,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TExtern {
    pub name: String,
    pub params: Vec<TParam>,
    pub ret: Ty,
    /// C variadic declaration (`...`).
    #[serde(default)]
    pub variadic: bool,
    #[serde(default)]
    pub unit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TGlobal {
    pub name: String,
    pub ty: Ty,
    pub init: TExpr,
    #[serde(default)]
    pub volatile: bool,
    #[serde(default)]
    pub unit: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TBlock {
    pub stmts: Vec<TStmt>,
    pub tail: Option<Box<TExpr>>,
}

impl TBlock {
    pub fn expr(e: TExpr) -> Self {
        TBlock {
            stmts: Vec::new(),
            tail: Some(Box::new(e)),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TStmt {
    Let {
        name: String,
        ty: Ty,
        init: Option<TExpr>,
        /// True for user bindings that own their value and must be dropped at
        /// scope exit. Compiler temporaries are not droppable.
        owned: bool,
    },
    /// Reset a local to all-zero bytes after its value was moved out.
    Forget {
        name: String,
        ty: Ty,
    },
    /// Reset a field/tuple subplace of a local after a partial move.
    ForgetPlace {
        root: String,
        path: Vec<usize>,
        ty: Ty,
    },
    /// Run the destructor for a place/value immediately (`drop(x)`).
    Drop {
        value: TExpr,
    },
    /// Activate a deferred action registered on the enclosing function.
    Defer {
        id: usize,
    },
    Expr(TExpr),
    If {
        cond: TExpr,
        then_branch: TBlock,
        else_branch: Option<TBlock>,
    },
    While {
        cond: TExpr,
        body: TBlock,
    },
    Loop {
        body: TBlock,
    },
    ForRange {
        var: String,
        ty: Ty,
        start: TExpr,
        end: TExpr,
        inclusive: bool,
        body: TBlock,
    },
    ForEach {
        var: String,
        elem: Ty,
        iter: TExpr,
        body: TBlock,
        by_ref: bool,
    },
    Break(Option<TExpr>),
    Continue,
    Assign {
        target: TExpr,
        op: Option<BinOp>,
        value: TExpr,
    },
    Return(Option<TExpr>),
    Match {
        scrutinee: TExpr,
        arms: Vec<TArm>,
        /// True when the scrutinee's value was moved into the match and its
        /// unbound fields must be dropped afterwards.
        owned: bool,
    },
    Block(TBlock),
    /// Keep the named local alive even if it is otherwise unused (`@volatile`).
    Keep(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TArm {
    pub pat: TPat,
    pub guard: Option<TExpr>,
    /// Statements (such as move cleanups) executed after the guard succeeds
    /// and before the arm body.
    #[serde(default)]
    pub guard_stmts: Vec<TStmt>,
    pub body: TBlock,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TPat {
    Wild,
    Binding {
        name: String,
        ty: Ty,
        mutable: bool,
        /// True when matching through a borrowed scrutinee and the binding is
        /// a reference into the scrutinee rather than a moved/copied value.
        by_ref: bool,
    },
    Literal(TLit),
    Enum {
        enum_name: String,
        variant: usize,
        fields: Vec<TPat>,
    },
    Any {
        tag: AnyTag,
        field: Option<Box<TPat>>,
    },
    Tuple(Vec<TPat>),
    Struct {
        name: String,
        fields: Vec<(usize, TPat)>,
        rest: bool,
    },
    Range {
        start: Option<TLit>,
        end: Option<TLit>,
        inclusive: bool,
    },
    Or(Vec<TPat>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnyTag {
    Int,
    Float,
    Bool,
    Char,
    Str,
    String,
}

impl AnyTag {
    pub fn c_constant(self) -> &'static str {
        match self {
            AnyTag::Int => "IRON_ANY_INT",
            AnyTag::Float => "IRON_ANY_FLOAT",
            AnyTag::Bool => "IRON_ANY_BOOL",
            AnyTag::Char => "IRON_ANY_CHAR",
            AnyTag::Str => "IRON_ANY_STR",
            AnyTag::String => "IRON_ANY_STRING",
        }
    }

    pub fn payload_ty(self) -> Ty {
        match self {
            AnyTag::Int => Ty::Int(crate::types::IntTy::I64),
            AnyTag::Float => Ty::Float(crate::types::FloatTy::F64),
            AnyTag::Bool => Ty::Bool,
            AnyTag::Char => Ty::Char,
            AnyTag::Str => Ty::Str,
            AnyTag::String => Ty::String,
        }
    }

    pub fn payload_field(self) -> &'static str {
        match self {
            AnyTag::Int => "int_value",
            AnyTag::Float => "float_value",
            AnyTag::Bool => "bool_value",
            AnyTag::Char => "char_value",
            AnyTag::Str => "str_value",
            AnyTag::String => "string_value",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TLit {
    Int(i128),
    Float(f64),
    Str(String),
    Char(char),
    Bool(bool),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TExpr {
    pub kind: TExprKind,
    pub ty: Ty,
    pub span: Span,
}

impl TExpr {
    pub fn new(kind: TExprKind, ty: Ty, span: Span) -> Self {
        Self { kind, ty, span }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TExprKind {
    Int(i128),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(String),
    CStr(String),
    Var(String),
    /// Reference to a closure's captured environment field.
    EnvField {
        index: usize,
        mutable: bool,
    },
    /// A named function coerced to a closure value.
    FnRef {
        func: String,
    },
    /// Anonymous/capturing closure value creation.
    ClosureLit {
        thunk: String,
        captures: Vec<TExpr>,
    },
    DerivedClone {
        value: Box<TExpr>,
    },
    DerivedDefault {
        ty: Ty,
    },
    DerivedEq {
        lhs: Box<TExpr>,
        rhs: Box<TExpr>,
        negate: bool,
    },
    Unary {
        op: UnOp,
        expr: Box<TExpr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<TExpr>,
        rhs: Box<TExpr>,
    },
    Call {
        func: String,
        args: Vec<TExpr>,
    },
    CallIndirect {
        callee: Box<TExpr>,
        args: Vec<TExpr>,
    },
    MakeDyn {
        value: Box<TExpr>,
        concrete: Ty,
        trait_path: String,
        /// Concrete method C names, one per vtable slot.
        methods: Vec<String>,
    },
    DynCall {
        object: Box<TExpr>,
        trait_path: String,
        method: usize,
        args: Vec<TExpr>,
    },
    StructLit {
        name: String,
        fields: Vec<(usize, TExpr)>,
    },
    EnumLit {
        enum_name: String,
        variant: usize,
        fields: Vec<TExpr>,
    },
    Field {
        base: Box<TExpr>,
        index: usize,
    },
    TupleField {
        base: Box<TExpr>,
        index: usize,
    },
    Index {
        base: Box<TExpr>,
        index: Box<TExpr>,
    },
    Ref {
        mutable: bool,
        expr: Box<TExpr>,
    },
    Deref(Box<TExpr>),
    Cast {
        expr: Box<TExpr>,
        from: Ty,
        to: Ty,
    },
    Tuple(Vec<TExpr>),
    ArrayLit(Vec<TExpr>),
    RepeatArray {
        value: Box<TExpr>,
        len: usize,
    },
    Format {
        pieces: Vec<FormatPiece>,
        args: Vec<TExpr>,
    },
    Print {
        pieces: Vec<FormatPiece>,
        args: Vec<TExpr>,
        newline: bool,
        stderr: bool,
    },
    VecNew {
        elem: Ty,
    },
    VecPush {
        vec: Box<TExpr>,
        value: Box<TExpr>,
        elem: Ty,
    },
    VecLen {
        vec: Box<TExpr>,
        elem: Ty,
    },
    VecIndex {
        vec: Box<TExpr>,
        index: Box<TExpr>,
        elem: Ty,
    },
    VecAsSlice {
        vec: Box<TExpr>,
        elem: Ty,
    },
    VecPop {
        vec: Box<TExpr>,
        elem: Ty,
    },
    VecGet {
        vec: Box<TExpr>,
        index: Box<TExpr>,
        elem: Ty,
    },
    VecFirst {
        vec: Box<TExpr>,
        elem: Ty,
    },
    VecLast {
        vec: Box<TExpr>,
        elem: Ty,
    },
    VecRemove {
        vec: Box<TExpr>,
        index: Box<TExpr>,
        elem: Ty,
    },
    VecInsert {
        vec: Box<TExpr>,
        index: Box<TExpr>,
        value: Box<TExpr>,
        elem: Ty,
    },
    VecTruncate {
        vec: Box<TExpr>,
        len: Box<TExpr>,
        elem: Ty,
    },
    VecReserve {
        vec: Box<TExpr>,
        additional: Box<TExpr>,
        elem: Ty,
    },
    HashMapNew {
        key: Ty,
        value: Ty,
    },
    HashMapInsert {
        map: Box<TExpr>,
        key: Box<TExpr>,
        value: Box<TExpr>,
        key_ty: Ty,
        value_ty: Ty,
    },
    HashMapGet {
        map: Box<TExpr>,
        key: Box<TExpr>,
        key_ty: Ty,
        value_ty: Ty,
    },
    HashMapContains {
        map: Box<TExpr>,
        key: Box<TExpr>,
        key_ty: Ty,
        value_ty: Ty,
    },
    HashMapLen {
        map: Box<TExpr>,
        key_ty: Ty,
        value_ty: Ty,
    },
    HashMapRemove {
        map: Box<TExpr>,
        key: Box<TExpr>,
        key_ty: Ty,
        value_ty: Ty,
    },
    HashMapClear {
        map: Box<TExpr>,
        key_ty: Ty,
        value_ty: Ty,
    },
    ArrayAsSlice {
        array: Box<TExpr>,
        elem: Ty,
        len: usize,
    },
    SliceLen {
        slice: Box<TExpr>,
    },
    StringFrom {
        value: Box<TExpr>,
    },
    StringLen {
        value: Box<TExpr>,
    },
    StringPushStr {
        string: Box<TExpr>,
        value: Box<TExpr>,
    },
    StringPushChar {
        string: Box<TExpr>,
        value: Box<TExpr>,
    },
    StringClear {
        string: Box<TExpr>,
    },
    MakeAny {
        value: Box<TExpr>,
    },
    Await {
        future: Box<TExpr>,
    },
    Unit,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum FormatPiece {
    Text(String),
    Arg { index: usize, debug: bool },
}
