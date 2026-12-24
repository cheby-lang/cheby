//! Release records of the package's own modules (D-2590 to D-2594, plan
//! 6.1): what lets a release build lower, optimize and compile only the
//! units whose code changed, as a debug build does since K4c.
//!
//! A release unit's code depends on more than its debug code does. The
//! release passes copy the exported bodies of other units into it, and
//! they fold the values of the constants of every module it imports,
//! directly or not (D-1776, D-1782). So a package unit's release records
//! are keyed by three things, from which a build computes the unit's
//! **release identity** `R2`:
//!
//! - its **base** `B` ([`Release::base`]): the unit's code identity `C2`
//!   from the release flavor of its lowering hint (D-955), the levers that
//!   are off, and, for the unit's module and each module it imports,
//!   directly or not, its path, its interface hash and the folded values
//!   of its constants;
//! - its **reads** ([`Read`]): each function of another package unit that
//!   the release passes asked for, by module path and item, with how they
//!   asked ([`Ask`]: the inliner asks for a body it may copy, a clone for
//!   any body) and what they saw ([`Seen`]: nothing, an export the
//!   inliner may not copy, or the hash of the body's canonical bytes,
//!   [`cheby_mir::export::PortableBody::canonical`]). The release hint
//!   under `B` holds them;
//! - `R2` itself, the hash of `B` and the reads, which stands for `C2` in
//!   the unit's facts, masks and code keys ([`crate::borrowing`]) and keys
//!   its **exports record**: the unit's exports in canonical form, which a
//!   later unit of a build reads when this one is not optimized again.
//!
//! The package's units are resolved in steps by the depth of their module
//! in the import graph, a step for the code units of a depth and then one
//! for their tests units ([`steps`]), since a unit calls only functions of
//! the modules it imports, directly or not, and a tests unit those of its
//! own module too. In a step each unit whose hint names reads that the
//! units of the earlier steps still offer, and whose exports record is
//! there, is resolved: it is not lowered here, and the later steps read
//! its exports from the record. Every other unit is lowered, folded and
//! optimized, its reads recorded ([`View`]), and the later steps read its
//! fresh exports. A unit sees only the exports of earlier steps, whether
//! it is optimized in its step or later, after its facts, masks or code
//! record missed ([`Release::lower_late`]), so a unit's code is the same
//! whichever way it was made (D-264, D-972). Fresh exports take the
//! portable form a record keeps before any unit reads them, so a body
//! copied from a record and one copied fresh are the same (D-2592).
//!
//! Each lookup of a unit with a release identity is logged as
//! `release <module>[#tests] hit|miss` (D-973). A build without a cache,
//! one whose reads are bypassed (`CHEBY_DUMP_DIR`, D-965) or one that reads
//! no package record lowers and optimizes every unit, in the same steps.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};

use cheby_iface::{DefId, Ice, ModuleId};
use cheby_mir::borrow::UnitFacts;
use cheby_mir::export::{EncodedBodies, Exported, PortableBodies, PortableBody, PortableSource};
use cheby_mir::fold_consts::ConstValues;
use cheby_mir::inline::{Bodies, InlineBudget, Passes};
use cheby_mir::{Defs, MirModule, ReleaseOptions, UnitKind};
use cheby_package::Target;
use rayon::prelude::*;

use super::{At, Lowering};
use crate::borrowing::{FreshUnit, Plan, Planned, RecordSink};
use crate::cache::code_keys::{self, UnitPart};
use crate::cache::front::{sealed, unsealed};
use crate::cache::wire::{Reader, Writer};
use crate::cache::{BuildId, Hash128, Key, KeyKind, StoreShare};
use crate::frontend::Frontend;

/// A function's module path and item ([`cheby_mir::borrow::def_text`]).
type Name = (Box<str>, Box<str>);

/// A unit's exports after its release passes, and what they asked for.
type Optimized = (Vec<Exported>, Vec<(DefId, Ask)>);

/// How a unit's release passes asked for another unit's export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Ask {
    /// The inliner, for a body it may copy ([`Bodies::inline_body`]):
    /// of an export it may not copy, only that flag was read.
    Inline,
    /// A clone, for any body ([`Bodies::body`]).
    Body,
}

/// What a unit saw of an export it asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Seen {
    /// No unit of an earlier step offered it.
    Nothing,
    /// An export the inliner may not copy, asked for by the inliner.
    NotInline,
    /// The body, by the hash of its canonical bytes.
    Body(Hash128),
}

/// One read of a unit: a function of another package unit, how it was
/// asked for and what was seen.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Read {
    name: Name,
    ask: Ask,
    seen: Seen,
}

/// An export a unit of the build offers to the units of later steps.
#[derive(Clone, Copy, Debug)]
struct Offered {
    /// The hash of its canonical bytes.
    digest: Hash128,
    /// Whether the inliner may copy it ([`Exported::inline`]).
    inline: bool,
    /// The step of its unit.
    step: usize,
}

/// The exports the units of a build offer one another: fresh, by def, or
/// from exports records, by name, each imported the first time a unit
/// asks for it.
#[derive(Default)]
struct Shelf {
    offered: BTreeMap<Name, Offered>,
    fresh: BTreeMap<DefId, Arc<Exported>>,
    /// Each stored export's record, by name, as an index into `records`.
    stored: BTreeMap<Name, usize>,
    records: Vec<EncodedBodies>,
    /// The bodies imported so far, by def: from a record or from std. An
    /// import is a function of the body and the interfaces, so the order
    /// of the requests changes no result.
    imported: Mutex<BTreeMap<DefId, Option<Arc<Exported>>>>,
}

impl Shelf {
    /// What a unit of `step` sees of `name` when it asks as `ask`.
    fn seen(&self, name: &Name, ask: Ask, step: usize) -> Seen {
        match self.offered.get(name).filter(|o| o.step < step) {
            None => Seen::Nothing,
            Some(o) if ask == Ask::Inline && !o.inline => Seen::NotInline,
            Some(o) => Seen::Body(o.digest),
        }
    }
}

/// A unit's exports, ready for its record: each canonical body by name,
/// with whether the inliner may copy it.
type Canonical = BTreeMap<Name, (PortableBody, bool)>;

/// What the release records hold of one package unit.
#[derive(Debug, Default)]
struct UnitState {
    /// Its step.
    step: usize,
    /// Its reads, when the build optimized it.
    reads: Option<Vec<Read>>,
    /// Its exports, when the build optimized it.
    exports: Option<Canonical>,
}

/// A package's release units in one lowering (module docs).
pub(super) struct Release<'a> {
    front: &'a Frontend,
    defs: &'a Defs<'a>,
    levers: ReleaseOptions,
    consts: &'a ConstValues,
    std: &'a dyn PortableSource,
    /// Where the records go: `None` without a cache or package records.
    sink: Option<&'a RecordSink>,
    /// Whether hints and records are read.
    read: bool,
    /// The folded values of each package module's constants, encoded
    /// ([`cheby_mir::export::encode_folded`]), sorted by path.
    folded: BTreeMap<ModuleId, Vec<u8>>,
    /// The package modules each package module imports, directly or not.
    closures: Closures,
    shelf: Shelf,
    units: BTreeMap<(UnitPart, ModuleId), UnitState>,
}

/// The package modules each package module of a build imports, directly or
/// not, itself included, as one bit per module (D-3107). In a deep import
/// graph their number grows with the square of the build's modules, so a
/// list of their paths, hashed for each module, cost 290 million
/// instructions on the main thread at 400 modules.
struct Closures {
    /// The package modules, sorted by path. A module's place is its bit.
    modules: Vec<(String, ModuleId)>,
    /// Each module's set.
    sets: BTreeMap<ModuleId, Vec<u64>>,
    /// What a base holds of each of `modules` ([`Release::base`]), made
    /// with the first one.
    digests: OnceLock<Vec<Hash128>>,
}

impl Closures {
    /// The closures of the package modules of `jobs`. One that comes after
    /// the modules it imports, as in build order, is made of theirs.
    fn new(front: &Frontend, jobs: &[ModuleId]) -> Result<Self, Ice> {
        let mut modules = Vec::new();
        let count =
            u32::try_from(front.modules.len()).map_err(|_| Ice::new("module id overflow"))?;
        for module in (0..count).map(ModuleId::from_u32) {
            let info = front.modules.try_get(module)?;
            if info.package.has_records() {
                modules.push((info.path.to_string(), module));
            }
        }
        modules.sort();
        let places: BTreeMap<ModuleId, usize> = modules
            .iter()
            .enumerate()
            .map(|(place, &(_, module))| (module, place))
            .collect();
        let mut sets: BTreeMap<ModuleId, Vec<u64>> = BTreeMap::new();
        for &job in jobs {
            let mut set = vec![0_u64; modules.len().div_ceil(64)];
            let mut queue = vec![job];
            while let Some(next) = queue.pop() {
                let Some(&place) = places.get(&next) else {
                    continue;
                };
                let (Some(word), bit) = (set.get_mut(place / 64), 1_u64 << (place % 64)) else {
                    return Err(Ice::new("a package module without a place"));
                };
                if *word & bit != 0 {
                    continue;
                }
                if let Some(done) = sets.get(&next) {
                    for (word, more) in set.iter_mut().zip(done) {
                        *word |= more;
                    }
                    continue;
                }
                *word |= bit;
                let at =
                    usize::try_from(next.as_u32()).map_err(|_| Ice::new("module id overflow"))?;
                if let Some(targets) = front.import_targets.get(at) {
                    queue.extend(targets.iter().filter_map(|t| t.module()));
                }
            }
            if places.contains_key(&job) {
                sets.insert(job, set);
            }
        }
        Ok(Self {
            modules,
            sets,
            digests: OnceLock::new(),
        })
    }

    /// The digests of the modules in the closure of `module`, in the order
    /// of their paths, one after the other; `digest` makes one.
    fn digests(&self, module: ModuleId, digest: impl Fn(&str, ModuleId) -> Hash128) -> Vec<u8> {
        let digests = self.digests.get_or_init(|| {
            self.modules
                .iter()
                .map(|(path, module)| digest(path, *module))
                .collect()
        });
        let mut out = Vec::new();
        for (word, digests) in self
            .sets
            .get(&module)
            .into_iter()
            .flatten()
            .zip(digests.chunks(64))
        {
            for (bit, digest) in digests.iter().enumerate() {
                if word >> bit & 1 == 1 {
                    out.extend_from_slice(&digest.0);
                }
            }
        }
        out
    }
}

/// The inputs of a [`Release`].
pub(super) struct ReleaseInputs<'a> {
    pub front: &'a Frontend,
    pub defs: &'a Defs<'a>,
    pub levers: ReleaseOptions,
    /// The values the build folds ([`cheby_mir::fold_consts`]).
    pub consts: &'a ConstValues,
    /// The paths of the build's constants, by def.
    pub paths: BTreeMap<DefId, &'a str>,
    /// Std's exports.
    pub std: &'a dyn PortableSource,
    /// Where the records go, when the build reads and writes package
    /// records.
    pub sink: Option<&'a RecordSink>,
    /// Whether hints and records are read (`Reading::code`).
    pub read: bool,
}

impl<'a> Release<'a> {
    /// The release units of a lowering whose jobs are `jobs`' modules.
    pub(super) fn new(inputs: &ReleaseInputs<'a>, jobs: &[ModuleId]) -> Result<Self, Ice> {
        let front = inputs.front;
        let package = |m: ModuleId| {
            front
                .modules
                .get(m)
                .is_some_and(|info| info.package.has_records())
        };
        let mut by_module: BTreeMap<ModuleId, Vec<(String, cheby_mir::Const)>> = BTreeMap::new();
        for (&def, value) in inputs.consts {
            if !package(def.module) {
                continue;
            }
            let path = inputs
                .paths
                .get(&def)
                .ok_or_else(|| Ice::new("a folded constant without a path"))?;
            by_module
                .entry(def.module)
                .or_default()
                .push(((*path).to_owned(), value.clone()));
        }
        let folded = by_module
            .into_iter()
            .map(|(m, mut values)| {
                values.sort_by(|a, b| a.0.cmp(&b.0));
                (m, cheby_mir::export::encode_folded(&values))
            })
            .collect();
        let closures = Closures::new(front, jobs)?;
        Ok(Self {
            front,
            defs: inputs.defs,
            levers: inputs.levers,
            consts: inputs.consts,
            std: inputs.std,
            sink: inputs.sink,
            read: inputs.read && inputs.sink.is_some_and(|sink| sink.const_parts().2),
            folded,
            closures,
            shelf: Shelf::default(),
            units: BTreeMap::new(),
        })
    }

    /// Whether `module` is a module of the package or of a dependency,
    /// whose units have release records.
    fn is_package(&self, module: ModuleId) -> bool {
        self.front
            .modules
            .get(module)
            .is_some_and(|info| info.package.has_records())
    }

    /// The store, the build ID and the lookup log, with a cache.
    fn store(&self) -> Option<(&'a StoreShare, BuildId, &'a crate::cache::CacheLog)> {
        let (store, log, _) = self.sink?.const_parts();
        Some((store, store.build_id(), log))
    }

    /// The base `B` of the unit `part` of `module` whose code identity is
    /// `c2` (module docs): the key of its release hint.
    fn base(&self, part: UnitPart, module: ModuleId, c2: Key, build: BuildId) -> Key {
        let closure = self.closures.digests(module, |path, m| {
            let interface = self
                .sink
                .and_then(|sink| sink.interface(path))
                .unwrap_or(Hash128([0; 16]));
            Key::builder(KeyKind::RHint, build)
                .str("b2-module")
                .str(path)
                .hash(interface)
                .bytes(self.folded.get(&m).map_or(&[][..], Vec::as_slice))
                .finish()
                .hash()
        });
        Key::builder(KeyKind::RHint, build)
            .str("b2")
            .str(part.tag())
            .hash(c2.hash())
            .bytes(&[self.levers.off_bits()])
            .bytes(&closure)
            .finish()
    }

    /// The release identity `R2` of a unit whose base is `base` and whose
    /// reads are `reads` (module docs).
    fn identity_of(base: Key, reads: &[Read], build: BuildId) -> Key {
        Key::builder(KeyKind::Code, build)
            .str("r2")
            .hash(base.hash())
            .bytes(&encode_reads(reads))
            .finish()
    }

    /// The release identity of the unit `part` of `module`, which the
    /// build lowered and optimized, from its fresh code identity `c2`:
    /// what its facts, masks and code keys hold in place of `c2`
    /// ([`crate::borrowing::write_fresh`]).
    pub(super) fn identity(&self, part: UnitPart, module: ModuleId, c2: Key) -> Key {
        let Some((_, build, _)) = self.store() else {
            return c2;
        };
        let base = self.base(part, module, c2, build);
        let none = Vec::new();
        let reads = self
            .units
            .get(&(part, module))
            .and_then(|u| u.reads.as_ref())
            .unwrap_or(&none);
        Self::identity_of(base, reads, build)
    }

    /// Resolves the package units `parts` of `cx` step by step (module
    /// docs), each unit's code identity from `planned`, the release
    /// flavor of the units' lowering hints: gives the plan of the units it
    /// resolved, each with its release identity and its facts record when
    /// that hit, and the units it lowered and optimized, in the order of
    /// `parts`.
    pub(super) fn resolve(
        &mut self,
        cx: &Lowering<'_>,
        parts: &[At],
        planned: &Plan,
    ) -> Result<(Plan, Vec<(At, MirModule)>), Ice> {
        let steps = steps(cx, parts)?;
        let found: Vec<Result<(At, Option<Hint>), Ice>> = parts
            .par_iter()
            .map(|&at| Ok((at, self.hint(cx, at, planned)?)))
            .collect();
        let hints: BTreeMap<At, Option<Hint>> = found.into_iter().collect::<Result<_, Ice>>()?;
        // A unit without a hint is lowered whatever the steps offer, and
        // lowering reads no export. So these are lowered at once, in
        // parallel: in a deep import graph a step holds one unit (D-3107).
        let unknown: BTreeSet<At> = hints
            .iter()
            .filter(|(_, hint)| hint.is_none())
            .map(|(&at, _)| at)
            .collect();
        let mut early: BTreeMap<At, MirModule> = cx.lower(&unknown)?.into_iter().collect();
        let mut plan = Plan::new();
        let mut lowered: Vec<(At, MirModule)> = Vec::new();
        for (step, ats) in steps.iter().enumerate() {
            for &at in ats {
                self.units.insert(
                    (at.1, cx.module(at)?),
                    UnitState {
                        step,
                        ..UnitState::default()
                    },
                );
            }
            let found: Vec<Result<(At, Option<Stored>), Ice>> = ats
                .par_iter()
                .map(|&at| {
                    let hint = hints.get(&at).and_then(Option::as_ref);
                    Ok((at, self.lookup(cx, at, step, hint)?))
                })
                .collect();
            let mut late: BTreeSet<At> = BTreeSet::new();
            let mut units: Vec<(At, MirModule)> = Vec::new();
            let mut stored: Vec<(At, Stored)> = Vec::new();
            for result in found {
                match result? {
                    (at, Some(hit)) => stored.push((at, hit)),
                    (at, None) => match early.remove(&at) {
                        Some(unit) => units.push((at, unit)),
                        None => {
                            late.insert(at);
                        }
                    },
                }
            }
            units.extend(cx.lower(&late)?);
            units.sort_by_key(|&(at, _)| at);
            self.optimize(&mut units, true)?;
            for (at, hit) in stored {
                let module = cx.module(at)?;
                let at_key = (at.1, module);
                let facts = self.facts(hit.identity);
                if let Some(p) = planned.get(&at_key) {
                    plan.insert(
                        at_key,
                        Planned {
                            path: p.path.clone(),
                            hint: p.hint.clone(),
                            identity: Some(hit.identity),
                            facts,
                        },
                    );
                }
                self.shelf_stored(hit.exports, step);
            }
            for (at, _) in &units {
                let at_key = (at.1, cx.module(*at)?);
                if let Some(p) = planned.get(&at_key) {
                    plan.insert(
                        at_key,
                        Planned {
                            identity: None,
                            facts: None,
                            ..p.clone()
                        },
                    );
                }
            }
            lowered.extend(units);
        }
        Ok((plan, lowered))
    }

    /// The facts record under the release identity `identity`, when the
    /// build reads it and it hit.
    fn facts(&self, identity: Key) -> Option<UnitFacts> {
        let (store, build, _) = self.store()?;
        if !self.read {
            return None;
        }
        store
            .get_record(&code_keys::facts_key(identity, build))
            .and_then(|bytes| unsealed(&bytes).and_then(|b| UnitFacts::decode(b).ok()))
    }

    /// The release hint of the unit `at`: `None` for a unit that no cache
    /// can resolve, one without a store, reads, a code identity or a hint.
    fn hint(&self, cx: &Lowering<'_>, at: At, planned: &Plan) -> Result<Option<Hint>, Ice> {
        let Some((store, build, _)) = self.store() else {
            return Ok(None);
        };
        let module = cx.module(at)?;
        let Some(c2) = planned.get(&(at.1, module)).and_then(|p| p.identity) else {
            return Ok(None);
        };
        if !self.read {
            return Ok(None);
        }
        let base = self.base(at.1, module, c2, build);
        Ok(store
            .get_hint(&base)
            .and_then(|bytes| decode_reads(unsealed(&bytes)?))
            .map(|reads| Hint { base, reads }))
    }

    /// The exports record of the unit `at` of step `step`, whose release
    /// hint is `hint`, logged: `Some` when the hint's reads are what the
    /// earlier steps offer and the record is there.
    fn lookup(
        &self,
        cx: &Lowering<'_>,
        at: At,
        step: usize,
        hint: Option<&Hint>,
    ) -> Result<Option<Stored>, Ice> {
        let Some((store, build, log)) = self.store() else {
            return Ok(None);
        };
        let module = cx.module(at)?;
        let path = self.front.modules.try_get(module)?.path.to_string();
        let subject = match at.1 {
            UnitPart::Code => path,
            UnitPart::Tests => format!("{path}#tests"),
        };
        let found = hint
            .filter(|hint| {
                hint.reads
                    .iter()
                    .all(|r| self.shelf.seen(&r.name, r.ask, step) == r.seen)
            })
            .and_then(|hint| {
                let identity = Self::identity_of(hint.base, &hint.reads, build);
                let bytes = store.get_record(&exports_key(identity, build))?;
                let exports = decode_exports(unsealed(&bytes)?)?;
                Some(Stored { identity, exports })
            });
        log.record("release", &subject, found.is_some());
        Ok(found)
    }

    /// Puts the exports of a unit of `step` that came from its record on
    /// the shelf.
    fn shelf_stored(&mut self, exports: StoredExports, step: usize) {
        let at = self.shelf.records.len();
        for (name, inline) in exports.flags {
            let Some(bytes) = exports.bodies.body_bytes(&name) else {
                continue;
            };
            let digest = Hash128::of(bytes);
            self.shelf.offered.insert(
                name.clone(),
                Offered {
                    digest,
                    inline,
                    step,
                },
            );
            self.shelf.stored.insert(name, at);
        }
        self.shelf.records.push(exports.bodies);
    }

    /// Folds and, with the `inline` lever, optimizes each of `units`, a
    /// package unit lowered just now, as of its step: in parallel, the
    /// results taken in the order of `units` (D-264). Records each one's
    /// reads and exports and, with `shelve`, puts the exports on the shelf
    /// for the later steps.
    fn optimize(&mut self, units: &mut [(At, MirModule)], shelve: bool) -> Result<(), Ice> {
        let mut steps = Vec::with_capacity(units.len());
        for (_, unit) in units.iter() {
            let key = unit_key(unit)?;
            let step = self
                .units
                .get(&key)
                .map(|u| u.step)
                .ok_or_else(|| Ice::new("a release unit outside the build's steps"))?;
            steps.push((key, step));
        }
        let this: &Self = self;
        let done: Vec<Result<Optimized, Ice>> = units
            .par_iter_mut()
            .zip(&steps)
            .map(|((_, unit), &(_, step))| this.optimize_one(unit, step))
            .collect();
        for (result, (key, step)) in done.into_iter().zip(steps) {
            let (exports, asked) = result?;
            let reads = self.reads(asked, step)?;
            let canonical = self.canonical(exports, step, shelve)?;
            let state = self.units.entry(key).or_default();
            state.reads = Some(reads);
            state.exports = Some(canonical);
        }
        Ok(())
    }

    /// One unit folded and optimized as of `step`, with what its passes
    /// asked for.
    fn optimize_one(&self, unit: &mut MirModule, step: usize) -> Result<Optimized, Ice> {
        cheby_mir::fold_consts::fold_unit(unit, self.consts);
        if !self.levers.inline {
            return Ok((Vec::new(), Vec::new()));
        }
        let view = View {
            release: self,
            step,
            asked: Mutex::new(Vec::new()),
        };
        let exports = cheby_mir::export::optimize_unit(
            unit,
            &view,
            self.defs,
            &InlineBudget::DEFAULT,
            Passes::of(&self.levers, Target::Native),
        )?;
        let asked = view
            .asked
            .into_inner()
            .map_err(|_| Ice::new("a release unit's reads were poisoned"))?;
        Ok((exports, asked))
    }

    /// The reads of a unit of `step` that asked for `asked`: the
    /// functions of other package units, sorted, without duplicates.
    fn reads(&self, mut asked: Vec<(DefId, Ask)>, step: usize) -> Result<Vec<Read>, Ice> {
        asked.sort_unstable();
        asked.dedup();
        let mut out = Vec::with_capacity(asked.len());
        for (def, ask) in asked {
            if !self.is_package(def.module) {
                continue;
            }
            let name = cheby_mir::borrow::def_text(def, self.defs)?;
            let seen = self.shelf.seen(&name, ask, step);
            out.push(Read { name, ask, seen });
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// `exports`, fresh exports of a unit of `step`, in the portable form
    /// and canonical, and with `shelve` put on the shelf.
    fn canonical(
        &mut self,
        exports: Vec<Exported>,
        step: usize,
        shelve: bool,
    ) -> Result<Canonical, Ice> {
        let mut out = Canonical::new();
        for mut export in exports {
            export.to_portable_form();
            let inline = export.inline;
            let body = PortableBody::of(export.clone(), self.defs)?.canonical()?;
            let Some((module, item)) = body.name() else {
                continue;
            };
            let name: Name = (Box::from(module), Box::from(item));
            if shelve {
                let digest = Hash128::of(&cheby_mir::export::encode_body(&body));
                self.shelf.offered.insert(
                    name.clone(),
                    Offered {
                        digest,
                        inline,
                        step,
                    },
                );
                self.shelf.fresh.insert(export.def, Arc::new(export));
            }
            out.insert(name, (body, inline));
        }
        Ok(out)
    }

    /// Lowers, folds and optimizes the package units `parts` after the
    /// steps, each as of its own step, so it reads what it read there:
    /// units the steps resolved whose facts, masks or code record missed.
    pub(super) fn lower_late(
        &mut self,
        cx: &Lowering<'_>,
        parts: &BTreeSet<At>,
    ) -> Result<Vec<(At, MirModule)>, Ice> {
        let mut units = cx.lower(parts)?;
        self.optimize(&mut units, false)?;
        Ok(units)
    }

    /// Writes the release hint and the exports record of each unit of
    /// `fresh` that the build optimized (module docs), behind the command
    /// (D-1138). A record that is there already is compared, in a debug
    /// toolchain, with the fresh one (D-1131's pattern).
    pub(super) fn write(
        &self,
        fresh: &BTreeMap<(UnitPart, ModuleId), FreshUnit>,
    ) -> Result<(), Ice> {
        let Some((store, build, _)) = self.store() else {
            return Ok(());
        };
        let fresh: Vec<_> = fresh.iter().collect();
        let written: Vec<Result<(), Ice>> = fresh
            .par_iter()
            .map(|&(&(part, module), unit)| self.write_unit(store, build, part, module, unit))
            .collect();
        written.into_iter().collect()
    }

    /// Writes the release records of one fresh unit ([`Release::write`]).
    fn write_unit(
        &self,
        store: &StoreShare,
        build: BuildId,
        part: UnitPart,
        module: ModuleId,
        unit: &FreshUnit,
    ) -> Result<(), Ice> {
        let Some(state) = self.units.get(&(part, module)) else {
            return Ok(());
        };
        let (Some(reads), Some(exports)) = (&state.reads, &state.exports) else {
            return Ok(());
        };
        let base = self.base(part, module, unit.code, build);
        // A failed write is skipped (D-1129).
        let _ = store.put_hint(&base, &sealed(encode_reads(reads)));
        let key = exports_key(unit.identity, build);
        let payload = sealed(encode_exports(exports));
        match store.get_record(&key).filter(|_| self.read) {
            Some(bytes) => {
                if cfg!(debug_assertions) && bytes != payload {
                    let path = self.front.modules.try_get(module)?.path.to_string();
                    return Err(Ice::new(format!(
                        "the exports record of `{path}` ({}) differs from its fresh exports (D-2592, D-1131)",
                        part.tag()
                    )));
                }
            }
            None => {
                let _ = store.put_record(&key, &payload);
            }
        }
        Ok(())
    }
}

/// A unit's part and module.
fn unit_key(unit: &MirModule) -> Result<(UnitPart, ModuleId), Ice> {
    match unit.unit {
        UnitKind::Code(m) => Ok((UnitPart::Code, m)),
        UnitKind::Tests(m) => Ok((UnitPart::Tests, m)),
        UnitKind::Entries => Err(Ice::new("the entries unit is no release unit")),
    }
}

/// The release hint of a unit: its base and the reads stored under it.
struct Hint {
    base: Key,
    reads: Vec<Read>,
}

/// What a resolved unit's records gave.
struct Stored {
    identity: Key,
    exports: StoredExports,
}

/// The bodies a unit of a step offers the units of the later steps,
/// asked for by def ([`Bodies`]), with each request recorded.
struct View<'r, 'a> {
    release: &'r Release<'a>,
    step: usize,
    asked: Mutex<Vec<(DefId, Ask)>>,
}

impl View<'_, '_> {
    /// The export of `def` as of the view's step, recorded as asked for
    /// as `ask`.
    fn find(&self, def: DefId, ask: Ask) -> Option<Arc<Exported>> {
        let release = self.release;
        let kept = &release.shelf;
        if release.is_package(def.module) {
            if let Ok(mut asked) = self.asked.lock() {
                asked.push((def, ask));
            }
            let name = cheby_mir::borrow::def_text(def, release.defs).ok()?;
            kept.offered.get(&name).filter(|o| o.step < self.step)?;
            if let Some(body) = kept.fresh.get(&def) {
                return Some(Arc::clone(body));
            }
            let mut imported = kept.imported.lock().ok()?;
            if let Some(found) = imported.get(&def) {
                return found.clone();
            }
            let found = kept
                .stored
                .get(&name)
                .and_then(|&at| kept.records.get(at))
                .and_then(|bodies| bodies.import(&name, release.defs))
                .map(Arc::new);
            imported.insert(def, found.clone());
            return found;
        }
        if release.std.is_empty() {
            return None;
        }
        let mut imported = kept.imported.lock().ok()?;
        if let Some(found) = imported.get(&def) {
            return found.clone();
        }
        let found = cheby_mir::borrow::def_text(def, release.defs)
            .ok()
            .and_then(|name| release.std.import(&name, release.defs))
            .map(Arc::new);
        imported.insert(def, found.clone());
        found
    }
}

impl Bodies for View<'_, '_> {
    fn body(&self, def: DefId) -> Option<Arc<Exported>> {
        self.find(def, Ask::Body)
    }

    fn inline_body(&self, def: DefId) -> Option<Arc<Exported>> {
        self.find(def, Ask::Inline).filter(|e| e.inline)
    }

    fn consts(&self) -> &ConstValues {
        self.release.consts
    }
}

/// The steps of the package units `parts` of `cx` (module docs): the
/// code units of the modules of depth 0 in the import graph of the
/// build's package modules, then their tests units, then those of depth
/// 1, and so on; each step in the order of `parts`, empty steps left out
/// (D-2593).
fn steps(cx: &Lowering<'_>, parts: &[At]) -> Result<Vec<Vec<At>>, Ice> {
    let front = cx.front;
    let modules: BTreeSet<ModuleId> = cx.jobs.iter().map(|&(m, _)| m).collect();
    let mut depth: BTreeMap<ModuleId, usize> = BTreeMap::new();
    for &(root, _) in cx.jobs {
        // Depth first, with an explicit stack; imports are acyclic (§7.5.3),
        // and a module met again on the path counts as depth 0.
        let mut stack: Vec<(ModuleId, bool)> = vec![(root, false)];
        let mut on_path: BTreeSet<ModuleId> = BTreeSet::new();
        while let Some((m, expanded)) = stack.pop() {
            if depth.contains_key(&m) {
                continue;
            }
            let at = usize::try_from(m.as_u32()).map_err(|_| Ice::new("module id overflow"))?;
            let imports: Vec<ModuleId> = front.import_targets.get(at).map_or_default(|t| {
                t.iter()
                    .filter_map(|t| t.module())
                    .filter(|i| *i != m && modules.contains(i))
                    .collect()
            });
            if expanded {
                on_path.remove(&m);
                let d = imports
                    .iter()
                    .filter_map(|i| depth.get(i))
                    .map(|d| d.saturating_add(1))
                    .max()
                    .unwrap_or(0);
                depth.insert(m, d);
                continue;
            }
            on_path.insert(m);
            stack.push((m, true));
            for i in imports {
                if !depth.contains_key(&i) && !on_path.contains(&i) {
                    stack.push((i, false));
                }
            }
        }
    }
    let mut by_step: BTreeMap<(usize, UnitPart), Vec<At>> = BTreeMap::new();
    for &at in parts {
        let d = depth.get(&cx.module(at)?).copied().unwrap_or(0);
        by_step.entry((d, at.1)).or_default().push(at);
    }
    Ok(by_step.into_values().collect())
}

/// The key of the exports record of the unit whose release identity is
/// `identity`.
fn exports_key(identity: Key, build: BuildId) -> Key {
    Key::builder(KeyKind::RExport, build)
        .hash(identity.hash())
        .finish()
}

/// The version of the release hint's and the exports record's payloads.
const VERSION: u8 = 1;

/// The first bytes of an exports record's payload.
const MAGIC: &[u8; 4] = b"CBRE";

/// A release hint's payload before its seal: a version, then each read's
/// module path, item, how it was asked for (0 inline, 1 body) and what
/// was seen (0 nothing, 1 an export the inliner may not copy, 2 a body
/// and its hash).
fn encode_reads(reads: &[Read]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(VERSION);
    w.len(reads.len());
    for read in reads {
        w.str(&read.name.0);
        w.str(&read.name.1);
        w.u8(match read.ask {
            Ask::Inline => 0,
            Ask::Body => 1,
        });
        match read.seen {
            Seen::Nothing => w.u8(0),
            Seen::NotInline => w.u8(1),
            Seen::Body(digest) => {
                w.u8(2);
                w.raw(&digest.0);
            }
        }
    }
    w.finish()
}

/// What [`encode_reads`] wrote; `None` for anything else.
fn decode_reads(bytes: &[u8]) -> Option<Vec<Read>> {
    let mut r = Reader::new(bytes);
    if r.u8()? != VERSION {
        return None;
    }
    let n = r.len()?;
    let mut out = Vec::new();
    for _ in 0..n {
        let name: Name = (Box::from(r.str()?), Box::from(r.str()?));
        let ask = match r.u8()? {
            0 => Ask::Inline,
            1 => Ask::Body,
            _ => return None,
        };
        let seen = match r.u8()? {
            0 => Seen::Nothing,
            1 => Seen::NotInline,
            2 => Seen::Body(Hash128(r.array16()?)),
            _ => return None,
        };
        out.push(Read { name, ask, seen });
    }
    r.is_done().then_some(out)
}

/// The exports of a unit as its record gives them: whether the inliner
/// may copy each, by name, and the bodies, each decoded when a unit asks
/// for it.
struct StoredExports {
    flags: Vec<(Name, bool)>,
    bodies: EncodedBodies,
}

/// An exports record's payload before its seal: a magic, a version, each
/// export's name and whether the inliner may copy it (0 or 1), sorted by
/// name, then the bodies' bytes ([`cheby_mir::export::encode_bodies`]).
fn encode_exports(exports: &Canonical) -> Vec<u8> {
    let mut w = Writer::new();
    w.raw(MAGIC);
    w.u8(VERSION);
    w.len(exports.len());
    for ((module, item), (_, inline)) in exports {
        w.str(module);
        w.str(item);
        w.u8(u8::from(*inline));
    }
    let bodies: PortableBodies = exports
        .iter()
        .map(|(name, (body, _))| (name.clone(), body.clone()))
        .collect();
    w.raw(&cheby_mir::export::encode_bodies(&bodies));
    w.finish()
}

/// What [`encode_exports`] wrote, its bodies not decoded; `None` for
/// anything else.
fn decode_exports(bytes: &[u8]) -> Option<StoredExports> {
    let mut r = Reader::new(bytes);
    if r.take(MAGIC.len())? != MAGIC.as_slice() || r.u8()? != VERSION {
        return None;
    }
    let n = r.len()?;
    let mut flags = Vec::new();
    for _ in 0..n {
        let name: Name = (Box::from(r.str()?), Box::from(r.str()?));
        let inline = match r.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        flags.push((name, inline));
    }
    let start = bytes.len().checked_sub(r.rest_len())?;
    let bodies = EncodedBodies::read(bytes.get(start..)?.to_vec()).ok()?;
    let names: Vec<&Name> = bodies.names().collect();
    let same = names.len() == flags.len() && names.iter().zip(&flags).all(|(a, (b, _))| *a == b);
    same.then_some(StoredExports { flags, bodies })
}
