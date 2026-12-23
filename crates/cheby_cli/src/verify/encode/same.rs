//! Whether a changed body means the same as the body it was made from
//! (D-3066): at the place of the change, or in the result.

use cheby_iface::DefId;
use cheby_types::thir::{self, Body, ExprId, ExprKind};
use rustc_hash::FxHashMap;

use super::{
    CtorView, Encoder, Facts, Frame, Kind, Level, Obligation, Program, Unsupported, eq, locals,
    obligations_with,
};

/// The two expressions that are compared, both of `body`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Compared<'p> {
    body: &'p Body,
    target: ExprId,
    other: ExprId,
    /// Whether `other` is read in place of `target`.
    instead: bool,
}

/// What a proof that the change means nothing needs.
#[derive(Debug, Default)]
pub(crate) struct Same {
    /// That the two expressions are equal, at each place that reads them.
    pub(crate) here: Vec<Obligation>,
    /// That the two bodies give the same result.
    pub(crate) result: Vec<Obligation>,
    pub(crate) views: FxHashMap<String, CtorView>,
}

/// The message of the obligation that compares the results.
const RESULT: &str = "the results are equal";

/// The obligations that `target` and `other`, two expressions of the body of
/// `f`, mean the same.
#[must_use]
pub(crate) fn same<'p>(
    program: &'p Program<'p>,
    facts: &'p Facts,
    level: Level,
    f: &'p thir::FnDef,
    target: ExprId,
    other: ExprId,
) -> Same {
    let Some(body) = f.body.as_ref() else {
        return Same::default();
    };
    let stated = obligations_with(program, facts, level, f, false, |encoder| {
        encoder.compares = Some(Compared {
            body,
            target,
            other,
            instead: false,
        });
    });
    let asked = stated.obligations.into_iter();
    let (result, here) = asked
        .filter(|o| o.kind == Kind::Same)
        .partition(|o| o.message == RESULT);
    Same {
        here,
        result,
        views: stated.views,
    }
}

impl Facts {
    /// Whether the function calls itself, also through others.
    pub(crate) fn is_recursive(&self, program: &Program<'_>, def: DefId) -> bool {
        self.recursive(program, def)
    }

    /// The name of a recursive function of which nothing shows that it ends:
    /// `def`, or a local function in it. It has no measure, and does not
    /// follow the shape of its arguments.
    pub(crate) fn endless(&self, program: &Program<'_>, def: DefId) -> Option<String> {
        let body = program.fn_def(def)?.body.as_ref()?;
        let measured = |id: ExprId| {
            matches!(
                body.expr(id).map(|e| &e.kind),
                Some(ExprKind::Contracted { contract, .. }) if contract.decreases.is_some()
            )
        };
        if self.recursive(program, def) && !self.structural.contains(&def) && !measured(body.value)
        {
            return Some(program.short_name(def).to_owned());
        }
        body.exprs.iter().find_map(|expr| {
            let ExprKind::LocalFn {
                local,
                params,
                body: inner,
            } = &expr.kind
            else {
                return None;
            };
            let ends =
                measured(*inner) || locals::ends_by_shape(program, body, *local, params, *inner);
            let name = body.local(*local).map(|l| program.text(l.name));
            name.filter(|_| !ends).map(str::to_owned)
        })
    }
}

impl<'p> Encoder<'p> {
    /// The value of `id` when it is the expression that is compared.
    pub(super) fn compared(
        &mut self,
        frame: &mut Frame<'p>,
        id: ExprId,
    ) -> Option<Result<Option<String>, Unsupported>> {
        let of = self.compares?;
        if id != of.target || !std::ptr::eq(frame.body, of.body) || self.inlined.is_some() {
            return None;
        }
        self.compares = None;
        let value = if of.instead {
            self.expr(frame, of.other)
        } else {
            self.both(frame, of)
        };
        self.compares = Some(of);
        Some(value)
    }

    fn both(
        &mut self,
        frame: &mut Frame<'p>,
        of: Compared<'p>,
    ) -> Result<Option<String>, Unsupported> {
        let mut again = frame.clone();
        let save = self.pc.len();
        let other = self.expr(&mut again, of.other)?;
        self.pc.truncate(save);
        let value = self.expr(frame, of.target)?;
        self.equal(value.as_deref(), other.as_deref(), frame, of.target, "here")?;
        Ok(value)
    }

    /// States that the body `inner` with the other expression gives `result`
    /// too, when two expressions are compared.
    pub(super) fn compare_results(
        &mut self,
        frame: &Frame<'p>,
        inner: ExprId,
        result: &str,
    ) -> Result<(), Unsupported> {
        let Some(of) = self.compares else {
            return Ok(());
        };
        self.compares = Some(Compared {
            instead: true,
            ..of
        });
        let mut frame = frame.clone();
        let save = self.pc.len();
        let other = self.expr(&mut frame, inner)?;
        self.pc.truncate(save);
        self.compares = Some(of);
        self.equal(Some(result), other.as_deref(), &frame, inner, RESULT)
    }

    fn equal(
        &mut self,
        one: Option<&str>,
        two: Option<&str>,
        frame: &Frame<'p>,
        id: ExprId,
        message: &str,
    ) -> Result<(), Unsupported> {
        let goal = match (one, two) {
            (Some(one), Some(two)) => eq(one, two),
            (None, None) => return Ok(()),
            (Some(_), None) | (None, Some(_)) => "false".to_owned(),
        };
        let span = frame.expr(id)?.span;
        // An obligation that is plainly true is none, and none says nothing.
        let goal = if one == two {
            "(= 0 0)".to_owned()
        } else {
            goal
        };
        self.obligation(
            Kind::Same,
            Ok(goal),
            span,
            message.to_owned(),
            String::new(),
        );
        Ok(())
    }
}
