//! Tests of `run_lenses` (G2 plan §4.3 E): the arrays of a package's root
//! module and of a submodule, a decoded name, the names that get no lens,
//! each command alone, the targets, the modules that are not own, a std
//! checkout, a single-file session, a single file under a package's `src/`
//! (D-2182), the handler's answer, which starts no child, and a package
//! root that is not UTF-8.
//! Front end only, so they run on Windows too (D-1516).

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use cheby_driver::analysis::{
    DefKind, FileLocation, Globals, ModuleView, Overlay, OverlayFile, PackageKind, Session,
    SessionConfig, Snapshot, StdBase, Target,
};
use serde_json::json;

use super::{RUN_MAIN, RUN_TEST, provide};
use crate::features::handlers::lens::code_lens;
use crate::features::ide::checkout_tests::Checkout;
use crate::features::ide::hover::tests::{Temp, analyze};
use crate::features::ide::lenses::{LensCommand, LensCx, lenses};
use crate::features::{Analyzed, CancelToken, RequestCx};
use crate::server::{ClientCaps, Settings};
use crate::text::lines::PositionEncoding;
use crate::text::uri::path_to_uri;

/// Both commands, as a client that runs both lists them.
fn both() -> Vec<String> {
    vec![RUN_TEST.to_owned(), RUN_MAIN.to_owned()]
}

/// One run lens as a test reads it: the text under its range, its title,
/// its command, its command line and its folder.
#[derive(Debug, PartialEq, Eq)]
struct Shown {
    on: String,
    title: String,
    command: String,
    argv: Vec<String>,
    cwd: PathBuf,
}

/// `words` as owned strings.
fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// The lens a test expects.
fn expect(on: &str, title: &str, command: &str, argv: &[&str], cwd: &Path) -> Shown {
    Shown {
        on: on.to_owned(),
        title: title.to_owned(),
        command: command.to_owned(),
        argv: owned(argv),
        cwd: cwd.to_path_buf(),
    }
}

/// No lens.
const NONE: Vec<Shown> = Vec::new();

/// The run lenses of `view` with `commands` listed and `root` as the handler
/// gives it.
fn run_lenses(
    analyzed: &Analyzed,
    view: ModuleView<'_>,
    commands: &[String],
    root: Option<&Path>,
) -> Vec<Shown> {
    let snapshot: &Snapshot = &analyzed.snapshot;
    let text = view
        .file()
        .and_then(|file| snapshot.source(file))
        .expect("a source")
        .text();
    let cx = LensCx {
        analyzed,
        view,
        interfaces: false,
        provides: false,
        client_commands: commands,
        root,
        memory: None,
    };
    provide(&cx)
        .into_iter()
        .map(|lens| {
            let start = usize::try_from(lens.range.start()).unwrap();
            let end = usize::try_from(lens.range.end()).unwrap();
            let LensCommand::Client { command, argv, cwd } = lens.command else {
                panic!("a run lens runs a client command: {lens:?}");
            };
            Shown {
                on: text
                    .get(start..end)
                    .expect("a range of the text")
                    .to_owned(),
                title: lens.title,
                command: command.to_owned(),
                argv,
                cwd,
            }
        })
        .collect()
}

/// A package `app` with `files` under `src/`, every one open.
struct Pkg {
    temp: Temp,
    analyzed: Analyzed,
}

impl Pkg {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        Self::with_manifest(name, None, files)
    }

    /// As [`Pkg::new`], with `manifest` as `cheby.toml` when given.
    fn with_manifest(name: &str, manifest: Option<&str>, files: &[(&str, &str)]) -> Self {
        let temp = Temp::package(name, files);
        if let Some(manifest) = manifest {
            std::fs::write(temp.0.join("cheby.toml"), manifest).unwrap();
        }
        let open: Vec<(PathBuf, &str)> = files
            .iter()
            .map(|(file, text)| (temp.src(file), *text))
            .collect();
        let analyzed = analyze(&temp.0, &open);
        Self { temp, analyzed }
    }

    fn root(&self) -> &Path {
        &self.temp.0
    }

    /// The run lenses of `src/<file>` with `commands` listed.
    fn lenses(&self, file: &str, commands: &[String]) -> Vec<Shown> {
        let snapshot = &*self.analyzed.snapshot;
        let file = snapshot
            .file_of(&self.temp.src(file))
            .expect("a file of the package");
        let view = snapshot.module_at(file).expect("a module");
        run_lenses(&self.analyzed, view, commands, Some(snapshot.root()))
    }
}

const ROOT: &str = "//! The root module.

import app::util

fn main() {
  assert util::double(2) == 4
}

test \"adds two\" {
  assert 1 + 1 == 2
}
";

const UTIL: &str = "//! A submodule with a `main` of its own.

pub fn double(n: Int) -> Int {
  n * 2
}

fn main() {
  assert double(1) == 2
}

test \"doubles\" {
  assert double(3) == 6
}
";

/// The root module's arrays: the package's name as the module path in
/// both, so `main`'s also runs in a library (D-2182); a submodule's: its
/// module path in both; the package root as the folder (X §7.2, D-2167).
/// The lenses sit on `main` and on the test's string, in item order.
#[test]
fn package_arrays() {
    let pkg = Pkg::new("run_package", &[("main.cheby", ROOT), ("util.cheby", UTIL)]);
    let root = pkg.root();
    assert_eq!(
        pkg.lenses("main.cheby", &both()),
        [
            expect("main", "▶ Run", RUN_MAIN, &["cheby", "run", "app"], root),
            expect(
                "\"adds two\"",
                "▶ Run test",
                RUN_TEST,
                &["cheby", "test", "--module", "app", "app \"adds two\""],
                root,
            ),
        ]
    );
    assert_eq!(
        pkg.lenses("util.cheby", &both()),
        [
            expect(
                "main",
                "▶ Run",
                RUN_MAIN,
                &["cheby", "run", "app::util"],
                root
            ),
            expect(
                "\"doubles\"",
                "▶ Run test",
                RUN_TEST,
                &[
                    "cheby",
                    "test",
                    "--module",
                    "app::util",
                    "app::util \"doubles\""
                ],
                root,
            ),
        ]
    );
}

/// A name with escapes is decoded, and its quotes are not escaped again
/// (X §0 item 4); a name with an interpolation has no name to filter by
/// and gets no lens, and the tests around it keep theirs.
#[test]
fn decoded_names() {
    let main = "//! Names.

fn main() {
  Nil
}

test \"say \\\"hi\\\"\\tthere\" {
  assert True
}

test \"counts {main}\" {
  assert True
}

test \"plain\" {
  assert True
}
";
    let pkg = Pkg::new("run_names", &[("main.cheby", main)]);
    let shown = pkg.lenses("main.cheby", &[RUN_TEST.to_owned()]);
    let argv: Vec<Vec<String>> = shown.into_iter().map(|lens| lens.argv).collect();
    assert_eq!(
        argv,
        [
            owned(&[
                "cheby",
                "test",
                "--module",
                "app",
                "app \"say \"hi\"\tthere\""
            ]),
            owned(&["cheby", "test", "--module", "app", "app \"plain\""]),
        ]
    );
}

/// An unclosed test name gets no lens.
#[test]
fn unclosed_name() {
    let main = "//! An unclosed name.

fn main() {
  Nil
}

test \"open
";
    let pkg = Pkg::new("run_unclosed", &[("main.cheby", main)]);
    let shown = pkg.lenses("main.cheby", &both());
    let on: Vec<&str> = shown.iter().map(|lens| lens.on.as_str()).collect();
    assert_eq!(on, ["main"]);
}

/// Without `clientCommands`, or with only other commands, there is no
/// run lens (D-1397, D-2167).
#[test]
fn none_without_client_commands() {
    let pkg = Pkg::new(
        "run_no_commands",
        &[("main.cheby", ROOT), ("util.cheby", UTIL)],
    );
    assert_eq!(pkg.lenses("main.cheby", &[]), NONE);
    let others = [
        "cheby.run".to_owned(),
        "cheby.runtest".to_owned(),
        "cheby.noop".to_owned(),
    ];
    assert_eq!(pkg.lenses("main.cheby", &others), NONE);
}

/// Each lens needs its own command listed: `cheby.runTest` alone gives the
/// test's lens, `cheby.runMain` alone `main`'s (D-2167).
#[test]
fn one_command_its_lenses() {
    let pkg = Pkg::new(
        "run_one_command",
        &[("main.cheby", ROOT), ("util.cheby", UTIL)],
    );
    let titles = |commands: &[String]| -> Vec<(String, String)> {
        pkg.lenses("main.cheby", commands)
            .into_iter()
            .map(|lens| (lens.on, lens.command))
            .collect()
    };
    assert_eq!(
        titles(&[RUN_TEST.to_owned()]),
        [("\"adds two\"".to_owned(), RUN_TEST.to_owned())]
    );
    assert_eq!(
        titles(&[RUN_MAIN.to_owned()]),
        [("main".to_owned(), RUN_MAIN.to_owned())]
    );
}

/// A test or a `main` marked `@target(js)` exists only on `js`, where
/// `cheby test` and `cheby run` find it with `--target js` alone (D-597,
/// D-1333, D-2410). So do those of a module whose `@!target(js)` leaves out
/// `native`, and of a package whose `targets` do.
#[test]
fn not_on_native() {
    let main = "//! Targets.

@target(js)
fn main() {
  Nil
}

@target(js)
test \"only on js\" {
  assert True
}

test \"on native\" {
  assert 1 + 1 == 2
}
";
    let web = "//! A module for `js` only.

@!target(js)

pub fn one() -> Int {
  1
}

test \"on js\" {
  assert one() == 1
}
";
    let pkg = Pkg::new("run_targets", &[("main.cheby", main), ("web.cheby", web)]);
    let commands = |pkg: &Pkg, file: &str| -> Vec<String> {
        pkg.lenses(file, &both())
            .into_iter()
            .map(|lens| lens.argv.join(" "))
            .collect()
    };
    assert_eq!(
        commands(&pkg, "main.cheby"),
        [
            "cheby run --target js app",
            "cheby test --target js --module app app \"only on js\"",
            "cheby test --module app app \"on native\"",
        ]
    );
    assert_eq!(
        commands(&pkg, "web.cheby"),
        ["cheby test --target js --module app::web app::web \"on js\""]
    );
    let js = Pkg::with_manifest(
        "run_js_package",
        Some("name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"js\"]\n"),
        &[("main.cheby", ROOT), ("util.cheby", UTIL)],
    );
    let lenses = commands(&js, "main.cheby");
    assert_eq!(lenses.len(), 2, "{lenses:?}");
    assert!(
        lenses.iter().all(|line| line.contains(" --target js ")),
        "{lenses:?}"
    );
}

/// The std base's snapshot, which a std document opened in a package's
/// session reads (A §6.3), built once for these tests.
fn std_base() -> &'static Analyzed {
    static BASE: OnceLock<(Arc<StdBase>, Analyzed)> = OnceLock::new();
    &BASE
        .get_or_init(|| {
            let base = StdBase::build(Arc::new(Globals::new())).expect("std checks");
            let analyzed = Analyzed::new(Arc::clone(base.snapshot()));
            (base, analyzed)
        })
        .1
}

/// A module that is not one of the session's own gets no run lens, though
/// it has tests on `native` (D-597, D-1397, D-2167): std's modules, as a
/// std document opened in a package's session reads them (A §6.3).
#[test]
fn not_own_module() {
    let analyzed = std_base();
    let snapshot = &*analyzed.snapshot;
    let mut tests = 0_usize;
    for view in snapshot.all_modules() {
        let is_std = view
            .file()
            .and_then(|file| snapshot.location(file))
            .is_some_and(|location| matches!(location, FileLocation::Std(_)));
        let Some(resolved) = view.resolved().filter(|_| is_std && view.tree().is_some()) else {
            continue;
        };
        assert!(!view.is_own(), "{view:?}");
        let native = resolved
            .items
            .iter()
            .filter(|item| item.kind == DefKind::Test)
            .filter(|item| item.attrs.targets.contains(Target::Native))
            .count();
        tests = tests.saturating_add(native);
        assert_eq!(
            run_lenses(analyzed, view, &both(), Some(snapshot.root())),
            NONE,
            "{view:?}"
        );
    }
    assert!(tests > 0, "std has tests on native to leave out");
}

/// A std checkout's session gets no run lens, though its modules are its
/// own (D-1700, D-2167): std's tests run through `cargo xtask test-std`.
#[test]
fn std_checkout_none() {
    let probe = "//! A probe of the run-lens tests.

fn main() {
  Nil
}

test \"in a checkout\" {
  assert True
}
";
    let checkout = Checkout::new("run_lenses");
    let analyzed = checkout.analyze(&[("std/probe_run.cheby", probe)]);
    let snapshot = &*analyzed.snapshot;
    let file = snapshot
        .file_of(&checkout.at("std/probe_run.cheby"))
        .expect("the probe");
    let view = snapshot.module_at(file).expect("a module");
    assert!(view.is_own());
    assert_eq!(
        run_lenses(&analyzed, view, &both(), Some(snapshot.root())),
        NONE
    );
}

/// A single-file session (D-1371, D-1949): the file by its plain path,
/// names under `script`, and the file's folder, the handler giving no
/// root (D-2167).
#[test]
fn single_file_arrays() {
    let temp = Temp::package("run_single", &[]);
    let folder = temp.0.join("loose");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("probe.cheby");
    let text = "//! A lone file.

fn main() {
  Nil
}

test \"alone\" {
  assert True
}
";
    std::fs::write(&file, text).unwrap();
    let analyzed = single_file(&file, text, true);
    let snapshot = &*analyzed.snapshot;
    let id = snapshot.file_of(&file).expect("the file");
    let view = snapshot.module_at(id).expect("a module");
    let path = file.to_str().unwrap();
    assert_eq!(
        run_lenses(&analyzed, view, &both(), None),
        [
            expect("main", "▶ Run", RUN_MAIN, &["cheby", "run", path], &folder),
            expect(
                "\"alone\"",
                "▶ Run test",
                RUN_TEST,
                &["cheby", "test", path, "script \"alone\""],
                &folder,
            ),
        ]
    );
}

/// `file`, holding `text`, analyzed in a single-file session of its own
/// (D-1949), as the server routes it, `strict` or not.
fn single_file(file: &Path, text: &str, strict: bool) -> Analyzed {
    let folder = file.parent().expect("a folder").to_path_buf();
    let mut session = Session::new(SessionConfig {
        root: folder,
        kind: PackageKind::SingleFile {
            file: file.to_path_buf(),
            strict,
        },
        target: None,
        globals: Arc::new(Globals::new()),
    });
    let overlay = Overlay {
        files: [(
            file.to_path_buf(),
            OverlayFile {
                text: Arc::from(text),
                version: 1,
                stamp: 1,
            },
        )]
        .into(),
    };
    let live = session.analyze_live(&overlay).expect("a run");
    let analyzed = Analyzed::new(live.snapshot.expect("a snapshot"));
    assert!(analyzed.snapshot.is_single_file());
    analyzed
}

/// A file under a package's `src/` whose name is no module name is served
/// alone, but the CLI refuses to take it alone, so it gets no run lens; a
/// file of the same package outside `src/` keeps its lenses (D-1949,
/// D-2182).
#[test]
fn not_a_module_none() {
    let temp = Temp::package(
        "run_not_a_module",
        &[("main.cheby", ROOT), ("util.cheby", UTIL)],
    );
    let text = "//! A file whose name is no module name.

fn main() {
  Nil
}

test \"alone\" {
  assert True
}
";
    let lenses_of = |file: &Path| {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
        let analyzed = single_file(file, text, false);
        let snapshot = &*analyzed.snapshot;
        let id = snapshot.file_of(file).expect("the file");
        let view = snapshot.module_at(id).expect("a module");
        run_lenses(&analyzed, view, &both(), None)
    };
    for name in ["Bad-Name.cheby", "test.cheby"] {
        assert_eq!(lenses_of(&temp.src(name)), NONE, "{name}");
    }
    let tool = temp.0.join("scripts").join("tool.cheby");
    let on: Vec<String> = lenses_of(&tool).into_iter().map(|lens| lens.on).collect();
    assert_eq!(on, ["main", "\"alone\""]);
}

/// The handler's answer to a lens request carries the run lenses with
/// their one argument, and no effect, so no child starts (X §7.2, R-20);
/// with `lenses.enable` off it answers `null` (D-1376, D-2167).
#[test]
fn handler_starts_no_child() {
    let pkg = Pkg::new("run_handler", &[("main.cheby", ROOT), ("util.cheby", UTIL)]);
    let uri = path_to_uri(&pkg.temp.src("main.cheby")).unwrap();
    let params = json!({ "textDocument": { "uri": uri.as_str() } });
    let mut settings = Settings {
        client_commands: both(),
        ..Settings::default()
    };
    settings.lenses.interfaces = false;
    let caps = ClientCaps::default();
    let cancel = CancelToken::new();
    let answer = |settings: &Settings| {
        let cx = RequestCx {
            settings,
            caps: &caps,
            encoding: PositionEncoding::Utf16,
            cancel: &cancel,
            std: &crate::features::stdlib::StdService::none(),
            uris: &crate::text::uri::UriMap::new(),
            constants: None,
            memory: crate::features::MemoryByRoot::new(),
            reports: None,
        };
        code_lens(&cx, &pkg.analyzed, params.clone()).expect("an answer")
    };
    let output = answer(&settings);
    assert!(output.effects.is_empty(), "{:?}", output.effects);
    let root = pkg.root().to_str().unwrap();
    assert_eq!(
        output.value,
        json!([
            {
                "range": {
                    "start": { "line": 4, "character": 3 },
                    "end": { "line": 4, "character": 7 },
                },
                "command": {
                    "title": "▶ Run",
                    "command": "cheby.runMain",
                    "arguments": [{ "command": ["cheby", "run", "app"], "cwd": root }],
                },
            },
            {
                "range": {
                    "start": { "line": 8, "character": 5 },
                    "end": { "line": 8, "character": 15 },
                },
                "command": {
                    "title": "▶ Run test",
                    "command": "cheby.runTest",
                    "arguments": [{
                        "command": ["cheby", "test", "--module", "app", "app \"adds two\""],
                        "cwd": root,
                    }],
                },
            },
        ])
    );
    settings.lenses.enable = false;
    let output = answer(&settings);
    assert!(output.effects.is_empty(), "{:?}", output.effects);
    assert_eq!(output.value, serde_json::Value::Null);
}

/// The run lenses join the other providers in range order (G2 plan §1.9):
/// a type's interface lens before `main`'s, which comes before the test's.
#[test]
fn in_range_order_with_facts() {
    let main = "//! A type, `main` and a test.

type Point {
  x: Int,
}

fn show(p: Point) -> String {
  \"{p.x}\"
}

fn main() {
  assert show(Point { x: 1 }) == \"1\"
}

test \"shows\" {
  assert show(Point { x: 2 }) == \"2\"
}
";
    let pkg = Pkg::new("run_order", &[("main.cheby", main)]);
    let snapshot = &*pkg.analyzed.snapshot;
    let file = snapshot.file_of(&pkg.temp.src("main.cheby")).unwrap();
    let view = snapshot.module_at(file).unwrap();
    let commands = both();
    let cx = LensCx {
        analyzed: &pkg.analyzed,
        view,
        interfaces: true,
        provides: false,
        client_commands: &commands,
        root: Some(snapshot.root()),
        memory: None,
    };
    let titles: Vec<String> = lenses(&cx).into_iter().map(|lens| lens.title).collect();
    assert_eq!(titles, ["satisfies Show", "▶ Run", "▶ Run test"]);
}

/// A path that is not UTF-8, which a command line as JSON cannot carry.
#[cfg(unix)]
fn not_utf8() -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/run_lenses_\xff"))
}

/// A path that is not UTF-8, which a command line as JSON cannot carry.
#[cfg(windows)]
fn not_utf8() -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    // `C:\r` with an unpaired surrogate.
    PathBuf::from(std::ffi::OsString::from_wide(&[
        0x43, 0x3A, 0x5C, 0x72, 0xD800,
    ]))
}

/// A package root that is not UTF-8 gives no run lens, and the other
/// lenses of the document stay: the handler would fail the whole request
/// on a `cwd` it cannot write as JSON.
#[cfg(any(unix, windows))]
#[test]
fn not_utf8_root_none() {
    let main = "//! A type, `main` and a test.

type Point {
  x: Int,
}

fn show(p: Point) -> String {
  \"{p.x}\"
}

fn main() {
  assert show(Point { x: 1 }) == \"1\"
}

test \"shows\" {
  assert show(Point { x: 2 }) == \"2\"
}
";
    let pkg = Pkg::new("run_not_utf8", &[("main.cheby", main)]);
    let root = not_utf8();
    assert!(root.to_str().is_none(), "{root:?}");
    let snapshot = &*pkg.analyzed.snapshot;
    let file = snapshot.file_of(&pkg.temp.src("main.cheby")).unwrap();
    let view = snapshot.module_at(file).unwrap();
    assert_eq!(run_lenses(&pkg.analyzed, view, &both(), Some(&root)), NONE);
    let commands = both();
    let cx = LensCx {
        analyzed: &pkg.analyzed,
        view,
        interfaces: true,
        provides: false,
        client_commands: &commands,
        root: Some(&root),
        memory: None,
    };
    let titles: Vec<String> = lenses(&cx).into_iter().map(|lens| lens.title).collect();
    assert_eq!(titles, ["satisfies Show"]);
}
