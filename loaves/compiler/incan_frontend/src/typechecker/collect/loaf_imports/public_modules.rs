//! Public module paths, members and namespace matches, and public module import symbols.

use super::{
    ApiDeclaration, Arc, CanonicalSymbolId, FunctionOverloadInfo, LibraryManifest, PartialProjectionInfo,
    PublicModuleMember, ResolvedType, SemanticSourceTargetKind, Span, Symbol, SymbolKind, SymbolOrigin, TypeChecker,
    TypeInfo, TypeParamExport, checked_api_declaration_is_public_namespace_member,
    checked_api_modules_for_public_namespace, checked_api_public_module_paths, checked_api_public_namespace,
    partial_export_from_api, resolved_type_from_manifest_type_ref,
};
use super::{ImportItem, LoafImport, errors};
use crate::library_manifest::PackageInternalExports;
use crate::library_manifest::package_internal::PROGRAM_ENTRIES_SCHEMA_VERSION;
use crate::symbols::CapabilityInfo;
use incan_lang::lang::conventions::ENTRYPOINT_NAME;
use incan_semantics_core::authority::ScopeValueKind;

impl TypeChecker {
    /// Return the public source spelling for one checked API declaration.
    pub(in crate::typechecker::collect) fn api_declaration_name(declaration: &ApiDeclaration) -> &str {
        declaration.name()
    }

    /// Return all derived public module namespace paths carried by the checked API artifact.
    pub(in crate::typechecker::collect) fn manifest_public_module_paths(
        manifest: &LibraryManifest,
    ) -> Vec<Vec<String>> {
        let Some(api) = manifest.contract_metadata.api.as_ref() else {
            return Vec::new();
        };
        checked_api_public_module_paths(api)
    }

    /// Return whether the checked API artifact contains this public module namespace.
    pub(in crate::typechecker) fn manifest_public_module_exists(
        manifest: &LibraryManifest,
        module_path: &[String],
    ) -> bool {
        !module_path.is_empty()
            && Self::manifest_public_module_paths(manifest)
                .iter()
                .any(|candidate| candidate == module_path)
    }

    /// Return source API modules whose public declarations participate directly in one derived namespace.
    ///
    /// A directory namespace exposes declarations from its own entrypoint and its immediate source-file children.
    /// Deeper directories remain nested namespaces rather than leaking all descendants into every ancestor.
    pub(in crate::typechecker::collect) fn api_modules_for_public_namespace<'a>(
        manifest: &'a LibraryManifest,
        module_path: &[String],
    ) -> Vec<&'a crate::api_metadata::CheckedApiMetadata> {
        let Some(api) = manifest.contract_metadata.api.as_ref() else {
            return Vec::new();
        };
        checked_api_modules_for_public_namespace(api, module_path)
    }

    /// Return the public names available directly from one derived module namespace.
    pub(in crate::typechecker::collect) fn public_module_member_names(
        manifest: &LibraryManifest,
        module_path: &[String],
    ) -> Vec<String> {
        let Some(api) = manifest.contract_metadata.api.as_ref() else {
            return Vec::new();
        };
        let Some(namespace) = checked_api_public_namespace(api, module_path) else {
            return Vec::new();
        };
        let mut names = namespace
            .members
            .into_iter()
            .map(|member| member.name)
            .chain(namespace.child_modules)
            .collect::<Vec<_>>();
        names.extend(Self::module_capability_names(manifest, module_path));
        names.sort();
        names.dedup();
        names
    }

    /// Resolve one declaration from a derived public module, preserving its authored source-module identity.
    ///
    /// External aliases carry admitted callable or nominal projections; consume those before following a target
    /// inside this manifest, since another provider's declaration is not present in the facade's source modules.
    pub(in crate::typechecker::collect) fn public_module_member(
        &mut self,
        library: &str,
        manifest: &Arc<LibraryManifest>,
        module_path: &[String],
        member: &str,
    ) -> Result<Option<PublicModuleMember>, Vec<String>> {
        let matches = Self::api_modules_for_public_namespace(manifest, module_path)
            .into_iter()
            .filter_map(|module| {
                let declarations = module
                    .declarations
                    .iter()
                    .filter(|declaration| {
                        checked_api_declaration_is_public_namespace_member(declaration)
                            && Self::api_declaration_name(declaration) == member
                    })
                    .collect::<Vec<_>>();
                (!declarations.is_empty()).then_some((module.module_path.clone(), declarations))
            })
            .collect::<Vec<_>>();
        if matches.is_empty() {
            return Ok(Self::public_capability_member(manifest, module_path, member));
        }

        let source_modules = matches
            .iter()
            .map(|(source_module, _)| source_module.join("."))
            .collect::<Vec<_>>();
        let (source_module_path, declarations) = match matches.as_slice() {
            [only] => only,
            _ => Self::namespace_own_module_match(module_path, &matches)
                .or_else(|| Self::one_declaration_behind_namespace_matches(manifest, member, &matches))
                .ok_or_else(|| source_modules.clone())?,
        };
        // Reconstruct foreign projected layouts before reading a projected declaration. The raw declaring artifact
        // spells sibling return types in its own package scope; the retained layout carries the provider-qualified
        // spellings a consumer can resolve without importing those siblings by name.
        let remapping = self.public_module_type_remapping(library, manifest, source_module_path);
        let public_path = std::iter::once(manifest.name.clone())
            .chain(module_path.iter().cloned())
            .chain(std::iter::once(member.to_string()))
            .collect::<Vec<_>>();
        let projected_canonical = manifest
            .contract_metadata
            .identity_graph
            .canonical_for_public_path(&public_path);
        let mut kinds =
            self.public_member_symbol_kinds(manifest, source_module_path, declarations, projected_canonical.as_ref());
        let mut type_alias = declarations
            .iter()
            .find_map(|declaration| Self::public_member_type_alias(manifest, source_module_path, declaration));
        let (resolved_source_module_path, resolved_source_name) =
            Self::public_member_source(manifest, declarations, source_module_path, member);
        let source_path = resolved_source_module_path
            .iter()
            .cloned()
            .chain(std::iter::once(resolved_source_name.clone()))
            .collect::<Vec<_>>();
        let overload_identities = manifest
            .contract_metadata
            .identity_graph
            .identities_for_public_source_path(&public_path, &source_path);
        // An external alias over an overload set carries no callable projection: it is one alias over several
        // signatures. Its overloads are the graph's identities at this public path, so read each from its declaring
        // Loaf's own declaration, the one the identity's span names, as a re-export at a Loaf's root reads them.
        if kinds.is_empty()
            && overload_identities.len() > 1
            && declarations
                .iter()
                .all(|declaration| matches!(declaration, ApiDeclaration::Alias(_)))
        {
            if let Some(declared) = self.external_alias_overloads(&overload_identities) {
                kinds = declared;
            }
        }
        let Some(mut kind) = Self::combined_symbol_kind(&kinds, &overload_identities) else {
            return Err(source_modules);
        };
        let canonical = overload_identities
            .first()
            .cloned()
            .flatten()
            .filter(|first| {
                overload_identities
                    .iter()
                    .all(|identity| identity.as_ref() == Some(first))
            })
            .or(projected_canonical);
        if let ([declaration], Some(identity)) = (declarations.as_slice(), canonical.as_ref()) {
            self.record_api_nominal_type_param_bounds(declaration, identity);
        }
        self.remap_symbol_kind_through_declaring_module(library, manifest, canonical.as_ref(), &mut kind);
        self.remap_symbol_kind_with_import_aliases(&mut kind, &remapping);
        if let Some((_, target)) = &mut type_alias {
            Self::remap_resolved_type_with_import_aliases(target, &remapping);
        }
        // A partial's target is spelled as its declaring module spells it, like the member's own signature above.
        let projection_remapping =
            self.remapping_through_declaring_module(library, manifest, canonical.as_ref(), &remapping);
        let partial_projection = declarations.iter().find_map(|declaration| {
            Self::public_member_partial_projection(
                manifest,
                source_module_path,
                member,
                declaration,
                &projection_remapping,
            )
        });
        self.open_package_internal_defaults(manifest, canonical.as_ref(), &mut kind);
        Self::mark_compiled_class_field_provider(&mut kind, library);
        Ok(Some(PublicModuleMember {
            kind,
            canonical,
            source_module_path: resolved_source_module_path,
            source_name: resolved_source_name,
            type_alias,
            partial_projection,
        }))
    }

    /// List public capability names for the same module that a qualified capability reference uses.
    pub(super) fn module_capability_names<'a>(
        manifest: &'a LibraryManifest,
        module: &'a [String],
    ) -> impl Iterator<Item = String> + 'a {
        manifest
            .contract_metadata
            .provider
            .module_capabilities(&manifest.name, module)
            .map(|declaration| declaration.identity.declaration_name.clone())
    }

    /// Reconstruct the compiler-only binding from the Loaf's checked capability declaration.
    pub(super) fn public_capability_member(
        manifest: &LibraryManifest,
        module: &[String],
        name: &str,
    ) -> Option<PublicModuleMember> {
        let declaration = manifest
            .contract_metadata
            .provider
            .module_capability(&manifest.name, module, name)?;
        let scope = declaration
            .scope
            .iter()
            .map(|(name, kind)| {
                let ty = match kind {
                    ScopeValueKind::Text | ScopeValueKind::PhysicalPath => ResolvedType::Str,
                    ScopeValueKind::Integer => ResolvedType::Int,
                    ScopeValueKind::Boolean => ResolvedType::Bool,
                };
                (name.clone(), ty)
            })
            .collect();
        Some(PublicModuleMember {
            kind: SymbolKind::Capability(CapabilityInfo {
                description: None,
                scope,
                requires: Vec::new(),
                is_public: true,
            }),
            canonical: Some(declaration.identity.clone()),
            source_module_path: module.to_vec(),
            source_name: name.to_owned(),
            type_alias: None,
            partial_projection: None,
        })
    }

    /// One declaration's symbol kind, or the overload set of several function declarations paired with their
    /// identities in order. Any other combination has no single public member kind.
    fn combined_symbol_kind(
        kinds: &[SymbolKind],
        overload_identities: &[Option<CanonicalSymbolId>],
    ) -> Option<SymbolKind> {
        Some(match kinds {
            [kind] => kind.clone(),
            kinds if !kinds.is_empty() && kinds.iter().all(|kind| matches!(kind, SymbolKind::Function(_))) => {
                SymbolKind::FunctionOverloads(
                    kinds
                        .iter()
                        .enumerate()
                        .filter_map(|(index, kind)| match kind {
                            SymbolKind::Function(info) => Some(FunctionOverloadInfo {
                                info: info.clone(),
                                span: Span::default(),
                                identity: overload_identities.get(index).cloned().flatten(),
                            }),
                            _ => None,
                        })
                        .collect(),
                )
            }
            _ => return None,
        })
    }

    /// Read each overload behind an external alias over an overload set from its declaring Loaf's own declaration, as
    /// a re-export at a Loaf's root reads them. Returns them only when every identity resolves to a declaration.
    fn external_alias_overloads(
        &mut self,
        overload_identities: &[Option<CanonicalSymbolId>],
    ) -> Option<Vec<SymbolKind>> {
        let mut declared = Vec::with_capacity(overload_identities.len());
        for identity in overload_identities.iter().flatten() {
            let SymbolOrigin::Package { module_path, .. } = &identity.origin else {
                break;
            };
            let Some(provider) = self.loaves.declaring_loaf(identity).map(|entry| entry.key.clone()) else {
                break;
            };
            let Some(provider_manifest) = self.loaf_manifest_or_refuse(&provider, Span::default()) else {
                break;
            };
            let provider_api = provider_manifest.contract_metadata.api.as_ref();
            let declaration = provider_api.and_then(|api| {
                api.modules
                    .iter()
                    .filter(|module| &module.module_path == module_path)
                    .flat_map(|module| module.declarations.iter())
                    .find(|declaration| {
                        matches!(declaration, ApiDeclaration::Function(function)
                            if function.name == identity.declaration_name
                                && function.anchor.span.start == identity.declaration_span.start
                                && function.anchor.span.end == identity.declaration_span.end)
                    })
            });
            let Some(mut overload) =
                declaration.and_then(|declaration| self.symbol_kind_from_api_declaration(provider_api, declaration))
            else {
                break;
            };
            let provider_remapping = self.public_library_canonical_type_remapping(&provider);
            self.remap_symbol_kind_through_declaring_module(
                &provider,
                &provider_manifest,
                Some(identity),
                &mut overload,
            );
            self.remap_symbol_kind_with_import_aliases(&mut overload, &provider_remapping);
            declared.push(overload);
        }
        (declared.len() == overload_identities.len()).then_some(declared)
    }

    /// Reconstruct each declaration shape published under one public facade member.
    fn public_member_symbol_kinds(
        &mut self,
        manifest: &LibraryManifest,
        source_module_path: &[String],
        declarations: &[&ApiDeclaration],
        projected_canonical: Option<&CanonicalSymbolId>,
    ) -> Vec<SymbolKind> {
        declarations
            .iter()
            .filter_map(|declaration| match declaration {
                ApiDeclaration::Alias(alias) => projected_canonical
                    .filter(|identity| identity.kind == SemanticSourceTargetKind::Function)
                    .and_then(|identity| self.symbol_kind_from_canonical_identity(identity))
                    .or_else(|| {
                        self.symbol_kind_from_api_declaration(manifest.contract_metadata.api.as_ref(), declaration)
                    })
                    .or_else(|| {
                        self.symbol_kind_from_api_source_path(
                            manifest,
                            &Self::api_alias_target_path(manifest, source_module_path, &alias.name, &alias.target_path),
                        )
                    })
                    .or_else(|| {
                        projected_canonical.and_then(|canonical| self.symbol_kind_from_canonical_identity(canonical))
                    }),
                _ => self.symbol_kind_from_api_declaration(manifest.contract_metadata.api.as_ref(), declaration),
            })
            .collect()
    }

    /// Resolve an alias target's source coordinates, or retain the facade member's own declaration coordinates.
    fn public_member_source(
        manifest: &LibraryManifest,
        declarations: &[&ApiDeclaration],
        source_module_path: &[String],
        member: &str,
    ) -> (Vec<String>, String) {
        declarations
            .iter()
            .find_map(|declaration| match declaration {
                ApiDeclaration::Alias(alias) => Self::api_declaration_coordinates(&Self::api_alias_target_path(
                    manifest,
                    source_module_path,
                    &alias.name,
                    &alias.target_path,
                )),
                _ => None,
            })
            .unwrap_or_else(|| (source_module_path.to_vec(), member.to_string()))
    }

    /// Read a public alias's type parameters and target through the retained declaration. Checked concrete alias
    /// projections and native unions already carry their target and need no second declaration lookup.
    pub(super) fn public_member_type_alias(
        manifest: &LibraryManifest,
        source_module_path: &[String],
        declaration: &ApiDeclaration,
    ) -> Option<(Vec<TypeParamExport>, ResolvedType)> {
        if let ApiDeclaration::Alias(alias) = declaration
            && let Some(target) = alias.projected_type.as_ref().filter(|ty| {
                ty.has_native_union() || {
                    let path = std::iter::once(manifest.name.clone())
                        .chain(source_module_path.iter().cloned())
                        .chain(std::iter::once(alias.name.clone()))
                        .collect::<Vec<_>>();
                    manifest
                        .contract_metadata
                        .identity_graph
                        .canonical_for_public_path(&path)
                        .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::TypeAlias)
                }
            })
        {
            return Some((Vec::new(), resolved_type_from_manifest_type_ref(target)));
        }
        let declaration = match declaration {
            ApiDeclaration::Alias(alias) => Self::api_declaration_at_source_path(
                manifest,
                &Self::api_alias_target_path(manifest, source_module_path, &alias.name, &alias.target_path),
            )?,
            declaration => declaration,
        };
        match declaration {
            ApiDeclaration::TypeAlias(item) => Some((
                item.type_alias.type_params.clone(),
                resolved_type_from_manifest_type_ref(&item.type_alias.target),
            )),
            _ => None,
        }
    }

    /// Preserve partial application metadata when a public namespace reaches it through a declaration alias.
    pub(super) fn public_member_partial_projection(
        manifest: &LibraryManifest,
        source_module_path: &[String],
        member: &str,
        declaration: &ApiDeclaration,
        remapping: &dyn super::import_aliases::ImportAliases,
    ) -> Option<PartialProjectionInfo> {
        let declaration = match declaration {
            ApiDeclaration::Alias(alias) => Self::api_declaration_at_source_path(
                manifest,
                &Self::api_alias_target_path(manifest, source_module_path, &alias.name, &alias.target_path),
            )?,
            declaration => declaration,
        };
        let ApiDeclaration::Partial(partial) = declaration else {
            return None;
        };
        let export = partial_export_from_api(partial);
        Self::partial_projection_from_manifest_partial(&export, member, remapping, Span::default())
    }

    /// Choose one of several source modules that each publish `member` into the same derived namespace, when the
    /// identity graph says they all publish the same declarations.
    ///
    /// Select the declaration the namespace's own module makes when an immediate child module declares the same name.
    ///
    /// A module such as `snappy` that owns the default surface of its namespace and keeps an alternative (`snappy.raw`)
    /// in a child module is not ambiguous: the own module's declaration takes precedence, as a declared member does
    /// over a child namespace, and the child stays reachable through its exact module path. Two child modules that
    /// declare the name remain ambiguous.
    pub(in crate::typechecker::collect) fn namespace_own_module_match<'m, 'a>(
        namespace_path: &[String],
        matches: &'m [(Vec<String>, Vec<&'a ApiDeclaration>)],
    ) -> Option<&'m (Vec<String>, Vec<&'a ApiDeclaration>)> {
        matches
            .iter()
            .find(|(module_path, _)| module_path.as_slice() == namespace_path)
    }

    /// A directory namespace exposes its entrypoint's declarations and its source-file children's, so a facade that
    /// re-exports a child's declaration (`pkg/mod.incn` holding `pub from loaf.pkg.inner import Greeting`) puts the
    /// name there twice. Each source module publishes the member at its own namespace path, and the identity graph
    /// records the canonical declarations there; when every module's set is the same, the spellings name one
    /// declaration and nothing is ambiguous. The declaring module's match is preferred, so the member keeps its
    /// declaration rather than a forwarding alias. Different or unproven identities stay ambiguous.
    pub(in crate::typechecker::collect) fn one_declaration_behind_namespace_matches<'m, 'a>(
        manifest: &LibraryManifest,
        member: &str,
        matches: &'m [(Vec<String>, Vec<&'a ApiDeclaration>)],
    ) -> Option<&'m (Vec<String>, Vec<&'a ApiDeclaration>)> {
        let graph = &manifest.contract_metadata.identity_graph;
        let canonicals_of = |module_path: &[String]| {
            let public_path = std::iter::once(manifest.name.clone())
                .chain(module_path.iter().cloned())
                .chain(std::iter::once(member.to_string()))
                .collect::<Vec<_>>();
            let mut canonicals = graph.canonicals_at_public_path(&public_path);
            canonicals.sort();
            canonicals
        };
        let (first, rest) = matches.split_first()?;
        let published = canonicals_of(&first.0);
        if published.is_empty()
            || rest
                .iter()
                .any(|(module_path, _)| canonicals_of(module_path) != published)
        {
            return None;
        }
        matches
            .iter()
            .find(|(_, declarations)| {
                declarations
                    .iter()
                    .any(|declaration| !matches!(declaration, ApiDeclaration::Alias(_)))
            })
            .or(Some(first))
    }

    /// Build canonical and local type spellings for API declarations consumed through public module namespaces.
    pub(in crate::typechecker::collect) fn public_module_type_remapping(
        &mut self,
        library: &str,
        manifest: &Arc<LibraryManifest>,
        owner_module_path: &[String],
    ) -> super::import_aliases::ImportRemapping {
        let remapping = self.public_library_canonical_type_remapping(library);
        self.register_pub_library_declarations(library, &remapping);
        remapping.with_spelling(self.pub_library_declaration_scope(library, manifest, owner_module_path))
    }

    /// Bind a program's own entry `main` from its project library's package-internal section (DD-0007), and return
    /// whether `import` was that import. It is only when the unit is a program of the library's package, the checked
    /// module is its entry, the import names that same module and the one item is `main`; every other import, and
    /// every other unit's import of the same name, takes the ordinary route, which refuses a `main` without `pub`.
    ///
    /// A section that lists program entries but none for this module means the module has no `main`: nothing is
    /// bound, and the program is refused as one without an entry. A library built before it listed program entries
    /// is refused with the advice to rebuild it.
    pub(in crate::typechecker::collect) fn collect_program_entry_import(
        &mut self,
        import: &LoafImport,
        items: &[ImportItem],
        span: Span,
    ) -> bool {
        let library = import.key.as_str();
        let module_path = import.module.as_slice();
        let [item] = items else {
            return false;
        };
        if item.name != ENTRYPOINT_NAME
            || self.program_entry_module.as_deref() != Some(module_path)
            || !PackageInternalExports::opened_by(self.project_library.as_deref(), library)
        {
            return false;
        }
        let Some(manifest) = self.loaf_manifest_or_refuse(library, span) else {
            return true;
        };
        let section = manifest
            .package_internal
            .as_ref()
            .filter(|section| section.schema_version >= PROGRAM_ENTRIES_SCHEMA_VERSION);
        let Some(section) = section else {
            self.errors.push(errors::project_library_lists_no_program_entries(
                library,
                module_path,
                span,
            ));
            return true;
        };
        let Some(entry) = section.program_entry(module_path) else {
            return true;
        };
        let kind = SymbolKind::Function(
            self.function_info_from_manifest(&crate::api_metadata::function_export_from_api(&entry.function)),
        );
        let mut binding_path = self.loaf_binding_root(library);
        binding_path.extend(module_path.iter().cloned());
        binding_path.push(item.name.clone());
        let member = PublicModuleMember {
            kind,
            canonical: entry.identity.hydrate(),
            source_module_path: module_path.to_vec(),
            source_name: item.name.clone(),
            type_alias: None,
            partial_projection: None,
        };
        let local_name = Self::import_item_local_name(item);
        self.define_pub_module_import_symbol(library, local_name, binding_path, member, span);
        true
    }

    /// Define one declaration imported through a derived public module namespace, retaining provider identity for
    /// both nominal types and trait types so an imported alias matches its declaring-module signature spelling.
    pub(in crate::typechecker::collect) fn define_pub_module_import_symbol(
        &mut self,
        library: &str,
        local_name: String,
        binding_path: Vec<String>,
        member: PublicModuleMember,
        span: Span,
    ) {
        let type_alias_target = member
            .type_alias
            .map(|(type_params, target)| crate::typechecker::TypeAliasTarget {
                type_params: type_params.iter().map(|param| param.name.clone()).collect(),
                target,
                nominal_identities: Default::default(),
            });
        let mut partial_projection = member.partial_projection;
        let canonical = member.canonical;
        let source_module_path = member.source_module_path;
        let source_name = member.source_name;
        let mut kind = member.kind;
        Self::mark_compiled_class_field_provider(&mut kind, library);
        let symbol_id = self.symbols.define_import_binding_at_path(
            Symbol {
                name: local_name.clone(),
                kind: kind.clone(),
                span,
                scope: 0,
            },
            canonical.clone(),
            binding_path,
        );
        if !self.symbols.is_active_lookup_binding(symbol_id) {
            return;
        }
        if let Some(identity) = canonical {
            self.type_info
                .declarations
                .resolved_import_identities
                .insert(local_name.clone(), identity);
        }

        if let Some(target) = type_alias_target {
            self.set_type_alias_target(local_name.clone(), target);
        }
        self.record_imported_function_binding(&local_name, &kind);
        if let Some(projection) = &mut partial_projection {
            projection.name.clone_from(&local_name);
        }
        if let Some(projection) = partial_projection {
            self.type_info.record_partial_projection(projection);
        }
        if let Some(target_kind) = Self::source_target_kind(&kind) {
            let mut target_path = self.loaf_binding_root(library);
            target_path.extend(source_module_path.clone());
            self.source_import_targets.insert(
                local_name.clone(),
                crate::typechecker::SourceTargetInfo {
                    module_path: target_path,
                    name: source_name.clone(),
                    kind: target_kind.to_string(),
                },
            );
        }
        if matches!(
            kind,
            SymbolKind::Type(TypeInfo::Model(_) | TypeInfo::Class(_) | TypeInfo::Enum(_) | TypeInfo::Newtype(_))
                | SymbolKind::Trait(_)
        ) {
            let mut source_path = source_module_path;
            source_path.push(source_name);
            let declaration_identity = self
                .type_info
                .declarations
                .resolved_import_identities
                .get(&local_name)
                .cloned();
            let identity = self.admitted_public_type_identity(library, &source_path, declaration_identity);
            self.public_library_type_identities.insert(local_name, identity);
        }
    }
}
