//! The language server: CPH completions, hovers, folding ranges and Streamer.bot code actions.

use std::{
    collections::HashMap,
    error::Error,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicI32, Ordering},
    },
    thread,
};

use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use regex::Regex;
use serde_json::{Value, json};
use url::Url;

use crate::{docs::Docs, project};

const CREATE_PROJECT: &str = "streamerbot.createProject";
const SET_PATH: &str = "streamerbot.setStreamerBotPath";

const ERROR: u8 = 1;
const INFO: u8 = 3;

/// What to do once the Streamer.bot install is known.
#[derive(Clone)]
enum Task {
    /// Create a project in this directory.
    Create(PathBuf),
    /// Update this project file.
    SetPath(PathBuf),
}

/// Client handle that can be shared with background threads.
#[derive(Clone)]
struct Client {
    sender: crossbeam_channel::Sender<Message>,
    next_id: Arc<AtomicI32>,
    /// Tasks waiting for the user to pick an install.
    pending: Arc<Mutex<HashMap<RequestId, Task>>>,
}

impl Client {
    fn show(&self, kind: u8, message: String) {
        let params = json!({ "type": kind, "message": message });
        let notification = Notification::new("window/showMessage".into(), params);
        self.sender.send(notification.into()).ok();
    }

    fn choose_install(&self, installs: &[PathBuf], task: Task) {
        let id = RequestId::from(self.next_id.fetch_add(1, Ordering::Relaxed));
        self.pending.lock().unwrap().insert(id.clone(), task);
        let actions: Vec<_> = installs
            .iter()
            .map(|path| json!({ "title": path.to_string_lossy() }))
            .collect();
        let params = json!({
            "type": INFO,
            "message": "Select the Streamer.bot install to reference",
            "actions": actions,
        });
        let request = Request::new(id, "window/showMessageRequest".into(), params);
        self.sender.send(request.into()).ok();
    }

    fn run(&self, task: &Task, install: &Path) {
        let result = match task {
            Task::Create(dir) => project::create(dir, install).map(|file| ("Created", file)),
            Task::SetPath(file) => {
                project::set_path(file, install).map(|()| ("Updated", file.clone()))
            }
        };
        match result {
            Ok((verb, file)) => self.show(
                INFO,
                format!(
                    "{verb} {} using {}. Run \"editor: restart language server\" to load it.",
                    file.display(),
                    install.display()
                ),
            ),
            Err(err) => self.show(ERROR, err),
        }
    }
}

struct Server {
    client: Client,
    docs: Arc<Docs>,
    roots: Vec<PathBuf>,
    /// `streamerBotPath` from the initialization options.
    configured_install: Option<PathBuf>,
    documents: HashMap<String, String>,
}

pub fn run() -> Result<(), Box<dyn Error + Send + Sync>> {
    let (connection, io_threads) = Connection::stdio();
    serve(&connection)?;
    drop(connection);
    io_threads.join()?;
    Ok(())
}

fn serve(connection: &Connection) -> Result<(), Box<dyn Error + Send + Sync>> {
    let (id, params) = connection.initialize_start()?;
    connection.initialize_finish(
        id,
        json!({
            "capabilities": {
                "textDocumentSync": 1,
                "completionProvider": {
                    "triggerCharacters": ["."],
                    "resolveProvider": true,
                },
                "hoverProvider": true,
                "foldingRangeProvider": true,
                "codeActionProvider": { "codeActionKinds": ["quickfix"] },
                "executeCommandProvider": { "commands": [CREATE_PROJECT, SET_PATH] },
            },
            "serverInfo": {
                "name": env!("CARGO_PKG_NAME"),
                "version": env!("CARGO_PKG_VERSION"),
            },
        }),
    )?;

    let mut server = Server {
        client: Client {
            sender: connection.sender.clone(),
            next_id: Arc::default(),
            pending: Arc::default(),
        },
        docs: Arc::default(),
        roots: roots(&params),
        configured_install: params["initializationOptions"]["streamerBotPath"]
            .as_str()
            .filter(|path| !path.trim().is_empty())
            .map(PathBuf::from),
        documents: HashMap::new(),
    };
    if server
        .roots
        .iter()
        .any(|root| project::find(root).is_some())
    {
        server.docs.start();
    }

    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    break;
                }
                let response = server.request(request);
                connection.sender.send(response.into())?;
            }
            Message::Notification(notification) => server.notification(notification),
            Message::Response(response) => server.response(response),
        }
    }
    Ok(())
}

fn roots(params: &Value) -> Vec<PathBuf> {
    let folders = params["workspaceFolders"].as_array();
    let mut roots: Vec<_> = folders
        .into_iter()
        .flatten()
        .filter_map(|folder| uri_to_path(folder["uri"].as_str()?))
        .collect();
    if roots.is_empty() {
        roots.extend(params["rootUri"].as_str().and_then(uri_to_path));
    }
    roots
}

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    Url::parse(uri).ok()?.to_file_path().ok()
}

impl Server {
    fn request(&mut self, request: Request) -> Response {
        let Request { id, method, params } = request;
        let uri = params["textDocument"]["uri"].as_str().unwrap_or_default();
        let text = self.documents.get(uri).map(String::as_str);
        let result = match method.as_str() {
            "textDocument/completion" => {
                text.and_then(|text| self.completion(text, &params["position"]))
            }
            "completionItem/resolve" => Some(self.resolve_completion(params)),
            "textDocument/hover" => text.and_then(|text| self.hover(text, &params["position"])),
            "textDocument/foldingRange" => text.map(folding_ranges),
            "textDocument/codeAction" => text.map(|text| self.code_actions(uri, text)),
            "workspace/executeCommand" => {
                self.execute(&params);
                None
            }
            _ => {
                let message = format!("unsupported method {method}");
                return Response::new_err(id, ErrorCode::MethodNotFound as i32, message);
            }
        };
        Response::new_ok(id, result)
    }

    fn notification(&mut self, notification: Notification) {
        let params = notification.params;
        let Some(uri) = params["textDocument"]["uri"].as_str() else {
            return;
        };
        let text = match notification.method.as_str() {
            "textDocument/didOpen" => &params["textDocument"]["text"],
            // Full sync: the last change holds the whole document.
            "textDocument/didChange" => match params["contentChanges"].as_array() {
                Some(changes) if !changes.is_empty() => &changes[changes.len() - 1]["text"],
                _ => return,
            },
            "textDocument/didClose" => {
                self.documents.remove(uri);
                return;
            }
            _ => return,
        };
        if let Some(text) = text.as_str() {
            if notification.method == "textDocument/didOpen" && text.contains("CPH") {
                self.docs.start();
            }
            self.documents.insert(uri.to_string(), text.to_string());
        }
    }

    fn response(&self, response: Response) {
        let task = self.client.pending.lock().unwrap().remove(&response.id);
        if let (Some(task), Ok(result)) = (task, response.response_result)
            && let Some(install) = result["title"].as_str()
        {
            self.client.run(&task, Path::new(install));
        }
    }

    fn completion(&self, text: &str, position: &Value) -> Option<Value> {
        let line_number = position["line"].as_u64()?;
        let line = text.lines().nth(line_number as usize)?;
        let (start, end) = cph_completion_at(line, position["character"].as_u64()? as usize)?;
        self.docs.start();
        let range = json!({
            "start": { "line": line_number, "character": start },
            "end": { "line": line_number, "character": end },
        });
        let methods = self.docs.completions();
        let is_incomplete = methods.is_empty();
        let items: Vec<_> = methods
            .into_iter()
            .map(|method| {
                let mut item = json!({
                    "label": method.name,
                    "kind": 2, // Method
                    "detail": method.detail,
                    "textEdit": {
                        "range": range,
                        "newText": method.name,
                    },
                    "data": method.path,
                });
                if method.deprecated {
                    item["tags"] = json!([1]); // Deprecated
                }
                item
            })
            .collect();
        Some(json!({
            "isIncomplete": is_incomplete,
            "items": items,
        }))
    }

    fn resolve_completion(&self, mut item: Value) -> Value {
        if let Some(path) = item["data"].as_str()
            && let Some(docs) = self.docs.hover_path(path)
        {
            item["documentation"] = json!({ "kind": "markdown", "value": docs });
        }
        item
    }

    fn hover(&self, text: &str, position: &Value) -> Option<Value> {
        let line_number = position["line"].as_u64()?;
        let line = text.lines().nth(line_number as usize)?;
        let (method, start, end) = cph_method_at(line, position["character"].as_u64()? as usize)?;
        self.docs.start();
        let docs = self.docs.hover(&method)?;
        Some(json!({
            "contents": { "kind": "markdown", "value": docs },
            "range": {
                "start": { "line": line_number, "character": start },
                "end": { "line": line_number, "character": end },
            },
        }))
    }

    fn root_of(&self, path: &Path) -> Option<&PathBuf> {
        self.roots
            .iter()
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.as_os_str().len())
    }

    fn code_actions(&self, uri: &str, text: &str) -> Value {
        let mut actions = Vec::new();
        let Some(path) = uri_to_path(uri) else {
            return json!(actions);
        };
        let extension = path.extension().unwrap_or_default();

        if extension.eq_ignore_ascii_case("csproj") {
            if text.contains("</StreamerBotPath>") {
                actions.push(command_action(
                    "Streamer.bot: Update referenced install location",
                    SET_PATH,
                    &path,
                ));
            }
        } else if extension.eq_ignore_ascii_case("cs")
            && let Some(root) = self.root_of(&path)
        {
            let project = project::find(root);
            // Stay quiet in C# projects that have nothing to do with Streamer.bot.
            if project.is_none() && project::has_csproj(root) && !text.contains("CPHInline") {
                return json!(actions);
            }
            if text.trim().is_empty() {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                let template = project::file_template(&project::class_name(&stem));
                let edit = json!({ "range": full_range(text), "newText": template });
                actions.push(json!({
                    "title": "Streamer.bot: Insert C# action template",
                    "kind": "quickfix",
                    "edit": { "changes": { uri: [edit] } },
                }));
            }
            match project {
                None if !project::has_csproj(root) => actions.push(command_action(
                    "Streamer.bot: Create C# project in this workspace",
                    CREATE_PROJECT,
                    root,
                )),
                Some(project) if !project::has_valid_path(&project) => {
                    actions.push(command_action(
                        "Streamer.bot: Fix referenced install location",
                        SET_PATH,
                        &project,
                    ));
                }
                _ => {}
            }
        }
        json!(actions)
    }

    fn execute(&self, params: &Value) {
        let Some(path) = params["arguments"][0].as_str().map(PathBuf::from) else {
            return;
        };
        let task = match params["command"].as_str() {
            Some(CREATE_PROJECT) => Task::Create(path),
            Some(SET_PATH) => Task::SetPath(path),
            _ => return,
        };
        if let Task::SetPath(file) = &task
            && self.has_unsaved_changes(file)
        {
            let message = "Save the project file before updating the Streamer.bot location.";
            self.client.show(ERROR, message.into());
            return;
        }

        let client = self.client.clone();
        let configured = self.configured_install.clone();
        // Detection starts PowerShell, so keep it off the main loop.
        thread::spawn(move || {
            if let Some(install) = configured {
                if project::is_install(&install) {
                    client.run(&task, &install);
                } else {
                    let message = format!(
                        "`streamerBotPath` is not a Streamer.bot install: {}",
                        install.display()
                    );
                    client.show(ERROR, message);
                }
                return;
            }
            match project::detect().as_slice() {
                [] => client.show(
                    ERROR,
                    "Streamer.bot was not found. Start it and try again, or set \
                     `lsp.streamerbot-csharp-lsp.initialization_options.streamerBotPath` \
                     in your Zed settings."
                        .into(),
                ),
                [install] => client.run(&task, install),
                installs => client.choose_install(installs, task),
            }
        });
    }

    fn has_unsaved_changes(&self, file: &Path) -> bool {
        self.documents.iter().any(|(uri, text)| {
            uri_to_path(uri).is_some_and(|path| path == file)
                && std::fs::read_to_string(file).is_ok_and(|saved| {
                    // Editors normalise line endings and may strip the BOM.
                    let normalise =
                        |s: &str| s.trim_start_matches('\u{feff}').replace("\r\n", "\n");
                    normalise(&saved) != normalise(text)
                })
        })
    }
}

fn command_action(title: &str, command: &str, path: &Path) -> Value {
    json!({
        "title": title,
        "kind": "quickfix",
        "command": {
            "title": title,
            "command": command,
            "arguments": [path.to_string_lossy()],
        },
    })
}

fn full_range(text: &str) -> Value {
    let last_line = text.rsplit('\n').next().unwrap_or_default();
    json!({
        "start": { "line": 0, "character": 0 },
        "end": {
            "line": text.matches('\n').count(),
            "character": last_line.encode_utf16().count(),
        },
    })
}

fn utf16_to_byte_offset(line: &str, utf16_col: usize) -> usize {
    let mut col = 0;
    for (byte_idx, ch) in line.char_indices() {
        if col >= utf16_col {
            return byte_idx;
        }
        col += ch.len_utf16();
    }
    line.len()
}

/// Finds the UTF-16 replacement range for a `CPH.<prefix>` completion at `character`.
fn cph_completion_at(line: &str, character: usize) -> Option<(usize, usize)> {
    static COMPLETION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bCPH\s*\??\.\s*([A-Za-z_]\w*)?$").unwrap());
    let byte_end = utf16_to_byte_offset(line, character);
    let before = &line[..byte_end];
    let captures = COMPLETION.captures(before)?;
    let byte_start = captures.get(1).map_or(byte_end, |m| m.start());
    let start = line[..byte_start].encode_utf16().count();
    let end = before.encode_utf16().count();
    Some((start, end))
}

/// Finds `Method` in `CPH.Method` at a UTF-16 column, with the method's UTF-16 range.
fn cph_method_at(line: &str, character: usize) -> Option<(String, usize, usize)> {
    static CALL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bCPH\s*\??\.\s*([A-Za-z_]\w*)").unwrap());
    CALL.captures_iter(line).find_map(|captures| {
        let method = captures.get(1)?;
        let start = line[..method.start()].encode_utf16().count();
        let end = start + method.as_str().encode_utf16().count();
        (start..=end)
            .contains(&character)
            .then(|| (method.as_str().to_string(), start, end))
    })
}

/// Folds the preprocessor directives that let one file work in both editors.
fn folding_ranges(text: &str) -> Value {
    static CLASS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*public\s+class\s+\w+\s*:\s*CPHInlineBase\s*$").unwrap());
    let lines: Vec<_> = text.lines().collect();
    let mut ranges = Vec::new();
    let mut class_line = None;
    let mut fold = |start: usize, end: usize| {
        ranges.push(json!({ "startLine": start, "endLine": end, "kind": "region" }));
    };
    for (i, line) in lines.iter().enumerate() {
        match line.trim() {
            "#if EXTERNAL_EDITOR" if i > 0 => {
                let previous = lines[i - 1].trim();
                if previous.is_empty() || previous.starts_with("//") || previous.starts_with("/*") {
                    fold(i - 1, i);
                }
            }
            "#endif" => {
                if let Some(start) = class_line {
                    fold(start, i);
                }
                break;
            }
            _ if CLASS.is_match(line) => class_line = Some(i),
            _ => {}
        }
    }
    json!(ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cph_completions() {
        let col = |line: &str, needle: &str| {
            line[..line.find(needle).unwrap()].encode_utf16().count()
        };
        let end = |line: &str| line.encode_utf16().count();

        assert_eq!(cph_completion_at("CPH.", 4), Some((4, 4)));
        assert_eq!(cph_completion_at("CPH.Action", 10), Some((4, 10)));
        assert_eq!(cph_completion_at("CPH?.Action", 11), Some((5, 11)));
        assert_eq!(
            cph_completion_at("CPH.LogInfo(CPH.Get", 19),
            Some((16, 19))
        );

        let unicode = "var é = \"😀\"; CPH.Action";
        assert_eq!(
            cph_completion_at(unicode, end(unicode)),
            Some((col(unicode, "Action"), end(unicode)))
        );

        assert_eq!(cph_completion_at("MyCPH.Action", 12), None);
        assert_eq!(cph_completion_at("CPH.ActionExists(", 17), None);
        assert_eq!(cph_completion_at("CPH", 3), None);
    }

    #[test]
    fn finds_cph_methods() {
        let line = "var é = \"😀\"; CPH.LogInfo(CPH.GetVersion());";
        let column = |needle: &str| line[..line.find(needle).unwrap()].encode_utf16().count();
        let method = |character| cph_method_at(line, character).map(|m| m.0);
        assert_eq!(method(column("LogInfo") + 2).as_deref(), Some("LogInfo"));
        assert_eq!(method(column("GetVersion")).as_deref(), Some("GetVersion"));
        assert_eq!(method(0), None);
        assert_eq!(cph_method_at("MyCPH.LogInfo()", 8), None);
        assert_eq!(cph_method_at("Other.LogInfo()", 8), None);
    }

    #[test]
    fn folds_template_directives() {
        let ranges = folding_ranges(&project::file_template("MyAction"));
        assert_eq!(
            ranges,
            json!([
                { "startLine": 1, "endLine": 2, "kind": "region" },
                { "startLine": 3, "endLine": 6, "kind": "region" },
            ])
        );
    }

    #[test]
    fn offers_template_then_creates_project() {
        let root = std::env::temp_dir().join(format!("sb-lsp-{}-session", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("Streamer.bot.Plugin.Interface.dll"), "").unwrap();
        let root_uri = Url::from_file_path(&root).unwrap().to_string();
        let file_uri = format!("{root_uri}/my%20action.cs");

        let (server, client) = Connection::memory();
        let thread = thread::spawn(move || serve(&server).unwrap());
        let send = |id: i32, method: &str, params: Value| {
            let request = Request::new(id.into(), method.into(), params);
            client.sender.send(request.into()).unwrap();
        };
        let notify = |method: &str, params: Value| {
            let notification = Notification::new(method.into(), params);
            client.sender.send(notification.into()).unwrap();
        };
        let timeout = std::time::Duration::from_secs(10);
        let result = || loop {
            if let Message::Response(response) = client.receiver.recv_timeout(timeout).unwrap() {
                return response.response_result.unwrap();
            }
        };

        send(
            1,
            "initialize",
            json!({ "rootUri": root_uri, "initializationOptions": { "streamerBotPath": root } }),
        );
        result();
        notify("initialized", json!({}));
        notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": file_uri, "text": "" } }),
        );
        let document = json!({ "textDocument": { "uri": file_uri } });
        send(2, "textDocument/codeAction", document.clone());
        let actions = result();
        let new_text = &actions[0]["edit"]["changes"][&file_uri][0]["newText"];
        assert!(
            new_text
                .as_str()
                .unwrap()
                .contains("class MyAction : CPHInlineBase")
        );
        assert_eq!(actions[1]["command"]["command"], CREATE_PROJECT);

        send(3, "workspace/executeCommand", actions[1]["command"].clone());
        // The response and the completion message may arrive in either order.
        let message = loop {
            if let Message::Notification(n) = client.receiver.recv_timeout(timeout).unwrap() {
                break n.params;
            }
        };
        assert_eq!(message["type"], INFO, "{message}");
        assert!(project::has_valid_path(&project::find(&root).unwrap()));

        send(4, "shutdown", Value::Null);
        notify("exit", Value::Null);
        thread.join().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn full_range_covers_blank_documents() {
        assert_eq!(full_range("")["end"], json!({ "line": 0, "character": 0 }));
        assert_eq!(
            full_range("\n\n  ")["end"],
            json!({ "line": 2, "character": 2 })
        );
    }
}
