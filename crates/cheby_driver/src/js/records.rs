//! The records of a JS build (js-backend.md §1): the package's modules are
//! lowered and emitted, and std's come from the cache.
//!
//! A module's record depends on the module alone, and names every item of
//! another module by its path. So std's records are made once, from std's own
//! front end and with its constants, and serve every program.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use cheby_diag::SourceMap;
use cheby_iface::{DefId, DefKind, Ice, ModuleId};
use cheby_js::record::Record;
use cheby_mir::export::Exported;
use cheby_mir::fold_consts::ConstValues;
use cheby_mir::{Defs, MirModule, MirOptions, ReleaseOptions, Target};
use rayon::prelude::*;

use super::consts;
use super::units::{self, Part};
use crate::backend::{checked, optimize_release, view_of};
use crate::cache::front::{sealed, unsealed};
use crate::cache::wire::{Reader, Writer};
use crate::cache::{BuildId, BuildKind, Key, KeyKind, StoreShare};
use crate::frontend::Frontend;
use crate::std_cache::{
    CheckedStd, StdExports, checked_std, is_release, std_literals, std_modules,
};

/// The record of `part` of `module`.
///
/// # Errors
///
/// An [`Ice`] if the module does not lower or its unit is not emitted.
pub(crate) fn record_of(
    front: &Frontend,
    sources: &SourceMap,
    module: ModuleId,
    part: &Part<'_>,
    mir: &MirOptions,
) -> Result<Record, Ice> {
    let unit = units::lower(front, sources, module, part, mir)?;
    emit(front, Some(module), &checked(front, module)?.deps, &unit)
}

/// Emits `unit`, which is of `module` and reads the interfaces of `reads`.
pub(crate) fn emit(
    front: &Frontend,
    module: Option<ModuleId>,
    reads: &[ModuleId],
    unit: &MirModule,
) -> Result<Record, Ice> {
    let deps = view_of(front, reads, None);
    let names = Defs {
        own: module.and_then(|module| front.set.get(module)),
        deps: &deps,
        modules: &front.modules,
        globals: &front.globals,
    };
    cheby_js::emit(unit, &names)
}

/// The record of `module` in the program that evaluates constants through
/// the JS back end (D-2448): its code with the initializers of its
/// constants, which reads the constants of `lazy`'s modules through their
/// slots.
///
/// # Errors
///
/// An [`Ice`] if the module was not checked or does not lower.
pub(crate) fn evaluating_record(
    front: &Frontend,
    sources: &SourceMap,
    module: ModuleId,
    lazy: &BTreeSet<ModuleId>,
    mir: &MirOptions,
) -> Result<Record, Ice> {
    let unit = units::lower(front, sources, module, &Part::Initializers, mir)?;
    let reads = &checked(front, module)?.deps;
    let deps = view_of(front, reads, None);
    let names = Defs {
        own: front.set.get(module),
        deps: &deps,
        modules: &front.modules,
        globals: &front.globals,
    };
    cheby_js::emit_evaluating(&unit, &names, lazy)
}

/// The constants of `module` that exist on `js`.
pub(crate) fn constants(front: &Frontend, module: ModuleId) -> Result<Vec<DefId>, Ice> {
    let own = front
        .set
        .get(module)
        .ok_or_else(|| Ice::new(format!("module {module:?} has no interface")))?;
    Ok(own
        .items
        .iter_enumerated()
        .filter(|(_, item)| item.kind == DefKind::Const && item.targets.contains(Target::Js))
        .map(|(index, _)| DefId { module, index })
        .collect())
}

/// Emits the units of several modules that inline each other's functions,
/// as a release build does (D-2284): counted after that, with `mir`.
///
/// # Errors
///
/// An [`Ice`] if a unit is not emitted.
pub(crate) fn of_optimized(
    front: &Frontend,
    units: Vec<(ModuleId, MirModule)>,
    mir: &MirOptions,
) -> Result<Vec<Record>, Ice> {
    // A unit names what the functions that it inlined name.
    let mut all = front.order.clone();
    all.sort_unstable();
    units
        .into_par_iter()
        .map(|(module, mut unit)| {
            cheby_mir::count_lowered_with(&mut unit, &mir.for_js())?;
            emit(front, Some(module), &all, &unit)
        })
        .collect()
}

/// What a build takes from std.
pub(crate) struct Std {
    /// The records of the std modules that it asked for.
    pub records: Vec<Record>,
    /// For a release build: the functions of std that it may inline.
    pub exports: Option<Arc<StdExports>>,
}

/// All of std: its records by module path, the module's own and then its
/// constants, and a release build's exports.
struct Whole {
    records: BTreeMap<String, Vec<Record>>,
    exports: Option<Arc<StdExports>>,
}

/// The std modules `paths` for a build with `mir`, from the cache when it
/// has them all. A first use computes and stores every std module.
///
/// # Errors
///
/// An [`Ice`] when std does not compile for `js`.
pub(crate) fn of_std(
    paths: &[String],
    cache: Option<(&StoreShare, bool)>,
    mir: &MirOptions,
) -> Result<Std, Ice> {
    let mut settings = crate::borrowing::settings(BuildKind::Std, *mir);
    // A JS record is the same on every host that makes it, so a browser
    // reads the records that a native `cheby` stored (the playground spike).
    "js".clone_into(&mut settings.target);
    let key = |build: BuildId, part: &str, path: &str| {
        Key::builder(KeyKind::Code, build)
            .str(part)
            .str(path)
            .settings(&settings)
            .finish()
    };
    let record = |build, path: &str| key(build, "js-std", path);
    let exports = |build| key(build, "js-std-exports", "");
    if let Some((store, true)) = cache {
        let build = store.build_id();
        let records: Option<Vec<Vec<Record>>> = paths
            .par_iter()
            .map(|path| decode(&store.get_record(&record(build, path))?))
            .collect();
        let found = if is_release(*mir) {
            store
                .get_record(&exports(build))
                .and_then(|bytes| StdExports::decode(unsealed(&bytes)?))
                .map(|found| Some(Arc::new(found)))
        } else {
            Some(None)
        };
        if let (Some(records), Some(exports)) = (records, found) {
            return Ok(Std {
                records: records.into_iter().flatten().collect(),
                exports,
            });
        }
    }
    let all = computed(mir)?;
    if let Some((store, _)) = cache {
        let build = store.build_id();
        let put = |key: &Key, payload: &[u8]| {
            store
                .put_record(key, payload)
                .map_err(|e| Ice::new(format!("cannot write the cache: {e}")))
        };
        all.records
            .par_iter()
            .try_for_each(|(path, records)| put(&record(build, path), &encode(records)))?;
        if let Some(found) = &all.exports {
            put(&exports(build), &sealed(found.encode()))?;
        }
    }
    let mut records = Vec::new();
    for path in paths {
        let found = all
            .records
            .get(path)
            .ok_or_else(|| Ice::new(format!("`{path}` is no module of std")))?;
        records.extend(found.iter().cloned());
    }
    Ok(Std {
        records,
        exports: all.exports.clone(),
    })
}

/// [`Whole`] std by options, computed once per process.
fn computed(mir: &MirOptions) -> Result<Arc<Whole>, Ice> {
    static DONE: Mutex<Vec<(MirOptions, Arc<Whole>)>> = Mutex::new(Vec::new());
    let mut done = DONE
        .lock()
        .map_err(|_| Ice::new("std's JS records were poisoned"))?;
    if let Some((_, found)) = done.iter().find(|(m, _)| m == mir) {
        return Ok(Arc::clone(found));
    }
    let whole = Arc::new(compute(&*checked_std()?, mir)?);
    done.push((*mir, Arc::clone(&whole)));
    drop(done);
    Ok(whole)
}

/// Lowers and emits every std module, and evaluates std's constants.
fn compute(std: &CheckedStd, mir: &MirOptions) -> Result<Whole, Ice> {
    let CheckedStd { front, sources } = std;
    let modules = std_modules(front);
    let (own, exports) = if let Some(levers) = mir.release.filter(|levers| levers.inline) {
        let mut units = units::lower_all(front, sources, &modules)?;
        let (values, literals) = if levers.consts {
            std_literals(front)?
        } else {
            (ConstValues::new(), Vec::new())
        };
        let found = optimize(front, &mut units, None, levers, &values)?;
        let bodies = crate::borrowing::with_build_defs(front, |defs| {
            cheby_mir::export::portable_of(found, defs)
        })?;
        let units = modules.iter().copied().zip(units).collect();
        let exports = StdExports::of_js(bodies, literals);
        (of_optimized(front, units, mir)?, Some(Arc::new(exports)))
    } else {
        let own = modules
            .par_iter()
            .map(|&module| record_of(front, sources, module, &Part::Code, mir))
            .collect::<Result<Vec<_>, Ice>>()?;
        (own, None)
    };
    let mut records: BTreeMap<String, Vec<Record>> = own
        .into_iter()
        .map(|record| (record.module.to_string(), vec![record]))
        .collect();
    let mut wanted = Vec::new();
    for &module in &modules {
        wanted.extend(constants(front, module)?);
    }
    let evaluated = consts::evaluate(front, sources, &consts::starts(&wanted), *mir)?
        .map_err(|_| Ice::new("a constant of std does not evaluate"))?;
    for record in consts::records(front, &wanted, &evaluated, &|_| false, None)? {
        records
            .entry(record.module.to_string())
            .or_default()
            .push(record);
    }
    Ok(Whole { records, exports })
}

/// Runs the passes of a release build over `units`, which inline each
/// other's functions and those of `std`, and gives what they export.
///
/// # Errors
///
/// An [`Ice`] for malformed MIR.
pub(crate) fn optimize(
    front: &Frontend,
    units: &mut [MirModule],
    std: Option<&StdExports>,
    levers: ReleaseOptions,
    values: &ConstValues,
) -> Result<Vec<Exported>, Ice> {
    for unit in &mut *units {
        cheby_mir::fold_consts::fold_unit(unit, values);
    }
    optimize_release(
        front,
        units,
        std.is_some(),
        std,
        (levers, Target::Js),
        values,
    )
}

/// The payload of one module's records.
pub(crate) fn encode(records: &[Record]) -> Vec<u8> {
    let mut w = Writer::new();
    w.len(records.len());
    for record in records {
        let bytes = record.encode();
        w.len(bytes.len());
        w.raw(&bytes);
    }
    sealed(w.finish())
}

/// The records of a payload, or `None` when it is damaged.
pub(crate) fn decode(payload: &[u8]) -> Option<Vec<Record>> {
    let mut r = Reader::new(unsealed(payload)?);
    let records = (0..r.len()?)
        .map(|_| {
            let len = r.len()?;
            Record::decode(r.take(len)?).ok()
        })
        .collect::<Option<Vec<_>>>()?;
    r.is_done().then_some(records)
}
