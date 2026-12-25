//! Items and imports (App. A.1, A.2, ch. 4).
//!
//! An item node starts at its first attribute, so attributes and the line
//! breaks after them are children of the item; doc comments before it are
//! attached by the tree builder. Shapes the spec forbids but
//! `tree-sitter-cheby` accepts, such as `exposed` without `pub`, parameter
//! patterns in top-level functions or bounds on type-declaration
//! parameters, are left to validation (D-424).

use cheby_diag::{Diagnostic, TextRange, codes};

use super::clauses::{Bound, TypePlace, after_clause, bound_condition, where_after_type};
use super::exprs::{expr, string_lit};
use super::stmts::{block, line_body, message};
use super::types::{bound_list, type_};
use super::{List, attrs, comma_list, name};
use crate::SyntaxKind::{
    self, ALIAS_DECL, AS_KW, AT, COLON, COLON2, CONST_DECL, CONST_KW, DECREASES_CLAUSE,
    DECREASES_KW, ENSURES_CLAUSE, ENSURES_KW, EOF, EQ, ERROR, EXPOSED_KW, FN_DECL, FN_KW,
    IDENT_PAT, IMPORT_DECL, IMPORT_ITEM, IMPORT_KW, IMPORT_LIST, INTERFACE_BODY, INTERFACE_DECL,
    INTERFACE_FN, INTERFACE_KW, INVARIANT_CLAUSE, INVARIANT_KW, L_BRACE, L_PAREN, LOWER_IDENT, LT,
    MODULE_PATH, NEWLINE, PARAM, PARAM_LIST, POS_FIELD_LIST, PRIV_KW, PUB_KW, R_BRACE, R_PAREN,
    RAW_STRING, RECORD_FIELD, RECORD_FIELD_LIST, REFINEMENT, RENAME, REQUIRES_CLAUSE, REQUIRES_KW,
    RET_TYPE, STRING_START, TEST_DECL, TEST_KW, THIN_ARROW, TYPE_DECL, TYPE_KW, TYPE_PARAM,
    TYPE_PARAM_LIST, UPPER_IDENT, VARIANT, VARIANT_LIST, VISIBILITY, WHERE_KW,
};
use crate::TokenSet;
use crate::parser::Parser;
use crate::parser::grammar::patterns::pattern;
use crate::parser::recovery::{CLAUSE_KEYWORDS, ITEM_BODY_FIRST, PAT_FIRST, TYPE_FIRST};

/// An item with its attributes (App. A.2). Attributes that no item follows
/// become an `ERROR` node without a diagnostic: `tree-sitter-cheby` accepts
/// them, and validation reports E0019.
///
/// Returns whether a line break must follow.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
pub(super) fn item(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    while p.at(AT) {
        attrs::attr(p);
        if p.eat(NEWLINE) {
            continue;
        }
        if !p.at(EOF) {
            p.expected("a line break after the attribute");
        }
        if !p.at(AT) && !p.at_ts(ITEM_BODY_FIRST) {
            break;
        }
    }
    if !p.at_ts(ITEM_BODY_FIRST) {
        m.complete(p, ERROR);
        return true;
    }
    let visibility = if p.at(PUB_KW) || p.at(PRIV_KW) {
        let range = p.current_range();
        visibility(p);
        Some(range)
    } else {
        None
    };
    let exposed = if p.at(EXPOSED_KW) {
        let range = p.current_range();
        p.bump(EXPOSED_KW);
        Some(range)
    } else {
        None
    };
    let kind = match p.current() {
        FN_KW => {
            fn_rest(p);
            FN_DECL
        }
        TYPE_KW => type_rest(p),
        CONST_KW => {
            const_rest(p);
            CONST_DECL
        }
        INTERFACE_KW => {
            interface_rest(p);
            INTERFACE_DECL
        }
        TEST_KW => {
            if let Some(range) = visibility {
                let diag = Diagnostic::new(codes::SYNTAX_ERROR, "a test has no visibility")
                    .with_primary(p.span(range), "")
                    .with_help("remove the visibility");
                p.report(diag);
            }
            test_rest(p);
            TEST_DECL
        }
        _ => {
            p.expected("`fn`, `type`, `const`, `interface` or `test`");
            ERROR
        }
    };
    if let Some(range) = exposed {
        exposed_error(p, kind, range);
    }
    m.complete(p, kind);
    true
}

/// E0022 for `exposed` on anything but a type declaration (D-150).
/// `tree-sitter-cheby` rejects these; `exposed` without `pub` on a type is
/// left to validation.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn exposed_error(p: &mut Parser<'_>, kind: SyntaxKind, range: TextRange) {
    let what = match kind {
        TYPE_DECL | ERROR => return,
        ALIAS_DECL => "a type alias",
        FN_DECL => "a function",
        CONST_DECL => "a constant",
        INTERFACE_DECL => "an interface",
        _ => "a test",
    };
    let diag = Diagnostic::new(
        codes::INVALID_EXPOSED,
        format!("`exposed` is not allowed on {what}"),
    )
    .with_primary(p.span(range), "")
    .with_help("`exposed` applies only to `pub` type declarations; remove it");
    p.report(diag);
}

/// `pub` or `priv` (D-162).
pub(super) fn visibility(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump_any();
    m.complete(p, VISIBILITY);
}

/// A function after its visibility: `fn name<T>(params) -> T { … }`, with
/// its contract clauses between the signature and the body (§4.2.2,
/// D-2328). Also used for local functions, which `tree-sitter-cheby`
/// parses the same way.
pub(super) fn fn_rest(p: &mut Parser<'_>) {
    p.bump(FN_KW);
    name(p, LOWER_IDENT, "a function name");
    if p.at(LT) {
        type_params(p);
    }
    if p.at(L_PAREN) {
        param_list(p);
    } else {
        p.expected("`(`");
        return;
    }
    return_colon(p);
    if p.at(THIN_ARROW) {
        ret_type(p);
    }
    if where_after_type(p, TypePlace::Result) && p.nth_at(1, L_BRACE) {
        p.eat(NEWLINE);
    }
    if p.at(L_BRACE) {
        block(p);
        return;
    }
    if !contracts(p, Host::Function) {
        return;
    }
    // After clauses, the body starts a line of its own (D-2549).
    if p.at(NEWLINE) && p.nth_at(1, L_BRACE) {
        p.bump(NEWLINE);
        block(p);
    } else if p.at(L_BRACE) && p.at_line_start() {
        block(p);
    } else if p.at(L_BRACE) {
        let diag = Diagnostic::new(
            codes::SYNTAX_ERROR,
            "after contract clauses, the body's `{` starts a line of its own",
        )
        .with_primary(p.current_span(), "")
        .with_note("a condition never shares its line with the `{` after it (D-2549)")
        .with_help("break the line before `{`");
        p.report(diag);
        block(p);
    }
}

/// A declaration that may carry clauses, which tells the clauses it takes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Host {
    /// A top-level, `@external` or local function: `requires`, `ensures`
    /// and `decreases` (§4.2.2, D-2336).
    Function,
    /// An interface function: `requires` and `ensures` (§8.1, D-2573).
    InterfaceFn,
    /// A type declaration with a body: one `invariant` (§4.3.5, D-2335).
    TypeBody,
    /// A type declaration without a body, an external type (§12.5.3).
    ExternalType,
    /// A type alias, whose condition is a refinement (§4.4.1, D-2521).
    Alias,
}

/// Whether a contract clause starts here: a clause keyword on the next
/// line, or one on this line, which is an error (D-2549).
fn at_clause(p: &Parser<'_>) -> bool {
    p.at_ts(CLAUSE_KEYWORDS) || (p.at(NEWLINE) && CLAUSE_KEYWORDS.contains(p.nth(1)))
}

/// The contract clauses of `host`, each on a line of its own (App. A.2,
/// D-2328, D-2335, D-2549). Every clause keyword is parsed wherever it
/// stands after a declaration, so that a clause of the wrong kind, or one
/// on the line before it, is one targeted error and the rest still
/// parses (D-2582, D-2583). Returns whether there was a clause.
fn contracts(p: &mut Parser<'_>, host: Host) -> bool {
    let mut any = false;
    let mut invariants = 0_usize;
    while at_clause(p) {
        // The `,` of an error continues its line, so no line break is
        // left before the next one (D-3084).
        if !p.eat(NEWLINE) && !p.at_line_start() {
            // D-2582: a clause on the line of the signature, of the type's
            // `}` or of the clause before it.
            let diag = Diagnostic::new(
                codes::SYNTAX_ERROR,
                "a contract clause starts a line of its own",
            )
            .with_primary(p.current_span(), "")
            .with_help(format!("break the line before {}", p.current().describe()));
            p.report(diag);
        }
        clause(p, host, &mut invariants);
        after_clause(p);
        any = true;
    }
    any
}

/// One clause: `requires expr`, `ensures pattern => expr`, `decreases
/// expr` or `invariant pattern => expr`, the first, second and last with
/// an optional `as` message. A clause that `host` does not take is
/// reported, and parsed all the same (D-2583).
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn clause(p: &mut Parser<'_>, host: Host, invariants: &mut usize) {
    let keyword = p.current();
    let range = p.current_range();
    let m = p.start();
    p.bump_any();
    let kind = match keyword {
        REQUIRES_KW => {
            expr(p);
            REQUIRES_CLAUSE
        }
        DECREASES_KW => {
            expr(p);
            DECREASES_CLAUSE
        }
        ENSURES_KW => {
            bound_condition(p, Bound::Ensures);
            ENSURES_CLAUSE
        }
        _ => {
            bound_condition(p, Bound::Invariant);
            INVARIANT_CLAUSE
        }
    };
    let message_range = p.at(AS_KW).then(|| p.current_range());
    if message_range.is_some() {
        message(p);
    }
    m.complete(p, kind);
    if kind == INVARIANT_CLAUSE {
        *invariants = invariants.saturating_add(1);
    }
    if let Some(diag) = misplaced(host, kind, *invariants) {
        p.report(diag.with_primary(p.span(range), ""));
    } else if kind == DECREASES_CLAUSE
        && let Some(range) = message_range
    {
        let diag = Diagnostic::new(codes::SYNTAX_ERROR, "a `decreases` clause has no message")
            .with_primary(p.span(range), "")
            .with_note("only `cheby verify` reads a measure, and it never fails at run time")
            .with_help("remove the `as` and its message");
        p.report(diag);
    }
}

/// The error for a clause of kind `kind` on `host`, without its primary
/// span; `None` when `host` takes it. `invariants` counts the
/// invariants so far, this one included (D-2583).
fn misplaced(host: Host, kind: SyntaxKind, invariants: usize) -> Option<Diagnostic> {
    let error = |message: &str, note: &str, help: &str| {
        Some(
            Diagnostic::new(codes::SYNTAX_ERROR, message)
                .with_note(note)
                .with_help(help),
        )
    };
    match (host, kind) {
        (Host::Function | Host::InterfaceFn, INVARIANT_CLAUSE) => error(
            "only a type declaration has an invariant",
            "a function's contract is its `requires` and `ensures` clauses (D-2328, D-2335)",
            "write the condition as a `requires` or an `ensures` clause",
        ),
        (Host::InterfaceFn, DECREASES_CLAUSE) => error(
            "an interface function has no `decreases` clause",
            "a measure belongs to a body, and an interface function has none (D-2573)",
            "remove the clause",
        ),
        (Host::TypeBody, INVARIANT_CLAUSE) if invariants > 1 => error(
            "a type declaration has one invariant",
            "the invariant ends the declaration (D-2335)",
            "join the conditions with `&&` in one invariant",
        ),
        (Host::Function | Host::InterfaceFn, _) | (Host::TypeBody, INVARIANT_CLAUSE) => None,
        (Host::TypeBody, _) => error(
            "a type declaration takes only an invariant",
            "`requires`, `ensures` and `decreases` clauses belong to functions (D-2328, D-2335)",
            "state what holds for every value as `invariant <pattern> => <condition>`",
        ),
        (Host::ExternalType, _) => error(
            "an external type has no contract",
            "only a type declaration with a body has an invariant (D-2335)",
            "remove the clause",
        ),
        (Host::Alias, _) => error(
            "a type alias has no contract",
            "a refined alias states its condition with `where` (D-2521)",
            "write `where <pattern> => <condition>` after the aliased type",
        ),
    }
}

/// The help and edit of `:` written before a return type, as in
/// `fn f(x: Int): Int`, for the error the caller reports there (D-1932).
pub(super) fn return_colon(p: &mut Parser<'_>) {
    if p.at(COLON) {
        let to = if p.touches_previous() { " ->" } else { "->" };
        p.suggest_at_current(crate::parser::habits::RETURN_TYPE_HELP, to);
    }
}

/// `<A, B: Show + Eq>`. Bounds are parsed everywhere; validation rejects
/// them on type declarations (E0023).
pub(super) fn type_params(p: &mut Parser<'_>) {
    let list = List {
        open: LT,
        kind: TYPE_PARAM_LIST,
        first: TokenSet::new(&[UPPER_IDENT]),
        what: "a type parameter",
        non_empty: true,
    };
    comma_list(p, &list, |p| {
        let m = p.start();
        p.bump(UPPER_IDENT);
        if p.eat(COLON) {
            bound_list(p);
        }
        m.complete(p, TYPE_PARAM);
    });
}

/// `(pattern: Type, …)`. Patterns and missing types are accepted in every
/// function; validation rejects them at the top level (E0020, E0021).
pub(super) fn param_list(p: &mut Parser<'_>) {
    let list = List {
        open: L_PAREN,
        kind: PARAM_LIST,
        first: PAT_FIRST,
        what: "a parameter",
        non_empty: false,
    };
    comma_list(p, &list, |p| {
        let m = p.start();
        pattern(p);
        if p.eat(COLON) {
            type_(p);
            where_after_type(p, TypePlace::Param);
        }
        m.complete(p, PARAM);
    });
}

/// `-> Type`.
pub(super) fn ret_type(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(THIN_ARROW);
    type_(p);
    m.complete(p, RET_TYPE);
}

/// A type declaration or alias after `exposed`. Decided after the name and
/// parameters: `=` makes an alias, `{` a body, anything else an external
/// type without a body.
fn type_rest(p: &mut Parser<'_>) -> SyntaxKind {
    p.bump(TYPE_KW);
    name(p, UPPER_IDENT, "a type name");
    if p.at(LT) {
        type_params(p);
    }
    if p.eat(EQ) {
        type_(p);
        refinements(p, Host::Alias);
        contracts(p, Host::Alias);
        return ALIAS_DECL;
    }
    let mut host = Host::ExternalType;
    if p.at(L_BRACE) {
        host = Host::TypeBody;
        // After the doc comments, a type name starts the variants and
        // anything else the record shorthand (App. A.2 notes). Attributes
        // before the first member are skipped to decide (E0045 later).
        if p.nth_at(first_member(p), UPPER_IDENT) {
            variant_list(p);
        } else {
            record_field_list(p);
        }
    }
    refinements(p, host);
    contracts(p, host);
    TYPE_DECL
}

/// The `where` condition of a refined alias, on the alias's line or at the
/// start of the next (§4.4.1, D-2521, D-2549). A condition after a type
/// declaration, or a second one, is one error, and parsed all the same,
/// so that the rest of the file still parses (D-2674).
fn refinements(p: &mut Parser<'_>, host: Host) {
    let mut count = 0_usize;
    while p.at(WHERE_KW) || (p.at(NEWLINE) && p.nth_at(1, WHERE_KW)) {
        p.eat(NEWLINE);
        let range = p.current_range();
        let m = p.start();
        p.bump(WHERE_KW);
        bound_condition(p, Bound::Where);
        if p.at(AS_KW) {
            message(p);
        }
        m.complete(p, REFINEMENT);
        count = count.saturating_add(1);
        let diag = if host != Host::Alias {
            Diagnostic::new(
                codes::SYNTAX_ERROR,
                "only a type alias has a `where` condition",
            )
            .with_note(
                "a type declaration states what holds for every value as its invariant \
                 (D-2335, D-2521)",
            )
            .with_help(
                "write `invariant <pattern> => <condition>` on the line after the type's `}`",
            )
        } else if count > 1 {
            Diagnostic::new(codes::SYNTAX_ERROR, "a refined alias has one condition")
                .with_note("the condition after `where` ends the alias (D-2521)")
                .with_help("join the conditions with `&&` in one `where`")
        } else {
            continue;
        };
        p.report(diag.with_primary(p.span(range), ""));
    }
}

/// The lookahead index of the first member of the `{` at the current
/// token, past any attributes before it: `@name`, its arguments in
/// parentheses, and the line break after them.
fn first_member(p: &Parser<'_>) -> usize {
    let mut n = 1_usize;
    while p.nth_at(n, AT) {
        n = n.saturating_add(1);
        if p.nth_at(n, LOWER_IDENT) {
            n = n.saturating_add(1);
        }
        if p.nth_at(n, L_PAREN) {
            while !matches!(p.nth(n), R_PAREN | NEWLINE | EOF) {
                n = n.saturating_add(1);
            }
            if p.nth_at(n, R_PAREN) {
                n = n.saturating_add(1);
            }
        }
        if p.nth_at(n, NEWLINE) {
            n = n.saturating_add(1);
        }
    }
    n
}

fn variant_list(p: &mut Parser<'_>) {
    let list = List {
        open: L_BRACE,
        kind: VARIANT_LIST,
        first: TokenSet::new(&[UPPER_IDENT, AT]).union(CLAUSE_KEYWORDS),
        what: "a variant",
        non_empty: true,
    };
    comma_list(p, &list, |p| {
        if p.at_ts(CLAUSE_KEYWORDS) {
            clauses_inside(p, list.what);
            return;
        }
        if p.at(AT) {
            member_attrs(p, "a variant");
            if !p.at(UPPER_IDENT) {
                return;
            }
        }
        let m = p.start();
        p.bump(UPPER_IDENT);
        if p.at(L_PAREN) {
            let list = List {
                open: L_PAREN,
                kind: POS_FIELD_LIST,
                first: TYPE_FIRST,
                what: "a type",
                non_empty: false,
            };
            comma_list(p, &list, |p| {
                type_(p);
            });
        } else if p.at(L_BRACE) {
            record_field_list(p);
        }
        m.complete(p, VARIANT);
        clauses_after_member(p, list.what);
    });
}

/// `{ name: Type, … }`, the fields of a record type or a variant. An empty
/// list is accepted here; `type T {}` is rejected by validation.
fn record_field_list(p: &mut Parser<'_>) {
    let list = List {
        open: L_BRACE,
        kind: RECORD_FIELD_LIST,
        first: TokenSet::new(&[LOWER_IDENT, AT]).union(CLAUSE_KEYWORDS),
        what: "a field",
        non_empty: false,
    };
    comma_list(p, &list, |p| {
        if p.at_ts(CLAUSE_KEYWORDS) {
            clauses_inside(p, list.what);
            return;
        }
        if p.at(AT) {
            member_attrs(p, "a record field");
            if !p.at(LOWER_IDENT) {
                return;
            }
        }
        let m = p.start();
        p.bump(LOWER_IDENT);
        if p.expect(COLON) || p.at_ts(TYPE_FIRST) {
            type_(p);
            where_after_type(p, TypePlace::Field);
        }
        m.complete(p, RECORD_FIELD);
        clauses_after_member(p, list.what);
    });
}

/// The clauses on the lines after a member that has no `,`, inside the
/// braces of a type. A keyword before a `:` is meant as a field's name.
fn clauses_after_member(p: &mut Parser<'_>, what: &str) {
    if p.at(NEWLINE) && CLAUSE_KEYWORDS.contains(p.nth(1)) && !p.nth_at(2, COLON) {
        p.bump(NEWLINE);
        clauses_inside(p, what);
    }
}

/// Clauses inside the braces of a type, where a member belongs: one error
/// each, in an `ERROR` node, up to the `}` (D-3084). A keyword before a
/// `:` is meant as the name of a member, `what`.
fn clauses_inside(p: &mut Parser<'_>, what: &str) {
    if p.nth_at(1, COLON) {
        p.expected(what);
        p.bump_error();
        p.bump(COLON);
        if p.at_ts(TYPE_FIRST) {
            type_(p);
        }
        return;
    }
    let mut invariants = 0_usize;
    while p.at_ts(CLAUSE_KEYWORDS) {
        let m = p.start();
        if invariants == 0 && p.at(INVARIANT_KW) {
            let diag = Diagnostic::new(
                codes::SYNTAX_ERROR,
                "an invariant stands after the `}` of its type",
            )
            .with_primary(p.current_span(), "")
            .with_help("move it to a line of its own after the `}`");
            p.report(diag);
        }
        clause(p, Host::TypeBody, &mut invariants);
        m.complete(p, ERROR);
        // The clause ends its line, which here needs no `,`.
        if p.at(NEWLINE) && (p.nth_at(1, R_BRACE) || CLAUSE_KEYWORDS.contains(p.nth(1))) {
            p.bump(NEWLINE);
        }
    }
}

/// `const name: Type = expr`. A missing type is left to validation (E0020).
fn const_rest(p: &mut Parser<'_>) {
    p.bump(CONST_KW);
    name(p, LOWER_IDENT, "a constant name");
    if p.eat(COLON) {
        type_(p);
    }
    if p.expect(EQ) {
        expr(p);
    }
}

/// `interface Name: Bounds { fn … }`.
fn interface_rest(p: &mut Parser<'_>) {
    p.bump(INTERFACE_KW);
    name(p, UPPER_IDENT, "an interface name");
    if p.at(LT) {
        // D-165: interfaces are not generic. The list is parsed so that
        // the body after it still parses, and the error is one targeted
        // E0013 (D-495).
        let start = p.current_range().start();
        type_params(p);
        let range = TextRange::new(start, p.prev_end().max(start));
        let diag = Diagnostic::new(codes::SYNTAX_ERROR, "an interface has no type parameters")
            .with_primary(p.span(range), "")
            .with_note("interfaces are not generic (D-165)")
            .with_help("remove the type parameters");
        p.report(diag);
    }
    if p.eat(COLON) {
        bound_list(p);
    }
    if p.at(L_BRACE) {
        // D-427: functions separated by line breaks.
        line_body(
            p,
            INTERFACE_BODY,
            TokenSet::new(&[FN_KW, AT]),
            "an interface function",
            interface_fn,
        );
    }
}

/// `fn name(param: Type, …) -> Type` in an interface body, with its
/// `requires` and `ensures` clauses on the lines after it (D-2572,
/// D-2573).
fn interface_fn(p: &mut Parser<'_>) {
    if p.at(AT) {
        member_attrs(p, "an interface function");
        if !p.at(FN_KW) {
            return;
        }
    }
    let m = p.start();
    p.bump(FN_KW);
    name(p, LOWER_IDENT, "a function name");
    if p.at(L_PAREN) {
        interface_params(p);
    } else {
        p.expected("`(`");
    }
    if p.at(THIN_ARROW) {
        ret_type(p);
    }
    where_after_type(p, TypePlace::Result);
    contracts(p, Host::InterfaceFn);
    m.complete(p, INTERFACE_FN);
}

/// `(name: Type, …)`, an interface function's parameters, each a name and
/// a type (App. A.2, D-2572). A type without a name, the form before
/// D-2572, is one targeted E0013 per parameter, and the list still parses,
/// the type a `PARAM` without a pattern (D-2809).
fn interface_params(p: &mut Parser<'_>) {
    let list = List {
        open: L_PAREN,
        kind: PARAM_LIST,
        first: TYPE_FIRST,
        what: "a parameter",
        non_empty: false,
    };
    comma_list(p, &list, |p| {
        let m = p.start();
        if p.at(LOWER_IDENT) && !p.nth_at(1, COLON2) {
            let name = p.start();
            p.bump(LOWER_IDENT);
            name.complete(p, IDENT_PAT);
            if p.expect(COLON) || p.at_ts(TYPE_FIRST) {
                type_(p);
                where_after_type(p, TypePlace::Param);
            }
        } else {
            let start = p.current_range().start();
            type_(p);
            let end = p.prev_end().max(start);
            let ty = p.text_of(TextRange::new(start, end)).to_owned();
            let diag = Diagnostic::new(
                codes::SYNTAX_ERROR,
                "a parameter of an interface function needs a name",
            )
            .with_primary(p.span(TextRange::new(start, end)), "")
            .with_note("an interface function names its parameters, as a function does (D-2572)")
            .with_help(format!(
                "write a name before the type, such as `value: {ty}`"
            ));
            p.report(diag);
        }
        m.complete(p, PARAM);
    });
}

/// Attributes before a variant, a record field or an interface function.
/// Only items take attributes (App. A.2, D-461), so these are one E0045
/// for the run of them, kept in an `ERROR` node, and the member after
/// them still parses (D-514).
fn member_attrs(p: &mut Parser<'_>, what: &str) {
    let start = p.current_range().start();
    let mut end = start;
    let m = p.start();
    while p.at(AT) {
        attrs::attr(p);
        end = p.prev_end().max(end);
        p.eat(NEWLINE);
    }
    m.complete(p, ERROR);
    let diag = Diagnostic::new(
        codes::INVALID_ATTRIBUTE,
        format!("attributes are not allowed on {what}"),
    )
    .with_primary(p.span(TextRange::new(start, end)), "")
    .with_note("only items take attributes (D-461)")
    .with_help("remove the attribute");
    p.report(diag);
}

/// `test "name" { … }`.
fn test_rest(p: &mut Parser<'_>) {
    p.bump(TEST_KW);
    if p.at(STRING_START) {
        string_lit(p);
    } else {
        p.expected("a test name string");
        if p.at(RAW_STRING) {
            p.bump(RAW_STRING);
        }
    }
    if p.at(L_BRACE) {
        block(p);
    } else {
        p.expected("`{`");
    }
}

/// `import a::b`, `import a::b as c`, `import a::b::{X, y as z}` (App. A.1).
/// A list together with an alias is left to validation.
pub(super) fn import_decl(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(IMPORT_KW);
    let path = p.start();
    name(p, LOWER_IDENT, "a module name");
    while p.at(COLON2) && p.nth_at(1, LOWER_IDENT) {
        p.bump(COLON2);
        p.bump(LOWER_IDENT);
    }
    path.complete(p, MODULE_PATH);
    if p.at(COLON2) {
        p.bump(COLON2);
        if p.at(L_BRACE) {
            import_list(p);
        } else {
            p.expected("a module name or `{`");
        }
    }
    if p.at(AS_KW) {
        rename(p, false);
    }
    m.complete(p, IMPORT_DECL);
}

fn import_list(p: &mut Parser<'_>) {
    let list = List {
        open: L_BRACE,
        kind: IMPORT_LIST,
        first: TokenSet::new(&[LOWER_IDENT, UPPER_IDENT]),
        what: "a name to import",
        non_empty: true,
    };
    comma_list(p, &list, |p| {
        let m = p.start();
        p.bump_any();
        if p.at(AS_KW) {
            rename(p, true);
        }
        m.complete(p, IMPORT_ITEM);
    });
}

/// `as name`. A module alias is a `LOWER` name, as in `tree-sitter-cheby`;
/// an imported item's alias may be either case, and a case that differs
/// from the item's is left to validation.
fn rename(p: &mut Parser<'_>, upper: bool) {
    let m = p.start();
    p.bump(AS_KW);
    if upper && p.at(UPPER_IDENT) {
        p.bump(UPPER_IDENT);
    } else {
        name(p, LOWER_IDENT, "a name");
    }
    m.complete(p, RENAME);
}
