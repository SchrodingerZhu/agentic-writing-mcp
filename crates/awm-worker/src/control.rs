//! The local control socket; see [`awm_core::control`] for the protocol.

use std::io;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use awm_core::control::LocalStatus;
use awm_core::{JobError, NodeAction};

/// What the control socket acts on: the worker runtime.
#[async_trait]
pub trait ControlTarget: Send + Sync + 'static {
    async fn status(&self) -> LocalStatus;

    /// Applies `action` locally, persists the new state, and tells the server
    /// when connected.
    async fn apply(&self, action: NodeAction) -> Result<LocalStatus, JobError>;
}

/// Serves the control socket at `path` until the task is dropped. The socket
/// is accessible to the worker's user and group only.
pub async fn serve(path: &Path, target: Arc<dyn ControlTarget>) -> io::Result<()> {
    let _ = (path, target);
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the control socket is not implemented",
    ))
}
