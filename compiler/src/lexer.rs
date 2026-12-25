//! The Iron lexer: source text -> tokens.

use crate::diag::{Diagnostic, Result};
use crate::token::{Span, Token, TokenKind};

pub struct Lexer {
    chars: Vec<char>,
    pos: usize,
    line: u32,
    col: u32,
}

impl Lexer {
    pub fn new(src: &str) -> Self {
        // Tolerate a UTF-8 byte-order mark emitted by some editors.
        let src = src.strip_prefix('\u{feff}').unwrap_or(src);
        Self {
            chars: src.chars().collect(),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    pub fn tokenize(mut self) -> Result<Vec<Token>> {
        let mut tokens = Vec::new();
        loop {
            self.skip_trivia()?;
            let start = self.pos;
            let line = self.line;
            let col = self.col;
            let Some(c) = self.peek() else {
                tokens.push(Token::new(
                    TokenKind::Eof,
                    Span::new(start, start, line, col),
                ));
                return Ok(tokens);
            };
            let kind = self.lex_token(c)?;
            let span = Span::new(start, self.pos, line, col);
            tokens.push(Token::new(kind, span));
        }
    }

    /// Consume a token. The caller has already recorded the start position.
    fn lex_token(&mut self, c: char) -> Result<TokenKind> {
        use TokenKind::*;
        match c {
            '(' => self.single(LParen),
            ')' => self.single(RParen),
            '{' => self.single(LBrace),
            '}' => self.single(RBrace),
            '[' => self.single(LBracket),
            ']' => self.single(RBracket),
            ';' => self.single(Semi),
            ',' => self.single(Comma),
            '@' => self.single(At),
            '~' => self.single(Tilde),
            '#' => self.single(Hash),
            '$' => self.single(Dollar),
            '?' => self.single(Question),
            ':' => {
                self.bump();
                if self.peek() == Some(':') {
                    self.bump();
                    Ok(ColonColon)
                } else {
                    Ok(Colon)
                }
            }
            '.' => {
                self.bump();
                if self.peek() == Some('.') {
                    self.bump();
                    if self.peek() == Some('=') {
                        self.bump();
                        Ok(DotDotEq)
                    } else if self.peek() == Some('.') {
                        self.bump();
                        Ok(Ellipsis)
                    } else {
                        Ok(DotDot)
                    }
                } else {
                    Ok(Dot)
                }
            }
            '=' => {
                self.bump();
                match self.peek() {
                    Some('=') => {
                        self.bump();
                        Ok(EqEq)
                    }
                    Some('>') => {
                        self.bump();
                        Ok(FatArrow)
                    }
                    _ => Ok(Eq),
                }
            }
            '!' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    Ok(NotEq)
                } else {
                    Ok(Bang)
                }
            }
            '<' => {
                self.bump();
                match self.peek() {
                    Some('<') => {
                        self.bump();
                        if self.peek() == Some('=') {
                            self.bump();
                            Ok(ShlEq)
                        } else {
                            Ok(Shl)
                        }
                    }
                    Some('=') => {
                        self.bump();
                        Ok(Le)
                    }
                    _ => Ok(Lt),
                }
            }
            '>' => {
                self.bump();
                match self.peek() {
                    Some('>') => {
                        self.bump();
                        if self.peek() == Some('=') {
                            self.bump();
                            Ok(ShrEq)
                        } else {
                            Ok(Shr)
                        }
                    }
                    Some('=') => {
                        self.bump();
                        Ok(Ge)
                    }
                    _ => Ok(Gt),
                }
            }
            '+' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    Ok(PlusEq)
                } else {
                    Ok(Plus)
                }
            }
            '-' => {
                self.bump();
                match self.peek() {
                    Some('=') => {
                        self.bump();
                        Ok(MinusEq)
                    }
                    Some('>') => {
                        self.bump();
                        Ok(Arrow)
                    }
                    _ => Ok(Minus),
                }
            }
            '*' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    Ok(StarEq)
                } else {
                    Ok(Star)
                }
            }
            '/' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    Ok(SlashEq)
                } else {
                    Ok(Slash)
                }
            }
            '%' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    Ok(PercentEq)
                } else {
                    Ok(Percent)
                }
            }
            '&' => {
                self.bump();
                match self.peek() {
                    Some('&') => {
                        self.bump();
                        Ok(AmpAmp)
                    }
                    Some('=') => {
                        self.bump();
                        Ok(AmpEq)
                    }
                    _ => Ok(Amp),
                }
            }
            '|' => {
                self.bump();
                match self.peek() {
                    Some('|') => {
                        self.bump();
                        Ok(PipePipe)
                    }
                    Some('=') => {
                        self.bump();
                        Ok(PipeEq)
                    }
                    _ => Ok(Pipe),
                }
            }
            '^' => {
                self.bump();
                if self.peek() == Some('=') {
                    self.bump();
                    Ok(CaretEq)
                } else {
                    Ok(Caret)
                }
            }
            '"' => self.lex_string(),
            'c' if self.peek_at(1) == Some('"') => {
                self.bump();
                match self.lex_string()? {
                    TokenKind::Str(value) => Ok(TokenKind::CStr(value)),
                    other => Ok(other),
                }
            }
            '\'' => self.lex_quote(),
            c if c.is_ascii_digit() => self.lex_number(),
            c if is_ident_start(c) => Ok(self.lex_ident()),
            other => Err(Diagnostic::error(
                format!("unexpected character `{}`", other),
                self.here_span(),
            )),
        }
    }

    fn single(&mut self, kind: TokenKind) -> Result<TokenKind> {
        self.bump();
        Ok(kind)
    }

    fn lex_ident(&mut self) -> TokenKind {
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if is_ident_continue(c) {
                name.push(c);
                self.bump();
            } else {
                break;
            }
        }
        keyword(&name).unwrap_or(TokenKind::Ident(name))
    }

    fn lex_number(&mut self) -> Result<TokenKind> {
        let mut text = String::new();
        let mut base = 10u32;
        if self.peek() == Some('0') {
            match self.peek_at(1) {
                Some('x') | Some('X') => {
                    base = 16;
                    text.push_str("0x");
                    self.bump();
                    self.bump();
                }
                Some('b') | Some('B') => {
                    base = 2;
                    text.push_str("0b");
                    self.bump();
                    self.bump();
                }
                Some('o') | Some('O') => {
                    base = 8;
                    text.push_str("0o");
                    self.bump();
                    self.bump();
                }
                _ => {}
            }
        }
        let mut digits = String::new();
        while let Some(c) = self.peek() {
            let valid = match base {
                16 => c.is_ascii_hexdigit(),
                10 => c.is_ascii_digit(),
                2 => c == '0' || c == '1',
                8 => ('0'..='7').contains(&c),
                _ => false,
            };
            if valid {
                digits.push(c);
                text.push(c);
                self.bump();
            } else if c == '_' {
                self.bump();
            } else {
                break;
            }
        }
        if digits.is_empty() {
            return Err(Diagnostic::error(
                "expected digits after numeric base prefix",
                self.here_span(),
            ));
        }

        let mut is_float = false;
        if base == 10 {
            if self.peek() == Some('.') && self.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
                is_float = true;
                text.push('.');
                self.bump();
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        text.push(c);
                        self.bump();
                    } else if c == '_' {
                        self.bump();
                    } else {
                        break;
                    }
                }
            }
            if matches!(self.peek(), Some('e') | Some('E')) {
                let next = self.peek_at(1);
                let sign_digit = matches!(next, Some('+') | Some('-'))
                    && self.peek_at(2).is_some_and(|c| c.is_ascii_digit());
                let plain_digit = next.is_some_and(|c| c.is_ascii_digit());
                if sign_digit || plain_digit {
                    is_float = true;
                    text.push('e');
                    self.bump();
                    if let Some(sign @ ('+' | '-')) = self.peek() {
                        text.push(sign);
                        self.bump();
                    }
                    while let Some(c) = self.peek() {
                        if c.is_ascii_digit() {
                            text.push(c);
                            self.bump();
                        } else if c == '_' {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                }
            }
        }

        let mut suffix = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == '_' {
                suffix.push(c);
                self.bump();
            } else {
                break;
            }
        }

        let suffix = if suffix.is_empty() {
            None
        } else {
            Some(suffix)
        };
        if let Some(sfx) = &suffix {
            let valid = matches!(
                sfx.as_str(),
                "i8" | "i16"
                    | "i32"
                    | "i64"
                    | "i128"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "u128"
                    | "usize"
                    | "isize"
                    | "f32"
                    | "f64"
            );
            if !valid {
                return Err(Diagnostic::error(
                    format!("invalid numeric suffix `{}`", sfx),
                    self.here_span(),
                ));
            }
            if matches!(sfx.as_str(), "f32" | "f64") {
                is_float = true;
            }
        }

        let clean: String = text.chars().filter(|c| *c != '_').collect();
        if is_float {
            let value: f64 = clean
                .parse()
                .map_err(|_| Diagnostic::error("invalid float literal", self.here_span()))?;
            Ok(TokenKind::Float { value, suffix })
        } else {
            let (radix, body) = if let Some(rest) = clean.strip_prefix("0x") {
                (16, rest)
            } else if let Some(rest) = clean.strip_prefix("0b") {
                (2, rest)
            } else if let Some(rest) = clean.strip_prefix("0o") {
                (8, rest)
            } else {
                (10, clean.as_str())
            };
            let value = u128::from_str_radix(body, radix)
                .map_err(|_| Diagnostic::error("integer literal out of range", self.here_span()))?;
            Ok(TokenKind::Int { value, suffix })
        }
    }

    fn lex_string(&mut self) -> Result<TokenKind> {
        self.bump(); // opening quote
        let mut value = String::new();
        loop {
            match self.bump() {
                Some('"') => break,
                Some('\\') => value.push(self.lex_escape()?),
                Some(c) => value.push(c),
                None => {
                    return Err(Diagnostic::error(
                        "unterminated string literal",
                        self.here_span(),
                    ))
                }
            }
        }
        Ok(TokenKind::Str(value))
    }

    fn lex_quote(&mut self) -> Result<TokenKind> {
        // Distinguish char literals from lifetimes: 'a' vs 'a
        self.bump(); // '
        match self.peek() {
            Some('\\') => {
                self.bump();
                let value = self.lex_escape()?;
                if self.peek() != Some('\'') {
                    return Err(Diagnostic::error(
                        "unterminated character literal",
                        self.here_span(),
                    ));
                }
                self.bump();
                Ok(TokenKind::Char(value))
            }
            Some(c) if self.peek_at(1) == Some('\'') => {
                self.bump();
                self.bump();
                Ok(TokenKind::Char(c))
            }
            Some(c) if is_ident_start(c) => {
                let mut name = String::new();
                while let Some(ch) = self.peek() {
                    if is_ident_continue(ch) {
                        name.push(ch);
                        self.bump();
                    } else {
                        break;
                    }
                }
                Ok(TokenKind::Lifetime(name))
            }
            _ => Err(Diagnostic::error(
                "invalid character literal or lifetime",
                self.here_span(),
            )),
        }
    }

    fn lex_escape(&mut self) -> Result<char> {
        let span = self.here_span();
        match self.bump() {
            Some('n') => Ok('\n'),
            Some('r') => Ok('\r'),
            Some('t') => Ok('\t'),
            Some('\\') => Ok('\\'),
            Some('\'') => Ok('\''),
            Some('"') => Ok('"'),
            Some('0') => Ok('\0'),
            Some('x') => {
                let mut digits = String::new();
                for _ in 0..2 {
                    match self.bump() {
                        Some(c) if c.is_ascii_hexdigit() => digits.push(c),
                        _ => return Err(Diagnostic::error("invalid \\x escape", span)),
                    }
                }
                let value =
                    u8::from_str_radix(&digits, 16).map_err(|_| Diagnostic::error("invalid \\x escape", span))?;
                Ok(value as char)
            }
            Some('u') => {
                if self.bump() != Some('{') {
                    return Err(Diagnostic::error("expected `{` after \\u", span));
                }
                let mut digits = String::new();
                while let Some(c) = self.peek() {
                    if c == '}' {
                        self.bump();
                        break;
                    }
                    if c.is_ascii_hexdigit() {
                        digits.push(c);
                        self.bump();
                    } else {
                        return Err(Diagnostic::error("invalid \\u escape", span));
                    }
                }
                let value = u32::from_str_radix(&digits, 16)
                    .map_err(|_| Diagnostic::error("invalid \\u escape", span))?;
                char::from_u32(value)
                    .ok_or_else(|| Diagnostic::error("invalid unicode scalar value", span))
            }
            _ => Err(Diagnostic::error("invalid escape sequence", span)),
        }
    }

    fn skip_trivia(&mut self) -> Result<()> {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.bump();
                }
                Some('/') if self.peek_at(1) == Some('/') => {
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                Some('/') if self.peek_at(1) == Some('*') => {
                    let start = self.here_span();
                    self.bump();
                    self.bump();
                    let mut depth = 1usize;
                    while depth > 0 {
                        match (self.peek(), self.peek_at(1)) {
                            (Some('/'), Some('*')) => {
                                self.bump();
                                self.bump();
                                depth += 1;
                            }
                            (Some('*'), Some('/')) => {
                                self.bump();
                                self.bump();
                                depth -= 1;
                            }
                            (Some(_), _) => {
                                self.bump();
                            }
                            (None, _) => {
                                return Err(Diagnostic::error("unterminated block comment", start))
                            }
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    fn here_span(&self) -> Span {
        Span::new(self.pos, self.pos + 1, self.line, self.col)
    }
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_ident_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn keyword(name: &str) -> Option<TokenKind> {
    use TokenKind::*;
    Some(match name {
        "let" => KwLet,
        "mut" => KwMut,
        "fn" => KwFn,
        "struct" => KwStruct,
        "enum" => KwEnum,
        "impl" => KwImpl,
        "extend" => KwExtend,
        "trait" => KwTrait,
        "with" => KwWith,
        "mod" => KwMod,
        "use" => KwUse,
        "pub" => KwPub,
        "const" => KwConst,
        "type" => KwType,
        "match" => KwMatch,
        "when" => KwWhen,
        "if" => KwIf,
        "else" => KwElse,
        "while" => KwWhile,
        "loop" => KwLoop,
        "for" => KwFor,
        "in" => KwIn,
        "return" => KwReturn,
        "break" => KwBreak,
        "continue" => KwContinue,
        "defer" => KwDefer,
        "as" => KwAs,
        "self" => KwSelf,
        "Self" => KwSelfTy,
        "true" => KwTrue,
        "false" => KwFalse,
        "unsafe" => KwUnsafe,
        "comptime" => KwComptime,
        "async" => KwAsync,
        "await" => KwAwait,
        "where" => KwWhere,
        "crate" => KwCrate,
        "super" => KwSuper,
        "static" => KwStatic,
        "move" => KwMove,
        "class" => KwClass,
        "extern" => KwExtern,
        "dyn" => KwDyn,
        "macro" => KwMacro,
        "macro_rules" => KwMacroRules,
        "_" => Underscore,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        Lexer::new(src)
            .tokenize()
            .unwrap()
            .into_iter()
            .map(|t| t.kind)
            .collect()
    }

    #[test]
    fn skips_utf8_bom() {
        let k = kinds("\u{feff}fn main() {}");
        assert_eq!(k[0], TokenKind::KwFn);
        assert_eq!(k[1], TokenKind::Ident("main".into()));
    }

    #[test]
    fn lexes_a_function() {
        let k = kinds("fn add(a: i32, b: i32) -> i32 { a + b }");
        assert_eq!(k[0], TokenKind::KwFn);
        assert_eq!(k[1], TokenKind::Ident("add".into()));
        assert!(k.contains(&TokenKind::Arrow));
        assert_eq!(k.last(), Some(&TokenKind::Eof));
    }

    #[test]
    fn lexes_numbers() {
        let k = kinds("10 0xFF 0b1010 1.5 2e10 42u64 1.0f32");
        assert_eq!(k[0], TokenKind::Int { value: 10, suffix: None });
        assert_eq!(k[1], TokenKind::Int { value: 255, suffix: None });
        assert_eq!(k[2], TokenKind::Int { value: 10, suffix: None });
        assert_eq!(k[3], TokenKind::Float { value: 1.5, suffix: None });
        assert_eq!(k[4], TokenKind::Float { value: 2e10, suffix: None });
        assert_eq!(k[5], TokenKind::Int { value: 42, suffix: Some("u64".into()) });
        assert_eq!(k[6], TokenKind::Float { value: 1.0, suffix: Some("f32".into()) });
    }

    #[test]
    fn lexes_range_vs_float() {
        let k = kinds("0..10 1.5..=2.5");
        assert_eq!(k[1], TokenKind::DotDot);
        assert_eq!(k[4], TokenKind::DotDotEq);
    }

    #[test]
    fn lexes_strings_and_chars() {
        let k = kinds("\"hi\\n\" 'x' '\\n' 'a");
        assert_eq!(k[0], TokenKind::Str("hi\n".into()));
        assert_eq!(k[1], TokenKind::Char('x'));
        assert_eq!(k[2], TokenKind::Char('\n'));
        assert_eq!(k[3], TokenKind::Lifetime("a".into()));
    }

    #[test]
    fn lexes_new_syntax_keywords() {
        let k = kinds("@test when extend with");
        assert_eq!(
            k,
            vec![
                TokenKind::At,
                TokenKind::Ident("test".into()),
                TokenKind::KwWhen,
                TokenKind::KwExtend,
                TokenKind::KwWith,
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn lexes_comments() {
        let k = kinds("// hi\n/* multi /* nested */ */ 1");
        assert_eq!(k[0], TokenKind::Int { value: 1, suffix: None });
        assert_eq!(k[1], TokenKind::Eof);
    }

    #[test]
    fn lexes_method_calls_and_generics() {
        let k = kinds("x.foo::<i32>() >> 2");
        assert!(k.contains(&TokenKind::ColonColon));
        assert!(k.contains(&TokenKind::Shr));
    }
}
