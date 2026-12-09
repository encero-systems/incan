//! Native declarations used by the compiled Incan re-export contract.

/// A borrowed string constant that the consumer reads as Incan text.
pub const NOTE: &str = ".admitted";

/// A borrowed string held in a native static.
pub static SUFFIX: &str = ".static";

/// A transparent native number alias.
pub type Count = i64;

/// Return twice the count.
pub fn twice_count(count: Count) -> Count {
    count * 2
}
