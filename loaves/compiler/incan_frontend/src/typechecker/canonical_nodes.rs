//! Position-free executable node and binding projections for checked callable records.
//!
//! Checked source signatures own declaration identity. The existing syntax inventory owns normalized roots and
//! structural paths; this adapter only binds those paths to the current revision. It never checks a body.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use incan_lang::lang::types::ownership::{OWNERSHIP_MODES, OwnershipMode};
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::stable_identity::{StableDeclarationContext, StableDeclarationId};

use super::TypeChecker;
use super::diagnostic_values::{DiagnosticValueFault, OwnerSyntax};
use crate::ast::{Declaration, MethodDecl, Param, Program, Span, Spanned, Statement};

/// The typed declaration owns these method nodes and their lexical relation to a nominal source owner.
pub(crate) fn nominal_methods(declaration: &Declaration) -> &[crate::ast::Spanned<crate::ast::MethodDecl>] {
    match declaration {
        Declaration::Class(value) => &value.methods,
        Declaration::Model(value) => &value.methods,
        Declaration::Enum(value) => &value.methods,
        Declaration::Newtype(value) => &value.methods,
        Declaration::Trait(value) => &value.methods,
        _ => &[],
    }
}

/// Revision-local slot for one authored method and its source-name multiplicity in its declaring nominal.
struct MethodSourceSlot {
    parent: usize,
    index: usize,
    same_name: usize,
}

/// Exact source header positions for an activation's callable products. The parsed program keeps the declarations
/// and parameters; the index holds only slots and never outlives the checked revision.
pub(super) struct CallableOwnerDirectory {
    declarations: HashMap<Span, usize>,
    methods: HashMap<Span, MethodSourceSlot>,
    /// Each owner's inventoried syntax, by whether it covers the header alone. All records of an owner share it.
    syntax: RefCell<HashMap<(Span, bool), Arc<OwnerSyntax>>>,
}

impl CallableOwnerDirectory {
    /// Index the first authored declaration and method at each span. Count method names within their owner so an
    /// individual record lookup does not scan its siblings to prove that it is unambiguous.
    fn new(program: &Program) -> Self {
        let mut declarations = HashMap::with_capacity(program.declarations.len());
        let mut methods = HashMap::new();
        for (parent, declaration) in program.declarations.iter().enumerate() {
            declarations.entry(declaration.span).or_insert(parent);
            let authored = nominal_methods(&declaration.node);
            if authored.is_empty() {
                continue;
            }
            let mut multiplicity = HashMap::new();
            for method in authored {
                *multiplicity.entry(method.node.name.as_str()).or_insert(0) += 1;
            }
            for (index, method) in authored.iter().enumerate() {
                methods.entry(method.span).or_insert(MethodSourceSlot {
                    parent,
                    index,
                    same_name: multiplicity[method.node.name.as_str()],
                });
            }
        }
        Self {
            declarations,
            methods,
            syntax: RefCell::default(),
        }
    }

    /// Inventory one owner's syntax for its first record and share it with the others.
    fn syntax(
        &self,
        owner: Span,
        source: &OwnerSource<'_>,
        header_only: bool,
    ) -> Result<Arc<OwnerSyntax>, NodeBindingError> {
        if let Some(syntax) = self.syntax.borrow().get(&(owner, header_only)) {
            return Ok(Arc::clone(syntax));
        }
        let syntax = match source {
            OwnerSource::Method(method) => OwnerSyntax::method(method, header_only)
                .map_err(|_| NodeBindingError::Unsupported("method syntax inventory"))?,
            OwnerSource::Function(declaration) => OwnerSyntax::function(declaration, header_only)
                .map_err(|_| NodeBindingError::Unsupported("syntax inventory"))?,
        };
        let syntax = Arc::new(syntax);
        self.syntax
            .borrow_mut()
            .insert((owner, header_only), Arc::clone(&syntax));
        Ok(syntax)
    }

    /// Borrow the declaration at this revision's indexed slot after verifying its span.
    fn declaration<'program>(&self, program: &'program Program, span: Span) -> Option<&'program Spanned<Declaration>> {
        let declaration = program.declarations.get(*self.declarations.get(&span)?)?;
        (declaration.span == span).then_some(declaration)
    }

    /// Borrow the method and its declaring nominal using the selected source slot.
    fn method<'program>(
        &self,
        program: &'program Program,
        span: Span,
    ) -> Option<(
        &'program Spanned<Declaration>,
        &'program Spanned<MethodDecl>,
        &MethodSourceSlot,
    )> {
        let slot = self.methods.get(&span)?;
        let parent = program.declarations.get(slot.parent)?;
        let method = nominal_methods(&parent.node).get(slot.index)?;
        (method.span == span).then_some((parent, method, slot))
    }
}

impl TypeChecker {
    /// Build source positions only when the current checker first selects an owner product.
    fn callable_owner_directory(&self, program: &Program) -> &CallableOwnerDirectory {
        self.callable_source_positions
            .get_or_init(|| CallableOwnerDirectory::new(program))
    }

    /// Whether the authored method at `span` is a trait's: an adopter can replace its body, so the body declared here
    /// does not show what a call through the trait runs.
    pub(super) fn method_declared_by_trait(&self, program: &Program, span: Span) -> bool {
        self.callable_owner_directory(program)
            .method(program, span)
            .is_some_and(|(owner, _, _)| matches!(owner.node, Declaration::Trait(_)))
    }

    /// Borrow the authored free function supplying a local call owner's source name and visibility.
    pub(super) fn callable_source_function<'program>(
        &self,
        program: &'program Program,
        span: Span,
    ) -> Option<&'program crate::ast::FunctionDecl> {
        let declaration = self.callable_owner_directory(program).declaration(program, span)?;
        match &declaration.node {
            Declaration::Function(function) => Some(function),
            _ => None,
        }
    }

    /// Borrow the body of an exact local function or nominal method selected by a checked call.
    pub(super) fn callable_source_body<'program>(
        &self,
        program: &'program Program,
        span: Span,
    ) -> Option<&'program [Spanned<Statement>]> {
        self.callable_source_function(program, span)
            .map(|function| function.body.as_slice())
            .or_else(|| {
                self.callable_owner_directory(program)
                    .method(program, span)?
                    .1
                    .node
                    .body
                    .as_deref()
            })
    }
}

/// Borrow the authored parameters of the exact callable supplying a checked record.
pub(super) fn callable_params<'program>(
    checker: &TypeChecker,
    program: &'program Program,
    owner: Span,
) -> Result<&'program [Spanned<Param>], NodeBindingError> {
    let directory = checker.callable_owner_directory(program);
    let method = directory.method(program, owner);
    if let Some(declaration) = directory.declaration(program, owner)
        && let Declaration::Function(function) = &declaration.node
        && method
            .as_ref()
            .is_none_or(|(_, _, method)| directory.declarations[&owner] <= method.parent)
    {
        return Ok(&function.params);
    }
    method
        .map(|(_, method, _)| method.node.params.as_slice())
        .ok_or(NodeBindingError::MissingOwner)
}

/// The authored declaration whose syntax the records of one callable refer to.
enum OwnerSource<'program> {
    Method(&'program Spanned<MethodDecl>),
    Function(&'program Spanned<Declaration>),
}

/// A compiler-owned node identity, with no revision-local offsets or symbol-table indices.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SemanticNodeAnchor<'owner> {
    /// The early checked source signature, including the enclosing declaration context when required.
    pub(crate) owner: &'owner StableDeclarationId,
    /// Normalized executable owner's syntax, retaining semantic ordering and expansion identity.
    pub(crate) root: &'owner str,
    /// Field, variant and element roles in the compiler's syntax inventory.
    pub(crate) path: String,
}

/// Why the initial canonical profile cannot represent or bind an input. These are capabilities, not diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NodeBindingError {
    /// A canonical field does not satisfy its selector, ordering, or native reference binding contract.
    #[error("invalid canonical field: {0}")]
    InvalidField(String),
    /// A declaration has no checked source signature or is not in this captured revision.
    #[error("missing checked source owner")]
    MissingOwner,
    /// Generated ranges, joined ranges and opaque nested executable owners await their own profiles.
    #[error("unsupported canonical capability: {0}")]
    Unsupported(&'static str),
    /// A test-only native round trip differed from the complete independent cold baseline.
    #[error("native round-trip difference: {0}")]
    BaselineDifference(String),
    /// The selected owner differs from the persisted owner, including an overload/signature change.
    #[error("canonical owner mismatch")]
    WrongOwner,
    /// A semantic body edit invalidated the persisted structural paths.
    #[error("canonical body root changed")]
    ChangedBody,
    /// A malformed or no-longer-present structural path must not select an approximate range.
    #[error("canonical node reference is missing")]
    MissingNode,
    /// Settling the selected owner met a diagnostic that cannot be stored or published: the compiler's own
    /// inconsistency, not a capability the profile lacks.
    #[error("internal compiler error: {0}")]
    DiagnosticValue(#[from] DiagnosticValueFault),
}

/// Activation-owned positions for exactly one source callable; dropping this value releases every native coordinate.
pub(crate) struct SemanticNodeBindings {
    owner: StableDeclarationId,
    syntax: Arc<OwnerSyntax>,
    /// Ownership mode names that a declaration of the owner's module takes, in vocabulary order.
    shadowed_modes: Vec<OwnershipMode>,
}

impl SemanticNodeBindings {
    /// Borrow the checker's early source signature and inventory one selected function, without reading other bodies.
    pub(crate) fn new(checker: &TypeChecker, program: &Program, owner: Span) -> Result<Self, NodeBindingError> {
        Self::with_profile(checker, program, owner, false)
    }

    /// Declaration/default anchors retain checked headers and default expressions, never a statement-body input.
    pub(crate) fn declaration(checker: &TypeChecker, program: &Program, owner: Span) -> Result<Self, NodeBindingError> {
        Self::with_profile(checker, program, owner, true)
    }

    /// Read the checked source identity of an owner that records can represent, without inventorying its syntax.
    pub(crate) fn identity(
        checker: &TypeChecker,
        program: &Program,
        owner: Span,
    ) -> Result<StableDeclarationId, NodeBindingError> {
        Self::source(checker, program, owner).map(|(identity, _)| identity)
    }

    /// Bind the selected profile to the owner's early checked signature and its inventoried syntax.
    fn with_profile(
        checker: &TypeChecker,
        program: &Program,
        owner: Span,
        header_only: bool,
    ) -> Result<Self, NodeBindingError> {
        let (identity, source) = Self::source(checker, program, owner)?;
        let syntax = checker
            .callable_owner_directory(program)
            .syntax(owner, &source, header_only)?;
        Ok(Self {
            owner: identity,
            syntax,
            shadowed_modes: OWNERSHIP_MODES
                .iter()
                .copied()
                .filter(|mode| checker.explicit_ownership_mode(mode.as_str()).is_none())
                .collect(),
        })
    }

    /// Select the authored declaration and the checked identity of one owner, refusing a generated or ambiguous one.
    fn source<'program>(
        checker: &TypeChecker,
        program: &'program Program,
        owner: Span,
    ) -> Result<(StableDeclarationId, OwnerSource<'program>), NodeBindingError> {
        let directory = checker.callable_owner_directory(program);
        if let Some(binding) = checker.declaration_view().method(owner) {
            let member = binding.identity.as_ref().ok_or(NodeBindingError::MissingOwner)?;
            let (declaration, method, slot) = directory.method(program, owner).ok_or(NodeBindingError::MissingOwner)?;
            if method.node.body.is_none()
                || method.span.expansion.is_some()
                || !method.required_features.is_empty()
                || declaration.span.expansion.is_some()
                || !declaration.required_features.is_empty()
                || member.declaration_span != owner
                || member.declaration_name != method.node.name
                || slot.same_name != 1
            {
                return Err(NodeBindingError::Unsupported("ambiguous or generated method owner"));
            }
            let nominal = checker
                .type_info()
                .declarations
                .declaration_identities
                .get(&declaration.span)
                .and_then(|id| StableDeclarationId::from_canonical(id, None, None))
                .ok_or(NodeBindingError::MissingOwner)?;
            let stable = StableDeclarationId::from_canonical(
                member,
                None,
                Some(StableDeclarationContext {
                    owner: nominal,
                    binding_ordinal: 0,
                }),
            )
            .ok_or(NodeBindingError::MissingOwner)?;
            return Ok((stable, OwnerSource::Method(method)));
        }
        let declaration = directory
            .declaration(program, owner)
            .ok_or(NodeBindingError::MissingOwner)?;
        let Declaration::Function(function) = &declaration.node else {
            return Err(NodeBindingError::Unsupported("free-function owner"));
        };
        // A generic owner is checked once against its own binders, so its records are as exact as a plain owner's;
        // each instance is closed later, by lowering.
        if !function.decorators.is_empty()
            || !function.surface_modifiers.is_empty()
            || declaration.span.expansion.is_some()
            || !declaration.required_features.is_empty()
        {
            return Err(NodeBindingError::Unsupported("modified or generated owner"));
        }
        let canonical = checker
            .declaration_view()
            .function(owner)
            .and_then(|binding| binding.identity.as_ref())
            .ok_or(NodeBindingError::MissingOwner)?;
        let owner = checker
            .declaration_view()
            .source_identity(canonical)
            .cloned()
            .ok_or(NodeBindingError::MissingOwner)?;
        Ok((owner, OwnerSource::Function(declaration)))
    }

    /// The checked source identity is available before local checking and is independent of body coordinates.
    pub(crate) fn owner(&self) -> &StableDeclarationId {
        &self.owner
    }

    /// The ownership modes whose names mean something else here. A record's type rows keep the spelling alone, so a
    /// record holds only while the same modes are shadowed.
    pub(super) fn shadowed_modes(&self) -> &[OwnershipMode] {
        &self.shadowed_modes
    }

    /// Pair a direct call's complete expression range with its callee from the checked syntax inventory.
    /// Interpolation and parenthesized ranges can begin before the callee token.
    pub(super) fn direct_call_sites(&self) -> impl Iterator<Item = (Span, Span)> + '_ {
        self.syntax.by_path.iter().filter_map(|(path, callee)| {
            let parent = path.strip_suffix("/node/Call/0/span")?;
            self.syntax
                .by_path
                .get(format!("{parent}/span").as_str())
                .map(|call| (*call, *callee))
        })
    }

    /// The normalized syntax root is semantic data; all coordinates remain in the activation-owned inventory.
    pub(crate) fn root(&self) -> &str {
        &self.syntax.root
    }

    /// Project an exact syntax range. Unverifiable relative offsets and detached/foreign ranges are unsupported.
    pub(crate) fn anchor(&self, span: Span) -> Result<SemanticNodeAnchor<'_>, NodeBindingError> {
        let path = self
            .syntax
            .by_span
            .get(&span)
            .ok_or(NodeBindingError::Unsupported("non-node source range"))?;
        Ok(SemanticNodeAnchor {
            owner: &self.owner,
            root: &self.syntax.root,
            path: path.to_string(),
        })
    }

    /// Rebind only after both the checked owner and normalized body match; never use persisted source coordinates.
    #[cfg(test)]
    pub(crate) fn resolve(&self, anchor: &SemanticNodeAnchor<'_>) -> Result<Span, NodeBindingError> {
        if *anchor.owner != self.owner {
            return Err(NodeBindingError::WrongOwner);
        }
        if anchor.root != self.syntax.root {
            return Err(NodeBindingError::ChangedBody);
        }
        self.span(&anchor.path)
    }

    /// Find the current range of a path of this owner. A record names its owner and root once, in its header, and is
    /// refused there when either changed.
    pub(crate) fn span(&self, path: &str) -> Result<Span, NodeBindingError> {
        self.syntax
            .by_path
            .get(path)
            .copied()
            .ok_or(NodeBindingError::MissingNode)
    }

    /// All positioned nodes used by this exact owner's current syntax; only physical replay consumes this map.
    pub(super) fn physical_nodes(&self) -> &BTreeMap<Arc<str>, Span> {
        &self.syntax.by_path
    }

    /// Give nested references compiler-owned owner context and structural collision ordinals. The caller supplies
    /// only this owner's declarations, not a whole-module scope table; every declaration must have an exact node.
    pub(crate) fn binding_identities<'a>(
        &self,
        declarations: impl IntoIterator<Item = &'a CanonicalSymbolId>,
    ) -> Result<BTreeMap<CanonicalSymbolId, StableDeclarationId>, NodeBindingError> {
        let mut groups = BTreeMap::new();
        for canonical in declarations {
            if !matches!(
                canonical.kind,
                incan_semantics_core::SemanticSourceTargetKind::Local
                    | incan_semantics_core::SemanticSourceTargetKind::Parameter
                    | incan_semantics_core::SemanticSourceTargetKind::Receiver
                    | incan_semantics_core::SemanticSourceTargetKind::GenericBinder
            ) && !crate::closure_body::is_closure(canonical)
            {
                return Err(NodeBindingError::Unsupported("nested declaration kind"));
            }
            if canonical.origin != self.owner.origin {
                return Err(NodeBindingError::Unsupported("foreign lexical binding"));
            }
            let span = Span {
                start: canonical.declaration_span.start,
                end: canonical.declaration_span.end,
                expansion: canonical.declaration_span.expansion,
            };
            let anchor = self.anchor(span)?;
            groups
                .entry((
                    canonical.namespace,
                    canonical.kind.clone(),
                    canonical.declaration_name.clone(),
                ))
                .or_insert_with(BTreeMap::new)
                .insert(anchor.path, canonical);
        }
        let mut identities = BTreeMap::new();
        for declarations in groups.values() {
            for (ordinal, canonical) in declarations.values().enumerate() {
                let binding_ordinal =
                    u32::try_from(ordinal).map_err(|_| NodeBindingError::Unsupported("binding ordinal"))?;
                let context = StableDeclarationContext {
                    owner: self.owner.clone(),
                    binding_ordinal,
                };
                let identity = StableDeclarationId::from_canonical(canonical, None, Some(context))
                    .ok_or(NodeBindingError::MissingOwner)?;
                identities.insert((*canonical).clone(), identity);
            }
        }
        Ok(identities)
    }
}
