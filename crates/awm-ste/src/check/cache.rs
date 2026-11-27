//! Results of document units, kept so that a revised document only checks
//! the paragraphs that changed.

use std::sync::Arc;

use foyer::{Cache, CacheBuilder, S3FifoConfig};

use super::rules::Finding;

/// A sentence of a unit, for the sentence statistics.
#[derive(Debug, Clone, PartialEq)]
pub struct SentenceSummary {
    pub start: usize,
    pub end: usize,
    pub words: usize,
    pub limit: usize,
}

/// The findings and the sentences of one unit, with offsets from the start
/// of the unit.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UnitResult {
    pub findings: Vec<Finding>,
    pub sentences: Vec<SentenceSummary>,
}

/// An in-memory S3-FIFO cache of unit results by the hash of the unit, the
/// dictionary, and the options.
pub struct UnitCache {
    inner: Cache<blake3::Hash, Arc<UnitResult>>,
}

impl UnitCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: CacheBuilder::new(capacity)
                .with_name("ste-units")
                .with_eviction_config(S3FifoConfig::default())
                .build(),
        }
    }

    pub fn get(&self, key: &blake3::Hash) -> Option<Arc<UnitResult>> {
        self.inner.get(key).map(|entry| Arc::clone(entry.value()))
    }

    pub fn insert(&self, key: blake3::Hash, value: Arc<UnitResult>) {
        self.inner.insert(key, value);
    }
}

#[cfg(test)]
impl UnitCache {
    pub fn len(&self) -> usize {
        self.inner.usage()
    }
}
