//! `--minify` (D-2257): the bundle through the minifier of the JS parser.

use oxc_allocator::Allocator;
use oxc_codegen::{Codegen, CodegenOptions, CommentOptions, LegalComment};
use oxc_minifier::{Minifier, MinifierOptions};
use oxc_parser::Parser;
use oxc_sourcemap::OwnedSourceMap;
use oxc_span::SourceType;

use super::Bundle;

/// Shortens `bundle`, or returns the parser's message when its text is not
/// JavaScript, which is an error of `cheby`.
///
/// Comments go, but for those with a licence, which move to the end of the
/// file: `/*! … */`, `@license` and `@preserve`.
pub(super) fn minify(bundle: Bundle) -> Result<Bundle, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &bundle.text, SourceType::mjs()).parse();
    if let Some(error) = parsed.diagnostics.errors().next() {
        return Err(error.message.to_string());
    }
    let mut program = parsed.program;
    let names = Minifier::new(MinifierOptions::default()).minify(&allocator, &mut program);
    let printed = Codegen::new()
        .with_options(CodegenOptions {
            minify: true,
            comments: CommentOptions {
                legal: LegalComment::Eof,
                ..CommentOptions::disabled()
            },
            // The name is not used: composing replaces it.
            source_map_path: bundle.map.is_some().then(|| "bundle.mjs".into()),
            ..CodegenOptions::default()
        })
        .with_scoping(names.scoping)
        .with_private_member_mappings(names.class_private_mappings)
        .build(&program);
    let mut text = printed.code;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let map: Option<OwnedSourceMap> = match (printed.map, bundle.map) {
        (Some(map), Some(input)) => Some(map.compose(input.into()).into_owned_sourcemap()),
        (_, _) => None,
    };
    Ok(Bundle { text, map })
}
