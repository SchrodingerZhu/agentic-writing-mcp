//! Compares Binoculars terms with values recorded with the reference
//! implementation (see `data/binoculars_golden.json`).
//!
//! Needs F16 GGUF conversions of `tiiuae/falcon-7b` and
//! `tiiuae/falcon-7b-instruct` in `AWM_BINOCULARS_OBSERVER` and
//! `AWM_BINOCULARS_PERFORMER`, and a build with `--features awm-llama/link`.
//! Skipped when the variables are unset.

use std::path::PathBuf;

use awm_llama::ModelParams;
use awm_slop::binoculars::Binoculars;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
struct Golden {
    texts: Vec<GoldenText>,
}

#[derive(Deserialize)]
struct GoldenText {
    id: String,
    text: String,
    token_ids: Vec<i32>,
    float32: Scores,
    nll: Vec<f32>,
    xent: Vec<f32>,
}

#[derive(Deserialize)]
struct Scores {
    score: f64,
    ppl: f64,
    x_ppl: f64,
}

fn relative_error(actual: f64, expected: f64) -> f64 {
    ((actual - expected) / expected).abs()
}

/// Mean and maximum absolute difference.
fn differences(actual: &[f32], expected: &[f32]) -> (f32, f32) {
    let diffs: Vec<f32> = actual
        .iter()
        .zip(expected)
        .map(|(a, e)| (a - e).abs())
        .collect();
    let max = diffs.iter().copied().fold(0.0, f32::max);
    (diffs.iter().sum::<f32>() / diffs.len() as f32, max)
}

#[test]
fn matches_reference_values() {
    let (Some(observer), Some(performer)) = (
        std::env::var_os("AWM_BINOCULARS_OBSERVER"),
        std::env::var_os("AWM_BINOCULARS_PERFORMER"),
    ) else {
        eprintln!("skipped: AWM_BINOCULARS_OBSERVER and AWM_BINOCULARS_PERFORMER are unset");
        return;
    };
    let golden: Golden = serde_json::from_str(include_str!("data/binoculars_golden.json"))
        .expect("the fixture is valid JSON");
    let binoculars = Binoculars::load(
        &PathBuf::from(observer),
        &PathBuf::from(performer),
        &ModelParams::default(),
    )
    .expect("the models load");

    for text in &golden.texts {
        let ids = binoculars.observer().tokenize(&text.text, true).unwrap();
        assert_eq!(ids, text.token_ids, "{}: tokens", text.id);

        let terms = binoculars
            .token_terms(&text.text, &CancellationToken::new())
            .expect("scoring succeeds");
        let (ppl, x_ppl) = (terms.ppl().unwrap(), terms.x_ppl().unwrap());
        let score = terms.document_score().unwrap();
        let (nll_mean, nll_max) = differences(&terms.nll, &text.nll);
        let (xent_mean, xent_max) = differences(&terms.xent, &text.xent);
        eprintln!(
            "{}: score {score:.6} (reference {:.6}), ppl {ppl:.6} ({:.6}), \
             x_ppl {x_ppl:.6} ({:.6}), |Δnll| mean {nll_mean:.4} max {nll_max:.4}, \
             |Δxent| mean {xent_mean:.4} max {xent_max:.4}",
            text.id, text.float32.score, text.float32.ppl, text.float32.x_ppl,
        );
        // F16 weights against the reference with float32 weights.
        assert!(
            relative_error(ppl, text.float32.ppl) < 2e-3,
            "{}: ppl",
            text.id
        );
        assert!(
            relative_error(x_ppl, text.float32.x_ppl) < 1e-2,
            "{}: x_ppl",
            text.id
        );
        assert!(
            relative_error(score, text.float32.score) < 1e-2,
            "{}: score",
            text.id
        );
        assert!(nll_mean < 0.01 && nll_max < 0.2, "{}: nll", text.id);
        assert!(xent_mean < 0.03 && xent_max < 0.2, "{}: xent", text.id);
    }
}
