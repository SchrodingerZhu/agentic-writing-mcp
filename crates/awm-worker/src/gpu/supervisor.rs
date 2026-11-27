//! A supervised `llama-server` process on loopback.

use std::path::PathBuf;

use async_trait::async_trait;
use awm_core::JobError;

use super::{Backend, BackendMemory, Health};

/// How to run `llama-server` for one model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlamaServerOptions {
    /// The executable.
    pub binary: PathBuf,
    /// The GGUF file.
    pub model: PathBuf,
    /// Context length per slot, in tokens.
    pub slot_context: u32,
    /// Number of slots, that is, of concurrent requests.
    pub slots: u32,
    /// Host memory for the prompt cache, in MiB.
    pub cache_ram_mib: Option<u32>,
    /// Directory where slots save their prompt cache.
    pub slot_save_dir: PathBuf,
    /// Further arguments, such as backend-specific flags.
    pub extra_args: Vec<String>,
}

/// A [`Backend`] that runs `llama-server` on a free loopback port with a
/// random API key, and restarts it when it exits unexpectedly.
pub struct LlamaServer {
    name: String,
    options: LlamaServerOptions,
    required_memory: u64,
}

impl LlamaServer {
    pub fn new(name: String, options: LlamaServerOptions, required_memory: u64) -> Self {
        Self {
            name,
            options,
            required_memory,
        }
    }

    pub fn options(&self) -> &LlamaServerOptions {
        &self.options
    }

    /// A client for the running server, or `None` while it is not ready.
    pub fn client(&self) -> Option<awm_review::client::LlamaServerClient> {
        None
    }
}

#[async_trait]
impl Backend for LlamaServer {
    fn name(&self) -> &str {
        &self.name
    }

    async fn start(&self) -> Result<(), JobError> {
        Err(unimplemented())
    }

    async fn stop(&self) -> Result<(), JobError> {
        Err(unimplemented())
    }

    async fn health(&self) -> Health {
        Health::Stopped
    }

    fn memory(&self) -> BackendMemory {
        BackendMemory {
            used: 0,
            required: self.required_memory,
        }
    }
}

fn unimplemented() -> JobError {
    JobError::unimplemented("the llama-server supervisor")
}
