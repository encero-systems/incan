//! Durable checked namespace projection for editable source dependencies.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Arc, CanonicalSymbolId, Declaration, DependencyMemberReexport, ExportedSymbol, FunctionOverloadInfo, HashMap,
    ImportPath, ModuleDependencyInterface, Program, PublicLibraryTypeIdentity, SemanticSourceTargetKind, Symbol,
    SymbolKind, SymbolOrigin, TypeChecker, TypeInfo, identity_owned_by, ownership_contracts, provider_input_contract,
    provider_layouts,
};
#[cfg(test)]
use super::{CompileError, ResolvedType};
use crate::loaf_index::LoafIdentity;
use crate::numeric_conversions::table_position;
use crate::typechecker::PUBLIC_LIBRARY_NAMESPACE;
use crate::typechecker::nominal_names::DeclarationScope;
use incan_semantics_core::{SemanticRegistrySubjectKind, SemanticRegistryValue};

mod member_identities;
mod registry_subjects;
mod wire;
use member_identities::NamespaceMemberIdentities;
pub use wire::executable_frames;
pub use wire::{
    CheckedNamespaceError, NamespaceCell, NamespaceCrumb, executable_body_value, executable_module_value,
    executable_scope_value, restore_executable_body_value, restore_executable_module_value,
    restore_executable_scope_value, to_atom, to_cell,
};
pub(crate) use wire::{
    Project as CheckedCellProjection, callable_fields as callable_projection, contract_projection, install_projection,
    source_span_field_ids,
};

/// The restored declaration frontier used to assemble one installable namespace.
struct RestoredDeclarations {
    symbols: HashMap<String, SymbolKind>,
    reexports: HashMap<String, DependencyMemberReexport>,
    registry_consts: HashMap<CanonicalSymbolId, Result<SemanticRegistryValue, String>>,
    symbol_rows: Vec<(Symbol, Option<CanonicalSymbolId>)>,
}

/// Durable checked surface of one editable source namespace.
///
/// Frozen Loaves carry this same [`crate::api_metadata::CheckedApiMetadata`] projection inside their manifest. The
/// editable-namespace record adds the source module key, canonical declaration identities and final published nominal
/// scope needed to install that projection through [`ModuleDependencyInterface`], without serializing transient
/// [`TypeCheckInfo`].
#[derive(Clone, Debug)]
pub struct CheckedNamespaceInterface {
    schema: u32,
    module_name: String,
    module_path: Vec<String>,
    api: crate::api_metadata::CheckedApiMetadata,
    /// Canonical identity of each API declaration, by its key from [`declaration_identity_keys`]: its name, or for a
    /// member of an overload set its name and its position among the set, so every overload keeps its own identity.
    identities: std::collections::BTreeMap<String, CanonicalSymbolId>,
    /// Member identities by declaration name. API metadata carries a member's identity only for a package origin, so
    /// an editable module's variants, fields, properties and methods keep theirs here (#3154).
    members: std::collections::BTreeMap<String, NamespaceMemberIdentities>,
    /// Source-owned default proofs in canonical declaration order, including private nested targets.
    constructor_defaults: Vec<(
        CanonicalSymbolId,
        Vec<Option<ownership_contracts::defaults::DefaultValue>>,
    )>,
    nominal_scope: Arc<std::collections::BTreeMap<String, CanonicalSymbolId>>,
    /// Keys in the lexical scope the completed provider actually admitted for consumer Body IR.
    provider_carriers: Option<Vec<String>>,
    compiled_libraries: BTreeSet<String>,
    compiled_providers: Vec<LoafIdentity>,
    compiled_types: BTreeMap<String, NamespaceCompiledType>,
    /// Allowed subject kinds of checked public registry statics, in binding order. The API owns their static types.
    registry_subjects: Vec<(String, Vec<SemanticRegistrySubjectKind>)>,
}

/// One checked binding into the compiled Loaf environment already admitted by the unit.
/// Most canonical declarations are already in the namespace's nominal scope. The differing or legacy entries
/// retain their original evidence instead of treating a spelling as a declaration.
#[derive(Clone, Debug)]
struct NamespaceCompiledType {
    dependency_key: String,
    source_path: Vec<String>,
    scope_binding: bool,
    canonical: Option<CanonicalSymbolId>,
    selected_provider: Option<u32>,
}

impl CheckedNamespaceInterface {
    /// Schema of the compiler-owned checked declaration root and its identity projection.
    pub const SCHEMA: u32 = 12;

    /// Capture one complete installable public namespace from an accepted editable module.
    ///
    /// Declaration forms outside checked API metadata remain on ordinary checking. A miss is explicit and never
    /// publishes a partial interface.
    pub fn from_checked(
        module_name: &str,
        module_path: &[String],
        program: &Program,
        checker: &TypeChecker,
    ) -> Result<Option<Self>, CheckedNamespaceError> {
        if program.declarations.iter().any(|declaration| {
            !matches!(
                declaration.node,
                Declaration::Function(_)
                    | Declaration::Model(_)
                    | Declaration::Class(_)
                    | Declaration::Trait(_)
                    | Declaration::Enum(_)
                    | Declaration::Newtype(_)
                    | Declaration::TypeAlias(_)
                    | Declaration::Const(_)
                    | Declaration::Static(_)
                    | Declaration::Alias(_)
                    | Declaration::Partial(_)
                    | Declaration::Import(_)
                    | Declaration::Docstring(_)
            )
        }) {
            return Ok(None);
        }
        let mut api = crate::api_metadata::collect_checked_namespace_api(program, checker, module_path.to_vec());
        api.declarations.retain(
            |declaration| !matches!(declaration, crate::api_metadata::ApiDeclaration::Alias(alias) if !alias.is_public),
        );
        let imports_project_namespace = program
            .declarations
            .iter()
            .any(|declaration| matches!(declaration.node, Declaration::Import(_) | Declaration::Alias(_)));
        if api.declarations.is_empty() && !imports_project_namespace {
            return Ok(None);
        }
        let mut identities = std::collections::BTreeMap::new();
        let mut members = std::collections::BTreeMap::new();
        let method_keys = member_identities::published_method_keys(checker).map_err(CheckedNamespaceError::Invalid)?;
        if api
            .declarations
            .iter()
            .any(|declaration| namespace_declaration_name(declaration).is_none())
        {
            return Ok(None);
        }
        for (declaration, key) in api
            .declarations
            .iter()
            .zip(declaration_identity_keys(&api.declarations))
        {
            let name = declaration.name();
            let Some(symbol_id) = checker.symbols.lookup(name) else {
                return Err(CheckedNamespaceError::Invalid(format!(
                    "checked namespace declaration `{name}` has no symbol"
                )));
            };
            let identity =
                declared_identity(checker, symbol_id, declaration, &key).map_err(CheckedNamespaceError::Invalid)?;
            if identities.insert(key, identity).is_some() {
                return Ok(None);
            }
            if let Some(symbol) = checker.symbols.get(symbol_id) {
                let declared = NamespaceMemberIdentities::of(&symbol.kind, &method_keys);
                if !declared.is_empty() {
                    members.insert(name.to_owned(), declared);
                }
            }
        }
        let nominal_scope = Self::capture_nominal_scope(checker);
        let mut constructor_defaults: Vec<_> = checker
            .constructor_defaults
            .0
            .iter()
            .filter(|(owner, _)| identity_owned_by(owner, module_path))
            .map(|(owner, fields)| (owner.clone(), fields.clone()))
            .collect();
        constructor_defaults.sort_by(|(left, _), (right, _)| left.cmp(right));
        let compiled_libraries = checker.cached_pub_libraries.keys().cloned().collect();
        let (compiled_providers, compiled_types) =
            Self::capture_compiled_types(checker, &nominal_scope).map_err(CheckedNamespaceError::Invalid)?;
        let mut registry_subjects: Vec<_> = checker
            .type_info()
            .registry
            .definitions
            .iter()
            .filter(|(_, definition)| definition.is_public)
            .map(|(name, definition)| (name.clone(), definition.subjects.clone()))
            .collect();
        registry_subjects.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
        let retained = Self {
            schema: Self::SCHEMA,
            constructor_defaults,
            module_name: module_name.to_owned(),
            module_path: module_path.to_vec(),
            api,
            identities,
            members,
            nominal_scope: Arc::new(nominal_scope),
            provider_carriers: None,
            compiled_libraries,
            compiled_providers,
            compiled_types,
            registry_subjects,
        };
        // A partial ownership projection cannot replace the ordinary provider. Compare the projected contracts
        // with the completed source check before this namespace is made available for future builds.
        let Ok(mut projected) = retained.projected_input_contracts() else {
            return Ok(None);
        };
        for (identity, contract) in &checker.type_info().declarations.ownership_contracts {
            if provider_input_contract(identity, module_path) && projected.remove(identity).as_ref() != Some(contract) {
                return Ok(None);
            }
        }
        Ok(projected.is_empty().then_some(retained))
    }

    /// Capture the checked lexical and native nominal names, keeping the lexical spelling's existing precedence.
    fn capture_nominal_scope(checker: &TypeChecker) -> BTreeMap<String, CanonicalSymbolId> {
        let mut nominal_scope = checker.type_info().declarations.named_type_identities.clone();
        for (name, identity) in &checker.type_info().declarations.body_ir_native_type_identities {
            nominal_scope.entry(name.clone()).or_insert_with(|| identity.clone());
            if let Some(key) = incan_semantics_core::body_ir::nominal_carrier_key(identity) {
                nominal_scope.entry(key).or_insert_with(|| identity.clone());
            }
        }
        nominal_scope
    }

    /// Use the declaration interface chosen by ordinary dependency checking, including an import component's
    /// public declaration frontier. The lexical scope of the completed body check may contain private types.
    pub fn bind_provider_carriers(
        &mut self,
        provider: &ModuleDependencyInterface,
    ) -> Result<(), CheckedNamespaceError> {
        if provider.module_path != self.module_path {
            return Err(CheckedNamespaceError::Invalid(
                "checked namespace carrier provider disagrees with its module".into(),
            ));
        }
        let mut keys = Vec::with_capacity(provider.retained_nominal_carriers.len());
        for (identity, key) in provider.retained_nominal_carriers.iter() {
            if self.nominal_scope.get(key) != Some(identity) {
                return Err(CheckedNamespaceError::Invalid(format!(
                    "checked namespace carrier {key} is missing from its declaration scope"
                )));
            }
            keys.push(key.clone());
        }
        keys.sort_unstable();
        self.provider_carriers = Some(keys);
        Ok(())
    }

    /// Keep exact provider identities once per namespace and refer to the existing canonical scope where possible.
    fn capture_compiled_types(
        checker: &TypeChecker,
        scope: &BTreeMap<String, CanonicalSymbolId>,
    ) -> Result<(Vec<LoafIdentity>, BTreeMap<String, NamespaceCompiledType>), String> {
        let providers: BTreeSet<_> = checker
            .public_library_type_identities
            .values()
            .filter_map(|identity| identity.selected_provider.as_ref())
            .collect();
        let positions = providers
            .iter()
            .enumerate()
            .map(|(ordinal, &provider)| {
                Ok((
                    provider,
                    u32::try_from(ordinal).map_err(|_| "too many compiled namespace providers")?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        let bindings = checker
            .public_library_type_identities
            .iter()
            .map(|(name, identity)| {
                let scope_binding = scope
                    .get(name)
                    .is_some_and(|owner| identity.canonical.as_ref() == Some(owner));
                (
                    name.clone(),
                    NamespaceCompiledType {
                        dependency_key: identity.dependency_key.clone(),
                        source_path: identity.source_path.clone(),
                        scope_binding,
                        canonical: if scope_binding {
                            None
                        } else {
                            identity.canonical.clone()
                        },
                        selected_provider: identity.selected_provider.as_ref().map(|provider| positions[provider]),
                    },
                )
            })
            .collect();
        Ok((providers.into_iter().cloned().collect(), bindings))
    }

    /// Open the same compiled type aliases and declaring instances as the fresh source dependency.
    fn restore_compiled_types(&self) -> Result<HashMap<String, PublicLibraryTypeIdentity>, String> {
        self.compiled_types
            .iter()
            .map(|(name, binding)| {
                let canonical = if binding.scope_binding {
                    Some(
                        self.nominal_scope
                            .get(name)
                            .ok_or("checked namespace has no compiled type scope entry")?
                            .clone(),
                    )
                } else {
                    binding.canonical.clone()
                };
                let selected_provider = binding
                    .selected_provider
                    .map(|ordinal| {
                        self.compiled_providers
                            .get(table_position(ordinal))
                            .cloned()
                            .ok_or("checked namespace has no selected compiled provider")
                    })
                    .transpose()?;
                Ok((
                    name.clone(),
                    PublicLibraryTypeIdentity {
                        dependency_key: binding.dependency_key.clone(),
                        source_path: binding.source_path.clone(),
                        canonical,
                        selected_provider,
                    },
                ))
            })
            .collect()
    }

    /// Join an exact emitted method to its position-independent declaration under the checked enclosing nominal.
    /// Same-name overloads require an independently proved binding ordinal and stay on full namespace admission.
    pub fn lowering_member_owners(&self) -> std::collections::BTreeMap<CanonicalSymbolId, String> {
        use crate::api_metadata::ApiDeclaration;
        use incan_semantics_core::stable_identity::{StableDeclarationContext, StableDeclarationId};
        let mut owners = std::collections::BTreeMap::new();
        for declaration in &self.api.declarations {
            let methods = match declaration {
                ApiDeclaration::Model(value) => &value.methods,
                ApiDeclaration::Class(value) => &value.methods,
                ApiDeclaration::Enum(value) => &value.methods,
                ApiDeclaration::Trait(value) => &value.methods,
                ApiDeclaration::Newtype(value) => &value.methods,
                _ => continue,
            };
            let name = declaration.name();
            let Some(outer) = self
                .identities
                .get(name)
                .and_then(|id| StableDeclarationId::from_canonical(id, None, None))
            else {
                continue;
            };
            let Some(declared) = self.members.get(name) else {
                continue;
            };
            let mut names = std::collections::HashMap::new();
            for method in methods {
                *names.entry(&method.name).or_insert(0) += 1;
            }
            for method in methods {
                let Some(id) = declared.method(method) else {
                    continue;
                };
                if names.get(&method.name) != Some(&1) || id.kind != SemanticSourceTargetKind::Method {
                    continue;
                }
                let context = StableDeclarationContext {
                    owner: outer.clone(),
                    binding_ordinal: 0,
                };
                if let Some(stable) = StableDeclarationId::from_canonical(id, None, Some(context)) {
                    owners.insert(id.clone(), stable.render_compact());
                }
            }
        }
        owners
    }

    /// Return the source module key this interface installs.
    pub fn module_name(&self) -> &str {
        &self.module_name
    }

    /// Return the canonical logical path this interface owns.
    pub fn module_path(&self) -> &[String] {
        &self.module_path
    }

    /// Rebuild the exact immutable dependency tables consumed by downstream editable modules.
    pub fn installable(&self) -> Result<Arc<ModuleDependencyInterface>, CheckedNamespaceError> {
        self.install().map_err(CheckedNamespaceError::Invalid)
    }

    /// Rebuild the dependency tables. Forward imported callables to the selected Loaf so a retained facade cannot
    /// install a previous publication's declaration span or signature as a direct member.
    fn install(&self) -> Result<Arc<ModuleDependencyInterface>, String> {
        self.validate()?;
        let mut converter = TypeChecker::new();
        let foreign_aliases = checked_namespace_foreign_nominal_remapping(&self.api);
        let keys = declaration_identity_keys(&self.api.declarations);
        let RestoredDeclarations {
            symbols,
            reexports,
            registry_consts,
            symbol_rows,
        } = self.restore_declared_symbols(&mut converter, &foreign_aliases, &keys)?;
        let (exports, mut identities) = self.exports_and_identities(&keys);
        identities.retain(|name, _| !reexports.contains_key(name));
        self.retain_interface_nominal_scope(&mut converter, &symbols, &identities);
        let layouts = provider_layouts(&symbols, &identities);
        let registry_definitions = self.restore_registry_definitions(&symbols)?;
        let symbols = Arc::new(symbols);
        let identities = Arc::new(identities);
        let interface = ModuleDependencyInterface {
            module_name: self.module_name.clone(),
            module_path: self.module_path.clone(),
            public_only: true,
            exports: Arc::from(exports),
            member_symbols: Arc::clone(&symbols),
            member_type_aliases: Arc::default(),
            registry_definitions,
            registry_consts: Arc::new(registry_consts),
            const_witnesses: Arc::default(),
            member_keys: Arc::new(
                self.members
                    .values()
                    .flat_map(|members| members.method_keys.iter().cloned())
                    .collect(),
            ),
            member_partial_projections: Arc::default(),
            direct_member_symbols: symbols,
            direct_member_type_aliases: Arc::default(),
            direct_member_identities: identities,
            nominal_type_param_bounds: std::mem::take(&mut converter.nominal_type_param_bounds),
            declaration_nominal_scopes: Arc::new(std::mem::take(&mut converter.declaration_nominal_scopes)),
            retained_nominal_carriers: Arc::new(std::mem::take(&mut converter.retained_nominal_carriers)),
            declaration_callables: Arc::new(std::mem::take(&mut converter.declaration_callables)),
            input_contracts: Arc::new(self.projected_input_contracts()?),
            // This branch already recovered the same facts in each projected API method.
            method_read_decorators: None,
            constructor_defaults: Arc::new(self.constructor_defaults.iter().cloned().collect()),
            member_reexports: Arc::new(reexports),
            body_ir_pub_reexports: Arc::default(),
            direct_member_partial_projections: Arc::default(),
            derivable_modules: Arc::default(),
            derivable_trait_identities: Arc::default(),
            module_traits: Arc::default(),
            trait_rust_derive_paths: Arc::default(),
            transitive_public_types: Arc::new(layouts.types),
            transitive_public_traits: Arc::new(layouts.traits),
            compiled_libraries: self.compiled_libraries.iter().cloned().collect(),
            public_library_type_identities: Arc::new(self.restore_compiled_types()?),
            symbol_rows: Arc::from(symbol_rows),
            state: Default::default(),
        };
        Ok(Arc::new(interface))
    }

    /// Restore checked declaration rows in source order. Unmaterialized aliases retain their exact facade links.
    fn restore_declared_symbols(
        &self,
        converter: &mut TypeChecker,
        foreign_aliases: &HashMap<String, String>,
        keys: &[String],
    ) -> Result<RestoredDeclarations, String> {
        let mut symbols = HashMap::new();
        let mut reexports = HashMap::new();
        let mut registry_consts = HashMap::new();
        let mut symbol_rows = Vec::new();
        let mut overload_sets = self.overload_sets(converter, foreign_aliases, keys)?;
        for (declaration, key) in self.api.declarations.iter().zip(keys) {
            let name = namespace_declaration_name(declaration)
                .ok_or("checked namespace interface contains an unsupported declaration")?;
            // An overload set is installed once, where its first member is declared, as the checker declared it.
            if key != name {
                if let Some(overloads) = overload_sets.remove(name) {
                    let span = overloads.first().map(|overload| overload.span).unwrap_or_default();
                    let kind = SymbolKind::FunctionOverloads(overloads);
                    symbols.insert(name.to_owned(), kind.clone());
                    symbol_rows.push((
                        Symbol {
                            name: name.to_owned(),
                            kind,
                            span,
                            scope: 0,
                        },
                        None,
                    ));
                }
                continue;
            }
            let identity = self
                .identities
                .get(key)
                .ok_or_else(|| format!("checked namespace declaration `{name}` has no identity"))?
                .clone();
            let kind = namespace_declaration_symbol(converter, declaration, &identity);
            let Some(mut kind) = kind else {
                let crate::api_metadata::ApiDeclaration::Alias(alias) = declaration else {
                    return Err(format!("checked namespace declaration `{name}` has no semantic symbol"));
                };
                let Some((target_name, target_module)) = alias.target_path.split_last() else {
                    return Err(format!("checked namespace alias `{name}` has no target"));
                };
                reexports.insert(
                    name.to_owned(),
                    DependencyMemberReexport {
                        target_module: ImportPath::simple(target_module.to_vec()),
                        target_name: target_name.clone(),
                        declaration_origin: SymbolOrigin::Module(self.module_path.clone()),
                        declaration_span: namespace_declaration_span(declaration),
                    },
                );
                continue;
            };
            converter.remap_checked_namespace_aliases(&mut kind, &self.nominal_scope, foreign_aliases);
            if let Some(members) = self.members.get(name) {
                members.restore(&mut kind, declaration);
            }
            converter.record_api_nominal_type_param_bounds(declaration, &identity);
            if let Some(value) = namespace_numeric_const(declaration) {
                registry_consts.insert(identity.clone(), Ok(value));
            }
            symbols.insert(name.to_owned(), kind.clone());
            symbol_rows.push((
                Symbol {
                    name: name.to_owned(),
                    kind,
                    span: namespace_declaration_span(declaration),
                    scope: 0,
                },
                Some(identity),
            ));
        }
        Ok(RestoredDeclarations {
            symbols,
            reexports,
            registry_consts,
            symbol_rows,
        })
    }

    /// The names the interface exports and the identity of each single declaration. Every member of an overload set
    /// exports the one spelling its first member exports, and an overload set has no single declaration identity.
    fn exports_and_identities(&self, keys: &[String]) -> (Vec<ExportedSymbol>, HashMap<String, CanonicalSymbolId>) {
        let first_overload = format!("{OVERLOAD_KEY_SEPARATOR}0");
        let exports = self
            .api
            .declarations
            .iter()
            .zip(keys)
            .filter(|(declaration, key)| key.as_str() == declaration.name() || key.ends_with(&first_overload))
            .flat_map(|(declaration, _)| namespace_exports(declaration))
            .collect::<Vec<_>>();
        let identities = self
            .api
            .declarations
            .iter()
            .zip(keys)
            .filter(|(declaration, key)| declaration.name() == key.as_str())
            .filter_map(|(_, key)| self.identities.get(key).map(|identity| (key.clone(), identity.clone())))
            .collect::<HashMap<_, _>>();
        (exports, identities)
    }

    /// Retain the nominal scopes of the installed declarations, and the provider's carriers: its recorded carrier
    /// keys, or, for a direct in-memory projection, the provider's own admitted declarations.
    fn retain_interface_nominal_scope(
        &self,
        converter: &mut TypeChecker,
        symbols: &HashMap<String, SymbolKind>,
        identities: &HashMap<String, CanonicalSymbolId>,
    ) {
        let nominal_scope = &self.nominal_scope;
        let shared = Arc::new(DeclarationScope::Published(Arc::clone(nominal_scope)));
        let mut retained_scope = false;
        for (name, kind) in symbols {
            if let Some(identity) = identities.get(name) {
                retained_scope |= converter.retain_declaration_nominal_scope(identity, kind, &shared);
            }
        }
        if let Some(keys) = &self.provider_carriers {
            for key in keys {
                converter.admit_nominal_carrier(&nominal_scope[key], key);
            }
        } else if retained_scope {
            converter.retain_nominal_scope_carriers(
                nominal_scope
                    .values()
                    .filter(|identity| identity_owned_by(identity, &self.module_path)),
            );
        }
    }

    /// Rebuild each overload set the checker declared, by name: every member with its own identity, its declared
    /// span and the emitted name its checked signature gives it, in declaration order.
    fn overload_sets(
        &self,
        converter: &mut TypeChecker,
        foreign_aliases: &HashMap<String, String>,
        keys: &[String],
    ) -> Result<HashMap<String, Vec<FunctionOverloadInfo>>, String> {
        let mut sets = HashMap::<String, Vec<FunctionOverloadInfo>>::new();
        for (declaration, key) in self.api.declarations.iter().zip(keys) {
            let name = declaration.name();
            if key == name {
                continue;
            }
            let identity = self
                .identities
                .get(key)
                .ok_or_else(|| format!("checked namespace overload `{name}` has no identity"))?
                .clone();
            let Some(mut kind) = converter.symbol_kind_from_api_declaration(None, declaration) else {
                return Err(format!("checked namespace overload `{name}` has no semantic symbol"));
            };
            converter.remap_checked_namespace_aliases(&mut kind, &self.nominal_scope, foreign_aliases);
            let SymbolKind::Function(mut info) = kind else {
                return Err(format!("checked namespace overload `{name}` is not a function"));
            };
            info.emitted_name = Some(crate::symbols::overloaded_function_emitted_name(name, &info));
            sets.entry(name.to_owned()).or_default().push(FunctionOverloadInfo {
                info,
                span: namespace_declaration_span(declaration),
                identity: Some(identity),
            });
        }
        Ok(sets)
    }

    /// Key the exported ownership facts by the same checked declaration selected at the editable call site.
    fn projected_input_contracts(
        &self,
    ) -> Result<
        std::collections::BTreeMap<CanonicalSymbolId, crate::ownership_metadata::CheckedOwnershipContract>,
        String,
    > {
        use crate::api_metadata::ApiDeclaration;
        use crate::library_manifest::ownership::{OwnershipExport, hydrate};
        let mut contracts = std::collections::BTreeMap::new();
        let mut add = |name: &str,
                       id: Option<&CanonicalSymbolId>,
                       kind: SemanticSourceTargetKind,
                       contract: &OwnershipExport| {
            let identity = id
                .filter(|id| id.declaration_name == name && id.kind == kind && identity_owned_by(id, &self.module_path))
                .ok_or_else(|| format!("checked ownership contract has no matching declaration for {name}"))?;
            let value = hydrate(contract).map_err(|error| error.to_string())?;
            if contracts.insert(identity.clone(), value).is_some() {
                return Err(format!("ambiguous editable ownership contract for {name}"));
            }
            Ok(())
        };
        for (declaration, key) in self
            .api
            .declarations
            .iter()
            .zip(declaration_identity_keys(&self.api.declarations))
        {
            let methods = match declaration {
                ApiDeclaration::Function(function) => {
                    if let Some(contract) = &function.ownership {
                        add(
                            &function.name,
                            self.identities.get(&key),
                            SemanticSourceTargetKind::Function,
                            contract,
                        )?;
                    }
                    continue;
                }
                ApiDeclaration::Model(value) => &value.methods,
                ApiDeclaration::Class(value) => &value.methods,
                ApiDeclaration::Enum(value) => &value.methods,
                ApiDeclaration::Trait(value) => &value.methods,
                ApiDeclaration::Newtype(value) => &value.methods,
                _ => continue,
            };
            for method in methods {
                if let Some(contract) = &method.ownership {
                    let id = self
                        .members
                        .get(declaration.name())
                        .and_then(|group| group.method(method));
                    add(&method.name, id, SemanticSourceTargetKind::Method, contract)?;
                }
            }
        }
        Ok(contracts)
    }

    /// Refuse crossed module identities, duplicate names and schema drift before installation.
    fn validate(&self) -> Result<(), String> {
        if self.schema != Self::SCHEMA
            || self.api.module_path != self.module_path
            || self.api.schema_version != crate::api_metadata::CHECKED_API_METADATA_SCHEMA_VERSION
            || self.api.declarations.len() != self.identities.len()
        {
            return Err("checked namespace interface has mismatched authority".into());
        }
        if self.constructor_defaults.windows(2).any(|pair| pair[0].0 >= pair[1].0)
            || self.constructor_defaults.iter().any(|(owner, _)| {
                !matches!(
                    owner.kind,
                    SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class
                ) || !identity_owned_by(owner, &self.module_path)
            })
        {
            return Err("checked namespace constructor defaults disagree with their declaration owner".into());
        }
        if self.compiled_providers.windows(2).any(|pair| pair[0] >= pair[1])
            || self.compiled_types.iter().any(|(name, binding)| {
                binding.scope_binding && (binding.canonical.is_some() || !self.nominal_scope.contains_key(name))
                    || binding
                        .selected_provider
                        .is_some_and(|ordinal| table_position(ordinal) >= self.compiled_providers.len())
            })
        {
            return Err("checked namespace has invalid compiled type bindings".into());
        }
        if self.provider_carriers.as_ref().is_some_and(|keys| {
            keys.windows(2).any(|pair| pair[0] >= pair[1])
                || keys.iter().any(|key| {
                    !self.nominal_scope.get(key).is_some_and(|identity| {
                        identity_owned_by(identity, &self.module_path)
                            && incan_semantics_core::body_ir::nominal_carrier_key(identity).as_ref() == Some(key)
                    })
                })
        }) {
            return Err("checked namespace has invalid provider carrier keys".into());
        }
        if self.members.keys().any(|name| !self.identities.contains_key(name)) {
            return Err("checked namespace interface has members of an undeclared name".into());
        }
        for (declaration, key) in self
            .api
            .declarations
            .iter()
            .zip(declaration_identity_keys(&self.api.declarations))
        {
            let Some(name) = namespace_declaration_name(declaration) else {
                return Err("checked namespace interface contains an unsupported declaration".into());
            };
            let Some(identity) = self.identities.get(&key) else {
                return Err("checked namespace interface is missing a declaration identity".into());
            };
            if let crate::api_metadata::ApiDeclaration::Alias(alias) = declaration
                && alias.target_path.is_empty()
                && TypeChecker::new()
                    .symbol_kind_from_api_declaration(None, declaration)
                    .is_none()
            {
                return Err(format!("checked namespace alias `{name}` has no target"));
            }
            if !matches!(declaration, crate::api_metadata::ApiDeclaration::Alias(_))
                && (identity.declaration_name != name
                    || !matches!(&identity.origin, SymbolOrigin::Module(path) if path == &self.module_path))
            {
                return Err("checked namespace interface declaration identity disagrees with its module".into());
            }
        }
        Ok(())
    }
}

/// Convert artifact-qualified API leaves to the canonical carrier spellings used by editable dependency interfaces.
fn checked_namespace_foreign_nominal_remapping(
    api: &crate::api_metadata::CheckedApiMetadata,
) -> HashMap<String, String> {
    use crate::library_manifest::{TypeRef, VisitTypeRefs};

    let mut projection = api.clone();
    let mut remapping = HashMap::new();
    projection.visit_type_refs(&mut |ty| {
        let origin = match ty {
            TypeRef::Named { origin, .. } | TypeRef::Applied { origin, .. } => origin.as_ref(),
            _ => None,
        };
        let Some(origin) = origin else { return };
        let Some(identity) = origin.canonical.hydrate() else {
            return;
        };
        let Some(carrier) = incan_semantics_core::body_ir::nominal_carrier_key(&identity) else {
            return;
        };
        remapping.insert(origin.binding_key(), carrier);
    });
    remapping
}

/// Project a provider's evaluated numeric constant into the existing structural const table.
fn namespace_numeric_const(declaration: &crate::api_metadata::ApiDeclaration) -> Option<SemanticRegistryValue> {
    use crate::api_metadata::{ApiDeclaration, SafeMetadataValue};
    let ApiDeclaration::Const(item) = declaration else {
        return None;
    };
    match item.value.as_ref()? {
        SafeMetadataValue::Int(value) => crate::typechecker::ConstValue::Int(*value).registry_numeric_value(),
        SafeMetadataValue::Float(value) => crate::typechecker::ConstValue::Float(*value).registry_numeric_value(),
        _ => None,
    }
}

/// Return the declaration spelling shared by the frozen API row, symbol table and stable identity map.
fn namespace_declaration_name(declaration: &crate::api_metadata::ApiDeclaration) -> Option<&str> {
    match declaration {
        crate::api_metadata::ApiDeclaration::Function(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Model(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Class(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Trait(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Enum(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Newtype(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::TypeAlias(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Const(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Static(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Alias(item) => Some(&item.name),
        crate::api_metadata::ApiDeclaration::Partial(item) => Some(&item.name),
    }
}

/// Separates an overload's name from its position among its set in an identity key; no declaration name contains it.
const OVERLOAD_KEY_SEPARATOR: char = '#';

/// The identity key of each API declaration, in declaration order: its name, or for each function of a spelling two
/// or more functions declare, the name and the function's position among them.
fn declaration_identity_keys(declarations: &[crate::api_metadata::ApiDeclaration]) -> Vec<String> {
    use crate::api_metadata::ApiDeclaration;
    let mut functions = HashMap::<&str, usize>::new();
    for declaration in declarations {
        if let ApiDeclaration::Function(function) = declaration {
            *functions.entry(function.name.as_str()).or_default() += 1;
        }
    }
    let mut positions = HashMap::<&str, usize>::new();
    declarations
        .iter()
        .map(|declaration| match declaration {
            ApiDeclaration::Function(function)
                if functions.get(function.name.as_str()).is_some_and(|count| *count > 1) =>
            {
                let position = positions.entry(function.name.as_str()).or_default();
                let key = format!("{}{OVERLOAD_KEY_SEPARATOR}{position}", function.name);
                *position += 1;
                key
            }
            _ => declaration.name().to_owned(),
        })
        .collect()
}

/// The canonical identity the checker declared for one API declaration under its identity `key`: the symbol's own,
/// or for a member of an overload set, the overload declared at the declaration's span. An imported overload keeps no
/// span here, so its position in the set finds it, and a re-export of the whole set is named by its first member. A
/// member without an identity is refused.
fn declared_identity(
    checker: &TypeChecker,
    symbol_id: crate::symbols::SymbolId,
    declaration: &crate::api_metadata::ApiDeclaration,
    key: &str,
) -> Result<CanonicalSymbolId, String> {
    let name = declaration.name();
    if let Some(Symbol {
        kind: SymbolKind::FunctionOverloads(overloads),
        ..
    }) = checker.symbols.get(symbol_id)
    {
        let span = namespace_declaration_span(declaration);
        let position = key
            .rsplit_once(OVERLOAD_KEY_SEPARATOR)
            .and_then(|(_, position)| position.parse::<usize>().ok());
        let reexport = matches!(declaration, crate::api_metadata::ApiDeclaration::Alias(_));
        let overload = overloads
            .iter()
            .find(|overload| overload.span == span)
            .or_else(|| position.and_then(|position| overloads.get(position)))
            .or_else(|| if reexport { overloads.first() } else { None })
            .ok_or_else(|| format!("checked namespace overload `{name}` has no checked member at its declaration"))?;
        return overload
            .identity
            .clone()
            .ok_or_else(|| format!("checked namespace overload `{name}` has no canonical identity"));
    }
    checker
        .symbols
        .identity_of(symbol_id)
        .cloned()
        .ok_or_else(|| format!("checked namespace declaration `{name}` has no canonical identity"))
}

/// Return the checked source anchor shared by every currently supported namespace declaration.
fn namespace_declaration_span(declaration: &crate::api_metadata::ApiDeclaration) -> crate::ast::Span {
    match declaration {
        crate::api_metadata::ApiDeclaration::Function(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Model(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Class(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Trait(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Enum(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Newtype(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::TypeAlias(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Const(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Static(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Alias(item) => item.anchor.span,
        crate::api_metadata::ApiDeclaration::Partial(item) => item.anchor.span,
    }
}

/// Materialize declarations owned by this namespace. A Loaf callable alias keeps its checked link so consumers
/// bind the current publication using the same dependency member resolver as source collection.
fn namespace_declaration_symbol(
    converter: &mut TypeChecker,
    declaration: &crate::api_metadata::ApiDeclaration,
    identity: &CanonicalSymbolId,
) -> Option<SymbolKind> {
    if let crate::api_metadata::ApiDeclaration::Alias(alias) = declaration
        && identity.kind == SemanticSourceTargetKind::Function
        && alias
            .target_path
            .first()
            .is_some_and(|root| root == PUBLIC_LIBRARY_NAMESPACE)
    {
        return None;
    }
    namespace_rust_import(declaration, identity)
        .or_else(|| converter.symbol_kind_from_api_declaration(None, declaration))
}

/// Restore a public Rust import from its checked alias and existing canonical item identity.
/// The consumer's Rust metadata remains the authority for the item's callable and layout contracts.
fn namespace_rust_import(
    declaration: &crate::api_metadata::ApiDeclaration,
    identity: &CanonicalSymbolId,
) -> Option<SymbolKind> {
    let crate::api_metadata::ApiDeclaration::Alias(alias) = declaration else {
        return None;
    };
    if !alias.is_public
        || alias.target_path.first().map(String::as_str) != Some(incan_lang::lang::decorators::RUST_NAMESPACE)
        || identity.kind != SemanticSourceTargetKind::RustItem
    {
        return None;
    }
    let SymbolOrigin::RustCrate(path) = &identity.origin else {
        return None;
    };
    let crate_name = path.first()?.clone();
    Some(SymbolKind::RustItem(crate::symbols::RustItemInfo {
        crate_name,
        path: path.join("::"),
        binding: crate::symbols::RustImportBindingKind::FromImport,
        metadata: None,
    }))
}

/// Project one supported frozen API row into the source module's public export table.
fn namespace_exports(declaration: &crate::api_metadata::ApiDeclaration) -> Vec<ExportedSymbol> {
    match declaration {
        crate::api_metadata::ApiDeclaration::Function(item) => vec![ExportedSymbol::Function(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Model(item) => vec![ExportedSymbol::Type(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Class(item) => vec![ExportedSymbol::Type(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Trait(item) => vec![ExportedSymbol::Trait(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Enum(item) => std::iter::once(ExportedSymbol::Type(item.name.clone()))
            .chain(item.variants.iter().map(|variant| ExportedSymbol::Variant {
                enum_name: item.name.clone(),
                variant_name: variant.name.clone(),
            }))
            .collect(),
        crate::api_metadata::ApiDeclaration::Newtype(item) => vec![ExportedSymbol::Type(item.name.clone())],
        crate::api_metadata::ApiDeclaration::TypeAlias(item) => vec![ExportedSymbol::Type(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Const(item) => vec![ExportedSymbol::Const(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Static(item) => vec![ExportedSymbol::Static(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Alias(item) => vec![ExportedSymbol::Reexported(item.name.clone())],
        crate::api_metadata::ApiDeclaration::Partial(item) => vec![ExportedSymbol::Function(item.name.clone())],
    }
}

#[cfg(test)]
mod import_refusals;

#[cfg(test)]
mod overloads;

#[cfg(test)]
mod tests {
    use super::{
        Arc, BTreeSet, CanonicalSymbolId, CheckedNamespaceInterface, LoafIdentity, Program, PublicLibraryTypeIdentity,
        ResolvedType, SemanticSourceTargetKind, SymbolKind, SymbolOrigin, TypeChecker, TypeInfo,
        executable_scope_value, provider_input_contract, restore_executable_scope_value, wire,
    };

    /// A restored checked namespace exposes a Rust import under its public alias and keeps the selected item.
    #[test]
    fn installable_retains_rust_reexport_bindings() -> Result<(), String> {
        let source = "pub from rust::std::process import id as process_id\n";
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let module_path = vec!["helpers".to_owned()];
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(module_path.clone()));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let saved = CheckedNamespaceInterface::from_checked("helpers", &module_path, &program, &checker)?
            .ok_or("expected a retained namespace")?;
        let installed = saved.installable()?;
        let Some(SymbolKind::RustItem(item)) = installed.member_symbols.get("process_id") else {
            return Err("missing Rust reexport after installing the checked namespace".into());
        };
        assert_eq!(item.path, "std::process::id");
        assert_eq!(
            installed.direct_member_identities.get("process_id"),
            saved.identities.get("process_id")
        );
        Ok(())
    }

    /// A retained editable interface must install the same nominal ownership tables used by ordinary dependencies.
    #[test]
    fn installable_retains_nominal_scopes_carriers_and_layouts() -> Result<(), String> {
        let source = concat!(
            "@requires(quantity: int)\n",
            "pub trait Counted:\n",
            "    def count(self) -> int:\n",
            "        return self.quantity\n",
            "\n",
            "pub model Order with Counted:\n",
            "    pub quantity: int\n",
            "    pub unit_price: float = 1.0 + 2.0\n",
            "\n",
            "static COUNT: int = 17\n",
            "static SAVED: Order = Order(quantity=2, unit_price=3.0)\n",
            "\n",
            "pub def total(order: Order, factor: float = 2.0 + 1.0) -> float:\n",
            "    return float(order.quantity) * order.unit_price * factor\n",
            "\n",
            "def decorate[F](func: F) -> F:\n",
            "    return func\n",
            "\n",
            "@decorate\n",
            "def saved[T](value: T) -> Order:\n",
            "    return SAVED\n",
        );
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let module_path = vec!["domain".to_string()];
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(module_path.clone()));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let mut retained = CheckedNamespaceInterface::from_checked("domain", &module_path, &program, &checker)?
            .ok_or("model namespace was not retained")?;
        let external = CanonicalSymbolId::module_declaration(
            vec!["dependency".into()],
            "PrivateState",
            SemanticSourceTargetKind::Model,
            incan_semantics_core::HirSourceSpan::new(1, 9).with_expansion(Some([11; 32])),
        );
        Arc::make_mut(&mut retained.nominal_scope).insert("PrivateState".into(), external.clone());
        let checked_scope =
            incan_semantics_core::body_ir::IdentityScope::share(retained.nominal_scope.as_ref().clone());
        let reopened_scope = restore_executable_scope_value(executable_scope_value(&checked_scope))?;
        assert_eq!(reopened_scope, checked_scope);
        let providers = crate::body_ir::ProviderOperationCatalog::new();
        let expected = crate::body_ir::build_body_ir_module(
            &program,
            &module_path,
            checker.type_info(),
            &crate::body_ir::BodyIrContext {
                modules: crate::body_ir::ContextModules::default(),
                provider_operations: &providers,
                registry_package: None,
                library_package: None,
                include_inline_tests: false,
                stored_callable_contracts: None,
            },
        );
        wire::verify_executable_codec(expected)?;
        let installed = retained.installable()?;
        let order = retained.identities.get("Order").ok_or("missing Order identity")?;
        let scope = installed
            .declaration_nominal_scopes
            .get(order)
            .ok_or("missing Order declaration scope")?;
        assert_eq!(scope.get("Order"), Some(order));
        assert_eq!(scope.get("PrivateState"), Some(&external));
        assert!(!installed.retained_nominal_carriers.contains_key(&external));
        let carrier =
            incan_semantics_core::body_ir::nominal_carrier_key(order).ok_or("missing Order nominal carrier")?;
        assert_eq!(installed.retained_nominal_carriers.get(order), Some(&carrier));
        assert!(installed.transitive_public_types.contains_key("Order"));
        assert!(installed.transitive_public_types.contains_key(&carrier));
        let SymbolKind::Type(TypeInfo::Model(model)) = installed
            .direct_member_symbols
            .get("Order")
            .ok_or("missing Order symbol")?
        else {
            return Err("Order is not a retained model".into());
        };
        assert!(model.fields.contains_key("quantity"));
        assert!(model.fields.contains_key("unit_price"));
        Ok(())
    }

    /// A cyclic provider's checked body can see private names outside the interface sealed for its consumers.
    #[test]
    fn cyclic_provider_publishes_only_its_selected_nominal_carriers() -> Result<(), String> {
        fn parse(source: &str) -> Result<Program, String> {
            let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
            crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
        }
        let domain = parse(
            "from peer import bump\n\nmodel PrivateState:\n    pub value: int\n\npub model Handle:\n    pub value: int\n\npub def count() -> int:\n    return bump(2)\n",
        )?;
        let peer = parse("from domain import Handle\n\npub def bump(value: int) -> int:\n    return value + 1\n")?;
        let domain_path = vec!["domain".to_owned()];
        let peer_path = vec!["peer".to_owned()];
        let configured = || {
            let mut checker = TypeChecker::new();
            checker.set_current_module_path(Some(domain_path.clone()));
            checker.register_dependency_module_path_segments("domain", domain_path.clone());
            checker.register_dependency_module_path_segments("peer", peer_path.clone());
            checker
        };
        let component = [
            ("domain", &domain, Arc::from(crate::module::exported_symbols(&domain))),
            ("peer", &peer, Arc::from(crate::module::exported_symbols(&peer))),
        ];
        let imports = [("peer", &peer)];
        let providers = configured().build_dependency_interface_component(&component, &imports, true);
        let provider = providers
            .first()
            .ok_or("the component did not seal its domain interface")?;
        let mut checker = configured();
        let peer_provider = providers
            .get(1)
            .ok_or("the component did not seal its peer interface")?;
        checker.select_dependency_interfaces(vec![Arc::clone(peer_provider)]);
        checker
            .check_test_program_with_imports(&domain, &imports)
            .map_err(|errors| format!("{errors:?}"))?;
        let mut retained = CheckedNamespaceInterface::from_checked("domain", &domain_path, &domain, &checker)?
            .ok_or("the checked domain could not publish its namespace")?;
        let private = retained
            .nominal_scope
            .get("PrivateState")
            .ok_or("missing private lexical type")?;
        assert!(!provider.retained_nominal_carriers.contains_key(private));
        assert_ne!(
            retained.installable()?.retained_nominal_carriers,
            provider.retained_nominal_carriers
        );

        retained.bind_provider_carriers(provider)?;
        let reopened = CheckedNamespaceInterface::from_wire_value(retained.wire_value()?)?;
        assert_eq!(
            reopened.installable()?.retained_nominal_carriers,
            provider.retained_nominal_carriers
        );
        assert!(reopened.nominal_scope.contains_key("PrivateState"));
        Ok(())
    }

    /// Restore exact compiled aliases, including bindings with no canonical proof in older compiled Loaves.
    #[test]
    fn reopened_namespace_retains_compiled_type_bindings() -> Result<(), String> {
        let source = "pub def value() -> int:\n    return 7\n";
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let path = vec!["facade".to_owned()];
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(path.clone()));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let selected = LoafIdentity {
            name: "compiled".into(),
            version: "1.0.0".into(),
            digest: "f".repeat(64),
            feature_projection: BTreeSet::from(["model".into()]),
        };
        let mut owner = CanonicalSymbolId::module_declaration(
            vec!["values".into()],
            "Packet",
            SemanticSourceTargetKind::Model,
            Default::default(),
        );
        owner.origin = SymbolOrigin::Package {
            library: "compiled".into(),
            module_path: vec!["values".into()],
        };
        let canonical = PublicLibraryTypeIdentity {
            dependency_key: "compiled".into(),
            source_path: vec!["values".into(), "Packet".into()],
            canonical: Some(owner.clone()),
            selected_provider: Some(selected.clone()),
        };
        checker
            .public_library_type_identities
            .insert("Packet".into(), canonical.clone());
        checker
            .public_library_type_identities
            .insert("FilteredAlias".into(), canonical);
        checker.public_library_type_identities.insert(
            "Legacy".into(),
            PublicLibraryTypeIdentity {
                dependency_key: "compiled".into(),
                source_path: vec!["values".into(), "Legacy".into()],
                canonical: None,
                selected_provider: Some(selected.clone()),
            },
        );
        checker
            .type_info
            .declarations
            .named_type_identities
            .insert("Packet".into(), owner);
        checker.cached_pub_libraries.insert("compiled".into(), ());
        let proof = CheckedNamespaceInterface::from_checked("facade", &path, &program, &checker)?
            .ok_or("facade namespace was not captured")?;
        assert!(proof.compiled_types["Packet"].scope_binding);
        assert!(proof.compiled_types["Packet"].canonical.is_none());
        assert!(proof.compiled_types["FilteredAlias"].canonical.is_some());
        let restored = CheckedNamespaceInterface::from_wire_value(proof.wire_value()?)?;
        assert_eq!(restored.compiled_providers, [selected]);
        let installed = restored.installable()?;
        let sealed = checker.seal_current_module_dependency_interface(
            "facade",
            &program,
            Arc::from(crate::module::exported_symbols(&program)),
            true,
        );
        assert_eq!(installed.compiled_libraries, sealed.compiled_libraries);
        assert_eq!(
            installed.public_library_type_identities,
            sealed.public_library_type_identities
        );
        Ok(())
    }

    /// Reopening a namespace must preserve each explicit argument contract under the identity the caller resolves.
    #[test]
    fn reopened_namespace_retains_explicit_function_and_method_contracts() -> Result<(), String> {
        let source = "pub model Parcel:\n    pub value: int\n    pub def inspect(self, other: Borrowed[Parcel], proof: Owned[int] = 0) -> int:\n        return other.value\n\npub def inspect(other: Borrowed[Parcel], proof: Owned[int] = 0) -> int:\n    return other.value\n";
        let program = crate::parser::parse(&crate::lexer::lex(source).map_err(|e| format!("{e:?}"))?)
            .map_err(|e| format!("{e:?}"))?;
        let path = vec!["parcels".to_owned()];
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(path.clone()));
        checker.check_test_program(&program).map_err(|e| format!("{e:?}"))?;
        let expected = checker
            .type_info()
            .declarations
            .ownership_contracts
            .iter()
            .filter(|(identity, _)| provider_input_contract(identity, &path))
            .map(|(id, contract)| (id.clone(), contract.clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(expected.len(), 2);
        let selected = CheckedNamespaceInterface::from_checked("parcels", &path, &program, &checker)?
            .ok_or("provider was not captured")?;
        let reopened = wire::restore(selected.wire_value()?)?;
        reopened.validate()?;
        let installed = reopened.installable()?;
        assert_eq!(*installed.input_contracts, expected);
        Ok(())
    }

    /// A recovered facade's public signature keeps the provider it checked against, even if another facade imports
    /// a different model under the same name. A client need not import either model to pass the returned value.
    #[test]
    fn installed_facades_retain_distinct_parameter_and_result_providers() -> Result<(), String> {
        fn program(source: &str) -> Result<Program, String> {
            let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
            crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
        }

        let record = program("pub model Fact:\n    pub value: int\n")?;
        let mut carriers = Vec::new();
        for provider in ["left_records", "right_records"] {
            let facade = program(&format!(
                "from {provider} import Fact\n\npub def find() -> Option[Fact]:\n    return None\n\npub def read(fact: Fact) -> int:\n    return fact.value\n"
            ))?;
            let name = format!("{provider}_facade");
            let path = vec![name.clone()];
            let mut checker = TypeChecker::new();
            checker.set_current_module_path(Some(path.clone()));
            checker.import_module(&record, provider);
            checker
                .check_test_program(&facade)
                .map_err(|errors| format!("{errors:?}"))?;
            let retained = CheckedNamespaceInterface::from_checked(&name, &path, &facade, &checker)?
                .ok_or("missing checked facade")?;
            let identity = retained
                .nominal_scope
                .get("Fact")
                .ok_or("missing checked Fact provider")?;
            let carrier = incan_semantics_core::body_ir::nominal_carrier_key(identity).ok_or("missing Fact carrier")?;
            let restored = retained.installable()?;
            let Some(SymbolKind::Function(read)) = restored.direct_member_symbols.get("read") else {
                return Err("missing read signature".into());
            };
            let Some(SymbolKind::Function(find)) = restored.direct_member_symbols.get("find") else {
                return Err("missing find signature".into());
            };
            let expected = ResolvedType::Named(carrier.clone());
            assert_eq!(read.params[0].ty, expected);
            assert!(
                matches!(&find.return_type, ResolvedType::Generic(_, args) if args == std::slice::from_ref(&expected))
            );
            carriers.push(carrier);
        }
        assert_ne!(carriers[0], carriers[1]);
        Ok(())
    }
}
