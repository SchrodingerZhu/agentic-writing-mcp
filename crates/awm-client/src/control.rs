//! Client of a worker's local control socket; see [`awm_core::control`].

use std::io;
use std::path::Path;

use awm_core::control::{ControlRequest, ControlResponse};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// Sends one request to the control socket at `path` and reads the answer.
pub async fn request(path: &Path, request: &ControlRequest) -> io::Result<ControlResponse> {
    let mut stream = UnixStream::connect(path).await?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line).await?;

    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).await?;
    if answer.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the worker closed the control connection without answering",
        ));
    }
    Ok(serde_json::from_str(&answer)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use awm_core::control::LocalStatus;
    use awm_core::{NodeState, WorkerId, WorkerRole};
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let status = LocalStatus {
            worker: WorkerId::new("n1", WorkerRole::Gpu),
            backend: "vulkan".into(),
            state: NodeState::Paused { until: None },
            connected: false,
            running_jobs: vec![],
            loaded_models: vec![],
            memory_used_bytes: 0,
            memory_budget_bytes: 0,
        };
        let served = status.clone();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            assert_eq!(
                serde_json::from_str::<ControlRequest>(&line).unwrap(),
                ControlRequest::Status
            );
            let mut answer = serde_json::to_vec(&ControlResponse::Status(served)).unwrap();
            answer.push(b'\n');
            write.write_all(&answer).await.unwrap();
        });

        let answer = request(&path, &ControlRequest::Status).await.unwrap();
        assert_eq!(answer, ControlResponse::Status(status));
    }
}
