//! The MCP server handler.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use awm_core::config::DEFAULT_CLIENT_SOCKET;
use awm_core::{Job, JobError, JobId, JobSpec, ListJobsQuery, ReviewSpec, SlopSpec, SteSpec};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, CancelTaskParams, ContentBlock,
    CreateTaskResult, GetTaskParams, GetTaskResult, Implementation, ListToolsResult, MetaObject,
    PaginatedRequestParams, ProgressNotificationParam, ServerCapabilities, ServerConfig, Task,
    Tool, UpdateTaskParams,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::task_manager::{TaskExit, TaskManager, TaskOptions};
use rmcp::{ErrorData as McpError, ServerHandler};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::time::Instant;
use tracing::Instrument;

use crate::api::{JobApi, LocalApi};
use crate::tools::{self, *};
use crate::wait::{Timing, is_settled, wait_for_job};
use crate::{SERVER_NAME, render};

/// How long a task keeps waiting for its job. A job still queued after that
/// is reported as such, and the agent can keep waiting with `get_job`.
const TASK_WAIT: Duration = Duration::from_secs(23 * 60 * 60);
/// How long a task and its result are kept: a little longer than its wait.
const TASK_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const TASK_POLL_INTERVAL_MS: u64 = 5000;

/// Results longer than this many characters carry the size `_meta` of
/// [`tools::MAX_RESULT_SIZE_META`]: Claude Code's default limit.
const DEFAULT_RESULT_SIZE_CHARS: usize = 50_000;

/// The MCP server: tools that submit, wait for and manage jobs of the
/// client service.
pub struct AwmMcp {
    api: Arc<dyn JobApi>,
    tasks: TaskManager,
    tools: Vec<Tool>,
    timing: Timing,
}

impl AwmMcp {
    pub fn new(api: Arc<dyn JobApi>) -> Self {
        Self {
            api,
            tasks: TaskManager::new(),
            tools: tools::definitions(),
            timing: Timing::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_timing(mut self, timing: Timing) -> Self {
        self.timing = timing;
        self
    }

    /// A server for the client socket at `socket`, or at
    /// [`DEFAULT_CLIENT_SOCKET`]. It connects on first use.
    pub fn local(socket: Option<&Path>) -> Self {
        let socket = socket.unwrap_or(Path::new(DEFAULT_CLIENT_SOCKET));
        Self::new(Arc::new(LocalApi::new(socket.to_owned())))
    }

    async fn dispatch(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, CallToolResult> {
        let arguments = serde_json::Value::Object(request.arguments.unwrap_or_default());
        let as_task = context
            .client_capabilities()
            .is_some_and(|capabilities| capabilities.supports_tasks());
        match request.name.as_ref() {
            CHECK_STE => {
                let spec: SteSpec = parse(arguments)?;
                self.submit(JobSpec::Ste(spec), None, as_task).await
            }
            SCORE_SLOP => {
                let spec: SlopSpec = parse(arguments)?;
                self.submit(JobSpec::Slop(spec), None, as_task).await
            }
            REVIEW_PAPER => {
                let params: ReviewPaperParams = parse(arguments)?;
                self.submit(JobSpec::Review(params.spec), params.revision_of, as_task)
                    .await
            }
            PLAN_REVIEW_CONTEXT => {
                let spec: ReviewSpec = parse(arguments)?;
                let plan = self.api.plan_review_context(spec).await.map_err(failure)?;
                Ok(success(render::context_plan(&plan), &plan).into())
            }
            ANSWER_REVIEW_QUESTIONS => {
                let params: AnswerReviewQuestionsParams = parse(arguments)?;
                let job = self
                    .api
                    .answer_questions(params.job_id, params.answers)
                    .await
                    .map_err(failure)?;
                Ok(job_result(job, 0, DEFAULT_TOKEN_LIMIT).into())
            }
            GET_JOB => {
                let params: GetJobParams = parse(arguments)?;
                self.get_job(params, context).await.map(Into::into)
            }
            CANCEL_JOB => {
                let params: JobIdParams = parse(arguments)?;
                let job = self.api.cancel_job(params.job_id).await.map_err(failure)?;
                Ok(job_result(job, 0, DEFAULT_TOKEN_LIMIT).into())
            }
            LIST_JOBS => {
                let params: ListJobsParams = parse(arguments)?;
                let query = ListJobsQuery {
                    all_users: params.all_users,
                    active_only: params.active_only,
                    limit: params.limit,
                };
                let jobs = self.api.list_jobs(query).await.map_err(failure)?;
                let text = render::job_list(&jobs);
                Ok(success(text, &JobListOutput { jobs }).into())
            }
            name => Err(failure(JobError::invalid_input(format!(
                "there is no tool named {name:?}"
            )))),
        }
    }

    /// Submits a job. When the agent supports tasks and the job is not
    /// settled yet, the call becomes a task that ends with the job.
    async fn submit(
        &self,
        spec: JobSpec,
        revision_of: Option<JobId>,
        as_task: bool,
    ) -> Result<CallToolResponse, CallToolResult> {
        let job = self.api.submit(spec, revision_of).await.map_err(failure)?;
        tracing::info!(id = %job.id, kind = %job.kind, state = job.state.name(), "submitted");
        if as_task && !is_settled(&job.state) {
            Ok(CreateTaskResult::new(self.spawn_task(&job)).into())
        } else {
            Ok(job_result(job, 0, DEFAULT_TOKEN_LIMIT).into())
        }
    }

    /// A task that waits for `job`; cancelling the task cancels the job.
    fn spawn_task(&self, job: &Job) -> Task {
        let api = self.api.clone();
        let id = job.id;
        let timing = self.timing;
        let options = TaskOptions::new()
            .with_ttl_ms(TASK_TTL_MS)
            .with_poll_interval_ms(TASK_POLL_INTERVAL_MS)
            .with_status_message(render::job_status(job));
        self.tasks.spawn(options, move |context| {
            Box::pin(async move {
                let report = |job: &Job| {
                    context.set_status_message(render::job_status(job));
                    std::future::ready(())
                };
                let waiting = wait_for_job(&*api, id, TASK_WAIT, timing, report);
                tokio::select! {
                    () = context.cancelled() => {
                        if let Err(error) = api.cancel_job(id).await {
                            tracing::warn!(%id, %error, "cannot cancel the job of the task");
                        }
                        Err(TaskExit::Cancelled)
                    }
                    outcome = waiting => Ok(match outcome {
                        Ok(job) => job_result(job, 0, DEFAULT_TOKEN_LIMIT),
                        Err(error) => failure(error),
                    }),
                }
            })
        })
    }

    /// Waits for a job, sending a progress notification at every report when
    /// the request asked for progress.
    async fn get_job(
        &self,
        params: GetJobParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, CallToolResult> {
        let wait = Duration::from_secs(params.wait_seconds.min(MAX_WAIT_SECONDS).into());
        let progress_token = context.meta.get_progress_token();
        let started = Instant::now();
        let report = |job: &Job| {
            let notification = progress_token.clone().map(|token| {
                // Elapsed seconds always grow, as progress values must; the
                // message tells where the job is.
                ProgressNotificationParam::new(token, started.elapsed().as_secs_f64())
                    .with_message(render::job_status(job))
            });
            let peer = context.peer.clone();
            async move {
                if let Some(notification) = notification
                    && let Err(error) = peer.notify_progress(notification).await
                {
                    tracing::debug!(%error, "cannot send a progress notification");
                }
            }
        };
        let waiting = wait_for_job(&*self.api, params.job_id, wait, self.timing, report);
        let job = tokio::select! {
            () = context.ct.cancelled() => {
                return Err(failure(JobError::new(
                    awm_core::ErrorCode::Timeout,
                    "the request was cancelled while waiting",
                )));
            }
            outcome = waiting => outcome.map_err(failure)?,
        };
        let limit = params.token_limit.unwrap_or(DEFAULT_TOKEN_LIMIT);
        Ok(job_result(job, params.token_offset, limit))
    }
}

/// The server instructions: the reminders, then how to use the tools.
pub fn instructions() -> String {
    let mut text = awm_core::reminder_block();
    text.push_str(
        "These tools check writing: ASD-STE100 Simplified Technical English (check_ste), how \
         likely text is machine-generated and where (score_slop), and a review of a paper \
         (review_paper).\n\
         Each check runs as a job. The tool that starts it returns a job id; get_job waits for \
         the result, up to 1500 seconds per call, so call it again while the job runs. \
         list_jobs shows your jobs and cancel_job stops one.\n\
         Before reviewing a long paper, call plan_review_context: it shows the token count of \
         each section and which sections to leave out (exclude_sections) or condense \
         (replace_sections) so that the paper fits. In best mode a review first asks \
         questions; find the answers and send them with answer_review_questions.\n\
         Every result starts with these reminders, then a summary. The complete result is in \
         the structured content.",
    );
    text
}

impl ServerHandler for AwmMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tasks()
                .build(),
        )
        .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
        .with_instructions(instructions())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.iter().find(|tool| tool.name == name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let span = tracing::info_span!("tool", name = %request.name);
        Ok(self
            .dispatch(request, context)
            .instrument(span)
            .await
            .unwrap_or_else(Into::into))
    }

    async fn get_task(
        &self,
        request: GetTaskParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetTaskResult, McpError> {
        Ok(GetTaskResult::new(self.tasks.get_task(&request.task_id)?))
    }

    async fn update_task(
        &self,
        request: UpdateTaskParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        self.tasks
            .update_task(&request.task_id, request.input_responses)
    }

    async fn cancel_task(
        &self,
        request: CancelTaskParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        self.tasks.cancel_task(&request.task_id)
    }
}

fn parse<T: DeserializeOwned>(arguments: serde_json::Value) -> Result<T, CallToolResult> {
    serde_json::from_value(arguments).map_err(|error| {
        failure(JobError::invalid_input(format!(
            "invalid arguments: {error}"
        )))
    })
}

/// The result of a tool that returns a job.
fn job_result(job: Job, token_offset: usize, token_limit: usize) -> CallToolResult {
    let output = JobOutput::new(job, token_offset, token_limit);
    let text = render::job(&output.job, output.tokens.as_ref());
    success(text, &output)
}

/// A successful result: the reminders, the summary `text` and `output` as
/// structured content.
fn success(text: String, output: &impl Serialize) -> CallToolResult {
    let structured = match serde_json::to_value(Structured::new(output, text.clone())) {
        Ok(value) => value,
        Err(error) => {
            return failure(JobError::internal(format!(
                "cannot encode the result: {error}"
            )));
        }
    };
    let mut result = CallToolResult::success(vec![
        ContentBlock::text(awm_core::reminder_block()),
        ContentBlock::text(text),
    ]);
    result.structured_content = Some(structured);
    let size = serde_json::to_string(&result).map_or(0, |json| json.len());
    if size > DEFAULT_RESULT_SIZE_CHARS {
        let mut meta = MetaObject::default();
        meta.0.insert(
            MAX_RESULT_SIZE_META.into(),
            size.min(MAX_RESULT_SIZE_CHARS).into(),
        );
        result.meta = Some(meta);
    }
    result
}

/// A failed request, as a result the agent can read.
fn failure(error: JobError) -> CallToolResult {
    CallToolResult::error(vec![
        ContentBlock::text(awm_core::reminder_block()),
        ContentBlock::text(render::error(&error)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_lead_with_reminders() {
        assert!(instructions().starts_with(&awm_core::reminder_block()));
    }
}
