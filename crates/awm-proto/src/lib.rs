//! gRPC protocol of agentic-writing-mcp, generated from `proto/`, and
//! conversions between the generated messages and the `awm-core` types.

pub mod convert;

/// Generated messages and services of package `agentic_writing.v1`.
#[allow(clippy::all, missing_docs)]
pub mod pb {
    tonic::include_proto!("agentic_writing.v1");
}

pub use convert::{
    ConvertError, from_unix_ms, job_error_to_status, status_to_job_error, to_unix_ms,
};

/// gRPC metadata keys.
pub mod metadata {
    /// Carries the cluster token as `Bearer <token>`.
    pub const AUTHORIZATION: &str = "authorization";
    /// Names the caller as `user@host` on requests forwarded by a gateway.
    pub const PRINCIPAL: &str = "x-awm-principal";
}
