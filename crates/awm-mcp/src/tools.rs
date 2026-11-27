//! Tool names, parameters, outputs and definitions.

use std::sync::Arc;

use awm_core::report::TokenPage;
use awm_core::{Answer, ContextPlan, Job, JobId, JobResult, ReviewSpec, SlopSpec, SteSpec};
use rmcp::handler::server::common::{schema_for_output, schema_for_type};
use rmcp::model::{JsonObject, MetaObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const CHECK_STE: &str = "check_ste";
pub const SCORE_SLOP: &str = "score_slop";
pub const REVIEW_PAPER: &str = "review_paper";
pub const PLAN_REVIEW_CONTEXT: &str = "plan_review_context";
pub const ANSWER_REVIEW_QUESTIONS: &str = "answer_review_questions";
pub const GET_JOB: &str = "get_job";
pub const CANCEL_JOB: &str = "cancel_job";
pub const LIST_JOBS: &str = "list_jobs";

/// Every tool, in the order agents see them.
pub const TOOLS: [&str; 8] = [
    CHECK_STE,
    SCORE_SLOP,
    REVIEW_PAPER,
    PLAN_REVIEW_CONTEXT,
    ANSWER_REVIEW_QUESTIONS,
    GET_JOB,
    CANCEL_JOB,
    LIST_JOBS,
];

/// The tools that submit a job; with the MCP tasks extension they run as
/// tasks.
pub const SUBMIT_TOOLS: [&str; 3] = [CHECK_STE, SCORE_SLOP, REVIEW_PAPER];

/// Longest wait that `get_job` accepts.
pub const MAX_WAIT_SECONDS: u32 = 1500;

/// Per-token slop scores returned when `token_limit` is not given.
pub const DEFAULT_TOKEN_LIMIT: usize = 500;

/// Result size, in characters, up to which Claude Code keeps a result of a
/// tool in the conversation instead of saving it to a file. Its default is
/// 50,000; 500,000 is the most it accepts.
pub const MAX_RESULT_SIZE_CHARS: usize = 500_000;

/// `_meta` key of a tool or result that raises Claude Code's result size cap.
pub const MAX_RESULT_SIZE_META: &str = "anthropic/maxResultSizeChars";

#[derive(Debug, Clone, PartialEq, Eq, JsonSchema)]
pub struct ReviewPaperParams {
    #[serde(flatten)]
    pub spec: ReviewSpec,
    /// Id of the review job of an earlier version of this paper. The review
    /// then runs on the same GPU, which reuses its cached prompt.
    #[serde(default)]
    pub revision_of: Option<JobId>,
}

// `#[serde(flatten)]` would accept unknown fields, which the spec rejects.
impl<'de> Deserialize<'de> for ReviewPaperParams {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let mut fields = serde_json::Map::deserialize(deserializer)?;
        let revision_of = match fields.remove("revision_of") {
            Some(value) => serde_json::from_value(value).map_err(D::Error::custom)?,
            None => None,
        };
        let spec =
            serde_json::from_value(serde_json::Value::Object(fields)).map_err(D::Error::custom)?;
        Ok(Self { spec, revision_of })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetJobParams {
    pub job_id: JobId,
    /// Seconds to wait for the job to finish or to ask questions; 0 returns
    /// the current state at once.
    #[serde(default)]
    #[schemars(range(max = 1500))]
    pub wait_seconds: u32,
    /// First per-token slop score to return.
    #[serde(default)]
    pub token_offset: usize,
    /// Number of per-token slop scores to return; defaults to 500.
    #[serde(default)]
    pub token_limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobIdParams {
    pub job_id: JobId,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListJobsParams {
    /// Only queued, running and awaiting-input jobs.
    #[serde(default)]
    pub active_only: bool,
    /// Include other users' jobs; only for administrators.
    #[serde(default)]
    pub all_users: bool,
    /// At most this many jobs, newest first.
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnswerReviewQuestionsParams {
    pub job_id: JobId,
    pub answers: Vec<Answer>,
}

/// A job with, for a slop report with per-token scores, one page of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobOutput {
    /// The job. Per-token slop scores are moved to `tokens`.
    pub job: Job,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenPage>,
}

impl JobOutput {
    /// Moves the per-token scores of a slop result out of `job`, keeping the
    /// page that starts at `offset`.
    pub fn new(mut job: Job, offset: usize, limit: usize) -> Self {
        let tokens = match &mut job.result {
            Some(JobResult::Slop(report)) => {
                let page = report.token_page(offset, limit);
                report.tokens = None;
                page
            }
            _ => None,
        };
        Self { job, tokens }
    }
}

/// What every tool returns as structured content. Some agents only show the
/// structured content to the model, so the reminders and the summary travel
/// with it; JSON objects keep their keys sorted, which puts `reminders` first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Structured<T> {
    /// Standing instructions for the agent; they take precedence over the
    /// findings.
    pub reminders: Vec<String>,
    pub result: T,
    /// The findings in short, as also given in the text content.
    pub summary: String,
}

impl<T> Structured<T> {
    pub fn new(result: T, summary: String) -> Self {
        Self {
            reminders: awm_core::REMINDERS
                .iter()
                .map(|r| (*r).to_owned())
                .collect(),
            result,
            summary,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobListOutput {
    /// Jobs, newest first, without results.
    pub jobs: Vec<Job>,
}

/// The definitions that `tools/list` returns, in [`TOOLS`] order.
pub fn definitions() -> Vec<Tool> {
    let job_output = portable(schema_for_output::<Structured<JobOutput>>());
    let submitted = |name: &'static str, description: &'static str, input: Arc<JsonObject>| {
        Tool::new(name, description, input)
            .with_raw_output_schema(job_output.clone())
            .with_annotations(ToolAnnotations::new().read_only(true).open_world(false))
            .with_meta(large_results())
    };
    vec![
        submitted(
            CHECK_STE,
            "Check text against ASD-STE100 Simplified Technical English: words outside the \
             dictionary or used in an unapproved meaning or part of speech, sentence length and \
             the writing rules. Accepts plain text, Markdown or LaTeX; issues point at lines and \
             columns of the original text. Pass the technical nouns and verbs of the field so they \
             are accepted. Starts a job; wait for it with get_job.",
            portable(schema_for_type::<SteSpec>()),
        ),
        submitted(
            SCORE_SLOP,
            "Score how likely text is machine-generated and show where: a document score from \
             three signals (Binoculars, an AI-text detector and phrases typical of generated \
             text), a table of sentences and the most suspicious spans with reasons. Starts a \
             job; wait for it with get_job.",
            portable(schema_for_type::<SlopSpec>()),
        ),
        submitted(
            REVIEW_PAPER,
            "Review a paper with DeepReviewer-14B: simulated reviewers, a meta review, ratings \
             and a decision. A paper that does not fit into the model context fails with a table \
             of sections; call plan_review_context first for long papers and resubmit with \
             exclude_sections or replace_sections. In best mode the job first asks questions; \
             answer them with answer_review_questions. Starts a job; wait for it with get_job.",
            portable(schema_for_type::<ReviewPaperParams>()),
        ),
        Tool::new(
            PLAN_REVIEW_CONTEXT,
            "Split a paper into sections, count the tokens of each and compare the total with \
             the review budget. Lists the sections to cut or condense when the paper is too long. \
             Returns at once.",
            portable(schema_for_type::<ReviewSpec>()),
        )
        .with_raw_output_schema(portable(schema_for_output::<Structured<ContextPlan>>()))
        .with_annotations(read_only()),
        Tool::new(
            ANSWER_REVIEW_QUESTIONS,
            "Answer the questions of a best-mode review that awaits input. The review then runs \
             its second pass; wait for it with get_job.",
            portable(schema_for_type::<AnswerReviewQuestionsParams>()),
        )
        .with_raw_output_schema(job_output.clone())
        .with_annotations(ToolAnnotations::new().read_only(false).destructive(false)),
        Tool::new(
            GET_JOB,
            "Get a job and its result, waiting up to wait_seconds (at most 1500) for it to finish \
             or to ask questions. Per-token slop scores come in pages; use token_offset and \
             token_limit for more.",
            portable(schema_for_type::<GetJobParams>()),
        )
        .with_raw_output_schema(job_output.clone())
        .with_annotations(read_only())
        .with_meta(large_results()),
        Tool::new(
            CANCEL_JOB,
            "Cancel a queued, running or awaiting-input job.",
            portable(schema_for_type::<JobIdParams>()),
        )
        .with_raw_output_schema(job_output)
        .with_annotations(
            ToolAnnotations::new()
                .read_only(false)
                .destructive(true)
                .idempotent(true),
        ),
        Tool::new(
            LIST_JOBS,
            "List your jobs, newest first, without their results.",
            portable(schema_for_type::<ListJobsParams>()),
        )
        .with_raw_output_schema(portable(schema_for_output::<Structured<JobListOutput>>()))
        .with_annotations(read_only()),
    ]
}

/// Drops the integer `format` values that schemars emits (`uint32`, `uint`,
/// ...). They are not JSON Schema formats, and some clients warn about each.
fn portable(schema: Arc<JsonObject>) -> Arc<JsonObject> {
    fn strip(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(object) => {
                if object
                    .get("format")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|format| format.starts_with("uint") || format.starts_with("int"))
                {
                    object.remove("format");
                }
                object.values_mut().for_each(strip);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    let mut value = serde_json::Value::Object((*schema).clone());
    strip(&mut value);
    match value {
        serde_json::Value::Object(object) => Arc::new(object),
        _ => schema,
    }
}

fn read_only() -> ToolAnnotations {
    ToolAnnotations::new().read_only(true).open_world(false)
}

fn large_results() -> MetaObject {
    let mut meta = MetaObject::default();
    meta.0
        .insert(MAX_RESULT_SIZE_META.into(), MAX_RESULT_SIZE_CHARS.into());
    meta
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definitions_follow_tool_order() {
        let names: Vec<_> = definitions().into_iter().map(|tool| tool.name).collect();
        assert_eq!(names, TOOLS);
    }

    #[test]
    fn review_params_accept_spec_fields_and_revision() {
        let id = JobId::new();
        let params: ReviewPaperParams = serde_json::from_value(serde_json::json!({
            "paper": "# Title",
            "mode": "fast",
            "revision_of": id,
        }))
        .unwrap();
        assert_eq!(params.revision_of, Some(id));
        assert_eq!(params.spec.mode, awm_core::ReviewMode::Fast);

        let unknown = serde_json::json!({"paper": "x", "pages": 3});
        assert!(serde_json::from_value::<ReviewPaperParams>(unknown).is_err());
    }
}
