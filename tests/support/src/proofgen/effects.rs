//! Functions of a type's own that give another result at each call, since each
//! takes a number from a channel (D-3091), and values of std that are equal and
//! not the same (D-3092).

use super::{COUNTS, Module};

const TOKENS: &[&str] = &["effects::tok(0)", "effects::tok(1)"];

pub(super) fn effects(m: &mut Module) {
    let period = m.pick(&["2", "3", "5"]);
    m.item(&format!(
        "pub type Tok {{\n  n: Int,\n  ticks: channel::Receiver<Int>,\n}}\n\n\
         pub fn tok(n: Int) -> Tok {{\n  Tok {{ n: n, ticks: low::ticks() }}\n}}\n\n\
         pub fn show(t: Tok) -> String {{\n  let n = t.n\n  let k = low::tick(t.ticks) / {period}\n  \
         \"T{{n}}:{{k}}\"\n}}\n\n\
         pub fn compare(a: Tok, b: Tok) -> Order {{\n  \
         int::compare(low::tick(a.ticks) % {period}, low::tick(b.ticks) % {period})\n}}"
    ));
    // Each says of a call that it gives what another call gives.
    let claims = [
        (
            "maps",
            "  let xs = list::map([1, 2], fn(_i) { \"{t}\" })\n  \
             let r = list::get(xs, 0) == list::get(xs, 1)\n  r",
        ),
        (
            "finds",
            "  let s = \"{t}\"\n  let a = list::any([1], fn(_i) { \"{t}\" == s })\n  \
             let b = list::any([1], fn(_i) { \"{t}\" == s })\n  a == b",
        ),
        (
            "ranks",
            "  let xs = list::map([1, 2], fn(_i) { t < t })\n  \
             let r = list::get(xs, 0) == list::get(xs, 1)\n  r",
        ),
        (
            "sifts",
            "  let xs = list::filter([1, 2], fn(_i) { t <= t })\n  \
             list::length(xs) != 1",
        ),
    ];
    m.item(
        "fn same<T: Show>(t: T) -> Bool\n  ensures r => r\n{\n  \
         let xs = list::map([1, 2], fn(_i) { \"{t}\" })\n  \
         let r = list::get(xs, 0) == list::get(xs, 1)\n  r\n}",
    );
    let text = "fn sames(t: Tok) -> Bool {\n  same(t)\n}";
    m.function("sames", text, &[TOKENS]);
    for (name, body) in claims {
        let text = format!("fn {name}(t: Tok) -> Bool\n  ensures r => r\n{{\n{body}\n}}");
        m.function(name, &text, &[TOKENS]);
    }
}

/// Heaps of a type whose order does not tell all its values apart: two with the
/// same elements are equal and may give another one first.
pub(super) fn heaps(m: &mut Module) {
    m.item(
        "type Job {\n  rank: Int,\n  id: Int,\n}\n\n\
         fn compare(a: Job, b: Job) -> Order {\n  int::compare(a.rank, b.rank)\n}",
    );
    let (first, second) = (m.small(), m.small());
    m.item(&format!(
        "fn both(a: Int, b: Int) -> heap::Heap<Job> {{\n  \
         let one = heap::push(heap::new_min(), Job {{ rank: {first}, id: a }})\n  \
         heap::push(one, Job {{ rank: {second}, id: b }})\n}}"
    ));
    let claims = [
        ("peeks", "heap::peek(a) == heap::peek(b)"),
        ("sizes", "heap::size(a) == heap::size(b)"),
    ];
    for (name, claim) in claims {
        let text = format!(
            "fn {name}(n: Int, k: Int) -> Bool\n  ensures r => r\n{{\n  \
             let a = both(n, k)\n  let b = both(k, n)\n  \
             case a == b {{\n    True => {claim}\n    False => True\n  }}\n}}"
        );
        m.function(name, &text, &[COUNTS, COUNTS]);
    }
}
