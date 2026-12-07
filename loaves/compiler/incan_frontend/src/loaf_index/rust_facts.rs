//! Rust facts admitted by this unit's bounded extractions.

use super::LoafIndex;

impl LoafIndex {
    /// Native storage records admitted by this unit's bounded extractions, including the private types those
    /// extractions followed. Publication copies them beside the public types they support.
    pub fn extracted_thread_safety_paths(&self) -> impl Iterator<Item = &str> {
        self.rust_fact_caches
            .iter()
            .flat_map(|cache| cache.thread_safety_paths())
    }
}
