//! Abstract syntax tree for the Iron language.

#![allow(dead_code)]

use crate::token::{Span, TokenKind};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

impl Ident {
    pub fn new(name: impl Into<String>, span: Span) -> Self {
        Self {
            name: name.into(),
            span,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Path {
    pub leading_colons: bool,
    pub segments: Vec<Ident>,
}

impl Path {
    pub fn display(&self) -> String {
        let mut s = String::new();
        if self.leading_colons {
            s.push_str("::");
        }
        s.push_str(
            &self
                .segments
                .iter()
                .map(|s| s.name.clone())
                .collect::<Vec<_>>()
                .join("::"),
        );
        s
    }

    pub fn last(&self) -> Option<&Ident> {
        self.segments.last()
    }
}

// ---------------------------------------------------------------------------
// Attributes and visibility
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Attr {
    pub name: Path,
    pub args: Vec<AttrArg>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum AttrArg {
    Str(String),
    Int(u128),
    Ident(String),
    Path(Path),
    KeyValue(String, Box<AttrArg>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Private,
    Pub,
    PubCrate,
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct TypeExpr {
    pub kind: TypeExprKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum TypeExprKind {
    Path { path: Path, args: Vec<GenericArg> },
    Ref {
        mutable: bool,
        lifetime: Option<String>,
        inner: Box<TypeExpr>,
    },
    RawPtr {
        mutable: bool,
        inner: Box<TypeExpr>,
    },
    Array {
        elem: Box<TypeExpr>,
        len: Option<Box<Expr>>,
    },
    Slice(Box<TypeExpr>),
    Tuple(Vec<TypeExpr>),
    FnPtr {
        params: Vec<TypeExpr>,
        ret: Box<TypeExpr>,
    },
    Dyn(Path),
    Infer,
    Never,
    Unit,
}

#[derive(Debug, Clone)]
pub enum GenericArg {
    Type(TypeExpr),
    Lifetime(String),
    Const(Expr),
}

// ---------------------------------------------------------------------------
// Expressions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    Int {
        value: u128,
        suffix: Option<String>,
    },
    Float {
        value: f64,
        suffix: Option<String>,
    },
    Str(String),
    CStr(String),
    Char(char),
    Bool(bool),
    Path(Path),
    Unary {
        op: UnOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Assign {
        op: Option<BinOp>,
        target: Box<Expr>,
        value: Box<Expr>,
    },
    Cast {
        expr: Box<Expr>,
        ty: TypeExpr,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    MethodCall {
        receiver: Box<Expr>,
        method: Ident,
        generic_args: Vec<GenericArg>,
        args: Vec<CallArg>,
    },
    Field {
        base: Box<Expr>,
        field: Ident,
    },
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    Ref {
        mutable: bool,
        expr: Box<Expr>,
    },
    Deref(Box<Expr>),
    If {
        cond: Box<Expr>,
        then_branch: Block,
        else_branch: Option<Box<Expr>>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    Block(Block),
    While {
        cond: Box<Expr>,
        body: Block,
    },
    Loop {
        body: Block,
    },
    For {
        pat: Pat,
        iter: Box<Expr>,
        body: Block,
    },
    Range {
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
        inclusive: bool,
    },
    StructLit {
        path: Path,
        fields: Vec<(Ident, Expr)>,
        rest: Option<Box<Expr>>,
    },
    Tuple(Vec<Expr>),
    Array(Vec<Expr>),
    RepeatArray {
        value: Box<Expr>,
        len: Box<Expr>,
    },
    MacroCall {
        path: Path,
        args: Vec<Expr>,
        delimiter: Delim,
        tokens: Vec<MacroTree>,
    },
    Closure {
        params: Vec<ClosureParam>,
        ret: Option<TypeExpr>,
        body: Box<Expr>,
    },
    Return(Option<Box<Expr>>),
    Break(Option<Box<Expr>>),
    Continue,
    Try(Box<Expr>),
    Await(Box<Expr>),
    UnsafeBlock(Block),
    Unit,
}

#[derive(Debug, Clone)]
pub struct CallArg {
    pub name: Option<Ident>,
    pub value: Expr,
}

#[derive(Debug, Clone)]
pub struct ClosureParam {
    pub pat: Pat,
    pub ty: Option<TypeExpr>,
}

#[derive(Debug, Clone)]
pub struct MatchArm {
    pub pats: Vec<Pat>,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delim {
    Paren,
    Bracket,
    Brace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    pub fn text(self) -> &'static str {
        use BinOp::*;
        match self {
            Add => "+",
            Sub => "-",
            Mul => "*",
            Div => "/",
            Rem => "%",
            Eq => "==",
            Ne => "!=",
            Lt => "<",
            Le => "<=",
            Gt => ">",
            Ge => ">=",
            And => "&&",
            Or => "||",
            BitAnd => "&",
            BitOr => "|",
            BitXor => "^",
            Shl => "<<",
            Shr => ">>",
        }
    }
}

// ---------------------------------------------------------------------------
// Patterns
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Pat {
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum PatKind {
    Wild,
    Binding {
        name: Ident,
        mutable: bool,
    },
    Literal(Lit),
    Path(Path),
    TupleStruct {
        path: Path,
        items: Vec<Pat>,
    },
    Tuple(Vec<Pat>),
    Struct {
        path: Path,
        fields: Vec<(Ident, Option<Pat>)>,
        rest: bool,
    },
    Range {
        start: Option<Box<Pat>>,
        end: Option<Box<Pat>>,
        inclusive: bool,
    },
    Or(Vec<Pat>),
}

#[derive(Debug, Clone)]
pub enum Lit {
    Int(u128, Option<String>),
    Float(f64, Option<String>),
    Str(String),
    Char(char),
    Bool(bool),
}

// ---------------------------------------------------------------------------
// Statements and blocks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

impl Block {
    /// The value of the block: its trailing expression without a semicolon.
    pub fn tail(&self) -> Option<&Expr> {
        match self.stmts.last() {
            Some(Stmt::Expr { expr, semi: false }) => Some(expr),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let {
        attrs: Vec<Attr>,
        pat: Pat,
        ty: Option<TypeExpr>,
        init: Option<Expr>,
        span: Span,
    },
    Expr {
        expr: Expr,
        semi: bool,
    },
    /// A deferred action executed at enclosing function/closure exit in LIFO
    /// order.
    Defer {
        body: Block,
        span: Span,
    },
    Item(Item),
}

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Item {
    pub kind: ItemKind,
    pub attrs: Vec<Attr>,
    pub vis: Visibility,
    pub span: Span,
}

impl Item {
    pub fn name(&self) -> Option<&Ident> {
        match &self.kind {
            ItemKind::Fn(f) => Some(&f.name),
            ItemKind::Struct(s) => Some(&s.name),
            ItemKind::Enum(e) => Some(&e.name),
            ItemKind::Trait(t) => Some(&t.name),
            ItemKind::Mod(m) => Some(&m.name),
            ItemKind::Const(c) => Some(&c.name),
            ItemKind::TypeAlias(t) => Some(&t.name),
            ItemKind::Class(c) => Some(&c.name),
            ItemKind::Macro(m) => Some(&m.name),
            ItemKind::MacroRules(m) => Some(&m.name),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ItemKind {
    Fn(FnDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Impl(ImplBlock),
    Trait(TraitDecl),
    Mod(ModDecl),
    Use(UseDecl),
    Const(ConstDecl),
    TypeAlias(TypeAliasDecl),
    ExternBlock(ExternBlock),
    Class(ClassDecl),
    Macro(MacroDecl),
    MacroRules(MacroRulesDecl),
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub name: Ident,
    pub generics: Generics,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Option<Block>,
    /// `Some("C")` for functions declared with `extern "C"`.
    pub abi: Option<String>,
    /// `true` for C variadic declarations (`extern "C" { fn f(x: i32, ...); }`).
    pub variadic: bool,
    /// `async fn` returns a `Future` and may use `.await`.
    pub is_async: bool,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    pub default: Option<Expr>,
    pub receiver: Option<Receiver>,
    /// Explicit lifetime on `&'a self` / `&'a mut self`, if any.
    pub receiver_lifetime: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Receiver {
    Value,
    Ref,
    RefMut,
}

#[derive(Debug, Clone, Default)]
pub struct Generics {
    pub lifetimes: Vec<Ident>,
    pub params: Vec<GenericParam>,
    pub where_clause: Vec<WherePredicate>,
}

impl Generics {
    pub fn is_empty(&self) -> bool {
        self.params.is_empty()
    }

    pub fn find(&self, name: &str) -> Option<&GenericParam> {
        self.params.iter().find(|p| p.name.name == name)
    }
}

#[derive(Debug, Clone)]
pub struct GenericParam {
    pub name: Ident,
    pub bounds: Vec<Path>,
    pub default: Option<TypeExpr>,
}

#[derive(Debug, Clone)]
pub struct WherePredicate {
    pub ty: TypeExpr,
    pub bounds: Vec<Path>,
}

#[derive(Debug, Clone)]
pub struct StructDecl {
    pub name: Ident,
    pub generics: Generics,
    pub fields: FieldList,
}

#[derive(Debug, Clone)]
pub enum FieldList {
    Named(Vec<FieldDecl>),
    Tuple(Vec<FieldDecl>),
    Unit,
}

#[derive(Debug, Clone)]
pub struct FieldDecl {
    pub name: Option<Ident>,
    pub ty: TypeExpr,
    pub vis: Visibility,
}

#[derive(Debug, Clone)]
pub struct EnumDecl {
    pub name: Ident,
    pub generics: Generics,
    pub variants: Vec<VariantDecl>,
}

#[derive(Debug, Clone)]
pub struct VariantDecl {
    pub name: Ident,
    pub fields: FieldList,
    pub discriminant: Option<Expr>,
}

#[derive(Debug, Clone)]
pub struct ImplBlock {
    pub generics: Generics,
    pub trait_path: Option<Path>,
    pub self_ty: TypeExpr,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone)]
pub struct TraitDecl {
    pub name: Ident,
    pub generics: Generics,
    pub supertraits: Vec<Path>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone)]
pub struct ModDecl {
    pub name: Ident,
    pub items: Option<Vec<Item>>,
}

#[derive(Debug, Clone)]
pub struct UseDecl {
    pub tree: UseTree,
}

#[derive(Debug, Clone)]
pub struct UseTree {
    pub kind: UseTreeKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum UseTreeKind {
    Path(Path),
    Alias { path: Path, alias: Ident },
    Glob(Path),
    Group { prefix: Path, items: Vec<UseTree> },
}

#[derive(Debug, Clone)]
pub struct ConstDecl {
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    pub value: Expr,
}

#[derive(Debug, Clone)]
pub struct TypeAliasDecl {
    pub name: Ident,
    pub generics: Generics,
    pub ty: TypeExpr,
}

#[derive(Debug, Clone)]
pub struct ExternBlock {
    pub abi: String,
    pub items: Vec<ExternItem>,
}

/// A user-defined expression macro:
/// `macro name(a, b) { body }`. Each parameter is an identifier that is
/// substituted with the corresponding argument expression at the call site
/// `name!(arg_a, arg_b)`.
#[derive(Debug, Clone)]
pub struct MacroDecl {
    pub name: Ident,
    pub params: Vec<Ident>,
    pub body: Block,
}

/// A raw token tree used by `macro_rules!`-style macros.
#[derive(Debug, Clone)]
pub enum MacroTree {
    Token(TokenKind, Span),
    Group(Delim, Vec<MacroTree>, Span),
}

#[derive(Debug, Clone)]
pub struct MacroRule {
    pub pattern: MacroTree,
    pub template: MacroTree,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct MacroRulesDecl {
    pub name: Ident,
    pub rules: Vec<MacroRule>,
}

/// A Python-inspired class: fields plus methods in one declaration. It is
/// lowered to a struct and an extend block.
#[derive(Debug, Clone)]
pub struct ClassDecl {
    pub name: Ident,
    pub generics: Generics,
    pub fields: Vec<FieldDecl>,
    pub methods: Vec<Item>,
}

#[derive(Debug, Clone)]
pub enum ExternItem {
    Fn(FnDecl),
    Static {
        name: Ident,
        ty: TypeExpr,
        mutable: bool,
    },
}
