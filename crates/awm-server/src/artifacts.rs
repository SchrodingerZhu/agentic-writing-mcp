//! Files that the server hands to workers, such as the STE dictionary PDF.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use awm_core::config::ArtifactsConfig;
use awm_core::{ErrorCode, JobError, STE_DICTIONARY_ARTIFACT};
use awm_proto::pb;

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

    /// The artifact as a sequence of chunks of at most [`CHUNK_SIZE`] bytes.
    /// An empty artifact is one empty chunk, so the receiver still learns
    /// its size and hash.
    pub fn chunks(self: Arc<Self>) -> impl Iterator<Item = pb::ArtifactChunk> + Send + 'static {
        let count = self.data.len().div_ceil(CHUNK_SIZE).max(1);
        (0..count).map(move |index| {
            let start = index * CHUNK_SIZE;
            let end = (start + CHUNK_SIZE).min(self.data.len());
            pb::ArtifactChunk {
                total_size: self.data.len() as u64,
                blake3: self.blake3.clone(),
                offset: start as u64,
                data: self.data[start..end].to_vec(),
            }
        })
    }
}

pub trait ArtifactStore: Send + Sync + 'static {
    /// The artifact called `name`; fails with
    /// [`ErrorCode::NotFound`](awm_core::ErrorCode::NotFound) when the server
    /// has none.
    fn get(&self, name: &str) -> Result<Arc<Artifact>>;
}

/// An [`ArtifactStore`] with the files named in the configuration, read once
/// at start-up.
#[derive(Debug, Default)]
pub struct FileArtifactStore {
    artifacts: HashMap<String, Arc<Artifact>>,
}

impl FileArtifactStore {
    /// Reads the configured files. A file that is not configured is looked
    /// up by its artifact name in `credentials`, the directory of systemd
    /// credentials (`$CREDENTIALS_DIRECTORY`), and left out if absent there.
    pub fn load(config: &ArtifactsConfig, credentials: Option<&Path>) -> Result<Self> {
        let mut store = Self::default();
        let ste = config.ste_dictionary.clone().or_else(|| {
            credentials
                .map(|dir| dir.join(STE_DICTIONARY_ARTIFACT))
                .filter(|path| path.exists())
        });
        match ste {
            Some(path) => store.add(STE_DICTIONARY_ARTIFACT, &path)?,
            None => tracing::warn!(
                "no STE dictionary configured; STE jobs fail on workers without a local copy"
            ),
        }
        Ok(store)
    }

    fn add(&mut self, name: &str, path: &Path) -> Result<()> {
        let data = std::fs::read(path)
            .map_err(|err| JobError::internal(format!("cannot read {}: {err}", path.display())))?;
        let artifact = Artifact::new(name, data);
        tracing::info!(
            name,
            path = %path.display(),
            bytes = artifact.data.len(),
            blake3 = %artifact.blake3,
            "loaded artifact"
        );
        self.artifacts.insert(name.to_owned(), Arc::new(artifact));
        Ok(())
    }
}

impl ArtifactStore for FileArtifactStore {
    fn get(&self, name: &str) -> Result<Arc<Artifact>> {
        self.artifacts.get(name).cloned().ok_or_else(|| {
            JobError::new(
                ErrorCode::NotFound,
                format!("the server has no artifact {name:?}"),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_from_credentials_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(STE_DICTIONARY_ARTIFACT), b"%PDF").unwrap();
        let store = FileArtifactStore::load(&ArtifactsConfig::default(), Some(dir.path())).unwrap();
        let artifact = store.get(STE_DICTIONARY_ARTIFACT).unwrap();
        assert_eq!(&*artifact.data, b"%PDF");
        assert_eq!(artifact.blake3, blake3::hash(b"%PDF").to_hex().as_str());

        let empty = FileArtifactStore::load(&ArtifactsConfig::default(), None).unwrap();
        let err = empty.get(STE_DICTIONARY_ARTIFACT).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
    }

    #[test]
    fn chunks_cover_the_data() {
        let data: Vec<u8> = (0..CHUNK_SIZE * 2 + 5).map(|i| i as u8).collect();
        let chunks: Vec<_> = Arc::new(Artifact::new("a", data.clone()))
            .chunks()
            .collect();
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[2].offset, 2 * CHUNK_SIZE as u64);
        let joined: Vec<u8> = chunks.iter().flat_map(|c| c.data.clone()).collect();
        assert_eq!(joined, data);

        let empty: Vec<_> = Arc::new(Artifact::new("e", Vec::new())).chunks().collect();
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].total_size, 0);
    }
}
