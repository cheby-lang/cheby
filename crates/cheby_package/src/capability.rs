//! Capabilities (§7.8, D-2496, D-2497): what a package's own code may
//! reach outside the program, in seven names split by direction. A
//! manifest declares a set in `capabilities` and grants sets to git
//! packages in `[grants]` (D-2499, D-2508), and std marks each gated
//! function with the one it needs (`@std_capability`, D-2503).

use std::fmt;

/// One capability (§7.8, D-2497).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// Open a connection to another host.
    NetConnect,
    /// Listen for connections.
    NetListen,
    /// Open a file for reading, list a directory, read what a path names.
    FileRead,
    /// Create, change, rename or remove files and directories.
    FileWrite,
    /// Start another program.
    Process,
    /// Read an environment variable.
    Env,
    /// Declare foreign functions and carry native code (D-2507).
    Foreign,
}

impl Capability {
    /// Every capability, in the order §7.8 lists them.
    pub const ALL: [Self; 7] = [
        Self::NetConnect,
        Self::NetListen,
        Self::FileRead,
        Self::FileWrite,
        Self::Process,
        Self::Env,
        Self::Foreign,
    ];

    /// The spelling in `cheby.toml` and in `@std_capability`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NetConnect => "net-connect",
            Self::NetListen => "net-listen",
            Self::FileRead => "file-read",
            Self::FileWrite => "file-write",
            Self::Process => "process",
            Self::Env => "env",
            Self::Foreign => "foreign",
        }
    }

    /// The capability spelled `text`, exactly.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == text)
    }

    /// The capability that `text` most likely means when it is none:
    /// another case or `_` for `-`, as in `"File_Read"`. `None` when
    /// nothing is that close.
    #[must_use]
    pub fn near(text: &str) -> Option<Self> {
        let folded = text.to_ascii_lowercase().replace('_', "-");
        Self::parse(&folded)
    }

    const fn bit(self) -> u8 {
        match self {
            Self::NetConnect => 1,
            Self::NetListen => 1 << 1,
            Self::FileRead => 1 << 2,
            Self::FileWrite => 1 << 3,
            Self::Process => 1 << 4,
            Self::Env => 1 << 5,
            Self::Foreign => 1 << 6,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A set of capabilities.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Capabilities(u8);

impl Capabilities {
    /// No capability: the set of a manifest without `capabilities`
    /// (D-2508).
    pub const NONE: Self = Self(0);

    /// Every capability: the set of the standard library, of a single file
    /// and of a REPL session (D-2500).
    pub const ALL: Self = {
        let mut bits = 0;
        let mut rest: &[Capability] = &Capability::ALL;
        while let [first, tail @ ..] = rest {
            bits |= first.bit();
            rest = tail;
        }
        Self(bits)
    };

    /// Only `capability`.
    #[must_use]
    pub const fn only(capability: Capability) -> Self {
        Self(capability.bit())
    }

    /// This set with `capability` added.
    #[must_use]
    pub const fn with(self, capability: Capability) -> Self {
        Self(self.0 | capability.bit())
    }

    /// Adds `capability`, and says whether it was new.
    pub const fn insert(&mut self, capability: Capability) -> bool {
        let new = !self.contains(capability);
        self.0 |= capability.bit();
        new
    }

    #[must_use]
    pub const fn contains(self, capability: Capability) -> bool {
        self.0 & capability.bit() != 0
    }

    /// Whether every capability of `self` is in `other`.
    #[must_use]
    pub const fn is_subset(self, other: Self) -> bool {
        self.0 & !other.0 == 0
    }

    /// The capabilities of `self` that `other` does not have.
    #[must_use]
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// The capabilities in either set.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The capabilities in the set, in the order §7.8 lists them.
    pub fn iter(self) -> impl Iterator<Item = Capability> {
        Capability::ALL
            .into_iter()
            .filter(move |c| self.contains(*c))
    }
}

impl FromIterator<Capability> for Capabilities {
    fn from_iter<I: IntoIterator<Item = Capability>>(iter: I) -> Self {
        iter.into_iter().fold(Self::NONE, Self::with)
    }
}

impl fmt::Display for Capabilities {
    /// As a manifest writes the set: `["file-read", "env"]`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[")?;
        for (i, capability) in self.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "\"{capability}\"")?;
        }
        f.write_str("]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The seven names of D-2497, each read back as itself.
    #[test]
    fn names_round_trip() {
        let names: Vec<&str> = Capability::ALL.iter().map(|c| c.as_str()).collect();
        assert_eq!(
            names,
            [
                "net-connect",
                "net-listen",
                "file-read",
                "file-write",
                "process",
                "env",
                "foreign"
            ]
        );
        for c in Capability::ALL {
            assert_eq!(Capability::parse(c.as_str()), Some(c));
        }
        assert_eq!(Capability::parse("net"), None);
        assert_eq!(Capability::parse("File-Read"), None);
        assert_eq!(Capability::near("File_Read"), Some(Capability::FileRead));
        assert_eq!(Capability::near("file"), None);
    }

    #[test]
    fn sets() {
        let read = Capabilities::only(Capability::FileRead);
        let both = read.with(Capability::Env);
        assert!(read.is_subset(both));
        assert!(!both.is_subset(read));
        assert_eq!(both.difference(read), Capabilities::only(Capability::Env));
        assert_eq!(both.to_string(), "[\"file-read\", \"env\"]");
        assert_eq!(Capabilities::ALL.iter().count(), 7);
        assert!(Capabilities::NONE.is_empty());
        let mut set = Capabilities::NONE;
        assert!(set.insert(Capability::Process));
        assert!(!set.insert(Capability::Process));
        assert_eq!(
            set.union(read).iter().collect::<Vec<_>>(),
            [Capability::FileRead, Capability::Process]
        );
    }
}
