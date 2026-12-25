//! Unit tests of the layout of refined aliases: the `where` condition on
//! the alias's line when it fits, and otherwise at the start of the next
//! line one level deeper, never printed verbatim (D-2549, D-2676).

use super::{coverage, format_source};

/// `text` formatted at `width`, checked to be idempotent and to print no
/// node verbatim.
#[track_caller]
fn fmt_at(text: &str, width: usize) -> String {
    let once = format_source(text, width).unwrap();
    let twice = format_source(&once, width).unwrap();
    assert_eq!(once, twice, "not idempotent");
    let c = coverage(text, width).unwrap();
    assert!(
        c.verbatim.is_empty() && c.verbatim_items == 0,
        "verbatim: {:?}, {} item(s)",
        c.verbatim,
        c.verbatim_items
    );
    once
}

/// Checks a whole file formatted at a narrow and a wide width.
#[track_caller]
fn file(src: &str, narrow: (usize, &str), wide: &str) {
    assert_eq!(fmt_at(src, narrow.0), narrow.1, "at {}", narrow.0);
    assert_eq!(fmt_at(src, 100), wide, "at 100");
}

#[test]
fn fmt_refinement_stays_on_the_line_when_it_fits() {
    let src = "pub type Port = Int\n    where   p =>  p > 0 && p < 65_536\n";
    let wide = "pub type Port = Int where p => p > 0 && p < 65_536\n";
    let narrow = "pub type Port = Int\n  where p => p > 0 && p < 65_536\n";
    file(src, (40, narrow), wide);
}

#[test]
fn fmt_refinement_with_type_parameters_and_a_message() {
    let src = "type NonEmpty<T> = List<T> where items => !list::is_empty(items) as \"empty\"\n";
    let narrow =
        "type NonEmpty<T> = List<T>\n  where items => !list::is_empty(items) as \"empty\"\n";
    file(src, (60, narrow), src);
}

#[test]
fn fmt_refinement_long_condition_breaks_as_an_expression() {
    // As a contract clause's condition does (D-2585).
    let src = "type Fraction = Float where f => f >= 0.0 && f <= 1.0 && f != 0.5\n";
    let narrow = "type Fraction = Float\n  where f => f >= 0.0\n    && f <= 1.0\n    && f != 0.5\n";
    file(src, (24, narrow), src);
}

#[test]
fn fmt_refinement_after_a_comment_starts_its_line() {
    // D-1160: the comment keeps its place, and the condition goes on the
    // next line even where it would fit.
    let src = "type Port = Int // a port\nwhere p => p > 0\n\ntype Low = Int\n  // small\n  where \
               l => l < 10\n";
    let out = "type Port = Int // a port\n  where p => p > 0\n\ntype Low = Int\n  // small\n  where \
               l => l < 10\n";
    file(src, (40, out), out);
}
