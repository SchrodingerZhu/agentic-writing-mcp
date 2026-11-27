//! Which backends stay loaded within the memory budget.
//!
//! Backends start on first use. When a start would exceed the budget, idle
//! backends stop, least recently used first. Backends unused for the idle
//! time stop on their own.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use awm_core::{ErrorCode, JobError};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use super::Backend;

pub struct Residency {
    shared: Arc<Shared>,
}

struct Shared {
    budget: u64,
    idle_unload: Duration,
    entries: Mutex<BTreeMap<String, Entry>>,
    /// Serializes starts and stops, so that eviction decisions see every
    /// backend that holds memory.
    lifecycle: tokio::sync::Mutex<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Stopped,
    Starting,
    Started,
    Stopping,
}

impl State {
    /// Whether the backend may hold device memory.
    fn is_resident(self) -> bool {
        self != Self::Stopped
    }
}

struct Entry {
    backend: Arc<dyn Backend>,
    state: State,
    holders: usize,
    last_used: Instant,
    /// Stop as soon as the last guard is released; set by a pause.
    stop_on_release: bool,
}

/// Keeps a backend started while held.
pub struct ResidencyGuard {
    backend: Arc<dyn Backend>,
    shared: Arc<Shared>,
}

impl ResidencyGuard {
    pub fn backend(&self) -> &Arc<dyn Backend> {
        &self.backend
    }
}

impl Drop for ResidencyGuard {
    fn drop(&mut self) {
        let name = self.backend.name().to_owned();
        let stop = {
            let mut entries = self.shared.lock();
            let Some(entry) = entries.get_mut(&name) else {
                return;
            };
            entry.holders -= 1;
            entry.last_used = Instant::now();
            let stop = entry.holders == 0 && entry.stop_on_release;
            if stop {
                entry.stop_on_release = false;
            }
            stop
        };
        if stop {
            match tokio::runtime::Handle::try_current() {
                Ok(handle) => {
                    let shared = self.shared.clone();
                    handle.spawn(async move {
                        if let Err(error) = shared.stop_unheld(&name).await {
                            warn!(backend = %name, %error, "cannot stop the backend");
                        }
                    });
                }
                Err(_) => warn!(backend = %name, "no runtime to stop the released backend"),
            }
        }
    }
}

impl Residency {
    pub fn new(budget: u64, idle_unload: Duration) -> Self {
        Self {
            shared: Arc::new(Shared {
                budget,
                idle_unload,
                entries: Mutex::new(BTreeMap::new()),
                lifecycle: tokio::sync::Mutex::new(()),
            }),
        }
    }

    pub fn budget(&self) -> u64 {
        self.shared.budget
    }

    pub fn idle_unload(&self) -> Duration {
        self.shared.idle_unload
    }

    /// Registers a backend; it stays stopped until acquired. Replaces a
    /// stopped backend of the same name.
    pub fn add(&self, backend: Arc<dyn Backend>) {
        let mut entries = self.shared.lock();
        let name = backend.name().to_owned();
        if let Some(entry) = entries.get(&name)
            && entry.state.is_resident()
        {
            warn!(backend = %name, "not replacing a backend that is loaded");
            return;
        }
        entries.insert(
            name,
            Entry {
                backend,
                state: State::Stopped,
                holders: 0,
                last_used: Instant::now(),
                stop_on_release: false,
            },
        );
    }

    /// Starts the backend called `name` if needed, stopping idle backends to
    /// make room, and keeps it started while the guard lives. Fails with
    /// [`ErrorCode::ResourceExhausted`] when the backends in use leave no room.
    pub async fn acquire(&self, name: &str) -> Result<ResidencyGuard, JobError> {
        if let Some(guard) = self.shared.hold_started(name)? {
            return Ok(guard);
        }
        let _lifecycle = self.shared.lifecycle.lock().await;
        if let Some(guard) = self.shared.hold_started(name)? {
            return Ok(guard);
        }

        let (guard, victims) = {
            let mut entries = self.shared.lock();
            let candidates: Vec<Candidate<'_>> = entries
                .iter()
                .map(|(entry_name, entry)| Candidate {
                    name: entry_name,
                    required: entry.backend.memory().required,
                    resident: entry.state.is_resident(),
                    held: entry.holders > 0,
                    last_used: entry.last_used,
                })
                .collect();
            let victims: Vec<String> = plan_eviction(name, self.shared.budget, &candidates)?
                .into_iter()
                .map(str::to_owned)
                .collect();
            let mut backends = Vec::with_capacity(victims.len());
            for victim in &victims {
                let entry = entries.get_mut(victim).expect("victims are registered");
                entry.state = State::Stopping;
                backends.push(entry.backend.clone());
            }
            let entry = entries.get_mut(name).expect("checked by hold_started");
            entry.holders += 1;
            entry.stop_on_release = false;
            entry.state = State::Starting;
            let guard = ResidencyGuard {
                backend: entry.backend.clone(),
                shared: self.shared.clone(),
            };
            (guard, backends)
        };

        for victim in victims {
            info!(backend = victim.name(), "unloading to make room");
            let result = victim.stop().await;
            self.shared.set_state(victim.name(), State::Stopped);
            if let Err(error) = result {
                warn!(backend = victim.name(), %error, "stopping failed");
            }
        }

        info!(backend = name, "loading");
        match guard.backend.start().await {
            Ok(()) => {
                self.shared.set_state(name, State::Started);
                Ok(guard)
            }
            Err(error) => {
                // Free whatever the failed start left behind.
                if let Err(stop_error) = guard.backend.stop().await {
                    warn!(backend = name, error = %stop_error, "cleanup after a failed start failed");
                }
                self.shared.set_state(name, State::Stopped);
                Err(error)
            }
        }
    }

    /// Stops backends that are not held and were unused for the idle time.
    pub async fn unload_idle(&self) -> Result<(), JobError> {
        let idle_unload = self.shared.idle_unload;
        self.shared
            .stop_where(|entry| entry.last_used.elapsed() >= idle_unload)
            .await
    }

    /// Stops every backend, for a pause. Held backends stop when released.
    pub async fn unload_all(&self) -> Result<(), JobError> {
        {
            let mut entries = self.shared.lock();
            for entry in entries.values_mut() {
                if entry.state.is_resident() && entry.holders > 0 {
                    entry.stop_on_release = true;
                }
            }
        }
        self.shared.stop_where(|_| true).await
    }

    /// Stops the backend called `name` unless it is held.
    pub async fn unload(&self, name: &str) -> Result<(), JobError> {
        self.shared.stop_unheld(name).await
    }

    /// Runs [`unload_idle`](Self::unload_idle) periodically until `cancel`
    /// fires.
    pub fn spawn_idle_unloader(self: Arc<Self>, cancel: CancellationToken) -> JoinHandle<()> {
        let period =
            (self.shared.idle_unload / 4).clamp(Duration::from_secs(1), Duration::from_secs(60));
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    _ = interval.tick() => {}
                }
                if let Err(error) = self.unload_idle().await {
                    warn!(%error, "unloading idle backends failed");
                }
            }
        })
    }

    /// Names of the started backends.
    pub fn loaded(&self) -> Vec<String> {
        self.shared
            .lock()
            .iter()
            .filter(|(_, entry)| entry.state == State::Started)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Device memory held by the started backends, in bytes.
    pub fn memory_used(&self) -> u64 {
        self.shared
            .lock()
            .values()
            .filter(|entry| entry.state.is_resident())
            .map(|entry| entry.backend.memory().used)
            .sum()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Entry>> {
        // The map stays consistent even if a holder panicked.
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_state(&self, name: &str, state: State) {
        if let Some(entry) = self.lock().get_mut(name) {
            entry.state = state;
        }
    }

    /// A guard for `name` if it is started already.
    fn hold_started(self: &Arc<Self>, name: &str) -> Result<Option<ResidencyGuard>, JobError> {
        let mut entries = self.lock();
        let entry = entries.get_mut(name).ok_or_else(|| {
            JobError::new(ErrorCode::Unavailable, format!("no backend called {name}"))
        })?;
        if entry.state != State::Started {
            return Ok(None);
        }
        entry.holders += 1;
        entry.stop_on_release = false;
        Ok(Some(ResidencyGuard {
            backend: entry.backend.clone(),
            shared: self.clone(),
        }))
    }

    /// Stops the resident, unheld backends that match `select`.
    async fn stop_where(&self, select: impl Fn(&Entry) -> bool) -> Result<(), JobError> {
        let _lifecycle = self.lifecycle.lock().await;
        let victims: Vec<Arc<dyn Backend>> = {
            let mut entries = self.lock();
            entries
                .values_mut()
                .filter(|entry| entry.state.is_resident() && entry.holders == 0 && select(entry))
                .map(|entry| {
                    entry.state = State::Stopping;
                    entry.backend.clone()
                })
                .collect()
        };
        let mut first_error = None;
        for victim in victims {
            info!(backend = victim.name(), "unloading");
            let result = victim.stop().await;
            self.set_state(victim.name(), State::Stopped);
            if let Err(error) = result {
                warn!(backend = victim.name(), %error, "stopping failed");
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    async fn stop_unheld(&self, name: &str) -> Result<(), JobError> {
        self.stop_where(|entry| entry.backend.name() == name).await
    }
}

/// A registered backend, as eviction sees it.
#[derive(Debug, Clone, Copy)]
struct Candidate<'a> {
    name: &'a str,
    required: u64,
    resident: bool,
    held: bool,
    last_used: Instant,
}

/// The resident backends to stop, least recently used first, so that
/// `target` fits into `budget`.
fn plan_eviction<'a>(
    target: &str,
    budget: u64,
    candidates: &[Candidate<'a>],
) -> Result<Vec<&'a str>, JobError> {
    let needed = candidates
        .iter()
        .find(|c| c.name == target)
        .map_or(0, |c| c.required);
    if needed > budget {
        return Err(JobError::new(
            ErrorCode::ResourceExhausted,
            format!("{target} needs {needed} bytes but the memory budget is {budget} bytes"),
        ));
    }
    let mut used: u64 = candidates
        .iter()
        .filter(|c| c.resident && c.name != target)
        .map(|c| c.required)
        .sum();
    if used + needed <= budget {
        return Ok(Vec::new());
    }
    let mut idle: Vec<&Candidate<'a>> = candidates
        .iter()
        .filter(|c| c.resident && !c.held && c.name != target)
        .collect();
    idle.sort_by_key(|c| c.last_used);
    let mut victims = Vec::new();
    for candidate in idle {
        victims.push(candidate.name);
        used -= candidate.required;
        if used + needed <= budget {
            return Ok(victims);
        }
    }
    Err(JobError::new(
        ErrorCode::ResourceExhausted,
        format!(
            "{target} needs {needed} bytes but models in use leave {} bytes of the budget",
            budget.saturating_sub(used)
        ),
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use async_trait::async_trait;

    use super::*;
    use crate::gpu::{BackendMemory, Health};

    struct FakeBackend {
        name: String,
        required: u64,
        started: AtomicBool,
        starts: AtomicUsize,
        fail_start: bool,
    }

    impl FakeBackend {
        fn new(name: &str, required: u64) -> Arc<Self> {
            Self::with_failure(name, required, false)
        }

        fn with_failure(name: &str, required: u64, fail_start: bool) -> Arc<Self> {
            Arc::new(Self {
                name: name.to_owned(),
                required,
                started: AtomicBool::new(false),
                starts: AtomicUsize::new(0),
                fail_start,
            })
        }

        fn is_started(&self) -> bool {
            self.started.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl Backend for FakeBackend {
        fn name(&self) -> &str {
            &self.name
        }

        async fn start(&self) -> Result<(), JobError> {
            if self.fail_start {
                return Err(JobError::new(ErrorCode::Unavailable, "fails"));
            }
            self.starts.fetch_add(1, Ordering::SeqCst);
            self.started.store(true, Ordering::SeqCst);
            Ok(())
        }

        async fn stop(&self) -> Result<(), JobError> {
            self.started.store(false, Ordering::SeqCst);
            Ok(())
        }

        async fn health(&self) -> Health {
            if self.is_started() {
                Health::Ready
            } else {
                Health::Stopped
            }
        }

        fn memory(&self) -> BackendMemory {
            BackendMemory {
                used: if self.is_started() { self.required } else { 0 },
                required: self.required,
            }
        }
    }

    fn residency(budget: u64, backends: &[&Arc<FakeBackend>]) -> Residency {
        let residency = Residency::new(budget, Duration::from_secs(600));
        for &backend in backends {
            residency.add(backend.clone());
        }
        residency
    }

    #[test]
    fn eviction_plan_takes_least_recently_used_first() {
        let now = Instant::now();
        let at = |secs| now + Duration::from_secs(secs);
        let candidate = |name, required, resident, held, last_used| Candidate {
            name,
            required,
            resident,
            held,
            last_used,
        };
        let candidates = [
            candidate("a", 30, true, false, at(2)),
            candidate("b", 30, true, false, at(1)),
            candidate("c", 30, true, true, at(0)),
            candidate("d", 40, false, false, at(0)),
        ];
        assert_eq!(plan_eviction("d", 100, &candidates).unwrap(), ["b"]);
        assert_eq!(plan_eviction("d", 70, &candidates).unwrap(), ["b", "a"]);
        let error = plan_eviction("d", 60, &candidates).unwrap_err();
        assert_eq!(error.code, ErrorCode::ResourceExhausted);
        let error = plan_eviction("d", 39, &candidates).unwrap_err();
        assert!(error.message.contains("memory budget"));
        assert!(plan_eviction("d", 130, &candidates).unwrap().is_empty());
    }

    #[tokio::test]
    async fn acquire_evicts_idle_backends() {
        let a = FakeBackend::new("a", 60);
        let b = FakeBackend::new("b", 60);
        let residency = residency(100, &[&a, &b]);

        let guard = residency.acquire("a").await.unwrap();
        assert!(a.is_started());
        // Held backends are never evicted.
        let error = residency.acquire("b").await.err().unwrap();
        assert_eq!(error.code, ErrorCode::ResourceExhausted);
        drop(guard);

        let _b = residency.acquire("b").await.unwrap();
        assert!(!a.is_started());
        assert!(b.is_started());
        assert_eq!(residency.loaded(), ["b"]);
        assert_eq!(residency.memory_used(), 60);
    }

    #[tokio::test]
    async fn started_backends_are_reused() {
        let a = FakeBackend::new("a", 10);
        let residency = residency(100, &[&a]);
        let first = residency.acquire("a").await.unwrap();
        let second = residency.acquire("a").await.unwrap();
        drop((first, second));
        let _third = residency.acquire("a").await.unwrap();
        assert_eq!(a.starts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn failed_start_leaves_backend_stopped() {
        let failing = FakeBackend::with_failure("f", 10, true);
        let residency = residency(100, &[&failing]);
        assert!(residency.acquire("f").await.is_err());
        assert!(residency.loaded().is_empty());
        assert_eq!(residency.memory_used(), 0);
        assert!(residency.acquire("missing").await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn idle_backends_unload() {
        let a = FakeBackend::new("a", 10);
        let b = FakeBackend::new("b", 10);
        let residency = residency(100, &[&a, &b]);
        drop(residency.acquire("a").await.unwrap());
        tokio::time::advance(Duration::from_secs(300)).await;
        let held_b = residency.acquire("b").await.unwrap();
        tokio::time::advance(Duration::from_secs(301)).await;
        residency.unload_idle().await.unwrap();
        assert!(!a.is_started());
        assert!(b.is_started());
        drop(held_b);
        // Released just now, so not idle yet.
        residency.unload_idle().await.unwrap();
        assert!(b.is_started());
    }

    #[tokio::test]
    async fn unload_all_stops_held_backends_on_release() {
        let a = FakeBackend::new("a", 10);
        let b = FakeBackend::new("b", 10);
        let residency = residency(100, &[&a, &b]);
        drop(residency.acquire("a").await.unwrap());
        let held = residency.acquire("b").await.unwrap();
        residency.unload_all().await.unwrap();
        assert!(!a.is_started());
        assert!(b.is_started());
        drop(held);
        // The stop runs on a spawned task.
        for _ in 0..100 {
            if !b.is_started() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(!b.is_started());
        assert!(residency.loaded().is_empty());
    }
}
