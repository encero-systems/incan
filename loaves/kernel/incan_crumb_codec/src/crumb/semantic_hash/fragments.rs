//! Request-owned immutable byte fragments, shared by exact content and expanded only through a cursor.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use sha2::{Digest, Sha256};

/// One borrowed input token or concatenation of earlier fragment identities.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Fragment<'input> {
    /// A literal borrows caller storage or owns one generated grammar token.
    Literal(Cow<'input, [u8]>),
    /// Child identities retain their exact order and checked expanded length.
    Group(Vec<usize>, usize),
}

impl Fragment<'_> {
    /// Return the checked expanded byte length without traversing descendants.
    fn len(&self) -> usize {
        match self {
            Self::Literal(bytes) => bytes.len(),
            Self::Group(_, length) => *length,
        }
    }
}

/// A validated immutable plan; ordinary consumers retain graph metadata rather than expanded text.
pub struct SpellingPlan<'input> {
    fragments: Vec<Arc<Fragment<'input>>>,
    root: usize,
    work: (usize, usize, usize, usize),
}

impl SpellingPlan<'_> {
    /// Return the exact expanded octet count already checked while composing the graph.
    pub fn len(&self) -> usize {
        self.fragments[self.root].len()
    }

    /// Report input-node visits, completed union digests, digest-cursor visits and hashed bytes during preparation.
    #[doc(hidden)]
    pub fn work_counts(&self) -> (usize, usize, usize, usize) {
        self.work
    }

    /// Report retained graph size for the existing expansion control, independently of its rendered byte count.
    #[cfg(test)]
    pub(super) fn fragment_count(&self) -> usize {
        self.fragments.len()
    }

    /// Visit borrowed literal slices in canonical order, retaining only traversal indices.
    pub fn chunks(&self) -> impl Iterator<Item = &[u8]> {
        FragmentCursor::new(&self.fragments, self.root)
    }

    /// Compare a supplied canonical spelling without building a second copy of it.
    pub fn matches(&self, bytes: &[u8]) -> bool {
        self.chunks().flatten().copied().eq(bytes.iter().copied())
    }

    /// Compare this plan with already-stored bytes without retaining a second expanded sequence.
    pub fn compare_bytes(&self, bytes: &[u8]) -> std::cmp::Ordering {
        self.chunks().flatten().cmp(bytes.iter())
    }

    /// Hash the required expanded sequence while retaining no complete spelling.
    pub fn digest(&self) -> [u8; 32] {
        digest_chunks(self.chunks())
    }

    /// Materialize only an explicitly requested API result, such as a captured preimage or closed selector.
    pub fn append_to(&self, output: &mut Vec<u8>) {
        output.extend(self.chunks().flatten());
    }

    /// Render text only for the public spelling APIs whose caller explicitly requests it.
    pub fn render(&self) -> Option<String> {
        let mut output = Vec::new();
        output.try_reserve_exact(self.len()).ok()?;
        self.append_to(&mut output);
        String::from_utf8(output).ok()
    }
}

impl PartialEq for SpellingPlan<'_> {
    /// Exact byte equality is the authority; a digest never substitutes for comparing a tie.
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.cmp(other) == Ordering::Equal
    }
}

impl Eq for SpellingPlan<'_> {}

impl PartialOrd for SpellingPlan<'_> {
    /// Plans are always comparable because validation completed before either root became observable.
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SpellingPlan<'_> {
    /// Lexicographic octet order crosses fragment boundaries without retaining their expansion.
    fn cmp(&self, other: &Self) -> Ordering {
        self.chunks().flatten().cmp(other.chunks().flatten())
    }
}

/// A request's builder interns only exact fragment identities; keys never stand in for nominal definitions.
pub(super) struct FragmentGraph<'input> {
    fragments: Vec<Arc<Fragment<'input>>>,
    interned: BTreeMap<Arc<Fragment<'input>>, usize>,
    digests: HashMap<usize, [u8; 32]>,
    node_visits: usize,
    digest_visits: usize,
    digest_bytes: usize,
}

impl<'input> FragmentGraph<'input> {
    /// Start one graph; map and payload share each immutable fragment through cheap Arc handles.
    pub(super) fn new() -> Self {
        Self {
            fragments: Vec::new(),
            interned: BTreeMap::new(),
            digests: HashMap::new(),
            node_visits: 0,
            digest_visits: 0,
            digest_bytes: 0,
        }
    }

    /// Intern one input token without copying it, or one independently owned generated token.
    pub(super) fn literal(&mut self, value: Cow<'input, [u8]>) -> usize {
        self.intern(Fragment::Literal(value))
    }

    /// Intern an exact concatenation, checking each length addition before retaining its root.
    pub(super) fn group(&mut self, children: Vec<usize>) -> Option<usize> {
        if let [root] = children.as_slice() {
            return Some(*root);
        }
        let length = children
            .iter()
            .try_fold(0usize, |length, child| length.checked_add(self.len(*child)))?;
        Some(self.intern(Fragment::Group(children, length)))
    }

    /// Return one already checked expanded length while composing a parent or frame.
    pub(super) fn len(&self, root: usize) -> usize {
        self.fragments[root].len()
    }

    /// Count each actual TypeNode dispatch, independently of interned spelling identities or expanded length.
    pub(super) fn record_node(&mut self) {
        self.node_visits = self.node_visits.saturating_add(1);
    }

    /// A memo hit consumes no spelling cursor work and must not spend that byte allowance again.
    pub(super) fn has_digest(&self, root: usize) -> bool {
        self.digests.contains_key(&root)
    }

    /// Compute each selected fragment's digest once per immutable graph identity.
    pub(super) fn digest(&mut self, root: usize) -> [u8; 32] {
        if let Some(digest) = self.digests.get(&root) {
            return *digest;
        }
        let mut cursor = FragmentCursor::new(&self.fragments, root);
        let digest = digest_chunks(cursor.by_ref());
        self.digest_visits = self.digest_visits.saturating_add(cursor.visits);
        self.digest_bytes = self.digest_bytes.saturating_add(self.len(root));
        self.digests.insert(root, digest);
        digest
    }

    /// Compare full required bytes when union digest keys tie.
    pub(super) fn compare(&self, left: usize, right: usize) -> Ordering {
        if left == right {
            return Ordering::Equal;
        }
        FragmentCursor::new(&self.fragments, left)
            .flatten()
            .cmp(FragmentCursor::new(&self.fragments, right).flatten())
    }

    /// Drop request-only interning and digest indexes while transferring the immutable graph to its consumer.
    pub(super) fn finish(self, root: usize) -> SpellingPlan<'input> {
        SpellingPlan {
            work: (
                self.node_visits,
                self.digests.len(),
                self.digest_visits,
                self.digest_bytes,
            ),
            fragments: self.fragments,
            root,
        }
    }

    /// Store one payload allocation; both indexes retain shared handles, never deep copies of child lists.
    fn intern(&mut self, fragment: Fragment<'input>) -> usize {
        if let Some(index) = self.interned.get(&fragment) {
            return *index;
        }
        let index = self.fragments.len();
        let shared = Arc::new(fragment);
        self.interned.insert(Arc::clone(&shared), index);
        self.fragments.push(shared);
        index
    }
}

/// A cursor borrows one immutable graph and owns only the still-pending edge indices.
struct FragmentCursor<'graph, 'input> {
    fragments: &'graph [Arc<Fragment<'input>>],
    pending: Vec<usize>,
    visits: usize,
}

impl<'graph, 'input> FragmentCursor<'graph, 'input> {
    /// Begin at a root whose descendants all precede it in the append-only graph.
    fn new(fragments: &'graph [Arc<Fragment<'input>>], root: usize) -> Self {
        Self {
            fragments,
            pending: vec![root],
            visits: 0,
        }
    }
}

impl<'graph, 'input> Iterator for FragmentCursor<'graph, 'input> {
    type Item = &'graph [u8];

    /// Expand one edge at a time; repeated children repeat their bytes without copying their stored payload.
    fn next(&mut self) -> Option<Self::Item> {
        while let Some(index) = self.pending.pop() {
            self.visits = self.visits.saturating_add(1);
            match self.fragments[index].as_ref() {
                Fragment::Literal(bytes) => return Some(bytes.as_ref()),
                Fragment::Group(children, _) => self.pending.extend(children.iter().rev().copied()),
            }
        }
        None
    }
}

/// Hash borrowed fragments in order without collecting their bytes.
fn digest_chunks<'bytes>(chunks: impl Iterator<Item = &'bytes [u8]>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for chunk in chunks {
        hasher.update(chunk);
    }
    hasher.finalize().into()
}
