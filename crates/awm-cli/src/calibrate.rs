//! `awm calibrate slop DIR`: thresholds from the user's own human-written
//! documents, scored through the cluster.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use awm_client::Client;
use awm_core::config::SlopThresholds;
use awm_core::{JobResult, JobSpec, JobState, SlopSpec};
use awm_slop::calibrate::{HumanScores, calibrate};
use futures::{StreamExt, TryStreamExt};

use crate::commands::connect;
use crate::{CalibrateCommand, input};

/// Submitted jobs waited for at once.
const CONCURRENT_WAITS: usize = 16;

pub async fn run(socket: Option<&Path>, command: CalibrateCommand) -> anyhow::Result<()> {
    let CalibrateCommand::Slop { dir, fpr, output } = command;
    if !(fpr > 0.0 && fpr < 1.0) {
        bail!("--fpr must be between 0 and 1");
    }
    let documents = documents_under(&dir)?;
    if documents.is_empty() {
        bail!("no documents (.txt, .md, .tex) under {}", dir.display());
    }
    let client = connect(socket).await?;
    let scores = score(&client, &documents).await?;
    let scored = scores.binoculars.len();
    let thresholds = calibrate(&scores, fpr).with_context(|| {
        format!(
            "{scored} documents were scored; a false-positive rate of {fpr} needs at least {}",
            (1.0 / fpr).ceil()
        )
    })?;

    let table = thresholds_toml(&thresholds, scored, fpr);
    match output {
        Some(path) => {
            std::fs::write(&path, &table)
                .with_context(|| format!("cannot write {}", path.display()))?;
            eprintln!(
                "Wrote the thresholds to {}; merge them into the GPU worker configuration.",
                path.display()
            );
        }
        None => print!("{table}"),
    }
    Ok(())
}

/// Scores every document as a slop job and collects the document scores.
/// Documents whose job fails are reported and left out.
async fn score(client: &Client, documents: &[PathBuf]) -> anyhow::Result<HumanScores> {
    let mut jobs = Vec::with_capacity(documents.len());
    for path in documents {
        let spec = JobSpec::Slop(SlopSpec {
            text: input::read_text(path)?,
            format: input::format_from_path(path),
            token_level: false,
        });
        let job = client
            .submit(&spec, None)
            .await
            .with_context(|| format!("cannot submit {}", path.display()))?;
        jobs.push((path, job.id));
    }
    eprintln!(
        "Submitted {} documents; waiting for their scores.",
        jobs.len()
    );

    let mut finished = futures::stream::iter(jobs)
        .map(|(path, id)| async move {
            let job = crate::wait::wait_for_job(client, id, |_| {}).await?;
            anyhow::Ok((path, job))
        })
        .buffer_unordered(CONCURRENT_WAITS);

    let mut scores = HumanScores::default();
    let mut done = 0;
    let total = documents.len();
    while let Some((path, job)) = finished.try_next().await? {
        done += 1;
        match (&job.state, &job.result) {
            (JobState::Completed { .. }, Some(JobResult::Slop(report))) => {
                scores.binoculars.push(report.signals.binoculars.score);
                scores.detector.push(report.signals.detector.probability);
                eprintln!(
                    "[{done}/{total}] {}: Binoculars {:.4}, detector {:.3}",
                    path.display(),
                    report.signals.binoculars.score,
                    report.signals.detector.probability
                );
            }
            (state, _) => eprintln!(
                "[{done}/{total}] {}: left out, {}",
                path.display(),
                crate::render::state_summary(state)
            ),
        }
    }
    Ok(scores)
}

/// The thresholds as the `[gpu.slop_thresholds]` table of a GPU worker
/// configuration, with a comment on where they come from.
fn thresholds_toml(thresholds: &SlopThresholds, documents: usize, fpr: f64) -> String {
    let mut out = format!(
        "# Calibrated on {documents} human-written documents for a false-positive rate of {fpr}.\n\
         [gpu.slop_thresholds]\n"
    );
    for (key, value) in [
        ("binoculars_low_fpr", thresholds.binoculars_low_fpr),
        (
            "binoculars_best_accuracy",
            thresholds.binoculars_best_accuracy,
        ),
        ("detector", thresholds.detector),
    ] {
        if let Some(value) = value.filter(|v| v.is_finite()) {
            // Debug formatting keeps a decimal point, so TOML reads a float.
            let _ = writeln!(out, "{key} = {value:?}");
        }
    }
    out
}

/// The documents under `dir`, in path order, skipping hidden entries and
/// files that are not text documents.
fn documents_under(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(dir) = pending.pop() {
        let entries =
            std::fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))?;
        for entry in entries {
            let entry = entry.with_context(|| format!("cannot read {}", dir.display()))?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else if input::is_document(&path) && path.is_file() {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_table_has_set_values_only() {
        let thresholds = SlopThresholds {
            binoculars_low_fpr: Some(0.9),
            binoculars_best_accuracy: None,
            detector: Some(1.0),
        };
        assert_eq!(
            thresholds_toml(&thresholds, 120, 0.01),
            "# Calibrated on 120 human-written documents for a false-positive rate of 0.01.\n\
             [gpu.slop_thresholds]\nbinoculars_low_fpr = 0.9\ndetector = 1.0\n"
        );
    }
}
