//! What people write in place of a contract clause or a condition, each as
//! one error that names the Cheby form (§4.2.2, §4.3.5, §4.4.1, D-3084).
//!
//! The grammar of a clause itself is in [`super::items`]. Nothing here
//! accepts what the grammar rejects: every path that differs from it reports
//! an error.

use cheby_diag::{Diagnostic, TextRange, codes};

use super::exprs::expr;
use super::patterns::pattern;
use super::stmts::message;
use crate::SyntaxKind::{
    AS_KW, COLON, COMMA, EOF, ERROR, FAT_ARROW, L_BRACE, L_PAREN, LOWER_IDENT, NEWLINE, PIPE,
    R_BRACE, RAW_STRING, REFINEMENT, STRING_START, THIN_ARROW, UPPER_IDENT, WHERE_KW,
};
use crate::TokenSet;
use crate::parser::Parser;

/// What the condition after a name and `=>` belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Bound {
    /// An `ensures` clause, which names the result.
    Ensures,
    /// An `invariant`, which names a value of the type.
    Invariant,
    /// The `where` of a refined alias, which names a value of the type.
    Where,
}

/// Where a line's clause ends for recovery.
const CLAUSE_END: TokenSet = TokenSet::new(&[NEWLINE, R_BRACE, EOF]);

/// `pattern => condition`. A condition without the name before it, as in
/// `ensures result >= 0`, and the two in parentheses, as in
/// `ensures(result => result >= 0)`, are one error each, and parsed all the
/// same (D-3084).
pub(super) fn bound_condition(p: &mut Parser<'_>, bound: Bound) {
    match p.arrow_ahead() {
        Some(1) if p.at(L_PAREN) => {
            let diag = Diagnostic::new(
                codes::SYNTAX_ERROR,
                "a condition and the name before it stand in no parentheses",
            )
            .with_primary(p.current_span(), "")
            .with_help(format!(
                "remove the `(` and its `)`, as in {}",
                bound.example()
            ));
            p.report(diag);
            let delim = p.open_delim(L_PAREN);
            pattern(p);
            if p.expect(FAT_ARROW) {
                expr(p);
            }
            p.close_delim(delim);
        }
        None | Some(1..) if !p.at_ts(CLAUSE_END) => unnamed(p, bound),
        Some(_) | None => {
            pattern(p);
            if p.at(THIN_ARROW) {
                p.suggest_at_current("a condition follows `=>`; write `=>`", "=>");
                p.expected("`=>`");
                p.bump_error();
                expr(p);
            } else if p.expect(FAT_ARROW) {
                expr(p);
            }
        }
    }
}

/// A condition without the name of its value.
fn unnamed(p: &mut Parser<'_>, bound: Bound) {
    let start = p.current_range().start();
    let first = p.at(LOWER_IDENT).then(|| p.current_text());
    if p.at(PIPE) {
        // `ensures |r| r >= 0`, a closure of another language.
        report_unnamed(p, bound, p.current_range(), None);
        p.skip_until(CLAUSE_END, true);
        return;
    }
    // Errors inside the condition come after the one about its form.
    let at = p.error_count();
    expr(p);
    let range = TextRange::new(start, p.prev_end().max(start));
    let text = p.text_of(range);
    let one_line = text.len() <= 60 && !text.contains('\n');
    let written = match bound {
        // The name that the clause uses already.
        Bound::Ensures if one_line && has_word(text, "result") => {
            Some(format!("`ensures result => {text}`"))
        }
        Bound::Where if one_line && text.starts_with(|c: char| c.is_ascii_lowercase()) => first
            .filter(|name| {
                text.get(name.len()..)
                    .is_some_and(|rest| rest.starts_with(' '))
            })
            .map(|name| format!("`where {name} => {text}`")),
        Bound::Ensures | Bound::Invariant | Bound::Where => None,
    };
    let errors = p.errors_from(at);
    report_unnamed(p, bound, range, written);
    for error in errors {
        p.report(error);
    }
}

fn report_unnamed(p: &mut Parser<'_>, bound: Bound, range: TextRange, written: Option<String>) {
    let (message, name) = match bound {
        Bound::Ensures => (
            "an `ensures` clause names the result before its condition",
            "result",
        ),
        Bound::Invariant => ("an invariant names the value before its condition", "value"),
        Bound::Where => ("a `where` condition names the value before it", "value"),
    };
    let help = match written {
        Some(form) => format!("name the {name} first: {form}"),
        None => format!("name the {name} first, as in {}", bound.example()),
    };
    let diag = Diagnostic::new(codes::SYNTAX_ERROR, message)
        .with_primary(p.span(range), "")
        .with_help(help);
    p.report(diag);
}

impl Bound {
    const fn example(self) -> &'static str {
        match self {
            Self::Ensures => "`ensures result => result >= 0`",
            Self::Invariant => "`invariant value => value.size >= 0`",
            Self::Where => "`where n => n >= 0`",
        }
    }
}

/// Whether `word` stands in `text` as a word of its own.
fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|part| part == word)
}

/// What follows a clause on its line and belongs to no clause: a `,`, or a
/// `=>` meant as "implies". One error, and the rest of the line is skipped
/// (D-3084).
pub(super) fn after_clause(p: &mut Parser<'_>) {
    let span = p.current_span();
    let diag = if p.at(COMMA) {
        let diag = Diagnostic::new(codes::SYNTAX_ERROR, "a contract clause has no `,` after it")
            .with_primary(span, "")
            .with_note("each clause stands on a line of its own");
        // A `,` continues its line, so the break after it is no token.
        if p.ends_line() {
            diag.with_suggestion("remove the `,`", span, "")
        } else if matches!(p.nth(1), STRING_START | RAW_STRING) {
            diag.with_help(
                "a clause's message stands after `as`, as in `requires n > 0 as \"n is positive\"`",
            )
        } else {
            diag.with_help("join two conditions with `&&`, or write a clause for each")
        }
    } else if p.at(FAT_ARROW) {
        Diagnostic::new(codes::SYNTAX_ERROR, "a condition cannot hold a `=>`")
            .with_primary(span, "")
            .with_help(crate::parser::habits::IMPLIES_HELP)
    } else {
        return;
    };
    p.report(diag);
    p.bump_error();
    if !p.at_line_start() {
        p.skip_until(TokenSet::new(&[NEWLINE, L_BRACE, R_BRACE, EOF]), true);
    }
}

/// The place of a type that is followed by a `where` condition.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TypePlace {
    Field,
    Param,
    Result,
}

/// A `where` condition after the type of a field, a parameter or a result,
/// which only a type alias has: one error, and the condition is skipped as
/// if it were none (D-3084). `where T: Show`, bounds as another language
/// writes them, keeps the help of D-2674. Returns whether there was one.
pub(super) fn where_after_type(p: &mut Parser<'_>, place: TypePlace) -> bool {
    let next_line = usize::from(place == TypePlace::Result && p.at(NEWLINE));
    if !p.nth_at(next_line, WHERE_KW)
        || (p.nth_at(next_line.saturating_add(1), UPPER_IDENT)
            && p.nth_at(next_line.saturating_add(2), COLON))
    {
        return false;
    }
    let m = p.start();
    p.eat(NEWLINE);
    let span = p.current_span();
    let instead = match place {
        TypePlace::Field => "state an `invariant` after the type's `}`",
        TypePlace::Param => "state a `requires` clause",
        TypePlace::Result => "state a `requires` or an `ensures` clause",
    };
    let diag = Diagnostic::new(
        codes::SYNTAX_ERROR,
        "only a type alias has a `where` condition",
    )
    .with_primary(span, "")
    .with_help(format!(
        "use an alias as the type, such as `type Natural = Int where n => n >= 0`, or {instead}"
    ));
    p.report(diag);
    let inner = p.start();
    p.bump(WHERE_KW);
    let at = p.error_count();
    bound_condition(p, Bound::Where);
    // The condition has to move, so its own errors would only repeat it.
    drop(p.errors_from(at));
    if p.at(AS_KW) {
        message(p);
    }
    inner.complete(p, REFINEMENT);
    m.complete(p, ERROR);
    true
}
