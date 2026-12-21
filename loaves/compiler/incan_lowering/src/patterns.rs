//! Checked primitive, tuple, source-local model and carrier pattern tests for direct-route match dispatch.

use incan_lang::numeric_strings::parse_float_string;
use incan_mir_plan_native::{
    BinaryOp, Carrier, Constant, ExternalFunction, FieldProjection, Place, PlanType, Projection, RvalueKind,
    SourceSpan, TerminatorKind, assign as plan_assign, carrier_position,
};
use incan_semantics_core::body_ir::{
    Constant as SourceConstant, NominalPatternTarget, OwnershipFact, Pattern, Rvalue, Statement, StatementKind,
};

use crate::calls::emit_instantiated_external;
use crate::enums::pattern_variant;
use crate::frame::{Builder, appended_field, literal, place_type, read_place, temporary, text_literal};
use crate::layout_types::{native_source_type, stored_field_type};
use crate::models::stored_steps;
use crate::numerics::numeric_constant;
use crate::operand_borrows::string_reference_slice;
use crate::options::{intrinsic_pattern, variant_condition};
use crate::plan_indices::{plan_index, table_position};
use crate::tuples::{is_tuple_type, tuple_fields};
use crate::unions::union_pattern_slot;

pub(crate) const TEXT_PATTERN_EQUAL: &str = "incan_std_primitives::strings::str_eq";

/// Select the literal text comparison supplied by the reached arms of a checked match.
pub(crate) fn match_text_use(statement: &Statement) -> Option<&'static str> {
    let StatementKind::Assign {
        rvalue: Rvalue::Match { arms, .. },
        ..
    } = &statement.kind
    else {
        return None;
    };
    for arm in arms {
        if has_text_literal(&arm.pattern) {
            return Some(TEXT_PATTERN_EQUAL);
        }
        if arm.guard.is_none() && matches!(arm.pattern, Pattern::Wildcard | Pattern::Var(_)) {
            break;
        }
    }
    None
}

/// Inspect the supported payload and alternative patterns that can select a borrowed text comparison.
fn has_text_literal(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Literal(SourceConstant::Str(_)) => true,
        Pattern::Tuple(fields)
        | Pattern::Or(fields)
        | Pattern::Enum { fields, .. }
        | Pattern::Result { fields, .. }
        | Pattern::UnionMember { fields, .. } => fields.iter().any(has_text_literal),
        Pattern::Nominal { fields, .. } => fields.iter().any(|(_, field)| has_text_literal(field)),
        _ => false,
    }
}

/// Bind pattern equality to the primitive's exact borrowed string specialization.
pub(crate) fn text_pattern_declaration(span: &SourceSpan) -> ExternalFunction {
    ExternalFunction {
        path: TEXT_PATTERN_EQUAL.to_owned(),
        type_arguments: vec![PlanType::StrRef, PlanType::StrRef],
        parameters: vec![PlanType::StrRef, PlanType::StrRef],
        return_type: PlanType::Bool,
        span: span.clone(),
    }
}

/// Inspect a stored shared enum reference without moving its owner or losing a preceding payload projection.
pub fn enum_pattern_place(builder: &mut Builder, source: Place, span: &SourceSpan) -> Place {
    let ty = match place_type(&builder.locals, &source) {
        PlanType::EnumRef(owner, name) => PlanType::Enum(owner, name),
        PlanType::EnumMutRef(owner, name) => {
            if source.projection == Projection::Whole {
                let referent = PlanType::Enum(owner, name);
                return Place {
                    local: source.local,
                    projection: Projection::Deref(referent),
                    span: span.clone(),
                };
            }
            return source;
        }
        _ => return source,
    };
    let mut reference = source.clone();
    if source.projection != Projection::Whole {
        reference = temporary(builder, place_type(&builder.locals, &source), span);
        builder.emit(plan_assign(
            reference.clone(),
            RvalueKind::Use(read_place(source, false, span)),
            span,
        ));
    }
    Place {
        local: reference.local,
        projection: Projection::Deref(ty),
        span: span.clone(),
    }
}

/// Test retained literals and tuple components before any arm binding becomes initialized.
pub fn pattern_tests(
    builder: &mut Builder,
    source: &Place,
    pattern: &Pattern,
    selected: i64,
    rejected: i64,
    span: &SourceSpan,
) -> Result<(), String> {
    match pattern {
        Pattern::Wildcard | Pattern::Var(_) => builder.finish(TerminatorKind::Goto(selected), span),
        Pattern::Literal(value) => {
            // `None` names a carrier variant; every other literal compares a primitive value.
            if *value == SourceConstant::None {
                return carrier_tests(builder, source, pattern, selected, rejected, span);
            }
            let condition = literal_test(builder, source, value, span)?;
            builder.finish(
                TerminatorKind::SwitchBool(read_place(condition, false, span), rejected, selected),
                span,
            );
        }
        Pattern::Enum { .. }
        | Pattern::Result { .. }
        | Pattern::FieldlessEnumVariant(_)
        | Pattern::UnionMember { .. } => {
            return carrier_tests(builder, source, pattern, selected, rejected, span);
        }
        Pattern::Tuple(items) => {
            let ty = place_type(&builder.locals, source);
            if !is_tuple_type(&ty) {
                return Err("invalid Body IR tuple pattern carrier".into());
            }
            let fields = tuple_fields(source, &ty, span)?;
            if fields.len() != items.len() {
                return Err("invalid Body IR tuple pattern layout".into());
            }
            for (field, item) in fields.iter().zip(items) {
                let next_component = builder.new_block(span);
                pattern_tests(builder, field, item, next_component, rejected, span)?;
                builder.select(next_component);
            }
            builder.finish(TerminatorKind::Goto(selected), span);
        }
        Pattern::Nominal { target, fields } => {
            // Named fields are tested in written order, each against its own field of the borrowed scrutinee.
            for (name, field_pattern) in fields {
                let next_field = builder.new_block(span);
                let field = nominal_field(builder, source, target, name, span)?;
                pattern_tests(builder, &field, field_pattern, next_field, rejected, span)?;
                builder.select(next_field);
            }
            builder.finish(TerminatorKind::Goto(selected), span);
        }
        Pattern::Or(alternatives) => {
            // An alternation that binds nothing selects on its first matching alternative; each failure tries the
            // next.
            if pattern_binds(pattern) {
                return Err("unsupported Body IR binding alternation".into());
            }
            for alternative in alternatives {
                let next_alternative = builder.new_block(span);
                pattern_tests(builder, source, alternative, selected, next_alternative, span)?;
                builder.select(next_alternative);
            }
            builder.finish(TerminatorKind::Goto(rejected), span);
        }
        _ => return Err("unsupported Body IR structural match pattern".into()),
    }
    Ok(())
}

/// Select the variant a source enum, union, `Option` or `Result` pattern names.
/// A wildcard or whole-value binding selects every variant and returns -1.
pub fn carrier_pattern_slot(builder: &Builder, owner: i64, pattern: &Pattern) -> Result<i64, String> {
    if matches!(pattern, Pattern::Var(_)) {
        return Ok(-1);
    }
    if owner < plan_index(builder.enums().len()) {
        return pattern_variant(&builder.enums()[table_position(owner)], pattern);
    }
    let declaration = &builder.intrinsics[table_position(carrier_position(owner))];
    if declaration.carrier == Carrier::Declared {
        return union_pattern_slot(builder, owner, pattern);
    }
    intrinsic_pattern(declaration, pattern)
}

/// The declared payload types of one variant of a retained source enum or standard carrier.
pub fn carrier_payload_types(builder: &Builder, owner: i64, slot: i64) -> Result<Vec<PlanType>, String> {
    if owner < plan_index(builder.enums().len()) {
        let mut types = Vec::new();
        for ty in &builder.enums()[table_position(owner)].variants[table_position(slot)].fields {
            types.push(native_source_type(
                builder.constructors(),
                builder.nominals(),
                builder.enums(),
                &builder.unions,
                ty,
                &builder.intrinsics,
                "",
            )?);
        }
        return Ok(types);
    }
    Ok(
        builder.intrinsics[table_position(carrier_position(owner))].variants[table_position(slot)]
            .fields
            .clone(),
    )
}

/// Report whether a carrier pattern tests more than its variant: a literal or a nested pattern in a payload, or an
/// alternation.
pub fn has_refutable_payload(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Or(_) => true,
        Pattern::Enum { fields, .. } | Pattern::Result { fields, .. } | Pattern::UnionMember { fields, .. } => fields
            .iter()
            .any(|field| !matches!(field, Pattern::Wildcard | Pattern::Var(_))),
        _ => false,
    }
}

/// Test a carrier pattern's variant, then each payload pattern against its projected payload, in order.
fn carrier_tests(
    builder: &mut Builder,
    source: &Place,
    pattern: &Pattern,
    selected: i64,
    rejected: i64,
    span: &SourceSpan,
) -> Result<(), String> {
    let carrier = enum_pattern_place(builder, source.clone(), span);
    let owner = match place_type(&builder.locals, &carrier) {
        PlanType::Enum(index, _) => index,
        other => return Err(format!("invalid Body IR carrier pattern scrutinee {other:?}")),
    };
    let slot = carrier_pattern_slot(builder, owner, pattern)?;
    if slot < 0 {
        builder.finish(TerminatorKind::Goto(selected), span);
        return Ok(());
    }
    let matched = builder.new_block(span);
    let condition = variant_condition(builder, &carrier, slot, span);
    builder.finish(TerminatorKind::SwitchBool(condition, rejected, matched), span);
    builder.select(matched);
    match pattern {
        Pattern::Enum { fields, .. } | Pattern::Result { fields, .. } | Pattern::UnionMember { fields, .. } => {
            payload_tests(builder, &carrier, owner, slot, fields, selected, rejected, span)
        }
        _ => {
            builder.finish(TerminatorKind::Goto(selected), span);
            Ok(())
        }
    }
}

/// Test each payload pattern of a selected variant against its payload, rejecting at the first mismatch.
#[allow(clippy::too_many_arguments)]
fn payload_tests(
    builder: &mut Builder,
    source: &Place,
    owner: i64,
    slot: i64,
    fields: &[Pattern],
    selected: i64,
    rejected: i64,
    span: &SourceSpan,
) -> Result<(), String> {
    let types = carrier_payload_types(builder, owner, slot)?;
    if types.len() != fields.len() {
        return Err("invalid Body IR carrier pattern payload layout".into());
    }
    for (index, (field, ty)) in fields.iter().zip(types).enumerate() {
        let mut projection = FieldProjection::new(plan_index(index), ty);
        projection.variant = slot;
        let payload = appended_field(source, projection, span)?;
        let next_payload = builder.new_block(span);
        pattern_tests(builder, &payload, field, next_payload, rejected, span)?;
        builder.select(next_payload);
    }
    builder.finish(TerminatorKind::Goto(selected), span);
    Ok(())
}

/// Report whether any position of a pattern binds a name.
pub fn pattern_binds(pattern: &Pattern) -> bool {
    !bound_in_place(pattern).is_empty()
}

/// Report whether a pattern binds a name its arm changes in place, as an exclusive borrow of the scrutinee.
pub fn binds_in_place(pattern: &Pattern) -> bool {
    bound_in_place(pattern).contains(&true)
}

/// For every name a pattern binds, in source order, whether the name borrows its part of the scrutinee exclusively.
fn bound_in_place(pattern: &Pattern) -> Vec<bool> {
    let mut bound = Vec::new();
    match pattern {
        Pattern::Var(binding) => bound.push(binding.fact == OwnershipFact::MutBorrow),
        Pattern::Tuple(items) | Pattern::Or(items) => {
            for item in items {
                bound.extend(bound_in_place(item));
            }
        }
        Pattern::Enum { fields, .. } | Pattern::Result { fields, .. } | Pattern::UnionMember { fields, .. } => {
            for field in fields {
                bound.extend(bound_in_place(field));
            }
        }
        Pattern::Nominal { fields, .. } | Pattern::Struct { fields, .. } => {
            for (_, field_pattern) in fields {
                bound.extend(bound_in_place(field_pattern));
            }
        }
        _ => {}
    }
    bound
}

/// Project one canonical field of a model scrutinee once the pattern proves it names the scrutinee's declaration.
pub fn nominal_field(
    builder: &Builder,
    source: &Place,
    target: &NominalPatternTarget,
    name: &str,
    span: &SourceSpan,
) -> Result<Place, String> {
    let PlanType::Model(owner, _) = place_type(&builder.locals, source) else {
        return Err("invalid Body IR nominal pattern carrier".into());
    };
    let declaration = &builder.nominals()[table_position(owner)];
    if target.direct_declaration_id != declaration.direct_declaration_id || target.canonical != declaration.canonical {
        return Err("invalid Body IR nominal pattern target".into());
    }
    for (slot, field_name) in declaration.fields.iter().enumerate() {
        if field_name != name {
            continue;
        }
        let ty = stored_field_type(
            builder.constructors(),
            builder.nominals(),
            builder.enums(),
            &builder.unions,
            declaration,
            slot,
            &builder.intrinsics,
        )?;
        let mut field = source.clone();
        for step in stored_steps(FieldProjection::new(plan_index(slot), ty)) {
            field = appended_field(&field, step, span)?;
        }
        return Ok(field);
    }
    Err("invalid Body IR nominal pattern field".into())
}

/// Compare an exact primitive literal carrier. Both owned strings and Rust string slices compare as borrowed text.
fn literal_test(
    builder: &mut Builder,
    source: &Place,
    value: &SourceConstant,
    span: &SourceSpan,
) -> Result<Place, String> {
    let ty = place_type(&builder.locals, source);
    if let SourceConstant::Str(text) = value {
        return text_literal_test(builder, source, ty, text, span);
    }
    let (constant, expected) = match value {
        SourceConstant::Int(number) => (Constant::Int(*number), PlanType::Int),
        SourceConstant::Float(text) => {
            let number = parse_float_string(text).ok_or_else(|| format!("invalid Body IR float constant {text}"))?;
            (Constant::Float(number), PlanType::Float)
        }
        SourceConstant::Bool(flag) => (Constant::Bool(*flag), PlanType::Bool),
        SourceConstant::TypedNumeric(number) => {
            let constant = numeric_constant(number)?;
            let carrier = match &constant {
                Constant::Numeric(_, carrier) => carrier.clone(),
                Constant::Float(_) => PlanType::Float,
                _ => return Err("unsupported Body IR nonprimitive numeric literal pattern".into()),
            };
            (constant, carrier)
        }
        SourceConstant::Unit => (Constant::Unit, PlanType::Unit),
        _ => return Err("unsupported Body IR nonprimitive literal pattern".into()),
    };
    if ty != expected {
        return Err("invalid Body IR literal pattern carrier".into());
    }
    let result = temporary(builder, PlanType::Bool, span);
    let operation = if ty == PlanType::Unit {
        RvalueKind::Use(literal(Constant::Bool(true), span))
    } else {
        RvalueKind::Binary(
            BinaryOp::Equal,
            read_place(source.clone(), false, span),
            literal(constant, span),
        )
    };
    builder.emit(plan_assign(result.clone(), operation, span));
    Ok(result)
}

/// Test literal text as slices, keeping the scrutinee in its original storage for subsequent arms and bindings.
fn text_literal_test(
    builder: &mut Builder,
    source: &Place,
    ty: PlanType,
    text: &str,
    span: &SourceSpan,
) -> Result<Place, String> {
    let slice = match ty {
        PlanType::StrRef => read_place(source.clone(), false, span),
        PlanType::String => {
            let reference = temporary(builder, PlanType::StringRef, span);
            builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(source.clone()), span));
            string_reference_slice(builder, read_place(reference, false, span), span)?
        }
        PlanType::StringRef => string_reference_slice(builder, read_place(source.clone(), false, span), span)?,
        _ => return Err("invalid Body IR string pattern carrier".into()),
    };
    let result = temporary(builder, PlanType::Bool, span);
    let declaration = text_pattern_declaration(span);
    emit_instantiated_external(
        builder,
        declaration,
        vec![slice, text_literal(text, span)],
        result.clone(),
    )?;
    Ok(result)
}
