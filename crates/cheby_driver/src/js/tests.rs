//! JS builds from the outside: the files that the flags ask for, and what a
//! build takes from the cache of an earlier one.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::{JsOutput, build_js};
use crate::cache::{BuildId, CacheLog, Store};
use crate::{BuildOptions, BuildOutcome, Cache, Profile};

/// A package and a cache in a fresh directory, removed on drop.
struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str, manifest: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("cheby_js_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let fixture = Self(dir);
        let head = "name = \"app\"\nversion = \"0.1.0\"\n";
        fixture.write("cheby.toml", &format!("{head}{manifest}"));
        for (path, text) in files {
            fixture.write(path, text);
        }
        fixture
    }

    fn package(&self) -> PathBuf {
        self.0.join("app")
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.package().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Builds with the cache `cache`, and gives the lookups of JS records and
    /// the modules parsed.
    fn build(&self, options: &BuildOptions, js: JsOutput, cache: &str) -> Result<Built, String> {
        let log = self.0.join("log");
        let _ = fs::remove_file(&log);
        let store = Store::open(&self.0.join(cache), BuildId([7; 16])).unwrap();
        let cache = Cache::with_store(store, CacheLog::new(Some(log.clone())));
        let outcome = build_js(&self.package(), options, js, &cache, &mut |_| {})
            .map_err(|e| e.message().to_owned())?;
        cache.finish(true).unwrap();
        let log = fs::read_to_string(&log).unwrap_or_default();
        let lines = |prefix: &str| {
            let mut lines: Vec<String> = log
                .lines()
                .filter_map(|line| line.strip_prefix(prefix))
                .map(str::to_owned)
                .collect();
            lines.sort();
            lines
        };
        match outcome {
            BuildOutcome::Linked { .. } | BuildOutcome::Compiled(_) => Ok(Built {
                lookups: lines("code.js "),
                parses: lines("parse "),
                files: files(&self.package().join("build")),
            }),
            BuildOutcome::CompileFailed(output) => Err(output.render()),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Built {
    lookups: Vec<String>,
    parses: Vec<String>,
    /// The files in `build/`, each text by its path.
    files: BTreeMap<String, String>,
}

impl Built {
    fn has(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }
}

/// Whether the file at `path` has the extension `extension`.
fn is(path: &str, extension: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e == extension)
}

/// The files in `dir`, each text by its path.
fn files(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut work = vec![dir.to_path_buf()];
    while let Some(at) = work.pop() {
        let Ok(entries) = fs::read_dir(&at) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                work.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().to_string_lossy();
                out.insert(name.replace('\\', "/"), fs::read_to_string(&path).unwrap());
            }
        }
    }
    out
}

const MAIN: &str = "//! Root.\n\nimport app::b\nimport std::io\n\n\
    fn main() {\n  let n = b::twice(2)\n  let all = b::limits()\n  io::println(\"{n} {all:?}\")\n}\n";
const B: &str = "//! B.\n\nconst low: Int = 1\n\nconst limits_list: List<Int> = [low, 20]\n\n\
    pub fn limits() -> List<Int> {\n  limits_list\n}\n\n\
    pub fn twice(n: Int) -> Int {\n  n * 2\n}\n";

/// A build takes the records of the modules that did not change from the
/// cache, and gives what a build without a cache gives.
#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn an_edit_builds_only_the_records_that_it_changes() {
    let files = [("src/main.cheby", MAIN), ("src/b.cheby", B)];
    let fixture = Fixture::new("edit", "", &files);
    let build = |cache: &str| {
        let options = BuildOptions::default();
        fixture.build(&options, JsOutput::default(), cache).unwrap()
    };
    let first = build("warm");
    assert_eq!(first.lookups, ["app miss", "app::b miss", "app::b miss"]);
    assert!(first.files["js/app/app/b.cheby.mjs"].contains("$listOf([1, 20])"));

    let second = build("warm");
    assert_eq!(second.lookups, ["app hit", "app::b hit", "app::b hit"]);
    assert_eq!(second.files, first.files);

    // A body that no other module reads.
    fixture.write("src/b.cheby", &B.replace("n * 2", "n * 3"));
    let body = build("warm");
    assert!(
        body.lookups.contains(&"app hit".to_owned()),
        "{:?}",
        body.lookups
    );
    assert!(body.files["js/app/app/b.cheby.mjs"].contains("n * 3"));
    assert_eq!(body.files, build("cold-body").files);

    // The value of a constant, which no type shows.
    fixture.write("src/b.cheby", &B.replace("[low, 20]", "[low, 30]"));
    let value = build("warm");
    assert!(
        value.lookups.contains(&"app hit".to_owned()),
        "{:?}",
        value.lookups
    );
    assert!(value.files["js/app/app/b.cheby.mjs"].contains("$listOf([1, 30])"));
    assert_eq!(value.files, build("cold-value").files);
}

/// D-258: whether a function waits is no part of its interface. A body edit
/// that makes `b::twice` wait keeps the record of the root, which calls it,
/// and the link makes both functions generators, as a build without a cache
/// does. Both bodies reach the same foreign function first, which is a fact of
/// the interface (D-2780).
// @decisions: D-258
#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn a_body_that_starts_to_wait_keeps_the_records_of_its_callers() {
    let b = B
        .replace("//! B.\n", "//! B.\n\nimport std::io\n")
        .replace("  n * 2\n", "  io::print(\"\")\n  n * 2\n");
    let files = [("src/main.cheby", MAIN), ("src/b.cheby", &*b)];
    let fixture = Fixture::new("waits", "", &files);
    let build = |cache: &str| {
        let options = BuildOptions::default();
        fixture.build(&options, JsOutput::default(), cache).unwrap()
    };
    let root = "js/app/app/main.cheby.mjs";
    let plain = build("warm");
    assert!(
        plain.files[root].contains("function app$main("),
        "{}",
        plain.files[root]
    );
    let waiting = b.replace("  n * 2\n", "  let _ = io::read_line()\n  n * 2\n");
    fixture.write("src/b.cheby", &waiting);
    let edited = build("warm");
    assert!(
        edited.lookups.contains(&"app hit".to_owned()),
        "{:?}",
        edited.lookups
    );
    assert!(
        edited.files[root].contains("function* app$main$s("),
        "{}",
        edited.files[root]
    );
    assert!(edited.files["js/app/app/b.cheby.mjs"].contains("function* app$b$twice$s("));
    assert_eq!(edited.files, build("cold").files);
}

/// D-2297: a build with a foreign file that imports `cheby:ffi` has the
/// types of that module beside it, and a build without one has neither.
// @decisions: D-2297
#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn the_helpers_of_foreign_files_come_with_their_types() {
    let main = "//! Root.\n\n@external(js, \"./host.mjs\", \"one\")\nfn one() -> Option<Int>\n\n\
        fn main() {\n  let _ = one()\n}\n";
    let host = |import: &str| format!("{import}export const one = () => undefined;\n");
    let fixture = Fixture::new(
        "helpers",
        "targets = [\"js\"]\ncapabilities = [\"foreign\"]\n",
        &[
            ("src/main.cheby", main),
            (
                "src/host.mjs",
                &host("import { some } from \"cheby:ffi\";\n"),
            ),
        ],
    );
    let build = || {
        let _ = fs::remove_dir_all(fixture.package().join("build"));
        fixture
            .build(&BuildOptions::default(), JsOutput::default(), "cache")
            .unwrap()
    };
    let paths = ["js/app/runtime-js/ffi.mjs", "js/app/runtime-js/ffi.d.mts"];
    let with = build();
    assert_eq!(paths.map(|path| with.has(path)), [true, true]);
    assert_eq!(with.files[paths[1]], cheby_js::types::FFI);
    fixture.write("src/host.mjs", &host(""));
    let without = build();
    assert!(!without.has(paths[1]));
}

/// D-2369: a build checks an unchanged module whose record is missing after
/// its lookups, and no other: here the root, whose record depends on the
/// interface of `c` though its check reads only `b`'s.
#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn a_missing_record_checks_only_its_module() {
    const C: &str = "//! C.\n\npub fn one() -> Int {\n  1\n}\n";
    let main = "//! Root.\n\nimport app::b\nimport app::d\nimport std::io\n\n\
        fn main() {\n  let n = b::two()\n  let m = d::three()\n  io::println(\"{n} {m}\")\n}\n";
    let files = [
        ("src/main.cheby", main),
        (
            "src/b.cheby",
            "//! B.\n\nimport app::c\n\npub fn two() -> Int {\n  c::one() + 1\n}\n",
        ),
        ("src/c.cheby", C),
        ("src/d.cheby", "//! D.\n\npub fn three() -> Int {\n  3\n}\n"),
    ];
    let fixture = Fixture::new("second", "", &files);
    let build = |cache: &str| {
        let options = BuildOptions::default();
        fixture.build(&options, JsOutput::default(), cache).unwrap()
    };
    build("warm");
    fixture.write(
        "src/c.cheby",
        &format!("{C}\npub fn extra() -> Int {{\n  1\n}}\n"),
    );
    let warm = build("warm");
    assert_eq!(
        warm.lookups,
        ["app miss", "app::b miss", "app::c miss", "app::d hit"]
    );
    assert_eq!(warm.parses, ["app", "app::b", "app::c"]);
    assert_eq!(warm.files, build("cold").files);
}

/// D-2255 to D-2259: what each flag writes, and where.
// @decisions: D-2255, D-2256, D-2257, D-2259, D-2297
#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn the_flags_choose_the_files() {
    let files = [("src/main.cheby", MAIN), ("src/b.cheby", B)];
    let fixture = Fixture::new("flags", "", &files);
    let build = |release: bool, js: JsOutput, output: Option<&str>| {
        let _ = fs::remove_dir_all(fixture.package().join("build"));
        let options = BuildOptions {
            output: output.map(|path| fixture.package().join("build").join(path)),
            profile: if release {
                Profile::Release
            } else {
                Profile::Debug
            },
            ..BuildOptions::default()
        };
        fixture.build(&options, js, "cache")
    };
    let plain = JsOutput::default();
    let maps = JsOutput {
        source_maps: true,
        ..plain
    };
    let bundle = JsOutput {
        bundle: true,
        ..plain
    };

    let debug = build(false, plain, None).unwrap();
    for path in [
        "js/app/main.mjs",
        "js/app/program.mjs",
        "js/app/program.d.mts",
        "js/app/app/b.cheby.mjs",
        "js/app/app/b.cheby.mjs.map",
        "js/app/std/io.mjs",
        "js/app/runtime-js/rt.mjs",
    ] {
        assert!(debug.has(path), "no {path}");
    }
    let code = &debug.files["js/app/app/b.cheby.mjs"];
    assert!(
        code.ends_with("//# sourceMappingURL=b.cheby.mjs.map\n"),
        "{code}"
    );
    assert!(debug.files["js/app/app/b.cheby.mjs.map"].contains("pub fn twice"));

    let release = build(true, plain, Some("out")).unwrap();
    assert!(release.has("out/main.mjs"));
    assert!(release.files.keys().all(|path| !is(path, "map")));
    let apart = build(true, maps, None).unwrap();
    assert!(apart.has("js/app.maps/app/main.cheby.mjs.map"));
    assert_eq!(
        apart.files["js/app/main.mjs"],
        release.files["out/main.mjs"]
    );
    assert!(
        apart
            .files
            .iter()
            .all(|(path, text)| { !is(path, "mjs") || !text.contains("sourceMappingURL") })
    );

    let one = build(false, bundle, None).unwrap();
    let paths: Vec<&str> = one.files.keys().map(String::as_str).collect();
    assert_eq!(paths, ["js/app.d.mts", "js/app.mjs", "js/app.mjs.map"]);
    let small = JsOutput {
        minify: true,
        ..bundle
    };
    let small = build(true, small, Some("a.js")).unwrap();
    let paths: Vec<&str> = small.files.keys().map(String::as_str).collect();
    assert_eq!(paths, ["a.js"]);
    assert!(small.files["a.js"].len() < one.files["js/app.mjs"].len() / 2);

    let alone = JsOutput {
        minify: true,
        ..plain
    };
    let error = build(false, alone, None).err();
    assert_eq!(error.as_deref(), Some("`--minify` needs `--bundle`"));
}

/// D-1852, D-2258: a library writes nothing, and an error in a foreign file
/// is found and has the place of its `@external`, also when nothing changed.
// @decisions: D-1852
#[test]
#[cfg_attr(
    windows,
    ignore = "std::digest needs ring, which Windows gets in M6 (D-2130)"
)]
fn a_library_is_checked_whole_and_writes_nothing() {
    const ROOT: &str = "//! Root.\n\n@external(js, \"./area.mjs\", \"area\")\n\
        pub fn area(side: Float) -> Float\n";
    let manifest = "kind = \"library\"\ntargets = [\"js\"]\ncapabilities = [\"foreign\"]\n";
    let fixture = Fixture::new("library", manifest, &[("src/lib.cheby", ROOT)]);
    let build = || fixture.build(&BuildOptions::default(), JsOutput::default(), "cache");
    for _ in 0..2 {
        let error = build().err().unwrap();
        assert!(error.starts_with("src/lib.cheby:3:"), "{error}");
        assert!(error.contains("area.mjs"), "{error}");
    }
    fixture.write(
        "src/area.mjs",
        "export const area = (side) => side * side;\n",
    );
    for _ in 0..2 {
        assert!(build().unwrap().files.is_empty());
    }
}
