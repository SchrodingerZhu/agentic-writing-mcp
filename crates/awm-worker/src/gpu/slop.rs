//! Slop scoring: the in-process Binoculars and detector backends, and the
//! executor that scores paragraphs and caches their signals.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use foyer::{Cache, CacheBuilder, S3FifoConfig};

use async_trait::async_trait;
use awm_core::report::{SlopReport, Span};
use awm_core::{
    Assignment, ErrorCode, JobError, JobKind, JobResult, JobSpec, SlopSpec, TextFormat,
};
use awm_llama::ModelParams;
use awm_slop::binoculars::{Binoculars, TokenTerms};
use awm_slop::calibrate::Thresholds;
use awm_slop::detector::{Detector, DetectorOutput};
use awm_slop::markers::MarkerSet;
use awm_slop::{SlopError, heatmap};
use tokio_util::sync::CancellationToken;
use tracing::info;

use super::prose::{LineIndex, Prose};
use super::residency::Residency;
use super::{Backend, BackendMemory, Health};
use crate::executors::{Executor, ProgressSink};

/// Version of how results are computed from the models: prose extraction,
/// aggregation and parsing. Reported with the model ids, which go into the
/// cache key, so a change here invalidates cached results.
const ANALYSIS_VERSION: &str = "slop-analysis-2";
/// Name of the Binoculars backend in the residency.
pub const BINOCULARS: &str = "binoculars";
/// Name of the detector backend in the residency.
pub const DETECTOR: &str = "detector";

/// Default size of the paragraph cache.
pub const PARAGRAPH_CACHE_BYTES: usize = 64 << 20;

type Loader<T> = Box<dyn Fn() -> Result<T, SlopError> + Send + Sync>;

/// A model loaded into this process while started.
pub struct InProcess<T> {
    name: String,
    required: u64,
    load: Arc<Loader<T>>,
    model: RwLock<Option<Arc<T>>>,
    lifecycle: tokio::sync::Mutex<()>,
}

impl<T: Send + Sync + 'static> InProcess<T> {
    /// A backend that runs `load` on a blocking thread to start, and expects
    /// the model to take `required` bytes.
    pub fn new(
        name: impl Into<String>,
        required: u64,
        load: impl Fn() -> Result<T, SlopError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            required,
            load: Arc::new(Box::new(load)),
            model: RwLock::new(None),
            lifecycle: tokio::sync::Mutex::new(()),
        }
    }

    /// The model while started.
    pub fn get(&self) -> Option<Arc<T>> {
        self.model.read().ok()?.clone()
    }

    fn set(&self, model: Option<Arc<T>>) -> Option<Arc<T>> {
        let mut slot = self.model.write().unwrap_or_else(|p| p.into_inner());
        std::mem::replace(&mut *slot, model)
    }
}

#[async_trait]
impl<T: Send + Sync + 'static> Backend for InProcess<T> {
    fn name(&self) -> &str {
        &self.name
    }

    async fn start(&self) -> Result<(), JobError> {
        let _lifecycle = self.lifecycle.lock().await;
        if self.get().is_some() {
            return Ok(());
        }
        let load = self.load.clone();
        let model = tokio::task::spawn_blocking(move || (*load)())
            .await
            .map_err(|error| {
                JobError::internal(format!("loading {} failed: {error}", self.name))
            })??;
        self.set(Some(Arc::new(model)));
        info!(backend = %self.name, "loaded");
        Ok(())
    }

    async fn stop(&self) -> Result<(), JobError> {
        let _lifecycle = self.lifecycle.lock().await;
        if let Some(model) = self.set(None) {
            // Running jobs hold their own reference; the memory is freed when
            // the last one drops it. Freeing can take a while, so not here.
            tokio::task::spawn_blocking(move || drop(model))
                .await
                .map_err(|error| JobError::internal(format!("unloading failed: {error}")))?;
        }
        Ok(())
    }

    async fn health(&self) -> Health {
        if self.get().is_some() {
            Health::Ready
        } else {
            Health::Stopped
        }
    }

    fn memory(&self) -> BackendMemory {
        BackendMemory {
            used: if self.get().is_some() {
                self.required
            } else {
                0
            },
            required: self.required,
        }
    }
}

/// The Binoculars observer and performer, from GGUF files.
pub fn binoculars_backend(
    observer: PathBuf,
    performer: PathBuf,
    required: u64,
) -> InProcess<Binoculars> {
    InProcess::new(BINOCULARS, required, move || {
        Binoculars::load(&observer, &performer, &ModelParams::default())
    })
}

/// The detector, from its downloaded repository.
pub fn detector_backend(dir: PathBuf, required: u64) -> InProcess<Detector> {
    InProcess::new(DETECTOR, required, move || Detector::load(&dir))
}

/// The signals of one paragraph, with offsets relative to it.
#[derive(Debug, Clone, PartialEq)]
struct ParagraphSignals {
    binoculars: TokenTerms,
    detector: DetectorOutput,
}

impl ParagraphSignals {
    fn weight(&self) -> usize {
        let binoculars = self.binoculars.offsets.len() * (16 + 8);
        let detector = self.detector.offsets.len() * (16 + 8);
        binoculars + detector + 128
    }
}

type ParagraphKey = [u8; 32];

/// Signals of recently scored paragraphs, so a revised document only scores
/// the paragraphs that changed. S3-FIFO eviction, weighted by entry size.
struct ParagraphCache {
    inner: Cache<ParagraphKey, Arc<ParagraphSignals>>,
}

impl ParagraphCache {
    fn new(capacity: usize) -> Self {
        Self {
            inner: CacheBuilder::new(capacity)
                .with_name("slop-paragraphs")
                // Few jobs touch it at once; one shard keeps the bound exact.
                .with_shards(1)
                .with_weighter(|_key: &ParagraphKey, signals: &Arc<ParagraphSignals>| {
                    signals.weight()
                })
                .with_eviction_config(S3FifoConfig::default())
                .build(),
        }
    }

    fn get(&self, key: &ParagraphKey) -> Option<Arc<ParagraphSignals>> {
        self.inner.get(key).map(|entry| Arc::clone(entry.value()))
    }

    fn insert(&self, key: ParagraphKey, signals: Arc<ParagraphSignals>) {
        self.inner.insert(key, signals);
    }
}

/// Scores slop with Binoculars, the detector and the phrase markers.
pub struct SlopExecutor {
    residency: Arc<Residency>,
    binoculars: Arc<InProcess<Binoculars>>,
    detector: Arc<InProcess<Detector>>,
    thresholds: Thresholds,
    model_ids: Vec<String>,
    cache: ParagraphCache,
}

impl SlopExecutor {
    /// An executor whose backends are registered with `residency`.
    pub fn new(
        residency: Arc<Residency>,
        binoculars: Arc<InProcess<Binoculars>>,
        detector: Arc<InProcess<Detector>>,
        thresholds: Thresholds,
        model_ids: Vec<String>,
    ) -> Self {
        residency.add(binoculars.clone());
        residency.add(detector.clone());
        Self {
            residency,
            binoculars,
            detector,
            thresholds,
            model_ids,
            cache: ParagraphCache::new(PARAGRAPH_CACHE_BYTES),
        }
    }

    pub fn residency(&self) -> &Residency {
        &self.residency
    }

    fn key(&self, paragraph: &str) -> ParagraphKey {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"slop-paragraph\0");
        hasher.update(&JobKind::Slop.analyzer_version().to_le_bytes());
        for id in &self.model_ids {
            hasher.update(id.as_bytes());
            hasher.update(b"\0");
        }
        hasher.update(paragraph.as_bytes());
        *hasher.finalize().as_bytes()
    }

    /// Scores the paragraphs that are not cached.
    async fn score_missing(
        &self,
        prose: &Prose,
        paragraphs: &[std::ops::Range<usize>],
        signals: &mut [Option<Arc<ParagraphSignals>>],
        keys: &[ParagraphKey],
        progress: &ProgressSink,
        cancel: &CancellationToken,
    ) -> Result<(), JobError> {
        let missing: Vec<usize> = (0..signals.len())
            .filter(|&i| signals[i].is_none())
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        progress.stage("loading models", 0, 0);
        let _binoculars_guard = self.residency.acquire(BINOCULARS).await?;
        let _detector_guard = self.residency.acquire(DETECTOR).await?;
        let not_loaded = || JobError::new(ErrorCode::Unavailable, "the slop models were unloaded");
        let binoculars = self.binoculars.get().ok_or_else(not_loaded)?;
        let detector = self.detector.get().ok_or_else(not_loaded)?;

        let total = missing.len() as u64;
        for (done, i) in missing.into_iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(SlopError::Cancelled.into());
            }
            progress.stage("scoring", done as u64, total);
            let text: Arc<str> = prose.text[paragraphs[i].clone()].into();
            let terms = tokio::task::spawn_blocking({
                let (binoculars, text, cancel) = (binoculars.clone(), text.clone(), cancel.clone());
                move || binoculars.token_terms(&text, &cancel)
            });
            let output = tokio::task::spawn_blocking({
                let (detector, text, cancel) = (detector.clone(), text.clone(), cancel.clone());
                move || detector.score(&text, &cancel)
            });
            let (terms, output) = tokio::join!(terms, output);
            let joined = |error: tokio::task::JoinError| {
                JobError::internal(format!("scoring failed: {error}"))
            };
            let binoculars = match terms.map_err(joined)? {
                Ok(terms) => terms,
                // A paragraph of a single token (a leftover of the markup) has
                // no Binoculars terms; the other paragraphs still count.
                Err(SlopError::InvalidInput(_)) => TokenTerms::default(),
                Err(error) => return Err(error.into()),
            };
            let paragraph = Arc::new(ParagraphSignals {
                binoculars,
                detector: output.map_err(joined)??,
            });
            self.cache.insert(keys[i], paragraph.clone());
            signals[i] = Some(paragraph);
        }
        progress.stage("scoring", total, total);
        Ok(())
    }
}

#[async_trait]
impl Executor for SlopExecutor {
    fn kind(&self) -> JobKind {
        JobKind::Slop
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
        let JobSpec::Slop(spec) = job.spec else {
            return Err(JobError::invalid_input(
                "the slop executor runs slop jobs only",
            ));
        };
        let prose = Prose::new(&spec.text, spec.format);
        let paragraphs = prose.paragraphs();
        if paragraphs.is_empty() {
            return Err(JobError::invalid_input("the text has no prose to score"));
        }
        let keys: Vec<ParagraphKey> = paragraphs
            .iter()
            .map(|range| self.key(&prose.text[range.clone()]))
            .collect();
        let mut signals: Vec<_> = keys.iter().map(|key| self.cache.get(key)).collect();
        let cached = signals.iter().filter(|s| s.is_some()).count();
        info!(paragraphs = paragraphs.len(), cached, "scoring");
        self.score_missing(&prose, &paragraphs, &mut signals, &keys, &progress, &cancel)
            .await?;

        let parts: Vec<(usize, &ParagraphSignals)> = paragraphs
            .iter()
            .zip(&signals)
            .filter_map(|(range, signals)| Some((range.start, signals.as_deref()?)))
            .collect();
        let (binoculars, detector) = combine(&parts);
        let markers = MarkerSet::bundled().find(&prose.text);
        let prose_spec = SlopSpec {
            text: prose.text.clone(),
            format: TextFormat::Plain,
            token_level: spec.token_level,
        };
        let mut report = heatmap::build_report(
            &prose_spec,
            &binoculars,
            &detector,
            markers,
            &self.thresholds,
        )?;
        map_to_source(&mut report, &prose, &spec.text);
        Ok(JobResult::Slop(report))
    }
}

/// The signals of the whole text from those of its paragraphs, each at its
/// byte offset. The detector logit of the text is the token-weighted mean of
/// the paragraph logits, so every token term is rescaled by its paragraph's
/// share of the tokens.
fn combine(parts: &[(usize, &ParagraphSignals)]) -> (TokenTerms, DetectorOutput) {
    let mut binoculars = TokenTerms::default();
    let total_tokens: usize = parts.iter().map(|(_, s)| s.detector.token_count).sum();
    let mut detector = DetectorOutput {
        token_count: total_tokens,
        ..DetectorOutput::default()
    };
    for &(offset, signals) in parts {
        let shift = |&(start, end): &(usize, usize)| (start + offset, end + offset);
        binoculars
            .offsets
            .extend(signals.binoculars.offsets.iter().map(shift));
        binoculars.nll.extend(&signals.binoculars.nll);
        binoculars.xent.extend(&signals.binoculars.xent);

        let part = &signals.detector;
        let share = part.token_count as f64 / total_tokens.max(1) as f64;
        detector.offsets.extend(part.offsets.iter().map(shift));
        detector
            .contributions
            .extend(part.contributions.iter().map(|c| c * share));
        detector.special += part.special * share;
        detector.logit += part.logit * share;
    }
    detector.probability = 1.0 / (1.0 + (-detector.logit).exp());
    (binoculars, detector)
}

/// Moves every span of `report` from the prose to the source text.
fn map_to_source(report: &mut SlopReport, prose: &Prose, source: &str) {
    let index = LineIndex::new(source);
    let map =
        |span: &mut Span| *span = index.span(prose.source_range(span.start_byte..span.end_byte));
    for sentence in &mut report.sentences {
        map(&mut sentence.span);
        for marker in &mut sentence.markers {
            map(&mut marker.span);
        }
    }
    for span in &mut report.top_spans {
        map(&mut span.span);
    }
    for token in report.tokens.iter_mut().flatten() {
        let range = prose.source_range(token.start_byte..token.end_byte);
        token.start_byte = range.start;
        token.end_byte = range.end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signals(tokens: usize, logit: f64) -> ParagraphSignals {
        let offsets: Vec<(usize, usize)> = (0..tokens).map(|i| (i, i + 1)).collect();
        // Each window adds [CLS] and [SEP].
        let token_count = tokens + 2;
        let term = logit / token_count as f64;
        ParagraphSignals {
            binoculars: TokenTerms {
                offsets: offsets.clone(),
                nll: vec![1.0; tokens],
                xent: vec![2.0; tokens],
                ..TokenTerms::default()
            },
            detector: DetectorOutput {
                probability: 0.0,
                logit,
                offsets,
                contributions: vec![term; tokens],
                special: 2.0 * term,
                token_count,
            },
        }
    }

    #[test]
    fn combined_logit_is_the_token_weighted_mean() {
        let a = signals(2, 1.0);
        let b = signals(6, -1.0);
        let (binoculars, detector) = combine(&[(0, &a), (10, &b)]);
        assert_eq!(binoculars.offsets[2], (10, 11));
        assert_eq!(binoculars.score(0..8), Some(0.5));
        // 4 and 8 tokens with [CLS] and [SEP].
        let expected = (4.0 - 8.0) / 12.0;
        assert!((detector.logit - expected).abs() < 1e-12);
        let sum: f64 = detector.contributions.iter().sum::<f64>() + detector.special;
        assert!((sum - expected).abs() < 1e-12);
        assert_eq!(detector.token_count, 12);
    }

    #[test]
    fn cache_stays_within_its_weight() {
        let one = Arc::new(signals(1, 0.0));
        let weight = one.weight();
        let cache = ParagraphCache::new(2 * weight);
        cache.insert([1; 32], one.clone());
        assert!(cache.get(&[1; 32]).is_some());
        for key in 2..10u8 {
            cache.insert([key; 32], one.clone());
        }
        assert!(cache.inner.usage() <= 2 * weight);
        assert!(cache.get(&[9; 32]).is_some());
    }

    #[test]
    fn report_spans_point_into_the_source() {
        let source = "# The introduction\n\nThe *quick* brown fox.\n";
        let prose = Prose::new(source, TextFormat::Markdown);
        assert_eq!(prose.text, "The quick brown fox.\n");
        let start = prose.text.find("quick").unwrap();
        let index = LineIndex::new(&prose.text);
        let mut report = SlopReport {
            signals: awm_core::report::SlopSignals {
                binoculars: awm_core::report::BinocularsSignal {
                    score: 1.0,
                    thresholds: awm_core::report::BinocularsThresholds {
                        low_fpr: 0.85,
                        best_accuracy: 0.9,
                        calibrated: false,
                    },
                },
                detector: awm_core::report::DetectorSignal {
                    probability: 0.5,
                    threshold: 0.5,
                },
                markers: awm_core::report::MarkerSignal {
                    count: 0,
                    per_thousand_words: 0.0,
                },
            },
            sentences: vec![awm_core::report::SlopSentence {
                span: index.span(start..start + 5),
                text: "quick".into(),
                binoculars: None,
                detector_contribution: 0.0,
                markers: vec![],
                rank_score: 0.0,
            }],
            top_spans: vec![],
            tokens: None,
        };
        map_to_source(&mut report, &prose, source);
        let span = report.sentences[0].span;
        assert_eq!(&source[span.start_byte..span.end_byte], "quick");
        assert_eq!((span.line, span.col), (3, 6));
    }

    #[tokio::test]
    async fn in_process_backends_load_and_unload() {
        let backend = InProcess::new("model", 10, || Ok(5_u32));
        assert_eq!(backend.memory().used, 0);
        backend.start().await.unwrap();
        assert_eq!(backend.get().as_deref(), Some(&5));
        assert_eq!(backend.health().await, Health::Ready);
        assert_eq!(backend.memory().used, 10);
        backend.stop().await.unwrap();
        assert!(backend.get().is_none());

        let failing = InProcess::<u32>::new("broken", 10, || {
            Err(SlopError::InvalidInput("no weights".into()))
        });
        assert!(failing.start().await.is_err());
        assert_eq!(failing.health().await, Health::Stopped);
    }
}
