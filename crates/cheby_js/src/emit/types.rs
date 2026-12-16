//! Declared types (js-backend.md §3): one class per type, one shared object
//! per constructor without fields, the layout that equality, hashing and debug
//! text read, and the external types of a package.
//!
//! A type of which a constructor has more than [`SHARED_FIELDS`] fields has a
//! class per constructor instead, since an object of one class holds the
//! fields of the widest.

use cheby_iface::{DefId, Ice, ItemSig, builtin};
use cheby_mir::{LayoutDesc, LayoutRef, Repr};

use crate::ast::Expr;
use crate::emit::Unit;
use crate::names;
use crate::print::Text;
use crate::record::{Item, ItemKind, Ret, Symbol};

/// The most fields of a constructor that shares the class of its type.
const SHARED_FIELDS: usize = 6;

/// The items of the types that the unit declares.
pub(super) fn emit(cx: &mut Unit<'_>, out: &mut Vec<Item>) -> Result<(), Ice> {
    let mut layouts = cx.mir.layouts.iter().collect::<Vec<_>>();
    // Constructors follow their type, but an index order is not a promise of
    // that: the types come in the order of their first constructors.
    while let Some(first) = layouts.first() {
        let ty = first.type_def;
        let (ctors, rest): (Vec<&LayoutDesc>, Vec<&LayoutDesc>) =
            layouts.into_iter().partition(|l| l.type_def == ty);
        layouts = rest;
        declared(cx, ctors, out)?;
    }
    for ext in &cx.mir.externals {
        let mut text = Text::default();
        text.push("(v) => new ");
        text.sym(cx.rt("$Ext")?);
        text.push(&format!("(v, {}, ", crate::print::quoted(&ext.name)));
        match &ext.js_drop {
            Some((file, name)) => {
                let drop = cx.symbols.id(Symbol::Foreign {
                    module: cx.mir.path.clone(),
                    file: file.clone(),
                    name: name.clone(),
                })?;
                text.sym(drop);
            }
            None => text.push("null"),
        }
        text.push(")");
        out.push(Item {
            name: names::item(&cx.mir.path, &ext.name).into(),
            home: None,
            kind: ItemKind::Value,
            params: Vec::new(),
            ret: Ret::Uniform,
            entry: None,
            makes_handles: false,
            body: text.finish(),
            counted: None,
        });
    }
    Ok(())
}

/// The items of one type.
fn declared(
    cx: &mut Unit<'_>,
    mut ctors: Vec<&LayoutDesc>,
    out: &mut Vec<Item>,
) -> Result<(), Ice> {
    ctors.sort_by_key(|l| l.tag);
    let Some(first) = ctors.first() else {
        return Ok(());
    };
    let shape = Shape::of(&ctors);
    let class = class_name(cx, first)?;
    let mut text = Text::default();
    if shape == Shape::PerCtor {
        text.push(&format!("const {class} = "));
    } else {
        let fields = ctors.iter().map(|l| l.fields.len()).max().unwrap_or(0);
        text.push(&class_text(&class, shape == Shape::Shared, fields));
        text.sym(cx.rt("$type")?);
        text.push(&format!("({class}, "));
    }
    text.sym(cx.rt("$layout")?);
    let module = &cx.defs.name(first.type_def)?.module;
    text.push(&format!(
        "({}, {}, [",
        crate::print::quoted(module),
        crate::print::quoted(&first.type_name)
    ));
    for (n, l) in ctors.iter().enumerate() {
        if n > 0 {
            text.push(", ");
        }
        text.push(&ctor_layout(l));
    }
    text.push("]");
    if let Some(hooks) = first.hooks {
        for (n, def) in hooks.into_iter().enumerate() {
            text.push(if n == 0 { ", [" } else { ", " });
            let hook = cx.item_of(def)?;
            text.fn_value(hook);
        }
        text.push("]");
    }
    if shape == Shape::PerCtor {
        text.push(");");
    } else {
        text.push("));");
        if shape == Shape::Single {
            text.push(&format!("\n{class}.prototype.t = 0;"));
        }
    }
    out.push(Item {
        name: class.clone().into(),
        home: None,
        kind: ItemKind::Code,
        params: Vec::new(),
        ret: Ret::Uniform,
        entry: None,
        makes_handles: false,
        body: text.finish(),
        counted: None,
    });
    for l in ctors {
        let name = ctor_item(cx, l)?;
        let mut text = Text::default();
        let kind = if shape == Shape::PerCtor {
            let own = format!("{name}$c");
            let layout = cx.item(&class)?;
            let (class, after) = if l.fields.is_empty() {
                (&own, format!("\nconst {name} = new {own}();"))
            } else {
                (&name, String::new())
            };
            text.push(&class_text(class, false, l.fields.len()));
            text.sym(cx.rt("$type")?);
            text.push(&format!("({class}, "));
            text.sym(layout);
            text.push(&format!(");\n{class}.prototype.t = {};{after}", l.tag));
            ItemKind::Code
        } else if l.fields.is_empty() {
            text.push("new ");
            text.sym(cx.item(&class)?);
            text.push(&match shape {
                Shape::Single => "()".to_owned(),
                Shape::Shared | Shape::PerCtor => format!("({})", l.tag),
            });
            ItemKind::Value
        } else {
            continue;
        };
        out.push(Item {
            name: name.into(),
            home: None,
            kind,
            params: Vec::new(),
            ret: Ret::Uniform,
            entry: None,
            makes_handles: false,
            body: text.finish(),
            counted: None,
        });
    }
    Ok(())
}

/// How the constructors of a type share classes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shape {
    /// One constructor, whose class has the tag on its prototype.
    Single,
    /// One class, whose objects hold their tag.
    Shared,
    /// A class per constructor, with the tag on its prototype.
    PerCtor,
}

impl Shape {
    /// The shape of a type with these constructors.
    fn of(ctors: &[&LayoutDesc]) -> Self {
        if let [_] = ctors {
            Self::Single
        } else if ctors.iter().any(|l| l.fields.len() > SHARED_FIELDS) {
            Self::PerCtor
        } else {
            Self::Shared
        }
    }
}

/// The definition of a class with `fields` fields, and with the tag when it
/// is `tagged`.
fn class_text(name: &str, tagged: bool, fields: usize) -> String {
    let mut params: Vec<String> = (0..fields).map(|n| format!("f{n}")).collect();
    if tagged {
        params.insert(0, "t".to_owned());
    }
    if params.is_empty() {
        return format!("class {name} {{}}\n");
    }
    let sets: Vec<String> = params
        .iter()
        .map(|p| format!("    this.{p} = {p};\n"))
        .collect();
    format!(
        "class {name} {{\n  constructor({}) {{\n{}  }}\n}}\n",
        params.join(", "),
        sets.concat()
    )
}

/// A constructor in a layout: its name, the names of its fields and their
/// kinds.
fn ctor_layout(l: &LayoutDesc) -> String {
    let names = if l.record {
        let names: Vec<String> = l
            .fields
            .iter()
            .map(|f| crate::print::quoted(f.name.as_deref().unwrap_or("")))
            .collect();
        format!("[{}]", names.join(", "))
    } else {
        "null".to_owned()
    };
    let kinds: String = l.fields.iter().map(|f| kind_of(f.repr)).collect();
    format!(
        "{{ n: {}, f: {names}, s: {} }}",
        crate::print::quoted(&l.ctor_name),
        crate::print::quoted(&kinds)
    )
}

/// The letter of a field's representation (`$layout` in `rt.mjs`).
const fn kind_of(repr: Repr) -> char {
    match repr {
        Repr::Value => 'v',
        Repr::Int | Repr::I8 | Repr::I16 | Repr::I32 | Repr::U8 | Repr::U16 | Repr::U32 => 'i',
        Repr::I64 | Repr::U64 => 'l',
        Repr::Bool => 'b',
        Repr::Float => 'f',
        Repr::F32 => 's',
    }
}

/// The name of the class, or for a type with a class per constructor the
/// layout, of the type that `l` builds.
fn class_name(cx: &Unit<'_>, l: &LayoutDesc) -> Result<String, Ice> {
    Ok(names::item(&cx.defs.name(l.type_def)?.module, &l.type_name))
}

/// The name of the constructor of `l`: its shared object or its own class.
fn ctor_item(cx: &Unit<'_>, l: &LayoutDesc) -> Result<String, Ice> {
    Ok(format!("{}${}", class_name(cx, l)?, l.ctor_name))
}

/// The layout of the constructor `def`.
fn layout_of<'a>(cx: &Unit<'a>, def: DefId) -> Result<&'a LayoutDesc, Ice> {
    cx.mir
        .layout(LayoutRef::Ctor(def))
        .ok_or_else(|| Ice::new(format!("the unit has no layout for {def:?}")))
}

/// The name of the shared object of the constructor `def`.
pub(super) fn ctor_name(cx: &Unit<'_>, def: DefId) -> Result<String, Ice> {
    ctor_item(cx, layout_of(cx, def)?)
}

/// A new object of the constructor `def`.
pub(super) fn new_object(
    cx: &mut Unit<'_>,
    def: DefId,
    mut fields: Vec<Expr>,
) -> Result<Expr, Ice> {
    let (class, tag) = match def {
        builtin::SOME => (cx.rt("$Option")?, Some(0)),
        builtin::OK => (cx.rt("$Result")?, Some(0)),
        builtin::ERR => (cx.rt("$Result")?, Some(1)),
        _ => {
            let l = layout_of(cx, def)?;
            let shape = shape_of(cx, l)?;
            let name = match shape {
                Shape::Single | Shape::Shared => class_name(cx, l)?,
                Shape::PerCtor => ctor_item(cx, l)?,
            };
            (cx.item(&name)?, (shape == Shape::Shared).then_some(l.tag))
        }
    };
    if let Some(tag) = tag {
        fields.insert(0, Expr::int(i64::from(tag)));
    }
    Ok(Expr::New(class, fields))
}

/// The shape of the type that `l` builds, from its interface, since a unit
/// lists only the layouts that it uses of another module's type.
fn shape_of(cx: &Unit<'_>, l: &LayoutDesc) -> Result<Shape, Ice> {
    let layouts = cheby_mir::type_layouts(l.type_def, cx.defs)?;
    Ok(Shape::of(&layouts.iter().collect::<Vec<_>>()))
}

/// What builds an object of the constructor `ctor`, for a value that no unit
/// builds: the class, or the shared object when it has no fields, and the tag
/// when objects hold it.
pub(crate) fn object_class(
    ctor: DefId,
    defs: &cheby_mir::Defs<'_>,
) -> Result<(String, Option<u32>), Ice> {
    let ItemSig::Ctor(sig) = &defs.item(ctor)?.sig else {
        return Err(Ice::new(format!("{ctor:?} is no constructor")));
    };
    let ty = DefId::new(ctor.module, sig.ty);
    let layouts = cheby_mir::type_layouts(ty, defs)?;
    let l = layouts
        .iter()
        .find(|l| l.layout == LayoutRef::Ctor(ctor))
        .ok_or_else(|| Ice::new(format!("{ctor:?} is no constructor of {ty:?}")))?;
    let class = names::item(&defs.name(ty)?.module, &l.type_name);
    let shape = Shape::of(&layouts.iter().collect::<Vec<_>>());
    if l.fields.is_empty() || shape == Shape::PerCtor {
        return Ok((format!("{class}${}", l.ctor_name), None));
    }
    Ok((class, (shape == Shape::Shared).then_some(l.tag)))
}
