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

/// Thresholds at which at most `target_fpr` of the human-written documents
/// would be flagged. A signal needs at least 1 / `target_fpr` documents to be
/// calibrated; `None` when neither signal has enough.
///
/// Binoculars flags scores below its threshold, and the detector flags
/// probabilities at or above its threshold. The best-accuracy Binoculars
/// threshold needs machine-generated text too, so it is left unset.
pub fn calibrate(scores: &HumanScores, target_fpr: f64) -> Option<SlopThresholds> {
    if !(target_fpr > 0.0 && target_fpr < 1.0) {
        return None;
    }
    let thresholds = SlopThresholds {
        binoculars_low_fpr: lower_threshold(&scores.binoculars, target_fpr),
        binoculars_best_accuracy: None,
        detector: upper_threshold(&scores.detector, target_fpr),
    };
    (thresholds.binoculars_low_fpr.is_some() || thresholds.detector.is_some()).then_some(thresholds)
}

/// Renders thresholds as the `[gpu.slop_thresholds]` table of a worker
/// configuration.
pub fn to_toml(thresholds: &SlopThresholds) -> String {
    let mut out = String::from("[gpu.slop_thresholds]\n");
    for (key, value) in [
        ("binoculars_low_fpr", thresholds.binoculars_low_fpr),
        (
            "binoculars_best_accuracy",
            thresholds.binoculars_best_accuracy,
        ),
        ("detector", thresholds.detector),
    ] {
        if let Some(value) = value.filter(|v| v.is_finite()) {
            // Debug formatting keeps a decimal point or exponent, so TOML
            // reads the value back as a float.
            out.push_str(&format!("{key} = {value:?}\n"));
        }
    }
    out
}

/// The scores sorted ascending, or `None` with fewer than 1 / `fpr` of them.
fn sorted_sample(scores: &[f64], fpr: f64) -> Option<Vec<f64>> {
    let mut sorted: Vec<f64> = scores.iter().copied().filter(|v| v.is_finite()).collect();
    if (sorted.len() as f64) < (1.0 / fpr).ceil() {
        return None;
    }
    sorted.sort_by(f64::total_cmp);
    Some(sorted)
}

/// The threshold t such that flagging `score < t` flags at most
/// k = ⌊fpr·n⌋ documents: the (k+1)-th smallest score.
fn lower_threshold(scores: &[f64], fpr: f64) -> Option<f64> {
    let sorted = sorted_sample(scores, fpr)?;
    let k = (fpr * sorted.len() as f64).floor() as usize;
    Some(sorted[k])
}

/// The threshold t such that flagging `score >= t` flags at most
/// k = ⌊fpr·n⌋ documents: just above the (k+1)-th largest score.
fn upper_threshold(scores: &[f64], fpr: f64) -> Option<f64> {
    let sorted = sorted_sample(scores, fpr)?;
    let k = (fpr * sorted.len() as f64).floor() as usize;
    Some(sorted[sorted.len() - 1 - k].next_up())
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

    #[test]
    fn thresholds_flag_at_most_the_target_rate() {
        let scores = HumanScores {
            binoculars: (0..200).map(|i| 0.7 + f64::from(i) * 0.001).collect(),
            detector: (0..200).map(|i| f64::from(i) / 200.0).collect(),
        };
        let thresholds = calibrate(&scores, TARGET_FPR).unwrap();
        let low = thresholds.binoculars_low_fpr.unwrap();
        let detector = thresholds.detector.unwrap();
        assert_eq!(scores.binoculars.iter().filter(|&&b| b < low).count(), 2);
        assert_eq!(
            scores.detector.iter().filter(|&&p| p >= detector).count(),
            2
        );
        assert_eq!(thresholds.binoculars_best_accuracy, None);
    }

    #[test]
    fn too_few_documents() {
        let scores = HumanScores {
            binoculars: vec![0.9; 99],
            detector: vec![0.1; 100],
        };
        let thresholds = calibrate(&scores, TARGET_FPR).unwrap();
        assert_eq!(thresholds.binoculars_low_fpr, None);
        assert!(thresholds.detector.is_some());
        assert_eq!(calibrate(&HumanScores::default(), TARGET_FPR), None);
    }

    #[test]
    fn renders_toml_table() {
        let thresholds = SlopThresholds {
            binoculars_low_fpr: Some(0.85),
            binoculars_best_accuracy: None,
            detector: Some(1.0),
        };
        assert_eq!(
            to_toml(&thresholds),
            "[gpu.slop_thresholds]\nbinoculars_low_fpr = 0.85\ndetector = 1.0\n"
        );
    }
}
