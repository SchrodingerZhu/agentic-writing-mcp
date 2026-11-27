//! Downloading and converting models.
//!
//! Each model is fetched at its pinned revision into the cache directory,
//! converted to GGUF when a quantization is set, and recorded in a manifest
//! with the BLAKE3 hash of every file.

use std::path::{Path, PathBuf};

use awm_core::JobError;
use awm_core::config::ModelSpec;

use crate::executors::ProgressSink;

/// A model ready to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionedModel {
    pub spec: ModelSpec,
    /// The downloaded repository files.
    pub dir: PathBuf,
    /// The converted weights, when the spec sets a quantization.
    pub gguf: Option<PathBuf>,
}

pub struct Provisioner {
    cache_dir: PathBuf,
    hf_token_file: Option<PathBuf>,
}

impl Provisioner {
    pub fn new(cache_dir: &Path, hf_token_file: Option<&Path>) -> Self {
        Self {
            cache_dir: cache_dir.to_owned(),
            hf_token_file: hf_token_file.map(Path::to_owned),
        }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn hf_token_file(&self) -> Option<&Path> {
        self.hf_token_file.as_deref()
    }

    /// The model if it is provisioned and its files match the manifest.
    pub fn local(&self, spec: &ModelSpec) -> Result<Option<ProvisionedModel>, JobError> {
        let _ = spec;
        Err(unimplemented())
    }

    /// Downloads and converts the model unless it is provisioned already.
    pub async fn ensure(
        &self,
        spec: &ModelSpec,
        progress: &ProgressSink,
    ) -> Result<ProvisionedModel, JobError> {
        let _ = (spec, progress);
        Err(unimplemented())
    }
}

fn unimplemented() -> JobError {
    JobError::unimplemented("model provisioning")
}
