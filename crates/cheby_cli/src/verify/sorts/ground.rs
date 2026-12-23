//! The constructor that some datatypes have in the solver and not in the
//! language (§13.14.5, D-3030).
//!
//! Every value of a `type Tree { value: Int, kids: List<Tree> }` is built from
//! smaller ones, and `kids: []` ends that. The solver takes a sequence of trees
//! to need a tree, and refuses the type as one without values. So the type gets
//! one more constructor without fields, whose value is no value of Cheby.
//!
//! What that value may do to a proof:
//!
//! - A proof holds of more values than there are, which is sound. What a run
//!   has is a value of the language, and the encoder says so where a value
//!   comes from: that is a fact of the path, as an invariant is (D-2960).
//! - A definition is an equation for every value of the sort. So a definition
//!   that no run ends for the extra value would contradict everything. No proof
//!   that a recursion ends may leave the value out ([`Sorts::holds_extra`]).
//! - A counterexample with the value in it is none (`prove.rs`).
//!
//! A type that has no value in the language either, such as
//! `type Endless { next: Endless }`, gets none: a definition over it needs no
//! end, and the solver refuses the type.

use cheby_iface::{Ty, TyKind};

use super::super::smt::{self, sym};
use super::{SortKind, Sorts, Unsupported};

impl Sorts<'_> {
    /// Gives an extra constructor to the datatypes that need one, among those
    /// that are declared with all that they name. A group of types that refer to
    /// each other gets as few as it needs, and types of the program before those
    /// of std and tuples, whose constructors the models of std name.
    pub(super) fn ground(&mut self) {
        let is_datatype = |sorts: &Self, i: usize| sorts.infos.get(i).is_some_and(|s| s.datatype);
        let all = |has: &[bool], sorts: &Self| {
            (0..sorts.infos.len()).all(|i| !is_datatype(sorts, i) || has.get(i) == Some(&true))
        };
        if all(&self.with_values(false), self) {
            return;
        }
        let valued = self.with_values(true);
        for group in self.components() {
            loop {
                let grounded = self.with_values(false);
                let next = group
                    .iter()
                    .copied()
                    .filter(|&i| {
                        is_datatype(self, i)
                            && valued.get(i) == Some(&true)
                            && grounded.get(i) == Some(&false)
                    })
                    .min_by_key(|&i| (!self.is_own(i), i));
                let Some(info) = next.and_then(|i| self.infos.get_mut(i)) else {
                    break;
                };
                info.extra = Some(sym(&format!(
                    "{}{}",
                    info.smt.trim_matches('|'),
                    smt::EXTRA
                )));
            }
        }
    }

    /// Which sorts have a value: the least answer that their constructors
    /// give. The solver takes a sequence to need an element, and with `empty`
    /// it does not.
    fn with_values(&self, empty: bool) -> Vec<bool> {
        let mut has = vec![false; self.infos.len()];
        loop {
            let mut changed = false;
            for (i, info) in self.infos.iter().enumerate() {
                let of = |ty: Ty| {
                    let at = self.by_ty.get(&ty);
                    at.and_then(|&at| has.get(at)).copied().unwrap_or(false)
                };
                let now = match &info.kind {
                    SortKind::Adt(ctors) => {
                        info.extra.is_some()
                            || ctors.iter().any(|c| c.fields.iter().all(|f| of(f.ty)))
                    }
                    SortKind::Seq(elem) => empty || of(*elem),
                    SortKind::Int { .. }
                    | SortKind::Bool
                    | SortKind::Str
                    | SortKind::Float { .. }
                    | SortKind::Opaque => true,
                };
                if now && let Some(slot) = has.get_mut(i).filter(|has| !**has) {
                    *slot = true;
                    changed = true;
                }
            }
            if !changed {
                return has;
            }
        }
    }

    /// Whether the datatype `at` is a type of the program, not one of std or a
    /// tuple.
    fn is_own(&self, at: usize) -> bool {
        // One type has this place, so the order of the map does not matter.
        self.by_ty.iter().any(|(&ty, &i)| {
            i == at
                && matches!(
                    self.program.kind(ty),
                    TyKind::Named { def, .. } if !self.program.is_std(*def)
                )
        })
    }

    /// The constructor of `ty`'s sort whose value is none of the language.
    ///
    /// # Errors
    ///
    /// As [`Self::sort`].
    pub(crate) fn extra(&mut self, ty: Ty) -> Result<Option<String>, Unsupported> {
        let at = self.known(ty)?;
        Ok(self.infos.get(at).and_then(|info| info.extra.clone()))
    }

    /// Whether a value of `ty`'s sort may hold one that is none of the language,
    /// at any depth, inside a `Map` or a `Set` too.
    pub(crate) fn holds_extra(&mut self, ty: Ty) -> bool {
        let mut seen = Vec::new();
        let mut work = vec![ty];
        while let Some(ty) = work.pop() {
            if seen.contains(&ty) {
                continue;
            }
            seen.push(ty);
            // A type that has no sort is in no proof.
            if !matches!(self.extra(ty), Ok(None)) {
                return true;
            }
            match self.kind(ty) {
                Ok(SortKind::Seq(elem)) => work.push(elem),
                Ok(SortKind::Adt(ctors)) => {
                    work.extend(ctors.iter().flat_map(|c| c.fields.iter().map(|f| f.ty)));
                }
                Ok(SortKind::Opaque) => {
                    if let TyKind::Named { args, .. } = self.program.kind(ty) {
                        work.extend(args.iter().copied());
                    }
                }
                Ok(
                    SortKind::Int { .. } | SortKind::Bool | SortKind::Str | SortKind::Float { .. },
                )
                | Err(_) => {}
            }
        }
        false
    }
}
