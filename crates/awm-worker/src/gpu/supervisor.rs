//! A supervised `llama-server` process on loopback.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use awm_core::{ErrorCode, JobError};
use awm_review::client::LlamaServerClient;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, debug, info, info_span, warn};

use super::{Backend, BackendMemory, Health};

/// Prompt-cache tokens that a request must share with a cached prompt before
/// the server reuses the cache by shifting it.
const CACHE_REUSE_TOKENS: u32 = 256;

/// Speculative decoding that drafts from n-grams already in the context, so
/// it needs no draft model. A review restates the paper and repeats its own
/// section structure, so many drafts are accepted: decoding of a review ran
/// 17 % faster on CUDA and 52 % faster on ROCm. A draft is kept only where
/// the model samples the same token, so sampling is unchanged.
const SPECULATIVE_TYPE: &str = "ngram-map-k4v";

/// How long a model may take to load before the start counts as failed.
const READY_TIMEOUT: Duration = Duration::from_secs(900);
const HEALTH_POLL: Duration = Duration::from_millis(500);
/// Time between SIGTERM and SIGKILL when stopping.
const STOP_GRACE: Duration = Duration::from_secs(20);
/// A server that ran this long before crashing restarts without delay.
const STABLE_RUN: Duration = Duration::from_secs(120);
const MAX_RESTART_DELAY: Duration = Duration::from_secs(60);
/// Lines of server output kept to explain a failure.
const OUTPUT_TAIL: usize = 20;

/// How to run `llama-server` for one model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlamaServerOptions {
    /// The executable.
    pub binary: PathBuf,
    /// The GGUF file.
    pub model: PathBuf,
    /// Context length per slot, in tokens.
    pub slot_context: u32,
    /// Number of slots, that is, of concurrent requests.
    pub slots: u32,
    /// Host memory for the prompt cache, in MiB.
    pub cache_ram_mib: Option<u32>,
    /// Directory where slots save their prompt cache.
    pub slot_save_dir: PathBuf,
    /// Further arguments, such as backend-specific flags.
    pub extra_args: Vec<String>,
}

impl LlamaServerOptions {
    /// The command-line arguments for a server on `port`. The API key goes
    /// into the environment, where other users cannot read it.
    pub fn args(&self, port: u16) -> Vec<String> {
        let mut args: Vec<String> = [
            "--model".to_owned(),
            self.model.display().to_string(),
            "--host".to_owned(),
            Ipv4Addr::LOCALHOST.to_string(),
            "--port".to_owned(),
            port.to_string(),
            "--ctx-size".to_owned(),
            (u64::from(self.slot_context) * u64::from(self.slots)).to_string(),
            "--parallel".to_owned(),
            self.slots.to_string(),
            "--cache-reuse".to_owned(),
            CACHE_REUSE_TOKENS.to_string(),
            "--slot-save-path".to_owned(),
            self.slot_save_dir.display().to_string(),
            "--n-gpu-layers".to_owned(),
            "999".to_owned(),
            "--spec-type".to_owned(),
            SPECULATIVE_TYPE.to_owned(),
            "--jinja".to_owned(),
            "--metrics".to_owned(),
        ]
        .into();
        if let Some(mib) = self.cache_ram_mib {
            args.extend(["--cache-ram".to_owned(), mib.to_string()]);
        }
        args.extend(self.extra_args.iter().cloned());
        args
    }
}

/// Where a ready server listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub base_url: String,
    pub api_key: String,
    /// Grows with every launch, so callers can tell a restarted server.
    pub generation: u64,
    pub pid: Option<u32>,
}

impl Endpoint {
    pub fn client(&self) -> LlamaServerClient {
        LlamaServerClient::new(self.base_url.clone(), self.api_key.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Status {
    health: Health,
    endpoint: Option<Endpoint>,
    /// Whether the current supervisor has had a ready server.
    was_ready: bool,
}

struct Supervisor {
    stop: CancellationToken,
    task: JoinHandle<()>,
}

/// A [`Backend`] that runs `llama-server` on a free loopback port with a
/// random API key, and restarts it when it exits unexpectedly.
pub struct LlamaServer {
    name: String,
    options: Arc<LlamaServerOptions>,
    required_memory: u64,
    status: Arc<watch::Sender<Status>>,
    supervisor: tokio::sync::Mutex<Option<Supervisor>>,
    generation: Arc<Mutex<u64>>,
}

impl LlamaServer {
    pub fn new(name: String, options: LlamaServerOptions, required_memory: u64) -> Self {
        let (status, _) = watch::channel(Status {
            health: Health::Stopped,
            endpoint: None,
            was_ready: false,
        });
        Self {
            name,
            options: Arc::new(options),
            required_memory,
            status: Arc::new(status),
            supervisor: tokio::sync::Mutex::new(None),
            generation: Arc::new(Mutex::new(0)),
        }
    }

    pub fn options(&self) -> &LlamaServerOptions {
        &self.options
    }

    /// A client for the running server, or `None` while it is not ready.
    pub fn client(&self) -> Option<LlamaServerClient> {
        self.endpoint().map(|endpoint| endpoint.client())
    }

    /// The running server's endpoint, or `None` while it is not ready.
    pub fn endpoint(&self) -> Option<Endpoint> {
        let status = self.status.borrow();
        match status.health {
            Health::Ready => status.endpoint.clone(),
            _ => None,
        }
    }

    /// Waits until the server is ready, as after a restart. Fails when the
    /// server is stopped or `cancel` fires.
    pub async fn ready(&self, cancel: &CancellationToken) -> Result<Endpoint, JobError> {
        let mut status = self.status.subscribe();
        let wait =
            status.wait_for(|status| matches!(status.health, Health::Ready | Health::Stopped));
        let status = tokio::select! {
            status = wait => status.map_err(|_| unavailable("the server supervisor ended"))?.clone(),
            () = cancel.cancelled() => return Err(unavailable("cancelled")),
        };
        match (status.health, status.endpoint) {
            (Health::Ready, Some(endpoint)) => Ok(endpoint),
            _ => Err(unavailable(format!("{} is not running", self.name))),
        }
    }
}

#[async_trait]
impl Backend for LlamaServer {
    fn name(&self) -> &str {
        &self.name
    }

    async fn start(&self) -> Result<(), JobError> {
        let mut supervisor = self.supervisor.lock().await;
        let running = supervisor
            .as_ref()
            .is_some_and(|supervisor| !supervisor.task.is_finished());
        if !running {
            self.status.send_replace(Status {
                health: Health::Starting,
                endpoint: None,
                was_ready: false,
            });
            let stop = CancellationToken::new();
            let task = tokio::spawn(
                supervise(
                    self.options.clone(),
                    self.status.clone(),
                    self.generation.clone(),
                    stop.clone(),
                )
                .instrument(info_span!("llama_server", server = %self.name)),
            );
            *supervisor = Some(Supervisor { stop, task });
        }
        drop(supervisor);

        // Wait for the first launch; later crashes restart on their own.
        let mut status = self.status.subscribe();
        let status = status
            .wait_for(|status| match &status.health {
                Health::Ready | Health::Stopped => true,
                Health::Failed(_) => !status.was_ready,
                Health::Starting => false,
            })
            .await
            .map_err(|_| unavailable("the server supervisor ended"))?
            .clone();
        match status.health {
            Health::Ready => Ok(()),
            Health::Failed(message) => {
                self.stop().await?;
                Err(unavailable(format!(
                    "{} did not start: {message}",
                    self.name
                )))
            }
            _ => Err(unavailable(format!(
                "{} was stopped while starting",
                self.name
            ))),
        }
    }

    async fn stop(&self) -> Result<(), JobError> {
        let mut supervisor = self.supervisor.lock().await;
        if let Some(Supervisor { stop, task }) = supervisor.take() {
            stop.cancel();
            if let Err(error) = task.await {
                warn!(%error, "the server supervisor failed");
            }
        }
        self.status.send_replace(Status {
            health: Health::Stopped,
            endpoint: None,
            was_ready: false,
        });
        Ok(())
    }

    async fn health(&self) -> Health {
        self.status.borrow().health.clone()
    }

    fn memory(&self) -> BackendMemory {
        let used = match self.status.borrow().health {
            Health::Stopped => 0,
            _ => self.required_memory,
        };
        BackendMemory {
            used,
            required: self.required_memory,
        }
    }
}

/// Keeps a server running until `stop` fires, restarting it with growing
/// delays when it fails.
async fn supervise(
    options: Arc<LlamaServerOptions>,
    status: Arc<watch::Sender<Status>>,
    generation: Arc<Mutex<u64>>,
    stop: CancellationToken,
) {
    let mut failures: u32 = 0;
    loop {
        let launched = Instant::now();
        let outcome = run_once(&options, &status, &generation, &stop).await;
        match outcome {
            Outcome::Stopped => break,
            Outcome::Failed(message) => {
                warn!(%message, "llama-server failed");
                failures = if launched.elapsed() >= STABLE_RUN {
                    1
                } else {
                    failures.saturating_add(1)
                };
                status.send_modify(|status| {
                    status.health = Health::Failed(message);
                    status.endpoint = None;
                });
                let delay = restart_delay(failures);
                info!(?delay, "restarting llama-server");
                tokio::select! {
                    () = tokio::time::sleep(delay) => {}
                    () = stop.cancelled() => break,
                }
                status.send_modify(|status| status.health = Health::Starting);
            }
        }
    }
    status.send_modify(|status| {
        status.health = Health::Stopped;
        status.endpoint = None;
    });
}

fn restart_delay(failures: u32) -> Duration {
    let exponent = failures.saturating_sub(1).min(16);
    Duration::from_secs(1 << exponent).min(MAX_RESTART_DELAY)
}

enum Outcome {
    Stopped,
    Failed(String),
}

/// Launches one server process and returns when it exits or is stopped.
async fn run_once(
    options: &LlamaServerOptions,
    status: &watch::Sender<Status>,
    generation: &Mutex<u64>,
    stop: &CancellationToken,
) -> Outcome {
    if let Err(error) = std::fs::create_dir_all(&options.slot_save_dir) {
        return Outcome::Failed(format!(
            "cannot create {}: {error}",
            options.slot_save_dir.display()
        ));
    }
    let port = match free_port() {
        Ok(port) => port,
        Err(error) => return Outcome::Failed(format!("no free loopback port: {error}")),
    };
    let api_key = random_key();
    let mut command = Command::new(&options.binary);
    command
        .args(options.args(port))
        .env("LLAMA_API_KEY", &api_key)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // SAFETY: prctl is async-signal-safe. The server gets SIGTERM if this
    // worker thread dies, so a killed worker leaves no model loaded.
    unsafe {
        command.pre_exec(|| {
            nix::sys::prctl::set_pdeathsig(nix::sys::signal::Signal::SIGTERM)
                .map_err(std::io::Error::from)
        });
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return Outcome::Failed(format!("cannot run {}: {error}", options.binary.display()));
        }
    };
    let pid = child.id();
    info!(port, pid, model = %options.model.display(), "llama-server launched");
    let tail = Arc::new(Mutex::new(VecDeque::with_capacity(OUTPUT_TAIL)));
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(forward_output(stdout, tail.clone()).in_current_span());
    }
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(forward_output(stderr, tail.clone()).in_current_span());
    }
    let failed = |what: String| {
        let lines: Vec<String> = tail
            .lock()
            .map(|tail| tail.iter().cloned().collect())
            .unwrap_or_default();
        if lines.is_empty() {
            Outcome::Failed(what)
        } else {
            Outcome::Failed(format!("{what}; last output:\n{}", lines.join("\n")))
        }
    };

    let base_url = format!("http://{}", SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    let http = match reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(http) => http,
        Err(error) => return Outcome::Failed(format!("cannot build an HTTP client: {error}")),
    };
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        tokio::select! {
            exit = child.wait() => return failed(exited_message("exited while loading", exit)),
            () = stop.cancelled() => {
                terminate(&mut child).await;
                return Outcome::Stopped;
            }
            () = tokio::time::sleep(HEALTH_POLL) => {}
        }
        if is_healthy(&http, &base_url).await {
            break;
        }
        if Instant::now() >= deadline {
            terminate(&mut child).await;
            return failed(format!("not ready after {}s", READY_TIMEOUT.as_secs()));
        }
    }

    let generation = {
        let mut generation = generation.lock().unwrap_or_else(|p| p.into_inner());
        *generation += 1;
        *generation
    };
    info!(port, generation, "llama-server ready");
    status.send_replace(Status {
        health: Health::Ready,
        endpoint: Some(Endpoint {
            base_url,
            api_key,
            generation,
            pid,
        }),
        was_ready: true,
    });

    tokio::select! {
        exit = child.wait() => failed(exited_message("exited", exit)),
        () = stop.cancelled() => {
            terminate(&mut child).await;
            Outcome::Stopped
        }
    }
}

fn exited_message(what: &str, exit: std::io::Result<ExitStatus>) -> String {
    match exit {
        Ok(status) => format!("{what} with {status}"),
        Err(error) => format!("{what}; waiting for it failed: {error}"),
    }
}

/// Whether `/health` answers 200, which llama-server does once the model is
/// loaded. The endpoint needs no API key.
async fn is_healthy(http: &reqwest::Client, base_url: &str) -> bool {
    match http.get(format!("{base_url}/health")).send().await {
        Ok(response) => response.status().is_success(),
        Err(error) => {
            debug!(%error, "health check");
            false
        }
    }
}

/// Stops the process with SIGTERM, and SIGKILL after a grace period, so the
/// device memory is freed when this returns.
async fn terminate(child: &mut Child) {
    if let Some(pid) = child.id() {
        let pid = nix::unistd::Pid::from_raw(pid as i32);
        if let Err(error) = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM) {
            debug!(%error, "SIGTERM failed");
        }
        match tokio::time::timeout(STOP_GRACE, child.wait()).await {
            Ok(Ok(status)) => {
                info!(%status, "llama-server stopped");
                return;
            }
            Ok(Err(error)) => warn!(%error, "waiting for llama-server failed"),
            Err(_) => warn!("llama-server ignored SIGTERM; killing it"),
        }
    }
    if let Err(error) = child.kill().await {
        warn!(%error, "cannot kill llama-server");
    }
}

async fn forward_output(output: impl AsyncRead + Unpin, tail: Arc<Mutex<VecDeque<String>>>) {
    let mut lines = BufReader::new(output).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        debug!(target: "llama_server", "{line}");
        if let Ok(mut tail) = tail.lock() {
            if tail.len() == OUTPUT_TAIL {
                tail.pop_front();
            }
            tail.push_back(line);
        }
    }
}

/// A port that was free a moment ago. Another process may take it before
/// the server binds it; the server then fails and restarts on a new port.
fn free_port() -> std::io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    Ok(listener.local_addr()?.port())
}

fn random_key() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unavailable(message: impl Into<String>) -> JobError {
    JobError::new(ErrorCode::Unavailable, message)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn options() -> LlamaServerOptions {
        LlamaServerOptions {
            binary: "llama-server".into(),
            model: "/models/reviewer.gguf".into(),
            slot_context: 65_536,
            slots: 2,
            cache_ram_mib: Some(8192),
            slot_save_dir: "/cache/slots/reviewer".into(),
            extra_args: vec!["--no-webui".into()],
        }
    }

    #[test]
    fn args_cover_every_slot() {
        let args = options().args(8123);
        let value = |flag: &str| {
            let i = args.iter().position(|a| a == flag).unwrap();
            args[i + 1].as_str()
        };
        assert_eq!(value("--model"), "/models/reviewer.gguf");
        assert_eq!(value("--host"), "127.0.0.1");
        assert_eq!(value("--port"), "8123");
        assert_eq!(value("--ctx-size"), "131072");
        assert_eq!(value("--parallel"), "2");
        assert_eq!(value("--cache-reuse"), "256");
        assert_eq!(value("--cache-ram"), "8192");
        assert_eq!(value("--slot-save-path"), "/cache/slots/reviewer");
        assert_eq!(value("--n-gpu-layers"), "999");
        assert_eq!(value("--spec-type"), "ngram-map-k4v");
        assert!(args.contains(&"--jinja".to_owned()));
        assert!(args.contains(&"--metrics".to_owned()));
        assert_eq!(args.last().unwrap(), "--no-webui");
        assert!(!args.iter().any(|a| a.contains("api-key")));
    }

    #[test]
    fn restart_delay_grows_to_a_cap() {
        assert_eq!(restart_delay(1), Duration::from_secs(1));
        assert_eq!(restart_delay(3), Duration::from_secs(4));
        assert_eq!(restart_delay(40), MAX_RESTART_DELAY);
        assert_eq!(random_key().len(), 64);
    }

    /// Runs a real server when `AWM_LLAMA_SERVER` names the executable and
    /// `AWM_TEST_GGUF` a small model.
    #[tokio::test]
    async fn real_server_starts_and_stops() {
        let (Some(binary), Some(model)) = (
            std::env::var_os("AWM_LLAMA_SERVER"),
            std::env::var_os("AWM_TEST_GGUF"),
        ) else {
            eprintln!("skipped: AWM_LLAMA_SERVER and AWM_TEST_GGUF are not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let server = LlamaServer::new(
            "test".into(),
            LlamaServerOptions {
                binary: binary.into(),
                model: model.into(),
                slot_context: 512,
                slots: 1,
                cache_ram_mib: Some(64),
                slot_save_dir: dir.path().join("slots"),
                extra_args: Vec::new(),
            },
            1 << 30,
        );
        server.start().await.unwrap();
        let endpoint = server.endpoint().unwrap();
        let http = reqwest::Client::new();
        let models = format!("{}/v1/models", endpoint.base_url);
        let anonymous = http.get(&models).send().await.unwrap();
        assert_eq!(anonymous.status(), reqwest::StatusCode::UNAUTHORIZED);
        let authorized = http
            .get(&models)
            .bearer_auth(&endpoint.api_key)
            .send()
            .await
            .unwrap();
        assert!(authorized.status().is_success());

        // Starting again keeps the running server.
        server.start().await.unwrap();
        assert_eq!(server.endpoint().unwrap().generation, endpoint.generation);

        server.stop().await.unwrap();
        assert_eq!(server.health().await, Health::Stopped);
        let pid = endpoint.pid.unwrap();
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }

    #[tokio::test]
    async fn failed_launch_reports_the_error() {
        let dir = tempfile::tempdir().unwrap();
        let server = LlamaServer::new(
            "reviewer".into(),
            LlamaServerOptions {
                binary: "/nonexistent/llama-server".into(),
                slot_save_dir: dir.path().join("slots"),
                ..options()
            },
            1 << 30,
        );
        let error = server.start().await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert!(error.message.contains("cannot run"), "{}", error.message);
        assert_eq!(server.health().await, Health::Stopped);
        assert_eq!(server.memory().used, 0);
        assert!(server.client().is_none());
    }
}
