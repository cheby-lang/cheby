//! In-process tests of the main loop through `run_on` (A §3.8): the
//! handshake's capabilities, the settings of plan §1.9 and the publishing
//! rules of A §8.4. `analysis.debounceMs` is 0 where runs matter, so the
//! published versions give the order and no clock is needed.
//!
//! The client and the packages here serve `session_tests` too. Since a
//! publish that changes nothing is skipped (D-1442), a test that needs a
//! job to have finished waits for a publish the job changes, such as the
//! next version's after an edit, since a package's jobs run in order.
//! `cheby/testSettings`, answered on the main loop, only orders it: the
//! answer comes after every notification the main loop sent for the
//! messages before it, and waits for no job.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cheby_driver::cache::BuildId;
use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

use crate::text::uri::path_to_uri;
use crate::{ServerOptions, run_on};

/// How long a test waits for one message: the first run checks std.
pub(super) const WAIT: Duration = Duration::from_secs(120);

/// A client talking to a server on its own thread.
pub(super) struct Client {
    connection: Connection,
    server: Option<JoinHandle<Result<ExitCode, String>>>,
    next_id: i32,
    /// Answers to `workspace/configuration`, in order; `[null]` after.
    config_answers: VecDeque<Value>,
    /// Every notification received, in order.
    pub(super) notifications: Vec<Notification>,
    /// Every request of the server received, in order.
    pub(super) requests: Vec<Request>,
}

impl Client {
    /// Starts a server and sends `initialize` with `params`, and
    /// `initialized`. Returns the client and the `initialize` result.
    pub(super) fn start(params: Value, config_answers: Vec<Value>) -> (Self, Value) {
        Self::start_with(params, config_answers, None)
    }

    /// [`Client::start`] with `child` as the executable of child jobs.
    pub(super) fn start_with(
        params: Value,
        config_answers: Vec<Value>,
        child: Option<PathBuf>,
    ) -> (Self, Value) {
        let (server_side, client_side) = Connection::memory();
        let options = ServerOptions {
            build: BuildId([0; 16]),
            child,
        };
        let server = std::thread::Builder::new()
            .name("cheby-test-server".to_owned())
            .stack_size(256 << 20)
            .spawn(move || run_on(server_side, options))
            .unwrap();
        let mut client = Self {
            connection: client_side,
            server: Some(server),
            next_id: 0,
            config_answers: config_answers.into(),
            notifications: Vec::new(),
            requests: Vec::new(),
        };
        let result = client.request("initialize", params).unwrap();
        client.notify("initialized", json!({}));
        (client, result)
    }

    pub(super) fn notify(&self, method: &str, params: Value) {
        let message = Notification::new(method.to_owned(), params);
        self.connection.sender.send(message.into()).unwrap();
    }

    /// Sends a request and waits for its answer, handling everything that
    /// arrives before it.
    pub(super) fn request(&mut self, method: &str, params: Value) -> Result<Value, i32> {
        self.next_id = self.next_id.checked_add(1).unwrap();
        let id = RequestId::from(self.next_id);
        let request = Request::new(id.clone(), method.to_owned(), params);
        self.connection.sender.send(request.into()).unwrap();
        loop {
            if let Message::Response(response) = self.next()
                && response.id == id
            {
                return response.response_result.map_err(|e| e.code);
            }
        }
    }

    /// The next message, after answering a request of the server.
    pub(super) fn next(&mut self) -> Message {
        let message = self
            .connection
            .receiver
            .recv_timeout(WAIT)
            .expect("the server sent nothing in time");
        match &message {
            Message::Request(request) => {
                let result = match request.method.as_str() {
                    "workspace/configuration" => {
                        let answer = self.config_answers.pop_front().unwrap_or(Value::Null);
                        json!([answer])
                    }
                    _ => Value::Null,
                };
                let response = Response::new_ok(request.id.clone(), result);
                self.connection.sender.send(response.into()).unwrap();
                self.requests.push(request.clone());
            }
            Message::Notification(notification) => self.notifications.push(notification.clone()),
            Message::Response(_) => {}
        }
        message
    }

    /// Waits for a server request of `method`, answering it.
    pub(super) fn wait_request(&mut self, method: &str) -> Request {
        self.wait_request_that(method, |_| true)
    }

    /// Waits for a server request of `method` whose parameters `accept`
    /// takes, answering every request on the way.
    pub(super) fn wait_request_that(
        &mut self,
        method: &str,
        accept: impl Fn(&Value) -> bool,
    ) -> Request {
        loop {
            if let Message::Request(request) = self.next()
                && request.method == method
                && accept(&request.params)
            {
                return request;
            }
        }
    }

    /// The first `publishDiagnostics` of `path` that `accept` takes, among
    /// those received so far and then those to come.
    pub(super) fn wait_publish(&mut self, path: &Path, accept: impl Fn(&Value) -> bool) -> Value {
        let uri = uri(path);
        let deadline = Instant::now().checked_add(WAIT).unwrap();
        let mut seen = 0;
        loop {
            while seen < self.notifications.len() {
                let n = &self.notifications[seen];
                seen = seen.checked_add(1).unwrap();
                if n.method == "textDocument/publishDiagnostics"
                    && n.params["uri"] == uri
                    && accept(&n.params)
                {
                    return n.params.clone();
                }
            }
            assert!(
                Instant::now() < deadline,
                "no publish of {}",
                path.display()
            );
            self.next();
        }
    }

    /// Every publish of `path` received so far.
    pub(super) fn publishes(&self, path: &Path) -> Vec<Value> {
        let uri = uri(path);
        self.notifications
            .iter()
            .filter(|n| n.method == "textDocument/publishDiagnostics" && n.params["uri"] == uri)
            .map(|n| n.params.clone())
            .collect()
    }

    /// The settings in force.
    pub(super) fn settings(&mut self) -> Value {
        self.request("cheby/testSettings", Value::Null).unwrap()
    }

    /// The `window/logMessage` texts received so far.
    pub(super) fn logs(&self) -> Vec<String> {
        self.notifications
            .iter()
            .filter(|n| n.method == "window/logMessage")
            .filter_map(|n| n.params["message"].as_str().map(str::to_owned))
            .collect()
    }

    /// `shutdown`, then `exit`: the server ends with status 0.
    pub(super) fn stop(mut self) {
        assert_eq!(self.request("shutdown", Value::Null), Ok(Value::Null));
        self.notify("exit", Value::Null);
        let code = self.server.take().unwrap().join().unwrap().unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
    }
}

/// The URI the server uses for `path`.
pub(super) fn uri(path: &Path) -> Value {
    json!(path_to_uri(path).unwrap().as_str())
}

/// A package in a fresh temporary directory, removed on drop.
pub(super) struct Temp(pub(super) PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Temp {
    /// A package `name` with a manifest and these files.
    pub(super) fn package(name: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("cheby_lsp_{}_{name}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("cheby.toml"), MANIFEST).unwrap();
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Self(crate::text::uri::normalize(
            &std::path::absolute(dir).unwrap(),
        ))
    }

    pub(super) fn at(&self, file: &str) -> PathBuf {
        self.0.join(file)
    }

    /// `initialize` parameters with this package as the root.
    pub(super) fn params(&self, extra: &Value) -> Value {
        let mut params = json!({
            "capabilities": {},
            "rootUri": uri(&self.0),
            "initializationOptions": { "analysis": { "debounceMs": 0 } },
        });
        if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                params.insert(key.clone(), value.clone());
            }
        }
        params
    }
}

pub(super) const MANIFEST: &str = "name = \"app\"\nversion = \"0.1.0\"\n";
pub(super) const MAIN: &str = "//! Root.\n\nfn main() {\n  let _ = 1\n}\n";
pub(super) const MAIN_BAD: &str = "//! Root.\n\nfn main() {\n  let x: Int = \"no\"\n}\n";
/// A clean module.
pub(super) const B: &str = "//! B.\n\npub fn g() -> Int {\n  2\n}\n";
/// A module with a type error.
pub(super) const BAD: &str = "//! Bad.\n\npub fn f() -> Int {\n  \"x\"\n}\n";

/// The codes of a publish's diagnostics.
pub(super) fn codes(publish: &Value) -> Vec<String> {
    publish["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["code"].as_str().unwrap().to_owned())
        .collect()
}

pub(super) fn has_error(publish: &Value) -> bool {
    publish["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["severity"] == 1)
}

pub(super) fn is_empty(publish: &Value) -> bool {
    publish["diagnostics"].as_array().is_some_and(Vec::is_empty)
}

pub(super) fn open(client: &Client, path: &Path, text: &str, version: i32) {
    client.notify(
        "textDocument/didOpen",
        json!({ "textDocument": {
            "uri": uri(path), "languageId": "cheby", "version": version, "text": text,
        }}),
    );
}

/// Replaces the whole text of an open document.
pub(super) fn change(client: &Client, path: &Path, text: &str, version: i32) {
    client.notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": uri(path), "version": version },
            "contentChanges": [{ "text": text }],
        }),
    );
}

/// The capabilities the server advertises with `encoding`, the same for
/// every client (plan §1.10).
fn advertised(encoding: &str) -> Value {
    json!({
        "positionEncoding": encoding,
        "textDocumentSync": {
            "openClose": true,
            "change": 2,
            "save": { "includeText": false },
        },
        "selectionRangeProvider": true,
        "documentSymbolProvider": true,
        "documentFormattingProvider": true,
        "documentRangeFormattingProvider": true,
        "codeActionProvider": {
            "codeActionKinds": ["quickfix", "refactor.extract", "refactor.inline", "refactor.rewrite", "source.organizeImports", "source.fixAll.cheby", "source"],
            "resolveProvider": true,
        },
        "executeCommandProvider": { "commands": [
                "cheby.explain",
                "cheby.noop",
                "cheby.showOwnership",
                "cheby.showOwnershipReport",
                "cheby.refreshOwnership",
            ] },
        "foldingRangeProvider": true,
        "hoverProvider": true,
        "completionProvider": {
            "triggerCharacters": [".", ":", "@", ">"],
            "resolveProvider": true,
        },
        "signatureHelpProvider": { "triggerCharacters": ["(", ","] },
        "inlayHintProvider": { "resolveProvider": false },
        "definitionProvider": true,
        "declarationProvider": true,
        "typeDefinitionProvider": true,
        "implementationProvider": true,
        "referencesProvider": true,
        "documentHighlightProvider": true,
        "callHierarchyProvider": true,
        "codeLensProvider": { "resolveProvider": false },
        "documentLinkProvider": { "resolveProvider": false },
        "workspaceSymbolProvider": true,
        "renameProvider": { "prepareProvider": true },
        "semanticTokensProvider": {
            "legend": {
                "tokenTypes": [
                    "namespace", "type", "enum", "struct", "interface", "typeParameter",
                    "parameter", "variable", "property", "enumMember", "function", "method",
                ],
                "tokenModifiers": [
                    "declaration", "deprecated", "defaultLibrary", "async", "implicitDyn",
                ],
            },
            "full": true,
            "range": true,
        },
        "workspace": {
            "workspaceFolders": { "supported": true, "changeNotifications": true },
            "fileOperations": {
                "willRename": {
                    "filters": [
                        {
                            "scheme": "file",
                            "pattern": { "glob": "**/*.cheby", "matches": "file" },
                        },
                        { "scheme": "file", "pattern": { "glob": "**", "matches": "folder" } },
                    ],
                },
            },
        },
    })
}

#[test]
fn capabilities_with_empty_client() {
    let (client, result) = Client::start(json!({ "capabilities": {} }), Vec::new());
    assert_eq!(
        result,
        json!({
            "capabilities": advertised("utf-16"),
            "serverInfo": { "name": "cheby", "version": env!("CARGO_PKG_VERSION") },
        })
    );
    client.stop();
}

#[test]
fn capabilities_with_full_client() {
    let full = |encodings: Value| {
        json!({
            "processId": null,
            "capabilities": {
                "general": { "positionEncodings": encodings },
                "workspace": {
                    "configuration": true,
                    "didChangeConfiguration": { "dynamicRegistration": true },
                    "didChangeWatchedFiles": { "dynamicRegistration": true },
                    "workspaceFolders": true,
                },
                "textDocument": {
                    "publishDiagnostics": { "relatedInformation": true, "versionSupport": true },
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                },
                "window": { "workDoneProgress": true },
                "experimental": { "chebyIdle": true },
            },
            "workspaceFolders": null,
        })
    };
    for (offered, chosen) in [
        (json!(["utf-16", "utf-32", "utf-8"]), "utf-8"),
        (json!(["utf-16", "utf-32"]), "utf-32"),
        (json!(["utf-16"]), "utf-16"),
    ] {
        let (mut client, result) = Client::start(full(offered), Vec::new());
        assert_eq!(result["capabilities"], advertised(chosen));
        // A client that can register is asked for its settings changes.
        client.wait_request("client/registerCapability");
        client.stop();
    }
}

/// D-1376, D-1514: a value of the wrong type keeps what the earlier layers
/// gave the key: the default under `initializationOptions`, and the
/// `initializationOptions` value under a configuration push.
#[test]
fn bad_setting_keeps_earlier_layers() {
    let options = json!({
        "analysis": { "debounceMs": "fast", "requestWaitMs": 5000 },
        "inlayHints": { "enable": 3 },
        "ownership": { "lens": "sometimes" },
        "lenses": 7,
    });
    let (mut client, _) = Client::start(
        json!({ "capabilities": {}, "initializationOptions": options }),
        Vec::new(),
    );
    let settings = client.settings();
    assert_eq!(settings["analysis"]["debounceMs"], 40);
    assert_eq!(settings["analysis"]["requestWaitMs"], 5000);
    assert_eq!(settings["inlayHints"]["enable"], true);
    assert_eq!(settings["ownership"]["lens"], "hot");
    assert_eq!(settings["lenses"]["enable"], true);
    let logs = client.logs();
    for key in [
        "analysis.debounceMs",
        "inlayHints.enable",
        "ownership.lens",
        "`lenses`",
    ] {
        assert!(
            logs.iter().any(|l| l.contains(key)),
            "no warning for {key}: {logs:?}"
        );
    }
    let pushed = json!({ "analysis": { "debounceMs": 9, "requestWaitMs": "slow" } });
    client.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": { "cheby": pushed } }),
    );
    let settings = client.settings();
    assert_eq!(settings["analysis"]["debounceMs"], 9);
    assert_eq!(settings["analysis"]["requestWaitMs"], 5000);
    let logs = client.logs();
    assert!(
        logs.iter().any(|l| l.contains("analysis.requestWaitMs")),
        "no warning for analysis.requestWaitMs: {logs:?}"
    );
    client.stop();
}

#[test]
fn unknown_setting_is_ignored() {
    let options = json!({
        "analysis": { "debounceMs": 7, "colour": "red" },
        "nope": { "x": 1 },
    });
    let (mut client, _) = Client::start(
        json!({ "capabilities": {}, "initializationOptions": options }),
        Vec::new(),
    );
    let settings = client.settings();
    assert_eq!(settings["analysis"]["debounceMs"], 7);
    let mut expected = serde_json::to_value(super::settings::Settings::default()).unwrap();
    expected["analysis"]["debounceMs"] = json!(7);
    assert_eq!(settings, expected);
    let logs = client.logs();
    for key in ["analysis.colour", "`nope`"] {
        let found = logs.iter().filter(|l| l.contains(key)).count();
        assert_eq!(found, 1, "one warning for {key}: {logs:?}");
    }
    client.stop();
}

#[test]
fn settings_precedence() {
    let options = json!({ "analysis": { "debounceMs": 5, "requestWaitMs": 200 } });
    let answer =
        json!({ "analysis": { "debounceMs": 7 }, "constants": { "childTimeoutSeconds": 0 } });
    let (mut client, _) = Client::start(
        json!({
            "capabilities": { "workspace": { "configuration": true } },
            "initializationOptions": options,
        }),
        vec![answer],
    );
    client.wait_request("workspace/configuration");
    let settings = client.settings();
    // The configuration wins over initializationOptions per key, which
    // wins over the defaults.
    assert_eq!(settings["analysis"]["debounceMs"], 7);
    assert_eq!(settings["analysis"]["requestWaitMs"], 200);
    assert_eq!(settings["diagnostics"]["explainLinks"], true);
    // Out-of-range values are clamped.
    assert_eq!(settings["constants"]["childTimeoutSeconds"], 1);
    client.stop();
}

#[test]
fn null_configuration_keeps_settings() {
    // A client that answers `workspace/configuration`.
    let (mut client, _) = Client::start(
        json!({
            "capabilities": { "workspace": { "configuration": true } },
            "initializationOptions": { "analysis": { "debounceMs": 5 } },
        }),
        vec![json!({ "analysis": { "debounceMs": 9 } }), Value::Null],
    );
    client.wait_request("workspace/configuration");
    assert_eq!(client.settings()["analysis"]["debounceMs"], 9);
    client.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": null }),
    );
    client.wait_request("workspace/configuration");
    assert_eq!(client.settings()["analysis"]["debounceMs"], 9);
    client.stop();

    // A client that pushes its settings.
    let (mut client, _) = Client::start(json!({ "capabilities": {} }), Vec::new());
    client.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": { "cheby": { "analysis": { "debounceMs": 11 } } } }),
    );
    assert_eq!(client.settings()["analysis"]["debounceMs"], 11);
    client.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": { "cheby": null } }),
    );
    client.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": {} }),
    );
    assert_eq!(client.settings()["analysis"]["debounceMs"], 11);
    client.stop();
}

#[test]
fn inlay_settings_refresh_the_clients_hints() {
    // A §12.3: a change of `inlayHints.*` asks a client that can take it
    // for its hints again.
    let (mut client, _) = Client::start(
        json!({ "capabilities": { "workspace": { "inlayHint": { "refreshSupport": true } } } }),
        Vec::new(),
    );
    client.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": { "cheby": { "inlayHints": { "enable": false } } } }),
    );
    let refresh = client.wait_request("workspace/inlayHint/refresh");
    assert!(refresh.params.is_null(), "{refresh:?}");
    assert_eq!(client.settings()["inlayHints"]["enable"], false);
    client.stop();
}

/// D-2149, A §12.3: a change of `lenses.*` asks a client that takes it
/// for its lenses again; a change of another group does not, and a client
/// without `refreshSupport` is never asked.
#[test]
fn lens_settings_change_refreshes_lenses() {
    let push = |client: &Client, settings: Value| {
        client.notify(
            "workspace/didChangeConfiguration",
            json!({ "settings": { "cheby": settings } }),
        );
    };
    let (mut client, _) = Client::start(
        json!({ "capabilities": { "workspace": {
            "codeLens": { "refreshSupport": true },
            "inlayHint": { "refreshSupport": true },
        } } }),
        Vec::new(),
    );
    // Answered after every request the main loop sent before it.
    client.settings();
    assert_eq!(lens_refreshes(&client), 0);
    push(&client, json!({ "lenses": { "provides": true } }));
    let refresh = client.wait_request("workspace/codeLens/refresh");
    assert!(refresh.params.is_null(), "{refresh:?}");
    assert_eq!(client.settings()["lenses"]["provides"], true);
    assert_eq!(lens_refreshes(&client), 1);
    // Only an inlay key changes: the inlay hints are refreshed, the lenses
    // are not.
    push(
        &client,
        json!({ "lenses": { "provides": true }, "inlayHints": { "enable": false } }),
    );
    client.wait_request("workspace/inlayHint/refresh");
    client.settings();
    assert_eq!(lens_refreshes(&client), 1);
    client.stop();

    let (mut client, _) = Client::start(json!({ "capabilities": {} }), Vec::new());
    push(&client, json!({ "lenses": { "provides": true } }));
    assert_eq!(client.settings()["lenses"]["provides"], true);
    assert_eq!(lens_refreshes(&client), 0);
    client.stop();
}

/// A §12.3, R-5, D-2167: a change of `clientCommands`, which decides the
/// run lenses, asks a client that takes it for its lenses again; the same
/// list again does not, and a client without `refreshSupport` is never
/// asked.
#[test]
fn client_commands_change_refreshes_lenses() {
    let push = |client: &Client, settings: Value| {
        client.notify(
            "workspace/didChangeConfiguration",
            json!({ "settings": { "cheby": settings } }),
        );
    };
    let (mut client, _) = Client::start(
        json!({ "capabilities": { "workspace": {
            "codeLens": { "refreshSupport": true },
            "inlayHint": { "refreshSupport": true },
        } } }),
        Vec::new(),
    );
    client.settings();
    assert_eq!(lens_refreshes(&client), 0);
    push(&client, json!({ "clientCommands": ["cheby.runTest"] }));
    let refresh = client.wait_request("workspace/codeLens/refresh");
    assert!(refresh.params.is_null(), "{refresh:?}");
    assert_eq!(
        client.settings()["clientCommands"],
        json!(["cheby.runTest"])
    );
    assert_eq!(lens_refreshes(&client), 1);
    // The same list with an inlay key changed: no lens refresh.
    push(
        &client,
        json!({ "clientCommands": ["cheby.runTest"], "inlayHints": { "enable": false } }),
    );
    client.wait_request("workspace/inlayHint/refresh");
    client.settings();
    assert_eq!(lens_refreshes(&client), 1);
    push(
        &client,
        json!({
            "clientCommands": ["cheby.runTest", "cheby.runMain"],
            "inlayHints": { "enable": false },
        }),
    );
    client.wait_request("workspace/codeLens/refresh");
    client.settings();
    assert_eq!(lens_refreshes(&client), 2);
    client.stop();

    let (mut client, _) = Client::start(json!({ "capabilities": {} }), Vec::new());
    push(&client, json!({ "clientCommands": ["cheby.runTest"] }));
    assert_eq!(
        client.settings()["clientCommands"],
        json!(["cheby.runTest"])
    );
    assert_eq!(lens_refreshes(&client), 0);
    client.stop();
}

/// The `workspace/codeLens/refresh` requests among those `client` got.
fn lens_refreshes(client: &Client) -> usize {
    client
        .requests
        .iter()
        .filter(|request| request.method == "workspace/codeLens/refresh")
        .count()
}

/// The lens refreshes a client gets in a package of `main` and `b`,
/// counted after each of three edits of `b`: the first before any lens
/// was asked for, the second after a lens of `main` was served, and the
/// third with no lens asked for since the refresh the second sent.
/// `refresh` is the client's `refreshSupport`, and `enable` the setting
/// `lenses.enable`.
fn lens_refreshes_after_edits(name: &str, refresh: bool, enable: bool) -> Vec<usize> {
    let package = Temp::package(name, &[("src/main.cheby", MAIN), ("src/b.cheby", B)]);
    let main = package.at("src/main.cheby");
    let b = package.at("src/b.cheby");
    let params = package.params(&json!({
        "capabilities": { "workspace": { "codeLens": { "refreshSupport": refresh } } },
        "initializationOptions": {
            "analysis": { "debounceMs": 0 },
            "lenses": { "enable": enable },
        },
    }));
    let (mut client, _) = Client::start(params, Vec::new());
    open(&client, &main, MAIN, 1);
    open(&client, &b, B, 1);
    client.wait_publish(&main, |p| p["version"] == 1);
    client.wait_publish(&b, |p| p["version"] == 1);
    // The settings of `initialize` may refresh once, before any lens.
    client.settings();
    let base = lens_refreshes(&client);
    let edited = |version: i32| format!("{B}{}", "\n".repeat(usize::try_from(version).unwrap()));
    let edit = |client: &mut Client, version: i32| {
        change(client, &b, &edited(version), version);
        client.wait_publish(&b, |p| p["version"] == version);
        // Answered after every request the main loop sent for the run.
        client.settings();
        lens_refreshes(client).checked_sub(base).unwrap()
    };
    let mut counts = vec![edit(&mut client, 2)];
    let lenses = client.request(
        "textDocument/codeLens",
        json!({ "textDocument": { "uri": uri(&main) } }),
    );
    let expected = if enable { json!([]) } else { Value::Null };
    assert_eq!(lenses, Ok(expected));
    counts.push(edit(&mut client, 3));
    counts.push(edit(&mut client, 4));
    client.stop();
    counts
}

/// D-2149: after a new snapshot of a package whose lens was served since
/// the last refresh, a client that takes it is asked for its lenses again,
/// once; never before any lens was served, with `lenses.enable: false`,
/// or for a client without `refreshSupport`.
#[test]
fn new_snapshot_refreshes_lenses() {
    assert_eq!(
        lens_refreshes_after_edits("lens_refresh", true, true),
        [0, 1, 1]
    );
    assert_eq!(
        lens_refreshes_after_edits("lens_refresh_disabled", true, false),
        [0, 0, 0]
    );
    assert_eq!(
        lens_refreshes_after_edits("lens_refresh_unsupported", false, true),
        [0, 0, 0]
    );
}

/// D-2149: a new snapshot refreshes the lenses only when a lens of that
/// package was served. With a lens of the root package served, an edit in
/// `other/`, a package of its own by its nearer `cheby.toml`, sends no
/// refresh, and an edit in the root package then sends one.
#[test]
fn new_snapshot_refreshes_only_a_served_package() {
    const OTHER_MANIFEST: &str = "name = \"other\"\nversion = \"0.1.0\"\n";
    let package = Temp::package(
        "lens_refresh_two",
        &[
            ("src/main.cheby", MAIN),
            ("src/b.cheby", B),
            ("other/cheby.toml", OTHER_MANIFEST),
            ("other/src/main.cheby", MAIN),
        ],
    );
    let main = package.at("src/main.cheby");
    let b = package.at("src/b.cheby");
    let other = package.at("other/src/main.cheby");
    let params = package.params(&json!({
        "capabilities": { "workspace": { "codeLens": { "refreshSupport": true } } },
    }));
    let (mut client, _) = Client::start(params, Vec::new());
    open(&client, &main, MAIN, 1);
    open(&client, &b, B, 1);
    open(&client, &other, MAIN, 1);
    for path in [&main, &b, &other] {
        client.wait_publish(path, |p| p["version"] == 1);
    }
    client.settings();
    let base = lens_refreshes(&client);
    let lenses = client.request(
        "textDocument/codeLens",
        json!({ "textDocument": { "uri": uri(&main) } }),
    );
    assert_eq!(lenses, Ok(json!([])));
    let mut edit = |path: &Path, text: &str| {
        change(&client, path, &format!("{text}\n"), 2);
        client.wait_publish(path, |p| p["version"] == 2);
        // Answered after every request the main loop sent for the run.
        client.settings();
        lens_refreshes(&client).checked_sub(base).unwrap()
    };
    assert_eq!(edit(&other, MAIN), 0, "another package's snapshot");
    assert_eq!(edit(&b, B), 1, "the served package's snapshot");
    client.stop();
}

#[test]
fn closed_file_published_at_start() {
    let package = Temp::package(
        "closed",
        &[("src/main.cheby", MAIN), ("src/bad.cheby", BAD)],
    );
    let (mut client, _) = Client::start(package.params(&json!({})), Vec::new());
    // Nothing is open: the workspace folder's session publishes every
    // file of the package, with no version.
    let bad = client.wait_publish(&package.at("src/bad.cheby"), |_| true);
    assert!(has_error(&bad), "{bad}");
    assert!(bad.get("version").is_none_or(Value::is_null), "{bad}");
    let main = client.wait_publish(&package.at("src/main.cheby"), |_| true);
    assert!(!has_error(&main), "{main}");
    client.wait_publish(&package.at("cheby.toml"), |_| true);
    client.stop();
}

#[test]
fn deleted_file_gets_one_empty_publish() {
    let package = Temp::package(
        "deleted",
        &[("src/main.cheby", MAIN), ("src/bad.cheby", BAD)],
    );
    let main = package.at("src/main.cheby");
    let bad = package.at("src/bad.cheby");
    let (mut client, _) = Client::start(package.params(&json!({})), Vec::new());
    client.wait_publish(&bad, has_error);
    open(&client, &main, MAIN, 1);
    client.wait_publish(&main, |p| p["version"] == 1);

    std::fs::remove_file(&bad).unwrap();
    client.notify(
        "textDocument/didSave",
        json!({ "textDocument": { "uri": uri(&main) } }),
    );
    client.wait_publish(&bad, is_empty);
    // Later runs publish nothing more for it.
    change(&client, &main, MAIN_BAD, 2);
    client.wait_publish(&main, |p| p["version"] == 2);
    change(&client, &main, MAIN, 3);
    client.wait_publish(&main, |p| p["version"] == 3);
    let publishes = client.publishes(&bad);

    assert_eq!(
        publishes.iter().filter(|p| is_empty(p)).count(),
        1,
        "{publishes:?}"
    );
    assert!(is_empty(publishes.last().unwrap()), "{publishes:?}");
    client.stop();
}

#[test]
fn typing_republishes_with_new_version() {
    let package = Temp::package("typing", &[("src/main.cheby", MAIN), ("src/b.cheby", B)]);
    let main = package.at("src/main.cheby");
    let (mut client, _) = Client::start(package.params(&json!({})), Vec::new());
    open(&client, &main, MAIN_BAD, 1);
    let first = client.wait_publish(&main, |p| p["version"] == 1);
    assert!(has_error(&first), "{first}");
    change(&client, &main, MAIN, 2);
    let fixed = client.wait_publish(&main, |p| p["version"] == 2);
    assert!(is_empty(&fixed), "{fixed}");
    // The same list again, and the same text again: each version is still
    // published, which is what a client waits for.
    change(&client, &main, &format!("{MAIN}\n"), 3);
    assert!(is_empty(&client.wait_publish(&main, |p| p["version"] == 3)));
    change(&client, &main, MAIN, 4);
    assert!(is_empty(&client.wait_publish(&main, |p| p["version"] == 4)));
    // A broken text publishes its phase-A errors, and typing on in it
    // republishes with each version.
    change(&client, &main, "//! Root.\n\nfn main() {\n", 5);
    let broken = client.wait_publish(&main, |p| p["version"] == 5);
    assert!(has_error(&broken), "{broken}");
    change(&client, &main, "//! Root.\n\nfn main() {\n", 6);
    let again = client.wait_publish(&main, |p| p["version"] == 6);
    assert_eq!(codes(&again), codes(&broken));
    // While another file is broken, a new version of a text already
    // checked gives no new report, since the strict inputs did not change:
    // its list is published again with the new version.
    let b = package.at("src/b.cheby");
    change(&client, &main, MAIN, 7);
    assert!(is_empty(&client.wait_publish(&main, |p| p["version"] == 7)));
    open(&client, &b, "//! B.\n\npub fn g() -> Int {\n", 1);
    assert!(has_error(&client.wait_publish(&b, |p| p["version"] == 1)));
    let before = client.publishes(&main).len();
    change(&client, &main, MAIN, 8);
    let caught_up = client.wait_publish(&main, |p| p["version"] == 8);
    assert!(is_empty(&caught_up), "{caught_up}");
    assert_eq!(client.publishes(&main).len(), before + 1);
    client.stop();
}

#[test]
fn manifest_error_still_publishes_open_module() {
    let package = Temp::package("manifest", &[("src/main.cheby", MAIN)]);
    std::fs::write(package.at("cheby.toml"), "name = \"app\"\nversion = 1\n").unwrap();
    let main = package.at("src/main.cheby");
    let (mut client, _) = Client::start(package.params(&json!({})), Vec::new());
    // The run publishes only the manifest's errors, yet the open module
    // still gets a publish with its version (D-1373).
    open(&client, &main, MAIN, 1);
    let published = client.wait_publish(&main, |p| p["version"] == 1);
    assert!(is_empty(&published), "{published}");
    let manifest = client.wait_publish(&package.at("cheby.toml"), has_error);
    assert!(
        manifest.get("version").is_none_or(Value::is_null),
        "{manifest}"
    );
    client.stop();
}

#[test]
fn exit_without_shutdown_ends_with_one() {
    let (client, _) = Client::start(json!({ "capabilities": {} }), Vec::new());
    client.notify("exit", Value::Null);
    let mut client = client;
    let code = client.server.take().unwrap().join().unwrap().unwrap();
    assert_eq!(code, ExitCode::FAILURE);
}

#[test]
fn second_initialize_is_invalid_request() {
    let (mut client, _) = Client::start(json!({ "capabilities": {} }), Vec::new());
    let answer = client.request("initialize", json!({ "capabilities": {} }));
    assert_eq!(answer, Err(-32_600));
    client.stop();
}

/// A client with `experimental.chebyIdle` gets `cheby/idle` once the
/// package's first job is done, and `cheby/status` lists the package. In
/// process no child runs (`ServerOptions::child` is `None`), so idle
/// follows the analysis job alone (D-1415). The payload is `{ root,
/// generation }`: the package root as a URI, and the generation of its
/// newest snapshot, the one `cheby/status` names (D-1492).
#[test]
fn idle_follows_the_first_job_and_status_lists_the_package() {
    let package = Temp::package("idle", &[("src/main.cheby", MAIN)]);
    let params = package.params(&json!({
        "capabilities": { "experimental": { "chebyIdle": true } },
    }));
    let (mut client, _) = Client::start(params, Vec::new());
    let root = uri(&package.at(""));
    let root = root.as_str().unwrap().trim_end_matches('/').to_owned();
    let generation = loop {
        if let Message::Notification(note) = client.next()
            && note.method == "cheby/idle"
        {
            let mut keys: Vec<&String> = note.params.as_object().unwrap().keys().collect();
            keys.sort();
            assert_eq!(keys, ["generation", "root"], "{note:?}");
            assert_eq!(note.params["root"], root.as_str(), "{note:?}");
            break note.params["generation"].as_u64().unwrap();
        }
    };
    assert!(generation >= 1, "the first job made a snapshot");
    let status = client.request("cheby/status", Value::Null).unwrap();
    assert_eq!(status["packages"][0]["generation"], generation, "{status}");
    assert_eq!(status["idleNotification"], true, "{status}");
    let packages = status["packages"].as_array().unwrap();
    assert_eq!(packages.len(), 1, "{status}");
    assert_eq!(packages[0]["kind"], "package", "{status}");
    assert_eq!(packages[0]["run"], "idle", "{status}");
    let only = client
        .request("cheby/status", json!({ "root": root }))
        .unwrap();
    assert_eq!(only["packages"], status["packages"]);
    assert_eq!(client.request("cheby/status", json!(3)), Err(-32_602));
    client.stop();
}

/// D-1495: a change of `analysis.target` rebuilds the session, whose
/// snapshots number from 1 again, and the generation of `cheby/idle` and
/// `cheby/status` still grows.
#[test]
fn idle_generation_grows_across_a_target_change() {
    let package = Temp::package("idle_target", &[("src/main.cheby", MAIN)]);
    let params = package.params(&json!({
        "capabilities": { "experimental": { "chebyIdle": true } },
    }));
    let (mut client, _) = Client::start(params, Vec::new());
    let next_idle = |client: &mut Client| loop {
        if let Message::Notification(note) = client.next()
            && note.method == "cheby/idle"
        {
            break note.params["generation"].as_u64().unwrap();
        }
    };
    let before = next_idle(&mut client);
    assert!(before >= 1, "the first job made a snapshot");
    client.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": { "cheby": { "analysis": { "target": "js" } } } }),
    );
    let after = next_idle(&mut client);
    assert!(after > before, "{before} then {after}");
    let status = client.request("cheby/status", Value::Null).unwrap();
    assert_eq!(status["packages"][0]["generation"], after, "{status}");
    client.stop();
}

/// D-1374, D-1494: for a client with no watcher, a sweep that finds a
/// change on disk, here a new module, reruns the constants as a watched
/// change does.
#[test]
#[cfg(unix)]
fn a_swept_change_reruns_the_constants() {
    use std::os::unix::fs::PermissionsExt as _;

    const SOURCE: &str =
        "//! Root.\n\nconst limit: Int = 20\n\nfn main() {\n  assert limit > 0\n}\n";
    let package = Temp::package("swept_rerun", &[("src/main.cheby", SOURCE)]);
    let tools = Temp::package("swept_rerun_tools", &[]);
    let runs = tools.at("runs.txt");
    let exe = tools.at("fake-cheby");
    std::fs::write(
        &exe,
        format!("#!/bin/sh\necho run >> '{}'\n", runs.display()),
    )
    .unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let count = || std::fs::read_to_string(&runs).map_or(0, |text| text.lines().count());
    // No `didChangeWatchedFiles`: the server sweeps (D-1374).
    let params = package.params(&json!({
        "capabilities": { "experimental": { "chebyIdle": true } },
        // The fake counts every child, so only the constants' runs.
        "initializationOptions": { "ownership": { "enabled": false } },
    }));
    let (mut client, _) = Client::start_with(params, Vec::new(), Some(exe));
    open(&client, &package.at("src/main.cheby"), SOURCE, 1);
    let next_idle = |client: &mut Client| loop {
        if let Message::Notification(note) = client.next()
            && note.method == "cheby/idle"
        {
            break note.params["generation"].as_u64().unwrap();
        }
    };
    let mut first = next_idle(&mut client);
    while count() == 0 {
        first = next_idle(&mut client);
    }
    assert_eq!(count(), 1, "the first clean report's run");
    std::fs::write(package.at("src/other.cheby"), "//! Other.\n").unwrap();
    let mut after = next_idle(&mut client);
    while after <= first {
        after = next_idle(&mut client);
    }
    assert_eq!(count(), 2, "the sweep's change reran the constants");
    client.stop();
}

/// The generation of the only package, from `cheby/status`.
fn generation(client: &mut Client) -> u64 {
    let status = client.request("cheby/status", Value::Null).unwrap();
    status["packages"][0]["generation"].as_u64().unwrap_or(0)
}

/// G1 plan §3 B and E, D-1389, D-1669: a rename that finds a closed file
/// changed on disk is refused, and the `Effect::Sweep` that goes with the
/// refusal makes the package read the file again at once. The client has
/// a watcher, so the server neither sweeps every 2 s nor hears of the
/// change (D-1374): only the effect can start the run that the next try
/// reads, which then renames the uses the file has now.
#[test]
fn a_stale_rename_sweeps_the_package() {
    const MAIN_R: &str =
        "//! Root.\n\nimport app::util\n\nfn main() {\n  let _ = util::helper()\n}\n";
    const UTIL_R: &str = "//! Util.\n\npub fn helper() -> Int {\n  1\n}\n";
    const UTIL_NEW: &str = "//! Util.\n\npub fn helper() -> Int {\n  1\n}\n\n\
                            pub fn twice() -> Int {\n  helper() + helper()\n}\n";
    let package = Temp::package(
        "stale_sweep",
        &[("src/main.cheby", MAIN_R), ("src/util.cheby", UTIL_R)],
    );
    let main = package.at("src/main.cheby");
    let util = package.at("src/util.cheby");
    let params = package.params(&json!({
        "capabilities": {
            "workspace": {
                "didChangeWatchedFiles": { "dynamicRegistration": true },
                "workspaceEdit": { "documentChanges": true },
            },
            "experimental": { "chebyIdle": true },
        },
    }));
    let (mut client, _) = Client::start(params, Vec::new());
    open(&client, &main, MAIN_R, 1);
    client.wait_publish(&main, |p| p["version"] == 1);
    next_idle(&mut client);
    let before = generation(&mut client);
    std::fs::write(&util, UTIL_NEW).unwrap();
    let rename = json!({
        "textDocument": { "uri": uri(&main) },
        "position": { "line": 5, "character": 17 },
        "newName": "assist",
    });
    assert_eq!(
        client.request("textDocument/rename", rename.clone()),
        Ok(Value::Null),
        "a stale file is answered `null`, with a warning (D-1711)"
    );
    let deadline = Instant::now().checked_add(Duration::from_secs(60)).unwrap();
    while generation(&mut client) <= before {
        assert!(
            Instant::now() < deadline,
            "the refusal's sweep started no run"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let edit = client.request("textDocument/rename", rename).unwrap();
    let in_util: usize = edit["documentChanges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|change| change["textDocument"]["uri"] == uri(&util))
        .map(|change| change["edits"].as_array().unwrap().len())
        .sum();
    assert_eq!(in_util, 3, "the declaration and the two new uses: {edit}");
    client.stop();
}

/// D-1731, D-1711: a cross-file fix that `verify` finds stale, because a
/// closed file changed on disk, is answered with no `edit` and a warning,
/// and its `Effect::Sweep` makes the package read the file again at once,
/// as a stale rename's does, so the next resolve gets the edit. The fix is
/// a test resolver's (`code_action::TEST_RESOLVERS`): it documents
/// `helper` in `util.cheby`.
#[test]
fn a_stale_fix_sweeps_the_package() {
    use cheby_driver::analysis::{PlainEdit, TextRange, TextSize, exact_key};

    use crate::features::handlers::code_action::TEST_RESOLVERS;
    use crate::features::ide::Refusal;
    use crate::features::ide::actions::{ActionId, FixCx, Resolve};

    fn resolvers(_: &ActionId) -> Resolve {
        document_helper
    }
    #[expect(clippy::unnecessary_wraps, reason = "a resolver returns a `Result`")]
    fn document_helper(
        cx: &FixCx<'_>,
        _: TextRange,
        _: &ActionId,
    ) -> Result<Vec<PlainEdit>, Refusal> {
        let snapshot = &cx.analyzed.snapshot;
        let path = snapshot.root().join("src").join("util.cheby");
        let text = snapshot
            .source(snapshot.file_of(&path).unwrap())
            .unwrap()
            .text();
        let at = TextSize::try_from(text.find("pub fn helper").unwrap()).unwrap();
        Ok(vec![PlainEdit {
            path,
            range: TextRange::empty(at),
            replacement: "/// Helps.\n".to_owned(),
        }])
    }
    const MAIN_R: &str =
        "//! Root.\n\nimport app::util\n\nfn main() {\n  let _ = util::helper()\n}\n";
    const UTIL_R: &str = "//! Util.\n\npub fn helper() -> Int {\n  1\n}\n";
    const UTIL_NEW: &str = "//! Util.\n\n\npub fn helper() -> Int {\n  1\n}\n";
    TEST_RESOLVERS.set(resolvers).unwrap();
    let package = Temp::package(
        "stale_fix",
        &[("src/main.cheby", MAIN_R), ("src/util.cheby", UTIL_R)],
    );
    let main = package.at("src/main.cheby");
    let util = package.at("src/util.cheby");
    let params = package.params(&json!({
        "capabilities": {
            "workspace": {
                "didChangeWatchedFiles": { "dynamicRegistration": true },
                "workspaceEdit": { "documentChanges": true },
            },
            "textDocument": { "codeAction": {
                "codeActionLiteralSupport": { "codeActionKind": { "valueSet": ["quickfix"] } },
                "resolveSupport": { "properties": ["edit"] },
                "dataSupport": true,
            } },
            "experimental": { "chebyIdle": true },
        },
    }));
    let (mut client, _) = Client::start(params, Vec::new());
    open(&client, &main, MAIN_R, 1);
    client.wait_publish(&main, |p| p["version"] == 1);
    next_idle(&mut client);
    let before = generation(&mut client);
    std::fs::write(&util, UTIL_NEW).unwrap();
    let action = json!({
        "title": "Document helper",
        "kind": "quickfix",
        "data": {
            "uri": uri(&main),
            "hash": exact_key(MAIN_R).to_hex(),
            "range": [0, 0],
            "id": { "kind": "habit", "index": 0 },
        },
    });
    let shown = client.notifications.len();
    let answer = client
        .request("codeAction/resolve", action.clone())
        .unwrap();
    assert_eq!(
        answer, action,
        "a stale file is answered with no edit (D-1731)"
    );
    let warned = client.notifications[shown..].iter().any(|n| {
        n.method == "window/showMessage"
            && n.params["message"]
                .as_str()
                .is_some_and(|m| m.ends_with("util.cheby` changed on disk, try again"))
    });
    assert!(warned, "{:?}", &client.notifications[shown..]);
    let deadline = Instant::now().checked_add(Duration::from_secs(60)).unwrap();
    while generation(&mut client) <= before {
        assert!(
            Instant::now() < deadline,
            "the refusal's sweep started no run"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let resolved = client.request("codeAction/resolve", action).unwrap();
    let change = &resolved["edit"]["documentChanges"][0];
    assert_eq!(change["textDocument"]["uri"], uri(&util), "{resolved}");
    assert_eq!(
        change["edits"][0]["range"]["start"]["line"], 3,
        "the text on disk now: {resolved}"
    );
    client.stop();
}

/// D-1683, G1 plan §1.6: `codeAction/resolve` is a `Package` request, so
/// a resolve sent right after an edit of another open document of the
/// package waits for it, and its edit is against that document's new text
/// and version (T-3). The fix is a test resolver's: it documents `helper`
/// in `util.cheby`, which the edit moved down a line.
#[test]
fn a_resolve_reads_the_newest_other_document() {
    use cheby_driver::analysis::{PlainEdit, TextRange, TextSize, exact_key};

    use crate::features::handlers::code_action::TEST_RESOLVERS;
    use crate::features::ide::Refusal;
    use crate::features::ide::actions::{ActionId, FixCx, Resolve};

    fn resolvers(_: &ActionId) -> Resolve {
        document_helper
    }
    #[expect(clippy::unnecessary_wraps, reason = "a resolver returns a `Result`")]
    fn document_helper(
        cx: &FixCx<'_>,
        _: TextRange,
        _: &ActionId,
    ) -> Result<Vec<PlainEdit>, Refusal> {
        let snapshot = &cx.analyzed.snapshot;
        let path = snapshot.root().join("src").join("util.cheby");
        let text = snapshot
            .source(snapshot.file_of(&path).unwrap())
            .unwrap()
            .text();
        let at = TextSize::try_from(text.find("pub fn helper").unwrap()).unwrap();
        Ok(vec![PlainEdit {
            path,
            range: TextRange::empty(at),
            replacement: "/// Helps.\n".to_owned(),
        }])
    }
    const MAIN_R: &str =
        "//! Root.\n\nimport app::util\n\nfn main() {\n  let _ = util::helper()\n}\n";
    const UTIL_R: &str = "//! Util.\n\npub fn helper() -> Int {\n  1\n}\n";
    const UTIL_NEW: &str = "//! Util.\n\n\npub fn helper() -> Int {\n  1\n}\n";
    TEST_RESOLVERS.set(resolvers).unwrap();
    let package = Temp::package(
        "resolve_waits",
        &[("src/main.cheby", MAIN_R), ("src/util.cheby", UTIL_R)],
    );
    let main = package.at("src/main.cheby");
    let util = package.at("src/util.cheby");
    let params = package.params(&json!({
        "capabilities": {
            "workspace": { "workspaceEdit": { "documentChanges": true } },
            "textDocument": { "codeAction": {
                "codeActionLiteralSupport": { "codeActionKind": { "valueSet": ["quickfix"] } },
                "resolveSupport": { "properties": ["edit"] },
                "dataSupport": true,
            } },
            "experimental": { "chebyIdle": true },
        },
    }));
    let (mut client, _) = Client::start(params, Vec::new());
    open(&client, &main, MAIN_R, 1);
    open(&client, &util, UTIL_R, 1);
    client.wait_publish(&main, |p| p["version"] == 1);
    client.wait_publish(&util, |p| p["version"] == 1);
    next_idle(&mut client);
    let action = json!({
        "title": "Document helper",
        "kind": "quickfix",
        "data": {
            "uri": uri(&main),
            "hash": exact_key(MAIN_R).to_hex(),
            "range": [0, 0],
            "id": { "kind": "habit", "index": 0 },
        },
    });
    // The edit and the resolve come together, before any run of the edit.
    change(&client, &util, UTIL_NEW, 2);
    let resolved = client.request("codeAction/resolve", action).unwrap();
    let change = &resolved["edit"]["documentChanges"][0];
    assert_eq!(change["textDocument"]["uri"], uri(&util), "{resolved}");
    assert_eq!(change["textDocument"]["version"], 2, "{resolved}");
    assert_eq!(
        change["edits"][0]["range"]["start"]["line"], 3,
        "the edited text: {resolved}"
    );
    client.stop();
}

/// A client without `experimental.chebyIdle` never gets `cheby/idle`.
#[test]
fn no_idle_without_the_capability() {
    let package = Temp::package("no_idle", &[("src/main.cheby", MAIN)]);
    let (mut client, _) = Client::start(package.params(&json!({})), Vec::new());
    client.wait_publish(&package.at("src/main.cheby"), |_| true);
    // Answered after every notification sent before it.
    client.settings();
    assert!(
        client
            .notifications
            .iter()
            .all(|n| n.method != "cheby/idle"),
        "{:?}",
        client.notifications
    );
    client.stop();
}

/// The `workspace/inlayHint/refresh` requests among those `client` got.
fn refreshes(client: &Client) -> usize {
    client
        .requests
        .iter()
        .filter(|request| request.method == "workspace/inlayHint/refresh")
        .count()
}

/// Reads messages until a `cheby/idle`, answering the server's requests.
fn next_idle(client: &mut Client) {
    loop {
        if let Message::Notification(note) = client.next()
            && note.method == "cheby/idle"
        {
            return;
        }
    }
}

/// The refreshes a client with `refreshSupport` and the constant inlay
/// row `on` gets, counted after each step: the open, whose clean report
/// gives the canned run's values; an edit that makes the value stale; an
/// edit back to the text the run read, which makes it current again; and
/// an edit that makes it stale with a close right after it. Each edit is
/// counted twice: while the analysis thread is held, so only `didChange`
/// can have asked, and after its run, which must not ask again. The close
/// is counted while still held, so only `didClose` can have asked: the
/// closed file reads as the newest snapshot has it, the text the run read,
/// so the value is current again. `main` is the text the fixture's run
/// read.
fn constant_refreshes(on: bool, main: &str, edited: &str) -> Vec<usize> {
    let package = Temp::package(
        &format!("constant_refresh_{on}"),
        &[("src/main.cheby", main)],
    );
    let path = package.at("src/main.cheby");
    let params = package.params(&json!({
        "capabilities": {
            "workspace": { "inlayHint": { "refreshSupport": true } },
            "experimental": { "chebyIdle": true },
        },
        "initializationOptions": {
            "analysis": { "debounceMs": 0 },
            "inlayHints": { "constants": on },
        },
    }));
    let (mut client, _) = Client::start(params, Vec::new());
    // The settings of `initialize` may refresh once, before any value.
    client.settings();
    let base = refreshes(&client);
    open(&client, &path, main, 1);
    loop {
        next_idle(&mut client);
        let status = client.request("cheby/status", Value::Null).unwrap();
        let constants = &status["packages"][0]["children"]["constants"];
        if constants["values"] == 1 && constants["state"] == "idle" {
            break;
        }
    }
    client.settings();
    let since = |client: &Client| refreshes(client).checked_sub(base).unwrap();
    let mut counts = vec![since(&client)];
    let hold = |client: &mut Client, hold: bool| {
        let answer = client.request("cheby/testHold", json!({ "hold": hold }));
        assert_eq!(answer, Ok(Value::Null));
    };
    for (text, version) in [(edited, 2), (main, 3)] {
        hold(&mut client, true);
        change(&client, &path, text, version);
        client.settings();
        counts.push(since(&client));
        hold(&mut client, false);
        client.wait_publish(&path, |p| p["version"] == version);
        next_idle(&mut client);
        client.settings();
        counts.push(since(&client));
    }
    hold(&mut client, true);
    change(&client, &path, edited, 4);
    client.settings();
    counts.push(since(&client));
    client.notify(
        "textDocument/didClose",
        json!({ "textDocument": { "uri": uri(&path) } }),
    );
    client.settings();
    counts.push(since(&client));
    hold(&mut client, false);
    next_idle(&mut client);
    client.settings();
    counts.push(since(&client));
    client.stop();
    counts
}

/// D-1679, D-1510: with the constant inlay row on, the server asks the
/// client for its hints again once when a run's values arrive, once when
/// an edit makes the value stale, at the edit and not again after its
/// run, once when an edit makes it current again, and once when a close
/// does; with the row off, never. The canned run of
/// `CHEBY_LSP_CHILD_FIXTURE` stands in for the child, so this runs on
/// Windows too.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "the fixture is read only in a debug build (S-24)"
)]
fn constant_values_refresh_the_inlay_hints() {
    use cheby_driver::analysis::{Hash128, ModulePath, Symbol, SymbolNs, normalized_key};

    use crate::child::wire::{
        ConstantsSection, Envelope, FileHash, Front, Section, Sections, Status, SymbolData,
        WireHash, WireValue,
    };

    const MAIN: &str =
        "//! Root.\n\nconst limit: Int = 10 * 2\n\nfn main() {\n  assert limit > 0\n}\n";
    const EDITED: &str =
        "//! Root, edited.\n\nconst limit: Int = 10 * 2\n\nfn main() {\n  assert limit > 0\n}\n";
    let tools = Temp::package("constant_refresh_fixture", &[]);
    let fixture = tools.at("fixture.json");
    let document = Envelope {
        schema: crate::child::wire::SCHEMA,
        status: Status::Ok,
        manifest: Some(WireHash(Hash128([7; 16]))),
        files: vec![FileHash {
            path: "src/main.cheby".to_owned(),
            hash: WireHash(normalized_key(MAIN)),
        }],
        front: Some(Front::Clean),
        sections: Sections {
            constants: Some(Section::Ok(ConstantsSection {
                diagnostics: Vec::new(),
                values: vec![WireValue {
                    symbol: SymbolData::from(&Symbol::item(
                        ModulePath::root("app"),
                        SymbolNs::Value,
                        "limit",
                    )),
                    text: "20".to_owned(),
                    truncated: false,
                    modules: None,
                }],
            })),
            ownership: None,
        },
    };
    std::fs::write(&fixture, serde_json::to_string(&[document]).unwrap()).unwrap();
    // SAFETY: nextest runs each test in a process of its own (D-1553), and
    // no other thread of this one runs yet: the servers start below and
    // read the variable when they start.
    unsafe {
        std::env::set_var(super::child::FIXTURE_VAR, &fixture);
    }
    assert_eq!(
        constant_refreshes(true, MAIN, EDITED),
        [1, 2, 2, 3, 3, 4, 5, 5]
    );
    assert_eq!(constant_refreshes(false, MAIN, EDITED), [0; 8]);
}

/// Two ownership documents of `package`: one with no facts, and the one
/// the child gives.
fn with_and_without_facts(package: &Temp) -> [crate::child::wire::Envelope; 2] {
    let facts = crate::child::answer(crate::child::Args {
        schema: crate::child::wire::SCHEMA,
        root: package.at(""),
        target: None,
        want: "ownership".to_owned(),
        max_text: 0,
        mir: None,
    });
    let mut without = facts.clone();
    without.sections.ownership = Some(crate::child::wire::Section::Ok(
        crate::child::ownership::OwnershipSection { files: Vec::new() },
    ));
    [without, facts]
}

/// D-1422, D-2149, D-2378, D-2379, D-2380: facts that change refresh the
/// hints and the lenses once, here after `cheby.refreshOwnership`, an edit
/// that only moves a marked function refreshes no hints, and a client with
/// `experimental.chebyOwnershipStatus` hears of the job. The first canned
/// document has no facts, and the second is a real one, read in process, so
/// this runs on Windows too.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "the fixture is read only in a debug build (S-24)"
)]
fn memory_facts_refresh_the_marks_and_notify_their_status() {
    const MAIN: &str = "//! Root.\n\nfn pair(n: Int) -> (Int, Int) {\n  (n, n)\n}\n\nfn main() {\n  \
                        let _ = pair(1)\n}\n";
    let package = Temp::package("memory_refresh", &[("src/main.cheby", MAIN)]);
    let documents = with_and_without_facts(&package);
    let tools = Temp::package("memory_refresh_fixture", &[]);
    let fixture = tools.at("fixture.json");
    std::fs::write(&fixture, serde_json::to_string(&documents).unwrap()).unwrap();
    // SAFETY: nextest runs each test in a process of its own (D-1553), and
    // no other thread of this one runs yet: the server starts below and
    // reads the variable when it starts.
    unsafe {
        std::env::set_var(super::child::FIXTURE_VAR, &fixture);
    }
    let path = package.at("src/main.cheby");
    let params = package.params(&json!({
        "capabilities": {
            "workspace": {
                "inlayHint": { "refreshSupport": true },
                "codeLens": { "refreshSupport": true },
            },
            "experimental": { "chebyIdle": true, "chebyOwnershipStatus": true },
        },
        "initializationOptions": {
            "analysis": { "debounceMs": 0 },
            "ownership": { "lens": "all", "inlays": "all" },
        },
    }));
    let (mut client, _) = Client::start(params, Vec::new());
    let count = |client: &Client| {
        ["workspace/inlayHint/refresh", "workspace/codeLens/refresh"].map(|method| {
            client
                .requests
                .iter()
                .filter(|r| r.method == method)
                .count()
        })
    };
    let last = |client: &Client| {
        let mut notes = client.notifications.iter();
        let note = notes.rfind(|note| note.method == "cheby/ownershipStatus")?;
        Some((note.params["state"].clone(), note.params["last"].clone()))
    };
    open(&client, &path, MAIN, 1);
    while last(&client) != Some((json!("idle"), json!("ok: 0 functions, 0 marks"))) {
        next_idle(&mut client);
    }
    let document = json!({ "textDocument": { "uri": uri(&path) } });
    let lenses = |client: &mut Client| {
        let answer = client
            .request("textDocument/codeLens", document.clone())
            .unwrap();
        let lenses = answer.as_array().unwrap().iter();
        lenses
            .map(|lens| lens["command"]["title"].as_str().unwrap().to_owned())
            .filter(|title| title.starts_with("memory"))
            .collect::<Vec<_>>()
    };
    assert_eq!(lenses(&mut client), Vec::<String>::new());
    client.settings();
    let [hints_before, lenses_before] = count(&client);
    client
        .request(
            "workspace/executeCommand",
            json!({ "command": "cheby.refreshOwnership", "arguments": [uri(&path)] }),
        )
        .unwrap();
    while last(&client) != Some((json!("idle"), json!("ok: 2 functions, 0 marks"))) {
        next_idle(&mut client);
    }
    client.settings();
    assert_eq!(count(&client), [hints_before + 1, lenses_before + 1]);
    assert_eq!(lenses(&mut client), ["memory: 1 allocation"]);

    let moved = MAIN.replace("Root.", "Root.\n//! Edited.");
    change(&client, &path, &moved, 2);
    client.wait_publish(&path, |p| p["version"] == 2);
    next_idle(&mut client);
    client.settings();
    assert_eq!(count(&client)[0], hints_before + 1);
    let range = json!({
        "start": { "line": 0, "character": 0 },
        "end": { "line": 9, "character": 0 },
    });
    let answer = client
        .request(
            "textDocument/inlayHint",
            json!({ "textDocument": { "uri": uri(&path) }, "range": range }),
        )
        .unwrap();
    let hint = &answer[0];
    assert_eq!(hint["label"], " allocates", "{answer}");
    let end = json!({ "line": 4, "character": 8 });
    assert_eq!(hint["position"], end, "{answer}");
    // Turned off, the job has no state, which the client hears as idle.
    let off = json!({ "ownership": { "enabled": false } });
    client.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": { "cheby": off } }),
    );
    client.settings();
    assert_eq!(last(&client), Some((json!("idle"), Value::Null)));
    client.stop();
}
