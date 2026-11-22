//! The standard library's sources and catalog (G2, D-450, D-451).
//!
//! The sources in `std/` at the repository root are embedded in the
//! toolchain (D-450), so `cheby` works from any directory and builds are
//! deterministic. M3 replaces this with precompiled std (D-256).
//! Std modules are parsed and checked lazily, when a build reaches them.
//! A user build skips their `test` blocks, which only testing std itself
//! checks and runs (D-479).

/// One shipped standard-library module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StdModule {
    /// The path under `std`: `io`, `json::decode`.
    pub path: &'static str,
    pub source: &'static str,
}

/// The shipped modules, sorted by path. Exactly the `.cheby` files under
/// `std/` (a test checks it).
pub const STD_MODULES: &[StdModule] = &[
    StdModule {
        path: "base64",
        source: include_str!("../../../std/base64.cheby"),
    },
    StdModule {
        path: "bigint",
        source: include_str!("../../../std/bigint.cheby"),
    },
    StdModule {
        path: "bool",
        source: include_str!("../../../std/bool.cheby"),
    },
    StdModule {
        path: "bytes",
        source: include_str!("../../../std/bytes.cheby"),
    },
    StdModule {
        path: "channel",
        source: include_str!("../../../std/channel.cheby"),
    },
    StdModule {
        path: "context",
        source: include_str!("../../../std/context.cheby"),
    },
    StdModule {
        path: "digest",
        source: include_str!("../../../std/digest.cheby"),
    },
    StdModule {
        path: "duration",
        source: include_str!("../../../std/duration.cheby"),
    },
    StdModule {
        path: "env",
        source: include_str!("../../../std/env.cheby"),
    },
    StdModule {
        path: "f32",
        source: include_str!("../../../std/f32.cheby"),
    },
    StdModule {
        path: "fiber",
        source: include_str!("../../../std/fiber.cheby"),
    },
    StdModule {
        path: "file",
        source: include_str!("../../../std/file.cheby"),
    },
    StdModule {
        path: "filepath",
        source: include_str!("../../../std/filepath.cheby"),
    },
    StdModule {
        path: "float",
        source: include_str!("../../../std/float.cheby"),
    },
    StdModule {
        path: "function",
        source: include_str!("../../../std/function.cheby"),
    },
    StdModule {
        path: "heap",
        source: include_str!("../../../std/heap.cheby"),
    },
    StdModule {
        path: "hex",
        source: include_str!("../../../std/hex.cheby"),
    },
    StdModule {
        path: "http",
        source: include_str!("../../../std/http.cheby"),
    },
    StdModule {
        path: "i16",
        source: include_str!("../../../std/i16.cheby"),
    },
    StdModule {
        path: "i32",
        source: include_str!("../../../std/i32.cheby"),
    },
    StdModule {
        path: "i64",
        source: include_str!("../../../std/i64.cheby"),
    },
    StdModule {
        path: "i8",
        source: include_str!("../../../std/i8.cheby"),
    },
    StdModule {
        path: "int",
        source: include_str!("../../../std/int.cheby"),
    },
    StdModule {
        path: "io",
        source: include_str!("../../../std/io.cheby"),
    },
    StdModule {
        path: "json",
        source: include_str!("../../../std/json.cheby"),
    },
    StdModule {
        path: "json::decode",
        source: include_str!("../../../std/json/decode.cheby"),
    },
    // The internal module of D-361 that `json` and `json::decode` both
    // import; its items are package-visible only (D-483).
    StdModule {
        path: "json::tree",
        source: include_str!("../../../std/json/tree.cheby"),
    },
    StdModule {
        path: "list",
        source: include_str!("../../../std/list.cheby"),
    },
    StdModule {
        path: "log",
        source: include_str!("../../../std/log.cheby"),
    },
    StdModule {
        path: "map",
        source: include_str!("../../../std/map.cheby"),
    },
    StdModule {
        path: "multimap",
        source: include_str!("../../../std/multimap.cheby"),
    },
    StdModule {
        path: "net",
        source: include_str!("../../../std/net.cheby"),
    },
    StdModule {
        path: "nil",
        source: include_str!("../../../std/nil.cheby"),
    },
    StdModule {
        path: "ops",
        source: include_str!("../../../std/ops.cheby"),
    },
    StdModule {
        path: "option",
        source: include_str!("../../../std/option.cheby"),
    },
    StdModule {
        path: "order",
        source: include_str!("../../../std/order.cheby"),
    },
    StdModule {
        path: "ordered_map",
        source: include_str!("../../../std/ordered_map.cheby"),
    },
    StdModule {
        path: "ordered_multimap",
        source: include_str!("../../../std/ordered_multimap.cheby"),
    },
    StdModule {
        path: "ordered_set",
        source: include_str!("../../../std/ordered_set.cheby"),
    },
    StdModule {
        path: "process",
        source: include_str!("../../../std/process.cheby"),
    },
    StdModule {
        path: "random",
        source: include_str!("../../../std/random.cheby"),
    },
    StdModule {
        path: "result",
        source: include_str!("../../../std/result.cheby"),
    },
    StdModule {
        path: "runtime",
        source: include_str!("../../../std/runtime.cheby"),
    },
    StdModule {
        path: "secret",
        source: include_str!("../../../std/secret.cheby"),
    },
    StdModule {
        path: "selector",
        source: include_str!("../../../std/selector.cheby"),
    },
    StdModule {
        path: "set",
        source: include_str!("../../../std/set.cheby"),
    },
    StdModule {
        path: "sorted_map",
        source: include_str!("../../../std/sorted_map.cheby"),
    },
    StdModule {
        path: "sorted_multimap",
        source: include_str!("../../../std/sorted_multimap.cheby"),
    },
    StdModule {
        path: "sorted_set",
        source: include_str!("../../../std/sorted_set.cheby"),
    },
    StdModule {
        path: "string",
        source: include_str!("../../../std/string.cheby"),
    },
    StdModule {
        path: "time",
        source: include_str!("../../../std/time.cheby"),
    },
    StdModule {
        path: "time::instant",
        source: include_str!("../../../std/time/instant.cheby"),
    },
    StdModule {
        path: "u16",
        source: include_str!("../../../std/u16.cheby"),
    },
    StdModule {
        path: "u32",
        source: include_str!("../../../std/u32.cheby"),
    },
    StdModule {
        path: "u64",
        source: include_str!("../../../std/u64.cheby"),
    },
    StdModule {
        path: "u8",
        source: include_str!("../../../std/u8.cheby"),
    },
    StdModule {
        path: "url",
        source: include_str!("../../../std/url.cheby"),
    },
    StdModule {
        path: "uuid",
        source: include_str!("../../../std/uuid.cheby"),
    },
];

/// Modules written before the checker can check them (D-486):
/// embedded so tests can run phase A on them, but never loaded. Each stays
/// in [`PLANNED_STD_MODULES`], so importing one is still E0038 (D-451),
/// until it is promoted to [`STD_MODULES`]. Sorted by path. Empty: every
/// M1 module is promoted; later tiers may stage modules here again.
pub const STAGED_STD_MODULES: &[StdModule] = &[];

/// Modules the standard-library spec plans that `std/` does not ship yet.
/// Importing one is E0038, not E0039 (D-451). Sorted.
///
/// D-989's end state was an empty list: tier 3 shipped whole in M3, and
/// tier 4's `std::context` and `std::log` shipped on native before M4's
/// JS runtime (D-1049, D-1563, D-1614). D-1846 plans two modules again,
/// `std::gen` and `std::property`, whose pages are written before their
/// first wave ships them (D-1847). This crate's unit tests also keep
/// E0038 tested on the made-up module of `PROBE_PLANNED_STD_MODULES`
/// (D-1296, D-1633).
pub const PLANNED_STD_MODULES: &[&str] = &["gen", "property"];

/// Spec tests of shipped modules that `std/` may lack while a milestone is
/// in progress (D-728), as `(module, test name, milestone)`: the module's
/// path under `std`, the name of a `test` block of its page in
/// `docs/stdlib/`, and the milestone, such as `"M2"`. A module may ship
/// before all its behavior exists. The spec-test guard, a unit test of
/// this module, accepts a listed test as absent while its milestone is the
/// one in effect (`tests/milestone`, or `CHEBY_MILESTONE`, D-544). Past
/// that milestone the entry fails the guard, and so does an entry whose
/// test is in `std/`.
///
/// M2's first slice shipped `std::fiber`, `std::channel` and
/// `std::duration` before cancellation, timers, selectors and detached
/// fibers existed (D-754). Their spec tests have all moved into `std/`
/// since (D-728), and so have those of M4's native kernels (D-1097 to
/// D-1099, D-1102). The entries of D-1821's `generator` functions wait
/// for `std::gen`. An entry's comment names what its test needs and the
/// package that brings it.
pub const PENDING_SPEC_TESTS: &[(&str, &str, &str)] = &[
    // The `generator` functions of the modules with a data type need
    // `std::gen`, which wave 1 of property testing ships (D-1821, D-1847).
    (
        "multimap",
        "generator builds multimaps from drawn pairs",
        "M4",
    ),
    (
        "ordered_map",
        "generator builds ordered maps from drawn pairs",
        "M4",
    ),
    (
        "ordered_multimap",
        "generator builds ordered multimaps from drawn pairs",
        "M4",
    ),
    (
        "sorted_map",
        "generator builds sorted maps from drawn pairs",
        "M4",
    ),
    (
        "sorted_multimap",
        "generator builds sorted multimaps from drawn pairs",
        "M4",
    ),
    (
        "ordered_set",
        "generator builds ordered sets from drawn items",
        "M4",
    ),
    (
        "sorted_set",
        "generator builds sorted sets from drawn items",
        "M4",
    ),
    ("heap", "generator builds heaps from drawn items", "M4"),
    ("duration", "generator gives spans", "M4"),
    (
        "time",
        "generator gives points that show and parse back",
        "M4",
    ),
    (
        "time::instant",
        "generator gives readings at or after the origin",
        "M4",
    ),
    (
        "json",
        "generator gives values that print and parse back",
        "M4",
    ),
    (
        "log",
        "generator gives levels that show and parse back",
        "M4",
    ),
    ("url", "generator gives absolute http and https URLs", "M4"),
    (
        "filepath",
        "generator gives paths that normalize once",
        "M4",
    ),
    ("http", "method_generator gives methods", "M4"),
    (
        "http",
        "request_generator gives requests whose path starts with a slash",
        "M4",
    ),
    (
        "http",
        "response_generator gives statuses from 100 to 599",
        "M4",
    ),
];

include!(concat!(env!("OUT_DIR"), "/std_hashes.rs"));

/// The source hashes of the std module at `path` (under `std`), computed
/// from its file when `cheby` was built (D-963,
/// D-1130); `None` for a path with no file.
#[must_use]
pub fn source_hashes(path: &str) -> Option<crate::SourceHashes> {
    let at = STD_SOURCE_HASHES
        .binary_search_by(|(p, _, _)| (*p).cmp(path))
        .ok()?;
    STD_SOURCE_HASHES
        .get(at)
        .map(|&(_, wide, narrow)| crate::SourceHashes {
            sip128: crate::cache::Hash128(wide),
            sip64: narrow,
        })
}

/// The shipped module at `path` (under `std`).
#[must_use]
pub fn find(path: &str) -> Option<&'static StdModule> {
    STD_MODULES.iter().find(|m| m.path == path)
}

/// The made-up planned module of this crate's unit tests (D-989): E0038
/// stays tested on a module that no page describes and no build of the
/// toolchain plans, whatever the real list holds. Only `cfg(test)` builds
/// of this crate see it, through [`is_planned`] and [`known`]; the
/// toolchain and every other crate's tests never do.
/// D-1296.
#[cfg(test)]
pub(crate) const PROBE_PLANNED_STD_MODULES: &[&str] = &["unshipped_probe"];

/// The planned modules [`is_planned`] and [`known`] read:
/// [`PLANNED_STD_MODULES`], and under `cfg(test)` the made-up
/// `PROBE_PLANNED_STD_MODULES`.
fn planned() -> impl Iterator<Item = &'static str> {
    #[cfg(test)]
    let probes = PROBE_PLANNED_STD_MODULES;
    #[cfg(not(test))]
    #[expect(
        clippy::cfg_not_test,
        reason = "the build without tests has no test hooks"
    )]
    let probes: &[&str] = &[];
    PLANNED_STD_MODULES.iter().chain(probes).copied()
}

/// Whether `path` (under `std`) is planned but not shipped.
#[must_use]
pub fn is_planned(path: &str) -> bool {
    planned().any(|planned| planned == path)
}

/// Every std module path the toolchain knows, shipped or planned.
#[must_use]
pub fn known() -> Vec<&'static str> {
    let mut all: Vec<&'static str> = STD_MODULES
        .iter()
        .map(|m| m.path)
        .chain(planned())
        .collect();
    all.sort_unstable();
    all
}

/// The public items of every shipped module, in the order of
/// [`STD_MODULES`], each module's in declaration order: the catalog of
/// [`cheby_resolve::StdCatalog::items`], for the help of E0042 that names a
/// std item in another module (D-1658). The sources are parsed once per
/// process, on the first call.
#[must_use]
pub fn item_names() -> &'static [cheby_resolve::StdItemName] {
    static NAMES: std::sync::OnceLock<Vec<cheby_resolve::StdItemName>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let parsed: Vec<(&str, cheby_syntax::Parse)> = STD_MODULES
            .iter()
            .map(|module| {
                let parse = cheby_syntax::parse(
                    cheby_diag::FileId::new(0),
                    std::sync::Arc::from(module.source),
                );
                (module.path, parse)
            })
            .collect();
        items_of(parsed.iter().map(|(path, parse)| (*path, parse.tree())))
    })
}

/// The public items of `modules`, given as `(path under std, tree)` in
/// module order, each module's in declaration order: the list of
/// [`item_names`], or of a std checkout's run, which builds it from the
/// checkout's own texts (D-1700). The language server builds a
/// checkout's list with it too, for E0042's fix (D-1694, D-1726).
pub fn items_of<'t>(
    modules: impl Iterator<Item = (&'t str, &'t cheby_syntax::SyntaxTree)>,
) -> Vec<cheby_resolve::StdItemName> {
    modules
        .flat_map(|(path, tree)| {
            cheby_resolve::public_names(tree)
                .into_iter()
                .map(move |(name, namespace)| cheby_resolve::StdItemName {
                    module: path.into(),
                    name: name.into_boxed_str(),
                    namespace,
                })
        })
        .collect()
}

/// The path a std file is shown with in diagnostics and panic locations:
/// `std/io.cheby`, `std/json/decode.cheby` (D-450).
#[must_use]
pub fn display_path(path: &str) -> String {
    format!("std/{}.cheby", path.replace("::", "/"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use cheby_diag::{SourceMap, render_all};

    use super::*;

    fn repo() -> &'static Path {
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
    }

    /// The module paths of the files under `dir` whose names end with
    /// `suffix`: `io`, `json::decode`.
    fn module_files(dir: &Path, prefix: &str, suffix: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                module_files(&path, &format!("{prefix}{name}::"), suffix, out);
            } else if let Some(stem) = name.strip_suffix(suffix) {
                out.push(format!("{prefix}{stem}"));
            }
        }
    }

    /// The catalog of D-1658 lists the public items of every module, in
    /// module order, and leaves out the others.
    #[test]
    fn item_names_list_public_items_in_module_order() {
        let names = item_names();
        let has = |module: &str, name: &str| {
            names.iter().any(|item| {
                &*item.module == module
                    && &*item.name == name
                    && item.namespace == cheby_iface::Namespace::Value
            })
        };
        assert!(has("io", "read_file"));
        assert!(has("list", "length"));
        assert!(!has("io", "length"));
        assert!(names.windows(2).all(|pair| match pair {
            [a, b] => a.module <= b.module,
            _ => true,
        }));
    }

    #[test]
    fn std_files_are_the_shipped_and_staged_modules() {
        let mut files = Vec::new();
        module_files(&repo().join("std"), "", ".cheby", &mut files);
        files.sort();
        let mut listed: Vec<&str> = STD_MODULES
            .iter()
            .chain(STAGED_STD_MODULES)
            .map(|m| m.path)
            .collect();
        listed.sort_unstable();
        assert_eq!(files, listed);
        for module in STD_MODULES.iter().chain(STAGED_STD_MODULES) {
            let text = std::fs::read_to_string(repo().join(display_path(module.path))).unwrap();
            assert_eq!(text, module.source, "{} is stale", module.path);
        }
    }

    /// Every std constant of `build.rs` is the hash of the text `cheby`
    /// embeds, both widths (D-963, D-538, D-1130), and
    /// every embedded module has one.
    #[test]
    fn front_source_hash_std_constants_match_embedded_text() {
        let paths: Vec<&str> = STD_SOURCE_HASHES.iter().map(|(p, _, _)| *p).collect();
        let mut listed: Vec<&str> = STD_MODULES
            .iter()
            .chain(STAGED_STD_MODULES)
            .map(|m| m.path)
            .collect();
        listed.sort_unstable();
        assert_eq!(paths, listed);
        for module in STD_MODULES.iter().chain(STAGED_STD_MODULES) {
            let hashes = source_hashes(module.path).unwrap();
            assert_eq!(
                hashes,
                crate::SourceHashes::of(module.source.as_bytes()),
                "{}",
                module.path
            );
            assert_eq!(
                hashes.sip64,
                cheby_runtime::consteval::source_hash(module.source.as_bytes())
            );
            assert_eq!(
                hashes.sip128,
                crate::cache::Hash128::of(module.source.as_bytes())
            );
        }
        assert_eq!(source_hashes("no_such_module"), None);
    }

    #[test]
    fn module_lists_are_sorted() {
        for list in [STD_MODULES, STAGED_STD_MODULES] {
            let paths: Vec<&str> = list.iter().map(|m| m.path).collect();
            let mut sorted = paths.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(paths, sorted);
        }
    }

    #[test]
    fn staged_modules_are_planned_and_not_shipped() {
        for module in STAGED_STD_MODULES {
            assert!(is_planned(module.path), "{} is not planned", module.path);
            assert!(find(module.path).is_none(), "{} is shipped", module.path);
        }
    }

    /// Phase A, exactly as a build runs it on a std module: lexing,
    /// parsing and syntax validation, with no diagnostics at all.
    #[test]
    fn staged_modules_pass_phase_a() {
        let mut failures = String::new();
        for module in STAGED_STD_MODULES {
            let mut sources = SourceMap::new();
            let mut diagnostics = Vec::new();
            let path = display_path(module.path);
            let parsed = crate::parse_file(
                &mut sources,
                &path,
                module.source.as_bytes().to_vec(),
                &mut diagnostics,
            )
            .unwrap();
            assert!(parsed.syntax.is_some());
            if !diagnostics.is_empty() || parsed.has_syntax_errors {
                failures.push_str(&render_all(&diagnostics, &sources));
            }
        }
        assert!(failures.is_empty(), "{failures}");
    }

    #[test]
    fn planned_modules_are_not_shipped_and_cover_the_spec() {
        let mut sorted = PLANNED_STD_MODULES.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, PLANNED_STD_MODULES);
        for module in STD_MODULES {
            assert!(!is_planned(module.path), "{} is shipped", module.path);
        }
        for entry in std::fs::read_dir(repo().join("docs/stdlib")).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".md") else {
                continue;
            };
            if stem != "README" {
                assert!(
                    is_planned(stem) || find(stem).is_some(),
                    "docs/stdlib/{name} has no catalog entry"
                );
            }
        }
        assert!(find("json::decode").is_some());
        assert!(find("json::tree").is_some());
    }

    /// Every M1 module ships: tier 1 except `multimap`, `sorted_*` and
    /// `ordered_*` (D-451), every home module of a builtin type among them
    /// (D-447).
    #[test]
    fn m1_modules_ship() {
        for path in [
            "bool",
            "bytes",
            "env",
            "f32",
            "float",
            "i8",
            "i16",
            "i32",
            "i64",
            "int",
            "io",
            "json",
            "json::decode",
            "json::tree",
            "list",
            "map",
            "nil",
            "ops",
            "option",
            "order",
            "result",
            "set",
            "string",
            "u8",
            "u16",
            "u32",
            "u64",
        ] {
            assert!(find(path).is_some(), "std::{path} is not shipped");
        }
        for (_, home) in cheby_iface::builtin::HOMES {
            assert!(find(home).is_some(), "std::{home} is not shipped");
        }
        assert_eq!(STAGED_STD_MODULES, &[]);
    }

    /// M2 ships tier 2's concurrency modules: `std::fiber` and
    /// `std::channel`, `std::duration` with them, because `fiber::timeout`
    /// takes a `Duration` (D-645, D-646), and with timers and selectors
    /// `std::selector`, `std::random` and `std::runtime` (D-653, D-657,
    /// D-673). The rest of tier 2 stays planned. M3 ships `std::time` and
    /// its submodule `std::time::instant` (D-985, D-1057), `std::net`
    /// (D-998), `std::file` (D-996), and `std::http`'s client with
    /// `std::url` (D-1003, D-1069), so they are no longer planned;
    /// `m3_tier3_modules_ship` checks tier 3 whole.
    #[test]
    fn m2_tier2_modules_ship() {
        // The modules of timers and selectors first, then the first slice's.
        for path in [
            "random", "runtime", "selector", "channel", "duration", "fiber",
        ] {
            assert!(find(path).is_some(), "std::{path} is not shipped");
            assert!(!is_planned(path), "std::{path} is still planned");
        }
        // D-996, D-992, D-1066: `std::file` ships in M3, with its file in
        // `std/`, so importing it is no longer E0038 (D-480).
        assert!(
            repo().join(display_path("file")).exists(),
            "std/file.cheby is missing"
        );
        assert!(find("file").is_some(), "std::file is not shipped");
        assert!(!is_planned("file"), "std::file is still planned");
        // D-1003, D-1069: `std::http`'s client and `std::url` ship in M3.
        for path in ["http", "url"] {
            assert!(find(path).is_some(), "std::{path} is not shipped");
            assert!(!is_planned(path), "std::{path} is still planned");
        }
        // D-998, D-985: `std::net` ships in M3.
        assert!(find("net").is_some(), "std::net is not shipped");
        assert!(!is_planned("net"), "std::net is still planned");
        // D-1057, D-985: `std::time` and `std::time::instant` ship in M3.
        for path in ["time", "time::instant"] {
            assert!(find(path).is_some(), "std::{path} is not shipped");
            assert!(!is_planned(path), "std::{path} is still planned");
        }
    }

    /// M3 ships tier 3 whole (D-985, D-989): `std::time` and
    /// `std::time::instant`, `std::net`, `std::file`, `std::http`,
    /// `std::url`, `std::base64` and `std::hex` (D-1054), and
    /// `std::process` (D-1022), each with its file in `std/`. No tier-3
    /// module stays planned. Tier 4's `std::context` ships with M4's native
    /// work (D-1049, D-1563), and `std::log` ships on native before M4's JS
    /// runtime, so the planned list is empty (D-1614, D-1633).
    #[test]
    fn m3_tier3_modules_ship() {
        for path in [
            "time",
            "time::instant",
            "net",
            "file",
            "http",
            "url",
            "base64",
            "hex",
            "process",
        ] {
            assert!(
                repo().join(display_path(path)).exists(),
                "{} is missing",
                display_path(path)
            );
            assert!(find(path).is_some(), "std::{path} is not shipped");
            assert!(!is_planned(path), "std::{path} is still planned");
        }
        assert!(
            repo().join(display_path("context")).exists(),
            "{} is missing",
            display_path("context")
        );
        assert!(find("context").is_some(), "std::context is not shipped");
        assert!(!is_planned("context"), "std::context is still planned");
        assert!(
            repo().join(display_path("log")).exists(),
            "{} is missing",
            display_path("log")
        );
        assert!(find("log").is_some(), "std::log is not shipped");
        assert!(!is_planned("log"), "std::log is still planned");
        // D-1846 plans the two modules of property testing.
        assert_eq!(PLANNED_STD_MODULES, ["gen", "property"]);
    }

    /// M2 ships tier 1's seven collections, written in Cheby (D-664,
    /// D-336). Each has its file in `std/`, is shipped and is no longer
    /// planned, so importing it is no longer E0038 (D-480).
    #[test]
    fn m2_collections_ship() {
        for path in [
            "multimap",
            "ordered_map",
            "ordered_multimap",
            "ordered_set",
            "sorted_map",
            "sorted_multimap",
            "sorted_set",
        ] {
            assert!(
                repo().join(display_path(path)).exists(),
                "std/{path}.cheby is missing"
            );
            assert!(find(path).is_some(), "std::{path} is not shipped");
            assert!(!is_planned(path), "std::{path} is still planned");
        }
    }

    /// The `test "name"` lines of a source or a stdlib-spec page.
    fn test_names(text: &str) -> Vec<&str> {
        text.lines()
            .filter_map(|line| line.strip_prefix("test \"")?.split_once("\" {"))
            .map(|(name, _)| name)
            .collect()
    }

    /// The std modules a source imports, by their `import std::…` lines:
    /// `import std::ops::{Compare}` imports `ops`, `import std::json::tree`
    /// imports `json::tree`.
    fn std_imports(source: &str) -> Vec<&str> {
        source
            .lines()
            .filter_map(|line| line.strip_prefix("import std::"))
            .map(|rest| {
                let rest = rest.split_once(" as ").map_or(rest, |(path, _)| path);
                let rest = rest.split_once("::{").map_or(rest, |(path, _)| path);
                rest.trim()
            })
            .collect()
    }

    /// Whether a test of `module`'s page, named `wanted` in `std/`, is in
    /// `module` itself or in a module that imports it (D-479, D-630). A
    /// test of the same name in an unrelated module does not count: the
    /// seven collections' pages share many names with `std::map` and
    /// `std::set`.
    fn spec_test_present(modules: &[StdModule], module: &str, wanted: &str) -> bool {
        modules.iter().any(|m| {
            (m.path == module || std_imports(m.source).contains(&module))
                && test_names(m.source).contains(&wanted)
        })
    }

    #[test]
    fn std_imports_name_modules() {
        let source = "//! x\n\nimport std::json::tree\nimport std::list\n\
                      import std::ops::{Add, Compare}\n\nfn f() {}\n";
        assert_eq!(std_imports(source), ["json::tree", "list", "ops"]);
    }

    /// The guard is per module: a page test counts only in its own module
    /// or in one that imports it.
    #[test]
    fn spec_tests_count_only_in_their_module_or_an_importer() {
        let modules = [
            StdModule {
                path: "a",
                source: "test \"new is empty\" {\n}\n",
            },
            StdModule {
                path: "b",
                source: "import std::c\n\ntest \"moved\" {\n}\n",
            },
            StdModule {
                path: "c",
                source: "test \"own\" {\n}\n",
            },
        ];
        assert!(spec_test_present(&modules, "a", "new is empty"));
        assert!(!spec_test_present(&modules, "c", "new is empty"));
        assert!(spec_test_present(&modules, "c", "own"));
        assert!(spec_test_present(&modules, "c", "moved"));
        assert!(!spec_test_present(&modules, "a", "moved"));
    }

    /// A milestone `M0` to `M6` as its number.
    fn milestone_number(text: &str) -> Result<u8, String> {
        let text = text.trim();
        match text.as_bytes() {
            [b'M', digit @ b'0'..=b'6'] => Ok(digit.saturating_sub(b'0')),
            _ => Err(format!("unknown milestone `{text}`, expected M0 to M6")),
        }
    }

    /// The milestone in effect: `CHEBY_MILESTONE` when it is set and not
    /// empty, `tests/milestone` otherwise, as the harnesses read it (D-544,
    /// D-567, `cheby_test_support::milestone::in_effect`).
    fn milestone_in_effect() -> u8 {
        if let Some(value) = std::env::var_os("CHEBY_MILESTONE") {
            let value = value.into_string().unwrap();
            if !value.trim().is_empty() {
                return milestone_number(&value)
                    .map_err(|e| format!("CHEBY_MILESTONE: {e}"))
                    .unwrap();
            }
        }
        let file = std::fs::read_to_string(repo().join("tests/milestone")).unwrap();
        milestone_number(&file).unwrap()
    }

    /// One test of a shipped module's page in `docs/stdlib/`.
    struct SpecTest<'a> {
        module: &'a str,
        name: &'a str,
        /// Whether the page's module, or a std module that imports it, has
        /// the test under its name in `std/`.
        present: bool,
    }

    /// What is wrong with the spec tests and the pending list `pending`
    /// while milestone `in_effect` is in progress (D-728). A test missing
    /// from `std/` is wrong unless an entry lists it for `in_effect` or a
    /// later milestone. An entry is wrong if its milestone has ended, if
    /// its test is in `std/`, if it names no spec test of a shipped
    /// module, or if it repeats an earlier entry.
    ///
    /// An entry for a milestone after the one in effect accepts the test
    /// as absent, as D-288 expects a later milestone's test to fail
    /// (D-741).
    fn spec_test_problems(
        tests: &[SpecTest<'_>],
        pending: &[(&str, &str, &str)],
        in_effect: u8,
    ) -> Vec<String> {
        let mut problems = Vec::new();
        for (k, &(module, name, milestone)) in pending.iter().enumerate() {
            let shown = format!("PENDING_SPEC_TESTS entry std::{module} \"{name}\" ({milestone})");
            if pending
                .iter()
                .take(k)
                .any(|&(m, n, _)| m == module && n == name)
            {
                problems.push(format!("{shown} is listed twice"));
            }
            let milestone = match milestone_number(milestone) {
                Ok(n) => n,
                Err(e) => {
                    problems.push(format!("{shown}: {e}"));
                    continue;
                }
            };
            match tests.iter().find(|t| t.module == module && t.name == name) {
                None => problems.push(format!(
                    "{shown} names no test of a shipped module's page in docs/stdlib"
                )),
                Some(test) if test.present => problems.push(format!(
                    "{shown} is in std/; remove it from PENDING_SPEC_TESTS"
                )),
                Some(_) if milestone < in_effect => problems.push(format!(
                    "{shown} is still missing from std/, and M{milestone} has ended \
                     (M{in_effect} is in effect)"
                )),
                Some(_) => {}
            }
        }
        for test in tests {
            let listed = pending
                .iter()
                .any(|&(m, n, _)| m == test.module && n == test.name);
            if !test.present && !listed {
                problems.push(format!(
                    "std::{} \"{}\" is missing from std/",
                    test.module, test.name
                ));
            }
        }
        problems
    }

    /// Every test of the stdlib spec for a shipped module is in `std/`
    /// (H3, D-479), unless [`PENDING_SPEC_TESTS`] lists it for the
    /// milestone in effect (D-728). The check is per module: a page's test
    /// counts only in the page's module, or in a module that imports it,
    /// where a test that needs that module lives (D-145, D-630). Two of
    /// those are renamed there, because `std::list` holds both and test
    /// names are unique in a module.
    #[test]
    fn stdlib_spec_tests_are_in_std() {
        const RENAMED: &[(&str, &str, &str)] = &[
            (
                "float",
                "add is plus as a function",
                "float add is plus as a function",
            ),
            (
                "int",
                "add is plus as a function",
                "int add is plus as a function",
            ),
        ];
        let mut spec_pages = Vec::new();
        module_files(&repo().join("docs/stdlib"), "", ".md", &mut spec_pages);
        spec_pages.sort();
        let pages: Vec<(String, String)> = spec_pages
            .into_iter()
            .filter(|module| find(module).is_some())
            .map(|module| {
                let page = std::fs::read_to_string(
                    repo().join(format!("docs/stdlib/{}.md", module.replace("::", "/"))),
                )
                .unwrap();
                (module, page)
            })
            .collect();
        let mut tests = Vec::new();
        for (module, page) in &pages {
            for name in test_names(page) {
                let wanted = RENAMED
                    .iter()
                    .find(|(m, n, _)| *m == module.as_str() && *n == name)
                    .map_or(name, |(_, _, renamed)| *renamed);
                let present = spec_test_present(STD_MODULES, module, wanted);
                tests.push(SpecTest {
                    module,
                    name,
                    present,
                });
            }
        }
        let problems = spec_test_problems(&tests, PENDING_SPEC_TESTS, milestone_in_effect());
        assert!(problems.is_empty(), "{problems:#?}");
        assert!(tests.len() > 300, "{} spec tests", tests.len());
    }

    /// The rules of D-728, on a synthetic list.
    #[test]
    fn pending_spec_tests_follow_the_milestone() {
        let tests = [
            SpecTest {
                module: "fiber",
                name: "spawn runs",
                present: true,
            },
            SpecTest {
                module: "fiber",
                name: "timeout cancels",
                present: false,
            },
        ];
        // Not listed and absent: missing.
        assert_eq!(
            spec_test_problems(&tests, &[], 2),
            ["std::fiber \"timeout cancels\" is missing from std/"]
        );
        // Listed and absent while its milestone is in effect: accepted.
        let listed = [("fiber", "timeout cancels", "M2")];
        let none: Vec<String> = Vec::new();
        assert_eq!(spec_test_problems(&tests, &listed, 2), none);
        // ... and while it has not started.
        assert_eq!(spec_test_problems(&tests, &listed, 1), none);
        // Past its milestone, as with CHEBY_MILESTONE=M3: the entry fails.
        let past = spec_test_problems(&tests, &listed, 3);
        assert_eq!(past.len(), 1, "{past:?}");
        assert!(past[0].contains("M2 has ended"), "{past:?}");
        // A listed test that is in std/ fails at any milestone.
        let present = [("fiber", "spawn runs", "M2")];
        for in_effect in [1, 2, 3] {
            let problems = spec_test_problems(&tests, &[listed[0], present[0]], in_effect);
            assert!(
                problems.iter().any(|p| p.contains("is in std/")),
                "{problems:?}"
            );
        }
        // Stale, malformed and repeated entries fail.
        let unknown = spec_test_problems(&tests, &[listed[0], ("fiber", "no such", "M2")], 2);
        assert_eq!(unknown.len(), 1, "{unknown:?}");
        assert!(unknown[0].contains("names no test"), "{unknown:?}");
        let malformed = spec_test_problems(&tests, &[("fiber", "timeout cancels", "M9")], 2);
        assert!(
            malformed
                .iter()
                .any(|p| p.contains("unknown milestone `M9`")),
            "{malformed:?}"
        );
        let twice = spec_test_problems(&tests, &[listed[0], listed[0]], 2);
        assert_eq!(twice.len(), 1, "{twice:?}");
        assert!(twice[0].contains("listed twice"), "{twice:?}");
    }

    #[test]
    fn milestone_numbers() {
        assert_eq!(milestone_number("M2\n"), Ok(2));
        assert_eq!(milestone_number(" M0 "), Ok(0));
        assert_eq!(milestone_number("M6"), Ok(6));
        for bad in ["M7", "M", "2", "m2", "M02", "M2x", ""] {
            assert!(milestone_number(bad).is_err(), "{bad}");
        }
        assert!(milestone_in_effect() <= 6);
    }

    /// The list is in the guard's format: every milestone parses.
    #[test]
    fn pending_spec_tests_name_milestones() {
        for (module, name, milestone) in PENDING_SPEC_TESTS {
            assert!(
                milestone_number(milestone).is_ok(),
                "std::{module} \"{name}\": {milestone}"
            );
        }
    }

    #[test]
    fn display_paths() {
        assert_eq!(display_path("io"), "std/io.cheby");
        assert_eq!(display_path("json::decode"), "std/json/decode.cheby");
    }
}
