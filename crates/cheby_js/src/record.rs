//! The JS record of one MIR unit: its items as text with open places, and
//! what the linker needs to know to close them (js-backend.md §1, §5).
//!
//! A record depends on its unit alone, so the driver caches it. Everything
//! that depends on the rest of the program is open:
//!
//! - an [`Op::Site`] is a call that may suspend or bounce;
//! - an [`Op::Func`] is a function value written in place, which may be a
//!   generator;
//! - an [`Op::FnValue`] is a function of the program as a value;
//! - an [`Op::Sym`] is a name that another file may define;
//! - an item has a second body when its code counts handles.

mod bytes;

pub use bytes::{DecodeError, VERSION};

/// An index into [`Record::symbols`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct SymbolId(pub(crate) u32);

/// What one MIR unit became.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Record {
    pub unit: RecordUnit,
    /// The path of the Cheby module, `geo::shapes`; empty for entries.
    pub module: Box<str>,
    /// The module's source file, as diagnostics name it, for source maps.
    pub source: Option<Box<str>>,
    /// The names that the items mention, each once.
    pub symbols: Vec<Symbol>,
    /// In the order in which the file defines them.
    pub items: Vec<Item>,
}

/// Which unit a [`Record`] holds. Each gets a file of its own.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum RecordUnit {
    /// A module's functions, types and static objects.
    Code,
    /// A module's `test` blocks.
    Tests,
    /// The entry points of a build.
    Entries,
}

/// A name that an item mentions.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Symbol {
    /// An item of some record of the program, by its name, which is unique
    /// in the program.
    Item(Box<str>),
    /// An export of a file of `runtime-js/`.
    Runtime { file: Box<str>, name: Box<str> },
    /// An export of a JS file that an `@external(js, …)` of `module` names:
    /// `file` is the specifier as it is written.
    Foreign {
        module: Box<str>,
        file: Box<str>,
        name: Box<str>,
    },
}

/// One definition of a file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Item {
    /// Its JS name, such as `geo$shapes$area`.
    pub name: Box<str>,
    /// The module whose file defines it, when that is not the record's own:
    /// a type's descriptor, which every unit that names it can make. The
    /// first definition counts.
    pub home: Option<Box<str>>,
    pub kind: ItemKind,
    /// The parameters of a function; empty for another item.
    pub params: Vec<Param>,
    /// What a function returns, for the adapter that makes it a function
    /// value.
    pub ret: Ret,
    /// Where a function's name is, `path:line:column`, for the report of a
    /// stack overflow (D-2277).
    pub entry: Option<Box<str>>,
    /// Whether the item's code can hand the program a handle that it did not
    /// have. The link uses the code without counts when no item does.
    pub makes_handles: bool,
    /// The code without counts.
    pub body: Body,
    /// The code with counts, when it is not the same.
    pub counted: Option<Body>,
}

/// What an [`Item`] defines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ItemKind {
    /// A function: the body is its parameters and statements.
    Function,
    /// A value that is built when the file loads: the body is an
    /// expression.
    Value,
    /// Statements that define the name, such as a class.
    Code,
}

/// A parameter of a function, for the adapter that makes it a function
/// value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Param {
    /// How a uniform argument becomes this parameter.
    pub kind: ParamKind,
    /// Whether the function borrows a parameter that may hold a handle, so
    /// that the adapter, which owns its arguments, releases it.
    pub release: bool,
}

/// The form of a [`Param`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamKind {
    /// The uniform value itself.
    Plain,
    /// The number inside a boxed `Float` or `F32`.
    Unboxed,
}

/// The form of a function's result.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Ret {
    /// A uniform value.
    #[default]
    Uniform,
    /// A number that the adapter puts into a `$Float`.
    Float,
    /// A number that the adapter puts into an `$F32`.
    F32,
}

/// A run of [`Body::ops`].
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

/// The code of an item.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Body {
    /// The text of every [`Op::Text`], one after the other.
    pub text: Box<str>,
    pub ops: Vec<Op>,
    /// The functions: the item's own first, when it is one, then those
    /// written inside it.
    pub funcs: Vec<Func>,
    pub sites: Vec<Site>,
    /// The functions that this code puts into data, returns, or passes to a
    /// function value.
    pub escapes: Vec<Atom>,
    /// For a value: the functions inside it.
    pub holds: Vec<Atom>,
}

/// One piece of a body.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    /// The next `.0` bytes of [`Body::text`], from `start`.
    Text {
        start: u32,
        end: u32,
    },
    Sym(SymbolId),
    FnValue(SymbolId),
    /// [`Body::sites`]; the site's own ops follow, and the code goes on at
    /// [`Site::end`].
    Site(u32),
    /// [`Body::funcs`]; the function's own ops follow, and the code goes on
    /// at [`Func::end`].
    Func(u32),
    /// What follows comes from this line and column, from 1.
    At {
        line: u32,
        column: u32,
    },
}

/// A function of a [`Body`]. An item that is no function has an empty one at
/// 0, which stands for its own code.
///
/// The text of a block is one line per statement, each of which starts with
/// its line break and its indentation, so a writer adds `{` before it, and
/// the line break, the function's own indentation and `}` after it. The names
/// of variables in it that start with `$` are `$` and a number, `$r`, `$s` and
/// `$e`; every other name is free for what a writer adds.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Func {
    /// Its number of parameters.
    pub arity: u32,
    /// The parameters, separated by commas.
    pub params: Span,
    /// The statements, or one expression when `concise`.
    pub body: Span,
    pub concise: bool,
    /// Whether the code uses the temporary `$r`, which the writer declares at
    /// the start of the body.
    pub temp: bool,
    /// The depth of the function's first line, in steps of indentation.
    pub indent: u32,
    /// The op after the function.
    pub end: u32,
}

/// A call whose form the linker decides.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Site {
    /// The function that makes the call, in [`Body::funcs`].
    pub func: u32,
    pub callee: Callee,
    /// The callee of an indirect call.
    pub callee_ops: Span,
    pub args: Vec<Arg>,
    /// Whether the call is in tail position.
    pub tail: bool,
    /// Whether nothing reads the result.
    pub unused: bool,
    /// The precedence that the place of the call asks for.
    pub prec: u8,
    /// The number of temporaries that calls around this one may use when
    /// its arguments are evaluated.
    pub depth: u32,
    /// The op after the call.
    pub end: u32,
}

/// An argument of a [`Site`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Arg {
    pub ops: Span,
    /// Whether the argument is a name or a literal.
    pub atom: bool,
    pub known: Vec<Atom>,
}

/// What a [`Site`] calls.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Callee {
    Direct(SymbolId),
    Indirect(Vec<Atom>),
    Js {
        callee: SymbolId,
        waits: bool,
        /// The arguments that it calls before it returns, with their
        /// numbers of parameters.
        calls: Vec<(u32, u32)>,
    },
}

/// A function that a value may be, or may hold in the case of a dictionary.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Atom {
    /// What the item's own parameter holds.
    Param(u32),
    /// A function written in this body ([`Body::funcs`]).
    Func(u32),
    /// An item: a function as a value, or what a static value holds.
    Item(SymbolId),
    /// An item with its first arguments given, here what is known of each.
    Partial(SymbolId, Vec<Vec<Atom>>),
    /// Any function value of the program that escaped into data.
    Data,
}

impl Body {
    /// The body whose code is `text`.
    #[must_use]
    pub fn from_text(text: &str) -> Self {
        let end = u32::try_from(text.len()).unwrap_or(u32::MAX);
        Self {
            text: text.into(),
            ops: vec![Op::Text { start: 0, end }],
            ..Self::default()
        }
    }
}
