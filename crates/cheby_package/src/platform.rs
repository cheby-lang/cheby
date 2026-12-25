//! The platforms that `cheby build --platform` names (§13.1, D-2475): an
//! operating system with an architecture.

use std::fmt;

/// A platform of the `native` target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Platform {
    MacosAarch64,
    LinuxX86_64,
    LinuxAarch64,
    WindowsX86_64,
    WindowsAarch64,
}

impl Platform {
    /// Every platform, in §13.1's order.
    pub const ALL: [Self; 5] = [
        Self::MacosAarch64,
        Self::LinuxX86_64,
        Self::LinuxAarch64,
        Self::WindowsX86_64,
        Self::WindowsAarch64,
    ];

    /// The platform that this build of `cheby` runs on, or `None` on another
    /// system, such as Linux without glibc.
    #[must_use]
    pub const fn host() -> Option<Self> {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Some(Self::MacosAarch64)
        } else if cfg!(all(
            target_os = "linux",
            target_env = "gnu",
            target_arch = "x86_64"
        )) {
            Some(Self::LinuxX86_64)
        } else if cfg!(all(
            target_os = "linux",
            target_env = "gnu",
            target_arch = "aarch64"
        )) {
            Some(Self::LinuxAarch64)
        } else if cfg!(all(windows, target_arch = "x86_64")) {
            Some(Self::WindowsX86_64)
        } else if cfg!(all(windows, target_arch = "aarch64")) {
            Some(Self::WindowsAarch64)
        } else {
            None
        }
    }

    /// The name that `--platform` takes.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::MacosAarch64 => "macos-aarch64",
            Self::LinuxX86_64 => "linux-x86_64",
            Self::LinuxAarch64 => "linux-aarch64",
            Self::WindowsX86_64 => "windows-x86_64",
            Self::WindowsAarch64 => "windows-aarch64",
        }
    }

    /// The Rust target triple of the platform's runtime and code.
    #[must_use]
    pub const fn triple(self) -> &'static str {
        match self {
            Self::MacosAarch64 => "aarch64-apple-darwin",
            Self::LinuxX86_64 => "x86_64-unknown-linux-gnu",
            Self::LinuxAarch64 => "aarch64-unknown-linux-gnu",
            Self::WindowsX86_64 => "x86_64-pc-windows-msvc",
            Self::WindowsAarch64 => "aarch64-pc-windows-msvc",
        }
    }

    /// The architecture and the system, as `std::env::consts` name them.
    #[must_use]
    pub const fn arch_and_os(self) -> (&'static str, &'static str) {
        match self {
            Self::MacosAarch64 => ("aarch64", "macos"),
            Self::LinuxX86_64 => ("x86_64", "linux"),
            Self::LinuxAarch64 => ("aarch64", "linux"),
            Self::WindowsX86_64 => ("x86_64", "windows"),
            Self::WindowsAarch64 => ("aarch64", "windows"),
        }
    }

    /// Whether the system is Windows.
    #[must_use]
    pub const fn is_windows(self) -> bool {
        matches!(self, Self::WindowsX86_64 | Self::WindowsAarch64)
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The five names, each an operating system with an architecture.
    // @decisions: D-2475
    #[test]
    fn platform_names() {
        let names = Platform::ALL.map(|platform| platform.to_string());
        assert_eq!(
            names,
            [
                "macos-aarch64",
                "linux-x86_64",
                "linux-aarch64",
                "windows-x86_64",
                "windows-aarch64"
            ]
        );
        for platform in Platform::ALL {
            let (arch, os) = platform.arch_and_os();
            assert_eq!(platform.name(), format!("{os}-{arch}"));
            assert!(platform.triple().starts_with(arch));
            assert_eq!(platform.is_windows(), os == "windows");
        }
        if let Some(host) = Platform::host() {
            let (arch, os) = host.arch_and_os();
            assert_eq!((arch, os), (std::env::consts::ARCH, std::env::consts::OS));
        }
    }
}
