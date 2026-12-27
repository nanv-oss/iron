// Iron language support for Visual Studio Code.
//
// Features:
//   - Live diagnostics from the persistent `ironc --analyze-server` process
//     (type/ownership errors from the compiler + ironlint warnings), updated
//     on open, on save and debounced while typing.
//   - IntelliSense: hover (variables, functions, methods, fields), completion
//     (locals, project items, modules, `use`/`mod` paths, keywords, members
//     after `.`, enum variants after `::`), signature help, Go to Definition
//     (F12 / Ctrl+click, including `mod`/`use` module files), references,
//     rename, outline/workspace symbols, semantic tokens and formatting.
//   - Compiler commands reuse last-build arguments from the project's build
//     metadata (`build/last-build.json` and `build/<mode>/.iron-cache/build.json`).
//   - Commands: lint/analyze, check, build (release), run, restart server.
//   - Status bar summary of errors/warnings for the active Iron file.
//
// No runtime dependencies: only `vscode` and Node built-ins.

const vscode = require("vscode");
const cp = require("child_process");
const path = require("path");
const fs = require("fs");

/** @type {vscode.DiagnosticCollection} */
let diagnostics;
/** @type {vscode.StatusBarItem} */
let statusBar;
/** @type {vscode.OutputChannel} */
let output;
/** @type {Map<string, NodeJS.Timeout>} */
const timers = new Map();
/** @type {Map<string, {hovers: any[], calls: any[]}>} */
const models = new Map();
/** @type {Map<string, number>} */
const docVersions = new Map();
/** @type {Map<number, {resolve: Function, reject: Function}>} */
const pending = new Map();

let server = null;
let nextId = 1;
let stdoutBuffer = "";
let stderrBuffer = "";
let serverStartErrorShown = false;
let outputChannelReady = false;

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

function activate(context) {
    diagnostics = vscode.languages.createDiagnosticCollection("iron");
    statusBar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 50);
    statusBar.command = "iron.lint";
    statusBar.tooltip = "Analyze the active Iron file";
    statusBar.show();
    output = vscode.window.createOutputChannel("Iron");
    context.subscriptions.push(diagnostics, statusBar, output);

    context.subscriptions.push(
        vscode.workspace.onDidOpenTextDocument((doc) => {
            if (doc.languageId === "iron" && cfgFor(doc).get("lintOnOpen", true)) {
                scheduleAnalyze(doc, 0);
            }
        }),
        vscode.workspace.onDidSaveTextDocument((doc) => {
            if (doc.languageId === "iron" && cfgFor(doc).get("lintOnSave", true)) {
                scheduleAnalyze(doc, 0);
            }
        }),
        vscode.workspace.onDidChangeTextDocument((event) => {
            const doc = event.document;
            if (doc.languageId === "iron" && cfgFor(doc).get("lintOnType", true)) {
                scheduleAnalyze(doc, cfgFor(doc).get("lintDelay", 80));
            }
        }),
        vscode.workspace.onDidCloseTextDocument((doc) => {
            const key = doc.uri.toString();
            if (timers.has(key)) {
                clearTimeout(timers.get(key));
                timers.delete(key);
            }
            models.delete(key);
            docVersions.delete(key);
            diagnostics.delete(doc.uri);
            updateStatusBar();
        }),
        vscode.window.onDidChangeActiveTextEditor((editor) => {
            if (editor && editor.document.languageId === "iron") {
                scheduleAnalyze(editor.document, 0);
            }
            updateStatusBar();
        }),
        vscode.workspace.onDidChangeConfiguration((event) => {
            if (!event.affectsConfiguration("iron")) {
                return;
            }
            if (
                event.affectsConfiguration("iron.compilerPath") ||
                event.affectsConfiguration("iron.modulePaths")
            ) {
                restartServer(context);
            } else {
                for (const doc of vscode.workspace.textDocuments) {
                    if (doc.languageId === "iron") {
                        scheduleAnalyze(doc, 0);
                    }
                }
            }
        }),
        vscode.commands.registerCommand("iron.lint", () => {
            const editor = vscode.window.activeTextEditor;
            if (!editor || editor.document.languageId !== "iron") {
                vscode.window.showWarningMessage("Open an Iron (.fe) file first.");
                return;
            }
            analyzeNow(editor.document);
        }),
        vscode.commands.registerCommand("iron.restartServer", () => restartServer(context)),
        vscode.commands.registerCommand("iron.check", () => runCompiler("check")),
        vscode.commands.registerCommand("iron.build", () => runCompiler("build")),
        vscode.commands.registerCommand("iron.run", () => runCompiler("run")),
        vscode.languages.registerHoverProvider("iron", { provideHover }),
        vscode.languages.registerCompletionItemProvider(
            "iron",
            { provideCompletionItems },
            ".",
            ":",
            " "
        ),
        vscode.languages.registerSignatureHelpProvider(
            "iron",
            { provideSignatureHelp },
            "(",
            ","
        ),
        vscode.languages.registerDefinitionProvider("iron", { provideDefinition }),
        vscode.languages.registerReferenceProvider("iron", { provideReferences }),
        vscode.languages.registerRenameProvider("iron", {
            provideRenameEdits,
            prepareRename,
        }),
        vscode.languages.registerDocumentSymbolProvider("iron", {
            provideDocumentSymbols,
        }),
        vscode.languages.registerWorkspaceSymbolProvider({
            provideWorkspaceSymbols,
        }),
        vscode.languages.registerDocumentSemanticTokensProvider(
            "iron",
            { provideDocumentSemanticTokens },
            SEMANTIC_LEGEND
        ),
        vscode.languages.registerDocumentFormattingEditProvider("iron", {
            provideDocumentFormattingEdits,
        })
    );

    const refreshFromBuild = () => {
        for (const doc of vscode.workspace.textDocuments) {
            if (doc.languageId === "iron" && doc.uri.scheme === "file") {
                scheduleAnalyze(doc, 0);
            }
        }
    };
    for (const pattern of [
        "**/build/last-build.json",
        "**/build/*/.iron-cache/build.json",
    ]) {
        const watcher = vscode.workspace.createFileSystemWatcher(pattern);
        watcher.onDidChange(refreshFromBuild);
        watcher.onDidCreate(refreshFromBuild);
        watcher.onDidDelete(refreshFromBuild);
        context.subscriptions.push(watcher);
    }

    startServer(context);
    for (const doc of vscode.workspace.textDocuments) {
        if (doc.languageId === "iron" && cfgFor(doc).get("lintOnOpen", true)) {
            scheduleAnalyze(doc, 0);
        }
    }
    updateStatusBar();
}

function deactivate() {
    for (const timer of timers.values()) {
        clearTimeout(timer);
    }
    timers.clear();
    stopServer();
}

function rejectPending(message) {
    const entries = Array.from(pending.values());
    pending.clear();
    for (const entry of entries) {
        entry.reject(new Error(message));
    }
}

function startServer(context) {
    if (server) {
        return;
    }
    const config = vscode.workspace.getConfiguration("iron");
    const compiler = config.get("compilerPath", "ironc");
    let child;
    try {
        child = cp.spawn(compiler, ["--analyze-server"], {
            stdio: ["pipe", "pipe", "pipe"],
            windowsHide: true,
        });
    } catch (error) {
        log(`failed to start analyzer server: ${error}`);
        return;
    }
    server = child;
    stdoutBuffer = "";
    stderrBuffer = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
        if (server !== child) {
            return;
        }
        stdoutBuffer += chunk;
        let newline;
        while ((newline = stdoutBuffer.indexOf("\n")) >= 0) {
            const line = stdoutBuffer.slice(0, newline).trim();
            stdoutBuffer = stdoutBuffer.slice(newline + 1);
            if (line.length > 0) {
                handleServerLine(line);
            }
        }
    });
    child.stderr.on("data", (chunk) => {
        log(`[server stderr] ${chunk.toString().trim()}`);
    });
    child.on("error", (error) => {
        log(`analyzer server error: ${error.message || error}`);
        if (error && error.code === "ENOENT" && !serverStartErrorShown) {
            serverStartErrorShown = true;
            vscode.window.showWarningMessage(
                `Iron analyzer could not start: "${compiler}" was not found. Set "iron.compilerPath" or add ironc to PATH.`
            );
        }
        if (server === child) {
            stopServer();
        }
    });
    child.on("exit", (code) => {
        if (server !== child) {
            return;
        }
        log(`analyzer server exited (${code})`);
        server = null;
        rejectPending("analyzer server stopped");
    });
}

function stopServer() {
    const child = server;
    server = null;
    if (child) {
        try {
            child.kill();
        } catch (_) {
            // ignore
        }
    }
    rejectPending("analyzer server stopped");
}

function restartServer(context) {
    stopServer();
    diagnostics.clear();
    models.clear();
    docVersions.clear();
    serverStartErrorShown = false;
    startServer(context);
    for (const doc of vscode.workspace.textDocuments) {
        if (doc.languageId === "iron") {
            scheduleAnalyze(doc, 0);
        }
    }
}

function log(message) {
    if (!output) {
        return;
    }
    output.appendLine(message);
}

// ---------------------------------------------------------------------------
// Server protocol
// ---------------------------------------------------------------------------

function handleServerLine(line) {
    let response;
    try {
        response = JSON.parse(line);
    } catch (error) {
        log(`bad JSON from analyzer: ${line.slice(0, 200)}`);
        return;
    }
    const id = response.id;
    if (response.error) {
        log(`analyzer error: ${response.error}`);
    }
    const entry = pending.get(id);
    if (!entry) {
        return;
    }
    entry.resolve(response);
}

function sendRequest(payload, timeoutMs = 0) {
    return new Promise((resolve, reject) => {
        if (!server || !server.stdin.writable) {
            reject(new Error("analyzer server not running"));
            return;
        }
        const id = nextId++;
        payload.id = id;
        let timer = null;
        const cleanup = () => {
            if (timer) {
                clearTimeout(timer);
                timer = null;
            }
            pending.delete(id);
        };
        pending.set(id, {
            resolve: (value) => {
                cleanup();
                resolve(value);
            },
            reject: (error) => {
                cleanup();
                reject(error);
            },
        });
        if (timeoutMs > 0) {
            timer = setTimeout(() => {
                const entry = pending.get(id);
                if (entry) {
                    entry.reject(new Error("analyzer request timed out"));
                }
            }, timeoutMs);
        }
        server.stdin.write(JSON.stringify(payload) + "\n", (error) => {
            if (error) {
                const entry = pending.get(id);
                if (entry) {
                    entry.reject(error);
                }
            }
        });
    });
}

function collectOverrides(activeDoc) {
    const overrides = {};
    for (const doc of vscode.workspace.textDocuments) {
        if (doc.languageId === "iron" && doc.uri.scheme === "file") {
            overrides[doc.uri.fsPath] = doc.getText();
        }
    }
    if (activeDoc && activeDoc.uri.scheme === "file") {
        overrides[activeDoc.uri.fsPath] = activeDoc.getText();
    }
    return overrides;
}

function cfgFor(doc) {
    return vscode.workspace.getConfiguration("iron", doc ? doc.uri : undefined);
}

function analysisRequest(doc, extra) {
    return Object.assign(
        {
            root: findRootFile(doc),
            file: doc.fileName,
            text: doc.getText(),
            overrides: collectOverrides(doc),
            modulePaths: modulePathsForDoc(doc),
        },
        extra
    );
}

function findRootFile(doc) {
    let dir = path.dirname(doc.fileName);
    for (let i = 0; i < 12; i++) {
        const candidate = path.join(dir, "root.fe");
        if (fs.existsSync(candidate)) {
            return candidate;
        }
        const parent = path.dirname(dir);
        if (parent === dir) {
            break;
        }
        dir = parent;
    }
    for (const folder of vscode.workspace.workspaceFolders || []) {
        if (folder.uri && folder.uri.scheme === "file") {
            const candidate = path.join(folder.uri.fsPath, "root.fe");
            if (fs.existsSync(candidate)) {
                return candidate;
            }
        }
    }
    return doc.fileName;
}

// ---------------------------------------------------------------------------
// Last build metadata (build/last-build.json and build/<mode>/.iron-cache/build.json)
// ---------------------------------------------------------------------------

function normalizeFsPath(p) {
    if (!p) {
        return "";
    }
    try {
        return fs.realpathSync.native
            ? fs.realpathSync.native(p)
            : fs.realpathSync(p);
    } catch (_) {
        return path.resolve(p);
    }
}

function sameFsPath(a, b) {
    if (!a || !b) {
        return false;
    }
    const na = normalizeFsPath(a);
    const nb = normalizeFsPath(b);
    return process.platform === "win32"
        ? na.toLowerCase() === nb.toLowerCase()
        : na === nb;
}

function pathKey(p) {
    const normalized = path.resolve(p);
    return process.platform === "win32" ? normalized.toLowerCase() : normalized;
}

function buildInfoCandidates(root) {
    const bases = new Set();
    const addBase = (dir) => {
        if (dir) {
            bases.add(path.resolve(dir));
        }
    };
    for (const folder of vscode.workspace.workspaceFolders || []) {
        if (folder.uri && folder.uri.scheme === "file") {
            addBase(folder.uri.fsPath);
        }
    }
    addBase(process.cwd());
    let dir = path.dirname(root);
    for (let i = 0; i < 12; i++) {
        addBase(dir);
        const parent = path.dirname(dir);
        if (parent === dir) {
            break;
        }
        dir = parent;
    }
    const files = [];
    for (const base of bases) {
        files.push(path.join(base, "build", "last-build.json"));
        files.push(path.join(base, "build", "debug", ".iron-cache", "build.json"));
        files.push(path.join(base, "build", "release", ".iron-cache", "build.json"));
    }
    return Array.from(new Set(files.map((f) => path.resolve(f))));
}

function readLastBuildForRoot(root) {
    let best = null;
    for (const file of buildInfoCandidates(root)) {
        let stat;
        let text;
        try {
            stat = fs.statSync(file);
            text = fs.readFileSync(file, "utf8");
        } catch (_) {
            continue;
        }
        let data;
        try {
            data = JSON.parse(text);
        } catch (_) {
            continue;
        }
        if (!data || !data.root || !sameFsPath(data.root, root)) {
            continue;
        }
        if (!best || stat.mtimeMs > best.mtime) {
            best = { info: data, mtime: stat.mtimeMs };
        }
    }
    return best ? best.info : null;
}

function resolveConfiguredPath(p, doc, root) {
    if (!p) {
        return "";
    }
    if (path.isAbsolute(p)) {
        return p;
    }
    const rootDir = path.dirname(root);
    for (const folder of vscode.workspace.workspaceFolders || []) {
        if (folder.uri && folder.uri.scheme === "file") {
            const folderDir = path.resolve(folder.uri.fsPath);
            if (rootDir === folderDir || rootDir.startsWith(folderDir + path.sep)) {
                return path.join(folderDir, p);
            }
        }
    }
    return path.join(rootDir, p);
}

function modulePathsForRoot(doc, root) {
    const paths = [];
    const seen = new Set();
    const add = (p) => {
        if (!p) {
            return;
        }
        const resolved = path.resolve(p);
        const key = pathKey(resolved);
        if (!seen.has(key)) {
            seen.add(key);
            paths.push(resolved);
        }
    };
    const info = readLastBuildForRoot(root);
    if (info && Array.isArray(info.modulePaths)) {
        for (const p of info.modulePaths) {
            add(p);
        }
    }
    for (const p of cfgFor(doc).get("modulePaths", [])) {
        add(resolveConfiguredPath(p, doc, root));
    }
    return paths;
}

function modulePathsForDoc(doc) {
    const root = findRootFile(doc);
    return modulePathsForRoot(doc, root);
}

// ---------------------------------------------------------------------------
// Position conversion (server uses 1-based lines and char columns)
// ---------------------------------------------------------------------------

function lineTexts(doc) {
    return doc.getText().split(/\r?\n/);
}

function charColToUtf16(line, charCol) {
    const chars = Array.from(line || "");
    return chars.slice(0, Math.max(0, Math.min(charCol, chars.length))).join("").length;
}

function utf16ColToCharCol(line, utf16Col) {
    const slice = (line || "").slice(0, Math.max(0, utf16Col));
    return Array.from(slice).length;
}

function toRange(doc, line1, col1, endLine1, endCol1) {
    const lines = lineTexts(doc);
    const clampLine = (l) => Math.max(0, Math.min(l, lines.length - 1));
    const sl = clampLine((line1 || 1) - 1);
    const el = clampLine((endLine1 || line1 || 1) - 1);
    const sc = charColToUtf16(lines[sl], (col1 || 1) - 1);
    let ec = charColToUtf16(lines[el], (endCol1 || col1 || 1) - 1);
    if (el === sl && ec <= sc) {
        ec = sc + 1;
    }
    return new vscode.Range(sl, sc, el, ec);
}

/** Convert a 1-based (line, char column) position to a document offset. */
function serverPosToOffset(doc, line1, charCol1) {
    const lines = lineTexts(doc);
    const target = (line1 || 1) - 1;
    let offset = 0;
    for (let i = 0; i < target && i < lines.length; i++) {
        const raw = doc.lineAt(Math.min(i, doc.lineCount - 1)).text;
        offset += raw.length + (doc.eol === vscode.EndOfLine.CRLF ? 2 : 1);
    }
    const lineIdx = Math.max(0, Math.min(target, lines.length - 1));
    const lineStr = doc.lineAt(lineIdx).text;
    offset += charColToUtf16(lineStr, (charCol1 || 1) - 1);
    return Math.max(0, Math.min(offset, doc.getText().length));
}

function cursorAsServerPos(doc, position) {
    const lineIdx = Math.max(0, Math.min(position.line, doc.lineCount - 1));
    const lineStr = doc.lineAt(lineIdx).text;
    return {
        line: lineIdx + 1,
        column: utf16ColToCharCol(lineStr, position.character) + 1,
    };
}

// ---------------------------------------------------------------------------
// Analysis / diagnostics
// ---------------------------------------------------------------------------

function scheduleAnalyze(doc, delay) {
    if (!doc || doc.languageId !== "iron" || doc.uri.scheme !== "file") {
        return;
    }
    const key = doc.uri.toString();
    if (timers.has(key)) {
        clearTimeout(timers.get(key));
    }
    timers.set(
        key,
        setTimeout(() => {
            timers.delete(key);
            analyzeNow(doc);
        }, delay)
    );
}

async function analyzeNow(doc) {
    if (!doc || doc.languageId !== "iron" || doc.uri.scheme !== "file") {
        return;
    }
    const key = doc.uri.toString();
    const seq = (docVersions.get(key) || 0) + 1;
    docVersions.set(key, seq);
    const started = Date.now();
    let response;
    try {
        response = await sendRequest(analysisRequest(doc, { method: "analyze" }), 30000);
    } catch (error) {
        log(`analysis failed: ${error.message || error}`);
        return;
    }
    // Drop stale responses for this document.
    if (docVersions.get(key) !== seq) {
        return;
    }
    applyAnalysisResponse(doc, response, Date.now() - started);
}

function applyAnalysisResponse(doc, response, elapsedMs) {
    const items = response.diagnostics || [];
    const byFile = new Map();
    for (const item of items) {
        const file = item.file;
        if (!byFile.has(file)) {
            byFile.set(file, []);
        }
        byFile.get(file).push(item);
    }
    // Update diagnostics for files mentioned in this response.
    const seenFiles = new Set();
    for (const [file, list] of byFile.entries()) {
        seenFiles.add(file);
        const uri = vscode.Uri.file(file);
        const openDoc = vscode.workspace.textDocuments.find(
            (d) => d.uri.scheme === "file" && path.normalize(d.uri.fsPath).toLowerCase() === path.normalize(file).toLowerCase()
        );
        const converted = list.map((item) => {
            let range;
            if (openDoc) {
                range = toRange(openDoc, item.line, item.column, item.endLine, item.endColumn);
            } else {
                range = new vscode.Range(
                    Math.max(0, (item.line || 1) - 1),
                    Math.max(0, (item.column || 1) - 1),
                    Math.max(0, (item.endLine || item.line || 1) - 1),
                    Math.max(0, (item.endColumn || item.column || 1) - 1)
                );
            }
            const severity =
                item.severity === "error"
                    ? vscode.DiagnosticSeverity.Error
                    : vscode.DiagnosticSeverity.Warning;
            const diagnostic = new vscode.Diagnostic(range, item.message || "error", severity);
            diagnostic.source = item.source || "iron";
            diagnostic.code = item.code;
            return diagnostic;
        });
        diagnostics.set(uri, converted);
    }
    // Clear diagnostics for the active document when it is now clean.
    const activePath = path.normalize(doc.uri.fsPath).toLowerCase();
    if (
        !seenFiles.has(doc.uri.fsPath) &&
        !Array.from(byFile.keys()).some(
            (f) => path.normalize(f).toLowerCase() === activePath
        )
    ) {
        diagnostics.set(doc.uri, []);
    }

    const model = response.model || { hovers: [], calls: [] };
    models.set(doc.uri.toString(), model);
    const activeList = diagnostics.get(doc.uri) || [];
    const activeErrors = activeList.filter(
        (d) => d.severity === vscode.DiagnosticSeverity.Error
    ).length;
    const activeWarnings = activeList.length - activeErrors;
    log(
        `analyzed ${path.basename(doc.fileName)} in ${elapsedMs} ms: ` +
            `${activeErrors} error(s), ${activeWarnings} warning(s)`
    );
    updateStatusBar();
}

function updateStatusBar() {
    const editor = vscode.window.activeTextEditor;
    const target =
        editor && editor.document.languageId === "iron"
            ? editor.document
            : undefined;
    if (!target) {
        statusBar.text = "$(flame) Iron";
        statusBar.tooltip = "Analyze the active Iron file";
        return;
    }
    const list = diagnostics.get(target.uri) || [];
    const errCount = list.filter((d) => d.severity === vscode.DiagnosticSeverity.Error).length;
    const warnCount = list.length - errCount;
    if (list.length === 0) {
        statusBar.text = "$(check) Iron";
        statusBar.tooltip = "No issues";
    } else if (errCount > 0) {
        statusBar.text = `$(error) Iron: ${errCount} error${errCount === 1 ? "" : "s"}, ${warnCount} warning${warnCount === 1 ? "" : "s"}`;
        statusBar.tooltip = "Click to re-analyze";
    } else {
        statusBar.text = `$(warning) Iron: ${warnCount} warning${warnCount === 1 ? "" : "s"}`;
        statusBar.tooltip = "Click to re-analyze";
    }
}

// ---------------------------------------------------------------------------
// Hover
// ---------------------------------------------------------------------------

function findHover(model, doc, position) {
    if (!model || !model.hovers) {
        return null;
    }
    const lineIdx = position.line + 1;
    const lineStr = doc.lineAt(position.line).text;
    const charCol = utf16ColToCharCol(lineStr, position.character) + 1;
    // Find the innermost hover containing the position.
    let best = null;
    for (const hover of model.hovers) {
        if (lineIdx >= hover.line && lineIdx <= hover.endLine) {
            const afterStart = lineIdx > hover.line || charCol >= hover.column;
            const beforeEnd = lineIdx < hover.endLine || charCol <= hover.endColumn;
            if (afterStart && beforeEnd) {
                if (!best) {
                    best = hover;
                } else {
                    const bestLen = (best.endLine - best.line) * 100000 + (best.endColumn - best.column);
                    const len = (hover.endLine - hover.line) * 100000 + (hover.endColumn - hover.column);
                    if (len < bestLen) {
                        best = hover;
                    }
                }
            }
        }
    }
    return best;
}

function provideHover(document, position) {
    const model = models.get(document.uri.toString());
    if (!model) {
        scheduleAnalyze(document, 0);
        return null;
    }
    const hover = findHover(model, document, position);
    if (!hover) {
        return null;
    }
    const markdown = new vscode.MarkdownString();
    markdown.appendCodeblock(hover.title, "iron");
    if (hover.detail) {
        markdown.appendMarkdown("\n" + hover.detail);
    }
    markdown.appendMarkdown(`\n\n*${hover.kind}*`);
    const range = toRange(
        document,
        hover.line,
        hover.column,
        hover.endLine,
        hover.endColumn
    );
    return new vscode.Hover(markdown, range);
}

// ---------------------------------------------------------------------------
// Go to definition
// ---------------------------------------------------------------------------

async function provideDefinition(document, position) {
    if (document.languageId !== "iron" || document.uri.scheme !== "file") {
        return null;
    }
    const pos = cursorAsServerPos(document, position);
    let response;
    try {
        response = await sendRequest(
            analysisRequest(document, {
                method: "definition",
                line: pos.line,
                column: pos.column,
            }),
            5000
        );
    } catch (error) {
        return null;
    }
    const loc = response && response.location;
    if (!loc || !loc.file) {
        return null;
    }
    const uri = vscode.Uri.file(loc.file);
    const openDoc = vscode.workspace.textDocuments.find(
        (d) =>
            d.uri.scheme === "file" &&
            path.normalize(d.uri.fsPath).toLowerCase() ===
                path.normalize(loc.file).toLowerCase()
    );
    let range;
    if (openDoc) {
        range = toRange(openDoc, loc.line, loc.column, loc.endLine, loc.endColumn);
    } else {
        let lines = [];
        try {
            lines = fs.readFileSync(loc.file, "utf8").split(/\r?\n/);
        } catch (_) {
            lines = [];
        }
        const colAt = (line1, col1) => {
            const idx = Math.max(0, (line1 || 1) - 1);
            const raw = lines[Math.min(idx, Math.max(0, lines.length - 1))] || "";
            return charColToUtf16(raw, (col1 || 1) - 1);
        };
        const sl = Math.max(0, (loc.line || 1) - 1);
        const el = Math.max(0, (loc.endLine || loc.line || 1) - 1);
        const sc = colAt(loc.line, loc.column);
        let ec = colAt(loc.endLine, loc.endColumn);
        if (el === sl && ec <= sc) {
            ec = sc + 1;
        }
        range = new vscode.Range(sl, sc, el, ec);
    }
    return new vscode.Location(uri, range);
}

// ---------------------------------------------------------------------------
// Completion
// ---------------------------------------------------------------------------

const KIND_MAP = {
    function: vscode.CompletionItemKind.Function,
    method: vscode.CompletionItemKind.Method,
    macro: vscode.CompletionItemKind.Function,
    field: vscode.CompletionItemKind.Field,
    variable: vscode.CompletionItemKind.Variable,
    static: vscode.CompletionItemKind.Variable,
    struct: vscode.CompletionItemKind.Struct,
    class: vscode.CompletionItemKind.Class,
    enum: vscode.CompletionItemKind.Enum,
    enumMember: vscode.CompletionItemKind.EnumMember,
    interface: vscode.CompletionItemKind.Interface,
    trait: vscode.CompletionItemKind.Interface,
    type: vscode.CompletionItemKind.TypeParameter,
    typeAlias: vscode.CompletionItemKind.TypeParameter,
    constant: vscode.CompletionItemKind.Constant,
    keyword: vscode.CompletionItemKind.Keyword,
    snippet: vscode.CompletionItemKind.Snippet,
    module: vscode.CompletionItemKind.Module,
};

async function provideCompletionItems(document, position, token, context) {
    if (document.languageId !== "iron") {
        return [];
    }
    if (context && context.triggerCharacter === " ") {
        const line = document.lineAt(position.line).text.slice(0, position.character);
        if (!/(^|\s)(pub\s+)?(use|mod)\b/.test(line)) {
            return [];
        }
    }
    const pos = cursorAsServerPos(document, position);
    let response;
    try {
        response = await sendRequest(
            analysisRequest(document, {
                method: "complete",
                line: pos.line,
                column: pos.column,
            }),
            3000
        );
    } catch (error) {
        return [];
    }
    const items = response.items || [];
    return items.map((item, index) => {
        const completion = new vscode.CompletionItem(
            item.label,
            KIND_MAP[item.kind] || vscode.CompletionItemKind.Text
        );
        completion.detail = item.detail || undefined;
        if (item.documentation) {
            completion.documentation = new vscode.MarkdownString(item.documentation);
        }
        // Preserve the server's ordering (locals, modules, members, project
        // items, then keywords/types/macros).
        completion.sortText = String(index).padStart(4, "0");
        return completion;
    });
}

// ---------------------------------------------------------------------------
// Document and workspace symbols
// ---------------------------------------------------------------------------

const SYMBOL_KIND_MAP = {
    module: vscode.SymbolKind.Module,
    namespace: vscode.SymbolKind.Namespace,
    class: vscode.SymbolKind.Class,
    method: vscode.SymbolKind.Method,
    property: vscode.SymbolKind.Property,
    field: vscode.SymbolKind.Field,
    enum: vscode.SymbolKind.Enum,
    enumMember: vscode.SymbolKind.EnumMember,
    interface: vscode.SymbolKind.Interface,
    trait: vscode.SymbolKind.Interface,
    function: vscode.SymbolKind.Function,
    macro: vscode.SymbolKind.Function,
    variable: vscode.SymbolKind.Variable,
    constant: vscode.SymbolKind.Constant,
    struct: vscode.SymbolKind.Struct,
    type: vscode.SymbolKind.TypeParameter,
    typeAlias: vscode.SymbolKind.TypeParameter,
};

function symbolKind(kind) {
    return SYMBOL_KIND_MAP[kind] || vscode.SymbolKind.Variable;
}

function toDocumentSymbol(document, sym) {
    const range = toRange(document, sym.line, sym.column, sym.endLine, sym.endColumn);
    const selRange = toRange(
        document,
        sym.selectionLine || sym.line,
        sym.selectionColumn || sym.column,
        sym.selectionEndLine || sym.endLine || sym.line,
        sym.selectionEndColumn || sym.endColumn || sym.column
    );
    const ds = new vscode.DocumentSymbol(
        sym.name || "",
        sym.detail || "",
        symbolKind(sym.kind),
        range,
        selRange
    );
    ds.children = (sym.children || []).map((child) => toDocumentSymbol(document, child));
    return ds;
}

async function provideDocumentSymbols(document) {
    if (document.languageId !== "iron" || document.uri.scheme !== "file") {
        return [];
    }
    let response;
    try {
        response = await sendRequest(
            analysisRequest(document, { method: "documentSymbols" }),
            5000
        );
    } catch (_) {
        return [];
    }
    return (response.symbols || []).map((sym) => toDocumentSymbol(document, sym));
}

function workspaceRoot() {
    const editor = vscode.window.activeTextEditor;
    if (editor && editor.document.languageId === "iron" && editor.document.uri.scheme === "file") {
        return findRootFile(editor.document);
    }
    for (const folder of vscode.workspace.workspaceFolders || []) {
        if (folder.uri && folder.uri.scheme === "file") {
            const candidate = path.join(folder.uri.fsPath, "root.fe");
            if (fs.existsSync(candidate)) {
                return candidate;
            }
        }
    }
    return null;
}

async function provideWorkspaceSymbols(query) {
    const root = workspaceRoot();
    if (!root) {
        return [];
    }
    const active =
        vscode.window.activeTextEditor && vscode.window.activeTextEditor.document.languageId === "iron"
            ? vscode.window.activeTextEditor.document
            : vscode.workspace.textDocuments.find((d) => d.languageId === "iron") || null;
    const payload = {
        method: "workspaceSymbols",
        root: root,
        file: root,
        text: "",
        overrides: collectOverrides(active),
        modulePaths: modulePathsForRoot(active, root),
        query: query || "",
    };
    let response;
    try {
        response = await sendRequest(payload, 5000);
    } catch (_) {
        return [];
    }
    const results = [];
    for (const sym of response.symbols || []) {
        if (!sym.file) {
            continue;
        }
        const location = new vscode.Location(
            vscode.Uri.file(sym.file),
            rangeForLocation(sym.file, sym.line, sym.column, sym.endLine, sym.endColumn)
        );
        results.push(
            new vscode.SymbolInformation(
                sym.name || "",
                symbolKind(sym.kind),
                sym.containerName || "",
                location
            )
        );
    }
    return results;
}

// ---------------------------------------------------------------------------
// Signature help
// ---------------------------------------------------------------------------

/** Count top-level commas between `from` and `to` to pick the active parameter. */
function activeParameterAt(text, from, to) {
    let depth = 0;
    let commas = 0;
    let quote = null;
    let lineComment = false;
    let blockComment = false;
    for (let i = from; i < to && i < text.length; i++) {
        const c = text[i];
        const next = text[i + 1];
        if (lineComment) {
            if (c === "\n") {
                lineComment = false;
            }
            continue;
        }
        if (blockComment) {
            if (c === "*" && next === "/") {
                blockComment = false;
                i++;
            }
            continue;
        }
        if (quote) {
            if (c === "\\") {
                i++;
            } else if (c === quote) {
                quote = null;
            }
            continue;
        }
        if (c === "/" && next === "/") {
            lineComment = true;
            i++;
            continue;
        }
        if (c === "/" && next === "*") {
            blockComment = true;
            i++;
            continue;
        }
        if (c === '"') {
            quote = '"';
        } else if (c === "'") {
            // Skip quoted character literals while leaving lifetimes (`'a`) alone.
            if (text[i + 1] === "\\") {
                let j = i + 2;
                while (j < i + 20 && j < text.length && text[j] !== "'" && text[j] !== "\n") {
                    j++;
                }
                if (text[j] === "'") {
                    i = j;
                }
            } else if (text[i + 2] === "'") {
                i += 2;
            }
        } else if (c === "(" || c === "[" || c === "{") {
            depth++;
        } else if (c === ")" || c === "]" || c === "}") {
            depth--;
            if (depth < 0) {
                return commas;
            }
        } else if (c === "," && depth === 0) {
            commas++;
        }
    }
    return commas;
}

function provideSignatureHelp(document, position) {
    const model = models.get(document.uri.toString());
    if (!model || !model.calls) {
        scheduleAnalyze(document, 0);
        return null;
    }
    const cursorOffset = document.offsetAt(position);
    let best = null;
    let bestSize = Infinity;
    for (const call of model.calls) {
        const start = serverPosToOffset(document, call.line, call.column);
        const end = serverPosToOffset(document, call.endLine, call.endColumn);
        const open = serverPosToOffset(document, call.openLine, call.openColumn);
        const size = end - start;
        if (cursorOffset >= open && cursorOffset <= end + 1 && size < bestSize) {
            best = { call, open, start, end };
            bestSize = size;
        }
    }
    if (!best) {
        return null;
    }
    const { call, open } = best;
    const retSuffix = call.ret && call.ret !== "()" ? ` -> ${call.ret}` : "";
    const label = `${call.name}(${(call.params || []).join(", ")})${retSuffix}`;
    let searchFrom = 0;
    const parameters = (call.params || []).map((p) => {
        const idx = label.indexOf(p, searchFrom);
        if (idx >= 0) {
            searchFrom = idx + p.length;
        }
        return new vscode.ParameterInformation(
            p,
            idx >= 0 ? [idx, idx + p.length] : undefined
        );
    });
    const signature = new vscode.SignatureInformation(label);
    signature.parameters = parameters;
    if (call.receiver) {
        signature.documentation = new vscode.MarkdownString(
            `receiver: \`${call.receiver}\`${call.ret ? `, returns \`${call.ret}\`` : ""}`
        );
    }
    // Commas between '(' and the cursor select the active parameter. Start
    // scanning one character after the open paren.
    const text = document.getText();
    const active = activeParameterAt(text, open + 1, cursorOffset);
    const help = new vscode.SignatureHelp();
    help.signatures = [signature];
    help.activeSignature = 0;
    help.activeParameter = Math.max(0, Math.min(active, Math.max(0, parameters.length - 1)));
    return help;
}

// ---------------------------------------------------------------------------
// References, rename, semantic tokens and formatting
// ---------------------------------------------------------------------------

function fileLines(file) {
    const openDoc = vscode.workspace.textDocuments.find(
        (d) =>
            d.uri.scheme === "file" &&
            path.normalize(d.uri.fsPath).toLowerCase() ===
                path.normalize(file).toLowerCase()
    );
    if (openDoc) {
        return lineTexts(openDoc);
    }
    try {
        return fs.readFileSync(file, "utf8").split(/\r?\n/);
    } catch (_) {
        return [];
    }
}

function rangeForLocation(file, line1, col1, endLine1, endCol1) {
    const lines = fileLines(file);
    const colAt = (line, col) => {
        const idx = Math.max(0, (line || 1) - 1);
        const raw = lines[Math.min(idx, Math.max(0, lines.length - 1))] || "";
        return charColToUtf16(raw, (col || 1) - 1);
    };
    const sl = Math.max(0, (line1 || 1) - 1);
    const el = Math.max(0, (endLine1 || line1 || 1) - 1);
    const sc = colAt(line1, col1);
    let ec = colAt(endLine1, endCol1);
    if (el === sl && ec <= sc) {
        ec = sc + 1;
    }
    return new vscode.Range(sl, sc, el, ec);
}

async function provideReferences(document, position) {
    if (document.languageId !== "iron" || document.uri.scheme !== "file") {
        return [];
    }
    const pos = cursorAsServerPos(document, position);
    let response;
    try {
        response = await sendRequest(
            analysisRequest(document, {
                method: "references",
                line: pos.line,
                column: pos.column,
            }),
            3000
        );
    } catch (_) {
        return [];
    }
    const locations = response.locations || [];
    return locations.map(
        (loc) =>
            new vscode.Location(
                vscode.Uri.file(loc.file),
                rangeForLocation(loc.file, loc.line, loc.column, loc.endLine, loc.endColumn)
            )
    );
}

async function prepareRename(document, position) {
    if (document.languageId !== "iron" || document.uri.scheme !== "file") {
        return null;
    }
    const pos = cursorAsServerPos(document, position);
    let response;
    try {
        response = await sendRequest(
            analysisRequest(document, {
                method: "prepareRename",
                line: pos.line,
                column: pos.column,
            }),
            2000
        );
    } catch (_) {
        return null;
    }
    if (!response || !response.range) {
        return null;
    }
    const r = response.range;
    return {
        range: toRange(document, r.line, r.column, r.endLine, r.endColumn),
        placeholder: response.name,
    };
}

async function provideRenameEdits(document, position, newName) {
    if (document.languageId !== "iron" || document.uri.scheme !== "file") {
        return null;
    }
    const pos = cursorAsServerPos(document, position);
    let response;
    try {
        response = await sendRequest(
            analysisRequest(document, {
                method: "rename",
                line: pos.line,
                column: pos.column,
                newName,
            }),
            3000
        );
    } catch (_) {
        return null;
    }
    if (response.error) {
        throw new Error(response.error);
    }
    const edit = new vscode.WorkspaceEdit();
    for (const item of response.edits || []) {
        edit.replace(
            vscode.Uri.file(item.file),
            rangeForLocation(item.file, item.line, item.column, item.endLine, item.endColumn),
            item.newText
        );
    }
    return edit;
}

const SEMANTIC_TOKEN_TYPES = [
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
const SEMANTIC_LEGEND = {
    tokenTypes: SEMANTIC_TOKEN_TYPES,
    tokenModifiers: [],
};

function charLenToUtf16(line, charCol1, charLen) {
    const chars = Array.from(line || "");
    const start = Math.max(0, (charCol1 || 1) - 1);
    return chars
        .slice(start, start + Math.max(0, charLen || 0))
        .join("").length;
}

async function provideDocumentSemanticTokens(document) {
    const builder = new vscode.SemanticTokensBuilder(SEMANTIC_LEGEND);
    if (document.languageId !== "iron" || document.uri.scheme !== "file") {
        return builder.build();
    }
    let response;
    try {
        response = await sendRequest(
            analysisRequest(document, { method: "semanticTokens" }),
            5000
        );
    } catch (_) {
        return builder.build();
    }
    const lines = lineTexts(document);
    for (const tok of response.tokens || []) {
        const typeIndex = SEMANTIC_TOKEN_TYPES.indexOf(tok.type);
        if (typeIndex < 0) {
            continue;
        }
        const lineIdx = Math.max(0, (tok.line || 1) - 1);
        const lineStr = lines[Math.min(lineIdx, Math.max(0, lines.length - 1))] || "";
        const utf16Col = charColToUtf16(lineStr, (tok.column || 1) - 1);
        const utf16Len = charLenToUtf16(lineStr, tok.column || 1, tok.length || 0);
        builder.push(lineIdx, utf16Col, utf16Len, typeIndex, 0);
    }
    return builder.build();
}

async function provideDocumentFormattingEdits(document) {
    if (document.languageId !== "iron" || document.uri.scheme !== "file") {
        return [];
    }
    let response;
    try {
        response = await sendRequest(
            analysisRequest(document, { method: "format" }),
            5000
        );
    } catch (_) {
        return [];
    }
    const text = response && response.text;
    if (typeof text !== "string" || text === document.getText()) {
        return [];
    }
    const fullRange = new vscode.Range(
        document.positionAt(0),
        document.positionAt(document.getText().length)
    );
    return [vscode.TextEdit.replace(fullRange, text)];
}

// ---------------------------------------------------------------------------
// Compiler commands
// ---------------------------------------------------------------------------

function shellQuote(value) {
    return `"${value.replace(/"/g, '\\"')}"`;
}

function runCompiler(mode) {
    const editor = vscode.window.activeTextEditor;
    if (!editor || editor.document.languageId !== "iron") {
        vscode.window.showWarningMessage("Open an Iron (.fe) file first.");
        return;
    }
    const doc = editor.document;
    const config = cfgFor(doc);
    const compiler = config.get("compilerPath", "ironc");
    const root = findRootFile(doc);
    const saved = readLastBuildForRoot(root);
    const args = [];
    if (mode === "check") {
        args.push("--check");
    } else if (mode === "run") {
        args.push("--run");
    } else {
        args.push("--release");
    }
    if (mode !== "build" && saved && saved.mode === "release") {
        args.push("--release");
    }
    const seenModulePaths = new Set();
    const addModulePath = (modulePath) => {
        if (!modulePath) {
            return;
        }
        const resolved = path.resolve(modulePath);
        const key = pathKey(resolved);
        if (!seenModulePaths.has(key)) {
            seenModulePaths.add(key);
            args.push("--module-path", shellQuote(resolved));
        }
    };
    if (saved && Array.isArray(saved.modulePaths)) {
        for (const modulePath of saved.modulePaths) {
            addModulePath(modulePath);
        }
    }
    for (const modulePath of config.get("modulePaths", [])) {
        addModulePath(resolveConfiguredPath(modulePath, doc, root));
    }
    if (saved) {
        for (const lib of saved.linkLibs || []) {
            args.push("--link-lib", shellQuote(lib));
        }
        for (const linkPath of saved.linkPaths || []) {
            args.push("--link-path", shellQuote(path.resolve(linkPath)));
        }
        if (saved.target) {
            args.push("--target", shellQuote(saved.target));
        }
        if (saved.leakCheck) {
            args.push("--leak-check");
        }
    }
    for (const extra of config.get("buildArgs", [])) {
        args.push(extra);
    }
    args.push(shellQuote(root));

    const terminal =
        vscode.window.terminals.find((t) => t.name === "Iron") ||
        vscode.window.createTerminal("Iron");
    terminal.show(true);
    terminal.sendText(`${shellQuote(compiler)} ${args.join(" ")}`);
}

module.exports = { activate, deactivate };
