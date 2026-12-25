---
status: accepted; refined by D-3240
date: 2026-11-30
log: D-2114
---

# One binary from GitHub Releases

The toolchain is distributed as one `cheby` binary per platform, in an archive on the repository's GitHub Releases. The runtime archive that `cheby build` links is embedded in that binary (D-2115). Asset names hold no version, so these URLs never change:

```sh
curl -fsSL https://github.com/cheby-lang/cheby/releases/latest/download/install.sh | sh
```

`install.sh` and `cheby self update` read `version.txt`, `SHA256SUMS` and `cheby-<target>.tar.gz` from `releases/latest/download/`, from `releases/download/nightly/` or from `releases/download/v<version>/`. Once people run these, the names, the layout of the archive and `~/.cheby/bin` are a contract: a release that changes them breaks every installed `cheby self update` and every copy of the command above.

## Considered options

- Archives on GitHub Releases, built by `cargo xtask dist`, with unversioned names: chosen.
- cargo-dist: installers and a Homebrew formula for free, but its generated workflow would carry the two-stage build and the path remapping as hooks.
- Versioned asset names: self-describing files, but finding the newest needs GitHub's API, JSON and its rate limit.
- The runtime archive beside the binary in the archive: no nested build, but two files to keep together, against D-931, and `cargo install` stays broken.

## Consequences

- Moving off GitHub Releases later needs a release whose `install.sh` and `cheby self update` know the new place, and old binaries keep asking the old one.
- `cheby self update` runs `curl` and `tar` from `PATH`, as `cheby build` runs `cc` and fetching runs `git`.
- Windows joins with `install.ps1` and a `.zip`, under the same names.
