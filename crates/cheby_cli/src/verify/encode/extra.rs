//! What the encoding says of the values that only the solver has (§13.14.5,
//! D-3030, D-3031), and of what every value of a type that holds itself meets
//! (D-3033).
//!
//! The values that only the solver has are the extra constructor of a type that
//! holds a list of itself ([`super::super::sorts`]), and the value of a `case`
//! none of whose arms gives one.

use super::{Encoder, Logic, Ty, Unsupported, not, sym};

/// The predicate of a type, whose definition waits for those of the types
/// around it, since they read each other.
#[derive(Debug)]
pub(super) struct Predicate {
    name: String,
    /// The parameter with its sort.
    param: String,
    body: String,
    /// The place in the stack of types of the outermost one that it reads.
    open: usize,
}

impl Encoder<'_> {
    /// Notes that the predicate being written reads `name`, which may wait for
    /// a type around both.
    pub(super) fn valid_reads(&mut self, name: Option<&str>) {
        let waits = self.valid_group.iter().find(|p| Some(&*p.name) == name);
        if let Some(waits) = waits {
            self.valid_open = self.valid_open.min(waits.open);
        }
    }

    /// Defines the predicate `name` of the type at `depth` in the stack, whose
    /// body reads the types from `open` on. Predicates that read each other are
    /// defined together: an element of a list in a type that holds the list
    /// meets what every value of the type meets (D-3033). A value is finite, so
    /// the definitions have one meaning for each.
    pub(super) fn valid_define(
        &mut self,
        name: String,
        param: String,
        body: Option<String>,
        depth: usize,
        open: usize,
    ) -> Option<String> {
        let body = match body.filter(|b| b != "true") {
            Some(body) => body,
            None if open == usize::MAX => return None,
            // Another predicate may read this one already.
            None => "true".to_owned(),
        };
        self.valid_group.push(Predicate {
            name: name.clone(),
            param,
            body,
            open,
        });
        if open < depth {
            self.valid_open = self.valid_open.min(open);
            return Some(name);
        }
        // Those that wait for a type outside this one were there before it.
        let first = self
            .valid_group
            .iter()
            .rposition(|p| p.open < depth)
            .map_or(0, |at| at.saturating_add(1));
        let group = self.valid_group.split_off(first);
        let define = if let [one] = group.as_slice() {
            let keyword = if open == usize::MAX {
                "define-fun"
            } else {
                "define-fun-rec"
            };
            format!("({keyword} {} {} Bool {})", one.name, one.param, one.body)
        } else {
            let heads: Vec<String> = group
                .iter()
                .map(|p| format!("({} {} Bool)", p.name, p.param))
                .collect();
            let bodies: Vec<&str> = group.iter().map(|p| p.body.as_str()).collect();
            format!(
                "(define-funs-rec ({}) ({}))",
                heads.join(" "),
                bodies.join(" ")
            )
        };
        self.decls.push(define);
        Some(name)
    }

    /// Says that `term`, a value of `ty` that the current path has, is one of
    /// the language. It is a fact of the path, as what a type says of its values
    /// is (D-2960), and no definition knows it: a closed term is one for the
    /// extra value too, so a proof that its recursion ends must not rest on
    /// this.
    pub(super) fn of_language(&mut self, term: &str, ty: Ty) {
        if self.def_depth == 0
            && let Ok(Some(extra)) = self.sorts.extra(ty)
        {
            self.fact(&not(&format!("((_ is {extra}) {term})")));
        }
    }

    /// Says it of the records that a pattern took apart, where it matches.
    pub(super) fn apart_are_of_language(&mut self) {
        for (term, ty) in std::mem::take(&mut self.apart) {
            self.of_language(&term, ty);
        }
    }

    /// The value of a `case` of type `ty` where no arm gives one: for a value
    /// whose arm panics, or for one that is none of the language. A closed term
    /// needs some value there, and it must be no arm's. With the last arm's, a
    /// call in that arm would be made for values that the arm does not match,
    /// for which nothing proved that the recursion ends, and `f(x) = f(x) + 1`
    /// contradicts everything (D-3031).
    pub(super) fn no_value(&mut self, ty: Ty) -> Result<String, Unsupported> {
        let sort = self.sorts.sort(ty)?;
        let name = sym(&format!("no value {}", self.sorts.display(ty)));
        if self.logic.insert(name.clone(), Logic::Done).is_none() {
            self.decls.push(format!("(declare-const {name} {sort})"));
        }
        Ok(name)
    }
}
