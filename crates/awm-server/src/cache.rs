//! Cache of job results by [`CacheKey`].

use std::path::Path;

use async_trait::async_trait;
use awm_core::config::ResultCacheConfig;
use awm_core::{CacheKey, CacheStats, JobError, JobResult};

use crate::Result;

#[async_trait]
pub trait ResultCache: Send + Sync + 'static {
    /// The cached result for `key`; counts a hit or a miss.
    async fn get(&self, key: &CacheKey) -> Result<Option<JobResult>>;

    fn insert(&self, key: CacheKey, result: JobResult) -> Result<()>;

    /// Hits and misses since start-up.
    fn stats(&self) -> CacheStats;
}

/// A [`ResultCache`] in memory with a disk tier, evicting with S3-FIFO.
pub struct HybridResultCache {
    _private: (),
}

impl HybridResultCache {
    /// Opens or creates the disk tier in `dir`.
    pub async fn open(dir: &Path, config: &ResultCacheConfig) -> Result<Self> {
        let _ = (dir, config);
        Ok(Self { _private: () })
    }
}

#[async_trait]
impl ResultCache for HybridResultCache {
    async fn get(&self, _key: &CacheKey) -> Result<Option<JobResult>> {
        Err(unimplemented())
    }

    fn insert(&self, _key: CacheKey, _result: JobResult) -> Result<()> {
        Err(unimplemented())
    }

    fn stats(&self) -> CacheStats {
        CacheStats::default()
    }
}

fn unimplemented() -> JobError {
    JobError::unimplemented("the result cache")
}
