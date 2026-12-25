//! Token-based source formatter for Iron.
//!
//! The formatter preserves comments and ordinary line structure while
//! normalizing indentation and spacing. It is intentionally lexer-level so it
//! can format token-tree macro bodies and incomplete declarations that the
//! parser would otherwise reject.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokKind {
    Word,
    StringLit,
    CharLit,
    LineComment,
    BlockComment,
    Punct,
}

#[derive(Clone, Debug)]
struct Tok {
    kind: TokKind,
    text: String,
    newlines_before: usize,
    space_before: bool,
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_ident_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn tokenize(src: &str) -> Vec<Tok> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut newlines = 0usize;
    let mut space = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\r' {
            i += 1;
            continue;
        }
        if c == '\n' {
            newlines += 1;
            space = false;
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            space = true;
            i += 1;
            continue;
        }
        let start = i;
        let kind;
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' && chars[i] != '\r' {
                i += 1;
            }
            kind = TokKind::LineComment;
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            let mut depth = 1usize;
            while i < chars.len() && depth > 0 {
                if i + 1 < chars.len() && chars[i] == '/' && chars[i + 1] == '*' {
                    depth += 1;
                    i += 2;
                } else if i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            kind = TokKind::BlockComment;
        } else if c == '"' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                } else if chars[i] == '"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            kind = TokKind::StringLit;
        } else if c == 'c' && i + 1 < chars.len() && chars[i + 1] == '"' {
            i += 2;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                } else if chars[i] == '"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            kind = TokKind::StringLit;
        } else if c == '\'' {
            i += 1;
            if i < chars.len() && chars[i] == '\\' {
                i += 1;
                if i < chars.len() && chars[i] == 'u' && i + 1 < chars.len() && chars[i + 1] == '{' {
                    i += 2;
                    while i < chars.len() && chars[i] != '}' {
                        i += 1;
                    }
                    if i < chars.len() {
                        i += 1;
                    }
                } else if i < chars.len() {
                    if chars[i] == 'x' {
                        i = (i + 3).min(chars.len());
                    } else {
                        i += 1;
                    }
                }
                if i < chars.len() && chars[i] == '\'' {
                    i += 1;
                }
                kind = TokKind::CharLit;
            } else if i + 1 < chars.len() && chars[i + 1] == '\'' {
                i += 2;
                kind = TokKind::CharLit;
            } else {
                // Lifetime token.
                while i < chars.len() && is_ident_continue(chars[i]) {
                    i += 1;
                }
                kind = TokKind::Word;
            }
        } else if is_ident_start(c) {
            i += 1;
            while i < chars.len() && is_ident_continue(chars[i]) {
                i += 1;
            }
            kind = TokKind::Word;
        } else if c.is_ascii_digit() {
            i += 1;
            if c == '0' && i < chars.len() && matches!(chars[i], 'x' | 'X' | 'b' | 'B' | 'o' | 'O') {
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
            } else {
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                    i += 1;
                }
                if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                    i += 1;
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                        i += 1;
                    }
                }
                if i < chars.len() && matches!(chars[i], 'e' | 'E') {
                    i += 1;
                    if i < chars.len() && matches!(chars[i], '+' | '-') {
                        i += 1;
                    }
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                        i += 1;
                    }
                }
                while i < chars.len() && (chars[i].is_ascii_alphabetic() || chars[i].is_ascii_digit() || chars[i] == '_') {
                    i += 1;
                }
            }
            kind = TokKind::Word;
        } else {
            let rest: String = chars[i..].iter().take(3).collect();
            let multi = [
                "<<=", ">>=", "..=", "...", "::", "->", "=>", "==", "!=", "<=", ">=", "&&", "||",
                "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<", ">>", "..",
            ];
            let mut len = 1usize;
            for op in multi {
                if rest.starts_with(op) {
                    len = op.len();
                    break;
                }
            }
            i += len;
            kind = TokKind::Punct;
        }
        out.push(Tok {
            kind,
            text: chars[start..i].iter().collect(),
            newlines_before: newlines,
            space_before: space,
        });
        newlines = 0;
        space = false;
    }
    out
}

struct Printer {
    out: String,
    line: String,
    indent: usize,
    paren_depth: usize,
    bracket_depth: usize,
    prev: Option<(TokKind, String)>,
}

impl Printer {
    fn new() -> Self {
        Self {
            out: String::new(),
            line: String::new(),
            indent: 0,
            paren_depth: 0,
            bracket_depth: 0,
            prev: None,
        }
    }

    fn flush_line(&mut self) {
        let text = self.line.trim_end().to_string();
        if !text.is_empty() {
            self.out.push_str(&text);
        }
        self.out.push('\n');
        self.line.clear();
    }

    fn blank_line(&mut self) {
        if !self.line.trim().is_empty() {
            self.flush_line();
        }
        if !self.out.is_empty() && !self.out.ends_with("\n\n") {
            self.out.push('\n');
        }
    }

    fn indent_str(&self) -> String {
        let continuation = if self.paren_depth + self.bracket_depth > 0 {
            self.indent + 1
        } else {
            self.indent
        };
        "    ".repeat(continuation)
    }

    fn ensure_indent(&mut self) {
        if self.line.is_empty() {
            self.line.push_str(&self.indent_str());
        }
    }

    fn push_token(&mut self, tok: &Tok, need_space: bool) {
        let fresh_line = self.line.is_empty();
        self.ensure_indent();
        if need_space && !fresh_line && !self.line.ends_with(' ') {
            self.line.push(' ');
        }
        self.line.push_str(&tok.text);
    }

    fn space_before_next(&mut self) {
        if !self.line.is_empty() && !self.line.ends_with(' ') {
            self.line.push(' ');
        }
    }
}

fn is_word_like(kind: TokKind) -> bool {
    matches!(kind, TokKind::Word | TokKind::StringLit | TokKind::CharLit)
}

fn is_binary_symbol(text: &str) -> bool {
    matches!(
        text,
        "=" | "+="
            | "-="
            | "*="
            | "/="
            | "%="
            | "&="
            | "|="
            | "^="
            | "<<="
            | ">>="
            | "=="
            | "!="
            | "<="
            | ">="
            | "&&"
            | "||"
            | "+"
            | "-"
            | "*"
            | "/"
            | "%"
            | "&"
            | "|"
            | "^"
            | "->"
            | "=>"
    )
}

fn is_control_keyword(text: &str) -> bool {
    matches!(
        text,
        "if" | "while" | "for" | "when" | "match" | "return" | "in" | "where" | "as" | "else"
            | "let" | "mut" | "fn" | "struct" | "enum" | "extend" | "trait" | "impl" | "const"
            | "type" | "use" | "mod" | "pub" | "extern" | "unsafe" | "defer" | "move" | "ref"
    )
}

fn needs_space(prev: Option<&(TokKind, String)>, cur: &Tok) -> bool {
    let Some((pk, pt)) = prev else {
        return false;
    };
    if cur.kind == TokKind::Punct {
        match cur.text.as_str() {
            "(" | ")" | "[" | "]" | "." | "::" | "," | ";" | "?" | "!" | "@" | "$" => {
                return false
            }
            ":" => return false,
            "{" => return true,
            "}" => return false,
            ".." | "..=" | "..." => return false,
            ">" | "<" => return cur.space_before,
            _ => {
                if cur.text == "&" || cur.text == "*" || cur.text == "-" || cur.text == "+" {
                    let unary = matches!(
                        pt.as_str(),
                        "" | "(" | "[" | "{" | "," | ":" | "=" | "->" | "=>" | "." | "::"
                            | "&&" | "||" | "+" | "-" | "*" | "/" | "%" | "!" | "&" | "|" | "^"
                            | "==" | "!=" | "<" | "<=" | ">" | ">=" | "return" | "let" | "in"
                    );
                    return !unary;
                }
                return is_binary_symbol(&cur.text);
            }
        }
    }
    if cur.kind == TokKind::StringLit || cur.kind == TokKind::CharLit {
        return is_word_like(*pk) || matches!(pt.as_str(), ")" | "]" | "}");
    }
    if is_word_like(cur.kind) {
        if !is_word_like(*pk) && !matches!(pt.as_str(), ")" | "]" | "}" | "!") {
            return false;
        }
        if pt == "!" {
            return true;
        }
        if is_control_keyword(&cur.text) && pt == "(" {
            return false;
        }
        return true;
    }
    false
}

/// Format an Iron source string.
pub fn format_source(src: &str) -> String {
    let tokens = tokenize(src);
    let mut p = Printer::new();
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.newlines_before >= 2 {
            if !p.line.trim().is_empty() {
                p.flush_line();
            }
            p.blank_line();
        } else if tok.newlines_before > 0
            && !p.line.trim().is_empty()
            && tok.kind != TokKind::LineComment
            && tok.text != "{"
            && !matches!(
                p.prev.as_ref().map(|(_, t)| t.as_str()),
                Some("(" | "[" | "," | "=" | "+" | "-" | "*" | "/" | "%" | "&&" | "||" | "." | "::" | "->" | "=>" | ":")
            )
        {
            p.flush_line();
        }
        match tok.kind {
            TokKind::LineComment => {
                if !p.line.trim().is_empty() {
                    p.space_before_next();
                }
                p.ensure_indent();
                p.line.push_str(&tok.text);
                p.flush_line();
                p.prev = Some((tok.kind, tok.text.clone()));
                i += 1;
                continue;
            }
            TokKind::BlockComment => {
                if !p.line.trim().is_empty() {
                    p.space_before_next();
                }
                p.ensure_indent();
                p.line.push_str(&tok.text);
                p.prev = Some((tok.kind, tok.text.clone()));
                i += 1;
                continue;
            }
            _ => {}
        }
        if tok.kind == TokKind::Punct && tok.text == "{" {
            if tokens.get(i + 1).map(|t| t.text.as_str()) == Some("}") {
                p.push_token(tok, true);
                p.line.push('}');
                p.prev = Some((TokKind::Punct, "}".into()));
                i += 2;
                continue;
            }
            p.push_token(tok, true);
            p.flush_line();
            p.indent += 1;
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == "}" {
            p.indent = p.indent.saturating_sub(1);
            if !p.line.trim().is_empty() {
                p.flush_line();
            }
            p.push_token(tok, false);
            let next_text = tokens.get(i + 1).map(|t| t.text.as_str());
            if matches!(next_text, Some("else") | Some(";") | Some(",") | Some(")") | Some("]") | Some(".") | Some("?")) {
                p.space_before_next();
            } else {
                p.flush_line();
            }
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == "(" {
            p.push_token(tok, false);
            p.paren_depth += 1;
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == ")" {
            p.paren_depth = p.paren_depth.saturating_sub(1);
            p.push_token(tok, false);
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == "[" {
            p.push_token(tok, false);
            p.bracket_depth += 1;
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == "]" {
            p.bracket_depth = p.bracket_depth.saturating_sub(1);
            p.push_token(tok, false);
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == ";" {
            p.push_token(tok, false);
            if p.paren_depth == 0 && p.bracket_depth == 0 {
                p.flush_line();
            } else {
                p.space_before_next();
            }
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == "," {
            p.push_token(tok, false);
            let next_newline = tokens
                .get(i + 1)
                .map(|t| t.newlines_before > 0)
                .unwrap_or(false);
            if next_newline {
                p.flush_line();
            } else {
                p.space_before_next();
            }
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == ":" {
            p.push_token(tok, false);
            if tokens.get(i + 1).map(|t| t.text.as_str()) != Some(":") {
                p.space_before_next();
            }
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == "::" {
            p.push_token(tok, false);
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == "." {
            p.push_token(tok, false);
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == "@" {
            p.push_token(tok, false);
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == "$" {
            p.push_token(tok, false);
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && tok.text == "!" {
            p.push_token(tok, false);
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && (tok.text == ".." || tok.text == "..=" || tok.text == "...") {
            p.push_token(tok, false);
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        if tok.kind == TokKind::Punct && (tok.text == "<" || tok.text == ">") {
            let next = tokens.get(i + 1);
            let comparison = tok.space_before
                || next
                    .map(|n| {
                        n.space_before
                            || n.text
                                .chars()
                                .next()
                                .map(|c| c.is_ascii_digit())
                                .unwrap_or(false)
                    })
                    .unwrap_or(false);
            p.push_token(tok, comparison);
            if comparison {
                p.space_before_next();
            }
            p.prev = Some((tok.kind, tok.text.clone()));
            i += 1;
            continue;
        }
        let want_space = needs_space(p.prev.as_ref(), tok);
        let unary = matches!(tok.text.as_str(), "&" | "*" | "-" | "+")
            && matches!(
                p.prev.as_ref().map(|(_, t)| t.as_str()),
                None | Some(
                    "(" | "[" | "{" | "," | ":" | "=" | "->" | "=>" | "." | "::"
                        | "&&" | "||" | "!" | "<" | ">" | "==" | "!=" | "<=" | ">="
                        | "return" | "let" | "in" | "mut"
                )
            );
        p.push_token(tok, want_space);
        if tok.kind == TokKind::Punct && is_binary_symbol(&tok.text) && !unary {
            p.space_before_next();
        }
        p.prev = Some((tok.kind, tok.text.clone()));
        i += 1;
    }
    if !p.line.trim().is_empty() {
        p.flush_line();
    }
    // Trim trailing blank lines but keep a final newline.
    while p.out.ends_with("\n\n") {
        p.out.pop();
    }
    if !p.out.is_empty() && !p.out.ends_with('\n') {
        p.out.push('\n');
    }
    p.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_basic_function() {
        let src = "fn main(){let x=1+2;if x>2{println!(\"{}\",x);}else{println!(\"no\");}}";
        let formatted = format_source(src);
        assert!(formatted.contains("fn main() {"));
        assert!(formatted.contains("let x = 1 + 2;"));
        assert!(formatted.contains("if x > 2 {"));
        assert!(formatted.ends_with("}\n"));
        assert_eq!(formatter_idempotent(src), formatted);
    }

    #[test]
    fn preserves_comments_and_attributes() {
        let src = "@test\n// docs\nfn f(){let s=\"a // b\";/* block */println!(\"{}\",s);}";
        let formatted = format_source(src);
        assert!(formatted.contains("@test"));
        assert!(formatted.contains("// docs"));
        assert!(formatted.contains("\"a // b\""));
        assert!(formatted.contains("/* block */"));
        assert_eq!(formatter_idempotent(src), formatted);
    }

    #[test]
    fn preserves_generics_and_closures() {
        let src = "fn apply(f:fn(i32)->i32,x:i32)->i32{f(x)}fn main(){let a=Vec::<i32>::new();let f=fn(v:i32){v+1};let r=&mut a;let e=1.0e-22;}";
        let formatted = format_source(src);
        assert!(formatted.contains("fn apply(f: fn(i32) -> i32, x: i32) -> i32 {"));
        assert!(formatted.contains("Vec::<i32>::new()"));
        assert!(formatted.contains("&mut a"));
        assert!(formatted.contains("1.0e-22"));
        assert_eq!(formatter_idempotent(src), formatted);
    }

    fn formatter_idempotent(src: &str) -> String {
        let once = format_source(src);
        let twice = format_source(&once);
        assert_eq!(once, twice, "formatter was not idempotent");
        once
    }
}
