//! The cluster token that workers and gateways present to the server.

use std::fmt;
use std::path::Path;

use awm_proto::metadata::AUTHORIZATION;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::service::Interceptor;
use tonic::{Request, Status};

/// A shared secret. Its `Debug` output does not show the secret.
#[derive(Clone)]
pub struct ClusterToken(String);

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("cannot read the cluster token from {}: {source}", path.display())]
    Read {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error("the cluster token must be non-empty visible ASCII")]
    Invalid,
}

impl ClusterToken {
    pub fn new(token: impl Into<String>) -> Result<Self, TokenError> {
        let token = token.into();
        let valid = !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic());
        if valid {
            Ok(Self(token))
        } else {
            Err(TokenError::Invalid)
        }
    }

    /// Reads a token file, ignoring surrounding whitespace.
    pub fn from_file(path: &Path) -> Result<Self, TokenError> {
        let text = std::fs::read_to_string(path).map_err(|source| TokenError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::new(text.trim())
    }

    /// The `authorization` metadata value for this token.
    pub fn bearer(&self) -> MetadataValue<Ascii> {
        format!("Bearer {}", self.0)
            .parse()
            .expect("tokens are visible ASCII")
    }

    /// Whether an `authorization` metadata value carries this token. The
    /// comparison takes the same time wherever the values differ.
    pub fn verify(&self, authorization: &str) -> bool {
        let Some(presented) = authorization.strip_prefix("Bearer ") else {
            return false;
        };
        // `blake3::Hash` compares in constant time.
        blake3::hash(presented.as_bytes()) == blake3::hash(self.0.as_bytes())
    }

    /// Checks the `authorization` metadata of a request.
    pub fn verify_request<T>(&self, request: &Request<T>) -> Result<(), Status> {
        let presented = request
            .metadata()
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if self.verify(presented) {
            Ok(())
        } else {
            Err(Status::unauthenticated("missing or wrong cluster token"))
        }
    }
}

impl fmt::Debug for ClusterToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClusterToken(..)")
    }
}

/// Adds the cluster token, if any, to every request.
#[derive(Debug, Clone, Default)]
pub struct TokenInterceptor {
    bearer: Option<MetadataValue<Ascii>>,
}

impl TokenInterceptor {
    pub fn new(token: Option<&ClusterToken>) -> Self {
        Self {
            bearer: token.map(ClusterToken::bearer),
        }
    }
}

impl Interceptor for TokenInterceptor {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        if let Some(bearer) = &self.bearer {
            request.metadata_mut().insert(AUTHORIZATION, bearer.clone());
        }
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify() {
        let token = ClusterToken::new("s3cret").unwrap();
        assert!(token.verify("Bearer s3cret"));
        assert!(!token.verify("Bearer s3cre"));
        assert!(!token.verify("s3cret"));
        assert!(ClusterToken::new("has space").is_err());
        assert_eq!(format!("{token:?}"), "ClusterToken(..)");
    }

    #[test]
    fn from_file_trims() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        std::fs::write(&path, "abc\n").unwrap();
        assert!(ClusterToken::from_file(&path).unwrap().verify("Bearer abc"));
    }
}
