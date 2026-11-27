//! gRPC services and their listeners.

pub mod auth;
pub mod client;
pub mod worker;

use std::io;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use awm_core::JobError;
use socket2::{Domain, Socket, Type};
use tokio::net::{TcpListener, UnixListener};

pub use client::ClientApi;
pub use worker::WorkerApi;

/// Binds a TCP listener with `IP_FREEBIND`, so the address need not exist
/// yet, for example while the network interface that carries it comes up.
pub fn bind_tcp(addr: SocketAddr) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, None)?;
    socket.set_reuse_address(true)?;
    if addr.is_ipv4() {
        socket.set_freebind_v4(true)?;
    } else {
        socket.set_freebind_v6(true)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(1024)?;
    TcpListener::from_std(socket.into())
}

/// Binds the client socket at `path`, replacing a stale socket file. Every
/// local user may connect; the peer credentials identify the caller.
pub fn bind_unix(path: &Path) -> io::Result<UnixListener> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
    Ok(listener)
}

/// The status of a request that failed with `error`.
pub(crate) fn status(error: JobError) -> tonic::Status {
    awm_proto::job_error_to_status(&error)
}

pub(crate) fn unimplemented(what: &str) -> tonic::Status {
    status(JobError::unimplemented(what))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bind_tcp_accepts_unassigned_address() {
        // TEST-NET-1 is never assigned to a local interface.
        let listener = bind_tcp("192.0.2.1:0".parse().unwrap()).unwrap();
        assert!(listener.local_addr().unwrap().ip().is_ipv4());
    }

    #[tokio::test]
    async fn bind_unix_replaces_stale_socket() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.sock");
        drop(bind_unix(&path).unwrap());
        bind_unix(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o666);
    }
}
