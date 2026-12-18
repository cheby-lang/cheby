//! The constants of a JS build (D-2284): evaluated on the machine that
//! builds, as for native, and printed as JS values.
//!
//! The link decides which constants a program reaches, and only those are
//! evaluated. A constant that another shares whole is mentioned by name, so
//! it is built once.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use cheby_consteval::{
    ConstField, ConstGraph, ConstImage, ConstInfo, ConstObject, ConstRef, ConstTypes, const_graph,
};
use cheby_diag::{Diagnostic, SourceMap};
use cheby_iface::{DefId, DepView, Ice, ItemSig, ModuleId};
use cheby_js::record::Record;
use cheby_js::values::{Code, Values, constructor, part_name};
use cheby_mir::fold_consts::ConstValues;
use cheby_mir::{Const, Defs, MirOptions};
use cheby_runtime::layout::FieldKind;

use super::memo::Memo;
use crate::cache::Hash128;
use crate::frontend::Frontend;
use crate::load_set::{Start, Summaries};

/// The constants that a build evaluated, with those that they read.
pub(crate) struct Evaluated {
    /// In an order in which each comes after those that it reads.
    infos: Vec<ConstInfo>,
    values: Found,
}

/// The values of the constants of an [`Evaluated`].
enum Found {
    /// The images of a native evaluation.
    Images(Vec<ConstImage>),
    /// The graphs of an evaluation through the JS back end (D-2448).
    Graphs(Vec<ConstGraph>),
}

/// The walk that reaches the constants `wanted`.
pub(crate) fn starts(wanted: &[DefId]) -> Vec<Start<'static>> {
    wanted.iter().map(|&def| Start::Const(def)).collect()
}

/// Evaluates the constants that `starts` reach. `Err` holds their
/// diagnostics, sorted.
///
/// # Errors
///
/// An internal compiler error.
pub(crate) fn evaluate(
    front: &Frontend,
    sources: &SourceMap,
    starts: &[Start<'_>],
    mir: MirOptions,
) -> Result<Result<Evaluated, Vec<Diagnostic>>, Ice> {
    if starts.is_empty() {
        return Ok(Ok(Evaluated {
            infos: Vec::new(),
            values: Found::Images(Vec::new()),
        }));
    }
    let reach = Summaries::new(front)?.reach(starts)?;
    let (infos, images) = crate::backend::evaluated_constants(front, sources, &reach, mir)?;
    Ok(images.map(|images| Evaluated {
        infos,
        values: Found::Images(images),
    }))
}

impl Evaluated {
    /// The value of each constant by its path.
    fn graphs(&self) -> Result<BTreeMap<Box<str>, ConstGraph>, Ice> {
        let mut graphs: BTreeMap<Box<str>, ConstGraph> = BTreeMap::new();
        match &self.values {
            Found::Images(images) => {
                for image in images {
                    let graph = const_graph(&image.bytes)
                        .ok_or_else(|| Ice::new("the image of a constant does not decode"))?;
                    graphs.insert(graph.path.clone(), graph);
                }
            }
            Found::Graphs(found) => {
                for graph in found {
                    graphs.insert(graph.path.clone(), graph.clone());
                }
            }
        }
        Ok(graphs)
    }

    /// The values that an evaluation through the JS back end gave, a graph
    /// for each of `infos`, in their order (D-2448).
    pub(crate) const fn of_graphs(infos: Vec<ConstInfo>, graphs: Vec<ConstGraph>) -> Self {
        Self {
            infos,
            values: Found::Graphs(graphs),
        }
    }

    /// Whether it has a value of each of `wanted`.
    pub(crate) fn has_all(&self, wanted: &[DefId]) -> bool {
        wanted
            .iter()
            .all(|def| self.infos.iter().any(|info| info.def == *def))
    }

    /// The values that a release build folds into the readers of its
    /// constants, with `std`, std's literal ones.
    pub(crate) fn folded(&self, front: &Frontend, std: &[(String, Const)]) -> ConstValues {
        match &self.values {
            Found::Images(images) => {
                crate::cache::consts::folded_values(front, &self.infos, images, std)
            }
            // A build that evaluates through the JS back end folds nothing
            // yet (D-2448).
            Found::Graphs(_) => ConstValues::new(),
        }
    }
}

/// The constants `wanted`, and those that they share, as one record per
/// module. `defined` tells the modules whose constants other records hold.
/// A module's record comes from `memo` when its constants have the values
/// that they had.
///
/// # Errors
///
/// An [`Ice`] if a value is not of its constant's type.
pub(crate) fn records(
    front: &Frontend,
    wanted: &[DefId],
    evaluated: &Evaluated,
    defined: &dyn Fn(ModuleId) -> bool,
    memo: Option<&Memo<'_>>,
) -> Result<Vec<Record>, Ice> {
    let graphs = evaluated.graphs()?;
    let by_path: BTreeMap<&str, &ConstInfo> = evaluated
        .infos
        .iter()
        .map(|info| (&*info.path, info))
        .collect();
    let item = |def: DefId| {
        front
            .set
            .get(def.module)
            .and_then(|iface| iface.item(def.index))
    };
    let types = ConstTypes {
        types: &front.globals.types,
        item: &item,
    };
    let wanted: BTreeSet<DefId> = wanted.iter().copied().collect();
    let mut printed: BTreeMap<&str, ConstGraph> = BTreeMap::new();
    let mut work: Vec<&ConstInfo> = evaluated
        .infos
        .iter()
        .filter(|info| wanted.contains(&info.def))
        .collect();
    while let Some(info) = work.pop() {
        if defined(info.def.module) || printed.contains_key(&*info.path) {
            continue;
        }
        let mut graph = graphs
            .get(&info.path)
            .ok_or_else(|| Ice::new(format!("the constant `{}` has no value", info.path)))?
            .clone();
        graph.absorb(&graphs)?;
        let parts = graph.objects.iter().flat_map(ConstObject::parts);
        for part in parts.chain([&graph.root]) {
            if let ConstRef::Other { path, .. } = part {
                let other = by_path
                    .get(&**path)
                    .ok_or_else(|| Ice::new(format!("the constant `{path}` is unknown")))?;
                work.push(other);
            }
        }
        printed.insert(&info.path, graph);
    }
    let mut all: Vec<ModuleId> = front.order.clone();
    all.sort_unstable();
    let view = DepView::new(&front.set, &all);
    let defs = Defs {
        own: None,
        deps: &view,
        modules: &front.modules,
        globals: &front.globals,
    };
    // In the order of the evaluation, so a value follows those it mentions.
    let mut modules: Vec<(ModuleId, Vec<(&ConstInfo, ConstGraph)>)> = Vec::new();
    for info in &evaluated.infos {
        let Some(graph) = printed.remove(&*info.path) else {
            continue;
        };
        let module = info.def.module;
        match modules.iter_mut().find(|(m, _)| *m == module) {
            Some((_, all)) => all.push((info, graph)),
            None => modules.push((module, vec![(info, graph)])),
        }
    }
    let print = |module: ModuleId, all: &[(&ConstInfo, ConstGraph)]| {
        let path = front.modules.try_get(module)?.path.to_string();
        let mut values = Values::new(&path);
        for (info, graph) in all {
            let Some(ItemSig::Const(sig)) = item(info.def).map(|item| &item.sig) else {
                return Err(Ice::new(format!("`{}` is no constant", info.path)));
            };
            let mut graph = graph.clone();
            graph.annotate(sig.ty, &types)?;
            Printer::new(&graph, &info.path, &defs, &mut values)?.print()?;
        }
        Ok(values.finish())
    };
    modules
        .iter()
        .map(|(module, all)| {
            let Some(memo) = memo else {
                return print(*module, all);
            };
            let graphs: Vec<&ConstGraph> = all.iter().map(|(_, graph)| graph).collect();
            let values = Hash128::of(format!("{graphs:?}").as_bytes()).to_hex();
            memo.record(*module, &format!("constants {values}"), || {
                print(*module, all)
            })
        })
        .collect()
}

/// The JS name of the constant at `path`, `geo::shapes::limit`.
fn name_of(path: &str) -> Result<(&str, &str), Ice> {
    path.rsplit_once("::")
        .ok_or_else(|| Ice::new(format!("the constant `{path}` has no module")))
}

/// How deep the code of a value nests before a part gets a name of its own:
/// an engine parses nested code by recursion, and so does this printer write
/// it.
const DEEPEST: u32 = 24;
/// How many immediate values a line of a broken list holds.
const PER_LINE: usize = 16;
/// How many parts a list has on one line.
const ON_ONE_LINE: usize = 8;

/// Writes the value of one constant.
struct Printer<'a> {
    graph: &'a ConstGraph,
    module: &'a str,
    item: &'a str,
    defs: &'a Defs<'a>,
    values: &'a mut Values,
    /// The number of the part that each object with a name of its own is.
    named: BTreeMap<usize, usize>,
}

impl<'a> Printer<'a> {
    fn new(
        graph: &'a ConstGraph,
        path: &'a str,
        defs: &'a Defs<'a>,
        values: &'a mut Values,
    ) -> Result<Self, Ice> {
        let (module, item) = name_of(path)?;
        Ok(Self {
            graph,
            module,
            item,
            defs,
            values,
            named: named_parts(graph),
        })
    }

    fn print(mut self) -> Result<(), Ice> {
        let named: Vec<(usize, usize)> = self.named.iter().map(|(&at, &n)| (at, n)).collect();
        for (at, n) in named {
            let mut code = Code::default();
            self.object(&mut code, at, 0)?;
            let name = part_name(self.module, self.item, n);
            self.values.add(&name, code);
        }
        let mut code = Code::default();
        // The variable has the representation of the constant's type, where
        // a float has no box.
        match self.whole() {
            Some(ConstObject::Float(bits)) => code.push(&float(f64::from_bits(*bits))),
            Some(ConstObject::F32(bits)) => {
                code.push(&float(f64::from(f32::from_bits(*bits))));
            }
            _ => self.part(&mut code, &self.graph.root, 0)?,
        }
        let name = cheby_js::constant_name(self.module, self.item);
        self.values.add(&name, code);
        Ok(())
    }

    /// The object that the whole value is.
    fn whole(&self) -> Option<&'a ConstObject> {
        let ConstRef::Local(at) = &self.graph.root else {
            return None;
        };
        self.graph.objects.get(*at)
    }

    /// Writes an export of the runtime.
    fn runtime(&mut self, code: &mut Code, file: &str, name: &str) -> Result<(), Ice> {
        code.name(self.values.runtime(file, name)?);
        Ok(())
    }

    /// Writes a use of a value.
    fn part(&mut self, code: &mut Code, part: &'a ConstRef, indent: usize) -> Result<(), Ice> {
        match part {
            ConstRef::Int { value, wide } => code.push(&integer(*value, *wide)?),
            ConstRef::Nil => code.push("undefined"),
            ConstRef::Bool(b) => code.push(if *b { "true" } else { "false" }),
            ConstRef::Less => self.runtime(code, "rt.mjs", "$Less")?,
            ConstRef::Equal => self.runtime(code, "rt.mjs", "$Equal")?,
            ConstRef::Greater => self.runtime(code, "rt.mjs", "$Greater")?,
            ConstRef::None => self.runtime(code, "rt.mjs", "$None")?,
            ConstRef::EmptyList => self.runtime(code, "list.mjs", "$EmptyList")?,
            ConstRef::SomeInt { value, wide } => {
                self.start(code, "$Option", 0)?;
                code.push(&integer(i64::from(*value), *wide)?);
                code.push(")");
            }
            ConstRef::Local(at) => match self.named.get(at) {
                Some(&n) => {
                    let name = part_name(self.module, self.item, n);
                    code.name(self.values.item(&name)?);
                }
                None => self.object(code, *at, indent)?,
            },
            ConstRef::Other { path, .. } => {
                let (module, item) = name_of(path)?;
                code.name(self.values.item(&cheby_js::constant_name(module, item))?);
            }
        }
        Ok(())
    }

    /// Writes the start of an object of a class of the runtime whose first
    /// argument is the tag.
    fn start(&mut self, code: &mut Code, class: &str, tag: u32) -> Result<(), Ice> {
        code.push("new ");
        self.runtime(code, "rt.mjs", class)?;
        code.push(&format!("({tag}, "));
        Ok(())
    }

    /// Writes an object of the value.
    fn object(&mut self, code: &mut Code, at: usize, indent: usize) -> Result<(), Ice> {
        let object = self
            .graph
            .objects
            .get(at)
            .ok_or_else(|| Ice::new("a constant's value has no such object"))?;
        match object {
            ConstObject::String(text) => code.string(text),
            ConstObject::Bytes(bytes) => {
                self.runtime(code, "bytes.mjs", "$bytes")?;
                code.push("(new Uint8Array([");
                for (n, byte) in bytes.iter().enumerate() {
                    if n > 0 {
                        code.push(", ");
                    }
                    code.push(&byte.to_string());
                }
                code.push("]))");
            }
            ConstObject::Int { value, wide } => code.push(&integer(*value, *wide)?),
            ConstObject::U64(value) => code.push(&format!("{value}n")),
            ConstObject::Float(bits) => self.boxed(code, "$Float", f64::from_bits(*bits))?,
            ConstObject::F32(bits) => {
                self.boxed(code, "$F32", f64::from(f32::from_bits(*bits)))?;
            }
            ConstObject::Some(part) => {
                self.start(code, "$Option", 0)?;
                self.part(code, part, indent)?;
                code.push(")");
            }
            ConstObject::Ok(part) => {
                self.start(code, "$Result", 0)?;
                self.part(code, part, indent)?;
                code.push(")");
            }
            ConstObject::Err(part) => {
                self.start(code, "$Result", 1)?;
                self.part(code, part, indent)?;
                code.push(")");
            }
            ConstObject::Tuple(parts) => {
                code.push("new ");
                if parts.len() > 8 {
                    self.runtime(code, "rt.mjs", "$TN")?;
                    code.push("([");
                } else {
                    self.runtime(code, "rt.mjs", &format!("$T{}", parts.len()))?;
                    code.push("(");
                }
                for (n, part) in parts.iter().enumerate() {
                    if n > 0 {
                        code.push(", ");
                    }
                    self.part(code, part, indent)?;
                }
                code.push(if parts.len() > 8 { "])" } else { ")" });
            }
            ConstObject::Ctor { ctor, fields, .. } => self.declared(code, *ctor, fields, indent)?,
            ConstObject::List(parts) => {
                self.runtime(code, "list.mjs", "$listOf")?;
                self.array(code, parts, indent)?;
            }
            ConstObject::Set(parts) => {
                self.runtime(code, "map.mjs", "$setOf")?;
                self.array(code, parts, indent)?;
            }
            ConstObject::Map(entries) => {
                self.runtime(code, "map.mjs", "$mapOf")?;
                let breaks = entries.len() > ON_ONE_LINE;
                let inner = if breaks {
                    indent.saturating_add(1)
                } else {
                    indent
                };
                code.push("([");
                for (n, (key, value)) in entries.iter().enumerate() {
                    separate(code, n, breaks, inner);
                    code.push("[");
                    self.part(code, key, inner)?;
                    code.push(", ");
                    self.part(code, value, inner)?;
                    code.push("]");
                }
                end(code, breaks, indent);
            }
        }
        Ok(())
    }

    /// Writes a value of a declared type.
    fn declared(
        &mut self,
        code: &mut Code,
        ctor: Option<DefId>,
        fields: &'a [ConstField],
        indent: usize,
    ) -> Result<(), Ice> {
        let ctor = ctor.ok_or_else(|| Ice::new("a value without its constructor"))?;
        let class = constructor(ctor, self.defs)?;
        let name = self.values.item(&class.name)?;
        if fields.is_empty() {
            code.name(name);
            return Ok(());
        }
        code.push("new ");
        code.name(name);
        code.push("(");
        if let Some(tag) = class.tag {
            code.push(&format!("{tag}, "));
        }
        for (n, field) in fields.iter().enumerate() {
            if n > 0 {
                code.push(", ");
            }
            match field {
                ConstField::Value(part) => self.part(code, part, indent)?,
                ConstField::Raw(kind, bits) => code.push(&raw(*kind, *bits)?),
            }
        }
        code.push(")");
        Ok(())
    }

    /// Writes `parts` as the one argument of a call, an array.
    fn array(&mut self, code: &mut Code, parts: &'a [ConstRef], indent: usize) -> Result<(), Ice> {
        let breaks = parts.len() > ON_ONE_LINE;
        let inner = if breaks {
            indent.saturating_add(1)
        } else {
            indent
        };
        // Numbers and the like fill a line.
        let fills = !parts.iter().any(|part| matches!(part, ConstRef::Local(_)));
        code.push("([");
        for (n, part) in parts.iter().enumerate() {
            if fills && n.checked_rem(PER_LINE) != Some(0) {
                code.push(", ");
            } else {
                separate(code, n, breaks, inner);
            }
            self.part(code, part, inner)?;
        }
        end(code, breaks, indent);
        Ok(())
    }

    /// Writes a float in its box (D-2264).
    fn boxed(&mut self, code: &mut Code, class: &str, value: f64) -> Result<(), Ice> {
        code.push("new ");
        self.runtime(code, "rt.mjs", class)?;
        code.push(&format!("({})", float(value)));
        Ok(())
    }
}

/// Writes what comes before part `n` of an array.
fn separate(code: &mut Code, n: usize, breaks: bool, indent: usize) {
    if n > 0 {
        code.push(if breaks { "," } else { ", " });
    }
    if breaks {
        code.push("\n");
        code.push(&"  ".repeat(indent));
    }
}

/// Writes the end of an array that is the one argument of a call.
fn end(code: &mut Code, breaks: bool, indent: usize) {
    if breaks {
        code.push(",\n");
        code.push(&"  ".repeat(indent));
    }
    code.push("])");
}

/// The objects that get names of their own, numbered from 1 in order: those
/// that the value holds more than once, so that it is built as it was
/// evaluated, and those at [`DEEPEST`].
fn named_parts(graph: &ConstGraph) -> BTreeMap<usize, usize> {
    let mut uses = vec![0_usize; graph.objects.len()];
    for part in graph.objects.iter().flat_map(ConstObject::parts) {
        if let ConstRef::Local(at) = part
            && let Some(n) = uses.get_mut(*at)
        {
            *n = n.saturating_add(1);
        }
    }
    let mut named = BTreeMap::new();
    // How deep the code of each object nests. Parts come first.
    let mut depths: Vec<u32> = Vec::with_capacity(graph.objects.len());
    for (at, (object, uses)) in graph.objects.iter().zip(uses).enumerate() {
        let parts = object.parts();
        let depth = parts
            .iter()
            .filter_map(|part| match part {
                ConstRef::Local(at) => depths.get(*at).copied(),
                ConstRef::Int { .. }
                | ConstRef::Other { .. }
                | ConstRef::Nil
                | ConstRef::Bool(_)
                | ConstRef::Less
                | ConstRef::Equal
                | ConstRef::Greater
                | ConstRef::None
                | ConstRef::EmptyList
                | ConstRef::SomeInt { .. } => None,
            })
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let is_plain = match object {
            // Code no longer than a name.
            ConstObject::String(text) => text.len() <= 32,
            ConstObject::Int { .. }
            | ConstObject::U64(_)
            | ConstObject::Float(_)
            | ConstObject::F32(_) => true,
            ConstObject::Ctor { fields, .. } => fields.is_empty(),
            ConstObject::Bytes(_)
            | ConstObject::Tuple(_)
            | ConstObject::Some(_)
            | ConstObject::Ok(_)
            | ConstObject::Err(_)
            | ConstObject::List(_)
            | ConstObject::Map(_)
            | ConstObject::Set(_) => false,
        };
        if (uses > 1 && !is_plain) || depth >= DEEPEST {
            named.insert(at, named.len().saturating_add(1));
            depths.push(0);
        } else {
            depths.push(depth);
        }
    }
    named
}

/// The largest `Int` on `js` (D-2262).
const SAFE: u64 = (1 << 53) - 1;

/// An integer: a `BigInt` when `wide`, and a number otherwise.
fn integer(value: i64, wide: bool) -> Result<String, Ice> {
    if wide {
        Ok(format!("{value}n"))
    } else if value.unsigned_abs() <= SAFE {
        Ok(value.to_string())
    } else {
        // E0078 rejects it (D-540).
        Err(Ice::new(format!("the `Int` {value} of a constant on `js`")))
    }
}

/// A field that holds its bits.
fn raw(kind: FieldKind, bits: u64) -> Result<String, Ice> {
    let signed = bits.cast_signed();
    let low = bits.to_le_bytes();
    let [a, b, c, d, ..] = low;
    Ok(match kind {
        FieldKind::Value => return Err(Ice::new("a raw field of a uniform kind")),
        FieldKind::Int => integer(signed, false)?,
        FieldKind::Bool => (bits != 0).to_string(),
        FieldKind::Float => float(f64::from_bits(bits)),
        FieldKind::F32 => float(f64::from(f32::from_le_bytes([a, b, c, d]))),
        FieldKind::I8 => i8::from_le_bytes([a]).to_string(),
        FieldKind::I16 => i16::from_le_bytes([a, b]).to_string(),
        FieldKind::I32 => i32::from_le_bytes([a, b, c, d]).to_string(),
        FieldKind::U8 => a.to_string(),
        FieldKind::U16 => u16::from_le_bytes([a, b]).to_string(),
        FieldKind::U32 => u32::from_le_bytes([a, b, c, d]).to_string(),
        FieldKind::I64 => format!("{signed}n"),
        FieldKind::U64 => format!("{bits}n"),
    })
}

/// A float as JS writes it.
fn float(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let mut out = String::new();
    // The shortest text that reads back as the value, as in JS.
    let _ = write!(out, "{value:?}");
    if let Some(whole) = out.strip_suffix(".0") {
        out.truncate(whole.len());
    }
    out
}

#[cfg(test)]
mod tests {
    use cheby_consteval::{ConstGraph, ConstObject, ConstRef};
    use cheby_runtime::layout::FieldKind;

    use super::{float, integer, named_parts, raw};

    #[test]
    fn numbers_are_written_as_js_writes_them() {
        assert_eq!(float(1.0), "1");
        assert_eq!(float(-0.0), "-0");
        assert_eq!(float(0.1), "0.1");
        assert_eq!(float(1e300), "1e300");
        assert_eq!(float(f64::NAN), "NaN");
        assert_eq!(float(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(integer(5, true).unwrap(), "5n");
        assert_eq!(integer(-5, false).unwrap(), "-5");
        assert!(integer(i64::MAX, false).is_err());
        assert_eq!(raw(FieldKind::I8, 0xff).unwrap(), "-1");
        assert_eq!(
            raw(FieldKind::U64, u64::MAX).unwrap(),
            "18446744073709551615n"
        );
        assert_eq!(raw(FieldKind::F32, 0x3fc0_0000).unwrap(), "1.5");
    }

    #[test]
    fn shared_and_deep_parts_get_names() {
        let graph = |objects: Vec<ConstObject>| ConstGraph {
            path: "m::a".into(),
            root: ConstRef::Local(objects.len() - 1),
            objects,
        };
        let shared = graph(vec![
            ConstObject::List(vec![ConstRef::Nil]),
            ConstObject::String("short".into()),
            ConstObject::Tuple(vec![
                ConstRef::Local(0),
                ConstRef::Local(0),
                ConstRef::Local(1),
                ConstRef::Local(1),
            ]),
        ]);
        assert_eq!(named_parts(&shared), [(0, 1)].into());
        let mut deep = vec![ConstObject::Some(ConstRef::Nil)];
        for at in 0..60 {
            deep.push(ConstObject::Some(ConstRef::Local(at)));
        }
        assert_eq!(named_parts(&graph(deep)).len(), 2);
    }
}
