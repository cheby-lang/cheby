---
status: accepted
date: 2026-12-19
log: D-2479
---

# The MSVC ABI with fetched libraries

On Windows, `cheby.exe`, the runtime archive and the executables that `cheby build` writes use the MSVC ABI: `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` (D-2479). Executables link the C runtime statically, so they run on a Windows with no redistributable installed. The libraries of Microsoft that a link needs are a pinned set. The first build for a Windows platform fetches them, on any host, and keeps them in the build cache. A link never uses an installed Visual Studio. The user accepts Microsoft's licence once, at a prompt on a terminal or through an environment variable in scripts, and the acceptance is recorded beside the files.

Debug info on Windows is CodeView in a PDB beside the executable, and a Windows executable carries no DWARF (D-2480).

A build must need nothing installed (D-2471, ADR-0102), and the licence of MSVC's static runtime does not let another toolchain ship it. So with the MSVC ABI the libraries cannot be inside the toolchain: they are either installed by the user or fetched from Microsoft. Fetching one pinned set keeps one path on every host, gives the same bytes on every machine (D-264) and serves builds from macOS and Linux.

The recommendation was `*-pc-windows-gnullvm`, whose mingw-w64 libraries over the Universal C Runtime may be shipped inside the toolchain, with DWARF as the one debug format. The user chose the MSVC ABI: these are Rust's tier-1 Windows targets, it is the ABI of most Windows libraries, and Windows's own debuggers and profilers read PDB.

## Considered options

- `*-pc-windows-gnullvm` with everything shipped: nothing to fetch and no licence step, but Rust ranks it tier 2 with host tools, and Visual Studio and WinDbg read little of its DWARF.
- The MSVC ABI with the user's installed Build Tools: no download, but the install that D-088 wanted gone.
- Installed tools when found, the fetched set otherwise: no prompt for Visual Studio users, but two paths, and the installed version becomes an input of the build.
- An explicit command as the only way to fetch: `cheby build` never prompts or downloads, at the cost of one more command before the first Windows build.

## Consequences

- `cheby build` has a licence step, and without the acceptance it is a tool error. The terms of that licence for organizations were not established in the session.
- Which of Microsoft's packages hold the libraries, and whether they unpack and link on every host, is not known yet. A spike answers it before the Windows lane relies on it.
- CodeView is a second debug-info writer beside the DWARF one, and full debug info is kept right in both (D-2481).
- A package's C code on Windows needs `clang-cl` or `cl` on `PATH`, with its own headers (D-2477).
- D-184's "DWARF on every platform" ends for Windows.
