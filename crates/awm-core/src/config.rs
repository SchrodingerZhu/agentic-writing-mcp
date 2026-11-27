//! TOML configuration of the server, gateway and workers.
//!
//! Unknown keys are rejected, so a typo fails at start-up instead of being
//! ignored. Paths of secrets point at files, for example under
//! `$CREDENTIALS_DIRECTORY`; secrets never appear in the configuration itself.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::job::JobKind;
use crate::node::WorkerRole;
use crate::principal::Principal;

pub const DEFAULT_CLIENT_SOCKET: &str = "/run/agentic-writing/client.sock";
pub const DEFAULT_STATE_DIR: &str = "/var/lib/agentic-writing";
pub const DEFAULT_CACHE_DIR: &str = "/var/cache/agentic-writing";

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {}: {source}", path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid configuration in {}: {source}", path.display())]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
}

/// Reads a TOML configuration file.
pub fn load<T: DeserializeOwned>(path: &Path) -> Result<T, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_owned(),
        source,
    })?;
    toml::from_str(&text).map_err(|source| ConfigError::Parse {
        path: path.to_owned(),
        source,
    })
}

/// The kernel's host name, the default host part of principals and the
/// default node name of workers.
pub fn local_hostname() -> std::io::Result<String> {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname")?;
    Ok(name.trim().to_owned())
}

// ---------------------------------------------------------------------------
// Server

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// TCP address for workers and gateways.
    pub listen: SocketAddr,
    /// Unix socket for local clients.
    #[serde(default = "default_client_socket")]
    pub client_socket: PathBuf,
    /// Host part of the principals of local clients; defaults to the host name.
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default = "default_state_dir")]
    pub state_dir: PathBuf,
    #[serde(default = "default_cache_dir")]
    pub cache_dir: PathBuf,
    /// File with the token that workers and gateways present.
    pub cluster_token_file: PathBuf,
    /// Users allowed to run admin actions: `user` for that user on any host,
    /// or `user@host`.
    #[serde(default)]
    pub admins: Vec<String>,
    #[serde(default)]
    pub artifacts: ArtifactsConfig,
    #[serde(default)]
    pub result_cache: ResultCacheConfig,
    #[serde(default)]
    pub jobs: JobsConfig,
}

impl ServerConfig {
    pub fn is_admin(&self, principal: &Principal) -> bool {
        self.admins.iter().any(|entry| match entry.split_once('@') {
            Some((user, host)) => user == principal.user && host == principal.host,
            None => *entry == principal.user,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ArtifactsConfig {
    /// The user's copy of the ASD-STE100 specification (PDF).
    pub ste_dictionary: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResultCacheConfig {
    pub memory: ByteSize,
    pub disk: ByteSize,
}

impl Default for ResultCacheConfig {
    fn default() -> Self {
        Self {
            memory: ByteSize::mib(256),
            disk: ByteSize::gib(4),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JobsConfig {
    /// Finished jobs are deleted after this many days.
    pub retention_days: u32,
    /// Attempts before a job that keeps losing its worker fails.
    pub max_attempts: u32,
    /// A running job is requeued when its worker sends no heartbeat for this long.
    pub lease_secs: u64,
    pub heartbeat_secs: u64,
    /// A Best-mode review without answers after this long finishes with its
    /// first-pass review.
    pub answer_timeout_secs: u64,
    /// Queued jobs gain one priority level per this many seconds of waiting.
    pub aging_secs: u64,
    /// Upper limit for long polls.
    pub max_wait_secs: u64,
    /// Jobs returned by a list request without a limit.
    pub default_list_limit: u32,
}

impl Default for JobsConfig {
    fn default() -> Self {
        Self {
            retention_days: 14,
            max_attempts: 3,
            lease_secs: 30,
            heartbeat_secs: 5,
            answer_timeout_secs: 3600,
            aging_secs: 60,
            max_wait_secs: 60,
            default_list_limit: 50,
        }
    }
}

// ---------------------------------------------------------------------------
// Gateway

/// A gateway serves the local client socket on a host without the server and
/// forwards requests to the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayConfig {
    /// URL of the server, for example `http://server.example:7400`.
    pub server: String,
    #[serde(default = "default_client_socket")]
    pub client_socket: PathBuf,
    /// Host part of the principals of local clients; defaults to the host name.
    #[serde(default)]
    pub host: Option<String>,
    pub cluster_token_file: PathBuf,
}

// ---------------------------------------------------------------------------
// Worker

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerConfig {
    /// URL of the server, for example `http://server.example:7400`.
    pub server: String,
    pub cluster_token_file: PathBuf,
    /// Node name reported to the server; defaults to the host name.
    #[serde(default)]
    pub node: Option<String>,
    #[serde(default = "default_state_dir")]
    pub state_dir: PathBuf,
    #[serde(default = "default_cache_dir")]
    pub cache_dir: PathBuf,
    /// Local control socket; defaults to `/run/agentic-writing/worker-<role>.sock`.
    #[serde(default)]
    pub control_socket: Option<PathBuf>,
    /// Upper limit of the delay between reconnection attempts.
    #[serde(default = "default_max_backoff_secs")]
    pub max_backoff_secs: u64,
    /// A local copy of the ASD-STE100 specification PDF; when unset, CPU
    /// workers fetch it from the server.
    #[serde(default)]
    pub ste_dictionary: Option<PathBuf>,
    #[serde(default)]
    pub slots: SlotConfig,
    #[serde(default)]
    pub gpu: Option<GpuConfig>,
}

impl WorkerConfig {
    pub fn control_socket(&self, role: WorkerRole) -> PathBuf {
        self.control_socket
            .clone()
            .unwrap_or_else(|| PathBuf::from(format!("/run/agentic-writing/worker-{role}.sock")))
    }

    /// Slots per job kind for a worker of `role`.
    pub fn slots(&self, role: WorkerRole) -> Vec<(JobKind, u32)> {
        role.kinds()
            .iter()
            .map(|&kind| (kind, self.slots.get(kind)))
            .collect()
    }

    /// The inference backend reported to the server: `cpu` for CPU workers,
    /// otherwise the configured GPU backend.
    pub fn backend(&self, role: WorkerRole) -> &'static str {
        match (role, &self.gpu) {
            (WorkerRole::Gpu, Some(gpu)) => gpu.backend.as_str(),
            _ => "cpu",
        }
    }
}

/// Concurrent jobs per kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SlotConfig {
    pub ste: u32,
    pub slop: u32,
    pub review: u32,
}

impl SlotConfig {
    pub fn get(&self, kind: JobKind) -> u32 {
        match kind {
            JobKind::Ste => self.ste,
            JobKind::Slop => self.slop,
            JobKind::Review => self.review,
        }
    }
}

impl Default for SlotConfig {
    fn default() -> Self {
        Self {
            ste: 2,
            slop: 1,
            review: 1,
        }
    }
}

/// Settings of a GPU worker; required for `--role gpu`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuConfig {
    /// The llama.cpp backend that this worker's build uses.
    pub backend: GpuBackend,
    /// Memory that loaded models may use; defaults to what the device reports.
    #[serde(default)]
    pub memory_budget: Option<ByteSize>,
    /// Models unused for this long are unloaded.
    #[serde(default = "default_idle_unload_secs")]
    pub idle_unload_secs: u64,
    /// The `llama-server` executable; looked up in `PATH` unless absolute.
    #[serde(default = "default_llama_server")]
    pub llama_server: PathBuf,
    /// Context length of each review slot in tokens.
    #[serde(default = "default_review_context")]
    pub review_context: u32,
    /// File with a Hugging Face token, for gated models.
    #[serde(default)]
    pub hf_token_file: Option<PathBuf>,
    /// Locally calibrated thresholds; published values are used where unset.
    #[serde(default)]
    pub slop_thresholds: SlopThresholds,
    #[serde(default)]
    pub models: GpuModels,
}

impl GpuConfig {
    pub fn new(backend: GpuBackend) -> Self {
        Self {
            backend,
            memory_budget: None,
            idle_unload_secs: default_idle_unload_secs(),
            llama_server: default_llama_server(),
            review_context: default_review_context(),
            hf_token_file: None,
            slop_thresholds: SlopThresholds::default(),
            models: GpuModels::default(),
        }
    }
}

/// The device API that llama.cpp runs models on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuBackend {
    Cuda,
    Rocm,
    Vulkan,
}

impl GpuBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cuda => "cuda",
            Self::Rocm => "rocm",
            Self::Vulkan => "vulkan",
        }
    }
}

impl fmt::Display for GpuBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SlopThresholds {
    pub binoculars_low_fpr: Option<f64>,
    pub binoculars_best_accuracy: Option<f64>,
    pub detector: Option<f64>,
}

/// The models a GPU worker serves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GpuModels {
    /// Binoculars observer model.
    pub observer: ModelSpec,
    /// Binoculars performer model.
    pub performer: ModelSpec,
    /// Machine-text classifier.
    pub detector: ModelSpec,
    /// Paper reviewer.
    pub reviewer: ModelSpec,
}

impl Default for GpuModels {
    fn default() -> Self {
        const FALCON_FILES: &[&str] = &[
            "config.json",
            "generation_config.json",
            "model-*.safetensors",
            "model.safetensors.index.json",
            "special_tokens_map.json",
            "tokenizer.json",
            "tokenizer_config.json",
        ];
        Self {
            observer: ModelSpec::new(
                "tiiuae/falcon-7b",
                "ec89142b67d748a1865ea4451372db8313ada0d8",
                FALCON_FILES,
                Some(Quantization::F16),
            ),
            performer: ModelSpec::new(
                "tiiuae/falcon-7b-instruct",
                "8782b5c5d8c9290412416618f36a133653e85285",
                FALCON_FILES,
                Some(Quantization::F16),
            ),
            detector: ModelSpec::new(
                "desklib/ai-text-detector-v1.01",
                "5fdea974cd4287c61674951ec78803aa274e2fb7",
                &[
                    "added_tokens.json",
                    "config.json",
                    "model.safetensors",
                    "special_tokens_map.json",
                    "spm.model",
                    "tokenizer.json",
                    "tokenizer_config.json",
                ],
                None,
            ),
            reviewer: ModelSpec::new(
                "WestlakeNLP/DeepReviewer-14B",
                "01296897c1d4b6bd76939f2f2aa8f2748bd26b78",
                &[
                    "config.json",
                    "generation_config.json",
                    "merges.txt",
                    "model-*.safetensors",
                    "model.safetensors.index.json",
                    "special_tokens_map.json",
                    "tokenizer.json",
                    "tokenizer_config.json",
                    "vocab.json",
                ],
                Some(Quantization::Q8_0),
            ),
        }
    }
}

/// A model on the Hugging Face Hub at a pinned revision.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSpec {
    /// Repository, for example `tiiuae/falcon-7b`.
    pub repo: String,
    /// Commit hash.
    pub revision: String,
    /// Files to download, as paths in the repository; `*` matches any run of
    /// characters except `/`. Empty means every file.
    #[serde(default)]
    pub files: Vec<String>,
    /// GGUF type to convert the weights to; `None` keeps the original weights.
    #[serde(default)]
    pub quantization: Option<Quantization>,
}

impl ModelSpec {
    pub fn new(
        repo: impl Into<String>,
        revision: impl Into<String>,
        files: &[&str],
        quantization: Option<Quantization>,
    ) -> Self {
        Self {
            repo: repo.into(),
            revision: revision.into(),
            files: files.iter().map(|&file| file.to_owned()).collect(),
            quantization,
        }
    }

    /// Identifier used in capabilities and cache keys:
    /// `repo@revision`, followed by `:quantization` when converted.
    pub fn id(&self) -> String {
        match self.quantization {
            Some(quantization) => format!("{}@{}:{}", self.repo, self.revision, quantization),
            None => format!("{}@{}", self.repo, self.revision),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quantization {
    F32,
    F16,
    Bf16,
    #[serde(rename = "q8_0")]
    Q8_0,
}

impl Quantization {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::F16 => "f16",
            Self::Bf16 => "bf16",
            Self::Q8_0 => "q8_0",
        }
    }
}

impl fmt::Display for Quantization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn default_client_socket() -> PathBuf {
    PathBuf::from(DEFAULT_CLIENT_SOCKET)
}

fn default_state_dir() -> PathBuf {
    PathBuf::from(DEFAULT_STATE_DIR)
}

fn default_cache_dir() -> PathBuf {
    PathBuf::from(DEFAULT_CACHE_DIR)
}

fn default_max_backoff_secs() -> u64 {
    30
}

fn default_idle_unload_secs() -> u64 {
    1200
}

fn default_llama_server() -> PathBuf {
    PathBuf::from("llama-server")
}

fn default_review_context() -> u32 {
    65_536
}

// ---------------------------------------------------------------------------
// Byte sizes

/// A number of bytes, written in TOML as an integer or as a string with a
/// unit: `B`, `KB`, `MB`, `GB`, `TB` (powers of 1000) or `KiB`, `MiB`,
/// `GiB`, `TiB` (powers of 1024), for example `"56GiB"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ByteSize(pub u64);

const UNITS: [(&str, u64); 9] = [
    ("TiB", 1 << 40),
    ("GiB", 1 << 30),
    ("MiB", 1 << 20),
    ("KiB", 1 << 10),
    ("TB", 1_000_000_000_000),
    ("GB", 1_000_000_000),
    ("MB", 1_000_000),
    ("KB", 1_000),
    ("B", 1),
];

impl ByteSize {
    pub fn mib(n: u64) -> Self {
        Self(n << 20)
    }

    pub fn gib(n: u64) -> Self {
        Self(n << 30)
    }

    pub fn bytes(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ByteSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (unit, factor) = UNITS
            .iter()
            .filter(|(unit, _)| unit.ends_with("iB") || *unit == "B")
            .find(|(_, factor)| self.0.is_multiple_of(*factor) && self.0 >= *factor)
            .copied()
            .unwrap_or(("B", 1));
        write!(f, "{}{unit}", self.0 / factor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid size {0:?}: expected a number of bytes with an optional unit such as GiB")]
pub struct ParseByteSizeError(String);

impl FromStr for ByteSize {
    type Err = ParseByteSizeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseByteSizeError(s.to_owned());
        let trimmed = s.trim();
        let split = trimmed
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(trimmed.len());
        let (number, unit) = trimmed.split_at(split);
        let number: u64 = number.parse().map_err(|_| err())?;
        let unit = unit.trim();
        let factor = if unit.is_empty() {
            1
        } else {
            UNITS
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(unit))
                .map(|&(_, factor)| factor)
                .ok_or_else(err)?
        };
        number.checked_mul(factor).map(Self).ok_or_else(err)
    }
}

impl Serialize for ByteSize {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ByteSize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Bytes(u64),
            Text(String),
        }
        match Repr::deserialize(deserializer)? {
            Repr::Bytes(n) => Ok(Self(n)),
            Repr::Text(s) => s.parse().map_err(serde::de::Error::custom),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_size_parse_and_display() {
        assert_eq!("56GiB".parse::<ByteSize>().unwrap(), ByteSize::gib(56));
        assert_eq!("2 MB".parse::<ByteSize>().unwrap(), ByteSize(2_000_000));
        assert_eq!("1024".parse::<ByteSize>().unwrap(), ByteSize(1024));
        assert!("GiB".parse::<ByteSize>().is_err());
        assert!("5 parsecs".parse::<ByteSize>().is_err());
        assert_eq!(ByteSize::gib(56).to_string(), "56GiB");
        assert_eq!(ByteSize(1500).to_string(), "1500B");
        assert_eq!(ByteSize(0).to_string(), "0B");
    }

    #[test]
    fn server_config_minimal_and_round_trip() {
        let config: ServerConfig = toml::from_str(
            r#"
                listen = "127.0.0.1:7400"
                cluster_token_file = "/run/credentials/token"
                admins = ["alice", "bob@h2"]

                [result_cache]
                memory = "1GiB"
                disk = 1048576
            "#,
        )
        .unwrap();
        assert_eq!(config.client_socket, Path::new(DEFAULT_CLIENT_SOCKET));
        assert_eq!(config.result_cache.memory, ByteSize::gib(1));
        assert_eq!(config.result_cache.disk, ByteSize::mib(1));
        assert_eq!(config.jobs.retention_days, 14);
        assert!(config.is_admin(&Principal::new("alice", "any")));
        assert!(config.is_admin(&Principal::new("bob", "h2")));
        assert!(!config.is_admin(&Principal::new("bob", "h1")));

        let text = toml::to_string(&config).unwrap();
        assert_eq!(toml::from_str::<ServerConfig>(&text).unwrap(), config);
    }

    #[test]
    fn worker_config_round_trip() {
        let config: WorkerConfig = toml::from_str(
            r#"
                server = "http://server.example:7400"
                cluster_token_file = "/token"

                [slots]
                review = 2

                [gpu]
                backend = "rocm"
                memory_budget = "56GiB"

                [gpu.models.reviewer]
                repo = "org/model"
                revision = "0123abc"
                quantization = "q8_0"
            "#,
        )
        .unwrap();
        assert_eq!(
            config.slots(WorkerRole::Gpu),
            [(JobKind::Slop, 1), (JobKind::Review, 2)]
        );
        assert_eq!(config.backend(WorkerRole::Gpu), "rocm");
        assert_eq!(config.backend(WorkerRole::Cpu), "cpu");
        let gpu = config.gpu.as_ref().unwrap();
        assert_eq!(gpu.memory_budget, Some(ByteSize::gib(56)));
        assert_eq!(gpu.models.reviewer.id(), "org/model@0123abc:q8_0");
        assert!(gpu.models.reviewer.files.is_empty());
        assert_eq!(gpu.models.detector, GpuModels::default().detector);
        assert_eq!(
            config.control_socket(WorkerRole::Gpu),
            Path::new("/run/agentic-writing/worker-gpu.sock")
        );

        let text = toml::to_string(&config).unwrap();
        assert_eq!(toml::from_str::<WorkerConfig>(&text).unwrap(), config);
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let result = toml::from_str::<GatewayConfig>(
            r#"
                server = "http://s:7400"
                cluster_token_file = "/token"
                sever = "typo"
            "#,
        );
        assert!(result.is_err());
    }
}
