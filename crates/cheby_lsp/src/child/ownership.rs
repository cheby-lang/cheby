//! The ownership section of the child's document (D-1410, D-1416), read and
//! written by both sides: the serde mirror of the driver's memory facts,
//! which have no serde, as [`super::wire`] mirrors its diagnostics.
//!
//! ```json
//! "ownership": {
//!   "status": "ok",
//!   "files": [{ "path": "src/main.cheby", "items": [{
//!     "name": "add", "hash": "2c26…", "recursive": false,
//!     "facts": [{ "range": [40, 69], "kind": "update", "kernel": "`map::insert`",
//!                 "value": "`entries`", "copies": { "reason": "used-later" },
//!                 "cost": "path", "place": 72 }],
//!     "params": [{ "name": "entries", "borrowed": false, "updated_by": "map::insert" }],
//!     "drops": [{ "at": 12, "name": "key" }],
//!     "captures": [{ "range": [80, 95], "names": ["entries"] }],
//!     "mir": "fn app::add(…) …"
//!   }] }]
//! }
//! ```
//!
//! Every offset of an item is relative to the item's first character, in
//! normalized text (D-1412, D-1422), and `hash` is the key of that text.

use cheby_driver::analysis::{
    AllocOutcome, CaptureFact, CopyCost, CopyReason, DropFact, Fact, FactKind, ItemFacts,
    OwnedModule, OwnershipOut, ParamFact, TailKind,
};
use serde::{Deserialize, Serialize};

use super::wire::{WireHash, WireRange, path_of, path_text};

/// The ownership section (module docs).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipSection {
    /// Every module file with a function, in path order.
    #[serde(default)]
    pub files: Vec<OwnedFile>,
}

/// The memory facts of one module file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedFile {
    /// Relative to the package root, with `/`.
    pub path: String,
    /// Its functions, in file order.
    #[serde(default)]
    pub items: Vec<WireItem>,
}

/// The memory facts of one function.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireItem {
    /// The function's name.
    pub name: String,
    /// The key of its text (D-1422).
    pub hash: WireHash,
    /// Whether it is part of a call cycle.
    #[serde(default)]
    pub recursive: bool,
    /// Its facts, by range.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<WireFact>,
    /// Its named parameters that hold a counted value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<WireParam>,
    /// The named values it releases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drops: Vec<WireDrop>,
    /// What its closures and local functions hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub captures: Vec<WireCapture>,
    /// Its MIR text, if the document has room for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mir: Option<String>,
}

/// One memory fact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireFact {
    /// The expression it is about.
    pub range: WireRange,
    /// Where the value is used, moved or released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<u32>,
    /// What it says.
    #[serde(flatten)]
    pub kind: WireFactKind,
}

/// The mirror of `FactKind`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WireFactKind {
    /// An allocation.
    Alloc {
        /// What it builds.
        built: String,
        /// The value it reuses or does not reuse.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        /// Whether it reuses it, and why not.
        outcome: WireOutcome,
    },
    /// A call of an in-place kernel.
    Update {
        /// The kernel.
        kernel: String,
        /// Its first argument.
        value: String,
        /// Why it copies.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        copies: Option<WireCopy>,
        /// What a copy costs.
        cost: WireCost,
    },
    /// A shared value passed to a parameter that is updated in place.
    Pass {
        /// The function called.
        function: String,
        /// Its parameter.
        param: String,
        /// The argument.
        value: String,
        /// Why the update copies.
        copies: WireCopy,
        /// What the copy costs.
        cost: WireCost,
    },
    /// A call inside a call cycle.
    Recursion {
        /// The function called.
        callee: String,
        /// Whether it is a tail call.
        tail: WireTail,
    },
}

/// The mirror of `AllocOutcome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireOutcome {
    /// `AllocOutcome::Reused`.
    Reused,
    /// `AllocOutcome::PartOfNew`.
    PartOfNew,
    /// `AllocOutcome::Moved`.
    Moved,
    /// `AllocOutcome::UsedLater`.
    UsedLater,
    /// `AllocOutcome::ReleasedElsewhere`.
    ReleasedElsewhere,
    /// `AllocOutcome::Borrowed`.
    Borrowed,
    /// `AllocOutcome::Constant`.
    Constant,
    /// `AllocOutcome::NoCandidate`.
    NoCandidate,
}

/// The mirror of `CopyReason`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum WireCopy {
    /// `CopyReason::UsedLater`.
    UsedLater,
    /// `CopyReason::HeldBy`.
    HeldBy {
        /// The value that holds it.
        holder: String,
    },
    /// `CopyReason::PassedTwice`.
    PassedTwice,
    /// `CopyReason::Constant`.
    Constant,
    /// `CopyReason::Borrowed`.
    Borrowed,
}

/// The mirror of `CopyCost`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireCost {
    /// `CopyCost::Whole`.
    Whole,
    /// `CopyCost::Path`.
    Path,
}

/// The mirror of `TailKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireTail {
    /// `TailKind::Tail`.
    Tail,
    /// `TailKind::ModuloCons`.
    ModuloCons,
    /// `TailKind::NotTail`.
    NotTail,
}

/// The mirror of `ParamFact`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireParam {
    /// The parameter's name.
    pub name: String,
    /// Whether the function borrows it.
    #[serde(default)]
    pub borrowed: bool,
    /// The kernel that updates it in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by: Option<String>,
}

/// The mirror of `DropFact`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireDrop {
    /// Where.
    pub at: u32,
    /// The value's name.
    pub name: String,
}

/// The mirror of `CaptureFact`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCapture {
    /// The closure.
    pub range: WireRange,
    /// The values it holds.
    #[serde(default)]
    pub names: Vec<String>,
}

impl From<&OwnershipOut> for OwnershipSection {
    fn from(out: &OwnershipOut) -> Self {
        Self {
            files: out
                .modules
                .iter()
                .map(|module| OwnedFile {
                    path: path_text(&module.path),
                    items: module.items.iter().map(WireItem::from).collect(),
                })
                .collect(),
        }
    }
}

impl From<OwnershipSection> for OwnershipOut {
    fn from(section: OwnershipSection) -> Self {
        Self {
            modules: section
                .files
                .into_iter()
                .map(|file| OwnedModule {
                    path: path_of(&file.path),
                    items: file.items.into_iter().map(ItemFacts::from).collect(),
                })
                .collect(),
        }
    }
}

impl From<&ItemFacts> for WireItem {
    fn from(item: &ItemFacts) -> Self {
        Self {
            name: item.name.clone(),
            hash: WireHash(item.hash),
            recursive: item.recursive,
            facts: item
                .facts
                .iter()
                .map(|fact| WireFact {
                    range: fact.range.into(),
                    place: fact.place,
                    kind: (&fact.kind).into(),
                })
                .collect(),
            params: item
                .params
                .iter()
                .map(|param| WireParam {
                    name: param.name.clone(),
                    borrowed: param.borrowed,
                    updated_by: param.updated_by.clone(),
                })
                .collect(),
            drops: item
                .drops
                .iter()
                .map(|drop| WireDrop {
                    at: drop.at,
                    name: drop.name.clone(),
                })
                .collect(),
            captures: item
                .captures
                .iter()
                .map(|capture| WireCapture {
                    range: capture.range.into(),
                    names: capture.names.clone(),
                })
                .collect(),
            mir: item.mir.clone(),
        }
    }
}

impl From<WireItem> for ItemFacts {
    fn from(item: WireItem) -> Self {
        Self {
            name: item.name,
            hash: item.hash.0,
            recursive: item.recursive,
            facts: item
                .facts
                .into_iter()
                .map(|fact| Fact {
                    range: fact.range.into(),
                    place: fact.place,
                    kind: fact.kind.into(),
                })
                .collect(),
            params: item
                .params
                .into_iter()
                .map(|param| ParamFact {
                    name: param.name,
                    borrowed: param.borrowed,
                    updated_by: param.updated_by,
                })
                .collect(),
            drops: item
                .drops
                .into_iter()
                .map(|drop| DropFact {
                    at: drop.at,
                    name: drop.name,
                })
                .collect(),
            captures: item
                .captures
                .into_iter()
                .map(|capture| CaptureFact {
                    range: capture.range.into(),
                    names: capture.names,
                })
                .collect(),
            mir: item.mir,
        }
    }
}

impl From<&FactKind> for WireFactKind {
    fn from(kind: &FactKind) -> Self {
        match kind {
            FactKind::Alloc {
                built,
                source,
                outcome,
            } => Self::Alloc {
                built: built.clone(),
                source: source.clone(),
                outcome: (*outcome).into(),
            },
            FactKind::Update {
                kernel,
                value,
                copies,
                cost,
            } => Self::Update {
                kernel: kernel.clone(),
                value: value.clone(),
                copies: copies.as_ref().map(WireCopy::from),
                cost: (*cost).into(),
            },
            FactKind::Pass {
                function,
                param,
                value,
                copies,
                cost,
            } => Self::Pass {
                function: function.clone(),
                param: param.clone(),
                value: value.clone(),
                copies: copies.into(),
                cost: (*cost).into(),
            },
            FactKind::Recursion { callee, tail } => Self::Recursion {
                callee: callee.clone(),
                tail: (*tail).into(),
            },
        }
    }
}

impl From<WireFactKind> for FactKind {
    fn from(kind: WireFactKind) -> Self {
        match kind {
            WireFactKind::Alloc {
                built,
                source,
                outcome,
            } => Self::Alloc {
                built,
                source,
                outcome: outcome.into(),
            },
            WireFactKind::Update {
                kernel,
                value,
                copies,
                cost,
            } => Self::Update {
                kernel,
                value,
                copies: copies.map(CopyReason::from),
                cost: cost.into(),
            },
            WireFactKind::Pass {
                function,
                param,
                value,
                copies,
                cost,
            } => Self::Pass {
                function,
                param,
                value,
                copies: copies.into(),
                cost: cost.into(),
            },
            WireFactKind::Recursion { callee, tail } => Self::Recursion {
                callee,
                tail: tail.into(),
            },
        }
    }
}

impl From<&CopyReason> for WireCopy {
    fn from(reason: &CopyReason) -> Self {
        match reason {
            CopyReason::UsedLater => Self::UsedLater,
            CopyReason::HeldBy(holder) => Self::HeldBy {
                holder: holder.clone(),
            },
            CopyReason::PassedTwice => Self::PassedTwice,
            CopyReason::Constant => Self::Constant,
            CopyReason::Borrowed => Self::Borrowed,
        }
    }
}

impl From<WireCopy> for CopyReason {
    fn from(reason: WireCopy) -> Self {
        match reason {
            WireCopy::UsedLater => Self::UsedLater,
            WireCopy::HeldBy { holder } => Self::HeldBy(holder),
            WireCopy::PassedTwice => Self::PassedTwice,
            WireCopy::Constant => Self::Constant,
            WireCopy::Borrowed => Self::Borrowed,
        }
    }
}

/// Converts between two enums with the same plain variants, both ways.
macro_rules! mirror {
    ($wire:ident = $plain:ident { $($variant:ident),* $(,)? }) => {
        impl From<$plain> for $wire {
            fn from(value: $plain) -> Self {
                match value {
                    $($plain::$variant => Self::$variant,)*
                }
            }
        }

        impl From<$wire> for $plain {
            fn from(value: $wire) -> Self {
                match value {
                    $($wire::$variant => Self::$variant,)*
                }
            }
        }
    };
}

mirror!(
    WireOutcome = AllocOutcome {
        Reused,
        PartOfNew,
        Moved,
        UsedLater,
        ReleasedElsewhere,
        Borrowed,
        Constant,
        NoCandidate,
    }
);
mirror!(WireCost = CopyCost { Whole, Path });
mirror!(
    WireTail = TailKind {
        Tail,
        ModuloCons,
        NotTail,
    }
);

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use cheby_driver::analysis::{Hash128, TextRange};

    use super::*;

    /// Every kind of fact, outcome and reason goes to JSON and back.
    #[test]
    fn facts_survive_the_wire() {
        let kinds = [
            AllocOutcome::Reused,
            AllocOutcome::PartOfNew,
            AllocOutcome::Moved,
            AllocOutcome::UsedLater,
            AllocOutcome::ReleasedElsewhere,
            AllocOutcome::Borrowed,
            AllocOutcome::Constant,
            AllocOutcome::NoCandidate,
        ]
        .map(|outcome| FactKind::Alloc {
            built: "`Node`".to_owned(),
            source: (outcome != AllocOutcome::NoCandidate).then(|| "`t`".to_owned()),
            outcome,
        })
        .into_iter()
        .chain(
            [
                None,
                Some(CopyReason::UsedLater),
                Some(CopyReason::HeldBy("`book`".to_owned())),
                Some(CopyReason::PassedTwice),
                Some(CopyReason::Constant),
                Some(CopyReason::Borrowed),
            ]
            .map(|copies| FactKind::Update {
                kernel: "`map::insert`".to_owned(),
                value: "`m`".to_owned(),
                copies,
                cost: CopyCost::Path,
            }),
        )
        .chain([FactKind::Pass {
            function: "`add`".to_owned(),
            param: "`text`".to_owned(),
            value: "`s`".to_owned(),
            copies: CopyReason::UsedLater,
            cost: CopyCost::Whole,
        }])
        .chain(
            [TailKind::Tail, TailKind::ModuloCons, TailKind::NotTail].map(|tail| {
                FactKind::Recursion {
                    callee: "`go`".to_owned(),
                    tail,
                }
            }),
        );
        let out = OwnershipOut {
            modules: vec![OwnedModule {
                path: ["src", "main.cheby"].iter().collect::<PathBuf>(),
                items: vec![ItemFacts {
                    name: "add".to_owned(),
                    hash: Hash128([7; 16]),
                    recursive: true,
                    facts: kinds
                        .enumerate()
                        .map(|(n, kind)| Fact {
                            range: TextRange::new(1, 9),
                            place: u32::try_from(n).ok().filter(|n| n % 2 == 0),
                            kind,
                        })
                        .collect(),
                    params: vec![ParamFact {
                        name: "m".to_owned(),
                        borrowed: false,
                        updated_by: Some("map::insert".to_owned()),
                    }],
                    drops: vec![DropFact {
                        at: 4,
                        name: "key".to_owned(),
                    }],
                    captures: vec![CaptureFact {
                        range: TextRange::new(3, 5),
                        names: vec!["m".to_owned()],
                    }],
                    mir: Some("fn add".to_owned()),
                }],
            }],
        };
        let section = OwnershipSection::from(&out);
        assert_eq!(
            section.files.first().map(|f| f.path.as_str()),
            Some("src/main.cheby")
        );
        let text = serde_json::to_string(&section).expect("serializes");
        let back: OwnershipSection = serde_json::from_str(&text).expect("parses");
        assert_eq!(back, section);
        assert_eq!(OwnershipOut::from(back), out);
    }
}
