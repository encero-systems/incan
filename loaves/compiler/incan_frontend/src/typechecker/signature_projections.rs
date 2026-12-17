//! Compile-time projections of the checked callable contract.

use std::{borrow::Cow, collections::HashMap};

use incan_lang::lang::{
    callables, derives,
    stdlib::{self, signature::Operation},
};
use incan_semantics_core::{
    SymbolOrigin,
    body_ir::{
        ArgumentModelSignature, ArgumentModelSource, ArgumentModelWrapper, ArgumentParameterDocumentation,
        ProjectedCallableParameter,
    },
};

use super::signature_reflection::ReflectedDocumentation;
use super::{
    CallableParam, CompileError, Expr, ResolvedType, Span, Spanned, Type, TypeBoundInfo, TypeCheckInfo, TypeChecker,
    TypeParam,
};

/// Key the bounds of a projected model independently of the callable binder's own bounds.
pub(crate) fn argument_model_bound_key(binder: &str) -> String {
    format!("{}:{binder}", callables::ARGUMENTS_PROJECTION)
}

/// Whether a checker scope entry belongs to a projected model rather than a declared binder.
pub(crate) fn is_argument_model_bound_key(key: &str) -> bool {
    key.split_once(':')
        .is_some_and(|(projection, _)| projection == callables::ARGUMENTS_PROJECTION)
}

/// Retain the checked source roles and payloads together for the executable record.
pub(crate) fn retained_projection_signature(
    facts: &TypeCheckInfo,
    parameters: &[CallableParam],
    result: &ResolvedType,
) -> ArgumentModelSignature {
    let parameters = parameters
        .iter()
        .map(|parameter| ProjectedCallableParameter {
            parameter: super::type_info::semantic_callable_param_from_resolved(parameter),
            role: parameter.kind,
        })
        .map(|mut slot| {
            slot.parameter.ty = facts.qualify_semantic_type(slot.parameter.ty);
            slot
        })
        .collect();
    ArgumentModelSignature {
        declaration: None,
        parameters,
        result: facts.semantic_type(result),
    }
}

/// Project the typechecker's callable source into its frozen signature or its enclosing lexical binder.
pub(crate) fn retained_argument_model_source(
    facts: &TypeCheckInfo,
    callable: &ResolvedType,
    binders: &[String],
) -> Option<ArgumentModelSource> {
    match callable.stored_callable_signature().unwrap_or(callable) {
        ResolvedType::Named(name) | ResolvedType::TypeVar(name) if binders.contains(name) => {
            Some(ArgumentModelSource::Binder(name.clone()))
        }
        ResolvedType::Function(parameters, result) => Some(ArgumentModelSource::Signature(Box::new(
            retained_projection_signature(facts, parameters, result),
        ))),
        _ => None,
    }
}

/// Solver-selected model for a call-site binder, retaining the documentation witness until Body IR publication.
#[derive(Debug, Clone)]
pub(crate) struct CheckedArgumentModel {
    pub(crate) binder: String,
    pub(crate) derives: Vec<String>,
    pub(crate) source: CheckedArgumentModelSource,
}

/// A checked argument-model input either owns a signature or depends on its enclosing generic frame.
#[derive(Debug, Clone)]
pub(crate) enum CheckedArgumentModelSource {
    Closed {
        signature: ArgumentModelSignature,
        doc: ReflectedDocumentation,
        published_read: Option<internal_models_native::library_fact_archive::SignatureDocumentationRead>,
    },
    Inherited {
        binder: String,
        wrapper: Option<ArgumentModelWrapper>,
    },
}

/// A checked source application for tools that display the callable operation at its written span.
#[derive(Debug, Clone)]
pub(crate) struct CheckedCallableProjection {
    /// The checked callable type the application requests a component from.
    pub(crate) input: ResolvedType,
    /// The checked reduction or its open callable requirement.
    pub(crate) output: CallableProjectionOutput,
}

/// The result kind the checker established for a callable type operation.
#[derive(Debug, Clone)]
pub(crate) enum CallableProjectionOutput {
    /// The lexical binder still needs a caller-facing signature.
    Pending,
    /// The application selected a complete signature component.
    Signature(Vec<CallableParam>, Box<ResolvedType>),
    /// The application reduced to an ordinary result type.
    Return(ResolvedType),
    /// The selected model's caller-facing fields and their checked storage types.
    Arguments(Vec<(String, ResolvedType)>),
}

/// Read a binder demand from a retained callable projection inside a signature.
pub(in crate::typechecker) fn demands_argument_projection(ty: &ResolvedType, binder: &str) -> bool {
    demands_projection(ty, binder, |_| true)
}

/// Find the selected operation under the same retained type constructors that can carry a projection.
fn demands_projection(ty: &ResolvedType, binder: &str, select: fn(Operation) -> bool) -> bool {
    match ty {
        ResolvedType::Generic(operation, arguments) => {
            (TypeChecker::retained_callable_type_operation(operation).is_some_and(select)
                && matches!(arguments.as_slice(), [ResolvedType::Named(name) | ResolvedType::TypeVar(name)] if name == binder))
                || arguments
                    .iter()
                    .any(|argument| demands_projection(argument, binder, select))
        }
        ResolvedType::Function(parameters, result) => {
            parameters
                .iter()
                .any(|parameter| demands_projection(&parameter.ty, binder, select))
                || demands_projection(result, binder, select)
        }
        ResolvedType::Tuple(items) => items.iter().any(|item| demands_projection(item, binder, select)),
        _ => false,
    }
}

/// The existing model derive check that authorizes a projected bound.
#[derive(PartialEq, Eq)]
enum ArgumentModelDerive {
    /// Standard JSON protocol.
    Json(stdlib::StdlibJsonTraitId),
    /// Builtin model trait.
    Builtin(derives::DeriveId),
}

impl TypeChecker {
    /// Resolve the projected requirements in a callable header through ordinary trait name and argument checking.
    pub(super) fn resolve_argument_model_bounds(&mut self, parameter: &TypeParam) -> Vec<TypeBoundInfo> {
        let mut checked = Vec::new();
        for obligation in &parameter.projected_bounds {
            if !matches!(
                self.callable_type_application(&obligation.target.node),
                Some((Operation::Arguments, _))
            ) {
                self.errors.push(CompileError::type_error(
                    "Expected an ArgumentsOf projection in a callable where clause".to_owned(),
                    obligation.target.span,
                ));
                continue;
            }
            for bound in &obligation.bounds {
                let resolved = self.resolve_written_type_bound(bound);
                if self.argument_model_derive(&resolved).is_some() && resolved.type_args.is_empty() {
                    checked.push(resolved);
                } else {
                    self.errors.push(CompileError::type_error(
                        format!(
                            "ArgumentsOf[{}] cannot derive the bound '{}'",
                            parameter.name, bound.name
                        ),
                        bound.name_span,
                    ));
                }
            }
        }
        checked
    }

    /// Recognize a supported derive by the checked trait rather than the import's local spelling.
    fn argument_model_derive(&self, bound: &TypeBoundInfo) -> Option<ArgumentModelDerive> {
        let derive = if let Some(path) = &bound.module_path {
            let name = bound.source_name.as_deref().unwrap_or(&bound.name);
            if let Some(protocol) = stdlib::stdlib_json_trait_id_for_identity(path, name) {
                return Some(ArgumentModelDerive::Json(protocol));
            }
            if !stdlib::trait_method_module_segments(name).is_some_and(|module| module.as_slice() == path.as_slice()) {
                return None;
            }
            derives::from_str(name)?
        } else {
            self.builtin_derive_bound(&bound.name)?
        };
        super::derive_requirements::is_relation_derive(derive).then_some(ArgumentModelDerive::Builtin(derive))
    }

    /// Check projected obligations when call inference has settled each source binder.
    pub(in crate::typechecker) fn check_argument_model_obligations(
        &mut self,
        binders: &[String],
        bounds: &HashMap<String, Vec<TypeBoundInfo>>,
        bindings: &HashMap<String, ResolvedType>,
        span: Span,
    ) {
        for binder in binders {
            let Some(requirements) = bounds.get(&argument_model_bound_key(binder)) else {
                continue;
            };
            let Some(source) = bindings.get(binder) else { continue };
            let supplying_callable = Self::forwarding_parameter(source).unwrap_or(source);
            if let Some(supplying_binder) = self.active_type_param_name(supplying_callable)
                && !requirements.is_empty()
            {
                let key = argument_model_bound_key(supplying_binder);
                for requirement in requirements {
                    let derive = self.argument_model_derive(requirement);
                    let supplied = self
                        .innermost_type_param_bounds(&key)
                        .unwrap_or_default()
                        .iter()
                        .any(|bound| self.argument_model_derive(bound) == derive);
                    if !supplied {
                        self.errors.push(CompileError::type_error(
                            format!(
                                "ArgumentsOf[{supplying_binder}] must satisfy '{}' before passing this callable",
                                requirement.source_name.as_deref().unwrap_or(&requirement.name),
                            ),
                            span,
                        ));
                    }
                }
            }
            let Some(shape) = self.projected_callable_signature(source) else {
                if self.active_type_param_name(supplying_callable).is_none() {
                    self.errors.push(CompileError::type_error(
                        format!("ArgumentsOf[{binder}] requires one unambiguous checked callable signature"),
                        span,
                    ));
                }
                continue;
            };
            let ResolvedType::Function(parameters, _) = shape.as_ref() else {
                continue;
            };
            let mut messages = Vec::new();
            for parameter in parameters {
                let Some(name) = parameter.name() else {
                    messages.push(format!("ArgumentsOf[{binder}] requires named parameters"));
                    continue;
                };
                if parameter.is_mut {
                    messages.push(format!("ArgumentsOf[{binder}] cannot represent mut parameter '{name}'"));
                    continue;
                }
                for bound in requirements {
                    if !self
                        .parameter_supports_argument_model_derive(&Self::argument_model_field_type(parameter), bound)
                    {
                        messages.push(format!(
                            "ArgumentsOf[{binder}] cannot derive '{}' for parameter '{name}' of type '{}'",
                            bound.source_name.as_deref().unwrap_or(&bound.name),
                            self.diagnostic_type(&parameter.ty),
                        ));
                    }
                }
            }
            self.errors.extend(
                messages
                    .into_iter()
                    .map(|message| CompileError::type_error(message, span)),
            );
        }
    }

    /// Select the same source callable and documentation read used by RFC 128, before storage erases the binding.
    pub(in crate::typechecker) fn retain_argument_model_binding(
        &mut self,
        binder: &str,
        expression: &Spanned<Expr>,
        checked: &ResolvedType,
        bounds: &[TypeBoundInfo],
        call: Span,
    ) {
        let mut expression = expression;
        while let Expr::Paren(inner) = &expression.node {
            expression = inner;
        }
        let Some(source) = self.checked_argument_model_source(expression, checked) else {
            self.errors.push(CompileError::type_error(
                format!("Callable projection on '{binder}' requires one unambiguous checked callable signature"),
                expression.span,
            ));
            return;
        };
        if let CheckedArgumentModelSource::Closed { signature, .. } = &source
            && signature.parameters.iter().any(|slot| slot.parameter.has_default)
            && let Some(method) = self.type_info.expressions.bound_method_values.get_mut(&expression.span)
        {
            method.argument_presence = true;
        }
        self.record_argument_model_binding(binder, source, bounds, call);
    }

    /// Retain the checked signature for a type-only application or an original callable selected by a decorator.
    /// A declaration must already have an exact identity in this module's checked source facts.
    pub(in crate::typechecker) fn retain_argument_model_signature(
        &mut self,
        binder: &str,
        checked: &ResolvedType,
        declaration: Option<&incan_semantics_core::CanonicalSymbolId>,
        bounds: &[TypeBoundInfo],
        call: Span,
    ) {
        let Some(shape) = self.projected_callable_signature(checked) else {
            return;
        };
        let ResolvedType::Function(parameters, result) = shape.as_ref() else {
            return;
        };
        let mut signature = retained_projection_signature(&self.type_info, parameters, result);
        let identity = declaration.and_then(|identity| self.type_info.declarations.source_identities.get(identity));
        signature.declaration =
            identity.map(incan_semantics_core::stable_identity::StableDeclarationId::render_compact);
        let doc = identity
            .cloned()
            .map_or(ReflectedDocumentation::None, ReflectedDocumentation::Source);
        let source = CheckedArgumentModelSource::Closed {
            signature,
            doc,
            published_read: None,
        };
        self.record_argument_model_binding(binder, source, bounds, call);
    }

    /// Attach the requested derives to the selected source and retain one witness for this application and binder.
    fn record_argument_model_binding(
        &mut self,
        binder: &str,
        source: CheckedArgumentModelSource,
        bounds: &[TypeBoundInfo],
        call: Span,
    ) {
        let mut derives: Vec<_> = self
            .adopted_json_derives(bounds)
            .into_iter()
            .map(str::to_owned)
            .collect();
        for bound in bounds {
            if let Some(ArgumentModelDerive::Builtin(derive)) = self.argument_model_derive(bound) {
                let name = derives::as_str(derive);
                if !derives.iter().any(|existing| existing == name) {
                    derives.push(name.to_owned());
                }
            }
        }
        Self::append_implied_derives(&mut derives);
        let bindings = self
            .type_info
            .declarations
            .argument_model_calls
            .entry(call)
            .or_default();
        let checked = CheckedArgumentModel {
            binder: binder.to_owned(),
            derives,
            source,
        };
        if let Some(previous) = bindings.iter_mut().find(|binding| binding.binder == binder) {
            *previous = checked;
        } else {
            bindings.push(checked);
        }
    }

    /// Keep a lexical wrapper's own declaration facts before an argument is converted to an erased callable view.
    pub(in crate::typechecker) fn retain_forwarding_wrapper(&mut self, assignment: &crate::ast::AssignmentStmt) {
        let Expr::Closure(_, body) = &assignment.value.node else {
            return;
        };
        let Expr::ForwardingSuite(suite) = &body.node else {
            return;
        };
        let Some(ResolvedType::Function(_, result)) = self.type_info.expr_type(assignment.value.span) else {
            return;
        };
        let Some(identity) = self
            .type_info
            .resolved_write_identity(assignment.name_span, &assignment.name)
        else {
            return;
        };
        let doc = crate::api_metadata::function_docstring(&suite.body);
        let documentation = crate::api_metadata::parse_docstring(doc.as_deref())
            .into_iter()
            .flat_map(|doc| doc.params)
            .map(|parameter| ArgumentParameterDocumentation {
                name: parameter.name,
                description: parameter.description,
            })
            .collect();
        let result = crate::resolved_type_subst::map_resolved_type_leaves(result, &|leaf| {
            self.active_type_param_name(leaf)
                .map(|binder| ResolvedType::TypeVar(binder.to_owned()))
        });
        let result = self.type_info.semantic_type(&result);
        self.type_info.declarations.forwarding_wrappers.insert(
            identity.clone(),
            ArgumentModelWrapper {
                declaration: identity.render_compact(),
                result,
                documentation,
            },
        );
    }

    /// A forwarding declaration gets its caller-facing slots from its sole argument-model parameter.
    fn forwarding_parameter(checked: &ResolvedType) -> Option<&ResolvedType> {
        let ResolvedType::Function(parameters, _) = checked else {
            return None;
        };
        Self::forwarding_parameter_source(parameters)
    }

    /// Select the checked source of a declaration's sole caller-facing forwarding parameter.
    pub(crate) fn forwarding_parameter_source(parameters: &[CallableParam]) -> Option<&ResolvedType> {
        let [parameter] = parameters else {
            return None;
        };
        (parameter.kind == crate::ast::ParamKind::RestKeyword)
            .then(|| Self::argument_model_callable(&parameter.ty))
            .flatten()
    }

    /// Publish externally visible slots when the forwarding declaration's source signature is already checked.
    pub(in crate::typechecker) fn forwarding_declaration_parameters(
        &self,
        parameters: &[CallableParam],
    ) -> Option<Vec<CallableParam>> {
        let supplier = Self::forwarding_parameter_source(parameters)?;
        let source = self.projected_callable_signature(supplier)?;
        match source.into_owned() {
            ResolvedType::Function(parameters, _) => Some(parameters),
            _ => None,
        }
    }

    /// Preserve any dependency on the caller's checked generic binder and its authenticated documentation.
    fn checked_argument_model_source(
        &mut self,
        expression: &Spanned<Expr>,
        checked: &ResolvedType,
    ) -> Option<CheckedArgumentModelSource> {
        if let Some(binder) = self.active_type_param_name(checked).map(str::to_owned) {
            self.demand_argument_model_binder(checked);
            return Some(CheckedArgumentModelSource::Inherited { binder, wrapper: None });
        }
        if let Some(source) = Self::forwarding_parameter(checked)
            && let Some(binder) = self.active_type_param_name(source).map(str::to_owned)
        {
            let identity = self.type_info.resolved_identity(expression.span)?;
            let wrapper = self.type_info.declarations.forwarding_wrappers.get(identity)?.clone();
            self.demand_argument_model_binder(source);
            return Some(CheckedArgumentModelSource::Inherited {
                binder,
                wrapper: Some(wrapper),
            });
        }
        let shape = self.projected_callable_signature(checked)?;
        let ResolvedType::Function(parameters, result) = shape.as_ref() else {
            return None;
        };
        let mut signature = retained_projection_signature(&self.type_info, parameters, result);
        let description = self.reflected_signature(expression, checked);
        let (identity, doc, published_read) = description
            .map_or((None, ReflectedDocumentation::None, None), |description| {
                (description.identity, description.doc, description.published_read)
            });
        signature.declaration = identity;
        Some(CheckedArgumentModelSource::Closed {
            signature,
            doc,
            published_read,
        })
    }

    /// Check the field payload through ordinary derive rules. Presence and variadic packing preserve these
    /// capabilities.
    fn parameter_supports_argument_model_derive(&self, ty: &ResolvedType, bound: &TypeBoundInfo) -> bool {
        match self.argument_model_derive(bound) {
            Some(ArgumentModelDerive::Json(protocol)) => self.argument_model_payload_has_json_form(ty, protocol),
            Some(ArgumentModelDerive::Builtin(derive)) => matches!(
                self.derive_support(ty, derive),
                super::derive_requirements::DeriveSupport::Supported
            ),
            None => false,
        }
    }

    /// The checked callable supplying an argument model's fields, rather than a dictionary spread.
    pub(crate) fn argument_model_callable(ty: &ResolvedType) -> Option<&ResolvedType> {
        if let ResolvedType::Generic(name, arguments) = ty
            && name == callables::ARGUMENTS_PROJECTION
            && let [callable] | [callable, ResolvedType::Named(_)] = arguments.as_slice()
        {
            return Some(callable);
        }
        None
    }

    /// Name the callable that owns the checked argument layout, omitting the compact identity's kind and
    /// disambiguators. A signature-only layout has no source declaration to name.
    pub(super) fn argument_model_owner<'a>(&'a self, ty: &ResolvedType) -> Option<&'a str> {
        let layout = self.type_info.declarations.argument_model_layouts.get(ty)?;
        let identity = layout.argument_model_signature.as_ref()?.declaration.as_deref()?;
        let (_, declaration) = identity.split_once(':')?;
        Some(declaration.split(['#', '|']).next()?.trim_start_matches("::"))
    }

    /// Explain why two projected models in otherwise matching assignment types cannot be interchanged.
    /// Matching slots still belong to separate declarations and carry independent omission rules.
    pub(super) fn argument_model_assignment_note(
        &self,
        expected: &ResolvedType,
        found: &ResolvedType,
    ) -> Option<String> {
        if expected == found {
            return None;
        }
        let layouts = &self.type_info.declarations.argument_model_layouts;
        if let (Some(left), Some(right)) = (layouts.get(expected), layouts.get(found)) {
            let left = left.argument_model_signature.as_ref()?;
            let right = right.argument_model_signature.as_ref()?;
            for (position, (expected, found)) in left.parameters.iter().zip(&right.parameters).enumerate() {
                if expected != found {
                    let expected = expected.parameter.name.as_deref()?;
                    let found = found.parameter.name.as_deref()?;
                    return Some(format!(
                        "Parameter {} differs: expected '{expected}', found '{found}'",
                        position + 1
                    ));
                }
            }
            if left.parameters.len() != right.parameters.len() {
                let slot = left.parameters.len().min(right.parameters.len());
                let (side, extra) = if let Some(extra) = left.parameters.get(slot) {
                    ("The expected declaration", extra)
                } else {
                    ("The supplied declaration", right.parameters.get(slot)?)
                };
                return Some(format!(
                    "{side} also has parameter '{}'",
                    extra.parameter.name.as_deref()?
                ));
            }
            if left.declaration != right.declaration {
                let names = left.parameters.iter().filter_map(|slot| slot.parameter.name.as_deref());
                let names = names.collect::<Vec<_>>().join(", ");
                return Some(if names.is_empty() {
                    "These declarations each own a separate argument model".to_owned()
                } else {
                    format!("The parameters ({names}) match, and each declaration owns a separate argument model")
                });
            }
            return None;
        }
        let (left, right) = match (expected, found) {
            (ResolvedType::Generic(left_name, left), ResolvedType::Generic(right_name, right))
                if left_name == right_name =>
            {
                (left, right)
            }
            (ResolvedType::Tuple(left), ResolvedType::Tuple(right)) => (left, right),
            _ => return None,
        };
        left.iter()
            .zip(right)
            .find_map(|(expected, found)| self.argument_model_assignment_note(expected, found))
    }

    /// Close models in a generic result before substitution erases which binder supplied each declaration.
    pub(in crate::typechecker) fn close_argument_model_result(
        &mut self,
        template: &ResolvedType,
        type_bindings: &HashMap<String, ResolvedType>,
        span: Span,
    ) -> ResolvedType {
        let mut closed_models = HashMap::new();
        for model in self
            .type_info
            .declarations
            .argument_model_calls
            .get(&span)
            .into_iter()
            .flatten()
        {
            if !demands_projection(template, &model.binder, |operation| operation == Operation::Arguments) {
                continue;
            }
            let CheckedArgumentModelSource::Closed { signature, .. } = &model.source else {
                continue;
            };
            let Some(callable) = type_bindings.get(&model.binder) else {
                continue;
            };
            let Ok(layout) = signature.nominal(Default::default(), &[], model.derives.clone()) else {
                continue;
            };
            let Some(key) = incan_semantics_core::body_ir::nominal_carrier_key(&layout.canonical) else {
                continue;
            };
            let ty = Self::projected_argument_model(callable.clone(), Some(key));
            closed_models.insert(model.binder.clone(), (ty, layout));
        }
        let closed = crate::resolved_type_subst::map_resolved_type_leaves(template, &|ty| {
            let (ResolvedType::Named(binder) | ResolvedType::TypeVar(binder)) = Self::argument_model_callable(ty)?
            else {
                return None;
            };
            closed_models.get(binder).map(|(ty, _)| ty.clone())
        });
        self.type_info
            .declarations
            .argument_model_layouts
            .extend(closed_models.into_values());
        let substituted = crate::resolved_type_subst::substitute_resolved_type(&closed, type_bindings);
        let result = self.expand_type_aliases(substituted);
        // A projected signature at a value boundary is the checked callable contract. Its ABI must keep the
        // original slot presence even when the imported signature reached this boundary as a bare component.
        let component = template.stored_callable_signature().unwrap_or(template);
        if matches!(component, ResolvedType::Generic(base, _) if base == callables::SIGNATURE_PROJECTION)
            && matches!(&result, ResolvedType::Function(..))
        {
            let storage = if template.stored_callable_requires_mut() {
                incan_semantics_core::MUTABLE_CALLABLE_STORAGE
            } else {
                incan_semantics_core::OWNED_CALLABLE_STORAGE
            };
            return ResolvedType::Generic(storage.to_owned(), vec![result]);
        }
        result
    }

    /// Keep a projection's checked source shape and any selected declaration-owned layout identity together.
    fn projected_argument_model(callable: ResolvedType, identity: Option<String>) -> ResolvedType {
        let mut arguments = vec![callable];
        arguments.extend(identity.map(ResolvedType::Named));
        ResolvedType::Generic(callables::ARGUMENTS_PROJECTION.to_owned(), arguments)
    }

    /// Recover a previously checked pending operation after substituting its type argument.
    pub(crate) fn retained_callable_type_operation(name: &str) -> Option<Operation> {
        [Operation::Arguments, Operation::Signature, Operation::Return]
            .into_iter()
            .find(|operation| operation.pending_constructor() == name)
    }

    /// Read the source-level storage type of a projected field using the same role and presence as its native layout.
    pub(in crate::typechecker) fn argument_model_field_type(parameter: &CallableParam) -> ResolvedType {
        use incan_lang::lang::types::collections::CollectionTypeId;
        let payload = match parameter.kind {
            crate::ast::ParamKind::RestPositional => {
                ResolvedType::builtin_generic(CollectionTypeId::List, vec![parameter.ty.clone()])
            }
            crate::ast::ParamKind::RestKeyword => {
                ResolvedType::builtin_generic(CollectionTypeId::Dict, vec![ResolvedType::Str, parameter.ty.clone()])
            }
            _ => parameter.ty.clone(),
        };
        if parameter.has_default {
            ResolvedType::builtin_generic(CollectionTypeId::Option, vec![payload])
        } else {
            payload
        }
    }

    /// Record a checked body's need for the supplying callable's slots even when it asks for no derive.
    pub(in crate::typechecker) fn demand_argument_model_binder(&mut self, ty: &ResolvedType) {
        let Some(binder) = self.active_type_param_name(ty) else {
            return;
        };
        if let Some(identity) = self.symbols.lookup(binder).and_then(|id| self.symbols.identity_of(id))
            && identity.kind == incan_semantics_core::SemanticSourceTargetKind::GenericBinder
        {
            self.type_info
                .declarations
                .argument_model_demands
                .insert(identity.declaration_span);
        }
    }

    /// Retain the checked layout for a closed projection. Open binders remain pending until specialization.
    pub(super) fn retain_closed_argument_model(&mut self, ty: &ResolvedType, span: Span) {
        let Some(callable) = Self::argument_model_callable(ty) else {
            return;
        };
        if self.active_type_param_name(callable).is_some()
            || self.type_info.declarations.argument_model_layouts.contains_key(ty)
        {
            return;
        }
        let Some(shape) = self.projected_callable_signature(callable) else {
            return;
        };
        let ResolvedType::Function(parameters, result) = shape.as_ref() else {
            return;
        };
        let signature = retained_projection_signature(&self.type_info, parameters, result);
        if signature.fields().any(|field| field.is_err())
            || signature
                .parameters
                .iter()
                .any(|slot| incan_semantics_core::substitute_type_parameters(&slot.parameter.ty, &[], &[]).is_err())
            || incan_semantics_core::substitute_type_parameters(&signature.result, &[], &[]).is_err()
        {
            return;
        }
        match signature.nominal(Default::default(), &[], Vec::new()) {
            Ok(layout) => {
                self.type_info
                    .declarations
                    .argument_model_layouts
                    .insert(ty.clone(), layout);
            }
            Err(error) => self.errors.push(CompileError::type_error(error, span)),
        }
    }

    /// Attach the standard decode derive to a concrete argument layout after its first selected decoder call.
    /// The closed layout and each field's existing JSON eligibility check provide the same proof as a generic bound.
    pub(in crate::typechecker) fn retain_closed_argument_decoder(
        &mut self,
        ty: &ResolvedType,
        span: Span,
    ) -> Option<bool> {
        self.retain_closed_argument_model(ty, span);
        let layout = self.type_info.declarations.argument_model_layouts.get(ty)?;
        if layout.derives.iter().any(|derive| derive == "serde::Deserialize") {
            return Some(true);
        }
        let signature = self.projected_callable_signature(Self::argument_model_callable(ty)?)?;
        let ResolvedType::Function(parameters, _) = signature.as_ref() else {
            return None;
        };
        let protocol = stdlib::StdlibJsonTraitId::Deserialize;
        for parameter in parameters {
            let field = Self::argument_model_field_type(parameter);
            if !self.argument_model_payload_has_json_form(&field, protocol) {
                let name = parameter.name().unwrap_or("<unnamed>");
                self.errors.push(CompileError::type_error(
                    format!(
                        "ArgumentsOf cannot derive Deserialize for parameter '{name}' of type '{}'",
                        self.diagnostic_type(&field)
                    ),
                    span,
                ));
                return Some(false);
            }
        }
        self.type_info
            .declarations
            .argument_model_layouts
            .get_mut(ty)?
            .derives
            .push("serde::Deserialize".into());
        Some(true)
    }

    /// A projected signature and an alias to one both keep the arrow's signature kind.
    pub(super) fn is_projected_signature_annotation(&self, annotation: &Type) -> bool {
        if let Some((operation, _)) = self.callable_type_application(annotation) {
            return operation == Operation::Signature;
        }
        let name = match annotation {
            Type::Simple(name) | Type::Generic(name, _) => name.clone(),
            Type::Dotted(segments) | Type::DottedGeneric(segments, _) => segments.join("."),
            _ => return false,
        };
        self.type_aliases.get(&name).is_some_and(|alias| {
            matches!(&alias.target, ResolvedType::Function(..))
                || matches!(&alias.target, ResolvedType::Generic(name, _) if name == Operation::Signature.pending_constructor())
        })
    }

    /// Select a compiler operation from an imported declaration, using its identity through aliases and facades.
    pub(super) fn callable_type_operation(&self, name: &str) -> Option<Operation> {
        let identity = if name.contains('.') {
            &self.type_info.qualified_type_reference(name)?.identity
        } else {
            self.symbols.identity_of(self.symbols.lookup(name)?)?
        };
        if !matches!(&identity.origin, SymbolOrigin::Package { library, module_path }
            if library == stdlib::STDLIB_PRIMITIVES_LOAF
                && module_path.as_slice() == [stdlib::STDLIB_REFLECTION])
        {
            return None;
        }
        Operation::from_declaration(&identity.declaration_name)
    }

    /// Read the application without accepting a bare operator as a value type.
    pub(super) fn callable_type_application<'a>(
        &self,
        annotation: &'a Type,
    ) -> Option<(Operation, &'a [Spanned<Type>])> {
        let (operation, arguments) = match annotation {
            Type::Generic(name, arguments) => (self.callable_type_operation(name), arguments),
            Type::DottedGeneric(path, arguments) => (self.callable_type_operation(&path.join(".")), arguments),
            _ => return None,
        };
        Some((operation?, arguments))
    }

    /// Select the compile-time signature from the same checked adoptions and generic bounds as invocation.
    pub(super) fn projected_callable_signature<'a>(&self, source: &'a ResolvedType) -> Option<Cow<'a, ResolvedType>> {
        if let Some(supplier) = Self::forwarding_parameter(source)
            && let ResolvedType::Function(_, result) = source
        {
            let shape = self.projected_callable_signature(supplier)?;
            let ResolvedType::Function(parameters, _) = shape.into_owned() else {
                return None;
            };
            return Some(Cow::Owned(ResolvedType::Function(parameters, result.clone())));
        }
        if let ResolvedType::Function(..) = source {
            return Some(Cow::Borrowed(source));
        }
        if let Some(signature) = source.stored_callable_signature() {
            return Some(Cow::Borrowed(signature));
        }
        if let Some(binder) = self.active_type_param_name(source) {
            let bounds = self.innermost_type_param_bounds(binder)?;
            let mut signatures = bounds.iter().filter(|bound| self.is_callable_bound(bound));
            let [signature] = signatures.next()?.type_args.as_slice() else {
                return None;
            };
            if signatures.all(|bound| bound.type_args.as_slice() == std::slice::from_ref(signature)) {
                return Some(Cow::Owned(signature.clone()));
            }
            return None;
        }
        self.adopted_callable_signature(source)
            .map(|(signature, _)| Cow::Owned(signature))
    }

    /// Reduce a closed signature or return projection to its existing semantic representation.
    pub(super) fn reduce_callable_type_operation(
        &self,
        operation: Operation,
        arguments: &[ResolvedType],
    ) -> Option<ResolvedType> {
        let [source] = arguments else {
            return None;
        };
        let signature = self.projected_callable_signature(source)?;
        match (operation, signature.as_ref()) {
            (Operation::Signature, ResolvedType::Function(..)) => Some(signature.into_owned()),
            (Operation::Return, ResolvedType::Function(_, result)) => Some(result.as_ref().clone()),
            _ => None,
        }
    }

    /// Explain invalid projections at the written application. A binder can still acquire its checked contract.
    pub(super) fn validate_callable_type_operation(
        &mut self,
        operation: Operation,
        arguments: &[Spanned<Type>],
        span: Span,
    ) {
        let name = operation.declaration();
        let [source] = arguments else {
            self.errors.push(CompileError::type_error(
                format!("{name} expects one callable type argument"),
                span,
            ));
            return;
        };
        let ty = self.resolve_known_annotation(&source.node);
        if ty == ResolvedType::Unknown {
            return;
        }
        let signature = self.projected_callable_signature(&ty);
        let Some(ResolvedType::Function(parameters, result)) = signature.as_deref() else {
            let permits_pending = self.active_type_param_name(&ty).is_some_and(|binder| {
                self.innermost_type_param_bounds(binder)
                    .is_none_or(|bounds| !bounds.iter().any(|bound| self.is_callable_bound(bound)))
            });
            if !permits_pending {
                self.errors.push(CompileError::type_error(
                    format!("{name} requires one unambiguous checked callable signature"),
                    source.span,
                ));
            } else {
                self.type_info.declarations.callable_projections.insert(
                    span,
                    CheckedCallableProjection {
                        input: ty,
                        output: CallableProjectionOutput::Pending,
                    },
                );
            }
            return;
        };
        let output = match operation {
            Operation::Signature => CallableProjectionOutput::Signature(parameters.clone(), result.clone()),
            Operation::Return => CallableProjectionOutput::Return(result.as_ref().clone()),
            Operation::Arguments => {
                let before = self.errors.len();
                let mut fields = Vec::with_capacity(parameters.len());
                for parameter in parameters {
                    match parameter.name() {
                        Some(name) if !parameter.is_mut => {
                            fields.push((name.to_owned(), Self::argument_model_field_type(parameter)));
                        }
                        Some(name) => self.errors.push(CompileError::type_error(
                            format!("ArgumentsOf cannot represent mut parameter '{name}'"),
                            source.span,
                        )),
                        None => self.errors.push(CompileError::type_error(
                            "ArgumentsOf requires a named parameter in every slot".to_owned(),
                            source.span,
                        )),
                    }
                }
                if self.errors.len() != before {
                    return;
                }
                CallableProjectionOutput::Arguments(fields)
            }
        };
        self.type_info
            .declarations
            .callable_projections
            .insert(span, CheckedCallableProjection { input: ty, output });
    }

    /// Keep a native-independent checked result for a forwarding invocation whose source binder is still open.
    pub(in crate::typechecker) fn forwarded_callable_result(&self, callable: &ResolvedType) -> Option<ResolvedType> {
        if let Some(signature) = self.projected_callable_signature(callable) {
            let ResolvedType::Function(_, result) = signature.as_ref() else {
                return None;
            };
            return Some(result.as_ref().clone());
        }
        self.active_type_param_name(callable).map(|name| {
            ResolvedType::Generic(
                callables::RESULT_PROJECTION.to_owned(),
                vec![ResolvedType::TypeVar(name.to_owned())],
            )
        })
    }

    /// A forwarding wrapper supplies the pending signature of the same binder and returns its projected result.
    pub(super) fn forwarding_wrapper_matches(&self, actual: &ResolvedType, expected: &ResolvedType) -> bool {
        let ResolvedType::Function(parameters, result) = actual else {
            return false;
        };
        let [parameter] = parameters.as_slice() else {
            return false;
        };
        let Some(source) = Self::argument_model_callable(&parameter.ty) else {
            return false;
        };
        if parameter.kind != crate::ast::ParamKind::RestKeyword {
            return false;
        }
        if let ResolvedType::Function(required, output) = expected
            && let Some(supplied) = self.projected_callable_signature(source)
            && let ResolvedType::Function(actual, _) = supplied.as_ref()
        {
            return self.callable_signature_covers(actual, result, required, output);
        }
        let ResolvedType::Generic(operation, arguments) = expected else {
            return false;
        };
        operation == callables::SIGNATURE_PROJECTION
            && matches!(arguments.as_slice(), [binder]
                if self.active_type_param_name(binder).is_some()
                    && self.active_type_param_name(binder) == self.active_type_param_name(source))
            && self
                .forwarded_callable_result(source)
                .is_some_and(|required| self.types_compatible(result, &required))
    }
}
