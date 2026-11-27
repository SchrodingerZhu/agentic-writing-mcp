//! The local control socket; see [`awm_core::control`] for the protocol.

use std::ffi::CString;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use awm_core::control::{ControlRequest, ControlResponse, LocalStatus};
use awm_core::{ErrorCode, JobError, NodeAction};
use nix::unistd::{Gid, Uid, User, getegid, geteuid, getgrouplist};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::UCred;
use tokio::net::{UnixListener, UnixStream};

/// Longest request line accepted.
const MAX_REQUEST: u64 = 64 << 10;
/// Time a client has to send its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Pause after a failed accept.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// What the control socket acts on: the worker runtime.
#[async_trait]
pub trait ControlTarget: Send + Sync + 'static {
    async fn status(&self) -> LocalStatus;

    /// Applies `action` locally, persists the new state, and tells the server
    /// when connected.
    async fn apply(&self, action: NodeAction) -> Result<LocalStatus, JobError>;
}

/// A bound control socket. Dropping it removes the socket file.
#[derive(Debug)]
pub struct ControlSocket {
    listener: UnixListener,
    path: PathBuf,
}

impl ControlSocket {
    /// Binds the socket at `path`, replacing a stale socket file, and makes
    /// it accessible to the worker's user and group only.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let context =
            |err: io::Error| io::Error::new(err.kind(), format!("{}: {err}", path.display()));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(context)?;
        }
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_socket() => {
                std::fs::remove_file(path).map_err(context)?
            }
            Ok(_) => {
                return Err(context(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "exists and is not a socket",
                )));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(context(err)),
        }
        let listener = UnixListener::bind(path).map_err(context)?;
        // Peers are checked on every connection as well, so the short window
        // before the mode applies grants nothing.
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660)).map_err(context)?;
        Ok(Self {
            listener,
            path: path.to_owned(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Serves requests until the future is dropped. Each connection carries
    /// one request from root, the worker's user, or a member of the worker's
    /// group.
    pub async fn serve(self, target: Arc<dyn ControlTarget>) {
        loop {
            let stream = match self.listener.accept().await {
                Ok((stream, _)) => stream,
                Err(error) => {
                    // For example out of file descriptors; try again shortly.
                    tracing::warn!(%error, "cannot accept a control connection");
                    tokio::time::sleep(ACCEPT_RETRY).await;
                    continue;
                }
            };
            let target = target.clone();
            tokio::spawn(async move {
                if let Err(error) = handle(stream, target.as_ref()).await {
                    tracing::debug!(%error, "control connection failed");
                }
            });
        }
    }
}

impl Drop for ControlSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Binds the socket at `path` and serves it until the future is dropped.
pub async fn serve(path: &Path, target: Arc<dyn ControlTarget>) -> io::Result<()> {
    ControlSocket::bind(path)?.serve(target).await;
    Ok(())
}

async fn handle(stream: UnixStream, target: &dyn ControlTarget) -> io::Result<()> {
    let peer = stream.peer_cred()?;
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    let mut reader = BufReader::new(read.take(MAX_REQUEST));
    tokio::time::timeout(REQUEST_TIMEOUT, reader.read_line(&mut line))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no request"))??;

    let response = if !authorized(peer).await {
        tracing::warn!(uid = peer.uid(), "refused a control request");
        ControlResponse::Error(JobError::new(
            ErrorCode::PermissionDenied,
            "only root, the worker's user and members of its group may control the worker",
        ))
    } else {
        match serde_json::from_str::<ControlRequest>(&line) {
            Ok(ControlRequest::Status) => ControlResponse::Status(target.status().await),
            Ok(ControlRequest::Apply { action }) => {
                tracing::info!(uid = peer.uid(), ?action, "control request");
                match target.apply(action).await {
                    Ok(status) => ControlResponse::Status(status),
                    Err(error) => ControlResponse::Error(error),
                }
            }
            Err(err) => ControlResponse::Error(JobError::invalid_input(format!(
                "invalid control request: {err}"
            ))),
        }
    };

    let mut answer = serde_json::to_vec(&response)?;
    answer.push(b'\n');
    write.write_all(&answer).await?;
    write.shutdown().await
}

async fn authorized(peer: UCred) -> bool {
    let uid = peer.uid();
    let group = getegid();
    if uid == 0 || uid == geteuid().as_raw() || peer.gid() == group.as_raw() {
        return true;
    }
    // Group membership lookups may block on the name service.
    tokio::task::spawn_blocking(move || is_member(Uid::from_raw(uid), group))
        .await
        .unwrap_or(false)
}

fn is_member(uid: Uid, group: Gid) -> bool {
    let Ok(Some(user)) = User::from_uid(uid) else {
        return false;
    };
    let Ok(name) = CString::new(user.name) else {
        return false;
    };
    getgrouplist(&name, user.gid).is_ok_and(|groups| groups.contains(&group))
}
