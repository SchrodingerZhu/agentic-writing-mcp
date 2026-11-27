//! Checks the measures against the published scores of a benchmark of
//! paired human-written and AI-written papers, and prints the quantiles of
//! each measure that `src/reference.rs` holds.
//!
//! ```sh
//! cargo run --release -p awm-slop --example benchmark -- papers.jsonl pairs.jsonl
//! ```
//!
//! `papers.jsonl` has one paper per line: `paper_id`, `role` (`human` or
//! `ai`), `body_tex` and `reference`, the published score of each measure
//! (null where it does not apply). `pairs.jsonl` pairs an `ai` paper id with
//! a `human` one. A third argument names a file for the scores of each
//! paper, as tab-separated values.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};

use awm_core::TextFormat;
use awm_core::report::SlopMeasureKind;
use awm_slop::measures::Measured;
use awm_slop::reference;
use rayon::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct Paper {
    paper_id: String,
    role: String,
    body_tex: String,
    reference: HashMap<String, Option<f64>>,
}

#[derive(Deserialize)]
struct Pair {
    ai: String,
    human: String,
}

/// The measures with a published score, and its key.
const PUBLISHED: [(SlopMeasureKind, &str); 4] = [
    (SlopMeasureKind::CrossSectionReferences, "scislop_xsec_ref"),
    (SlopMeasureKind::MacroRedundancy, "scislop_macro_redund"),
    (SlopMeasureKind::CitationIsolation, "scislop_citation"),
    (SlopMeasureKind::EvidenceGap, "scislop_evidence_gap"),
];

struct Scored {
    role: String,
    ours: Vec<Measured>,
    aggregate: Option<f64>,
    published: HashMap<String, Option<f64>>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (papers, pairs, out) = match args.as_slice() {
        [papers, pairs] => (papers, pairs, None),
        [papers, pairs, out] => (papers, pairs, Some(out)),
        _ => {
            eprintln!("usage: benchmark PAPERS.jsonl PAIRS.jsonl [SCORES.tsv]");
            std::process::exit(2);
        }
    };
    let papers: Vec<Paper> = read_lines(papers);
    let pairs: Vec<Pair> = read_lines(pairs);
    let scored: HashMap<String, Scored> = papers
        .into_par_iter()
        .map(|paper| {
            let analysis = awm_slop::analyze(&paper.body_tex, TextFormat::Latex);
            let scored = Scored {
                role: paper.role,
                aggregate: analysis.aggregate(),
                ours: analysis.measures,
                published: paper.reference,
            };
            (paper.paper_id, scored)
        })
        .collect();
    let ours = |kind: SlopMeasureKind| {
        move |s: &Scored| {
            s.ours
                .iter()
                .find(|m| m.kind == kind)
                .and_then(Measured::score)
        }
    };
    if let Some(out) = out {
        write_scores(out, &scored);
    }

    println!(
        "measure                    ours   published  pairs  spearman  mean|diff|  applicability"
    );
    for (kind, key) in PUBLISHED {
        let published = |s: &Scored| s.published.get(key).copied().flatten();
        let (accuracy, n) = pairwise(&scored, &pairs, ours(kind));
        let (reference, _) = pairwise(&scored, &pairs, published);
        let both: Vec<(f64, f64)> = scored
            .values()
            .filter_map(|s| Some((ours(kind)(s)?, published(s)?)))
            .collect();
        let agree = scored
            .values()
            .filter(|s| ours(kind)(s).is_some() == published(s).is_some())
            .count() as f64
            / scored.len() as f64;
        let diff = both.iter().map(|(a, b)| (a - b).abs()).sum::<f64>() / both.len() as f64;
        println!(
            "{:<25} {accuracy:6.3}  {reference:9.3}  {n:5}  {:8.3}  {diff:10.4}  {agree:13.3}",
            format!("{kind:?}"),
            spearman(&both),
        );
    }
    let published_aggregate = |s: &Scored| {
        let get = |k: &str| s.published.get(k).copied().flatten();
        let planes = [
            mean(&[get("scislop_xsec_ref"), get("scislop_macro_redund")]),
            get("scislop_citation"),
            get("scislop_evidence_gap"),
        ];
        mean(&planes)
    };
    let without_ndmd =
        |s: &Scored| awm_slop::aggregate(s.ours.iter().filter(|m| m.kind != SlopMeasureKind::Ndmd));
    let (accuracy, n) = pairwise(&scored, &pairs, without_ndmd);
    let (reference, _) = pairwise(&scored, &pairs, published_aggregate);
    println!(
        "{:<25} {accuracy:6.3}  {reference:9.3}  {n:5}",
        "aggregate of the four"
    );

    let ndmd = ours(SlopMeasureKind::Ndmd);
    let (accuracy, n) = pairwise(&scored, &pairs, ndmd);
    println!("{:<25} {accuracy:6.3}  {:>9}  {n:5}", "nDMD", "-");
    let (accuracy, n) = pairwise(&scored, &pairs, |s| s.aggregate);
    let with_published = |s: &Scored| {
        let share = ndmd(s).map(|v| reference::human_share_below(SlopMeasureKind::Ndmd, v));
        let get = |k: &str| s.published.get(k).copied().flatten();
        mean(&[
            mean(&[get("scislop_xsec_ref"), get("scislop_macro_redund")]),
            get("scislop_citation"),
            get("scislop_evidence_gap"),
            share,
        ])
    };
    let (reference, _) = pairwise(&scored, &pairs, with_published);
    println!(
        "{:<25} {accuracy:6.3}  {reference:9.3}  {n:5}",
        "aggregate with nDMD"
    );
    println!("\nquantiles (10, 25, 50, 75, 90 %) of our scores");
    let kinds = PUBLISHED
        .iter()
        .map(|(k, _)| *k)
        .chain([SlopMeasureKind::Ndmd]);
    for kind in kinds {
        for role in ["human", "ai"] {
            let values: Vec<f64> = scored
                .values()
                .filter(|s| s.role == role)
                .filter_map(ours(kind))
                .collect();
            println!(
                "{:<25} {role:<5} n={:3} {}",
                format!("{kind:?}"),
                values.len(),
                quantiles(values)
            );
        }
    }
    for role in ["human", "ai"] {
        let values: Vec<f64> = scored
            .values()
            .filter(|s| s.role == role)
            .filter_map(|s| s.aggregate)
            .collect();
        println!(
            "{:<25} {role:<5} n={:3} {}",
            "aggregate",
            values.len(),
            quantiles(values)
        );
        let values: Vec<f64> = scored
            .values()
            .filter(|s| s.role == role)
            .filter_map(without_ndmd)
            .collect();
        println!(
            "{:<25} {role:<5} n={:3} {}",
            "aggregate of the four",
            values.len(),
            quantiles(values)
        );
    }
}

fn write_scores(path: &str, scored: &HashMap<String, Scored>) {
    use std::io::Write;
    let mut file = std::io::BufWriter::new(File::create(path).expect("a writable file"));
    let cell = |v: Option<f64>| v.map_or("".to_owned(), |v| format!("{v:.4}"));
    write!(file, "paper_id\trole\taggregate").unwrap();
    for (kind, key) in PUBLISHED {
        write!(file, "\t{kind:?}\t{key}").unwrap();
    }
    writeln!(file, "\tNdmd").unwrap();
    for (id, s) in scored {
        write!(file, "{id}\t{}\t{}", s.role, cell(s.aggregate)).unwrap();
        for (kind, key) in PUBLISHED {
            let ours = s
                .ours
                .iter()
                .find(|m| m.kind == kind)
                .and_then(Measured::score);
            let published = s.published.get(key).copied().flatten();
            write!(file, "\t{}\t{}", cell(ours), cell(published)).unwrap();
        }
        let ndmd = s
            .ours
            .iter()
            .find(|m| m.kind == SlopMeasureKind::Ndmd)
            .and_then(Measured::score);
        writeln!(file, "\t{}", cell(ndmd)).unwrap();
    }
}

fn read_lines<T: for<'de> Deserialize<'de>>(path: &str) -> Vec<T> {
    let file = File::open(path).unwrap_or_else(|e| panic!("cannot open {path}: {e}"));
    BufReader::new(file)
        .lines()
        .map(|line| serde_json::from_str(&line.expect("readable line")).expect("a JSON object"))
        .collect()
}

/// The share of pairs, among those where both papers have a score, in which
/// the AI paper scores higher; ties count half.
fn pairwise(
    scored: &HashMap<String, Scored>,
    pairs: &[Pair],
    score: impl Fn(&Scored) -> Option<f64>,
) -> (f64, usize) {
    let mut wins = 0.0;
    let mut n = 0;
    for pair in pairs {
        let (Some(ai), Some(human)) = (
            scored.get(&pair.ai).and_then(&score),
            scored.get(&pair.human).and_then(&score),
        ) else {
            continue;
        };
        n += 1;
        wins += if ai > human {
            1.0
        } else if ai == human {
            0.5
        } else {
            0.0
        };
    }
    (wins / n as f64, n)
}

fn mean(values: &[Option<f64>]) -> Option<f64> {
    let present: Vec<f64> = values.iter().flatten().copied().collect();
    (!present.is_empty()).then(|| present.iter().sum::<f64>() / present.len() as f64)
}

fn ranks(values: &[f64]) -> Vec<f64> {
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|&a, &b| values[a].total_cmp(&values[b]));
    let mut ranks = vec![0.0; values.len()];
    let mut i = 0;
    while i < order.len() {
        let mut j = i;
        while j + 1 < order.len() && values[order[j + 1]] == values[order[i]] {
            j += 1;
        }
        let rank = (i + j) as f64 / 2.0;
        for &k in &order[i..=j] {
            ranks[k] = rank;
        }
        i = j + 1;
    }
    ranks
}

fn spearman(pairs: &[(f64, f64)]) -> f64 {
    let a = ranks(&pairs.iter().map(|p| p.0).collect::<Vec<_>>());
    let b = ranks(&pairs.iter().map(|p| p.1).collect::<Vec<_>>());
    let n = a.len() as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let cov: f64 = a.iter().zip(&b).map(|(x, y)| (x - ma) * (y - mb)).sum();
    let va: f64 = a.iter().map(|x| (x - ma).powi(2)).sum();
    let vb: f64 = b.iter().map(|y| (y - mb).powi(2)).sum();
    cov / (va * vb).sqrt()
}

/// Quantiles with linear interpolation between order statistics.
fn quantiles(mut values: Vec<f64>) -> String {
    values.sort_by(f64::total_cmp);
    [0.10, 0.25, 0.50, 0.75, 0.90]
        .iter()
        .map(|q| {
            let at = q * (values.len() - 1) as f64;
            let (lo, hi) = (at.floor() as usize, at.ceil() as usize);
            let value = values[lo] + (values[hi] - values[lo]) * (at - lo as f64);
            format!("{value:.4}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}
