//! The records of a package's modules in the build cache.
//!
//! A module's record depends on its source, on the interfaces of the modules
//! that it imports, directly or not, and on the settings. So a build takes
//! the records of the modules that did not change from the cache, and then it
//! needs no checked body of them ([`crate::warm_keys`]). A release build
//! inlines across modules and keeps no record of one.

use std::collections::BTreeSet;

use cheby_iface::{Ice, ModuleId};
use cheby_js::record::Record;
use cheby_mir::MirOptions;

use super::records;
use crate::Cache;
use crate::cache::{BuildKind, Key, KeyKind, Settings};
use crate::frontend::Frontend;

/// The records that a build of a package finds in the cache and keeps there.
pub(crate) struct Memo<'a> {
    front: &'a Frontend,
    cache: Option<&'a Cache>,
    settings: Settings,
}

/// A record that the cache does not have: where it goes, if it has a key.
pub(crate) struct Missing<'a>(Option<(&'a Cache, Key)>);

impl Missing<'_> {
    /// Keeps `record`, which was made for this place, and gives it back.
    pub(crate) fn keep(self, record: Record) -> Record {
        if let Some((cache, key)) = self.0 {
            // A write that fails is skipped: the next command misses (D-1129).
            let payload = records::encode(std::slice::from_ref(&record));
            let _ = cache.store.put_record(&key, &payload);
        }
        record
    }
}

impl<'a> Memo<'a> {
    pub(crate) fn new(front: &'a Frontend, cache: Option<&'a Cache>, mir: MirOptions) -> Self {
        Self {
            front,
            cache: cache.filter(|_| mir.release.is_none()),
            settings: crate::borrowing::settings(BuildKind::Run, mir),
        }
    }

    /// The record `part` of `module`, which is named by all that it depends
    /// on besides the module: from the cache, or else from `make`.
    ///
    /// # Errors
    ///
    /// As `make`.
    pub(crate) fn record(
        &self,
        module: ModuleId,
        part: &str,
        make: impl FnOnce() -> Result<Record, Ice>,
    ) -> Result<Record, Ice> {
        match self.find(module, part)? {
            Ok(found) => Ok(found),
            Err(missing) => Ok(missing.keep(make()?)),
        }
    }

    /// The record `part` of `module` from the cache, or the place to keep it
    /// once it is made.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if `module` is not in the build.
    pub(crate) fn find(
        &self,
        module: ModuleId,
        part: &str,
    ) -> Result<Result<Record, Missing<'a>>, Ice> {
        let Some((cache, key)) = self.cache.zip(self.key(module, part)?) else {
            return Ok(Err(Missing(None)));
        };
        let found = cache
            .reads
            .then(|| cache.store.get_record(&key).ok().flatten())
            .flatten()
            .and_then(|bytes| records::decode(&bytes)?.pop());
        let path = self.front.modules.try_get(module)?.path.to_string();
        cache.log.record("code.js", &path, found.is_some());
        Ok(found.ok_or(Missing(Some((cache, key)))))
    }

    /// The key of the record `part` of `module`; `None` for a module without
    /// a front record.
    fn key(&self, module: ModuleId, part: &str) -> Result<Option<Key>, Ice> {
        let (Some(cache), Some(f2)) = (self.cache, self.front.warm_f2.get(&module)) else {
            return Ok(None);
        };
        let mut key = Key::builder(KeyKind::Code, cache.store.build_id())
            .str("js")
            .str(part)
            .hash(
                self.front
                    .proved(module)
                    .map_or(*f2, |digest| crate::proofs::identity(*f2, digest)),
            )
            .settings(&self.settings);
        for other in imported(self.front, module) {
            if crate::backend::is_std(self.front, other) {
                continue;
            }
            let path = self.front.modules.try_get(other)?.path.to_string();
            let interface = self.front.records.as_ref().and_then(|r| r.interface(&path));
            let Some(interface) = interface else {
                return Ok(None);
            };
            key = key.str(&path).hash(interface);
        }
        Ok(Some(key.finish()))
    }
}

/// The modules that `module` imports, directly or not.
pub(crate) fn imported(front: &Frontend, module: ModuleId) -> BTreeSet<ModuleId> {
    let mut all = BTreeSet::new();
    let mut work = vec![module];
    while let Some(module) = work.pop() {
        let targets = usize::try_from(module.as_u32())
            .ok()
            .and_then(|at| front.import_targets.get(at));
        for target in targets.into_iter().flatten().filter_map(|t| t.module()) {
            if all.insert(target) {
                work.push(target);
            }
        }
    }
    all
}
