use std::sync::Arc;

use super::*;

/// The examples of `text`, the module `app::prices`: each one's name with its
/// generated module, and the diagnostics.
fn examples(wanted: Wanted, text: &str) -> (Vec<(String, String)>, String) {
    let mut sources = SourceMap::new();
    let file = sources.add_file("src/prices.cheby", text).unwrap();
    let parsed = cheby_syntax::parse(file, Arc::from(text));
    let path = ModulePath::root("app").child("prices");
    let mut found = Examples::wanting(wanted);
    let mut diagnostics = Vec::new();
    found
        .of_module(
            (&path, &path),
            file,
            Some(parsed.tree()),
            &mut BTreeSet::new(),
            &mut sources,
            &mut diagnostics,
            &|_, _| false,
        )
        .unwrap();
    let mut all: Vec<&Example> = found.all.values().collect();
    all.sort_by_key(|one| one.order);
    let shown = all
        .iter()
        .map(|one| {
            let text = one
                .file
                .and_then(|file| sources.file(file))
                .map_or(String::new(), |file| file.text().to_owned());
            (one.name.clone(), text)
        })
        .collect();
    (shown, cheby_diag::render_all(&diagnostics, &sources))
}

/// The one generated module of a function's example with the lines `code`.
fn generated(code: &str) -> String {
    let mut text = "/// ```cheby\n".to_owned();
    for line in code.lines() {
        text.push_str("/// ");
        text.push_str(line);
        text.push('\n');
    }
    text.push_str("/// ```\npub fn total() -> Int {\n  0\n}\n");
    let (mut all, rendered) = examples(Wanted::Compiling, &text);
    assert_eq!(rendered, "");
    assert_eq!(all.len(), 1);
    all.remove(0).1
}

#[test]
fn fences() {
    let run = |info: &str| parse_fence(info).map(|fence| fence.map(|fence| fence.run));
    assert_eq!(parse_fence(""), Ok(Some(Fence::default())));
    assert_eq!(parse_fence("cheby"), Ok(Some(Fence::default())));
    assert_eq!(run("cheby no_run"), Ok(Some(Run::NoRun)));
    assert_eq!(run("cheby,no_run"), Ok(Some(Run::NoRun)));
    assert_eq!(run("should_panic"), Ok(Some(Run::ShouldPanic)));
    assert_eq!(run("compile_fail"), Ok(Some(Run::CompileFail)));
    assert_eq!(run("ignore"), Ok(Some(Run::Ignored)));
    for other in ["text", "json", "js", "native", "Cheby", "rust no_run"] {
        assert_eq!(run(other), Ok(None), "{other}");
    }
    let targets = |info: &str| parse_fence(info).unwrap().unwrap().targets;
    assert_eq!(targets("cheby js"), Targets::NONE.with(Target::Js));
    assert_eq!(
        targets("cheby native no_run"),
        Targets::NONE.with(Target::Native)
    );
    assert_eq!(targets("cheby native js"), Targets::ALL);
    assert_eq!(
        run("cheby no-run"),
        Err("unknown word `no-run` in the tag of an example".to_owned())
    );
    assert_eq!(
        run("cheby ignore no_run"),
        Err("an example cannot be both `ignore` and `no_run`".to_owned())
    );
}

#[test]
fn statements_go_into_a_test_block() {
    assert_eq!(
        generated("assert prices::total() == 0"),
        "import app::prices\ntest \"doc total\" {\nassert prices::total() == 0\n}\n"
    );
    assert_eq!(
        generated(
            "import std::int\n\ntype Pair {\n  Pair(Int),\n}\n\nlet a = Pair(1)\nassert a == a"
        ),
        "import app::prices\nimport std::int\n\ntype Pair {\n  Pair(Int),\n}\n\n\
         test \"doc total\" {\nlet a = Pair(1)\nassert a == a\n}\n"
    );
    // Items alone need no block.
    assert_eq!(
        generated("test \"own\" {\n  assert prices::total() == 0\n}"),
        "import app::prices\ntest \"own\" {\n  assert prices::total() == 0\n}\n"
    );
}

/// A function without all its types can only be a local one.
#[test]
fn a_local_function_starts_the_statements() {
    assert_eq!(
        generated("fn twice(n) {\n  n * 2\n}\nassert twice(1) == 2"),
        "import app::prices\ntest \"doc total\" {\nfn twice(n) {\n  n * 2\n}\n\
         assert twice(1) == 2\n}\n"
    );
    assert_eq!(
        generated("fn twice(n: Int) -> Int {\n  n * 2\n}\nassert twice(1) == 2"),
        "import app::prices\nfn twice(n: Int) -> Int {\n  n * 2\n}\n\
         test \"doc total\" {\nassert twice(1) == 2\n}\n"
    );
}

/// An example that imports the module, or another under its name, gets no
/// second import.
#[test]
fn an_import_of_the_module_is_the_examples_own() {
    for import in [
        "import app::prices",
        "import app::prices as p",
        "import std::int as prices",
    ] {
        let made = generated(&format!("{import}\n\nassert True"));
        assert!(made.starts_with(&format!("{import}\n")), "{made}");
        assert_eq!(made.matches("import ").count(), 1, "{made}");
    }
}

#[test]
fn names_count_every_block_and_leave_out_those_of_tests() {
    let text = "//! ```\n//! assert True\n//! ```

/// ```
/// assert True
/// ```
///
/// ```cheby ignore
/// no code
/// ```
///
/// ```text
/// no example
/// ```
///
/// ```cheby compile_fail
/// let = 1
/// ```
///
/// ~~~
/// assert True
/// ~~~
pub fn total() -> Int {
  0
}

pub exposed type Shape {
  /// ```
  /// assert True
  /// ```
  Circle {
    /// ```
    /// assert True
    /// ```
    radius: Int,
  },
}

pub interface Sized {
  /// ```
  /// assert True
  /// ```
  fn size(value: Self) -> Int
}

test \"doc total\" {
  assert total() == 0
}
";
    let names = |wanted| -> Vec<(String, bool)> {
        let (all, rendered) = examples(wanted, text);
        assert_eq!(rendered, "");
        all.into_iter()
            .map(|(name, text)| (name, !text.is_empty()))
            .collect()
    };
    let expected = [
        ("doc", true),
        ("doc total 2", true),
        ("doc total 4", false),
        ("doc total 5", true),
        ("doc Shape::Circle", true),
        ("doc Shape::Circle::radius", true),
        ("doc Sized::size", true),
    ];
    let compiling: Vec<(String, bool)> = expected
        .iter()
        .map(|&(name, made)| (name.to_owned(), made))
        .collect();
    assert_eq!(names(Wanted::Compiling), compiling);
    let failing: Vec<(String, bool)> = expected
        .iter()
        .map(|&(name, made)| (name.to_owned(), !made))
        .collect();
    assert_eq!(names(Wanted::Failing), failing);
}

/// A syntax error is shown at its line and column in the doc comment, also in
/// a list, where the code stands further right.
#[test]
fn errors_are_at_the_doc_comments_lines() {
    let text = "/// Adds.
///
/// - Here:
///
///   ```cheby
///   let a = 1
///   let = 2
///   ```
pub fn total() -> Int {
  0
}
";
    let (_, rendered) = examples(Wanted::Compiling, text);
    assert!(
        rendered.contains("\n --> src/prices.cheby:7:11\n"),
        "{rendered}"
    );
    assert!(rendered.contains("\n7 | let = 2\n"), "{rendered}");
}

#[test]
fn a_brief_has_the_text_and_one_example() {
    let block = |tag: &str, code: &str| format!("```{tag}\n{code}\n```");
    let docs = format!(
        "Adds.\n\n{}\n\nMore of it.\n\nWith items:\n\n{}\n\n# Panics\n\nNever.\n\n\
         # Examples\n\n{}\n\n## Deep\n\n{}\n\n{}\n",
        block("cheby", "first()"),
        block("", "second()"),
        block("cheby should_panic", "third()"),
        block("no_run", "fourth()"),
        block("text", "# Examples"),
    );
    let (text, left_out) = brief(&docs, true);
    assert_eq!(
        text,
        "Adds.\n\n```cheby\nfirst()\n```\n\nMore of it.\n\n# Panics\n\nNever.\n\n\
         # Examples\n\n## Deep\n\n```text\n# Examples\n```"
    );
    assert_eq!(left_out, 3);
    let (text, left_out) = brief(&docs, false);
    assert!(!text.contains("first()"), "{text}");
    assert_eq!(left_out, 4);
    // Text without an example stays as it is.
    assert_eq!(
        brief("One:\n\nTwo.\n", true),
        ("One:\n\nTwo.".to_owned(), 0)
    );
    assert_eq!(brief("", true), (String::new(), 0));
}

/// A long example and one that shows a mistake are not the one to show.
#[test]
fn a_brief_takes_the_first_short_example_that_compiles() {
    let long = "line()\n".repeat(BRIEF_LINES.saturating_add(1));
    let docs = format!(
        "Adds.\n\n```\n{long}```\n\n```cheby compile_fail\nbad()\n```\n\n\
         ```\ngood()\n```\n"
    );
    assert_eq!(
        brief(&docs, true),
        ("Adds.\n\n```\ngood()\n```".to_owned(), 2)
    );
    let only_long = format!("# Examples\n\n```\n{long}```\n");
    assert_eq!(brief(&only_long, true), (String::new(), 1));
    // In a list, the lines of the block go and the item stays.
    assert_eq!(
        brief("- Here.\n\n  ```\n  one()\n  ```\n- There.\n", false),
        ("- Here.\n\n- There.".to_owned(), 1)
    );
    // An item that only leads in to the block goes with it.
    assert_eq!(
        brief("- Here:\n\n  ```\n  one()\n  ```\n- There.\n", false),
        ("- There.".to_owned(), 1)
    );
}
