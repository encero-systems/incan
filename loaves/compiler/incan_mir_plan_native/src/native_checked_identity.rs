//! Exact canonical identities owned by native record types, preserving package versions and authored file spans.

use crate::record_types::{
    CanonicalSymbolId, DeclarationKind, HirSourceSpan, PackageIdentity, SymbolNamespace, SymbolOrigin,
};
use internal_models::{
    NativeRecordIdentity, NativeRecordOrigin, NativeRecordSpan, StoredVocabularyNamespace, StoredVocabularyTarget,
};

/// Capture every record identity field explicitly; no frontend locator conversion may discard package or file facts.
pub fn capture_native_record_identity(value: &CanonicalSymbolId) -> Result<NativeRecordIdentity, String> {
    let CanonicalSymbolId {
        namespace,
        origin,
        declaration_name,
        kind,
        scope_discriminant,
        declaration_span:
            HirSourceSpan {
                file,
                start,
                end,
                expansion,
            },
    } = value;
    Ok(NativeRecordIdentity {
        namespace: match namespace {
            SymbolNamespace::OrdinaryLexical => StoredVocabularyNamespace::OrdinaryLexical,
            SymbolNamespace::Member => StoredVocabularyNamespace::Member,
            SymbolNamespace::ModulePath => StoredVocabularyNamespace::ModulePath,
        },
        origin: match origin {
            SymbolOrigin::Module(path) => NativeRecordOrigin::Module(path.clone()),
            SymbolOrigin::Package(PackageIdentity { name, version }, path) => {
                NativeRecordOrigin::Package(name.clone(), version.clone(), path.clone())
            }
            SymbolOrigin::RustCrate(path) => NativeRecordOrigin::RustCrate(path.clone()),
            SymbolOrigin::Builtin => NativeRecordOrigin::Builtin,
        },
        declaration_name: declaration_name.clone(),
        kind: capture_kind(kind),
        scope_discriminant: *scope_discriminant,
        declaration_span: NativeRecordSpan {
            file: file.clone(),
            start: *start,
            end: *end,
            expansion: expansion.clone(),
        },
    })
}

/// Move the complete selected record identity back without normalizing its package, file or signed span facts.
pub fn restore_native_record_identity(value: NativeRecordIdentity) -> Result<CanonicalSymbolId, String> {
    Ok(CanonicalSymbolId {
        namespace: match value.namespace {
            StoredVocabularyNamespace::OrdinaryLexical => SymbolNamespace::OrdinaryLexical,
            StoredVocabularyNamespace::Member => SymbolNamespace::Member,
            StoredVocabularyNamespace::ModulePath => SymbolNamespace::ModulePath,
        },
        origin: match value.origin {
            NativeRecordOrigin::Module(path) => SymbolOrigin::Module(path),
            NativeRecordOrigin::Package(name, version, path) => {
                SymbolOrigin::Package(PackageIdentity { name, version }, path)
            }
            NativeRecordOrigin::RustCrate(path) => SymbolOrigin::RustCrate(path),
            NativeRecordOrigin::Builtin => SymbolOrigin::Builtin,
        },
        declaration_name: value.declaration_name,
        kind: restore_kind(value.kind),
        scope_discriminant: value.scope_discriminant,
        declaration_span: HirSourceSpan {
            file: value.declaration_span.file,
            start: value.declaration_span.start,
            end: value.declaration_span.end,
            expansion: value.declaration_span.expansion,
        },
    })
}

/// Reuse the complete declared target vocabulary while retaining the record type's own identity contract.
fn capture_kind(value: &DeclarationKind) -> StoredVocabularyTarget {
    match value {
        DeclarationKind::Function => StoredVocabularyTarget::Function,
        DeclarationKind::Model => StoredVocabularyTarget::Model,
        DeclarationKind::Class => StoredVocabularyTarget::Class,
        DeclarationKind::Newtype => StoredVocabularyTarget::Newtype,
        DeclarationKind::Rusttype => StoredVocabularyTarget::Rusttype,
        DeclarationKind::Enum => StoredVocabularyTarget::Enum,
        DeclarationKind::TypeAlias => StoredVocabularyTarget::TypeAlias,
        DeclarationKind::Partial => StoredVocabularyTarget::Partial,
        DeclarationKind::Variant => StoredVocabularyTarget::Variant,
        DeclarationKind::Trait => StoredVocabularyTarget::Trait,
        DeclarationKind::Capability => StoredVocabularyTarget::Capability,
        DeclarationKind::Field => StoredVocabularyTarget::Field,
        DeclarationKind::Method => StoredVocabularyTarget::Method,
        DeclarationKind::Property => StoredVocabularyTarget::Property,
        DeclarationKind::Const => StoredVocabularyTarget::Const,
        DeclarationKind::Static => StoredVocabularyTarget::Static,
        DeclarationKind::Local => StoredVocabularyTarget::Local,
        DeclarationKind::Parameter => StoredVocabularyTarget::Parameter,
        DeclarationKind::Receiver => StoredVocabularyTarget::Receiver,
        DeclarationKind::GenericBinder => StoredVocabularyTarget::GenericBinder,
        DeclarationKind::Module => StoredVocabularyTarget::Module,
        DeclarationKind::RustItem => StoredVocabularyTarget::RustItem,
        DeclarationKind::Builtin => StoredVocabularyTarget::Builtin,
        DeclarationKind::Other(name) => StoredVocabularyTarget::Other(name.clone()),
    }
}

/// Restore the exact record target alternative, including a named unsupported target.
fn restore_kind(value: StoredVocabularyTarget) -> DeclarationKind {
    match value {
        StoredVocabularyTarget::Function => DeclarationKind::Function,
        StoredVocabularyTarget::Model => DeclarationKind::Model,
        StoredVocabularyTarget::Class => DeclarationKind::Class,
        StoredVocabularyTarget::Newtype => DeclarationKind::Newtype,
        StoredVocabularyTarget::Rusttype => DeclarationKind::Rusttype,
        StoredVocabularyTarget::Enum => DeclarationKind::Enum,
        StoredVocabularyTarget::TypeAlias => DeclarationKind::TypeAlias,
        StoredVocabularyTarget::Partial => DeclarationKind::Partial,
        StoredVocabularyTarget::Variant => DeclarationKind::Variant,
        StoredVocabularyTarget::Trait => DeclarationKind::Trait,
        StoredVocabularyTarget::Capability => DeclarationKind::Capability,
        StoredVocabularyTarget::Field => DeclarationKind::Field,
        StoredVocabularyTarget::Method => DeclarationKind::Method,
        StoredVocabularyTarget::Property => DeclarationKind::Property,
        StoredVocabularyTarget::Const => DeclarationKind::Const,
        StoredVocabularyTarget::Static => DeclarationKind::Static,
        StoredVocabularyTarget::Local => DeclarationKind::Local,
        StoredVocabularyTarget::Parameter => DeclarationKind::Parameter,
        StoredVocabularyTarget::Receiver => DeclarationKind::Receiver,
        StoredVocabularyTarget::GenericBinder => DeclarationKind::GenericBinder,
        StoredVocabularyTarget::Module => DeclarationKind::Module,
        StoredVocabularyTarget::RustItem => DeclarationKind::RustItem,
        StoredVocabularyTarget::Builtin => DeclarationKind::Builtin,
        StoredVocabularyTarget::Other(name) => DeclarationKind::Other(name),
    }
}
