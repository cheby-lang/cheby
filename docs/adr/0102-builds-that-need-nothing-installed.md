---
status: accepted
date: 2026-12-19
log: D-2471
---

# Builds that need nothing installed

On each of the five native platforms, `cheby build` of a package without native code needs no C compiler, no linker, no Xcode command-line tools and no Visual Studio (D-2471). The toolchain carries what a link needs. The linker is one pinned `lld` executable, embedded in the `cheby` binary and written to the build cache on first use, as the runtime archive is (D-2472). The libraries a link names are stubs that the toolchain generates from the short list of names the runtime archive imports: stub shared libraries at the symbol versions of glibc 2.28 with start code on Linux, and a stub of `libSystem` on macOS (D-2473). On Windows they are a pinned set of Microsoft's libraries that the first build fetches (D-2479, ADR-0103).

Because every input of a link then comes from the toolchain, `cheby build --platform` builds for any of the five platforms from any of them (D-2475). The host's runtime archive and stubs are embedded, and another platform's are fetched on first use and checked against a pinned SHA-256 (D-2476). An executable is the same bytes whichever host builds it (D-2491).

D-088 planned a bundled linker because requiring MSVC on Windows is friction. The same holds elsewhere: a fresh Mac has no `cc` until the Xcode tools are installed, and a slim Linux image has none at all, while `cheby run` works on both. Cheby's own objects import only runtime functions and foreign symbols (D-913), so the stubs are a pinned list that a check compares with the archive (D-1113), not a copy of a C library.

The recommendation was builds for the host only in v1, with builds for other platforms as the first addition after 1.0. The user chose both.

## Considered options

- Self-contained on Windows only: it answers D-088's stated reason and is the smallest, but macOS and Linux keep a second link path through `cc` for ever.
- lld's libraries linked into `cheby`: one process and one file, at the cost of LLVM built from source for five hosts, C++ in a Rust workspace and no maintained Rust binding.
- `lld` beside `cheby` in the release archive: the simplest, but two files, against D-031, and `cargo install` cannot carry it.
- wild, or a linker of our own: wild writes neither Mach-O nor COFF, and the inputs include Rust and C objects, so a subset linker is not enough (D-261).
- Static musl on Linux: no stubs and executables for every Linux, but no dynamic libraries for packages and another C library than `cheby run` uses. It was the user's first answer and was withdrawn.
- `std`'s compiled code in every pack (D-256): measured at about 0.4 s saved once per toolchain version, so `std` stays compiled on first use (D-2478).

## Consequences

- The `cc` link line is deleted once `lld` links all five platforms (D-2474). A package with native code still needs the host's C compiler, and it cannot be built for another platform in v1 (D-2477).
- `lld`'s size inside `cheby` is an estimate of 10 to 15 MB. Above 20 MB the decision returns to the user.
- The stubs must carry the right symbol versions, and Linux executables get start code from the toolchain. Both are new risk that the system's `cc` carried before.
- A release builds five packs before any `cheby`, since each binary holds the checksums of the others' packs.
- Same bytes from every host makes any host-dependent detail of code generation or of `lld` a bug to find before M6's exit.
