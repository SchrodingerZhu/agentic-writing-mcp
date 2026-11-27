//! Reading submitted text.

use std::io::Read;
use std::path::Path;

use anyhow::Context;
use awm_core::TextFormat;

/// Reads `path`, or standard input when `path` is `-`.
pub fn read_text(path: &Path) -> anyhow::Result<String> {
    if path == Path::new("-") {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .context("cannot read standard input")?;
        Ok(text)
    } else {
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
    }
}

/// The markup that a file name suggests; [`TextFormat::Auto`] lets the
/// worker decide from the content.
pub fn format_from_path(path: &Path) -> TextFormat {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("md" | "markdown") => TextFormat::Markdown,
        Some("tex" | "latex") => TextFormat::Latex,
        Some("txt" | "text") => TextFormat::Plain,
        _ => TextFormat::Auto,
    }
}

/// Whether a file name suggests a text document that the checks accept.
pub fn is_document(path: &Path) -> bool {
    format_from_path(path) != TextFormat::Auto
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_from_extensions() {
        assert_eq!(
            format_from_path(Path::new("a/paper.TEX")),
            TextFormat::Latex
        );
        assert_eq!(
            format_from_path(Path::new("notes.md")),
            TextFormat::Markdown
        );
        assert_eq!(format_from_path(Path::new("-")), TextFormat::Auto);
        assert!(!is_document(Path::new("figure.png")));
    }
}
