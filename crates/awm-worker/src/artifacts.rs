//! Local copies of server artifacts, such as the STE dictionary PDF.

use std::path::{Path, PathBuf};

use awm_client::WorkerClient;
use awm_core::JobError;

/// Artifacts fetched from the server and kept in a cache directory with
/// mode 0600, verified by their BLAKE3 hash.
#[derive(Debug, Clone)]
pub struct ArtifactCache {
    dir: PathBuf,
}

impl ArtifactCache {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The bytes of artifact `name`: from a local file when one is given,
    /// such as a systemd credential, else from the cache when its hash matches
    /// the server's, else fetched from the server in chunks.
    pub async fn get(
        &self,
        client: &mut WorkerClient,
        name: &str,
        local: Option<&Path>,
    ) -> Result<Vec<u8>, JobError> {
        let _ = (client, name, local);
        Err(JobError::unimplemented("the artifact cache"))
    }
}
