//! Cache of job results by [`CacheKey`].

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use awm_core::config::ResultCacheConfig;
use awm_core::{CacheKey, CacheStats, JobError, JobResult};
use foyer::{
    BlockEngineConfig, DeviceBuilder, FsDeviceBuilder, HybridCache, HybridCacheBuilder,
    HybridCachePolicy, RecoverMode, S3FifoConfig,
};

use crate::Result;

#[async_trait]
pub trait ResultCache: Send + Sync + 'static {
    /// The cached result for `key`; counts a hit or a miss.
    async fn get(&self, key: &CacheKey) -> Result<Option<JobResult>>;

    fn insert(&self, key: CacheKey, result: JobResult) -> Result<()>;

    /// Hits and misses since start-up.
    fn stats(&self) -> CacheStats;
}

/// Size of the disk tier's blocks; larger results are kept in memory only.
const BLOCK_SIZE: usize = 16 << 20;

/// A [`ResultCache`] in memory with a disk tier, evicting with S3-FIFO.
///
/// Results are stored as their JSON encoding. The cache key covers the
/// schema version, so an entry always decodes with the running version.
pub struct HybridResultCache {
    inner: HybridCache<String, Vec<u8>>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl HybridResultCache {
    /// Opens or creates the disk tier in `dir`, recovering the entries a
    /// previous run left there.
    pub async fn open(dir: &Path, config: &ResultCacheConfig) -> Result<Self> {
        std::fs::create_dir_all(dir)
            .map_err(|err| JobError::internal(format!("cannot create {}: {err}", dir.display())))?;
        let device = FsDeviceBuilder::new(dir)
            .with_capacity(byte_count(config.disk.bytes()))
            .build()
            .map_err(cache_error)?;
        let inner = HybridCacheBuilder::new()
            .with_name("results")
            // Results are expensive to recompute and rarely replaced, so they
            // go to disk right away and survive a crash.
            .with_policy(HybridCachePolicy::WriteOnInsertion)
            .memory(byte_count(config.memory.bytes()))
            .with_eviction_config(S3FifoConfig::default())
            .with_weighter(|key: &String, value: &Vec<u8>| key.len() + value.len())
            .storage()
            .with_engine_config(BlockEngineConfig::new(device).with_block_size(BLOCK_SIZE))
            .with_recover_mode(RecoverMode::Quiet)
            .build()
            .await
            .map_err(cache_error)?;
        Ok(Self {
            inner,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        })
    }

    /// Writes pending entries to disk.
    pub async fn close(&self) -> Result<()> {
        self.inner.close().await.map_err(cache_error)
    }
}

#[async_trait]
impl ResultCache for HybridResultCache {
    async fn get(&self, key: &CacheKey) -> Result<Option<JobResult>> {
        let entry = self.inner.get(key.as_str()).await.map_err(cache_error)?;
        let result = match entry {
            Some(entry) => match serde_json::from_slice(entry.value()) {
                Ok(result) => Some(result),
                Err(error) => {
                    tracing::warn!(%key, %error, "dropping undecodable cached result");
                    self.inner.remove(key.as_str());
                    None
                }
            },
            None => None,
        };
        let counter = if result.is_some() {
            &self.hits
        } else {
            &self.misses
        };
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(result)
    }

    fn insert(&self, key: CacheKey, result: JobResult) -> Result<()> {
        let json = serde_json::to_vec(&result)
            .map_err(|err| JobError::internal(format!("cannot encode result: {err}")))?;
        self.inner.insert(key.into(), json);
        Ok(())
    }

    fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
        }
    }
}

fn byte_count(bytes: u64) -> usize {
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

fn cache_error(error: foyer::Error) -> JobError {
    JobError::internal(format!("result cache: {error}"))
}

#[cfg(test)]
mod tests {
    use awm_core::config::ByteSize;
    use awm_core::report::{SentenceStats, SteReport};
    use awm_core::spec::{SteSpec, TextFormat, WritingType};
    use awm_core::{JobSpec, cache_key};

    use super::*;

    fn report() -> JobResult {
        JobResult::Ste(SteReport {
            writing: WritingType::Procedural,
            issues: vec![],
            rule_counts: vec![],
            sentences: SentenceStats::default(),
            compliant_share: 1.0,
        })
    }

    fn key(text: &str) -> CacheKey {
        let spec = JobSpec::Ste(SteSpec {
            text: text.into(),
            format: TextFormat::Plain,
            writing: WritingType::Auto,
            technical_nouns: vec![],
            technical_verbs: vec![],
        });
        cache_key(&spec, &[])
    }

    #[tokio::test]
    async fn survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let config = ResultCacheConfig {
            memory: ByteSize::mib(4),
            disk: ByteSize::mib(64),
        };
        let cache = HybridResultCache::open(dir.path(), &config).await.unwrap();
        assert_eq!(cache.get(&key("a")).await.unwrap(), None);
        cache.insert(key("a"), report()).unwrap();
        assert_eq!(cache.get(&key("a")).await.unwrap(), Some(report()));
        assert_eq!(cache.stats(), CacheStats { hits: 1, misses: 1 });
        cache.close().await.unwrap();
        drop(cache);

        let cache = HybridResultCache::open(dir.path(), &config).await.unwrap();
        assert_eq!(cache.get(&key("a")).await.unwrap(), Some(report()));
        assert_eq!(cache.get(&key("b")).await.unwrap(), None);
    }
}
