//! The views of the memory facts and the commands that open them (D-1378):
//! `cheby/viewOwnership`, `cheby/viewMir`, `cheby.showOwnership`,
//! `cheby.showOwnershipReport` and `cheby.refreshOwnership`, over
//! `ide::memory`.
//!
//! The two requests are `Doc` requests. Their parameters are
//! `{ "textDocument", "position"? }`: the function at the position, or every
//! function of the document without one. The answer is the text, as a
//! string, or `null` where there is no fact, such as for a function that
//! changed since the last save (D-1422, D-2379).
//!
//! The commands take a document's URI as their first argument:
//!
//! - `cheby.showOwnership` `[uri, name?]`, a memory lens's, opens the text
//!   of `cheby/viewOwnership` for the function `name`, or for the whole
//!   document.
//! - `cheby.showOwnershipReport` `[uri?]` opens that of every module of the
//!   document's package, or of every package without one.
//! - `cheby.refreshOwnership` `[uri?]` reads the facts again now.
//!
//! A text opens as Explain's does (D-1693): written to a file outside the
//! package, which the client is asked to show. The file is replaced at
//! each use. A client without `window/showDocument` gets the text's start
//! in a `window/showMessage`.

use std::path::{Path, PathBuf};

use cheby_driver::analysis::{ModuleView, Snapshot, TextSize, cut_text, normalized_key};
use lsp_types::{MessageType, Position, TextDocumentIdentifier, Uri};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::features::ide::hover::source;
use crate::features::ide::memory::{self, MarkedItem, Marks, marks};
use crate::features::stdlib::StdService;
use crate::features::{Analyzed, HandlerOutput, RequestCx, RequestError, params};
use crate::server::Effect;
use crate::text::lines::LspLines;
use crate::text::uri::{normalize, path_to_uri, uri_to_path};

/// The command of a memory lens: opens a function's facts (D-1378).
pub(crate) const SHOW_COMMAND: &str = "cheby.showOwnership";

/// Opens a package's facts (D-1378).
pub(crate) const REPORT_COMMAND: &str = "cheby.showOwnershipReport";

/// Reads the facts again (D-1378).
pub(crate) const REFRESH_COMMAND: &str = "cheby.refreshOwnership";

/// The most characters of a view that a `window/showMessage` shows.
const MESSAGE_CHARS: usize = 1000;

/// The parameters of the two view requests.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ViewParams {
    text_document: TextDocumentIdentifier,
    position: Option<Position>,
}

/// `cheby/viewOwnership`, class `Doc` (module docs).
///
/// # Errors
///
/// `InvalidParams` when the parameters do not have the method's shape.
pub(crate) fn view_ownership(
    cx: &RequestCx<'_>,
    analyzed: &Analyzed,
    params_value: Value,
) -> Result<HandlerOutput, RequestError> {
    answer(cx, analyzed, params_value, |doc, only| {
        memory::view(&doc.marks, &doc.module, doc.text, only)
    })
}

/// `cheby/viewMir`, class `Doc` (module docs).
///
/// # Errors
///
/// `InvalidParams` when the parameters do not have the method's shape.
pub(crate) fn view_mir(
    cx: &RequestCx<'_>,
    analyzed: &Analyzed,
    params_value: Value,
) -> Result<HandlerOutput, RequestError> {
    answer(cx, analyzed, params_value, |doc, only| {
        memory::mir(&doc.marks, only)
    })
}

/// A document with its marks.
struct Doc<'a> {
    marks: Marks<'a>,
    module: String,
    text: &'a str,
}

impl<'a> Doc<'a> {
    /// The document `view` of `snapshot`, if its package has facts.
    fn of(cx: &'a RequestCx<'_>, snapshot: &'a Snapshot, view: ModuleView<'a>) -> Option<Self> {
        let facts = cx.memory.get(snapshot.root())?;
        Some(Self {
            marks: marks(snapshot, view, facts)?,
            module: view.path()?.to_string(),
            text: snapshot.source(view.file()?)?.text(),
        })
    }
}

/// The answer of a view request: what `text` gives for the functions asked
/// for.
fn answer(
    cx: &RequestCx<'_>,
    analyzed: &Analyzed,
    params_value: Value,
    text: impl Fn(&Doc<'_>, &dyn Fn(&MarkedItem<'_>) -> bool) -> Option<String>,
) -> Result<HandlerOutput, RequestError> {
    let p: ViewParams = params(params_value)?;
    let snapshot: &Snapshot = &analyzed.snapshot;
    let shown = uri_to_path(&p.text_document.uri)
        .map(|path| normalize(&path))
        .and_then(|path| {
            let view = snapshot.module_at(snapshot.file_of(&path)?)?;
            let doc = Doc::of(cx, snapshot, view)?;
            let at: Option<TextSize> = match p.position {
                Some(position) => {
                    let source = source(snapshot, &path)?;
                    let lines = LspLines::new(source.text, source.bom);
                    Some(lines.offset(source.text, position, cx.encoding))
                }
                None => None,
            };
            text(&doc, &|item| {
                at.is_none_or(|at| item.range.start() <= at && at <= item.range.end())
            })
        });
    Ok(HandlerOutput::value(json!(shown)))
}

/// The three commands of this module, or `None` for another command.
pub(crate) fn execute(
    cx: &RequestCx<'_>,
    packages: &[&Analyzed],
    command: &str,
    arguments: &[Value],
) -> Option<Result<HandlerOutput, RequestError>> {
    let run = match command {
        SHOW_COMMAND => show,
        REPORT_COMMAND => report,
        REFRESH_COMMAND => refresh,
        _ => return None,
    };
    Some(run(cx, packages, arguments).map(|effects| HandlerOutput {
        value: Value::Null,
        effects,
    }))
}

/// The file that the first argument of `command` names, if there is one.
///
/// # Errors
///
/// `InvalidParams` for an argument that is no `file` URI.
fn document(command: &str, arguments: &[Value]) -> Result<Option<PathBuf>, RequestError> {
    let invalid = || {
        RequestError::InvalidParams(format!(
            "`{command}`: the first argument is not a `file` URI"
        ))
    };
    match arguments.first() {
        None | Some(Value::Null) => Ok(None),
        Some(argument) => argument
            .as_str()
            .and_then(|text| text.parse::<Uri>().ok())
            .and_then(|uri| uri_to_path(&uri))
            .map(|path| Some(normalize(&path)))
            .ok_or_else(invalid),
    }
}

/// `cheby.showOwnership`.
fn show(
    cx: &RequestCx<'_>,
    packages: &[&Analyzed],
    arguments: &[Value],
) -> Result<Vec<Effect>, RequestError> {
    let Some(path) = document(SHOW_COMMAND, arguments)? else {
        return Err(RequestError::InvalidParams(format!(
            "`{SHOW_COMMAND}`: no document"
        )));
    };
    let name = arguments.get(1).and_then(Value::as_str);
    let found = packages.iter().find_map(|analyzed| {
        let snapshot: &Snapshot = &analyzed.snapshot;
        let view = snapshot.module_at(snapshot.file_of(&path)?)?;
        let doc = Doc::of(cx, snapshot, view)?;
        let text = memory::view(&doc.marks, &doc.module, doc.text, |item| {
            name.is_none_or(|name| item.facts.name == name)
        })?;
        let file = match name {
            Some(name) => format!("{}::{name}", doc.module),
            None => doc.module,
        };
        Some((snapshot.root().to_path_buf(), file, text))
    });
    Ok(vec![match found {
        Some((root, file, text)) => opened(cx, &root, &file, &text),
        None => nothing(),
    }])
}

/// `cheby.showOwnershipReport`.
fn report(
    cx: &RequestCx<'_>,
    packages: &[&Analyzed],
    arguments: &[Value],
) -> Result<Vec<Effect>, RequestError> {
    let path = document(REPORT_COMMAND, arguments)?;
    let mut effects = Vec::new();
    for analyzed in packages {
        let snapshot: &Snapshot = &analyzed.snapshot;
        if path
            .as_ref()
            .is_some_and(|path| snapshot.file_of(path).is_none())
        {
            continue;
        }
        let mut modules: Vec<(String, String)> = snapshot
            .own_modules()
            .filter_map(|view| {
                let doc = Doc::of(cx, snapshot, view)?;
                let text = memory::view(&doc.marks, &doc.module, doc.text, |_| true)?;
                Some((doc.module, text))
            })
            .collect();
        modules.sort();
        if modules.is_empty() {
            continue;
        }
        let text: Vec<String> = modules.into_iter().map(|(_, text)| text).collect();
        effects.push(opened(cx, snapshot.root(), "report", &text.join("\n")));
    }
    if effects.is_empty() {
        effects.push(nothing());
    }
    Ok(effects)
}

/// `cheby.refreshOwnership`. The main loop makes the run due.
fn refresh(
    _cx: &RequestCx<'_>,
    _packages: &[&Analyzed],
    arguments: &[Value],
) -> Result<Vec<Effect>, RequestError> {
    Ok(vec![Effect::RefreshOwnership {
        path: document(REFRESH_COMMAND, arguments)?,
    }])
}

/// What a command with nothing to open shows.
fn nothing() -> Effect {
    Effect::show(
        MessageType::INFO,
        "cheby: there are no memory facts for this text. They are read when a package with no \
         errors is saved.",
    )
}

/// Asks the client to open `text`, the view `name` of the package at
/// `root`, or shows its start (module docs).
fn opened(cx: &RequestCx<'_>, root: &Path, name: &str, text: &str) -> Effect {
    let uri = cx
        .caps
        .show_document
        .then(|| written(cx.std, root, name, text))
        .flatten()
        .and_then(|path| path_to_uri(&path).ok());
    match uri {
        Some(uri) => Effect::Request {
            method: "window/showDocument",
            params: json!({ "uri": uri.as_str(), "takeFocus": true }),
        },
        None => Effect::show(
            MessageType::INFO,
            cut_text(text.to_owned(), MESSAGE_CHARS).0,
        ),
    }
}

/// The file that now holds `text`: `<name>.md`, with `.` for `::`, in a
/// directory of the package at `root` beside Explain's texts, else in the
/// temporary directory. `None` when neither can be written, or the server
/// has no std.
fn written(std: &StdService, root: &Path, name: &str, text: &str) -> Option<PathBuf> {
    let base = std.explain_dir()?;
    let package = normalized_key(&root.to_string_lossy()).to_hex();
    let fallback = std::env::temp_dir().join("cheby-memory");
    [base.join("memory"), fallback].into_iter().find_map(|dir| {
        let dir = dir.join(&package);
        let path = dir.join(format!("{}.md", name.replace("::", ".")));
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&path, text).ok()?;
        Some(path)
    })
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
