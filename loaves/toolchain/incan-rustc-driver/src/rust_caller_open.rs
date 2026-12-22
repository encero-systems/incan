//! The defining library's checked generic declarations and their native publication outcomes.

use std::collections::BTreeMap;

use incan_frontend::api_metadata::{ApiDeclaration, ApiMethod};
use incan_frontend::library_manifest::{
    LibraryManifest, MemberVisibilityExport, MethodExport, TypeBoundExport, TypeParamExport,
};
use incan_lang::interop::RustFunctionSig;
use incan_lang::lang::derives::{self, DeriveId};
use incan_lang::lang::operators::{self, OperatorId};
use incan_lang::lang::traits::{self, TraitId};
use incan_lowering::{OpenBinder, OpenDeclaration, OpenMethod, OpenSourceBound};
use incan_semantics_core::{
    CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin, encode_checked_declaration_property,
};

/// One selected library's open publication request and each declaration's exact outcome.
#[derive(Default)]
pub(crate) struct OpenCallables {
    enabled: bool,
    declarations: BTreeMap<CanonicalSymbolId, OpenDeclaration>,
    outcomes: BTreeMap<String, String>,
    traits: crate::rust_caller_traits::SourceTraits,
}

impl OpenCallables {
    /// Queue the public generic bodies owned by this Loaf once, including its checked public aliases.
    pub(crate) fn select(manifest: Option<&LibraryManifest>, enabled: bool) -> Self {
        let Some(manifest) = manifest.filter(|_| enabled) else {
            return Self::default();
        };
        let graph = &manifest.contract_metadata.identity_graph;
        let mut publication = Self {
            enabled,
            traits: crate::rust_caller_traits::SourceTraits::checked(manifest),
            ..Self::default()
        };
        let functions = manifest
            .exports
            .functions
            .iter()
            .map(|function| (function.name.as_str(), function));
        let aliases = manifest.exports.aliases.iter().filter_map(|alias| {
            alias
                .projected_function
                .as_ref()
                .map(|function| (alias.name.as_str(), function))
        });
        for (name, function) in functions.chain(aliases) {
            if function.type_params.is_empty() {
                continue;
            }
            let Some(identity) = graph.canonical_for_public_name(name) else {
                continue;
            };
            if !matches!(&identity.origin, SymbolOrigin::Package { library, .. } if library == &manifest.name) {
                continue;
            }
            publication.add(identity, function.type_params.iter(), None);
        }
        let models = manifest
            .exports
            .models
            .iter()
            .map(|model| (&model.name, &model.type_params, &model.methods));
        let classes = manifest
            .exports
            .classes
            .iter()
            .map(|model| (&model.name, &model.type_params, &model.methods));
        let newtypes = manifest
            .exports
            .newtypes
            .iter()
            .filter(|value| !value.is_rusttype)
            .map(|value| (&value.name, &value.type_params, &value.methods));
        for (name, binders, methods) in models.chain(classes).chain(newtypes) {
            if !binders.is_empty()
                && let Some(nominal) = graph.canonical_for_public_name(name)
            {
                publication.add_methods(nominal, binders, methods.iter().map(Method::from_export));
            }
        }
        publication.add_nested(manifest);
        publication
    }

    /// Keep a single native item per canonical callable, including when a public alias reaches it first.
    fn add<'a>(
        &mut self,
        identity: CanonicalSymbolId,
        binders: impl Iterator<Item = &'a TypeParamExport>,
        method: Option<OpenMethod>,
    ) {
        let key = encode_checked_declaration_property(&identity);
        if self.outcomes.contains_key(&key) || self.declarations.contains_key(&identity) {
            return;
        }
        let public = method.as_ref().is_none_or(|method| method.public);
        let header = binders
            .map(|parameter| {
                let bounds = parameter
                    .bounds
                    .iter()
                    .map(|bound| native_bound(bound, &self.traits))
                    .collect::<Result<_, _>>()?;
                Ok(OpenBinder {
                    name: parameter.name.clone(),
                    bounds,
                })
            })
            .collect::<Result<Vec<_>, String>>();
        match header {
            Ok(parameters) => {
                self.declarations.insert(
                    identity,
                    OpenDeclaration {
                        parameters,
                        method,
                        source_self: incan_lowering::OpenSelf::Inherent,
                    },
                );
                if public {
                    self.outcomes.insert(key, String::new());
                }
            }
            Err(reason) => {
                tracing::debug!(target: "incan::invocation", name = %identity.declaration_name, %reason, "open native signature refused");
                self.outcomes.insert(key, reason);
            }
        }
    }

    /// Discover checked native candidates in the standard package's unflattened namespaces.
    fn add_nested(&mut self, manifest: &LibraryManifest) {
        let Some(api) = &manifest.contract_metadata.api else {
            return;
        };
        let mut identities = BTreeMap::<_, Option<_>>::new();
        for entry in &manifest.contract_metadata.identity_graph.exports {
            let Some(identity) = entry.canonical.as_ref().and_then(|identity| identity.hydrate()) else {
                continue;
            };
            let SymbolOrigin::Package { library, module_path } = &identity.origin else {
                continue;
            };
            if library != &manifest.name
                || !matches!(
                    identity.kind,
                    SemanticSourceTargetKind::Function
                        | SemanticSourceTargetKind::Model
                        | SemanticSourceTargetKind::Class
                        | SemanticSourceTargetKind::Newtype
                )
            {
                continue;
            }
            let key = (module_path.clone(), identity.declaration_name.clone());
            identities
                .entry(key)
                .and_modify(|previous| {
                    if previous.as_ref() != Some(&identity) {
                        *previous = None;
                    }
                })
                .or_insert(Some(identity));
        }
        for module in &api.modules {
            for declaration in &module.declarations {
                let key = (module.module_path.clone(), declaration.name().to_owned());
                let Some(Some(identity)) = identities.get(&key) else {
                    continue;
                };
                match declaration {
                    ApiDeclaration::Function(function) if !function.type_params.is_empty() => {
                        self.add(identity.clone(), function.type_params.iter(), None)
                    }
                    ApiDeclaration::Model(model) if !model.type_params.is_empty() => self.add_methods(
                        identity.clone(),
                        &model.type_params,
                        model.methods.iter().map(Method::from_api),
                    ),
                    ApiDeclaration::Class(class) if !class.type_params.is_empty() => self.add_methods(
                        identity.clone(),
                        &class.type_params,
                        class.methods.iter().map(Method::from_api),
                    ),
                    ApiDeclaration::Newtype(value) if !value.is_rusttype && !value.type_params.is_empty() => self
                        .add_methods(
                            identity.clone(),
                            &value.type_params,
                            value.methods.iter().map(Method::from_api),
                        ),
                    _ => {}
                }
            }
        }
    }

    /// Select only unambiguous inherent names with checked implementations on the same declaring type.
    fn add_methods<'a>(
        &mut self,
        nominal: CanonicalSymbolId,
        binders: &[TypeParamExport],
        methods: impl Iterator<Item = Method<'a>> + Clone,
    ) {
        let mut counts = BTreeMap::<_, usize>::new();
        for method in methods.clone() {
            *counts.entry(method.name).or_default() += 1;
        }
        for method in methods {
            let Some(identity) = method.identity else { continue };
            if counts.get(method.name) != Some(&1) {
                self.outcomes.insert(
                    encode_checked_declaration_property(&identity),
                    format!("overloaded inherent method `{}` has no unique Rust name", method.name),
                );
                continue;
            }
            let owner = OpenMethod {
                nominal: nominal.clone(),
                name: method.name.to_owned(),
                binders: binders.len(),
                receiver: method.receiver,
                public: method.public,
            };
            self.add(identity, binders.iter().chain(method.binders), Some(owner));
        }
    }

    /// Lower selected declarations with the current attempt's complete native layout table.
    pub(crate) fn lower(
        &mut self,
        ready: &mut incan_lowering::ReadyUnit,
        modules: &[incan_semantics_core::body_ir::BodyIrModule],
        sources: &[String],
        files: &[String],
    ) -> Result<(), String> {
        if self.enabled {
            ready.enable_open_native_layouts();
        }
        self.publish(|declarations, traits| ready.publish_open_callables(declarations, traits, modules, sources, files))
    }

    /// Retain the same selected Rust open declarations in the native checked owner roster.
    pub(crate) fn prepare_native(
        &mut self,
        frames: &mut incan_lowering::PreparedOrdinaryFrames,
        tables: &mut incan_lowering::OrdinaryDeclarationTables,
        modules: &[incan_semantics_core::body_ir::BodyIrModule],
        sources: &[String],
        files: &[String],
    ) -> Result<(), String> {
        self.publish(|declarations, traits| {
            frames.publish_open_callables(tables, declarations, traits, modules, sources, files)
        })
    }

    /// Keep exact refusal receipts for the selected public declarations across native placements.
    fn publish(
        &mut self,
        declare: impl FnOnce(
            &BTreeMap<CanonicalSymbolId, OpenDeclaration>,
            &BTreeMap<CanonicalSymbolId, incan_lowering::OpenSourceTrait>,
        ) -> Result<BTreeMap<CanonicalSymbolId, String>, String>,
    ) -> Result<(), String> {
        if self.declarations.is_empty() {
            return Ok(());
        }
        let traits = self.traits.take_selected(&self.declarations);
        let refused = declare(&self.declarations, &traits)?;
        for identity in traits.keys() {
            self.outcomes
                .insert(encode_checked_declaration_property(identity), String::new());
        }
        for (identity, reason) in refused {
            tracing::debug!(target: "incan::invocation", name = %identity.declaration_name, %reason, "open native callable refused");
            self.outcomes
                .insert(encode_checked_declaration_property(&identity), reason);
        }
        Ok(())
    }

    /// Publish refusal evidence with the same checked interface the Rust caller projects.
    pub(crate) fn finish(self, manifest: Option<&mut LibraryManifest>) {
        if let Some(manifest) = manifest {
            manifest.contract_metadata.provider.open_native_callables = self.outcomes;
        }
    }
}

/// The same checked method selection at a Loaf root or in a nested public namespace.
struct Method<'a> {
    identity: Option<CanonicalSymbolId>,
    name: &'a str,
    binders: &'a [TypeParamExport],
    receiver: bool,
    public: bool,
}

impl<'a> Method<'a> {
    /// Select a direct public inherent implementation from a checked root export.
    fn from_export(method: &'a MethodExport) -> Self {
        let selected = method.has_body && method.alias_of.is_none();
        Self {
            identity: method
                .canonical
                .as_ref()
                .filter(|_| selected)
                .and_then(|identity| identity.hydrate()),
            name: &method.name,
            binders: &method.type_params,
            receiver: method.receiver.is_some(),
            public: method.visibility == MemberVisibilityExport::Public,
        }
    }

    /// Select that same checked implementation in a nested namespace.
    fn from_api(method: &'a ApiMethod) -> Self {
        let selected = method.has_body && method.alias_of.is_none();
        Self {
            identity: method
                .canonical
                .as_ref()
                .filter(|_| selected)
                .and_then(|identity| identity.hydrate()),
            name: &method.name,
            binders: &method.type_params,
            receiver: method.receiver.is_some(),
            public: method.visibility == MemberVisibilityExport::Public,
        }
    }
}

/// Project the checked builtin or imported Rust trait's native identity.
pub(crate) fn native_bound(
    bound: &TypeBoundExport,
    source: &crate::rust_caller_traits::SourceTraits,
) -> Result<OpenSourceBound, String> {
    let written = bound.source_name.as_deref().unwrap_or(&bound.name);
    if bound.inferred
        && let Some(operator) = operators::from_str(&bound.name)
    {
        return inferred_operator_bound(operator).map(|path| OpenSourceBound {
            path,
            arguments: Vec::new(),
        });
    }
    let path = source
        .bound(bound)
        .or_else(|| {
            traits::from_bound_str(&bound.name)
                .and_then(native_builtin_bound)
                .or_else(|| {
                    let copy = derives::as_str(DeriveId::Copy);
                    (written == copy
                        && bound.module_path == incan_lang::lang::stdlib::trait_method_module_segments(copy))
                    .then(|| derives::rust_ownership_trait_paths(DeriveId::Copy).first().copied())
                    .flatten()
                })
                .or_else(|| bound.name.strip_prefix("rust::"))
                .or_else(|| bound.name.strip_prefix("::"))
                .map(str::to_owned)
        })
        .ok_or_else(|| format!("bound `{written}` has no Rust trait the host can name"))?;
    let arguments = bound
        .type_args
        .iter()
        .map(crate::rust_caller_traits::semantic_type)
        .collect();
    Ok(OpenSourceBound { path, arguments })
}

/// Keep checker-inferred comparisons and refuse arithmetic whose operation depends on the concrete type.
fn inferred_operator_bound(operator: OperatorId) -> Result<String, String> {
    let trait_name = match operator {
        OperatorId::EqEq | OperatorId::NotEq | OperatorId::In => return Ok("core::cmp::PartialEq".into()),
        OperatorId::Lt | OperatorId::LtEq | OperatorId::Gt | OperatorId::GtEq => {
            return Ok("core::cmp::PartialOrd".into());
        }
        OperatorId::Plus => "Add",
        OperatorId::Minus => "Sub",
        OperatorId::Star => "Mul",
        _ => return Err(format!("open operator {operator:?} requires an explicit trait bound")),
    };
    let symbol = operators::info_for(operator).spellings[0];
    Err(format!(
        "open operator `{symbol}` requires a declared `{trait_name}[Rhs, Output]` bound"
    ))
}

/// Choose the Rust identities that preserve the supported checked builtin predicates.
fn native_builtin_bound(id: TraitId) -> Option<&'static str> {
    traits::rust_paths(id).first().copied().or(match id {
        TraitId::Debug => Some("core::fmt::Debug"),
        TraitId::Display => Some("core::fmt::Display"),
        TraitId::PartialEq => Some("core::cmp::PartialEq"),
        TraitId::PartialOrd => Some("core::cmp::PartialOrd"),
        TraitId::Ord => Some("core::cmp::Ord"),
        TraitId::Hash => Some("core::hash::Hash"),
        _ => None,
    })
}

/// Retain the predicates rustc reports for the actual native item, including inferred ownership requirements.
pub(crate) fn predicates(function: &RustFunctionSig, provider_alias: Option<&str>) -> Result<String, String> {
    if function.type_params.is_empty() {
        return Ok(String::new());
    }
    let mut predicates = Vec::new();
    for bound in &function.bounds {
        if !function.type_params.contains(&bound.self_type) || !bound.path.contains("::") {
            return Err(format!(
                "cannot project native predicate {}: {}",
                bound.self_type, bound.path
            ));
        }
        let arguments = bound
            .type_arguments
            .iter()
            .cloned()
            .chain(
                bound
                    .associated_type_bindings
                    .iter()
                    .map(|binding| format!("{} = {}", binding.name, binding.value_path)),
            )
            .collect::<Vec<_>>();
        let application = if arguments.is_empty() {
            String::new()
        } else {
            format!("<{}>", arguments.join(", "))
        };
        let path = match (provider_alias, bound.path.split_once("::")) {
            (Some(alias), Some((_, name))) if name.starts_with("__incan_source_trait_") => format!("{alias}::{name}"),
            _ => bound.path.clone(),
        };
        predicates.push(format!("{}: ::{path}{application}", bound.self_type));
    }
    if predicates.is_empty() {
        return Ok(String::new());
    }
    Ok(format!(" where {}", predicates.join(", ")))
}

/// Render native binders in their declared order for a caller wrapper's signature and invocation.
pub(crate) fn generic_arguments(function: &RustFunctionSig) -> String {
    if function.type_params.is_empty() {
        return String::new();
    }
    format!("<{}>", function.type_params.join(", "))
}
