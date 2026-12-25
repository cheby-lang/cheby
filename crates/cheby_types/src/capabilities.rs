//! The capability check (§7.8, D-2496 to D-2507, D-2512): the sites of one
//! module that need a capability, and a package's errors and warning
//! against the set its manifest declares.
//!
//! [`module_sites`] reads one module's resolution and its dependencies'
//! interfaces (D-246): every written name outside `test` blocks that
//! resolves to a function carrying `@std_capability`, every item import
//! of one, and every item with an `@external`. The driver keeps them in
//! the module's front record, since they do not depend on the manifest, and
//! [`package_diagnostics`] compares the sites of all of a package's
//! modules with its manifest in every command (D-2686): E0086 at a gated
//! name, E0087 at foreign code, and W0016 at a declared capability that
//! no site needs.

use cheby_diag::{Diagnostic, Span, codes};
use cheby_iface::{Capabilities, Capability, DefKind, Ice, ItemSig, Namespace, PackageId};
use cheby_resolve::{ExternalAttr, Res, ScopeSource};

use crate::TypesInput;
use crate::warnings::uses::path_uses_of;

/// What a [`CapabilitySite`] needs its capability for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Need {
    /// A name of a gated function of std, as `file::open` (D-2505).
    Gated {
        /// The function's path below `std`, such as `file::open`.
        function: String,
    },
    /// An item declared with `@external` (D-2507).
    Foreign {
        /// The word for its kind, `function` or `type`.
        kind: String,
        /// Its name.
        name: String,
    },
}

/// A place in a module that needs a capability.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CapabilitySite {
    /// The capability: a gated function's, or `foreign`.
    pub capability: Capability,
    /// Why.
    pub need: Need,
    /// The name as written, or the item's `@external` attribute.
    pub span: Span,
}

/// The sites of module `input.module`, a module of a package other than
/// std, sorted by position: each name outside a `test` block that
/// resolves to a gated function, in a signature, a body or an item import
/// (D-2505, D-2506), and the `@external` of each item that has one, for
/// any target (D-2507). A module import names no function. Names under
/// `@target` count, since resolution reads every item whatever the target
/// of the build (D-2505).
///
/// # Errors
///
/// An [`Ice`] when a recorded path is missing from the tree.
pub fn module_sites(input: &TypesInput<'_>) -> Result<Vec<CapabilitySite>, Ice> {
    let mut out = Vec::new();
    // Nearly no name is of a gated function, so the rest are left out
    // before their text and place are read.
    let is_gated = |res| matches!(res, Res::Def(def) if gated(input, def).is_some());
    for path in path_uses_of(input, is_gated)? {
        let Res::Def(def) = path.res else {
            continue;
        };
        let in_test = path
            .owner
            .and_then(|owner| input.resolved.item(owner))
            .is_some_and(|item| item.kind == DefKind::Test);
        if in_test {
            continue;
        }
        if let Some((capability, function)) = gated(input, def) {
            out.push(CapabilitySite {
                capability,
                need: Need::Gated { function },
                span: path.span,
            });
        }
    }
    // The item imports: `import std::env.{get}` names `get` (D-2505).
    for (_, entry) in input.resolved.scope.iter(Namespace::Value) {
        let (ScopeSource::Import(_), Res::Def(def), Some(span)) =
            (entry.source, entry.res, entry.span)
        else {
            continue;
        };
        if let Some((capability, function)) = gated(input, def) {
            out.push(CapabilitySite {
                capability,
                need: Need::Gated { function },
                span,
            });
        }
    }
    for item in &input.resolved.items {
        let Some(attr) = item.attrs.externals.first() else {
            continue;
        };
        let span = match attr {
            ExternalAttr::Native { span, .. } | ExternalAttr::Js { span, .. } => *span,
        };
        out.push(CapabilitySite {
            capability: Capability::Foreign,
            need: Need::Foreign {
                kind: item.kind.describe().to_owned(),
                name: input.globals.names.get(item.name).to_owned(),
            },
            span,
        });
    }
    out.sort_by(|a, b| {
        (a.span.file, a.span.range.start(), a.span.range.end())
            .cmp(&(b.span.file, b.span.range.start(), b.span.range.end()))
            .then_with(|| a.need.cmp(&b.need))
    });
    out.dedup();
    Ok(out)
}

/// The capability and the path below `std` of `def` when it is a gated
/// function: a function of std that carries `@std_capability` (D-2503).
/// Only std's interfaces are read, so no read of a package module is
/// added to the module's own (D-955).
fn gated(input: &TypesInput<'_>, def: cheby_iface::DefId) -> Option<(Capability, String)> {
    let info = input.modules.get(def.module)?;
    if info.package != PackageId::STD {
        return None;
    }
    let item = input.deps.item(def)?;
    let capability = match &item.sig {
        ItemSig::Fn(sig) if item.kind == DefKind::Fn => sig.capability?,
        ItemSig::Fn(_)
        | ItemSig::Type(_)
        | ItemSig::Ctor(_)
        | ItemSig::Alias(_)
        | ItemSig::Const(_)
        | ItemSig::Interface(_)
        | ItemSig::InterfaceFn(_)
        | ItemSig::Test
        | ItemSig::Error => return None,
    };
    let mut function: Vec<&str> = info
        .path
        .segments()
        .iter()
        .skip(1)
        .map(String::as_str)
        .collect();
    function.push(input.globals.names.get(item.name));
    Some((capability, function.join("::")))
}

/// Where a manifest's `capabilities` line is written, for the edit that a
/// missing capability's help carries (D-2687, D-2805).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListPlace {
    /// The value of the key, the list, which the edit replaces.
    Value(Span),
    /// The empty span after which the edit writes the key on a new line.
    After(Span),
}

/// What a package declares, for [`package_diagnostics`].
#[derive(Clone, Copy, Debug)]
pub struct Declared<'a> {
    /// The set of its manifest's `capabilities`; every capability for a
    /// single file, a REPL session and std (D-2500).
    pub set: Capabilities,
    /// Each declared capability with its string's span in `cheby.toml`,
    /// which W0016 points at; empty where no manifest lists them.
    pub spans: &'a [(Capability, Span)],
    /// The key of the manifest's `[native]` table, if it has one: foreign
    /// code (D-2507).
    pub native: Option<Span>,
    /// Where its manifest's `capabilities` line is written; `None` where
    /// no manifest lists them.
    pub list: Option<ListPlace>,
    /// Whether W0016 is given: in the package being built, and only when
    /// no module of it has an error (D-1868, D-2688).
    pub warn: bool,
}

/// The capability diagnostics of one package, from the sites of all its
/// modules (D-2686): E0086 at each gated name and E0087 at each foreign
/// declaration whose capability `declared` lacks, E0087 at `[native]`
/// without `foreign`, and with `declared.warn` W0016 at each declared
/// capability that no site needs (D-2512). Each error's help is the line
/// of `capabilities` that declares everything the package needs (D-2514,
/// D-2687), with the edit that writes it at `declared.list`: a suggestion
/// and not a sure fix, since declaring widens what the package claims
/// (D-2805). In the order of `sites`, then the manifest's.
#[must_use]
pub fn package_diagnostics<'s>(
    declared: Declared<'_>,
    sites: impl Iterator<Item = &'s CapabilitySite> + Clone,
) -> Vec<Diagnostic> {
    let mut used: Capabilities = sites.clone().map(|site| site.capability).collect();
    if declared.native.is_some() {
        used.insert(Capability::Foreign);
    }
    let needed = declared.set.union(used);
    let line = format!("declare it in `cheby.toml`: `capabilities = {needed}`");
    let help = |diag: Diagnostic| match declared.list {
        Some(ListPlace::Value(at)) => diag.with_suggestion(line.clone(), at, needed.to_string()),
        Some(ListPlace::After(at)) => {
            diag.with_suggestion(line.clone(), at, format!("\ncapabilities = {needed}"))
        }
        None => diag.with_help(line.clone()),
    };
    let mut out = Vec::new();
    for site in sites {
        if declared.set.contains(site.capability) {
            continue;
        }
        out.push(help(missing(site)));
    }
    if let Some(native) = declared.native
        && !declared.set.contains(Capability::Foreign)
    {
        out.push(help(
            Diagnostic::new(
                codes::UNDECLARED_FOREIGN,
                "`[native]` needs the capability `foreign`, which the package does not declare",
            )
            .with_primary(native, "native code"),
        ));
    }
    if declared.warn {
        for &(capability, span) in declared.spans {
            if !used.contains(capability) {
                out.push(unused(capability, span));
            }
        }
    }
    out
}

/// E0086 or E0087 for `site`, without its help.
fn missing(site: &CapabilitySite) -> Diagnostic {
    let capability = site.capability;
    match &site.need {
        Need::Gated { function } => Diagnostic::new(
            codes::MISSING_CAPABILITY,
            format!(
                "`{function}` needs the capability `{capability}`, which the package does not declare"
            ),
        )
        .with_primary(site.span, format!("needs `{capability}`")),
        Need::Foreign { kind, name } => Diagnostic::new(
            codes::UNDECLARED_FOREIGN,
            format!(
                "foreign {kind} `{name}` needs the capability `{capability}`, which the package does not declare"
            ),
        )
        .with_primary(site.span, "foreign code"),
    }
}

/// W0016 for `capability`, whose string in `cheby.toml` is at `span`.
fn unused(capability: Capability, span: Span) -> Diagnostic {
    let message = if capability == Capability::Foreign {
        "unused capability `foreign`: the package has no `@external` declaration and no `[native]` table"
            .to_owned()
    } else {
        format!("unused capability `{capability}`: no name of the package needs it")
    };
    Diagnostic::new(codes::UNUSED_CAPABILITY, message)
        .with_primary(span, "never used")
        .with_help("remove it from `capabilities`")
}

#[cfg(test)]
mod tests {
    use cheby_diag::{FileId, TextRange};

    use super::*;

    fn span(start: u32) -> Span {
        Span::new(FileId::new(1), TextRange::at(start, 3))
    }

    fn gated(capability: Capability, function: &str, at: u32) -> CapabilitySite {
        CapabilitySite {
            capability,
            need: Need::Gated {
                function: function.to_owned(),
            },
            span: span(at),
        }
    }

    fn summary(diags: &[Diagnostic]) -> Vec<String> {
        diags
            .iter()
            .map(|d| {
                let helps: Vec<&str> = d.helps.iter().map(|h| h.message.as_str()).collect();
                format!("{}: {} [{}]", d.code, d.message, helps.join(" | "))
            })
            .collect()
    }

    /// E0086 at each name whose capability is not declared, each with the
    /// help that declares everything the package needs (D-2687); E0087 at
    /// foreign code and at `[native]`.
    #[test]
    fn missing_capabilities_are_errors_at_each_site() {
        let sites = [
            gated(Capability::Env, "env::get", 0),
            gated(Capability::FileRead, "file::open", 10),
            gated(Capability::Env, "env::get", 20),
            CapabilitySite {
                capability: Capability::Foreign,
                need: Need::Foreign {
                    kind: "function".to_owned(),
                    name: "now".to_owned(),
                },
                span: span(30),
            },
        ];
        let declared = Declared {
            set: Capabilities::only(Capability::FileRead).with(Capability::Process),
            spans: &[],
            native: Some(span(40)),
            list: None,
            warn: false,
        };
        let help = "declare it in `cheby.toml`: `capabilities = [\"file-read\", \"process\", \"env\", \"foreign\"]`";
        assert_eq!(
            summary(&package_diagnostics(declared, sites.iter())),
            [
                format!(
                    "E0086: `env::get` needs the capability `env`, which the package does not declare [{help}]"
                ),
                format!(
                    "E0086: `env::get` needs the capability `env`, which the package does not declare [{help}]"
                ),
                format!(
                    "E0087: foreign function `now` needs the capability `foreign`, which the package does not declare [{help}]"
                ),
                format!(
                    "E0087: `[native]` needs the capability `foreign`, which the package does not declare [{help}]"
                ),
            ]
        );
    }

    /// Each help carries the edit that writes the line: the list replaced,
    /// or the key on a new line after the place the manifest gives, and
    /// neither is a sure fix (D-2805).
    #[test]
    fn the_help_writes_the_line() {
        let sites = [gated(Capability::Env, "env::get", 0)];
        let edits = |list: Option<ListPlace>| {
            let declared = Declared {
                set: Capabilities::only(Capability::FileRead),
                spans: &[],
                native: None,
                list,
                warn: false,
            };
            let diagnostics = package_diagnostics(declared, sites.iter());
            let [diagnostic] = diagnostics.as_slice() else {
                panic!("one diagnostic: {diagnostics:?}");
            };
            let [help] = diagnostic.helps.as_slice() else {
                panic!("one help: {diagnostic:?}");
            };
            assert!(!help.fix);
            help.edits
                .iter()
                .map(|edit| (edit.span, edit.replacement.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(edits(None), []);
        assert_eq!(
            edits(Some(ListPlace::Value(span(90)))),
            [(span(90), "[\"file-read\", \"env\"]".to_owned())]
        );
        assert_eq!(
            edits(Some(ListPlace::After(span(95)))),
            [(
                span(95),
                "\ncapabilities = [\"file-read\", \"env\"]".to_owned()
            )]
        );
    }

    /// W0016 at each declared capability that no site needs, `foreign`
    /// without foreign code included, and only when asked (D-2688).
    #[test]
    fn unused_capabilities_warn_when_asked() {
        let sites = [gated(Capability::Env, "env::get", 0)];
        let spans = [
            (Capability::Env, span(50)),
            (Capability::Process, span(60)),
            (Capability::Foreign, span(70)),
        ];
        let mut declared = Declared {
            set: spans.iter().map(|(c, _)| *c).collect(),
            spans: &spans,
            native: None,
            list: None,
            warn: true,
        };
        assert_eq!(
            summary(&package_diagnostics(declared, sites.iter())),
            [
                "W0016: unused capability `process`: no name of the package needs it [remove it from `capabilities`]",
                "W0016: unused capability `foreign`: the package has no `@external` declaration and no `[native]` table [remove it from `capabilities`]",
            ]
        );
        // `[native]` uses `foreign`.
        declared.native = Some(span(80));
        assert_eq!(package_diagnostics(declared, sites.iter()).len(), 1);
        declared.warn = false;
        assert_eq!(package_diagnostics(declared, sites.iter()), []);
    }
}
