//! Who is calling.
//!
//! On the Unix socket the peer credentials name the local user. Over TCP
//! only holders of the cluster token are accepted: workers, and gateways that
//! name the local user they forward for in the
//! [`PRINCIPAL`](awm_proto::metadata::PRINCIPAL) metadata entry.

use std::sync::Arc;

use awm_client::ClusterToken;
use awm_core::{Principal, ServerConfig};
use awm_proto::metadata::PRINCIPAL;
use nix::unistd::{Uid, User};
use tonic::service::Interceptor;
use tonic::transport::server::UdsConnectInfo;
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

    /// Fails unless the caller is an admin.
    pub fn require_admin(&self, action: &str) -> Result<(), Status> {
        if self.admin {
            Ok(())
        } else {
            Err(Status::permission_denied(format!(
                "{action} requires an admin; {} is not one",
                self.principal
            )))
        }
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
    /// through the Unix socket or from a gateway over TCP. A principal in the
    /// request metadata counts only on token-authenticated connections.
    pub fn client_caller<T>(&self, request: &Request<T>) -> Result<Caller, Status> {
        let principal = if request.extensions().get::<UdsConnectInfo>().is_some() {
            local_principal(request, &self.host)?
        } else {
            self.token.verify_request(request)?;
            forwarded_principal(request)?
        };
        Ok(Caller {
            admin: self.config.is_admin(&principal),
            principal,
        })
    }

    /// An interceptor that rejects requests without the cluster token, for
    /// the services on the TCP listener.
    pub fn token_interceptor(&self) -> TokenCheck {
        TokenCheck(self.token.clone())
    }
}

/// Rejects requests that do not carry the cluster token.
#[derive(Debug, Clone)]
pub struct TokenCheck(ClusterToken);

impl Interceptor for TokenCheck {
    fn call(&mut self, request: Request<()>) -> Result<Request<()>, Status> {
        self.0.verify_request(&request)?;
        Ok(request)
    }
}

/// The principal of a request on a Unix socket: the user name of the peer's
/// uid at `host`.
pub fn local_principal<T>(request: &Request<T>, host: &str) -> Result<Principal, Status> {
    let uid = request
        .extensions()
        .get::<UdsConnectInfo>()
        .and_then(|info| info.peer_cred)
        .map(|cred| cred.uid())
        .ok_or_else(|| Status::unauthenticated("the peer credentials are unavailable"))?;
    let user = User::from_uid(Uid::from_raw(uid))
        .map_err(|err| Status::internal(format!("cannot look up uid {uid}: {err}")))?
        .ok_or_else(|| Status::permission_denied(format!("uid {uid} has no user name")))?;
    format!("{}@{host}", user.name)
        .parse()
        .map_err(|err| Status::permission_denied(format!("{err}")))
}

/// The principal that a gateway names in the request metadata.
fn forwarded_principal<T>(request: &Request<T>) -> Result<Principal, Status> {
    let value = request
        .metadata()
        .get(PRINCIPAL)
        .ok_or_else(|| Status::unauthenticated(format!("missing {PRINCIPAL} metadata")))?;
    value
        .to_str()
        .ok()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| Status::unauthenticated(format!("invalid {PRINCIPAL} metadata")))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn authenticator() -> Authenticator {
        let config = ServerConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            client_socket: PathBuf::from("/nonexistent"),
            host: None,
            state_dir: PathBuf::from("/nonexistent"),
            cache_dir: PathBuf::from("/nonexistent"),
            cluster_token_file: PathBuf::from("/nonexistent"),
            admins: vec!["carol".into()],
            artifacts: Default::default(),
            result_cache: Default::default(),
            jobs: Default::default(),
        };
        let token = ClusterToken::new("t0ken").unwrap();
        Authenticator::new(Arc::new(config), token, "server".into())
    }

    fn tcp_request(token: Option<&str>, principal: Option<&str>) -> Request<()> {
        let mut request = Request::new(());
        if let Some(token) = token {
            let value = format!("Bearer {token}").parse().unwrap();
            request.metadata_mut().insert("authorization", value);
        }
        if let Some(principal) = principal {
            request
                .metadata_mut()
                .insert(PRINCIPAL, principal.parse().unwrap());
        }
        request
    }

    #[test]
    fn tcp_callers_need_token_and_principal() {
        let auth = authenticator();
        let caller = auth
            .client_caller(&tcp_request(Some("t0ken"), Some("carol@gw")))
            .unwrap();
        assert_eq!(caller.principal, Principal::new("carol", "gw"));
        assert!(caller.admin);

        let caller = auth
            .client_caller(&tcp_request(Some("t0ken"), Some("alice@gw")))
            .unwrap();
        assert!(!caller.admin);
        assert!(caller.may_access(&Principal::new("alice", "gw")));
        assert!(!caller.may_access(&Principal::new("alice", "other")));

        let rejected = [
            tcp_request(None, Some("alice@gw")),
            tcp_request(Some("wrong"), Some("alice@gw")),
            tcp_request(Some("t0ken"), None),
            tcp_request(Some("t0ken"), Some("not-a-principal")),
        ];
        for request in rejected {
            let status = auth.client_caller(&request).unwrap_err();
            assert_eq!(status.code(), tonic::Code::Unauthenticated);
        }
    }
}
