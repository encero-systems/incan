//! Read source reflection from the checked callable API, shared by fresh and restored consumers.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::NamespaceMemberIdentities;
use crate::api_metadata::{ApiDeclaration, ApiDocstring, CheckedApiMetadata};
use crate::typechecker::{TypeChecker, dependency_interface::ModuleDependencyInterface};
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

/// An immutable lookup of existing checked API facts; it has no second stored projection.
#[derive(Clone, Debug)]
pub(crate) struct SourceCallableMetadata {
    pub(crate) identity: String,
    pub(crate) module: String,
    pub(crate) owner: String,
    pub(crate) doc: Option<ApiDocstring>,
    pub(crate) type_parameters: Vec<String>,
}

/// Index existing callable records once when admitting a namespace; consumers share their lookup handles.
/// The stored API is the only documentation owner, and its source identity was produced by the declaration checker.
pub(super) fn from_api(
    api: &CheckedApiMetadata,
    identities: &BTreeMap<String, CanonicalSymbolId>,
    members: &BTreeMap<String, NamespaceMemberIdentities>,
) -> BTreeMap<CanonicalSymbolId, Arc<SourceCallableMetadata>> {
    let module = if api.module_path.is_empty() {
        ".".into()
    } else {
        api.module_path.join("/")
    };
    let mut result = BTreeMap::new();
    for (declaration, key) in api
        .declarations
        .iter()
        .zip(super::declaration_identity_keys(&api.declarations))
    {
        let methods = match declaration {
            ApiDeclaration::Function(function) => {
                if let (Some(canonical), Some(identity)) = (identities.get(&key), &function.source_identity) {
                    result.insert(
                        canonical.clone(),
                        Arc::new(SourceCallableMetadata {
                            identity: identity.clone(),
                            module: module.clone(),
                            owner: function.name.clone(),
                            doc: function.docstring_sections.clone(),
                            type_parameters: function
                                .type_params
                                .iter()
                                .map(|parameter| parameter.name.clone())
                                .collect(),
                        }),
                    );
                }
                continue;
            }
            ApiDeclaration::Model(owner) => &owner.methods,
            ApiDeclaration::Class(owner) => &owner.methods,
            ApiDeclaration::Enum(owner) => &owner.methods,
            ApiDeclaration::Newtype(owner) => &owner.methods,
            ApiDeclaration::Trait(owner) => &owner.methods,
            _ => continue,
        };
        let Some(owner) = identities.get(&key) else { continue };
        let Some(declared) = members.get(declaration.name()) else {
            continue;
        };
        let keys = declared
            .method_keys
            .iter()
            .map(|(key, value)| (key, value))
            .collect::<BTreeMap<_, _>>();
        for method in methods {
            let Some(canonical) = declared.method(method) else {
                continue;
            };
            let Some(identity) = keys.get(canonical) else { continue };
            result.insert(
                canonical.clone(),
                Arc::new(SourceCallableMetadata {
                    identity: (*identity).clone(),
                    module: module.clone(),
                    owner: format!(
                        "method:{}:{}:{}",
                        owner.kind.as_str(),
                        owner.declaration_name,
                        canonical.declaration_name
                    ),
                    doc: method.docstring_sections.clone(),
                    type_parameters: method
                        .type_params
                        .iter()
                        .map(|parameter| parameter.name.clone())
                        .collect(),
                }),
            );
        }
    }
    result
}

impl TypeChecker {
    /// Share successful source metadata under the admitted source package, as checked by `declares_only_package` on
    /// selection, even when its callable projection is empty. Failed projections retain their captured provider
    /// owner, independently of this consumer. Dependency replacement clears the previous index before installation.
    pub(in crate::typechecker::dependency_interface) fn install_source_callable_metadata(
        &mut self,
        interface: &ModuleDependencyInterface,
    ) {
        let origin = match self.symbols.package_identity() {
            Some(library) => SymbolOrigin::Package {
                library: library.to_owned(),
                module_path: interface.module_path.clone(),
            },
            None => SymbolOrigin::Module(interface.module_path.clone()),
        };
        self.install_captured_source_callables(&origin, &interface.source_callables);
    }
}
