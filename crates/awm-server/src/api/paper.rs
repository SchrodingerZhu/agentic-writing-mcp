//! Preparing papers for review: LaTeX sources are converted to Markdown with
//! pandoc before planning or reviewing them, so workers need no LaTeX tools
//! and section ids agree between a context plan and the review that follows.

use std::process::Stdio;
use std::time::Duration;

use awm_core::{ErrorCode, JobError, ReviewSpec, TextFormat};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Longest time a conversion may take.
const PANDOC_TIMEOUT: Duration = Duration::from_secs(120);

/// Pandoc's Markdown without the extensions that add attribute syntax or
/// citation keys, which a reader of the converted paper does not need.
const MARKDOWN: &str = "markdown-header_attributes-link_attributes-raw_attribute-raw_html\
                        -citations-fenced_divs-bracketed_spans-native_divs-native_spans";

/// Converts a LaTeX paper, or one in [`TextFormat::Auto`] that looks like
/// LaTeX, to Markdown in place.
pub async fn prepare_review(spec: &mut ReviewSpec) -> Result<(), JobError> {
    let latex = match spec.format {
        TextFormat::Latex => true,
        TextFormat::Auto => looks_like_latex(&spec.paper),
        TextFormat::Plain | TextFormat::Markdown => false,
    };
    if latex {
        spec.paper = latex_to_markdown(&spec.paper).await?;
        spec.format = TextFormat::Markdown;
    }
    Ok(())
}

/// Whether `text` has the structure of a LaTeX document.
pub fn looks_like_latex(text: &str) -> bool {
    text.contains("\\documentclass")
        || text.contains("\\begin{document}")
        || text.lines().any(|line| {
            let line = line.trim_start();
            line.starts_with("\\section{") || line.starts_with("\\section*{")
        })
}

/// Runs pandoc on `latex`. The title and abstract end up in a metadata block
/// at the top. Pandoc runs sandboxed, so `\input` and `\include` cannot read
/// files of the server.
pub async fn latex_to_markdown(latex: &str) -> Result<String, JobError> {
    let mut child = Command::new("pandoc")
        .args(["--sandbox", "--standalone", "--from=latex", "--wrap=none"])
        .arg(format!("--to={MARKDOWN}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => JobError::new(
                ErrorCode::Unavailable,
                "pandoc, which converts LaTeX papers, is not installed on the server",
            ),
            _ => JobError::internal(format!("cannot run pandoc: {err}")),
        })?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| JobError::internal("pandoc has no standard input"))?;
    let input = latex.as_bytes().to_vec();
    // Write concurrently with reading the output, so a large paper cannot
    // fill both pipes and stall.
    let writer = async move {
        stdin.write_all(&input).await?;
        stdin.shutdown().await
    };
    let run = async {
        let (written, output) = tokio::join!(writer, child.wait_with_output());
        written.and(output)
    };
    let output = tokio::time::timeout(PANDOC_TIMEOUT, run)
        .await
        .map_err(|_| {
            JobError::new(
                ErrorCode::Timeout,
                format!(
                    "converting the paper took longer than {} s",
                    PANDOC_TIMEOUT.as_secs()
                ),
            )
        })?
        .map_err(|err| JobError::internal(format!("pandoc failed: {err}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(JobError::invalid_input(format!(
            "pandoc cannot convert the paper: {}",
            stderr.trim()
        )));
    }
    String::from_utf8(output.stdout).map_err(|_| JobError::internal("pandoc wrote invalid UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_latex() {
        assert!(looks_like_latex("\\documentclass{article}\n"));
        assert!(looks_like_latex("Intro\n  \\section*{Method}\n"));
        assert!(!looks_like_latex("# Method\n\nWe use \\(x\\)."));
    }

    #[tokio::test]
    async fn converts_sections_without_reading_files() {
        if std::process::Command::new("pandoc")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipped: pandoc is not installed");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.tex");
        std::fs::write(&secret, "Secret marker.").unwrap();
        let latex = format!(
            "\\documentclass{{article}}\n\\begin{{document}}\n\
             \\section{{Introduction}}\\label{{sec:intro}}\nWe prove $a^2$.\n\
             \\input{{{}}}\n\\end{{document}}\n",
            secret.display()
        );
        let markdown = latex_to_markdown(&latex).await.unwrap();
        assert!(markdown.contains("# Introduction\n"), "{markdown}");
        assert!(markdown.contains("$a^2$"), "{markdown}");
        assert!(!markdown.contains("Secret marker"), "{markdown}");
    }
}
