# cheby-sql

A small SQL package over the system's SQLite. It is the git dependency of `docs/examples/030_shop_service` (D-1889): the harnesses make it a git repository with a fixed commit, and map `https://github.com/example/cheby-sql` to it.

Building it needs SQLite's header and library, such as `libsqlite3-dev` on Debian and Ubuntu. Windows has SQLite as `winsqlite3.dll`, and its SDK has the header and `winsqlite3.lib`: a copy of that file named `sqlite3.lib` in a directory of the variable `LIB` is the library, and `cargo xtask test` makes one. An edit changes the commit, so it needs a new `cheby.lock` in the example.
