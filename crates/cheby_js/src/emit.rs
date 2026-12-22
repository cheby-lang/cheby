//! The emitter: one MIR unit becomes one [`Record`] (js-backend.md §1 to §7).
//!
//! An item is built as a syntax tree (`crate::ast`) and printed into text
//! with open places (`crate::print`). A function is built twice, without and
//! with counts of handles, and the second is kept only when it differs.

mod arith;
mod build;
mod cfg;
mod cursor;
mod holds;
mod js_call;
#[cfg(test)]
mod program_tests;
mod rvalue;
#[cfg(test)]
mod tests;
mod tidy;
mod types;
mod unwind;

pub(crate) use types::object_class;

use std::collections::BTreeSet;

use cheby_iface::{DefId, Ice, Idx, ModuleId, builtin};
use cheby_mir::{
    BuiltinDesc, Const, Defs, EntryKind, FnKey, Function, LayoutRef, MirModule, Repr, StaticKind,
    StaticObject, UnitKind,
};
use rustc_hash::FxHashMap;

use crate::ast::{Expr, Func, Stmt, Var};
use crate::names;
use crate::print;
use crate::record::{
    Atom, Item, ItemKind, Param, ParamKind, Record, RecordUnit, Ret, Symbol, SymbolId,
};

/// The record of `unit`, whose interfaces `defs` reads.
///
/// # Errors
///
/// An [`Ice`] if the unit holds something that lowering for `js` does not
/// make, or is inconsistent.
pub fn emit(unit: &MirModule, defs: &Defs<'_>) -> Result<Record, Ice> {
    emit_with(unit, defs, None)
}

/// The record of `unit` in the code that evaluates constants through the JS
/// back end (D-2448): the unit holds the initializers of its constants, and
/// code reads the constants of `lazy`'s modules through their slots
/// (`runtime-js/consteval.mjs`), which evaluate them when first read.
///
/// # Errors
///
/// As [`emit`].
pub fn emit_evaluating(
    unit: &MirModule,
    defs: &Defs<'_>,
    lazy: &BTreeSet<ModuleId>,
) -> Result<Record, Ice> {
    emit_with(unit, defs, Some(lazy))
}

fn emit_with(
    unit: &MirModule,
    defs: &Defs<'_>,
    lazy: Option<&BTreeSet<ModuleId>>,
) -> Result<Record, Ice> {
    let mut cx = Unit::new(unit, defs);
    cx.lazy = lazy;
    let mut items = Vec::new();
    types::emit(&mut cx, &mut items)?;
    for f in &unit.functions {
        if let Some(name) = cx.function_name(f.key)? {
            items.push(cx.function(f, name)?);
        }
    }
    for object in unit.statics.iter().filter(|s| !is_dyn_show(s)) {
        items.push(cx.static_item(object)?);
    }
    Ok(Record {
        unit: match unit.unit {
            UnitKind::Code(_) => RecordUnit::Code,
            UnitKind::Tests(_) => RecordUnit::Tests,
            UnitKind::Entries => RecordUnit::Entries,
        },
        module: unit.path.clone(),
        source: unit.source.clone(),
        symbols: cx.symbols.list,
        items,
    })
}

/// The name of the function that runs the entry `kind`, which the entries
/// record defines: `main`, or a test, whose module is `module`. It takes no
/// arguments and returns the status, 0 or 1.
#[must_use]
pub fn entry_name(kind: EntryKind, module: &str) -> String {
    match kind {
        EntryKind::Main(_) => names::made("", "main"),
        EntryKind::Test(def) => names::made(module, &format!("run${}", def.index.index())),
        EntryKind::Const(def) => names::made(module, &format!("const${}", def.index.index())),
        EntryKind::Repl(n) => names::made("", &format!("repl${n}")),
    }
}

/// The name of the item that is the initializer of the constant `def` of
/// `module`, in the code that evaluates constants through the JS back end
/// (D-2448).
#[must_use]
pub fn initializer_name(module: &str, def: DefId) -> String {
    names::made(module, &format!("init${}", def.index.index()))
}

/// The name of the item that holds the constant `item` of `module`. The link
/// gets it from the native evaluation (D-2284), as a value in the
/// representation of the constant's declared type.
#[must_use]
pub fn constant_name(module: &str, item: &str) -> String {
    names::item(module, item)
}

/// The symbols of a record, each once.
#[derive(Default, Debug)]
pub(crate) struct Symbols {
    pub(crate) list: Vec<Symbol>,
    ids: FxHashMap<Symbol, SymbolId>,
}

impl Symbols {
    /// The id of a symbol that the unit already uses.
    fn known(&self, symbol: &Symbol) -> Option<SymbolId> {
        self.ids.get(symbol).copied()
    }

    /// The id of `symbol`.
    pub(crate) fn id(&mut self, symbol: Symbol) -> Result<SymbolId, Ice> {
        if let Some(&id) = self.ids.get(&symbol) {
            return Ok(id);
        }
        let n = u32::try_from(self.list.len()).map_err(|_| Ice::new("too many symbols"))?;
        self.list.push(symbol.clone());
        self.ids.insert(symbol, SymbolId(n));
        Ok(SymbolId(n))
    }
}

/// What the emitter knows of the unit.
#[derive(Debug)]
struct Unit<'a> {
    mir: &'a MirModule,
    defs: &'a Defs<'a>,
    /// The position of each function.
    functions: FxHashMap<FnKey, usize>,
    /// The name of each static object.
    statics: Vec<Box<str>>,
    symbols: Symbols,
    /// The modules whose constants code reads through their slots, which
    /// evaluate them when first read: the code that evaluates constants
    /// through the JS back end (D-2448). `None` in a program.
    lazy: Option<&'a BTreeSet<ModuleId>>,
}

/// What is collected while one item is built.
#[derive(Debug, Default)]
pub(crate) struct ItemCx {
    /// The source name of each variable.
    pub(crate) vars: Vec<Option<Box<str>>>,
    pub(crate) escapes: BTreeSet<Atom>,
    /// How many functions there are, the item's own included.
    pub(crate) funcs: u32,
    makes_handles: bool,
    counted: bool,
}

impl ItemCx {
    fn new(counted: bool) -> Self {
        Self {
            funcs: 1,
            counted,
            ..Self::default()
        }
    }

    /// A new variable.
    fn var(&mut self, name: Option<Box<str>>) -> Result<Var, Ice> {
        let n = u32::try_from(self.vars.len()).map_err(|_| Ice::new("too many variables"))?;
        self.vars.push(name);
        Ok(Var(n))
    }

    /// The number of a new function.
    const fn func(&mut self) -> u32 {
        let n = self.funcs;
        self.funcs = n.saturating_add(1);
        n
    }

    /// Notes that the functions `atoms` go where the analysis does not
    /// follow them.
    fn escape(&mut self, atoms: &[Atom]) {
        self.escapes
            .extend(atoms.iter().filter(|a| **a != Atom::Data).cloned());
    }
}

impl<'a> Unit<'a> {
    fn new(mir: &'a MirModule, defs: &'a Defs<'a>) -> Self {
        let mut used: FxHashMap<String, u32> = FxHashMap::default();
        let infix = match mir.unit {
            UnitKind::Code(_) | UnitKind::Entries => "",
            UnitKind::Tests(_) => "t$",
        };
        let statics = mir
            .statics
            .iter()
            .map(|s| {
                if s.layout == LayoutRef::DescNominal {
                    // Each unit that names the type defines it, with the
                    // same name, and the link keeps one.
                    return names::made(&s.module, &format!("desc${}", s.name)).into();
                }
                let kind = match s.kind {
                    StaticKind::Dict => "",
                    StaticKind::Desc => "desc$",
                    StaticKind::FnValue => "fn$",
                };
                let name = names::made(&mir.path, &format!("{infix}{kind}{}", s.name));
                let n = used.entry(name.clone()).or_insert(0);
                *n = n.saturating_add(1);
                if *n == 1 {
                    name.into()
                } else {
                    format!("{name}${n}").into()
                }
            })
            .collect();
        Self {
            mir,
            defs,
            functions: mir.function_index(),
            statics,
            symbols: Symbols::default(),
            lazy: None,
        }
    }

    /// The export `name` of the runtime file `file`.
    fn runtime(&mut self, file: &str, name: &str) -> Result<SymbolId, Ice> {
        self.symbols.id(Symbol::Runtime {
            file: file.into(),
            name: name.into(),
        })
    }

    /// The export `name` of `rt.mjs`.
    fn rt(&mut self, name: &str) -> Result<SymbolId, Ice> {
        self.runtime("rt.mjs", name)
    }

    /// The item `name`.
    fn item(&mut self, name: &str) -> Result<SymbolId, Ice> {
        self.symbols.id(Symbol::Item(name.into()))
    }

    /// The function or constant `def`.
    fn item_of(&mut self, def: DefId) -> Result<SymbolId, Ice> {
        let name = self.mir.name(def)?;
        let name = names::item(&name.module, &name.item);
        self.item(&name)
    }

    /// The function `key`.
    fn function_of(&self, key: FnKey) -> Result<&'a Function, Ice> {
        self.functions
            .get(&key)
            .and_then(|&n| self.mir.functions.get(n))
            .ok_or_else(|| Ice::new(format!("the unit does not define {key:?}")))
    }

    /// The name of the item that the function `key` becomes; `None` for one
    /// that is written where it is used: a closure, the code of a static
    /// function value and the loop of a call modulo cons.
    fn function_name(&self, key: FnKey) -> Result<Option<String>, Ice> {
        let infix = match self.mir.unit {
            UnitKind::Code(_) | UnitKind::Entries => "",
            UnitKind::Tests(_) => "t$",
        };
        Ok(Some(match key {
            FnKey::Item(def) => {
                let name = self.mir.name(def)?;
                names::item(&name.module, &name.item)
            }
            FnKey::Test(def) => {
                let module = &self.mir.name(def)?.module;
                names::made(module, &format!("test${}", def.index.index()))
            }
            FnKey::Entry(kind) => {
                let module = match kind {
                    EntryKind::Main(def) | EntryKind::Test(def) | EntryKind::Const(def) => {
                        &*self.mir.name(def)?.module
                    }
                    EntryKind::Repl(_) => "",
                };
                entry_name(kind, module)
            }
            FnKey::Continuation { owner, index } => {
                let owner = &self.mir.name(owner)?.item;
                names::made(&self.mir.path, &format!("{infix}{owner}$more{index}"))
            }
            FnKey::Specialized { index, origin, .. } => {
                let origin = &self.mir.name(origin)?.item;
                names::made(&self.mir.path, &format!("{infix}{origin}$for{index}"))
            }
            FnKey::ConstInit(def) => initializer_name(&self.mir.name(def)?.module, def),
            FnKey::ValueShim(_)
            | FnKey::Closure { .. }
            | FnKey::TupleDictFn { .. }
            | FnKey::DynForward { .. }
            | FnKey::IfaceEntry { .. }
            | FnKey::ModCons { .. }
            | FnKey::Trampoline(_) => return Ok(None),
        }))
    }

    /// The item of the function `f`.
    fn function(&mut self, f: &'a Function, name: String) -> Result<Item, Ice> {
        let plain = self.function_body(f, false)?;
        let counted = self.function_body(f, true)?;
        let params = f
            .params
            .iter()
            .enumerate()
            .map(|(n, &p)| {
                let decl = f.local(p)?;
                let may_hold =
                    decl.repr == Repr::Value && decl.ty.is_none_or(|ty| !self.defs.handle_free(ty));
                Ok(Param {
                    kind: match decl.repr {
                        Repr::Float | Repr::F32 => ParamKind::Unboxed,
                        Repr::Value
                        | Repr::Int
                        | Repr::Bool
                        | Repr::I8
                        | Repr::I16
                        | Repr::I32
                        | Repr::I64
                        | Repr::U8
                        | Repr::U16
                        | Repr::U32
                        | Repr::U64 => ParamKind::Plain,
                    },
                    release: may_hold && f.borrow.is_borrowed(n),
                })
            })
            .collect::<Result<Vec<_>, Ice>>()?;
        Ok(Item {
            name: name.into(),
            home: None,
            kind: ItemKind::Function,
            params,
            ret: match f.ret {
                Repr::Float => Ret::Float,
                Repr::F32 => Ret::F32,
                Repr::Value
                | Repr::Int
                | Repr::Bool
                | Repr::I8
                | Repr::I16
                | Repr::I32
                | Repr::I64
                | Repr::U8
                | Repr::U16
                | Repr::U32
                | Repr::U64 => Ret::Uniform,
            },
            entry: f.entry_loc.and_then(|id| f.strings.get(id)).cloned(),
            makes_handles: plain.1,
            counted: (counted.0 != plain.0).then_some(counted.0),
            body: plain.0,
        })
    }

    /// The body of the function `f`, and whether it can make a handle.
    fn function_body(
        &mut self,
        f: &'a Function,
        counted: bool,
    ) -> Result<(crate::record::Body, bool), Ice> {
        let mut item = ItemCx::new(counted);
        let (params, body) = build::item_function(self, &mut item, f)?;
        let func = Func {
            id: 0,
            params,
            body,
        };
        let makes = item.makes_handles;
        let body = print::function(&func, item)
            .map_err(|ice| Ice::new(format!("in {:?}: {ice}; {func:?}", f.key)))?;
        Ok((body, makes))
    }

    /// The item of a static object.
    fn static_item(&mut self, object: &'a StaticObject) -> Result<Item, Ice> {
        let name = self
            .statics
            .get(object.id.index())
            .cloned()
            .ok_or_else(|| Ice::new("a static object without a name"))?;
        let plain = self.static_body(object, false)?;
        let counted = self.static_body(object, true)?;
        let home = (object.module != self.mir.path).then(|| object.module.clone());
        Ok(Item {
            name,
            home,
            kind: ItemKind::Value,
            params: Vec::new(),
            ret: Ret::Uniform,
            entry: None,
            makes_handles: plain.1,
            counted: (counted.0 != plain.0).then_some(counted.0),
            body: plain.0,
        })
    }

    /// The body of a static object, and whether its code can make a handle.
    /// The code in a dictionary counts as any other does: the forwarder of a
    /// `dyn` value takes the value out of its box and gives it away.
    fn static_body(
        &mut self,
        object: &'a StaticObject,
        counted: bool,
    ) -> Result<(crate::record::Body, bool), Ice> {
        let mut item = ItemCx::new(counted);
        let mut holds = Vec::new();
        let value = self.static_value(object, &mut item, &mut holds)?;
        let makes = item.makes_handles;
        let mut body = print::value(&value, item)?;
        body.holds = holds;
        Ok((body, makes))
    }

    /// The value of a static object. The functions inside it go to `holds`.
    fn static_value(
        &mut self,
        object: &'a StaticObject,
        item: &mut ItemCx,
        holds: &mut Vec<Atom>,
    ) -> Result<Expr, Ice> {
        if let LayoutRef::Closure(_) = object.layout {
            let Some((Const::Code(key), captures)) = object.fields.split_first() else {
                return Err(Ice::new("a static function value without code"));
            };
            let mut env = Vec::with_capacity(captures.len());
            for c in captures {
                env.push(build::Capture {
                    expr: self.constant(c, &object.strings)?,
                    known: self.const_atoms(c)?,
                    holds: false,
                });
            }
            let this = match self.statics.get(object.id.index()).cloned() {
                Some(name) => Expr::Sym(self.item(&name)?),
                None => return Err(Ice::new("a static object without a name")),
            };
            let value = build::function_value(self, item, *key, env, this)?;
            holds.push(value.atom);
            return Ok(value.expr);
        }
        let mut fields = Vec::with_capacity(object.fields.len());
        for c in &object.fields {
            fields.push(self.constant(c, &object.strings)?);
            holds.extend(self.const_atoms(c)?);
        }
        self.object(object.layout, fields)
    }

    /// A constant, whose string is in `strings`.
    fn constant(
        &mut self,
        c: &Const,
        strings: &cheby_iface::IndexVec<cheby_mir::StrId, Box<str>>,
    ) -> Result<Expr, Ice> {
        Ok(match c {
            Const::Int(n) => Expr::int(*n),
            Const::Float(bits) => arith::float(f64::from_bits(*bits)),
            Const::Bool(b) => Expr::Bool(*b),
            Const::Sized { repr, bits } => arith::sized(*repr, *bits)?,
            Const::Str(id) => Expr::Str(
                strings
                    .get(*id)
                    .cloned()
                    .ok_or_else(|| Ice::new("a string constant without its text"))?,
            ),
            Const::Nil => Expr::Undefined,
            Const::StaticCtor(def) => self.static_ctor(*def)?,
            Const::FnValue(def) => Expr::FnValue(self.item_of(*def)?),
            Const::EmptyList => Expr::Sym(self.runtime("list.mjs", "$EmptyList")?),
            Const::Static(id) if self.mir.static_object(*id).is_some_and(is_dyn_show) => {
                Expr::Sym(self.runtime("gen.mjs", "$dShow")?)
            }
            Const::Static(id) => {
                let name = self
                    .statics
                    .get(id.index())
                    .cloned()
                    .ok_or_else(|| Ice::new("a constant names no static object"))?;
                Expr::Sym(self.item(&name)?)
            }
            Const::BuiltinDesc(d) => Expr::Sym(self.runtime("gen.mjs", builtin_desc(*d))?),
            Const::ErrNil => Expr::Sym(self.rt("$ErrNil")?),
            Const::Code(_) | Const::Ctx => {
                return Err(Ice::new(format!(
                    "the constant {c:?} reached the JS emitter"
                )));
            }
        })
    }

    /// The functions that a constant is or holds.
    fn const_atoms(&mut self, c: &Const) -> Result<Vec<Atom>, Ice> {
        Ok(match c {
            Const::FnValue(def) => vec![Atom::Item(self.item_of(*def)?)],
            Const::Static(id)
                if self
                    .mir
                    .static_object(*id)
                    .is_some_and(|s| s.kind != StaticKind::Desc) =>
            {
                let name = self
                    .statics
                    .get(id.index())
                    .cloned()
                    .ok_or_else(|| Ice::new("a constant names no static object"))?;
                vec![Atom::Item(self.item(&name)?)]
            }
            Const::Static(_)
            | Const::Int(_)
            | Const::Float(_)
            | Const::Bool(_)
            | Const::Sized { .. }
            | Const::Str(_)
            | Const::Nil
            | Const::StaticCtor(_)
            | Const::EmptyList
            | Const::BuiltinDesc(_)
            | Const::ErrNil
            | Const::Code(_)
            | Const::Ctx => Vec::new(),
        })
    }

    /// The shared object of a constructor without fields.
    fn static_ctor(&mut self, def: DefId) -> Result<Expr, Ice> {
        let name = match def {
            builtin::TRUE => return Ok(Expr::Bool(true)),
            builtin::FALSE => return Ok(Expr::Bool(false)),
            builtin::NIL => return Ok(Expr::Undefined),
            builtin::NONE => "$None",
            builtin::LESS => "$Less",
            builtin::EQUAL => "$Equal",
            builtin::GREATER => "$Greater",
            _ => {
                let name = types::ctor_name(self, def)?;
                return Ok(Expr::Sym(self.item(&name)?));
            }
        };
        Ok(Expr::Sym(self.rt(name)?))
    }

    /// A new object of `layout` with `fields`.
    fn object(&mut self, layout: LayoutRef, fields: Vec<Expr>) -> Result<Expr, Ice> {
        Ok(match layout {
            LayoutRef::Ctor(def) => types::new_object(self, def, fields)?,
            LayoutRef::Tuple(n @ 2..=8) => Expr::New(self.rt(&format!("$T{n}"))?, fields),
            LayoutRef::Tuple(_) => Expr::New(self.rt("$TN")?, vec![Expr::Array(fields)]),
            LayoutRef::Dict { fns, .. } => {
                let names = (0..fields.len()).map(|n| dict_field(n, fns));
                Expr::Object(names.zip(fields).collect())
            }
            LayoutRef::Dyn => Expr::New(self.rt("$Dyn")?, fields),
            LayoutRef::Desc { .. } => {
                let mut fields = fields.into_iter();
                let nominal = fields
                    .next()
                    .ok_or_else(|| Ice::new("a descriptor without its type"))?;
                Expr::New(
                    self.rt("$Desc")?,
                    vec![nominal, Expr::Array(fields.collect())],
                )
            }
            LayoutRef::DescNominal => Expr::New(self.rt("$Nominal")?, fields),
            LayoutRef::Builtin(_) | LayoutRef::Closure(_) => {
                return Err(Ice::new(format!(
                    "the JS emitter makes no object of {layout:?}"
                )));
            }
        })
    }
}

/// The name of field `n` of a dictionary with `fns` functions.
fn dict_field(n: usize, fns: u32) -> Box<str> {
    let fns = usize::try_from(fns).unwrap_or(usize::MAX);
    match n.checked_sub(1) {
        None => "d".into(),
        Some(n) if n < fns => format!("f{n}").into(),
        Some(n) => format!("e{}", n.saturating_sub(fns)).into(),
    }
}

/// Whether `object` is the descriptor of `dyn Show`. The interface is built
/// in, so no module is the home of its descriptor, and the runtime has it.
fn is_dyn_show(object: &StaticObject) -> bool {
    object.layout == LayoutRef::DescNominal && object.module.is_empty()
}

/// The export of `gen.mjs` that is the nominal descriptor `d`.
const fn builtin_desc(d: BuiltinDesc) -> &'static str {
    match d {
        BuiltinDesc::Int => "$dInt",
        BuiltinDesc::Float => "$dFloat",
        BuiltinDesc::F32 => "$dF32",
        BuiltinDesc::I8 => "$dI8",
        BuiltinDesc::I16 => "$dI16",
        BuiltinDesc::I32 => "$dI32",
        BuiltinDesc::I64 => "$dI64",
        BuiltinDesc::U8 => "$dU8",
        BuiltinDesc::U16 => "$dU16",
        BuiltinDesc::U32 => "$dU32",
        BuiltinDesc::U64 => "$dU64",
        BuiltinDesc::Bool => "$dBool",
        BuiltinDesc::Nil => "$dNil",
        BuiltinDesc::String => "$dString",
        BuiltinDesc::Bytes => "$dBytes",
        BuiltinDesc::List => "$dList",
        BuiltinDesc::Map => "$dMap",
        BuiltinDesc::Set => "$dSet",
        BuiltinDesc::Option => "$dOption",
        BuiltinDesc::Result => "$dResult",
        BuiltinDesc::Order => "$dOrder",
        BuiltinDesc::Tuple => "$dTuple",
        BuiltinDesc::Fn => "$dFn",
    }
}

/// A list of statements.
type Block = Vec<Stmt>;
