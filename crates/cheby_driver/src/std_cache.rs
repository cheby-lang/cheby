//! Std in the build cache (D-980): std's one code, its masks over every
//! std module, its code records, and its front records.
//!
//! Std is compiled into the global cache on first use, keyed by the build
//! ID, which fixes std's sources (D-957), so no std key holds a source
//! hash. A warm command reads std's front records and interfaces instead
//! of parsing and checking std, and std's code records instead of
//! compiling it; D-450's rule (check only the std modules the imports
//! reach) applies only to a front end that reads no std front record
//! (D-1262).
//!
//! - **One inference unit** (D-968, D-1264): std's masks are
//!   inferred over every std module's code unit, whatever the program
//!   imports, in a front end of std's own ([`whole_std`], once per
//!   process). So std has one code per build ID and settings, and every
//!   build applies those masks to std's units: a build that lowers std
//!   itself (`cheby build`, `CHEBY_DUMP_DIR`, a build without a cache)
//!   takes them by name ([`std_masks_in`]); a JIT host with a cache loads
//!   std's records ([`std_records`]). Package masks never read std's facts:
//!   std names no package item, and a debug build's package calls only
//!   std's `pub` functions, which never borrow (D-787, D-812). A release
//!   build's package units may also call std functions that borrow, from
//!   std bodies they inlined, so they get std's release masks by name
//!   ([`std_release_masks_in`]).
//! - **Release code** (design T8, T9): in a release build with the
//!   `inline` lever, std's units are optimized as one build, inlining
//!   each other's bodies, and std's release masks are inferred over the
//!   optimized code ([`ReleaseStd`]), so std has one release code per
//!   lever set. Its exports are the bodies a package's units inline.
//! - **The export record** (design T15): std's exports and release masks,
//!   what a release build needs from std besides std's release code
//!   records, lie in one record under the build ID and std's release
//!   settings ([`exports`]), so a warm release command, like a warm debug
//!   one, parses, checks, lowers and optimizes no std module.
//! - **One code per module and settings** (D-958, D-980): each std
//!   module's code record lies under [`std_code_key`], the build ID, the
//!   module's path, `BuildKind::Std` with the command's other settings
//!   ([`std_settings`]) and the positions switch (D-1173), and is shared by
//!   `cheby run`, `cheby test`, every evaluation module and `cheby check`
//!   (D-978's `plain` code is the package's modules without borrowing and
//!   std's one code). `cargo xtask test-std` builds under
//!   `BuildKind::StdSelfTest` and reads none of them
//!   (D-1265).
//! - **The first use** (D-980): a lookup that misses lowers all of std for
//!   its facts and compiles every std module's code unit into its record,
//!   stored behind the command (D-1138), not only the load set's
//!   (D-1267): a later command whose load set holds
//!   another std module then needs no std body, so it parses no std
//!   module. It costs about 0.1 s once per machine, toolchain and settings
//!   (`cargo xtask bench-compile`'s "std first use").
//!
//! `CHEBY_CACHE_LOG` lists std's lookups and parses under their own names,
//! `parse.std <module>`, `front.std <module> hit|miss` and
//! `code.std <module> hit|miss`, beside D-1135's package-only lines
//! (D-1263).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use cheby_codegen_clif::record::CodeRecord;
use cheby_diag::{Diagnostic, SourceMap};
use cheby_iface::{Ice, ModuleId, PackageId};
use cheby_jit::{BatchCx, BatchUnit, Jit, JitOptions};
use cheby_mir::borrow::{self, BorrowMask};
use cheby_mir::{FnKey, MirModule, MirOptions, ReleaseOptions, UnitKind};
use cheby_package::{Manifest, ModulePath};
use rayon::prelude::*;

use crate::cache::front::FrontRecord;
use crate::cache::{BuildId, BuildKind, CacheLog, Key, KeyKind, Settings, StoreShare};
use crate::frontend::{self, Frontend};
use crate::{Error, Module, Package, parse_file, std_lib};

mod exports;

pub(crate) use exports::{StdExports, std_exports};
#[cfg(test)]
pub(crate) use exports::{in_process as exports_in_process, std_export_key};

/// Whether a front end reads std's front records instead of parsing std
/// (D-980); `load_set.rs`'s walk reads a std hit's summaries
/// ([`std_summaries`]).
pub(crate) const FRONT_HITS: bool = true;

/// D-980: std module `module`'s (`std::<path>`) front record key:
/// `KeyKind::Front` over the build ID, the tag `std-f1` and the path; the
/// build ID fixes std's sources (D-957), so no source hash
/// (D-1262).
pub(crate) fn std_front_key(build: BuildId, module: &str) -> Key {
    Key::builder(KeyKind::Front, build)
        .str("std-f1")
        .str(module)
        .finish()
}

/// Std's front record of `module` (`std::<path>` written as `<path>` or
/// the full path, as the caller logs it), logging
/// `front.std <module> hit|miss`. A hit is a record that decodes and whose
/// interface artifact is in the store with the store's build ID and the
/// record's interface hash. A miss is std's first use ([`first_use`],
/// under the environment's MIR options), whose record of `module` comes
/// back; so a front end with a cache that reads parses no std module
/// (D-980), and `None` only when the command bypasses reads
/// (`CHEBY_DUMP_DIR`, D-965), whose front end parses std as D-450 says.
///
/// # Errors
///
/// An internal error when std's first use fails or `module` is no std
/// module.
pub(crate) fn lookup_std_front(
    cache: &crate::Cache,
    module: &str,
) -> Result<Option<FrontRecord>, Ice> {
    if !cache.reads {
        return Ok(None);
    }
    let at = StdStore::of_cache(cache);
    let build = at.store.build_id();
    let found = at
        .store
        .get_record(&std_front_key(build, module))
        .and_then(|bytes| FrontRecord::decode(&bytes));
    at.log.record("front.std", module, found.is_some());
    if found.is_some() {
        return Ok(found);
    }
    let mut used = first_use_from_env(&at)?;
    used.fronts.remove(module).map(Some).ok_or_else(|| {
        Ice::new(format!(
            "std's first use wrote no front record of `{module}`"
        ))
    })
}

/// The paths of the std modules a std front record's module imports, in
/// source order: what the front end resolves instead of the module's
/// tree (D-980).
///
/// # Errors
///
/// An internal error for an import that did not resolve, which std never
/// has.
pub(crate) fn import_paths(record: &FrontRecord) -> Result<Vec<String>, Ice> {
    record
        .imports
        .iter()
        .map(|import| match import {
            crate::cache::front::ImportKey::Module { path, .. } => Ok(path.clone()),
            crate::cache::front::ImportKey::Unresolved => {
                Err(Ice::new("a std front record with an unresolved import"))
            }
        })
        .collect()
}

/// [`first_use`] under the environment's MIR options, for a front end,
/// which has no build's options. The command reports an invalid option
/// itself; std's code under the defaults is then only stored.
fn first_use_from_env(at: &StdStore<'_>) -> Result<FirstUse, Ice> {
    let mir = std_mir(crate::backend::mir_options_from_env().unwrap_or_default());
    let settings = std_settings(&crate::borrowing::settings(BuildKind::Std, mir));
    first_use(at, &settings, mir)
}

/// A std front record whose interface artifact did not decode (missing or
/// damaged, D-960): std's first use runs again, which writes every std
/// record and blob again (D-1139: a blob that failed to decode is written
/// by the next put), and the front end starts again with std parsed (its
/// second attempt reads no std record).
///
/// # Errors
///
/// As [`first_use`].
pub(crate) fn repair(cache: &crate::Cache) -> Result<(), Ice> {
    first_use_from_env(&StdStore::of_cache(cache)).map(|_| ())
}

/// The reference summaries of std module `module` of `front` that `front`
/// did not check because its front record hit (D-980): the record's, in
/// the walk's form (D-1178), for `load_set.rs`'s walk; `None` for a module
/// `front` checked or one outside std.
///
/// # Errors
///
/// An internal error when such a module's record cannot be read again.
pub(crate) fn std_summaries(
    front: &Frontend,
    module: ModuleId,
) -> Result<Option<Vec<crate::cache::front::ReferenceSummary>>, Ice> {
    let info = front.modules.try_get(module)?;
    if info.package != PackageId::STD || front.checked(module).is_some() {
        return Ok(None);
    }
    let path = info.path.to_string();
    let record = crate::borrowing::sink(front)
        .and_then(crate::borrowing::RecordSink::std_store)
        .and_then(|at| {
            at.store
                .get_record(&std_front_key(at.store.build_id(), &path))
        })
        .and_then(|bytes| FrontRecord::decode(&bytes))
        .ok_or_else(|| {
            Ice::new(format!(
                "std module `{path}` has neither a check nor a front record"
            ))
        })?;
    Ok(Some(record.references))
}

/// D-968, D-980: the settings of std's code, `BuildKind::Std` with the
/// command's other D-958 settings, shared by `run`, `test`, `plain` and
/// `check`. The profile is one of them, so std has one code per profile:
/// a release command's std records are release records, and its
/// evaluation module reads std's debug ones.
pub(crate) fn std_settings(command: &Settings) -> Settings {
    Settings {
        kind: BuildKind::Std,
        ..command.clone()
    }
}

/// Std module `module`'s code record key (`KeyKind::Code`), logged as
/// `code.std <module> hit|miss`, with positions on (D-1173):
/// [`std_code_key_at`].
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "plan §2.3's contract; tests call it")
)]
pub(crate) fn std_code_key(build: BuildId, module: &str, settings: &Settings) -> Key {
    std_code_key_at(build, module, settings, true)
}

/// Std module `module`'s code record key under `KeyKind::Code`: the build
/// ID, the tag `std-k1`, the module's path, `settings` (whose kind is
/// `std`) and the positions switch (D-1173), each field length-prefixed.
/// Std's masks are inferred over every std module (D-968), so they are a
/// function of the build ID and the settings, and no mask, callee or
/// identity enters the key (D-1264).
pub(crate) fn std_code_key_at(
    build: BuildId,
    module: &str,
    settings: &Settings,
    positions: bool,
) -> Key {
    Key::builder(KeyKind::Code, build)
        .str("std-k1")
        .str(module)
        .settings(settings)
        .bytes(&[u8::from(positions)])
        .finish()
}

/// The MIR options of std's one code in a build with `mir`: borrowing on
/// (D-968; it still needs `CHEBY_RC=perceus`, [`MirOptions::borrows`]),
/// whatever the build's own kind (`plain` included, D-978), and no reuse
/// sites (std records none, D-717).
pub(crate) const fn std_mir(mir: MirOptions) -> MirOptions {
    MirOptions {
        borrow: true,
        record_sites: false,
        ..mir
    }
}

/// Std lowered whole in a front end of its own, its masks inferred over
/// every std module as one inference unit (D-968, D-980): what a first use
/// computes, and what a build that lowers std itself takes its masks from.
pub(crate) struct WholeStd {
    /// Every std module's code unit, lowered whole (D-966), without masks
    /// and not counted, in build order.
    units: Vec<MirModule>,
    /// The masks written into them under borrowing, by def of std's own
    /// front end.
    by_def: borrow::Masks,
    /// The same masks of std's functions that borrow something, by module
    /// path and item, sorted.
    named: Vec<(String, String, BorrowMask)>,
    /// The constructors that std's `@std_initializer` and `@std_call_site`
    /// attributes name, by module path and item, sorted (D-1630).
    constructors: Vec<(String, String)>,
    /// Every std module's path, in build order.
    modules: Vec<String>,
    /// Every std module's front record but its blobs, in build order.
    fronts: Vec<StdFront>,
    /// Std's own front end, which checked every std module: the release
    /// profile optimizes std's units over its interfaces
    /// ([`release_std`]).
    checked: Arc<CheckedStd>,
}

/// Std checked whole in a front end of its own: what its native code, its
/// records and its code for `js` are lowered from.
pub(crate) struct CheckedStd {
    pub front: Frontend,
    pub sources: SourceMap,
}

/// [`CheckedStd`], computed on the first call of the process.
///
/// # Errors
///
/// An internal error when std does not check.
pub(crate) fn checked_std() -> Result<Arc<CheckedStd>, Ice> {
    static CHECKED: OnceLock<Result<Arc<CheckedStd>, String>> = OnceLock::new();
    CHECKED
        .get_or_init(|| {
            check_std()
                .map(Arc::new)
                .map_err(|e| e.ice_message().to_owned())
        })
        .clone()
        .map_err(Ice::new)
}

/// What a std module's front record holds (D-1262), made
/// from std's own front end: everything but the blobs' names, since the
/// interface artifact holds the store's build ID.
struct StdFront {
    /// The module's path.
    path: String,
    /// Its interface hash.
    interface: crate::cache::Hash128,
    /// Its interface's canonical encoding (D-953), and each encoded item's
    /// span in its own file.
    encoded: Vec<u8>,
    spans: Vec<Option<(u32, u32)>>,
    /// Its imports: std modules, each with its interface hash.
    imports: Vec<crate::cache::front::ImportKey>,
    /// Its native bindings, in item order.
    externals: Vec<crate::cache::front::External>,
    /// Its reference summaries in the walk's form (D-1178,
    /// `load_set::summarize`), which a command walks instead of std's THIR.
    references: Vec<crate::cache::front::ReferenceSummary>,
}

#[cfg_attr(not(test), expect(dead_code, reason = "read by tests only"))]
impl WholeStd {
    /// The masks of std's functions that borrow something, by module path
    /// and item, sorted.
    pub(crate) fn named(&self) -> &[(String, String, BorrowMask)] {
        &self.named
    }

    /// Every std module's path, in build order: what a first use parsed.
    pub(crate) fn modules(&self) -> &[String] {
        &self.modules
    }

    /// The constructors that std's `@std_initializer` and `@std_call_site`
    /// attributes name, by module path and item, sorted (D-1630).
    pub(crate) fn constructors(&self) -> &[(String, String)] {
        &self.constructors
    }
}

/// [`WholeStd`], computed once per process.
static WHOLE: OnceLock<Result<Arc<WholeStd>, String>> = OnceLock::new();

/// Std lowered whole and inferred as one unit ([`WholeStd`]), computed on
/// the first call of the process.
///
/// # Errors
///
/// An internal error when std does not check, lower or infer.
pub(crate) fn whole_std() -> Result<Arc<WholeStd>, Ice> {
    WHOLE
        .get_or_init(|| {
            compute_whole_std()
                .map(Arc::new)
                .map_err(|e| e.ice_message().to_owned())
        })
        .clone()
        .map_err(Ice::new)
}

/// The package of std's own front end: one module that imports every
/// shipped std module, like the std self-test's (D-542), so the front end
/// checks all of std (D-968), and nothing of the package is stored.
fn whole_std_package(
    sources: &mut SourceMap,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Package, Error> {
    const NAME: &str = "std_whole";
    let manifest_text = format!("name = \"{NAME}\"\nversion = \"0.0.0\"\n");
    let manifest_file = sources
        .add_file("cheby.toml", manifest_text.clone())
        .map_err(|_| Error::from(Ice::new("std's whole-std manifest")))?;
    let manifest = Manifest::parse(manifest_file, &manifest_text, diagnostics)
        .ok_or_else(|| Error::from(Ice::new("std's whole-std manifest does not parse")))?;
    let mut text = String::from("//! Imports every shipped std module (D-968, D-980).\n\n");
    for module in std_lib::STD_MODULES {
        let _ = writeln!(text, "import std::{}", module.path);
    }
    let hashes = crate::SourceHashes::of(text.as_bytes());
    let source = parse_file(sources, "src/main.cheby", text.into_bytes(), diagnostics)?;
    if source.has_syntax_errors {
        return Err(Ice::new("std's whole-std root module does not parse").into());
    }
    Ok(Package {
        dependencies: crate::dependencies::Dependencies::default(),
        root: PathBuf::new(),
        manifest,
        modules: vec![Module {
            path: ModulePath::root(NAME),
            source,
            hashes,
            parsed: true,
            syntax_diagnostics: Vec::new(),
        }],
    })
}

/// Checks every std module.
fn check_std() -> Result<CheckedStd, Error> {
    let mut sources = SourceMap::new();
    let mut diagnostics = Vec::new();
    let package = whole_std_package(&mut sources, &mut diagnostics)?;
    let front = frontend::run(
        package,
        frontend::Mode::Build,
        &mut sources,
        &mut diagnostics,
    )?;
    if diagnostics.iter().any(Diagnostic::is_error) {
        return Err(Ice::new("the standard library does not check").into());
    }
    Ok(CheckedStd { front, sources })
}

/// Lowers every std module whole and infers std's masks over all of them
/// (D-968).
fn compute_whole_std() -> Result<WholeStd, Error> {
    let checked = checked_std()?;
    let CheckedStd { front, sources } = &*checked;
    let std: Vec<ModuleId> = std_modules(front);
    let mut units = crate::backend::lower_whole(front, sources, &std)?;
    let mut masked = units.clone();
    let inferred = crate::borrowing::infer(front, &mut masked, &|unit, facts| {
        crate::backend::unit_masks_of(front, unit, facts)
    })?;
    let by_def = inferred.masks;
    let mut named = Vec::new();
    for unit in &masked {
        for f in &unit.functions {
            if let FnKey::Item(def) = f.key
                && !f.borrow.is_owned()
            {
                let name = unit.name(def)?;
                named.push((name.module.to_string(), name.item.to_string(), f.borrow));
            }
        }
    }
    named.sort();
    let constructors = attr_constructors(front, &std)?;
    // The units keep no mask: a build applies them only under borrowing.
    units.retain(|unit| matches!(unit.unit, UnitKind::Code(_)));
    let modules = std
        .iter()
        .map(|&m| front.modules.try_get(m).map(|info| info.path.to_string()))
        .collect::<Result<Vec<String>, Ice>>()?;
    let fronts = std
        .iter()
        .map(|&m| std_front_of(front, m))
        .collect::<Result<Vec<StdFront>, Ice>>()?;
    Ok(WholeStd {
        units,
        by_def,
        named,
        constructors,
        modules,
        fronts,
        checked: Arc::clone(&checked),
    })
}

/// Std's code in a release build with the `inline` lever (design T8, T9):
/// [`WholeStd`]'s units optimized as one build, std's modules inlining
/// each other's bodies ([`cheby_mir::export::optimize_build`]), and std's
/// release masks inferred over the optimized code as one inference unit
/// (D-968), so they describe the code std's release records hold. Std's
/// exports are its bodies that a package's units may inline, by name.
pub(crate) struct ReleaseStd {
    /// Every std module's code unit, optimized, without masks and not
    /// counted, in build order.
    units: Vec<MirModule>,
    /// The masks written into them under borrowing, by def of std's own
    /// front end.
    by_def: borrow::Masks,
    /// The same masks of std's functions that borrow something, by module
    /// path and item, sorted.
    named: Vec<(String, String, BorrowMask)>,
    /// The bodies a package's units may inline, by module path and item.
    exports: cheby_mir::export::PortableBodies,
    /// With the `consts` lever, std's scalar literal constants by path
    /// (`module::name`), sorted, with their values: what a package's
    /// release units fold of std's constants (design T10). Empty without
    /// the lever.
    literals: Vec<(String, cheby_mir::Const)>,
}

impl ReleaseStd {
    /// Std's scalar literal constants by path, sorted, with their values
    /// (empty without the `consts` lever).
    pub(crate) fn literals(&self) -> &[(String, cheby_mir::Const)] {
        &self.literals
    }

    /// The bodies a package's units may inline, by module path and item.
    pub(crate) const fn exports(&self) -> &cheby_mir::export::PortableBodies {
        &self.exports
    }

    /// The masks of std's release functions that borrow something, by
    /// module path and item, sorted.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests only"))]
    pub(crate) fn named(&self) -> &[(String, String, BorrowMask)] {
        &self.named
    }
}

/// [`ReleaseStd`] by release levers, computed once per process and levers.
type ReleaseByLevers = Vec<(ReleaseOptions, Result<Arc<ReleaseStd>, String>)>;

/// Std's release code under `levers` ([`ReleaseStd`]), computed on the
/// first call of the process with those levers from [`whole_std`]: the
/// levers change std's code as they change the package's.
///
/// # Errors
///
/// An internal error when std does not optimize or infer.
pub(crate) fn release_std(levers: ReleaseOptions) -> Result<Arc<ReleaseStd>, Ice> {
    static RELEASE: Mutex<ReleaseByLevers> = Mutex::new(Vec::new());
    let mut done = RELEASE
        .lock()
        .map_err(|_| Ice::new("std's release code was poisoned"))?;
    if let Some((_, found)) = done.iter().find(|(l, _)| *l == levers) {
        return found.clone().map_err(Ice::new);
    }
    let computed = whole_std()
        .and_then(|whole| compute_release_std(&whole, levers))
        .map(Arc::new)
        .map_err(|e| e.message().to_owned());
    done.push((levers, computed.clone()));
    drop(done);
    computed.map_err(Ice::new)
}

/// Optimizes std's units under `levers`, infers std's release masks over
/// them and takes their exports (design T8, T9). With the `consts` lever,
/// std's units first read its scalar literal constants of other std
/// modules as their values, and only those (design T10): folding std's
/// computed constants would make std's release code depend on an
/// evaluation.
fn compute_release_std(whole: &WholeStd, levers: ReleaseOptions) -> Result<ReleaseStd, Ice> {
    let front = &whole.checked.front;
    let budget = cheby_mir::inline::InlineBudget::DEFAULT;
    let mut units = whole.units.clone();
    let none = cheby_mir::export::PortableBodies::new();
    let (values, literals) = if levers.consts {
        std_literals(front)?
    } else {
        (cheby_mir::fold_consts::ConstValues::new(), Vec::new())
    };
    for unit in &mut units {
        cheby_mir::fold_consts::fold_unit(unit, &values);
    }
    // The exports as the layers found them: a function whose calls got
    // clones is exported as it was before (`cheby_mir::specialize`).
    let exports = crate::borrowing::with_build_defs(front, |defs| {
        let found = cheby_mir::export::optimize_build(
            &mut units,
            &|_| true,
            &none,
            defs,
            &budget,
            cheby_mir::inline::Passes::of(&levers, cheby_mir::Target::Native),
            &values,
            &crate::backend::each_in_parallel,
        )?;
        cheby_mir::export::portable_of(found, defs)
    })?;
    let mut masked = units.clone();
    let inferred = crate::borrowing::infer(front, &mut masked, &|unit, facts| {
        crate::backend::unit_masks_of(front, unit, facts)
    })?;
    let mut named = Vec::new();
    for unit in &masked {
        for f in &unit.functions {
            if let FnKey::Item(def) = f.key
                && !f.borrow.is_owned()
            {
                let name = unit.name(def)?;
                named.push((name.module.to_string(), name.item.to_string(), f.borrow));
            }
        }
    }
    named.sort();
    Ok(ReleaseStd {
        units,
        by_def: inferred.masks,
        named,
        exports,
        literals,
    })
}

/// Std's scalar literal constants (`cheby_mir::scalar_literal`), from
/// std's own front end `front`: by def, and by path (`module::name`, as
/// a build's constants are named), sorted.
pub(crate) fn std_literals(
    front: &Frontend,
) -> Result<
    (
        cheby_mir::fold_consts::ConstValues,
        Vec<(String, cheby_mir::Const)>,
    ),
    Ice,
> {
    let mut values = cheby_mir::fold_consts::ConstValues::new();
    let mut by_path = Vec::new();
    for module in std_modules(front) {
        let path = front.modules.try_get(module)?.path.to_string();
        let checked = front
            .checked(module)
            .ok_or_else(|| Ice::new(format!("std module `{path}` was not checked")))?;
        for c in &checked.thir.consts {
            let Some(value) = cheby_mir::scalar_literal(c, &front.globals) else {
                continue;
            };
            let item = checked
                .interface
                .item(c.def.index)
                .ok_or_else(|| Ice::new(format!("a constant of `{path}` has no item")))?;
            let name = front.globals.names.get(item.name);
            by_path.push((format!("{path}::{name}"), value.clone()));
            values.insert(c.def, value);
        }
    }
    by_path.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((values, by_path))
}

/// Whether std's code under `mir` is its release code ([`ReleaseStd`]):
/// a release build with the `inline` lever.
pub(crate) fn is_release(mir: MirOptions) -> bool {
    mir.release.is_some_and(|levers| levers.inline)
}

/// The functions of the std modules `std` that an `@std_initializer` or an
/// `@std_call_site` names as its constructor, by module path and item,
/// sorted (D-1630).
fn attr_constructors(front: &Frontend, std: &[ModuleId]) -> Result<Vec<(String, String)>, Ice> {
    let mut out = Vec::new();
    for &module in std {
        let path = front.modules.try_get(module)?.path.to_string();
        let checked = front
            .checked(module)
            .ok_or_else(|| Ice::new(format!("std module `{path}` was not checked")))?;
        for item in &checked.interface.items {
            let cheby_iface::ItemSig::Fn(sig) = &item.sig else {
                continue;
            };
            for name in [sig.initializer, sig.call_site].into_iter().flatten() {
                out.push((path.clone(), front.globals.names.get(name).to_owned()));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Std module `module`'s front record parts, from `front`, std's own front
/// end, which checked it from source.
fn std_front_of(front: &Frontend, module: ModuleId) -> Result<StdFront, Ice> {
    use crate::cache::Hash128;
    use crate::cache::front::{External, ImportKey};
    let info = front.modules.try_get(module)?;
    let path = info.path.to_string();
    let checked = front
        .checked(module)
        .ok_or_else(|| Ice::new(format!("std module `{path}` was not checked")))?;
    let file = info
        .file
        .ok_or_else(|| Ice::new(format!("std module `{path}` has no file")))?;
    let iface = &checked.interface;
    let hash = iface
        .hash
        .ok_or_else(|| Ice::new(format!("std module `{path}` has no interface hash")))?;
    let view = cheby_iface::DepView::new(&front.set, &checked.deps);
    let encoded = cheby_iface::encode(iface, &view, &front.modules, &front.globals)?;
    let spans = cheby_iface::encoded_order(iface, &front.globals)?
        .into_iter()
        .map(|index| {
            iface
                .item(index)
                .and_then(|item| item.span)
                .filter(|span| span.file == file)
                .map(|span| (span.range.start(), span.range.len()))
        })
        .collect();
    let at = usize::try_from(module.as_u32()).map_err(|_| Ice::new("module id overflow"))?;
    let mut imports = Vec::new();
    for target in front.import_targets.get(at).map_or(&[][..], Vec::as_slice) {
        imports.push(match target.module() {
            Some(m) => ImportKey::Module {
                path: front.modules.try_get(m)?.path.to_string(),
                hash: front
                    .set
                    .get(m)
                    .and_then(|i| i.hash)
                    .map(|h| Hash128(h.0))
                    .ok_or_else(|| {
                        Ice::new(format!("std's `{path}` imports a module without a hash"))
                    })?,
            },
            None => ImportKey::Unresolved,
        });
    }
    let mut externals = Vec::new();
    for (symbol, binding) in front.module_natives.get(at).map_or(&[][..], Vec::as_slice) {
        if binding.span.file != file {
            return Err(Ice::new(format!(
                "std's `{path}` binds `{symbol}` outside its file"
            )));
        }
        externals.push(External {
            symbol: symbol.to_string(),
            sig: binding.sig.clone(),
            span: (binding.span.range.start(), binding.span.range.len()),
        });
    }
    // The names a decoded interface holds: every item but the `priv` ones
    // (D-953), named as summaries name them.
    let visible: BTreeSet<String> = cheby_iface::encoded_order(iface, &front.globals)?
        .into_iter()
        .filter_map(|index| iface.item(index))
        .map(|item| {
            let name = front.globals.names.get(item.name);
            match item.parent.and_then(|p| iface.item(p)) {
                Some(parent) => format!("{}::{name}", front.globals.names.get(parent.name)),
                None => name.to_owned(),
            }
        })
        .collect();
    let references = walkable(&crate::load_set::summarize(front, module)?, &path, &visible);
    Ok(StdFront {
        path,
        interface: Hash128(hash.0),
        encoded,
        spans,
        imports,
        externals,
        references,
    })
}

/// Std module `path`'s summaries `entries` (the walk's form) as a command
/// walks them over decoded interfaces (D-1262). A decoded interface holds
/// no `priv` item (D-953), and `visible` lacks their names; `priv` is
/// module private, so no other module mentions one. A mention of one of
/// the module's own `priv` functions is replaced by that function's
/// mentions, recursively, in the order the walk meets them, each kept
/// once: its code is in the module's code record, and nothing else of it
/// is needed. A mention of a `priv` type's constructor is left out, since
/// its module is the walk's own. A mention of a `priv` constant stays: the
/// constant must be reached to be evaluated, and the front end adds it to
/// the module's decoded interface ([`add_private_constants`]). The `priv`
/// items' own entries stay, for the load set's closure and the walk from a
/// `priv` constant.
pub(crate) fn walkable(
    entries: &[crate::cache::front::ReferenceSummary],
    path: &str,
    visible: &BTreeSet<String>,
) -> Vec<crate::cache::front::ReferenceSummary> {
    use crate::cache::front::{ItemRef, MentionerKind};
    let hidden: BTreeMap<String, Vec<ItemRef>> = entries
        .iter()
        .filter(|e| e.kind == MentionerKind::Function)
        .filter(|e| !visible.contains(&e.item))
        .map(|e| (e.item.clone(), e.mentions.clone()))
        .collect();
    let constants: BTreeSet<&str> = entries
        .iter()
        .filter(|e| e.kind == MentionerKind::Constant)
        .map(|e| e.item.as_str())
        .collect();
    let expand = |mentions: &[ItemRef]| -> Vec<ItemRef> {
        let mut out = Vec::new();
        let mut kept = BTreeSet::new();
        let mut entered = BTreeSet::new();
        let mut stack: Vec<std::slice::Iter<'_, ItemRef>> = vec![mentions.iter()];
        while let Some(top) = stack.last_mut() {
            let Some(mention) = top.next() else {
                stack.pop();
                continue;
            };
            let own_hidden = mention.module == path
                && !visible.contains(&mention.item)
                && !constants.contains(mention.item.as_str());
            if own_hidden {
                // A `priv` function's mentions, or nothing for a `priv`
                // type's constructor.
                if let Some(inner) = hidden.get(&mention.item)
                    && entered.insert(mention.item.clone())
                {
                    stack.push(inner.iter());
                }
            } else if kept.insert(mention.clone()) {
                out.push(mention.clone());
            }
        }
        out
    };
    entries
        .iter()
        .map(|entry| crate::cache::front::ReferenceSummary {
            item: entry.item.clone(),
            kind: entry.kind,
            mentions: expand(&entry.mentions),
        })
        .collect()
}

/// Adds std module `iface`'s `priv` constants to its interface decoded from
/// its front record `record` (D-1262), after its items, so a build that
/// reads the record reaches and evaluates them as it does the module's
/// other constants: the record's summaries keep every mention of one
/// ([`walkable`]), and the module's code record holds its initializer and
/// its slot. A decoded interface holds no `priv` item (D-953), so each is
/// a constant entry of the record's summaries that the interface lacks.
/// Like a package hit's private items ([`crate::warm_keys::add_hidden`]),
/// it has no signature (`ItemSig::Error`, [`ModuleInterface::is_hidden`]):
/// a module that names it reports E0043 and is checked again with std from
/// source (D-1136), and E0078's range check, which reads a constant's type,
/// passes over it. Its span, where its diagnostics point, is its name's in
/// the module's text `text` (file `file`), the identifier after the
/// declaration's `priv const`: the record holds no span of a `priv` item,
/// and the build ID fixes std's text (D-957).
///
/// [`ModuleInterface::is_hidden`]: cheby_iface::ModuleInterface::is_hidden
///
/// # Errors
///
/// An internal error when the text declares no such constant or the
/// interface refuses the item.
pub(crate) fn add_private_constants(
    record: &FrontRecord,
    file: cheby_diag::FileId,
    text: &str,
    globals: &cheby_iface::Globals,
    iface: &mut cheby_iface::ModuleInterface,
) -> Result<(), Ice> {
    use crate::cache::front::MentionerKind;
    use cheby_iface::{DefKind, IfaceItem, ItemSig, Namespace, Vis};
    let mut spans: Option<BTreeMap<&str, cheby_diag::TextRange>> = None;
    for entry in &record.references {
        if entry.kind != MentionerKind::Constant {
            continue;
        }
        let name = globals.names.intern(&entry.item);
        if iface.lookup(Namespace::Value, name).is_some() {
            continue;
        }
        let found = spans.get_or_insert_with(|| private_constant_names(file, text));
        let range = *found.get(entry.item.as_str()).ok_or_else(|| {
            Ice::new(format!(
                "std's front record names a `priv` constant `{}` that its text does not declare",
                entry.item
            ))
        })?;
        iface.push_hidden(IfaceItem {
            name,
            kind: DefKind::Const,
            vis: Vis::Priv,
            parent: None,
            span: Some(cheby_diag::Span::new(file, range)),
            targets: cheby_package::Targets::ALL,
            deprecated: None,
            sig: ItemSig::Error,
        })?;
    }
    Ok(())
}

/// The name of each `priv` constant that `text` declares, with its range:
/// each lower-case identifier that follows the tokens `priv` and `const`,
/// trivia and line breaks between them aside. Only a top-level item can be
/// `priv`, and a string or a comment is one token, so nothing else matches.
pub(crate) fn private_constant_names(
    file: cheby_diag::FileId,
    text: &str,
) -> BTreeMap<&str, cheby_diag::TextRange> {
    use cheby_syntax::SyntaxKind;
    let lexed = cheby_syntax::lexer::lex(file, text);
    let tokens: Vec<usize> = (0..lexed.len())
        .filter(|&i| !lexed.kind(i).is_trivia() && lexed.kind(i) != SyntaxKind::NEWLINE)
        .collect();
    let mut out = BTreeMap::new();
    for window in tokens.windows(3) {
        if let [first, second, third] = *window
            && lexed.kind(first) == SyntaxKind::PRIV_KW
            && lexed.kind(second) == SyntaxKind::CONST_KW
            && lexed.kind(third) == SyntaxKind::LOWER_IDENT
        {
            out.entry(lexed.text(text, third))
                .or_insert_with(|| lexed.range(third));
        }
    }
    out
}

/// The std modules of `front`, in build order.
pub(crate) fn std_modules(front: &Frontend) -> Vec<ModuleId> {
    front
        .order
        .iter()
        .copied()
        .filter(|&m| {
            m != ModuleId::BUILTIN
                && front
                    .modules
                    .get(m)
                    .is_some_and(|info| info.package == PackageId::STD)
        })
        .collect()
}

/// Std's whole masks (D-968) by def of `front`, for the build's std units
/// that `front` lowers itself (`cheby build`, `CHEBY_DUMP_DIR`, a build
/// without a cache), found by name; a name `front` cannot see is skipped,
/// since only the units it lowers take masks from this.
///
/// # Errors
///
/// [`whole_std`]'s errors, and an internal error when a name cannot be
/// read.
pub(crate) fn std_masks_in(front: &Frontend) -> Result<borrow::Masks, Ice> {
    let whole = whole_std()?;
    let names: Vec<(&str, &str)> = whole
        .named
        .iter()
        .map(|(module, item, _)| (module.as_str(), item.as_str()))
        .collect();
    let found = crate::borrowing::with_build_defs(front, |defs| borrow::find_defs(&names, defs))?;
    let mut masks = borrow::Masks::new();
    for ((_, _, mask), def) in whole.named.iter().zip(found) {
        if let Some(def) = def {
            masks.insert(def, *mask);
        }
    }
    Ok(masks)
}

/// Std's release masks ([`ReleaseStd`]), as `exports` holds them, by def
/// of `front`, found by name: what a release build writes into its package
/// units, whose inlined std bodies may call std functions that borrow
/// (design T9, refining D-787 and D-968's rule that the package calls only
/// std's `pub` functions, which never borrow). A name `front` cannot see
/// is skipped: no unit of the build can call it.
///
/// # Errors
///
/// An internal error when a name cannot be read.
pub(crate) fn std_release_masks_in(
    front: &Frontend,
    exports: &StdExports,
) -> Result<borrow::Masks, Ice> {
    let names: Vec<(&str, &str)> = exports
        .named()
        .iter()
        .map(|(module, item, _)| (module.as_str(), item.as_str()))
        .collect();
    let found = crate::borrowing::with_build_defs(front, |defs| borrow::find_defs(&names, defs))?;
    let mut masks = borrow::Masks::new();
    for ((_, _, mask), def) in exports.named().iter().zip(found) {
        if let Some(def) = def {
            masks.insert(def, *mask);
        }
    }
    Ok(masks)
}

/// Std's release records under `mir` without a store (a command without a
/// cache), compiled once per process and options from [`ReleaseStd`]: a
/// release build takes std's code from records whether or not it has a
/// cache, so its package units, which inline std's bodies and call std's
/// functions with std's release masks, always meet the code those masks
/// describe.
///
/// # Errors
///
/// An internal error when std does not compile, or `modules` names no
/// std module.
pub(crate) fn release_records_in_process(
    modules: &[String],
    mir: MirOptions,
) -> Result<BTreeMap<String, CodeRecord>, Ice> {
    type Compiled = Arc<BTreeMap<String, CodeRecord>>;
    static DONE: Mutex<Vec<(MirOptions, Compiled)>> = Mutex::new(Vec::new());
    let _std = crate::phases::span(crate::phases::Phase::Std);
    let mut done = DONE
        .lock()
        .map_err(|_| Ice::new("std's release records were poisoned"))?;
    let all = if let Some((_, all)) = done.iter().find(|(m, _)| *m == mir) {
        Arc::clone(all)
    } else {
        let all = Arc::new(compile_whole(&*whole_std()?, mir)?);
        done.push((mir, Arc::clone(&all)));
        all
    };
    drop(done);
    modules
        .iter()
        .map(|module| {
            all.get(module)
                .cloned()
                .map(|record| (module.clone(), record))
                .ok_or_else(|| Ice::new(format!("std compiled no `{module}`")))
        })
        .collect()
}

/// Where std's records are read and written: the store, the lookup log
/// and whether lookups read (`CHEBY_DUMP_DIR` bypasses reads, D-965).
#[derive(Clone)]
pub(crate) struct StdStore<'a> {
    pub store: StoreShare,
    pub log: &'a CacheLog,
    pub reads: bool,
}

impl<'a> StdStore<'a> {
    /// `cache`'s store and log.
    pub(crate) fn of_cache(cache: &'a crate::Cache) -> Self {
        Self {
            store: cache.store.share(),
            log: &cache.log,
            reads: cache.reads,
        }
    }
}

/// What std's first use wrote ([`first_use`]): every std module's code
/// record and front record, by module path.
pub(crate) struct FirstUse {
    pub code: BTreeMap<String, CodeRecord>,
    pub fronts: BTreeMap<String, FrontRecord>,
}

/// Std's code records of `modules` (std module paths) under `settings`
/// (`BuildKind::Std`) and `mir` (std's, [`std_mir`]), each looked up and
/// logged as `code.std <module> hit|miss`. When one misses, std's first
/// use runs ([`first_use`]): every std module's record is compiled and
/// stored, and the records of `modules` come from it.
///
/// # Errors
///
/// An internal error when std cannot be compiled.
pub(crate) fn std_records(
    at: &StdStore<'_>,
    modules: &[String],
    settings: &Settings,
    mir: MirOptions,
) -> Result<BTreeMap<String, CodeRecord>, Ice> {
    let _std = crate::phases::span(crate::phases::Phase::Std);
    let build = at.store.build_id();
    let mut found = BTreeMap::new();
    let mut missed = false;
    for module in modules {
        let key = std_code_key_at(build, module, settings, mir.positions);
        let record = if at.reads {
            at.store
                .get_record(&key)
                .and_then(|bytes| crate::cache::seal::unseal_code(&bytes))
        } else {
            None
        };
        at.log.record("code.std", module, record.is_some());
        match record {
            Some(record) => {
                found.insert(module.clone(), record);
            }
            None => missed = true,
        }
    }
    if !missed {
        return Ok(found);
    }
    let mut all = first_use(at, settings, mir)?;
    let mut out = BTreeMap::new();
    for module in modules {
        let record = match found.remove(module) {
            Some(record) => record,
            None => all
                .code
                .remove(module)
                .ok_or_else(|| Ice::new(format!("std's first use compiled no `{module}`")))?,
        };
        out.insert(module.clone(), record);
    }
    Ok(out)
}

/// Std's first use (D-980), whichever command makes it
/// (D-1266): every std module checked, lowered whole
/// and inferred as one unit ([`whole_std`]), counted with `mir`, compiled
/// alone into its code record and stored under [`std_code_key_at`], and
/// its front record stored under [`std_front_key`] with its interface
/// artifact (D-1262), all behind the command (D-1138);
/// `parse.std <module>` is logged for each std module. A write that fails
/// is skipped: a later command misses (D-1129).
///
/// # Errors
///
/// An internal error when std does not compile.
pub(crate) fn first_use(
    at: &StdStore<'_>,
    settings: &Settings,
    mir: MirOptions,
) -> Result<FirstUse, Ice> {
    use crate::cache::Hash128;
    let _std = crate::phases::span(crate::phases::Phase::Std);
    let whole = whole_std()?;
    for module in &whole.modules {
        at.log.parsed_std(module);
    }
    let code = compile_whole(&whole, mir)?;
    let build = at.store.build_id();
    for (module, record) in &code {
        let key = std_code_key_at(build, module, settings, mir.positions);
        let _ = at
            .store
            .put_record(&key, &crate::cache::seal::seal_code(record));
    }
    // Std reports no diagnostics: every record names the blob of the front
    // end's three empty lists (`frontend.rs`'s `DIAGNOSTIC_LISTS`).
    let empty = crate::cache::replay::empty_blob(3);
    let _ = at.store.put_blob(&empty);
    let mut fronts = BTreeMap::new();
    for front in &whole.fronts {
        let artifact = cheby_iface::write_artifact(build.0, &front.encoded, &front.spans);
        let _ = at.store.put_blob(&artifact);
        let record = FrontRecord {
            interface: front.interface,
            artifact: Hash128::of(&artifact),
            diagnostics: Hash128::of(&empty),
            imports: front.imports.clone(),
            externals: front.externals.clone(),
            reads: Vec::new(),
            references: front.references.clone(),
            uses: crate::cache::front::UseSummary::default(),
        };
        let _ = at
            .store
            .put_record(&std_front_key(build, &front.path), &record.encode());
        fronts.insert(front.path.clone(), record);
    }
    Ok(FirstUse { code, fronts })
}

/// Every unit of `whole` with its masks when `mir` borrows, counted with
/// `mir` (D-718), compiled alone into its code record in a JIT of its own
/// (D-1217) that is dropped once the records are taken: by module path.
fn compile_whole(whole: &WholeStd, mir: MirOptions) -> Result<BTreeMap<String, CodeRecord>, Ice> {
    // A release build's std is optimized, its masks inferred over the
    // optimized code (design T9).
    let release = match mir.release {
        Some(levers) if is_release(mir) => Some(release_std(levers)?),
        Some(_) | None => None,
    };
    let (mut units, by_def) = match &release {
        Some(release) => (release.units.clone(), &release.by_def),
        None => (whole.units.clone(), &whole.by_def),
    };
    let counted: Vec<Result<(), Ice>> = units
        .par_iter_mut()
        .map(|unit| {
            if mir.borrows() {
                borrow::apply(unit, by_def)?;
            }
            cheby_mir::count_lowered_with(unit, &mir)
        })
        .collect();
    counted.into_iter().collect::<Result<(), Ice>>()?;
    let codegen = crate::backend::codegen_options(mir, false);
    let options = JitOptions {
        stub_unresolved: true,
        ..JitOptions::from_env()
    };
    let mut jit = Jit::configured(codegen, options).map_err(|e| Ice::new(e.to_string()))?;
    let batch: Vec<BatchUnit<'_>> = units.iter().map(BatchUnit::Mir).collect();
    let records = jit
        .compile_units(&batch, &BatchCx { test_ordinals: &[] })
        .map_err(|e| Ice::new(e.to_string()))?;
    let mut out = BTreeMap::new();
    for (unit, record) in units.iter().zip(records) {
        let record =
            record.ok_or_else(|| Ice::new(format!("std's `{}` gave no record", unit.path)))?;
        out.insert(unit.path.to_string(), record);
    }
    drop(jit);
    Ok(out)
}
