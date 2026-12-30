//! Checked public API metadata extraction for RFC 048.
//!
//! This module builds a JSON-ready model from parsed and typechecked Incan semantics. It deliberately reuses the
//! manifest type vocabulary instead of stringifying checked types, so package artifacts, CLI output, and later docs
//! tooling can share one structural representation.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ast::{
    CallArg, ClassDecl, Declaration, Decorator, DecoratorArg, DecoratorArgValue, DictEntry, EnumDecl, Expr, FieldDecl,
    FunctionDecl, ImportDecl, ImportItem, ImportKind, ListEntry, MethodAliasDecl, MethodDecl, MethodPartialDecl,
    ModelDecl, NewtypeDecl, Program, Span, Spanned, Statement, TraitDecl, TypeAliasDecl, Visibility,
};
use crate::decorator_resolution;
use crate::diagnostics::CompileError;
use crate::library_exports::{
    CheckedClassExport, CheckedConstExport, CheckedEnumExport, CheckedExportKind, CheckedExportProjection,
    CheckedField, CheckedFunctionExport, CheckedMethod, CheckedModelExport, CheckedNamedExport, CheckedNewtypeExport,
    CheckedPartialExport, CheckedProperty, CheckedTraitExport, CheckedTypeAliasExport, CheckedTypeParam,
    collect_checked_public_exports,
};
use crate::library_manifest::ParameterDefaults;
use crate::library_manifest::{
    CanonicalIdentityExport, ClassExport, EnumExport, EnumValueExport, EnumValueTypeExport, EnumVariantAliasExport,
    EnumVariantExport, FieldExport, FieldRequirementExport, FunctionExport, MethodExport, ModelExport,
    NewtypeConstraintExport, NewtypeExport, ParamExport, PartialExport, PartialPresetExport, PartialTargetKindExport,
    PropertyExport, ReceiverExport, TraitExport, TypeAliasExport, TypeBoundExport, TypeParamExport, TypeRef,
    param_default_from_checked, type_bound_from_checked as type_bound, type_ref_from_resolved,
};
use crate::module::canonicalize_source_module_segments;
use crate::typechecker::{ConstValue, TypeChecker};
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

mod checked_collection;
mod declaration_builders;
mod decorator_metadata;
mod docstrings;
pub(crate) use docstrings::parse_docstring;
mod documentation;
mod documentation_transport;
mod export_conversion;
mod member_metadata;
mod native_source_docs;
mod partial_defaults;
mod public_namespaces;
mod type_names;

use crate::ownership_metadata::StoredBorrows;
pub(crate) use checked_collection::collect_checked_namespace_api;
pub use checked_collection::{checked_program_entry, collect_checked_api_alias_metadata, collect_checked_api_metadata};
use declaration_builders::{
    api_class, api_const, api_enum, api_function, api_model, api_newtype, api_partial, api_trait, api_type_alias,
    checked_api_aliases_for_declaration, checked_api_ownership,
};
pub(crate) use decorator_metadata::function_docstring;
use decorator_metadata::{decorators_metadata, safe_value_from_const};
pub use docstrings::validate_checked_api_docstrings;
use docstrings::{anchor, joined_non_empty, parse_return_section, push_entry_line, push_prose_line, source_span};
pub use documentation::{ApiDocumentation, ApiDocumentationError};
pub use export_conversion::{
    class_export_from_api, enum_export_from_api, function_export_from_api, function_export_from_api_projected,
    method_export_from_api, model_export_from_api, newtype_export_from_api, partial_export_from_api,
    trait_export_from_api,
};
use member_metadata::{canonical_identity_export, field, fields_in_source_order, methods, properties, type_params};
pub use native_source_docs::native_documentation_spans;
pub use partial_defaults::{manifest_partial_with_target_defaults, partial_export_with_target_defaults};
pub(crate) use public_namespaces::{
    PACKAGE_ROOT_MODULE, api_alias_target_coordinates, checked_api_public_namespaces, is_package_root_module,
    resolve_api_alias_target,
};
pub use public_namespaces::{
    api_declaration_public_name, checked_api_declaration_is_public_namespace_member,
    checked_api_modules_for_public_namespace, checked_api_public_module_paths, checked_api_public_namespace,
    materialize_api_alias_projections, materialize_checked_api_public_namespaces,
    validate_checked_api_public_namespaces,
};
use public_namespaces::{callable_from_function, checked_kind, public};
pub use type_names::present_checked_api_type_names;

/// Schema version of checked API metadata packages and modules.
///
/// Version 2 adds the `mut` marker: `is_mut` on a callable parameter and the `MutParam` type reference inside a
/// function type (#1790).
pub const CHECKED_API_METADATA_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckedApiMetadataPackage {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<CheckedApiPackageIdentity>,
    pub modules: Vec<CheckedApiMetadata>,
    /// Materialized public namespace projection consumed at package boundaries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub public_namespaces: Vec<CheckedApiPublicNamespace>,
}

/// One public package namespace materialized by the producer from its checked source-module graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedApiPublicNamespace {
    pub path: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<CheckedApiPublicNamespaceMember>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_modules: Vec<String>,
}

/// One declaration exposed through a materialized public package namespace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedApiPublicNamespaceMember {
    pub name: String,
    /// Exact producer-local module path followed by the declaration name.
    pub source_path: Vec<String>,
}

/// Failure while materializing or validating one checked package's public namespace graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckedApiPublicNamespaceError {
    DuplicateSourceModule { module_path: Vec<String> },
    MissingMaterializedNamespace { module_path: Vec<String> },
    SerializedProjectionMismatch,
}

impl fmt::Display for CheckedApiPublicNamespaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateSourceModule { module_path } => write!(
                formatter,
                "multiple source files resolve to checked module `{}`",
                module_path.join(".")
            ),
            Self::MissingMaterializedNamespace { module_path } => write!(
                formatter,
                "checked module `{}` is missing from its materialized public namespace graph",
                module_path.join(".")
            ),
            Self::SerializedProjectionMismatch => {
                formatter.write_str("serialized public namespace projection does not match checked API modules")
            }
        }
    }
}

impl std::error::Error for CheckedApiPublicNamespaceError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedApiPackageIdentity {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckedApiMetadata {
    pub schema_version: u32,
    /// Exact module-owned RFC 024 derive membership; names resolve in this module's checked declarations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derivable_traits: Vec<String>,
    pub module_path: Vec<String>,
    pub declarations: Vec<ApiDeclaration>,
}

/// Source coordinates and generated declaration identity retained by checked API publication.
pub use incan_semantics_core::HirSourceSpan as SourceSpan;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceAnchor {
    pub id: String,
    pub span: SourceSpan,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApiDeclaration {
    Function(ApiFunction),
    Model(ApiModel),
    Class(ApiClass),
    Trait(ApiTrait),
    Enum(ApiEnum),
    Newtype(ApiNewtype),
    TypeAlias(ApiTypeAlias),
    Const(ApiConst),
    Static(ApiStatic),
    Alias(ApiAlias),
    Partial(ApiPartial),
}

impl ApiDeclaration {
    /// The declaration's source spelling.
    pub fn name(&self) -> &str {
        match self {
            Self::Function(item) => &item.name,
            Self::Model(item) => &item.name,
            Self::Class(item) => &item.name,
            Self::Trait(item) => &item.name,
            Self::Enum(item) => &item.name,
            Self::Newtype(item) => &item.name,
            Self::TypeAlias(item) => &item.name,
            Self::Const(item) => &item.name,
            Self::Static(item) => &item.name,
            Self::Alias(item) => &item.name,
            Self::Partial(item) => &item.name,
        }
    }

    /// Where the declaration is declared: the span its canonical identity carries.
    pub fn anchor_span(&self) -> SourceSpan {
        match self {
            Self::Function(item) => item.anchor.span,
            Self::Model(item) => item.anchor.span,
            Self::Class(item) => item.anchor.span,
            Self::Trait(item) => item.anchor.span,
            Self::Enum(item) => item.anchor.span,
            Self::Newtype(item) => item.anchor.span,
            Self::TypeAlias(item) => item.anchor.span,
            Self::Const(item) => item.anchor.span,
            Self::Static(item) => item.anchor.span,
            Self::Alias(item) => item.anchor.span,
            Self::Partial(item) => item.anchor.span,
        }
    }

    /// Drop what only the checker reads of a nominal declaration: what its values store and the derives it provides.
    pub(crate) fn drop_checker_facts(&mut self) {
        let (stored, derives, complete) = match self {
            Self::Model(item) => (
                &mut item.stored_borrows,
                &mut item.builtin_derives,
                &mut item.derive_list_complete,
            ),
            Self::Class(item) => (
                &mut item.stored_borrows,
                &mut item.builtin_derives,
                &mut item.derive_list_complete,
            ),
            Self::Enum(item) => (
                &mut item.stored_borrows,
                &mut item.builtin_derives,
                &mut item.derive_list_complete,
            ),
            Self::Newtype(item) => {
                item.automatic_derives_listed = false;
                (
                    &mut item.stored_borrows,
                    &mut item.builtin_derives,
                    &mut item.derive_list_complete,
                )
            }
            _ => return,
        };
        *stored = None;
        derives.clear();
        *complete = false;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiFunction {
    /// Stable source declaration identity produced by the checker, independent of source positions or aliases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_identity: Option<String>,
    /// Checked input dependency of a returned callable.
    #[serde(
        default,
        skip_serializing_if = "incan_semantics_core::body_ir::CallableResultDependency::is_unknown"
    )]
    pub result_dependency: incan_semantics_core::body_ir::CallableResultDependency,
    /// Explicit checked ownership and result-source metadata, retained through API projections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership: Option<crate::library_manifest::ownership::OwnershipExport>,
    pub name: String,
    pub anchor: SourceAnchor,
    pub docstring: Option<String>,
    /// Parsed structured docstring sections, when a docstring is present.
    pub docstring_sections: Option<ApiDocstring>,
    pub decorators: Vec<DecoratorMetadata>,
    pub type_params: Vec<TypeParamExport>,
    pub params: Vec<ParamExport>,
    pub return_type: TypeRef,
    pub is_async: bool,
    /// Authored alias-bearing spelling of the return type, retained only for presentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_surface_type_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiModel {
    pub name: String,
    pub anchor: SourceAnchor,
    pub docstring: Option<String>,
    /// Parsed structured docstring sections, when a docstring is present.
    pub docstring_sections: Option<ApiDocstring>,
    pub decorators: Vec<DecoratorMetadata>,
    pub type_params: Vec<TypeParamExport>,
    pub traits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trait_adoptions: Vec<TypeBoundExport>,
    pub derives: Vec<String>,
    /// Whether its values hold a borrow, private storage included. `None` before the declaring module is checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_borrows: Option<StoredBorrows>,
    /// Every builtin derive this declaration provides, as its own module resolved them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub builtin_derives: Vec<String>,
    /// Whether an unlisted builtin derive is known to be absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub derive_list_complete: bool,
    pub fields: Vec<FieldExport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<ApiProperty>,
    pub methods: Vec<ApiMethod>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiClass {
    pub name: String,
    pub anchor: SourceAnchor,
    pub docstring: Option<String>,
    /// Parsed structured docstring sections, when a docstring is present.
    pub docstring_sections: Option<ApiDocstring>,
    pub decorators: Vec<DecoratorMetadata>,
    pub type_params: Vec<TypeParamExport>,
    pub extends: Option<String>,
    pub traits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trait_adoptions: Vec<TypeBoundExport>,
    pub derives: Vec<String>,
    /// Whether its values hold a borrow, private storage included. `None` before the declaring module is checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_borrows: Option<StoredBorrows>,
    /// Every builtin derive this declaration provides, as its own module resolved them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub builtin_derives: Vec<String>,
    /// Whether an unlisted builtin derive is known to be absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub derive_list_complete: bool,
    pub fields: Vec<FieldExport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<ApiProperty>,
    pub methods: Vec<ApiMethod>,
}

/// Public computed-property metadata in checked API output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiProperty {
    /// Producer-checked immutable receiver and result-source contract, keyed by this property declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership: Option<crate::library_manifest::ownership::OwnershipExport>,
    pub name: String,
    /// Canonical member declaration identity, absent only for legacy or non-package metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<CanonicalIdentityExport>,
    pub return_type: TypeRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiTrait {
    pub name: String,
    pub anchor: SourceAnchor,
    pub docstring: Option<String>,
    /// Parsed structured docstring sections, when a docstring is present.
    pub docstring_sections: Option<ApiDocstring>,
    pub decorators: Vec<DecoratorMetadata>,
    pub type_params: Vec<TypeParamExport>,
    pub supertraits: Vec<TypeBoundExport>,
    pub requires: Vec<FieldExport>,
    /// Computed property requirements and their checked result contracts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<ApiProperty>,
    pub methods: Vec<ApiMethod>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiEnum {
    pub name: String,
    pub anchor: SourceAnchor,
    pub docstring: Option<String>,
    /// Parsed structured docstring sections, when a docstring is present.
    pub docstring_sections: Option<ApiDocstring>,
    pub decorators: Vec<DecoratorMetadata>,
    pub type_params: Vec<TypeParamExport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub traits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trait_adoptions: Vec<TypeBoundExport>,
    pub value_type: Option<EnumValueTypeExport>,
    pub variants: Vec<ApiEnumVariant>,
    pub variant_aliases: Vec<ApiEnumVariantAlias>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<ApiMethod>,
    pub derives: Vec<String>,
    /// Whether its values hold a borrow, private storage included. `None` before the declaring module is checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_borrows: Option<StoredBorrows>,
    /// Every builtin derive this declaration provides, as its own module resolved them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub builtin_derives: Vec<String>,
    /// Whether an unlisted builtin derive is known to be absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub derive_list_complete: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiEnumVariant {
    pub name: String,
    /// Canonical variant declaration identity, absent only for legacy or non-package metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<CanonicalIdentityExport>,
    pub fields: Vec<TypeRef>,
    pub value: Option<EnumValueExport>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiEnumVariantAlias {
    pub name: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiNewtype {
    pub name: String,
    pub anchor: SourceAnchor,
    pub docstring: Option<String>,
    /// Parsed structured docstring sections, when a docstring is present.
    pub docstring_sections: Option<ApiDocstring>,
    pub decorators: Vec<DecoratorMetadata>,
    pub type_params: Vec<TypeParamExport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub traits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trait_adoptions: Vec<TypeBoundExport>,
    /// Source-level `@derive(...)` names declared by this newtype.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derives: Vec<String>,
    /// Whether its values hold a borrow, private storage included. `None` before the declaring module is checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_borrows: Option<StoredBorrows>,
    /// Every builtin derive this declaration provides, as its own module resolved them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub builtin_derives: Vec<String>,
    /// Whether an unlisted builtin derive is known to be absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub derive_list_complete: bool,
    /// Whether `builtin_derives` also lists the derives that the compiler adds.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automatic_derives_listed: bool,
    pub is_rusttype: bool,
    pub underlying: TypeRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_constructor: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<NewtypeConstraintExport>,
    #[serde(default = "default_newtype_implicit_coercion")]
    pub implicit_coercion_enabled: bool,
    pub methods: Vec<ApiMethod>,
}

/// Preserve the pre-field API metadata behavior when older payloads omit the coercion flag.
fn default_newtype_implicit_coercion() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiTypeAlias {
    pub name: String,
    pub anchor: SourceAnchor,
    pub type_alias: TypeAliasExport,
    /// Authored alias-bearing spelling of the target, retained only for presentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_surface_type_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiConst {
    pub name: String,
    pub anchor: SourceAnchor,
    pub ty: TypeRef,
    pub value: Option<SafeMetadataValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiStatic {
    pub name: String,
    pub anchor: SourceAnchor,
    pub ty: TypeRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiAlias {
    pub name: String,
    pub anchor: SourceAnchor,
    pub target_path: Vec<String>,
    /// Whether the source import or alias explicitly participates in the package's public API.
    #[serde(default)]
    pub is_public: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_function: Option<ApiProjectedFunction>,
    /// Checked nominal target or normalized concrete transparent-alias target retained by a public type re-export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_type: Option<TypeRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiPartial {
    pub name: String,
    pub anchor: SourceAnchor,
    pub target_path: Vec<String>,
    pub target_kind: PartialTargetKindExport,
    pub presets: Vec<PartialPresetExport>,
    pub type_params: Vec<TypeParamExport>,
    pub params: Vec<ParamExport>,
    pub return_type: TypeRef,
    pub is_async: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiMethod {
    /// Checked read-time applications, using identities from the provider's source scope.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_decorators: Vec<crate::library_manifest::MethodReadDecoratorExport>,
    /// Explicit checked ownership and result-source metadata, retained through API projections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership: Option<crate::library_manifest::ownership::OwnershipExport>,
    pub name: String,
    /// Canonical member declaration identity, distinct for same-name overloads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<CanonicalIdentityExport>,
    /// Source-level method visibility (#2570); API metadata that omits it keeps the method public.
    #[serde(
        default,
        skip_serializing_if = "crate::library_manifest::MemberVisibilityExport::is_public"
    )]
    pub visibility: crate::library_manifest::MemberVisibilityExport,
    /// Canonical method targeted by this same-type alias, when this entry projects an alias rather than a body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_of: Option<String>,
    pub anchor: SourceAnchor,
    pub docstring: Option<String>,
    /// Parsed structured docstring sections, when a docstring is present.
    pub docstring_sections: Option<ApiDocstring>,
    pub decorators: Vec<DecoratorMetadata>,
    pub type_params: Vec<TypeParamExport>,
    /// Callable-local default requirements on the enclosing trait's binders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owner_type_param_bounds: Vec<TypeParamExport>,
    pub receiver: Option<ReceiverExport>,
    pub params: Vec<ParamExport>,
    pub return_type: TypeRef,
    pub is_async: bool,
    pub has_body: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_private: Option<crate::library_manifest::MadePrivateExport>,
    /// Authored alias-bearing spelling of the return type, retained only for presentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_surface_type_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecoratorMetadata {
    pub path: Vec<String>,
    pub source_name: String,
    pub anchor: SourceSpan,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_args: Vec<TypeRef>,
    pub args: Vec<DecoratorArgMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decorated_callable: Option<ApiCallableMetadata>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiProjectedFunction {
    pub source_path: Vec<String>,
    pub callable: ApiCallableMetadata,
    pub decorators: Vec<DecoratorMetadata>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiCallableMetadata {
    /// Checked input dependency of a returned callable.
    #[serde(
        default,
        skip_serializing_if = "incan_semantics_core::body_ir::CallableResultDependency::is_unknown"
    )]
    pub result_dependency: incan_semantics_core::body_ir::CallableResultDependency,
    /// Explicit checked ownership and result-source metadata, retained through API projections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership: Option<crate::library_manifest::ownership::OwnershipExport>,
    pub name: String,
    pub anchor: SourceAnchor,
    pub type_params: Vec<TypeParamExport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver: Option<ReceiverExport>,
    pub params: Vec<ParamExport>,
    pub return_type: TypeRef,
    pub is_async: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecoratorArgMetadata {
    Positional { value: DecoratorValue },
    Named { name: String, value: DecoratorValue },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecoratorValue {
    Literal {
        value: SafeMetadataValue,
    },
    ConstRef {
        name: String,
        value: Option<SafeMetadataValue>,
    },
    SymbolRef {
        path: Vec<String>,
    },
    List {
        items: Vec<DecoratorValue>,
    },
    Dict {
        entries: Vec<DecoratorDictEntry>,
    },
    Call {
        callee: Vec<String>,
        type_args: Vec<TypeRef>,
        args: Vec<DecoratorCallArgMetadata>,
    },
    Type {
        ty: TypeRef,
    },
    Unsupported {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecoratorDictEntry {
    pub key: DecoratorValue,
    pub value: DecoratorValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecoratorCallArgMetadata {
    Positional { value: DecoratorValue },
    Named { name: String, value: DecoratorValue },
    PositionalUnpack { value: DecoratorValue },
    KeywordUnpack { value: DecoratorValue },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SafeMetadataValue {
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    Bytes(Vec<u8>),
    None,
}

/// Parsed Incan docstring sections attached to a checked API declaration or method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiDocstring {
    /// Free-form summary text before the first recognized section heading.
    pub summary: Option<String>,
    /// Documented callable parameters from `Args:` or `Parameters:`.
    pub params: Vec<ApiDocstringEntry>,
    /// Documented return section from `Returns:`.
    pub returns: Option<ApiDocstringReturn>,
    /// Documented model, class, or trait fields from `Fields:`.
    pub fields: Vec<ApiDocstringEntry>,
    /// Documented public aliases from `Aliases:`.
    pub aliases: Vec<ApiDocstringEntry>,
    /// Documented decorators from `Decorators:`.
    pub decorators: Vec<ApiDocstringEntry>,
}

/// One named docstring entry from a mechanically checkable section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiDocstringEntry {
    /// The documented parameter, field, alias, or decorator name.
    pub name: String,
    /// Human-readable prose associated with the documented name.
    pub description: String,
}

/// Parsed return documentation, optionally carrying an authored type spelling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiDocstringReturn {
    /// Optional type spelling from a `Returns:` line of the form `type: description`.
    pub ty: Option<String>,
    /// Human-readable return prose.
    pub description: String,
}

/// One actionable docstring drift diagnostic associated with a metadata module.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiDocstringDiagnostic {
    /// Logical module path for the declaration that emitted the diagnostic.
    pub module_path: Vec<String>,
    /// Source diagnostic anchored to the declaration or method span.
    pub error: CompileError,
}

#[derive(Debug)]
struct ApiAliasProjectionRequest {
    path: Vec<String>,
    /// The declaration path the alias's target names, resolved against the module that declares the alias.
    target_path: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocstringSection {
    Summary,
    Unstructured,
    Params,
    Returns,
    Fields,
    Aliases,
    Decorators,
}

impl DocstringSection {
    /// Map a docstring section heading to its parser state.
    fn from_heading(line: &str) -> Option<Self> {
        match line {
            "Args:" | "Parameters:" => Some(Self::Params),
            "Example:" => Some(Self::Unstructured),
            "Returns:" => Some(Self::Returns),
            "Fields:" => Some(Self::Fields),
            "Aliases:" => Some(Self::Aliases),
            "Decorators:" => Some(Self::Decorators),
            _ => None,
        }
    }
}

#[derive(Default)]
struct DocstringBuilder {
    summary_lines: Vec<String>,
    params: Vec<ApiDocstringEntry>,
    returns: Vec<String>,
    fields: Vec<ApiDocstringEntry>,
    aliases: Vec<ApiDocstringEntry>,
    decorators: Vec<ApiDocstringEntry>,
}

impl DocstringBuilder {
    /// Add a normalized docstring line to the active section.
    fn push_line(&mut self, section: DocstringSection, line: &str) {
        match section {
            DocstringSection::Summary => push_prose_line(&mut self.summary_lines, line),
            DocstringSection::Unstructured => {}
            DocstringSection::Params => push_entry_line(&mut self.params, line),
            DocstringSection::Returns => push_prose_line(&mut self.returns, line),
            DocstringSection::Fields => push_entry_line(&mut self.fields, line),
            DocstringSection::Aliases => push_entry_line(&mut self.aliases, line),
            DocstringSection::Decorators => push_entry_line(&mut self.decorators, line),
        }
    }

    /// Build the completed structured docstring from accumulated lines.
    fn finish(self) -> ApiDocstring {
        ApiDocstring {
            summary: joined_non_empty(self.summary_lines),
            params: self.params,
            returns: parse_return_section(self.returns),
            fields: self.fields,
            aliases: self.aliases,
            decorators: self.decorators,
        }
    }
}

struct CallableDocFacts<'a> {
    params: &'a [ParamExport],
    return_type: &'a TypeRef,
    checked: &'a crate::typechecker::TypeCheckInfo,
    decorators: &'a [DecoratorMetadata],
    aliases: Vec<&'a str>,
}

struct TypeDocFacts<'a> {
    fields: &'a [FieldExport],
    decorators: &'a [DecoratorMetadata],
    aliases: Vec<&'a str>,
}

struct DeclarationDocFacts<'a> {
    decorators: &'a [DecoratorMetadata],
    aliases: Vec<&'a str>,
}

#[cfg(test)]
mod tests;
