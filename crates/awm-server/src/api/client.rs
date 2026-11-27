//! The client service: submitting, watching and managing jobs.

use std::pin::Pin;
use std::sync::Arc;

use awm_proto::pb;
use awm_proto::pb::client_service_server::ClientService;
use futures::Stream;
use tonic::{Request, Response, Status};

use super::unimplemented;
use crate::Services;

pub type ResponseStream<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

pub struct ClientApi {
    services: Arc<Services>,
}

impl ClientApi {
    pub fn new(services: Arc<Services>) -> Self {
        Self { services }
    }

    pub fn services(&self) -> &Services {
        &self.services
    }
}

#[tonic::async_trait]
impl ClientService for ClientApi {
    type WatchJobStream = ResponseStream<pb::Job>;
    type WatchClusterStream = ResponseStream<pb::ClusterSnapshot>;

    async fn submit(&self, _: Request<pb::SubmitRequest>) -> Result<Response<pb::Job>, Status> {
        Err(unimplemented("submit"))
    }

    async fn get_job(&self, _: Request<pb::GetJobRequest>) -> Result<Response<pb::Job>, Status> {
        Err(unimplemented("get_job"))
    }

    async fn watch_job(
        &self,
        _: Request<pb::WatchJobRequest>,
    ) -> Result<Response<Self::WatchJobStream>, Status> {
        Err(unimplemented("watch_job"))
    }

    async fn cancel_job(
        &self,
        _: Request<pb::CancelJobRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        Err(unimplemented("cancel_job"))
    }

    async fn list_jobs(
        &self,
        _: Request<pb::ListJobsRequest>,
    ) -> Result<Response<pb::ListJobsResponse>, Status> {
        Err(unimplemented("list_jobs"))
    }

    async fn plan_review_context(
        &self,
        _: Request<pb::PlanReviewContextRequest>,
    ) -> Result<Response<pb::PlanReviewContextResponse>, Status> {
        Err(unimplemented("plan_review_context"))
    }

    async fn answer_questions(
        &self,
        _: Request<pb::AnswerQuestionsRequest>,
    ) -> Result<Response<pb::Job>, Status> {
        Err(unimplemented("answer_questions"))
    }

    async fn watch_cluster(
        &self,
        _: Request<pb::WatchClusterRequest>,
    ) -> Result<Response<Self::WatchClusterStream>, Status> {
        Err(unimplemented("watch_cluster"))
    }

    async fn set_node_state(
        &self,
        _: Request<pb::SetNodeStateRequest>,
    ) -> Result<Response<pb::NodeStatus>, Status> {
        Err(unimplemented("set_node_state"))
    }
}
