//! Constant evaluation through the JS back end (D-2448, D-2455), for a compiler that
//! cannot run native code, such as the one the playground runs in a
//! browser.
//!
//! The host that embeds the compiler gives it a [`JsEvaluator`]. A JS build
//! then evaluates the constants of its package in a program of their own: the
//! package's modules with the initializers of their constants, std's records,
//! a slot per constant, which evaluates it when code first reads it, and an
//! entry that evaluates the build's constants in order
//! (`runtime-js/consteval.mjs`). The host runs it and gives back JSON, a
//! graph of each constant's value, which the build prints as it prints a
//! native evaluation's (D-2284), or the first failure, which is the
//! diagnostic of native evaluation (E0069, E0075, E0077, E0081).
//!
//! Std's kernels outside the modules whose kernels may run at compile time
//! (D-537) are replaced by functions that end the evaluation with E0077.
//! Std's constants have their values in std's records, so only the
//! package's constants are evaluated. The limits of `[const-eval]` (D-536)
//! are not enforced: the host may stop a program that runs too long.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::OnceLock;

use cheby_consteval::{ConstField, ConstGraph, ConstInfo, ConstObject, ConstRef};
use cheby_diag::Diagnostic;
use cheby_iface::{DefId, Ice, ItemSig, ModuleId};
use cheby_js::bundle;
use cheby_js::link;
use cheby_js::record::Record;
use cheby_js::values::{Code, Values};
use cheby_mir::Repr;
use cheby_runtime::layout::FieldKind;
use serde_json::Value;

use super::{Build, Failure, consts, embedded, records};
use crate::Error;
use crate::load_set::Summaries;

/// Runs a program that evaluates constants on a JS host: it takes the text
/// of one ES module that exports `run`, calls `run()`, which returns a
/// string, and gives that string, or why the program did not run.
pub type JsEvaluator = fn(&str) -> Result<String, String>;

static EVALUATOR: OnceLock<JsEvaluator> = OnceLock::new();

/// Makes this process evaluate the constants of its JS builds through the JS
/// back end with `evaluator` (D-2448), as a compiler that cannot run native
/// code must. Gives false if an evaluator was set already.
pub fn evaluate_constants_with(evaluator: JsEvaluator) -> bool {
    EVALUATOR.set(evaluator).is_ok()
}

/// The evaluator of [`evaluate_constants_with`], if any. Without one,
/// `CHEBY_CONST_EVAL=js` evaluates on Node, so that the tests of a native
/// `cheby` can check this path too.
pub(crate) fn evaluator() -> Option<JsEvaluator> {
    if let Some(&evaluator) = EVALUATOR.get() {
        return Some(evaluator);
    }
    #[cfg(not(target_family = "wasm"))]
    if std::env::var_os("CHEBY_CONST_EVAL").is_some_and(|v| v == "js") {
        return Some(on_node);
    }
    None
}

/// A [`JsEvaluator`] that runs the program on Node, in a file of its own.
#[cfg(not(target_family = "wasm"))]
fn on_node(program: &str) -> Result<String, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = crate::temp_dir().join(format!("cheby-consteval-{}-{n}", crate::process_id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join("program.mjs");
    let run = || -> Result<String, String> {
        std::fs::write(&file, program).map_err(|e| e.to_string())?;
        let node = super::host::find(super::Host::Node).map_err(|e| e.to_string())?;
        let output = std::process::Command::new(node)
            .args([
                "--input-type=module",
                "-e",
                "const { pathToFileURL } = await import(\"node:url\");\n\
                 const path = process.env.CHEBY_CONST_EVAL_PROGRAM;\n\
                 const program = await import(pathToFileURL(path));\n\
                 process.stdout.write(program.run());",
            ])
            // Not an argument: the bundle runs itself when the host names
            // it so.
            .env("CHEBY_CONST_EVAL_PROGRAM", &file)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if output.status.success() {
            String::from_utf8(output.stdout).map_err(|e| e.to_string())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    };
    let result = run();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Evaluates the constants of the package that `wanted` reach with
/// `evaluator`, and those of `wanted`.
pub(super) fn evaluate(
    build: &Build<'_>,
    wanted: &[DefId],
    evaluator: JsEvaluator,
) -> Result<consts::Evaluated, Failure> {
    let front = build.front;
    let sources = &build.out.sources;
    if wanted.is_empty() {
        return Ok(consts::Evaluated::of_graphs(Vec::new(), Vec::new()));
    }
    let reach = Summaries::new(front)?.reach(&consts::starts(wanted))?;
    let infos: Vec<ConstInfo> = crate::backend::const_infos(front, sources, &reach)?
        .into_iter()
        .filter(|info| !crate::backend::is_std(front, info.def.module))
        .collect();
    let modules = build.package_modules(|_| true);
    let lazy: BTreeSet<ModuleId> = modules.iter().copied().collect();
    let mut all = build.std_records()?;
    let seeds: BTreeMap<DefId, u64> = infos.iter().map(|info| (info.def, info.seed)).collect();
    for &module in &modules {
        all.push(records::evaluating_record(
            front, sources, module, &lazy, &build.mir,
        )?);
        all.push(slots(build, module, &seeds)?);
    }
    let rows = infos
        .iter()
        .map(|info| {
            let (time, _) = limits(front, info);
            Ok((
                info.path.to_string(),
                initializer(build, info.def)?,
                info.seed,
                u64::try_from(time.as_millis()).unwrap_or(u64::MAX),
            ))
        })
        .collect::<Result<Vec<_>, Ice>>()?;
    let text = program(build, &all, &rows)?;
    let output = evaluator(&text).map_err(|error| {
        Error::new(format!(
            "the constants could not be evaluated through the JS back end: {error}"
        ))
    })?;
    match read(build, &infos, &output)? {
        Ok(graphs) => Ok(consts::Evaluated::of_graphs(infos, graphs)),
        Err(mut diagnostics) => {
            sources.sort(&mut diagnostics);
            Err(Failure::Diagnostics(diagnostics))
        }
    }
}

/// The `[const-eval]` limits of a top-level evaluation of `info`: its
/// package's (D-536, D-1869).
fn limits(front: &crate::frontend::Frontend, info: &ConstInfo) -> (std::time::Duration, u64) {
    front
        .dependency_limits(info.def.module)
        .unwrap_or((front.const_eval_time_limit, front.const_eval_memory_limit))
}

/// The name of the initializer of the constant `def`.
fn initializer(build: &Build<'_>, def: DefId) -> Result<String, Ice> {
    let path = build.front.modules.try_get(def.module)?.path.to_string();
    Ok(cheby_js::initializer_name(&path, def))
}

/// The record of the slots of `module`'s constants that exist on `js`.
fn slots(build: &Build<'_>, module: ModuleId, seeds: &BTreeMap<DefId, u64>) -> Result<Record, Ice> {
    let front = build.front;
    let path = front.modules.try_get(module)?.path.to_string();
    let own = front
        .set
        .get(module)
        .ok_or_else(|| Ice::new(format!("module {module:?} has no interface")))?;
    let mut values = Values::new(&path);
    for def in records::constants(front, module)? {
        let Some(item) = own.item(def.index) else {
            continue;
        };
        let name = front.globals.names.get(item.name);
        let mut code = Code::default();
        code.name(values.runtime("consteval.mjs", "$slot")?);
        code.push("(");
        code.fn_value(values.item(&cheby_js::initializer_name(&path, def))?);
        code.push(", ");
        code.string(&format!("{path}::{name}"));
        // A constant that the build does not reach is never evaluated.
        let seed = seeds.get(&def).copied().unwrap_or(0);
        code.push(&format!(", {seed}n)"));
        values.add(&cheby_js::constant_name(&path, name), code);
    }
    Ok(values.finish())
}

/// The program that evaluates `rows`, one ES module.
fn program(
    build: &Build<'_>,
    all: &[Record],
    rows: &[(String, String, u64, u64)],
) -> Result<String, Failure> {
    let all: Vec<&Record> = all.iter().collect();
    let linked = link::link(&all, &link::Entry::Constants(rows), false)?;
    let found = |place: &str| kernel(place);
    let mut files = build.files(&found)?;
    let targets = linked.load(&mut files).map_err(|errors| {
        let text: Vec<String> = errors
            .iter()
            .map(|(used, error)| build.foreign_message(used.as_ref(), error))
            .collect();
        Failure::Error(Error::new(text.join("\n")))
    })?;
    let flat = linked.flat(&targets, &|name| build.source(name))?;
    let program = bundle::Program {
        text: &flat.text,
        map: None,
        imports: flat.imports,
        run: flat.run,
    };
    let options = bundle::Options {
        map: false,
        minify: false,
    };
    let made = bundle::bundle(&mut files, &program, options).map_err(|errors| {
        let text: Vec<String> = errors.iter().map(ToString::to_string).collect();
        Failure::Error(Error::new(text.join("\n")))
    })?;
    Ok(made.text)
}

/// The text of the embedded file at `place`, where std's kernels that may not
/// run at compile time end the evaluation instead (D-537).
fn kernel(place: &str) -> Option<String> {
    let text = embedded::find(place)?;
    let module = place
        .strip_prefix("std/")
        .and_then(|p| p.strip_suffix(".mjs"));
    Some(match module {
        Some(module)
            if !module.contains('/') && !cheby_mir::CONST_SAFE_MODULES.contains(&module) =>
        {
            effects(module, text)
        }
        Some(_) | None => text.to_owned(),
    })
}

/// The std kernels outside those modules that a constant may use all the
/// same, as `(module, kernel)`, each of which gives its argument:
/// `std::seq`'s cast, as natively, where it is an intrinsic (D-3284, D-3285).
const CASTS: &[(&str, &str)] = &[("seq", "sys_cast")];

/// A kernel file of the std module `module` whose every export, as `text`
/// declares them, ends the evaluation (E0077), except those of [`CASTS`].
fn effects(module: &str, text: &str) -> String {
    let mut out = String::from("import { $effect } from \"../runtime-js/consteval.mjs\";\n");
    for name in exports(text) {
        if CASTS.contains(&(module, &*name)) {
            let _ = writeln!(out, "export function {name}(value) {{\n  return value;\n}}");
            continue;
        }
        let shown = name.strip_suffix("$s").unwrap_or(&name);
        let _ = writeln!(
            out,
            "export function {name}() {{\n  return $effect(\"std::{module}::{shown}\");\n}}"
        );
    }
    out
}

/// The names that the module `text` exports.
fn exports(text: &str) -> Vec<String> {
    let mut names = BTreeSet::new();
    let ident = |s: &str| -> Option<String> {
        let name: String = s
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        (!name.is_empty()).then_some(name)
    };
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some(rest) = line.strip_prefix("export ") else {
            continue;
        };
        if let Some(list) = rest.strip_prefix('{') {
            // `export { a, b as c }`, on one line or several.
            let mut body = list.to_owned();
            while !body.contains('}') {
                let Some(next) = lines.next() else { break };
                body.push_str(next);
            }
            let inside = body.split('}').next().unwrap_or_default();
            for part in inside.split(',') {
                let exported = part.rsplit(" as ").next().unwrap_or_default().trim();
                names.extend(ident(exported));
            }
            continue;
        }
        let rest = rest.strip_prefix("async ").unwrap_or(rest);
        for keyword in [
            "const ",
            "let ",
            "var ",
            "function* ",
            "function ",
            "class ",
        ] {
            if let Some(name) = rest.strip_prefix(keyword) {
                names.extend(ident(name.trim_start()));
                break;
            }
        }
    }
    names.into_iter().collect()
}

/// The values of `infos` from the JSON `output` of the program, or the
/// diagnostic of its failure.
fn read(
    build: &Build<'_>,
    infos: &[ConstInfo],
    output: &str,
) -> Result<Result<Vec<ConstGraph>, Vec<Diagnostic>>, Ice> {
    let bad = |what: &str| Ice::new(format!("evaluating constants through JS gave {what}"));
    let json: Value = serde_json::from_str(output).map_err(|e| bad(&format!("no JSON: {e}")))?;
    if let Some(failed) = json.get("failed").and_then(Value::as_array) {
        let mut diagnostics = Vec::with_capacity(failed.len());
        for failed in failed {
            let text = |key: &str| failed.get(key).and_then(Value::as_str).unwrap_or_default();
            let culprit = infos
                .iter()
                .find(|info| *info.path == *text("at"))
                .or_else(|| infos.first())
                .ok_or_else(|| bad("a failure without a constant"))?;
            let diagnostic = match text("kind") {
                "panic" => {
                    cheby_consteval::panic_diagnostic(culprit, text("location"), text("message"))
                }
                // A JS host does not say where its stack overflowed.
                "overflow" => cheby_consteval::panic_diagnostic(
                    culprit,
                    "<unknown location>",
                    "stack overflow",
                ),
                "cycle" => cheby_consteval::cycle_diagnostic(culprit),
                "effect" => cheby_consteval::effect_diagnostic(culprit, text("message")),
                "undescribed" => cheby_consteval::undescribed_diagnostic(culprit, text("message")),
                // The limit is the top-level evaluation's, which may have
                // forced `culprit` (D-618).
                "time" => {
                    let top = infos
                        .iter()
                        .find(|info| *info.path == *text("top"))
                        .unwrap_or(culprit);
                    cheby_consteval::limit_diagnostic(
                        cheby_consteval::Limit::Time,
                        top,
                        Some(culprit),
                        limits(build.front, top),
                    )
                }
                other => return Err(bad(&format!("the failure {other}: {}", text("message")))),
            };
            diagnostics.push(diagnostic);
        }
        return Ok(Err(diagnostics));
    }
    let values = json
        .get("values")
        .and_then(Value::as_array)
        .filter(|values| values.len() == infos.len())
        .ok_or_else(|| bad("no values"))?;
    infos
        .iter()
        .zip(values)
        .map(|(info, value)| graph(build, info, value))
        .collect::<Result<Vec<_>, Ice>>()
        .map(Ok)
}

/// The graph of the value of `info` from its JSON (`runtime-js/consteval.mjs`).
fn graph(build: &Build<'_>, info: &ConstInfo, value: &Value) -> Result<ConstGraph, Ice> {
    let bad = || Ice::new(format!("the value of `{}` from JS is malformed", info.path));
    let listed = value
        .get("objects")
        .and_then(Value::as_array)
        .ok_or_else(bad)?;
    let mut out = Graph {
        objects: Vec::with_capacity(listed.len()),
        at: Vec::with_capacity(listed.len()),
    };
    for json in listed {
        let object = out.object(json).ok_or_else(bad)?;
        out.at.push(out.objects.len());
        out.objects.push(object);
    }
    let root = value.get("root").ok_or_else(bad)?;
    let root = match (root.get("n"), root_repr(build, info.def)?) {
        // A float constant holds its number, not a box.
        (Some(bits), Repr::Float) => {
            out.objects
                .push(ConstObject::Float(hex(bits).ok_or_else(bad)?));
            ConstRef::Local(out.objects.len().saturating_sub(1))
        }
        (Some(bits), Repr::F32) => {
            let value = f64::from_bits(hex(bits).ok_or_else(bad)?);
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "an F32 holds an f32's value, which no `From` narrows to"
            )]
            let narrow = value as f32;
            out.objects.push(ConstObject::F32(narrow.to_bits()));
            ConstRef::Local(out.objects.len().saturating_sub(1))
        }
        _ => out.reference(root).ok_or_else(bad)?,
    };
    Ok(ConstGraph {
        path: info.path.clone(),
        root,
        objects: out.objects,
    })
}

/// The representation of the constant `def`'s type.
fn root_repr(build: &Build<'_>, def: DefId) -> Result<Repr, Ice> {
    let front = build.front;
    let item = front
        .set
        .get(def.module)
        .and_then(|iface| iface.item(def.index))
        .ok_or_else(|| Ice::new(format!("the constant {def:?} has no interface item")))?;
    let ItemSig::Const(sig) = &item.sig else {
        return Err(Ice::new(format!("{def:?} is no constant")));
    };
    Ok(cheby_mir::repr_of(sig.ty, &front.globals))
}

/// A graph while it is read.
struct Graph {
    objects: Vec<ConstObject>,
    /// Where each object of the JSON is in `objects`.
    at: Vec<usize>,
}

impl Graph {
    /// A reference: an object of the JSON by its index, or a value in place.
    /// An integer of `U64` beyond `I64` becomes an object of its own.
    fn reference(&mut self, json: &Value) -> Option<ConstRef> {
        Some(match json {
            Value::Null => ConstRef::Nil,
            Value::Bool(b) => ConstRef::Bool(*b),
            Value::Number(n) => ConstRef::Local(*self.at.get(usize::try_from(n.as_u64()?).ok()?)?),
            Value::String(s) => match s.as_str() {
                "none" => ConstRef::None,
                "less" => ConstRef::Less,
                "equal" => ConstRef::Equal,
                "greater" => ConstRef::Greater,
                "empty" => ConstRef::EmptyList,
                _ => return None,
            },
            Value::Object(fields) => {
                if let Some(bits) = fields.get("n") {
                    ConstRef::Int {
                        value: integer(f64::from_bits(hex(bits)?))?,
                        wide: false,
                    }
                } else {
                    let big: i128 = fields.get("b")?.as_str()?.parse().ok()?;
                    if let Ok(value) = i64::try_from(big) {
                        ConstRef::Int { value, wide: true }
                    } else {
                        self.objects
                            .push(ConstObject::U64(u64::try_from(big).ok()?));
                        ConstRef::Local(self.objects.len().saturating_sub(1))
                    }
                }
            }
            Value::Array(_) => return None,
        })
    }

    /// The references of the array `json`.
    fn references(&mut self, json: Option<&Value>) -> Option<Vec<ConstRef>> {
        json?
            .as_array()?
            .iter()
            .map(|part| self.reference(part))
            .collect()
    }

    /// An object.
    fn object(&mut self, json: &Value) -> Option<ConstObject> {
        let text = |key: &str| json.get(key).and_then(Value::as_str);
        let parts = json.get("p");
        Some(match text("k")? {
            "str" => ConstObject::String(text("v")?.into()),
            "bytes" => {
                let hex = text("v")?;
                let bytes = (0..hex.len())
                    .step_by(2)
                    .map(|at| u8::from_str_radix(hex.get(at..at.checked_add(2)?)?, 16).ok())
                    .collect::<Option<Vec<u8>>>()?;
                ConstObject::Bytes(bytes.into())
            }
            "float" => ConstObject::Float(hex(json.get("v")?)?),
            "f32" => ConstObject::F32(u32::try_from(hex(json.get("v")?)?).ok()?),
            "list" => ConstObject::List(self.references(parts)?),
            "set" => ConstObject::Set(self.references(parts)?),
            "tuple" => ConstObject::Tuple(self.references(parts)?),
            "map" => {
                let flat = self.references(parts)?;
                let entries = flat
                    .chunks(2)
                    .map(|pair| {
                        if let [key, value] = pair {
                            Some((key.clone(), value.clone()))
                        } else {
                            None
                        }
                    })
                    .collect::<Option<Vec<_>>>()?;
                ConstObject::Map(entries)
            }
            "some" | "ok" | "err" => {
                let part = self.references(parts)?.into_iter().next()?;
                match text("k")? {
                    "some" => ConstObject::Some(part),
                    "ok" => ConstObject::Ok(part),
                    _ => ConstObject::Err(part),
                }
            }
            "ctor" => {
                let index = u32::try_from(json.get("t")?.as_u64()?).ok()?;
                let fields = json
                    .get("f")?
                    .as_array()?
                    .iter()
                    .map(|field| match field.get("raw") {
                        Some(raw) => raw_field(raw),
                        None => self.reference(field).map(ConstField::Value),
                    })
                    .collect::<Option<Vec<_>>>()?;
                ConstObject::Ctor {
                    ctor: None,
                    index,
                    fields,
                }
            }
            _ => return None,
        })
    }
}

/// A field that holds its bits, by the letter of its layout.
fn raw_field(json: &Value) -> Option<ConstField> {
    if let Some(b) = json.as_bool() {
        return Some(ConstField::Raw(FieldKind::Bool, u64::from(b)));
    }
    if let Some(bits) = json.get("n") {
        let value = integer(f64::from_bits(hex(bits)?))?;
        return Some(ConstField::Raw(FieldKind::Int, value.cast_unsigned()));
    }
    if let Some(big) = json.get("b") {
        let big: i128 = big.as_str()?.parse().ok()?;
        return Some(match i64::try_from(big) {
            Ok(value) => ConstField::Raw(FieldKind::I64, value.cast_unsigned()),
            Err(_) => ConstField::Raw(FieldKind::U64, u64::try_from(big).ok()?),
        });
    }
    if let Some(bits) = json.get("f") {
        return Some(ConstField::Raw(FieldKind::Float, hex(bits)?));
    }
    Some(ConstField::Raw(FieldKind::F32, hex(json.get("s")?)?))
}

/// The bits that a JSON string of hex digits holds.
fn hex(json: &Value) -> Option<u64> {
    u64::from_str_radix(json.as_str()?, 16).ok()
}

/// The integer that `value` is.
fn integer(value: f64) -> Option<i64> {
    // A JS integer is exact up to 2^53, which an i64 holds; no `From`
    // converts a float to an integer.
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::float_cmp,
        reason = "checked to be a whole number that converts back exactly"
    )]
    let whole = (value.fract() == 0.0 && (value as i64) as f64 == value).then_some(value as i64);
    whole
}
