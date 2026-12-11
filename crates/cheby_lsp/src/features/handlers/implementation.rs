//! `textDocument/implementation` (X §2.5) over `ide::implementation`.
//!
//! Class `Package`, as `definition` is, since a target may lie in another
//! open document (D-2149). The answer is `LocationLink`s when the client
//! has `textDocument.implementation.linkSupport`, else `Location`s, as
//! `nav::definition` converts them: one target is one `Location`. A
//! cursor that names nothing to list is `null` (X §1.4), and an empty
//! interface `[]` (D-166).

use lsp_types::request::GotoImplementationParams;
use lsp_types::{Location, LocationLink, Range, Uri};
use serde_json::Value;

use crate::features::handlers::doc::{Places, RequestDoc};
use crate::features::handlers::nav::NavEnv;
use crate::features::ide::implementation as ide;
use crate::features::{Analyzed, HandlerOutput, RequestCx, RequestError, params};

/// `textDocument/implementation`, class `Package` (module doc).
///
/// # Errors
///
/// `InvalidParams` when the parameters do not have the method's shape, and
/// `Cancelled`.
pub(crate) fn implementation(
    cx: &RequestCx<'_>,
    analyzed: &Analyzed,
    params_value: Value,
    env: &NavEnv<'_>,
) -> Result<HandlerOutput, RequestError> {
    let p: GotoImplementationParams = params(params_value)?;
    let pos = &p.text_document_position_params;
    let snapshot = &*analyzed.snapshot;
    let Some(doc) = RequestDoc::of(snapshot, pos, env.std_dir) else {
        return Ok(HandlerOutput::value(Value::Null));
    };
    cx.cancel.check()?;
    let offset = doc.offset(pos.position, cx.encoding);
    let Some(found) = ide::implementation(analyzed, doc.view, offset, cx.cancel)? else {
        return Ok(HandlerOutput::value(Value::Null));
    };
    if found.targets.is_empty() {
        return to_value(&Vec::<Location>::new()).map(HandlerOutput::value);
    }
    cx.cancel.check()?;
    let mut places = Places::new(snapshot, &doc, env.std_dir, cx.encoding);
    let converted: Vec<(Uri, Range, Range)> = found
        .targets
        .iter()
        .filter_map(|target| places.target(target))
        .collect();
    let value = match converted.as_slice() {
        [] => Value::Null,
        _ if env.links.implementation => {
            // The text that names what is listed, as definition's links
            // carry it.
            let origin = Some(doc.range(found.origin, cx.encoding));
            to_value(
                &converted
                    .into_iter()
                    .map(|(uri, name, full)| LocationLink {
                        origin_selection_range: origin,
                        target_uri: uri,
                        target_range: full,
                        target_selection_range: name,
                    })
                    .collect::<Vec<_>>(),
            )?
        }
        [(uri, name, _)] => to_value(&Location::new(uri.clone(), *name))?,
        _ => to_value(
            &converted
                .into_iter()
                .map(|(uri, name, _)| Location::new(uri, name))
                .collect::<Vec<_>>(),
        )?,
    };
    Ok(HandlerOutput::value(value))
}

/// `value` as JSON.
fn to_value<T: serde::Serialize>(value: &T) -> Result<Value, RequestError> {
    serde_json::to_value(value).map_err(|e| RequestError::Failed(e.to_string()))
}
