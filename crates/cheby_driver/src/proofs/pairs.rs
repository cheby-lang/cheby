//! The lines of proved pairs of a type and an interface (D-2577, D-2990 to
//! D-2992): what such a line rests on, and in which modules a build makes the
//! package of the pair without the checks that the proof makes needless.
//!
//! - A pair is an interface and a type without its arguments: a module's
//!   type meets an interface with one set of functions (§8.2), and they are
//!   proved for every type argument and every package of their bounds.
//! - A line rests on the interface with the ones it embeds, the type, the
//!   type's functions with their bodies, and all that these name (D-2991).
//! - It holds in the modules of the package whose file has it, and in every
//!   module when that package declares both the type and the interface
//!   (D-2993).

use std::collections::{BTreeMap, BTreeSet};

use cheby_iface::{DefId, DefKind, Ice, ItemSig, ModuleId, PackageId};
use cheby_mir::ProvedPairs;

use super::facts::unit;
use super::file::Pair;
use super::{
    Closure, ENCODING_VERSION, Error, Hasher, Of, Proof, Source, Target, VerifyLevel, in_build,
    line_hash,
};
use crate::frontend::Frontend;

/// Where the line of a pair holds.
#[derive(Debug, Default)]
pub(super) struct Scope {
    /// The packages whose modules make the package without its checks.
    packages: BTreeSet<PackageId>,
    everywhere: bool,
}

/// The pairs that hold, each an interface and a type.
pub(super) type Held = BTreeMap<(DefId, DefId), Scope>;

/// The interface `iface` and all that it embeds, directly or not.
pub(super) fn embedded(front: &Frontend, iface: DefId) -> Vec<DefId> {
    let mut out = vec![iface];
    let mut at = 0_usize;
    while let Some(&next) = out.get(at) {
        at = at.saturating_add(1);
        if let Some(ItemSig::Interface(def)) = sig(front, next) {
            for &embed in &def.embeds {
                if !out.contains(&embed) {
                    out.push(embed);
                }
            }
        }
    }
    out
}

fn sig(front: &Frontend, def: DefId) -> Option<&ItemSig> {
    front
        .set
        .get(def.module)
        .and_then(|iface| iface.item(def.index))
        .map(|item| &item.sig)
}

/// The path of `def` in this build; a builtin item's name alone.
pub(super) fn path_of(front: &Frontend, def: DefId) -> Option<String> {
    let item = front.set.get(def.module)?.item(def.index)?;
    let name = front.globals.names.get(item.name);
    if def.module == ModuleId::BUILTIN {
        return Some(name.to_owned());
    }
    Some(format!("{}::{name}", front.modules.get(def.module)?.path))
}

impl Hasher<'_> {
    /// The hash of the line of the pair of the interface `iface` and the type
    /// `ty` in the proof file of the package `home`, under `level` for
    /// `target`: `None` when the type does not have the functions.
    ///
    /// # Errors
    ///
    /// An internal error if a module's facts cannot be read.
    fn pair_in(
        &self,
        (iface, ty): (DefId, DefId),
        home: PackageId,
        level: VerifyLevel,
        target: Option<Target>,
    ) -> Result<Option<(String, Closure)>, Error> {
        Ok(self.pair_closure(iface, ty, home)?.map(|closure| {
            let hash = line_hash(
                ENCODING_VERSION,
                level,
                target,
                ("meets", 0),
                &closure.digest,
            );
            (hash, closure)
        }))
    }

    /// The line of the pair of the interface `iface` and the type `ty` in the
    /// root package's file, or in std's when both are std's, and its hash.
    ///
    /// # Errors
    ///
    /// As for [`Self::proof`].
    pub fn pair(
        &self,
        iface: DefId,
        ty: DefId,
        level: VerifyLevel,
        target: Option<Target>,
    ) -> Result<Option<(Pair, Proof)>, Error> {
        let front = self.front;
        let (Some(ty_path), Some(interface)) = (path_of(front, ty), path_of(front, iface)) else {
            return Ok(None);
        };
        let home = if self.is_std_pair(iface, ty) {
            Some(PackageId::STD)
        } else {
            self.package(&front.package_name)
        };
        let Some(home) = home else {
            return Ok(None);
        };
        let pair = Pair {
            ty: ty_path,
            interface,
        };
        Ok(self
            .pair_in((iface, ty), home, level, target)?
            .map(|(hash, closure)| {
                let definitions = closure.definitions;
                (pair, Proof { hash, definitions })
            }))
    }

    /// The package whose modules' paths start with `identity`.
    fn package(&self, identity: &str) -> Option<PackageId> {
        self.front
            .modules
            .iter()
            .find(|(_, info)| {
                let path = info.path.to_string();
                path.split("::").next() == Some(identity)
            })
            .map(|(_, info)| info.package)
    }

    /// What the proof of a pair rests on: the interface, the type and its
    /// functions with their bodies, and all that they name.
    fn pair_closure(
        &self,
        iface: DefId,
        ty: DefId,
        home: PackageId,
    ) -> Result<Option<Closure>, Ice> {
        let front = self.front;
        let (Some(ItemSig::Type(def)), Some(path)) = (sig(front, ty), path_of(front, ty)) else {
            return Ok(None);
        };
        // A builtin type has its functions in a module of std (§8.2).
        let functions = match &def.home {
            Some(home) => front.modules.find(home),
            None => Some(ty.module),
        };
        let Some(functions) = functions else {
            return Ok(None);
        };
        let mut roots = BTreeSet::new();
        let mut names = BTreeSet::new();
        for iface in embedded(front, iface) {
            let Some(module) = front.set.get(iface.module) else {
                return Ok(None);
            };
            let Some(item) = module.item(iface.index) else {
                return Ok(None);
            };
            let ItemSig::Interface(def) = &item.sig else {
                return Ok(None);
            };
            if iface.module != ModuleId::BUILTIN {
                let name = front.globals.names.get(item.name);
                roots.insert((iface.module, unit(DefKind::Interface, name)));
            }
            for &f in &def.fns {
                names.extend(module.item(f).map(|f| front.globals.names.get(f.name)));
            }
        }
        for name in names {
            roots.insert((functions, unit(DefKind::Fn, name)));
        }
        // A builtin type has no item of its own, so its name is hashed.
        let builtin = ty.module == ModuleId::BUILTIN;
        if !builtin {
            let name = path.rsplit("::").next().unwrap_or_default();
            roots.insert((ty.module, unit(DefKind::Type, name)));
        }
        self.close(&roots, home, Of::Pair(if builtin { &path } else { "" }))
    }

    /// The interfaces whose package a clause of the build hands on, without the
    /// entries that check it, with those that they embed: a call through one
    /// may be of a type that breaks its contract (D-2999).
    pub(super) fn handed(&self) -> Result<&BTreeSet<(ModuleId, String)>, Ice> {
        if let Some(found) = self.handed.get() {
            return Ok(found);
        }
        let front = self.front;
        let mut out = BTreeSet::new();
        for (module, _) in front.modules.iter() {
            let Some(own) = front.set.get(module) else {
                continue;
            };
            let has_clauses = |sig: &ItemSig| {
                matches!(sig, ItemSig::InterfaceFn(f) if f.contract.as_ref()
                    .is_some_and(|c| c.check.is_some() || c.ensures_check.is_some()))
            };
            if !own.items.iter().any(|item| has_clauses(&item.sig)) {
                continue;
            }
            let Some(facts) = self.facts(module)? else {
                continue;
            };
            for (index, item) in own.items.iter_enumerated() {
                if item.kind != DefKind::Interface {
                    continue;
                }
                // The checks are named `<Interface>$<fn>$<check>`.
                let checks = format!("c:{}$", front.globals.names.get(item.name));
                if !facts
                    .items
                    .iter()
                    .any(|(name, item)| item.hands_on && name.starts_with(&checks))
                {
                    continue;
                }
                for iface in embedded(front, DefId::new(module, index)) {
                    let found = front.set.get(iface.module);
                    if let Some(item) = found.and_then(|m| m.item(iface.index)) {
                        let name = front.globals.names.get(item.name);
                        out.insert((iface.module, unit(DefKind::Interface, name)));
                    }
                }
            }
        }
        Ok(self.handed.get_or_init(|| out))
    }

    /// The pair that the line `pair` of `source`'s file names in this build.
    pub(super) fn pair_at(&self, pair: &Pair, source: &Source) -> Option<(DefId, DefId)> {
        let find = |path: &str, wanted: fn(&ItemSig) -> bool| {
            let (module, name) = match path.rsplit_once("::") {
                Some((module, name)) => {
                    let module = in_build(module, source).unwrap_or_else(|| module.to_owned());
                    (self.module(&module)?, name)
                }
                None => (ModuleId::BUILTIN, path),
            };
            let iface = self.front.set.get(module)?;
            iface
                .items
                .iter_enumerated()
                .find(|(_, item)| {
                    wanted(&item.sig) && self.front.globals.names.get(item.name) == name
                })
                .map(|(index, _)| DefId::new(module, index))
        };
        let ty = find(&pair.ty, |sig| matches!(sig, ItemSig::Type(_)))?;
        let iface = find(&pair.interface, |sig| matches!(sig, ItemSig::Interface(_)))?;
        Some((iface, ty))
    }

    /// The hash that the line of the pair `of` in `source`'s file has for this
    /// code, and what its proof rests on.
    pub(super) fn pair_of(
        &self,
        of: (DefId, DefId),
        source: &Source,
        level: VerifyLevel,
        target: Option<Target>,
    ) -> Result<Option<(String, Closure)>, Error> {
        match self.package(&source.identity) {
            Some(home) => self.pair_in(of, home, level, target),
            None => Ok(None),
        }
    }

    /// Adds the pair `(iface, ty)`, whose line in `source`'s file holds, to
    /// `held`, with those of the interfaces that `iface` embeds: the type's
    /// functions keep their contracts too.
    pub(super) fn hold_pair(&self, (iface, ty): (DefId, DefId), source: &Source, held: &mut Held) {
        let Some(home) = self.package(&source.identity) else {
            return;
        };
        for of in embedded(self.front, iface) {
            let scope = held.entry((of, ty)).or_default();
            scope.packages.insert(home);
            scope.everywhere |= self.declares(home, of) && self.declares(home, ty);
        }
    }

    /// Whether std, with the language, declares both the interface and the
    /// type, so that the pair's line is in std's file (D-3042).
    #[must_use]
    pub fn is_std_pair(&self, iface: DefId, ty: DefId) -> bool {
        self.declares(PackageId::STD, iface) && self.declares(PackageId::STD, ty)
    }

    /// Whether the package `home` declares `def`. What the language declares
    /// is std's.
    fn declares(&self, home: PackageId, def: DefId) -> bool {
        if def.module == ModuleId::BUILTIN {
            return home == PackageId::STD;
        }
        let modules = &self.front.modules;
        modules.get(def.module).is_some_and(|i| i.package == home)
    }
}

/// The pairs of `held` for each module that may make a package of one: those
/// that hold in its package, of a type and an interface that it reads.
pub(super) fn by_module(front: &Frontend, held: &Held) -> BTreeMap<ModuleId, ProvedPairs> {
    let mut out = BTreeMap::new();
    if held.is_empty() {
        return out;
    }
    let package = |module: ModuleId| front.modules.get(module).map(|info| info.package);
    for (module, info) in front.modules.iter() {
        if info.package == PackageId::STD {
            continue;
        }
        let read = crate::js::memo::imported(front, module);
        let reads = |def: DefId| {
            def.module == module
                || def.module == ModuleId::BUILTIN
                || package(def.module) == Some(PackageId::STD)
                || read.contains(&def.module)
        };
        let pairs: Vec<(DefId, DefId)> = held
            .iter()
            .filter(|(_, scope)| scope.everywhere || scope.packages.contains(&info.package))
            .map(|(&pair, _)| pair)
            .filter(|&(iface, ty)| reads(iface) && reads(ty))
            .collect();
        if !pairs.is_empty() {
            out.insert(module, pairs.into_iter().collect());
        }
    }
    out
}
