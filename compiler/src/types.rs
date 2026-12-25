//! Semantic types shared by the checker and the code generator.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum IntTy {
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    Usize,
    Isize,
}

impl IntTy {
    pub fn from_suffix(suffix: &str) -> Option<IntTy> {
        Some(match suffix {
            "i8" => IntTy::I8,
            "i16" => IntTy::I16,
            "i32" => IntTy::I32,
            "i64" => IntTy::I64,
            "i128" => IntTy::I128,
            "u8" => IntTy::U8,
            "u16" => IntTy::U16,
            "u32" => IntTy::U32,
            "u64" => IntTy::U64,
            "u128" => IntTy::U128,
            "usize" => IntTy::Usize,
            "isize" => IntTy::Isize,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            IntTy::I8 => "i8",
            IntTy::I16 => "i16",
            IntTy::I32 => "i32",
            IntTy::I64 => "i64",
            IntTy::I128 => "i128",
            IntTy::U8 => "u8",
            IntTy::U16 => "u16",
            IntTy::U32 => "u32",
            IntTy::U64 => "u64",
            IntTy::U128 => "u128",
            IntTy::Usize => "usize",
            IntTy::Isize => "isize",
        }
    }

    pub fn is_signed(self) -> bool {
        matches!(
            self,
            IntTy::I8 | IntTy::I16 | IntTy::I32 | IntTy::I64 | IntTy::I128 | IntTy::Isize
        )
    }

    pub fn bit_width(self) -> u32 {
        match self {
            IntTy::I8 | IntTy::U8 => 8,
            IntTy::I16 | IntTy::U16 => 16,
            IntTy::I32 | IntTy::U32 => 32,
            IntTy::I64 | IntTy::U64 => 64,
            IntTy::I128 | IntTy::U128 => 128,
            IntTy::Usize | IntTy::Isize => (std::mem::size_of::<usize>() * 8) as u32,
        }
    }

    /// Rank used for implicit integer literal / arithmetic coercion.
    pub fn rank(self) -> u8 {
        match self {
            IntTy::I8 | IntTy::U8 => 1,
            IntTy::I16 | IntTy::U16 => 2,
            IntTy::I32 | IntTy::U32 => 3,
            IntTy::I64 | IntTy::U64 => 4,
            IntTy::Isize | IntTy::Usize => 5,
            IntTy::I128 | IntTy::U128 => 6,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum FloatTy {
    F32,
    F64,
}

impl FloatTy {
    pub fn from_suffix(suffix: &str) -> Option<FloatTy> {
        match suffix {
            "f32" => Some(FloatTy::F32),
            "f64" => Some(FloatTy::F64),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            FloatTy::F32 => "f32",
            FloatTy::F64 => "f64",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Ty {
    Unit,
    Never,
    Bool,
    Char,
    Str,
    String,
    Any,
    Int(IntTy),
    Float(FloatTy),
    /// A struct or enum, identified by its base path and (monomorphic)
    /// generic arguments, e.g. `models::user::User` or `Pair<i32, String>`.
    Adt {
        base: String,
        args: Vec<Ty>,
    },
    Vec(Box<Ty>),
    HashMap(Box<Ty>, Box<Ty>),
    Array(Box<Ty>, usize),
    Slice(Box<Ty>),
    Tuple(Vec<Ty>),
    Ref(bool, Box<Ty>),
    RawPtr(bool, Box<Ty>),
    FnPtr(Vec<Ty>, Box<Ty>),
    /// A trait object: a data pointer plus a vtable pointer.
    Dyn(String),
    /// A generic parameter before monomorphization.
    Param(String),
    Error,
}

impl Default for Ty {
    fn default() -> Self {
        Ty::Unit
    }
}

impl Ty {
    pub fn i32() -> Ty {
        Ty::Int(IntTy::I32)
    }

    pub fn usize() -> Ty {
        Ty::Int(IntTy::Usize)
    }

    pub fn str_ref() -> Ty {
        Ty::Ref(false, Box::new(Ty::Str))
    }

    pub fn adt(base: impl Into<String>, args: Vec<Ty>) -> Ty {
        Ty::Adt {
            base: base.into(),
            args,
        }
    }

    /// Canonical key for an ADT instance, used to key type definitions.
    pub fn adt_key(base: &str, args: &[Ty]) -> String {
        if args.is_empty() {
            base.to_string()
        } else {
            format!(
                "{}<{}>",
                base,
                args.iter()
                    .map(|t| t.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }

    pub fn adt_key_of(&self) -> Option<String> {
        match self {
            Ty::Adt { base, args } => Some(Ty::adt_key(base, args)),
            _ => None,
        }
    }

    pub fn is_integer(&self) -> bool {
        matches!(self, Ty::Int(_))
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Ty::Float(_))
    }

    pub fn is_numeric(&self) -> bool {
        self.is_integer() || self.is_float()
    }

    pub fn is_bool(&self) -> bool {
        matches!(self, Ty::Bool)
    }

    pub fn is_unit(&self) -> bool {
        matches!(self, Ty::Unit)
    }

    pub fn is_never(&self) -> bool {
        matches!(self, Ty::Never)
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }

    pub fn is_ref(&self) -> bool {
        matches!(self, Ty::Ref(..))
    }

    pub fn is_param(&self) -> bool {
        matches!(self, Ty::Param(_))
    }

    /// Whether values of this type are trivially copyable. Named aggregates
    /// are resolved by the checker, which knows their fields.
    pub fn is_copy(&self) -> bool {
        match self {
            Ty::Unit
            | Ty::Never
            | Ty::Bool
            | Ty::Char
            | Ty::Str
            | Ty::Any
            | Ty::Int(_)
            | Ty::Float(_)
            | Ty::Ref(..)
            | Ty::RawPtr(..)
            | Ty::FnPtr(..)
            | Ty::Slice(_)
            | Ty::Dyn(_) => true,
            Ty::Tuple(items) => items.iter().all(|t| t.is_copy()),
            _ => false,
        }
    }

    pub fn contains_param(&self) -> bool {
        match self {
            Ty::Param(_) => true,
            Ty::Vec(inner) => inner.contains_param(),
            Ty::HashMap(k, v) => k.contains_param() || v.contains_param(),
            Ty::Array(inner, _) => inner.contains_param(),
            Ty::Slice(inner) => inner.contains_param(),
            Ty::Adt { args, .. } => args.iter().any(|t| t.contains_param()),
            Ty::Ref(_, inner) | Ty::RawPtr(_, inner) => inner.contains_param(),
            Ty::Tuple(items) => items.iter().any(|t| t.contains_param()),
            Ty::FnPtr(params, ret) => {
                params.iter().any(|t| t.contains_param()) || ret.contains_param()
            }
            _ => false,
        }
    }

    /// Structural substitution for generic parameters.
    pub fn substitute(&self, map: &std::collections::HashMap<String, Ty>) -> Ty {
        match self {
            Ty::Param(name) => map.get(name).cloned().unwrap_or_else(|| self.clone()),
            Ty::Vec(inner) => Ty::Vec(Box::new(inner.substitute(map))),
            Ty::HashMap(k, v) => Ty::HashMap(
                Box::new(k.substitute(map)),
                Box::new(v.substitute(map)),
            ),
            Ty::Array(inner, len) => Ty::Array(Box::new(inner.substitute(map)), *len),
            Ty::Slice(inner) => Ty::Slice(Box::new(inner.substitute(map))),
            Ty::Adt { base, args } => Ty::Adt {
                base: base.clone(),
                args: args.iter().map(|t| t.substitute(map)).collect(),
            },
            Ty::Tuple(items) => Ty::Tuple(items.iter().map(|t| t.substitute(map)).collect()),
            Ty::Ref(m, inner) => Ty::Ref(*m, Box::new(inner.substitute(map))),
            Ty::RawPtr(m, inner) => Ty::RawPtr(*m, Box::new(inner.substitute(map))),
            Ty::FnPtr(params, ret) => Ty::FnPtr(
                params.iter().map(|t| t.substitute(map)).collect(),
                Box::new(ret.substitute(map)),
            ),
            Ty::Dyn(_) => self.clone(),
            _ => self.clone(),
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Unit => write!(f, "()"),
            Ty::Never => write!(f, "!"),
            Ty::Bool => write!(f, "bool"),
            Ty::Char => write!(f, "char"),
            Ty::Str => write!(f, "str"),
            Ty::String => write!(f, "String"),
            Ty::Any => write!(f, "any"),
            Ty::Int(i) => write!(f, "{}", i.name()),
            Ty::Float(x) => write!(f, "{}", x.name()),
            Ty::Adt { base, args } => {
                if args.is_empty() {
                    write!(f, "{}", base)
                } else {
                    write!(f, "{}<", base)?;
                    for (i, t) in args.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{}", t)?;
                    }
                    write!(f, ">")
                }
            }
            Ty::Vec(t) => write!(f, "Vec<{}>", t),
            Ty::HashMap(k, v) => write!(f, "HashMap<{}, {}>", k, v),
            Ty::Array(t, n) => write!(f, "[{}; {}]", t, n),
            Ty::Slice(t) => write!(f, "[{}]", t),
            Ty::Tuple(items) => {
                write!(f, "(")?;
                for (i, t) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", t)?;
                }
                write!(f, ")")
            }
            Ty::Ref(m, t) => write!(f, "&{}{}", if *m { "mut " } else { "" }, t),
            Ty::RawPtr(m, t) => write!(f, "*{} {}", if *m { "mut" } else { "const" }, t),
            Ty::FnPtr(params, ret) => {
                write!(f, "fn(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", p)?;
                }
                write!(f, ") -> {}", ret)
            }
            Ty::Dyn(trait_path) => write!(f, "dyn {}", trait_path),
            Ty::Param(name) => write!(f, "{}", name),
            Ty::Error => write!(f, "<error>"),
        }
    }
}
