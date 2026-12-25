//! Which locals may hold a handle (js-backend.md §6). Only their counts are
//! written.
//!
//! A local may hold one when its type can and when something gives it one: a
//! parameter, a call that can make a handle, or another local that may hold
//! one. Most temporaries have no type, so where they come from decides.

use cheby_iface::{CtorFields, ItemSig};
use cheby_mir::{Callee, JsParam, LayoutRef, Local, Operand, Repr, RuntimeFn, Rvalue, Stmt};

use crate::emit::Unit;
use crate::emit::cfg::{Cfg, direct};

/// For each local of `cfg`, whether it may hold a handle. For the code of a
/// function value, `env` says it of each capture.
pub(super) fn locals(cx: &Unit<'_>, cfg: &Cfg<'_>, env: Option<&[bool]>) -> Vec<bool> {
    let mut flow = Flow {
        cx,
        cfg,
        env,
        work: Vec::new(),
        to: vec![Vec::new(); cfg.locals.len()],
        scalars: vec![false; cfg.locals.len()],
    };
    flow.parameters();
    for node in &cfg.nodes {
        let mut taken = None;
        for step in &node.steps {
            flow.step(node.source, step.stmt, &mut taken);
        }
    }
    for (_, p, arg) in cfg.arguments() {
        if let Some(arg) = arg {
            flow.edge(arg, p);
            if cfg.is_hole(p) {
                flow.edge(p, arg);
            }
        }
    }
    flow.solve()
}

/// Where the values of the locals go.
struct Flow<'c, 'a> {
    cx: &'c Unit<'a>,
    cfg: &'c Cfg<'a>,
    env: Option<&'c [bool]>,
    /// The locals that are given a value which may hold a handle.
    work: Vec<usize>,
    /// The locals that each one's value, or a part of it, goes to. An address
    /// of a field stands for what is stored there, which goes to the object.
    to: Vec<Vec<usize>>,
    /// The uniform values that are numbers, since something unboxes them.
    scalars: Vec<bool>,
}

/// What the result of an instruction may hold.
enum Origin {
    /// A handle that no operand holds.
    New,
    /// What these operands do.
    Of(Vec<Local>),
}

impl Origin {
    const NOTHING: Self = Self::Of(Vec::new());

    fn of(ops: &[Operand]) -> Self {
        Self::Of(ops.iter().filter_map(Operand::local).collect())
    }
}

/// What the result of a runtime helper may hold. `taken` is the list that was
/// taken apart last.
fn runtime(func: RuntimeFn, args: &[Operand], taken: Option<Local>) -> Origin {
    if func == RuntimeFn::ListUnconsHead {
        return taken.map_or(Origin::New, |list| Origin::Of(vec![list]));
    }
    if matches!(
        func,
        RuntimeFn::StrWithCapacity
            | RuntimeFn::StrAppend
            | RuntimeFn::StrEq
            | RuntimeFn::Equal
            | RuntimeFn::Debug
            | RuntimeFn::FnWrapped
    ) {
        return Origin::NOTHING;
    }
    let is_of_list = matches!(
        func,
        RuntimeFn::ListPush
            | RuntimeFn::ListPrepend
            | RuntimeFn::ListAppend
            | RuntimeFn::ListSet
            | RuntimeFn::ListGet
            | RuntimeFn::ListSlice
            | RuntimeFn::ListSliceOwned
            | RuntimeFn::ListUncons
            | RuntimeFn::ListUnconsOwned
            | RuntimeFn::MapToList
            | RuntimeFn::SetToList
            | RuntimeFn::MapWithValues
            // A wrapper holds the value it wraps (D-2822).
            | RuntimeFn::FnWrap
    );
    if is_of_list {
        Origin::of(args)
    } else {
        Origin::New
    }
}

impl Flow<'_, '_> {
    fn edge(&mut self, from: usize, to: usize) {
        if let Some(list) = self.to.get_mut(from) {
            list.push(to);
        }
    }

    /// The parameters of the function, which its callers give.
    fn parameters(&mut self) {
        let Ok(f) = self.cfg.source(0) else {
            return;
        };
        for (n, &p) in f.params.iter().enumerate() {
            // The first one of a function value's code is the value itself.
            let holds = match self.env {
                Some(env) if n == 0 => env.contains(&true),
                _ => true,
            };
            if holds {
                self.work.push(self.cfg.local(0, p));
            }
        }
    }

    fn step(&mut self, source: usize, stmt: &Stmt, taken: &mut Option<Local>) {
        let (dst, value) = match stmt {
            Stmt::Assign { dst, value } => (Some(*dst), value),
            Stmt::Eval(value) => (None, value),
            Stmt::Dup(_) | Stmt::Drop(_) | Stmt::DropKeep { .. } | Stmt::ClearUnwind => return,
        };
        if let Rvalue::Unbox { value, .. } = value {
            if let Some(l) = value.local()
                && let Some(s) = self.scalars.get_mut(self.cfg.local(source, l))
            {
                *s = true;
            }
            return;
        }
        if let Rvalue::HoleAddr { base, .. } = value {
            if let Some(dst) = dst {
                self.edge(self.cfg.local(source, dst), self.cfg.local(source, *base));
            }
            return;
        }
        if let Rvalue::StoreHole { hole, value } = value {
            if let (Some(hole), Some(value)) = (hole.local(), value.local()) {
                self.edge(self.cfg.local(source, value), self.cfg.local(source, hole));
            }
            return;
        }
        if let Rvalue::InitField { obj, value, .. } = value {
            if let Some(value) = value.local() {
                self.edge(self.cfg.local(source, value), self.cfg.local(source, *obj));
            }
            return;
        }
        if let Rvalue::CallRuntime {
            func: RuntimeFn::ListUncons | RuntimeFn::ListUnconsOwned,
            args,
        } = value
        {
            *taken = args.first().and_then(Operand::local);
        }
        let Some(dst) = dst else {
            return;
        };
        let dst = self.cfg.local(source, dst);
        match self.origin(source, value, *taken) {
            Origin::New => self.work.push(dst),
            Origin::Of(locals) => {
                for l in locals {
                    self.edge(self.cfg.local(source, l), dst);
                }
            }
        }
    }

    /// What the result of `value` may hold. `taken` is the list that was
    /// taken apart last.
    fn origin(&self, source: usize, value: &Rvalue, taken: Option<Local>) -> Origin {
        match value {
            Rvalue::Use(op) => Origin::of(std::slice::from_ref(op)),
            Rvalue::Call { callee, args } => self.call(callee, args),
            Rvalue::CallJs { callee, args } => {
                // A function value may give what it makes.
                let calls = callee
                    .params
                    .iter()
                    .any(|p| matches!(p, JsParam::Function(_)));
                if callee.makes_handles || calls {
                    Origin::New
                } else {
                    Origin::of(args)
                }
            }
            Rvalue::CallRuntime { func, args } => runtime(*func, args, taken),
            Rvalue::Alloc { layout, fields } => match layout {
                // A dictionary is never counted.
                LayoutRef::Dict { .. } | LayoutRef::Desc { .. } | LayoutRef::DescNominal => {
                    Origin::NOTHING
                }
                LayoutRef::Ctor(_)
                | LayoutRef::Tuple(_)
                | LayoutRef::Closure(_)
                | LayoutRef::Dyn
                | LayoutRef::Builtin(_) => Origin::of(fields),
            },
            Rvalue::Field {
                base,
                layout,
                field,
            } => self.field(source, *base, *layout, *field),
            Rvalue::CallForeign { .. }
            | Rvalue::ReadLayout { .. }
            | Rvalue::DropReuse { .. }
            | Rvalue::AllocReuse { .. } => Origin::New,
            // A constant is made by the compiler, and the others are numbers,
            // or get their parts later.
            Rvalue::LoadConst(_)
            | Rvalue::AllocPlaceholder { .. }
            | Rvalue::HoleAddr { .. }
            | Rvalue::StoreHole { .. }
            | Rvalue::InitField { .. }
            | Rvalue::Box { .. }
            | Rvalue::Unbox { .. }
            | Rvalue::Checked { .. }
            | Rvalue::Compare { .. }
            | Rvalue::FloatArith { .. }
            | Rvalue::Bitwise { .. }
            | Rvalue::FloatNeg { .. }
            | Rvalue::Convert { .. }
            | Rvalue::FloatSqrt { .. }
            | Rvalue::Wrapping { .. }
            | Rvalue::Not(_)
            | Rvalue::ReadTag { .. } => Origin::NOTHING,
        }
    }

    /// What a call of a Cheby function gives.
    fn call(&self, callee: &Callee, args: &[Operand]) -> Origin {
        let defs = self.cx.defs;
        let Some(ItemSig::Fn(sig)) = direct(callee)
            .and_then(|def| defs.item(def).ok())
            .map(|item| &item.sig)
        else {
            return Origin::New;
        };
        if defs.handle_free(sig.ret) {
            return Origin::NOTHING;
        }
        // Without a function among its arguments, it has a value of a type
        // variable only from them.
        let passes = defs.handle_free_itself(sig.ret)
            && sig.generics.params.iter().all(|p| p.bounds.is_empty())
            && sig.params.iter().all(|p| defs.handle_free_itself(p.ty));
        if passes {
            Origin::of(args)
        } else {
            Origin::New
        }
    }

    /// What field `field` of `base` holds.
    fn field(&self, source: usize, base: Local, layout: LayoutRef, field: u32) -> Origin {
        let n = usize::try_from(field).unwrap_or(usize::MAX);
        match layout {
            LayoutRef::Closure(_) => {
                let holds = self
                    .env
                    .and_then(|env| env.get(n.checked_sub(1)?))
                    .copied()
                    .unwrap_or(true);
                // Only the running function value is read so.
                let is_own = self
                    .cfg
                    .source(source)
                    .is_ok_and(|f| f.params.first() == Some(&base));
                if holds || !is_own {
                    Origin::New
                } else {
                    Origin::NOTHING
                }
            }
            LayoutRef::Ctor(def) => {
                let ty = match self.cx.defs.item(def).map(|item| &item.sig) {
                    Ok(ItemSig::Ctor(sig)) => match &sig.fields {
                        CtorFields::Unit => None,
                        CtorFields::Positional(tys) => tys.get(n).copied(),
                        CtorFields::Named(named) => named.get(n).map(|&(_, ty)| ty),
                    },
                    _ => None,
                };
                if ty.is_some_and(|ty| self.cx.defs.handle_free(ty)) {
                    Origin::NOTHING
                } else {
                    Origin::Of(vec![base])
                }
            }
            LayoutRef::Dict { .. } | LayoutRef::Desc { .. } | LayoutRef::DescNominal => {
                Origin::NOTHING
            }
            // The first field of a `dyn` value is its dictionary.
            LayoutRef::Dyn if n == 0 => Origin::NOTHING,
            LayoutRef::Tuple(_) | LayoutRef::Dyn | LayoutRef::Builtin(_) => Origin::Of(vec![base]),
        }
    }

    /// Whether the type of `l` can hold a handle.
    fn can(&self, l: usize) -> bool {
        if self.scalars.get(l).copied().unwrap_or(false) {
            return false;
        }
        self.cfg.locals.get(l).is_some_and(|decl| {
            decl.repr == Repr::Value && decl.ty.is_none_or(|ty| !self.cx.defs.handle_free(ty))
        })
    }

    fn solve(mut self) -> Vec<bool> {
        let mut holds = vec![false; self.cfg.locals.len()];
        let mut seen = vec![false; self.cfg.locals.len()];
        while let Some(l) = self.work.pop() {
            let Some(flag) = seen.get_mut(l) else {
                continue;
            };
            if std::mem::replace(flag, true) {
                continue;
            }
            // An address is no value, but passes on what is stored there.
            let can = self.can(l);
            if let Some(h) = holds.get_mut(l) {
                *h = can;
            }
            if (can || self.cfg.is_hole(l))
                && let Some(next) = self.to.get_mut(l)
            {
                self.work.append(next);
            }
        }
        holds
    }
}
