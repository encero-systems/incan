//! The editor document (`incan.editor-document/1`): what one check of a source document established, in the form the
//! build's check report carries to the editor.
//!
//! The compiler produces it from the checker of the document's module; the editor reads it without the compiler. Every
//! list is ordered by span and then by identity, so two checks of the same bytes give the same document.

use std::collections::BTreeMap;

use incan_lang::interop::RustItemMetadata;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SymbolOrigin};
use incan_vocab::{DslSurface, KeywordRegistration};
use serde::{Deserialize, Serialize};

/// The schema every editor document names.
pub const EDITOR_DOCUMENT_SCHEMA: &str = "incan.editor-document/1";

/// Whether the document's own module checked cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentState {
    /// The module checked without an error: every fact and preview is the checked one.
    Checked,
    /// The module failed to check: occurrences, values and Rust facts are what the failing checker established, and
    /// the checked API, registry and C binding previews are withheld.
    Authored,
}

/// One source token the checker bound to a declaration.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Occurrence {
    /// The token's span in the document.
    pub span: HirSourceSpan,
    /// The declaration the token names.
    pub identity: CanonicalSymbolId,
    /// Which fact bound it, lowest first: a resolved reference (0), a top-level binding (1), a write target (2), or a
    /// declaration's own name (3). The editor takes the lowest at a token, as its lookup always did.
    pub priority: u8,
    /// Whether the token names a private top-level function of the document's own module.
    #[serde(default, skip_serializing_if = "is_false")]
    pub private_function: bool,
}

/// How the editor presents a value's type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueKind {
    /// An ordered map, which the editor presents with its own hover.
    OrdinalMap,
    /// Any other value.
    Other,
}

/// One variable or static the checker declared, and the kind of its type.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ValueFact {
    /// The value's name.
    pub name: String,
    /// The span of its declaration.
    pub span: HirSourceSpan,
    /// How its type is presented.
    pub kind: ValueKind,
}

/// One name a `rust::` import bound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RustSymbol {
    /// The local name the import bound.
    pub local_name: String,
    /// The span of the binding.
    pub span: HirSourceSpan,
    /// The item's path, `crate::module::Item`.
    pub path: String,
    /// How the import bound it.
    pub binding: RustBinding,
    /// The item's extracted Rust metadata, when it was available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<RustItemMetadata>,
}

/// How a `rust::` import bound a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RustBinding {
    /// `import rust::crate_name` binds the crate root.
    CrateRoot,
    /// `import rust::crate_name::a::b` binds the path's last item.
    RootedPath,
    /// `from rust::... import item` binds one item.
    FromImport,
}

/// One parameter of a checked Rust call, as instantiated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RustCallParameter {
    /// The parameter's name, when Rust metadata names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The instantiated type as the checker spells it.
    pub ty: String,
    /// Whether the parameter is mutable.
    pub is_mut: bool,
}

/// One call to a Rust function that the checker selected and instantiated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RustCall {
    /// The span of the whole call.
    pub span: HirSourceSpan,
    /// The selected function's public path.
    pub path: String,
    /// Its instantiated parameters, a method's receiver first.
    pub parameters: Vec<RustCallParameter>,
    /// Its instantiated result type as the checker spells it.
    pub return_type: String,
    /// Whether the call passes a receiver in its first parameter.
    pub has_receiver: bool,
}

/// The editor display of one checked callable occurrence and, for an invocation, its argument list.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CallableSurface {
    /// The callee or value token receiving hover.
    pub token: HirSourceSpan,
    /// The invocation from the opening through the closing argument parenthesis, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<HirSourceSpan>,
    /// Caller-facing signature, including parameter names, separators, and omission.
    pub label: String,
    /// Parameter labels in declaration order, without the separator markers.
    pub parameters: Vec<String>,
}

/// Which checked fact a preview renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewKind {
    /// A public declaration's checked API metadata.
    Api,
    /// A checked registry membership.
    Registry,
    /// A checked C binding.
    CBinding,
    /// A stored callable's inferred invocation guarantee.
    StoredCallable,
}

/// One rendered preview at the span it is shown on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    /// Which fact it renders.
    pub kind: PreviewKind,
    /// The span the preview is shown on.
    pub span: HirSourceSpan,
    /// The span a definition request on it goes to: a registry subject or a C binding's declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<HirSourceSpan>,
    /// The rendered markdown.
    pub markdown: String,
}

/// A source file the document's identities point into.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DeclarationSource {
    /// The module or Loaf module an identity names as its origin.
    pub origin: SymbolOrigin,
    /// The file's path, as the check's diagnostics name files.
    pub path: String,
}

/// The vocabulary and DSL surfaces the program's Loaves register, which the parser activates for this document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseContext {
    /// Each registering Loaf's keyword registrations, by dependency name.
    pub vocab: BTreeMap<String, Vec<KeywordRegistration>>,
    /// Each registering Loaf's DSL surfaces, by dependency name.
    pub dsl_surfaces: BTreeMap<String, Vec<DslSurface>>,
}

/// What one check established about one source document.
/// Checked signatures for an overloaded source binding that accepts type tokens or exact generic arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeDirectedCallable {
    /// Name visible in this document, including an import rename or alias.
    pub name: String,
    /// Authored declaration name shared by the overloads.
    pub source_name: String,
    /// Checked overload signatures in declaration order.
    pub signatures: Vec<String>,
    /// Earlier diagnostics leave the observed candidates without a completeness guarantee.
    #[serde(default, skip_serializing_if = "is_false")]
    pub degraded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorDocument {
    /// Always [`EDITOR_DOCUMENT_SCHEMA`].
    pub schema: String,
    /// Whether the document's module checked cleanly.
    pub state: DocumentState,
    /// The document's logical module path.
    pub module_path: Vec<String>,
    /// The SHA-256 of the exact bytes this check read, in lowercase hexadecimal.
    pub source_sha256: String,
    /// The root package's active features, sorted.
    pub active_features: Vec<String>,
    /// What the parser activates for this document.
    pub parse_context: ParseContext,
    /// The files the identities point into, by origin.
    pub sources: Vec<DeclarationSource>,
    /// The identity of the program's Loaf closure, which its Loaf index (`incan.editor-loaves/1`) names too.
    pub loaves_digest: String,
    /// Every token the checker bound, in span order.
    pub occurrences: Vec<Occurrence>,
    /// Every variable and static the checker declared, in span order.
    pub values: Vec<ValueFact>,
    /// Each top-level const's and static's checked type, by name.
    pub consts: BTreeMap<String, String>,
    /// Each top-level rusttype's Rust path, by name.
    pub rusttypes: BTreeMap<String, String>,
    /// Every name a `rust::` import bound, in span order.
    pub rust_symbols: Vec<RustSymbol>,
    /// Every checked Rust call, in span order.
    pub rust_calls: Vec<RustCall>,
    /// Checked rich callable signatures at their display sites. Older documents leave the list empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callable_surfaces: Vec<CallableSurface>,
    /// Checked type-directed overload groups available in this document's module.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_directed_callables: Vec<TypeDirectedCallable>,
    /// The rendered previews, in span order; empty for an authored document.
    pub previews: Vec<Preview>,
}

impl EditorDocument {
    /// The document of a module whose own check reported an error: what the failing checker established stays, and
    /// the checked API, registry and C binding previews are withheld.
    pub fn into_authored(mut self) -> Self {
        self.state = DocumentState::Authored;
        self.previews.clear();
        self.callable_surfaces.clear();
        for group in &mut self.type_directed_callables {
            group.degraded = true;
        }
        self
    }
}

/// Whether a flag is unset, so it is left out of the wire.
fn is_false(value: &bool) -> bool {
    !*value
}
