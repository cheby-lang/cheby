//! The dispatch table: each method the server serves, once (A §3.3).
//!
//! A request is answered on the main loop when it changes the loop's own
//! state, as `shutdown` does, and is otherwise a query: a
//! [`Route`] whose [`Class`] says what its handler reads and so when it
//! can run (D-1367). An unknown request is answered `MethodNotFound`, and
//! an unknown notification is dropped, as the protocol asks.
//!
//! `caps` advertises exactly the queries listed here (plan §1.10).

use lsp_server::ResponseError;
use serde_json::Value;

use super::Server;
use crate::features::handlers::nav::NavEnv;
use crate::features::handlers::workspace_symbol::StdSymbols;
use crate::features::handlers::{
    code_action, completion, explain, file_ops, folding, format, hierarchy, hover, implementation,
    inlay, lens, links, memory, nav, rename, selection, signature, symbols, tokens,
    workspace_symbol,
};
use crate::features::ide::completion::StdAccess;
use crate::features::ide::hover::StdDocs;
use crate::features::{Class, RequestCx, RequestError, Route};

/// A notification's handler.
pub(super) type NotificationHandler = fn(&mut Server, Value);

/// A request answered on the main loop.
pub(super) type RequestHandler = fn(&mut Server, Value) -> Result<Value, ResponseError>;

/// The notifications the server reads. `exit` and `$/cancelRequest` are
/// the loop's own.
const NOTIFICATIONS: &[(&str, NotificationHandler)] = &[
    ("initialized", Server::on_initialized),
    ("textDocument/didOpen", Server::did_open),
    ("textDocument/didChange", Server::did_change),
    ("textDocument/didClose", Server::did_close),
    ("textDocument/didSave", Server::did_save),
    (
        "workspace/didChangeConfiguration",
        Server::on_did_change_configuration,
    ),
    (
        "workspace/didChangeWatchedFiles",
        Server::did_change_watched_files,
    ),
    (
        "workspace/didChangeWorkspaceFolders",
        Server::did_change_workspace_folders,
    ),
];

/// The requests the server answers on the main loop. The handshake
/// answers the first `initialize`, so this one is a second.
const REQUESTS: &[(&str, RequestHandler)] = &[
    ("initialize", Server::on_initialize_again),
    ("shutdown", Server::on_shutdown),
    ("cheby/status", Server::on_status),
];

/// The answer when a query has nothing to read, such as a document that is
/// not open.
#[expect(
    clippy::unnecessary_wraps,
    reason = "a route's fallback may be an error (D-1732)"
)]
const fn null() -> Result<Value, RequestError> {
    Ok(Value::Null)
}

/// What navigation reads besides its snapshot.
fn nav_env<'a>(cx: &RequestCx<'a>) -> NavEnv<'a> {
    NavEnv {
        links: cx.caps.links,
        std_dir: cx.std.dir(),
    }
}

/// The requests served on the query pool, by class (A §3.3, plan §1.10).
/// The text requests read only the document's live text, so they never
/// wait. A request that may answer with a place in another open document
/// is `Package`, so that place is where the client sees it; `declaration`
/// is `Doc`, as plan §1.10 has it. `completionItem/resolve` names no
/// document, only the item's `data`, so it is `Workspace`.
/// `prepareRename` reads only its document and edits nothing, so a
/// read-only document runs it and hears why (D-1673); `rename` and
/// `willRenameFiles` edit the package's files, so they are `Package`, the
/// latter routed by its first file's old URI (D-1675). `codeAction` reads
/// a snapshot of its document (D-1682). `codeAction/resolve` may edit
/// another open document, so it is `Package`, routed by the URI in the
/// action's `data`, and its fallback is an error, since its result must be
/// a `CodeAction` (D-1683, D-1732, D-1733). `workspace/executeCommand` and
/// `cheby/explain` name no document, so they are `Workspace` (D-1683).
/// `implementation` is `Package`, as `definition` is, and `codeLens` is
/// `Doc`, with no `codeLens/resolve` route (D-2149). The views of the
/// memory facts name a document, so they are `Doc` (D-1378).
const QUERIES: &[Route] = &[
    Route {
        method: "textDocument/documentSymbol",
        class: Class::Text(|cx, doc, params| {
            symbols::document_symbol(cx, doc, params, cx.caps.symbols)
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/foldingRange",
        class: Class::Text(|cx, doc, params| {
            folding::folding_range(cx, doc, params, &cx.caps.folding)
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/selectionRange",
        class: Class::Text(selection::selection_range),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/formatting",
        class: Class::Text(format::formatting),
        fallback: null,
        edits: true,
    },
    Route {
        method: "textDocument/rangeFormatting",
        class: Class::Text(format::range_formatting),
        fallback: null,
        edits: true,
    },
    Route {
        method: "textDocument/codeAction",
        class: Class::Doc(code_action::code_action),
        fallback: null,
        edits: true,
    },
    Route {
        method: "codeAction/resolve",
        class: Class::Package(code_action::resolve),
        fallback: code_action::no_analysis,
        edits: true,
    },
    Route {
        method: "workspace/executeCommand",
        class: Class::Workspace(explain::execute_command),
        fallback: null,
        edits: false,
    },
    Route {
        method: "cheby/explain",
        class: Class::Workspace(explain::explain),
        fallback: null,
        edits: false,
    },
    Route {
        method: "cheby/viewOwnership",
        class: Class::Doc(memory::view_ownership),
        fallback: null,
        edits: false,
    },
    Route {
        method: "cheby/viewMir",
        class: Class::Doc(memory::view_mir),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/hover",
        class: Class::Doc(|cx, analyzed, params| {
            hover::hover(
                cx,
                analyzed,
                params,
                cx.caps.hover,
                StdDocs::Service(cx.std),
            )
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/completion",
        class: Class::Doc(|cx, analyzed, params| {
            completion::completion(
                cx,
                analyzed,
                params,
                cx.caps.completion,
                StdAccess::Service(cx.std),
            )
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "completionItem/resolve",
        class: Class::Workspace(|cx, packages, params| {
            completion::resolve(
                cx,
                packages,
                params,
                cx.caps.completion,
                StdAccess::Service(cx.std),
            )
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/signatureHelp",
        class: Class::Doc(|cx, analyzed, params| {
            signature::signature_help(
                cx,
                analyzed,
                params,
                cx.caps.signature,
                StdDocs::Service(cx.std),
            )
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/inlayHint",
        class: Class::Doc(inlay::inlay_hint),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/definition",
        class: Class::Package(|cx, analyzed, params| {
            nav::definition(cx, analyzed, params, &nav_env(cx))
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/declaration",
        class: Class::Doc(|cx, analyzed, params| {
            nav::declaration(cx, analyzed, params, &nav_env(cx))
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/typeDefinition",
        class: Class::Package(|cx, analyzed, params| {
            nav::type_definition(cx, analyzed, params, &nav_env(cx))
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/implementation",
        class: Class::Package(|cx, analyzed, params| {
            implementation::implementation(cx, analyzed, params, &nav_env(cx))
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/codeLens",
        class: Class::Doc(lens::code_lens),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/references",
        class: Class::Package(|cx, analyzed, params| {
            nav::references(cx, analyzed, params, &nav_env(cx))
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/documentHighlight",
        class: Class::Doc(|cx, analyzed, params| {
            nav::document_highlight(cx, analyzed, params, &nav_env(cx))
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/prepareCallHierarchy",
        class: Class::Package(|cx, analyzed, params| {
            hierarchy::prepare(cx, analyzed, params, cx.std.dir())
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "callHierarchy/incomingCalls",
        class: Class::Package(|cx, analyzed, params| {
            hierarchy::incoming_calls(cx, analyzed, params, cx.std.dir())
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "callHierarchy/outgoingCalls",
        class: Class::Package(|cx, analyzed, params| {
            hierarchy::outgoing_calls(cx, analyzed, params, cx.std.dir())
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/documentLink",
        class: Class::Doc(|cx, analyzed, params| {
            links::document_link(cx, analyzed, params, cx.std.dir())
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "workspace/symbol",
        class: Class::Workspace(|cx, packages, params| {
            let std = cx
                .std
                .index()
                .zip(cx.std.dir())
                .map(|(index, dir)| StdSymbols { index, dir });
            workspace_symbol::workspace_symbol(cx, packages, params, std)
        }),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/semanticTokens/full",
        class: Class::Doc(tokens::full),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/semanticTokens/range",
        class: Class::Doc(tokens::range),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/prepareRename",
        class: Class::Doc(rename::prepare_rename),
        fallback: null,
        edits: false,
    },
    Route {
        method: "textDocument/rename",
        class: Class::Package(rename::rename),
        fallback: null,
        edits: true,
    },
    Route {
        method: "workspace/willRenameFiles",
        class: Class::Package(file_ops::will_rename_files),
        fallback: null,
        edits: true,
    },
];

/// The handler of the notification `method`.
pub(super) fn notification(method: &str) -> Option<NotificationHandler> {
    NOTIFICATIONS
        .iter()
        .find(|(name, _)| *name == method)
        .map(|&(_, handler)| handler)
}

/// The handler of the main-loop request `method`.
pub(super) fn request(method: &str) -> Option<RequestHandler> {
    REQUESTS
        .iter()
        .find(|(name, _)| *name == method)
        .map(|&(_, handler)| handler)
        .or_else(|| test_request(method))
}

/// The route of the query `method`.
pub(super) fn query(method: &str) -> Option<&'static Route> {
    QUERIES
        .iter()
        .find(|route| route.method == method)
        .or_else(|| test_query(method))
}

/// The methods of [`QUERIES`], for `caps`' tests.
#[cfg(test)]
pub(super) fn query_methods() -> impl Iterator<Item = &'static str> {
    QUERIES.iter().map(|route| route.method)
}

/// Requests that only tests send: `cheby/testSettings` answers the
/// settings in force.
#[cfg(test)]
fn test_request(method: &str) -> Option<RequestHandler> {
    let handler: RequestHandler = Server::test_settings;
    (method == "cheby/testSettings").then_some(handler)
}

/// No test requests outside tests.
#[cfg(not(test))]
#[expect(
    clippy::cfg_not_test,
    reason = "the build without tests has no test hooks"
)]
const fn test_request(_method: &str) -> Option<RequestHandler> {
    None
}

/// Queries that only tests send, one per class (`features::testing`).
#[cfg(test)]
fn test_query(method: &str) -> Option<&'static Route> {
    crate::features::test_route(method)
}

/// No test queries outside tests.
#[cfg(not(test))]
#[expect(
    clippy::cfg_not_test,
    reason = "the build without tests has no test hooks"
)]
const fn test_query(_method: &str) -> Option<&'static Route> {
    None
}

#[cfg(test)]
impl Server {
    /// `cheby/testSettings`.
    fn test_settings(&mut self, _params: Value) -> Result<Value, ResponseError> {
        serde_json::to_value(&*self.settings).map_err(|e| ResponseError {
            code: super::codes::INTERNAL_ERROR,
            message: e.to_string(),
            data: None,
        })
    }
}
