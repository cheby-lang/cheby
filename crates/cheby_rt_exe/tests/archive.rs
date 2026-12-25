//! The runtime archive defines every symbol generated code may name
//! (D-932) and the runtime ID's symbol (D-930), as global definitions a
//! linker finds by name.
//!
//! The test reads `libcheby_rt_exe.a`, on Windows `cheby_rt_exe.lib`, from
//! the profile directory of its own target directory, where `cargo build -p cheby_rt_exe` writes it. A
//! missing archive fails the test, never skips it (D-929).

#[cfg(test)]
mod archive {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use cheby_runtime::abi;
    use object::read::archive::ArchiveFile;
    use object::{BinaryFormat, Object as _, ObjectSymbol as _};

    /// The archive's path: `target/<profile>/libcheby_rt_exe.a`. The test
    /// runs from `target/<profile>/deps/`, or from under
    /// `target/<profile>/build/` in the layout of cargo 1.100.
    fn archive_path() -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let profile = exe
            .ancestors()
            .find(|p| p.file_name().is_some_and(|n| n == "deps" || n == "build"))
            .and_then(std::path::Path::parent)
            .unwrap();
        profile.join(if cfg!(windows) {
            "cheby_rt_exe.lib"
        } else {
            "libcheby_rt_exe.a"
        })
    }

    /// Every defined global symbol of every object in the archive, with
    /// the number of its definitions; Mach-O's leading underscore removed.
    fn defined_globals(bytes: &[u8]) -> BTreeMap<String, usize> {
        let archive = ArchiveFile::parse(bytes).unwrap();
        let mut out = BTreeMap::new();
        let mut objects = 0_usize;
        for member in archive.members() {
            let member = member.unwrap();
            let data = member.data(bytes).unwrap();
            let Ok(file) = object::File::parse(data) else {
                continue;
            };
            objects = objects.saturating_add(1);
            let macho = file.format() == BinaryFormat::MachO;
            for symbol in file.symbols() {
                if !symbol.is_definition() || !symbol.is_global() {
                    continue;
                }
                let Ok(name) = symbol.name() else {
                    continue;
                };
                let name = if macho {
                    name.strip_prefix('_').unwrap_or(name)
                } else {
                    name
                };
                let count = out.entry(name.to_owned()).or_insert(0_usize);
                *count = count.saturating_add(1);
            }
        }
        assert!(objects > 0, "the archive holds no object file");
        out
    }

    #[test]
    fn the_archive_defines_every_runtime_symbol() {
        let path = archive_path();
        let bytes = std::fs::read(&path).unwrap_or_else(|error| {
            panic!(
                "cannot read the runtime archive {} ({error}); \
                 run `cargo build -p cheby_rt_exe` with this profile first (D-929)",
                path.display()
            )
        });
        let defined = defined_globals(&bytes);
        let missing: Vec<&str> = cheby_runtime::symbols()
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| !defined.contains_key(*name))
            .collect();
        assert!(
            missing.is_empty(),
            "the archive {} does not define these names of `symbols()` (D-932): {missing:?}",
            path.display()
        );
        assert_eq!(
            defined.get(abi::sym::RUNTIME_ID_SYMBOL),
            Some(&1),
            "the archive {} must define `{}` once (D-930); is it stale? \
             run `cargo build -p cheby_rt_exe`",
            path.display(),
            abi::sym::RUNTIME_ID_SYMBOL
        );
        // No other runtime ID's symbol: the archive comes from one runtime.
        let ids: Vec<&String> = defined
            .keys()
            .filter(|name| name.starts_with("cheby_rt_id$"))
            .collect();
        assert_eq!(ids, [abi::sym::RUNTIME_ID_SYMBOL]);
        // The entry an executable's `main` calls (D-925).
        assert!(defined.contains_key("cheby_rt_main"));
    }

    /// The archive's C code links with the static C runtime of an
    /// executable (D-3161): no function of a C runtime is an import, whose
    /// names start with a small letter or `_`, unlike those of the system,
    /// and nothing of the C++ library is missing.
    // @decisions: D-3161
    #[test]
    #[cfg(windows)]
    fn the_archive_takes_no_c_runtime_from_a_dll() {
        let bytes = std::fs::read(archive_path()).unwrap();
        let archive = ArchiveFile::parse(&*bytes).unwrap();
        let mut undefined = std::collections::BTreeSet::new();
        let mut imported = std::collections::BTreeSet::new();
        for member in archive.members() {
            let data = member.unwrap().data(&*bytes).unwrap();
            // The archive brings the imports that the runtime itself declares,
            // such as those of the sockets.
            if let Ok(import) = object::read::coff::ImportFile::parse(data) {
                let symbol = String::from_utf8_lossy(import.symbol()).into_owned();
                imported.insert(format!("__imp_{symbol}"));
                continue;
            }
            let Ok(file) = object::File::parse(data) else {
                continue;
            };
            undefined.extend(
                file.symbols()
                    .filter(object::ObjectSymbol::is_undefined)
                    .map(|symbol| symbol.name().unwrap().to_owned()),
            );
        }
        for name in defined_globals(&bytes).keys() {
            undefined.remove(name);
        }
        // `__imp_accept` is one of theirs, and `__imp_malloc` would be wrong.
        assert!(imported.contains("__imp_accept"), "{imported:?}");
        let wrong: Vec<&String> = undefined
            .difference(&imported)
            // A function of `kernel32.dll` in spite of its small letter.
            .filter(|name| *name != "__imp_lstrlenW")
            .filter(|name| {
                let import = name.strip_prefix("__imp_");
                import.is_some_and(|n| n.starts_with(|c: char| c == '_' || c.is_ascii_lowercase()))
                    || name.contains("@std@@")
            })
            .collect();
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}
