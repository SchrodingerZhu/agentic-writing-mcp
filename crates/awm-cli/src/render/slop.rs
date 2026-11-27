//! Slop reports: document scores against their thresholds, a heat map with
//! sentence backgrounds, and the most suspicious spans with reasons.

use std::fmt::Write;

use awm_core::SlopReport;
use awm_core::report::{BinocularsSignal, DetectorSignal, SlopSentence};
use crossterm::style::{Color, Stylize};

use super::{Table, bold, excerpt};

/// Upper bounds of the heat levels, from cool to hot, on the sentence rank
/// score (0 to 1).
const HEAT_LEVELS: [f64; 4] = [0.4, 0.55, 0.7, 0.85];

pub fn slop_report(report: &SlopReport, source: Option<&str>, color: bool) -> String {
    let signals = &report.signals;
    let mut out = format!("{}\n", bold("Slop score", color));
    let mut table = Table::new(["SIGNAL", "SCORE", "READING"]);
    table.row([
        "Binoculars".to_owned(),
        format!("{:.3}", signals.binoculars.score),
        binoculars_reading(&signals.binoculars),
    ]);
    table.row([
        "Detector".to_owned(),
        format!("{:.2}", signals.detector.probability),
        detector_reading(&signals.detector),
    ]);
    table.row([
        "Phrase markers".to_owned(),
        signals.markers.count.to_string(),
        format!("{:.1} per 1000 words", signals.markers.per_thousand_words),
    ]);
    out.push_str(&super::indent(&table.render(), 2));
    out.push('\n');

    if color {
        let _ = write!(
            out,
            "\n{}  {}\n\n{}\n",
            bold("Heat map", true),
            legend(),
            heat_map(&report.sentences, source)
        );
    } else if !report.sentences.is_empty() {
        let _ = write!(
            out,
            "\n{}\n{}",
            bold("Sentences", false),
            sentence_table(&report.sentences)
        );
    }

    if !report.top_spans.is_empty() {
        let _ = writeln!(out, "\n{}", bold("Most suspicious spans", color));
        for (rank, span) in report.top_spans.iter().enumerate() {
            let _ = writeln!(
                out,
                "{:>3}. {:.2}  {}:{}  \"{}\"",
                rank + 1,
                span.score,
                span.span.line,
                span.span.col,
                excerpt(&span.text, 100),
            );
            for reason in &span.reasons {
                let _ = writeln!(out, "       - {reason}");
            }
        }
    }
    out
}

fn binoculars_reading(signal: &BinocularsSignal) -> String {
    let thresholds = &signal.thresholds;
    let origin = if thresholds.calibrated {
        "calibrated"
    } else {
        "published"
    };
    let verdict = if signal.score < thresholds.low_fpr {
        "likely machine-generated"
    } else if signal.score < thresholds.best_accuracy {
        "possibly machine-generated"
    } else {
        "likely human-written"
    };
    format!(
        "{verdict} (thresholds {:.4} and {:.4}, {origin}; lower is more suspicious)",
        thresholds.low_fpr, thresholds.best_accuracy
    )
}

fn detector_reading(signal: &DetectorSignal) -> String {
    let verdict = if signal.probability >= signal.threshold {
        "likely machine-generated"
    } else {
        "likely human-written"
    };
    format!("{verdict} (threshold {:.2})", signal.threshold)
}

/// Heat level of a rank score: 0 is cool, `HEAT_LEVELS.len()` is hottest.
fn heat_level(score: f64) -> usize {
    HEAT_LEVELS
        .iter()
        .position(|&bound| score < bound)
        .unwrap_or(HEAT_LEVELS.len())
}

/// Background of a heat level; `None` for the coolest.
fn heat_color(level: usize) -> Option<Color> {
    match level {
        0 => None,
        1 => Some(Color::Rgb {
            r: 70,
            g: 70,
            b: 25,
        }),
        2 => Some(Color::Rgb {
            r: 115,
            g: 90,
            b: 15,
        }),
        3 => Some(Color::Rgb {
            r: 150,
            g: 65,
            b: 15,
        }),
        _ => Some(Color::Rgb {
            r: 165,
            g: 25,
            b: 25,
        }),
    }
}

fn legend() -> String {
    let mut out = String::from("cool ");
    for level in 1..=HEAT_LEVELS.len() {
        out.push_str(&highlight("  ", level));
    }
    out.push_str(" hot");
    out
}

/// `text` on the background of `level`, styled line by line so that the
/// background does not run on past line ends.
fn highlight(text: &str, level: usize) -> String {
    let Some(background) = heat_color(level) else {
        return text.to_owned();
    };
    text.split('\n')
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                line.with(Color::White).on(background).to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The text with each sentence on the background of its heat level. With the
/// source, text between sentences keeps its layout; without it, the
/// sentences are joined by spaces.
fn heat_map(sentences: &[SlopSentence], source: Option<&str>) -> String {
    let Some(source) = source else {
        return sentences
            .iter()
            .map(|s| highlight(&s.text, heat_level(s.rank_score)))
            .collect::<Vec<_>>()
            .join(" ");
    };
    let mut out = String::new();
    let mut cursor = 0;
    for sentence in sentences {
        let (start, end) = (sentence.span.start_byte, sentence.span.end_byte);
        let (Some(gap), Some(text)) = (source.get(cursor..start), source.get(start..end)) else {
            // Overlapping or misaligned spans; skip rather than garble.
            continue;
        };
        out.push_str(gap);
        out.push_str(&highlight(text, heat_level(sentence.rank_score)));
        cursor = end;
    }
    out.push_str(source.get(cursor..).unwrap_or_default());
    out.trim_end().to_owned()
}

fn sentence_table(sentences: &[SlopSentence]) -> String {
    let mut table = Table::new(["LINE", "SCORE", "BINOCULARS", "MARKERS", "TEXT"]);
    for sentence in sentences {
        table.row([
            sentence.span.line.to_string(),
            format!("{:.2}", sentence.rank_score),
            sentence
                .binoculars
                .map_or_else(|| "-".to_owned(), |b| format!("{b:.3}")),
            sentence.markers.len().to_string(),
            excerpt(&sentence.text, 80),
        ]);
    }
    table.render()
}

#[cfg(test)]
mod tests {
    use super::*;
    use awm_core::report::{BinocularsThresholds, MarkerSignal, RankedSpan, SlopSignals, Span};

    fn sentence(text: &str, source: &str, rank_score: f64) -> SlopSentence {
        let start = source.find(text).unwrap();
        SlopSentence {
            span: Span {
                start_byte: start,
                end_byte: start + text.len(),
                line: 1,
                col: 1,
            },
            text: text.into(),
            binoculars: Some(0.9),
            detector_contribution: 0.0,
            markers: vec![],
            rank_score,
        }
    }

    fn report(sentences: Vec<SlopSentence>) -> SlopReport {
        SlopReport {
            signals: SlopSignals {
                binoculars: BinocularsSignal {
                    score: 0.83,
                    thresholds: BinocularsThresholds {
                        low_fpr: 0.8536,
                        best_accuracy: 0.9015,
                        calibrated: false,
                    },
                },
                detector: DetectorSignal {
                    probability: 0.2,
                    threshold: 0.5,
                },
                markers: MarkerSignal {
                    count: 0,
                    per_thousand_words: 0.0,
                },
            },
            top_spans: vec![RankedSpan {
                span: sentences[0].span,
                text: sentences[0].text.clone(),
                score: 0.9,
                reasons: vec!["phrase markers: \"delve\"".into()],
            }],
            sentences,
            tokens: None,
        }
    }

    #[test]
    fn heat_map_colors_only_hot_sentences() {
        let source = "We delve in.\n\nIt rained.";
        let sentences = vec![
            sentence("We delve in.", source, 0.9),
            sentence("It rained.", source, 0.1),
        ];
        let map = heat_map(&sentences, Some(source));
        assert!(map.starts_with("\u{1b}["));
        assert!(map.ends_with("\n\nIt rained."));
        assert_eq!(heat_map(&sentences[1..], None), "It rained.");
    }

    #[test]
    fn plain_report_has_readings_and_reasons() {
        let source = "We delve in. It rained.";
        let out = slop_report(
            &report(vec![
                sentence("We delve in.", source, 0.9),
                sentence("It rained.", source, 0.1),
            ]),
            Some(source),
            false,
        );
        assert!(out.contains("likely machine-generated (thresholds 0.8536 and 0.9015, published"));
        assert!(out.contains("likely human-written (threshold 0.50)"));
        assert!(out.contains("1     0.90   0.900       0        We delve in."));
        assert!(out.contains("  1. 0.90  1:1  \"We delve in.\"\n       - phrase markers"));
        assert!(!out.contains('\u{1b}'));
    }

    #[test]
    fn heat_levels() {
        assert_eq!(heat_level(0.0), 0);
        assert_eq!(heat_level(0.5), 1);
        assert_eq!(heat_level(0.99), 4);
    }
}
