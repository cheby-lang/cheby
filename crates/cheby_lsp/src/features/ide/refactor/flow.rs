//! What the extracting and inlining refactors share (D-1426, D-2417):
//! what a selection picks, which locals a piece of code reads, and when
//! code may move without a change of what is evaluated, and in which
//! order (D-498, D-1401).
//!
//! **Quiet** code has no effect and cannot panic, so nobody can tell when
//! it runs, or whether: literals, closures, names of locals, functions,
//! constants and constructors, strings with no interpolation, fields,
//! tuples, lists, records and constructor calls of quiet parts, `&&`, `||`
//! and `!`, `==` and `!=` of scalars and of options, lists and tuples of
//! them, and comparisons and `Float` arithmetic of builtin types. `==` of
//! any other type is not quiet, since it panics where it reaches a function
//! or a handle (spec §3.13), and neither is `Int` arithmetic, which panics
//! on overflow (D-025).
//!
//! **Hoisting** moves code to just before the statement, or to the start
//! of the `case` arm's body, that holds it ([`BodyCx::anchor`]). Quiet
//! code may always move there. Other code may only when it is evaluated
//! whenever the statement is, and everything the statement evaluates
//! before it is quiet.

use cheby_driver::analysis::{
    BodyFacts, BodyRes, CtorFields, DefId, DefIndex, DefKind, FnSig, IfaceItem, ItemSig, LocalDecl,
    LocalId, LocalKind, ParamIdx, Res, TextRange, TextSize, Ty, TyKind, builtin,
};
use cheby_syntax::ast::{
    AstNode, AstToken, BinExpr, BinOp, Expr, FieldInit, Interpolation, LetStmt, PrefixExpr,
    PrefixOp,
};
use cheby_syntax::{SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken, SyntaxTree};

use super::{RefactorCx, is_pipe, is_pure};
use crate::features::ide::{rewrite, scope};

/// The body of a function or a test that holds a construct, with what the
/// resolver and the checker know of it.
#[derive(Clone, Copy)]
pub(crate) struct BodyCx<'a> {
    /// The request's context.
    pub cx: RefactorCx<'a>,
    /// The item.
    pub item: DefIndex,
    /// Its declaration, a `FN_DECL` or a `TEST_DECL`.
    pub decl: SyntaxNode<'a>,
    /// The resolution of its body.
    pub res: &'a BodyRes,
    /// The facts of its body.
    pub facts: &'a BodyFacts,
}

/// Where a use of a local is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UseSite {
    /// A `PATH_EXPR` of the name alone.
    Path,
    /// The first name of an interpolation, `{x}` or `{x.name}`.
    Interpolation,
    /// A punned field, `P { x }`, whose name is the field's too.
    Pun,
}

/// One use of a local.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Use<'a> {
    /// The local.
    pub local: LocalId,
    /// The `PATH_EXPR`, the `INTERPOLATION` or the `FIELD_INIT`.
    pub node: SyntaxNode<'a>,
    /// Where it is written.
    pub site: UseSite,
    /// The name's range.
    pub range: TextRange,
}

/// Where hoisted code goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Anchor<'a> {
    /// Before this statement of a block.
    Statement(SyntaxNode<'a>),
    /// At the start of this body of a `case` arm, in a block of its own.
    ArmBody(SyntaxNode<'a>),
}

impl<'a> Anchor<'a> {
    /// The statement or the body.
    pub(crate) const fn node(self) -> SyntaxNode<'a> {
        match self {
            Self::Statement(node) | Self::ArmBody(node) => node,
        }
    }
}

impl<'a> BodyCx<'a> {
    /// The body of the function or the test that holds `offset`, when it
    /// has facts. A constant's initializer has no statement to move code
    /// to, and a call it needs must stand alone (E0080), so it gives none
    /// (D-2417).
    pub(crate) fn at(cx: RefactorCx<'a>, offset: TextSize) -> Option<Self> {
        let view = cx.fix.view;
        let item = scope::body_at(view, offset)?;
        let resolved = view.resolved()?;
        let decl = cx.tree.node(resolved.item(item)?.node)?;
        if !matches!(decl.kind(), K::FN_DECL | K::TEST_DECL) || !decl.text_range().contains(offset)
        {
            return None;
        }
        Some(Self {
            cx,
            item,
            decl,
            res: resolved.bodies.get(&item)?,
            facts: view.facts()?.body(item)?,
        })
    }

    /// The file's text.
    pub(crate) fn text(&self) -> &'a str {
        self.cx.fix.text
    }

    /// The type of the expression `node`, when it is known.
    pub(crate) fn ty(&self, node: SyntaxNode<'_>) -> Option<Ty> {
        self.facts.expr(node.id()).map(|fact| fact.ty)
    }

    /// The kind of type `ty`.
    pub(crate) fn kind_of(&self, ty: Ty) -> &'a TyKind {
        self.cx.fix.analyzed.snapshot.globals().types.kind(ty)
    }

    /// The interface item `def`.
    pub(crate) fn iface_item(&self, def: DefId) -> Option<&'a IfaceItem> {
        self.cx
            .fix
            .analyzed
            .snapshot
            .interfaces()
            .get(def.module)?
            .item(def.index)
    }

    /// The text of the name `local` has.
    pub(crate) fn local_name(&self, local: LocalId) -> Option<&'a str> {
        let name = self.decl_of(local)?.name;
        Some(self.cx.fix.analyzed.snapshot.globals().names.get(name))
    }

    /// The name of the local that `node`, a `PATH_EXPR`, is.
    pub(crate) fn use_name(&self, node: SyntaxNode<'a>) -> Option<&'a str> {
        self.local_name(self.use_at(node)?.local)
    }

    /// The resolver's record of `local`.
    pub(crate) fn decl_of(&self, local: LocalId) -> Option<&'a LocalDecl> {
        self.res.locals.get(local)
    }

    /// What the path of `expr`, a `PATH_EXPR`, names.
    pub(crate) fn res_of(&self, expr: SyntaxNode<'_>) -> Option<Res> {
        if expr.kind() != K::PATH_EXPR {
            return None;
        }
        let path = expr.first_child_of_kind(K::PATH)?;
        self.res.paths.get(&path.id()).copied()
    }

    /// The constructor that `expr`, a `PATH_EXPR`, names.
    pub(crate) fn ctor_of(&self, expr: SyntaxNode<'_>) -> Option<DefId> {
        let Res::Def(def) = self.res_of(expr)? else {
            return None;
        };
        (self.iface_item(def)?.kind == DefKind::Ctor).then_some(def)
    }

    /// Every use of a local under `root`, in source order.
    pub(crate) fn uses(&self, root: SyntaxNode<'a>) -> Vec<Use<'a>> {
        root.descendants()
            .filter_map(|node| self.use_at(node))
            .collect()
    }

    /// The use of a local that `node` is.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    pub(crate) fn use_at(&self, node: SyntaxNode<'a>) -> Option<Use<'a>> {
        let (res, site, range) = match node.kind() {
            K::PATH_EXPR => (self.res_of(node)?, UseSite::Path, node.text_range()),
            K::INTERPOLATION => (
                self.res.names.get(&node.id()).copied()?,
                UseSite::Interpolation,
                Interpolation::cast(node)?.root()?.syntax().text_range(),
            ),
            K::FIELD_INIT => (
                self.res.names.get(&node.id()).copied()?,
                UseSite::Pun,
                FieldInit::cast(node)?.last_name()?.syntax().text_range(),
            ),
            _ => return None,
        };
        let Res::Local(local) = res else {
            return None;
        };
        Some(Use {
            local,
            node,
            site,
            range,
        })
    }

    /// Whether `expr` is quiet (module doc).
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    pub(crate) fn quiet(&self, expr: SyntaxNode<'_>) -> bool {
        match expr.kind() {
            K::PAREN_EXPR | K::FIELD_EXPR | K::SPREAD => {
                expr.first_child().is_some_and(|inner| self.quiet(inner))
            }
            K::TUPLE_EXPR | K::LIST_EXPR => expr.children().all(|part| self.quiet(part)),
            K::RECORD_EXPR => expr.children().all(|part| match part.kind() {
                K::PATH => true,
                K::FIELD_INIT => part.children().all(|value| self.quiet(value)),
                _ => self.quiet(part),
            }),
            K::CALL_EXPR => {
                expr.first_child()
                    .is_some_and(|callee| self.ctor_of(callee).is_some())
                    && expr
                        .first_child_of_kind(K::ARG_LIST)
                        .is_some_and(|list| list.children().all(|arg| self.quiet(arg)))
            }
            K::BIN_EXPR => BinExpr::cast(expr).is_some_and(|bin| self.quiet_binary(bin)),
            K::PREFIX_EXPR => PrefixExpr::cast(expr).is_some_and(|prefix| {
                prefix.negative_literal().is_some()
                    || (prefix.op() == Some(PrefixOp::Not)
                        && prefix
                            .operand()
                            .is_some_and(|inner| self.quiet(inner.syntax())))
            }),
            _ => is_pure(self.cx.fix.view, self.res, expr),
        }
    }

    /// Whether `bin` is quiet: its operands are, and its operator calls no
    /// function and cannot panic.
    fn quiet_binary(&self, bin: BinExpr<'_>) -> bool {
        let (Some(op), Some(lhs), Some(rhs)) = (bin.op(), bin.lhs(), bin.rhs()) else {
            return false;
        };
        let of = |wanted: &[DefId]| {
            self.ty(lhs.syntax()).is_some_and(
                |ty| matches!(self.kind_of(ty), TyKind::Named { def, .. } if wanted.contains(def)),
            )
        };
        let silent = match op {
            BinOp::Or | BinOp::And => true,
            BinOp::Eq | BinOp::Ne => self
                .ty(lhs.syntax())
                .is_some_and(|ty| self.compares_quietly(ty)),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                of(&[builtin::INT, builtin::FLOAT, builtin::STRING])
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => of(&[builtin::FLOAT]),
            BinOp::Pipe
            | BinOp::BitOr
            | BinOp::BitXor
            | BinOp::BitAnd
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::Rem => false,
        };
        silent && self.quiet(lhs.syntax()) && self.quiet(rhs.syntax())
    }

    /// Whether `==` on two values of type `ty` reaches neither a function
    /// nor a handle, whatever they are (spec §3.13).
    fn compares_quietly(&self, ty: Ty) -> bool {
        match self.kind_of(ty) {
            TyKind::Named { def, args } => {
                [
                    builtin::INT,
                    builtin::FLOAT,
                    builtin::STRING,
                    builtin::BOOL,
                    builtin::NIL,
                ]
                .contains(def)
                    || ([builtin::LIST, builtin::OPTION].contains(def)
                        && args.iter().all(|&arg| self.compares_quietly(arg)))
            }
            TyKind::Tuple(parts) => parts.iter().all(|&part| self.compares_quietly(part)),
            TyKind::Error
            | TyKind::Never
            | TyKind::Param(_)
            | TyKind::Dyn { .. }
            | TyKind::Fn { .. } => false,
        }
    }

    /// Where code at `from` may move to: before the statement, or into the
    /// arm body, that holds it (module doc). `quiet` says whether the code
    /// is. `None` when moving it could change what is evaluated or in
    /// which order, and when no statement holds it.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    pub(crate) fn anchor(&self, from: SyntaxNode<'a>, quiet: bool) -> Option<Anchor<'a>> {
        let mut child = from;
        loop {
            let parent = child.parent()?;
            match parent.kind() {
                K::BLOCK => return Some(Anchor::Statement(child)),
                K::CASE_ARM | K::COND_ARM => {
                    let arrow = parent.first_token_of_kind(K::FAT_ARROW)?;
                    return (child.text_range().start() >= arrow.text_range().end())
                        .then_some(Anchor::ArmBody(child));
                }
                // The value is evaluated first; a message only on a failure,
                // and an `else` block holds statements of its own.
                K::LET_STMT | K::USE_STMT | K::ASSERT_STMT | K::GUARD_STMT => {
                    Expr::cast(child)?;
                }
                K::BIN_EXPR => {
                    let bin = BinExpr::cast(parent)?;
                    let right = bin.rhs().is_some_and(|rhs| rhs.syntax() == child);
                    let skips = matches!(bin.op()?, BinOp::And | BinOp::Or);
                    if right && !quiet && (skips || !self.before_is_quiet(parent, child)) {
                        return None;
                    }
                }
                K::PAREN_EXPR
                | K::PREFIX_EXPR
                | K::FIELD_EXPR
                | K::SPREAD
                | K::FIELD_INIT
                | K::RECORD_EXPR
                | K::TUPLE_EXPR
                | K::LIST_EXPR
                | K::ARG_LIST
                | K::CALL_EXPR
                | K::CASE_EXPR => {
                    if !quiet && !self.before_is_quiet(parent, child) {
                        return None;
                    }
                }
                _ => return None,
            }
            child = parent;
        }
    }

    /// Whether every part of `parent` before `child` is quiet.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    fn before_is_quiet(&self, parent: SyntaxNode<'a>, child: SyntaxNode<'a>) -> bool {
        parent
            .children()
            .take_while(|part| *part != child)
            .all(|part| match part.kind() {
                K::PATH | K::HOLE => true,
                K::FIELD_INIT => part.children().all(|value| self.quiet(value)),
                _ => self.quiet(part),
            })
    }

    /// Whether `literal` has a type other than the one it has on its own,
    /// as the `1` of a `U8` does.
    fn is_converted_literal(&self, literal: SyntaxNode<'_>) -> bool {
        const OWN: [DefId; 4] = [builtin::INT, builtin::FLOAT, builtin::STRING, builtin::BOOL];
        self.ty(literal).is_some_and(
            |ty| !matches!(self.kind_of(ty), TyKind::Named { def, .. } if OWN.contains(def)),
        )
    }

    /// The type of the value of `block`, when it is the body of a
    /// function, a closure or a local function, or an expression itself.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    pub(crate) fn block_type(&self, block: SyntaxNode<'a>) -> Option<Ty> {
        let owner = block.parent()?;
        let result = |ty: Ty| match self.kind_of(ty) {
            TyKind::Fn { ret, .. } => Some(*ret),
            TyKind::Error
            | TyKind::Never
            | TyKind::Param(_)
            | TyKind::Named { .. }
            | TyKind::Dyn { .. }
            | TyKind::Tuple(_) => None,
        };
        match owner.kind() {
            K::FN_DECL => self.sig().map(|sig| sig.ret),
            K::CLOSURE => result(self.ty(owner)?),
            K::LOCAL_FN => {
                let local = *self.res.bindings.get(&owner.id())?;
                result(self.facts.locals.get(local)?.ty)
            }
            _ => self.ty(block),
        }
    }

    /// The signature of the function the body is of, `None` for a test's.
    pub(crate) fn sig(&self) -> Option<&'a FnSig> {
        match &self.cx.fix.view.interface()?.item(self.item)?.sig {
            ItemSig::Fn(sig) => Some(sig),
            ItemSig::Type(_)
            | ItemSig::Ctor(_)
            | ItemSig::Alias(_)
            | ItemSig::Const(_)
            | ItemSig::Interface(_)
            | ItemSig::InterfaceFn(_)
            | ItemSig::Test
            | ItemSig::Error => None,
        }
    }

    /// The type of `local`, when it is one a parameter can have.
    pub(crate) fn local_ty(&self, local: LocalId) -> Option<Ty> {
        let ty = self.facts.locals.get(local)?.ty;
        self.is_value_type(ty).then_some(ty)
    }

    /// The locals that `root` reads and that are declared outside
    /// `within`, each once, in the order it reads them first.
    pub(crate) fn read_from_outside(
        &self,
        root: &[SyntaxNode<'a>],
        within: TextRange,
    ) -> Vec<LocalId> {
        let mut out = Vec::new();
        for used in root.iter().flat_map(|&node| self.uses(node)) {
            let outside = self
                .decl_of(used.local)
                .is_some_and(|decl| !within.contains_range(decl.span.range));
            if outside && !out.contains(&used.local) {
                out.push(used.local);
            }
        }
        out
    }

    /// Whether `node` holds a call of the enclosing function, or of the
    /// local function around it, that is a tail call modulo cons (spec
    /// §5.15.4), as the second part of `[x, ..map(rest)]` is: it loses that
    /// guarantee when it, or the constructor around it, moves to a `let`
    /// or to another function.
    pub(crate) fn holds_cons_call(&self, node: SyntaxNode<'a>) -> bool {
        node.descendants()
            .filter(|call| call.kind() == K::CALL_EXPR && self.is_self_call(*call))
            .any(|call| self.in_constructor(call))
    }

    /// Whether `call` calls the item itself or a local function it lies
    /// in.
    fn is_self_call(&self, call: SyntaxNode<'a>) -> bool {
        match call.first_child().and_then(|callee| self.res_of(callee)) {
            Some(Res::Def(def)) => def.module == self.cx.fix.view.id() && def.index == self.item,
            Some(Res::Local(local)) => self
                .decl_of(local)
                .is_some_and(|decl| decl.kind == LocalKind::LocalFn),
            Some(Res::Module(_) | Res::TyParam(_) | Res::SelfTy | Res::Err) | None => false,
        }
    }

    /// Whether `call` is a part of a constructor, a list, a tuple or a
    /// record on its way to the body it lies in. It asks for no more than
    /// that, so it also holds for some calls that §5.15.4 does not count,
    /// such as a part that is not the last one.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    fn in_constructor(&self, call: SyntaxNode<'a>) -> bool {
        let mut built = false;
        let mut at = call;
        while let Some(parent) = at.parent() {
            match parent.kind() {
                K::LIST_EXPR | K::TUPLE_EXPR | K::RECORD_EXPR => built = true,
                K::CALL_EXPR
                    if parent
                        .first_child()
                        .is_some_and(|callee| self.ctor_of(callee).is_some()) =>
                {
                    built = true;
                }
                K::SPREAD
                | K::FIELD_INIT
                | K::ARG_LIST
                | K::PAREN_EXPR
                | K::BLOCK
                | K::CASE_ARM
                | K::COND_ARM
                | K::CASE_BODY
                | K::CASE_EXPR
                | K::ELSE_CLAUSE
                | K::GUARD_STMT
                | K::USE_STMT => {}
                K::BIN_EXPR if is_pipe(parent) => {}
                K::FN_DECL | K::TEST_DECL | K::LOCAL_FN | K::CLOSURE => return built,
                _ => return false,
            }
            at = parent;
        }
        false
    }

    /// Whether the value of `expr` depends on the type its place gives it,
    /// so code that moves out of its place needs the type written: an
    /// empty list, a closure with a parameter of no written type, a call or
    /// a constructor whose type parameters its arguments do not fix, as
    /// `None` or `map::new()`, and anything built of `dyn` values, whose
    /// conversions the place asks for.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a match on syntax kinds names only the kinds it handles"
    )]
    pub(crate) fn needs_type(&self, expr: SyntaxNode<'a>) -> bool {
        if expr.kind() != K::PATH_EXPR && self.ty(expr).is_some_and(|ty| self.has_dyn(ty)) {
            return true;
        }
        match expr.kind() {
            K::CLOSURE => expr.first_child_of_kind(K::PARAM_LIST).is_some_and(|list| {
                list.children()
                    .any(|param| param.first_token_of_kind(K::COLON).is_none())
            }),
            K::LITERAL => self.is_converted_literal(expr),
            K::LIST_EXPR if expr.first_child().is_none() => true,
            K::PATH_EXPR => self.undetermined(expr, false),
            K::CALL_EXPR => {
                let Some((callee, args)) = expr.first_child().zip(
                    expr.first_child_of_kind(K::ARG_LIST)
                        .map(|list| list.children().collect::<Vec<_>>()),
                ) else {
                    return true;
                };
                // A hole's type comes from the parameter alone.
                let is_call = args.iter().all(|arg| arg.kind() != K::HOLE);
                if callee.kind() != K::PATH_EXPR {
                    return self.needs_type(callee);
                }
                self.undetermined(callee, is_call)
                    || (self.is_generic(callee) && args.iter().any(|&arg| self.needs_type(arg)))
            }
            _ => expr.children().any(|part| self.needs_type(part)),
        }
    }

    /// Whether the type of every local that `value` reads follows from types
    /// that are written: one of a parameter or a `let` with a type, or of a
    /// `let` whose own value reads only such locals. A parameter of a
    /// closure or of a local function with no type gets its type from its
    /// uses, so a `let` with a type may be what fixes it.
    pub(crate) fn has_written_types(&self, value: SyntaxNode<'a>) -> bool {
        let mut seen: Vec<LocalId> = Vec::new();
        let mut values = vec![value];
        while let Some(value) = values.pop() {
            for used in self.uses(value) {
                if seen.contains(&used.local) {
                    continue;
                }
                seen.push(used.local);
                let Some(holder) = self.declared_by(used.local) else {
                    return false;
                };
                if holder.first_token_of_kind(K::COLON).is_some() {
                    continue;
                }
                let Some(inner) = LetStmt::cast(holder).and_then(LetStmt::value) else {
                    return false;
                };
                values.push(inner.syntax());
            }
        }
        true
    }

    /// The parameter or the `let` that declares `local`, or `None` for
    /// one that a `case`, a `use`, a `guard` or a local `fn` declares.
    fn declared_by(&self, local: LocalId) -> Option<SyntaxNode<'a>> {
        let name = self.decl_of(local)?.span.range.start();
        self.cx
            .tree
            .root()
            .token_at_offset(name)?
            .parent()?
            .ancestors()
            .take_while(|node| node.kind() != K::BLOCK)
            .find(|node| {
                matches!(
                    node.kind(),
                    K::PARAM | K::LET_STMT | K::CASE_ARM | K::COND_ARM | K::USE_STMT | K::LOCAL_FN
                )
            })
            .filter(|node| matches!(node.kind(), K::PARAM | K::LET_STMT))
    }

    /// Whether what `path` names has type parameters, so an argument's type
    /// may come from the place of the call. Anything but a function is
    /// taken to have some.
    fn is_generic(&self, path: SyntaxNode<'_>) -> bool {
        let Some(Res::Def(def)) = self.res_of(path) else {
            return false;
        };
        !matches!(
            self.iface_item(def).map(|item| &item.sig),
            Some(ItemSig::Fn(sig)) if sig.generics.is_empty()
        )
    }

    /// Whether `ty` holds a `dyn` type at any depth.
    fn has_dyn(&self, ty: Ty) -> bool {
        match self.kind_of(ty) {
            TyKind::Dyn { .. } => true,
            TyKind::Named { args, .. } => args.iter().any(|&arg| self.has_dyn(arg)),
            TyKind::Tuple(elems) => elems.iter().any(|&elem| self.has_dyn(elem)),
            TyKind::Fn { params, ret } => {
                params.iter().any(|&param| self.has_dyn(param)) || self.has_dyn(*ret)
            }
            TyKind::Error | TyKind::Never | TyKind::Param(_) => false,
        }
    }

    /// Whether the type of what `path` names, called when `called` holds,
    /// has a type parameter that no argument fixes.
    fn undetermined(&self, path: SyntaxNode<'_>, called: bool) -> bool {
        let Some(Res::Def(def)) = self.res_of(path) else {
            return false;
        };
        let Some(item) = self.iface_item(def) else {
            return false;
        };
        match &item.sig {
            ItemSig::Fn(sig) => {
                let given: Vec<Ty> = sig.params.iter().map(|param| param.ty).collect();
                if called {
                    self.params_in(&[sig.ret])
                        .iter()
                        .any(|param| !self.params_in(&given).contains(param))
                } else {
                    !sig.generics.is_empty()
                }
            }
            ItemSig::Ctor(sig) => {
                let generics = self
                    .iface_item(DefId::new(def.module, sig.ty))
                    .map_or(0, |ty| match &ty.sig {
                        ItemSig::Type(ty) => ty.generics.len(),
                        ItemSig::Fn(_)
                        | ItemSig::Ctor(_)
                        | ItemSig::Alias(_)
                        | ItemSig::Const(_)
                        | ItemSig::Interface(_)
                        | ItemSig::InterfaceFn(_)
                        | ItemSig::Test
                        | ItemSig::Error => 0,
                    });
                let fixed = match &sig.fields {
                    CtorFields::Positional(fields) if called => self.params_in(fields).len(),
                    CtorFields::Unit | CtorFields::Positional(_) | CtorFields::Named(_) => 0,
                };
                fixed < generics
            }
            ItemSig::Type(_)
            | ItemSig::Alias(_)
            | ItemSig::Const(_)
            | ItemSig::Interface(_)
            | ItemSig::InterfaceFn(_)
            | ItemSig::Test
            | ItemSig::Error => false,
        }
    }

    /// The type parameters that `tys` name at any depth, each once, in the
    /// order they are declared.
    pub(crate) fn params_in(&self, tys: &[Ty]) -> Vec<ParamIdx> {
        let mut out = Vec::new();
        let mut stack: Vec<Ty> = tys.to_vec();
        while let Some(ty) = stack.pop() {
            match self.kind_of(ty) {
                TyKind::Param(param) => out.push(*param),
                TyKind::Named { args, .. } | TyKind::Dyn { args, .. } => {
                    stack.extend(args.iter().copied());
                }
                TyKind::Tuple(elems) => stack.extend(elems.iter().copied()),
                TyKind::Fn { params, ret } => {
                    stack.extend(params.iter().copied());
                    stack.push(*ret);
                }
                TyKind::Error | TyKind::Never => {}
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Whether `ty` is a type a value can have: known at every depth, and
    /// not that of code that never ends.
    pub(crate) fn is_value_type(&self, ty: Ty) -> bool {
        match self.kind_of(ty) {
            TyKind::Error | TyKind::Never => false,
            TyKind::Param(_) => true,
            TyKind::Named { args, .. } | TyKind::Dyn { args, .. } => {
                args.iter().all(|&arg| self.is_value_type(arg))
            }
            TyKind::Tuple(elems) => elems.iter().all(|&elem| self.is_value_type(elem)),
            TyKind::Fn { params, ret } => {
                params.iter().all(|&param| self.is_value_type(param)) && self.is_value_type(*ret)
            }
        }
    }
}

/// `range` without the white space, the line breaks and the comments at
/// its ends, `None` when it holds nothing else or cuts a token.
pub(crate) fn trimmed(tree: &SyntaxTree, range: TextRange) -> Option<TextRange> {
    if range.is_empty() || range.end() > tree.root().text_range().end() {
        return None;
    }
    let mut first: Option<SyntaxToken<'_>> = None;
    let mut last: Option<SyntaxToken<'_>> = None;
    let mut at = tree.root().token_at_offset(range.start());
    while let Some(token) = at {
        if token.text_range().start() >= range.end() {
            break;
        }
        if super::significant(token.kind()) && !token.text_range().is_empty() {
            first = first.or(Some(token));
            last = Some(token);
        }
        at = token.next_token();
    }
    let trimmed = TextRange::new(first?.text_range().start(), last?.text_range().end());
    range.contains_range(trimmed).then_some(trimmed)
}

/// The outermost expression that covers exactly `range`.
pub(crate) fn expr_at(tree: &SyntaxTree, range: TextRange) -> Option<SyntaxNode<'_>> {
    let node = match tree.root().covering_element(range)? {
        SyntaxElement::Node(node) => node,
        SyntaxElement::Token(token) => token.parent()?,
    };
    node.ancestors()
        .take_while(|node| node.text_range() == range)
        .filter(|node| Expr::cast(*node).is_some())
        .last()
}

/// The statements of one block that `range` covers exactly, the first and
/// the last.
pub(crate) fn statements_at(
    tree: &SyntaxTree,
    range: TextRange,
) -> Option<(SyntaxNode<'_>, SyntaxNode<'_>)> {
    let first = tree.root().token_at_offset(range.start())?.parent()?;
    let first = first
        .ancestors()
        .take_while(|node| node.text_range().start() == range.start())
        .find(|node| {
            node.parent().is_some_and(|p| p.kind() == K::BLOCK)
                && node.text_range().end() <= range.end()
        })?;
    let mut last = first;
    while last.text_range().end() < range.end() {
        last = last.next_sibling()?;
    }
    (last.text_range().end() == range.end()).then_some((first, last))
}

/// `expr` without the parentheses around its value.
pub(crate) fn inside_parens(expr: SyntaxNode<'_>) -> SyntaxNode<'_> {
    let mut inner = expr;
    while inner.kind() == K::PAREN_EXPR
        && let Some(next) = inner.first_child()
    {
        inner = next;
    }
    inner
}

/// The outermost parentheses around `expr` alone, or `expr`.
pub(crate) fn outside_parens(expr: SyntaxNode<'_>) -> SyntaxNode<'_> {
    let mut outer = expr;
    while let Some(parent) = outer.parent().filter(|p| p.kind() == K::PAREN_EXPR) {
        outer = parent;
    }
    outer
}

/// Whether `node` is the right side of a pipe, or the whole right side of
/// a `use`: not a value of its own, since the pipe fills its hole and the
/// `use` gives it one more argument.
pub(crate) fn takes_more(node: SyntaxNode<'_>) -> bool {
    node.parent().is_some_and(|parent| {
        (is_pipe(parent) && parent.first_child() != Some(node)) || parent.kind() == K::USE_STMT
    })
}

/// The start of the first token at or after `at` that is neither white
/// space nor a line break: where the text goes on once the statement that
/// ends at `at` is taken out.
pub(crate) fn next_code(tree: &SyntaxTree, at: TextSize) -> TextSize {
    let mut token = tree.root().token_at_offset(at);
    while let Some(next) = token.filter(|t| matches!(t.kind(), K::WHITESPACE | K::NEWLINE)) {
        token = next.next_token();
    }
    token.map_or(at, |t| t.text_range().start().max(at))
}

/// The function calls that hold `node` in an argument, as W0015 counts
/// them (D-1954): up to a block, a closure or a `case`, constructors left
/// out.
pub(crate) fn calls_above(node: SyntaxNode<'_>) -> usize {
    let mut count = 0_usize;
    let mut inner = node;
    for outer in node.ancestors().skip(1) {
        if starts_again(outer.kind()) {
            break;
        }
        if inner.kind() == K::ARG_LIST && is_function_call(outer) {
            count = count.saturating_add(1);
        }
        inner = outer;
    }
    count
}

/// The levels of function calls in `node`, as W0015 counts them.
pub(crate) fn calls_within(node: SyntaxNode<'_>) -> usize {
    if starts_again(node.kind()) {
        return 0;
    }
    if !is_function_call(node) {
        return node.children().map(calls_within).max().unwrap_or(0);
    }
    node.children()
        .map(|part| {
            let levels = calls_within(part);
            if part.kind() == K::ARG_LIST {
                levels.saturating_add(1)
            } else {
                levels
            }
        })
        .max()
        .unwrap_or(1)
}

/// The most levels of function calls W0015 takes (D-1954).
pub(crate) const CALL_DEPTH: usize = 3;

/// Whether `kind` starts the count of nested calls again (D-1954).
const fn starts_again(kind: K) -> bool {
    matches!(kind, K::BLOCK | K::CLOSURE | K::LOCAL_FN | K::CASE_EXPR)
}

/// Whether `node` is a call of something other than a constructor.
fn is_function_call(node: SyntaxNode<'_>) -> bool {
    node.kind() == K::CALL_EXPR
        && node
            .first_child()
            .filter(|callee| callee.kind() == K::PATH_EXPR)
            .and_then(|callee| {
                callee
                    .tokens()
                    .rfind(|token| super::significant(token.kind()))
            })
            .is_none_or(|last| last.kind() != K::UPPER_IDENT)
}

/// Whether `value` is read as more than one statement where no bracket is
/// open around it: it has a line break outside its own brackets, as it may
/// inside `(` or `[`, that continues no line there (spec §2.8). A writer
/// that moves it out of brackets puts it in parentheses.
pub(crate) fn splits(value: SyntaxNode<'_>) -> bool {
    let mut depth = 0_usize;
    let mut broke = false;
    let mut after_operator = true;
    for token in value.tokens() {
        let kind = token.kind();
        if token.text().contains('\n') && !rewrite::significant(kind) {
            broke = true;
        }
        if !rewrite::significant(kind) {
            continue;
        }
        let closes = matches!(kind, K::R_PAREN | K::R_BRACK | K::R_BRACE);
        if broke
            && depth == 0
            && !after_operator
            && !matches!(kind, K::PIPE_GT | K::AMP2 | K::PIPE2)
        {
            return true;
        }
        if closes {
            depth = depth.saturating_sub(1);
        } else if matches!(kind, K::L_PAREN | K::L_BRACK | K::L_BRACE) {
            depth = depth.saturating_add(1);
        }
        broke = false;
        after_operator = token
            .parent()
            .is_some_and(|parent| parent.kind() == K::BIN_EXPR);
    }
    false
}
