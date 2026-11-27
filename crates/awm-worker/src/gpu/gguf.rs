//! The GGUF metadata needed to estimate the memory a model needs.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// Shape of the attention layers, from the model's GGUF metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelShape {
    pub layers: u64,
    /// Key-value heads per layer.
    pub kv_heads: Vec<u64>,
    pub key_length: u64,
    pub value_length: u64,
}

impl ModelShape {
    pub fn read(path: &Path) -> io::Result<Self> {
        let mut reader = BufReader::new(File::open(path)?);
        let metadata = read_metadata(&mut reader)?;
        Self::from_metadata(&metadata)
            .ok_or_else(|| invalid(format!("{} lacks the attention metadata", path.display())))
    }

    fn from_metadata(metadata: &HashMap<String, Value>) -> Option<Self> {
        let Some(Value::String(arch)) = metadata.get("general.architecture") else {
            return None;
        };
        let int = |key: &str| match metadata.get(&format!("{arch}.{key}")) {
            Some(Value::Int(value)) => Some(*value),
            _ => None,
        };
        let layers = int("block_count")?;
        let heads = int("attention.head_count")?;
        let embedding = int("embedding_length")?;
        let kv_heads = match metadata.get(&format!("{arch}.attention.head_count_kv")) {
            Some(Value::Int(value)) => vec![*value; usize::try_from(layers).ok()?],
            Some(Value::IntArray(values)) => values.clone(),
            _ => vec![heads; usize::try_from(layers).ok()?],
        };
        let head_dim = embedding.checked_div(heads)?;
        Some(Self {
            layers,
            kv_heads,
            key_length: int("attention.key_length").unwrap_or(head_dim),
            value_length: int("attention.value_length").unwrap_or(head_dim),
        })
    }

    /// Bytes of an F16 key-value cache holding `tokens` tokens.
    pub fn kv_cache_bytes(&self, tokens: u64) -> u64 {
        let per_token: u64 = self
            .kv_heads
            .iter()
            .map(|heads| heads * (self.key_length + self.value_length) * 2)
            .sum();
        per_token.saturating_mul(tokens)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Int(u64),
    String(String),
    IntArray(Vec<u64>),
    Other,
}

const MAGIC: &[u8; 4] = b"GGUF";

fn read_metadata(reader: &mut (impl Read + Seek)) -> io::Result<HashMap<String, Value>> {
    let mut magic = [0; 4];
    reader.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(invalid("not a GGUF file".into()));
    }
    let version = read_u32(reader)?;
    if version < 2 {
        return Err(invalid(format!("unsupported GGUF version {version}")));
    }
    let _tensors = read_u64(reader)?;
    let count = read_u64(reader)?;
    let mut metadata = HashMap::new();
    for _ in 0..count {
        let key = read_string(reader)?;
        let kind = read_u32(reader)?;
        let value = read_value(reader, kind)?;
        metadata.insert(key, value);
    }
    Ok(metadata)
}

// Value types of the GGUF format.
const UINT8: u32 = 0;
const INT8: u32 = 1;
const UINT16: u32 = 2;
const INT16: u32 = 3;
const UINT32: u32 = 4;
const INT32: u32 = 5;
const FLOAT32: u32 = 6;
const BOOL: u32 = 7;
const STRING: u32 = 8;
const ARRAY: u32 = 9;
const UINT64: u32 = 10;
const INT64: u32 = 11;
const FLOAT64: u32 = 12;

fn scalar_size(kind: u32) -> Option<u64> {
    match kind {
        UINT8 | INT8 | BOOL => Some(1),
        UINT16 | INT16 => Some(2),
        UINT32 | INT32 | FLOAT32 => Some(4),
        UINT64 | INT64 | FLOAT64 => Some(8),
        _ => None,
    }
}

fn read_value(reader: &mut (impl Read + Seek), kind: u32) -> io::Result<Value> {
    match kind {
        STRING => read_string(reader).map(Value::String),
        ARRAY => {
            let element = read_u32(reader)?;
            let len = read_u64(reader)?;
            match (element, scalar_size(element)) {
                (UINT32 | INT32 | UINT64 | INT64, Some(_)) if len <= 4096 => {
                    let values = (0..len)
                        .map(|_| read_int(reader, element))
                        .collect::<io::Result<_>>()?;
                    Ok(Value::IntArray(values))
                }
                (_, Some(size)) => {
                    skip(reader, size.saturating_mul(len))?;
                    Ok(Value::Other)
                }
                (STRING, None) => {
                    for _ in 0..len {
                        let n = read_u64(reader)?;
                        skip(reader, n)?;
                    }
                    Ok(Value::Other)
                }
                _ => Err(invalid(format!("unsupported GGUF array of type {element}"))),
            }
        }
        UINT8 | UINT16 | UINT32 | UINT64 | INT8 | INT16 | INT32 | INT64 => {
            read_int(reader, kind).map(Value::Int)
        }
        _ => {
            let size = scalar_size(kind)
                .ok_or_else(|| invalid(format!("unknown GGUF value type {kind}")))?;
            skip(reader, size)?;
            Ok(Value::Other)
        }
    }
}

/// An integer value; negative values, which no size takes, read as zero.
fn read_int(reader: &mut impl Read, kind: u32) -> io::Result<u64> {
    let mut buf = [0; 8];
    let size = scalar_size(kind).unwrap_or(8) as usize;
    reader.read_exact(&mut buf[..size])?;
    let unsigned = u64::from_le_bytes(buf);
    let signed = matches!(kind, INT8 | INT16 | INT32 | INT64);
    let negative = signed && buf[size - 1] & 0x80 != 0;
    Ok(if negative { 0 } else { unsigned })
}

fn read_u32(reader: &mut impl Read) -> io::Result<u32> {
    let mut buf = [0; 4];
    reader.read_exact(&mut buf)?;
    Ok(u32::from_le_bytes(buf))
}

fn read_u64(reader: &mut impl Read) -> io::Result<u64> {
    let mut buf = [0; 8];
    reader.read_exact(&mut buf)?;
    Ok(u64::from_le_bytes(buf))
}

fn read_string(reader: &mut impl Read) -> io::Result<String> {
    let len = read_u64(reader)?;
    if len > 1 << 20 {
        return Err(invalid(format!("GGUF string of {len} bytes")));
    }
    let mut buf = vec![0; len as usize];
    reader.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|_| invalid("GGUF string is not UTF-8".into()))
}

fn skip(reader: &mut impl Seek, bytes: u64) -> io::Result<()> {
    let offset = i64::try_from(bytes).map_err(|_| invalid("GGUF value too large".into()))?;
    reader.seek(SeekFrom::Current(offset)).map(drop)
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A GGUF header with the metadata of a small model and no tensors.
    pub(crate) fn synthetic_gguf(
        layers: u32,
        heads: u32,
        kv_heads: u32,
        embedding: u32,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        let string = |out: &mut Vec<u8>, s: &str| {
            out.extend((s.len() as u64).to_le_bytes());
            out.extend(s.as_bytes());
        };
        out.extend(MAGIC);
        out.extend(3_u32.to_le_bytes());
        out.extend(0_u64.to_le_bytes());
        out.extend(7_u64.to_le_bytes());
        string(&mut out, "general.architecture");
        out.extend(STRING.to_le_bytes());
        string(&mut out, "phi3");
        string(&mut out, "tokenizer.ggml.tokens");
        out.extend(ARRAY.to_le_bytes());
        out.extend(STRING.to_le_bytes());
        out.extend(2_u64.to_le_bytes());
        string(&mut out, "a");
        string(&mut out, "bc");
        string(&mut out, "tokenizer.ggml.scores");
        out.extend(ARRAY.to_le_bytes());
        out.extend(FLOAT32.to_le_bytes());
        out.extend(2_u64.to_le_bytes());
        out.extend([0; 8]);
        for (key, value) in [
            ("phi3.block_count", layers),
            ("phi3.attention.head_count", heads),
            ("phi3.attention.head_count_kv", kv_heads),
            ("phi3.embedding_length", embedding),
        ] {
            string(&mut out, key);
            out.extend(UINT32.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        out
    }

    #[test]
    fn reads_shape_and_estimates_kv_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.gguf");
        std::fs::write(&path, synthetic_gguf(40, 40, 10, 5120)).unwrap();
        let shape = ModelShape::read(&path).unwrap();
        assert_eq!(shape.layers, 40);
        assert_eq!(shape.key_length, 128);
        // 40 layers × 10 heads × (128 + 128) × 2 bytes = 200 KiB per token.
        assert_eq!(shape.kv_cache_bytes(1), 204_800);

        std::fs::write(&path, b"GGML....").unwrap();
        assert!(ModelShape::read(&path).is_err());
    }
}
