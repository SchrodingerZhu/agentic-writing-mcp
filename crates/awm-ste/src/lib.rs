//! ASD-STE100 Simplified Technical English: dictionary extraction from the
//! user's copy of the specification, and rule checks.
//!
//! The specification is not part of this crate. [`Dictionary::from_pdf`]
//! reads the dictionary and the rule titles from a PDF the user supplies, and
//! [`check()`] checks text against them.

pub mod check;
pub mod extract;

pub use check::{BlockKind, ProseBlock, ProseView, check, prose_view, resolve_format};
pub use extract::{Dictionary, EXTRACTOR_VERSION, Entry, ExtractError, PartOfSpeech, Rule, Status};
