//! Worker of agentic-writing-mcp.
//!
//! One binary serves both roles. A CPU worker runs STE checks. A GPU worker
//! runs slop scoring and paper reviews (built with the `gpu` feature); it
//! supervises `llama-server` and keeps the models that fit its memory budget
//! loaded.

pub mod artifacts;
pub mod control;
pub mod executors;
#[cfg(feature = "gpu")]
pub mod gpu;
pub mod pause;
pub mod runtime;

pub use executors::{ContextPlanner, Executor, Executors, ProgressSink};
pub use runtime::run;
