//! Declaration collection dispatch, aliases and their targets, function bindings, and partials.

use super::{
    AliasDecl, CallableParam, CanonicalSymbolId, CompileError, Declaration, FieldInfo, FunctionBindingInfo,
    FunctionInfo, FunctionOverloadInfo, HashMap, HashSet, ImportPath, ParamKind, PartialArg, PartialCallableSignature,
    PartialDecl, PartialProjectionInfo, PartialProjectionPreset, PartialProjectionTargetKind, ResolvedType,
    SemanticSourceTargetKind, Span, Spanned, Symbol, SymbolKind, TypeChecker, TypeInfo,
};
use crate::typechecker::ResolvedNamespaceMemberKind;

use std::{cmp::Reverse, collections::BinaryHeap};

/// The semantic kind and declaration identity selected by one projection target lookup.
struct ProjectionTarget {
    kind: SymbolKind,
    identity: Option<CanonicalSymbolId>,
}

/// One root projection waiting for the lexical head of its target path.
struct Projection<'source> {
    declaration: &'source Spanned<Declaration>,
    name: &'source str,
    target: &'source [String],
}

impl<'source> Projection<'source> {
    /// Borrow the declaration and its target directly from the source projection.
    fn from_declaration(declaration: &'source Spanned<Declaration>) -> Option<Self> {
        let (name, target) = match &declaration.node {
            Declaration::Alias(alias) => (&alias.name, &alias.target.segments),
            Declaration::Partial(partial) => (&partial.name, &partial.target.segments),
            _ => return None,
        };
        Some(Self {
            declaration,
            name,
            target,
        })
    }
}

/// Projection collection visits the first round in source order. Publishing a lexical binding wakes its
/// waiting readers at the same source-order opportunity as the previous readiness passes.
#[derive(Default)]
struct ProjectionSchedule<'source> {
    waiting: HashMap<usize, Vec<&'source str>>,
    readers: HashMap<&'source str, HashSet<usize>>,
    ready: BinaryHeap<Reverse<(usize, usize)>>,
}

impl<'source> ProjectionSchedule<'source> {
    /// Hold a blocked declaration until collection changes a consulted binding.
    fn wait_for(&mut self, index: usize, names: Vec<&'source str>) {
        for &name in &names {
            self.readers.entry(name).or_default().insert(index);
        }
        self.waiting.insert(index, names);
    }

    /// Remove the reader's previous subscriptions before scheduling it. A reader earlier than its producer already
    /// had its turn this round.
    fn publish(&mut self, name: &'source str, round: usize, producer: usize) {
        let Some(readers) = self.readers.remove(name) else {
            return;
        };
        for reader in readers {
            if let Some(names) = self.waiting.remove(&reader) {
                for key in names {
                    if let Some(subscriptions) = self.readers.get_mut(key) {
                        subscriptions.remove(&reader);
                    }
                }
                self.ready
                    .push(Reverse((round + usize::from(reader <= producer), reader)));
            }
        }
    }
}

impl TypeChecker {
    /// Resolve forward aliases and partials with a worklist indexed by consulted bindings. Failed
    /// projections keep their normal source-order diagnostics after every reachable target has been processed.
    pub(in crate::typechecker) fn collect_projection_declarations(&mut self, declarations: &[Spanned<Declaration>]) {
        let projections: Vec<_> = declarations.iter().filter_map(Projection::from_declaration).collect();
        let names: HashSet<_> = projections.iter().map(|projection| projection.name).collect();
        let mut first_round = (0..projections.len()).map(|index| (0, index));
        let mut schedule = ProjectionSchedule::default();
        while let Some((round, index)) = first_round
            .next()
            .or_else(|| schedule.ready.pop().map(|Reverse(item)| item))
        {
            let projection = &projections[index];
            let mut consulted = Vec::new();
            let target = self.resolve_projection_target(projection.target, |name| {
                if let Some(&projection) = names.get(name) {
                    consulted.push(projection);
                }
            });
            let Some(target) = target else {
                schedule.wait_for(index, consulted);
                continue;
            };
            let before = self.symbols.lookup(projection.name);
            self.collect_projection(projection, Some(target));
            if self.symbols.lookup(projection.name) != before {
                schedule.publish(projection.name, round, index);
            }
        }
        let mut unresolved: Vec<_> = schedule.waiting.into_keys().collect();
        unresolved.sort_unstable();
        for index in unresolved {
            self.collect_projection(&projections[index], None);
        }
    }

    /// Publish or diagnose a source projection from its settled target lookup. This is the same declaration
    /// boundary used by individual projection collection and the worklist.
    fn collect_projection(&mut self, projection: &Projection<'_>, target: Option<ProjectionTarget>) {
        let span = projection.declaration.span;
        self.record_check_work("header_visit", "top_level", span);
        self.validate_root_namespace(projection.name, span);
        match &projection.declaration.node {
            Declaration::Alias(alias) => self.collect_alias(alias, span, target),
            Declaration::Partial(partial) => self.collect_partial(partial, span, target),
            _ => unreachable!("only aliases and partials have projection targets"),
        }
    }

    // ========================================================================
    // First pass: collect declarations
    // ========================================================================

    /// Register a declaration in the symbol table (first pass).
    ///
    /// Dispatches to `collect_import`, `collect_model`, etc. to populate the [`SymbolTable`] with type, function,
    /// and trait definitions. Bodies are **not** validated here; that happens in
    /// [`check_declaration`](Self::check_declaration) in the second pass.
    pub fn collect_declaration(&mut self, decl: &Spanned<Declaration>) {
        if let Some(projection) = Projection::from_declaration(decl) {
            let target = self.resolve_projection_target(projection.target, |_: &str| {});
            self.collect_projection(&projection, target);
            return;
        }
        self.record_check_work("header_visit", "top_level", decl.span);
        match &decl.node {
            Declaration::Import(import) => self.collect_import(import, decl.span),
            Declaration::Const(konst) => {
                if konst.name == "__derives__" {
                    return;
                }
                self.validate_root_namespace(&konst.name, decl.span);
                self.collect_const(konst, decl.span);
            }
            Declaration::Static(static_decl) => {
                self.validate_root_namespace(&static_decl.name, decl.span);
                self.collect_static(static_decl, decl.span);
            }
            Declaration::Model(model) => {
                self.validate_root_namespace(&model.name, decl.span);
                self.collect_model(model, decl.span);
            }
            Declaration::Class(class) => {
                self.validate_root_namespace(&class.name, decl.span);
                self.collect_class(class, decl.span);
            }
            Declaration::Trait(tr) => {
                self.validate_root_namespace(&tr.name, decl.span);
                self.collect_trait(tr, decl.span);
            }
            Declaration::Alias(_) | Declaration::Partial(_) => unreachable!("projections are dispatched above"),
            Declaration::TypeAlias(a) => {
                self.validate_root_namespace(&a.name, decl.span);
                // Register the alias name as a known type so other declarations can reference it.
                let symbol_id = self.symbols.define(Symbol {
                    name: a.name.clone(),
                    kind: SymbolKind::Type(TypeInfo::TypeAlias),
                    span: decl.span,
                    scope: 0,
                });
                if self.symbols.is_active_lookup_binding(symbol_id) {
                    self.register_type_alias_target(a);
                }
            }
            Declaration::Newtype(nt) => {
                self.validate_root_namespace(&nt.name, decl.span);
                self.collect_newtype(nt, decl.span);
            }
            Declaration::Enum(en) => {
                self.validate_root_namespace(&en.name, decl.span);
                self.collect_enum(en, decl.span);
            }
            Declaration::Function(func) => {
                self.validate_root_namespace(&func.name, decl.span);
                self.collect_function(func, decl.span);
            }
            Declaration::Capability(cap) => {
                self.validate_root_namespace(&cap.name, decl.span);
                self.collect_capability(cap, decl.span);
            }
            Declaration::Docstring(_) | Declaration::TestModule(_) | Declaration::VocabBlock(_) => {}
        }
    }

    /// Register a module-level alias after concrete symbols have been collected.
    fn collect_alias(&mut self, alias: &AliasDecl, span: Span, target: Option<ProjectionTarget>) {
        let target_name = alias.target.segments.join(".");
        let Some(ProjectionTarget {
            kind,
            identity: target_identity,
        }) = target
        else {
            self.errors.push(CompileError::type_error(
                format!("Alias '{}' targets unknown symbol '{}'", alias.name, target_name),
                span,
            ));
            return;
        };

        let kind = match kind {
            SymbolKind::Function(info) => SymbolKind::Function(info),
            SymbolKind::FunctionOverloads(overloads) => SymbolKind::FunctionOverloads(overloads),
            SymbolKind::Static(info) => SymbolKind::Static(info),
            SymbolKind::Type(info) => SymbolKind::Type(info),
            SymbolKind::Trait(info) => SymbolKind::Trait(info),
            // An alias of a Rust item, imported by name or re-exported by a module, binds that item as its import does.
            SymbolKind::RustItem(info) => SymbolKind::RustItem(info),
            other => {
                self.errors.push(CompileError::type_error(
                    format!("Alias '{}' targets unsupported symbol '{}'", alias.name, target_name),
                    span,
                ));
                tracing::debug!(?other, alias = %alias.name, target = %target_name, "unsupported alias target");
                return;
            }
        };

        let target_binding_path = self.alias_target_binding_path(&alias.target.segments);
        // RFC 083/RFC 120: an alias is a binding to the existing declaration, so it carries the target's
        // identity — never a second identity minted for the alias spelling.
        let symbol = Symbol {
            name: alias.name.clone(),
            kind: kind.clone(),
            span,
            scope: 0,
        };
        let symbol_id = if let Some(binding_path) = target_binding_path {
            self.symbols
                .define_alias_binding_at_path(symbol, target_identity.clone(), binding_path)
        } else {
            self.symbols.define_alias_binding(symbol, target_identity.clone())
        };
        if self.symbols.is_active_lookup_binding(symbol_id) {
            if let Some(identity) = target_identity {
                self.type_info
                    .declarations
                    .resolved_import_identities
                    .insert(alias.name.clone(), identity);
            }
            match &kind {
                SymbolKind::Function(_) => self.record_imported_function_binding(&alias.name, &kind),
                SymbolKind::FunctionOverloads(overloads) => {
                    self.record_function_overload_binding(&alias.name, overloads);
                }
                _ => {}
            }
        }
    }

    /// Resolve the checked source import path projected by an alias target.
    pub(super) fn alias_target_binding_path(&self, segments: &[String]) -> Option<Vec<String>> {
        let (leading, rest) = segments.split_first()?;
        let mut path = self.import_binding_path(leading)?.to_vec();
        path.extend_from_slice(rest);
        Some(path)
    }

    /// Record the common metadata for any source binding that resolves to an overload set.
    pub(in crate::typechecker) fn record_function_overload_binding(
        &mut self,
        local_name: &str,
        overloads: &[FunctionOverloadInfo],
    ) {
        self.type_info
            .record_function_overloads(local_name.to_string(), overloads.to_vec());
    }

    /// Preserve the checked callable surface for an imported source binding.
    ///
    /// Local and imported functions both need a declaration-slot surface for later call lowering. The canonical
    /// owner of an import is recorded separately, but its parameter facts must travel with the local binding too:
    /// a caller cannot describe evaluated inputs against an identity alone. Overload bindings retain their existing
    /// dedicated table because a bare source name cannot distinguish their declaration spans.
    pub(in crate::typechecker) fn record_imported_function_binding(&mut self, local_name: &str, kind: &SymbolKind) {
        match kind {
            SymbolKind::Function(info) => {
                let identity = self
                    .type_info
                    .declarations
                    .resolved_import_identities
                    .get(local_name)
                    .cloned();
                self.type_info.declarations.function_bindings.insert(
                    local_name.to_string(),
                    FunctionBindingInfo {
                        is_async: info.is_async,
                        params: info.params.clone(),
                        return_type: info.return_type.clone(),
                        identity,
                    },
                );
            }
            SymbolKind::FunctionOverloads(overloads) => {
                self.record_function_overload_binding(local_name, overloads);
            }
            _ => {}
        }
    }

    /// Resolve the semantic kind and existing declaration identity together. Qualified projections use the same
    /// checked namespace as imports; an overload set carries no identity unless resolution provides one.
    fn resolve_projection_target(
        &mut self,
        segments: &[String],
        mut observe: impl FnMut(&str),
    ) -> Option<ProjectionTarget> {
        match segments {
            [name] => {
                observe(name);
                Some(ProjectionTarget {
                    kind: self.lookup_symbol(name)?.kind.clone(),
                    identity: self
                        .symbols
                        .lookup(name)
                        .and_then(|id| self.symbols.identity_of(id))
                        .cloned(),
                })
            }
            [_, _, ..] => {
                let member = self.resolve_qualified_name_observing(segments, observe).ok()?;
                let ResolvedNamespaceMemberKind::Symbol(kind) = member.kind else {
                    return None;
                };
                Some(ProjectionTarget {
                    kind,
                    identity: member.canonical,
                })
            }
            [] => None,
        }
    }

    /// Resolve a member from a source dependency module path recorded in the dependency member cache.
    pub(super) fn source_dependency_member_symbol_kind(
        &self,
        module_path: &[String],
        member: &str,
    ) -> Option<SymbolKind> {
        self.dependency_member_symbol_for_path(
            &ImportPath {
                parent_levels: 0,
                is_absolute: false,
                segments: module_path.to_vec(),
            },
            member,
        )
    }

    /// Register a module-level partial as a projected callable symbol.
    fn collect_partial(&mut self, partial: &PartialDecl, span: Span, target: Option<ProjectionTarget>) {
        let target_name = partial.target.segments.join(".");
        let Some(ProjectionTarget { kind, .. }) = target else {
            self.errors.push(CompileError::type_error(
                format!("Partial '{}' targets unknown callable '{}'", partial.name, target_name),
                span,
            ));
            return;
        };
        let target_kind = Self::partial_projection_target_kind(&kind);
        let Some((params, return_type, is_async, type_params, type_param_bounds, type_param_bound_details)) =
            Self::partial_callable_signature_from_kind(&partial.target.segments, kind)
        else {
            self.errors.push(CompileError::type_error(
                format!(
                    "Partial '{}' targets unsupported symbol '{}'; expected a function, constructor, alias, or partial",
                    partial.name, target_name
                ),
                span,
            ));
            return;
        };

        let Some(params) = self.project_partial_params(&partial.name, &target_name, params, &partial.args, span) else {
            return;
        };

        let symbol_id = self.symbols.define_with_target_kind(
            Symbol {
                name: partial.name.clone(),
                kind: SymbolKind::Function(FunctionInfo {
                    result_dependency: Default::default(),
                    params: params.clone(),
                    return_type: return_type.clone(),
                    is_async,
                    type_params,
                    type_param_bounds,
                    type_param_bound_details,
                    emitted_name: None,
                }),
                span,
                scope: 0,
            },
            SemanticSourceTargetKind::Partial,
        );
        if !self.symbols.is_active_lookup_binding(symbol_id) {
            return;
        }
        self.type_info.record_partial_projection(PartialProjectionInfo {
            name: partial.name.clone(),
            target_path: partial.target.segments.clone(),
            target_kind,
            presets: partial
                .args
                .iter()
                .map(|arg| PartialProjectionPreset {
                    name: arg.name.clone(),
                    value: arg.value.clone(),
                })
                .collect(),
        });
        let binding = FunctionBindingInfo {
            is_async,
            identity: Some(self.symbols.module_declaration_identity(
                &partial.name,
                SemanticSourceTargetKind::Partial,
                span,
            )),
            params,
            return_type,
        };
        self.type_info
            .declarations
            .function_bindings_by_span
            .insert(span, binding.clone());
        self.type_info
            .declarations
            .function_bindings
            .insert(partial.name.clone(), binding);
    }

    /// Resolve the callable surface that a top-level partial declaration projects from an already-resolved symbol.
    pub(in crate::typechecker) fn partial_callable_signature_from_kind(
        segments: &[String],
        kind: SymbolKind,
    ) -> Option<PartialCallableSignature> {
        match kind {
            SymbolKind::Function(info) => Some((
                info.params,
                info.return_type,
                info.is_async,
                info.type_params,
                info.type_param_bounds,
                info.type_param_bound_details,
            )),
            SymbolKind::Type(TypeInfo::Model(info)) => Some((
                Self::constructor_params_from_fields(&info.fields, &info.field_order),
                ResolvedType::Named(segments.last()?.clone()),
                false,
                info.type_params,
                HashMap::new(),
                HashMap::new(),
            )),
            SymbolKind::Type(TypeInfo::Class(info)) => Some((
                Self::constructor_params_from_fields(&info.fields, &info.field_order),
                ResolvedType::Named(segments.last()?.clone()),
                false,
                info.type_params,
                HashMap::new(),
                HashMap::new(),
            )),
            SymbolKind::Type(TypeInfo::Newtype(info)) => Some((
                vec![CallableParam::named("value", info.underlying, ParamKind::Normal)],
                ResolvedType::Named(segments.last()?.clone()),
                false,
                info.type_params,
                HashMap::new(),
                HashMap::new(),
            )),
            _ => None,
        }
    }

    /// Classify a resolved partial target for downstream projection consumers.
    pub(super) fn partial_projection_target_kind(kind: &SymbolKind) -> PartialProjectionTargetKind {
        match kind {
            SymbolKind::Function(_) | SymbolKind::FunctionOverloads(_) => PartialProjectionTargetKind::Function,
            SymbolKind::Type(TypeInfo::Model(_)) => PartialProjectionTargetKind::ModelConstructor,
            SymbolKind::Type(TypeInfo::Class(_)) => PartialProjectionTargetKind::ClassConstructor,
            SymbolKind::Type(TypeInfo::Newtype(_)) => PartialProjectionTargetKind::NewtypeConstructor,
            _ => PartialProjectionTargetKind::Unknown,
        }
    }

    /// Convert collected field metadata into constructor callable parameters.
    pub(super) fn constructor_params_from_fields(
        fields: &HashMap<String, FieldInfo>,
        field_order: &[String],
    ) -> Vec<CallableParam> {
        let mut used = HashSet::new();
        let mut params = Vec::with_capacity(fields.len());
        for name in field_order {
            if let Some(info) = fields.get(name) {
                used.insert(name.as_str());
                params.push(CallableParam::named_with_default(
                    name.clone(),
                    info.ty.clone(),
                    ParamKind::Normal,
                    info.has_default,
                ));
            }
        }
        let mut remaining = fields
            .iter()
            .filter(|(name, _)| !used.contains(name.as_str()))
            .collect::<Vec<_>>();
        remaining.sort_by_key(|(name, _)| *name);
        params.extend(remaining.into_iter().map(|(name, info)| {
            CallableParam::named_with_default(name.clone(), info.ty.clone(), ParamKind::Normal, info.has_default)
        }));
        params
    }

    /// Apply partial preset keywords to callable parameters by marking matching parameters defaulted.
    pub fn project_partial_params(
        &mut self,
        partial_name: &str,
        target_name: &str,
        mut params: Vec<CallableParam>,
        args: &[PartialArg],
        span: Span,
    ) -> Option<Vec<CallableParam>> {
        if args.is_empty() {
            self.errors.push(CompileError::type_error(
                format!(
                    "Partial '{partial_name}' for '{target_name}' must preset at least one keyword; use an alias for a no-op projection"
                ),
                span,
            ));
            return None;
        }

        for param in &params {
            if param.kind != ParamKind::Normal {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Partial '{partial_name}' cannot target callable '{target_name}' because parameter '{}' is a rest parameter",
                        param.name().unwrap_or("<anonymous>")
                    ),
                    span,
                ));
                return None;
            }
        }

        let mut seen = HashSet::new();
        let mut ok = true;
        for arg in args {
            if !seen.insert(arg.name.as_str()) {
                self.errors.push(CompileError::type_error(
                    format!("Partial '{partial_name}' repeats preset keyword '{}'", arg.name),
                    arg.value.span,
                ));
                ok = false;
                continue;
            }
            let Some(param) = params.iter_mut().find(|param| param.name() == Some(arg.name.as_str())) else {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Partial '{partial_name}' presets unknown parameter '{}' on target '{target_name}'",
                        arg.name
                    ),
                    arg.value.span,
                ));
                ok = false;
                continue;
            };
            if param.kind != ParamKind::Normal {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Partial '{partial_name}' cannot preset rest parameter '{}' on target '{target_name}'",
                        arg.name
                    ),
                    arg.value.span,
                ));
                ok = false;
                continue;
            }
            param.has_default = true;
        }

        ok.then_some(params)
    }

    /// Preserve a local partial's full callable surface while marking construction-time presets.
    ///
    /// [`Self::project_partial_params`] marks every preset defaulted for module partial declarations. A local
    /// [`Expr::Partial`] has the same name-overrideable default surface, plus `is_partial_preset` to preserve its
    /// residual positional rule: positional calls bind only non-preset parameters, while a named argument may replace
    /// the captured value for one invocation.
    pub fn local_partial_params(mut params: Vec<CallableParam>, args: &[PartialArg]) -> Vec<CallableParam> {
        let preset_names: HashSet<&str> = args.iter().map(|arg| arg.name.as_str()).collect();
        for param in &mut params {
            param.is_partial_preset = param.name().is_some_and(|name| preset_names.contains(name));
        }
        params
    }
}
