//! Files that the server hands to workers, such as the STE dictionary PDF.

use std::sync::Arc;

use awm_core::JobError;
use awm_core::config::ArtifactsConfig;

use crate::Result;

/// Bytes per [`ArtifactChunk`](awm_proto::pb::ArtifactChunk).
pub const CHUNK_SIZE: usize = 1 << 20;

/// An artifact held in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub name: String,
    /// Lowercase hex BLAKE3 hash of `data`.
    pub blake3: String,
    pub data: Arc<[u8]>,
}

impl Artifact {
    pub fn new(name: impl Into<String>, data: impl Into<Arc<[u8]>>) -> Self {
        let data = data.into();
        Self {
            name: name.into(),
            blake3: blake3::hash(&data).to_hex().to_string(),
            data,
        }
    }
}

pub trait ArtifactStore: Send + Sync + 'static {
    /// The artifact called `name`; fails with
    /// [`ErrorCode::NotFound`](awm_core::ErrorCode::NotFound) when the server
    /// has none.
    fn get(&self, name: &str) -> Result<Arc<Artifact>>;
}

/// An [`ArtifactStore`] with the files named in the configuration.
pub struct FileArtifactStore {
    _private: (),
}

impl FileArtifactStore {
    /// Reads the configured files.
    pub fn load(config: &ArtifactsConfig) -> Result<Self> {
        let _ = config;
        Ok(Self { _private: () })
    }
}

impl ArtifactStore for FileArtifactStore {
    fn get(&self, _name: &str) -> Result<Arc<Artifact>> {
        Err(JobError::unimplemented("the artifact store"))
    }
}
