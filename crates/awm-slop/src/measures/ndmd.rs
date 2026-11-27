//! Normalized data movement distance (nDMD) of the words of the body.
//!
//! The reuse distance of a word is the number of distinct words from its
//! previous occurrence up to and including the word itself. With D the reuse
//! distances of the repeated words and A the distinct words,
//!
//! ```text
//! nDMD = (Σ_{d∈D} √d + Σ_{i=1}^{|A|} √i) / (|D| + |A|),
//! ```
//!
//! where the second sum gives the first occurrences the distances they
//! would have if the distinct words came before the text, in reverse order
//! of their first occurrence. The value grows with length, so the measure
//! is the mean over windows of a fixed number of words.
//!
//! The authors found human text to score higher than text of older models.
//! On the papers of the reference benchmark it is the other way round: the
//! AI-written paper scores higher in about nine of ten pairs. With its
//! direction unsettled, the measure is shown for information and is not
//! part of the score.

use std::collections::HashMap;

use awm_core::report::SlopMeasureKind;
use rayon::prelude::*;

use super::{Counts, Measured};

const KIND: SlopMeasureKind = SlopMeasureKind::Ndmd;
/// Words per window.
pub const WINDOW: usize = 500;

/// The mean nDMD over the consecutive windows of `words`.
pub fn measure(words: &[&str]) -> Measured {
    if words.len() < WINDOW {
        return Measured::not_applicable(KIND, format!("the body has fewer than {WINDOW} words"));
    }
    let windows: Vec<f64> = words.par_chunks_exact(WINDOW).map(ndmd).collect();
    Measured {
        kind: KIND,
        result: Ok(Counts {
            units: windows.len(),
            flagged: 0,
            weak: false,
            score: windows.iter().sum::<f64>() / windows.len() as f64,
        }),
        findings: Vec::new(),
    }
}

/// The nDMD of one sequence of words.
pub fn ndmd(words: &[&str]) -> f64 {
    if words.is_empty() {
        return 0.0;
    }
    // A Fenwick tree over positions marks the latest occurrence of each
    // word; the distinct words since position p are the marks after p.
    let mut tree = vec![0i32; words.len() + 1];
    let add = |tree: &mut Vec<i32>, pos: usize, delta: i32| {
        let mut i = pos + 1;
        while i < tree.len() {
            tree[i] += delta;
            i += i.isolate_lowest_one();
        }
    };
    let prefix = |tree: &Vec<i32>, pos: usize| {
        let mut i = pos + 1;
        let mut sum = 0;
        while i > 0 {
            sum += tree[i];
            i -= i.isolate_lowest_one();
        }
        sum
    };
    let mut last: HashMap<&str, usize> = HashMap::new();
    let mut total = 0.0;
    let mut marked = 0;
    for (pos, &word) in words.iter().enumerate() {
        if let Some(previous) = last.insert(word, pos) {
            let since = marked - prefix(&tree, previous);
            total += f64::from(since + 1).sqrt();
            add(&mut tree, previous, -1);
            marked -= 1;
        }
        add(&mut tree, pos, 1);
        marked += 1;
    }
    total += (1..=last.len()).map(|i| (i as f64).sqrt()).sum::<f64>();
    total / words.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_distances() {
        // "a b a": the second a has distance 2 ({b, a}); A = {a, b}.
        let expected = (2f64.sqrt() + 1.0 + 2f64.sqrt()) / 3.0;
        assert!((ndmd(&["a", "b", "a"]) - expected).abs() < 1e-12);
        // "a a": distance 1.
        assert!((ndmd(&["a", "a"]) - 1.0).abs() < 1e-12);
    }
}
