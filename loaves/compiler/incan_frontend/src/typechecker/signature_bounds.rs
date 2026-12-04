//! Bounds supplied by trait instantiations in callable signatures.

use super::{
    CallableParam, CanonicalSymbolId, HashMap, HashSet, MethodInfo, ResolvedType, Span, Symbol, SymbolId, SymbolKind,
    TypeBoundInfo, TypeChecker, TypeInfo, declaration_name,
};
use crate::ast::{Declaration, Spanned};
use crate::symbols::FunctionInfo;

/// Additional bounds in parameter and annotation order for one checked callable.
pub(super) type SignatureBounds = Vec<(String, TypeBoundInfo)>;

impl TypeChecker {
    /// Find the obligations a callable acquires from its parameter and return types. The nominal table holds the
    /// resolved trait contracts, including imported ones. Only this callable's own binders receive obligations.
    fn supplied_signature_bounds(
        &self,
        type_params: &[String],
        params: &[CallableParam],
        returned: &ResolvedType,
        declared: &HashMap<String, Vec<TypeBoundInfo>>,
    ) -> SignatureBounds {
        if type_params.is_empty() || self.nominal_type_param_bounds.is_empty() {
            return Vec::new();
        }
        let mut supplied = Vec::new();
        for ty in params.iter().map(|param| &param.ty).chain([returned]) {
            self.visit_signature_type_bounds(ty, type_params, declared, &mut supplied);
        }
        supplied
    }

    /// Find trait applications in the resolved signature and substitute that application's arguments into its
    /// requirements. A model, class, enum or newtype application has no authority to supply callable bounds.
    fn visit_signature_type_bounds(
        &self,
        ty: &ResolvedType,
        type_params: &[String],
        declared: &HashMap<String, Vec<TypeBoundInfo>>,
        supplied: &mut SignatureBounds,
    ) {
        let visit = |ty, supplied: &mut SignatureBounds| {
            self.visit_signature_type_bounds(ty, type_params, declared, supplied);
        };
        match ty {
            ResolvedType::Generic(name, args) => {
                if self.lookup_semantic_trait_info(name).is_some()
                    && let Some(parameters) = self.declared_nominal_bounds(name)
                    && parameters.len() == args.len()
                {
                    self.supply_trait_argument_bounds(parameters, args, type_params, declared, supplied);
                }
                for arg in args {
                    visit(arg, supplied);
                }
            }
            ResolvedType::Function(params, returned) => {
                for param in params {
                    visit(&param.ty, supplied);
                }
                visit(returned, supplied);
            }
            ResolvedType::Tuple(items) => {
                for item in items {
                    visit(item, supplied);
                }
            }
            ResolvedType::FrozenList(item)
            | ResolvedType::FrozenSet(item)
            | ResolvedType::TypeToken(item)
            | ResolvedType::Ref(item)
            | ResolvedType::RefMut(item) => visit(item, supplied),
            ResolvedType::FrozenDict(key, value) => {
                visit(key, supplied);
                visit(value, supplied);
            }
            _ => {}
        }
    }

    /// Build each trait application's sibling substitution only when it supplies an obligation. Keep the existing
    /// checked bound representation so these obligations are enforced at concrete calls and travel with exports.
    fn supply_trait_argument_bounds(
        &self,
        parameters: &super::nominal_type_param_bounds::NominalTypeParamBounds,
        args: &[ResolvedType],
        type_params: &[String],
        declared: &HashMap<String, Vec<TypeBoundInfo>>,
        supplied: &mut SignatureBounds,
    ) {
        let mut bindings = None;
        for ((_, bounds), argument) in parameters.iter().zip(args) {
            let (ResolvedType::TypeVar(binder) | ResolvedType::Named(binder)) = argument else {
                continue;
            };
            if bounds.is_empty() || !type_params.contains(binder) {
                continue;
            }
            let bindings = bindings.get_or_insert_with(|| {
                parameters
                    .iter()
                    .zip(args)
                    .map(|((name, _), argument)| (name.clone(), argument.clone()))
                    .collect()
            });
            for bound in bounds {
                let mut bound = bound.clone();
                bound.inferred = false;
                for argument in &mut bound.type_args {
                    *argument = crate::resolved_type_subst::substitute_resolved_type(argument, bindings);
                }
                let already_proven = declared
                    .get(binder)
                    .into_iter()
                    .flatten()
                    .chain(
                        supplied
                            .iter()
                            .filter(|(parameter, _)| parameter == binder)
                            .map(|(_, bound)| bound),
                    )
                    .any(|existing| {
                        if bound.type_args.is_empty() {
                            self.type_bound_implies_bound_info(existing, &bound, &HashMap::new(), &HashMap::new())
                        } else {
                            existing.type_args == bound.type_args && self.type_bound_names_match(existing, &bound)
                        }
                    });
                if !already_proven {
                    supplied.push((binder.clone(), bound));
                }
            }
        }
    }

    /// Give a callable's frame the same supplied obligations as its collected signature before checking annotations,
    /// defaults or statements. The written bounds still resolve in the lexical scope and own their diagnostics.
    pub(super) fn activate_signature_bounds(&self, span: Span, bounds: &mut HashMap<String, Vec<TypeBoundInfo>>) {
        if let Some(supplied) = self.callable_signature_bounds.get(&span) {
            for (parameter, bound) in supplied {
                bounds.entry(parameter.clone()).or_default().push(bound.clone());
            }
        }
    }
}

/// Update both views consumed by the ordinary generic call checker and by library publication.
fn add_signature_bounds(
    supplied: &SignatureBounds,
    names: &mut HashMap<String, Vec<String>>,
    details: &mut HashMap<String, Vec<TypeBoundInfo>>,
) {
    for (parameter, bound) in supplied {
        let name_list = names.entry(parameter.clone()).or_default();
        if !name_list.contains(&bound.name) {
            name_list.push(bound.name.clone());
        }
        details.entry(parameter.clone()).or_default().push(bound.clone());
    }
}

impl TypeChecker {
    /// Settle trait-derived obligations after forward references and nominal contracts have been collected. Reuse
    /// each declaration's obligations across its name bindings, overload tables, and lexical checking frame.
    pub(super) fn record_callable_signature_bounds(&mut self, declarations: &[Spanned<Declaration>]) {
        if self.nominal_type_param_bounds.is_empty() {
            return;
        }
        let mut supplied = HashMap::new();
        let mut changed = HashSet::new();
        let mut changed_owners = HashSet::new();
        let mut seen = HashSet::new();
        for declaration in declarations {
            let Some(name) = declaration_name(declaration) else {
                continue;
            };
            let Some(id) = self.symbols.lookup(name) else {
                continue;
            };
            let Some(symbol) = self.symbols.get(id) else {
                continue;
            };
            let owns_symbol = match &symbol.kind {
                SymbolKind::FunctionOverloads(overloads) => {
                    overloads.iter().any(|overload| overload.span == declaration.span)
                }
                _ => symbol.span == declaration.span,
            };
            if !owns_symbol || matches!(declaration.node, Declaration::Alias(_)) || !seen.insert(id) {
                continue;
            }
            let previous_count = supplied.len();
            self.collect_symbol_signature_bounds(id, symbol, &mut supplied);
            if supplied.len() != previous_count {
                changed.insert(id);
                changed_owners.extend(self.symbols.identity_of(id).cloned());
            }
        }

        if supplied.is_empty() {
            return;
        }
        seen.clear();
        // Direct names and aliases carry the same declaration identities. Overload metadata has a second consumer
        // in the checked declaration view, so both lookups must see the same obligations.
        for declaration in declarations {
            let Some(name) = declaration_name(declaration) else {
                continue;
            };
            let Some(id) = self.symbols.lookup(name) else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            let identity = self.symbols.identity_of(id);
            let affected = changed.contains(&id)
                || identity.is_some_and(|identity| changed_owners.contains(identity))
                || matches!(declaration.node, Declaration::Alias(_)) && self.symbols.get(id).is_some_and(|symbol| {
                    matches!(&symbol.kind, SymbolKind::FunctionOverloads(overloads) if overloads.iter().any(|overload| {
                        overload.identity.as_ref().is_some_and(|identity| supplied.contains_key(identity))
                    }))
                });
            if !affected {
                continue;
            }
            let identity = identity.cloned();
            if let Some(symbol) = self.symbols.get_mut(id)
                && apply_symbol_signature_bounds(&mut symbol.kind, identity.as_ref(), &supplied)
                && let SymbolKind::FunctionOverloads(overloads) = &symbol.kind
            {
                self.type_info
                    .record_function_overloads(name.to_owned(), overloads.clone());
            }
        }
        self.callable_signature_bounds.extend(
            supplied
                .into_iter()
                .map(|(identity, bounds)| (identity.declaration_span, bounds)),
        );
    }

    /// Find a source symbol's unique function or method signatures, skipping alias copies of the same method.
    fn collect_symbol_signature_bounds(
        &self,
        id: SymbolId,
        symbol: &Symbol,
        supplied: &mut HashMap<CanonicalSymbolId, SignatureBounds>,
    ) {
        let mut record = |identity: Option<&CanonicalSymbolId>,
                          type_params: &[String],
                          params: &[CallableParam],
                          returned: &ResolvedType,
                          declared: &HashMap<String, Vec<TypeBoundInfo>>| {
            if let Some(identity) = identity {
                let bounds = self.supplied_signature_bounds(type_params, params, returned, declared);
                if !bounds.is_empty() {
                    supplied.insert(identity.clone(), bounds);
                }
            }
        };
        match &symbol.kind {
            SymbolKind::Function(info) => record(
                self.symbols.identity_of(id),
                &info.type_params,
                &info.params,
                &info.return_type,
                &info.type_param_bound_details,
            ),
            SymbolKind::FunctionOverloads(overloads) => {
                for overload in overloads {
                    let info = &overload.info;
                    record(
                        overload.identity.as_ref(),
                        &info.type_params,
                        &info.params,
                        &info.return_type,
                        &info.type_param_bound_details,
                    );
                }
            }
            kind => {
                for method in direct_method_signatures(kind) {
                    if method.alias_of.is_none()
                        && let Some(identity) = method.identity.as_ref()
                        && self
                            .symbols
                            .identity_of(id)
                            .is_some_and(|owner| owner.origin == identity.origin)
                        && method.owner.as_deref().is_none_or(|owner| owner == symbol.name)
                    {
                        record(
                            Some(identity),
                            &method.type_params,
                            &method.params,
                            &method.return_type,
                            &method.type_param_bound_details,
                        );
                    }
                }
            }
        }
    }
}

/// Read one signature per method overload. Trait methods have only the primary table.
fn direct_method_signatures(kind: &SymbolKind) -> impl Iterator<Item = &MethodInfo> {
    let (groups, primary) = match kind {
        SymbolKind::Type(TypeInfo::Class(info)) => (Some(&info.method_overloads), None),
        SymbolKind::Type(TypeInfo::Model(info)) => (Some(&info.method_overloads), None),
        SymbolKind::Type(TypeInfo::Enum(info)) => (Some(&info.method_overloads), None),
        SymbolKind::Type(TypeInfo::Newtype(info)) => (Some(&info.method_overloads), None),
        SymbolKind::Trait(info) => (None, Some(&info.methods)),
        _ => (None, None),
    };
    groups
        .into_iter()
        .flat_map(|groups| groups.values().flatten())
        .chain(primary.into_iter().flat_map(|methods| methods.values()))
}

/// Apply one declaration's obligations to each of its stored callable copies.
fn apply_symbol_signature_bounds(
    kind: &mut SymbolKind,
    identity: Option<&CanonicalSymbolId>,
    supplied: &HashMap<CanonicalSymbolId, SignatureBounds>,
) -> bool {
    let apply_function = |identity: Option<&CanonicalSymbolId>, info: &mut FunctionInfo| {
        if let Some(bounds) = identity.and_then(|id| supplied.get(id)) {
            add_signature_bounds(bounds, &mut info.type_param_bounds, &mut info.type_param_bound_details);
            true
        } else {
            false
        }
    };
    let (primary, groups) = match kind {
        SymbolKind::Function(info) => return apply_function(identity, info),
        SymbolKind::FunctionOverloads(overloads) => {
            let mut changed = false;
            for overload in overloads {
                changed |= apply_function(overload.identity.as_ref(), &mut overload.info);
            }
            return changed;
        }
        SymbolKind::Type(TypeInfo::Class(info)) => (&mut info.methods, Some(&mut info.method_overloads)),
        SymbolKind::Type(TypeInfo::Model(info)) => (&mut info.methods, Some(&mut info.method_overloads)),
        SymbolKind::Type(TypeInfo::Enum(info)) => (&mut info.methods, Some(&mut info.method_overloads)),
        SymbolKind::Type(TypeInfo::Newtype(info)) => (&mut info.methods, Some(&mut info.method_overloads)),
        SymbolKind::Trait(info) => (&mut info.methods, None),
        _ => return false,
    };
    for method in primary
        .values_mut()
        .chain(groups.into_iter().flat_map(|groups| groups.values_mut().flatten()))
    {
        if let Some(bounds) = method.identity.as_ref().and_then(|identity| supplied.get(identity)) {
            add_signature_bounds(
                bounds,
                &mut method.type_param_bounds,
                &mut method.type_param_bound_details,
            );
        }
    }
    false
}
