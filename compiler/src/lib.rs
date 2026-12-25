//! The Iron compiler library: front end, checker, TIR and C backend.
//!
//! Binaries (`ironc`, `ironlint`) live in `src/main.rs` and `src/bin/`.

pub mod ast;
pub mod analyzer;
pub mod checker;
pub mod codegen;
pub mod diag;
pub mod driver;
pub mod formatter;
pub mod intel;
pub mod ir;
pub mod json;
pub mod lexer;
pub mod linter;
pub mod lsp;
pub mod module;
pub mod parser;
pub mod tir;
pub mod token;
pub mod types;
