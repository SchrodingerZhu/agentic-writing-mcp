//! Local copies of server artifacts, such as the STE dictionary PDF, and of
//! data derived from them.

use std::fs::DirBuilder;
use std::io::{self, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use awm_client::WorkerClient;
use awm_core::{ErrorCode, JobError};
use awm_proto::pb;
use awm_proto::status_to_job_error;

/// Largest artifact the worker accepts.
const MAX_ARTIFACT_SIZE: u64 = 1 << 30;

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
        if let Some(path) = local {
            return tokio::fs::read(path).await.map_err(|err| {
                JobError::internal(format!("cannot read {}: {err}", path.display()))
            });
        }
        let path = self.dir.join(checked_name(name)?);
        let request = pb::FetchArtifactRequest {
            name: name.to_owned(),
        };
        let mut chunks = client
            .fetch_artifact(request)
            .await
            .map_err(|status| status_to_job_error(&status))?
            .into_inner();
        let first = chunks
            .message()
            .await
            .map_err(|status| status_to_job_error(&status))?
            .ok_or_else(|| corrupt(name, "the server sent no data"))?;
        let (total_size, hash) = (first.total_size, first.blake3.clone());
        if total_size > MAX_ARTIFACT_SIZE {
            return Err(corrupt(name, format!("its size {total_size} is too large")));
        }

        if let Some(data) = read_verified(path.clone(), hash.clone()).await? {
            tracing::debug!(name, blake3 = hash, "artifact is cached");
            return Ok(data);
        }

        tracing::info!(name, size = total_size, "fetching artifact");
        let mut data = Vec::with_capacity(total_size as usize);
        let mut next = Some(first);
        while let Some(chunk) = next {
            if chunk.total_size != total_size || chunk.blake3 != hash {
                return Err(corrupt(name, "its chunks disagree on size or hash"));
            }
            if chunk.offset != data.len() as u64 {
                return Err(corrupt(name, "a chunk is out of order"));
            }
            if data.len() as u64 + chunk.data.len() as u64 > total_size {
                return Err(corrupt(name, "it is longer than announced"));
            }
            data.extend_from_slice(&chunk.data);
            next = chunks
                .message()
                .await
                .map_err(|status| status_to_job_error(&status))?;
        }
        if data.len() as u64 != total_size {
            return Err(corrupt(name, "it is shorter than announced"));
        }
        if blake3::hash(&data).to_hex().as_str() != hash {
            return Err(corrupt(name, "its hash does not match"));
        }

        let cached = data.clone();
        spawn_io(move || write_private(&path, &cached)).await?;
        Ok(data)
    }

    /// Data derived from an artifact and stored under `key`, such as an
    /// index, if present.
    pub async fn read_derived(&self, key: &str) -> Result<Option<Vec<u8>>, JobError> {
        let path = self.derived_path(key)?;
        spawn_io(move || match std::fs::read(&path) {
            Ok(data) => Ok(Some(data)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        })
        .await
    }

    /// Stores derived data under `key`, replacing what was there.
    pub async fn write_derived(&self, key: &str, data: Vec<u8>) -> Result<(), JobError> {
        let path = self.derived_path(key)?;
        spawn_io(move || write_private(&path, &data)).await
    }

    fn derived_path(&self, key: &str) -> Result<PathBuf, JobError> {
        Ok(self.dir.join("derived").join(checked_name(key)?))
    }
}

/// Accepts names that are safe as file names in the cache directory.
fn checked_name(name: &str) -> Result<&str, JobError> {
    let valid = !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if valid {
        Ok(name)
    } else {
        Err(JobError::invalid_input(format!(
            "invalid artifact name {name:?}"
        )))
    }
}

fn corrupt(name: &str, why: impl std::fmt::Display) -> JobError {
    // A transfer may fail differently next time, so the error is retryable.
    JobError::new(
        ErrorCode::Unavailable,
        format!("artifact {name:?} from the server is unusable: {why}"),
    )
}

/// The cached file at `path` if its BLAKE3 hash is `hash`.
async fn read_verified(path: PathBuf, hash: String) -> Result<Option<Vec<u8>>, JobError> {
    spawn_io(move || {
        let data = match std::fs::read(&path) {
            Ok(data) => data,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        Ok((blake3::hash(&data).to_hex().as_str() == hash).then_some(data))
    })
    .await
}

async fn spawn_io<T: Send + 'static>(
    f: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, JobError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|err| JobError::internal(format!("file task failed: {err}")))?
        .map_err(|err| JobError::internal(err.to_string()))
}

/// Writes `data` to `path` atomically with mode 0600, creating missing parent
/// directories with mode 0700.
pub(crate) fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let context = |err: io::Error| io::Error::new(err.kind(), format!("{}: {err}", path.display()));
    let dir = path.parent().unwrap_or(Path::new("."));
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(context)?;
    // Temporary files are created with mode 0600.
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(context)?;
    file.write_all(data).map_err(context)?;
    file.as_file().sync_all().map_err(context)?;
    file.persist(path).map_err(|err| context(err.error))?;
    std::fs::File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(context)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn names_stay_in_the_cache_directory() {
        assert!(checked_name("ste-dictionary").is_ok());
        assert!(checked_name("index-v1.postcard").is_ok());
        for name in ["", "..", ".hidden", "a/b", "../x", "a b"] {
            assert!(checked_name(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn private_files_are_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/file");
        write_private(&path, b"one").unwrap();
        write_private(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
    }

    #[tokio::test]
    async fn derived_data_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::new(dir.path());
        assert_eq!(cache.read_derived("index").await.unwrap(), None);
        cache
            .write_derived("index", b"data".to_vec())
            .await
            .unwrap();
        assert_eq!(
            cache.read_derived("index").await.unwrap().as_deref(),
            Some(&b"data"[..])
        );
    }
}
