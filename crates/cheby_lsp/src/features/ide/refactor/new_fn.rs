//! The signature of a function that a refactor or a fix writes (D-1426,
//! D-2418, D-2420): its types as the module it goes into writes them, the
//! imports they need, the type parameters it takes over from the function
//! it comes from, and its visibility.
//!
//! A type is written by `Printer::type_source`, so a type that the module
//! cannot name, or a prelude name it hides, gives no signature (D-1678),
//! and so does one whose import would need an alias (D-1395). A type
//! parameter keeps the bounds it is declared with, as they are written. It
//! must occur in the new signature: one that only the body names could not
//! be inferred at the call.

use cheby_driver::analysis::{Generics, ModuleView, ParamIdx, TextRange, Ty, Vis};
use cheby_syntax::{SyntaxKind as K, SyntaxNode};

use crate::features::ide::actions::FixCx;
use crate::features::ide::imports::import_plan;
use crate::features::ide::print::Printer;
use crate::features::ide::rewrite::{Piece, Replacement};
use crate::features::ide::stubs::first_less_visible;

/// Writes the types of one new function of the module `view`.
pub(crate) struct TypeWriter<'a> {
    fix: &'a FixCx<'a>,
    /// The module the function goes into.
    view: ModuleView<'a>,
    /// The type parameters in scope where the types come from.
    generics: Option<&'a Generics>,
    printer: Printer<'a>,
    /// The imports that the types written so far need, each once.
    imports: Vec<(TextRange, String)>,
    /// The types written so far.
    written: Vec<Ty>,
}

impl<'a> TypeWriter<'a> {
    /// A writer for `view` of types that may name the parameters of
    /// `generics`.
    pub(crate) fn new(
        fix: &'a FixCx<'a>,
        view: ModuleView<'a>,
        generics: Option<&'a Generics>,
    ) -> Self {
        Self {
            fix,
            view,
            generics,
            printer: Printer::new(&fix.analyzed.snapshot, view),
            imports: Vec::new(),
            written: Vec::new(),
        }
    }

    /// `ty` as code, with its imports noted. `None` when the module cannot
    /// write it.
    pub(crate) fn write(&mut self, ty: Ty) -> Option<String> {
        let source = self.printer.type_source(ty, self.generics)?;
        let snapshot = &*self.fix.analyzed.snapshot;
        let std = if snapshot.is_std_checkout() {
            None
        } else {
            self.fix.std.index()
        };
        for module in &source.imports {
            let plan = import_plan(snapshot, self.view, std, module)?;
            // A taken name needs an alias, which the type's text lacks.
            if module.segments().last() != Some(&plan.name) {
                return None;
            }
            if let Some(edit) = plan.edit
                && !self.imports.contains(&edit)
            {
                self.imports.push(edit);
            }
        }
        self.written.push(ty);
        Some(source.text)
    }

    /// Notes `ty` as a type of the signature that is written already, in
    /// the text's own words.
    pub(crate) fn note(&mut self, ty: Ty) {
        self.written.push(ty);
    }

    /// The types of the signature.
    pub(crate) fn types(&self) -> &[Ty] {
        &self.written
    }

    /// The import edits the types need.
    pub(crate) fn imports(&self) -> &[(TextRange, String)] {
        &self.imports
    }

    /// Whether the types can stand in a package-visible signature (E0074).
    pub(crate) fn fits_package(&self) -> bool {
        let snapshot = &*self.fix.analyzed.snapshot;
        self.written
            .iter()
            .all(|&ty| first_less_visible(snapshot, ty, Vis::Package).is_none())
    }

    /// The word before `fn`: nothing, the package's visibility, or `priv`
    /// when a type is `priv`, or the function the code comes from,
    /// `from`, is, whose bounds may name such an interface.
    pub(crate) fn visibility(&self, from: Vis) -> &'static str {
        if from == Vis::Priv || !self.fits_package() {
            "priv "
        } else {
            ""
        }
    }

    /// The import edits as replacements, those at one place as one.
    pub(crate) fn import_replacements(&self) -> Vec<Replacement> {
        let mut out: Vec<Replacement> = Vec::new();
        for (range, line) in &self.imports {
            let piece = Piece::Written(line.clone());
            match out.iter_mut().find(|r| r.range == *range) {
                Some(same) => same.pieces.push(piece),
                None => out.push(Replacement {
                    range: *range,
                    pieces: vec![piece],
                }),
            }
        }
        out
    }
}

/// The type parameter list of a new function whose signature names `used`,
/// parameters of `generics`, which the function declaration `decl`
/// declares: `<T: Show, U>`, each as it is written there, or nothing.
/// `None` when a bound names a parameter outside `used`.
pub(crate) fn type_params(
    text: &str,
    decl: SyntaxNode<'_>,
    generics: Option<&Generics>,
    used: &[ParamIdx],
) -> Option<String> {
    if used.is_empty() {
        return Some(String::new());
    }
    let generics = generics?;
    let list = decl.first_child_of_kind(K::TYPE_PARAM_LIST)?;
    let nodes: Vec<SyntaxNode<'_>> = list
        .children()
        .filter(|child| child.kind() == K::TYPE_PARAM)
        .collect();
    let declared = |node: SyntaxNode<'_>| {
        node.first_token_of_kind(K::UPPER_IDENT)
            .map(|name| name.text().to_owned())
    };
    let mut kept = Vec::new();
    let mut left_out = Vec::new();
    for ((param, _), node) in generics.params.iter_enumerated().zip(nodes) {
        if used.contains(&param) {
            kept.push(node);
        } else {
            left_out.push(declared(node)?);
        }
    }
    let names_left_out = kept.iter().any(|node| {
        node.tokens()
            .any(|token| left_out.iter().any(|name| name == token.text()))
    });
    if names_left_out || kept.len() != used.len() {
        return None;
    }
    let kept: Option<Vec<&str>> = kept
        .iter()
        .map(|node| node.text_range().slice(text))
        .collect();
    Some(format!("<{}>", kept?.join(", ")))
}
