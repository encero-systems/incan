//! Frontend canonical identity adapters for settled runtime requirements.
//!
//! Native layout and checked-type traits use the distinct record identity contract in native_checked_identity,
//! which retains package versions and authored file spans absent from this current-compilation locator.

use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, ScopeDiscriminant, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};
use internal_models::{
    StoredVocabularyIdentity, StoredVocabularyNamespace, StoredVocabularyOrigin, StoredVocabularyTarget,
};

/// Capture every canonical identity field; only its fixed expansion digest crosses as bytes.
pub fn capture_native_identity(value: &CanonicalSymbolId) -> Result<StoredVocabularyIdentity, String> {
    let CanonicalSymbolId {
        namespace,
        origin,
        declaration_name,
        kind,
        scope_discriminant,
        declaration_span: HirSourceSpan { start, end, expansion },
    } = value;
    Ok(StoredVocabularyIdentity {
        namespace: match namespace {
            SymbolNamespace::OrdinaryLexical => StoredVocabularyNamespace::OrdinaryLexical,
            SymbolNamespace::Member => StoredVocabularyNamespace::Member,
            SymbolNamespace::ModulePath => StoredVocabularyNamespace::ModulePath,
        },
        origin: match origin {
            SymbolOrigin::Module(path) => StoredVocabularyOrigin::Module(path.clone()),
            SymbolOrigin::Package { library, module_path } => {
                StoredVocabularyOrigin::Package(library.clone(), module_path.clone())
            }
            SymbolOrigin::RustCrate(path) => StoredVocabularyOrigin::RustCrate(path.clone()),
            SymbolOrigin::Builtin => StoredVocabularyOrigin::Builtin,
        },
        declaration_name: declaration_name.clone(),
        kind: capture_kind(kind),
        scope_discriminant: scope_discriminant
            .map(|scope| u64::try_from(scope.0).map_err(|error| error.to_string()))
            .transpose()?,
        span_start: u64::try_from(*start).map_err(|error| error.to_string())?,
        span_end: u64::try_from(*end).map_err(|error| error.to_string())?,
        expansion: expansion.map(Vec::from),
    })
}

/// Restore the exact canonical identity after the receipt model has admitted its concrete fields.
pub fn restore_native_identity(value: StoredVocabularyIdentity) -> Result<CanonicalSymbolId, String> {
    Ok(CanonicalSymbolId {
        namespace: match value.namespace {
            StoredVocabularyNamespace::OrdinaryLexical => SymbolNamespace::OrdinaryLexical,
            StoredVocabularyNamespace::Member => SymbolNamespace::Member,
            StoredVocabularyNamespace::ModulePath => SymbolNamespace::ModulePath,
        },
        origin: match value.origin {
            StoredVocabularyOrigin::Module(path) => SymbolOrigin::Module(path),
            StoredVocabularyOrigin::Package(library, module_path) => SymbolOrigin::Package { library, module_path },
            StoredVocabularyOrigin::RustCrate(path) => SymbolOrigin::RustCrate(path),
            StoredVocabularyOrigin::Builtin => SymbolOrigin::Builtin,
        },
        declaration_name: value.declaration_name,
        kind: restore_kind(value.kind),
        scope_discriminant: value
            .scope_discriminant
            .map(|scope| {
                usize::try_from(scope)
                    .map(ScopeDiscriminant)
                    .map_err(|error| error.to_string())
            })
            .transpose()?,
        declaration_span: HirSourceSpan {
            start: usize::try_from(value.span_start).map_err(|error| error.to_string())?,
            end: usize::try_from(value.span_end).map_err(|error| error.to_string())?,
            expansion: value
                .expansion
                .map(|bytes| {
                    <[u8; 32]>::try_from(bytes).map_err(|_| "invalid cached vocabulary helper expansion".to_owned())
                })
                .transpose()?,
        },
    })
}

/// Preserve every canonical target alternative without flattening its gap payload into a string tag.
fn capture_kind(value: &SemanticSourceTargetKind) -> StoredVocabularyTarget {
    match value {
        SemanticSourceTargetKind::Function => StoredVocabularyTarget::Function,
        SemanticSourceTargetKind::Model => StoredVocabularyTarget::Model,
        SemanticSourceTargetKind::Class => StoredVocabularyTarget::Class,
        SemanticSourceTargetKind::Newtype => StoredVocabularyTarget::Newtype,
        SemanticSourceTargetKind::Rusttype => StoredVocabularyTarget::Rusttype,
        SemanticSourceTargetKind::Enum => StoredVocabularyTarget::Enum,
        SemanticSourceTargetKind::TypeAlias => StoredVocabularyTarget::TypeAlias,
        SemanticSourceTargetKind::Partial => StoredVocabularyTarget::Partial,
        SemanticSourceTargetKind::Variant => StoredVocabularyTarget::Variant,
        SemanticSourceTargetKind::Trait => StoredVocabularyTarget::Trait,
        SemanticSourceTargetKind::Capability => StoredVocabularyTarget::Capability,
        SemanticSourceTargetKind::Field => StoredVocabularyTarget::Field,
        SemanticSourceTargetKind::Method => StoredVocabularyTarget::Method,
        SemanticSourceTargetKind::Property => StoredVocabularyTarget::Property,
        SemanticSourceTargetKind::Const => StoredVocabularyTarget::Const,
        SemanticSourceTargetKind::Static => StoredVocabularyTarget::Static,
        SemanticSourceTargetKind::Local => StoredVocabularyTarget::Local,
        SemanticSourceTargetKind::Parameter => StoredVocabularyTarget::Parameter,
        SemanticSourceTargetKind::Receiver => StoredVocabularyTarget::Receiver,
        SemanticSourceTargetKind::GenericBinder => StoredVocabularyTarget::GenericBinder,
        SemanticSourceTargetKind::Module => StoredVocabularyTarget::Module,
        SemanticSourceTargetKind::RustItem => StoredVocabularyTarget::RustItem,
        SemanticSourceTargetKind::Builtin => StoredVocabularyTarget::Builtin,
        SemanticSourceTargetKind::Other(name) => StoredVocabularyTarget::Other(name.clone()),
    }
}

/// Restore the exact target alternative admitted by the cache model.
fn restore_kind(value: StoredVocabularyTarget) -> SemanticSourceTargetKind {
    match value {
        StoredVocabularyTarget::Function => SemanticSourceTargetKind::Function,
        StoredVocabularyTarget::Model => SemanticSourceTargetKind::Model,
        StoredVocabularyTarget::Class => SemanticSourceTargetKind::Class,
        StoredVocabularyTarget::Newtype => SemanticSourceTargetKind::Newtype,
        StoredVocabularyTarget::Rusttype => SemanticSourceTargetKind::Rusttype,
        StoredVocabularyTarget::Enum => SemanticSourceTargetKind::Enum,
        StoredVocabularyTarget::TypeAlias => SemanticSourceTargetKind::TypeAlias,
        StoredVocabularyTarget::Partial => SemanticSourceTargetKind::Partial,
        StoredVocabularyTarget::Variant => SemanticSourceTargetKind::Variant,
        StoredVocabularyTarget::Trait => SemanticSourceTargetKind::Trait,
        StoredVocabularyTarget::Capability => SemanticSourceTargetKind::Capability,
        StoredVocabularyTarget::Field => SemanticSourceTargetKind::Field,
        StoredVocabularyTarget::Method => SemanticSourceTargetKind::Method,
        StoredVocabularyTarget::Property => SemanticSourceTargetKind::Property,
        StoredVocabularyTarget::Const => SemanticSourceTargetKind::Const,
        StoredVocabularyTarget::Static => SemanticSourceTargetKind::Static,
        StoredVocabularyTarget::Local => SemanticSourceTargetKind::Local,
        StoredVocabularyTarget::Parameter => SemanticSourceTargetKind::Parameter,
        StoredVocabularyTarget::Receiver => SemanticSourceTargetKind::Receiver,
        StoredVocabularyTarget::GenericBinder => SemanticSourceTargetKind::GenericBinder,
        StoredVocabularyTarget::Module => SemanticSourceTargetKind::Module,
        StoredVocabularyTarget::RustItem => SemanticSourceTargetKind::RustItem,
        StoredVocabularyTarget::Builtin => SemanticSourceTargetKind::Builtin,
        StoredVocabularyTarget::Other(name) => SemanticSourceTargetKind::Other(name),
    }
}
