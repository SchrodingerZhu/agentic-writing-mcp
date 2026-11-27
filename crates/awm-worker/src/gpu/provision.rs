//! Downloading and converting models.
//!
//! Each model is fetched at its pinned revision into the Hugging Face cache
//! under `<cache>/hf`, converted to GGUF when a quantization is set, and
//! recorded in the manifest under `<cache>/models` with the BLAKE3 hash of
//! every file. A GGUF file that the manifest lists for the model's revision
//! and type is used as it is, so models converted elsewhere can be copied in
//! together with their manifest entries.
//!
//! Conversion runs llama.cpp's `convert_hf_to_gguf`, then
//! `llama-quantize` for quantized types; the F16 file it quantizes from is
//! kept.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use awm_core::config::{ModelSpec, Quantization};
use awm_core::{ErrorCode, JobError};
use hf_hub::progress::{DownloadEvent, ProgressEvent, ProgressHandler};
use tokio::process::Command;
use tracing::{info, warn};

use super::manifest::{self, GgufEntry, Manifest, SnapshotEntry, Source, Validation, Verifier};
use crate::executors::ProgressSink;

const CACHEDIR_TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n\
# This file is a cache directory tag created by agentic-writing-mcp.\n\
# For information about cache directory tags see https://bford.info/cachedir/\n";

/// File extensions of model weights. Weights are only downloaded when they
/// are loaded directly or converted.
const WEIGHT_EXTENSIONS: [&str; 10] = [
    ".safetensors",
    ".bin",
    ".pt",
    ".pth",
    ".ckpt",
    ".h5",
    ".msgpack",
    ".gguf",
    ".onnx",
    ".ot",
];

/// A model ready to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionedModel {
    pub spec: ModelSpec,
    /// The downloaded repository files. For converted models these are the
    /// files besides the weights, such as the tokenizer.
    pub dir: PathBuf,
    /// The converted weights, when the spec sets a quantization.
    pub gguf: Option<PathBuf>,
}

/// The programs that convert models to GGUF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertTools {
    /// llama.cpp's `convert_hf_to_gguf` script.
    pub converter: PathBuf,
    pub quantize: PathBuf,
}

impl Default for ConvertTools {
    fn default() -> Self {
        Self {
            converter: "convert_hf_to_gguf".into(),
            quantize: "llama-quantize".into(),
        }
    }
}

#[derive(Clone)]
pub struct Provisioner {
    cache_dir: PathBuf,
    hf_token_file: Option<PathBuf>,
    tools: ConvertTools,
    /// Serializes provisioning, which rewrites the manifest.
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl Provisioner {
    pub fn new(cache_dir: &Path, hf_token_file: Option<&Path>) -> Self {
        Self {
            cache_dir: cache_dir.to_owned(),
            hf_token_file: hf_token_file.map(Path::to_owned),
            tools: ConvertTools::default(),
            lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub fn with_tools(mut self, tools: ConvertTools) -> Self {
        self.tools = tools;
        self
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn hf_token_file(&self) -> Option<&Path> {
        self.hf_token_file.as_deref()
    }

    /// Where the manifest and the GGUF files are.
    pub fn models_dir(&self) -> PathBuf {
        self.cache_dir.join("models")
    }

    /// The Hugging Face cache.
    pub fn hf_dir(&self) -> PathBuf {
        self.cache_dir.join("hf")
    }

    /// The model if it is provisioned and its files match the manifest.
    /// Blocks while hashing files whose hash is not recorded for their
    /// current size and modification time.
    pub fn local(&self, spec: &ModelSpec) -> Result<Option<ProvisionedModel>, JobError> {
        self.local_with(spec, None).map_err(io_error)
    }

    fn local_with(
        &self,
        spec: &ModelSpec,
        progress: Option<&ProgressSink>,
    ) -> io::Result<Option<ProvisionedModel>> {
        let models = self.models_dir();
        let manifest = Manifest::load(&models)?;
        let mut verifier = Verifier::new(&models, &self.cache_dir);
        let found = find_local(&manifest, &mut verifier, spec, progress);
        verifier.save()?;
        found
    }

    /// Downloads and converts the model unless it is provisioned already.
    #[tracing::instrument(skip_all, fields(model = %spec.id()))]
    pub async fn ensure(
        &self,
        spec: &ModelSpec,
        progress: &ProgressSink,
    ) -> Result<ProvisionedModel, JobError> {
        let _lock = self.lock.lock().await;
        if let Some(model) = self
            .blocking(progress, {
                let spec = spec.clone();
                move |this, progress| this.local_with(&spec, Some(&progress))
            })
            .await?
        {
            return Ok(model);
        }
        info!(model = %spec.id(), "provisioning");
        self.prepare_dirs().map_err(io_error)?;

        let gguf = match spec.quantization {
            Some(quantization) => {
                self.blocking(progress, {
                    let spec = spec.clone();
                    move |this, progress| this.gguf_path(&spec, quantization, Some(&progress))
                })
                .await?
            }
            None => None,
        };
        // Weights are needed to load the model directly or to convert it.
        let needs_weights = spec.quantization.is_none() || gguf.is_none();
        let snapshot = self.fetch(spec, needs_weights, progress).await?;
        self.blocking(progress, {
            let spec = spec.clone();
            let snapshot = snapshot.clone();
            move |this, progress| this.record_snapshot(&spec, &snapshot, &progress)
        })
        .await?;

        if let Some(quantization) = spec.quantization
            && gguf.is_none()
        {
            self.convert(spec, quantization, &snapshot, progress)
                .await?;
        }

        self.blocking(progress, {
            let spec = spec.clone();
            move |this, progress| this.local_with(&spec, Some(&progress))
        })
        .await?
        .ok_or_else(|| {
            JobError::internal(format!("{} does not verify after provisioning", spec.id()))
        })
    }

    /// The recorded validation of the model's GGUF file.
    pub fn validation(&self, model: &ProvisionedModel) -> Result<Option<Validation>, JobError> {
        let Some(gguf) = &model.gguf else {
            return Ok(None);
        };
        let models = self.models_dir();
        let manifest = Manifest::load(&models).map_err(io_error)?;
        let file = manifest::relative(&models, gguf);
        Ok(manifest
            .gguf
            .iter()
            .find(|entry| entry.file == file)
            .and_then(|entry| entry.validation.clone()))
    }

    /// Records the outcome of validating the model's GGUF file.
    pub async fn record_validation(
        &self,
        model: &ProvisionedModel,
        validation: Validation,
    ) -> Result<(), JobError> {
        let Some(gguf) = &model.gguf else {
            return Ok(());
        };
        let _lock = self.lock.lock().await;
        let models = self.models_dir();
        let mut manifest = Manifest::load(&models).map_err(io_error)?;
        let file = manifest::relative(&models, gguf);
        let entry = manifest
            .gguf_mut(&file)
            .ok_or_else(|| JobError::internal(format!("{file} is not in the manifest")))?;
        entry.validation = Some(validation);
        manifest.save(&models).map_err(io_error)
    }

    fn prepare_dirs(&self) -> io::Result<()> {
        fs::create_dir_all(self.models_dir())?;
        let tag = self.cache_dir.join("CACHEDIR.TAG");
        if !tag.exists() {
            manifest::write_atomic(&tag, CACHEDIR_TAG.as_bytes())?;
        }
        Ok(())
    }

    /// The verified GGUF file of `spec` in `quantization`, if any.
    fn gguf_path(
        &self,
        spec: &ModelSpec,
        quantization: Quantization,
        progress: Option<&ProgressSink>,
    ) -> io::Result<Option<PathBuf>> {
        let models = self.models_dir();
        let manifest = Manifest::load(&models)?;
        let mut verifier = Verifier::new(&models, &self.cache_dir);
        let path = verified_gguf(&manifest, &mut verifier, spec, quantization, progress);
        verifier.save()?;
        path
    }

    /// The snapshot directory of `spec` in the Hugging Face cache, with the
    /// spec's files, downloaded unless they are there already.
    async fn fetch(
        &self,
        spec: &ModelSpec,
        weights: bool,
        progress: &ProgressSink,
    ) -> Result<PathBuf, JobError> {
        let selection = Selection {
            patterns: &spec.files,
            weights,
        };
        let local = hf_snapshot_dir(&self.hf_dir(), spec);
        if !spec.files.is_empty() && selection.covered_by(&list_files(&local)) {
            return Ok(local);
        }

        let token = match &self.hf_token_file {
            Some(path) => {
                let token = fs::read_to_string(path).map_err(|error| {
                    JobError::internal(format!("cannot read {}: {error}", path.display()))
                })?;
                Some(token.trim().to_owned()).filter(|token| !token.is_empty())
            }
            None => None,
        };
        let mut builder = hf_hub::HFClient::builder().cache_dir(self.hf_dir());
        if let Some(token) = token {
            builder = builder.token(token);
        }
        let client = builder.build().map_err(hub_error)?;
        let (owner, name) = hf_hub::split_id(&spec.repo);
        let stage = format!("downloading {}", spec.repo);
        progress.stage(&stage, 0, 0);
        let handler = DownloadProgress {
            sink: progress.clone(),
            stage,
            state: Mutex::default(),
        };
        let ignored: Vec<String> = if weights {
            Vec::new()
        } else {
            WEIGHT_EXTENSIONS
                .iter()
                .map(|ext| format!("*{ext}"))
                .collect()
        };
        let allowed: Vec<String> = spec
            .files
            .iter()
            .filter(|pattern| weights || !is_weight(pattern))
            .cloned()
            .collect();
        info!(repo = %spec.repo, revision = %spec.revision, weights, "downloading");
        let dir = client
            .model(owner, name)
            .snapshot_download()
            .revision(spec.revision.clone())
            .maybe_allow_patterns((!allowed.is_empty()).then_some(allowed))
            .maybe_ignore_patterns((!ignored.is_empty()).then_some(ignored))
            .progress(hf_hub::progress::Progress::new(handler))
            .send()
            .await
            .map_err(hub_error)?;
        Ok(dir)
    }

    /// Records the files of `snapshot` that loading the model needs.
    fn record_snapshot(
        &self,
        spec: &ModelSpec,
        snapshot: &Path,
        progress: &ProgressSink,
    ) -> io::Result<()> {
        let selection = Selection {
            patterns: &spec.files,
            weights: spec.quantization.is_none(),
        };
        let models = self.models_dir();
        let mut manifest = Manifest::load(&models)?;
        let mut verifier = Verifier::new(&models, &self.cache_dir);
        let mut files = Vec::new();
        for path in list_files(snapshot) {
            if selection.wanted(&path) {
                files.push(verifier.record(&snapshot.join(&path), Some(progress))?);
            }
        }
        manifest.put_snapshot(SnapshotEntry {
            dir: manifest::relative(&models, snapshot),
            source: Source::of(spec),
            files,
            extra: Default::default(),
        });
        verifier.save()?;
        manifest.save(&models)
    }

    async fn convert(
        &self,
        spec: &ModelSpec,
        quantization: Quantization,
        snapshot: &Path,
        progress: &ProgressSink,
    ) -> Result<PathBuf, JobError> {
        let models = self.models_dir();
        let base_type = match quantization {
            Quantization::Q8_0 => Quantization::F16,
            other => other,
        };
        let existing_base = if base_type == quantization {
            None
        } else {
            self.blocking(progress, {
                let spec = spec.clone();
                move |this, progress| this.gguf_path(&spec, base_type, Some(&progress))
            })
            .await?
        };
        let base = match existing_base {
            Some(base) => base,
            None => {
                let out = models.join(gguf_file_name(spec, base_type));
                progress.stage(&format!("converting {} to {base_type}", spec.repo), 0, 0);
                let mut args: Vec<OsString> = vec![snapshot.into(), "--outfile".into()];
                args.extend([
                    partial(&out).into(),
                    "--outtype".into(),
                    base_type.as_str().into(),
                ]);
                run_tool(&self.tools.converter, &args).await?;
                self.finish_gguf(spec, base_type, &out, None, progress)
                    .await?;
                out
            }
        };
        if base_type == quantization {
            return Ok(base);
        }
        let out = models.join(gguf_file_name(spec, quantization));
        progress.stage(&format!("quantizing {} to {quantization}", spec.repo), 0, 0);
        let args: Vec<OsString> = vec![
            base.clone().into(),
            partial(&out).into(),
            quantization.as_str().to_uppercase().into(),
        ];
        run_tool(&self.tools.quantize, &args).await?;
        self.finish_gguf(spec, quantization, &out, Some(&base), progress)
            .await?;
        Ok(out)
    }

    /// Moves a finished conversion into place and records it.
    async fn finish_gguf(
        &self,
        spec: &ModelSpec,
        quantization: Quantization,
        out: &Path,
        quantized_from: Option<&Path>,
        progress: &ProgressSink,
    ) -> Result<(), JobError> {
        let spec = spec.clone();
        let out = out.to_owned();
        let quantized_from = quantized_from.map(Path::to_owned);
        self.blocking(progress, move |this, progress| {
            fs::rename(partial(&out), &out)?;
            let models = this.models_dir();
            let mut manifest = Manifest::load(&models)?;
            let mut verifier = Verifier::new(&models, &this.cache_dir);
            let record = verifier.record(&out, Some(&progress))?;
            manifest.put_gguf(GgufEntry {
                file: record.file,
                size: record.size,
                blake3: record.blake3,
                kind: quantization.as_str().to_uppercase(),
                source: Source::of(&spec),
                quantized_from: quantized_from.map(|path| manifest::relative(&models, &path)),
                validation: None,
                extra: Default::default(),
            });
            verifier.save()?;
            manifest.save(&models)
        })
        .await
    }

    /// Runs `f` on a blocking thread.
    async fn blocking<T: Send + 'static>(
        &self,
        progress: &ProgressSink,
        f: impl FnOnce(Self, ProgressSink) -> io::Result<T> + Send + 'static,
    ) -> Result<T, JobError> {
        let this = self.clone();
        let progress = progress.clone();
        tokio::task::spawn_blocking(move || f(this, progress))
            .await
            .map_err(|error| JobError::internal(format!("provisioning task failed: {error}")))?
            .map_err(io_error)
    }
}

/// The provisioned model of `spec` that the manifest lists, if its files
/// verify.
fn find_local(
    manifest: &Manifest,
    verifier: &mut Verifier,
    spec: &ModelSpec,
    progress: Option<&ProgressSink>,
) -> io::Result<Option<ProvisionedModel>> {
    let gguf = match spec.quantization {
        Some(quantization) => {
            match verified_gguf(manifest, verifier, spec, quantization, progress)? {
                Some(path) => Some(path),
                None => return Ok(None),
            }
        }
        None => None,
    };
    let selection = Selection {
        patterns: &spec.files,
        weights: spec.quantization.is_none(),
    };
    for snapshot in manifest
        .snapshots(spec)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let paths: Vec<String> = snapshot.repo_paths().map(str::to_owned).collect();
        if !selection.covered_by(&paths) {
            continue;
        }
        let mut valid = true;
        for record in &snapshot.files {
            let Some(path) = snapshot.repo_path(record) else {
                continue;
            };
            if selection.wanted(path) && !verifier.verify(record, progress)? {
                warn!(file = %record.file, "file does not match the manifest");
                valid = false;
                break;
            }
        }
        if valid {
            return Ok(Some(ProvisionedModel {
                spec: spec.clone(),
                dir: verifier.resolve(&snapshot.dir)?,
                gguf,
            }));
        }
    }
    Ok(None)
}

fn verified_gguf(
    manifest: &Manifest,
    verifier: &mut Verifier,
    spec: &ModelSpec,
    quantization: Quantization,
    progress: Option<&ProgressSink>,
) -> io::Result<Option<PathBuf>> {
    let Some(entry) = manifest.gguf(spec, quantization) else {
        return Ok(None);
    };
    if verifier.verify(&entry.record(), progress)? {
        verifier.resolve(&entry.file).map(Some)
    } else {
        warn!(file = %entry.file, "GGUF file does not match the manifest");
        Ok(None)
    }
}

/// Which repository files a model needs.
struct Selection<'a> {
    /// Patterns from the spec; empty means every file.
    patterns: &'a [String],
    /// Whether weights are needed.
    weights: bool,
}

impl Selection<'_> {
    fn wanted(&self, path: &str) -> bool {
        (self.weights || !is_weight(path))
            && (self.patterns.is_empty() || self.patterns.iter().any(|p| glob_match(p, path)))
    }

    /// Whether `paths` hold a file for every needed pattern. Without
    /// patterns, any file counts, since the full list is only known to the
    /// Hub.
    fn covered_by(&self, paths: &[String]) -> bool {
        if self.patterns.is_empty() {
            return paths.iter().any(|path| self.wanted(path));
        }
        self.patterns
            .iter()
            .filter(|pattern| self.weights || !is_weight(pattern))
            .all(|pattern| paths.iter().any(|path| glob_match(pattern, path)))
    }
}

fn is_weight(path: &str) -> bool {
    WEIGHT_EXTENSIONS.iter().any(|ext| path.ends_with(ext))
}

/// Matches `path` against `pattern`, where `*` matches any run of
/// characters except `/`.
fn glob_match(pattern: &str, path: &str) -> bool {
    let (p, s) = (pattern.as_bytes(), path.as_bytes());
    let (mut pi, mut si) = (0, 0);
    // The latest `*` and the input position it is matched up to.
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, si));
            pi += 1;
        } else if pi < p.len() && p[pi] == s[si] {
            pi += 1;
            si += 1;
        } else if let Some((star_pi, star_si)) = star {
            if s[star_si] == b'/' {
                return false;
            }
            star = Some((star_pi, star_si + 1));
            pi = star_pi + 1;
            si = star_si + 1;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

/// The snapshot directory of `spec` in a Hugging Face cache.
fn hf_snapshot_dir(hf_dir: &Path, spec: &ModelSpec) -> PathBuf {
    hf_dir
        .join(format!("models--{}", spec.repo.replace('/', "--")))
        .join("snapshots")
        .join(&spec.revision)
}

/// Paths of the readable files under `dir`, relative to it with `/`
/// separators. Links into the cache's blobs count; dangling links do not.
fn list_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut pending = vec![(dir.to_owned(), String::new())];
    while let Some((path, prefix)) = pending.pop() {
        let Ok(entries) = fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            match fs::metadata(entry.path()) {
                Ok(metadata) if metadata.is_dir() => pending.push((entry.path(), relative)),
                Ok(metadata) if metadata.is_file() => out.push(relative),
                _ => {}
            }
        }
    }
    out.sort();
    out
}

/// File name of a converted model, such as `deepreviewer-14b-01296897-f16.gguf`.
fn gguf_file_name(spec: &ModelSpec, quantization: Quantization) -> String {
    let name = spec
        .repo
        .rsplit('/')
        .next()
        .unwrap_or(&spec.repo)
        .to_lowercase();
    let revision: String = spec.revision.chars().take(8).collect();
    format!("{name}-{revision}-{quantization}.gguf")
}

fn partial(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".partial");
    path.with_file_name(name)
}

/// Runs a conversion program; fails with the end of its error output.
async fn run_tool(program: &Path, args: &[OsString]) -> Result<(), JobError> {
    info!(program = %program.display(), ?args, "running");
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| {
            JobError::new(
                ErrorCode::Unavailable,
                format!("cannot run {}: {error}", program.display()),
            )
        })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<&str> = stderr.lines().collect();
    let tail = lines[lines.len().saturating_sub(20)..].join("\n");
    Err(JobError::internal(format!(
        "{} failed with {}:\n{tail}",
        program.display(),
        output.status
    )))
}

/// Reports download progress as bytes over all files.
struct DownloadProgress {
    sink: ProgressSink,
    stage: String,
    state: Mutex<DownloadState>,
}

#[derive(Default)]
struct DownloadState {
    total: u64,
    files: HashMap<String, u64>,
    /// Bytes of chunked transfers, which report no per-file progress.
    chunked: u64,
}

impl ProgressHandler for DownloadProgress {
    fn on_progress(&self, event: &ProgressEvent) {
        let ProgressEvent::Download(event) = event else {
            return;
        };
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        match event {
            DownloadEvent::Start { total_bytes, .. } => state.total = *total_bytes,
            DownloadEvent::Progress { files } => {
                for file in files {
                    state
                        .files
                        .insert(file.filename.clone(), file.bytes_completed);
                }
            }
            DownloadEvent::AggregateProgress {
                bytes_completed, ..
            } => state.chunked = *bytes_completed,
            _ => return,
        }
        let done = state.files.values().sum::<u64>().max(state.chunked);
        self.sink.stage(&self.stage, done, state.total);
    }
}

fn io_error(error: io::Error) -> JobError {
    JobError::internal(format!("model cache: {error}"))
}

fn hub_error(error: hf_hub::HFError) -> JobError {
    JobError::new(ErrorCode::Unavailable, format!("Hugging Face Hub: {error}"))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn globs_stay_within_a_directory() {
        assert!(glob_match(
            "model-*.safetensors",
            "model-00001-of-00002.safetensors"
        ));
        assert!(glob_match("*.json", "config.json"));
        assert!(!glob_match("*.json", "coreml/config.json"));
        assert!(glob_match("coreml/*", "coreml/model"));
        assert!(!glob_match("config.json", "config.json.bak"));
        assert!(glob_match("a*b*c", "aXbYbc"));
    }

    #[test]
    fn selection_skips_weights_of_converted_models() {
        let patterns = ["config.json".to_owned(), "model-*.safetensors".to_owned()];
        let tokenizer_only = Selection {
            patterns: &patterns,
            weights: false,
        };
        assert!(tokenizer_only.covered_by(&["config.json".into()]));
        assert!(!tokenizer_only.wanted("model-1.safetensors"));
        let all = Selection {
            patterns: &patterns,
            weights: true,
        };
        assert!(!all.covered_by(&["config.json".into()]));
        assert!(all.covered_by(&["config.json".into(), "model-1.safetensors".into()]));
    }

    fn spec(quantization: Option<Quantization>) -> ModelSpec {
        ModelSpec::new(
            "org/Model-1B",
            "0123456789abcdef",
            &["config.json", "tokenizer.json", "model-*.safetensors"],
            quantization,
        )
    }

    /// A Hugging Face cache snapshot with links into blobs, as the Hub
    /// client lays it out.
    fn fake_snapshot(cache: &Path, spec: &ModelSpec) -> PathBuf {
        let snapshot = hf_snapshot_dir(&cache.join("hf"), spec);
        let blobs = snapshot.join("../../blobs");
        fs::create_dir_all(&snapshot).unwrap();
        fs::create_dir_all(&blobs).unwrap();
        for (name, content) in [
            ("config.json", "{}"),
            ("tokenizer.json", "{\"model\": {}}"),
            ("model-00001-of-00001.safetensors", "weights"),
        ] {
            let blob = blobs.join(blake3::hash(content.as_bytes()).to_hex().as_str());
            fs::write(&blob, content).unwrap();
            std::os::unix::fs::symlink(&blob, snapshot.join(name)).unwrap();
        }
        snapshot
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -e\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[tokio::test]
    async fn converts_once_and_verifies_afterwards() {
        let cache = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        let spec = spec(Some(Quantization::Q8_0));
        let snapshot = fake_snapshot(cache.path(), &spec);
        // Arguments: SNAPSHOT --outfile OUT --outtype TYPE, and IN OUT TYPE.
        let provisioner = Provisioner::new(cache.path(), None).with_tools(ConvertTools {
            converter: script(tools.path(), "convert", r#"printf 'f16 of %s' "$1" > "$3""#),
            quantize: script(tools.path(), "quantize", r#"printf '%s' "$3" > "$2""#),
        });
        let (progress, _) = ProgressSink::channel();

        let model = provisioner.ensure(&spec, &progress).await.unwrap();
        let gguf = model.gguf.clone().unwrap();
        assert_eq!(gguf.file_name().unwrap(), "model-1b-01234567-q8_0.gguf");
        assert_eq!(fs::read_to_string(&gguf).unwrap(), "Q8_0");
        assert_eq!(model.dir, snapshot);
        assert!(cache.path().join("CACHEDIR.TAG").exists());

        let manifest = Manifest::load(&provisioner.models_dir()).unwrap();
        let q8 = manifest.gguf(&spec, Quantization::Q8_0).unwrap();
        assert_eq!(q8.kind, "Q8_0");
        assert_eq!(
            q8.quantized_from.as_deref(),
            Some("model-1b-01234567-f16.gguf")
        );
        assert!(manifest.gguf(&spec, Quantization::F16).is_some());
        // Weights of converted models are not recorded.
        let snapshot_entry = manifest.snapshots(&spec).next().unwrap();
        assert_eq!(snapshot_entry.files.len(), 2);

        // A second run finds everything without the tools.
        let offline = Provisioner::new(cache.path(), None).with_tools(ConvertTools {
            converter: "/nonexistent".into(),
            quantize: "/nonexistent".into(),
        });
        assert_eq!(offline.ensure(&spec, &progress).await.unwrap(), model);

        // A damaged file is no longer local.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&gguf, "Q8_1").unwrap();
        assert_eq!(offline.local(&spec).unwrap(), None);
    }

    #[tokio::test]
    async fn uses_gguf_files_listed_by_an_external_manifest() {
        let cache = tempfile::tempdir().unwrap();
        let spec = spec(Some(Quantization::Q8_0));
        let snapshot = fake_snapshot(cache.path(), &spec);
        // Weights are not needed when the GGUF file exists.
        fs::remove_file(snapshot.join("model-00001-of-00001.safetensors")).unwrap();
        let models = cache.path().join("models");
        fs::create_dir_all(&models).unwrap();
        fs::write(models.join("reviewer-q8_0.gguf"), "converted").unwrap();
        let manifest = serde_json::json!({
            "generated": "2026-01-01T00:00:00+00:00",
            "gguf": [{
                "file": "reviewer-q8_0.gguf",
                "size": 9,
                "blake3": blake3::hash(b"converted").to_hex().to_string(),
                "type": "Q8_0",
                "source": {"repo": spec.repo, "revision": spec.revision}
            }],
            "snapshots": []
        });
        fs::write(models.join(manifest::MANIFEST_FILE), manifest.to_string()).unwrap();

        let provisioner = Provisioner::new(cache.path(), None).with_tools(ConvertTools {
            converter: "/nonexistent".into(),
            quantize: "/nonexistent".into(),
        });
        // The tokenizer files are not recorded yet.
        assert_eq!(provisioner.local(&spec).unwrap(), None);
        let (progress, _) = ProgressSink::channel();
        let model = provisioner.ensure(&spec, &progress).await.unwrap();
        assert_eq!(model.gguf, Some(models.join("reviewer-q8_0.gguf")));
        assert_eq!(model.dir, snapshot);

        let validation = Validation {
            passed: true,
            at: jiff::Timestamp::UNIX_EPOCH,
            detail: "parsed".into(),
        };
        provisioner
            .record_validation(&model, validation.clone())
            .await
            .unwrap();
        assert_eq!(provisioner.validation(&model).unwrap(), Some(validation));
        let manifest = Manifest::load(&models).unwrap();
        assert_eq!(manifest.extra.len(), 1, "the generated time is kept");
    }

    #[tokio::test]
    async fn unconverted_models_record_their_weights() {
        let cache = tempfile::tempdir().unwrap();
        let spec = spec(None);
        let snapshot = fake_snapshot(cache.path(), &spec);
        let provisioner = Provisioner::new(cache.path(), None);
        let (progress, _) = ProgressSink::channel();
        let model = provisioner.ensure(&spec, &progress).await.unwrap();
        assert_eq!(
            (model.dir.as_path(), model.gguf),
            (snapshot.as_path(), None)
        );
        let manifest = Manifest::load(&provisioner.models_dir()).unwrap();
        let entry = manifest.snapshots(&spec).next().unwrap();
        assert_eq!(entry.files.len(), 3);
        assert!(
            entry
                .dir
                .starts_with("../hf/models--org--Model-1B/snapshots/")
        );
    }
}
