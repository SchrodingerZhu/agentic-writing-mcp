//! Where the papers of the reference benchmark score.
//!
//! The quantiles come from scoring, with this crate, the 773 papers of
//! SciSlopBench (Oh et al., 2026): 383 human-written papers and 390 papers
//! by AI research agents. `examples/benchmark.rs` prints them. The
//! benchmark gives each paper up to its appendix, so the evidence gap of
//! papers whose only examples are in the appendix is 1 here; with the
//! appendix, fewer human-written papers would score 1.

use awm_core::report::{Quantiles, SlopMeasureKind, SlopReference};

const fn quantiles(p: [f64; 5]) -> Quantiles {
    Quantiles {
        p10: p[0],
        p25: p[1],
        p50: p[2],
        p75: p[3],
        p90: p[4],
    }
}

/// The aggregate score.
pub const AGGREGATE: SlopReference = SlopReference {
    human: quantiles([0.2649, 0.3602, 0.4923, 0.5829, 0.6498]),
    ai: quantiles([0.5554, 0.6569, 0.7504, 0.8082, 0.8346]),
};

/// The scores of a measure.
pub fn measure(kind: SlopMeasureKind) -> SlopReference {
    let (human, ai) = match kind {
        SlopMeasureKind::CrossSectionReferences => (
            [0.6079, 0.7200, 0.8148, 0.8929, 0.9404],
            [0.8824, 0.9333, 1.0000, 1.0000, 1.0000],
        ),
        SlopMeasureKind::MacroRedundancy => (
            [0.0000, 0.0000, 0.0000, 0.0059, 0.0116],
            [0.0000, 0.0000, 0.0141, 0.0392, 0.0682],
        ),
        SlopMeasureKind::CitationIsolation => (
            [0.2000, 0.2857, 0.4082, 0.5351, 0.6250],
            [0.2857, 0.5000, 0.6667, 0.8462, 0.9333],
        ),
        SlopMeasureKind::EvidenceGap => (
            [0.0000, 0.0000, 1.0000, 1.0000, 1.0000],
            [1.0000, 1.0000, 1.0000, 1.0000, 1.0000],
        ),
        SlopMeasureKind::Ndmd => (
            [7.6278, 7.9582, 8.2524, 8.5999, 8.8904],
            [8.6028, 8.9442, 9.1932, 9.4911, 9.8572],
        ),
    };
    SlopReference {
        human: quantiles(human),
        ai: quantiles(ai),
    }
}

/// The share of the benchmark's human-written papers that score below
/// `value`, taking their scores as normally distributed with the median and
/// the interquartile range of the reference. For a normal distribution
/// Φ(z) ≈ σ(1.702 z), and the interquartile range is 1.349 standard
/// deviations.
pub fn human_share_below(kind: SlopMeasureKind, value: f64) -> f64 {
    let human = measure(kind).human;
    let z = 1.349 * (value - human.p50) / (human.p75 - human.p25);
    1.0 / (1.0 + (-1.702 * z).exp())
}
