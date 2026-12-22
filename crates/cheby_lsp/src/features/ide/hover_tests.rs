//! Tests of hover: each row of F §1.8 and X §2.1 on clean text, a type
//! error and a grammar error. Each test runs only the front end, so it
//! runs on Windows too (D-1516).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use std::collections::BTreeMap;
use std::fmt::Write as _;

use cheby_driver::analysis::{
    Globals, Hash128, ModulePath, Overlay, OverlayFile, PackageKind, Session, SessionConfig,
    StdBase, StdIndex, Symbol, SymbolNs, codes, normalized_key,
};

use super::{
    HoverText, StdDocs, cheby_fences, fenced, fits_header, hover, inline_code, popup_docs,
    show_initializer, source, unfenced, value_block, written_initializer,
};
use crate::features::Analyzed;
use crate::features::ide::checkout_tests::Checkout;
use crate::server::ConstValues;

/// A package in a fresh temporary directory, removed on drop.
pub(crate) struct Temp(pub PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Temp {
    /// The package `app` with these files under `src/`.
    pub(crate) fn package(name: &str, files: &[(&str, &str)]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("cheby_lsp_hover_{}_{name}_{n}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("cheby.toml"),
            "name = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        for (path, text) in files {
            std::fs::write(dir.join("src").join(path), text).unwrap();
        }
        Self(std::path::absolute(dir).unwrap())
    }

    /// The absolute path of `src/<file>`.
    pub(crate) fn src(&self, file: &str) -> PathBuf {
        self.0.join("src").join(file)
    }
}

/// One Q run of `root` with `open` as open documents, as the server runs
/// it.
pub(crate) fn analyze(root: &Path, open: &[(PathBuf, &str)]) -> Analyzed {
    let mut session = Session::new(SessionConfig {
        root: root.to_path_buf(),
        kind: PackageKind::Package,
        target: None,
        globals: Arc::new(Globals::new()),
    });
    let overlay = Overlay {
        files: open
            .iter()
            .map(|(path, text)| {
                let file = OverlayFile {
                    text: Arc::from(*text),
                    version: 1,
                    stamp: 1,
                };
                (path.clone(), file)
            })
            .collect(),
    };
    let live = session.analyze_live(&overlay).expect("a run");
    Analyzed::new(live.snapshot.expect("a snapshot"))
}

/// The offset of the `|` in `needle`, which must occur once in `text`
/// with the `|` removed.
fn offset_of(text: &str, needle: &str) -> u32 {
    let bar = needle.find('|').expect("a cursor");
    let plain = needle.replace('|', "");
    let at = text
        .find(&plain)
        .unwrap_or_else(|| panic!("`{plain}` in the text"));
    assert_eq!(text.matches(&plain).count(), 1, "`{plain}` occurs once");
    u32::try_from(at.checked_add(bar).unwrap()).unwrap()
}

/// The hover at the `|` of `needle` in `path`, whose text is `text`.
fn at(
    analyzed: &Analyzed,
    path: &Path,
    text: &str,
    needle: &str,
    std: Option<&StdIndex>,
) -> Option<HoverText> {
    let doc = source(&analyzed.snapshot, path).expect("the document");
    assert_eq!(doc.text, text);
    hover(analyzed, &doc, offset_of(text, needle), std.into(), None)
}

const GEO: &str = r#"//! Points on a plane.
//!
//! A second paragraph.

/// A point.
pub exposed type Point {
  /// Across.
  x: Int,
  y: Int,
}

/// Adds two points.
pub fn add(a: Point, b: Point) -> Point {
  Point { x: a.x + b.x, y: a.y + b.y }
}

/// Shows a point.
///
/// ```
/// show(p)
/// ```
pub fn show(p: Point) -> String {
  "({p.x}, {p.y})"
}
"#;

const MAIN: &str = r#"//! The app.

import std::list

import app::geo

/// Something that can be doubled.
interface Twice: Show {
  fn twice(value: Self) -> Self
}

/// The first of `xs`, or `fallback`.
fn first_or<T: Show>(xs: List<T>, fallback: T) -> T {
  case xs {
    [head, ..] => head
    [] => fallback
  }
}

fn plus(a: Int, b: Int) -> Int {
  a + b
}

fn total(n: Int) -> Int {
  todo
}

fn main() {
  let start = geo::Point { x: 1, y: 2 }
  let x = 3
  let other = geo::Point { x, y: 4 }
  let sum = start + other
  let label = "{sum}"
  let across = sum.x
  let shown = [start, other] |> list::map(_, geo::show)
  let bigger = list::map([1, 2], plus(_, 1))
  let picked = first_or([start], other)
  assert label == "" && across == x && shown == [] && bigger == [] && picked == sum
  assert total(1) == 0
}
"#;

/// `MAIN` with `edit` replacing `from`.
fn edited(from: &str, edit: &str) -> String {
    assert_eq!(MAIN.matches(from).count(), 1, "`{from}` occurs once");
    MAIN.replace(from, edit)
}

/// The rendered hover at `needle` of `main` in a package with `GEO`.
fn hovers(main: &str, needles: &[&str], std: Option<&StdIndex>) -> Vec<Option<String>> {
    let temp = Temp::package("rows", &[("geo.cheby", GEO), ("main.cheby", main)]);
    let path = temp.src("main.cheby");
    let analyzed = analyze(&temp.0, &[(path.clone(), main)]);
    needles
        .iter()
        .map(|needle| at(&analyzed, &path, main, needle, std).map(|h| h.render(true)))
        .collect()
}

/// A code block of Markdown.
fn code(text: &str) -> String {
    format!("```cheby\n{text}\n```")
}

/// The rows every state answers the same way: names outside the edit.
const STABLE: &[(&str, &str)] = &[
    ("let st|art =", "```cheby\nlet start: geo::Point\n```"),
    (
        "fn first_or<T: Show>(x|s: List<T>",
        "```cheby\n(parameter) xs: List<T>\n```",
    ),
    (
        "fn first_or<|T: Show>",
        "```cheby\nT: Show\n```\n\n---\n\nType parameter of `first_or`.",
    ),
    (
        "fn twice(value: Se|lf)",
        "```cheby\nSelf\n```\n\n---\n\nThe type that satisfies `Twice`.",
    ),
    (
        "import app::g|eo",
        "```cheby\nimport app::geo\n```\n\n---\n\nPoints on a plane.",
    ),
    ("  t|odo", "```cheby\nInt\n```"),
    ("[head, ..] => he|ad", "```cheby\nlet head: T\n```"),
];

fn check_stable(main: &str) {
    let needles: Vec<&str> = STABLE.iter().map(|(n, _)| *n).collect();
    let got = hovers(main, &needles, None);
    for ((needle, want), got) in STABLE.iter().zip(got) {
        assert_eq!(got.as_deref(), Some(*want), "at `{needle}`");
    }
}

#[test]
fn rows_on_clean_text() {
    check_stable(MAIN);
    let rows: &[(&str, Option<String>)] = &[
        // An item at a use, with its module and docs.
        (
            "let sum = start + oth|er",
            Some(code("let other: geo::Point")),
        ),
        (
            "let across = sum.|x",
            Some(format!(
                "{}\n\n---\n\nField of `geo::Point`.\n\n---\n\nAcross.",
                code("x: Int")
            )),
        ),
        // A punned field shows the local, with the field as a note.
        (
            "geo::Point { |x, y: 4 }",
            Some(format!(
                "{}\n\n---\n\nAlso the field `x` of `geo::Point`.",
                code("let x: Int")
            )),
        ),
        // The operator calls `geo::add` (§8.7).
        (
            "start |+ other",
            Some(format!(
                "{}\n\n---\n\n`+` calls this function.\n\nDefined in `app::geo`.\n\n---\n\nAdds two points.",
                code("pub fn add(a: geo::Point, b: geo::Point) -> geo::Point")
            )),
        ),
        // `{sum}` calls `geo::show`, and a bare fence becomes Cheby.
        (
            "\"|{sum}\"",
            Some(format!(
                "{}\n\n---\n\nThis interpolation calls this function.\n\nDefined in `app::geo`.\n\n---\n\nShows a point.\n\n```cheby\nshow(p)\n```",
                code("pub fn show(p: geo::Point) -> String")
            )),
        ),
        // A generic function at a call: declared, then instantiated.
        (
            "let picked = first|_or(",
            Some(format!(
                "{}\n\n---\n\nDefined in `app`.\n\n---\n\nThe first of `xs`, or `fallback`.",
                [
                    code("fn first_or<T: Show>(xs: List<T>, fallback: T) -> T"),
                    code("fn(List<geo::Point>, geo::Point) -> geo::Point"),
                ]
                .join("\n")
            )),
        ),
        // Holes: a pipe stage's and a capture's.
        (
            "list::map(|_, geo::show)",
            Some(format!(
                "{}\n\n---\n\n`_` is filled with a value of this type.",
                code("List<geo::Point>")
            )),
        ),
        (
            "plus(|_, 1)",
            Some(format!(
                "{}\n\n---\n\n`_` is filled with a value of this type.",
                code("Int")
            )),
        ),
        // A literal and a keyword.
        ("let x = |3", Some(code("Int"))),
        ("|let x = 3", None),
        // `==` is built in (D-047).
        (
            "label |== \"\"",
            Some("`==` is built in and compares structurally.".to_owned()),
        ),
    ];
    let needles: Vec<&str> = rows.iter().map(|(n, _)| *n).collect();
    let got = hovers(MAIN, &needles, None);
    for ((needle, want), got) in rows.iter().zip(got) {
        assert_eq!(&got, want, "at `{needle}`");
    }
}

#[test]
fn rows_with_a_type_error() {
    let main = edited(
        "  let label = \"{sum}\"\n",
        "  let label = \"{sum}\"\n  let wrong: Int = sum\n",
    );
    check_stable(&main);
    let got = hovers(
        &main,
        &[
            "let wrong: Int = s|um",
            "let picked = first|_or(",
            "let across = sum.|x",
        ],
        None,
    );
    assert_eq!(
        got[0].as_deref(),
        Some(
            format!(
                "{}\n\n---\n\nExpected `Int`, found `geo::Point`.",
                code("let sum: geo::Point")
            )
            .as_str()
        )
    );
    assert!(
        got[1]
            .as_deref()
            .is_some_and(|h| h.contains(&code("fn(List<geo::Point>, geo::Point) -> geo::Point")))
    );
    assert!(
        got[2]
            .as_deref()
            .is_some_and(|h| h.starts_with(&code("x: Int")))
    );
}

#[test]
fn rows_with_a_grammar_error() {
    let main = edited(
        "  assert total(1) == 0\n",
        "  assert total(1) == 0\n  let broken = sum.\n",
    );
    check_stable(&main);
    let got = hovers(
        &main,
        &[
            "let broken = s|um.",
            "let picked = first|_or(",
            "list::map(|_, geo::show)",
        ],
        None,
    );
    assert_eq!(
        got[0].as_deref(),
        Some(code("let sum: geo::Point").as_str())
    );
    assert!(
        got[1]
            .as_deref()
            .is_some_and(|h| h.contains(&code("fn(List<geo::Point>, geo::Point) -> geo::Point")))
    );
    assert!(
        got[2]
            .as_deref()
            .is_some_and(|h| h.starts_with(&code("List<geo::Point>")))
    );
}

#[test]
fn a_name_in_an_error_node_falls_back_to_the_local() {
    // `(sum` never closes, so `sum` sits where nothing is resolved, and
    // the local in scope with its text answers (F §1.8).
    let main = edited(
        "  assert total(1) == 0\n",
        "  assert total(1) == 0\n  let c = ) sum\n",
    );
    let got = hovers(&main, &["let c = ) s|um"], None);
    assert_eq!(
        got[0].as_deref(),
        Some(code("let sum: geo::Point").as_str())
    );
}

#[test]
fn a_name_that_cannot_be_a_local_has_no_fallback() {
    // `q` has no known type, so its fields are unplaced, and so are the
    // later segments of paths that do not resolve. None of them can name
    // the local `x` in scope (F §1.8). Nor is `z`, which `geo::Point`
    // does not declare, a field of it.
    let main = edited(
        "  assert total(1) == 0\n",
        "  assert total(1) == 0\n  let q = mystery(start)\n  let r1 = q.x\n  \
         let r2 = list::x\n  let r3 = nope::x\n  let r4 = \"{q.x}\"\n  let r5 = start.z\n",
    );
    let got = hovers(
        &main,
        &[
            "let r1 = q.|x",
            "let r2 = list::|x",
            "let r3 = nope::|x",
            "let r4 = \"{q.|x}",
            "let r5 = start.|z",
        ],
        None,
    );
    assert_eq!(got, vec![None, None, None, None, None]);
}

#[test]
fn std_docs_come_from_the_std_index() {
    let base = StdBase::build(Arc::new(Globals::new())).expect("std checks");
    let got = hovers(
        MAIN,
        &["import std::l|ist", "let bigger = list::m|ap("],
        Some(base.index()),
    );
    let module = got[0].as_deref().expect("a module hover");
    assert!(module.starts_with(&code("import std::list")), "{module}");
    assert!(
        module.contains("\n\n---\n\n"),
        "the module's docs: {module}"
    );
    let map = got[1].as_deref().expect("an item hover");
    assert!(map.starts_with("```cheby\npub fn map<T, U>("), "{map}");
    assert!(
        map.contains(&code("fn(List<Int>, fn(Int) -> Int) -> List<Int>")),
        "{map}"
    );
    assert!(map.contains("Defined in `std::list`."), "{map}");
    assert!(
        map.matches("\n\n---\n\n").count() == 2,
        "docs follow: {map}"
    );
}

#[test]
fn bare_fences_become_cheby() {
    let docs = "Text.\n\n```\nlet x = 1\n```\n\n```text\nplain\n```\n  ```\n  y\n  ```";
    assert_eq!(
        cheby_fences(docs),
        "Text.\n\n```cheby\nlet x = 1\n```\n\n```text\nplain\n```\n  ```cheby\n  y\n  ```"
    );
}

/// D-2444: a popup has the text, one example and how many are left.
#[test]
fn popups_have_one_example() {
    let one = "Adds.\n\n```\nadd(1)\n```";
    assert_eq!(popup_docs(one), "Adds.\n\n```cheby\nadd(1)\n```");
    let two = format!("{one}\n\n```cheby should_panic\nadd(0)\n```\n");
    assert_eq!(
        popup_docs(&two),
        "Adds.\n\n```cheby\nadd(1)\n```\n\n_1 more example in the source._"
    );
    let long = format!("Adds.\n\n```\n{}```\n", "add(1)\n".repeat(9));
    assert_eq!(popup_docs(&long), "Adds.\n\n_1 example in the source._");
}

/// Every tag of an example becomes the one an editor colours.
#[test]
fn tags_of_examples_become_cheby() {
    for tag in [
        "cheby",
        "no_run",
        "should_panic",
        "cheby compile_fail",
        "cheby,js",
        "cheby no-run",
    ] {
        assert_eq!(
            cheby_fences(&format!("```{tag}\nf()\n```")),
            "```cheby\nf()\n```",
            "{tag}"
        );
    }
    for other in ["```js\nf()\n```", "```json\n{}\n```"] {
        assert_eq!(cheby_fences(other), other);
    }
}

#[test]
fn plain_text_has_no_fences() {
    let hover = HoverText {
        code: vec!["let x: Int".to_owned(), "Int".to_owned()],
        notes: vec!["A note.".to_owned()],
        docs: Some("Docs.".to_owned()),
        ..HoverText::default()
    };
    assert_eq!(
        hover.render(false),
        "let x: Int\nInt\n\n---\n\nA note.\n\n---\n\nDocs."
    );
    assert_eq!(
        hover.render(true),
        "```cheby\nlet x: Int\n```\n```cheby\nInt\n```\n\n---\n\nA note.\n\n---\n\nDocs."
    );
}

/// A package whose root module declares the constants `limit`, `twice`
/// and `broken`, and reads `int::max_value` from std.
const CONSTANTS: &str = "import std::int

/// The most.
const limit: Int = 20

const twice: Int = limit * 2

const broken: Int = limit / 0

fn main() {
  assert limit + twice + broken < int::max_value
}
";

/// The symbol of the root module's value `name`.
fn app_value(name: &str) -> Symbol {
    Symbol::item(ModulePath::root("app"), SymbolNs::Value, name)
}

/// The rendered hovers at `needles` of [`CONSTANTS`], with `values` as
/// what the last evaluation said.
fn constant_hovers(
    needles: &[&str],
    values: Option<&ConstValues>,
    std: Option<&StdIndex>,
) -> Vec<Option<String>> {
    constant_hovers_with(needles, |_| values.cloned(), std)
}

/// [`constant_hovers`] with the values that `values` makes from the
/// absolute path of [`CONSTANTS`]'s file, which a value's modules name
/// (D-1510).
fn constant_hovers_with(
    needles: &[&str],
    values: impl FnOnce(&Path) -> Option<ConstValues>,
    std: Option<&StdIndex>,
) -> Vec<Option<String>> {
    constant_hover_texts(needles, values, std)
        .into_iter()
        .map(|h| h.map(|h| h.render(true)))
        .collect()
}

/// [`constant_hovers_with`] before rendering.
fn constant_hover_texts(
    needles: &[&str],
    values: impl FnOnce(&Path) -> Option<ConstValues>,
    std: Option<&StdIndex>,
) -> Vec<Option<HoverText>> {
    let temp = Temp::package("constants", &[("main.cheby", CONSTANTS)]);
    let path = temp.src("main.cheby");
    let analyzed = analyze(&temp.0, &[(path.clone(), CONSTANTS)]);
    let doc = source(&analyzed.snapshot, &path).expect("the document");
    let values = values(&path);
    needles
        .iter()
        .map(|needle| {
            let offset = offset_of(CONSTANTS, needle);
            hover(&analyzed, &doc, offset, std.into(), values.as_ref())
        })
        .collect()
}

/// Values of [`CONSTANTS`] from one run: `limit`'s `20` from a run that
/// read `main` with the hash `read`, `evaluating` as given (D-1510,
/// D-1511).
fn limit_from(main: &Path, read: Hash128, evaluating: bool) -> ConstValues {
    let mut values = ConstValues {
        evaluating,
        ..ConstValues::default()
    };
    values.insert_value(
        app_value("limit"),
        "20",
        false,
        BTreeMap::from([(main.to_path_buf(), read)]),
    );
    values
}

/// D-1511: while the first run is due or running, a constant with no
/// value says that the constants are being evaluated, not that a save
/// computes them.
#[test]
fn the_first_run_says_the_constants_are_being_evaluated() {
    let values = ConstValues {
        evaluating: true,
        ..ConstValues::default()
    };
    let got = constant_hovers(&["const tw|ice"], Some(&values), None);
    assert_eq!(
        got[0].as_deref(),
        Some(
            "```cheby\nconst twice: Int\n```\n\n---\n\nNot evaluated yet: the constants are \
             being evaluated.\n\nDefined in `app`."
        )
    );
}

/// D-1511: the evaluating text comes before D-1490's, D-1497's and
/// D-1501's, and a failed constant still names its code.
#[test]
fn being_evaluated_comes_before_the_other_texts_of_no_value() {
    let evaluating = "```cheby\nconst twice: Int\n```\n\n---\n\nNot evaluated yet: the \
                      constants are being evaluated.\n\nDefined in `app`.";
    for values in [
        ConstValues {
            stale: true,
            evaluating: true,
            ..ConstValues::default()
        },
        ConstValues {
            stale: true,
            front_errors: true,
            evaluating: true,
            ..ConstValues::default()
        },
        ConstValues {
            disk_errors: true,
            evaluating: true,
            ..ConstValues::default()
        },
    ] {
        let got = constant_hovers(&["const tw|ice"], Some(&values), None);
        assert_eq!(got[0].as_deref(), Some(evaluating), "{values:?}");
    }
    let values = ConstValues {
        failed: BTreeMap::from([(app_value("broken"), codes::CONSTANT_PANICKED)]),
        stale: true,
        evaluating: true,
        ..ConstValues::default()
    };
    let got = constant_hovers(&["const bro|ken"], Some(&values), None);
    assert!(
        got[0]
            .as_deref()
            .is_some_and(|h| h.contains("Evaluation failed, see `E0075`.")),
        "{got:?}"
    );
}

/// D-1510, D-1511: a value whose module has other text than its run read
/// is stale, and while the new save is due or being evaluated it says so;
/// one whose modules are unchanged stays current, run or no run.
#[test]
fn a_stale_value_while_a_run_is_due_says_the_save_is_being_evaluated() {
    let got = constant_hovers_with(
        &["const li|mit"],
        |main| Some(limit_from(main, Hash128([9; 16]), true)),
        None,
    );
    assert_eq!(
        got[0].as_deref(),
        Some(
            "```cheby\nconst limit: Int\n```\n\n---\n\n`20` when last evaluated; the new save \
             is being evaluated.\n\nDefined in `app`.\n\n---\n\nThe most."
        )
    );
    let got = constant_hovers_with(
        &["const li|mit"],
        |main| Some(limit_from(main, Hash128([9; 16]), false)),
        None,
    );
    assert_eq!(
        got[0].as_deref(),
        Some(
            "```cheby\nconst limit: Int\n```\n\n---\n\n`20` when last saved.\n\nDefined in \
             `app`.\n\n---\n\nThe most."
        )
    );
    let current = "```cheby\nconst limit: Int = 20\n```\n\n---\n\nDefined in `app`.\n\n---\n\n\
                   The most.";
    for evaluating in [false, true] {
        let got = constant_hovers_with(
            &["const li|mit"],
            |main| Some(limit_from(main, normalized_key(CONSTANTS), evaluating)),
            None,
        );
        assert_eq!(got[0].as_deref(), Some(current), "evaluating: {evaluating}");
    }
}

/// A list of records past 80 columns with its header.
const POINTS: &str = "[Circle { label: \"sun\", origin: Point { x: 8.0, y: 2.0 } }, \
                      Circle { label: \"moon\", origin: Point { x: 1.0, y: 9.0 } }]";

/// [`POINTS`] as hover breaks it.
const POINTS_BLOCK: &str = "[\n  Circle { label: \"sun\", origin: Point { x: 8.0, y: 2.0 } },\n  \
                            Circle { label: \"moon\", origin: Point { x: 1.0, y: 9.0 } },\n]";

/// D-1512: a value that takes the header past 80 columns gets a block of
/// its own below the header, current or stale, and a short one stays on
/// the header line.
#[test]
fn a_long_value_is_shown_as_a_block() {
    let with = |text: &'static str, read: Option<Hash128>, truncated: bool| {
        move |main: &Path| {
            let mut values = ConstValues::default();
            values.insert_value(
                app_value("twice"),
                text,
                truncated,
                BTreeMap::from([(
                    main.to_path_buf(),
                    read.unwrap_or_else(|| normalized_key(CONSTANTS)),
                )]),
            );
            Some(values)
        }
    };
    let got = constant_hovers_with(&["const tw|ice"], with(POINTS, None, false), None);
    assert_eq!(
        got[0].as_deref(),
        Some(
            format!(
                "```cheby\nconst twice: Int\n```\n```cheby\n{POINTS_BLOCK}\n```\n\n---\n\n\
                 Defined in `app`."
            )
            .as_str()
        )
    );
    let got = constant_hovers_with(
        &["const tw|ice"],
        with(POINTS, Some(Hash128([9; 16])), false),
        None,
    );
    assert_eq!(
        got[0].as_deref(),
        Some(
            format!(
                "```cheby\nconst twice: Int\n```\n\n---\n\n```cheby\n{POINTS_BLOCK}\n```\n\
                 when last saved.\n\nDefined in `app`."
            )
            .as_str()
        )
    );
    // A value cut at 4,096 characters keeps its `…`, in the block too.
    let got = constant_hovers_with(&["const tw|ice"], with(POINTS, None, true), None);
    let shown = got[0].as_deref().expect("a hover");
    assert!(
        shown.contains(&format!("```cheby\n{POINTS_BLOCK}…\n```")),
        "{shown}"
    );
    assert!(shown.contains("The value is cut short."), "{shown}");
    let got = constant_hovers_with(&["const tw|ice"], with("[1, 2, 3]", None, false), None);
    assert_eq!(
        got[0].as_deref(),
        Some("```cheby\nconst twice: Int = [1, 2, 3]\n```\n\n---\n\nDefined in `app`.")
    );
}

/// A list past 80 columns with its header whose first string holds three
/// backticks.
const TICKS: &str = "[\"```\", \"a long string to pass the eighty column limit of hover\"]";

/// D-1512: a value's block is fenced by more backticks than the value
/// holds, current or stale, and a client that takes no Markdown gets the
/// stale block with no fence.
#[test]
fn a_value_block_with_backticks_keeps_its_fence() {
    let with = |read: Option<Hash128>| {
        move |main: &Path| {
            let mut values = ConstValues::default();
            values.insert_value(
                app_value("twice"),
                TICKS,
                false,
                BTreeMap::from([(
                    main.to_path_buf(),
                    read.unwrap_or_else(|| normalized_key(CONSTANTS)),
                )]),
            );
            Some(values)
        }
    };
    let block = TICKS;
    let current = constant_hover_texts(&["const tw|ice"], with(None), None);
    let current = current[0].as_ref().expect("a hover");
    assert_eq!(
        current.render(true),
        format!(
            "```cheby\nconst twice: Int\n```\n````cheby\n{block}\n````\n\n---\n\nDefined in `app`."
        )
    );
    let stale = constant_hover_texts(&["const tw|ice"], with(Some(Hash128([9; 16]))), None);
    let stale = stale[0].as_ref().expect("a hover");
    assert_eq!(
        stale.render(true),
        format!(
            "```cheby\nconst twice: Int\n```\n\n---\n\n````cheby\n{block}\n````\nwhen last \
             saved.\n\nDefined in `app`."
        )
    );
    assert_eq!(
        stale.render(false),
        format!("const twice: Int\n\n---\n\n{block}\nwhen last saved.\n\nDefined in `app`.")
    );
}

/// D-1512: a code block's fence is longer than any run of backticks in
/// it, and a plain-text note loses only the fence lines.
#[test]
fn fences_are_longer_than_the_backticks_inside() {
    assert_eq!(fenced("1"), "```cheby\n1\n```");
    assert_eq!(fenced("\"``\""), "```cheby\n\"``\"\n```");
    assert_eq!(fenced("\"````\""), "`````cheby\n\"````\"\n`````");
    assert_eq!(unfenced(&fenced("\"````\"")), "\"````\"");
    assert_eq!(unfenced("`20` when last saved."), "`20` when last saved.");
}

/// D-1512: the header and the value share a line up to 80 columns.
#[test]
fn a_value_joins_its_header_up_to_80_columns() {
    let header = "const twice: Int";
    assert!(fits_header(header, &"1".repeat(61)));
    assert!(!fits_header(header, &"1".repeat(62)));
    assert!(
        fits_header(header, &"é".repeat(61)),
        "characters, not bytes"
    );
}

/// D-1512: a value breaks by its brackets as `cheby fmt` breaks a
/// literal: a group that fits stays on its line, one that does not puts
/// each element or field on its own line, two spaces deeper, with a
/// trailing comma.
#[test]
fn a_value_block_breaks_by_brackets() {
    assert_eq!(value_block("[1, 2]"), "[1, 2]");
    assert_eq!(value_block(POINTS), POINTS_BLOCK);
    let tuple = "([\"alpha\", \"beta\", \"gamma\", \"delta\"], \
                 [\"epsilon\", \"zeta\", \"eta\", \"theta\", \"iota\"])";
    assert_eq!(
        value_block(tuple),
        "(\n  [\"alpha\", \"beta\", \"gamma\", \"delta\"],\n  \
         [\"epsilon\", \"zeta\", \"eta\", \"theta\", \"iota\"],\n)"
    );
    let deep = "[Shape { name: \"triangle\", points: [Point { x: 0.0, y: 0.0 }, \
                Point { x: 4.0, y: 0.0 }, Point { x: 0.0, y: 3.0 }] }]";
    assert_eq!(
        value_block(deep),
        "[\n  Shape {\n    name: \"triangle\",\n    points: [\n      Point { x: 0.0, y: 0.0 },\n      \
         Point { x: 4.0, y: 0.0 },\n      Point { x: 0.0, y: 3.0 },\n    ],\n  },\n]"
    );
}

/// D-1512: a call's last argument that is a list, a record or such a
/// call hugs its parentheses, as `cheby fmt` hugs it.
#[test]
fn a_value_block_hugs_a_last_argument() {
    let map = r#"map::from_list([("alpha", [1, 2, 3]), ("beta", [4, 5, 6]), ("gamma", [7, 8, 9]), ("delta", [10, 11, 12])])"#;
    assert_eq!(
        value_block(map),
        "map::from_list([\n  (\"alpha\", [1, 2, 3]),\n  (\"beta\", [4, 5, 6]),\n  \
         (\"gamma\", [7, 8, 9]),\n  (\"delta\", [10, 11, 12]),\n])"
    );
    let some = r#"Some(Config { name: "server", port: 8080, hosts: ["alpha", "beta", "gamma"], verbose: True })"#;
    assert_eq!(
        value_block(some),
        "Some(Config {\n  name: \"server\",\n  port: 8080,\n  \
         hosts: [\"alpha\", \"beta\", \"gamma\"],\n  verbose: True,\n})"
    );
}

/// D-1512: a string is never split, and the brackets, commas and escaped
/// quotes inside it are its text.
#[test]
fn a_value_block_never_splits_a_string() {
    let strings = r#"["a long string with, commas and [brackets] and {braces} inside it", "and \"quoted\" (one), here\\"]"#;
    assert_eq!(
        value_block(strings),
        "[\n  \"a long string with, commas and [brackets] and {braces} inside it\",\n  \
         \"and \\\"quoted\\\" (one), here\\\\\",\n]"
    );
    // A string longer than the line stays whole on its own line.
    let long = format!("[\"{}\", 1]", "x".repeat(90));
    assert_eq!(
        value_block(&long),
        format!("[\n  \"{}\",\n  1,\n]", "x".repeat(90))
    );
}

/// D-1512, D-1413: a value cut at 4,096 characters leaves the groups it
/// was cut in open, with no trailing comma, and ends in its `…`, also
/// inside a string.
#[test]
fn a_cut_value_block_keeps_its_mark() {
    let cut = "[Point { x: 1.0, y: 2.0 }, Point { x: 3.0, y: 4.0 }, \
               Point { x: 5.0, y: 6.0 }, Point { x: 7.0, y…";
    assert_eq!(
        value_block(cut),
        "[\n  Point { x: 1.0, y: 2.0 },\n  Point { x: 3.0, y: 4.0 },\n  \
         Point { x: 5.0, y: 6.0 },\n  Point { x: 7.0, y…"
    );
    let in_string = format!("[\"{}\", \"open, [string…", "x".repeat(80));
    assert_eq!(
        value_block(&in_string),
        format!("[\n  \"{}\",\n  \"open, [string…", "x".repeat(80))
    );
}

#[test]
fn a_failed_constant_names_its_code() {
    // S-20: the diagnostic marks its own constant, and only that one. A
    // value reaching hover, and an older value marked stale, are
    // `tests/lsp/constants/`'s, through the real child.
    // A failed run marks every value stale (D-1413), and a constant with
    // none says it is not evaluated, not that a save computes it (D-1490).
    let values = ConstValues {
        failed: BTreeMap::from([(app_value("broken"), codes::CONSTANT_PANICKED)]),
        stale: true,
        ..ConstValues::default()
    };
    let got = constant_hovers(&["const bro|ken", "assert li|mit +"], Some(&values), None);
    assert_eq!(
        got[0].as_deref(),
        Some(
            "```cheby\nconst broken: Int\n```\n\n---\n\nEvaluation failed, see `E0075`.\n\n\
             Defined in `app`."
        )
    );
    assert_eq!(
        got[1].as_deref(),
        Some(
            "```cheby\nconst limit: Int\n```\n\n---\n\nNot evaluated: the last evaluation failed \
             or was cut short (see `cheby/status`).\n\nDefined in `app`.\n\n---\n\nThe most."
        )
    );
}

#[test]
fn no_evaluation_yet_says_so_and_no_evaluation_says_nothing() {
    let values = ConstValues::default();
    let got = constant_hovers(&["const tw|ice"], Some(&values), None);
    assert_eq!(
        got[0].as_deref(),
        Some(
            "```cheby\nconst twice: Int\n```\n\n---\n\nNot evaluated yet: values are computed on \
             save.\n\nDefined in `app`."
        )
    );
    // Single-file mode, Windows, or `constants.evaluate` off: no line.
    let got = constant_hovers(&["const tw|ice"], None, None);
    assert_eq!(
        got[0].as_deref(),
        Some("```cheby\nconst twice: Int\n```\n\n---\n\nDefined in `app`.")
    );
}

/// D-1497: after a run skipped because the saved files have front-end
/// errors, a constant with no value says that saving gives it, not that
/// the evaluation failed (D-1490).
#[test]
fn a_run_skipped_for_errors_on_disk_says_so() {
    let values = ConstValues {
        stale: true,
        front_errors: true,
        ..ConstValues::default()
    };
    let got = constant_hovers(&["const tw|ice"], Some(&values), None);
    assert_eq!(
        got[0].as_deref(),
        Some(
            "```cheby\nconst twice: Int\n```\n\n---\n\nNot evaluated yet: the saved files have \
             errors; values are computed on save.\n\nDefined in `app`."
        )
    );
}

/// D-1501: after a save that left front-end errors on disk, so the
/// server started no run, a constant with no value says what it says
/// after a run the child skipped (D-1497), not that a save computes it.
#[test]
fn a_run_the_server_never_started_for_errors_says_so() {
    let values = ConstValues {
        disk_errors: true,
        ..ConstValues::default()
    };
    let got = constant_hovers(&["const tw|ice"], Some(&values), None);
    assert_eq!(
        got[0].as_deref(),
        Some(
            "```cheby\nconst twice: Int\n```\n\n---\n\nNot evaluated yet: the saved files have \
             errors; values are computed on save.\n\nDefined in `app`."
        )
    );
}

/// D-1496: a written initializer, std's or a dependency's, is cut at
/// 4,096 characters with `…`, as the child cuts a value (D-1413). No std
/// constant is that long and no run has a dependency before M5, so the
/// cut is checked on the text hover joins to the header.
#[test]
fn a_long_written_initializer_is_cut() {
    let short = "[1, 2, 3]".to_owned();
    assert_eq!(written_initializer(short.clone()), short);
    let exact = "é".repeat(4096);
    assert_eq!(written_initializer(exact.clone()), exact);
    let long = format!("[{}]", "1, ".repeat(2000));
    let shown = written_initializer(long.clone());
    assert_eq!(shown.chars().count(), 4097, "4,096 characters and the mark");
    assert!(shown.ends_with('…'), "{shown}");
    assert!(long.starts_with(shown.trim_end_matches('…')));
    // Characters, not bytes, as the child counts them.
    let wide = "é".repeat(5000);
    assert_eq!(written_initializer(wide), format!("{}…", "é".repeat(4096)));
}

/// D-1496: the initializer hover joins to a std or dependency constant's
/// header is the cut one.
#[test]
fn a_long_initializer_is_cut_in_the_header() {
    let mut hover = HoverText {
        code: vec!["const table: List(Int)".to_owned()],
        ..HoverText::default()
    };
    let long = format!("[{}]", "1, ".repeat(2000));
    show_initializer(&mut hover, long.clone());
    let header = hover.code.first().unwrap();
    let shown = header.strip_prefix("const table: List(Int) = ").unwrap();
    assert_eq!(shown.chars().count(), 4097, "4,096 characters and the mark");
    assert!(shown.ends_with('…'), "{shown}");
    assert!(long.starts_with(shown.trim_end_matches('…')));
}

#[test]
fn a_std_constant_shows_its_initializer() {
    // S-20, D-1413: never "not evaluated yet", whatever the package's
    // evaluation says.
    let base = StdBase::build(Arc::new(Globals::new())).expect("std checks");
    let values = ConstValues::default();
    let got = constant_hovers(&["int::max_v|alue"], Some(&values), Some(base.index()));
    let shown = got[0].as_deref().expect("a hover");
    assert!(
        shown.starts_with(&code(
            "pub const max_value: Int = 9_223_372_036_854_775_807"
        )),
        "{shown}"
    );
    assert!(!shown.contains("Not evaluated yet"), "{shown}");
}

/// A constant of another package whose tree the run dropped, and that no
/// index knows, shows its initializer read from its text: a dependency's
/// constant, which the child never evaluates (D-1491). Std with no index
/// stands in for a dependency, which no run has before M5.
#[test]
fn a_dependency_constant_shows_its_initializer() {
    let values = ConstValues::default();
    let got = constant_hovers(&["int::max_v|alue"], Some(&values), None);
    let shown = got[0].as_deref().expect("a hover");
    assert!(
        shown.starts_with(&code(
            "pub const max_value: Int = 9_223_372_036_854_775_807"
        )),
        "{shown}"
    );
    assert!(!shown.contains("Not evaluated"), "{shown}");
}

#[test]
fn inline_code_fences_backticks() {
    assert_eq!(inline_code("20"), "`20`");
    assert_eq!(inline_code("\"a`b\""), "``\"a`b\"``");
    assert_eq!(inline_code("`x`"), "`` `x` ``");
}

/// A package of shapes. `Point` satisfies `Show`, `Twice` and `ops::Add`,
/// and misses `Shape` by `area`; `Pair<T>` satisfies `ops::Compare` when
/// `T` does; `Rope` satisfies `Sized`. Each interface's first function is
/// there for another type, so no other type has a near miss (D-045).
const SATISFACTION: &str = r#"//! Shapes and what they satisfy.

import std::ops
import std::string

/// What doubles.
pub interface Twice: Show {
  fn twice(value: Self) -> Self
}

/// What shows and has an area.
pub interface Shape {
  fn show(shape: Self) -> String
  fn area(shape: Self) -> Float
}

/// What has a size and a label.
pub interface Sized {
  fn size(value: Self) -> Int
  fn label(value: Self) -> String
}

/// What every type satisfies.
pub interface Anything {}

/// A point.
pub type Point {
  x: Int,
  y: Int,
}

/// A pair of values.
pub type Pair<T> {
  left: T,
  right: T,
}

/// A piece of text.
pub type Rope {
  text: String,
}

/// A point by another name.
pub type Spot = Point

/// The names of points.
pub type Names = List<String>

/// Two numbers.
pub type Coords = (Int, Int)

/// Adds two points.
pub fn add(a: Point, b: Point) -> Point {
  Point { x: a.x + b.x, y: a.y + b.y }
}

/// Shows a point.
pub fn show(p: Point) -> String {
  "({p.x}, {p.y})"
}

/// Doubles a point.
pub fn twice(p: Point) -> Point {
  p + p
}

/// Compares two pairs by their left values.
pub fn compare<T: ops::Compare>(a: Pair<T>, b: Pair<T>) -> Order {
  case a.left < b.left {
    True => Less
    False => Equal
  }
}

/// The length of a rope.
pub fn size(r: Rope) -> Int {
  string::length(r.text)
}

/// A rope's label.
pub fn label(r: Rope) -> String {
  r.text
}

fn main() {
  let p = Point { x: 1, y: 2 }
  let shown = "{p}"
  let pair = Pair { left: 1, right: 2 }
  let names: Names = [shown]
  let coords: Coords = (p.x, p.y)
  let spot: Spot = twice(p)
  assert names == ["(1, 2)"] && coords == (1, 2) && spot.x == 2
  assert compare(pair, pair) == Equal && size(Rope { text: shown }) == 6
}
"#;

/// The rendered hovers at `needles` of `file` in the package `app` of
/// `files`, every file open.
fn package_hovers(
    name: &str,
    files: &[(&str, &str)],
    file: &str,
    needles: &[&str],
    markdown: bool,
) -> Vec<Option<String>> {
    let temp = Temp::package(name, files);
    let open: Vec<(PathBuf, &str)> = files
        .iter()
        .map(|(path, text)| (temp.src(path), *text))
        .collect();
    let analyzed = analyze(&temp.0, &open);
    let text = files
        .iter()
        .find(|(path, _)| *path == file)
        .map(|(_, text)| *text)
        .expect("the file");
    let path = temp.src(file);
    needles
        .iter()
        .map(|needle| at(&analyzed, &path, text, needle, None).map(|h| h.render(markdown)))
        .collect()
}

/// The lines of satisfaction in a rendered hover: the paragraphs that
/// start "Satisfies", "Almost", "And", "Makes" or "Satisfied".
fn satisfaction_lines(rendered: &str) -> Vec<String> {
    rendered
        .split("\n\n")
        .filter(|note| {
            ["Satisfies ", "Almost ", "And ", "Makes ", "Satisfied "]
                .iter()
                .any(|start| note.starts_with(start))
        })
        .map(str::to_owned)
        .collect()
}

/// [`satisfaction_lines`] of each hover.
fn lines_of(hovers: &[Option<String>]) -> Vec<Vec<String>> {
    hovers
        .iter()
        .map(|hover| satisfaction_lines(hover.as_deref().expect("a hover")))
        .collect()
}

/// G2-Q6 (D-2154): each row's text. A type lists what it satisfies,
/// sorted by display name, with its conditions (D-064), then its near
/// miss (D-2150); a function what it makes satisfy what (D-2153); an
/// interface how many types satisfy it, every type for an empty one
/// (D-166).
#[test]
fn satisfaction_rows() {
    let needles = [
        "pub type Po|int {",
        "pub type Pa|ir<T>",
        "pub type Ro|pe {",
        "pub fn sh|ow(p",
        "pub fn tw|ice(p",
        "pub fn a|dd(a",
        "pub fn com|pare<T",
        "pub fn si|ze(r",
        "pub interface Si|zed",
        "pub interface Tw|ice",
        "pub interface Sha|pe",
        "pub interface Any|thing",
    ];
    let got = package_hovers(
        "sat_rows",
        &[("main.cheby", SATISFACTION)],
        "main.cheby",
        &needles,
        true,
    );
    let want: [&[&str]; 12] = [
        &[
            "Satisfies `Show`, `Twice` and `ops::Add`.",
            "Almost `Shape`: `app` has no function `area(Point) -> Float`.",
        ],
        &["Satisfies `ops::Compare` when `T: ops::Compare`."],
        &["Satisfies `Sized`."],
        &["Makes `Point` satisfy `Show` and `Twice`."],
        &["Makes `Point` satisfy `Twice`."],
        &["Makes `Point` satisfy `ops::Add`."],
        &["Makes `Pair` satisfy `ops::Compare` when `T: ops::Compare`."],
        &["Makes `Rope` satisfy `Sized`."],
        &["Satisfied by 1 type of the package."],
        &["Satisfied by 1 type of the package."],
        &["Satisfied by no loaded type."],
        &["Satisfied by every type."],
    ];
    for ((needle, want), got) in needles.iter().zip(want).zip(lines_of(&got)) {
        assert_eq!(got, want, "at `{needle}`");
    }
}

/// G2-Q6 (D-2154): an interface many types satisfy counts the package's
/// and the others, std's and builtin, among those the cursor's module can
/// name (D-2152). The others move with std, so only the form is checked.
#[test]
fn an_interface_counts_the_others() {
    let got = package_hovers(
        "sat_others",
        &[("main.cheby", SATISFACTION)],
        "main.cheby",
        &["compare<T: ops::Com|pare>"],
        true,
    );
    let lines = lines_of(&got);
    let [line] = lines[0].as_slice() else {
        panic!("one line: {lines:?}");
    };
    let others = line
        .strip_prefix("Satisfied by 1 type of the package and ")
        .and_then(|rest| rest.strip_suffix(" others."))
        .unwrap_or_else(|| panic!("{line}"));
    assert!(others.parse::<u32>().is_ok_and(|n| n > 10), "{line}");
}

/// The hovers of `+` and `{x}` show the function they call with no line
/// of satisfaction, though `add` and `show` provide (D-2154).
#[test]
fn an_operator_hover_has_no_satisfaction() {
    let got = package_hovers(
        "sat_operator",
        &[("main.cheby", SATISFACTION)],
        "main.cheby",
        &["  p |+ p", "let shown = \"|{p}\""],
        true,
    );
    for hover in &got {
        let hover = hover.as_deref().expect("a hover");
        assert_eq!(satisfaction_lines(hover), Vec::<String>::new(), "{hover}");
    }
    let calls = |i: usize, text: &str| got[i].as_deref().is_some_and(|h| h.contains(text));
    assert!(calls(0, "`+` calls this function."), "{got:?}");
    assert!(
        calls(1, "This interpolation calls this function."),
        "{got:?}"
    );
}

/// An alias shows the satisfaction of the type its head names (G2 plan
/// §3.3, P-9): `Spot` that of `Point`, near miss included; `Names`, an
/// alias of `List<String>`, `List`'s with its condition as it stands for
/// `List`; a tuple alias no line.
#[test]
fn an_alias_shows_its_head_type() {
    let got = package_hovers(
        "sat_alias",
        &[("main.cheby", SATISFACTION)],
        "main.cheby",
        &[
            "pub type S|pot =",
            "pub type Na|mes =",
            "pub type Coo|rds =",
        ],
        true,
    );
    let lines = lines_of(&got);
    assert_eq!(
        lines[0],
        [
            "Satisfies `Show`, `Twice` and `ops::Add`.",
            "Almost `Shape`: `app` has no function `area(Point) -> Float`.",
        ]
    );
    let [names] = lines[1].as_slice() else {
        panic!("one line: {:?}", lines[1]);
    };
    assert!(names.starts_with("Satisfies "), "{names}");
    assert!(names.contains("`Show` when `T: Show`"), "{names}");
    assert_eq!(lines[2], Vec::<String>::new());
}

/// D-2154's caps: nine satisfied interfaces show eight and "1 more", six
/// near misses five lines and "And 1 more.", each sorted by display name.
#[test]
fn satisfaction_is_capped() {
    let mut text = "//! Many interfaces.\n".to_owned();
    for n in 1..=9 {
        writeln!(
            text,
            "\npub interface A{n} {{\n  fn a{n}(value: Self) -> Int\n}}"
        )
        .unwrap();
    }
    for n in 1..=6 {
        writeln!(
            text,
            "\npub interface N{n} {{\n  fn b{n}(value: Self) -> Int\n  fn c{n}(value: Self) -> Int\n}}"
        )
        .unwrap();
    }
    text.push_str("\n/// A big type.\npub type Big {\n  n: Int,\n}\n");
    let names = (1..=9)
        .map(|n| format!("a{n}"))
        .chain((1..=6).map(|n| format!("b{n}")));
    for name in names {
        writeln!(text, "\npub fn {name}(b: Big) -> Int {{\n  b.n\n}}").unwrap();
    }
    text.push_str("\nfn main() {\n  assert a1(Big { n: 1 }) == 1\n}\n");
    let got = package_hovers(
        "sat_caps",
        &[("main.cheby", &text)],
        "main.cheby",
        &["pub type B|ig {"],
        true,
    );
    let mut want =
        vec!["Satisfies `A1`, `A2`, `A3`, `A4`, `A5`, `A6`, `A7`, `A8` and 1 more.".to_owned()];
    want.extend(
        (1..=5).map(|n| format!("Almost `N{n}`: `app` has no function `c{n}(Big) -> Int`.")),
    );
    want.push("And 1 more.".to_owned());
    assert_eq!(lines_of(&got)[0], want);
}

/// A client with no Markdown gets the lines as they are, their inline
/// backticks kept, with no fence.
#[test]
fn satisfaction_in_plain_text() {
    let got = package_hovers(
        "sat_plain",
        &[("main.cheby", SATISFACTION)],
        "main.cheby",
        &["pub type Po|int {"],
        false,
    );
    let plain = got[0].as_deref().expect("a hover");
    assert!(!plain.contains("```"), "{plain}");
    assert_eq!(
        plain,
        "pub type Point {\n  x: Int,\n  y: Int,\n}\n\n---\n\nDefined in `app`.\n\nSatisfies \
         `Show`, `Twice` and `ops::Add`.\n\nAlmost `Shape`: `app` has no function `area(Point) \
         -> Float`.\n\n---\n\nA point."
    );
}

/// An interface the cursor's module cannot name is left out (G2-Q4,
/// D-2152; R-12), in each of the three lists: `a`'s `priv` `Labelled`,
/// which `Tag` satisfies, and `Badged`, which it misses by `badge`, show
/// in `a` and not in `main`, on the type and on the function `show`.
#[test]
fn an_interface_the_cursor_cannot_name_is_left_out() {
    let a = "//! Tags.

/// What has a label.
priv interface Labelled {
  fn show(value: Self) -> String
}

/// What has a label and a badge.
priv interface Badged {
  fn show(value: Self) -> String
  fn badge(value: Self) -> String
}

/// A tag.
pub type Tag {
  name: String,
}

pub fn show(t: Tag) -> String {
  t.name
}
";
    let main = "//! The app.

import app::a

fn name_of(t: a::Tag) -> String {
  a::show(t)
}

fn main() {
  assert name_of(a::Tag { name: \"x\" }) == \"x\"
}
";
    let files = [("a.cheby", a), ("main.cheby", main)];
    let got = package_hovers(
        "sat_name",
        &files,
        "main.cheby",
        &["t: a::T|ag)", "a::sh|ow(t)"],
        true,
    );
    let lines = lines_of(&got);
    assert_eq!(lines[0], ["Satisfies `Show`."]);
    assert_eq!(lines[1], ["Makes `a::Tag` satisfy `Show`."]);
    let got = package_hovers(
        "sat_name_a",
        &files,
        "a.cheby",
        &["pub type T|ag {", "pub fn sh|ow(t"],
        true,
    );
    let lines = lines_of(&got);
    assert_eq!(
        lines[0],
        [
            "Satisfies `Labelled` and `Show`.",
            "Almost `Badged`: `app::a` has no function `badge(Tag) -> String`.",
        ]
    );
    assert_eq!(lines[1], ["Makes `Tag` satisfy `Labelled` and `Show`."]);
}

/// The other reasons of a near miss, each in a module of its own so that
/// no type's functions count for another (G2-Q2, D-2150; D-2154): a
/// function less visible than its type (D-164), a function of another
/// signature, and a missing function read from another module, whose
/// reason names the type as the cursor's module does.
#[test]
fn near_miss_reasons() {
    let files = [
        (
            "local.cheby",
            r#"//! A type whose function is less visible than it.

/// What has a name and a tag.
pub interface Named {
  fn name(value: Self) -> String
  fn tag(value: Self) -> String
}

/// A local type.
pub type Local {
  n: Int,
}

fn name(l: Local) -> String {
  "local {l.n}"
}

pub fn tag(l: Local) -> String {
  name(l)
}
"#,
        ),
        (
            "wrong.cheby",
            "//! A type with a comparison of another signature.

/// A type with a wrong comparison.
pub type Wrong {
  n: Int,
}

pub fn compare(a: Wrong, b: Int) -> Order {
  case a.n < b {
    True => Less
    False => Equal
  }
}
",
        ),
        (
            "shapes.cheby",
            r#"//! Shapes.

/// What has an area and a label.
pub interface Shape {
  fn area(shape: Self) -> Float
  fn label(shape: Self) -> String
}

/// A circle.
pub type Circle {
  radius: Float,
}

pub fn label(c: Circle) -> String {
  "circle {c.radius}"
}
"#,
        ),
        (
            "main.cheby",
            r#"//! The app.

import app::local
import app::shapes
import app::wrong

fn describe(l: local::Local, w: wrong::Wrong, c: shapes::Circle) -> String {
  let tag = local::tag(l)
  let label = shapes::label(c)
  "{tag} {w.n} {label}"
}

fn main() {
  let l = local::Local { n: 1 }
  let w = wrong::Wrong { n: 2 }
  assert describe(l, w, shapes::Circle { radius: 1.0 }) != ""
}
"#,
        ),
    ];
    let hover_in = |name: &str, file: &str, needle: &str| {
        let got = package_hovers(name, &files, file, &[needle], true);
        lines_of(&got).remove(0)
    };
    assert_eq!(
        hover_in("sat_reason_local", "local.cheby", "pub type Lo|cal {"),
        ["Almost `Named`: `name` is less visible than `Local`."]
    );
    assert_eq!(
        hover_in("sat_reason_wrong", "wrong.cheby", "pub type Wr|ong {"),
        [
            "Almost `ops::Compare`: `compare` has the signature `compare(Wrong, Int) -> Order`, \
             not `compare(Wrong, Wrong) -> Order`."
        ]
    );
    assert_eq!(
        hover_in("sat_reason_home", "shapes.cheby", "pub type Ci|rcle {"),
        ["Almost `Shape`: `app::shapes` has no function `area(Circle) -> Float`."]
    );
    assert_eq!(
        hover_in("sat_reason_other", "main.cheby", "c: shapes::Ci|rcle)"),
        ["Almost `shapes::Shape`: `app::shapes` has no function \
             `area(shapes::Circle) -> Float`."]
    );
}

/// A single-file session (D-1371): no "Defined in" line (D-1477), and the
/// file's types are the session's own, so a near miss shows.
#[test]
fn satisfaction_in_a_single_file() {
    // A directory with no `cheby.toml` above the file.
    let temp = Temp::package("sat_single", &[]);
    let root = temp.0.join("loose");
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("probe.cheby");
    std::fs::write(&file, SATISFACTION).unwrap();
    let mut session = Session::new(SessionConfig {
        root,
        kind: PackageKind::SingleFile {
            file: file.clone(),
            strict: true,
        },
        target: None,
        globals: Arc::new(Globals::new()),
    });
    let overlay = Overlay {
        files: [(
            file.clone(),
            OverlayFile {
                text: Arc::from(SATISFACTION),
                version: 1,
                stamp: 1,
            },
        )]
        .into(),
    };
    let live = session.analyze_live(&overlay).expect("a run");
    let analyzed = Analyzed::new(live.snapshot.expect("a snapshot"));
    assert!(analyzed.snapshot.is_single_file());
    let point = at(&analyzed, &file, SATISFACTION, "pub type Po|int {", None)
        .expect("a hover")
        .render(true);
    assert!(!point.contains("Defined in"), "{point}");
    let lines = satisfaction_lines(&point);
    assert_eq!(lines.len(), 2, "{point}");
    assert_eq!(lines[0], "Satisfies `Show`, `Twice` and `ops::Add`.");
    assert!(lines[1].starts_with("Almost `Shape`: "), "{point}");
    let show = at(&analyzed, &file, SATISFACTION, "pub fn sh|ow(p", None)
        .expect("a hover")
        .render(true);
    assert_eq!(
        satisfaction_lines(&show),
        ["Makes `Point` satisfy `Show` and `Twice`."]
    );
}

/// A read-only std document (R-22): the std base's snapshot, where `from`
/// is a std view and no package's interface exists. `list::show` makes
/// `List` satisfy `Show` when `T` does, and `Secret`, a std type, shows
/// what it satisfies and no near miss, since it is no type of a session
/// (D-2151).
#[test]
fn satisfaction_in_a_read_only_std_document() {
    let base = StdBase::build(Arc::new(Globals::new())).expect("std checks");
    let analyzed = Analyzed::new(Arc::clone(base.snapshot()));
    let hover_in = |display: &str, needle: &str| {
        let path = Path::new("/nowhere").join(display);
        let doc = source(&analyzed.snapshot, &path).expect("the std document");
        let text = doc.text;
        hover(
            &analyzed,
            &doc,
            offset_of(text, needle),
            StdDocs::None,
            None,
        )
        .expect("a hover")
        .render(true)
    };
    let show = hover_in("std/list.cheby", "pub fn sh|ow<T: Show>(xs");
    assert_eq!(
        satisfaction_lines(&show),
        ["Makes `List` satisfy `Show` when `T: Show`."]
    );
    let secret = hover_in("std/secret.cheby", "pub type Sec|ret<T>");
    let lines = satisfaction_lines(&secret);
    assert!(
        lines
            .first()
            .is_some_and(|l| l.starts_with("Satisfies ") && l.contains("`Show`")),
        "{secret}"
    );
    assert!(!secret.contains("Almost"), "{secret}");
}

/// A std checkout session (D-1700; R-22): std's modules are the session's
/// own, and `list::show` hovered in a probe makes the builtin `List`
/// satisfy `Show`. `ops::Compare` counts std's own types as the
/// package's and the builtin ones as others (D-1703), so `Int`, `Float`,
/// `String` and `List` are among the others; their number moves with std,
/// so only the form and that floor are checked.
#[test]
fn satisfaction_in_a_std_checkout() {
    let probe = "//! A probe.

import std::list
import std::ops

pub fn shown(xs: List<Int>) -> String {
  list::show(xs)
}

pub fn least<T: ops::Compare>(a: T, b: T) -> T {
  case a < b {
    True => a
    False => b
  }
}
";
    let checkout = Checkout::new("sat_hover");
    let analyzed = checkout.analyze(&[("std/probe_shown.cheby", probe)]);
    let path = checkout.at("std/probe_shown.cheby");
    let show = at(&analyzed, &path, probe, "list::sh|ow(xs)", None)
        .expect("a hover")
        .render(true);
    assert_eq!(
        satisfaction_lines(&show),
        ["Makes `List` satisfy `Show` when `T: Show`."]
    );
    let compare = at(&analyzed, &path, probe, "T: ops::Com|pare>", None)
        .expect("a hover")
        .render(true);
    let lines = satisfaction_lines(&compare);
    let [line] = lines.as_slice() else {
        panic!("one line: {compare}");
    };
    let (own, others) = line
        .strip_prefix("Satisfied by ")
        .and_then(|rest| rest.strip_suffix(" others."))
        .and_then(|rest| rest.split_once(" types of the package and "))
        .unwrap_or_else(|| panic!("{line}"));
    assert!(own.parse::<u32>().is_ok_and(|n| n > 0), "{line}");
    assert!(others.parse::<u32>().is_ok_and(|n| n >= 4), "{line}");
}

/// No near miss for a key or call-site function (G2-Q2, D-2150; R-22):
/// in a std checkout, where `context::Key` and `log::Level` are the
/// session's own, an interface of `key` or `info` and one more function
/// shows no "Almost" line.
#[test]
fn no_near_miss_for_a_key_or_call_site_function() {
    let probe = "//! Interfaces that a key and a log function would provide.

import std::context
import std::log

/// What `context::key` would provide.
pub interface Keyed {
  fn key(value: Self) -> Int
  fn width(value: Self) -> Int
}

/// What `log::info` would provide.
pub interface Loud {
  fn info(value: Self) -> Nil
  fn pitch(value: Self) -> Int
}

pub fn level(key: context::Key<Int>, level: log::Level) -> Int {
  0
}
";
    let checkout = Checkout::new("sat_hover_key");
    let analyzed = checkout.analyze(&[("std/probe_keyed.cheby", probe)]);
    let path = checkout.at("std/probe_keyed.cheby");
    for needle in ["context::K|ey<Int>", "log::Lev|el)"] {
        let shown = at(&analyzed, &path, probe, needle, None)
            .expect("a hover")
            .render(true);
        assert!(!shown.contains("Almost"), "{shown}");
    }
}

/// G2-W12-A2-1's readings 1 and 3 (D-2171): several conditions on one
/// interface read as Cheby writes bounds, the parameters in the type's
/// order and one parameter's interfaces sorted by display name and joined
/// by `+`, whatever order the satisfying function writes them in; an
/// interface that only types outside the package satisfy says so. Its
/// count moves with std, so only the form is checked.
#[test]
fn several_conditions_and_only_others() {
    let files = [
        (
            "boxed.cheby",
            r#"//! Boxes.

import std::ops

/// A box.
pub type Boxed<T> {
  item: T,
}

pub fn show<T: ops::Compare + Show>(b: Boxed<T>) -> String {
  "{b.item}"
}
"#,
        ),
        (
            "duo.cheby",
            r#"//! Pairs of two types.

/// Two values of two types.
pub type Duo<K, V> {
  key: K,
  value: V,
}

pub fn show<V: Show, K: Show>(d: Duo<K, V>) -> String {
  "{d.key}: {d.value}"
}
"#,
        ),
        (
            "main.cheby",
            r#"//! The app.

import app::boxed
import app::duo

/// What has a length.
pub interface Lengthy {
  fn length(value: Self) -> Int
}

fn describe(d: duo::Duo<Int, Int>, b: boxed::Boxed<Int>) -> String {
  "{d.key}{b.item}"
}

fn main() {
  assert describe(duo::Duo { key: 1, value: 2 }, boxed::Boxed { item: 3 }) == "13"
}
"#,
        ),
    ];
    let got = package_hovers(
        "sat_conditions",
        &files,
        "main.cheby",
        &[
            "d: duo::D|uo<Int",
            "b: boxed::B|oxed<Int>",
            "pub interface Len|gthy",
        ],
        true,
    );
    let lines = lines_of(&got);
    assert_eq!(lines[0], ["Satisfies `Show` when `K: Show, V: Show`."]);
    assert_eq!(
        lines[1],
        ["Satisfies `Show` when `T: Show + ops::Compare`."]
    );
    let [line] = lines[2].as_slice() else {
        panic!("one line: {:?}", lines[2]);
    };
    let count = line
        .strip_prefix("Satisfied by ")
        .and_then(|rest| rest.strip_suffix(" types outside the package."))
        .unwrap_or_else(|| panic!("{line}"));
    assert!(count.parse::<u32>().is_ok_and(|n| n > 1), "{line}");
}

/// What `use`, `guard` and `|>` show (D-2408), and where they show
/// nothing, as for code whose strings break over lines.
#[test]
fn sugar_is_expanded() {
    let text = "//! Sugar.

fn with(n: Int, f: fn(Int) -> String) -> String {
  f(n)
}

fn one(n: Int) -> String {
  use x <- with(n)
  \"{x}\"
}

fn two(n: Int) -> String {
  guard n > 1 else {
    \"small\"
  }
  \"first
  second\"
}

fn three(n: Int) -> Int {
  n
  |> four
}

fn four(n: Int) -> Int {
  guard n > 2 else {
    0
  }
  n
}
";
    let temp = Temp::package("sugar", &[("main.cheby", text)]);
    let path = temp.src("main.cheby");
    let analyzed = analyze(&temp.0, &[(path.clone(), text)]);
    let note = |needle: &str| {
        at(&analyzed, &path, text, needle, None).map(|hover| {
            assert_eq!(hover.code, Vec::<String>::new());
            hover.notes.join("\n")
        })
    };
    assert_eq!(
        note("u|se x").as_deref(),
        Some("Short for:\n```cheby\nwith(n, fn(x) { \"{x}\" })\n```")
    );
    assert_eq!(note("g|uard n > 1"), None);
    assert_eq!(
        note("{\n  n\n  |").as_deref(),
        Some("Short for:\n```cheby\nfour(n)\n```")
    );
    assert_eq!(
        note("g|uard n > 2").as_deref(),
        Some(
            "Short for:\n```cheby\ncase n > 2 {\n  False => {\n    0\n  }\n  True => {\n    n\n  }\n}\n```"
        )
    );
}
