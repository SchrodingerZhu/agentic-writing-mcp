//! Splitting a paper into sections.

use awm_core::report::{RemovedSection, SectionKind};
use awm_core::{ReviewSpec, TextFormat};

use crate::{Result, ReviewError};

/// One section of the paper source, with its heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Stable id for `exclude_sections` and `replace_sections`, derived from
    /// the heading and its position.
    pub id: String,
    pub title: String,
    pub kind: SectionKind,
    pub text: String,
}

/// Splits `paper` at its section headings. Text before the first heading is
/// a section of its own.
pub fn split(paper: &str, format: TextFormat) -> Result<Vec<Section>> {
    let _ = (paper, format);
    Err(ReviewError::Unimplemented("section splitting"))
}

/// The sections to send, and those left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub sections: Vec<Section>,
    pub removed: Vec<RemovedSection>,
}

/// Applies the spec's exclusions and replacements, and strips references
/// unless the spec keeps them. Never cuts within a section. Fails on section
/// ids that the paper does not have.
pub fn prepare(sections: Vec<Section>, spec: &ReviewSpec) -> Result<Prepared> {
    let _ = (sections, spec);
    Err(ReviewError::Unimplemented("section edits"))
}
