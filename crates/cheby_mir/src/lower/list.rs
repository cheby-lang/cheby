//! List literals and spreads (D2, D-157).
//!
//! `[]` is the runtime's static empty list. Otherwise the items are
//! evaluated left to right (§5.13) into one accumulator, and the result is
//! built from three helpers that take the accumulator owned and update it
//! in place when it is unique (F3): `list_push` adds an element (as a
//! uniform word) at the end, `list_prepend` adds one at the front, and
//! `list_append` adds a spread's elements at the end.
//!
//! - A leading spread is the accumulator itself, so `[..found, item]`
//!   pushes onto `found` without copying when `found` is not used again.
//! - Up to [`PREPEND_MAX`] elements before the first spread are held
//!   until that spread is evaluated and then prepended onto it, the last
//!   first: `[a, b, ..xs]` evaluates `a`, `b` and `xs`, then prepends
//!   `b` and `a` onto `xs`, in place when `xs` is not used again. More
//!   elements than that, or elements with no spread after them, are
//!   pushed onto the empty list as they come, so a literal holds at most
//!   [`PREPEND_MAX`] values besides its accumulator.
//! - Every other element is pushed and every other spread appended.
//!
//! So a literal of `n` elements makes one list, not `n`. A large literal
//! continues in continuations that take the accumulator (D-780,
//! `split.rs`); held elements are pushed onto the empty list first, so a
//! cut always passes one list.

use cheby_diag::Span;
use cheby_iface::{Ice, Ty};
use cheby_types::thir::ListItem;

use crate::ir::{Const, Operand, RuntimeFn, Rvalue};
use crate::lower::body::BodyCx;
use crate::lower::split::Items;
use crate::repr::Repr;

/// The most elements before a list literal's first spread that are held
/// and prepended onto it. Each one held is a value alive until the spread
/// is evaluated, with a release on every unwind edge before it; real code
/// conses one or two.
pub(crate) const PREPEND_MAX: usize = 8;

impl BodyCx<'_, '_> {
    /// A list literal of type `ty`, items in order.
    pub(super) fn list(
        &mut self,
        items: &[ListItem],
        _ty: Ty,
        span: Span,
    ) -> Result<Option<Operand>, Ice> {
        let (chain, acc, held) = match self.list_fold(items, lead(items), span)? {
            Folded::Items { chain, acc, held } => (*chain, acc, held),
            Folded::Diverged(value) => return Ok(value),
        };
        // Only a literal that ends in its first spread holds elements,
        // and that spread took them.
        if !held.is_empty() {
            return Err(Ice::new(
                "list elements held past the literal's first spread",
            ));
        }
        let value = acc.unwrap_or(Operand::Const(Const::EmptyList));
        self.split_finish(chain, Some(value))
    }

    /// The items of a list literal before its last item, a spread that is
    /// the hole of a call modulo cons (D-2248): the accumulator built from
    /// them, if any, and the elements before the first spread held for it,
    /// as [`BodyCx::list`] holds them. `None` when an item diverged. A
    /// literal cut into continuations (D-780) gives its accumulator back
    /// to the function that holds it, so the hole is lowered there.
    pub(super) fn list_prefix(
        &mut self,
        items: &[ListItem],
        span: Span,
    ) -> Result<Option<Prefix>, Ice> {
        let Some((_, prefix)) = items.split_last() else {
            return Err(Ice::new("an empty list literal around a hole"));
        };
        match self.list_fold(prefix, lead(items), span)? {
            Folded::Diverged(None) => Ok(None),
            Folded::Diverged(Some(value)) => Ok(Some((Some(value), Vec::new()))),
            Folded::Items {
                chain,
                acc,
                mut held,
            } => {
                if !chain.is_cut() {
                    return Ok(Some((acc, held)));
                }
                let value = match acc {
                    Some(list) => list,
                    None => self.push_all(Operand::Const(Const::EmptyList), &mut held)?,
                };
                let value = self.split_finish(*chain, Some(value))?;
                Ok(Some((value, Vec::new())))
            }
        }
    }

    /// Lowers `items` into one accumulator, holding the first `lead`
    /// elements for the spread after them.
    fn list_fold(&mut self, items: &[ListItem], lead: usize, span: Span) -> Result<Folded, Ice> {
        let mut held: Vec<Operand> = Vec::with_capacity(lead);
        let mut acc: Option<Operand> = None;
        // A large literal continues in continuations (D-780, `split.rs`).
        let mut chain = self.chain(span);
        for (k, item) in items.iter().enumerate() {
            if self.split_due(&chain) {
                // The held elements become the accumulator, so the cut
                // passes one list.
                if !held.is_empty() {
                    acc = Some(self.push_all(Operand::Const(Const::EmptyList), &mut held)?);
                }
                if let Some(list) = acc.take() {
                    let cont = self.split_cut(&mut chain, k, list, Items::List(items))?;
                    acc = Some(Operand::Local(cont));
                }
            }
            acc = match *item {
                ListItem::Elem(e) => {
                    let Some(elem) = self.expr_as(e, Repr::Value)? else {
                        return Ok(Folded::Diverged(self.split_finish(chain, None)?));
                    };
                    match acc {
                        None if k < lead => {
                            held.push(elem);
                            None
                        }
                        None => Some(self.list_op(
                            RuntimeFn::ListPush,
                            Operand::Const(Const::EmptyList),
                            elem,
                        )?),
                        Some(list) => Some(self.list_op(RuntimeFn::ListPush, list, elem)?),
                    }
                }
                ListItem::Spread(e) => {
                    let Some(spread) = self.expr(e, false)? else {
                        return Ok(Folded::Diverged(self.split_finish(chain, None)?));
                    };
                    Some(match acc {
                        // An owned operand: unique when it was the last
                        // reference, so the held elements and later items
                        // extend it in place.
                        None => self.prepend_all(spread, &mut held)?,
                        Some(list) => self.list_op(RuntimeFn::ListAppend, list, spread)?,
                    })
                }
            };
        }
        Ok(Folded::Items {
            chain: Box::new(chain),
            acc,
            held,
        })
    }

    /// `list` with the `held` elements prepended, the last first, which
    /// leaves `held` empty.
    pub(super) fn prepend_all(
        &mut self,
        list: Operand,
        held: &mut Vec<Operand>,
    ) -> Result<Operand, Ice> {
        let mut list = list;
        while let Some(elem) = held.pop() {
            list = self.list_op(RuntimeFn::ListPrepend, list, elem)?;
        }
        Ok(list)
    }

    /// `list` with the `held` elements pushed in order, which leaves
    /// `held` empty.
    pub(super) fn push_all(
        &mut self,
        list: Operand,
        held: &mut Vec<Operand>,
    ) -> Result<Operand, Ice> {
        held.drain(..).try_fold(list, |list, elem| {
            self.list_op(RuntimeFn::ListPush, list, elem)
        })
    }

    /// `func` (`list_push`, `list_prepend` or `list_append`) on the
    /// accumulator `list`.
    pub(super) fn list_op(
        &mut self,
        func: RuntimeFn,
        list: Operand,
        arg: Operand,
    ) -> Result<Operand, Ice> {
        let local = self.define(
            Repr::Value,
            Rvalue::CallRuntime {
                func,
                args: vec![list, arg],
            },
        )?;
        Ok(Operand::Local(local))
    }
}

/// The number of elements before `items`' first spread that a literal
/// holds for it (D-1763): none when there are more than [`PREPEND_MAX`]
/// or no spread.
fn lead(items: &[ListItem]) -> usize {
    match items
        .iter()
        .position(|item| matches!(item, ListItem::Spread(_)))
    {
        Some(n) if n <= PREPEND_MAX => n,
        Some(_) | None => 0,
    }
}

/// What comes before a list literal's last spread: the list its items
/// built, if any, and the elements held for the spread.
pub(super) type Prefix = (Option<Operand>, Vec<Operand>);

/// How [`BodyCx::list_fold`] ended.
enum Folded {
    /// Every item was lowered: the literal's chain, accumulator and held
    /// elements.
    Items {
        chain: Box<crate::lower::split::Chain>,
        acc: Option<Operand>,
        held: Vec<Operand>,
    },
    /// An item diverged; the literal's value is what
    /// [`BodyCx::split_finish`] gave back.
    Diverged(Option<Operand>),
}
