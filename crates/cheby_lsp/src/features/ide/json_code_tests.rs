//! Tests of "Generate JSON functions" (§13.11.1, D-1402 to D-1409, D-2395,
//! D-2396), in process over real snapshots. Each runs only the front end,
//! so it runs on Windows too (D-1516). The goldens under `tests/lsp/json/`
//! pin the text of each shape, and `json_run/round_trip` runs it.

use super::{GENERATE, provide, resolve};
use crate::features::ide::actions::{ActionId, ActionKind};
use crate::features::ide::fill_arms::tests::{Fixture, titled, titles};

/// A module with `source` whose other module loads `std::json` and its
/// decoders, since a fixture has no index of std.
fn fixture(name: &str, source: &str) -> Fixture {
    const LOADS: &str = "//! Loads std's JSON.\n\nimport std::json\n\npub fn none() -> json::Json {\n  json::null()\n}\n";
    Fixture::package(
        name,
        &[("main.cheby", source), ("loads.cheby", LOADS)],
        &["main.cheby"],
    )
}

/// The text of `main.cheby` after the action at `needle`.
fn generated(fixture: &Fixture, needle: &str) -> String {
    let actions = fixture.offered("main.cheby", needle, provide);
    let action = titled(&actions, GENERATE);
    assert_eq!(action.kind, ActionKind::Source);
    assert_eq!(action.edit, None);
    let id = action.data.as_ref().expect("an id");
    let range = fixture.range("main.cheby", needle);
    let edits = resolve(&fixture.cx("main.cheby"), range, id).expect("the edits");
    fixture.applied("main.cheby", &edits)
}

const PLAIN: &str = "//! A type.\n\ntype Point {\n  x: Int,\n}\n\nfn main() {\n  Nil\n}\n";

/// The action writes both functions and both imports, and it is gone once
/// the functions exist (D-1402).
#[test]
fn offered_until_the_functions_exist() {
    let before = fixture("json_offered", PLAIN);
    let text = generated(&before, "type |Point");
    for part in [
        "import std::json\n",
        "import std::json::decode\n",
        "fn to_json(point: Point) -> json::Json {",
        "fn decoder() -> decode::Decoder<Point> {",
    ] {
        assert!(text.contains(part), "no {part:?} in {text}");
    }
    let after = fixture("json_exists", &text);
    let listed = after.offered("main.cheby", "type |Point", provide);
    assert_eq!(titles(&listed), Vec::<&str>::new());
}

/// Off a type's declaration there is no action, and an id of another type
/// than the one at the range is refused.
#[test]
fn only_on_the_type() {
    let fixture = fixture("json_place", PLAIN);
    let listed = fixture.offered("main.cheby", "fn |main", provide);
    assert_eq!(titles(&listed), Vec::<&str>::new());
    let range = fixture.range("main.cheby", "type |Point");
    let cx = fixture.cx("main.cheby");
    let other = ActionId::GenerateJson {
        ty: "Other".to_owned(),
    };
    assert!(resolve(&cx, range, &other).is_err());
    assert!(resolve(&cx, range, &ActionId::FillArms).is_err());
}

/// No action where the module hides `None`, which the decoder of an optional
/// field writes (D-1678), nor in a std checkout, where no action writes a
/// `pub` item (D-1706).
#[test]
fn not_offered_where_it_cannot_be_written() {
    let hides = "//! Hides `None`.\n\ntype Maybe {\n  None,\n  Full(Int),\n}\n\ntype Point {\n  x: Option<Int>,\n}\n\nfn main() {\n  Nil\n}\n";
    let hidden = fixture("json_hidden", hides);
    let listed = hidden.offered("main.cheby", "type |Point", provide);
    assert_eq!(titles(&listed), Vec::<&str>::new());
    let checkout = Fixture::checkout(
        "json_checkout",
        &[(
            "probe_json.cheby",
            "//! A probe.\n\ntype Point {\n  x: Int,\n}\n",
        )],
    );
    let listed = checkout.offered("probe_json.cheby", "type |Point", provide);
    assert_eq!(titles(&listed), Vec::<&str>::new());
}

/// Decoder calls nest at most three deep, so the code gets no W0015
/// (D-1954): deeper ones are bound first (D-2396).
#[test]
fn deep_decoders_are_bound_first() {
    let source = "//! Nested lists.\n\ntype Grid {\n  cells: List<List<List<List<Int>>>>,\n}\n\nfn main() {\n  Nil\n}\n";
    let text = generated(&fixture("json_deep", source), "type |Grid");
    assert!(text.contains("let cells_decoder = "), "{text}");
}

/// The functions of a type with more than eight fields fit the type: the
/// module they are in checks with no diagnostic (D-2878, D-2877).
#[test]
fn long_records_are_written_in_groups() {
    for count in [8_usize, 9, 16, 17, 25] {
        let fields: Vec<String> = (0..count)
            .map(|at| format!("  f{at}: List<Int>,"))
            .collect();
        let source = format!(
            "//! A long record.\n\npub type Long {{\n{}\n}}\n\nfn main() {{\n  Nil\n}}\n",
            fields.join("\n")
        );
        let text = generated(&fixture("json_long", &source), "type |Long");
        assert_eq!(
            text.matches("decode::map2(").count(),
            count.div_ceil(8).saturating_sub(1),
            "{text}"
        );
    }
}

/// A comment after the type stays on its line, and an `Option` of a
/// `json::Value` has no form, since `null` reads back as `None` (D-2395).
#[test]
fn comments_stay_and_optional_values_have_no_form() {
    let source = "//! M.\n\nimport std::json\n\npub type Entry {\n  extra: Option<json::Value>,\n} // in step with the API\n";
    let fixture = fixture("json_trailing", source);
    let text = generated(&fixture, "type |Entry");
    assert!(text.contains("has no JSON form here"), "{text}");
    assert!(!text.contains("nullable"), "{text}");
    assert!(text.contains("\n} // in step with the API\n"), "{text}");
}
