//! Original source coordinates and generated-node identity used by checked facts.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The expansion that marks where a stored namespace names a package declaration by a row of its package path table
/// instead of by source. Only the namespace codec writes it, and it reads a marked span only inside a scope that
/// restores package paths. A span received any other way is refused where it is read: deserializing a span that
/// carries the marker fails, and the codec refuses a marked span outside its scope. Generated expansions are SHA-256
/// digests ([`HirSourceSpan::expansion_child`]), which are not the marker.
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
#[serde(try_from = "StoredSpan")]
pub struct HirSourceSpan {
    /// Inclusive original-source byte offset.
    pub start: usize,
    /// Exclusive original-source byte offset.
    pub end: usize,
    /// Deterministic vocabulary request and output-node identity; absent for authored syntax.
    pub expansion: Option<[u8; 32]>,
}

/// The fields of a deserialized span, before the package path row marker is refused.
#[derive(Deserialize)]
#[serde(rename = "HirSourceSpan")]
struct StoredSpan {
    start: usize,
    end: usize,
    expansion: Option<[u8; 32]>,
}

impl TryFrom<StoredSpan> for HirSourceSpan {
    type Error = &'static str;

    /// Refuse the package path row marker: a span read from data is a source range, never a package path row.
    fn try_from(stored: StoredSpan) -> Result<Self, Self::Error> {
        if stored.expansion.as_ref().is_some_and(is_package_path_row) {
            return Err(
                "a source span carries the package path row marker, which only a stored namespace's package \
                 path table may hold",
            );
        }
        Ok(Self {
            start: stored.start,
            end: stored.end,
            expansion: stored.expansion,
        })
    }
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

    /// Retain source coordinates while selecting a generated node's expansion context.
    pub const fn with_expansion(mut self, expansion: Option<[u8; 32]>) -> Self {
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

    /// A child expansion is a SHA-256 digest, so no expansion this type derives is the package path row marker.
    #[test]
    fn no_derived_expansion_is_the_package_path_row_marker() {
        let mut span = HirSourceSpan::new(3, 9).with_expansion(Some([0; 32]));
        for role in ["argument", "receiver", "result"] {
            span = span.expansion_child(role);
            assert!(span.expansion.is_some_and(|expansion| !is_package_path_row(&expansion)));
        }
        assert!(is_package_path_row(&PACKAGE_PATH_ROW));
    }

    /// A span read from data that carries the marker is refused with a message, not a panic; every other span reads
    /// back as it was written.
    #[test]
    fn a_deserialized_span_with_the_package_path_row_marker_is_refused() -> Result<(), serde_json::Error> {
        let generated = HirSourceSpan::new(3, 9).with_expansion(Some([7; 32]));
        let read: HirSourceSpan = serde_json::from_str(&serde_json::to_string(&generated)?)?;
        assert_eq!(read, generated);
        let marked = HirSourceSpan::new(0, 0).with_expansion(Some(PACKAGE_PATH_ROW));
        let refused = serde_json::from_str::<HirSourceSpan>(&serde_json::to_string(&marked)?)
            .err()
            .map(|error| error.to_string());
        assert!(
            refused
                .as_deref()
                .is_some_and(|message| message.contains("package path row marker")),
            "{refused:?}"
        );
        Ok(())
    }
}
