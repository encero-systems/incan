//! Project authored function-type inputs at the checker and executable boundaries.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_lang::lang::types::ownership::{self, OwnershipMode};
use incan_semantics_core::{
    CanonicalSymbolId, IncanInputAccess, IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use crate::ast::{Expr, Span, Spanned};
use crate::symbols::{CallableParam, ResolvedType};
use crate::typechecker::{TypeCheckInfo, TypeChecker};

/// A named value can accept a shared input without `Clone` only if its settled frame already borrows the slot.
struct CallableCloneRequirement<'a> {
    /// Declaration chosen at the conversion site.
    target: &'a CanonicalSymbolId,
    /// Position of the source parameter in that declaration.
    slot: usize,
    /// Authored name of the source parameter.
    parameter: &'a str,
    /// Checked type of the input, with diagnostic spelling projected only on refusal.
    input: &'a ResolvedType,
    /// The function value expression, where the implicit clone would be introduced.
    site: Span,
}

/// Access supported by the fixed frame of an Incan function type.
pub(super) fn function_input_access(mode: OwnershipMode) -> Option<IncanInputAccess> {
    match mode {
        OwnershipMode::Owned => Some(IncanInputAccess::Owned),
        OwnershipMode::Borrowed => Some(IncanInputAccess::Shared),
        OwnershipMode::BorrowedMut | OwnershipMode::Reference => None,
    }
}

impl TypeChecker {
    /// An owning invocation needs whole-body transfer and cleanup proof. A shared-only invocation uses the
    /// ordinary borrow-conflict pass and the reference ABI carried by the callable's input slots.
    pub(super) fn note_held_function_input_modes(&mut self, parameters: &[CallableParam]) -> bool {
        let mut shared = false;
        for parameter in parameters {
            match self.function_input_mode(&parameter.ty) {
                Some((IncanInputAccess::Owned, _)) => return true,
                Some((IncanInputAccess::Shared, _)) => shared = true,
                _ => {}
            }
        }
        if shared {
            self.note_native_borrow_body();
        }
        shared
    }

    /// A function type cannot name a result-source clause. Its result has independent storage when its type
    /// retains neither a source nor a native loan.
    pub(super) fn held_function_result_has_no_loan(&self, span: Span, result: &ResolvedType) -> bool {
        self.type_info.held_function_call_target(span).is_some()
            && !self.type_holds_borrow(result)
            && !self.type_holds_native_loan(result)
    }

    /// Resolve the storage owner of an indexed callable or a parenthesized read. Index evaluation remains part
    /// of the invocation; the binding's identity supplies provenance and never substitutes its collection type.
    pub(super) fn held_function_source(
        &self,
        expression: &Spanned<Expr>,
    ) -> Option<&incan_semantics_core::CanonicalSymbolId> {
        match &expression.node {
            Expr::Paren(inner) | Expr::Index(inner, _) => self.held_function_source(inner),
            _ => self.type_info.resolved_identity(expression.span),
        }
    }

    /// Retain the authored input slots of the callable trait selected for a value invocation. Overload checking
    /// used the projected value types, so the selected trait arguments are the authority for the modes.
    pub(in crate::typechecker) fn retain_callable_bound_input_call(&mut self, callee: &Spanned<Expr>, span: Span) {
        let Some(crate::typechecker::ResolvedMethodDispatch::Trait {
            trait_name,
            module_path: Some(module),
            type_args,
            ..
        }) = self.type_info.resolved_method_call(span).map(|call| &call.dispatch)
        else {
            return;
        };
        if !type_args.iter().any(|ty| self.function_input_mode(ty).is_some()) {
            return;
        }
        let Some(callable) = self.callable_trait_for_identity(module, trait_name) else {
            return;
        };
        let arity = incan_lang::lang::callables::info_for(callable).arity;
        let Some(values) = self
            .type_info
            .call_site_callable_params(span)
            .filter(|values| values.len() == arity && type_args.len() == arity + 1)
        else {
            return;
        };
        let mut parameters = values.to_vec();
        for (parameter, written) in parameters.iter_mut().zip(type_args) {
            parameter.ty = written.clone();
        }
        self.record_indirect_input_call(Some(callee), callee.span, &parameters, span);
    }

    /// Resolve an input wrapper through the active scope before assigning it a callable contract.
    pub(in crate::typechecker) fn function_input_mode<'a>(
        &self,
        ty: &'a ResolvedType,
    ) -> Option<(IncanInputAccess, &'a ResolvedType)> {
        let ResolvedType::Generic(name, arguments) = ty else {
            return None;
        };
        let [value] = arguments.as_slice() else { return None };
        ownership::from_str(name)?;
        Some((function_input_access(self.explicit_ownership_mode(name)?)?, value))
    }

    /// Check arguments against values or reference views while retaining the written slots for ownership flow.
    pub(in crate::typechecker) fn function_value_parameters<'a>(
        &self,
        parameters: &'a [CallableParam],
    ) -> Cow<'a, [CallableParam]> {
        let mut values = None;
        for (index, parameter) in parameters.iter().enumerate() {
            if let Some((access, value)) = self.function_input_mode(&parameter.ty) {
                let ty = match access {
                    IncanInputAccess::Shared => ResolvedType::Ref(Box::new(value.clone())),
                    _ => value.clone(),
                };
                values.get_or_insert_with(|| parameters.to_vec())[index].ty = ty;
            }
        }
        values.map_or(Cow::Borrowed(parameters), Cow::Owned)
    }

    /// Keep a named function's declaration type for authentication and record the contextual ABI for its value.
    pub(in crate::typechecker) fn contextual_function_item(
        &mut self,
        span: Span,
        actual: &ResolvedType,
        expected: &ResolvedType,
    ) -> bool {
        let (ResolvedType::Function(actual_params, actual_result), ResolvedType::Function(params, result)) =
            (actual, expected)
        else {
            return false;
        };
        let Some(target) = self.type_info.resolved_identity(span) else {
            return false;
        };
        if target.kind != SemanticSourceTargetKind::Function
            || !params.iter().any(|slot| self.function_input_mode(&slot.ty).is_some())
            || params.len() != actual_params.len()
            || !self.nested_types_compatible(actual_result, result)
            || self
                .type_info
                .declarations
                .ownership_contracts
                .get(target)
                .is_some_and(|contract| contract.result_source.is_some())
        {
            return false;
        }
        if !actual_params
            .iter()
            .zip(params)
            .all(|(from, to)| self.function_item_accepts_input(from, to))
        {
            return false;
        }
        self.type_info
            .expressions
            .body_ir_expr_types
            .insert(span, expected.clone());
        true
    }

    /// An explicit source input keeps its obligation. An owner may be lent to an observer; an inferred input is
    /// settled from the selected declaration before the compiler chooses an owned temporary or a loan.
    fn function_item_accepts_input(&self, from: &CallableParam, to: &CallableParam) -> bool {
        if from.kind != to.kind || from.is_mut != to.is_mut {
            return false;
        }
        if self.callable_param_types_compatible(&from.ty, &to.ty) {
            return true;
        }
        let Some((requested, value)) = self.function_input_mode(&to.ty) else {
            return false;
        };
        if to.is_mut || to.kind != crate::ast::ParamKind::Normal {
            return false;
        }
        match (&from.ty, self.function_input_mode(&from.ty)) {
            (_, Some((IncanInputAccess::Shared, read))) if requested == IncanInputAccess::Owned => {
                self.nested_types_compatible(read, value)
            }
            (ResolvedType::Ref(read), None) if requested == IncanInputAccess::Owned => {
                self.nested_types_compatible(read, value)
            }
            (ResolvedType::Ref(_) | ResolvedType::RefMut(_), _) | (_, Some(_)) => false,
            (plain, None) => self.nested_types_compatible(plain, value),
        }
    }

    /// Check a held function using only its public input and result types. Keep both types for Body IR so the
    /// original environment and the destination's argument contract can be lowered independently.
    pub(in crate::typechecker) fn contextual_held_function(
        &mut self,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
        expected: &ResolvedType,
    ) -> bool {
        let (ResolvedType::Function(source, source_result), ResolvedType::Function(destination, result)) =
            (actual, expected)
        else {
            return false;
        };
        let span = expression.span;
        if matches!(expression.node, Expr::Ident(_) | Expr::Field(..) | Expr::Paren(_))
            && self.type_info.resolved_identity(span).is_some_and(|target| {
                target.kind == SemanticSourceTargetKind::Function
                    && target.namespace == SymbolNamespace::OrdinaryLexical
            })
        {
            return false;
        }
        if source.len() != destination.len()
            || !self.nested_types_compatible(source_result, result)
            || !source
                .iter()
                .zip(destination)
                .any(|(from, to)| self.held_input_contract(&from.ty).0 != self.held_input_contract(&to.ty).0)
        {
            return false;
        }
        for (index, (from, to)) in source.iter().zip(destination).enumerate() {
            if let Some(error) = self.held_input_conversion_error(expression, index, from, to, actual, expected) {
                self.errors.push(error);
                return true;
            }
        }
        self.type_info
            .expressions
            .body_ir_expr_types
            .insert(span, expected.clone());
        true
    }

    /// Classify both spellings of a checked reference as access boundaries rather than plain value inputs.
    fn held_input_contract<'a>(&self, ty: &'a ResolvedType) -> (IncanInputAccess, &'a ResolvedType) {
        match ty {
            ResolvedType::Ref(value) => (IncanInputAccess::Shared, value),
            ResolvedType::RefMut(value) => (IncanInputAccess::Exclusive, value),
            _ => self.function_input_mode(ty).unwrap_or((IncanInputAccess::Inferred, ty)),
        }
    }

    /// The caller can lend an owner to a shared callee or materialize an independent value for a plain callee.
    /// Reject changes to keyword, default or mutability contracts alongside a mode conversion.
    fn held_input_conversion_error(
        &self,
        expression: &Spanned<Expr>,
        index: usize,
        from: &CallableParam,
        to: &CallableParam,
        actual: &ResolvedType,
        expected: &ResolvedType,
    ) -> Option<crate::diagnostics::CompileError> {
        use IncanInputAccess::{Inferred, Owned, Shared};
        let (source, value) = self.held_input_contract(&from.ty);
        let (destination, provided) = self.held_input_contract(&to.ty);
        let compatible = from.kind == to.kind
            && from.is_mut == to.is_mut
            && !from.has_default
            && !to.has_default
            && to.name.as_ref().is_none_or(|name| from.name.as_ref() == Some(name))
            && self.nested_types_compatible(value, provided);
        let span = expression.span;
        if !compatible
            || (source != destination
                && (to.kind != crate::ast::ParamKind::Normal
                    || to.is_mut
                    || !matches!((source, destination), (Shared | Inferred, Owned) | (Inferred, Shared))))
        {
            return Some(crate::diagnostics::errors::type_mismatch(
                &self.diagnostic_type(expected),
                &self.diagnostic_type(actual),
                span,
            ));
        }
        if (source, destination) == (Inferred, Shared)
            && !self.type_info.plain_callable_input_lends(value)
            && !self.input_copy_value(value)
            && !self.is_clone_type(value)
        {
            let value = self.diagnostic_type(value);
            let subject = match &expression.node {
                Expr::Ident(name) | Expr::Field(_, name) => format!(" of '{name}'"),
                _ => String::new(),
            };
            let parameter = from
                .name
                .as_ref()
                .map_or_else(|| format!("Input {}", index + 1), |name| format!("Parameter '{name}'"));
            return Some(
                crate::diagnostics::errors::borrowed_value_without_clone(&self.diagnostic_type(&to.ty), &value, span)
                    .with_primary_label(format!("{parameter}{subject} needs its own value")),
            );
        }
        None
    }

    /// Collect open clone requirements from contextual named items. Ordinary types and other holders do not need
    /// to read a settled frame. The declaration type and the contextual callable type are independent checked facts.
    fn callable_clone_requirements(&self) -> impl Iterator<Item = CallableCloneRequirement<'_>> {
        self.type_info
            .expressions
            .body_ir_expr_types
            .iter()
            .flat_map(move |(&site, destination)| {
                let selected = match (
                    self.type_info.resolved_identity(site),
                    self.type_info.expr_type(site),
                    destination,
                ) {
                    (Some(target), Some(ResolvedType::Function(source, _)), ResolvedType::Function(slots, _))
                        if target.kind == SemanticSourceTargetKind::Function && source.len() == slots.len() =>
                    {
                        Some((target, source.iter().zip(slots).enumerate()))
                    }
                    _ => None,
                };
                selected.into_iter().flat_map(move |(target, parameters)| {
                    parameters.filter_map(move |(slot, (from, to))| {
                        let (IncanInputAccess::Shared, input) = self.function_input_mode(&to.ty)? else {
                            return None;
                        };
                        if self.function_input_mode(&from.ty).is_some()
                            || matches!(from.ty, ResolvedType::Ref(_) | ResolvedType::RefMut(_))
                            || self.input_copy_value(input)
                            || self.is_clone_type(input)
                        {
                            return None;
                        }
                        Some(CallableCloneRequirement {
                            target,
                            slot,
                            parameter: from.name.as_deref()?,
                            input,
                            site,
                        })
                    })
                })
            })
    }

    /// Render the same materialization failure as a direct borrowed call, at the function's conversion site.
    fn callable_clone_diagnostic(
        &self,
        requirement: &CallableCloneRequirement<'_>,
    ) -> crate::diagnostics::CompileError {
        let value = self.diagnostic_type(requirement.input);
        let borrowed = self.diagnostic_type(&ResolvedType::Ref(Box::new(requirement.input.clone())));
        crate::diagnostics::errors::borrowed_value_without_clone(&borrowed, &value, requirement.site)
            .with_primary_label(format!(
                "parameter '{}' of '{}' needs its own value",
                requirement.parameter, requirement.target.declaration_name
            ))
    }

    /// A named function requires a settled frame to show that a non-cloneable parameter can stay borrowed.
    fn unproved_callable_clone(requirement: &CallableCloneRequirement<'_>) -> crate::diagnostics::CompileError {
        crate::diagnostics::CompileError::type_error(
            format!(
                "Cannot prove that '{}' borrows its parameter '{}'",
                requirement.target.declaration_name, requirement.parameter,
            ),
            requirement.site,
        )
        .with_stable_code("INCAN-T0123")
        .with_note("This callable type lends the value, and its type cannot be cloned")
    }

    /// Ask the normal Body IR input settlement to resolve the named items for which a shared destination cannot
    /// materialize a clone. A diagnostics-only request ordinarily has no reason to construct executable frames.
    pub fn check_callable_clone_requirements(
        &self,
        module: &crate::parsed_module::ParsedModule,
        registry_package: &str,
        library_package: Option<&str>,
        include_inline_tests: bool,
    ) -> Vec<crate::diagnostics::CompileError> {
        let mut requirements = self.callable_clone_requirements().collect::<Vec<_>>();
        requirements.sort_unstable_by_key(|requirement| (requirement.site, requirement.slot));
        let mut errors = Vec::new();
        requirements.retain(|requirement| {
            let Some(frame) = self
                .type_info
                .selected_callable_body(requirement.target.declaration_span)
                .filter(|frame| frame.canonical.as_ref() == Some(requirement.target))
            else {
                return true;
            };
            errors.extend(self.check_callable_clone_frame(requirement, Some(frame)));
            false
        });
        if requirements.is_empty() {
            return errors;
        }
        let Ok(provider_operations) = crate::body_ir::ProviderOperationCatalog::from_loaves(&self.loaves) else {
            errors.extend(requirements.iter().map(Self::unproved_callable_clone));
            return errors;
        };
        let published = requirements
            .iter()
            .map(|requirement| requirement.target)
            .filter(
                |target| matches!(&target.origin, SymbolOrigin::Package { library, .. } if library != registry_package),
            )
            .cloned()
            .collect::<BTreeSet<_>>();
        let Ok(dependencies) =
            crate::executable_resolution::resolve_loaf_declarations(&self.loaves, &published, &BTreeSet::new())
        else {
            errors.extend(requirements.iter().map(Self::unproved_callable_clone));
            return errors;
        };
        let context = crate::body_ir::BodyIrContext {
            modules: (&dependencies.modules).into(),
            provider_operations: &provider_operations,
            registry_package: Some(registry_package),
            library_package,
            include_inline_tests,
        };
        let lowered =
            crate::body_ir::build_body_ir_module(&module.ast, &module.path_segments, &self.type_info, &context);
        let frames = std::iter::once(&lowered)
            .chain(&dependencies.modules)
            .flat_map(|module| {
                module
                    .bodies
                    .iter()
                    .filter_map(|body| Some((body.canonical.as_ref()?, body)))
                    .chain(
                        module
                            .loaf_callables
                            .iter()
                            .filter_map(|callable| Some((&callable.canonical, callable.declaration_frame()?))),
                    )
            })
            .collect::<HashMap<_, _>>();
        errors.extend(requirements.iter().filter_map(|requirement| {
            self.check_callable_clone_frame(requirement, frames.get(requirement.target).copied())
        }));
        errors
    }

    /// The settled declaration either borrows the slot or needs its own value. A missing frame proves neither.
    fn check_callable_clone_frame(
        &self,
        requirement: &CallableCloneRequirement<'_>,
        frame: Option<&incan_semantics_core::body_ir::Body>,
    ) -> Option<crate::diagnostics::CompileError> {
        match frame.and_then(|frame| frame.params.get(requirement.slot)) {
            Some(parameter) if parameter.input_access.is_shared() => None,
            Some(_) => Some(self.callable_clone_diagnostic(requirement)),
            None => Some(Self::unproved_callable_clone(requirement)),
        }
    }
}

impl TypeCheckInfo {
    /// Locate the original and contextual types of a held conversion. A named function's contextual type describes
    /// its existing item conversion, so its original declaration remains the authority for selecting its frame.
    pub(crate) fn held_callable_conversion(
        &self,
        expression: &Spanned<Expr>,
    ) -> Option<(&ResolvedType, &ResolvedType)> {
        let span = expression.span;
        if matches!(expression.node, Expr::Ident(_) | Expr::Field(..) | Expr::Paren(_))
            && self.resolved_identity(span).is_some_and(|target| {
                target.kind == SemanticSourceTargetKind::Function
                    && target.namespace == SymbolNamespace::OrdinaryLexical
            })
        {
            return None;
        }
        let actual = self.expr_type(span)?;
        let expected = self.expressions.body_ir_expr_types.get(&span)?;
        let (ResolvedType::Function(from, _), ResolvedType::Function(to, _)) = (actual, expected) else {
            return None;
        };
        let access = |ty: &ResolvedType| match ty {
            ResolvedType::Ref(_) => IncanInputAccess::Shared,
            ResolvedType::RefMut(_) => IncanInputAccess::Exclusive,
            _ => self
                .checked_function_input(ty)
                .map_or(IncanInputAccess::Inferred, |(access, _)| access),
        };
        from.iter()
            .zip(to)
            .any(|(from, to)| access(&from.ty) != access(&to.ty))
            .then_some((actual, expected))
    }

    /// Determine whether the checked conversion changes a by-value slot to a reference slot or vice versa.
    /// The ordinary calling convention already lends builtin mutable collections.
    pub(crate) fn held_callable_forwarding(&self, expression: &Spanned<Expr>) -> bool {
        let Some((ResolvedType::Function(from, _), ResolvedType::Function(to, _))) =
            self.held_callable_conversion(expression)
        else {
            return false;
        };
        let lends = |ty: &ResolvedType| match self.checked_function_input(ty) {
            Some((access, _)) => access == IncanInputAccess::Shared,
            None => matches!(ty, ResolvedType::Ref(_)) || self.plain_callable_input_lends(ty),
        };
        from.iter().zip(to).any(|(from, to)| lends(&from.ty) != lends(&to.ty))
    }

    /// Check whether an ordinary held input uses the existing shared ABI for a canonical mutable collection.
    fn plain_callable_input_lends(&self, ty: &ResolvedType) -> bool {
        let ResolvedType::Generic(base, _) = ty else {
            return false;
        };
        matches!(
            collections::from_str(base),
            Some(CollectionTypeId::List | CollectionTypeId::Set | CollectionTypeId::Dict)
        ) && self
            .declarations
            .named_type_identities
            .get(base)
            .is_none_or(|identity| identity.origin == SymbolOrigin::Builtin)
    }
}

impl TypeCheckInfo {
    /// Constants, named function items and fieldless variants have no source storage to loan or transfer.
    /// A module-qualified function keeps its lexical identity and checked function type. A field read needs
    /// storage proof even if one of its recorded facts happens to name a function.
    pub(super) fn immutable_ownership_value(&self, expression: &Spanned<Expr>) -> bool {
        self.resolved_identity(expression.span)
            .is_some_and(|identity| match expression.node {
                Expr::Ident(_) | Expr::Field(..) if identity.kind == SemanticSourceTargetKind::Function => {
                    identity.namespace == SymbolNamespace::OrdinaryLexical
                        && matches!(self.expr_type(expression.span), Some(ResolvedType::Function(..)))
                }
                Expr::Ident(_) => identity.kind == SemanticSourceTargetKind::Const,
                Expr::Field(..) => matches!(
                    identity.kind,
                    SemanticSourceTargetKind::Const | SemanticSourceTargetKind::Variant
                ),
                _ => false,
            })
    }

    /// Read the mode of a checked function input without qualifying or copying its referent.
    pub(crate) fn checked_function_input<'a>(
        &self,
        ty: &'a ResolvedType,
    ) -> Option<(IncanInputAccess, &'a ResolvedType)> {
        let ResolvedType::Generic(name, arguments) = ty else {
            return None;
        };
        let [value] = arguments.as_slice() else { return None };
        let access = function_input_access(ownership::from_str(name)?)?;
        if let Some(identity) = self.declarations.named_type_identities.get(name)
            && identity.origin != incan_semantics_core::SymbolOrigin::Builtin
        {
            return None;
        }
        Some((access, value))
    }

    /// Move the wrapper's referent into the existing executable input slot. Qualification has already authenticated
    /// its nominal head, so a user type with the same leaf name keeps ordinary value passing.
    pub(in crate::typechecker) fn project_function_input(&self, ty: IncanType) -> (IncanType, IncanInputAccess) {
        if let IncanType::Generic { base, args } = &ty
            && args.len() == 1
            && let Some(access) = ownership::from_str(base).and_then(function_input_access)
            && let IncanType::Generic { mut args, .. } = ty
        {
            return (args.remove(0), access);
        }
        (ty, IncanInputAccess::Inferred)
    }
}
