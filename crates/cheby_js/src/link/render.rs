//! Writes the code of items, with every open place closed.
//!
//! # The forms of a call
//!
//! | The call                               | Its code                                          |
//! | -------------------------------------- | ------------------------------------------------- |
//! | cannot wait                            | `f(x)`                                            |
//! | of a function that waits               | `yield* f$s(x)`                                   |
//! | of a function value that may wait      | `f.g === undefined ? f(x) : yield* f.g(x)`        |
//! | of a kernel that may wait              | `($r = k(x)) === $P ? yield : $r`                 |
//! | whose callee may bounce                | `($r = f(x)) === $T ? $bounce() : $r`             |
//! | in tail position, and bounces          | `$tail1(f, x)`                                    |
//!
//! A call in tail position hands the marker `$T` on, so it checks nothing.
//!
//! # Temporaries
//!
//! `$r` is assigned after the arguments are evaluated and read at once, so
//! calls inside each other share it. A call of a function value that may wait
//! writes its arguments twice, so those that are more than a name or a literal
//! go to `$x1`, `$x2`, … first. These must survive the arguments after them, so
//! each call takes the numbers from [`Site::depth`] on.

use std::collections::BTreeSet;

use cheby_iface::Ice;
use rustc_hash::{FxHashMap, FxHashSet};

use super::analysis::Analysis;
use super::graph::{ItemId, Program, Ref, at, at_mut, number};
use super::tails::Tails;
use crate::ast::prec;
use crate::record::{
    Atom, Body, Callee, Func, Item, ItemKind, Op, ParamKind, Ret, Site, Span, SymbolId,
};

/// A definition that the output needs.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(super) struct Def {
    pub(super) item: ItemId,
    pub(super) form: Form,
}

/// Which definition of an item.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(super) enum Form {
    /// The code for arguments that do not wait, and every value.
    Closed,
    /// The code for arguments that may wait.
    Open,
    /// The function value of an item whose own code takes other arguments than
    /// a function value does.
    Adapter,
}

/// A name that code takes from elsewhere.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(super) enum Use<'a> {
    Def(Def),
    Runtime {
        file: &'a str,
        name: String,
        local: String,
    },
    Foreign {
        module: &'a str,
        file: &'a str,
        name: String,
        local: String,
    },
}

/// A place in the code that comes from a place in the source.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Mark {
    /// The byte of the text.
    pub(super) at: usize,
    /// From 1.
    pub(super) line: u32,
    pub(super) column: u32,
    /// The source's name of the function whose name stands here.
    pub(super) name: Option<String>,
}

/// The code of one definition, without `export` and the line break at the end.
#[derive(Debug)]
pub(super) struct Code<'a> {
    pub(super) def: Def,
    pub(super) name: String,
    pub(super) text: String,
    pub(super) marks: Vec<Mark>,
    pub(super) uses: Vec<Use<'a>>,
    /// The definitions that must run before this one, when it is a value.
    pub(super) eager: Vec<Def>,
}

/// The code of a program.
#[derive(Debug)]
pub(super) struct Rendered<'a> {
    pub(super) codes: Vec<Code<'a>>,
    /// The functions that are used as values, or bounce, and are generators:
    /// each holds itself in `.g`.
    pub(super) generators: FxHashSet<Def>,
}

/// Renders what `roots` need, which are function values.
pub(super) fn render<'a>(
    program: &Program<'a>,
    analysis: &Analysis,
    tails: &Tails,
    roots: &[ItemId],
    marks: bool,
) -> Result<(Rendered<'a>, Vec<(Def, String)>), Ice> {
    let mut renderer = Renderer {
        program,
        analysis,
        tails,
        marks,
        generators: FxHashSet::default(),
        runtime: FxHashMap::default(),
        foreign: FxHashMap::default(),
        seen: FxHashSet::default(),
        work: Vec::new(),
    };
    let mut values = Vec::with_capacity(roots.len());
    for &root in roots {
        let def = renderer.value(root)?;
        values.push((def, renderer.name(def)?));
    }
    let mut codes = Vec::new();
    while let Some(def) = renderer.work.pop() {
        codes.push(renderer.def(def)?);
    }
    Ok((
        Rendered {
            codes,
            generators: renderer.generators,
        },
        values,
    ))
}

#[derive(Debug)]
struct Renderer<'p, 'a> {
    program: &'p Program<'a>,
    analysis: &'p Analysis,
    tails: &'p Tails,
    marks: bool,
    generators: FxHashSet<Def>,
    /// The file of each name taken from the runtime.
    runtime: FxHashMap<String, &'a str>,
    /// The module and the file of each name taken from a foreign file.
    foreign: FxHashMap<String, (&'a str, &'a str)>,
    seen: FxHashSet<Def>,
    work: Vec<Def>,
}

/// How a call waits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wait {
    No,
    /// The callee is a generator function.
    Always,
    /// The callee may be one.
    Asks,
    /// The callee returns the marker `$P`.
    Pending,
}

/// How a call is written.
#[derive(Clone, Debug)]
struct Plan {
    /// The callee's name, unless the callee is an expression.
    callee: Option<String>,
    wait: Wait,
    /// Whether the result may be the marker `$T`, which must not go on.
    check: bool,
    bounce: bool,
}

/// The temporaries of a function.
#[derive(Clone, Default, Debug)]
struct Temps {
    result: bool,
    /// `$f1`, …: callees.
    callees: BTreeSet<u32>,
    /// `$x1`, …: arguments.
    args: BTreeSet<u32>,
}

impl Temps {
    /// `let $r, $x1;`, or nothing.
    fn declared(&self) -> Option<String> {
        let mut names = Vec::new();
        if self.result {
            names.push("$r".to_owned());
        }
        names.extend(self.callees.iter().map(|n| format!("$f{n}")));
        names.extend(self.args.iter().map(|n| format!("$x{n}")));
        (!names.is_empty()).then(|| format!("let {};", names.join(", ")))
    }
}

impl<'a> Renderer<'_, 'a> {
    fn need(&mut self, def: Def) {
        if self.seen.insert(def) {
            self.work.push(def);
        }
    }

    /// The definition that is the rendering of `item` that is `open`.
    fn variant(&self, item: ItemId, open: bool) -> Result<Def, Ice> {
        let facts = self.analysis.facts(item)?;
        let open = if facts.effect().own { facts.open } else { open };
        Ok(Def {
            item,
            form: if open { Form::Open } else { Form::Closed },
        })
    }

    /// The name of `def`.
    fn name(&self, def: Def) -> Result<String, Ice> {
        let name = &self.program.entry(def.item)?.item.name;
        let suffix = match def.form {
            Form::Adapter => "v",
            Form::Open => "s",
            Form::Closed if self.waits(def)? => "s",
            Form::Closed => return Ok(String::from(&**name)),
        };
        // Module `geo::area` may have a function `s` beside `geo::area`.
        let short = format!("{name}${suffix}");
        Ok(if self.program.find(&short).is_ok() {
            format!("{name}$${suffix}")
        } else {
            short
        })
    }

    /// Whether `def`, which is no adapter, is a generator.
    fn waits(&self, def: Def) -> Result<bool, Ice> {
        Ok(
            self.program.entry(def.item)?.item.kind == ItemKind::Function
                && self
                    .analysis
                    .facts(def.item)?
                    .effect()
                    .waits(def.form == Form::Open),
        )
    }

    /// The definition that is `item` as a function value.
    fn value(&mut self, item: ItemId) -> Result<Def, Ice> {
        let choice = self.analysis.value(item)?;
        let entry = self.program.entry(item)?.item;
        let counted = self.program.is_counted();
        let adapts = entry.ret != Ret::Uniform
            || entry
                .params
                .iter()
                .any(|p| p.kind == ParamKind::Unboxed || (counted && p.release));
        let def = if adapts {
            Def {
                item,
                form: Form::Adapter,
            }
        } else {
            self.variant(item, choice.open)?
        };
        if choice.waits {
            self.generators.insert(def);
        }
        self.need(def);
        Ok(def)
    }

    /// The local name of the runtime's export `name` of `file`.
    fn runtime(&mut self, file: &'a str, name: &str) -> Use<'a> {
        let mut local = if name.starts_with('$') {
            name.to_owned()
        } else {
            format!("${name}")
        };
        while *self.runtime.entry(local.clone()).or_insert(file) != file {
            local.push('$');
        }
        Use::Runtime {
            file,
            name: name.to_owned(),
            local,
        }
    }

    /// The local name of the export `name` of `file`, a file next to
    /// `module`.
    fn foreign(&mut self, module: &'a str, file: &'a str, name: &str) -> Use<'a> {
        let mut local = crate::names::made(module, "js$");
        for c in name.chars() {
            if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
                local.push(c);
            } else {
                local.push_str("$u");
                local.push_str(&u32::from(c).to_string());
            }
        }
        while *self.foreign.entry(local.clone()).or_insert((module, file)) != (module, file) {
            local.push('$');
        }
        Use::Foreign {
            module,
            file,
            name: name.to_owned(),
            local,
        }
    }

    /// The code of `def`.
    fn def(&mut self, def: Def) -> Result<Code<'a>, Ice> {
        let entry = *self.program.entry(def.item)?;
        let mut out = Out {
            code: Code {
                def,
                name: self.name(def)?,
                text: String::new(),
                marks: Vec::new(),
                uses: Vec::new(),
                eager: Vec::new(),
            },
            seen: FxHashSet::default(),
            item: def.item,
            open: def.form == Form::Open,
            body: self.program.body(def.item)?,
            plans: Vec::new(),
            temps: Vec::new(),
            inside: 0,
        };
        if def.form == Form::Adapter {
            self.adapter(entry.item, &mut out)?;
            return Ok(out.code);
        }
        self.plan(&mut out)?;
        let name = out.code.name.clone();
        let whole = Span {
            start: 0,
            end: number(out.body.ops.len()),
        };
        match entry.item.kind {
            ItemKind::Function => {
                let func = at(&out.body.funcs, 0)?;
                out.inside = 1;
                out.push(if self.waits(def)? {
                    "function* "
                } else {
                    "function "
                });
                out.mark_name(self.marks);
                out.push(&name);
                self.function(func, 0, &mut out)?;
            }
            ItemKind::Value => {
                out.push("const ");
                out.push(&name);
                out.push(" = ");
                self.span(whole, &mut out)?;
                out.push(";");
            }
            ItemKind::Code => self.span(whole, &mut out)?,
        }
        Ok(out.code)
    }

    /// The function value of an item that takes or returns numbers where a
    /// function value has boxed floats, or borrows what its caller would own.
    ///
    /// It can hand the marker of a bounced call on only when it does nothing
    /// after the call. Otherwise it makes that call itself.
    fn adapter(&mut self, item: &Item, out: &mut Out<'a>) -> Result<(), Ice> {
        let choice = self.analysis.value(out.item)?;
        let target = self.variant(out.item, choice.open)?;
        let counted = self.program.is_counted();
        let mut params = Vec::new();
        let mut args = Vec::new();
        let mut drops = Vec::new();
        for (n, param) in item.params.iter().enumerate() {
            let name = format!("a{n}");
            args.push(match param.kind {
                ParamKind::Plain => name.clone(),
                ParamKind::Unboxed => format!("{name}.v"),
            });
            if counted && param.release {
                drops.push(name.clone());
            }
            params.push(name);
        }
        let star = if choice.waits { "*" } else { "" };
        let call = format!(
            "{}{}({})",
            if choice.waits { "yield* " } else { "" },
            self.name(target)?,
            args.join(", ")
        );
        self.need(target);
        out.take(Use::Def(target));
        let name = out.code.name.clone();
        let params = params.join(", ");
        let class = match item.ret {
            Ret::Uniform => None,
            Ret::Float => Some("$Float"),
            Ret::F32 => Some("$F32"),
        };
        let class = class.map(|name| out.take(self.runtime("rt.mjs", name)));
        let wrapped = |value: &str| match &class {
            Some(class) => format!("new {class}({value})"),
            None => value.to_owned(),
        };
        let last = drops.is_empty() && class.is_none();
        let lines = if !last && self.tails.item_marks(out.item)? {
            let marker = out.take(self.runtime("rt.mjs", "$T"));
            let bounce = if choice.waits { "$bounceS" } else { "$bounce" };
            let bounce = out.take(self.runtime("rt.mjs", bounce));
            let again = if choice.waits { "yield* " } else { "" };
            let result = wrapped(&format!("r === {marker} ? {again}{bounce}() : r"));
            vec![format!("const r = {call};"), format!("return {result};")]
        } else {
            vec![format!("return {};", wrapped(&call))]
        };
        out.push(&format!("function{star} {name}({params}) {{\n"));
        if drops.is_empty() {
            for line in lines {
                out.push(&format!("  {line}\n"));
            }
        } else {
            let drop = out.take(self.runtime("rt.mjs", "$drop"));
            out.push("  try {\n");
            for line in lines {
                out.push(&format!("    {line}\n"));
            }
            out.push("  } finally {\n");
            for name in drops {
                out.push(&format!("    {drop}({name});\n"));
            }
            out.push("  }\n");
        }
        out.push("}");
        Ok(())
    }

    /// Decides how each call of the body is written.
    fn plan(&mut self, out: &mut Out<'a>) -> Result<(), Ice> {
        let body = out.body;
        out.temps = vec![Temps::default(); body.funcs.len().max(1)];
        for (func, temps) in body.funcs.iter().zip(&mut out.temps) {
            temps.result = func.temp;
        }
        for (n, site) in (0_u32..).zip(&body.sites) {
            let plan = self.site_plan(n, site, out)?;
            let temps = at_mut(&mut out.temps, site.func)?;
            let marked = plan.check || plan.wait == Wait::Pending;
            temps.result |= marked && !site.unused;
            if plan.wait == Wait::Asks && !plan.bounce {
                if !is_path(body, site.callee_ops)? {
                    temps.callees.insert(site.depth.saturating_add(1));
                }
                for (n, arg) in (1_u32..).zip(&site.args) {
                    if !arg.atom {
                        temps.args.insert(site.depth.saturating_add(n));
                    }
                }
            }
            out.plans.push(plan);
        }
        Ok(())
    }

    fn site_plan(&mut self, n: u32, site: &Site, out: &mut Out<'a>) -> Result<Plan, Ice> {
        let at_place = (out.item, out.open);
        Ok(match &site.callee {
            Callee::Direct(symbol) => match self.program.target(out.item, *symbol)? {
                Ref::Item(callee) => {
                    let known = site.args.iter().map(|a| a.known.as_slice());
                    let choice = self.analysis.call(self.program, at_place, callee, known)?;
                    let def = self.variant(callee, choice.open)?;
                    self.need(def);
                    let bounce = site.tail && self.tails.bounces(out.item, n)?;
                    if bounce && choice.waits {
                        self.generators.insert(def);
                    }
                    Plan {
                        callee: Some(self.name(def)?),
                        wait: if choice.waits { Wait::Always } else { Wait::No },
                        check: !site.tail && self.tails.item_marks(callee)?,
                        bounce,
                    }
                }
                Ref::Runtime { .. } | Ref::Foreign { .. } | Ref::Missing(_) => Plan {
                    callee: Some(self.symbol(*symbol, out)?),
                    wait: Wait::No,
                    check: false,
                    bounce: false,
                },
            },
            Callee::Indirect(known) => {
                let arity = number(site.args.len());
                let waits = self
                    .analysis
                    .may_wait(self.program, at_place, known, arity)?;
                Plan {
                    callee: None,
                    wait: if !waits {
                        Wait::No
                    } else if self.is_generator(out, known)? {
                        Wait::Always
                    } else {
                        Wait::Asks
                    },
                    check: !site.tail
                        && self
                            .tails
                            .value_marks(self.program, out.item, known, arity)?,
                    bounce: site.tail && self.tails.bounces(out.item, n)?,
                }
            }
            Callee::Js {
                callee,
                waits,
                calls,
            } => {
                let mut generator = *waits && !calls.is_empty();
                for &(arg, arity) in calls {
                    let known = &at(&site.args, arg)?.known;
                    generator |= !known.is_empty()
                        && self
                            .analysis
                            .may_wait(self.program, at_place, known, arity)?;
                }
                Plan {
                    callee: Some(if generator {
                        self.suspending(*callee, out)?
                    } else {
                        self.symbol(*callee, out)?
                    }),
                    wait: if generator {
                        Wait::Always
                    } else if *waits {
                        Wait::Pending
                    } else {
                        Wait::No
                    },
                    check: false,
                    bounce: false,
                }
            }
        })
    }

    /// Whether a value is, in all cases, a function of this item that is
    /// written as a generator, so that a call need not ask.
    fn is_generator(&self, out: &Out<'a>, known: &[Atom]) -> Result<bool, Ice> {
        let funcs = &self.analysis.facts(out.item)?.funcs;
        for atom in known {
            let Atom::Func(n) = atom else {
                return Ok(false);
            };
            if !at(funcs, *n)?.waits(out.open) {
                return Ok(false);
            }
        }
        Ok(!known.is_empty())
    }

    /// The name of `symbol`, which is no function value.
    fn symbol(&mut self, symbol: SymbolId, out: &mut Out<'a>) -> Result<String, Ice> {
        let target = self.program.target(out.item, symbol)?;
        let taken = match target {
            Ref::Item(item) => {
                let def = self.variant(item, false)?;
                self.need(def);
                let name = self.name(def)?;
                out.take(Use::Def(def));
                return Ok(name);
            }
            Ref::Runtime { file, name } => self.runtime(file, name),
            Ref::Foreign { module, file, name } => self.foreign(module, file, name),
            Ref::Missing(name) => {
                return Err(Ice::new(format!("no JS record defines `{name}`")));
            }
        };
        Ok(out.take(taken))
    }

    /// The name of the kernel `symbol` that is a generator: `…$s`.
    fn suspending(&mut self, symbol: SymbolId, out: &mut Out<'a>) -> Result<String, Ice> {
        let taken = match self.program.target(out.item, symbol)? {
            Ref::Runtime { file, name } => self.runtime(file, &format!("{name}$s")),
            Ref::Foreign { module, file, name } => self.foreign(module, file, &format!("{name}$s")),
            Ref::Item(_) | Ref::Missing(_) => {
                return Err(Ice::new("a kernel that is an item"));
            }
        };
        Ok(out.take(taken))
    }

    /// The parameters and the body of `func`, whose number is `id`, after its
    /// name.
    fn function(&mut self, func: &Func, id: u32, out: &mut Out<'a>) -> Result<(), Ice> {
        out.push("(");
        self.span(func.params, out)?;
        out.push(") ");
        self.block(func, id, out)
    }

    /// The body of `func` in braces.
    fn block(&mut self, func: &Func, id: u32, out: &mut Out<'a>) -> Result<(), Ice> {
        let temps = at(&out.temps, id)?.declared();
        if func.concise {
            out.push("{ ");
            if let Some(temps) = temps {
                out.push(&temps);
                out.push(" ");
            }
            out.push("return ");
            self.span(func.body, out)?;
            out.push("; }");
            return Ok(());
        }
        if temps.is_none() && func.body.start == func.body.end {
            out.push("{}");
            return Ok(());
        }
        out.push("{");
        if let Some(temps) = temps {
            out.line(func.indent.saturating_add(1));
            out.push(&temps);
        }
        self.span(func.body, out)?;
        out.line(func.indent);
        out.push("}");
        Ok(())
    }

    /// The function value `id`, written in place.
    fn closure(&mut self, id: u32, out: &mut Out<'a>) -> Result<u32, Ice> {
        let body = out.body;
        let func = at(&body.funcs, id)?;
        out.inside = out.inside.saturating_add(1);
        let effect = *at(&self.analysis.facts(out.item)?.funcs, id)?;
        if effect.waits(out.open) {
            let make = out.take(self.runtime("gen.mjs", "$g"));
            out.push(&make);
            out.push("(function* ");
            self.function(func, id, out)?;
            out.push(")");
        } else if func.concise && at(&out.temps, id)?.declared().is_none() {
            out.push("(");
            self.span(func.params, out)?;
            out.push(") => ");
            // An object after the arrow would be a block.
            let object = starts_with_brace(body, func.body)?;
            if object {
                out.push("(");
            }
            self.span(func.body, out)?;
            if object {
                out.push(")");
            }
        } else {
            out.push("(");
            self.span(func.params, out)?;
            out.push(") => ");
            self.block(func, id, out)?;
        }
        out.inside = out.inside.saturating_sub(1);
        Ok(func.end)
    }

    fn span(&mut self, span: Span, out: &mut Out<'a>) -> Result<(), Ice> {
        let body = out.body;
        let mut n = span.start;
        while n < span.end {
            let op = at(&body.ops, n)?;
            n = n.saturating_add(1);
            match op {
                Op::Text { start, end } => {
                    let text = usize::try_from(*start)
                        .ok()
                        .zip(usize::try_from(*end).ok())
                        .and_then(|(start, end)| body.text.get(start..end))
                        .ok_or_else(|| Ice::new("a JS record without its text"))?;
                    out.push(text);
                }
                Op::Sym(symbol) => {
                    let name = self.symbol(*symbol, out)?;
                    out.push(&name);
                }
                Op::FnValue(symbol) => {
                    let name = match self.program.target(out.item, *symbol)? {
                        Ref::Item(item) => {
                            let def = self.value(item)?;
                            out.take(Use::Def(def));
                            self.name(def)?
                        }
                        Ref::Runtime { .. } | Ref::Foreign { .. } | Ref::Missing(_) => {
                            self.symbol(*symbol, out)?
                        }
                    };
                    out.push(&name);
                }
                Op::Site(id) => {
                    self.site(*id, out)?;
                    n = at(&body.sites, *id)?.end;
                }
                Op::Func(id) => n = self.closure(*id, out)?,
                Op::At { line, column } => {
                    if self.marks {
                        out.mark(*line, *column);
                    }
                }
            }
        }
        Ok(())
    }

    /// The call `id`.
    fn site(&mut self, id: u32, out: &mut Out<'a>) -> Result<(), Ice> {
        let body = out.body;
        let site = at(&body.sites, id)?;
        let plan = at(&out.plans, id)?.clone();
        if let Callee::Direct(symbol) = &site.callee
            && let Ref::Item(callee) = self.program.target(out.item, *symbol)?
        {
            let known = site.args.iter().map(|a| a.known.as_slice());
            let place = (out.item, out.open);
            let choice = self.analysis.call(self.program, place, callee, known)?;
            let def = self.variant(callee, choice.open)?;
            out.take(Use::Def(def));
        }
        if plan.bounce {
            let name = if site.args.len() > 4 {
                "$tailN".to_owned()
            } else {
                format!("$tail{}", site.args.len())
            };
            let name = out.take(self.runtime("rt.mjs", &name));
            out.push(&name);
            out.push("(");
            self.callee(&plan, site, out)?;
            for arg in &site.args {
                out.push(", ");
                self.span(arg.ops, out)?;
            }
            out.push(")");
            return Ok(());
        }
        let marker = match plan.wait {
            Wait::Pending => Some("$P"),
            Wait::No | Wait::Always | Wait::Asks => plan.check.then_some("$T"),
        };
        let own = match (marker, plan.wait) {
            (Some(_), _) | (None, Wait::Asks | Wait::Pending) => prec::COND,
            (None, Wait::Always) => prec::ASSIGN,
            (None, Wait::No) => prec::CALL,
        };
        let Some(marker) = marker else {
            let open = own < site.prec;
            if open {
                out.push("(");
            }
            self.call(&plan, site, out)?;
            if open {
                out.push(")");
            }
            return Ok(());
        };
        let marker = out.take(self.runtime("rt.mjs", marker));
        let again = match plan.wait {
            Wait::Pending => "yield".to_owned(),
            Wait::No => format!("{}()", out.take(self.runtime("rt.mjs", "$bounce"))),
            Wait::Always | Wait::Asks => {
                format!("yield* {}()", out.take(self.runtime("rt.mjs", "$bounceS")))
            }
        };
        if site.unused {
            // Such a call is a statement of its own.
            let open = plan.wait == Wait::Always || plan.wait == Wait::Asks;
            out.push(if open { "if ((" } else { "if (" });
            self.call(&plan, site, out)?;
            out.push(if open { ") === " } else { " === " });
            out.push(&marker);
            out.push(") ");
            out.push(&again);
            return Ok(());
        }
        let open = own < site.prec;
        out.push(if open { "(($r = " } else { "($r = " });
        self.call(&plan, site, out)?;
        out.push(") === ");
        out.push(&marker);
        out.push(" ? ");
        out.push(&again);
        out.push(" : $r");
        if open {
            out.push(")");
        }
        Ok(())
    }

    fn callee(&mut self, plan: &Plan, site: &Site, out: &mut Out<'a>) -> Result<(), Ice> {
        match &plan.callee {
            Some(name) => {
                out.push(name);
                Ok(())
            }
            None => self.span(site.callee_ops, out),
        }
    }

    /// The call without a look at its result.
    fn call(&mut self, plan: &Plan, site: &Site, out: &mut Out<'a>) -> Result<(), Ice> {
        if plan.wait != Wait::Asks {
            if plan.wait == Wait::Always {
                out.push("yield* ");
            }
            self.callee(plan, site, out)?;
            out.push("(");
            for (n, arg) in site.args.iter().enumerate() {
                if n > 0 {
                    out.push(", ");
                }
                self.span(arg.ops, out)?;
            }
            out.push(")");
            return Ok(());
        }
        // `f.g === undefined ? f(x) : yield* f.g(x)`, where what is more than
        // a name is evaluated first, in order.
        let path = is_path(out.body, site.callee_ops)?;
        let temp = format!("$f{}", site.depth.saturating_add(1));
        let mut first = Vec::new();
        if !path {
            first.push((temp.clone(), site.callee_ops));
        }
        for (n, arg) in (1_u32..).zip(&site.args) {
            if !arg.atom {
                first.push((format!("$x{}", site.depth.saturating_add(n)), arg.ops));
            }
        }
        if !first.is_empty() {
            out.push("(");
        }
        for (name, ops) in &first {
            out.push(name);
            out.push(" = ");
            self.span(*ops, out)?;
            out.push(", ");
        }
        let callee = |this: &mut Self, out: &mut Out<'a>| {
            if path {
                this.span(site.callee_ops, out)
            } else {
                out.push(&temp);
                Ok(())
            }
        };
        callee(self, out)?;
        out.push(".g === undefined");
        if !first.is_empty() {
            out.push(")");
        }
        for (before, member) in [(" ? ", ""), (" : yield* ", ".g")] {
            out.push(before);
            callee(self, out)?;
            out.push(member);
            out.push("(");
            for (n, arg) in (1_u32..).zip(&site.args) {
                if n > 1 {
                    out.push(", ");
                }
                if arg.atom {
                    self.span(arg.ops, out)?;
                } else {
                    out.push(&format!("$x{}", site.depth.saturating_add(n)));
                }
            }
            out.push(")");
        }
        Ok(())
    }
}

/// The text under construction, with the place of the code in its item.
struct Out<'a> {
    code: Code<'a>,
    seen: FxHashSet<Use<'a>>,
    item: ItemId,
    /// Whether the rendering is the open one.
    open: bool,
    body: &'a Body,
    /// By site.
    plans: Vec<Plan>,
    /// By function.
    temps: Vec<Temps>,
    /// How many functions are around this place. The code runs when the file
    /// loads while there are none.
    inside: u32,
}

impl<'a> Out<'a> {
    fn push(&mut self, text: &str) {
        self.code.text.push_str(text);
    }

    fn line(&mut self, indent: u32) {
        self.push("\n");
        for _ in 0..indent {
            self.push("  ");
        }
    }

    /// Notes that the code uses `taken`, and gives its local name. A
    /// definition's is its own.
    fn take(&mut self, taken: Use<'a>) -> String {
        let local = match &taken {
            Use::Def(def) => {
                if self.inside == 0 && !self.code.eager.contains(def) {
                    self.code.eager.push(*def);
                }
                String::new()
            }
            Use::Runtime { local, .. } | Use::Foreign { local, .. } => local.clone(),
        };
        if !self.seen.contains(&taken) {
            self.seen.insert(taken.clone());
            self.code.uses.push(taken);
        }
        local
    }

    fn mark(&mut self, line: u32, column: u32) {
        let at = self.code.text.len();
        if let Some(last) = self.code.marks.last_mut()
            && last.at == at
            && last.name.is_none()
        {
            (last.line, last.column) = (line, column);
            return;
        }
        self.code.marks.push(Mark {
            at,
            line,
            column,
            name: None,
        });
    }

    /// Notes the source's name of the item's function, at the first place
    /// that its code names.
    fn mark_name(&mut self, marks: bool) {
        let first = self.body.ops.iter().find_map(|op| match op {
            Op::At { line, column } => Some((*line, *column)),
            Op::Text { .. } | Op::Sym(_) | Op::FnValue(_) | Op::Site(_) | Op::Func(_) => None,
        });
        if marks && let Some((line, column)) = first {
            let name = self.code.name.trim_end_matches("$s").replace('$', "::");
            self.code.marks.push(Mark {
                at: self.code.text.len(),
                line,
                column,
                name: Some(name),
            });
        }
    }
}

/// Whether the code in `span` is a name or a field of one, which can be
/// written twice.
fn is_path(body: &Body, span: Span) -> Result<bool, Ice> {
    for n in span.start..span.end {
        let simple = match at(&body.ops, n)? {
            Op::Sym(_) | Op::FnValue(_) | Op::At { .. } => true,
            Op::Text { start, end } => usize::try_from(*start)
                .ok()
                .zip(usize::try_from(*end).ok())
                .and_then(|(start, end)| body.text.get(start..end))
                .is_some_and(|text| {
                    text.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '$' | '_' | '.'))
                }),
            Op::Site(_) | Op::Func(_) => false,
        };
        if !simple {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the code in `span` starts with a `{`.
fn starts_with_brace(body: &Body, span: Span) -> Result<bool, Ice> {
    for n in span.start..span.end {
        match at(&body.ops, n)? {
            Op::At { .. } => {}
            Op::Text { start, .. } => {
                return Ok(usize::try_from(*start)
                    .ok()
                    .and_then(|start| body.text.get(start..))
                    .is_some_and(|text| text.starts_with('{')));
            }
            Op::Sym(_) | Op::FnValue(_) | Op::Site(_) | Op::Func(_) => return Ok(false),
        }
    }
    Ok(false)
}
