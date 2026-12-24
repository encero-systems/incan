//! Original source coordinates and generated-node identity used by checked facts.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The expansion that marks where a stored namespace names a package declaration by a row of its package path table
/// instead of by source. No span this type makes carries it: [`HirSourceSpan::with_expansion`] refuses it and
/// [`HirSourceSpan::expansion_child`] never derives it, so only the namespace codec, which writes the field itself, can
/// hold it.
pub const PACKAGE_PATH_ROW: [u8; 32] = *b"incan/package-path-row/1\0\0\0\0\0\0\0\0";

/// Whether `expansion` is the package path row marker.
const fn is_package_path_row(expansion: &[u8; 32]) -> bool {
    let mut index = 0;
    while index < 32 {
        if expansion[index] != PACKAGE_PATH_ROW[index] {
            return false;
        }
        index += 1;
    }
    true
}

/// A source range and its compiler-owned expansion context. Diagnostics use only the range; checked facts use both.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct HirSourceSpan {
    /// Inclusive original-source byte offset.
    pub start: usize,
    /// Exclusive original-source byte offset.
    pub end: usize,
    /// Deterministic vocabulary request and output-node identity; absent for authored syntax.
    pub expansion: Option<[u8; 32]>,
}

impl HirSourceSpan {
    /// Build a source span from inclusive-exclusive byte offsets.
    pub const fn new(start: usize, end: usize) -> Self {
        Self {
            start,
            end,
            expansion: None,
        }
    }

    /// Retain source coordinates while selecting a generated node's expansion context. The package path row marker is
    /// not an expansion context, and selecting it is a compiler fault.
    pub const fn with_expansion(mut self, expansion: Option<[u8; 32]>) -> Self {
        if let Some(expansion) = &expansion {
            assert!(
                !is_package_path_row(expansion),
                "the package path row marker is not an expansion"
            );
        }
        self.expansion = expansion;
        self
    }

    /// Whether this node came from compiler-generated syntax rather than authored source.
    pub const fn is_generated(self) -> bool {
        self.expansion.is_some()
    }

    /// Derive a distinct compiler-created child without changing its original-source range.
    pub fn expansion_child(self, role: &str) -> Self {
        let Some(parent) = self.expansion else {
            return self;
        };
        let mut digest = Sha256::new();
        digest.update(parent);
        digest.update(role.as_bytes());
        self.with_expansion(Some(digest.finalize().into()))
    }

    /// Enclose two source ranges, preserving the first node's expansion context through syntax rewrites.
    pub fn merge(self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HirSourceSpan, PACKAGE_PATH_ROW, is_package_path_row};

    /// A child expansion is a SHA-256 digest, and selecting the marker as an expansion is refused, so no span this type
    /// makes is the package path row marker.
    #[test]
    fn no_span_this_type_makes_is_the_package_path_row_marker() {
        let mut span = HirSourceSpan::new(3, 9).with_expansion(Some([0; 32]));
        for role in ["argument", "receiver", "result"] {
            span = span.expansion_child(role);
            assert!(span.expansion.is_some_and(|expansion| !is_package_path_row(&expansion)));
        }
        assert!(is_package_path_row(&PACKAGE_PATH_ROW));
        let refused = std::panic::catch_unwind(|| HirSourceSpan::new(0, 0).with_expansion(Some(PACKAGE_PATH_ROW)));
        assert!(refused.is_err());
    }
}
