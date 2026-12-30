//! Immutable data for one demand-selected stored shape accessor.

use serde::{Deserialize, Serialize};

use crate::FieldLifecycle;
use crate::FieldMetadata;

/// One native forwarding frame retained by every demand-selected shape accessor in its unit.
pub const SHAPE_TEXT_RENDERER: &str = "__incan_render_stored_spelling";

/// The root and selector-ordered closure emitted as immutable values of the checked ShapeInfo layout.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredShape {
    /// The exact shape requested by the caller.
    pub root: ShapeDeclaration,
    /// All declarations named by reachable selectors, excluding the root itself.
    pub declarations: Vec<ShapeDeclaration>,
    /// Request-local canonical text graph; no node contains an expanded nested declaration.
    pub spelling_graph: Vec<ShapeTextNode>,
}

/// One checked stored declaration without its surrounding closure.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShapeDeclaration {
    /// Diagnostic type name.
    pub name: String,
    /// Canonical six-byte declaration identity when the producer has a scoped package.
    pub identity: Option<Vec<i64>>,
    /// Checked declaration rename history.
    pub renamed_from: Vec<String>,
    /// Optional lifecycle labels of the declaration rename.
    pub renamed_from_lifecycle: Option<FieldLifecycle>,
    /// Closed storage selector, which may be absent independently of the identity.
    pub selector: Option<String>,
    /// Root ordinal in the enclosing shape's canonical text graph; absent for target-width types.
    pub spelling: Option<i64>,
    /// Stored model fields ordered by identity.
    pub fields: Vec<FieldMetadata>,
    /// Stored enum alternatives ordered by identity.
    pub variants: Vec<ShapeVariant>,
    /// Why the producer did not supply a persistent package identity, when applicable.
    pub identity_absence: Option<String>,
    /// Direct persistent declaration selectors; public transitive closures are derived only on demand.
    pub reaches: Vec<String>,
}

/// One closed checked type or formatting fragment, identified independently of its request-local ordinal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShapeTextNode {
    /// Complete producer identity, shared only after equal graph facts are verified.
    pub key: String,
    /// Compact spelling operation whose edges address this graph's nodes.
    pub value: ShapeText,
}

/// Canonical text operations. Only an explicit program read renders their expanded byte sequence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ShapeText {
    /// One unexpanded grammar token or scalar type.
    Text(String),
    /// Prefix, separator, suffix and ordered component node ordinals.
    Sequence(String, String, String, Vec<i64>),
    /// A declaration body whose node ordinal is the active-ancestor identity.
    Nominal(i64),
    /// Components sorted by streamed spelling digest and exact byte tie break.
    Union(Vec<i64>),
    /// A target-width or unsupported type; propagated to every containing spelling root.
    Unavailable,
}

/// The data of one enum alternative with positional payload metadata.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShapeVariant {
    /// Declared variant name.
    pub name: String,
    /// Canonical six-byte identity derived from the earliest name.
    pub identity: Vec<i64>,
    /// Checked variant rename history.
    pub renamed_from: Vec<String>,
    /// Optional lifecycle labels of the variant rename.
    pub renamed_from_lifecycle: Option<FieldLifecycle>,
    /// Payload fields in declared positions.
    pub fields: Vec<FieldMetadata>,
}

/// A demand-selected shape shared between call sites within one lowering request.
#[derive(Clone, Debug)]
pub struct SharedShape(std::sync::Arc<ShapeOwner>);

/// One immutable shape and its fixed-profile authority fingerprint, shared for exactly this value's lifetime.
#[derive(Debug)]
struct ShapeOwner {
    value: StoredShape,
    authority_digest: std::sync::OnceLock<Result<[u8; 32], String>>,
}

impl PartialEq for SharedShape {
    /// A memoized fingerprint never participates in checked semantic equality.
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0) || self.0.value == other.0.value
    }
}

impl SharedShape {
    /// Compute the authority profile once for this immutable owner, including a stable failure on later demands.
    ///
    /// Only the authority codec calls this with its fixed producer profile. The cache never escapes its graph owner
    /// and is deliberately absent from serialized records and semantic equality.
    pub(crate) fn authority_digest(
        &self,
        compute: impl FnOnce(&StoredShape) -> Result<[u8; 32], String>,
    ) -> Result<[u8; 32], String> {
        self.0.authority_digest.get_or_init(|| compute(&self.0.value)).clone()
    }
}

impl From<StoredShape> for SharedShape {
    /// Share the immutable shape without copying its tables.
    fn from(shape: StoredShape) -> Self {
        Self(std::sync::Arc::new(ShapeOwner {
            value: shape,
            authority_digest: std::sync::OnceLock::new(),
        }))
    }
}

impl std::ops::Deref for SharedShape {
    type Target = StoredShape;

    /// Borrow the declaration table while writing or emitting it.
    fn deref(&self) -> &Self::Target {
        &self.0.value
    }
}

impl Serialize for SharedShape {
    /// Retain the checked data independently of this process's shared owner.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.value.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SharedShape {
    /// Restore the data under one immutable owner.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        StoredShape::deserialize(deserializer).map(Self::from)
    }
}

impl StoredShape {
    /// Check every graph edge and root before native emission; only nominal nodes may close recursive paths.
    ///
    /// Keys and ordinals belong to this immutable record. Previous text records have no reader. A reader must not
    /// turn malformed graph operations into absent spellings or defer their validation to a user text read.
    pub fn validate_spelling_graph(&self) -> Result<(), String> {
        let count = self.spelling_graph.len();
        let mut previous: Option<&str> = None;
        let mut parents = vec![Vec::new(); count];
        let mut pending = std::collections::VecDeque::new();
        let mut unavailable = vec![false; count];
        for (index, node) in self.spelling_graph.iter().enumerate() {
            if node.key.is_empty() || previous.is_some_and(|key| key >= node.key.as_str()) {
                return Err("shape text keys must be unique and ordered; rebuild the selected shape".into());
            }
            previous = Some(&node.key);
            if matches!(node.value, ShapeText::Unavailable) {
                unavailable[index] = true;
                pending.push_back(index);
            }
            for &child in text_edges(&node.value) {
                parents
                    .get_mut(text_index(child, count)?)
                    .ok_or("shape text edge is missing")?
                    .push(index);
            }
        }
        while let Some(child) = pending.pop_front() {
            for &parent in &parents[child] {
                if !unavailable[parent] {
                    unavailable[parent] = true;
                    pending.push_back(parent);
                }
            }
        }
        for declaration in std::iter::once(&self.root).chain(&self.declarations) {
            if let Some(root) = declaration.spelling
                && unavailable[text_index(root, count)?]
            {
                return Err("shape spelling reaches an unavailable type; rebuild the selected shape".into());
            }
        }
        self.check_text_cycles()
    }

    /// Remove nominal outgoing edges, then require the remaining expression graph to be acyclic.
    fn check_text_cycles(&self) -> Result<(), String> {
        let count = self.spelling_graph.len();
        let mut remaining = vec![0_usize; count];
        let mut readers = vec![Vec::new(); count];
        for (index, node) in self.spelling_graph.iter().enumerate() {
            if matches!(node.value, ShapeText::Nominal(_)) {
                continue;
            }
            for &child in text_edges(&node.value) {
                remaining[index] += 1;
                readers[text_index(child, count)?].push(index);
            }
        }
        let mut ready = remaining
            .iter()
            .enumerate()
            .filter_map(|(index, count)| (*count == 0).then_some(index))
            .collect::<std::collections::VecDeque<_>>();
        let mut visited = 0;
        while let Some(child) = ready.pop_front() {
            visited += 1;
            for &reader in &readers[child] {
                remaining[reader] -= 1;
                if remaining[reader] == 0 {
                    ready.push_back(reader);
                }
            }
        }
        if visited != count {
            return Err("shape text cycle has no nominal ancestor; rebuild the selected shape".into());
        }
        Ok(())
    }
}

/// Resolve an authenticated local ordinal without permitting truncation or a negative index.
fn text_index(index: i64, count: usize) -> Result<usize, String> {
    usize::try_from(index)
        .ok()
        .filter(|index| *index < count)
        .ok_or_else(|| "shape text ordinal is outside its graph; rebuild the selected shape".into())
}

/// Borrow the exact edge sequence without allocating another adjacency list.
fn text_edges(value: &ShapeText) -> &[i64] {
    match value {
        ShapeText::Sequence(_, _, _, children) | ShapeText::Union(children) => children,
        ShapeText::Nominal(child) => std::slice::from_ref(child),
        ShapeText::Text(_) | ShapeText::Unavailable => &[],
    }
}
