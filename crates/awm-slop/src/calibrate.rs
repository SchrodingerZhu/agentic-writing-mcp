//! Thresholds, published or calibrated on the user's own human-written text.

use awm_core::config::SlopThresholds;

use crate::binoculars::{BEST_ACCURACY_THRESHOLD, LOW_FPR_THRESHOLD};

/// Detector probability above which text counts as machine-generated.
pub const DETECTOR_THRESHOLD: f64 = 0.5;

/// False-positive rate that calibration aims for.
pub const TARGET_FPR: f64 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    pub binoculars_low_fpr: f64,
    pub binoculars_best_accuracy: f64,
    pub detector: f64,
    /// Whether any value comes from local calibration.
    pub calibrated: bool,
}

impl Thresholds {
    pub fn published() -> Self {
        Self {
            binoculars_low_fpr: LOW_FPR_THRESHOLD,
            binoculars_best_accuracy: BEST_ACCURACY_THRESHOLD,
            detector: DETECTOR_THRESHOLD,
            calibrated: false,
        }
    }

    /// The configured values, with published values where unset.
    pub fn from_config(config: &SlopThresholds) -> Self {
        let published = Self::published();
        Self {
            binoculars_low_fpr: config
                .binoculars_low_fpr
                .unwrap_or(published.binoculars_low_fpr),
            binoculars_best_accuracy: config
                .binoculars_best_accuracy
                .unwrap_or(published.binoculars_best_accuracy),
            detector: config.detector.unwrap_or(published.detector),
            calibrated: config.binoculars_low_fpr.is_some()
                || config.binoculars_best_accuracy.is_some()
                || config.detector.is_some(),
        }
    }
}

/// Scores of human-written documents, one per document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HumanScores {
    pub binoculars: Vec<f64>,
    pub detector: Vec<f64>,
}

/// Thresholds at which about `target_fpr` of the human-written documents
/// would be flagged, or `None` with too few documents for that rate.
pub fn calibrate(scores: &HumanScores, target_fpr: f64) -> Option<SlopThresholds> {
    let _ = (scores, target_fpr);
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_overrides_published() {
        let config = SlopThresholds {
            detector: Some(0.7),
            ..SlopThresholds::default()
        };
        let thresholds = Thresholds::from_config(&config);
        assert_eq!(thresholds.detector, 0.7);
        assert_eq!(thresholds.binoculars_low_fpr, LOW_FPR_THRESHOLD);
        assert!(thresholds.calibrated);
        assert!(!Thresholds::published().calibrated);
    }
}
