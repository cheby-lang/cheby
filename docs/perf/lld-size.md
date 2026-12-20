# The bundled `lld`: its size (L0)

M6's package L0 measures the `lld` that `cheby` embeds (D-2472): a static `lld` with LLVM's x86-64 and aarch64 targets, its size raw and compressed. D-2472 set 20 MB inside `cheby` as the line above which the lane stops for the user's decision. D-2598 records the choice that follows from these numbers.

> **The pinned build comes to an estimated 21 to 25 MB inside `cheby`, above 20 MB.** By D-2472 the lane stops here for the user. The user was not available when L0 ran, so L1 went on with this build, and the size and the ways to shrink it wait for the user at CP1.

## Result

The pinned build, `cargo xtask lld` at LLVM 23.1.8 (D-2598), had not finished on the development machine when L1 was committed: the machine was shared by five builds, and LLVM's `lld` with its libraries is about 2,000 C++ files. Its size is estimated from LLVM's release `lld` below:

| Pinned `lld`, Linux x86-64 | Estimate     |
| -------------------------- | ------------ |
| Stripped                   | 85 to 100 MB |
| zstd 19, inside `cheby`    | 21 to 25 MB  |

The estimate takes the 46.3 MB of the release binary's symbols that belong to the other targets out of its 145 MB, and divides by the release binary's ratio at level 19, 4.1. The release workflow's job `lld` measures it on every host: `cargo xtask lld` prints the size it built.

## L1's check: a `cheby` with the feature

With the pinned build still running, L1 checked the feature with LLVM's release `lld` in its place, 145 MB stripped, built into a development `cheby` with `CHEBY_BUNDLE_LLD` (D-2599):

| What                                      | Measured                                                |
| ----------------------------------------- | ------------------------------------------------------- |
| The frame the build script wrote          | 35,173,662 bytes, zstd level 19                         |
| `cheby` without and with `bundled-linker` | 250,435,672 and 284,500,632 bytes (dev)                 |
| First `cheby build` of 001 on a cache     | writes `v1/linker/<hash>/ld.lld`, mode 0755             |
| The executable's `.comment`               | `Linker: LLD 23.1.8`                                    |
| `cc`'s child, from `strace`               | `lld/ld`, the link to the cache's file                  |
| Second build                              | nothing written under `v1/linker/`, the same executable |

`cheby` grows by about the frame's size: the two binaries come from two development builds. The first build after a fresh cache took 13.5 s and the next 1.1 s, on a machine with a load average of 95 on 8 cores, where `zstd -d` alone took 5 s for the same frame: `ruzstd` at the development profile's `opt-level` 1 decodes at roughly a third of C zstd's speed there. A release `cheby` decodes it once per cache.

## Candidates

Measured on Linux x86-64 (Ubuntu, glibc 2.42) on 2026-12-20. "Stripped" is `strip` with its defaults. A zstd column is one frame of `zstd -<level>`, single-threaded. Sizes are in bytes, and MB is 10^6 bytes.

| Candidate                                    | Raw         | Stripped    | zstd 3     | zstd 12    | zstd 19    | xz 6       |
| -------------------------------------------- | ----------- | ----------- | ---------- | ---------- | ---------- | ---------- |
| rustup's `rust-lld`, Rust 1.100 (LLD 23.1.5) | 11,880,816  | 7,652,048   | 2,198,890  | 1,954,385  | 1,773,586  | 1,641,824  |
| its `libLLVM.so.23.1-rust-1.100.0-stable`    | 208,242,288 | 184,225,504 | 61,957,662 | 54,378,263 | –          | –          |
| LLVM 23.1.8's release `lld`, every target    | 213,135,232 | 145,022,128 | 45,838,076 | 40,226,430 | 35,171,615 | 32,222,372 |

Level 19 took 46 s for `rust-lld` and 485 s for the release `lld` on a machine that four other builds shared, so the times say little except that level 19 is slow. Decoding a frame of level 19 is as fast as one of level 3.

What each one links dynamically, from `readelf -d`:

- `rust-lld`: `libLLVM.so.23.1-rust-1.100.0-stable` through the `RUNPATH` `$ORIGIN/../../../`, and `libz`, `libgcc_s`, `libm`, `libc`. It is a full `lld` with every driver, but only beside rustup's `libLLVM`: 1.8 MB plus 54 MB compressed, the size of everything LLVM is, and a file that cannot be copied alone.
- LLVM's release `lld`: LLVM linked in, but `libstdc++`, `libz`, `libgcc_s`, `libm` and `libc` dynamic, with symbols of glibc up to 2.34, so it does not run on RHEL 8 (D-2119). It holds every target of LLVM, and the release has binaries for Linux on both architectures and Windows on aarch64, not for macOS on aarch64 or Windows on x86-64 as a tarball.
- The pinned build: LLVM and `libstdc++` linked in, with only `libm`, `libc` and the loader dynamic, to be read from the build.

Licences: LLVM and `lld` are under the Apache License 2.0 with LLVM's exception, which `deny.toml` and `dist/about.toml` already accept. A binary distribution carries the licence's text, so `cargo xtask dist --lld` appends lld's `LICENSE.TXT` to `THIRD-PARTY-LICENSES` (D-2603). The static `libstdc++` is under the GCC Runtime Library Exception, which allows it in any program.

## Where the size comes from

LLVM's release `lld` names its symbols, so `nm -C -S` shows what each target adds. Of the 136.5 MB that its symbols cover, 46.3 MB name one of the targets other than X86 and AArch64 (AMDGPU alone 19.4 MB, RISC-V 7.4 MB, Hexagon 4.5 MB), X86 6.2 MB and AArch64 5.4 MB, and 78.7 MB name no target: LLVM's optimizer, its code generator and `lld` itself. The two targets leave the 78.7 MB, since `lld` links bitcode through LTO, which runs LLVM's whole pipeline and both code generators. `cheby` never gives `lld` bitcode.

So the ways to shrink it are, from the least work to the most:

1. `MinSizeRel` in place of `Release` (`-Os`), usually a fifth to a quarter smaller for LLVM's code, with a slower linker.
2. Identical code folding and LTO of the `lld` build itself, a few percent more.
3. An `lld` without its LTO support: a patch to `lld` that removes `lld/Common`'s and each driver's LTO code and with it the optimizer and the code generators. It would cut most of the 78.7 MB, at the cost of a patch to carry on every LLVM update.

## How to reproduce

```sh
cargo xtask lld                     # target/lld/<host target>/lld, about an hour on four cores
strip -o /tmp/lld target/lld/x86_64-unknown-linux-gnu/lld   # already stripped at the link
zstd -19 -T1 -c target/lld/x86_64-unknown-linux-gnu/lld | wc -c
```
