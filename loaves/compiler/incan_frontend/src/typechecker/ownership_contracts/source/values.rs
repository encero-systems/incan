//! Access projection for computed values and construction from checked sources.

use std::collections::BTreeSet;

use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin};

use super::retained_results::RetainedResult;
use super::{Builder, ResolvedType, Unavailable};
use crate::ast::{CallArg, Expr, ListEntry, Span, Spanned};
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::symbols::TypeInfo;

impl Builder<'_> {
    /// Transfer each already checked list element or spread through the same owning-value boundary.
    pub(super) fn consumed_list(
        &mut self,
        entries: &[crate::ast::ListEntry],
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let values = entries.iter().map(|entry| match entry {
            crate::ast::ListEntry::Element(value) | crate::ast::ListEntry::Spread(value) => value,
        });
        self.consumed_values(values, incoming)
    }

    /// Evaluate an aggregate display using its already checked storage type, preserving its retained inputs.
    pub(super) fn aggregate_storage(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let ty = self.checker.type_info.expr_type(expression.span).ok_or(Unavailable {
            span: expression.span,
            reason: "display has no checked storage type".into(),
        })?;
        self.stored_value(expression, ty, incoming)
    }

    /// Use the constructor binding selected for the exact call, including foreign and module-qualified layouts.
    pub(super) fn selected_constructor_fields(
        &self,
        span: Span,
    ) -> Option<&crate::typechecker::type_info::ConstructorFieldBinding> {
        self.checker.type_info.body_ir_constructor_field_binding(span)
    }

    /// Evaluate the checked call and its indices once, then carry any source loan needed by the projected value.
    pub(super) fn read_call_result_projection(
        &mut self,
        expression: &Spanned<Expr>,
        projection: super::call_results::CallResultProjection<'_>,
        incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let call = projection.call;
        let value = if projection.retains_source {
            self.evaluate_input_value(call, incoming, false)?
        } else {
            RetainedResult {
                incoming: self.expression(call, incoming, false)?,
                loans: Vec::new(),
            }
        };
        self.finish_computed_projection(expression, projection.indices, value)
    }

    /// A computed projection has temporary storage. A result relation on its base determines the loans
    /// available to the projected value, and the projection grants no write access to their source.
    pub(super) fn read_computed_projection(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Option<RetainedResult>, Unavailable> {
        let (base, index) = match &expression.node {
            Expr::Index(base, index) if self.checker.type_info.resolved_operator_call(expression.span).is_none() => {
                (base, Some(index.as_ref()))
            }
            Expr::Field(base, _)
                if super::call_results::stored_projection_identity(&self.checker.type_info, expression).is_some() =>
            {
                (base, None)
            }
            _ => return Ok(None),
        };
        let value = self.evaluate_input_value(base, incoming, false)?;
        let value = self.finish_computed_projection(expression, index, value)?;
        if !value.loans.is_empty()
            && self
                .checker
                .type_info
                .expr_type(expression.span)
                .is_some_and(super::retained_results::holds_lazy_reader)
        {
            return self
                .carry_result(value.loans, expression.span, value.incoming)
                .map(Some);
        }
        Ok(Some(value))
    }

    /// Recognize a projection before evaluating it so callers can retain its loans without evaluating it twice.
    pub(super) fn retained_projection(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Option<RetainedResult>, Unavailable> {
        if let Expr::Paren(inner) = &expression.node {
            return self.retained_projection(inner, incoming);
        }
        if let Some(projection) = super::call_results::call_result_projection(&self.checker.type_info, expression) {
            return self
                .read_call_result_projection(expression, projection, incoming)
                .map(Some);
        }
        if matches!(expression.node, Expr::Field(..) | Expr::Index(..)) && self.optional_place(expression)?.is_none() {
            return self.read_computed_projection(expression, incoming);
        }
        Ok(None)
    }

    /// Independent extracted values end the base's loans at the read. A projected value holding a loan carries it
    /// into its destination, as it would if the call result had been bound first.
    pub(super) fn projection_holds_dependency(&self, expression: &Spanned<Expr>) -> bool {
        self.checker.type_info.expr_type(expression.span).is_some_and(|ty| {
            self.checker.type_holds_borrow(ty)
                || self.checker.type_holds_native_loan(ty)
                || super::retained_results::holds_lazy_reader(ty)
        })
    }

    /// Identify an authenticated computed projection whose loan lasts past the projection itself.
    pub(super) fn retaining_call_projection(&self, expression: &Spanned<Expr>) -> bool {
        let expression = super::super::builtins::view_call(expression);
        self.projection_holds_dependency(expression)
            && super::call_results::call_result_projection(&self.checker.type_info, expression)
                .is_some_and(|projection| projection.retains_source)
    }

    /// Evaluate index operands before the projection reads the base's retained sources.
    fn finish_computed_projection<'a>(
        &mut self,
        expression: &Spanned<Expr>,
        indices: impl IntoIterator<Item = &'a Spanned<Expr>>,
        mut value: RetainedResult,
    ) -> Result<RetainedResult, Unavailable> {
        for index in indices {
            value.incoming = self.expression(index, value.incoming, false)?;
        }
        for &id in &value.loans {
            let source = self.graph.loans[id.0].source.clone();
            value.incoming = self.event(
                value.incoming,
                super::Event::Access {
                    place: source,
                    access: super::Access::Read,
                    through: Some(id),
                },
                expression.span,
            );
        }
        if !self.projection_holds_dependency(expression) {
            value.loans.clear();
        }
        Ok(value)
    }

    /// A checked tuple evaluates each independent value or transferred element at its written position.
    pub(super) fn tuple_construction(
        &mut self,
        items: &[Spanned<Expr>],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let components = self
            .checker
            .type_info
            .expr_type(span)
            .and_then(ResolvedType::tuple_elements)
            .filter(|types| types.len() == items.len())
            .ok_or(Unavailable {
                span,
                reason: "tuple construction needs checked component types".into(),
            })?;
        for (item, expected) in items.iter().zip(components) {
            if self.fresh_or_copy_field(item)
                || self
                    .checker
                    .native_result_is_independent(super::super::builtins::view_call(item).span)
            {
                incoming = self.expression(item, incoming, false)?;
            } else if let Some(plan) =
                self.classify_value_use(item, super::value_uses::ValueUseContext::AggregateElement(expected))?
            {
                incoming = self.apply_value_use(item, plan, incoming)?;
            } else {
                incoming = self.stored_value(item, expected, incoming)?;
            }
        }
        Ok(incoming)
    }

    /// A stored reference uses the canonical ownership mode, including source wrappers not yet projected to native
    /// reference types. Same-spelled user types retain their ordinary owned field behavior.
    pub(super) fn borrowed_field_type<'ty>(&self, ty: &'ty ResolvedType) -> Option<(bool, &'ty ResolvedType)> {
        match ty {
            ResolvedType::Ref(inner) => Some((false, inner)),
            ResolvedType::RefMut(inner) => Some((true, inner)),
            ResolvedType::Generic(name, arguments) => {
                let [inner] = arguments.as_slice() else { return None };
                match self.checker.explicit_ownership_mode(name)? {
                    OwnershipMode::Borrowed => Some((false, inner)),
                    OwnershipMode::BorrowedMut | OwnershipMode::Reference => Some((true, inner)),
                    OwnershipMode::Owned => None,
                }
            }
            _ => None,
        }
    }

    /// The field type each written constructor argument at `span` fills, in written order, with the owner's type
    /// arguments substituted; a newtype yields its substituted underlying type. `None` without a checked nominal owner
    /// or field binding.
    pub(super) fn constructor_argument_types(&self, span: Span) -> Option<Vec<ResolvedType>> {
        let ty = self.checker.type_info.expr_type(span)?;
        let (owner, arguments) = match ty {
            ResolvedType::Named(owner) => (owner, &[][..]),
            ResolvedType::Generic(owner, arguments) => (owner, arguments.as_slice()),
            _ => return None,
        };
        let (parameters, fields, order) = match self.checker.lookup_type_info(owner)? {
            TypeInfo::Model(info) => (&info.type_params, &info.fields, &info.field_order),
            TypeInfo::Class(info) => (&info.type_params, &info.fields, &info.field_order),
            TypeInfo::Newtype(info) => {
                let underlying =
                    substitute_resolved_type(&info.underlying, &type_param_subst_map(&info.type_params, arguments));
                return Some(vec![underlying]);
            }
            _ => return None,
        };
        let substitution = type_param_subst_map(parameters, arguments);
        let binding = self.selected_constructor_fields(span)?;
        binding
            .argument_slots
            .iter()
            .map(|slot| {
                let name = order.get(*slot)?;
                let field = fields.get(name)?;
                Some(substitute_resolved_type(&field.ty, &substitution))
            })
            .collect()
    }

    /// Mark the payloads of one selected source enum variant that store a direct or transitive borrow.
    pub(super) fn enum_view_constructor_fields(&self, callee: &Spanned<Expr>, span: Span) -> Option<Vec<bool>> {
        let Expr::Field(base, variant) = &callee.node else {
            return None;
        };
        self.enum_view_method_constructor_fields(base, variant, span)
    }

    /// Mark view payloads for the method-shaped `Enum.Variant(...)` AST used by ordinary source syntax.
    pub(super) fn enum_view_method_constructor_fields(
        &self,
        base: &Spanned<Expr>,
        written_variant: &str,
        span: Span,
    ) -> Option<Vec<bool>> {
        let checked_ty = self
            .checker
            .type_info
            .expr_type(span)
            .or_else(|| self.checker.type_info.expr_type(base.span));
        let (owner, arguments) = match checked_ty {
            Some(ResolvedType::Named(owner)) => (owner.as_str(), &[][..]),
            Some(ResolvedType::Generic(owner, arguments)) => (owner.as_str(), arguments.as_slice()),
            _ => match &base.node {
                Expr::Ident(owner) => (owner.as_str(), &[][..]),
                _ => return None,
            },
        };
        let TypeInfo::Enum(info) = self.checker.lookup_type_info(owner)? else {
            return None;
        };
        let variant = info
            .variant_aliases
            .get(written_variant)
            .map(String::as_str)
            .unwrap_or(written_variant);
        let substitution = type_param_subst_map(&info.type_params, arguments);
        Some(
            info.variant_fields
                .get(variant)?
                .iter()
                .map(|field| {
                    let field = substitute_resolved_type(field, &substitution);
                    self.checker.type_holds_borrow(&field)
                })
                .collect(),
        )
    }

    /// Evaluate a checker-selected payload variant as fresh storage. Each payload is fresh, Copy, an exact
    /// transferable place, or a place read through a borrow, which the payload receives as a copy (RFC 164). An
    /// exclusive borrow itself never becomes owned by crossing the variant boundary.
    pub(super) fn variant_construction(
        &mut self,
        arguments: &[CallArg],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        for (index, argument) in arguments.iter().enumerate() {
            let (CallArg::Positional(value) | CallArg::Named(_, value)) = argument else {
                return Err(Unavailable {
                    span,
                    reason: "variant construction needs fixed checked payloads".into(),
                });
            };
            if !self.fresh_or_copy_field(value) {
                // A payload read through a borrow is stored as a copy (RFC 164); the exclusive borrow itself never is.
                let place = self.optional_place(value)?;
                let copied = place.as_ref().is_some_and(|place| {
                    (place.through.is_some() || self.borrowed_inputs.contains(&place.place.root))
                        && !self.stores_exclusive_borrow(value, place)
                });
                let Some(place) = place.filter(|_| !copied) else {
                    let destination = self
                        .checker
                        .type_info
                        .call_site_callable_params(span)
                        .and_then(|params| params.get(index))
                        .ok_or(Unavailable {
                            span: value.span,
                            reason: "variant store has no selected payload type".into(),
                        })?;
                    incoming = self.stored_value(value, &destination.ty, incoming)?;
                    continue;
                };
                if place.through.is_some() || self.borrowed_inputs.contains(&place.place.root) {
                    if self.inferred_element_copy(value, &place) {
                        incoming = self.expression(value, incoming, false)?;
                        continue;
                    }
                    return Err(Unavailable {
                        span: value.span,
                        reason: super::BORROWED_VALUE_IN_OWNED_FIELD.into(),
                    });
                }
                self.constrained.insert(place.place.root);
                incoming = self.expression(value, incoming, true)?;
                self.record_store_read(value, &incoming);
                continue;
            }
            incoming = self.expression(value, incoming, false)?;
        }
        Ok(incoming)
    }

    /// An inferred element alias may supply an independent stored value through its ordinary copy operation.
    /// Keep the loan active for the read. An explicit borrowed local still requires an owned value at the boundary.
    fn inferred_element_copy(&self, mut value: &Spanned<Expr>, source: &super::Path) -> bool {
        while let Expr::Paren(inner) = &value.node {
            value = inner;
        }
        if !matches!(source.place.projection.last(), Some(super::Projection::Element(_))) {
            return false;
        }
        let facts = &self.checker.type_info;
        facts.resolved_identity(value.span).is_some_and(|identity| {
            facts.protocols.explicit_local_modes.get(identity).is_some_and(|mode| {
                mode.mode == OwnershipMode::Borrowed
                    && mode.annotation == identity.declaration_span
                    && !self.checker.type_holds_borrow(&mode.value_type)
                    && !self.checker.type_holds_native_loan(&mode.value_type)
                    && self.source_can_copy(&mode.value_type)
            })
        })
    }

    /// Mark constructor arguments whose declared field is exactly the type parameter selected by a carried view.
    /// The checked argument-slot binding and nominal declaration own both orders; source field spellings are not
    /// re-resolved here.
    pub(super) fn constructor_view_arguments(&self, span: Span, component: &[usize]) -> Option<Vec<bool>> {
        let (&parameter_slot, _) = component.split_first()?;
        let ResolvedType::Generic(owner, _) = self.checker.type_info.expr_type(span)? else {
            return None;
        };
        let (parameters, fields, order) = match self.checker.lookup_type_info(owner)? {
            TypeInfo::Model(info) => (&info.type_params, &info.fields, &info.field_order),
            TypeInfo::Class(info) => (&info.type_params, &info.fields, &info.field_order),
            _ => return None,
        };
        let parameter = parameters.get(parameter_slot)?;
        let binding = self.checker.type_info.constructor_field_binding(span)?;
        Some(
            binding
                .argument_slots
                .iter()
                .map(|slot| {
                    order.get(*slot).and_then(|name| fields.get(name)).is_some_and(|field| {
                        matches!(&field.ty,
                                ResolvedType::TypeVar(name) | ResolvedType::Named(name) if name == parameter)
                    })
                })
                .collect(),
        )
    }

    /// Evaluate a list that stores returned views or lazy results, retaining each substituted source loan under the
    /// list value. Non-view elements keep the same Copy-scalar boundary as an ordinary admitted list literal. A list of
    /// stored values that hold loans is an ordinary held store instead.
    pub(super) fn dependent_list(
        &mut self,
        entries: &[ListEntry],
        incoming: &[usize],
    ) -> Result<Option<(Vec<usize>, Vec<super::LoanId>)>, Unavailable> {
        let mut has_dependency = false;
        for entry in entries {
            let ListEntry::Element(value) = entry else { continue };
            if self.retains_lazy_value(value) {
                has_dependency = true;
                break;
            }
            let call = super::super::builtins::view_call(value);
            let native = self
                .checker
                .type_info
                .protocols
                .explicit_input_calls
                .get(&call.span)
                .is_some_and(|call| call.kind == super::super::InputCallKind::Native);
            has_dependency |= !native && self.view_source(value)?.is_some();
            if has_dependency {
                break;
            }
        }
        if !has_dependency {
            return Ok(None);
        }
        let mut incoming = incoming.to_vec();
        let mut loans = Vec::new();
        for entry in entries {
            let value = match entry {
                ListEntry::Element(value) => value,
                ListEntry::Spread(value) => {
                    return Err(Unavailable {
                        span: value.span,
                        reason: "a reference-carrying list cannot infer spread dependencies".into(),
                    });
                }
            };
            let call = super::super::builtins::view_call(value);
            let native = self
                .checker
                .type_info
                .protocols
                .explicit_input_calls
                .get(&call.span)
                .is_some_and(|call| call.kind == super::super::InputCallKind::Native);
            let retained = match self.retained_result(value, incoming.clone(), false)? {
                Some(result) => Some(result),
                None => self.stored_result(value, incoming.clone())?,
            };
            if let Some(stored) = retained {
                incoming = stored.incoming;
                for dependency in stored.loans {
                    let (next, _, loan) = self.carry_dependency(dependency, value.span, incoming)?;
                    incoming = next;
                    loans.push(loan);
                }
                continue;
            }
            if !native && let Some(source) = self.view_source(value)? {
                let (outgoing, path) = self.evaluate_view_source(value, source, incoming)?;
                incoming = outgoing;
                loans.push(path.through.ok_or(Unavailable {
                    span: value.span,
                    reason: "stored returned view has no result loan".into(),
                })?);
                continue;
            }
            if !matches!(
                self.checker.type_info.expr_type(value.span),
                Some(
                    ResolvedType::Int
                        | ResolvedType::Float
                        | ResolvedType::Numeric(_)
                        | ResolvedType::Bool
                        | ResolvedType::Unit
                )
            ) {
                return Err(Unavailable {
                    span: value.span,
                    reason: "a reference-carrying list needs returned views or Copy scalar elements".into(),
                });
            }
            incoming = self.expression(value, incoming, false)?;
        }
        Ok(Some((incoming, loans)))
    }

    /// A fresh list evaluates each Copy or independently fresh element in written order and retains no borrowed
    /// dependency. Spreads and non-Copy stored places need separate retained-owner projection.
    pub(super) fn scalar_list(
        &mut self,
        entries: &[ListEntry],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let element_type = match self.checker.type_info.expr_type(span) {
            Some(ResolvedType::Generic(name, arguments))
                if incan_lang::lang::types::collections::from_str(name)
                    == Some(incan_lang::lang::types::collections::CollectionTypeId::List) =>
            {
                arguments.first()
            }
            _ => None,
        };
        for entry in entries {
            let value = match entry {
                ListEntry::Element(value) => value,
                ListEntry::Spread(value) => {
                    return Err(Unavailable {
                        span: value.span,
                        reason: "list expansion needs checked element access".into(),
                    });
                }
            };
            // A returned view needs the typed store boundary even when its presented payload is an ordinary value.
            if self.call_relation(value)?.is_some() {
                let element = element_type.ok_or(Unavailable {
                    span: value.span,
                    reason: "list storage has no checked element type".into(),
                })?;
                incoming = self.stored_value(value, element, incoming)?;
                continue;
            }
            let copy_scalar = matches!(
                self.checker.type_info.expr_type(value.span),
                Some(
                    ResolvedType::Int
                        | ResolvedType::Float
                        | ResolvedType::Numeric(_)
                        | ResolvedType::Bool
                        | ResolvedType::Unit
                )
            );
            let fresh_or_copy_field = self.fresh_or_copy_field(value);
            let requires_store = !copy_scalar
                && !fresh_or_copy_field
                && (!self.allow_fresh_aggregate_elements || self.captured_owner(value)?);
            let classified = if requires_store {
                element_type
                    .map(|element| {
                        self.classify_value_use(value, super::value_uses::ValueUseContext::AggregateElement(element))
                    })
                    .transpose()?
                    .flatten()
            } else {
                None
            };
            if let Some(plan) = classified {
                incoming = self.apply_value_use(value, plan, incoming)?;
                continue;
            }
            if requires_store {
                let element = element_type.ok_or(Unavailable {
                    span: value.span,
                    reason: "list storage has no checked element type".into(),
                })?;
                incoming = self.stored_value(value, element, incoming)?;
                continue;
            }
            incoming = self.expression(value, incoming, false)?;
        }
        Ok(incoming)
    }

    /// Evaluate a checked builtin-list concat operand without transferring any element root. A literal contributes
    /// its elements as reads; a stored list operand follows ordinary expression evaluation as a read.
    pub(super) fn builtin_list_concat_operand(
        &mut self,
        operand: &Spanned<Expr>,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let Expr::List(entries) = &operand.node else {
            return self.expression(operand, incoming, false);
        };
        for entry in entries {
            let ListEntry::Element(value) = entry else {
                return Err(Unavailable {
                    span: operand.span,
                    reason: "builtin list concat literal needs fixed elements".into(),
                });
            };
            incoming = self.expression(value, incoming, false)?;
        }
        Ok(incoming)
    }

    /// A fresh local accepts a constructor result with loans carried by its stored callable fields.
    pub(super) fn stored_callable_constructor(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Option<RetainedResult>, Unavailable> {
        let Expr::Call(callee, _, arguments) = &expression.node else {
            return Ok(None);
        };
        let Some(types) = self.constructor_argument_types(expression.span) else {
            return Ok(None);
        };
        if !arguments.iter().zip(&types).any(|(argument, expected)| {
            stored_callable_literal(argument, expected).is_some()
                || match argument {
                    CallArg::Positional(value) | CallArg::Named(_, value) => self.retains_lazy_value(value),
                    _ => false,
                }
        }) {
            return Ok(None);
        }
        self.evaluate_model_construction(callee, arguments, expression.span, incoming)
            .map(Some)
    }

    /// A complete source constructor field binding constructs fresh storage after evaluating and transferring its
    /// supplied values in written order. Only proven closed defaults can omit caller accesses.
    pub(super) fn model_construction(
        &mut self,
        callee: &Spanned<Expr>,
        arguments: &[CallArg],
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let result = self.evaluate_model_construction(callee, arguments, span, incoming)?;
        if !result.loans.is_empty() {
            return Err(Unavailable {
                span,
                reason: "a constructor retaining callable capture loans needs an owned local destination".into(),
            });
        }
        Ok(result.incoming)
    }

    /// Evaluate all constructor arguments once and retain the loans of callable literals and lazy readers.
    fn evaluate_model_construction(
        &mut self,
        callee: &Spanned<Expr>,
        arguments: &[CallArg],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let facts = &self.checker.type_info;
        if let Some(owner) = facts.body_ir_native_constructor_identity(span) {
            let incoming = self.native_construction(owner, arguments, span, incoming)?;
            return Ok(RetainedResult {
                incoming,
                loans: Vec::new(),
            });
        }
        let owner = facts
            .resolved_identity(span)
            .or_else(|| facts.resolved_identity(callee.span));
        if owner.is_none_or(|owner| {
            !matches!(
                owner.kind,
                SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class | SemanticSourceTargetKind::Newtype
            ) || !matches!(owner.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
        }) {
            return Err(Unavailable {
                span,
                reason: "construction needs a checked source model or class declaration".into(),
            });
        }
        self.require_complete_field_binding(owner, arguments.len(), span)?;
        let argument_types = self.constructor_argument_types(span);
        let mut loans = Vec::new();
        for (index, argument) in arguments.iter().enumerate() {
            let value = match argument {
                CallArg::Positional(value) | CallArg::Named(_, value) => value,
                _ => {
                    return Err(Unavailable {
                        span,
                        reason: "construction expansion lacks checked field access".into(),
                    });
                }
            };
            let expected = argument_types.as_ref().and_then(|types| types.get(index));
            if let Some(closure) = expected.and_then(|expected| stored_callable_literal(argument, expected)) {
                let captured = self.inline_closure_input(closure, incoming)?;
                incoming = captured.incoming;
                loans.extend(captured.loans);
                continue;
            }
            if self.retains_lazy_value(value) {
                let result = self.evaluate_input_value(value, incoming, true)?;
                incoming = result.incoming;
                loans.extend(result.loans);
                continue;
            }
            let stores_view = expected.is_some_and(|ty| self.checker.type_holds_borrow(ty));
            if stores_view {
                self.validate_view_field_source(value)?;
            }
            let fresh_loop_index = expected.is_some_and(|expected| self.fresh_loop_index_field(value, expected));
            let fresh_loop_slice = expected.is_some_and(|expected| self.fresh_loop_slice_field(value, expected));
            let classified = expected
                .map(|expected| {
                    self.classify_value_use(value, super::value_uses::ValueUseContext::ConstructorField(expected))
                })
                .transpose()?
                .flatten();
            if let Some(plan) = classified {
                incoming = self.apply_value_use(value, plan, incoming)?;
                self.record_store_read(value, &incoming);
                continue;
            }
            if !stores_view && !self.fresh_or_copy_field(value) {
                if fresh_loop_index || fresh_loop_slice {
                    incoming = self.expression(value, incoming, false)?;
                    continue;
                }
                let place = self.optional_place(value)?;
                let borrowed = place
                    .as_ref()
                    .is_some_and(|path| path.through.is_some() || self.borrowed_inputs.contains(&path.place.root));
                // A value read through a borrow is stored as a copy (RFC 164), as in a list or tuple: a shared borrow
                // and a place read through an exclusive one alike. The exclusive borrow itself is never
                // copied.
                let exclusive = place
                    .as_ref()
                    .is_some_and(|path| self.stores_exclusive_borrow(value, path));
                if !borrowed || exclusive {
                    self.require_source_profile(Unavailable {
                        span: value.span,
                        reason: if borrowed {
                            super::BORROWED_VALUE_IN_OWNED_FIELD.into()
                        } else {
                            "non-Copy constructor field needs checked ownership transfer materialization".into()
                        },
                    })?;
                }
                let expected = expected.ok_or(Unavailable {
                    span: value.span,
                    reason: "constructor store has no checked field type".into(),
                })?;
                incoming = self.stored_value(value, expected, incoming)?;
                continue;
            }
            incoming = self.expression(value, incoming, false)?;
        }
        Ok(RetainedResult { incoming, loans })
    }

    /// Project a foreign constructor from the checked layout and the same slots used for lowering. Native defaults
    /// admitted by the checker are declaration calls without caller inputs.
    fn native_construction(
        &mut self,
        owner: &incan_semantics_core::CanonicalSymbolId,
        arguments: &[CallArg],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        self.require_complete_field_binding(Some(owner), arguments.len(), span)?;
        let fields = self.native_constructor_argument_types(owner, span).ok_or(Unavailable {
            span,
            reason: "native construction needs checked field types".into(),
        })?;
        for (argument, field) in arguments.iter().zip(&fields) {
            let value = match argument {
                CallArg::Positional(value) | CallArg::Named(_, value) => value,
                _ => {
                    return Err(Unavailable {
                        span,
                        reason: "construction expansion lacks checked field access".into(),
                    });
                }
            };
            incoming = self.stored_value(value, field, incoming)?;
        }
        Ok(incoming)
    }

    /// Instantiate the selected native layout's field types in written argument order.
    fn native_constructor_argument_types(
        &self,
        owner: &incan_semantics_core::CanonicalSymbolId,
        span: Span,
    ) -> Option<Vec<ResolvedType>> {
        let path = incan_semantics_core::body_ir::native_nominal_item(owner)?;
        let facts = &self.checker.type_info;
        let layout = facts.rust.checked_layouts.get(&path)?;
        let binding = self.selected_constructor_fields(span)?;
        if layout.fields.len() != binding.field_count {
            return None;
        }
        let arguments = if layout.type_parameters.is_empty() {
            &[][..]
        } else {
            let ResolvedType::Generic(_, arguments) = facts.calls.body_ir_constructor_types.get(&span)? else {
                return None;
            };
            if arguments.len() != layout.type_parameters.len() {
                return None;
            }
            arguments.as_slice()
        };
        let substitution = type_param_subst_map(&layout.type_parameters, arguments);
        binding
            .argument_slots
            .iter()
            .map(|&slot| Some(substitute_resolved_type(&layout.fields.get(slot)?.ty, &substitution)))
            .collect()
    }

    /// Require the construction at `span` to bind every field once, from its supplied arguments and from omitted
    /// fields whose checked default slots evaluate in the declaration. Current admission additionally requires
    /// its existing proof of closed defaults.
    fn require_complete_field_binding(
        &mut self,
        owner: Option<&incan_semantics_core::CanonicalSymbolId>,
        argument_count: usize,
        span: Span,
    ) -> Result<(), Unavailable> {
        let binding = self.selected_constructor_fields(span).ok_or(Unavailable {
            span,
            reason: "construction has no checked field binding".into(),
        })?;
        let mut selected = BTreeSet::new();
        if binding.field_count != argument_count + binding.defaulted_slots.len()
            || binding.argument_slots.len() != argument_count
            || binding
                .argument_slots
                .iter()
                .chain(&binding.defaulted_slots)
                .any(|slot| *slot >= binding.field_count || !selected.insert(*slot))
        {
            return Err(Unavailable {
                span,
                reason: "construction needs complete distinct field slots".into(),
            });
        }
        if !binding.defaulted_slots.is_empty()
            && !owner.is_some_and(|owner| {
                self.checker.type_info.body_ir_native_constructor_identity(span) == Some(owner)
                    || self
                        .checker
                        .constructor_defaults
                        .proves(owner, binding.field_count, &binding.defaulted_slots)
            })
        {
            self.require_source_profile(Unavailable {
                span,
                reason: "construction needs declaration-owned fresh defaults for all omitted fields".into(),
            })?;
        }
        Ok(())
    }

    /// Whether one builtin index clones a borrow-free element of type `expected` from a list held directly by a fresh
    /// loop local; an overloaded index operator never qualifies.
    fn fresh_loop_index_field(&mut self, value: &Spanned<Expr>, expected: &ResolvedType) -> bool {
        let Expr::Index(base, _) = &value.node else {
            return false;
        };
        if self
            .checker
            .type_info
            .calls
            .resolved_operator_calls
            .contains_key(&value.span)
            || self.checker.type_info.expr_type(value.span) != Some(expected)
            || !self.checker.is_clone_type(expected)
            || self.checker.type_holds_borrow(expected)
            || self.checker.type_holds_native_loan(expected)
        {
            return false;
        }
        let builtin_list = matches!(self.checker.type_info.expr_type(base.span),
            Some(ResolvedType::Generic(name, arguments))
                if incan_lang::lang::types::collections::from_str(name)
                    == Some(incan_lang::lang::types::collections::CollectionTypeId::List)
                    && arguments.as_slice() == std::slice::from_ref(expected));
        builtin_list
            && self.optional_place(base).ok().flatten().is_some_and(|path| {
                path.through.is_none()
                    && path.place.projection.is_empty()
                    && matches!(&path.place.root, super::Root::Binding(identity)
                        if self.fresh_loop_locals.contains(identity))
            })
    }

    /// Whether one builtin slice clones a closed scalar list from the current transferable loop item.
    fn fresh_loop_slice_field(&mut self, value: &Spanned<Expr>, expected: &ResolvedType) -> bool {
        let Expr::Slice(base, _) = &value.node else {
            return false;
        };
        if self
            .checker
            .type_info
            .calls
            .resolved_operator_calls
            .contains_key(&value.span)
            || self.checker.type_info.expr_type(value.span) != Some(expected)
            || !self.checker.is_clone_type(expected)
            || self.checker.type_holds_borrow(expected)
            || self.checker.type_holds_native_loan(expected)
        {
            return false;
        }
        let builtin_list = matches!(self.checker.type_info.expr_type(base.span),
        Some(base_ty @ ResolvedType::Generic(name, arguments))
            if base_ty == expected
                && incan_lang::lang::types::collections::from_str(name)
                    == Some(incan_lang::lang::types::collections::CollectionTypeId::List)
                && arguments.len() == 1
                && matches!(arguments.first(), Some(
                    ResolvedType::Int
                        | ResolvedType::Float
                        | ResolvedType::Numeric(_)
                        | ResolvedType::Bool
                        | ResolvedType::Str
                        | ResolvedType::Bytes
                        | ResolvedType::FrozenStr
                        | ResolvedType::FrozenBytes
                        | ResolvedType::Unit
                )));
        builtin_list
            && self.optional_place(base).ok().flatten().is_some_and(|path| {
                path.through.is_none()
                    && path.place.projection.is_empty()
                    && matches!(&path.place.root, super::Root::Binding(identity)
                        if self.fresh_loop_locals.contains(identity))
            })
    }

    /// Evaluate one enum construction whose checked payload layout holds a view, enforcing the callable's one source.
    pub(super) fn enum_view_construction(
        &mut self,
        arguments: &[CallArg],
        view_fields: &[bool],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if arguments.len() != view_fields.len() {
            return Err(Unavailable {
                span,
                reason: "enum construction needs its checked payload layout".into(),
            });
        }
        for (argument, stores_view) in arguments.iter().zip(view_fields) {
            let CallArg::Positional(value) = argument else {
                return Err(Unavailable {
                    span,
                    reason: "enum construction expansion lacks one checked payload".into(),
                });
            };
            if *stores_view {
                self.validate_view_field_source(value)?;
            }
            incoming = self.expression(value, incoming, false)?;
        }
        Ok(incoming)
    }

    /// Identify source-bearing enum arguments from checked input and dependent-local facts when no field binding is
    /// published for the variant constructor. Ordinary owned payloads stay independent even beside a view payload.
    pub(super) fn enum_argument_view_sources(&mut self, arguments: &[CallArg]) -> Result<Vec<bool>, Unavailable> {
        let mut sources = Vec::with_capacity(arguments.len());
        for argument in arguments {
            let value = match argument {
                CallArg::Positional(value) | CallArg::Named(_, value) => value,
                _ => {
                    sources.push(false);
                    continue;
                }
            };
            let typed_view = self
                .checker
                .type_info
                .expr_type(value.span)
                .is_some_and(|ty| self.checker.type_holds_borrow(ty));
            // An exclusive borrow itself is no view source: a plain payload never holds it (RFC 164).
            let borrowed_place = self.optional_place(value)?.is_some_and(|path| match &path.place.root {
                super::Root::Binding(root) => {
                    (self.borrowed_inputs.contains(&path.place.root) || self.graph.dependent_locals.contains_key(root))
                        && !self.stores_exclusive_borrow(value, &path)
                }
                super::Root::Temporary { .. } | super::Root::DeferredEnvironment { .. } => false,
            });
            sources.push(typed_view || borrowed_place);
        }
        Ok(sources)
    }

    /// Require each stored borrow in a constructed view to resolve to the producing callable's one declared source, or
    /// to a part of it: a field or an element is borrowed from the value that holds it.
    /// Direct places and previously retained view locals are compared by canonical graph place, so diagnostics can
    /// name the two independent source bindings without inferring per-field lifetimes.
    fn validate_view_field_source(&mut self, value: &Spanned<Expr>) -> Result<(), Unavailable> {
        let Some(expected) = self.owned_source.clone() else {
            return Ok(());
        };
        let Some(path) = self.optional_place(value)? else {
            return Ok(());
        };
        let sources = match &path.place.root {
            super::Root::Binding(root) => self
                .graph
                .dependent_locals
                .get(root)
                .map(|loans| {
                    loans
                        .iter()
                        .filter_map(|loan| self.graph.loans.get(loan.0).map(|loan| loan.source.clone()))
                        .collect::<Vec<_>>()
                })
                .filter(|sources| !sources.is_empty())
                .unwrap_or_else(|| vec![path.place]),
            super::Root::Temporary { .. } | super::Root::DeferredEnvironment { .. } => vec![path.place],
        };
        for actual in sources {
            if !expected.contains(&actual) {
                self.view_errors.push(super::view_error(
                    &format!(
                        "A view value must hold borrows from one source; '{}' differs from declared source '{}'",
                        Self::view_source_name(&actual),
                        Self::view_source_name(&expected)
                    ),
                    value.span,
                ));
            }
        }
        Ok(())
    }

    /// Render the root binding of one checked source place for a stable, source-oriented diagnostic.
    fn view_source_name(place: &super::Place) -> &str {
        match &place.root {
            super::Root::Binding(identity) => identity.declaration_name.as_str(),
            super::Root::Temporary { .. } => "temporary value",
            super::Root::DeferredEnvironment { .. } => "generator environment",
        }
    }

    /// Copy values need no transfer; literal, formatted, list-literal, named function, explicitly cloned, independent
    /// native results and nested constructed values own their fresh storage. Carrier payloads and list elements retain
    /// their separate checked accesses; recognizing their new outer storage never makes a non-Copy payload a Copy
    /// read. A source place with a non-Copy type is never reclassified as fresh merely because its last use is
    /// here.
    pub(super) fn fresh_or_copy_field(&self, value: &Spanned<Expr>) -> bool {
        // Native result dependency checking supplies the independence proof, rather than a constructor spelling.
        // Evaluation below still authenticates every input transfer to that producer.
        if self.checker.native_result_is_independent(value.span) {
            return true;
        }
        if super::super::builtins::carrier_construction(&self.checker.type_info, value).is_some() {
            return true;
        }
        if self
            .checker
            .type_info
            .expr_type(value.span)
            .is_some_and(|ty| self.copy_value(ty))
        {
            return true;
        }
        match &value.node {
            Expr::Literal(_) | Expr::FString(_) | Expr::List(_) => true,
            Expr::Ident(_) | Expr::Field(_, _) => {
                self.checker
                    .type_info
                    .resolved_identity(value.span)
                    .is_some_and(|identity| {
                        matches!(
                            identity.kind,
                            SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Variant
                        )
                    })
            }
            Expr::Paren(inner) => self.fresh_or_copy_field(inner),
            Expr::Call(callee, _, _) => {
                self.checker.type_info.constructor_field_binding(value.span).is_some()
                    || self
                        .checker
                        .type_info
                        .expr_type(value.span)
                        .is_some_and(super::call_results::plain_result)
                    || self
                        .checker
                        .type_info
                        .resolved_identity(callee.span)
                        .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Variant)
                    || self
                        .checker
                        .type_info
                        .protocols
                        .explicit_input_calls
                        .get(&value.span)
                        .and_then(|call| self.selected_call_contract(call).ok())
                        .is_some_and(|contract| {
                            crate::ownership_metadata::owned_result(contract).is_ok_and(|result| result.is_some())
                                && contract.is_some_and(|contract| contract.result_source.is_none())
                        })
            }
            Expr::MethodCall(..) => {
                self.checker
                    .type_info
                    .expr_type(value.span)
                    .is_some_and(super::call_results::plain_result)
                    || self.checked_clone_call(value.span)
                    || self
                        .checker
                        .type_info
                        .resolved_identity(value.span)
                        .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Variant)
            }
            _ => false,
        }
    }
}

/// Identify the callable literal occupying an explicitly checked stored view field.
fn stored_callable_literal<'a>(argument: &'a CallArg, expected: &ResolvedType) -> Option<&'a Spanned<Expr>> {
    let CallArg::Named(_, value) = argument else {
        return None;
    };
    if expected.stored_callable_signature().is_none() {
        return None;
    }
    let mut value = value;
    while let Expr::Paren(inner) = &value.node {
        value = inner;
    }
    matches!(value.node, Expr::Closure(..)).then_some(value)
}
