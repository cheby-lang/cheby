//! Lowering tests from source (plan §4.2): [`lower_source`] checks a
//! small package `app` with the whole front end, as the driver runs it
//! (G1), against the real standard library in `std/`, then lowers what
//! its `main` reaches (D-510), with reference counts and validation, as
//! `cheby run` does.
//!
//! Every MIR package writes its lowering tests with it inside its own
//! files and pins dumps with string comparisons or goldens under
//! `crates/cheby_mir/tests/golden/<package-subdir>/` with
//! `crate::golden_tests::check_golden("pat/or_patterns", &text)`, where
//! `text` is [`Lowered::dump`] or [`Lowered::function`] (`CHEBY_BLESS=1`
//! rewrites goldens).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cheby_diag::{Diagnostic, FileId, SourceMap};
use cheby_iface::{
    DefId, DepView, Globals, Ice, InterfaceSet, ItemSig, ModuleId, ModuleInfo, ModuleTable,
    PackageId, builtin,
};
use cheby_package::ModulePath;
use cheby_package::graph::{Graph, reachable as graph_reachable, topological_order};
use cheby_resolve::{
    ImportRequest, ImportTarget, Lookup, ModuleLookup, ResolveInput, StdCatalog, collect_imports,
    resolve_import_targets, resolve_module,
};
use cheby_syntax::SyntaxTree;
use cheby_types::{Tests, TypesInput, build_interface, check_bodies_with, thir};

use crate::borrow::{
    BorrowMask, BuildFacts, IfaceEligibility, Masks, UnitFacts, collect_facts, infer, infer_build,
    unit_facts,
};
use crate::lower::{lower_items_late_bound, lower_items_split, lower_tests_split};
use crate::reach::reachable_on;
use crate::{
    Defs, EntryKind, EntryRequest, LowerCx, MirModule, MirOptions, Program, ProvedPairs, Root,
    Stage, count_lowered_with, dump, dump_function, lower_entries, validate,
};

/// What [`lower_source`] produced.
pub(crate) struct Lowered {
    /// The units, after reference counting and validation: one per needed
    /// module in build order, then the entries unit. Front-end errors
    /// stop before lowering, which reports no diagnostics (D-554). The
    /// `_uncounted` and `_inferred` helpers stop after the validation at
    /// `Stage::Lowered`.
    pub units: Vec<MirModule>,
    /// What borrowing inference gave (D-715, D-779, D-787): the mask of
    /// every function that borrows something, by its path (`app::sum`).
    /// Empty for the `_uncounted` helpers.
    pub masks: BTreeMap<String, BorrowMask>,
    /// The `_inferred` helpers' facts (D-968, D-969); `None` otherwise.
    pub facts: Option<FactsCheck>,
}

/// The borrowing facts of an `_inferred` build, collected two ways.
pub(crate) struct FactsCheck {
    /// Each unit's own facts, by name, in unit order (the entries unit
    /// last).
    pub parts: Vec<UnitFacts>,
    /// [`BuildFacts::union`] of `parts`.
    pub union: BuildFacts,
    /// [`collect_facts`] over every unit.
    pub collected: BuildFacts,
    /// [`BuildFacts::about_module`] of `union` for each code unit's module,
    /// by module path.
    pub about: BTreeMap<String, Vec<u8>>,
}

/// What the back end of a test build does after lowering each unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// As `cheby run`: borrowing inferred over all the units and written
    /// into them (D-779), then reference counts, unwind edges and
    /// validation.
    Counted,
    /// Only the validation at `Stage::Lowered`.
    Uncounted,
    /// As `Counted`, with large literals cut once their piece reaches
    /// `size` instead of [`crate::lower::SPLIT_SIZE`] (D-780), so small
    /// literals show the continuations.
    Split { size: usize },
    /// As `Uncounted`, then borrowing inference over all the units
    /// ([`crate::borrow`]), with the units left as lowered. With
    /// `reach_all`, every function of every loaded module is lowered, not
    /// only what `main` reaches.
    Inferred { reach_all: bool },
    /// As `Counted`, counted with these options (fusion's tests compare
    /// options, D-850).
    CountedWith(MirOptions),
    /// As `Uncounted`, the code units lowered as a REPL session lowers
    /// them ([`lower_items_late_bound`]).
    LateBound,
    /// As a release build with the `inline` and `consts` levers: the
    /// reads of every scalar literal constant folded
    /// ([`crate::fold_consts`]), the package's units inlined and cleaned up
    /// ([`crate::inline::optimize`]) and checked as lowered again, then,
    /// when `counted`, as `Counted`; otherwise left as lowered.
    Release { counted: bool },
    /// As a build for `js` lowers and counts ([`MirOptions::for_js`]).
    Js { release: bool },
}

impl Mode {
    /// Whether the units hold what nothing reaches too.
    const fn reaches_all(self) -> bool {
        matches!(
            self,
            Self::Inferred {
                reach_all: true,
                ..
            }
        )
    }

    /// The target the units are lowered for.
    const fn target(self) -> crate::Target {
        match self {
            Self::Js { .. } => crate::Target::Js,
            Self::Counted
            | Self::Uncounted
            | Self::Split { .. }
            | Self::Inferred { .. }
            | Self::CountedWith(_)
            | Self::LateBound
            | Self::Release { .. } => crate::Target::Native,
        }
    }
}

impl Lowered {
    /// The dump of every unit, separated by blank lines.
    pub(crate) fn dump(&self) -> String {
        self.units
            .iter()
            .map(|u| dump(u).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The unit of the module at `path` (`app`, `std::io`).
    pub(crate) fn unit(&self, path: &str) -> &MirModule {
        self.units
            .iter()
            .find(|u| &*u.path == path && u.module().is_some())
            .unwrap_or_else(|| panic!("no unit `{path}`"))
    }

    /// The dump of the function whose key prints as `key` (`app::main`,
    /// `shim app::f`) in the unit of `path`.
    pub(crate) fn function(&self, path: &str, key: &str) -> String {
        let unit = self.unit(path);
        unit.functions
            .iter()
            .map(|f| dump_function(unit, f).unwrap())
            .find(|text| {
                text.strip_prefix("fn ")
                    .is_some_and(|rest| rest.starts_with(&format!("{key}(")))
            })
            .unwrap_or_else(|| panic!("no function `{key}` in:\n{}", dump(unit).unwrap()))
    }

    /// The dump of the function whose key prints as `key` (`entry
    /// main(app::main)`, `test app::…`) in any unit.
    pub(crate) fn any_function(&self, key: &str) -> String {
        self.units
            .iter()
            .flat_map(|u| {
                u.functions
                    .iter()
                    .map(move |f| dump_function(u, f).unwrap())
            })
            .find(|text| {
                text.strip_prefix("fn ")
                    .is_some_and(|rest| rest.starts_with(&format!("{key}(")))
            })
            .unwrap_or_else(|| panic!("no function `{key}` in:\n{}", self.dump()))
    }
}

/// The repository root.
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The shipped standard-library modules: `(path under std, source)`.
fn shipped() -> Vec<(String, String)> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let full = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}::{name}")
            };
            if path.is_dir() {
                walk(&path, &full, out);
            } else if path.extension().is_some_and(|e| e == "cheby") {
                out.push((full, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(&repo().join("std"), "", &mut out);
    out
}

/// A std module for the lowering tests of `@std_call_site` (D-1628): no
/// shipped module carries the attribute yet. Every build of
/// [`lower_package_with`] can import it as `std::call_site_probe`; the
/// builds of all of std ([`lower_std_inferred`]) never do.
const CALL_SITE_PROBE: &str = r#"//! Functions with `@std_call_site`, for the lowering tests.

/// The place of the call.
@std_call_site(here_at)
pub fn here(tag: String) -> (String, Int, Int) {
  let _ = tag
  panic as "the compiler did not replace this call of `here` (D-1630)"
}

fn here_at(tag: String, path: String, line: Int, column: Int) -> (String, Int, Int) {
  let _ = tag
  (path, line, column)
}

/// The place of a call in this module.
pub fn inside() -> (String, Int, Int) {
  here("inside")
}
"#;

/// Standard-library modules the spec plans, by path under `std`.
fn planned() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(repo().join("docs/stdlib"))
        .unwrap()
        .filter_map(|e| {
            let name = e.unwrap().file_name().to_string_lossy().into_owned();
            name.strip_suffix(".md").map(str::to_owned)
        })
        .filter(|n| n != "README")
        .collect();
    names.sort();
    names
}

/// Maps written import paths to modules, loading std modules on first
/// use, as the driver does.
struct TestLookup<'a> {
    package: &'a str,
    modules: &'a mut ModuleTable,
    sources: &'a mut SourceMap,
    shipped: &'a [(String, String)],
    planned: &'a [String],
    loaded: Vec<(ModuleId, FileId, String)>,
}

impl ModuleLookup for TestLookup<'_> {
    fn lookup(&mut self, _from: PackageId, path: &[&str]) -> Result<Lookup, Ice> {
        let Some((&first, rest)) = path.split_first() else {
            return Err(Ice::new("empty path"));
        };
        let module_path = rest.iter().fold(ModulePath::root(first), |p, s| p.child(s));
        if first == self.package {
            if rest == ["main"] {
                return Ok(Lookup::RootByMainSegment);
            }
            return Ok(match self.modules.find(&module_path) {
                Some(id) => Lookup::Found(id),
                None => Lookup::NoModule {
                    package: PackageId::LOCAL,
                    closest: None,
                },
            });
        }
        if first != "std" {
            return Ok(Lookup::NoPackage);
        }
        if let Some(id) = self.modules.find(&module_path) {
            return Ok(Lookup::Found(id));
        }
        let under = rest.join("::");
        if let Some((_, source)) = self.shipped.iter().find(|(p, _)| *p == under) {
            let shown = format!("std/{}.cheby", rest.join("/"));
            let file = self
                .sources
                .add_file(shown, source.as_str())
                .map_err(|e| Ice::new(e.to_string()))?;
            let id = self.modules.add(ModuleInfo {
                path: module_path,
                package: PackageId::STD,
                file: Some(file),
            })?;
            self.loaded.push((id, file, source.clone()));
            return Ok(Lookup::Found(id));
        }
        if self.planned.contains(&under) {
            return Ok(Lookup::Planned);
        }
        Ok(Lookup::NoModule {
            package: PackageId::STD,
            closest: None,
        })
    }
}

fn parse(file: FileId, text: &str) -> SyntaxTree {
    let (tree, mut errors) = cheby_syntax::parse(file, Arc::from(text)).into_parts();
    if errors.is_empty() {
        errors.extend(cheby_syntax::validate(&tree));
    }
    assert!(errors.is_empty(), "syntax errors: {errors:?}");
    tree
}

/// Checks package `app` from `(module path under app, text)` pairs, `""`
/// being the root module, which must have a `main`, and lowers what
/// `main` reaches. Front-end errors are a bug in the test and panic, as
/// does an internal compiler error.
pub(crate) fn lower_source(files: &[(&str, &str)]) -> Lowered {
    lower_package("app", files).unwrap_or_else(|errors| panic!("front-end errors: {errors}"))
}

/// [`lower_source`] for a package named `package`; the front end's errors
/// are `Err`, rendered as the CLI prints them.
pub(crate) fn lower_package(package: &str, files: &[(&str, &str)]) -> Result<Lowered, String> {
    lower_package_with(package, files, false, None, Mode::Counted)
}

/// [`lower_package`] counted with `options` instead of the defaults; the
/// borrowing inference runs as in a build when they borrow.
pub(crate) fn lower_package_options(
    package: &str,
    files: &[(&str, &str)],
    options: MirOptions,
) -> Result<Lowered, String> {
    lower_package_with(package, files, false, None, Mode::CountedWith(options))
}

/// [`lower_source`] whose back end (lowering, reference counting and
/// validation) runs on a thread of its own with a stack of `stack` bytes,
/// after running `setup` there; the front end runs on the caller's
/// thread. For tests that the back end needs no deep stack.
pub(crate) fn lower_source_on_stack(files: &[(&str, &str)], stack: usize, setup: fn()) -> Lowered {
    lower_package_with("app", files, false, Some((stack, setup)), Mode::Counted)
        .unwrap_or_else(|errors| panic!("front-end errors: {errors}"))
}

/// [`lower_source`] that also lowers the `test` blocks of package `app`
/// (D-265): what they reach, a tests unit after each module's code unit,
/// and a test thunk per test after `main`'s in the entries unit, as
/// `cheby test` builds them (G4).
pub(crate) fn lower_source_with_tests(files: &[(&str, &str)]) -> Lowered {
    lower_package_with("app", files, true, None, Mode::Counted)
        .unwrap_or_else(|errors| panic!("front-end errors: {errors}"))
}

/// [`lower_source`] (with the `test` blocks when `with_tests`, as
/// [`lower_source_with_tests`]) whose large literals are cut once their
/// piece in a function reaches `size` statements and blocks (D-780).
pub(crate) fn lower_source_split(files: &[(&str, &str)], size: usize, with_tests: bool) -> Lowered {
    lower_package_with("app", files, with_tests, None, Mode::Split { size })
        .unwrap_or_else(|errors| panic!("front-end errors: {errors}"))
}

/// [`lower_source_uncounted`] whose code units are lowered as a REPL
/// session lowers them: every constant read from its slot.
pub(crate) fn lower_source_late_bound(files: &[(&str, &str)]) -> Lowered {
    lower_package_with("app", files, false, None, Mode::LateBound)
        .unwrap_or_else(|errors| panic!("front-end errors: {errors}"))
}

/// [`lower_source`] without reference counts: the units as lowered,
/// validated at `Stage::Lowered` (what borrowing inference reads).
pub(crate) fn lower_source_uncounted(files: &[(&str, &str)]) -> Lowered {
    lower_package_with("app", files, false, None, Mode::Uncounted)
        .unwrap_or_else(|errors| panic!("front-end errors: {errors}"))
}

/// [`lower_source_with_tests`] without reference counts, as
/// [`lower_source_uncounted`].
pub(crate) fn lower_source_with_tests_uncounted(files: &[(&str, &str)]) -> Lowered {
    lower_package_with("app", files, true, None, Mode::Uncounted)
        .unwrap_or_else(|errors| panic!("front-end errors: {errors}"))
}

/// The uncounted units of package `package` (with its tests when
/// `with_tests`) and the borrow masks inference gives over all of them
/// ([`Lowered::masks`], D-779, D-787).
pub(crate) fn lower_package_inferred(
    package: &str,
    files: &[(&str, &str)],
    with_tests: bool,
) -> Result<Lowered, String> {
    lower_package_with(
        package,
        files,
        with_tests,
        None,
        Mode::Inferred { reach_all: false },
    )
}

/// The masks of every function of every shipped std module, as a build
/// that lowers all of them sees it (no tests units): a package `app`
/// that imports each module.
pub(crate) fn lower_std_inferred() -> Result<Lowered, String> {
    let imports: Vec<String> = shipped()
        .into_iter()
        .map(|(path, _)| format!("import std::{path}"))
        .collect();
    let source = format!("{}\n\nfn main() {{\n  Nil\n}}\n", imports.join("\n"));
    lower_package_with(
        "app",
        &[("", source.as_str())],
        false,
        None,
        Mode::Inferred { reach_all: true },
    )
}

/// [`lower_source`] for `js`, with the `test` blocks ([`Mode::Js`]), as a
/// debug build or a release build counts it.
pub(crate) fn lower_source_js(files: &[(&str, &str)], release: bool) -> Lowered {
    lower_package_with("app", files, true, None, Mode::Js { release })
        .unwrap_or_else(|errors| panic!("front-end errors: {errors}"))
}

/// [`lower_source`] as a release build with the `inline` lever lowers it
/// ([`Mode::Release`]): counted when `counted`, else as lowered and
/// optimized.
pub(crate) fn lower_source_release(files: &[(&str, &str)], counted: bool) -> Lowered {
    lower_package_with("app", files, false, None, Mode::Release { counted })
        .unwrap_or_else(|errors| panic!("front-end errors: {errors}"))
}

/// What [`with_release_defs`] runs on a release build's lowered units.
type ReleaseProbe = Box<dyn FnMut(&[MirModule], &Defs<'_>)>;

thread_local! {
    /// The probe of the next release build on this thread, taken by
    /// [`optimize_local`].
    static RELEASE_PROBE: RefCell<Option<ReleaseProbe>> = const { RefCell::new(None) };
}

/// Runs `probe` on the units of [`lower_source_release`]'s build, std's
/// included, as lowered and before the release passes, with the build's
/// interfaces: a test then names defs as that front end does, such as to
/// carry a [`crate::export::PortableBody`] from one front end to another.
pub(crate) fn with_release_defs(
    files: &[(&str, &str)],
    probe: impl FnMut(&[MirModule], &Defs<'_>) + 'static,
) {
    RELEASE_PROBE.with(|slot| *slot.borrow_mut() = Some(Box::new(probe)));
    let _lowered = lower_source_release(files, false);
    let left = RELEASE_PROBE.with(|slot| slot.borrow_mut().take());
    assert!(left.is_none(), "the release build did not run its probe");
}

/// [`lower_package_inferred`] for package `app`; front-end errors panic.
pub(crate) fn lower_source_inferred(files: &[(&str, &str)], with_tests: bool) -> Lowered {
    lower_package_inferred("app", files, with_tests)
        .unwrap_or_else(|errors| panic!("front-end errors: {errors}"))
}

#[expect(
    clippy::too_many_lines,
    reason = "the whole front end of a build, in order"
)]
fn lower_package_with(
    package: &str,
    files: &[(&str, &str)],
    with_tests: bool,
    back_end_thread: Option<(usize, fn())>,
    mode: Mode,
) -> Result<Lowered, String> {
    let globals = Globals::new();
    let mut modules = ModuleTable::new();
    let mut sources = SourceMap::new();
    let mut trees: BTreeMap<ModuleId, SyntaxTree> = BTreeMap::new();
    let mut shipped = shipped();
    shipped.push(("call_site_probe".to_owned(), CALL_SITE_PROBE.to_owned()));
    let planned: Vec<String> = planned()
        .into_iter()
        .filter(|p| !shipped.iter().any(|(s, _)| s == p))
        .collect();
    for (path, text) in files {
        let module_path = path
            .split("::")
            .filter(|s| !s.is_empty())
            .fold(ModulePath::root(package), |p, s| p.child(s));
        let shown = match path.replace("::", "/") {
            p if p.is_empty() => "src/main.cheby".to_owned(),
            p => format!("src/{p}.cheby"),
        };
        let file = sources.add_file(shown, *text).unwrap();
        let id = modules
            .add(ModuleInfo {
                path: module_path,
                package: PackageId::LOCAL,
                file: Some(file),
            })
            .unwrap();
        trees.insert(id, parse(file, text));
    }
    let mut diags = Vec::new();
    let mut requests: BTreeMap<ModuleId, Vec<ImportRequest>> = BTreeMap::new();
    let mut targets: BTreeMap<ModuleId, Vec<ImportTarget>> = BTreeMap::new();
    let mut implicit: BTreeMap<ModuleId, Vec<ModuleId>> = BTreeMap::new();
    let mut next = 1_u32;
    while usize::try_from(next).unwrap() < modules.len() {
        let id = ModuleId::from_u32(next);
        next = next.checked_add(1).unwrap();
        let info = modules.get(id).unwrap().clone();
        let reqs = collect_imports(&trees[&id], &globals.names);
        let mut lookup = TestLookup {
            package,
            modules: &mut modules,
            sources: &mut sources,
            shipped: &shipped,
            planned: &planned,
            loaded: Vec::new(),
        };
        let (t, d) =
            resolve_import_targets(&reqs, info.package, &mut lookup, &globals.names).unwrap();
        // A package module depends on every shipped home module of a
        // prelude type (D-447).
        let mut homes = Vec::new();
        if info.package == PackageId::LOCAL {
            for (_, segment) in builtin::HOMES {
                if let Lookup::Found(home) =
                    lookup.lookup(PackageId::LOCAL, &["std", segment]).unwrap()
                    && !homes.contains(&home)
                {
                    homes.push(home);
                }
            }
        }
        for (std_id, file, source) in std::mem::take(&mut lookup.loaded) {
            trees.insert(std_id, parse(file, &source));
        }
        diags.extend(d);
        requests.insert(id, reqs);
        targets.insert(id, t);
        implicit.insert(id, homes);
    }
    let mut graph = Graph::new(modules.len());
    for (&id, ts) in &targets {
        for t in ts {
            if let Some(to) = t.module() {
                graph.add_edge(id.as_u32(), to.as_u32());
            }
        }
    }
    for (&id, homes) in &implicit {
        for home in homes {
            graph.add_edge(id.as_u32(), home.as_u32());
        }
    }
    let order: Vec<ModuleId> = topological_order(&graph)
        .expect("no import cycles in lowering tests")
        .into_iter()
        .map(ModuleId::from_u32)
        .filter(|&m| m != ModuleId::BUILTIN)
        .collect();
    let known: Vec<String> = planned
        .iter()
        .cloned()
        .chain(shipped.iter().map(|(p, _)| p.clone()))
        .collect();
    let known_refs: Vec<&str> = known.iter().map(String::as_str).collect();
    let mut set = InterfaceSet::new(builtin::interface(&globals));
    let mut checked: BTreeMap<ModuleId, (thir::Module, Vec<ModuleId>)> = BTreeMap::new();
    for &id in &order {
        let deps: Vec<ModuleId> = graph_reachable(&graph, graph.successors(id.as_u32()))
            .into_iter()
            .map(ModuleId::from_u32)
            .collect();
        let info = modules.get(id).unwrap().clone();
        let input = ResolveInput {
            module: id,
            package: info.package,
            tree: &trees[&id],
            imports: &requests[&id],
            targets: &targets[&id],
            deps: DepView::new(&set, &deps),
            modules: &modules,
            globals: &globals,
            std: StdCatalog {
                known: &known_refs,
                items: cheby_resolve::StdItems::None,
            },
            package_targets: cheby_package::Targets::ALL,
        };
        let (resolved, d) = resolve_module(&input).unwrap();
        diags.extend(d);
        let types = TypesInput {
            module: id,
            package: info.package,
            tree: &trees[&id],
            resolved: &resolved,
            deps: DepView::new(&set, &deps),
            modules: &modules,
            real_modules: &modules,
            globals: &globals,
        };
        let (iface, d) = build_interface(&types).unwrap();
        diags.extend(d);
        let (module, d) = check_bodies_with(&types, &iface, Tests::SkipOthers).unwrap();
        diags.extend(d);
        checked.insert(id, (module, deps));
        set.insert(Arc::new(iface)).unwrap();
    }
    if diags.iter().any(Diagnostic::is_error) {
        let mut sorted = diags.clone();
        sources.sort(&mut sorted);
        return Err(cheby_diag::render_all(&sorted, &sources));
    }

    // The back end, as `cheby run` does it (D-510).
    let back_end = || {
        back_end(
            package, &modules, &checked, &order, &set, &globals, &sources, with_tests, mode,
        )
    };
    let (units, masks, facts) = match back_end_thread {
        None => back_end(),
        Some((stack, setup)) => std::thread::scope(|scope| {
            std::thread::Builder::new()
                .name("back end".to_owned())
                .stack_size(stack)
                .spawn_scoped(scope, || {
                    setup();
                    back_end()
                })
                .unwrap()
                .join()
                .unwrap()
        }),
    };
    Ok(Lowered {
        units,
        masks,
        facts,
    })
}

/// Where `mode` cuts large literals (D-780), `None` at [`crate::lower::SPLIT_SIZE`].
const fn split_of(mode: Mode) -> Option<usize> {
    match mode {
        Mode::Split { size } => Some(size),
        Mode::Counted
        | Mode::Uncounted
        | Mode::Inferred { .. }
        | Mode::CountedWith(_)
        | Mode::LateBound
        | Mode::Js { .. }
        | Mode::Release { .. } => None,
    }
}

/// The code unit of `thir`'s items that `wanted` selects, lowered as
/// `mode` asks.
fn lower_code(
    thir: &thir::Module,
    wanted: &dyn Fn(DefId) -> bool,
    cx: &LowerCx<'_>,
    mode: Mode,
) -> MirModule {
    if matches!(mode, Mode::LateBound) {
        lower_items_late_bound(thir, wanted, cx).unwrap()
    } else {
        lower_items_split(thir, wanted, cx, split_of(mode)).unwrap()
    }
}

/// The back end of [`lower_package_with`]: the units, each counted and
/// checked or only validated as lowered (`mode`), and the borrow masks
/// of [`Mode::Inferred`]. An internal error panics with the unit's dump.
/// The pairs of std that its `cheby.proofs` has a line of, as every build
/// takes them (D-2579, D-3042).
fn std_pairs(modules: &ModuleTable, set: &InterfaceSet, globals: &Globals) -> ProvedPairs {
    let find = |path: &str| {
        let (module, name) = match path.rsplit_once("::") {
            Some((module, name)) => {
                let mut names = module.split("::");
                let root = ModulePath::root(names.next()?);
                let module = names.fold(root, |path, name| path.child(name));
                (modules.find(&module)?, name)
            }
            None => (ModuleId::BUILTIN, path),
        };
        let (index, _) = set.get(module)?.items.iter_enumerated().find(|(_, item)| {
            matches!(item.sig, ItemSig::Type(_) | ItemSig::Interface(_))
                && globals.names.get(item.name) == name
        })?;
        Some(DefId::new(module, index))
    };
    let lines = include_str!("../../../std/cheby.proofs").lines();
    ProvedPairs::of_std(lines.filter_map(|line| {
        let mut words = line.split(' ');
        let (ty, iface) = (words.next()?, words.nth(1)?);
        Some((find(iface)?, find(ty)?))
    }))
}

#[expect(
    clippy::too_many_arguments,
    reason = "what the front end of a test build produced"
)]
fn back_end(
    package: &str,
    modules: &ModuleTable,
    checked: &BTreeMap<ModuleId, (thir::Module, Vec<ModuleId>)>,
    order: &[ModuleId],
    set: &InterfaceSet,
    globals: &Globals,
    sources: &SourceMap,
    with_tests: bool,
    mode: Mode,
) -> (
    Vec<MirModule>,
    BTreeMap<String, BorrowMask>,
    Option<FactsCheck>,
) {
    let root = modules.find(&ModulePath::root(package)).unwrap();
    let main = checked[&root]
        .0
        .fns
        .iter()
        .find(|f| f.entry.is_some())
        .expect("the root module has a `main`")
        .clone();
    let program: Program<'_> = checked.iter().map(|(&m, (t, _))| (m, t)).collect();
    // The local package's tests, by module path and then in source order.
    let mut tests: Vec<(ModuleId, &thir::TestDef)> = Vec::new();
    if with_tests {
        let mut local: Vec<ModuleId> = order
            .iter()
            .copied()
            .filter(|&m| {
                modules
                    .get(m)
                    .is_some_and(|i| i.package == PackageId::LOCAL)
            })
            .collect();
        local.sort_by_key(|&m| modules.get(m).map(|i| i.path.to_string()));
        for m in local {
            let mut ts: Vec<&thir::TestDef> = checked[&m].0.tests.iter().collect();
            ts.sort_by_key(|t| t.def);
            tests.extend(ts.into_iter().map(|t| (m, t)));
        }
    }
    let mut roots = vec![Root::Fn(&main)];
    roots.extend(tests.iter().map(|&(_, t)| Root::Test(t)));
    let reach = reachable_on(mode.target(), &program, &roots).unwrap();
    let mut units = Vec::new();
    let mut push = |unit: MirModule| {
        if let Err(errors) = validate(&unit, Stage::Lowered) {
            panic!(
                "invalid lowered MIR:\n  {}\n{}",
                errors.join("\n  "),
                dump(&unit).unwrap_or_default()
            );
        }
        units.push(unit);
    };
    let reach_all = mode.reaches_all();
    let pairs = std_pairs(modules, set, globals);
    for &id in order {
        if !reach_all && !reach.needs_module(id) {
            continue;
        }
        let (thir, deps) = &checked[&id];
        let view = DepView::new(set, deps);
        let cx = LowerCx {
            defs: Defs {
                own: set.get(id),
                deps: &view,
                modules,
                globals,
            },
            sources,
            target: mode.target(),
            pairs: &pairs,
        };
        let wanted = |def| reach_all || reach.contains(def);
        push(lower_code(thir, &wanted, &cx, mode));
        if tests.iter().any(|&(m, _)| m == id) {
            push(lower_tests_split(thir, &cx, split_of(mode)).unwrap());
        }
    }
    let mut all: Vec<ModuleId> = order.to_vec();
    all.sort_unstable();
    let view = DepView::new(set, &all);
    let cx = LowerCx {
        defs: Defs {
            own: None,
            deps: &view,
            modules,
            globals,
        },
        sources,
        target: mode.target(),
        pairs: &pairs,
    };
    let mut requests = vec![EntryRequest {
        kind: EntryKind::Main(main.def),
        info: main.entry.as_ref(),
    }];
    requests.extend(tests.iter().map(|&(_, t)| EntryRequest {
        kind: EntryKind::Test(t.def),
        info: Some(&t.entry),
    }));
    push(lower_entries(&requests, &cx).unwrap());
    if matches!(mode, Mode::Release { .. } | Mode::Js { release: true }) {
        optimize_local(&mut units, modules, &cx, checked, globals);
    }
    // The facts each unit contributes, named through the whole build's
    // interfaces, and their union (D-969).
    let facts = matches!(mode, Mode::Inferred { .. }).then(|| facts_check(&units, &cx.defs));
    let per_unit = |unit: &MirModule, facts: &BuildFacts| {
        Ok::<_, Ice>(infer_unit(unit, facts, checked, set, modules, globals))
    };
    let masks = finish(&mut units, mode, &per_unit);
    (units, masks, facts)
}

/// What the `consts` lever folds in a test build: what a release build
/// knows without an evaluation, every scalar literal constant of
/// `checked`, std's included.
fn literal_values(
    checked: &BTreeMap<ModuleId, (thir::Module, Vec<ModuleId>)>,
    globals: &Globals,
) -> crate::fold_consts::ConstValues {
    checked
        .values()
        .flat_map(|(thir, _)| &thir.consts)
        .filter_map(|c| Some((c.def, crate::scalar_literal(c, globals)?)))
        .collect()
}

/// The release passes on the package's own units, before borrowing is
/// inferred, as the driver runs them: in layers, each unit inlining the
/// package's bodies of earlier layers and std's bodies by name (exported
/// from the std units lowered here and imported back through `defs`, as
/// a release build reads std's own front end's), and each unit checked as
/// lowered again. The reads of the scalar literal constants of `checked`
/// are folded first and in the clean-up ([`literal_values`],
/// [`crate::fold_consts`]).
fn optimize_local(
    units: &mut [MirModule],
    modules: &ModuleTable,
    cx: &LowerCx<'_>,
    checked: &BTreeMap<ModuleId, (thir::Module, Vec<ModuleId>)>,
    globals: &Globals,
) {
    let defs = &cx.defs;
    if let Some(mut probe) = RELEASE_PROBE.with(|slot| slot.borrow_mut().take()) {
        probe(units, defs);
    }
    let values = &literal_values(checked, globals);
    let is_std = |unit: &MirModule| {
        unit.module()
            .and_then(|m| modules.get(m))
            .is_some_and(|info| info.package == PackageId::STD)
    };
    let std_units: Vec<MirModule> = units.iter().filter(|u| is_std(u)).cloned().collect();
    let budget = crate::inline::InlineBudget::DEFAULT;
    let portable = crate::export::portable_exports(&std_units, defs, &budget, true).unwrap();
    let local = |unit: &MirModule| {
        unit.module()
            .and_then(|m| modules.get(m))
            .is_some_and(|info| info.package == PackageId::LOCAL)
    };
    let each = |refs: &mut [&mut MirModule], step: &crate::export::LayerStep<'_>| {
        refs.iter_mut().map(|unit| step(unit)).collect()
    };
    let passes = crate::inline::Passes::of(&crate::ReleaseOptions::ALL, cx.target);
    for unit in units.iter_mut().filter(|unit| local(unit)) {
        crate::fold_consts::fold_unit(unit, values);
    }
    if let Err(ice) = crate::export::optimize_build(
        units, &local, &portable, defs, &budget, passes, values, &each,
    )
    .map(|_| ())
    {
        let dumps: Vec<String> = units.iter().filter_map(|u| dump(u).ok()).collect();
        panic!("{ice}\n{}", dumps.join("\n"));
    }
}

/// The facts each unit of `units` contributes, named through `defs` (the
/// whole build's interfaces), their union and what they say about each
/// code unit's module (D-969).
fn facts_check(units: &[MirModule], defs: &Defs<'_>) -> FactsCheck {
    let all: Vec<&MirModule> = units.iter().collect();
    let parts: Vec<UnitFacts> = all.iter().map(|u| unit_facts(u, defs).unwrap()).collect();
    let refs: Vec<&UnitFacts> = parts.iter().collect();
    let union = BuildFacts::union(&refs, defs).unwrap();
    let about = all
        .iter()
        .filter_map(|u| match u.unit {
            crate::UnitKind::Code(m) => {
                Some((u.path.to_string(), union.about_module(m, defs).unwrap()))
            }
            crate::UnitKind::Tests(_) | crate::UnitKind::Entries => None,
        })
        .collect();
    FactsCheck {
        union,
        collected: collect_facts(&all),
        parts,
        about,
    }
}

/// After lowering every unit: the borrowing inference and the counting
/// that `mode` asks for (D-779). The masks by function path.
fn finish(
    units: &mut [MirModule],
    mode: Mode,
    per_unit: &dyn Fn(&MirModule, &BuildFacts) -> Result<Masks, Ice>,
) -> BTreeMap<String, BorrowMask> {
    let masks = match mode {
        Mode::Inferred { .. } => {
            let refs: Vec<&MirModule> = units.iter().collect();
            let facts = collect_facts(&refs);
            let mut found = BTreeMap::new();
            for unit in units.iter() {
                found.extend(per_unit(unit, &facts).unwrap());
            }
            found
        }
        // As a build does it (D-779): every unit lowered, then the masks
        // inferred over all of them and written into each, then counting.
        Mode::Counted
        | Mode::Split { .. }
        | Mode::CountedWith(_)
        | Mode::Js { .. }
        | Mode::Release { counted: true } => {
            let options = match mode {
                Mode::CountedWith(options) => options,
                Mode::Js { .. } => MirOptions::default().for_js(),
                Mode::Counted
                | Mode::Uncounted
                | Mode::Split { .. }
                | Mode::Inferred { .. }
                | Mode::LateBound
                | Mode::Release { .. } => MirOptions::default(),
            };
            // A build infers borrowing only when its options borrow
            // (D-808).
            let found = if options.borrows() {
                infer_build(units, per_unit).unwrap()
            } else {
                BTreeMap::new()
            };
            for unit in units.iter_mut() {
                if let Err(ice) = count_lowered_with(unit, &options) {
                    panic!("{ice}\n{}", dump(unit).unwrap_or_default());
                }
            }
            found
        }
        Mode::Uncounted | Mode::LateBound | Mode::Release { counted: false } => BTreeMap::new(),
    };
    masks
        .into_iter()
        .map(|(def, mask)| {
            let path = units.iter().find_map(|u| u.name(def).ok()).unwrap().path();
            (path, mask)
        })
        .collect()
}

/// The masks [`infer`] gives a lowered code unit of the build (D-779,
/// D-787); nothing for another unit.
fn infer_unit(
    unit: &MirModule,
    facts: &BuildFacts,
    checked: &BTreeMap<ModuleId, (thir::Module, Vec<ModuleId>)>,
    set: &InterfaceSet,
    modules: &ModuleTable,
    globals: &Globals,
) -> BTreeMap<DefId, BorrowMask> {
    let crate::UnitKind::Code(id) = unit.unit else {
        return BTreeMap::new();
    };
    let (thir, dep_ids) = &checked[&id];
    let readable = DepView::new(set, dep_ids);
    let defs = Defs {
        own: set.get(id),
        deps: &readable,
        modules,
        globals,
    };
    infer(unit, facts, &IfaceEligibility::new(defs, thir))
}
