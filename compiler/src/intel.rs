//! Semantic information collected by the checker for editor tooling
//! (hover, completion, signature help). Consumed by the analyzer server.

use crate::token::Span;

#[derive(Clone, Debug, Default)]
pub struct SemanticInfo {
    pub hovers: Vec<SymbolHover>,
    pub bindings: Vec<BindingInfo>,
    pub expr_types: Vec<ExprTypeInfo>,
    pub calls: Vec<CallInfo>,
    pub project_items: Vec<ItemInfo>,
    pub members: Vec<TypeMembers>,
    pub enum_variants: Vec<EnumVariants>,
    /// Go-to-definition links from usage identifiers to declaration sites.
    pub defs: Vec<DefInfo>,
}

#[derive(Clone, Debug)]
pub struct DefInfo {
    /// Module containing the usage identifier.
    pub module: String,
    /// Span of the usage identifier in the active file.
    pub span: Span,
    /// File containing the declaration.
    pub file: String,
    /// Span of the declaration's name in `file`.
    pub target_span: Span,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug)]
pub struct SymbolHover {
    pub module: String,
    pub span: Span,
    pub kind: String,
    pub title: String,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct BindingInfo {
    pub module: String,
    pub name: String,
    pub ty: String,
    pub mutable: bool,
    pub is_param: bool,
    pub span: Span,
    pub scope: Span,
}

#[derive(Clone, Debug)]
pub struct ExprTypeInfo {
    pub module: String,
    pub span: Span,
    pub ty: String,
}

#[derive(Clone, Debug)]
pub struct CallInfo {
    pub module: String,
    /// The full call expression.
    pub span: Span,
    /// The name / callee token used to locate the opening parenthesis.
    pub name_span: Span,
    pub name: String,
    pub params: Vec<String>,
    pub ret: String,
    pub receiver: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ItemInfo {
    pub label: String,
    pub path: String,
    pub kind: String,
    pub detail: String,
    pub documentation: String,
    /// Whether the item is visible outside its defining module.
    pub is_pub: bool,
}

#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub name: String,
    pub ty: String,
}

#[derive(Clone, Debug)]
pub struct MethodInfo {
    pub name: String,
    pub params: Vec<String>,
    pub ret: String,
    pub receiver: String,
    pub detail: String,
    pub documentation: String,
}

#[derive(Clone, Debug)]
pub struct TypeMembers {
    pub ty: String,
    pub fields: Vec<FieldInfo>,
    pub methods: Vec<MethodInfo>,
}

#[derive(Clone, Debug)]
pub struct EnumVariants {
    /// Short enum name (e.g. `NetworkStatus`).
    pub name: String,
    /// Fully qualified name (e.g. `models::NetworkStatus`).
    pub path: String,
    pub variants: Vec<String>,
}

/// Strip any number of `&`, `&mut ` prefixes from a type display string.
pub fn strip_refs(mut ty: &str) -> &str {
    loop {
        let t = ty.trim();
        if let Some(rest) = t.strip_prefix("&mut ") {
            ty = rest;
        } else if let Some(rest) = t.strip_prefix('&') {
            ty = rest;
        } else {
            return t;
        }
    }
}

fn generic_args(ty: &str, name: &str) -> Option<Vec<String>> {
    let t = strip_refs(ty);
    let rest = t.strip_prefix(name)?.strip_prefix('<')?.strip_suffix('>')?;
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in rest.chars() {
        match c {
            '<' | '(' | '[' => {
                depth += 1;
                current.push(c);
            }
            '>' | ')' | ']' => {
                depth -= 1;
                current.push(c);
            }
            ',' if depth == 0 => {
                parts.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    Some(parts)
}

fn method(receiver: &str, name: &str, params: &[&str], ret: &str, doc: &str) -> MethodInfo {
    let params: Vec<String> = params.iter().map(|s| s.to_string()).collect();
    MethodInfo {
        name: name.to_string(),
        ret: ret.to_string(),
        detail: format!("fn {}({}) -> {}", name, params.join(", "), ret),
        params,
        receiver: receiver.to_string(),
        documentation: doc.to_string(),
    }
}

/// Built-in methods for primitive/built-in receiver types (`String`, `str`,
/// `Vec<T>`, `HashMap<K, V>`, arrays, slices). Returns `None` for other types.
pub fn builtin_members(ty: &str) -> Option<TypeMembers> {
    let receiver = strip_refs(ty);
    let mut methods = Vec::new();
    if receiver == "String" {
        methods.push(method(receiver, "len", &[], "usize", "Byte length of the string."));
        methods.push(method(receiver, "is_empty", &[], "bool", "True when the string has length 0."));
        methods.push(method(receiver, "as_str", &[], "&str", "Borrow the contents as a string slice."));
        methods.push(method(receiver, "push_str", &["text: &str"], "()", "Append a string slice."));
        methods.push(method(receiver, "push", &["c: char"], "()", "Append a single character."));
        methods.push(method(receiver, "clear", &[], "()", "Remove all contents."));
        methods.push(method(receiver, "starts_with", &["prefix: &str"], "bool", "Check whether the string starts with the prefix."));
        methods.push(method(receiver, "ends_with", &["suffix: &str"], "bool", "Check whether the string ends with the suffix."));
        methods.push(method(receiver, "contains", &["needle: &str"], "bool", "Check whether the string contains the substring."));
        methods.push(method(receiver, "trim", &[], "&str", "Trim leading and trailing whitespace."));
        methods.push(method(receiver, "trim_start", &[], "&str", "Trim leading whitespace."));
        methods.push(method(receiver, "trim_end", &[], "&str", "Trim trailing whitespace."));
        methods.push(method(receiver, "find", &["needle: &str"], "i64", "Byte offset of the first occurrence, or -1."));
        methods.push(method(receiver, "rfind", &["needle: &str"], "i64", "Byte offset of the last occurrence, or -1."));
        methods.push(method(receiver, "slice", &["start: usize", "end: usize"], "&str", "Borrow a byte range, clamped to the string bounds."));
        methods.push(method(receiver, "substring", &["start: usize", "end: usize"], "String", "Copy a byte range into an owned string, clamped to bounds."));
        methods.push(method(receiver, "replace", &["from: &str", "to: &str"], "String", "Replace every occurrence of `from` with `to`."));
        methods.push(method(receiver, "repeat", &["count: usize"], "String", "Repeat the contents `count` times."));
        methods.push(method(receiver, "reverse", &[], "String", "Reverse the Unicode scalar values."));
        methods.push(method(receiver, "char_len", &[], "usize", "Number of Unicode scalar values."));
        methods.push(method(receiver, "char_at", &["index: usize"], "i64", "Unicode scalar value at a character index, or -1 when out of bounds."));
        methods.push(method(receiver, "byte_at", &["index: usize"], "u8", "Byte at a byte offset, or 0 when out of bounds."));
        methods.push(method(receiver, "to_uppercase", &[], "String", "Return an uppercase copy."));
        methods.push(method(receiver, "to_lowercase", &[], "String", "Return a lowercase copy."));
        methods.push(method(receiver, "clone", &[], "String", "Deep copy the string."));
        methods.push(method(receiver, "to_string", &[], "String", "Deep copy the string."));
    } else if receiver == "str" {
        methods.push(method(receiver, "len", &[], "usize", "Byte length of the slice."));
        methods.push(method(receiver, "is_empty", &[], "bool", "True when the slice has length 0."));
        methods.push(method(receiver, "to_string", &[], "String", "Copy the slice into an owned String."));
        methods.push(method(receiver, "starts_with", &["prefix: &str"], "bool", "Check whether the slice starts with the prefix."));
        methods.push(method(receiver, "ends_with", &["suffix: &str"], "bool", "Check whether the slice ends with the suffix."));
        methods.push(method(receiver, "contains", &["needle: &str"], "bool", "Check whether the slice contains the substring."));
        methods.push(method(receiver, "trim", &[], "&str", "Trim leading and trailing whitespace."));
        methods.push(method(receiver, "trim_start", &[], "&str", "Trim leading whitespace."));
        methods.push(method(receiver, "trim_end", &[], "&str", "Trim trailing whitespace."));
        methods.push(method(receiver, "find", &["needle: &str"], "i64", "Byte offset of the first occurrence, or -1."));
        methods.push(method(receiver, "rfind", &["needle: &str"], "i64", "Byte offset of the last occurrence, or -1."));
        methods.push(method(receiver, "slice", &["start: usize", "end: usize"], "&str", "Borrow a byte range, clamped to the string bounds."));
        methods.push(method(receiver, "substring", &["start: usize", "end: usize"], "String", "Copy a byte range into an owned string, clamped to bounds."));
        methods.push(method(receiver, "replace", &["from: &str", "to: &str"], "String", "Replace every occurrence of `from` with `to`."));
        methods.push(method(receiver, "repeat", &["count: usize"], "String", "Repeat the contents `count` times."));
        methods.push(method(receiver, "reverse", &[], "String", "Reverse the Unicode scalar values."));
        methods.push(method(receiver, "char_len", &[], "usize", "Number of Unicode scalar values."));
        methods.push(method(receiver, "char_at", &["index: usize"], "i64", "Unicode scalar value at a character index, or -1 when out of bounds."));
        methods.push(method(receiver, "byte_at", &["index: usize"], "u8", "Byte at a byte offset, or 0 when out of bounds."));
        methods.push(method(receiver, "to_uppercase", &[], "String", "Return an uppercase copy."));
        methods.push(method(receiver, "to_lowercase", &[], "String", "Return a lowercase copy."));
    } else if let Some(args) = generic_args(receiver, "Vec") {
        let elem = args.first().cloned().unwrap_or_else(|| "T".into());
        let opt = format!("Option<{}>", elem);
        methods.push(method(receiver, "push", &[&format!("value: {}", elem)], "()", "Append an element."));
        methods.push(method(receiver, "pop", &[], &opt, "Remove and return the last element."));
        methods.push(method(receiver, "get", &["index: usize"], &opt, "Copy the element at `index` (requires a Copy element type)."));
        methods.push(method(receiver, "first", &[], &opt, "Copy the first element (requires a Copy element type)."));
        methods.push(method(receiver, "last", &[], &opt, "Copy the last element (requires a Copy element type)."));
        methods.push(method(receiver, "insert", &["index: usize", &format!("value: {}", elem)], "()", "Insert an element at `index`."));
        methods.push(method(receiver, "remove", &["index: usize"], &elem, "Remove and return the element at `index`."));
        methods.push(method(receiver, "truncate", &["len: usize"], "()", "Shorten the vector to `len` elements."));
        methods.push(method(receiver, "reserve", &["additional: usize"], "()", "Reserve capacity for more elements."));
        methods.push(method(receiver, "clear", &[], "()", "Remove all elements."));
        methods.push(method(receiver, "len", &[], "usize", "Number of elements."));
        methods.push(method(receiver, "is_empty", &[], "bool", "True when the vector has no elements."));
        methods.push(method(receiver, "as_slice", &[], &format!("[{}]", elem), "Borrow the contents as a slice."));
    } else if let Some(args) = generic_args(receiver, "HashMap") {
        let key = args.first().cloned().unwrap_or_else(|| "K".into());
        let value = args.get(1).cloned().unwrap_or_else(|| "V".into());
        let opt = format!("Option<{}>", value);
        methods.push(method(receiver, "insert", &[&format!("key: {}", key), &format!("value: {}", value)], &opt, "Insert or replace a value; returns the previous value."));
        methods.push(method(receiver, "get", &[&format!("key: {}", key)], &opt, "Copy the value for `key` (requires a Copy value type)."));
        methods.push(method(receiver, "contains_key", &[&format!("key: {}", key)], "bool", "Check whether the map contains `key`."));
        methods.push(method(receiver, "remove", &[&format!("key: {}", key)], &opt, "Remove `key` and return its value."));
        methods.push(method(receiver, "len", &[], "usize", "Number of entries."));
        methods.push(method(receiver, "is_empty", &[], "bool", "True when the map has no entries."));
        methods.push(method(receiver, "clear", &[], "()", "Remove all entries."));
    } else if receiver.starts_with('[') && receiver.ends_with(']') {
        methods.push(method(receiver, "len", &[], "usize", "Number of elements."));
        methods.push(method(receiver, "is_empty", &[], "bool", "True when the slice has no elements."));
        if !receiver.contains(';') {
            methods.push(method(receiver, "to_string", &[], "String", "Owned string copy (string slices only)."));
        }
    } else {
        return None;
    }
    Some(TypeMembers {
        ty: receiver.to_string(),
        fields: Vec::new(),
        methods,
    })
}

/// Signature lookup for a built-in method; returns (parameter texts, doc).
pub fn builtin_method_signature(ty: &str, name: &str) -> Option<(Vec<String>, String)> {
    let members = builtin_members(ty)?;
    members
        .methods
        .into_iter()
        .find(|m| m.name == name)
        .map(|m| (m.params, m.documentation))
}
