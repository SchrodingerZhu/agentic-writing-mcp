//! Phrases that often appear in machine-generated text.

use awm_core::report::MarkerHit;

/// A set of marker phrase lists and patterns.
#[derive(Debug, Clone, Default)]
pub struct MarkerSet {
    _private: (),
}

impl MarkerSet {
    /// The lists bundled with this crate.
    pub fn bundled() -> Self {
        Self::default()
    }

    /// Every marker in `text`, in text order.
    pub fn find(&self, text: &str) -> Vec<MarkerHit> {
        let _ = text;
        Vec::new()
    }
}
