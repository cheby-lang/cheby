//! What the HTML pages of `cheby doc` show of a package (§13.10): its `pub`
//! items, module by module, with their signatures, doc comments, the
//! documented parts of types and interfaces, and the interfaces each type
//! satisfies, as plain data.
//!
//! A program's pages show its `pub` items only, as a library's do, since the
//! pages are written to be published (D-2440). Signatures are
//! [`item_signature`]'s, as `cheby doc <path>` and hover show them.

use std::path::Path;
use std::sync::Arc;

use cheby_diag::SourceMap;
use cheby_iface::{
    DefId, DefKind, DepView, DisplayCx, Globals, IfaceItem, ItemSig, ModuleId, SigOpts, Vis,
    item_signature,
};
use cheby_package::{Manifest, Targets};
use cheby_syntax::ast::{
    AstNode as _, AstToken as _, DocComment, Item, RecordField, SourceFile, TypeBody,
    VariantFields, doc_text, module_doc_text,
};
use cheby_types::satisfaction::{Verdict, interfaces_of};

use super::{ModuleView, Overlay, PackageKind, Session, SessionConfig, Snapshot};
use crate::Error;

/// A package as its pages show it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocPackage {
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    /// `[doc] output` of its manifest.
    pub output: Option<String>,
    /// The root module, then each module with a `pub` item, sorted by path.
    pub modules: Vec<DocModule>,
}

/// A module of a [`DocPackage`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocModule {
    /// Its path, such as `my_app::util`.
    pub path: String,
    /// Its `//!` comment, as Markdown.
    pub doc: Option<String>,
    /// Its `pub` items, in source order.
    pub items: Vec<DocItem>,
}

/// A `pub` item of a [`DocModule`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocItem {
    pub name: String,
    pub kind: DefKind,
    /// Its declaration without a body.
    pub signature: String,
    /// Its doc comment, as Markdown.
    pub doc: Option<String>,
    /// The message of its `@deprecated`.
    pub deprecated: Option<String>,
    /// The targets it exists on.
    pub targets: Targets,
    /// The variants and fields of an `exposed` type and the functions of an
    /// interface that have a doc comment, in source order.
    pub parts: Vec<DocPart>,
    /// The interfaces a type satisfies, sorted.
    pub satisfies: Vec<DocInterface>,
}

/// A documented variant, field or interface function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocPart {
    /// Its name inside the item, such as `Circle` or `Circle.radius`.
    pub name: String,
    pub doc: String,
}

/// An interface that a type satisfies.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DocInterface {
    /// Its name as the type's module writes it, such as `ops::Add`.
    pub name: String,
    /// The conditions on the type's parameters, such as `T: Show`.
    pub when: Vec<String>,
}

/// The pages' contents for the package at `root`, which must check without
/// an error: the caller runs the check first and reports what it finds.
///
/// # Errors
///
/// An [`Error`] when the package cannot be read or its run fails.
pub fn doc_package(root: &Path) -> Result<DocPackage, Error> {
    let mut session = Session::new(SessionConfig {
        root: root.to_path_buf(),
        kind: PackageKind::Package,
        target: None,
        globals: Arc::new(Globals::new()),
    });
    let live = session.analyze_live(&Overlay::default())?;
    let Some(snapshot) = live.snapshot else {
        return Err(Error::new(live.failed.unwrap_or_else(|| {
            "the package's `cheby.toml` cannot be used".to_owned()
        })));
    };
    let mut sources = SourceMap::new();
    let manifest = Manifest::load(root, &mut sources, &mut Vec::new())?
        .ok_or_else(|| Error::new("the package's `cheby.toml` cannot be used".to_owned()))?;
    let deps = DepView::new(snapshot.interfaces(), snapshot.all_ids());
    let interfaces = public_interfaces(&snapshot);
    let mut modules: Vec<DocModule> = snapshot
        .local_modules()
        .filter_map(|module| read_module(&snapshot, &deps, &interfaces, module))
        .filter(|module| module.path == manifest.name || !module.items.is_empty())
        .collect();
    modules.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(DocPackage {
        name: manifest.name,
        version: manifest.version.to_string(),
        description: manifest.description,
        output: manifest.doc_output,
        modules,
    })
}

/// The `pub` interfaces of every loaded module, the builtin ones included.
fn public_interfaces(snapshot: &Snapshot) -> Vec<DefId> {
    let mut out = Vec::new();
    for &module in snapshot.all_ids() {
        let Some(iface) = snapshot.interfaces().get(module) else {
            continue;
        };
        for (at, item) in iface.items.iter_enumerated() {
            if item.kind == DefKind::Interface
                && item.vis == Vis::Pub
                && iface.is_current(at)
                && !iface.is_hidden(at)
            {
                out.push(DefId::new(module, at));
            }
        }
    }
    out
}

fn read_module(
    snapshot: &Snapshot,
    deps: &DepView<'_>,
    interfaces: &[DefId],
    module: ModuleView<'_>,
) -> Option<DocModule> {
    let iface = module.interface()?;
    let file = SourceFile::cast(module.tree()?.root())?;
    let cx = DisplayCx {
        globals: snapshot.globals(),
        modules: snapshot.table(),
        own: Some(iface),
        deps,
        generics: None,
        imports: None,
    };
    let mut items = Vec::new();
    for (at, item) in iface.items.iter_enumerated() {
        if iface.is_hidden(at)
            || !iface.is_current(at)
            || item.vis != Vis::Pub
            || item.parent.is_some()
            || item.kind == DefKind::Test
        {
            continue;
        }
        let name = snapshot.globals().names.get(item.name);
        let exposed = matches!(&item.sig, ItemSig::Type(ty) if ty.exposed);
        let opts = SigOpts {
            structure: exposed,
            max_variants: usize::MAX,
        };
        let decl = file.items().find(|decl| {
            same_kind(*decl, item.kind) && decl.name().is_some_and(|own| own.text() == name)
        });
        items.push(DocItem {
            name: name.to_owned(),
            kind: item.kind,
            signature: item_signature(DefId::new(module.id(), at), item, &cx, opts),
            doc: decl.and_then(|decl| text_of(decl.doc_comments())),
            deprecated: item.deprecated.as_deref().map(str::to_owned),
            targets: item.targets,
            parts: decl.map_or_default(|decl| parts(decl, exposed)),
            satisfies: if item.kind == DefKind::Type {
                satisfied(
                    snapshot,
                    module,
                    DefId::new(module.id(), at),
                    item,
                    interfaces,
                )
            } else {
                Vec::new()
            },
        });
    }
    let doc = module_doc_text(file.module_docs());
    Some(DocModule {
        path: module.path()?.to_string(),
        doc: (!doc.trim().is_empty()).then_some(doc),
        items,
    })
}

/// Whether `decl` declares an item of `kind`.
const fn same_kind(decl: Item<'_>, kind: DefKind) -> bool {
    match decl {
        Item::Fn(_) => matches!(kind, DefKind::Fn),
        Item::Type(_) => matches!(kind, DefKind::Type),
        Item::Alias(_) => matches!(kind, DefKind::Alias),
        Item::Const(_) => matches!(kind, DefKind::Const),
        Item::Interface(_) => matches!(kind, DefKind::Interface),
        Item::Test(_) => false,
    }
}

/// The Markdown of doc comment lines, if it has any text.
fn text_of<'t>(docs: impl Iterator<Item = DocComment<'t>>) -> Option<String> {
    Some(doc_text(docs)).filter(|text| !text.trim().is_empty())
}

/// The documented variants and fields of an `exposed` type, or functions of
/// an interface.
fn parts(decl: Item<'_>, exposed: bool) -> Vec<DocPart> {
    let mut out = Vec::new();
    let mut push = |name: String, doc: Option<String>| {
        if let Some(doc) = doc {
            out.push(DocPart { name, doc });
        }
    };
    let field = |prefix: &str, field: RecordField<'_>| {
        let name = field.name().map_or("", |name| name.text());
        (format!("{prefix}{name}"), text_of(field.doc_comments()))
    };
    match decl {
        Item::Type(ty) if exposed => match ty.body() {
            None => {}
            Some(TypeBody::Record(fields)) => {
                for one in fields.fields() {
                    let (name, doc) = field("", one);
                    push(name, doc);
                }
            }
            Some(TypeBody::Variants(variants)) => {
                for variant in variants.variants() {
                    let name = variant.name().map_or("", |name| name.text());
                    push(name.to_owned(), text_of(variant.doc_comments()));
                    if let Some(VariantFields::Record(fields)) = variant.fields() {
                        for one in fields.fields() {
                            let (name, doc) = field(&format!("{name}."), one);
                            push(name, doc);
                        }
                    }
                }
            }
        },
        Item::Interface(interface) => {
            for function in interface.fns() {
                let name = function.name().map_or("", |name| name.text());
                push(name.to_owned(), text_of(function.doc_comments()));
            }
        }
        Item::Type(_) | Item::Fn(_) | Item::Alias(_) | Item::Const(_) | Item::Test(_) => {}
    }
    out
}

/// The interfaces among `interfaces` that the type `def` of `module` satisfies.
fn satisfied(
    snapshot: &Snapshot,
    module: ModuleView<'_>,
    def: DefId,
    item: &IfaceItem,
    interfaces: &[DefId],
) -> Vec<DocInterface> {
    let (Some(input), ItemSig::Type(ty)) = (snapshot.query_input(module.id(), module), &item.sig)
    else {
        return Vec::new();
    };
    let names = &snapshot.globals().names;
    let types = &snapshot.globals().types;
    let generics = &ty.generics;
    let args: Box<[_]> = generics
        .params
        .iter_enumerated()
        .map(|(param, _)| types.param(param))
        .collect();
    let self_ty = types.named(def, args);
    let shown = |iface: DefId| -> Option<String> {
        let name = names.get(
            snapshot
                .interfaces()
                .get(iface.module)?
                .item(iface.index)?
                .name,
        );
        if iface.module == ModuleId::BUILTIN || iface.module == module.id() {
            return Some(name.to_owned());
        }
        let path = &snapshot.table().get(iface.module)?.path;
        let last = path.segments().last()?;
        Some(format!("{last}::{name}"))
    };
    let mut out: Vec<DocInterface> = interfaces
        .iter()
        // One interface that the solver cannot read must not hide the others.
        .filter_map(|&iface| interfaces_of(&input, generics, self_ty, &[iface]).ok())
        .flatten()
        .filter_map(|(iface, verdict)| {
            let Verdict::Yes { when, .. } = verdict else {
                return None;
            };
            let when = when
                .iter()
                .filter_map(|&(param, bound)| {
                    let param = names.get(generics.params.get(param)?.name);
                    Some(format!("{param}: {}", shown(bound)?))
                })
                .collect();
            Some(DocInterface {
                name: shown(iface)?,
                when,
            })
        })
        .collect();
    out.sort();
    out.dedup();
    out
}
