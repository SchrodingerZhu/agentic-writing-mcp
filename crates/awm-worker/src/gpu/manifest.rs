//! The manifest of provisioned models: converted GGUF files and downloaded
//! repository snapshots, each file with its size and BLAKE3 hash.
//!
//! Paths in the manifest are relative to its directory and must stay inside
//! the cache directory. Keys this worker does not know are kept when it
//! rewrites the manifest, so a manifest written by other tools stays intact.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use awm_core::config::{ModelSpec, Quantization};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::executors::ProgressSink;

pub const MANIFEST_FILE: &str = "manifest.json";
/// Hashes of files as last verified, keyed by their manifest path.
const STAMPS_FILE: &str = ".verified.json";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub gguf: Vec<GgufEntry>,
    #[serde(default)]
    pub snapshots: Vec<SnapshotEntry>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The repository revision that a file comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub repo: String,
    pub revision: String,
}

impl Source {
    pub fn of(spec: &ModelSpec) -> Self {
        Self {
            repo: spec.repo.clone(),
            revision: spec.revision.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub file: String,
    pub size: u64,
    pub blake3: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GgufEntry {
    pub file: String,
    pub size: u64,
    pub blake3: String,
    /// The GGUF weight type, such as `F16` or `Q8_0`.
    #[serde(rename = "type")]
    pub kind: String,
    pub source: Source,
    /// The GGUF file this one was quantized from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantized_from: Option<String>,
    /// Outcome of the review validation gate on this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<Validation>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl GgufEntry {
    pub fn record(&self) -> FileRecord {
        FileRecord {
            file: self.file.clone(),
            size: self.size,
            blake3: self.blake3.clone(),
        }
    }

    fn matches(&self, source: &Source, quantization: Quantization) -> bool {
        self.source == *source && self.kind.eq_ignore_ascii_case(quantization.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Validation {
    pub passed: bool,
    pub at: Timestamp,
    pub detail: String,
}

/// Files of one repository revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotEntry {
    /// The directory that holds the files as they are laid out in the
    /// repository.
    pub dir: String,
    pub source: Source,
    /// The files, with paths relative to the manifest directory.
    pub files: Vec<FileRecord>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SnapshotEntry {
    /// The path of `record` relative to [`dir`](Self::dir), if it lies there.
    pub fn repo_path<'a>(&self, record: &'a FileRecord) -> Option<&'a str> {
        record
            .file
            .strip_prefix(self.dir.trim_end_matches('/'))?
            .strip_prefix('/')
    }

    /// Paths of the files relative to [`dir`](Self::dir).
    pub fn repo_paths(&self) -> impl Iterator<Item = &str> {
        self.files
            .iter()
            .filter_map(|record| self.repo_path(record))
    }
}

impl Manifest {
    /// Reads the manifest in `dir`; an empty one if there is none.
    pub fn load(dir: &Path) -> io::Result<Self> {
        let path = dir.join(MANIFEST_FILE);
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {error}", path.display()),
                )
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    /// Writes the manifest to `dir` atomically.
    pub fn save(&mut self, dir: &Path) -> io::Result<()> {
        self.extra.insert(
            "generated".into(),
            Value::String(Timestamp::now().to_string()),
        );
        let mut json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        json.push(b'\n');
        write_atomic(&dir.join(MANIFEST_FILE), &json)
    }

    pub fn gguf(&self, spec: &ModelSpec, quantization: Quantization) -> Option<&GgufEntry> {
        let source = Source::of(spec);
        self.gguf
            .iter()
            .find(|entry| entry.matches(&source, quantization))
    }

    /// Adds `entry`, replacing entries for the same file or the same source
    /// and type.
    pub fn put_gguf(&mut self, entry: GgufEntry) {
        let kind = entry.kind.clone();
        self.gguf.retain(|old| {
            old.file != entry.file
                && !(old.source == entry.source && old.kind.eq_ignore_ascii_case(&kind))
        });
        self.gguf.push(entry);
    }

    pub fn gguf_mut(&mut self, file: &str) -> Option<&mut GgufEntry> {
        self.gguf.iter_mut().find(|entry| entry.file == file)
    }

    /// Snapshots of the spec's revision, most recently added last.
    pub fn snapshots<'a>(&'a self, spec: &ModelSpec) -> impl Iterator<Item = &'a SnapshotEntry> {
        let source = Source::of(spec);
        self.snapshots
            .iter()
            .filter(move |entry| entry.source == source)
    }

    /// Adds `entry`, replacing an entry for the same directory.
    pub fn put_snapshot(&mut self, entry: SnapshotEntry) {
        self.snapshots.retain(|old| old.dir != entry.dir);
        self.snapshots.push(entry);
    }
}

/// Resolves the manifest path `relative` against `dir`. Fails for absolute
/// paths and paths that leave `root`.
pub fn resolve(dir: &Path, root: &Path, relative: &str) -> io::Result<PathBuf> {
    let rejected = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("manifest path {relative:?} leaves the cache directory"),
        )
    };
    if Path::new(relative).is_absolute() {
        return Err(rejected());
    }
    let joined = normalize(&dir.join(relative));
    if joined.starts_with(normalize(root)) {
        Ok(joined)
    } else {
        Err(rejected())
    }
}

/// `path` relative to `dir`, as written in the manifest.
pub fn relative(dir: &Path, path: &Path) -> String {
    let dir = normalize(dir);
    let path = normalize(path);
    let common = dir
        .components()
        .zip(path.components())
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts: Vec<String> = dir
        .components()
        .skip(common)
        .map(|_| "..".to_owned())
        .collect();
    parts.extend(
        path.components()
            .skip(common)
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Checks files against their recorded hashes. A file whose size and
/// modification time match its last verification is not hashed again.
pub struct Verifier {
    dir: PathBuf,
    root: PathBuf,
    stamps: BTreeMap<String, Stamp>,
    changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    size: u64,
    modified_ns: u128,
    blake3: String,
}

impl Verifier {
    /// A verifier for the manifest in `dir`, inside the cache `root`.
    pub fn new(dir: &Path, root: &Path) -> Self {
        let stamps = fs::read(dir.join(STAMPS_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            dir: dir.to_owned(),
            root: root.to_owned(),
            stamps,
            changed: false,
        }
    }

    pub fn resolve(&self, relative: &str) -> io::Result<PathBuf> {
        resolve(&self.dir, &self.root, relative)
    }

    /// Whether the file matches `record`. Blocks while hashing.
    pub fn verify(
        &mut self,
        record: &FileRecord,
        progress: Option<&ProgressSink>,
    ) -> io::Result<bool> {
        let path = self.resolve(&record.file)?;
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if !metadata.is_file() || metadata.len() != record.size {
            return Ok(false);
        }
        let modified_ns = metadata
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        if let Some(stamp) = self.stamps.get(&record.file)
            && stamp.size == record.size
            && stamp.modified_ns == modified_ns
        {
            return Ok(stamp.blake3 == record.blake3);
        }
        let blake3 = hash_file(&path, &record.file, progress)?;
        self.stamps.insert(
            record.file.clone(),
            Stamp {
                size: record.size,
                modified_ns,
                blake3: blake3.clone(),
            },
        );
        self.changed = true;
        Ok(blake3 == record.blake3)
    }

    /// Hashes the file at `path` and returns its record.
    pub fn record(
        &mut self,
        path: &Path,
        progress: Option<&ProgressSink>,
    ) -> io::Result<FileRecord> {
        let file = relative(&self.dir, path);
        let metadata = fs::metadata(path)?;
        let record = FileRecord {
            blake3: hash_file(path, &file, progress)?,
            size: metadata.len(),
            file,
        };
        // Stamp it, so the next verification does not hash it again.
        let modified_ns = metadata
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        self.stamps.insert(
            record.file.clone(),
            Stamp {
                size: record.size,
                modified_ns,
                blake3: record.blake3.clone(),
            },
        );
        self.changed = true;
        Ok(record)
    }

    pub fn save(&mut self) -> io::Result<()> {
        if !self.changed {
            return Ok(());
        }
        let json = serde_json::to_vec_pretty(&self.stamps).map_err(io::Error::other)?;
        write_atomic(&self.dir.join(STAMPS_FILE), &json)?;
        self.changed = false;
        Ok(())
    }
}

/// The BLAKE3 hash of a file, as hex.
fn hash_file(path: &Path, name: &str, progress: Option<&ProgressSink>) -> io::Result<String> {
    let mut file = File::open(path)?;
    let total = file.metadata()?.len();
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0; 1 << 20];
    let mut done = 0_u64;
    let stage = format!("verifying {name}");
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        if let Some(progress) = progress
            && done % (1 << 30) < n as u64
        {
            progress.stage(&stage, done, total);
        }
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Replaces `path` with `bytes` so readers see the old or the new content.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_unknown_keys_and_reads_external_manifests() {
        let text = r#"{
            "generated": "2026-01-01T00:00:00+00:00",
            "llama_cpp": {"version": "1"},
            "gguf": [{
                "file": "m-q8_0.gguf", "size": 3, "blake3": "ab", "type": "Q8_0",
                "source": {"repo": "org/m", "revision": "r1"},
                "quantized_from": "m-f16.gguf"
            }],
            "snapshots": [{
                "dir": "m-snap", "source": {"repo": "org/m", "revision": "r1"},
                "files": [{"file": "m-snap/config.json", "size": 2, "blake3": "cd"}]
            }]
        }"#;
        let mut manifest: Manifest = serde_json::from_str(text).unwrap();
        let spec = ModelSpec::new("org/m", "r1", &[], Some(Quantization::Q8_0));
        assert_eq!(
            manifest.gguf(&spec, Quantization::Q8_0).unwrap().file,
            "m-q8_0.gguf"
        );
        assert!(manifest.gguf(&spec, Quantization::F16).is_none());
        let snapshot = manifest.snapshots(&spec).next().unwrap();
        assert_eq!(snapshot.repo_paths().collect::<Vec<_>>(), ["config.json"]);

        let dir = tempfile::tempdir().unwrap();
        manifest.save(dir.path()).unwrap();
        let reread = Manifest::load(dir.path()).unwrap();
        assert_eq!(reread.extra["llama_cpp"]["version"], "1");
        assert_eq!(reread.gguf[0].quantized_from.as_deref(), Some("m-f16.gguf"));
    }

    #[test]
    fn paths_stay_in_the_cache() {
        let root = Path::new("/cache");
        let dir = Path::new("/cache/models");
        assert_eq!(
            resolve(dir, root, "../hf/x/config.json").unwrap(),
            Path::new("/cache/hf/x/config.json")
        );
        assert!(resolve(dir, root, "../../etc/passwd").is_err());
        assert!(resolve(dir, root, "/etc/passwd").is_err());
        assert_eq!(
            relative(dir, Path::new("/cache/hf/snap/a.json")),
            "../hf/snap/a.json"
        );
        assert_eq!(relative(dir, Path::new("/cache/models/m.gguf")), "m.gguf");
    }

    #[test]
    fn verification_detects_changes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("m.gguf");
        fs::write(&path, b"weights").unwrap();
        let mut verifier = Verifier::new(root.path(), root.path());
        let record = verifier.record(&path, None).unwrap();
        assert_eq!(record.file, "m.gguf");
        assert_eq!(record.blake3, blake3::hash(b"weights").to_hex().to_string());
        assert!(verifier.verify(&record, None).unwrap());
        verifier.save().unwrap();

        // Same size, different content and modification time.
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::write(&path, b"WEIGHTS").unwrap();
        let mut verifier = Verifier::new(root.path(), root.path());
        assert!(!verifier.verify(&record, None).unwrap());
        fs::remove_file(&path).unwrap();
        assert!(!verifier.verify(&record, None).unwrap());
    }
}
