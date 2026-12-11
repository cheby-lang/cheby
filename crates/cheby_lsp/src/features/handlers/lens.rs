//! `textDocument/codeLens` (X §7.2) over `ide::lenses`.
//!
//! Class `Doc`: a snapshot of the document's exact text (D-2149). There is
//! no `codeLens/resolve`: each lens is whole when listed, with its command
//! and no `data` (D-2149). A fact lens runs `cheby.noop`, with no
//! arguments. `lenses.enable` off answers `null`, as
//! `semanticTokens.enabled: false` does (D-1376); `lenses.interfaces` and
//! `lenses.provides` turn their providers off. A document the snapshot
//! has no module for answers `null` too.
//!
//! The main loop asks the client for its lenses again after each new
//! snapshot of a package whose lens it served, and after a change of
//! `lenses.*` (D-2149).

use std::path::Path;

use cheby_driver::analysis::{FileId, FileLocation, Snapshot};
use lsp_types::{CodeLens, CodeLensParams, Command};
use serde_json::Value;

use crate::features::handlers::explain::NOOP_COMMAND;
use crate::features::ide::lenses::{LensCommand, LensCx, lenses};
use crate::features::{Analyzed, HandlerOutput, RequestCx, RequestError, params};
use crate::text::lines::{Bom, LspLines};
use crate::text::uri::{normalize, uri_to_path};

/// `textDocument/codeLens`, class `Doc` (module doc).
///
/// # Errors
///
/// `InvalidParams` when the parameters do not have the method's shape, and
/// `Cancelled`.
pub(crate) fn code_lens(
    cx: &RequestCx<'_>,
    analyzed: &Analyzed,
    params_value: Value,
) -> Result<HandlerOutput, RequestError> {
    let p: CodeLensParams = params(params_value)?;
    let settings = &cx.settings.lenses;
    if !settings.enable {
        return Ok(HandlerOutput::value(Value::Null));
    }
    cx.cancel.check()?;
    let snapshot: &Snapshot = &analyzed.snapshot;
    let Some(path) = uri_to_path(&p.text_document.uri).map(|path| normalize(&path)) else {
        return Ok(HandlerOutput::value(Value::Null));
    };
    let Some(file) = file_of(snapshot, &path) else {
        return Ok(HandlerOutput::value(Value::Null));
    };
    let (Some(view), Some(source)) = (snapshot.module_at(file), snapshot.source(file)) else {
        return Ok(HandlerOutput::value(Value::Null));
    };
    let text = source.text();
    // The client's own text counts a BOM, disk text hides it (D-1368).
    let bom = if snapshot.version_of(&path).is_some() {
        Bom::Counted
    } else {
        Bom::Hidden
    };
    let lines = LspLines::new(text, bom);
    let lcx = LensCx {
        analyzed,
        view,
        interfaces: settings.interfaces,
        provides: settings.provides,
    };
    let answer: Vec<CodeLens> = lenses(&lcx)
        .into_iter()
        .map(|lens| CodeLens {
            range: lines.range(text, lens.range, cx.encoding),
            command: Some(match lens.command {
                LensCommand::Noop => Command {
                    title: lens.title,
                    command: NOOP_COMMAND.to_owned(),
                    arguments: None,
                },
            }),
            data: None,
        })
        .collect();
    cx.cancel.check()?;
    serde_json::to_value(answer)
        .map(HandlerOutput::value)
        .map_err(|e| RequestError::Failed(e.to_string()))
}

/// The file at `path`: a file of the package, a std source opened from
/// its materialized directory, whose display path ends it (A §6.3), or a
/// path dependency's file (D-1874), as `inlayHint` finds it.
fn file_of(snapshot: &Snapshot, path: &Path) -> Option<FileId> {
    snapshot.file_of(path).or_else(|| {
        snapshot
            .sources()
            .files()
            .find_map(|(file, _)| match snapshot.location(file)? {
                FileLocation::Std(display) => path.ends_with(display).then_some(file),
                FileLocation::Dependency(dependency) => (dependency == path).then_some(file),
                FileLocation::Package(_) | FileLocation::Synthetic => None,
            })
    })
}
