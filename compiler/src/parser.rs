//! Recursive-descent parser for Iron.

use crate::ast::*;
use crate::diag::{Diagnostic, Result};
use crate::lexer::Lexer;
use crate::token::{Span, Token, TokenKind};

/// Lex and parse a complete source file.
pub fn parse_source(src: &str) -> Result<Vec<Item>> {
    let tokens = Lexer::new(src).tokenize()?;
    Parser::new(tokens).parse_file()
}

/// Parse a token stream produced by macro expansion as a single expression.
pub fn parse_expr_tokens(tokens: Vec<Token>) -> Result<Expr> {
    let mut parser = Parser::new(tokens);
    let expr = parser.parse_expr()?;
    if !parser.at_eof() {
        return parser.error(format!(
            "unexpected token after macro expansion: {}",
            parser.peek().describe()
        ));
    }
    Ok(expr)
}

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    no_struct_lit: bool,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            no_struct_lit: false,
        }
    }

    pub fn parse_file(mut self) -> Result<Vec<Item>> {
        let mut items = Vec::new();
        while !self.at_eof() {
            items.push(self.parse_item()?);
        }
        Ok(items)
    }

    // -----------------------------------------------------------------
    // Token helpers
    // -----------------------------------------------------------------

    fn peek(&self) -> &TokenKind {
        &self.tokens[self.pos.min(self.tokens.len() - 1)].kind
    }

    fn peek_at(&self, n: usize) -> &TokenKind {
        &self.tokens[(self.pos + n).min(self.tokens.len() - 1)].kind
    }

    fn peek_span(&self) -> Span {
        self.tokens[self.pos.min(self.tokens.len() - 1)].span
    }

    fn bump(&mut self) -> Token {
        let token = self.tokens[self.pos.min(self.tokens.len() - 1)].clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        token
    }

    fn at(&self, kind: &TokenKind) -> bool {
        self.peek() == kind
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek(), TokenKind::Eof)
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind) -> Result<Token> {
        if self.at(kind) {
            Ok(self.bump())
        } else {
            self.error(format!(
                "expected {}, found {}",
                kind.describe(),
                self.peek().describe()
            ))
        }
    }

    fn error<T>(&self, message: impl Into<String>) -> Result<T> {
        Err(Diagnostic::error(message, self.peek_span()))
    }

    fn expect_ident(&mut self) -> Result<Ident> {
        match self.peek().clone() {
            TokenKind::Ident(name) => {
                let token = self.bump();
                Ok(Ident::new(name, token.span))
            }
            other => self.error(format!("expected identifier, found {}", other.describe())),
        }
    }

    fn path_segment(&mut self) -> Result<Ident> {
        match self.peek().clone() {
            TokenKind::Ident(name) => {
                let token = self.bump();
                Ok(Ident::new(name, token.span))
            }
            TokenKind::KwSelf => {
                let token = self.bump();
                Ok(Ident::new("self", token.span))
            }
            TokenKind::KwSelfTy => {
                let token = self.bump();
                Ok(Ident::new("Self", token.span))
            }
            TokenKind::KwSuper => {
                let token = self.bump();
                Ok(Ident::new("super", token.span))
            }
            TokenKind::KwCrate => {
                let token = self.bump();
                Ok(Ident::new("crate", token.span))
            }
            TokenKind::KwAsync => {
                let token = self.bump();
                Ok(Ident::new("async", token.span))
            }
            TokenKind::KwImpl => {
                let token = self.bump();
                Ok(Ident::new("impl", token.span))
            }
            other => self.error(format!("expected path segment, found {}", other.describe())),
        }
    }

    /// Parse a path. Stops before `::{`, `::*` and `::<` so callers can
    /// handle use-groups, globs and turbofish.
    fn parse_path(&mut self) -> Result<Path> {
        let leading_colons = self.eat(&TokenKind::ColonColon);
        let mut segments = vec![self.path_segment()?];
        while self.at(&TokenKind::ColonColon) {
            if matches!(
                self.peek_at(1),
                TokenKind::LBrace | TokenKind::Star | TokenKind::Lt
            ) {
                break;
            }
            self.bump();
            segments.push(self.path_segment()?);
        }
        Ok(Path {
            leading_colons,
            segments,
        })
    }

    /// Consume a `>` that may be half of a `>>` token in nested generics.
    fn eat_gt(&mut self) -> bool {
        match self.peek().clone() {
            TokenKind::Gt => {
                self.bump();
                true
            }
            TokenKind::Shr => {
                let token = self.tokens[self.pos].clone();
                let mut second = token.clone();
                second.kind = TokenKind::Gt;
                second.span.start = token.span.start + 1;
                second.span.col = token.span.col + 1;
                self.tokens[self.pos].kind = TokenKind::Gt;
                self.tokens[self.pos].span.end = token.span.start + 1;
                self.tokens.insert(self.pos + 1, second);
                self.bump();
                true
            }
            _ => false,
        }
    }

    fn expect_gt(&mut self) -> Result<()> {
        if self.eat_gt() {
            Ok(())
        } else {
            self.error(format!("expected `>`, found {}", self.peek().describe()))
        }
    }

    // -----------------------------------------------------------------
    // Attributes and visibility
    // -----------------------------------------------------------------

    fn parse_attrs(&mut self) -> Result<Vec<Attr>> {
        let mut attrs = Vec::new();
        if self.at(&TokenKind::Hash) {
            return self.error("attributes now use `@`, for example `@test` instead of `#[test]`");
        }
        while self.at(&TokenKind::At) {
            let start = self.peek_span();
            self.bump();
            let name = self.parse_path()?;
            let mut args = Vec::new();
            if self.eat(&TokenKind::LParen) {
                while !self.at(&TokenKind::RParen) && !self.at_eof() {
                    args.push(self.parse_attr_arg()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen)?;
            }
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            attrs.push(Attr {
                name,
                args,
                span: start.join(end),
            });
        }
        Ok(attrs)
    }

    fn parse_attr_arg(&mut self) -> Result<AttrArg> {
        match self.peek().clone() {
            TokenKind::Str(value) => {
                self.bump();
                Ok(AttrArg::Str(value))
            }
            TokenKind::Int { value, .. } => {
                self.bump();
                Ok(AttrArg::Int(value))
            }
            TokenKind::Ident(name) => {
                self.bump();
                if self.eat(&TokenKind::Eq) {
                    let value = self.parse_attr_arg()?;
                    Ok(AttrArg::KeyValue(name, Box::new(value)))
                } else {
                    Ok(AttrArg::Ident(name))
                }
            }
            _ if self.path_starts() => {
                let path = self.parse_path()?;
                Ok(AttrArg::Path(path))
            }
            other => self.error(format!("unsupported attribute argument {}", other.describe())),
        }
    }

    fn parse_visibility(&mut self) -> Visibility {
        if self.eat(&TokenKind::KwPub) {
            if self.eat(&TokenKind::LParen) {
                let mut depth = 1;
                let mut is_crate = false;
                while depth > 0 && !self.at_eof() {
                    if self.at(&TokenKind::KwCrate) {
                        is_crate = true;
                    }
                    if self.eat(&TokenKind::LParen) {
                        depth += 1;
                    } else if self.eat(&TokenKind::RParen) {
                        depth -= 1;
                    } else {
                        self.bump();
                    }
                }
                if is_crate {
                    Visibility::PubCrate
                } else {
                    Visibility::Pub
                }
            } else {
                Visibility::Pub
            }
        } else {
            Visibility::Private
        }
    }

    // -----------------------------------------------------------------
    // Items
    // -----------------------------------------------------------------

    fn parse_item(&mut self) -> Result<Item> {
        let attrs = self.parse_attrs()?;
        let vis = self.parse_visibility();
        let start = self.peek_span();
        let kind = match self.peek().clone() {
            TokenKind::KwFn => {
                self.bump();
                ItemKind::Fn(self.parse_fn_rest()?)
            }
            TokenKind::KwStruct => {
                self.bump();
                ItemKind::Struct(self.parse_struct()?)
            }
            TokenKind::KwEnum => {
                self.bump();
                ItemKind::Enum(self.parse_enum()?)
            }
            TokenKind::KwExtend => {
                self.bump();
                ItemKind::Impl(self.parse_extend()?)
            }
            TokenKind::KwImpl => {
                return self.error(
                    "`impl` was replaced by `extend`; use `extend Type` or `extend Type with Trait`",
                )
            }
            TokenKind::KwTrait => {
                self.bump();
                ItemKind::Trait(self.parse_trait()?)
            }
            TokenKind::KwMod => {
                self.bump();
                ItemKind::Mod(self.parse_mod()?)
            }
            TokenKind::KwUse => {
                self.bump();
                ItemKind::Use(self.parse_use()?)
            }
            TokenKind::KwConst => {
                self.bump();
                ItemKind::Const(self.parse_const()?)
            }
            TokenKind::KwType => {
                self.bump();
                ItemKind::TypeAlias(self.parse_type_alias()?)
            }
            TokenKind::KwAsync => {
                self.bump();
                self.expect(&TokenKind::KwFn)?;
                let mut decl = self.parse_fn_rest()?;
                decl.is_async = true;
                ItemKind::Fn(decl)
            }
            TokenKind::KwUnsafe => {
                self.bump();
                self.expect(&TokenKind::KwFn)?;
                ItemKind::Fn(self.parse_fn_rest()?)
            }
            TokenKind::KwComptime => {
                self.bump();
                self.expect(&TokenKind::KwFn)?;
                ItemKind::Fn(self.parse_fn_rest()?)
            }
            TokenKind::KwExtern => {
                self.bump();
                let abi = if let TokenKind::Str(abi) = self.peek().clone() {
                    self.bump();
                    abi
                } else {
                    "C".to_string()
                };
                if matches!(self.peek(), TokenKind::KwFn) {
                    // `extern "C" fn name(...) { ... }`: an exported function
                    // definition with C linkage.
                    self.bump();
                    let mut decl = self.parse_fn_rest()?;
                    decl.abi = Some(abi);
                    ItemKind::Fn(decl)
                } else {
                    ItemKind::ExternBlock(self.parse_extern_block(abi)?)
                }
            }
            TokenKind::KwClass => {
                self.bump();
                ItemKind::Class(self.parse_class()?)
            }
            TokenKind::KwMacro => {
                self.bump();
                ItemKind::Macro(self.parse_macro_decl()?)
            }
            TokenKind::KwMacroRules => {
                self.bump();
                ItemKind::MacroRules(self.parse_macro_rules_decl()?)
            }
            other => {
                return self.error(format!("expected item, found {}", other.describe()));
            }
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        Ok(Item {
            kind,
            attrs,
            vis,
            span: start.join(end),
        })
    }

    fn parse_fn_rest(&mut self) -> Result<FnDecl> {
        let name = self.expect_ident()?;
        let mut generics = self.parse_generics()?;
        self.expect(&TokenKind::LParen)?;
        let (params, variadic) = self.parse_params()?;
        let ret = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let where_clause = self.parse_where_clause()?;
        generics.where_clause.extend(where_clause);
        let body = if self.eat(&TokenKind::Semi) {
            None
        } else {
            Some(self.parse_block()?)
        };
        Ok(FnDecl {
            name,
            generics,
            params,
            ret,
            body,
            abi: None,
            variadic,
            is_async: false,
        })
    }

    fn parse_macro_decl(&mut self) -> Result<MacroDecl> {
        let name = self.expect_ident()?;
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at_eof() {
            params.push(self.expect_ident()?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        let body = self.parse_block()?;
        Ok(MacroDecl {
            name,
            params,
            body,
        })
    }

    fn parse_macro_rules_decl(&mut self) -> Result<MacroRulesDecl> {
        self.expect(&TokenKind::Bang)?;
        let name = self.expect_ident()?;
        self.expect(&TokenKind::LBrace)?;
        let mut rules = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let start = self.peek_span();
            let pattern = self.parse_macro_tree()?;
            self.expect(&TokenKind::FatArrow)?;
            let template = self.parse_macro_tree()?;
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            let _ = self.eat(&TokenKind::Semi) || self.eat(&TokenKind::Comma);
            rules.push(MacroRule {
                pattern,
                template,
                span: start.join(end),
            });
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(MacroRulesDecl { name, rules })
    }

    fn parse_macro_tree(&mut self) -> Result<MacroTree> {
        let token = self.tokens[self.pos.min(self.tokens.len() - 1)].clone();
        let close = match token.kind {
            TokenKind::LParen => Some((Delim::Paren, TokenKind::RParen)),
            TokenKind::LBracket => Some((Delim::Bracket, TokenKind::RBracket)),
            TokenKind::LBrace => Some((Delim::Brace, TokenKind::RBrace)),
            TokenKind::Eof => {
                return self.error("unexpected end of file in macro token tree");
            }
            _ => None,
        };
        if let Some((delim, close_kind)) = close {
            let start = self.bump().span;
            let mut children = Vec::new();
            while !self.at(&close_kind) && !self.at_eof() {
                children.push(self.parse_macro_tree()?);
            }
            let end = self.expect(&close_kind)?.span;
            Ok(MacroTree::Group(delim, children, start.join(end)))
        } else {
            let t = self.bump();
            Ok(MacroTree::Token(t.kind, t.span))
        }
    }

    fn parse_params(&mut self) -> Result<(Vec<Param>, bool)> {
        let mut params = Vec::new();
        let mut variadic = false;
        while !self.at(&TokenKind::RParen) && !self.at_eof() {
            if self.eat(&TokenKind::Ellipsis) {
                variadic = true;
                break;
            }
            if let Some((receiver, lifetime)) = self.parse_receiver()? {
                let span = self.peek_span();
                params.push(Param {
                    name: Ident::new("self", span),
                    ty: None,
                    default: None,
                    receiver: Some(receiver),
                    receiver_lifetime: lifetime,
                });
            } else {
                let _mutable = self.eat(&TokenKind::KwMut);
                let name = self.expect_ident()?;
                let ty = if self.eat(&TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                let default = if self.eat(&TokenKind::Eq) {
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                params.push(Param {
                    name,
                    ty,
                    default,
                    receiver: None,
                    receiver_lifetime: None,
                });
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        Ok((params, variadic))
    }

    /// Detect `self`, `mut self`, `&self`, `&mut self`, `&'a self`.
    fn parse_receiver(&mut self) -> Result<Option<(Receiver, Option<String>)>> {
        let lookahead_self = |p: &Parser, offset: usize| {
            let mut i = offset;
            if matches!(p.peek_at(i), TokenKind::KwMut) {
                i += 1;
            }
            if matches!(p.peek_at(i), TokenKind::Lifetime(_)) {
                i += 1;
            }
            matches!(p.peek_at(i), TokenKind::KwSelf)
        };
        if self.at(&TokenKind::KwSelf) {
            self.bump();
            return Ok(Some((Receiver::Value, None)));
        }
        if self.at(&TokenKind::KwMut) && matches!(self.peek_at(1), TokenKind::KwSelf) {
            self.bump();
            self.bump();
            return Ok(Some((Receiver::Value, None)));
        }
        if self.at(&TokenKind::Amp) && lookahead_self(self, 1) {
            self.bump();
            let mutable = self.eat(&TokenKind::KwMut);
            let lifetime = if let TokenKind::Lifetime(name) = self.peek().clone() {
                self.bump();
                Some(name)
            } else {
                None
            };
            self.expect(&TokenKind::KwSelf)?;
            return Ok(Some((
                if mutable {
                    Receiver::RefMut
                } else {
                    Receiver::Ref
                },
                lifetime,
            )));
        }
        Ok(None)
    }

    fn parse_generics(&mut self) -> Result<Generics> {
        let mut generics = Generics::default();
        if !self.eat(&TokenKind::Lt) {
            return Ok(generics);
        }
        while !self.at(&TokenKind::Gt) && !self.at_eof() {
            if let TokenKind::Lifetime(name) = self.peek().clone() {
                let span = self.peek_span();
                self.bump();
                generics.lifetimes.push(Ident::new(name, span));
                if self.eat(&TokenKind::Colon) {
                    while self.path_starts() {
                        let _ = self.parse_path()?;
                        if !self.eat(&TokenKind::Plus) {
                            break;
                        }
                    }
                }
            } else {
                let name = self.expect_ident()?;
                let mut bounds = Vec::new();
                if self.eat(&TokenKind::Colon) {
                    bounds.push(self.parse_path()?);
                    while self.eat(&TokenKind::Plus) {
                        bounds.push(self.parse_path()?);
                    }
                }
                let default = if self.eat(&TokenKind::Eq) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                generics.params.push(GenericParam {
                    name,
                    bounds,
                    default,
                });
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect_gt()?;
        Ok(generics)
    }

    fn parse_where_clause(&mut self) -> Result<Vec<WherePredicate>> {
        let mut predicates = Vec::new();
        if !self.eat(&TokenKind::KwWhere) {
            return Ok(predicates);
        }
        loop {
            let ty = self.parse_type()?;
            let mut bounds = Vec::new();
            if self.eat(&TokenKind::Colon) {
                bounds.push(self.parse_path()?);
                while self.eat(&TokenKind::Plus) {
                    bounds.push(self.parse_path()?);
                }
            }
            predicates.push(WherePredicate { ty, bounds });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
            if self.at(&TokenKind::LBrace) || self.at(&TokenKind::Semi) {
                break;
            }
        }
        Ok(predicates)
    }

    fn parse_struct(&mut self) -> Result<StructDecl> {
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;
        let where_clause = self.parse_where_clause()?;
        let _ = where_clause;
        let fields = self.parse_field_list()?;
        Ok(StructDecl {
            name,
            generics,
            fields,
        })
    }

    fn parse_field_list(&mut self) -> Result<FieldList> {
        if self.eat(&TokenKind::LBrace) {
            let mut fields = Vec::new();
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                let _attrs = self.parse_attrs()?;
                let vis = self.parse_visibility();
                let name = self.expect_ident()?;
                self.expect(&TokenKind::Colon)?;
                let ty = self.parse_type()?;
                fields.push(FieldDecl {
                    name: Some(name),
                    ty,
                    vis,
                });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace)?;
            Ok(FieldList::Named(fields))
        } else if self.eat(&TokenKind::LParen) {
            let mut fields = Vec::new();
            while !self.at(&TokenKind::RParen) && !self.at_eof() {
                let _attrs = self.parse_attrs()?;
                let vis = self.parse_visibility();
                let ty = self.parse_type()?;
                fields.push(FieldDecl {
                    name: None,
                    ty,
                    vis,
                });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen)?;
            self.expect(&TokenKind::Semi)?;
            Ok(FieldList::Tuple(fields))
        } else {
            self.expect(&TokenKind::Semi)?;
            Ok(FieldList::Unit)
        }
    }

    fn parse_enum(&mut self) -> Result<EnumDecl> {
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;
        let _where_clause = self.parse_where_clause()?;
        self.expect(&TokenKind::LBrace)?;
        let mut variants = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let _attrs = self.parse_attrs()?;
            let name = self.expect_ident()?;
            let fields = match self.peek() {
                TokenKind::LParen => {
                    self.bump();
                    let mut fields = Vec::new();
                    while !self.at(&TokenKind::RParen) && !self.at_eof() {
                        let ty = self.parse_type()?;
                        fields.push(FieldDecl {
                            name: None,
                            ty,
                            vis: Visibility::Private,
                        });
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RParen)?;
                    FieldList::Tuple(fields)
                }
                TokenKind::LBrace => {
                    let FieldList::Named(fields) = self.parse_field_list()? else {
                        unreachable!()
                    };
                    FieldList::Named(fields)
                }
                _ => FieldList::Unit,
            };
            let discriminant = if self.eat(&TokenKind::Eq) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            variants.push(VariantDecl {
                name,
                fields,
                discriminant,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(EnumDecl {
            name,
            generics,
            variants,
        })
    }

    fn parse_extend(&mut self) -> Result<ImplBlock> {
        let generics = self.parse_generics()?;
        let self_ty = self.parse_type()?;
        let trait_path = if self.eat(&TokenKind::KwWith) {
            Some(self.parse_path()?)
        } else {
            None
        };
        let _where_clause = self.parse_where_clause()?;
        self.expect(&TokenKind::LBrace)?;
        let mut items = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            items.push(self.parse_item()?);
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(ImplBlock {
            generics,
            trait_path,
            self_ty,
            items,
        })
    }

    fn parse_trait(&mut self) -> Result<TraitDecl> {
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;
        let mut supertraits = Vec::new();
        if self.eat(&TokenKind::Colon) {
            supertraits.push(self.parse_path()?);
            while self.eat(&TokenKind::Plus) {
                supertraits.push(self.parse_path()?);
            }
        }
        let _where_clause = self.parse_where_clause()?;
        self.expect(&TokenKind::LBrace)?;
        let mut items = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            items.push(self.parse_item()?);
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(TraitDecl {
            name,
            generics,
            supertraits,
            items,
        })
    }

    fn parse_mod(&mut self) -> Result<ModDecl> {
        let name = self.expect_ident()?;
        if self.eat(&TokenKind::Semi) {
            return Ok(ModDecl { name, items: None });
        }
        self.expect(&TokenKind::LBrace)?;
        let mut items = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            items.push(self.parse_item()?);
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(ModDecl {
            name,
            items: Some(items),
        })
    }

    fn parse_use(&mut self) -> Result<UseDecl> {
        let tree = self.parse_use_tree(None)?;
        self.expect(&TokenKind::Semi)?;
        Ok(UseDecl { tree })
    }

    fn parse_use_tree(&mut self, prefix: Option<Path>) -> Result<UseTree> {
        let start = self.peek_span();
        let mut path = match prefix {
            Some(prefix) => prefix,
            None => Path {
                leading_colons: self.eat(&TokenKind::ColonColon),
                segments: Vec::new(),
            },
        };
        // `use ::foo`, `use self::foo`, `use crate::foo`, and the items of a
        // use group (`use a::{b, c as d}`) each start with a path segment.
        if self.path_starts() {
            path.segments.push(self.path_segment()?);
        } else if path.segments.is_empty() {
            return self.error("expected path in use declaration");
        }
        loop {
            if self.at(&TokenKind::ColonColon) {
                self.bump();
                match self.peek().clone() {
                    TokenKind::LBrace => {
                        self.bump();
                        let mut items = Vec::new();
                        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                            items.push(self.parse_use_tree(Some(path.clone()))?);
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                        }
                        let end = self.expect(&TokenKind::RBrace)?;
                        return Ok(UseTree {
                            kind: UseTreeKind::Group {
                                prefix: path,
                                items,
                            },
                            span: start.join(end.span),
                        });
                    }
                    TokenKind::Star => {
                        self.bump();
                        return Ok(UseTree {
                            kind: UseTreeKind::Glob(path),
                            span: start.join(self.peek_span()),
                        });
                    }
                    _ => {
                        path.segments.push(self.path_segment()?);
                    }
                }
            } else if self.eat(&TokenKind::KwAs) {
                let alias = self.expect_ident()?;
                return Ok(UseTree {
                    kind: UseTreeKind::Alias { path, alias },
                    span: start.join(self.peek_span()),
                });
            } else {
                return Ok(UseTree {
                    kind: UseTreeKind::Path(path),
                    span: start.join(self.peek_span()),
                });
            }
        }
    }

    fn parse_const(&mut self) -> Result<ConstDecl> {
        let name = self.expect_ident()?;
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq)?;
        let value = self.parse_expr()?;
        self.expect(&TokenKind::Semi)?;
        Ok(ConstDecl { name, ty, value })
    }

    fn parse_type_alias(&mut self) -> Result<TypeAliasDecl> {
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::Eq)?;
        let ty = self.parse_type()?;
        self.expect(&TokenKind::Semi)?;
        Ok(TypeAliasDecl {
            name,
            generics,
            ty,
        })
    }

    fn parse_class(&mut self) -> Result<ClassDecl> {
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;
        let _where_clause = self.parse_where_clause()?;
        self.expect(&TokenKind::LBrace)?;
        let mut fields = Vec::new();
        let mut methods = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let attrs = self.parse_attrs()?;
            let vis = self.parse_visibility();
            let start = self.peek_span();
            match self.peek().clone() {
                TokenKind::KwFn => {
                    self.bump();
                    let decl = self.parse_fn_rest()?;
                    methods.push(Item {
                        kind: ItemKind::Fn(decl),
                        attrs,
                        vis,
                        span: start.join(self.tokens[self.pos - 1].span),
                    });
                }
                TokenKind::KwAsync | TokenKind::KwUnsafe | TokenKind::KwComptime => {
                    let is_async = matches!(self.peek(), TokenKind::KwAsync);
                    self.bump();
                    self.expect(&TokenKind::KwFn)?;
                    let mut decl = self.parse_fn_rest()?;
                    decl.is_async = is_async;
                    methods.push(Item {
                        kind: ItemKind::Fn(decl),
                        attrs,
                        vis,
                        span: start.join(self.tokens[self.pos - 1].span),
                    });
                }
                _ => {
                    let field_name = self.expect_ident()?;
                    self.expect(&TokenKind::Colon)?;
                    let ty = self.parse_type()?;
                    fields.push(FieldDecl {
                        name: Some(field_name),
                        ty,
                        vis,
                    });
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
            }
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(ClassDecl {
            name,
            generics,
            fields,
            methods,
        })
    }

    fn parse_extern_block(&mut self, abi: String) -> Result<ExternBlock> {
        self.expect(&TokenKind::LBrace)?;
        let mut items = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let attrs = self.parse_attrs()?;
            let _vis = self.parse_visibility();
            match self.peek().clone() {
                TokenKind::KwFn => {
                    self.bump();
                    let decl = self.parse_fn_rest()?;
                    if decl.body.is_some() {
                        return self.error("extern functions cannot have a body");
                    }
                    let _ = attrs;
                    items.push(ExternItem::Fn(decl));
                }
                TokenKind::KwStatic => {
                    self.bump();
                    let mutable = self.eat(&TokenKind::KwMut);
                    let name = self.expect_ident()?;
                    self.expect(&TokenKind::Colon)?;
                    let ty = self.parse_type()?;
                    self.expect(&TokenKind::Semi)?;
                    items.push(ExternItem::Static { name, ty, mutable });
                }
                other => {
                    return self.error(format!(
                        "expected `fn` or `static` in extern block, found {}",
                        other.describe()
                    ))
                }
            }
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(ExternBlock { abi, items })
    }

    // -----------------------------------------------------------------
    // Types
    // -----------------------------------------------------------------

    fn parse_type(&mut self) -> Result<TypeExpr> {
        let start = self.peek_span();
        let kind = match self.peek().clone() {
            TokenKind::Amp => {
                self.bump();
                let lifetime = if let TokenKind::Lifetime(name) = self.peek().clone() {
                    self.bump();
                    Some(name)
                } else {
                    None
                };
                let mutable = self.eat(&TokenKind::KwMut);
                let inner = self.parse_type()?;
                TypeExprKind::Ref {
                    mutable,
                    lifetime,
                    inner: Box::new(inner),
                }
            }
            TokenKind::Star => {
                self.bump();
                let mutable = if self.eat(&TokenKind::KwMut) {
                    true
                } else {
                    self.eat(&TokenKind::KwConst);
                    false
                };
                let inner = self.parse_type()?;
                TypeExprKind::RawPtr {
                    mutable,
                    inner: Box::new(inner),
                }
            }
            TokenKind::LBracket => {
                self.bump();
                let elem = self.parse_type()?;
                if self.eat(&TokenKind::Semi) {
                    let len = self.parse_expr()?;
                    self.expect(&TokenKind::RBracket)?;
                    TypeExprKind::Array {
                        elem: Box::new(elem),
                        len: Some(Box::new(len)),
                    }
                } else {
                    self.expect(&TokenKind::RBracket)?;
                    TypeExprKind::Slice(Box::new(elem))
                }
            }
            TokenKind::LParen => {
                self.bump();
                let mut items = Vec::new();
                let mut trailing_comma = false;
                while !self.at(&TokenKind::RParen) && !self.at_eof() {
                    items.push(self.parse_type()?);
                    trailing_comma = self.eat(&TokenKind::Comma);
                    if !trailing_comma {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen)?;
                if items.is_empty() {
                    TypeExprKind::Unit
                } else if items.len() == 1 && !trailing_comma {
                    items.pop().unwrap().kind
                } else {
                    TypeExprKind::Tuple(items)
                }
            }
            TokenKind::KwFn => {
                self.bump();
                self.expect(&TokenKind::LParen)?;
                let mut params = Vec::new();
                while !self.at(&TokenKind::RParen) && !self.at_eof() {
                    params.push(self.parse_type()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen)?;
                let ret = if self.eat(&TokenKind::Arrow) {
                    self.parse_type()?
                } else {
                    TypeExpr {
                        kind: TypeExprKind::Unit,
                        span: self.peek_span(),
                    }
                };
                TypeExprKind::FnPtr {
                    params,
                    ret: Box::new(ret),
                }
            }
            TokenKind::KwDyn => {
                self.bump();
                let path = self.parse_path()?;
                TypeExprKind::Dyn(path)
            }
            TokenKind::Bang => {
                self.bump();
                TypeExprKind::Never
            }
            TokenKind::Underscore => {
                self.bump();
                TypeExprKind::Infer
            }
            _ if self.path_starts() => {
                let path = self.parse_path()?;
                let args = if self.at(&TokenKind::ColonColon) && matches!(self.peek_at(1), TokenKind::Lt)
                {
                    self.bump();
                    self.parse_generic_args()?
                } else if self.at(&TokenKind::Lt) {
                    self.parse_generic_args()?
                } else {
                    Vec::new()
                };
                TypeExprKind::Path { path, args }
            }
            other => {
                return self.error(format!("expected type, found {}", other.describe()));
            }
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        Ok(TypeExpr {
            kind,
            span: start.join(end),
        })
    }

    fn parse_generic_args(&mut self) -> Result<Vec<GenericArg>> {
        self.expect(&TokenKind::Lt)?;
        let mut args = Vec::new();
        while !self.at(&TokenKind::Gt) && !self.at(&TokenKind::Shr) && !self.at_eof() {
            if let TokenKind::Lifetime(name) = self.peek().clone() {
                self.bump();
                args.push(GenericArg::Lifetime(name));
            } else {
                args.push(GenericArg::Type(self.parse_type()?));
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect_gt()?;
        Ok(args)
    }

    fn path_starts(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::Ident(_)
                | TokenKind::KwSelf
                | TokenKind::KwSelfTy
                | TokenKind::KwSuper
                | TokenKind::KwCrate
        )
    }

    // -----------------------------------------------------------------
    // Statements and blocks
    // -----------------------------------------------------------------

    fn parse_block(&mut self) -> Result<Block> {
        let start = self.expect(&TokenKind::LBrace)?.span;
        let mut stmts = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            if self.at(&TokenKind::KwLet) {
                stmts.push(self.parse_let(Vec::new())?);
            } else if self.at(&TokenKind::KwDefer) {
                stmts.push(self.parse_defer()?);
            } else if self.at(&TokenKind::At) {
                // Attributes before a `let` belong to the binding; otherwise
                // they are part of a nested item declaration.
                let save = self.pos;
                let attrs = self.parse_attrs()?;
                if self.at(&TokenKind::KwLet) {
                    stmts.push(self.parse_let(attrs)?);
                } else {
                    self.pos = save;
                    let item = self.parse_item()?;
                    stmts.push(Stmt::Item(item));
                }
            } else if self.at(&TokenKind::Hash) {
                return self
                    .error("attributes now use `@`, for example `@test` instead of `#[test]`");
            } else if self.item_starts() {
                let item = self.parse_item()?;
                stmts.push(Stmt::Item(item));
            } else {
                let expr = self.parse_expr()?;
                let semi = self.eat(&TokenKind::Semi);
                let span = expr.span;
                if !semi && !self.at(&TokenKind::RBrace) {
                    // Block-like expressions (if, match, loops, blocks) are
                    // valid statements without a semicolon.
                    if is_block_like(&expr) {
                        stmts.push(Stmt::Expr { expr, semi: true });
                        continue;
                    }
                    return Err(Diagnostic::error(
                        "expected `;` or `}` after expression",
                        span,
                    ));
                }
                stmts.push(Stmt::Expr { expr, semi });
            }
        }
        let end = self.expect(&TokenKind::RBrace)?.span;
        Ok(Block {
            stmts,
            span: start.join(end),
        })
    }

    fn parse_defer(&mut self) -> Result<Stmt> {
        let start = self.expect(&TokenKind::KwDefer)?.span;
        let body = if self.at(&TokenKind::LBrace) {
            let block = self.parse_block()?;
            self.eat(&TokenKind::Semi);
            block
        } else {
            let expr = self.parse_expr()?;
            let semi = self.eat(&TokenKind::Semi);
            if !semi && !self.at(&TokenKind::RBrace) && !is_block_like(&expr) {
                return Err(Diagnostic::error(
                    "expected `;` after deferred expression",
                    expr.span,
                ));
            }
            let mut span = start.join(expr.span);
            if let Some(end) = self.tokens.get(self.pos.wrapping_sub(1)).map(|t| t.span) {
                span = span.join(end);
            }
            Block {
                stmts: vec![Stmt::Expr { expr, semi: true }],
                span,
            }
        };
        let span = start.join(body.span);
        Ok(Stmt::Defer { body, span })
    }

    fn item_starts(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::KwFn
                | TokenKind::KwStruct
                | TokenKind::KwEnum
                | TokenKind::KwExtend
                | TokenKind::KwImpl
                | TokenKind::KwTrait
                | TokenKind::KwMod
                | TokenKind::KwUse
                | TokenKind::KwConst
                | TokenKind::KwType
                | TokenKind::KwExtern
                | TokenKind::KwClass
                | TokenKind::KwMacro
                | TokenKind::KwMacroRules
                | TokenKind::At
        ) || (matches!(self.peek(), TokenKind::KwAsync | TokenKind::KwUnsafe | TokenKind::KwComptime)
            && matches!(self.peek_at(1), TokenKind::KwFn))
    }

    fn parse_let(&mut self, attrs: Vec<Attr>) -> Result<Stmt> {
        let start = self.bump().span; // let
        let mutable = self.eat(&TokenKind::KwMut);
        let mut pat = self.parse_pat()?;
        if mutable {
            if let PatKind::Binding {
                mutable: pat_mut, ..
            } = &mut pat.kind
            {
                *pat_mut = true;
            }
        }
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let init = if self.eat(&TokenKind::Eq) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        let end = self.expect(&TokenKind::Semi)?.span;
        Ok(Stmt::Let {
            attrs,
            pat,
            ty,
            init,
            span: start.join(end),
        })
    }

    // -----------------------------------------------------------------
    // Patterns
    // -----------------------------------------------------------------

    fn parse_pat(&mut self) -> Result<Pat> {
        self.parse_pat_or()
    }

    fn parse_pat_or(&mut self) -> Result<Pat> {
        let first = self.parse_pat_range()?;
        if !self.at(&TokenKind::Pipe) {
            return Ok(first);
        }
        let start = first.span;
        let mut pats = vec![first];
        while self.eat(&TokenKind::Pipe) {
            pats.push(self.parse_pat_range()?);
        }
        let end = pats.last().unwrap().span;
        Ok(Pat {
            kind: PatKind::Or(pats),
            span: start.join(end),
        })
    }

    fn parse_pat_range(&mut self) -> Result<Pat> {
        let start = self.peek_span();
        if self.at(&TokenKind::DotDot) || self.at(&TokenKind::DotDotEq) {
            let inclusive = self.at(&TokenKind::DotDotEq);
            self.bump();
            let end = self.parse_pat_primary()?;
            return Ok(Pat {
                span: start.join(end.span),
                kind: PatKind::Range {
                    start: None,
                    end: Some(Box::new(end)),
                    inclusive,
                },
            });
        }
        let first = self.parse_pat_primary()?;
        if self.at(&TokenKind::DotDot) || self.at(&TokenKind::DotDotEq) {
            let inclusive = self.at(&TokenKind::DotDotEq);
            self.bump();
            let end = if self.pat_starts() {
                Some(Box::new(self.parse_pat_primary()?))
            } else {
                None
            };
            let span = end
                .as_ref()
                .map(|e| start.join(e.span))
                .unwrap_or(start);
            return Ok(Pat {
                span,
                kind: PatKind::Range {
                    start: Some(Box::new(first)),
                    end,
                    inclusive,
                },
            });
        }
        Ok(first)
    }

    fn pat_starts(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::Ident(_)
                | TokenKind::Int { .. }
                | TokenKind::Float { .. }
                | TokenKind::Str(_)
                | TokenKind::Char(_)
                | TokenKind::KwTrue
                | TokenKind::KwFalse
                | TokenKind::KwMut
                | TokenKind::Underscore
                | TokenKind::LParen
                | TokenKind::KwSelf
                | TokenKind::KwSelfTy
        )
    }

    fn parse_pat_primary(&mut self) -> Result<Pat> {
        let start = self.peek_span();
        match self.peek().clone() {
            TokenKind::Underscore => {
                self.bump();
                Ok(Pat {
                    kind: PatKind::Wild,
                    span: start,
                })
            }
            TokenKind::KwMut => {
                self.bump();
                let name = self.expect_ident()?;
                let span = start.join(name.span);
                Ok(Pat {
                    kind: PatKind::Binding {
                        name,
                        mutable: true,
                    },
                    span,
                })
            }
            TokenKind::Int { value, suffix } => {
                self.bump();
                Ok(Pat {
                    kind: PatKind::Literal(Lit::Int(value, suffix)),
                    span: start,
                })
            }
            TokenKind::Float { value, suffix } => {
                self.bump();
                Ok(Pat {
                    kind: PatKind::Literal(Lit::Float(value, suffix)),
                    span: start,
                })
            }
            TokenKind::Str(value) => {
                self.bump();
                Ok(Pat {
                    kind: PatKind::Literal(Lit::Str(value)),
                    span: start,
                })
            }
            TokenKind::Char(value) => {
                self.bump();
                Ok(Pat {
                    kind: PatKind::Literal(Lit::Char(value)),
                    span: start,
                })
            }
            TokenKind::KwTrue | TokenKind::KwFalse => {
                let value = matches!(self.peek(), TokenKind::KwTrue);
                self.bump();
                Ok(Pat {
                    kind: PatKind::Literal(Lit::Bool(value)),
                    span: start,
                })
            }
            TokenKind::LParen => {
                self.bump();
                let mut items = Vec::new();
                let mut trailing = false;
                while !self.at(&TokenKind::RParen) && !self.at_eof() {
                    items.push(self.parse_pat()?);
                    trailing = self.eat(&TokenKind::Comma);
                    if !trailing {
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RParen)?.span;
                if items.len() == 1 && !trailing {
                    Ok(items.pop().unwrap())
                } else {
                    Ok(Pat {
                        kind: PatKind::Tuple(items),
                        span: start.join(end),
                    })
                }
            }
            _ if self.path_starts() => {
                let path = self.parse_path()?;
                if self.at(&TokenKind::LParen) {
                    self.bump();
                    let mut items = Vec::new();
                    while !self.at(&TokenKind::RParen) && !self.at_eof() {
                        items.push(self.parse_pat()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    let end = self.expect(&TokenKind::RParen)?.span;
                    Ok(Pat {
                        kind: PatKind::TupleStruct { path, items },
                        span: start.join(end),
                    })
                } else if self.at(&TokenKind::LBrace) {
                    self.bump();
                    let mut fields = Vec::new();
                    let mut rest = false;
                    while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                        if self.eat(&TokenKind::DotDot) {
                            rest = true;
                            break;
                        }
                        let name = self.expect_ident()?;
                        let sub = if self.eat(&TokenKind::Colon) {
                            Some(self.parse_pat()?)
                        } else {
                            None
                        };
                        fields.push((name, sub));
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    let end = self.expect(&TokenKind::RBrace)?.span;
                    Ok(Pat {
                        kind: PatKind::Struct { path, fields, rest },
                        span: start.join(end),
                    })
                } else if path.segments.len() == 1 && !path.leading_colons {
                    Ok(Pat {
                        kind: PatKind::Binding {
                            name: path.segments.into_iter().next().unwrap(),
                            mutable: false,
                        },
                        span: start,
                    })
                } else {
                    Ok(Pat {
                        kind: PatKind::Path(path),
                        span: start,
                    })
                }
            }
            other => self.error(format!("expected pattern, found {}", other.describe())),
        }
    }

    // -----------------------------------------------------------------
    // Expressions
    // -----------------------------------------------------------------

    fn parse_expr(&mut self) -> Result<Expr> {
        self.parse_assign()
    }

    fn parse_assign(&mut self) -> Result<Expr> {
        let lhs = self.parse_range()?;
        let op = match self.peek() {
            TokenKind::Eq => Some(None),
            TokenKind::PlusEq => Some(Some(BinOp::Add)),
            TokenKind::MinusEq => Some(Some(BinOp::Sub)),
            TokenKind::StarEq => Some(Some(BinOp::Mul)),
            TokenKind::SlashEq => Some(Some(BinOp::Div)),
            TokenKind::PercentEq => Some(Some(BinOp::Rem)),
            TokenKind::AmpEq => Some(Some(BinOp::BitAnd)),
            TokenKind::PipeEq => Some(Some(BinOp::BitOr)),
            TokenKind::CaretEq => Some(Some(BinOp::BitXor)),
            TokenKind::ShlEq => Some(Some(BinOp::Shl)),
            TokenKind::ShrEq => Some(Some(BinOp::Shr)),
            _ => None,
        };
        if let Some(op) = op {
            self.bump();
            let rhs = self.parse_assign()?;
            let span = lhs.span.join(rhs.span);
            return Ok(Expr {
                kind: ExprKind::Assign {
                    op,
                    target: Box::new(lhs),
                    value: Box::new(rhs),
                },
                span,
            });
        }
        Ok(lhs)
    }

    fn parse_range(&mut self) -> Result<Expr> {
        let start = self.peek_span();
        if self.at(&TokenKind::DotDot) || self.at(&TokenKind::DotDotEq) {
            let inclusive = self.at(&TokenKind::DotDotEq);
            self.bump();
            let end = if self.can_start_expr() {
                Some(Box::new(self.parse_bin(1)?))
            } else {
                None
            };
            let end_span = end.as_ref().map(|e| e.span).unwrap_or(start);
            return Ok(Expr {
                kind: ExprKind::Range {
                    start: None,
                    end,
                    inclusive,
                },
                span: start.join(end_span),
            });
        }
        let lhs = self.parse_bin(1)?;
        if self.at(&TokenKind::DotDot) || self.at(&TokenKind::DotDotEq) {
            let inclusive = self.at(&TokenKind::DotDotEq);
            self.bump();
            let end = if self.can_start_expr() {
                Some(Box::new(self.parse_bin(1)?))
            } else {
                None
            };
            let span = end
                .as_ref()
                .map(|e| lhs.span.join(e.span))
                .unwrap_or(lhs.span);
            return Ok(Expr {
                kind: ExprKind::Range {
                    start: Some(Box::new(lhs)),
                    end,
                    inclusive,
                },
                span,
            });
        }
        Ok(lhs)
    }

    fn parse_bin(&mut self, min_bp: u8) -> Result<Expr> {
        let mut lhs = self.parse_unary()?;
        loop {
            if self.at(&TokenKind::KwAs) {
                if 10 < min_bp {
                    break;
                }
                self.bump();
                let ty = self.parse_type()?;
                let span = lhs.span.join(ty.span);
                lhs = Expr {
                    kind: ExprKind::Cast {
                        expr: Box::new(lhs),
                        ty,
                    },
                    span,
                };
                continue;
            }
            let Some((op, bp)) = binary_op(self.peek()) else {
                break;
            };
            if bp < min_bp {
                break;
            }
            self.bump();
            let rhs = self.parse_bin(bp + 1)?;
            let span = lhs.span.join(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        let start = self.peek_span();
        match self.peek().clone() {
            TokenKind::Minus => {
                self.bump();
                let expr = self.parse_unary()?;
                let span = start.join(expr.span);
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnOp::Neg,
                        expr: Box::new(expr),
                    },
                    span,
                })
            }
            TokenKind::Bang => {
                self.bump();
                let expr = self.parse_unary()?;
                let span = start.join(expr.span);
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnOp::Not,
                        expr: Box::new(expr),
                    },
                    span,
                })
            }
            TokenKind::Tilde => {
                self.bump();
                let expr = self.parse_unary()?;
                let span = start.join(expr.span);
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnOp::BitNot,
                        expr: Box::new(expr),
                    },
                    span,
                })
            }
            TokenKind::Star => {
                self.bump();
                let expr = self.parse_unary()?;
                let span = start.join(expr.span);
                Ok(Expr {
                    kind: ExprKind::Deref(Box::new(expr)),
                    span,
                })
            }
            TokenKind::Amp => {
                self.bump();
                let mutable = self.eat(&TokenKind::KwMut);
                let expr = self.parse_unary()?;
                let span = start.join(expr.span);
                Ok(Expr {
                    kind: ExprKind::Ref {
                        mutable,
                        expr: Box::new(expr),
                    },
                    span,
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            match self.peek().clone() {
                TokenKind::LParen => {
                    let args = self.parse_call_args()?;
                    let span = expr.span.join(self.tokens[self.pos - 1].span);
                    expr = Expr {
                        kind: ExprKind::Call {
                            callee: Box::new(expr),
                            args,
                        },
                        span,
                    };
                }
                TokenKind::LBracket => {
                    self.bump();
                    let index = self.parse_expr()?;
                    let end = self.expect(&TokenKind::RBracket)?.span;
                    let span = expr.span.join(end);
                    expr = Expr {
                        kind: ExprKind::Index {
                            base: Box::new(expr),
                            index: Box::new(index),
                        },
                        span,
                    };
                }
                TokenKind::Dot => {
                    self.bump();
                    if self.at(&TokenKind::KwAwait) {
                        let end = self.bump().span;
                        let span = expr.span.join(end);
                        expr = Expr {
                            kind: ExprKind::Await(Box::new(expr)),
                            span,
                        };
                        continue;
                    }
                    let field = match self.peek().clone() {
                        TokenKind::Ident(name) => {
                            let token = self.bump();
                            Ident::new(name, token.span)
                        }
                        TokenKind::Int { value, .. } => {
                            let token = self.bump();
                            Ident::new(value.to_string(), token.span)
                        }
                        other => {
                            return self.error(format!(
                                "expected field or method name, found {}",
                                other.describe()
                            ))
                        }
                    };
                    let mut generic_args = Vec::new();
                    if self.at(&TokenKind::ColonColon) && matches!(self.peek_at(1), TokenKind::Lt) {
                        self.bump();
                        generic_args = self.parse_generic_args()?;
                    }
                    if self.at(&TokenKind::LParen) {
                        let args = self.parse_call_args()?;
                        let span = expr.span.join(self.tokens[self.pos - 1].span);
                        expr = Expr {
                            kind: ExprKind::MethodCall {
                                receiver: Box::new(expr),
                                method: field,
                                generic_args,
                                args,
                            },
                            span,
                        };
                    } else {
                        let span = expr.span.join(field.span);
                        expr = Expr {
                            kind: ExprKind::Field {
                                base: Box::new(expr),
                                field,
                            },
                            span,
                        };
                    }
                }
                TokenKind::Question => {
                    let end = self.bump().span;
                    let span = expr.span.join(end);
                    expr = Expr {
                        kind: ExprKind::Try(Box::new(expr)),
                        span,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>> {
        self.expect(&TokenKind::LParen)?;
        let mut args = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at_eof() {
            let name = if matches!(self.peek(), TokenKind::Ident(_))
                && matches!(self.peek_at(1), TokenKind::Colon)
            {
                let name = self.expect_ident()?;
                self.bump(); // colon
                Some(name)
            } else {
                None
            };
            let value = self.parse_expr()?;
            args.push(CallArg { name, value });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        Ok(args)
    }

    fn can_start_expr(&self) -> bool {
        !matches!(
            self.peek(),
            TokenKind::Semi
                | TokenKind::Comma
                | TokenKind::RParen
                | TokenKind::RBrace
                | TokenKind::RBracket
                | TokenKind::FatArrow
                | TokenKind::Eof
        )
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        let start = self.peek_span();
        match self.peek().clone() {
            TokenKind::Int { value, suffix } => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Int { value, suffix },
                    span: start,
                })
            }
            TokenKind::Float { value, suffix } => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Float { value, suffix },
                    span: start,
                })
            }
            TokenKind::Str(value) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Str(value),
                    span: start,
                })
            }
            TokenKind::CStr(value) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::CStr(value),
                    span: start,
                })
            }
            TokenKind::Char(value) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Char(value),
                    span: start,
                })
            }
            TokenKind::KwTrue | TokenKind::KwFalse => {
                let value = matches!(self.peek(), TokenKind::KwTrue);
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Bool(value),
                    span: start,
                })
            }
            TokenKind::LParen => {
                self.bump();
                let mut items = Vec::new();
                let mut trailing = false;
                while !self.at(&TokenKind::RParen) && !self.at_eof() {
                    items.push(self.parse_expr()?);
                    trailing = self.eat(&TokenKind::Comma);
                    if !trailing {
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RParen)?.span;
                if items.is_empty() {
                    Ok(Expr {
                        kind: ExprKind::Unit,
                        span: start.join(end),
                    })
                } else if items.len() == 1 && !trailing {
                    Ok(items.pop().unwrap())
                } else {
                    Ok(Expr {
                        kind: ExprKind::Tuple(items),
                        span: start.join(end),
                    })
                }
            }
            TokenKind::LBracket => {
                self.bump();
                let mut items = Vec::new();
                while !self.at(&TokenKind::RBracket) && !self.at_eof() {
                    items.push(self.parse_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                if items.len() == 1 && self.eat(&TokenKind::Semi) {
                    let len = self.parse_expr()?;
                    let end = self.expect(&TokenKind::RBracket)?.span;
                    let value = items.pop().unwrap();
                    Ok(Expr {
                        kind: ExprKind::RepeatArray {
                            value: Box::new(value),
                            len: Box::new(len),
                        },
                        span: start.join(end),
                    })
                } else {
                    let end = self.expect(&TokenKind::RBracket)?.span;
                    Ok(Expr {
                        kind: ExprKind::Array(items),
                        span: start.join(end),
                    })
                }
            }
            TokenKind::LBrace => {
                let block = self.parse_block()?;
                let span = block.span;
                Ok(Expr {
                    kind: ExprKind::Block(block),
                    span,
                })
            }
            TokenKind::KwIf => self.parse_if(),
            TokenKind::KwWhen => self.parse_when(),
            TokenKind::KwMatch => {
                self.error("`match` was replaced by `when`")
            }
            TokenKind::KwWhile => self.parse_while(),
            TokenKind::KwLoop => {
                self.bump();
                let body = self.parse_block()?;
                let span = start.join(body.span);
                Ok(Expr {
                    kind: ExprKind::Loop { body },
                    span,
                })
            }
            TokenKind::KwFor => {
                self.bump();
                let pat = self.parse_pat()?;
                self.expect(&TokenKind::KwIn)?;
                let old = self.no_struct_lit;
                self.no_struct_lit = true;
                let iter = self.parse_expr()?;
                self.no_struct_lit = old;
                let body = self.parse_block()?;
                let span = start.join(body.span);
                Ok(Expr {
                    kind: ExprKind::For {
                        pat,
                        iter: Box::new(iter),
                        body,
                    },
                    span,
                })
            }
            TokenKind::KwReturn => {
                self.bump();
                let value = if self.can_start_expr() {
                    Some(Box::new(self.parse_expr()?))
                } else {
                    None
                };
                let span = value.as_ref().map(|v| start.join(v.span)).unwrap_or(start);
                Ok(Expr {
                    kind: ExprKind::Return(value),
                    span,
                })
            }
            TokenKind::KwBreak => {
                self.bump();
                let value = if self.can_start_expr() {
                    Some(Box::new(self.parse_expr()?))
                } else {
                    None
                };
                let span = value.as_ref().map(|v| start.join(v.span)).unwrap_or(start);
                Ok(Expr {
                    kind: ExprKind::Break(value),
                    span,
                })
            }
            TokenKind::KwContinue => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Continue,
                    span: start,
                })
            }
            TokenKind::KwUnsafe => {
                self.bump();
                let block = self.parse_block()?;
                let span = start.join(block.span);
                Ok(Expr {
                    kind: ExprKind::UnsafeBlock(block),
                    span,
                })
            }
            TokenKind::KwFn => self.parse_closure(start),
            TokenKind::KwMove => {
                self.bump();
                self.parse_closure(start)
            }
            TokenKind::Pipe | TokenKind::PipePipe => {
                self.error("`|...|` closures were replaced by `fn(...) { ... }`")
            }
            TokenKind::DotDot | TokenKind::DotDotEq => {
                let inclusive = self.at(&TokenKind::DotDotEq);
                self.bump();
                let end = if self.can_start_expr() {
                    Some(Box::new(self.parse_bin(1)?))
                } else {
                    None
                };
                let span = end
                    .as_ref()
                    .map(|e| start.join(e.span))
                    .unwrap_or(start);
                Ok(Expr {
                    kind: ExprKind::Range {
                        start: None,
                        end,
                        inclusive,
                    },
                    span,
                })
            }
            _ if self.path_starts() => {
                let path = self.parse_path()?;
                if self.at(&TokenKind::Bang) {
                    self.bump();
                    let (delimiter, args, tokens) = self.parse_macro_args()?;
                    let end = self.tokens[self.pos - 1].span;
                    Ok(Expr {
                        kind: ExprKind::MacroCall {
                            path,
                            args,
                            delimiter,
                            tokens,
                        },
                        span: start.join(end),
                    })
                } else if self.at(&TokenKind::LBrace) && !self.no_struct_lit {
                    self.parse_struct_lit(path, start)
                } else {
                    Ok(Expr {
                        kind: ExprKind::Path(path),
                        span: start,
                    })
                }
            }
            other => self.error(format!("expected expression, found {}", other.describe())),
        }
    }

    fn parse_if(&mut self) -> Result<Expr> {
        let start = self.expect(&TokenKind::KwIf)?.span;
        self.parse_if_rest(start)
    }

    fn parse_if_rest(&mut self, start: Span) -> Result<Expr> {
        if self.eat(&TokenKind::KwLet) {
            let pat = self.parse_pat()?;
            self.expect(&TokenKind::Eq)?;
            let old = self.no_struct_lit;
            self.no_struct_lit = true;
            let scrutinee = self.parse_expr()?;
            self.no_struct_lit = old;
            let then_block = self.parse_block()?;
            let then_span = then_block.span;
            let then_expr = Expr {
                kind: ExprKind::Block(then_block),
                span: then_span,
            };
            let else_expr = if self.eat(&TokenKind::KwElse) {
                if self.at(&TokenKind::KwIf) {
                    self.parse_if()?
                } else {
                    let b = self.parse_block()?;
                    let s = b.span;
                    Expr {
                        kind: ExprKind::Block(b),
                        span: s,
                    }
                }
            } else {
                Expr {
                    kind: ExprKind::Unit,
                    span: start,
                }
            };
            let span = start.join(else_expr.span);
            return Ok(Expr {
                kind: ExprKind::Match {
                    scrutinee: Box::new(scrutinee),
                    arms: vec![
                        MatchArm {
                            pats: vec![pat],
                            guard: None,
                            body: then_expr,
                        },
                        MatchArm {
                            pats: vec![Pat {
                                kind: PatKind::Wild,
                                span: start,
                            }],
                            guard: None,
                            body: else_expr,
                        },
                    ],
                },
                span,
            });
        }
        let old = self.no_struct_lit;
        self.no_struct_lit = true;
        let cond = self.parse_expr()?;
        self.no_struct_lit = old;
        let then_branch = self.parse_block()?;
        let else_branch = if self.eat(&TokenKind::KwElse) {
            if self.at(&TokenKind::KwIf) {
                Some(Box::new(self.parse_if()?))
            } else {
                let block = self.parse_block()?;
                let span = block.span;
                Some(Box::new(Expr {
                    kind: ExprKind::Block(block),
                    span,
                }))
            }
        } else {
            None
        };
        let end = else_branch
            .as_ref()
            .map(|e| e.span)
            .unwrap_or(then_branch.span);
        Ok(Expr {
            kind: ExprKind::If {
                cond: Box::new(cond),
                then_branch,
                else_branch,
            },
            span: start.join(end),
        })
    }

    fn parse_while(&mut self) -> Result<Expr> {
        let start = self.bump().span; // while
        if self.eat(&TokenKind::KwLet) {
            let pat = self.parse_pat()?;
            self.expect(&TokenKind::Eq)?;
            let old = self.no_struct_lit;
            self.no_struct_lit = true;
            let scrutinee = self.parse_expr()?;
            self.no_struct_lit = old;
            let body = self.parse_block()?;
            let body_span = body.span;
            let body_expr = Expr {
                kind: ExprKind::Block(body),
                span: body_span,
            };
            let break_expr = Expr {
                kind: ExprKind::Break(None),
                span: start,
            };
            let match_expr = Expr {
                kind: ExprKind::Match {
                    scrutinee: Box::new(scrutinee),
                    arms: vec![
                        MatchArm {
                            pats: vec![pat],
                            guard: None,
                            body: body_expr,
                        },
                        MatchArm {
                            pats: vec![Pat {
                                kind: PatKind::Wild,
                                span: start,
                            }],
                            guard: None,
                            body: break_expr,
                        },
                    ],
                },
                span: start.join(body_span),
            };
            let loop_body = Block {
                stmts: vec![Stmt::Expr {
                    expr: match_expr,
                    semi: true,
                }],
                span: start.join(body_span),
            };
            let span = loop_body.span;
            return Ok(Expr {
                kind: ExprKind::Loop { body: loop_body },
                span,
            });
        }
        let old = self.no_struct_lit;
        self.no_struct_lit = true;
        let cond = self.parse_expr()?;
        self.no_struct_lit = old;
        let body = self.parse_block()?;
        let span = start.join(body.span);
        Ok(Expr {
            kind: ExprKind::While {
                cond: Box::new(cond),
                body,
            },
            span,
        })
    }

    fn parse_when(&mut self) -> Result<Expr> {
        let start = self.expect(&TokenKind::KwWhen)?.span;
        let old = self.no_struct_lit;
        self.no_struct_lit = true;
        let scrutinee = self.parse_expr()?;
        self.no_struct_lit = old;
        self.expect(&TokenKind::LBrace)?;
        let mut arms = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let attrs = self.parse_attrs()?;
            let _ = attrs;
            let mut pats = vec![self.parse_pat()?];
            while self.eat(&TokenKind::Pipe) {
                pats.push(self.parse_pat()?);
            }
            let guard = if self.eat(&TokenKind::KwIf) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect(&TokenKind::FatArrow)?;
            let body = self.parse_expr()?;
            let body_is_block = matches!(body.kind, ExprKind::Block(_));
            if !self.eat(&TokenKind::Comma) && !body_is_block && !self.at(&TokenKind::RBrace) {
                return self.error("expected `,` after when arm");
            }
            arms.push(MatchArm { pats, guard, body });
        }
        let end = self.expect(&TokenKind::RBrace)?.span;
        Ok(Expr {
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            span: start.join(end),
        })
    }

    fn parse_struct_lit(&mut self, path: Path, start: Span) -> Result<Expr> {
        self.expect(&TokenKind::LBrace)?;
        let mut fields = Vec::new();
        let mut rest = None;
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            if self.eat(&TokenKind::DotDot) {
                rest = Some(Box::new(self.parse_expr()?));
                break;
            }
            let name = self.expect_ident()?;
            let value = if self.eat(&TokenKind::Colon) {
                self.parse_expr()?
            } else {
                Expr {
                    kind: ExprKind::Path(Path {
                        leading_colons: false,
                        segments: vec![name.clone()],
                    }),
                    span: name.span,
                }
            };
            fields.push((name, value));
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let end = self.expect(&TokenKind::RBrace)?.span;
        Ok(Expr {
            kind: ExprKind::StructLit { path, fields, rest },
            span: start.join(end),
        })
    }

    fn parse_macro_args(&mut self) -> Result<(Delim, Vec<Expr>, Vec<MacroTree>)> {
        let (delim, close) = match self.peek() {
            TokenKind::LParen => (Delim::Paren, TokenKind::RParen),
            TokenKind::LBracket => (Delim::Bracket, TokenKind::RBracket),
            TokenKind::LBrace => (Delim::Brace, TokenKind::RBrace),
            other => {
                return self.error(format!(
                    "expected macro delimiter, found {}",
                    other.describe()
                ))
            }
        };
        self.bump();
        let raw_start = self.pos;
        let parsed = (|| -> Result<Vec<Expr>> {
            let mut args = Vec::new();
            while !self.at(&close) && !self.at_eof() {
                args.push(self.parse_expr()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&close)?;
            Ok(args)
        })();
        let args = match parsed {
            Ok(args) => args,
            Err(_) => Vec::new(),
        };
        self.pos = raw_start;
        let mut tokens = Vec::new();
        while !self.at(&close) && !self.at_eof() {
            tokens.push(self.parse_macro_tree()?);
        }
        self.expect(&close)?;
        Ok((delim, args, tokens))
    }

    fn parse_closure(&mut self, start: Span) -> Result<Expr> {
        self.expect(&TokenKind::KwFn)?;
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at_eof() {
            let pat = self.parse_pat()?;
            let ty = if self.eat(&TokenKind::Colon) {
                Some(self.parse_type()?)
            } else {
                None
            };
            params.push(ClosureParam { pat, ty });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        let ret = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let block = self.parse_block()?;
        let span = start.join(block.span);
        let body_span = block.span;
        Ok(Expr {
            kind: ExprKind::Closure {
                params,
                ret,
                body: Box::new(Expr {
                    kind: ExprKind::Block(block),
                    span: body_span,
                }),
            },
            span,
        })
    }
}

fn is_block_like(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::While { .. }
            | ExprKind::Loop { .. }
            | ExprKind::For { .. }
            | ExprKind::Block(_)
            | ExprKind::UnsafeBlock(_)
    )
}

fn binary_op(kind: &TokenKind) -> Option<(BinOp, u8)> {
    use BinOp::*;
    Some(match kind {
        TokenKind::PipePipe => (Or, 1),
        TokenKind::AmpAmp => (And, 2),
        TokenKind::EqEq => (Eq, 3),
        TokenKind::NotEq => (Ne, 3),
        TokenKind::Lt => (Lt, 3),
        TokenKind::Le => (Le, 3),
        TokenKind::Gt => (Gt, 3),
        TokenKind::Ge => (Ge, 3),
        TokenKind::Pipe => (BitOr, 4),
        TokenKind::Caret => (BitXor, 5),
        TokenKind::Amp => (BitAnd, 6),
        TokenKind::Shl => (Shl, 7),
        TokenKind::Shr => (Shr, 7),
        TokenKind::Plus => (Add, 8),
        TokenKind::Minus => (Sub, 8),
        TokenKind::Star => (Mul, 9),
        TokenKind::Slash => (Div, 9),
        TokenKind::Percent => (Rem, 9),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_functions_and_structs() {
        let src = r#"
            struct User { name: String, age: u32 }
            extend User {
                fn new(name: String, age: u32) -> Self { Self { name, age } }
                fn greet(&self) -> String { format!("hi {}", self.name) }
            }
            fn main() { let user = User::new("a".into(), 3); println!("{}", user.greet()); }
        "#;
        let items = parse_source(src).unwrap();
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn parses_generics_nested() {
        let src = "fn f(x: Vec<Vec<i32>>) -> Option<Result<i32, String>> { None }";
        let items = parse_source(src).unwrap();
        assert_eq!(items.len(), 1);
    }

    #[test]
    fn parses_control_flow() {
        let src = r#"
            fn main() {
                let mut total = 0;
                for i in 0..10 {
                    if i % 2 == 0 { total += i; } else { total -= 1; }
                }
                while total > 100 { total = total / 2; }
                loop { break; }
                when total {
                    0 => println!("zero"),
                    1..=10 => println!("small"),
                    _ => println!("big"),
                }
            }
        "#;
        let items = parse_source(src).unwrap();
        assert_eq!(items.len(), 1);
    }

    #[test]
    fn parses_modules_and_uses() {
        let src = r#"
            mod models;
            mod utils { pub fn helper() {} }
            use std::collections::{HashMap, HashSet};
            use network::client::Client as HttpClient;
            use std::io::*;
        "#;
        let items = parse_source(src).unwrap();
        assert_eq!(items.len(), 5);
    }

    #[test]
    fn parses_enums_and_when_payloads() {
        let src = r#"
            enum Status { Ok, Failed(String), Code { code: i32 } }
            fn f(s: Status) {
                when s {
                    Status::Ok => {}
                    Status::Failed(msg) => println!("{}", msg),
                    Status::Code { code } => println!("{}", code),
                }
            }
        "#;
        let items = parse_source(src).unwrap();
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn parses_attributes_extend_when_and_fn_closures() {
        let src = r#"
            @test
            struct S { value: i32 }

            extend S {
                fn get(&self) -> i32 { self.value }
            }

            trait Named { fn name(&self) -> &str; }
            extend S with Named {
                fn name(&self) -> &str { "s" }
            }

            fn main() {
                let f = fn(x: i32) -> i32 { x + 1 };
                when f(1) {
                    0 => println!("zero"),
                    _ => println!("other"),
                }
            }
        "#;
        let items = parse_source(src).unwrap();
        assert_eq!(items.len(), 5);
        assert!(matches!(items[0].kind, ItemKind::Struct(_)));
        assert_eq!(items[0].attrs.len(), 1);
        assert!(matches!(items[1].kind, ItemKind::Impl(_)));
        assert!(matches!(items[2].kind, ItemKind::Trait(_)));
        assert!(matches!(items[3].kind, ItemKind::Impl(_)));
        assert!(matches!(items[4].kind, ItemKind::Fn(_)));
    }

    #[test]
    fn old_syntax_has_targeted_diagnostics() {
        let cases = [
            ("impl S {}", "extend"),
            ("fn main() { impl S {} }", "extend"),
            ("fn main() { match x { _ => () } }", "when"),
            ("#[test]\nfn main() {}", "`@`"),
            ("fn main() { let f = |x: i32| x; }", "fn(...)" ),
        ];
        for (src, needle) in cases {
            let err = parse_source(src).unwrap_err();
            assert!(
                err.message.contains(needle),
                "expected {:?} in diagnostic for {:?}, got {:?}",
                needle,
                src,
                err.message
            );
        }
    }

    #[test]
    fn parses_references_and_lifetimes() {
        let src = r#"
            fn longest<'a>(first: &'a str, second: &'a str) -> &'a str {
                if first.len() > second.len() { first } else { second }
            }
        "#;
        let items = parse_source(src).unwrap();
        assert_eq!(items.len(), 1);
    }

    #[test]
    fn parses_struct_update_and_methods() {
        let src = r#"
            fn main() {
                let a = User { name: "x".into(), age: 1 };
                let b = User { name: "y".into(), ..a };
            }
        "#;
        let items = parse_source(src).unwrap();
        assert_eq!(items.len(), 1);
    }
}
