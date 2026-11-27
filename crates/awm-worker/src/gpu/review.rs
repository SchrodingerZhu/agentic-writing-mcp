//! Paper reviews on the supervised `llama-server`, context planning, and
//! the validation gate for a newly provisioned reviewer model.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use awm_core::{
    Assignment, ContextPlan, ErrorCode, JobError, JobKind, JobResult, JobSpec, Progress,
    ReviewMode, ReviewResult, ReviewSpec, TextFormat,
};
use awm_review::{PromptSet, Reviewer, TokenCounter};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use super::residency::{Residency, ResidencyGuard};
use super::supervisor::{Endpoint, LlamaServer};
use crate::executors::{ContextPlanner, Executor, ProgressSink};

/// Version of how results are computed from the models: prose extraction,
/// aggregation and parsing. Reported with the model ids, which go into the
/// cache key, so a change here invalidates cached results.
const ANALYSIS_VERSION: &str = "review-analysis-3";
/// Name of the reviewer backend in the residency.
pub const REVIEWER: &str = "reviewer";

/// Reviews papers with DeepReviewer on `llama-server`.
pub struct ReviewExecutor {
    residency: Arc<Residency>,
    server: Arc<LlamaServer>,
    tokenizer: PathBuf,
    prompts: PromptSet,
    slot_context: u32,
    model_ids: Vec<String>,
    /// The reviewer for the current server launch.
    live: Mutex<Option<(u64, Arc<Reviewer>)>>,
}

impl ReviewExecutor {
    /// An executor whose server is registered with `residency`.
    /// `tokenizer` is the model's `tokenizer.json`.
    pub fn new(
        residency: Arc<Residency>,
        server: Arc<LlamaServer>,
        tokenizer: &Path,
        prompts: PromptSet,
        model_ids: Vec<String>,
    ) -> Result<Self, JobError> {
        if !tokenizer.is_file() {
            return Err(JobError::internal(format!(
                "the reviewer has no tokenizer at {}",
                tokenizer.display()
            )));
        }
        let slot_context = server.options().slot_context;
        residency.add(server.clone());
        Ok(Self {
            residency,
            server,
            tokenizer: tokenizer.to_owned(),
            prompts,
            slot_context,
            model_ids,
            live: Mutex::new(None),
        })
    }

    pub fn residency(&self) -> &Residency {
        &self.residency
    }

    pub fn server(&self) -> &Arc<LlamaServer> {
        &self.server
    }

    /// A reviewer bound to the server at `endpoint`, reused until the server
    /// restarts.
    async fn reviewer(&self, endpoint: &Endpoint) -> Result<Arc<Reviewer>, JobError> {
        if let Ok(live) = self.live.lock()
            && let Some((generation, reviewer)) = live.as_ref()
            && *generation == endpoint.generation
        {
            return Ok(reviewer.clone());
        }
        let tokenizer = self.tokenizer.clone();
        let counter = tokio::task::spawn_blocking(move || TokenCounter::from_file(&tokenizer))
            .await
            .map_err(|error| {
                JobError::internal(format!("loading the tokenizer failed: {error}"))
            })??;
        let reviewer = Arc::new(Reviewer::new(
            endpoint.client(),
            counter,
            self.prompts.clone(),
            self.slot_context,
        ));
        if let Ok(mut live) = self.live.lock() {
            *live = Some((endpoint.generation, reviewer.clone()));
        }
        Ok(reviewer)
    }

    /// Loads the model unless it is loaded, and returns the reviewer with
    /// the guard that keeps the model loaded.
    async fn live_reviewer(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(ResidencyGuard, Arc<Reviewer>), JobError> {
        let guard = tokio::select! {
            guard = self.residency.acquire(REVIEWER) => guard?,
            () = cancel.cancelled() => {
                return Err(JobError::new(ErrorCode::Unavailable, "cancelled"));
            }
        };
        let endpoint = self.server.ready(cancel).await?;
        let reviewer = self.reviewer(&endpoint).await?;
        Ok((guard, reviewer))
    }

    async fn review(
        &self,
        spec: &ReviewSpec,
        follow_up: Option<&awm_core::FollowUp>,
        progress: &ProgressSink,
        cancel: &CancellationToken,
    ) -> Result<ReviewResult, JobError> {
        progress.stage("loading model", 0, 0);
        let (_guard, reviewer) = self.live_reviewer(cancel).await?;
        let report = |update: Progress| progress.report(update);
        Ok(reviewer.review(spec, follow_up, &report, cancel).await?)
    }

    /// Reviews a short synthetic paper in Fast mode and checks that the
    /// output parses into a review. Fails only when the reviewer cannot run;
    /// unusable output is a failed gate.
    pub async fn validate(&self, cancel: &CancellationToken) -> Result<GateReport, JobError> {
        let spec = ReviewSpec {
            paper: GATE_PAPER.to_owned(),
            format: TextFormat::Markdown,
            mode: ReviewMode::Fast,
            reviewer_num: 1,
            exclude_sections: Vec::new(),
            replace_sections: Default::default(),
            strip_references: true,
        };
        let (progress, _) = ProgressSink::channel();
        let report = match self.review(&spec, None, &progress, cancel).await {
            Ok(result) => GateReport::from_result(&result),
            Err(error) if matches!(error.code, ErrorCode::Internal | ErrorCode::InvalidInput) => {
                GateReport {
                    passed: false,
                    detail: error.message,
                }
            }
            Err(error) => return Err(error),
        };
        if report.passed {
            info!(detail = %report.detail, "the reviewer passed the validation gate");
        } else {
            warn!(detail = %report.detail, "the reviewer failed the validation gate");
        }
        Ok(report)
    }
}

#[async_trait]
impl Executor for ReviewExecutor {
    fn kind(&self) -> JobKind {
        JobKind::Review
    }

    fn model_ids(&self) -> Vec<String> {
        let mut ids = self.model_ids.clone();
        ids.push(ANALYSIS_VERSION.to_owned());
        ids
    }

    #[tracing::instrument(skip_all, fields(job = %job.job_id, attempt = job.attempt))]
    async fn run(
        &self,
        job: Assignment,
        progress: ProgressSink,
        cancel: CancellationToken,
    ) -> Result<JobResult, JobError> {
        let JobSpec::Review(spec) = &job.spec else {
            return Err(JobError::invalid_input(
                "the review executor runs review jobs only",
            ));
        };
        let result = self
            .review(spec, job.follow_up.as_ref(), &progress, &cancel)
            .await?;
        Ok(JobResult::Review(Box::new(result)))
    }
}

/// Planning asks the server for the size of the prompt template, so it
/// loads the model like a review does.
#[async_trait]
impl ContextPlanner for ReviewExecutor {
    async fn plan(&self, spec: &ReviewSpec) -> Result<ContextPlan, JobError> {
        let (_guard, reviewer) = self.live_reviewer(&CancellationToken::new()).await?;
        Ok(reviewer.plan(spec).await?)
    }
}

/// The outcome of the validation gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateReport {
    pub passed: bool,
    pub detail: String,
}

impl GateReport {
    /// A review passes when its meta review has a summary and a rating or
    /// decision.
    fn from_result(result: &ReviewResult) -> Self {
        let summary = result
            .meta_review
            .summary
            .as_deref()
            .is_some_and(|summary| !summary.trim().is_empty());
        let verdict = result.meta_review.ratings.rating.is_some() || result.decision.is_some();
        let passed = summary && verdict;
        let detail = if passed {
            "the Fast-mode review of the sample paper parsed".to_owned()
        } else if !summary {
            "the review of the sample paper has no summary".to_owned()
        } else {
            "the review of the sample paper has neither a rating nor a decision".to_owned()
        };
        Self { passed, detail }
    }
}

/// A short, made-up paper for the validation gate.
const GATE_PAPER: &str = "\
# Adaptive Admission for Key-Value Caches

## Abstract

We study admission control for in-memory key-value caches. Our policy admits an
object only when its estimated reuse distance is shorter than the expected
residence time of the object it would evict. On three production-like traces
the policy raises the hit ratio by 4 to 9 percentage points over LRU at equal
memory, and it adds less than 2 percent CPU overhead.

## Introduction

Caches in front of storage services decide what to keep. Most systems admit
every miss and evict by recency. Objects that are read once then push out
objects that are read often. Admission control filters such objects, but
existing filters need a large history or a tuned threshold.

## Method

We keep a count-min sketch of recent accesses and estimate the reuse distance
of each key from the sketch counts and the request rate. On a miss we compare
this estimate with the expected residence time of the eviction candidate,
which we track as a moving average per size class. The object is admitted when
its estimate is shorter.

## Evaluation

We replay three traces with 10 to 40 million requests each and vary the cache
size from 1 to 8 percent of the working set. The policy improves the hit ratio
over LRU in every configuration and matches a tuned frequency filter without
its threshold. The sketch uses 2 MiB of memory.

## Conclusion

Comparing reuse distance with residence time gives a parameter-free admission
rule. Future work covers variable object sizes and multi-tier caches.
";

#[cfg(test)]
mod tests {
    use super::*;
    use awm_core::REVIEW_LABEL;
    use awm_core::report::{Decision, Ratings, ReviewPass, ReviewText};

    fn result(summary: Option<&str>, decision: Option<Decision>) -> ReviewResult {
        ReviewResult {
            label: REVIEW_LABEL.to_owned(),
            mode: ReviewMode::Fast,
            pass: ReviewPass::Final,
            meta_review: ReviewText {
                summary: summary.map(str::to_owned),
                ..ReviewText::default()
            },
            reviews: vec![],
            decision,
            ratings: Ratings::default(),
            removed_sections: vec![],
            questions: vec![],
            raw_text: None,
        }
    }

    #[test]
    fn gate_needs_a_summary_and_a_verdict() {
        assert!(
            GateReport::from_result(&result(Some("A cache study."), Some(Decision::Reject))).passed
        );
        assert!(!GateReport::from_result(&result(Some("  "), Some(Decision::Accept))).passed);
        let report = GateReport::from_result(&result(Some("A cache study."), None));
        assert!(!report.passed);
        assert!(report.detail.contains("neither"));
    }
}
