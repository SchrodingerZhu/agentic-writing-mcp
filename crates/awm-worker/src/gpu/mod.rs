//! GPU worker: inference backends, model residency, model provisioning and
//! the slop and review executors.
//!
//! [`GpuSetup`] builds them from the worker configuration. Before the worker
//! first registers, it provisions the models and runs the review validation
//! gate; the executors of the kinds that are ready then share one
//! [`Residency`](residency::Residency). Models load on first use and unload
//! when idle or when the worker pauses.

mod gguf;
pub mod manifest;
pub mod memory;
mod prose;
pub mod provision;
pub mod residency;
pub mod review;
pub mod slop;
pub mod supervisor;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use awm_client::WorkerClient;
use awm_core::config::{GpuConfig, Quantization};
use awm_core::{ErrorCode, JobError, WorkerConfig};
use awm_review::{PromptSet, PromptSource};
use awm_slop::calibrate::Thresholds;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::executors::{ExecutorSetup, Executors, ProgressSink, Resources};
use manifest::Validation;
use memory::MemoryProbe;
use provision::{ProvisionedModel, Provisioner};
use residency::Residency;
pub use review::{GateReport, REVIEWER, ReviewExecutor};
pub use slop::{BINOCULARS, DETECTOR, SlopExecutor};
use supervisor::{LlamaServer, LlamaServerOptions};

/// Host memory for the prompt cache of `llama-server`, in MiB.
const PROMPT_CACHE_MIB: u32 = 8192;
/// Device memory of a server beyond its weights and KV cache, such as
/// compute buffers.
const SERVER_OVERHEAD: u64 = 2 << 30;
/// Memory of an in-process model beyond its weights.
const IN_PROCESS_OVERHEAD: u64 = 1 << 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Stopped,
    Starting,
    Ready,
    Failed(String),
}

/// Device memory of a backend, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackendMemory {
    /// Held now.
    pub used: u64,
    /// Held once started; what residency plans with.
    pub required: u64,
}

/// Something that holds models in device memory while started: a supervised
/// `llama-server` process, or models loaded into this process.
#[async_trait]
pub trait Backend: Send + Sync + 'static {
    /// Unique name, such as the id of the model it serves.
    fn name(&self) -> &str;

    /// Loads the models; returns once the backend is ready. Starting a
    /// started backend does nothing.
    async fn start(&self) -> Result<(), JobError>;

    /// Unloads the models and frees their device memory. Stopping a stopped
    /// backend does nothing.
    async fn stop(&self) -> Result<(), JobError>;

    async fn health(&self) -> Health;

    fn memory(&self) -> BackendMemory;
}

/// Device memory and loaded models of a GPU worker, for its heartbeats and
/// pauses.
pub struct GpuResources {
    residency: Arc<Residency>,
    probe: MemoryProbe,
    server: std::sync::Mutex<Option<Arc<LlamaServer>>>,
}

impl GpuResources {
    pub fn residency(&self) -> &Arc<Residency> {
        &self.residency
    }

    fn set_server(&self, server: Arc<LlamaServer>) {
        if let Ok(mut slot) = self.server.lock() {
            *slot = Some(server);
        }
    }

    /// Processes this worker started, whose memory counts where the device
    /// reports none.
    fn children(&self) -> Vec<u32> {
        self.server
            .lock()
            .ok()
            .and_then(|server| server.as_ref()?.endpoint()?.pid)
            .into_iter()
            .collect()
    }
}

#[async_trait]
impl Resources for GpuResources {
    async fn release(&self) -> Result<(), JobError> {
        self.residency.unload_all().await
    }

    async fn release_idle(&self) -> Result<(), JobError> {
        self.residency.unload_idle().await
    }

    fn loaded_models(&self) -> Vec<String> {
        self.residency.loaded()
    }

    /// What the device reports in use, or the estimate of the loaded models.
    fn memory_used(&self) -> u64 {
        self.probe
            .sample(&self.children())
            .map_or_else(|| self.residency.memory_used(), |sample| sample.used)
    }

    fn memory_budget(&self) -> u64 {
        self.residency.budget()
    }
}

/// The outcome of [`GpuWorker::prepare`] per job kind.
#[derive(Debug)]
pub struct Readiness {
    pub slop: Result<(), JobError>,
    /// The validation gate of the reviewer model that is used, or of the
    /// last one tried when none passed.
    pub review: Result<GateReport, JobError>,
}

/// The backends and executors of a GPU worker.
pub struct GpuWorker {
    gpu: GpuConfig,
    review_slots: u32,
    cache_dir: PathBuf,
    resources: Arc<GpuResources>,
    provisioner: Provisioner,
    slop: Option<Arc<SlopExecutor>>,
    review: Option<Arc<ReviewExecutor>>,
}

impl GpuWorker {
    /// Checks the GPU settings of `config` and sets up an empty residency.
    pub fn new(config: &WorkerConfig) -> Result<Self, JobError> {
        let gpu = config
            .gpu
            .clone()
            .ok_or_else(|| JobError::invalid_input("a GPU worker needs a [gpu] section"))?;
        let probe = MemoryProbe::detect(gpu.backend);
        let budget = match gpu.memory_budget {
            Some(budget) => budget.bytes(),
            None => probe
                .sample(&[])
                .map(|sample| sample.total)
                .ok_or_else(|| {
                    JobError::invalid_input("the device reports no memory; set gpu.memory_budget")
                })?,
        };
        info!(budget, backend = %gpu.backend, "GPU memory budget");
        let residency = Arc::new(Residency::new(
            budget,
            Duration::from_secs(gpu.idle_unload_secs),
        ));
        let provisioner = Provisioner::new(&config.cache_dir, gpu.hf_token_file.as_deref());
        Ok(Self {
            review_slots: config.slots.review,
            cache_dir: config.cache_dir.clone(),
            resources: Arc::new(GpuResources {
                residency,
                probe,
                server: std::sync::Mutex::new(None),
            }),
            provisioner,
            slop: None,
            review: None,
            gpu,
        })
    }

    pub fn resources(&self) -> &Arc<GpuResources> {
        &self.resources
    }

    pub fn provisioner(&self) -> &Provisioner {
        &self.provisioner
    }

    fn residency(&self) -> &Arc<Residency> {
        &self.resources.residency
    }

    /// Provisions the models and validates the reviewer, for the kinds not
    /// prepared yet. A kind whose models fail stays without an executor;
    /// the other kind is unaffected.
    pub async fn prepare(
        &mut self,
        progress: &ProgressSink,
        cancel: &CancellationToken,
    ) -> Readiness {
        let slop = if self.slop.is_some() {
            Ok(())
        } else {
            self.prepare_slop(progress).await
        };
        if let Err(error) = &slop {
            warn!(%error, "slop scoring is not available");
        }
        let review = self.prepare_review(progress, cancel).await;
        match &review {
            Err(error) => warn!(%error, "paper review is not available"),
            Ok(gate) if !gate.passed => {
                warn!(detail = %gate.detail, "paper review is not available")
            }
            Ok(_) => {}
        }
        Readiness { slop, review }
    }

    async fn prepare_slop(&mut self, progress: &ProgressSink) -> Result<(), JobError> {
        let models = self.gpu.models.clone();
        let observer = self.provisioner.ensure(&models.observer, progress).await?;
        let performer = self.provisioner.ensure(&models.performer, progress).await?;
        let detector = self.provisioner.ensure(&models.detector, progress).await?;
        let (Some(observer_gguf), Some(performer_gguf)) = (observer.gguf, performer.gguf) else {
            return Err(JobError::invalid_input(
                "the Binoculars models need a quantization, since they load as GGUF",
            ));
        };
        let binoculars_memory =
            file_size(&observer_gguf)? + file_size(&performer_gguf)? + IN_PROCESS_OVERHEAD;
        let detector_memory =
            file_size(&detector.dir.join("model.safetensors"))? + IN_PROCESS_OVERHEAD;
        let executor = SlopExecutor::new(
            self.residency().clone(),
            Arc::new(slop::binoculars_backend(
                observer_gguf,
                performer_gguf,
                binoculars_memory,
            )),
            Arc::new(slop::detector_backend(detector.dir, detector_memory)),
            Thresholds::from_config(&self.gpu.slop_thresholds),
            vec![
                models.observer.id(),
                models.performer.id(),
                models.detector.id(),
            ],
        );
        self.slop = Some(Arc::new(executor));
        Ok(())
    }

    /// Provisions the configured reviewer and runs the validation gate on
    /// it, once per GGUF file. When it fails, F16 weights are tried.
    async fn prepare_review(
        &mut self,
        progress: &ProgressSink,
        cancel: &CancellationToken,
    ) -> Result<GateReport, JobError> {
        if self.review.is_some() {
            return Ok(GateReport {
                passed: true,
                detail: "validated before".into(),
            });
        }
        let prompts = PromptSource::new(&self.cache_dir)
            .load(&reqwest::Client::new())
            .await?;
        let configured = self.gpu.models.reviewer.clone();
        let mut candidates = vec![configured.clone()];
        if configured
            .quantization
            .is_some_and(|q| q != Quantization::F16)
        {
            let mut f16 = configured;
            f16.quantization = Some(Quantization::F16);
            candidates.push(f16);
        }
        let mut last = None;
        for spec in candidates {
            let model = self.provisioner.ensure(&spec, progress).await?;
            let executor = Arc::new(self.review_executor(&model, prompts.clone())?);
            let gate = match self.provisioner.validation(&model)? {
                Some(recorded) => GateReport {
                    passed: recorded.passed,
                    detail: recorded.detail,
                },
                None => {
                    progress.stage("validating the reviewer", 0, 0);
                    let gate = executor.validate(cancel).await?;
                    let validation = Validation {
                        passed: gate.passed,
                        at: jiff::Timestamp::now(),
                        detail: gate.detail.clone(),
                    };
                    self.provisioner
                        .record_validation(&model, validation)
                        .await?;
                    gate
                }
            };
            if gate.passed {
                info!(model = %spec.id(), "reviewer ready");
                self.resources.set_server(executor.server().clone());
                self.review = Some(executor);
                return Ok(gate);
            }
            warn!(model = %spec.id(), detail = %gate.detail, "reviewer failed the validation gate");
            self.residency().unload(REVIEWER).await?;
            last = Some(gate);
        }
        Ok(last.expect("there is at least one candidate"))
    }

    fn review_executor(
        &self,
        model: &ProvisionedModel,
        prompts: PromptSet,
    ) -> Result<ReviewExecutor, JobError> {
        let gguf = model.gguf.clone().ok_or_else(|| {
            JobError::invalid_input("the reviewer needs a quantization, since it runs as GGUF")
        })?;
        let slots = self.review_slots.max(1);
        let context = u64::from(self.gpu.review_context) * u64::from(slots);
        let required = server_memory(&gguf, context)?;
        let options = LlamaServerOptions {
            binary: self.gpu.llama_server.clone(),
            model: gguf,
            slot_context: self.gpu.review_context,
            slots,
            cache_ram_mib: Some(PROMPT_CACHE_MIB),
            slot_save_dir: self.cache_dir.join("slots").join(REVIEWER),
            extra_args: Vec::new(),
        };
        let server = Arc::new(LlamaServer::new(REVIEWER.to_owned(), options, required));
        ReviewExecutor::new(
            self.residency().clone(),
            server,
            &model.dir.join("tokenizer.json"),
            prompts,
            vec![model.spec.id()],
        )
    }

    /// An executor for each ready kind, the review context planner, and the
    /// shared resources.
    pub fn executors(&self) -> Executors {
        let mut executors = Executors::new();
        if let Some(slop) = &self.slop {
            executors.insert(slop.clone());
        }
        if let Some(review) = &self.review {
            executors.insert(review.clone());
            executors.set_planner(review.clone());
        }
        executors.set_resources(self.resources.clone());
        executors
    }
}

/// Creates the GPU executors when the worker first connects: provisioning
/// and validation run then, and run again on the next connection while no
/// kind is ready.
pub struct GpuSetup {
    worker: tokio::sync::Mutex<GpuWorker>,
}

impl GpuSetup {
    pub fn new(config: &WorkerConfig) -> Result<Self, JobError> {
        Ok(Self {
            worker: tokio::sync::Mutex::new(GpuWorker::new(config)?),
        })
    }
}

#[async_trait]
impl ExecutorSetup for GpuSetup {
    async fn build(&self, _client: &mut WorkerClient) -> Result<Executors, JobError> {
        let mut worker = self.worker.lock().await;
        let (progress, _) = ProgressSink::channel();
        let readiness = worker.prepare(&progress, &CancellationToken::new()).await;
        let executors = worker.executors();
        if executors.iter().next().is_some() {
            return Ok(executors);
        }
        Err(match (readiness.slop, readiness.review) {
            (Err(error), _) | (_, Err(error)) => error,
            (Ok(()), Ok(gate)) => JobError::new(ErrorCode::Unavailable, gate.detail),
        })
    }
}

/// Device memory of a server for `gguf` with `context` tokens of KV cache.
fn server_memory(gguf: &Path, context: u64) -> Result<u64, JobError> {
    let kv_cache = match gguf::ModelShape::read(gguf) {
        Ok(shape) => shape.kv_cache_bytes(context),
        Err(error) => {
            warn!(%error, "cannot estimate the KV cache size");
            0
        }
    };
    Ok(file_size(gguf)? + kv_cache + SERVER_OVERHEAD)
}

fn file_size(path: &Path) -> Result<u64, JobError> {
    std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .map_err(|error| JobError::internal(format!("cannot read {}: {error}", path.display())))
}
