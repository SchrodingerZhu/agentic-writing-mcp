//! Runs the client against a fake server over a Unix socket and over TCP.

use std::pin::Pin;
use std::time::Duration;

use awm_client::{Client, ClientError, ClusterToken};
use awm_core::{ErrorCode, JobKind, JobSpec, JobState, Principal, SlopSpec, TextFormat};
use awm_proto::pb;
use awm_proto::pb::client_service_server::{ClientService, ClientServiceServer};
use futures::Stream;
use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tonic::transport::Server;
use tonic::transport::server::UdsConnectInfo;
use tonic::{Request, Response, Status};

/// Answers `submit` with a queued job owned by the caller and `get_job` with
/// a not-found error. With a token, rejects requests that lack it.
struct Fake {
    token: Option<ClusterToken>,
}

impl Fake {
    fn check<T>(&self, request: &Request<T>) -> Result<Principal, Status> {
        match &self.token {
            Some(token) => {
                token.verify_request(request)?;
                let principal = request
                    .metadata()
                    .get(awm_proto::metadata::PRINCIPAL)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("gateway@remote");
                principal
                    .parse()
                    .map_err(|_| Status::invalid_argument("principal"))
            }
            None => {
                let uid = request
                    .extensions()
                    .get::<UdsConnectInfo>()
                    .and_then(|info| info.peer_cred)
                    .map(|cred| cred.uid())
                    .ok_or_else(|| Status::unauthenticated("no peer credentials"))?;
                Ok(Principal::new(format!("uid{uid}"), "local"))
            }
        }
    }
}

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl ClientService for Fake {
    type WatchJobStream = Stream_<pb::Job>;
    type WatchClusterStream = Stream_<pb::ClusterSnapshot>;

    async fn submit(
        &self,
        request: Request<pb::SubmitRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        let owner = self.check(&request)?;
        let spec: JobSpec = request
            .into_inner()
            .spec
            .ok_or_else(|| Status::invalid_argument("spec"))?
            .decode()
            .map_err(|e| Status::invalid_argument(e.to_string()))?;
        let now = jiff::Timestamp::now();
        let job = awm_core::Job {
            id: awm_core::JobId::new(),
            kind: spec.kind(),
            owner,
            created_at: now,
            updated_at: now,
            state: JobState::Queued,
            result: None,
        };
        Ok(Response::new(job.into()))
    }

    async fn get_job(
        &self,
        request: Request<pb::GetJobRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        self.check(&request)?;
        let error = awm_core::JobError::new(ErrorCode::NotFound, "no such job");
        Err(awm_proto::job_error_to_status(&error))
    }

    async fn watch_job(
        &self,
        _: Request<pb::WatchJobRequest>,
    ) -> Result<Response<Self::WatchJobStream>, Status> {
        Err(Status::unimplemented("watch_job"))
    }

    async fn cancel_job(
        &self,
        _: Request<pb::CancelJobRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        Err(Status::unimplemented("cancel_job"))
    }

    async fn list_jobs(
        &self,
        _: Request<pb::ListJobsRequest>,
    ) -> Result<Response<pb::ListJobsResponse>, Status> {
        Err(Status::unimplemented("list_jobs"))
    }

    async fn plan_review_context(
        &self,
        _: Request<pb::PlanReviewContextRequest>,
    ) -> Result<Response<pb::PlanReviewContextResponse>, Status> {
        Err(Status::unimplemented("plan_review_context"))
    }

    async fn answer_questions(
        &self,
        _: Request<pb::AnswerQuestionsRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        Err(Status::unimplemented("answer_questions"))
    }

    async fn watch_cluster(
        &self,
        _: Request<pb::WatchClusterRequest>,
    ) -> Result<Response<Self::WatchClusterStream>, Status> {
        Err(Status::unimplemented("watch_cluster"))
    }

    async fn set_node_state(
        &self,
        _: Request<pb::SetNodeStateRequest>,
    ) -> Result<Response<pb::NodeStatus>, Status> {
        Err(Status::unimplemented("set_node_state"))
    }
}

fn slop() -> JobSpec {
    JobSpec::Slop(SlopSpec {
        text: "Some text.".into(),
        format: TextFormat::Plain,
        token_level: false,
    })
}

#[tokio::test]
async fn unix_socket_identifies_peer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(
        Server::builder()
            .add_service(ClientServiceServer::new(Fake { token: None }))
            .serve_with_incoming(UnixListenerStream::new(listener)),
    );

    let client = Client::connect_unix(&path).await.unwrap();
    let job = client.submit(&slop(), None).await.unwrap();
    assert_eq!(job.kind, JobKind::Slop);
    assert_eq!(job.owner.user, format!("uid{}", nix_uid()));
    assert_eq!(job.state, JobState::Queued);

    let err = client.get_job(job.id, Duration::ZERO).await.unwrap_err();
    assert!(matches!(err, ClientError::Job(e) if e.code == ErrorCode::NotFound));
}

#[tokio::test]
async fn tcp_requires_token_and_forwards_principal() {
    let token = ClusterToken::new("t0ken").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(
        Server::builder()
            .add_service(ClientServiceServer::new(Fake {
                token: Some(token.clone()),
            }))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );

    let client = Client::connect_tcp(&url, &token).await.unwrap();
    let owner = Principal::new("alice", "h2");
    let request = pb::SubmitRequest {
        spec: Some(pb::JsonPayload::encode(&slop())),
        revision_of: None,
    };
    let job = client
        .raw()
        .submit(awm_client::forwarded(request, &owner).unwrap())
        .await
        .unwrap()
        .into_inner();
    assert_eq!(job.owner, "alice@h2");

    let wrong = Client::connect_tcp(&url, &ClusterToken::new("other").unwrap())
        .await
        .unwrap();
    let err = wrong.submit(&slop(), None).await.unwrap_err();
    assert!(matches!(err, ClientError::Job(e) if e.code == ErrorCode::PermissionDenied));
}

fn nix_uid() -> u32 {
    std::fs::metadata("/proc/self")
        .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
        .unwrap()
}
