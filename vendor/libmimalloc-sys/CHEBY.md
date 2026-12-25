# libmimalloc-sys 0.1.49, patched

A copy of [`libmimalloc-sys`](https://crates.io/crates/libmimalloc-sys) 0.1.49, as published,
which the workspace uses through `[patch.crates-io]` (D-2143, D-2144). It differs from the published crate
in three places.

`build.rs` builds mimalloc with `MI_MAX_ALIGN_SIZE=8`. With mimalloc's default of 16, every request
of three, five or seven words takes the next even size class. A Cheby object needs only word
alignment (`abi::OBJECT_ALIGN`), and a request with a larger alignment reaches
`mi_malloc_aligned` (D-1790). With 8, a 24-byte object takes a 24-byte block instead of a 32-byte
one.

`c_src/mimalloc/v3/src/bitmap.c`, in `mi_bbitmap_try_find_and_clear_generic`: the first block
taken from a chunk without a size bin gives the chunk its bin wherever the block starts, not only
at the chunk's first slice. An arena is split into chunks of 32 MiB, and a search for a small page
looks at the chunks of the small bin before the chunks without a bin. The first chunk of an arena
starts with the arena's own data, so no block ever starts at its first slice and it never got a
bin. Once a second chunk held a small page, new small pages went to the fresh memory of that
chunk, and the pages a large free emptied in the first chunk stayed unused but resident.

On Windows, `build.rs` compiles mimalloc with `/MT` and `/Zl`, so the object calls the functions of
the C runtime by their plain names and asks for no library. The runtime archive then links with the
static C runtime in an executable, and with the dynamic one in `cheby` (D-3161). The source is also
compiled without `std::get_new_handler`, the one name it took from the C++ library, for a `new` that
Cheby never calls.

To upgrade: copy the new published crate over this directory, without `.cargo-ok`,
`.cargo_vcs_info.json` and `Cargo.lock`, then make the three changes again, unless mimalloc has
fixed the second. `cheby_rt_exe`'s `tests/mimalloc.rs` fails if one of the first two is missing, and
`tests/archive.rs` fails on Windows if the third is.
