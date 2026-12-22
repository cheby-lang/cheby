//! Targeted tests per construct: tree shapes, newline decisions, grammar
//! errors and their codes, and partial trees after errors.

use super::{codes_of, errors_of, parse_text};
use crate::SyntaxKind::{
    self, ALIAS_DECL, AS_PAT, BIN_EXPR, BLOCK, CALL_EXPR, CASE_ARM, CASE_BODY, COND_ARM,
    CONST_DECL, CTOR_PAT, EQ, ERROR, FIELD_EXPR, FN_DECL, GT, HOLE, IMPORT_DECL, INNER_ATTR,
    INTERFACE_DECL, INTERFACE_FN, LET_STMT, LITERAL_PAT, LOCAL_FN, OR_PAT, PAREN_PAT, PATH_EXPR,
    PREFIX_EXPR, RECORD_EXPR, TEST_DECL, TUPLE_EXPR, TYPE_DECL, UNDERSCORE,
};

/// The kinds of all nodes, in preorder.
fn nodes(text: &str) -> Vec<SyntaxKind> {
    let (_, tree, _) = parse_text("test.cheby", text);
    tree.root()
        .descendants()
        .map(crate::SyntaxNode::kind)
        .collect()
}

fn count(text: &str, kind: SyntaxKind) -> usize {
    nodes(text).into_iter().filter(|&k| k == kind).count()
}

/// The kinds of the significant tokens, without trivia and line breaks.
fn tokens(text: &str) -> Vec<SyntaxKind> {
    let (_, tree, _) = parse_text("test.cheby", text);
    tree.root()
        .tokens()
        .map(crate::SyntaxToken::kind)
        .filter(|k| !k.is_trivia() && *k != SyntaxKind::NEWLINE)
        .collect()
}

/// The children kinds of the first node of `kind`.
fn children_of(text: &str, kind: SyntaxKind) -> Vec<SyntaxKind> {
    let (_, tree, _) = parse_text("test.cheby", text);
    let node = tree
        .root()
        .descendants()
        .find(|n| n.kind() == kind)
        .unwrap();
    node.children().map(crate::SyntaxNode::kind).collect()
}

fn in_fn(body: &str) -> String {
    format!("fn f() {{\n{body}\n}}\n")
}

fn assert_ok(text: &str) {
    let errors = errors_of(text);
    assert!(errors.is_empty(), "{text}\n{errors}");
}

// ---- newlines (§2.8, D-231) ------------------------------------------------

#[test]
fn statements_split_at_line_breaks() {
    let text = in_fn("  let a = b\n  -c");
    assert_ok(&text);
    assert_eq!(count(&text, LET_STMT), 1);
    assert_eq!(count(&text, PREFIX_EXPR), 1);
    assert_eq!(count(&text, BIN_EXPR), 0);
}

#[test]
fn trailing_continuation_tokens() {
    for (text, kind) in [
        ("  let a = b +\n    c", BIN_EXPR),
        ("  let a = b ||\n    c", BIN_EXPR),
        ("  let a = b ==\n    c", BIN_EXPR),
        ("  let a = b |>\n    c", BIN_EXPR),
        ("  let a =\n    b", LET_STMT),
        ("  f(a,\n    b)", CALL_EXPR),
        ("  use x <-\n    f()", PATH_EXPR),
        ("  case x {\n    _ =>\n      1\n  }", CASE_ARM),
    ] {
        let text = in_fn(text);
        assert_ok(&text);
        assert!(nodes(&text).contains(&kind), "{text}");
    }
    assert_ok("fn f() ->\n  Int {\n  1\n}\n");
}

#[test]
fn leading_continuation_tokens() {
    for op in ["|>", "&&", "||"] {
        let text = in_fn(&format!("  a\n\n  // comment\n  {op} b"));
        assert_ok(&text);
        assert_eq!(count(&text, BIN_EXPR), 1, "{op}");
    }
    // Other leading operators start a new statement.
    for op in ["-", "!"] {
        let text = in_fn(&format!("  a\n  {op}b"));
        assert_ok(&text);
        assert_eq!(count(&text, BIN_EXPR), 0, "{op}");
    }
}

#[test]
fn line_breaks_inside_brackets_are_ignored() {
    assert_ok(&in_fn("  f(\n    a\n    ,\n    b\n  )"));
    assert_ok(&in_fn("  [\n    a\n    ,\n    b\n  ]"));
    assert_ok("type T = Result<\n  Int\n  ,\n  String\n>\n");
    // Inside `{` of a closure argument, line breaks separate again.
    let text = in_fn("  f(fn(x) {\n    let y = x\n    y\n  })");
    assert_ok(&text);
    assert_eq!(count(&text, LET_STMT), 1);
}

#[test]
fn closures_and_keywords_at_line_start_inside_brackets() {
    let text = in_fn("  list::map(\n    xs,\n    fn(x) { x },\n  )\n  [\n    fn(y) { y },\n  ]");
    assert_ok(&text);
    assert_eq!(count(&text, SyntaxKind::CLOSURE), 2);
}

#[test]
fn closing_type_bracket_ends_the_line() {
    let text = "type A = Option<Int>\ntype B = List<List<Int>>\nconst c: Int = 1\n";
    assert_ok(text);
    assert_eq!(count(text, ALIAS_DECL), 2);
    assert_eq!(count(text, CONST_DECL), 1);
}

#[test]
fn shift_and_ge_split_in_types() {
    let text = "const x: List<List<Int>>= []\n";
    assert_ok(text);
    let toks = tokens(text);
    let closers: Vec<_> = toks
        .iter()
        .copied()
        .filter(|k| matches!(k, GT | EQ))
        .collect();
    assert_eq!(closers, [GT, GT, EQ]);
    // In expressions `>>` and `>=` are operators.
    let text = in_fn("  a >> b >= c");
    assert_ok(&text);
    assert_eq!(count(&text, BIN_EXPR), 2);
}

#[test]
fn unexpected_line_breaks_are_e0014() {
    for text in [
        "  let x\n    = 1",
        "  let x = -\n    1",
        "  case x {\n    A |\n    B => 1\n  }",
        "  let p = Point { x: a\n    , y: b }",
    ] {
        let text = in_fn(text);
        let codes = codes_of(&text);
        assert!(codes.contains(&"E0014".to_owned()), "{text}: {codes:?}");
    }
    // A body on the next line is not the function's body (spec, unlike
    // tree-sitter).
    assert_eq!(codes_of("fn f()\n{\n}\n"), ["E0013"]);
}

#[test]
fn line_after_e0014_does_not_cascade() {
    // The example of docs/diagnostics/E0014.md.
    let text = "fn total(price: Int, tax: Int) -> Int {\n  let sum\n    = price + tax\n  sum\n}\n";
    assert_eq!(codes_of(text), ["E0014"]);
    // A statement keyword on the next line is kept and parsed.
    let text = in_fn("  let a\n  let b = 1\n  let c = 2");
    assert_eq!(codes_of(&text), ["E0014"]);
    assert_eq!(count(&text, LET_STMT), 3);
    // A `(` list stops at a statement keyword with one E0015.
    let text = in_fn("  let x = add(1, 2\n  assert x == 3");
    assert_eq!(codes_of(&text), ["E0015"]);
}

/// Asserts that the first error of each text points at `at`.
fn assert_first_error_at(cases: &[(&str, &str)]) {
    for &(text, at) in cases {
        let errors = errors_of(text);
        let first = errors.lines().nth(1).unwrap_or_default();
        assert!(first.ends_with(at), "{text:?}\n{errors}");
    }
}

/// D-1513: an "expected" error at a `}` that closes an open `{`, or at the
/// end of the file, after a skipped line break points right after the
/// previous token.
#[test]
fn errors_before_a_closing_brace_or_the_end_point_at_the_line() {
    assert_first_error_at(&[
        // The half-typed last line of a block, with or without a comment
        // line before the `}`.
        ("fn f() {\n  let n: Int\n}\n", "test.cheby:2:13"),
        (
            "fn f() {\n  let n: Int\n  // later\n\n}\n",
            "test.cheby:2:13",
        ),
        ("fn f() {\n  let e = 3 +\n}\n", "test.cheby:2:14"),
        // A block inside a block (D-1519: the `}` closes an open `{`).
        (
            "fn f() {\n  let g = {\n    1 +\n  }\n  g\n}\n",
            "test.cheby:3:8",
        ),
        // The end of the file.
        ("const c: Int\n\n", "test.cheby:1:13"),
        // A `}` on the same line keeps its position.
        ("fn f() { let n: Int }", "test.cheby:1:21"),
    ]);
}

/// D-1519: a `}` that closes no open `{` keeps the error on itself, and
/// E0015's "expected `)`" stays on the token that ends the list.
#[test]
fn a_stray_closing_brace_keeps_its_error() {
    assert_first_error_at(&[
        // With no token before it.
        ("// x\n}\n", "test.cheby:2:1"),
        // Directly after an item.
        ("fn a() {}\n}\n", "test.cheby:2:1"),
        // Several lines below an item, with a comment between.
        ("fn a() {}\n\n// c\n\n}\n", "test.cheby:5:1"),
        // After the item's own `}` on the line of an extra one.
        ("fn a() {\n  1\n}\n}\n", "test.cheby:4:1"),
    ]);
    for text in ["fn a() {}\n}\n", "fn a() {}\n\n// c\n\n}\n"] {
        let errors = errors_of(text);
        assert!(
            errors.starts_with("error[E0013]: expected an item, found `}`"),
            "{text:?}\n{errors}"
        );
    }
    // An unclosed `(` before a `}` on the next line.
    let text = "fn f() {\n  let x = add(1, 2\n}\n";
    assert_eq!(codes_of(text), ["E0015"]);
    assert_first_error_at(&[(text, "test.cheby:3:1")]);
}

#[test]
fn files_need_no_final_line_break() {
    assert_ok("fn f() {}");
    assert_ok("\n\n\nfn f() {}\n\n\n");
    assert_ok("fn f() {}\r\nfn g() {}\r\n");
    assert_ok("");
}

// ---- items -----------------------------------------------------------------

#[test]
fn attributes_belong_to_their_item() {
    let text = "@external(native, \"x\")\n@blocking\npub fn f() -> Int\n";
    assert_ok(text);
    assert_eq!(
        children_of(text, FN_DECL),
        [
            SyntaxKind::ATTR,
            SyntaxKind::ATTR,
            SyntaxKind::VISIBILITY,
            SyntaxKind::PARAM_LIST,
            SyntaxKind::RET_TYPE
        ]
    );
    // Attributes that no item follows are an ERROR node without a grammar
    // error (E0019 is reported by validation).
    let text = "@external(js)\n";
    assert_ok(text);
    assert_eq!(count(text, ERROR), 1);
    assert_eq!(
        codes_of("@inline fn f() {}\n"),
        ["E0013"],
        "an attribute needs its own line"
    );
}

#[test]
fn module_header() {
    let text = "//! Docs.\n@!target(native)\nimport a::b::{C, d as e}\nimport f as g\n";
    assert_ok(text);
    assert_eq!(count(text, INNER_ATTR), 1);
    assert_eq!(count(text, IMPORT_DECL), 2);
    assert_eq!(codes_of("import a as B\n"), ["E0013"]);
    assert_eq!(codes_of("import a::{}\n"), ["E0013"]);
    assert_eq!(codes_of("import a::B\n"), ["E0013"]);
}

#[test]
fn type_bodies() {
    let text = "type A { X, Y(Int), Z { a: Int } }\ntype B { a: Int }\ntype C\n";
    assert_ok(text);
    assert_eq!(count(text, TYPE_DECL), 3);
    assert_eq!(count(text, SyntaxKind::VARIANT), 3);
    assert_eq!(count(text, SyntaxKind::RECORD_FIELD), 2);
    // Doc comments before the first variant do not hide it.
    let text = "type A {\n  /// doc\n  X,\n}\n";
    assert_ok(text);
    assert_eq!(count(text, SyntaxKind::VARIANT_LIST), 1);
}

#[test]
fn exposed_on_other_items_is_e0022() {
    assert_eq!(codes_of("pub exposed fn f() {}\n"), ["E0022"]);
    assert_eq!(codes_of("pub exposed type A = Int\n"), ["E0022"]);
    assert_eq!(codes_of("pub exposed interface I\n"), ["E0022"]);
    assert_ok("exposed type A { x: Int }\n");
    assert_ok("pub exposed type A { x: Int }\n");
}

#[test]
fn tests_have_no_visibility() {
    assert_eq!(codes_of("pub test \"t\" {}\n"), ["E0013"]);
    assert_eq!(count("test \"t\" {}\n", TEST_DECL), 1);
    assert_eq!(codes_of("test r\"t\" {}\n"), ["E0013"]);
}

// ---- expressions -----------------------------------------------------------

#[test]
fn holes_only_as_whole_arguments() {
    let text = in_fn("  f(_, a)\n  g(a, _)\n  h(_)");
    assert_ok(&text);
    assert_eq!(count(&text, HOLE), 3);
    for text in ["  f(_ + 1)", "  let x = _", "  [_]", "  (_, 1)"] {
        assert_eq!(codes_of(&in_fn(text)), ["E0025"], "{text}");
    }
    // In a subjectless case, `_ =>` is the default arm, not a hole.
    let text = in_fn("  case {\n    a => 1\n    _ => 2\n  }");
    assert_ok(&text);
    assert_eq!(count(&text, HOLE), 0);
    assert_eq!(count(&text, COND_ARM), 2);
    assert!(tokens(&text).contains(&UNDERSCORE));
}

#[test]
fn tuple_index_is_e0024() {
    assert_eq!(codes_of(&in_fn("  pair.0")), ["E0024"]);
    assert_eq!(codes_of(&in_fn("  pair.0.1")), ["E0024"]);
    assert_eq!(count(&in_fn("  pair.0"), FIELD_EXPR), 1);
}

#[test]
fn empty_tuple_is_e0030() {
    assert_eq!(codes_of(&in_fn("  ()")), ["E0030"]);
    assert_eq!(count(&in_fn("  ()"), TUPLE_EXPR), 1);
    // `(e,)` and `()` types and patterns are left to validation.
    assert_ok(&in_fn("  (e,)"));
    assert_ok("type T = ()\n");
    assert_ok(&in_fn("  let () = x"));
}

#[test]
fn records_and_case_subjects() {
    let text = in_fn("  Point { x: 1 }\n  m::Point { ..p, x }");
    assert_ok(&text);
    assert_eq!(count(&text, RECORD_EXPR), 2);
    // In a subject, `Name {` opens the arms.
    let text = in_fn("  case Red {\n    _ => 1\n  }");
    assert_ok(&text);
    assert_eq!(count(&text, RECORD_EXPR), 0);
    assert_eq!(count(&text, CASE_BODY), 1);
    // Parentheses lift the restriction.
    let text = in_fn("  case (P { x: 1 }), f(Q { y }) {\n    _ => 1\n  }");
    assert_ok(&text);
    assert_eq!(count(&text, RECORD_EXPR), 2);
    // A lower-case name followed by `{` is never a record.
    let text = in_fn("  case x {\n    _ => 1\n  }");
    assert_eq!(count(&text, RECORD_EXPR), 0);
    // A record or a block as a subject must be parenthesized (§5.9.6). The
    // restriction reaches operands, calls and field accesses outside
    // brackets, as in tree-sitter-cheby.
    for subject in [
        "P { x: 1 }",
        "a + P { x: 1 }",
        "-P { x: 1 }",
        "P { x: 1 }.x",
        "{ 1 }",
    ] {
        let text = in_fn(&format!("  case {subject} {{\n    _ => 1\n  }}"));
        let codes = codes_of(&text);
        assert!(!codes.is_empty(), "{subject}");
        assert!(codes.iter().all(|c| c == "E0013"), "{subject}: {codes:?}");
    }
    // No subject may start with `{`, not only the first (A.5).
    let text = in_fn("  case a, { 1 } {\n    _, _ => 1\n  }");
    assert_eq!(codes_of(&text), ["E0013"]);
    assert_eq!(count(&text, CASE_BODY), 1);
    // A block subject may span lines; the `{` after its `}` opens the arms.
    let text = in_fn("  case a, {\n    1\n  } {\n    _, _ => 1\n  }");
    assert_eq!(codes_of(&text), ["E0013"]);
    assert_eq!(count(&text, CASE_BODY), 1);
    // A trailing comma after the last subject: the `{` opens the arms, and
    // the one error says to remove the comma (A.5 `subjects`).
    for text in [
        in_fn("  case a, b, {\n    _, _ => 1\n  }"),
        in_fn("  case a, {\n    _ => 1\n  }"),
        in_fn("  let x = case a, b, { _, _ => 1 }\n  x"),
    ] {
        assert_eq!(codes_of(&text), ["E0013"], "{text}");
        assert_eq!(count(&text, CASE_BODY), 1, "{text}");
        // Only the function body is a block.
        assert_eq!(count(&text, BLOCK), 1, "{text}");
        let errors = errors_of(&text);
        assert!(errors.contains("remove the trailing comma"), "{errors}");
    }
    // A block later in a subject is allowed.
    let text = in_fn("  case a, b + { 1 }, ({ 2 }) {\n    _, _, _ => 1\n  }");
    assert_ok(&text);
}

#[test]
fn local_functions_and_closures() {
    let text = in_fn("  fn g(x) { x }\n  let h = fn(x) { x }\n  fn(y) { y }(1)");
    assert_ok(&text);
    assert_eq!(count(&text, LOCAL_FN), 1);
    assert_eq!(count(&text, SyntaxKind::CLOSURE), 2);
    assert_eq!(codes_of(&in_fn("  let f = fn(x)")), ["E0013"]);
}

/// D-1695: after a line break, `fn name` ends an unfinished expression,
/// which is reported as missing, and the block parses the local function.
#[test]
fn a_local_fn_after_an_unfinished_let_is_a_local_fn() {
    let text = in_fn("  let y =\n  fn g() { 1 }\n  g()");
    let (_, _, errors) = parse_text("test.cheby", &text);
    assert_eq!(codes_of(&text), ["E0013"], "{}", errors_of(&text));
    assert!(
        errors_of(&text).contains("expected an expression, found `fn`"),
        "{}",
        errors_of(&text)
    );
    assert_eq!(count(&text, LOCAL_FN), 1);
    assert_eq!(count(&text, SyntaxKind::CLOSURE), 0);
    // The error is on the `fn`, the line after the `let`, not at `g`.
    let start = errors[0].primary_span().unwrap().range.start();
    assert_eq!(usize::try_from(start).unwrap(), text.find("fn g").unwrap());
    // After an operator that continues the line, too.
    let after_plus = in_fn("  let y = 1 +\n  fn g() { 1 }\n  g()");
    assert_eq!(
        codes_of(&after_plus),
        ["E0013"],
        "{}",
        errors_of(&after_plus)
    );
    assert_eq!(count(&after_plus, LOCAL_FN), 1);
    // `pub fn` and `priv fn` were already left to the block.
    let public = in_fn("  let y =\n  pub fn g() { 1 }\n  g()");
    assert_eq!(count(&public, LOCAL_FN), 1);
}

/// D-1695 changes only `fn name` after a line break: a closure `fn(` on
/// the next line is still the value, and `fn g` on the same line still
/// starts a closure.
#[test]
fn a_closure_on_the_next_line_is_still_the_value() {
    let text = in_fn("  let y =\n    fn(x) { x }\n  y(1)");
    assert_ok(&text);
    assert_eq!(count(&text, SyntaxKind::CLOSURE), 1);
    assert_eq!(count(&text, LOCAL_FN), 0);
    let same_line = in_fn("  let y = fn g() { 1 }\n  y");
    assert_eq!(codes_of(&same_line), ["E0013"]);
    assert!(
        errors_of(&same_line).contains("expected `(`"),
        "{}",
        errors_of(&same_line)
    );
    assert_eq!(count(&same_line, SyntaxKind::CLOSURE), 1);
    assert_eq!(count(&same_line, LOCAL_FN), 0);
}

#[test]
fn paths() {
    for text in [
        "  x",
        "  Some",
        "  io::println",
        "  board::Won",
        "  Show::show",
        "  shape::Shape::area",
        "  channel::new::<Int>",
        "  Box::<Int>",
    ] {
        assert_ok(&in_fn(text));
    }
    assert_eq!(codes_of(&in_fn("  a::b::c")), ["E0013"]);
}

#[test]
fn chained_comparisons_parse() {
    // Rejected by validation (E0029), not by the parser.
    let text = in_fn("  a < b < c");
    assert_ok(&text);
    assert_eq!(count(&text, BIN_EXPR), 2);
}

#[test]
fn left_arrow_is_one_token() {
    // `a<-1` is `a <- 1` by longest match (§2.6), unlike tree-sitter's
    // context-aware lexer.
    assert_ne!(codes_of(&in_fn("  let x = a<-1")).len(), 0);
}

#[test]
fn interpolation_errors_are_e0012() {
    for text in [
        "\"{a + b}\"",
        "\"{}\"",
        "\"{x.0}\"",
        "\"{x\"",
        "\"{X}\"",
        "\"{x:?y}\"",
    ] {
        assert_eq!(codes_of(&in_fn(&format!("  {text}"))), ["E0012"], "{text}");
    }
    assert_ok(&in_fn("  \"{a} {a.b.c} {d:?} \\{e}\""));
}

/// A string inside an interpolation that closes on its line, with a `}`
/// after it there, is skipped with the interpolation: one E0012 and nothing
/// after it (D-1656).
#[test]
fn quote_in_interpolation_is_one_e0012() {
    for text in [
        r#""{f("x")}""#,
        r#""{f("a", "b")}""#,
        r#""{f("a\"b")}""#,
        r#""{f("{x}")}""#,
        r#""{f("(")}""#,
        r#""{"x"}""#,
        r#""{x + "y"}""#,
        r#""{f(r"x")}""#,
        r#""{f("\q")}""#,
        r#""price {" + "}""#,
        r#""{""#,
        r#""price {""#,
    ] {
        let source = in_fn(&format!("  {text}"));
        assert_eq!(codes_of(&source), ["E0012"], "{text}");
        let (_, tree, _) = parse_text("test.cheby", &source);
        assert!(crate::validate_tokens(&tree).is_empty(), "{text}");
    }
    // The message names the first token that is not a name.
    let errors = errors_of(&in_fn(r#"  "{f("x")}""#));
    assert!(
        errors.contains("unexpected `(` in string interpolation"),
        "{errors}"
    );
    let errors = errors_of(&in_fn(r#"  "{"x"}""#));
    assert!(
        errors.contains("unexpected string in string interpolation"),
        "{errors}"
    );
}

/// An interpolation whose first token is a string gets the help that `\{`
/// writes a literal `{`, and any other one the help to bind a name
/// (D-1661).
#[test]
fn string_first_in_interpolation_suggests_an_escaped_brace() {
    let escape = "a `{` in a string starts an interpolation; `\\{` writes a literal `{`";
    let bind = "bind other values to a name first";
    for text in [r#""price {" + amount + "}""#, r#""{"x"}""#] {
        let helps = helps_of(&in_fn(&format!("  {text}")));
        assert!(helps.iter().any(|h| h == escape), "{text}: {helps:?}");
        assert!(!helps.iter().any(|h| h.contains(bind)), "{text}: {helps:?}");
    }
    for text in [r#""{f("x")}""#, r#""{x + "y"}""#] {
        let helps = helps_of(&in_fn(&format!("  {text}")));
        assert!(helps.iter().any(|h| h.contains(bind)), "{text}: {helps:?}");
        assert!(!helps.iter().any(|h| h == escape), "{text}: {helps:?}");
    }
}

/// `text` with the edits of its one grammar-error help that has edits.
fn apply_fix(text: &str) -> String {
    let (_, _, errors) = parse_text("test.cheby", text);
    let helps: Vec<_> = errors
        .iter()
        .flat_map(|d| &d.helps)
        .filter(|h| !h.edits.is_empty())
        .collect();
    let [help] = helps.as_slice() else {
        panic!("{text}: {helps:?}");
    };
    let mut edits: Vec<_> = help.edits.iter().collect();
    edits.sort_by_key(|e| std::cmp::Reverse(e.span.range.start()));
    let mut out = text.to_owned();
    for e in edits {
        let start = usize::try_from(e.span.range.start()).unwrap();
        let end = usize::try_from(e.span.range.end()).unwrap();
        out.replace_range(start..end, &e.replacement);
    }
    out
}

/// D-1694: the help of D-1661 carries an edit that writes the brace as
/// `\{`, and applying it leaves no error. The help to bind a name has no
/// edit.
#[test]
fn the_escaped_brace_help_carries_its_edit() {
    let text = in_fn(r#"  let line = "price {" + amount + "}""#);
    let fixed = apply_fix(&text);
    assert_eq!(fixed, in_fn(r#"  let line = "price \{" + amount + "}""#));
    assert_ok(&fixed);
    let (_, tree, _) = parse_text("test.cheby", &fixed);
    assert_eq!(crate::validate(&tree), []);
    let (_, _, errors) = parse_text("test.cheby", &in_fn(r#"  "{f("x")}""#));
    assert!(
        errors
            .iter()
            .flat_map(|d| &d.helps)
            .all(|h| h.edits.is_empty())
    );
}

#[test]
fn line_break_in_interpolation_names_the_line_break() {
    let errors = errors_of(&in_fn("  \"{x\n}\""));
    assert!(
        errors.contains("line break inside a string interpolation"),
        "{errors}"
    );
    assert!(!errors.contains("never closed"), "{errors}");
}

#[test]
fn unterminated_string_does_not_cascade() {
    // After a missing `"`, the rest of the file is string text; its `{`
    // at line ends must not each give an E0012.
    let later = "fn g(a: Int) -> Int {\n  case a {\n    _ => a\n  }\n}\n".repeat(3);
    let text = format!("fn main() {{\n  f(\"hello)\n}}\n\n{later}");
    assert_eq!(codes_of(&text), ["E0010"]);
    // An interpolation error on the string's first line is still reported.
    let text = format!("fn main() {{\n  f(\"hello {{a + b}}\n}}\n\n{later}");
    assert_eq!(codes_of(&text), ["E0010", "E0012"]);
}

// ---- patterns --------------------------------------------------------------

#[test]
fn pattern_shapes() {
    let text = in_fn("  let (a) = x\n  case x {\n    A | B as c => 1\n    -1 => 2\n  }");
    assert_ok(&text);
    assert_eq!(count(&text, PAREN_PAT), 1);
    assert_eq!(count(&text, OR_PAT), 1);
    assert_eq!(count(&text, AS_PAT), 1);
    assert_eq!(count(&text, LITERAL_PAT), 1);
    // `as` binds looser than `|`.
    assert_eq!(children_of(&text, AS_PAT).first().copied(), Some(OR_PAT));
    assert_eq!(count(&in_fn("  let m::A(x) = y"), CTOR_PAT), 1);
}

#[test]
fn named_rest_in_field_patterns_is_e0032() {
    assert_eq!(codes_of(&in_fn("  let P { x, ..r } = p")), ["E0032"]);
    assert_ok(&in_fn("  let [x, ..r] = p"));
}

// ---- recovery (A8) ---------------------------------------------------------

#[test]
fn partial_trees_keep_the_good_parts() {
    let text = "fn a() {\n  let = 1\n  let ok = 2\n}\n%%%\nfn b() {\n  f(1,\n}\nfn c() {}\n";
    let (_, tree, errors) = parse_text("test.cheby", text);
    assert!(errors.len() >= 2, "{errors:?}");

    assert_eq!(
        tree.root()
            .children()
            .filter(|n| n.kind() == FN_DECL)
            .count(),
        3
    );
    assert_eq!(count(text, LET_STMT), 2);
}

#[test]
fn several_errors_in_one_file() {
    let text =
        "fn a(x: Int y: Int) {}\nfn b() { pair.0 }\nfn c() { f(_ + 1) }\nconst d: Int = ()\n";
    assert_eq!(codes_of(text), ["E0013", "E0024", "E0025", "E0030"]);
}

#[test]
fn one_error_per_token() {
    // The missing `)` and the bad token are the same position.
    let errors = codes_of(&in_fn("  f(a b"));
    assert!(errors.len() <= 2, "{errors:?}");
}

#[test]
fn missing_closing_brace_stops_at_the_next_item() {
    let text = "fn a() {\n  let x = 1\n\ntype T { x: Int }\n";
    assert_eq!(codes_of(text), ["E0015"]);
    assert_eq!(count(text, TYPE_DECL), 1);
    assert_eq!(count(text, BLOCK), 1);
}

/// The kinds of the top-level nodes, without `ERROR` nodes.
fn top_level(text: &str) -> Vec<SyntaxKind> {
    let (_, tree, _) = parse_text("test.cheby", text);
    tree.root()
        .children()
        .map(crate::SyntaxNode::kind)
        .filter(|&kind| kind != ERROR)
        .collect()
}

#[test]
fn unclosed_case_or_interface_body_keeps_later_functions() {
    let case = "fn main(x: Int) -> Int {\n  case x {\n    1 => 2\n    _ => 3\n\nfn helper(a: Int, b: Int) -> Int {\n  a + b\n}\n\nfn other() -> Int {\n  1\n}\n";
    assert_eq!(codes_of(case), ["E0015"]);
    assert_eq!(top_level(case), [FN_DECL, FN_DECL, FN_DECL]);
    let interface = "interface Show {\n  fn show(value: Self) -> String\n\nfn helper(a: Int, b: Int) -> Int {\n  a + b\n}\n";
    assert_eq!(codes_of(interface), ["E0015"]);
    assert_eq!(top_level(interface), [INTERFACE_DECL, FN_DECL]);
    assert_eq!(count(interface, INTERFACE_FN), 1);
}

#[test]
fn unclosed_block_keeps_later_functions() {
    // The `}` of `main` closes the `case`, so `main` is never closed. A
    // function in column 1 then ends it, and the E0015 points at the
    // `case` brace as the likely culprit.
    let text = "fn main() {\n  case x {\n    1 => a()\n    _ => b()\n}\n\nfn fizzbuzz(n: Int) -> String {\n  \"x\"\n}\n\ntest \"t\" {\n  assert 1 == 1\n}\n";
    assert_eq!(codes_of(text), ["E0015"]);
    assert_eq!(top_level(text), [FN_DECL, FN_DECL, TEST_DECL]);
    assert_eq!(count(text, LOCAL_FN), 0);
    let errors = errors_of(text);
    assert!(errors.contains("2 |   case x {"), "{errors}");
    assert!(
        errors.contains("this `{` may be the one missing its `}`"),
        "{errors}"
    );
    let closure = "fn main() {\n  let f = fn(x) { x + 1\n  f(1)\n}\n\nfn g() -> Int {\n  1\n}\n";
    assert_eq!(codes_of(closure), ["E0015"]);
    assert_eq!(top_level(closure), [FN_DECL, FN_DECL]);
}

#[test]
fn local_functions_in_column_one_stay_local_when_closed() {
    // Indentation is not significant: valid code with a local function in
    // column 1 parses as before.
    let text = "fn main() {\nfn helper() -> Int {\n  1\n}\n  helper()\n}\n";
    assert_ok(text);
    assert_eq!(top_level(text), [FN_DECL]);
    assert_eq!(count(text, LOCAL_FN), 1);
    let interface = "interface Show {\nfn show(value: Self) -> String\n}\n";
    assert_ok(interface);
    assert_eq!(count(interface, INTERFACE_FN), 1);
}

#[test]
fn stray_closer_ends_the_inner_body() {
    // The `)` closes the argument list, after an E0015 for the closure.
    let text = "fn main() {\n  xs |> list::map(_, fn(x) { x + 1 )\n  helper(1, 2)\n}\n\nfn helper(a: Int, b: Int) -> Int {\n  a + b\n}\n";
    assert_eq!(codes_of(text), ["E0015"]);
    assert_eq!(top_level(text), [FN_DECL, FN_DECL]);
}

#[test]
fn too_deep_construct_keeps_later_items() {
    let text = format!(
        "const x: {}Int{} = []\nfn after() -> Int {{\n  1\n}}\n",
        "List<".repeat(300),
        ">".repeat(300)
    );
    assert_eq!(codes_of(&text), ["E0016"]);
    assert_eq!(top_level(&text), [CONST_DECL, FN_DECL]);
}

#[test]
fn lexer_errors_do_not_cascade() {
    assert_eq!(codes_of(&in_fn("  let a = 1;")), ["E0003"]);
    assert_eq!(codes_of(&in_fn("  let b = $x")), ["E0003"]);
    assert_eq!(codes_of(&in_fn("  /* c */ let c = 1")), ["E0004"]);
    assert_eq!(codes_of("fn f() {\n  g(\"open)\n}\n"), ["E0010"]);
}

/// The helps of the grammar errors of `text`, in order.
fn helps_of(text: &str) -> Vec<String> {
    let (_, _, errors) = parse_text("test.cheby", text);
    errors
        .iter()
        .flat_map(|d| d.helps.iter().map(|h| h.message.clone()))
        .collect()
}

/// A reserved word that causes a grammar error explains it, at the word
/// or right after it on the same line (§2.4, D-128).
#[test]
fn reserved_words_explain_grammar_errors() {
    assert_eq!(
        helps_of(&in_fn("  if n > 0 { 1 } else { 0 }")),
        ["Cheby has no `if`; use `case`"]
    );
    assert_eq!(
        helps_of(&in_fn("  return n")),
        [
            "Cheby has no `return`; a function returns the value of its body, and `guard` leaves a block early"
        ]
    );
    assert_eq!(
        helps_of(&in_fn("  let mut x = 1")),
        ["values are immutable; bind a new name"]
    );
    assert_eq!(
        helps_of("struct Point {\n  x: Int,\n}\n"),
        ["Cheby has no `struct`; use `type`"]
    );
    // A word on the line before does not explain an error.
    assert_eq!(helps_of(&in_fn("  go\n  )")), Vec::<String>::new());
    // Nor does a word that is not reserved.
    assert_eq!(helps_of(&in_fn("  foo n")), Vec::<String>::new());
    // A reserved word that parses as a name is not a grammar error: name
    // resolution reports it where it is bound (E0007).
    assert_eq!(codes_of(&in_fn("  let go = 1\n  go")), Vec::<String>::new());
}

/// The text after the edits of the first help that has edits, applied
/// the way a client applies one fix.
fn fixed_by_help(text: &str) -> String {
    let (_, _, errors) = parse_text("test.cheby", text);
    let mut edits: Vec<(usize, usize, String)> = errors
        .iter()
        .flat_map(|d| d.helps.iter())
        .find(|h| !h.edits.is_empty())
        .map_or_else(
            || panic!("no help with an edit: {text}"),
            |h| {
                h.edits
                    .iter()
                    .map(|e| {
                        let start = usize::try_from(e.span.range.start()).unwrap();
                        let end = usize::try_from(e.span.range.end()).unwrap();
                        (start, end, e.replacement.clone())
                    })
                    .collect()
            },
        );
    edits.sort_by_key(|&(start, _, _)| std::cmp::Reverse(start));
    let mut out = text.to_owned();
    for (start, end, replacement) in edits {
        out.replace_range(start..end, &replacement);
    }
    out
}

/// Whether any help of the errors of `text` has an edit.
fn has_edit(text: &str) -> bool {
    let (_, _, errors) = parse_text("test.cheby", text);
    errors
        .iter()
        .flat_map(|d| d.helps.iter())
        .any(|h| !h.edits.is_empty())
}

/// Habits from other languages that end in a grammar error get one help
/// that names the Cheby form (D-1930, D-1932). A help with an edit rewrites
/// one token, and the text with it applied parses (D-1931). An error that
/// only follows from the habit on the same line is dropped (D-1933).
#[test]
fn habits_with_an_edit_fix_the_grammar_error() {
    let edited = [
        (in_fn("  var x = 1"), "Cheby has no `var`; write `let`"),
        (in_fn("  val x = 1"), "Cheby has no `val`; write `let`"),
        (
            in_fn("  const x = 1"),
            "a `const` belongs at the top level; inside a body write `let`",
        ),
        (in_fn("  let x = not y"), "Cheby has no `not`; write `!`"),
        (in_fn("  let x = a and b"), "Cheby has no `and`; write `&&`"),
        (in_fn("  let x = a or b"), "Cheby has no `or`; write `||`"),
        (in_fn("  let x = a === b"), "Cheby has no `===`; write `==`"),
        (in_fn("  let x = a !== b"), "Cheby has no `!==`; write `!=`"),
        (
            in_fn("  let y = &x"),
            "Cheby has no references; write the value without `&`",
        ),
        (
            in_fn("  let y = *x"),
            "Cheby has no pointers; write the value without `*`",
        ),
        (
            in_fn("  let ys = [...xs, 2]"),
            "a spread is written `..xs`; write `..`",
        ),
        (
            in_fn("  g(f\"{c}\")"),
            "Cheby strings interpolate without a prefix; remove the `f`",
        ),
        (
            in_fn("  case x {\n    1 -> 2\n  }"),
            "a `case` arm uses `=>`; write `=>`",
        ),
        (
            in_fn("  case x {\n    1: 2\n  }"),
            "a `case` arm uses `=>`; write `=>`",
        ),
        (
            "fn f(x: Int): Int {\n  x\n}\n".to_owned(),
            "a return type follows `->`; write `->`",
        ),
        (
            "def f(x: Int) -> Int {\n  x\n}\n".to_owned(),
            "Cheby has no `def`; write `fn`",
        ),
        (
            "func f(x: Int) -> Int {\n  x\n}\n".to_owned(),
            "Cheby has no `func`; write `fn`",
        ),
        (
            in_fn("  def g(x: Int) -> Int {\n    x\n  }"),
            "Cheby has no `def`; write `fn`",
        ),
        (
            "use std::io\n".to_owned(),
            "Cheby imports a module with `import`; write `import`",
        ),
        (
            "import std.io\n".to_owned(),
            "module paths use `::`; write `::`",
        ),
        (
            "fn f(x: i32) -> Int {\n  1\n}\n".to_owned(),
            "type names start with an upper-case letter; write `I32`",
        ),
        (
            "fn f(x: usize) -> Int {\n  1\n}\n".to_owned(),
            "type names start with an upper-case letter; write `Int`",
        ),
        (
            "fn f(x: int) -> Int {\n  1\n}\n".to_owned(),
            "type names start with an upper-case letter; write `Int`",
        ),
    ];
    for (text, help) in edited {
        assert_eq!(helps_of(&text), [help], "{text}");
        let fixed = fixed_by_help(&text);
        assert_eq!(codes_of(&fixed), Vec::<String>::new(), "{fixed}");
    }
}

/// Each of `cases` has one help, the given one, with no edit (D-1931).
fn assert_text_helps(cases: &[(String, &str)]) {
    for (text, help) in cases {
        assert_eq!(helps_of(text), [*help], "{text}");
        assert!(!has_edit(text), "{text}");
    }
}

/// The habits of D-1930 whose fix is more than one token get a help with
/// no edit: assignments, operators and indexing.
#[test]
fn habits_of_values_and_operators_explain_grammar_errors() {
    let immutable = "values are immutable; bind a new name, such as `let x_2 = …`";
    let cases = [
        (in_fn("  let x = 1\n  x = 2"), immutable),
        (
            in_fn("  total = 2"),
            "a name is bound with `let`; write `let total = …`",
        ),
        (
            in_fn("  ys: List<Int> = [1]"),
            "a name is bound with `let`; write `let ys: List<Int> = …`",
        ),
        (in_fn("  let x = 1\n  x += 2"), immutable),
        (in_fn("  let x = 1\n  x++"), immutable),
        (in_fn("  let x = 1\n  x--"), immutable),
        (
            in_fn("  let b = a <> c"),
            "Cheby has no `<>`; write `!=` to compare, or `+` to join strings",
        ),
        (
            in_fn("  let b = 2 ** 3"),
            "Cheby has no `**`; call `int::pow(a, b)` or `float::pow(a, b)`",
        ),
        (
            in_fn("  let y = xs[0]"),
            "Cheby has no indexing; call `list::get(xs, i)` or `map::get(m, key)`, which \
             return an `Option`",
        ),
        (
            "fn f(xs: Int[]) -> Int {\n  1\n}\n".to_owned(),
            "a list type is written `List<T>`, such as `List<Int>`",
        ),
        (
            "fn f(xs: List<Int>) -> [Int] {\n  xs\n}\n".to_owned(),
            "a list type is written `List<T>`, such as `List<Int>`",
        ),
        (
            in_fn("  let ys = 0..10"),
            "Cheby has no range operator; call `list::range(start, end)`, which stops \
             before `end`",
        ),
        (
            in_fn("  case n {\n    1..5 => 1\n  }"),
            "Cheby has no range patterns; match with a guard, such as \
             `k when k >= 1 && k < 5 =>`",
        ),
        (
            in_fn("  let x = o!"),
            "Cheby has no postfix `!`; take the value apart with `case`, or call \
             `option::expect` or `result::expect`",
        ),
        (
            in_fn("  println!(\"a\")"),
            "Cheby has no macros; call `io::println(…)`",
        ),
        (
            in_fn("  panic!(\"a\")"),
            "Cheby has no macros; write `panic as \"message\"`",
        ),
    ];
    assert_text_helps(&cases);
}

/// The habits of D-1930 in closures, statements, items and types get a
/// help with no edit, when their fix is more than one token.
#[test]
fn habits_of_closures_and_statements_explain_grammar_errors() {
    let closure = "a closure is written `fn(x) { x + 1 }`";
    let cases = [
        (in_fn("  g(|x| x + 1)"), closure),
        (in_fn("  g(|| 1)"), closure),
        (in_fn("  g(x => x + 1)"), closure),
        (in_fn("  g((x) => x + 1)"), closure),
        (in_fn("  let h = x => x + 1"), closure),
        (in_fn("  g(lambda x: x + 1)"), closure),
        (
            in_fn("  g(x as Float)"),
            "Cheby has no casts; convert with a function, such as `float::from_int(x)`",
        ),
        (
            in_fn("  switch x {\n    1 => 2\n  }"),
            "Cheby has no `switch`; use `case`",
        ),
        (
            in_fn("  elif x {\n    1\n  }"),
            "Cheby has no `elif`; use `case`",
        ),
        (
            in_fn("  do {\n    1\n  }"),
            "Cheby has no `do`; use recursion, often through a local `fn`",
        ),
        (
            in_fn("  try {\n    1\n  }"),
            "Cheby has no `try`; a failure is an `Err` value, handled with `case` or \
             `use x <- result::try(…)`",
        ),
        (
            in_fn("  throw \"bad\""),
            "Cheby has no `throw`; return an `Err`, or stop with `panic as \"message\"`",
        ),
        (
            "class P {\n  x: Int\n}\n".to_owned(),
            "Cheby has no `class`; use `type`",
        ),
        (
            "from std import io\n".to_owned(),
            "Cheby imports a module with `import`, such as `import std::io`",
        ),
        (
            "fn f(x: point) -> Int {\n  1\n}\n".to_owned(),
            "type names start with an upper-case letter, such as `Point`",
        ),
    ];
    assert_text_helps(&cases);
}

/// The words of the habits stay names (D-1930), and shapes close to a
/// habit get no help (D-1932): an empty list of type arguments is no
/// `<>`, a record subject's field is no arm, and a name before `:` is no
/// type.
#[test]
fn habit_words_stay_names() {
    for word in [
        "var", "val", "not", "and", "or", "def", "func", "function", "fun", "class", "switch",
        "lambda", "elif", "unless", "try", "throw", "raise", "do", "until", "from", "package",
    ] {
        assert_ok(&in_fn(&format!("  let {word} = 1\n  {word} + 1")));
        assert_ok(&format!("fn {word}() -> Int {{\n  1\n}}\n"));
    }
    assert_eq!(
        helps_of("fn f(y: List<>) -> Int {\n  1\n}\n"),
        Vec::<String>::new()
    );
    let record_subject = in_fn("  case Point { x: 0 } {\n    Point { x } => x\n  }");
    assert_eq!(helps_of(&record_subject), Vec::<String>::new());
    // A name before `:` gets no help for a type in lower case, only the
    // help of named fields in parentheses (D-2188).
    assert_eq!(
        helps_of("type P {\n  P(x: Int)\n}\n"),
        ["named fields go in braces; write `P { x: … }`"]
    );
    // An argument of a call broken over lines is no assignment, nor a
    // binding with a type.
    assert_eq!(
        helps_of(&in_fn("  g(\n    x = 1,\n  )")),
        Vec::<String>::new()
    );
    assert_eq!(
        helps_of(&in_fn("  g(\n    x: Int = 1,\n  )")),
        Vec::<String>::new()
    );
    // `try(…)` may call an imported `result::try`.
    assert_eq!(helps_of(&in_fn("  try(r, f) x")), Vec::<String>::new());
}

/// The habits that the agents' sessions met (D-2184 to D-2188): a guard
/// with `if` and a `,` that ends an arm's line get a help whose edit fixes
/// the error, and the others a help with no edit. One error is left of
/// each.
#[test]
fn habits_of_the_agents_sessions_explain_grammar_errors() {
    let edited = [
        (
            in_fn("  case n {\n    x if x > 3 => 1\n    _ => 0\n  }"),
            "a guard is written with `when`; write `when`",
        ),
        (
            in_fn("  case b {\n    True => 1,\n    False => 0\n  }"),
            "arms are separated by line breaks, not `,`",
        ),
        (
            in_fn("  case {\n    b => 1, // one\n    _ => 0\n  }"),
            "arms are separated by line breaks, not `,`",
        ),
    ];
    for (text, help) in edited {
        assert_eq!(helps_of(&text), [help], "{text}");
        let fixed = fixed_by_help(&text);
        assert_eq!(codes_of(&fixed), Vec::<String>::new(), "{fixed}");
    }
    let one_line = "each arm of a `case` starts on its own line";
    let continues = |op: &str| {
        format!(
            "a line continues after an operator, not before one; end the line above with `{op}`"
        )
    };
    let plus = continues("+");
    let star = continues("*");
    let ge = continues(">=");
    let eq = continues("==");
    let named = "named fields go in braces; write `P { x: … }`";
    let cases = [
        // More of the line follows the `,`, so removing it is no fix.
        (
            in_fn("  case b { True => 1, False => 0 }"),
            "arms are separated by line breaks, not `,`",
        ),
        (in_fn("  case b { True => 1 False => 0 }"), one_line),
        (
            in_fn("  panic \"boom\""),
            "`panic` takes its message after `as`; write `panic as \"message\"`",
        ),
        (
            in_fn("  todo \"later\""),
            "`todo` takes its message after `as`; write `todo as \"message\"`",
        ),
        (in_fn("  a\n    + b"), plus.as_str()),
        (in_fn("  a\n    * b"), star.as_str()),
        (in_fn("  a\n    >= b"), ge.as_str()),
        (in_fn("  a\n    == b"), eq.as_str()),
        ("type P {\n  P(x: Int, y: Int),\n}\n".to_owned(), named),
        (in_fn("  let p = P(x: 1, y: 2)"), named),
        (in_fn("  case p {\n    P(x: a) => a\n  }"), named),
        (
            in_fn("  let p = m::P(1, y: 2)"),
            "named fields go in braces; write `P { y: … }`",
        ),
    ];
    for (text, _) in &cases {
        assert_eq!(codes_of(text), ["E0013"], "{text}");
    }
    assert_text_helps(&cases);
    // A mistake in an arm's expression, with no `=>` after it, gets no
    // help (D-2185), and a `-` that starts a line starts an expression
    // (D-2187).
    assert_eq!(
        helps_of(&in_fn("  case b {\n    True => 1 2\n    False => 0\n  }")),
        Vec::<String>::new()
    );
    assert_eq!(codes_of(&in_fn("  a\n    - b")), Vec::<String>::new());
    // A lower-case callee takes no named fields.
    assert_eq!(helps_of(&in_fn("  let p = p(x: 1)")), Vec::<String>::new());
}

/// The lexer's habits keep E0003 and get a help (D-1930): `?` after an
/// expression, `??`, whose second `?` adds no error, `?.`, `? :`, a
/// backtick, and `#`, whose comment is one error token with an edit to `//`
/// (D-1931, D-1933).
#[test]
fn lexer_habits_explain_unexpected_characters() {
    for (text, help) in [
        (
            in_fn("  let x = f()?"),
            "Cheby has no `?` operator; unwrap a `Result` with `use x <- result::try(…)`",
        ),
        (
            in_fn("  let x = a ?? 1"),
            "Cheby has no `??`; call `option::unwrap_or(o, default)`",
        ),
        (
            in_fn("  let x = a?.b"),
            "Cheby has no `?.`; call `option::map(o, f)`, or take the value apart with `case`",
        ),
        (
            in_fn("  let x = a ? 1 : 2"),
            "Cheby has no `? :`; use `case`",
        ),
        (
            in_fn("  let s = `a`"),
            "strings use double quotes, such as \"text\"",
        ),
    ] {
        assert_eq!(
            helps_of(&text).first().map(String::as_str),
            Some(help),
            "{text}"
        );
    }
    assert_eq!(codes_of(&in_fn("  let x = a ?? 1")), ["E0003"]);
    let hash = in_fn("  # it's a comment, (with) \"quotes\"\n  1");
    assert_eq!(codes_of(&hash), ["E0003"]);
    assert_eq!(helps_of(&hash), ["comments start with `//`; write `//`"]);
    let fixed = fixed_by_help(&hash);
    assert_eq!(codes_of(&fixed), Vec::<String>::new(), "{fixed}");
    // Rust's attribute is no comment.
    assert_eq!(helps_of("#[derive(Debug)]\n"), Vec::<String>::new());
}

/// Two pattern habits from other languages keep E0013 and get a help:
/// Gleam's string prefix `"L" <> rest` and Rust's `.._` (D-1657). The rest
/// of the arm or `let` adds no error.
#[test]
fn pattern_habits_explain_grammar_errors() {
    let prefix = "a pattern cannot match a prefix of a string (D-113): test it with \
                  `string::starts_with` and remove it with `string::drop_start`";
    let rest = "write `..` to ignore the rest of the list, or `..name` to bind it";
    let arm = in_fn("  case s {\n    \"L\" <> n => 1\n    _ => 0\n  }");
    assert_eq!(codes_of(&arm), ["E0013"]);
    assert_eq!(helps_of(&arm), [prefix]);
    let let_stmt = in_fn("  let \"L\" <> n = s");
    assert_eq!(codes_of(&let_stmt), ["E0013"]);
    assert_eq!(helps_of(&let_stmt), [prefix]);
    let list = in_fn("  case xs {\n    [x, .._] => x\n    _ => 0\n  }");
    assert_eq!(codes_of(&list), ["E0013"]);
    assert_eq!(helps_of(&list), [rest]);
    let middle = in_fn("  let [a, .._, b] = xs");
    assert_eq!(codes_of(&middle), ["E0013"]);
    assert_eq!(helps_of(&middle), [rest]);
    // A comparison after a string in an expression is not a pattern.
    assert_eq!(helps_of(&in_fn("  \"a\" < > b")), Vec::<String>::new());
    // `..` and `..name` stay valid.
    assert_ok(&in_fn("  let [a, ..] = xs\n  let [b, ..more] = xs"));
}

/// D-1694: the help for `.._` carries an edit that deletes the `_`, and
/// applying it leaves no error. The string prefix help has no edit.
#[test]
fn the_wildcard_rest_help_carries_its_edit() {
    let list = in_fn("  case xs {\n    [x, .._] => x\n    _ => 0\n  }");
    let fixed = apply_fix(&list);
    assert_eq!(
        fixed,
        in_fn("  case xs {\n    [x, ..] => x\n    _ => 0\n  }")
    );
    assert_ok(&fixed);
    let (_, tree, _) = parse_text("test.cheby", &fixed);
    assert_eq!(crate::validate(&tree), []);
    let middle = apply_fix(&in_fn("  let [a, .._, b] = xs"));
    assert_eq!(middle, in_fn("  let [a, .., b] = xs"));
    assert_ok(&middle);
    let (_, _, errors) = parse_text("test.cheby", &in_fn("  let \"L\" <> n = s"));
    assert!(
        errors
            .iter()
            .flat_map(|d| &d.helps)
            .all(|h| h.edits.is_empty())
    );
}

#[test]
fn generic_interface_is_one_error() {
    // D-165: the type parameters are reported once and the body still
    // parses.
    let text = "interface Into<T> {\n  fn into(value: Self) -> T\n}\n\nfn main() {}\n";
    assert_eq!(codes_of(text), ["E0013"]);
    assert_eq!(top_level(text), [INTERFACE_DECL, FN_DECL]);
    assert_eq!(count(text, INTERFACE_FN), 1);
}
