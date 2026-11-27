//! Who is calling.
//!
//! On the Unix socket the peer credentials name the local user. Over TCP
//! only holders of the cluster token are accepted: workers, and gateways that
//! name the local user they forward for in the
//! [`PRINCIPAL`](awm_proto::metadata::PRINCIPAL) metadata entry.

use std::sync::Arc;

use awm_client::ClusterToken;
use awm_core::{Principal, ServerConfig};
use tonic::{Request, Status};

/// The caller of a client-service request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub principal: Principal,
    /// Whether the caller may act on other users' jobs and on workers.
    pub admin: bool,
}

impl Caller {
    /// Whether the caller may see and change jobs of `owner`.
    pub fn may_access(&self, owner: &Principal) -> bool {
        self.admin || self.principal == *owner
    }
}

pub struct Authenticator {
    config: Arc<ServerConfig>,
    token: ClusterToken,
    /// Host part of local callers' principals.
    host: String,
}

impl Authenticator {
    pub fn new(config: Arc<ServerConfig>, token: ClusterToken, host: String) -> Self {
        Self {
            config,
            token,
            host,
        }
    }

    /// Identifies the caller of a client-service request, whether it came
    /// through the Unix socket or from a gateway over TCP.
    pub fn client_caller<T>(&self, request: &Request<T>) -> Result<Caller, Status> {
        let _ = (request, &self.host);
        Err(super::unimplemented("client authentication"))
    }

    /// Checks the cluster token of a worker-service request.
    pub fn check_worker<T>(&self, request: &Request<T>) -> Result<(), Status> {
        self.token.verify_request(request)
    }

    pub fn is_admin(&self, principal: &Principal) -> bool {
        self.config.is_admin(principal)
    }
}

/// The principal of a request on a Unix socket: the user name of the peer's
/// uid at `host`.
pub fn local_principal<T>(request: &Request<T>, host: &str) -> Result<Principal, Status> {
    let _ = (request, host);
    Err(super::unimplemented("peer credentials"))
}
