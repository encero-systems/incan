//! Model and class constructor calls, constructor field bindings, and HTML, JSON-query and extractor constructors.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use super::{
    CallArg, CanonicalSymbolId, ConstructorFieldBinding, Expr, FieldInfo, Literal, ResolvedType, Span, Spanned,
    SurfaceTypeId, SymbolKind, TypeArgumentOrigin, TypeChecker, TypeInfo, errors, substitute_resolved_type,
    surface_types,
};

/// A named argument's declaration and exact layout slot, selected before expression checking borrows the checker.
struct SelectedConstructorField<'a> {
    name: String,
    metadata: Cow<'a, FieldInfo>,
    slot: Option<usize>,
}

/// The part of a checked model or class declaration one constructor needs. Only named argument selections carry
/// field metadata. Missing required names and defaulted slots describe the remainder.
pub(in crate::typechecker::check_expr::calls) struct ConstructorFields<'a> {
    selected: Vec<Option<SelectedConstructorField<'a>>>,
    missing: Vec<String>,
    defaulted_slots: Vec<usize>,
    field_count: usize,
}

impl ConstructorFields<'_> {
    /// Move an independently usable plan across the mutable checker boundary. Only selected fields are copied when
    /// the declaration itself still belongs to the checker.
    fn own_selected(self) -> ConstructorFields<'static> {
        ConstructorFields {
            selected: self
                .selected
                .into_iter()
                .map(|field| {
                    field.map(|field| SelectedConstructorField {
                        name: field.name,
                        metadata: Cow::Owned(field.metadata.into_owned()),
                        slot: field.slot,
                    })
                })
                .collect(),
            missing: self.missing,
            defaulted_slots: self.defaulted_slots,
            field_count: self.field_count,
        }
    }
}

impl TypeChecker {
    /// Retain an executable constructor binding without changing contextual types or legacy call facts.
    ///
    /// The constructor's original fields identify its own binders, whereas contextual checking can replace them
    /// with a generic callee's still-open binders. Checked value types close the original field contract here; a
    /// settled destination takes precedence, and every declared nominal bound must hold before Body IR uses it.
    pub(in crate::typechecker::check_expr::calls) fn retain_body_ir_constructor_type(
        &mut self,
        name: &str,
        declaration: &TypeInfo,
        context: Option<&(ResolvedType, std::collections::HashMap<String, ResolvedType>)>,
        args: &[CallArg],
        span: Span,
    ) {
        let (parameters, fields) = match declaration {
            TypeInfo::Model(model) => (&model.type_params, &model.fields),
            TypeInfo::Class(class) => (&class.type_params, &class.fields),
            _ => return,
        };
        if parameters.is_empty() {
            return;
        }

        // ---- Checked destination and original field binders ----
        let mut bindings = context
            .map(|(_, bindings)| bindings)
            .into_iter()
            .flat_map(|bindings| bindings.iter())
            .filter(|(_, ty)| Self::is_settled_type_argument(ty))
            .map(|(name, ty)| (name.clone(), ty.clone()))
            .collect::<std::collections::HashMap<_, _>>();
        for argument in args {
            let CallArg::Named(field, value) = argument else {
                return;
            };
            let Some((_, original)) = self.resolve_field_info(fields, &field.node, true, true) else {
                return;
            };
            let Some(actual) = self.type_info.expr_type(value.span) else {
                return;
            };
            self.infer_type_param_bindings(&original.ty, actual, &mut bindings);
        }
        if parameters.iter().any(|parameter| {
            bindings
                .get(parameter)
                .is_none_or(|ty| !Self::is_settled_type_argument(ty))
        }) {
            return;
        }

        // ---- Bound proof and Body IR-only publication ----
        if let Some(bounds) = self.declared_nominal_bounds(name) {
            for (parameter, requirements) in bounds {
                let Some(actual) = bindings.get(parameter) else {
                    return;
                };
                if requirements
                    .iter()
                    .any(|bound| !self.type_satisfies_explicit_bound_info(actual, bound, &bindings))
                {
                    return;
                }
            }
        }
        let carrier = self.constructor_result_type_with_bindings(name, &bindings);
        self.type_info.calls.body_ir_constructor_types.insert(span, carrier);
    }

    /// Select only the written fields from the caller's nominal declaration. Leave field layout and each unchanged
    /// type borrowed. Missing and defaulted fields retain their existing diagnostic and layout ordering.
    pub(in crate::typechecker::check_expr::calls) fn select_constructor_fields<'a>(
        &self,
        type_info: &'a TypeInfo,
        args: &[CallArg],
    ) -> Option<ConstructorFields<'a>> {
        let (fields, field_order) = match type_info {
            TypeInfo::Model(model) => (&model.fields, &model.field_order),
            TypeInfo::Class(class) => (&class.fields, &class.field_order),
            _ => return None,
        };
        let field_count = field_order.len();
        if args.iter().any(|arg| matches!(arg, CallArg::Positional(_))) {
            return Some(ConstructorFields {
                selected: Vec::new(),
                missing: Vec::new(),
                defaulted_slots: Vec::new(),
                field_count,
            });
        }
        let mut slots_by_name = HashMap::with_capacity(field_count);
        for (slot, name) in field_order.iter().enumerate() {
            slots_by_name.entry(name.as_str()).or_insert(slot);
        }
        let selected = args
            .iter()
            .map(|arg| {
                let CallArg::Named(written, _) = arg else {
                    return None;
                };
                let (name, metadata) = self.resolve_field_info(fields, &written.node, true, true)?;
                let slot = slots_by_name.get(name.as_str()).copied();
                Some(SelectedConstructorField {
                    name,
                    metadata: Cow::Borrowed(metadata),
                    slot,
                })
            })
            .collect::<Vec<_>>();
        let names = selected
            .iter()
            .flatten()
            .map(|field| field.name.as_str())
            .collect::<HashSet<_>>();
        let missing = fields
            .iter()
            .filter(|(name, info)| !info.has_default && !names.contains(name.as_str()))
            .map(|(name, _)| name.clone())
            .collect();
        let defaulted_slots = field_order
            .iter()
            .enumerate()
            .filter_map(|(slot, name)| (!names.contains(name.as_str())).then_some(slot))
            .collect();
        Some(ConstructorFields {
            selected,
            missing,
            defaulted_slots,
            field_count,
        })
    }

    /// Take only selected fields from the checker-owned declaration before the argument pass can change scope.
    pub(in crate::typechecker::check_expr::calls) fn select_local_constructor_fields(
        &self,
        owner: &str,
        args: &[CallArg],
    ) -> Option<ConstructorFields<'static>> {
        self.select_constructor_fields(self.lookup_type_info(owner)?, args)
            .map(ConstructorFields::own_selected)
    }

    /// Validate model/class constructor arguments against the selected declaration, including RFC 017 coercions for
    /// typed field initializers. The ordered fields belong to that same declaration; module-qualified owners need not
    /// have a lexical type binding.
    pub(in crate::typechecker::check_expr::calls) fn check_model_or_class_constructor_call(
        &mut self,
        type_name: &str,
        display_name: &str,
        fields: ConstructorFields<'_>,
        context_bindings: Option<&HashMap<String, ResolvedType>>,
        args: &[CallArg],
        call_span: Span,
    ) -> ResolvedType {
        // Model and class constructors bind explicitly named fields.
        if args.iter().any(|a| matches!(a, CallArg::Positional(_))) {
            // Typecheck argument expressions regardless, so type errors in expressions still show up.
            self.check_call_args(args);
            self.errors.push(errors::positional_constructor_args_not_supported(
                display_name,
                call_span,
            ));
            return self.constructor_result_type(type_name);
        }

        // Track provided fields and validate existence/duplicates/type compatibility.
        let errors_before_fields = self.errors.len();
        let mut field_arguments: Vec<(&Spanned<Expr>, ResolvedType)> = Vec::new();
        let mut provided = HashSet::new();
        let mut type_bindings: std::collections::HashMap<String, ResolvedType> = std::collections::HashMap::new();
        let is_class = matches!(self.lookup_type_info(type_name), Some(TypeInfo::Class(_)));
        let mut bound_slots = Vec::with_capacity(args.len());
        for (arg, selected) in args.iter().zip(fields.selected) {
            let CallArg::Named(field_name, expr) = arg else {
                self.refuse_constructor_unpack(display_name, arg);
                bound_slots.push(None);
                continue;
            };

            let Some(SelectedConstructorField {
                name: canonical_name,
                metadata,
                slot,
            }) = selected
            else {
                bound_slots.push(None);
                // Still typecheck the expression exactly once so nested diagnostics are preserved.
                self.check_expr(expr);
                self.errors
                    .push(errors::missing_field(display_name, &field_name.node, field_name.span));
                continue;
            };
            let field_info = metadata.as_ref();
            let field_ty = match context_bindings {
                Some(bindings) => Cow::Owned(substitute_resolved_type(&field_info.ty, bindings)),
                None => Cow::Borrowed(&field_info.ty),
            };

            if let Some(identity) = field_info.identity.clone() {
                self.record_nominal_member_identity(type_name, field_name.span, identity);
            }
            self.record_body_ir_constructor_field_requirement(type_name, field_info, field_name.span);

            let owned_view = self.explicit_ownership_value_type(&field_ty);
            let field_value_ty = owned_view.as_ref().unwrap_or(&field_ty);
            let callable = self.constructor_field_callable(type_name, &canonical_name, &type_bindings);
            let expected = if matches!(field_value_ty, ResolvedType::TypeVar(_)) {
                callable.as_ref().unwrap_or(field_value_ty)
            } else {
                field_value_ty
            };
            let (value_ty, collection) = self.check_stored_collection_value(expr, Some(expected), |checker| {
                checker.check_expr_with_expected(expr, Some(expected))
            });
            self.attach_stored_collection(collection, field_info.identity.as_ref(), display_name);
            self.record_value_destination_if_compatible(expr.span, &value_ty, &field_ty);

            if provided.contains(&canonical_name) {
                self.errors.push(errors::duplicate_field_in_call(
                    self.diagnostic_nominal_name(type_name),
                    canonical_name.as_str(),
                    expr.span,
                ));
                bound_slots.push(None);
                continue;
            }
            provided.insert(canonical_name.clone());
            bound_slots.push(slot);

            if self.private_field_is_inaccessible(type_name, field_info) {
                let error =
                    self.private_constructor_field_error(type_name, display_name, field_info, field_name, is_class);
                self.errors.push(error);
                continue;
            }

            self.infer_type_param_bindings(&field_ty, &value_ty, &mut type_bindings);

            if callable.is_some() && matches!(value_ty, ResolvedType::Function(..)) {
                self.note_checked_callable_storage(expr.span);
            }

            self.check_constructor_field_compatibility(
                field_info,
                (field_name, &canonical_name),
                (expr, &value_ty),
                field_value_ty,
                display_name,
            );
            field_arguments.push((expr, field_ty.into_owned()));
        }

        // A body binding needs every written field and every required slot to resolve.
        if fields.missing.is_empty() {
            if let Some(argument_slots) = bound_slots.into_iter().collect::<Option<Vec<_>>>() {
                self.type_info.record_constructor_field_binding(
                    call_span,
                    ConstructorFieldBinding {
                        argument_slots,
                        defaulted_slots: fields.defaulted_slots,
                        field_count: fields.field_count,
                    },
                );
            }
        } else {
            for name in &fields.missing {
                self.errors.push(errors::missing_required_constructor_field(
                    display_name,
                    name,
                    call_span,
                ));
            }
        }

        // ---- Fields that bind one type parameter bind it to one type (#1561) ----
        self.finish_constructor_type_bindings(
            type_name,
            display_name,
            &field_arguments,
            type_bindings,
            errors_before_fields,
            call_span,
        )
    }

    /// Check storage for a bound constructor field after its value type and inference effects have been retained.
    /// This is the field-initialization boundary that admits the checked validated-newtype conversion.
    fn check_constructor_field_compatibility(
        &mut self,
        field_info: &FieldInfo,
        (field_name, canonical_name): (&Spanned<String>, &str),
        (expr, value_ty): (&Spanned<Expr>, &ResolvedType),
        expected: &ResolvedType,
        display_name: &str,
    ) {
        let stored_callable = field_info
            .identity
            .as_ref()
            .is_some_and(|identity| self.check_stored_callable_field(expr, value_ty, expected, identity, display_name));
        if !stored_callable
            && !self.types_compatible(value_ty, expected)
            && !self.record_validated_newtype_field_coercion_if_possible(value_ty, expected, canonical_name, expr)
        {
            self.errors.push(errors::field_type_mismatch(
                &field_name.node,
                &self.diagnostic_type(expected),
                &self.diagnostic_type(value_ty),
                expr.span,
            ));
        }
    }

    /// Check the operand of an unsupported unpack before refusing its use in a named-field constructor.
    fn refuse_constructor_unpack(&mut self, constructor: &str, arg: &CallArg) {
        let (unpack, operand) = match arg {
            CallArg::PositionalUnpack(operand) => ("*", operand),
            CallArg::KeywordUnpack(operand) => ("**", operand),
            _ => return, // Ordinary positional arguments are diagnosed before field binding.
        };
        self.check_expr(operand);
        self.errors
            .push(errors::call_unpack_without_rest(constructor, unpack, operand.span));
    }

    /// Recover the callable obligation of the field's own binder, even when constructor context closed its type.
    fn constructor_field_callable(
        &self,
        owner: &str,
        name: &str,
        bindings: &std::collections::HashMap<String, ResolvedType>,
    ) -> Option<ResolvedType> {
        let declared = self.declared_nominal_bounds(owner)?;
        let field = match self.lookup_semantic_type_info(owner)? {
            TypeInfo::Model(model) => model.fields.get(name),
            TypeInfo::Class(class) => class.fields.get(name),
            _ => None,
        }?;
        let ResolvedType::TypeVar(binder) = &field.ty else {
            return None;
        };
        let (_, bounds) = declared.iter().find(|(name, _)| name == binder)?;
        self.source_callable_signature(bounds, bindings)
    }

    /// The refusal of a written field the constructor's caller cannot see: a class names the field's declaring owner,
    /// and a model reports its private field.
    fn private_constructor_field_error(
        &self,
        type_name: &str,
        display_name: &str,
        field_info: &FieldInfo,
        field_name: &Spanned<String>,
        is_class: bool,
    ) -> crate::diagnostics::CompileError {
        if is_class {
            errors::private_class_constructor_field(
                self.diagnostic_nominal_name(field_info.owner.as_deref().unwrap_or(display_name)),
                &field_name.node,
                field_name.span,
            )
        } else {
            self.private_field_error(type_name, field_info, &field_name.node, field_name.span)
        }
    }

    /// Finish checked field inference and retain concrete executable owner facts before caller context is applied.
    ///
    /// This supplements the contextual expression type without changing the legacy checker result or introducing
    /// argument inference in Body IR consumers.
    pub(super) fn finish_constructor_type_bindings(
        &mut self,
        type_name: &str,
        display_name: &str,
        field_arguments: &[(&Spanned<Expr>, ResolvedType)],
        mut type_bindings: std::collections::HashMap<String, ResolvedType>,
        errors_before_fields: usize,
        call_span: Span,
    ) -> ResolvedType {
        let type_params = self
            .lookup_type_info(type_name)
            .map(|info| Self::constructor_hook_owner_type_params(info).to_vec())
            .unwrap_or_default();
        let arguments = field_arguments.iter().map(|(expr, ty)| (*expr, ty)).collect::<Vec<_>>();
        self.unify_constructor_argument_type_bindings(&type_params, &arguments, &mut type_bindings);
        if self.errors.len() == errors_before_fields {
            self.refuse_conflicting_type_arguments(display_name, &type_params, &arguments, &type_bindings);
        }
        if self.errors.len() == errors_before_fields {
            self.record_argument_destinations_at_bindings(&type_params, &arguments, &type_bindings);
        }
        self.refuse_unsatisfied_nominal_type_arguments(
            type_name,
            &type_bindings,
            TypeArgumentOrigin::Inferred,
            &[],
            call_span,
        );

        let result = self.constructor_result_type_with_bindings(type_name, &type_bindings);
        if self.errors.len() == errors_before_fields
            && !type_params.is_empty()
            && type_params.iter().all(|parameter| {
                type_bindings.get(parameter).is_some_and(|ty| {
                    !matches!(ty, ResolvedType::Unknown | ResolvedType::CallSiteInfer)
                        && super::generic_bounds::first_open_type_param(ty, &type_params).is_none()
                })
            })
        {
            self.type_info
                .calls
                .inferred_constructor_types
                .insert(call_span, result.clone());
        }
        if self.errors.len() == errors_before_fields {
            let owner = self.named_type_reference_identity(type_name);
            if let Some(templates) = self.constructor_field_templates(type_name, call_span) {
                for ((expr, expected), template) in field_arguments.iter().zip(&templates) {
                    let expected = substitute_resolved_type(expected, &type_bindings);
                    if !type_params.is_empty() {
                        self.retain_inferred_constructor_argument_type(expr, &expected);
                    }
                    self.retain_contextual_literal_type(expr, &expected, owner.as_ref(), Some(template));
                }
            }
        }
        result
    }

    /// Publish a concrete destination for a nested model or class constructor after the enclosing constructor closes
    /// its field binders.
    ///
    /// A phantom parameter cannot be inferred from the nested constructor's own fields. The enclosing checked field
    /// type is therefore the first concrete executable fact. Canonical declaration identity and the recorded field
    /// binding authenticate that destination; other calls and incompatible nominal owners retain their original type.
    fn retain_inferred_constructor_argument_type(&mut self, expression: &Spanned<Expr>, destination: &ResolvedType) {
        let Expr::Call(callee, type_arguments, _) = &expression.node else {
            return;
        };
        if !type_arguments.is_empty()
            || !Self::is_settled_type_argument(destination)
            || self.type_info.constructor_field_binding(expression.span).is_none()
        {
            return;
        }
        let Some(constructor) = self.type_info.resolved_identity(callee.span).cloned() else {
            return;
        };
        if !matches!(
            constructor.kind,
            incan_semantics_core::SemanticSourceTargetKind::Model
                | incan_semantics_core::SemanticSourceTargetKind::Class
        ) {
            return;
        }
        let destination_name = match destination {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => name,
            _ => return,
        };
        if self.named_type_reference_identity(destination_name).as_ref() != Some(&constructor) {
            return;
        }
        let Some(actual) = self.type_info.expr_type(expression.span) else {
            return;
        };
        if self.types_compatible(actual, destination) {
            self.type_info
                .calls
                .body_ir_constructor_types
                .insert(expression.span, destination.clone());
        }
    }

    /// Read original field templates through the constructor's checked argument slots, before explicit type
    /// arguments can erase which leaves belong to the declaration and which belong to its caller.
    pub(super) fn constructor_field_templates(&self, owner: &str, span: Span) -> Option<Vec<ResolvedType>> {
        let (fields, order) = match self.lookup_type_info(owner)? {
            TypeInfo::Model(info) => (&info.fields, &info.field_order),
            TypeInfo::Class(info) => (&info.fields, &info.field_order),
            _ => return None,
        };
        self.type_info
            .constructor_field_binding(span)?
            .argument_slots
            .iter()
            .map(|slot| Some(fields.get(order.get(*slot)?)?.ty.clone()))
            .collect()
    }

    /// Retain the checked constructor owner for a field argument without exporting its private storage identity.
    /// The existing field lookup and lexical type binding supply both canonical identities. A missing binding or
    /// a non-nominal target grants no layout requirement; execution never guesses an owner from a field's spelling.
    pub(super) fn record_body_ir_constructor_field_requirement(
        &mut self,
        type_name: &str,
        field: &FieldInfo,
        span: Span,
    ) {
        let Some(identity) = field.identity.as_ref() else {
            return;
        };
        let Some(owner) = self.named_type_reference_identity(type_name) else {
            return;
        };
        if identity.kind != incan_semantics_core::SemanticSourceTargetKind::Field
            || !matches!(
                owner.kind,
                incan_semantics_core::SemanticSourceTargetKind::Model
                    | incan_semantics_core::SemanticSourceTargetKind::Class
            )
        {
            return;
        }
        self.type_info
            .calls
            .body_ir_constructor_field_requirements
            .insert(span, (identity.clone(), owner));
    }

    /// Retain a module-selected class's complete zero-argument default binding from its checked declaration.
    /// Canonical call identity, nongeneric owner and a default on every declared field are mandatory. Missing or
    /// inconsistent field metadata grants no binding; source and legacy constructor tables remain untouched.
    pub(in crate::typechecker::check_expr::calls) fn retain_body_ir_defaulted_module_class(
        &mut self,
        declaration: &TypeInfo,
        span: Span,
    ) {
        let TypeInfo::Class(class) = declaration else { return };
        if !class.type_params.is_empty()
            || class.field_order.len() != class.fields.len()
            || class
                .field_order
                .iter()
                .any(|name| class.fields.get(name).is_none_or(|field| !field.has_default))
        {
            return;
        }
        let Some(owner) = self
            .type_info
            .resolved_identity(span)
            .filter(|owner| owner.kind == incan_semantics_core::SemanticSourceTargetKind::Class)
            .cloned()
        else {
            return;
        };
        self.type_info.calls.body_ir_module_constructor_bindings.insert(
            span,
            (
                owner,
                ConstructorFieldBinding {
                    argument_slots: Vec::new(),
                    defaulted_slots: (0..class.field_order.len()).collect(),
                    field_count: class.field_order.len(),
                },
            ),
        );
    }

    /// Record Html's native tuple owner only for a checked String payload. Other accepted legacy shapes have no
    /// direct construction fact, so they keep a named refusal instead of becoming Html<String> with another payload.
    pub(in crate::typechecker::check_expr::calls) fn record_body_ir_html_constructor(
        &mut self,
        args: &[CallArg],
        span: Span,
    ) {
        if let Some(owner) = self.surface_type_identity(SurfaceTypeId::Html) {
            self.record_body_ir_html_constructor_with_owner(args, span, &owner);
        }
    }

    /// Record Html's native tuple owner from an already resolved qualified or lexical binding.
    pub(in crate::typechecker::check_expr::calls) fn record_body_ir_html_constructor_with_owner(
        &mut self,
        args: &[CallArg],
        span: Span,
        owner: &CanonicalSymbolId,
    ) {
        let [CallArg::Positional(value)] = args else {
            return;
        };
        let is_string = match self.type_info.expr_type(value.span) {
            Some(ty) => ty == &ResolvedType::Str,
            None => match &value.node {
                Expr::Literal(Literal::String(_)) => true,
                Expr::Ident(name) => self.lookup_symbol(name).is_some_and(
                    |symbol| matches!(&symbol.kind, SymbolKind::Variable(variable) if variable.ty == ResolvedType::Str),
                ),
                _ => false,
            },
        };
        if is_string {
            let native = incan_semantics_core::body_ir::native_nominal_item(owner)
                .and_then(|path| self.rust_public_item_identity(&path))
                .unwrap_or_else(|| owner.clone());
            self.type_info.record_body_ir_native_constructor(span, native);
            self.type_info
                .calls
                .body_ir_native_argument_types
                .insert(value.span, ResolvedType::Str);
            if let Expr::Ident(name) = &value.node
                && let Some(identity) = self
                    .symbols
                    .lookup(name)
                    .and_then(|id| self.symbols.identity_of(id))
                    .cloned()
            {
                self.type_info
                    .calls
                    .body_ir_native_argument_identities
                    .insert(value.span, identity);
            }
        }
    }

    /// Type-check a JSON/Query constructor call (`Json(...)` / `Query(...)`).
    ///
    /// NOTE: This method is called from multiple dispatch points in the typechecker because calls can be classified
    /// differently by the parser (bare identifier call, constructor call, builtin call, or model/class constructor).
    /// Each dispatch point returns early after handling, preventing double-checking.
    pub(in crate::typechecker::check_expr::calls) fn check_json_query_constructor_call(
        &mut self,
        tid: SurfaceTypeId,
        args: &[CallArg],
        call_span: Span,
    ) -> ResolvedType {
        let mut inner = ResolvedType::Unknown;
        let mut has_inner = false;
        let mut positional_count = 0;
        let mut named_value_count = 0;
        let mut has_invalid_named = false;

        for arg in args {
            match arg {
                CallArg::Positional(e) => {
                    positional_count += 1;
                    if !has_inner {
                        inner = self.check_expr(e);
                        has_inner = true;
                    } else {
                        self.check_expr(e);
                    }
                }
                CallArg::Named(name, e) if name.node == "value" => {
                    named_value_count += 1;
                    if !has_inner {
                        inner = self.check_expr(e);
                        has_inner = true;
                    } else {
                        self.check_expr(e);
                    }
                }
                CallArg::Named(_, e) => {
                    has_invalid_named = true;
                    self.check_expr(e);
                }
                CallArg::PositionalUnpack(e) | CallArg::KeywordUnpack(e) => {
                    has_invalid_named = true;
                    self.check_expr(e);
                }
            }
        }

        let total_allowed = positional_count + named_value_count;
        if has_invalid_named || total_allowed != 1 || (positional_count > 0 && named_value_count > 0) {
            let name = surface_types::as_str(tid);
            self.errors
                .push(errors::constructor_single_arg_required(name, args.len(), call_span));
        } else if let Some(owner) = self.surface_type_identity(tid) {
            self.type_info
                .record_body_ir_native_constructor(call_span, owner.clone());
            self.retain_extractor_constructor(&owner, args, call_span);
        }

        ResolvedType::Generic(surface_types::as_str(tid).to_string(), vec![inner])
    }

    /// Retain the imported extractor's inspected tuple layout and infer its owner from the checked payload.
    /// Named source value arguments bind the native slot selected by metadata, without re-evaluating their expressions.
    pub(super) fn retain_extractor_constructor(
        &mut self,
        owner: &incan_semantics_core::CanonicalSymbolId,
        args: &[CallArg],
        span: Span,
    ) {
        let Some(path) = incan_semantics_core::body_ir::native_nominal_item(owner) else {
            return;
        };
        let Some(metadata) = self.rust_item_metadata_for_complete_type(&path) else {
            return;
        };
        let incan_lang::interop::RustItemKind::Type(info) = &metadata.kind else {
            return;
        };
        if info.fields.len() == 1 && info.fields[0].name == "0" {
            self.retain_rust_construction(&path, info, args, &["0".into()], &[], span);
        }
    }
}
