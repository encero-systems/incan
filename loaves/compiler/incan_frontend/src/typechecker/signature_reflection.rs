//! Checked callable descriptions for compile-time reflection.

use serde::{Deserialize, Serialize};

use incan_lang::lang::stdlib;
use incan_semantics_core::stable_identity::{StableDeclarationId, StableDeclarationLocation};
use incan_semantics_core::{
    CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin, substitute_type_parameters,
};
use internal_models_native::library_fact_archive::SignatureDocumentationRead;

use crate::api_metadata::ApiDocstring;
use crate::resolved_type_subst::map_resolved_type_leaves;
use crate::symbols::ResolvedType;
use crate::typechecker::{TypeCheckInfo, TypeChecker};

mod wire;

/// One requested signature projection. The typechecker selects the callable before formatting these fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CheckedSignatureReflection {
    pub(crate) parameters: Vec<ReflectedParameter>,
    pub(crate) returns: ReflectedType,
    pub(crate) receiver: Option<ReflectedReceiver>,
    pub(crate) type_parameters: Vec<String>,
    pub(crate) name: Option<String>,
    pub(crate) identity: Option<String>,
    pub(crate) doc: ReflectedDocumentation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) published_read: Option<SignatureDocumentationRead>,
    /// Logical project module and source owner whose documentation this query consumes.
    pub(crate) source_read: Option<(String, String)>,
}

/// A checked declaration's documentation comes from its source owner or an authenticated publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ReflectedDocumentation {
    /// There is no declaration or it publishes no docstring.
    None,
    /// Read the exact local declaration in the lowering module's current syntax.
    Source(StableDeclarationId),
    /// Checked source metadata or an authenticated publication supplies the parsed docstring.
    Published(ApiDocstring),
}

/// The caller-visible parts of one checked parameter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReflectedParameter {
    pub(crate) name: Option<String>,
    pub(crate) kind: String,
    pub(crate) ty: ReflectedType,
    pub(crate) required: bool,
    pub(crate) mutable: bool,
}

/// A checked type name is ready to display unless it borrows binders from the enclosing generic frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ReflectedType {
    /// The display name of a closed type or a type parameter owned by the reflected declaration.
    Display(String),
    /// The checked type to close against the caller's specialization before generating the description.
    Specialized(IncanType),
}

/// The binding and invocation requirements of a callable with a receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReflectedReceiver {
    pub(crate) source: String,
    pub(crate) access: String,
}

impl TypeCheckInfo {
    /// Exact documentation values materialized by this module's checked signature queries.
    pub fn signature_documentation_reads(&self) -> impl Iterator<Item = &SignatureDocumentationRead> {
        self.expressions
            .signature_reflections
            .values()
            .filter_map(|signature| signature.published_read.as_ref())
    }

    /// Source documentation selectors selected by this module, including restored checked signature queries.
    pub fn source_signature_documentation_reads(&self) -> impl Iterator<Item = &(String, String)> {
        self.expressions
            .signature_reflections
            .values()
            .filter_map(|signature| signature.source_read.as_ref())
    }

    /// Render a checked type for both editor and reflected callable descriptions.
    pub(crate) fn checked_signature_type_name(&self, ty: &ResolvedType) -> String {
        ty.for_source_diagnostic(&self.declarations.named_type_identities, None)
            .to_string()
    }
}

impl TypeChecker {
    /// Select the current local declaration's documentation owner, including the exact method within its enclosing
    /// nominal.
    pub(crate) fn local_signature_documentation_read(&self, identity: &CanonicalSymbolId) -> Option<(String, String)> {
        let path = match &identity.origin {
            SymbolOrigin::Module(path) => path,
            SymbolOrigin::Package { library, module_path }
                if self.symbols.package_identity() == Some(library.as_str()) =>
            {
                module_path
            }
            _ => return None,
        };
        if self.current_module_path.as_deref() != Some(path.as_slice()) {
            return None;
        }
        let stable = self.type_info.declarations.source_identities.get(identity)?;
        let owner = match (&stable.kind, &stable.location) {
            (SemanticSourceTargetKind::Function, _) => stable.declaration_name.clone(),
            (SemanticSourceTargetKind::Method, StableDeclarationLocation::Nested { owner, .. }) => {
                format!(
                    "method:{}:{}:{}",
                    owner.kind.as_str(),
                    owner.declaration_name,
                    stable.declaration_name
                )
            }
            _ => return None,
        };
        let module = if path.is_empty() { ".".into() } else { path.join("/") };
        Some((module, owner))
    }

    /// Specialize an erased view against its active binders before selecting an already-checked display spelling. A
    /// declaration's alias spelling is presentation only; open caller types retain semantic specialization instead of
    /// freezing an unresolved binder into a display string.
    pub(crate) fn reflected_type(
        &self,
        ty: &ResolvedType,
        specialize: bool,
        surface_name: Option<&str>,
    ) -> ReflectedType {
        if specialize {
            let bound = map_resolved_type_leaves(ty, &|leaf| {
                self.active_type_param_name(leaf)
                    .map(|name| ResolvedType::TypeVar(name.to_owned()))
            });
            let checked = self.type_info.semantic_type(&bound);
            if substitute_type_parameters(&checked, &[], &[]).is_err() {
                return ReflectedType::Specialized(checked);
            }
        }
        ReflectedType::Display(
            surface_name.map_or_else(|| self.type_info.checked_signature_type_name(ty), str::to_owned),
        )
    }

    /// Recognize the published standard metadata carriers through canonical nominal identity.
    pub(crate) fn is_signature_reflection_type(&self, ty: &ResolvedType) -> bool {
        let name = match ty {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => name,
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => return self.is_signature_reflection_type(inner),
            _ => return false,
        };
        let scope = self.checked_nominal_type_identities();
        self.type_info
            .declarations
            .body_ir_native_type_identities
            .get(name)
            .or_else(|| scope.get(name))
            .is_some_and(|identity| {
                stdlib::signature::CARRIERS.contains(&identity.declaration_name.as_str())
                    && matches!(&identity.origin, SymbolOrigin::Package { library, module_path }
                        if library == stdlib::STDLIB_PRIMITIVES_LOAF
                            && module_path.as_slice() == stdlib::PRIMITIVE_REFLECTION_MODULE)
            })
    }
}
