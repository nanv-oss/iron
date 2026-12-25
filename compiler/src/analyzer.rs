//! Persistent analyzer server for editor integrations.
//!
//! `ironc --analyze-server` speaks newline-delimited JSON on stdin/stdout:
//!
//! Request:  {"id":1,"method":"analyze","root":"...","file":"...","text":"...","overrides":{...},"modulePaths":[...]}
//!           {"id":2,"method":"complete","root":"...","file":"...","text":"...","line":3,"column":5,"overrides":{...},"modulePaths":[...]}
//! Response: {"id":1,"diagnostics":[...],"model":{...}}
//!           {"id":2,"items":[{"label":"...","kind":"...","detail":"...","documentation":"..."}]}
//!
//! `analyze` runs the full Iron front end (with in-memory overrides for unsaved
//! editor buffers), collects diagnostics from the type/ownership checker and
//! the linter, and returns a semantic model (hovers, call signatures, project
//! items, members) for the requested file. `complete` produces completion items
//! at a position, including type-directed member completion after `.`.

use crate::checker;
use crate::diag::Diagnostic;
use crate::intel::*;
use crate::json::{self, Builder, Json};
use crate::linter;
use crate::module::{self, Module, ModuleTree};
use crate::parser;
use crate::token::Span;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

pub fn run_server() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match Json::parse(trimmed) {
            Ok(req) => handle_request(&req),
            Err(e) => format!("{{\"id\":0,\"error\":{}}}", json::quote(&format!("bad request: {}", e))),
        };
        if writeln!(out, "{}", response).is_err() {
            break;
        }
        let _ = out.flush();
    }
    0
}

fn analyze_with_placeholder(
    req: &Json,
    file: &Path,
    text: &str,
    cursor: usize,
    suffix: &str,
) -> Analysis {
    let c: Vec<char> = text.chars().collect();
    let at = cursor.min(c.len());
    let mut patched: String = c[..at].iter().collect();
    patched.push_str("__iron_complete");
    patched.push_str(suffix);
    patched.extend(c[at..].iter());
    analyze_request(req, Some((file.to_path_buf(), patched)))
}

/// Patch an incomplete expression at the cursor with a placeholder identifier.
/// If that does not parse (for example `let x = value.` missing a semicolon),
/// retry with a `;` after the placeholder.
fn analyze_patched_completion(req: &Json, file: &Path, text: &str, cursor: usize) -> Analysis {
    let first = analyze_with_placeholder(req, file, text, cursor, "");
    if first.active_module.is_some() {
        return first;
    }
    analyze_with_placeholder(req, file, text, cursor, ";")
}

pub fn handle_request(req: &Json) -> String {
    let id = req.get("id").and_then(|v| v.as_u32()).unwrap_or(0);
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    match method {
        "analyze" => {
            let result = analyze_request(req, None);
            build_analyze_response(id, &result)
        }
        "complete" => {
            let line = req.get("line").and_then(|v| v.as_u32()).unwrap_or(1);
            let column = req.get("column").and_then(|v| v.as_u32()).unwrap_or(1);
            let items = completion_items(req, line, column);
            build_items_response(id, &items)
        }
        "definition" => {
            let line = req.get("line").and_then(|v| v.as_u32()).unwrap_or(1);
            let column = req.get("column").and_then(|v| v.as_u32()).unwrap_or(1);
            let location = definition_location(req, line, column);
            build_definition_response(id, location)
        }
        "references" => {
            let line = req.get("line").and_then(|v| v.as_u32()).unwrap_or(1);
            let column = req.get("column").and_then(|v| v.as_u32()).unwrap_or(1);
            match reference_locations(req, line, column) {
                Some(locations) => build_locations_response(id, &locations),
                None => build_error_response(id, "no symbol at position"),
            }
        }
        "prepareRename" | "prepare_rename" => {
            let line = req.get("line").and_then(|v| v.as_u32()).unwrap_or(1);
            let column = req.get("column").and_then(|v| v.as_u32()).unwrap_or(1);
            build_prepare_rename_response(req, id, line, column)
        }
        "rename" => {
            let line = req.get("line").and_then(|v| v.as_u32()).unwrap_or(1);
            let column = req.get("column").and_then(|v| v.as_u32()).unwrap_or(1);
            let new_name = req.get("newName").and_then(|v| v.as_str()).unwrap_or("");
            match rename_edits(req, line, column, new_name) {
                Ok(edits) => build_rename_response(id, &edits),
                Err(message) => build_error_response(id, &message),
            }
        }
        "semanticTokens" | "semantic_tokens" => {
            let tokens = semantic_tokens(req);
            build_semantic_tokens_response(id, &tokens)
        }
        "format" => {
            let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let formatted = crate::formatter::format_source(text);
            format!(
                "{{\"id\":{},\"text\":{}}}",
                id,
                json::quote(&formatted)
            )
        }
        other => build_error_response(id, &format!("unknown method `{}`", other)),
    }
}

fn build_error_response(id: u32, message: &str) -> String {
    format!("{{\"id\":{},\"error\":{}}}", id, json::quote(message))
}

fn build_locations_response(id: u32, locations: &[OccurrenceOut]) -> String {
    let mut b = Builder::new();
    b.begin_obj();
    let mut first = true;
    b.kv_u32(&mut first, "id", id);
    b.raw(",\"locations\":");
    b.begin_arr();
    for (i, loc) in locations.iter().enumerate() {
        if i > 0 {
            b.raw(",");
        }
        b.begin_obj();
        let mut f = true;
        b.kv_str(&mut f, "file", &loc.file);
        b.kv_u32(&mut f, "line", loc.start.0);
        b.kv_u32(&mut f, "column", loc.start.1);
        b.kv_u32(&mut f, "endLine", loc.end.0);
        b.kv_u32(&mut f, "endColumn", loc.end.1);
        b.kv_str(&mut f, "name", &loc.name);
        b.kv_str(&mut f, "kind", &loc.kind);
        b.end_obj();
    }
    b.end_arr();
    b.end_obj();
    b.finish()
}

fn build_rename_response(id: u32, edits: &[RenameEditOut]) -> String {
    let mut b = Builder::new();
    b.begin_obj();
    let mut first = true;
    b.kv_u32(&mut first, "id", id);
    b.raw(",\"edits\":");
    b.begin_arr();
    for (i, edit) in edits.iter().enumerate() {
        if i > 0 {
            b.raw(",");
        }
        b.begin_obj();
        let mut f = true;
        b.kv_str(&mut f, "file", &edit.file);
        b.kv_u32(&mut f, "line", edit.start.0);
        b.kv_u32(&mut f, "column", edit.start.1);
        b.kv_u32(&mut f, "endLine", edit.end.0);
        b.kv_u32(&mut f, "endColumn", edit.end.1);
        b.kv_str(&mut f, "newText", &edit.new_text);
        b.end_obj();
    }
    b.end_arr();
    b.end_obj();
    b.finish()
}

fn build_prepare_rename_response(req: &Json, id: u32, line: u32, column: u32) -> String {
    if let Some(loc) = prepare_rename_occurrence(req, line, column) {
        let mut b = Builder::new();
        b.begin_obj();
        let mut f = true;
        b.kv_u32(&mut f, "id", id);
        b.raw(",\"range\":");
        b.begin_obj();
        let mut r = true;
        b.kv_u32(&mut r, "line", loc.start.0);
        b.kv_u32(&mut r, "column", loc.start.1);
        b.kv_u32(&mut r, "endLine", loc.end.0);
        b.kv_u32(&mut r, "endColumn", loc.end.1);
        b.end_obj();
        b.kv_str(&mut f, "name", &loc.name);
        b.end_obj();
        b.finish()
    } else {
        let mut b = Builder::new();
        b.begin_obj();
        let mut f = true;
        b.kv_u32(&mut f, "id", id);
        b.kv_raw(&mut f, "range", "null");
        b.end_obj();
        b.finish()
    }
}

fn build_semantic_tokens_response(id: u32, tokens: &[SemTok]) -> String {
    let mut b = Builder::new();
    b.begin_obj();
    let mut first = true;
    b.kv_u32(&mut first, "id", id);
    b.raw(",\"tokens\":");
    b.begin_arr();
    for (i, tok) in tokens.iter().enumerate() {
        if i > 0 {
            b.raw(",");
        }
        b.begin_obj();
        let mut f = true;
        b.kv_u32(&mut f, "line", tok.line);
        b.kv_u32(&mut f, "column", tok.col);
        b.kv_u32(&mut f, "length", tok.len);
        b.kv_str(&mut f, "type", &tok.ty);
        b.raw(",\"modifiers\":[]");
        b.end_obj();
    }
    b.end_arr();
    b.end_obj();
    b.finish()
}

// ---------------------------------------------------------------------------
// Paths and positions
// ---------------------------------------------------------------------------

fn normalize(path: &Path) -> PathBuf {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = canon.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{}", rest))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        canon
    }
}

fn overrides_from(req: &Json) -> HashMap<PathBuf, String> {
    let mut map = HashMap::new();
    if let Some(Json::Obj(pairs)) = req.get("overrides") {
        for (k, v) in pairs {
            if let Some(text) = v.as_str() {
                map.insert(normalize(Path::new(k)), text.to_string());
            }
        }
    }
    map
}

fn module_paths_from(req: &Json) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for key in ["modulePaths", "module_paths"] {
        if let Some(Json::Arr(items)) = req.get(key) {
            for item in items {
                if let Some(path) = item.as_str() {
                    out.push(PathBuf::from(path));
                }
            }
        }
    }
    out
}

/// 0-based char offset for a 1-based (line, char column).
fn char_offset(source: &str, line: u32, col: u32) -> usize {
    let mut cur_line = 1u32;
    let mut cur_col = 1u32;
    for (offset, c) in source.chars().enumerate() {
        if cur_line == line && cur_col == col {
            return offset;
        }
        if c == '\n' {
            cur_line += 1;
            cur_col = 1;
        } else {
            cur_col += 1;
        }
    }
    source.chars().count()
}

fn line_col_at(source: &str, offset: usize) -> (u32, u32) {
    let mut line = 1u32;
    let mut col = 1u32;
    for (i, c) in source.chars().enumerate() {
        if i >= offset {
            break;
        }
        if c == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn span_bounds(source: &str, span: Span) -> Option<(usize, usize)> {
    if span.line == 0 {
        return None;
    }
    let start = char_offset(source, span.line, span.col);
    let len = span.end.saturating_sub(span.start);
    Some((start, start + len))
}

// ---------------------------------------------------------------------------
// Analysis
// ---------------------------------------------------------------------------

struct Analysis {
    diagnostics: Vec<DiagOut>,
    info: SemanticInfo,
    active_module: Option<String>,
    active_file: String,
    /// All module keys whose spans live in the active file (including inline
    /// modules nested inside the active file module).
    active_modules: HashSet<String>,
    active_source: String,
    /// Module key -> normalized source file path.
    module_files: HashMap<String, String>,
    /// Normalized source path -> source text.
    file_sources: HashMap<String, String>,
    ok: bool,
}

struct DefOut {
    file: String,
    start: (u32, u32),
    end: (u32, u32),
}

fn build_definition_response(id: u32, location: Option<DefOut>) -> String {
    let mut b = Builder::new();
    b.begin_obj();
    let mut first = true;
    b.kv_u32(&mut first, "id", id);
    match location {
        Some(loc) => {
            b.raw(",\"location\":");
            b.begin_obj();
            let mut f = true;
            b.kv_str(&mut f, "file", &loc.file);
            b.kv_u32(&mut f, "line", loc.start.0);
            b.kv_u32(&mut f, "column", loc.start.1);
            b.kv_u32(&mut f, "endLine", loc.end.0);
            b.kv_u32(&mut f, "endColumn", loc.end.1);
            b.end_obj();
        }
        None => {
            b.raw(",\"location\":null");
        }
    }
    b.end_obj();
    b.finish()
}

fn definition_location(req: &Json, line: u32, column: u32) -> Option<DefOut> {
    let analysis = analyze_request(req, None);
    let source = &analysis.active_source;
    let cursor = char_offset(source, line, column);
    let mut best: Option<(&DefInfo, usize)> = None;
    for d in &analysis.info.defs {
        if !analysis.active_modules.contains(&d.module) {
            continue;
        }
        let Some((start, end)) = span_bounds(source, d.span) else {
            continue;
        };
        if cursor < start || cursor > end {
            continue;
        }
        let size = end.saturating_sub(start);
        if best.map_or(true, |(_, best_size)| size < best_size) {
            best = Some((d, size));
        }
    }
    let (d, _) = best?;
    let file = d.file.clone();
    let target_path = normalize(Path::new(&file));
    let overrides = overrides_from(req);
    let target_source = overrides
        .get(&target_path)
        .cloned()
        .or_else(|| std::fs::read_to_string(&target_path).ok());
    let (start, end) = target_source
        .as_deref()
        .and_then(|src| {
            let (s, e) = span_bounds(src, d.target_span)?;
            Some((line_col_at(src, s), line_col_at(src, e)))
        })
        .unwrap_or_else(|| {
            let sl = d.target_span.line.max(1);
            let sc = d.target_span.col.max(1);
            let start = (sl, sc);
            let end = (sl, sc + d.name.chars().count() as u32);
            (start, end)
        });
    Some(DefOut { file, start, end })
}

#[derive(Clone)]
struct RefTarget {
    file: String,
    span: Span,
    name: String,
    kind: String,
}

struct OccurrenceOut {
    file: String,
    start: (u32, u32),
    end: (u32, u32),
    name: String,
    kind: String,
}

struct RenameEditOut {
    file: String,
    start: (u32, u32),
    end: (u32, u32),
    new_text: String,
}

struct SemTok {
    line: u32,
    col: u32,
    len: u32,
    ty: String,
}

fn source_for_file(analysis: &Analysis, file: &str) -> Option<String> {
    let key = norm_file_key(file);
    if let Some(src) = analysis.file_sources.get(&key) {
        return Some(src.clone());
    }
    std::fs::read_to_string(&key).ok()
}

fn def_target_matches(file: &str, span: Span, name: &str, target: &RefTarget) -> bool {
    norm_file_key(file) == norm_file_key(&target.file)
        && span.line == target.span.line
        && span.col == target.span.col
        && name == target.name
}

fn symbol_at_cursor(
    analysis: &Analysis,
    line: u32,
    column: u32,
) -> Option<(RefTarget, Span)> {
    let source = &analysis.active_source;
    let cursor = char_offset(source, line, column);
    let mut best: Option<(usize, RefTarget, Span)> = None;
    for d in &analysis.info.defs {
        if !analysis.active_modules.contains(&d.module) {
            continue;
        }
        let Some((s, e)) = span_bounds(source, d.span) else {
            continue;
        };
        if cursor < s || cursor > e {
            continue;
        }
        let size = e.saturating_sub(s);
        if best.as_ref().map_or(true, |(best_size, _, _)| size < *best_size) {
            best = Some((
                size,
                RefTarget {
                    file: norm_file_key(&d.file),
                    span: d.target_span,
                    name: d.name.clone(),
                    kind: d.kind.clone(),
                },
                d.span,
            ));
        }
    }
    for b in &analysis.info.bindings {
        if !analysis.active_modules.contains(&b.module) {
            continue;
        }
        let Some((s, e)) = span_bounds(source, b.span) else {
            continue;
        };
        if cursor < s || cursor > e {
            continue;
        }
        let size = e.saturating_sub(s);
        if best.as_ref().map_or(true, |(best_size, _, _)| size < *best_size) {
            best = Some((
                size,
                RefTarget {
                    file: norm_file_key(&analysis.active_file),
                    span: b.span,
                    name: b.name.clone(),
                    kind: if b.is_param {
                        "parameter".to_string()
                    } else {
                        "variable".to_string()
                    },
                },
                b.span,
            ));
        }
    }
    best.map(|(_, target, span)| (target, span))
}

fn collect_occurrences(analysis: &Analysis, target: &RefTarget) -> Vec<OccurrenceOut> {
    let target_file_key = norm_file_key(&target.file);
    let mut raw: Vec<(String, Span, String, String)> = Vec::new();
    raw.push((
        target_file_key.clone(),
        target.span,
        target.name.clone(),
        target.kind.clone(),
    ));
    for d in &analysis.info.defs {
        if def_target_matches(&d.file, d.target_span, &d.name, target) {
            let file = analysis
                .module_files
                .get(&d.module)
                .cloned()
                .unwrap_or_else(|| analysis.active_file.clone());
            raw.push((norm_file_key(&file), d.span, d.name.clone(), d.kind.clone()));
        }
    }
    for b in &analysis.info.bindings {
        if norm_file_key(&analysis.active_file) == target_file_key
            && b.span.line == target.span.line
            && b.span.col == target.span.col
            && b.name == target.name
        {
            raw.push((
                norm_file_key(&analysis.active_file),
                b.span,
                b.name.clone(),
                if b.is_param {
                    "parameter".to_string()
                } else {
                    "variable".to_string()
                },
            ));
        }
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    raw.sort_by(|a, b| {
        (a.0.as_str(), a.1.line, a.1.col, a.1.end)
            .cmp(&(b.0.as_str(), b.1.line, b.1.col, b.1.end))
    });
    for (file, span, name, kind) in raw {
        if span.line == 0 {
            continue;
        }
        let key = (file.clone(), span.line, span.col, span.end);
        if !seen.insert(key) {
            continue;
        }
        let Some(source) = source_for_file(analysis, &file) else {
            continue;
        };
        let Some((s, e)) = span_bounds(&source, span) else {
            continue;
        };
        if s == e {
            continue;
        }
        let start = line_col_at(&source, s);
        let end = line_col_at(&source, e);
        out.push(OccurrenceOut {
            file,
            start,
            end,
            name,
            kind,
        });
    }
    out
}

fn reference_locations(req: &Json, line: u32, column: u32) -> Option<Vec<OccurrenceOut>> {
    let analysis = analyze_request(req, None);
    let (target, _) = symbol_at_cursor(&analysis, line, column)?;
    Some(collect_occurrences(&analysis, &target))
}

fn prepare_rename_occurrence(req: &Json, line: u32, column: u32) -> Option<OccurrenceOut> {
    let analysis = analyze_request(req, None);
    let (target, usage_span) = symbol_at_cursor(&analysis, line, column)?;
    let source = &analysis.active_source;
    let (s, e) = span_bounds(source, usage_span)?;
    Some(OccurrenceOut {
        file: norm_file_key(&analysis.active_file),
        start: line_col_at(source, s),
        end: line_col_at(source, e.max(s + 1)),
        name: target.name,
        kind: target.kind,
    })
}

fn is_valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first == '_' || first.is_alphabetic()) {
        return false;
    }
    if !chars.all(|c| c == '_' || c.is_alphanumeric()) {
        return false;
    }
    !KEYWORDS.contains(&name) && name != "macro_rules"
}

fn rename_edits(
    req: &Json,
    line: u32,
    column: u32,
    new_name: &str,
) -> std::result::Result<Vec<RenameEditOut>, String> {
    if !is_valid_identifier(new_name) {
        return Err(format!("`{}` is not a valid identifier", new_name));
    }
    let analysis = analyze_request(req, None);
    let Some((target, _)) = symbol_at_cursor(&analysis, line, column) else {
        return Err("no symbol at position".to_string());
    };
    if target.file.starts_with('(') {
        return Err("cannot rename standard library declarations".to_string());
    }
    let occurrences = collect_occurrences(&analysis, &target);
    if occurrences.is_empty() {
        return Err("no occurrences found for symbol".to_string());
    }
    Ok(occurrences
        .into_iter()
        .map(|occ| RenameEditOut {
            file: occ.file,
            start: occ.start,
            end: occ.end,
            new_text: new_name.to_string(),
        })
        .collect())
}

fn semantic_tokens(req: &Json) -> Vec<SemTok> {
    let analysis = analyze_request(req, None);
    let source = &analysis.active_source;
    let mut sem: HashMap<(u32, u32), String> = HashMap::new();
    let map_kind = |kind: &str| -> String {
        match kind {
            "function" => "function",
            "method" => "method",
            "field" => "property",
            "variant" | "enumMember" => "enumMember",
            "module" => "namespace",
            "macro" => "macro",
            "struct" | "enum" | "trait" | "type" | "alias" | "class" => "type",
            "parameter" => "parameter",
            _ => "variable",
        }
        .to_string()
    };
    for d in &analysis.info.defs {
        if analysis.active_modules.contains(&d.module) {
            sem.insert((d.span.line, d.span.col), map_kind(&d.kind));
        }
    }
    for b in &analysis.info.bindings {
        if analysis.active_modules.contains(&b.module) {
            sem.insert(
                (b.span.line, b.span.col),
                if b.is_param { "parameter" } else { "variable" }.to_string(),
            );
        }
    }
    for c in &analysis.info.calls {
        if analysis.active_modules.contains(&c.module) {
            sem.insert(
                (c.name_span.line, c.name_span.col),
                if c.receiver.is_some() {
                    "method"
                } else {
                    "function"
                }
                .to_string(),
            );
        }
    }
    for h in &analysis.info.hovers {
        if analysis.active_modules.contains(&h.module) {
            sem.insert((h.span.line, h.span.col), map_kind(&h.kind));
        }
    }

    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut line = 1u32;
    let mut col = 1u32;
    let push_tok = |out: &mut Vec<SemTok>, line: u32, col: u32, len: u32, ty: &str| {
        if len > 0 {
            out.push(SemTok {
                line,
                col,
                len,
                ty: ty.to_string(),
            });
        }
    };
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            line += 1;
            col = 1;
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            col += 1;
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            let start_col = col;
            let start_line = line;
            let mut len = 0u32;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
                col += 1;
                len += 1;
            }
            push_tok(&mut out, start_line, start_col, len, "comment");
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            let mut depth = 1usize;
            i += 2;
            col += 2;
            let mut start_line = line;
            let mut start_col = col - 2;
            let mut len = 2u32;
            while i < chars.len() && depth > 0 {
                if i + 1 < chars.len() && chars[i] == '/' && chars[i + 1] == '*' {
                    depth += 1;
                    i += 2;
                    col += 2;
                    len += 2;
                } else if i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '/' {
                    depth -= 1;
                    i += 2;
                    col += 2;
                    len += 2;
                    if depth == 0 {
                        push_tok(&mut out, start_line, start_col, len, "comment");
                    }
                } else if chars[i] == '\n' {
                    push_tok(&mut out, start_line, start_col, len, "comment");
                    i += 1;
                    line += 1;
                    col = 1;
                    start_line = line;
                    start_col = 1;
                    len = 0;
                } else {
                    i += 1;
                    col += 1;
                    len += 1;
                }
            }
            continue;
        }
        if (c == 'c' && i + 1 < chars.len() && chars[i + 1] == '"') || c == '"' {
            let start_line = line;
            let start_col = col;
            let mut len = 0u32;
            if c == 'c' {
                i += 1;
                col += 1;
                len += 1;
            }
            i += 1;
            col += 1;
            len += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    col += 2;
                    len += 2;
                } else if chars[i] == '"' {
                    i += 1;
                    col += 1;
                    len += 1;
                    break;
                } else if chars[i] == '\n' {
                    break;
                } else {
                    i += 1;
                    col += 1;
                    len += 1;
                }
            }
            push_tok(&mut out, start_line, start_col, len, "string");
            continue;
        }
        if c == '\'' {
            let start_line = line;
            let start_col = col;
            if i + 2 < chars.len() && chars[i + 2] == '\'' {
                i += 3;
                col += 3;
                push_tok(&mut out, start_line, start_col, 3, "string");
                continue;
            }
            if i + 1 < chars.len() && chars[i + 1] == '\\' {
                let mut j = i + 2;
                while j < chars.len() && chars[j] != '\'' && chars[j] != '\n' {
                    j += 1;
                }
                if j < chars.len() && chars[j] == '\'' {
                    let len = (j + 1 - i) as u32;
                    i = j + 1;
                    col += len;
                    push_tok(&mut out, start_line, start_col, len, "string");
                    continue;
                }
            }
            i += 1;
            col += 1;
            let mut len = 1u32;
            while i < chars.len() && (chars[i] == '_' || chars[i].is_alphanumeric()) {
                i += 1;
                col += 1;
                len += 1;
            }
            push_tok(&mut out, start_line, start_col, len, "type");
            continue;
        }
        if c.is_ascii_digit() {
            let start_line = line;
            let start_col = col;
            let mut len = 0u32;
            i += 1;
            col += 1;
            len += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
                col += 1;
                len += 1;
            }
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                i += 1;
                col += 1;
                len += 1;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                    col += 1;
                    len += 1;
                }
            }
            push_tok(&mut out, start_line, start_col, len, "number");
            continue;
        }
        if c == '_' || c.is_alphabetic() {
            let start_line = line;
            let start_col = col;
            let start_i = i;
            i += 1;
            col += 1;
            while i < chars.len() && (chars[i] == '_' || chars[i].is_alphanumeric()) {
                i += 1;
                col += 1;
            }
            let text: String = chars[start_i..i].iter().collect();
            let ty = if text == "macro_rules" || KEYWORDS.contains(&text.as_str()) {
                "keyword".to_string()
            } else if let Some(kind) = sem.get(&(start_line, start_col)) {
                kind.clone()
            } else {
                let mut j = i;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if j < chars.len() && chars[j] == '!' {
                    "macro".to_string()
                } else if text.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) {
                    "type".to_string()
                } else {
                    "variable".to_string()
                }
            };
            push_tok(&mut out, start_line, start_col, (i - start_i) as u32, &ty);
            continue;
        }
        // Skip operators and punctuation for compact semantic token streams.
        i += 1;
        col += 1;
    }
    out
}

struct DiagOut {
    file: String,
    start: (u32, u32),
    end: (u32, u32),
    severity: &'static str,
    code: String,
    source: &'static str,
    message: String,
}

fn diag_from_diagnostic(d: &Diagnostic, default_file: &str, source: &str) -> DiagOut {
    let span = d.span.unwrap_or(Span::new(0, 1, 1, 1));
    let (s, e) = span_bounds(source, span).unwrap_or((0, 1));
    let start = line_col_at(source, s);
    let end = line_col_at(source, e.max(s + 1));
    DiagOut {
        file: d.file.clone().unwrap_or_else(|| default_file.to_string()),
        start,
        end,
        severity: "error",
        code: "E0001".to_string(),
        source: "ironc",
        message: d.message.clone(),
    }
}

fn first_line(message: &str) -> String {
    message
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(message)
        .to_string()
}

fn analyze_request(req: &Json, patched: Option<(PathBuf, String)>) -> Analysis {
    let file_raw = req.get("file").and_then(|v| v.as_str()).unwrap_or("");
    let root_raw = req.get("root").and_then(|v| v.as_str()).unwrap_or(file_raw);
    let file = normalize(Path::new(file_raw));
    let given_root = normalize(Path::new(root_raw));
    let module_paths = module_paths_from(req);
    let mut overrides = overrides_from(req);
    let text = if let Some((f, t)) = &patched {
        overrides.insert(f.clone(), t.clone());
        t.clone()
    } else if let Some(text) = req.get("text").and_then(|v| v.as_str()) {
        if !text.is_empty() || !file.exists() {
            overrides.insert(file.clone(), text.to_string());
        }
        overrides
            .get(&file)
            .cloned()
            .unwrap_or_else(|| std::fs::read_to_string(&file).unwrap_or_default())
    } else {
        overrides
            .get(&file)
            .cloned()
            .unwrap_or_else(|| std::fs::read_to_string(&file).unwrap_or_default())
    };
    let file_string = file.display().to_string();

    let mut result = Analysis {
        diagnostics: Vec::new(),
        info: SemanticInfo::default(),
        active_module: None,
        active_file: file_string.clone(),
        active_modules: HashSet::new(),
        active_source: text.clone(),
        module_files: HashMap::new(),
        file_sources: HashMap::new(),
        ok: false,
    };

    // Parse the active buffer first for precise inline syntax errors.
    if let Err(diag) = parser::parse_source(&text) {
        result
            .diagnostics
            .push(diag_from_diagnostic(&diag, &file_string, &text));
        return result;
    }

    // Load the project. If the requested root does not contain the active
    // file (or fails to load), fall back to analysing the active file as root.
    let mut tree =
        module::load_project_with_overrides(&given_root, &module_paths, &overrides);
    if let Ok(t) = &tree {
        if find_active_module(t, &file).is_none() && given_root != file {
            tree = module::load_project_with_overrides(&file, &module_paths, &overrides);
        }
    } else if given_root != file {
        tree = module::load_project_with_overrides(&file, &module_paths, &overrides);
    }
    let tree = match tree {
        Ok(t) => t,
        Err(message) => {
            // Lint the active file even if module loading failed.
            add_lints(&mut result, &text, &file_string);
            let span = Span::new(0, 1, 1, 1);
            result.diagnostics.push(DiagOut {
                file: file_string,
                start: (1, 1),
                end: (1, 2),
                severity: "error",
                code: "E0001".to_string(),
                source: "ironc",
                message: first_line(&message),
            });
            let _ = span;
            return result;
        }
    };

    let active_module = find_active_module(&tree, &file).map(|m| m.path.join("::"));
    result.active_module = active_module;
    result.active_modules = active_module_keys(&tree, &file);
    collect_analysis_sources(
        &tree.root,
        None,
        &mut result.module_files,
        &mut result.file_sources,
    );
    let active_key = norm_file_key(&file_string);
    result
        .file_sources
        .insert(active_key.clone(), text.clone());
    result
        .module_files
        .insert("".to_string(), active_key);

    let (program, diag, info) = checker::check_detailed(&tree);
    result.info = info;
    if let Some(diag) = diag {
        let diag_file = diag
            .file
            .clone()
            .unwrap_or_else(|| file_string.clone());
        let via_module = module_source_for(&tree, Path::new(&diag_file))
            .unwrap_or_else(|| text.clone());
        result
            .diagnostics
            .push(diag_from_diagnostic(&diag, &diag_file, &via_module));
    }
    if let Some(program) = &program {
        let _ = program;
        result.ok = true;
    }

    add_lints(&mut result, &text, &file_string);
    result
}

fn add_lints(result: &mut Analysis, text: &str, file: &str) {
    if let Ok(lints) = linter::lint_source(text) {
        for lint in lints {
            let (s, e) = span_bounds(text, lint.span).unwrap_or((0, 1));
            result.diagnostics.push(DiagOut {
                file: file.to_string(),
                start: line_col_at(text, s),
                end: line_col_at(text, e.max(s + 1)),
                severity: match lint.severity {
                    linter::Severity::Warning => "warning",
                    linter::Severity::Error => "error",
                },
                code: lint.code.to_string(),
                source: "ironlint",
                message: lint.message,
            });
        }
    }
}

fn find_active_module<'a>(tree: &'a ModuleTree, file: &Path) -> Option<&'a Module> {
    fn visit<'a>(module: &'a Module, file: &Path) -> Option<&'a Module> {
        if let Some(mf) = &module.file {
            if normalize(mf) == file {
                return Some(module);
            }
        }
        for child in &module.children {
            if let Some(found) = visit(child, file) {
                return Some(found);
            }
        }
        None
    }
    visit(&tree.root, file)
}

/// Collect the keys of all modules whose spans live in `file`: the file
/// module itself plus any inline modules nested inside it.
fn active_module_keys(tree: &ModuleTree, file: &Path) -> HashSet<String> {
    fn collect_inline(module: &Module, out: &mut HashSet<String>) {
        if module.path.first().map(|s| s.as_str()) == Some("std") {
            return;
        }
        out.insert(module.path.join("::"));
        for child in &module.children {
            if child.file.is_none() {
                collect_inline(child, out);
            }
        }
    }
    fn visit(module: &Module, file: &Path, out: &mut HashSet<String>) {
        if let Some(mf) = &module.file {
            if normalize(mf) == file {
                collect_inline(module, out);
                return;
            }
        }
        for child in &module.children {
            if child.file.is_some() {
                visit(child, file, out);
            }
        }
    }
    let mut out = HashSet::new();
    visit(&tree.root, &normalize(file), &mut out);
    out
}

fn module_source_for(tree: &ModuleTree, file: &Path) -> Option<String> {
    find_active_module(tree, &normalize(file)).map(|m| m.source.clone())
}

fn norm_file_key(file: &str) -> String {
    if file.starts_with('(') {
        return file.to_string();
    }
    normalize(Path::new(file)).display().to_string()
}

fn collect_analysis_sources(
    module: &Module,
    inherited_file: Option<String>,
    module_files: &mut HashMap<String, String>,
    file_sources: &mut HashMap<String, String>,
) {
    if module.path.first().map(|s| s.as_str()) == Some("std") {
        return;
    }
    let file = module
        .file
        .as_ref()
        .map(|f| norm_file_key(&f.display().to_string()))
        .or(inherited_file);
    if let Some(file) = &file {
        module_files.insert(module.path.join("::"), file.clone());
        if let Some(source) = file_sources.get_mut(file) {
            if module.file.is_some() {
                *source = module.source.clone();
            }
        } else {
            file_sources.insert(file.clone(), module.source.clone());
        }
    }
    for child in &module.children {
        collect_analysis_sources(child, file.clone(), module_files, file_sources);
    }
}

// ---------------------------------------------------------------------------
// Model serialization
// ---------------------------------------------------------------------------

fn build_analyze_response(id: u32, analysis: &Analysis) -> String {
    let mut b = Builder::new();
    b.begin_obj();
    let mut first = true;
    b.kv_u32(&mut first, "id", id);

    // Diagnostics
    b.raw(",\"diagnostics\":");
    b.begin_arr();
    for (i, d) in analysis.diagnostics.iter().enumerate() {
        if i > 0 {
            b.raw(",");
        }
        b.begin_obj();
        let mut f = true;
        b.kv_str(&mut f, "file", &d.file);
        b.kv_u32(&mut f, "line", d.start.0);
        b.kv_u32(&mut f, "column", d.start.1);
        b.kv_u32(&mut f, "endLine", d.end.0);
        b.kv_u32(&mut f, "endColumn", d.end.1);
        b.kv_str(&mut f, "severity", d.severity);
        b.kv_str(&mut f, "code", &d.code);
        b.kv_str(&mut f, "source", d.source);
        b.kv_str(&mut f, "message", &d.message);
        b.end_obj();
    }
    b.end_arr();

    let model = build_model(analysis);
    b.raw(",\"model\":");
    b.raw(&model);
    b.raw(",\"ok\":");
    b.raw(if analysis.ok { "true" } else { "false" });
    b.end_obj();
    b.finish()
}

fn special_span_range(source: &str, span: Span) -> (u32, u32, u32, u32) {
    let (start, end) = span_bounds(source, span).unwrap_or((0, 1));
    let (sl, sc) = line_col_at(source, start);
    let (el, ec) = line_col_at(source, end.max(start + 1));
    (sl, sc, el, ec)
}

fn build_model(analysis: &Analysis) -> String {
    let source = &analysis.active_source;

    // Hovers
    let mut hovers = String::from("[");
    let mut hi = 0;
    for h in analysis.info.hovers.iter().filter(|h| analysis.active_modules.contains(&h.module)) {
        let (sl, sc, el, ec) = special_span_range(source, h.span);
        if hi > 0 {
            hovers.push(',');
        }
        hi += 1;
        let mut hb = Builder::new();
        hb.begin_obj();
        let mut hf = true;
        hb.kv_u32(&mut hf, "line", sl);
        hb.kv_u32(&mut hf, "column", sc);
        hb.kv_u32(&mut hf, "endLine", el);
        hb.kv_u32(&mut hf, "endColumn", ec);
        hb.kv_str(&mut hf, "kind", &h.kind);
        hb.kv_str(&mut hf, "title", &h.title);
        hb.kv_str(&mut hf, "detail", &h.detail);
        hb.end_obj();
        hovers.push_str(&hb.finish());
    }
    hovers.push(']');

    // Calls
    let mut calls = String::from("[");
    let mut ci = 0;
    for c in analysis.info.calls.iter().filter(|c| analysis.active_modules.contains(&c.module)) {
        if ci > 0 {
            calls.push(',');
        }
        ci += 1;
        let (sl, sc, el, ec) = special_span_range(source, c.span);
        let (open_line, open_col) = open_paren_position(source, c);
        let mut cb = Builder::new();
        cb.begin_obj();
        let mut cf = true;
        cb.kv_u32(&mut cf, "line", sl);
        cb.kv_u32(&mut cf, "column", sc);
        cb.kv_u32(&mut cf, "endLine", el);
        cb.kv_u32(&mut cf, "endColumn", ec);
        cb.kv_u32(&mut cf, "openLine", open_line);
        cb.kv_u32(&mut cf, "openColumn", open_col);
        cb.kv_str(&mut cf, "name", &c.name);
        cb.kv_raw(&mut cf, "params", &json::arr_of(&c.params));
        cb.kv_str(&mut cf, "ret", &c.ret);
        match &c.receiver {
            Some(r) => cb.kv_str(&mut cf, "receiver", r),
            None => cb.kv_raw(&mut cf, "receiver", "null"),
        };
        cb.end_obj();
        calls.push_str(&cb.finish());
    }
    calls.push(']');

    let mut items = String::from("[");
    for (i, item) in analysis.info.project_items.iter().enumerate() {
        if i > 0 {
            items.push(',');
        }
        let mut ib = Builder::new();
        ib.begin_obj();
        let mut f = true;
        ib.kv_str(&mut f, "label", &item.label);
        ib.kv_str(&mut f, "path", &item.path);
        ib.kv_str(&mut f, "kind", &item.kind);
        ib.kv_str(&mut f, "detail", &item.detail);
        ib.kv_str(&mut f, "documentation", &item.documentation);
        ib.end_obj();
        items.push_str(&ib.finish());
    }
    items.push(']');

    // Members: ADT/dyn members recorded by the checker plus built-ins for
    // common concrete receiver type strings seen in the file.
    let mut members_obj = Builder::new();
    members_obj.begin_obj();
    let mut mf = true;
    let mut emitted: Vec<String> = Vec::new();
    for m in &analysis.info.members {
        if emitted.contains(&m.ty) {
            continue;
        }
        emitted.push(m.ty.clone());
        members_obj.kv_raw(&mut mf, &m.ty, &type_members_json(m));
    }
    for expr in &analysis.info.expr_types {
        if !analysis.active_modules.contains(&expr.module) {
            continue;
        }
        let ty = strip_refs(&expr.ty).to_string();
        if ty != expr.ty && !emitted.contains(&expr.ty) {
            if let Some(m) = builtin_members(&expr.ty) {
                emitted.push(expr.ty.clone());
                members_obj.kv_raw(&mut mf, &expr.ty, &type_members_json(&m));
            }
        }
        if !emitted.contains(&ty) {
            if let Some(m) = builtin_members(&ty) {
                emitted.push(ty.clone());
                members_obj.kv_raw(&mut mf, &ty, &type_members_json(&m));
            }
        }
    }
    members_obj.end_obj();

    // Definitions (usage identifier -> target declaration).
    let mut defs = String::from("[");
    let mut di = 0;
    for d in &analysis.info.defs {
        if !analysis.active_modules.contains(&d.module) {
            continue;
        }
        let (sl, sc, el, ec) = special_span_range(source, d.span);
        let tl = d.target_span.line.max(1);
        let tc = d.target_span.col.max(1);
        let tec = tc + d.name.chars().count() as u32;
        if di > 0 {
            defs.push(',');
        }
        di += 1;
        let mut db = Builder::new();
        db.begin_obj();
        let mut df = true;
        db.kv_u32(&mut df, "line", sl);
        db.kv_u32(&mut df, "column", sc);
        db.kv_u32(&mut df, "endLine", el);
        db.kv_u32(&mut df, "endColumn", ec);
        db.kv_str(&mut df, "targetFile", &d.file);
        db.kv_u32(&mut df, "targetLine", tl);
        db.kv_u32(&mut df, "targetColumn", tc);
        db.kv_u32(&mut df, "targetEndLine", tl);
        db.kv_u32(&mut df, "targetEndColumn", tec);
        db.kv_str(&mut df, "name", &d.name);
        db.kv_str(&mut df, "kind", &d.kind);
        db.end_obj();
        defs.push_str(&db.finish());
    }
    defs.push(']');

    // Assemble the model object.
    format!(
        "{{\"hovers\":{},\"calls\":{},\"projectItems\":{},\"members\":{},\"defs\":{}}}",
        hovers,
        calls,
        items,
        members_obj.finish(),
        defs
    )
}

fn type_members_json(m: &TypeMembers) -> String {
    let mut b = Builder::new();
    b.begin_obj();
    let mut f = true;
    b.raw("\"fields\":");
    b.begin_arr();
    for (i, field) in m.fields.iter().enumerate() {
        if i > 0 {
            b.raw(",");
        }
        b.begin_obj();
        let mut ff = true;
        b.kv_str(&mut ff, "label", &field.name);
        b.kv_str(&mut ff, "detail", &format!("{}: {}", field.name, field.ty));
        b.kv_str(&mut ff, "documentation", &format!("field of `{}`", m.ty));
        b.end_obj();
    }
    b.end_arr();
    b.raw(",\"methods\":");
    b.begin_arr();
    for (i, method) in m.methods.iter().enumerate() {
        if i > 0 {
            b.raw(",");
        }
        b.begin_obj();
        let mut f2 = true;
        b.kv_str(&mut f2, "label", &method.name);
        b.kv_str(&mut f2, "detail", &method.detail);
        b.kv_str(&mut f2, "documentation", &method.documentation);
        b.end_obj();
    }
    b.end_arr();
    let _ = &mut f;
    b.end_obj();
    b.finish()
}

fn open_paren_position(source: &str, call: &CallInfo) -> (u32, u32) {
    let (name_start, name_end) = span_bounds(source, call.name_span)
        .or_else(|| span_bounds(source, call.span))
        .unwrap_or((0, 0));
    let (call_start, call_end) = span_bounds(source, call.span).unwrap_or((0, 0));
    let chars: Vec<char> = source.chars().collect();
    let from = name_end.min(chars.len());
    let to = (call_end.max(call_start)).min(chars.len());
    for i in from..to {
        if chars.get(i) == Some(&'(') {
            return line_col_at(source, i);
        }
    }
    let _ = name_start;
    line_col_at(source, call_start.min(chars.len()))
}

// ---------------------------------------------------------------------------
// Completion
// ---------------------------------------------------------------------------

struct CompletionItem {
    label: String,
    kind: &'static str,
    detail: String,
    documentation: String,
}

const KEYWORDS: &[&str] = &[
    "let", "mut", "fn", "struct", "enum", "extend", "with", "trait", "mod", "use", "pub", "crate",
    "super", "const", "type", "when", "if", "else", "while", "loop", "for", "in", "return",
    "break", "continue", "defer", "as", "where", "unsafe", "extern", "async", "await", "comptime",
    "move", "static", "class", "dyn", "ref", "self", "Self", "true", "false", "macro",
];

const BUILTIN_TYPES: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "u8", "u16", "u32", "u64", "u128", "f32", "f64", "usize",
    "isize", "bool", "char", "str", "String", "Vec", "HashMap", "Option", "Result", "any", "void",
    "c_char", "c_schar", "c_uchar", "c_short", "c_ushort", "c_int", "c_uint", "c_long", "c_ulong",
    "c_longlong", "c_ulonglong", "c_float", "c_double", "c_size_t", "c_ssize_t", "c_void",
];

const MACROS: &[&str] = &[
    "println!", "print!", "eprintln!", "eprint!", "format!", "vec!", "panic!", "assert!",
    "assert_eq!", "assert_ne!",
];

fn static_items() -> Vec<CompletionItem> {
    let mut out = Vec::new();
    for k in KEYWORDS {
        out.push(CompletionItem {
            label: k.to_string(),
            kind: "keyword",
            detail: String::new(),
            documentation: String::new(),
        });
    }
    for t in BUILTIN_TYPES {
        out.push(CompletionItem {
            label: t.to_string(),
            kind: "type",
            detail: format!("built-in type `{}`", t),
            documentation: String::new(),
        });
    }
    for m in MACROS {
        out.push(CompletionItem {
            label: m.to_string(),
            kind: "function",
            detail: "built-in macro".to_string(),
            documentation: String::new(),
        });
    }
    out
}

fn project_item_to_completion(item: &ItemInfo) -> CompletionItem {
    CompletionItem {
        label: item.label.clone(),
        kind: match item.kind.as_str() {
            "function" => "function",
            "struct" | "enum" | "type" => "type",
            "interface" => "interface",
            "constant" => "constant",
            "macro" => "function",
            _ => "text",
        },
        detail: item.detail.clone(),
        documentation: item.documentation.clone(),
    }
}

fn lookup_members(info: &SemanticInfo, ty: &str) -> Option<TypeMembers> {
    let normalized = strip_refs(ty).to_string();
    if let Some(m) = info.members.iter().find(|m| m.ty == normalized || m.ty == ty) {
        return Some(m.clone());
    }
    builtin_members(ty)
}

fn members_to_completion(m: &TypeMembers) -> Vec<CompletionItem> {
    let mut out = Vec::new();
    for field in &m.fields {
        out.push(CompletionItem {
            label: field.name.clone(),
            kind: "field",
            detail: format!("field: {}", field.ty),
            documentation: format!("field of `{}`", m.ty),
        });
    }
    for method in &m.methods {
        out.push(CompletionItem {
            label: method.name.clone(),
            kind: "method",
            detail: method.detail.clone(),
            documentation: method.documentation.clone(),
        });
    }
    out
}

fn builtin_associated_items(qualifier: &str) -> Vec<CompletionItem> {
    let entries: &[(&str, &str, &str)] = match qualifier {
        "String" => &[
            ("from", "fn from(&str) -> String", "Create an owned String from a string slice."),
            ("new", "fn new() -> String", "Create an empty String."),
            ("with_capacity", "fn with_capacity(cap: usize) -> String", "Create an empty String with reserved capacity."),
        ],
        "Vec" => &[("new", "fn new() -> Vec<T>", "Create an empty Vec.")],
        "HashMap" => &[("new", "fn new() -> HashMap<K, V>", "Create an empty HashMap.")],
        "Option" => &[
            ("Some", "Option::Some(value)", "Wrap a present value."),
            ("None", "Option::None", "Represent an absent value."),
        ],
        "Result" => &[
            ("Ok", "Result::Ok(value)", "Wrap a success value."),
            ("Err", "Result::Err(error)", "Wrap an error value."),
        ],
        _ => &[],
    };
    entries
        .iter()
        .map(|(label, detail, documentation)| CompletionItem {
            label: (*label).to_string(),
            kind: if matches!(*label, "Some" | "None" | "Ok" | "Err") {
                "enumMember"
            } else {
                "function"
            },
            detail: (*detail).to_string(),
            documentation: (*documentation).to_string(),
        })
        .collect()
}

fn completion_items(req: &Json, line: u32, column: u32) -> Vec<CompletionItem> {
    let file_raw = req.get("file").and_then(|v| v.as_str()).unwrap_or("");
    let file = normalize(Path::new(file_raw));
    let text = req
        .get("text")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let cursor = char_offset(&text, line, column);
    let chars: Vec<char> = text.chars().collect();
    let line_start = (0..cursor)
        .rev()
        .find(|&i| chars.get(i) == Some(&'\n'))
        .map(|i| i + 1)
        .unwrap_or(0);
    let before_line: String = chars[line_start..cursor.min(chars.len())].iter().collect();
    let trimmed_before = before_line.trim_end();
    let prefix: String = trimmed_before
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let prefix_start = cursor - prefix.chars().count();
    let before_prefix: String = chars[line_start..prefix_start.min(chars.len())]
        .iter()
        .collect();
    let before_prefix_trimmed = before_prefix.trim_end();

    // 1. Member completion after `.`. The receiver may be any expression
    // (`p`, `p.field`, `make()`, `values[0]`, ...) and the user may already
    // have typed a member prefix (`p.fi`). Patching the cursor with a synthetic
    // field access lets the checker record the receiver's type.
    let member_dot = before_prefix_trimmed
        .strip_suffix('.')
        .filter(|before_dot| !before_dot.chars().last().is_some_and(|c| c.is_ascii_digit()));
    if member_dot.is_some() {
        let c: Vec<char> = text.chars().collect();
        let insert_at = c
            .iter()
            .enumerate()
            .take(cursor)
            .rev()
            .find(|(_, ch)| !ch.is_whitespace())
            .map(|(i, _)| i + 1)
            .unwrap_or(cursor);
        let mut patched: String = c[..insert_at].iter().collect();
        patched.push_str("__iron_complete");
        patched.extend(c[insert_at..].iter());
        let mut analysis = analyze_request(req, Some((file.clone(), patched)));
        if analysis.active_module.is_none() {
            let mut patched_retry: String = c[..insert_at].iter().collect();
            patched_retry.push_str("__iron_complete;");
            patched_retry.extend(c[insert_at..].iter());
            analysis = analyze_request(req, Some((file.clone(), patched_retry)));
        }
        if let Some(module) = &analysis.active_module {
            // 1-based column of the '.' immediately after the receiver.
            let dot_col = before_prefix_trimmed.chars().count() as u32;
            let mut best: Option<(&str, usize)> = None;
            let source = &analysis.active_source;
            for et in analysis.info.expr_types.iter().filter(|e| &e.module == module) {
                let Some((start, end)) = span_bounds(source, et.span) else {
                    continue;
                };
                let end_pos = line_col_at(source, end);
                if end_pos.0 != line || end_pos.1 != dot_col {
                    continue;
                }
                let size = end.saturating_sub(start);
                if best.map_or(true, |(_, best_size)| size < best_size) {
                    best = Some((&et.ty, size));
                }
            }
            if let Some((ty, _)) = best {
                if let Some(members) = lookup_members(&analysis.info, ty) {
                    let mut items = members_to_completion(&members);
                    if !prefix.is_empty() {
                        let lower_prefix = prefix.to_lowercase();
                        items.retain(|item| {
                            item.label.to_lowercase().starts_with(&lower_prefix)
                        });
                    }
                    if !items.is_empty() {
                        return items;
                    }
                }
            }
        }
        return Vec::new();
    }

    // 2. Path-qualified completion after `::`
    if let Some(before) = before_prefix_trimmed.strip_suffix("::") {
        let qualifier: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if !qualifier.is_empty() && !prefix.contains("::") {
            // Patch the incomplete path with a placeholder identifier so the
            // file parses and declarations can be collected.
            let analysis = analyze_patched_completion(req, &file, &text, cursor);
            let mut out = Vec::new();
            let lower_prefix = prefix.to_lowercase();
            // Enum variants?
            for ev in &analysis.info.enum_variants {
                let matches = ev.name == qualifier
                    || ev.path == qualifier
                    || ev.path.ends_with(&format!("::{}", qualifier));
                if matches {
                    for v in &ev.variants {
                        if v.to_lowercase().starts_with(&lower_prefix) {
                            out.push(CompletionItem {
                                label: v.clone(),
                                kind: "enumMember",
                                detail: format!("{}::{}", ev.name, v),
                                documentation: format!("variant of enum `{}`", ev.path),
                            });
                        }
                    }
                }
            }
            // Project items directly inside that module/type.
            for item in &analysis.info.project_items {
                let full = format!("{}::{}", qualifier, item.label);
                if item.path.ends_with(&full)
                    && item.label.to_lowercase().starts_with(&lower_prefix)
                {
                    if !out.iter().any(|existing| existing.label == item.label) {
                        out.push(project_item_to_completion(item));
                    }
                }
            }
            // Built-in associated functions and variants.
            for item in builtin_associated_items(&qualifier) {
                if item.label.to_lowercase().starts_with(&lower_prefix)
                    && !out.iter().any(|existing| existing.label == item.label)
                {
                    out.push(item);
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
    }

    // 3. General completion: locals + project items + keywords/types/macros.
    let analysis = analyze_patched_completion(req, &file, &text, cursor);
    let mut out: Vec<CompletionItem> = Vec::new();
    let lower_prefix = prefix.to_lowercase();
    let mut seen_names: HashMap<String, usize> = HashMap::new();

    if let Some(module) = &analysis.active_module {
        let source = &analysis.active_source;
        let mut locals: Vec<&BindingInfo> = analysis
            .info
            .bindings
            .iter()
            .filter(|b| &b.module == module)
            .filter(|b| {
                if let Some((scope_start, scope_end)) = span_bounds(source, b.scope) {
                    cursor >= scope_start && cursor <= scope_end + 1
                } else {
                    false
                }
            })
            .filter(|b| {
                span_bounds(source, b.span)
                    .map(|(s, _)| cursor >= s)
                    .unwrap_or(false)
            })
            .filter(|b| {
                prefix.is_empty() || b.name.to_lowercase().starts_with(&lower_prefix)
            })
            .collect();
        locals.sort_by_key(|b| span_bounds(source, b.span).map(|(s, _)| s).unwrap_or(0));
        for local in locals {
            let detail = if local.is_param {
                format!("{}: {} (parameter)", local.name, local.ty)
            } else if local.mutable {
                format!("mut {}: {}", local.name, local.ty)
            } else {
                format!("{}: {}", local.name, local.ty)
            };
            if let Some(existing) = seen_names.get(&local.name) {
                out[*existing] = CompletionItem {
                    label: local.name.clone(),
                    kind: "variable",
                    detail,
                    documentation: "local variable".to_string(),
                };
            } else {
                seen_names.insert(local.name.clone(), out.len());
                out.push(CompletionItem {
                    label: local.name.clone(),
                    kind: "variable",
                    detail,
                    documentation: "local variable".to_string(),
                });
            }
        }
    }

    for item in &analysis.info.project_items {
        if prefix.is_empty() || item.label.to_lowercase().starts_with(&lower_prefix) {
            if !seen_names.contains_key(&item.label) {
                out.push(project_item_to_completion(item));
            }
        }
    }

    for static_item in static_items() {
        if (prefix.is_empty() || static_item.label.to_lowercase().starts_with(&lower_prefix))
            && !out.iter().any(|existing| existing.label == static_item.label)
        {
            out.push(static_item);
        }
    }
    out
}

fn build_items_response(id: u32, items: &[CompletionItem]) -> String {
    let mut b = Builder::new();
    b.begin_obj();
    let mut first = true;
    b.kv_u32(&mut first, "id", id);
    b.raw(",\"items\":");
    b.begin_arr();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            b.raw(",");
        }
        b.begin_obj();
        let mut f = true;
        b.kv_str(&mut f, "label", &item.label);
        b.kv_str(&mut f, "kind", item.kind);
        b.kv_str(&mut f, "detail", &item.detail);
        b.kv_str(&mut f, "documentation", &item.documentation);
        b.end_obj();
    }
    b.end_arr();
    b.end_obj();
    b.finish()
}

