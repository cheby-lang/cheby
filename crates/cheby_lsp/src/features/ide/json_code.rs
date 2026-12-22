//! "Generate JSON functions" (§13.11.1, D-215, D-1402 to D-1409, D-2395,
//! D-2396, D-2878, D-2910): the `to_json` function and the decoder of a type, written
//! against `std::json` after the type's declaration.
//!
//! [`provide`] offers a `source` action on a type's declaration while
//! neither function exists (D-1402), with no edit: [`resolve_checked`]
//! writes the code again and the frame runs `verify` on it, as on a
//! refactor (D-1389). Listing writes the code too, so an offer is one that
//! can be written.
//!
//! **Names.** The type gets `to_json` and `decoder` while the module has
//! neither name, else `<type>_to_json` and `<type>_decoder` with a comment
//! that they do not satisfy `json::ToJson` (D-1404, D-1429). A field type of
//! the same module with neither function gets its own pair, always under the
//! second names, after its own declaration in the same edit. A function the
//! module or another module has counts by its name and its whole signature,
//! so a function of another shape is never called.
//!
//! **Fields** are written by [`Writer::encode`], [`Writer::encode_fn`] and
//! [`Writer::decode`]. One with no JSON form, or of a type whose functions the
//! module cannot call, is `todo` with a comment (D-1407).
//!
//! **Recursion.** A decoder is built before it runs, so one that names
//! itself, directly or through another type of the module, goes through
//! `decode::lazy` with a placeholder that has no value to read (D-1408).
//! Where no placeholder can be written, as for a type parameter's value, it
//! goes through `decode::then` on a success, which builds it as late
//! (D-2396).

use std::collections::{BTreeMap, BTreeSet};

use cheby_driver::analysis::{
    CtorFields, DefId, DefIndex, DefKind, Generics, ItemSig, ModulePath, ModuleView, Namespace,
    PlainDiagnostic, PlainEdit, Snapshot, TextRange, TextSize, Ty, TyKind, TypeDefKind, Vis,
    builtin,
};
use cheby_syntax::names::to_snake_case;
use cheby_syntax::{SyntaxKind as K, SyntaxTree};

use super::actions::{Action, ActionId, ActionKind, FixCx, writes_word};
use super::fill_arms::line_end;
use super::imports::{import_plan, parse_path, path_text};
use super::print::Printer;
use super::refactor::{Resolved, editable, writes_prelude_ok};
use super::rewrite::written;
use super::stubs::type_decl_at;
use super::{Refusal, scope};

/// The action's title (D-1402).
pub(crate) const GENERATE: &str = "Generate JSON functions";

/// The modules every generated pair names.
const JSON: &str = "std::json";
const DECODE: &str = "std::json::decode";

/// The deepest decoder written in one expression: deeper parts are bound
/// first, so that generated code never gets W0015 (D-1954).
const MAX_DEPTH: u32 = 2;

/// The deepest decoder that `decode::field` takes as an argument, which
/// stands in a call of `decode::object1` to `decode::object8` (D-2878).
const MAX_FIELD_DEPTH: u32 = 1;

/// The most fields that one object decoder takes (D-2874). The fields of a
/// longer record go into groups that `decode::map2` joins (D-2877).
const MAX_FIELDS: usize = 8;

/// The longest placeholder written for a decoder that fails. A longer one
/// counts as one that cannot be written (D-2396).
const MAX_PLACEHOLDER: usize = 200;

/// The action for the type whose declaration holds `range` (module doc).
pub(crate) fn provide(
    cx: &FixCx<'_>,
    range: TextRange,
    _diagnostics: &[(usize, &PlainDiagnostic)],
) -> Vec<Action> {
    if !cx.resolve_edits {
        return Vec::new();
    }
    let Some(ty) = type_decl_at(cx, range) else {
        return Vec::new();
    };
    if generate(cx, ty.index).is_none() {
        return Vec::new();
    }
    let Some(name) = own_name(cx, ty.index) else {
        return Vec::new();
    };
    vec![Action {
        title: GENERATE.to_owned(),
        kind: ActionKind::Source,
        diagnostic: None,
        preferred: false,
        removes: false,
        edit: None,
        data: Some(ActionId::GenerateJson { ty: name }),
        disabled: None,
        command: None,
    }]
}

/// The edits of the action at `range`, with the ranges they wrote, which the
/// frame checks through `verify`.
///
/// # Errors
///
/// A [`Refusal`] when the type is gone or has a JSON function now.
pub(crate) fn resolve_checked(
    cx: &FixCx<'_>,
    range: TextRange,
    id: &ActionId,
) -> Result<Resolved, Refusal> {
    let gone = || Refusal("the JSON functions cannot be generated here any more".to_owned());
    let ActionId::GenerateJson { ty: wanted } = id else {
        return Err(gone());
    };
    let ty = type_decl_at(cx, range).ok_or_else(gone)?;
    if own_name(cx, ty.index).as_ref() != Some(wanted) {
        return Err(gone());
    }
    let raw = generate(cx, ty.index).ok_or_else(gone)?;
    let path = cx.path().ok_or_else(gone)?.to_path_buf();
    let wrote = written(&raw).ok_or_else(gone)?;
    Ok(Resolved {
        edits: raw
            .into_iter()
            .map(|(range, replacement)| PlainEdit {
                path: path.clone(),
                range,
                replacement,
            })
            .collect(),
        written: wrote.into_iter().map(|at| (path.clone(), at)).collect(),
    })
}

/// The registry's resolver: [`resolve_checked`]'s edits alone. The frame
/// calls [`resolve_checked`] itself, as it does for a refactor.
///
/// # Errors
///
/// As [`resolve_checked`].
pub(crate) fn resolve(
    cx: &FixCx<'_>,
    range: TextRange,
    id: &ActionId,
) -> Result<Vec<PlainEdit>, Refusal> {
    resolve_checked(cx, range, id).map(|resolved| resolved.edits)
}

/// The name of the item `index` of the request's module.
fn own_name(cx: &FixCx<'_>, index: DefIndex) -> Option<String> {
    let item = cx.view.interface()?.item(index)?;
    Some(
        cx.analyzed
            .snapshot
            .globals()
            .names
            .get(item.name)
            .to_owned(),
    )
}

/// The insertions that write the functions of the type `root`, ascending, one
/// per place. `None` when they are not offered: in a std checkout, whose
/// `pub` items no action writes (D-1706), in a file with a grammar error,
/// for a type with no constructors, or one that has a JSON function (D-1402).
fn generate(cx: &FixCx<'_>, root: DefIndex) -> Option<Vec<(TextRange, String)>> {
    let snapshot = &*cx.analyzed.snapshot;
    if snapshot.is_std_checkout() {
        return None;
    }
    let tree = editable(cx)?;
    // A name a field's binder takes may be one a later field's import
    // binds, so the code is written again until it names no new module.
    let mut reserved: BTreeSet<String> = BTreeSet::new();
    for _ in 0..8_u8 {
        let mut writer = Writer::new(cx, tree, &reserved)?;
        let edits = writer.write(root)?;
        let names: BTreeSet<String> = writer
            .modules
            .values()
            .flatten()
            .map(|module| module.name.clone())
            .collect();
        if names.is_subset(&reserved) {
            return Some(edits);
        }
        reserved.extend(names);
    }
    None
}

/// A module the code names.
#[derive(Clone, Debug)]
struct Module {
    /// The name that qualifies its items.
    name: String,
    /// The import to add, if the module has none.
    edit: Option<(TextRange, String)>,
}

/// The two functions of a type, as names in its module. `None` for one that
/// does not exist.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Pair {
    encoder: Option<Function>,
    decoder: Option<Function>,
}

/// One JSON function of a type.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Function {
    name: String,
    /// Which type parameters of the type need `json::ToJson`: every one for
    /// a generated encoder, the bounded ones for a written one.
    bounded: Vec<bool>,
}

/// A type of the module that gets functions.
#[derive(Clone, Debug)]
struct Planned {
    ty: DefIndex,
    encoder: String,
    decoder: String,
}

/// A decoder as code, and how deep its function calls nest (D-1954).
#[derive(Clone, Debug)]
struct Decoder {
    text: String,
    depth: u32,
}

impl Decoder {
    /// A call of `callee` with `args`.
    fn call(callee: &str, args: &[Self]) -> Self {
        let texts: Vec<&str> = args.iter().map(|arg| arg.text.as_str()).collect();
        let deepest = args.iter().map(|arg| arg.depth).max().unwrap_or(0);
        Self {
            text: format!("{callee}({})", texts.join(", ")),
            depth: deepest.saturating_add(1),
        }
    }

    /// Text that calls nothing, as a name or a closure (D-1954).
    const fn leaf(text: String) -> Self {
        Self { text, depth: 0 }
    }
}

/// The type being written, as its fields read it.
#[derive(Clone, Copy, Debug)]
struct Owner<'a> {
    ty: DefIndex,
    generics: &'a Generics,
}

/// A field of a constructor.
#[derive(Clone, Debug)]
struct Field {
    /// Its JSON key: its name, or its position (D-225, D-1403).
    key: String,
    /// The name wanted for a binder of it (D-1405, D-2396).
    wanted: String,
    ty: Ty,
}

/// Writes the functions of one request.
struct Writer<'a> {
    cx: &'a FixCx<'a>,
    snapshot: &'a Snapshot,
    home: ModuleView<'a>,
    tree: &'a SyntaxTree,
    printer: Printer<'a>,
    /// The modules named so far, by path; `None` for one the module cannot
    /// name.
    modules: BTreeMap<String, Option<Module>>,
    /// The types that get functions, the root first.
    planned: Vec<Planned>,
    /// Names no binder may take: those the modules bind.
    reserved: &'a BTreeSet<String>,
    /// The prelude constructors written, which the module must not hide
    /// (D-1678).
    prelude: BTreeSet<&'static str>,
}

impl<'a> Writer<'a> {
    /// A writer for the request's module, with `std::json` and its decoders
    /// named. `None` where they cannot be imported.
    fn new(
        cx: &'a FixCx<'a>,
        tree: &'a SyntaxTree,
        reserved: &'a BTreeSet<String>,
    ) -> Option<Self> {
        let snapshot = &*cx.analyzed.snapshot;
        let mut writer = Self {
            cx,
            snapshot,
            home: cx.view,
            tree,
            printer: Printer::new(snapshot, cx.view),
            modules: BTreeMap::new(),
            planned: Vec::new(),
            reserved,
            prelude: BTreeSet::new(),
        };
        writer.module(&parse_path(JSON)?)?;
        writer.module(&parse_path(DECODE)?)?;
        Some(writer)
    }

    /// The name that qualifies the items of the module at `path`, with its
    /// import planned. `None` when it cannot be imported, or when a new
    /// import would take the name of another one or of a generated function.
    fn module(&mut self, path: &ModulePath) -> Option<String> {
        let key = path_text(path);
        if let Some(known) = self.modules.get(&key) {
            return known.as_ref().map(|module| module.name.clone());
        }
        let plan = import_plan(self.snapshot, self.home, self.cx.std.index(), path);
        let module = plan
            .filter(|plan| {
                plan.edit.is_none()
                    || !(self.modules.values().flatten().any(|m| m.name == plan.name)
                        || self
                            .planned
                            .iter()
                            .any(|p| p.encoder == plan.name || p.decoder == plan.name))
            })
            .map(|plan| Module {
                name: plan.name,
                edit: plan.edit,
            });
        let name = module.as_ref().map(|module| module.name.clone());
        self.modules.insert(key, module);
        name
    }

    /// The name that qualifies `std::json`'s items, named by [`Self::new`].
    fn json(&self) -> &str {
        self.named(JSON)
    }

    /// The name that qualifies the items of `std::json::decode`.
    fn decode_module(&self) -> &str {
        self.named(DECODE)
    }

    /// The name of a module [`Self::new`] planned.
    fn named(&self, path: &'static str) -> &str {
        self.modules
            .get(path)
            .and_then(Option::as_ref)
            .map_or(path, |module| module.name.as_str())
    }

    /// The insertions for `root` and every type of the module it needs.
    fn write(&mut self, root: DefIndex) -> Option<Vec<(TextRange, String)>> {
        let own = DefId::new(self.home.id(), root);
        if self.functions(own) != Pair::default() {
            return None;
        }
        self.plan(root, true)?;
        let mut blocks: Vec<(TextSize, String)> = Vec::new();
        let mut next = 0_usize;
        // Writing a type can plan another one.
        while let Some(planned) = self.planned.get(next).cloned() {
            next = next.checked_add(1)?;
            // A comment after the type stays on its line.
            let end = line_end(
                self.cx.text,
                self.declaration(planned.ty)?.text_range().end(),
            );
            blocks.push((end, self.functions_text(&planned)?));
        }
        let words: Vec<&str> = self.prelude.iter().copied().collect();
        if !writes_prelude_ok(self.cx, 0, &words) {
            return None;
        }
        // Imports first, shorter paths before the ones below them, and one
        // insertion per place.
        let mut at_place: BTreeMap<TextSize, String> = BTreeMap::new();
        for (range, line) in self
            .modules
            .values()
            .flatten()
            .filter_map(|m| m.edit.as_ref())
        {
            at_place.entry(range.start()).or_default().push_str(line);
        }
        for (at, text) in blocks {
            at_place.entry(at).or_default().push_str(&text);
        }
        Some(
            at_place
                .into_iter()
                .map(|(at, text)| (TextRange::empty(at), text))
                .collect(),
        )
    }

    /// The declaration of the type `ty` of the module.
    fn declaration(&self, ty: DefIndex) -> Option<cheby_syntax::SyntaxNode<'a>> {
        self.tree.node(self.home.resolved()?.item(ty)?.node)
    }

    /// Plans the functions of the type `ty` of the module, the plain names
    /// for the `root` when both are free. `None` for a type they cannot be
    /// written for.
    fn plan(&mut self, ty: DefIndex, root: bool) -> Option<()> {
        let ctors = self.constructors(ty)?;
        // Two variants with one tag could not be told apart.
        let mut tags: Vec<String> = ctors.iter().map(|(name, _)| to_snake_case(name)).collect();
        tags.sort();
        let count = tags.len();
        tags.dedup();
        if ctors.is_empty() || tags.len() != count || !self.finite(ty, &mut Vec::new()) {
            return None;
        }
        let free = |name: &str| {
            scope::is_free_in_module(self.snapshot, self.home, name)
                && !self
                    .modules
                    .values()
                    .flatten()
                    .any(|module| module.name == name)
                && !self
                    .planned
                    .iter()
                    .any(|p| p.encoder == name || p.decoder == name)
        };
        let snake = to_snake_case(&self.item_name(DefId::new(self.home.id(), ty))?);
        let names = [
            ("to_json".to_owned(), "decoder".to_owned()),
            (format!("{snake}_to_json"), format!("{snake}_decoder")),
        ];
        let (encoder, decoder) = names
            .into_iter()
            .skip(usize::from(!root))
            .find(|(encoder, decoder)| free(encoder) && free(decoder))?;
        self.planned.push(Planned {
            ty,
            encoder,
            decoder,
        });
        Some(())
    }

    /// The name of `def`.
    fn item_name(&self, def: DefId) -> Option<String> {
        let item = self
            .snapshot
            .interfaces()
            .get(def.module)?
            .item(def.index)?;
        Some(self.snapshot.globals().names.get(item.name).to_owned())
    }

    /// The constructors of the type `ty` of the module with their fields, in
    /// order. `None` for a type that has none to write.
    fn constructors(&self, ty: DefIndex) -> Option<Vec<(String, &'a CtorFields)>> {
        let own = self.home.interface()?;
        let ItemSig::Type(def) = &own.item(ty)?.sig else {
            return None;
        };
        let TypeDefKind::Adt { ctors } = &def.kind else {
            return None;
        };
        ctors
            .iter()
            .map(|&index| {
                let item = own.item(index)?;
                let ItemSig::Ctor(sig) = &item.sig else {
                    return None;
                };
                let name = self.snapshot.globals().names.get(item.name).to_owned();
                Some((name, &sig.fields))
            })
            .collect()
    }

    /// The fields of a constructor, with their keys.
    fn fields(&self, fields: &CtorFields) -> Vec<Field> {
        match fields {
            CtorFields::Unit => Vec::new(),
            CtorFields::Positional(types) => types
                .iter()
                .enumerate()
                .map(|(at, &ty)| Field {
                    key: at.to_string(),
                    wanted: if types.len() == 1 {
                        "value".to_owned()
                    } else {
                        format!("value_{at}")
                    },
                    ty,
                })
                .collect(),
            CtorFields::Named(fields) => fields
                .iter()
                .map(|&(name, ty)| {
                    let name = self.snapshot.globals().names.get(name).to_owned();
                    Field {
                        key: name.clone(),
                        wanted: name,
                        ty,
                    }
                })
                .collect(),
        }
    }

    /// Whether the type `ty` has a value that holds no other value of it, so
    /// that its decoder ends where nothing can be decoded.
    fn finite(&self, ty: DefIndex, inside: &mut Vec<DefIndex>) -> bool {
        if inside.contains(&ty) {
            return false;
        }
        let Some(ctors) = self.constructors(ty) else {
            return true;
        };
        inside.push(ty);
        let finite = ctors
            .iter()
            .any(|(_, fields)| self.finite_fields(fields, inside));
        inside.pop();
        finite
    }

    /// Whether every field of a constructor ends ([`Self::finite`]).
    fn finite_fields(&self, fields: &CtorFields, inside: &mut Vec<DefIndex>) -> bool {
        self.fields(fields).iter().all(|field| {
            self.own_type(field.ty)
                .is_none_or(|def| self.finite(def, inside))
        })
    }

    /// The type of the module that `ty` names at its head.
    fn own_type(&self, ty: Ty) -> Option<DefIndex> {
        match self.snapshot.globals().types.kind(ty) {
            TyKind::Named { def, .. } if def.module == self.home.id() => Some(def.index),
            TyKind::Named { .. }
            | TyKind::Error
            | TyKind::Never
            | TyKind::Param(_)
            | TyKind::Dyn { .. }
            | TyKind::Tuple(_)
            | TyKind::Fn { .. } => None,
        }
    }

    /// Whether a value of the module's type `from` can hold one of `to`, so
    /// that building the decoder of `from` may build that of `to`.
    fn reaches(&self, from: DefIndex, to: DefIndex) -> bool {
        let mut seen: BTreeSet<DefIndex> = BTreeSet::new();
        let mut stack = vec![from];
        while let Some(ty) = stack.pop() {
            if ty == to {
                return true;
            }
            if !seen.insert(ty) {
                continue;
            }
            for (_, fields) in self.constructors(ty).unwrap_or_default() {
                for field in self.fields(fields) {
                    self.mentioned(field.ty, &mut stack);
                }
            }
        }
        false
    }

    /// Adds the module's types that `ty` names, at any depth, to `out`.
    fn mentioned(&self, ty: Ty, out: &mut Vec<DefIndex>) {
        out.extend(self.own_type(ty));
        match self.snapshot.globals().types.kind(ty) {
            TyKind::Named { args, .. } | TyKind::Dyn { args, .. } => {
                for &arg in args {
                    self.mentioned(arg, out);
                }
            }
            TyKind::Tuple(elems) => {
                for &elem in elems {
                    self.mentioned(elem, out);
                }
            }
            TyKind::Fn { .. } | TyKind::Error | TyKind::Never | TyKind::Param(_) => {}
        }
    }

    /// The path of the item `def`, as `std::json::Value`.
    fn is_item(&self, def: DefId, module: &str, name: &str) -> bool {
        self.snapshot
            .table()
            .get(def.module)
            .is_some_and(|info| path_text(&info.path) == module)
            && self.item_name(def).as_deref() == Some(name)
    }

    /// Whether `ty` is `json::Value`, a field of a shape no type gives.
    fn is_value(&self, ty: Ty) -> bool {
        self.is_json_type(ty, "Value")
    }

    /// Whether `ty` is the type `name` of `std::json`.
    fn is_json_type(&self, ty: Ty, name: &str) -> bool {
        match self.snapshot.globals().types.kind(ty) {
            TyKind::Named { def, .. } => self.is_item(*def, JSON, name),
            TyKind::Error
            | TyKind::Never
            | TyKind::Param(_)
            | TyKind::Dyn { .. }
            | TyKind::Tuple(_)
            | TyKind::Fn { .. } => false,
        }
    }

    /// Whether `ty` is `def` applied to its own `count` type parameters, in
    /// order.
    fn is_itself(&self, ty: Ty, def: DefId, count: usize) -> bool {
        let types = &self.snapshot.globals().types;
        match types.kind(ty) {
            TyKind::Named { def: named, args } => {
                *named == def
                    && args.len() == count
                    && self.type_generics(def).is_some_and(|generics| {
                        generics
                            .params
                            .iter_enumerated()
                            .zip(args.iter())
                            .all(|((param, _), &arg)| types.param(param) == arg)
                    })
            }
            TyKind::Error
            | TyKind::Never
            | TyKind::Param(_)
            | TyKind::Dyn { .. }
            | TyKind::Tuple(_)
            | TyKind::Fn { .. } => false,
        }
    }

    /// The type parameters of the type `def`.
    fn type_generics(&self, def: DefId) -> Option<&'a Generics> {
        match &self
            .snapshot
            .interfaces()
            .get(def.module)?
            .item(def.index)?
            .sig
        {
            ItemSig::Type(ty) => Some(&ty.generics),
            ItemSig::Fn(_)
            | ItemSig::Ctor(_)
            | ItemSig::Alias(_)
            | ItemSig::Const(_)
            | ItemSig::Interface(_)
            | ItemSig::InterfaceFn(_)
            | ItemSig::Test
            | ItemSig::Error => None,
        }
    }

    /// The JSON functions that the type `def` has in its own module and that
    /// the request's module may call, found by name and by the signature that
    /// this action writes (module doc).
    fn functions(&self, def: DefId) -> Pair {
        let Some(name) = self.item_name(def) else {
            return Pair::default();
        };
        let snake = to_snake_case(&name);
        let find = |suffix: &str, fits: &dyn Fn(&cheby_driver::analysis::FnSig) -> bool| {
            [suffix.to_owned(), format!("{snake}_{suffix}")]
                .into_iter()
                .find_map(|name| self.callable(def, &name, fits))
        };
        let Some(count) = self.type_generics(def).map(|g| g.params.len()) else {
            return Pair::default();
        };
        let types = &self.snapshot.globals().types;
        let encoder = find("to_json", &|sig| {
            matches!(&*sig.params, [only] if self.is_itself(only.ty, def, count))
                && sig.generics.params.len() == count
                && self.is_json_type(sig.ret, "Json")
                && sig.generics.params.iter().all(|param| {
                    param
                        .bounds
                        .iter()
                        .all(|&bound| self.is_item(bound, JSON, "ToJson"))
                })
        });
        let decodes_to = |ty: Ty, what: &dyn Fn(Ty) -> bool| match types.kind(ty) {
            TyKind::Named { def, args } => {
                self.is_item(*def, DECODE, "Decoder") && matches!(&**args, [only] if what(*only))
            }
            TyKind::Error
            | TyKind::Never
            | TyKind::Param(_)
            | TyKind::Dyn { .. }
            | TyKind::Tuple(_)
            | TyKind::Fn { .. } => false,
        };
        let decoder = find("decoder", &|sig| {
            decodes_to(sig.ret, &|ty| self.is_itself(ty, def, count))
                && sig.params.len() == count
                && sig.generics.params.len() == count
                && sig.generics.params.iter().all(|p| p.bounds.is_empty())
                && sig
                    .params
                    .iter()
                    .zip(sig.generics.params.iter_enumerated())
                    .all(|(param, (at, _))| decodes_to(param.ty, &|ty| ty == types.param(at)))
        });
        Pair { encoder, decoder }
    }

    /// The function `name` beside the type `def`, when its signature `fits`
    /// and the request's module sees it.
    fn callable(
        &self,
        def: DefId,
        name: &str,
        fits: &dyn Fn(&cheby_driver::analysis::FnSig) -> bool,
    ) -> Option<Function> {
        let iface = self.snapshot.interfaces().get(def.module)?;
        let index = iface.lookup(
            Namespace::Value,
            self.snapshot.globals().names.lookup(name)?,
        )?;
        let item = iface.item(index)?;
        let ItemSig::Fn(sig) = &item.sig else {
            return None;
        };
        let package = |module| self.snapshot.table().get(module).map(|info| info.package);
        let seen = match item.vis {
            Vis::Priv => def.module == self.home.id(),
            Vis::Package => package(def.module) == package(self.home.id()),
            Vis::Pub => true,
        };
        (item.kind == DefKind::Fn && seen && fits(sig)).then(|| Function {
            name: name.to_owned(),
            bounded: sig
                .generics
                .params
                .iter()
                .map(|param| !param.bounds.is_empty())
                .collect(),
        })
    }

    /// The functions of `def`, those that exist or, for a type of the module
    /// with neither, those this edit writes, with the name that qualifies
    /// them: `""` in the module itself, else the module's with `::`.
    fn pair_of(&mut self, def: DefId) -> (String, Pair) {
        let none = || (String::new(), Pair::default());
        if def.module == self.home.id() {
            let written = self.functions(def);
            if written != Pair::default() {
                return (String::new(), written);
            }
            if !self.planned.iter().any(|p| p.ty == def.index)
                && self.plan(def.index, false).is_none()
            {
                return none();
            }
            let count = self.type_generics(def).map_or(0, |g| g.params.len());
            let Some(planned) = self.planned.iter().find(|p| p.ty == def.index) else {
                return none();
            };
            let function = |name: &str, bounded: bool| {
                Some(Function {
                    name: name.to_owned(),
                    bounded: vec![bounded; count],
                })
            };
            return (
                String::new(),
                Pair {
                    encoder: function(&planned.encoder, true),
                    decoder: function(&planned.decoder, false),
                },
            );
        }
        let pair = self.functions(def);
        if pair == Pair::default() {
            return none();
        }
        let Some(module) = self
            .snapshot
            .written_path(def.module)
            .and_then(|path| self.module(&path))
        else {
            return none();
        };
        (format!("{module}::"), pair)
    }

    /// Whether `ty` satisfies `json::ToJson`: a type parameter, which the
    /// generated function bounds, or a type with an encoder under the
    /// interface's own name (§8.2, D-1406).
    fn satisfies(&mut self, ty: Ty) -> bool {
        match self.snapshot.globals().types.kind(ty).clone() {
            TyKind::Param(_) => true,
            TyKind::Named { def, args } => {
                let (_, pair) = self.pair_of(def);
                pair.encoder.is_some_and(|encoder| {
                    encoder.name == "to_json" && self.bounds_hold(&encoder, &args)
                })
            }
            TyKind::Error
            | TyKind::Never
            | TyKind::Dyn { .. }
            | TyKind::Tuple(_)
            | TyKind::Fn { .. } => false,
        }
    }

    /// Whether the type arguments `args` satisfy what `encoder` asks.
    fn bounds_hold(&mut self, encoder: &Function, args: &[Ty]) -> bool {
        encoder
            .bounded
            .iter()
            .zip(args)
            .all(|(&bounded, &arg)| !bounded || self.satisfies(arg))
    }

    /// The function value that turns a `ty` into a `json::Json`.
    fn encode_fn(&mut self, ty: Ty, owner: Owner<'_>, taken: &[String]) -> Result<String, String> {
        let json = self.json().to_owned();
        let direct = match self.snapshot.globals().types.kind(ty).clone() {
            TyKind::Param(_) => Some(format!("{json}::ToJson::to_json")),
            TyKind::Named { def, args } => match scalar(def) {
                Some(name) => Some(format!("{json}::{name}")),
                None if self.is_value(ty) => Some(format!("{json}::from_value")),
                None if def == builtin::LIST || def == builtin::OPTION => None,
                None => {
                    let (module, pair) = self.pair_of(def);
                    let encoder = pair
                        .encoder
                        .ok_or_else(|| self.no_function(def, "to_json"))?;
                    if !self.bounds_hold(&encoder, &args) {
                        return Err(self.no_form(ty, owner));
                    }
                    Some(format!("{module}{}", encoder.name))
                }
            },
            TyKind::Error
            | TyKind::Never
            | TyKind::Dyn { .. }
            | TyKind::Tuple(_)
            | TyKind::Fn { .. } => None,
        };
        if let Some(direct) = direct {
            return Ok(direct);
        }
        let item = self
            .fresh(owner, "item", taken)
            .ok_or_else(|| self.no_form(ty, owner))?;
        let mut inside = taken.to_vec();
        inside.push(item.clone());
        let body = self.encode(ty, &item, owner, &inside)?;
        Ok(format!("fn({item}) {{ {body} }}"))
    }

    /// `value`, an expression of type `ty`, as a `json::Json`, or the
    /// comment that says why there is none (D-1407).
    fn encode(
        &mut self,
        ty: Ty,
        value: &str,
        owner: Owner<'_>,
        taken: &[String],
    ) -> Result<String, String> {
        let json = self.json().to_owned();
        match self.snapshot.globals().types.kind(ty).clone() {
            TyKind::Named { def, args } if def == builtin::LIST => {
                let &[elem] = &*args else {
                    return Err(self.no_form(ty, owner));
                };
                let encode = self.encode_fn(elem, owner, taken)?;
                Ok(format!("{json}::array({value}, {encode})"))
            }
            TyKind::Named { def, args } if def == builtin::OPTION => {
                let &[inner] = &*args else {
                    return Err(self.no_form(ty, owner));
                };
                // `null` could not tell `None` from `Some(None)`, nor from
                // `Some(json::Null)` (D-2395).
                if self.is_option(inner) || self.is_value(inner) {
                    return Err(self.no_form(ty, owner));
                }
                let encode = self.encode_fn(inner, owner, taken)?;
                Ok(format!("{json}::nullable({value}, {encode})"))
            }
            TyKind::Named { .. } | TyKind::Param(_) => {
                let encode = self.encode_fn(ty, owner, taken)?;
                Ok(format!("{encode}({value})"))
            }
            TyKind::Error
            | TyKind::Never
            | TyKind::Dyn { .. }
            | TyKind::Tuple(_)
            | TyKind::Fn { .. } => Err(self.no_form(ty, owner)),
        }
    }

    /// Whether `ty` is an `Option`.
    fn is_option(&self, ty: Ty) -> bool {
        self.is_head(ty, builtin::OPTION)
    }

    /// Whether `ty` is `def` at its head.
    fn is_head(&self, ty: Ty, def: DefId) -> bool {
        matches!(self.snapshot.globals().types.kind(ty), TyKind::Named { def: head, .. } if *head == def)
    }

    /// The comment for a type with no JSON form (D-1407).
    fn no_form(&self, ty: Ty, owner: Owner<'_>) -> String {
        format!(
            "`{}` has no JSON form here",
            self.printer.type_display(ty, Some(owner.generics))
        )
    }

    /// The comment for a type whose `function` is missing.
    fn no_function(&self, def: DefId, function: &str) -> String {
        format!(
            "`{}` has no `{function}` that can be called here",
            self.printer.def_name(def)
        )
    }

    /// The decoder of a `ty`, no deeper than [`MAX_DEPTH`]: deeper parts are
    /// bound in `bound`, under names from `wanted`. `params` are the owner's
    /// decoder parameters.
    fn decode(
        &mut self,
        ty: Ty,
        owner: Owner<'_>,
        wanted: &str,
        body: &mut Body<'_>,
    ) -> Result<Decoder, String> {
        let decode = self.decode_module().to_owned();
        if self.is_value(ty) {
            return Ok(Decoder::call(&format!("{}::value", self.json()), &[]));
        }
        let made = match self.snapshot.globals().types.kind(ty).clone() {
            TyKind::Param(param) => {
                let name = owner
                    .generics
                    .params
                    .iter_enumerated()
                    .zip(body.params)
                    .find(|((at, _), _)| *at == param)
                    .map(|(_, name)| name.clone())
                    .ok_or_else(|| self.no_form(ty, owner))?;
                Decoder::leaf(name)
            }
            TyKind::Named { def, args } => {
                if let Some(name) = scalar(def) {
                    Decoder::call(&format!("{decode}::{name}"), &[])
                } else if def == builtin::LIST || def == builtin::OPTION {
                    let &[inner] = &*args else {
                        return Err(self.no_form(ty, owner));
                    };
                    if def == builtin::OPTION && (self.is_option(inner) || self.is_value(inner)) {
                        return Err(self.no_form(ty, owner));
                    }
                    let inner = self.decode(inner, owner, wanted, body)?;
                    let inner =
                        self.shallow(inner, MAX_DEPTH.saturating_sub(1), owner, wanted, body)?;
                    let name = if def == builtin::LIST {
                        "list"
                    } else {
                        "optional"
                    };
                    Decoder::call(&format!("{decode}::{name}"), &[inner])
                } else {
                    self.decode_named(def, &args, owner, wanted, body)?
                }
            }
            TyKind::Error
            | TyKind::Never
            | TyKind::Dyn { .. }
            | TyKind::Tuple(_)
            | TyKind::Fn { .. } => return Err(self.no_form(ty, owner)),
        };
        self.shallow(made, MAX_DEPTH, owner, wanted, body)
    }

    /// The decoder of the type `def` applied to `args`, through its own
    /// decoder function, and late when it leads back to the owner.
    fn decode_named(
        &mut self,
        def: DefId,
        args: &[Ty],
        owner: Owner<'_>,
        wanted: &str,
        body: &mut Body<'_>,
    ) -> Result<Decoder, String> {
        let (module, pair) = self.pair_of(def);
        let decoder = pair
            .decoder
            .ok_or_else(|| self.no_function(def, "decoder"))?;
        let mut parts = Vec::with_capacity(args.len());
        for &arg in args {
            let part = self.decode(arg, owner, wanted, body)?;
            parts.push(self.shallow(part, MAX_DEPTH.saturating_sub(1), owner, wanted, body)?);
        }
        let function = format!("{module}{}", decoder.name);
        if def.module != self.home.id() || !self.reaches(def.index, owner.ty) {
            return Ok(Decoder::call(&function, &parts));
        }
        let decode = self.decode_module().to_owned();
        let call = Decoder::call(&function, &parts).text;
        if let Some(placeholder) = self.placeholder_of(def.index, &mut Vec::new()) {
            let make = if parts.is_empty() {
                function
            } else {
                format!("fn() {{ {call} }}")
            };
            return Ok(Decoder::call(
                &format!("{decode}::lazy"),
                &[Decoder::leaf(placeholder), Decoder::leaf(make)],
            ));
        }
        Ok(Decoder::call(
            &format!("{decode}::then"),
            &[
                Decoder::call(
                    &format!("{decode}::success"),
                    &[Decoder::leaf("\"\"".to_owned())],
                ),
                Decoder::leaf(format!("fn(_) {{ {call} }}")),
            ],
        ))
    }

    /// `decoder` when it nests at most `max` calls, else a name bound to it.
    fn shallow(
        &self,
        decoder: Decoder,
        max: u32,
        owner: Owner<'_>,
        wanted: &str,
        body: &mut Body<'_>,
    ) -> Result<Decoder, String> {
        if decoder.depth <= max {
            return Ok(decoder);
        }
        let name = self
            .fresh(owner, &format!("{wanted}_decoder"), &body.taken)
            .ok_or_else(|| "this field's decoder has no free name".to_owned())?;
        body.taken.push(name.clone());
        body.bound.push(format!("let {name} = {}", decoder.text));
        Ok(Decoder::leaf(name))
    }

    /// A value of the module's type `ty` that a decoder gives where it fails,
    /// written with no type parameter's value (D-1408, D-2396): a variant
    /// with no fields, else the first whose fields all have one.
    fn placeholder_of(&mut self, ty: DefIndex, inside: &mut Vec<DefIndex>) -> Option<String> {
        if inside.contains(&ty) {
            return None;
        }
        let ctors = self.constructors(ty)?;
        if let Some((name, _)) = ctors
            .iter()
            .find(|(_, fields)| matches!(fields, CtorFields::Unit))
        {
            return Some(name.clone());
        }
        inside.push(ty);
        let found = ctors.iter().find_map(|(name, fields)| {
            let values = self
                .fields(fields)
                .iter()
                .map(|field| Some((field.key.clone(), self.placeholder(field.ty, inside)?)))
                .collect::<Option<Vec<_>>>()?;
            Some(construct(name, fields, &values))
        });
        inside.pop();
        found.filter(|text| text.len() <= MAX_PLACEHOLDER)
    }

    /// [`Self::placeholder_of`] for a field's type. `None` for one of another
    /// module, whose constructors may be hidden.
    fn placeholder(&mut self, ty: Ty, inside: &mut Vec<DefIndex>) -> Option<String> {
        if self.is_value(ty) {
            return Some(format!("{}::Null", self.json()));
        }
        if let Some(own) = self.own_type(ty) {
            return self.placeholder_of(own, inside);
        }
        let TyKind::Named { def, .. } = self.snapshot.globals().types.kind(ty) else {
            return None;
        };
        let text = match *def {
            builtin::INT => "0",
            builtin::FLOAT => "0.0",
            builtin::STRING => "\"\"",
            builtin::LIST => "[]",
            builtin::BOOL => {
                self.prelude.insert("False");
                "False"
            }
            builtin::OPTION => {
                self.prelude.insert("None");
                "None"
            }
            _ => return None,
        };
        Some(text.to_owned())
    }

    /// A free name for a binder in the functions of `owner`: `wanted`, else
    /// `wanted_value` and so on (D-1405), not one the generated functions or
    /// the imports take.
    fn fresh(&self, owner: Owner<'_>, wanted: &str, taken: &[String]) -> Option<String> {
        let at = self.declaration(owner.ty)?.text_range().end();
        let mut all = taken.to_vec();
        all.extend(self.reserved.iter().cloned());
        all.extend(
            self.planned
                .iter()
                .flat_map(|p| [p.encoder.clone(), p.decoder.clone()]),
        );
        scope::fresh(self.snapshot, self.home, at, wanted, &all)
    }

    /// The comment, the docs and the two functions of `planned` (D-1408).
    fn functions_text(&mut self, planned: &Planned) -> Option<String> {
        let own = self.home.interface()?;
        let item = own.item(planned.ty)?;
        let ItemSig::Type(def) = &item.sig else {
            return None;
        };
        let owner = Owner {
            ty: planned.ty,
            generics: &def.generics,
        };
        let vis = match item.vis {
            Vis::Pub => "pub ",
            Vis::Package => "",
            Vis::Priv => "priv ",
        };
        let names = &self.snapshot.globals().names;
        let name = names.get(item.name).to_owned();
        let params: Vec<String> = def
            .generics
            .params
            .iter()
            .map(|param| names.get(param.name).to_owned())
            .collect();
        let record = self
            .declaration(planned.ty)?
            .children()
            .any(|child| child.kind() == K::RECORD_FIELD_LIST);
        let ctors = self.constructors(planned.ty)?;
        let ty = if params.is_empty() {
            name.clone()
        } else {
            format!("{name}<{}>", params.join(", "))
        };
        let encoder = self.encoder_text(planned, owner, vis, &params, &ty, &ctors, record)?;
        let decoder = self.decoder_text(planned, owner, vis, &params, &ty, &ctors, record)?;
        let second = if planned.encoder == "to_json" {
            String::new()
        } else {
            format!(
                "// They do not make `{name}` satisfy `json::ToJson`, which takes a function\n\
                 // named `to_json`: a module can have that for only one type.\n"
            )
        };
        Some(format!(
            "\n\n// Generated by the \"{GENERATE}\" code action from the\n\
             // declaration of `{name}`. It is ordinary code, edited by hand. To\n\
             // start over, delete the functions and run the action again.\n\
             {second}\n{encoder}\n\n{decoder}"
        ))
    }

    /// The encoding function.
    #[expect(
        clippy::too_many_arguments,
        reason = "the parts of one declaration, read once by its caller"
    )]
    fn encoder_text(
        &mut self,
        planned: &Planned,
        owner: Owner<'_>,
        vis: &str,
        params: &[String],
        ty: &str,
        ctors: &[(String, &CtorFields)],
        record: bool,
    ) -> Option<String> {
        let json = self.json().to_owned();
        let own = self.item_name(DefId::new(self.home.id(), planned.ty))?;
        let param = self.fresh(owner, &to_snake_case(&own), &[])?;
        let taken = vec![param.clone()];
        let body = if let (true, [(_, fields)]) = (record, ctors) {
            let mut lines = Vec::new();
            let members = self.members(owner, fields, &taken, &mut lines, |field, _| {
                format!("{param}.{}", field.key)
            })?;
            lines.push(format!("{json}::object([{}])", members.join(", ")));
            lines.join("\n")
        } else {
            let mut arms: Vec<String> = Vec::new();
            for (name, fields) in ctors {
                arms.push(self.encoder_arm(owner, name, fields, &taken)?);
            }
            format!("case {param} {{\n{}\n}}", arms.join("\n"))
        };
        let what = if record {
            "as a JSON object"
        } else if ctors.iter().all(|(_, f)| matches!(f, CtorFields::Unit)) {
            "as a JSON string"
        } else {
            "as JSON"
        };
        let bounds = if params.is_empty() {
            String::new()
        } else {
            let bounded: Vec<String> = params
                .iter()
                .map(|param| format!("{param}: {json}::ToJson"))
                .collect();
            format!("<{}>", bounded.join(", "))
        };
        let used = if writes_word(&body, &param) { "" } else { "_" };
        Some(format!(
            "/// Encodes `{used}{param}` {what}.\n\
             {vis}fn {}{bounds}({used}{param}: {ty}) -> {json}::Json {{\n{body}\n}}",
            planned.encoder
        ))
    }

    /// The arm that encodes the variant `name`.
    fn encoder_arm(
        &mut self,
        owner: Owner<'_>,
        name: &str,
        fields: &CtorFields,
        taken: &[String],
    ) -> Option<String> {
        let json = self.json().to_owned();
        let tag = to_snake_case(name);
        if matches!(fields, CtorFields::Unit) {
            return Some(format!("{name} => {json}::string(\"{tag}\")"));
        }
        let mut taken = taken.to_vec();
        let mut binders = Vec::new();
        for field in self.fields(fields) {
            let binder = self.fresh(owner, &field.wanted, &taken)?;
            taken.push(binder.clone());
            binders.push((field.key, binder));
        }
        let mut lines = Vec::new();
        let mut members = vec![format!("(\"type\", {json}::string(\"{tag}\"))")];
        members.extend(self.members(owner, fields, &taken, &mut lines, |_, at| {
            binders.get(at).map_or_default(|(_, binder)| binder.clone())
        })?);
        lines.push(format!("{json}::object([{}])", members.join(", ")));
        // A binder of a `todo` field has no use.
        let body = lines.join("\n");
        let patterns: Vec<(String, String)> = binders
            .into_iter()
            .map(|(key, binder)| {
                let used = members.iter().any(|member| writes_word(member, &binder))
                    && !lines
                        .iter()
                        .any(|line| line.contains(&format!("\nlet {binder}:")));
                (key, if used { binder } else { "_".to_owned() })
            })
            .collect();
        let pattern = construct(name, fields, &patterns);
        Some(if lines.len() == 1 {
            format!("{pattern} => {body}")
        } else {
            format!("{pattern} => {{\n{body}\n}}")
        })
    }

    /// The members of an object, `("key", value)` for each field, whose value
    /// `read` writes. A field with no value is a `todo` bound in `lines` with
    /// the reason (D-1407).
    fn members(
        &mut self,
        owner: Owner<'_>,
        fields: &CtorFields,
        taken: &[String],
        lines: &mut Vec<String>,
        read: impl Fn(&Field, usize) -> String,
    ) -> Option<Vec<String>> {
        let json = self.json().to_owned();
        let mut taken = taken.to_vec();
        let mut out = Vec::new();
        for (at, field) in self.fields(fields).into_iter().enumerate() {
            let value = read(&field, at);
            let text = match self.encode(field.ty, &value, owner, &taken) {
                Ok(text) => text,
                Err(reason) => {
                    // An arm's pattern leaves the binder out, so the `let` may
                    // take its name.
                    let name = if taken.contains(&value) {
                        value
                    } else {
                        self.fresh(owner, &field.wanted, &taken)?
                    };
                    taken.push(name.clone());
                    lines.push(format!(
                        "// The field `{}` is `todo`: {reason}.\nlet {name}: {json}::Json = todo",
                        field.key
                    ));
                    name
                }
            };
            out.push(format!("(\"{}\", {text})", field.key));
        }
        Some(out)
    }

    /// The decoder function.
    #[expect(
        clippy::too_many_arguments,
        reason = "the parts of one declaration, read once by its caller"
    )]
    fn decoder_text(
        &mut self,
        planned: &Planned,
        owner: Owner<'_>,
        vis: &str,
        params: &[String],
        ty: &str,
        ctors: &[(String, &CtorFields)],
        record: bool,
    ) -> Option<String> {
        let decode = self.decode_module().to_owned();
        let mut taken: Vec<String> = Vec::new();
        for param in params {
            let name = self.fresh(owner, &format!("{}_decoder", to_snake_case(param)), &taken)?;
            taken.push(name);
        }
        let names = taken.clone();
        let body = if let (true, [(name, fields)]) = (record, ctors) {
            self.variant_decoder(owner, name, fields, &names, &taken)?
        } else {
            self.variants_decoder(owner, ctors, &names, &taken)?
        };
        let generics = if params.is_empty() {
            String::new()
        } else {
            format!("<{}>", params.join(", "))
        };
        let list: Vec<String> = params
            .iter()
            .zip(&names)
            .map(|(param, name)| {
                let used = if writes_word(&body, name) { "" } else { "_" };
                format!("{used}{name}: {decode}::Decoder<{param}>")
            })
            .collect();
        Some(format!(
            "/// Decodes the JSON that `{}` writes.\n\
             {vis}fn {}{generics}({}) -> {decode}::Decoder<{ty}> {{\n{body}\n}}",
            planned.encoder,
            planned.decoder,
            list.join(", ")
        ))
    }

    /// The decoder of the variant `name`: an object decoder of its fields
    /// (D-2878), after the `let`s that their decoders need.
    fn variant_decoder(
        &mut self,
        owner: Owner<'_>,
        name: &str,
        fields: &CtorFields,
        params: &[String],
        taken: &[String],
    ) -> Option<String> {
        let decode = self.decode_module().to_owned();
        let mut body = Body {
            params,
            taken: taken.to_vec(),
            bound: Vec::new(),
        };
        let mut values = Vec::new();
        let mut lines = Vec::new();
        // The arguments, each with the comment above it.
        let mut parts = Vec::new();
        for field in self.fields(fields) {
            let binder = self.fresh(owner, &field.wanted, &body.taken)?;
            body.taken.push(binder.clone());
            let key = &field.key;
            let decoder = self
                .decode(field.ty, owner, &field.wanted, &mut body)
                .and_then(|made| {
                    self.shallow(made, MAX_FIELD_DEPTH, owner, &field.wanted, &mut body)
                });
            parts.push(match decoder {
                Ok(decoder) => {
                    lines.append(&mut body.bound);
                    let decoder = decoder.text;
                    if self.is_head(field.ty, builtin::LIST) {
                        format!("{decode}::optional_field(\"{key}\", [], {decoder}),\n")
                    } else if self.is_option(field.ty) {
                        self.prelude.insert("None");
                        format!("{decode}::optional_field(\"{key}\", None, {decoder}),\n")
                    } else {
                        format!("{decode}::field(\"{key}\", {decoder}),\n")
                    }
                }
                Err(reason) => {
                    // Parts bound for the field's own decoder go with it.
                    body.bound.clear();
                    format!(
                        "// The field `{key}` is `todo`: {reason}.\n\
                         {decode}::field(\"{key}\", todo),\n"
                    )
                }
            });
            values.push((field.key, binder));
        }
        let built = construct(name, fields, &values);
        let binders: Vec<String> = values.into_iter().map(|(_, binder)| binder).collect();
        let call = match (parts.len(), fields) {
            (0, _) => format!("{decode}::success({built})"),
            // A constructor with positional fields is the function itself.
            (count @ 1..=MAX_FIELDS, CtorFields::Positional(_)) => {
                format!("{decode}::object{count}(\n{name},\n{})", parts.concat())
            }
            (count @ 1..=MAX_FIELDS, CtorFields::Unit | CtorFields::Named(_)) => format!(
                "{decode}::object{count}(\nfn({}) {{ {built} }},\n{})",
                binders.join(", "),
                parts.concat()
            ),
            _ => self.joined(owner, &binders, &parts, &built, &mut body, &mut lines)?,
        };
        lines.push(call);
        Some(lines.join("\n"))
    }

    /// The decoder of more than [`MAX_FIELDS`] fields (D-2877): an object
    /// decoder of each group, bound in `lines`, whose tuples `decode::map2`
    /// joins two at a time.
    fn joined(
        &self,
        owner: Owner<'_>,
        binders: &[String],
        parts: &[String],
        built: &str,
        body: &mut Body<'_>,
        lines: &mut Vec<String>,
    ) -> Option<String> {
        let decode = self.decode_module().to_owned();
        let mut groups = Vec::new();
        for (at, (binders, parts)) in
            (1_usize..).zip(binders.chunks(MAX_FIELDS).zip(parts.chunks(MAX_FIELDS)))
        {
            let name = self.fresh(owner, &format!("part_{at}"), &body.taken)?;
            body.taken.push(name.clone());
            // One value is itself: there is no tuple of one.
            let values = match binders {
                [only] => only.clone(),
                _ => format!("({})", binders.join(", ")),
            };
            lines.push(format!(
                "let {name} = {decode}::object{}(\nfn({}) {{ {values} }},\n{})",
                parts.len(),
                binders.join(", "),
                parts.concat()
            ));
            groups.push((name, values));
        }
        let (last, rest) = groups.split_last()?;
        let (first, middle) = rest.split_first()?;
        let mut done = first.clone();
        for (name, values) in middle {
            let joined = self.fresh(owner, "joined", &body.taken)?;
            body.taken.push(joined.clone());
            let left = self.fresh(owner, "left", &body.taken)?;
            let right = self.fresh(owner, "right", &body.taken)?;
            lines.push(format!(
                "let {joined} = {decode}::map2({}, {name}, fn({left}, {right}) {{ ({left}, {right}) }})",
                done.0
            ));
            done = (joined, format!("({}, {values})", done.1));
        }
        Some(format!(
            "{decode}::map2({}, {}, fn({}, {}) {{ {built} }})",
            done.0, last.0, done.1, last.1
        ))
    }

    /// The body of a decoder that picks the variant (D-224, D-2396): by a
    /// string for variants with no fields, by `"type"` for the others, and by
    /// the kind of value where the type has both.
    fn variants_decoder(
        &mut self,
        owner: Owner<'_>,
        ctors: &[(String, &CtorFields)],
        params: &[String],
        taken: &[String],
    ) -> Option<String> {
        let json = self.json().to_owned();
        let decode = self.decode_module().to_owned();
        let mut taken = taken.to_vec();
        let (units, tagged): (Vec<_>, Vec<_>) = ctors
            .iter()
            .partition(|(_, fields)| matches!(fields, CtorFields::Unit));
        if tagged.is_empty() {
            let failure = self.failure(owner, ctors, params, &taken)?;
            let name = self.fresh(owner, "name", &taken)?;
            let mut arms: Vec<String> = Vec::new();
            for (variant, _) in &units {
                let tag = to_snake_case(variant);
                arms.push(format!("\"{tag}\" => {decode}::success({variant})\n"));
            }
            return Some(format!(
                "use {name} <- {decode}::then({decode}::string())\n\
                 case {name} {{\n{}_ => {failure}\n}}",
                arms.concat()
            ));
        }
        let json_value = if units.is_empty() {
            None
        } else {
            let name = self.fresh(owner, "document", &taken)?;
            taken.push(name.clone());
            Some(name)
        };
        let kind = self.fresh(owner, "kind", &taken)?;
        taken.push(kind.clone());
        let failure = self.failure(owner, ctors, params, &taken)?;
        let mut arms: Vec<String> = Vec::new();
        for (variant, fields) in &tagged {
            let tag = to_snake_case(variant);
            let body = self.variant_decoder(owner, variant, fields, params, &taken)?;
            // One expression needs no block.
            arms.push(if body.starts_with(&format!("{decode}::")) {
                format!("\"{tag}\" => {body}\n")
            } else {
                format!("\"{tag}\" => {{\n{body}\n}}\n")
            });
        }
        let by_tag = format!(
            "use {kind} <- {decode}::then({decode}::at([\"type\"], {decode}::string()))\n\
             case {kind} {{\n{}_ => {failure}\n}}",
            arms.concat()
        );
        let Some(value) = json_value else {
            return Some(by_tag);
        };
        let mut strings: Vec<String> = Vec::new();
        for (variant, _) in &units {
            let tag = to_snake_case(variant);
            strings.push(format!(
                "{json}::String(\"{tag}\") => {decode}::success({variant})\n"
            ));
        }
        Some(format!(
            "use {value} <- {decode}::then({json}::value())\n\
             case {value} {{\n{}{json}::String(_) => {failure}\n_ => {{\n{by_tag}\n}}\n}}",
            strings.concat()
        ))
    }

    /// The decoder of a name that is no variant's (D-1408): a failure with a
    /// placeholder, or where none can be written, the decoder of the first
    /// variant that ends, run after a failure, whose error is the one kept
    /// (D-405).
    fn failure(
        &mut self,
        owner: Owner<'_>,
        ctors: &[(String, &CtorFields)],
        params: &[String],
        taken: &[String],
    ) -> Option<String> {
        let decode = self.decode_module().to_owned();
        let name = self.item_name(DefId::new(self.home.id(), owner.ty))?;
        if let Some(placeholder) = self.placeholder_of(owner.ty, &mut Vec::new()) {
            return Some(format!("{decode}::failure({placeholder}, \"{name}\")"));
        }
        let (variant, fields) = ctors
            .iter()
            .find(|(_, fields)| self.finite_fields(fields, &mut vec![owner.ty]))?;
        let body = self.variant_decoder(owner, variant, fields, params, taken)?;
        Some(format!(
            "{{\nuse _ <- {decode}::then({decode}::failure(\"\", \"{name}\"))\n{body}\n}}"
        ))
    }
}

/// What the statements of one decoder body share.
struct Body<'a> {
    /// The names of the owner's decoder parameters, one per type parameter.
    params: &'a [String],
    /// The names bound so far.
    taken: Vec<String>,
    /// The `let`s that the next field's decoder needs before it.
    bound: Vec<String>,
}

/// The name of the encoder and of the decoder of a scalar, one in
/// `std::json` and the other in `std::json::decode`.
fn scalar(def: DefId) -> Option<&'static str> {
    match def {
        builtin::INT => Some("int"),
        builtin::FLOAT => Some("float"),
        builtin::STRING => Some("string"),
        builtin::BOOL => Some("bool"),
        _ => None,
    }
}

/// The constructor `name` over `values`, each a field's key and its text, as
/// an expression or a pattern.
fn construct(name: &str, fields: &CtorFields, values: &[(String, String)]) -> String {
    match fields {
        CtorFields::Unit => name.to_owned(),
        CtorFields::Positional(_) => {
            let texts: Vec<&str> = values.iter().map(|(_, text)| text.as_str()).collect();
            format!("{name}({})", texts.join(", "))
        }
        CtorFields::Named(_) => {
            let texts: Vec<String> = values
                .iter()
                .map(|(key, text)| {
                    if key == text {
                        key.clone()
                    } else {
                        format!("{key}: {text}")
                    }
                })
                .collect();
            format!("{name} {{ {} }}", texts.join(", "))
        }
    }
}

#[cfg(test)]
#[path = "json_code_tests.rs"]
mod tests;
