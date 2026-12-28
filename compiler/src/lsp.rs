//! Standard Language Server Protocol adapter over the analyzer engine.
//!
//! Speaks JSON-RPC 2.0 with Content-Length framing on stdin/stdout and exposes
//! diagnostics, hover, completion, signature help, definition, references,
//! rename, semantic tokens and formatting.

use crate::analyzer;
use crate::formatter;
use crate::json::{self, Builder, Json};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

const TOKEN_TYPES: &[&str] = &[
    "keyword",
    "type",
    "class",
    "function",
    "method",
    "variable",
    "parameter",
    "property",
    "namespace",
    "enumMember",
    "macro",
    "string",
    "number",
    "comment",
    "operator",
];

pub fn run_lsp_server() -> i32 {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let mut server = Server {
        docs: HashMap::new(),
        root: None,
        module_paths: Vec::new(),
        shutdown: false,
        pending_notifications: Vec::new(),
    };
    loop {
        let message = match read_message(&mut reader) {
            Ok(Some(m)) => m,
            Ok(None) => return if server.shutdown { 0 } else { 1 },
            Err(err) => {
                eprintln!("ironlsp: {}", err);
                return 1;
            }
        };
        let parsed = match Json::parse(&message) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let method = parsed
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let id = parsed.get("id").cloned();
        let params = parsed.get("params").cloned().unwrap_or(Json::Null);
        if id.is_none() {
            if method == "exit" {
                return if server.shutdown { 0 } else { 1 };
            }
            server.notification(&method, &params);
            for payload in server.pending_notifications.drain(..) {
                if write_message(&mut writer, &payload).is_err() {
                    return 1;
                }
            }
            continue;
        }
        let response = server.request(&method, &params);
        let raw_id = id.as_ref().map(json_id).unwrap_or_else(|| "null".into());
        let payload = match response {
            Ok(result) => format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                raw_id, result
            ),
            Err((code, message)) => format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":{},\"message\":{}}}}}",
                raw_id,
                code,
                json::quote(&message)
            ),
        };
        if write_message(&mut writer, &payload).is_err() {
            return 1;
        }
    }
}

fn json_id(value: &Json) -> String {
    match value {
        Json::Str(s) => json::quote(s),
        Json::Num(n) => {
            if n.fract() == 0.0 {
                format!("{}", *n as i64)
            } else {
                format!("{}", n)
            }
        }
        _ => "null".into(),
    }
}

fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let t = line.trim_end_matches(['\r', '\n']);
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            if k.trim().eq_ignore_ascii_case("Content-Length") {
                content_length = v.trim().parse().ok();
            }
        }
    }
    let len = content_length.unwrap_or(0);
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(Some(String::from_utf8_lossy(&buf).to_string()))
}

fn write_message<W: Write>(writer: &mut W, payload: &str) -> io::Result<()> {
    write!(writer, "Content-Length: {}\r\n\r\n{}", payload.len(), payload)?;
    writer.flush()
}

struct Server {
    docs: HashMap<String, String>,
    root: Option<String>,
    module_paths: Vec<String>,
    shutdown: bool,
    pending_notifications: Vec<String>,
}

impl Server {
    fn notification(&mut self, method: &str, params: &Json) {
        match method {
            "textDocument/didOpen" => {
                if let Some(td) = params.get("textDocument") {
                    if let (Some(uri), Some(text)) = (
                        td.get("uri").and_then(|v| v.as_str()),
                        td.get("text").and_then(|v| v.as_str()),
                    ) {
                        if let Some(path) = uri_to_path(uri) {
                            self.docs.insert(norm_key(&path), text.to_string());
                            self.publish_diagnostics(&path);
                        }
                    }
                }
            }
            "textDocument/didChange" => {
                if let Some(td) = params.get("textDocument") {
                    if let Some(uri) = td.get("uri").and_then(|v| v.as_str()) {
                        if let Some(path) = uri_to_path(uri) {
                            if let Some(changes) =
                                params.get("contentChanges").and_then(|v| v.as_array())
                            {
                                let mut source = self.doc_text(&path);
                                for change in changes {
                                    source = apply_content_change(&source, change);
                                }
                                self.docs.insert(norm_key(&path), source);
                                self.publish_diagnostics(&path);
                            }
                        }
                    }
                }
            }
            "textDocument/didSave" => {
                if let Some(td) = params.get("textDocument") {
                    if let Some(uri) = td.get("uri").and_then(|v| v.as_str()) {
                        if let Some(path) = uri_to_path(uri) {
                            if let Some(text) = params.get("text").and_then(|v| v.as_str()) {
                                self.docs.insert(norm_key(&path), text.to_string());
                            }
                            self.publish_diagnostics(&path);
                        }
                    }
                }
            }
            "textDocument/didClose" => {
                if let Some(td) = params.get("textDocument") {
                    if let Some(uri) = td.get("uri").and_then(|v| v.as_str()) {
                        if let Some(path) = uri_to_path(uri) {
                            self.docs.remove(&norm_key(&path));
                            self.send_notification(
                                "textDocument/publishDiagnostics",
                                &format!(
                                    "{{\"uri\":{},\"diagnostics\":[]}}",
                                    json::quote(&path_to_uri(&path))
                                ),
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn request(&mut self, method: &str, params: &Json) -> Result<String, (i32, String)> {
        match method {
            "initialize" => self.initialize(params),
            "shutdown" => {
                self.shutdown = true;
                Ok("null".into())
            }
            "textDocument/hover" => self.hover(params),
            "textDocument/completion" => self.completion(params),
            "textDocument/signatureHelp" => self.signature_help(params),
            "textDocument/definition" => self.definition(params),
            "textDocument/references" => self.references(params),
            "textDocument/prepareRename" => self.prepare_rename(params),
            "textDocument/rename" => self.rename(params),
            "textDocument/semanticTokens/full" => self.semantic_tokens(params),
            "textDocument/formatting" => self.formatting(params),
            "textDocument/codeAction" => self.code_action(params),
            "textDocument/documentSymbol" => self.document_symbols(params),
            "textDocument/prepareCallHierarchy" => self.prepare_call_hierarchy(params),
            "callHierarchy/incomingCalls" => self.incoming_calls(params),
            "callHierarchy/outgoingCalls" => self.outgoing_calls(params),
            "workspace/symbol" => self.workspace_symbols(params),
            other => Err((-32601, format!("method not found: {}", other))),
        }
    }

    fn initialize(&mut self, params: &Json) -> Result<String, (i32, String)> {
        if let Some(root_uri) = params.get("rootUri").and_then(|v| v.as_str()) {
            if let Some(path) = uri_to_path(root_uri) {
                self.root = Some(path);
            }
        } else if let Some(root_path) = params.get("rootPath").and_then(|v| v.as_str()) {
            self.root = Some(root_path.to_string());
        }
        if self.root.is_none() {
            if let Some(folders) = params.get("workspaceFolders").and_then(|v| v.as_array()) {
                if let Some(uri) = folders
                    .first()
                    .and_then(|f| f.get("uri"))
                    .and_then(|v| v.as_str())
                {
                    self.root = uri_to_path(uri);
                }
            }
        }
        if let Some(opts) = params.get("initializationOptions") {
            if let Some(paths) = opts.get("modulePaths").and_then(|v| v.as_array()) {
                self.module_paths = paths
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect();
            }
        }
        let token_types = json::arr_of(
            &TOKEN_TYPES
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
        );
        Ok(format!(
            "{{\"capabilities\":{{\
             \"textDocumentSync\":{{\"openClose\":true,\"change\":2,\"save\":{{\"includeText\":true}}}},\
             \"hoverProvider\":true,\
             \"completionProvider\":{{\"triggerCharacters\":[\".\",\":\"]}},\
             \"signatureHelpProvider\":{{\"triggerCharacters\":[\"(\",\",\"]}},\
             \"definitionProvider\":true,\
             \"referencesProvider\":true,\
             \"documentSymbolProvider\":true,\
             \"workspaceSymbolProvider\":true,\
             \"codeActionProvider\":true,\
             \"callHierarchyProvider\":true,\
             \"renameProvider\":{{\"prepareProvider\":true}},\
             \"semanticTokensProvider\":{{\"legend\":{{\"tokenTypes\":{},\"tokenModifiers\":[]}},\"full\":true}},\
             \"documentFormattingProvider\":true\
             }},\"serverInfo\":{{\"name\":\"ironlsp\",\"version\":\"{}\"}}}}",
            token_types,
            env!("CARGO_PKG_VERSION")
        ))
    }

    fn document_path(&self, params: &Json) -> Option<String> {
        params
            .get("textDocument")
            .and_then(|td| td.get("uri"))
            .and_then(|v| v.as_str())
            .and_then(uri_to_path)
    }

    fn doc_text(&self, path: &str) -> String {
        self.docs
            .get(&norm_key(path))
            .cloned()
            .or_else(|| std::fs::read_to_string(path).ok())
            .unwrap_or_default()
    }

    fn analyzer_request(
        &self,
        method: &str,
        path: &str,
        extra: Vec<(String, Json)>,
    ) -> Result<Json, (i32, String)> {
        let key = norm_key(path);
        let text = self.doc_text(path);
        let root = self
            .find_root(path)
            .unwrap_or_else(|| path.to_string());
        let mut fields = vec![
            ("id".to_string(), Json::Num(1.0)),
            ("method".to_string(), Json::Str(method.to_string())),
            ("root".to_string(), Json::Str(root)),
            ("file".to_string(), Json::Str(path.to_string())),
            ("text".to_string(), Json::Str(text)),
            (
                "overrides".to_string(),
                Json::Obj(
                    self.docs
                        .iter()
                        .map(|(k, v)| (k.clone(), Json::Str(v.clone())))
                        .collect(),
                ),
            ),
            (
                "modulePaths".to_string(),
                Json::Arr(
                    self.module_paths
                        .iter()
                        .map(|s| Json::Str(s.clone()))
                        .collect(),
                ),
            ),
        ];
        let _ = key;
        fields.extend(extra);
        let req = Json::Obj(fields);
        let raw = analyzer::handle_request(&req);
        Json::parse(&raw).map_err(|e| (-32603, format!("analyzer error: {}", e)))
    }

    fn find_root(&self, file: &str) -> Option<String> {
        let mut dir = Path::new(file).parent()?.to_path_buf();
        for _ in 0..8 {
            let candidate = dir.join("root.fe");
            if candidate.is_file() {
                return Some(candidate.display().to_string());
            }
            if let Some(parent) = dir.parent() {
                if parent == dir {
                    break;
                }
                dir = parent.to_path_buf();
            } else {
                break;
            }
        }
        self.root
            .as_ref()
            .map(|r| Path::new(r).join("root.fe").display().to_string())
    }

    fn publish_diagnostics(&mut self, path: &str) {
        let Ok(resp) = self.analyzer_request("analyze", path, Vec::new()) else {
            return;
        };
        let mut by_uri: HashMap<String, Vec<String>> = HashMap::new();
        if let Some(diags) = resp.get("diagnostics").and_then(|v| v.as_array()) {
            for d in diags {
                let Some(file) = d.get("file").and_then(|v| v.as_str()) else {
                    continue;
                };
                let normalized = norm_key(file);
                let source = self.doc_text(&normalized);
                let start = analyzer_pos_to_lsp(&source, d.get("line"), d.get("column"));
                let end = analyzer_pos_to_lsp(&source, d.get("endLine"), d.get("endColumn"));
                let severity = match d.get("severity").and_then(|v| v.as_str()) {
                    Some("warning") => 2,
                    _ => 1,
                };
                let code = d.get("code").and_then(|v| v.as_str()).unwrap_or("");
                let msg = d.get("message").and_then(|v| v.as_str()).unwrap_or("error");
                let item = format!(
                    "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"severity\":{},\"code\":{},\"source\":\"iron\",\"message\":{}}}",
                    start.0,
                    start.1,
                    end.0,
                    end.1,
                    severity,
                    json::quote(code),
                    json::quote(msg)
                );
                by_uri
                    .entry(path_to_uri(&normalized))
                    .or_default()
                    .push(item);
            }
        }
        let active_uri = path_to_uri(path);
        if !by_uri.contains_key(&active_uri) {
            by_uri.insert(active_uri.clone(), Vec::new());
        }
        for (uri, items) in by_uri {
            let params = format!(
                "{{\"uri\":{},\"diagnostics\":[{}]}}",
                json::quote(&uri),
                items.join(",")
            );
            self.send_notification("textDocument/publishDiagnostics", &params);
        }
    }

    fn send_notification(&mut self, method: &str, params_raw: &str) {
        self.pending_notifications.push(format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":{},\"params\":{}}}",
            json::quote(method),
            params_raw
        ));
    }

    fn lsp_position(&self, params: &Json) -> Option<(String, u32, u32, String, Json)> {
        let path = self.document_path(params)?;
        let source = self.doc_text(&path);
        let pos = params.get("position")?;
        let line = pos.get("line").and_then(|v| v.as_u32()).unwrap_or(0);
        let character = pos.get("character").and_then(|v| v.as_u32()).unwrap_or(0);
        let (line1, col1) = lsp_to_analyzer(&source, line, character);
        Some((path, line1, col1, source, pos.clone()))
    }

    fn hover(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some((path, line, col, source, _)) = self.lsp_position(params) else {
            return Ok("null".into());
        };
        let resp = self.analyzer_request("analyze", &path, Vec::new())?;
        let model = resp.get("model").cloned().unwrap_or(Json::Null);
        let hovers = model
            .get("hovers")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let mut best: Option<(u32, &Json)> = None;
        for h in &hovers {
            let l = h.get("line").and_then(|v| v.as_u32()).unwrap_or(0);
            let c = h.get("column").and_then(|v| v.as_u32()).unwrap_or(0);
            let el = h.get("endLine").and_then(|v| v.as_u32()).unwrap_or(l);
            let ec = h.get("endColumn").and_then(|v| v.as_u32()).unwrap_or(c);
            let inside = (line > l || (line == l && col >= c))
                && (line < el || (line == el && col <= ec));
            if inside {
                let size = (el.saturating_sub(l) * 1000 + ec.saturating_sub(c)).max(1);
                if best.map_or(true, |(bs, _)| size < bs) {
                    best = Some((size, h));
                }
            }
        }
        let Some((_, h)) = best else {
            return Ok("null".into());
        };
        let title = h.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let detail = h.get("detail").and_then(|v| v.as_str()).unwrap_or("");
        let mut markdown = format!("```iron\n{}\n```", title);
        if !detail.is_empty() {
            markdown.push_str("\n\n");
            markdown.push_str(detail);
        }
        let range = format!(
            "{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}}",
            h.get("line").and_then(|v| v.as_u32()).unwrap_or(1).saturating_sub(1),
            char_col_to_utf16(&source, h.get("line").and_then(|v| v.as_u32()).unwrap_or(1), h.get("column").and_then(|v| v.as_u32()).unwrap_or(1)),
            h.get("endLine").and_then(|v| v.as_u32()).unwrap_or(1).saturating_sub(1),
            char_col_to_utf16(&source, h.get("endLine").and_then(|v| v.as_u32()).unwrap_or(1), h.get("endColumn").and_then(|v| v.as_u32()).unwrap_or(1))
        );
        let mut b = Builder::new();
        b.begin_obj();
        let mut f = true;
        b.kv_raw(&mut f, "contents", &format!(
            "{{\"kind\":\"markdown\",\"value\":{}}}",
            json::quote(&markdown)
        ));
        b.kv_raw(&mut f, "range", &range);
        b.end_obj();
        Ok(b.finish())
    }

    fn completion(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some((path, line, col, _, _)) = self.lsp_position(params) else {
            return Ok("{\"isIncomplete\":false,\"items\":[]}".into());
        };
        let resp = self.analyzer_request(
            "complete",
            &path,
            vec![
                ("line".into(), Json::Num(line as f64)),
                ("column".into(), Json::Num(col as f64)),
            ],
        )?;
        let items = resp
            .get("items")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let mut out = Vec::new();
        for item in &items {
            let label = item.get("label").and_then(|v| v.as_str()).unwrap_or("");
            let kind = item.get("kind").and_then(|v| v.as_str()).unwrap_or("text");
            let detail = item.get("detail").and_then(|v| v.as_str()).unwrap_or("");
            let doc = item.get("documentation").and_then(|v| v.as_str()).unwrap_or("");
            out.push(format!(
                "{{\"label\":{},\"kind\":{},\"detail\":{},\"documentation\":{}}}",
                json::quote(label),
                completion_kind(kind),
                json::quote(detail),
                json::quote(doc)
            ));
        }
        Ok(format!(
            "{{\"isIncomplete\":false,\"items\":[{}]}}",
            out.join(",")
        ))
    }

    fn signature_help(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some((path, line, col, source, _)) = self.lsp_position(params) else {
            return Ok("null".into());
        };
        let resp = self.analyzer_request("analyze", &path, Vec::new())?;
        let model = resp.get("model").cloned().unwrap_or(Json::Null);
        let calls = model
            .get("calls")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let cursor = char_offset_lsp(&source, line, col);
        let mut best: Option<(usize, &Json)> = None;
        for call in &calls {
            let l = call.get("line").and_then(|v| v.as_u32()).unwrap_or(0);
            let c = call.get("column").and_then(|v| v.as_u32()).unwrap_or(0);
            let el = call.get("endLine").and_then(|v| v.as_u32()).unwrap_or(l);
            let ec = call.get("endColumn").and_then(|v| v.as_u32()).unwrap_or(c);
            let open_l = call.get("openLine").and_then(|v| v.as_u32()).unwrap_or(l);
            let open_c = call.get("openColumn").and_then(|v| v.as_u32()).unwrap_or(c);
            let start = char_offset_lsp(&source, l, c);
            let end = char_offset_lsp(&source, el, ec);
            let open = char_offset_lsp(&source, open_l, open_c);
            if cursor >= open && cursor <= end && (line > l || (line == l && col >= c)) {
                let size = end.saturating_sub(start);
                if best.map_or(true, |(bs, _)| size < bs) {
                    best = Some((size, call));
                }
            }
        }
        let Some((_, call)) = best else {
            return Ok("null".into());
        };
        let name = call.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let ret = call.get("ret").and_then(|v| v.as_str()).unwrap_or("()");
        let seen_params: Vec<String> = call
            .get("params")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| p.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let label = if ret == "()" || ret.is_empty() {
            format!("{}({})", name, seen_params.join(", "))
        } else {
            format!("{}({}) -> {}", name, seen_params.join(", "), ret)
        };
        let open_l = call.get("openLine").and_then(|v| v.as_u32()).unwrap_or(1);
        let open_c = call.get("openColumn").and_then(|v| v.as_u32()).unwrap_or(1);
        let open = char_offset_lsp(&source, open_l, open_c);
        let active = active_parameter(&source, open, cursor);
        let params_json: Vec<String> = seen_params
            .iter()
            .map(|p| format!("{{\"label\":{}}}", json::quote(p)))
            .collect();
        Ok(format!(
            "{{\"signatures\":[{{\"label\":{},\"parameters\":[{}]}}],\"activeSignature\":0,\"activeParameter\":{}}}",
            json::quote(&label),
            params_json.join(","),
            active
        ))
    }

    fn definition(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some((path, line, col, _, _)) = self.lsp_position(params) else {
            return Ok("null".into());
        };
        let resp = self.analyzer_request(
            "definition",
            &path,
            vec![
                ("line".into(), Json::Num(line as f64)),
                ("column".into(), Json::Num(col as f64)),
            ],
        )?;
        let Some(loc) = resp.get("location") else {
            return Ok("null".into());
        };
        if *loc == Json::Null {
            return Ok("null".into());
        }
        let file = loc.get("file").and_then(|v| v.as_str()).unwrap_or("");
        let source = self.doc_text(file);
        let range = analyzer_range_json(
            &source,
            loc.get("line").and_then(|v| v.as_u32()).unwrap_or(1),
            loc.get("column").and_then(|v| v.as_u32()).unwrap_or(1),
            loc.get("endLine").and_then(|v| v.as_u32()).unwrap_or(1),
            loc.get("endColumn").and_then(|v| v.as_u32()).unwrap_or(1),
        );
        Ok(format!(
            "{{\"uri\":{},\"range\":{}}}",
            json::quote(&path_to_uri(file)),
            range
        ))
    }

    fn references(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some((path, line, col, _, _)) = self.lsp_position(params) else {
            return Ok("[]".into());
        };
        let resp = self.analyzer_request(
            "references",
            &path,
            vec![
                ("line".into(), Json::Num(line as f64)),
                ("column".into(), Json::Num(col as f64)),
            ],
        )?;
        let locs = resp
            .get("locations")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let mut out = Vec::new();
        for loc in &locs {
            let file = loc.get("file").and_then(|v| v.as_str()).unwrap_or("");
            let source = self.doc_text(file);
            let range = analyzer_range_json(
                &source,
                loc.get("line").and_then(|v| v.as_u32()).unwrap_or(1),
                loc.get("column").and_then(|v| v.as_u32()).unwrap_or(1),
                loc.get("endLine").and_then(|v| v.as_u32()).unwrap_or(1),
                loc.get("endColumn").and_then(|v| v.as_u32()).unwrap_or(1),
            );
            out.push(format!(
                "{{\"uri\":{},\"range\":{}}}",
                json::quote(&path_to_uri(file)),
                range
            ));
        }
        Ok(format!("[{}]", out.join(",")))
    }

    fn prepare_rename(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some((path, line, col, source, _)) = self.lsp_position(params) else {
            return Ok("null".into());
        };
        let resp = self.analyzer_request(
            "prepareRename",
            &path,
            vec![
                ("line".into(), Json::Num(line as f64)),
                ("column".into(), Json::Num(col as f64)),
            ],
        )?;
        let range = resp.get("range").cloned().unwrap_or(Json::Null);
        if range == Json::Null {
            return Ok("null".into());
        }
        let range_json = analyzer_range_json(
            &source,
            range.get("line").and_then(|v| v.as_u32()).unwrap_or(1),
            range.get("column").and_then(|v| v.as_u32()).unwrap_or(1),
            range.get("endLine").and_then(|v| v.as_u32()).unwrap_or(1),
            range.get("endColumn").and_then(|v| v.as_u32()).unwrap_or(1),
        );
        Ok(format!(
            "{{\"range\":{},\"placeholder\":{}}}",
            range_json,
            json::quote(resp.get("name").and_then(|v| v.as_str()).unwrap_or(""))
        ))
    }

    fn rename(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some((path, line, col, _, _)) = self.lsp_position(params) else {
            return Err((-32602, "no symbol at position".into()));
        };
        let new_name = params
            .get("newName")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let resp = self.analyzer_request(
            "rename",
            &path,
            vec![
                ("line".into(), Json::Num(line as f64)),
                ("column".into(), Json::Num(col as f64)),
                ("newName".into(), Json::Str(new_name.to_string())),
            ],
        )?;
        if let Some(err) = resp.get("error").and_then(|v| v.as_str()) {
            return Err((-32602, err.to_string()));
        }
        let edits = resp
            .get("edits")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let mut by_file: HashMap<String, Vec<String>> = HashMap::new();
        for edit in &edits {
            let file = edit.get("file").and_then(|v| v.as_str()).unwrap_or("");
            let source = self.doc_text(file);
            let range = analyzer_range_json(
                &source,
                edit.get("line").and_then(|v| v.as_u32()).unwrap_or(1),
                edit.get("column").and_then(|v| v.as_u32()).unwrap_or(1),
                edit.get("endLine").and_then(|v| v.as_u32()).unwrap_or(1),
                edit.get("endColumn").and_then(|v| v.as_u32()).unwrap_or(1),
            );
            let text = edit.get("newText").and_then(|v| v.as_str()).unwrap_or("");
            by_file.entry(path_to_uri(file)).or_default().push(format!(
                "{{\"range\":{},\"newText\":{}}}",
                range,
                json::quote(text)
            ));
        }
        let changes: Vec<String> = by_file
            .iter()
            .map(|(uri, edits)| {
                format!(
                    "{}:[{}]",
                    json::quote(uri),
                    edits.join(",")
                )
            })
            .collect();
        Ok(format!("{{\"changes\":{{{}}}}}", changes.join(",")))
    }

    fn semantic_tokens(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some((path, _, _, source, _)) = self.lsp_position(params) else {
            return Ok("{\"data\":[]}".into());
        };
        let resp = self.analyzer_request("semanticTokens", &path, Vec::new())?;
        let tokens = resp
            .get("tokens")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let mut data: Vec<i64> = Vec::new();
        let mut prev_line = 0i64;
        let mut prev_start = 0i64;
        for tok in &tokens {
            let line1 = tok.get("line").and_then(|v| v.as_u32()).unwrap_or(1).max(1);
            let col1 = tok.get("column").and_then(|v| v.as_u32()).unwrap_or(1).max(1);
            let len_chars = tok.get("length").and_then(|v| v.as_u32()).unwrap_or(0) as usize;
            let ty = tok.get("type").and_then(|v| v.as_str()).unwrap_or("variable");
            let line0 = (line1 - 1) as i64;
            let start = char_col_to_utf16(&source, line1, col1) as i64;
            let len_utf16 = substring_utf16_len(&source, line1, col1, len_chars) as i64;
            let Some(type_index) = TOKEN_TYPES.iter().position(|t| *t == ty) else {
                continue;
            };
            let delta_line = line0 - prev_line;
            let delta_start = if delta_line == 0 {
                start - prev_start
            } else {
                start
            };
            data.extend([delta_line, delta_start, len_utf16, type_index as i64, 0]);
            prev_line = line0;
            prev_start = start;
        }
        let parts: Vec<String> = data.iter().map(|n| n.to_string()).collect();
        Ok(format!("{{\"data\":[{}]}}", parts.join(",")))
    }

    fn formatting(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some(path) = self.document_path(params) else {
            return Ok("[]".into());
        };
        let source = self.doc_text(&path);
        let formatted = formatter::format_source(&source);
        if formatted == source {
            return Ok("[]".into());
        }
        let lines: Vec<&str> = source.split('\n').collect();
        let last_line = lines.len().saturating_sub(1);
        let last_char = lines
            .last()
            .map(|l| l.trim_end_matches('\r').encode_utf16().count())
            .unwrap_or(0);
        Ok(format!(
            "[{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{},\"character\":{}}}}},\"newText\":{}}}]",
            last_line,
            last_char,
            json::quote(&formatted)
        ))
    }

    fn code_action(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some(path) = self.document_path(params) else {
            return Ok("[]".into());
        };
        let source = self.doc_text(&path);
        let resp = self.analyzer_request("analyze", &path, Vec::new())?;
        let uri = path_to_uri(&path);
        let selection = params.get("range").and_then(|r| {
            let start = r.get("start")?;
            let end = r.get("end")?;
            Some((
                (
                    start.get("line").and_then(|v| v.as_u32()).unwrap_or(0),
                    start.get("character").and_then(|v| v.as_u32()).unwrap_or(0),
                ),
                (
                    end.get("line").and_then(|v| v.as_u32()).unwrap_or(0),
                    end.get("character").and_then(|v| v.as_u32()).unwrap_or(0),
                ),
            ))
        });
        let mut actions: Vec<String> = Vec::new();
        if let Some(diags) = resp.get("diagnostics").and_then(|v| v.as_array()) {
            for d in diags {
                let file = d.get("file").and_then(|v| v.as_str()).unwrap_or("");
                if norm_key(file) != norm_key(&path) {
                    continue;
                }
                let start = analyzer_pos_to_lsp(&source, d.get("line"), d.get("column"));
                let end = analyzer_pos_to_lsp(&source, d.get("endLine"), d.get("endColumn"));
                if let Some((sel_start, sel_end)) = selection {
                    if end < sel_start || start > sel_end {
                        continue;
                    }
                }
                let code = d.get("code").and_then(|v| v.as_str()).unwrap_or("");
                let message = d.get("message").and_then(|v| v.as_str()).unwrap_or("");
                let source_name = d.get("source").and_then(|v| v.as_str()).unwrap_or("ironlint");
                let severity = match d.get("severity").and_then(|v| v.as_str()) {
                    Some("warning") => 2,
                    _ => 1,
                };
                let diag_json = format!(
                    "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"severity\":{},\"code\":{},\"source\":{},\"message\":{}}}",
                    start.0,
                    start.1,
                    end.0,
                    end.1,
                    severity,
                    json::quote(code),
                    json::quote(source_name),
                    json::quote(message)
                );
                if code == "unused_mut" {
                    let name_offset = lsp_to_byte_offset(&source, start.0, start.1);
                    if let Some(mut_offset) = find_preceding_mut(&source, name_offset) {
                        let mut_start = byte_offset_to_lsp_position(&source, mut_offset);
                        actions.push(format!(
                            "{{\"title\":\"Remove unnecessary `mut`\",\"kind\":\"quickfix\",\"isPreferred\":true,\"diagnostics\":[{}],\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"newText\":\"\"}}]}}}}}}",
                            diag_json,
                            json::quote(&uri),
                            mut_start.0,
                            mut_start.1,
                            start.0,
                            start.1
                        ));
                    }
                } else if code == "unused_variable" {
                    let start_off = lsp_to_byte_offset(&source, start.0, start.1);
                    let end_off = lsp_to_byte_offset(&source, end.0, end.1);
                    if start_off < end_off && end_off <= source.len() && source.is_char_boundary(start_off) && source.is_char_boundary(end_off) {
                        let name = &source[start_off..end_off];
                        if !name.is_empty() && !name.starts_with('_') {
                            actions.push(format!(
                                "{{\"title\":\"Prefix unused binding with `_`\",\"kind\":\"quickfix\",\"isPreferred\":true,\"diagnostics\":[{}],\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"newText\":{}}}]}}}}}}",
                                diag_json,
                                json::quote(&uri),
                                start.0,
                                start.1,
                                end.0,
                                end.1,
                                json::quote(&format!("_{}", name))
                            ));
                        }
                    }
                }
            }
        }
        Ok(format!("[{}]", actions.join(",")))
    }

    fn function_symbols(&self, path: &str) -> Result<Vec<FunctionSymbol>, (i32, String)> {
        let uri = path_to_uri(path);
        let params = Json::Obj(vec![(
            "textDocument".to_string(),
            Json::Obj(vec![("uri".to_string(), Json::Str(uri))]),
        )]);
        let raw = self.document_symbols(&params)?;
        let parsed = Json::parse(&raw).map_err(|e| (-32603, format!("symbol parse: {}", e)))?;
        let mut out = Vec::new();
        if let Some(items) = parsed.as_array() {
            collect_function_symbols(items, &mut out);
        }
        Ok(out)
    }

    fn prepare_call_hierarchy(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some(path) = self.document_path(params) else {
            return Ok("null".into());
        };
        let position = match params.get("position") {
            Some(p) => p,
            None => return Ok("null".into()),
        };
        let line = position.get("line").and_then(|v| v.as_u32()).unwrap_or(0);
        let character = position
            .get("character")
            .and_then(|v| v.as_u32())
            .unwrap_or(0);
        let symbols = self.function_symbols(&path)?;
        match find_function_symbol(&symbols, line, character) {
            Some(sym) => Ok(call_hierarchy_item_json(sym, &path_to_uri(&path))),
            None => Ok("null".into()),
        }
    }

    fn incoming_calls(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some(item) = params.get("item") else {
            return Ok("[]".into());
        };
        let Some(uri) = item.get("uri").and_then(|v| v.as_str()) else {
            return Ok("[]".into());
        };
        let Some(path) = uri_to_path(uri) else {
            return Ok("[]".into());
        };
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let target_range = item
            .get("selectionRange")
            .or_else(|| item.get("range"))
            .and_then(LspRange::from_json);
        let Some(target_range) = target_range else {
            return Ok("[]".into());
        };
        let target_source = self.doc_text(&path);
        let (_, target_col) =
            lsp_to_analyzer(&target_source, target_range.sl, target_range.sc);
        let target_line = target_range.sl + 1;
        let resp = self.analyzer_request("analyze", &path, Vec::new())?;
        let model = resp.get("model").cloned().unwrap_or(Json::Null);
        let calls = model
            .get("calls")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let defs = model
            .get("defs")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let source = self.doc_text(&path);
        let symbols = self.function_symbols(&path)?;
        let mut groups: Vec<(String, FunctionSymbol, Vec<LspRange>)> = Vec::new();
        for call in &calls {
            let Some(def) = def_for_call(call, &defs) else {
                continue;
            };
            let target_file = def.get("targetFile").and_then(|v| v.as_str()).unwrap_or("");
            let def_name = def.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let def_line = def.get("targetLine").and_then(|v| v.as_u32()).unwrap_or(0);
            let def_col = def.get("targetColumn").and_then(|v| v.as_u32()).unwrap_or(0);
            if norm_key(target_file) != norm_key(&path)
                || def_line != target_line
                || def_col != target_col
                || def_name != name
            {
                continue;
            }
            let call_range = call_range_lsp(&source, call);
            let caller = find_function_symbol(&symbols, call_range.sl, call_range.sc);
            let Some(caller) = caller else {
                continue;
            };
            let key = format!(
                "{}:{}:{}:{}:{}",
                caller.name,
                caller.range.sl,
                caller.range.sc,
                caller.selection.sl,
                caller.selection.sc
            );
            if let Some((_, _, ranges)) = groups.iter_mut().find(|(k, _, _)| *k == key) {
                ranges.push(call_range);
            } else {
                groups.push((key, caller.clone(), vec![call_range]));
            }
        }
        let uri = path_to_uri(&path);
        let items: Vec<String> = groups
            .iter()
            .map(|(_, caller, ranges)| {
                let range_parts: Vec<String> = ranges.iter().map(|r| r.to_json()).collect();
                format!(
                    "{{\"from\":{},\"fromRanges\":[{}]}}",
                    call_hierarchy_item_json(caller, &uri),
                    range_parts.join(",")
                )
            })
            .collect();
        Ok(format!("[{}]", items.join(",")))
    }

    fn outgoing_calls(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some(item) = params.get("item") else {
            return Ok("[]".into());
        };
        let Some(uri) = item.get("uri").and_then(|v| v.as_str()) else {
            return Ok("[]".into());
        };
        let Some(path) = uri_to_path(uri) else {
            return Ok("[]".into());
        };
        let source_range = item
            .get("range")
            .or_else(|| item.get("selectionRange"))
            .and_then(LspRange::from_json);
        let Some(source_range) = source_range else {
            return Ok("[]".into());
        };
        let resp = self.analyzer_request("analyze", &path, Vec::new())?;
        let model = resp.get("model").cloned().unwrap_or(Json::Null);
        let calls = model
            .get("calls")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let defs = model
            .get("defs")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let source = self.doc_text(&path);
        let mut groups: Vec<(String, FunctionSymbol, String, Vec<LspRange>)> = Vec::new();
        for call in &calls {
            let call_range = call_range_lsp(&source, call);
            if !source_range.contains_point(call_range.sl, call_range.sc) {
                continue;
            }
            let Some(def) = def_for_call(call, &defs) else {
                continue;
            };
            let target_file = def.get("targetFile").and_then(|v| v.as_str()).unwrap_or("");
            let def_name = def.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let target_line = def.get("targetLine").and_then(|v| v.as_u32()).unwrap_or(1);
            let target_col = def.get("targetColumn").and_then(|v| v.as_u32()).unwrap_or(1);
            let target_end_line = def
                .get("targetEndLine")
                .and_then(|v| v.as_u32())
                .unwrap_or(target_line);
            let target_end_col = def
                .get("targetEndColumn")
                .and_then(|v| v.as_u32())
                .unwrap_or(target_col + def_name.chars().count() as u32);
            let target_source = self.doc_text(target_file);
            let start = analyzer_to_lsp_pos(&target_source, target_line, target_col);
            let end = analyzer_to_lsp_pos(&target_source, target_end_line, target_end_col);
            let selection = LspRange {
                sl: start.0,
                sc: start.1,
                el: end.0,
                ec: end.1,
            };
            let kind_text = def.get("kind").and_then(|v| v.as_str()).unwrap_or("function");
            let kind = if kind_text == "method" { 6 } else { 12 };
            let target = FunctionSymbol {
                name: def_name.to_string(),
                detail: String::new(),
                kind,
                range: selection,
                selection,
            };
            let key = format!(
                "{}:{}:{}:{}:{}",
                target_file, target_line, target_col, def_name, kind
            );
            let target_uri = path_to_uri(target_file);
            if let Some((_, _, _, ranges)) =
                groups.iter_mut().find(|(k, _, _, _)| *k == key)
            {
                ranges.push(call_range);
            } else {
                groups.push((key, target, target_uri, vec![call_range]));
            }
        }
        let items: Vec<String> = groups
            .iter()
            .map(|(_, target, target_uri, ranges)| {
                let range_parts: Vec<String> = ranges.iter().map(|r| r.to_json()).collect();
                format!(
                    "{{\"to\":{},\"fromRanges\":[{}]}}",
                    call_hierarchy_item_json(target, target_uri),
                    range_parts.join(",")
                )
            })
            .collect();
        Ok(format!("[{}]", items.join(",")))
    }

    fn document_symbols(&self, params: &Json) -> Result<String, (i32, String)> {
        let Some(path) = self.document_path(params) else {
            return Ok("[]".into());
        };
        let resp = self.analyzer_request("documentSymbols", &path, Vec::new())?;
        let source = self.doc_text(&path);
        let symbols = resp
            .get("symbols")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let items: Vec<String> = symbols
            .iter()
            .map(|sym| lsp_document_symbol(sym, &source))
            .collect();
        Ok(format!("[{}]", items.join(",")))
    }

    fn workspace_symbols(&self, params: &Json) -> Result<String, (i32, String)> {
        let query = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
        let path = self
            .root
            .as_deref()
            .map(|root| Path::new(root).join("root.fe").display().to_string())
            .unwrap_or_default();
        if path.is_empty() {
            return Ok("[]".into());
        }
        let resp = self.analyzer_request(
            "workspaceSymbols",
            &path,
            vec![("query".into(), Json::Str(query.to_string()))],
        )?;
        let symbols = resp
            .get("symbols")
            .and_then(|v| v.as_array())
            .map(|v| v.to_vec())
            .unwrap_or_default();
        let mut out = Vec::new();
        for sym in &symbols {
            let name = sym.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let kind = sym.get("kind").and_then(|v| v.as_str()).unwrap_or("variable");
            let file = sym.get("file").and_then(|v| v.as_str()).unwrap_or("");
            let source = self.doc_text(file);
            let range = analyzer_range_json(
                &source,
                sym.get("line").and_then(|v| v.as_u32()).unwrap_or(1),
                sym.get("column").and_then(|v| v.as_u32()).unwrap_or(1),
                sym.get("endLine").and_then(|v| v.as_u32()).unwrap_or(1),
                sym.get("endColumn").and_then(|v| v.as_u32()).unwrap_or(1),
            );
            let container = sym
                .get("containerName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            out.push(format!(
                "{{\"name\":{},\"kind\":{},\"location\":{{\"uri\":{},\"range\":{}}},\"containerName\":{}}}",
                json::quote(name),
                symbol_kind(kind),
                json::quote(&path_to_uri(file)),
                range,
                json::quote(container)
            ));
        }
        Ok(format!("[{}]", out.join(",")))
    }
}

fn completion_kind(kind: &str) -> u32 {
    match kind {
        "function" => 3,
        "method" => 2,
        "field" => 5,
        "property" => 10,
        "variable" => 6,
        "parameter" => 6,
        "keyword" => 14,
        "type" => 7,
        "interface" => 8,
        "enumMember" => 20,
        "constant" => 21,
        "module" => 9,
        "macro" => 3,
        _ => 1,
    }
}

fn symbol_kind(kind: &str) -> u32 {
    match kind {
        "module" => 2,
        "namespace" => 3,
        "class" => 5,
        "method" => 6,
        "property" => 7,
        "field" => 8,
        "enum" => 10,
        "interface" | "trait" => 11,
        "function" | "macro" => 12,
        "variable" => 13,
        "constant" => 14,
        "enumMember" => 22,
        "struct" => 23,
        "type" | "typeAlias" => 26,
        _ => 13,
    }
}

fn lsp_document_symbol(sym: &Json, source: &str) -> String {
    let name = sym.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let detail = sym.get("detail").and_then(|v| v.as_str()).unwrap_or("");
    let kind = sym.get("kind").and_then(|v| v.as_str()).unwrap_or("variable");
    let range = analyzer_range_json(
        source,
        sym.get("line").and_then(|v| v.as_u32()).unwrap_or(1),
        sym.get("column").and_then(|v| v.as_u32()).unwrap_or(1),
        sym.get("endLine").and_then(|v| v.as_u32()).unwrap_or(1),
        sym.get("endColumn").and_then(|v| v.as_u32()).unwrap_or(1),
    );
    let selection = analyzer_range_json(
        source,
        sym.get("selectionLine").and_then(|v| v.as_u32()).unwrap_or(1),
        sym.get("selectionColumn").and_then(|v| v.as_u32()).unwrap_or(1),
        sym.get("selectionEndLine").and_then(|v| v.as_u32()).unwrap_or(1),
        sym.get("selectionEndColumn").and_then(|v| v.as_u32()).unwrap_or(1),
    );
    let children: Vec<String> = sym
        .get("children")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().map(|c| lsp_document_symbol(c, source)).collect())
        .unwrap_or_default();
    format!(
        "{{\"name\":{},\"detail\":{},\"kind\":{},\"range\":{},\"selectionRange\":{},\"children\":[{}]}}",
        json::quote(name),
        json::quote(detail),
        symbol_kind(kind),
        range,
        selection,
        children.join(",")
    )
}

fn norm_key(path: &str) -> String {
    let p = PathBuf::from(path);
    p.canonicalize()
        .unwrap_or(p)
        .display()
        .to_string()
}

fn uri_to_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let mut decoded = String::new();
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&rest[i + 1..i + 3], 16) {
                decoded.push(v as char);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i] as char);
        i += 1;
    }
    if let Some(stripped) = decoded.strip_prefix('/') {
        if stripped.len() >= 2 && stripped.as_bytes()[1] == b':' {
            return Some(stripped.to_string());
        }
    }
    Some(decoded)
}

fn path_to_uri(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    if normalized.starts_with('/') {
        format!("file://{}", encode_uri_path(&normalized))
    } else {
        format!("file:///{}", encode_uri_path(&normalized))
    }
}

fn encode_uri_path(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn apply_content_change(source: &str, change: &Json) -> String {
    let text = change.get("text").and_then(|v| v.as_str()).unwrap_or("");
    let Some(range) = change.get("range") else {
        return text.to_string();
    };
    let pos = |name: &str| -> (u32, u32) {
        range
            .get(name)
            .and_then(|p| {
                Some((
                    p.get("line").and_then(|v| v.as_u32()).unwrap_or(0),
                    p.get("character").and_then(|v| v.as_u32()).unwrap_or(0),
                ))
            })
            .unwrap_or((0, 0))
    };
    let start_pos = pos("start");
    let end_pos = pos("end");
    let start = lsp_to_byte_offset(source, start_pos.0, start_pos.1);
    let end = lsp_to_byte_offset(source, end_pos.0, end_pos.1);
    if start <= end
        && end <= source.len()
        && source.is_char_boundary(start)
        && source.is_char_boundary(end)
    {
        let mut out = String::with_capacity(source.len() + text.len());
        out.push_str(&source[..start]);
        out.push_str(text);
        out.push_str(&source[end..]);
        out
    } else {
        source.to_string()
    }
}

fn lsp_to_byte_offset(source: &str, line: u32, character: u32) -> usize {
    let bytes = source.as_bytes();
    let mut current_line = 0u32;
    let mut line_start = 0usize;
    let mut i = 0usize;
    while current_line < line {
        if i >= bytes.len() {
            return source.len();
        }
        if bytes[i] == b'\n' {
            current_line += 1;
            i += 1;
            line_start = i;
        } else {
            i += 1;
        }
    }
    let mut units = 0u32;
    let mut idx = line_start;
    for ch in source[line_start..].chars() {
        if ch == '\n' || ch == '\r' {
            break;
        }
        if units >= character {
            return idx;
        }
        let next = units + ch.len_utf16() as u32;
        if next > character {
            return idx;
        }
        units = next;
        idx += ch.len_utf8();
    }
    idx
}

fn byte_offset_to_lsp_position(source: &str, target: usize) -> (u32, u32) {
    let mut line = 0u32;
    let mut character = 0u32;
    let mut idx = 0usize;
    for ch in source.chars() {
        if idx >= target {
            break;
        }
        if ch == '\n' {
            line += 1;
            character = 0;
        } else if ch != '\r' {
            character += ch.len_utf16() as u32;
        }
        idx += ch.len_utf8();
    }
    (line, character)
}

fn find_preceding_mut(source: &str, name_offset: usize) -> Option<usize> {
    if name_offset > source.len() || !source.is_char_boundary(name_offset) {
        return None;
    }
    let bytes = source.as_bytes();
    let mut end = name_offset;
    while end > 0 && (bytes[end - 1] == b' ' || bytes[end - 1] == b'\t') {
        end -= 1;
    }
    if end < 3 || &source[end - 3..end] != "mut" {
        return None;
    }
    let start = end - 3;
    if start > 0 {
        let before = bytes[start - 1];
        if before.is_ascii_alphanumeric() || before == b'_' {
            return None;
        }
    }
    Some(start)
}

#[derive(Clone, Copy, Debug)]
struct LspRange {
    sl: u32,
    sc: u32,
    el: u32,
    ec: u32,
}

impl LspRange {
    fn from_json(value: &Json) -> Option<LspRange> {
        let start = value.get("start")?;
        let end = value.get("end")?;
        Some(LspRange {
            sl: start.get("line")?.as_u32()?,
            sc: start.get("character")?.as_u32()?,
            el: end.get("line")?.as_u32()?,
            ec: end.get("character")?.as_u32()?,
        })
    }

    fn contains_point(&self, line: u32, character: u32) -> bool {
        let after_start = line > self.sl || (line == self.sl && character >= self.sc);
        let before_end = line < self.el || (line == self.el && character <= self.ec);
        after_start && before_end
    }

    fn to_json(&self) -> String {
        format!(
            "{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}}",
            self.sl, self.sc, self.el, self.ec
        )
    }

    fn area(&self) -> u64 {
        let lines = self.el.saturating_sub(self.sl) as u64;
        let chars = if self.el == self.sl {
            self.ec.saturating_sub(self.sc) as u64
        } else {
            self.ec as u64
        };
        lines * 100000 + chars + 1
    }
}

#[derive(Clone)]
struct FunctionSymbol {
    name: String,
    detail: String,
    kind: u32,
    range: LspRange,
    selection: LspRange,
}

fn collect_function_symbols(items: &[Json], out: &mut Vec<FunctionSymbol>) {
    for item in items {
        let kind = item.get("kind").and_then(|v| v.as_u32()).unwrap_or(0);
        if kind == 12 || kind == 6 {
            if let (Some(range), Some(selection)) = (
                item.get("range").and_then(LspRange::from_json),
                item.get("selectionRange").and_then(LspRange::from_json),
            ) {
                out.push(FunctionSymbol {
                    name: item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    detail: item
                        .get("detail")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    kind,
                    range,
                    selection,
                });
            }
        }
        if let Some(children) = item.get("children").and_then(|v| v.as_array()) {
            collect_function_symbols(children, out);
        }
    }
}

fn find_function_symbol(
    symbols: &[FunctionSymbol],
    line: u32,
    character: u32,
) -> Option<&FunctionSymbol> {
    symbols
        .iter()
        .filter(|sym| sym.range.contains_point(line, character))
        .min_by_key(|sym| sym.range.area())
}

fn call_hierarchy_item_json(sym: &FunctionSymbol, uri: &str) -> String {
    format!(
        "{{\"name\":{},\"kind\":{},\"uri\":{},\"range\":{},\"selectionRange\":{},\"detail\":{}}}",
        json::quote(&sym.name),
        sym.kind,
        json::quote(uri),
        sym.range.to_json(),
        sym.selection.to_json(),
        json::quote(&sym.detail)
    )
}

fn analyzer_to_lsp_pos(source: &str, line1: u32, col1: u32) -> (u32, u32) {
    let l = line1.max(1);
    let c = col1.max(1);
    (l - 1, char_col_to_utf16(source, l, c))
}

fn call_range_lsp(source: &str, call: &Json) -> LspRange {
    let sl1 = call.get("line").and_then(|v| v.as_u32()).unwrap_or(1);
    let sc1 = call.get("column").and_then(|v| v.as_u32()).unwrap_or(1);
    let el1 = call.get("endLine").and_then(|v| v.as_u32()).unwrap_or(sl1);
    let ec1 = call.get("endColumn").and_then(|v| v.as_u32()).unwrap_or(sc1);
    let start = analyzer_to_lsp_pos(source, sl1, sc1);
    let end = analyzer_to_lsp_pos(source, el1, ec1);
    LspRange {
        sl: start.0,
        sc: start.1,
        el: end.0,
        ec: end.1,
    }
}

fn def_for_call<'a>(call: &Json, defs: &'a [Json]) -> Option<&'a Json> {
    let line = call
        .get("nameLine")
        .and_then(|v| v.as_u32())
        .or_else(|| call.get("line").and_then(|v| v.as_u32()))?;
    let column = call
        .get("nameColumn")
        .and_then(|v| v.as_u32())
        .or_else(|| call.get("column").and_then(|v| v.as_u32()))?;
    let name = call.get("name").and_then(|v| v.as_str()).unwrap_or("");
    defs.iter().find(|def| {
        def.get("line").and_then(|v| v.as_u32()) == Some(line)
            && def.get("column").and_then(|v| v.as_u32()) == Some(column)
            && def.get("name").and_then(|v| v.as_str()).unwrap_or("") == name
    })
}

fn source_lines(source: &str) -> Vec<&str> {
    source
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect()
}

fn lsp_to_analyzer(source: &str, line0: u32, utf16_col: u32) -> (u32, u32) {
    let lines = source_lines(source);
    let idx = (line0 as usize).min(lines.len().saturating_sub(1));
    let line = lines.get(idx).copied().unwrap_or("");
    let mut units = 0u32;
    let mut chars = 0u32;
    for c in line.chars() {
        if units >= utf16_col {
            break;
        }
        units += c.len_utf16() as u32;
        chars += 1;
    }
    (line0 + 1, chars + 1)
}

fn char_col_to_utf16(source: &str, line1: u32, char_col1: u32) -> u32 {
    let lines = source_lines(source);
    let line = lines
        .get((line1.saturating_sub(1)) as usize)
        .copied()
        .unwrap_or("");
    line.chars()
        .take(char_col1.saturating_sub(1) as usize)
        .map(|c| c.len_utf16() as u32)
        .sum()
}

fn substring_utf16_len(source: &str, line1: u32, char_col1: u32, char_len: usize) -> u32 {
    let lines = source_lines(source);
    let line = lines
        .get((line1.saturating_sub(1)) as usize)
        .copied()
        .unwrap_or("");
    line.chars()
        .skip(char_col1.saturating_sub(1) as usize)
        .take(char_len)
        .map(|c| c.len_utf16() as u32)
        .sum()
}

fn analyzer_pos_to_lsp(source: &str, line: Option<&Json>, col: Option<&Json>) -> (u32, u32) {
    let l1 = line.and_then(|v| v.as_u32()).unwrap_or(1).max(1);
    let c1 = col.and_then(|v| v.as_u32()).unwrap_or(1).max(1);
    (l1 - 1, char_col_to_utf16(source, l1, c1))
}

fn analyzer_range_json(source: &str, l1: u32, c1: u32, el1: u32, ec1: u32) -> String {
    let start = analyzer_pos_to_lsp(source, Some(&Json::Num(l1 as f64)), Some(&Json::Num(c1 as f64)));
    let end = analyzer_pos_to_lsp(source, Some(&Json::Num(el1 as f64)), Some(&Json::Num(ec1 as f64)));
    format!(
        "{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}}",
        start.0, start.1, end.0, end.1
    )
}

fn char_offset_lsp(source: &str, line1: u32, char_col1: u32) -> usize {
    let lines: Vec<&str> = source.split('\n').collect();
    let target = (line1.saturating_sub(1)) as usize;
    let mut offset = 0usize;
    for i in 0..target.min(lines.len()) {
        offset += lines[i].chars().count() + 1;
    }
    let line = lines.get(target).copied().unwrap_or("");
    let col_chars = char_col1.saturating_sub(1) as usize;
    offset + line.chars().count().min(col_chars)
}

fn active_parameter(source: &str, open: usize, cursor: usize) -> u32 {
    let chars: Vec<char> = source.chars().collect();
    let mut depth = 0i32;
    let mut active = 0u32;
    let mut i = open + 1;
    while i < cursor.min(chars.len()) {
        let c = chars[i];
        if c == '"' || c == '\'' {
            let quote = c;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => active += 1,
            _ => {}
        }
        i += 1;
    }
    active
}
