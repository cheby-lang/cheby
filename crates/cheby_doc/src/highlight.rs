//! Cheby code as HTML, coloured by the compiler's own lexer (§13.10).

use std::fmt::Write as _;

use cheby_diag::FileId;
use cheby_syntax::SyntaxKind;
use cheby_syntax::lexer::{Lexed, lex};

use crate::html::escape;

/// `code` as HTML for a `<code>` element. `link` gives the address of the type or
/// interface that a capitalized name refers to, with the module name
/// written before it, if any.
pub(crate) fn highlight(code: &str, link: &dyn Fn(Option<&str>, &str) -> Option<String>) -> String {
    let lexed = lex(FileId::new(0), code);
    let mut out = String::with_capacity(code.len().saturating_mul(2));
    for at in 0..lexed.len() {
        let text = lexed.text(code, at);
        let Some(class) = class(&lexed, at) else {
            escape(text, &mut out);
            continue;
        };
        let target = (lexed.kind(at) == SyntaxKind::UPPER_IDENT)
            .then(|| link(qualifier(&lexed, code, at), text))
            .flatten();
        if let Some(href) = target {
            out.push_str("<a class=\"");
            out.push_str(class);
            out.push_str("\" href=\"");
            escape(&href, &mut out);
            out.push_str("\">");
            escape(text, &mut out);
            out.push_str("</a>");
        } else {
            let _ = write!(out, "<span class=\"{class}\">");
            escape(text, &mut out);
            out.push_str("</span>");
        }
    }
    out
}

/// The module name before the name at `at`, as `time` in `time::Timestamp`.
fn qualifier<'c>(lexed: &Lexed, code: &'c str, at: usize) -> Option<&'c str> {
    let module = at.checked_sub(2)?;
    (lexed.kind(at.checked_sub(1)?) == SyntaxKind::COLON2
        && lexed.kind(module) == SyntaxKind::LOWER_IDENT)
        .then(|| lexed.text(code, module))
}

/// The CSS class of the token `at`, or `None` for one in the text's colour.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn class(lexed: &Lexed, at: usize) -> Option<&'static str> {
    let kind = lexed.kind(at);
    if kind.is_keyword() {
        return Some("k");
    }
    match kind {
        SyntaxKind::COMMENT | SyntaxKind::DOC_COMMENT | SyntaxKind::MODULE_DOC => Some("c"),
        SyntaxKind::UPPER_IDENT => Some("t"),
        SyntaxKind::INT_NUMBER | SyntaxKind::FLOAT_NUMBER => Some("n"),
        SyntaxKind::RAW_STRING
        | SyntaxKind::STRING_START
        | SyntaxKind::STRING_TEXT
        | SyntaxKind::STRING_END => Some("s"),
        SyntaxKind::STRING_ESCAPE | SyntaxKind::INTERP_START | SyntaxKind::INTERP_END => Some("e"),
        SyntaxKind::AT | SyntaxKind::AT_BANG => Some("a"),
        SyntaxKind::LOWER_IDENT => {
            let before = at.checked_sub(1).map(|before| lexed.kind(before));
            let next = at.checked_add(1).map(|next| lexed.kind(next));
            if matches!(before, Some(SyntaxKind::AT | SyntaxKind::AT_BANG)) {
                Some("a")
            } else if next == Some(SyntaxKind::L_PAREN) || declares_function(lexed, at) {
                Some("f")
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Whether the name at `at` comes after `fn`, as that of a generic function,
/// which `<` follows.
fn declares_function(lexed: &Lexed, at: usize) -> bool {
    at.checked_sub(2).is_some_and(|keyword| {
        lexed.kind(keyword) == SyntaxKind::FN_KW
            && at.checked_sub(1).map(|space| lexed.kind(space)) == Some(SyntaxKind::WHITESPACE)
    })
}

#[cfg(test)]
mod tests {
    use super::highlight;

    #[test]
    fn tokens_get_their_classes_and_text_is_escaped() {
        let html = highlight("fn f<T>(x: T) -> T { \"<{x}>\" } // a & b", &|_, _| None);
        assert_eq!(
            html,
            "<span class=\"k\">fn</span> <span class=\"f\">f</span>&lt;<span class=\"t\">T</span>&gt;\
             (x: <span class=\"t\">T</span>) -&gt; <span class=\"t\">T</span> { \
             <span class=\"s\">&quot;</span><span class=\"s\">&lt;</span><span class=\"e\">{</span>x\
             <span class=\"e\">}</span><span class=\"s\">&gt;</span><span class=\"s\">&quot;</span> } \
             <span class=\"c\">// a &amp; b</span>"
        );
    }

    #[test]
    fn a_type_with_an_address_is_a_link() {
        let html = highlight("time::Stamp", &|module, name| {
            assert_eq!((module, name), (Some("time"), "Stamp"));
            Some("time.html#Stamp".to_owned())
        });
        assert_eq!(
            html,
            "time::<a class=\"t\" href=\"time.html#Stamp\">Stamp</a>"
        );
    }
}
