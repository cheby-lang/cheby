//! The stable textual form of MIR (D1), used by goldens and by
//! the determinism check.
//!
//! ```text
//! module hello_world
//!
//! fn hello_world::main() -> value check str#0 {
//!   str#0 = "src/main.cheby:5:4"
//!   str#1 = "Hello, world!"
//! bb0:
//!   _0: value = const str#1
//!   tail_call std::io::println(_0)
//! }
//! ```
//!
//! Grammar:
//!
//! - The header: `module <path>`, `tests <path>` or `entries`.
//! - Each function: `fn <key>[ [c] ](<params>) -> <repr>[ check str#K] {`,
//!   then the line `entry unwind bbN` when the function has an entry pad
//!   and the line `precounted` when its body was generated with its
//!   counts (D-698, D-693), then the string table `str#N = "<text>"`, then
//!   blocks `bbN(<params>):` with statements `_N: <repr> = <rvalue>`,
//!   `<rvalue>` (evaluated for effect), `dup _N`, `drop _N`,
//!   `clear_unwind` and one terminator, then `}`. A statement or
//!   terminator with an unwind edge ends with ` ; unwind bbN`. The hidden
//!   `ctx` parameter is not printed. A function without edges, entry pad
//!   or `precounted` prints exactly as before they existed.
//! - Terminators: `return <op>`, `tail_call <callee>(<args>)`,
//!   `goto bbN(<args>)`, `branch <op>, bbN, bbM`,
//!   `switch <op> [<v> => bbN, …, _ => bbM]`,
//!   `panic <kind>[ <op>] at str#K`, `unreachable`, `resume`.
//! - Keys: `<item path>`, `shim <path>`, `closure <owner>#<n>`,
//!   `const_init <path>`, `test <path>`, `entry main(<path>)`,
//!   `entry test(<path>)`, `entry const(<path>)`, `entry repl(<n>)`,
//!   `trampoline <n>`, `tuple_dict_fn <iface fn>/<arity>`,
//!   `dyn_forward <iface fn> for dyn <interface>`,
//!   `continuation <owner>#<n>` (D-780).
//! - Constants: `int N`, `float F`, `bool B`, `<sized repr> N`, `str#N`,
//!   `nil`, `ctor <path>`, `fn <path>`, `code <key>`, `empty_list`,
//!   `static#N`, `builtin_desc <name>`, `ctx` (the fiber's context, only
//!   as a foreign call's first argument) and `static Err(Nil)`.
//!   An operand prints a constant as `const <constant>`.
//! - Layouts: `string`, `bytes`, `boxed_int`, `boxed_float`, `boxed_f32`,
//!   `boxed_u64`, `ctor <path>`, `tuple/N`, `closure/N`,
//!   `dict/<fns>+<embedded>`, `dyn`, `desc/N`, `desc_nominal`.
//! - Rvalues: `<operand>`, `call <callee>(<args>)`,
//!   `call_foreign "<symbol>"(borrow <args>) -> <ctype>`,
//!   `call_runtime <helper>(<args>)` with `borrow ` before each borrowed
//!   argument, `alloc <layout>(<fields>)`, `alloc_placeholder <layout>`,
//!   `init_field _N.<i> of <layout> = <op>` (D-720),
//!   `field _N.<i> of <layout>`,
//!   `read_layout _N`, `load_const <path>`, `box <repr> <op>`,
//!   `unbox <repr> <op>`, `checked <op> <repr> <a>, <b> at str#K`,
//!   `compare <op> <repr> <a>, <b>`, `float_arith <op> <repr> <a>, <b>`,
//!   `bitwise <op> <repr> <a>, <b>`, `float_neg <repr> <op>`, `not <op>`,
//!   `read_tag <op> of <option|result|order|type path>`.
//! - After the functions, in this order and each line once:
//!   `layout <layout>: <Type>.<Ctor> tag <n> key <hex>[ record]
//!   [<fields>]` per own layout in unit order, the same with
//!   `foreign_layout` per foreign layout in [`crate::LayoutRef`] order
//!   (fields `[name: ]<repr> @<offset>`, then ` hooks(<eq>, <hash>,
//!   <debug>)` when set), `callee <path>(<reprs>) -> <repr>` per direct
//!   callee by `DefId`, and `static#N <kind> <module>$<name> =
//!   <layout>(<consts>)` followed by ` str#K = "<text>"` per string of
//!   its own table, per static in id order. A blank line separates them
//!   from the functions when there are any.
//! - Borrowing (D-715) reuses the `borrow ` prefix: a borrowed parameter
//!   prints as `borrow _N: <repr>` in its function's header, a borrowed
//!   argument of a call or tail call as `borrow <op>`, and a borrowed
//!   parameter of a callee line as `borrow <repr>`. A function, call and
//!   callee that borrow nothing print as before borrowing existed.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use cheby_iface::Ice;

use crate::borrow::BorrowMask;
use crate::ir::{
    Abi, BlockId, BuiltinLayout, Callee, Const, EntryKind, FnKey, Function, JsCallee, JsParam,
    JsRet, JsValue, LayoutRef, Local, MirModule, Operand, Rvalue, Stmt, TagType, Terminator,
    UnitKind, UseKind,
};
use crate::layout::LayoutDesc;
use crate::repr::Repr;

/// The text of a unit.
///
/// # Errors
///
/// An [`Ice`] if the unit mentions a def it has no name for, or a local
/// it does not declare.
pub fn dump(module: &MirModule) -> Result<String, Ice> {
    let mut out = String::new();
    match module.unit {
        UnitKind::Code(_) => {
            let _ = writeln!(out, "module {}", module.path);
        }
        UnitKind::Tests(_) => {
            let _ = writeln!(out, "tests {}", module.path);
        }
        UnitKind::Entries => out.push_str("entries\n"),
    }
    for f in &module.functions {
        out.push('\n');
        dump_function_into(&mut out, module, f)?;
    }
    let mut tail = String::new();
    for desc in &module.layouts {
        layout_line(&mut tail, module, "layout", desc)?;
    }
    for desc in &module.foreign_layouts {
        layout_line(&mut tail, module, "foreign_layout", desc)?;
    }
    for decl in &module.callees {
        let params: Vec<String> = decl
            .sig
            .params
            .iter()
            .enumerate()
            .map(|(n, r)| format!("{}{}", borrow_prefix(decl.sig.borrow, n), r.name()))
            .collect();
        let _ = writeln!(
            tail,
            "callee {}({}) -> {}",
            def(module, decl.def)?,
            params.join(", "),
            decl.sig.ret
        );
    }
    for s in &module.statics {
        let fields = s
            .fields
            .iter()
            .map(|c| constant(module, c))
            .collect::<Result<Vec<_>, Ice>>()?
            .join(", ");
        let _ = write!(
            tail,
            "static#{} {} {}${} = {}({fields})",
            s.id.as_u32(),
            s.kind.name(),
            s.module,
            s.name,
            layout(module, s.layout)?
        );
        for (id, text) in s.strings.iter_enumerated() {
            let _ = write!(tail, " str#{} = \"{}\"", id.as_u32(), text.escape_debug());
        }
        tail.push('\n');
    }
    if !tail.is_empty() {
        out.push('\n');
        out.push_str(&tail);
    }
    Ok(out)
}

fn layout_line(out: &mut String, m: &MirModule, what: &str, desc: &LayoutDesc) -> Result<(), Ice> {
    let fields: Vec<String> = desc
        .fields
        .iter()
        .map(|f| match &f.name {
            Some(name) => format!("{name}: {} @{}", f.repr, f.offset),
            None => format!("{} @{}", f.repr, f.offset),
        })
        .collect();
    let _ = write!(
        out,
        "{what} {}: {}.{} tag {} key {:016x}{} [{}]",
        layout(m, desc.layout)?,
        desc.type_name,
        desc.ctor_name,
        desc.tag,
        desc.type_key,
        if desc.record { " record" } else { "" },
        fields.join(", ")
    );
    if let Some([eq, hash, debug]) = desc.hooks {
        let _ = write!(
            out,
            " hooks({}, {}, {})",
            def(m, eq)?,
            def(m, hash)?,
            def(m, debug)?
        );
    }
    out.push('\n');
    Ok(())
}

/// The text of one function of `module`.
///
/// # Errors
///
/// As [`dump`].
pub fn dump_function(module: &MirModule, f: &Function) -> Result<String, Ice> {
    let mut out = String::new();
    dump_function_into(&mut out, module, f)?;
    Ok(out)
}

fn dump_function_into(out: &mut String, m: &MirModule, f: &Function) -> Result<(), Ice> {
    let key = key_text(m, f.key)?;
    let abi = match f.abi {
        Abi::Cheby => "",
        Abi::C => " [c] ",
    };
    let params = f
        .params
        .iter()
        .enumerate()
        .map(|(n, &p)| {
            Ok(format!(
                "{}{}: {}",
                borrow_prefix(f.borrow, n),
                local(p),
                f.local(p)?.repr
            ))
        })
        .collect::<Result<Vec<_>, Ice>>()?
        .join(", ");
    let _ = write!(out, "fn {key}{abi}({params}) -> {}", f.ret);
    if let Some(loc) = f.entry_loc {
        let _ = write!(out, " check str#{}", loc.as_u32());
    }
    out.push_str(" {\n");
    if let Some(pad) = f.entry_unwind {
        let _ = writeln!(out, "  entry unwind bb{}", pad.as_u32());
    }
    if f.precounted {
        out.push_str("  precounted\n");
    }
    for (id, text) in f.strings.iter_enumerated() {
        let _ = writeln!(out, "  str#{} = \"{}\"", id.as_u32(), text.escape_debug());
    }
    for (id, block) in f.blocks.iter_enumerated() {
        let _ = write!(out, "bb{}", id.as_u32());
        if !block.params.is_empty() {
            let params = block
                .params
                .iter()
                .map(|&p| Ok(format!("{}: {}", local(p), f.local(p)?.repr)))
                .collect::<Result<Vec<_>, Ice>>()?
                .join(", ");
            let _ = write!(out, "({params})");
        }
        out.push_str(":\n");
        // By instruction, the first edge of each, as `unwind_target` reads
        // them, without a search per statement; also for edges that are
        // not sorted yet (a dump of invalid MIR).
        let mut edges: BTreeMap<u32, BlockId> = BTreeMap::new();
        for &(i, pad) in &block.unwind {
            edges.entry(i).or_insert(pad);
        }
        let edge = |out: &mut String, i: usize| {
            if let Some(pad) = u32::try_from(i).ok().and_then(|i| edges.get(&i)) {
                let _ = write!(out, " ; unwind bb{}", pad.as_u32());
            }
        };
        for (i, stmt) in block.stmts.iter().enumerate() {
            out.push_str("  ");
            match stmt {
                Stmt::Assign { dst, value } => {
                    let _ = write!(
                        out,
                        "{}: {} = {}",
                        local(*dst),
                        f.local(*dst)?.repr,
                        rvalue(m, value)?
                    );
                }
                Stmt::Eval(value) => out.push_str(&rvalue(m, value)?),
                Stmt::Dup(l) => {
                    let _ = write!(out, "dup {}", local(*l));
                }
                Stmt::Drop(l) => {
                    let _ = write!(out, "drop {}", local(*l));
                }
                Stmt::DropKeep {
                    local: x,
                    layout: l,
                    keep,
                } => {
                    let _ = write!(
                        out,
                        "drop {} of {}{}",
                        local(*x),
                        layout(m, *l)?,
                        keep_text(keep)
                    );
                }
                Stmt::ClearUnwind => out.push_str("clear_unwind"),
            }
            edge(out, i);
            out.push('\n');
        }
        out.push_str("  ");
        out.push_str(&terminator(m, &block.term)?);
        edge(out, block.stmts.len());
        out.push('\n');
    }
    out.push_str("}\n");
    Ok(())
}

fn local(l: Local) -> String {
    format!("_{}", l.as_u32())
}

/// ` keep [_5 @0, _7 @2]`: a keep list (D-850), in its order;
/// nothing when it is empty.
fn keep_text(keep: &[(u32, Local)]) -> String {
    if keep.is_empty() {
        return String::new();
    }
    let items: Vec<String> = keep
        .iter()
        .map(|&(i, p)| format!("{} @{i}", local(p)))
        .collect();
    format!(" keep [{}]", items.join(", "))
}

fn def(m: &MirModule, d: cheby_iface::DefId) -> Result<String, Ice> {
    Ok(m.name(d)?.path())
}

fn key_text(m: &MirModule, key: FnKey) -> Result<String, Ice> {
    Ok(match key {
        FnKey::Item(d) => def(m, d)?,
        FnKey::ValueShim(d) => format!("shim {}", def(m, d)?),
        FnKey::Closure { owner, index } => format!("closure {}#{index}", def(m, owner)?),
        FnKey::ConstInit(d) => format!("const_init {}", def(m, d)?),
        FnKey::Test(d) => format!("test {}", def(m, d)?),
        FnKey::Entry(EntryKind::Main(d)) => format!("entry main({})", def(m, d)?),
        FnKey::Entry(EntryKind::Test(d)) => format!("entry test({})", def(m, d)?),
        FnKey::Entry(EntryKind::Const(d)) => format!("entry const({})", def(m, d)?),
        FnKey::Entry(EntryKind::Repl(n)) => format!("entry repl({n})"),
        FnKey::Trampoline(n) => format!("trampoline {n}"),
        FnKey::TupleDictFn { iface_fn, arity } => {
            format!("tuple_dict_fn {}/{arity}", def(m, iface_fn)?)
        }
        FnKey::DynForward {
            iface_fn,
            dyn_iface,
            tail,
        } => format!(
            "dyn_forward{} {} for dyn {}",
            if tail { " tail" } else { "" },
            def(m, iface_fn)?,
            def(m, dyn_iface)?
        ),
        FnKey::IfaceEntry {
            iface_fn,
            tail,
            omit,
        } => format!(
            "iface_entry{}{} {}",
            if tail { " tail" } else { "" },
            if omit { " omit" } else { "" },
            def(m, iface_fn)?
        ),
        FnKey::Continuation { owner, index } => {
            format!("continuation {}#{index}", def(m, owner)?)
        }
        FnKey::Specialized {
            owner,
            index,
            origin,
        } => format!("spec {}#{index} of {}", def(m, owner)?, def(m, origin)?),
        FnKey::ModCons {
            owner,
            closure: None,
        } => format!("mod_cons {}", def(m, owner)?),
        FnKey::ModCons {
            owner,
            closure: Some(index),
        } => format!("mod_cons closure {}#{index}", def(m, owner)?),
    })
}

fn constant(m: &MirModule, c: &Const) -> Result<String, Ice> {
    Ok(match c {
        Const::Int(n) => format!("int {n}"),
        Const::Float(bits) => format!("float {:?}", f64::from_bits(*bits)),
        Const::Bool(b) => format!("bool {b}"),
        Const::Sized { repr, bits } => format!("{repr} {}", sized_text(*repr, *bits)),
        Const::Str(id) => format!("str#{}", id.as_u32()),
        Const::Nil => "nil".to_owned(),
        Const::StaticCtor(d) => format!("ctor {}", def(m, *d)?),
        Const::FnValue(d) => format!("fn {}", def(m, *d)?),
        Const::Code(key) => format!("code <{}>", key_text(m, *key)?),
        Const::EmptyList => "empty_list".to_owned(),
        Const::Static(id) => format!("static#{}", id.as_u32()),
        Const::BuiltinDesc(d) => format!("builtin_desc {}", d.name()),
        Const::Ctx => "ctx".to_owned(),
        Const::ErrNil => "static Err(Nil)".to_owned(),
    })
}

/// A sized constant's value as written in source.
fn sized_text(repr: Repr, bits: u64) -> String {
    match repr {
        Repr::I8 | Repr::I16 | Repr::I32 | Repr::I64 | Repr::Int => bits.cast_signed().to_string(),
        Repr::F32 => {
            let low = u32::try_from(bits & u64::from(u32::MAX)).unwrap_or(0);
            format!("{:?}", f32::from_bits(low))
        }
        Repr::Float => format!("{:?}", f64::from_bits(bits)),
        Repr::Value | Repr::Bool | Repr::U8 | Repr::U16 | Repr::U32 | Repr::U64 => bits.to_string(),
    }
}

fn operand(m: &MirModule, op: &Operand) -> Result<String, Ice> {
    match op {
        Operand::Local(l) => Ok(local(*l)),
        Operand::Const(c) => Ok(format!("const {}", constant(m, c)?)),
    }
}

/// `borrow ` for a parameter or argument at `n` that `mask` borrows.
fn borrow_prefix(mask: BorrowMask, n: usize) -> &'static str {
    if mask.is_borrowed(n) { "borrow " } else { "" }
}

/// The arguments of a Cheby call, each borrowed one after `borrow `.
fn call_args(m: &MirModule, c: &Callee, args: &[Operand]) -> Result<String, Ice> {
    let mask = c.borrow_mask();
    Ok(args
        .iter()
        .enumerate()
        .map(|(n, op)| Ok(format!("{}{}", borrow_prefix(mask, n), operand(m, op)?)))
        .collect::<Result<Vec<_>, Ice>>()?
        .join(", "))
}

fn operands(m: &MirModule, ops: &[Operand], prefix: &str) -> Result<String, Ice> {
    Ok(ops
        .iter()
        .map(|op| Ok(format!("{prefix}{}", operand(m, op)?)))
        .collect::<Result<Vec<_>, Ice>>()?
        .join(", "))
}

/// The arguments of a JS call, each with how it crosses when it is not
/// passed as it is.
fn js_args(m: &MirModule, callee: &JsCallee, args: &[Operand]) -> Result<String, Ice> {
    Ok(args
        .iter()
        .enumerate()
        .map(|(n, op)| {
            let kind = match callee.params.get(n) {
                Some(JsParam::External) => "external ".to_owned(),
                Some(JsParam::Function(params)) => {
                    let params: Vec<String> = params.iter().map(js_value).collect();
                    format!("fn({}) ", params.join(", "))
                }
                Some(JsParam::Plain(_)) | None => String::new(),
            };
            Ok(format!("borrow {kind}{}", operand(m, op)?))
        })
        .collect::<Result<Vec<_>, Ice>>()?
        .join(", "))
}

/// What foreign code hands over: a representation or an external type.
fn js_value(value: &JsValue) -> String {
    match value {
        JsValue::Plain(repr) => repr.to_string(),
        JsValue::External(ty) => format!("external {}::{}", ty.module, ty.name),
    }
}

fn callee(m: &MirModule, c: &Callee) -> Result<String, Ice> {
    Ok(match c {
        Callee::Direct(d) | Callee::Borrowing(d, _) => def(m, *d)?,
        Callee::Code(key) => format!("<{}>", key_text(m, *key)?),
        Callee::Indirect(l) => local(*l),
    })
}

fn layout(m: &MirModule, l: LayoutRef) -> Result<String, Ice> {
    Ok(match l {
        LayoutRef::Builtin(b) => match b {
            BuiltinLayout::String => "string",
            BuiltinLayout::Bytes => "bytes",
            BuiltinLayout::BoxedInt => "boxed_int",
            BuiltinLayout::BoxedFloat => "boxed_float",
            BuiltinLayout::BoxedF32 => "boxed_f32",
            BuiltinLayout::BoxedU64 => "boxed_u64",
        }
        .to_owned(),
        LayoutRef::Ctor(d) => format!("ctor {}", def(m, d)?),
        LayoutRef::Tuple(n) => format!("tuple/{n}"),
        LayoutRef::Closure(n) => format!("closure/{n}"),
        LayoutRef::Dict { fns, embedded } => format!("dict/{fns}+{embedded}"),
        LayoutRef::Dyn => "dyn".to_owned(),
        LayoutRef::Desc { args } => format!("desc/{args}"),
        LayoutRef::DescNominal => "desc_nominal".to_owned(),
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "one arm per rvalue, in declaration order"
)]
fn rvalue(m: &MirModule, value: &Rvalue) -> Result<String, Ice> {
    Ok(match value {
        Rvalue::Use(op) => operand(m, op)?,
        Rvalue::Call { callee: c, args } => {
            format!("call {}({})", callee(m, c)?, call_args(m, c, args)?)
        }
        // The marker appears only on an `@blocking` call, so the dumps of
        // every other call are unchanged.
        Rvalue::CallForeign {
            symbol,
            sig,
            args,
            blocking,
        } => format!(
            "call_foreign {}\"{}\"({}) -> {}",
            if *blocking { "blocking " } else { "" },
            symbol.escape_debug(),
            operands(m, args, "borrow ")?,
            sig.ret
        ),
        Rvalue::CallJs { callee, args } => format!(
            "call_js {}\"{}\" \"{}\"({}) -> {}",
            if callee.is_async { "async " } else { "" },
            callee.file.escape_debug(),
            callee.name.escape_debug(),
            js_args(m, callee, args)?,
            match &callee.ret {
                JsRet::Nil => "nil".to_owned(),
                JsRet::Value(value) => js_value(value),
            }
        ),
        Rvalue::CallRuntime { func, args } => {
            let params = func.params();
            let args = args
                .iter()
                .enumerate()
                .map(|(n, op)| {
                    let borrowed = matches!(params.get(n), Some((_, UseKind::Borrowed)));
                    let prefix = if borrowed { "borrow " } else { "" };
                    Ok(format!("{prefix}{}", operand(m, op)?))
                })
                .collect::<Result<Vec<_>, Ice>>()?
                .join(", ");
            format!("call_runtime {}({args})", func.name())
        }
        Rvalue::Alloc { layout: l, fields } => {
            format!("alloc {}({})", layout(m, *l)?, operands(m, fields, "")?)
        }
        Rvalue::AllocPlaceholder { layout: l } => format!("alloc_placeholder {}", layout(m, *l)?),
        Rvalue::DropReuse {
            local: x,
            layout: l,
            keep,
        } => {
            format!(
                "drop_reuse {} of {}{}",
                local(*x),
                layout(m, *l)?,
                keep_text(keep)
            )
        }
        Rvalue::AllocReuse {
            token,
            layout: l,
            fields,
        } => format!(
            "alloc_reuse {}, {}({})",
            local(*token),
            layout(m, *l)?,
            operands(m, fields, "")?
        ),
        Rvalue::InitField {
            obj,
            layout: l,
            field,
            value,
        } => format!(
            "init_field {}.{field} of {} = {}",
            local(*obj),
            layout(m, *l)?,
            operand(m, value)?
        ),
        Rvalue::Field {
            base,
            layout: l,
            field,
        } => format!("field {}.{field} of {}", local(*base), layout(m, *l)?),
        Rvalue::HoleAddr {
            base,
            layout: l,
            field,
        } => format!("hole_addr {}.{field} of {}", local(*base), layout(m, *l)?),
        Rvalue::StoreHole { hole, value } => {
            format!("store_hole {} = {}", operand(m, hole)?, operand(m, value)?)
        }
        Rvalue::ReadLayout { base } => format!("read_layout {}", local(*base)),
        Rvalue::LoadConst(d) => format!("load_const {}", def(m, *d)?),
        Rvalue::Box { value, from } => format!("box {from} {}", operand(m, value)?),
        Rvalue::Unbox { value, to } => format!("unbox {to} {}", operand(m, value)?),
        Rvalue::Checked {
            op,
            lhs,
            rhs,
            repr,
            loc,
        } => format!(
            "checked {} {repr} {}, {} at str#{}",
            op.name(),
            operand(m, lhs)?,
            operand(m, rhs)?,
            loc.as_u32()
        ),
        Rvalue::Compare { op, lhs, rhs, repr } => format!(
            "compare {} {repr} {}, {}",
            op.name(),
            operand(m, lhs)?,
            operand(m, rhs)?
        ),
        Rvalue::FloatArith { op, lhs, rhs, repr } => format!(
            "float_arith {} {repr} {}, {}",
            op.name(),
            operand(m, lhs)?,
            operand(m, rhs)?
        ),
        Rvalue::Bitwise { op, lhs, rhs, repr } => format!(
            "bitwise {} {repr} {}, {}",
            op.name(),
            operand(m, lhs)?,
            operand(m, rhs)?
        ),
        Rvalue::FloatNeg { value, repr } => format!("float_neg {repr} {}", operand(m, value)?),
        Rvalue::Convert { value, from, to } => {
            format!("convert {from} {to} {}", operand(m, value)?)
        }
        Rvalue::FloatSqrt { value, repr } => format!("float_sqrt {repr} {}", operand(m, value)?),
        Rvalue::Wrapping { op, lhs, rhs, repr } => format!(
            "wrapping {} {repr} {}, {}",
            op.name(),
            operand(m, lhs)?,
            operand(m, rhs)?
        ),
        Rvalue::Not(value) => format!("not {}", operand(m, value)?),
        Rvalue::ReadTag { base, ty } => {
            let ty = match ty {
                TagType::Option => "option".to_owned(),
                TagType::Result => "result".to_owned(),
                TagType::Order => "order".to_owned(),
                TagType::Adt(d) => def(m, *d)?,
            };
            format!("read_tag {} of {ty}", operand(m, base)?)
        }
    })
}

fn terminator(m: &MirModule, term: &Terminator) -> Result<String, Ice> {
    Ok(match term {
        Terminator::Return(op) => format!("return {}", operand(m, op)?),
        Terminator::TailCall { callee: c, args } => {
            format!("tail_call {}({})", callee(m, c)?, call_args(m, c, args)?)
        }
        Terminator::Goto { target, args } => {
            format!("goto bb{}({})", target.as_u32(), operands(m, args, "")?)
        }
        Terminator::Branch { cond, then_, else_ } => format!(
            "branch {}, bb{}, bb{}",
            operand(m, cond)?,
            then_.as_u32(),
            else_.as_u32()
        ),
        Terminator::Switch { on, cases, default } => {
            let mut arms: Vec<String> = cases
                .iter()
                .map(|(v, b)| format!("{v} => bb{}", b.as_u32()))
                .collect();
            if let Some(b) = default {
                arms.push(format!("_ => bb{}", b.as_u32()));
            }
            format!("switch {} [{}]", operand(m, on)?, arms.join(", "))
        }
        Terminator::Panic { kind, message, loc } => {
            let msg = match message {
                Some(op) => format!(" {}", operand(m, op)?),
                None => String::new(),
            };
            format!("panic {}{msg} at str#{}", kind.name(), loc.as_u32())
        }
        Terminator::Unreachable => "unreachable".to_owned(),
        Terminator::Resume => "resume".to_owned(),
    })
}
