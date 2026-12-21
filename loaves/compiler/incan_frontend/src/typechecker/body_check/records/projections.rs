//! Projection of checked body facts into record fields and their validation.

use super::{
    BodyLocal, CanonicalSymbolId, CheckedBodyView, DiagnosticPositions, Fields, FinalTypes, NodeBindingError,
    Positions, Program, Rows, SemanticSourceTargetKind, Span, TypeChecker, callable_params, local_fields, ownership,
    parameter_fields, project_diagnostics, type_fields,
};

/// Emit one declaration record at the declaration producer's settlement boundary. Unsupported nonempty native
/// fields refuse this profile; no later whole-check observer can manufacture a declaration record.
pub(crate) fn produce_declaration(
    checker: &TypeChecker,
    current: &mut DiagnosticPositions<'_>,
    owner: Span,
) -> Result<Fields, NodeBindingError> {
    let program = current.program();
    let positions = Positions::new(checker, program, owner, true)?;
    let view = checker
        .checked_declaration(owner)
        .ok_or(NodeBindingError::MissingOwner)?;
    validate(view)?;
    let Fields {
        rows: mut fields,
        reflections,
        native_layouts,
        native_callbacks,
        held,
    } = local_fields(&positions, &view.local)?;
    ownership::project(checker, owner, &positions, &mut fields)?;
    project_signature(checker, program, owner, &positions, &mut fields)?;
    project_diagnostics(current, &positions, view, &mut fields)?;
    project_final_types(checker, view, &positions, &mut fields)?;
    fields.push(vec![
        "status".into(),
        String::new(),
        "refused".into(),
        view.is_refused().to_string(),
    ]);
    fields.sort();
    fields.insert(
        0,
        vec![
            "header".into(),
            positions.nodes.owner().render_compact(),
            positions.nodes.root().to_owned(),
            "declaration".into(),
            crate::checker_records::GRAPH_BODY_RECORD_PROFILE.into(),
        ],
    );
    Ok(Fields {
        rows: fields,
        reflections,
        native_layouts,
        native_callbacks,
        held,
    })
}

/// Emit one final-family value from the exact settled view supplied by its owner operation. The Incan schema assigns
/// the family tag; native output contains only owner/root/profile metadata and canonical field primitives.
pub(crate) fn produce_final(
    checker: &TypeChecker,
    current: &mut DiagnosticPositions<'_>,
    owner: Span,
    view: &CheckedBodyView,
) -> Result<Fields, NodeBindingError> {
    // The local rows are the only ones that name what this body reads, so its own names suffice beside the record.
    let pending = checker.produced_local_record(owner);
    let positions = match pending {
        Some(_) => Positions::new(checker, current.program(), owner, false),
        None => Positions::for_local(checker, current.program(), owner, &view.local),
    }
    .map_err(|error| final_boundary_error("positions", error))?;
    encode_final(checker, current, owner, view, &positions, pending)
}

/// Encode one settled statement owner with activation-owned identity bindings. The caller must have produced the
/// supplied view by settling exactly this owner's decoded local input. `pending` is the local record that this
/// activation already projected from the same input: settling changes no fact of a body whose local record was
/// accepted, so its rows are the final record's local rows.
pub(super) fn encode_final(
    checker: &TypeChecker,
    current: &mut DiagnosticPositions<'_>,
    owner: Span,
    view: &CheckedBodyView,
    positions: &Positions,
    pending: Option<&Fields>,
) -> Result<Fields, NodeBindingError> {
    if view.owner() != owner {
        return Err(NodeBindingError::WrongOwner);
    }
    validate(view).map_err(|error| final_boundary_error("validation", error))?;
    let Fields {
        rows: mut fields,
        reflections,
        native_layouts,
        native_callbacks,
        held,
    } = match pending {
        Some(record) => settled_rows(record),
        None => local_fields(positions, &view.local).map_err(|error| final_boundary_error("local fields", error))?,
    };
    ownership::project(checker, owner, positions, &mut fields)
        .map_err(|error| final_boundary_error("ownership", error))?;
    project_diagnostics(current, positions, view, &mut fields)
        .map_err(|error| final_boundary_error("diagnostics", error))?;
    project_final_types(checker, view, positions, &mut fields).map_err(|error| final_boundary_error("types", error))?;
    fields.push(vec![
        "status".into(),
        String::new(),
        "refused".into(),
        view.is_refused().to_string(),
    ]);
    fields.sort();
    fields.insert(
        0,
        vec![
            "header".into(),
            positions.nodes.owner().render_compact(),
            positions.nodes.root().to_owned(),
            crate::checker_records::GRAPH_BODY_RECORD_PROFILE.into(),
        ],
    );
    Ok(Fields {
        rows: fields,
        reflections,
        native_layouts,
        native_callbacks,
        held,
    })
}

/// The local facts of a pending record, without the header, status and diagnostics that each stage writes itself.
fn settled_rows(record: &Fields) -> Fields {
    let staged = |row: &&Vec<String>| {
        !row.first()
            .is_some_and(|family| matches!(family.as_str(), "header" | "status" | "diagnostic"))
    };
    Fields {
        rows: record.rows.iter().filter(staged).cloned().collect(),
        reflections: record.reflections.clone(),
        native_layouts: record.native_layouts.clone(),
        native_callbacks: record.native_callbacks.clone(),
        held: record.held.clone(),
    }
}

/// Retain the failed final-family boundary when an authenticated owner lacks one required identity binding.
fn final_boundary_error(boundary: &str, error: NodeBindingError) -> NodeBindingError {
    if error == NodeBindingError::MissingOwner {
        return NodeBindingError::InvalidField(format!("final {boundary} is missing an owner binding"));
    }
    error
}

/// References keep their stable target and structural source role. Keep checked return sites for receiver planning
/// and leave parameter writes with their declaration owner.
pub(super) fn project_references(
    positions: &Positions,
    local: &BodyLocal,
    fields: &mut Rows,
) -> Result<(), NodeBindingError> {
    if let Some(returns) = local.references.function_return_values.get(&local.owner) {
        for (&span, name) in returns {
            let (selector, value) = match name {
                Some(name) => ("name", name.as_str()),
                None => ("expression", "true"),
            };
            fields.push(vec![
                "return-value".into(),
                positions.nodes.anchor(span)?.path,
                selector.into(),
                value.into(),
            ]);
        }
    }
    for (span, canonical) in &local.references.resolved_identities {
        let identity = match local.references.stable_declaration_contexts.get(span) {
            Some(context) => {
                let identity = positions.contextual_identity(canonical, context)?;
                fields.push(vec![
                    "identity-context".into(),
                    positions.nodes.anchor(*span)?.path,
                    "reference".into(),
                    identity.clone(),
                    positions.type_identity(&context.owner)?,
                    context.binding_ordinal.to_string(),
                    canonical.kind.as_str().into(),
                    canonical.declaration_name.clone(),
                ]);
                identity
            }
            None => positions.read_identity(
                canonical,
                canonical.kind == SemanticSourceTargetKind::Field && local.rust.field_values.contains_key(span),
            )?,
        };
        fields.push(vec![
            "reference".into(),
            positions.nodes.anchor(*span)?.path,
            "read".into(),
            identity,
        ]);
    }
    for ((span, name), canonical) in &local.references.resolved_write_identities {
        fields.push(vec![
            "write".into(),
            positions.nodes.anchor(*span)?.path,
            name.clone(),
            positions.identity(canonical)?,
        ]);
    }
    for ((span, name), ty) in &local.references.resolved_write_types {
        let mut row = vec!["parameter".into(), positions.nodes.anchor(*span)?.path, name.clone()];
        type_fields(ty, &mut row)?;
        fields.push(row);
    }
    Ok(())
}

/// Calls retain the selected builtin and checked parameter/type arguments, not a re-resolved source name.
pub(super) fn project_calls(
    positions: &Positions,
    local: &BodyLocal,
    fields: &mut Rows,
) -> Result<(), NodeBindingError> {
    for (span, binding) in &local.calls.constructor_field_bindings {
        let mut row = vec![
            "constructor".into(),
            positions.nodes.anchor(*span)?.path,
            "field-binding".into(),
            binding.field_count.to_string(),
            binding.argument_slots.len().to_string(),
        ];
        row.extend(binding.argument_slots.iter().map(usize::to_string));
        row.push(binding.defaulted_slots.len().to_string());
        row.extend(binding.defaulted_slots.iter().map(usize::to_string));
        fields.push(row);
    }
    for (span, (field, owner)) in &local.calls.body_ir_constructor_field_requirements {
        fields.push(vec![
            "requirement".into(),
            positions.nodes.anchor(*span)?.path,
            "constructor-field".into(),
            positions.identity(field)?,
            positions.type_identity(owner)?,
        ]);
    }
    for (span, builtin) in &local.calls.resolved_builtin_calls {
        fields.push(vec![
            "builtin".into(),
            positions.nodes.anchor(*span)?.path,
            "call".into(),
            incan_lang::lang::builtins::as_str(*builtin).into(),
        ]);
    }
    for (span, builtin) in &local.calls.resolved_builtin_method_calls {
        fields.push(vec![
            "builtin".into(),
            positions.nodes.anchor(*span)?.path,
            "method".into(),
            builtin.owner().into(),
            builtin.member().into(),
        ]);
    }
    for (selector, values) in [
        ("call", &local.calls.call_site_callable_params),
        ("body-call", &local.calls.body_ir_call_parameter_types),
    ] {
        for (span, parameters) in values {
            let mut row = vec!["signature".into(), positions.nodes.anchor(*span)?.path, selector.into()];
            parameter_fields(parameters, &mut row)?;
            fields.push(row);
        }
    }
    for (selector, values) in [
        ("monomorphs", &local.calls.call_site_monomorph_type_args),
        ("membership-operands", &local.calls.membership_operand_checks),
        ("type-arguments", &local.calls.body_ir_call_type_arguments),
    ] {
        for (span, arguments) in values {
            let mut row = vec![
                "signature".into(),
                positions.nodes.anchor(*span)?.path,
                selector.into(),
                arguments.len().to_string(),
            ];
            for ty in arguments {
                type_fields(ty, &mut row)?;
            }
            fields.push(row);
        }
    }
    for (selector, values) in [
        ("argument-type", &local.calls.body_ir_native_argument_types),
        ("result-type", &local.calls.body_ir_call_result_types),
    ] {
        for (span, ty) in values {
            let mut row = vec![
                "native-call".into(),
                positions.nodes.anchor(*span)?.path,
                selector.into(),
            ];
            type_fields(ty, &mut row)?;
            fields.push(row);
        }
    }
    Ok(())
}

/// Carry each checked signature reflection as its typed record at its canonical node, ordered by node.
pub(super) fn project_reflections(
    positions: &Positions,
    local: &BodyLocal,
) -> Result<Vec<internal_models_native::CheckedReflection>, NodeBindingError> {
    let mut reflections = local
        .expressions
        .signature_reflections
        .iter()
        .map(|(span, signature)| {
            Ok(internal_models_native::CheckedReflection {
                node: positions.nodes.anchor(*span)?.path,
                record: signature.encode_record().map_err(NodeBindingError::InvalidField)?,
            })
        })
        .collect::<Result<Vec<_>, NodeBindingError>>()?;
    reflections.sort_by(|left, right| left.node.cmp(&right.node));
    Ok(reflections)
}

/// Select complete supported expression maps. The final type guard's exemptions travel on the classified identifier
/// or expression-type row for the same node so both facts survive replay without a second row.
pub(super) fn project_expressions(
    positions: &Positions,
    local: &BodyLocal,
    fields: &mut Rows,
) -> Result<(), NodeBindingError> {
    let expressions = &local.expressions;
    if expressions
        .namespace_name_spans
        .iter()
        .any(|span| !expressions.ident_kinds.contains_key(span))
        || expressions
            .unchecked_vocabulary_spans
            .iter()
            .any(|span| !expressions.expr_types.contains_key(span))
    {
        return Err(NodeBindingError::Unsupported("unpaired expression type exemption"));
    }
    for (selector, values) in [
        ("expr", &expressions.expr_types),
        ("body-expr", &expressions.body_ir_expr_types),
        ("assignment", &expressions.assignment_binding_types),
        ("destination", &expressions.value_destination_types),
        ("nominal-callable", &expressions.nominal_callable_projections),
        ("numeric-conversion", &expressions.numeric_conversion_destinations),
    ] {
        for (span, ty) in values {
            let selector = if selector == "expr" && expressions.unchecked_vocabulary_spans.contains(span) {
                "vocabulary-expr"
            } else {
                selector
            };
            let mut row = vec!["type".into(), positions.nodes.anchor(*span)?.path, selector.into()];
            type_fields(ty, &mut row)?;
            fields.push(row);
        }
    }
    project_binding_types(positions, local, fields)?;
    for (span, kind) in &expressions.ident_kinds {
        let tag = match kind {
            crate::typechecker::type_info::IdentKind::Value => "value",
            crate::typechecker::type_info::IdentKind::Static => "static",
            crate::typechecker::type_info::IdentKind::TypeName => "type-name",
            crate::typechecker::type_info::IdentKind::Variant => "variant",
            crate::typechecker::type_info::IdentKind::Module => "module",
            crate::typechecker::type_info::IdentKind::RustImport => "rust-import",
            crate::typechecker::type_info::IdentKind::RustValue => "rust-value",
            crate::typechecker::type_info::IdentKind::Trait => "trait",
        };
        let selector = if expressions.namespace_name_spans.contains(span) {
            if !matches!(tag, "module" | "rust-import") {
                return Err(NodeBindingError::Unsupported("namespace identifier kind"));
            }
            "namespace"
        } else {
            "kind"
        };
        fields.push(vec![
            "identifier".into(),
            positions.nodes.anchor(*span)?.path,
            selector.into(),
            tag.into(),
        ]);
    }
    for (span, target) in &expressions.source_targets {
        let mut row = vec![
            "target".into(),
            positions.nodes.anchor(*span)?.path,
            "source".into(),
            target.name.clone(),
            target.kind.clone(),
        ];
        row.extend(target.module_path.iter().cloned());
        fields.push(row);
    }
    for (span, identities) in &expressions.expression_type_identities {
        for (path, identity) in identities.iter() {
            fields.push(vec![
                "type-identity".into(),
                positions.nodes.anchor(*span)?.path,
                type_identity_path(path),
                positions.type_identity(identity)?,
            ]);
        }
    }
    Ok(())
}

/// Encode a body's binding types and parameter requirements under their exact checked declaration identities.
fn project_binding_types(positions: &Positions, local: &BodyLocal, fields: &mut Rows) -> Result<(), NodeBindingError> {
    let expressions = &local.expressions;
    for (binding, ty) in &expressions.body_ir_binding_types {
        let mut row = vec![
            "binding-type".into(),
            positions.nodes.anchor(span_of(binding))?.path,
            "body".into(),
            positions.identity(binding)?,
        ];
        type_fields(ty, &mut row)?;
        fields.push(row);
    }
    for (binding, requirement) in &expressions.body_ir_parameter_requirements {
        if binding.kind != incan_semantics_core::SemanticSourceTargetKind::Parameter {
            return Err(NodeBindingError::WrongOwner);
        }
        let mut row = vec![
            "binding-type".into(),
            positions.nodes.anchor(span_of(binding))?.path,
            "parameter-requirement".into(),
            positions.identity(binding)?,
        ];
        match requirement {
            Some(ty) => {
                row.push("some".into());
                type_fields(ty, &mut row)?;
            }
            None => row.push("none".into()),
        }
        fields.push(row);
    }
    Ok(())
}

/// Encode one nested type-component path as a canonical field selector; `root` names the expression type itself.
fn type_identity_path(path: &[usize]) -> String {
    if path.is_empty() {
        return "root".into();
    }
    path.iter().map(usize::to_string).collect::<Vec<_>>().join(".")
}

/// Every unrepresented family is explicitly refused before a canonical value can escape. The effects an accepted body
/// read are not a fact of their own: its arguments restore them, and settlement compares them with the module's.
pub(super) fn validate(view: &CheckedBodyView) -> Result<(), NodeBindingError> {
    if view.effect_reads != view.local.mutation.accepted_effect_reads()
        || !view.mutation.is_empty()
        || !view.dictionary.is_empty()
        || !view.open.is_empty()
        || !view.local.iterator_sum_items.is_empty()
        || !view.local.dictionary.is_empty()
        || !view.local.diagnostic_slots.is_empty()
        || !view.local.warning_slots.is_empty()
    {
        return Err(NodeBindingError::Unsupported("deferred effect or diagnostic ordering"));
    }
    Ok(())
}

/// Extract the exact authored declaration range from its current activation handle.
pub(super) fn span_of(canonical: &CanonicalSymbolId) -> Span {
    Span {
        start: canonical.declaration_span.start,
        end: canonical.declaration_span.end,
        expansion: canonical.declaration_span.expansion,
    }
}

/// Declaration-owned source signatures and exact default-writer references are independent from statement outputs.
pub(super) fn project_signature(
    checker: &TypeChecker,
    program: &Program,
    owner: Span,
    positions: &Positions,
    fields: &mut Rows,
) -> Result<(), NodeBindingError> {
    let binding = checker
        .declaration_view()
        .callable(owner)
        .ok_or(NodeBindingError::MissingOwner)?;
    let mut row = vec![
        "signature".into(),
        positions.nodes.anchor(owner)?.path,
        "declaration".into(),
        binding.is_async.to_string(),
    ];
    parameter_fields(&binding.params, &mut row)?;
    type_fields(&binding.return_type, &mut row)?;
    fields.push(row);
    for parameter in callable_params(checker, program, owner)? {
        if let Some(default) = &parameter.node.default {
            let selected = checker
                .checked_declaration(owner)
                .ok_or(NodeBindingError::MissingOwner)?;
            if !selected.expressions().expr_types.contains_key(&default.span) {
                return Err(NodeBindingError::Unsupported("default writer"));
            }
            fields.push(vec![
                "default".into(),
                positions.nodes.anchor(default.span)?.path,
                parameter.node.name.clone(),
                positions.nodes.owner().render_compact(),
            ]);
        }
    }
    Ok(())
}

/// Select the same final expression/binding projections as G3's native publication adapter, without its broad copy.
pub(super) fn final_type_values(checker: &TypeChecker, view: &CheckedBodyView) -> FinalTypes {
    let expressions = view
        .expressions()
        .expr_types
        .keys()
        .filter_map(|span| {
            checker
                .type_info
                .expressions
                .body_ir_expr_types
                .get(span)
                .map(|ty| (*span, ty.clone()))
        })
        .collect();
    let bindings = view
        .references()
        .resolved_write_identities
        .values()
        .chain(view.references().resolved_identities.values())
        .filter_map(|canonical| {
            checker
                .type_info
                .expressions
                .body_ir_binding_types
                .get(canonical)
                .map(|ty| (canonical.clone(), ty.clone()))
        })
        .collect();
    FinalTypes { expressions, bindings }
}

/// Publish the selected finalized empty-list/value types and an explicitly witnessed empty native-call capability.
/// A nonempty native-call field already fails the exhaustive local inventory until its typed codec is supported.
pub(super) fn project_final_types(
    checker: &TypeChecker,
    view: &CheckedBodyView,
    positions: &Positions,
    fields: &mut Rows,
) -> Result<(), NodeBindingError> {
    let values = final_type_values(checker, view);
    if values.expressions.is_empty() && values.bindings.is_empty() {
        fields.push(vec!["final-type".into(), String::new(), "empty".into(), "true".into()]);
    }
    for (span, ty) in &values.expressions {
        let mut row = vec![
            "final-type".into(),
            positions.nodes.anchor(*span)?.path,
            "expression".into(),
        ];
        type_fields(ty, &mut row)?;
        fields.push(row);
    }
    for (canonical, ty) in &values.bindings {
        let mut row = vec!["final-type".into(), positions.identity(canonical)?, "binding".into()];
        type_fields(ty, &mut row)?;
        fields.push(row);
    }
    fields.push(vec!["native-call".into(), String::new(), "empty".into(), "true".into()]);
    Ok(())
}
