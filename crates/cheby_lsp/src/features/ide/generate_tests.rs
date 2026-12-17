//! Tests of `generate` (D-2421): the parameters, the result and the place
//! of a function that a call asks for. Front end only, so they run on
//! Windows too (D-1516).

use cheby_driver::analysis::TextRange;

use super::{provide, resolve, title};
use crate::features::ide::actions::formatted;
use crate::features::ide::habits::check_rewrite;
use crate::features::ide::habits::tests::case;
use crate::features::ide::rewrite::applied;

/// The text of `main.cheby`, or of the file an edit names, after the fix
/// for the function `name`, with no new error where it wrote. `None` when
/// the fix is not offered.
fn generated(test: &str, files: &[(&str, &str)], name: &str) -> Option<String> {
    let case = case(test, files);
    case.with(&[], |cx| {
        let report = cx.report.expect("a report");
        let diagnostics: Vec<_> = report.diagnostics.iter().enumerate().collect();
        let action = provide(cx, TextRange::empty(0), &diagnostics)
            .into_iter()
            .find(|action| action.title == title(name))?;
        let range = report
            .diagnostics
            .iter()
            .find(|d| d.message.contains(name))
            .and_then(|d| d.range)
            .expect("the diagnostic");
        let edits = resolve(cx, range, &action.data.expect("an id")).expect("the edits");
        let path = edits[0].path.clone();
        let snapshot = &cx.analyzed.snapshot;
        let file = snapshot.file_of(&path).unwrap();
        let source = snapshot.source(file).unwrap().text();
        if cx.path() == Some(path.as_path()) {
            assert!(check_rewrite(cx.analyzed, &edits).is_ok(), "{edits:?}");
        }
        let edits = formatted(source, &path, Some("app"), edits, false, cx.cancel);
        let edits: Vec<_> = edits
            .into_iter()
            .map(|edit| (edit.range, edit.replacement))
            .collect();
        let new = applied(source, &edits).unwrap();
        assert_eq!(
            cheby_fmt::format_source(&new, cheby_fmt::WIDTH).expect("the text formats"),
            new
        );
        Some(new)
    })
}

/// The module after the fix for `area` is `text` with `added` after `f`.
#[track_caller]
fn adds(name: &str, items: &str, added: &str) {
    let module = format!("//! A call of nothing.\n\n{items}");
    assert_eq!(
        generated(name, &[("main.cheby", &module)], "area").as_deref(),
        Some(format!("{module}\n{added}").as_str()),
        "{module}"
    );
}

/// Arguments give the parameters, and the place of the call the result.
#[test]
fn from_a_call() {
    adds(
        "generate_call",
        "fn f(width: Int) -> Float {
  area(width, 2, \"m\")
}
",
        "fn area(width: Int, int_value: Int, string_value: String) -> Float {
  todo
}
",
    );
    adds(
        "generate_nil",
        "fn f(width: Int) {
  area(width)
  Nil
}
",
        "fn area(width: Int) {
  todo
}
",
    );
    adds(
        "generate_let",
        "fn g(n: Int) -> Int {
  n
}

fn f() -> Int {
  let size = area()
  g(size)
}
",
        "fn area() -> Int {
  todo
}
",
    );
}

/// The value of a pipe is the argument of a bare stage, or fills the hole.
#[test]
fn from_a_pipe() {
    adds(
        "generate_pipe",
        "fn f(width: Int) -> Int {
  width
  |> area
}
",
        "fn area(width: Int) -> Int {
  todo
}
",
    );
    adds(
        "generate_pipe_hole",
        "fn f(width: Int) -> Int {
  width
  |> area(True, _)
}
",
        "fn area(bool_value: Bool, width: Int) -> Int {
  todo
}
",
    );
}

/// Type parameters come along in the call's own module.
#[test]
fn with_type_parameters() {
    adds(
        "generate_generic",
        "fn f<T: Show>(value: T) -> List<T> {
  area(value)
}
",
        "fn area<T: Show>(value: T) -> List<T> {
  todo
}
",
    );
}

/// A name in another module of the package goes to that module's end.
#[test]
fn in_another_module() {
    let main = "//! A call of another module.\n\nimport app::shape\n\nfn f(width: Int) -> Int {\n  shape::area(width)\n}\n";
    let shape = "//! Shapes.\n\nfn side() -> Int {\n  1\n}\n";
    assert_eq!(
        generated(
            "generate_module",
            &[("main.cheby", main), ("shape.cheby", shape)],
            "area"
        ),
        Some(format!(
            "{shape}\nfn area(width: Int) -> Int {{\n  todo\n}}\n"
        ))
    );
}

/// A name that is no call, a capture, an argument of no known type, a
/// module of std, and a name a local elsewhere has offer nothing.
#[test]
fn not_offered_for() {
    for (n, text) in [
        "fn f() -> Int {\n  area\n}\n",
        "fn f() -> fn(Int) -> Int {\n  area(1, _)\n}\n",
        "fn f() -> Int {\n  area(other)\n}\n",
        "import std::list\n\nfn f() -> Int {\n  list::area(1)\n}\n",
        "fn f() -> Int {\n  area(1)\n}\n\nfn g() -> Int {\n  let area = 1\n  area\n}\n",
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("//! A call of nothing.\n\n{text}");
        assert_eq!(
            generated(
                &format!("generate_none_{n}"),
                &[("main.cheby", &text)],
                "area"
            ),
            None,
            "{text}"
        );
    }
}

/// A passed name that is the function's own gets another one (E0044).
#[test]
fn a_parameter_is_not_named_as_the_function() {
    adds(
        "generate_own_name",
        "fn f(shape: (Int, Int)) -> Int {
  let (area_of, _) = shape
  area(area_of) + area_of
}
",
        "fn area(area_of: Int) -> Int {
  todo
}
",
    );
    adds(
        "generate_own_name_field",
        "type Shape {
  area: Int,
}

fn f(shape: Shape) -> Int {
  area(shape.area)
}
",
        "fn area(area_value: Int) -> Int {
  todo
}
",
    );
}
