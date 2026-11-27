//! Content-addressed keys for job results.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::SCHEMA_VERSION;
use crate::job::JobSpec;

/// BLAKE3 hash, in lowercase hex, of everything a job result depends on.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CacheKey(String);

impl CacheKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CacheKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid cache key {0:?}: expected 64 lowercase hex digits")]
pub struct ParseCacheKeyError(String);

impl FromStr for CacheKey {
    type Err = ParseCacheKeyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let valid = s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if valid {
            Ok(Self(s.to_owned()))
        } else {
            Err(ParseCacheKeyError(s.to_owned()))
        }
    }
}

impl TryFrom<String> for CacheKey {
    type Error = ParseCacheKeyError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<CacheKey> for String {
    fn from(key: CacheKey) -> Self {
        key.0
    }
}

/// Computes the cache key of a job.
///
/// The key covers the job kind, [`SCHEMA_VERSION`], the kind's
/// [analyzer version](crate::JobKind::analyzer_version), the normalized spec
/// in a canonical JSON encoding, and `model_ids`: the models and data files
/// the result depends on, such as pinned model revisions and the hash of the
/// STE dictionary. The order of `model_ids` does not matter.
pub fn cache_key(spec: &JobSpec, model_ids: &[String]) -> CacheKey {
    let mut spec = spec.clone();
    spec.normalize();
    let kind = spec.kind();

    let mut models: Vec<&str> = model_ids.iter().map(String::as_str).collect();
    models.sort_unstable();
    models.dedup();

    let mut canonical = Vec::new();
    let value = serde_json::to_value(&spec).expect("job specs serialize to JSON");
    write_canonical(&value, &mut canonical);

    let mut hasher = blake3::Hasher::new_derive_key("agentic-writing-mcp 2026 job cache key");
    let mut field = |bytes: &[u8]| {
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    field(kind.as_str().as_bytes());
    field(&SCHEMA_VERSION.to_le_bytes());
    field(&kind.analyzer_version().to_le_bytes());
    field(&canonical);
    field(&(models.len() as u64).to_le_bytes());
    for model in models {
        field(model.as_bytes());
    }
    CacheKey(hasher.finalize().to_hex().to_string())
}

/// Writes `value` as JSON with object keys sorted and no whitespace.
fn write_canonical(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canonical(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            out.push(b'{');
            for (i, (key, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, key).expect("writing to a Vec cannot fail");
                out.push(b':');
                write_canonical(item, out);
            }
            out.push(b'}');
        }
        scalar => serde_json::to_writer(&mut *out, scalar).expect("writing to a Vec cannot fail"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{SteSpec, TextFormat, WritingType};

    fn ste(nouns: &[&str]) -> JobSpec {
        JobSpec::Ste(SteSpec {
            text: "Close the valve.".into(),
            format: TextFormat::Plain,
            writing: WritingType::Procedural,
            technical_nouns: nouns.iter().map(|s| s.to_string()).collect(),
            technical_verbs: vec![],
        })
    }

    #[test]
    fn stable_value() {
        // Changing this value invalidates every cached result; do it only
        // together with a version bump.
        let key = cache_key(&ste(&["valve"]), &["dict:abc".into()]);
        assert_eq!(
            key.as_str(),
            "8669831d0d6b2ff4b3e1194f1da63ac3abafdcc88f75623d086c7f2682fb0c47"
        );
    }

    #[test]
    fn insensitive_to_order_and_duplicates() {
        let models = ["b".to_string(), "a".to_string()];
        let reordered = ["a".to_string(), "b".to_string(), "a".to_string()];
        assert_eq!(
            cache_key(&ste(&["pump", "valve"]), &models),
            cache_key(&ste(&["valve", "pump", "valve"]), &reordered),
        );
    }

    #[test]
    fn sensitive_to_inputs() {
        let base = cache_key(&ste(&[]), &[]);
        assert_ne!(base, cache_key(&ste(&["valve"]), &[]));
        assert_ne!(base, cache_key(&ste(&[]), &["m".into()]));
    }

    #[test]
    fn canonical_sorts_keys() {
        let value: Value =
            serde_json::from_str(r#"{"b": [1, {"d": 2, "c": "x"}], "a": null}"#).unwrap();
        let mut out = Vec::new();
        write_canonical(&value, &mut out);
        assert_eq!(out, br#"{"a":null,"b":[1,{"c":"x","d":2}]}"#);
    }

    #[test]
    fn parse_round_trip() {
        let key = cache_key(&ste(&[]), &[]);
        assert_eq!(key.as_str().parse::<CacheKey>().unwrap(), key);
        assert!("ABC".parse::<CacheKey>().is_err());
    }
}
