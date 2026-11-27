//! Paper review with DeepReviewer on `llama-server`.
//!
//! The paper is split into [sections], cut to the context [budget], and sent
//! with the [prompts] of the review mode. The model output is [parsed] into a
//! [`ReviewResult`]. In Best mode the first pass ends with questions for the
//! caller, and a [second pass](best) uses the answers.
//!
//! The model was trained on the prompts of its authors' reference
//! implementation, `ai_researcher/deep_reviewer.py` in
//! <https://github.com/zhu-minjun/Researcher>. They are not part of this
//! crate: [`PromptSource`] downloads that file at a pinned commit, checks its
//! hash and reads the prompts from it at run time. The sampling settings and
//! the output format that the parser reads follow the same implementation.
//! The parser is written anew; it also finds the questions block, which the
//! reference's pattern never matched because it began with a word boundary
//! (`\b`) instead of a backslash.
//!
//! Every result carries [`awm_core::REVIEW_LABEL`], as the model license
//! requires.
//!
//! [parsed]: parse
//! [`ReviewResult`]: awm_core::ReviewResult

pub mod best;
pub mod budget;
pub mod client;
pub mod parse;
pub mod prompts;
mod pysrc;
pub mod sections;

use std::collections::HashMap;
use std::sync::Mutex;

use awm_core::report::ReviewPass;
use awm_core::{
    ContextPlan, ErrorCode, FollowUp, JobError, Progress, ReviewMode, ReviewResult, ReviewSpec,
};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

pub use budget::{OutputLimits, TokenCounter};
pub use client::LlamaServerClient;
pub use prompts::{PromptSet, PromptSource};

use client::{CompletionRequest, StreamEvent, cancellable};
use sections::Prepared;

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    /// The paper does not fit; the plan lists its sections.
    #[error("the paper needs {} tokens but the budget is {}", .0.total, .0.budget)]
    ContextTooLong(ContextPlan),
    #[error("{0}")]
    InvalidInput(String),
    #[error("llama-server: {0}")]
    Server(String),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error("tokenizer: {0}")]
    Tokenizer(String),
    #[error("cannot parse the model output: {0}")]
    Parse(String),
    /// The reviewer prompts could not be loaded.
    #[error("reviewer prompts: {0}")]
    Prompts(String),
    #[error("cancelled")]
    Cancelled,
    #[error("{0} is not implemented")]
    Unimplemented(&'static str),
}

pub type Result<T, E = ReviewError> = std::result::Result<T, E>;

impl From<ReviewError> for JobError {
    fn from(error: ReviewError) -> Self {
        let code = match &error {
            ReviewError::ContextTooLong(plan) => return JobError::context_too_long(plan.clone()),
            ReviewError::InvalidInput(_) => ErrorCode::InvalidInput,
            ReviewError::Server(_) | ReviewError::Http(_) | ReviewError::Cancelled => {
                ErrorCode::Unavailable
            }
            ReviewError::Tokenizer(_) | ReviewError::Parse(_) | ReviewError::Prompts(_) => {
                ErrorCode::Internal
            }
            ReviewError::Unimplemented(_) => ErrorCode::Unimplemented,
        };
        JobError::new(code, error.to_string())
    }
}

/// Reviews papers on one `llama-server`.
pub struct Reviewer {
    client: LlamaServerClient,
    counter: TokenCounter,
    prompts: PromptSet,
    /// Context length of one server slot, in tokens.
    slot_context: u32,
    limits: OutputLimits,
    /// Tokens of the rendered prompt without a paper, per mode and reviewer
    /// count, as the server counts them.
    template_tokens: Mutex<HashMap<(ReviewMode, u32), u32>>,
}

impl Reviewer {
    pub fn new(
        client: LlamaServerClient,
        counter: TokenCounter,
        prompts: PromptSet,
        slot_context: u32,
    ) -> Self {
        Self {
            client,
            counter,
            prompts,
            slot_context,
            limits: OutputLimits::default(),
            template_tokens: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_output_limits(mut self, limits: OutputLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn client(&self) -> &LlamaServerClient {
        &self.client
    }

    /// Splits the paper into sections and counts their tokens against the
    /// budget, after the spec's exclusions and replacements. Asks the server
    /// once per mode for the size of the prompt around the paper.
    pub async fn plan(&self, spec: &ReviewSpec) -> Result<ContextPlan> {
        let cancel = CancellationToken::new();
        self.prepare(spec, &cancel).await.map(|(_, plan)| plan)
    }

    async fn prepare(
        &self,
        spec: &ReviewSpec,
        cancel: &CancellationToken,
    ) -> Result<(Prepared, ContextPlan)> {
        if spec.paper.trim().is_empty() {
            return Err(ReviewError::InvalidInput("the paper is empty".into()));
        }
        let template = self
            .template_tokens(spec.mode, spec.reviewer_num, cancel)
            .await?;
        let sections = sections::split(&spec.paper, spec.format)?;
        let prepared = sections::prepare(sections, spec, &self.counter)?;
        let budget =
            budget::paper_budget(self.slot_context, template, self.limits.reserve(spec.mode));
        let plan = budget::plan(&prepared.sections, &self.counter, budget)?;
        Ok((prepared, plan))
    }

    /// Tokens that the chat template and the system prompt add to a paper.
    async fn template_tokens(
        &self,
        mode: ReviewMode,
        reviewer_num: u32,
        cancel: &CancellationToken,
    ) -> Result<u32> {
        let key = (mode, reviewer_num);
        if let Some(&tokens) = self.cached_template_tokens().get(&key) {
            return Ok(tokens);
        }
        let messages = self.prompts.messages(mode, reviewer_num, "", None)?;
        let prompt = cancellable(cancel, self.client.apply_template(&messages)).await?;
        let tokens = cancellable(cancel, self.client.count_tokens(&prompt)).await?;
        self.cached_template_tokens().insert(key, tokens);
        Ok(tokens)
    }

    fn cached_template_tokens(&self) -> std::sync::MutexGuard<'_, HashMap<(ReviewMode, u32), u32>> {
        // The map holds plain counts, so a panic elsewhere cannot leave it
        // inconsistent.
        self.template_tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reviews the paper. Fails with [`ReviewError::ContextTooLong`] before
    /// generating when the paper does not fit. With a Best-mode spec and no
    /// `follow_up`, returns the first pass with its questions, or a final
    /// review when the first pass asks none.
    ///
    /// Tokenizing the paper runs on the calling task; it takes well under a
    /// second for papers that fit the context.
    #[tracing::instrument(skip_all, fields(mode = ?spec.mode, second_pass = follow_up.is_some()))]
    pub async fn review(
        &self,
        spec: &ReviewSpec,
        follow_up: Option<&FollowUp>,
        progress: &(dyn Fn(Progress) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<ReviewResult> {
        progress(Progress::new("preparing paper", 0, 0));
        let (prepared, plan) = self.prepare(spec, cancel).await?;
        if plan.overflow > 0 {
            return Err(ReviewError::ContextTooLong(plan));
        }
        let mode = spec.mode;
        let pass = if mode == ReviewMode::Best && follow_up.is_none() {
            ReviewPass::First
        } else {
            ReviewPass::Final
        };
        let messages =
            self.prompts
                .messages(mode, spec.reviewer_num, &prepared.text(), follow_up)?;

        // The server's own count decides, since its tokenizer and template
        // are the ones that run.
        let prompt = cancellable(cancel, self.client.apply_template(&messages)).await?;
        let prompt_tokens = cancellable(cancel, self.client.count_tokens(&prompt)).await?;
        let max_tokens = self.limits.max_tokens(mode, pass);
        let needed = prompt_tokens.saturating_add(max_tokens);
        if needed > self.slot_context {
            let overflow = needed - self.slot_context;
            return Err(ReviewError::ContextTooLong(budget::with_overflow(
                &plan, overflow,
            )));
        }

        let request = CompletionRequest {
            messages,
            temperature: prompts::TEMPERATURE,
            top_p: prompts::TOP_P,
            max_tokens,
            slot: None,
        };
        let on_event = |event| {
            progress(match event {
                StreamEvent::Prompt { processed, total } => {
                    Progress::new("reading paper", processed.into(), total.into())
                }
                StreamEvent::Generated { tokens } => {
                    Progress::new("writing review", tokens.into(), max_tokens.into())
                }
            })
        };
        let completion = self
            .client
            .complete_prompt(&prompt, &request, &on_event, cancel)
            .await?;
        info!(
            prompt_tokens = completion.prompt_tokens,
            cached_tokens = completion.cached_tokens,
            completion_tokens = completion.completion_tokens,
            "generation finished"
        );
        if completion.truncated {
            warn!(max_tokens, "the review reached the output limit");
        }

        let questions = match pass {
            ReviewPass::First => best::questions(&completion.text)?,
            ReviewPass::Final => Vec::new(),
        };
        // A first pass without questions is the final review, as in the
        // reference implementation.
        let pass = if questions.is_empty() {
            ReviewPass::Final
        } else {
            pass
        };
        let mut result = parse::parse(&completion.text, mode, pass)?;
        result.questions = questions;
        result.removed_sections = prepared.removed;
        Ok(result)
    }
}

/// The final result of a Best-mode review whose questions were not
/// answered: the first pass's review, without the questions.
pub fn finish_without_answers(mut first_pass: ReviewResult) -> ReviewResult {
    first_pass.pass = ReviewPass::Final;
    first_pass.questions.clear();
    first_pass
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::tests::{PAPER, counter, spec};
    use crate::client::tests::{
        body, completion_response, fake_server, template_response, tokenize_response,
    };
    use crate::prompts::tests::fake_prompts;
    use awm_core::Answer;
    use awm_core::report::Decision;

    const FAST_OUTPUT: &str = "Thinking.\n\n\\boxed_review{\n## Summary:\n\n\
                               A widget study.\n\n## Rating:\n\n5.5\n\n## Decision:\n\nReject\n}";

    /// Tokens the fake server reports for the prompt without a paper.
    const TEMPLATE_TOKENS: usize = 40;

    fn reviewer(url: &str, slot_context: u32) -> Reviewer {
        Reviewer::new(
            LlamaServerClient::new(url, "k"),
            counter(),
            fake_prompts(),
            slot_context,
        )
    }

    /// Responses for measuring the template: rendering and counting.
    fn template_round() -> [String; 2] {
        [
            template_response("TEMPLATE"),
            tokenize_response(TEMPLATE_TOKENS),
        ]
    }

    #[tokio::test]
    async fn fast_review() {
        let mut responses = template_round().to_vec();
        responses.extend([
            template_response("PROMPT"),
            tokenize_response(500),
            completion_response(FAST_OUTPUT, 500),
        ]);
        let mut server = fake_server(responses).await;
        let stages = Mutex::new(Vec::new());
        let result = reviewer(&server.url, 100_000)
            .review(
                &spec(PAPER),
                None,
                &|p| stages.lock().unwrap().push(p.stage),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.label, awm_core::REVIEW_LABEL);
        assert_eq!(result.pass, ReviewPass::Final);
        assert_eq!(result.decision, Some(Decision::Reject));
        assert_eq!(result.meta_review.ratings.rating, Some(5.5));
        assert_eq!(result.removed_sections[0].id, "references");
        let stages = stages.into_inner().unwrap();
        assert_eq!(stages[..2], ["preparing paper", "reading paper"]);
        assert!(stages[2..].iter().all(|s| s == "writing review"));

        let measured = body(&server.requests.recv().await.unwrap());
        assert_eq!(measured["messages"][0]["content"], "Fast: review quickly.");
        assert_eq!(measured["messages"][1]["content"], "");
        server.requests.recv().await.unwrap();
        let template = body(&server.requests.recv().await.unwrap());
        let paper = template["messages"][1]["content"].as_str().unwrap();
        assert!(paper.starts_with("# Widgets") && !paper.contains("[1] r1"));
        server.requests.recv().await.unwrap();
        let completion = body(&server.requests.recv().await.unwrap());
        assert_eq!(completion["prompt"], "PROMPT");
        assert_eq!(completion["n_predict"], 8192);
    }

    #[tokio::test]
    async fn over_budget_by_the_server_count() {
        let mut responses = template_round().to_vec();
        responses.extend([template_response("P"), tokenize_response(99_000)]);
        let server = fake_server(responses).await;
        let error = reviewer(&server.url, 100_000)
            .review(&spec(PAPER), None, &|_| {}, &CancellationToken::new())
            .await
            .unwrap_err();
        let ReviewError::ContextTooLong(plan) = error else {
            panic!("expected a context plan, got {error}");
        };
        assert_eq!(plan.overflow, 99_000 + 8_192 - 100_000);
        assert_eq!(plan.suggested_cuts[0], "acknowledgments");
    }

    #[tokio::test]
    async fn plan_measures_the_template_once() {
        // Template, paper and output reserve leave 10 tokens for the paper.
        let slot = TEMPLATE_TOKENS as u32 + 8_192 + 10;
        let server = fake_server(template_round().to_vec()).await;
        let reviewer = reviewer(&server.url, slot);
        let mut spec = spec(PAPER);
        let plan = reviewer.plan(&spec).await.unwrap();
        assert_eq!(plan.budget, 10);
        assert!(plan.overflow > 0 && !plan.suggested_cuts.is_empty());
        // The second plan reuses the measured template.
        spec.exclude_sections = vec!["method".into()];
        assert!(reviewer.plan(&spec).await.unwrap().total < plan.total);
        spec.paper = " \n".into();
        assert!(matches!(
            reviewer.plan(&spec).await,
            Err(ReviewError::InvalidInput(_))
        ));
    }

    #[tokio::test]
    async fn best_mode_asks_then_finishes() {
        let first_output = "I need background.\n\\boxed_questions{\n1. Is the widget cache new?\n\
                            2. Which baselines exist?\n}";
        let mut responses = template_round().to_vec();
        responses.extend([
            template_response("P1"),
            tokenize_response(500),
            completion_response(first_output, 500),
            template_response("P2"),
            tokenize_response(900),
            completion_response(FAST_OUTPUT, 900),
        ]);
        let mut server = fake_server(responses).await;
        let reviewer = reviewer(&server.url, 100_000);
        let mut spec = spec(PAPER);
        spec.mode = ReviewMode::Best;
        let cancel = CancellationToken::new();

        let first = reviewer
            .review(&spec, None, &|_| {}, &cancel)
            .await
            .unwrap();
        assert_eq!(first.pass, ReviewPass::First);
        assert_eq!(first.questions.len(), 2);

        let follow_up = FollowUp {
            first_pass: first.clone(),
            answers: vec![Answer {
                id: "q1".into(),
                text: "Prior caches exist [4].".into(),
            }],
        };
        let last = reviewer
            .review(&spec, Some(&follow_up), &|_| {}, &cancel)
            .await
            .unwrap();
        assert_eq!(last.pass, ReviewPass::Final);
        assert!(last.questions.is_empty());
        assert_eq!(last.decision, Some(Decision::Reject));

        for _ in 0..5 {
            server.requests.recv().await.unwrap();
        }
        let template = body(&server.requests.recv().await.unwrap());
        let messages = template["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[2]["role"], "assistant");
        assert_eq!(messages[2]["content"], first_output);
        assert_eq!(
            messages[3]["content"],
            "Q1: Is the widget cache new?\nContext: none\nReply: Prior caches exist [4].\n--\n\
             Q2: Which baselines exist?\nContext: missing\nReply: missing\n--"
        );

        let unanswered = finish_without_answers(first);
        assert_eq!(unanswered.pass, ReviewPass::Final);
        assert!(unanswered.questions.is_empty());
    }

    #[tokio::test]
    async fn first_pass_without_questions_is_final() {
        let mut responses = template_round().to_vec();
        responses.extend([
            template_response("P"),
            tokenize_response(500),
            completion_response(FAST_OUTPUT, 500),
        ]);
        let server = fake_server(responses).await;
        let mut spec = spec(PAPER);
        spec.mode = ReviewMode::Best;
        let result = reviewer(&server.url, 100_000)
            .review(&spec, None, &|_| {}, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.pass, ReviewPass::Final);
    }
}
