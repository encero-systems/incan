//! Capture source reflection while a header-built provider still owns its lexical declaration scope.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::member_identities::{NamespaceMemberIdentities, published_method_keys};
use super::source_reflection::{SourceCallableMetadata, from_api};
use super::{CheckedNamespaceInterface, ModuleDependencyInterface, declaration_identity_keys, declared_identity};
use crate::api_metadata::{ApiDeclaration, collect_checked_namespace_api};
use crate::ast::{Program, Span};
use crate::diagnostics::CompileError;
use crate::module::ExportedSymbol;
use crate::typechecker::TypeChecker;
use crate::typechecker::canonical_nodes::nominal_methods;
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

/// A provider's shared metadata or its explicit projection refusal with the provider's canonical package/module
/// owner. A failure keeps that owner across interface admission; absence never stands in for a failed projection.
pub(crate) type CapturedSourceCallables =
    Result<Arc<BTreeMap<CanonicalSymbolId, Arc<SourceCallableMetadata>>>, (SymbolOrigin, Arc<str>)>;

impl TypeChecker {
    /// Capture one settled header before its lexical bindings are restored. The same API and identity projections as
    /// checked-row installation supply the index; declarations without callable rows require no new representation.
    pub(in crate::typechecker) fn capture_header_source_callables(&mut self, module: &str, program: &Program) {
        self.record_missing_header_source_identities(program);
        let origin = self.symbols.declaration_origin();
        let captured = self
            .header_source_callables(program)
            .map(Arc::new)
            .map_err(|reason| (origin.clone(), Arc::<str>::from(reason)));
        self.install_captured_source_callables(&origin, &captured);
        self.dependency_source_callable_headers
            .insert(module.to_owned(), captured);
    }

    /// Reuse a provider's captured header rather than inspecting a later provider's ambient bindings.
    pub(in crate::typechecker::dependency_interface) fn captured_source_callables(
        &self,
        module: &str,
    ) -> CapturedSourceCallables {
        self.dependency_source_callable_headers
            .get(module)
            .cloned()
            .unwrap_or_else(|| {
                let path = self.provider_seal_path(module);
                let origin = match self.symbols.package_identity() {
                    Some(library) => SymbolOrigin::Package {
                        library: library.to_owned(),
                        module_path: path,
                    },
                    None => SymbolOrigin::Module(path),
                };
                Err((
                    origin,
                    Arc::from(format!(
                        "source provider '{module}' has no captured callable metadata; recheck its source declarations"
                    )),
                ))
            })
    }

    /// Install only shared handles under the provider's canonical package and module owner. Success, including an
    /// empty projection, clears only that owner's failure. A failed projection carries its original provider owner,
    /// independently of the admitting consumer; reflections report failures lazily at their query spans.
    pub(in crate::typechecker) fn install_captured_source_callables(
        &mut self,
        origin: &SymbolOrigin,
        captured: &CapturedSourceCallables,
    ) {
        match captured {
            Ok(values) => {
                self.dependency_source_callable_refusals.remove(origin);
                self.dependency_source_callables
                    .extend(values.iter().map(|(key, value)| (key.clone(), Arc::clone(value))));
            }
            Err((owner, reason)) => {
                self.dependency_source_callable_refusals
                    .insert(owner.clone(), Arc::clone(reason));
            }
        }
    }

    /// Drop every request-owned source reflection lookup when dependency selection is replaced.
    pub(in crate::typechecker) fn clear_source_callable_metadata(&mut self) {
        self.dependency_source_callables.clear();
        self.dependency_source_callable_headers.clear();
        self.dependency_source_callable_refusals.clear();
    }

    /// Report malformed source callable metadata at its consumer with its exact package/module owner and callable,
    /// using the existing coded type diagnostic. Another package's same-path provider cannot satisfy this lookup.
    pub(in crate::typechecker) fn refuse_source_callable_metadata(
        &mut self,
        identity: &CanonicalSymbolId,
        span: Span,
    ) -> bool {
        let Some(reason) = self.dependency_source_callable_refusals.get(&identity.origin) else {
            return false;
        };
        let owner = match &identity.origin {
            SymbolOrigin::Module(path) => format!("module '{}'", path.join(".")),
            SymbolOrigin::Package { library, module_path } => {
                format!("package '{library}', module '{}'", module_path.join("."))
            }
            _ => return false,
        };
        self.errors.push(CompileError::type_error(
            format!(
                "Cannot reflect source callable '{}' in {owner}: {reason}. Fix its dependency declarations and check again",
                identity.declaration_name
            ),
            span,
        ));
        true
    }

    /// Project only callable-bearing checked API rows through the canonical identity/member selectors. Unsupported
    /// non-callable declarations do not prevent an otherwise checked function or method from supplying reflection.
    fn header_source_callables(
        &self,
        program: &Program,
    ) -> Result<BTreeMap<CanonicalSymbolId, Arc<SourceCallableMetadata>>, String> {
        let path = self.current_module_path.clone().unwrap_or_default();
        let (api, _, _) = collect_checked_namespace_api(program, self, path);
        let method_keys = published_method_keys(self)?;
        let mut identities = BTreeMap::new();
        let mut members = BTreeMap::new();
        for (declaration, key) in api
            .declarations
            .iter()
            .zip(declaration_identity_keys(&api.declarations))
        {
            if !matches!(
                declaration,
                ApiDeclaration::Function(_)
                    | ApiDeclaration::Model(_)
                    | ApiDeclaration::Class(_)
                    | ApiDeclaration::Enum(_)
                    | ApiDeclaration::Newtype(_)
                    | ApiDeclaration::Trait(_)
            ) {
                continue;
            }
            let name = declaration.name();
            let symbol_id = self
                .symbols
                .lookup(name)
                .ok_or_else(|| format!("checked callable owner '{name}' has no symbol"))?;
            let identity = declared_identity(self, symbol_id, declaration, &key)?;
            if matches!(declaration, ApiDeclaration::Function(function) if function.source_identity.is_none()) {
                return Err(format!(
                    "checked source callable '{name}' has no stable declaration identity"
                ));
            }
            identities.insert(key, identity);
            let symbol = self
                .symbols
                .get(symbol_id)
                .ok_or_else(|| format!("checked callable owner '{name}' has no declaration"))?;
            let declared = NamespaceMemberIdentities::of(&symbol.kind, &method_keys);
            if !declared.is_empty() {
                members.insert(name.to_owned(), declared);
            }
        }
        Ok(from_api(&api, &identities, &members))
    }

    /// Run the existing stable-identity producer only when a live header owns a missing key. Move aside earlier
    /// providers' maps and merge only vacant keys back, preserving their source positions and active-module entries.
    fn record_missing_header_source_identities(&mut self, program: &Program) {
        let owns = |identity: &CanonicalSymbolId| {
            owns_source(
                self.current_module_path.as_deref(),
                self.symbols.package_identity(),
                identity,
            )
        };
        let missing = program.declarations.iter().any(|declaration| {
            self.type_info
                .declarations
                .function_bindings_by_span
                .get(&declaration.span)
                .and_then(|binding| binding.identity.as_ref())
                .filter(|identity| owns(identity))
                .is_some_and(|identity| !self.type_info.declarations.source_identities.contains_key(identity))
                || nominal_methods(&declaration.node).iter().any(|method| {
                    self.type_info
                        .declarations
                        .member_declaration_identities
                        .get(&method.span)
                        .filter(|identity| owns(identity))
                        .is_some_and(|identity| !self.type_info.declarations.source_identities.contains_key(identity))
                })
        });
        if !missing {
            return;
        }
        let previous = std::mem::take(&mut self.type_info.declarations.source_identities);
        let positions = std::mem::take(&mut self.record_positions.source);
        let implementations = std::mem::take(&mut self.type_info.declarations.implemented_traits);
        self.record_source_declaration_identities(program);
        let projected = std::mem::replace(&mut self.type_info.declarations.source_identities, previous);
        self.record_positions.source = positions;
        let projected_implementations =
            std::mem::replace(&mut self.type_info.declarations.implemented_traits, implementations);
        for (canonical, implemented) in projected_implementations {
            self.type_info
                .declarations
                .implemented_traits
                .entry(canonical)
                .or_insert(implemented);
        }
        for (canonical, stable) in projected {
            if owns_source(
                self.current_module_path.as_deref(),
                self.symbols.package_identity(),
                &canonical,
            ) && !self.type_info.declarations.source_identities.contains_key(&canonical)
            {
                self.record_positions
                    .source
                    .entry(stable.render_compact())
                    .or_insert_with(|| canonical.clone());
                self.type_info.declarations.source_identities.insert(canonical, stable);
            }
        }
    }

    /// The namespace consumers read of a module whose checked rows the store can hold, built by the routine a restore
    /// uses. A successful row-backed seal needs no separate header capture.
    pub(in crate::typechecker::dependency_interface) fn seal_from_rows(
        &mut self,
        module_name: &str,
        module_ast: &Program,
        exports: &Arc<[ExportedSymbol]>,
    ) -> Option<Arc<ModuleDependencyInterface>> {
        let path = self.provider_seal_path(module_name);
        let rows = CheckedNamespaceInterface::from_checked(module_name, &path, module_ast, self).ok()??;
        let interface = rows.interface_from_rows().ok()?;
        self.dependency_exports
            .insert(module_name.to_string(), Arc::clone(exports));
        Some(interface)
    }
}

/// Match a canonical declaration's actual module and package owner rather than its spelling or overlapping span.
fn owns_source(path: Option<&[String]>, package: Option<&str>, identity: &CanonicalSymbolId) -> bool {
    match &identity.origin {
        SymbolOrigin::Module(owner) => path == Some(owner.as_slice()) && package.is_none(),
        SymbolOrigin::Package { library, module_path } => {
            path == Some(module_path.as_slice()) && package == Some(library.as_str())
        }
        _ => false,
    }
}
