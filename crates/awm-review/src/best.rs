//! The two passes of a Best-mode review.
//!
//! The first pass asks for background knowledge inside
//! `\boxed_questions{...}`. The caller answers, and the second pass continues
//! the conversation with the answers; see [`PromptSet::answers_turn`].
//!
//! [`PromptSet::answers_turn`]: crate::prompts::PromptSet::answers_turn

use std::sync::LazyLock;

use awm_core::Question;
use regex::Regex;

use crate::Result;
use crate::parse;

/// The questions that end a first pass, with stable ids, in order and
/// without duplicates. They come from the `\boxed_questions{...}` block or,
/// failing that, from a `Questions` heading. Empty when the first pass asks
/// nothing; the reference implementation then takes it as the final review.
pub fn questions(raw: &str) -> Result<Vec<Question>> {
    let block = parse::boxed_block(raw, "boxed_questions").or_else(|| {
        parse::fields(raw)
            .find(|(name, _)| name.eq_ignore_ascii_case("questions"))
            .map(|(_, text)| text)
    });
    let Some(block) = block else {
        return Ok(Vec::new());
    };

    static LIST_MARKER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:[-*+•]|\d+[.)]|\(\d+\))\s*").unwrap());
    let mut texts: Vec<String> = Vec::new();
    for line in block.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line == "}" {
            continue;
        }
        let text = LIST_MARKER.replace(line, "").trim().to_owned();
        if !text.is_empty() && !texts.contains(&text) {
            texts.push(text);
        }
    }
    Ok(texts
        .into_iter()
        .enumerate()
        .map(|(i, text)| Question {
            id: format!("q{}", i + 1),
            text,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(raw: &str) -> Vec<String> {
        questions(raw)
            .unwrap()
            .into_iter()
            .map(|q| q.text)
            .collect()
    }

    #[test]
    fn questions_block() {
        // The reference implementation's pattern began with a word boundary
        // instead of a backslash, so it never matched this block.
        let raw = "Thinking about novelty.\n\\boxed_questions{\n1. Is the cache new?\n\
                   2. Which baselines exist?\n- Is the cache new?\n}\nMore thinking.";
        let questions = questions(raw).unwrap();
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[1].id, "q2");
        assert_eq!(questions[1].text, "Which baselines exist?");
    }

    #[test]
    fn questions_fallbacks() {
        let raw = "## Summary:\nS.\n## Questions:\n1) First?\n2) Second?\n## Rating:\n5";
        assert_eq!(texts(raw), ["First?", "Second?"]);
        assert!(texts("No questions here.").is_empty());
    }
}
