//! Tests of `backend_query`, the child's constants job (D-1410, D-1412,
//! D-1413). Every test that runs the front end evaluates constants or
//! could, so it carries the Windows ignore (D-545, plan §0.1).

use cheby_package::ModulePath;

use super::*;
use crate::analysis::{exact_key, normalize};

/// A package directory in the temporary directory, removed on drop.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Temp {
    /// A fresh package `app` with `src/main.cheby` holding `main`.
    fn package(name: &str, main: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("cheby_backend_query_{}_{name}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("cheby.toml"),
            "name = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/main.cheby"), main).unwrap();
        Self(dir)
    }
}

fn request(root: &Path) -> BackendRequest {
    BackendRequest {
        root: root.to_path_buf(),
        target: None,
        job: BackendJob::Constants,
        max_text: 4096,
        mir: MirText::UpTo(0),
    }
}

/// The constant `name` of the root module `app`.
fn app(name: &str) -> Symbol {
    Symbol::item(ModulePath::root("app"), SymbolNs::Value, name)
}

/// The constants section, which must have run.
fn section(result: &BackendResult) -> &ConstantsOut {
    match &result.constants {
        Some(Section::Ok(out)) => out,
        other => panic!("no constants section: {other:?}"),
    }
}

/// The range of the first `needle` in `text`.
fn range_of(text: &str, needle: &str) -> TextRange {
    let start = text.find(needle).unwrap();
    TextRange::at(
        u32::try_from(start).unwrap(),
        u32::try_from(needle.len()).unwrap(),
    )
}

const PANICS: &str = "//! A constant that panics.\n\n\
                      const checked: Int = must_be_positive(-3)\n\n\
                      fn must_be_positive(n: Int) -> Int {\n  \
                      assert n > 0 as \"a size must be positive\"\n  n\n}\n\n\
                      fn main() {\n  let _ = checked\n}\n";

/// A panicking constant is E0075 at its name, marked with its symbol, and
/// `build` gives no value on `Err` (D-1413).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn panicking_constant_gives_e0075_on_its_symbol() {
    let dir = Temp::package("panics", PANICS);
    let result = backend_query(&request(&dir.0)).unwrap();
    assert_eq!(result.front, FrontOutcome::Clean);
    let out = section(&result);
    assert_eq!(out.values, []);
    let [diag] = out.diagnostics.as_slice() else {
        panic!("{:?}", out.diagnostics);
    };
    assert_eq!(diag.diagnostic.code.to_string(), "E0075");
    assert_eq!(diag.path, Path::new("src/main.cheby"));
    assert_eq!(diag.symbol, Some(app("checked")));
    assert_eq!(diag.diagnostic.range, Some(range_of(PANICS, "checked")));
    // As `cheby check` reports it.
    let checked = crate::check(&dir.0).unwrap();
    let codes: Vec<String> = checked
        .diagnostics
        .iter()
        .map(|d| d.code.to_string())
        .collect();
    assert_eq!(codes, ["E0075"]);
    assert_eq!(
        result.files,
        [BackendFile {
            path: PathBuf::from("src/main.cheby"),
            hash: exact_key(PANICS),
        }]
    );
    assert_eq!(
        result.manifest,
        exact_key("name = \"app\"\nversion = \"0.1.0\"\n")
    );
}

const GOOD: &str = "//! Constants.\n\n\
                    const limit: Int = 20\n\n\
                    const name: String = \"cheby\"\n\n\
                    const doubled: Int = limit * 2\n\n\
                    fn main() {\n  let _ = limit + doubled\n  let _ = name\n}\n";

/// A clean package gives every local constant's value, by symbol, as
/// `debug_texts` prints it.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn values_come_by_symbol() {
    let dir = Temp::package("values", GOOD);
    let result = backend_query(&request(&dir.0)).unwrap();
    let out = section(&result);
    assert_eq!(out.diagnostics, []);
    let values: Vec<(Symbol, &str, bool)> = out
        .values
        .iter()
        .map(|v| (v.symbol.clone(), v.text.as_str(), v.truncated))
        .collect();
    assert_eq!(
        values,
        [
            (app("doubled"), "40", false),
            (app("limit"), "20", false),
            (app("name"), "\"cheby\"", false),
        ]
    );
}

/// A value longer than the cap is cut at that many characters (D-1413).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn long_values_are_cut() {
    let dir = Temp::package("cut", GOOD);
    let mut request = request(&dir.0);
    request.max_text = 3;
    let result = backend_query(&request).unwrap();
    let name = section(&result)
        .values
        .iter()
        .find(|v| v.symbol == app("name"))
        .unwrap();
    assert_eq!((name.text.as_str(), name.truncated), ("\"ch", true));
}

const ONE_FAILS: &str = "//! One failing constant among good ones.\n\n\
                         const limit: Int = 20\n\n\
                         const broken: Int = must_be_positive(-3)\n\n\
                         const label: String = \"ok\"\n\n\
                         fn must_be_positive(n: Int) -> Int {\n  \
                         assert n > 0 as \"a size must be positive\"\n  n\n}\n\n\
                         fn main() {\n  let _ = limit + broken\n  let _ = label\n}\n";

/// One failing constant marks only itself, so the server keeps the other
/// constants' values from the last good run, marked stale (D-1413, S-20):
/// the run gives no values, since `build` gives none on `Err`.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn one_failing_constant_marks_only_itself() {
    let dir = Temp::package("one_fails", ONE_FAILS);
    let result = backend_query(&request(&dir.0)).unwrap();
    let out = section(&result);
    let marked: Vec<Option<Symbol>> = out.diagnostics.iter().map(|d| d.symbol.clone()).collect();
    assert_eq!(marked, [Some(app("broken"))]);
    assert_eq!(out.values, []);
    // The good constants' values, from a run without the failing one.
    let fixed = ONE_FAILS.replace("must_be_positive(-3)", "must_be_positive(3)");
    std::fs::write(dir.0.join("src/main.cheby"), fixed).unwrap();
    let result = backend_query(&request(&dir.0)).unwrap();
    let symbols: Vec<Symbol> = section(&result)
        .values
        .iter()
        .map(|v| v.symbol.clone())
        .collect();
    assert_eq!(symbols, [app("broken"), app("label"), app("limit")]);
}

const REACHES: &str = "//! Constants that reach other modules.\n\n\
                       import app::shape\nimport app::table\nimport app::unused\n\n\
                       const plain: Int = 20\n\n\
                       const scaled: Int = shape::scale(2)\n\n\
                       const indirect: Int = table::size + 1\n\n\
                       fn main() {\n  assert plain + scaled + indirect > unused::zero()\n}\n";

/// Each value names the package's module files its initializer reaches,
/// as D-538's seed computes them: its own, those of the functions it
/// calls and, through the initializers of the constants it reads, theirs,
/// with std's left out (D-593, D-1510).
// @decisions: D-593
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn values_name_the_modules_they_reach() {
    let dir = Temp::package("reaches", REACHES);
    let modules = [
        (
            "shape",
            "//! Scaling.\n\npub fn scale(n: Int) -> Int {\n  n * 3\n}\n",
        ),
        (
            "table",
            "//! A table size.\n\nimport app::shape\n\npub const size: Int = shape::scale(4)\n",
        ),
        (
            "unused",
            "//! Read by `main` only.\n\npub fn zero() -> Int {\n  0\n}\n",
        ),
    ];
    for (name, text) in modules {
        std::fs::write(dir.0.join(format!("src/{name}.cheby")), text).unwrap();
    }
    let result = backend_query(&request(&dir.0)).unwrap();
    let out = section(&result);
    assert_eq!(out.diagnostics, []);
    let reached = |name: &str| -> Vec<String> {
        let value = out.values.iter().find(|v| v.symbol == app(name)).unwrap();
        value
            .modules
            .as_ref()
            .unwrap()
            .iter()
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .collect()
    };
    assert_eq!(reached("plain"), ["src/main.cheby"]);
    assert_eq!(reached("scaled"), ["src/main.cheby", "src/shape.cheby"]);
    assert_eq!(
        reached("indirect"),
        ["src/main.cheby", "src/shape.cheby", "src/table.cheby"]
    );
}

/// Ranges and hashes are over normalized text: a BOM and `\r\n` do not
/// move them (D-1412).
fn normalized(name: &str, text: &str) {
    let dir = Temp::package(name, text);
    let result = backend_query(&request(&dir.0)).unwrap();
    let normal = normalize(text);
    assert_eq!(normal, PANICS);
    assert_eq!(result.files.len(), 1);
    assert_eq!(result.files.first().unwrap().hash, exact_key(PANICS));
    let out = section(&result);
    let [diag] = out.diagnostics.as_slice() else {
        panic!("{:?}", out.diagnostics);
    };
    assert_eq!(diag.symbol, Some(app("checked")));
    let range = diag.diagnostic.range.unwrap();
    assert_eq!(range, range_of(PANICS, "checked"));
    assert_eq!(range.slice(&normal), Some("checked"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn bom_file_ranges_are_in_normalized_text() {
    normalized("bom", &format!("\u{feff}{PANICS}"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn crlf_file_ranges_are_in_normalized_text() {
    normalized("crlf", &format!("\u{feff}{}", PANICS.replace('\n', "\r\n")));
    normalized("crlf_only", &PANICS.replace('\n', "\r\n"));
}

/// A front end with an error evaluates nothing (D-459, D-534).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn front_end_errors_skip_evaluation() {
    let typed = "//! A type error.\n\nconst x: Int = \"no\"\n\nfn main() {\n  let _ = x\n}\n";
    let dir = Temp::package("typed", typed);
    let result = backend_query(&request(&dir.0)).unwrap();
    assert_eq!(result.front, FrontOutcome::Errors);
    assert_eq!(
        result.constants,
        Some(Section::Skipped(FRONT_ERRORS.to_owned()))
    );
    assert_eq!(result.files.len(), 1);
}

const OUT_OF_JS_RANGE: &str = "//! A constant past the JS range.\n\n\
                               const big: Int = 9_007_199_254_740_991 * 2\n\n\
                               fn main() {\n  assert big > 0\n}\n";

/// The request's target narrows the package's targets as `cheby check
/// --target` does (D-550): in a package that targets `native` and `js`,
/// an `Int` outside the JS range is E0078 with no target and nothing with
/// `native` (D-540, D-1489).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn target_narrows_the_js_range_check() {
    let dir = Temp::package("target", OUT_OF_JS_RANGE);
    std::fs::write(
        dir.0.join("cheby.toml"),
        "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"native\", \"js\"]\n",
    )
    .unwrap();
    let both = backend_query(&request(&dir.0)).unwrap();
    let codes: Vec<String> = section(&both)
        .diagnostics
        .iter()
        .map(|d| d.diagnostic.code.to_string())
        .collect();
    assert_eq!(codes, ["E0078"]);
    assert_eq!(section(&both).values, []);
    let native = BackendRequest {
        target: Some(Target::Native),
        ..request(&dir.0)
    };
    let native = backend_query(&native).unwrap();
    assert_eq!(section(&native).diagnostics, []);
    let values: Vec<(Symbol, &str)> = section(&native)
        .values
        .iter()
        .map(|v| (v.symbol.clone(), v.text.as_str()))
        .collect();
    assert_eq!(values, [(app("big"), "18014398509481982")]);
    // As `cheby check` and `cheby check --target native` report it.
    let codes = |target| {
        let options = crate::CheckOptions {
            target,
            deny_warnings: false,
        };
        crate::check_with(&dir.0, &options)
            .unwrap()
            .diagnostics
            .iter()
            .map(|d| d.code.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(codes(None), ["E0078"]);
    assert_eq!(codes(Some(Target::Native)), Vec::<String>::new());
}

const KEYS: &str = "//! Keys whose defaults hold functions, beside a good one.\n\n\
                    import std::context\n\n\
                    type Greeter {\n  greet: fn(String) -> String,\n}\n\n\
                    fn shout(name: String) -> String {\n  \"HELLO {name}\"\n}\n\n\
                    fn exclaim(suffix: String) -> fn(String) -> String {\n  \
                    fn(name) { \"{name}{suffix}\" }\n}\n\n\
                    const greeter: context::Key<Greeter> = context::key(Greeter { greet: shout })\n\n\
                    const port: context::Key<Int> = context::key(8080)\n\n\
                    const alias: context::Key<Greeter> = greeter\n\n\
                    const loud: context::Key<fn(String) -> String> = context::key(exclaim(\"!\"))\n\n\
                    const keys: List<context::Key<Int>> = [port]\n\n\
                    fn main() {\n  let _ = context::get(port)\n  let _ = context::get(alias)\n  \
                    let _ = context::get(loud)\n  let _ = keys\n}\n";

/// A key constant whose default holds a function is E0081 at its name,
/// each one: a static closure inside a record, an alias of that key, and a
/// closure with a capture. The key with an `Int` default and a list of
/// keys beside them are not, and every diagnostic is marked with its
/// constant's symbol (D-1578, D-1589, D-1591, D-1600). `cheby check`
/// reports the same.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn a_key_default_with_a_function_is_e0081_at_each_constant() {
    let dir = Temp::package("keys", KEYS);
    let result = backend_query(&request(&dir.0)).unwrap();
    assert_eq!(result.front, FrontOutcome::Clean);
    let out = section(&result);
    assert_eq!(out.values, []);
    let found: Vec<(String, Option<Symbol>, Option<TextRange>)> = out
        .diagnostics
        .iter()
        .map(|d| {
            (
                d.diagnostic.code.to_string(),
                d.symbol.clone(),
                d.diagnostic.range,
            )
        })
        .collect();
    // The name in `const <name>: context::…`, the constant's name span.
    let at = |name: &str| {
        let declared = range_of(KEYS, &format!("const {name}: context"));
        let start = declared.start().saturating_add(6);
        let range = TextRange::at(start, u32::try_from(name.len()).unwrap());
        ("E0081".to_owned(), Some(app(name)), Some(range))
    };
    assert_eq!(found, [at("greeter"), at("alias"), at("loud")]);
    let first = &out.diagnostics[0].diagnostic;
    assert_eq!(
        first.message,
        "the constant `greeter` holds a key whose default value holds a function"
    );
    let checked = crate::check(&dir.0).unwrap();
    let rendered: Vec<(String, String)> = checked
        .diagnostics
        .iter()
        .map(|d| (d.code.to_string(), d.message.clone()))
        .collect();
    assert_eq!(rendered.len(), 3, "{rendered:?}");
    assert!(
        rendered.iter().all(|(code, _)| code == "E0081"),
        "{rendered:?}"
    );
    let notes: Vec<&str> = checked.diagnostics[0]
        .notes
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        notes,
        [
            "its value holds a function, which a program cannot embed; a key's value type may \
             hold functions, `dyn` values and handles, but its default may not"
        ]
    );
}

const GOOD_KEYS: &str = "//! Keys whose defaults are plain data.\n\n\
                         import std::context\n\n\
                         type Greeter {\n  greet: fn(String) -> String,\n}\n\n\
                         const port: context::Key<Int> = context::key(8080)\n\n\
                         const greeter: context::Key<Option<Greeter>> = \
                         context::key_without_default()\n\n\
                         const alias: context::Key<Int> = port\n\n\
                         fn main() {\n  let _ = context::get(alias)\n  \
                         let _ = context::get(greeter)\n}\n";

/// Keys whose value types hold functions but whose defaults do not are
/// clean, and an alias of a good key is too (D-1578).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn a_key_default_without_a_function_is_clean() {
    let dir = Temp::package("good_keys", GOOD_KEYS);
    let result = backend_query(&request(&dir.0)).unwrap();
    let out = section(&result);
    assert_eq!(out.diagnostics, []);
    let values: Vec<(Symbol, &str)> = out
        .values
        .iter()
        .map(|v| (v.symbol.clone(), v.text.as_str()))
        .collect();
    assert_eq!(
        values,
        [
            (app("alias"), "Key(app::port)"),
            (app("greeter"), "Key(app::greeter)"),
            (app("port"), "Key(app::port)"),
        ]
    );
    assert_eq!(crate::check(&dir.0).unwrap().diagnostics.len(), 0);
}

const DYN_KEYS: &str = "//! Keys whose defaults hold `dyn` values, beside a clean one.\n\n\
                        import std::context\n\n\
                        pub interface Named {\n  fn name(value: Self) -> String\n}\n\n\
                        pub type Cat {\n  Cat,\n}\n\n\
                        pub fn name(_cat: Cat) -> String {\n  \"cat\"\n}\n\n\
                        const pet: context::Key<dyn Named> = context::key(Cat)\n\n\
                        const pets: context::Key<List<dyn Named>> = context::key([Cat])\n\n\
                        const none: context::Key<List<dyn Named>> = context::key([])\n\n\
                        fn main() {\n  let _ = context::get(pet)\n  \
                        let _ = context::get(pets)\n  let _ = context::get(none)\n}\n";

/// A key whose default is a `dyn` value, or a list that holds one, is
/// E0081, and the message and the note name the `dyn` value; the same
/// key type with an empty list as its default is clean (D-1600).
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn a_key_default_with_a_dyn_value_is_e0081() {
    let dir = Temp::package("dyn_keys", DYN_KEYS);
    let result = backend_query(&request(&dir.0)).unwrap();
    assert_eq!(result.front, FrontOutcome::Clean);
    let out = section(&result);
    assert_eq!(out.values, []);
    let found: Vec<(String, Option<Symbol>, String, Vec<String>)> = out
        .diagnostics
        .iter()
        .map(|d| {
            (
                d.diagnostic.code.to_string(),
                d.symbol.clone(),
                d.diagnostic.message.clone(),
                d.diagnostic.notes.clone(),
            )
        })
        .collect();
    let at = |name: &str| {
        (
            "E0081".to_owned(),
            Some(app(name)),
            format!("the constant `{name}` holds a key whose default value holds a `dyn` value"),
            vec![
                "its value holds a `dyn` value, which a program cannot embed; a key's value \
                 type may hold functions, `dyn` values and handles, but its default may not"
                    .to_owned(),
            ],
        )
    };
    assert_eq!(found, [at("pet"), at("pets")]);
}

const SENDER_KEY: &str = "//! A key whose default would hold a channel's end.\n\n\
                          import std::channel\n\
                          import std::context\n\n\
                          const outbox: context::Key<Option<channel::Sender<Int>>> = \
                          context::key(Some(open()))\n\n\
                          fn open() -> channel::Sender<Int> {\n  \
                          let (sender, _) = channel::new(1)\n  sender\n}\n\n\
                          fn main() {\n  let _ = context::get(outbox)\n}\n";

/// A handle is made only by a kernel that constant evaluation does not
/// run, so a key whose default would hold a channel's end is E0077 before
/// E0081 could look at it (D-537, D-1578): E0081's walk finds handles too
/// (`cheby_runtime`'s `undescribed_finds_a_handle_inside_plain_data`), but
/// no constant's evaluation gets one.
#[test]
#[cfg_attr(
    windows,
    ignore = "runs generated code, which Windows does not until M6 (D-545)"
)]
fn a_key_default_with_a_handle_is_an_effect_first() {
    let dir = Temp::package("sender_key", SENDER_KEY);
    let result = backend_query(&request(&dir.0)).unwrap();
    let codes: Vec<String> = section(&result)
        .diagnostics
        .iter()
        .map(|d| d.diagnostic.code.to_string())
        .collect();
    assert_eq!(codes, ["E0077"]);
}

/// A root without `cheby.toml` is `no-package`.
#[test]
fn no_manifest_is_no_package() {
    let dir = std::env::temp_dir().join(format!("cheby_backend_query_{}_none", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let result = backend_query(&request(&dir));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(result, Err(BackendError::NoPackage));
}

#[test]
fn cut_counts_characters() {
    assert_eq!(cut_text("héllo".to_owned(), 2), ("hé".to_owned(), true));
    assert_eq!(cut_text("héllo".to_owned(), 5), ("héllo".to_owned(), false));
    assert_eq!(cut_text(String::new(), 0), (String::new(), false));
}

/// The files the run read are the package's own, whatever it depends on: a
/// dependency's manifest is none of them, so the facts stay current.
#[test]
fn a_dependency_is_none_of_the_files() {
    let main = "//! Uses a library.\n\nimport lib\n\nfn main() {\n  let _ = lib::f(1)\n}\n";
    let dir = Temp::package("dependency", main);
    let write = |path: &str, text: &str| {
        let path = dir.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "cheby.toml",
        "name = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { path = \"lib\" }\n",
    );
    write(
        "lib/cheby.toml",
        "name = \"lib\"\nversion = \"0.1.0\"\nkind = \"library\"\n",
    );
    write(
        "lib/src/main.cheby",
        "//! Lib.\n\npub fn f(n: Int) -> Int {\n  n\n}\n",
    );
    let result = backend_query(&BackendRequest {
        job: BackendJob::Ownership,
        ..request(&dir.0)
    })
    .unwrap();
    assert_eq!(result.front, FrontOutcome::Clean);
    let files: Vec<&Path> = result.files.iter().map(|file| &*file.path).collect();
    assert_eq!(files, [Path::new("src/main.cheby")]);
}
