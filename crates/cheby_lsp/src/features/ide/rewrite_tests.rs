//! Tests of `rewrite` (G2 plan §4.2 A): `render` keeps a kept slice byte
//! for byte and breaks the line after one that ends in a comment (R-1,
//! R-2), `check_draft` refuses each failed check, and the written ranges
//! cover the written pieces alone (P-1). Front end only, so they run on
//! Windows too (D-1516).

use std::sync::Arc;

use cheby_driver::analysis::{FileId, TextRange, TextSize};
use cheby_syntax::SyntaxTree;

use super::{
    DROPS_A_COMMENT, Drafted, Piece, Rendered, Replacement, Shape, adds_nested_calls, check_draft,
    check_rendered, drops_comment, nested_calls, render,
};
use crate::features::ide::Refusal;

/// The tree of `text`, parsed alone.
#[expect(
    clippy::disallowed_methods,
    reason = "a test's own tree, which no handler reads"
)]
fn tree(text: &str) -> SyntaxTree {
    cheby_syntax::parse(FileId::new(0), Arc::from(text))
        .into_parts()
        .0
}

/// The offset of `n` as a text size.
fn size(n: usize) -> TextSize {
    TextSize::try_from(n).unwrap()
}

/// The range of the first `needle` in `text`.
fn range(text: &str, needle: &str) -> TextRange {
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} in the text"));
    TextRange::new(size(at), size(at.checked_add(needle.len()).unwrap()))
}

/// The range of the first `inner` inside the first `outer` of `text`.
fn within(text: &str, outer: &str, inner: &str) -> TextRange {
    let outer = range(text, outer);
    let at = outer.slice(text).unwrap().find(inner).unwrap();
    let start = outer.start().checked_add(size(at)).unwrap();
    TextRange::new(start, start.checked_add(size(inner.len())).unwrap())
}

/// A kept slice: the first `needle` of `text`.
fn kept(text: &str, needle: &str) -> Piece {
    Piece::Kept(range(text, needle))
}

/// New text.
fn wrote(new: &str) -> Piece {
    Piece::Written(new.to_owned())
}

/// The refusal that says `why`.
fn refused(why: &str) -> Result<Drafted, Refusal> {
    Err(Refusal(why.to_owned()))
}

/// `text` with `drafted`'s edits applied.
fn applied(text: &str, drafted: &Drafted) -> String {
    super::applied(text, &drafted.edits).unwrap()
}

const STRING: &str = "//! A string over lines.

fn shout(s: String) -> String {
  s
}

fn text() -> String {
  shout(
    \"one
two\",
  )
}
";

/// The call of `shout` in [`STRING`].
fn shout_call() -> TextRange {
    TextRange::new(
        range(STRING, "shout(\n").start(),
        range(STRING, "two\",\n  )").end(),
    )
}

const COMMENT: &str = "//! A comment at the end of an argument.

fn double(n: Int) -> Int {
  n * 2
}

fn twice(n: Int) -> Int {
  double(
    n, // the input
  )
}
";

const AFTER_CALL: &str = "//! A comment after a call.

fn g(x: Int) -> Int {
  x
}

fn f(x: Int) -> Int {
  let a = g(x) // old
  a
}
";

const TWO_CALLS: &str = "//! Two calls.

fn g(x: Int) -> Int {
  x
}

fn f(a: Int, b: Int) -> Int {
  g(a) + g(b)
}
";

const BREAK: &str = "//! A stage with a comment after its callee.

fn log(text: String) -> String {
  text
}

fn finish(text: String) -> String {
  text
}

fn run() -> String {
  \"called\"
  |> log // why
  |> finish
}
";

const JOIN: &str = "//! Two names that a removed operator would join.

fn f(a: Int, b: Int) -> Int {
  let ab = a * b
  ab + a + b
}
";

/// R-1: a kept slice that holds a string over lines is written byte for
/// byte, and the checked draft keeps it so.
#[test]
fn render_keeps_multiline_string() {
    let tree = tree(STRING);
    let string = "\"one\ntwo\"";
    let r = Replacement {
        range: shout_call(),
        pieces: vec![kept(STRING, string), wrote(" |> shout")],
    };
    let out = render(STRING, &tree, &r);
    assert_eq!(out.text, "\"one\ntwo\" |> shout");
    let drafted = check_draft(&tree, STRING, &[r], Shape::Any).unwrap();
    assert_eq!(drafted.edits.len(), 1);
    assert_eq!(drafted.edits[0].1, "\"one\ntwo\" |> shout");
    assert!(applied(STRING, &drafted).contains("  \"one\ntwo\" |> shout\n}"));
}

/// R-2: a kept slice that ends in a `//` comment is followed by a line
/// break, so the `)` written after it stays code; none is added where a
/// line break follows already.
#[test]
fn render_breaks_after_comment() {
    let tree = tree(COMMENT);
    let call = TextRange::new(
        range(COMMENT, "double(\n").start(),
        range(COMMENT, "input\n  )").end(),
    );
    let argument = kept(COMMENT, "n, // the input");
    let r = Replacement {
        range: call,
        pieces: vec![wrote("double("), argument.clone(), wrote(")")],
    };
    let out = render(COMMENT, &tree, &r);
    assert_eq!(out.text, "double(n, // the input\n)");
    let drafted = check_draft(&tree, COMMENT, &[r], Shape::Any).unwrap();
    assert!(applied(COMMENT, &drafted).contains("  double(n, // the input\n)\n}"));
    // A written piece that starts with a line break gets no second one.
    let r = Replacement {
        range: call,
        pieces: vec![wrote("double("), argument.clone(), wrote("\n)")],
    };
    assert_eq!(render(COMMENT, &tree, &r).text, "double(n, // the input\n)");
    // Nor does a last kept slice that the text's own line break follows.
    let r = Replacement {
        range: range(COMMENT, "n, // the input"),
        pieces: vec![argument],
    };
    assert_eq!(render(COMMENT, &tree, &r).text, "n, // the input");
}

/// Each check of `check_draft` refuses on its own input (G2 plan §1.7).
#[test]
fn check_draft_refusals() {
    // A new grammar error.
    let two = tree(TWO_CALLS);
    let r = Replacement {
        range: range(TWO_CALLS, "g(a)"),
        pieces: vec![wrote("g(a")],
    };
    assert_eq!(
        check_draft(&two, TWO_CALLS, &[r], Shape::Any),
        refused("the rewrite would add a syntax error")
    );
    // One in the written text, while another goes away: the count stays.
    let broken = "fn f(a: Int) -> Int {\n  let = a\n  a\n}\n";
    let broken_tree = tree(broken);
    let fix = Replacement {
        range: range(broken, "let = a"),
        pieces: vec![wrote("let b = a")],
    };
    let breaks = Replacement {
        range: TextRange::at(range(broken, "a\n}").start(), 1),
        pieces: vec![wrote("a b")],
    };
    assert_eq!(
        check_draft(&broken_tree, broken, &[fix, breaks], Shape::Any),
        refused("the rewrite would write a syntax error")
    );
    // A token changed: a string whose inner line was indented, which a
    // render that re-indents would write (R-1).
    let string_tree = tree(STRING);
    let r = Replacement {
        range: shout_call(),
        pieces: vec![kept(STRING, "\"one\ntwo\""), wrote(" |> shout")],
    };
    let reindented = Rendered {
        text: "\"one\n  two\" |> shout".to_owned(),
        written: vec![TextRange::new(11, 20)],
    };
    assert_eq!(
        check_rendered(&string_tree, STRING, &[&r], &[reindented], Shape::Any),
        refused("the rewrite would change a token")
    );
    // A swallowed `)`: a render with no line break after the comment.
    let comment_tree = tree(COMMENT);
    let r = Replacement {
        range: TextRange::new(
            range(COMMENT, "double(\n").start(),
            range(COMMENT, "input\n  )").end(),
        ),
        pieces: vec![
            wrote("double("),
            kept(COMMENT, "n, // the input"),
            wrote(")"),
        ],
    };
    let swallowed = Rendered {
        text: "double(n, // the input)".to_owned(),
        written: vec![TextRange::new(0, 7), TextRange::new(22, 23)],
    };
    // The `(` it leaves open is what fails first.
    assert_eq!(
        check_rendered(&comment_tree, COMMENT, &[&r], &[swallowed], Shape::Any),
        refused("the rewrite would add a syntax error")
    );
    // Code that a written comment swallows, where the result still parses.
    let after = tree(AFTER_CALL);
    let r = Replacement {
        range: range(AFTER_CALL, "g(x) // old"),
        pieces: vec![wrote("g(x) // new"), wrote(" + 1")],
    };
    assert_eq!(
        check_draft(&after, AFTER_CALL, &[r], Shape::Any),
        refused("the rewrite would change a token")
    );
    // A dropped comment.
    let r = Replacement {
        range: range(AFTER_CALL, "g(x) // old"),
        pieces: vec![wrote("g(x)")],
    };
    assert_eq!(
        check_draft(&after, AFTER_CALL, &[r], Shape::Any),
        refused(DROPS_A_COMMENT)
    );
    // A `//!` counts as a comment.
    let r = Replacement {
        range: range(AFTER_CALL, "//! A comment after a call.\n"),
        pieces: Vec::new(),
    };
    assert_eq!(
        check_draft(&after, AFTER_CALL, &[r], Shape::Any),
        refused(DROPS_A_COMMENT)
    );
    // Replacements that overlap.
    let a = Replacement {
        range: range(TWO_CALLS, "g(a) + g"),
        pieces: vec![wrote("g(a) + g")],
    };
    let b = Replacement {
        range: range(TWO_CALLS, "g(b)"),
        pieces: vec![wrote("g(b)")],
    };
    assert_eq!(
        check_draft(&two, TWO_CALLS, &[a, b], Shape::Any),
        refused("the rewrite's replacements overlap")
    );
}

/// The comment check compares texts, so a comment dropped while another
/// is written is refused, and a written one is named as such (D-1401);
/// the shape and a range past the text refuse too.
#[test]
fn check_draft_refuses_comments_and_shape() {
    let after = tree(AFTER_CALL);
    let two = tree(TWO_CALLS);
    // A comment dropped and another written: the texts, not the count.
    let r = Replacement {
        range: range(AFTER_CALL, "g(x) // old"),
        pieces: vec![wrote("g(x) // new")],
    };
    assert_eq!(
        check_draft(&after, AFTER_CALL, &[r], Shape::Any),
        refused(DROPS_A_COMMENT)
    );
    // A written comment is no dropped one.
    let r = Replacement {
        range: range(TWO_CALLS, "g(b)"),
        pieces: vec![kept(TWO_CALLS, "g(b)"), wrote(" // b\n")],
    };
    assert_eq!(
        check_draft(&two, TWO_CALLS, &[r], Shape::Any),
        refused("the rewrite would write a comment")
    );
    // The shape: `g(b)` is no statement.
    let r = Replacement {
        range: range(TWO_CALLS, "g(b)"),
        pieces: vec![kept(TWO_CALLS, "g(b)")],
    };
    assert_eq!(
        check_draft(&two, TWO_CALLS, &[r], Shape::LastInBody),
        refused("the rewritten code is not where it should be")
    );
    // A range past the end of the text.
    let end = size(TWO_CALLS.len());
    let r = Replacement {
        range: TextRange::new(end, end + 1),
        pieces: vec![wrote("g")],
    };
    assert_eq!(
        check_draft(&two, TWO_CALLS, &[r], Shape::Any),
        refused("the rewrite leaves the text")
    );
}

/// Each kept slice lies inside its own replacement, none is kept twice
/// (D-498), and none cuts a token; nor may two tokens join (R-1).
#[test]
fn check_draft_refuses_misplaced_pieces() {
    let two = tree(TWO_CALLS);
    let end = size(TWO_CALLS.len());
    // A kept slice outside its replacement, also past the end of the text.
    let r = Replacement {
        range: range(TWO_CALLS, "g(a)"),
        pieces: vec![kept(TWO_CALLS, "g(b)")],
    };
    assert_eq!(
        check_draft(&two, TWO_CALLS, &[r], Shape::Any),
        refused("the rewrite would keep code from outside what it replaces")
    );
    let r = Replacement {
        range: range(TWO_CALLS, "g(a)"),
        pieces: vec![Piece::Kept(TextRange::new(end + 1, end + 2))],
    };
    assert_eq!(
        check_draft(&two, TWO_CALLS, &[r], Shape::Any),
        refused("the rewrite would keep code from outside what it replaces")
    );
    // The same code kept twice would run twice (D-498).
    let a = Piece::Kept(within(TWO_CALLS, "g(a)", "a"));
    let r = Replacement {
        range: range(TWO_CALLS, "g(a)"),
        pieces: vec![a.clone(), wrote(" + "), a],
    };
    assert_eq!(
        check_draft(&two, TWO_CALLS, &[r], Shape::Any),
        refused("the rewrite would keep the same code twice")
    );
    // A kept slice that cuts a token, though the text comes out the same.
    let comment_tree = tree(COMMENT);
    let cut = within(COMMENT, "double(\n", "dou");
    let r = Replacement {
        range: cut,
        pieces: vec![Piece::Kept(cut)],
    };
    assert_eq!(
        check_draft(&comment_tree, COMMENT, &[r], Shape::Any),
        refused("the rewrite would change a token")
    );
    // A `>>` that closes two lists of a written type is the parser's two
    // `>`, and is no change.
    let join = tree(JOIN);
    let end = TextRange::empty(join.root().text_range().end());
    let r = Replacement {
        range: end,
        pieces: vec![wrote("\nfn g(xs: List<List<Int>>) -> Int {\n  1 >> 2\n}\n")],
    };
    assert!(check_draft(&join, JOIN, &[r], Shape::Any).is_ok());
    // Two tokens that join where the replacement writes nothing.
    let join = tree(JOIN);
    let r = Replacement {
        range: within(JOIN, "a + b\n}", " + "),
        pieces: Vec::new(),
    };
    assert_eq!(
        check_draft(&join, JOIN, &[r], Shape::Any),
        refused("the rewrite would change a token")
    );
}

/// R-2's break must end nothing.
#[test]
fn check_draft_refuses_a_splitting_break() {
    // R-2's break that ends a statement: stage 0 written as a call keeps
    // the stage's comment, and the break leaves `log` alone on its line,
    // so `("called")` would be a statement of its own. Same tokens, same
    // comments, no grammar error.
    let breaks = tree(BREAK);
    let r = Replacement {
        range: range(BREAK, "\"called\"\n  |> log // why"),
        pieces: vec![
            kept(BREAK, "log // why"),
            wrote("("),
            kept(BREAK, "\"called\""),
            wrote(")"),
        ],
    };
    assert_eq!(render(BREAK, &breaks, &r).text, "log // why\n(\"called\")");
    assert_eq!(
        check_draft(&breaks, BREAK, &[r], Shape::Any),
        refused("the rewrite would split code at a comment")
    );
}

/// R-2's break before a `|>` ends nothing, so the draft passes, as that
/// before the `)` of [`render_breaks_after_comment`] does.
#[test]
fn check_draft_keeps_a_break_that_ends_nothing() {
    let tree = tree(BREAK);
    let r = Replacement {
        range: range(BREAK, "\"called\"\n  |> log // why\n  |> finish"),
        pieces: vec![
            kept(BREAK, "\"called\""),
            wrote("\n|> "),
            kept(BREAK, "log // why"),
            wrote("|> finish"),
        ],
    };
    let drafted = check_draft(&tree, BREAK, &[r], Shape::Any).unwrap();
    assert!(applied(BREAK, &drafted).contains("  \"called\"\n|> log // why\n|> finish\n}"));
}

/// G2 plan §1.8: a comment in the replaced range that no kept slice
/// holds is dropped; one that a kept slice holds is not.
#[test]
fn drops_comment_rows() {
    let comment = tree(COMMENT);
    let call = TextRange::new(
        range(COMMENT, "double(\n").start(),
        range(COMMENT, "input\n  )").end(),
    );
    assert!(!drops_comment(
        &comment,
        call,
        &[range(COMMENT, "n, // the input")]
    ));
    assert!(drops_comment(&comment, call, &[range(COMMENT, "n,")]));
    assert!(!drops_comment(&comment, range(COMMENT, "double"), &[]));
    // A replaced range that ends inside a comment cuts it.
    assert!(drops_comment(&comment, range(COMMENT, "n, // the"), &[]));
    let after = tree(AFTER_CALL);
    assert!(drops_comment(
        &after,
        range(AFTER_CALL, "g(x) // old"),
        &[range(AFTER_CALL, "g(x)")]
    ));
}

/// P-1: `Rendered.written` and `Drafted.written` cover the written pieces
/// alone, the second moved by what the edits before them grew; no kept
/// slice is in them.
#[test]
fn render_written_ranges() {
    let tree = tree(TWO_CALLS);
    let first = Replacement {
        range: range(TWO_CALLS, "g(a)"),
        pieces: vec![Piece::Kept(within(TWO_CALLS, "g(a)", "a")), wrote(" |> g")],
    };
    let second = Replacement {
        range: range(TWO_CALLS, "g(b)"),
        pieces: vec![Piece::Kept(within(TWO_CALLS, "g(b)", "b")), wrote(" |> g")],
    };
    let out = render(TWO_CALLS, &tree, &first);
    assert_eq!(out.text, "a |> g");
    assert_eq!(out.written, [TextRange::new(1, 6)]);
    // Written pieces that touch share one range, so an error over both is
    // in written text.
    let split = Replacement {
        range: first.range,
        pieces: vec![
            Piece::Kept(within(TWO_CALLS, "g(a)", "a")),
            wrote(" |> "),
            wrote("g"),
        ],
    };
    assert_eq!(
        render(TWO_CALLS, &tree, &split).written,
        [TextRange::new(1, 6)]
    );
    // Listed in reverse: the draft sorts them.
    let drafted = check_draft(&tree, TWO_CALLS, &[second, first], Shape::Any).unwrap();
    let a = range(TWO_CALLS, "g(a)").start();
    let b = range(TWO_CALLS, "g(b)").start();
    // "a |> g" is two bytes longer than "g(a)".
    assert_eq!(
        drafted.written,
        [
            TextRange::new(a + 1, a + 6),
            TextRange::new(b + 2 + 1, b + 2 + 6)
        ]
    );
    let new = applied(TWO_CALLS, &drafted);
    assert!(new.contains("  a |> g + b |> g\n"));
    for written in &drafted.written {
        assert_eq!(written.slice(&new), Some(" |> g"));
    }
    // The kept slices, `a` and `b`, lie outside every written range.
    for (kept, name) in [(a, "a"), (b + 2, "b")] {
        assert_eq!(TextRange::at(kept, 1).slice(&new), Some(name));
        assert!(drafted.written.iter().all(|w| !w.contains(kept)));
    }
}

/// D-2161's whole-file check: W0015 counted before and after, by syntax
/// validation itself.
#[test]
fn nested_calls_are_counted_before_and_after() {
    let text = "//! Calls three deep.

fn k(a: Int) -> Int {
  a
}

fn f(a: Int) -> Int {
  k(k(k(a)))
}
";
    let tree = tree(text);
    assert_eq!(nested_calls(&tree), 0);
    let inner = within(text, "k(k(k(a)))", "k(a)");
    assert!(adds_nested_calls(
        &tree,
        text,
        &[(inner, "k(k(a))".to_owned())]
    ));
    assert!(!adds_nested_calls(&tree, text, &[(inner, "a".to_owned())]));
}
