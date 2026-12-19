//! Source-range queries for a checked activation's diagnostic positions.

use std::collections::{BTreeMap, HashMap};

use super::{OwnerSyntax, Span};

/// Top-level source ranges, with the largest end retained at each balanced subtree root.
pub(super) struct DiagnosticOwnerRanges(Vec<OwnerRange>);

struct OwnerRange {
    span: Span,
    ordinal: usize,
    max_end: usize,
}

impl DiagnosticOwnerRanges {
    /// Index one declaration's interval once, preserving its independent source order ordinal.
    pub(super) fn new(spans: impl Iterator<Item = Span>) -> Self {
        let mut ranges = spans
            .enumerate()
            .map(|(ordinal, span)| OwnerRange {
                span,
                ordinal,
                max_end: span.end,
            })
            .collect::<Vec<_>>();
        ranges.sort_unstable_by_key(|range| range.span.start);
        index_max_ends(&mut ranges);
        Self(ranges)
    }

    /// Find only declarations containing the request. The remaining source order stays an iterator until needed.
    pub(super) fn candidates(&self, span: Span) -> OwnerCandidates {
        let mut enclosing = Vec::new();
        find_enclosing(&self.0, span, &mut enclosing);
        enclosing.sort_unstable();
        OwnerCandidates {
            enclosing,
            count: self.0.len(),
        }
    }
}

/// Set a segment's maximum end on its middle row, using the same balanced layout as the query.
fn index_max_ends(ranges: &mut [OwnerRange]) -> usize {
    let (left, middle) = ranges.split_at_mut(ranges.len() / 2);
    let Some((root, right)) = middle.split_first_mut() else {
        return 0;
    };
    root.max_end = root.span.end.max(index_max_ends(left)).max(index_max_ends(right));
    root.max_end
}

/// Visit the intervals that may contain a request, excluding subtrees outside its lower or upper boundary.
fn find_enclosing(ranges: &[OwnerRange], target: Span, owners: &mut Vec<usize>) {
    let (left, middle) = ranges.split_at(ranges.len() / 2);
    let Some((root, right)) = middle.split_first() else {
        return;
    };
    if root.max_end < target.end {
        return;
    }
    find_enclosing(left, target, owners);
    if root.span.start <= target.start {
        if target.end <= root.span.end {
            owners.push(root.ordinal);
        }
        find_enclosing(right, target, owners);
    }
}

/// The containing owners sorted in source order, followed on demand by owners outside the requested range.
pub(super) struct OwnerCandidates {
    enclosing: Vec<usize>,
    count: usize,
}

impl OwnerCandidates {
    /// Borrow the preferred owner ordinals in source order.
    pub(super) fn enclosing(&self) -> &[usize] {
        &self.enclosing
    }

    /// Yield the original capture order without allocating ordinals for unrelated declarations.
    pub(super) fn ordered(&self) -> impl Iterator<Item = usize> + '_ {
        let mut remaining_enclosing = self.enclosing.iter().copied().peekable();
        self.enclosing
            .iter()
            .copied()
            .chain((0..self.count).filter(move |index| {
                if remaining_enclosing.peek() == Some(index) {
                    remaining_enclosing.next();
                    false
                } else {
                    true
                }
            }))
    }
}

type Boundary = (usize, Option<[u8; 32]>);

/// A syntax coordinate usually belongs to one owner. Allocate extra ordinals only for a shared coordinate.
enum AnchorOwners {
    One(usize),
    Shared(Vec<usize>),
}

impl AnchorOwners {
    /// Append the next source owner once for this coordinate.
    fn retain(&mut self, ordinal: usize) {
        match self {
            Self::One(previous) if *previous != ordinal => *self = Self::Shared(vec![*previous, ordinal]),
            Self::Shared(previous) if previous.last() != Some(&ordinal) => previous.push(ordinal),
            _ => {}
        }
    }

    /// Borrow the source-ordered owner list.
    fn as_slice(&self) -> &[usize] {
        match self {
            Self::One(ordinal) => std::slice::from_ref(ordinal),
            Self::Shared(owners) => owners,
        }
    }
}

/// Exact node and boundary directories for owners that have all been inventoried. Each coordinate retains only
/// the owners that declared it. Syntax paths and start-before-end precedence remain with the selected owner.
pub(super) struct CrossOwnerAnchors {
    exact: HashMap<Span, AnchorOwners>,
    boundaries: HashMap<Boundary, AnchorOwners>,
}

impl CrossOwnerAnchors {
    /// Gather the complete owner inventory after an exact miss has required reading every owner.
    pub(super) fn new(syntax: &BTreeMap<usize, OwnerSyntax>) -> Self {
        let mut exact: HashMap<Span, AnchorOwners> = HashMap::new();
        let mut boundaries: HashMap<Boundary, AnchorOwners> = HashMap::new();
        for (&owner, syntax) in syntax {
            for span in syntax.by_span.keys() {
                exact.entry(*span).or_insert(AnchorOwners::One(owner)).retain(owner);
                for offset in [span.start, span.end] {
                    boundaries
                        .entry((offset, span.expansion))
                        .or_insert(AnchorOwners::One(owner))
                        .retain(owner);
                }
            }
        }
        Self { exact, boundaries }
    }

    /// Choose an exact matching owner, preferring the enclosing declaration order and then outside source order.
    pub(super) fn exact_owner(&self, enclosing: &[usize], span: Span) -> Option<usize> {
        let owners = self.exact.get(&span)?.as_slice();
        owners
            .iter()
            .find(|index| enclosing.binary_search(index).is_ok())
            .or_else(|| owners.first())
            .copied()
    }

    /// Both boundaries must be present in the same owner. Prefer an enclosing owner, then the earliest outside one.
    pub(super) fn boundary_owner(&self, enclosing: &[usize], span: Span) -> Option<usize> {
        let starts = self.boundaries.get(&(span.start, span.expansion))?.as_slice();
        let ends = self.boundaries.get(&(span.end, span.expansion))?.as_slice();
        enclosing
            .iter()
            .find(|index| starts.binary_search(index).is_ok() && ends.binary_search(index).is_ok())
            .or_else(|| starts.iter().find(|index| ends.binary_search(index).is_ok()))
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::{DiagnosticOwnerRanges, Span};

    /// Keep the exact source-order priority for overlapping, disjoint, and zero-width source ranges.
    #[test]
    fn diagnostic_owner_ranges_preserve_candidate_order() {
        let spans = [
            Span::new(8, 11),
            Span::new(0, 15),
            Span::new(0, 9),
            Span::new(9, 9),
            Span::new(13, 16),
            Span::new(2, 4),
        ];
        let ranges = DiagnosticOwnerRanges::new(spans.into_iter());
        for start in 0..=17 {
            for end in start..=17 {
                let mut expected = (0..spans.len()).collect::<Vec<_>>();
                expected.sort_by_key(|&owner| !(spans[owner].start <= start && end <= spans[owner].end));
                let candidates = ranges.candidates(Span::new(start, end));
                assert_eq!(candidates.ordered().collect::<Vec<_>>(), expected, "{start}..{end}");
            }
        }
    }
}
