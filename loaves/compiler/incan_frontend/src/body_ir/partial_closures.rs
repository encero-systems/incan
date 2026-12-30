//! Checked local partial surfaces and their declaration-owned forwarding bodies.

use incan_semantics_core::canonical_module_identity;

use crate::symbols::{CallableParam, ResolvedType, callable_slot_projection, projection_changes_layout};
use crate::typechecker::FunctionBindingInfo;

use super::args::fixed_elements;
use super::{
    AbiV0RuntimeRequirement, BodyBuilder, CompilerNodeId, FunctionDefaultSource, HirSourceSpan, IncanType,
    SemanticSourceTargetKind, ast, bir, hir_span, semantic_type_from_resolved,
};

/// One checked function or retained constructor, including the complete source parameter surface and its defaults.
struct PartialClosureTarget {
    name: String,
    binding: FunctionBindingInfo,
    constructor: Option<bir::NominalDeclaration>,
    direct_call_id: Option<CompilerNodeId>,
    defaults: Option<Vec<FunctionDefaultSource>>,
    /// Ordered function arguments already instantiated by the checker at this partial's whole span.
    type_args: Vec<IncanType>,
}

/// The partial's lexical frame, whose private bindings are restored after its forwarding body is built.
struct PartialClosureFrame {
    scope: bir::ScopeId,
    captured_operands: Vec<bir::Operand>,
    capture_locals: Vec<bir::LocalId>,
    parameters: Vec<bir::CallableParam>,
    argument_locals: Vec<bir::LocalId>,
    previous_bindings: Vec<(String, Option<bir::LocalId>)>,
}

/// One erased argument layout and the checked supplier slots to which it forwards.
pub(super) struct StoredCallableProjection {
    supplied: Vec<CallableParam>,
    required: Vec<CallableParam>,
    slots: Vec<usize>,
    supplier_type: IncanType,
    erases_nominal: bool,
    view_type: IncanType,
    result: IncanType,
}

impl BodyBuilder<'_, '_> {
    /// Retain the checked projection for a supplier already held in erased storage. A named declaration continues
    /// through the named-item path, where its own defaults remain available.
    pub(super) fn stored_callable_projection(&self, span: ast::Span) -> Option<StoredCallableProjection> {
        let view = self.type_info.value_destination_type(span)?;
        let ResolvedType::Function(required, result) = view.stored_callable_signature().unwrap_or(view) else {
            return None;
        };
        if self.type_info.resolved_identity(span).is_some_and(|identity| {
            identity.kind == SemanticSourceTargetKind::Function
                && identity.namespace == incan_semantics_core::SymbolNamespace::OrdinaryLexical
        }) {
            return None;
        }
        let nominal = self.type_info.expressions.nominal_callable_projections.get(&span);
        let supplier = nominal.or_else(|| self.type_info.expr_type(span))?;
        let ResolvedType::Function(supplied, _) = supplier.stored_callable_signature().unwrap_or(supplier) else {
            return None;
        };
        let slots = callable_slot_projection(supplied, required)?;
        if !projection_changes_layout(supplied, required, &slots) {
            return None;
        }
        Some(StoredCallableProjection {
            supplied: supplied.clone(),
            required: required.clone(),
            slots,
            supplier_type: self.checked_type(supplier),
            erases_nominal: nominal.is_some(),
            view_type: self.checked_type(view),
            result: self.checked_type(result),
        })
    }

    /// Capture the evaluated supplier and forward exactly the retained argument permutation and rest packs.
    /// Omitted inputs pass through as presence carriers, so only the supplier evaluates its defaults.
    pub(super) fn lower_projected_stored_callable(
        &mut self,
        projection: StoredCallableProjection,
        supplier: bir::Operand,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let StoredCallableProjection {
            supplied,
            required,
            slots,
            supplier_type,
            erases_nominal,
            view_type,
            result,
        } = projection;
        let supplier = if erases_nominal {
            self.push_assign_temp(bir::Rvalue::Use(supplier), supplier_type.clone(), scope, span, out)
        } else {
            supplier
        };
        let frame = self.new_scope(Some(scope), span);
        let captured = self.new_temp(supplier_type, frame, span);
        self.locals[captured.index()].origin = bir::LocalOrigin::Captured;
        let parameters = self.projected_callable_parameters(&required, &slots, None, frame, span);
        let mut statements = Vec::new();
        let (arguments, binding) =
            self.projected_callable_arguments(&supplied, &parameters, &slots, frame, span, &mut statements);
        let target = bir::LocalCallableTarget {
            operand: bir::PlaceOperand {
                place: bir::Place::from_local(captured),
                fact: bir::OwnershipFact::Borrow,
                last_use: false,
            },
            binding,
        };
        let result = self.push_call_temp(
            bir::Callee::Function(bir::CallableTarget::Local(target)),
            arguments,
            result,
            frame,
            span,
            false,
            &mut statements,
        );
        self.push_assign_temp(
            bir::Rvalue::Closure {
                params: parameters,
                captured_operands: vec![supplier],
                body: Box::new(bir::ClosureBody {
                    native_storage: None,
                    function_item: false,
                    consumes_environment: false,
                    original_callable: None,
                    capture_locals: vec![captured],
                    stmts: statements,
                    result,
                }),
            },
            view_type,
            scope,
            span,
            out,
        )
    }

    /// Materialize the checked erased layout by forwarding to the exact named supplier. Slot selection uses the
    /// source-level parameter roles, before Body IR flattens fixed inputs into native slots.
    pub(super) fn lower_projected_function_item(
        &mut self,
        item: &ast::PartialExpr,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let expr_span = item.target.span;
        let destination = self.type_info.value_destination_type(expr_span)?;
        let ResolvedType::Function(required, result) = destination.stored_callable_signature().unwrap_or(destination)
        else {
            return None;
        };
        let ResolvedType::Function(supplied, _) = self.type_info.expr_type(expr_span)? else {
            return None;
        };
        let projection = callable_slot_projection(supplied, required)?;
        if !projection_changes_layout(supplied, required, &projection) {
            return None;
        }
        let span = hir_span(expr_span);
        let target = match self.local_partial_target(item, expr_span) {
            Ok(target) if target.binding.identity.is_some() && target.constructor.is_none() => target,
            _ => {
                return Some(self.unsupported_operand(
                    "callable projection without a checked function declaration".into(),
                    scope,
                    span,
                    out,
                ));
            }
        };
        let view_type = self.checked_type(destination);
        let result_type = self.checked_type(result);
        let required = required.clone();
        let frame = self.new_scope(Some(scope), span);
        let parameters = self.projected_callable_parameters(&required, &projection, Some(&target), frame, span);
        let mut statements = Vec::new();
        let (arguments, binding) = self.projected_callable_arguments(
            &target.binding.params,
            &parameters,
            &projection,
            frame,
            span,
            &mut statements,
        );
        let result = self.push_call_temp(
            bir::Callee::Function(bir::CallableTarget::Named(bir::NamedCallableTarget {
                name: target.name,
                direct_call_id: target.direct_call_id,
                builtin: None,
                type_args: target.type_args,
                binding,
                canonical: target.binding.identity,
                receiver_type: None,
                trait_arguments: None,
            })),
            arguments,
            result_type,
            frame,
            span,
            false,
            &mut statements,
        );
        Some(self.push_assign_temp(
            bir::Rvalue::Closure {
                params: parameters,
                captured_operands: Vec::new(),
                body: Box::new(bir::ClosureBody {
                    native_storage: None,
                    function_item: false,
                    consumes_environment: false,
                    original_callable: None,
                    capture_locals: Vec::new(),
                    stmts: statements,
                    result,
                }),
            },
            view_type,
            scope,
            span,
            out,
        ))
    }

    /// Give the forwarding closure the view's caller-facing slots. A default belongs to the slot's supplier.
    fn projected_callable_parameters(
        &mut self,
        required: &[CallableParam],
        projection: &[usize],
        target: Option<&PartialClosureTarget>,
        scope: bir::ScopeId,
        span: HirSourceSpan,
    ) -> Vec<bir::CallableParam> {
        required
            .iter()
            .zip(projection)
            .map(|(parameter, supplied)| {
                let ty = super::variadics::parameter_storage_type(self.checked_type(&parameter.ty), parameter.kind);
                let ty = if target.is_none() && parameter.has_default {
                    incan_semantics_core::generic(incan_semantics_core::OPTIONAL_CALLABLE_INPUT.to_owned(), vec![ty])
                } else {
                    ty
                };
                let local = self.new_temp(ty.clone(), scope, span);
                self.locals[local.index()].origin = bir::LocalOrigin::Parameter;
                let default = if parameter.has_default
                    && let Some(target) = target
                {
                    match target.defaults.as_ref().and_then(|sources| sources.get(*supplied)) {
                        Some(source) => self.lower_callable_default(source.default.as_ref(), scope),
                        None => bir::CallableParamDefault::Unsupported {
                            span,
                            description: "no retained default for the projected callable slot".into(),
                        },
                    }
                } else {
                    bir::CallableParamDefault::Required
                };
                bir::CallableParam {
                    local,
                    name: parameter.name.clone().unwrap_or_default(),
                    ty,
                    kind: super::parameter_types::source_parameter_kind(parameter.kind),
                    span,
                    default,
                    mutable: parameter.is_mut,
                    native_vector: false,
                    native_owned: super::parameter_types::native_collection_parameter(&parameter.ty, self.type_info),
                    input_access: self
                        .type_info
                        .checked_function_input(&parameter.ty)
                        .map_or(incan_semantics_core::IncanInputAccess::Inferred, |(access, _)| access),
                }
            })
            .collect()
    }

    /// Assemble the selected supplier slots once. Fixed values retain their passing mode and a variadic slot
    /// receives one owned pack in caller order.
    fn projected_callable_arguments(
        &mut self,
        supplied: &[CallableParam],
        required: &[bir::CallableParam],
        projection: &[usize],
        scope: bir::ScopeId,
        span: HirSourceSpan,
        statements: &mut Vec<bir::Statement>,
    ) -> (Vec<bir::ArgumentElement>, bir::ArgumentBinding) {
        let mut slots = vec![Vec::new(); supplied.len()];
        for (parameter, slot) in required.iter().zip(projection) {
            slots[*slot].push(parameter);
        }
        let mut operands = Vec::with_capacity(supplied.len());
        let mut arguments = Vec::with_capacity(supplied.len());
        let mut defaulted_slots = Vec::new();
        for (slot, (parameter, sources)) in supplied.iter().zip(slots).enumerate() {
            let value = if parameter.kind.is_fixed() {
                let Some(source) = sources.first() else {
                    defaulted_slots.push(slot);
                    continue;
                };
                let value = self.temp_operand(source.local, &source.ty);
                if source.mutable {
                    self.borrow_for_mut_parameter(value)
                } else {
                    value
                }
            } else if let [source] = sources.as_slice()
                && source.kind == super::parameter_types::source_parameter_kind(parameter.kind)
            {
                self.temp_operand(source.local, &source.ty)
            } else {
                let ty = super::variadics::parameter_storage_type(self.checked_type(&parameter.ty), parameter.kind);
                let pack = if parameter.kind == ast::ParamKind::RestPositional {
                    bir::Rvalue::Aggregate(
                        bir::AggregateKind::List,
                        sources
                            .into_iter()
                            .map(|source| {
                                let operand = self.temp_operand(source.local, &source.ty);
                                if source.kind == incan_semantics_core::IncanCallableParamKind::RestPositional {
                                    bir::ArgumentElement::Spread(bir::SpreadElement {
                                        source: operand,
                                        kind: bir::SpreadKind::Sequence,
                                    })
                                } else {
                                    bir::ArgumentElement::One(operand)
                                }
                            })
                            .collect(),
                    )
                } else {
                    bir::Rvalue::Dict(Vec::new())
                };
                self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
                self.push_assign_temp(pack, ty, scope, span, statements)
            };
            arguments.push(bir::BoundArgument {
                slot,
                written_position: operands.len(),
            });
            operands.push(bir::ArgumentElement::One(value));
        }
        (
            operands,
            bir::ArgumentBinding::Resolved {
                arguments,
                defaulted_slots,
            },
        )
    }

    /// Retain a module member's checked signature and selected function identity without reading the namespace.
    ///
    /// The receiver must be the checker's module binding, and the member must independently select a function.
    /// Its source name supplies diagnostics only; no local declaration or default body is selected by that name.
    fn module_partial_target(
        &self,
        partial: &ast::PartialExpr,
        expression_span: ast::Span,
    ) -> Result<PartialClosureTarget, String> {
        let ast::Expr::Field(base, name) = &partial.target.node else {
            return Err("partial callable with a non-function-name target".to_owned());
        };
        if !self.is_module_namespace_span(base.span) {
            return Err("partial callable without a checked module receiver".to_owned());
        }
        let identity = self
            .type_info
            .resolved_identity(partial.target.span)
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Function)
            .ok_or("module function value without a checked canonical function")?;
        let callable = self
            .type_info
            .declarations
            .body_ir_decorator_applications
            .get(&partial.target.span)
            .map(|application| {
                crate::resolved_type_subst::substitute_resolved_type(
                    &application.callable_type,
                    &application.type_bindings,
                )
            })
            .or_else(|| self.type_info.expr_type(partial.target.span).cloned());
        let Some(ResolvedType::Function(params, result)) = callable else {
            return Err("module function value without a checked callable signature".to_owned());
        };
        if params.iter().any(|parameter| {
            parameter.name.is_none() || (!partial.args.is_empty() && parameter.kind != ast::ParamKind::Normal)
        }) {
            return Err("partial callable target with an unnamed or rest parameter".to_owned());
        }
        Ok(PartialClosureTarget {
            name: name.clone(),
            binding: FunctionBindingInfo {
                is_async: false,
                params,
                return_type: *result,
                identity: Some(identity.clone()),
            },
            constructor: None,
            direct_call_id: None,
            defaults: None,
            type_args: self.partial_instance_arguments(partial, expression_span)?,
        })
    }

    /// Consume the checker's exact constructor selection or existing function binding, never an inferred backend name.
    fn local_partial_target(
        &self,
        partial: &ast::PartialExpr,
        expression_span: ast::Span,
    ) -> Result<PartialClosureTarget, String> {
        let ast::Expr::Ident(name) = &partial.target.node else {
            return self.module_partial_target(partial, expression_span);
        };

        // ---- Checked target identity and retained constructor layout ----
        let selected = self.type_info.resolved_identity(partial.target.span);
        let constructor = if selected.is_some_and(|identity| {
            matches!(
                identity.kind,
                SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class | SemanticSourceTargetKind::Newtype
            )
        }) {
            let declaration = selected
                .and_then(|identity| self.declarations.nominal(identity))
                .filter(|declaration| {
                    declaration.type_parameters.is_empty()
                        || matches!(
                            declaration.canonical.kind,
                            SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class
                        )
                })
                .filter(|declaration| {
                    canonical_module_identity(&declaration.canonical).as_deref() == Some(self.module_identity)
                })
                .ok_or("partial callable without a retained same-module constructor")?;
            if declaration.canonical.kind == SemanticSourceTargetKind::Newtype
                && !super::partials::plain_newtype_partial(&declaration.canonical, self.type_info)
            {
                return Err("partial newtype constructor requiring validation".to_owned());
            }
            Some(declaration.clone())
        } else {
            None
        };

        // ---- Complete source parameter signature ----
        let binding = if let Some(declaration) = &constructor {
            let Some(ResolvedType::Function(params, result)) = self.type_info.expr_type(partial.target.span) else {
                return Err("partial constructor without a checked callable signature".to_owned());
            };
            FunctionBindingInfo {
                is_async: false,
                params: params.clone(),
                return_type: (**result).clone(),
                identity: Some(declaration.canonical.clone()),
            }
        } else {
            self.type_info
                .declarations
                .function_bindings
                .get(name)
                .cloned()
                .ok_or("partial callable target with no resolvable top-level function signature")?
        };
        if binding.params.iter().any(|parameter| {
            parameter.name.is_none() || (!partial.args.is_empty() && parameter.kind != ast::ParamKind::Normal)
        }) {
            return Err("partial callable target with an unnamed or rest parameter".to_owned());
        }

        // ---- Declaration-owned defaults and executable identity ----
        // A same-module callable alias names its target's declaration: the forwarding call reaches that declaration
        // under its own name and identity, never the alias spelling (RFC 107: aliases are not wrappers).
        let aliased = binding
            .identity
            .as_ref()
            .or(selected)
            .filter(|identity| {
                identity.kind == SemanticSourceTargetKind::Function && identity.declaration_name != *name
            })
            .filter(|identity| canonical_module_identity(identity).as_deref() == Some(self.module_identity))
            .map(|identity| identity.declaration_name.as_str());
        let source_name = constructor
            .as_ref()
            .map(|declaration| declaration.name.as_str())
            .or(aliased)
            .unwrap_or(name.as_str());
        let direct_call_id = self
            .local_function_declarations
            .get(source_name)
            .and_then(|candidates| match candidates.as_slice() {
                [span] => Some(CompilerNodeId::declaration_at(self.module_identity, *span)),
                _ => None,
            });
        let defaults = self.function_default_sources.get(source_name).cloned();
        let name = source_name.to_owned();
        Ok(PartialClosureTarget {
            name,
            binding,
            constructor,
            direct_call_id,
            defaults,
            type_args: if selected.is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Function) {
                self.partial_instance_arguments(partial, expression_span)?
            } else {
                Vec::new()
            },
        })
    }

    /// Capture written presets once, as their checked holds select, before later expressions can change their source
    /// places, then install the checked
    /// parameter surface in its private closure scope. Source evaluation precedes synthetic capture bindings so an
    /// internal name cannot shadow a subsequent preset expression.
    fn local_partial_frame(
        &mut self,
        partial: &ast::PartialExpr,
        target: &PartialClosureTarget,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> PartialClosureFrame {
        let mut values = Vec::with_capacity(partial.args.len());
        for argument in &partial.args {
            let (ty, value) = self.partial_preset_capture(&argument.value, scope, out);
            values.push((&argument.name, ty, value));
        }
        let mut frame = PartialClosureFrame {
            scope: self.new_scope(Some(scope), span),
            captured_operands: Vec::new(),
            capture_locals: Vec::new(),
            parameters: Vec::new(),
            argument_locals: Vec::new(),
            previous_bindings: Vec::new(),
        };
        let mut presets = std::collections::HashMap::new();

        // ---- Bind captures after all creation-site expressions have been evaluated ----
        for (preset, ty, value) in values {
            frame.captured_operands.push(value);
            let name = format!("__partial_preset_{preset}");
            let previous = self.bindings.get(&name).copied();
            let local = self.declare_new_local(name.clone(), ty, frame.scope, span);
            self.locals[local.index()].origin = bir::LocalOrigin::Captured;
            frame.capture_locals.push(local);
            presets.insert(preset.clone(), local);
            frame.previous_bindings.push((name, previous));
        }

        // ---- Full parameter surface with overridable defaults ----
        for (index, parameter) in target.binding.params.iter().enumerate() {
            let Some(name) = &parameter.name else {
                continue;
            };
            let ty = super::input_access::value_type(self, target.binding.identity.as_ref(), index, &parameter.ty);
            let ty = super::variadics::parameter_storage_type(ty, parameter.kind);
            let previous = self.bindings.get(name).copied();
            let local = self.declare_new_local(name.clone(), ty.clone(), frame.scope, span);
            self.locals[local.index()].origin = bir::LocalOrigin::Parameter;
            let source = target.defaults.as_ref().and_then(|defaults| defaults.get(index));
            let default = match presets.get(name).copied() {
                Some(capture) => bir::CallableParamDefault::PartialPreset { capture },
                None => match source {
                    Some(source) => self.lower_callable_default(source.default.as_ref(), frame.scope),
                    None if parameter.has_default => bir::CallableParamDefault::Unsupported {
                        span,
                        description: format!(
                            "partial target {} declares a default Body IR could not source",
                            target.name
                        ),
                    },
                    None => bir::CallableParamDefault::Required,
                },
            };
            let mut projected = bir::CallableParam {
                local,
                kind: super::parameter_types::source_parameter_kind(parameter.kind),
                name: name.clone(),
                ty,
                span: source.map_or(span, |source| hir_span(source.param_span)),
                default,
                mutable: parameter.is_mut,
                input_access: incan_semantics_core::IncanInputAccess::Inferred,
                native_vector: false,
                native_owned: super::parameter_types::native_collection_parameter(&parameter.ty, self.type_info),
            };
            super::input_access::apply(&mut projected, self.type_info, target.binding.identity.as_ref(), index);
            frame.parameters.push(projected);
            if frame.parameters.last().is_some_and(|parameter| parameter.native_owned) {
                self.owned_parameters.insert(local);
            } else if parameter.is_mut {
                self.borrowed_parameters.insert(local);
            } else {
                // The partial's frame owns what it binds: its preset, or a copy of a borrowed one that the target
                // keeps, so the forwarded call moves it at its last use instead of copying it again.
                self.owned_parameters.insert(local);
            }
            frame.argument_locals.push(local);
            frame.previous_bindings.push((name.clone(), previous));
        }
        frame
    }

    /// Forward declaration-order arguments with their checked passing modes; construction retains physical field slots.
    fn local_partial_forward(
        &mut self,
        target: PartialClosureTarget,
        frame: &PartialClosureFrame,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        // ---- Declaration-order operands and passing modes ----
        let arguments = frame
            .argument_locals
            .iter()
            .zip(&target.binding.params)
            .map(|(&local, parameter)| {
                let ty = super::variadics::parameter_storage_type(self.checked_type(&parameter.ty), parameter.kind);
                let place = bir::Place::from_local(local);
                let (fact, last_use) = self.ownership_fact_for_place(&place, &ty);
                let operand = bir::Operand::place(place, fact, last_use);
                if parameter.is_mut {
                    self.borrow_for_mut_parameter(operand)
                } else {
                    operand
                }
            })
            .collect::<Vec<_>>();
        let ty = semantic_type_from_resolved(&target.binding.return_type);
        let binding = bir::ArgumentBinding::resolved_positional(arguments.len());

        // ---- Retained physical construction layout ----
        if let Some(declaration) = target.constructor {
            if !super::partials::constructor_parameter_layout_matches(&frame.parameters, &declaration) {
                return self.unsupported_operand(
                    "partial constructor parameters differ from retained field layout".to_owned(),
                    frame.scope,
                    span,
                    out,
                );
            }
            let constructor = bir::ConstructorTarget {
                name: declaration.name,
                canonical: Some(declaration.canonical),
                direct_declaration_id: Some(declaration.direct_declaration_id),
                canonical_field_layout: Some(declaration.fields),
                binding,
            };
            return self.push_assign_temp(
                bir::Rvalue::Aggregate(
                    bir::AggregateKind::Constructor(Box::new(constructor)),
                    fixed_elements(arguments),
                ),
                ty,
                frame.scope,
                span,
                out,
            );
        }

        // ---- Checked function forwarding ----
        let callee = bir::Callee::Function(bir::CallableTarget::Named(bir::NamedCallableTarget {
            receiver_type: None,
            trait_arguments: None,
            name: target.name,
            direct_call_id: target.direct_call_id,
            builtin: None,
            canonical: target.binding.identity,
            type_args: target.type_args,
            binding,
        }));
        match self.guard_provider_forwarding(callee, &frame.parameters, span) {
            Ok(callee) => self.push_call_temp(callee, fixed_elements(arguments), ty, frame.scope, span, false, out),
            Err(reason) => self.unsupported_operand(reason, frame.scope, span, out),
        }
    }

    /// Build a reusable preset environment and restore every private binding before returning its closure operand.
    pub(super) fn lower_local_partial(
        &mut self,
        partial: &ast::PartialExpr,
        expr_span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let span = hir_span(expr_span);
        let target = match self.local_partial_target(partial, expr_span) {
            Ok(target) => target,
            Err(reason) => return self.unsupported_operand(reason, scope, span, out),
        };
        let frame = self.local_partial_frame(partial, &target, scope, span, out);
        let mut statements = Vec::new();
        let result = self.local_partial_forward(target, &frame, span, &mut statements);
        for (name, previous) in frame.previous_bindings.into_iter().rev() {
            match previous {
                Some(local) => {
                    self.bindings.insert(name, local);
                }
                None => {
                    self.bindings.remove(&name);
                }
            }
        }
        let ty = self.resolve_ty(expr_span);
        let consumes_environment = self.partial_consumes_environment(partial);
        self.push_assign_temp(
            bir::Rvalue::Closure {
                params: frame.parameters,
                captured_operands: frame.captured_operands,
                body: Box::new(bir::ClosureBody {
                    native_storage: None,
                    function_item: false,
                    consumes_environment,
                    original_callable: None,
                    capture_locals: frame.capture_locals,
                    stmts: statements,
                    result,
                }),
            },
            ty,
            scope,
            span,
            out,
        )
    }
}
