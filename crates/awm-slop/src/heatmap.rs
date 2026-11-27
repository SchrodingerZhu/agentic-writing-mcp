//! Combining the signals into sentence scores, ranked spans and the token
//! heat map.

use awm_core::SlopSpec;
use awm_core::report::{MarkerHit, SlopReport};

use crate::binoculars::TokenTerms;
use crate::calibrate::Thresholds;
use crate::detector::DetectorOutput;
use crate::{Result, SlopError};

/// Tokens over which the heat values are smoothed.
pub const SMOOTHING_WINDOW: usize = 24;

/// The heat of each token, mᵢ = τ·xentᵢ − nllᵢ, smoothed over
/// [`SMOOTHING_WINDOW`] tokens, where τ is the Binoculars threshold. Higher
/// values are more suspicious.
pub fn heat(terms: &TokenTerms, tau: f64) -> Vec<f32> {
    let _ = (terms, tau);
    Vec::new()
}

/// Builds the report on `spec.text` from the three signals.
pub fn build_report(
    spec: &SlopSpec,
    binoculars: &TokenTerms,
    detector: &DetectorOutput,
    markers: Vec<MarkerHit>,
    thresholds: &Thresholds,
) -> Result<SlopReport> {
    let _ = (spec, binoculars, detector, markers, thresholds);
    Err(SlopError::Unimplemented("the slop report"))
}
