//! Executors: what runs a job of one kind.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use awm_client::WorkerClient;
use awm_core::{
    Assignment, ContextPlan, JobError, JobKind, JobResult, JobSpec, Progress, ReviewSpec,
    STE_DICTIONARY_ARTIFACT,
};
use awm_ste::{Dictionary, EXTRACTOR_VERSION};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::artifacts::ArtifactCache;

/// Where a running job reports progress. Only the latest report is kept, so
/// reporting never waits.
#[derive(Debug, Clone)]
pub struct ProgressSink {
    sender: Arc<watch::Sender<Progress>>,
}

impl ProgressSink {
    /// A sink and the receiver that sees its latest report.
    pub fn channel() -> (Self, watch::Receiver<Progress>) {
        let (sender, receiver) = watch::channel(Progress::default());
        let sink = Self {
            sender: Arc::new(sender),
        };
        (sink, receiver)
    }

    pub fn report(&self, progress: Progress) {
        self.sender.send_replace(progress);
    }

    pub fn stage(&self, stage: &str, done: u64, total: u64) {
        self.report(Progress::new(stage, done, total));
    }
}

#[async_trait]
pub trait Executor: Send + Sync + 'static {
    fn kind(&self) -> JobKind;

    /// The models and data files that results depend on, as they go into
    /// cache keys; reported to the server at registration.
    fn model_ids(&self) -> Vec<String>;

    /// Runs one attempt of `job`. Returns soon after `cancel` fires, with
    /// any error; the result of a cancelled job is discarded.
    ///
    /// A review result with pending questions ends the first pass of a
    /// Best-mode review; see [`JobResult::pending_questions`].
    async fn run(
        &self,
        job: Assignment,
        progress: ProgressSink,
        cancel: CancellationToken,
    ) -> Result<JobResult, JobError>;
}

/// Plans the context of a review without running it.
#[async_trait]
pub trait ContextPlanner: Send + Sync + 'static {
    async fn plan(&self, spec: &ReviewSpec) -> Result<ContextPlan, JobError>;
}

/// Device memory and models that executors hold between jobs.
#[async_trait]
pub trait Resources: Send + Sync + 'static {
    /// Frees everything held, for a pause. Called once no job runs.
    async fn release(&self) -> Result<(), JobError>;

    /// Frees what was unused for a while; called periodically.
    async fn release_idle(&self) -> Result<(), JobError>;

    fn loaded_models(&self) -> Vec<String>;

    fn memory_used(&self) -> u64;

    fn memory_budget(&self) -> u64;
}

/// The executors of one worker, at most one per kind.
#[derive(Clone, Default)]
pub struct Executors {
    by_kind: BTreeMap<JobKind, Arc<dyn Executor>>,
    planner: Option<Arc<dyn ContextPlanner>>,
    resources: Option<Arc<dyn Resources>>,
}

impl Executors {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `executor`, replacing one of the same kind.
    pub fn insert(&mut self, executor: Arc<dyn Executor>) {
        self.by_kind.insert(executor.kind(), executor);
    }

    pub fn set_planner(&mut self, planner: Arc<dyn ContextPlanner>) {
        self.planner = Some(planner);
    }

    pub fn get(&self, kind: JobKind) -> Option<&Arc<dyn Executor>> {
        self.by_kind.get(&kind)
    }

    pub fn planner(&self) -> Option<&Arc<dyn ContextPlanner>> {
        self.planner.as_ref()
    }

    pub fn set_resources(&mut self, resources: Arc<dyn Resources>) {
        self.resources = Some(resources);
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Executor>> {
        self.by_kind.values()
    }

    pub fn resources(&self) -> Option<&Arc<dyn Resources>> {
        self.resources.as_ref()
    }
}

/// Creates the executors of a worker once it reaches the server, which may
/// provide the data they need.
#[async_trait]
pub trait ExecutorSetup: Send + Sync + 'static {
    /// Called on every connection until it succeeds.
    async fn build(&self, client: &mut WorkerClient) -> Result<Executors, JobError>;
}

/// Executors that need nothing from the server.
#[async_trait]
impl ExecutorSetup for Executors {
    async fn build(&self, _client: &mut WorkerClient) -> Result<Executors, JobError> {
        Ok(self.clone())
    }
}

/// The executors of a CPU worker: STE checks with the dictionary of the
/// specification PDF, read locally or fetched from the server, and slop
/// scores.
pub struct CpuSetup {
    cache: ArtifactCache,
    local_pdf: Option<PathBuf>,
}

impl CpuSetup {
    pub fn new(cache: ArtifactCache, local_pdf: Option<PathBuf>) -> Self {
        Self { cache, local_pdf }
    }
}

#[async_trait]
impl ExecutorSetup for CpuSetup {
    async fn build(&self, client: &mut WorkerClient) -> Result<Executors, JobError> {
        let pdf = self
            .cache
            .get(client, STE_DICTIONARY_ARTIFACT, self.local_pdf.as_deref())
            .await?;
        let dictionary = load_dictionary(&self.cache, pdf).await?;
        tracing::info!(id = dictionary.id(), "loaded the STE dictionary");
        let mut executors = Executors::new();
        executors.insert(Arc::new(SteExecutor::new(Arc::new(dictionary))));
        executors.insert(Arc::new(SlopExecutor));
        Ok(executors)
    }
}

/// The dictionary of the specification `pdf`. Extraction is slow, so its
/// result is kept in `cache` under the PDF's hash and the extractor version.
pub async fn load_dictionary(cache: &ArtifactCache, pdf: Vec<u8>) -> Result<Dictionary, JobError> {
    let key = format!(
        "ste-index-{}-v{EXTRACTOR_VERSION}.postcard",
        blake3::hash(&pdf).to_hex()
    );
    if let Some(index) = cache.read_derived(&key).await? {
        match postcard::from_bytes(&index) {
            Ok(dictionary) => return Ok(dictionary),
            Err(error) => tracing::warn!(%error, key, "rebuilding an unreadable dictionary index"),
        }
    }

    tracing::info!("extracting the STE dictionary");
    let dictionary = tokio::task::spawn_blocking(move || Dictionary::from_pdf(&pdf))
        .await
        .map_err(|err| JobError::internal(format!("dictionary extraction failed: {err}")))?
        .map_err(|err| JobError::internal(format!("cannot extract the STE dictionary: {err}")))?;
    match postcard::to_stdvec(&dictionary) {
        Ok(index) => {
            if let Err(error) = cache.write_derived(&key, index).await {
                tracing::warn!(%error, "cannot cache the dictionary index");
            }
        }
        Err(error) => tracing::warn!(%error, "cannot encode the dictionary index"),
    }
    Ok(dictionary)
}

/// Runs STE checks with one dictionary.
pub struct SteExecutor {
    dictionary: Arc<awm_ste::Dictionary>,
}

impl SteExecutor {
    pub fn new(dictionary: Arc<awm_ste::Dictionary>) -> Self {
        Self { dictionary }
    }
}

#[async_trait]
impl Executor for SteExecutor {
    fn kind(&self) -> JobKind {
        JobKind::Ste
    }

    fn model_ids(&self) -> Vec<String> {
        vec![
            self.dictionary.id(),
            awm_ste::check::ENGINE_VERSION.to_owned(),
        ]
    }

    async fn run(
        &self,
        job: Assignment,
        progress: ProgressSink,
        cancel: CancellationToken,
    ) -> Result<JobResult, JobError> {
        let JobSpec::Ste(spec) = job.spec else {
            return Err(JobError::invalid_input(format!(
                "the STE executor cannot run a {} job",
                job.spec.kind()
            )));
        };
        progress.stage("checking", 0, 1);
        let dictionary = self.dictionary.clone();
        // The check cannot stop midway; after a cancellation it finishes on
        // the blocking pool and its result is dropped.
        let check = tokio::task::spawn_blocking(move || awm_ste::check(&dictionary, &spec));
        let report = tokio::select! {
            report = check => report.map_err(|err| JobError::internal(format!("the STE check failed: {err}")))?,
            () = cancel.cancelled() => return Err(JobError::new(awm_core::ErrorCode::Unavailable, "cancelled")),
        };
        progress.stage("checking", 1, 1);
        Ok(JobResult::Ste(report))
    }
}

/// Scores papers by the measures of `awm-slop`, which need no model.
pub struct SlopExecutor;

#[async_trait]
impl Executor for SlopExecutor {
    fn kind(&self) -> JobKind {
        JobKind::Slop
    }

    fn model_ids(&self) -> Vec<String> {
        vec![awm_slop::ANALYSIS_VERSION.to_owned()]
    }

    async fn run(
        &self,
        job: Assignment,
        progress: ProgressSink,
        cancel: CancellationToken,
    ) -> Result<JobResult, JobError> {
        let JobSpec::Slop(spec) = job.spec else {
            return Err(JobError::invalid_input(format!(
                "the slop executor cannot run a {} job",
                job.spec.kind()
            )));
        };
        progress.stage("scoring", 0, 1);
        // As with the STE check, a cancelled score finishes on the blocking
        // pool and its result is dropped.
        let score = tokio::task::spawn_blocking(move || awm_slop::score(&spec));
        let report = tokio::select! {
            report = score => report.map_err(|err| JobError::internal(format!("the slop score failed: {err}")))?,
            () = cancel.cancelled() => return Err(JobError::new(awm_core::ErrorCode::Unavailable, "cancelled")),
        };
        progress.stage("scoring", 1, 1);
        Ok(JobResult::Slop(report))
    }
}

#[cfg(test)]
mod tests {
    use awm_core::{JobId, SlopSpec, SteSpec, TextFormat, WritingType};
    use awm_ste::extract::Meaning;
    use awm_ste::{Entry, PartOfSpeech, Status};

    use super::*;

    fn dictionary() -> Dictionary {
        let entry = Entry {
            word: "close".into(),
            qualifier: None,
            part_of_speech: PartOfSpeech::Verb,
            status: Status::Approved,
            forms: vec!["closes".into()],
            meanings: vec![Meaning {
                text: "to move to a shut position".into(),
                examples: vec![],
            }],
            alternatives: vec![],
            help: vec![],
            examples: vec![],
            page: 1,
        };
        Dictionary::from_parts("ab".into(), vec![entry], vec![])
    }

    #[tokio::test]
    async fn dictionary_index_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtifactCache::new(dir.path());
        let pdf = b"%PDF-1.7 not a real specification".to_vec();
        let key = format!(
            "ste-index-{}-v{EXTRACTOR_VERSION}.postcard",
            blake3::hash(&pdf).to_hex()
        );
        let cached = dictionary();
        cache
            .write_derived(&key, postcard::to_stdvec(&cached).unwrap())
            .await
            .unwrap();
        // Extraction would fail on these bytes, so the index must come from
        // the cache.
        assert_eq!(load_dictionary(&cache, pdf).await.unwrap(), cached);
    }

    #[tokio::test]
    async fn ste_executor_checks_text() {
        let executor = SteExecutor::new(Arc::new(dictionary()));
        assert_eq!(
            executor.model_ids(),
            ["ste-dictionary:ab:v1", awm_ste::check::ENGINE_VERSION]
        );
        let job = Assignment {
            job_id: JobId::new(),
            attempt: 1,
            spec: JobSpec::Ste(SteSpec {
                text: "Close the valve.".into(),
                format: TextFormat::Plain,
                writing: WritingType::Procedural,
                technical_nouns: vec!["valve".into()],
                technical_verbs: vec![],
            }),
            follow_up: None,
        };
        let (sink, progress) = ProgressSink::channel();
        let result = executor
            .run(job, sink, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.kind(), JobKind::Ste);
        assert_eq!(*progress.borrow(), Progress::new("checking", 1, 1));
    }

    #[tokio::test]
    async fn slop_executor_scores_text() {
        let job = Assignment {
            job_id: JobId::new(),
            attempt: 1,
            spec: JobSpec::Slop(SlopSpec {
                text: "\\section{Introduction}\nAs \\citet{a} show, it works.\n".into(),
                format: TextFormat::Latex,
            }),
            follow_up: None,
        };
        let (sink, _) = ProgressSink::channel();
        let result = SlopExecutor
            .run(job, sink, CancellationToken::new())
            .await
            .unwrap();
        let JobResult::Slop(report) = result else {
            panic!("a slop result");
        };
        assert_eq!(report.measures.len(), 5);
    }
}
