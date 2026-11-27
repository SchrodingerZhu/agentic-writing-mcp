//! The identity of a caller.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A local user on a cluster host, written `user@host`. Both parts are
/// non-empty visible ASCII without `@`, so a principal fits in gRPC metadata.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Principal {
    pub user: String,
    pub host: String,
}

impl Principal {
    pub fn new(user: impl Into<String>, host: impl Into<String>) -> Self {
        Self {
            user: user.into(),
            host: host.into(),
        }
    }
}

impl fmt::Display for Principal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.user, self.host)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid principal {0:?}: expected user@host")]
pub struct ParsePrincipalError(String);

impl FromStr for Principal {
    type Err = ParsePrincipalError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let valid = |part: &str| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_graphic() && b != b'@')
        };
        match s.split_once('@') {
            Some((user, host)) if valid(user) && valid(host) => Ok(Self::new(user, host)),
            _ => Err(ParsePrincipalError(s.to_owned())),
        }
    }
}

impl Serialize for Principal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Principal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = Cow::<str>::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for Principal {
    fn schema_name() -> Cow<'static, str> {
        "Principal".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "A user on a host, written user@host.",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_display() {
        let p: Principal = "alice@node-1".parse().unwrap();
        assert_eq!(p, Principal::new("alice", "node-1"));
        assert_eq!(p.to_string(), "alice@node-1");
    }

    #[test]
    fn reject_malformed() {
        for s in [
            "",
            "alice",
            "@host",
            "alice@",
            "a@b@c",
            "a b@c",
            "jos\u{e9}@h",
        ] {
            assert!(s.parse::<Principal>().is_err(), "{s:?}");
        }
    }

    #[test]
    fn serde_as_string() {
        let p = Principal::new("bob", "h");
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(json, r#""bob@h""#);
        assert_eq!(serde_json::from_str::<Principal>(&json).unwrap(), p);
    }
}
