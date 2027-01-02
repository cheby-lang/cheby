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
        path: "gen",
        source: include_str!("../../../std/gen.cheby"),
    },
    // The area modules of std's generators (D-2016).
    StdModule {
        path: "gen::clock",
        source: include_str!("../../../std/gen/clock.cheby"),
    },
    StdModule {
        path: "gen::collections",
        source: include_str!("../../../std/gen/collections.cheby"),
    },
    StdModule {
        path: "gen::system",
        source: include_str!("../../../std/gen/system.cheby"),
    },
    StdModule {
        path: "gen::text",
        source: include_str!("../../../std/gen/text.cheby"),
    },
    StdModule {
        path: "gen::web",
        source: include_str!("../../../std/gen/web.cheby"),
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
    // The internal modules that `json` and `json::decode` both import; their
    // items are package-visible only (D-361, D-483, D-2906).
    StdModule {
        path: "json::scan",
        source: include_str!("../../../std/json/scan.cheby"),
    },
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
        path: "property",
        source: include_str!("../../../std/property.cheby"),
    },
    StdModule {
        path: "random",
        source: include_str!("../../../std/random.cheby"),
    },
    StdModule {
        path: "regex",
        source: include_str!("../../../std/regex.cheby"),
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
        path: "seq",
        source: include_str!("../../../std/seq.cheby"),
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
/// JS runtime (D-1049, D-1563, D-1614). D-1846 planned two modules again,
/// `std::gen` and `std::property`, whose pages were written before the
/// first wave of property testing ships them (D-1847). Wave 1 ships both,
/// so the list is empty again (D-1633, D-1988). This crate's unit tests also
/// keep E0038 tested on the made-up module of `PROBE_PLANNED_STD_MODULES`
/// (D-1296, D-1633).
pub const PLANNED_STD_MODULES: &[&str] = &[];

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
/// D-1099, D-1102), and so have those of std's generators, which shipped
/// in `std::gen` and its area modules in wave 1 of property testing
/// (D-1847, D-2016), and so have the page's tests of the controlled cases
/// of wave 2 (D-2061), and so has the machines' test of wave 3 (D-1844,
/// D-1845), and so has the network's test of wave 4, in `std::gen::web`
/// (D-2227). An entry's comment names what its test needs and the package
/// that brings it.
pub const PENDING_SPEC_TESTS: &[(&str, &str, &str)] = &[];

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
            "json::scan",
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
    // @decisions: D-645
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
    // @decisions: D-1633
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
        // D-1846 plans the two modules of property testing, and wave 1
        // ships both, so no module is planned again (D-1633, D-1847,
        // D-1988).
        for path in ["gen", "property"] {
            assert!(find(path).is_some(), "std::{path} is not shipped");
            assert!(!is_planned(path), "std::{path} is still planned");
        }
        assert!(PLANNED_STD_MODULES.is_empty(), "{PLANNED_STD_MODULES:?}");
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

    /// The modules that `path` reaches through its imports, itself left out
    /// unless a cycle comes back to it, sorted.
    fn std_closure(path: &str) -> Vec<&'static str> {
        let mut seen: Vec<&'static str> = Vec::new();
        let mut queue = vec![find(path).unwrap_or_else(|| panic!("std::{path} is not shipped"))];
        while let Some(module) = queue.pop() {
            for import in std_imports(module.source) {
                let reached =
                    find(import).unwrap_or_else(|| panic!("std::{import} is not shipped"));
                if !seen.contains(&reached.path) {
                    seen.push(reached.path);
                    queue.push(reached);
                }
            }
        }
        seen.sort_unstable();
        seen
    }

    /// `std::gen` imports exactly the modules of D-1823, and through them
    /// only `std::bigint`, which `std::int` imports (D-2106), `std::ops` and
    /// `std::order`, whose `reverse` the law of `Compare` names (D-3040),
    /// besides. Nothing it reaches imports `std::fiber`, `std::channel`, `std::context` or
    /// `std::duration`, nor `std::gen`, an area module or `std::property`,
    /// so a program that imports it loads no more (D-1823, D-2018). And
    /// `std::random` imports neither `std::fiber` nor `std::channel`
    /// (D-1823, D-1988).
    // @decisions: D-1988
    #[test]
    fn gen_imports_are_pinned() {
        let pinned = [
            "bytes", "f32", "float", "i16", "i32", "i64", "i8", "int", "list", "map", "random",
            "set", "string", "u16", "u32", "u64", "u8",
        ];
        let module = find("gen").expect("std::gen is not shipped");
        let mut direct = std_imports(module.source);
        direct.sort_unstable();
        assert_eq!(direct, pinned);
        let closure = std_closure("gen");
        let mut expected: Vec<&str> = pinned
            .iter()
            .chain(&["bigint", "ops", "order"])
            .copied()
            .collect();
        expected.sort_unstable();
        assert_eq!(closure, expected);
        for banned in ["fiber", "channel", "context", "duration", "gen", "property"] {
            assert!(!closure.contains(&banned), "std::gen reaches std::{banned}");
        }
        for path in &closure {
            assert!(
                !returns_generator(find(path).unwrap().source),
                "std::gen reaches std::{path}, which ships a generator"
            );
        }
        let random = std_imports(find("random").unwrap().source);
        assert!(!random.contains(&"fiber"), "std::random imports std::fiber");
        assert!(
            !random.contains(&"channel"),
            "std::random imports std::channel"
        );
    }

    /// The area modules of std's generators (D-2016).
    const GEN_AREAS: [&str; 5] = [
        "gen::clock",
        "gen::collections",
        "gen::system",
        "gen::text",
        "gen::web",
    ];

    /// The area modules that may import `std::property`, for the
    /// properties of their types (D-2017, D-2023, D-2034).
    const PROPERTY_AREAS: [&str; 4] = ["gen::clock", "gen::collections", "gen::text", "gen::web"];

    /// Each area module imports `std::gen` and only the modules its
    /// generators and their tests need (D-2016, D-2018). `std::gen::web`'s
    /// tests check that `std::gen::text`'s URLs are URLs that
    /// `http::send` accepts, so it imports that area too. None imports
    /// `std::property` except an area module, for its tests, and of them
    /// only those that D-2017, D-2023 and D-2034 give properties:
    /// `std::gen::clock`, `std::gen::collections`, `std::gen::text` and
    /// `std::gen::web`. `std::gen::web` reached `std::property` through
    /// `std::gen::text` already, so its own import loads no module more
    /// (D-2023). `std::gen::clock` imports `std::property`,
    /// `std::selector`, `std::channel` and `std::fiber` for the page
    /// test that sleeps inside a case and the properties of `std::time`
    /// and `std::selector` (D-2034). `std::gen::web` imports `std::io`
    /// and `std::net` for the network's tests inside a case, which
    /// `std::http` imports already, and `std::channel`, `std::fiber` and
    /// `std::map` for its properties of the network, which `std::property`
    /// imports already, so the front end checks no module more for a program
    /// that imports it (D-1848, D-1984, D-2227, D-2237); this test pins the
    /// five imports, and `gen_web_closure_is_pinned`
    /// checks that. What such a program loads follows what the items outside
    /// the tests mention, not the imports (D-1177), and
    /// `gen_areas_mention_property_only_in_tests` checks that.
    #[test]
    fn gen_area_imports_are_pinned() {
        let pinned: [(&str, &[&str]); 5] = [
            (
                "gen::clock",
                &[
                    "channel",
                    "duration",
                    "fiber",
                    "gen",
                    "int",
                    "list",
                    "property",
                    "selector",
                    "time",
                    "time::instant",
                ],
            ),
            (
                "gen::collections",
                &[
                    "gen",
                    "heap",
                    "list",
                    "multimap",
                    "ops",
                    "ordered_map",
                    "ordered_multimap",
                    "ordered_set",
                    "property",
                    "sorted_map",
                    "sorted_multimap",
                    "sorted_set",
                ],
            ),
            (
                "gen::system",
                &["bytes", "gen", "list", "log", "process", "string"],
            ),
            (
                "gen::text",
                &[
                    "filepath", "gen", "int", "json", "list", "property", "set", "string", "url",
                ],
            ),
            (
                "gen::web",
                &[
                    "bytes",
                    "channel",
                    "fiber",
                    "gen",
                    "gen::text",
                    "http",
                    "io",
                    "list",
                    "map",
                    "net",
                    "property",
                    "string",
                    "url",
                ],
            ),
        ];
        assert_eq!(pinned.map(|(path, _)| path), GEN_AREAS);
        for (path, imports) in pinned {
            let module = find(path).unwrap_or_else(|| panic!("std::{path} is not shipped"));
            let mut direct = std_imports(module.source);
            direct.sort_unstable();
            assert_eq!(direct, imports, "std::{path}");
            if direct.contains(&"property") {
                assert!(
                    PROPERTY_AREAS.contains(&path),
                    "std::{path} imports std::property"
                );
            }
            let closure = std_closure(path);
            assert!(!closure.contains(&path), "std::{path} reaches itself");
        }
    }

    /// The import closure of `std::gen::web` is pinned exactly, as it was
    /// when the network's tests first came into the module: the imports of
    /// its properties of the network add no module to it, so the front end
    /// checks no module more for a program that imports `std::gen::web`
    /// (D-1848, D-1984, D-2227). It says nothing of what such a program
    /// loads, which `gen_areas_mention_property_only_in_tests` pins. A new
    /// import of a module in this closure, such as `std::http`, changes the
    /// list, so it is a choice and not an accident.
    #[test]
    fn gen_web_closure_is_pinned() {
        let pinned = [
            "base64",
            "bigint",
            "bytes",
            "channel",
            "context",
            "duration",
            "f32",
            "fiber",
            "file",
            "filepath",
            "float",
            "gen",
            "gen::text",
            "hex",
            "http",
            "i16",
            "i32",
            "i64",
            "i8",
            "int",
            "io",
            "json",
            "json::decode",
            "json::scan",
            "json::tree",
            "list",
            "map",
            "net",
            "ops",
            "option",
            "order",
            "property",
            "random",
            "result",
            "set",
            "string",
            "time",
            "time::instant",
            "u16",
            "u32",
            "u64",
            "u8",
            "url",
        ];
        assert_eq!(
            std_closure("gen::web"),
            pinned,
            "the modules that std::gen::web reaches through its imports"
        );
    }

    /// The modules that the items of the area modules outside their tests
    /// mention: a program that loads an area module loads every module that
    /// those items mention, and so on (D-1177), whatever the module imports.
    /// So none of them mentions `std::property`, which only their tests use,
    /// and a program that uses std's generators without `std::property` does
    /// not load it (D-1984, D-2017, D-2018, D-2237). What `std::gen::web`'s
    /// items mention is pinned exactly: the helpers of its properties of the
    /// network mention only modules that its generators load already
    /// (D-1848, D-2227, D-2237).
    #[test]
    fn gen_areas_mention_property_only_in_tests() {
        let mut sources = SourceMap::new();
        let mut diagnostics = Vec::new();
        let package = crate::test::std_test_package(&mut sources, &mut diagnostics).unwrap();
        let front = crate::frontend::run(
            package,
            crate::frontend::Mode::StdTests,
            &mut sources,
            &mut diagnostics,
        )
        .unwrap();
        let summaries = crate::load_set::Summaries::new(&front).unwrap();
        let path_of = |module: cheby_iface::ModuleId| {
            let path = front.modules.get(module).unwrap().path.to_string();
            path.strip_prefix("std::")
                .map_or_else(|| path.clone(), str::to_owned)
        };
        let mut seen = Vec::new();
        for &module in &front.order {
            if front.modules.get(module).unwrap().package != cheby_iface::PackageId::STD {
                continue;
            }
            let path = path_of(module);
            if !GEN_AREAS.contains(&path.as_str()) {
                continue;
            }
            let mut mentioned: Vec<String> = summaries
                .mentioned_modules(module)
                .unwrap()
                .into_iter()
                .filter(|&m| m != cheby_iface::ModuleId::BUILTIN && m != module)
                .map(path_of)
                .collect();
            mentioned.sort_unstable();
            assert!(
                !mentioned.iter().any(|m| m == "property"),
                "an item of std::{path} outside its tests mentions std::property"
            );
            if path == "gen::web" {
                let pinned = [
                    "bytes", "channel", "fiber", "gen", "http", "int", "io", "list", "map", "net",
                    "string", "url",
                ];
                assert_eq!(
                    mentioned, pinned,
                    "the modules that the items of std::gen::web outside its tests mention"
                );
            }
            seen.push(path);
        }
        seen.sort_unstable();
        assert_eq!(seen, GEN_AREAS);
    }

    /// The closure of `std::property` is pinned exactly: it holds
    /// `std::gen`, no area module of std's generators, and not itself. A
    /// new import of `std/property.cheby`, such as one for a property of
    /// `std::json`, changes this list, so it is a choice and not an accident
    /// (D-145, D-1988, D-2017, D-2018). `std::bigint` is in it because
    /// `std::int` imports it (D-2106).
    #[test]
    fn property_imports_are_pinned() {
        let closure = std_closure("property");
        let pinned = [
            "base64", "bigint", "bytes", "channel", "context", "duration", "f32", "fiber", "float",
            "gen", "hex", "i16", "i32", "i64", "i8", "int", "io", "list", "map", "ops", "option",
            "order", "random", "result", "set", "string", "u16", "u32", "u64", "u8",
        ];
        assert_eq!(closure, pinned);
        assert!(!closure.contains(&"property"), "{closure:?}");
        for area in GEN_AREAS {
            assert!(
                !closure.contains(&area),
                "std::property reaches std::{area}"
            );
        }
    }

    /// No std module imports `std::gen` except `std::property` and the area
    /// modules, none imports an area module except another area module,
    /// none imports `std::property` except an area module for its tests,
    /// and no module but `std::gen` and the area modules has a function
    /// that returns a `gen::Generator`. So a program that imports none of
    /// them itself loads none of them, whichever std modules it uses
    /// (D-1177, D-2016, D-2017, D-2018, D-2034).
    #[test]
    fn std_modules_import_neither_gen_nor_property() {
        for module in STD_MODULES {
            let imports = std_imports(module.source);
            let area = GEN_AREAS.contains(&module.path);
            if module.path != "property" && !area {
                assert!(
                    !imports.contains(&"gen"),
                    "std::{} imports std::gen",
                    module.path
                );
            }
            if !area {
                for imported in &imports {
                    assert!(
                        !GEN_AREAS.contains(imported),
                        "std::{} imports std::{imported}",
                        module.path
                    );
                }
                assert!(
                    !imports.contains(&"property"),
                    "std::{} imports std::property",
                    module.path
                );
            }
            if module.path != "gen" && !area {
                assert!(
                    !returns_generator(module.source),
                    "std::{} ships a generator",
                    module.path
                );
            }
        }
    }

    /// Whether `source` declares a function that returns a `gen::Generator`:
    /// a line with `-> gen::Generator` that starts a function, or that ends
    /// the parameters of one written over several lines. A field or a
    /// parameter whose type is such a function does not count, so
    /// `property::Machine`'s `command` field is no generator (D-2015).
    fn returns_generator(source: &str) -> bool {
        source.lines().any(|line| {
            let line = line.trim_start();
            line.contains("-> gen::Generator")
                && ["fn ", "pub fn ", "priv fn ", ")"]
                    .iter()
                    .any(|start| line.starts_with(start))
        })
    }

    #[test]
    fn returns_generator_finds_functions_only() {
        assert!(returns_generator(
            "pub fn generator() -> gen::Generator<Int> {\n}\n"
        ));
        assert!(returns_generator(
            "pub fn pairs<K>(\n  key: gen::Generator<K>,\n) -> gen::Generator<K> {\n}\n"
        ));
        assert!(!returns_generator(
            "pub type Machine<M, C> {\n  command: fn(M) -> gen::Generator<C>,\n}\n"
        ));
        assert!(!returns_generator(
            "pub fn run(\n  step: fn(Int) -> gen::Generator<Int>,\n) -> Nil {\n}\n"
        ));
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

    /// A milestone `M0` to `M7` as its number.
    fn milestone_number(text: &str) -> Result<u8, String> {
        let text = text.trim();
        match text.as_bytes() {
            [b'M', digit @ b'0'..=b'7'] => Ok(digit.saturating_sub(b'0')),
            _ => Err(format!("unknown milestone `{text}`, expected M0 to M7")),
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

    /// A `test` block of a page of the stdlib spec.
    struct PageTest<'a> {
        /// The names in backticks of the heading it stands under.
        heading: Vec<String>,
        name: &'a str,
        /// The lines of its body, without the block's indentation.
        body: Vec<&'a str>,
    }

    /// The `test` blocks of a page.
    fn page_tests(page: &str) -> Vec<PageTest<'_>> {
        let mut out = Vec::new();
        let mut heading: Vec<String> = Vec::new();
        let mut in_code = false;
        let mut lines = page.lines();
        while let Some(line) = lines.next() {
            if line.starts_with("```") {
                in_code = !in_code;
            } else if !in_code && line.starts_with('#') {
                heading = line
                    .split('`')
                    .skip(1)
                    .step_by(2)
                    .map(str::to_owned)
                    .collect();
            } else if in_code && let [name] = test_names(line).as_slice() {
                out.push(PageTest {
                    heading: heading.clone(),
                    name,
                    body: lines
                        .by_ref()
                        .take_while(|line| *line != "}")
                        .map(|line| line.strip_prefix("  ").unwrap_or(line))
                        .collect(),
                });
            }
        }
        out
    }

    /// The names of a module's `pub` items.
    fn public_names(source: &str) -> Vec<String> {
        use cheby_syntax::ast::{AstNode as _, AstToken as _, Visibility};
        let parse = cheby_syntax::parse(cheby_diag::FileId::new(0), source.into());
        let file = cheby_syntax::ast::SourceFile::cast(parse.tree().root()).unwrap();
        file.items()
            .filter(|item| item.visibility().is_some_and(Visibility::is_pub))
            .filter_map(|item| item.name().map(|name| name.text().to_owned()))
            .collect()
    }

    /// The examples in a module's doc comments: what each documents, and
    /// its lines.
    fn doc_examples(source: &str) -> Vec<(String, Vec<String>)> {
        let parse = cheby_syntax::parse(cheby_diag::FileId::new(0), source.into());
        let mut diagnostics = Vec::new();
        let found = crate::examples::code_of(parse.tree(), &mut diagnostics);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        found
    }

    /// Whether the last lines of `code` are `body`. Before them are the
    /// example's imports and the items it needs.
    fn ends_with_lines(code: &[String], body: &[&str]) -> bool {
        code.len() >= body.len()
            && code
                .iter()
                .rev()
                .zip(body.iter().rev())
                .all(|(a, b)| a == b)
    }

    /// The declarations of a page: each item's name and its declaration,
    /// from the code blocks and, on the pages of the sized numbers, from the
    /// table of the functions.
    fn page_signatures(page: &str) -> Vec<(String, String)> {
        let mut declared: Vec<String> = Vec::new();
        let mut in_code = false;
        let mut open = false;
        for line in page.lines() {
            if line.starts_with("```") {
                in_code = !in_code;
                open = false;
            } else if in_code {
                if line.starts_with("pub ") {
                    declared.push(line.to_owned());
                    open = true;
                } else if line.is_empty()
                    || line.starts_with(['@', '/'])
                    || line.starts_with("test ")
                {
                    open = false;
                } else if open && let Some(last) = declared.last_mut() {
                    last.push(' ');
                    last.push_str(line);
                }
            } else if let Some((_, rest)) = line.split_once("| `pub ")
                && let Some((declaration, _)) = rest.split_once('`')
            {
                declared.push(format!("pub {declaration}"));
            }
        }
        declared
            .into_iter()
            .filter_map(|declaration| {
                let name = declaration
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .find(|word| {
                        !matches!(
                            *word,
                            "pub" | "exposed" | "fn" | "type" | "const" | "interface" | "alias"
                        )
                    })?
                    .to_owned();
                Some((name, declaration))
            })
            .collect()
    }

    /// A declaration without what a page and `cheby doc` may write in two
    /// ways: white space and trailing commas, the module before a type's
    /// name, which depends on the reader's imports, `-> Nil` in a function
    /// type, a constant's value, and the `pub` of a builtin type.
    fn bare_signature(declaration: &str) -> String {
        use cheby_syntax::SyntaxKind;
        let declaration = declaration
            .strip_prefix("pub ")
            .filter(|rest| rest.starts_with("type ") || rest.starts_with("exposed "))
            .unwrap_or(declaration);
        let lexed = cheby_syntax::lexer::lex(cheby_diag::FileId::new(0), declaration);
        let tokens: Vec<(SyntaxKind, &str)> = (0..lexed.len())
            .map(|at| (lexed.kind(at), lexed.text(declaration, at)))
            .filter(|(kind, _)| !kind.is_trivia() && *kind != SyntaxKind::NEWLINE)
            .collect();
        let is_const = declaration.starts_with("pub const ");
        let mut out: Vec<&str> = Vec::new();
        for (at, &(kind, text)) in tokens.iter().enumerate() {
            let next = tokens.get(at.saturating_add(1)).map(|&(_, text)| text);
            let after = tokens.get(at.saturating_add(2)).map(|&(_, text)| text);
            let is_type = after.is_some_and(|name| name.starts_with(char::is_uppercase));
            if is_const && text == "=" {
                break;
            }
            if text == "," && matches!(next, Some(")" | "}" | "]" | ">"))
                || text == "::"
                || kind == SyntaxKind::LOWER_IDENT && next == Some("::") && is_type
            {
                continue;
            }
            out.push(text);
        }
        let mut text = out.join(" ");
        // The result of the function itself is written; those of its
        // parameters may be left out.
        for end in [" )", " ,", " >"] {
            text = text.replace(&format!(" -> Nil{end}"), end);
        }
        text
    }

    /// The pages of `docs/stdlib` declare what `cheby doc` shows of each
    /// shipped module: the same items, with the same signatures (D-220,
    /// D-349, D-2445).
    // @decisions: D-220
    #[test]
    fn stdlib_pages_declare_what_cheby_doc_shows() {
        use cheby_iface::{DefKind, Globals};
        let base = crate::analysis::StdBase::build(std::sync::Arc::new(Globals::new())).unwrap();
        let mut pages = Vec::new();
        module_files(&repo().join("docs/stdlib"), "", ".md", &mut pages);
        let mut problems = Vec::new();
        let mut compared = 0_usize;
        for module in pages.iter().filter(|module| find(module).is_some()) {
            let file = format!("docs/stdlib/{}.md", module.replace("::", "/"));
            let page = page_signatures(&std::fs::read_to_string(repo().join(&file)).unwrap());
            let path = format!("std::{module}");
            let items = base.index().items.iter().filter(|item| {
                item.module == path
                    && !matches!(
                        item.kind,
                        DefKind::Ctor | DefKind::InterfaceFn | DefKind::Test
                    )
            });
            for item in items {
                compared += 1;
                let name = item.key.text();
                let shown = bare_signature(&item.signature);
                let written: Vec<String> = page
                    .iter()
                    .filter(|(declared, _)| declared == name)
                    .map(|(_, declaration)| bare_signature(declaration))
                    .collect();
                if !written.contains(&shown) {
                    problems.push(format!(
                        "{file}: {path}::{name} is {shown}, not {written:?}"
                    ));
                }
            }
        }
        assert!(problems.is_empty(), "{problems:#?}");
        assert!(compared > 1_300, "{compared} items");
    }

    /// Every test of the stdlib spec for a shipped module is in `std/`
    /// (H3, D-479), unless [`PENDING_SPEC_TESTS`] lists it for the
    /// milestone in effect (D-728). One under a heading that names items of
    /// the module is an example in the doc comment of one of them, with the
    /// same text (D-2439). Any other is a `test` block of the same name in
    /// the page's module, or in a module that imports it, where a test that
    /// needs that module lives (D-145, D-630).
    // @decisions: D-479, D-630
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
        let mut of_items = 0_usize;
        for (module, page) in &pages {
            let shipped = find(module).unwrap();
            let items = public_names(shipped.source);
            let examples = doc_examples(shipped.source);
            for test in page_tests(page) {
                let documented: Vec<&str> = test
                    .heading
                    .iter()
                    .map(String::as_str)
                    .filter(|name| items.iter().any(|item| item == name))
                    .collect();
                let present = if documented.is_empty() {
                    let wanted = RENAMED
                        .iter()
                        .find(|(m, n, _)| *m == module.as_str() && *n == test.name)
                        .map_or(test.name, |(_, _, renamed)| *renamed);
                    spec_test_present(STD_MODULES, module, wanted)
                } else {
                    of_items += 1;
                    examples.iter().any(|(item, code)| {
                        documented.contains(&item.as_str()) && ends_with_lines(code, &test.body)
                    })
                };
                tests.push(SpecTest {
                    module,
                    name: test.name,
                    present,
                });
            }
        }
        assert!(of_items > 900, "{of_items} examples of items");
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
        assert_eq!(milestone_number("M7"), Ok(7));
        for bad in ["M8", "M", "2", "m2", "M02", "M2x", ""] {
            assert!(milestone_number(bad).is_err(), "{bad}");
        }
        assert!(milestone_in_effect() <= 7);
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
